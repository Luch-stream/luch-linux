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
    fn answer(&self, phone: &str, call: &str) -> zbus::Result<()>;
    fn decline(&self, phone: &str, call: &str) -> zbus::Result<()>;
    fn hangup(&self, phone: &str, call: &str) -> zbus::Result<()>;
    fn dial(&self, phone: &str, number: &str) -> zbus::Result<()>;
    fn send_tones(&self, phone: &str, call: &str, tones: &str) -> zbus::Result<()>;
    fn mute(&self, phone: &str, on: bool) -> zbus::Result<()>;
    fn voice(&self, phone: &str, call: &str, on: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn voice_over_luch(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_voice_over_luch(&self, on: bool) -> zbus::Result<()>;
}

pub const USAGE: &str = "usage: luchctl call [list] | call phones | call answer [call] | call decline [call] \
                         | call hangup [call] | call dial <number> | call tones <digits> [call] | call mute on|off \
                         | call voice [on|off|start [call]|stop]      (each takes --phone <id|name>)";

/// What `luchctl call ...` asks for.
#[derive(Debug, PartialEq)]
pub enum Cmd {
    List,
    Phones,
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
        _ => return Err(USAGE.into()),
    };
    Ok((cmd, phone))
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
            "no phone has calls on for this computer (in Luch on the phone: Settings, Calls on computers; the \
             phone must be paired with this computer)"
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
            format!(
                "{} ({}): {}; can {}; {}",
                s("name"),
                s("id"),
                if r["connected"] == true {
                    "connected"
                } else {
                    "not connected now"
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
            ["Pixel 8 (p): connected; can answer, dial; control only: why"]
        );
        assert!(phone_lines("[]")[0].starts_with("no phone has calls on"));
    }
}
