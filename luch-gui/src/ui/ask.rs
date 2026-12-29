//! The page for asking another device, a computer or a phone, for its screen, to be shown here.

use eframe::egui::{RichText, Ui};

use super::{widgets, Draw};
use crate::{
    messages::Command,
    theme::{bold, icon},
};

impl Draw<'_> {
    /// The way to the page, on the main one.
    pub(super) fn ask_entry(&mut self, ui: &mut Ui) {
        let said = self.texts.t("ask-entry");
        let text = format!("{}  {said}", icon::MONITOR);
        if widgets::words(widgets::wide(ui, &text), &said).clicked() {
            self.view.open_ask();
            self.out.extend(self.model.look_for_sources());
        }
    }

    pub(super) fn ask_page(&mut self, ui: &mut Ui) {
        let p = self.p;
        ui.label(
            RichText::new(self.texts.t("ask-about"))
                .small()
                .color(p.muted),
        );
        let asked = self.model.asks.asked.clone();
        if let Some(asked) = &asked {
            widgets::card(ui, &p, asked.waiting, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if asked.waiting {
                        ui.spinner();
                    }
                    ui.label(RichText::new(&asked.text).family(bold()));
                });
                if asked.waiting && widgets::wide(ui, &self.texts.t("cancel")).clicked() {
                    self.out.push(Command::CancelAsk(asked.id.clone()));
                }
            });
        }
        let waiting = asked.is_some_and(|a| a.waiting);
        let sources = self.model.asks.sources.clone();
        for s in sources.iter().flatten() {
            if s.paired {
                let ask = ui.add_enabled_ui(!waiting, |ui| widgets::wide(ui, &s.name));
                if ask.inner.clicked() {
                    self.out.push(Command::AskScreen(s.id.clone()));
                }
            } else {
                widgets::card(ui, &p, false, |ui| {
                    ui.label(RichText::new(&s.name).family(bold()));
                    ui.label(RichText::new(&s.hint).small().color(p.muted));
                });
            }
        }
        if self.model.asks.looking {
            ui.vertical_centered(|ui| ui.spinner());
            return;
        }
        if sources.is_some_and(|s| s.is_empty()) {
            ui.label(RichText::new(self.texts.t("ask-none")).color(p.muted));
        }
        if widgets::wide(ui, &self.texts.t("ask-look-again")).clicked() {
            self.out.extend(self.model.look_for_sources());
        }
    }
}
