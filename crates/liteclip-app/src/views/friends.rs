use egui::{CornerRadius, Margin, RichText, Stroke, Ui};
use liteclip_core::win32;
use liteclip_protocol::FriendStatus;

use crate::icons::Icon;
use crate::state::{LiteClipApp, ToastKind};
use crate::theme::{
    card_frame, danger_button, ghost_button, icon_button, icon_label_button, paint_avatar_ex,
    primary_button, semibold, styled_input, subtle_button,
};

pub fn draw_friends_view(app: &mut LiteClipApp, ui: &mut Ui) {
    let theme = app.theme;

    if app.me.is_none() {
        crate::views::squads::draw_auth_gate(app, ui);
        return;
    }

    // Header
    ui.horizontal(|ui| {
        ui.label(semibold("Friends", 22.0, theme.text));
        ui.add_space(6.0);
        if let Some(ref me) = app.me {
            let uname = me.username.clone();
            let resp = ui.add(subtle_button(&theme, &format!("@{uname}")));
            if resp
                .on_hover_text("Click to copy your LiteClip username")
                .clicked()
            {
                let _ = win32::copy_text_to_clipboard(&uname);
                app.push_toast(format!("Copied @{uname}"), ToastKind::Success);
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icon_button(ui, &theme, Icon::Refresh, "Refresh friends").clicked() {
                app.reload_friends();
            }
        });
    });

    ui.add_space(14.0);

    // Add Friend search bar (single prominent CTA on this page)
    let mut send_req_username: Option<String> = None;
    card_frame(&theme).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(semibold("Add a Friend", 14.5, theme.text));
        ui.add_space(2.0);
        ui.label(
            RichText::new("Enter a friend's username to add them, message, or jump into voice.")
                .size(12.5)
                .color(theme.text3),
        );
        ui.add_space(10.0);

        ui.horizontal(|ui| {
            let resp = styled_input(
                ui,
                &theme,
                &mut app.add_friend_input,
                "Search by username...",
                false,
                320.0,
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
            if (ui.add(primary_button(&theme, "Add Friend")).clicked() || enter)
                && !app.add_friend_input.trim().is_empty()
            {
                send_req_username = Some(app.add_friend_input.trim().to_string());
            }
        });

        // Live username search results
        if !app.user_search_results.is_empty() {
            ui.add_space(10.0);
            for u in app.user_search_results.clone() {
                let already = app.friends.iter().find(|f| f.user.id == u.id);
                egui::Frame::NONE
                    .fill(theme.surface2)
                    .stroke(Stroke::new(1.0_f32, theme.border))
                    .corner_radius(CornerRadius::same(9))
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            paint_avatar_ex(
                                ui,
                                &u.display_name,
                                &u.avatar_color,
                                13.0,
                                false,
                                Some(u.online),
                            );
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.label(semibold(&u.display_name, 13.0, theme.text));
                                ui.label(
                                    RichText::new(format!("@{}", u.username))
                                        .size(11.5)
                                        .color(theme.text3),
                                );
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| match already.map(|f| f.status) {
                                    Some(FriendStatus::Accepted) => {
                                        ui.label(
                                            RichText::new("Friends")
                                                .size(12.0)
                                                .color(theme.green),
                                        );
                                    }
                                    Some(FriendStatus::PendingOutgoing) => {
                                        ui.label(
                                            RichText::new("Request sent")
                                                .size(12.0)
                                                .color(theme.amber),
                                        );
                                    }
                                    Some(FriendStatus::PendingIncoming) => {
                                        if ui.add(primary_button(&theme, "Accept")).clicked() {
                                            send_req_username = Some(u.username.clone());
                                        }
                                    }
                                    None => {
                                        if ui.add(subtle_button(&theme, "Send Request")).clicked() {
                                            send_req_username = Some(u.username.clone());
                                        }
                                    }
                                },
                            );
                        });
                    });
                ui.add_space(4.0);
            }
        }
    });

    if let Some(username) = send_req_username {
        app.send_friend_request(username);
        app.add_friend_input.clear();
        app.last_user_search.clear();
        app.user_search_results.clear();
    }

    ui.add_space(16.0);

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
        b.user.online.cmp(&a.user.online).then_with(|| {
            a.user
                .display_name
                .to_lowercase()
                .cmp(&b.user.display_name.to_lowercase())
        })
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
            // Incoming friend requests
            if !incoming.is_empty() {
                ui.label(semibold(
                    format!("Incoming Requests ({})", incoming.len()),
                    13.0,
                    theme.text2,
                ));
                ui.add_space(6.0);
                card_frame(&theme).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    for (idx, f) in incoming.iter().enumerate() {
                        if idx > 0 {
                            ui.separator();
                            ui.add_space(4.0);
                        }
                        ui.horizontal(|ui| {
                            paint_avatar_ex(
                                ui,
                                &f.user.display_name,
                                &f.user.avatar_color,
                                14.0,
                                false,
                                Some(f.user.online),
                            );
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.label(semibold(&f.user.display_name, 13.5, theme.text));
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
                    }
                });
                ui.add_space(16.0);
            }

            // Accepted Friends
            let online_n = accepted.iter().filter(|f| f.user.online).count();
            ui.label(semibold(
                format!("All Friends · {} ({} online)", accepted.len(), online_n),
                13.0,
                theme.text2,
            ));
            ui.add_space(8.0);

            if accepted.is_empty() {
                card_frame(&theme).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(
                            "No friends added yet. Search a username above to send a friend request.",
                        )
                        .size(13.0)
                        .color(theme.text3),
                    );
                });
            } else {
                card_frame(&theme).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    for (idx, f) in accepted.iter().enumerate() {
                        if idx > 0 {
                            ui.add_space(4.0);
                            let (sep, _) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 1.0),
                                egui::Sense::hover(),
                            );
                            ui.painter()
                                .rect_filled(sep, CornerRadius::ZERO, theme.border);
                            ui.add_space(6.0);
                        }
                        ui.horizontal(|ui| {
                            paint_avatar_ex(
                                ui,
                                &f.user.display_name,
                                &f.user.avatar_color,
                                15.0,
                                false,
                                Some(f.user.online),
                            );
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.label(semibold(&f.user.display_name, 13.5, theme.text));
                                let status_txt = if f.user.online {
                                    format!("@{} · Online", f.user.username)
                                } else {
                                    format!("@{} · Offline", f.user.username)
                                };
                                ui.label(
                                    RichText::new(status_txt).size(11.5).color(if f.user.online {
                                        theme.green
                                    } else {
                                        theme.text3
                                    }),
                                );
                            });

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if ui.add(ghost_button(&theme, "Remove")).clicked() {
                                        remove_uid = Some(f.user.id.clone());
                                    }
                                    if !squads.is_empty() {
                                        ui.menu_button("Invite to Squad", |ui| {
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
                                    if icon_label_button(ui, &theme, Icon::Phone, "Call", false)
                                        .on_hover_text("Start a 1-on-1 voice call")
                                        .clicked()
                                    {
                                        call_username = Some(f.user.username.clone());
                                    }
                                    if icon_label_button(ui, &theme, Icon::Message, "Message", false)
                                        .clicked()
                                    {
                                        msg_username = Some(f.user.username.clone());
                                    }
                                },
                            );
                        });
                    }
                });
            }

            // Outgoing pending requests
            if !outgoing.is_empty() {
                ui.add_space(16.0);
                ui.label(semibold(
                    format!("Sent Requests ({})", outgoing.len()),
                    13.0,
                    theme.text3,
                ));
                ui.add_space(6.0);
                card_frame(&theme).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    for (idx, f) in outgoing.iter().enumerate() {
                        if idx > 0 {
                            ui.add_space(6.0);
                        }
                        ui.horizontal(|ui| {
                            paint_avatar_ex(
                                ui,
                                &f.user.display_name,
                                &f.user.avatar_color,
                                11.5,
                                false,
                                None,
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{} (@{}) · Pending",
                                    f.user.display_name, f.user.username
                                ))
                                .size(12.5)
                                .color(theme.text2),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.add(ghost_button(&theme, "Cancel")).clicked() {
                                        remove_uid = Some(f.user.id.clone());
                                    }
                                },
                            );
                        });
                    }
                });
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
