//! The page of phones' cameras: a phone as this computer's webcam and microphone (docs/camera.md), what it shows
//! now, and its settings.

use eframe::egui::{self, vec2, Color32, CornerRadius, RichText, Slider, Ui};

use super::{widgets, Draw};
use crate::{
    camera::{self, Mode, Phone},
    theme::{bold, icon},
};

impl Draw<'_> {
    /// The way to the page, on the main one: only while a phone offers its camera or is enabled.
    pub(super) fn camera_entry(&mut self, ui: &mut Ui) {
        if !self.model.any_camera() {
            return;
        }
        let said = self.texts.t("camera-entry");
        let text = format!("{}  {said}", icon::CAMERA);
        if widgets::words(widgets::wide(ui, &text), &said).clicked() {
            self.open_cameras();
        }
    }

    pub(super) fn open_cameras(&mut self) {
        self.view.camera = true;
        self.view.settings = false;
        self.view.group = false;
        self.out.push(crate::messages::Command::LoadCameras);
    }

    pub(super) fn camera_page(&mut self, ui: &mut Ui) {
        let now = std::time::Instant::now();
        self.out.extend(self.model.cameras_tick(now));
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
        let phones = self.model.cameras.phones.clone().unwrap_or_default();
        if phones.is_empty() {
            let p = self.p;
            widgets::card(ui, &p, false, |ui| {
                ui.label(RichText::new(self.texts.t("camera-none")).family(bold()));
                ui.label(RichText::new(self.texts.t("camera-none-hint")).color(self.p.muted));
            });
            return;
        }
        let hint = RichText::new(self.texts.t("camera-about")).small();
        ui.label(hint.color(self.p.muted));
        for phone in &phones {
            self.camera_card(ui, phone);
        }
    }

    fn camera_card(&mut self, ui: &mut Ui, phone: &Phone) {
        let p = self.p;
        let on = phone.state.as_ref().is_some_and(camera::State::on);
        widgets::card(ui, &p, on, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon::CAMERA).size(20.0));
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(RichText::new(&phone.name).family(bold()));
                    let state = self.state_words(phone);
                    let color = match phone.state.as_ref().map(|s| s.state.as_str()) {
                        Some("on") => self.p.accent_text,
                        _ => self.p.muted,
                    };
                    ui.label(RichText::new(state).small().color(color));
                });
            });
            if phone.showing() {
                self.preview(ui, phone);
            }
            if phone.options.is_none() {
                self.camera_enable(ui, phone);
            } else {
                self.camera_settings(ui, phone);
            }
        });
    }

    /// Where the phone's camera is, in words: the state, why it is off, what is on.
    fn state_words(&self, phone: &Phone) -> String {
        let state = phone.state.as_ref();
        let key = camera::state_key(state);
        let mut words = match state.and_then(|s| s.video.as_ref()) {
            Some(v) if key == "camera-state-on" => {
                let facing = self.lens_text(&v.facing);
                let size = format!("{}×{}", v.width, v.height);
                let fps = v.fps.to_string();
                let args = [
                    ("size", size.as_str()),
                    ("fps", fps.as_str()),
                    ("lens", facing.as_str()),
                ];
                self.texts.tf("camera-state-on-video", &args)
            }
            _ if key == "camera-state-on" && state.is_some_and(|s| s.audio) => {
                self.texts.t("camera-state-on-microphone")
            }
            _ => self.key_text(&key),
        };
        if let Some(detail) = state.and_then(|s| s.detail.as_ref()) {
            if key.starts_with("camera-off-") {
                words = format!("{words} ({detail})");
            }
        }
        if !phone.connected && phone.state.as_ref().is_none_or(|s| !s.on()) {
            words = format!("{words} · {}", self.texts.t("camera-away"));
        }
        words
    }

    /// The camera's newest picture, as wide as the card, at its own shape.
    fn preview(&mut self, ui: &mut Ui, phone: &Phone) {
        let width = ui.available_width();
        let Some(shot) = self.model.cameras.shots.get(&phone.id) else {
            let (rect, _) =
                ui.allocate_exact_size(vec2(width, width * 9.0 / 16.0), egui::Sense::hover());
            ui.painter()
                .rect_filled(rect, CornerRadius::same(8), Color32::BLACK);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                self.texts.t("camera-preview-waiting"),
                egui::FontId::proportional(13.0),
                Color32::GRAY,
            );
            return;
        };
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [shot.width as usize, shot.height as usize],
            &shot.rgba,
        );
        let texture = match self.view.camera_textures.get_mut(&phone.id) {
            Some((seq, t)) => {
                if *seq != shot.seq {
                    t.set(image, egui::TextureOptions::LINEAR);
                    *seq = shot.seq;
                }
                t.clone()
            }
            None => {
                let t = ui.ctx().load_texture(
                    format!("camera-{}", phone.id),
                    image,
                    egui::TextureOptions::LINEAR,
                );
                self.view
                    .camera_textures
                    .insert(phone.id.clone(), (shot.seq, t.clone()));
                t
            }
        };
        let height = width * shot.height as f32 / shot.width.max(1) as f32;
        let name = self.texts.tf("camera-preview", &[("name", &phone.name)]);
        let r = ui.add(
            egui::Image::new((texture.id(), vec2(width, height)))
                .corner_radius(CornerRadius::same(8)),
        );
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &name));
    }

    /// A phone not enabled: which of its nodes to make.
    fn camera_enable(&mut self, ui: &mut Ui, phone: &Phone) {
        let busy = self.model.cameras.busy.contains(&phone.id);
        ui.label(
            RichText::new(self.texts.t("camera-enable-hint"))
                .small()
                .color(self.p.muted),
        );
        let modes = offered_modes(phone);
        for mode in modes {
            let said = self.mode_text(mode);
            let r = ui.add_enabled(
                !busy,
                egui::Button::new(&said).min_size(vec2(ui.available_width(), 34.0)),
            );
            if widgets::named(r, &said, &phone.name).clicked() {
                self.out.extend(self.model.camera_mode(&phone.id, mode));
            }
        }
    }

    fn camera_settings(&mut self, ui: &mut Ui, phone: &Phone) {
        let Some(options) = phone.options.clone() else {
            return;
        };
        let busy = self.model.cameras.busy.contains(&phone.id);
        let p = self.p;
        // Start and stop, as wide as the card.
        let running = phone.running();
        let (said, glyph) = if running {
            (self.texts.t("camera-stop"), icon::STOP)
        } else {
            (self.texts.t("camera-start"), icon::PLAY)
        };
        let text = format!("{glyph}  {said}");
        let r = ui.add_enabled_ui(!busy, |ui| {
            if running {
                widgets::wide(ui, &text)
            } else {
                widgets::primary(ui, &p, &text)
            }
        });
        if widgets::named(r.inner, &said, &phone.name).clicked() {
            self.out.extend(if running {
                self.model.camera_stop(&phone.id)
            } else {
                self.model.camera_start(&phone.id)
            });
        }
        if let Some(s) = &phone.state {
            if s.remembered {
                let line = RichText::new(self.texts.t("camera-remembered")).small();
                ui.label(line.color(self.p.muted));
            } else if s.state == "asking" {
                let line = RichText::new(self.texts.t("camera-asking-hint")).small();
                ui.label(line.color(self.p.muted));
            }
        }
        let nodes = self.texts.tf("camera-nodes", &[("name", &phone.name)]);
        ui.label(RichText::new(nodes).small().color(self.p.muted));
        ui.separator();

        // Which nodes.
        let modes = offered_modes(phone);
        if modes.len() > 1 {
            ui.label(RichText::new(self.texts.t("camera-what")).family(bold()));
            let names: Vec<String> = modes.iter().map(|m| self.mode_text(*m)).collect();
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            let now = Mode::of(options.video, options.audio);
            let mut chosen = modes.iter().position(|m| *m == now).unwrap_or(0);
            if widgets::segmented(ui, &p, &refs, &mut chosen) && !busy {
                self.out
                    .extend(self.model.camera_mode(&phone.id, modes[chosen]));
            }
        }

        if options.video {
            self.camera_picture(ui, phone, &options, busy);
        }

        ui.separator();
        let said = self.texts.t("camera-disable");
        let text = format!("{}  {said}", icon::TRASH);
        let r = ui.add_enabled(
            !busy,
            egui::Button::new(text).min_size(vec2(ui.available_width(), 34.0)),
        );
        if widgets::named(r, &said, &phone.name).clicked() {
            self.out.extend(self.model.camera_disable(&phone.id));
        }
    }

    /// The lens, the size, the rate; the torch and the zoom of a running camera.
    fn camera_picture(
        &mut self,
        ui: &mut Ui,
        phone: &Phone,
        options: &camera::Options,
        busy: bool,
    ) {
        // The lens: the phone's choice, or one of them.
        let mut names = vec![self.texts.t("camera-lens-auto")];
        let mut ids: Vec<Option<String>> = vec![None];
        for lens in &phone.lenses {
            let facing = self.lens_text(&lens.facing);
            // Two lenses facing one way are told apart by their id.
            let same = phone
                .lenses
                .iter()
                .filter(|l| l.facing == lens.facing)
                .count()
                > 1;
            names.push(if same {
                format!("{facing} ({})", lens.id)
            } else {
                facing
            });
            ids.push(Some(lens.id.clone()));
        }
        let wanted = phone
            .state
            .as_ref()
            .and_then(|s| s.video.as_ref())
            .map(|v| v.lens.clone())
            .or_else(|| options.lens.clone());
        let mut chosen = wanted
            .as_deref()
            .and_then(|w| {
                phone
                    .lenses
                    .iter()
                    .position(|l| l.id == w || l.facing == w)
                    .map(|i| i + 1)
            })
            .unwrap_or(0);
        let label = RichText::new(self.texts.t("camera-lens"));
        if widgets::combo(ui, ("lens", &phone.id), label, &names, &mut chosen) && !busy {
            let lens = ids[chosen].clone();
            self.out
                .extend(self.model.camera_lens(&phone.id, lens.as_deref()));
        }

        let sizes = phone.sizes();
        let size_names: Vec<String> = sizes.iter().map(|(w, h)| format!("{w}×{h}")).collect();
        let mut size = sizes
            .iter()
            .position(|s| *s == (options.width, options.height))
            .unwrap_or(0);
        let label = RichText::new(self.texts.t("camera-size"));
        if widgets::combo(ui, ("size", &phone.id), label, &size_names, &mut size) && !busy {
            self.out
                .extend(self.model.camera_size(&phone.id, sizes[size], options.fps));
        }
        let rates = phone.rates();
        let rate_names: Vec<String> = rates
            .iter()
            .map(|r| self.texts.tf("camera-fps", &[("fps", &r.to_string())]))
            .collect();
        let mut rate = rates.iter().position(|r| *r == options.fps).unwrap_or(0);
        let label = RichText::new(self.texts.t("camera-rate"));
        if widgets::combo(ui, ("fps", &phone.id), label, &rate_names, &mut rate) && !busy {
            self.out.extend(self.model.camera_size(
                &phone.id,
                (options.width, options.height),
                rates[rate],
            ));
        }

        // The torch and the zoom go to the running camera only.
        let Some(running) = phone.state.as_ref().and_then(|s| s.video.clone()) else {
            return;
        };
        let lens = phone.lens_now().cloned().unwrap_or_default();
        let p = self.p;
        if lens.torch {
            let mut torch = running.torch;
            let title = self.texts.t("camera-torch");
            let hint = self.texts.t("camera-torch-hint");
            widgets::switch(ui, &p, &title, &hint, &mut torch);
            if torch != running.torch && !busy {
                self.out.extend(self.model.camera_torch(&phone.id, torch));
            }
        }
        if lens.zoom > 1.0 {
            let held = self
                .view
                .zoom
                .as_ref()
                .filter(|(id, _)| id == &phone.id)
                .map(|(_, z)| *z);
            let mut zoom = held.unwrap_or(running.zoom);
            ui.horizontal(|ui| {
                let title = ui.label(self.texts.t("camera-zoom")).id;
                // As wide as the row leaves, past its number.
                ui.spacing_mut().slider_width = (ui.available_width() - 70.0).max(80.0);
                let r = ui
                    .add(
                        Slider::new(&mut zoom, 1.0..=lens.zoom)
                            .step_by(0.1)
                            .max_decimals(1)
                            .suffix("×"),
                    )
                    .labelled_by(title);
                if r.dragged() || r.changed() {
                    self.view.zoom = Some((phone.id.clone(), zoom));
                }
                // Sent when let go, not at every step of a drag.
                if (r.drag_stopped() || (r.changed() && !r.dragged())) && !busy {
                    self.view.zoom = None;
                    self.out.extend(self.model.camera_zoom(&phone.id, zoom));
                }
            });
        }
    }
}

/// What a phone can be: a camera and a microphone, one of them, as it offers them.
fn offered_modes(phone: &Phone) -> Vec<Mode> {
    match (phone.has_camera, phone.has_microphone) {
        (true, true) => vec![Mode::Both, Mode::Camera, Mode::Microphone],
        (true, false) => vec![Mode::Camera],
        _ => vec![Mode::Microphone],
    }
}

impl Draw<'_> {
    fn mode_text(&self, mode: Mode) -> String {
        match mode {
            Mode::Both => self.texts.t("camera-mode-both"),
            Mode::Camera => self.texts.t("camera-mode-camera"),
            Mode::Microphone => self.texts.t("camera-mode-microphone"),
        }
    }

    /// A lens's facing in words: `front`, `back`, anything else external.
    fn lens_text(&self, facing: &str) -> String {
        match facing {
            "front" => self.texts.t("camera-lens-front"),
            "back" => self.texts.t("camera-lens-back"),
            _ => self.texts.t("camera-lens-external"),
        }
    }

    /// The words of a state's key (camera::state_key).
    fn key_text(&self, key: &str) -> String {
        match key {
            "camera-state-disabled" => self.texts.t("camera-state-disabled"),
            "camera-state-on" => self.texts.t("camera-state-on"),
            "camera-state-asking" => self.texts.t("camera-state-asking"),
            "camera-state-connecting" => self.texts.t("camera-state-connecting"),
            "camera-off-idle" => self.texts.t("camera-off-idle"),
            "camera-off-stopped" => self.texts.t("camera-off-stopped"),
            "camera-off-stopped-here" => self.texts.t("camera-off-stopped-here"),
            "camera-off-denied" => self.texts.t("camera-off-denied"),
            "camera-off-dismissed" => self.texts.t("camera-off-dismissed"),
            "camera-off-timeout" => self.texts.t("camera-off-timeout"),
            "camera-off-never" => self.texts.t("camera-off-never"),
            "camera-off-busy" => self.texts.t("camera-off-busy"),
            "camera-off-no-permission" => self.texts.t("camera-off-no-permission"),
            "camera-off-no-camera" => self.texts.t("camera-off-no-camera"),
            "camera-off-no-microphone" => self.texts.t("camera-off-no-microphone"),
            "camera-off-background" => self.texts.t("camera-off-background"),
            "camera-off-failed" => self.texts.t("camera-off-failed"),
            "camera-off-unreachable" => self.texts.t("camera-off-unreachable"),
            "camera-off-disconnected" => self.texts.t("camera-off-disconnected"),
            "camera-off-no-answer" => self.texts.t("camera-off-no-answer"),
            "camera-off-unsupported" => self.texts.t("camera-off-unsupported"),
            "camera-off-disabled" => self.texts.t("camera-off-disabled"),
            _ => self.texts.t("camera-off-other"),
        }
    }
}
