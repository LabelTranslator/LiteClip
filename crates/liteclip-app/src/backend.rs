use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

use liteclip_core::{
    ClipEntry, Config, Ffmpeg, Library, MedalClip, TimelineData, clock, medal, updater, win32,
};
use liteclip_net::{CallTonePlayer, SfxKind, SquadClient, VoiceEngine, WsHandle, WsIncoming};
use liteclip_protocol::{ClientEvent, FriendStatus, ServerEvent, UserPublic, VoiceRoomState};
use parking_lot::Mutex;
use serde_json::{Value, json};
use tao::event_loop::EventLoopProxy;

use crate::recorder::RecorderController;

#[derive(Debug)]
pub enum UserEvent {
    EvalJs(String),
    IpcMessage(String),
    DroppedFiles(Vec<PathBuf>),
    RemapClipsFolder(PathBuf),
    SetFullscreen(bool),
    SetHotkeyCapture(bool),
    SettingsApplied {
        hotkeys_changed: bool,
        accent_changed: bool,
    },
    ShowWindow(Option<String>),
    IncomingCallWake,
    CloseWindowNow,
    QuitForUpdate(PathBuf),
    Tick,
}

#[derive(Debug, Clone)]
pub struct MedalJobStatus {
    pub percent: i32,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct UpdateBanner {
    pub version: String,
    pub size: u64,
    pub installing: bool,
    pub progress_text: String,
}

pub struct AppBackend {
    pub cfg: Mutex<Config>,
    pub library: Arc<Library>,
    pub recorder: Mutex<RecorderController>,
    pub ffmpeg_exe: Mutex<Option<PathBuf>>,
    pub ffmpeg_downloading: AtomicBool,
    pub client: SquadClient,
    pub voice: Arc<VoiceEngine>,
    pub rt: tokio::runtime::Runtime,
    pub proxy: Mutex<Option<EventLoopProxy<UserEvent>>>,

    // Auth / Social live state
    pub me: Mutex<Option<UserPublic>>,
    pub ws_handle: Mutex<Option<WsHandle>>,
    pub ws_connected: AtomicBool,
    pub voice_rooms: Mutex<HashMap<String, VoiceRoomState>>,
    pub active_voice_label: Mutex<Option<String>>,
    pub active_voice_squad_id: Mutex<Option<String>>,
    pub pending_incoming_call: Mutex<Option<Value>>,
    pub dnd: AtomicBool,
    pub presence_status: Mutex<String>,
    pub blocked_ids: Mutex<HashSet<String>>,
    pub muted_channels: Mutex<HashSet<String>>,
    pub tones: CallTonePlayer,

    // Medal background import state
    pub medal_scan_cache: Mutex<Option<Vec<MedalClip>>>,
    pub medal_job: Mutex<Option<MedalJobStatus>>,
    pub medal_cancel: Arc<AtomicBool>,

    // Progress deduplication + Auto-updater + in-flight save job tracker
    pub last_progress: Mutex<HashMap<String, String>>,
    pub update_banner: Mutex<Option<UpdateBanner>>,
    pub active_save_jobs: Arc<AtomicUsize>,
}

pub struct SaveJobGuard(Arc<AtomicUsize>);
impl Drop for SaveJobGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl AppBackend {
    pub fn new(proxy: EventLoopProxy<UserEvent>) -> Arc<Self> {
        let cfg = Config::load();
        let ffmpeg = Ffmpeg::find(&cfg);
        let library = Arc::new(Library::new());
        library.set_ffmpeg(ffmpeg.clone());

        let mut recorder = RecorderController::new(cfg.buffer_seconds() + 15);
        if ffmpeg.is_some() {
            recorder.start(&cfg, ffmpeg.as_ref());
        }

        let voice_tracks = recorder.voice_tracks();
        let vt_cb = Arc::clone(&voice_tracks);
        let voice = Arc::new(VoiceEngine::new(
            Arc::new(clock::now),
            Some(Arc::new(move |name: &str, pcm: &[i16], qpc: i64| {
                vt_cb.push_speaker_pcm(name, pcm, qpc);
            })),
        ));
        apply_voice_config(&voice, &cfg);

        let token = (!cfg.auth_token.trim().is_empty()).then(|| cfg.auth_token.clone());
        let client = SquadClient::new(cfg.server_url.clone(), token);

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("tokio runtime");

        let backend = Arc::new(Self {
            cfg: Mutex::new(cfg),
            library,
            recorder: Mutex::new(recorder),
            ffmpeg_exe: Mutex::new(ffmpeg),
            ffmpeg_downloading: AtomicBool::new(false),
            client,
            voice,
            rt,
            proxy: Mutex::new(Some(proxy)),
            me: Mutex::new(None),
            ws_handle: Mutex::new(None),
            ws_connected: AtomicBool::new(false),
            voice_rooms: Mutex::new(HashMap::new()),
            active_voice_label: Mutex::new(None),
            active_voice_squad_id: Mutex::new(None),
            pending_incoming_call: Mutex::new(None),
            dnd: AtomicBool::new(false),
            presence_status: Mutex::new("online".into()),
            blocked_ids: Mutex::new(HashSet::new()),
            muted_channels: Mutex::new(HashSet::new()),
            tones: CallTonePlayer::new(),
            medal_scan_cache: Mutex::new(None),
            medal_job: Mutex::new(None),
            medal_cancel: Arc::new(AtomicBool::new(false)),
            last_progress: Mutex::new(HashMap::new()),
            update_banner: Mutex::new(None),
            active_save_jobs: Arc::new(AtomicUsize::new(0)),
        });

        // Wire thumbnail-ready callback -> live `clipUpdated` push to UI.
        let b_thumb = Arc::downgrade(&backend);
        backend.library.set_on_clip_updated(move |entry| {
            if let Some(b) = b_thumb.upgrade() {
                b.send_event("clipUpdated", clip_to_json(&entry));
            }
        });

        // Bootstrap FFmpeg in the background if missing on first run.
        if backend.ffmpeg_exe.lock().is_none() {
            backend.spawn_ffmpeg_bootstrap();
        }

        // Restore saved session if token exists.
        if backend.client.token().is_some() {
            backend.spawn_restore_session();
        }

        // Check GitHub for newer releases now and every 15 minutes while running.
        backend.spawn_update_check(false);
        {
            let b_upd = Arc::clone(&backend);
            backend.rt.spawn(async move {
                let mut interval = tokio::time::interval(std::time::Duration::from_secs(15 * 60));
                interval.tick().await; // skip immediate first tick (already checked above)
                loop {
                    interval.tick().await;
                    let installing = b_upd
                        .update_banner
                        .lock()
                        .as_ref()
                        .is_some_and(|u| u.installing);
                    if !installing {
                        b_upd.spawn_update_check(false);
                    }
                }
            });
        }

        // Clean stale Discord/share temp files (>3 days).
        std::thread::spawn(liteclip_core::share::clean_old);

        backend
    }

    pub fn track_save_job(&self) -> SaveJobGuard {
        self.active_save_jobs.fetch_add(1, Ordering::AcqRel);
        SaveJobGuard(Arc::clone(&self.active_save_jobs))
    }

    pub fn wait_for_save_jobs(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while self.active_save_jobs.load(Ordering::Acquire) > 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn send_js(&self, js: String) {
        if let Some(ref p) = *self.proxy.lock() {
            let _ = p.send_event(UserEvent::EvalJs(js));
        }
    }

    pub fn send_host_payload(&self, payload: &Value) {
        if let Ok(json_str) = serde_json::to_string(payload) {
            // Escape U+2028/U+2029 so JS string/literal evaluation is always valid.
            let safe = json_str
                .replace('\u{2028}', "\\u2028")
                .replace('\u{2029}', "\\u2029");
            self.send_js(format!(
                "window.__lcDispatch && window.__lcDispatch({safe});"
            ));
        }
    }

    pub fn send_event(&self, event: &str, data: Value) {
        self.send_host_payload(&json!({ "event": event, "data": data }));
    }

    pub fn send_reply_ok(&self, id: u64, result: Value) {
        self.send_host_payload(&json!({ "id": id, "ok": true, "result": result }));
    }

    pub fn send_reply_err(&self, id: u64, error: impl Into<String>) {
        self.send_host_payload(&json!({ "id": id, "ok": false, "error": error.into() }));
    }

    pub fn toast(&self, text: impl Into<String>, kind: &str) {
        self.send_event("toast", json!({ "text": text.into(), "kind": kind }));
    }

    pub fn send_progress(&self, task: &str, id: Option<&str>, percent: f64, text: &str) {
        let pct = if percent < 0.0 {
            -1
        } else {
            percent.clamp(0.0, 100.0) as i32
        };
        let key = format!("{task}|{}", id.unwrap_or(""));
        let val = format!("{pct}|{text}");
        {
            let mut map = self.last_progress.lock();
            if map.get(&key).is_some_and(|prev| prev == &val) {
                return;
            }
            map.insert(key, val);
        }
        self.send_event(
            "progress",
            json!({
                "task": task,
                "id": id,
                "percent": pct,
                "text": text,
            }),
        );
    }

    pub fn emit_state(&self) {
        self.send_event("state", self.state_json());
    }

    pub fn state_json(&self) -> Value {
        let cfg = self.cfg.lock().clone();
        let ffmpeg = self.ffmpeg_exe.lock().clone();
        let ffmpeg_dl = self.ffmpeg_downloading.load(Ordering::Relaxed);
        let rec = self.recorder.lock();

        let (rec_state, rec_text) = if ffmpeg_dl {
            ("starting", "Downloading FFmpeg…".to_string())
        } else {
            (
                rec.recording_state(ffmpeg.as_ref()),
                rec.status_text(&cfg, ffmpeg.as_ref()),
            )
        };
        let encoder = rec.encoder_vendor(&cfg);
        drop(rec);

        let used_bytes = self.library.auto_deletable_bytes(&cfg);
        let cap_bytes = (cfg.max_storage_gb.max(1) as u64) * 1_073_741_824u64;
        let refresh_hz = win32::max_refresh_rate();
        let match_fps = Config::match_monitor(refresh_hz);
        let disp_height = win32::display_height_for(cfg.monitor);

        let medal = self
            .medal_job
            .lock()
            .as_ref()
            .map(|m| json!({ "percent": m.percent, "text": m.text }));

        let squad_sync = if !cfg.discord {
            json!({ "state": "off", "text": "Turn on Separate Discord audio first", "peers": [] })
        } else if !cfg.squad_sync {
            json!({ "state": "off", "text": "Single Discord track active", "peers": [] })
        } else if cfg.squad_code.trim().is_empty() {
            json!({
                "state": "needs_code",
                "text": "Enter or generate a shared Squad code so friends running LiteClip can sync",
                "peers": []
            })
        } else {
            json!({
                "state": "connected",
                "text": format!("Ready · Squad code {}", cfg.squad_code),
                "peers": []
            })
        };

        let me = self.me.lock().clone();
        let update = self.update_banner.lock().as_ref().map(|u| {
            json!({
                "version": u.version,
                "size": u.size,
                "installing": u.installing,
                "progressText": u.progress_text,
            })
        });

        json!({
            "version": updater::APP_VERSION,
            "recording": {
                "state": rec_state,
                "text": rec_text,
            },
            "encoder": encoder,
            "storage": {
                "usedBytes": used_bytes,
                "capBytes": cap_bytes,
            },
            "settings": settings_to_json(&cfg),
            "medal": medal,
            "squad": squad_sync,
            "display": {
                "refreshHz": refresh_hz,
                "matchFps": match_fps,
                "height": disp_height,
            },
            "account": me,
            "wsConnected": self.ws_connected.load(Ordering::Relaxed),
            "voice": self.voice_status_json(),
            "incomingCall": self.pending_incoming_call.lock().clone(),
            "update": update,
            "ramMb": (win32::process_memory_mb() * 10.0).round() / 10.0,
        })
    }

    pub fn output_device_opt(&self) -> Option<String> {
        let dev = self.cfg.lock().voice_output_device.trim().to_string();
        (!dev.is_empty()).then_some(dev)
    }

    pub fn clear_incoming_call(&self) {
        *self.pending_incoming_call.lock() = None;
        self.tones.stop_ring();
    }

    pub fn voice_status_json(&self) -> Value {
        let st = self.voice.status();
        let label = self.active_voice_label.lock().clone();
        let squad_id = self.active_voice_squad_id.lock().clone();
        let rooms: Vec<VoiceRoomState> = self.voice_rooms.lock().values().cloned().collect();
        json!({
            "connected": st.connected,
            "channelId": st.channel_id,
            "channelLabel": label,
            "squadId": squad_id,
            "muted": st.muted,
            "deafened": st.deafened,
            "speaking": st.local_speaking,
            "pingMs": st.ping_ms.unwrap_or(0),
            "transport": format!("{:?}", st.transport),
            "peers": st.peers.iter().map(|p| json!({
                "userId": p.user_id,
                "username": p.username,
                "displayName": p.display_name,
                "avatarColor": p.avatar_color,
                "avatarUrl": p.avatar_url,
                "speakerId": p.speaker_id,
                "muted": p.remote_muted,
                "deafened": p.remote_deafened,
                "speaking": p.speaking,
                "localVolume": p.volume,
                "localMuted": p.local_muted,
            })).collect::<Vec<_>>(),
            "rooms": rooms,
        })
    }

    pub fn spawn_ffmpeg_bootstrap(self: &Arc<Self>) {
        if self.ffmpeg_downloading.swap(true, Ordering::AcqRel) {
            return;
        }
        let b = Arc::clone(self);
        std::thread::Builder::new()
            .name("liteclip-ffmpeg-init".into())
            .spawn(move || {
                let b_prog = Arc::clone(&b);
                let res = Ffmpeg::download_bundled(&move |msg, frac| {
                    b_prog.send_progress("ffmpeg", None, (frac * 100.0) as f64, msg);
                });
                b.ffmpeg_downloading.store(false, Ordering::Release);
                match res {
                    Ok(exe) => {
                        *b.ffmpeg_exe.lock() = Some(exe.clone());
                        b.library.set_ffmpeg(Some(exe.clone()));
                        let cfg = b.cfg.lock().clone();
                        b.recorder.lock().start(&cfg, Some(&exe));
                        b.emit_state();
                        b.toast("FFmpeg ready — recording active", "success");
                    }
                    Err(e) => {
                        tracing::error!("FFmpeg auto-download failed: {e:#}");
                        b.emit_state();
                        b.toast(format!("FFmpeg setup failed: {e}"), "error");
                    }
                }
            })
            .ok();
    }

    pub fn spawn_restore_session(self: &Arc<Self>) {
        let b = Arc::clone(self);
        self.rt.spawn(async move {
            match b.client.me().await {
                Ok(user) => {
                    *b.me.lock() = Some(user.clone());
                    b.connect_ws();
                    b.emit_state();
                    b.send_event("authChanged", json!({ "user": user }));
                }
                Err(e) => {
                    tracing::warn!("Saved session invalid or offline: {e:#}");
                    if e.to_string().contains("401") {
                        b.client.set_token(None);
                        let mut cfg = b.cfg.lock();
                        cfg.auth_token.clear();
                        let _ = cfg.save();
                    }
                }
            }
        });
    }

    pub fn connect_ws(self: &Arc<Self>) {
        self.disconnect_ws();
        let _rt_guard = self.rt.enter();
        let (handle, mut rx) = match self.client.connect_ws() {
            Ok(pair) => pair,
            Err(e) => {
                tracing::warn!("WebSocket connect skipped: {e:#}");
                return;
            }
        };
        *self.ws_handle.lock() = Some(handle);
        let b = Arc::clone(self);
        self.rt.spawn(async move {
            while let Some(msg) = rx.recv().await {
                match msg {
                    WsIncoming::VoiceBinary(bytes) => {
                        b.voice.feed_ws_voice_packet(&bytes);
                    }
                    WsIncoming::Connected => {
                        b.ws_connected.store(true, Ordering::Relaxed);
                        b.send_event("wsStatus", json!({ "connected": true }));
                    }
                    WsIncoming::Disconnected(reason) => {
                        b.ws_connected.store(false, Ordering::Relaxed);
                        b.send_event("wsStatus", json!({ "connected": false, "reason": reason }));
                    }
                    WsIncoming::Event(ev) => {
                        b.handle_server_event(ev);
                    }
                }
            }
            b.ws_connected.store(false, Ordering::Relaxed);
        });
    }

    pub fn disconnect_ws(&self) {
        if let Some(h) = self.ws_handle.lock().take() {
            h.close();
        }
        self.ws_connected.store(false, Ordering::Relaxed);
    }

    fn handle_server_event(&self, ev: ServerEvent) {
        match &ev {
            ServerEvent::Authenticated { .. } => {
                self.ws_connected.store(true, Ordering::Relaxed);
                self.voice_rooms.lock().clear();
                let st = self.presence_status.lock().clone();
                if st != "online"
                    && let Some(ws) = self.ws_handle.lock().clone()
                {
                    let _ = ws.send_event(ClientEvent::UpdatePresence { status: st });
                }
            }
            ServerEvent::VoiceJoined {
                channel_id,
                speaker_id,
                udp_token,
                udp_voice_port,
                participants,
            } => {
                self.clear_incoming_call();
                let squad_id = self.active_voice_squad_id.lock().clone();
                let is_dm_call = squad_id.is_none();
                let waiting_for_peer = is_dm_call && participants.len() <= 1;
                self.voice_rooms.lock().insert(
                    channel_id.clone(),
                    VoiceRoomState {
                        channel_id: channel_id.clone(),
                        squad_id,
                        participants: participants.clone(),
                    },
                );
                if let Some(ws) = self.ws_handle.lock().clone() {
                    self.voice.join_room(
                        self.client.base_url(),
                        *udp_voice_port,
                        channel_id.clone(),
                        *speaker_id,
                        *udp_token,
                        participants.clone(),
                        ws,
                    );
                }
                let out_dev = self.output_device_opt();
                if waiting_for_peer {
                    self.tones.start_outgoing(out_dev);
                } else {
                    self.tones.play_join(out_dev);
                }
                self.send_event("voiceState", self.voice_status_json());
            }
            ServerEvent::VoiceStateSnapshot { rooms } => {
                let mut map = self.voice_rooms.lock();
                for r in rooms {
                    if r.participants.is_empty() {
                        map.remove(&r.channel_id);
                    } else {
                        map.insert(r.channel_id.clone(), r.clone());
                    }
                }
                drop(map);
                self.send_event("voiceState", self.voice_status_json());
            }
            ServerEvent::VoiceUserJoined {
                channel_id,
                participant,
            } => {
                {
                    let mut map = self.voice_rooms.lock();
                    let entry = map
                        .entry(channel_id.clone())
                        .or_insert_with(|| VoiceRoomState {
                            channel_id: channel_id.clone(),
                            squad_id: None,
                            participants: Vec::new(),
                        });
                    entry.participants.retain(|p| p.user_id != participant.user_id);
                    entry.participants.push(participant.clone());
                }
                if self.voice.status().channel_id.as_deref() == Some(channel_id.as_str()) {
                    // Friend picked up our call or joined our voice channel!
                    self.tones.stop_ring();
                    self.tones.play(SfxKind::PeerJoin, self.output_device_opt());
                    self.voice.peer_joined(participant.clone());
                }
                self.send_event("voiceState", self.voice_status_json());
            }
            ServerEvent::VoiceUserLeft {
                channel_id,
                user_id,
                speaker_id,
            } => {
                let mut room_now_empty = false;
                if let Some(room) = self.voice_rooms.lock().get_mut(channel_id) {
                    room.participants.retain(|p| p.user_id != *user_id);
                    room_now_empty = room.participants.is_empty();
                }
                if room_now_empty {
                    let cancel_ring = self
                        .pending_incoming_call
                        .lock()
                        .as_ref()
                        .and_then(|v| v.get("channel_id"))
                        .and_then(|v| v.as_str())
                        .is_some_and(|cid| cid == channel_id);
                    if cancel_ring {
                        self.clear_incoming_call();
                    }
                }
                if self.voice.status().channel_id.as_deref() == Some(channel_id.as_str()) {
                    self.tones.play(SfxKind::PeerLeave, self.output_device_opt());
                    self.voice.peer_left(user_id, *speaker_id);
                }
                self.send_event("voiceState", self.voice_status_json());
            }
            ServerEvent::MessageCreated { message } => {
                let is_mine = self
                    .me
                    .lock()
                    .as_ref()
                    .is_some_and(|m| m.id == message.author_id);
                let is_blocked = self.blocked_ids.lock().contains(&message.author_id);
                let is_muted = self.muted_channels.lock().contains(&message.channel_id);
                if !is_mine && !is_blocked && !is_muted && !self.dnd.load(Ordering::Relaxed) {
                    self.tones.play(SfxKind::MessageIn, self.output_device_opt());
                }
            }
            ServerEvent::IncomingCall {
                channel_id,
                channel_name,
                is_group,
                caller,
            } => {
                if self.voice.status().channel_id.as_deref() != Some(channel_id.as_str()) {
                    let payload = json!({
                        "type": "incoming_call",
                        "channel_id": channel_id,
                        "channel_name": channel_name,
                        "is_group": is_group,
                        "caller": caller,
                    });
                    *self.pending_incoming_call.lock() = Some(payload);
                    if !self.dnd.load(Ordering::Relaxed) {
                        self.tones.start_incoming(self.output_device_opt());
                        if let Some(ref p) = *self.proxy.lock() {
                            let _ = p.send_event(UserEvent::IncomingCallWake);
                        }
                    }
                }
            }
            ServerEvent::CallDeclined { channel_id, .. } => {
                if self.voice.status().channel_id.as_deref() == Some(channel_id.as_str())
                    && self.voice.status().peers.is_empty()
                {
                    self.tones.stop_ring();
                }
            }
            ServerEvent::UserUpdated { user } => {
                let is_me = self.me.lock().as_ref().is_some_and(|m| m.id == user.id);
                if is_me {
                    *self.me.lock() = Some(user.clone());
                    self.emit_state();
                    self.send_event("authChanged", json!({ "user": user }));
                }
            }
            ServerEvent::VoiceUserUpdated {
                channel_id,
                participant,
            } => {
                if let Some(room) = self.voice_rooms.lock().get_mut(channel_id)
                    && let Some(p) = room
                        .participants
                        .iter_mut()
                        .find(|p| p.user_id == participant.user_id)
                {
                    *p = participant.clone();
                }
                if self.voice.status().channel_id.as_deref() == Some(channel_id.as_str()) {
                    self.voice.peer_updated(participant.clone());
                }
                self.send_event("voiceState", self.voice_status_json());
            }
            ServerEvent::FriendUpdated { entry } => {
                if entry.status == FriendStatus::PendingIncoming
                    && !self.dnd.load(Ordering::Relaxed)
                {
                    self.tones.play(SfxKind::MessageIn, self.output_device_opt());
                }
            }
            ServerEvent::SquadInvited { .. } => {
                if !self.dnd.load(Ordering::Relaxed) {
                    self.tones.play(SfxKind::MessageIn, self.output_device_opt());
                }
            }
            _ => {}
        }

        if let Ok(mut val) = serde_json::to_value(&ev) {
            if let Some(clip) = val.get_mut("clip").and_then(|c| c.as_object_mut()) {
                hydrate_clip_json(&self.client, clip);
            }
            if let Some(msg) = val.get_mut("message").and_then(|m| m.as_object_mut()) {
                if let Some(clip) = msg.get_mut("clip").and_then(|c| c.as_object_mut()) {
                    hydrate_clip_json(&self.client, clip);
                }
                if let Some(att) = msg.get_mut("attachment").and_then(|a| a.as_object_mut())
                    && let Some(url) = att.get("url").and_then(|u| u.as_str()).map(String::from)
                {
                    att.insert(
                        "url".into(),
                        Value::String(crate::bridge::abs_authed_url(&self.client, &url)),
                    );
                }
            }
            self.send_event("wsEvent", val);
        }
    }

    pub fn spawn_update_check(self: &Arc<Self>, user_initiated: bool) {
        let b = Arc::clone(self);
        std::thread::Builder::new()
            .name("liteclip-update-check".into())
            .spawn(move || match updater::check_latest_release() {
                Ok(Some(info)) => {
                    *b.update_banner.lock() = Some(UpdateBanner {
                        version: info.version.clone(),
                        size: info.size,
                        installing: false,
                        progress_text: String::new(),
                    });
                    b.emit_state();
                    if user_initiated {
                        b.toast(format!("LiteClip v{} is available!", info.version), "info");
                    }
                }
                Ok(None) => {
                    *b.update_banner.lock() = None;
                    b.emit_state();
                    if user_initiated {
                        b.toast(
                            format!("You're up to date (LiteClip v{})", updater::APP_VERSION),
                            "success",
                        );
                    }
                }
                Err(e) => {
                    tracing::debug!("Update check skipped: {e}");
                    if user_initiated {
                        b.toast(format!("Couldn't check for updates: {e}"), "error");
                    }
                }
            })
            .ok();
    }

    pub fn spawn_update_install(self: &Arc<Self>) {
        {
            let mut guard = self.update_banner.lock();
            if let Some(ref mut u) = *guard {
                if u.installing {
                    return;
                }
                u.installing = true;
                u.progress_text = "Downloading update…".into();
            } else {
                *guard = Some(UpdateBanner {
                    version: String::new(),
                    size: 0,
                    installing: true,
                    progress_text: "Checking for updates…".into(),
                });
            }
        }
        self.emit_state();
        let b = Arc::clone(self);
        std::thread::Builder::new()
            .name("liteclip-update-apply".into())
            .spawn(move || {
                let b_cb = Arc::clone(&b);
                let cb = move |msg: &str, frac: f32| {
                    if let Some(ref mut u) = *b_cb.update_banner.lock() {
                        u.progress_text = format!("{msg} ({}%)", (frac * 100.0).round() as i32);
                    }
                    b_cb.send_progress("update", None, (frac * 100.0) as f64, msg);
                };
                match updater::check_and_apply_update(Some(&cb)) {
                    Ok(updater::UpdateOutcome::Updated { version, exe_path }) => {
                        b.toast(format!("Updated to v{version} — restarting…"), "success");
                        std::thread::sleep(std::time::Duration::from_millis(300));
                        if let Some(ref p) = *b.proxy.lock() {
                            let _ = p.send_event(UserEvent::QuitForUpdate(exe_path));
                        }
                    }
                    Ok(updater::UpdateOutcome::UpToDate) => {
                        *b.update_banner.lock() = None;
                        b.emit_state();
                        b.toast("You're already on the latest version", "success");
                    }
                    Err(e) => {
                        if let Some(ref mut u) = *b.update_banner.lock() {
                            u.installing = false;
                            u.progress_text.clear();
                        }
                        b.emit_state();
                        b.toast(format!("Update failed: {e}"), "error");
                    }
                }
            })
            .ok();
    }

    pub fn trigger_save_hotkey(self: &Arc<Self>, idx: usize) {
        let cfg = self.cfg.lock().clone();
        let Some(hk) = cfg.hotkeys.get(idx).cloned() else {
            return;
        };
        let ffmpeg = self.ffmpeg_exe.lock().clone();
        let lib = Arc::clone(&self.library);
        let b = Arc::clone(self);
        let save_guard = self.track_save_job();
        self.recorder.lock().save_clip(
            cfg,
            ffmpeg,
            lib,
            hk.full,
            hk.seconds,
            move |res| {
                let _guard = save_guard;
                match res {
                    Ok((_, label)) => {
                        b.tones.play(SfxKind::ClipSaved, b.output_device_opt());
                        b.send_event("clipsChanged", json!({}));
                        b.emit_state();
                        b.toast(format!("Clip saved ({label})"), "success");
                    }
                    Err(e) => {
                        b.toast(e, "error");
                    }
                }
            },
        );
    }

    pub fn start_medal_import(
        self: &Arc<Self>,
        move_files: bool,
        compress: bool,
    ) -> anyhow::Result<()> {
        if self.medal_job.lock().is_some() {
            anyhow::bail!("A Medal import is already running");
        }
        let Some(exe) = self.ffmpeg_exe.lock().clone() else {
            anyhow::bail!("FFmpeg is not ready yet");
        };
        let cfg = self.cfg.lock().clone();
        let clips = match self.medal_scan_cache.lock().take() {
            Some(c) => c,
            None => medal::scan(&cfg, &self.library).0,
        };
        let enc = self.recorder.lock().encoder(&cfg, Some(&exe));
        self.medal_cancel.store(false, Ordering::Relaxed);
        *self.medal_job.lock() = Some(MedalJobStatus {
            percent: -1,
            text: "Starting…".into(),
        });
        self.emit_state();

        let b = Arc::clone(self);
        std::thread::Builder::new()
            .name("liteclip-medal".into())
            .spawn(move || {
                let b_p = Arc::clone(&b);
                let res = medal::import_clips(
                    &cfg,
                    &exe,
                    enc.as_ref(),
                    &b.library,
                    &clips,
                    move_files,
                    compress,
                    &b.medal_cancel,
                    &move |pct, text| {
                        *b_p.medal_job.lock() = Some(MedalJobStatus {
                            percent: pct,
                            text: text.to_string(),
                        });
                        b_p.send_progress("medal", None, pct as f64, text);
                    },
                );
                *b.medal_job.lock() = None;
                b.send_event(
                    "medalDone",
                    json!({
                        "imported": res.imported,
                        "compressed": res.compressed,
                        "skipped": res.skipped,
                        "savedBytes": res.saved_bytes,
                        "cancelled": res.cancelled,
                        "error": res.error,
                    }),
                );
                b.send_event("clipsChanged", json!({}));
                b.emit_state();
            })
            .ok();
        Ok(())
    }
}

pub fn apply_voice_config(voice: &VoiceEngine, cfg: &Config) {
    voice.set_noise_suppression(cfg.voice_noise_suppression);
    voice.set_echo_cancellation(cfg.voice_echo_cancellation);
    voice.set_auto_gain_control(cfg.voice_auto_gain);
    voice.set_input_gain(cfg.voice_input_gain);
    voice.set_vad_threshold(cfg.voice_vad_threshold_db);
    voice.set_push_to_talk(cfg.voice_push_to_talk);
    voice.set_master_volume(cfg.voice_output_volume);
    voice.set_input_device(
        (!cfg.voice_input_device.trim().is_empty()).then(|| cfg.voice_input_device.clone()),
    );
    voice.set_output_device(
        (!cfg.voice_output_device.trim().is_empty()).then(|| cfg.voice_output_device.clone()),
    );
}

/// Percent-encodes a single URL path segment (RFC 3986 unreserved characters kept literal).
pub fn encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn file_cache_bust(path: &Path) -> String {
    let Ok(meta) = std::fs::metadata(path) else {
        return String::new();
    };
    let size = meta.len();
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("?v={size}_{mtime_ms}")
}

pub fn clip_to_json(c: &ClipEntry) -> Value {
    let url_v = file_cache_bust(&c.path);
    let thumb = c.thumb_path.as_ref().and_then(|p| {
        let name = p.file_name()?;
        Some(format!(
            "https://thumbs.liteclip/{}{}",
            encode_path_segment(&name.to_string_lossy()),
            file_cache_bust(p),
        ))
    });
    let link = c.link_url.as_ref().map(|url| {
        json!({
            "url": url,
            "expires": if c.link_expires > 0 { Some(c.link_expires) } else { None },
        })
    });
    let mix = c.mix.as_ref().map(|list| {
        list.iter()
            .map(|m| {
                json!({
                    "track": m.track,
                    "muted": m.muted,
                    "volume": m.volume,
                })
            })
            .collect::<Vec<_>>()
    });
    json!({
        "id": c.id,
        "title": c.title,
        "url": format!("https://clips.liteclip/{}{}", encode_path_segment(&c.id), url_v),
        "thumb": thumb,
        "created": c.created,
        "size": c.size,
        "duration": c.duration,
        "width": c.width,
        "height": c.height,
        "favorite": c.favorite,
        "source": c.source,
        "game": c.game,
        "link": link,
        "audio": c.audio,
        "mix": mix,
    })
}

pub fn timeline_to_json(tl: &TimelineData) -> Value {
    let strip = tl.strip_path.as_ref().and_then(|p| {
        let name = p.file_name()?;
        Some(format!(
            "https://thumbs.liteclip/{}{}",
            encode_path_segment(&name.to_string_lossy()),
            file_cache_bust(p),
        ))
    });
    let tracks: Vec<Value> = tl
        .tracks
        .iter()
        .map(|t| {
            let url = t.stem_path.as_ref().and_then(|p| {
                let name = p.file_name()?;
                Some(format!(
                    "https://preview.liteclip/{}{}",
                    encode_path_segment(&name.to_string_lossy()),
                    file_cache_bust(p),
                ))
            });
            json!({
                "index": t.index,
                "name": t.name,
                "kind": t.kind,
                "user": t.user,
                "wave": t.wave,
                "url": url,
            })
        })
        .collect();
    json!({
        "strip": strip,
        "frames": tl.frames,
        "tracks": tracks,
    })
}

pub fn settings_to_json(cfg: &Config) -> Value {
    let hotkeys: Vec<Value> = cfg
        .hotkeys
        .iter()
        .map(|k| {
            json!({
                "key": k.key,
                "seconds": k.seconds,
                "quality": if k.full { "full" } else { "720p" },
            })
        })
        .collect();
    json!({
        "hotkeys": hotkeys,
        "fps": cfg.fps,
        "mic": cfg.mic,
        "discord": cfg.discord,
        "squadSync": cfg.squad_sync,
        "squadCode": cfg.squad_code,
        "squadName": cfg.squad_name,
        "maxStorageGB": cfg.max_storage_gb,
        "quality": cfg.quality_preset(),
        "startWithWindows": cfg.start_with_windows,
        "clipsFolder": cfg.clips_folder.to_string_lossy(),
        "linkExpiry": cfg.link_expiry,
        "accent": cfg.accent,
        // Extended Squads & Voice settings
        "serverUrl": cfg.server_url,
        "voiceNoiseSuppression": cfg.voice_noise_suppression,
        "voiceEchoCancellation": cfg.voice_echo_cancellation,
        "voiceAutoGain": cfg.voice_auto_gain,
        "voiceInputGain": cfg.voice_input_gain,
        "voiceVadThresholdDb": cfg.voice_vad_threshold_db,
        "voicePushToTalk": cfg.voice_push_to_talk,
        "voicePttKey": cfg.voice_ptt_key,
        "voiceInputDevice": cfg.voice_input_device,
        "voiceOutputDevice": cfg.voice_output_device,
        "voiceOutputVolume": cfg.voice_output_volume,
    })
}

fn hydrate_clip_json(client: &SquadClient, clip: &mut serde_json::Map<String, Value>) {
    if let Some(url) = clip
        .get("stream_url")
        .and_then(|u| u.as_str())
        .map(String::from)
    {
        clip.insert(
            "stream_url".into(),
            Value::String(crate::bridge::abs_authed_url(client, &url)),
        );
    }
    if let Some(url) = clip
        .get("thumb_url")
        .and_then(|u| u.as_str())
        .map(String::from)
    {
        clip.insert(
            "thumb_url".into(),
            Value::String(crate::bridge::abs_authed_url(client, &url)),
        );
    }
}
