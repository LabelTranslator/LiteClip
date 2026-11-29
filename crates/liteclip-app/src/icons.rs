use egui::{Color32, Pos2, Rect, Stroke, Ui, pos2, vec2};

/// Crisp geometric vector icons drawn via `egui::Painter` (1.5px uniform stroke, zero tofu glyphs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Clips,
    StarOutline,
    StarFilled,
    Friends,
    Squads,
    Settings,
    Folder,
    Hash,
    Speaker,
    SpeakerOff,
    Mic,
    MicOff,
    Phone,
    Message,
    Play,
    Pause,
    Plus,
    Close,
    Back,
    Link,
    Paperclip,
    Refresh,
    Copy,
    Expand,
}

/// Allocates a square slot and paints the requested vector icon centered inside it.
pub fn draw_icon(ui: &mut Ui, icon: Icon, size: f32, color: Color32) -> Rect {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), egui::Sense::hover());
    paint_icon(ui.painter(), icon, rect, color);
    rect
}

/// Paints a geometric vector icon centered inside `rect`.
pub fn paint_icon(p: &egui::Painter, icon: Icon, rect: Rect, color: Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height());
    let stroke = Stroke::new((s * 0.105).clamp(1.25, 2.0), color);

    match icon {
        Icon::Clips => {
            // Rounded film/clip frame with subtle play triangle
            let r = Rect::from_center_size(c, vec2(s * 0.84, s * 0.64));
            p.rect_stroke(r, s * 0.14, stroke, egui::StrokeKind::Middle);
            let tri = vec![
                pos2(c.x - s * 0.11, c.y - s * 0.15),
                pos2(c.x + s * 0.16, c.y),
                pos2(c.x - s * 0.11, c.y + s * 0.15),
            ];
            p.add(egui::Shape::convex_polygon(tri, color, Stroke::NONE));
        }
        Icon::StarOutline | Icon::StarFilled => {
            let mut pts = Vec::with_capacity(10);
            let r_outer = s * 0.43;
            let r_inner = s * 0.19;
            for i in 0..10 {
                let angle = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
                let r = if i % 2 == 0 { r_outer } else { r_inner };
                pts.push(pos2(c.x + angle.cos() * r, c.y + angle.sin() * r));
            }
            if icon == Icon::StarFilled {
                // Draw as 5 triangles from center so concave star fills cleanly!
                for i in 0..10 {
                    let a = pts[i];
                    let b = pts[(i + 1) % 10];
                    p.add(egui::Shape::convex_polygon(vec![c, a, b], color, Stroke::NONE));
                }
            } else {
                p.add(egui::Shape::closed_line(pts, stroke));
            }
        }
        Icon::Friends => {
            // Two overlapping minimalist person silhouettes
            let head_r = s * 0.16;
            p.circle_stroke(pos2(c.x - s * 0.12, c.y - s * 0.17), head_r, stroke);
            arc_stroke(
                p,
                pos2(c.x - s * 0.12, c.y + s * 0.36),
                s * 0.31,
                std::f32::consts::PI * 1.15,
                std::f32::consts::PI * 1.85,
                stroke,
            );
            p.circle_stroke(pos2(c.x + s * 0.22, c.y - s * 0.13), head_r * 0.82, stroke);
            arc_stroke(
                p,
                pos2(c.x + s * 0.22, c.y + s * 0.34),
                s * 0.24,
                std::f32::consts::PI * 1.35,
                std::f32::consts::PI * 1.88,
                stroke,
            );
        }
        Icon::Squads => {
            // Clean 2x2 rounded grid (unified Squads + Albums + Channels hub)
            let gap = s * 0.08;
            let cell = s * 0.32;
            let cr = s * 0.08;
            for gx in [-1.0_f32, 1.0] {
                for gy in [-1.0_f32, 1.0] {
                    let cc = pos2(c.x + gx * (cell * 0.5 + gap * 0.5), c.y + gy * (cell * 0.5 + gap * 0.5));
                    p.rect_stroke(
                        Rect::from_center_size(cc, vec2(cell, cell)),
                        cr,
                        stroke,
                        egui::StrokeKind::Middle,
                    );
                }
            }
        }
        Icon::Settings => {
            // Minimal sliders icon (cleaner and crisper at 15px than a jagged gear!)
            let x0 = c.x - s * 0.38;
            let x1 = c.x + s * 0.38;
            for (dy, kx) in [(-0.24_f32, -0.10_f32), (0.0, 0.16), (0.24, -0.04)] {
                let y = c.y + s * dy;
                let knob_x = c.x + s * kx;
                p.line_segment([pos2(x0, y), pos2(x1, y)], stroke);
                p.circle_filled(pos2(knob_x, y), s * 0.09, color);
            }
        }
        Icon::Folder => {
            let left = c.x - s * 0.40;
            let right = c.x + s * 0.40;
            let top = c.y - s * 0.30;
            let bot = c.y + s * 0.32;
            let pts = vec![
                pos2(left, top + s * 0.08),
                pos2(left + s * 0.04, top),
                pos2(left + s * 0.30, top),
                pos2(left + s * 0.38, top + s * 0.11),
                pos2(right - s * 0.04, top + s * 0.11),
                pos2(right, top + s * 0.17),
                pos2(right, bot - s * 0.05),
                pos2(right - s * 0.05, bot),
                pos2(left + s * 0.05, bot),
                pos2(left, bot - s * 0.05),
            ];
            p.add(egui::Shape::closed_line(pts, stroke));
        }
        Icon::Hash => {
            let d = s * 0.16;
            let ext = s * 0.34;
            let tilt = s * 0.05;
            p.line_segment([pos2(c.x - d + tilt, c.y - ext), pos2(c.x - d - tilt, c.y + ext)], stroke);
            p.line_segment([pos2(c.x + d + tilt, c.y - ext), pos2(c.x + d - tilt, c.y + ext)], stroke);
            p.line_segment([pos2(c.x - ext, c.y - d), pos2(c.x + ext, c.y - d)], stroke);
            p.line_segment([pos2(c.x - ext, c.y + d), pos2(c.x + ext, c.y + d)], stroke);
        }
        Icon::Speaker | Icon::SpeakerOff => {
            let pts = vec![
                pos2(c.x - s * 0.38, c.y - s * 0.13),
                pos2(c.x - s * 0.18, c.y - s * 0.13),
                pos2(c.x + s * 0.04, c.y - s * 0.32),
                pos2(c.x + s * 0.04, c.y + s * 0.32),
                pos2(c.x - s * 0.18, c.y + s * 0.13),
                pos2(c.x - s * 0.38, c.y + s * 0.13),
            ];
            p.add(egui::Shape::closed_line(pts, stroke));
            if icon == Icon::Speaker {
                arc_stroke(p, pos2(c.x + s * 0.06, c.y), s * 0.19, -0.85, 0.85, stroke);
                arc_stroke(p, pos2(c.x + s * 0.06, c.y), s * 0.33, -0.85, 0.85, stroke);
            } else {
                p.line_segment(
                    [pos2(c.x + s * 0.16, c.y - s * 0.14), pos2(c.x + s * 0.38, c.y + s * 0.14)],
                    stroke,
                );
                p.line_segment(
                    [pos2(c.x + s * 0.38, c.y - s * 0.14), pos2(c.x + s * 0.16, c.y + s * 0.14)],
                    stroke,
                );
            }
        }
        Icon::Mic | Icon::MicOff => {
            let cap = Rect::from_center_size(pos2(c.x, c.y - s * 0.10), vec2(s * 0.28, s * 0.44));
            p.rect_stroke(cap, s * 0.14, stroke, egui::StrokeKind::Middle);
            arc_stroke(p, pos2(c.x, c.y - s * 0.04), s * 0.26, 0.1, std::f32::consts::PI - 0.1, stroke);
            p.line_segment([pos2(c.x, c.y + s * 0.22), pos2(c.x, c.y + s * 0.38)], stroke);
            p.line_segment([pos2(c.x - s * 0.16, c.y + s * 0.38), pos2(c.x + s * 0.16, c.y + s * 0.38)], stroke);
            if icon == Icon::MicOff {
                p.line_segment(
                    [pos2(c.x - s * 0.34, c.y - s * 0.34), pos2(c.x + s * 0.34, c.y + s * 0.34)],
                    stroke,
                );
            }
        }
        Icon::Phone => {
            let pts = vec![
                pos2(c.x - s * 0.30, c.y - s * 0.30),
                pos2(c.x - s * 0.10, c.y - s * 0.30),
                pos2(c.x - s * 0.04, c.y - s * 0.12),
                pos2(c.x - s * 0.14, c.y - s * 0.04),
                pos2(c.x + s * 0.04, c.y + s * 0.14),
                pos2(c.x + s * 0.12, c.y + s * 0.04),
                pos2(c.x + s * 0.30, c.y + s * 0.10),
                pos2(c.x + s * 0.30, c.y + s * 0.30),
                pos2(c.x + s * 0.12, c.y + s * 0.32),
                pos2(c.x - s * 0.10, c.y + s * 0.16),
                pos2(c.x - s * 0.16, c.y + s * 0.10),
                pos2(c.x - s * 0.32, c.y - s * 0.12),
            ];
            p.add(egui::Shape::closed_line(pts, stroke));
        }
        Icon::Message => {
            let r = Rect::from_center_size(pos2(c.x, c.y - s * 0.04), vec2(s * 0.78, s * 0.58));
            p.rect_stroke(r, s * 0.16, stroke, egui::StrokeKind::Middle);
            p.line_segment(
                [pos2(c.x - s * 0.18, r.max.y), pos2(c.x - s * 0.28, c.y + s * 0.37)],
                stroke,
            );
            p.line_segment(
                [pos2(c.x - s * 0.28, c.y + s * 0.37), pos2(c.x - s * 0.02, r.max.y)],
                stroke,
            );
        }
        Icon::Play => {
            let tri = vec![
                pos2(c.x - s * 0.20, c.y - s * 0.28),
                pos2(c.x + s * 0.30, c.y),
                pos2(c.x - s * 0.20, c.y + s * 0.28),
            ];
            p.add(egui::Shape::convex_polygon(tri, color, Stroke::NONE));
        }
        Icon::Pause => {
            let bw = (s * 0.18).max(2.0);
            let bh = s * 0.54;
            p.rect_filled(
                Rect::from_center_size(pos2(c.x - s * 0.16, c.y), vec2(bw, bh)),
                1.5,
                color,
            );
            p.rect_filled(
                Rect::from_center_size(pos2(c.x + s * 0.16, c.y), vec2(bw, bh)),
                1.5,
                color,
            );
        }
        Icon::Plus => {
            let d = s * 0.30;
            p.line_segment([pos2(c.x - d, c.y), pos2(c.x + d, c.y)], stroke);
            p.line_segment([pos2(c.x, c.y - d), pos2(c.x, c.y + d)], stroke);
        }
        Icon::Close => {
            let d = s * 0.26;
            p.line_segment([pos2(c.x - d, c.y - d), pos2(c.x + d, c.y + d)], stroke);
            p.line_segment([pos2(c.x + d, c.y - d), pos2(c.x - d, c.y + d)], stroke);
        }
        Icon::Back => {
            p.line_segment([pos2(c.x + s * 0.28, c.y), pos2(c.x - s * 0.26, c.y)], stroke);
            p.line_segment(
                [pos2(c.x - s * 0.02, c.y - s * 0.24), pos2(c.x - s * 0.26, c.y)],
                stroke,
            );
            p.line_segment(
                [pos2(c.x - s * 0.02, c.y + s * 0.24), pos2(c.x - s * 0.26, c.y)],
                stroke,
            );
        }
        Icon::Link => {
            let w = s * 0.34;
            let h = s * 0.22;
            p.rect_stroke(
                Rect::from_center_size(pos2(c.x - s * 0.16, c.y), vec2(w, h)),
                h * 0.5,
                stroke,
                egui::StrokeKind::Middle,
            );
            p.rect_stroke(
                Rect::from_center_size(pos2(c.x + s * 0.16, c.y), vec2(w, h)),
                h * 0.5,
                stroke,
                egui::StrokeKind::Middle,
            );
        }
        Icon::Paperclip => {
            let r = Rect::from_center_size(c, vec2(s * 0.42, s * 0.72));
            p.rect_stroke(r, s * 0.21, stroke, egui::StrokeKind::Middle);
            p.line_segment(
                [pos2(c.x, c.y - s * 0.16), pos2(c.x, c.y + s * 0.20)],
                stroke,
            );
        }
        Icon::Refresh => {
            arc_stroke(p, c, s * 0.30, -0.5, 4.4, stroke);
            let tip = pos2(c.x + s * 0.26, c.y - s * 0.14);
            p.line_segment([tip, pos2(tip.x - s * 0.16, tip.y - s * 0.04)], stroke);
            p.line_segment([tip, pos2(tip.x + s * 0.02, tip.y - s * 0.18)], stroke);
        }
        Icon::Copy => {
            let front = Rect::from_center_size(pos2(c.x + s * 0.08, c.y + s * 0.08), vec2(s * 0.48, s * 0.54));
            p.rect_stroke(front, s * 0.08, stroke, egui::StrokeKind::Middle);
            p.line_segment(
                [pos2(c.x - s * 0.32, c.y + s * 0.14), pos2(c.x - s * 0.32, c.y - s * 0.34)],
                stroke,
            );
            p.line_segment(
                [pos2(c.x - s * 0.32, c.y - s * 0.34), pos2(c.x + s * 0.16, c.y - s * 0.34)],
                stroke,
            );
        }
        Icon::Expand => {
            let d = s * 0.32;
            let k = s * 0.14;
            p.line_segment([pos2(c.x + d - k, c.y - d), pos2(c.x + d, c.y - d)], stroke);
            p.line_segment([pos2(c.x + d, c.y - d), pos2(c.x + d, c.y - d + k)], stroke);
            p.line_segment([pos2(c.x - d + k, c.y + d), pos2(c.x - d, c.y + d)], stroke);
            p.line_segment([pos2(c.x - d, c.y + d), pos2(c.x - d, c.y + d - k)], stroke);
            p.line_segment([pos2(c.x + d, c.y - d), pos2(c.x + s * 0.06, c.y - s * 0.06)], stroke);
            p.line_segment([pos2(c.x - d, c.y + d), pos2(c.x - s * 0.06, c.y + s * 0.06)], stroke);
        }
    }
}

fn arc_stroke(
    p: &egui::Painter,
    center: Pos2,
    radius: f32,
    start_rad: f32,
    end_rad: f32,
    stroke: Stroke,
) {
    let steps = 12usize;
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let a = start_rad + (end_rad - start_rad) * t;
        pts.push(pos2(center.x + a.cos() * radius, center.y + a.sin() * radius));
    }
    p.add(egui::Shape::line(pts, stroke));
}

/// Paints a clean circular status dot (replaces tofu `●` glyphs).
pub fn draw_status_dot(ui: &mut Ui, radius: f32, color: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(radius * 2.0 + 2.0, radius * 2.0 + 2.0), egui::Sense::hover());
    ui.painter().circle_filled(r.center(), radius, color);
}
