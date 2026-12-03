//! Looking after a TV (in its open card) and the TVs that are off (below the list).

use eframe::egui::{RichText, Ui};

use super::{widgets, Draw};
use crate::{
    known::Known,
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

    /// The TVs luchd knows that are off, each with a way to turn it on.
    pub(super) fn off(&mut self, ui: &mut Ui) {
        let off: Vec<Known> = self.model.off().into_iter().cloned().collect();
        if off.is_empty() {
            return;
        }
        let heading = RichText::new(self.texts.t("off-heading")).small();
        ui.label(heading.color(self.p.muted));
        for tv in off {
            let p = self.p;
            widgets::card(ui, &p, false, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::TV).size(22.0).color(p.muted));
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(RichText::new(&tv.name).family(bold()).size(15.0));
                        ui.label(RichText::new(&tv.model).small().color(p.muted));
                    });
                });
                self.wake_or_learn(ui, &tv);
            });
        }
    }

    fn wake_or_learn(&mut self, ui: &mut Ui, tv: &Known) {
        if self.model.waking.contains(&tv.id) || self.model.learning.contains(&tv.id) {
            let waiting = if self.model.waking.contains(&tv.id) {
                self.texts.t("waking")
            } else {
                self.texts.t("learning")
            };
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(waiting);
            });
            return;
        }
        if !tv.wake.is_empty() {
            let said = self.texts.t("turn-on");
            let text = format!("{}  {said}", icon::POWER);
            if widgets::named(widgets::wide(ui, &text), &said, &tv.name).clicked() {
                self.out.extend(self.model.wake(&tv.id));
            }
            return;
        }
        // luchd's hint is a command to type; this says the same for the button below.
        if tv.hint.is_some() {
            let hint = self.texts.t("learn-hint");
            ui.label(RichText::new(hint).small().color(self.p.muted));
            let said = self.texts.t("learn");
            if widgets::named(widgets::wide(ui, &said), &said, &tv.name).clicked() {
                self.out.extend(self.model.learn_wake(&tv.id));
            }
        }
    }
}
