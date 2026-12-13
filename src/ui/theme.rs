use chrono::{DateTime, Local, Utc};
use egui::{Color32, RichText, Ui};

use crate::models::HealthLevel;

pub const BG_APP: Color32 = Color32::from_rgb(15, 18, 24);
pub const BG_HEADER: Color32 = Color32::from_rgb(21, 25, 33);
pub const BG_CARD: Color32 = Color32::from_rgb(26, 30, 38);
pub const BORDER_CARD: Color32 = Color32::from_rgb(44, 51, 66);
pub const ACCENT_CYAN: Color32 = Color32::from_rgb(66, 184, 245);
pub const ACCENT_GREEN: Color32 = Color32::from_rgb(76, 209, 134);
pub const ACCENT_AMBER: Color32 = Color32::from_rgb(245, 179, 66);
pub const ACCENT_RED: Color32 = Color32::from_rgb(239, 83, 80);
pub const ACCENT_PURPLE: Color32 = Color32::from_rgb(179, 136, 255);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(154, 165, 184);

pub const SERIES_COLORS: [Color32; 6] = [
    ACCENT_CYAN,
    ACCENT_AMBER,
    ACCENT_GREEN,
    ACCENT_PURPLE,
    ACCENT_RED,
    Color32::from_rgb(240, 128, 170),
];

/// Forces the dark palette regardless of the Windows light/dark setting, since
/// every card and accent color here is designed for a dark background.
pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        let v = &mut style.visuals;
        v.panel_fill = BG_APP;
        v.window_fill = BG_CARD;
        v.extreme_bg_color = Color32::from_rgb(19, 22, 29);
        v.faint_bg_color = Color32::from_rgb(32, 37, 47);
        v.selection.bg_fill = Color32::from_rgb(33, 82, 122);
        v.selection.stroke.color = Color32::WHITE;
        v.widgets.noninteractive.bg_stroke.color = BORDER_CARD;
        v.widgets.noninteractive.fg_stroke.color = Color32::from_rgb(214, 220, 232);
        v.widgets.inactive.fg_stroke.color = Color32::from_rgb(214, 220, 232);
        for w in [
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
        ] {
            w.corner_radius = egui::CornerRadius::same(6);
        }
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 4.0);
    });
}

/// Small muted "label over value" block used for drive statistics.
pub fn stat(ui: &mut Ui, label: &str, value: &str, color: Color32) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.label(RichText::new(label).color(TEXT_MUTED).size(11.5));
        ui.label(RichText::new(value).color(color).strong().size(15.0));
    });
}

pub fn card_title(ui: &mut Ui, title: &str) {
    ui.label(
        RichText::new(title)
            .strong()
            .size(14.0)
            .color(Color32::WHITE),
    );
    ui.add_space(4.0);
}

pub fn health_color(level: HealthLevel) -> Color32 {
    match level {
        HealthLevel::Good => ACCENT_CYAN,
        HealthLevel::Caution => ACCENT_AMBER,
        HealthLevel::Critical => ACCENT_RED,
        HealthLevel::Unknown => TEXT_MUTED,
    }
}

pub fn temp_color(temp_c: Option<i16>) -> Color32 {
    match temp_c {
        Some(t) if t >= 70 => ACCENT_RED,
        Some(t) if t >= 55 => ACCENT_AMBER,
        Some(_) => ACCENT_CYAN,
        None => TEXT_MUTED,
    }
}

pub fn format_local_hms(ts: DateTime<Utc>) -> String {
    ts.with_timezone(&Local).format("%H:%M:%S").to_string()
}

pub fn format_local_full(ts: DateTime<Utc>) -> String {
    ts.with_timezone(&Local)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

pub fn format_mb(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1024.0 {
        format!("{:.2} GB", mb / 1024.0)
    } else if mb >= 10.0 {
        format!("{:.1} MB", mb)
    } else if mb >= 0.01 {
        format!("{:.2} MB", mb)
    } else if bytes > 0 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        "0 B".to_string()
    }
}

pub fn card_frame() -> egui::Frame {
    egui::Frame::NONE
        .fill(BG_CARD)
        .stroke(egui::Stroke::new(1.0, BORDER_CARD))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(12))
}

pub fn badge(ui: &mut Ui, text: &str, color: Color32) {
    let fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 36);
    egui::Frame::NONE
        .fill(fill)
        .stroke(egui::Stroke::new(1.0, color))
        .corner_radius(egui::CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).color(color).strong().size(12.0));
        });
}
