use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use egui::{
    Color32, CornerRadius, FontFamily, FontId, Margin, RichText, Sense, Stroke, StrokeKind, Ui,
    Vec2, pos2, vec2,
};
use liteclip_core::{ClipEntry, win32};

use crate::icons::{Icon, paint_icon};
use crate::state::{AppEvent, LiteClipApp, NavTab, SortMode, ToastKind};
use crate::theme::{
    SEMIBOLD_FAMILY, Theme, danger_button, draw_sheet, format_bytes, format_duration,
    format_relative_time, primary_button, search_input, semibold, subtle_button,
};

pub fn draw_clips_view(app: &mut LiteClipApp, ctx: &egui::Context, ui: &mut Ui) {
    let theme = app.theme;

    // Drag-and-drop video imports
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

    // Clean Apple-style toolbar header
    ui.horizontal(|ui| {
        ui.label(semibold(title, 22.0, theme.text));
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!("{}", clips.len()))
                .size(13.5)
                .color(theme.text3),
        );

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if ui.add(primary_button(&theme, "+ Import")).clicked()
                && let Some(files) = rfd::FileDialog::new()
                    .add_filter(
                        "Videos",
                        &["mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "ts"],
                    )
                    .pick_files()
            {
                start_import_files(app, files);
            }
            if ui.add(subtle_button(&theme, "Import Medal")).clicked() {
                app.start_medal_scan();
            }

            egui::ComboBox::from_id_salt("clips_sort")
                .selected_text(RichText::new(app.sort.label()).size(12.5))
                .width(116.0)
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

            search_input(ui, &theme, &mut app.search, "Search clips or game...", 220.0);
        });
    });

    ui.add_space(16.0);

    // Drag hover target
    if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
        egui::Frame::NONE
            .fill(theme.accent_soft)
            .stroke(Stroke::new(1.5_f32, theme.accent))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.centered_and_justified(|ui| {
                    ui.label(semibold(
                        "Drop video files anywhere to import into LiteClip",
                        14.0,
                        theme.text,
                    ));
                });
            });
        ui.add_space(10.0);
    }

    if clips.is_empty() {
        ui.add_space(64.0);
        ui.vertical_centered(|ui| {
            let (icon_r, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
            paint_icon(
                ui.painter(),
                if app.nav == NavTab::Favorites {
                    Icon::StarOutline
                } else {
                    Icon::Clips
                },
                icon_r,
                theme.text3,
            );
            ui.add_space(10.0);
            let headline = if !app.search.trim().is_empty() {
                "No matching clips"
            } else if app.nav == NavTab::Favorites {
                "No favorite clips yet"
            } else {
                "No clips recorded yet"
            };
            let sub = if !app.search.trim().is_empty() {
                "Try clearing your search filter."
            } else if app.nav == NavTab::Favorites {
                "Star any clip to keep it protected from automatic cleanup."
            } else {
                "Press F8 while gaming to save the last 30 seconds, or drop MP4 files here."
            };
            ui.label(semibold(headline, 16.0, theme.text));
            ui.add_space(4.0);
            ui.label(RichText::new(sub).size(13.0).color(theme.text3));
        });
    } else {
        // Virtualized 16:9 responsive clip grid (smooth at 10,000+ clips)
        let avail_w = (ui.available_width() - 10.0).max(320.0);
        let spacing = 14.0;
        let min_card_w = 252.0;
        let cols = ((avail_w + spacing) / (min_card_w + spacing))
            .floor()
            .max(1.0) as usize;
        let card_w = ((avail_w - spacing * (cols as f32 - 1.0)) / cols as f32).floor();
        let thumb_h = (card_w * 9.0 / 16.0).floor();
        let footer_h = 58.0;
        let card_h = thumb_h + footer_h;
        let total_rows = clips.len().div_ceil(cols);

        let mut actions = ClipCardActions::default();

        ui.scope(|ui| {
            // Set item_spacing.y BEFORE show_rows so egui's virtualized row pitch
            // matches the rendered rows to the exact pixel with zero scroll drift.
            ui.spacing_mut().item_spacing.y = spacing;
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show_rows(ui, card_h, total_rows, |ui, row_range| {
                    for row_idx in row_range {
                        let start = row_idx * cols;
                        let end = (start + cols).min(clips.len());
                        let row = &clips[start..end];
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = spacing;
                            for clip in row {
                                let tex = clip.thumb_path.as_ref().and_then(|tp| {
                                    app.tex_cache.get_or_load_local(tp, &app.tx, ctx)
                                });
                                draw_clip_card(
                                    ui,
                                    &theme,
                                    clip,
                                    tex,
                                    card_w,
                                    thumb_h,
                                    footer_h,
                                    &mut actions,
                                );
                            }
                        });
                    }
                });
        });

        if let Some(id) = actions.open_id {
            app.open_local_clip(id);
        }
        if let Some((id, fav)) = actions.fav_toggle {
            let _ = app.library.set_favorite(&app.cfg, &id, fav);
            app.refresh_clips();
        }
        if let Some(c) = actions.post_clip {
            app.open_post_clip_modal(&c, 0.0, 0.0);
        }
        if let Some(c) = actions.discord_clip {
            crate::views::editor::trigger_discord_copy(app, &c, 0.0, 0.0);
        }
        if let Some(c) = actions.link_clip {
            crate::views::editor::trigger_share_link(app, &c, 0.0, 0.0);
        }
        if let Some(p) = actions.show_folder {
            win32::show_in_folder(&p);
        }
        if let Some(id) = actions.delete_id {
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

#[derive(Default)]
struct ClipCardActions {
    open_id: Option<String>,
    fav_toggle: Option<(String, bool)>,
    post_clip: Option<ClipEntry>,
    discord_clip: Option<ClipEntry>,
    link_clip: Option<ClipEntry>,
    show_folder: Option<PathBuf>,
    delete_id: Option<String>,
}

fn layout_truncated(
    painter: &egui::Painter,
    text: String,
    font_id: FontId,
    color: Color32,
    max_width: f32,
) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text, font_id, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_width.max(12.0));
    painter.layout_job(job)
}

#[allow(clippy::too_many_arguments)]
fn draw_clip_card(
    ui: &mut Ui,
    theme: &Theme,
    clip: &ClipEntry,
    thumb_tex: Option<&egui::TextureHandle>,
    card_w: f32,
    thumb_h: f32,
    footer_h: f32,
    actions: &mut ClipCardActions,
) {
    ui.push_id(&clip.id, |ui| {
        let card_h = thumb_h + footer_h;

        // Allocate the whole card FIRST with Sense::click(). Because card_resp already
        // carries Sense::click(), calling card_resp.context_menu(...) hits egui's
        // Response::interact early-out and will NOT register an overlapping widget on top
        // of the star button allocated below.
        let (card_rect, card_resp) =
            ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::click());
        let thumb_rect = egui::Rect::from_min_size(card_rect.min, Vec2::new(card_w, thumb_h));
        let footer_top = thumb_rect.max.y;
        let star_rect = egui::Rect::from_min_size(
            pos2(card_rect.max.x - 10.0 - 22.0, footer_top + 7.0),
            vec2(22.0, 22.0),
        );

        // Register the star button AFTER card_resp so it takes hit-test priority inside star_rect.
        let sresp = ui
            .interact(star_rect, ui.id().with("fav"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);

        if card_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        if sresp.clicked() {
            actions.fav_toggle = Some((clip.id.clone(), !clip.favorite));
        } else if card_resp.clicked() {
            actions.open_id = Some(clip.id.clone());
        }

        card_resp.context_menu(|ui| {
            if ui.button("Open & Edit").clicked() {
                actions.open_id = Some(clip.id.clone());
                ui.close_menu();
            }
            if ui.button("Post to Squad").clicked() {
                actions.post_clip = Some(clip.clone());
                ui.close_menu();
            }
            if ui.button("Copy for Discord").clicked() {
                actions.discord_clip = Some(clip.clone());
                ui.close_menu();
            }
            if ui.button("Get Share Link").clicked() {
                actions.link_clip = Some(clip.clone());
                ui.close_menu();
            }
            ui.separator();
            if ui.button("Show in Folder").clicked() {
                actions.show_folder = Some(clip.path.clone());
                ui.close_menu();
            }
            if ui
                .button(RichText::new("Move to Recycle Bin").color(theme.red))
                .clicked()
            {
                actions.delete_id = Some(clip.id.clone());
                ui.close_menu();
            }
        });

        if !ui.is_rect_visible(card_rect) {
            return;
        }

        let painter = ui.painter();
        let card_hovered = card_resp.hovered() || sresp.hovered();
        let top_r = CornerRadius {
            nw: 12,
            ne: 12,
            sw: 0,
            se: 0,
        };

        // Card surface background
        painter.rect_filled(card_rect, CornerRadius::same(12), theme.surface);

        // 16:9 Thumbnail
        painter.rect_filled(thumb_rect, top_r, theme.bg_side);
        if let Some(tex) = thumb_tex {
            let uv = egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            painter.image(tex.id(), thumb_rect, uv, Color32::WHITE);
        } else {
            let ic = egui::Rect::from_center_size(thumb_rect.center(), vec2(26.0, 26.0));
            paint_icon(painter, Icon::Play, ic, theme.text3);
        }

        if card_resp.hovered() {
            painter.rect_filled(
                thumb_rect,
                top_r,
                Color32::from_rgba_unmultiplied(0, 0, 0, 52),
            );
            let play_bg = egui::Rect::from_center_size(thumb_rect.center(), vec2(38.0, 38.0));
            painter.circle_filled(
                play_bg.center(),
                19.0,
                Color32::from_rgba_unmultiplied(15, 16, 20, 200),
            );
            paint_icon(
                painter,
                Icon::Play,
                egui::Rect::from_center_size(
                    play_bg.center() + vec2(1.5, 0.0),
                    vec2(16.0, 16.0),
                ),
                Color32::WHITE,
            );
        }

        // Resolution badge top-left
        if clip.height > 0 {
            let res_badge = format!("{}p", clip.height);
            let pos = thumb_rect.min + vec2(8.0, 8.0);
            let galley =
                painter.layout_no_wrap(res_badge, FontId::proportional(10.5), Color32::WHITE);
            let bg_r = egui::Rect::from_min_size(pos, galley.size() + vec2(10.0, 4.0));
            painter.rect_filled(
                bg_r,
                CornerRadius::same(6),
                Color32::from_rgba_unmultiplied(10, 11, 14, 185),
            );
            painter.galley(pos + vec2(5.0, 2.0), galley, Color32::WHITE);
        }

        // Duration badge bottom-right
        if clip.duration > 0.0 {
            let dur = format_duration(clip.duration);
            let galley = painter.layout_no_wrap(dur, FontId::proportional(11.0), Color32::WHITE);
            let sz = galley.size() + vec2(10.0, 4.0);
            let bg_r = egui::Rect::from_min_size(
                pos2(
                    thumb_rect.max.x - sz.x - 8.0,
                    thumb_rect.max.y - sz.y - 8.0,
                ),
                sz,
            );
            painter.rect_filled(
                bg_r,
                CornerRadius::same(6),
                Color32::from_rgba_unmultiplied(10, 11, 14, 200),
            );
            painter.galley(bg_r.min + vec2(5.0, 2.0), galley, Color32::WHITE);
        }

        // Footer: title + favorite star
        let pad_x = 12.0;
        let max_title_w = (card_w - pad_x - 38.0).max(60.0);
        let title_galley = layout_truncated(
            painter,
            clip.title.clone(),
            FontId::new(13.0, FontFamily::Name(SEMIBOLD_FAMILY.into())),
            theme.text,
            max_title_w,
        );
        painter.galley(
            pos2(card_rect.min.x + pad_x, footer_top + 10.0),
            title_galley,
            theme.text,
        );

        let star_icon = if clip.favorite {
            Icon::StarFilled
        } else {
            Icon::StarOutline
        };
        let star_col = if clip.favorite {
            theme.gold
        } else if sresp.hovered() {
            theme.text
        } else {
            theme.text3
        };
        paint_icon(
            painter,
            star_icon,
            egui::Rect::from_center_size(star_rect.center(), vec2(14.0, 14.0)),
            star_col,
        );

        // Footer: game · relative time (left) and file size (right)
        let size_galley = painter.layout_no_wrap(
            format_bytes(clip.size),
            FontId::proportional(11.0),
            theme.text3,
        );
        let size_w = size_galley.size().x;
        let meta_y = footer_top + 34.0;
        painter.galley(
            pos2(card_rect.max.x - pad_x - size_w, meta_y),
            size_galley,
            theme.text3,
        );

        let mut meta = format_relative_time(clip.created);
        if let Some(ref g) = clip.game
            && !g.is_empty()
        {
            meta = format!("{g} · {meta}");
        }
        let max_meta_w = (card_w - pad_x * 2.0 - size_w - 8.0).max(40.0);
        let meta_galley = layout_truncated(
            painter,
            meta,
            FontId::proportional(11.0),
            theme.text3,
            max_meta_w,
        );
        painter.galley(
            pos2(card_rect.min.x + pad_x, meta_y),
            meta_galley,
            theme.text3,
        );

        // Crisp card border drawn last so corners stay sharp over thumbnails
        let border_col = if card_hovered {
            theme.border2
        } else {
            theme.border
        };
        painter.rect_stroke(
            card_rect,
            CornerRadius::same(12),
            Stroke::new(1.0_f32, border_col),
            StrokeKind::Inside,
        );
    });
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

    draw_sheet(
        ctx,
        &theme,
        "medal_import",
        "Import from Medal.tv",
        460.0,
        &mut open,
        |ui, close| {
            if app.medal_modal.scanning {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new("Scanning Medal database and clips folder...")
                            .color(theme.text2),
                    );
                });
            } else if app.medal_modal.running {
                ui.label(semibold(&app.medal_modal.status_text, 13.5, theme.text));
                ui.add_space(10.0);
                let frac = (app.medal_modal.progress.max(0) as f32 / 100.0).clamp(0.0, 1.0);
                ui.add(egui::ProgressBar::new(frac).show_percentage());
                ui.add_space(14.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(danger_button(&theme, "Stop Import")).clicked() {
                        cancel_import = true;
                    }
                });
            } else if let Some(ref res) = app.medal_modal.result {
                ui.label(
                    RichText::new(format!(
                        "Imported {} clip(s) ({} compressed, {} skipped, saved {}).",
                        res.imported,
                        res.compressed,
                        res.skipped,
                        format_bytes(res.saved_bytes)
                    ))
                    .size(13.5)
                    .color(theme.green),
                );
                if let Some(ref err) = res.error {
                    ui.add_space(6.0);
                    ui.label(RichText::new(err).color(theme.red));
                }
                ui.add_space(16.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(primary_button(&theme, "Done")).clicked() {
                        *close = true;
                    }
                });
            } else if app.medal_modal.clips.is_empty() {
                ui.label(
                    RichText::new("No unimported Medal.tv clips were found on this PC.")
                        .size(13.5)
                        .color(theme.text2),
                );
                if let Some(ref folder) = app.medal_modal.folder {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("Checked: {}", folder.display()))
                            .size(11.5)
                            .color(theme.text3),
                    );
                }
                ui.add_space(16.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(subtle_button(&theme, "Close")).clicked() {
                        *close = true;
                    }
                });
            } else {
                let total_bytes: u64 = app.medal_modal.clips.iter().map(|c| c.bytes).sum();
                let unnamed = app.medal_modal.clips.iter().filter(|c| !c.named).count();
                ui.label(semibold(
                    format!(
                        "Found {} Medal clip(s) ({})",
                        app.medal_modal.clips.len(),
                        format_bytes(total_bytes)
                    ),
                    14.0,
                    theme.text,
                ));
                if let Some(ref folder) = app.medal_modal.folder {
                    ui.label(
                        RichText::new(folder.display().to_string())
                            .size(11.5)
                            .color(theme.text3),
                    );
                }
                ui.add_space(12.0);
                ui.checkbox(
                    &mut app.medal_modal.compress,
                    format!(
                        "Compress {unnamed} unnamed clip(s) to 720p HEVC (named/starred stay full quality)"
                    ),
                );
                ui.checkbox(
                    &mut app.medal_modal.move_files,
                    "Move files instead of copying (frees Medal disk space)",
                );
                ui.add_space(18.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(primary_button(&theme, "Start Import")).clicked() {
                        start_import = true;
                    }
                    if ui.add(subtle_button(&theme, "Cancel")).clicked() {
                        *close = true;
                    }
                });
            }
        },
    );

    if !app.medal_modal.running {
        app.medal_modal.open = open;
    }
    if cancel_import {
        app.medal_modal.cancel.store(true, Ordering::Relaxed);
    }
    if start_import {
        app.start_medal_import();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::install_fonts;

    fn sample_clip() -> ClipEntry {
        ClipEntry {
            id: "clip-1".into(),
            title: "Insane 1v4 Clutch on Dust2".into(),
            path: PathBuf::from("C:/clips/clip-1.mp4"),
            thumb_path: None,
            created: 1_700_000_000,
            size: 18_500_000,
            duration: 30.0,
            width: 1920,
            height: 1080,
            codec: Some("hevc".into()),
            favorite: false,
            source: "liteclip".into(),
            game: Some("Counter-Strike 2".into()),
            link_url: None,
            link_expires: 0,
            audio: 2,
            mix: None,
        }
    }

    fn run_frame(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        clip: &ClipEntry,
        theme: &Theme,
    ) -> (ClipCardActions, egui::Rect) {
        let mut actions = ClipCardActions::default();
        let mut card_rect = egui::Rect::NOTHING;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let start = ui.cursor().min;
                draw_clip_card(ui, theme, clip, None, 280.0, 157.0, 58.0, &mut actions);
                card_rect = egui::Rect::from_min_size(start, vec2(280.0, 215.0));
            });
        });
        (actions, card_rect)
    }

    fn simulate_click(
        ctx: &egui::Context,
        pos: egui::Pos2,
        button: egui::PointerButton,
        clip: &ClipEntry,
        theme: &Theme,
    ) -> ClipCardActions {
        let _ = run_frame(ctx, vec![egui::Event::PointerMoved(pos)], clip, theme);
        let _ = run_frame(
            ctx,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            clip,
            theme,
        );
        let (actions, _) = run_frame(
            ctx,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            clip,
            theme,
        );
        actions
    }

    #[test]
    fn clip_card_left_click_thumbnail_and_footer_open_clip() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let theme = Theme::from_accent("#e5484d");
        let clip = sample_clip();

        let (_, rect) = run_frame(&ctx, vec![], &clip, &theme);

        // 1. Clicking the thumbnail center opens the clip
        let thumb_pt = pos2(rect.min.x + 140.0, rect.min.y + 78.0);
        let actions = simulate_click(&ctx, thumb_pt, egui::PointerButton::Primary, &clip, &theme);
        assert_eq!(actions.open_id.as_deref(), Some("clip-1"));
        assert!(actions.fav_toggle.is_none());

        // 2. Clicking the footer title area also opens the clip
        let title_pt = pos2(rect.min.x + 60.0, rect.min.y + 157.0 + 18.0);
        let actions = simulate_click(&ctx, title_pt, egui::PointerButton::Primary, &clip, &theme);
        assert_eq!(actions.open_id.as_deref(), Some("clip-1"));
        assert!(actions.fav_toggle.is_none());
    }

    #[test]
    fn clip_card_star_toggles_favorite_without_opening() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let theme = Theme::from_accent("#e5484d");
        let clip = sample_clip();

        let (_, rect) = run_frame(&ctx, vec![], &clip, &theme);

        // Star rect sits at [max.x - 32 .. max.x - 10, thumb_bottom + 7 .. + 29]
        let star_pt = pos2(rect.max.x - 21.0, rect.min.y + 157.0 + 18.0);
        let actions = simulate_click(&ctx, star_pt, egui::PointerButton::Primary, &clip, &theme);
        assert_eq!(actions.fav_toggle, Some(("clip-1".into(), true)));
        assert!(actions.open_id.is_none());
    }

    #[test]
    fn clip_card_right_click_opens_context_menu_without_opening_clip() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let theme = Theme::from_accent("#e5484d");
        let clip = sample_clip();

        let (_, rect) = run_frame(&ctx, vec![], &clip, &theme);
        let thumb_pt = pos2(rect.min.x + 140.0, rect.min.y + 78.0);
        let actions = simulate_click(&ctx, thumb_pt, egui::PointerButton::Secondary, &clip, &theme);
        assert!(actions.open_id.is_none());
        assert!(actions.fav_toggle.is_none());

        // Render one more frame so the popup menu is active and verify a popup area exists
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut a = ClipCardActions::default();
                    draw_clip_card(ui, &theme, &clip, None, 280.0, 157.0, 58.0, &mut a);
                });
            },
        );
        // Context menu creates an extra foreground popup shape layer beyond the base panel
        assert!(
            out.shapes.len() > 15,
            "expected context menu shapes to render, got {}",
            out.shapes.len()
        );
    }
}
