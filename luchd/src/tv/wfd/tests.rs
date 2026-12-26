//! The Miracast source against real sinks' answers (golden M3s), its transport stream taken apart, and whole sessions
//! with the strict fake sink on localhost (fake_sink.rs).

use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc};

use super::fake_sink::{self, Do, FakeSink, Profile, Seen};
use super::proto::{self, Codec, Ours, Params, CBP, CHP};
use super::send::{Knobs, Sender};
use super::ts::{self, Mux, Rtp, VideoInfo};
use super::{mice::Mice, open, quirks, serve};
use crate::mirror::{Cmd, MediaSink};
use crate::tv;

// ---------- real sinks' M3 answers ----------

/// A Samsung HG50BU800 (Tizen 6.5), as sway-miracast's sink profile records it (sinks/samsung-tizen65-hg50bu800.md).
pub(crate) const SAMSUNG: &[(&str, &str)] = &[
    (
        "wfd_video_formats",
        "40 00 01 10 000001e3 0f3fffff 00000fff 00 0000 00c8 01 none none",
    ),
    ("wfd_audio_codecs", "LPCM 00000003 00, AAC 00000001 00"),
    ("wfd_content_protection", "HDCP2.1 port=9999"),
    (
        "wfd_uibc_capability",
        "input_category_list=GENERIC, HIDC; generic_cap_list=SingleTouch, MultiTouch; \
         hidc_cap_list=Keyboard/USB, Keyboard/BT, MultiTouch/USB;port=none",
    ),
    ("wfd_display_edid", "none"),
    ("wfd2_video_formats", "none"),
    ("wfd2_audio_codecs", "none"),
    ("microsoft_latency_management_capability", "supported"),
];
pub(crate) const SAMSUNG_AGENT: &str = "SVDTZ6_5/SEC-UIBC3";

/// An LG OLED55C21LA (C2), from fluxcast's tests: its R1 formats have no 1080p60, its R2 ones do. (Its sound list was
/// not recorded: LPCM, which every sink must take.)
pub(crate) const LG_C2: &[(&str, &str)] = &[
    (
        "wfd_video_formats",
        "40 00 01 10 000194FF 155575DF 00000555 00 0000 0000 1F none none",
    ),
    (
        "wfd2_video_formats",
        "20 01 01 0040 0000000F97FF 0001555575DF 000000000555 00 0000 0000 1F, \
         01 02 0040 0000000F97FF 0001555575DF 000000000555 00 0000 0000 1F, \
         01 20 0040 0000000F97FF 0001555575DF 000000000555 00 0000 0000 1F 00",
    ),
    ("wfd_audio_codecs", "LPCM 00000002 00"),
    ("wfd_content_protection", "none"),
];

/// A Roku TV, from rokast's tests: CBP and CHP in one tuple, against the spec's one bit.
pub(crate) const ROKU: &[(&str, &str)] = &[
    (
        "wfd_video_formats",
        "00 00 03 10 0001ffff 1fffffff 00000fff 00 0000 0000 11 none none",
    ),
    ("wfd_audio_codecs", "LPCM 00000003 00, AAC 0000000f 00"),
    ("wfd_content_protection", "none"),
];

/// MS-WFDPE section 3's M3 answer for latency management: what Microsoft's sinks say.
const MICROSOFT: &[(&str, &str)] = &[
    (
        "wfd_video_formats",
        "00 00 01 01 00000001 00000000 00000000 00 0000 0000 00 none none",
    ),
    ("wfd_audio_codecs", "LPCM 00000003 00"),
    ("microsoft_latency_management_capability", "supported"),
];

fn params(caps: &[(&str, &str)]) -> Params {
    Params(
        caps.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    )
}

pub(crate) fn h264_only() -> Ours {
    Ours {
        codecs: vec![Codec::H264],
        max: (1920, 1080),
        fps: 60,
        baseline_only: false,
        above_level: None,
        sound: proto::SoundChoice::Auto,
    }
}

fn choose(caps: &[(&str, &str)], ours: &Ours) -> Option<proto::Choice> {
    let p = params(caps);
    let r1 = p.get("wfd_video_formats").and_then(proto::video_formats);
    let r2 = p
        .get("wfd2_video_formats")
        .and_then(proto::wfd2_video_formats);
    proto::choose(r1.as_ref(), r2.as_ref(), ours)
}

#[test]
fn a_samsung_gets_full_hd_at_60_in_constrained_baseline() {
    let p = params(SAMSUNG);
    let vf = proto::video_formats(p.get("wfd_video_formats").unwrap()).unwrap();
    assert_eq!((vf.native, vf.formats.len()), (0x40, 1));
    assert_eq!((vf.formats[0].profiles, vf.formats[0].level), (CBP, 0x10));
    let c = choose(SAMSUNG, &h264_only()).unwrap();
    assert_eq!(
        (c.mode.to_string(), c.profile, c.level, c.r2),
        ("1920x1080p60".into(), CBP, 42, false)
    );
    assert_eq!(
        c.m4(),
        "00 00 01 10 00000100 00000000 00000000 00 0000 0000 00 none none"
    );
    assert!(proto::plays_lpcm(&proto::audio_codecs(
        p.get("wfd_audio_codecs").unwrap()
    )));
    assert!(proto::has_hdcp(p.get("wfd_content_protection").unwrap()));
    assert_eq!(
        proto::uibc_categories(p.get("wfd_uibc_capability").unwrap()),
        ["GENERIC", "HIDC"]
    );
    assert!(proto::wfd2_video_formats("none").is_none());
    let (q, rules) = quirks::of(&quirks::Sink {
        agent: SAMSUNG_AGENT.into(),
        name: "[TV] Samsung BU8000".into(),
        caps: p,
    });
    // Asked for its low latency mode in the first second, not only after a `wfd_sec_*` of its own.
    assert!(
        q.sec_low_latency && q.sec_unasked && q.sec_full_view && q.baseline_only && q.keepalive
    );
    assert_eq!(
        rules,
        [
            "samsung-sec",
            "samsung-agent",
            "samsung-cbp",
            "microsoft-latency"
        ]
    );
}

#[test]
fn an_lg_c2_gets_1080p60_through_its_r2_formats() {
    let c = choose(LG_C2, &h264_only()).unwrap();
    assert_eq!(
        (c.mode.to_string(), c.codec, c.profile, c.level, c.r2),
        ("1920x1080p60".into(), Codec::H264, CHP, 42, true)
    );
    assert_eq!(
        c.m4(),
        "00 01 02 0010 000000000100 000000000000 000000000000 00 0000 0000 00 00"
    );
    // Its R1 formats alone: the biggest 60 Hz mode is VESA's 1366x768.
    let r1_only: Vec<_> = LG_C2
        .iter()
        .filter(|(k, _)| !k.starts_with("wfd2"))
        .copied()
        .collect();
    let c = choose(&r1_only, &h264_only()).unwrap();
    assert_eq!(
        (c.mode.to_string(), c.mode.table, c.profile),
        ("1366x768p60".into(), proto::Table::Vesa, CBP)
    );
    assert_eq!(
        c.m4(),
        "00 00 01 10 00000000 00002000 00000000 00 0000 0000 00 none none"
    );
    // Its 4K modes are at 30 at most: nothing above 1080p60 even with H.265 and 4K allowed.
    let big = Ours {
        codecs: vec![Codec::H264, Codec::H265],
        max: (3840, 2160),
        ..h264_only()
    };
    assert_eq!(
        choose(LG_C2, &big).unwrap().mode.to_string(),
        "1920x1080p60"
    );
}

#[test]
fn a_roku_naming_two_profiles_in_one_tuple_gets_baseline() {
    let c = choose(ROKU, &h264_only()).unwrap();
    assert_eq!(
        (c.mode.to_string(), c.profile, c.level),
        ("1920x1080p60".into(), CBP, 42)
    );
    // 720p only when that is the most we send.
    let small = Ours {
        max: (1280, 720),
        ..h264_only()
    };
    assert_eq!(
        choose(ROKU, &small).unwrap().mode.to_string(),
        "1280x720p60"
    );
}

#[test]
fn microsofts_example_gets_the_one_mode_it_has_and_low_latency() {
    let c = choose(MICROSOFT, &h264_only()).unwrap();
    assert_eq!((c.mode.to_string(), c.level), ("640x480p60".into(), 31));
    assert_eq!(
        c.m4(),
        "00 00 01 01 00000001 00000000 00000000 00 0000 0000 00 none none"
    );
    let (q, rules) = quirks::of(&quirks::Sink {
        caps: params(MICROSOFT),
        ..Default::default()
    });
    assert!(q.ms_low_latency && q.keepalive);
    assert_eq!(rules, ["microsoft-latency"]);
    // The Wireless Display Adapter, by its name: no M16 (it ends the session on one).
    let (q, _) = quirks::of(&quirks::Sink {
        name: "Microsoft Wireless Display Adapter".into(),
        ..Default::default()
    });
    assert!(!q.keepalive);
}

/// A Huawei MateView 28's M3 (a user's report, 0.8.1): 1080p60 listed, with level 4.1, which ends at 1080p30.
pub(crate) const MATEVIEW: &[(&str, &str)] = &[
    (
        "wfd_video_formats",
        "38 01 01 08 000029E0 00000000 00000000 02 0000 0000 13 0780 0438",
    ),
    ("wfd_audio_codecs", "LPCM 00000003 02, AAC 00000003 00"),
    ("wfd_content_protection", "none"),
];

fn ladder(caps: &[(&str, &str)], ours: &Ours, failed: bool) -> Vec<String> {
    let p = params(caps);
    let r1 = p.get("wfd_video_formats").and_then(proto::video_formats);
    let r2 = p
        .get("wfd2_video_formats")
        .and_then(proto::wfd2_video_formats);
    proto::ladder(r1.as_ref(), r2.as_ref(), ours, failed)
        .iter()
        .map(|c| format!("{} {}", c.mode, c.level))
        .collect()
}

fn for_row(row: &str) -> Ours {
    Ours {
        above_level: Some(row.into()),
        ..h264_only()
    }
}

#[test]
fn a_mode_listed_above_the_sinks_level_goes_first_and_the_lower_ones_after() {
    let tv = for_row("ladder");
    let all = ["1920x1080p60 41", "1920x1080p30 40", "1280x720p60 32"];
    assert_eq!(ladder(MATEVIEW, &tv, false), all);
    assert_eq!(ladder(MATEVIEW, &tv, true), all[1..]);
    // Stills and files stay within the level.
    assert_eq!(ladder(MATEVIEW, &h264_only(), false), all[2..]);
    // The others start as before.
    assert_eq!(ladder(SAMSUNG, &tv, false)[0], "1920x1080p60 42",);
    assert_eq!(ladder(ROKU, &tv, false)[0], "1920x1080p60 42");
    assert_eq!(ladder(XGIMI_MOGO4, &tv, false)[0], "1920x1080p30 40");
    // A small adapter that lists everything beside level 3.1 is believed.
    let small = [(
        "wfd_video_formats",
        "00 00 01 01 0001ffff 00000000 00000000 00 0000 0000 00 none none",
    )];
    assert_eq!(ladder(&small, &tv, false)[0], "1280x720p30 31");
}

#[test]
fn the_sound_is_lpcm_unless_the_person_or_the_sink_wants_aac() {
    use proto::{sound, Sound, SoundChoice as C};
    let both = proto::audio_codecs("LPCM 00000003 02, AAC 00000003 00");
    let lpcm = proto::audio_codecs("LPCM 00000002 00");
    let aac = proto::audio_codecs("AAC 00000001 00");
    assert_eq!(sound(&both, C::Auto, false, true), Sound::Lpcm);
    assert_eq!(sound(&both, C::Auto, true, true), Sound::Aac);
    assert_eq!(sound(&both, C::Lpcm, true, true), Sound::Lpcm);
    assert_eq!(sound(&both, C::Aac, false, true), Sound::Aac);
    assert_eq!(sound(&both, C::Aac, true, false), Sound::Lpcm, "no encoder");
    assert_eq!(sound(&lpcm, C::Aac, true, true), Sound::Lpcm);
    assert_eq!(sound(&aac, C::Lpcm, false, true), Sound::Aac);
    assert_eq!(sound(&aac, C::Auto, false, false), Sound::None);
    let (q, rules) = quirks::of(&quirks::Sink {
        name: "MateView 28-1234".into(),
        caps: params(MATEVIEW),
        ..Default::default()
    });
    assert!(q.aac_first);
    assert_eq!(rules, ["mateview-aac"]);
}

#[tokio::test]
async fn a_sink_that_refuses_the_picture_above_its_level_gets_the_next_one() {
    let mut p = profile("", MATEVIEW);
    p.refuses_m4 = 1;
    let mut sink = FakeSink::start(p).await;
    let reach = Mice::new(sink.mice, "Linux Laptop").unwrap();
    let ours = for_row("refuses");
    let o = open(Box::new(reach), &ours, "MateView 28").await.unwrap();
    let mut asked = Vec::new();
    while asked.len() < 2 {
        if let Seen::M4(m) = sink.until(|s| matches!(s, Seen::M4(_))).await {
            asked.push(m.get("wfd_video_formats").unwrap().to_string());
            assert_eq!(m.get("wfd_audio_codecs"), Some(proto::AAC_48K));
        }
    }
    assert_eq!(
        asked,
        [
            "00 00 01 08 00000100 00000000 00000000 00 0000 0000 00 none none",
            "00 00 01 04 00000080 00000000 00000000 00 0000 0000 00 none none",
        ]
    );
    assert_eq!(o.neg.video.mode.to_string(), "1920x1080p30");
    assert!(crate::modes::keeps_level("refuses"));
}

#[tokio::test]
async fn a_sink_that_gives_up_on_the_picture_above_its_level_is_asked_lower_next_time() {
    let ours = for_row("gives-up");
    let mut p = profile("", MATEVIEW);
    p.closes_at_setup = true;
    let sink = FakeSink::start(p).await;
    let reach = Mice::new(sink.mice, "Linux Laptop").unwrap();
    let Err(e) = open(Box::new(reach), &ours, "Monitor").await else {
        panic!("it opened")
    };
    assert!(e.contains(super::rtsp::LOWER), "{e}");
    let sink = FakeSink::start(profile("", MATEVIEW)).await;
    let reach = Mice::new(sink.mice, "Linux Laptop").unwrap();
    let o = open(Box::new(reach), &ours, "Monitor").await.unwrap();
    assert_eq!(o.neg.video.mode.to_string(), "1920x1080p30");
}

/// A teardown as soon as pictures came is the picture's fault, one before any picture is not.
#[tokio::test]
async fn a_teardown_right_after_the_first_picture_above_the_level_is_noted() {
    for (row, picture) in [("tears-down", true), ("no-picture", false)] {
        let mut sink = FakeSink::start(profile("", MATEVIEW)).await;
        let reach = Mice::new(sink.mice, "Linux Laptop").unwrap();
        let o = open(Box::new(reach), &for_row(row), "Monitor")
            .await
            .unwrap();
        assert_eq!(o.neg.video.mode.to_string(), "1920x1080p60");
        sink.until(|s| *s == Seen::Playing).await;
        if picture {
            o.sender.video(&au(true, 100), true, 1_000_000);
        }
        let (_cmd_tx, cmd_rx) = mpsc::channel(8);
        let (ev_tx, _ev) = broadcast::channel(64);
        let session = tokio::spawn(serve(o, cmd_rx, ev_tx));
        sink.todo.send(Do::Teardown).unwrap();
        let why = session.await.unwrap();
        assert_eq!(super::ordinary_end(&why), !picture, "{why}");
        assert_eq!(crate::modes::keeps_level(row), picture);
    }
}

/// An XGIMI MoGo 4's M3 (seen live, over Wi-Fi Direct): 1080p30 and 720p30, and at 60 only the mandatory 640x480.
pub(crate) const XGIMI_MOGO4: &[(&str, &str)] = &[(
    "wfd_video_formats",
    "00 00 03 10 000000a1 00000000 00000000 00 0000 0000 00 none none",
)];

#[test]
fn a_sink_with_only_480p_at_60_gets_its_1080p30() {
    let c = choose(XGIMI_MOGO4, &h264_only()).unwrap();
    assert_eq!(
        (c.mode.to_string(), c.profile, c.level),
        ("1920x1080p30".into(), CBP, 40)
    );
    assert_eq!(
        c.m4(),
        "00 00 01 04 00000080 00000000 00000000 00 0000 0000 00 none none"
    );
    // At most 720p sent: 720p30 over 640x480p60.
    let small = Ours {
        max: (1280, 720),
        ..h264_only()
    };
    assert_eq!(
        choose(XGIMI_MOGO4, &small).unwrap().mode.to_string(),
        "1280x720p30"
    );
}

#[test]
fn sixty_frames_win_from_720p_up_and_a_lower_rate_only_below_it() {
    let at =
        |cea: u32| format!("00 00 01 10 {cea:08x} 00000000 00000000 00 0000 0000 00 none none");
    let mode = |cea: u32| {
        let f = at(cea);
        choose(&[("wfd_video_formats", f.as_str())], &h264_only())
            .unwrap()
            .mode
            .to_string()
    };
    // 720p60 against 1080p30: 60 (a sink buffers frames, so half the frames is twice the delay).
    assert_eq!(mode(1 | 1 << 6 | 1 << 7), "1280x720p60");
    // 1080p60 against everything: 1080p60.
    assert_eq!(mode(0x1ff), "1920x1080p60");
    // 480p60 and 720p50: 720p50; with 1080p50 too, 1080p50; 50 is taken over 30 for the same picture.
    assert_eq!(mode(1 | 1 << 11), "1280x720p50");
    assert_eq!(mode(1 | 1 << 7 | 1 << 13), "1920x1080p50");
    // Below 30 a second is never taken: 1080p24 and 1080p25 lose to 640x480p60.
    assert_eq!(mode(1 | 1 << 12 | 1 << 16), "640x480p60");
    // Interlaced is never taken: 1080i60 loses to 640x480p60.
    assert_eq!(mode(1 | 1 << 9), "640x480p60");
}

#[test]
fn a_4k_sink_with_h265_in_r2_gets_4k60_in_h265_only_when_we_encode_it() {
    // An R2 sink offering H.265 Main at level 5.1 with 3840x2160p60, and H.264 CBP 4.2 at 1080p60.
    let caps = [(
        "wfd2_video_formats",
        "00 02 01 0010 000000200100 000000000000 000000000000 00 0000 0000 00, \
         01 01 0010 000000000100 000000000000 000000000000 00 0000 0000 00 00",
    )];
    let big = Ours {
        codecs: vec![Codec::H264, Codec::H265],
        max: (3840, 2160),
        ..h264_only()
    };
    let c = choose(&caps, &big).unwrap();
    assert_eq!(
        (c.codec, c.mode.to_string(), c.level),
        (Codec::H265, "3840x2160p60".into(), 51)
    );
    assert_eq!(
        c.m4(),
        "00 02 01 0010 000000200000 000000000000 000000000000 00 0000 0000 00 00"
    );
    let c = choose(&caps, &h264_only()).unwrap();
    assert_eq!(
        (c.codec, c.mode.to_string()),
        (Codec::H264, "1920x1080p60".into())
    );
}

#[test]
fn the_specs_example_and_odd_answers_parse() {
    // WFD 2.1 Appendix E.1's M3 answer, as a whole message.
    let mut d = proto::Decoder::default();
    let body = "wfd_video_formats: 00 00 01 01 00000001 00000000 00000000 00 0000 0000 00 none none\r\n\
                wfd_audio_codecs: LPCM 00000003 00\r\nwfd_3d_video_formats: none\r\nwfd_content_protection: none\r\n\
                wfd_display_edid: none\r\nwfd_coupled_sink: none\r\n\
                wfd_client_rtp_ports: RTP/AVP/UDP;unicast 1028 0 mode=play\r\n";
    d.feed(format!("RTSP/1.0 200 OK\r\nCSeq: 2\r\nContent-Length: {}\r\nContent-Type: text/parameters\r\n\r\n{body}", body.len()).as_bytes());
    let m = d.next().unwrap().unwrap();
    let p = Params::parse(&m.body);
    assert_eq!(
        proto::rtp_port(p.get("wfd_client_rtp_ports").unwrap()),
        Some(1028)
    );
    assert!(!proto::has_hdcp(p.get("wfd_content_protection").unwrap()));
    // TCP transport, a port of 0, a secondary sink's "none", a truncated list: nothing usable, no panic.
    assert_eq!(
        proto::rtp_port("RTP/AVP/TCP;unicast 19000 0 mode=play"),
        None
    );
    assert_eq!(proto::rtp_port("RTP/AVP/UDP;unicast 0 0 mode=play"), None);
    assert!(proto::video_formats("none").is_none());
    assert!(proto::video_formats("00 00").is_none());
    assert!(proto::audio_codecs("AAC 00000001").is_empty());
    assert!(!proto::plays_lpcm(&proto::audio_codecs("AAC 00000001 00")));
}

// ---------- the transport stream ----------

/// A made-up H.264 access unit: SPS, PPS and an IDR slice, or a P slice; `n` bytes of slice data without start codes.
pub(crate) fn au(idr: bool, n: usize) -> Vec<u8> {
    let mut b = Vec::new();
    if idr {
        b.extend_from_slice(&[0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x2a, 0x95, 0xa8]);
        b.extend_from_slice(&[0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80]);
        b.extend_from_slice(&[0, 0, 0, 1, 0x65]);
    } else {
        b.extend_from_slice(&[0, 0, 0, 1, 0x41]);
    }
    b.extend((0..n).map(|i| 0x10 + (i % 200) as u8));
    b
}

fn video_info() -> VideoInfo {
    VideoInfo {
        codec: Codec::H264,
        profile: CBP,
        level: 42,
    }
}

fn analyse(ts_bytes: &[u8]) -> fake_sink::Ts {
    let mut t = fake_sink::Ts::default();
    let mut rtp = Rtp {
        ssrc: 7,
        seq: 65530,
    };
    for p in rtp.packets(ts_bytes, 0) {
        t.rtp(&p);
    }
    t.finish();
    t
}

#[test]
fn the_stream_is_laid_out_as_aosp_and_annex_d_say() {
    let mut mux = Mux::new(video_info(), true);
    let mut out = Vec::new();
    mux.tables(&mut out);
    mux.pcr(27_000_000, &mut out);
    // Sizes around the packet boundaries: a PES that ends exactly, one byte short (an empty adaptation field), one
    // over.
    let sizes = [
        20_000,
        184 - 14 - 6 - 5,
        184 - 14 - 6 - 6,
        184 - 14 - 6 - 4,
        1,
    ];
    for (i, n) in sizes.iter().enumerate() {
        mux.video(&au(i == 0, *n), 90_000 + i as u64 * 1500, &mut out);
    }
    let pcm = vec![0x12u8; ts::LPCM_BYTES];
    mux.lpcm(&pcm, 90_000, &mut out);
    mux.lpcm(&pcm, 90_900, &mut out);
    Mux::nulls(3, &mut out);
    mux.video(&au(false, 10), 99_000, &mut out); // closes the last PES for the analyser
    let t = analyse(&out);
    assert!(t.errors.is_empty(), "{:?}", t.errors);
    let pmt = t.pmt.as_ref().unwrap();
    assert_eq!(t.pcr_pid, Some(ts::PCR_PID));
    assert_eq!(pmt.len(), 2);
    let (st, pid, desc) = &pmt[0];
    assert_eq!((*st, *pid), (ts::ST_H264, ts::VIDEO_PID));
    // The AVC video descriptor (CBP, level 4.2) and the mandatory AVC timing and HRD descriptor.
    assert_eq!(desc, &[0x28, 4, 66, 0xc0, 42, 0x3f, 0x2a, 2, 0x7e, 0x1f]);
    assert_eq!((pmt[1].0, pmt[1].1), (ts::ST_LPCM, ts::AUDIO_PID));
    assert_eq!(pmt[1].2[..2], [0x83, 2]);
    assert_eq!(t.psi_versions, [1, 1]);
    assert_eq!(t.nulls, 3);
    // One PES per access unit, each with its delimiter first and its PTS.
    assert_eq!(t.video.len(), sizes.len() + 1);
    for (i, v) in t.video.iter().take(sizes.len()).enumerate() {
        assert_eq!(v.stream_id, 0xe0);
        assert_eq!(v.pts, 90_000 + i as u64 * 1500);
        assert_eq!(v.nals()[0], 9, "the access unit delimiter");
        assert_eq!(v.payload.len(), 6 + au(i == 0, sizes[i]).len());
    }
    assert_eq!(t.video[0].nals(), [9, 7, 8, 5]);
    // LPCM: private_stream_1, a length that matches, WFD's header, 10 ms of sound, PTS 900 apart.
    assert_eq!(t.audio.len(), 2);
    for (i, a) in t.audio.iter().enumerate() {
        assert_eq!(
            (a.stream_id, a.declared_len, a.pts),
            (0xbd, 1934, 90_000 + 900 * i as u64)
        );
        assert_eq!(a.payload[..4], [0xa0, 0x06, 0x00, 0x11]);
        assert_eq!(a.payload.len(), 4 + ts::LPCM_BYTES);
    }
}

/// An ADTS frame of AAC-LC, 48 kHz stereo (the 7-byte header, no CRC), around `payload`.
fn adts(payload: &[u8]) -> Vec<u8> {
    let len = 7 + payload.len();
    let mut b = vec![
        0xff,
        0xf1,                         // sync, MPEG-4, no CRC
        (1 << 6) | (3 << 2),          // AAC LC, 48 kHz
        (2 << 6) | (len >> 11) as u8, // stereo
        (len >> 3) as u8,
        ((len & 7) << 5) as u8 | 0x1f, // buffer fullness 0x7ff: VBR
        0xfc,
    ];
    b.extend_from_slice(payload);
    b
}

#[test]
fn aac_frames_go_as_adts_on_the_audio_pid() {
    let mut mux = Mux::new(video_info(), false).with_aac();
    let mut out = Vec::new();
    mux.tables(&mut out);
    mux.pcr(27_000_000, &mut out);
    mux.video(&au(true, 100), 90_000, &mut out);
    // A silent stereo frame, then one that spans packets.
    let silent = adts(&[0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c]);
    let big = adts(&vec![0x55; 400]);
    mux.aac(&silent, 90_000, &mut out);
    mux.aac(&big, 91_920, &mut out); // 1024 samples later
    mux.video(&au(false, 10), 91_500, &mut out);
    mux.aac(&silent, 93_840, &mut out); // closes the last one for the analyser
    let t = analyse(&out);
    assert!(t.errors.is_empty(), "{:?}", t.errors);
    let pmt = t.pmt.as_ref().unwrap();
    assert_eq!((pmt[1].0, pmt[1].1), (ts::ST_AAC_ADTS, ts::AUDIO_PID));
    assert_eq!(pmt.len(), 2, "AAC instead of LPCM, not besides");
    assert_eq!(t.audio.len(), 3);
    for (a, frame) in t.audio.iter().zip([&silent, &big]) {
        assert_eq!(a.stream_id, 0xc0);
        assert_eq!(a.declared_len, 8 + frame.len());
        assert_eq!(
            &a.payload, frame,
            "one ADTS frame per PES, its sync word first"
        );
    }
    assert_eq!(t.audio[1].pts - t.audio[0].pts, 1920);
}

/// The capture's PCM goes out as ADTS frames 1024 samples apart, in step with the picture, and is counted.
#[test]
fn the_captures_pcm_goes_as_aac_when_the_session_chose_it() {
    let (s, rx) = sender(Knobs {
        audio: false,
        aac: true,
        ..knobs()
    });
    // The sound first: the picture's time must not move with the encoder's delay.
    let tone = |i: usize| -> Vec<u8> {
        (0..240)
            .flat_map(|n| {
                let v = (((i * 240 + n) as f64 * 440.0 * std::f64::consts::TAU / 48_000.0).sin()
                    * 8000.0) as i16;
                [v.to_le_bytes(), v.to_le_bytes()].concat()
            })
            .collect()
    };
    s.audio(&tone(0), 1_000_000);
    s.video(&au(true, 100), true, 1_000_000);
    for i in 1..40 {
        s.audio(&tone(i), 1_000_000 + i as u64 * 5_000);
    }
    s.video(&au(false, 10), false, 1_016_667);
    let t = fake_sink::capture(&rx, |_| false);
    assert!(t.errors.is_empty(), "{:?}", t.errors);
    assert!((7..=9).contains(&t.audio.len()), "{}", t.audio.len());
    assert!(t.audio.iter().all(|a| a.payload[..2] == [0xff, 0xf1]));
    for w in t.audio.windows(2) {
        assert!((1919..=1921).contains(&(w[1].pts - w[0].pts)));
    }
    // The second frame starts at the first sample, which was captured with the first picture.
    let off = t.audio[1].pts.abs_diff(t.video[0].pts);
    assert!(off < 900, "{off} ticks between sound and picture");
    let st = s.stats();
    assert_eq!(
        (st["audio_ms"].as_u64(), st["audio_slips"].as_u64()),
        (Some(200), Some(0))
    );
    assert!(st["loud_ms"].as_u64() > Some(190) && st["peak"].as_u64() > Some(7_900));
    assert!(s.sound_line().contains("not silent"), "{}", s.sound_line());
}

/// The capture started again on another clock: the sound left in the encoder does not pull the stream back.
#[test]
fn aac_survives_a_capture_started_again() {
    let (s, rx) = sender(Knobs {
        audio: false,
        aac: true,
        ..knobs()
    });
    for t0 in [1_000_000u64, 900_000_000] {
        s.video(&au(true, 100), true, t0);
        for i in 0..40u64 {
            s.audio(&[0u8; 960], t0 + i * 5_000);
        }
    }
    s.video(&au(false, 10), false, 900_200_000);
    assert_eq!(s.stats()["resyncs"], 1);
    assert_eq!(s.stats()["peak"], 0);
    assert!(s.sound_line().contains("silence"));
    let t = fake_sink::capture(&rx, |_| false);
    assert!(t.errors.is_empty(), "{:?}", t.errors);
}

/// Plays the picture on time and the sound with its times `behind` µs late, a millisecond at a time.
fn play_late(s: &Sender, clock: &AtomicU64, paced: &Paced, secs: u64, behind: impl Fn(u64) -> u64) {
    let from = clock.load(Ordering::SeqCst);
    for ms in 0..secs * 1000 {
        let now = from + ms * 1000;
        clock.store(now, Ordering::SeqCst);
        // Both captures' clocks read 100 s at our zero.
        let at = 100_000_000 + now;
        if ms % 5 == 0 {
            s.audio(&[0x34u8; 960], at - behind(ms));
        }
        if now % 17_000 == 0 {
            s.video(&au(now == 0, 400), now == 0, at);
        }
        paced.wait(s);
    }
    clock.store(from + secs * 1_000_000, Ordering::SeqCst);
}

/// A sound capture that stalled and stays behind (LUCH-C061C123): the picture's clock never moves, and the sound is
/// back in step after a second at most, in LPCM and in AAC.
#[test]
fn sound_that_fell_behind_is_put_back_and_leaves_the_picture_alone() {
    for aac in [false, true] {
        for behind in [300_000u64, 1_900_000, 2_850_000] {
            let (s, clock, rx, paced) = timed_sender_of(Knobs {
                audio: !aac,
                aac,
                ..knobs()
            });
            let t = std::thread::scope(|sc| {
                let cap = sc.spawn(|| paced.capture(&rx));
                play_late(&s, &clock, &paced, 1, |_| 5_000);
                play_late(&s, &clock, &paced, 3, |_| behind);
                paced.done.store(true, Ordering::SeqCst);
                cap.join().unwrap()
            });
            let what = format!("aac {aac}, {behind} µs behind");
            assert!(t.errors.is_empty(), "{what}: {:?}", t.errors);
            let st = s.stats();
            assert_eq!(st["resyncs"], 0, "{what}");
            assert_eq!(st["sound_late"], 1, "{what}");
            assert!(
                t.video
                    .windows(2)
                    .all(|w| (w[1].pts - w[0].pts).abs_diff(1_530) <= 1),
                "{what}: the picture's times moved"
            );
            // The last second: every sound at its picture, and none missing.
            let end = t.video.last().unwrap().pts;
            let last: Vec<u64> = t
                .audio
                .iter()
                .map(|a| a.pts)
                .filter(|p| *p + 90_000 > end)
                .collect();
            let step = if aac { 1_920 } else { 900 };
            assert!(
                last.windows(2).all(|w| (w[1] - w[0]).abs_diff(step) <= 1),
                "{what}: gaps in the sound"
            );
            assert!(
                last.len() as u64 >= 90_000 / step - 4,
                "{what}: {}",
                last.len()
            );
        }
    }
}

/// Sound that is only late now and then, or by less than the sink waits for it, is left where it was captured.
#[test]
fn sound_that_is_a_little_late_or_only_at_times_is_not_moved() {
    let (s, clock, rx, paced) = timed_sender();
    let t = std::thread::scope(|sc| {
        let cap = sc.spawn(|| paced.capture(&rx));
        play_late(&s, &clock, &paced, 3, |_| 35_000);
        paced.done.store(true, Ordering::SeqCst);
        cap.join().unwrap()
    });
    assert!(t.errors.is_empty(), "{:?}", t.errors);
    assert!(t.audio.windows(2).all(|w| w[1].pts - w[0].pts == 900));
    let (s2, clock, rx, paced) = timed_sender();
    std::thread::scope(|sc| {
        let cap = sc.spawn(|| paced.capture(&rx));
        // 400 ms late for 900 ms of every second.
        play_late(&s2, &clock, &paced, 4, |ms| {
            if ms % 1000 < 900 {
                400_000
            } else {
                5_000
            }
        });
        paced.done.store(true, Ordering::SeqCst);
        cap.join().unwrap()
    });
    for s in [s, s2] {
        assert_eq!(
            (&s.stats()["sound_late"], &s.stats()["resyncs"]),
            (&serde_json::json!(0), &serde_json::json!(0))
        );
    }
}

#[test]
fn a_paused_stream_sends_nothing_and_comes_back_from_a_keyframe() {
    let (s, rx) = sender(knobs());
    s.video(&au(true, 100), true, 1_000_000);
    s.pause();
    for i in 1..10u64 {
        s.video(&au(false, 100), false, 1_000_000 + i * 16_667);
        s.audio(&[0u8; 960], 1_000_000 + i * 16_667);
    }
    s.resume();
    // Pictures before the keyframe asked for are held back: the sink has nothing to predict them from.
    s.video(&au(false, 100), false, 1_200_000);
    s.video(&au(true, 100), true, 1_216_667);
    s.video(&au(false, 100), false, 1_233_333);
    s.video(&au(false, 10), false, 1_250_000);
    let t = fake_sink::capture(&rx, |_| false);
    assert!(t.errors.is_empty(), "{:?}", t.errors);
    let nals: Vec<Vec<u8>> = t.video.iter().map(|v| v.nals()).collect();
    assert_eq!(nals[..3], [vec![9, 7, 8, 5], vec![9, 7, 8, 5], vec![9, 1]]);
    assert!(t.audio.is_empty());
}

#[test]
fn an_h265_stream_has_its_stream_type_and_delimiter() {
    let mut mux = Mux::new(
        VideoInfo {
            codec: Codec::H265,
            profile: CBP,
            level: 51,
        },
        false,
    );
    let mut out = Vec::new();
    mux.tables(&mut out);
    mux.video(&[0, 0, 0, 1, 0x40, 0x01, 0x0c], 0, &mut out);
    mux.video(&[0, 0, 0, 1, 0x02, 0x01, 0xd0], 1500, &mut out);
    let t = analyse(&out);
    assert!(t.errors.is_empty(), "{:?}", t.errors);
    assert_eq!(t.pmt.unwrap(), [(ts::ST_H265, ts::VIDEO_PID, vec![])]);
    assert_eq!(t.video[0].payload[..7], [0, 0, 0, 1, 0x46, 0x01, 0x50]);
}

/// A loopback "sink" for the sender and the sender, fed like mirror.rs feeds it.
fn sender(knobs: Knobs) -> (Arc<Sender>, std::net::UdpSocket) {
    let rx = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    rx.set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    let sock = Sender::socket("127.0.0.1".parse().unwrap()).unwrap();
    let s = Sender::open(sock, rx.local_addr().unwrap(), knobs).unwrap();
    (Arc::new(s), rx)
}

fn knobs() -> Knobs {
    Knobs {
        video: video_info(),
        audio: true,
        aac: false,
        lead_us: 100_000,
        floor_kbps: 4_000,
    }
}

/// A sender on a clock of the test's own (`Sender::on_hand_clock`), the loopback "sink" it sends to, and how far
/// that sink got (`Paced`).
fn timed_sender() -> (Arc<Sender>, Arc<AtomicU64>, std::net::UdpSocket, Paced) {
    timed_sender_of(knobs())
}

fn timed_sender_of(knobs: Knobs) -> (Arc<Sender>, Arc<AtomicU64>, std::net::UdpSocket, Paced) {
    let rx = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    rx.set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let sock = Sender::socket("127.0.0.1".parse().unwrap()).unwrap();
    let (s, clock) = Sender::open(sock, rx.local_addr().unwrap(), knobs)
        .unwrap()
        .on_hand_clock();
    (Arc::new(s), clock, rx, Paced::default())
}

/// How much of the stream the capture took in, and whether all of it was sent: `play` keeps no further ahead of the
/// capture than a socket holds, so on a busy machine nothing is lost on the way and the capture ends when the
/// stream does, not when the machine was slow for a moment.
#[derive(Default)]
struct Paced {
    got: AtomicU64,
    done: std::sync::atomic::AtomicBool,
}

impl Paced {
    /// The stream taken apart, as `fake_sink::capture`.
    fn capture(&self, sock: &std::net::UdpSocket) -> fake_sink::Ts {
        let mut t = fake_sink::Ts::default();
        let mut b = [0u8; 2048];
        loop {
            match sock.recv(&mut b) {
                Ok(n) => {
                    t.rtp(&b[..n]);
                    self.got.fetch_add(n as u64 - 12, Ordering::SeqCst);
                }
                Err(_) if self.done.load(Ordering::SeqCst) => break,
                Err(_) => {}
            }
        }
        t.finish();
        t
    }

    /// Waits for the capture to be no more than 64 KB behind what `s` sent (a minute at most).
    fn wait(&self, s: &Sender) {
        let until = Instant::now() + Duration::from_secs(60);
        while s.counters.bytes.load(Ordering::SeqCst) > self.got.load(Ordering::SeqCst) + 64 * 1024
        {
            assert!(
                Instant::now() < until,
                "the capture took nothing in for a minute"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// Plays `secs` of a session into `s`: 60 pictures a second (the first an IDR) and PCM in 5 ms frames, as the
/// capture hands them out, with the capture's clock starting at `t0_us`. Its time is `clock`'s, moved a millisecond
/// at a time from where it stands, whatever the wall clock does.
fn play(s: &Sender, clock: &AtomicU64, paced: &Paced, secs: f64, t0_us: u64) {
    let start = clock.load(Ordering::SeqCst);
    let (mut frame, mut pcm_at) = (0u64, 0u64);
    let five_ms = vec![0x34u8; 48 * 5 * 4];
    let mut now = 0u64;
    while now < (secs * 1e6) as u64 {
        clock.store(start + now, Ordering::SeqCst);
        while pcm_at <= now {
            s.audio(&five_ms, t0_us + pcm_at);
            pcm_at += 5_000;
        }
        if frame * 16_667 <= now {
            s.video(
                &au(frame == 0, if frame % 20 == 0 { 30_000 } else { 400 }),
                frame == 0,
                t0_us + frame * 16_667,
            );
            frame += 1;
        }
        paced.wait(s);
        now += 1_000;
    }
    clock.store(start + now, Ordering::SeqCst);
}

/// `play` on the sender's own clock (a session's), paced by the wall clock: `secs` of it, and at least `secs` of
/// pictures (60 a second) however long a busy machine takes. Never more than 64 KB ahead of what `taken` (a
/// `fake_sink::capture_in_background`) took in: a starved capture thread would otherwise lose packets.
pub(crate) fn play_live(s: &Sender, secs: f64, t0_us: u64, taken: &Mutex<fake_sink::Ts>) {
    let start = Instant::now();
    let (mut frame, mut pcm_at) = (0u64, 0u64);
    let five_ms = vec![0x34u8; 48 * 5 * 4];
    while start.elapsed().as_secs_f64() < secs || (frame as f64) < secs * 60.0 {
        let until = Instant::now() + Duration::from_secs(60);
        while s.counters.bytes.load(Ordering::SeqCst) > taken.lock().unwrap().bytes + 64 * 1024 {
            assert!(
                Instant::now() < until,
                "the capture took nothing in for a minute"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let now = start.elapsed().as_micros() as u64;
        while pcm_at <= now {
            s.audio(&five_ms, t0_us + pcm_at);
            pcm_at += 5_000;
        }
        if frame * 16_667 <= now {
            s.video(
                &au(frame == 0, if frame % 20 == 0 { 30_000 } else { 400 }),
                frame == 0,
                t0_us + frame * 16_667,
            );
            frame += 1;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_second_of_a_session_keeps_every_timing_rule() {
    let (s, clock, rx, paced) = timed_sender();
    let t = std::thread::scope(|sc| {
        let cap = sc.spawn(|| paced.capture(&rx));
        play(&s, &clock, &paced, 1.0, 5_000_000);
        paced.done.store(true, Ordering::SeqCst);
        cap.join().unwrap()
    });
    assert!(t.errors.is_empty(), "{:?}", t.errors);
    assert_eq!(t.ssrcs.len(), 1, "one SSRC for the whole stream");
    assert!(
        t.rtp_seqs.windows(2).all(|w| w[1] == w[0].wrapping_add(1)),
        "RTP sequence without gaps"
    );
    assert!(
        t.max_pcr_gap_ms() <= 40.0,
        "PCR every {} ms",
        t.max_pcr_gap_ms()
    );
    assert!(
        t.max_pat_gap_ms() <= 100.0,
        "PAT/PMT every {} ms",
        t.max_pat_gap_ms()
    );
    assert!(t.psi_versions.iter().all(|v| *v == 1));
    let frames = s.counters.frames.load(std::sync::atomic::Ordering::Relaxed) as usize;
    assert!(frames >= 55, "{frames} pictures in a second");
    // The last PES is still open in the capture: one PES per picture sent but that one.
    assert!(
        t.video.len() + 1 >= frames,
        "{} PES for {frames} pictures",
        t.video.len()
    );
    assert_eq!(t.video[0].nals(), [9, 7, 8, 5]);
    // Each picture's PTS is its capture time plus the lead, on the PCR's clock: never behind its PCR.
    for v in &t.video {
        let pcr90 = v.pcr.unwrap() / 300;
        assert!(
            v.pts > pcr90 && v.pts - pcr90 <= 9_000 + 900,
            "PTS {} for PCR {}",
            v.pts,
            pcr90
        );
    }
    // Sound: 10 ms PES, PTS exactly 900 apart.
    assert!(t.audio.len() >= 95, "{} sound PES", t.audio.len());
    assert!(t.audio.windows(2).all(|w| w[1].pts - w[0].pts == 900));
    assert!(t
        .audio
        .iter()
        .all(|a| a.payload.len() == 4 + ts::LPCM_BYTES && a.payload[4..6] == [0x34, 0x34]));
    // Small pictures are padded up to the floor rate.
    assert!(t.nulls > 0);
}

#[test]
fn a_capture_started_again_does_not_start_the_stream_over() {
    let (s, clock, rx, paced) = timed_sender();
    let t = std::thread::scope(|sc| {
        let cap = sc.spawn(|| paced.capture(&rx));
        play(&s, &clock, &paced, 0.3, 50_000_000);
        // The capture's running time starts at zero again (mirror.rs restarted the pipeline).
        play(&s, &clock, &paced, 0.3, 0);
        paced.done.store(true, Ordering::SeqCst);
        cap.join().unwrap()
    });
    assert!(t.errors.is_empty(), "{:?}", t.errors);
    assert_eq!(t.ssrcs.len(), 1);
    assert!(
        s.counters
            .resyncs
            .load(std::sync::atomic::Ordering::Relaxed)
            >= 1
    );
    // PTS keep going forward with the PCR: no jump back by 50 s.
    assert!(
        t.video.windows(2).all(|w| w[1].pts + 9_000 > w[0].pts),
        "a PTS went back"
    );
    assert!(t.max_pcr_gap_ms() <= 40.0);
}

// ---------- whole sessions with the fake sink ----------

pub(crate) fn profile(agent: &'static str, caps: &[(&'static str, &'static str)]) -> Profile {
    Profile {
        agent,
        caps: caps.to_vec(),
        refuses_unknown: false,
        samsung: false,
        refuses_keepalive: false,
        refuses_m4: 0,
        closes_at_setup: false,
        pin: None,
        ask_cert: false,
        denies: false,
    }
}

async fn opened(sink: &mut FakeSink, name: &str) -> super::Opened {
    let reach = Mice::new(sink.mice, "Linux Laptop").unwrap();
    let o = tokio::time::timeout(
        Duration::from_secs(15),
        open(Box::new(reach), &h264_only(), name),
    )
    .await
    .expect("the session did not open")
    .unwrap();
    // SOURCE_READY named us and the port the sink then connected to.
    assert_eq!(
        sink.next().await,
        Seen::SourceReady {
            name: "Linux Laptop".into(),
            port: o.conn.local_port()
        }
    );
    o
}

/// The session's events until one that `want` takes.
pub(crate) async fn event(
    rx: &mut broadcast::Receiver<Value>,
    want: impl Fn(&Value) -> bool,
) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let v = rx.recv().await.expect("the session's events ended");
            if want(&v) {
                return v;
            }
        }
    })
    .await
    .expect("no such event")
}

#[tokio::test]
async fn a_samsung_over_mice_plays_asks_for_a_keyframe_and_is_torn_down() {
    let mut p = profile(SAMSUNG_AGENT, SAMSUNG);
    p.samsung = true;
    let mut sink = FakeSink::start(p).await;
    let o = opened(&mut sink, "Living room TV").await;
    let rtp = sink.rtp.try_clone().unwrap();
    // It was asked the long list once, and given exactly the golden choice.
    let asked = sink.until(|s| matches!(s, Seen::M3Asked(_))).await;
    assert!(matches!(&asked, Seen::M3Asked(a) if a.iter().any(|n| n == "wfd2_video_formats")));
    let Seen::M4(m4) = sink.until(|s| matches!(s, Seen::M4(_))).await else {
        unreachable!()
    };
    assert_eq!(
        m4.get("wfd_video_formats"),
        Some("00 00 01 10 00000100 00000000 00000000 00 0000 0000 00 none none")
    );
    assert_eq!(m4.get("wfd_audio_codecs"), Some(proto::LPCM_48K));
    assert_eq!(
        m4.get("microsoft_latency_management_capability"),
        Some("low")
    );
    sink.until(|s| *s == Seen::Playing).await;
    assert_eq!(
        (o.neg.video.profile, o.neg.sound),
        (CBP, proto::Sound::Lpcm)
    );
    assert_eq!(o.profile(), Some("constrained_baseline"));

    let media = o.sender.clone();
    let (cmd_tx, cmd_rx) = mpsc::channel(8);
    let (ev_tx, mut ev) = broadcast::channel(64);
    let session = tokio::spawn(serve(o, cmd_rx, ev_tx));
    // mirror.rs' start is answered at once: the sink is ready.
    cmd_tx.send(Cmd::Send(json!({"t": "start"}))).await.unwrap();
    event(&mut ev, |v| v["t"] == "ready").await;
    // The TV spoke Samsung's extensions: low latency on, and the full screen instead of Multi View.
    let mut asked = Vec::new();
    while asked.len() < 2 {
        if let Seen::Set(p) = sink.until(|s| matches!(s, Seen::Set(_))).await {
            asked.extend(p.0);
        }
    }
    assert!(
        asked.contains(&("wfd_sec_low_latency_mode".into(), "on".into())),
        "{asked:?}"
    );
    assert!(
        asked.contains(&("wfd_sec_view_mode".into(), "full".into())),
        "{asked:?}"
    );

    // The picture flows; the TV asks for a keyframe (M13), which comes as mirror.rs' `keyframe`.
    let ts = fake_sink::capture_in_background(rtp);
    let feeding = tokio::task::spawn_blocking({
        let (media, ts) = (media.clone(), ts.clone());
        move || play_live(&media, 0.4, 1_000_000, &ts)
    });
    sink.todo.send(Do::IdrRequest).unwrap();
    event(&mut ev, |v| v["t"] == "keyframe").await;
    feeding.await.unwrap();
    // The encoder's answer to it: an IDR with its parameter sets.
    media.video(&au(true, 5_000), true, 1_500_000);
    media.video(&au(false, 50), false, 1_516_667);
    let stats = event(&mut ev, |v| v["t"] == "stats").await;
    assert_eq!(
        (stats["way"].as_str(), stats["idr_requests"].as_u64()),
        (Some("miracast"), Some(1))
    );
    assert_eq!(stats["latency_mode"], "wfd_sec_low_latency_mode on");
    assert_eq!(stats["mode"], "1920x1080p60");
    assert_eq!(
        (
            stats["hdcp_offered"].as_bool(),
            stats["uibc_offered"][1].as_str()
        ),
        (Some(true), Some("HIDC"))
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    {
        let t = ts.lock().unwrap();
        assert!(t.errors.is_empty(), "{:?}", t.errors);
        let idrs = t.video.iter().filter(|v| v.nals() == [9, 7, 8, 5]).count();
        assert_eq!(idrs, 2, "the first picture and the one asked for");
        assert!(t.audio.len() > 20);
    }

    // StopMirror: the TEARDOWN trigger, the sink's TEARDOWN, then STOP_PROJECTION on 7250.
    cmd_tx.send(Cmd::Send(json!({"t": "stop"}))).await.unwrap();
    sink.until(|s| *s == Seen::TeardownTrigger).await;
    sink.until(|s| *s == Seen::StopProjection).await;
    assert_eq!(session.await.unwrap(), "stopped");
}

#[tokio::test]
async fn a_sink_that_tears_down_ends_the_show() {
    let mut sink = FakeSink::start(profile("MSMiracastSink/10.0", MICROSOFT)).await;
    let o = opened(&mut sink, "Office PC").await;
    sink.until(|s| *s == Seen::Playing).await;
    assert_eq!(o.neg.video.mode.to_string(), "640x480p60");
    let (_cmd_tx, cmd_rx) = mpsc::channel(8);
    let (ev_tx, mut ev) = broadcast::channel(64);
    let session = tokio::spawn(serve(o, cmd_rx, ev_tx));
    sink.todo.send(Do::Teardown).unwrap();
    let stop = event(&mut ev, |v| v["t"] == "stop").await;
    assert_eq!(stop["by"], "receiver");
    assert_eq!(session.await.unwrap(), "the sink ended the session");
    sink.until(|s| *s == Seen::StopProjection).await;
}

/// The XGIMI's 30 fps mode reaches the capture: the sink the session hands to mirror.rs paces at 30.
#[tokio::test]
async fn a_sink_given_1080p30_is_sent_30_pictures_a_second() {
    const CAPS: &[(&str, &str)] = &[
        (
            "wfd_video_formats",
            "00 00 03 10 000000a1 00000000 00000000 00 0000 0000 00 none none",
        ),
        ("wfd_audio_codecs", "LPCM 00000003 00"),
        ("wfd_content_protection", "none"),
    ];
    assert_eq!(CAPS[0], XGIMI_MOGO4[0]);
    let mut sink = FakeSink::start(profile("", CAPS)).await;
    let o = opened(&mut sink, "Projector").await;
    sink.until(|s| *s == Seen::Playing).await;
    assert_eq!(o.neg.video.mode.to_string(), "1920x1080p30");
    assert_eq!(o.sink().fps, 30);
}

#[tokio::test]
async fn a_stop_projection_from_the_sink_ends_the_show() {
    let mut sink = FakeSink::start(profile("", MICROSOFT)).await;
    let o = opened(&mut sink, "Office PC").await;
    sink.until(|s| *s == Seen::Playing).await;
    let (_cmd_tx, cmd_rx) = mpsc::channel(8);
    let (ev_tx, mut ev) = broadcast::channel(64);
    let session = tokio::spawn(serve(o, cmd_rx, ev_tx));
    sink.todo.send(Do::StopProjection).unwrap();
    event(&mut ev, |v| v["t"] == "stop").await;
    assert_eq!(session.await.unwrap(), "the sink stopped the projection");
}

#[tokio::test]
async fn an_r1_sink_that_refuses_r2_names_is_asked_again() {
    let mut p = profile("", ROKU);
    p.refuses_unknown = true;
    let mut sink = FakeSink::start(p).await;
    let o = opened(&mut sink, "Hotel TV").await;
    let Seen::M3Asked(first) = sink.next().await else {
        panic!()
    };
    let Seen::M3Asked(second) = sink.next().await else {
        panic!()
    };
    assert!(first.len() > second.len());
    assert_eq!(second, super::rtsp::M3_R1);
    sink.until(|s| *s == Seen::Playing).await;
    assert_eq!(
        (o.neg.video.mode.to_string(), o.neg.video.profile),
        ("1920x1080p60".into(), CBP)
    );
}

#[tokio::test]
async fn keepalives_carry_the_session_and_its_timeout_and_stop_when_refused() {
    let mut sink = FakeSink::start(profile(SAMSUNG_AGENT, SAMSUNG)).await;
    let mut o = opened(&mut sink, "Living room TV").await;
    sink.until(|s| *s == Seen::Playing).await;
    o.keepalive = Duration::from_millis(200);
    let session_id = o.conn.session.clone();
    let (cmd_tx, cmd_rx) = mpsc::channel(8);
    let (ev_tx, _ev) = broadcast::channel(64);
    let session = tokio::spawn(serve(o, cmd_rx, ev_tx));
    for _ in 0..2 {
        let Seen::KeepAlive { session } = sink.until(|s| matches!(s, Seen::KeepAlive { .. })).await
        else {
            unreachable!()
        };
        assert_eq!(session, format!("{session_id};timeout=30"));
    }
    drop(cmd_tx); // the mirroring session ended
    sink.until(|s| *s == Seen::TeardownTrigger).await;
    assert_eq!(session.await.unwrap(), "stopped");

    // An LG refuses M16: the session goes on without it.
    let mut lg = profile("LGE/webOS", LG_C2);
    lg.refuses_keepalive = true;
    let mut sink = FakeSink::start(lg).await;
    let mut o = opened(&mut sink, "Bedroom TV").await;
    sink.until(|s| *s == Seen::Playing).await;
    assert!(o.neg.video.r2);
    o.keepalive = Duration::from_millis(150);
    let (cmd_tx, cmd_rx) = mpsc::channel(8);
    let (ev_tx, _ev) = broadcast::channel(64);
    let session = tokio::spawn(serve(o, cmd_rx, ev_tx));
    sink.until(|s| matches!(s, Seen::KeepAlive { .. })).await;
    let more = tokio::time::timeout(
        Duration::from_millis(700),
        sink.until(|s| matches!(s, Seen::KeepAlive { .. })),
    )
    .await;
    assert!(more.is_err(), "a keep-alive after the sink refused one");
    cmd_tx.send(Cmd::Bye).await.unwrap();
    assert_eq!(session.await.unwrap(), "stopped");
}

#[tokio::test]
async fn a_sink_that_never_connects_is_told_in_words() {
    // A MICE port that takes SOURCE_READY and nothing else.
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at: SocketAddr = l.local_addr().unwrap();
    tokio::spawn(async move {
        let (_s, _) = l.accept().await.unwrap();
        tokio::time::sleep(Duration::from_secs(60)).await;
    });
    tokio::time::pause();
    let reach = Mice::new(at, "Linux Laptop").unwrap();
    let r =
        tokio::spawn(async move { open(Box::new(reach), &h264_only(), "Living room TV").await });
    tokio::time::advance(super::CONNECT_WAIT + Duration::from_secs(1)).await;
    let e = r.await.unwrap().err().unwrap();
    assert!(e.contains("did not connect"), "{e}");
}

#[tokio::test]
async fn the_sink_pauses_and_plays_again_from_a_keyframe() {
    let mut sink = FakeSink::start(profile("", MICROSOFT)).await;
    let o = opened(&mut sink, "Office PC").await;
    sink.until(|s| *s == Seen::Playing).await;
    let media = o.sender.clone();
    let (_cmd_tx, cmd_rx) = mpsc::channel(8);
    let (ev_tx, mut ev) = broadcast::channel(64);
    let _session = tokio::spawn(serve(o, cmd_rx, ev_tx));
    sink.todo.send(Do::Pause).unwrap();
    let paused = event(&mut ev, |v| v["t"] == "stats" && v["paused"] == true).await;
    assert_eq!(paused["paused"], true);
    sink.todo.send(Do::Play).unwrap();
    // PLAY asks the encoder for a keyframe, as M13 would.
    event(&mut ev, |v| v["t"] == "keyframe").await;
    assert!(!media.paused());
}

// ---------- MS-MICE's secure way: DTLS and the PIN ----------

pub(crate) fn with_pin(ask_cert: bool) -> Profile {
    let mut p = profile("", MICROSOFT);
    p.pin = Some("12345678");
    p.ask_cert = ask_cert;
    p
}

#[tokio::test]
async fn a_sink_that_asks_for_a_pin_refuses_the_plain_way() {
    let mut sink = FakeSink::start(with_pin(false)).await;
    let reach = Mice::new(sink.mice, "Linux Laptop").unwrap();
    let e = tokio::time::timeout(
        Duration::from_secs(10),
        open(Box::new(reach), &h264_only(), "Office PC"),
    )
    .await
    .expect("open did not end")
    .err()
    .unwrap();
    assert!(e.contains(super::mice::REFUSED), "{e}");
    assert_eq!(sink.next().await, Seen::RefusedPlain);
}

#[tokio::test]
async fn the_pin_opens_a_sealed_session() {
    for ask_cert in [false, true] {
        let mut sink = FakeSink::start(with_pin(ask_cert)).await;
        let mut m = Mice::new(sink.mice, "Linux Laptop").unwrap();
        m.secure().await.unwrap();
        assert!(m.secured());
        assert_eq!(sink.next().await, Seen::SecureHandshake);
        m.pin("12345678").await.unwrap();
        assert_eq!(sink.next().await, Seen::PinChecked { ok: true });
        // SOURCE_READY and the rest sealed (the fake opens them with its own DTLS keys), then RTSP as ever.
        let o = tokio::time::timeout(
            Duration::from_secs(15),
            open(Box::new(m), &h264_only(), "Office PC"),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(matches!(sink.next().await, Seen::SourceReady { .. }));
        sink.until(|s| *s == Seen::Playing).await;
        let (cmd_tx, cmd_rx) = mpsc::channel(8);
        let (ev_tx, _ev) = broadcast::channel(64);
        let session = tokio::spawn(serve(o, cmd_rx, ev_tx));
        cmd_tx.send(Cmd::Bye).await.unwrap();
        sink.until(|s| *s == Seen::StopProjection).await;
        assert_eq!(session.await.unwrap(), "stopped");
    }
}

#[tokio::test]
async fn a_wrong_pin_is_refused_and_says_so() {
    let mut sink = FakeSink::start(with_pin(false)).await;
    let mut m = Mice::new(sink.mice, "Linux Laptop").unwrap();
    m.secure().await.unwrap();
    let e = m.pin("87654321").await.unwrap_err();
    assert!(e.contains("wrong PIN"), "{e}");
    assert!(!m.secured(), "the connection is given up");
    sink.until(|s| *s == Seen::PinChecked { ok: false }).await;
}

// ---------- photos and pages as stills (feed.rs) ----------

/// A session as `Cast` of photos opens it: H.264 in Constrained Baseline only.
async fn opened_for_files(sink: &mut FakeSink, name: &str) -> super::Opened {
    let reach = Mice::new(sink.mice, "Linux Laptop").unwrap();
    let o = tokio::time::timeout(
        Duration::from_secs(15),
        open(Box::new(reach), &super::feed::ours(), name),
    )
    .await
    .expect("the session did not open")
    .unwrap();
    sink.until(|s| *s == Seen::Playing).await;
    o
}

/// The pictures of a capture, decoded; None (said) without a decoder here.
fn decoded(ts: &Mutex<fake_sink::Ts>) -> Option<Vec<fake_sink::Decoded>> {
    let aus = fake_sink::access_units(&ts.lock().unwrap());
    match fake_sink::decode_h264(&aus) {
        None => {
            eprintln!("no H.264 decoder in GStreamer here: the stills are not decoded back");
            None
        }
        Some(r) => Some(r.expect("the stream decodes")),
    }
}

/// Waits until the capture has `n` more pictures than `from`.
async fn pictures_after(ts: &Mutex<fake_sink::Ts>, from: usize, n: usize) -> usize {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let have = ts.lock().unwrap().video.len();
            if have >= from + n {
                return have;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the pictures did not come")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn photos_go_to_a_sink_as_stills_that_turn_and_black_out() {
    use crate::airplay::still::{Coder, I420};
    let mut sink = FakeSink::start(profile("MSMiracastSink/10.0", MICROSOFT)).await;
    // Localhost drops nothing, but a whole I_PCM picture comes at once: room for it.
    socket2::SockRef::from(&sink.rtp)
        .set_recv_buffer_size(8 << 20)
        .unwrap();
    let o = opened_for_files(&mut sink, "Office PC").await;
    assert_eq!(o.neg.video.profile, CBP);
    let (w, h) = (o.neg.video.mode.width, o.neg.video.mode.height);
    let fps = o.neg.video.mode.fps;
    let ts = fake_sink::capture_in_background(sink.rtp.try_clone().unwrap());
    // Photo n is grey of n's level, so that what the sink decodes tells which it shows.
    let level = |n: usize| [60u8, 130, 200][n];
    let load: crate::airplay::still::Load =
        Arc::new(|n| Box::pin(async move { Ok(vec![n as u8]) }));
    let render: crate::airplay::still::Render =
        Arc::new(move |b, (w, h)| Ok(I420::filled(w, h, (level(b[0] as usize), 128, 128))));
    let p = super::feed::Pictures {
        count: 3,
        index: 0,
        load,
        render,
        coder: Coder::Pcm,
        blank: true,
    };
    let (s, mut states) = super::feed::stills(o, p).await.unwrap();
    let first = states.recv().await.unwrap();
    assert_eq!(
        (
            first["state"].as_str(),
            first["photos"].as_u64(),
            first["photo_index"].as_u64()
        ),
        (Some("playing"), Some(3), Some(0))
    );
    // An IDR, then pictures that skip it at the mode's rate: about `fps` a second.
    let t0 = Instant::now();
    let had = pictures_after(&ts, 0, fps as usize / 2).await;
    let secs = t0.elapsed().as_secs_f64();
    {
        let t = ts.lock().unwrap();
        assert!(t.errors.is_empty(), "{:?}", t.errors);
        assert_eq!(
            t.video[0].nals(),
            [9, 7, 8, 5],
            "an IDR with its parameter sets first"
        );
        assert!(
            t.video[1..had].iter().all(|v| v.nals() == [9, 1]),
            "then skips"
        );
        assert!(
            t.video[1].payload.len() < 64,
            "{} bytes",
            t.video[1].payload.len()
        );
        assert!(t.max_pcr_gap_ms() <= 40.0, "{}", t.max_pcr_gap_ms());
    }
    assert!(
        had as f64 / secs > fps as f64 * 0.6,
        "{had} pictures in {secs:.2} s"
    );
    if let Some(d) = decoded(&ts) {
        // The capture goes on while it is decoded: no more pictures than it holds after.
        assert!(d.len() <= ts.lock().unwrap().video.len());
        assert!(d.len() + 2 >= had, "{} of {had} pictures decoded", d.len());
        assert!(d.iter().all(|p| (p.w, p.h) == (w, h)));
        assert!(
            d.iter().all(|p| (p.luma - 60.0).abs() < 1.0),
            "{:?}",
            &d[..3]
        );
    }

    // Turned: the next picture's IDR, at once.
    // (Counted from the answer: the picture is shown from the next frame on.)
    let t = Instant::now();
    s.ask(tv::Ask::Cmd(json!({"do": "next"}))).await.unwrap();
    let before = ts.lock().unwrap().video.len();
    let turned = states.recv().await.unwrap();
    assert_eq!(turned["photo_index"], 1);
    let now = pictures_after(&ts, before, 3).await;
    eprintln!("a turn: {} ms to the sink", t.elapsed().as_millis());
    {
        let t = ts.lock().unwrap();
        assert!(t.errors.is_empty(), "{:?}", t.errors);
        assert!(
            t.video[before..now]
                .iter()
                .any(|v| v.nals() == [9, 7, 8, 5]),
            "{:?}",
            t.video[before..now]
                .iter()
                .map(|v| v.nals())
                .collect::<Vec<_>>()
        );
    }
    if let Some(d) = decoded(&ts) {
        assert!(
            (d.last().unwrap().luma - 130.0).abs() < 1.0,
            "{:?}",
            d.last()
        );
    }

    // Black, and back.
    s.ask(tv::Ask::Cmd(json!({"do": "blank", "on": true})))
        .await
        .unwrap();
    let before = ts.lock().unwrap().video.len();
    assert_eq!(states.recv().await.unwrap()["blank"], true);
    pictures_after(&ts, before, 3).await;
    if let Some(d) = decoded(&ts) {
        assert!(
            (d.last().unwrap().luma - 16.0).abs() < 1.0,
            "{:?}",
            d.last()
        );
    }
    s.ask(tv::Ask::Cmd(json!({"do": "photo_index", "index": 2})))
        .await
        .unwrap();
    let v = states.recv().await.unwrap();
    assert_eq!((v["photo_index"].as_u64(), v.get("blank")), (Some(2), None));
    assert!(s
        .ask(tv::Ask::Cmd(json!({"do": "photo_index", "index": 3})))
        .await
        .is_err());
    let _ = states.recv().await;

    // The sink asks for a keyframe: the IDR again, with the other idr_pic_id.
    let idrs = |t: &fake_sink::Ts| t.video.iter().filter(|v| v.nals() == [9, 7, 8, 5]).count();
    let before = idrs(&ts.lock().unwrap());
    sink.todo.send(Do::IdrRequest).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while idrs(&ts.lock().unwrap()) == before {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("no IDR after the sink asked");
    {
        let t = ts.lock().unwrap();
        let ids: Vec<u32> = t
            .video
            .iter()
            .filter(|v| v.nals() == [9, 7, 8, 5])
            .filter_map(|v| crate::airplay::still::idr_pic_id(&v.payload))
            .collect();
        assert!(ids.windows(2).all(|w| w[0] != w[1]), "{ids:?}");
        assert!(t.errors.is_empty(), "{:?}", t.errors);
    }
    if let Some(d) = decoded(&ts) {
        assert!(
            (d.last().unwrap().luma - 200.0).abs() < 1.0,
            "{:?}",
            d.last()
        );
    }

    // StopCast: the TEARDOWN trigger, the sink's TEARDOWN, the link; stopped by the sender.
    s.ask(tv::Ask::Stop).await.unwrap();
    sink.until(|s| *s == Seen::TeardownTrigger).await;
    sink.until(|s| *s == Seen::StopProjection).await;
    let end = states.recv().await.unwrap();
    assert_eq!(
        (end["state"].as_str(), end["reason"].as_str()),
        (Some("stopped"), Some("sender"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stills_end_when_the_sink_tears_down() {
    use crate::airplay::still::{Coder, I420};
    let mut sink = FakeSink::start(profile("MSMiracastSink/10.0", MICROSOFT)).await;
    let o = opened_for_files(&mut sink, "Office PC").await;
    let p = super::feed::Pictures {
        count: 1,
        index: 0,
        load: Arc::new(|_| Box::pin(async { Ok(vec![0]) })),
        render: Arc::new(|_, (w, h)| Ok(I420::filled(w, h, (100, 128, 128)))),
        coder: Coder::Pcm,
        blank: false,
    };
    let (s, mut states) = super::feed::stills(o, p).await.unwrap();
    let _ = states.recv().await;
    assert!(s
        .ask(tv::Ask::Cmd(json!({"do": "blank", "on": true})))
        .await
        .unwrap_err()
        .contains("cannot black"));
    sink.todo.send(Do::Teardown).unwrap();
    let end = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let v = states.recv().await.unwrap();
            if v["state"] == "stopped" {
                return v;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(end["reason"], "receiver");
}

// ---------- files decoded and encoded again (playback.rs) ----------

/// The encoder for the tests: x264 where it is (the same pictures on every machine), else the best here; None (said)
/// when nothing encodes.
fn file_encoder() -> Option<String> {
    let e = ["x264enc", "openh264enc", "vah264enc"]
        .into_iter()
        .find(|e| super::playback::encodes_for_tests(e))
        .map(String::from);
    if e.is_none() {
        eprintln!("no H.264 encoder in GStreamer here: skipped");
    }
    e
}

/// The next state the session tells, within 10 s.
async fn told(states: &mut mpsc::UnboundedReceiver<Value>, want: impl Fn(&Value) -> bool) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let v = states.recv().await.expect("the states ended");
            if want(&v) {
                return v;
            }
        }
    })
    .await
    .expect("no such state")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_video_file_plays_on_a_sink_encoded_here_and_obeys_its_controls() {
    let Some(enc) = file_encoder() else { return };
    let clip = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/media/clip-subs.mp4");
    let mut sink = FakeSink::start(profile("MSMiracastSink/10.0", MICROSOFT)).await;
    let o = opened_for_files(&mut sink, "Office PC").await;
    let ts = fake_sink::capture_in_background(sink.rtp.try_clone().unwrap());
    let p = super::playback::Play {
        item: clip.into(),
        title: "Holiday".into(),
        encoder: Some(enc.clone()),
        ..Default::default()
    };
    let (s, mut states) = super::playback::play(o, p).await.unwrap();
    let first = told(&mut states, |v| v["state"] == "playing").await;
    assert!(
        (first["dur"].as_f64().unwrap() - 9.0).abs() < 0.2,
        "{first}"
    );
    // A second of it: pictures at the mode's 60 (the clip's 24 made up to it), its sound as LPCM.
    tokio::time::sleep(Duration::from_millis(1200)).await;
    {
        let t = ts.lock().unwrap();
        assert!(t.errors.is_empty(), "{:?}", t.errors);
        assert!(t.video.len() > 40, "{} pictures", t.video.len());
        assert_eq!(t.video[0].nals()[..3], [9, 7, 8], "{:?}", t.video[0].nals());
        assert!(t.audio.len() > 50, "{} sound PES", t.audio.len());
        assert!(t.max_pcr_gap_ms() <= 40.0, "{}", t.max_pcr_gap_ms());
    }
    if let Some(d) = decoded(&ts) {
        assert!(d.len() > 40, "{} decoded", d.len());
        assert!(d.iter().all(|p| (p.w, p.h) == (640, 480)), "{:?}", d[0]);
    }
    // Paused: no pictures, the clock goes on.
    s.ask(tv::Ask::Cmd(json!({"do": "pause"}))).await.unwrap();
    let v = told(&mut states, |v| v["state"] == "paused").await;
    let at = v["pos"].as_f64().unwrap();
    assert!(at > 0.8, "{v}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (pictures, pcrs) = {
        let t = ts.lock().unwrap();
        (t.video.len(), t.pcrs.len())
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    {
        let t = ts.lock().unwrap();
        assert!(
            t.video.len() <= pictures + 1,
            "{} after {pictures}",
            t.video.len()
        );
        assert!(t.pcrs.len() > pcrs + 10, "the PCR stopped while paused");
    }
    // Sought near the end, playing again: a keyframe there, then it plays out and the session ends by itself.
    s.ask(tv::Ask::Cmd(json!({"do": "seek", "pos": 7.0})))
        .await
        .unwrap();
    s.ask(tv::Ask::Cmd(json!({"do": "play"}))).await.unwrap();
    let v = told(&mut states, |v| {
        v["state"] == "playing" && v["pos"].as_f64() >= Some(6.5)
    })
    .await;
    assert!(v["pos"].as_f64().unwrap() < 8.5, "{v}");
    // The sink asks for a keyframe: the encoder makes one.
    let idrs = |t: &fake_sink::Ts| t.video.iter().filter(|v| v.nals().contains(&5)).count();
    let before = idrs(&ts.lock().unwrap());
    sink.todo.send(Do::IdrRequest).unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        idrs(&ts.lock().unwrap()) > before,
        "no IDR after the sink asked"
    );
    assert!(s
        .ask(tv::Ask::Cmd(json!({"do": "rate", "rate": 2.0})))
        .await
        .is_err());
    let end = told(&mut states, |v| v["state"] == "stopped").await;
    assert_eq!(end["reason"], "ended", "{end}");
    sink.until(|s| *s == Seen::TeardownTrigger).await;
    assert!(
        ts.lock().unwrap().errors.is_empty(),
        "{:?}",
        ts.lock().unwrap().errors
    );
}

/// A WAV of `secs` seconds of a 440 Hz tone, 48 kHz stereo.
fn tone_wav(secs: u32) -> std::path::PathBuf {
    let n = 48_000 * secs;
    let mut w = Vec::with_capacity(44 + n as usize * 4);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + n * 4).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&[16, 0, 0, 0, 1, 0, 2, 0]);
    w.extend_from_slice(&48_000u32.to_le_bytes());
    w.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
    w.extend_from_slice(&[4, 0, 16, 0]);
    w.extend_from_slice(b"data");
    w.extend_from_slice(&(n * 4).to_le_bytes());
    for i in 0..n {
        let v = ((i as f64 * 440.0 * std::f64::consts::TAU / 48_000.0).sin() * 8000.0) as i16;
        w.extend_from_slice(&v.to_le_bytes());
        w.extend_from_slice(&v.to_le_bytes());
    }
    let p = std::env::temp_dir().join(format!("luch-tone-{}.wav", uuid::Uuid::new_v4().simple()));
    std::fs::write(&p, w).unwrap();
    p
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_song_plays_on_a_sink_under_a_black_picture() {
    let Some(enc) = file_encoder() else { return };
    let wav = tone_wav(2);
    let mut sink = FakeSink::start(profile("MSMiracastSink/10.0", MICROSOFT)).await;
    let o = opened_for_files(&mut sink, "Office PC").await;
    let ts = fake_sink::capture_in_background(sink.rtp.try_clone().unwrap());
    let p = super::playback::Play {
        item: wav.to_string_lossy().into_owned(),
        encoder: Some(enc),
        ..Default::default()
    };
    let (_s, mut states) = super::playback::play(o, p).await.unwrap();
    told(&mut states, |v| v["state"] == "playing").await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    {
        let t = ts.lock().unwrap();
        assert!(t.errors.is_empty(), "{:?}", t.errors);
        assert!(t.audio.len() > 40, "{} sound PES", t.audio.len());
        assert_eq!(t.video[0].nals(), [9, 7, 8, 5]);
        assert!(t.video.len() > 20, "{} pictures", t.video.len());
        // The sound is the tone, as LPCM: not silence.
        let loud = t
            .audio
            .iter()
            .any(|a| a.payload.iter().skip(4).any(|&b| b > 0x10 && b < 0xf0));
        assert!(loud);
    }
    if let Some(d) = decoded(&ts) {
        assert!(d.iter().all(|p| (p.luma - 16.0).abs() < 1.5), "{:?}", d[0]);
    }
    let end = told(&mut states, |v| v["state"] == "stopped").await;
    assert_eq!(end["reason"], "ended", "{end}");
    let _ = std::fs::remove_file(wav);
}

/// A link: fetched here (GStreamer's HTTP source) with the headers its page gave, played as a file is; StopCast ends it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_link_is_fetched_here_with_its_pages_headers_and_played() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let Some(enc) = file_encoder() else { return };
    gstreamer::init().unwrap();
    if gstreamer::ElementFactory::find("souphttpsrc").is_none() {
        return eprintln!("no souphttpsrc in GStreamer here: skipped");
    }
    let clip = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/media/clip-ts.ts"
    ))
    .unwrap();
    let web = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/film.ts", web.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let asked = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = web.accept().await {
                let mut req = Vec::new();
                let mut b = [0u8; 4096];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match c.read(&mut b).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => req.extend_from_slice(&b[..n]),
                    }
                }
                asked
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&req).into_owned());
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    clip.len()
                );
                let _ = c.write_all(head.as_bytes()).await;
                let _ = c.write_all(&clip).await;
            }
        });
    }
    let mut sink = FakeSink::start(profile("MSMiracastSink/10.0", MICROSOFT)).await;
    let o = opened_for_files(&mut sink, "Office PC").await;
    let ts = fake_sink::capture_in_background(sink.rtp.try_clone().unwrap());
    let p = super::playback::Play {
        item: url,
        headers: vec![
            ("Referer".into(), "https://example.com/watch".into()),
            ("User-Agent".into(), "Luch test".into()),
        ],
        encoder: Some(enc),
        ..Default::default()
    };
    let (s, mut states) = super::playback::play(o, p).await.unwrap();
    told(&mut states, |v| v["state"] == "playing").await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    {
        let t = ts.lock().unwrap();
        assert!(t.errors.is_empty(), "{:?}", t.errors);
        assert!(t.video.len() > 30, "{} pictures", t.video.len());
        assert!(t.audio.len() > 40, "{} sound PES", t.audio.len());
    }
    let req = asked.lock().unwrap()[0].to_ascii_lowercase();
    assert!(req.contains("referer: https://example.com/watch"), "{req}");
    assert!(req.contains("user-agent: luch test"), "{req}");
    s.ask(tv::Ask::Stop).await.unwrap();
    sink.until(|s| *s == Seen::TeardownTrigger).await;
    let end = told(&mut states, |v| v["state"] == "stopped").await;
    assert_eq!(end["reason"], "sender");
}
