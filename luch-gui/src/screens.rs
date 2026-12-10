//! What a show of the screen or a window can show on an X11 desktop that luchd records itself (luchd's x11.rs,
//! LUCH-44; `Screens()` in docs/dbus.md): there is no screen-sharing dialog there, so the window asks which window,
//! or which of several monitors. Elsewhere both lists are empty and the desktop's dialog asks.

use serde_json::Value;

/// One choice: the source that shows it (`window:0x3a00007`) and its words.
pub type Choice = (String, String);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Screens {
    pub monitors: Vec<Choice>,
    pub windows: Vec<Choice>,
}

impl Screens {
    /// From `Screens()`'s JSON; empty unless luchd records the X server.
    pub fn parse(json: &str) -> Screens {
        let Ok(v) = serde_json::from_str::<Value>(json) else {
            return Screens::default();
        };
        if v["route"] != "x11" {
            return Screens::default();
        }
        let list = |key: &str, words: &dyn Fn(&Value) -> String| -> Vec<Choice> {
            v[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|e| Some((e["source"].as_str()?.to_string(), words(e))))
                .collect()
        };
        Screens {
            monitors: list("monitors", &|e| {
                format!(
                    "{} ({}×{})",
                    e["name"].as_str().unwrap_or(""),
                    e["width"].as_u64().unwrap_or(0),
                    e["height"].as_u64().unwrap_or(0)
                )
            }),
            windows: list("windows", &|e| {
                let (title, app) = (
                    e["title"].as_str().unwrap_or(""),
                    e["app"].as_str().unwrap_or(""),
                );
                match (title.is_empty(), app.is_empty()) {
                    (false, false) => format!("{title} — {app}"),
                    (false, true) => title.to_string(),
                    (true, false) => app.to_string(),
                    (true, true) => e["id"].as_str().unwrap_or("").to_string(),
                }
            }),
        }
    }

    /// Whether a show of `source` asks which one first: any window, or one of several monitors.
    pub fn asks(&self, source: &str) -> bool {
        match source {
            "window" => !self.windows.is_empty(),
            "monitor" => self.monitors.len() > 1,
            _ => false,
        }
    }

    /// What a show of `source` chooses from.
    pub fn of(&self, source: &str) -> &[Choice] {
        if source == "window" {
            &self.windows
        } else {
            &self.monitors
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const X11: &str = r#"{"route":"x11",
        "monitors":[{"name":"eDP-1","width":1920,"height":1200,"source":"monitor:eDP-1"},
                    {"name":"HDMI-1","width":1920,"height":1080,"source":"monitor:HDMI-1"}],
        "windows":[{"id":"0x3a00007","title":"Notes","app":"Xed","source":"window:0x3a00007"}]}"#;

    #[test]
    fn the_x11_lists_are_asked_from() {
        let s = Screens::parse(X11);
        assert_eq!(
            s.windows,
            vec![("window:0x3a00007".into(), "Notes — Xed".into())]
        );
        assert_eq!(
            s.monitors[1],
            ("monitor:HDMI-1".into(), "HDMI-1 (1920×1080)".into())
        );
        assert!(s.asks("window") && s.asks("monitor"));
        assert!(!s.asks("fast") && !s.asks("virtual"));
        assert_eq!(s.of("window").len(), 1);
    }

    #[test]
    fn the_portals_dialog_asks_elsewhere() {
        let s = Screens::parse(r#"{"route":"portal","monitors":[],"windows":[]}"#);
        assert_eq!(s, Screens::default());
        assert!(!s.asks("window"));
        assert_eq!(Screens::parse("not json"), Screens::default());
        let mut one = Screens::parse(X11);
        one.monitors.truncate(1);
        assert!(!one.asks("monitor"), "one monitor: nothing to choose");
    }
}
