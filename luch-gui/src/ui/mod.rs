//! Draws the model. Everything the person does goes into the model, whose commands are returned for the worker.

mod ask;
mod camera;
mod car;
mod card;
mod cast;
mod details;
mod dialogs;
mod direct;
mod empty;
mod group;
mod header;
mod manage;
mod report;
mod search;
mod settings;
mod web;
pub mod widgets;

use std::collections::BTreeSet;

use eframe::egui::{self, Frame, Margin, TextureHandle, Ui};

use crate::{
    i18n::Texts,
    messages::{Command, Request},
    model::{Choice, Model, Role},
    prefs::Prefs,
    theme::{icon, Palette},
};

/// What only the window knows.
#[derive(Default)]
pub struct View {
    pub prefs: Prefs,
    /// When the car output's state was last asked for (the window's clock).
    pub car_loaded: f64,
    /// The settings page is open.
    pub settings: bool,
    /// The receivers whose cards are open.
    pub open: BTreeSet<String>,
    /// The open cards that show their seldom needed settings too.
    pub more: BTreeSet<String>,
    /// The digits typed into the pairing dialog (or an AirPlay device's password).
    pub code: String,
    /// The step `code` was typed for: a code typed before the device asked for its password is not kept into it.
    pub code_step: Option<crate::pairing::Step>,
    /// The receiver whose position slider is held, and where.
    pub seek: Option<(String, f64)>,
    /// The receiver a link is being typed for, and the link.
    pub link: Option<(String, String)>,
    /// What happened, while the report dialog is open.
    pub report: Option<String>,
    pub direct_open: bool,
    /// "TV not listed?" is open.
    pub find_open: bool,
    /// The address being typed to add a receiver, and whether it was sent.
    pub add: Option<String>,
    pub add_sent: bool,
    /// The receiver the person is asked about forgetting.
    pub forget: Option<String>,
    /// Files dropped on the window while it is not clear which receiver they are for.
    pub dropped: Option<Vec<String>>,
    /// The same for the volume slider.
    pub volume: Option<(String, u8)>,
    /// A show asked for while another is running, waiting for the person to say what to do.
    pub second: Option<Request>,
    /// The page of several receivers at once is open.
    pub group: bool,
    /// What is picked there before a group starts.
    pub choice: Choice,
    /// The member whose correction slider is held, and where.
    pub offset: Option<(String, i32)>,
    /// A receiver is being picked to join the group of this member, to play this role.
    pub add_to: Option<(String, Role)>,
    /// A show of a window, or of one of several monitors, on an X11 desktop luchd records: the receiver and the
    /// source, while the person picks which one.
    pub pick_screen: Option<(String, String)>,
    /// The page for asking another device for its screen is open.
    pub ask: bool,
    /// The page of phones' cameras is open.
    pub camera: bool,
    /// Each camera's preview as a texture, with the number of the picture in it.
    pub camera_textures: std::collections::HashMap<String, (u64, TextureHandle)>,
    /// The phone whose zoom slider is held, and where.
    pub zoom: Option<(String, f64)>,
}

impl View {
    pub fn open_ask(&mut self) {
        self.ask = true;
        self.settings = false;
        self.group = false;
        self.camera = false;
    }
}

/// One frame's drawing.
struct Draw<'a> {
    model: &'a mut Model,
    view: &'a mut View,
    texts: &'a Texts,
    p: Palette,
    out: Vec<Command>,
    /// A question is already on screen in this frame: any other waits for it to be answered.
    asking: bool,
}

/// The widest the content grows; a wider window centers it.
const COLUMN: f32 = 520.0;

pub fn draw(
    ui: &mut Ui,
    model: &mut Model,
    view: &mut View,
    texts: &Texts,
    logo: Option<&TextureHandle>,
) -> Vec<Command> {
    let p = Palette::of(ui.ctx().theme());
    let frame = Frame::new().fill(p.bg).inner_margin(Margin::same(16));
    let mut d = Draw {
        model,
        view,
        texts,
        p,
        out: Vec::new(),
        asking: false,
    };
    egui::CentralPanel::default().frame(frame).show(ui, |ui| {
        let width = ui.available_width().min(COLUMN);
        let side = (ui.available_width() - width) / 2.0;
        ui.horizontal_top(|ui| {
            ui.add_space(side);
            ui.vertical(|ui| {
                ui.set_width(width);
                d.header(ui, logo);
                ui.add_space(8.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 10.0;
                        d.page(ui);
                    });
            });
        });
    });
    d.drops(ui.ctx());
    d.dialogs(ui.ctx());
    d.car_warning(ui.ctx());
    d.add_dialog(ui.ctx());
    d.join_dialog(ui.ctx());
    d.direct_dialog(ui.ctx());
    d.report_dialog(ui.ctx());
    d.browser_asks(ui.ctx());
    d.out
}

impl Draw<'_> {
    fn page(&mut self, ui: &mut Ui) {
        self.error(ui);
        self.direct_status(ui);
        if self.view.settings {
            // Without luchd there is nothing to set. Not known yet (a window the tray opened on this page): stays.
            if self.model.service != Some(false) {
                return self.settings(ui);
            }
            self.view.settings = false;
        }
        if self.view.group {
            if self.model.service == Some(true) {
                return self.group_page(ui);
            }
            self.view.group = false;
        }
        if self.view.camera {
            if self.model.service == Some(true) {
                return self.camera_page(ui);
            }
            self.view.camera = false;
        }
        if self.view.ask {
            // Not known yet: the tray opened the window on this page.
            if self.model.service != Some(false) {
                return self.ask_page(ui);
            }
            self.view.ask = false;
        }
        if self.nothing_to_list(ui) {
            // Nobody listed, but a TV that is off can still be turned on.
            if self.model.service == Some(true) {
                self.find_ways(ui);
                self.miracast(ui, &[]);
                self.off(ui);
                self.camera_entry(ui);
                self.ask_entry(ui);
            }
            return;
        }
        self.fast_mode_off(ui);
        let (maybe, sure): (Vec<_>, Vec<_>) = self
            .model
            .receivers
            .clone()
            .into_iter()
            .partition(|r| r.possible);
        for receiver in sure {
            self.receiver(ui, &receiver);
        }
        self.miracast(ui, &maybe);
        self.group_entry(ui);
        self.camera_entry(ui);
        self.ask_entry(ui);
        self.off(ui);
        let more = self.texts.t("not-listed");
        if ui.selectable_label(self.view.find_open, more).clicked() {
            self.view.find_open = !self.view.find_open;
        }
        if self.view.find_open {
            self.find_ways(ui);
        }
    }

    /// An update replaced the fast mode's helper, which lost its right with it.
    fn fast_mode_off(&mut self, ui: &mut Ui) {
        let Some(kms) = self.model.update.setcap.clone() else {
            return;
        };
        widgets::note(
            ui,
            self.p.accent_wash,
            self.p.accent_text,
            icon::WARNING,
            &self.texts.t("fast-off"),
            &[],
        );
        if widgets::wide(ui, &self.texts.t("fast-allow")).clicked() {
            let here = std::env::current_exe().ok();
            let dir = here.as_deref().and_then(std::path::Path::parent);
            match crate::worker::fast_mode_from(&kms, &self.model.update.setcap_from, dir) {
                Some(from) => self.out.push(Command::AllowFastMode(kms, from)),
                None => self.model.error = Some(self.texts.t("fast-no-copy")),
            }
        }
    }

    /// The last call that failed, until put away.
    fn error(&mut self, ui: &mut Ui) {
        let Some(why) = self.model.error.clone() else {
            return;
        };
        widgets::note(
            ui,
            self.p.danger_wash,
            self.p.danger,
            icon::WARNING,
            &why,
            &[],
        );
        if widgets::wide(ui, &self.texts.t("dismiss")).clicked() {
            self.model.error = None;
        }
    }
}
