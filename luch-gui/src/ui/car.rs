//! The settings' card of the experimental car output (luchd's dev.luch.Car1, docs/car.md), and the warning that
//! comes before it is turned on the first time.

use eframe::egui::{Context, RichText, Ui};
use serde_json::Value;

use super::{widgets, Draw};
use crate::{
    messages::{CarAsk, Command},
    theme::{bold, icon},
};

impl Draw<'_> {
    pub(super) fn car_card(&mut self, ui: &mut Ui) {
        let Some(car) = self.model.car.clone() else {
            return;
        };
        // Kept current while the settings are open: a car comes and goes on its own.
        let now = ui.input(|i| i.time);
        if now - self.view.car_loaded > 2.0 {
            self.view.car_loaded = now;
            self.out.push(Command::LoadCar);
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs(2));
        let on = car["enabled"] == true;
        let p = self.p;
        widgets::card(ui, &p, false, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(self.texts.t("car-title")).family(bold()));
                ui.label(
                    RichText::new(self.texts.t("car-experimental"))
                        .small()
                        .color(self.p.accent_text),
                );
            });
            ui.label(
                RichText::new(self.texts.t("car-about"))
                    .small()
                    .color(self.p.muted),
            );
            if !on {
                if widgets::primary(ui, &self.p, &self.texts.t("car-turn-on")).clicked() {
                    if car["accepted"] == true {
                        self.out
                            .push(Command::Car(CarAsk::Enable { accept: false }));
                    } else {
                        self.model.car_warning = true;
                    }
                }
                return;
            }
            for line in self.car_lines(&car) {
                ui.label(RichText::new(line).small());
            }
            ui.horizontal_wrapped(|ui| {
                if car["state"] == "connected" {
                    if car["showing"] == "screen" {
                        if ui.button(self.texts.t("car-show-dashboard")).clicked() {
                            self.out.push(Command::Car(CarAsk::Dashboard));
                        }
                    } else if ui.button(self.texts.t("car-show-screen")).clicked() {
                        self.out.push(Command::Car(CarAsk::Screen));
                    }
                    if ui.button(self.texts.t("car-stop")).clicked() {
                        self.out.push(Command::Car(CarAsk::Stop));
                    }
                }
                if ui.button(self.texts.t("car-turn-off")).clicked() {
                    self.out.push(Command::Car(CarAsk::Disable));
                }
            });
            ui.label(
                RichText::new(self.texts.t("car-records"))
                    .small()
                    .color(self.p.muted),
            );
        });
    }

    fn car_lines(&self, car: &Value) -> Vec<String> {
        let mut out = Vec::new();
        match car["state"].as_str() {
            Some("connected") => {
                let name = car["car"].as_str().filter(|s| !s.is_empty()).unwrap_or("…");
                let way = car["transport"].as_str().unwrap_or("?");
                let args = [("car", name), ("way", way)];
                out.push(self.texts.tf("car-connected", &args));
                out.push(if car["driving"] == true {
                    self.texts.t("car-moving")
                } else if car["showing"] == "screen" {
                    self.texts.t("car-showing-screen")
                } else {
                    self.texts.t("car-showing-dashboard")
                });
            }
            _ => out.push(self.texts.t("car-waiting")),
        }
        if let Some(b) = car["bluetooth"].as_str().filter(|b| !b.is_empty()) {
            out.push(self.texts.tf("car-bluetooth", &[("state", b)]));
        }
        let udc = car["usb_controllers"]
            .as_array()
            .map(|a| a.len())
            .unwrap_or(0);
        out.push(match (udc, car["usb_service"] == true) {
            (0, _) => self.texts.t("car-usb-none"),
            (_, false) => self.texts.t("car-usb-no-service"),
            (_, true) => self.texts.t("car-usb-waiting"),
        });
        if let Some(last) = car["last"].as_object() {
            let stage = last.get("stage").and_then(Value::as_str).unwrap_or("?");
            out.push(match last.get("error").and_then(Value::as_str) {
                Some(e) => self
                    .texts
                    .tf("car-last-failed", &[("stage", stage), ("error", e)]),
                None => self.texts.tf("car-last", &[("stage", stage)]),
            });
        }
        out
    }

    /// Before the first time: what the experiment is and what it keeps. Turned on only with its button.
    pub(super) fn car_warning(&mut self, ctx: &Context) {
        if !self.model.car_warning {
            return;
        }
        let mut answer = None;
        let closed = self.dialog(ctx, |d, ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(icon::WARNING)
                        .size(20.0)
                        .color(d.p.accent_text),
                );
                ui.label(RichText::new(d.texts.t("car-warning-title")).family(bold()));
            });
            for line in [
                d.texts.t("car-warning-1"),
                d.texts.t("car-warning-2"),
                d.texts.t("car-warning-3"),
                d.texts.t("car-warning-4"),
            ] {
                ui.label(RichText::new(line).small());
            }
            ui.horizontal(|ui| {
                if widgets::primary(ui, &d.p, &d.texts.t("car-warning-accept")).clicked() {
                    answer = Some(true);
                }
                if ui.button(d.texts.t("cancel")).clicked() {
                    answer = Some(false);
                }
            });
        });
        if closed || answer.is_some() {
            self.model.car_warning = false;
        }
        if answer == Some(true) {
            self.out.push(Command::Car(CarAsk::Enable { accept: true }));
        }
    }
}
