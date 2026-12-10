//! What a sender does with a file the TV cannot play as it is (PROTOCOL.md 4b, "What the TV cannot play"): the plan
//! from what is in the file (`Probe`, read by the platform's demuxer) and the receiver's welcome. The cheapest way
//! that plays: the file as it is, its streams in another container, its sound converted, or its picture re-encoded
//! in hardware at a size and rate the TV's decoders play. The same rule on every sender (luch-parity
//! spec/convert.json; the Mac's `Convert.plan` is a port of this one).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::session::{AV1, AVC, HEVC};

/// The container every conversion goes out in: an HLS playlist of fMP4 pieces the sender makes as they are asked for.
pub const HLS: &str = "application/vnd.apple.mpegurl";
pub const AAC: &str = "audio/mp4a-latm";
pub const AC3: &str = "audio/ac3";
/// Sizes by their short side, as hw.play rates them, largest first.
const LADDER: [(u32, u32); 5] = [
    (3840, 2160),
    (2560, 1440),
    (1920, 1080),
    (1280, 720),
    (854, 480),
];
/// Sound formats an fMP4 piece carries as they are (and every player reads there); any other is converted when the
/// container changes.
const MP4_SOUND: [&str; 8] = [
    AAC,
    AC3,
    "audio/eac3",
    "audio/mpeg",
    "audio/opus",
    "audio/flac",
    "audio/alac",
    "audio/eac3-joc",
];
/// Video an fMP4 piece carries as it is.
const MP4_VIDEO: [&str; 4] = [AVC, HEVC, AV1, "video/x-vnd.on2.vp9"];
/// The order a re-encoded picture's codec is chosen in: less data for the same picture first.
const ENCODE_ORDER: [&str; 3] = [AV1, HEVC, AVC];
/// Subtitle tracks of text, as Media3 names them (SubRip, ASS/SSA, MP4's timed text, WebVTT): offered beside a
/// converted film as HLS subtitle renditions of WebVTT.
pub const TEXT_SUBS: [&str; 4] = [
    "application/x-subrip",
    "text/x-ssa",
    "application/x-quicktime-tx3g",
    "text/vtt",
];
/// Subtitle tracks of pictures (PGS, DVD's VobSub, DVB): no HLS player reads them, so they go beside the film to a
/// receiver that shows them (its welcome's `sub_types`), else the one shown first is burnt into the picture when the
/// file marks it forced.
pub const IMAGE_SUBS: [&str; 3] = [
    "application/pgs",
    "application/vobsub",
    "application/dvbsubs",
];

/// What is in a file, as the platform's demuxer reads it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Probe {
    /// The container's MIME type: video/mp4, video/x-matroska, video/webm, video/mp2t, video/x-msvideo...
    pub container: String,
    /// Seconds; 0 when unknown.
    pub dur: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub v: Option<VideoTrack>,
    /// The sound tracks; the first is played unless the person chose another.
    pub a: Vec<SoundTrack>,
    /// The subtitle tracks, in the file's order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub s: Vec<SubTrack>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoTrack {
    /// The codec's MIME type as hw.play names it (video/avc, video/hevc, video/av01, video/x-vnd.on2.vp9) or any
    /// other (video/mpeg2, video/mp4v-es, video/wvc1...).
    pub codec: String,
    /// As hw.play names profiles: baseline, main, high, high10, high422 (H.264), main, main10, rext (HEVC, AV1),
    /// 0..3 (VP9); empty when unknown.
    pub profile: String,
    /// Bits per sample: 8, 10, 12.
    pub bits: u32,
    pub w: u32,
    pub h: u32,
    pub fps: f64,
    /// hdr10, hlg, dv5, dv8 (Dolby Vision profiles) or empty for SDR.
    pub hdr: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundTrack {
    /// The format's MIME type as Media3 names it: audio/mp4a-latm, audio/ac3, audio/eac3, audio/vnd.dts,
    /// audio/true-hd, audio/flac, audio/opus...
    pub codec: String,
    pub ch: u32,
}

/// A subtitle track, as the platform's demuxer reads it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubTrack {
    /// Its format's MIME type as Media3 names it: one of TEXT_SUBS or IMAGE_SUBS, or any other (left out).
    pub codec: String,
    /// Its language as the file tags it (ISO 639-2 or BCP 47); empty when none.
    pub lang: String,
    /// Its title; empty when none.
    pub title: String,
    /// The file marks it to be shown unless the person chose otherwise.
    pub default: bool,
    /// The file marks it forced: shown whatever the person chose (the lines in another language).
    pub forced: bool,
}

/// What this sender can encode a picture in, in hardware (MIME types), and which of those in 10 bits.
#[derive(Debug, Clone, Copy, Default)]
pub struct Encoders<'a> {
    pub hw: &'a [&'a str],
    pub ten_bit: &'a [&'a str],
}

/// How far a plan goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Way {
    /// The file as it is.
    Direct,
    /// Its streams copied into HLS.
    Remux,
    /// The picture copied, the sound converted.
    Sound,
    /// The picture re-encoded (the sound converted or copied).
    Video,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoOut {
    pub codec: String,
    pub w: u32,
    pub h: u32,
    pub fps: f64,
    /// 10 keeps HDR (the TV's screen shows it); 8 is SDR BT.709, tone-mapped from an HDR source.
    pub bits: u32,
    pub tone_map: bool,
    pub kbps: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundOut {
    pub codec: String,
    pub ch: u32,
    pub kbps: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub way: Way,
    /// Re-encoded picture; None copies it (or there is none).
    pub video: Option<VideoOut>,
    /// Converted sound; None copies it (or there is none).
    pub sound: Option<SoundOut>,
    /// Why it is not direct, in words for logs: "container video/x-msvideo", "sound audio/vnd.dts"...
    pub why: Vec<String>,
    /// The text subtitle tracks offered beside a conversion as HLS subtitle renditions (places in `Probe::s`); none
    /// for a file sent as it is, which keeps its own.
    #[serde(default)]
    pub subs: Vec<usize>,
    /// The picture subtitle track burnt into the re-encoded picture (its place in `Probe::s`): the one shown first,
    /// when it is of pictures and the file marks it forced (one marked default alone is left out), and the receiver
    /// does not show its format beside the film.
    #[serde(default)]
    pub burn: Option<usize>,
    /// The picture subtitle tracks served beside a conversion, each a Matroska file of that track alone (places in
    /// `Probe::s`): those of a format the receiver's welcome lists in `sub_types` (PROTOCOL.md 4b); none for a file
    /// sent as it is.
    #[serde(default)]
    pub pics: Vec<usize>,
}

/// The size class of a picture: the ladder's short side at or above its own (a 1920x800 film is a 1080 one).
fn class(w: u32, h: u32) -> Option<&'static str> {
    let (long, short) = (w.max(h), w.min(h));
    let names = ["2160", "1440", "1080", "720", "480"];
    let mut out = None;
    for (i, (lw, lh)) in LADDER.iter().enumerate() {
        if short <= *lh && long <= *lw {
            out = Some(names[i]);
        }
    }
    out
}

/// The step a source's rate needs: 23.976 is 24, 29.97 is 30, 59.94 is 60.
fn step(fps: f64) -> u32 {
    let f = if fps > 0.0 { fps } else { 30.0 };
    [24, 25, 30, 50, 60]
        .into_iter()
        .find(|s| f <= *s as f64 + 0.5)
        .unwrap_or(60)
}

/// The receiver's decoder for `codec` plays `w`x`h` at `fps`: hw.play's first decoder (a software one only where
/// there is no hardware one), by its rate for the size class; without hw.play, `decoders` lists it (H.264 by
/// default) and the size is within the welcome's `max`.
fn plays_size(welcome: &Value, codec: &str, w: u32, h: u32, fps: f64) -> bool {
    let play = &welcome["hw"]["play"]["video"];
    if play.is_object() {
        let Some(c) = play.get(codec) else {
            return false;
        };
        let Some(cl) = class(w, h) else {
            return false;
        };
        return c["fps"][cl].as_u64().unwrap_or(0) as u32 >= step(fps);
    }
    let listed = match welcome["decoders"].as_array() {
        Some(d) => d.iter().any(|m| m.as_str() == Some(codec)),
        None => codec == AVC,
    };
    let fits_max = match welcome["max"].as_str().and_then(size_of) {
        Some((mw, mh)) => w.max(h) <= mw.max(mh) && w.min(h) <= mw.min(mh),
        None => w.max(h) <= 1920 && w.min(h) <= 1080,
    };
    listed && fits_max
}

/// The video as it is plays: the codec and its size and rate, its profile when hw.play lists them, more than 8
/// bits only where the decoder says 10bit, and Dolby Vision profile 5 (no HDR10 base to fall back to) only on a TV
/// that decodes Dolby Vision.
fn video_plays(welcome: &Value, v: &VideoTrack) -> Result<(), String> {
    if !plays_size(welcome, &v.codec, v.w, v.h, v.fps) {
        return Err(format!("video {} {}x{}@{}", v.codec, v.w, v.h, step(v.fps)));
    }
    let c = &welcome["hw"]["play"]["video"][&v.codec];
    if !v.profile.is_empty() {
        if let Some(p) = c["profiles"].as_array() {
            if !p.is_empty() && !p.iter().any(|x| x.as_str() == Some(&v.profile)) {
                return Err(format!("profile {} of {}", v.profile, v.codec));
            }
        }
    }
    if v.bits > 8 && c.is_object() && c["10bit"] != true {
        return Err(format!("{} bits of {}", v.bits, v.codec));
    }
    if v.bits > 10 {
        return Err(format!("{} bits", v.bits));
    }
    if v.hdr == "dv5" && !lists(&welcome["decoders"], "video/dolby-vision") {
        return Err("Dolby Vision 5".into());
    }
    Ok(())
}

fn lists(v: &Value, s: &str) -> bool {
    v.as_array()
        .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(s)))
}

/// The sound format plays here: hw.play.audio lists it, or (an older receiver) hw.audio does; a receiver with
/// neither plays AAC and MP3, as every Android does.
pub fn sound_plays(welcome: &Value, codec: &str) -> bool {
    match welcome["hw"]["play"]["audio"].as_object() {
        // As the typed welcome reads it: an entry whose way is not one of the protocol's is none.
        Some(m) => m
            .get(codec)
            .and_then(|e| e["by"].as_str())
            .is_some_and(|b| crate::msg::PLAY_SOUND_BY.contains(&b)),
        None if welcome["hw"]["audio"].is_array() => lists(&welcome["hw"]["audio"], codec),
        None => codec == AAC || codec == "audio/mpeg",
    }
}

/// The receiver's player takes the container: `media_types` lists it (an older receiver without the list takes
/// MP4).
fn container_plays(welcome: &Value, container: &str) -> bool {
    match welcome["media_types"].as_array() {
        Some(_) => lists(&welcome["media_types"], container),
        None => container == "video/mp4",
    }
}

fn size_of(s: &str) -> Option<(u32, u32)> {
    let s = s.split('@').next()?;
    let (w, h) = s.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// The screen a re-encoded picture is sized for: the mode the TV shows (`hw.display.output`), else the size it
/// draws at (`current`), else 1920x1080.
fn screen(welcome: &Value) -> (u32, u32) {
    let d = &welcome["hw"]["display"];
    d["output"]
        .as_str()
        .and_then(size_of)
        .or_else(|| d["current"].as_str().and_then(size_of))
        .map(|(w, h)| (w.max(h), w.min(h)))
        .unwrap_or((1920, 1080))
}

/// `w`x`h` scaled down (never up) to fit `long`x`short` in its own shape, even sides.
fn fit(w: u32, h: u32, long: u32, short: u32) -> (u32, u32) {
    let (sl, ss) = (w.max(h) as u64, w.min(h) as u64);
    let (bl, bs) = (long as u64, short as u64);
    let (nl, ns) = if sl <= bl && ss <= bs {
        (sl, ss)
    } else if sl * bs >= ss * bl {
        (bl, ss * bl / sl)
    } else {
        (sl * bs / ss, bs)
    };
    let even = |x: u64| (x as u32).max(2) & !1;
    if w >= h {
        (even(nl), even(ns))
    } else {
        (even(ns), even(nl))
    }
}

/// Bit rate for a re-encoded picture: H.264 at 1080p30 takes 8 Mbit/s, more pixels take more, over 30 fps half as
/// much again; HEVC needs 0.6 of that and AV1 0.5.
fn kbps(codec: &str, w: u32, h: u32, fps: f64) -> u32 {
    let px = (w as f64 * h as f64) / (1920.0 * 1080.0);
    let rate = if fps > 30.5 { 1.5 } else { 1.0 };
    let codec_k = match codec {
        AV1 => 0.5,
        HEVC => 0.6,
        _ => 1.0,
    };
    ((8000.0 * px * rate * codec_k) as u32).clamp(1500, 40000) / 100 * 100
}

/// The re-encoded picture: for each codec this sender encodes in hardware (AV1, HEVC, H.264), the biggest size, no
/// bigger than the source and the TV's screen, that the TV's decoder plays at the source's rate, stepping down the
/// ladder; at the smallest a rate over 30 halves. The biggest picture wins, then the codec order. 10 bits and HDR
/// only when the source has them, the decoder says 10bit, the screen shows that HDR and the encoder does 10 bits of
/// the codec; else SDR, tone-mapped from HDR. A hardware encoder goes before the processor's H.264 (at most
/// 1920x1080) whatever the size; with nothing that fits, H.264 720p.
fn video_out(welcome: &Value, v: &VideoTrack, enc: &Encoders, avoid: Option<&str>) -> VideoOut {
    let (sl, ss) = screen(welcome);
    let start = fit(v.w.max(2), v.h.max(2), sl, ss);
    let src_fps = if v.fps > 0.0 { v.fps } else { 30.0 };
    let mut best: Option<((bool, u64, usize), VideoOut)> = None;
    for (rank, codec) in ENCODE_ORDER.iter().enumerate() {
        let hw = enc.hw.contains(codec);
        if !(hw || *codec == AVC) || avoid == Some(*codec) {
            continue;
        }
        let mut sizes = vec![start];
        for (lw, lh) in LADDER {
            let f = fit(start.0, start.1, lw, lh);
            if f.0 * f.1 < start.0 * start.1 && !sizes.contains(&f) {
                sizes.push(f);
            }
        }
        let mut found = None;
        'size: for fps in [src_fps, if src_fps > 30.5 { src_fps / 2.0 } else { 0.0 }] {
            if fps <= 0.0 {
                continue;
            }
            for (w, h) in &sizes {
                if plays_size(welcome, codec, *w, *h, fps) {
                    found = Some((*w, *h, fps));
                    break 'size;
                }
            }
        }
        // H.264 on the processor: at most 1920x1080, as luchd's mirror never raises it.
        let found = match found {
            Some((w, h, f)) if !hw => {
                let (w, h) = fit(w, h, 1920, 1080);
                Some((w, h, f))
            }
            f => f,
        };
        let Some((w, h, fps)) = found else { continue };
        let c = &welcome["hw"]["play"]["video"][*codec];
        let shows = !v.hdr.is_empty()
            && v.hdr != "dv5"
            && lists(&welcome["hw"]["display"]["hdr"], hdr_shown(&v.hdr));
        let ten = v.bits > 8 && c["10bit"] == true && enc.ten_bit.contains(codec) && hw;
        let bits = if ten && (shows || v.hdr.is_empty()) {
            10
        } else {
            8
        };
        let out = VideoOut {
            codec: codec.to_string(),
            w,
            h,
            fps: (fps * 1000.0).round() / 1000.0,
            bits,
            tone_map: !v.hdr.is_empty() && bits == 8,
            kbps: kbps(codec, w, h, fps),
        };
        // A hardware encoder first, then the biggest picture, then the codec order.
        let key = (hw, w as u64 * h as u64, ENCODE_ORDER.len() - rank);
        if best.as_ref().is_none_or(|(k, _)| key > *k) {
            best = Some((key, out));
        }
    }
    best.map(|b| b.1).unwrap_or_else(|| {
        let (w, h) = fit(start.0, start.1, 1280, 720);
        VideoOut {
            codec: AVC.into(),
            w,
            h,
            fps: src_fps.min(30.0),
            bits: 8,
            tone_map: !v.hdr.is_empty(),
            kbps: kbps(AVC, w, h, 30.0),
        }
    })
}

/// The name display.hdr gives the transfer a source's HDR is in.
fn hdr_shown(hdr: &str) -> &str {
    match hdr {
        "hlg" => "hlg",
        "dv8" => "hdr10",
        h => h,
    }
}

/// The converted sound: AC-3 5.1 for a TV that plays AC-3 and a source of more than two channels, else AAC stereo.
fn sound_out(welcome: &Value, a: &SoundTrack) -> SoundOut {
    if a.ch > 2 && sound_plays(welcome, AC3) {
        SoundOut {
            codec: AC3.into(),
            ch: 6,
            kbps: 640,
        }
    } else {
        SoundOut {
            codec: AAC.into(),
            ch: 2,
            kbps: 192,
        }
    }
}

/// The plan for `probe` on the receiver of `welcome`, playing sound track `track` (0 the first).
pub fn plan(welcome: &Value, probe: &Probe, track: usize, enc: &Encoders) -> Plan {
    plan_inner(welcome, probe, track, enc, None)
}

/// The plan after the receiver said it cannot decode `failed` (its `format.codec`): the picture re-encoded, in
/// another codec than the one that failed where one fits.
pub fn plan_after_failure(
    welcome: &Value,
    probe: &Probe,
    track: usize,
    enc: &Encoders,
    failed: &str,
) -> Plan {
    plan_inner(welcome, probe, track, enc, Some(failed))
}

fn plan_inner(
    welcome: &Value,
    probe: &Probe,
    track: usize,
    enc: &Encoders,
    failed: Option<&str>,
) -> Plan {
    let mut why = Vec::new();
    let container_ok = container_plays(welcome, &probe.container);
    if !container_ok {
        why.push(format!("container {}", probe.container));
    }
    let video_ok = match &probe.v {
        None => true,
        Some(_) if failed.is_some() => {
            why.push(format!("cannot decode {}", failed.unwrap_or_default()));
            false
        }
        Some(v) => match video_plays(welcome, v) {
            Ok(()) => true,
            Err(e) => {
                why.push(e);
                false
            }
        },
    };
    let a = probe.a.get(track).or(probe.a.first());
    let sound_ok = a.is_none_or(|a| sound_plays(welcome, &a.codec));
    if let (false, Some(a)) = (sound_ok, a) {
        why.push(format!("sound {}", a.codec));
    }
    // A conversion goes out as HLS: a receiver whose player does not list it (or that lists nothing, as before
    // media_types) gets the file as it is, as it did before conversions.
    if (container_ok && video_ok && sound_ok) || !lists(&welcome["media_types"], HLS) {
        if !container_ok || !video_ok || !sound_ok {
            why.push("no HLS to convert to".into());
        }
        return Plan {
            way: Way::Direct,
            video: None,
            sound: None,
            why,
            subs: Vec::new(),
            burn: None,
            pics: Vec::new(),
        };
    }
    // Leaving the container: what fMP4 does not carry is converted too.
    let video_ok = video_ok
        && probe
            .v
            .as_ref()
            .is_none_or(|v| MP4_VIDEO.contains(&v.codec.as_str()));
    let sound_ok = sound_ok && a.is_none_or(|a| MP4_SOUND.contains(&a.codec.as_str()));
    let sound = (!sound_ok)
        .then(|| a.map(|a| sound_out(welcome, a)))
        .flatten();
    // Picture subtitle tracks of a format the receiver shows (its welcome's sub_types) go beside the film as they
    // are, nothing burnt in.
    let beside = |k: usize| {
        probe.v.is_some()
            && IMAGE_SUBS.contains(&probe.s[k].codec.as_str())
            && lists(&welcome["sub_types"], &probe.s[k].codec)
    };
    let pics: Vec<usize> = (0..probe.s.len()).filter(|k| beside(*k)).collect();
    // Else the subtitle track shown first, when it is of pictures and the file marks it forced, is burnt into the
    // picture: re-encoded even where it could have been copied. One marked default alone is left out, the picture
    // untouched.
    let burn = shown_sub(probe).filter(|k| {
        probe.v.is_some()
            && probe.s[*k].forced
            && IMAGE_SUBS.contains(&probe.s[*k].codec.as_str())
            && !beside(*k)
    });
    if let Some(k) = burn {
        why.push(format!(
            "subtitles {} burnt in (the picture re-encoded)",
            probe.s[k].codec
        ));
    }
    let video = match &probe.v {
        Some(v) if !video_ok || burn.is_some() => Some(video_out(welcome, v, enc, failed)),
        _ => None,
    };
    let subs = (0..probe.s.len())
        .filter(|k| TEXT_SUBS.contains(&probe.s[*k].codec.as_str()))
        .collect();
    let way = if video.is_some() {
        Way::Video
    } else if sound.is_some() {
        Way::Sound
    } else {
        Way::Remux
    };
    Plan {
        way,
        video,
        sound,
        why,
        subs,
        burn,
        pics,
    }
}

/// The subtitle track shown first (its place in `probe.s`): the first the file marks forced, else the first it marks
/// default, else none.
pub fn shown_sub(probe: &Probe) -> Option<usize> {
    let s = &probe.s;
    (0..s.len())
        .find(|k| s[*k].forced)
        .or_else(|| (0..s.len()).find(|k| s[*k].default))
}

/// A hardware decoder to `w`x`h` at 60 frames a second, in every size class up to it, as hw.play says it; `ten`:
/// it decodes 10 bits too.
fn decoder(w: u32, h: u32, ten: bool) -> Value {
    let mut fps = serde_json::Map::new();
    let names = ["2160", "1440", "1080", "720", "480"];
    for (i, (lw, lh)) in LADDER.iter().enumerate() {
        if *lw <= w && *lh <= h {
            fps.insert(names[i].into(), Value::from(60));
        }
    }
    let mut d = serde_json::json!({"decoder": "", "hw": true, "max": format!("{w}x{h}"), "max_fps": 60, "fps": fps});
    if ten {
        d["10bit"] = Value::Bool(true);
    }
    d
}

/// A DLNA sink's MIME type as the protocol names it: the other names renderers use for HLS, Matroska, AVI, AC-3,
/// FLAC and WAV.
fn sink_mime(m: &str) -> String {
    let m = m.to_ascii_lowercase();
    match m.as_str() {
        "application/x-mpegurl" | "audio/x-mpegurl" | "audio/mpegurl" => HLS.into(),
        "video/x-mkv" | "video/mkv" => "video/x-matroska".into(),
        "video/avi" | "video/x-avi" => "video/x-msvideo".into(),
        "audio/x-ac3" | "audio/vnd.dolby.dd-raw" => AC3.into(),
        "audio/x-flac" => "audio/flac".into(),
        "audio/x-wav" => "audio/wav".into(),
        _ => m,
    }
}

/// The word `w` stands alone in `s` (an "HD" model, not "UHD" or "HDR").
fn has_word(s: &str, w: &str) -> bool {
    s.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|x| x == w)
}

/// The RFC 6381 names of the tracks in an fMP4 init segment (what a converted playlist's pieces hold), in its order:
/// `avc1.64001F`, `hvc1.2.4.L153.B0`, `av01.0.08M.10`, `vp09.00.31.08`, `mp4a.40.2`, `ac-3`, `ec-3`, `Opus`, `fLaC`,
/// `alac`. A master playlist's CODECS says them, which a Cast receiver reads (PROTOCOL.md 4b, "Cast, AirPlay and DLNA
/// TVs"). None at all when a track cannot be named (an entry of another kind, a box that does not parse): a CODECS
/// without one of its tracks would tell the receiver the variant has no picture, or no sound.
pub fn init_codecs(init: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    match walk(init, &mut out) {
        Some(()) => out,
        None => Vec::new(),
    }
}

/// The boxes in `d`, as (type, body).
fn boxes(d: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i.saturating_add(8) <= d.len() {
        let size = u32::from_be_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]) as usize;
        let kind = [d[i + 4], d[i + 5], d[i + 6], d[i + 7]];
        let (head, size) = match size {
            0 => (8, d.len() - i),
            1 if i + 16 <= d.len() => {
                let mut b = [0u8; 8];
                b.copy_from_slice(&d[i + 8..i + 16]);
                (16, u64::from_be_bytes(b) as usize)
            }
            s => (8, s),
        };
        if size < head || i.checked_add(size).is_none_or(|end| end > d.len()) {
            break;
        }
        out.push((kind, &d[i + head..i + size]));
        i += size;
    }
    out
}

/// The tracks' names into `out`; None when one cannot be named.
fn walk(d: &[u8], out: &mut Vec<String>) -> Option<()> {
    for (kind, body) in boxes(d) {
        match &kind {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => walk(body, out)?,
            // Its version and flags, its count, then the sample entries.
            b"stsd" => {
                for (entry, e) in boxes(body.get(8..)?) {
                    out.push(entry_codec(&entry, e)?);
                }
            }
            _ => {}
        }
    }
    Some(())
}

/// A sample entry's name, from its configuration box where the name carries the profile and level.
fn entry_codec(kind: &[u8; 4], e: &[u8]) -> Option<String> {
    let tag = std::str::from_utf8(kind).ok()?;
    // A visual sample entry's fields take 78 bytes before its boxes; a sound one's 28.
    let child = |skip: usize, want: &[u8; 4]| -> Option<&[u8]> {
        boxes(e.get(skip..)?)
            .into_iter()
            .find(|(k, _)| k == want)
            .map(|(_, b)| b)
    };
    match kind {
        b"avc1" | b"avc3" => {
            let c = child(78, b"avcC")?;
            Some(format!(
                "{tag}.{:02X}{:02X}{:02X}",
                c.get(1)?,
                c.get(2)?,
                c.get(3)?
            ))
        }
        b"hvc1" | b"hev1" => {
            let c = child(78, b"hvcC")?;
            let b1 = *c.get(1)?;
            let space = ["", "A", "B", "C"][(b1 >> 6) as usize];
            let compat =
                u32::from_be_bytes([*c.get(2)?, *c.get(3)?, *c.get(4)?, *c.get(5)?]).reverse_bits();
            let tier = if b1 & 0x20 != 0 { 'H' } else { 'L' };
            let mut s = format!("{tag}.{space}{}.{compat:X}.{tier}{}", b1 & 0x1f, c.get(12)?);
            let mut cons: Vec<u8> = c.get(6..12)?.to_vec();
            while cons.last() == Some(&0) {
                cons.pop();
            }
            for b in cons {
                s.push_str(&format!(".{b:X}"));
            }
            Some(s)
        }
        b"av01" => {
            let c = child(78, b"av1C")?;
            let (b1, b2) = (*c.get(1)?, *c.get(2)?);
            let depth = match (b2 & 0x40 != 0, b2 & 0x20 != 0) {
                (true, true) => 12,
                (true, false) => 10,
                _ => 8,
            };
            let tier = if b2 & 0x80 != 0 { 'H' } else { 'M' };
            Some(format!(
                "av01.{}.{:02}{tier}.{depth:02}",
                b1 >> 5,
                b1 & 0x1f
            ))
        }
        b"vp09" => {
            // A FullBox: version and flags, then profile, level, and the bit depth in the next byte's top 4 bits.
            let c = child(78, b"vpcC")?;
            Some(format!(
                "vp09.{:02}.{:02}.{:02}",
                c.get(4)?,
                c.get(5)?,
                c.get(6)? >> 4
            ))
        }
        b"mp4a" => {
            let esds = child(28, b"esds")?;
            // Version and flags, then the descriptors: the decoder config (4) has the object type, its specific
            // info (5) the audio object type in its first 5 bits.
            let d = esds.get(4..)?;
            let (oti, aot) = esds_types(d)?;
            // The audio object type is said for MPEG-4 audio (0x40) only.
            Some(match aot {
                Some(a) if oti == 0x40 => format!("mp4a.{oti:X}.{a}"),
                _ => format!("mp4a.{oti:X}"),
            })
        }
        // By their sample entries' codes, as RFC 6381 and HLS name them.
        b"ac-3" | b"ec-3" | b"Opus" | b"fLaC" | b"alac" => Some(tag.to_string()),
        _ => None,
    }
}

/// The object type and the audio object type in an ES descriptor's (`d`) decoder config.
fn esds_types(d: &[u8]) -> Option<(u8, Option<u8>)> {
    // A descriptor: its tag, its length in up to 4 bytes of 7 bits, its body.
    fn desc(d: &[u8]) -> Option<(u8, &[u8], &[u8])> {
        let tag = *d.first()?;
        let (mut len, mut i) = (0usize, 1usize);
        loop {
            let b = *d.get(i)?;
            len = (len << 7) | (b & 0x7f) as usize;
            i += 1;
            if b & 0x80 == 0 || i > 4 {
                break;
            }
        }
        let body = d.get(i..i + len)?;
        Some((tag, body, &d[i + len..]))
    }
    let (tag, es, _) = desc(d)?;
    if tag != 3 {
        return None;
    }
    // ES_ID, then its flags and what they say follows.
    let flags = *es.get(2)?;
    let mut i = 3;
    if flags & 0x80 != 0 {
        i += 2;
    }
    if flags & 0x40 != 0 {
        i += 1 + *es.get(i)? as usize;
    }
    if flags & 0x20 != 0 {
        i += 2;
    }
    let (tag, dc, _) = desc(es.get(i..)?)?;
    if tag != 4 {
        return None;
    }
    let oti = *dc.first()?;
    // The object type, stream type, buffer size, max and average rates: 13 bytes, then the specific info.
    let aot = dc
        .get(13..)
        .and_then(desc)
        .filter(|(t, _, _)| *t == 5)
        .and_then(|(_, dsi, _)| {
            // 5 bits; 31 says 32 more than the 6 bits after them (xHE-AAC: 42).
            let a = dsi.first()? >> 3;
            if a == 31 {
                Some(32 + ((dsi.first()? & 0x07) << 3 | dsi.get(1)? >> 5))
            } else {
                Some(a)
            }
        });
    Some((oti, aot))
}

/// A sound track of a converted file offered as an HLS audio rendition (EXT-X-MEDIA) beside the picture: what a
/// player lists to choose from, and its own media playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioAlt {
    /// Its title, else its language, else "Sound N" (N from 1).
    pub name: String,
    /// Its language as the file tags it (ISO 639-2 or BCP 47); empty when none.
    pub lang: String,
    pub channels: u32,
    /// Its media playlist, relative to the master playlist.
    pub uri: String,
    /// The one played unless another is chosen.
    pub default: bool,
}

/// The name a rendition is listed under: `title`, else `lang`, else "Sound `n`"; a quoted string's value, so no
/// double quote or line break in it.
pub fn alt_name(title: &str, lang: &str, n: usize) -> String {
    rendition_name(title, lang, &format!("Sound {n}"))
}

/// The name a subtitle rendition is listed under: `title`, else `lang`, else "Subtitles `n`"; as alt_name.
pub fn sub_name(title: &str, lang: &str, n: usize) -> String {
    rendition_name(title, lang, &format!("Subtitles {n}"))
}

fn rendition_name(title: &str, lang: &str, none: &str) -> String {
    let name = [title, lang]
        .iter()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
        .unwrap_or(none);
    name.chars()
        .map(|c| match c {
            '"' => '\'',
            '\r' | '\n' => ' ',
            c => c,
        })
        .collect()
}

/// Each sound track's rendition of a converted film (`plan` with that track chosen): None copies it. A track the TV
/// plays as it is but an fMP4 piece does not carry goes as AAC; and when the renditions would not all be of one codec
/// (a player takes one audio group as one codec), every one not AAC goes as AAC stereo.
pub fn rendition_sounds(welcome: &Value, probe: &Probe, enc: &Encoders) -> Vec<Option<SoundOut>> {
    let aac = || SoundOut {
        codec: AAC.to_string(),
        ch: 2,
        kbps: 192,
    };
    let mut out: Vec<Option<SoundOut>> = (0..probe.a.len())
        .map(|k| {
            let p = plan(welcome, probe, k, enc);
            let carried = MP4_SOUND.contains(&probe.a[k].codec.as_str());
            if p.way == Way::Direct && !carried {
                Some(aac())
            } else {
                p.sound
            }
        })
        .collect();
    let codec = |k: usize, s: &Option<SoundOut>| {
        s.as_ref()
            .map_or(probe.a[k].codec.clone(), |s| s.codec.clone())
    };
    let mut codecs: Vec<String> = out.iter().enumerate().map(|(k, s)| codec(k, s)).collect();
    codecs.sort();
    codecs.dedup();
    if codecs.len() > 1 {
        for (k, s) in out.iter_mut().enumerate() {
            if codec(k, s) != AAC {
                *s = Some(aac());
            }
        }
    }
    out
}

/// A master playlist whose one variant, `video` (the picture alone), takes its sound from `alts`, each its own media
/// playlist (EXT-X-MEDIA, TYPE=AUDIO, GROUP-ID "a"): every sound track of the file to choose from. `codecs`: the
/// picture's and each distinct sound's RFC 6381 names. With no `alts`, master_playlist.
pub fn master_playlist_alts(
    video: &str,
    codecs: &[String],
    bandwidth: u64,
    size: Option<(u32, u32)>,
    alts: &[AudioAlt],
) -> String {
    master_playlist_subs(video, codecs, bandwidth, size, alts, &[])
}

/// A text subtitle track of a converted film offered as an HLS subtitle rendition (EXT-X-MEDIA, TYPE=SUBTITLES):
/// one WebVTT piece of the whole film.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubAlt {
    /// Its title, else its language, else "Subtitles N" (N from 1).
    pub name: String,
    /// Its language as the file tags it; empty when none.
    pub lang: String,
    /// Its media playlist, relative to the master playlist.
    pub uri: String,
    /// The one shown first (`shown_sub`).
    pub default: bool,
    /// The file marks it forced.
    pub forced: bool,
}

/// A language tag is letters, digits and hyphens: any other is left out of a rendition.
fn lang_attr(lang: &str) -> String {
    let tag = !lang.is_empty() && lang.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if tag {
        format!("LANGUAGE=\"{lang}\",")
    } else {
        String::new()
    }
}

/// Every name in a group its own (RFC 8216 4.3.4.1.1): a repeated one gets its place, "eng (2)".
fn unique_names<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (k, n) in names.enumerate() {
        let name = if out.iter().any(|o| o == n) {
            format!("{n} ({})", k + 1)
        } else {
            n.to_string()
        };
        out.push(name);
    }
    out
}

/// master_playlist_alts with the text subtitle tracks too, each a rendition of group "s" (EXT-X-MEDIA,
/// TYPE=SUBTITLES) the variant names. With no `alts`, the variant is `video` with its sound (the media playlist);
/// with neither, master_playlist.
pub fn master_playlist_subs(
    video: &str,
    codecs: &[String],
    bandwidth: u64,
    size: Option<(u32, u32)>,
    alts: &[AudioAlt],
    subs: &[SubAlt],
) -> String {
    if alts.is_empty() && subs.is_empty() {
        return master_playlist(video, codecs, bandwidth, size);
    }
    let yes = |b: bool| if b { "YES" } else { "NO" };
    let mut out = String::from("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n");
    let names = unique_names(alts.iter().map(|a| a.name.as_str()));
    for (a, name) in alts.iter().zip(names) {
        out.push_str(&format!(
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"{name}\",{}DEFAULT={},AUTOSELECT=YES,CHANNELS=\"{}\",URI=\"{}\"\n",
            lang_attr(&a.lang),
            yes(a.default),
            a.channels,
            a.uri
        ));
    }
    let names = unique_names(subs.iter().map(|s| s.name.as_str()));
    for (s, name) in subs.iter().zip(names) {
        // FORCED only where it is YES (RFC 8216 4.3.4.1: absent is NO).
        let forced = if s.forced { "FORCED=YES," } else { "" };
        out.push_str(&format!(
            "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"s\",NAME=\"{name}\",{}DEFAULT={},AUTOSELECT=YES,{forced}URI=\"{}\"\n",
            lang_attr(&s.lang),
            yes(s.default),
            s.uri
        ));
    }
    let mut inf = format!("BANDWIDTH={bandwidth}");
    if !codecs.is_empty() {
        inf.push_str(&format!(",CODECS=\"{}\"", codecs.join(",")));
    }
    if let Some((w, h)) = size {
        inf.push_str(&format!(",RESOLUTION={w}x{h}"));
    }
    if !alts.is_empty() {
        inf.push_str(",AUDIO=\"a\"");
    }
    if !subs.is_empty() {
        inf.push_str(",SUBTITLES=\"s\"");
    }
    out.push_str(&format!("#EXT-X-STREAM-INF:{inf}\n{video}\n"));
    out
}

/// A subtitle rendition's media playlist: one WebVTT piece, `0.vtt`, of the whole film (`dur` seconds).
pub fn subs_playlist(dur: f64) -> String {
    let dur = dur.max(0.1);
    format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:{}\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXTINF:{dur:.3},\n0.vtt\n#EXT-X-ENDLIST\n",
        dur.ceil() as u64
    )
}

/// A master playlist of one variant, `media` (the media playlist's name, relative), with its CODECS, its BANDWIDTH
/// in bits a second and its RESOLUTION when it has a picture.
pub fn master_playlist(
    media: &str,
    codecs: &[String],
    bandwidth: u64,
    size: Option<(u32, u32)>,
) -> String {
    let mut inf = format!("BANDWIDTH={bandwidth}");
    if !codecs.is_empty() {
        inf.push_str(&format!(",CODECS=\"{}\"", codecs.join(",")));
    }
    if let Some((w, h)) = size {
        inf.push_str(&format!(",RESOLUTION={w}x{h}"));
    }
    format!("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-STREAM-INF:{inf}\n{media}\n")
}

/// What a Google Cast, AirPlay or DLNA TV plays, as a Luch receiver's welcome would say it (PROTOCOL.md 4b, "Cast,
/// AirPlay and DLNA TVs"), for `plan`: `way` is "cast", "airplay" or "dlna", `model` the model it announces, `sink`
/// a DLNA renderer's GetProtocolInfo sink. Only what such a TV surely does not play is converted: a model not known
/// to stop short is taken to play HEVC to 4K in 10 bits, as it would have been sent before.
pub fn tv_welcome(way: &str, model: &str, sink: &[String]) -> Value {
    use serde_json::json;
    let (hd, hd10, uhd10) = (
        decoder(1920, 1080, false),
        decoder(1920, 1080, true),
        decoder(3840, 2160, true),
    );
    let (types, video, sound, pass): (Vec<String>, Value, Vec<&str>, Vec<&str>) = match way {
        "cast" => {
            // H.264 stops at 1080p on every Cast device (level 4.2); an "HD" one decodes nothing past 1080p.
            let big = if has_word(model, "HD") { &hd10 } else { &uhd10 };
            (
                [
                    "video/mp4",
                    "video/webm",
                    "video/ogg",
                    "audio/mpeg",
                    "audio/mp4",
                    "audio/aac",
                    "audio/flac",
                    "audio/ogg",
                    "audio/wav",
                    HLS,
                ]
                .map(String::from)
                .to_vec(),
                json!({AVC: hd, "video/x-vnd.on2.vp8": hd, HEVC: big, "video/x-vnd.on2.vp9": big}),
                vec![
                    AAC,
                    "audio/mpeg",
                    "audio/opus",
                    "audio/vorbis",
                    "audio/flac",
                    "audio/raw",
                ],
                vec![AC3, "audio/eac3"],
            )
        }
        "airplay" => {
            let gen = model
                .strip_prefix("AppleTV")
                .and_then(|r| r.split(',').next())
                .and_then(|n| n.parse::<u32>().ok());
            // An Apple TV before the 4K (AppleTV5,3 and older): H.264 to 1080p only.
            let v = match gen {
                Some(n) if n < 6 => json!({AVC: hd}),
                _ => json!({AVC: uhd10, HEVC: uhd10}),
            };
            (
                [
                    "video/mp4",
                    "video/quicktime",
                    "audio/mpeg",
                    "audio/mp4",
                    "audio/aac",
                    "audio/wav",
                    HLS,
                ]
                .map(String::from)
                .to_vec(),
                v,
                vec![AAC, "audio/alac", "audio/mpeg", "audio/raw"],
                vec![AC3, "audio/eac3"],
            )
        }
        _ => {
            let mut types: Vec<String> = Vec::new();
            for p in sink {
                let f: Vec<&str> = p.split(':').collect();
                if f.len() < 3 || f[0] != "http-get" || f[2].is_empty() || f[2] == "*" {
                    continue;
                }
                let m = sink_mime(f[2]);
                if !types.contains(&m) {
                    types.push(m);
                }
            }
            let mut sound = vec![AAC, "audio/mpeg"];
            for c in [AC3, "audio/eac3"] {
                if types.iter().any(|m| m == c) {
                    sound.push(c);
                }
            }
            (types, json!({AVC: uhd10, HEVC: uhd10}), sound, vec![])
        }
    };
    let mut audio = serde_json::Map::new();
    for c in sound {
        audio.insert(c.into(), json!({"by": "decoder"}));
    }
    for c in pass {
        audio.insert(c.into(), json!({"by": "passthrough"}));
    }
    // Its screen: the biggest its decoders play (none says more), HDR where they decode 10 bits at 4K.
    let uhd = video
        .as_object()
        .is_some_and(|v| v.values().any(|d| d["max"] == "3840x2160"));
    let display = if uhd {
        json!({"output": "3840x2160@60", "hdr": ["hdr10", "hlg"]})
    } else {
        json!({"output": "1920x1080@60"})
    };
    json!({"media_types": types, "hw": {"display": display, "play": {"v": 1, "video": video, "audio": audio}}})
}

#[cfg(test)]
mod tests {

    #[test]
    fn cast_airplay_and_dlna_tvs_are_planned_for_as_their_models_play() {
        let file = |codec: &str, bits: u32, w: u32, h: u32, sound: &str, ch: u32| Probe {
            container: "video/x-matroska".into(),
            dur: 60.0,
            v: Some(VideoTrack {
                codec: codec.into(),
                profile: String::new(),
                bits,
                w,
                h,
                fps: 24.0,
                hdr: String::new(),
            }),
            a: vec![SoundTrack {
                codec: sound.into(),
                ch,
            }],
            s: Vec::new(),
        };
        let hevc_4k = file(HEVC, 10, 3840, 2160, "audio/vnd.dts", 6);
        let enc = Encoders {
            hw: &[HEVC, AVC],
            ten_bit: &[HEVC],
        };
        // A Chromecast, whichever: HEVC 10-bit 4K as it is (it went as it is before), only the container and the
        // DTS changed; DTS 5.1 goes as AC-3, passed through.
        let p = plan(&tv_welcome("cast", "Chromecast", &[]), &hevc_4k, 0, &enc);
        assert_eq!(p.way, Way::Sound);
        assert_eq!(p.sound.unwrap().codec, AC3);
        // An HD one stops at 1080p ("HD" as a word: a "UHD" model does not).
        let p = plan(&tv_welcome("cast", "Chromecast HD", &[]), &hevc_4k, 0, &enc);
        assert_eq!(p.video.map(|v| (v.w, v.h)), Some((1920, 1080)));
        assert_eq!(
            plan(&tv_welcome("cast", "BRAVIA UHD", &[]), &hevc_4k, 0, &enc).way,
            Way::Sound
        );
        // H.264 past 1080p on Cast: re-encoded, in HEVC at 4K.
        let avc_4k = file(AVC, 8, 3840, 2160, AAC, 2);
        let v = plan(
            &tv_welcome("cast", "Chromecast Ultra", &[]),
            &avc_4k,
            0,
            &enc,
        )
        .video
        .unwrap();
        assert_eq!((v.codec.as_str(), v.w, v.h), (HEVC, 3840, 2160));
        // A FLAC or WAV file plays on Cast as it is.
        let flac = Probe {
            container: "audio/flac".into(),
            dur: 60.0,
            v: None,
            a: vec![SoundTrack {
                codec: "audio/flac".into(),
                ch: 2,
            }],
            s: Vec::new(),
        };
        assert_eq!(
            plan(&tv_welcome("cast", "Chromecast", &[]), &flac, 0, &enc).way,
            Way::Direct
        );
        // An Apple TV 4K plays HEVC 4K; an Apple TV HD does not; a TV with AirPlay is taken to.
        assert_eq!(
            plan(
                &tv_welcome("airplay", "AppleTV11,1", &[]),
                &hevc_4k,
                0,
                &enc
            )
            .way,
            Way::Sound
        );
        assert_eq!(
            plan(&tv_welcome("airplay", "AppleTV5,3", &[]), &hevc_4k, 0, &enc).way,
            Way::Video
        );
        assert_eq!(
            plan(&tv_welcome("airplay", "BRAVIA 4K", &[]), &hevc_4k, 0, &enc).way,
            Way::Sound
        );
        // DLNA: what its sink lists (http-get only, its other names for HLS and AC-3); without HLS, as it is.
        let sink = |l: &[&str]| {
            l.iter()
                .map(|m| format!("http-get:*:{m}:DLNA.ORG_PN=X"))
                .collect::<Vec<_>>()
        };
        let w = tv_welcome("dlna", "", &sink(&["video/mp4", "video/x-mkv"]));
        assert_eq!(
            w["media_types"],
            serde_json::json!(["video/mp4", "video/x-matroska"])
        );
        assert_eq!(plan(&w, &hevc_4k, 0, &enc).way, Way::Direct);
        let mut l = sink(&["video/mp4", "application/x-mpegURL", "audio/x-ac3"]);
        l.push("rtsp-rtp-udp:*:video/x-msvideo:*".into());
        let w = tv_welcome("dlna", "", &l);
        assert_eq!(w["media_types"], serde_json::json!(["video/mp4", HLS, AC3]));
        let p = plan(&w, &hevc_4k, 0, &enc);
        assert_eq!(p.way, Way::Sound);
        assert_eq!(p.sound.unwrap().codec, AC3);
    }
    use super::*;
    use serde_json::json;

    fn tv_4k() -> Value {
        json!({"media_types": ["video/mp4", "video/x-matroska", "video/webm", HLS],
          "decoders": [AVC, HEVC],
          "hw": {"audio": ["audio/opus", "audio/pcm", AAC, AC3],
            "display": {"current": "1920x1080@60", "output": "3840x2160@60", "hdr": ["hdr10"]},
            "play": {"v": 1, "video": {
              AVC: {"decoder": "a", "hw": true, "max": "4096x2160", "max_fps": 30,
                    "fps": {"2160": 30, "1440": 60, "1080": 60, "720": 60, "480": 60}, "profiles": ["baseline", "main", "high"]},
              HEVC: {"decoder": "h", "hw": true, "max": "3840x2160", "max_fps": 60, "10bit": true,
                     "fps": {"2160": 60, "1440": 60, "1080": 60, "720": 60, "480": 60}, "profiles": ["main", "main10"]}},
              "audio": {AAC: {"by": "decoder"}, AC3: {"by": "passthrough"}}}}})
    }

    fn probe(container: &str, codec: &str, w: u32, h: u32, sound: &str) -> Probe {
        Probe {
            container: container.into(),
            dur: 60.0,
            v: Some(VideoTrack {
                codec: codec.into(),
                profile: String::new(),
                bits: 8,
                w,
                h,
                fps: 23.976,
                hdr: String::new(),
            }),
            a: vec![SoundTrack {
                codec: sound.into(),
                ch: 6,
            }],
            s: Vec::new(),
        }
    }

    const ENC: Encoders = Encoders {
        hw: &[HEVC, AVC],
        ten_bit: &[HEVC],
    };

    /// Each sound track's rendition: one codec in the group, AAC for all when they would differ; a track the TV
    /// plays but fMP4 does not carry, AAC.
    #[test]
    fn renditions_are_of_one_codec() {
        let mut p = probe("video/x-matroska", HEVC, 1920, 1080, AC3);
        p.a.push(SoundTrack {
            codec: AC3.into(),
            ch: 2,
        });
        assert_eq!(
            rendition_sounds(&tv_4k(), &p, &ENC),
            [None, None],
            "both AC-3: copied"
        );
        p.a[1].codec = AAC.into();
        let r = rendition_sounds(&tv_4k(), &p, &ENC);
        assert_eq!(
            r[0].as_ref().map(|s| (s.codec.as_str(), s.ch)),
            Some((AAC, 2))
        );
        assert_eq!(r[1], None, "the AAC one copied");
        p.a[1].codec = "audio/pcm".into();
        let r = rendition_sounds(&tv_4k(), &p, &ENC);
        assert!(
            r.iter().all(|s| s.as_ref().is_some_and(|s| s.codec == AAC)),
            "{r:?}"
        );
    }

    fn sub(codec: &str, lang: &str, default: bool, forced: bool) -> SubTrack {
        SubTrack {
            codec: codec.into(),
            lang: lang.into(),
            title: String::new(),
            default,
            forced,
        }
    }

    /// Text subtitle tracks go beside a conversion as renditions; a file sent as it is keeps its own.
    #[test]
    fn text_subtitles_are_offered_beside_a_conversion() {
        let mut p = probe("video/x-msvideo", AVC, 1280, 720, AC3);
        p.s = vec![
            sub("application/x-subrip", "eng", false, false),
            sub("application/pgs", "eng", false, false),
            sub("text/x-ssa", "rus", true, false),
            sub("application/x-ffmpeg-eia_608", "", false, false),
        ];
        let plan = plan(&tv_4k(), &p, 0, &ENC);
        assert_eq!(
            (plan.way, plan.video.is_none()),
            (Way::Remux, true),
            "{:?}",
            plan.why
        );
        assert_eq!(plan.subs, [0, 2], "the text tracks only");
        assert_eq!(plan.burn, None, "a picture track not shown first stays out");
        assert_eq!(shown_sub(&p), Some(2));
        p.container = "video/x-matroska".into();
        let direct = super::plan(&tv_4k(), &p, 0, &ENC);
        assert_eq!(
            (direct.way, direct.subs.len(), direct.burn),
            (Way::Direct, 0, None)
        );
    }

    /// The picture track shown first is burnt in when the file marks it forced (default alone is not enough), which
    /// re-encodes a picture that would have been copied, and says so; never when the file goes as it is.
    #[test]
    fn a_picture_track_shown_first_is_burnt_in() {
        let mut p = probe("video/x-msvideo", AVC, 1920, 1080, AC3);
        p.s = vec![
            sub("application/x-subrip", "eng", true, false),
            sub("application/pgs", "eng", false, true),
        ];
        let plan = plan(&tv_4k(), &p, 0, &ENC);
        assert_eq!(plan.way, Way::Video);
        assert_eq!(plan.burn, Some(1), "forced before default");
        let v = plan.video.unwrap();
        assert_eq!((v.codec.as_str(), v.w, v.h), (HEVC, 1920, 1080));
        assert!(
            plan.why
                .iter()
                .any(|w| w == "subtitles application/pgs burnt in (the picture re-encoded)"),
            "{:?}",
            plan.why
        );
        assert_eq!(plan.subs, [0], "the text track still offered");
        // Forced alone: a DVD's track burnt in too.
        p.s = vec![sub("application/vobsub", "", false, true)];
        assert_eq!(super::plan(&tv_4k(), &p, 0, &ENC).burn, Some(0));
        // Default, not forced: shown first, yet only a forced track is burnt in; left out, the picture copied.
        p.s = vec![
            sub("application/pgs", "eng", true, false),
            sub("application/x-subrip", "eng", false, false),
        ];
        assert_eq!(shown_sub(&p), Some(0));
        let copied = super::plan(&tv_4k(), &p, 0, &ENC);
        assert_eq!(
            (copied.way, copied.burn, copied.subs),
            (Way::Remux, None, vec![1])
        );
        assert!(
            !copied.why.iter().any(|w| w.contains("burnt in")),
            "{:?}",
            copied.why
        );
        // Not marked at all: left out, the picture copied.
        p.s = vec![sub("application/vobsub", "", false, false)];
        let copied = super::plan(&tv_4k(), &p, 0, &ENC);
        assert_eq!((copied.way, copied.burn), (Way::Remux, None));
        // The text track shown first: nothing burnt.
        p.s = vec![
            sub("text/vtt", "", true, false),
            sub("application/dvbsubs", "", true, false),
        ];
        assert_eq!(super::plan(&tv_4k(), &p, 0, &ENC).burn, None);
        // A file the TV plays as it is keeps its tracks, the picture one too.
        p.container = "video/x-matroska".into();
        p.s = vec![sub("application/pgs", "", true, true)];
        let direct = super::plan(&tv_4k(), &p, 0, &ENC);
        assert_eq!((direct.way, direct.burn), (Way::Direct, None));
        // Sound alone: no picture to burn into.
        p.container = "video/x-msvideo".into();
        p.v = None;
        assert_eq!(super::plan(&tv_4k(), &p, 0, &ENC).burn, None);
    }

    /// A receiver whose welcome lists picture subtitle formats (`sub_types`) gets those tracks beside the film, each a
    /// Matroska file, and nothing burnt in, the picture copied; a format it does not list is burnt in when forced, as
    /// for a TV that lists none (Cast, DLNA: their welcomes never do).
    #[test]
    fn picture_tracks_go_beside_the_film_to_a_receiver_that_shows_them() {
        let mut p = probe("video/x-msvideo", AVC, 1920, 1080, AC3);
        p.s = vec![
            sub("application/x-subrip", "eng", true, false),
            sub("application/pgs", "eng", false, true),
            sub("application/pgs", "rus", false, false),
            sub("application/x-ffmpeg-eia_608", "", false, false),
        ];
        let mut tv = tv_4k();
        tv["sub_types"] = json!([
            "application/pgs",
            "application/vobsub",
            "application/dvbsubs"
        ]);
        let plan = plan(&tv, &p, 0, &ENC);
        assert_eq!(
            (plan.way, plan.video.is_none(), plan.burn),
            (Way::Remux, true, None),
            "{:?}",
            plan.why
        );
        assert_eq!(plan.subs, [0]);
        assert_eq!(plan.pics, [1, 2]);
        assert!(
            !plan.why.iter().any(|w| w.contains("burnt in")),
            "{:?}",
            plan.why
        );
        // A TV that lists none: the forced one burnt in, none beside.
        let burnt = super::plan(&tv_4k(), &p, 0, &ENC);
        assert_eq!(
            (burnt.way, burnt.burn, burnt.pics.len()),
            (Way::Video, Some(1), 0)
        );
        // A forced track of a format it does not list: burnt in; the listed one still beside.
        p.s[1].codec = "application/dvbsubs".into();
        tv["sub_types"] = json!(["application/pgs"]);
        let mixed = super::plan(&tv, &p, 0, &ENC);
        assert_eq!(
            (mixed.burn, mixed.pics.as_slice()),
            (Some(1), &[2usize][..])
        );
        // A file it plays as it is keeps its tracks: none beside.
        p.container = "video/x-matroska".into();
        let direct = super::plan(&tv, &p, 0, &ENC);
        assert_eq!(
            (direct.way, direct.pics.len(), direct.burn),
            (Way::Direct, 0, None)
        );
        // Sound alone: no picture for them.
        p.container = "video/x-msvideo".into();
        p.v = None;
        assert!(super::plan(&tv, &p, 0, &ENC).pics.is_empty());
    }

    /// Subtitle renditions in the master playlist: named as sound ones are, forced said only where it is, the variant
    /// naming the group; with one sound track the variant is the media playlist itself.
    #[test]
    fn a_master_playlist_offers_the_subtitles() {
        let subs = [
            SubAlt {
                name: sub_name("", "eng", 1),
                lang: "eng".into(),
                uri: "s0/index.m3u8".into(),
                default: false,
                forced: false,
            },
            SubAlt {
                name: sub_name("Signs \"only\"", "eng", 2),
                lang: "eng".into(),
                uri: "s1/index.m3u8".into(),
                default: true,
                forced: true,
            },
            SubAlt {
                name: sub_name("", "", 3),
                lang: String::new(),
                uri: "s2/index.m3u8".into(),
                default: false,
                forced: false,
            },
        ];
        assert_eq!(
            master_playlist_subs(
                "index.m3u8",
                &["avc1.64001F".into(), "mp4a.40.2".into()],
                5_000_000,
                Some((1280, 720)),
                &[],
                &subs
            ),
            "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n\
             #EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"s\",NAME=\"eng\",LANGUAGE=\"eng\",DEFAULT=NO,AUTOSELECT=YES,URI=\"s0/index.m3u8\"\n\
             #EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"s\",NAME=\"Signs 'only'\",LANGUAGE=\"eng\",DEFAULT=YES,AUTOSELECT=YES,FORCED=YES,URI=\"s1/index.m3u8\"\n\
             #EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"s\",NAME=\"Subtitles 3\",DEFAULT=NO,AUTOSELECT=YES,URI=\"s2/index.m3u8\"\n\
             #EXT-X-STREAM-INF:BANDWIDTH=5000000,CODECS=\"avc1.64001F,mp4a.40.2\",RESOLUTION=1280x720,SUBTITLES=\"s\"\n\
             index.m3u8\n"
        );
        let alt = AudioAlt {
            name: alt_name("", "eng", 1),
            lang: "eng".into(),
            channels: 2,
            uri: "a0/index.m3u8".into(),
            default: true,
        };
        let m = master_playlist_subs(
            "v/index.m3u8",
            &[],
            1,
            None,
            &[alt.clone(), alt],
            &subs[..1],
        );
        assert!(
            m.ends_with(
                "#EXT-X-STREAM-INF:BANDWIDTH=1,AUDIO=\"a\",SUBTITLES=\"s\"\nv/index.m3u8\n"
            ),
            "{m}"
        );
        assert!(m.contains("NAME=\"eng (2)\""), "{m}");
        assert_eq!(
            master_playlist_subs("index.m3u8", &[], 1, None, &[], &[]),
            master_playlist("index.m3u8", &[], 1, None)
        );
        assert_eq!(
            subs_playlist(60.5),
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:61\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXTINF:60.500,\n0.vtt\n#EXT-X-ENDLIST\n"
        );
    }

    /// A probe of an older sender (no subtitle tracks) reads as none, and a plan without them says none.
    #[test]
    fn subtitles_are_optional_in_probe_and_plan() {
        let p: Probe = serde_json::from_value(json!({"container": "video/mp4", "a": []})).unwrap();
        assert!(p.s.is_empty());
        let p: Probe =
            serde_json::from_value(json!({"s": [{"codec": "application/pgs", "forced": true}]}))
                .unwrap();
        assert_eq!(p.s[0], sub("application/pgs", "", false, true));
        let plan: Plan = serde_json::from_value(
            json!({"way": "remux", "video": null, "sound": null, "why": []}),
        )
        .unwrap();
        assert_eq!((plan.subs.len(), plan.burn), (0, None));
    }

    #[test]
    fn plays_as_it_is() {
        let p = plan(
            &tv_4k(),
            &probe("video/x-matroska", HEVC, 3840, 2160, AC3),
            0,
            &ENC,
        );
        assert_eq!(p.way, Way::Direct, "{:?}", p.why);
    }

    #[test]
    fn container_only() {
        let p = plan(
            &tv_4k(),
            &probe("video/x-msvideo", AVC, 1280, 720, AC3),
            0,
            &ENC,
        );
        assert_eq!((p.way, p.video, p.sound), (Way::Remux, None, None));
    }

    #[test]
    fn dts_becomes_ac3_with_the_picture_copied() {
        let p = plan(
            &tv_4k(),
            &probe("video/x-matroska", HEVC, 1920, 1080, "audio/vnd.dts"),
            0,
            &ENC,
        );
        assert_eq!(p.way, Way::Sound);
        assert_eq!(p.sound.unwrap().codec, AC3);
        assert_eq!(p.why, ["sound audio/vnd.dts"]);
    }

    #[test]
    fn vp9_on_a_tv_without_it_is_hevc_at_the_screen() {
        let mut pr = probe(
            "video/webm",
            "video/x-vnd.on2.vp9",
            3840,
            2160,
            "audio/opus",
        );
        pr.v.as_mut().unwrap().fps = 60.0;
        let p = plan(&tv_4k(), &pr, 0, &ENC);
        assert_eq!(p.way, Way::Video);
        let v = p.video.unwrap();
        assert_eq!(
            (v.codec.as_str(), v.w, v.h, v.fps),
            (HEVC, 3840, 2160, 60.0)
        );
        assert_eq!(
            p.sound.unwrap().codec,
            AC3,
            "Opus 5.1 is not listed by this TV: AC-3, which it passes through"
        );
    }

    #[test]
    fn size_ladder_and_rate_halving() {
        // A TV whose only decoder is H.264 up to 1080p30.
        let w = json!({"media_types": [HLS, "video/mp4"], "hw": {"play": {"video": {AVC: {"decoder": "a",
            "hw": true, "max": "1920x1080", "max_fps": 30, "fps": {"1080": 30, "720": 60, "480": 60}}}}}});
        let mut pr = probe("video/mp4", HEVC, 3840, 2160, AAC);
        pr.v.as_mut().unwrap().fps = 60.0;
        let v = plan(&w, &pr, 0, &ENC).video.unwrap();
        assert_eq!((v.codec.as_str(), v.w, v.h, v.fps), (AVC, 1280, 720, 60.0));
    }

    #[test]
    fn hdr_kept_only_where_shown() {
        let mut pr = probe("video/mp4", "video/x-vnd.on2.vp9", 3840, 2160, AAC);
        let v = pr.v.as_mut().unwrap();
        v.bits = 10;
        v.hdr = "hdr10".into();
        let out = plan(&tv_4k(), &pr, 0, &ENC).video.unwrap();
        assert_eq!((out.bits, out.tone_map), (10, false));
        let mut sdr = tv_4k();
        sdr["hw"]["display"]["hdr"] = json!([]);
        let out = plan(&sdr, &pr, 0, &ENC).video.unwrap();
        assert_eq!((out.bits, out.tone_map), (8, true));
    }

    #[test]
    fn hi10p_is_re_encoded() {
        let mut pr = probe("video/x-matroska", AVC, 1920, 1080, AAC);
        pr.v.as_mut().unwrap().profile = "high10".into();
        pr.v.as_mut().unwrap().bits = 10;
        let p = plan(&tv_4k(), &pr, 0, &ENC);
        assert_eq!(p.way, Way::Video);
        assert_eq!(p.video.unwrap().codec, HEVC);
    }

    #[test]
    fn after_a_failure_another_codec() {
        let pr = probe("video/mp4", HEVC, 3840, 2160, AAC);
        let p = plan_after_failure(&tv_4k(), &pr, 0, &ENC, HEVC);
        assert_eq!(p.way, Way::Video);
        assert_eq!(p.video.unwrap().codec, AVC);
    }

    #[test]
    fn older_receiver_without_play() {
        let w = json!({"decoders": [AVC], "max": "1920x1080", "media_types": ["video/mp4", HLS]});
        assert_eq!(
            plan(&w, &probe("video/mp4", AVC, 1920, 1080, AAC), 0, &ENC).way,
            Way::Direct,
            "no hw.audio: AAC plays on every Android"
        );
        assert_eq!(
            plan(&w, &probe("video/mp4", AVC, 1920, 1080, AC3), 0, &ENC).way,
            Way::Sound
        );
        let w = json!({"decoders": [AVC], "max": "1920x1080", "hw": {"audio": [AAC]},
                       "media_types": ["video/mp4", HLS]});
        assert_eq!(
            plan(&w, &probe("video/mp4", AVC, 1920, 1080, AAC), 0, &ENC).way,
            Way::Direct
        );
        assert_eq!(
            plan(&w, &probe("video/mp4", HEVC, 1920, 1080, AAC), 0, &ENC).way,
            Way::Video
        );
    }

    /// A hw.play.audio entry whose way is not the protocol's is none, as the typed welcome reads it.
    #[test]
    fn a_sound_way_not_the_protocols_is_none() {
        let mut tv = tv_4k();
        tv["hw"]["play"]["audio"]["audio/vnd.dts"] = json!({"by": "software"});
        assert!(!sound_plays(&tv, "audio/vnd.dts"));
        tv["hw"]["play"]["audio"]["audio/vnd.dts"] = json!({"by": "ext"});
        assert!(sound_plays(&tv, "audio/vnd.dts"));
    }

    /// A receiver whose player takes no HLS (or says nothing of what it takes) gets the file as it is.
    #[test]
    fn no_hls_no_conversion() {
        let w = json!({"decoders": [AVC], "max": "1920x1080"});
        let p = plan(
            &w,
            &probe("video/x-matroska", HEVC, 1920, 1080, AC3),
            0,
            &ENC,
        );
        assert_eq!(p.way, Way::Direct);
        assert_eq!(
            p.why.last().map(String::as_str),
            Some("no HLS to convert to")
        );
        let mut tv = tv_4k();
        tv["media_types"] = json!(["video/mp4"]);
        assert_eq!(
            plan(
                &tv,
                &probe("video/mp4", "video/x-vnd.on2.vp9", 1920, 1080, AAC),
                0,
                &ENC
            )
            .way,
            Way::Direct
        );
    }

    #[test]
    fn fit_keeps_shape_and_even_sides() {
        assert_eq!(fit(3840, 1600, 1920, 1080), (1920, 800));
        assert_eq!(
            fit(1080, 1920, 1280, 720),
            (720, 1280),
            "the box is long x short"
        );
        assert_eq!(fit(640, 360, 1920, 1080), (640, 360));
        assert_eq!(class(1920, 800), Some("1080"));
        assert_eq!(class(7680, 4320), None);
        assert_eq!(step(23.976), 24);
        assert_eq!(step(59.94), 60);
    }

    /// A master playlist of one variant: its rate, codecs and size, then the media playlist; what is not an init piece
    /// names no codecs.
    #[test]
    fn a_master_playlist_lists_every_sound_track() {
        let alts = [
            AudioAlt {
                name: alt_name("Director's \"cut\"", "en", 1),
                lang: "en".into(),
                channels: 6,
                uri: "a0/index.m3u8".into(),
                default: true,
            },
            AudioAlt {
                name: alt_name("", "", 2),
                lang: String::new(),
                channels: 2,
                uri: "a1/index.m3u8".into(),
                default: false,
            },
        ];
        assert_eq!(
            master_playlist_alts(
                "v/index.m3u8",
                &["avc1.64001F".into(), "ac-3".into(), "mp4a.40.2".into()],
                9_000_000,
                Some((1920, 1080)),
                &alts
            ),
            "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n\
             #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"Director's 'cut'\",LANGUAGE=\"en\",DEFAULT=YES,AUTOSELECT=YES,CHANNELS=\"6\",URI=\"a0/index.m3u8\"\n\
             #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"Sound 2\",DEFAULT=NO,AUTOSELECT=YES,CHANNELS=\"2\",URI=\"a1/index.m3u8\"\n\
             #EXT-X-STREAM-INF:BANDWIDTH=9000000,CODECS=\"avc1.64001F,ac-3,mp4a.40.2\",RESOLUTION=1920x1080,AUDIO=\"a\"\n\
             v/index.m3u8\n"
        );
        assert_eq!(alt_name("", "fre", 1), "fre");
        // Names in a group are each its own; a language that is no tag is left out.
        let same = |lang: &str| AudioAlt {
            name: alt_name("", lang, 1),
            lang: lang.into(),
            channels: 2,
            uri: "a/index.m3u8".into(),
            default: false,
        };
        let m = master_playlist_alts(
            "v/index.m3u8",
            &[],
            1,
            None,
            &[same("rus"), same("rus"), same("x\"y")],
        );
        assert!(
            m.contains("NAME=\"rus\",LANGUAGE") && m.contains("NAME=\"rus (2)\",LANGUAGE"),
            "{m}"
        );
        assert!(m.contains("NAME=\"x'y\",DEFAULT"), "{m}");
        assert_eq!(
            master_playlist_alts("index.m3u8", &[], 1, None, &[]),
            master_playlist("index.m3u8", &[], 1, None)
        );
    }

    #[test]
    fn a_master_playlist_names_its_variant() {
        let m = master_playlist(
            "index.m3u8",
            &["hvc1.2.4.L153.B0".into(), "mp4a.40.2".into()],
            12_000_000,
            Some((3840, 2160)),
        );
        assert_eq!(
            m,
            "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n\
             #EXT-X-STREAM-INF:BANDWIDTH=12000000,CODECS=\"hvc1.2.4.L153.B0,mp4a.40.2\",RESOLUTION=3840x2160\n\
             index.m3u8\n"
        );
        assert!(master_playlist("index.m3u8", &[], 1, None).contains("BANDWIDTH=1\n"));
        assert!(init_codecs(b"not an init piece").is_empty());
        assert!(
            init_codecs(&[0, 0, 0, 200, b'm', b'o', b'o', b'v']).is_empty(),
            "a box longer than the data"
        );
        let mut huge = vec![0, 0, 0, 1, b'm', b'o', b'o', b'v'];
        huge.extend_from_slice(&u64::MAX.to_be_bytes());
        assert!(init_codecs(&huge).is_empty(), "a 64-bit size past the end");
    }

    fn mp4_box(t: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = ((8 + body.len()) as u32).to_be_bytes().to_vec();
        b.extend_from_slice(t);
        b.extend_from_slice(body);
        b
    }

    /// One track of each entry, as an init piece's moov holds them.
    fn init_of(entries: &[Vec<u8>]) -> Vec<u8> {
        let mut moov = Vec::new();
        for e in entries {
            let mut stsd = vec![0, 0, 0, 0, 0, 0, 0, 1];
            stsd.extend_from_slice(e);
            let stbl = mp4_box(b"stbl", &mp4_box(b"stsd", &stsd));
            moov.extend(mp4_box(
                b"trak",
                &mp4_box(b"mdia", &mp4_box(b"minf", &stbl)),
            ));
        }
        mp4_box(b"moov", &moov)
    }

    fn entry(t: &[u8; 4], fields: usize, kids: &[Vec<u8>]) -> Vec<u8> {
        let mut b = vec![0; fields];
        for k in kids {
            b.extend_from_slice(k);
        }
        mp4_box(t, &b)
    }

    /// VP9 by its vpcC; Opus and FLAC by their entries' own codes; xHE-AAC's escaped audio object type; and a track
    /// that cannot be named names none at all (spec/codecs.json in luch-parity).
    #[test]
    fn every_track_is_named_or_none_is() {
        let opus = entry(b"Opus", 28, &[mp4_box(b"dOps", &[0; 11])]);
        let flac = entry(b"fLaC", 28, &[mp4_box(b"dfLa", &[0; 42])]);
        let vpcc = mp4_box(b"vpcC", &[1, 0, 0, 0, 0, 31, 0x82, 1, 1, 1, 0, 0]);
        assert_eq!(
            init_codecs(&init_of(&[opus.clone(), flac])),
            ["Opus", "fLaC"]
        );
        assert_eq!(
            init_codecs(&init_of(&[entry(b"vp09", 78, &[vpcc]), opus.clone()])),
            ["vp09.00.31.08", "Opus"]
        );
        assert!(
            init_codecs(&init_of(&[entry(b"vp09", 78, &[]), opus])).is_empty(),
            "a picture that cannot be named: no CODECS rather than a sound-only one"
        );
        // ES descriptor (3): ES_ID, flags; decoder config (4): MPEG-4 audio, 12 more bytes; specific info (5).
        let mut es = vec![3, 22, 0, 1, 0, 4, 17, 0x40, 0x15];
        es.extend_from_slice(&[0; 11]);
        es.extend_from_slice(&[5, 2, 0xF9, 0x40]);
        let mut esds = vec![0, 0, 0, 0];
        esds.extend_from_slice(&es);
        let xhe = entry(b"mp4a", 28, &[mp4_box(b"esds", &esds)]);
        assert_eq!(init_codecs(&init_of(&[xhe])), ["mp4a.40.42"]);
    }
}
