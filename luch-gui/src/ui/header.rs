//! The icon, the name and what is going on.

use eframe::egui::{self, vec2, Align, Layout, RichText, TextureHandle, Ui};

use super::{widgets, Draw};
use crate::{
    model::Show,
    theme::{bold, icon},
};

impl Draw<'_> {
    pub(super) fn header(&mut self, ui: &mut Ui, logo: Option<&TextureHandle>) {
        ui.horizontal(|ui| {
            ui.set_height(40.0);
            if self.view.group {
                if widgets::icon_button(ui, icon::BACK, &self.texts.t("back")).clicked() {
                    self.view.group = false;
                }
                ui.label(
                    RichText::new(self.texts.t("group-title"))
                        .family(bold())
                        .size(18.0),
                );
                return;
            }
            if self.view.camera {
                if widgets::icon_button(ui, icon::BACK, &self.texts.t("back")).clicked() {
                    self.view.camera = false;
                }
                ui.label(
                    RichText::new(self.texts.t("camera-title"))
                        .family(bold())
                        .size(18.0),
                );
                return;
            }
            if self.view.ask && !self.view.settings {
                if widgets::icon_button(ui, icon::BACK, &self.texts.t("back")).clicked() {
                    self.view.ask = false;
                }
                ui.label(
                    RichText::new(self.texts.t("ask-entry"))
                        .family(bold())
                        .size(18.0),
                );
                return;
            }
            if self.view.settings {
                if widgets::icon_button(ui, icon::BACK, &self.texts.t("back")).clicked() {
                    self.view.settings = false;
                }
                ui.label(
                    RichText::new(self.texts.t("settings"))
                        .family(bold())
                        .size(18.0),
                );
                return;
            }
            if let Some(logo) = logo {
                ui.add(egui::Image::new((logo.id(), vec2(36.0, 36.0))));
            }
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(RichText::new("Luch").family(bold()).size(18.0));
                let line = RichText::new(self.status()).small().color(self.p.muted);
                ui.add(egui::Label::new(line).truncate());
            });
            if self.model.service == Some(true) {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::icon_button(ui, icon::GEAR, &self.texts.t("settings")).clicked() {
                        self.view.settings = true;
                        self.out.extend(self.model.open_settings());
                    }
                });
            }
        });
    }

    fn status(&self) -> String {
        if self.model.service == Some(false) {
            return self.texts.t("header-no-service");
        }
        let showing: Vec<&str> = self
            .model
            .receivers
            .iter()
            .filter(|r| matches!(self.model.show(&r.id), Some(Show::Showing(_))))
            .map(|r| r.name.as_str())
            .collect();
        match showing[..] {
            [] => self.texts.t("app-subtitle"),
            [name] => self.texts.tf("header-showing", &[("name", name)]),
            _ => self.texts.t("header-showing-many"),
        }
    }
}
