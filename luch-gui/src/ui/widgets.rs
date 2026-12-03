//! The pieces the pages are made of.

use eframe::egui::{
    self, vec2, Align, Button, Color32, CornerRadius, Frame, Layout, Margin, Response, RichText,
    Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo,
};

use crate::theme::{bold, Palette};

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

/// An icon-only button; `name` is its tooltip and what a screen reader says.
pub fn icon_button(ui: &mut Ui, glyph: &str, name: &str) -> Response {
    let r = ui.add(
        Button::new(RichText::new(glyph).size(18.0))
            .fill(Color32::TRANSPARENT)
            .min_size(vec2(34.0, 34.0)),
    );
    r.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    r.on_hover_text(name)
}

/// A message on a tinted ground: an icon, a title and lines below it.
pub fn note(
    ui: &mut Ui,
    back: Color32,
    fore: Color32,
    glyph: &str,
    title: &str,
    lines: &[RichText],
) {
    Frame::new()
        .fill(back)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.label(RichText::new(glyph).size(20.0).color(fore));
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.label(RichText::new(title).family(bold()).color(fore));
                    for line in lines {
                        ui.label(line.clone());
                    }
                });
            });
        });
}

/// One of a few words, all in view. Four do not fit side by side, least of all translated: two to a row. True when
/// the choice changed.
pub fn segmented(ui: &mut Ui, p: &Palette, names: &[&str], chosen: &mut usize) -> bool {
    let before = *chosen;
    let per_row = if names.len() > 3 { 2 } else { names.len() };
    for (row, chunk) in names.chunks(per_row).enumerate() {
        ui.columns(per_row, |columns| {
            for (j, (ui, name)) in columns.iter_mut().zip(chunk).enumerate() {
                let i = row * per_row + j;
                let on = *chosen == i;
                let mut text = RichText::new(*name).size(12.5);
                if on {
                    text = text.color(p.accent_text);
                }
                let mut button = Button::new(text);
                if on {
                    button = button
                        .fill(p.accent_wash)
                        .stroke(Stroke::new(1.0, p.accent));
                }
                let r = ui.add_sized([ui.available_width(), 32.0], button);
                r.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, on, *name));
                if r.clicked() {
                    *chosen = i;
                }
            }
        });
    }
    *chosen != before
}

/// A label with a list to pick from on its right. True when the choice changed.
pub fn combo(
    ui: &mut Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    label: impl Into<egui::WidgetText>,
    names: &[String],
    chosen: &mut usize,
) -> bool {
    let before = *chosen;
    ui.horizontal(|ui| {
        let title = ui.label(label).id;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            egui::ComboBox::from_id_salt(id)
                .width(150.0)
                .selected_text(&names[*chosen])
                .show_ui(ui, |ui| {
                    for (i, name) in names.iter().enumerate() {
                        ui.selectable_value(chosen, i, name);
                    }
                })
                .response
                .labelled_by(title);
        });
    });
    *chosen != before
}

/// A named setting with a line about it and a switch on the right.
pub fn switch(ui: &mut Ui, p: &Palette, title: &str, hint: &str, on: &mut bool) {
    ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
        let (rect, r) = ui.allocate_exact_size(vec2(40.0, 22.0), Sense::click());
        if r.clicked() {
            *on = !*on;
        }
        let state = *on;
        r.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, state, title));
        let t = ui.ctx().animate_bool(r.id, state);
        let back = if state { p.accent } else { p.control_hover };
        ui.painter().rect_filled(rect, CornerRadius::same(11), back);
        if r.has_focus() {
            ui.painter().rect_stroke(
                rect.expand(2.0),
                CornerRadius::same(13),
                Stroke::new(2.0, p.accent_text),
                StrokeKind::Outside,
            );
        }
        let x = egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), t);
        let knob = if state { p.on_accent } else { p.muted };
        ui.painter()
            .circle_filled(egui::pos2(x, rect.center().y), 8.0, knob);
        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(title);
            ui.label(RichText::new(hint).small().color(p.muted));
        });
    });
}

/// A button with an icon in its text is read by its words alone.
pub fn words(r: Response, name: &str) -> Response {
    r.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    r
}

/// A card's button says which receiver it acts on to a screen reader: "Show: Living room TV".
pub fn named(r: Response, action: &str, receiver: &str) -> Response {
    let name = format!("{action}: {receiver}");
    r.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
    r
}
