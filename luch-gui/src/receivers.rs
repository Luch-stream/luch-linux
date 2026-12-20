//! The receivers luchd knows, from `Receivers()` and `Devices()` (docs/dbus.md).

/// A row of `Receivers()`, the tuple `a(sssssqbb)`: id, name, model, address, interface, control port, whether a
/// control channel is open, whether it is being mirrored to.
pub type Row = (String, String, String, String, String, u16, bool, bool);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Receiver {
    pub id: String,
    pub name: String,
    pub model: String,
    pub mirroring: bool,
    /// What `Devices` says can be done with it: `mirror`, `media`, `photo`, `doc`, `apps`, `volume`, `subs`, `rate`.
    /// Empty when luchd is older than `Devices`.
    pub can: Vec<String>,
    /// Its volume and battery as `Devices` says them (`🔊 35% · 🔋 80%`, PROTOCOL.md 4e); empty while not known.
    pub levels: String,
    /// Heard over Wi-Fi Direct without a Wi-Fi Display answer: maybe a screen (`Devices`' `possible`). Listed under
    /// the Miracast search.
    pub possible: bool,
    /// Where this computer's own show on it may move (`Devices`' `move`, PROTOCOL.md 4p), in luchd's order; empty
    /// when nothing of ours plays there.
    pub moves: Vec<Move>,
    /// Every way to this TV that shows a screen (`Devices`' `transports`), luchd's pick first: Luch, Cast, AirPlay,
    /// Miracast, DLNA.
    pub ways: Vec<Way>,
}

/// One way to a TV: its kind (`luch`, `cast`, `airplay`...) and the id a show by it is asked with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Way {
    pub kind: String,
    pub id: String,
}

/// The ways of a `Devices` row that show a screen, in luchd's order.
fn ways(device: &serde_json::Value) -> Vec<Way> {
    device["transports"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| {
            t["can"]
                .as_array()
                .is_some_and(|c| c.iter().any(|c| c == "mirror"))
        })
        .filter_map(|t| {
            Some(Way {
                kind: t["kind"].as_str().filter(|k| !k.is_empty())?.into(),
                id: t["id"].as_str().filter(|i| !i.is_empty())?.into(),
            })
        })
        .collect()
}

/// A TV under "Move to": its id for `MoveShow`, its name, and why it cannot take the show (greyed out) if it cannot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Move {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// luchd's reason: `does not play videos`, `cannot show this screen` or `cannot play this sound`.
    pub reason: Option<String>,
}

/// The entries of a `Devices` row's `move`: the name is the label without its reason.
fn moves(device: &serde_json::Value) -> Vec<Move> {
    device["move"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = m["id"].as_str().filter(|s| !s.is_empty())?;
            let label = m["label"].as_str().filter(|s| !s.is_empty())?;
            let reason = m["reason"].as_str().map(String::from);
            let name = reason
                .as_ref()
                .and_then(|r| label.strip_suffix(&format!(" \u{2014} {r}")))
                .unwrap_or(label);
            Some(Move {
                id: id.into(),
                name: name.into(),
                enabled: m["enabled"] == true,
                reason,
            })
        })
        .collect()
}

impl Receiver {
    /// Whether this can be done with it. Without `Devices` a Luch receiver can do everything.
    pub fn able(&self, what: &str) -> bool {
        if self.can.is_empty() {
            return self.has_luch();
        }
        self.can.iter().any(|c| c == what)
    }

    /// A TV that runs no Luch is listed too (to play files). A TV that speaks several ways is one row named by its
    /// best one, so these prefixes mean there is no Luch on it.
    fn has_luch(&self) -> bool {
        !(self.id.starts_with("cast:") || self.id.starts_with("dlna:"))
    }

    pub fn can_mirror(&self) -> bool {
        if self.can.is_empty() {
            return self.has_luch();
        }
        self.able("mirror")
    }

    /// The card's second line with the TV's volume and battery after it, once they are known.
    pub fn with_levels(&self, line: String) -> String {
        if self.levels.is_empty() {
            line
        } else {
            format!("{line} — {}", self.levels)
        }
    }

    /// luchd does not say what kind of device this is; a projector usually says so in its name or model.
    /// The same rule as its icon (icons::kind, luch-parity spec/icons.json).
    pub fn is_projector(&self) -> bool {
        crate::icons::kind(&self.name, &self.model, None, false, true) == "kind-projector"
    }
}

impl From<Row> for Receiver {
    fn from((id, name, model, _, _, _, _, mirroring): Row) -> Self {
        Receiver {
            id,
            name,
            model,
            mirroring,
            can: Vec::new(),
            levels: String::new(),
            possible: false,
            moves: Vec::new(),
            ways: Vec::new(),
        }
    }
}

/// Whether a receiver can play in step with others (`MirrorGroup`), from its `Capabilities`, as luchd decides it:
/// `None` while it has never been connected and its welcome is not known.
pub fn plays_in_step(capabilities: &str) -> Option<bool> {
    let welcome: serde_json::Value = serde_json::from_str(capabilities).unwrap_or_default();
    if welcome.as_object().is_none_or(|w| w.is_empty()) {
        return None;
    }
    let sync = &welcome["sync"];
    Some(sync["v"].as_u64().is_some_and(|v| v >= 1) && sync["clock"] == true)
}

/// Puts what `Devices` (a JSON array) says each receiver can do into the rows.
pub fn with_devices(mut receivers: Vec<Receiver>, devices: &str) -> Vec<Receiver> {
    let devices: serde_json::Value = serde_json::from_str(devices).unwrap_or_default();
    for r in &mut receivers {
        let device = devices
            .as_array()
            .into_iter()
            .flatten()
            .find(|d| d["id"] == r.id.as_str());
        r.can = device
            .and_then(|d| d["can"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|c| c.as_str().map(String::from))
            .collect();
        r.levels = device
            .and_then(|d| d["levels"]["text"].as_str())
            .unwrap_or_default()
            .to_string();
        r.possible = device.is_some_and(|d| d["possible"] == true);
        r.moves = device.map(moves).unwrap_or_default();
        r.ways = device.map(ways).unwrap_or_default();
    }
    receivers
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, name: &str, model: &str, mirroring: bool) -> Row {
        let empty = String::new();
        (
            id.into(),
            name.into(),
            model.into(),
            empty.clone(),
            empty,
            0,
            false,
            mirroring,
        )
    }

    #[test]
    fn a_row_keeps_what_the_window_shows() {
        let r = Receiver::from(row("0b6f", "Living room TV", "Android TV", true));
        assert_eq!(
            (
                r.id.as_str(),
                r.name.as_str(),
                r.model.as_str(),
                r.mirroring
            ),
            ("0b6f", "Living room TV", "Android TV", true)
        );
    }

    #[test]
    fn only_a_tv_with_luch_can_show_the_screen() {
        let can = |id| Receiver::from(row(id, "TV", "", false)).can_mirror();
        assert!(can("0b6f1c2a-4a0e-4c1b-9d3a-2f6f0c9b8e11"));
        assert!(!can("cast:1c4f"));
        assert!(!can("dlna:5f1c"));
    }

    #[test]
    fn devices_say_what_each_can_do() {
        let rows = ["tv", "dlna:5f1c"].map(|id| Receiver::from(row(id, "TV", "", false)));
        let devices =
            r#"[{"id":"tv","can":["mirror","media","volume"]},{"id":"dlna:5f1c","can":["media"]}]"#;
        let r = with_devices(rows.into(), devices);
        assert!(r[0].can_mirror() && r[0].able("volume") && !r[0].able("doc"));
        assert!(!r[1].can_mirror() && r[1].able("media") && !r[1].able("volume"));
    }

    #[test]
    fn devices_say_each_tvs_volume_and_battery() {
        let rows = ["tv", "dlna:5f1c"].map(|id| Receiver::from(row(id, "TV", "", false)));
        let devices = r#"[{"id":"tv","can":["mirror"],"levels":{"text":"🔊 35% · 🔋 80%","volume":35,"muted":false}},
                          {"id":"dlna:5f1c","can":["media"]}]"#;
        let r = with_devices(rows.into(), devices);
        assert_eq!(r[0].levels, "🔊 35% · 🔋 80%");
        assert_eq!(
            r[0].with_levels("Projector".into()),
            "Projector — 🔊 35% · 🔋 80%"
        );
        assert_eq!(r[1].levels, "");
        assert_eq!(r[1].with_levels("TV".into()), "TV");
    }

    #[test]
    fn devices_say_where_the_own_show_may_move() {
        let rows = ["tv", "luch-2"].map(|id| Receiver::from(row(id, "TV", "", false)));
        let devices = r#"[{"id":"tv","move":[{"id":"luch-2","label":"Bedroom TV","enabled":true},
            {"id":"dlna:5","label":"Kitchen TV \u2014 cannot show this screen","enabled":false,"reason":"cannot show this screen"},
            {"id":"","label":"nameless","enabled":true}]},
            {"id":"luch-2"}]"#;
        let r = with_devices(rows.into(), devices);
        assert_eq!(
            r[0].moves,
            [
                Move {
                    id: "luch-2".into(),
                    name: "Bedroom TV".into(),
                    enabled: true,
                    reason: None
                },
                Move {
                    id: "dlna:5".into(),
                    name: "Kitchen TV".into(),
                    enabled: false,
                    reason: Some("cannot show this screen".into())
                }
            ]
        );
        assert!(r[1].moves.is_empty());
    }

    #[test]
    fn without_devices_a_luch_receiver_can_everything() {
        let r = with_devices(vec![Receiver::from(row("tv", "TV", "", false))], "[]");
        assert!(r[0].can_mirror() && r[0].able("doc"));
    }

    #[test]
    fn playing_in_step_is_in_the_welcome() {
        assert_eq!(plays_in_step("{}"), None);
        assert_eq!(plays_in_step(""), None);
        assert_eq!(
            plays_in_step(r#"{"sync":{"v":1,"clock":true}}"#),
            Some(true)
        );
        assert_eq!(
            plays_in_step(r#"{"sync":{"v":1,"clock":false}}"#),
            Some(false)
        );
        assert_eq!(plays_in_step(r#"{"hw":{}}"#), Some(false));
    }

    #[test]
    fn a_projector_is_known_by_its_name_or_model() {
        let is = |name, model| Receiver::from(row("a", name, model, false)).is_projector();
        assert!(is("Bedroom", "Smart Projector"));
        assert!(is("Проєктор у спальні", ""));
        assert!(!is("Living room TV", "Chromecast"));
    }

    #[test]
    fn a_possible_screen_is_marked() {
        let rows = vec![
            Receiver::from(row("miracast:02:00:00:00:00:88", "Strict TV", "", false)),
            Receiver::from(row("cast:1", "Kitchen", "", false)),
        ];
        let devices = r#"[{"id":"miracast:02:00:00:00:00:88","can":["mirror"],"possible":true},
                          {"id":"cast:1","can":["mirror","media"]}]"#;
        let r = with_devices(rows, devices);
        assert!(r[0].possible && r[0].can_mirror());
        assert!(!r[1].possible);
    }
}
