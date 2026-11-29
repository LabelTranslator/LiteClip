use egui::{Color32, CornerRadius, Margin, RichText, Stroke, Ui};
use liteclip_net::VoiceTransportMode;

use crate::state::{LiteClipApp, NavTab};
use crate::theme::{danger_button, format_bytes, subtle_button};

pub fn draw_sidebar(app: &mut LiteClipApp, ui: &mut Ui) {
    let theme = app.theme;

    // Brand header
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::hover());
        let p = ui.painter();
        p.circle_stroke(rect.center(), 10.5, Stroke::new(2.2_f32, theme.accent));
        p.circle_filled(rect.center(), 5.0, theme.accent);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(RichText::new("LiteClip").size(16.0).strong().color(theme.text));
            ui.label(RichText::new("Rust · Native").size(10.5).color(theme.text3));
        });
    });
    ui.add_space(14.0);

    // Primary navigation
    let fav_count = app.clips.iter().filter(|c| c.favorite).count();
    let incoming_reqs = app
        .friends
        .iter()
        .filter(|f| f.status == liteclip_protocol::FriendStatus::PendingIncoming)
        .count();
    let online_friends = app
        .friends
        .iter()
        .filter(|f| f.status == liteclip_protocol::FriendStatus::Accepted && f.user.online)
        .count();
    let voice_status = app.voice.status();
    let total_voice_peers: usize = app
        .voice_rooms
        .values()
        .map(|r| r.participants.len())
        .sum();

    let nav_items = [
        (NavTab::Clips, "Clips", Some(app.clips.len().to_string())),
        (
            NavTab::Favorites,
            "Favorites",
            (fav_count > 0).then(|| fav_count.to_string()),
        ),
        (
            NavTab::Friends,
            "Friends",
            if incoming_reqs > 0 {
                Some(format!("{incoming_reqs} NEW"))
            } else if online_friends > 0 {
                Some(format!("{online_friends} online"))
            } else {
                None
            },
        ),
        (
            NavTab::Squads,
            "Squads & Albums",
            (!app.squads.is_empty()).then(|| app.squads.len().to_string()),
        ),
        (
            NavTab::ChatVoice,
            "Chat & Voice",
            if voice_status.connected {
                Some("LIVE".into())
            } else if total_voice_peers > 0 {
                Some(format!("{total_voice_peers} in call"))
            } else {
                None
            },
        ),
        (NavTab::Settings, "Settings", None),
    ];

    for (tab, label, badge) in nav_items {
        let active = app.nav == tab && app.selected_clip_id.is_none();
        let fill = if active {
            theme.accent_soft
        } else {
            Color32::TRANSPARENT
        };
        let stroke = if active {
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(theme.accent.r(), theme.accent.g(), theme.accent.b(), 120))
        } else {
            Stroke::NONE
        };
        let text_color = if active { theme.text } else { theme.text2 };

        let resp = egui::Frame::NONE
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(label).size(13.5).strong().color(text_color));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(ref b) = badge {
                            let is_live = b == "LIVE";
                            let is_new = b.ends_with("NEW");
                            let bg = if is_live {
                                theme.green
                            } else if is_new {
                                theme.accent
                            } else {
                                theme.surface3
                            };
                            let fg = if is_live {
                                Color32::from_rgb(12, 16, 14)
                            } else if is_new {
                                theme.on_accent
                            } else {
                                theme.text2
                            };
                            egui::Frame::NONE
                                .fill(bg)
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(Margin::symmetric(6, 1))
                                .show(ui, |ui| {
                                    ui.label(RichText::new(b).size(10.5).strong().color(fg));
                                });
                        }
                    });
                });
            })
            .response
            .interact(egui::Sense::click());

        if resp.clicked() {
            if app.selected_clip_id.is_some() {
                app.close_local_clip();
            }
            app.nav = tab;
        }
    }

    // Account quick status
    ui.add_space(10.0);
    if let Some(ref me) = app.me {
        egui::Frame::NONE
            .fill(theme.surface)
            .stroke(Stroke::new(1.0_f32, theme.border))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    crate::theme::paint_avatar(ui, &me.display_name, &me.avatar_color, 13.0, false);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(RichText::new(&me.display_name).size(12.5).strong().color(theme.text));
                        let dot_color = if app.ws_connected { theme.green } else { theme.amber };
                        let st = if app.ws_connected {
                            format!("@{} · Online", me.username)
                        } else {
                            "Connecting...".into()
                        };
                        ui.label(RichText::new(st).size(10.5).color(dot_color));
                    });
                });
            });
    }

    // Push bottom dock to bottom of sidebar
    ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
        ui.add_space(4.0);

        // Live RAM & encoder micro-footer
        ui.horizontal(|ui| {
            let enc_label = app
                .recorder
                .encoder_vendor(&app.cfg)
                .unwrap_or("GPU");
            ui.label(
                RichText::new(format!("{enc_label} · {:.0} MB RAM", app.ram_mb))
                    .size(11.0)
                    .color(theme.text3),
            );
        });

        ui.add_space(6.0);

        // Storage usage meter
        let cap_bytes = (app.cfg.max_storage_gb.max(1) as u64) * 1024 * 1024 * 1024;
        let frac = (app.used_bytes as f32 / cap_bytes as f32).clamp(0.0, 1.0);
        egui::Frame::NONE
            .fill(theme.surface)
            .stroke(Stroke::new(1.0_f32, theme.border))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Storage").size(11.5).color(theme.text2));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} / {} GB",
                                format_bytes(app.used_bytes),
                                app.cfg.max_storage_gb
                            ))
                            .size(11.0)
                            .color(theme.text3),
                        );
                    });
                });
                ui.add_space(4.0);
                let (bar_rect, _) =
                    ui.allocate_exact_size(egui::vec2(ui.available_width(), 5.0), egui::Sense::hover());
                ui.painter()
                    .rect_filled(bar_rect, CornerRadius::same(3), theme.surface3);
                let mut fill_rect = bar_rect;
                fill_rect.max.x = fill_rect.min.x + bar_rect.width() * frac;
                let bar_color = if frac > 0.9 { theme.amber } else { theme.accent };
                ui.painter()
                    .rect_filled(fill_rect, CornerRadius::same(3), bar_color);
            });

        ui.add_space(6.0);

        // Recording status pill (click to pause/resume) + quick save button
        let rec_state = app.recorder.recording_state(app.ffmpeg_exe.as_ref());
        let rec_text = app.recorder.status_text(&app.cfg, app.ffmpeg_exe.as_ref());
        let dot_color = match rec_state {
            "recording" => theme.accent,
            "starting" => theme.amber,
            "paused" => theme.text3,
            _ => theme.red,
        };
        let paused = app.recorder.is_paused();
        egui::Frame::NONE
            .fill(theme.surface)
            .stroke(Stroke::new(1.0_f32, theme.border))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (dot_r, _) =
                        ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                    ui.painter().circle_filled(dot_r.center(), 4.5, dot_color);
                    ui.label(RichText::new(&rec_text).size(12.0).strong().color(theme.text));
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(subtle_button(&theme, if paused { "Resume" } else { "Pause" }))
                        .clicked()
                    {
                        app.recorder
                            .set_paused(!paused, &app.cfg, app.ffmpeg_exe.as_ref());
                    }
                    if !app.cfg.hotkeys.is_empty()
                        && ui
                            .add(subtle_button(
                                &theme,
                                &format!("Clip [{}]", app.cfg.hotkeys[0].key),
                            ))
                            .clicked()
                    {
                        app.trigger_save_hotkey(0);
                    }
                });
            });

        // Persistent Voice Call Dock when connected to a voice room!
        if voice_status.connected {
            ui.add_space(6.0);
            let mut toggle_mute = false;
            let mut toggle_deafen = false;
            let mut leave = false;
            egui::Frame::NONE
                .fill(Color32::from_rgb(18, 28, 24))
                .stroke(Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(70, 214, 143, 95)))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let (dot, _) =
                            ui.allocate_exact_size(egui::vec2(9.0, 9.0), egui::Sense::hover());
                        ui.painter().circle_filled(dot.center(), 4.0, theme.green);
                        let room_name = app
                            .active_voice_channel_name
                            .as_deref()
                            .unwrap_or("Voice Call");
                        ui.label(
                            RichText::new(room_name)
                                .size(12.5)
                                .strong()
                                .color(theme.green),
                        );
                    });
                    let mode_txt = match voice_status.transport {
                        VoiceTransportMode::Udp => match voice_status.ping_ms {
                            Some(ms) => format!("UDP · {ms} ms · {} peer(s)", voice_status.peers.len()),
                            None => format!("UDP · {} peer(s)", voice_status.peers.len()),
                        },
                        VoiceTransportMode::WebSocket => match voice_status.ping_ms {
                            Some(ms) => format!("Cloud Voice · {ms} ms · {} peer(s)", voice_status.peers.len()),
                            None => format!("Cloud Voice · {} peer(s)", voice_status.peers.len()),
                        },
                        VoiceTransportMode::Connecting => "Connecting voice...".into(),
                    };
                    ui.label(RichText::new(mode_txt).size(11.0).color(theme.text2));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let mute_lbl = if voice_status.muted { "Unmute" } else { "Mute" };
                        if ui.add(subtle_button(&theme, mute_lbl)).clicked() {
                            toggle_mute = true;
                        }
                        let deaf_lbl = if voice_status.deafened { "Undeaf" } else { "Deaf" };
                        if ui.add(subtle_button(&theme, deaf_lbl)).clicked() {
                            toggle_deafen = true;
                        }
                        if ui.add(danger_button(&theme, "Leave")).clicked() {
                            leave = true;
                        }
                    });
                });
            if toggle_mute {
                app.toggle_voice_mute();
            }
            if toggle_deafen {
                app.toggle_voice_deafen();
            }
            if leave {
                app.leave_voice();
            }
        }
    });
}
