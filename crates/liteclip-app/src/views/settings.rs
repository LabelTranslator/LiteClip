use egui::{Color32, CornerRadius, RichText, Sense, Stroke, Ui, Vec2, vec2};
use liteclip_core::{ClipKey, Config, MAX_HOTKEYS, win32};
use liteclip_net::VoiceEngine;

use crate::icons::{Icon, draw_status_dot};
use crate::state::LiteClipApp;
use crate::theme::{
    ACCENT_SWATCHES, card_frame, danger_button, icon_button, parse_hex_color, primary_button,
    segmented_control, semibold, styled_input, subtle_button,
};

pub fn draw_settings_view(app: &mut LiteClipApp, ctx: &egui::Context, ui: &mut Ui) {
    let theme = app.theme;

    ui.horizontal(|ui| {
        ui.label(semibold("Settings", 22.0, theme.text));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if ui.add(primary_button(&theme, "Save Settings")).clicked() {
                app.apply_settings_draft(ctx);
            }
            if ui.add(subtle_button(&theme, "Reset")).clicked() {
                app.settings_draft = app.cfg.clone();
            }
        });
    });

    ui.add_space(16.0);

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // 1. Recording & Capture
            section_heading(ui, &theme, "Recording & Capture");
            card_frame(&theme).show(ui, |ui| {
                ui.set_width(ui.available_width());

                let refresh = win32::refresh_rate_for(app.settings_draft.monitor);
                let match_fps = Config::match_monitor(refresh);
                let match_lbl = format!("Match monitor ({match_fps} fps)");

                ui.horizontal(|ui| {
                    ui.add_sized(
                        [130.0, 24.0],
                        egui::Label::new(RichText::new("Frame rate").size(13.0).color(theme.text2)),
                    );
                    segmented_control(
                        ui,
                        &theme,
                        &mut app.settings_draft.fps,
                        &[(60, "60 fps"), (120, "120 fps"), (0, match_lbl.as_str())],
                    );
                });

                ui.add_space(10.0);
                let mut q_idx = match app.settings_draft.quality_preset() {
                    "standard" => 0u8,
                    "max" => 2u8,
                    _ => 1u8,
                };
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [130.0, 24.0],
                        egui::Label::new(RichText::new("Quality").size(13.0).color(theme.text2)),
                    );
                    if segmented_control(
                        ui,
                        &theme,
                        &mut q_idx,
                        &[(0, "Standard"), (1, "High"), (2, "Max")],
                    ) {
                        app.settings_draft.set_quality_preset(match q_idx {
                            0 => "standard",
                            2 => "max",
                            _ => "high",
                        });
                    }
                });

                ui.add_space(12.0);
                hairline(ui, &theme);
                ui.add_space(10.0);

                ui.checkbox(
                    &mut app.settings_draft.mic,
                    "Record microphone on its own audio track",
                );
                ui.add_space(4.0);
                ui.checkbox(
                    &mut app.settings_draft.discord,
                    "Separate external Discord audio track (Windows 11 process loopback)",
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Friends in a LiteClip Voice call are automatically recorded onto isolated \"Voice: <Name>\" tracks.",
                    )
                    .size(11.5)
                    .color(theme.text3),
                );
            });

            ui.add_space(18.0);

            // 2. Clip Hotkeys
            ui.horizontal(|ui| {
                ui.label(semibold("Clip Hotkeys", 13.0, theme.text2));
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
            card_frame(&theme).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let mut remove_idx: Option<usize> = None;
                let count = app.settings_draft.hotkeys.len();
                for (i, hk) in app.settings_draft.hotkeys.iter_mut().enumerate() {
                    if i > 0 {
                        ui.add_space(6.0);
                    }
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("#{}", i + 1)).size(12.0).color(theme.text3));
                        styled_input(ui, &theme, &mut hk.key, "F8 / Shift+F8", false, 128.0);
                        ui.add_space(6.0);
                        ui.label(RichText::new("Length").size(12.5).color(theme.text2));
                        ui.add(
                            egui::DragValue::new(&mut hk.seconds)
                                .range(5..=300)
                                .suffix(" s"),
                        );
                        ui.add_space(6.0);
                        segmented_control(
                            ui,
                            &theme,
                            &mut hk.full,
                            &[(false, "720p"), (true, "Full res")],
                        );
                        if count > 1
                            && icon_button(ui, &theme, Icon::Close, "Remove hotkey").clicked()
                        {
                            remove_idx = Some(i);
                        }
                    });
                }
                if let Some(idx) = remove_idx {
                    app.settings_draft.hotkeys.remove(idx);
                }
            });

            ui.add_space(18.0);

            // 3. Storage & Sharing
            section_heading(ui, &theme, "Storage & Sharing");
            card_frame(&theme).show(ui, |ui| {
                ui.set_width(ui.available_width());

                ui.horizontal(|ui| {
                    ui.add_sized(
                        [130.0, 24.0],
                        egui::Label::new(
                            RichText::new("Clips folder").size(13.0).color(theme.text2),
                        ),
                    );
                    let mut folder_str = app
                        .settings_draft
                        .clips_folder
                        .to_string_lossy()
                        .into_owned();
                    if styled_input(ui, &theme, &mut folder_str, "Folder path", false, 340.0)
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

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [130.0, 24.0],
                        egui::Label::new(
                            RichText::new("Storage limit").size(13.0).color(theme.text2),
                        ),
                    );
                    ui.add(
                        egui::DragValue::new(&mut app.settings_draft.max_storage_gb)
                            .range(1..=10000)
                            .suffix(" GB"),
                    );
                    ui.label(
                        RichText::new("Auto-deletes oldest unstarred clips when full")
                            .size(11.5)
                            .color(theme.text3),
                    );
                });

                ui.add_space(10.0);
                let mut exp_idx = match app.settings_draft.link_expiry.as_str() {
                    "72h" => 1u8,
                    "never" => 2u8,
                    _ => 0u8,
                };
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [130.0, 24.0],
                        egui::Label::new(
                            RichText::new("Public link expiry")
                                .size(13.0)
                                .color(theme.text2),
                        ),
                    );
                    if segmented_control(
                        ui,
                        &theme,
                        &mut exp_idx,
                        &[(0, "24 hours"), (1, "72 hours"), (2, "Never")],
                    ) {
                        app.settings_draft.link_expiry = match exp_idx {
                            1 => "72h".into(),
                            2 => "never".into(),
                            _ => "24h".into(),
                        };
                    }
                });
            });

            ui.add_space(18.0);

            // 4. Server & Voice
            section_heading(ui, &theme, "LiteClip Server & Voice");
            card_frame(&theme).show(ui, |ui| {
                ui.set_width(ui.available_width());

                ui.horizontal(|ui| {
                    ui.add_sized(
                        [130.0, 24.0],
                        egui::Label::new(RichText::new("Server URL").size(13.0).color(theme.text2)),
                    );
                    styled_input(
                        ui,
                        &theme,
                        &mut app.settings_draft.server_url,
                        "https://liteclip.labeltranslator.com",
                        false,
                        300.0,
                    );
                    if ui.add(subtle_button(&theme, "Test")).clicked() {
                        app.client
                            .set_base_url(app.settings_draft.server_url.clone());
                        app.check_server_health();
                    }
                    if ui.add(subtle_button(&theme, "Default")).clicked() {
                        app.settings_draft.server_url =
                            liteclip_protocol::DEFAULT_SERVER_URL.to_string();
                        app.client
                            .set_base_url(app.settings_draft.server_url.clone());
                        app.check_server_health();
                    }
                });

                if let Some(ref health) = app.server_health {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.add_space(138.0);
                        match health {
                            Ok(h) => {
                                draw_status_dot(ui, 3.6, theme.green);
                                ui.label(
                                    RichText::new(format!(
                                        "Online · v{} · {} clips hosted",
                                        h.version, h.total_clips
                                    ))
                                    .size(11.5)
                                    .color(theme.green),
                                );
                            }
                            Err(e) => {
                                draw_status_dot(ui, 3.6, theme.red);
                                ui.label(
                                    RichText::new(format!("Unreachable: {e}"))
                                        .size(11.5)
                                        .color(theme.red),
                                );
                            }
                        }
                    });
                }

                if let Some(ref me) = app.me {
                    ui.add_space(10.0);
                    let uname = me.username.clone();
                    let dname = me.display_name.clone();
                    let mut sign_out = false;
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [130.0, 24.0],
                            egui::Label::new(
                                RichText::new("Account").size(13.0).color(theme.text2),
                            ),
                        );
                        ui.label(semibold(format!("{dname} (@{uname})"), 13.0, theme.text));
                        ui.add_space(8.0);
                        if ui.add(danger_button(&theme, "Sign Out")).clicked() {
                            sign_out = true;
                        }
                    });
                    if sign_out {
                        app.logout();
                    }
                }

                ui.add_space(12.0);
                hairline(ui, &theme);
                ui.add_space(10.0);

                ui.horizontal(|ui| {
                    ui.add_sized(
                        [130.0, 24.0],
                        egui::Label::new(
                            RichText::new("Microphone").size(13.0).color(theme.text2),
                        ),
                    );
                    let in_sel = if app.settings_draft.voice_input_device.is_empty() {
                        "System Default".to_string()
                    } else {
                        app.settings_draft.voice_input_device.clone()
                    };
                    egui::ComboBox::from_id_salt("voice_in_dev")
                        .selected_text(in_sel)
                        .width(260.0)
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
                    if icon_button(ui, &theme, Icon::Refresh, "Refresh audio devices").clicked() {
                        app.input_devices = VoiceEngine::list_input_devices();
                        app.output_devices = VoiceEngine::list_output_devices();
                    }
                });

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [130.0, 24.0],
                        egui::Label::new(
                            RichText::new("Output device").size(13.0).color(theme.text2),
                        ),
                    );
                    let out_sel = if app.settings_draft.voice_output_device.is_empty() {
                        "System Default".to_string()
                    } else {
                        app.settings_draft.voice_output_device.clone()
                    };
                    egui::ComboBox::from_id_salt("voice_out_dev")
                        .selected_text(out_sel)
                        .width(260.0)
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

                ui.add_space(10.0);
                ui.checkbox(
                    &mut app.settings_draft.voice_noise_suppression,
                    "RNNoise AI Noise Suppression (removes keyboard and fan noise)",
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [130.0, 24.0],
                        egui::Label::new(
                            RichText::new("Voice threshold").size(13.0).color(theme.text2),
                        ),
                    );
                    ui.add(
                        egui::Slider::new(
                            &mut app.settings_draft.voice_vad_threshold_db,
                            -60.0..=-15.0,
                        )
                        .suffix(" dB"),
                    );
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut app.settings_draft.voice_push_to_talk, "Push-to-Talk");
                    if app.settings_draft.voice_push_to_talk {
                        ui.label(RichText::new("Key:").size(12.5).color(theme.text2));
                        styled_input(
                            ui,
                            &theme,
                            &mut app.settings_draft.voice_ptt_key,
                            "V",
                            false,
                            84.0,
                        );
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [130.0, 24.0],
                        egui::Label::new(
                            RichText::new("Call volume").size(13.0).color(theme.text2),
                        ),
                    );
                    let mut pct = (app.settings_draft.voice_output_volume * 100.0).round();
                    if ui
                        .add(egui::Slider::new(&mut pct, 0.0..=200.0).suffix("%"))
                        .changed()
                    {
                        app.settings_draft.voice_output_volume = (pct / 100.0).clamp(0.0, 2.0);
                    }
                });
            });

            ui.add_space(18.0);

            // 5. Appearance & System
            section_heading(ui, &theme, "Appearance & System");
            card_frame(&theme).show(ui, |ui| {
                ui.set_width(ui.available_width());

                ui.horizontal(|ui| {
                    ui.add_sized(
                        [130.0, 24.0],
                        egui::Label::new(
                            RichText::new("Accent color").size(13.0).color(theme.text2),
                        ),
                    );
                    for (name, hex) in ACCENT_SWATCHES {
                        let c = parse_hex_color(hex);
                        let selected = app.settings_draft.accent.eq_ignore_ascii_case(hex);
                        let (r, resp) =
                            ui.allocate_exact_size(Vec2::new(24.0, 24.0), Sense::click());
                        ui.painter().circle_filled(r.center(), 8.5, c);
                        if selected {
                            ui.painter().circle_stroke(
                                r.center(),
                                11.0,
                                Stroke::new(1.8_f32, Color32::WHITE),
                            );
                        }
                        if resp.on_hover_text(*name).clicked() {
                            app.settings_draft.accent = (*hex).to_string();
                        }
                    }
                    ui.add_space(4.0);
                    styled_input(
                        ui,
                        &theme,
                        &mut app.settings_draft.accent,
                        "#e5484d",
                        false,
                        88.0,
                    );
                });

                ui.add_space(10.0);
                ui.checkbox(
                    &mut app.settings_draft.start_with_windows,
                    "Start LiteClip automatically with Windows",
                );

                ui.add_space(12.0);
                hairline(ui, &theme);
                ui.add_space(10.0);

                let enc = app
                    .recorder
                    .encoder_vendor(&app.cfg)
                    .unwrap_or("Auto-detecting");
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "LiteClip v{} · {enc} Encoder · Windows {} · {:.0} MB RAM",
                            liteclip_core::updater::APP_VERSION,
                            win32::windows_build(),
                            app.ram_mb
                        ))
                        .size(12.0)
                        .color(theme.text3),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(subtle_button(&theme, "Check for Updates")).clicked() {
                            app.check_for_updates_now();
                        }
                    });
                });
            });
            ui.add_space(16.0);
        });
}

fn section_heading(ui: &mut Ui, theme: &crate::theme::Theme, title: &str) {
    ui.label(semibold(title, 13.0, theme.text2));
    ui.add_space(6.0);
}

fn hairline(ui: &mut Ui, theme: &crate::theme::Theme) {
    let (sep, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter()
        .rect_filled(sep, CornerRadius::ZERO, theme.border);
}
