//! Looking after a TV, in its open card.

use eframe::egui::{RichText, Ui};

use super::{widgets, Draw};
use crate::{
    receivers::Receiver,
    theme::{bold, icon},
};

impl Draw<'_> {
    /// The TV itself: what it lacks, whether it may drive this computer, turning it off, forgetting it.
    pub(super) fn tv(&mut self, ui: &mut Ui, r: &Receiver) {
        ui.separator();
        ui.label(RichText::new(self.texts.t("tv-section")).family(bold()));
        let info = self.model.infos.get(&r.id).cloned();
        if let Some(info) = &info {
            for line in std::iter::once(&info.android).chain(&info.limits) {
                if !line.is_empty() {
                    ui.label(RichText::new(line).small().color(self.p.muted));
                }
            }
        }
        if let Some(choice) = self.model.input_choices.get(&r.id).cloned() {
            ui.label(self.texts.t("input-choice"));
            let names = [self.texts.t("input-ask"), self.texts.t("input-always")];
            let mut chosen = usize::from(choice == "always");
            if widgets::segmented(ui, &self.p, &[&names[0], &names[1]], &mut chosen) {
                let choice = ["ask", "always"][chosen];
                self.out.extend(self.model.set_input_choice(&r.id, choice));
            }
            let hint = RichText::new(self.texts.t("input-hint")).small();
            ui.label(hint.color(self.p.muted));
        }
        let said = self.texts.t("turn-off");
        let text = format!("{}  {said}", icon::POWER);
        if widgets::named(widgets::wide(ui, &text), &said, &r.name).clicked() {
            self.out.extend(self.model.sleep(&r.id));
        }
        if info.is_some_and(|i| i.paired) {
            let said = self.texts.t("forget");
            let text = format!("{}  {said}", icon::TRASH);
            if widgets::named(widgets::wide(ui, &text), &said, &r.name).clicked() {
                self.view.forget = Some(r.id.clone());
            }
        }
    }
}
