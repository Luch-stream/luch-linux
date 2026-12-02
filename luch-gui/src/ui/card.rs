//! A receiver and what is shown on it.

use eframe::egui::{
    self, vec2, Align, Align2, Color32, CornerRadius, FontId, Layout, RichText, Role, Sense,
    Stroke, StrokeKind, Ui, WidgetInfo,
};

use super::{widgets, Draw};
use crate::{
    model::Show,
    receivers::Receiver,
    stats::Stats,
    theme::{bold, icon},
};

/// What the button in the card's top line takes: with the arrow beside it.
const BUTTONS: f32 = 156.0;

impl Draw<'_> {
    pub(super) fn receiver(&mut self, ui: &mut Ui, r: &Receiver) {
        let show = self.model.show(&r.id).cloned();
        let live = matches!(show, Some(Show::Showing(_)));
        let p = self.p;
        widgets::card(ui, &p, live, |ui| {
            self.top_line(ui, r, show.as_ref());
            match show {
                None => self.other_ways(ui, r),
                Some(show) => self.state(ui, r, show),
            }
        });
    }

    /// The source the main button shows: the quickest this computer has.
    fn main_source(&self) -> Option<String> {
        ["fast", "monitor"]
            .into_iter()
            .find(|s| self.model.sources.iter().any(|have| have == s))
            .map(String::from)
            .or_else(|| self.model.sources.first().cloned())
    }

    fn top_line(&mut self, ui: &mut Ui, r: &Receiver, show: Option<&Show>) {
        let live = matches!(show, Some(Show::Showing(_)));
        let ready = show.is_none() && r.can_mirror();
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
            let (back, fore) = if live {
                (self.p.accent_wash, self.p.accent_text)
            } else {
                (self.p.control, self.p.muted)
            };
            let glyph = if r.is_projector() {
                icon::PROJECTOR
            } else {
                icon::TV
            };
            ui.painter().rect_filled(rect, CornerRadius::same(10), back);
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                glyph,
                FontId::proportional(22.0),
                fore,
            );
            ui.add_space(4.0);
            ui.vertical(|ui| {
                let buttons = if ready { BUTTONS } else { 0.0 };
                ui.set_max_width((ui.available_width() - buttons).max(0.0));
                ui.spacing_mut().item_spacing.y = 1.0;
                let name = RichText::new(&r.name).family(bold()).size(15.0);
                ui.add(egui::Label::new(name).truncate());
                let (line, color) = if live {
                    (self.texts.t("showing"), self.p.accent_text)
                } else if !r.can_mirror() {
                    (self.texts.t("no-mirror"), self.p.muted)
                } else if !r.model.is_empty() {
                    (r.model.clone(), self.p.muted)
                } else if r.is_projector() {
                    (self.texts.t("projector"), self.p.muted)
                } else {
                    (self.texts.t("tv"), self.p.muted)
                };
                ui.label(RichText::new(line).small().color(color));
            });
            if ready {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    self.show_and_arrow(ui, r);
                });
            }
        });
    }

    fn show_and_arrow(&mut self, ui: &mut Ui, r: &Receiver) {
        let open = self.view.open.contains(&r.id);
        let (glyph, name) = if open {
            (icon::LESS, self.texts.t("less"))
        } else {
            (icon::MORE, self.texts.t("more"))
        };
        if widgets::icon_button(ui, glyph, &name).clicked() {
            if open {
                self.view.open.remove(&r.id);
            } else {
                self.view.open.insert(r.id.clone());
            }
        }
        let Some(source) = self.main_source() else {
            return;
        };
        let text = self.texts.t("show");
        ui.allocate_ui(vec2(104.0, 40.0), |ui| {
            if widgets::primary(ui, &self.p, &text).clicked() {
                self.start(r, &source);
            }
        });
    }

    fn start(&mut self, r: &Receiver, source: &str) {
        let request = self.model.request(&r.id, source);
        self.out.extend(self.model.start(request));
    }

    /// The sources besides the main one, shown when the card is open.
    fn other_ways(&mut self, ui: &mut Ui, r: &Receiver) {
        if !r.can_mirror() || !self.view.open.contains(&r.id) {
            return;
        }
        let main = self.main_source();
        let others: Vec<(String, &str, String)> = self
            .model
            .sources
            .iter()
            .filter(|s| Some(*s) != main.as_ref())
            .filter_map(|s| {
                let (glyph, text) = match s.as_str() {
                    "monitor" => (icon::MONITOR, self.texts.t("source-monitor")),
                    "window" => (icon::WINDOW, self.texts.t("source-window")),
                    "virtual" => (icon::SECOND_SCREEN, self.texts.t("source-virtual")),
                    "fast169" => (icon::SCREENCAST, self.texts.t("source-fast169")),
                    // A source this window does not know yet.
                    _ => return None,
                };
                Some((s.clone(), glyph, text))
            })
            .collect();
        if others.is_empty() {
            return;
        }
        ui.columns(others.len(), |columns| {
            for (ui, (source, glyph, text)) in columns.iter_mut().zip(&others) {
                if self.tile(ui, glyph, text).clicked() {
                    self.start(r, source);
                }
            }
        });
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
        let mut stop = None;
        match show {
            Show::Starting { .. } | Show::Ending(_) => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().color(self.p.accent_text));
                    ui.label(self.texts.t("starting"));
                });
                stop = Some(self.texts.t("cancel"));
            }
            Show::Waiting => {
                widgets::note(
                    ui,
                    self.p.accent_wash,
                    self.p.accent_text,
                    icon::MONITOR,
                    &self.texts.t("waiting-title"),
                    &[self.texts.t("waiting-text")],
                );
                stop = Some(self.texts.t("cancel"));
            }
            Show::Showing(stats) => {
                self.numbers(ui, &stats);
                stop = Some(format!("{}  {}", icon::STOP, self.texts.t("stop")));
            }
            Show::Stopping => {
                ui.vertical_centered(|ui| ui.spinner());
            }
            Show::Failed(reason) => self.failure(ui, r, &reason),
        }
        if let Some(text) = stop {
            if widgets::wide(ui, &text).clicked() {
                self.out.extend(self.model.stop(&r.id));
            }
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

    /// What failed, what to check, and luchd's own words for whoever wants them.
    fn failure(&mut self, ui: &mut Ui, r: &Receiver, reason: &str) {
        let mut lines = vec![self.texts.t("failed-text")];
        if !reason.is_empty() {
            lines.push(self.texts.tf("failed-details", &[("reason", reason)]));
        }
        widgets::note(
            ui,
            self.p.danger_wash,
            self.p.danger,
            icon::WARNING,
            &self.texts.t("failed-title"),
            &lines,
        );
        if widgets::primary(ui, &self.p, &self.texts.t("retry")).clicked() {
            self.out.extend(self.model.retry(&r.id));
        }
        if widgets::wide(ui, &self.texts.t("close")).clicked() {
            self.model.dismiss(&r.id);
        }
    }
}
