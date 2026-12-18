//! Session numbers every sender picks the same way: the codec, the frame size and the bitrate.

use serde_json::Value;

pub const WIDTH: u32 = 1920;
pub const HEIGHT: u32 = 1080;
pub const FPS: u32 = 60;
pub const VIDEO_KBPS: u32 = 20_000; // at 1920x1080; other sizes scale, see `kbps_for`
pub const AUDIO_BPS: u32 = 128_000;
pub const AUDIO_FRAME_MS: u32 = 5;
const UHD: (u32, u32) = (3840, 2160);

/// Video bitrate for a frame size: grows with the square root of the pixel count (4K gets twice
/// the 1080p rate, not four times: Wi-Fi and TV decoders choke on 80 Mbit/s), never below 1080p's.
pub fn kbps_for(w: u32, h: u32) -> u32 {
    let ratio = (w as f64 * h as f64) / (WIDTH as f64 * HEIGHT as f64);
    (VIDEO_KBPS as f64 * ratio.sqrt()).max(VIDEO_KBPS as f64) as u32
}

/// `WxH`, even (4:2:0 chroma), within what encoders and receivers take. Read as every size of the protocol is
/// (crate::msg::size_of, PROTOCOL.md 5), with blanks around it allowed for a size a person typed.
pub fn parse_size(s: &str) -> Option<(u32, u32)> {
    let (w, h) = crate::msg::size_of(s.trim())?;
    (w >= 64 && h >= 64 && w <= 8192 && h <= 8192).then_some((w & !1, h & !1))
}

/// Frame size of a session. `LUCH_SIZE` unset: 1920x1080 as before. `auto`: what the receiver announced
/// as `max` in its welcome (e.g. a 4K TV). `WxH`: that size, never larger than the receiver's `max`.
pub fn session_size(env: Option<&str>, receiver_max: Option<&str>) -> (u32, u32) {
    let max = receiver_max.and_then(parse_size);
    match env.map(str::trim) {
        None | Some("") => (WIDTH, HEIGHT),
        // A receiver's announced max can be more than its decoder takes (a Google TV Streamer says 4096x2304 and
        // drops a 4096x2304@60 HEVC session), so `auto` stops at UHD.
        Some("auto") => max
            .map(|(w, h)| (w.min(UHD.0), h.min(UHD.1)))
            .unwrap_or((WIDTH, HEIGHT)),
        Some(v) => match (parse_size(v), max) {
            (Some((w, h)), Some((mw, mh))) => (w.min(mw), h.min(mh)),
            (Some(size), None) => size,
            _ => (WIDTH, HEIGHT),
        },
    }
}

pub const AVC: &str = "video/avc";
pub const HEVC: &str = "video/hevc";
/// AV1 under Android's MediaCodec name, as every receiver announces it.
pub const AV1: &str = "video/av01";
/// The codecs a sender picks from, the one that carries a picture in the least data first: the order ties go by.
pub const CODECS: [&str; 3] = [AV1, HEVC, AVC];
/// Decode times this close to the fastest count as just as fast (the bench's own noise is about half of it).
const TIE_MS: f64 = 1.0;
/// A codec whose slow frames (p95) are this much worse than the steadiest one's stutters: it does not count as tied.
const P95_TIE_MS: f64 = 2.0;

/// The MIME type of a codec a person names ("avc", "h264", "hevc", "h265", "av1"), None for automatic or unknown.
pub fn codec_mime(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "avc" | "h264" | "h.264" | AVC => Some(AVC),
        "hevc" | "h265" | "h.265" | HEVC => Some(HEVC),
        "av1" | "av01" | AV1 => Some(AV1),
        _ => None,
    }
}

/// The receiver has a decoder for `mime` at all (its welcome's `decoders`).
pub fn decodes(welcome: &Value, mime: &str) -> bool {
    welcome["decoders"]
        .as_array()
        .is_some_and(|d| d.iter().any(|m| m.as_str() == Some(mime)))
}

/// The receiver decodes `mime` in hardware (PROTOCOL.md 5: `hw.video` lists hardware decoders; a desktop receiver
/// says `"hardware": false` for one that runs on the processor). A receiver without `hw.video` is an older Android
/// one, whose `decoders` are its hardware decoders.
pub fn hardware_decodes(welcome: &Value, mime: &str) -> bool {
    if !decodes(welcome, mime) {
        return false;
    }
    match welcome["hw"]["video"].as_object() {
        Some(v) => v
            .get(mime)
            .is_some_and(|c| c["hardware"].as_bool() != Some(false)),
        None => true,
    }
}

/// Whether a receiver can be shown a picture in `mime` without falling behind: H.264 always (every receiver takes
/// it), the others only with a hardware decoder.
pub fn shows(welcome: &Value, mime: &str) -> bool {
    mime == AVC || hardware_decodes(welcome, mime)
}

/// The codec for a session from the receiver's welcome, a person's choice ("avc", "hevc", "av1", or "" / "auto")
/// and what this sender can encode now (`encoders`, MIME types).
///
/// A person's choice wins when both ends can do it. Otherwise AV1 before HEVC before H.264 (less data for the same
/// picture), among the codecs this sender encodes and the receiver decodes in hardware, as long as the receiver's
/// bench says it decodes no slower: within 1 ms of the fastest, without its slow frames being 2 ms worse. A receiver
/// that measured nothing yet is taken at its word (`bench.prefer`), stepping down the order from there to what this
/// sender has; without even that, the same order from its top when it names its hardware decoders (`hw.video`: a TV
/// whose bench has not run yet, a computer that runs none), and H.264 for one that names none.
pub fn pick_codec(welcome: &Value, chosen: &str, encoders: &[&str]) -> &'static str {
    let can = |m: &str| encoders.contains(&m) && decodes(welcome, m);
    if let Some(m) = codec_mime(chosen).filter(|m| can(m)) {
        return m;
    }
    let auto: Vec<&'static str> = CODECS
        .into_iter()
        .filter(|m| can(m) && shows(welcome, m))
        .collect();
    let bench = &welcome["bench"];
    let measured: Vec<(&'static str, f64, Option<f64>)> = auto
        .iter()
        .filter_map(|m| Some((*m, bench[m]["ms"].as_f64()?, bench[m]["p95"].as_f64())))
        .collect();
    if !measured.is_empty() {
        let fastest = measured.iter().map(|c| c.1).fold(f64::INFINITY, f64::min);
        let steadiest = measured
            .iter()
            .filter_map(|c| c.2)
            .fold(f64::INFINITY, f64::min);
        let tied = measured.iter().find(|(_, ms, p95)| {
            *ms <= fastest + TIE_MS && p95.is_none_or(|p| p <= steadiest + P95_TIE_MS)
        });
        // Every one stutters more than another decodes slower: the quickest on average, then.
        let quickest = measured.iter().min_by(|a, b| a.1.total_cmp(&b.1));
        return tied.or(quickest).map_or(AVC, |c| c.0);
    }
    let from = bench["prefer"]
        .as_str()
        .and_then(|p| CODECS.iter().position(|m| *m == p))
        .unwrap_or(if welcome["hw"]["video"].is_object() {
            0
        } else {
            CODECS.len() - 1
        });
    CODECS[from..]
        .iter()
        .find(|m| auto.contains(m))
        .copied()
        .unwrap_or(AVC)
}

/// The codec of a group's one picture: `pick` (the target's own), or the next down the order that this sender
/// encodes and every member that shows the picture decodes in hardware, and not measurably slower than a codec further
/// down that it would take too (`members`: their welcomes); H.264 at worst.
pub fn group_codec(pick: &str, encoders: &[&str], members: &[&Value]) -> &'static str {
    let from = CODECS
        .iter()
        .position(|m| *m == pick)
        .unwrap_or(CODECS.len() - 1);
    let sent = |m: &str| m == AVC || encoders.contains(&m);
    let slower = |w: &Value, m: &str| {
        let at = |m: &str| Some((w["bench"][m]["ms"].as_f64()?, w["bench"][m]["p95"].as_f64()));
        let Some((ms, p95)) = at(m) else {
            return false;
        };
        CODECS
            .iter()
            .skip_while(|c| **c != m)
            .skip(1)
            .filter(|c| sent(c) && shows(w, c))
            .filter_map(|c| at(c))
            .any(|(other, other_p95)| {
                ms > other + TIE_MS
                    || matches!((p95, other_p95), (Some(a), Some(b)) if a > b + P95_TIE_MS)
            })
    };
    CODECS[from..]
        .iter()
        .find(|m| sent(m) && members.iter().all(|w| shows(w, m) && !slower(w, m)))
        .copied()
        .unwrap_or(AVC)
}

/// [`pick_codec`] for a sender that encodes H.264 and HEVC, as every sender did before AV1.
pub fn choose_codec<'a>(welcome: &'a Value, chosen: &str) -> &'a str {
    pick_codec(welcome, chosen, &[HEVC, AVC])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn codec_follows_choice_then_bench_then_the_receiver() {
        let w = json!({"decoders": ["video/avc", "video/hevc"],
            "bench": {"prefer": "video/avc", "video/avc": {"ms": 4.0}, "video/hevc": {"ms": 4.8}}});
        assert_eq!(choose_codec(&w, ""), "video/hevc", "within 1 ms");
        assert_eq!(choose_codec(&w, "avc"), "video/avc");
        let slow = json!({"decoders": ["video/avc", "video/hevc"],
            "bench": {"prefer": "video/avc", "video/avc": {"ms": 4.0}, "video/hevc": {"ms": 9.0}}});
        assert_eq!(choose_codec(&slow, ""), "video/avc");
        assert_eq!(choose_codec(&slow, "hevc"), "video/hevc");
        let no_hevc = json!({"decoders": ["video/avc"], "bench": {"prefer": "video/avc"}});
        assert_eq!(choose_codec(&no_hevc, "hevc"), "video/avc");
        assert_eq!(choose_codec(&Value::Null, ""), "video/avc");
    }

    const ALL: [&str; 3] = [AV1, HEVC, AVC];

    /// An Android TV's welcome: hardware decoders in `decoders` and `hw.video`, the bench per codec.
    fn tv(bench: Value) -> Value {
        json!({"decoders": [AVC, HEVC, AV1],
            "hw": {"video": {AVC: {"decoder": "c2.x.avc"}, HEVC: {"decoder": "c2.x.hevc"}, AV1: {"decoder": "c2.x.av1"}}},
            "bench": bench})
    }

    #[test]
    fn av1_wins_where_both_ends_have_it_and_it_decodes_as_fast() {
        let w = tv(json!({"prefer": HEVC,
            AVC: {"ms": 5.0, "p95": 6.0}, HEVC: {"ms": 4.6, "p95": 5.5}, AV1: {"ms": 5.3, "p95": 6.1}}));
        assert_eq!(pick_codec(&w, "", &ALL), AV1, "within 1 ms of HEVC");
        assert_eq!(pick_codec(&w, "auto", &ALL), AV1);
        assert_eq!(
            pick_codec(&w, "", &[HEVC, AVC]),
            HEVC,
            "no AV1 encoder here"
        );
        assert_eq!(pick_codec(&w, "", &[AVC]), AVC, "H.264 only");
    }

    #[test]
    fn a_slow_or_stuttering_av1_decoder_loses_to_hevc() {
        // Measured on a MStar projector: AV1 decodes in 15 ms with jerks.
        let slow = tv(json!({"prefer": HEVC,
            AVC: {"ms": 12.5, "p95": 14.0}, HEVC: {"ms": 9.3, "p95": 11.0}, AV1: {"ms": 15.0, "p95": 87.0}}));
        assert_eq!(pick_codec(&slow, "", &ALL), HEVC);
        let jerky = tv(json!({"prefer": AV1,
            AVC: {"ms": 6.0, "p95": 7.0}, HEVC: {"ms": 6.0, "p95": 7.0}, AV1: {"ms": 5.8, "p95": 30.0}}));
        assert_eq!(
            pick_codec(&jerky, "", &ALL),
            HEVC,
            "fast on average, but its slow frames stutter"
        );
        let all_jerky = tv(json!({AVC: {"ms": 9.0, "p95": 10.0}, AV1: {"ms": 4.0, "p95": 30.0}}));
        assert_eq!(
            pick_codec(&all_jerky, "", &ALL),
            AV1,
            "nothing ties: the quickest"
        );
    }

    #[test]
    fn real_receivers_benches() {
        // Read from the welcomes of a phone with a Tensor G5 and a MStar projector on 2026-11-29.
        let phone = tv(
            json!({"prefer": AV1, AVC: {"ms": 9.0, "p95": 11.8}, HEVC: {"ms": 7.7, "p95": 10.3},
            "video/x-vnd.on2.vp9": {"ms": 9.9, "p95": 12.2}, AV1: {"ms": 8.6, "p95": 9.9}}),
        );
        assert_eq!(pick_codec(&phone, "", &ALL), AV1);
        let projector = tv(
            json!({"prefer": HEVC, AVC: {"ms": 12.5, "p95": 15.3}, HEVC: {"ms": 9.0, "p95": 9.6},
            "video/x-vnd.on2.vp9": {"ms": 9.2, "p95": 10.1}, AV1: {"ms": 15.7, "p95": 86.7}}),
        );
        assert_eq!(pick_codec(&projector, "", &ALL), HEVC);
        assert_eq!(
            pick_codec(&projector, "", &[AV1, AVC]),
            AVC,
            "the portal path: no HEVC"
        );
        assert_eq!(group_codec(AV1, &ALL, &[&phone]), AV1);
        assert_eq!(
            group_codec(AV1, &ALL, &[&phone, &projector]),
            HEVC,
            "its AV1 decoder is slow"
        );
        assert_eq!(group_codec(AV1, &[AV1, AVC], &[&projector]), AVC);
    }

    #[test]
    fn a_persons_choice_wins_when_both_ends_can_do_it() {
        let w = tv(json!({AVC: {"ms": 4.0}, HEVC: {"ms": 9.0}, AV1: {"ms": 15.0}}));
        assert_eq!(pick_codec(&w, "av1", &ALL), AV1);
        assert_eq!(pick_codec(&w, "hevc", &ALL), HEVC);
        assert_eq!(
            pick_codec(&w, "av1", &[HEVC, AVC]),
            AVC,
            "cannot encode it: automatic"
        );
        let no_av1 = json!({"decoders": [AVC, HEVC], "bench": {AVC: {"ms": 4.0}}});
        assert_eq!(pick_codec(&no_av1, "av1", &ALL), AVC, "cannot decode it");
    }

    #[test]
    fn without_a_bench_the_receivers_word_counts_and_steps_down_to_what_is_here() {
        // A desktop receiver (luch-recv): no measurement, its prefer is the best codec its GPU decodes.
        let desk = json!({"decoders": [AVC, HEVC, AV1],
            "hw": {"video": {AVC: {"hardware": true}, HEVC: {"hardware": true}, AV1: {"hardware": true}}},
            "bench": {"prefer": AV1}});
        assert_eq!(pick_codec(&desk, "", &ALL), AV1);
        assert_eq!(pick_codec(&desk, "", &[HEVC, AVC]), HEVC);
        assert_eq!(pick_codec(&desk, "", &[AV1, AVC]), AV1);
        let hevc_first = json!({"decoders": [AVC, HEVC, AV1], "bench": {"prefer": HEVC}});
        assert_eq!(
            pick_codec(&hevc_first, "", &ALL),
            HEVC,
            "never above its word"
        );
        assert_eq!(
            pick_codec(&tv(Value::Null), "", &ALL),
            AV1,
            "bench not run yet: its hardware decoders, the best first"
        );
        assert_eq!(
            pick_codec(&tv(Value::Null), "", &[AVC, HEVC]),
            HEVC,
            "and the best this sender encodes"
        );
        assert_eq!(
            pick_codec(&json!({"decoders": [AVC, HEVC, AV1]}), "", &ALL),
            AVC,
            "one that names no hardware decoder and prefers nothing"
        );
        assert_eq!(pick_codec(&Value::Null, "", &ALL), AVC);
        let web = json!({"bench": {"prefer": AVC}});
        assert_eq!(pick_codec(&web, "", &ALL), AVC, "a browser");
    }

    #[test]
    fn software_decoders_are_not_picked_by_themselves() {
        // A desktop receiver whose AV1 and HEVC run on the processor (dav1d, libde265).
        let soft = json!({"decoders": [AVC, HEVC, AV1],
            "hw": {"video": {AVC: {"hardware": true}, HEVC: {"hardware": false}, AV1: {"hardware": false}}},
            "bench": {"prefer": AV1}});
        assert_eq!(pick_codec(&soft, "", &ALL), AVC);
        assert_eq!(
            pick_codec(&soft, "av1", &ALL),
            AV1,
            "asked for: it does decode"
        );
        assert!(!hardware_decodes(&soft, AV1));
        assert!(hardware_decodes(&soft, AVC));
        assert!(shows(&soft, AVC) && !shows(&soft, HEVC));
        // hw.video lists only hardware decoders on Android: one missing there is not hardware.
        let android = json!({"decoders": [AVC, AV1], "hw": {"video": {AVC: {}}}});
        assert!(!hardware_decodes(&android, AV1));
        // An older receiver without hw: its decoders are the hardware ones.
        assert!(hardware_decodes(&json!({"decoders": [AVC, AV1]}), AV1));
    }

    #[test]
    fn a_group_steps_down_to_what_every_member_shows() {
        let av1_tv = tv(Value::Null);
        let hevc_tv = json!({"decoders": [AVC, HEVC]});
        let avc_tv = json!({"decoders": [AVC]});
        assert_eq!(group_codec(AV1, &ALL, &[&av1_tv]), AV1);
        assert_eq!(group_codec(AV1, &ALL, &[&av1_tv, &hevc_tv]), HEVC);
        assert_eq!(
            group_codec(AV1, &[AV1, AVC], &[&hevc_tv]),
            AVC,
            "no HEVC encoder here"
        );
        assert_eq!(group_codec(AV1, &ALL, &[&hevc_tv, &avc_tv]), AVC);
        assert_eq!(
            group_codec(HEVC, &ALL, &[&av1_tv]),
            HEVC,
            "never above the pick"
        );
        assert_eq!(group_codec(AVC, &ALL, &[]), AVC);
    }

    #[test]
    fn codec_names_people_type() {
        assert_eq!(codec_mime("AV1"), Some(AV1));
        assert_eq!(codec_mime("h265"), Some(HEVC));
        assert_eq!(codec_mime("h264"), Some(AVC));
        assert_eq!(codec_mime("video/av01"), Some(AV1));
        assert_eq!(codec_mime("auto"), None);
        assert_eq!(codec_mime(""), None);
    }

    #[test]
    fn session_size_defaults_to_full_hd() {
        assert_eq!(session_size(None, Some("3840x2160")), (1920, 1080));
        assert_eq!(session_size(Some(""), None), (1920, 1080));
        assert_eq!(
            session_size(Some("nonsense"), Some("3840x2160")),
            (1920, 1080)
        );
    }

    #[test]
    fn session_size_auto_follows_the_receiver() {
        assert_eq!(session_size(Some("auto"), Some("3840x2160")), (3840, 2160));
        assert_eq!(session_size(Some("auto"), Some("4096x2304")), (3840, 2160)); // announced max above UHD
        assert_eq!(session_size(Some("auto"), Some("1280x720")), (1280, 720));
        assert_eq!(session_size(Some("auto"), None), (1920, 1080));
        assert_eq!(session_size(Some("auto"), Some("0x0")), (1920, 1080));
    }

    #[test]
    fn session_size_explicit_is_capped_by_the_receiver_and_even() {
        assert_eq!(
            session_size(Some("2560x1440"), Some("3840x2160")),
            (2560, 1440)
        );
        assert_eq!(
            session_size(Some("3840x2160"), Some("1920x1080")),
            (1920, 1080)
        );
        assert_eq!(session_size(Some("2561x1441"), None), (2560, 1440));
        assert_eq!(session_size(Some("99999x1080"), None), (1920, 1080));
    }

    #[test]
    fn bitrate_scales_with_pixels_but_not_below_1080p() {
        assert_eq!(kbps_for(1920, 1080), VIDEO_KBPS);
        assert_eq!(kbps_for(1280, 720), VIDEO_KBPS);
        assert_eq!(kbps_for(3840, 2160), VIDEO_KBPS * 2);
    }
}
