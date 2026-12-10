//! Moving what plays to another TV in one step (PROTOCOL.md 4p): which TVs a sender's menu offers under "Move to"
//! for its own show and why one is greyed out (`targets`), what the new TV is asked to start from the old one's last
//! `media_state` (`plan`), the tracks it is then asked for (`tracks`), and the order of the move itself: the new TV
//! first, the old one stopped only once the new one plays (`Handover`). luch-parity's `spec/move.json` holds every
//! sender to the same answers.

use std::time::Duration;

use serde_json::{json, Value};

use crate::msg::MediaCmd;
use crate::show::short;
use crate::text::line;

/// How long the new TV has to start playing before the move is given up and the old one plays on.
pub const TIMEOUT: Duration = Duration::from_secs(30);

pub const NO_VIDEO: &str = "does not play videos";
pub const NO_SCREEN: &str = "cannot show this screen";
pub const NO_SOUND: &str = "cannot play this sound";

/// A TV as the menu knows it: its ways, best first (`luch`, `cast`, `dlna`, `airplay`, `miracast`), and for a Luch
/// receiver its welcome's `modes` (None or empty: not known, taken as able).
#[derive(Clone, Debug, Default)]
pub struct Tv {
    pub id: String,
    pub name: String,
    pub ways: Vec<String>,
    pub modes: Option<Vec<String>>,
}

/// One entry under "Move to": the TV, its label and, when greyed out, why.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Item {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
}

/// Why `way` cannot take a show of `kind`, or None when it can. `mirrors`: the ways this sender mirrors to.
fn refusal(
    kind: &str,
    way: &str,
    modes: Option<&[String]>,
    mirrors: &[&str],
) -> Option<&'static str> {
    let has = |m: &str| modes.is_none_or(|ms| ms.is_empty() || ms.iter().any(|x| x == m));
    match kind {
        "media"
            if matches!(way, "cast" | "dlna" | "airplay") || (way == "luch" && has("media")) =>
        {
            None
        }
        "media" => Some(NO_VIDEO),
        "mirror" if !mirrors.contains(&way) || (way == "luch" && !has("mirror")) => Some(NO_SCREEN),
        "mirror" => None,
        _ if way == "luch" && has("audio") => None,
        _ => Some(NO_SOUND),
    }
}

/// The TVs a show of `kind` on the TV `on` may move to, in the order given (the TV it is on left out); none for a
/// kind that does not move (photos, documents). A TV is offered when any of its ways takes the show; when none does,
/// it is greyed out with its best way's reason.
pub fn targets(kind: &str, on: &str, tvs: &[Tv], mirrors: &[&str]) -> Vec<Item> {
    if !matches!(kind, "media" | "mirror" | "audio") {
        return Vec::new();
    }
    tvs.iter()
        .filter(|tv| tv.id != on)
        .map(|tv| {
            let modes = tv.modes.as_deref();
            let why: Vec<_> = tv
                .ways
                .iter()
                .map(|w| refusal(kind, w, modes, mirrors))
                .collect();
            let reason = if why.iter().any(Option::is_none) {
                None
            } else {
                why.first().copied().flatten().or(Some(match kind {
                    "media" => NO_VIDEO,
                    "mirror" => NO_SCREEN,
                    _ => NO_SOUND,
                }))
            };
            let name = Some(short(&tv.name))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "TV".into());
            Item {
                id: tv.id.clone(),
                label: match reason {
                    Some(r) => format!("{name} — {r}"),
                    None => name,
                },
                enabled: reason.is_none(),
                reason,
            }
        })
        .collect()
}

/// A track asked for by what it is, not by its id (ids differ from TV to TV).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    pub lang: Option<String>,
    pub label: Option<String>,
}

impl Track {
    fn to_json(&self) -> Value {
        let mut v = json!({});
        if let Some(l) = &self.lang {
            v["lang"] = l.clone().into();
        }
        if let Some(l) = &self.label {
            v["label"] = l.clone().into();
        }
        v
    }
}

/// The subtitles asked for.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Sub {
    /// Not known: the new TV's own choice stays.
    #[default]
    Unknown,
    Off,
    Track(Track),
}

/// What the new TV is asked to start.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// Seconds from the start; None for a live stream.
    pub start: Option<f64>,
    pub rate: f64,
    pub paused: bool,
    pub audio: Option<Track>,
    pub sub: Sub,
}

impl Plan {
    /// As spec/move.json writes it.
    pub fn to_json(&self) -> Value {
        json!({
            "start": self.start,
            "rate": self.rate,
            "paused": self.paused,
            "audio": self.audio.as_ref().map(Track::to_json),
            "sub": match &self.sub {
                Sub::Unknown => Value::Null,
                Sub::Off => "off".into(),
                Sub::Track(t) => t.to_json(),
            },
        })
    }
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().filter(|x| x.is_finite())
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

/// The track of `kind` ("audio", "sub") whose id is selected in a `media_state`.
fn selected(state: &Value, kind: &str, id: &str) -> Option<Track> {
    state["tracks"][kind]
        .as_array()?
        .iter()
        .find(|t| t["id"].as_str() == Some(id))
        .map(|t| Track {
            lang: text(&t["lang"]),
            label: text(&t["label"]),
        })
}

/// What the new TV is asked to start, from the old one's last `media_state`, heard `elapsed` ago, for a TV reached
/// by `way`: the position moved on while it played, the speed where the way keeps it (Luch and Cast), paused as it
/// was, and the selected tracks by language and label.
pub fn plan(state: &Value, way: &str, elapsed: Duration) -> Plan {
    let rate = num(&state["rate"]).filter(|r| *r > 0.0).unwrap_or(1.0);
    let playing = state["state"] == "playing";
    let start = (state["live"] != true).then(|| {
        let mut at = num(&state["pos"]).unwrap_or(0.0);
        if playing {
            at += rate * elapsed.as_secs_f64();
        }
        if let Some(dur) = num(&state["dur"]).filter(|d| *d > 0.0) {
            at = at.min(dur);
        }
        (at.max(0.0) * 1000.0).round() / 1000.0
    });
    let sel = &state["sel"];
    let sub = match sel.get("sub") {
        Some(Value::Null) => Sub::Off,
        Some(Value::String(id)) => selected(state, "sub", id).map_or(Sub::Unknown, Sub::Track),
        _ => Sub::Unknown,
    };
    Plan {
        start,
        rate: if matches!(way, "luch" | "cast") {
            rate
        } else {
            1.0
        },
        paused: state["state"] == "paused",
        audio: sel["audio"]
            .as_str()
            .and_then(|id| selected(state, "audio", id)),
        sub,
    }
}

/// A language's own part (before `-` or `_`), lowercased: `en-US` and `EN` are the same language.
/// `und` and an empty tag are no language.
fn language(tag: &str) -> Option<String> {
    Some(tag.split(['-', '_']).next().unwrap_or("").to_lowercase())
        .filter(|l| !l.is_empty() && l != "und")
}

/// The id of the track among `list` that is `want`: the same language and label, else the first of the language;
/// by label alone when `want` has no language.
fn matching<'a>(want: &Track, list: &'a [Value]) -> Option<&'a str> {
    let label = |t: &Value| want.label.is_some() && t["label"].as_str() == want.label.as_deref();
    let found = match want.lang.as_deref().and_then(language) {
        Some(lang) => {
            let same: Vec<_> = list
                .iter()
                .filter(|t| t["lang"].as_str().and_then(language).as_ref() == Some(&lang))
                .collect();
            same.iter().find(|t| label(t)).or(same.first()).copied()
        }
        None => list.iter().find(|t| label(t)),
    };
    found.and_then(|t| t["id"].as_str())
}

/// The `media_cmd`s that give the new TV the tracks of `plan`, from a `media_state` of it that lists its tracks:
/// nothing for a track it does not have or has selected already.
pub fn tracks(plan: &Plan, state: &Value) -> Vec<MediaCmd> {
    let mut out = Vec::new();
    let list = |kind: &str| {
        state["tracks"][kind]
            .as_array()
            .cloned()
            .unwrap_or_default()
    };
    let sel = |kind: &str| state["sel"][kind].as_str().map(str::to_string);
    let cmd = |do_: &str, id: Option<String>| MediaCmd {
        do_: do_.into(),
        id: Some(id),
        ..MediaCmd::default()
    };
    if let Some(want) = &plan.audio {
        if let Some(id) = matching(want, &list("audio")) {
            if sel("audio").as_deref() != Some(id) {
                out.push(cmd("audio", Some(id.into())));
            }
        }
    }
    match &plan.sub {
        Sub::Off if sel("sub").is_some() => out.push(cmd("sub", None)),
        Sub::Track(want) => {
            if let Some(id) = matching(want, &list("sub")) {
                if sel("sub").as_deref() != Some(id) {
                    out.push(cmd("sub", Some(id.into())));
                }
            }
        }
        _ => {}
    }
    out
}

/// What the sender does at a step of the move.
#[derive(Clone, Debug, PartialEq)]
pub enum Did {
    StartNew,
    StopOld,
    StopNew,
    /// The words for the person.
    Say(String),
}

impl Did {
    /// As spec/move.json writes it: `start_new`, `stop_old`, `stop_new`, `say:<words>`.
    pub fn word(&self) -> String {
        match self {
            Did::StartNew => "start_new".into(),
            Did::StopOld => "stop_old".into(),
            Did::StopNew => "stop_new".into(),
            Did::Say(s) => format!("say:{s}"),
        }
    }
}

/// One move, from the TV named `from` to the one named `to`: the new TV is started first; once it plays (or holds
/// it paused) the old one is stopped; a refusal, an error, an end before it played or `TIMEOUT` without playing
/// stops the new one and leaves the old one as it was. After its words nothing more is done.
#[derive(Clone, Debug)]
pub struct Handover {
    to: String,
    from: String,
    old_gone: bool,
    over: bool,
}

impl Handover {
    pub fn new(from: &str, to: &str) -> Handover {
        Handover {
            to: short(to),
            from: short(from),
            old_gone: false,
            over: false,
        }
    }

    /// The move begins.
    pub fn start(&mut self) -> Vec<Did> {
        if self.over {
            return Vec::new();
        }
        vec![Did::StartNew]
    }

    /// The new TV's state: `playing` and `paused` are taken; `error` and `ended` before then are refusals.
    pub fn new_state(&mut self, state: &str, detail: Option<&str>) -> Vec<Did> {
        match state {
            _ if self.over => Vec::new(),
            "playing" | "paused" => {
                self.over = true;
                let mut did = Vec::new();
                if !self.old_gone {
                    did.push(Did::StopOld);
                }
                did.push(Did::Say(format!("Moved to {}", self.to)));
                did
            }
            "error" | "ended" => self.failed(detail),
            _ => Vec::new(),
        }
    }

    /// The new TV refused, or could not be reached.
    pub fn failed(&mut self, detail: Option<&str>) -> Vec<Did> {
        let why = detail
            .map(|d| line(d).trim_end_matches(['.', '!', '…', ' ']).to_string())
            .filter(|d| !d.is_empty());
        self.give_up(why.as_deref().unwrap_or("it did not start"))
    }

    /// `TIMEOUT` went by without the new TV playing.
    pub fn timeout(&mut self) -> Vec<Did> {
        self.give_up("it did not start within 30 s")
    }

    /// The old show ended or was stopped meanwhile: nothing to stop once the new one plays.
    pub fn old_gone(&mut self) -> Vec<Did> {
        self.old_gone = true;
        Vec::new()
    }

    /// Whether the move is over (taken or given up).
    pub fn over(&self) -> bool {
        self.over
    }

    fn give_up(&mut self, why: &str) -> Vec<Did> {
        if self.over {
            return Vec::new();
        }
        self.over = true;
        let words = if self.old_gone {
            format!("Could not move to {}: {why}.", self.to)
        } else {
            format!(
                "Could not move to {}: {why}. Still on {}.",
                self.to, self.from
            )
        };
        vec![Did::StopNew, Did::Say(words)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> Value {
        serde_json::from_str(include_str!("handover_cases.json")).unwrap()
    }

    fn strings(v: &Value) -> Vec<String> {
        v.as_array()
            .map(|a| a.iter().filter_map(text).collect())
            .unwrap_or_default()
    }

    /// Every row of luch-parity's spec/move.json (copied as handover_cases.json).
    #[test]
    fn targets_as_the_spec_says() {
        for r in spec()["targets"].as_array().unwrap() {
            let tvs: Vec<Tv> = r["tvs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| Tv {
                    id: text(&t["id"]).unwrap(),
                    name: text(&t["name"]).unwrap(),
                    ways: strings(&t["ways"]),
                    modes: t.get("modes").map(strings),
                })
                .collect();
            let mirrors = strings(&r["mirrors"]);
            let mirrors: Vec<&str> = mirrors.iter().map(String::as_str).collect();
            let got = targets(
                r["show"]["kind"].as_str().unwrap(),
                r["on"].as_str().unwrap(),
                &tvs,
                &mirrors,
            );
            assert_eq!(
                serde_json::to_value(&got).unwrap(),
                r["items"],
                "{}",
                r["name"]
            );
        }
    }

    #[test]
    fn plans_as_the_spec_says() {
        for r in spec()["plan"].as_array().unwrap() {
            let elapsed = Duration::from_secs_f64(r["elapsed_s"].as_f64().unwrap());
            let got = plan(&r["state"], r["way"].as_str().unwrap(), elapsed).to_json();
            assert_eq!(got, r["want"], "{}", r["name"]);
        }
    }

    fn wanted(v: &Value) -> Plan {
        let track = |t: &Value| {
            t.is_object().then(|| Track {
                lang: text(&t["lang"]),
                label: text(&t["label"]),
            })
        };
        Plan {
            audio: track(&v["audio"]),
            sub: match &v["sub"] {
                Value::String(s) if s == "off" => Sub::Off,
                t => track(t).map_or(Sub::Unknown, Sub::Track),
            },
            ..Plan::default()
        }
    }

    #[test]
    fn tracks_as_the_spec_says() {
        for r in spec()["tracks"].as_array().unwrap() {
            let got: Vec<Value> = tracks(&wanted(&r["want"]), &r["state"])
                .iter()
                .map(|c| json!({"do": c.do_, "id": c.id.clone().flatten()}))
                .collect();
            assert_eq!(Value::from(got), r["cmds"], "{}", r["name"]);
        }
    }

    #[test]
    fn steps_as_the_spec_says() {
        for r in spec()["steps"].as_array().unwrap() {
            let mut h = Handover::new(r["from"].as_str().unwrap(), r["to"].as_str().unwrap());
            let did: Vec<Vec<String>> = r["events"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| {
                    let detail = e["detail"].as_str();
                    match e["ev"].as_str().unwrap() {
                        "start" => h.start(),
                        "new" => h.new_state(e["state"].as_str().unwrap(), detail),
                        "failed" => h.failed(detail),
                        "timeout" => h.timeout(),
                        "old_gone" => h.old_gone(),
                        other => panic!("unknown event {other}"),
                    }
                    .iter()
                    .map(Did::word)
                    .collect()
                })
                .collect();
            assert_eq!(
                serde_json::to_value(did).unwrap(),
                r["did"],
                "{}",
                r["name"]
            );
        }
    }

    #[test]
    fn the_track_commands_are_media_cmds() {
        let p = Plan {
            sub: Sub::Off,
            ..Plan::default()
        };
        let cmds = tracks(&p, &json!({"sel": {"sub": "s1"}}));
        assert_eq!(
            crate::msg::Message::to_value(&cmds[0]),
            json!({"t": "media_cmd", "do": "sub", "id": null})
        );
    }
}
