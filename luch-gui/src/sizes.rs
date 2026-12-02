//! The stream sizes to offer a receiver, for `MirrorSized`.

/// The usual ones, as the Decky plugin offers them.
const USUAL: [(u32, u32); 4] = [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)];

/// The usual sizes up to the receiver's screen, from `Capabilities(id)`; all of them while it has not said (it says
/// only after the first connection).
pub fn offered(capabilities: &str) -> Vec<(u32, u32)> {
    let v: serde_json::Value = serde_json::from_str(capabilities).unwrap_or_default();
    match widest(&v["hw"]["display"]) {
        Some(widest) => USUAL.into_iter().filter(|(w, _)| *w <= widest).collect(),
        None => USUAL.to_vec(),
    }
}

/// The longer side of the largest picture the screen takes: a phone reports it standing upright.
fn widest(display: &serde_json::Value) -> Option<u32> {
    let modes = display["modes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|mode| {
            let (w, h) = mode.as_str()?.split('@').next()?.split_once('x')?;
            Some(w.parse::<u32>().ok()?.max(h.parse().ok()?))
        });
    let plain = ["width", "height"]
        .into_iter()
        .filter_map(|side| u32::try_from(display[side].as_u64()?).ok());
    modes.chain(plain).max()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_larger_than_the_screen() {
        let full_hd = r#"{"hw":{"display":{"modes":["1280x720@60","1920x1080@60"]}}}"#;
        assert_eq!(offered(full_hd), [(1280, 720), (1920, 1080)]);
    }

    #[test]
    fn a_phone_held_upright() {
        let phone = r#"{"hw":{"display":{"width":1179,"height":2556}}}"#;
        assert_eq!(offered(phone), [(1280, 720), (1920, 1080)]);
    }

    #[test]
    fn all_of_them_before_the_receiver_has_said() {
        assert_eq!(offered("{}"), USUAL);
    }
}
