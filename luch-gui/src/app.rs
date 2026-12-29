//! The running window: what luchd says goes into the model, the model is drawn, and what it asks for goes back.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use eframe::egui;

use crate::{
    i18n::Texts,
    messages::Command,
    model::Model,
    prefs::{self, Look, Prefs},
    raise,
    single::{Action, Activations, Asked},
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
    /// Asks for this window from outside: the tray icon, a second start.
    activations: Option<Activations>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext, activations: Option<Activations>) -> App {
        theme::install(&cc.egui_ctx);
        if let Some(activations) = &activations {
            activations.wake(cc.egui_ctx.clone());
        }
        let ctx = cc.egui_ctx.clone();
        let prefs_file = prefs::path(|name| std::env::var_os(name));
        let saved = prefs_file
            .as_deref()
            .map_or_else(Prefs::default, Prefs::load);
        let mut model = Model::default();
        model.ways = prefs::ways_path(|name| std::env::var_os(name))
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|t| prefs::parse_ways(&t))
            .unwrap_or_default();
        let commands = start_luch(&mut model);
        let worker = Worker::start(move || ctx.request_repaint());
        worker.send(commands);
        App {
            prefs_file,
            saved,
            model,
            view: View {
                prefs: saved,
                ..View::default()
            },
            texts: Texts::chosen(saved.language),
            worker,
            logo: theme::logo(&cc.egui_ctx),
            activations,
        }
    }
}

/// Opening the window starts Luch, where its service does not run. Not in a Flatpak: there is no `systemctl` in it,
/// and an error would greet the person each time; the button stays.
fn start_luch(model: &mut Model) -> Vec<Command> {
    if std::path::Path::new("/.flatpak-info").exists() {
        return Vec::new();
    }
    model.opened()
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.come_forward(ctx, frame);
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
    /// Shows the window again when it is asked for, or closes it when Luch is quit.
    fn come_forward(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let Some(activations) = &self.activations else {
            return;
        };
        let asked: Vec<_> = activations.pending().collect();
        for Asked { action, token } in asked {
            match action {
                Action::Quit => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                Action::Settings => {
                    self.view.settings = true;
                    let commands = self.model.open_settings();
                    self.worker.send(commands);
                }
                Action::Ask => {
                    self.view.open_ask();
                    let commands = self.model.look_for_sources();
                    self.worker.send(commands);
                }
                Action::Show => {}
            }
            let commands = start_luch(&mut self.model);
            self.worker.send(commands);
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            // Without a token the compositor would not move it: ask to be noticed instead.
            if !token.is_some_and(|token| raise::raise(frame, &token)) {
                let notice = egui::UserAttentionType::Informational;
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(notice));
            }
        }
    }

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
