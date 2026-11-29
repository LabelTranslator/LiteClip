use egui::{Color32, CornerRadius, Margin, RichText, Sense, Stroke, Ui, Vec2, pos2, vec2};
use liteclip_core::win32;
use liteclip_protocol::{ChannelKind, SquadClip, SquadDetail};

use crate::icons::{Icon, draw_icon, draw_status_dot, paint_icon};
use crate::state::{AppEvent, LiteClipApp, SquadSection, ToastKind};
use crate::theme::{
    card_frame, danger_button, draw_sheet, format_duration, format_duration_precise,
    format_relative_time, ghost_button, icon_button, icon_label_button, paint_avatar,
    paint_avatar_ex, primary_button, search_input, segmented_control, semibold, styled_input,
    subtle_button,
};

/// Wire-compatible emoji reaction keys paired with crisp readable pill labels (zero tofu boxes).
const QUICK_REACTIONS: &[(&str, &str)] = &[
    ("🔥", "Fire"),
    ("😂", "LOL"),
    ("💀", "Skull"),
    ("🎯", "Clean"),
];

fn reaction_label(key: &str) -> &str {
    QUICK_REACTIONS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, l)| *l)
        .unwrap_or(key)
}

/// Unified Squads, Albums, Chat & Voice workspace (single clean macOS split-view tab).
pub fn draw_squads_view(app: &mut LiteClipApp, ctx: &egui::Context, ui: &mut Ui) {
    let theme = app.theme;

    if app.me.is_none() {
        draw_auth_gate(app, ui);
        return;
    }

    let voice_status = app.voice.status();
    if voice_status.connected {
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }

    let detail = app.active_squad_detail().cloned();

    // If the user has no Squads and no DMs yet, present a clean Apple-style empty welcome stage
    if app.squads.is_empty() && app.dms.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(72.0);
            card_frame(&theme).show(ui, |ui| {
                ui.set_width(440.0);
                ui.vertical_centered(|ui| {
                    ui.add_space(10.0);
                    let (ir, _) = ui.allocate_exact_size(vec2(38.0, 38.0), Sense::hover());
                    paint_icon(ui.painter(), Icon::Squads, ir, theme.accent);
                    ui.add_space(12.0);
                    ui.label(semibold("Create or Join a Squad", 19.0, theme.text));
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "Bring your friends together in one place — organize clips into Albums, chat, and talk in low-latency Voice.",
                        )
                        .size(13.0)
                        .color(theme.text2),
                    );
                    ui.add_space(20.0);
                    ui.horizontal(|ui| {
                        ui.add_space(74.0);
                        if ui.add(primary_button(&theme, "+ New Squad")).clicked() {
                            app.create_squad_open = true;
                        }
                        if ui.add(subtle_button(&theme, "Join with Code")).clicked() {
                            app.join_squad_open = true;
                        }
                    });
                    ui.add_space(10.0);
                });
            });
        });
        draw_squad_modals(app, ctx);
        crate::views::chat_voice::draw_chat_sheets(app, ctx);
        return;
    }

    // ---- Left Navigation Rail (246px): Squad Switcher -> Clips & Albums -> Channels -> Voice -> DMs -> Members ----
    egui::SidePanel::left("unified_squad_rail")
        .exact_width(246.0)
        .resizable(false)
        .frame(
            egui::Frame::NONE
                .fill(theme.surface)
                .stroke(Stroke::new(1.0_f32, theme.border))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(12)),
        )
        .show_inside(ui, |ui| {
            draw_squad_left_rail(app, ui, detail.as_ref(), &voice_status);
        });

    // ---- Right Content Stage: Voice Stage Bar (when active) + Clips/Albums OR Chat Stream ----
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.inner_margin(Margin {
            left: 16,
            right: 0,
            top: 0,
            bottom: 0,
        }))
        .show_inside(ui, |ui| {
            if voice_status.connected {
                crate::views::chat_voice::draw_voice_stage_bar(app, ui, &voice_status);
                ui.add_space(12.0);
            }

            match app.squad_section {
                SquadSection::Clips => {
                    if let Some(ref d) = detail {
                        draw_squad_clips_stage(app, ctx, ui, d);
                    } else {
                        crate::views::chat_voice::draw_chat_panel(
                            app,
                            ctx,
                            ui,
                            None,
                            &voice_status,
                        );
                    }
                }
                SquadSection::Channel => {
                    crate::views::chat_voice::draw_chat_panel(
                        app,
                        ctx,
                        ui,
                        detail.as_ref(),
                        &voice_status,
                    );
                }
            }
        });

    draw_squad_modals(app, ctx);
    crate::views::chat_voice::draw_chat_sheets(app, ctx);
    draw_squad_clip_viewer_modal(app, ctx);
}

fn draw_squad_left_rail(
    app: &mut LiteClipApp,
    ui: &mut Ui,
    detail: Option<&SquadDetail>,
    voice_status: &liteclip_net::VoiceStatusSnapshot,
) {
    let theme = app.theme;

    // 1. Squad Picker Header + quick New / Join
    ui.horizontal(|ui| {
        if let Some(d) = detail {
            paint_avatar(ui, &d.squad.name, &d.squad.icon_color, 13.0, false);
        }
        let current_name = detail
            .map(|d| d.squad.name.clone())
            .unwrap_or_else(|| "Select Squad".into());
        let mut picked_squad: Option<String> = None;
        let combo_w = (ui.available_width() - 36.0).max(90.0);
        egui::ComboBox::from_id_salt("unified_squad_select")
            .selected_text(semibold(current_name, 13.5, theme.text))
            .width(combo_w)
            .show_ui(ui, |ui| {
                for sq in &app.squads {
                    let sel = app.active_squad_id.as_deref() == Some(sq.id.as_str());
                    if ui.selectable_label(sel, &sq.name).clicked() {
                        picked_squad = Some(sq.id.clone());
                    }
                }
                ui.separator();
                if ui.button("+ Create New Squad").clicked() {
                    app.create_squad_open = true;
                }
                if ui.button("Join with Invite Code...").clicked() {
                    app.join_squad_open = true;
                }
            });
        if let Some(sid) = picked_squad {
            app.select_squad(sid);
        }
        if icon_button(ui, &theme, Icon::Plus, "Create new Squad").clicked() {
            app.create_squad_open = true;
        }
    });

    ui.add_space(8.0);
    let (sep, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter()
        .rect_filled(sep, CornerRadius::ZERO, theme.border);
    ui.add_space(10.0);

    let mut pick_album: Option<Option<String>> = None;
    let mut delete_album_id: Option<String> = None;
    let mut pick_channel: Option<(String, bool)> = None;
    let mut join_voice: Option<(String, String)> = None;
    let mut leave_voice = false;

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;

            if let Some(d) = detail {
                // SECTION 1: CLIPS & ALBUMS
                rail_section_header(ui, &theme, "CLIPS & ALBUMS", Some("New Album"), || {
                    app.create_album_open = true;
                });

                let all_active =
                    app.squad_section == SquadSection::Clips && app.active_album_id.is_none();
                if rail_item(
                    ui,
                    &theme,
                    Icon::Clips,
                    "All Clips",
                    Some(&d.squad.clip_count.to_string()),
                    all_active,
                    false,
                )
                .clicked()
                {
                    pick_album = Some(None);
                }

                for alb in &d.albums {
                    let active = app.squad_section == SquadSection::Clips
                        && app.active_album_id.as_deref() == Some(alb.id.as_str());
                    let resp = rail_item(
                        ui,
                        &theme,
                        Icon::Folder,
                        &alb.name,
                        Some(&alb.clip_count.to_string()),
                        active,
                        false,
                    );
                    if resp.clicked() {
                        pick_album = Some(Some(alb.id.clone()));
                    }
                    resp.context_menu(|ui| {
                        if ui
                            .button(RichText::new("Delete Album").color(theme.red))
                            .clicked()
                        {
                            delete_album_id = Some(alb.id.clone());
                            ui.close_menu();
                        }
                    });
                }

                ui.add_space(12.0);

                // SECTION 2: TEXT CHANNELS
                rail_section_header(ui, &theme, "TEXT CHANNELS", Some("New Text Channel"), || {
                    app.new_channel_kind = ChannelKind::Text;
                    app.create_channel_open = true;
                });

                for ch in d.channels.iter().filter(|c| c.kind == ChannelKind::Text) {
                    let active = app.squad_section == SquadSection::Channel
                        && !app.active_channel_is_dm
                        && app.active_channel_id.as_deref() == Some(ch.id.as_str());
                    if rail_item(ui, &theme, Icon::Hash, &ch.name, None, active, false).clicked() {
                        pick_channel = Some((ch.id.clone(), false));
                    }
                }

                ui.add_space(12.0);

                // SECTION 3: VOICE ROOMS
                rail_section_header(ui, &theme, "VOICE ROOMS", Some("New Voice Room"), || {
                    app.new_channel_kind = ChannelKind::Voice;
                    app.create_channel_open = true;
                });

                for ch in d.channels.iter().filter(|c| c.kind == ChannelKind::Voice) {
                    let in_this = voice_status.connected
                        && voice_status.channel_id.as_deref() == Some(ch.id.as_str());
                    let count_str = app
                        .voice_rooms
                        .get(&ch.id)
                        .filter(|r| !r.participants.is_empty())
                        .map(|r| r.participants.len().to_string());
                    let badge = if in_this {
                        Some("Live")
                    } else {
                        count_str.as_deref()
                    };
                    if rail_item(ui, &theme, Icon::Speaker, &ch.name, badge, in_this, in_this)
                        .clicked()
                    {
                        if in_this {
                            leave_voice = true;
                        } else {
                            join_voice = Some((ch.id.clone(), ch.name.clone()));
                        }
                    }

                    // Live connected participants under voice room
                    if let Some(room) = app.voice_rooms.get(&ch.id) {
                        for p in &room.participants {
                            ui.horizontal(|ui| {
                                ui.add_space(22.0);
                                let is_speaking = p.speaking
                                    || voice_status
                                        .peers
                                        .iter()
                                        .any(|vp| vp.user_id == p.user_id && vp.speaking);
                                paint_avatar(
                                    ui,
                                    &p.display_name,
                                    &p.avatar_color,
                                    8.5,
                                    is_speaking,
                                );
                                ui.label(
                                    RichText::new(&p.display_name).size(12.0).color(
                                        if is_speaking { theme.green } else { theme.text2 },
                                    ),
                                );
                                if p.deafened {
                                    draw_icon(ui, Icon::SpeakerOff, 11.5, theme.text3);
                                } else if p.muted {
                                    draw_icon(ui, Icon::MicOff, 11.5, theme.text3);
                                }
                            });
                            ui.add_space(2.0);
                        }
                    }
                }

                ui.add_space(12.0);
            }

            // SECTION 4: DIRECT MESSAGES
            rail_section_header(ui, &theme, "DIRECT MESSAGES", Some("New Direct Message"), || {
                app.new_dm_open = true;
            });

            if app.dms.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("No DMs yet")
                            .size(11.5)
                            .color(theme.text3),
                    );
                });
            } else {
                for dm in &app.dms {
                    let active = app.squad_section == SquadSection::Channel
                        && app.active_channel_is_dm
                        && app.active_channel_id.as_deref() == Some(dm.channel_id.as_str());
                    let w = ui.available_width();
                    let (rect, resp) = ui.allocate_exact_size(vec2(w, 30.0), Sense::click());
                    if ui.is_rect_visible(rect) {
                        let fill = if active {
                            Color32::from_rgba_unmultiplied(255, 255, 255, 18)
                        } else if resp.hovered() {
                            Color32::from_rgba_unmultiplied(255, 255, 255, 9)
                        } else {
                            Color32::TRANSPARENT
                        };
                        if fill != Color32::TRANSPARENT {
                            ui.painter()
                                .rect_filled(rect, CornerRadius::same(7), fill);
                        }
                        let mut child = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(rect.shrink2(vec2(8.0, 2.0)))
                                .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        );
                        paint_avatar_ex(
                            &mut child,
                            &dm.peer.display_name,
                            &dm.peer.avatar_color,
                            9.5,
                            false,
                            Some(dm.peer.online),
                        );
                        child.label(
                            RichText::new(&dm.peer.display_name)
                                .size(12.5)
                                .color(if active { theme.text } else { theme.text2 }),
                        );
                    }
                    if resp.clicked() {
                        pick_channel = Some((dm.channel_id.clone(), true));
                    }
                }
            }

            // SECTION 5: MEMBERS (when a Squad is active)
            if let Some(d) = detail {
                ui.add_space(12.0);
                let online = d.members.iter().filter(|m| m.user.online).count();
                let hdr = format!("MEMBERS · {online}/{}", d.members.len());
                rail_section_header(ui, &theme, &hdr, Some("Add Member"), || {
                    app.invite_member_open = true;
                });

                for m in &d.members {
                    ui.horizontal(|ui| {
                        ui.add_space(6.0);
                        paint_avatar_ex(
                            ui,
                            &m.user.display_name,
                            &m.user.avatar_color,
                            9.0,
                            false,
                            Some(m.user.online),
                        );
                        ui.label(
                            RichText::new(&m.user.display_name).size(12.0).color(
                                if m.user.online { theme.text } else { theme.text3 },
                            ),
                        );
                    });
                    ui.add_space(2.0);
                }
            }
        });

    // Apply deferred actions cleanly
    if let Some(alb_opt) = pick_album {
        app.squad_section = SquadSection::Clips;
        app.active_album_id = alb_opt;
        if let Some(d) = detail {
            app.reload_squad_clips(&d.squad.id);
        }
    }
    if let Some(aid) = delete_album_id
        && let Some(d) = detail
    {
        let client = app.client.clone();
        let tx = app.tx.clone();
        let sid = d.squad.id.clone();
        if app.active_album_id.as_deref() == Some(aid.as_str()) {
            app.active_album_id = None;
        }
        app.rt.spawn(async move {
            match client.delete_album(&aid).await {
                Ok(()) => {
                    let _ = tx.send(AppEvent::Toast("Album deleted".into(), ToastKind::Info));
                    if let Ok(updated) = client.get_squad(&sid).await {
                        let _ = tx.send(AppEvent::SquadDetailLoaded(Ok(updated)));
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Toast(e.to_string(), ToastKind::Error));
                }
            }
        });
    }
    if let Some((cid, is_dm)) = pick_channel {
        app.select_channel(cid, is_dm);
    }
    if let Some((cid, cname)) = join_voice {
        app.join_voice_channel(cid, cname);
    }
    if leave_voice {
        app.leave_voice();
    }
}

fn rail_section_header(
    ui: &mut Ui,
    theme: &crate::theme::Theme,
    title: &str,
    plus_tooltip: Option<&str>,
    on_plus: impl FnOnce(),
) {
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        ui.label(semibold(title, 10.5, theme.text3));
        if let Some(tip) = plus_tooltip {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (r, resp) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
                if resp.hovered() {
                    ui.painter().rect_filled(
                        r,
                        CornerRadius::same(5),
                        Color32::from_rgba_unmultiplied(255, 255, 255, 16),
                    );
                }
                paint_icon(
                    ui.painter(),
                    Icon::Plus,
                    egui::Rect::from_center_size(r.center(), vec2(11.0, 11.0)),
                    if resp.hovered() {
                        theme.text
                    } else {
                        theme.text3
                    },
                );
                if resp.on_hover_text(tip).clicked() {
                    on_plus();
                }
            });
        }
    });
    ui.add_space(2.0);
}

fn rail_item(
    ui: &mut Ui,
    theme: &crate::theme::Theme,
    icon: Icon,
    label: &str,
    badge: Option<&str>,
    active: bool,
    green_accent: bool,
) -> egui::Response {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 29.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let fill = if green_accent {
            Color32::from_rgba_unmultiplied(52, 211, 132, 24)
        } else if active {
            Color32::from_rgba_unmultiplied(255, 255, 255, 18)
        } else if resp.hovered() {
            Color32::from_rgba_unmultiplied(255, 255, 255, 9)
        } else {
            Color32::TRANSPARENT
        };
        if fill != Color32::TRANSPARENT {
            p.rect_filled(rect, CornerRadius::same(7), fill);
        }

        let icon_col = if green_accent {
            theme.green
        } else if active {
            theme.accent
        } else if resp.hovered() {
            theme.text
        } else {
            theme.text3
        };
        let label_col = if green_accent {
            theme.green
        } else if active || resp.hovered() {
            theme.text
        } else {
            theme.text2
        };

        paint_icon(
            p,
            icon,
            egui::Rect::from_center_size(pos2(rect.min.x + 15.0, rect.center().y), vec2(13.5, 13.5)),
            icon_col,
        );

        let font = if active || green_accent {
            egui::FontId::new(12.5, egui::FontFamily::Name(crate::theme::SEMIBOLD_FAMILY.into()))
        } else {
            egui::FontId::proportional(12.5)
        };
        let galley = p.layout_no_wrap(label.to_string(), font, label_col);
        p.galley(
            pos2(rect.min.x + 29.0, rect.center().y - galley.size().y * 0.5),
            galley,
            label_col,
        );

        if let Some(b) = badge {
            let bcol = if green_accent {
                theme.green
            } else {
                theme.text3
            };
            let bg = p.layout_no_wrap(b.to_string(), egui::FontId::proportional(11.0), bcol);
            p.galley(
                pos2(rect.max.x - bg.size().x - 8.0, rect.center().y - bg.size().y * 0.5),
                bg,
                bcol,
            );
        }
    }
    resp
}

fn draw_squad_clips_stage(
    app: &mut LiteClipApp,
    ctx: &egui::Context,
    ui: &mut Ui,
    detail: &SquadDetail,
) {
    let theme = app.theme;

    let active_album = app
        .active_album_id
        .as_ref()
        .and_then(|aid| detail.albums.iter().find(|a| &a.id == aid));
    let heading_title = active_album
        .map(|a| a.name.clone())
        .unwrap_or_else(|| "All Clips".into());

    // Calm single-row header (ONE primary CTA + subtle utility actions)
    let mut search_changed = false;
    ui.horizontal(|ui| {
        draw_icon(
            ui,
            if active_album.is_some() {
                Icon::Folder
            } else {
                Icon::Clips
            },
            17.0,
            theme.accent,
        );
        ui.label(semibold(&heading_title, 19.0, theme.text));
        if let Some(alb) = active_album
            && !alb.description.is_empty()
        {
            ui.label(
                RichText::new(format!("· {}", alb.description))
                    .size(12.5)
                    .color(theme.text3),
            );
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if ui.add(primary_button(&theme, "+ New Album")).clicked() {
                app.create_album_open = true;
            }
            if ui.add(subtle_button(&theme, "+ Add Member")).clicked() {
                app.invite_member_open = true;
            }
            if icon_label_button(
                ui,
                &theme,
                Icon::Copy,
                &detail.squad.invite_code,
                false,
            )
            .on_hover_text("Copy Squad invite code")
            .clicked()
            {
                let _ = win32::copy_text_to_clipboard(&detail.squad.invite_code);
                app.push_toast(
                    format!("Copied invite code: {}", detail.squad.invite_code),
                    ToastKind::Success,
                );
            }
            if icon_button(ui, &theme, Icon::Refresh, "Refresh Squad").clicked() {
                app.reload_squads_and_dms();
            }
            if search_input(ui, &theme, &mut app.squad_search, "Search clips...", 170.0).changed() {
                search_changed = true;
            }
        });
    });

    if search_changed {
        app.reload_squad_clips(&detail.squad.id);
    }

    ui.add_space(8.0);
    let (sep, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter()
        .rect_filled(sep, CornerRadius::ZERO, theme.border);
    ui.add_space(14.0);

    // Squad clips grid
    let clips = app
        .squad_clips
        .get(&detail.squad.id)
        .cloned()
        .unwrap_or_default();

    if clips.is_empty() {
        ui.add_space(54.0);
        ui.vertical_centered(|ui| {
            let (ir, _) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::hover());
            paint_icon(ui.painter(), Icon::Clips, ir, theme.text3);
            ui.add_space(10.0);
            ui.label(semibold("No clips here yet", 15.5, theme.text));
            ui.add_space(4.0);
            ui.label(
                RichText::new("Open any clip in your Clips tab and click \"Post to Squad\" to share it.")
                    .size(12.5)
                    .color(theme.text3),
            );
        });
        return;
    }

    let avail_w = (ui.available_width() - 8.0).max(280.0);
    let spacing = 14.0;
    let min_card_w = 250.0;
    let cols = ((avail_w + spacing) / (min_card_w + spacing))
        .floor()
        .max(1.0) as usize;
    let card_w = ((avail_w - spacing * (cols as f32 - 1.0)) / cols as f32).floor();
    let thumb_h = (card_w * 9.0 / 16.0).floor();

    let mut open_clip: Option<SquadClip> = None;
    let mut react_action: Option<(String, String)> = None;

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for row in clips.chunks(cols) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = spacing;
                    for clip in row {
                        ui.push_id(&clip.id, |ui| {
                        egui::Frame::NONE
                            .fill(theme.surface)
                            .stroke(Stroke::new(1.0_f32, theme.border))
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(Margin::same(0))
                            .show(ui, |ui| {
                                ui.set_width(card_w);
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 0.0;

                                    let (trect, tresp) = ui.allocate_exact_size(
                                        Vec2::new(card_w, thumb_h),
                                        Sense::click(),
                                    );
                                    let tresp = tresp.on_hover_cursor(egui::CursorIcon::PointingHand);
                                    let p = ui.painter();
                                    let top_r = CornerRadius {
                                        nw: 12,
                                        ne: 12,
                                        sw: 0,
                                        se: 0,
                                    };
                                    p.rect_filled(trect, top_r, theme.bg_side);

                                    if ui.is_rect_visible(trect)
                                        && let Some(ref tu) = clip.thumb_url
                                    {
                                        let full_url = app.client.absolute_url(tu);
                                        if let Some(tex) = app.tex_cache.get_or_load_remote(
                                            &full_url,
                                            app.client.token(),
                                            &app.tx,
                                            app.rt.handle(),
                                            ctx,
                                        ) {
                                            p.image(
                                                tex.id(),
                                                trect,
                                                egui::Rect::from_min_max(
                                                    pos2(0.0, 0.0),
                                                    pos2(1.0, 1.0),
                                                ),
                                                Color32::WHITE,
                                            );
                                        }
                                    } else {
                                        paint_icon(
                                            p,
                                            Icon::Play,
                                            egui::Rect::from_center_size(
                                                trect.center(),
                                                vec2(24.0, 24.0),
                                            ),
                                            theme.text3,
                                        );
                                    }

                                    if tresp.hovered() {
                                        p.rect_filled(
                                            trect,
                                            top_r,
                                            Color32::from_rgba_unmultiplied(0, 0, 0, 50),
                                        );
                                        p.circle_filled(
                                            trect.center(),
                                            18.0,
                                            Color32::from_rgba_unmultiplied(15, 16, 20, 200),
                                        );
                                        paint_icon(
                                            p,
                                            Icon::Play,
                                            egui::Rect::from_center_size(
                                                trect.center() + vec2(1.5, 0.0),
                                                vec2(15.0, 15.0),
                                            ),
                                            Color32::WHITE,
                                        );
                                    }

                                    if clip.duration > 0.0 {
                                        let dur = format_duration(clip.duration);
                                        let g = p.layout_no_wrap(
                                            dur,
                                            egui::FontId::proportional(11.0),
                                            Color32::WHITE,
                                        );
                                        let sz = g.size() + vec2(10.0, 4.0);
                                        let r = egui::Rect::from_min_size(
                                            pos2(
                                                trect.max.x - sz.x - 8.0,
                                                trect.max.y - sz.y - 8.0,
                                            ),
                                            sz,
                                        );
                                        p.rect_filled(
                                            r,
                                            CornerRadius::same(6),
                                            Color32::from_rgba_unmultiplied(10, 11, 14, 200),
                                        );
                                        p.galley(r.min + vec2(5.0, 2.0), g, Color32::WHITE);
                                    }

                                    if tresp.clicked() {
                                        open_clip = Some(clip.clone());
                                    }

                                    egui::Frame::NONE
                                        .inner_margin(Margin::symmetric(12, 10))
                                        .show(ui, |ui| {
                                            let title_resp = ui
                                                .add_sized(
                                                    [card_w - 24.0, 19.0],
                                                    egui::Label::new(semibold(
                                                        &clip.title,
                                                        13.5,
                                                        theme.text,
                                                    ))
                                                    .truncate()
                                                    .sense(Sense::click()),
                                                )
                                                .on_hover_cursor(egui::CursorIcon::PointingHand);
                                            if title_resp.clicked() {
                                                open_clip = Some(clip.clone());
                                            }
                                            ui.add_space(2.0);
                                            let mut sub = format!(
                                                "{} · {}",
                                                clip.uploader_name,
                                                format_relative_time(clip.created_at)
                                            );
                                            if let Some(ref g) = clip.game
                                                && !g.is_empty()
                                            {
                                                sub = format!("{g} · {sub}");
                                            }
                                            ui.label(
                                                RichText::new(sub)
                                                    .size(11.0)
                                                    .color(theme.text3),
                                            );

                                            ui.add_space(8.0);
                                            ui.horizontal_wrapped(|ui| {
                                                ui.spacing_mut().item_spacing.x = 4.0;
                                                for &(emoji_key, short_lbl) in QUICK_REACTIONS {
                                                    let found = clip
                                                        .reactions
                                                        .iter()
                                                        .find(|r| r.emoji == emoji_key);
                                                    let count = found.map_or(0, |r| r.count);
                                                    let reacted =
                                                        found.is_some_and(|r| r.reacted_by_me);
                                                    let lbl = if count > 0 {
                                                        format!("{short_lbl} {count}")
                                                    } else {
                                                        short_lbl.to_string()
                                                    };
                                                    let fill = if reacted {
                                                        theme.accent_soft
                                                    } else {
                                                        Color32::from_rgba_unmultiplied(
                                                            255, 255, 255, 10,
                                                        )
                                                    };
                                                    let fg = if reacted {
                                                        theme.accent
                                                    } else {
                                                        theme.text2
                                                    };
                                                    let btn = egui::Button::new(
                                                        RichText::new(lbl).size(11.0).color(fg),
                                                    )
                                                    .fill(fill)
                                                    .stroke(Stroke::NONE)
                                                    .min_size(vec2(0.0, 22.0))
                                                    .corner_radius(CornerRadius::same(6));
                                                    if ui.add(btn).clicked() {
                                                        react_action = Some((
                                                            clip.id.clone(),
                                                            emoji_key.to_string(),
                                                        ));
                                                    }
                                                }
                                            });
                                        });
                                });
                            });
                        });
                    }
                });
                ui.add_space(spacing);
            }
        });

    if let Some(clip) = open_clip {
        app.open_squad_clip(clip);
    }
    if let Some((cid, emoji)) = react_action {
        toggle_reaction(app, cid, emoji);
    }
}

/// Clean Apple-style Sign In / Create Account card (zero prefilled password confusion, crisp dimmed placeholders).
pub fn draw_auth_gate(app: &mut LiteClipApp, ui: &mut Ui) {
    let theme = app.theme;
    ui.add_space(36.0);
    ui.vertical_centered(|ui| {
        egui::Frame::NONE
            .fill(theme.surface)
            .stroke(Stroke::new(1.0_f32, theme.border2))
            .corner_radius(CornerRadius::same(16))
            .shadow(egui::epaint::Shadow {
                offset: [0, 18],
                blur: 48,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(0, 0, 0, 120),
            })
            .inner_margin(Margin::same(28))
            .show(ui, |ui| {
                ui.set_width(388.0);

                // Emblem + Title (centered header)
                ui.vertical_centered(|ui| {
                    let (mr, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
                    let p = ui.painter();
                    p.circle_stroke(mr.center(), 14.0, Stroke::new(2.6_f32, theme.accent));
                    p.circle_filled(mr.center(), 6.5, theme.accent);
                    ui.add_space(10.0);
                    ui.label(semibold(
                        if app.auth_register_mode {
                            "Create your LiteClip account"
                        } else {
                            "Sign in to LiteClip"
                        },
                        19.5,
                        theme.text,
                    ));
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Add friends by username, share clips, and talk in voice.")
                            .size(12.5)
                            .color(theme.text3),
                    );
                    ui.add_space(16.0);

                    // Clean segmented mode toggle (switching clears errors & password cleanly)
                    let prev_mode = app.auth_register_mode;
                    segmented_control(
                        ui,
                        &theme,
                        &mut app.auth_register_mode,
                        &[(false, "Sign In"), (true, "Create Account")],
                    );
                    if app.auth_register_mode != prev_mode {
                        app.auth_error = None;
                        app.auth_password.clear();
                        if app.auth_register_mode {
                            app.auth_username.clear();
                            app.auth_display_name.clear();
                        }
                    }
                });

                ui.add_space(18.0);

                // Left-aligned form fields (Apple HIG `text-fields.md`)
                ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                    ui.label(semibold("Username", 12.0, theme.text2));
                    ui.add_space(4.0);
                    styled_input(
                        ui,
                        &theme,
                        &mut app.auth_username,
                        if app.auth_register_mode {
                            "Choose a username (e.g. shadowfox)"
                        } else {
                            "Enter your username"
                        },
                        false,
                        f32::INFINITY,
                    );

                    if app.auth_register_mode {
                        ui.add_space(12.0);
                        ui.label(semibold("Display Name (optional)", 12.0, theme.text2));
                        ui.add_space(4.0);
                        styled_input(
                            ui,
                            &theme,
                            &mut app.auth_display_name,
                            "Name shown to friends",
                            false,
                            f32::INFINITY,
                        );
                    }

                    ui.add_space(12.0);
                    ui.label(semibold("Password", 12.0, theme.text2));
                    ui.add_space(4.0);
                    let pw = styled_input(
                        ui,
                        &theme,
                        &mut app.auth_password,
                        if app.auth_register_mode {
                            "At least 4 characters"
                        } else {
                            "Enter your password"
                        },
                        true,
                        f32::INFINITY,
                    );
                    let enter = pw.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));

                    if let Some(ref err) = app.auth_error {
                        ui.add_space(10.0);
                        egui::Frame::NONE
                            .fill(Color32::from_rgba_unmultiplied(255, 92, 97, 22))
                            .stroke(Stroke::new(
                                1.0_f32,
                                Color32::from_rgba_unmultiplied(255, 92, 97, 60),
                            ))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::symmetric(10, 7))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(RichText::new(err).size(12.0).color(theme.red));
                            });
                    }

                    ui.add_space(18.0);
                    let submit_lbl = if app.auth_busy {
                        "Connecting..."
                    } else if app.auth_register_mode {
                        "Create Account"
                    } else {
                        "Sign In"
                    };
                    let btn = primary_button(&theme, submit_lbl)
                        .min_size(vec2(ui.available_width(), 38.0));
                    if (ui.add_enabled(!app.auth_busy, btn).clicked() || enter) && !app.auth_busy {
                        app.submit_auth();
                    }

                    ui.add_space(16.0);
                    let (sep, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                    ui.painter()
                        .rect_filled(sep, CornerRadius::ZERO, theme.border);
                    ui.add_space(10.0);

                    // Quiet server status footer with real drawn dot (no tofu squares!)
                    ui.horizontal(|ui| {
                        match &app.server_health {
                            Some(Ok(h)) => {
                                draw_status_dot(ui, 3.6, theme.green);
                                ui.label(
                                    RichText::new(format!("LiteClip Server online · v{}", h.version))
                                        .size(11.5)
                                        .color(theme.text3),
                                );
                            }
                            Some(Err(_)) => {
                                draw_status_dot(ui, 3.6, theme.red);
                                ui.label(
                                    RichText::new("Server unreachable")
                                        .size(11.5)
                                        .color(theme.red),
                                );
                                if ui.add(ghost_button(&theme, "Retry")).clicked() {
                                    app.check_server_health();
                                }
                            }
                            None => {
                                draw_status_dot(ui, 3.6, theme.amber);
                                ui.label(
                                    RichText::new("Connecting to LiteClip Server...")
                                        .size(11.5)
                                        .color(theme.text3),
                                );
                            }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let adv_lbl = if app.auth_show_advanced_server {
                                "Hide"
                            } else {
                                "Custom server"
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(adv_lbl).size(11.0).color(theme.text3),
                                    )
                                    .frame(false),
                                )
                                .clicked()
                            {
                                app.auth_show_advanced_server = !app.auth_show_advanced_server;
                            }
                        });
                    });

                    if app.auth_show_advanced_server {
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let r = styled_input(
                                ui,
                                &theme,
                                &mut app.cfg.server_url,
                                "https://...",
                                false,
                                286.0,
                            );
                            if r.changed() {
                                app.settings_draft.server_url = app.cfg.server_url.clone();
                                app.client.set_base_url(app.cfg.server_url.clone());
                            }
                            if ui.add(subtle_button(&theme, "Ping")).clicked() {
                                app.check_server_health();
                            }
                        });
                    }
                });
            });
    });
}

fn draw_squad_modals(app: &mut LiteClipApp, ctx: &egui::Context) {
    let theme = app.theme;

    if app.create_squad_open {
        let mut open = true;
        let mut submit = false;
        draw_sheet(
            ctx,
            &theme,
            "create_squad",
            "Create a Squad",
            380.0,
            &mut open,
            |ui, close| {
                ui.label(semibold("Squad Name", 12.0, theme.text2));
                ui.add_space(4.0);
                let r = styled_input(
                    ui,
                    &theme,
                    &mut app.new_squad_name,
                    "e.g. Late Night Stack",
                    false,
                    f32::INFINITY,
                );
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
                ui.add_space(18.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(primary_button(&theme, "Create Squad")).clicked() {
                        submit = true;
                    }
                    if ui.add(subtle_button(&theme, "Cancel")).clicked() {
                        *close = true;
                    }
                });
            },
        );
        app.create_squad_open = open;
        if submit {
            app.create_squad();
        }
    }

    if app.join_squad_open {
        let mut open = true;
        let mut submit = false;
        draw_sheet(
            ctx,
            &theme,
            "join_squad",
            "Join a Squad",
            380.0,
            &mut open,
            |ui, close| {
                ui.label(semibold("Invite Code", 12.0, theme.text2));
                ui.add_space(4.0);
                let r = styled_input(
                    ui,
                    &theme,
                    &mut app.join_invite_code,
                    "Paste invite code...",
                    false,
                    f32::INFINITY,
                );
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
                ui.add_space(18.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(primary_button(&theme, "Join Squad")).clicked() {
                        submit = true;
                    }
                    if ui.add(subtle_button(&theme, "Cancel")).clicked() {
                        *close = true;
                    }
                });
            },
        );
        app.join_squad_open = open;
        if submit {
            app.join_squad();
        }
    }

    if app.create_album_open {
        let mut open = true;
        let mut submit = false;
        draw_sheet(
            ctx,
            &theme,
            "create_album",
            "Create Album",
            400.0,
            &mut open,
            |ui, close| {
                ui.label(semibold("Album Name", 12.0, theme.text2));
                ui.add_space(4.0);
                styled_input(
                    ui,
                    &theme,
                    &mut app.new_album_name,
                    "e.g. Best Clutches",
                    false,
                    f32::INFINITY,
                );
                ui.add_space(12.0);
                ui.label(semibold("Description (optional)", 12.0, theme.text2));
                ui.add_space(4.0);
                let r = styled_input(
                    ui,
                    &theme,
                    &mut app.new_album_desc,
                    "Short note about this collection...",
                    false,
                    f32::INFINITY,
                );
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
                ui.add_space(18.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(primary_button(&theme, "Create Album")).clicked() {
                        submit = true;
                    }
                    if ui.add(subtle_button(&theme, "Cancel")).clicked() {
                        *close = true;
                    }
                });
            },
        );
        app.create_album_open = open;
        if submit {
            app.create_album();
        }
    }

    if app.invite_member_open {
        let mut open = true;
        let mut add_username: Option<String> = None;
        let active_sid = app.active_squad_id.clone();
        let existing_ids: std::collections::HashSet<String> = active_sid
            .as_ref()
            .and_then(|sid| app.squad_details.get(sid))
            .map(|d| d.members.iter().map(|m| m.user.id.clone()).collect())
            .unwrap_or_default();
        let invitable_friends: Vec<_> = app
            .friends
            .iter()
            .filter(|f| {
                f.status == liteclip_protocol::FriendStatus::Accepted
                    && !existing_ids.contains(&f.user.id)
            })
            .cloned()
            .collect();

        draw_sheet(
            ctx,
            &theme,
            "add_squad_member",
            "Add Member to Squad",
            400.0,
            &mut open,
            |ui, close| {
                ui.label(semibold("Add by Username", 12.0, theme.text2));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let r = styled_input(
                        ui,
                        &theme,
                        &mut app.invite_member_username,
                        "Enter friend's username...",
                        false,
                        288.0,
                    );
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (ui.add(primary_button(&theme, "Add")).clicked() || enter)
                        && !app.invite_member_username.trim().is_empty()
                    {
                        add_username = Some(app.invite_member_username.trim().to_string());
                    }
                });

                if !invitable_friends.is_empty() {
                    ui.add_space(14.0);
                    ui.label(semibold("Or pick from Friends", 12.0, theme.text3));
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical()
                        .max_height(180.0)
                        .show(ui, |ui| {
                            for f in &invitable_friends {
                                ui.horizontal(|ui| {
                                    paint_avatar_ex(
                                        ui,
                                        &f.user.display_name,
                                        &f.user.avatar_color,
                                        11.0,
                                        false,
                                        Some(f.user.online),
                                    );
                                    ui.label(
                                        RichText::new(format!(
                                            "{} (@{})",
                                            f.user.display_name, f.user.username
                                        ))
                                        .size(12.5)
                                        .color(theme.text),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui.add(subtle_button(&theme, "Add")).clicked() {
                                                add_username = Some(f.user.username.clone());
                                            }
                                        },
                                    );
                                });
                                ui.add_space(5.0);
                            }
                        });
                }

                ui.add_space(14.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(subtle_button(&theme, "Done")).clicked() {
                        *close = true;
                    }
                });
            },
        );
        app.invite_member_open = open;
        if let (Some(sid), Some(uname)) = (active_sid, add_username) {
            app.invite_member_username.clear();
            app.invite_member_open = false;
            app.add_member_to_squad(sid, uname);
        }
    }
}

pub fn draw_post_clip_modal(app: &mut LiteClipApp, ctx: &egui::Context) {
    if !app.post_clip_modal.open {
        return;
    }
    let theme = app.theme;
    let mut open = app.post_clip_modal.open;
    let mut upload_now = false;

    let squads = app.squads.clone();
    let selected_squad = app.post_clip_modal.squad_id.clone();
    let detail = app.squad_details.get(&selected_squad).cloned();

    draw_sheet(
        ctx,
        &theme,
        "post_clip_to_squad",
        "Post Clip to Squad",
        450.0,
        &mut open,
        |ui, close| {
            if app.post_clip_modal.uploading {
                ui.label(semibold(&app.post_clip_modal.stage, 14.0, theme.text));
                ui.add_space(10.0);
                ui.add(egui::ProgressBar::new(app.post_clip_modal.progress).show_percentage());
                return;
            }

            ui.label(semibold("Title", 12.0, theme.text2));
            ui.add_space(4.0);
            styled_input(
                ui,
                &theme,
                &mut app.post_clip_modal.title,
                "Clip title",
                false,
                f32::INFINITY,
            );
            ui.add_space(10.0);

            ui.label(semibold("Game (optional)", 12.0, theme.text2));
            ui.add_space(4.0);
            styled_input(
                ui,
                &theme,
                &mut app.post_clip_modal.game,
                "e.g. Counter-Strike 2, Valorant, Minecraft",
                false,
                f32::INFINITY,
            );
            ui.add_space(10.0);

            ui.label(semibold("Description (optional)", 12.0, theme.text2));
            ui.add_space(4.0);
            styled_input(
                ui,
                &theme,
                &mut app.post_clip_modal.description,
                "Add a short note...",
                false,
                f32::INFINITY,
            );
            ui.add_space(12.0);

            // Squad picker
            let squad_name = squads
                .iter()
                .find(|s| s.id == app.post_clip_modal.squad_id)
                .map(|s| s.name.clone())
                .unwrap_or_else(|| "Select Squad".into());
            ui.horizontal(|ui| {
                ui.add_sized(
                    [72.0, 20.0],
                    egui::Label::new(semibold("Squad", 12.0, theme.text2)),
                );
                egui::ComboBox::from_id_salt("post_clip_squad")
                    .selected_text(squad_name)
                    .width(280.0)
                    .show_ui(ui, |ui| {
                        for s in &squads {
                            if ui
                                .selectable_value(
                                    &mut app.post_clip_modal.squad_id,
                                    s.id.clone(),
                                    &s.name,
                                )
                                .changed()
                            {
                                app.post_clip_modal.album_id = None;
                                app.post_clip_modal.post_channel_id = None;
                            }
                        }
                    });
            });

            if let Some(ref d) = detail {
                ui.add_space(6.0);
                let alb_label = app
                    .post_clip_modal
                    .album_id
                    .as_ref()
                    .and_then(|aid| d.albums.iter().find(|a| &a.id == aid))
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| "None (Squad feed only)".into());
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [72.0, 20.0],
                        egui::Label::new(semibold("Album", 12.0, theme.text2)),
                    );
                    egui::ComboBox::from_id_salt("post_clip_album")
                        .selected_text(alb_label)
                        .width(280.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut app.post_clip_modal.album_id,
                                None,
                                "None (Squad feed only)",
                            );
                            for a in &d.albums {
                                ui.selectable_value(
                                    &mut app.post_clip_modal.album_id,
                                    Some(a.id.clone()),
                                    &a.name,
                                );
                            }
                        });
                });

                ui.add_space(6.0);
                let ch_label = app
                    .post_clip_modal
                    .post_channel_id
                    .as_ref()
                    .and_then(|cid| d.channels.iter().find(|c| &c.id == cid))
                    .map(|c| format!("#{}", c.name))
                    .unwrap_or_else(|| "Don't post to chat".into());
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [72.0, 20.0],
                        egui::Label::new(semibold("Channel", 12.0, theme.text2)),
                    );
                    egui::ComboBox::from_id_salt("post_clip_chan")
                        .selected_text(ch_label)
                        .width(280.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut app.post_clip_modal.post_channel_id,
                                None,
                                "Don't post to chat",
                            );
                            for c in d.channels.iter().filter(|c| c.kind == ChannelKind::Text) {
                                ui.selectable_value(
                                    &mut app.post_clip_modal.post_channel_id,
                                    Some(c.id.clone()),
                                    format!("#{}", c.name),
                                );
                            }
                        });
                });
            }

            ui.add_space(20.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(primary_button(&theme, "Upload & Post")).clicked() {
                    upload_now = true;
                }
                if ui.add(subtle_button(&theme, "Cancel")).clicked() {
                    *close = true;
                }
            });
        },
    );

    if !app.post_clip_modal.uploading {
        app.post_clip_modal.open = open;
    }
    if upload_now {
        app.start_post_clip_upload();
    }
}

pub fn draw_squad_clip_viewer_modal(app: &mut LiteClipApp, ctx: &egui::Context) {
    let Some(clip) = app.viewing_squad_clip.clone() else {
        return;
    };
    let theme = app.theme;

    if app.squad_player.is_playing() {
        ctx.request_repaint();
    }

    let mut open = true;
    let mut react_emoji: Option<String> = None;
    let mut post_comment = false;
    let mut delete_clip = false;
    let mut toggle_album: Option<(String, bool)> = None;

    let albums = app
        .squad_details
        .get(&clip.squad_id)
        .map(|d| d.albums.clone())
        .unwrap_or_default();
    let can_delete = app.me.as_ref().is_some_and(|me| {
        me.id == clip.uploader_id
            || app
                .squad_details
                .get(&clip.squad_id)
                .is_some_and(|d| d.squad.owner_id == me.id)
    });

    draw_sheet(
        ctx,
        &theme,
        "squad_clip_viewer",
        &clip.title,
        820.0,
        &mut open,
        |ui, _| {
            // Video player canvas
            let (vrect, vresp) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 340.0), Sense::click());
            ui.painter()
                .rect_filled(vrect, CornerRadius::same(10), Color32::BLACK);
            if let Some(ref tex) = app.squad_video_tex {
                let ts = tex.size_vec2();
                if ts.x > 0.0 && ts.y > 0.0 {
                    let s = (vrect.width() / ts.x).min(vrect.height() / ts.y);
                    let dr = egui::Rect::from_center_size(vrect.center(), ts * s);
                    ui.painter().image(
                        tex.id(),
                        dr,
                        egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
            } else {
                ui.painter().text(
                    vrect.center(),
                    egui::Align2::CENTER_CENTER,
                    "Loading video stream...",
                    egui::FontId::proportional(13.5),
                    theme.text3,
                );
            }
            if vresp.clicked() {
                app.squad_player.toggle_play();
            }

            let dur = app.squad_player.duration_secs().max(clip.duration).max(0.1);
            let mut pos = app.squad_player.position_secs().clamp(0.0, dur);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let icon = if app.squad_player.is_playing() {
                    Icon::Pause
                } else {
                    Icon::Play
                };
                if icon_button(ui, &theme, icon, "Play / Pause").clicked() {
                    app.squad_player.toggle_play();
                }
                ui.label(
                    RichText::new(format!(
                        "{} / {}",
                        format_duration_precise(pos),
                        format_duration_precise(dur)
                    ))
                    .size(11.5)
                    .color(theme.text2),
                );
                ui.spacing_mut().slider_width = (ui.available_width() - 230.0).max(120.0);
                if ui
                    .add(egui::Slider::new(&mut pos, 0.0..=dur).show_value(false))
                    .changed()
                {
                    app.squad_player.seek(pos);
                }
                if icon_label_button(ui, &theme, Icon::Link, "Copy Link", false).clicked() {
                    let url = app.client.absolute_url(&format!("/watch/{}", clip.id));
                    let _ = win32::copy_text_to_clipboard(&url);
                    app.push_toast("Copied clip watch link!", ToastKind::Success);
                }
                if can_delete && ui.add(danger_button(&theme, "Delete")).clicked() {
                    delete_clip = true;
                }
            });

            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "Uploaded by {} · {}",
                        clip.uploader_name,
                        format_relative_time(clip.created_at)
                    ))
                    .size(12.0)
                    .color(theme.text2),
                );
                if !albums.is_empty() {
                    ui.add_space(8.0);
                    ui.menu_button("Albums", |ui| {
                        for alb in &albums {
                            let in_alb = clip.album_ids.iter().any(|id| id == &alb.id);
                            let mut checked = in_alb;
                            if ui.checkbox(&mut checked, &alb.name).changed() {
                                toggle_album = Some((alb.id.clone(), checked));
                            }
                        }
                    });
                }

                ui.add_space(8.0);
                for &(emoji_key, _) in QUICK_REACTIONS {
                    let found = clip.reactions.iter().find(|r| r.emoji == emoji_key);
                    let count = found.map_or(0, |r| r.count);
                    let reacted = found.is_some_and(|r| r.reacted_by_me);
                    let lbl = if count > 0 {
                        format!("{} {count}", reaction_label(emoji_key))
                    } else {
                        reaction_label(emoji_key).to_string()
                    };
                    let btn = egui::Button::new(
                        RichText::new(lbl)
                            .size(11.5)
                            .color(if reacted { theme.accent } else { theme.text2 }),
                    )
                    .fill(if reacted {
                        theme.accent_soft
                    } else {
                        Color32::from_rgba_unmultiplied(255, 255, 255, 11)
                    })
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(6));
                    if ui.add(btn).clicked() {
                        react_emoji = Some(emoji_key.to_string());
                    }
                }
            });

            if !clip.description.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new(&clip.description).size(12.5).color(theme.text));
            }

            ui.add_space(10.0);
            let (sep, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
            ui.painter()
                .rect_filled(sep, CornerRadius::ZERO, theme.border);
            ui.add_space(8.0);

            // Comments
            ui.label(semibold(
                format!("Comments ({})", app.squad_clip_comments.len()),
                13.0,
                theme.text,
            ));
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .max_height(130.0)
                .show(ui, |ui| {
                    if app.squad_clip_comments.is_empty() {
                        ui.label(
                            RichText::new("No comments yet.")
                                .size(12.0)
                                .color(theme.text3),
                        );
                    }
                    for c in &app.squad_clip_comments {
                        ui.horizontal(|ui| {
                            paint_avatar(ui, &c.display_name, &c.avatar_color, 10.0, false);
                            ui.label(semibold(&c.display_name, 12.0, theme.text));
                            ui.label(RichText::new(&c.content).size(12.5).color(theme.text2));
                        });
                        ui.add_space(4.0);
                    }
                });

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let r = styled_input(
                    ui,
                    &theme,
                    &mut app.comment_draft,
                    "Add a comment...",
                    false,
                    (ui.available_width() - 80.0).max(160.0),
                );
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    post_comment = true;
                }
                if ui.add(primary_button(&theme, "Post")).clicked() {
                    post_comment = true;
                }
            });
        },
    );

    if !open {
        app.close_squad_clip();
        return;
    }
    if let Some(emoji) = react_emoji {
        toggle_reaction(app, clip.id.clone(), emoji);
    }
    if post_comment && !app.comment_draft.trim().is_empty() {
        let body = std::mem::take(&mut app.comment_draft);
        let client = app.client.clone();
        let tx = app.tx.clone();
        let cid = clip.id.clone();
        app.rt.spawn(async move {
            match client.post_comment(&cid, &body).await {
                Ok(_) => {
                    let comments = client.list_comments(&cid).await.map_err(|e| e.to_string());
                    let _ = tx.send(AppEvent::ClipCommentsLoaded(cid, comments));
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Toast(e.to_string(), ToastKind::Error));
                }
            }
        });
    }
    if let Some((aid, add)) = toggle_album {
        let client = app.client.clone();
        let tx = app.tx.clone();
        let cid = clip.id.clone();
        let sid = clip.squad_id.clone();
        if let Some(ref mut vc) = app.viewing_squad_clip {
            if add && !vc.album_ids.contains(&aid) {
                vc.album_ids.push(aid.clone());
            } else if !add {
                vc.album_ids.retain(|id| id != &aid);
            }
        }
        app.rt.spawn(async move {
            let res = if add {
                client.add_clip_to_album(&aid, &cid).await
            } else {
                client.remove_clip_from_album(&aid, &cid).await
            };
            match res {
                Ok(()) => {
                    if let Ok(d) = client.get_squad(&sid).await {
                        let _ = tx.send(AppEvent::SquadDetailLoaded(Ok(d)));
                    }
                    let _ = tx.send(AppEvent::Toast(
                        if add {
                            "Added clip to album".into()
                        } else {
                            "Removed clip from album".into()
                        },
                        ToastKind::Success,
                    ));
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Toast(e.to_string(), ToastKind::Error));
                }
            }
        });
    }
    if delete_clip {
        let client = app.client.clone();
        let tx = app.tx.clone();
        let cid = clip.id.clone();
        let sid = clip.squad_id.clone();
        app.close_squad_clip();
        app.rt.spawn(async move {
            match client.delete_clip(&cid).await {
                Ok(()) => {
                    let _ = tx.send(AppEvent::Toast("Clip deleted from Squad".into(), ToastKind::Info));
                    let clips = client
                        .list_clips(&sid, None, None)
                        .await
                        .map_err(|e| e.to_string());
                    let _ = tx.send(AppEvent::SquadClipsLoaded(sid, clips));
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Toast(e.to_string(), ToastKind::Error));
                }
            }
        });
    }
}

fn toggle_reaction(app: &LiteClipApp, clip_id: String, emoji: String) {
    let client = app.client.clone();
    let tx = app.tx.clone();
    app.rt.spawn(async move {
        match client.toggle_reaction(&clip_id, &emoji).await {
            Ok(list) => {
                let _ = tx.send(AppEvent::ClipReactionsUpdated(clip_id, list));
            }
            Err(e) => {
                let _ = tx.send(AppEvent::Toast(e.to_string(), ToastKind::Error));
            }
        }
    });
}
