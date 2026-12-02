//! Draws the model. Everything the person does goes into the model, whose commands are returned for the worker.

mod empty;
mod header;
pub mod widgets;

use eframe::egui::{self, Frame, Margin, TextureHandle, Ui};

use crate::{i18n::Texts, messages::Command, model::Model, theme::Palette};

/// One frame's drawing.
struct Draw<'a> {
    model: &'a mut Model,
    texts: &'a Texts,
    p: Palette,
    out: Vec<Command>,
}

/// The widest the content grows; a wider window centers it.
const COLUMN: f32 = 520.0;

pub fn draw(
    ui: &mut Ui,
    model: &mut Model,
    texts: &Texts,
    logo: Option<&TextureHandle>,
) -> Vec<Command> {
    let p = Palette::of(ui.ctx().theme());
    let frame = Frame::new().fill(p.bg).inner_margin(Margin::same(16));
    let mut d = Draw {
        model,
        texts,
        p,
        out: Vec::new(),
    };
    egui::CentralPanel::default().frame(frame).show(ui, |ui| {
        let width = ui.available_width().min(COLUMN);
        let side = (ui.available_width() - width) / 2.0;
        ui.horizontal_top(|ui| {
            ui.add_space(side);
            ui.vertical(|ui| {
                ui.set_width(width);
                d.header(ui, logo);
                ui.add_space(8.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 10.0;
                        d.page(ui);
                    });
            });
        });
    });
    d.out
}

impl Draw<'_> {
    fn page(&mut self, ui: &mut Ui) {
        self.error(ui);
        if self.nothing_to_list(ui) {
            return;
        }
        for receiver in &self.model.receivers {
            widgets::card(ui, &self.p, false, |ui| {
                ui.label(&receiver.name);
            });
        }
    }

    /// The last call that failed, until put away.
    fn error(&mut self, ui: &mut Ui) {
        let Some(why) = self.model.error.clone() else {
            return;
        };
        widgets::note(ui, self.p.danger_wash, self.p.danger, &why, None);
        if widgets::wide(ui, &self.texts.t("dismiss")).clicked() {
            self.model.error = None;
        }
    }
}
