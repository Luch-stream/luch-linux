//! The live numbers of a show, from `Stats(id)`.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    /// Frames a second this computer sends; zero until the first picture.
    pub fps: u32,
    /// Capture to decoded picture, without the screen's own delay.
    pub latency_ms: Option<u32>,
    /// The stream's size, e.g. `1920x1080`.
    pub res: Option<String>,
    /// The screen-sharing dialog of this computer waits for an answer.
    pub asking: bool,
    /// luchd has numbers of this computer's side, which it has from the moment a show runs.
    pub running: bool,
    /// The sound is sent as silence.
    pub muted: bool,
}

impl Stats {
    /// luchd answers `{}` while nothing is shown; anything unreadable counts as that too.
    pub fn parse(json: &str) -> Stats {
        let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
        let number = |x: &serde_json::Value| x.as_f64().map(|n| n.round().max(0.0) as u32);
        Stats {
            fps: number(&v["sender"]["fps"]).unwrap_or(0),
            latency_ms: number(&v["est_ms"]),
            res: v["sender"]["res"].as_str().map(String::from),
            asking: v["state"] == "asking",
            running: v["sender"].is_object(),
            muted: v["muted"].as_bool().unwrap_or(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_show() {
        let s = Stats::parse(
            r#"{"est_ms": 13.5, "sender": {"fps": 45, "res": "1920x1080"}, "receiver": {"fps": 47}}"#,
        );
        assert_eq!(
            s,
            Stats {
                fps: 45,
                latency_ms: Some(14),
                res: Some("1920x1080".into()),
                asking: false,
                running: true,
                muted: false
            }
        );
        assert!(Stats::parse(r#"{"muted": true}"#).muted);
    }

    #[test]
    fn waiting_for_the_screen_sharing_dialog() {
        assert!(Stats::parse(r#"{"state": "asking"}"#).asking);
    }

    #[test]
    fn nothing_shown_or_unreadable() {
        assert_eq!(Stats::parse("{}"), Stats::default());
        assert_eq!(Stats::parse(""), Stats::default());
    }
}
