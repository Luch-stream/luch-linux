//! What a receiver plays for us, from `MediaState` and `MediaStateChanged` (`media_state`, PROTOCOL.md 4b).

use std::time::Instant;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum State {
    #[default]
    Loading,
    Playing,
    Paused,
    Ended,
    Error,
    /// The TV did not open its player and waits for someone to open Luch on it (`screen_not_shown`).
    Waiting,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Playback {
    pub state: State,
    /// Seconds.
    pub position: f64,
    /// `None` for a live stream, or while not known.
    pub duration: Option<f64>,
    pub(crate) rate: f64,
    pub(crate) reported: Option<Instant>,
}

impl Playback {
    /// `None` when nothing plays: `{}`, or the `stopped` that ends it.
    pub fn parse(json: &str) -> Option<Playback> {
        let v: serde_json::Value = serde_json::from_str(json).ok()?;
        let state = match v["state"].as_str()? {
            "loading" => State::Loading,
            "playing" => State::Playing,
            "paused" => State::Paused,
            "ended" => State::Ended,
            "error" => State::Error,
            "waiting" => State::Waiting,
            _ => return None,
        };
        Some(Playback {
            state,
            position: v["pos"].as_f64().unwrap_or(0.0).max(0.0),
            duration: v["dur"].as_f64().filter(|d| *d > 0.0),
            rate: v["rate"].as_f64().unwrap_or(1.0),
            reported: None,
        })
    }

    /// The receiver sends progress only every few seconds. Keep its last
    /// position intact and advance just the clock and slider between reports.
    pub(crate) fn position_at(&self, now: Instant) -> f64 {
        let elapsed = match (self.state, self.reported) {
            (State::Playing, Some(at)) => now.duration_since(at).as_secs_f64(),
            _ => 0.0,
        };
        (self.position + elapsed * self.rate).clamp(0.0, self.duration.unwrap_or(f64::MAX))
    }
}

/// A receiver's volume, from `GetVolume` and `SetVolume`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Volume {
    /// 0 to 100.
    pub level: u8,
    pub muted: bool,
}

impl Volume {
    /// `None` while the receiver has not said (`{}`).
    pub fn parse(json: &str) -> Option<Volume> {
        let v: serde_json::Value = serde_json::from_str(json).ok()?;
        Some(Volume {
            level: v["level"].as_f64()?.round().clamp(0.0, 100.0) as u8,
            muted: v["muted"] == true,
        })
    }
}

/// `1:05` or `1:02:03`, as players write a time.
pub fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_film_playing() {
        let p = Playback::parse(r#"{"t":"media_state","state":"playing","pos":65.4,"dur":5400}"#);
        assert_eq!(
            p,
            Some(Playback {
                state: State::Playing,
                position: 65.4,
                duration: Some(5400.0),
                rate: 1.0,
                reported: None,
            })
        );
    }

    #[test]
    fn a_live_stream_has_no_length() {
        let p = Playback::parse(r#"{"state":"paused","pos":1,"dur":null}"#).unwrap();
        assert_eq!((p.state, p.duration), (State::Paused, None));
    }

    /// The TV could not bring its screen up: the show waits there for a minute (PROTOCOL.md 4).
    #[test]
    fn a_show_waiting_for_the_tv() {
        let p =
            Playback::parse(r#"{"t":"media_state","state":"waiting","reason":"screen_not_shown"}"#);
        assert_eq!(p.map(|p| p.state), Some(State::Waiting));
    }

    #[test]
    fn nothing_or_stopped() {
        assert_eq!(Playback::parse("{}"), None);
        assert_eq!(
            Playback::parse(r#"{"state":"stopped","reason":"back"}"#),
            None
        );
    }

    #[test]
    fn a_volume_when_the_receiver_has_said() {
        let v = Volume::parse(r#"{"level":40,"muted":false}"#);
        assert_eq!(
            v,
            Some(Volume {
                level: 40,
                muted: false
            })
        );
        assert_eq!(Volume::parse("{}"), None);
    }

    #[test]
    fn times_as_players_write_them() {
        assert_eq!(clock(65.4), "1:05");
        assert_eq!(clock(3723.0), "1:02:03");
    }
}
