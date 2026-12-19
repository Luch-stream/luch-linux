//! The settings page: what luchd keeps for this computer, and its version.

use eframe::egui::{vec2, Align, Button, Layout, RichText, Role, Stroke, Ui, WidgetInfo};

use super::{widgets, Draw};
use crate::{
    desktop::{Action, Installed, Item},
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
        self.camera_settings_entry(ui);
        self.car_card(ui);
        self.desktop(ui);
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

    /// The tray icon and Luch in the desktop's panel and file manager: each only where its desktop is.
    fn desktop(&mut self, ui: &mut Ui) {
        let Some(desktop) = self.model.desktop.clone() else {
            return;
        };
        let p = self.p;
        let busy = self.model.integrating.clone();
        widgets::card(ui, &p, false, |ui| {
            ui.label(RichText::new(self.texts.t("desktop")).family(bold()));
            ui.label(
                RichText::new(self.texts.t("desktop-hint"))
                    .small()
                    .color(p.muted),
            );
            if !desktop.tray.flatpak {
                ui.separator();
                let mut on = desktop.tray.shown;
                let hint = if desktop.tray.gnome_shell {
                    self.texts.t("tray-icon-gnome")
                } else if desktop.tray.choice == "auto" && desktop.panel_has_luch() {
                    self.texts.t("tray-icon-panel")
                } else {
                    self.texts.t("tray-icon-hint")
                };
                widgets::switch(ui, &p, &self.texts.t("tray-icon"), &hint, &mut on);
                if on != desktop.tray.shown {
                    self.out.extend(self.model.set_tray_icon(on));
                }
                if desktop.tray.choice != "auto"
                    && ui.small_button(self.texts.t("tray-icon-auto")).clicked()
                {
                    self.out.extend(self.model.reset_tray_icon());
                }
            }
            for item in &desktop.items {
                ui.separator();
                self.integration(
                    ui,
                    item,
                    busy.as_ref().is_some_and(|(id, _)| *id == item.id),
                    busy.is_some(),
                );
            }
            if let Some((id, answer)) = self.model.integrated.clone() {
                let package = desktop
                    .items
                    .iter()
                    .find(|i| i.id == id)
                    .map(|i| i.package.clone())
                    .unwrap_or_default();
                let line = match &answer {
                    Ok(next) if next.is_empty() => self.texts.t("next-done"),
                    Ok(next) => match next.as_str() {
                        "relogin" => self.texts.t("next-relogin"),
                        "add-widget" => self.texts.t("next-add-widget"),
                        "restart-files" => self.texts.t("next-restart-files"),
                        "turn-on-tile" => self.texts.t("next-turn-on-tile"),
                        "package" => self.texts.tf("next-package", &[("package", &package)]),
                        _ => self.texts.t("next-done"),
                    },
                    Err(why) => self.texts.tf("integration-failed", &[("reason", why)]),
                };
                ui.separator();
                ui.label(RichText::new(line).small());
            }
        });
    }

    /// One integration: what it is, where it is installed, its button.
    /// `busy` while this one is installed or removed, `any` while one is: the others wait.
    fn integration(&mut self, ui: &mut Ui, item: &Item, busy: bool, any: bool) {
        let p = self.p;
        let package = [("package", item.package.as_str())];
        let mut facts = vec![match item.installed {
            Installed::User => self.texts.t("integration-installed-user"),
            Installed::System => self.texts.tf("integration-installed-system", &package),
            Installed::No if !item.can_install => self.texts.tf("integration-package", &package),
            Installed::No => self.texts.t("integration-not-installed"),
        }];
        if !item.version.is_empty() {
            let version = [("version", item.version.as_str())];
            facts.push(self.texts.tf("integration-version", &version));
        }
        match item.enabled {
            Some(false) if item.id == "plasma" => {
                facts.push(self.texts.t("integration-not-placed"))
            }
            Some(false) => facts.push(self.texts.t("integration-off")),
            _ => {}
        }
        let mut notes = Vec::new();
        if item.update {
            let version = [("version", item.shipped.as_str())];
            notes.push(self.texts.tf("integration-update", &version));
        }
        if item.relogin {
            notes.push(self.texts.t("integration-relogin"));
        }
        if !item.needs.is_empty() {
            let needs = [("package", item.needs.as_str())];
            notes.push(self.texts.tf("integration-needs", &needs));
        }
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let name = match item.id.as_str() {
                    "gnome-shell" => self.texts.t("integration-gnome-shell"),
                    "plasma" => self.texts.t("integration-plasma"),
                    "phosh" => self.texts.t("integration-phosh"),
                    "nautilus" => self.texts.t("integration-nautilus"),
                    _ => self.texts.t("integration-dolphin"),
                };
                ui.label(name);
                ui.label(RichText::new(facts.join(" · ")).small().color(p.muted));
                for n in &notes {
                    ui.label(RichText::new(n).small());
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if busy {
                    ui.spinner();
                    return;
                }
                // Laid out from the right: the removal last.
                if item.removable() {
                    let name = if item.installed == Installed::System {
                        self.texts.t("integration-remove-own")
                    } else {
                        self.texts.t("integration-remove")
                    };
                    if ui.add_enabled(!any, Button::new(name)).clicked() {
                        self.out.extend(self.model.remove_integration(&item.id));
                    }
                }
                let action = item.action().map(|a| match a {
                    Action::Install => self.texts.t("integration-install"),
                    Action::Update => self.texts.t("integration-update-now"),
                    Action::Enable => self.texts.t("integration-enable"),
                });
                if let Some(action) = action {
                    if ui.add_enabled(!any, Button::new(action)).clicked() {
                        self.out.extend(self.model.install_integration(&item.id));
                    }
                }
            });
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
            if let Some(mut on) = new.speakers {
                widgets::switch(
                    ui,
                    &self.p,
                    &self.texts.t("speakers"),
                    &self.texts.t("speakers-hint"),
                    &mut on,
                );
                new.speakers = Some(on);
                ui.separator();
            }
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

impl Draw<'_> {
    /// Phones' cameras from the settings too, with a word on what they are: also before any phone offered one.
    fn camera_settings_entry(&mut self, ui: &mut Ui) {
        if self.model.cameras.phones.is_none() {
            return;
        }
        let p = self.p;
        widgets::card(ui, &p, false, |ui| {
            ui.label(RichText::new(self.texts.t("camera-title")).family(bold()));
            ui.label(
                RichText::new(self.texts.t("camera-about"))
                    .small()
                    .color(self.p.muted),
            );
            let said = self.texts.t("camera-open");
            let text = format!("{}  {said}", icon::CAMERA);
            if widgets::words(widgets::wide(ui, &text), &said).clicked() {
                self.open_cameras();
            }
        });
    }
}
