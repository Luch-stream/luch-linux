//! A receiver's own settings, under its arrow: sound, codec and the size of the picture.

use eframe::egui::{RichText, Ui};

use super::{widgets, Draw};
use crate::{messages::ReceiverSettings, receivers::Receiver, theme::icon};

impl Draw<'_> {
    pub(super) fn details(&mut self, ui: &mut Ui, r: &Receiver) {
        ui.separator();
        let Some(settings) = self.model.receiver_settings.get(&r.id).cloned() else {
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(self.texts.t("reading"))
                        .small()
                        .color(self.p.muted),
                );
                ui.spinner();
            });
            return;
        };
        self.sound(ui, r, &settings);
        self.volume(ui, r);
        // What is seldom needed waits one step further.
        if self.more_settings(ui, r) {
            self.codec(ui, r, &settings);
            self.size(ui, r, &settings);
            self.tv(ui, r);
        }
        if self.model.show(&r.id).is_some() {
            let note = RichText::new(self.texts.t("next-show")).small();
            ui.label(note.color(self.p.muted));
        }
    }

    /// "More Settings", open or not.
    fn more_settings(&mut self, ui: &mut Ui, r: &Receiver) -> bool {
        let mut open = self.view.more.contains(&r.id);
        let said = self.texts.t("more-settings");
        let caret = if open { icon::LESS } else { icon::MORE };
        let text = format!("{said}  {caret}");
        if widgets::named(widgets::wide(ui, &text), &said, &r.name).clicked() {
            open = !open;
            if open {
                self.view.more.insert(r.id.clone());
            } else {
                self.view.more.remove(&r.id);
            }
        }
        open
    }

    fn sound(&mut self, ui: &mut Ui, r: &Receiver, settings: &ReceiverSettings) {
        let modes = [
            (
                "auto",
                self.texts.t("sound-auto"),
                self.texts.t("sound-auto-hint"),
            ),
            (
                "on",
                self.texts.t("sound-on"),
                self.texts.t("sound-on-hint"),
            ),
            (
                "sync",
                self.texts.t("sound-sync"),
                self.texts.t("sound-sync-hint"),
            ),
            (
                "off",
                self.texts.t("sound-off"),
                self.texts.t("sound-off-hint"),
            ),
        ];
        ui.label(self.texts.t("sound"));
        let mut chosen = modes
            .iter()
            .position(|(mode, ..)| *mode == settings.audio)
            .unwrap_or(0);
        let names: Vec<&str> = modes.iter().map(|(_, name, _)| name.as_str()).collect();
        if widgets::segmented(ui, &self.p, &names, &mut chosen) {
            self.out
                .extend(self.model.set_audio(&r.id, modes[chosen].0));
        }
        let hint = RichText::new(&modes[chosen].2).small();
        ui.label(hint.color(self.p.muted));
        // The other choices reach a running show at once; this one is the receiver's own setting.
        if modes[chosen].0 == "sync" && self.model.show(&r.id).is_some() {
            let when = RichText::new(self.texts.t("sound-next")).small();
            ui.label(when.color(self.p.muted));
        }
    }

    fn codec(&mut self, ui: &mut Ui, r: &Receiver, settings: &ReceiverSettings) {
        let codecs = ["auto", "avc", "hevc", "av1"];
        let names = [
            self.texts.t("codec-auto"),
            "H.264".into(),
            "HEVC".into(),
            "AV1".into(),
        ];
        let mut chosen = codecs
            .iter()
            .position(|c| *c == settings.codec)
            .unwrap_or(0);
        let label = self.texts.t("codec");
        if widgets::combo(ui, (&r.id, "codec"), label, &names, &mut chosen) {
            self.out.extend(self.model.set_codec(&r.id, codecs[chosen]));
        }
    }

    fn size(&mut self, ui: &mut Ui, r: &Receiver, settings: &ReceiverSettings) {
        let mut names = vec![self.texts.t("size-default")];
        names.extend(settings.sizes.iter().map(|(w, h)| format!("{w} × {h}")));
        let current = self.model.size(&r.id);
        let mut chosen = settings
            .sizes
            .iter()
            .position(|s| Some(*s) == current)
            .map_or(0, |i| i + 1);
        let label = self.texts.t("size");
        if widgets::combo(ui, (&r.id, "size"), label, &names, &mut chosen) {
            let size = chosen.checked_sub(1).map(|i| settings.sizes[i]);
            self.model.set_size(&r.id, size);
        }
    }
}
