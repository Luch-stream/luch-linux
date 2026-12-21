//! A file on a receiver: the receiver plays it, the window steers it.

use eframe::egui::{self, Align, Layout, RichText, Role, Ui, WidgetInfo};

use super::{widgets, Draw};
use crate::{
    media::{clock, Playback, State},
    messages::{Command, Pick},
    model::Casting,
    receivers::Receiver,
    theme::icon,
};

/// Whether this receiver takes files at all.
pub(super) fn takes_files(r: &Receiver) -> bool {
    r.able("media") || r.able("photo") || r.able("doc")
}

impl Draw<'_> {
    /// Asks which files, in the desktop's dialog.
    pub(super) fn pick_files(&mut self, r: &Receiver, what: Pick) {
        let title = self.texts.tf("file-title", &[("name", &r.name)]);
        self.out.extend(self.model.pick_files(&r.id, what, &title));
    }

    /// Files dropped on the window go to the only receiver that takes them; with more, ask which. Only where the
    /// window library hands them over (not on Wayland).
    pub(super) fn drops(&mut self, ctx: &egui::Context) {
        let files: Vec<String> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path().to_str().map(String::from))
                .collect()
        });
        if files.is_empty() {
            return;
        }
        let takers: Vec<&Receiver> = self
            .model
            .receivers
            .iter()
            .filter(|r| takes_files(r))
            .collect();
        match takers[..] {
            [] => {}
            [only] => {
                let id = only.id.clone();
                self.out.extend(self.model.cast(&id, files));
            }
            _ => self.view.dropped = Some(files),
        }
    }

    pub(super) fn file_button(&mut self, ui: &mut Ui, r: &Receiver) {
        let said = self.texts.t("show-file");
        let text = format!("{}  {said}", icon::FOLDER_OPEN);
        if widgets::named(widgets::wide(ui, &text), &said, &r.name).clicked() {
            self.pick_files(r, Pick::Files);
        }
        let said = self.texts.t("show-link");
        let text = format!("{}  {said}", icon::LINK);
        if widgets::named(widgets::wide(ui, &text), &said, &r.name).clicked() {
            self.view.link = Some((r.id.clone(), String::new()));
        }
        if r.able("doc") {
            let said = self.texts.t("present-file");
            let text = format!("{}  {said}", icon::PRESENTATION);
            if widgets::named(widgets::wide(ui, &text), &said, &r.name).clicked() {
                self.pick_files(r, Pick::Presentation);
            }
        }
    }

    pub(super) fn casting(&mut self, ui: &mut Ui, r: &Receiver, casting: Casting) {
        match casting {
            Casting::Sending(_) => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().color(self.p.accent_text));
                    ui.label(self.texts.t("sending"));
                });
                self.stop_file(ui, r, "cancel");
            }
            Casting::Media(playback) => {
                self.player(ui, r, playback);
                self.volume(ui, r);
                self.moves(ui, r);
            }
            Casting::Photo => {
                ui.label(self.texts.t("photo-on"));
                self.stop_file(ui, r, "stop");
            }
            Casting::Document { page, presenter } => {
                self.document(ui, r, page, presenter);
                self.stop_file(ui, r, "stop");
            }
            Casting::Failed(why) => {
                let details = self.texts.tf("failed-details", &[("reason", &why)]);
                widgets::note(
                    ui,
                    self.p.danger_wash,
                    self.p.danger,
                    icon::WARNING,
                    &self.texts.t("cast-failed"),
                    &[RichText::new(details).small().color(self.p.muted)],
                );
                let close = self.texts.t("close");
                if widgets::named(widgets::wide(ui, &close), &close, &r.name).clicked() {
                    self.model.dismiss_cast(&r.id);
                }
            }
        }
    }

    /// Page turning, and the presenter view again when presenting.
    fn document(
        &mut self,
        ui: &mut Ui,
        r: &Receiver,
        page: Option<String>,
        presenter: Option<String>,
    ) {
        match page.as_deref().and_then(|p| p.split_once('/')) {
            Some((page, pages)) => ui.label(
                self.texts
                    .tf("page-of", &[("page", page), ("pages", pages)]),
            ),
            None => ui.label(self.texts.t("document-on")),
        };
        ui.columns(2, |columns| {
            let turns = [
                (icon::BACK, self.texts.t("page-back"), false),
                (icon::FORWARD, self.texts.t("page-next"), true),
            ];
            for (ui, (glyph, name, forward)) in columns.iter_mut().zip(turns) {
                let text = format!("{glyph}  {name}");
                if widgets::named(widgets::wide(ui, &text), &name, &r.name).clicked() {
                    self.out.extend(self.model.turn(&r.id, forward));
                }
            }
        });
        if let Some(address) = presenter {
            let said = self.texts.t("presenter-view");
            if widgets::named(widgets::wide(ui, &said), &said, &r.name).clicked() {
                self.out.push(Command::Open(address));
            }
        }
    }

    fn stop_file(&mut self, ui: &mut Ui, r: &Receiver, what: &str) {
        let said = match what {
            "cancel" => self.texts.t("cancel"),
            _ => self.texts.t("stop"),
        };
        if widgets::named(widgets::wide(ui, &said), &said, &r.name).clicked() {
            self.out.extend(self.model.stop_cast(&r.id));
        }
    }

    /// Back, play or pause, forward and stop, with where it is.
    fn player(&mut self, ui: &mut Ui, r: &Receiver, playback: Playback) {
        if playback.state == State::Error {
            ui.label(RichText::new(self.texts.t("media-failed")).color(self.p.danger));
            return self.stop_file(ui, r, "stop");
        }
        // The TV did not open its player: the show waits there for someone to open Luch (PROTOCOL.md 4).
        if playback.state == State::Waiting {
            ui.label(RichText::new(self.texts.t("media-waiting")).color(self.p.accent_text));
            return self.stop_file(ui, r, "cancel");
        }
        if let Some(duration) = playback.duration {
            let position = playback.position_at(std::time::Instant::now());
            if playback.state == State::Playing && position < duration {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(250));
            }
            self.position(ui, r, position, duration);
        }
        let (middle, middle_name) = match playback.state {
            State::Playing | State::Loading => (icon::PAUSE, self.texts.t("pause")),
            State::Ended => (icon::REPLAY, self.texts.t("replay")),
            _ => (icon::PLAY, self.texts.t("play")),
        };
        let buttons = [
            (icon::REWIND, self.texts.t("back-10")),
            (middle, middle_name),
            (icon::FAST_FORWARD, self.texts.t("forward-10")),
            (icon::STOP, self.texts.t("stop")),
        ];
        let mut pressed = None;
        ui.columns(buttons.len(), |columns| {
            for (i, (ui, (glyph, name))) in columns.iter_mut().zip(&buttons).enumerate() {
                ui.vertical_centered(|ui| {
                    let b = widgets::icon_button(ui, glyph, name);
                    if widgets::named(b, name, &r.name).clicked() {
                        pressed = Some(i);
                    }
                });
            }
        });
        let commands = match pressed {
            Some(0) => self.model.skip(&r.id, -10),
            Some(1) => self.model.play_pause(&r.id),
            Some(2) => self.model.skip(&r.id, 10),
            Some(_) => self.model.stop_cast(&r.id),
            None => return,
        };
        self.out.extend(commands);
    }

    /// The slider and the times. While dragged it follows the hand, not the receiver; let go, it seeks.
    fn position(&mut self, ui: &mut Ui, r: &Receiver, position: f64, duration: f64) {
        let dragged = self.view.seek.as_ref().filter(|(id, _)| *id == r.id);
        let mut at = dragged.map_or(position, |(_, at)| *at);
        let name = format!("{}: {}", self.texts.t("position"), r.name);
        ui.horizontal(|ui| {
            ui.label(RichText::new(clock(at)).small().color(self.p.muted));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(clock(duration)).small().color(self.p.muted));
                ui.spacing_mut().slider_width = ui.available_width();
                ui.visuals_mut().selection.bg_fill = self.p.accent;
                let slider = ui.add(
                    egui::Slider::new(&mut at, 0.0..=duration)
                        .show_value(false)
                        .trailing_fill(true)
                        .handle_shape(egui::style::HandleShape::Circle),
                );
                slider.widget_info(|| WidgetInfo::labeled(Role::Slider, true, &name));
                if slider.dragged() {
                    self.view.seek = Some((r.id.clone(), at));
                } else if slider.drag_stopped() || slider.changed() {
                    self.view.seek = None;
                    self.out.extend(self.model.seek(&r.id, at));
                }
            });
        });
    }

    /// "Move to": the other TVs this computer's own show here may go to (PROTOCOL.md 4p), as luchd offers them; one
    /// that cannot take it is greyed out with why. luchd says how the move ended in a notification.
    pub(super) fn moves(&mut self, ui: &mut Ui, r: &Receiver) {
        // Before the entries: while it moves, the TV it goes to is left out of them, so there may be none.
        if self.model.moving.contains(&r.id) {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().color(self.p.accent_text));
                ui.label(self.texts.t("moving"));
            });
            return;
        }
        if r.moves.is_empty() {
            return;
        }
        ui.label(
            RichText::new(self.texts.t("move-to"))
                .small()
                .color(self.p.muted),
        );
        for m in &r.moves {
            let why = m.reason.as_deref().map(|reason| match reason {
                "does not play videos" => self.texts.t("move-no-video"),
                "cannot show this screen" => self.texts.t("move-no-screen"),
                "cannot play this sound" => self.texts.t("move-no-sound"),
                other => other.to_string(),
            });
            let said = self.texts.tf("move-to-tv", &[("name", &m.name)]);
            // A greyed one says why to a screen reader too.
            let said = match &why {
                Some(why) => format!("{said} ({why})"),
                None => said,
            };
            let text = match &why {
                Some(why) => format!("{}  {}  ({why})", icon::FORWARD, m.name),
                None => format!("{}  {}", icon::FORWARD, m.name),
            };
            let clicked = ui
                .add_enabled_ui(m.enabled, |ui| {
                    widgets::named(widgets::wide(ui, &text), &said, &r.name).clicked()
                })
                .inner;
            if clicked {
                self.out.extend(self.model.move_show(&r.id, &m.id));
            }
        }
    }

    /// Mute and the level, once the receiver has said it, where it can set it.
    pub(super) fn volume(&mut self, ui: &mut Ui, r: &Receiver) {
        let Some(volume) = self.model.volumes.get(&r.id).copied() else {
            return;
        };
        if !r.able("volume") {
            return;
        }
        ui.horizontal(|ui| {
            let (glyph, name) = if volume.muted {
                (icon::MUTED, self.texts.t("unmute"))
            } else {
                (icon::SPEAKER, self.texts.t("mute"))
            };
            let b = widgets::icon_button(ui, glyph, &name);
            if widgets::named(b, &name, &r.name).clicked() {
                self.out.extend(self.model.mute(&r.id, !volume.muted));
            }
            let dragged = self.view.volume.as_ref().filter(|(id, _)| *id == r.id);
            let mut level = dragged.map_or(volume.level, |(_, level)| *level);
            let said = format!("{}: {}", self.texts.t("volume"), r.name);
            ui.spacing_mut().slider_width = (ui.available_width() - 48.0).max(40.0);
            ui.visuals_mut().selection.bg_fill = self.p.accent;
            let slider = ui.add(
                egui::Slider::new(&mut level, 0..=100)
                    .show_value(false)
                    .trailing_fill(true)
                    .handle_shape(egui::style::HandleShape::Circle),
            );
            slider.widget_info(|| WidgetInfo::labeled(Role::Slider, true, &said));
            ui.label(
                RichText::new(format!("{level}%"))
                    .small()
                    .color(self.p.muted),
            );
            if slider.dragged() {
                self.view.volume = Some((r.id.clone(), level));
            } else if slider.drag_stopped() || slider.changed() {
                self.view.volume = None;
                self.out.extend(self.model.set_volume(&r.id, level));
            }
        });
    }
}
