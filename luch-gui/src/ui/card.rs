//! A receiver and what is shown on it.

use eframe::egui::{
    self, vec2, Align, Align2, Color32, CornerRadius, FontId, Layout, RichText, Role, Sense,
    Stroke, StrokeKind, Ui, WidgetInfo,
};

use super::{cast::takes_files, widgets, Draw};
use crate::{
    messages::{Command, Pick},
    model::{Casting, Show},
    receivers::Receiver,
    stats::Stats,
    theme::{bold, icon},
};

/// What the arrow at the end of a card's top line takes, alone and with the button before it.
const ARROW: f32 = 44.0;
const BUTTONS: f32 = 156.0;

impl Draw<'_> {
    pub(super) fn receiver(&mut self, ui: &mut Ui, r: &Receiver) {
        let show = self.model.show(&r.id).cloned();
        let casting = self.model.casting(&r.id).cloned();
        let live = matches!(show, Some(Show::Showing(_)))
            || matches!(
                casting,
                Some(Casting::Media(_) | Casting::Photo | Casting::Document { .. })
            );
        let p = self.p;
        widgets::card(ui, &p, live, |ui| {
            self.top_line(ui, r, show.as_ref(), casting.is_some(), live);
            let open = r.can_mirror() && self.view.open.contains(&r.id);
            if let Some(casting) = casting {
                self.casting(ui, r, casting);
            } else {
                self.ways(ui, r, show, open);
            }
            if open {
                self.details(ui, r);
            }
        });
    }

    /// The source the main button shows: the quickest this computer has that works now.
    pub(super) fn main_source(&self) -> Option<String> {
        // Without its right the fast mode's helper cannot read the screen.
        let fast = self.model.update.setcap.is_none();
        ["fast", "monitor"]
            .into_iter()
            .filter(|s| fast || *s != "fast")
            .find(|s| self.model.sources.iter().any(|have| have == s))
            .map(String::from)
            .or_else(|| self.model.sources.first().cloned())
    }

    /// The ways to show something, or what a show is doing.
    fn ways(&mut self, ui: &mut Ui, r: &Receiver, show: Option<Show>, open: bool) {
        let always = !self.view.prefs.compact;
        match show {
            None if r.can_mirror() => {
                if always {
                    self.main_way(ui, r);
                }
                if always || open {
                    self.other_ways(ui, r);
                    if takes_files(r) {
                        self.file_button(ui, r);
                    }
                }
            }
            // A TV without Luch: files only.
            None if always && takes_files(r) => self.file_button(ui, r),
            None => {}
            Some(show) => {
                // What failed one way may work another.
                let others = matches!(show, Show::Failed(_)) && (open || always);
                self.state(ui, r, show);
                if others {
                    self.other_ways(ui, r);
                }
            }
        }
    }

    fn top_line(
        &mut self,
        ui: &mut Ui,
        r: &Receiver,
        show: Option<&Show>,
        casting: bool,
        live: bool,
    ) {
        // Compact: the main button sits in the top line, the rest opens under the arrow.
        let idle = show.is_none() && !casting;
        let ready = self.view.prefs.compact && idle && (r.can_mirror() || takes_files(r));
        let buttons_width = match (r.can_mirror(), ready) {
            (false, false) => 0.0,
            (true, false) => ARROW,
            (false, true) => BUTTONS - ARROW,
            (true, true) => BUTTONS,
        };
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
            let (back, fore) = if live {
                (self.p.accent_wash, self.p.accent_text)
            } else {
                (self.p.control, self.p.muted)
            };
            // Luch's icons, as every platform draws them (luch-parity spec/icons.json): showing now, else its kind.
            let id = if live {
                "state-showing"
            } else {
                crate::icons::kind(&r.name, &r.model, None, false, true)
            };
            ui.painter().rect_filled(rect, CornerRadius::same(10), back);
            if let Some(t) = crate::icons::texture(ui.ctx(), id) {
                let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                ui.painter().image(
                    t.id(),
                    egui::Rect::from_center_size(rect.center(), vec2(22.0, 22.0)),
                    uv,
                    fore,
                );
            }
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.set_max_width((ui.available_width() - buttons_width).max(0.0));
                ui.spacing_mut().item_spacing.y = 1.0;
                let name = RichText::new(&r.name).family(bold()).size(15.0);
                ui.add(egui::Label::new(name).truncate());
                let (line, color) = if casting && live {
                    (self.texts.t("casting"), self.p.accent_text)
                } else if live {
                    (self.texts.t("showing"), self.p.accent_text)
                } else if !r.can_mirror() && !takes_files(r) {
                    (self.texts.t("no-mirror"), self.p.muted)
                } else if !r.model.is_empty() {
                    (r.model.clone(), self.p.muted)
                } else if r.is_projector() {
                    (self.texts.t("projector"), self.p.muted)
                } else {
                    (self.texts.t("tv"), self.p.muted)
                };
                ui.label(RichText::new(r.with_levels(line)).small().color(color));
            });
            if r.can_mirror() || ready {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if r.can_mirror() {
                        self.arrow(ui, r);
                    }
                    if ready && r.can_mirror() {
                        self.show_button(ui, r);
                    } else if ready {
                        self.short_file_button(ui, r);
                    }
                });
            }
        });
    }

    /// Opens the card for the other ways to show and the receiver's settings.
    fn arrow(&mut self, ui: &mut Ui, r: &Receiver) {
        let open = self.view.open.contains(&r.id);
        let (glyph, name) = match (self.view.prefs.compact, open) {
            // The full card has every way in view already: only the settings open.
            (false, _) => (icon::SLIDERS, self.texts.t("sound-and-picture")),
            (true, false) => (icon::MORE, self.texts.t("more")),
            (true, true) => (icon::LESS, self.texts.t("less")),
        };
        if widgets::named(widgets::icon_button(ui, glyph, &name), &name, &r.name).clicked() {
            if open {
                self.view.open.remove(&r.id);
            } else {
                self.view.open.insert(r.id.clone());
                // Read again each time: the sizes are known only after a first connection.
                self.out.push(Command::Load(r.id.clone()));
                self.out.push(Command::LoadInfo(r.id.clone()));
                if r.able("volume") {
                    self.out.push(Command::LoadVolume(r.id.clone()));
                }
            }
        }
    }

    /// In the top line of a TV that only takes files.
    fn short_file_button(&mut self, ui: &mut Ui, r: &Receiver) {
        let text = self.texts.t("file");
        let said = self.texts.t("show-file");
        ui.allocate_ui(vec2(104.0, 40.0), |ui| {
            if widgets::named(widgets::primary(ui, &self.p, &text), &said, &r.name).clicked() {
                self.pick_files(r, Pick::Files);
            }
        });
    }

    fn show_button(&mut self, ui: &mut Ui, r: &Receiver) {
        let Some(source) = self.main_source() else {
            return;
        };
        let text = self.texts.t("show");
        let said = text.clone();
        ui.allocate_ui(vec2(104.0, 40.0), |ui| {
            if widgets::named(widgets::primary(ui, &self.p, &text), &said, &r.name).clicked() {
                self.start(r, &source);
            }
        });
    }

    /// The full card's main button, across its width.
    fn main_way(&mut self, ui: &mut Ui, r: &Receiver) {
        let Some(source) = self.main_source() else {
            return;
        };
        let said = self.texts.t("show-screen");
        let text = format!("{}  {said}", icon::SCREENCAST);
        if widgets::named(widgets::primary(ui, &self.p, &text), &said, &r.name).clicked() {
            self.start(r, &source);
        }
    }

    fn start(&mut self, r: &Receiver, source: &str) {
        // X11 without the portal: which window, or which monitor, is asked here (the lists are read again).
        if self.model.screens.asks(source) {
            self.view.pick_screen = Some((r.id.clone(), source.to_string()));
            self.out.push(Command::LoadScreens);
            return;
        }
        self.start_source(&r.id, source);
    }

    /// A show of `source` (a picked one may name its monitor or window) on the receiver `id`.
    pub(super) fn start_source(&mut self, id: &str, source: &str) {
        let request = self.model.request(id, source);
        if self.model.busy_besides(id).is_empty() {
            self.out.extend(self.model.start(request));
        } else {
            self.view.second = Some(request);
        }
    }

    /// The sources besides the main one.
    fn other_ways(&mut self, ui: &mut Ui, r: &Receiver) {
        let main = self.main_source();
        // In the window's order, not that of Sources(), and only those this computer offers.
        let others: Vec<(&str, &str, String)> = [
            ("monitor", icon::MONITOR, self.texts.t("source-monitor")),
            ("window", icon::WINDOW, self.texts.t("source-window")),
            (
                "virtual",
                icon::SECOND_SCREEN,
                self.texts.t("source-virtual"),
            ),
            ("fast169", icon::SCREENCAST, self.texts.t("source-fast169")),
            // Not in Sources(): any computer can send its sound alone, to a Luch receiver that plays it.
            ("audio", icon::SPEAKER, self.texts.t("source-audio")),
        ]
        .into_iter()
        .filter(|(source, ..)| main.as_deref() != Some(source))
        .filter(|(source, ..)| *source == "audio" || self.model.sources.iter().any(|s| s == source))
        .collect();
        if others.is_empty() {
            return;
        }
        // Three to a row; four as two and two.
        let per_row = if others.len() == 4 { 2 } else { 3 };
        for row in others.chunks(per_row) {
            ui.columns(row.len(), |columns| {
                for (ui, (source, glyph, text)) in columns.iter_mut().zip(row) {
                    if widgets::named(self.tile(ui, glyph, text), text, &r.name).clicked() {
                        self.start(r, source);
                    }
                }
            });
        }
    }

    /// A quiet button with the icon above its label.
    fn tile(&self, ui: &mut Ui, glyph: &str, label: &str) -> egui::Response {
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::click());
        r.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
        let hot = r.hovered() || r.has_focus();
        let stroke = if r.has_focus() {
            Stroke::new(2.0, self.p.accent_text)
        } else {
            Stroke::new(
                1.0,
                if hot {
                    self.p.control_hover
                } else {
                    self.p.border
                },
            )
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(8),
            if hot {
                self.p.control_hover
            } else {
                Color32::TRANSPARENT
            },
            stroke,
            StrokeKind::Inside,
        );
        ui.painter().text(
            rect.center_top() + vec2(0.0, 19.0),
            Align2::CENTER_CENTER,
            glyph,
            FontId::proportional(19.0),
            self.p.muted,
        );
        ui.painter().text(
            rect.center_bottom() - vec2(0.0, 14.0),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(12.0),
            self.p.text,
        );
        r
    }

    fn state(&mut self, ui: &mut Ui, r: &Receiver, show: Show) {
        // The button under the state: what it shows and what a screen reader says.
        let mut stop = None;
        match show {
            Show::Starting { .. } | Show::Ending(_) => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().color(self.p.accent_text));
                    ui.label(self.texts.t("starting"));
                });
                let cancel = self.texts.t("cancel");
                stop = Some((cancel.clone(), cancel));
            }
            Show::Waiting { click } => {
                // Where luchd records the X server itself (LUCH-44) no dialog opens: it waits for a click on a window.
                let (title, text) = if !click {
                    (self.texts.t("waiting-title"), self.texts.t("waiting-text"))
                } else {
                    (
                        self.texts.t("waiting-click-title"),
                        self.texts.t("waiting-click-text"),
                    )
                };
                widgets::note(
                    ui,
                    self.p.accent_wash,
                    self.p.accent_text,
                    icon::MONITOR,
                    &title,
                    &[RichText::new(text)],
                );
                let cancel = self.texts.t("cancel");
                stop = Some((cancel.clone(), cancel));
            }
            Show::Showing(stats) if stats.group.is_some() => {
                self.in_group(ui, r);
                let said = self.texts.t("group-stop");
                stop = Some((format!("{}  {said}", icon::STOP), said));
            }
            Show::Showing(stats) => {
                if self.model.sound_only(&r.id) {
                    ui.label(self.texts.t("sound-playing"));
                } else {
                    self.numbers(ui, &stats);
                }
                self.moves(ui, r);
                let said = self.texts.t("stop");
                stop = Some((format!("{}  {said}", icon::STOP), said));
            }
            Show::Stopping { .. } => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().color(self.p.accent_text));
                    ui.label(self.texts.t("stopping"));
                });
            }
            Show::Failed(reason) => self.failure(ui, r, &reason),
        }
        if let Some((text, said)) = stop {
            if widgets::named(widgets::wide(ui, &text), &said, &r.name).clicked() {
                self.out.extend(self.model.stop(&r.id));
            }
        }
    }

    /// A member of a group: who it plays with, and the way to the group.
    fn in_group(&mut self, ui: &mut Ui, r: &Receiver) {
        let others: Vec<String> = self
            .model
            .group_of(&r.id)
            .into_iter()
            .flat_map(|g| &g.members)
            .filter(|m| m.id != r.id)
            .map(|m| m.name.clone())
            .collect();
        if !others.is_empty() {
            let names = others.join(", ");
            ui.label(self.texts.tf("group-with", &[("names", &names)]));
        }
        let said = self.texts.t("group-manage");
        let text = format!("{}  {said}", icon::BROADCAST);
        if widgets::named(widgets::wide(ui, &text), &said, &r.name).clicked() {
            self.open_group();
        }
    }

    fn numbers(&self, ui: &mut Ui, stats: &Stats) {
        let mut numbers = Vec::new();
        if stats.fps > 0 {
            numbers.push((stats.fps.to_string(), self.texts.t("stat-fps")));
        }
        if let Some(ms) = stats.latency_ms {
            let delay = self.texts.tf("milliseconds", &[("ms", &ms.to_string())]);
            numbers.push((delay, self.texts.t("stat-delay")));
        }
        if let Some((_, height)) = stats.res.as_deref().and_then(|r| r.split_once('x')) {
            numbers.push((format!("{height}p"), self.texts.t("stat-picture")));
        }
        if numbers.is_empty() {
            return;
        }
        ui.columns(numbers.len(), |columns| {
            for (ui, (value, caption)) in columns.iter_mut().zip(&numbers) {
                ui.vertical_centered(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.label(RichText::new(value).family(bold()).size(18.0));
                    ui.label(RichText::new(caption).small().color(self.p.muted));
                });
            }
        });
    }

    /// Why a show ended: ends that are nobody's failure are told calmly; a failure without a reason says what to
    /// check. luchd's own words go below for whoever wants them.
    fn failure(&mut self, ui: &mut Ui, r: &Receiver, reason: &str) {
        // luchd's words (mirror.rs; p2p/nm.rs NOT_READY: this computer's Wi-Fi Direct while wpa_supplicant restarts,
        // told in the window's language, nothing failed to report).
        let not_ready = reason.contains("Wi-Fi Direct on this computer isn't ready");
        let (title, calm) = if not_ready {
            (self.texts.t("p2p-not-ready-title"), true)
        } else if reason.starts_with("the receiver ended it: ") {
            (self.texts.t("ended-title"), true)
        } else if reason.contains("the screen is off or asleep") {
            (self.texts.t("screen-off"), true)
        } else {
            (self.texts.t("failed-title"), false)
        };
        let line = if not_ready {
            RichText::new(self.texts.t("p2p-not-ready-text"))
        } else if reason.is_empty() {
            RichText::new(self.texts.t("failed-text"))
        } else {
            let details = self.texts.tf("failed-details", &[("reason", reason)]);
            RichText::new(details).small().color(self.p.muted)
        };
        let (back, fore, glyph) = if calm {
            (self.p.accent_wash, self.p.accent_text, icon::TV)
        } else {
            (self.p.danger_wash, self.p.danger, icon::WARNING)
        };
        widgets::note(ui, back, fore, glyph, &title, &[line]);
        let retry = self.texts.t("retry");
        if widgets::named(widgets::primary(ui, &self.p, &retry), &retry, &r.name).clicked() {
            self.out.extend(self.model.retry(&r.id));
        }
        let close = self.texts.t("close");
        if widgets::named(widgets::wide(ui, &close), &close, &r.name).clicked() {
            self.model.dismiss(&r.id);
        }
    }
}
