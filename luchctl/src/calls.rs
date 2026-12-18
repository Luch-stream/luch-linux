//! `luchctl call`: a phone's calls on this computer (luchd's `dev.luch.Calls1`, docs/calls.md).

use serde_json::Value;

#[zbus::proxy(
    interface = "dev.luch.Calls1",
    default_service = "dev.luch.Luch1",
    default_path = "/dev/luch/Calls1"
)]
trait Calls1 {
    fn calls(&self) -> zbus::Result<String>;
    fn phones(&self) -> zbus::Result<String>;
    fn refresh(&self) -> zbus::Result<()>;
    fn setup(&self, phone: &str, mode: &str) -> zbus::Result<String>;
    fn pair_bluetooth(&self, phone: &str) -> zbus::Result<String>;
    fn test_voice(&self, phone: &str) -> zbus::Result<String>;
    fn answer(&self, phone: &str, call: &str) -> zbus::Result<()>;
    fn decline(&self, phone: &str, call: &str) -> zbus::Result<()>;
    fn hangup(&self, phone: &str, call: &str) -> zbus::Result<()>;
    fn dial(&self, phone: &str, number: &str) -> zbus::Result<()>;
    fn send_tones(&self, phone: &str, call: &str, tones: &str) -> zbus::Result<()>;
    fn mute(&self, phone: &str, on: bool) -> zbus::Result<()>;
    fn find_contacts(&self, phone: &str, query: &str, limit: u32) -> zbus::Result<String>;
    fn recent_calls(&self, phone: &str) -> zbus::Result<String>;
    fn voice(&self, phone: &str, call: &str, on: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn voice_over_luch(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_voice_over_luch(&self, on: bool) -> zbus::Result<()>;
}

pub const USAGE: &str = "usage: luchctl call [list] | call phones | call setup [voice|notify|off] | call pair \
                         | call test | call answer [call] | call decline [call] \
                         | call hangup [call] | call dial <number> | call tones <digits> [call] | call mute on|off \
                         | call find [words|digits] | call recent \
                         | call voice [on|off|start [call]|stop]      (each takes --phone <id|name>)";

/// What `luchctl call ...` asks for.
#[derive(Debug, PartialEq)]
pub enum Cmd {
    List,
    Phones,
    /// The setting for this computer on the phone; None: asked for in the terminal, question by question.
    Setup(Option<String>),
    /// Bluetooth, paired over Luch.
    Pair,
    /// The voice check.
    Test,
    Answer(String),
    Decline(String),
    Hangup(String),
    Dial(String),
    Tones(String, String),
    Mute(bool),
    /// The experimental voice over Luch: what it is set to, or as it is.
    VoiceSetting(Option<bool>),
    VoiceStart(String),
    VoiceStop,
    /// The copy of the phone's contacts: what the words find (none: the favourites).
    Find(String),
    Recent,
}

/// The words after `call`: the command and the phone named with `--phone` (empty: luchd finds the one meant).
pub fn parse(args: &[&str]) -> Result<(Cmd, String), String> {
    let mut phone = String::new();
    let mut words = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match *a {
            "--phone" => phone = it.next().ok_or(USAGE)?.to_string(),
            w => words.push(w),
        }
    }
    let one = |rest: &[&str]| match rest {
        [] => Ok(String::new()),
        [c] => Ok(c.to_string()),
        _ => Err(USAGE.to_string()),
    };
    let cmd = match words.as_slice() {
        [] | ["list"] => Cmd::List,
        ["phones"] => Cmd::Phones,
        ["setup"] => Cmd::Setup(None),
        ["setup", mode @ ("voice" | "notify" | "off")] => Cmd::Setup(Some(mode.to_string())),
        ["pair"] => Cmd::Pair,
        ["test"] => Cmd::Test,
        ["answer", rest @ ..] => Cmd::Answer(one(rest)?),
        ["decline", rest @ ..] => Cmd::Decline(one(rest)?),
        ["hangup", rest @ ..] => Cmd::Hangup(one(rest)?),
        // A number may be typed with its spaces: `luchctl call dial +1 555 0123`.
        ["dial", number @ ..] if !number.is_empty() => Cmd::Dial(number.join(" ")),
        ["tones", tones, rest @ ..] => Cmd::Tones(tones.to_string(), one(rest)?),
        ["mute", "on"] => Cmd::Mute(true),
        ["mute", "off"] => Cmd::Mute(false),
        ["voice"] => Cmd::VoiceSetting(None),
        ["voice", "on"] => Cmd::VoiceSetting(Some(true)),
        ["voice", "off"] => Cmd::VoiceSetting(Some(false)),
        ["voice", "start", rest @ ..] => Cmd::VoiceStart(one(rest)?),
        ["voice", "stop"] => Cmd::VoiceStop,
        ["find", q @ ..] => Cmd::Find(q.join(" ")),
        ["recent"] => Cmd::Recent,
        _ => return Err(USAGE.into()),
    };
    Ok((cmd, phone))
}

/// `FindContacts`' JSON as lines: name, number, its kind, a star for a favourite.
pub fn contact_lines(json: &str) -> Vec<String> {
    let rows: Vec<Value> = serde_json::from_str(json).unwrap_or_default();
    if rows.is_empty() {
        return vec!["nobody found".into()];
    }
    rows.iter()
        .map(|r| {
            let s = |k: &str| r[k].as_str().unwrap_or("");
            let mut l = format!(
                "{}{}  {}",
                if r["star"] == true { "★ " } else { "" },
                s("name"),
                s("number")
            );
            if !s("kind").is_empty() {
                l += &format!(" ({})", s("kind"));
            }
            l
        })
        .collect()
}

/// `RecentCalls`' JSON as lines, newest first.
pub fn recent_lines(json: &str) -> Vec<String> {
    let rows: Vec<Value> = serde_json::from_str(json).unwrap_or_default();
    if rows.is_empty() {
        return vec!["no recent calls (the phone may not share its call log)".into()];
    }
    rows.iter()
        .map(|r| {
            let s = |k: &str| r[k].as_str().unwrap_or("");
            let who = match (s("name"), s("number")) {
                ("", "") => "Unknown caller".to_string(),
                ("", n) => n.to_string(),
                (name, n) => format!("{name} {n}"),
            };
            let at = r["at"].as_i64().unwrap_or(0);
            let ago = (std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64)
                - at)
                .max(0);
            let when = match ago {
                a if a < 3600 => format!("{} min ago", a / 60),
                a if a < 86400 => format!("{} h ago", a / 3600),
                a => format!("{} d ago", a / 86400),
            };
            let what = match (s("dir"), s("end")) {
                ("in", "missed") => "missed",
                ("in", "declined") => "declined",
                ("in", _) => "incoming",
                ("out", "missed") => "outgoing, not answered",
                _ => "outgoing",
            };
            format!("{who}: {what}, {when}")
        })
        .collect()
}

/// `Calls`' JSON as lines for a terminal, one a call.
pub fn call_lines(json: &str) -> Vec<String> {
    let rows: Vec<Value> = serde_json::from_str(json).unwrap_or_default();
    if rows.is_empty() {
        return vec!["no calls".into()];
    }
    rows.iter()
        .map(|r| {
            let s = |k: &str| r[k].as_str().unwrap_or("");
            let who = match (s("name"), s("number")) {
                ("", "") => "Unknown caller".to_string(),
                ("", n) => n.to_string(),
                (name, "") => name.to_string(),
                (name, n) => format!("{name} {n}"),
            };
            let state = match (s("state"), s("end"), s("dir")) {
                ("ended", "", _) => "ended".to_string(),
                ("ended", end, _) => end.to_string(),
                (state, _, "in") => format!("{state}, incoming"),
                (state, _, "out") => format!("{state}, outgoing"),
                (state, _, _) => state.to_string(),
            };
            let mut line = format!("[{}] {who}: {state}", s("id"));
            if !s("line").is_empty() {
                line += &format!(", {}", s("line"));
            }
            line += &format!(", on {}", s("phone_name"));
            if r["muted"] == true {
                line += ", muted";
            }
            if s("state") != "ended" {
                line += &match s("voice") {
                    "hfp" => "; voice here, over Bluetooth".to_string(),
                    "luch" => "; voice here, over Luch (experimental)".to_string(),
                    _ => format!("; {}", s("voice_detail")),
                };
            }
            line
        })
        .collect()
}

/// `Phones`' JSON as lines.
pub fn phone_lines(json: &str) -> Vec<String> {
    let rows: Vec<Value> = serde_json::from_str(json).unwrap_or_default();
    if rows.is_empty() {
        return vec![
            "no phone that tells of its calls is in reach (the phone runs Luch and is paired with this computer)"
                .into(),
        ];
    }
    rows.iter()
        .map(|r| {
            let s = |k: &str| r[k].as_str().unwrap_or("");
            let can: Vec<&str> = r["can"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let check = match r["hfp_check"]["ok"].as_bool() {
                Some(true) => "; voice check passed".to_string(),
                Some(false) => format!(
                    "; voice check failed: {}",
                    r["hfp_check"]["reason"].as_str().unwrap_or("")
                ),
                None => String::new(),
            };
            format!(
                "{} ({}): {}{}; can {}; {}{check}",
                s("name"),
                s("id"),
                // A luchd older than the settings says none: its phones were all in voice.
                match s("mode") {
                    "off" => "calls off for this computer",
                    "notify" => "calls shown here",
                    _ => "calls taken here",
                },
                match (s("mode"), r["connected"] == true, r["pairing"] == true) {
                    ("off", _, _) => "",
                    (_, _, true) => ", pairing Bluetooth",
                    (_, true, _) => ", connected",
                    _ => ", not connected now",
                },
                if can.is_empty() {
                    "nothing".to_string()
                } else {
                    can.join(", ")
                },
                s("hfp_detail"),
            )
        })
        .collect()
}

/// The three questions of the setup, as the phone asks them too (PROTOCOL.md 4r): the setting they come to.
pub fn walk(mut yes: impl FnMut(&str) -> bool) -> &'static str {
    if yes("Take calls on this computer?") {
        "voice"
    } else if yes("Show a notification about calls here?") {
        "notify"
    } else {
        "off"
    }
}

/// What a setup came to, in a line.
pub fn setup_line(mode: &str) -> &'static str {
    match mode {
        "voice" => "this computer takes the phone's calls",
        "notify" => "this computer shows the phone's calls; they are answered on the phone",
        _ => "calls are off for this computer",
    }
}

/// A voice check's report (`TestVoice`, or `check` of `PairBluetooth`) as lines.
pub fn check_lines(report: &Value) -> Vec<String> {
    let mut lines: Vec<String> = report["steps"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|s| {
            let t = |k: &str| s[k].as_str().unwrap_or("");
            let mark = match t("status") {
                "pass" => "ok",
                "fail" => "FAILED",
                _ => "not checked",
            };
            format!("  {:<10} {mark}: {}", t("step"), t("detail"))
        })
        .collect();
    lines.push(if report["ok"] == true {
        "voice works: a call answered here is heard here".to_string()
    } else {
        format!(
            "voice does not work yet: {}",
            report["reason"].as_str().unwrap_or("")
        )
    });
    lines
}

/// `PairBluetooth`'s report as lines.
pub fn pair_lines(json: &str) -> Vec<String> {
    let r: Value = serde_json::from_str(json).unwrap_or_default();
    if r["paired"] != true {
        return vec![format!(
            "not paired ({}): {}",
            r["reason"].as_str().unwrap_or("failed"),
            r["detail"].as_str().unwrap_or("")
        )];
    }
    let mut lines = vec![if r["was_bonded"] == true {
        "the phone was paired over Bluetooth already; hands-free is connected".to_string()
    } else {
        "paired over Bluetooth; hands-free is connected".to_string()
    }];
    lines.extend(check_lines(&r["check"]));
    lines
}

/// Asks a yes-or-no question in the terminal.
fn ask(question: &str) -> bool {
    use std::io::{BufRead, Write};
    luch_proto::out(format_args!("{question} [y/n] "));
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// Runs `luchctl call <args>` against luchd on `conn`.
pub async fn run(conn: &zbus::Connection, args: &[&str]) -> Result<(), String> {
    let (cmd, phone) = parse(args)?;
    let p = Calls1Proxy::new(conn).await.map_err(|e| e.to_string())?;
    // luchd's own refusals as they are; an older luchd has no calls.
    let e = |e: zbus::Error| match &e {
        zbus::Error::MethodError(name, Some(detail), _)
            if !name.as_str().contains("ServiceUnknown")
                && !name.as_str().contains("NameHasNoOwner")
                && !name.as_str().contains("UnknownObject")
                && !name.as_str().contains("UnknownMethod") =>
        {
            detail.clone()
        }
        zbus::Error::MethodError(name, _, _) if name.as_str().contains("Unknown") => {
            "this luchd has no calls yet: update it".to_string()
        }
        _ => format!("{e} (is luchd running? `systemctl --user start luchd`)"),
    };
    let phone = phone.as_str();
    match cmd {
        Cmd::List => {
            for l in call_lines(&p.calls().await.map_err(e)?) {
                luch_proto::out(format_args!("{l}\n"));
            }
        }
        Cmd::Phones => {
            let _ = p.refresh().await;
            for l in phone_lines(&p.phones().await.map_err(e)?) {
                luch_proto::out(format_args!("{l}\n"));
            }
        }
        Cmd::Setup(mode) => {
            let walked = mode.is_none();
            let want = mode.unwrap_or_else(|| walk(ask).to_string());
            if want != "off" {
                luch_proto::out(format_args!(
                    "asking the phone (its person may have to say yes there, within a minute)...\n"
                ));
            }
            let now = p.setup(phone, &want).await.map_err(e)?;
            luch_proto::out(format_args!("{}\n", setup_line(&now)));
            if now == "voice" {
                if walked {
                    // The voice: paired over Bluetooth by the two themselves, then checked.
                    luch_proto::out(format_args!(
                        "pairing over Bluetooth (the phone may show its own pairing question: say yes there)...\n"
                    ));
                    for l in pair_lines(&p.pair_bluetooth(phone).await.map_err(e)?) {
                        luch_proto::out(format_args!("{l}\n"));
                    }
                } else {
                    luch_proto::out(format_args!(
                        "for the voice here: luchctl call pair, then luchctl call test\n"
                    ));
                }
            }
        }
        Cmd::Pair => {
            luch_proto::out(format_args!(
                "pairing over Bluetooth, up to two minutes (the phone may show its own pairing question: say yes \
                 there)...\n"
            ));
            for l in pair_lines(&p.pair_bluetooth(phone).await.map_err(e)?) {
                luch_proto::out(format_args!("{l}\n"));
            }
        }
        Cmd::Test => {
            let r: Value =
                serde_json::from_str(&p.test_voice(phone).await.map_err(e)?).unwrap_or_default();
            for l in check_lines(&r) {
                luch_proto::out(format_args!("{l}\n"));
            }
        }
        Cmd::Answer(call) => p.answer(phone, &call).await.map_err(e)?,
        Cmd::Decline(call) => p.decline(phone, &call).await.map_err(e)?,
        Cmd::Hangup(call) => p.hangup(phone, &call).await.map_err(e)?,
        Cmd::Dial(number) => p.dial(phone, &number).await.map_err(e)?,
        Cmd::Tones(tones, call) => p.send_tones(phone, &call, &tones).await.map_err(e)?,
        Cmd::Mute(on) => p.mute(phone, on).await.map_err(e)?,
        Cmd::VoiceSetting(None) => {
            let on = p.voice_over_luch().await.map_err(e)?;
            luch_proto::out(format_args!(
                "voice over Luch (experimental): {}\n",
                if on { "on" } else { "off" }
            ));
        }
        Cmd::VoiceSetting(Some(on)) => p.set_voice_over_luch(on).await.map_err(e)?,
        Cmd::VoiceStart(call) => p.voice(phone, &call, true).await.map_err(e)?,
        Cmd::VoiceStop => p.voice(phone, "", false).await.map_err(e)?,
        Cmd::Find(q) => {
            for l in contact_lines(&p.find_contacts(phone, &q, 30).await.map_err(e)?) {
                luch_proto::out(format_args!("{l}\n"));
            }
        }
        Cmd::Recent => {
            for l in recent_lines(&p.recent_calls(phone).await.map_err(e)?) {
                luch_proto::out(format_args!("{l}\n"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_after_call_are_read() {
        let p = |a: &[&str]| parse(a).unwrap();
        assert_eq!(p(&[]), (Cmd::List, String::new()));
        assert_eq!(p(&["list"]).0, Cmd::List);
        assert_eq!(p(&["phones"]).0, Cmd::Phones);
        assert_eq!(p(&["setup"]).0, Cmd::Setup(None));
        assert_eq!(p(&["setup", "notify"]).0, Cmd::Setup(Some("notify".into())));
        assert_eq!(
            p(&["setup", "voice", "--phone", "Pixel 8"]),
            (Cmd::Setup(Some("voice".into())), "Pixel 8".into())
        );
        assert_eq!(p(&["pair"]).0, Cmd::Pair);
        assert_eq!(p(&["test"]).0, Cmd::Test);
        assert_eq!(p(&["answer"]).0, Cmd::Answer(String::new()));
        assert_eq!(p(&["answer", "7"]).0, Cmd::Answer("7".into()));
        assert_eq!(
            p(&["decline", "--phone", "Pixel 8"]),
            (Cmd::Decline(String::new()), "Pixel 8".into())
        );
        assert_eq!(p(&["hangup", "7"]).0, Cmd::Hangup("7".into()));
        assert_eq!(
            p(&["--phone", "id-1", "dial", "+1", "555", "0123"]),
            (Cmd::Dial("+1 555 0123".into()), "id-1".into())
        );
        assert_eq!(
            p(&["tones", "12#"]).0,
            Cmd::Tones("12#".into(), String::new())
        );
        assert_eq!(
            p(&["tones", "12#", "7"]).0,
            Cmd::Tones("12#".into(), "7".into())
        );
        assert_eq!(p(&["mute", "on"]).0, Cmd::Mute(true));
        assert_eq!(p(&["mute", "off"]).0, Cmd::Mute(false));
        assert_eq!(p(&["voice"]).0, Cmd::VoiceSetting(None));
        assert_eq!(p(&["voice", "on"]).0, Cmd::VoiceSetting(Some(true)));
        assert_eq!(p(&["voice", "start", "7"]).0, Cmd::VoiceStart("7".into()));
        assert_eq!(p(&["voice", "stop"]).0, Cmd::VoiceStop);
        for wrong in [
            &["dial"][..],
            &["mute"],
            &["mute", "maybe"],
            &["answer", "1", "2"],
            &["record"],
            &["setup", "loud"],
            &["pair", "now"],
            &["answer", "--phone"],
        ] {
            assert_eq!(parse(wrong), Err(USAGE.to_string()), "{wrong:?}");
        }
    }

    #[test]
    fn calls_and_phones_are_lines() {
        let calls = r#"[
          {"phone":"p","phone_name":"Pixel 8","id":"1","state":"ringing","dir":"in","number":"+15550100",
           "name":"Alice Example","line":"SIM 1","muted":false,"voice":"phone","voice_detail":"control only: why"},
          {"phone":"p","phone_name":"Pixel 8","id":"2","state":"active","dir":"out","number":"+15550123",
           "muted":true,"voice":"hfp","voice_detail":"over Bluetooth hands-free (pipewire)"},
          {"phone":"p","phone_name":"Pixel 8","id":"3","state":"ended","end":"missed","dir":"in","muted":false,
           "voice":"phone","voice_detail":"x"}]"#;
        assert_eq!(
            call_lines(calls),
            [
                "[1] Alice Example +15550100: ringing, incoming, SIM 1, on Pixel 8; control only: why",
                "[2] +15550123: active, outgoing, on Pixel 8, muted; voice here, over Bluetooth",
                "[3] Unknown caller: missed, on Pixel 8",
            ]
        );
        assert_eq!(call_lines("[]"), ["no calls"]);
        let phones = r#"[{"id":"p","name":"Pixel 8","connected":true,"can":["answer","dial"],
                         "hfp":false,"hfp_detail":"control only: why"}]"#;
        assert_eq!(
            phone_lines(phones),
            ["Pixel 8 (p): calls taken here, connected; can answer, dial; control only: why"]
        );
        let phones = r#"[
          {"id":"p","name":"Pixel 8","connected":false,"mode":"off","can":[],"hfp_detail":"calls are off"},
          {"id":"q","name":"Pixel 9","connected":true,"mode":"notify","can":["decline"],"hfp_detail":"shown only"},
          {"id":"r","name":"Pixel 7","connected":true,"mode":"voice","pairing":true,"can":["answer"],
           "hfp_detail":"x","hfp_check":{"ok":false,"reason":"why not"}},
          {"id":"s","name":"Pixel 6","connected":true,"mode":"voice","can":["answer"],"hfp_detail":"y",
           "hfp_check":{"ok":true,"reason":""}}]"#;
        assert_eq!(
            phone_lines(phones),
            [
                "Pixel 8 (p): calls off for this computer; can nothing; calls are off",
                "Pixel 9 (q): calls shown here, connected; can decline; shown only",
                "Pixel 7 (r): calls taken here, pairing Bluetooth; can answer; x; voice check failed: why not",
                "Pixel 6 (s): calls taken here, connected; can answer; y; voice check passed",
            ]
        );
        assert!(phone_lines("[]")[0].starts_with("no phone that tells of its calls"));
    }

    #[test]
    fn the_setup_asks_three_questions_at_most() {
        let run = |answers: &[bool]| {
            let mut asked = Vec::new();
            let mut it = answers.iter();
            let mode = walk(|q| {
                asked.push(q.to_string());
                *it.next().unwrap()
            });
            (mode, asked)
        };
        assert_eq!(
            run(&[true]),
            ("voice", vec!["Take calls on this computer?".to_string()])
        );
        let (mode, asked) = run(&[false, true]);
        assert_eq!(mode, "notify");
        assert_eq!(
            asked,
            [
                "Take calls on this computer?",
                "Show a notification about calls here?"
            ]
        );
        assert_eq!(run(&[false, false]).0, "off");
        assert_eq!(setup_line("off"), "calls are off for this computer");
    }

    #[test]
    fn a_pairing_and_a_voice_check_are_lines() {
        let ok = r#"{"ok":true,"paired":true,"was_bonded":false,"reason":"","detail":"","check":{"ok":true,
          "reason":"","steps":[{"step":"bluetooth","status":"pass","detail":"paired, trusted and connected"},
          {"step":"audio","status":"skipped","detail":"not checked: why"}]}}"#;
        assert_eq!(
            pair_lines(ok),
            [
                "paired over Bluetooth; hands-free is connected",
                "  bluetooth  ok: paired, trusted and connected",
                "  audio      not checked: not checked: why",
                "voice works: a call answered here is heard here",
            ]
        );
        let failed = r#"{"ok":false,"paired":false,"reason":"mismatch","detail":"the passkeys differ","check":null}"#;
        assert_eq!(
            pair_lines(failed),
            ["not paired (mismatch): the passkeys differ"]
        );
        let check: Value = serde_json::from_str(
            r#"{"ok":false,"reason":"no gateway","steps":[{"step":"telephony","status":"fail","detail":"no gateway"}]}"#,
        )
        .unwrap();
        assert_eq!(
            check_lines(&check),
            [
                "  telephony  FAILED: no gateway",
                "voice does not work yet: no gateway"
            ]
        );
    }
}
