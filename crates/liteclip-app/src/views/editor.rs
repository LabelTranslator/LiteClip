use std::sync::Arc;

use egui::{Color32, CornerRadius, Margin, RichText, Sense, Stroke, Ui, Vec2, vec2};
use liteclip_core::{ClipEntry, share, win32};

use crate::icons::{Icon, draw_icon, paint_icon};
use crate::state::{AppEvent, LiteClipApp, ToastKind};
use crate::theme::{
    card_frame, danger_button, format_bytes, format_duration_precise, icon_button,
    icon_label_button, primary_button, semibold, styled_input, subtle_button,
};

pub fn draw_editor_view(app: &mut LiteClipApp, ctx: &egui::Context, ui: &mut Ui) {
    let theme = app.theme;
    let Some(clip_id) = app.selected_clip_id.clone() else {
        return;
    };
    let Some(entry) = app.clips.iter().find(|c| c.id == clip_id).cloned() else {
        app.close_local_clip();
        return;
    };

    // Spacebar toggles play/pause when not typing in rename box
    if !app.renaming && ctx.input(|i| i.key_pressed(egui::Key::Space)) {
        app.player.toggle_play();
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        if app.fullscreen_player {
            app.fullscreen_player = false;
        } else if app.renaming {
            app.renaming = false;
        } else {
            app.close_local_clip();
            return;
        }
    }

    // Request continuous repaint while playing video (and fast poll until first frame arrives)
    if app.player.is_playing() {
        ctx.request_repaint();
    } else if app.video_tex.is_none() {
        ctx.request_repaint_after(std::time::Duration::from_millis(33));
    }

    let mut close_now = false;
    let mut do_rename: Option<String> = None;
    let mut do_delete = false;
    let mut do_post_squad = false;
    let mut do_discord = false;
    let mut do_link = false;
    let mut do_trim: Option<bool> = None; // Some(replace)

    // Top bar
    if !app.fullscreen_player {
        ui.horizontal(|ui| {
            if icon_label_button(ui, &theme, Icon::Back, "Back", false).clicked() {
                close_now = true;
            }
            ui.add_space(6.0);

            if app.renaming {
                let r = styled_input(ui, &theme, &mut app.rename_buf, "Clip title", false, 280.0);
                if ui.add(primary_button(&theme, "Save")).clicked()
                    || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    do_rename = Some(app.rename_buf.clone());
                }
                if ui.add(subtle_button(&theme, "Cancel")).clicked() {
                    app.renaming = false;
                    app.rename_buf = entry.title.clone();
                }
            } else {
                let title_resp = ui.add(
                    egui::Label::new(semibold(&entry.title, 18.0, theme.text))
                        .sense(Sense::click()),
                );
                if title_resp.clicked() {
                    app.renaming = true;
                    app.rename_buf = entry.title.clone();
                }
                title_resp.on_hover_text("Click to rename clip");

                let (sr, sresp) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
                let star_icon = if entry.favorite {
                    Icon::StarFilled
                } else {
                    Icon::StarOutline
                };
                let col = if entry.favorite {
                    theme.gold
                } else if sresp.hovered() {
                    theme.text
                } else {
                    theme.text3
                };
                paint_icon(
                    ui.painter(),
                    star_icon,
                    egui::Rect::from_center_size(sr.center(), vec2(15.0, 15.0)),
                    col,
                );
                if sresp
                    .on_hover_text(if entry.favorite {
                        "Remove from Favorites"
                    } else {
                        "Add to Favorites"
                    })
                    .clicked()
                {
                    let _ = app
                        .library
                        .set_favorite(&app.cfg, &entry.id, !entry.favorite);
                    app.refresh_clips();
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if ui.add(danger_button(&theme, "Delete")).clicked() {
                    do_delete = true;
                }
                if ui.add(subtle_button(&theme, "Folder")).clicked() {
                    win32::show_in_folder(&entry.path);
                }
                if ui.add(subtle_button(&theme, "Get Link")).clicked() {
                    do_link = true;
                }
                if ui.add(subtle_button(&theme, "Copy for Discord")).clicked() {
                    do_discord = true;
                }
                if ui.add(primary_button(&theme, "Post to Squad")).clicked() {
                    do_post_squad = true;
                }
            });
        });

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let mut info_parts = Vec::new();
            if entry.width > 0 && entry.height > 0 {
                info_parts.push(format!("{}x{}", entry.width, entry.height));
            }
            if let Some(ref c) = entry.codec {
                info_parts.push(c.to_uppercase());
            }
            info_parts.push(format_bytes(entry.size));
            if let Some(ref g) = entry.game
                && !g.is_empty()
            {
                info_parts.push(g.clone());
            }
            ui.label(
                RichText::new(info_parts.join(" · "))
                    .size(11.5)
                    .color(theme.text3),
            );
            if let Some(ref link) = entry.link_url {
                ui.add_space(8.0);
                if icon_label_button(ui, &theme, Icon::Link, link, false).clicked() {
                    let _ = win32::copy_text_to_clipboard(link);
                    app.push_toast("Copied existing share link!", ToastKind::Success);
                }
            }
        });
        ui.add_space(10.0);
    }

    // Video canvas + transport bar
    let avail_h = ui.available_height();
    let video_h = if app.fullscreen_player {
        (avail_h - 50.0).max(240.0)
    } else {
        (avail_h * 0.50).clamp(220.0, 440.0)
    };
    let (vrect, vresp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), video_h), Sense::click());
    let vresp = vresp.on_hover_cursor(egui::CursorIcon::PointingHand);
    ui.painter()
        .rect_filled(vrect, CornerRadius::same(10), Color32::BLACK);

    if let Some(ref tex) = app.video_tex {
        let ts = tex.size_vec2();
        if ts.x > 0.0 && ts.y > 0.0 {
            let scale = (vrect.width() / ts.x).min(vrect.height() / ts.y);
            let draw_sz = ts * scale;
            let draw_rect = egui::Rect::from_center_size(vrect.center(), draw_sz);
            ui.painter().image(
                tex.id(),
                draw_rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
    } else {
        ui.painter().text(
            vrect.center(),
            egui::Align2::CENTER_CENTER,
            "Loading video frames...",
            egui::FontId::proportional(14.0),
            theme.text3,
        );
    }

    if vresp.clicked() {
        app.player.toggle_play();
    }
    if vresp.double_clicked() {
        app.fullscreen_player = !app.fullscreen_player;
    }

    // Playback transport controls
    ui.add_space(6.0);
    let dur = app.player.duration_secs().max(entry.duration).max(0.1);
    let mut pos = app.player.position_secs().clamp(0.0, dur);
    if app.trim_end <= 0.0 || app.trim_end > dur {
        app.trim_end = dur;
    }

    ui.horizontal(|ui| {
        let play_icon = if app.player.is_playing() {
            Icon::Pause
        } else {
            Icon::Play
        };
        let play_lbl = if app.player.is_playing() { "Pause" } else { "Play" };
        if icon_label_button(ui, &theme, play_icon, play_lbl, false).clicked() {
            app.player.toggle_play();
        }
        ui.label(
            RichText::new(format!(
                "{} / {}",
                format_duration_precise(pos),
                format_duration_precise(dur)
            ))
            .size(12.0)
            .color(theme.text2),
        );

        let slider_w = (ui.available_width() - 220.0).max(120.0);
        ui.spacing_mut().slider_width = slider_w;
        let scrub = ui.add(egui::Slider::new(&mut pos, 0.0..=dur).show_value(false));
        if scrub.changed() {
            app.player.seek(pos);
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }

        draw_icon(
            ui,
            if app.master_volume <= 0.01 {
                Icon::SpeakerOff
            } else {
                Icon::Speaker
            },
            14.0,
            theme.text2,
        );
        ui.spacing_mut().slider_width = 75.0;
        if ui
            .add(egui::Slider::new(&mut app.master_volume, 0.0..=1.0).show_value(false))
            .changed()
        {
            app.player.set_master_volume(app.master_volume);
        }

        let fs_lbl = if app.fullscreen_player { "Exit" } else { "Expand" };
        if icon_label_button(ui, &theme, Icon::Expand, fs_lbl, false).clicked() {
            app.fullscreen_player = !app.fullscreen_player;
        }
    });

    if !app.fullscreen_player {
        ui.add_space(10.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Filmstrip + Trim Timeline card
                card_frame(&theme).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Timeline & Trim")
                                .size(13.5)
                                .strong()
                                .color(theme.text),
                        );
                        ui.label(
                            RichText::new(format!(
                                "Selection: {} – {} ({})",
                                format_duration_precise(app.trim_start),
                                format_duration_precise(app.trim_end),
                                format_duration_precise((app.trim_end - app.trim_start).max(0.0))
                            ))
                            .size(12.0)
                            .color(theme.text2),
                        );

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let is_trimmed = app.trim_end - app.trim_start >= 0.5
                                && (app.trim_start > 0.05 || app.trim_end < dur - 0.05);
                            if ui
                                .add_enabled(is_trimmed, subtle_button(&theme, "Save Trimmed Copy"))
                                .clicked()
                            {
                                do_trim = Some(false);
                            }
                            if ui
                                .add_enabled(is_trimmed, primary_button(&theme, "Trim & Replace"))
                                .clicked()
                            {
                                do_trim = Some(true);
                            }
                            if is_trimmed && ui.add(subtle_button(&theme, "Reset")).clicked() {
                                app.trim_start = 0.0;
                                app.trim_end = dur;
                            }
                        });
                    });

                    ui.add_space(8.0);

                    // Interactive filmstrip bar with draggable trim handles & playhead
                    let strip_h = 54.0;
                    let (rect, resp) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), strip_h),
                        Sense::click_and_drag(),
                    );
                    let painter = ui.painter();
                    painter.rect_filled(rect, CornerRadius::same(6), theme.surface2);

                    if let Some(ref tl) = app.timeline
                        && let Some(ref sp) = tl.strip_path
                        && let Some(tex) = app.tex_cache.get_or_load_local(sp, &app.tx, ctx)
                    {
                        painter.image(
                            tex.id(),
                            rect,
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    } else if app.timeline_loading {
                        painter.text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "Generating filmstrip & audio waveforms...",
                            egui::FontId::proportional(12.0),
                            theme.text3,
                        );
                    }

                    let start_x = rect.min.x + (app.trim_start / dur) as f32 * rect.width();
                    let end_x = rect.min.x + (app.trim_end / dur) as f32 * rect.width();
                    let play_x = rect.min.x + (pos / dur) as f32 * rect.width();

                    // Dim excluded regions outside trim handles
                    if start_x > rect.min.x {
                        painter.rect_filled(
                            egui::Rect::from_min_max(rect.min, egui::pos2(start_x, rect.max.y)),
                            CornerRadius::ZERO,
                            Color32::from_rgba_unmultiplied(8, 9, 12, 175),
                        );
                    }
                    if end_x < rect.max.x {
                        painter.rect_filled(
                            egui::Rect::from_min_max(egui::pos2(end_x, rect.min.y), rect.max),
                            CornerRadius::ZERO,
                            Color32::from_rgba_unmultiplied(8, 9, 12, 175),
                        );
                    }

                    // Active trim frame & handles
                    let sel_rect = egui::Rect::from_min_max(
                        egui::pos2(start_x, rect.min.y),
                        egui::pos2(end_x, rect.max.y),
                    );
                    painter.rect_stroke(
                        sel_rect,
                        CornerRadius::same(4),
                        Stroke::new(2.0_f32, theme.accent),
                        egui::StrokeKind::Inside,
                    );
                    let handle_w = 8.0;
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(start_x - 2.0, rect.min.y),
                            egui::pos2(start_x + handle_w - 2.0, rect.max.y),
                        ),
                        CornerRadius::same(3),
                        theme.accent,
                    );
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(end_x - handle_w + 2.0, rect.min.y),
                            egui::pos2(end_x + 2.0, rect.max.y),
                        ),
                        CornerRadius::same(3),
                        theme.accent,
                    );

                    // Playhead line
                    painter.line_segment(
                        [egui::pos2(play_x, rect.min.y), egui::pos2(play_x, rect.max.y)],
                        Stroke::new(2.0_f32, Color32::WHITE),
                    );

                    // Handle dragging near start/end handles or seeking in between
                    if resp.dragged() || resp.clicked() {
                        if let Some(pointer) = resp.interact_pointer_pos() {
                            let frac = ((pointer.x - rect.min.x) / rect.width()).clamp(0.0, 1.0);
                            let sec = frac as f64 * dur;
                            if (pointer.x - start_x).abs() < 16.0 && resp.dragged() {
                                app.trim_start = sec.min((app.trim_end - 0.5).max(0.0));
                                app.player.seek(app.trim_start);
                            } else if (pointer.x - end_x).abs() < 16.0 && resp.dragged() {
                                app.trim_end = sec.max((app.trim_start + 0.5).min(dur));
                            } else {
                                app.player.seek(sec);
                            }
                        }
                    }

                    // Fine trim sliders underneath for exact control
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("In:").size(11.5).color(theme.text3));
                        ui.spacing_mut().slider_width = 140.0;
                        let mut s = app.trim_start;
                        if ui.add(egui::Slider::new(&mut s, 0.0..=(app.trim_end - 0.5).max(0.0)).suffix("s")).changed() {
                            app.trim_start = s;
                            app.player.seek(s);
                        }
                        ui.add_space(12.0);
                        ui.label(RichText::new("Out:").size(11.5).color(theme.text3));
                        let mut e = app.trim_end;
                        if ui.add(egui::Slider::new(&mut e, (app.trim_start + 0.5).min(dur)..=dur).suffix("s")).changed() {
                            app.trim_end = e;
                        }
                    });
                });

                ui.add_space(10.0);

                // Multi-Track Audio Waveforms & Live Mixer
                if let Some(ref tl) = app.timeline {
                    let kinds: Vec<&str> = tl.tracks.iter().map(|t| t.kind.as_str()).collect();
                    let (editable, _) = liteclip_core::editable_track_indices(&kinds);
                    if !editable.is_empty() {
                        let mut mix_changed = false;
                        card_frame(&theme).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("Audio Tracks & Live Mixer")
                                        .size(13.5)
                                        .strong()
                                        .color(theme.text),
                                );
                                ui.label(
                                    RichText::new("Changes apply live and are baked into Discord copies, Squad uploads, links & trims")
                                        .size(11.5)
                                        .color(theme.text3),
                                );
                            });
                            ui.add_space(8.0);

                            for (row_i, &track_idx) in editable.iter().enumerate() {
                                let Some(track) = tl.tracks.get(track_idx) else {
                                    continue;
                                };
                                let color = theme.track_color(&track.kind, row_i);
                                let mix_entry = app
                                    .track_mix
                                    .iter_mut()
                                    .find(|m| m.track == track_idx as i32);
                                let (mut muted, mut vol) = mix_entry
                                    .as_ref()
                                    .map(|m| (m.muted, m.volume as f32))
                                    .unwrap_or((false, 1.0));

                                egui::Frame::NONE
                                    .fill(theme.surface2)
                                    .stroke(Stroke::new(1.0_f32, theme.border))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(Margin::symmetric(10, 6))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            // Track badge + mute + volume
                                            ui.vertical(|ui| {
                                                ui.set_width(165.0);
                                                ui.horizontal(|ui| {
                                                    let (dot, _) = ui.allocate_exact_size(
                                                        Vec2::new(8.0, 8.0),
                                                        Sense::hover(),
                                                    );
                                                    ui.painter().circle_filled(
                                                        dot.center(),
                                                        4.0,
                                                        if muted { theme.text3 } else { color },
                                                    );
                                                    let display = track
                                                        .user
                                                        .as_deref()
                                                        .map(|u| format!("Voice: {u}"))
                                                        .unwrap_or_else(|| track.name.clone());
                                                    ui.label(
                                                        RichText::new(display)
                                                            .size(12.5)
                                                            .strong()
                                                            .color(if muted {
                                                                theme.text3
                                                            } else {
                                                                theme.text
                                                            }),
                                                    );
                                                });
                                                ui.horizontal(|ui| {
                                                    let m_icon = if muted {
                                                        Icon::SpeakerOff
                                                    } else {
                                                        Icon::Speaker
                                                    };
                                                    if icon_button(
                                                        ui,
                                                        &theme,
                                                        m_icon,
                                                        if muted { "Unmute track" } else { "Mute track" },
                                                    )
                                                    .clicked()
                                                    {
                                                        muted = !muted;
                                                        mix_changed = true;
                                                    }
                                                    ui.spacing_mut().slider_width = 95.0;
                                                    let mut pct = (vol * 100.0).round();
                                                    if ui
                                                        .add(
                                                            egui::Slider::new(&mut pct, 0.0..=200.0)
                                                                .suffix("%")
                                                                .step_by(5.0),
                                                        )
                                                        .changed()
                                                    {
                                                        vol = (pct / 100.0).clamp(0.0, 2.0);
                                                        mix_changed = true;
                                                    }
                                                });
                                            });

                                            // Waveform bar canvas
                                            let (wrect, wresp) = ui.allocate_exact_size(
                                                Vec2::new(ui.available_width().max(120.0), 38.0),
                                                Sense::click(),
                                            );
                                            let p = ui.painter();
                                            p.rect_filled(
                                                wrect,
                                                CornerRadius::same(4),
                                                theme.bg_side,
                                            );
                                            if !track.wave.is_empty() {
                                                let n = track.wave.len();
                                                let bar_w = (wrect.width() / n as f32).max(1.0);
                                                let bar_col = if muted {
                                                    theme.surface3
                                                } else {
                                                    color
                                                };
                                                let mid_y = wrect.center().y;
                                                for (i, &amp) in track.wave.iter().enumerate() {
                                                    let scaled = (amp * vol).clamp(0.04, 1.0);
                                                    let h = scaled * (wrect.height() - 4.0) * 0.5;
                                                    let x = wrect.min.x + i as f32 * bar_w;
                                                    p.rect_filled(
                                                        egui::Rect::from_min_max(
                                                            egui::pos2(x, mid_y - h),
                                                            egui::pos2(
                                                                (x + bar_w - 0.5).max(x + 0.5),
                                                                mid_y + h,
                                                            ),
                                                        ),
                                                        CornerRadius::ZERO,
                                                        bar_col,
                                                    );
                                                }
                                            }
                                            let px =
                                                wrect.min.x + (pos / dur) as f32 * wrect.width();
                                            p.line_segment(
                                                [
                                                    egui::pos2(px, wrect.min.y),
                                                    egui::pos2(px, wrect.max.y),
                                                ],
                                                Stroke::new(1.5_f32, Color32::WHITE),
                                            );
                                            if wresp.clicked()
                                                && let Some(ptr) = wresp.interact_pointer_pos()
                                            {
                                                let f = ((ptr.x - wrect.min.x) / wrect.width())
                                                    .clamp(0.0, 1.0);
                                                app.player.seek(f as f64 * dur);
                                            }
                                        });
                                    });
                                ui.add_space(4.0);

                                if let Some(m) =
                                    app.track_mix.iter_mut().find(|m| m.track == track_idx as i32)
                                {
                                    m.muted = muted;
                                    m.volume = vol as f64;
                                }
                                app.player.set_track_mix(track_idx, muted, vol);
                            }
                        });

                        if mix_changed {
                            let _ = app.library.set_audio_mix(
                                &app.cfg,
                                &entry.id,
                                app.track_mix.clone(),
                            );
                        }
                    }
                }
            });
    }

    if close_now {
        app.close_local_clip();
        return;
    }
    if let Some(new_title) = do_rename {
        app.player.close();
        match app.library.rename(&app.cfg, &entry.id, &new_title) {
            Ok(updated) => {
                app.renaming = false;
                app.push_toast("Renamed clip", ToastKind::Success);
                app.refresh_clips();
                app.open_local_clip(updated.id);
            }
            Err(e) => {
                app.push_toast(e.to_string(), ToastKind::Error);
                app.open_local_clip(entry.id);
            }
        }
        return;
    }
    if do_delete {
        app.close_local_clip();
        match app.library.delete(&app.cfg, &entry.id) {
            Ok(()) => {
                app.push_toast("Moved clip to Recycle Bin", ToastKind::Info);
                app.refresh_clips();
            }
            Err(e) => app.push_toast(format!("Delete failed: {e}"), ToastKind::Error),
        }
        return;
    }
    if do_post_squad {
        app.open_post_clip_modal(&entry, app.trim_start, app.trim_end);
    }
    if do_discord {
        let (s, e) = active_trim_range(app.trim_start, app.trim_end, dur);
        trigger_discord_copy(app, &entry, s, e);
    }
    if do_link {
        let (s, e) = active_trim_range(app.trim_start, app.trim_end, dur);
        trigger_share_link(app, &entry, s, e);
    }
    if let Some(replace) = do_trim {
        let Some(exe) = app.ffmpeg_exe.clone() else {
            app.push_toast("FFmpeg is missing.", ToastKind::Error);
            return;
        };
        if replace {
            app.player.close();
        }
        let cfg = app.cfg.clone();
        let enc = app.recorder.encoder(&cfg, Some(&exe));
        let lib = Arc::clone(&app.library);
        let id = entry.id.clone();
        let s = app.trim_start;
        let e = app.trim_end;
        let tx = app.tx.clone();
        app.busy_label = Some("Trimming clip...".into());
        app.busy_progress = 0.0;
        std::thread::spawn(move || {
            let tx_p = tx.clone();
            let res = share::trim(&cfg, &exe, enc.as_ref(), &lib, &id, s, e, replace, &move |p| {
                let _ = tx_p.send(AppEvent::BusyProgress("Trimming clip...".into(), p as f32));
            })
            .map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::TrimDone(res));
        });
    }
}

fn active_trim_range(start: f64, end: f64, dur: f64) -> (f64, f64) {
    if end - start >= 0.5 && (start > 0.05 || (dur > 0.0 && end < dur - 0.05)) {
        (start, end)
    } else {
        (0.0, 0.0)
    }
}

pub fn trigger_discord_copy(app: &mut LiteClipApp, entry: &ClipEntry, start: f64, end: f64) {
    let Some(exe) = app.ffmpeg_exe.clone() else {
        app.push_toast("FFmpeg is missing.", ToastKind::Error);
        return;
    };
    let cfg = app.cfg.clone();
    let enc = app.recorder.encoder(&cfg, Some(&exe));
    let info = app.library.info(&cfg, &entry.id).ok();
    let clip_path = entry.path.clone();
    let tx = app.tx.clone();
    app.busy_label = Some("Preparing Discord copy (<=10 MB)...".into());
    app.busy_progress = 0.0;

    std::thread::spawn(move || {
        let tx_p = tx.clone();
        let res = share::for_discord(
            &cfg,
            &exe,
            enc.as_ref(),
            &clip_path,
            info.as_ref(),
            start,
            end,
            &move |p| {
                let _ = tx_p.send(AppEvent::BusyProgress(
                    "Encoding for Discord...".into(),
                    p as f32,
                ));
            },
        )
        .map_err(|e| e.to_string());
        let _ = tx.send(AppEvent::DiscordCopyReady(res));
    });
}

pub fn trigger_share_link(app: &mut LiteClipApp, entry: &ClipEntry, start: f64, end: f64) {
    let Some(exe) = app.ffmpeg_exe.clone() else {
        app.push_toast("FFmpeg is missing.", ToastKind::Error);
        return;
    };
    let cfg = app.cfg.clone();
    let enc = app.recorder.encoder(&cfg, Some(&exe));
    let info = app.library.info(&cfg, &entry.id).ok();
    let clip_path = entry.path.clone();
    let expiry = cfg.link_expiry.clone();
    let clip_id = entry.id.clone();
    let tx = app.tx.clone();
    app.busy_label = Some("Creating share link...".into());
    app.busy_progress = 0.0;

    std::thread::spawn(move || {
        let tx_p = tx.clone();
        let res = share::get_link(
            &exe,
            enc.as_ref(),
            &clip_path,
            info.as_ref(),
            &expiry,
            start,
            end,
            move |stage, p| {
                let _ = tx_p.send(AppEvent::BusyProgress(format!("{stage}..."), p as f32));
            },
        )
        .map_err(|e| e.to_string());
        let _ = tx.send(AppEvent::ShareLinkReady(clip_id, res));
    });
}
