//! The icon, the name and what is going on.

use eframe::egui::{self, vec2, RichText, TextureHandle, Ui};

use super::Draw;
use crate::{model::Show, theme::bold};

impl Draw<'_> {
    pub(super) fn header(&mut self, ui: &mut Ui, logo: Option<&TextureHandle>) {
        ui.horizontal(|ui| {
            ui.set_height(40.0);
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
