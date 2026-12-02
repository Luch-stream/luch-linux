//! The settings page: what luchd keeps for this computer, and its version.

use eframe::egui::{Align, Layout, RichText, Ui};

use super::{widgets, Draw};
use crate::{
    messages::{Command, SenderSettings},
    theme::bold,
    update::State,
};

impl Draw<'_> {
    pub(super) fn settings(&mut self, ui: &mut Ui) {
        self.sender(ui);
        self.version(ui);
    }

    fn sender(&mut self, ui: &mut Ui) {
        let Some(old) = self.model.sender else {
            return;
        };
        let mut new: SenderSettings = old;
        widgets::card(ui, &self.p, false, |ui| {
            widgets::switch(
                ui,
                &self.p,
                &self.texts.t("local-audio"),
                &self.texts.t("local-audio-hint"),
                &mut new.local_audio,
            );
            ui.separator();
            widgets::switch(
                ui,
                &self.p,
                &self.texts.t("watch-device"),
                &self.texts.t("watch-device-hint"),
                &mut new.watch_device,
            );
            ui.separator();
            widgets::switch(
                ui,
                &self.p,
                &self.texts.t("update-check"),
                &self.texts.t("update-check-hint"),
                &mut new.update_check,
            );
        });
        if new != old {
            self.out.extend(self.model.set_sender(new));
        }
    }

    fn version(&mut self, ui: &mut Ui) {
        let update = self.model.update.clone();
        // An older luchd does not say its version.
        if update.current.is_empty() {
            return;
        }
        let line = match &update.state {
            State::Idle if update.available => Some(
                self.texts
                    .tf("update-available", &[("version", &update.latest)]),
            ),
            State::Idle if !update.latest.is_empty() => Some(self.texts.t("update-latest")),
            State::Idle => None,
            State::Checking => Some(self.texts.t("update-checking")),
            State::Downloading(percent) => Some(
                self.texts
                    .tf("update-downloading", &[("percent", &percent.to_string())]),
            ),
            State::Installing => Some(self.texts.t("update-installing")),
            State::Waiting => Some(self.texts.t("update-waiting")),
            State::Restarting => Some(self.texts.t("update-restarting")),
            State::Failed(why) => Some(self.texts.tf("update-failed", &[("reason", why)])),
        };
        let button = match update.state {
            State::Idle if update.available && update.can_install => {
                Some((self.texts.t("update-install"), Command::InstallUpdate))
            }
            State::Idle | State::Failed(_) => {
                Some((self.texts.t("update-check-now"), Command::CheckUpdate))
            }
            _ => None,
        };
        widgets::card(ui, &self.p, false, |ui| {
            ui.horizontal(|ui| {
                let version = self.texts.tf("version", &[("version", &update.current)]);
                ui.label(RichText::new(version).family(bold()));
                if let Some((text, command)) = button {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button(text).clicked() {
                            self.out.push(command);
                        }
                    });
                }
            });
            if let Some(line) = line {
                ui.label(RichText::new(line).small().color(self.p.muted));
            }
            // What a person does when luchd cannot update itself, in luchd's words.
            if update.available && !update.can_install && !update.how.is_empty() {
                ui.label(RichText::new(&update.how).small());
            }
        });
    }
}
