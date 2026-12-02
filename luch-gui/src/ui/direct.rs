//! A direct connection: the question where to, with what it costs, and where it stands.

use eframe::egui::{Context, RichText, Ui};

use super::{widgets, Draw};
use crate::{direct::Step, theme::bold};

impl Draw<'_> {
    pub(super) fn direct_dialog(&mut self, ctx: &Context) {
        if !self.view.direct_open {
            return;
        }
        let mut done = false;
        let closed = self.dialog(ctx, |d, ui| {
            ui.label(
                RichText::new(d.texts.t("direct-title"))
                    .family(bold())
                    .size(17.0),
            );
            ui.label(d.texts.t("direct-text"));
            let Some(offers) = d.model.direct_offers.clone() else {
                ui.vertical_centered(|ui| ui.spinner());
                done = widgets::wide(ui, &d.texts.t("cancel")).clicked();
                return;
            };
            if let Some(network) = &offers.leaves {
                let warning = d.texts.tf("direct-leaves", &[("network", network)]);
                ui.label(RichText::new(warning).color(d.p.accent_text));
            }
            if offers.tvs.is_empty() {
                ui.label(d.texts.t("direct-none"));
            }
            for (key, name) in &offers.tvs {
                if widgets::primary(ui, &d.p, name).clicked() {
                    d.out.extend(d.model.connect_direct(key));
                    done = true;
                }
            }
            done |= widgets::wide(ui, &d.texts.t("cancel")).clicked();
        });
        if done || closed {
            self.view.direct_open = false;
        }
    }

    /// While connecting or connected directly, on top of the list.
    pub(super) fn direct_status(&mut self, ui: &mut Ui) {
        let Some(status) = self.model.direct.clone() else {
            return;
        };
        let line = match status.step {
            Step::Looking => self.texts.t("direct-looking"),
            Step::Opening => self.texts.t("direct-opening"),
            Step::Pairing => self.texts.t("pair-title"),
            Step::Asking => self.texts.t("direct-asking"),
            Step::Joining => self.texts.t("direct-joining"),
            Step::Connecting => self.texts.t("connecting"),
            Step::On => self.texts.tf("direct-on", &[("network", &status.ssid)]),
            Step::Failed => self
                .texts
                .tf("direct-failed", &[("reason", &status.reason)]),
        };
        let p = self.p;
        widgets::card(ui, &p, status.step == Step::On, |ui| {
            ui.label(RichText::new(&status.name).family(bold()));
            ui.label(line);
            match status.step {
                Step::On => {
                    if widgets::wide(ui, &self.texts.t("direct-off")).clicked() {
                        self.out.push(crate::messages::Command::DirectOff);
                    }
                }
                Step::Failed => {
                    if widgets::wide(ui, &self.texts.t("close")).clicked() {
                        self.model.direct = None;
                    }
                }
                _ => {
                    ui.spinner();
                }
            }
        });
    }
}
