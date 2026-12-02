//! When there is no list to show: no service, or no receiver yet.

use eframe::egui::{RichText, Ui};

use super::{widgets, Draw};
use crate::theme::{bold, icon};

impl Draw<'_> {
    /// Draws why there is nothing; false when there are receivers to list.
    pub(super) fn nothing_to_list(&mut self, ui: &mut Ui) -> bool {
        match self.model.service {
            // The worker has not answered yet: a moment at most.
            None => {
                ui.vertical_centered(|ui| {
                    ui.add_space(90.0);
                    ui.spinner();
                });
            }
            Some(false) => {
                self.explain(ui, icon::PLUGS, "service");
                ui.vertical_centered(|ui| {
                    ui.set_max_width(240.0);
                    if self.model.starting_service {
                        ui.label(self.texts.t("service-starting"));
                        ui.spinner();
                    } else if widgets::primary(ui, &self.p, &self.texts.t("service-start"))
                        .clicked()
                    {
                        self.out.extend(self.model.start_service());
                    }
                });
            }
            Some(true) if self.model.receivers.is_empty() => {
                self.explain(ui, icon::SEARCH, "searching");
                ui.vertical_centered(|ui| ui.spinner());
            }
            Some(true) => return false,
        }
        true
    }

    fn explain(&mut self, ui: &mut Ui, glyph: &str, what: &str) {
        let (title, text) = match what {
            "service" => (self.texts.t("service-title"), self.texts.t("service-text")),
            _ => (
                self.texts.t("searching-title"),
                self.texts.t("searching-text"),
            ),
        };
        ui.vertical_centered(|ui| {
            ui.add_space(90.0);
            ui.label(RichText::new(glyph).size(48.0).color(self.p.muted));
            ui.label(RichText::new(title).family(bold()).size(17.0));
            ui.set_max_width(280.0);
            ui.label(RichText::new(text).color(self.p.muted));
            ui.add_space(8.0);
        });
    }
}
