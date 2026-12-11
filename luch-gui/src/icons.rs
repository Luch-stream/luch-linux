//! Which of Luch's symbolic icons a receiver's card starts with (luch-linux assets/transports, copied to
//! assets/icons by icons.copies; luch-parity spec/icons.json, which every platform follows), and the icons as
//! textures, white, for the painter to tint.

use eframe::egui;

/// The words a device's name or model is told by; short ones as whole tokens. The spec's `words`.
pub const CONSOLE: &[&str] = &["steam deck", "steamdeck", "deck"];
pub const PROJECTOR: &[&str] = &["projector", "проектор", "проєктор", "xgimi", "mogo"];
pub const COMPUTER: &[&str] = &[
    "laptop",
    "macbook",
    "imac",
    "mac mini",
    "macmini",
    "mac studio",
    "macstudio",
    "chromebook",
    "pixelbook",
    "galaxy book",
    "desktop",
    "linux",
    "windows",
    "thinkpad",
    "ноутбук",
    "компьютер",
    "комп’ютер",
    "комп'ютер",
    "pc",
    "mac",
];
pub const PHONE: &[&str] = &[
    "phone",
    "smartphone",
    "телефон",
    "pixel",
    "iphone",
    "ipad",
    "galaxy",
    "tablet",
    "планшет",
];
pub const WHOLE_WORDS: &[&str] = &["pc", "mac", "deck", "phone"];

/// Tokens are runs of 0-9, a-z, _ and Cyrillic а-я ё і ї є ґ; anything else separates them (the spec's rule).
fn token_char(c: char) -> bool {
    c.is_ascii_digit()
        || c.is_ascii_lowercase()
        || c == '_'
        || ('а'..='я').contains(&c)
        || "ёіїєґ".contains(c)
}

fn has(text: &str, words: &[&str]) -> bool {
    let text = text.to_lowercase();
    let tokens: Vec<&str> = text.split(|c: char| !token_char(c)).collect();
    words.iter().any(|w| {
        if WHOLE_WORDS.contains(w) {
            tokens.contains(w)
        } else {
            text.contains(w)
        }
    })
}

/// A device's kind: a speaker without a screen, a group, then by its name or model; else a TV for a receiver, a
/// computer for a sender.
pub fn kind(
    name: &str,
    model: &str,
    screen: Option<bool>,
    group: bool,
    receiver: bool,
) -> &'static str {
    if screen == Some(false) {
        return "kind-speaker";
    }
    if group {
        return "kind-group";
    }
    let text = format!("{name} {model}");
    for (words, id) in [
        (CONSOLE, "kind-console"),
        (PROJECTOR, "kind-projector"),
        (COMPUTER, "kind-computer"),
        (PHONE, "kind-phone"),
    ] {
        if has(&text, words) {
            return id;
        }
    }
    if receiver {
        "kind-tv"
    } else {
        "kind-computer"
    }
}

/// The icons the window draws, white, 48 px.
fn png(id: &str) -> Option<&'static [u8]> {
    Some(match id {
        "kind-tv" => include_bytes!("../assets/icons/kind-tv-white-48.png"),
        "kind-projector" => include_bytes!("../assets/icons/kind-projector-white-48.png"),
        "kind-speaker" => include_bytes!("../assets/icons/kind-speaker-white-48.png"),
        "kind-group" => include_bytes!("../assets/icons/kind-group-white-48.png"),
        "kind-computer" => include_bytes!("../assets/icons/kind-computer-white-48.png"),
        "kind-phone" => include_bytes!("../assets/icons/kind-phone-white-48.png"),
        "kind-console" => include_bytes!("../assets/icons/kind-console-white-48.png"),
        "state-showing" => include_bytes!("../assets/icons/state-showing-white-48.png"),
        "state-paused" => include_bytes!("../assets/icons/state-paused-white-48.png"),
        "state-asleep" => include_bytes!("../assets/icons/state-asleep-white-48.png"),
        _ => return None,
    })
}

thread_local! {
    /// The textures made so far: the window has one context, on this thread.
    static TEXTURES: std::cell::RefCell<std::collections::HashMap<&'static str, egui::TextureHandle>> =
        Default::default();
}

/// The icon as a texture, made once.
pub fn texture(ctx: &egui::Context, id: &'static str) -> Option<egui::TextureHandle> {
    if let Some(t) = TEXTURES.with(|m| m.borrow().get(id).cloned()) {
        return Some(t);
    }
    let data = eframe::icon_data::from_png_bytes(png(id)?).ok()?;
    let image = egui::ColorImage::from_rgba_unmultiplied(
        [data.width as usize, data.height as usize],
        &data.rgba,
    );
    let options = egui::TextureOptions {
        mipmap_mode: Some(egui::TextureFilter::Linear),
        ..egui::TextureOptions::LINEAR
    };
    let t = ctx.load_texture(id, image, options);
    TEXTURES.with(|m| m.borrow_mut().insert(id, t.clone()));
    Some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> serde_json::Value {
        serde_json::from_str(include_str!("../tests/icons_cases.json")).unwrap()
    }

    #[test]
    fn a_devices_kind_is_the_parity_tables() {
        for c in spec()["kind"].as_array().unwrap() {
            let row = &c["row"];
            let got = kind(
                row["name"].as_str().unwrap_or(""),
                row["model"].as_str().unwrap_or(""),
                row["screen"].as_bool(),
                row["group"].as_bool().unwrap_or(false),
                c["role"] == "receiver",
            );
            assert_eq!(got, c["want"].as_str().unwrap(), "{}", c["id"]);
        }
    }

    #[test]
    fn the_words_are_the_specs() {
        let words = &spec()["words"];
        for (k, ours) in [
            ("console", CONSOLE),
            ("projector", PROJECTOR),
            ("computer", COMPUTER),
            ("phone", PHONE),
            ("whole_words", WHOLE_WORDS),
        ] {
            let theirs: Vec<&str> = words[k]
                .as_array()
                .unwrap()
                .iter()
                .map(|w| w.as_str().unwrap())
                .collect();
            assert_eq!(theirs, ours, "{k}");
        }
        let order: Vec<&str> = words["order"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w.as_str().unwrap())
            .collect();
        assert_eq!(
            order,
            ["console", "projector", "computer", "phone"],
            "the order kind() tries them in"
        );
    }

    #[test]
    fn every_kind_and_state_is_drawn() {
        let spec = spec();
        for id in spec["ids"]["kind"]
            .as_array()
            .unwrap()
            .iter()
            .chain(spec["ids"]["state"].as_array().unwrap())
        {
            let id = id.as_str().unwrap();
            let data = eframe::icon_data::from_png_bytes(png(id).unwrap_or_else(|| panic!("{id}")))
                .unwrap();
            assert_eq!((data.width, data.height), (48, 48), "{id}");
        }
    }
}
