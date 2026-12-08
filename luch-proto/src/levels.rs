//! The TV's levels next to its name (PROTOCOL.md 4e): its volume, and its battery when it has one, read from a Luch
//! welcome and the lines pushed after it, a Google Cast receiver status or a DLNA renderer's RenderingControl, and
//! said as the one text every sender shows (`🔊 35% · 🔋 80%`). luch-parity's `spec/levels.json` holds every sender
//! to the same text; `tests/levels.rs` runs it here.

use std::time::Duration;

use serde_json::Value;

/// At this many percent or fewer, off the cable, the battery is shown as low.
const LOW: u8 = 20;

/// A failed query keeps values younger than this (since they were last heard) and clears older ones.
pub const STALE: Duration = Duration::from_secs(120);

/// A TV is not asked again sooner than this after it was asked, answered or not.
pub const ASK_EVERY: Duration = Duration::from_secs(5);

/// Whether the short query asks a TV now (PROTOCOL.md 4e, "Whom it asks"): it speaks the probe (`tls`: its last
/// welcome carried `tls_port`, or its mDNS TXT `tls`), this sender is not connected or sending to it, and it was not
/// asked in the last 5 s (`asked_ago`: None when never).
pub fn should_ask(tls: bool, connected: bool, asked_ago: Option<Duration>) -> bool {
    tls && !connected && asked_ago.is_none_or(|a| a >= ASK_EVERY)
}

/// What is known of one TV. Each value is kept until a good one replaces it: a field missing or of the wrong type
/// changes nothing (PROTOCOL.md 4e, "What a later line changes").
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct Levels {
    /// The volume in percent; None until a level was heard (a TV whose amplifier keeps it never tells one).
    pub volume: Option<u8>,
    pub muted: bool,
    /// The battery in percent; None until one was heard (most TVs have none).
    pub battery: Option<u8>,
    /// On the cable.
    pub charging: bool,
}

/// A percent as shown: rounded to a whole one, halves up, and held to 0..100. Only JSON numbers count.
fn percent(v: &Value) -> Option<u8> {
    let n = v.as_f64()?;
    Some((n + 0.5).floor().clamp(0.0, 100.0) as u8)
}

impl Levels {
    /// A Luch receiver's welcome: `volume` (left out, or null from an older receiver, when the TV keeps its volume
    /// to itself) and `hw.device`. What it leaves out stays as it was.
    pub fn apply_welcome(&mut self, w: &Value) {
        self.read_volume(&w["volume"]);
        self.read_device(&w["hw"]["device"]);
    }

    /// A line the receiver pushed: `volume` (4e), `device` (4e) or `stats` (section 5, its device fields when they
    /// changed). Anything else is not about levels and is passed over.
    pub fn apply(&mut self, m: &Value) {
        match m["t"].as_str() {
            Some("volume") => self.read_volume(m),
            Some("device") | Some("stats") => self.read_device(m),
            _ => {}
        }
    }

    /// The `status` of a Cast RECEIVER_STATUS: `volume.level` is 0..1.
    pub fn apply_cast(&mut self, status: &Value) {
        let v = &status["volume"];
        if let Some(l) = v["level"].as_f64() {
            self.volume = percent(&Value::from(l * 100.0));
        }
        if let Some(m) = v["muted"].as_bool() {
            self.muted = m;
        }
    }

    /// A DLNA renderer's RenderingControl answers, as the SOAP body has them: GetVolume's `CurrentVolume` (0..100)
    /// and GetMute's `CurrentMute` (None when the TV cannot tell it). One that does not read changes nothing.
    pub fn apply_dlna(&mut self, volume: Option<&str>, mute: Option<&str>) {
        if let Some(l) = volume.and_then(|v| v.trim().parse::<f64>().ok()) {
            self.volume = percent(&Value::from(l));
        }
        match mute.map(|m| m.trim().to_ascii_lowercase()).as_deref() {
            Some("1" | "true") => self.muted = true,
            Some("0" | "false") => self.muted = false,
            _ => {}
        }
    }

    /// A query of this TV failed (no connection, or no welcome in its 1.5 s), `heard_ago` after its values were
    /// last heard: they stay while younger than 2 minutes, older ones are cleared.
    pub fn query_failed(&mut self, heard_ago: Duration) {
        if heard_ago >= STALE {
            *self = Levels::default();
        }
    }

    /// {"level","muted"} in a welcome or a `volume` line, each where it is of its type.
    fn read_volume(&mut self, v: &Value) {
        if let Some(l) = percent(&v["level"]) {
            self.volume = Some(l);
        }
        if let Some(m) = v["muted"].as_bool() {
            self.muted = m;
        }
    }

    /// `battery` and `charging` in a welcome's `hw.device`, a `device` or a `stats` line, each where it is of its
    /// type (`stats` carries only those that changed).
    fn read_device(&mut self, d: &Value) {
        if let Some(b) = percent(&d["battery"]) {
            self.battery = Some(b);
        }
        if let Some(c) = d["charging"].as_bool() {
            self.charging = c;
        }
    }

    /// Nothing known: no volume and no battery. A full battery alone is known but shows nothing (`text` is empty).
    pub fn is_empty(&self) -> bool {
        self.volume.is_none() && self.battery.is_none()
    }

    /// The text next to the TV's name, as on Linux, whose fonts all have 🪫: `text_with(true)`.
    pub fn text(&self) -> String {
        self.text_with(true)
    }

    /// The text next to the TV's name: `🔊 35%` (`🔇` when muted), then the battery (`🔌` on the cable, `🪫` at
    /// 20% or less, else `🔋`), ` · ` between; empty when there is nothing to show. Without `low_glyph` (a system
    /// with no 🪫, U+1FAAB) a low battery reads `🔋 15% !`. A full battery (100%) is not shown.
    pub fn text_with(&self, low_glyph: bool) -> String {
        let mut parts = Vec::new();
        if let Some(v) = self.volume {
            parts.push(format!("{} {v}%", if self.muted { "🔇" } else { "🔊" }));
        }
        if let Some(b) = self.battery.filter(|&b| b < 100) {
            parts.push(if self.charging {
                format!("🔌 {b}%")
            } else if b > LOW {
                format!("🔋 {b}%")
            } else if low_glyph {
                format!("🪫 {b}%")
            } else {
                format!("🔋 {b}% !")
            });
        }
        parts.join(" · ")
    }

    /// As `Devices` and the browser's popup carry it: the text and the numbers, absent ones left out; `{}` when
    /// nothing is known.
    pub fn to_json(&self) -> Value {
        let mut o = serde_json::json!({});
        if self.is_empty() {
            return o;
        }
        o["text"] = self.text().into();
        if let Some(v) = self.volume {
            o["volume"] = v.into();
            o["muted"] = self.muted.into();
        }
        if let Some(b) = self.battery {
            o["battery"] = b.into();
            o["charging"] = self.charging.into();
        }
        o
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_new_welcome_keeps_what_it_leaves_out() {
        let mut l = Levels::default();
        l.apply_welcome(&json!({"hw": {"device": {"battery": 50, "charging": false}}}));
        l.apply_welcome(&json!({"volume": {"level": 10, "muted": false}}));
        assert_eq!(l.text(), "🔊 10% · 🔋 50%");
    }

    #[test]
    fn other_lines_change_nothing() {
        let mut l = Levels::default();
        l.apply_welcome(&json!({"volume": {"level": 10, "muted": false}}));
        l.apply(&json!({"t": "media_state", "state": "playing", "level": 90}));
        assert_eq!(l.text(), "🔊 10%");
    }

    #[test]
    fn the_json_carries_only_what_is_known() {
        let mut l = Levels::default();
        assert_eq!(l.to_json(), json!({}));
        l.apply(&json!({"t": "volume", "muted": true}));
        assert_eq!(l.to_json(), json!({}));
        l.apply_welcome(&json!({"volume": {"level": 35, "muted": true}}));
        assert_eq!(
            l.to_json(),
            json!({"text": "🔇 35%", "volume": 35, "muted": true})
        );
        l.apply(&json!({"t": "device", "battery": 80, "charging": false}));
        assert_eq!(
            l.to_json(),
            json!({"text": "🔇 35% · 🔋 80%", "volume": 35, "muted": true, "battery": 80, "charging": false})
        );
    }
}
