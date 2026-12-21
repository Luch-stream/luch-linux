//! A mirror's frame rate (PROTOCOL.md 5, "Frame rate"): as fast as the sender's screen, its encoder, the receiver's
//! screen and its decoder all go, so a 120 Hz laptop shows on a 120 Hz tablet at 120 and a 144 Hz monitor gets 144.
//! Every sender picks it by this one rule (luch-parity spec/fps.json, copied as fps_cases.json).

use crate::msg::{size_of, Message, VideoDecoder, Welcome};
use serde_json::Value;

/// What a receiver that says nothing of its screen is taken to show, and what a sender that cannot tell its own
/// screen's refresh takes it to be: every Luch receiver plays 60.
pub const DEFAULT_FPS: u32 = 60;
/// The most pictures a second a mirror carries (start.video.fps's maximum in protocol/schema/start.json).
pub const MAX_FPS: u32 = 240;

/// What the sender can do: the refresh of the screen it shows (None: it cannot tell), the most its encoder makes, and
/// the person's top rate (None: Auto).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sender {
    pub screen_hz: Option<u32>,
    pub encoder_max: u32,
    pub chosen: Option<u32>,
}

/// The rate of `mode` ("WxH@Hz"): a whole number above 0, else None. A fraction (59.94) rounds.
pub fn hz_of(mode: &str) -> Option<u32> {
    let (_, hz) = mode.split_once('@')?;
    let hz: f64 = hz.trim().parse().ok()?;
    (hz.is_finite() && hz >= 0.5).then(|| hz.round() as u32)
}

/// Long side first.
fn long_first((w, h): (u32, u32)) -> (u32, u32) {
    (w.max(h), w.min(h))
}

/// The fastest the receiver's screen shows a picture at: the largest of `refresh`, `current`'s rate and the rates of
/// the `modes` of its panel's size (`output`'s, else `current`'s, compared long side first: a mode is in the panel's
/// natural orientation). A mode of another size is not one the receiver switches to for the picture. None when it
/// says none of these.
pub fn receiver_hz(welcome: &Welcome) -> Option<u32> {
    let d = welcome.display();
    let panel = d
        .output
        .as_deref()
        .and_then(size_of)
        .or(d.current.as_deref().and_then(size_of))
        .map(long_first);
    let modes = d
        .modes
        .iter()
        .flatten()
        .filter(|m| panel.is_some() && size_of(m).map(long_first) == panel)
        .filter_map(|m| hz_of(m));
    modes
        .chain(d.current.as_deref().and_then(hz_of))
        .chain(d.refresh.filter(|&r| r > 0))
        .max()
}

/// Whether `size` is a picture the 2160 flags speak for: more pixels than 1920x1088.
fn above_1080((w, h): (u32, u32)) -> bool {
    u64::from(w) * u64::from(h) > 1920 * 1088
}

/// `fps` held down by the decoder at `size`: to 60 when its 120 flag is false, to 30 when its 60 flag is. A flag
/// that is not there is unknown and holds nothing back; the 120 flag stands for the faster rates too.
fn held(decoder: Option<&VideoDecoder>, size: (u32, u32), fps: u32) -> u32 {
    let Some(d) = decoder else {
        return fps;
    };
    let (at_60, at_120) = if above_1080(size) {
        (d.p2160_60, d.p2160_120)
    } else {
        (d.p1080_60, d.p1080_120)
    };
    let mut fps = fps;
    if fps > 60 && at_120 == Some(false) {
        fps = 60;
    }
    if fps > 30 && at_60 == Some(false) {
        fps = 30;
    }
    fps
}

/// The frame rate of a mirror of `size` in `codec` to the receiver of `welcome` (PROTOCOL.md 5, "Frame rate").
pub fn pick_fps(welcome: &Value, codec: &str, size: (u32, u32), sender: Sender) -> u32 {
    let w = Welcome::read(welcome);
    let fps = [
        receiver_hz(&w).unwrap_or(DEFAULT_FPS),
        sender.screen_hz.filter(|&h| h > 0).unwrap_or(DEFAULT_FPS),
        sender.encoder_max,
        sender.chosen.filter(|&c| c > 0).unwrap_or(MAX_FPS),
        MAX_FPS,
    ]
    .into_iter()
    .min()
    .unwrap_or(DEFAULT_FPS)
    .max(1);
    held(w.video_decoder(codec), size, fps).max(1)
}

/// The bitrate for `kbps` (a size's, at 60 a second) at `fps`: above 60 it grows by the square root of the rate's
/// share (120 gets 1.41 times, 240 twice): consecutive pictures differ less the faster they come, so each needs fewer
/// bits. At 60 and below it is the size's, as before.
pub fn kbps_at(kbps: u32, fps: u32) -> u32 {
    if fps <= DEFAULT_FPS {
        return kbps;
    }
    (kbps as f64 * (fps as f64 / DEFAULT_FPS as f64).sqrt()).round() as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Every row of luch-parity's spec/fps.json (copied as fps_cases.json).
    #[test]
    fn the_parity_table() {
        let spec: Value = serde_json::from_str(include_str!("fps_cases.json")).unwrap();
        let cases = spec["cases"].as_array().unwrap();
        assert!(cases.len() >= 20);
        for c in cases {
            let mut hw = json!({});
            if !c["display"].is_null() {
                hw["display"] = c["display"].clone();
            }
            if !c["video"].is_null() {
                hw["video"] = json!({"video/hevc": c["video"]});
            }
            let welcome = json!({"t": "welcome", "v": 1, "id": "x", "name": "TV", "hw": hw});
            let s = &c["sender"];
            let n = |k: &str| s[k].as_u64().map(|v| v as u32);
            let sender = Sender {
                screen_hz: n("screen_hz"),
                encoder_max: n("encoder_max").unwrap(),
                chosen: n("chosen"),
            };
            let size = size_of(c["size"].as_str().unwrap()).unwrap();
            assert_eq!(
                pick_fps(&welcome, "video/hevc", size, sender),
                c["want"].as_u64().unwrap() as u32,
                "{}",
                c["id"]
            );
        }
    }

    #[test]
    fn a_codec_without_an_entry_holds_nothing() {
        let w = json!({"hw": {"display": {"current": "1920x1080@120"},
                              "video": {"video/hevc": {"1080p120": false}}}});
        let s = Sender {
            screen_hz: Some(120),
            encoder_max: MAX_FPS,
            chosen: None,
        };
        assert_eq!(pick_fps(&w, "video/av01", (1920, 1080), s), 120);
        assert_eq!(pick_fps(&w, "video/hevc", (1920, 1080), s), 60);
    }

    #[test]
    fn rates_of_modes() {
        assert_eq!(hz_of("1920x1080@60"), Some(60));
        assert_eq!(hz_of("1920x1080@59.94"), Some(60));
        assert_eq!(hz_of("1920x1080@143.98"), Some(144));
        assert_eq!(hz_of("1920x1080"), None);
        assert_eq!(hz_of("1920x1080@"), None);
        assert_eq!(hz_of("1920x1080@0"), None);
        assert_eq!(hz_of("1920x1080@NaN"), None);
    }

    #[test]
    fn the_bitrate_grows_by_the_square_root_above_60() {
        assert_eq!(kbps_at(20_000, 30), 20_000);
        assert_eq!(kbps_at(20_000, 60), 20_000);
        assert_eq!(kbps_at(20_000, 120), 28_284);
        assert_eq!(kbps_at(20_000, 240), 40_000);
    }
}
