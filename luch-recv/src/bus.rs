//! luch-recv on the session bus: the name is there while this receiver listens, and `Showing` is the sender on screen.
//! luchd reads both when it asks another device for its screen (PROTOCOL.md 4n).

pub const NAME: &str = "dev.luch.Receiver1";
pub const PATH: &str = "/dev/luch/Receiver1";

#[cfg(feature = "desktop")]
struct Bus(std::sync::Arc<crate::control::Receiver>);

#[cfg(feature = "desktop")]
#[zbus::interface(name = "dev.luch.Receiver1")]
impl Bus {
    /// The id of the sender whose session runs, empty when none does.
    fn showing(&self) -> String {
        self.0.showing().unwrap_or_default()
    }
}

/// `Showing` on the connection `on` builds.
#[cfg(feature = "desktop")]
pub fn at(
    on: zbus::connection::Builder<'_>,
    rx: std::sync::Arc<crate::control::Receiver>,
) -> zbus::Result<zbus::connection::Builder<'_>> {
    on.serve_at(PATH, Bus(rx))
}

/// Takes the name for as long as the connection is kept; a second luch-recv does not get it.
#[cfg(feature = "desktop")]
pub async fn serve(rx: std::sync::Arc<crate::control::Receiver>) -> zbus::Result<zbus::Connection> {
    at(zbus::connection::Builder::session()?, rx)?
        .name(NAME)?
        .allow_name_replacements(false)
        .replace_existing_names(false)
        .build()
        .await
}
