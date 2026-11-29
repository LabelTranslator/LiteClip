use egui::{Color32, CornerRadius, Margin, RichText, Sense, Stroke, Ui, Vec2, pos2, vec2};
use liteclip_net::VoiceTransportMode;
use liteclip_protocol::{ChannelKind, ClientEvent, SquadClip, SquadDetail};

use crate::icons::{Icon, draw_icon, draw_status_dot, paint_icon};
use crate::state::{AppEvent, LiteClipApp, ToastKind};
use crate::theme::{
    card_frame, danger_button, draw_sheet, format_bytes, format_relative_time, icon_button,
    icon_label_button, paint_avatar, primary_button, segmented_control, semibold, styled_input,
    subtle_button,
};

/// Compact Apple-style live Voice Stage bar shown at the top of the unified Squads workspace
/// whenever the user is in a Squad voice room or a 1-on-1 DM call.
pub fn draw_voice_stage_bar(
    app: &mut LiteClipApp,
    ui: &mut Ui,
    status: &liteclip_net::VoiceStatusSnapshot,
) {
    let theme = app.theme;
    let mut toggle_mute = false;
    let mut toggle_deafen = false;
    let mut leave = false;
    let mut peer_vol_updates: Vec<(String, f32)> = Vec::new();
    let mut peer_mute_updates: Vec<(String, bool)> = Vec::new();

    egui::Frame::NONE
        .fill(Color32::from_rgb(19, 25, 23))
        .stroke(Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(52, 211, 132, 65),
        ))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                draw_icon(ui, Icon::Speaker, 15.0, theme.green);
                let room = app
                    .active_voice_channel_name
                    .as_deref()
                    .unwrap_or("Voice Room");
                ui.label(semibold(room, 14.5, theme.text));

                let transport_badge = match status.transport {
                    VoiceTransportMode::Udp => match status.ping_ms {
                        Some(ms) => format!("UDP · {ms} ms"),
                        None => "UDP".into(),
                    },
                    VoiceTransportMode::WebSocket => match status.ping_ms {
                        Some(ms) => format!("Cloud Voice · {ms} ms"),
                        None => "Cloud Voice".into(),
                    },
                    VoiceTransportMode::Connecting => "Connecting...".into(),
                };
                egui::Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 12))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.label(RichText::new(transport_badge).size(11.0).color(theme.text2));
                    });

                egui::Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(52, 211, 132, 24))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            draw_status_dot(ui, 3.0, theme.green);
                            ui.label(
                                RichText::new("Per-friend clip tracks")
                                    .size(11.0)
                                    .color(theme.green),
                            );
                        });
                    });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if ui.add(danger_button(&theme, "Disconnect")).clicked() {
                        leave = true;
                    }
                    let spk_icon = if status.deafened {
                        Icon::SpeakerOff
                    } else {
                        Icon::Speaker
                    };
                    if icon_label_button(
                        ui,
                        &theme,
                        spk_icon,
                        if status.deafened { "Undeafen" } else { "Deafen" },
                        false,
                    )
                    .clicked()
                    {
                        toggle_deafen = true;
                    }
                    let mic_icon = if status.muted { Icon::MicOff } else { Icon::Mic };
                    if icon_label_button(
                        ui,
                        &theme,
                        mic_icon,
                        if status.muted { "Unmute" } else { "Mute" },
                        false,
                    )
                    .clicked()
                    {
                        toggle_mute = true;
                    }
                    let mut rnnoise = app.cfg.voice_noise_suppression;
                    if ui.checkbox(&mut rnnoise, "RNNoise").changed() {
                        app.cfg.voice_noise_suppression = rnnoise;
                        app.settings_draft.voice_noise_suppression = rnnoise;
                        app.voice.set_noise_suppression(rnnoise);
                        let _ = app.cfg.save();
                    }
                });
            });

            ui.add_space(10.0);

            // Clean participant chips
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                if let Some(ref me) = app.me {
                    egui::Frame::NONE
                        .fill(theme.surface)
                        .stroke(Stroke::new(
                            if status.local_speaking { 1.5_f32 } else { 1.0_f32 },
                            if status.local_speaking {
                                theme.green
                            } else {
                                theme.border
                            },
                        ))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_width(172.0);
                            ui.horizontal(|ui| {
                                paint_avatar(
                                    ui,
                                    &me.display_name,
                                    &me.avatar_color,
                                    13.0,
                                    status.local_speaking,
                                );
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.label(semibold(
                                        format!("{} (You)", me.display_name),
                                        12.5,
                                        theme.text,
                                    ));
                                    let st = if status.deafened {
                                        "Deafened"
                                    } else if status.muted {
                                        "Muted"
                                    } else if status.local_speaking {
                                        "Speaking"
                                    } else {
                                        "Ready"
                                    };
                                    ui.label(RichText::new(st).size(11.0).color(theme.text3));
                                });
                            });
                            ui.add_space(5.0);
                            let (r, _) =
                                ui.allocate_exact_size(vec2(150.0, 3.5), Sense::hover());
                            ui.painter()
                                .rect_filled(r, CornerRadius::same(2), theme.surface3);
                            let mut f = r;
                            f.max.x = f.min.x + r.width() * status.local_rms.clamp(0.0, 1.0);
                            ui.painter()
                                .rect_filled(f, CornerRadius::same(2), theme.green);
                        });
                }

                for peer in &status.peers {
                    egui::Frame::NONE
                        .fill(theme.surface)
                        .stroke(Stroke::new(
                            if peer.speaking { 1.5_f32 } else { 1.0_f32 },
                            if peer.speaking {
                                theme.green
                            } else {
                                theme.border
                            },
                        ))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_width(214.0);
                            ui.horizontal(|ui| {
                                paint_avatar(
                                    ui,
                                    &peer.display_name,
                                    &peer.avatar_color,
                                    13.0,
                                    peer.speaking,
                                );
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.label(semibold(&peer.display_name, 12.5, theme.text));
                                    let st = if peer.local_muted {
                                        "Muted locally"
                                    } else if peer.remote_deafened {
                                        "Deafened"
                                    } else if peer.remote_muted {
                                        "Muted"
                                    } else if peer.speaking {
                                        "Speaking"
                                    } else {
                                        "Connected"
                                    };
                                    ui.label(RichText::new(st).size(11.0).color(theme.text3));
                                });
                            });
                            ui.add_space(5.0);
                            ui.horizontal(|ui| {
                                let icon = if peer.local_muted {
                                    Icon::SpeakerOff
                                } else {
                                    Icon::Speaker
                                };
                                if icon_button(
                                    ui,
                                    &theme,
                                    icon,
                                    if peer.local_muted {
                                        "Unmute user"
                                    } else {
                                        "Mute user"
                                    },
                                )
                                .clicked()
                                {
                                    peer_mute_updates
                                        .push((peer.user_id.clone(), !peer.local_muted));
                                }
                                ui.spacing_mut().slider_width = 112.0;
                                let mut pct = (peer.volume * 100.0).round();
                                if ui
                                    .add(
                                        egui::Slider::new(&mut pct, 0.0..=200.0)
                                            .suffix("%")
                                            .step_by(5.0),
                                    )
                                    .changed()
                                {
                                    peer_vol_updates
                                        .push((peer.user_id.clone(), (pct / 100.0).clamp(0.0, 2.0)));
                                }
                            });
                        });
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
    for (uid, vol) in peer_vol_updates {
        app.voice.set_peer_volume(&uid, vol);
    }
    for (uid, muted) in peer_mute_updates {
        app.voice.set_peer_muted(&uid, muted);
    }
}

/// Renders the active text channel or Direct Message stream + bottom composer inside the unified Squads stage.
pub fn draw_chat_panel(
    app: &mut LiteClipApp,
    ctx: &egui::Context,
    ui: &mut Ui,
    detail: Option<&SquadDetail>,
    voice_status: &liteclip_net::VoiceStatusSnapshot,
) {
    let theme = app.theme;

    let Some(cid) = app.active_channel_id.clone() else {
        card_frame(&theme).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                ui.add_space(48.0);
                ui.label(semibold("Select a channel or conversation", 15.0, theme.text));
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Pick a text channel, DM, or voice room from the sidebar on the left.")
                        .size(12.5)
                        .color(theme.text3),
                );
                ui.add_space(48.0);
            });
        });
        return;
    };

    let (header_icon, header_title, peer_sub) = if app.active_channel_is_dm {
        app.dms
            .iter()
            .find(|d| d.channel_id == cid)
            .map(|d| {
                (
                    Icon::Message,
                    d.peer.display_name.clone(),
                    Some(format!(
                        "@{} · {}",
                        d.peer.username,
                        if d.peer.online { "Online" } else { "Offline" }
                    )),
                )
            })
            .unwrap_or_else(|| (Icon::Message, "Direct Message".into(), None))
    } else {
        detail
            .and_then(|d| d.channels.iter().find(|c| c.id == cid))
            .map(|c| (Icon::Hash, c.name.clone(), None))
            .unwrap_or_else(|| (Icon::Hash, "channel".into(), None))
    };

    // Header row
    let mut dm_call_toggle: Option<(String, String, bool)> = None;
    ui.horizontal(|ui| {
        draw_icon(ui, header_icon, 16.0, theme.text2);
        ui.label(semibold(&header_title, 18.0, theme.text));
        if let Some(ref sub) = peer_sub {
            ui.label(RichText::new(sub).size(12.0).color(theme.text3));
        }
        if let Some(typers) = app.typing_users.get(&cid)
            && !typers.is_empty()
        {
            let names: Vec<&str> = typers.iter().map(|(n, _)| n.as_str()).collect();
            ui.label(
                RichText::new(format!("{} typing...", names.join(", ")))
                    .size(11.5)
                    .italics()
                    .color(theme.text3),
            );
        }

        if app.active_channel_is_dm {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let in_this_dm_call = voice_status.connected
                    && voice_status.channel_id.as_deref() == Some(cid.as_str());
                let peer_in_call = app
                    .voice_rooms
                    .get(&cid)
                    .is_some_and(|r| !r.participants.is_empty());
                if in_this_dm_call {
                    if ui.add(danger_button(&theme, "Leave Call")).clicked() {
                        dm_call_toggle = Some((cid.clone(), header_title.clone(), false));
                    }
                } else {
                    let lbl = if peer_in_call { "Join Call" } else { "Start Call" };
                    if icon_label_button(ui, &theme, Icon::Phone, lbl, true).clicked() {
                        dm_call_toggle =
                            Some((cid.clone(), format!("Call · {header_title}"), true));
                    }
                }
            });
        }
    });

    if let Some((call_cid, call_name, join)) = dm_call_toggle {
        if join {
            app.join_voice_channel(call_cid, call_name);
        } else {
            app.leave_voice();
        }
    }

    ui.add_space(8.0);
    let (sep, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter()
        .rect_filled(sep, CornerRadius::ZERO, theme.border);
    ui.add_space(10.0);

    // Messages stream
    let msgs = app
        .messages_by_channel
        .get(&cid)
        .cloned()
        .unwrap_or_default();
    let mut open_embed_clip: Option<SquadClip> = None;

    let composer_h = 46.0;
    let scroll_h = (ui.available_height() - composer_h - 10.0).max(120.0);
    egui::ScrollArea::vertical()
        .max_height(scroll_h)
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if msgs.is_empty() {
                ui.add_space(36.0);
                ui.vertical_centered(|ui| {
                    ui.label(semibold("Start the conversation", 14.5, theme.text2));
                    ui.add_space(3.0);
                    ui.label(
                        RichText::new("Send a message, attach a screenshot, or share a Squad clip.")
                            .size(12.5)
                            .color(theme.text3),
                    );
                });
            }
            for m in &msgs {
                ui.horizontal_top(|ui| {
                    paint_avatar(ui, &m.author_name, &m.author_color, 14.0, false);
                    ui.add_space(2.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.horizontal(|ui| {
                            ui.label(semibold(
                                &m.author_name,
                                13.0,
                                crate::theme::parse_hex_color(&m.author_color),
                            ));
                            ui.label(
                                RichText::new(format_relative_time(m.created_at))
                                    .size(11.0)
                                    .color(theme.text3),
                            );
                        });
                        if !m.content.is_empty() {
                            ui.label(RichText::new(&m.content).size(13.5).color(theme.text));
                        }
                        // Embedded playable Squad clip card
                        if let Some(ref clip) = m.clip {
                            ui.add_space(2.0);
                            egui::Frame::NONE
                                .fill(theme.surface)
                                .stroke(Stroke::new(1.0_f32, theme.border))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(Margin::same(10))
                                .show(ui, |ui| {
                                    ui.set_max_width(370.0);
                                    ui.horizontal(|ui| {
                                        let (tr, tresp) = ui.allocate_exact_size(
                                            Vec2::new(118.0, 66.0),
                                            Sense::click(),
                                        );
                                        ui.painter().rect_filled(
                                            tr,
                                            CornerRadius::same(7),
                                            theme.bg_side,
                                        );
                                        if ui.is_rect_visible(tr)
                                            && let Some(ref tu) = clip.thumb_url
                                        {
                                            let url = app.client.absolute_url(tu);
                                            if let Some(tex) = app.tex_cache.get_or_load_remote(
                                                &url,
                                                app.client.token(),
                                                &app.tx,
                                                app.rt.handle(),
                                                ctx,
                                            ) {
                                                ui.painter().image(
                                                    tex.id(),
                                                    tr,
                                                    egui::Rect::from_min_max(
                                                        pos2(0.0, 0.0),
                                                        pos2(1.0, 1.0),
                                                    ),
                                                    Color32::WHITE,
                                                );
                                            }
                                        }
                                        ui.painter().circle_filled(
                                            tr.center(),
                                            14.0,
                                            Color32::from_rgba_unmultiplied(12, 13, 17, 195),
                                        );
                                        paint_icon(
                                            ui.painter(),
                                            Icon::Play,
                                            egui::Rect::from_center_size(
                                                tr.center() + vec2(1.0, 0.0),
                                                vec2(13.0, 13.0),
                                            ),
                                            Color32::WHITE,
                                        );
                                        if tresp.clicked() {
                                            open_embed_clip = Some(clip.clone());
                                        }
                                        ui.add_space(4.0);
                                        ui.vertical(|ui| {
                                            ui.label(semibold(&clip.title, 13.0, theme.text));
                                            if let Some(ref g) = clip.game {
                                                ui.label(
                                                    RichText::new(g)
                                                        .size(11.0)
                                                        .color(theme.text3),
                                                );
                                            }
                                            ui.add_space(4.0);
                                            if ui
                                                .add(subtle_button(&theme, "Watch Clip"))
                                                .clicked()
                                            {
                                                open_embed_clip = Some(clip.clone());
                                            }
                                        });
                                    });
                                });
                        }
                        // File/image attachment
                        if let Some(ref att) = m.attachment {
                            let full_url = app.client.absolute_url(&att.url);
                            if att.content_type.starts_with("image/") {
                                if let Some(tex) = app.tex_cache.get_or_load_remote(
                                    &full_url,
                                    app.client.token(),
                                    &app.tx,
                                    app.rt.handle(),
                                    ctx,
                                ) {
                                    let sz = tex.size_vec2();
                                    let scale = (280.0 / sz.x.max(1.0))
                                        .min(180.0 / sz.y.max(1.0))
                                        .min(1.0);
                                    ui.image((tex.id(), sz * scale));
                                }
                            }
                            if icon_label_button(
                                ui,
                                &theme,
                                Icon::Paperclip,
                                &format!(
                                    "{} ({})",
                                    att.filename,
                                    format_bytes(att.size_bytes.max(0) as u64)
                                ),
                                false,
                            )
                            .clicked()
                            {
                                let _ = open::that(&full_url);
                            }
                        }
                    });
                });
                ui.add_space(10.0);
            }
        });

    if let Some(clip) = open_embed_clip {
        app.open_squad_clip(clip);
    }

    ui.add_space(8.0);
    // Clean composer bar
    let mut send_now = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if icon_button(ui, &theme, Icon::Paperclip, "Attach image or file").clicked()
            && let Some(path) = rfd::FileDialog::new().pick_file()
        {
            let client = app.client.clone();
            let tx = app.tx.clone();
            let chan = cid.clone();
            app.rt.spawn(async move {
                match client.upload_attachment(&chan, &path).await {
                    Ok(att) => {
                        let res = client
                            .send_message(
                                &chan,
                                liteclip_protocol::SendMessageRequest {
                                    content: String::new(),
                                    clip_id: None,
                                    attachment_id: Some(att.id),
                                },
                            )
                            .await
                            .map_err(|e| e.to_string());
                        let _ = tx.send(AppEvent::MessageSent(res));
                    }
                    Err(e) => {
                        let _ = tx.send(AppEvent::Toast(e.to_string(), ToastKind::Error));
                    }
                }
            });
        }

        if icon_button(ui, &theme, Icon::Clips, "Share a Squad clip").clicked() {
            app.clip_picker_open = !app.clip_picker_open;
        }

        let placeholder = format!(
            "Message {}{}...",
            if app.active_channel_is_dm { "@" } else { "#" },
            header_title
        );
        let text_w = (ui.available_width() - 78.0).max(120.0);
        let resp = styled_input(ui, &theme, &mut app.chat_draft, &placeholder, false, text_w);
        if resp.changed()
            && !app.chat_draft.is_empty()
            && let Some(ref ws) = app.ws_handle
        {
            let _ = ws.send_event(ClientEvent::Typing {
                channel_id: cid.clone(),
            });
        }
        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            send_now = true;
        }
        if ui.add(primary_button(&theme, "Send")).clicked() {
            send_now = true;
        }
    });

    if send_now && !app.chat_draft.trim().is_empty() {
        let text = std::mem::take(&mut app.chat_draft);
        app.send_chat_message(cid, text, None, None);
    }
}

/// Modal sheets for creating a Channel, starting a DM, or sharing a Squad clip in chat.
pub fn draw_chat_sheets(app: &mut LiteClipApp, ctx: &egui::Context) {
    let theme = app.theme;

    if app.create_channel_open {
        let mut open = true;
        let mut submit = false;
        draw_sheet(
            ctx,
            &theme,
            "create_channel",
            "Create Channel",
            380.0,
            &mut open,
            |ui, close| {
                segmented_control(
                    ui,
                    &theme,
                    &mut app.new_channel_kind,
                    &[
                        (ChannelKind::Text, "Text Channel"),
                        (ChannelKind::Voice, "Voice Room"),
                    ],
                );
                ui.add_space(12.0);
                ui.label(RichText::new("Channel Name").size(12.0).color(theme.text2));
                ui.add_space(4.0);
                let r = styled_input(
                    ui,
                    &theme,
                    &mut app.new_channel_name,
                    "e.g. ranked-comms",
                    false,
                    f32::INFINITY,
                );
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
                ui.add_space(18.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(primary_button(&theme, "Create")).clicked() {
                        submit = true;
                    }
                    if ui.add(subtle_button(&theme, "Cancel")).clicked() {
                        *close = true;
                    }
                });
            },
        );
        app.create_channel_open = open;
        if submit {
            app.create_channel();
        }
    }

    if app.new_dm_open {
        let mut open = true;
        let mut submit = false;
        draw_sheet(
            ctx,
            &theme,
            "new_dm",
            "New Direct Message",
            370.0,
            &mut open,
            |ui, close| {
                ui.label(
                    RichText::new("Friend's Username")
                        .size(12.0)
                        .color(theme.text2),
                );
                ui.add_space(4.0);
                let r = styled_input(
                    ui,
                    &theme,
                    &mut app.new_dm_username,
                    "Enter username...",
                    false,
                    f32::INFINITY,
                );
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
                ui.add_space(18.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(primary_button(&theme, "Open Chat")).clicked() {
                        submit = true;
                    }
                    if ui.add(subtle_button(&theme, "Cancel")).clicked() {
                        *close = true;
                    }
                });
            },
        );
        app.new_dm_open = open;
        if submit {
            app.create_dm();
        }
    }

    if app.clip_picker_open {
        let mut open = true;
        let mut chosen_clip: Option<String> = None;
        let clips: Vec<SquadClip> = app
            .active_squad_id
            .as_ref()
            .and_then(|sid| app.squad_clips.get(sid))
            .cloned()
            .unwrap_or_default();
        draw_sheet(
            ctx,
            &theme,
            "share_squad_clip",
            "Share a Squad Clip",
            400.0,
            &mut open,
            |ui, close| {
                if clips.is_empty() {
                    ui.label(
                        RichText::new("No clips posted in this Squad yet.")
                            .size(13.0)
                            .color(theme.text3),
                    );
                } else {
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .show(ui, |ui| {
                            for c in &clips {
                                if icon_label_button(
                                    ui,
                                    &theme,
                                    Icon::Clips,
                                    &format!("{} · by {}", c.title, c.uploader_name),
                                    false,
                                )
                                .clicked()
                                {
                                    chosen_clip = Some(c.id.clone());
                                }
                                ui.add_space(4.0);
                            }
                        });
                }
                ui.add_space(14.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(subtle_button(&theme, "Cancel")).clicked() {
                        *close = true;
                    }
                });
            },
        );
        app.clip_picker_open = open;
        if let Some(clip_id) = chosen_clip {
            app.clip_picker_open = false;
            if let Some(cid) = app.active_channel_id.clone() {
                app.send_chat_message(cid, String::new(), Some(clip_id), None);
            }
        }
    }
}
