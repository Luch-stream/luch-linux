//! The TV's levels next to its name (PROTOCOL.md 4e): its volume, and its battery when it has one, read from a Luch
//! welcome and the lines pushed after it, a Google Cast receiver status or a DLNA renderer's RenderingControl, and
//! said as the one text every sender shows (`🔊 35% · 🔋 80%`). luch-parity's `spec/levels.json` holds every sender
//! to the same text; `tests/levels.rs` runs it here.

use serde_json::Value;

/// At this many percent or fewer, off the cable, the battery is shown as low.
const LOW: u8 = 20;

/// What is known of one TV. Fields of the wrong type in a message read as absent, as PROTOCOL.md 3 says of any.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct Levels {
    /// The volume in percent; None when the TV does not tell it (its amplifier keeps it).
    pub volume: Option<u8>,
    pub muted: bool,
    /// The battery in percent; None without a battery (most TVs).
    pub battery: Option<u8>,
    /// On power: plugged in, or no battery.
    pub charging: bool,
}

/// A percent as shown: rounded to a whole one, halves up, and held to 0..100. Only JSON numbers count.
fn percent(v: &Value) -> Option<u8> {
    let n = v.as_f64()?;
    Some((n + 0.5).floor().clamp(0.0, 100.0) as u8)
}

impl Levels {
    /// A Luch receiver's welcome: `volume` (left out, or null from an older receiver, when the TV keeps its volume
    /// to itself) and `hw.device`.
    pub fn apply_welcome(&mut self, w: &Value) {
        self.volume = None;
        self.muted = false;
        self.battery = None;
        self.charging = false;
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
        let level = v["level"].as_f64().map(|l| Value::from(l * 100.0));
        self.volume = level.as_ref().and_then(percent);
        self.muted = v["muted"].as_bool().unwrap_or(false);
    }

    /// A DLNA renderer's RenderingControl answers, as the SOAP body has them: GetVolume's `CurrentVolume` (0..100)
    /// and GetMute's `CurrentMute` (None when the TV cannot tell it).
    pub fn apply_dlna(&mut self, volume: Option<&str>, mute: Option<&str>) {
        let level = volume.and_then(|v| v.trim().parse::<f64>().ok());
        self.volume = level.map(Value::from).as_ref().and_then(percent);
        self.muted = matches!(
            mute.map(|m| m.trim().to_ascii_lowercase()).as_deref(),
            Some("1" | "true")
        );
    }

    /// {"level","muted"} in a welcome or a `volume` line; a level that is not a number takes the volume away.
    fn read_volume(&mut self, v: &Value) {
        self.volume = percent(&v["level"]);
        self.muted = v["muted"].as_bool().unwrap_or(false);
    }

    /// `battery` and `charging` where present: a `stats` line carries only those that changed, so a missing field
    /// keeps what was known. A welcome's device starts from nothing (`apply_welcome`).
    fn read_device(&mut self, d: &Value) {
        if let Some(b) = d.get("battery") {
            self.battery = percent(b);
        }
        if let Some(c) = d.get("charging") {
            self.charging = c.as_bool().unwrap_or(false);
        }
    }

    /// Nothing to show: no volume and no battery.
    pub fn is_empty(&self) -> bool {
        self.volume.is_none() && self.battery.is_none()
    }

    /// The text next to the TV's name: `🔊 35%` (`🔇` when muted), then the battery (`🔌` on the cable, `🪫` at
    /// 20% or less, else `🔋`), ` · ` between; empty when there is nothing to show.
    pub fn text(&self) -> String {
        let mut parts = Vec::new();
        if let Some(v) = self.volume {
            parts.push(format!("{} {v}%", if self.muted { "🔇" } else { "🔊" }));
        }
        if let Some(b) = self.battery {
            let icon = if self.charging {
                "🔌"
            } else if b <= LOW {
                "🪫"
            } else {
                "🔋"
            };
            parts.push(format!("{icon} {b}%"));
        }
        parts.join(" · ")
    }

    /// As `Devices` and the browser's popup carry it: the text and the numbers, absent ones left out.
    pub fn to_json(&self) -> Value {
        let mut o = serde_json::json!({"text": self.text()});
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
    fn a_new_welcome_forgets_the_old_battery() {
        let mut l = Levels::default();
        l.apply_welcome(&json!({"hw": {"device": {"battery": 50, "charging": false}}}));
        l.apply_welcome(&json!({"volume": {"level": 10, "muted": false}}));
        assert_eq!(l.text(), "🔊 10%");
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
