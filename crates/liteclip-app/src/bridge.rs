use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use anyhow::{Result, anyhow, bail};
use liteclip_core::{ClipKey, Config, Library, TrackMix, medal, share, win32};
use liteclip_net::{SfxKind, SquadClient, UploadClipParams, VoiceEngine};
use liteclip_protocol::{
    ChannelKind, ChatMessage, ClientEvent, CreateAlbumRequest, CreateChannelRequest,
    CreateSquadRequest, LoginRequest, RegisterRequest, SendMessageRequest, SquadClip,
    UpdateProfileRequest, UpdateSquadRequest,
};
use serde_json::{Value, json};

use crate::backend::{
    AppBackend, UserEvent, apply_voice_config, clip_to_json, settings_to_json, timeline_to_json,
};

/// Dispatches an IPC JSON message `{ id, cmd, args }` on a background worker thread and sends
/// `{ id, ok: true, result }` or `{ id, ok: false, error }` back to WebView2.
pub fn handle_ipc_message(backend: Arc<AppBackend>, raw: String) {
    let Ok(msg) = serde_json::from_str::<Value>(&raw) else {
        return;
    };
    let id = msg.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
    let cmd = msg
        .get("cmd")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let args = msg.get("args").cloned().unwrap_or_else(|| json!({}));

    std::thread::Builder::new()
        .name(format!("lc-ipc-{cmd}"))
        .spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_command(&backend, &cmd, &args)
            }));
            match outcome {
                Ok(Ok(result)) => backend.send_reply_ok(id, result),
                Ok(Err(e)) => {
                    tracing::warn!("IPC command {cmd} failed: {e:#}");
                    backend.send_reply_err(id, clean_error(&e.to_string()));
                }
                Err(payload) => {
                    let msg = payload
                        .downcast_ref::<&str>()
                        .copied()
                        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                        .unwrap_or("unexpected internal error");
                    tracing::error!("IPC command {cmd} panicked: {msg}");
                    backend.send_reply_err(id, format!("Internal error: {msg}"));
                }
            }
        })
        .ok();
}

/// Imports files dropped onto the WebView2 window directly from native OS paths.
pub fn handle_dropped_files(backend: Arc<AppBackend>, paths: Vec<PathBuf>) {
    let video_paths: Vec<PathBuf> = paths.into_iter().filter(|p| Library::is_video(p)).collect();
    if video_paths.is_empty() {
        backend.toast("Only video files can be added", "error");
        return;
    }
    std::thread::Builder::new()
        .name("lc-drop-import".into())
        .spawn(move || {
            let count = video_paths.len();
            match import_paths(&backend, &video_paths) {
                Ok(added) if added > 0 => {
                    backend.send_event("clipsChanged", json!({}));
                    backend.emit_state();
                    backend.toast(
                        format!("Added {added} video{}", if added == 1 { "" } else { "s" }),
                        "success",
                    );
                }
                Ok(_) => {
                    backend.toast(
                        format!(
                            "No new videos were added (checked {count} file{})",
                            if count == 1 { "" } else { "s" }
                        ),
                        "info",
                    );
                }
                Err(e) => backend.toast(format!("Import failed: {e}"), "error"),
            }
        })
        .ok();
}

pub fn run_command(b: &Arc<AppBackend>, cmd: &str, a: &Value) -> Result<Value> {
    match cmd {
        // ============================================================
        // 1:1 Original LiteClip BRIDGE.md Commands
        // ============================================================
        "getState" => Ok(b.state_json()),

        "listClips" => {
            let cfg = b.cfg.lock().clone();
            let clips = b.library.list(&cfg);
            Ok(Value::Array(clips.iter().map(clip_to_json).collect()))
        }

        "rename" => {
            let _guard = b.track_save_job();
            let id = req_str(a, "id")?;
            let title = req_str(a, "title")?;
            let cfg = b.cfg.lock().clone();
            let updated = b.library.rename(&cfg, id, title)?;
            Ok(clip_to_json(&updated))
        }

        "setFavorite" => {
            let id = req_str(a, "id")?;
            let fav = a.get("favorite").and_then(|v| v.as_bool()).unwrap_or(false);
            let cfg = b.cfg.lock().clone();
            let updated = b.library.set_favorite(&cfg, id, fav)?;
            b.emit_state();
            Ok(clip_to_json(&updated))
        }

        "deleteClip" => {
            let id = req_str(a, "id")?;
            let cfg = b.cfg.lock().clone();
            b.library.delete(&cfg, id)?;
            b.emit_state();
            Ok(Value::Null)
        }

        "trim" => {
            let _guard = b.track_save_job();
            let id = req_str(a, "id")?.to_string();
            let start = a.get("start").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let end = a.get("end").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let replace = a
                .get("mode")
                .and_then(|v| v.as_str())
                .is_some_and(|m| m == "replace");
            let cfg = b.cfg.lock().clone();
            if a.get("mix").is_some() {
                let mix = parse_mix(a.get("mix"));
                let _ = b.library.set_audio_mix(&cfg, &id, mix);
            }
            let exe = require_ffmpeg(b)?;
            let enc = b.recorder.lock().encoder(&cfg, Some(&exe));
            let b_p = Arc::clone(b);
            let id_p = id.clone();
            let new_id = share::trim(
                &cfg,
                &exe,
                enc.as_ref(),
                &b.library,
                &id,
                start,
                end,
                replace,
                &move |frac| {
                    let pct = (frac * 100.0).clamp(0.0, 100.0);
                    b_p.send_progress(
                        "trim",
                        Some(&id_p),
                        pct,
                        &format!("Trimming… {}%", pct as i32),
                    );
                },
            )?;
            let entry = b.library.get(&cfg, &new_id)?;
            b.emit_state();
            Ok(clip_to_json(&entry))
        }

        "getTimeline" => {
            let id = req_str(a, "id")?;
            let cfg = b.cfg.lock().clone();
            let exe = require_ffmpeg(b)?;
            let tl = b.library.ensure_timeline(&cfg, &exe, id)?;
            Ok(timeline_to_json(&tl))
        }

        "setAudio" => {
            let id = req_str(a, "id")?;
            let audio = a.get("audio").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let cfg = b.cfg.lock().clone();
            let updated = b.library.set_audio(&cfg, id, audio)?;
            Ok(clip_to_json(&updated))
        }

        "setAudioMix" => {
            let _guard = b.track_save_job();
            let id = req_str(a, "id")?;
            let mix = parse_mix(a.get("mix"));
            let cfg = b.cfg.lock().clone();
            let updated = b.library.set_audio_mix(&cfg, id, mix)?;
            Ok(clip_to_json(&updated))
        }

        "windowClosingAck" => {
            if let Some(ref p) = *b.proxy.lock() {
                let _ = p.send_event(UserEvent::CloseWindowNow);
            }
            Ok(Value::Null)
        }

        "generateSquadCode" => Ok(json!({ "code": generate_squad_code() })),

        "refreshSquad" => Ok(b.state_json()),

        "previewUrl" => {
            let id = req_str(a, "id")?;
            let cfg = b.cfg.lock().clone();
            let entry = b.library.get(&cfg, id)?;
            Ok(json!({ "url": clip_to_json(&entry)["url"] }))
        }

        "copyForDiscord" => {
            let id = req_str(a, "id")?.to_string();
            let start = a.get("start").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let end = a.get("end").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let cfg = b.cfg.lock().clone();
            let exe = require_ffmpeg(b)?;
            let enc = b.recorder.lock().encoder(&cfg, Some(&exe));
            let clip_path = Library::path_of(&cfg, &id)?;
            let info = b.library.info(&cfg, &id).ok();
            let b_p = Arc::clone(b);
            let id_p = id.clone();
            let out_path = share::for_discord(
                &cfg,
                &exe,
                enc.as_ref(),
                &clip_path,
                info.as_ref(),
                start,
                end,
                &move |frac| {
                    let pct = (frac * 100.0).clamp(0.0, 100.0);
                    b_p.send_progress(
                        "discord",
                        Some(&id_p),
                        pct,
                        &format!("Making a Discord copy… {}%", pct as i32),
                    );
                },
            )?;
            win32::copy_file_to_clipboard(&out_path)?;
            let size_bytes = std::fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
            let size_mb = ((size_bytes as f64 / 1_000_000.0) * 10.0).round() / 10.0;
            Ok(json!({ "sizeMB": size_mb }))
        }

        "getLink" => {
            let id = req_str(a, "id")?.to_string();
            let cfg = b.cfg.lock().clone();
            let expiry = match a.get("expiry").and_then(|v| v.as_str()) {
                Some("24h") => "24h",
                Some("72h") => "72h",
                Some("never") => "never",
                _ => cfg.link_expiry.as_str(),
            }
            .to_string();
            let start = a.get("start").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let end = a.get("end").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let exe = require_ffmpeg(b)?;
            let enc = b.recorder.lock().encoder(&cfg, Some(&exe));
            let clip_path = Library::path_of(&cfg, &id)?;
            let info = b.library.info(&cfg, &id).ok();
            let b_p = Arc::clone(b);
            let id_p = id.clone();
            let link = share::get_link(
                &exe,
                enc.as_ref(),
                &clip_path,
                info.as_ref(),
                &expiry,
                start,
                end,
                move |stage, frac| {
                    let pct = (frac * 100.0).clamp(0.0, 100.0);
                    b_p.send_progress(
                        "link",
                        Some(&id_p),
                        pct,
                        &format!("{stage}… {}%", pct as i32),
                    );
                },
            )?;
            if end - start < 0.5 {
                let _ = b
                    .library
                    .set_link(&cfg, &id, link.url.clone(), link.expires);
                if let Ok(entry) = b.library.get(&cfg, &id) {
                    b.send_event("clipUpdated", clip_to_json(&entry));
                }
            }
            let _ = win32::copy_text_to_clipboard(&link.url);
            Ok(json!({
                "url": link.url,
                "expires": if link.expires > 0 { Some(link.expires) } else { None },
            }))
        }

        "copyText" => {
            if let Some(text) = a.get("text").and_then(|v| v.as_str())
                && !text.is_empty()
            {
                win32::copy_text_to_clipboard(text)?;
            }
            Ok(Value::Null)
        }

        "showInFolder" => {
            let id = req_str(a, "id")?;
            let cfg = b.cfg.lock().clone();
            let path = Library::path_of(&cfg, id)?;
            win32::show_in_folder(&path);
            Ok(Value::Null)
        }

        "openUrl" => {
            if let Some(url) = a.get("url").and_then(|v| v.as_str())
                && (url.starts_with("https://")
                    || url.starts_with("http://")
                    || url.starts_with("ms-windows-store://pdp/"))
            {
                let _ = open::that(url);
            }
            Ok(Value::Null)
        }

        "addVideos" => {
            let picked = rfd::FileDialog::new()
                .set_title("Add videos to LiteClip")
                .add_filter(
                    "Videos",
                    &[
                        "mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "flv", "ts", "mts",
                        "m2ts",
                    ],
                )
                .pick_files();
            let Some(files) = picked else {
                return Ok(json!({ "added": 0 }));
            };
            let added = import_paths(b, &files)?;
            b.emit_state();
            Ok(json!({ "added": added }))
        }

        "medalScan" => {
            if let Some(ref job) = *b.medal_job.lock() {
                return Ok(json!({
                    "found": true,
                    "job": { "percent": job.percent, "text": job.text },
                }));
            }
            let cfg = b.cfg.lock().clone();
            let (found, folder) = medal::scan(&cfg, &b.library);
            let count = found.len();
            let bytes: u64 = found.iter().map(|c| c.bytes).sum();
            let named = found.iter().filter(|c| c.named).count();
            let named_bytes: u64 = found.iter().filter(|c| c.named).map(|c| c.bytes).sum();
            let unnamed = count - named;
            let unnamed_bytes = bytes.saturating_sub(named_bytes);
            *b.medal_scan_cache.lock() = Some(found);
            Ok(json!({
                "found": count > 0,
                "folder": folder.map(|p| p.to_string_lossy().into_owned()),
                "count": count,
                "bytes": bytes,
                "named": named,
                "namedBytes": named_bytes,
                "unnamed": unnamed,
                "unnamedBytes": unnamed_bytes,
                "medalRunning": medal::is_medal_running(),
                "job": Value::Null,
            }))
        }

        "medalImport" => {
            let move_files = a.get("mode").and_then(|v| v.as_str()) != Some("copy");
            let compress = a.get("compress").and_then(|v| v.as_bool()).unwrap_or(true);
            b.start_medal_import(move_files, compress)?;
            Ok(json!({ "started": true }))
        }

        "medalCancel" => {
            b.medal_cancel.store(true, Ordering::Relaxed);
            Ok(Value::Null)
        }

        "saveSettings" => {
            let s = a.get("settings").unwrap_or(&Value::Null);
            apply_settings(b, s)
        }

        "pickFolder" => {
            let cur = b.cfg.lock().clips_folder.clone();
            let mut dialog = rfd::FileDialog::new().set_title("Choose where LiteClip keeps your clips");
            if cur.is_dir() {
                dialog = dialog.set_directory(&cur);
            }
            match dialog.pick_folder() {
                Some(p) => Ok(json!({ "path": p.to_string_lossy() })),
                None => Ok(Value::Null),
            }
        }

        "setPaused" => {
            let paused = a.get("paused").and_then(|v| v.as_bool()).unwrap_or(false);
            let cfg = b.cfg.lock().clone();
            let exe = b.ffmpeg_exe.lock().clone();
            b.recorder.lock().set_paused(paused, &cfg, exe.as_ref());
            let st = b.state_json();
            b.send_event("state", st.clone());
            Ok(st)
        }

        "setHotkeyCapture" => {
            let active = a.get("active").and_then(|v| v.as_bool()).unwrap_or(false);
            if let Some(ref p) = *b.proxy.lock() {
                let _ = p.send_event(UserEvent::SetHotkeyCapture(active));
            }
            Ok(Value::Null)
        }

        "saveClipNow" => {
            let idx = a.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            b.trigger_save_hotkey(idx);
            Ok(Value::Null)
        }

        // ============================================================
        // Auto-Updater Commands
        // ============================================================
        "checkUpdate" => {
            b.spawn_update_check(true);
            Ok(Value::Null)
        }

        "installUpdate" => {
            b.spawn_update_install();
            Ok(Value::Null)
        }

        // ============================================================
        // Auth & Server Commands
        // ============================================================
        "serverHealth" => {
            if let Some(url) = a.get("serverUrl").and_then(|v| v.as_str())
                && !url.trim().is_empty()
            {
                let tmp = SquadClient::new(url.trim().to_string(), None);
                let h = b.rt.block_on(tmp.health())?;
                return Ok(serde_json::to_value(h)?);
            }
            let h = b.rt.block_on(b.client.health())?;
            Ok(serde_json::to_value(h)?)
        }

        "authLogin" => {
            let username = req_str(a, "username")?.trim().to_string();
            let password = req_str(a, "password")?.to_string();
            if let Some(url) = a.get("serverUrl").and_then(|v| v.as_str())
                && !url.trim().is_empty()
            {
                b.client.set_base_url(url.trim().to_string());
                let mut cfg = b.cfg.lock();
                cfg.server_url = b.client.base_url();
                let _ = cfg.save();
            }
            let auth = b.rt.block_on(b.client.login(LoginRequest { username, password }))?;
            complete_auth(b, auth.token, auth.user)
        }

        "authRegister" => {
            let username = req_str(a, "username")?.trim().to_string();
            let password = req_str(a, "password")?.to_string();
            let display_name = a
                .get("displayName")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            if let Some(url) = a.get("serverUrl").and_then(|v| v.as_str())
                && !url.trim().is_empty()
            {
                b.client.set_base_url(url.trim().to_string());
                let mut cfg = b.cfg.lock();
                cfg.server_url = b.client.base_url();
                let _ = cfg.save();
            }
            let auth = b.rt.block_on(b.client.register(RegisterRequest {
                username,
                display_name,
                password,
                avatar_color: None,
            }))?;
            complete_auth(b, auth.token, auth.user)
        }

        "authLogout" => {
            b.clear_incoming_call();
            b.voice.leave_room();
            *b.active_voice_label.lock() = None;
            *b.active_voice_squad_id.lock() = None;
            b.disconnect_ws();
            b.voice_rooms.lock().clear();
            b.client.set_token(None);
            *b.me.lock() = None;
            {
                let mut cfg = b.cfg.lock();
                cfg.auth_token.clear();
                let _ = cfg.save();
            }
            b.emit_state();
            b.send_event("authChanged", json!({ "user": Value::Null }));
            Ok(Value::Null)
        }

        "updateProfile" => {
            let display_name = a
                .get("displayName")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let avatar_color = a
                .get("avatarColor")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let user = b.rt.block_on(b.client.update_profile(UpdateProfileRequest {
                display_name,
                avatar_color,
            }))?;
            *b.me.lock() = Some(user.clone());
            b.emit_state();
            b.send_event("authChanged", json!({ "user": user }));
            Ok(serde_json::to_value(user)?)
        }

        "uploadAvatar" => {
            let data_b64 = req_str(a, "dataBase64")?;
            let content_type = a
                .get("contentType")
                .and_then(|v| v.as_str())
                .unwrap_or("image/png");
            let bytes = decode_base64(data_b64)?;
            let user = b
                .rt
                .block_on(b.client.upload_avatar(bytes, content_type))?;
            *b.me.lock() = Some(user.clone());
            b.emit_state();
            b.send_event("authChanged", json!({ "user": user }));
            Ok(serde_json::to_value(user)?)
        }

        "removeAvatar" => {
            let user = b.rt.block_on(b.client.delete_avatar())?;
            *b.me.lock() = Some(user.clone());
            b.emit_state();
            b.send_event("authChanged", json!({ "user": user }));
            Ok(serde_json::to_value(user)?)
        }

        // ============================================================
        // Squads, Albums, Squad Clips, Reactions & Comments
        // ============================================================
        "listSquads" => {
            let squads = b.rt.block_on(b.client.list_squads())?;
            if let Some(ws) = b.ws_handle.lock().clone() {
                for s in &squads {
                    let _ = ws.send_event(ClientEvent::SubscribeSquad {
                        squad_id: s.id.clone(),
                    });
                }
            }
            Ok(serde_json::to_value(squads)?)
        }

        "getSquad" => {
            let squad_id = req_str(a, "squadId")?;
            let detail = b.rt.block_on(b.client.get_squad(squad_id))?;
            // Sync server voice_states into local voice_rooms map
            {
                let mut map = b.voice_rooms.lock();
                for ch in &detail.channels {
                    if ch.kind == ChannelKind::Voice {
                        map.remove(&ch.id);
                    }
                }
                for vs in &detail.voice_states {
                    map.insert(vs.channel_id.clone(), vs.clone());
                }
            }
            if let Some(ws) = b.ws_handle.lock().clone() {
                let _ = ws.send_event(ClientEvent::SubscribeSquad {
                    squad_id: squad_id.to_string(),
                });
            }
            Ok(serde_json::to_value(detail)?)
        }

        "createSquad" => {
            let name = req_str(a, "name")?.trim().to_string();
            if name.is_empty() {
                bail!("Squad name can't be empty");
            }
            let icon_color = a
                .get("iconColor")
                .and_then(|v| v.as_str())
                .map(String::from);
            let detail = b
                .rt
                .block_on(b.client.create_squad(CreateSquadRequest { name, icon_color }))?;
            if let Some(ws) = b.ws_handle.lock().clone() {
                let _ = ws.send_event(ClientEvent::SubscribeSquad {
                    squad_id: detail.squad.id.clone(),
                });
            }
            Ok(serde_json::to_value(detail)?)
        }

        "joinSquad" => {
            let code = req_str(a, "inviteCode")?.trim().to_string();
            let detail = b.rt.block_on(b.client.join_squad(&code))?;
            if let Some(ws) = b.ws_handle.lock().clone() {
                let _ = ws.send_event(ClientEvent::SubscribeSquad {
                    squad_id: detail.squad.id.clone(),
                });
            }
            Ok(serde_json::to_value(detail)?)
        }

        "leaveSquad" => {
            let squad_id = req_str(a, "squadId")?;
            b.rt.block_on(b.client.leave_squad(squad_id))?;
            Ok(Value::Null)
        }

        "updateSquad" => {
            let squad_id = req_str(a, "squadId")?;
            let name = a
                .get("name")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let icon_color = a
                .get("iconColor")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let squad = b.rt.block_on(
                b.client
                    .update_squad(squad_id, UpdateSquadRequest { name, icon_color }),
            )?;
            Ok(serde_json::to_value(squad)?)
        }

        "regenerateInvite" => {
            let squad_id = req_str(a, "squadId")?;
            let squad = b.rt.block_on(b.client.regenerate_invite(squad_id))?;
            Ok(serde_json::to_value(squad)?)
        }

        "inviteSquadMember" => {
            let squad_id = req_str(a, "squadId")?;
            let username = req_str(a, "username")?.trim().trim_start_matches('@');
            let detail = b
                .rt
                .block_on(b.client.add_squad_member_by_username(squad_id, username))?;
            Ok(serde_json::to_value(detail)?)
        }

        "kickSquadMember" => {
            let squad_id = req_str(a, "squadId")?;
            let user_id = req_str(a, "userId")?;
            let detail = b
                .rt
                .block_on(b.client.kick_squad_member(squad_id, user_id))?;
            Ok(serde_json::to_value(detail)?)
        }

        "deleteSquad" => {
            let squad_id = req_str(a, "squadId")?;
            b.rt.block_on(b.client.delete_squad(squad_id))?;
            Ok(Value::Null)
        }

        "createChannel" => {
            let squad_id = req_str(a, "squadId")?;
            let name = req_str(a, "name")?.trim().to_string();
            let kind = match a.get("kind").and_then(|v| v.as_str()) {
                Some("voice") => ChannelKind::Voice,
                _ => ChannelKind::Text,
            };
            let ch = b
                .rt
                .block_on(b.client.create_channel(squad_id, CreateChannelRequest { name, kind }))?;
            Ok(serde_json::to_value(ch)?)
        }

        "renameChannel" => {
            let squad_id = req_str(a, "squadId")?;
            let channel_id = req_str(a, "channelId")?;
            let name = req_str(a, "name")?.trim();
            let ch = b
                .rt
                .block_on(b.client.rename_channel(squad_id, channel_id, name))?;
            Ok(serde_json::to_value(ch)?)
        }

        "deleteChannel" => {
            let squad_id = req_str(a, "squadId")?;
            let channel_id = req_str(a, "channelId")?;
            b.rt.block_on(b.client.delete_channel(squad_id, channel_id))?;
            Ok(Value::Null)
        }

        "createAlbum" => {
            let squad_id = req_str(a, "squadId")?;
            let name = req_str(a, "name")?.trim().to_string();
            let description = a
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let alb = b.rt.block_on(
                b.client
                    .create_album(squad_id, CreateAlbumRequest { name, description }),
            )?;
            Ok(serde_json::to_value(alb)?)
        }

        "deleteAlbum" => {
            let album_id = req_str(a, "albumId")?;
            b.rt.block_on(b.client.delete_album(album_id))?;
            Ok(Value::Null)
        }

        "listSquadClips" => {
            let squad_id = req_str(a, "squadId")?;
            let album_id = a.get("albumId").and_then(|v| v.as_str());
            let q = a.get("q").and_then(|v| v.as_str());
            let mut clips = b.rt.block_on(b.client.list_clips(squad_id, album_id, q))?;
            for c in &mut clips {
                hydrate_squad_clip(&b.client, c);
            }
            Ok(serde_json::to_value(clips)?)
        }

        "postClipToSquad" => {
            let local_id = req_str(a, "clipId")?.to_string();
            let squad_id = req_str(a, "squadId")?.to_string();
            let title = a
                .get("title")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let description = a
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let album_id = a
                .get("albumId")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(String::from);
            let channel_id = a
                .get("channelId")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(String::from);
            let start = a.get("start").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let end = a.get("end").and_then(|v| v.as_f64()).unwrap_or(0.0);

            let cfg = b.cfg.lock().clone();
            let exe = require_ffmpeg(b)?;
            let enc = b.recorder.lock().encoder(&cfg, Some(&exe));
            let entry = b.library.get(&cfg, &local_id)?;
            let info = b.library.info(&cfg, &local_id).ok();

            let b_p = Arc::clone(b);
            let id_p = local_id.clone();
            let (prepared_path, is_temp) = share::prepare_for_squad(
                &exe,
                enc.as_ref(),
                &entry.path,
                info.as_ref(),
                start,
                end,
                &move |frac| {
                    let pct = (frac * 50.0).clamp(0.0, 50.0);
                    b_p.send_progress(
                        "squadUpload",
                        Some(&id_p),
                        pct,
                        &format!("Preparing clip… {}%", pct as i32),
                    );
                },
            )?;

            let trimmed = end - start >= 0.5;
            let upload_dur = if trimmed {
                end - start
            } else {
                entry.duration
            };

            let b_u = Arc::clone(b);
            let id_u = local_id.clone();
            let progress_cb: Arc<dyn Fn(u64, u64) + Send + Sync> = Arc::new(move |done, total| {
                let frac = if total > 0 {
                    done as f64 / total as f64
                } else {
                    0.0
                };
                let pct = 50.0 + (frac * 50.0).clamp(0.0, 50.0);
                b_u.send_progress(
                    "squadUpload",
                    Some(&id_u),
                    pct,
                    &format!("Uploading to Squad… {}%", pct as i32),
                );
            });

            let params = UploadClipParams {
                file_path: prepared_path.clone(),
                thumb_path: entry.thumb_path.clone().filter(|p| p.is_file()),
                title: title.unwrap_or_else(|| entry.title.clone()),
                description,
                game: entry.game.clone(),
                duration: upload_dur,
                width: entry.width,
                height: entry.height,
                album_id,
                post_channel_id: channel_id,
            };

            let res = b
                .rt
                .block_on(b.client.upload_clip(&squad_id, params, Some(progress_cb)));
            if is_temp {
                let _ = std::fs::remove_file(&prepared_path);
            }
            let mut uploaded = res?;
            hydrate_squad_clip(&b.client, &mut uploaded);
            Ok(serde_json::to_value(uploaded)?)
        }

        "postClipToChannel" => {
            let local_id = req_str(a, "clipId")?.to_string();
            let channel_id = req_str(a, "channelId")?.to_string();
            let content = a
                .get("content")
                .or_else(|| a.get("title"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let reply_to_id = a
                .get("replyToId")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(String::from);
            let start = a.get("start").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let end = a.get("end").and_then(|v| v.as_f64()).unwrap_or(0.0);

            let cfg = b.cfg.lock().clone();
            let exe = require_ffmpeg(b)?;
            let enc = b.recorder.lock().encoder(&cfg, Some(&exe));
            let entry = b.library.get(&cfg, &local_id)?;
            let info = b.library.info(&cfg, &local_id).ok();

            let b_p = Arc::clone(b);
            let id_p = local_id.clone();
            let (prepared_path, is_temp) = share::prepare_for_squad(
                &exe,
                enc.as_ref(),
                &entry.path,
                info.as_ref(),
                start,
                end,
                &move |frac| {
                    let pct = (frac * 55.0).clamp(0.0, 55.0);
                    b_p.send_progress(
                        "squadUpload",
                        Some(&id_p),
                        pct,
                        &format!("Preparing clip… {}%", pct as i32),
                    );
                },
            )?;

            b.send_progress("squadUpload", Some(&local_id), 65.0, "Uploading clip to chat…");
            let upload_res = b
                .rt
                .block_on(b.client.upload_attachment(&channel_id, &prepared_path));
            if is_temp {
                let _ = std::fs::remove_file(&prepared_path);
            }
            let att = upload_res?;
            b.send_progress("squadUpload", Some(&local_id), 95.0, "Sending message…");

            let mut msg = b.rt.block_on(b.client.send_message(
                &channel_id,
                SendMessageRequest {
                    content,
                    clip_id: None,
                    attachment_id: Some(att.id),
                    reply_to_id,
                },
            ))?;
            hydrate_message(&b.client, &mut msg);
            Ok(serde_json::to_value(msg)?)
        }

        "deleteSquadClip" => {
            let clip_id = req_str(a, "clipId")?;
            b.rt.block_on(b.client.delete_clip(clip_id))?;
            Ok(Value::Null)
        }

        "toggleReaction" => {
            let clip_id = req_str(a, "clipId")?;
            let emoji = req_str(a, "emoji")?;
            let reactions = b.rt.block_on(b.client.toggle_reaction(clip_id, emoji))?;
            Ok(serde_json::to_value(reactions)?)
        }

        "listClipComments" => {
            let clip_id = req_str(a, "clipId")?;
            let comments = b.rt.block_on(b.client.list_comments(clip_id))?;
            Ok(serde_json::to_value(comments)?)
        }

        "postClipComment" => {
            let clip_id = req_str(a, "clipId")?;
            let content = req_str(a, "content")?.trim();
            if content.is_empty() {
                bail!("Comment can't be empty");
            }
            let c = b.rt.block_on(b.client.post_comment(clip_id, content))?;
            Ok(serde_json::to_value(c)?)
        }

        // ============================================================
        // Chat, Attachments & Direct Messages
        // ============================================================
        "listMessages" => {
            let channel_id = req_str(a, "channelId")?;
            let before = a.get("before").and_then(|v| v.as_i64());
            let limit = a.get("limit").and_then(|v| v.as_i64()).or(Some(80));
            let q = a.get("q").and_then(|v| v.as_str());
            let pinned = a.get("pinned").and_then(|v| v.as_bool()).unwrap_or(false);
            let mut msgs = b.rt.block_on(
                b.client
                    .list_messages_filtered(channel_id, before, limit, q, pinned),
            )?;
            for m in &mut msgs {
                hydrate_message(&b.client, m);
            }
            Ok(serde_json::to_value(msgs)?)
        }

        "sendMessage" => {
            let channel_id = req_str(a, "channelId")?;
            let content = a
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let clip_id = a
                .get("clipId")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(String::from);
            let attachment_id = a
                .get("attachmentId")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(String::from);
            let reply_to_id = a
                .get("replyToId")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(String::from);
            if content.is_empty() && clip_id.is_none() && attachment_id.is_none() {
                bail!("Message can't be empty");
            }
            let mut msg = b.rt.block_on(b.client.send_message(
                channel_id,
                SendMessageRequest {
                    content,
                    clip_id,
                    attachment_id,
                    reply_to_id,
                },
            ))?;
            hydrate_message(&b.client, &mut msg);
            Ok(serde_json::to_value(msg)?)
        }

        "editMessage" => {
            let message_id = req_str(a, "messageId")?;
            let content = req_str(a, "content")?.trim();
            if content.is_empty() {
                bail!("Message can't be empty");
            }
            let mut msg = b.rt.block_on(b.client.edit_message(message_id, content))?;
            hydrate_message(&b.client, &mut msg);
            Ok(serde_json::to_value(msg)?)
        }

        "deleteMessage" => {
            let message_id = req_str(a, "messageId")?;
            b.rt.block_on(b.client.delete_message(message_id))?;
            Ok(Value::Null)
        }

        "toggleMessageReaction" => {
            let message_id = req_str(a, "messageId")?;
            let emoji = req_str(a, "emoji")?;
            let reactions = b
                .rt
                .block_on(b.client.toggle_message_reaction(message_id, emoji))?;
            Ok(serde_json::to_value(reactions)?)
        }

        "togglePinMessage" => {
            let message_id = req_str(a, "messageId")?;
            let mut msg = b.rt.block_on(b.client.toggle_pin_message(message_id))?;
            hydrate_message(&b.client, &mut msg);
            Ok(serde_json::to_value(msg)?)
        }

        "sendTyping" => {
            let channel_id = req_str(a, "channelId")?.to_string();
            if let Some(ws) = b.ws_handle.lock().clone() {
                let _ = ws.send_event(ClientEvent::Typing { channel_id });
            }
            Ok(Value::Null)
        }

        "attachFileToChannel" => {
            let channel_id = req_str(a, "channelId")?;
            let reply_to_id = a
                .get("replyToId")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(String::from);
            let Some(file_path) = rfd::FileDialog::new()
                .set_title("Attach file to message")
                .pick_file()
            else {
                return Ok(Value::Null);
            };
            let att = b
                .rt
                .block_on(b.client.upload_attachment(channel_id, &file_path))?;
            let mut msg = b.rt.block_on(b.client.send_message(
                channel_id,
                SendMessageRequest {
                    content: String::new(),
                    clip_id: None,
                    attachment_id: Some(att.id),
                    reply_to_id,
                },
            ))?;
            hydrate_message(&b.client, &mut msg);
            Ok(serde_json::to_value(msg)?)
        }

        "pasteAttachment" => {
            let channel_id = req_str(a, "channelId")?;
            let filename = a
                .get("filename")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("pasted-image.png");
            let content_type = a
                .get("contentType")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("image/png");
            let data_b64 = req_str(a, "dataBase64")?;
            let caption = a
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let reply_to_id = a
                .get("replyToId")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(String::from);
            let bytes = decode_base64(data_b64)?;
            if bytes.is_empty() || bytes.len() > 25 * 1024 * 1024 {
                bail!("Pasted file must be under 25 MB");
            }
            let att = b.rt.block_on(b.client.upload_attachment_bytes(
                channel_id,
                filename,
                content_type,
                bytes,
            ))?;
            let mut msg = b.rt.block_on(b.client.send_message(
                channel_id,
                SendMessageRequest {
                    content: caption,
                    clip_id: None,
                    attachment_id: Some(att.id),
                    reply_to_id,
                },
            ))?;
            hydrate_message(&b.client, &mut msg);
            Ok(serde_json::to_value(msg)?)
        }

        "listDms" => {
            let dms = b.rt.block_on(b.client.list_dms())?;
            Ok(serde_json::to_value(dms)?)
        }

        "createDm" => {
            let username = req_str(a, "username")?.trim().trim_start_matches('@');
            let dm = b.rt.block_on(b.client.create_dm(username))?;
            Ok(serde_json::to_value(dm)?)
        }

        "createGroupDm" => {
            let name = a
                .get("name")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let usernames: Vec<String> = a
                .get("usernames")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.trim().trim_start_matches('@').to_string()))
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let conv = b.rt.block_on(b.client.create_group_dm(name, usernames))?;
            Ok(serde_json::to_value(conv)?)
        }

        "updateGroupDm" => {
            let channel_id = req_str(a, "channelId")?;
            let name = req_str(a, "name")?.trim();
            let conv = b.rt.block_on(b.client.update_group_dm(channel_id, name))?;
            Ok(serde_json::to_value(conv)?)
        }

        "addGroupMember" => {
            let channel_id = req_str(a, "channelId")?;
            let username = req_str(a, "username")?.trim().trim_start_matches('@');
            let conv = b
                .rt
                .block_on(b.client.add_group_member(channel_id, username))?;
            Ok(serde_json::to_value(conv)?)
        }

        "leaveGroupDm" => {
            let channel_id = req_str(a, "channelId")?;
            b.rt.block_on(b.client.leave_group_dm(channel_id))?;
            Ok(Value::Null)
        }

        "closeDm" => {
            let channel_id = req_str(a, "channelId")?;
            b.rt.block_on(b.client.close_dm(channel_id))?;
            Ok(Value::Null)
        }

        "declineCall" => {
            b.clear_incoming_call();
            let channel_id = req_str(a, "channelId")?.to_string();
            if let Some(ws) = b.ws_handle.lock().clone() {
                let _ = ws.send_event(ClientEvent::DeclineCall { channel_id });
            }
            Ok(Value::Null)
        }

        "setPresenceStatus" => {
            let status = match a.get("status").and_then(|v| v.as_str()).unwrap_or("online") {
                "idle" => "idle",
                "dnd" => "dnd",
                _ => "online",
            };
            *b.presence_status.lock() = status.to_string();
            b.dnd.store(status == "dnd", Ordering::Relaxed);
            if status == "dnd" {
                b.tones.stop_ring();
            }
            if let Some(ws) = b.ws_handle.lock().clone() {
                let _ = ws.send_event(ClientEvent::UpdatePresence {
                    status: status.to_string(),
                });
            }
            Ok(Value::Null)
        }

        "setMutedChannels" => {
            let ids = a
                .get("channelIds")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            *b.muted_channels.lock() = ids;
            Ok(Value::Null)
        }

        // ============================================================
        // Friends & User Search
        // ============================================================
        "listFriends" => {
            let friends = b.rt.block_on(b.client.list_friends())?;
            Ok(serde_json::to_value(friends)?)
        }

        "searchUsers" => {
            let q = a.get("query").and_then(|v| v.as_str()).unwrap_or("").trim();
            if q.is_empty() {
                return Ok(json!([]));
            }
            let users = b.rt.block_on(b.client.search_users(q))?;
            Ok(serde_json::to_value(users)?)
        }

        "sendFriendRequest" => {
            let username = req_str(a, "username")?.trim().trim_start_matches('@');
            let entry = b.rt.block_on(b.client.send_friend_request(username))?;
            Ok(serde_json::to_value(entry)?)
        }

        "acceptFriend" => {
            let user_id = req_str(a, "userId")?;
            let entry = b.rt.block_on(b.client.accept_friend(user_id))?;
            Ok(serde_json::to_value(entry)?)
        }

        "removeFriend" => {
            let user_id = req_str(a, "userId")?;
            b.rt.block_on(b.client.remove_friend(user_id))?;
            Ok(Value::Null)
        }

        "listBlocked" => {
            let users = b.rt.block_on(b.client.list_blocked())?;
            {
                let mut set = b.blocked_ids.lock();
                set.clear();
                for u in &users {
                    set.insert(u.id.clone());
                }
            }
            Ok(serde_json::to_value(users)?)
        }

        "blockUser" => {
            let user_id = req_str(a, "userId")?;
            let blocked = b.rt.block_on(b.client.block_user(user_id))?;
            b.blocked_ids.lock().insert(blocked.id.clone());
            Ok(serde_json::to_value(blocked)?)
        }

        "unblockUser" => {
            let user_id = req_str(a, "userId")?;
            b.rt.block_on(b.client.unblock_user(user_id))?;
            b.blocked_ids.lock().remove(user_id);
            Ok(Value::Null)
        }

        // ============================================================
        // Native Rust Voice Engine Controls
        // ============================================================
        "listAudioDevices" => Ok(json!({
            "inputs": VoiceEngine::list_input_devices(),
            "outputs": VoiceEngine::list_output_devices(),
        })),

        "joinVoice" => {
            b.clear_incoming_call();
            let channel_id = req_str(a, "channelId")?.to_string();
            let label = a
                .get("label")
                .and_then(|v| v.as_str())
                .unwrap_or("Voice Channel")
                .to_string();
            let squad_id = a
                .get("squadId")
                .and_then(|v| v.as_str())
                .map(String::from);
            let Some(ws) = b.ws_handle.lock().clone() else {
                bail!("Not connected to LiteClip server");
            };
            if b.voice.status().connected {
                let _ = ws.send_event(ClientEvent::LeaveVoice);
                b.voice.leave_room();
            }
            *b.active_voice_label.lock() = Some(label);
            *b.active_voice_squad_id.lock() = squad_id;
            let st = b.voice.status();
            ws.send_event(ClientEvent::JoinVoice {
                channel_id,
                muted: st.muted,
                deafened: st.deafened,
            })?;
            Ok(b.voice_status_json())
        }

        "leaveVoice" => {
            b.tones.stop_ring();
            let was_connected = b.voice.status().connected;
            if let Some(ws) = b.ws_handle.lock().clone() {
                let _ = ws.send_event(ClientEvent::LeaveVoice);
            }
            b.voice.leave_room();
            *b.active_voice_label.lock() = None;
            *b.active_voice_squad_id.lock() = None;
            if was_connected {
                b.tones.play_leave(b.output_device_opt());
            }
            let vs = b.voice_status_json();
            b.send_event("voiceState", vs.clone());
            Ok(vs)
        }

        "setVoiceQuick" => {
            let mut cfg = b.cfg.lock().clone();
            if let Some(v) = a.get("inputDevice").and_then(|v| v.as_str()) {
                cfg.voice_input_device = v.trim().to_string();
            }
            if let Some(v) = a.get("outputDevice").and_then(|v| v.as_str()) {
                cfg.voice_output_device = v.trim().to_string();
            }
            if let Some(v) = a.get("autoGain").and_then(|v| v.as_bool()) {
                cfg.voice_auto_gain = v;
            }
            if let Some(v) = a.get("echoCancellation").and_then(|v| v.as_bool()) {
                cfg.voice_echo_cancellation = v;
            }
            if let Some(v) = a.get("noiseSuppression").and_then(|v| v.as_bool()) {
                cfg.voice_noise_suppression = v;
            }
            if let Some(v) = a.get("inputGain").and_then(|v| v.as_f64()) {
                cfg.voice_input_gain = (v as f32).clamp(0.0, 2.5);
            }
            if let Some(v) = a.get("outputVolume").and_then(|v| v.as_f64()) {
                cfg.voice_output_volume = (v as f32).clamp(0.0, 2.0);
            }
            let _ = cfg.save();
            *b.cfg.lock() = cfg.clone();
            apply_voice_config(&b.voice, &cfg);
            let st = b.state_json();
            b.send_event("state", st.clone());
            Ok(st)
        }

        "setVoiceMute" => {
            let muted = a.get("muted").and_then(|v| v.as_bool()).unwrap_or(false);
            b.voice.set_muted(muted);
            b.tones.play(
                if muted { SfxKind::MicMute } else { SfxKind::MicUnmute },
                b.output_device_opt(),
            );
            let st = b.voice.status();
            if let Some(ws) = b.ws_handle.lock().clone()
                && st.connected
            {
                let _ = ws.send_event(ClientEvent::UpdateVoiceState {
                    muted: st.muted,
                    deafened: st.deafened,
                    speaking: false,
                });
            }
            let vs = b.voice_status_json();
            b.send_event("voiceState", vs.clone());
            Ok(vs)
        }

        "setVoiceDeafen" => {
            let deafened = a.get("deafened").and_then(|v| v.as_bool()).unwrap_or(false);
            b.voice.set_deafened(deafened);
            b.tones.play(
                if deafened { SfxKind::DeafenOn } else { SfxKind::DeafenOff },
                b.output_device_opt(),
            );
            let st = b.voice.status();
            if let Some(ws) = b.ws_handle.lock().clone()
                && st.connected
            {
                let _ = ws.send_event(ClientEvent::UpdateVoiceState {
                    muted: st.muted,
                    deafened: st.deafened,
                    speaking: false,
                });
            }
            let vs = b.voice_status_json();
            b.send_event("voiceState", vs.clone());
            Ok(vs)
        }

        "saveClip" => {
            b.trigger_save_hotkey(0);
            Ok(Value::Null)
        }

        "playSfx" => {
            let kind = match a.get("kind").and_then(|v| v.as_str()).unwrap_or("") {
                "voiceJoin" => Some(SfxKind::VoiceJoin),
                "voiceLeave" => Some(SfxKind::VoiceLeave),
                "peerJoin" => Some(SfxKind::PeerJoin),
                "peerLeave" => Some(SfxKind::PeerLeave),
                "micMute" => Some(SfxKind::MicMute),
                "micUnmute" => Some(SfxKind::MicUnmute),
                "deafenOn" => Some(SfxKind::DeafenOn),
                "deafenOff" => Some(SfxKind::DeafenOff),
                "messageIn" => Some(SfxKind::MessageIn),
                "clipSaved" => Some(SfxKind::ClipSaved),
                _ => None,
            };
            if let Some(k) = kind {
                b.tones.play(k, b.output_device_opt());
            }
            Ok(Value::Null)
        }

        "setPeerVolume" => {
            let user_id = req_str(a, "userId")?;
            let vol = a.get("volume").and_then(|v| v.as_f64()).unwrap_or(1.0) as f32;
            b.voice.set_peer_volume(user_id, vol);
            Ok(b.voice_status_json())
        }

        "setPeerMuted" => {
            let user_id = req_str(a, "userId")?;
            let muted = a.get("muted").and_then(|v| v.as_bool()).unwrap_or(false);
            b.voice.set_peer_muted(user_id, muted);
            Ok(b.voice_status_json())
        }

        "voiceStatus" => Ok(b.voice_status_json()),

        _ => bail!("Unknown command: {cmd}"),
    }
}

fn complete_auth(
    b: &Arc<AppBackend>,
    token: String,
    user: liteclip_protocol::UserPublic,
) -> Result<Value> {
    b.client.set_token(Some(token.clone()));
    *b.me.lock() = Some(user.clone());
    {
        let mut cfg = b.cfg.lock();
        cfg.auth_token = token;
        cfg.username = user.username.clone();
        let _ = cfg.save();
    }
    b.connect_ws();
    b.emit_state();
    b.send_event("authChanged", json!({ "user": user }));
    Ok(serde_json::to_value(user)?)
}

fn apply_settings(b: &Arc<AppBackend>, s: &Value) -> Result<Value> {
    let prev = b.cfg.lock().clone();
    let mut next = prev.clone();
    let mut errors: Vec<String> = Vec::new();

    if let Some(hks) = s.get("hotkeys").and_then(|v| v.as_array()) {
        if hks.is_empty() || hks.len() > 6 {
            bail!("Pick 1 to 6 hotkeys");
        }
        let mut parsed = Vec::with_capacity(hks.len());
        let mut seen = std::collections::HashSet::new();
        let mut dup = false;
        for hk in hks {
            let key = hk
                .get("key")
                .and_then(|v| v.as_str())
                .unwrap_or("F8")
                .trim()
                .to_string();
            let seconds = hk
                .get("seconds")
                .and_then(|v| v.as_i64())
                .unwrap_or(30)
                .clamp(5, 300) as i32;
            let full = hk.get("quality").and_then(|v| v.as_str()) == Some("full");
            let mut parts: Vec<String> = key
                .to_ascii_lowercase()
                .split('+')
                .map(String::from)
                .collect();
            parts.sort();
            if !seen.insert(parts.join("+")) {
                dup = true;
            }
            parsed.push(ClipKey::new(key, seconds, full));
        }
        if dup {
            errors.push("Two hotkeys can't use the same keys – kept the previous ones".into());
        } else {
            next.hotkeys = parsed;
        }
    }

    if let Some(fps) = s.get("fps").and_then(|v| v.as_i64()) {
        next.fps = if fps == 0 {
            0
        } else {
            (fps as i32).clamp(24, 144)
        };
    }
    if let Some(q) = s.get("quality").and_then(|v| v.as_str()) {
        next.set_quality_preset(q);
    }
    if let Some(v) = s.get("mic").and_then(|v| v.as_bool()) {
        next.mic = v;
    }
    if let Some(v) = s.get("discord").and_then(|v| v.as_bool()) {
        next.discord = v;
    }
    if let Some(v) = s.get("squadSync").and_then(|v| v.as_bool()) {
        next.squad_sync = v;
    }
    if let Some(v) = s.get("squadCode").and_then(|v| v.as_str()) {
        next.squad_code = liteclip_core::config::normalize_squad_code(v);
    }
    if let Some(v) = s.get("squadName").and_then(|v| v.as_str()) {
        next.squad_name = v.trim().chars().take(32).collect();
    }
    if let Some(v) = s.get("maxStorageGB").and_then(|v| v.as_i64()) {
        next.max_storage_gb = (v as i32).clamp(1, 10_000);
    }
    if let Some(v) = s.get("startWithWindows").and_then(|v| v.as_bool()) {
        next.start_with_windows = v;
    }
    if let Some(v) = s.get("clipsFolder").and_then(|v| v.as_str())
        && !v.trim().is_empty()
    {
        next.clips_folder = PathBuf::from(v.trim());
    }
    if let Some(v) = s.get("linkExpiry").and_then(|v| v.as_str())
        && matches!(v, "24h" | "72h" | "never")
    {
        next.link_expiry = v.to_string();
    }
    if let Some(v) = s.get("accent").and_then(|v| v.as_str())
        && Config::is_color(v)
    {
        next.accent = v.to_ascii_lowercase();
    }

    // Extended Squads & Voice settings
    if let Some(v) = s.get("serverUrl").and_then(|v| v.as_str())
        && !v.trim().is_empty()
    {
        next.server_url = v.trim().trim_end_matches('/').to_string();
    }
    if let Some(v) = s.get("voiceNoiseSuppression").and_then(|v| v.as_bool()) {
        next.voice_noise_suppression = v;
    }
    if let Some(v) = s.get("voiceEchoCancellation").and_then(|v| v.as_bool()) {
        next.voice_echo_cancellation = v;
    }
    if let Some(v) = s.get("voiceAutoGain").and_then(|v| v.as_bool()) {
        next.voice_auto_gain = v;
    }
    if let Some(v) = s.get("voiceInputGain").and_then(|v| v.as_f64()) {
        next.voice_input_gain = (v as f32).clamp(0.0, 2.5);
    }
    if let Some(v) = s.get("voiceVadThresholdDb").and_then(|v| v.as_f64()) {
        next.voice_vad_threshold_db = (v as f32).clamp(-70.0, -10.0);
    }
    if let Some(v) = s.get("voicePushToTalk").and_then(|v| v.as_bool()) {
        next.voice_push_to_talk = v;
    }
    if let Some(v) = s.get("voicePttKey").and_then(|v| v.as_str())
        && !v.trim().is_empty()
    {
        next.voice_ptt_key = v.trim().to_string();
    }
    if let Some(v) = s.get("voiceInputDevice").and_then(|v| v.as_str()) {
        next.voice_input_device = v.trim().to_string();
    }
    if let Some(v) = s.get("voiceOutputDevice").and_then(|v| v.as_str()) {
        next.voice_output_device = v.trim().to_string();
    }
    if let Some(v) = s.get("voiceOutputVolume").and_then(|v| v.as_f64()) {
        next.voice_output_volume = (v as f32).clamp(0.0, 2.0);
    }

    // Persist & apply side effects
    let _ = std::fs::create_dir_all(&next.clips_folder);
    next.save()?;
    *b.cfg.lock() = next.clone();

    if next.start_with_windows != prev.start_with_windows
        && let Ok(exe) = std::env::current_exe()
    {
        let _ = win32::set_autostart(next.start_with_windows, &exe);
    }

    let folder_changed = next.clips_folder != prev.clips_folder;
    if folder_changed && let Some(ref p) = *b.proxy.lock() {
        let _ = p.send_event(UserEvent::RemapClipsFolder(next.clips_folder.clone()));
    }

    if next.max_storage_gb < prev.max_storage_gb {
        b.library.enforce_cap(&next, None);
    }

    let rec_changed = next.fps != prev.fps
        || next.quality != prev.quality
        || next.mic != prev.mic
        || next.discord != prev.discord
        || next.buffer_seconds() != prev.buffer_seconds();
    if rec_changed {
        let exe = b.ffmpeg_exe.lock().clone();
        let mut rec = b.recorder.lock();
        if !rec.is_paused() && exe.is_some() {
            rec.start(&next, exe.as_ref());
        }
    }

    apply_voice_config(&b.voice, &next);
    if next.server_url != prev.server_url {
        b.client.set_base_url(next.server_url.clone());
    }

    let hotkeys_changed = next.hotkeys != prev.hotkeys;
    let accent_changed = !next.accent.eq_ignore_ascii_case(&prev.accent);
    if (hotkeys_changed || accent_changed)
        && let Some(ref p) = *b.proxy.lock()
    {
        let _ = p.send_event(UserEvent::SettingsApplied {
            hotkeys_changed,
            accent_changed,
        });
    }

    if folder_changed || next.max_storage_gb < prev.max_storage_gb {
        b.send_event("clipsChanged", json!({}));
    }
    b.emit_state();

    Ok(json!({
        "settings": settings_to_json(&next),
        "errors": errors,
    }))
}

fn import_paths(b: &Arc<AppBackend>, paths: &[PathBuf]) -> Result<usize> {
    if paths.is_empty() {
        return Ok(0);
    }
    let cfg = b.cfg.lock().clone();
    let exe = require_ffmpeg(b)?;
    let enc = b.recorder.lock().encoder(&cfg, Some(&exe));
    let b_p = Arc::clone(b);
    let added = b.library.import_files(
        &cfg,
        &exe,
        enc.as_ref(),
        paths,
        &move |idx, total, frac| {
            let pct = ((idx as f64 + frac) * 100.0 / total.max(1) as f64).clamp(0.0, 100.0);
            let text = if total <= 1 {
                format!("Adding video… {}%", (frac * 100.0) as i32)
            } else {
                format!("Adding video {} of {}…", idx + 1, total)
            };
            b_p.send_progress("import", None, pct, &text);
        },
    )?;
    b.send_progress("import", None, 100.0, "Done");
    Ok(added)
}

fn require_ffmpeg(b: &AppBackend) -> Result<PathBuf> {
    b.ffmpeg_exe
        .lock()
        .clone()
        .ok_or_else(|| anyhow!("FFmpeg is still downloading — try again in a few seconds."))
}

fn req_str<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v.get(key)
        .and_then(|x| x.as_str())
        .ok_or_else(|| anyhow!("Missing parameter: {key}"))
}

fn parse_mix(val: Option<&Value>) -> Vec<TrackMix> {
    let Some(arr) = val.and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let track = item.get("track").and_then(|v| v.as_i64())? as i32;
            let muted = item.get("muted").and_then(|v| v.as_bool()).unwrap_or(false);
            let volume = item
                .get("volume")
                .and_then(|v| v.as_f64())
                .unwrap_or(1.0)
                .clamp(0.0, 2.0);
            Some(TrackMix {
                track: track.max(0),
                muted,
                volume,
            })
        })
        .collect()
}

fn generate_squad_code() -> String {
    const CHARS: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let raw = uuid::Uuid::new_v4().as_bytes().to_vec();
    let part = |off: usize| -> String {
        (0..4)
            .map(|i| CHARS[(raw[(off + i) % raw.len()] as usize) % CHARS.len()] as char)
            .collect()
    };
    format!("{}-{}-{}", part(0), part(4), part(8))
}

pub fn abs_authed_url(client: &SquadClient, path: &str) -> String {
    let abs = client.absolute_url(path);
    if let Some(tok) = client.token() {
        if abs.contains("token=") {
            abs
        } else if abs.contains('?') {
            format!("{abs}&token={tok}")
        } else {
            format!("{abs}?token={tok}")
        }
    } else {
        abs
    }
}

pub fn hydrate_squad_clip(client: &SquadClient, clip: &mut SquadClip) {
    clip.stream_url = abs_authed_url(client, &clip.stream_url);
    if let Some(ref tu) = clip.thumb_url {
        clip.thumb_url = Some(abs_authed_url(client, tu));
    }
}

pub fn hydrate_message(client: &SquadClient, msg: &mut ChatMessage) {
    if let Some(ref mut c) = msg.clip {
        hydrate_squad_clip(client, c);
    }
    if let Some(ref mut att) = msg.attachment {
        att.url = abs_authed_url(client, &att.url);
    }
}

fn decode_base64(input: &str) -> Result<Vec<u8>> {
    let raw = input
        .split_once("base64,")
        .map(|(_, r)| r)
        .unwrap_or(input);
    let mut out = Vec::with_capacity(raw.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in raw.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => bail!("Invalid base64 attachment data"),
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Ok(out)
}

fn clean_error(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(idx) = trimmed.find(": ")
        && trimmed[..idx].starts_with("HTTP ")
    {
        return trimmed[idx + 2..].trim().to_string();
    }
    trimmed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::encode_path_segment;

    #[test]
    fn percent_encodes_clip_filenames_with_spaces_and_symbols() {
        assert_eq!(
            encode_path_segment("Clip 2026-11-29 #1 (100%).mp4"),
            "Clip%202026-11-29%20%231%20%28100%25%29.mp4"
        );
        assert_eq!(encode_path_segment("simple_clip-1.mp4"), "simple_clip-1.mp4");
    }

    #[test]
    fn generates_valid_squad_code_format() {
        let code = generate_squad_code();
        let parts: Vec<&str> = code.split('-').collect();
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|p| p.len() == 4));
    }

    #[test]
    fn parses_track_mix_and_clamps_volume() {
        let v = json!([
            { "track": 1, "muted": false, "volume": 1.5 },
            { "track": 2, "muted": true, "volume": 9.9 },
        ]);
        let mix = parse_mix(Some(&v));
        assert_eq!(mix.len(), 2);
        assert_eq!(mix[0].track, 1);
        assert!(!mix[0].muted);
        assert!((mix[0].volume - 1.5).abs() < 1e-6);
        assert_eq!(mix[1].track, 2);
        assert!(mix[1].muted);
        assert!((mix[1].volume - 2.0).abs() < 1e-6);
    }

    #[test]
    fn hydrates_authed_server_media_urls() {
        let client = SquadClient::new(
            "https://liteclip.labeltranslator.com".into(),
            Some("tok123".into()),
        );
        assert_eq!(
            abs_authed_url(&client, "/api/clips/abc/stream"),
            "https://liteclip.labeltranslator.com/api/clips/abc/stream?token=tok123"
        );
        assert_eq!(
            abs_authed_url(&client, "/api/clips/abc/stream?quality=hd"),
            "https://liteclip.labeltranslator.com/api/clips/abc/stream?quality=hd&token=tok123"
        );
    }
}
