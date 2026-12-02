//! The pieces the pages are made of.

use eframe::egui::{Button, Color32, CornerRadius, Frame, Margin, Response, RichText, Stroke, Ui};

use crate::theme::{bold, icon, Palette};

pub fn card(ui: &mut Ui, p: &Palette, highlight: bool, add: impl FnOnce(&mut Ui)) {
    let line = if highlight { p.accent } else { p.border };
    Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, line))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 10.0;
            add(ui);
        });
}

/// The one main action: filled with the accent, across the width.
pub fn primary(ui: &mut Ui, p: &Palette, text: &str) -> Response {
    ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets;
        w.inactive.weak_bg_fill = p.accent;
        w.hovered.weak_bg_fill = p.accent_hover;
        w.active.weak_bg_fill = p.accent_hover;
        w.hovered.bg_stroke = Stroke::new(1.0, p.text);
        w.active.bg_stroke = Stroke::new(1.0, p.text);
        w.inactive.fg_stroke.color = p.on_accent;
        w.hovered.fg_stroke.color = p.on_accent;
        w.active.fg_stroke.color = p.on_accent;
        ui.add_sized(
            [ui.available_width(), 40.0],
            Button::new(RichText::new(text).family(bold()).size(14.5)),
        )
    })
    .inner
}

pub fn wide(ui: &mut Ui, text: &str) -> Response {
    ui.add_sized([ui.available_width(), 36.0], Button::new(text))
}

/// A message with a warning sign on a tinted ground, `text` below the title.
pub fn note(ui: &mut Ui, back: Color32, fore: Color32, title: &str, text: Option<&str>) {
    Frame::new()
        .fill(back)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.label(RichText::new(icon::WARNING).size(20.0).color(fore));
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(RichText::new(title).family(bold()).color(fore));
                    if let Some(text) = text {
                        ui.label(text);
                    }
                });
            });
        });
}
