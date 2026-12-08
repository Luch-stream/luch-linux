//! Previous and next episode for media a browser cast (luch-android PROTOCOL.md 4b, "Episodes"): the page's `nav`
//! goes to the receiver, its `media_go` to the browser (D-Bus `MediaGo`), and the receiver hears `nav_failed` when the
//! browser neither cast the other episode nor said it could not within `WAIT`.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{json, Value};

/// How long a receiver's `media_go` waits for the other episode before luchd answers `nav_failed` itself.
pub const WAIT: Duration = Duration::from_secs(30);

/// A page's nav as the receiver gets it: an object, or null to take the offer away; anything else is refused.
pub fn parse(json: &str) -> Result<Value, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("nav: {e}"))?;
    if v.is_object() || v.is_null() {
        Ok(v)
    } else {
        Err("nav must be an object or null".into())
    }
}

pub fn media_nav(nav: Value) -> Value {
    json!({"t": "media_nav", "nav": nav})
}

pub fn failed(detail: &str) -> Value {
    json!({"t": "error", "code": "nav_failed", "for": "media_go", "detail": detail})
}

/// "next" or "prev" from a receiver's media_go; None for anything else.
pub fn to_of(msg: &Value) -> Option<&'static str> {
    match msg["to"].as_str() {
        Some("next") => Some("next"),
        Some("prev") => Some("prev"),
        _ => None,
    }
}

/// The media_go each receiver waits on an answer to, by number: an answer (a new cast, the browser's failure) ends
/// the wait, and a timer finds out whether the wait it was started for is still the one open.
#[derive(Default)]
pub struct Waits {
    open: HashMap<String, u64>,
    next: u64,
}

impl Waits {
    /// A media_go came: its number, for the timer.
    pub fn asked(&mut self, id: &str) -> u64 {
        self.next += 1;
        self.open.insert(id.to_string(), self.next);
        self.next
    }

    /// The other episode was cast, or the browser said it could not.
    pub fn answered(&mut self, id: &str) -> bool {
        self.open.remove(id).is_some()
    }

    /// The timer of wait `n`: true (and the wait closed) when nothing answered it.
    pub fn expired(&mut self, id: &str, n: u64) -> bool {
        if self.open.get(id) == Some(&n) {
            self.open.remove(id);
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nav_is_an_object_or_null() {
        assert_eq!(
            parse(r#"{"episode":5,"next":{"episode":6}}"#).unwrap()["next"]["episode"],
            6
        );
        assert!(parse("null").unwrap().is_null());
        assert!(parse("5").is_err());
        assert!(parse("[").is_err());
        assert_eq!(
            media_nav(Value::Null),
            json!({"t": "media_nav", "nav": null})
        );
        assert_eq!(failed("x")["for"], "media_go");
        assert_eq!(failed("x")["code"], "nav_failed");
    }

    #[test]
    fn only_next_and_prev() {
        assert_eq!(to_of(&json!({"t": "media_go", "to": "next"})), Some("next"));
        assert_eq!(to_of(&json!({"t": "media_go", "to": "prev"})), Some("prev"));
        assert_eq!(to_of(&json!({"t": "media_go", "to": "previous"})), None);
        assert_eq!(to_of(&json!({"t": "media_go"})), None);
    }

    #[test]
    fn a_wait_ends_by_an_answer_or_its_own_timer_only() {
        let mut w = Waits::default();
        let a = w.asked("tv");
        assert!(w.answered("tv"));
        assert!(!w.expired("tv", a), "answered: the timer says nothing");
        let b = w.asked("tv");
        let c = w.asked("tv"); // asked again before the first timer
        assert!(
            !w.expired("tv", b),
            "an older timer does not close the newer wait"
        );
        assert!(w.expired("tv", c));
        assert!(!w.expired("tv", c), "once");
        assert!(!w.answered("tv"));
        w.asked("other");
        assert!(!w.answered("tv"));
    }
}
