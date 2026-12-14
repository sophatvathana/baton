//! Visual design for the settings window: palette, typography and reusable components.

use eframe::egui::{
    self, Align, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Layout, Margin, RichText, Sense,
    Stroke, TextStyle, Ui, Vec2,
};
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(0x13, 0x15, 0x19);
pub const SIDEBAR: Color32 = Color32::from_rgb(0x0e, 0x10, 0x13);
pub const SURFACE: Color32 = Color32::from_rgb(0x1b, 0x1e, 0x24);
pub const SURFACE_HI: Color32 = Color32::from_rgb(0x24, 0x28, 0x30);
pub const FIELD: Color32 = Color32::from_rgb(0x0f, 0x11, 0x14);
pub const BORDER: Color32 = Color32::from_rgb(0x2b, 0x30, 0x39);
pub const TEXT: Color32 = Color32::from_rgb(0xe7, 0xe9, 0xee);
pub const MUTED: Color32 = Color32::from_rgb(0x8c, 0x94, 0xa3);
pub const FAINT: Color32 = Color32::from_rgb(0x5c, 0x63, 0x70);
pub const ACCENT: Color32 = Color32::from_rgb(0x4f, 0x8c, 0xff);
pub const GREEN: Color32 = Color32::from_rgb(0x3f, 0xb9, 0x6b);
pub const ORANGE: Color32 = Color32::from_rgb(0xf0, 0xa0, 0x30);
pub const RED: Color32 = Color32::from_rgb(0xf2, 0x5f, 0x5c);

pub const CONTENT_WIDTH: f32 = 680.0;

fn medium() -> FontFamily {
    FontFamily::Name("medium".into())
}

fn load_first(paths: &[&str]) -> Option<Vec<u8>> {
    paths.iter().find_map(|p| std::fs::read(p).ok())
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let regular = load_first(&[
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf",
        "/System/Library/Fonts/SFNS.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
    ]);
    let semibold = load_first(&[
        "/usr/share/fonts/noto/NotoSans-Medium.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Medium.ttf",
        "/System/Library/Fonts/SFNS.ttf",
        "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
    ]);
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    if let Some(r) = regular {
        fonts.font_data.insert("ui".into(), Arc::new(FontData::from_owned(r)));
        fonts.families.get_mut(&FontFamily::Proportional).unwrap().insert(0, "ui".into());
    }
    let mut med = fallback;
    if let Some(b) = semibold {
        fonts.font_data.insert("ui-medium".into(), Arc::new(FontData::from_owned(b)));
        med.insert(0, "ui-medium".into());
    } else if fonts.font_data.contains_key("ui") {
        med.insert(0, "ui".into());
    }
    fonts.families.insert(medium(), med);
    ctx.set_fonts(fonts);

    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        use TextStyle::*;
        s.text_styles = [
            (Heading, FontId::new(22.0, medium())),
            (Body, FontId::new(14.0, FontFamily::Proportional)),
            (Button, FontId::new(13.5, FontFamily::Proportional)),
            (Small, FontId::new(12.0, FontFamily::Proportional)),
            (Monospace, FontId::new(12.5, FontFamily::Monospace)),
        ]
        .into();
        s.spacing.item_spacing = Vec2::new(8.0, 8.0);
        s.spacing.button_padding = Vec2::new(12.0, 6.0);
        s.spacing.interact_size = Vec2::new(36.0, 30.0);
        s.spacing.slider_width = 200.0;
        s.spacing.combo_width = 220.0;
        s.spacing.text_edit_width = 220.0;
        s.interaction.selectable_labels = false;

        let v = &mut s.visuals;
        v.override_text_color = None;
        v.panel_fill = BG;
        v.window_fill = SURFACE;
        v.window_stroke = Stroke::new(1.0_f32, BORDER);
        v.window_corner_radius = CornerRadius::same(10);
        v.menu_corner_radius = CornerRadius::same(8);
        v.extreme_bg_color = FIELD;
        v.faint_bg_color = SURFACE_HI;
        v.code_bg_color = SURFACE_HI;
        v.hyperlink_color = ACCENT;
        v.selection.bg_fill = ACCENT.gamma_multiply(0.45);
        v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
        v.striped = false;
        let r = CornerRadius::same(7);
        v.widgets.noninteractive.bg_fill = SURFACE;
        v.widgets.noninteractive.weak_bg_fill = SURFACE;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT);
        v.widgets.noninteractive.corner_radius = r;
        for (w, fill, stroke) in [
            (&mut v.widgets.inactive, SURFACE_HI, BORDER),
            (&mut v.widgets.hovered, Color32::from_rgb(0x2c, 0x31, 0x3b), Color32::from_rgb(0x3a, 0x40, 0x4c)),
            (&mut v.widgets.active, Color32::from_rgb(0x33, 0x39, 0x45), ACCENT),
            (&mut v.widgets.open, SURFACE_HI, ACCENT),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0_f32, stroke);
            w.fg_stroke = Stroke::new(1.0_f32, TEXT);
            w.corner_radius = r;
            w.expansion = 0.0;
        }
    });
}

// ---------------------------------------------------------------- layout helpers

/// Page title + subtitle.
pub fn page_header(ui: &mut Ui, title: &str, subtitle: &str) {
    ui.add_space(28.0);
    ui.label(RichText::new(title).size(24.0).family(medium()).color(TEXT));
    ui.add_space(2.0);
    ui.label(RichText::new(subtitle).size(13.5).color(MUTED));
    ui.add_space(18.0);
}

/// Small uppercase heading above a card.
pub fn section(ui: &mut Ui, title: &str) {
    ui.add_space(10.0);
    ui.label(RichText::new(title.to_uppercase()).size(11.0).family(medium()).color(FAINT).extra_letter_spacing(0.8));
    ui.add_space(2.0);
}

pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(16, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

pub fn callout<R>(ui: &mut Ui, color: Color32, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.08))
        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.45)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

pub fn divider(ui: &mut Ui) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, BORDER.gamma_multiply(0.7));
}

/// A settings row: title and description on the left, the control on the right.
pub fn row(ui: &mut Ui, title: &str, desc: &str, control: impl FnOnce(&mut Ui)) {
    let width = ui.available_width();
    ui.horizontal(|ui| {
        let left = ui
            .allocate_ui_with_layout(Vec2::new(width * 0.5, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_max_width(width * 0.5);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                ui.add_space(12.0);
                ui.label(RichText::new(title).size(14.0).color(TEXT));
                if !desc.is_empty() {
                    ui.add_space(-5.0);
                    ui.label(RichText::new(desc).size(12.0).color(MUTED));
                }
                ui.add_space(12.0);
            })
            .response;
        let h = left.rect.height().max(52.0);
        let rest = ui.available_width();
        ui.allocate_ui_with_layout(Vec2::new(rest, h), Layout::right_to_left(Align::Center), control);
    });
}

/// Rows separated by thin dividers.
pub struct Rows<'a> {
    ui: &'a mut Ui,
    first: bool,
}

impl<'a> Rows<'a> {
    pub fn new(ui: &'a mut Ui) -> Self {
        Rows { ui, first: true }
    }

    pub fn row(&mut self, title: &str, desc: &str, control: impl FnOnce(&mut Ui)) -> &mut Self {
        if !self.first {
            divider(self.ui);
        }
        self.first = false;
        row(self.ui, title, desc, control);
        self
    }

    pub fn custom(&mut self, add: impl FnOnce(&mut Ui)) -> &mut Self {
        if !self.first {
            divider(self.ui);
        }
        self.first = false;
        self.ui.add_space(10.0);
        add(self.ui);
        self.ui.add_space(10.0);
        self
    }
}

pub fn rows_card(ui: &mut Ui, add: impl FnOnce(&mut Rows)) {
    card(ui, |ui| add(&mut Rows::new(ui)));
}

// ---------------------------------------------------------------- widgets

/// iOS/GNOME style switch.
pub fn toggle(ui: &mut Ui, on: &mut bool) -> egui::Response {
    let size = Vec2::new(40.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    if ui.is_rect_visible(rect) {
        let off_fill = if resp.hovered() { Color32::from_rgb(0x3a, 0x40, 0x4c) } else { Color32::from_rgb(0x30, 0x35, 0x3f) };
        let fill = lerp_color(off_fill, ACCENT, t);
        let radius = rect.height() / 2.0;
        ui.painter().rect_filled(rect, radius, fill);
        let x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), t);
        ui.painter().circle_filled(egui::pos2(x, rect.center().y), radius - 3.0, Color32::WHITE);
    }
    resp
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

pub fn primary_button(ui: &mut Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).color(Color32::WHITE).family(medium()))
            .fill(ACCENT)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(7)),
    )
}

pub fn danger_button(ui: &mut Ui, text: &str) -> egui::Response {
    ui.add(egui::Button::new(RichText::new(text).color(RED)).fill(Color32::TRANSPARENT).stroke(Stroke::new(1.0_f32, RED.gamma_multiply(0.5))))
}

pub fn ghost_button(ui: &mut Ui, text: &str) -> egui::Response {
    ui.add(egui::Button::new(RichText::new(text).color(MUTED)).fill(Color32::TRANSPARENT).stroke(Stroke::new(1.0_f32, BORDER)))
}

/// Renders "Ctrl+Alt+Space" as keycaps.
pub fn keycaps(ui: &mut Ui, combo: &str, highlight: bool) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if combo.is_empty() {
            ui.label(RichText::new("Not set").color(FAINT));
            return;
        }
        let mut parts: Vec<&str> = combo.split('+').map(str::trim).collect();
        // Inside right-aligned rows egui lays children out right to left; keep reading order.
        if ui.layout().main_dir() == egui::Direction::RightToLeft {
            parts.reverse();
        }
        for (i, p) in parts.iter().enumerate() {
            if i > 0 {
                ui.label(RichText::new("+").color(FAINT).size(11.0));
            }
            egui::Frame::new()
                .fill(if highlight { ACCENT.gamma_multiply(0.25) } else { SURFACE_HI })
                .stroke(Stroke::new(1.0_f32, if highlight { ACCENT } else { Color32::from_rgb(0x3a, 0x40, 0x4c) }))
                .corner_radius(CornerRadius::same(5))
                .inner_margin(Margin::symmetric(7, 2))
                .show(ui, |ui| {
                    ui.label(RichText::new(pretty_key(p)).size(12.0).family(medium()).color(TEXT));
                });
        }
    });
}

pub fn pretty_key(k: &str) -> String {
    let mac = cfg!(target_os = "macos");
    match k.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => if mac { "⌃ Ctrl" } else { "Ctrl" }.into(),
        "alt" | "option" => if mac { "⌥ Option" } else { "Alt" }.into(),
        "shift" => if mac { "⇧ Shift" } else { "Shift" }.into(),
        "super" | "cmd" | "meta" => if mac { "⌘ Cmd" } else { "Super" }.into(),
        "leftshift" => "Left Shift".into(),
        "rightshift" => "Right Shift".into(),
        "escape" | "esc" => "Esc".into(),
        "space" => "Space".into(),
        "mouse4" => "Mouse 4".into(),
        "mouse5" => "Mouse 5".into(),
        _ => {
            let mut c = k.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase(),
                None => String::new(),
            }
        }
    }
}

/// Small coloured dot + text.
pub fn status_dot(ui: &mut Ui, color: Color32, text: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
        ui.painter().circle_filled(rect.center(), 4.0, color);
        ui.label(RichText::new(text).size(12.5).color(MUTED));
    });
}

/// Pill label. Painted at a fixed size so it never stretches to the row height.
pub fn badge(ui: &mut Ui, text: &str, color: Color32) {
    let font = egui::FontId::new(11.5, medium());
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let size = galley.size() + Vec2::new(18.0, 6.0);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    ui.painter().rect_filled(rect, size.y / 2.0, color.gamma_multiply(0.16));
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
}

/// Read-only value at the right of a row, vertically centred.
pub fn value(ui: &mut Ui, text: &str) {
    let galley = ui.painter().layout_no_wrap(text.to_string(), egui::FontId::proportional(13.5), MUTED);
    let (rect, _) = ui.allocate_exact_size(galley.size(), egui::Sense::hover());
    ui.painter().galley(rect.min, galley, MUTED);
}

pub fn heading(text: &str) -> RichText {
    RichText::new(text).family(medium()).color(TEXT)
}

pub fn muted(text: impl Into<String>) -> RichText {
    RichText::new(text.into()).size(12.5).color(MUTED)
}
