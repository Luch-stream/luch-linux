//! Luch's window: the receivers on the network, showing the screen on them, and the settings. luchd does the work and
//! holds the state; this is one more front-end of its D-Bus API (docs/dbus.md).

use eframe::egui;
use luch_gui::{app::App, theme};

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Luch")
            // Matches contrib/dev.luch.Luch.desktop, so the desktop shows the window with its icon.
            .with_app_id("dev.luch.Luch")
            .with_icon(theme::icon_data())
            .with_inner_size([460.0, 720.0])
            .with_min_inner_size([380.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native("Luch", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
