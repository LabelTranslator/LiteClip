use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use egui::{Color32, CornerRadius, Margin, RichText, Sense, Stroke, Ui, Vec2};
use liteclip_core::{ClipEntry, win32};

use crate::state::{AppEvent, LiteClipApp, NavTab, SortMode, ToastKind};
use crate::theme::{
    danger_button, format_bytes, format_duration, format_relative_time, primary_button,
    subtle_button,
};

pub fn draw_clips_view(app: &mut LiteClipApp, ctx: &egui::Context, ui: &mut Ui) {
    let theme = app.theme;

    // Handle drag-and-drop video imports directly onto the window
    let dropped: Vec<PathBuf> = ctx.input(|i| {
        i.raw
            .dropped_files
            .iter()
            .filter_map(|f| f.path.clone())
            .collect()
    });
    if !dropped.is_empty() {
        start_import_files(app, dropped);
    }

    let clips = app.filtered_clips();
    let title = if app.nav == NavTab::Favorites {
        "Favorites"
    } else {
        "Clips"
    };

    // Header toolbar
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(22.0).strong().color(theme.text));
        ui.label(
            RichText::new(format!("{} clips", clips.len()))
                .size(13.0)
                .color(theme.text3),
        );

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(subtle_button(&theme, "Import Medal")).clicked() {
                app.start_medal_scan();
            }
            if ui.add(primary_button(&theme, "+ Import Videos")).clicked()
                && let Some(files) = rfd::FileDialog::new()
                    .add_filter(
                        "Videos",
                        &["mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "ts"],
                    )
                    .pick_files()
            {
                start_import_files(app, files);
            }

            egui::ComboBox::from_id_salt("clips_sort")
                .selected_text(app.sort.label())
                .width(115.0)
                .show_ui(ui, |ui| {
                    for mode in [
                        SortMode::Newest,
                        SortMode::Oldest,
                        SortMode::Name,
                        SortMode::Largest,
                        SortMode::Longest,
                    ] {
                        ui.selectable_value(&mut app.sort, mode, mode.label());
                    }
                });

            ui.add(
                egui::TextEdit::singleline(&mut app.search)
                    .hint_text("Search clips or game...")
                    .desired_width(220.0),
            );
        });
    });

    ui.add_space(10.0);

    // Drag hover hint
    if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
        egui::Frame::NONE
            .fill(theme.accent_soft)
            .stroke(Stroke::new(1.5_f32, theme.accent))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                ui.centered_and_justified(|ui| {
                    ui.label(
                        RichText::new("Drop video files anywhere to import into LiteClip")
                            .size(14.0)
                            .strong()
                            .color(theme.text),
                    );
                });
            });
        ui.add_space(8.0);
    }

    if clips.is_empty() {
        ui.add_space(48.0);
        ui.vertical_centered(|ui| {
            let msg = if !app.search.trim().is_empty() {
                "No clips match your search."
            } else if app.nav == NavTab::Favorites {
                "No starred clips yet. Click the star on any clip to protect it from auto-cleanup."
            } else {
                "No clips yet. Press your hotkey while gaming (F8) or drop MP4 files here!"
            };
            ui.label(RichText::new(msg).size(15.0).color(theme.text2));
        });
    } else {
        // Responsive 16:9 clip card grid (virtualized via show_rows so 2,000+ clips stay instant & ultra-low RAM!)
        let avail_w = (ui.available_width() - 14.0).max(320.0);
        let spacing = 12.0;
        let min_card_w = 248.0;
        let cols = ((avail_w + spacing) / (min_card_w + spacing))
            .floor()
            .max(1.0) as usize;
        let card_w = ((avail_w - spacing * (cols as f32 - 1.0)) / cols as f32).floor();
        let thumb_h = (card_w * 9.0 / 16.0).floor();
        let footer_h = 56.0;
        let row_h = thumb_h + footer_h + spacing;
        let total_rows = clips.len().div_ceil(cols);

        let mut open_id: Option<String> = None;
        let mut fav_toggle: Option<(String, bool)> = None;
        let mut post_clip: Option<ClipEntry> = None;
        let mut discord_clip: Option<ClipEntry> = None;
        let mut link_clip: Option<ClipEntry> = None;
        let mut show_folder: Option<PathBuf> = None;
        let mut delete_id: Option<String> = None;

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, row_h, total_rows, |ui, row_range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for row_idx in row_range {
                    let start = row_idx * cols;
                    let end = (start + cols).min(clips.len());
                    let row = &clips[start..end];
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = spacing;
                        for clip in row {
                            let resp = egui::Frame::NONE
                                .fill(theme.surface)
                                .stroke(Stroke::new(1.0_f32, theme.border))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(Margin::same(0))
                                .show(ui, |ui| {
                                    ui.set_width(card_w);
                                    ui.set_min_height(thumb_h + footer_h);
                                    ui.set_max_height(thumb_h + footer_h);
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 0.0;

                                        // 16:9 Thumbnail box
                                        let (thumb_rect, thumb_resp) = ui.allocate_exact_size(
                                            Vec2::new(card_w, thumb_h),
                                            Sense::click(),
                                        );
                                        let painter = ui.painter();
                                        painter.rect_filled(
                                            thumb_rect,
                                            CornerRadius {
                                                nw: 10,
                                                ne: 10,
                                                sw: 0,
                                                se: 0,
                                            },
                                            theme.surface2,
                                        );

                                        if ui.is_rect_visible(thumb_rect)
                                            && let Some(ref tp) = clip.thumb_path
                                            && let Some(tex) = app
                                                .tex_cache
                                                .get_or_load_local(tp, &app.tx, ctx)
                                        {
                                            let uv = egui::Rect::from_min_max(
                                                egui::pos2(0.0, 0.0),
                                                egui::pos2(1.0, 1.0),
                                            );
                                            painter.image(tex.id(), thumb_rect, uv, Color32::WHITE);
                                        } else {
                                            painter.text(
                                                thumb_rect.center(),
                                                egui::Align2::CENTER_CENTER,
                                                "▶",
                                                egui::FontId::proportional(24.0),
                                                theme.text3,
                                            );
                                        }

                                        if thumb_resp.hovered() {
                                            painter.rect_filled(
                                                thumb_rect,
                                                CornerRadius::ZERO,
                                                Color32::from_rgba_unmultiplied(0, 0, 0, 48),
                                            );
                                        }

                                        // Resolution badge top-left
                                        if clip.height > 0 {
                                            let res_badge = format!("{}p", clip.height);
                                            let pos = thumb_rect.min + Vec2::new(8.0, 8.0);
                                            let galley = painter.layout_no_wrap(
                                                res_badge,
                                                egui::FontId::proportional(10.5),
                                                Color32::WHITE,
                                            );
                                            let bg_r = egui::Rect::from_min_size(
                                                pos,
                                                galley.size() + Vec2::new(10.0, 4.0),
                                            );
                                            painter.rect_filled(
                                                bg_r,
                                                CornerRadius::same(5),
                                                Color32::from_rgba_unmultiplied(10, 11, 14, 195),
                                            );
                                            painter.galley(
                                                pos + Vec2::new(5.0, 2.0),
                                                galley,
                                                Color32::WHITE,
                                            );
                                        }

                                        // Duration badge bottom-right
                                        if clip.duration > 0.0 {
                                            let dur = format_duration(clip.duration);
                                            let galley = painter.layout_no_wrap(
                                                dur,
                                                egui::FontId::proportional(11.0),
                                                Color32::WHITE,
                                            );
                                            let sz = galley.size() + Vec2::new(10.0, 4.0);
                                            let bg_r = egui::Rect::from_min_size(
                                                egui::pos2(
                                                    thumb_rect.max.x - sz.x - 8.0,
                                                    thumb_rect.max.y - sz.y - 8.0,
                                                ),
                                                sz,
                                            );
                                            painter.rect_filled(
                                                bg_r,
                                                CornerRadius::same(5),
                                                Color32::from_rgba_unmultiplied(10, 11, 14, 210),
                                            );
                                            painter.galley(
                                                bg_r.min + Vec2::new(5.0, 2.0),
                                                galley,
                                                Color32::WHITE,
                                            );
                                        }

                                        if thumb_resp.clicked() {
                                            open_id = Some(clip.id.clone());
                                        }

                                        // Card footer
                                        egui::Frame::NONE
                                            .inner_margin(Margin::symmetric(10, 8))
                                            .show(ui, |ui| {
                                                ui.horizontal(|ui| {
                                                    let max_title_w = (card_w - 52.0).max(80.0);
                                                    ui.add_sized(
                                                        [max_title_w, 18.0],
                                                        egui::Label::new(
                                                            RichText::new(&clip.title)
                                                                .size(13.0)
                                                                .strong()
                                                                .color(theme.text),
                                                        )
                                                        .truncate(),
                                                    );
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            let star =
                                                                if clip.favorite { "★" } else { "☆" };
                                                            let col = if clip.favorite {
                                                                theme.gold
                                                            } else {
                                                                theme.text3
                                                            };
                                                            if ui
                                                                .add(
                                                                    egui::Button::new(
                                                                        RichText::new(star)
                                                                            .size(15.0)
                                                                            .color(col),
                                                                    )
                                                                    .frame(false),
                                                                )
                                                                .clicked()
                                                            {
                                                                fav_toggle = Some((
                                                                    clip.id.clone(),
                                                                    !clip.favorite,
                                                                ));
                                                            }
                                                        },
                                                    );
                                                });
                                                ui.add_space(2.0);
                                                ui.horizontal(|ui| {
                                                    let mut meta = format_relative_time(clip.created);
                                                    if let Some(ref g) = clip.game
                                                        && !g.is_empty()
                                                    {
                                                        meta = format!("{g} · {meta}");
                                                    }
                                                    ui.label(
                                                        RichText::new(meta)
                                                            .size(11.0)
                                                            .color(theme.text3),
                                                    );
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            ui.label(
                                                                RichText::new(format_bytes(
                                                                    clip.size,
                                                                ))
                                                                .size(11.0)
                                                                .color(theme.text3),
                                                            );
                                                        },
                                                    );
                                                });
                                            });
                                    });
                                })
                                .response;

                            resp.context_menu(|ui| {
                                if ui.button("Open & Edit").clicked() {
                                    open_id = Some(clip.id.clone());
                                    ui.close_menu();
                                }
                                if ui.button("Post to Squad / Album").clicked() {
                                    post_clip = Some(clip.clone());
                                    ui.close_menu();
                                }
                                if ui.button("Copy for Discord (<=10 MB)").clicked() {
                                    discord_clip = Some(clip.clone());
                                    ui.close_menu();
                                }
                                if ui.button("Get Share Link").clicked() {
                                    link_clip = Some(clip.clone());
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button("Show in Folder").clicked() {
                                    show_folder = Some(clip.path.clone());
                                    ui.close_menu();
                                }
                                if ui
                                    .button(
                                        RichText::new("Delete to Recycle Bin").color(theme.red),
                                    )
                                    .clicked()
                                {
                                    delete_id = Some(clip.id.clone());
                                    ui.close_menu();
                                }
                            });
                        }
                    });
                    ui.add_space(spacing);
                }
            });

        if let Some(id) = open_id {
            app.open_local_clip(id);
        }
        if let Some((id, fav)) = fav_toggle {
            let _ = app.library.set_favorite(&app.cfg, &id, fav);
            app.refresh_clips();
        }
        if let Some(c) = post_clip {
            app.open_post_clip_modal(&c, 0.0, 0.0);
        }
        if let Some(c) = discord_clip {
            crate::views::editor::trigger_discord_copy(app, &c, 0.0, 0.0);
        }
        if let Some(c) = link_clip {
            crate::views::editor::trigger_share_link(app, &c, 0.0, 0.0);
        }
        if let Some(p) = show_folder {
            win32::show_in_folder(&p);
        }
        if let Some(id) = delete_id {
            match app.library.delete(&app.cfg, &id) {
                Ok(()) => {
                    app.push_toast("Moved clip to Recycle Bin", ToastKind::Info);
                    app.refresh_clips();
                }
                Err(e) => app.push_toast(format!("Delete failed: {e}"), ToastKind::Error),
            }
        }
    }

    draw_medal_modal(app, ctx);
}

fn start_import_files(app: &mut LiteClipApp, paths: Vec<PathBuf>) {
    let Some(exe) = app.ffmpeg_exe.clone() else {
        app.push_toast("FFmpeg is required to import videos.", ToastKind::Error);
        return;
    };
    let cfg = app.cfg.clone();
    let enc = app.recorder.encoder(&cfg, Some(&exe));
    let lib = Arc::clone(&app.library);
    let tx = app.tx.clone();
    app.busy_label = Some("Importing videos...".into());
    app.busy_progress = 0.0;

    std::thread::spawn(move || {
        let tx_p = tx.clone();
        let res = lib
            .import_files(
                &cfg,
                &exe,
                enc.as_ref(),
                &paths,
                &move |idx: usize, total: usize, frac: f64| {
                    let overall = (idx as f32 + frac as f32) / total.max(1) as f32;
                    let _ = tx_p.send(AppEvent::BusyProgress(
                        format!("Importing video {} of {}...", idx + 1, total),
                        overall,
                    ));
                },
            )
            .map_err(|e| e.to_string());
        let _ = tx.send(AppEvent::ImportDone(res));
    });
}

fn draw_medal_modal(app: &mut LiteClipApp, ctx: &egui::Context) {
    if !app.medal_modal.open {
        return;
    }
    let theme = app.theme;
    let mut open = app.medal_modal.open;
    let mut start_import = false;
    let mut cancel_import = false;

    egui::Window::new("Import from Medal.tv")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .fixed_size([460.0, 290.0])
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            if app.medal_modal.scanning {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Scanning Medal database and clips folder...");
                });
            } else if app.medal_modal.running {
                ui.label(
                    RichText::new(&app.medal_modal.status_text)
                        .size(13.5)
                        .strong(),
                );
                ui.add_space(8.0);
                let frac = (app.medal_modal.progress.max(0) as f32 / 100.0).clamp(0.0, 1.0);
                ui.add(egui::ProgressBar::new(frac).show_percentage());
                ui.add_space(12.0);
                if ui.add(danger_button(&theme, "Stop Import")).clicked() {
                    cancel_import = true;
                }
            } else if let Some(ref res) = app.medal_modal.result {
                ui.label(
                    RichText::new(format!(
                        "Done! Imported {} clip(s) ({} compressed, {} skipped, saved {}).",
                        res.imported,
                        res.compressed,
                        res.skipped,
                        format_bytes(res.saved_bytes)
                    ))
                    .size(13.5)
                    .color(theme.green),
                );
                if let Some(ref err) = res.error {
                    ui.label(RichText::new(err).color(theme.red));
                }
            } else if app.medal_modal.clips.is_empty() {
                ui.label(
                    RichText::new("No unimported Medal.tv clips were found on this PC.")
                        .color(theme.text2),
                );
                if let Some(ref folder) = app.medal_modal.folder {
                    ui.label(
                        RichText::new(format!("Checked: {}", folder.display()))
                            .size(11.5)
                            .color(theme.text3),
                    );
                }
            } else {
                let total_bytes: u64 = app.medal_modal.clips.iter().map(|c| c.bytes).sum();
                let unnamed = app.medal_modal.clips.iter().filter(|c| !c.named).count();
                ui.label(
                    RichText::new(format!(
                        "Found {} Medal clip(s) ({})",
                        app.medal_modal.clips.len(),
                        format_bytes(total_bytes)
                    ))
                    .size(14.0)
                    .strong(),
                );
                if let Some(ref folder) = app.medal_modal.folder {
                    ui.label(
                        RichText::new(format!("Folder: {}", folder.display()))
                            .size(11.5)
                            .color(theme.text3),
                    );
                }
                ui.add_space(10.0);
                ui.checkbox(
                    &mut app.medal_modal.compress,
                    format!(
                        "Compress {unnamed} unnamed clip(s) to 720p HEVC (keeps named/starred clips full quality)"
                    ),
                );
                ui.checkbox(
                    &mut app.medal_modal.move_files,
                    "Move files instead of copying (frees Medal disk space)",
                );
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(primary_button(&theme, "Start Import"))
                        .clicked()
                    {
                        start_import = true;
                    }
                });
            }
        });

    if cancel_import {
        app.medal_modal.cancel.store(true, Ordering::SeqCst);
    }
    if start_import {
        app.start_medal_import();
    }
    if !app.medal_modal.running {
        app.medal_modal.open = open;
    }
}
