use egui::{Color32, RichText, Stroke, Ui, Vec2};
use liteclip_core::{ClipKey, Config, MAX_HOTKEYS, win32};
use liteclip_net::VoiceEngine;

use crate::state::LiteClipApp;
use crate::theme::{
    ACCENT_SWATCHES, card_frame, danger_button, parse_hex_color, primary_button, subtle_button,
};

pub fn draw_settings_view(app: &mut LiteClipApp, ctx: &egui::Context, ui: &mut Ui) {
    let theme = app.theme;

    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Settings")
                .size(22.0)
                .strong()
                .color(theme.text),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(primary_button(&theme, "Save Settings")).clicked() {
                app.apply_settings_draft(ctx);
            }
            if ui.add(subtle_button(&theme, "Reset Draft")).clicked() {
                app.settings_draft = app.cfg.clone();
            }
        });
    });

    ui.add_space(10.0);

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // 1. Recording & Capture
            card_frame(&theme).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Recording & Capture").size(15.0).strong());
                ui.add_space(8.0);

                let refresh = win32::refresh_rate_for(app.settings_draft.monitor);
                let match_fps = Config::match_monitor(refresh);

                ui.horizontal(|ui| {
                    ui.label("Frame rate:");
                    ui.selectable_value(&mut app.settings_draft.fps, 60, "60 fps");
                    ui.selectable_value(&mut app.settings_draft.fps, 120, "120 fps");
                    ui.selectable_value(
                        &mut app.settings_draft.fps,
                        0,
                        format!("Match monitor ({match_fps} fps @ {refresh} Hz)"),
                    );
                });

                ui.add_space(6.0);
                let mut preset = app.settings_draft.quality_preset().to_string();
                ui.horizontal(|ui| {
                    ui.label("Quality:");
                    if ui
                        .selectable_value(&mut preset, "standard".into(), "Standard (smaller)")
                        .changed()
                    {
                        app.settings_draft.set_quality_preset("standard");
                    }
                    if ui
                        .selectable_value(&mut preset, "high".into(), "High (recommended)")
                        .changed()
                    {
                        app.settings_draft.set_quality_preset("high");
                    }
                    if ui
                        .selectable_value(&mut preset, "max".into(), "Max (sharpest)")
                        .changed()
                    {
                        app.settings_draft.set_quality_preset("max");
                    }
                });

                ui.add_space(6.0);
                ui.checkbox(
                    &mut app.settings_draft.mic,
                    "Record microphone on its own audio track",
                );
                ui.checkbox(
                    &mut app.settings_draft.discord,
                    "Separate external Discord audio track (Windows 11 process loopback)",
                );
                ui.label(
                    RichText::new("Tip: When in a LiteClip Voice Call, every friend is automatically recorded onto their own isolated \"Voice: <Name>\" track!")
                        .size(11.5)
                        .color(theme.green),
                );
            });

            ui.add_space(10.0);

            // 2. Clip Hotkeys (1..=6)
            card_frame(&theme).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Clip Hotkeys").size(15.0).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if app.settings_draft.hotkeys.len() < MAX_HOTKEYS
                            && ui.add(subtle_button(&theme, "+ Add Hotkey")).clicked()
                        {
                            app.settings_draft
                                .hotkeys
                                .push(ClipKey::new("F9", 30, false));
                        }
                    });
                });
                ui.add_space(6.0);

                let mut remove_idx: Option<usize> = None;
                let count = app.settings_draft.hotkeys.len();
                for (i, hk) in app.settings_draft.hotkeys.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(format!("#{}:", i + 1));
                        ui.add(
                            egui::TextEdit::singleline(&mut hk.key)
                                .hint_text("F8 / Shift+F8")
                                .desired_width(120.0),
                        );
                        ui.label("Length:");
                        ui.add(
                            egui::DragValue::new(&mut hk.seconds)
                                .range(5..=300)
                                .suffix(" s"),
                        );
                        ui.selectable_value(&mut hk.full, false, "720p");
                        ui.selectable_value(&mut hk.full, true, "Full res");
                        if count > 1 && ui.add(danger_button(&theme, "×")).clicked() {
                            remove_idx = Some(i);
                        }
                    });
                }
                if let Some(idx) = remove_idx {
                    app.settings_draft.hotkeys.remove(idx);
                }
            });

            ui.add_space(10.0);

            // 3. Storage & Sharing
            card_frame(&theme).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Storage & Sharing").size(15.0).strong());
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    ui.label("Clips folder:");
                    let mut folder_str = app
                        .settings_draft
                        .clips_folder
                        .to_string_lossy()
                        .into_owned();
                    if ui
                        .add(egui::TextEdit::singleline(&mut folder_str).desired_width(320.0))
                        .changed()
                    {
                        app.settings_draft.clips_folder = std::path::PathBuf::from(folder_str);
                    }
                    if ui.add(subtle_button(&theme, "Browse...")).clicked()
                        && let Some(dir) = rfd::FileDialog::new().pick_folder()
                    {
                        app.settings_draft.clips_folder = dir;
                    }
                });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("Storage limit (auto-deletes oldest unstarred recordings):");
                    ui.add(
                        egui::DragValue::new(&mut app.settings_draft.max_storage_gb)
                            .range(1..=10000)
                            .suffix(" GB"),
                    );
                });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("Public link expiry:");
                    ui.selectable_value(
                        &mut app.settings_draft.link_expiry,
                        "24h".into(),
                        "24 hours",
                    );
                    ui.selectable_value(
                        &mut app.settings_draft.link_expiry,
                        "72h".into(),
                        "72 hours",
                    );
                    ui.selectable_value(
                        &mut app.settings_draft.link_expiry,
                        "never".into(),
                        "Never",
                    );
                });
            });

            ui.add_space(10.0);

            // 4. Squad Server & Voice Call Audio
            card_frame(&theme).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new("LiteClip Server & Voice")
                        .size(15.0)
                        .strong(),
                );
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    ui.label("Server URL:");
                    ui.add(
                        egui::TextEdit::singleline(&mut app.settings_draft.server_url)
                            .desired_width(290.0),
                    );
                    if ui.add(subtle_button(&theme, "Test")).clicked() {
                        app.client
                            .set_base_url(app.settings_draft.server_url.clone());
                        app.check_server_health();
                    }
                    if ui.add(subtle_button(&theme, "Reset Default")).clicked() {
                        app.settings_draft.server_url =
                            liteclip_protocol::DEFAULT_SERVER_URL.to_string();
                        app.client
                            .set_base_url(app.settings_draft.server_url.clone());
                        app.check_server_health();
                    }
                });
                if let Some(ref health) = app.server_health {
                    match health {
                        Ok(h) => {
                            ui.label(
                                RichText::new(format!(
                                    "● Reachable: v{} · UDP voice :{} · {} clips stored",
                                    h.version, h.udp_voice_port, h.total_clips
                                ))
                                .size(11.5)
                                .color(theme.green),
                            );
                        }
                        Err(e) => {
                            ui.label(
                                RichText::new(format!("● Unreachable: {e}"))
                                    .size(11.5)
                                    .color(theme.red),
                            );
                        }
                    }
                }

                if let Some(ref me) = app.me {
                    ui.add_space(6.0);
                    let uname = me.username.clone();
                    let dname = me.display_name.clone();
                    let mut sign_out = false;
                    ui.horizontal(|ui| {
                        ui.label(format!("Signed in as {dname} (@{uname})"));
                        if ui.add(danger_button(&theme, "Sign Out")).clicked() {
                            sign_out = true;
                        }
                    });
                    if sign_out {
                        app.logout();
                    }
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label("Voice Input (Mic):");
                    let in_sel = if app.settings_draft.voice_input_device.is_empty() {
                        "System Default".to_string()
                    } else {
                        app.settings_draft.voice_input_device.clone()
                    };
                    egui::ComboBox::from_id_salt("voice_in_dev")
                        .selected_text(in_sel)
                        .width(240.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut app.settings_draft.voice_input_device,
                                String::new(),
                                "System Default",
                            );
                            for dev in &app.input_devices {
                                ui.selectable_value(
                                    &mut app.settings_draft.voice_input_device,
                                    dev.clone(),
                                    dev,
                                );
                            }
                        });
                    if ui.add(subtle_button(&theme, "Refresh")).clicked() {
                        app.input_devices = VoiceEngine::list_input_devices();
                        app.output_devices = VoiceEngine::list_output_devices();
                    }
                });

                ui.horizontal(|ui| {
                    ui.label("Voice Output:");
                    let out_sel = if app.settings_draft.voice_output_device.is_empty() {
                        "System Default".to_string()
                    } else {
                        app.settings_draft.voice_output_device.clone()
                    };
                    egui::ComboBox::from_id_salt("voice_out_dev")
                        .selected_text(out_sel)
                        .width(240.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut app.settings_draft.voice_output_device,
                                String::new(),
                                "System Default",
                            );
                            for dev in &app.output_devices {
                                ui.selectable_value(
                                    &mut app.settings_draft.voice_output_device,
                                    dev.clone(),
                                    dev,
                                );
                            }
                        });
                });

                ui.add_space(6.0);
                ui.checkbox(
                    &mut app.settings_draft.voice_noise_suppression,
                    "RNNoise AI Noise Suppression (removes keyboard/fan background noise)",
                );
                ui.horizontal(|ui| {
                    ui.label("Voice Activity Threshold:");
                    ui.add(
                        egui::Slider::new(
                            &mut app.settings_draft.voice_vad_threshold_db,
                            -60.0..=-15.0,
                        )
                        .suffix(" dB"),
                    );
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut app.settings_draft.voice_push_to_talk, "Push-to-Talk");
                    if app.settings_draft.voice_push_to_talk {
                        ui.label("Key:");
                        ui.add(
                            egui::TextEdit::singleline(&mut app.settings_draft.voice_ptt_key)
                                .desired_width(80.0),
                        );
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Call Output Volume:");
                    let mut pct = (app.settings_draft.voice_output_volume * 100.0).round();
                    if ui
                        .add(egui::Slider::new(&mut pct, 0.0..=200.0).suffix("%"))
                        .changed()
                    {
                        app.settings_draft.voice_output_volume = (pct / 100.0).clamp(0.0, 2.0);
                    }
                });
            });

            ui.add_space(10.0);

            // 5. Appearance & System
            card_frame(&theme).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Appearance & System").size(15.0).strong());
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    ui.label("Accent color:");
                    for (name, hex) in ACCENT_SWATCHES {
                        let c = parse_hex_color(hex);
                        let selected = app.settings_draft.accent.eq_ignore_ascii_case(hex);
                        let (r, resp) =
                            ui.allocate_exact_size(Vec2::new(22.0, 22.0), egui::Sense::click());
                        ui.painter().circle_filled(r.center(), 9.0, c);
                        if selected {
                            ui.painter()
                                .circle_stroke(r.center(), 10.5, Stroke::new(2.0_f32, Color32::WHITE));
                        }
                        if resp.on_hover_text(*name).clicked() {
                            app.settings_draft.accent = (*hex).to_string();
                        }
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut app.settings_draft.accent)
                            .desired_width(80.0),
                    );
                });

                ui.add_space(6.0);
                ui.checkbox(
                    &mut app.settings_draft.start_with_windows,
                    "Start LiteClip automatically with Windows",
                );

                ui.add_space(6.0);
                let enc = app
                    .recorder
                    .encoder_vendor(&app.cfg)
                    .unwrap_or("Auto-detecting");
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "LiteClip v{} (Rust Native) · GPU Encoder: {enc} · Windows Build {} · Process RAM: {:.1} MB",
                            liteclip_core::updater::APP_VERSION,
                            win32::windows_build(),
                            app.ram_mb
                        ))
                        .size(11.5)
                        .color(theme.text3),
                    );
                    if ui.add(subtle_button(&theme, "Check for Updates")).clicked() {
                        app.check_for_updates_now();
                    }
                });
            });
        });
}
