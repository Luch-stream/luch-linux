//! Several receivers at once: which ones and what each plays, then while they play the members, their corrections,
//! adding and taking out, and the stop.

use eframe::egui::{self, Align, Context, Layout, RichText, Role as A11y, Ui, WidgetInfo};

use super::{widgets, Draw};
use crate::{
    messages::{Command, GroupRequest},
    model::{GroupError, Refusal, Role, Show},
    receivers::Receiver,
    stats::{Group, Local},
    theme::{bold, icon},
};

/// How far a correction goes on the slider; luchd takes up to ±1 s.
const OFFSETS: std::ops::RangeInclusive<i32> = -500..=500;

/// Receivers that can be in a group: those with Luch that show the screen (a browser does not play in step).
pub(super) fn can_join(r: &Receiver) -> bool {
    r.can_mirror() && !r.id.starts_with("web-")
}

impl Draw<'_> {
    /// The way there from the list, once two receivers could play together.
    pub(super) fn group_entry(&mut self, ui: &mut Ui) {
        let able = self.model.receivers.iter().filter(|r| can_join(r)).count();
        if able < 2 && self.model.groups().is_empty() {
            return;
        }
        let said = self.texts.t("group-entry");
        let text = format!("{}  {said}", icon::BROADCAST);
        if widgets::words(widgets::wide(ui, &text), &said).clicked() {
            self.open_group();
        }
    }

    pub(super) fn open_group(&mut self) {
        self.view.group = true;
        self.view.settings = false;
        // Whether each can play in step is in its settings.
        for r in self.model.receivers.iter().filter(|r| can_join(r)) {
            self.out.push(Command::Load(r.id.clone()));
        }
    }

    pub(super) fn group_page(&mut self, ui: &mut Ui) {
        self.group_error(ui);
        self.group_left(ui);
        let groups = self.model.groups();
        if !groups.is_empty() {
            for g in &groups {
                self.running(ui, g);
            }
            let hint = RichText::new(self.texts.t("group-offset-hint")).small();
            ui.label(hint.color(self.p.muted));
            return;
        }
        if let Some(request) = self.model.starting_group().cloned() {
            return self.group_starting(ui, &request);
        }
        self.setup(ui);
    }

    /// Why luchd refused, in plain words, with its own below.
    fn group_error(&mut self, ui: &mut Ui) {
        let Some(error) = self.model.group_error.clone() else {
            return;
        };
        let why = error.why();
        let title = match self.model.refusal(why) {
            Refusal::Old(name) => self.texts.tf("group-refused-old", &[("name", &name)]),
            Refusal::Busy(name) => self.texts.tf("group-refused-busy", &[("name", &name)]),
            Refusal::Picture(name) => self.texts.tf("group-refused-picture", &[("name", &name)]),
            Refusal::Other => match error {
                GroupError::Start(_) => self.texts.t("group-start-failed"),
                GroupError::Add(_) => self.texts.t("group-add-failed"),
                GroupError::Remove(_) => self.texts.t("group-remove-failed"),
            },
        };
        let details = self.texts.tf("failed-details", &[("reason", why)]);
        let details = RichText::new(details).small().color(self.p.muted);
        widgets::note(
            ui,
            self.p.danger_wash,
            self.p.danger,
            icon::WARNING,
            &title,
            &[details],
        );
        let close = self.texts.t("close");
        if widgets::named(widgets::wide(ui, &close), &close, &title).clicked() {
            self.model.group_error = None;
        }
    }

    /// Members that left by themselves: nobody's failure, the others play on.
    fn group_left(&mut self, ui: &mut Ui) {
        if self.model.left.is_empty() {
            return;
        }
        let names = self.model.left.join(", ");
        let title = self.texts.tf("group-left", &[("names", &names)]);
        let line = RichText::new(self.texts.t("group-left-text"));
        widgets::note(
            ui,
            self.p.accent_wash,
            self.p.accent_text,
            icon::TV,
            &title,
            &[line],
        );
        let close = self.texts.t("close");
        if widgets::named(widgets::wide(ui, &close), &close, &title).clicked() {
            self.model.left.clear();
        }
    }

    /// Whether a receiver can be picked now, and if not, why.
    fn unavailable(&self, r: &Receiver) -> Option<String> {
        let busy = !matches!(self.model.show(&r.id), None | Some(Show::Failed(_)))
            || self.model.casting(&r.id).is_some();
        let old = self
            .model
            .receiver_settings
            .get(&r.id)
            .is_some_and(|s| s.in_step == Some(false));
        if busy {
            Some(self.texts.t("group-busy"))
        } else if old {
            Some(self.texts.t("group-old"))
        } else {
            None
        }
    }

    fn role_names(&self) -> [String; 3] {
        [
            self.texts.t("role-both"),
            self.texts.t("role-picture"),
            self.texts.t("role-sound"),
        ]
    }

    /// The receivers to tick, how to show, and the button.
    fn setup(&mut self, ui: &mut Ui) {
        let p = self.p;
        let candidates: Vec<Receiver> = self
            .model
            .receivers
            .iter()
            .filter(|r| can_join(r))
            .cloned()
            .collect();
        for r in &candidates {
            let why_not = self.unavailable(r);
            if why_not.is_some() {
                self.view.choice.roles.remove(&r.id);
            }
            let mut ticked = self.view.choice.roles.contains_key(&r.id);
            widgets::card(ui, &p, ticked, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                let name = RichText::new(&r.name).family(bold()).size(15.0);
                let changed = ui
                    .add_enabled(why_not.is_none(), egui::Checkbox::new(&mut ticked, name))
                    .changed();
                let line = why_not.clone().unwrap_or_else(|| r.model.clone());
                if !line.is_empty() {
                    ui.label(RichText::new(line).small().color(p.muted));
                }
                if changed {
                    if ticked {
                        self.view.choice.roles.insert(r.id.clone(), Role::Both);
                    } else {
                        self.view.choice.roles.remove(&r.id);
                    }
                }
                if let Some(role) = self.view.choice.roles.get(&r.id).copied() {
                    let names = self.role_names();
                    let names = [names[0].as_str(), &names[1], &names[2]];
                    let mut chosen = Role::ALL.iter().position(|x| *x == role).unwrap_or(0);
                    if widgets::segmented(ui, &p, &names, &mut chosen) {
                        self.view
                            .choice
                            .roles
                            .insert(r.id.clone(), Role::ALL[chosen]);
                    }
                }
            });
        }
        widgets::card(ui, &p, false, |ui| {
            ui.label(RichText::new(self.texts.t("group-how")).family(bold()));
            let names = [self.texts.t("group-fast"), self.texts.t("group-together")];
            let mut chosen = usize::from(self.view.choice.together);
            widgets::segmented(ui, &p, &[&names[0], &names[1]], &mut chosen);
            self.view.choice.together = chosen == 1;
            let hint = if self.view.choice.together {
                self.texts.t("group-together-hint")
            } else {
                self.texts.t("group-fast-hint")
            };
            ui.label(RichText::new(hint).small().color(p.muted));
            if self.model.sender.is_some_and(|s| s.local_in_step.is_some()) {
                ui.separator();
                self.here_in_step(ui);
            }
        });
        let order: Vec<String> = candidates.iter().map(|r| r.id.clone()).collect();
        let source = self.main_source().unwrap_or_else(|| "monitor".into());
        let plan = self.view.choice.plan(&order, &source);
        let count = self.view.choice.roles.len().to_string();
        let text = self.texts.tf("group-start", &[("count", &count)]);
        let clicked = ui
            .add_enabled_ui(plan.is_some(), |ui| {
                widgets::primary(ui, &self.p, &text).clicked()
            })
            .inner;
        if let (true, Some(plan)) = (clicked, plan.clone()) {
            self.out.extend(self.model.start_group(plan));
        }
        if plan.is_none() {
            let hint = RichText::new(self.texts.t("group-pick-two")).small();
            ui.label(hint.color(self.p.muted));
        }
    }

    /// "Sound from this computer too, in step": luchd's `LocalInStep`, which needs this computer's sound on.
    fn here_in_step(&mut self, ui: &mut Ui) {
        let Some(old) = self.model.sender else {
            return;
        };
        let Some(in_step) = old.local_in_step else {
            return;
        };
        let mut on = in_step && old.local_audio;
        let label = self.texts.t("group-here-in-step");
        let changed = ui
            .add_enabled(old.local_audio, egui::Checkbox::new(&mut on, label))
            .changed();
        let hint = if !old.local_audio {
            self.texts.t("group-here-off")
        } else if on {
            self.texts.t("group-here-on-hint")
        } else {
            self.texts.t("group-here-at-once-hint")
        };
        ui.label(RichText::new(hint).small().color(self.p.muted));
        if changed {
            let new = crate::messages::SenderSettings {
                local_in_step: Some(on),
                ..old
            };
            self.out.extend(self.model.set_sender(new));
        }
    }

    /// From the button to the first picture of every member.
    fn group_starting(&mut self, ui: &mut Ui, request: &GroupRequest) {
        let p = self.p;
        let names: Vec<String> = request.ids.iter().map(|id| self.name_of(id)).collect();
        let waiting = request
            .ids
            .iter()
            .any(|id| matches!(self.model.show(id), Some(Show::Waiting { .. })));
        widgets::card(ui, &p, true, |ui| {
            if waiting {
                widgets::note(
                    ui,
                    p.accent_wash,
                    p.accent_text,
                    icon::MONITOR,
                    &self.texts.t("waiting-title"),
                    &[RichText::new(self.texts.t("waiting-text"))],
                );
            } else {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().color(p.accent_text));
                    ui.label(self.texts.t("starting"));
                });
            }
            ui.label(RichText::new(names.join(", ")).small().color(p.muted));
            if widgets::wide(ui, &self.texts.t("cancel")).clicked() {
                self.out.extend(self.model.stop(&request.ids[0]));
            }
        });
    }

    /// A playing group: its delay, each member with its correction, adding one and the stop.
    fn running(&mut self, ui: &mut Ui, g: &Group) {
        let p = self.p;
        widgets::card(ui, &p, true, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(
                RichText::new(self.texts.t("showing"))
                    .family(bold())
                    .color(p.accent_text),
            );
            let delay = self.delay_line(g);
            ui.label(RichText::new(delay).small().color(p.muted));
            for m in &g.members {
                ui.separator();
                let role = match Role::parse(&m.role) {
                    Role::Both => self.texts.t("role-both"),
                    Role::Picture => self.texts.t("role-picture"),
                    Role::Sound => self.texts.t("role-sound"),
                };
                let remove = self.member_line(ui, &m.name, &role, true);
                if remove {
                    self.out.extend(self.model.remove_from_group(&m.id));
                }
                let what = if Role::parse(&m.role) == Role::Picture {
                    self.texts.t("group-offset-picture")
                } else {
                    self.texts.t("group-offset-sound")
                };
                self.offset(ui, &m.id, &m.name, &what, m.offset_ms);
            }
            if let Some(local) = &g.local {
                self.here(ui, local);
            }
            for id in self.model.joining().cloned().collect::<Vec<_>>() {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().color(p.accent_text));
                    let name = self.name_of(&id);
                    ui.label(self.texts.tf("group-adding", &[("name", &name)]));
                });
            }
            if self.model.sender.is_some_and(|s| s.local_in_step.is_some()) {
                ui.separator();
                self.here_in_step(ui);
            }
            ui.separator();
            ui.spacing_mut().item_spacing.y = 8.0;
            let first = g.members.first().map(|m| m.id.clone());
            if !self.addable(g).is_empty() {
                let said = self.texts.t("group-add");
                let text = format!("{}  {said}", icon::PLUS);
                if widgets::words(widgets::wide(ui, &text), &said).clicked() {
                    if let Some(first) = &first {
                        let role = if g.sound_only {
                            Role::Sound
                        } else {
                            Role::Both
                        };
                        self.view.add_to = Some((first.clone(), role));
                    }
                }
            }
            let said = self.texts.t("stop");
            let text = format!("{}  {said}", icon::STOP);
            if widgets::words(widgets::wide(ui, &text), &said).clicked() {
                if let Some(first) = &first {
                    self.out.extend(self.model.stop(first));
                }
            }
        });
    }

    /// How late the group plays, in plain words.
    fn delay_line(&self, g: &Group) -> String {
        if g.video_ms == 0 && g.audio_ms == 0 {
            return self.texts.t("group-matching");
        }
        if g.mode == "watch" {
            let ms = g.video_ms.max(g.audio_ms).to_string();
            return self.texts.tf("group-delay", &[("ms", &ms)]);
        }
        match g.audio_ms.checked_sub(g.video_ms) {
            Some(wait) if wait >= 5 => self
                .texts
                .tf("group-sound-waits", &[("ms", &wait.to_string())]),
            _ => self.texts.t("group-at-once"),
        }
    }

    /// A member's name and what it plays, with "Remove" on the right. True when that was pressed.
    fn member_line(&mut self, ui: &mut Ui, name: &str, role: &str, removable: bool) -> bool {
        let mut remove = false;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(RichText::new(name).family(bold()));
                ui.label(RichText::new(role).small().color(self.p.muted));
            });
            if removable {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let said = self.texts.t("group-remove");
                    remove = widgets::named(ui.button(&said), &said, name).clicked();
                });
            }
        });
        remove
    }

    /// A correction slider; it is sent when let go.
    fn offset(&mut self, ui: &mut Ui, id: &str, name: &str, what: &str, ms: i32) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(what).small().color(self.p.muted));
            let held = self.view.offset.as_ref().filter(|(at, _)| at == id);
            let mut value = held.map_or(ms, |(_, v)| *v);
            ui.spacing_mut().slider_width = (ui.available_width() - 64.0).max(40.0);
            ui.visuals_mut().selection.bg_fill = self.p.accent;
            let slider = ui.add(
                egui::Slider::new(&mut value, OFFSETS)
                    .step_by(5.0)
                    .show_value(false)
                    .handle_shape(egui::style::HandleShape::Circle),
            );
            let said = format!("{what}: {name}");
            slider.widget_info(|| WidgetInfo::labeled(A11y::Slider, true, &said));
            let shown = if value > 0 {
                format!("+{value}")
            } else {
                value.to_string()
            };
            let shown = self.texts.tf("group-ms", &[("ms", &shown)]);
            ui.label(RichText::new(shown).small());
            if slider.dragged() {
                self.view.offset = Some((id.into(), value));
            } else if slider.drag_stopped() || slider.changed() {
                self.view.offset = None;
                self.out.extend(self.model.set_offset(id, value));
            }
        });
    }

    /// This computer, when it may play in step: its correction while it plays, else why not.
    fn here(&mut self, ui: &mut Ui, local: &Local) {
        if !local.in_step {
            return;
        }
        ui.separator();
        let name = self.texts.t("group-here");
        if local.playing {
            self.member_line(ui, &name, &self.texts.t("role-sound"), false);
            let what = self.texts.t("group-offset-sound");
            self.offset(ui, "local", &name, &what, local.offset_ms);
            if local.late {
                let late = RichText::new(self.texts.t("group-here-late")).small();
                ui.label(late.color(self.p.danger));
            }
            return;
        }
        let why = match local.why.as_deref() {
            Some("local_audio_off") => self.texts.t("group-here-off"),
            Some("no_output") => self.texts.t("group-here-no-output"),
            _ => self.texts.t("group-here-cannot"),
        };
        self.member_line(ui, &name, &why, false);
    }

    /// Receivers that could join this group now.
    fn addable(&self, g: &Group) -> Vec<Receiver> {
        self.model
            .receivers
            .iter()
            .filter(|r| can_join(r) && !g.has(&r.id))
            .filter(|r| self.model.joining().all(|id| *id != r.id))
            .filter(|r| self.unavailable(r).is_none())
            .cloned()
            .collect()
    }

    /// Which receiver to add, and what it plays.
    pub(super) fn join_dialog(&mut self, ctx: &Context) {
        let Some((member, mut role)) = self.view.add_to.clone() else {
            return;
        };
        let Some(g) = self.model.group_of(&member).cloned() else {
            self.view.add_to = None;
            return;
        };
        let mut done = false;
        let closed = self.dialog(ctx, |d, ui| {
            let title = d.texts.t("group-add");
            ui.label(RichText::new(title).family(bold()).size(17.0));
            // A group of sound only takes speakers alone.
            if !g.sound_only {
                let names = d.role_names();
                let names = [names[0].as_str(), &names[1], &names[2]];
                let mut chosen = Role::ALL.iter().position(|x| *x == role).unwrap_or(0);
                if widgets::segmented(ui, &d.p, &names, &mut chosen) {
                    role = Role::ALL[chosen];
                }
            }
            for r in d.addable(&g) {
                let said = d.texts.t("group-add");
                if widgets::named(widgets::wide(ui, &r.name), &said, &r.name).clicked() {
                    d.out
                        .extend(d.model.add_to_group(&member, &r.id, role.wire()));
                    done = true;
                }
            }
            done |= widgets::wide(ui, &d.texts.t("cancel")).clicked();
        });
        if done || closed {
            self.view.add_to = None;
        } else if let Some(add_to) = &mut self.view.add_to {
            add_to.1 = role;
        }
    }
}
