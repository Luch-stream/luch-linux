//! Asking another device for its screen, to be shown here: who can be asked, and where the request stands.

use serde_json::Value;

use super::Model;
use crate::messages::Command;

/// A device of luchd's `ScreenSources`.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub id: String,
    pub name: String,
    pub paired: bool,
    /// What to do with one that is not paired yet, in luchd's words.
    pub hint: String,
}

/// The last request, in luchd's words (`ScreenRequestChanged`).
#[derive(Clone, Debug, PartialEq)]
pub struct Asked {
    pub id: String,
    pub text: String,
    /// It can still be withdrawn.
    pub waiting: bool,
}

fn parse(json: &str) -> Vec<Source> {
    let rows: Vec<Value> = serde_json::from_str(json).unwrap_or_default();
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    rows.iter()
        .map(|r| Source {
            id: text(&r["id"]),
            name: text(&r["name"]),
            paired: r["paired"] == true,
            hint: text(&r["hint"]),
        })
        .collect()
}

#[derive(Default)]
pub struct Asks {
    /// `None` until luchd has looked once.
    pub sources: Option<Vec<Source>>,
    pub looking: bool,
    pub asked: Option<Asked>,
}

impl Model {
    /// The page is open, or the person looks again.
    pub fn look_for_sources(&mut self) -> Vec<Command> {
        if std::mem::replace(&mut self.asks.looking, true) {
            return Vec::new();
        }
        vec![Command::LoadSources]
    }

    pub(super) fn sources_found(&mut self, answer: Result<String, String>) {
        self.asks.looking = false;
        match answer {
            Ok(json) => self.asks.sources = Some(parse(&json)),
            Err(why) => {
                self.asks.sources = Some(Vec::new());
                self.error = Some(why);
            }
        }
    }

    pub(super) fn ask_changed(&mut self, id: String, state: &str) {
        let v: Value = serde_json::from_str(state).unwrap_or_default();
        self.asks.asked = Some(Asked {
            id,
            text: v["text"].as_str().unwrap_or_default().into(),
            waiting: matches!(v["state"].as_str(), Some("connecting" | "asking" | "yes")),
        });
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::messages::Event;

    #[test]
    fn a_request_waits_until_its_last_state() {
        let mut m = Model::default();
        for (state, waiting) in [
            ("connecting", true),
            ("asking", true),
            ("yes", true),
            ("started", false),
            ("not_started", false),
            ("no", false),
            ("failed", false),
            ("no_receiver", false),
            ("cancelled", false),
        ] {
            let json = format!(r#"{{"state":"{state}","text":"words"}}"#);
            m.apply(Event::AskChanged("p".into(), json), Instant::now());
            let asked = m.asks.asked.clone().unwrap();
            assert_eq!((asked.waiting, asked.text.as_str()), (waiting, "words"));
        }
    }

    #[test]
    fn one_look_at_a_time() {
        let mut m = Model::default();
        assert_eq!(m.look_for_sources(), [Command::LoadSources]);
        assert!(m.look_for_sources().is_empty());
        let json = r#"[{"id":"p","name":"Phone","paired":true}]"#;
        m.apply(Event::ScreenSources(Ok(json.into())), Instant::now());
        assert!(m.asks.sources.as_ref().unwrap()[0].paired);
        assert_eq!(m.look_for_sources(), [Command::LoadSources]);
        m.apply(Event::ScreenSources(Err("no Avahi".into())), Instant::now());
        assert_eq!(m.error.as_deref(), Some("no Avahi"));
    }
}
