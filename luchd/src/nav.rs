//! Previous and next episode for media a browser cast (luch-android PROTOCOL.md 4b, "Episodes"): the page's `nav`
//! goes to the receiver, its `media_go` to the browser (D-Bus `MediaGo`), and the receiver hears `nav_failed` when the
//! browser neither cast the other episode nor said it could not within `WAIT`.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{json, Value};

/// How long a receiver's `media_go` waits for the other episode before luchd answers `nav_failed` itself.
pub const WAIT: Duration = Duration::from_secs(30);

/// A page's nav as the receiver gets it: an object, or null to take the offer away; anything else is refused. Only
/// media_nav.json's fields go on, numbers as numbers and text as one plain line (`clean`): the page made it up.
pub fn parse(json: &str) -> Result<Value, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("nav: {e}"))?;
    if v.is_object() || v.is_null() {
        Ok(clean(&v))
    } else {
        Err("nav must be an object or null".into())
    }
}

/// Control and direction characters (line breaks, U+202E…) as a space, runs of spaces as one, at most 300 chars.
fn line(s: &str) -> String {
    let unsafe_char = |c: char| {
        c.is_control()
            || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}'
                | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
    };
    let spaced: String = s
        .chars()
        .map(|c| if unsafe_char(c) { ' ' } else { c })
        .collect();
    spaced
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(300)
        .collect()
}

fn number(v: &Value) -> Option<Value> {
    let n = match v {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) if !s.trim().is_empty() => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    if !n.is_finite() || n < 0.0 {
        return None;
    }
    Some(if n.fract() == 0.0 && n < 9.0e15 {
        json!(n as u64)
    } else {
        json!(n)
    })
}

fn text(v: &Value) -> Option<Value> {
    v.as_str()
        .map(line)
        .filter(|s| !s.is_empty())
        .map(Value::String)
}

fn episode(v: &Value) -> Value {
    if !v.is_object() {
        return Value::Null;
    }
    let mut o = serde_json::Map::new();
    for k in ["season", "episode"] {
        if let Some(n) = number(&v[k]) {
            o.insert(k.into(), n);
        }
    }
    if let Some(t) = text(&v["title"]) {
        o.insert("title".into(), t);
    }
    Value::Object(o)
}

/// The nav as media_nav.json has it, like the extension's episodes.js `clean`.
pub fn clean(v: &Value) -> Value {
    if !v.is_object() {
        return Value::Null;
    }
    let mut o = serde_json::Map::new();
    for k in ["show", "title"] {
        if let Some(t) = text(&v[k]) {
            o.insert(k.into(), t);
        }
    }
    for k in ["season", "episode", "outro_at"] {
        if let Some(n) = number(&v[k]) {
            o.insert(k.into(), n);
        }
    }
    for k in ["prev", "next"] {
        if let Some(e) = v.get(k) {
            o.insert(k.into(), episode(e));
        }
    }
    let by: String = v["by"]
        .as_str()
        .unwrap_or("")
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        .take(40)
        .collect();
    if !by.is_empty() {
        o.insert("by".into(), json!(by));
    }
    Value::Object(o)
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
    fn a_nav_is_cleaned_to_its_fields_and_plain_one_line_text() {
        let n = parse(
            r#"{"show":"Show\n\nFAKE","title":"\u202eevil\u202c \u2066x\u2069","season":"2","episode":5,
                "outro_at":-3,"by":"Kodik!","url":"https://x","next":{"episode":6,"title":"a\r\nb","extra":1},
                "prev":"nope"}"#,
        )
        .unwrap();
        assert_eq!(n["show"], "Show FAKE");
        assert_eq!(n["title"], "evil x");
        assert_eq!(n["season"], 2, "a number, from a string of one too");
        assert_eq!(n["episode"], 5);
        assert!(n.get("outro_at").is_none());
        assert_eq!(n["by"], "kodik");
        assert!(n.get("url").is_none());
        assert_eq!(n["next"], json!({"episode": 6, "title": "a b"}));
        assert_eq!(n["prev"], Value::Null);
        let long = parse(&json!({"title": "я".repeat(500)}).to_string()).unwrap();
        assert_eq!(long["title"].as_str().unwrap().chars().count(), 300);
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
