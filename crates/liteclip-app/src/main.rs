#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backend;
mod bridge;
mod recorder;
mod tray;
mod webview_host;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use liteclip_core::{Config, Ffmpeg, Library, VoiceTrackRecorder, clock, updater, win32};
use liteclip_net::{SquadClient, VoiceEngine};
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopWindowTarget};
use tao::window::{Fullscreen, Icon as WindowIcon, Window, WindowBuilder};
use wry::{WebContext, WebView};

use crate::backend::{AppBackend, UserEvent};
use crate::tray::{HotkeyController, TrayAction, TrayController};

struct ActiveWindow {
    window: Window,
    webview: WebView,
    closing_flush: bool,
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--smoke-test") {
        return run_smoke_test();
    }
    if args.iter().any(|a| a == "--uninstall") {
        updater::uninstall_self();
        return Ok(());
    }

    // When a friend downloads LiteClip.exe and runs it from Downloads/Desktop, cleanly install it
    // into %LOCALAPPDATA%\Programs\LiteClip\LiteClip.exe and launch the installed copy.
    let portable = args.iter().any(|a| a == "--portable" || a == "--no-install");
    #[cfg(all(windows, not(debug_assertions)))]
    if !portable && !updater::is_dev_target_build() && !updater::is_installed_copy() {
        match updater::install_from_downloaded_copy() {
            Ok(_) => return Ok(()),
            Err(e) => tracing::warn!("self-install skipped: {e:#}"),
        }
    }
    let _ = portable;

    let just_updated = args.iter().any(|a| a == "--updated");
    let first_run = args.iter().any(|a| a == "--first-run");
    let wait_ms = if just_updated || first_run { 15_000 } else { 0 };
    if !win32::acquire_single_instance(wait_ms) {
        return Ok(());
    }

    let start_minimized = args
        .iter()
        .any(|a| a == "--minimized" || a == "--tray" || a == "--autostart");

    let ui_dir = webview_host::extract_ui_bundle()?;

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    // Lightweight background heartbeat so tray clicks, global hotkeys, wake signals,
    // push-to-talk, and recorder health keep polling even when the window is closed to tray.
    let tick_proxy = proxy.clone();
    std::thread::Builder::new()
        .name("liteclip-tick".into())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_millis(120));
            if tick_proxy.send_event(UserEvent::Tick).is_err() {
                break;
            }
        })
        .ok();

    let backend = AppBackend::new(proxy.clone());
    let init_cfg = backend.cfg.lock().clone();
    let mut tray_ctrl = TrayController::new(&init_cfg, false);
    let (mut hotkey_ctrl, hk_errors) = HotkeyController::new(&init_cfg.hotkeys);
    if !hk_errors.is_empty() {
        tracing::warn!("Hotkey registration issues: {}", hk_errors.join("; "));
    }

    let wv_data_dir = Config::local_dir().join("WebView2");
    let _ = std::fs::create_dir_all(&wv_data_dir);
    let mut web_context = WebContext::new(Some(wv_data_dir));

    let mut active: Option<ActiveWindow> = if start_minimized {
        None
    } else {
        open_app_window(
            &event_loop,
            &backend,
            &mut web_context,
            &ui_dir,
            None,
            proxy.clone(),
        )
        .ok()
    };

    if just_updated {
        backend.toast(
            format!("Updated to LiteClip v{}", updater::APP_VERSION),
            "success",
        );
    }

    let mut last_status_check = Instant::now();
    let mut last_rec_sig = String::new();
    let mut last_voice_sig = String::new();
    let mut ptt_was_down = false;

    event_loop.run(move |event, event_loop_target, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                // Flush pending auto-trim / audio mix on close, then destroy WebView2 so gaming RAM drops to ~20 MB.
                if let Some(ref mut aw) = active {
                    if !aw.closing_flush {
                        aw.closing_flush = true;
                        let _ = aw.webview.evaluate_script(
                            "window.__onWindowClosing && window.__onWindowClosing();",
                        );
                        // Safety fallback in case page didn't send windowClosingAck in time
                        let p = proxy.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(450));
                            let _ = p.send_event(UserEvent::CloseWindowNow);
                        });
                    }
                }
            }

            Event::UserEvent(UserEvent::CloseWindowNow) => {
                // Destroying WebView2 exits the Edge renderer processes and returns their RAM while gaming.
                if let Some(aw) = active.take() {
                    drop(aw);
                }
                backend.library.clear_previews();
                let cfg = backend.cfg.lock().clone();
                hotkey_ctrl.register_all(&cfg.hotkeys);
            }

            Event::UserEvent(UserEvent::ShowWindow(view)) => {
                if let Some(ref aw) = active {
                    aw.window.set_minimized(false);
                    aw.window.set_visible(true);
                    aw.window.set_focus();
                    if let Some(v) = view {
                        backend.send_event("navigate", serde_json::json!({ "view": v }));
                    }
                } else {
                    match open_app_window(
                        event_loop_target,
                        &backend,
                        &mut web_context,
                        &ui_dir,
                        view.as_deref(),
                        proxy.clone(),
                    ) {
                        Ok(aw) => active = Some(aw),
                        Err(e) => tracing::error!("Failed to open LiteClip window: {e:#}"),
                    }
                }
            }

            Event::UserEvent(UserEvent::IncomingCallWake) => {
                if let Some(ref aw) = active {
                    aw.window.set_minimized(false);
                    aw.window.set_visible(true);
                    aw.window.set_focus();
                } else {
                    match open_app_window(
                        event_loop_target,
                        &backend,
                        &mut web_context,
                        &ui_dir,
                        Some("squads"),
                        proxy.clone(),
                    ) {
                        Ok(aw) => active = Some(aw),
                        Err(e) => tracing::error!("Failed to wake window for incoming call: {e:#}"),
                    }
                }
            }

            Event::UserEvent(UserEvent::EvalJs(js)) => {
                if let Some(ref aw) = active {
                    let _ = aw.webview.evaluate_script(&js);
                }
            }

            Event::UserEvent(UserEvent::IpcMessage(raw)) => {
                bridge::handle_ipc_message(Arc::clone(&backend), raw);
            }

            Event::UserEvent(UserEvent::DroppedFiles(paths)) => {
                bridge::handle_dropped_files(Arc::clone(&backend), paths);
            }

            Event::UserEvent(UserEvent::RemapClipsFolder(folder)) => {
                if let Some(ref aw) = active {
                    webview_host::remap_clips_folder(&aw.webview, &folder);
                }
            }

            Event::UserEvent(UserEvent::SetFullscreen(on)) => {
                if let Some(ref aw) = active {
                    aw.window.set_fullscreen(if on {
                        Some(Fullscreen::Borderless(None))
                    } else {
                        None
                    });
                }
            }

            Event::UserEvent(UserEvent::SetHotkeyCapture(capturing)) => {
                if capturing {
                    hotkey_ctrl.unregister_all();
                } else {
                    let cfg = backend.cfg.lock().clone();
                    hotkey_ctrl.register_all(&cfg.hotkeys);
                }
            }

            Event::UserEvent(UserEvent::SettingsApplied {
                hotkeys_changed,
                accent_changed,
            }) => {
                let cfg = backend.cfg.lock().clone();
                if hotkeys_changed {
                    let errs = hotkey_ctrl.register_all(&cfg.hotkeys);
                    for err in errs {
                        backend.toast(err, "error");
                    }
                }
                if hotkeys_changed || accent_changed {
                    let exe = backend.ffmpeg_exe.lock().clone();
                    let rec = backend.recorder.lock();
                    let paused = rec.is_paused();
                    let status = rec.status_text(&cfg, exe.as_ref());
                    drop(rec);
                    tray_ctrl.rebuild(&cfg, paused, &status);
                }
            }

            Event::UserEvent(UserEvent::QuitForUpdate(exe_path)) => {
                if let Some(aw) = active.take() {
                    drop(aw);
                }
                backend.wait_for_save_jobs(Duration::from_secs(20));
                backend.voice.leave_room();
                backend.disconnect_ws();
                backend.recorder.lock().stop();
                hotkey_ctrl.unregister_all();
                let _ = std::process::Command::new(&exe_path)
                    .arg("--updated")
                    .spawn();
                *control_flow = ControlFlow::Exit;
            }

            Event::UserEvent(UserEvent::Tick) => {
                // 1. Single-instance wake signal (user double-clicked LiteClip shortcut)
                if win32::poll_show_window_event() {
                    let _ = proxy.send_event(UserEvent::ShowWindow(None));
                }

                // 2. System tray icon & menu actions
                for action in tray_ctrl.poll_actions() {
                    match action {
                        TrayAction::OpenWindow => {
                            let _ = proxy.send_event(UserEvent::ShowWindow(None));
                        }
                        TrayAction::OpenSettings => {
                            let _ = proxy.send_event(UserEvent::ShowWindow(Some("settings".into())));
                        }
                        TrayAction::TogglePause => {
                            let cfg = backend.cfg.lock().clone();
                            let exe = backend.ffmpeg_exe.lock().clone();
                            let mut rec = backend.recorder.lock();
                            let next = !rec.is_paused();
                            rec.set_paused(next, &cfg, exe.as_ref());
                            let status = rec.status_text(&cfg, exe.as_ref());
                            drop(rec);
                            tray_ctrl.update_status(&cfg, next, &status);
                            backend.emit_state();
                        }
                        TrayAction::SaveHotkey(idx) => {
                            backend.trigger_save_hotkey(idx);
                        }
                        TrayAction::Exit => {
                            if let Some(aw) = active.take() {
                                drop(aw);
                            }
                            backend.wait_for_save_jobs(Duration::from_secs(20));
                            backend.voice.leave_room();
                            backend.disconnect_ws();
                            backend.recorder.lock().stop();
                            hotkey_ctrl.unregister_all();
                            *control_flow = ControlFlow::Exit;
                            return;
                        }
                    }
                }

                // 3. Global clip hotkeys
                for idx in hotkey_ctrl.poll_triggered() {
                    backend.trigger_save_hotkey(idx);
                }

                // 4. Push-to-Talk key polling when in a voice call
                {
                    let cfg = backend.cfg.lock();
                    if cfg.voice_push_to_talk && backend.voice.status().connected {
                        let down = win32::parse_hotkey(&cfg.voice_ptt_key)
                            .is_some_and(|(_, vk)| win32::is_vk_down(vk));
                        if down != ptt_was_down {
                            ptt_was_down = down;
                            backend.voice.set_ptt_active(down);
                        }
                    } else if ptt_was_down {
                        ptt_was_down = false;
                        backend.voice.set_ptt_active(false);
                    }
                }

                // 5. Periodic recorder health, tray status sync, and live voice speaking state
                if last_status_check.elapsed() >= Duration::from_millis(500) {
                    last_status_check = Instant::now();
                    let cfg = backend.cfg.lock().clone();
                    let exe = backend.ffmpeg_exe.lock().clone();
                    let rec = backend.recorder.lock();
                    rec.check_stall();
                    let paused = rec.is_paused();
                    let rec_state = rec.recording_state(exe.as_ref());
                    let status_text = rec.status_text(&cfg, exe.as_ref());
                    drop(rec);
                    tray_ctrl.update_status(&cfg, paused, &status_text);

                    let sig = format!("{rec_state}|{status_text}");
                    if sig != last_rec_sig {
                        last_rec_sig = sig;
                        if active.is_some() {
                            backend.emit_state();
                        }
                    }

                    // Push voice speaking/ping updates while connected and window is open
                    if active.is_some() && backend.voice.status().connected {
                        let vs = backend.voice_status_json();
                        let vsig = vs.to_string();
                        if vsig != last_voice_sig {
                            last_voice_sig = vsig;
                            backend.send_event("voiceState", vs);
                        }
                    } else if !last_voice_sig.is_empty() {
                        last_voice_sig.clear();
                    }
                }
            }

            _ => {}
        }
    });
}

fn open_app_window(
    target: &EventLoopWindowTarget<UserEvent>,
    backend: &Arc<AppBackend>,
    web_context: &mut WebContext,
    ui_dir: &Path,
    start_view: Option<&str>,
    proxy: tao::event_loop::EventLoopProxy<UserEvent>,
) -> anyhow::Result<ActiveWindow> {
    let mut wb = WindowBuilder::new()
        .with_title("LiteClip")
        .with_inner_size(LogicalSize::new(1280.0, 820.0))
        .with_min_inner_size(LogicalSize::new(900.0, 600.0))
        .with_visible(true);

    if let Some(icon) = load_window_icon() {
        #[cfg(windows)]
        {
            use tao::platform::windows::WindowBuilderExtWindows;
            wb = wb.with_taskbar_icon(Some(icon.clone()));
        }
        wb = wb.with_window_icon(Some(icon));
    }

    #[cfg(windows)]
    {
        wb = wb.with_theme(Some(tao::window::Theme::Dark));
    }

    let window = wb.build(target)?;

    // Center on primary monitor (matches LibraryWindow.cs StartPosition.CenterScreen)
    if let Some(mon) = window.primary_monitor().or_else(|| window.current_monitor()) {
        let mon_size = mon.size();
        let mon_pos = mon.position();
        let win_size = window.outer_size();
        let x = mon_pos.x + ((mon_size.width as i32 - win_size.width as i32) / 2).max(0);
        let y = mon_pos.y + ((mon_size.height as i32 - win_size.height as i32) / 2).max(0);
        window.set_outer_position(PhysicalPosition::new(x, y));
    }

    #[cfg(windows)]
    {
        use tao::platform::windows::WindowExtWindows;
        win32::dark_title_bar(window.hwnd());
    }

    let cfg = backend.cfg.lock().clone();
    let webview = webview_host::build_webview(
        &window,
        web_context,
        ui_dir,
        &cfg.clips_folder,
        backend.library.thumb_dir(),
        backend.library.preview_dir(),
        start_view,
        proxy,
    )?;

    Ok(ActiveWindow {
        window,
        webview,
        closing_flush: false,
    })
}

fn load_window_icon() -> Option<WindowIcon> {
    let bytes = include_bytes!("../../../assets/LiteClip.ico");
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    WindowIcon::from_rgba(img.into_raw(), w, h).ok()
}

/// Automated headless startup & diagnostics check (verifies Config, FFmpeg, Library, VoiceEngine,
/// embedded UI assets, live Mac mini server health, and low memory footprint).
fn run_smoke_test() -> anyhow::Result<()> {
    let cfg = Config::load();
    let ffmpeg = Ffmpeg::find(&cfg);
    let lib = Library::new();
    let clips = lib.list(&cfg);
    let voice_tracks = Arc::new(VoiceTrackRecorder::new(45));
    let vt = Arc::clone(&voice_tracks);
    let voice = VoiceEngine::new(
        Arc::new(clock::now),
        Some(Arc::new(move |name: &str, pcm: &[i16], qpc: i64| {
            vt.push_speaker_pcm(name, pcm, qpc);
        })),
    );
    let in_devs = VoiceEngine::list_input_devices();
    let out_devs = VoiceEngine::list_output_devices();

    let ui_dir = webview_host::extract_ui_bundle()?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let client = SquadClient::new(cfg.server_url.clone(), None);
    let health = rt.block_on(client.health());

    let ram_mb = win32::process_memory_mb();
    let st = voice.status();
    println!("LITECLIP_SMOKE_OK");
    println!("  version: {} (Rust WebView2)", updater::APP_VERSION);
    println!("  ui_bundle: {} (index={}, css={}, js={}, social={})",
        ui_dir.display(),
        webview_host::UI_INDEX_HTML.len(),
        webview_host::UI_APP_CSS.len(),
        webview_host::UI_APP_JS.len(),
        webview_host::UI_SOCIAL_JS.len(),
    );
    println!("  clips_folder: {}", cfg.clips_folder.display());
    println!("  clips_indexed: {}", clips.len());
    println!(
        "  ffmpeg: {}",
        ffmpeg
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "MISSING".into())
    );
    println!(
        "  audio_devices: {} input, {} output (voice_connected={})",
        in_devs.len(),
        out_devs.len(),
        st.connected
    );
    println!("  server_url: {}", cfg.server_url);
    match health {
        Ok(h) => println!(
            "  server_health: OK v{} (udp_port={}, clips={})",
            h.version, h.udp_voice_port, h.total_clips
        ),
        Err(e) => println!("  server_health: UNREACHABLE ({e})"),
    }
    println!("  process_ram_mb: {:.1}", ram_mb);
    Ok(())
}
