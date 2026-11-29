#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod icons;
mod recorder;
mod state;
mod theme;
mod tray;
mod views;

use std::sync::Arc;

use egui::{Color32, CornerRadius, Margin, RichText, Stroke};
use liteclip_core::{Config, Ffmpeg, Library, VoiceTrackRecorder, clock, updater, win32};
use liteclip_net::{SquadClient, VoiceEngine};

use crate::state::{LiteClipApp, NavTab, ToastKind};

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
    // into %LOCALAPPDATA%\Programs\LiteClip\LiteClip.exe (stripping Mark-of-the-Web, creating Start Menu
    // shortcut, enabling autostart on first install) and launch the installed copy.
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

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("LiteClip")
        .with_inner_size([1240.0, 800.0])
        .with_min_inner_size([880.0, 560.0])
        .with_visible(!start_minimized);

    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };

    eframe::run_native(
        "LiteClip",
        options,
        Box::new(move |cc| {
            egui_extras::install_image_loaders(&cc.egui_ctx);
            theme::install_fonts(&cc.egui_ctx);
            let app = LiteClipApp::new(start_minimized, just_updated);
            app.theme.apply(&cc.egui_ctx);
            apply_dark_titlebar(cc);
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow::anyhow!("eframe error: {e}"))?;

    Ok(())
}

/// Automated headless startup & diagnostics check (verifies Config, FFmpeg, Library, VoiceEngine,
/// live Mac mini server health, and low memory footprint without requiring a display session).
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

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let client = SquadClient::new(cfg.server_url.clone(), None);
    let health = rt.block_on(client.health());

    let ram_mb = win32::process_memory_mb();
    let st = voice.status();
    println!("LITECLIP_SMOKE_OK");
    println!("  version: {} (Rust Native)", updater::APP_VERSION);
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

fn load_window_icon() -> Option<egui::IconData> {
    let bytes = include_bytes!("../../../assets/LiteClip.ico");
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width: w,
        height: h,
    })
}

fn apply_dark_titlebar(_cc: &eframe::CreationContext<'_>) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(wh) = _cc.window_handle()
            && let RawWindowHandle::Win32(h) = wh.as_raw()
        {
            win32::dark_title_bar(h.hwnd.get());
        }
    }
}

impl eframe::App for LiteClipApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Intercept window X button -> hide cleanly to tray (freeing video textures/players for minimal gaming RAM!)
        if ctx.input(|i| i.viewport().close_requested()) && !self.should_exit {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hidden_to_tray = true;
            self.close_local_clip();
            self.close_squad_clip();
            self.tex_cache.clear();
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }

        // Poll background events, hotkeys, tray icon, and push-to-talk
        self.poll_background_events(ctx);

        // Keep polling hotkeys/tray gently even when hidden in system tray (low CPU wakeups)
        if self.hidden_to_tray {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
            return;
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }

        // Upload any newly decoded video frames to GPU
        self.sync_video_texture(ctx);

        let theme = self.theme;

        // Left Sidebar (hidden only when local clip player is fullscreen)
        if !self.fullscreen_player {
            egui::SidePanel::left("liteclip_sidebar")
                .exact_width(232.0)
                .resizable(false)
                .frame(
                    egui::Frame::NONE
                        .fill(theme.bg_side)
                        .stroke(Stroke::new(1.0_f32, theme.border))
                        .inner_margin(Margin::symmetric(12, 14)),
                )
                .show(ctx, |ui| {
                    views::sidebar::draw_sidebar(self, ui);
                });
        }

        // Active job progress bar at bottom if encoding/uploading/importing
        if let Some(ref label) = self.busy_label.clone() {
            egui::TopBottomPanel::bottom("busy_bar")
                .frame(
                    egui::Frame::NONE
                        .fill(theme.bg_side)
                        .stroke(Stroke::new(1.0_f32, theme.border))
                        .inner_margin(Margin::symmetric(18, 10)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(theme::semibold(label, 12.5, theme.text));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add(
                                egui::ProgressBar::new(self.busy_progress.clamp(0.0, 1.0))
                                    .desired_width(220.0)
                                    .show_percentage(),
                            );
                        });
                    });
                });
        }

        // Main Workspace Area
        let workspace_margin = if self.nav == NavTab::Squads && self.me.is_some() && self.selected_clip_id.is_none() {
            Margin::same(16)
        } else {
            Margin::symmetric(24, 20)
        };
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(theme.bg)
                    .inner_margin(workspace_margin),
            )
            .show(ctx, |ui| {
                if self.selected_clip_id.is_some() {
                    views::editor::draw_editor_view(self, ctx, ui);
                } else {
                    match self.nav {
                        NavTab::Clips | NavTab::Favorites => {
                            views::clips::draw_clips_view(self, ctx, ui);
                        }
                        NavTab::Friends => {
                            views::friends::draw_friends_view(self, ui);
                        }
                        NavTab::Squads => {
                            views::squads::draw_squads_view(self, ctx, ui);
                        }
                        NavTab::Settings => {
                            views::settings::draw_settings_view(self, ctx, ui);
                        }
                    }
                }
            });

        // Global Post-to-Squad Sheet (reachable from both Clips & Editor)
        views::squads::draw_post_clip_modal(self, ctx);

        // Floating Toast Notifications (bottom-right, elevated macOS glass pill)
        if !self.toasts.is_empty() {
            egui::Area::new(egui::Id::new("liteclip_toasts"))
                .anchor(egui::Align2::RIGHT_BOTTOM, [-20.0, -20.0])
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    ui.vertical(|ui| {
                        for t in &self.toasts {
                            let dot_color = match t.kind {
                                ToastKind::Success => theme.green,
                                ToastKind::Error => theme.red,
                                ToastKind::Info => theme.text2,
                            };
                            egui::Frame::NONE
                                .fill(theme.sheet_bg)
                                .stroke(Stroke::new(1.0_f32, theme.border2))
                                .corner_radius(CornerRadius::same(10))
                                .shadow(egui::epaint::Shadow {
                                    offset: [0, 8],
                                    blur: 24,
                                    spread: 0,
                                    color: Color32::from_rgba_unmultiplied(0, 0, 0, 140),
                                })
                                .inner_margin(Margin::symmetric(14, 10))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        icons::draw_status_dot(ui, 3.8, dot_color);
                                        ui.label(
                                            RichText::new(&t.message)
                                                .size(12.5)
                                                .color(theme.text),
                                        );
                                    });
                                });
                            ui.add_space(6.0);
                        }
                    });
                });
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.shutdown();
    }
}
