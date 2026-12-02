//! `FindProgress`: what the search for receivers is trying (docs/dbus.md).

#[derive(Clone, Debug, PartialEq)]
pub enum RungState {
    Waiting,
    Running,
    Done,
    Failed,
    /// A receiver was found before it was needed.
    Skipped,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rung {
    /// `mdns`, `scan`, `ble`, `sound`, `qr` or `direct`.
    pub name: String,
    pub state: RungState,
    /// luchd's words on it.
    pub note: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Search {
    pub running: bool,
    pub rungs: Vec<Rung>,
}

impl Search {
    pub fn parse(json: &str) -> Search {
        let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
        let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_string();
        let rungs = v["rungs"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| Rung {
                name: text(&r["rung"]),
                state: match r["state"].as_str() {
                    Some("running") => RungState::Running,
                    Some("done") => RungState::Done,
                    Some("failed") => RungState::Failed,
                    Some("skipped") => RungState::Skipped,
                    _ => RungState::Waiting,
                },
                note: text(&r["note"]),
            })
            .collect();
        Search {
            running: v["running"] == true,
            rungs,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_climb_under_way() {
        let s = Search::parse(
            r#"{"running":true,"rungs":[{"rung":"mdns","state":"done","note":"0 found"},{"rung":"ble","state":"failed","note":"Bluetooth is off"}]}"#,
        );
        assert!(s.running);
        assert_eq!(s.rungs.len(), 2);
        assert_eq!(s.rungs[1].state, RungState::Failed);
        assert_eq!(s.rungs[1].note, "Bluetooth is off");
    }

    #[test]
    fn nothing_yet() {
        assert_eq!(Search::parse("{}"), Search::default());
    }
}
