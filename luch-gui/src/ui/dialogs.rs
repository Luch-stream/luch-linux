//! The questions the window asks on top of the list.

use eframe::egui::{
    self, Align2, Context, CornerRadius, FontId, Frame, Margin, RichText, Stroke, Ui,
};

use super::{cast::takes_files, widgets, Draw};
use crate::{messages::Request, model::After, pairing::Step, theme::bold};

impl Draw<'_> {
    pub(super) fn dialogs(&mut self, ctx: &Context) {
        if self.model.pairing.is_some() {
            self.pairing(ctx);
        } else {
            self.view.code.clear();
        }
        if let Some(request) = self.view.second.clone() {
            self.second(ctx, request);
        }
        if let Some((id, _)) = self.view.link.clone() {
            self.link(ctx, &id);
        }
        if let Some(id) = self.view.forget.clone() {
            self.forget(ctx, &id);
        }
        if let Some(files) = self.view.dropped.clone() {
            self.where_to(ctx, files);
        }
        if let Some((id, source)) = self.view.pick_screen.clone() {
            self.pick_screen(ctx, &id, &source);
        }
    }

    /// X11 without the portal (LUCH-44): which window, or which of the monitors, is shown. A window can also be
    /// clicked on the screen instead.
    fn pick_screen(&mut self, ctx: &Context, id: &str, source: &str) {
        let mut chosen = None;
        let mut done = false;
        let closed = self.dialog(ctx, |d, ui| {
            let window = source == "window";
            let title = if window {
                d.texts.t("pick-window")
            } else {
                d.texts.t("pick-monitor")
            };
            ui.label(RichText::new(title).family(bold()).size(17.0));
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .show(ui, |ui| {
                    for (s, words) in d.model.screens.of(source).to_vec() {
                        if widgets::wide(ui, &words).clicked() {
                            chosen = Some(s);
                        }
                    }
                });
            if window && widgets::wide(ui, &d.texts.t("pick-click")).clicked() {
                chosen = Some("window".to_string());
            }
            done |= widgets::wide(ui, &d.texts.t("cancel")).clicked();
        });
        if let Some(s) = chosen {
            self.view.pick_screen = None;
            self.start_source(id, &s);
        } else if done || closed {
            self.view.pick_screen = None;
        }
    }

    /// Another show is running: switch to the new one, or show on both (luchd can do either).
    fn second(&mut self, ctx: &Context, request: Request) {
        let mut done = false;
        let closed = self.dialog(ctx, |d, ui| {
            let others: Vec<(String, String)> = d
                .model
                .busy_besides(&request.id)
                .iter()
                .map(|r| (r.id.clone(), r.name.clone()))
                .collect();
            let names: Vec<&str> = others.iter().map(|(_, name)| name.as_str()).collect();
            ui.label(
                RichText::new(d.texts.t("second-title"))
                    .family(bold())
                    .size(17.0),
            );
            let (other, name) = (names.join(", "), d.name_of(&request.id));
            ui.label(
                d.texts
                    .tf("second-text", &[("other", &other), ("name", &name)]),
            );
            let switch = widgets::primary(ui, &d.p, &d.texts.t("second-switch")).clicked();
            let both = widgets::wide(ui, &d.texts.t("second-both")).clicked();
            if switch {
                for (id, _) in &others {
                    d.out.extend(d.model.stop(id));
                }
            }
            if switch || both {
                d.out.extend(d.model.start(request.clone()));
                done = true;
            }
            done |= widgets::wide(ui, &d.texts.t("cancel")).clicked();
        });
        if done || closed {
            self.view.second = None;
        }
    }

    /// Forgetting is only undone by typing a code again, so it is asked first.
    fn forget(&mut self, ctx: &Context, id: &str) {
        let mut done = false;
        let closed = self.dialog(ctx, |d, ui| {
            let name = d.name_of(id);
            let title = d.texts.tf("forget-title", &[("name", &name)]);
            ui.label(RichText::new(title).family(bold()).size(17.0));
            ui.label(d.texts.t("forget-text"));
            if widgets::primary(ui, &d.p, &d.texts.t("forget-yes")).clicked() {
                d.out.extend(d.model.forget(id));
                done = true;
            }
            done |= widgets::wide(ui, &d.texts.t("cancel")).clicked();
        });
        if done || closed {
            self.view.forget = None;
        }
    }

    /// Which receiver the dropped files are for.
    fn where_to(&mut self, ctx: &Context, files: Vec<String>) {
        let mut done = false;
        let closed = self.dialog(ctx, |d, ui| {
            ui.label(
                RichText::new(d.texts.t("drop-title"))
                    .family(bold())
                    .size(17.0),
            );
            let takers: Vec<(String, String)> = d
                .model
                .receivers
                .iter()
                .filter(|r| takes_files(r))
                .map(|r| (r.id.clone(), r.name.clone()))
                .collect();
            for (id, name) in takers {
                if widgets::wide(ui, &name).clicked() {
                    d.out.extend(d.model.cast(&id, files.clone()));
                    done = true;
                }
            }
            done |= widgets::wide(ui, &d.texts.t("cancel")).clicked();
        });
        if done || closed {
            self.view.dropped = None;
        }
    }

    /// A web address the receiver opens by itself: a video, a sound or a picture.
    fn link(&mut self, ctx: &Context, id: &str) {
        let mut done = false;
        let closed = self.dialog(ctx, |d, ui| {
            let title = ui
                .label(
                    RichText::new(d.texts.t("link-title"))
                        .family(bold())
                        .size(17.0),
                )
                .id;
            ui.label(d.texts.tf("link-text", &[("name", &d.name_of(id))]));
            let Some((_, link)) = &mut d.view.link else {
                return;
            };
            let field = ui
                .add(
                    egui::TextEdit::singleline(link)
                        .hint_text("https://")
                        .desired_width(f32::INFINITY),
                )
                .labelled_by(title);
            let address = link.trim().to_string();
            let ready = address.starts_with("http://") || address.starts_with("https://");
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let text = d.texts.t("show");
            let clicked = ui
                .add_enabled_ui(ready, |ui| widgets::primary(ui, &d.p, &text).clicked())
                .inner;
            if ready && (clicked || enter) {
                d.out.extend(d.model.cast(id, vec![address]));
                done = true;
            }
            done |= widgets::wide(ui, &d.texts.t("cancel")).clicked();
        });
        if done || closed {
            self.view.link = None;
        }
    }

    /// A box over the dimmed window. True when the person closed it with Esc or a click outside.
    ///
    /// One at a time: two would lie on top of each other, and a click meant for one answer the other. The first one
    /// asked for is shown; the order in `draw` puts the questions that arrive by themselves last.
    pub(super) fn dialog(&mut self, ctx: &Context, add: impl FnOnce(&mut Self, &mut Ui)) -> bool {
        if std::mem::replace(&mut self.asking, true) {
            return false;
        }
        let frame = Frame::new()
            .fill(self.p.card)
            .stroke(Stroke::new(1.0, self.p.border))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::same(20));
        egui::Modal::new(egui::Id::unique("dialog"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(300.0);
                ui.spacing_mut().item_spacing.y = 10.0;
                add(self, ui);
            })
            .should_close()
    }

    pub(super) fn name_of(&self, id: &str) -> String {
        self.model
            .receivers
            .iter()
            .find(|r| r.id == id)
            .map_or_else(|| id.into(), |r| r.name.clone())
    }

    fn pairing(&mut self, ctx: &Context) {
        let closed = self.dialog(ctx, |d, ui| {
            let Some(pairing) = d.model.pairing.clone() else {
                return;
            };
            if d.view.code_step.as_ref() != Some(&pairing.step) {
                d.view.code.clear();
                d.view.code_step = Some(pairing.step.clone());
            }
            // A direct connection's code comes from a TV not listed yet.
            let name = match &d.model.direct {
                Some(direct) if pairing.then == After::Nothing => direct.name.clone(),
                _ => d.name_of(&pairing.id),
            };
            let name = [("name", name.as_str())];
            let password = pairing.step == Step::Password;
            let heading = if password {
                d.texts.t("password-title")
            } else {
                d.texts.t("pair-title")
            };
            let title = ui
                .label(RichText::new(heading).family(bold()).size(17.0))
                .id;
            if pairing.failed && pairing.error.as_deref() == Some(crate::model::EXPIRED) {
                ui.label(d.texts.tf("pair-expired", &name));
                if widgets::primary(ui, &d.p, &d.texts.t("retry")).clicked() {
                    d.out.extend(d.model.pair_again());
                }
            } else if pairing.failed {
                // The step an AirPlay TV's pairing failed at, in words; else "could not connect".
                match pairing
                    .error
                    .as_deref()
                    .and_then(crate::pairing::failed_step)
                {
                    Some((key, step)) => ui.label(step_words(d.texts, key, &step)),
                    None => ui.label(d.texts.tf("pair-failed", &name)),
                };
                d.reason(ui, pairing.error.as_deref());
                if widgets::primary(ui, &d.p, &d.texts.t("retry")).clicked() {
                    d.out.extend(d.model.pair_again());
                }
            } else if pairing.step == Step::Allow {
                ui.label(d.texts.tf("pair-allow", &name));
                ui.vertical_centered(|ui| ui.spinner());
            } else if pairing.step == Step::Idle {
                ui.label(d.texts.t("connecting"));
                ui.vertical_centered(|ui| ui.spinner());
            } else if password {
                ui.label(d.texts.tf("pair-password", &name));
                if let Some(why) = &pairing.error {
                    ui.label(RichText::new(d.texts.t("password-wrong")).color(d.p.danger));
                    d.reason(ui, Some(why));
                }
                d.password(ui, title, pairing.checking);
            } else {
                match &pairing.error {
                    // An AirPlay TV's pairing that failed at a step other than the code: that step, not a wrong code.
                    Some(why) if crate::pairing::failed_step(why).is_some() => {
                        let (key, step) = crate::pairing::failed_step(why).unwrap();
                        let words = step_words(d.texts, key, &step);
                        ui.label(RichText::new(words).color(d.p.danger));
                        d.reason(ui, Some(why));
                    }
                    Some(why) => {
                        ui.label(RichText::new(d.texts.tf("pair-wrong", &name)).color(d.p.danger));
                        d.reason(ui, Some(why));
                    }
                    // A Luch receiver's six digits; another TV's code is as long as it makes it.
                    None if crate::pairing::code_digits(&pairing.id) == (6..=6) => {
                        ui.label(d.texts.tf("pair-text", &name));
                    }
                    None => {
                        ui.label(d.texts.tf("pair-text-tv", &name));
                    }
                }
                d.code(ui, title, &pairing.id, pairing.checking);
            }
            if widgets::wide(ui, &d.texts.t("cancel")).clicked() {
                d.out.extend(d.model.cancel_pairing());
            }
        });
        if closed {
            self.out.extend(self.model.cancel_pairing());
        }
    }

    /// luchd's own words, small, for whoever wants them.
    fn reason(&self, ui: &mut Ui, why: Option<&str>) {
        if let Some(why) = why {
            let why = self.texts.tf("failed-details", &[("reason", why)]);
            ui.label(RichText::new(why).small().color(self.p.muted));
        }
    }

    /// The field for an AirPlay device's password, hidden, and the button that sends it as typed.
    fn password(&mut self, ui: &mut Ui, title: egui::Id, checking: bool) {
        let field = ui
            .add(
                egui::TextEdit::singleline(&mut self.view.code)
                    .password(true)
                    .hint_text(self.texts.t("password"))
                    .margin(Margin::symmetric(8, 10))
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(title);
        let ready = !self.view.code.is_empty() && !checking;
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let text = self
            .texts
            .t(if checking { "connecting" } else { "connect" });
        let clicked = ui
            .add_enabled_ui(ready, |ui| widgets::primary(ui, &self.p, &text).clicked())
            .inner;
        if ready && (clicked || enter) {
            self.out.extend(self.model.send_code(&self.view.code));
            self.view.code.clear();
        }
    }

    /// The field for the code's digits (as many as `id`'s TV shows: pairing::code_digits) and the button that sends
    /// them.
    fn code(&mut self, ui: &mut Ui, title: egui::Id, id: &str, checking: bool) {
        let digits = crate::pairing::code_digits(id);
        // A Luch receiver's six digits are "Code"; another TV's code is hinted at where its length is known (an Apple
        // TV's or an LG's 4), else "Code from the TV". Never sent by itself at some length: Connect or Enter only.
        let hint = match self.model.code_hints.get(id) {
            _ if digits == (6..=6) => self.texts.t("code"),
            Some(n) => self
                .texts
                .tf("code-digits", &[("n", n.to_string().as_str())]),
            None => self.texts.t("code-tv"),
        };
        let field = ui
            .add(
                egui::TextEdit::singleline(&mut self.view.code)
                    .hint_text(hint)
                    .font(FontId::new(28.0, bold()))
                    .align(Align2::CENTER_CENTER)
                    .margin(Margin::symmetric(8, 10))
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(title);
        // The digits of what was typed or pasted ("123 456"); one too many is kept to say no to, not cut to fit.
        self.view.code.retain(|c| c.is_ascii_digit());
        self.view.code.truncate(digits.end() + 1);
        // A TV in HomeKit's backoff (an LG after codes shown before) takes its code only after a wait: counted down,
        // the button waits for it.
        let wait = self.model.code_wait(id, std::time::Instant::now());
        if let Some(n) = wait {
            let words = self.texts.tf("code-wait", &[("n", n.to_string().as_str())]);
            ui.label(RichText::new(words).small().color(self.p.muted));
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(250));
        }
        let ready = digits.contains(&self.view.code.len()) && !checking && wait.is_none();
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let text = if checking {
            self.texts.t("connecting")
        } else {
            self.texts.t("connect")
        };
        let clicked = ui
            .add_enabled_ui(ready, |ui| widgets::primary(ui, &self.p, &text).clicked())
            .inner;
        if ready && (clicked || enter) {
            self.out.extend(self.model.send_code(&self.view.code));
            self.view.code.clear();
        }
    }
}

/// The words of a pairing step that failed (crate::pairing::failed_step's key), with the step in them.
fn step_words(texts: &crate::i18n::Texts, key: &str, step: &str) -> String {
    let a = [("step", step)];
    match key {
        "pair-step-pin-start" => texts.tf("pair-step-pin-start", &a),
        "pair-step-busy" => texts.tf("pair-step-busy", &a),
        "pair-step-unavailable" => texts.tf("pair-step-unavailable", &a),
        "pair-step-start" => texts.tf("pair-step-start", &a),
        "pair-step-proof" => texts.tf("pair-step-proof", &a),
        "pair-step-last" => texts.tf("pair-step-last", &a),
        "pair-step-other" => texts.tf("pair-step-other", &a),
        _ => texts.tf("pair-step-verify", &a),
    }
}
