//! Looking after a TV (in its open card) and the TVs that are off ("Turn On…" below the list).

use eframe::egui::{CollapsingHeader, RichText, Role, Ui, WidgetInfo};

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

    /// The TVs luchd knows that are off and that are on this network, under one "Turn On…" that opens to them:
    /// a TV is chosen and turned on. Nothing when there is none.
    pub(super) fn off(&mut self, ui: &mut Ui) {
        let off: Vec<Known> = self.model.off().into_iter().cloned().collect();
        if off.is_empty() {
            return;
        }
        let said = self.texts.t("turn-on-menu");
        let menu = CollapsingHeader::new(format!("{}  {said}", icon::POWER))
            .id_salt("turn-on-menu")
            .default_open(false)
            .show(ui, |ui| {
                for tv in &off {
                    self.wake_or_learn(ui, tv);
                }
            });
        menu.header_response
            .widget_info(|| WidgetInfo::labeled(Role::Button, true, &said));
    }

    /// One TV in "Turn On…": a button with its name that turns it on, or what it needs first.
    fn wake_or_learn(&mut self, ui: &mut Ui, tv: &Known) {
        let name = format!("{}  {}", icon::TV, tv.name);
        if self.model.waking.contains(&tv.id) || self.model.learning.contains(&tv.id) {
            let waiting = if self.model.waking.contains(&tv.id) {
                self.texts.t("waking")
            } else {
                self.texts.t("learning")
            };
            ui.label(name);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(waiting);
            });
            return;
        }
        if !tv.wake.is_empty() {
            let said = self.texts.t("turn-on");
            if widgets::named(widgets::wide(ui, &name), &said, &tv.name).clicked() {
                self.out.extend(self.model.wake(&tv.id));
            }
            return;
        }
        // luchd's hint is a command to type; this says the same for the button below.
        if tv.hint.is_some() {
            ui.label(RichText::new(name).family(bold()));
            let hint = self.texts.t("learn-hint");
            ui.label(RichText::new(hint).small().color(self.p.muted));
            let said = self.texts.t("learn");
            if widgets::named(widgets::wide(ui, &said), &said, &tv.name).clicked() {
                self.out.extend(self.model.learn_wake(&tv.id));
            }
        }
    }
}
