use egui::{Color32, CornerRadius, Margin, RichText, Stroke, Style, Visuals};

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub bg: Color32,
    pub bg_side: Color32,
    pub surface: Color32,
    pub surface2: Color32,
    pub surface3: Color32,
    pub border: Color32,
    pub border2: Color32,
    pub text: Color32,
    pub text2: Color32,
    pub text3: Color32,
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
    ("Ember", "#f97316"),
    ("Gold", "#f5c04a"),
    ("Emerald", "#46d68f"),
    ("Cyan", "#06b6d4"),
    ("Cobalt", "#3b82f6"),
    ("Violet", "#8b5cf6"),
    ("Rose", "#ec4899"),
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

impl Theme {
    pub fn from_accent(accent_hex: &str) -> Self {
        let accent = parse_hex_color(accent_hex);
        let on_accent = contrast_text(accent);
        let accent_soft = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 42);
        Self {
            bg: Color32::from_rgb(14, 15, 18),        // #0e0f12
            bg_side: Color32::from_rgb(11, 12, 14),   // #0b0c0e
            surface: Color32::from_rgb(21, 22, 26),   // #15161a
            surface2: Color32::from_rgb(27, 28, 33),  // #1b1c21
            surface3: Color32::from_rgb(37, 38, 44),  // #25262c
            border: Color32::from_rgba_unmultiplied(255, 255, 255, 18),
            border2: Color32::from_rgba_unmultiplied(255, 255, 255, 32),
            text: Color32::from_rgb(236, 237, 239),   // #ecedef
            text2: Color32::from_rgb(163, 164, 172),  // #a3a4ac
            text3: Color32::from_rgb(111, 112, 122),  // #6f707a
            accent,
            on_accent,
            accent_soft,
            red: Color32::from_rgb(229, 72, 77),
            gold: Color32::from_rgb(245, 192, 74),
            green: Color32::from_rgb(70, 214, 143),
            amber: Color32::from_rgb(240, 164, 60),
            blue: Color32::from_rgb(88, 166, 255),
            purple: Color32::from_rgb(167, 139, 250),
        }
    }

    pub fn apply(&self, ctx: &egui::Context) {
        let mut visuals = Visuals::dark();
        visuals.dark_mode = true;
        visuals.override_text_color = Some(self.text);
        visuals.panel_fill = self.bg;
        visuals.window_fill = self.surface;
        visuals.extreme_bg_color = self.bg_side;
        visuals.faint_bg_color = self.surface;
        visuals.window_stroke = Stroke::new(1.0_f32, self.border2);
        visuals.window_corner_radius = CornerRadius::same(12);
        visuals.menu_corner_radius = CornerRadius::same(8);

        visuals.selection.bg_fill = self.accent_soft;
        visuals.selection.stroke = Stroke::new(1.0_f32, self.accent);
        visuals.hyperlink_color = self.accent;

        let r8 = CornerRadius::same(8);
        visuals.widgets.noninteractive.bg_fill = self.surface;
        visuals.widgets.noninteractive.weak_bg_fill = self.surface;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, self.border);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, self.text2);
        visuals.widgets.noninteractive.corner_radius = r8;

        visuals.widgets.inactive.bg_fill = self.surface2;
        visuals.widgets.inactive.weak_bg_fill = self.surface2;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, self.border2);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, self.text);
        visuals.widgets.inactive.corner_radius = r8;

        visuals.widgets.hovered.bg_fill = self.surface3;
        visuals.widgets.hovered.weak_bg_fill = self.surface3;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, self.border2);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
        visuals.widgets.hovered.corner_radius = r8;

        visuals.widgets.active.bg_fill = self.accent;
        visuals.widgets.active.weak_bg_fill = self.accent;
        visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, self.accent);
        visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, self.on_accent);
        visuals.widgets.active.corner_radius = r8;

        visuals.widgets.open.bg_fill = self.surface3;
        visuals.widgets.open.weak_bg_fill = self.surface3;
        visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, self.accent);
        visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, self.text);
        visuals.widgets.open.corner_radius = r8;

        let mut style = Style::default();
        style.visuals = visuals;
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.button_padding = egui::vec2(12.0, 6.0);
        style.spacing.window_margin = Margin::same(14);
        style.spacing.scroll.bar_width = 6.0;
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

pub fn primary_button(theme: &Theme, text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(theme.on_accent).strong())
        .fill(theme.accent)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(8))
}

pub fn danger_button(theme: &Theme, text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(Color32::WHITE).strong())
        .fill(Color32::from_rgb(198, 52, 58))
        .stroke(Stroke::new(1.0_f32, theme.red))
        .corner_radius(CornerRadius::same(8))
}

pub fn subtle_button(theme: &Theme, text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(theme.text))
        .fill(theme.surface2)
        .stroke(Stroke::new(1.0_f32, theme.border2))
        .corner_radius(CornerRadius::same(8))
}

pub fn card_frame(theme: &Theme) -> egui::Frame {
    egui::Frame::NONE
        .fill(theme.surface)
        .stroke(Stroke::new(1.0_f32, theme.border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(14))
}

pub fn paint_avatar(ui: &mut egui::Ui, name: &str, color_hex: &str, radius: f32, speaking: bool) {
    let size = egui::vec2(radius * 2.0 + 4.0, radius * 2.0 + 4.0);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let center = rect.center();
    let color = parse_hex_color(color_hex);
    let painter = ui.painter();
    if speaking {
        painter.circle_stroke(
            center,
            radius + 1.5,
            Stroke::new(2.5_f32, Color32::from_rgb(70, 214, 143)),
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
        egui::FontId::proportional((radius * 0.95).max(10.0)),
        contrast_text(color),
    );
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
