//! The settings page: what luchd keeps for this computer, and its version.

use eframe::egui::{vec2, Align, Button, Layout, RichText, Role, Stroke, Ui, WidgetInfo};

use super::{widgets, Draw};
use crate::{
    i18n,
    messages::{Command, SenderSettings},
    prefs::Look,
    theme::{bold, icon},
    update::State,
};

impl Draw<'_> {
    pub(super) fn settings(&mut self, ui: &mut Ui) {
        self.looks(ui);
        self.sender(ui);
        self.quiet(ui);
        self.receive_here(ui);
        self.web_settings(ui);
        self.version(ui);
        self.report_card(ui);
    }

    /// The window's own choices.
    fn looks(&mut self, ui: &mut Ui) {
        let p = self.p;
        widgets::card(ui, &p, false, |ui| {
            self.theme(ui);
            ui.separator();
            self.language(ui);
            ui.separator();
            ui.label(RichText::new(self.texts.t("cards")).family(bold()));
            let names = [self.texts.t("cards-compact"), self.texts.t("cards-full")];
            let mut chosen = usize::from(!self.view.prefs.compact);
            widgets::segmented(ui, &self.p, &[&names[0], &names[1]], &mut chosen);
            self.view.prefs.compact = chosen == 0;
            let hint = if self.view.prefs.compact {
                self.texts.t("cards-compact-hint")
            } else {
                self.texts.t("cards-full-hint")
            };
            ui.label(RichText::new(hint).small().color(self.p.muted));
        });
    }

    /// The theme as three icons; their names are in the tooltips and for screen readers.
    fn theme(&mut self, ui: &mut Ui) {
        let p = self.p;
        ui.horizontal(|ui| {
            ui.label(RichText::new(self.texts.t("theme")).family(bold()));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Laid out from the right, so listed backwards.
                for (look, glyph, name) in [
                    (Look::Dark, icon::MOON, self.texts.t("theme-dark")),
                    (Look::Light, icon::SUN, self.texts.t("theme-light")),
                    (Look::System, icon::DESKTOP, self.texts.t("theme-system")),
                ] {
                    let on = self.view.prefs.look == look;
                    let mut text = RichText::new(glyph).size(18.0);
                    if on {
                        text = text.color(p.accent_text);
                    }
                    let mut button = Button::new(text).min_size(vec2(44.0, 34.0));
                    if on {
                        button = button
                            .fill(p.accent_wash)
                            .stroke(Stroke::new(1.0, p.accent));
                    }
                    let r = ui.add(button);
                    r.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, on, &name));
                    if r.on_hover_text(&name).clicked() {
                        self.view.prefs.look = look;
                    }
                }
            });
        });
    }

    /// Every language under its own name, so it can be found from any other.
    fn language(&mut self, ui: &mut Ui) {
        let languages = i18n::names();
        let mut names = vec![self.texts.t("language-system")];
        names.extend(languages.iter().map(|(_, name)| name.clone()));
        let current = self.view.prefs.language;
        let mut chosen = languages
            .iter()
            .position(|(code, _)| Some(*code) == current)
            .map_or(0, |i| i + 1);
        let label = RichText::new(self.texts.t("language")).family(bold());
        if widgets::combo(ui, "language", label, &names, &mut chosen) {
            self.view.prefs.language = chosen.checked_sub(1).map(|i| languages[i].0);
        }
    }

    /// Do not disturb while showing; GNOME's setting, so only there.
    fn quiet(&mut self, ui: &mut Ui) {
        let Some(mode) = self.model.quiet.clone() else {
            return;
        };
        let p = self.p;
        widgets::card(ui, &p, false, |ui| {
            ui.label(RichText::new(self.texts.t("quiet")).family(bold()));
            let modes = ["ask", "on", "off"];
            let names = [
                self.texts.t("quiet-ask"),
                self.texts.t("quiet-hide"),
                self.texts.t("quiet-keep"),
            ];
            let mut chosen = modes.iter().position(|m| *m == mode).unwrap_or(0);
            if widgets::segmented(ui, &p, &[&names[0], &names[1], &names[2]], &mut chosen) {
                self.out.extend(self.model.set_quiet(modes[chosen]));
            }
        });
    }

    /// The other way round: other devices show on this computer.
    fn receive_here(&mut self, ui: &mut Ui) {
        let Some(old) = self.model.receiving else {
            return;
        };
        let mut on = old;
        widgets::card(ui, &self.p, false, |ui| {
            widgets::switch(
                ui,
                &self.p,
                &self.texts.t("receive-here"),
                &self.texts.t("receive-here-hint"),
                &mut on,
            );
        });
        if on != old {
            self.out.extend(self.model.set_receiving(on));
        }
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
