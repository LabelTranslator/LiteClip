use egui::{Color32, CornerRadius, Margin, RichText, Sense, Stroke, Ui, Vec2};
use liteclip_core::win32;
use liteclip_protocol::{ChannelKind, SquadClip};

use crate::state::{AppEvent, LiteClipApp, ToastKind};
use crate::theme::{
    card_frame, danger_button, format_duration, format_duration_precise, format_relative_time,
    paint_avatar, primary_button, subtle_button,
};

const QUICK_EMOJIS: &[&str] = &["🔥", "😂", "💀", "🎯"];

pub fn draw_squads_view(app: &mut LiteClipApp, ctx: &egui::Context, ui: &mut Ui) {
    let theme = app.theme;

    if app.me.is_none() {
        draw_auth_gate(app, ui);
        return;
    }

    // Header: Squad switcher + Create / Join + Invite code
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Squads & Albums")
                .size(22.0)
                .strong()
                .color(theme.text),
        );
        ui.add_space(8.0);

        let mut switch_squad: Option<String> = None;
        for sq in &app.squads {
            let active = app.active_squad_id.as_deref() == Some(sq.id.as_str());
            let btn = if active {
                primary_button(&theme, &sq.name)
            } else {
                subtle_button(&theme, &sq.name)
            };
            if ui.add(btn).clicked() {
                switch_squad = Some(sq.id.clone());
            }
        }
        if let Some(sid) = switch_squad {
            app.select_squad(sid);
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(subtle_button(&theme, "Join Squad")).clicked() {
                app.join_squad_open = true;
            }
            if ui.add(primary_button(&theme, "+ New Squad")).clicked() {
                app.create_squad_open = true;
            }
            if ui.add(subtle_button(&theme, "Refresh")).clicked() {
                app.reload_squads_and_dms();
            }
        });
    });

    ui.add_space(10.0);

    let Some(detail) = app.active_squad_detail().cloned() else {
        card_frame(&theme).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                ui.add_space(24.0);
                ui.label(
                    RichText::new("You're not in a Squad yet")
                        .size(17.0)
                        .strong()
                        .color(theme.text),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Create a Squad for your friends or join one with an invite code to share clips, organize Albums, chat, and talk in Voice.",
                    )
                    .size(13.0)
                    .color(theme.text2),
                );
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if ui.add(primary_button(&theme, "+ Create Squad")).clicked() {
                        app.create_squad_open = true;
                    }
                    if ui
                        .add(subtle_button(&theme, "Join with Invite Code"))
                        .clicked()
                    {
                        app.join_squad_open = true;
                    }
                });
                ui.add_space(24.0);
            });
        });
        draw_squad_modals(app, ctx);
        return;
    };

    // Squad info strip: members count + invite code + album creation + search
    card_frame(&theme).show(ui, |ui| {
        ui.horizontal(|ui| {
            paint_avatar(ui, &detail.squad.name, &detail.squad.icon_color, 15.0, false);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(
                    RichText::new(&detail.squad.name)
                        .size(15.5)
                        .strong()
                        .color(theme.text),
                );
                let online = detail.members.iter().filter(|m| m.user.online).count();
                ui.label(
                    RichText::new(format!(
                        "{} member(s) ({} online) · {} album(s) · {} clip(s)",
                        detail.members.len(),
                        online,
                        detail.albums.len(),
                        detail.squad.clip_count
                    ))
                    .size(11.5)
                    .color(theme.text3),
                );
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(primary_button(&theme, "+ New Album")).clicked() {
                    app.create_album_open = true;
                }
                if ui.add(primary_button(&theme, "+ Add Member")).clicked() {
                    app.invite_member_open = true;
                }
                let invite_btn = subtle_button(
                    &theme,
                    &format!("Code: {}", detail.squad.invite_code),
                );
                if ui
                    .add(invite_btn)
                    .on_hover_text("Click to copy optional invite code")
                    .clicked()
                {
                    let _ = win32::copy_text_to_clipboard(&detail.squad.invite_code);
                    app.push_toast(
                        format!("Copied invite code: {}", detail.squad.invite_code),
                        ToastKind::Success,
                    );
                }
            });
        });

        ui.add_space(10.0);

        // Albums filter bar + search
        let mut album_changed = false;
        ui.horizontal_wrapped(|ui| {
            let all_active = app.active_album_id.is_none();
            if ui
                .add(if all_active {
                    primary_button(&theme, "All Clips")
                } else {
                    subtle_button(&theme, "All Clips")
                })
                .clicked()
            {
                app.active_album_id = None;
                album_changed = true;
            }

            let mut delete_album_id: Option<String> = None;
            for alb in &detail.albums {
                let active = app.active_album_id.as_deref() == Some(alb.id.as_str());
                let lbl = format!("📁 {} ({})", alb.name, alb.clip_count);
                let resp = ui.add(if active {
                    primary_button(&theme, &lbl)
                } else {
                    subtle_button(&theme, &lbl)
                });
                if resp.clicked() {
                    app.active_album_id = Some(alb.id.clone());
                    album_changed = true;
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

            if let Some(aid) = delete_album_id {
                let client = app.client.clone();
                let tx = app.tx.clone();
                let sid = detail.squad.id.clone();
                if app.active_album_id.as_deref() == Some(aid.as_str()) {
                    app.active_album_id = None;
                }
                app.rt.spawn(async move {
                    match client.delete_album(&aid).await {
                        Ok(()) => {
                            let _ = tx.send(AppEvent::Toast("Album deleted".into(), ToastKind::Info));
                            if let Ok(d) = client.get_squad(&sid).await {
                                let _ = tx.send(AppEvent::SquadDetailLoaded(Ok(d)));
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(AppEvent::Toast(e.to_string(), ToastKind::Error));
                        }
                    }
                });
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let r = ui.add(
                    egui::TextEdit::singleline(&mut app.squad_search)
                        .hint_text("Search squad clips...")
                        .desired_width(180.0),
                );
                if r.changed() {
                    album_changed = true;
                }
            });
        });

        if album_changed {
            app.reload_squad_clips(&detail.squad.id);
        }
    });

    ui.add_space(10.0);

    // Squad clips feed grid
    let clips = app
        .squad_clips
        .get(&detail.squad.id)
        .cloned()
        .unwrap_or_default();
    if clips.is_empty() {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("No clips in this view yet.")
                    .size(15.0)
                    .color(theme.text2),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "Open any local clip in Clips and click \"Post to Squad\" to share it here!",
                )
                .size(12.5)
                .color(theme.text3),
            );
        });
    } else {
        let avail_w = ui.available_width().max(320.0);
        let spacing = 12.0;
        let min_card_w = 265.0;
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
                            egui::Frame::NONE
                                .fill(theme.surface)
                                .stroke(Stroke::new(1.0_f32, theme.border))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(Margin::same(0))
                                .show(ui, |ui| {
                                    ui.set_width(card_w);
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 0.0;

                                        let (trect, tresp) = ui.allocate_exact_size(
                                            Vec2::new(card_w, thumb_h),
                                            Sense::click(),
                                        );
                                        let p = ui.painter();
                                        p.rect_filled(
                                            trect,
                                            CornerRadius {
                                                nw: 10,
                                                ne: 10,
                                                sw: 0,
                                                se: 0,
                                            },
                                            theme.surface2,
                                        );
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
                                                        egui::pos2(0.0, 0.0),
                                                        egui::pos2(1.0, 1.0),
                                                    ),
                                                    Color32::WHITE,
                                                );
                                            }
                                        } else {
                                            p.text(
                                                trect.center(),
                                                egui::Align2::CENTER_CENTER,
                                                "▶",
                                                egui::FontId::proportional(26.0),
                                                theme.text3,
                                            );
                                        }

                                        if clip.duration > 0.0 {
                                            let dur = format_duration(clip.duration);
                                            let g = p.layout_no_wrap(
                                                dur,
                                                egui::FontId::proportional(11.0),
                                                Color32::WHITE,
                                            );
                                            let sz = g.size() + Vec2::new(10.0, 4.0);
                                            let r = egui::Rect::from_min_size(
                                                egui::pos2(
                                                    trect.max.x - sz.x - 8.0,
                                                    trect.max.y - sz.y - 8.0,
                                                ),
                                                sz,
                                            );
                                            p.rect_filled(
                                                r,
                                                CornerRadius::same(5),
                                                Color32::from_rgba_unmultiplied(10, 11, 14, 210),
                                            );
                                            p.galley(r.min + Vec2::new(5.0, 2.0), g, Color32::WHITE);
                                        }

                                        if tresp.clicked() {
                                            open_clip = Some(clip.clone());
                                        }

                                        egui::Frame::NONE
                                            .inner_margin(Margin::symmetric(10, 8))
                                            .show(ui, |ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&clip.title)
                                                            .size(13.5)
                                                            .strong()
                                                            .color(theme.text),
                                                    )
                                                    .truncate(),
                                                );
                                                ui.add_space(3.0);
                                                ui.horizontal(|ui| {
                                                    paint_avatar(
                                                        ui,
                                                        &clip.uploader_name,
                                                        &clip.uploader_color,
                                                        9.0,
                                                        false,
                                                    );
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "{} · {}",
                                                            clip.uploader_name,
                                                            format_relative_time(clip.created_at)
                                                        ))
                                                        .size(11.0)
                                                        .color(theme.text3),
                                                    );
                                                });
                                                ui.add_space(6.0);
                                                ui.horizontal(|ui| {
                                                    for emoji in QUICK_EMOJIS {
                                                        let found = clip
                                                            .reactions
                                                            .iter()
                                                            .find(|r| r.emoji == *emoji);
                                                        let count = found.map_or(0, |r| r.count);
                                                        let mine =
                                                            found.is_some_and(|r| r.reacted_by_me);
                                                        let lbl = if count > 0 {
                                                            format!("{emoji} {count}")
                                                        } else {
                                                            emoji.to_string()
                                                        };
                                                        let btn = egui::Button::new(
                                                            RichText::new(lbl).size(11.5).color(
                                                                if mine {
                                                                    theme.on_accent
                                                                } else {
                                                                    theme.text2
                                                                },
                                                            ),
                                                        )
                                                        .fill(if mine {
                                                            theme.accent
                                                        } else {
                                                            theme.surface2
                                                        })
                                                        .corner_radius(CornerRadius::same(12));
                                                        if ui.add(btn).clicked() {
                                                            react_action = Some((
                                                                clip.id.clone(),
                                                                emoji.to_string(),
                                                            ));
                                                        }
                                                    }
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            ui.label(
                                                                RichText::new(format!(
                                                                    "💬 {}",
                                                                    clip.comment_count
                                                                ))
                                                                .size(11.5)
                                                                .color(theme.text3),
                                                            );
                                                        },
                                                    );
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

    draw_squad_modals(app, ctx);
    draw_squad_clip_viewer_modal(app, ctx);
}

pub fn draw_auth_gate(app: &mut LiteClipApp, ui: &mut Ui) {
    let theme = app.theme;
    ui.add_space(28.0);
    ui.vertical_centered(|ui| {
        egui::Frame::NONE
            .fill(theme.surface)
            .stroke(Stroke::new(1.0_f32, theme.border2))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::same(24))
            .show(ui, |ui| {
                ui.set_width(400.0);
                ui.label(
                    RichText::new(if app.auth_register_mode {
                        "Create your LiteClip Account"
                    } else {
                        "Sign in to LiteClip"
                    })
                    .size(19.0)
                    .strong()
                    .color(theme.text),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Add friends by username, share clips & albums, and talk in voice.")
                        .size(12.5)
                        .color(theme.text3),
                );
                ui.add_space(8.0);

                // Clean connection status dot (no scary server setup needed!)
                ui.horizontal(|ui| {
                    match &app.server_health {
                        Some(Ok(h)) => {
                            ui.label(
                                RichText::new(format!(
                                    "● LiteClip Server online (v{})",
                                    h.version
                                ))
                                .size(11.5)
                                .color(theme.green),
                            );
                        }
                        Some(Err(_)) => {
                            ui.label(
                                RichText::new("● Server unreachable")
                                    .size(11.5)
                                    .color(theme.red),
                            );
                            if ui.add(subtle_button(&theme, "Retry")).clicked() {
                                app.check_server_health();
                            }
                        }
                        None => {
                            ui.label(
                                RichText::new("● Connecting to LiteClip Server...")
                                    .size(11.5)
                                    .color(theme.amber),
                            );
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let adv_lbl = if app.auth_show_advanced_server {
                            "Hide server"
                        } else {
                            "Custom server"
                        };
                        if ui
                            .add(egui::Button::new(RichText::new(adv_lbl).size(11.0).color(theme.text3)).frame(false))
                            .clicked()
                        {
                            app.auth_show_advanced_server = !app.auth_show_advanced_server;
                        }
                    });
                });

                if app.auth_show_advanced_server {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("URL:").size(12.0).color(theme.text2));
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut app.cfg.server_url)
                                .desired_width(245.0),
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

                ui.add_space(12.0);
                ui.label(RichText::new("Username").size(12.0).color(theme.text2));
                ui.add(
                    egui::TextEdit::singleline(&mut app.auth_username)
                        .hint_text("filip")
                        .desired_width(f32::INFINITY),
                );

                if app.auth_register_mode {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Display Name (optional)")
                            .size(12.0)
                            .color(theme.text2),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut app.auth_display_name)
                            .hint_text("Filip")
                            .desired_width(f32::INFINITY),
                    );
                }

                ui.add_space(6.0);
                ui.label(RichText::new("Password").size(12.0).color(theme.text2));
                let pw = ui.add(
                    egui::TextEdit::singleline(&mut app.auth_password)
                        .password(true)
                        .hint_text("••••••••")
                        .desired_width(f32::INFINITY),
                );
                let enter = pw.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));

                if let Some(ref err) = app.auth_error {
                    ui.add_space(6.0);
                    ui.label(RichText::new(err).size(12.0).color(theme.red));
                }

                ui.add_space(14.0);
                let submit_lbl = if app.auth_busy {
                    "Connecting..."
                } else if app.auth_register_mode {
                    "Create Account"
                } else {
                    "Sign In"
                };
                if (ui
                    .add_enabled(
                        !app.auth_busy,
                        primary_button(&theme, submit_lbl),
                    )
                    .clicked()
                    || enter)
                    && !app.auth_busy
                {
                    app.submit_auth();
                }

                ui.add_space(8.0);
                let toggle_lbl = if app.auth_register_mode {
                    "Already have an account? Sign in"
                } else {
                    "Need an account? Register on this server"
                };
                if ui
                    .add(egui::Button::new(RichText::new(toggle_lbl).color(theme.accent)).frame(false))
                    .clicked()
                {
                    app.auth_register_mode = !app.auth_register_mode;
                    app.auth_error = None;
                }
            });
    });
}

fn draw_squad_modals(app: &mut LiteClipApp, ctx: &egui::Context) {
    let theme = app.theme;

    if app.create_squad_open {
        let mut open = true;
        let mut submit = false;
        egui::Window::new("Create a Squad")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size([360.0, 140.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("Squad Name");
                let r = ui.add(
                    egui::TextEdit::singleline(&mut app.new_squad_name)
                        .hint_text("The Boys")
                        .desired_width(f32::INFINITY),
                );
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
                ui.add_space(10.0);
                if ui.add(primary_button(&theme, "Create Squad")).clicked() {
                    submit = true;
                }
            });
        app.create_squad_open = open;
        if submit {
            app.create_squad();
        }
    }

    if app.join_squad_open {
        let mut open = true;
        let mut submit = false;
        egui::Window::new("Join a Squad")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size([360.0, 140.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("Enter Invite Code");
                let r = ui.add(
                    egui::TextEdit::singleline(&mut app.join_invite_code)
                        .hint_text("ABCD-EFGH")
                        .desired_width(f32::INFINITY),
                );
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
                ui.add_space(10.0);
                if ui.add(primary_button(&theme, "Join Squad")).clicked() {
                    submit = true;
                }
            });
        app.join_squad_open = open;
        if submit {
            app.join_squad();
        }
    }

    if app.create_album_open {
        let mut open = true;
        let mut submit = false;
        egui::Window::new("Create Album")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size([380.0, 190.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("Album Name");
                ui.add(
                    egui::TextEdit::singleline(&mut app.new_album_name)
                        .hint_text("Best Clutches 2026")
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(6.0);
                ui.label("Description (optional)");
                ui.add(
                    egui::TextEdit::singleline(&mut app.new_album_desc)
                        .hint_text("Unbelievable plays")
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(10.0);
                if ui.add(primary_button(&theme, "Create Album")).clicked() {
                    submit = true;
                }
            });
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

        egui::Window::new("Add Friend to Squad")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size([380.0, 280.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("Add by Username");
                ui.horizontal(|ui| {
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut app.invite_member_username)
                            .hint_text("friend_username")
                            .desired_width(250.0),
                    );
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (ui.add(primary_button(&theme, "Add")).clicked() || enter)
                        && !app.invite_member_username.trim().is_empty()
                    {
                        add_username = Some(app.invite_member_username.trim().to_string());
                    }
                });

                if !invitable_friends.is_empty() {
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new("Or pick a Friend:")
                            .size(12.0)
                            .color(theme.text3),
                    );
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                        for f in &invitable_friends {
                            ui.horizontal(|ui| {
                                paint_avatar(
                                    ui,
                                    &f.user.display_name,
                                    &f.user.avatar_color,
                                    11.0,
                                    f.user.online,
                                );
                                ui.label(format!("{} (@{})", f.user.display_name, f.user.username));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.add(primary_button(&theme, "+ Add")).clicked() {
                                            add_username = Some(f.user.username.clone());
                                        }
                                    },
                                );
                            });
                            ui.add_space(4.0);
                        }
                    });
                }
            });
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

    egui::Window::new("Post Clip to Squad")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .fixed_size([440.0, 350.0])
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            if app.post_clip_modal.uploading {
                ui.label(
                    RichText::new(&app.post_clip_modal.stage)
                        .size(14.0)
                        .strong(),
                );
                ui.add_space(8.0);
                ui.add(egui::ProgressBar::new(app.post_clip_modal.progress).show_percentage());
                return;
            }

            ui.label("Title");
            ui.add(
                egui::TextEdit::singleline(&mut app.post_clip_modal.title)
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(6.0);

            ui.label("Game (optional)");
            ui.add(
                egui::TextEdit::singleline(&mut app.post_clip_modal.game)
                    .hint_text("Counter-Strike 2 / Minecraft / Valorant")
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(6.0);

            ui.label("Description (optional)");
            ui.add(
                egui::TextEdit::singleline(&mut app.post_clip_modal.description)
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(8.0);

            // Squad picker
            let squad_name = squads
                .iter()
                .find(|s| s.id == app.post_clip_modal.squad_id)
                .map(|s| s.name.clone())
                .unwrap_or_else(|| "Select Squad".into());
            ui.horizontal(|ui| {
                ui.label("Squad:");
                egui::ComboBox::from_id_salt("post_clip_squad")
                    .selected_text(squad_name)
                    .width(240.0)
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
                // Album picker
                let alb_label = app
                    .post_clip_modal
                    .album_id
                    .as_ref()
                    .and_then(|aid| d.albums.iter().find(|a| &a.id == aid))
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| "None (Squad feed only)".into());
                ui.horizontal(|ui| {
                    ui.label("Album:");
                    egui::ComboBox::from_id_salt("post_clip_album")
                        .selected_text(alb_label)
                        .width(240.0)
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

                // Optional auto-share into text channel
                let ch_label = app
                    .post_clip_modal
                    .post_channel_id
                    .as_ref()
                    .and_then(|cid| d.channels.iter().find(|c| &c.id == cid))
                    .map(|c| format!("#{}", c.name))
                    .unwrap_or_else(|| "Don't post to chat".into());
                ui.horizontal(|ui| {
                    ui.label("Chat:");
                    egui::ComboBox::from_id_salt("post_clip_chan")
                        .selected_text(ch_label)
                        .width(240.0)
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

            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui.add(primary_button(&theme, "Upload & Post")).clicked() {
                    upload_now = true;
                }
            });
        });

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

    egui::Window::new(&clip.title)
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_size([860.0, 620.0])
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            // Streamed video player canvas
            let (vrect, vresp) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 340.0), Sense::click());
            ui.painter()
                .rect_filled(vrect, CornerRadius::same(8), Color32::BLACK);
            if let Some(ref tex) = app.squad_video_tex {
                let ts = tex.size_vec2();
                if ts.x > 0.0 && ts.y > 0.0 {
                    let s = (vrect.width() / ts.x).min(vrect.height() / ts.y);
                    let dr = egui::Rect::from_center_size(vrect.center(), ts * s);
                    ui.painter().image(
                        tex.id(),
                        dr,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
            } else {
                ui.painter().text(
                    vrect.center(),
                    egui::Align2::CENTER_CENTER,
                    "Streaming from Mac mini...",
                    egui::FontId::proportional(14.0),
                    theme.text3,
                );
            }
            if vresp.clicked() {
                app.squad_player.toggle_play();
            }

            let dur = app.squad_player.duration_secs().max(clip.duration).max(0.1);
            let mut pos = app.squad_player.position_secs().clamp(0.0, dur);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let lbl = if app.squad_player.is_playing() { "⏸" } else { "▶" };
                if ui.add(subtle_button(&theme, lbl)).clicked() {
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
                ui.spacing_mut().slider_width = (ui.available_width() - 260.0).max(120.0);
                if ui
                    .add(egui::Slider::new(&mut pos, 0.0..=dur).show_value(false))
                    .changed()
                {
                    app.squad_player.seek(pos);
                }
                if ui.add(subtle_button(&theme, "Copy Watch Link")).clicked() {
                    let watch = app.client.absolute_url(&format!("/watch/{}", clip.id));
                    let _ = win32::copy_text_to_clipboard(&watch);
                    app.push_toast(format!("Copied: {watch}"), ToastKind::Success);
                }
                if can_delete && ui.add(danger_button(&theme, "Delete")).clicked() {
                    delete_clip = true;
                }
            });

            ui.add_space(6.0);
            // Reactions + Albums strip
            ui.horizontal_wrapped(|ui| {
                for emoji in QUICK_EMOJIS {
                    let found = clip.reactions.iter().find(|r| r.emoji == *emoji);
                    let count = found.map_or(0, |r| r.count);
                    let mine = found.is_some_and(|r| r.reacted_by_me);
                    let lbl = if count > 0 {
                        format!("{emoji} {count}")
                    } else {
                        emoji.to_string()
                    };
                    if ui
                        .add(if mine {
                            primary_button(&theme, &lbl)
                        } else {
                            subtle_button(&theme, &lbl)
                        })
                        .clicked()
                    {
                        react_emoji = Some(emoji.to_string());
                    }
                }

                if !albums.is_empty() {
                    ui.separator();
                    ui.label(RichText::new("Albums:").size(12.0).color(theme.text3));
                    for alb in &albums {
                        let mut in_alb = clip.album_ids.iter().any(|id| id == &alb.id);
                        if ui.checkbox(&mut in_alb, &alb.name).changed() {
                            toggle_album = Some((alb.id.clone(), in_alb));
                        }
                    }
                }
            });

            ui.separator();
            // Comments thread
            ui.label(
                RichText::new(format!("Comments ({})", app.squad_clip_comments.len()))
                    .size(13.0)
                    .strong(),
            );
            egui::ScrollArea::vertical()
                .max_height(130.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for cm in &app.squad_clip_comments {
                        ui.horizontal(|ui| {
                            paint_avatar(ui, &cm.display_name, &cm.avatar_color, 9.0, false);
                            ui.label(RichText::new(&cm.display_name).strong().size(12.0));
                            ui.label(RichText::new(&cm.content).size(12.5));
                            ui.label(
                                RichText::new(format_relative_time(cm.created_at))
                                    .size(10.5)
                                    .color(theme.text3),
                            );
                        });
                    }
                });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let r = ui.add(
                    egui::TextEdit::singleline(&mut app.comment_draft)
                        .hint_text("Write a comment...")
                        .desired_width(ui.available_width() - 80.0),
                );
                if ui.add(primary_button(&theme, "Post")).clicked()
                    || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    post_comment = true;
                }
            });
        });

    if !open {
        app.close_squad_clip();
        return;
    }
    if let Some(emoji) = react_emoji {
        toggle_reaction(app, clip.id.clone(), emoji);
    }
    if let Some((aid, add)) = toggle_album {
        let client = app.client.clone();
        let tx = app.tx.clone();
        let cid = clip.id.clone();
        let sid = clip.squad_id.clone();
        if let Some(ref mut vc) = app.viewing_squad_clip {
            if add {
                if !vc.album_ids.contains(&aid) {
                    vc.album_ids.push(aid.clone());
                }
            } else {
                vc.album_ids.retain(|x| x != &aid);
            }
        }
        app.rt.spawn(async move {
            let res = if add {
                client.add_clip_to_album(&aid, &cid).await
            } else {
                client.remove_clip_from_album(&aid, &cid).await
            };
            if let Err(e) = res {
                let _ = tx.send(AppEvent::Toast(e.to_string(), ToastKind::Error));
            } else if let Ok(d) = client.get_squad(&sid).await {
                let _ = tx.send(AppEvent::SquadDetailLoaded(Ok(d)));
            }
        });
    }
    if post_comment && !app.comment_draft.trim().is_empty() {
        let text = app.comment_draft.trim().to_string();
        app.comment_draft.clear();
        let client = app.client.clone();
        let tx = app.tx.clone();
        let cid = clip.id.clone();
        app.rt.spawn(async move {
            match client.post_comment(&cid, &text).await {
                Ok(_) => {
                    if let Ok(list) = client.list_comments(&cid).await {
                        let _ = tx.send(AppEvent::ClipCommentsLoaded(cid, Ok(list)));
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Toast(e.to_string(), ToastKind::Error));
                }
            }
        });
    }
    if delete_clip {
        app.close_squad_clip();
        let client = app.client.clone();
        let tx = app.tx.clone();
        let cid = clip.id.clone();
        let sid = clip.squad_id.clone();
        app.rt.spawn(async move {
            match client.delete_clip(&cid).await {
                Ok(()) => {
                    let _ = tx.send(AppEvent::Toast("Deleted squad clip".into(), ToastKind::Info));
                    if let Ok(clips) = client.list_clips(&sid, None, None).await {
                        let _ = tx.send(AppEvent::SquadClipsLoaded(sid, Ok(clips)));
                    }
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
            Ok(updated) => {
                let _ = tx.send(AppEvent::ClipReactionsUpdated(clip_id, updated));
            }
            Err(e) => {
                let _ = tx.send(AppEvent::Toast(e.to_string(), ToastKind::Error));
            }
        }
    });
}
