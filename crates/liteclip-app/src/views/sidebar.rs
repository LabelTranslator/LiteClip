use egui::{Color32, CornerRadius, Margin, RichText, Sense, Stroke, Ui, pos2, vec2};
use liteclip_net::VoiceTransportMode;

use crate::icons::{Icon, draw_status_dot, paint_icon};
use crate::state::{LiteClipApp, NavTab};
use crate::theme::{
    danger_button, format_bytes, icon_button, paint_avatar_ex, semibold, subtle_button,
};

pub fn draw_sidebar(app: &mut LiteClipApp, ui: &mut Ui) {
    let theme = app.theme;

    // Minimal brand mark
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        let (rect, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
        let p = ui.painter();
        p.circle_stroke(rect.center(), 8.8, Stroke::new(2.0_f32, theme.accent));
        p.circle_filled(rect.center(), 4.2, theme.accent);
        ui.add_space(4.0);
        ui.label(semibold("LiteClip", 16.0, theme.text));
    });
    ui.add_space(16.0);

    // Compute live badges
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

    enum Badge {
        Count(String),
        Accent(String),
        Live(String),
    }

    let nav_items = [
        (
            NavTab::Clips,
            Icon::Clips,
            "Clips",
            Some(Badge::Count(app.clips.len().to_string())),
        ),
        (
            NavTab::Favorites,
            Icon::StarOutline,
            "Favorites",
            (fav_count > 0).then(|| Badge::Count(fav_count.to_string())),
        ),
        (
            NavTab::Friends,
            Icon::Friends,
            "Friends",
            if incoming_reqs > 0 {
                Some(Badge::Accent(incoming_reqs.to_string()))
            } else if online_friends > 0 {
                Some(Badge::Count(online_friends.to_string()))
            } else {
                None
            },
        ),
        (
            NavTab::Squads,
            Icon::Squads,
            "Squads",
            if voice_status.connected {
                Some(Badge::Live("LIVE".into()))
            } else if total_voice_peers > 0 {
                Some(Badge::Live(format!("{total_voice_peers}")))
            } else if !app.squads.is_empty() {
                Some(Badge::Count(app.squads.len().to_string()))
            } else {
                None
            },
        ),
        (NavTab::Settings, Icon::Settings, "Settings", None),
    ];

    ui.spacing_mut().item_spacing.y = 3.0;
    for (tab, icon, label, badge) in nav_items {
        let active = app.nav == tab && app.selected_clip_id.is_none();
        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(vec2(w, 34.0), Sense::click());

        if ui.is_rect_visible(rect) {
            let p = ui.painter();
            let fill = if active {
                Color32::from_rgba_unmultiplied(255, 255, 255, 19)
            } else if resp.hovered() {
                Color32::from_rgba_unmultiplied(255, 255, 255, 9)
            } else {
                Color32::TRANSPARENT
            };
            if fill != Color32::TRANSPARENT {
                p.rect_filled(rect, CornerRadius::same(8), fill);
            }

            // Leading vector icon (Apple HIG: accent tint when active, monochrome secondary when resting)
            let icon_col = if active {
                theme.accent
            } else if resp.hovered() {
                theme.text
            } else {
                theme.text2
            };
            let icon_rect =
                egui::Rect::from_center_size(pos2(rect.min.x + 19.0, rect.center().y), vec2(15.5, 15.5));
            paint_icon(p, icon, icon_rect, icon_col);

            // Label
            let label_col = if active {
                theme.text
            } else if resp.hovered() {
                theme.text
            } else {
                theme.text2
            };
            let font = if active {
                egui::FontId::new(13.5, egui::FontFamily::Name(crate::theme::SEMIBOLD_FAMILY.into()))
            } else {
                egui::FontId::proportional(13.5)
            };
            let galley = p.layout_no_wrap(label.to_string(), font, label_col);
            p.galley(
                pos2(rect.min.x + 36.0, rect.center().y - galley.size().y * 0.5),
                galley,
                label_col,
            );

            // Quiet right badge
            if let Some(b) = badge {
                match b {
                    Badge::Count(txt) => {
                        let g = p.layout_no_wrap(txt, egui::FontId::proportional(11.5), theme.text3);
                        p.galley(
                            pos2(rect.max.x - g.size().x - 10.0, rect.center().y - g.size().y * 0.5),
                            g,
                            theme.text3,
                        );
                    }
                    Badge::Accent(txt) => {
                        let g = p.layout_no_wrap(
                            txt,
                            egui::FontId::new(10.5, egui::FontFamily::Name(crate::theme::SEMIBOLD_FAMILY.into())),
                            theme.on_accent,
                        );
                        let sz = g.size() + vec2(11.0, 4.0);
                        let br = egui::Rect::from_min_size(
                            pos2(rect.max.x - sz.x - 8.0, rect.center().y - sz.y * 0.5),
                            sz,
                        );
                        p.rect_filled(br, CornerRadius::same(9), theme.accent);
                        p.galley(br.min + vec2(5.5, 2.0), g, theme.on_accent);
                    }
                    Badge::Live(txt) => {
                        let fg = theme.green;
                        let g = p.layout_no_wrap(
                            txt,
                            egui::FontId::new(10.5, egui::FontFamily::Name(crate::theme::SEMIBOLD_FAMILY.into())),
                            fg,
                        );
                        let sz = g.size() + vec2(12.0, 4.0);
                        let br = egui::Rect::from_min_size(
                            pos2(rect.max.x - sz.x - 8.0, rect.center().y - sz.y * 0.5),
                            sz,
                        );
                        p.rect_filled(
                            br,
                            CornerRadius::same(9),
                            Color32::from_rgba_unmultiplied(52, 211, 132, 32),
                        );
                        p.galley(br.min + vec2(6.0, 2.0), g, fg);
                    }
                }
            }
        }

        if resp.clicked() {
            if app.selected_clip_id.is_some() {
                app.close_local_clip();
            }
            app.nav = tab;
        }
    }

    // Bottom utility dock (clean, calm hierarchy — no 3 stacked wireframe cards)
    ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
        ui.spacing_mut().item_spacing.y = 8.0;

        // 1. Account & tiny telemetry row
        if let Some(ref me) = app.me {
            ui.horizontal(|ui| {
                paint_avatar_ex(
                    ui,
                    &me.display_name,
                    &me.avatar_color,
                    12.5,
                    false,
                    Some(app.ws_connected),
                );
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.label(semibold(&me.display_name, 12.5, theme.text));
                    let enc = app.recorder.encoder_vendor(&app.cfg).unwrap_or("GPU");
                    ui.label(
                        RichText::new(format!("@{} · {enc} · {:.0} MB", me.username, app.ram_mb))
                            .size(10.5)
                            .color(theme.text3),
                    );
                });
            });
        } else {
            let enc = app.recorder.encoder_vendor(&app.cfg).unwrap_or("GPU");
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("{enc} · {:.0} MB RAM", app.ram_mb))
                        .size(11.0)
                        .color(theme.text3),
                );
            });
        }

        // Subtle divider
        let (sep_r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(sep_r, CornerRadius::ZERO, theme.border);

        // 2. Clean 2-line storage meter (borderless)
        let cap_bytes = (app.cfg.max_storage_gb.max(1) as u64) * 1024 * 1024 * 1024;
        let frac = (app.used_bytes as f32 / cap_bytes as f32).clamp(0.0, 1.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal(|ui| {
                ui.label(RichText::new("Storage").size(11.0).color(theme.text3));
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
            let (bar_rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 3.5), Sense::hover());
            ui.painter()
                .rect_filled(bar_rect, CornerRadius::same(2), theme.surface2);
            let mut fill_rect = bar_rect;
            fill_rect.max.x = fill_rect.min.x + (bar_rect.width() * frac).max(3.0);
            let bar_color = if frac > 0.9 { theme.amber } else { theme.accent };
            ui.painter()
                .rect_filled(fill_rect, CornerRadius::same(2), bar_color);
        });

        // 3. Recorder status capsule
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
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(10, 9))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    draw_status_dot(ui, 3.8, dot_color);
                    ui.label(semibold(&rec_text, 12.0, theme.text));
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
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
                                &format!("Clip {}", app.cfg.hotkeys[0].key),
                            ))
                            .clicked()
                    {
                        app.trigger_save_hotkey(0);
                    }
                });
            });

        // 4. Persistent Voice Call mini-dock when connected
        if voice_status.connected {
            let mut toggle_mute = false;
            let mut toggle_deafen = false;
            let mut leave = false;
            egui::Frame::NONE
                .fill(Color32::from_rgba_unmultiplied(52, 211, 132, 18))
                .stroke(Stroke::new(
                    1.0_f32,
                    Color32::from_rgba_unmultiplied(52, 211, 132, 55),
                ))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(10, 9))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        draw_status_dot(ui, 3.8, theme.green);
                        let room_name = app
                            .active_voice_channel_name
                            .as_deref()
                            .unwrap_or("Voice Call");
                        ui.label(semibold(room_name, 12.5, theme.green));
                    });
                    let mode_txt = match voice_status.transport {
                        VoiceTransportMode::Udp => match voice_status.ping_ms {
                            Some(ms) => format!("UDP · {ms} ms · {} peer(s)", voice_status.peers.len()),
                            None => format!("UDP · {} peer(s)", voice_status.peers.len()),
                        },
                        VoiceTransportMode::WebSocket => match voice_status.ping_ms {
                            Some(ms) => format!("Voice · {ms} ms · {} peer(s)", voice_status.peers.len()),
                            None => format!("Voice · {} peer(s)", voice_status.peers.len()),
                        },
                        VoiceTransportMode::Connecting => "Connecting voice...".into(),
                    };
                    ui.label(RichText::new(mode_txt).size(11.0).color(theme.text2));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let mic_icon = if voice_status.muted {
                            Icon::MicOff
                        } else {
                            Icon::Mic
                        };
                        if icon_button(
                            ui,
                            &theme,
                            mic_icon,
                            if voice_status.muted { "Unmute" } else { "Mute" },
                        )
                        .clicked()
                        {
                            toggle_mute = true;
                        }
                        let spk_icon = if voice_status.deafened {
                            Icon::SpeakerOff
                        } else {
                            Icon::Speaker
                        };
                        if icon_button(
                            ui,
                            &theme,
                            spk_icon,
                            if voice_status.deafened { "Undeafen" } else { "Deafen" },
                        )
                        .clicked()
                        {
                            toggle_deafen = true;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(danger_button(&theme, "Leave")).clicked() {
                                leave = true;
                            }
                        });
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
