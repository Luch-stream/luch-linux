//! Luch's window: the receivers on the network, showing the screen on them, and the settings. luchd does the work and
//! holds the state; this is one more front-end of its D-Bus API (docs/dbus.md).

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Luch")
            .with_app_id("luch-gui")
            .with_inner_size([460.0, 720.0])
            .with_min_inner_size([380.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native("luch-gui", options, Box::new(|_| Ok(Box::new(App))))
}

struct App;

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| ui.heading("Luch"));
    }
}
