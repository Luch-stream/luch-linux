//! The running window: what luchd says goes into the model, the model is drawn, and what it asks for goes back.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use eframe::egui;

use crate::{
    i18n::Texts,
    model::Model,
    prefs::{self, Look, Prefs},
    theme,
    ui::{self, View},
    worker::Worker,
};

pub struct App {
    /// Where the preferences are kept and what is there now.
    prefs_file: Option<PathBuf>,
    saved: Prefs,
    model: Model,
    view: View,
    texts: Texts,
    worker: Worker,
    logo: egui::TextureHandle,
}

impl App {
    pub fn new(cc: &eframe::CreationContext) -> App {
        theme::install(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        let prefs_file = prefs::path(|name| std::env::var_os(name));
        let saved = prefs_file
            .as_deref()
            .map_or_else(Prefs::default, Prefs::load);
        App {
            prefs_file,
            saved,
            model: Model::default(),
            view: View {
                prefs: saved,
                ..View::default()
            },
            texts: Texts::chosen(saved.language),
            worker: Worker::start(move || ctx.request_repaint()),
            logo: theme::logo(&cc.egui_ctx),
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let now = Instant::now();
        let events: Vec<_> = self.worker.events().collect();
        for event in events {
            let commands = self.model.apply(event, now);
            self.worker.send(commands);
        }
        self.model.tick(now);
        self.worker.send(self.model.watch_changed());
        // A show on its way can also end by time passing.
        if !self.model.watched().is_empty() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        // Without a portal to ask, dark.
        let dark = match self.view.prefs.look {
            Look::System => self.model.dark_desktop.unwrap_or(true),
            look => look == Look::Dark,
        };
        ui.ctx().set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let commands = ui::draw(
            ui,
            &mut self.model,
            &mut self.view,
            &self.texts,
            Some(&self.logo),
        );
        self.worker.send(commands);
        self.worker.send(self.model.watch_changed());
        self.keep_prefs();
    }
}

impl App {
    /// Writes a changed choice at once; a write that fails is told and not tried again.
    fn keep_prefs(&mut self) {
        if self.view.prefs == self.saved {
            return;
        }
        if self.view.prefs.language != self.saved.language {
            self.texts = Texts::chosen(self.view.prefs.language);
        }
        self.saved = self.view.prefs;
        if let Some(file) = &self.prefs_file {
            if let Err(e) = self.saved.save(file) {
                self.model.error = Some(format!("{}: {e}", file.display()));
            }
        }
    }
}
