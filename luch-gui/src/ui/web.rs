//! The web receiver on the settings page, and the question when a browser waits.

use eframe::egui::{Context, RichText, Ui};

use super::{widgets, Draw};
use crate::{messages::Command, theme::bold, web::Browser};

impl Draw<'_> {
    pub(super) fn web_settings(&mut self, ui: &mut Ui) {
        let Some(url) = self.model.web_url.clone() else {
            return;
        };
        let browsers = self.model.browsers.clone();
        let p = self.p;
        widgets::card(ui, &p, false, |ui| {
            ui.label(RichText::new(self.texts.t("web")).family(bold()));
            let hint = RichText::new(self.texts.t("web-hint")).small();
            ui.label(hint.color(p.muted));
            ui.label(RichText::new(&url).color(p.accent_text));
            ui.columns(2, |columns| {
                if widgets::wide(&mut columns[0], &self.texts.t("copy")).clicked() {
                    columns[0].ctx().copy_text(url.clone());
                }
                if widgets::wide(&mut columns[1], &self.texts.t("open-here")).clicked() {
                    self.out.push(Command::Open(url.clone()));
                }
            });
            for browser in browsers.iter().filter(|b| b.code.is_none()) {
                ui.separator();
                ui.label(&browser.name);
                ui.label(RichText::new(&browser.address).small().color(p.muted));
                let said = self.texts.t("web-forget");
                if widgets::named(widgets::wide(ui, &said), &said, &browser.name).clicked() {
                    self.out.push(Command::ForgetBrowser(browser.id.clone()));
                }
            }
        });
    }

    /// A browser waits: allow it only if its page shows the same code.
    pub(super) fn browser_asks(&mut self, ctx: &Context) {
        let Some(browser) = self
            .model
            .browsers
            .iter()
            .find(|b| b.code.is_some())
            .cloned()
        else {
            return;
        };
        self.ask_browser(ctx, browser);
    }

    fn ask_browser(&mut self, ctx: &Context, browser: Browser) {
        let code = browser.code.clone().unwrap_or_default();
        let mut answer = None;
        let closed = self.dialog(ctx, |d, ui| {
            let title = RichText::new(d.texts.t("web-ask"))
                .family(bold())
                .size(17.0);
            ui.label(title);
            let who = [
                ("name", browser.name.as_str()),
                ("address", browser.address.as_str()),
            ];
            ui.label(d.texts.tf("web-who", &who));
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(&code).family(bold()).size(28.0));
            });
            ui.label(d.texts.t("web-same-code"));
            if widgets::primary(ui, &d.p, &d.texts.t("allow")).clicked() {
                answer = Some(true);
            }
            if widgets::wide(ui, &d.texts.t("deny")).clicked() {
                answer = Some(false);
            }
        });
        // Closing it is not allowing it.
        if closed && answer.is_none() {
            answer = Some(false);
        }
        if let Some(allow) = answer {
            self.out
                .extend(self.model.answer_browser(&browser.id, allow));
        }
    }
}
