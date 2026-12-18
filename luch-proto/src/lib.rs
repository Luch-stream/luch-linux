//! The Luch protocol as every implementation shares it: constants, the control channel's lines and messages
//! (`control`), the control messages protocol/schema writes down as types (`msg`, checked against the schema with the
//! `schema` feature), a mirror's colour, SDR or HDR (`color`), the media datagram (`wire`) and its redundant sound
//! copies (`red`), its sliding-window code (`fec`) and which of them a session uses (`repair`), the session numbers (`session`), H.264 parameter sets that a decoder shows at once (`h264`), the
//! TV's volume and battery as senders show them (`levels`), whether a mirror's missing picture is said and why (`no_picture`), what it shows and the controls for it (`show`), the text
//! rule for what others made up (`text`), a problem report's files and a TV's report that a computer joins
//! (`report_files`), Wi-Fi Display's information elements and the frames around them (`wfd`), when a search for
//! Miracast screens runs (`scout`) and, with the `crypt` feature, pairing's commitments and sealed media (`crypt`),
//! and with the `crash` feature the automatic crash reports every program sends (`crash`). No platform code: it
//! builds for Linux, Windows and anything else Rust targets.

pub mod addr;
pub mod color;
pub mod control;
pub mod convert;
#[cfg(feature = "crash")]
pub mod crash;
#[cfg(feature = "crypt")]
pub mod crypt;
pub mod fec;
pub mod h264;
pub mod handover;
#[cfg(feature = "crypt")]
pub mod input;
pub mod levels;
pub mod msg;
pub mod no_picture;
pub mod pair_ask;
pub mod red;
pub mod repair;
pub mod report_files;
#[cfg(feature = "schema")]
pub mod schema;
pub mod scout;
pub mod screen_ask;
pub mod session;
pub mod show;
pub mod text;
pub mod wfd;
pub mod wire;

/// The plain control port's version (older receivers); `VERSION_TLS` on the TLS port, with pairing (PROTOCOL.md 3a).
pub const VERSION: u32 = 0;
pub const VERSION_TLS: u32 = 1;
pub const RECEIVER_TYPE: &str = "_luch._tcp";
pub const SENDER_TYPE: &str = "_luchsrc._tcp";
pub const CONTROL_PORT: u16 = 47800;
pub const WEB_PORT: u16 = 47801; // built-in browser receiver: page + websocket
pub const MAX_LINE: usize = 64 * 1024;
pub const APP: &str = concat!("luchd/", env!("CARGO_PKG_VERSION"));

pub const DBUS_NAME: &str = "dev.luch.Luch1";
pub const DBUS_PATH: &str = "/dev/luch/Luch1";

/// Writes to stdout as `print!` does, but a closed stdout (`luchctl stats | head -1`) ends the program quietly, with
/// status 0, where `print!` would panic. The command-line programs' own `print!`/`println!` come here.
pub fn out(args: std::fmt::Arguments) {
    use std::io::Write;
    if let Err(e) = std::io::stdout().lock().write_fmt(args) {
        if e.kind() == std::io::ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
        panic!("failed printing to stdout: {e}");
    }
}

/// D-Bus row: id, name, model, address, ifname, port, connected, mirroring.
pub type ReceiverRow = (String, String, String, String, String, u16, bool, bool);
