//! The part of luchd's D-Bus API (docs/dbus.md) the window uses.

use crate::receivers::Row;

/// The well-known name luchd owns on the session bus.
pub const NAME: &str = "dev.luch.Luch1";

#[zbus::proxy(
    interface = "dev.luch.Luch1",
    default_service = "dev.luch.Luch1",
    default_path = "/dev/luch/Luch1",
    gen_blocking = false
)]
pub trait Luch {
    fn receivers(&self) -> zbus::Result<Vec<Row>>;
    fn devices(&self) -> zbus::Result<String>;
    fn refresh(&self) -> zbus::Result<()>;
    fn refresh_levels(&self) -> zbus::Result<()>;
    fn sources(&self) -> zbus::Result<Vec<String>>;
    /// What an X11 desktop that luchd records can show (x11.rs); an older luchd has none.
    fn screens(&self) -> zbus::Result<String>;

    fn connect(&self, id: &str) -> zbus::Result<String>;
    fn pair(&self, id: &str, code: &str) -> zbus::Result<String>;
    /// Gives up an AirPlay TV's code waiting in luchd; an older luchd has no such method (its code goes by itself).
    fn cancel_pair(&self, id: &str) -> zbus::Result<bool>;

    fn mirror(&self, id: &str, source: &str) -> zbus::Result<()>;
    fn mirror_sized(&self, id: &str, source: &str, width: u32, height: u32) -> zbus::Result<()>;
    fn stop_mirror(&self, id: &str) -> zbus::Result<()>;
    fn mirror_group(
        &self,
        ids: &[String],
        roles: &[String],
        source: &str,
        mode: &str,
    ) -> zbus::Result<()>;
    fn add_to_group(&self, member: &str, id: &str, role: &str) -> zbus::Result<()>;
    fn remove_from_group(&self, id: &str) -> zbus::Result<()>;
    fn set_offset(&self, id: &str, ms: f64) -> zbus::Result<()>;
    fn stats(&self, id: &str) -> zbus::Result<String>;
    fn capabilities(&self, id: &str) -> zbus::Result<String>;

    fn get_audio(&self, id: &str) -> zbus::Result<String>;
    fn set_audio(&self, id: &str, mode: &str) -> zbus::Result<()>;
    fn get_codec(&self, id: &str) -> zbus::Result<String>;
    fn set_codec(&self, id: &str, codec: &str) -> zbus::Result<()>;

    #[zbus(property)]
    fn local_audio(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_local_audio(&self, on: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn local_in_step(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_local_in_step(&self, on: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn watch_device(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_watch_device(&self, on: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn speakers(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_speakers(&self, on: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn update_check(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_update_check(&self, on: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn update(&self) -> zbus::Result<String>;
    fn check_update(&self) -> zbus::Result<String>;
    fn install_update(&self) -> zbus::Result<String>;

    fn cast(&self, id: &str, items: &[String], options: &str) -> zbus::Result<String>;
    fn stop_cast(&self, id: &str) -> zbus::Result<()>;
    fn move_show(&self, from: &str, to: &str) -> zbus::Result<()>;
    fn present(&self, id: &str, file: &str) -> zbus::Result<String>;
    fn doc_page(&self, id: &str, what: &str) -> zbus::Result<String>;
    fn media_cmd(&self, id: &str, cmd: &str) -> zbus::Result<()>;
    fn media_state(&self, id: &str) -> zbus::Result<String>;
    fn known(&self) -> zbus::Result<String>;
    fn find(&self, mode: &str) -> zbus::Result<()>;
    fn picker(&self, open: bool) -> zbus::Result<()>;
    fn find_status(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn web_url(&self) -> zbus::Result<String>;
    fn web_clients(&self) -> zbus::Result<String>;
    fn approve_web(&self, request: &str, allow: bool) -> zbus::Result<()>;
    fn forget_web(&self, id: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn web_approval(
        &self,
        request: &str,
        name: &str,
        address: &str,
        code: &str,
    ) -> zbus::Result<()>;
    /// Luch in the desktops and the tray icon (docs/dbus.md); an older luchd has none.
    fn integrations(&self) -> zbus::Result<String>;
    fn install_integration(&self, id: &str) -> zbus::Result<String>;
    fn remove_integration(&self, id: &str) -> zbus::Result<String>;
    #[zbus(property)]
    fn set_tray_icon(&self, choice: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn integrations_changed(&self, id: &str, error: &str) -> zbus::Result<()>;
    #[zbus(property)]
    fn quiet(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn set_quiet(&self, mode: &str) -> zbus::Result<()>;
    fn report_with(&self, text: &str, keep_names: bool, options: &str) -> zbus::Result<String>;
    fn send_report(&self, path: &str) -> zbus::Result<String>;
    fn direct_offers(&self) -> zbus::Result<String>;
    fn direct_status(&self) -> zbus::Result<String>;
    fn direct(&self, key: &str) -> zbus::Result<String>;
    fn direct_off(&self) -> zbus::Result<String>;
    fn add_receiver(&self, link: &str) -> zbus::Result<String>;
    fn info(&self, id: &str) -> zbus::Result<String>;
    fn input_choice(&self, id: &str) -> zbus::Result<String>;
    fn set_input_choice(&self, id: &str, choice: &str) -> zbus::Result<()>;
    fn sleep(&self, id: &str) -> zbus::Result<()>;
    fn wake(&self, id: &str) -> zbus::Result<String>;
    fn screen_sources(&self) -> zbus::Result<String>;
    fn request_screen(&self, id: &str) -> zbus::Result<()>;
    fn cancel_screen_request(&self, id: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn screen_request_changed(&self, id: &str, state: &str) -> zbus::Result<()>;
    fn learn_wake(&self, id: &str, seconds: u32) -> zbus::Result<String>;
    fn forget(&self, id: &str) -> zbus::Result<()>;
    fn get_volume(&self, id: &str) -> zbus::Result<String>;
    fn set_volume(&self, id: &str, what: &str) -> zbus::Result<String>;

    #[zbus(signal)]
    fn media_state_changed(&self, id: &str, state: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn find_progress(&self, status: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn direct_changed(&self, status: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn receivers_changed(&self) -> zbus::Result<()>;
    #[zbus(signal)]
    fn levels_changed(&self, id: &str, levels: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn show_moved(&self, from: &str, to: &str, moved: bool, words: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn mirror_failed(&self, id: &str, reason: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn pair_changed(&self, id: &str, state: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn open_report(&self, report: &str, name: &str) -> zbus::Result<()>;
}

/// Phones' cameras and microphones (docs/dbus.md, `dev.luch.Camera1`): on luchd's object too. An older luchd has no
/// such interface: its calls fail, and the window shows no camera.
#[zbus::proxy(
    interface = "dev.luch.Camera1",
    default_service = "dev.luch.Luch1",
    default_path = "/dev/luch/Luch1",
    gen_blocking = false
)]
pub trait Camera {
    #[zbus(property)]
    fn available(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn phones(&self) -> zbus::Result<String>;
    fn enable(&self, id: &str, options: &str) -> zbus::Result<String>;
    fn disable(&self, id: &str) -> zbus::Result<()>;
    fn start(&self, id: &str) -> zbus::Result<()>;
    fn stop(&self, id: &str) -> zbus::Result<()>;
    fn change(&self, id: &str, change: &str) -> zbus::Result<()>;
    fn state(&self, id: &str) -> zbus::Result<String>;
    /// (width, height, RGBA, its number); (0, 0, [], 0) while there is no picture.
    fn preview(&self, id: &str) -> zbus::Result<(u32, u32, Vec<u8>, u64)>;
    #[zbus(signal)]
    fn state_changed(&self, id: &str, state: &str) -> zbus::Result<()>;
}

/// The experimental car output (docs/car.md); an older luchd has none.
#[zbus::proxy(
    interface = "dev.luch.Car1",
    default_service = "dev.luch.Luch1",
    default_path = "/dev/luch/Luch1",
    gen_blocking = false
)]
pub trait Car {
    #[zbus(property)]
    fn state(&self) -> zbus::Result<String>;
    fn enable(&self, accept_experimental: bool, options: &str) -> zbus::Result<()>;
    fn disable(&self) -> zbus::Result<()>;
    fn show_screen(&self) -> zbus::Result<()>;
    fn show_dashboard(&self) -> zbus::Result<()>;
    fn stop(&self) -> zbus::Result<()>;
}
