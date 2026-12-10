//! What the TV shows (PROTOCOL.md 4o), as every sender says it next to the TV's name after its levels
//! (`▶ showing Big Buck Bunny from Linux Laptop`), and the controls its menu offers for it. Read from a Luch
//! receiver's welcome and the `show_state` it pushes to a paired sender; luch-parity's `spec/show.json` holds every
//! sender to the same line and buttons.

use std::time::Duration;

use serde_json::Value;

use crate::levels::STALE;
use crate::msg;
use crate::text::line;

/// A title or a name longer than this many code points is cut, with `…`.
const WHAT_MAX: usize = 60;

/// What is known of one TV's show.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Show {
    /// The last show the TV told; None before any, and from an older receiver.
    pub now: Option<msg::Show>,
}

/// A control of the TV's menu: the `media_cmd` it sends (`do`, and `by` for skip) and its label.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Button {
    #[serde(rename = "do")]
    pub do_: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by: Option<i32>,
    pub label: &'static str,
}

impl Button {
    /// The `media_cmd` it sends.
    pub fn cmd(&self) -> msg::MediaCmd {
        msg::MediaCmd {
            do_: self.do_.into(),
            by: self.by.map(f64::from),
            ..msg::MediaCmd::default()
        }
    }
}

impl Show {
    /// A welcome: its `show` replaces what was known; a welcome without one (an older receiver) clears it.
    pub fn apply_welcome(&mut self, w: &Value) {
        self.now = w.get("show").filter(|s| s.is_object()).map(msg::Show::read);
    }

    /// A line the receiver pushed: a `show_state` whose `show` is an object replaces what was known; anything else
    /// changes nothing.
    pub fn apply(&mut self, m: &Value) {
        if m["t"] == "show_state" && m["show"].is_object() {
            self.now = Some(msg::Show::read(&m["show"]));
        }
    }

    /// A query of this TV failed, `heard_ago` after it was last heard: the show stays while younger than 2 minutes,
    /// as the levels do.
    pub fn query_failed(&mut self, heard_ago: Duration) {
        if heard_ago >= STALE {
            self.now = None;
        }
    }

    /// The show when it is one to tell: `none`, a kind nobody knows yet and no show at all say nothing.
    fn shown(&self) -> Option<&msg::Show> {
        self.now.as_ref().filter(|s| {
            matches!(
                s.kind.as_str(),
                "busy" | "mirror" | "audio" | "media" | "photo" | "doc" | "app"
            )
        })
    }

    /// The line next to the TV's name; empty when nothing is shown. `own_id`: this sender's hello id.
    pub fn text(&self, own_id: &str) -> String {
        let Some(s) = self.shown() else {
            return String::new();
        };
        if s.kind == "busy" {
            return "▶ busy".into();
        }
        let mut what = short(s.title.as_deref().unwrap_or(""));
        if what.is_empty() {
            what = match s.kind.as_str() {
                "mirror" => "screen",
                "audio" => "sound",
                "media" => "video",
                "photo" => "photos",
                "app" => "an app",
                _ => "document",
            }
            .into();
        }
        if let (true, Some(at), Some(of)) = (matches!(s.kind.as_str(), "photo" | "doc"), s.at, s.of)
        {
            what += &format!(" {}/{of}", u64::from(at) + 1);
        }
        let who = match &s.from {
            Some(f) if !f.id.is_empty() && f.id == own_id => "this device".into(),
            Some(f) => Some(short(f.name.as_deref().unwrap_or("")))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "another device".into()),
            None => "another device".into(),
        };
        if s.state.as_deref() == Some("paused") {
            format!("⏸ paused {what} from {who}")
        } else {
            format!("▶ showing {what} from {who}")
        }
    }

    /// The TV's menu's controls for the show, in order, only those its `can` has: Previous, Play (paused) or Pause
    /// (sent as `toggle` when `can` has only that), Back and Forward 10 s, Next, Stop the show.
    pub fn buttons(&self) -> Vec<Button> {
        let Some(s) = self.shown() else {
            return Vec::new();
        };
        let can = s.can.as_deref().unwrap_or_default();
        let has = |d: &str| can.iter().any(|c| c == d);
        let mut out = Vec::new();
        let mut add = |do_, by, label| out.push(Button { do_, by, label });
        if has("prev") {
            add("prev", None, "Previous");
        }
        let (word, label) = match s.state.as_deref() {
            Some("paused") => ("play", "Play"),
            _ => ("pause", "Pause"),
        };
        if has(word) {
            add(word, None, label);
        } else if has("toggle") {
            add("toggle", None, label);
        }
        if has("skip") {
            add("skip", Some(-10), "Back 10 s");
            add("skip", Some(10), "Forward 10 s");
        }
        if has("next") {
            add("next", None, "Next");
        }
        if has("stop") {
            add("stop", None, "Stop the show");
        }
        out
    }

    /// As `Devices` and `LevelsChanged` carry it: `{"text", "buttons": [{"do", "by"?, "label"}]}`, `{}` when nothing
    /// is shown.
    pub fn to_json(&self, own_id: &str) -> Value {
        let text = self.text(own_id);
        if text.is_empty() {
            return serde_json::json!({});
        }
        serde_json::json!({"text": text, "buttons": self.buttons()})
    }
}

/// A title or a name as shown: the text rule, then at most 60 code points, trimmed, with `…` when cut (the name of
/// who stopped a show, too).
pub fn short(s: &str) -> String {
    let clean = line(s);
    if clean.chars().count() <= WHAT_MAX {
        return clean;
    }
    let mut short: String = clean.chars().take(WHAT_MAX).collect();
    short.truncate(short.trim_end().len());
    short + "…"
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const OWN: &str = "11111111-2222-4333-8444-555555555555";

    fn welcome(show: Value) -> Show {
        let mut s = Show::default();
        s.apply_welcome(
            &json!({"t": "welcome", "volume": {"level": 35, "muted": false}, "show": show}),
        );
        s
    }

    fn laptop(more: Value) -> Value {
        let mut v = json!({"kind": "media", "from": {"id": "5f0c3a52-8d7e-4c1b-9a51-2b7d0e9f4c10",
            "name": "Linux Laptop"}});
        for (k, x) in more.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    }

    fn said(b: &[Button]) -> Value {
        serde_json::to_value(b).unwrap()
    }

    // The rows below are luch-parity's spec/show.json, a few of them.

    #[test]
    fn media_playing_and_paused() {
        let can = json!(["play", "pause", "toggle", "seek", "skip", "stop"]);
        let s = welcome(laptop(
            json!({"title": "Big Buck Bunny", "state": "playing", "can": can}),
        ));
        assert_eq!(s.text(OWN), "▶ showing Big Buck Bunny from Linux Laptop");
        assert_eq!(
            said(&s.buttons()),
            json!([{"do": "pause", "label": "Pause"}, {"do": "skip", "by": -10, "label": "Back 10 s"},
                   {"do": "skip", "by": 10, "label": "Forward 10 s"}, {"do": "stop", "label": "Stop the show"}])
        );
        let s = welcome(laptop(
            json!({"title": "Big Buck Bunny", "state": "paused", "can": can}),
        ));
        assert_eq!(s.text(OWN), "⏸ paused Big Buck Bunny from Linux Laptop");
        assert_eq!(
            said(&s.buttons()[..1]),
            json!([{"do": "play", "label": "Play"}])
        );
    }

    #[test]
    fn episodes_go_previous_first_and_next_before_stop() {
        let s = welcome(laptop(json!({"title": "Episode 5", "state": "playing",
            "can": ["play", "pause", "toggle", "seek", "skip", "stop", "next", "prev"]})));
        let order: Vec<&str> = s.buttons().iter().map(|b| b.label).collect();
        assert_eq!(
            order,
            [
                "Previous",
                "Pause",
                "Back 10 s",
                "Forward 10 s",
                "Next",
                "Stop the show"
            ]
        );
    }

    #[test]
    fn nothing_busy_and_unknown() {
        let mut older = Show::default();
        older.apply_welcome(&json!({"t": "welcome"}));
        assert_eq!(older.text(OWN), "");
        assert_eq!(welcome(json!({"kind": "none"})).text(OWN), "");
        assert_eq!(welcome(json!({"kind": "busy"})).text(OWN), "▶ busy");
        let game = welcome(laptop(
            json!({"kind": "game", "title": "X", "can": ["stop"]}),
        ));
        assert_eq!((game.text(OWN), game.buttons()), (String::new(), vec![]));
    }

    #[test]
    fn who_and_what_by_kind() {
        let mine = welcome(
            json!({"kind": "media", "from": {"id": OWN, "name": "Whatever"},
            "title": "Big Buck Bunny", "can": ["stop"]}),
        );
        assert_eq!(mine.text(OWN), "▶ showing Big Buck Bunny from this device");
        assert_eq!(
            welcome(json!({"kind": "media", "title": "Film"})).text(OWN),
            "▶ showing Film from another device"
        );
        assert_eq!(
            welcome(laptop(json!({"kind": "mirror"}))).text(OWN),
            "▶ showing screen from Linux Laptop"
        );
        assert_eq!(
            welcome(laptop(json!({"title": "   "}))).text(OWN),
            "▶ showing video from Linux Laptop"
        );
        assert_eq!(
            welcome(laptop(json!({"kind": "photo", "at": 11, "of": 12}))).text(OWN),
            "▶ showing photos 12/12 from Linux Laptop"
        );
        assert_eq!(
            welcome(laptop(
                json!({"kind": "doc", "title": "slides.pdf", "at": 0})
            ))
            .text(OWN),
            "▶ showing slides.pdf from Linux Laptop"
        );
        // An app a sender opened on the TV (open_app, 4f): its name, or "an app"; only stopping it.
        let app = welcome(
            json!({"kind": "app", "from": {"id": "p", "name": "Pixel 8"},
            "title": "YouTube", "can": ["stop"]}),
        );
        assert_eq!(app.text(OWN), "▶ showing YouTube from Pixel 8");
        assert_eq!(
            said(&app.buttons()),
            json!([{"do": "stop", "label": "Stop the show"}])
        );
        assert_eq!(
            welcome(json!({"kind": "app", "from": {"id": OWN}, "can": ["stop"]})).text(OWN),
            "▶ showing an app from this device"
        );
    }

    #[test]
    fn titles_are_cleaned_and_cut_at_60() {
        let s = welcome(
            json!({"kind": "media", "from": {"id": "x", "name": " Linux\u{202e}\tLaptop "},
            "title": "  Big\n\nBuck\u{200b} Bunny  "}),
        );
        assert_eq!(s.text(OWN), "▶ showing Big Buck Bunny from Linux Laptop");
        let long = format!("{} BCDEF", "A".repeat(59));
        assert_eq!(
            welcome(laptop(json!({ "title": long }))).text(OWN),
            format!("▶ showing {}… from Linux Laptop", "A".repeat(59))
        );
        let sixty = "B".repeat(60);
        assert_eq!(
            welcome(laptop(json!({ "title": sixty }))).text(OWN),
            format!("▶ showing {sixty} from Linux Laptop")
        );
    }

    #[test]
    fn toggle_stands_in_and_wrong_can_offers_nothing() {
        let t = welcome(laptop(
            json!({"kind": "mirror", "state": "paused", "can": ["toggle"]}),
        ));
        assert_eq!(
            said(&t.buttons()),
            json!([{"do": "toggle", "label": "Play"}])
        );
        assert_eq!(welcome(laptop(json!({"can": "stop"}))).buttons(), vec![]);
        let odd = welcome(laptop(json!({"can": ["volume", "stop", 3]})));
        assert_eq!(
            said(&odd.buttons()),
            json!([{"do": "stop", "label": "Stop the show"}])
        );
    }

    #[test]
    fn pushes_and_failed_queries() {
        let mut s = welcome(laptop(
            json!({"title": "Film", "state": "playing", "can": ["stop"]}),
        ));
        s.apply(&json!({"t": "show_state"}));
        assert_eq!(s.text(OWN), "▶ showing Film from Linux Laptop");
        s.apply(&json!({"t": "volume", "show": {"kind": "none"}}));
        assert_eq!(
            s.text(OWN),
            "▶ showing Film from Linux Laptop",
            "not a show_state"
        );
        s.query_failed(Duration::from_secs(60));
        assert_eq!(s.text(OWN), "▶ showing Film from Linux Laptop");
        s.apply(
            &json!({"t": "show_state", "show": laptop(json!({"kind": "doc", "title": "slides.pdf",
            "at": 0, "of": 3, "can": ["next", "stop"]}))}),
        );
        assert_eq!(s.text(OWN), "▶ showing slides.pdf 1/3 from Linux Laptop");
        s.query_failed(Duration::from_secs(121));
        assert_eq!((s.text(OWN), s.buttons()), (String::new(), vec![]));
        s.apply(&json!({"t": "show_state", "show": {"kind": "media", "title": "Film"}}));
        s.apply_welcome(&json!({"t": "welcome"}));
        assert_eq!(s.text(OWN), "", "a later welcome without show clears it");
    }

    #[test]
    fn the_json_carries_the_line_and_the_buttons() {
        assert_eq!(Show::default().to_json(OWN), json!({}));
        let s = welcome(laptop(json!({"title": "Film", "can": ["stop"]})));
        assert_eq!(
            s.to_json(OWN),
            json!({"text": "▶ showing Film from Linux Laptop",
                   "buttons": [{"do": "stop", "label": "Stop the show"}]})
        );
    }

    #[test]
    fn a_button_sends_its_media_cmd() {
        let skip = Button {
            do_: "skip",
            by: Some(10),
            label: "Forward 10 s",
        };
        assert_eq!(
            crate::msg::Message::to_value(&skip.cmd()),
            json!({"t": "media_cmd", "do": "skip", "by": 10.0})
        );
    }
}
