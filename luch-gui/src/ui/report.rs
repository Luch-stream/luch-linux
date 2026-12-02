//! The dialog for reporting a problem.

use eframe::egui::{self, Context, RichText, Ui};

use super::{widgets, Draw};
use crate::{messages::Command, report::Report, theme::bold};

impl Draw<'_> {
    pub(super) fn report_card(&mut self, ui: &mut Ui) {
        if widgets::wide(ui, &self.texts.t("report")).clicked() {
            self.view.report = Some(String::new());
            self.model.report = None;
        }
    }

    pub(super) fn report_dialog(&mut self, ctx: &Context) {
        if self.view.report.is_none() {
            return;
        }
        let mut done = false;
        let closed = self.dialog(ctx, |d, ui| {
            let title = ui
                .label(
                    RichText::new(d.texts.t("report-title"))
                        .family(bold())
                        .size(17.0),
                )
                .id;
            match d.model.report.clone() {
                None => d.describe(ui, title),
                Some(Report::Writing) => {
                    ui.label(d.texts.t("report-writing"));
                    ui.spinner();
                }
                Some(Report::Written(written)) => {
                    ui.label(d.texts.tf("report-written", &[("path", &written.path)]));
                    if widgets::wide(ui, &d.texts.t("report-folder")).clicked() {
                        let folder = std::path::Path::new(&written.path).parent();
                        if let Some(folder) = folder.and_then(|f| f.to_str()) {
                            d.out.push(Command::Open(folder.into()));
                        }
                    }
                    if written.can_send {
                        ui.label(RichText::new(d.texts.t("report-send-hint")).small());
                        if widgets::primary(ui, &d.p, &d.texts.t("report-send")).clicked() {
                            d.out.extend(d.model.send_report());
                        }
                    }
                }
                Some(Report::Sending(_)) => {
                    ui.label(d.texts.t("report-sending"));
                    ui.spinner();
                }
                Some(Report::Sent(number)) => {
                    ui.label(d.texts.tf("report-sent", &[("number", &number)]));
                }
                Some(Report::Failed(why)) => {
                    let why = d.texts.tf("failed-details", &[("reason", &why)]);
                    ui.label(RichText::new(why).color(d.p.danger));
                }
            }
            done = widgets::wide(ui, &d.texts.t("close")).clicked();
        });
        if done || closed {
            self.view.report = None;
        }
    }

    fn describe(&mut self, ui: &mut Ui, title: egui::Id) {
        ui.label(self.texts.t("report-text"));
        if let Some(what) = &mut self.view.report {
            ui.add(
                egui::TextEdit::multiline(what)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(title);
        }
        if widgets::primary(ui, &self.p, &self.texts.t("report-write")).clicked() {
            let what = self.view.report.clone().unwrap_or_default();
            self.out.extend(self.model.write_report(&what));
        }
    }
}
