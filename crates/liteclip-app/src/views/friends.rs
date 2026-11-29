use egui::{Color32, CornerRadius, Margin, RichText, Stroke, Ui};
use liteclip_protocol::FriendStatus;

use crate::state::LiteClipApp;
use crate::theme::{card_frame, danger_button, paint_avatar, primary_button, subtle_button};

pub fn draw_friends_view(app: &mut LiteClipApp, ui: &mut Ui) {
    let theme = app.theme;

    if app.me.is_none() {
        crate::views::squads::draw_auth_gate(app, ui);
        return;
    }

    // Header
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Friends")
                .size(22.0)
                .strong()
                .color(theme.text),
        );
        if let Some(ref me) = app.me {
            egui::Frame::NONE
                .fill(theme.surface2)
                .stroke(Stroke::new(1.0_f32, theme.border))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(10, 3))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!("Your username: @{}", me.username))
                            .size(12.0)
                            .color(theme.text2),
                    );
                });
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(subtle_button(&theme, "Refresh")).clicked() {
                app.reload_friends();
            }
        });
    });

    ui.add_space(10.0);

    // Add Friend by Username card (with live autocomplete search!)
    let mut send_req_username: Option<String> = None;
    card_frame(&theme).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new("Add Friend by Username")
                .size(14.5)
                .strong()
                .color(theme.text),
        );
        ui.label(
            RichText::new("Type a friend's LiteClip username — no server setup or invite codes needed.")
                .size(12.0)
                .color(theme.text3),
        );
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut app.add_friend_input)
                    .hint_text("Enter username (e.g. filip)")
                    .desired_width(280.0),
            );
            if resp.changed() {
                let q = app.add_friend_input.trim().to_string();
                if q != app.last_user_search {
                    app.last_user_search = q.clone();
                    if q.is_empty() {
                        app.user_search_results.clear();
                    } else {
                        app.search_users(q);
                    }
                }
            }
            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui.add(primary_button(&theme, "+ Add Friend")).clicked() || enter)
                && !app.add_friend_input.trim().is_empty()
            {
                send_req_username = Some(app.add_friend_input.trim().to_string());
            }
        });

        // Live username search matches
        if !app.user_search_results.is_empty() {
            ui.add_space(8.0);
            ui.label(
                RichText::new("Matching users:")
                    .size(11.5)
                    .color(theme.text3),
            );
            ui.add_space(4.0);
            for u in app.user_search_results.clone() {
                let already = app.friends.iter().find(|f| f.user.id == u.id);
                egui::Frame::NONE
                    .fill(theme.surface2)
                    .stroke(Stroke::new(1.0_f32, theme.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            paint_avatar(ui, &u.display_name, &u.avatar_color, 12.0, u.online);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.label(RichText::new(&u.display_name).size(13.0).strong());
                                ui.label(
                                    RichText::new(format!("@{}", u.username))
                                        .size(11.0)
                                        .color(theme.text3),
                                );
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| match already.map(|f| f.status) {
                                    Some(FriendStatus::Accepted) => {
                                        ui.label(
                                            RichText::new("Already friends")
                                                .size(11.5)
                                                .color(theme.green),
                                        );
                                    }
                                    Some(FriendStatus::PendingOutgoing) => {
                                        ui.label(
                                            RichText::new("Request sent")
                                                .size(11.5)
                                                .color(theme.amber),
                                        );
                                    }
                                    Some(FriendStatus::PendingIncoming) => {
                                        if ui.add(primary_button(&theme, "Accept")).clicked() {
                                            send_req_username = Some(u.username.clone());
                                        }
                                    }
                                    None => {
                                        if ui.add(primary_button(&theme, "+ Add")).clicked() {
                                            send_req_username = Some(u.username.clone());
                                        }
                                    }
                                },
                            );
                        });
                    });
            }
        }
    });

    if let Some(username) = send_req_username {
        app.send_friend_request(username);
        app.add_friend_input.clear();
        app.last_user_search.clear();
        app.user_search_results.clear();
    }

    ui.add_space(12.0);

    let incoming: Vec<_> = app
        .friends
        .iter()
        .filter(|f| f.status == FriendStatus::PendingIncoming)
        .cloned()
        .collect();
    let mut accepted: Vec<_> = app
        .friends
        .iter()
        .filter(|f| f.status == FriendStatus::Accepted)
        .cloned()
        .collect();
    accepted.sort_by(|a, b| {
        b.user
            .online
            .cmp(&a.user.online)
            .then_with(|| a.user.display_name.to_lowercase().cmp(&b.user.display_name.to_lowercase()))
    });
    let outgoing: Vec<_> = app
        .friends
        .iter()
        .filter(|f| f.status == FriendStatus::PendingOutgoing)
        .cloned()
        .collect();

    let mut accept_uid: Option<String> = None;
    let mut remove_uid: Option<String> = None;
    let mut msg_username: Option<String> = None;
    let mut call_username: Option<String> = None;
    let mut squad_invite: Option<(String, String)> = None;
    let squads = app.squads.clone();

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // Incoming requests
            if !incoming.is_empty() {
                egui::Frame::NONE
                    .fill(Color32::from_rgb(24, 20, 26))
                    .stroke(Stroke::new(1.0_f32, theme.accent))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(format!("Incoming Friend Requests ({})", incoming.len()))
                                .size(14.0)
                                .strong()
                                .color(theme.text),
                        );
                        ui.add_space(6.0);
                        for f in &incoming {
                            ui.horizontal(|ui| {
                                paint_avatar(
                                    ui,
                                    &f.user.display_name,
                                    &f.user.avatar_color,
                                    13.0,
                                    f.user.online,
                                );
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    ui.label(
                                        RichText::new(&f.user.display_name)
                                            .size(13.5)
                                            .strong(),
                                    );
                                    ui.label(
                                        RichText::new(format!("@{}", f.user.username))
                                            .size(11.5)
                                            .color(theme.text3),
                                    );
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.add(danger_button(&theme, "Decline")).clicked() {
                                            remove_uid = Some(f.user.id.clone());
                                        }
                                        if ui.add(primary_button(&theme, "Accept")).clicked() {
                                            accept_uid = Some(f.user.id.clone());
                                        }
                                    },
                                );
                            });
                            ui.add_space(4.0);
                        }
                    });
                ui.add_space(10.0);
            }

            // Accepted Friends
            let online_n = accepted.iter().filter(|f| f.user.online).count();
            ui.label(
                RichText::new(format!(
                    "Friends — {} ({} online)",
                    accepted.len(),
                    online_n
                ))
                .size(14.0)
                .strong()
                .color(theme.text2),
            );
            ui.add_space(6.0);

            if accepted.is_empty() {
                card_frame(&theme).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(
                            "No friends added yet. Type a friend's username above to add them!",
                        )
                        .size(13.0)
                        .color(theme.text3),
                    );
                });
            } else {
                for f in &accepted {
                    egui::Frame::NONE
                        .fill(theme.surface)
                        .stroke(Stroke::new(1.0_f32, theme.border))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(12, 9))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                paint_avatar(
                                    ui,
                                    &f.user.display_name,
                                    &f.user.avatar_color,
                                    14.0,
                                    f.user.online,
                                );
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.label(
                                        RichText::new(&f.user.display_name)
                                            .size(13.5)
                                            .strong()
                                            .color(theme.text),
                                    );
                                    let status_txt = if f.user.online {
                                        format!("@{} · Online", f.user.username)
                                    } else {
                                        format!("@{} · Offline", f.user.username)
                                    };
                                    ui.label(
                                        RichText::new(status_txt).size(11.5).color(
                                            if f.user.online {
                                                theme.green
                                            } else {
                                                theme.text3
                                            },
                                        ),
                                    );
                                });

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.add(subtle_button(&theme, "Remove")).clicked() {
                                            remove_uid = Some(f.user.id.clone());
                                        }
                                        if !squads.is_empty() {
                                            ui.menu_button("+ Squad", |ui| {
                                                for sq in &squads {
                                                    if ui.button(&sq.name).clicked() {
                                                        squad_invite = Some((
                                                            sq.id.clone(),
                                                            f.user.username.clone(),
                                                        ));
                                                        ui.close_menu();
                                                    }
                                                }
                                            });
                                        }
                                        if ui
                                            .add(primary_button(&theme, "📞 Call"))
                                            .on_hover_text("Start a 1-on-1 Voice Call")
                                            .clicked()
                                        {
                                            call_username = Some(f.user.username.clone());
                                        }
                                        if ui
                                            .add(subtle_button(&theme, "💬 Message"))
                                            .clicked()
                                        {
                                            msg_username = Some(f.user.username.clone());
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(6.0);
                }
            }

            // Outgoing pending requests
            if !outgoing.is_empty() {
                ui.add_space(10.0);
                ui.label(
                    RichText::new(format!("Sent Requests ({})", outgoing.len()))
                        .size(13.0)
                        .strong()
                        .color(theme.text3),
                );
                ui.add_space(4.0);
                for f in &outgoing {
                    egui::Frame::NONE
                        .fill(theme.surface)
                        .stroke(Stroke::new(1.0_f32, theme.border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(12, 7))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                paint_avatar(
                                    ui,
                                    &f.user.display_name,
                                    &f.user.avatar_color,
                                    11.0,
                                    false,
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "{} (@{}) — Pending",
                                        f.user.display_name, f.user.username
                                    ))
                                    .size(12.5)
                                    .color(theme.text2),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.add(subtle_button(&theme, "Cancel")).clicked() {
                                            remove_uid = Some(f.user.id.clone());
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(4.0);
                }
            }
        });

    if let Some(uid) = accept_uid {
        app.accept_friend(uid);
    }
    if let Some(uid) = remove_uid {
        app.remove_friend(uid);
    }
    if let Some(uname) = msg_username {
        app.open_dm_with_friend(uname, false);
    }
    if let Some(uname) = call_username {
        app.open_dm_with_friend(uname, true);
    }
    if let Some((sid, uname)) = squad_invite {
        app.add_member_to_squad(sid, uname);
    }
}
