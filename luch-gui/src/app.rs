//! The running window: what luchd says goes into the model, the model is drawn, and what it asks for goes back.

use std::time::{Duration, Instant};

use eframe::egui;

use crate::{
    i18n::Texts,
    model::Model,
    theme,
    ui::{self, View},
    worker::Worker,
};

pub struct App {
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
        App {
            model: Model::default(),
            view: View::default(),
            texts: Texts::system(),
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
        let commands = ui::draw(
            ui,
            &mut self.model,
            &mut self.view,
            &self.texts,
            Some(&self.logo),
        );
        self.worker.send(commands);
        self.worker.send(self.model.watch_changed());
    }
}
