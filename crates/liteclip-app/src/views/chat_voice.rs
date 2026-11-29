use egui::{Color32, CornerRadius, Margin, RichText, Sense, Stroke, Ui, Vec2};
use liteclip_net::VoiceTransportMode;
use liteclip_protocol::{ChannelKind, ClientEvent, SquadClip};

use crate::state::{AppEvent, LiteClipApp, ToastKind};
use crate::theme::{
    card_frame, danger_button, format_bytes, format_relative_time, paint_avatar, primary_button,
    subtle_button,
};

pub fn draw_chat_voice_view(app: &mut LiteClipApp, ctx: &egui::Context, ui: &mut Ui) {
    let theme = app.theme;

    if app.me.is_none() {
        crate::views::squads::draw_auth_gate(app, ui);
        return;
    }

    let voice_status = app.voice.status();
    if voice_status.connected {
        // Keep speaking indicators & RMS meters fluid while in a voice call
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }

    let detail = app.active_squad_detail().cloned();

    // Custom 2-pane split: Left channel/voice/DM rail (230px) + Right Voice Stage & Chat Stream
    egui::SidePanel::left("chat_channels_rail")
        .exact_width(230.0)
        .resizable(false)
        .frame(
            egui::Frame::NONE
                .fill(theme.surface)
                .stroke(Stroke::new(1.0_f32, theme.border))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(10)),
        )
        .show_inside(ui, |ui| {
            // Squad selector dropdown
            if !app.squads.is_empty() {
                let current_name = detail
                    .as_ref()
                    .map(|d| d.squad.name.clone())
                    .unwrap_or_else(|| "Select Squad".into());
                let mut picked_squad: Option<String> = None;
                egui::ComboBox::from_id_salt("chat_squad_select")
                    .selected_text(RichText::new(current_name).strong())
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        for sq in &app.squads {
                            let sel = app.active_squad_id.as_deref() == Some(sq.id.as_str());
                            if ui.selectable_label(sel, &sq.name).clicked() {
                                picked_squad = Some(sq.id.clone());
                            }
                        }
                    });
                if let Some(sid) = picked_squad {
                    app.select_squad(sid);
                }
                ui.add_space(10.0);
            }

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if let Some(ref d) = detail {
                        // TEXT CHANNELS
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("TEXT CHANNELS")
                                    .size(10.5)
                                    .strong()
                                    .color(theme.text3),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .add(egui::Button::new(RichText::new("+").color(theme.text2)).frame(false))
                                    .clicked()
                                {
                                    app.new_channel_kind = ChannelKind::Text;
                                    app.create_channel_open = true;
                                }
                            });
                        });
                        ui.add_space(4.0);

                        let mut pick_channel: Option<(String, bool)> = None;
                        for ch in d.channels.iter().filter(|c| c.kind == ChannelKind::Text) {
                            let active = app.active_channel_id.as_deref() == Some(ch.id.as_str());
                            let btn = egui::Button::new(
                                RichText::new(format!("#  {}", ch.name))
                                    .size(13.0)
                                    .color(if active { theme.text } else { theme.text2 }),
                            )
                            .fill(if active {
                                theme.accent_soft
                            } else {
                                Color32::TRANSPARENT
                            })
                            .min_size(Vec2::new(ui.available_width(), 28.0))
                            .corner_radius(CornerRadius::same(6));
                            if ui.add(btn).clicked() {
                                pick_channel = Some((ch.id.clone(), false));
                            }
                        }

                        ui.add_space(12.0);

                        // VOICE ROOMS
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("VOICE ROOMS")
                                    .size(10.5)
                                    .strong()
                                    .color(theme.text3),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .add(egui::Button::new(RichText::new("+").color(theme.text2)).frame(false))
                                    .clicked()
                                {
                                    app.new_channel_kind = ChannelKind::Voice;
                                    app.create_channel_open = true;
                                }
                            });
                        });
                        ui.add_space(4.0);

                        let mut join_voice: Option<(String, String)> = None;
                        let mut leave_voice = false;
                        for ch in d.channels.iter().filter(|c| c.kind == ChannelKind::Voice) {
                            let in_this = voice_status.connected
                                && voice_status.channel_id.as_deref() == Some(ch.id.as_str());
                            let btn = egui::Button::new(
                                RichText::new(format!(
                                    "🔊  {}{}",
                                    ch.name,
                                    if in_this { "  (Joined)" } else { "" }
                                ))
                                .size(13.0)
                                .color(if in_this { theme.green } else { theme.text2 }),
                            )
                            .fill(if in_this {
                                Color32::from_rgba_unmultiplied(70, 214, 143, 28)
                            } else {
                                Color32::TRANSPARENT
                            })
                            .min_size(Vec2::new(ui.available_width(), 28.0))
                            .corner_radius(CornerRadius::same(6));
                            if ui.add(btn).clicked() {
                                if in_this {
                                    leave_voice = true;
                                } else {
                                    join_voice = Some((ch.id.clone(), ch.name.clone()));
                                }
                            }

                            // Show connected participants under this voice room
                            if let Some(room) = app.voice_rooms.get(&ch.id) {
                                for p in &room.participants {
                                    ui.horizontal(|ui| {
                                        ui.add_space(16.0);
                                        let is_speaking = p.speaking
                                            || voice_status.peers.iter().any(|vp| {
                                                vp.user_id == p.user_id && vp.speaking
                                            });
                                        paint_avatar(
                                            ui,
                                            &p.display_name,
                                            &p.avatar_color,
                                            8.5,
                                            is_speaking,
                                        );
                                        let mut lbl = p.display_name.clone();
                                        if p.deafened {
                                            lbl.push_str(" 🔇");
                                        } else if p.muted {
                                            lbl.push_str(" 🎙×");
                                        }
                                        ui.label(
                                            RichText::new(lbl).size(12.0).color(if is_speaking {
                                                theme.green
                                            } else {
                                                theme.text2
                                            }),
                                        );
                                    });
                                }
                            }
                        }

                        if let Some((cid, cname)) = join_voice {
                            app.join_voice_channel(cid, cname);
                        }
                        if leave_voice {
                            app.leave_voice();
                        }

                        ui.add_space(12.0);
                        ui.separator();
                        ui.add_space(6.0);

                        // DIRECT MESSAGES
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("DIRECT MESSAGES")
                                    .size(10.5)
                                    .strong()
                                    .color(theme.text3),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .add(egui::Button::new(RichText::new("+").color(theme.text2)).frame(false))
                                    .clicked()
                                {
                                    app.new_dm_open = true;
                                }
                            });
                        });
                        ui.add_space(4.0);

                        for dm in &app.dms {
                            let active =
                                app.active_channel_id.as_deref() == Some(dm.channel_id.as_str());
                            let resp = egui::Frame::NONE
                                .fill(if active {
                                    theme.accent_soft
                                } else {
                                    Color32::TRANSPARENT
                                })
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(6, 5))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        paint_avatar(
                                            ui,
                                            &dm.peer.display_name,
                                            &dm.peer.avatar_color,
                                            10.0,
                                            dm.peer.online,
                                        );
                                        ui.label(
                                            RichText::new(&dm.peer.display_name)
                                                .size(12.5)
                                                .color(if active { theme.text } else { theme.text2 }),
                                        );
                                    });
                                })
                                .response
                                .interact(Sense::click());
                            if resp.clicked() {
                                pick_channel = Some((dm.channel_id.clone(), true));
                            }
                        }

                        if let Some((cid, is_dm)) = pick_channel {
                            app.select_channel(cid, is_dm);
                        }

                        // ONLINE MEMBERS LIST
                        ui.add_space(12.0);
                        ui.separator();
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!("MEMBERS ({})", d.members.len()))
                                .size(10.5)
                                .strong()
                                .color(theme.text3),
                        );
                        ui.add_space(4.0);
                        for m in &d.members {
                            ui.horizontal(|ui| {
                                paint_avatar(
                                    ui,
                                    &m.user.display_name,
                                    &m.user.avatar_color,
                                    9.0,
                                    m.user.online,
                                );
                                ui.label(
                                    RichText::new(&m.user.display_name).size(12.0).color(
                                        if m.user.online {
                                            theme.text
                                        } else {
                                            theme.text3
                                        },
                                    ),
                                );
                            });
                        }
                    } else {
                        ui.label(
                            RichText::new("Join or create a Squad in the Squads tab to unlock channels and voice rooms.")
                                .size(12.5)
                                .color(theme.text3),
                        );
                    }
                });
        });

    // Right pane: Voice Stage (when connected) + Chat stream + Composer
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.inner_margin(Margin {
            left: 12,
            right: 0,
            top: 0,
            bottom: 0,
        }))
        .show_inside(ui, |ui| {
            // Live Voice Stage Card when in a voice call!
            if voice_status.connected {
                draw_voice_stage_card(app, ui, &voice_status);
                ui.add_space(10.0);
            }

            // Active text channel / DM
            let Some(cid) = app.active_channel_id.clone() else {
                card_frame(&theme).show(ui, |ui| {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            RichText::new("Pick a text channel, DM, or join a Voice Room on the left.")
                                .size(14.0)
                                .color(theme.text3),
                        );
                    });
                });
                return;
            };

            let header_title = if app.active_channel_is_dm {
                app.dms
                    .iter()
                    .find(|d| d.channel_id == cid)
                    .map(|d| format!("@ {}", d.peer.display_name))
                    .unwrap_or_else(|| "Direct Message".into())
            } else {
                detail
                    .as_ref()
                    .and_then(|d| d.channels.iter().find(|c| c.id == cid))
                    .map(|c| format!("# {}", c.name))
                    .unwrap_or_else(|| "# channel".into())
            };

            // Chat header (includes instant 1-on-1 Call button for DMs!)
            let mut dm_call_toggle: Option<(String, String, bool)> = None;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(&header_title)
                        .size(17.0)
                        .strong()
                        .color(theme.text),
                );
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
                            let lbl = if peer_in_call {
                                "📞 Join Call"
                            } else {
                                "📞 Start Call"
                            };
                            if ui.add(primary_button(&theme, lbl)).clicked() {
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
            ui.separator();

            // Composer at bottom + Scrollable messages in middle
            let msgs = app
                .messages_by_channel
                .get(&cid)
                .cloned()
                .unwrap_or_default();
            let mut open_embed_clip: Option<SquadClip> = None;

            let composer_h = 52.0;
            let scroll_h = (ui.available_height() - composer_h - 10.0).max(120.0);
            egui::ScrollArea::vertical()
                .max_height(scroll_h)
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if msgs.is_empty() {
                        ui.add_space(20.0);
                        ui.label(
                            RichText::new("No messages yet. Say hi or share a clip!")
                                .color(theme.text3),
                        );
                    }
                    for m in &msgs {
                        ui.horizontal_top(|ui| {
                            paint_avatar(ui, &m.author_name, &m.author_color, 14.0, false);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 3.0;
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(&m.author_name)
                                            .size(13.0)
                                            .strong()
                                            .color(crate::theme::parse_hex_color(&m.author_color)),
                                    );
                                    ui.label(
                                        RichText::new(format_relative_time(m.created_at))
                                            .size(10.5)
                                            .color(theme.text3),
                                    );
                                });
                                if !m.content.is_empty() {
                                    ui.label(
                                        RichText::new(&m.content).size(13.5).color(theme.text),
                                    );
                                }
                                // Embedded playable Squad clip card
                                if let Some(ref clip) = m.clip {
                                    egui::Frame::NONE
                                        .fill(theme.surface2)
                                        .stroke(Stroke::new(1.0_f32, theme.border2))
                                        .corner_radius(CornerRadius::same(8))
                                        .inner_margin(Margin::same(8))
                                        .show(ui, |ui| {
                                            ui.set_max_width(360.0);
                                            ui.horizontal(|ui| {
                                                let (tr, tresp) = ui.allocate_exact_size(
                                                    Vec2::new(112.0, 63.0),
                                                    Sense::click(),
                                                );
                                                ui.painter().rect_filled(
                                                    tr,
                                                    CornerRadius::same(6),
                                                    theme.bg_side,
                                                );
                                                if let Some(ref tu) = clip.thumb_url {
                                                    let url = app.client.absolute_url(tu);
                                                    if let Some(tex) =
                                                        app.tex_cache.get_or_load_remote(
                                                            &url,
                                                            app.client.token(),
                                                            &app.tx,
                                                            app.rt.handle(),
                                                            ctx,
                                                        )
                                                    {
                                                        ui.painter().image(
                                                            tex.id(),
                                                            tr,
                                                            egui::Rect::from_min_max(
                                                                egui::pos2(0.0, 0.0),
                                                                egui::pos2(1.0, 1.0),
                                                            ),
                                                            Color32::WHITE,
                                                        );
                                                    }
                                                }
                                                ui.painter().text(
                                                    tr.center(),
                                                    egui::Align2::CENTER_CENTER,
                                                    "▶",
                                                    egui::FontId::proportional(20.0),
                                                    Color32::WHITE,
                                                );
                                                if tresp.clicked() {
                                                    open_embed_clip = Some(clip.clone());
                                                }
                                                ui.vertical(|ui| {
                                                    ui.label(
                                                        RichText::new(&clip.title)
                                                            .size(13.0)
                                                            .strong(),
                                                    );
                                                    if let Some(ref g) = clip.game {
                                                        ui.label(
                                                            RichText::new(g)
                                                                .size(11.0)
                                                                .color(theme.text3),
                                                        );
                                                    }
                                                    if ui
                                                        .add(primary_button(&theme, "Watch Clip"))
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
                                    if ui
                                        .add(subtle_button(
                                            &theme,
                                            &format!(
                                                "📎 {} ({})",
                                                att.filename,
                                                format_bytes(att.size_bytes.max(0) as u64)
                                            ),
                                        ))
                                        .clicked()
                                    {
                                        let _ = open::that(&full_url);
                                    }
                                }
                            });
                        });
                        ui.add_space(8.0);
                    }
                });

            if let Some(clip) = open_embed_clip {
                app.open_squad_clip(clip);
            }

            ui.add_space(6.0);
            // Message composer bar
            let mut send_now = false;
            ui.horizontal(|ui| {
                if ui
                    .add(subtle_button(&theme, "📎"))
                    .on_hover_text("Attach image or file")
                    .clicked()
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

                if ui
                    .add(subtle_button(&theme, "🎬"))
                    .on_hover_text("Embed a Squad Clip")
                    .clicked()
                {
                    app.clip_picker_open = !app.clip_picker_open;
                }

                let text_w = (ui.available_width() - 80.0).max(120.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut app.chat_draft)
                        .hint_text("Message...")
                        .desired_width(text_w),
                );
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
        });

    // Modals for creating channel, DM, or embedding a clip
    draw_chat_modals(app, ctx);
    crate::views::squads::draw_squad_clip_viewer_modal(app, ctx);
}

fn draw_voice_stage_card(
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
        .fill(Color32::from_rgb(16, 22, 20))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(70, 214, 143, 85)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let room = app
                    .active_voice_channel_name
                    .as_deref()
                    .unwrap_or("Voice Room");
                ui.label(
                    RichText::new(format!("🔊 {room}"))
                        .size(15.0)
                        .strong()
                        .color(theme.green),
                );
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
                    .fill(theme.surface2)
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(7, 2))
                    .show(ui, |ui| {
                        ui.label(RichText::new(transport_badge).size(11.0).color(theme.text2));
                    });

                egui::Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(70, 214, 143, 25))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(7, 2))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("● Per-person clip voice tracks active")
                                .size(11.0)
                                .color(theme.green),
                        );
                    });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(danger_button(&theme, "Disconnect")).clicked() {
                        leave = true;
                    }
                    let deaf_lbl = if status.deafened { "Undeafen" } else { "Deafen" };
                    if ui.add(subtle_button(&theme, deaf_lbl)).clicked() {
                        toggle_deafen = true;
                    }
                    let mute_lbl = if status.muted { "Unmute Mic" } else { "Mute Mic" };
                    if ui.add(subtle_button(&theme, mute_lbl)).clicked() {
                        toggle_mute = true;
                    }
                    let mut rnnoise = app.cfg.voice_noise_suppression;
                    if ui.checkbox(&mut rnnoise, "RNNoise AI").changed() {
                        app.cfg.voice_noise_suppression = rnnoise;
                        app.settings_draft.voice_noise_suppression = rnnoise;
                        app.voice.set_noise_suppression(rnnoise);
                        let _ = app.cfg.save();
                    }
                });
            });

            ui.add_space(8.0);

            // Participant cards (Me + all remote peers with individual volume & mute controls!)
            ui.horizontal_wrapped(|ui| {
                // Local user card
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
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_width(175.0);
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
                                    ui.label(
                                        RichText::new(format!("{} (You)", me.display_name))
                                            .size(12.5)
                                            .strong(),
                                    );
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
                            // Local mic level bar
                            let (r, _) =
                                ui.allocate_exact_size(Vec2::new(155.0, 4.0), Sense::hover());
                            ui.painter()
                                .rect_filled(r, CornerRadius::same(2), theme.surface3);
                            let mut f = r;
                            f.max.x = f.min.x + r.width() * status.local_rms.clamp(0.0, 1.0);
                            ui.painter()
                                .rect_filled(f, CornerRadius::same(2), theme.green);
                        });
                }

                // Remote peers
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
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_width(210.0);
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
                                    ui.label(
                                        RichText::new(&peer.display_name).size(12.5).strong(),
                                    );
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
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                let ml = if peer.local_muted { "🔇" } else { "🔊" };
                                if ui.add(subtle_button(&theme, ml)).clicked() {
                                    peer_mute_updates
                                        .push((peer.user_id.clone(), !peer.local_muted));
                                }
                                ui.spacing_mut().slider_width = 115.0;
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

fn draw_chat_modals(app: &mut LiteClipApp, ctx: &egui::Context) {
    let theme = app.theme;

    if app.create_channel_open {
        let mut open = true;
        let mut submit = false;
        egui::Window::new("Create Channel")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size([360.0, 170.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut app.new_channel_kind, ChannelKind::Text, "# Text");
                    ui.selectable_value(&mut app.new_channel_kind, ChannelKind::Voice, "🔊 Voice");
                });
                ui.add_space(6.0);
                ui.label("Channel Name");
                let r = ui.add(
                    egui::TextEdit::singleline(&mut app.new_channel_name)
                        .hint_text("ranked-comms")
                        .desired_width(f32::INFINITY),
                );
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
                ui.add_space(10.0);
                if ui.add(primary_button(&theme, "Create")).clicked() {
                    submit = true;
                }
            });
        app.create_channel_open = open;
        if submit {
            app.create_channel();
        }
    }

    if app.new_dm_open {
        let mut open = true;
        let mut submit = false;
        egui::Window::new("Start Direct Message")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size([350.0, 140.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("Friend's Username");
                let r = ui.add(
                    egui::TextEdit::singleline(&mut app.new_dm_username)
                        .hint_text("username")
                        .desired_width(f32::INFINITY),
                );
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
                ui.add_space(10.0);
                if ui.add(primary_button(&theme, "Open DM")).clicked() {
                    submit = true;
                }
            });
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
        egui::Window::new("Share a Squad Clip in Chat")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size([380.0, 300.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                if clips.is_empty() {
                    ui.label("No clips in this Squad yet.");
                } else {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for c in &clips {
                            if ui
                                .add(subtle_button(
                                    &theme,
                                    &format!("🎬 {}  (by {})", c.title, c.uploader_name),
                                ))
                                .clicked()
                            {
                                chosen_clip = Some(c.id.clone());
                            }
                        }
                    });
                }
            });
        app.clip_picker_open = open;
        if let Some(clip_id) = chosen_clip {
            app.clip_picker_open = false;
            if let Some(cid) = app.active_channel_id.clone() {
                app.send_chat_message(cid, String::new(), Some(clip_id), None);
            }
        }
    }
}
