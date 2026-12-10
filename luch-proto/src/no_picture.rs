//! A mirror whose picture does not come (PROTOCOL.md 4, "When sound comes and no picture"): from what reached the
//! receiver since the session's start, whether to say so and why. Sound or the sender's stats arrive, and for
//! [`AFTER_MS`] not one video datagram: the sender's `sender_stats` tell a picture it does not make (0 fps, a shared
//! app hidden, its screen off) from one it sends that never arrives. Times are ms of any clock the caller keeps;
//! luch-parity's spec/no_picture.json (copied as no_picture_cases.json) is its test, as Android's NoPicture.java.

use crate::msg::{CAPTURE_APP_HIDDEN, CAPTURE_SCREEN_OFF};

/// How long after the start a session with sound and no video datagram is said to have no picture.
pub const AFTER_MS: u64 = 5000;

/// Why there is no picture, from the sender's latest stats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The person shared one app or window and it is not on the sender's screen.
    AppHidden,
    /// The sender's screen is off.
    ScreenOff,
    /// The sender says 0 fps: it makes no picture.
    NotMade,
    /// The sender says fps above 0: it sends and none arrives.
    NotArriving,
    /// No fps at all: an older sender.
    Unknown,
}

impl Why {
    /// The name in the parity spec and the log.
    pub fn wire(self) -> &'static str {
        match self {
            Why::AppHidden => "app_hidden",
            Why::ScreenOff => "screen_off",
            Why::NotMade => "not_made",
            Why::NotArriving => "not_arriving",
            Why::Unknown => "unknown",
        }
    }
}

/// One session's judge: each `start` makes a new one.
#[derive(Debug, Clone)]
pub struct NoPicture {
    start: u64,
    heard: bool,
    video: bool,
    said: bool,
    clear: bool,
    stats: bool,
    /// The sender's latest fps; None before any stats said one.
    fps: Option<f64>,
    /// Its latest capture, None when it says none (or one this receiver does not know).
    capture: Option<&'static str>,
    told: Option<Why>,
}

impl NoPicture {
    pub fn new(start_ms: u64) -> Self {
        NoPicture {
            start: start_ms,
            heard: false,
            video: false,
            said: false,
            clear: false,
            stats: false,
            fps: None,
            capture: None,
            told: None,
        }
    }

    /// A sound packet arrived.
    pub fn audio(&mut self, _now_ms: u64) {
        self.heard = true;
    }

    /// A video datagram arrived. The first after the receiver said the picture was missing returns its delay, ms
    /// from the start, for the log; otherwise None.
    pub fn video(&mut self, now_ms: u64) -> Option<u64> {
        if self.video {
            return None;
        }
        self.video = true;
        if !self.said {
            return None;
        }
        self.clear = true;
        Some(now_ms.saturating_sub(self.start))
    }

    /// A sender_stats: its fps (stats without one keep the last), its capture (one not known reads as absent).
    pub fn sender_stats(&mut self, fps: Option<f64>, capture: Option<&str>) {
        self.stats = true;
        if let Some(f) = fps.filter(|f| *f >= 0.0) {
            self.fps = Some(f);
        }
        self.capture = match capture {
            Some(CAPTURE_APP_HIDDEN) => Some(CAPTURE_APP_HIDDEN),
            Some(CAPTURE_SCREEN_OFF) => Some(CAPTURE_SCREEN_OFF),
            _ => None,
        };
    }

    /// What to say now, None for nothing: too early, nothing heard, or the picture came.
    pub fn check(&mut self, now_ms: u64) -> Option<Why> {
        if self.video || now_ms.saturating_sub(self.start) < AFTER_MS || !self.heard && !self.stats
        {
            return None;
        }
        let w = match (self.capture, self.fps) {
            (Some(CAPTURE_APP_HIDDEN), _) => Why::AppHidden,
            (Some(CAPTURE_SCREEN_OFF), _) => Why::ScreenOff,
            (_, Some(f)) if f == 0.0 => Why::NotMade,
            (_, Some(_)) => Why::NotArriving,
            (_, None) => Why::Unknown,
        };
        self.said = true;
        Some(w)
    }

    /// As [`check`](Self::check), but only a verdict other than the last one returned here: what is new to say.
    pub fn changed(&mut self, now_ms: u64) -> Option<Why> {
        let w = self.check(now_ms)?;
        if self.told == Some(w) {
            return None;
        }
        self.told = Some(w);
        Some(w)
    }

    /// True once after the picture came following something said: the words can go.
    pub fn cleared(&mut self) -> bool {
        std::mem::take(&mut self.clear)
    }

    /// Whether a video datagram arrived.
    pub fn got_video(&self) -> bool {
        self.video
    }

    /// The verdict last returned by [`changed`](Self::changed), None for none: for a problem report.
    pub fn told(&self) -> Option<Why> {
        self.told
    }

    /// The sender's latest fps and capture, for the log line.
    pub fn sender_says(&self) -> Option<(Option<f64>, Option<&'static str>)> {
        self.stats.then_some((self.fps, self.capture))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// Every case of luch-parity's spec/no_picture.json (copied as no_picture_cases.json).
    #[test]
    fn every_parity_case() {
        let spec: Value = serde_json::from_str(include_str!("no_picture_cases.json")).unwrap();
        assert_eq!(spec["after_ms"].as_u64(), Some(AFTER_MS));
        let cases = spec["cases"].as_array().unwrap();
        assert_eq!(
            cases.len(),
            14,
            "luch-parity spec/no_picture.json has 14 cases"
        );
        for c in cases {
            let id = c["id"].as_str().unwrap();
            let start = 1_000_000u64;
            let mut judge = NoPicture::new(start);
            let events = c["events"].as_array().unwrap();
            let mut e = 0;
            let mut late = None;
            for check in c["checks"].as_array().unwrap() {
                let at = check["at_ms"].as_u64().unwrap();
                while e < events.len() && events[e]["at_ms"].as_u64().unwrap() <= at {
                    let ev = &events[e];
                    e += 1;
                    let t = start + ev["at_ms"].as_u64().unwrap();
                    if ev["audio"] == true {
                        judge.audio(t);
                    }
                    if ev["video"] == true {
                        if let Some(l) = judge.video(t) {
                            late = Some(l);
                        }
                    }
                    if let Some(s) = ev.get("stats").filter(|s| s.is_object()) {
                        judge.sender_stats(s["fps"].as_f64(), s["capture"].as_str());
                    }
                }
                let got = judge.check(start + at).map(Why::wire);
                assert_eq!(got, check["want"].as_str(), "{id} at {at}");
            }
            assert_eq!(
                late,
                c["late_ms"].as_u64(),
                "{id}: the picture's delay logged"
            );
        }
    }

    #[test]
    fn say_once_a_why_then_quiet() {
        let mut j = NoPicture::new(0);
        j.audio(100);
        assert_eq!(j.changed(5000), Some(Why::Unknown));
        assert_eq!(
            j.changed(6000),
            None,
            "the same verdict again is not said again"
        );
        j.sender_stats(Some(0.0), None);
        assert_eq!(j.changed(7000), Some(Why::NotMade));
        assert_eq!(j.told(), Some(Why::NotMade));
        assert_eq!(j.video(8000), Some(8000));
        assert!(j.got_video());
        assert_eq!(j.changed(9000), None);
        assert!(j.cleared(), "the picture came: what was said goes");
        assert!(!j.cleared(), "once");
    }
}
