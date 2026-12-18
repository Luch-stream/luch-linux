//! A phone's calls on a computer (PROTOCOL.md 4r; protocol/schema/calls.json, call_cmd.json, call_voice.json): the
//! phone's `calls`, the computer's `call_cmd`, and the experimental `call_voice`, as types.
//!
//! A number and a name are a person's: they go to the screen and over the paired connection, and nowhere else. The
//! `Debug` of every type here hides them (`redact`), so a line logged or a report made with `{:?}` cannot carry one;
//! what is shown to the person is read from the fields themselves.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::msg::{lenient, lenient_list, lenient_or_default, Message};

/// The `do`s of `call_cmd`.
pub const DOS: [&str; 6] = ["answer", "decline", "hangup", "dial", "tones", "mute"];

pub const RINGING: &str = "ringing";
pub const DIALING: &str = "dialing";
pub const ACTIVE: &str = "active";
pub const HELD: &str = "held";
pub const ENDED: &str = "ended";
/// The states of a call.
pub const STATES: [&str; 5] = [RINGING, DIALING, ACTIVE, HELD, ENDED];

/// `welcome.calls`: what the phone does with its calls for this computer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WelcomeCalls {
    #[serde(deserialize_with = "lenient_or_default")]
    pub v: u32,
    /// The setting for this computer: `off`, `notify` or `voice`; left out by a phone older than the setting.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "mode")]
    pub mode: Option<String>,
    /// The `call_cmd` dos it carries out now.
    #[serde(deserialize_with = "lenient_or_default")]
    pub can: Vec<String>,
    /// How the voice can travel besides the phone itself: `luch` is the experimental `call_voice`.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_list"
    )]
    pub voice: Option<Vec<String>>,
    /// The phone's Bluetooth name, by which it is found among this computer's Bluetooth devices.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub bt_name: Option<String>,
}

/// The three settings a phone keeps for a computer.
pub const OFF: &str = "off";
pub const NOTIFY: &str = "notify";
pub const VOICE: &str = "voice";
pub const MODES: [&str; 3] = [OFF, NOTIFY, VOICE];

/// A mode: one of the three; anything else reads as absent.
fn mode<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(lenient::<D, String>(d)?.filter(|m| MODES.contains(&m.as_str())))
}

impl WelcomeCalls {
    /// The setting: `voice` when the phone names none (one older than the setting).
    pub fn mode(&self) -> &str {
        self.mode.as_deref().unwrap_or(VOICE)
    }

    pub fn can(&self, what: &str) -> bool {
        self.can.iter().any(|c| c == what)
    }

    pub fn voice_luch(&self) -> bool {
        self.voice
            .as_ref()
            .is_some_and(|v| v.iter().any(|w| w == "luch"))
    }
}

/// One call. `Debug` hides its number and name.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Call {
    #[serde(deserialize_with = "lenient_or_default")]
    pub id: String,
    #[serde(deserialize_with = "lenient_or_default")]
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub dir: Option<String>,
    /// With `ended`: `missed`, `declined`, `remote`, `local` or `ended`.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub end: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "text")]
    pub number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "text")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "text")]
    pub line: Option<String>,
}

/// A text field: of the wrong type or empty, absent.
fn text<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(lenient::<D, String>(d)?.filter(|s| !s.is_empty()))
}

/// The calls of a `calls` message: an entry without an id or in a state nobody knows is left out, the others read.
fn calls<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Call>, D::Error> {
    Ok(lenient_list::<D, Call>(d)?
        .unwrap_or_default()
        .into_iter()
        .filter(|c| !c.id.is_empty() && STATES.contains(&c.state.as_str()))
        .collect())
}

impl Call {
    pub fn ringing(&self) -> bool {
        self.state == RINGING
    }

    pub fn ended(&self) -> bool {
        self.state == ENDED
    }

    pub fn missed(&self) -> bool {
        self.ended() && self.end.as_deref() == Some("missed")
    }

    /// The call for a log line: its id, state and direction, its number as a count of digits, never its name.
    pub fn log(&self) -> String {
        format!("{self:?}")
    }
}

impl fmt::Debug for Call {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "call {} {}", redact::id(&self.id), self.state)?;
        if let Some(d) = &self.dir {
            write!(f, " {}", redact::word(d))?;
        }
        if let Some(e) = &self.end {
            write!(f, " ({})", redact::word(e))?;
        }
        if let Some(n) = &self.number {
            write!(f, " number {}", redact::number(n))?;
        }
        if self.name.is_some() {
            f.write_str(" named")?;
        }
        Ok(())
    }
}

/// The phone's calls, all of them (`calls`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Calls {
    #[serde(deserialize_with = "calls")]
    pub calls: Vec<Call>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub muted: Option<bool>,
}

impl Message for Calls {
    const T: &'static str = "calls";
}

/// A computer asks the phone to do something with its calls (`call_cmd`). `Debug` hides the number and the tones.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CallCmd {
    #[serde(rename = "do", deserialize_with = "lenient_or_default")]
    pub do_: String,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub tones: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub on: Option<bool>,
}

impl Message for CallCmd {
    const T: &'static str = "call_cmd";
}

impl fmt::Debug for CallCmd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "call_cmd {}", redact::word(&self.do_))?;
        if let Some(i) = &self.id {
            write!(f, " call {}", redact::id(i))?;
        }
        if let Some(n) = &self.number {
            write!(f, " number {}", redact::number(n))?;
        }
        if let Some(t) = &self.tones {
            write!(f, " {} tones", t.chars().count())?;
        }
        if let Some(on) = self.on {
            write!(f, " {on}")?;
        }
        Ok(())
    }
}

impl CallCmd {
    fn with_id(what: &str, id: &str) -> CallCmd {
        CallCmd {
            do_: what.into(),
            id: Some(id.into()),
            ..Default::default()
        }
    }

    pub fn answer(id: &str) -> CallCmd {
        Self::with_id("answer", id)
    }

    pub fn decline(id: &str) -> CallCmd {
        Self::with_id("decline", id)
    }

    /// Ends call `id`; every call without one.
    pub fn hangup(id: Option<&str>) -> CallCmd {
        CallCmd {
            do_: "hangup".into(),
            id: id.map(String::from),
            ..Default::default()
        }
    }

    /// Dials `number` as a person wrote it: spaces, brackets, dots and dashes are dropped. Err (in words, without
    /// the number) when what is left is not digits, `+`, `*`, `#`, `,` and `;`, or is longer than 64.
    pub fn dial(number: &str) -> Result<CallCmd, String> {
        let n: String = number
            .chars()
            .filter(|c| !matches!(c, ' ' | '(' | ')' | '-' | '.' | '\u{a0}'))
            .collect();
        if n.is_empty() || n.len() > 64 || !n.chars().all(|c| "0123456789+*#,;".contains(c)) {
            return Err(
                "a number to dial is digits, +, * and #, with , or ; for pauses, at most 64".into(),
            );
        }
        Ok(CallCmd {
            do_: "dial".into(),
            number: Some(n),
            ..Default::default()
        })
    }

    /// DTMF tones in call `id`: digits, `*`, `#`, `A`–`D`, at most 32.
    pub fn tones(id: &str, tones: &str) -> Result<CallCmd, String> {
        let t = check_tones(tones)?;
        Ok(CallCmd {
            tones: Some(t),
            ..Self::with_id("tones", id)
        })
    }

    pub fn mute(on: bool) -> CallCmd {
        CallCmd {
            do_: "mute".into(),
            on: Some(on),
            ..Default::default()
        }
    }
}

/// DTMF tones as they are sent: upper case, 1 to 32 of digits, `*`, `#`, `A`–`D`.
pub fn check_tones(tones: &str) -> Result<String, String> {
    let t = tones.trim().to_ascii_uppercase();
    if t.is_empty() || t.len() > 32 || !t.chars().all(|c| "0123456789*#ABCD".contains(c)) {
        return Err("tones are digits, *, # and A to D, at most 32".into());
    }
    Ok(t)
}

/// Which of off, notify and voice a phone keeps for a computer (`calls_setup`): the computer's `want`, the phone's
/// `state` with `mode`, and on the computer's ask port the phone's `id`, `name` and `mode`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CallsSetup {
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "mode")]
    pub want: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "mode")]
    pub mode: Option<String>,
    /// With `set`: `welcome.calls` as it is now.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub calls: Option<WelcomeCalls>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub name: Option<String>,
}

impl Message for CallsSetup {
    const T: &'static str = "calls_setup";
}

impl CallsSetup {
    /// The computer asks for `mode`; None when it is none of the three.
    pub fn want(mode: &str) -> Option<CallsSetup> {
        MODES.contains(&mode).then(|| CallsSetup {
            want: Some(mode.into()),
            ..Default::default()
        })
    }

    /// Why the phone refused, in words.
    pub fn refusal(&self) -> String {
        match self.reason.as_deref() {
            Some("denied") => "the phone's person said no".into(),
            Some("dismissed") => "the question on the phone was closed without an answer".into(),
            Some("timeout") => "nobody answered the question on the phone".into(),
            Some("busy") => "the phone is asking something else now: try again in a moment".into(),
            Some("no_permission") => {
                "the phone's person did not give Luch the permissions it needs".into()
            }
            _ => "the phone refused".into(),
        }
    }
}

/// A phone and a computer pairing their Bluetooth over Luch (`calls_bt`). `Debug` hides the passkey.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CallsBt {
    #[serde(
        rename = "do",
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub do_: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub state: Option<String>,
    /// The computer's Bluetooth adapter, `AA:BB:CC:DD:EE:FF`.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub addr: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub name: Option<String>,
    /// `confirm`: the six digits the phone's pairing shows.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub passkey: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub hfp: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub detail: Option<String>,
}

impl Message for CallsBt {
    const T: &'static str = "calls_bt";
}

impl fmt::Debug for CallsBt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "calls_bt {}",
            redact::word(self.do_.as_deref().or(self.state.as_deref()).unwrap_or("?"))
        )?;
        if self.passkey.is_some() {
            f.write_str(" with a passkey")?;
        }
        if let Some(h) = self.hfp {
            write!(f, " hfp {h}")?;
        }
        if let Some(r) = &self.reason {
            write!(f, " ({})", redact::word(r))?;
        }
        Ok(())
    }
}

impl CallsBt {
    /// The computer begins: its adapter's address (upper case, as the schema has it) and name.
    pub fn pair(addr: &str, name: &str) -> CallsBt {
        let name: String = name.chars().take(248).collect();
        CallsBt {
            do_: Some("pair".into()),
            addr: Some(addr.to_ascii_uppercase()),
            name: Some(name).filter(|n| !n.is_empty()),
            ..Default::default()
        }
    }

    pub fn check() -> CallsBt {
        CallsBt {
            do_: Some("check".into()),
            ..Default::default()
        }
    }

    pub fn state(state: &str) -> CallsBt {
        CallsBt {
            state: Some(state.into()),
            ..Default::default()
        }
    }

    pub fn connected(hfp: bool) -> CallsBt {
        CallsBt {
            hfp: Some(hfp),
            ..Self::state("connected")
        }
    }

    pub fn failed(reason: &str, detail: &str) -> CallsBt {
        CallsBt {
            reason: Some(reason.into()),
            detail: Some(detail.to_string()).filter(|d| !d.is_empty()),
            ..Self::state("failed")
        }
    }

    /// A failure's reason in words: the other end's own when it gave some, else by its code.
    pub fn failure(&self) -> String {
        if let Some(d) = self
            .detail
            .as_deref()
            .map(crate::show::short)
            .filter(|d| !d.is_empty())
        {
            return d;
        }
        match self.reason.as_deref() {
            Some("no_bluetooth") => "Bluetooth is off or absent".into(),
            Some("no_permission") => "the Bluetooth permission is missing".into(),
            Some("refused") => "the pairing was refused".into(),
            Some("mismatch") => "the passkeys of the two ends differ: nothing was confirmed".into(),
            Some("timeout") => "the pairing took too long".into(),
            Some("not_bonded") => "the two are not paired over Bluetooth".into(),
            Some("no_hfp") => "paired, but the hands-free link did not come up".into(),
            _ => "the pairing failed".into(),
        }
    }
}

/// The sound of one of `call_voice`'s streams.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceAudio {
    #[serde(deserialize_with = "lenient_or_default")]
    pub codec: String,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub rate: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub channels: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub frame_ms: Option<u32>,
}

impl VoiceAudio {
    /// What luchd sends up and asks for down: Opus, 48 kHz mono, 20 ms frames.
    pub fn opus() -> VoiceAudio {
        VoiceAudio {
            codec: "audio/opus".into(),
            rate: Some(48000),
            channels: Some(1),
            frame_ms: Some(20),
        }
    }

    /// What luchd offers a phone that carries no Opus: plain 16-bit samples, 16 kHz mono, 20 ms frames (640
    /// bytes: a frame goes in one datagram).
    pub fn pcm() -> VoiceAudio {
        VoiceAudio {
            codec: "audio/pcm".into(),
            rate: Some(16000),
            channels: Some(1),
            frame_ms: Some(20),
        }
    }
}

/// Experimental: a call's voice over Luch (`call_voice`). `Debug` hides the keys.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CallVoice {
    #[serde(
        rename = "do",
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub do_: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub audio: Option<VoiceAudio>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub crypt: Option<String>,
    /// Seals the down stream (phone to computer).
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub key: Option<String>,
    /// Seals the up stream (computer to phone).
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub key_up: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub reason: Option<String>,
}

impl Message for CallVoice {
    const T: &'static str = "call_voice";
}

impl fmt::Debug for CallVoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "call_voice {}",
            redact::word(self.do_.as_deref().or(self.state.as_deref()).unwrap_or("?"))
        )?;
        if let Some(i) = &self.id {
            write!(f, " call {}", redact::id(i))?;
        }
        if let Some(a) = &self.audio {
            write!(f, " {}", redact::word(&a.codec))?;
        }
        if self.key.is_some() || self.key_up.is_some() {
            f.write_str(" sealed")?;
        }
        if let Some(r) = &self.reason {
            write!(f, " ({})", redact::word(r))?;
        }
        Ok(())
    }
}

impl CallVoice {
    /// The computer's start: its UDP port for the far end's voice, and the sound it sends up.
    pub fn start(id: &str, port: u16, audio: VoiceAudio) -> CallVoice {
        CallVoice {
            do_: Some("start".into()),
            id: Some(id.into()),
            port: Some(port),
            audio: Some(audio),
            ..Default::default()
        }
    }

    pub fn stop() -> CallVoice {
        CallVoice {
            do_: Some("stop".into()),
            ..Default::default()
        }
    }
}

/// How a `call_cmd` or `call_voice` was refused, in words: the phone's own when it gave some (one plain line), else
/// by its code.
pub fn refusal(v: &Value) -> String {
    if let Some(d) = v["detail"]
        .as_str()
        .map(crate::show::short)
        .filter(|d| !d.is_empty())
    {
        return d;
    }
    match v["code"].as_str() {
        Some("not_allowed") => "calls are not switched on for this computer on the phone".into(),
        Some("no_call") => "there is no such call now".into(),
        Some("cannot") => "the phone cannot do that".into(),
        Some("no_permission") => "the phone has no permission for that any more".into(),
        Some("failed") => "the phone could not do it".into(),
        Some("voice_unavailable") => "the phone cannot hand the call's voice to Luch".into(),
        Some("busy") => "another computer has the call's voice".into(),
        Some(c) => format!("the phone refused it ({})", redact::word(c)),
        None => "the phone refused it".into(),
    }
}

/// What may be said of a call where it is kept: logs, reports, counters.
pub mod redact {
    /// A number as the count of its digits: `<11 digits>`.
    pub fn number(n: &str) -> String {
        format!(
            "<{} digits>",
            n.chars().filter(char::is_ascii_digit).count()
        )
    }

    /// A call's id as the phone made it up, if it is short and plain (the schema's pattern); else `?`. A phone's
    /// counter says nothing of the caller, but nothing is taken on trust: no more than 3 digits of it are kept.
    pub fn id(i: &str) -> String {
        let plain = !i.is_empty()
            && i.len() <= 32
            && i.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if plain && i.chars().filter(char::is_ascii_digit).count() <= 3 {
            i.to_string()
        } else {
            "?".into()
        }
    }

    /// The protocol's own words of 4r: states, directions, ends, `do`s, codecs, reasons and error codes.
    const WORDS: &[&str] = &[
        "off",
        "notify",
        "voice",
        "ringing",
        "dialing",
        "active",
        "held",
        "ended",
        "in",
        "out",
        "missed",
        "declined",
        "remote",
        "local",
        "answer",
        "decline",
        "hangup",
        "dial",
        "tones",
        "mute",
        "start",
        "stop",
        "ready",
        "stopped",
        "call_ended",
        "failed",
        "audio/opus",
        "audio/pcm",
        "not_allowed",
        "no_call",
        "cannot",
        "no_permission",
        "voice_unavailable",
        "busy",
        "codec",
        "unknown",
        "luch",
        "hfp",
        "phone",
        "pair",
        "check",
        "asking",
        "pairing",
        "confirm",
        "bonded",
        "connected",
        "no_bluetooth",
        "refused",
        "mismatch",
        "timeout",
        "not_bonded",
        "no_hfp",
    ];

    /// One of the protocol's own words as it is; anything else, which a phone could have made up, as `?`.
    pub fn word(w: &str) -> String {
        if WORDS.contains(&w) {
            w.to_string()
        } else {
            "?".into()
        }
    }

    /// Whether `text` gives away any of `number` (a run of 3 of its digits) or of `name` (a word of it of 3
    /// letters or more, whatever the case): what the tests of every log line and report ask.
    pub fn leaks(text: &str, number: &str, name: &str) -> bool {
        let digits: Vec<char> = number.chars().filter(char::is_ascii_digit).collect();
        let runs = digits
            .windows(3)
            .any(|w| text.contains(&w.iter().collect::<String>()));
        let low = text.to_lowercase();
        let words = name
            .split_whitespace()
            .filter(|w| w.chars().count() >= 3)
            .any(|w| low.contains(&w.to_lowercase()));
        runs || words
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema;
    use serde_json::json;

    fn example(path: &str) -> Value {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("protocol/examples")
            .join(path);
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    #[test]
    fn every_command_is_built_as_the_examples_have_it() {
        let built = [
            ("answer", CallCmd::answer("1")),
            ("decline", CallCmd::decline("1")),
            ("hangup", CallCmd::hangup(Some("1"))),
            ("hangup-all", CallCmd::hangup(None)),
            ("dial", CallCmd::dial("+1 (555) 01-23").unwrap()),
            ("tones", CallCmd::tones("1", "12#").unwrap()),
            ("mute", CallCmd::mute(true)),
            ("unmute", CallCmd::mute(false)),
        ];
        for (name, cmd) in built {
            let v = cmd.to_value();
            schema::assert_valid("call_cmd", &v);
            assert_eq!(v, example(&format!("call_cmd/{name}.json")), "{name}");
        }
    }

    #[test]
    fn the_voice_start_and_stop_are_the_examples() {
        let start = CallVoice::start("1", 50210, VoiceAudio::opus()).to_value();
        schema::assert_valid("call_voice", &start);
        assert_eq!(start, example("call_voice/start.json"));
        assert_eq!(
            CallVoice::stop().to_value(),
            example("call_voice/stop.json")
        );
        let ready = CallVoice::read(&example("call_voice/ready.json"));
        assert_eq!(ready.state.as_deref(), Some("ready"));
        assert_eq!(ready.port, Some(50344));
        assert!(ready.key.is_some() && ready.key_up.is_some());
    }

    #[test]
    fn a_number_that_is_no_number_is_not_dialled() {
        assert!(CallCmd::dial("tel:+15550123").is_err());
        assert!(CallCmd::dial("").is_err());
        assert!(CallCmd::dial(&"1".repeat(65)).is_err());
        assert!(CallCmd::tones("1", "12x").is_err());
        assert_eq!(
            CallCmd::tones("1", "1a#").unwrap().tones.as_deref(),
            Some("1A#")
        );
        // And the refusal does not repeat what was typed.
        let e = CallCmd::dial("tel:+15550123").unwrap_err();
        assert!(!redact::leaks(&e, "+15550123", ""));
    }

    #[test]
    fn calls_read_leniently_entry_by_entry() {
        let v = json!({"t": "calls", "muted": "no", "calls": [
            {"id": "1", "state": "ringing", "number": 15550100, "name": ""},
            {"state": "ringing"},
            {"id": "2", "state": "talking"},
            7,
            {"id": "3", "state": "active", "dir": "out", "number": "+15550123", "more": true},
        ]});
        let c = Calls::read(&v);
        assert_eq!(c.muted, None);
        assert_eq!(c.calls.len(), 2);
        assert_eq!((c.calls[0].id.as_str(), &c.calls[0].number), ("1", &None));
        assert_eq!(c.calls[0].name, None);
        assert_eq!(c.calls[1].number.as_deref(), Some("+15550123"));
        assert_eq!(Calls::read(&json!({"t": "calls"})).calls, Vec::new());
    }

    #[test]
    fn the_three_settings_and_the_pairing_lines_are_the_examples() {
        for m in MODES {
            let v = CallsSetup::want(m).unwrap().to_value();
            schema::assert_valid("calls_setup", &v);
            assert_eq!(v, example(&format!("calls_setup/want-{m}.json")));
        }
        assert_eq!(CallsSetup::want("loud"), None);
        let set = CallsSetup::read(&example("calls_setup/set-notify.json"));
        assert_eq!(set.state.as_deref(), Some("set"));
        let calls = set.calls.unwrap();
        assert_eq!(
            (calls.mode(), calls.can("decline"), calls.can("answer")),
            (NOTIFY, true, false)
        );
        let refused = CallsSetup::read(&example("calls_setup/refused.json"));
        assert_eq!(refused.refusal(), "the phone's person said no");
        let built = [
            ("pair", CallsBt::pair("00:1a:7d:da:71:13", "Linux Laptop")),
            ("check", CallsBt::check()),
            ("bonded", CallsBt::state("bonded")),
            ("connected", CallsBt::connected(true)),
            ("failed", CallsBt::failed("refused", "")),
        ];
        for (name, m) in built {
            let v = m.to_value();
            schema::assert_valid("calls_bt", &v);
            assert_eq!(v, example(&format!("calls_bt/{name}.json")), "{name}");
        }
        let confirm = CallsBt::read(&example("calls_bt/confirm.json"));
        assert_eq!(confirm.passkey.as_deref(), Some("123456"));
        assert!(!format!("{confirm:?}").contains("123"));
        assert_eq!(
            CallsBt::read(&example("calls_bt/no-hfp.json")).failure(),
            "Paired, but the phone did not open its hands-free link."
        );
        // A welcome's mode: off for a computer not chosen yet, voice from a phone older than the setting.
        let off = crate::msg::Welcome::read(&example("welcome/android-phone-calls-off.json"));
        assert_eq!(off.calls.unwrap().mode(), OFF);
        let unknown: WelcomeCalls =
            serde_json::from_value(json!({"v": 1, "mode": "loud", "can": []})).unwrap();
        assert_eq!(unknown.mode(), VOICE);
    }

    #[test]
    fn the_welcomes_calls_read() {
        let w = crate::msg::Welcome::read(&example("welcome/android-phone-calls.json"));
        let c = w.calls.unwrap();
        assert!(c.can("answer") && !c.can("tones") && !c.voice_luch());
        assert_eq!(c.bt_name.as_deref(), Some("Pixel 8"));
        assert_eq!(
            crate::msg::Welcome::read(&example("welcome/android-phone.json")).calls,
            None
        );
    }

    /// PROTOCOL.md 4r, Privacy: nothing made for a log or a report from a call holds a digit of its number or a
    /// part of its name, however it is formatted.
    #[test]
    fn nothing_made_for_a_log_gives_a_number_or_a_name_away() {
        let (number, name) = ("+15550100", "Alice Example");
        let all = Calls::read(&example("calls/ringing.json"));
        let call = all.calls[0].clone();
        assert_eq!(call.number.as_deref(), Some(number));
        assert_eq!(call.name.as_deref(), Some(name));
        let dial = CallCmd::dial(number).unwrap();
        let tones = CallCmd::tones("1", "5550100").unwrap();
        let voice = CallVoice::read(&example("call_voice/ready.json"));
        let texts = [
            format!("{call:?}"),
            format!("{call:#?}"),
            call.log(),
            format!("{all:?}"),
            format!("{all:#?}"),
            format!("{:?}", Some(&call)),
            format!("{dial:?}"),
            format!("{tones:?}"),
            redact::number(number),
            // An id or a word that is really a number or a name is not passed on either.
            redact::id(number),
            redact::id("15550100"),
            redact::word("alice"),
            refusal(&json!({"code": "15550100"})),
            format!("{voice:?}"),
        ];
        for t in &texts {
            assert!(!redact::leaks(t, number, name), "{t}");
            assert!(
                !redact::leaks(t, "AAECAwQFBgcICQoLDA0ODw", "AAECAwQFBgcICQoLDA0ODw=="),
                "{t}"
            );
        }
        assert_eq!(call.log(), "call 1 ringing in number <8 digits> named");
        assert_eq!(format!("{dial:?}"), "call_cmd dial number <8 digits>");
        // The check itself sees a leak.
        assert!(redact::leaks("from 555 today", number, name));
        assert!(redact::leaks("from ALICE", number, name));
    }
}
