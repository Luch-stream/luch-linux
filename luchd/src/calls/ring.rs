//! The ringing on this computer while the phone rings, as a Mac rings for an iPhone: a notification alone is
//! silent in GNOME, and waits behind another one. The sound theme's `phone-incoming-call` (freedesktop), again
//! and again until the ringing stops, at the system's volume, as the phone's role. Not while the person has
//! notifications held back (GNOME's Do Not Disturb).

use std::time::Duration;

/// The sounds tried, the first there is.
const SOUNDS: &[&str] = &[
    "/usr/share/sounds/freedesktop/stereo/phone-incoming-call.oga",
    "/usr/share/sounds/freedesktop/stereo/bell.oga",
];

/// Between rings.
const GAP: Duration = Duration::from_millis(800);

/// GNOME's Do Not Disturb: banners off.
async fn hushed() -> bool {
    let o = tokio::time::timeout(
        Duration::from_secs(2),
        tokio::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.notifications", "show-banners"])
            .output(),
    )
    .await;
    matches!(o, Ok(Ok(o)) if String::from_utf8_lossy(&o.stdout).trim() == "false")
}

pub fn sound() -> Option<&'static str> {
    SOUNDS
        .iter()
        .copied()
        .find(|p| std::path::Path::new(p).exists())
}

/// Rings until `stop` is sent or dropped.
pub async fn ring(mut stop: tokio::sync::oneshot::Receiver<()>) {
    use gstreamer as gst;
    use gstreamer::prelude::*;
    let Some(file) = sound() else { return };
    if hushed().await || gst::init().is_err() {
        return;
    }
    let Ok(play) = gst::parse::launch(&format!(
        "filesrc location={file} ! decodebin ! audioconvert ! audioresample ! \
         pulsesink client-name=Luch stream-properties=\"props,media.role=phone,media.name=Ringing,application.name=Luch\""
    )) else {
        return;
    };
    let Some(bus) = play.bus() else { return };
    loop {
        if play.set_state(gst::State::Playing).is_err() {
            break;
        }
        // Till the sound's end, or the ringing's.
        let ended = loop {
            tokio::select! {
                _ = &mut stop => break false,
                _ = tokio::time::sleep(Duration::from_millis(100)) => {
                    let done = bus.pop_filtered(&[gst::MessageType::Eos, gst::MessageType::Error]);
                    if let Some(m) = done {
                        break matches!(m.view(), gst::MessageView::Eos(_));
                    }
                }
            }
        };
        let _ = play.set_state(gst::State::Null);
        if !ended {
            break;
        }
        tokio::select! {
            _ = &mut stop => break,
            _ = tokio::time::sleep(GAP) => {}
        }
    }
    let _ = play.set_state(gst::State::Null);
}
