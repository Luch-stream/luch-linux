//! The control messages protocol/schema writes down (luch-android's `protocol/`, copied into `luch-proto/protocol`
//! with `sync.sh`), as types: `welcome`, `hello`, `display`, `start`, `error` and the others of the schema
//! directory. What a program sends is built from them, so a field of the wrong type does not compile; the tests check
//! that they match the schema field for field and that every example and every older version's message
//! (protocol/legacy) reads.
//!
//! Reading is lenient, as PROTOCOL.md 3 asks: a field of the wrong type reads as absent and the rest of the message as
//! usual, an unknown field is ignored, and what older receivers sent reads with the meaning protocol/legacy gives it
//! (`hw.display.hdr` `false` is `[]`). Writing leaves out every field that is `None`.

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// A message of the control channel: its `t`, and how it reads from and turns into JSON.
pub trait Message: Serialize + DeserializeOwned + Default {
    const T: &'static str;

    /// The message as it goes on the wire, `t` first among equals.
    fn to_value(&self) -> Value {
        let mut v = serde_json::to_value(self).unwrap_or(Value::Null);
        if let Value::Object(o) = &mut v {
            o.insert("t".into(), Value::String(Self::T.into()));
        }
        v
    }

    /// Reads a message, whatever its `t`: fields that do not fit are left out, never an error.
    fn read(v: &Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
}

/// A field read leniently: of the wrong type, it is as if it were not there.
pub(crate) fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    d: D,
) -> Result<Option<T>, D::Error> {
    Ok(T::deserialize(Value::deserialize(d)?).ok())
}

/// A required field read leniently: of the wrong type or missing, its default.
pub(crate) fn lenient_or_default<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(
    d: D,
) -> Result<T, D::Error> {
    Ok(T::deserialize(Value::deserialize(d)?).unwrap_or_default())
}

/// A list read leniently entry by entry: an entry of the wrong type is left out, the others read (`modes`,
/// `decoders`, `hw.audio`...).
pub(crate) fn lenient_list<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    d: D,
) -> Result<Option<Vec<T>>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Array(a) => Some(
            a.into_iter()
                .filter_map(|v| T::deserialize(v).ok())
                .collect(),
        ),
        _ => None,
    })
}

/// A map read leniently entry by entry: an entry of the wrong type is left out, the others read (`hw.video`).
fn lenient_map<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    d: D,
) -> Result<Option<BTreeMap<String, T>>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Object(o) => Some(
            o.into_iter()
                .filter_map(|(k, v)| Some((k, T::deserialize(v).ok()?)))
                .collect(),
        ),
        _ => None,
    })
}

/// `hw.display.hdr`: the HDR formats, or what Mac and Windows receivers before 0.7 sent, a Boolean (protocol/legacy:
/// `false` is none, `true` HDR10, the format every HDR screen shows).
fn hdr_list<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<String>>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Array(a) => Some(
            a.into_iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect(),
        ),
        Value::Bool(false) => Some(Vec::new()),
        Value::Bool(true) => Some(vec![HDR10.into()]),
        _ => None,
    })
}

pub const HDR10: &str = "hdr10";

/// The receiver's answer to `hello` (PROTOCOL.md 3 and 5; protocol/schema/welcome.json).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Welcome {
    /// 0 on the plain port, 1 over TLS.
    #[serde(deserialize_with = "lenient_or_default")]
    pub v: u32,
    #[serde(deserialize_with = "lenient_or_default")]
    pub id: String,
    #[serde(deserialize_with = "lenient_or_default")]
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub model: Option<String>,
    /// Only luchd's browser receiver says it.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub app: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub tls_port: Option<u16>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_list"
    )]
    pub decoders: Option<Vec<String>>,
    /// The largest picture H.264 is decoded at, "WxH"; each codec's own is `hw.video[mime].max`.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub max: Option<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_list"
    )]
    pub modes: Option<Vec<String>>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_list"
    )]
    pub apps: Option<Vec<String>>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_list"
    )]
    pub media_types: Option<Vec<String>>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_list"
    )]
    pub image_types: Option<Vec<String>>,
    /// The picture subtitle formats media's `subs` shows, a Matroska file each (PROTOCOL.md 4b).
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_list"
    )]
    pub sub_types: Option<Vec<String>>,
    /// "on", "off" or "no".
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub sleep: Option<String>,
    /// Left out when apps may not set the volume (Android before 0.7 sent `null`, which reads as left out).
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub volume: Option<Volume>,
    /// What the TV shows now (PROTOCOL.md 4o); left out by an older receiver.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub show: Option<Show>,
    /// Phone calls on a computer (PROTOCOL.md 4r): only from a phone whose person switched them on for this sender.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub calls: Option<crate::calls::WelcomeCalls>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub sdk: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub limits: Option<Limits>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub sync: Option<WelcomeSync>,
    /// A phone's camera and microphone for a computer (PROTOCOL.md 4q); left out by a receiver that gives none.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub camera: Option<Camera>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub hw: Option<Hardware>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_list"
    )]
    pub input: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub input_sealed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub touch_points: Option<u32>,
    /// None also for `null`, a receiver that has not measured yet.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub bench: Option<Bench>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub probe: Option<bool>,
    /// "ok" or "bad".
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub token: Option<String>,
}

impl Message for Welcome {
    const T: &'static str = "welcome";
}

/// `hw` (PROTOCOL.md 5): what the hardware says it can do.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hardware {
    /// Per video MIME type, its hardware decoder.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_map"
    )]
    pub video: Option<BTreeMap<String, VideoDecoder>>,
    /// Sound formats played here, best first.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_list"
    )]
    pub audio: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub audio_red: Option<bool>,
    /// What cast media plays here (PROTOCOL.md 5, hw.play).
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub play: Option<Play>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub display: Option<Display>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub device: Option<Device>,
}

/// One hardware decoder of `hw.video`. A flag that is not there is unknown, not false.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoDecoder {
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub decoder: Option<String>,
    /// Desktop receivers: false for a decoder that runs on the processor.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub hardware: Option<bool>,
    /// "WxH".
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub max: Option<String>,
    #[serde(
        rename = "1080p60",
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub p1080_60: Option<bool>,
    #[serde(
        rename = "1080p120",
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub p1080_120: Option<bool>,
    #[serde(
        rename = "2160p30",
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub p2160_30: Option<bool>,
    #[serde(
        rename = "2160p60",
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub p2160_60: Option<bool>,
    #[serde(
        rename = "10bit",
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub ten_bit: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub low_latency: Option<bool>,
}

/// `hw.play` (PROTOCOL.md 5): what cast media (4b) plays here, the criteria a sender picks a source by. Empty when the
/// receiver could not read it.
///
/// Read as the schema has it, so that what was read writes back valid: a codec entry without one of its required
/// fields, or under a name that is no video MIME type, is left out; a value the schema does not allow (a rate between
/// the steps, an HDR profile not named, a `v` other than 1) reads as absent, a repeat in a list as once.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Play {
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "play_v")]
    pub v: Option<u32>,
    /// Per video MIME type with a decoder at all; one missing has none.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "play_video"
    )]
    pub video: Option<BTreeMap<String, PlayCodec>>,
    /// Per sound MIME type, how cast media's sound in it plays; one missing does not play (a sender converts it).
    /// Absent from an older receiver: `hw.audio`'s list.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "play_audio"
    )]
    pub audio: Option<BTreeMap<String, PlaySound>>,
}

/// How one sound format plays (`hw.play.audio[mime]`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PlaySound {
    /// "decoder" (the system's), "ext" (the receiver's own, FFmpeg) or "passthrough" (as it is, over HDMI).
    #[serde(deserialize_with = "play_sound_by")]
    pub by: String,
}

/// The ways a sound format plays.
pub const PLAY_SOUND_BY: [&str; 3] = ["decoder", "ext", "passthrough"];

/// A sound MIME type as common.json's audioMime has it.
pub fn is_audio_mime(s: &str) -> bool {
    s.strip_prefix("audio/").is_some_and(|r| {
        !r.is_empty()
            && r.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"+.-".contains(&b))
    })
}

fn play_sound_by<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    if PLAY_SOUND_BY.contains(&s.as_str()) {
        Ok(s)
    } else {
        Err(serde::de::Error::custom("not a way a sound plays"))
    }
}

fn play_audio<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<BTreeMap<String, PlaySound>>, D::Error> {
    Ok(lenient_map::<D, PlaySound>(d)?
        .map(|m| m.into_iter().filter(|(k, _)| is_audio_mime(k)).collect()))
}

/// The sizes `hw.play` gives rates for, by their short side.
pub const PLAY_SIZES: [&str; 5] = ["2160", "1440", "1080", "720", "480"];
/// The rates it gives, 0 for none.
pub const PLAY_RATES: [u32; 6] = [0, 24, 25, 30, 50, 60];
/// Where the rates came from.
pub const PLAY_BY: [&str; 3] = ["points", "measured", "declared"];
/// The HDR profiles a decoder for cast media takes.
pub const PLAY_HDR: [&str; 2] = ["hdr10", "hdr10plus"];

/// A video MIME type as common.json's videoMime has it: `video/` and lower-case letters, digits, `.`, `+`, `-`.
pub fn is_video_mime(s: &str) -> bool {
    s.strip_prefix("video/").is_some_and(|r| {
        !r.is_empty()
            && r.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"+.-".contains(&b))
    })
}

/// A size as playMax has it: "WxH" in digits, or empty for none.
fn is_play_max(s: &str) -> bool {
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    s.is_empty()
        || s.split_once('x')
            .is_some_and(|(w, h)| digits(w) && digits(h))
}

/// A whole number as JSON Schema's integer has it, 60 or 60.0, within u32: beyond it no rate or size is meant, and
/// it reads as absent (as the Mac's reader has it).
fn whole_of(v: &Value) -> Option<u32> {
    let n = v.as_u64().or_else(|| {
        v.as_f64()
            .filter(|f| *f >= 0.0 && f.fract() == 0.0 && *f <= u32::MAX as f64)
            .map(|f| f as u64)
    })?;
    u32::try_from(n).ok()
}

/// A whole number read leniently: anything else is absent.
fn whole<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    Ok(whole_of(&Value::deserialize(d)?))
}

/// A required whole number: anything else and the object it is in is not read.
fn whole_required<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    whole_of(&Value::deserialize(d)?).ok_or_else(|| serde::de::Error::custom("not a whole number"))
}

fn play_v<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    Ok(whole(d)?.filter(|v| *v == 1))
}

fn play_video<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<BTreeMap<String, PlayCodec>>, D::Error> {
    Ok(lenient_map::<D, PlayCodec>(d)?
        .map(|m| m.into_iter().filter(|(k, _)| is_video_mime(k)).collect()))
}

/// Per size by its short side, the highest of 60, 50, 30, 25, 24 the decoder plays it at (0 for none), read entry
/// by entry: another size, or a rate between the steps or of the wrong type, is left out.
fn play_rates<'de, D: Deserializer<'de>>(d: D) -> Result<Option<BTreeMap<String, u32>>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Object(o) => Some(rates_of(o)),
        _ => None,
    })
}

fn rates_of(o: serde_json::Map<String, Value>) -> BTreeMap<String, u32> {
    o.into_iter()
        .filter(|(k, _)| PLAY_SIZES.contains(&k.as_str()))
        .filter_map(|(k, v)| Some((k, whole_of(&v)?)))
        .filter(|(_, r)| PLAY_RATES.contains(r))
        .collect()
}

/// A required `fps`: an object (its entries read as `play_rates` reads them), or the decoder is not read at all.
fn play_rates_required<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, u32>, D::Error> {
    match Value::deserialize(d)? {
        Value::Object(o) => Ok(rates_of(o)),
        _ => Err(serde::de::Error::custom("fps is not an object")),
    }
}

/// A required `max`: "WxH" or empty, or the decoder is not read at all.
fn play_max<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    if is_play_max(&s) {
        Ok(s)
    } else {
        Err(serde::de::Error::custom("max is not WxH"))
    }
}

fn play_by<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(lenient::<D, String>(d)?.filter(|b| PLAY_BY.contains(&b.as_str())))
}

/// A list of names (uniqueItems), each read once, in order.
fn unique_names<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<String>>, D::Error> {
    Ok(lenient_list::<D, String>(d)?.map(|l| {
        let mut out: Vec<String> = Vec::new();
        for n in l {
            if !out.contains(&n) {
                out.push(n);
            }
        }
        out
    }))
}

fn play_hdr<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<String>>, D::Error> {
    Ok(unique_names(d)?.map(|l| {
        l.into_iter()
            .filter(|h| PLAY_HDR.contains(&h.as_str()))
            .collect()
    }))
}

/// One decoder for cast media (`hw.play.video[mime].fallback`); without one of its required fields it is not read.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PlayDecoder {
    pub decoder: String,
    /// A hardware decoder.
    pub hw: bool,
    /// The largest size it plays, "WxH"; empty for none.
    #[serde(deserialize_with = "play_max")]
    pub max: String,
    /// Its rate at `max`; 0 for none.
    #[serde(deserialize_with = "whole_required")]
    pub max_fps: u32,
    #[serde(deserialize_with = "play_rates_required")]
    pub fps: BTreeMap<String, u32>,
}

/// `hw.play.video[mime]`: the decoder that does the most for a codec, with what it takes, where its rates came from
/// and the best software one; without one of its required fields it is not read.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PlayCodec {
    pub decoder: String,
    pub hw: bool,
    #[serde(deserialize_with = "play_max")]
    pub max: String,
    #[serde(deserialize_with = "whole_required")]
    pub max_fps: u32,
    #[serde(deserialize_with = "play_rates_required")]
    pub fps: BTreeMap<String, u32>,
    /// Where the rates came from: "points", "measured" or "declared".
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "play_by"
    )]
    pub by: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "unique_names"
    )]
    pub profiles: Option<Vec<String>>,
    #[serde(
        rename = "10bit",
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub ten_bit: Option<bool>,
    /// The HDR profiles the decoder takes ("hdr10", "hdr10plus").
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "play_hdr"
    )]
    pub hdr: Option<Vec<String>>,
    /// Sizes whose rate a playback here took back, with the rate declared before.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "play_rates"
    )]
    pub lowered: Option<BTreeMap<String, u32>>,
    /// The best software decoder when the first is hardware.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub fallback: Option<PlayDecoder>,
}

/// `hw.display`: the receiver's screen.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Display {
    /// "tv", "tablet", "phone" or "desktop".
    #[serde(
        rename = "type",
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub kind: Option<String>,
    /// "WxH@Hz", turned the way it stands.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub current: Option<String>,
    /// The mode the screen really runs at, "WxH@Hz", turned like `current`.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub output: Option<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_list"
    )]
    pub modes: Option<Vec<String>>,
    /// Degrees: 0, 90, 180 or 270.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub rotation: Option<u32>,
    /// Hertz.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub refresh: Option<u32>,
    /// Pixels per point at `current`.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub density: Option<f64>,
    /// The HDR formats shown ("dolby_vision", "hdr10", "hlg", "hdr10plus"); empty for none.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "hdr_list")]
    pub hdr: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub game_mode: Option<bool>,
    /// luchd's browser receiver: the screen's pixels.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub height: Option<u32>,
}

/// `hw.device`: a snapshot of the device's state.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Device {
    /// Percent.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub battery: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub charge_mah: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub charging: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub thermal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub headroom: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub power_save: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub interactive: Option<bool>,
}

/// `bench`: measured decode times per video MIME type, and the codec to send.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Bench {
    /// None also for `null`: nothing measured well.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub prefer: Option<String>,
    /// "WxH" measured at.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub res: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub key: Option<String>,
    /// Keyed by video MIME type.
    #[serde(flatten, deserialize_with = "bench_results")]
    pub results: BTreeMap<String, BenchResult>,
}

/// The entries of `bench` that are codecs: keys starting with `video/`, each read leniently.
fn bench_results<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, BenchResult>, D::Error> {
    let all = BTreeMap::<String, Value>::deserialize(d)?;
    Ok(all
        .into_iter()
        .filter(|(k, _)| k.starts_with("video/"))
        .filter_map(|(k, v)| Some((k, BenchResult::deserialize(v).ok()?)))
        .collect())
}

/// One codec's measurement (`ms`, `p95` in milliseconds, `frames`), or why there is none (`error`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BenchResult {
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub p95: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub frames: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub decoder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub error: Option<String>,
}

/// `limits`: what works worse here than on Android 8.0+.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    /// How long the sound trails the picture, milliseconds.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub audio_latency_ms: Option<u32>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_list"
    )]
    pub limits: Option<Vec<String>>,
}

/// `sync` (PROTOCOL.md 4k).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WelcomeSync {
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub v: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub clock: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub probe: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub mic: Option<bool>,
}

/// The music volume (PROTOCOL.md 4e).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Volume {
    /// Percent.
    #[serde(deserialize_with = "lenient_or_default")]
    pub level: f64,
    #[serde(deserialize_with = "lenient_or_default")]
    pub muted: bool,
}

/// The sender's first line (PROTOCOL.md 3; protocol/schema/hello.json).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hello {
    #[serde(deserialize_with = "lenient_or_default")]
    pub v: u32,
    #[serde(deserialize_with = "lenient_or_default")]
    pub id: String,
    #[serde(deserialize_with = "lenient_or_default")]
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub app: Option<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_list"
    )]
    pub want: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub probe: Option<bool>,
    /// 8 hex digits.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub pair: Option<bool>,
    /// "ble".
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub via: Option<String>,
}

impl Message for Hello {
    const T: &'static str = "hello";
}

/// How the picture's screen stands now (PROTOCOL.md 4, Turning; protocol/schema/display.json).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DisplayMessage {
    /// "WxH@Hz".
    #[serde(deserialize_with = "lenient_or_default")]
    pub current: String,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub rotation: Option<u32>,
}

impl Message for DisplayMessage {
    const T: &'static str = "display";
}

/// The receiver's battery now (PROTOCOL.md 4e; protocol/schema/device.json): sent on every percent it moves and when
/// the cable goes in or out, in a session or not.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceMessage {
    /// Percent, 0 to 100; None without a battery (or one out of that range: as no battery).
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "percent")]
    pub battery: Option<u8>,
    /// On power: plugged in, or no battery.
    #[serde(deserialize_with = "lenient_or_default")]
    pub charging: bool,
}

impl Message for DeviceMessage {
    const T: &'static str = "device";
}

/// A whole percent, 0 to 100, as the schema allows it: anything else reads as absent.
fn percent<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u8>, D::Error> {
    Ok(u8::deserialize(Value::deserialize(d)?)
        .ok()
        .filter(|p| *p <= 100))
}

/// A mirroring or sound-only session (PROTOCOL.md 4, 4d, 4k; protocol/schema/start.json).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Start {
    /// "mirror" or "audio".
    #[serde(deserialize_with = "lenient_or_default")]
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub video: Option<StartVideo>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub audio: Option<StartAudio>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub watch_device: Option<bool>,
    /// The group's block (PROTOCOL.md 4k), as luchd's sync builds it.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub group: Option<Value>,
}

impl Message for Start {
    const T: &'static str = "start";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartVideo {
    #[serde(deserialize_with = "lenient_or_default")]
    pub codec: String,
    #[serde(deserialize_with = "lenient_or_default")]
    pub width: u32,
    #[serde(deserialize_with = "lenient_or_default")]
    pub height: u32,
    #[serde(deserialize_with = "lenient_or_default")]
    pub fps: u32,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub operating_rate: Option<bool>,
    /// How the picture's pixels are to be read (PROTOCOL.md 4, Colour); absent from an older sender.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub color: Option<StartColor>,
}

/// `start.video.color`: SDR BT.709, HDR10 (PQ) or HLG, with HDR10's static metadata when the sender knows it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartColor {
    #[serde(deserialize_with = "lenient_or_default")]
    pub primaries: String,
    #[serde(deserialize_with = "lenient_or_default")]
    pub transfer: String,
    #[serde(deserialize_with = "lenient_or_default")]
    pub matrix: String,
    #[serde(deserialize_with = "lenient_or_default")]
    pub range: String,
    #[serde(deserialize_with = "lenient_or_default")]
    pub bits: u8,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub hdr_meta: Option<StartHdrMeta>,
}

/// HDR10's static metadata (SMPTE ST 2086, CTA-861.3), in cd/m²; what is left out is unknown.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartHdrMeta {
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub max_cll: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub max_fall: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub mastering: Option<StartMastering>,
}

/// The mastering display: primaries and white point as CIE 1931 [x, y], its luminance range in cd/m².
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartMastering {
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub r: Option<[f64; 2]>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub g: Option<[f64; 2]>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub b: Option<[f64; 2]>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub white: Option<[f64; 2]>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub max_nits: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub min_nits: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartAudio {
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub codec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub rate: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub channels: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub frame_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub sync: Option<bool>,
}

/// A request refused or failed (PROTOCOL.md 3; protocol/schema/error.json).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Error {
    #[serde(deserialize_with = "lenient_or_default")]
    pub code: String,
    #[serde(
        rename = "for",
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub for_t: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub detail: Option<String>,
    /// The id of the request refused, when it had one (a probe, PROTOCOL.md 4k).
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub id: Option<String>,
    /// For `media_failed`: `cannot_decode`, the TV's decoders cannot play any source (PROTOCOL.md 4b); other values
    /// may come.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "why")]
    pub why: Option<String>,
    /// With `why` `cannot_decode`: the biggest source beyond the decoders.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub format: Option<ErrorFormat>,
    /// For `sleep_unavailable`: "off" or "no", as the welcome's `sleep`.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub sleep: Option<String>,
}

impl Message for Error {
    const T: &'static str = "error";
}

/// `error.format`: a source's codec, size and rate only. Without a codec that is a video MIME type it is not read; a
/// size below 1 or a rate not above 0 reads as absent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorFormat {
    /// The source's codec as a MIME type.
    #[serde(deserialize_with = "video_mime")]
    pub codec: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "side"
    )]
    pub w: Option<u32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "side"
    )]
    pub h: Option<u32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "rate"
    )]
    pub fps: Option<f64>,
}

fn video_mime<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    if is_video_mime(&s) {
        Ok(s)
    } else {
        Err(serde::de::Error::custom("not a video MIME type"))
    }
}

fn side<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    Ok(whole(d)?.filter(|n| *n >= 1))
}

fn rate<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    Ok(lenient::<D, f64>(d)?.filter(|r| *r > 0.0))
}

/// `why`, as error.json has it: lower-case letters and `_`.
fn why<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(lenient::<D, String>(d)?
        .filter(|w| !w.is_empty() && w.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')))
}

/// A receiver asking a sender for its screen (PROTOCOL.md 4n; protocol/schema/screen_request.json).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScreenRequest {
    #[serde(deserialize_with = "lenient_or_default")]
    pub id: String,
    #[serde(deserialize_with = "lenient_or_default")]
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub app: Option<String>,
}

impl Message for ScreenRequest {
    const T: &'static str = "screen_request";
}

/// A receiver telling a paired sender that its person is making a problem report there (PROTOCOL.md 6d;
/// protocol/schema/report_started.json): the first and only line on the sender's ask port.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReportStarted {
    #[serde(deserialize_with = "lenient_or_default")]
    pub id: String,
    #[serde(deserialize_with = "lenient_or_default")]
    pub name: String,
    /// The report's id (6b): 32 lowercase hex digits.
    #[serde(deserialize_with = "lenient_or_default")]
    pub report: String,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub app: Option<String>,
}

impl Message for ReportStarted {
    const T: &'static str = "report_started";
}

/// A sender's answer to a screen_request (PROTOCOL.md 4n; protocol/schema/screen_answer.json).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScreenAnswer {
    /// "asking", "yes" or "no".
    #[serde(deserialize_with = "lenient_or_default")]
    pub answer: String,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub retry_s: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub remembered: Option<bool>,
}

impl Message for ScreenAnswer {
    const T: &'static str = "screen_answer";
}

/// A value that may be null on purpose (`dur` of a live stream, `sub`'s `id` to turn subtitles off): left out is
/// None, null is Some(None), anything of the wrong type is left out.
fn nullable<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Null => Some(None),
        v => T::deserialize(v).ok().map(Some),
    })
}

/// What the TV shows now (PROTOCOL.md 4o; common.json's `show`), in the welcome and in `show_state`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Show {
    /// "none", "busy", "mirror", "audio", "media", "photo", "doc" or "app"; another reads as it is and shows nothing.
    #[serde(deserialize_with = "lenient_or_default")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub from: Option<ShowFrom>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub title: Option<String>,
    /// "loading", "playing" or "paused".
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub pos: Option<f64>,
    /// Some(None): null, a live stream or not known.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "nullable")]
    pub dur: Option<Option<f64>>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub live: Option<bool>,
    /// The photo or the page shown, from 0.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "whole")]
    pub at: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "whole")]
    pub of: Option<u32>,
    /// The `media_cmd` do's that work on it now.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_list"
    )]
    pub can: Option<Vec<String>>,
}

impl Show {
    /// A show read leniently: fields that do not fit are left out; not an object, an empty one.
    pub fn read(v: &Value) -> Show {
        Show::deserialize(v).unwrap_or_default()
    }
}

/// Whose show it is: its sender's hello `id` and `name`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShowFrom {
    #[serde(deserialize_with = "lenient_or_default")]
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub name: Option<String>,
}

/// The TV's show changed (PROTOCOL.md 4o; protocol/schema/show_state.json): pushed to paired senders only.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShowState {
    /// None when it is missing or not an object: such a push changes nothing.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub show: Option<Show>,
}

impl Message for ShowState {
    const T: &'static str = "show_state";
}

/// A sender asks the TV to change what it shows (PROTOCOL.md 4b, 4o; protocol/schema/media_cmd.json).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaCmd {
    #[serde(rename = "do", deserialize_with = "lenient_or_default")]
    pub do_: String,
    /// seek: seconds from the start.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub pos: Option<f64>,
    /// skip: seconds, negative backwards.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub by: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub rate: Option<f64>,
    /// audio, sub: the track's id; Some(None), null, turns subtitles off.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "nullable")]
    pub id: Option<Option<String>>,
}

impl Message for MediaCmd {
    const T: &'static str = "media_cmd";
}

/// What a mirroring sender's capture shows now (sender_stats.json's `capture`): the whole screen, drawn.
pub const CAPTURE_SCREEN: &str = "screen";
/// One app or window is shared and it is not on the sender's screen: nothing new is drawn.
pub const CAPTURE_APP_HIDDEN: &str = "app_hidden";
/// The sender's screen is off, asleep or locked.
pub const CAPTURE_SCREEN_OFF: &str = "screen_off";

/// A number of zero or more; a negative one or one of the wrong type reads as absent.
fn not_negative<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    Ok(lenient::<D, f64>(d)?.filter(|n| *n >= 0.0))
}

/// `capture`: one of the three the schema names; another reads as absent (PROTOCOL.md 4, "When sound comes and no
/// picture").
fn capture<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(lenient::<D, String>(d)?
        .filter(|c| [CAPTURE_SCREEN, CAPTURE_APP_HIDDEN, CAPTURE_SCREEN_OFF].contains(&c.as_str())))
}

/// The mirroring sender's own figures, once a second (PROTOCOL.md 4; protocol/schema/sender_stats.json).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SenderStats {
    /// The control connection's round trip; Some(None), null, before the first pong.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "nullable")]
    pub rtt_ms: Option<Option<f64>>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "not_negative"
    )]
    pub host_ms: Option<f64>,
    /// Video frames sent in the last second; 0 when the encoder made none.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "not_negative"
    )]
    pub fps: Option<f64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "not_negative"
    )]
    pub mbps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub encoder: Option<String>,
    /// WxH as encoded; another form reads as absent.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "size")]
    pub res: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub virtual_monitor: Option<bool>,
    /// `screen`, `app_hidden` or `screen_off` ([`CAPTURE_SCREEN`]...); None when the sender does not say.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "capture")]
    pub capture: Option<String>,
}

/// `res`: digits, x, digits.
fn size<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(lenient::<D, String>(d)?.filter(|r| {
        r.split_once('x').is_some_and(|(w, h)| {
            !w.is_empty()
                && !h.is_empty()
                && w.bytes().all(|b| b.is_ascii_digit())
                && h.bytes().all(|b| b.is_ascii_digit())
        })
    }))
}

impl Message for SenderStats {
    const T: &'static str = "sender_stats";
}

impl Welcome {
    /// `hw.display`, or an empty one.
    pub fn display(&self) -> Display {
        self.hw
            .as_ref()
            .and_then(|h| h.display.clone())
            .unwrap_or_default()
    }

    /// `hw.play.video[mime]`: what cast media of that codec plays at here.
    pub fn play(&self, mime: &str) -> Option<&PlayCodec> {
        self.hw.as_ref()?.play.as_ref()?.video.as_ref()?.get(mime)
    }

    /// `hw.video[mime]`.
    pub fn video_decoder(&self, mime: &str) -> Option<&VideoDecoder> {
        self.hw.as_ref()?.video.as_ref()?.get(mime)
    }
}

/// "WxH" or "WxH@Hz" as its width and height, as PROTOCOL.md 5 reads sizes and modes (`current`, `output`, a
/// decoder's `max`): the rate optional and not read, `x` or `X` between, both sides whole numbers above 0; anything
/// else is None.
pub fn size_of(mode: &str) -> Option<(u32, u32)> {
    let (w, h) = mode.split('@').next()?.split_once(['x', 'X'])?;
    let side = |t: &str| {
        (!t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()))
            .then(|| t.parse::<u32>().ok())
            .flatten()
            .filter(|&n| n > 0)
    };
    Some((side(w)?, side(h)?))
}

/// The welcome's `camera` (PROTOCOL.md 4q): a phone or tablet that gives its camera and microphone to a paired
/// computer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Camera {
    #[serde(deserialize_with = "lenient_or_default")]
    pub v: u32,
    /// Its cameras; empty: the microphone alone.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_list"
    )]
    pub lenses: Option<Vec<Lens>>,
    /// The video MIME types it encodes, best first.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_list"
    )]
    pub video: Option<Vec<String>>,
    /// The formats its microphone's sound is sent in, best first; none: no microphone.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_list"
    )]
    pub audio: Option<Vec<String>>,
}

/// One camera of a phone (the welcome's `camera.lenses`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lens {
    #[serde(deserialize_with = "lenient_or_default")]
    pub id: String,
    /// "front", "back" or "external".
    #[serde(deserialize_with = "lenient_or_default")]
    pub facing: String,
    /// The largest picture it is sent at, "WxH".
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub max: Option<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_list"
    )]
    pub fps: Option<Vec<u32>>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub torch: Option<bool>,
    /// The largest zoom, 1 = none.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub zoom: Option<f64>,
}

/// A computer asking a phone for its camera, its microphone or both (PROTOCOL.md 4q;
/// protocol/schema/camera_start.json): the computer receives, so the ports and the key are its own.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraStart {
    /// Left out: the microphone alone.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub video: Option<CameraWant>,
    /// Left out: the camera alone.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub audio: Option<CameraSound>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub video_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub audio_port: Option<u16>,
    #[serde(deserialize_with = "lenient_or_default")]
    pub crypt: String,
    /// 16 random bytes, base64.
    #[serde(deserialize_with = "lenient_or_default")]
    pub key: String,
}

impl Message for CameraStart {
    const T: &'static str = "camera_start";
}

/// The picture a `camera_start` asks for.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraWant {
    /// A lens's id, or "front", "back", "external".
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub lens: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub fps: Option<u32>,
    /// What the computer decodes, best first.
    #[serde(deserialize_with = "lenient_or_default")]
    pub codecs: Vec<String>,
}

/// The sound a `camera_start` asks for.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraSound {
    #[serde(deserialize_with = "lenient_or_default")]
    pub codecs: Vec<String>,
}

/// A phone telling the computer how its camera_start stands (PROTOCOL.md 4q; protocol/schema/camera_state.json).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraState {
    /// "asking", "on" or "off".
    #[serde(deserialize_with = "lenient_or_default")]
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub video: Option<CameraVideo>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub audio: Option<CameraAudio>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub remembered: Option<bool>,
}

impl Message for CameraState {
    const T: &'static str = "camera_state";
}

/// The picture as a phone sends it (`camera_state` on).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraVideo {
    #[serde(deserialize_with = "lenient_or_default")]
    pub codec: String,
    #[serde(deserialize_with = "lenient_or_default")]
    pub width: u32,
    #[serde(deserialize_with = "lenient_or_default")]
    pub height: u32,
    #[serde(deserialize_with = "lenient_or_default")]
    pub fps: u32,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub lens: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub facing: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub torch: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub zoom: Option<f64>,
    /// Degrees the frames are to be turned clockwise to stand upright.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub rotation: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub mirrored: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub encoder: Option<String>,
}

/// The microphone's sound as a phone sends it (`camera_state` on).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraAudio {
    #[serde(deserialize_with = "lenient_or_default")]
    pub codec: String,
    #[serde(deserialize_with = "lenient_or_default")]
    pub rate: u32,
    #[serde(deserialize_with = "lenient_or_default")]
    pub channels: u32,
    #[serde(deserialize_with = "lenient_or_default")]
    pub frame_ms: f64,
}

/// A computer changing the camera it was given (PROTOCOL.md 4q; protocol/schema/camera_set.json).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraSet {
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub lens: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub torch: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub zoom: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub fps: Option<u32>,
}

impl Message for CameraSet {
    const T: &'static str = "camera_set";
}

#[cfg(test)]
mod tests;
