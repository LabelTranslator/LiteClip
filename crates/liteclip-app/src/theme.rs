use egui::epaint::Shadow;
use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, RichText, Sense,
    Stroke, Style, Ui, Visuals, pos2, vec2,
};

use crate::icons::{Icon, paint_icon};

pub const SEMIBOLD_FAMILY: &str = "semibold";

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub bg: Color32,
    pub bg_side: Color32,
    pub surface: Color32,
    pub surface2: Color32,
    pub surface3: Color32,
    pub sheet_bg: Color32,
    pub input_bg: Color32,
    pub border: Color32,
    pub border2: Color32,
    pub text: Color32,
    pub text2: Color32,
    pub text3: Color32,
    pub placeholder: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub accent_soft: Color32,
    pub red: Color32,
    pub gold: Color32,
    pub green: Color32,
    pub amber: Color32,
    pub blue: Color32,
    pub purple: Color32,
}

pub const ACCENT_SWATCHES: &[(&str, &str)] = &[
    ("Crimson", "#e5484d"),
    ("Coral", "#ff6b4a"),
    ("Gold", "#f5be41"),
    ("Emerald", "#34d399"),
    ("Cyan", "#38bdf8"),
    ("Blue", "#3b82f6"),
    ("Indigo", "#818cf8"),
    ("Rose", "#f472b6"),
];

pub fn parse_hex_color(hex: &str) -> Color32 {
    let s = hex.trim().trim_start_matches('#');
    if s.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&s[0..2], 16),
            u8::from_str_radix(&s[2..4], 16),
            u8::from_str_radix(&s[4..6], 16),
        )
    {
        return Color32::from_rgb(r, g, b);
    }
    Color32::from_rgb(229, 72, 77)
}

pub fn contrast_text(c: Color32) -> Color32 {
    let lum = 0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32;
    if lum > 165.0 {
        Color32::from_rgb(14, 15, 18)
    } else {
        Color32::WHITE
    }
}

/// Loads native Windows Segoe UI Regular, Semibold, and Symbol fonts so typography looks crisp
/// and modern instead of egui's legacy bundled Ubuntu font.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    #[cfg(windows)]
    {
        let font_dir = std::path::Path::new("C:\\Windows\\Fonts");
        if let Ok(regular) = std::fs::read(font_dir.join("segoeui.ttf")) {
            fonts.font_data.insert(
                "segoe_regular".into(),
                FontData::from_owned(regular).into(),
            );
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "segoe_regular".into());
        }
        if let Ok(semibold) = std::fs::read(font_dir.join("seguisb.ttf")) {
            fonts.font_data.insert(
                "segoe_semibold".into(),
                FontData::from_owned(semibold).into(),
            );
            let mut sb_list = vec!["segoe_semibold".into()];
            if fonts.font_data.contains_key("segoe_regular") {
                sb_list.push("segoe_regular".into());
            }
            sb_list.extend(
                fonts
                    .families
                    .get(&FontFamily::Proportional)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|f| f != "segoe_regular"),
            );
            fonts
                .families
                .insert(FontFamily::Name(SEMIBOLD_FAMILY.into()), sb_list);
        } else {
            let prop = fonts
                .families
                .get(&FontFamily::Proportional)
                .cloned()
                .unwrap_or_default();
            fonts
                .families
                .insert(FontFamily::Name(SEMIBOLD_FAMILY.into()), prop);
        }
        if let Ok(sym) = std::fs::read(font_dir.join("seguisym.ttf")) {
            fonts
                .font_data
                .insert("segoe_symbol".into(), FontData::from_owned(sym).into());
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .push("segoe_symbol".into());
            fonts
                .families
                .entry(FontFamily::Name(SEMIBOLD_FAMILY.into()))
                .or_default()
                .push("segoe_symbol".into());
        }
    }

    #[cfg(not(windows))]
    {
        let prop = fonts
            .families
            .get(&FontFamily::Proportional)
            .cloned()
            .unwrap_or_default();
        fonts
            .families
            .insert(FontFamily::Name(SEMIBOLD_FAMILY.into()), prop);
    }

    ctx.set_fonts(fonts);
}

/// Semibold typography helper (uses real Segoe UI Semibold on Windows for Apple-like weight hierarchy).
pub fn semibold(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text.into())
        .family(FontFamily::Name(SEMIBOLD_FAMILY.into()))
        .size(size)
        .color(color)
}

impl Theme {
    pub fn from_accent(accent_hex: &str) -> Self {
        let accent = parse_hex_color(accent_hex);
        let on_accent = contrast_text(accent);
        let accent_soft = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 32);
        Self {
            bg: Color32::from_rgb(13, 14, 18),        // #0d0e12 deep studio obsidian
            bg_side: Color32::from_rgb(18, 19, 24),   // #121318 subtle elevated macOS sidebar
            surface: Color32::from_rgb(24, 25, 31),   // #18191f elevated surface
            surface2: Color32::from_rgb(32, 34, 42),  // #20222a secondary control fill
            surface3: Color32::from_rgb(42, 45, 55),  // #2a2d37 hover / active neutral pill
            sheet_bg: Color32::from_rgb(28, 30, 38),  // #1c1e26 elevated modal sheet
            input_bg: Color32::from_rgb(16, 17, 22),  // #101116 recessed text field
            border: Color32::from_rgba_unmultiplied(255, 255, 255, 13),  // ~5% hairline
            border2: Color32::from_rgba_unmultiplied(255, 255, 255, 24), // ~9.5% elevated hairline
            text: Color32::from_rgb(243, 244, 246),   // #f3f4f6 primary label
            text2: Color32::from_rgb(163, 167, 179),  // #a3a7b3 secondary label
            text3: Color32::from_rgb(112, 117, 132),  // #707584 tertiary label
            placeholder: Color32::from_rgb(92, 97, 112), // #5c6170 unmistakable dimmed hint
            accent,
            on_accent,
            accent_soft,
            red: Color32::from_rgb(255, 92, 97),      // Apple-style vibrant dark-mode red
            gold: Color32::from_rgb(255, 204, 77),
            green: Color32::from_rgb(52, 211, 132),   // Apple-style vibrant dark-mode green
            amber: Color32::from_rgb(251, 176, 64),
            blue: Color32::from_rgb(96, 165, 250),
            purple: Color32::from_rgb(167, 139, 250),
        }
    }

    pub fn apply(&self, ctx: &egui::Context) {
        let mut visuals = Visuals::dark();
        visuals.dark_mode = true;
        // CRITICAL: Do NOT set `override_text_color`! Leaving it None lets egui's dimmed
        // hint_text color (and our explicit `theme.placeholder` color) work cleanly.
        visuals.override_text_color = None;
        visuals.panel_fill = self.bg;
        visuals.window_fill = self.sheet_bg;
        visuals.extreme_bg_color = self.input_bg;
        visuals.faint_bg_color = self.surface;
        visuals.window_stroke = Stroke::new(1.0_f32, self.border2);
        visuals.window_corner_radius = CornerRadius::same(14);
        visuals.window_shadow = Shadow {
            offset: [0, 16],
            blur: 44,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, 145),
        };
        visuals.popup_shadow = Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, 130),
        };
        visuals.menu_corner_radius = CornerRadius::same(10);

        visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(
            self.accent.r(),
            self.accent.g(),
            self.accent.b(),
            75,
        );
        visuals.selection.stroke = Stroke::new(1.5_f32, self.accent);
        visuals.hyperlink_color = self.accent;
        visuals.text_cursor.stroke = Stroke::new(1.5_f32, self.accent);

        let r8 = CornerRadius::same(8);

        // Non-interactive labels & separators
        visuals.widgets.noninteractive.bg_fill = self.surface;
        visuals.widgets.noninteractive.weak_bg_fill = self.surface;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, self.border);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, self.text);
        visuals.widgets.noninteractive.corner_radius = r8;

        // Resting buttons / inputs / selectable items
        visuals.widgets.inactive.bg_fill = self.surface2;
        visuals.widgets.inactive.weak_bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, 13);
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, self.border);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, self.text);
        visuals.widgets.inactive.corner_radius = r8;

        // Hover state
        visuals.widgets.hovered.bg_fill = self.surface3;
        visuals.widgets.hovered.weak_bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, 22);
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, self.border2);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
        visuals.widgets.hovered.corner_radius = r8;
        visuals.widgets.hovered.expansion = 0.0;

        // Active / Pressed state
        visuals.widgets.active.bg_fill = self.surface3;
        visuals.widgets.active.weak_bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, 30);
        visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, self.accent);
        visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
        visuals.widgets.active.corner_radius = r8;
        visuals.widgets.active.expansion = 0.0;

        // Open ComboBox / Menu
        visuals.widgets.open.bg_fill = self.surface3;
        visuals.widgets.open.weak_bg_fill = self.surface3;
        visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, self.border2);
        visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, self.text);
        visuals.widgets.open.corner_radius = r8;

        let mut style = Style::default();
        style.visuals = visuals;
        style.spacing.item_spacing = vec2(8.0, 8.0);
        style.spacing.button_padding = vec2(12.0, 7.0);
        style.spacing.interact_size = vec2(40.0, 30.0);
        style.spacing.window_margin = Margin::same(20);
        style.spacing.menu_margin = Margin::same(6);
        style.spacing.scroll.bar_width = 6.0;
        style.spacing.scroll.floating = true;
        style.spacing.scroll.bar_inner_margin = 4.0;
        ctx.set_style(style);
    }

    pub fn track_color(&self, kind: &str, idx: usize) -> Color32 {
        match kind {
            "game" => self.blue,
            "discord" => self.purple,
            "discord-user" => {
                let palette = [
                    self.purple,
                    Color32::from_rgb(56, 189, 248),
                    Color32::from_rgb(244, 114, 182),
                    Color32::from_rgb(251, 146, 60),
                    Color32::from_rgb(52, 211, 153),
                ];
                palette[idx % palette.len()]
            }
            "mic" => self.green,
            _ => self.amber,
        }
    }
}

/// Primary prominent CTA (use at most 1–2 per view per Apple HIG `buttons.md`).
pub fn primary_button(theme: &Theme, text: &str) -> egui::Button<'static> {
    egui::Button::new(semibold(text, 13.0, theme.on_accent))
        .fill(theme.accent)
        .stroke(Stroke::NONE)
        .min_size(vec2(0.0, 32.0))
        .corner_radius(CornerRadius::same(8))
}

/// Restrained tinted destructive action (Apple HIG: muted crimson tint rather than shouting solid red).
pub fn danger_button(theme: &Theme, text: &str) -> egui::Button<'static> {
    egui::Button::new(semibold(text, 12.5, theme.red))
        .fill(Color32::from_rgba_unmultiplied(255, 92, 97, 26))
        .stroke(Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(255, 92, 97, 56),
        ))
        .min_size(vec2(0.0, 30.0))
        .corner_radius(CornerRadius::same(8))
}

/// Secondary neutral push button (Apple-style translucent neutral fill, soft hairline, no 2017 wireframe).
pub fn subtle_button(theme: &Theme, text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).size(12.5).color(theme.text))
        .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 14))
        .stroke(Stroke::new(1.0_f32, theme.border))
        .min_size(vec2(0.0, 30.0))
        .corner_radius(CornerRadius::same(8))
}

/// Quiet borderless ghost action for toolbars and secondary utilities.
pub fn ghost_button(theme: &Theme, text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).size(12.5).color(theme.text2))
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::NONE)
        .min_size(vec2(0.0, 28.0))
        .corner_radius(CornerRadius::same(7))
}

/// Compact square vector icon button with clean hover highlight.
pub fn icon_button(ui: &mut Ui, theme: &Theme, icon: Icon, tooltip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if resp.is_pointer_button_down_on() {
            Color32::from_rgba_unmultiplied(255, 255, 255, 28)
        } else if resp.hovered() {
            Color32::from_rgba_unmultiplied(255, 255, 255, 16)
        } else {
            Color32::TRANSPARENT
        };
        ui.painter()
            .rect_filled(rect, CornerRadius::same(7), fill);
        let icon_rect = egui::Rect::from_center_size(rect.center(), vec2(15.0, 15.0));
        let col = if resp.hovered() { theme.text } else { theme.text2 };
        paint_icon(ui.painter(), icon, icon_rect, col);
    }
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

/// Button with a crisp leading vector icon + label (replaces broken Unicode emoji buttons).
pub fn icon_label_button(
    ui: &mut Ui,
    theme: &Theme,
    icon: Icon,
    label: &str,
    prominent: bool,
) -> egui::Response {
    let font = FontId::new(12.5, FontFamily::Name(SEMIBOLD_FAMILY.into()));
    let text_col = if prominent {
        theme.on_accent
    } else {
        theme.text
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font, text_col);
    let w = 12.0 + 14.0 + 7.0 + galley.size().x + 12.0;
    let h = if prominent { 32.0 } else { 30.0 };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let fill = if prominent {
            if resp.is_pointer_button_down_on() {
                Color32::from_rgb(
                    theme.accent.r().saturating_sub(20),
                    theme.accent.g().saturating_sub(20),
                    theme.accent.b().saturating_sub(20),
                )
            } else if resp.hovered() {
                Color32::from_rgb(
                    theme.accent.r().saturating_add(14),
                    theme.accent.g().saturating_add(14),
                    theme.accent.b().saturating_add(14),
                )
            } else {
                theme.accent
            }
        } else if resp.is_pointer_button_down_on() {
            Color32::from_rgba_unmultiplied(255, 255, 255, 28)
        } else if resp.hovered() {
            Color32::from_rgba_unmultiplied(255, 255, 255, 22)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 13)
        };
        let stroke = if prominent {
            Stroke::NONE
        } else {
            Stroke::new(1.0_f32, theme.border)
        };
        p.rect(
            rect,
            CornerRadius::same(8),
            fill,
            stroke,
            egui::StrokeKind::Inside,
        );
        let icon_rect = egui::Rect::from_center_size(
            pos2(rect.min.x + 18.0, rect.center().y),
            vec2(14.0, 14.0),
        );
        paint_icon(p, icon, icon_rect, text_col);
        p.galley(
            pos2(
                rect.min.x + 31.0,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            text_col,
        );
    }
    resp
}

/// Clean macOS-style text input (36px height, generous padding, unmistakably dimmed placeholder).
pub fn styled_input(
    ui: &mut Ui,
    theme: &Theme,
    buf: &mut String,
    placeholder: &str,
    password: bool,
    width: f32,
) -> egui::Response {
    let mut edit = egui::TextEdit::singleline(buf)
        .hint_text(RichText::new(placeholder).color(theme.placeholder))
        .password(password)
        .margin(Margin::symmetric(12, 9))
        .min_size(vec2(0.0, 36.0))
        .desired_width(width);
    edit = edit.font(FontId::proportional(13.5));
    ui.add(edit)
}

/// Compact search input (32px height) for headers and toolbars.
pub fn search_input(
    ui: &mut Ui,
    theme: &Theme,
    buf: &mut String,
    placeholder: &str,
    width: f32,
) -> egui::Response {
    ui.add(
        egui::TextEdit::singleline(buf)
            .hint_text(RichText::new(placeholder).color(theme.placeholder))
            .margin(Margin::symmetric(10, 6))
            .min_size(vec2(0.0, 30.0))
            .desired_width(width)
            .font(FontId::proportional(12.5)),
    )
}

/// Apple-style grouped surface container (tonal separation + subtle hairline, generous padding).
pub fn card_frame(theme: &Theme) -> egui::Frame {
    egui::Frame::NONE
        .fill(theme.surface)
        .stroke(Stroke::new(1.0_f32, theme.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(16))
}

/// Clean macOS-style segmented control (recessed track, elevated active segment, zero red noise).
pub fn segmented_control<T: PartialEq + Clone>(
    ui: &mut Ui,
    theme: &Theme,
    current: &mut T,
    options: &[(T, &str)],
) -> bool {
    let mut changed = false;
    egui::Frame::NONE
        .fill(theme.input_bg)
        .stroke(Stroke::new(1.0_f32, theme.border))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (val, label) in options {
                    let active = current == val;
                    let text = if active {
                        semibold(*label, 12.5, theme.text)
                    } else {
                        RichText::new(*label).size(12.5).color(theme.text2)
                    };
                    let btn = egui::Button::new(text)
                        .fill(if active {
                            theme.surface3
                        } else {
                            Color32::TRANSPARENT
                        })
                        .stroke(if active {
                            Stroke::new(1.0_f32, theme.border2)
                        } else {
                            Stroke::NONE
                        })
                        .min_size(vec2(0.0, 26.0))
                        .corner_radius(CornerRadius::same(6));
                    if ui.add(btn).clicked() && !active {
                        *current = val.clone();
                        changed = true;
                    }
                }
            });
        });
    changed
}

/// Apple macOS modal sheet: full-window 58% dark backdrop scrim + centered elevated card with
/// soft drop shadow, ESC-to-dismiss, and header with vector `×` button.
pub fn draw_sheet(
    ctx: &egui::Context,
    theme: &Theme,
    id: &str,
    title: &str,
    width: f32,
    open: &mut bool,
    body: impl FnOnce(&mut Ui, &mut bool),
) {
    if !*open {
        return;
    }

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        *open = false;
        return;
    }

    let screen = ctx.screen_rect();
    egui::Area::new(egui::Id::new(format!("{id}_scrim")))
        .fixed_pos(screen.min)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter()
                .rect_filled(r, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(4, 5, 8, 165));
            if resp.clicked() {
                *open = false;
            }
        });

    let mut close_clicked = false;
    egui::Area::new(egui::Id::new(format!("{id}_sheet")))
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(theme.sheet_bg)
                .stroke(Stroke::new(1.0_f32, theme.border2))
                .corner_radius(CornerRadius::same(14))
                .shadow(Shadow {
                    offset: [0, 20],
                    blur: 52,
                    spread: 0,
                    color: Color32::from_rgba_unmultiplied(0, 0, 0, 170),
                })
                .inner_margin(Margin::same(22))
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.horizontal(|ui| {
                        ui.label(semibold(title, 16.5, theme.text));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(ui, theme, Icon::Close, "Close").clicked() {
                                close_clicked = true;
                            }
                        });
                    });
                    ui.add_space(12.0);
                    body(ui, &mut close_clicked);
                });
        });

    if close_clicked {
        *open = false;
    }
}

/// Paints a crisp circular monogram avatar.
/// `speaking` draws a vibrant green speaking ring; `online_dot` draws a subtle bottom-right presence badge.
pub fn paint_avatar(ui: &mut Ui, name: &str, color_hex: &str, radius: f32, speaking: bool) {
    paint_avatar_ex(ui, name, color_hex, radius, speaking, None);
}

pub fn paint_avatar_ex(
    ui: &mut Ui,
    name: &str,
    color_hex: &str,
    radius: f32,
    speaking: bool,
    online: Option<bool>,
) {
    let size = vec2(radius * 2.0 + 4.0, radius * 2.0 + 4.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let center = rect.center();
    let color = parse_hex_color(color_hex);
    let painter = ui.painter();
    if speaking {
        painter.circle_stroke(
            center,
            radius + 1.8,
            Stroke::new(2.2_f32, Color32::from_rgb(52, 211, 132)),
        );
    }
    painter.circle_filled(center, radius, color);
    let initial = name
        .trim()
        .chars()
        .next()
        .unwrap_or('?')
        .to_ascii_uppercase()
        .to_string();
    painter.text(
        center,
        egui::Align2::CENTER_CENTER,
        initial,
        FontId::new(
            (radius * 0.92).max(10.0),
            FontFamily::Name(SEMIBOLD_FAMILY.into()),
        ),
        contrast_text(color),
    );
    if let Some(is_online) = online {
        let dot_r = (radius * 0.28).clamp(3.0, 4.5);
        let dot_pos = pos2(center.x + radius * 0.70, center.y + radius * 0.70);
        painter.circle_filled(dot_pos, dot_r + 1.5, Color32::from_rgb(18, 19, 24));
        painter.circle_filled(
            dot_pos,
            dot_r,
            if is_online {
                Color32::from_rgb(52, 211, 132)
            } else {
                Color32::from_rgb(92, 97, 112)
            },
        );
    }
}

/// Cleans raw HTTP error strings into human-readable messages for users.
pub fn humanize_error(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(idx) = trimmed.find(": ")
        && trimmed[..idx].starts_with("HTTP ")
    {
        return trimmed[idx + 2..].trim().to_string();
    }
    trimmed.to_string()
}

pub fn format_duration(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return "0:00".into();
    }
    let total = secs.round() as u64;
    let m = total / 60;
    let s = total % 60;
    if m >= 60 {
        format!("{}:{:02}:{:02}", m / 60, m % 60, s)
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn format_duration_precise(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return "0:00.0".into();
    }
    let m = (secs as u64) / 60;
    let s = secs - (m * 60) as f64;
    format!("{m}:{s:04.1}")
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_relative_time(unix_ms: i64) -> String {
    if unix_ms <= 0 {
        return String::new();
    }
    let now = chrono::Utc::now().timestamp_millis();
    let diff = ((now - unix_ms) / 1000).max(0);
    if diff < 60 {
        "just now".into()
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86_400 {
        format!("{}h ago", diff / 3600)
    } else if diff < 86_400 * 14 {
        format!("{}d ago", diff / 86_400)
    } else {
        chrono::DateTime::from_timestamp_millis(unix_ms)
            .map(|dt| {
                dt.with_timezone(&chrono::Local)
                    .format("%b %d, %Y")
                    .to_string()
            })
            .unwrap_or_default()
    }
}

pub fn format_length_short(seconds: i32) -> String {
    if seconds >= 60 && seconds % 60 == 0 {
        format!("{} min", seconds / 60)
    } else {
        format!("{seconds} s")
    }
}
