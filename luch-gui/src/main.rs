//! Luch's window: the receivers on the network, showing the screen on them, and the settings. luchd does the work and
//! holds the state; this is one more front-end of its D-Bus API (docs/dbus.md).

use eframe::egui;
use luch_gui::{
    app::App,
    single::{self, Claim},
    theme,
};

fn main() -> eframe::Result {
    // One window a session: a second start brings the first one forward.
    let activations = match single::claim(None, std::env::var("XDG_ACTIVATION_TOKEN").ok()) {
        Claim::Theirs => return Ok(()),
        Claim::Ours(activations) => Some(activations),
        Claim::Alone => None,
    };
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
    eframe::run_native(
        "Luch",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc, activations)))),
    )
}
