//! For a TV that does not show up: search harder, or add it by its address.

use eframe::egui::{self, Context, RichText, Ui};

use super::{widgets, Draw};
use crate::{
    search::{Rung, RungState},
    theme::{bold, icon},
};

impl Draw<'_> {
    /// The two ways to find a TV, with the search's course while it runs.
    pub(super) fn find_ways(&mut self, ui: &mut Ui) {
        let running = self.model.search.as_ref().is_some_and(|s| s.running);
        if let Some(search) = self.model.search.clone() {
            if !search.rungs.is_empty() {
                widgets::card(ui, &self.p, false, |ui| {
                    for rung in &search.rungs {
                        self.rung(ui, rung);
                    }
                });
            }
        }
        let said = self.texts.t("search-harder");
        let text = format!("{}  {said}", icon::SEARCH);
        let clicked = ui
            .add_enabled_ui(!running, |ui| {
                widgets::words(widgets::wide(ui, &text), &said).clicked()
            })
            .inner;
        if clicked {
            self.out.extend(self.model.find());
        }
        if widgets::wide(ui, &self.texts.t("direct-button")).clicked() {
            self.view.direct_open = true;
            self.out.extend(self.model.load_direct());
        }
        let said = self.texts.t("add-address");
        let text = format!("{}  {said}", icon::PLUS);
        if widgets::words(widgets::wide(ui, &text), &said).clicked() {
            self.view.add = Some(String::new());
            self.model.adding = None;
        }
    }

    /// "Search Miracast screens" whatever the list holds, with what to do on the TV, and the rows that only may be
    /// screens (heard over Wi-Fi Direct without a Wi-Fi Display answer) under it.
    pub(super) fn miracast(&mut self, ui: &mut Ui, maybe: &[crate::receivers::Receiver]) {
        let running = self.model.search.as_ref().is_some_and(|s| s.running);
        let said = self.texts.t("miracast-search");
        let text = format!("{}  {said}", icon::SEARCH);
        let clicked = ui
            .add_enabled_ui(!running, |ui| {
                widgets::words(widgets::wide(ui, &text), &said).clicked()
            })
            .inner;
        if clicked {
            self.out.extend(self.model.find_miracast());
        }
        ui.label(
            RichText::new(self.texts.t("miracast-hint"))
                .small()
                .color(self.p.muted),
        );
        if !maybe.is_empty() {
            ui.label(RichText::new(self.texts.t("maybe-screens")).family(bold()));
            for r in maybe {
                self.receiver(ui, r);
            }
        }
    }

    fn rung(&self, ui: &mut Ui, rung: &Rung) {
        let name = match rung.name.as_str() {
            "mdns" => self.texts.t("rung-mdns"),
            "scan" => self.texts.t("rung-scan"),
            "ble" => "Bluetooth".into(),
            "sound" => self.texts.t("rung-sound"),
            "qr" => self.texts.t("rung-qr"),
            "direct" => self.texts.t("rung-direct"),
            other => other.into(),
        };
        ui.horizontal(|ui| {
            match rung.state {
                RungState::Running => {
                    ui.add(egui::Spinner::new().size(14.0).color(self.p.accent_text));
                }
                RungState::Done => {
                    ui.label(RichText::new(icon::CHECK).color(self.p.accent_text));
                }
                RungState::Failed => {
                    ui.label(RichText::new(icon::WARNING).color(self.p.danger));
                }
                RungState::Waiting | RungState::Skipped => {
                    ui.label(RichText::new(icon::WAITING).color(self.p.muted));
                }
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(name);
                // luchd's notes are technical: only why a way did not work is worth showing.
                if rung.state == RungState::Failed && !rung.note.is_empty() {
                    ui.label(RichText::new(&rung.note).small().color(self.p.muted));
                }
                // The TV says its address only when asked on it.
                if rung.name == "sound" && rung.state == RungState::Running {
                    let hint = RichText::new(self.texts.t("search-sound-hint")).small();
                    ui.label(hint.color(self.p.accent_text));
                }
            });
        });
    }

    /// The address or QR link of a receiver, checked by luchd with a hello.
    pub(super) fn add_dialog(&mut self, ctx: &Context) {
        if self.view.add.is_none() {
            return;
        }
        // Sent and answered without a failure: it is in the list now.
        if self.view.add_sent && self.model.adding.is_none() {
            (self.view.add, self.view.add_sent) = (None, false);
            return;
        }
        let closed = self.dialog(ctx, |d, ui| {
            let title = ui
                .label(
                    RichText::new(d.texts.t("add-title"))
                        .family(bold())
                        .size(17.0),
                )
                .id;
            ui.label(d.texts.t("add-text"));
            let Some(address) = &mut d.view.add else {
                return;
            };
            let field = ui
                .add(
                    egui::TextEdit::singleline(address)
                        .hint_text("192.168.1.20")
                        .desired_width(f32::INFINITY),
                )
                .labelled_by(title);
            let address = address.trim().to_string();
            if let Some(Err(why)) = &d.model.adding {
                let why = d.texts.tf("add-failed", &[("reason", why)]);
                ui.label(RichText::new(why).color(d.p.danger));
            }
            let waiting = d.model.adding == Some(Ok(()));
            let ready = !address.is_empty() && !waiting;
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let text = if waiting {
                d.texts.t("connecting")
            } else {
                d.texts.t("add")
            };
            let clicked = ui
                .add_enabled_ui(ready, |ui| widgets::primary(ui, &d.p, &text).clicked())
                .inner;
            if ready && (clicked || enter) {
                d.out.extend(d.model.add_receiver(&address));
                d.view.add_sent = true;
            }
            if widgets::wide(ui, &d.texts.t("cancel")).clicked() {
                d.view.add = None;
            }
        });
        if closed {
            self.view.add = None;
        }
        if self.view.add.is_none() {
            self.view.add_sent = false;
        }
    }
}
