//! The types against protocol/schema: the same fields, every example read and written back as it was, what older
//! versions sent read with the meaning protocol/legacy gives it, and the jsonschema crate agreeing with check.py.

use std::path::PathBuf;

use serde_json::{json, Value};

use super::*;
use crate::schema;

const MESSAGES: [&str; 21] = [
    "contacts",
    "welcome",
    "hello",
    "display",
    "start",
    "error",
    "device",
    "screen_request",
    "screen_answer",
    "show_state",
    "media_cmd",
    "report_started",
    "sender_stats",
    "camera_start",
    "camera_state",
    "camera_set",
    "calls",
    "call_cmd",
    "call_voice",
    "calls_setup",
    "calls_bt",
];

fn protocol() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("protocol")
}

/// The JSON files of protocol/<kind>/<message>, by name.
fn files(kind: &str, message: &str) -> Vec<(String, Value)> {
    let dir = protocol().join(kind).join(message);
    let Ok(read) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out: Vec<(String, Value)> = read
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .map(|p| {
            let text = std::fs::read_to_string(&p).unwrap();
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            (name, serde_json::from_str(&text).unwrap())
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Numbers as f64, so that 2 and 2.0 compare equal (a type writes a density or a level as a float).
fn same_numbers(v: &Value) -> Value {
    match v {
        Value::Number(n) => json!(n.as_f64()),
        Value::Array(a) => Value::Array(a.iter().map(same_numbers).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, v)| (k.clone(), same_numbers(v)))
                .collect(),
        ),
        v => v.clone(),
    }
}

/// `message` read into its type and written back.
fn through_type(message: &str, v: &Value) -> Value {
    match message {
        "welcome" => Welcome::read(v).to_value(),
        "hello" => Hello::read(v).to_value(),
        "display" => DisplayMessage::read(v).to_value(),
        "start" => Start::read(v).to_value(),
        "error" => Error::read(v).to_value(),
        "device" => DeviceMessage::read(v).to_value(),
        "screen_request" => ScreenRequest::read(v).to_value(),
        "screen_answer" => ScreenAnswer::read(v).to_value(),
        "show_state" => ShowState::read(v).to_value(),
        "media_cmd" => MediaCmd::read(v).to_value(),
        "report_started" => ReportStarted::read(v).to_value(),
        "sender_stats" => SenderStats::read(v).to_value(),
        "camera_start" => CameraStart::read(v).to_value(),
        "camera_state" => CameraState::read(v).to_value(),
        "camera_set" => CameraSet::read(v).to_value(),
        "calls" => crate::calls::Calls::read(v).to_value(),
        "call_cmd" => crate::calls::CallCmd::read(v).to_value(),
        "call_voice" => crate::calls::CallVoice::read(v).to_value(),
        "calls_setup" => crate::calls::CallsSetup::read(v).to_value(),
        "calls_bt" => crate::calls::CallsBt::read(v).to_value(),
        // luchd reads it into its own types (calls/book.rs) and tests them there.
        "contacts" => v.clone(),
        _ => unreachable!(),
    }
}

#[test]
fn every_example_reads_into_its_type_and_back_unchanged() {
    let mut seen = 0;
    for m in MESSAGES {
        for (name, v) in files("examples", m) {
            let mut v = v;
            // A null bench is left out when written: both mean "not measured yet".
            if v["bench"].is_null() {
                if let Some(o) = v.as_object_mut() {
                    o.remove("bench");
                }
            }
            assert_eq!(
                same_numbers(&through_type(m, &v)),
                same_numbers(&v),
                "examples/{m}/{name}"
            );
            seen += 1;
        }
    }
    assert!(
        seen >= 15,
        "found {seen} examples in {}",
        protocol().display()
    );
}

#[test]
fn the_validator_here_agrees_with_check_py() {
    for m in MESSAGES {
        for (name, v) in files("examples", m) {
            assert_eq!(
                schema::errors(m, &v),
                Vec::<String>::new(),
                "examples/{m}/{name}"
            );
        }
        for kind in ["invalid", "legacy"] {
            for (name, v) in files(kind, m) {
                assert!(
                    !schema::errors(m, &v).is_empty(),
                    "{kind}/{m}/{name} should not validate"
                );
            }
        }
    }
}

#[test]
fn what_older_receivers_sent_reads_as_legacy_says() {
    let all = files("legacy", "welcome");
    assert!(all.len() >= 3);
    for (name, v) in &all {
        let w = Welcome::read(v);
        // Everything but the old forms reads as it was.
        assert_eq!(w.id, v["id"].as_str().unwrap(), "{name}");
        assert_eq!(
            w.display().current.as_deref(),
            v["hw"]["display"]["current"].as_str(),
            "{name}"
        );
        match v["hw"]["display"]["hdr"] {
            Value::Bool(false) => {
                assert_eq!(w.display().hdr, Some(vec![]), "{name}: false is none")
            }
            Value::Bool(true) => {
                assert_eq!(w.display().hdr, Some(vec![HDR10.to_string()]), "{name}")
            }
            _ => {}
        }
        if v["volume"].is_null() && v.get("volume").is_some() {
            assert_eq!(w.volume, None, "{name}: null is left out");
        }
        // Written again, it is what a receiver may send now.
        schema::assert_valid("welcome", &w.to_value());
    }
    let w = Welcome::read(&json!({"hw": {"display": {"hdr": true}}}));
    assert_eq!(w.display().hdr, Some(vec!["hdr10".to_string()]));
}

#[test]
fn a_field_of_the_wrong_type_reads_as_absent_and_the_rest_as_usual() {
    let w = Welcome::read(
        &json!({"t": "welcome", "v": 1, "id": "x", "name": "TV", "max": 1920,
        "hw": {"display": {"current": "1920x1080@60", "output": 3840, "rotation": "90", "density": "2"},
               "video": {"video/avc": true, "video/hevc": {"2160p60": "yes", "max": "3840x2160"}}},
        "bench": {"prefer": null, "video/avc": {"ms": "fast"}, "video/hevc": {"ms": 5.2}}}),
    );
    assert_eq!((w.v, w.id.as_str(), w.max.as_deref()), (1, "x", None));
    let d = w.display();
    assert_eq!(
        (d.current.as_deref(), d.output, d.rotation, d.density),
        (Some("1920x1080@60"), None, None, None)
    );
    // A decoder entry of the wrong type is left out; the others read.
    assert!(w.video_decoder("video/avc").is_none());
    // So is a list's entry: the good modes stay.
    let listed = Welcome::read(&json!({"t": "welcome", "v": 1, "id": "x", "name": "TV",
        "decoders": ["video/avc", 7, "video/hevc"],
        "hw": {"display": {"modes": ["3840x2160@60", null, "1920x1080@60"]}, "audio": "audio/opus"}}));
    assert_eq!(
        listed.decoders,
        Some(vec!["video/avc".to_string(), "video/hevc".to_string()])
    );
    assert_eq!(
        listed.display().modes,
        Some(vec!["3840x2160@60".to_string(), "1920x1080@60".to_string()])
    );
    assert_eq!(listed.hw.as_ref().and_then(|h| h.audio.clone()), None);
    let hevc = w.video_decoder("video/hevc").unwrap();
    assert_eq!(
        (hevc.p2160_60, hevc.max.as_deref()),
        (None, Some("3840x2160"))
    );
    let bench = w.bench.unwrap();
    assert_eq!(bench.prefer, None);
    assert_eq!(bench.results["video/hevc"].ms, Some(5.2));
    assert_eq!(bench.results["video/avc"].ms, None);
    // Not a welcome at all: an empty one, not a panic.
    assert_eq!(Welcome::read(&json!("nonsense")), Welcome::default());
}

/// The battery message (PROTOCOL.md 4e): a battery out of range or of the wrong type reads as absent, as no battery.
#[test]
fn a_device_message_reads_its_battery_only_in_range() {
    let d = DeviceMessage::read(&json!({"t": "device", "battery": 79, "charging": false}));
    assert_eq!((d.battery, d.charging), (Some(79), false));
    let on_mains = DeviceMessage::read(&json!({"t": "device", "charging": true}));
    assert_eq!((on_mains.battery, on_mains.charging), (None, true));
    for bad in [json!(101), json!(-1), json!("50"), json!(50.5)] {
        let d = DeviceMessage::read(&json!({"t": "device", "battery": bad, "charging": true}));
        assert_eq!(d.battery, None, "{bad}");
        assert!(!schema::errors(
            "device",
            &json!({"t": "device", "battery": bad, "charging": true})
        )
        .is_empty());
    }
}

/// A chromaticity is [x, y], two numbers (start.json's xy): a list of another length reads as absent, never cut or
/// padded, and only that point is lost.
#[test]
fn a_chromaticity_of_another_length_reads_as_absent() {
    for bad in [json!([0.708]), json!([0.708, 0.292, 0.1]), json!([])] {
        let s = Start::read(&json!({"t": "start", "mode": "mirror",
            "video": {"codec": "video/hevc", "width": 1920, "height": 1080, "fps": 60,
                      "color": {"primaries": "bt2020", "transfer": "pq", "matrix": "bt2020nc", "range": "limited",
                                "bits": 10, "hdr_meta": {"mastering": {"r": bad, "g": [0.17, 0.797]}}}}}));
        let m = s
            .video
            .unwrap()
            .color
            .unwrap()
            .hdr_meta
            .unwrap()
            .mastering
            .unwrap();
        assert_eq!((m.r, m.g), (None, Some([0.17, 0.797])), "{bad}");
    }
}

fn rates(r: &[(&str, u32)]) -> BTreeMap<String, u32> {
    r.iter().map(|(k, v)| (k.to_string(), *v)).collect()
}

/// hw.play and an error's format read as the schema has them, so that what was read writes back valid: a rate
/// between the steps, a size not in the list or a value of the wrong type is left out; a codec without a required
/// field, under a name that is no video MIME type, or not an object is left out; an enum's other values, `v` other
/// than 1, sizes below 1 and repeats too.
#[test]
fn play_and_format_read_leniently() {
    let w = Welcome::read(
        &json!({"t": "welcome", "v": 1, "id": "x", "name": "TV", "hw": {"play": {"v": 2, "video": {
        "video/avc": {"decoder": "c2.mtk.avc.decoder", "hw": true, "max": "1920x1080", "max_fps": 45,
            "fps": {"1080": 45, "720": 60, "4320": 30, "480": "60"}, "lowered": {"1080": 60, "720": 7},
            "by": "guessed", "profiles": ["main", "main", 3], "hdr": ["dolby_vision", "hdr10", "hdr10"],
            "fallback": {"decoder": 3, "hw": false, "max": "", "max_fps": 0, "fps": {}}},
        "video/hevc": "c2.mtk.hevc.decoder",
        "video/av01": {"decoder": "d", "hw": true, "max": "4k", "max_fps": 60, "fps": {}},
        "video/x-vnd.on2.vp9": {"decoder": "d", "hw": true, "max_fps": 60, "fps": {}},
        "video/x-vnd.on2.vp8": {"decoder": "d", "hw": true, "max": "", "max_fps": 0, "fps": []},
        "VIDEO/AVC": {"decoder": "d", "hw": true, "max": "", "max_fps": 0, "fps": {}},
        "audio/opus": {"decoder": "d", "hw": true, "max": "", "max_fps": 0, "fps": {}}}}}}),
    );
    let play = w.hw.as_ref().unwrap().play.as_ref().unwrap();
    assert_eq!(play.v, None, "v is 1 or nothing");
    assert_eq!(
        play.video.as_ref().unwrap().keys().collect::<Vec<_>>(),
        ["video/avc"],
        "only a whole entry under a video MIME type reads"
    );
    let avc = w.play("video/avc").unwrap();
    assert_eq!(avc.decoder, "c2.mtk.avc.decoder");
    assert_eq!(
        avc.max_fps, 45,
        "max_fps is any whole number, as the schema has it"
    );
    assert_eq!(avc.fps, rates(&[("720", 60)]));
    assert_eq!(avc.lowered, Some(rates(&[("1080", 60)])));
    assert_eq!(avc.by, None);
    assert_eq!(avc.profiles.as_deref(), Some(&["main".to_string()][..]));
    assert_eq!(avc.hdr.as_deref(), Some(&["hdr10".to_string()][..]));
    assert_eq!(
        avc.fallback, None,
        "a fallback without its decoder's name is not read"
    );
    // A whole number may be written as a float, as JSON Schema's integer allows; past u32 it is absent (a
    // fallback without its max_fps is not read).
    let w2 = Welcome::read(
        &json!({"hw": {"play": {"v": 1.0, "video": {"video/avc": {"decoder": "d", "hw": true,
        "max": "1920x1080", "max_fps": 60.0, "fps": {"1080": 60.0}, "fallback": {"decoder": "s", "hw": false,
        "max": "", "max_fps": 5000000000u64, "fps": {}}}}}}}),
    );
    let avc2 = w2.play("video/avc").unwrap();
    assert_eq!(w2.hw.as_ref().unwrap().play.as_ref().unwrap().v, Some(1));
    assert_eq!(
        (avc2.max_fps, avc2.fps.clone()),
        (60, rates(&[("1080", 60)]))
    );
    assert_eq!(avc2.fallback, None);
    assert_eq!(
        Error::read(&json!({"format": {"codec": "video/avc", "w": 5000000000u64, "h": 1e20}}))
            .format
            .map(|f| (f.w, f.h)),
        Some((None, None))
    );
    assert_eq!(
        Error::read(&json!({"format": {"codec": "video/avc", "w": 1920.0}}))
            .format
            .unwrap()
            .w,
        Some(1920)
    );
    schema::assert_valid("welcome", &w.to_value());

    let e = Error::read(
        &json!({"t": "error", "code": "media_failed", "why": "cannot_decode",
        "format": {"codec": "video/x-vnd.on2.vp9", "w": "3840", "h": 2160, "fps": 30}}),
    );
    let f = e.format.clone().unwrap();
    assert_eq!(
        (f.codec.as_str(), f.w, f.h, f.fps),
        ("video/x-vnd.on2.vp9", None, Some(2160), Some(30.0))
    );
    assert_eq!(e.why.as_deref(), Some("cannot_decode"));
    schema::assert_valid("error", &e.to_value());
    for bad in [
        json!("vp9"),
        json!({}),
        json!({"w": 3840}),
        json!({"codec": 7}),
        json!({"codec": "VP9"}),
    ] {
        let e = Error::read(&json!({"t": "error", "code": "media_failed", "format": bad}));
        assert_eq!(e.format, None, "{bad}");
        schema::assert_valid("error", &e.to_value());
    }
    let e = Error::read(
        &json!({"t": "error", "code": "media_failed", "why": "Cannot Decode",
        "format": {"codec": "video/avc", "w": 0, "h": 0, "fps": -5}}),
    );
    assert_eq!(e.why, None);
    assert_eq!(
        e.format.as_ref().map(|f| (f.w, f.h, f.fps)),
        Some((None, None, None))
    );
    schema::assert_valid("error", &e.to_value());
}

/// hw.play.audio reads entry by entry: a way not named, a name that is no sound MIME type or a value that is no
/// object is left out, the rest kept.
#[test]
fn play_audio_reads_leniently() {
    let w = Welcome::read(&json!({"hw": {"play": {"v": 1, "audio": {
        "audio/ac3": {"by": "passthrough"}, "audio/vnd.dts": {"by": "ext"}, "audio/mp4a-latm": {"by": "decoder"},
        "audio/true-hd": {"by": "software"}, "video/avc": {"by": "decoder"}, "audio/flac": "decoder",
        "audio/opus": {}}}}}));
    let audio = w.hw.unwrap().play.unwrap().audio.unwrap();
    assert_eq!(
        audio
            .iter()
            .map(|(k, v)| (k.as_str(), v.by.as_str()))
            .collect::<Vec<_>>(),
        [
            ("audio/ac3", "passthrough"),
            ("audio/mp4a-latm", "decoder"),
            ("audio/vnd.dts", "ext")
        ]
    );
    let none = Welcome::read(&json!({"hw": {"play": {"v": 1, "audio": []}}}));
    assert_eq!(none.hw.unwrap().play.unwrap().audio, None);
}

/// sender_stats (PROTOCOL.md 4, "When sound comes and no picture"): a capture the schema does not name, a negative
/// number or a size of another form reads as absent, so what was read writes back valid; null rtt_ms stays null.
#[test]
fn sender_stats_reads_leniently() {
    let s = SenderStats::read(
        &json!({"t": "sender_stats", "rtt_ms": null, "fps": 0, "capture": "app_hidden"}),
    );
    assert_eq!(
        (s.rtt_ms, s.fps, s.capture.as_deref()),
        (Some(None), Some(0.0), Some(CAPTURE_APP_HIDDEN))
    );
    for (_, v) in files("invalid", "sender_stats") {
        let back = SenderStats::read(&v).to_value();
        assert_eq!(
            schema::errors("sender_stats", &back),
            Vec::<String>::new(),
            "{v} read back: {back}"
        );
    }
    let odd = SenderStats::read(
        &json!({"fps": -1, "capture": "hidden", "res": "1920*1080", "encoder": 3}),
    );
    assert_eq!(odd, SenderStats::default());
}

/// The wrong hw.play, error format and chromaticities of protocol/invalid read as something valid: what these
/// types read writes back as the schema has it. (The older fields keep the crate's rule of reading a value of the
/// right type as it is: `"rotation": 45` reads as 45.)
#[test]
fn wrong_play_format_and_xy_read_as_something_valid() {
    let mut seen = 0;
    for (m, name) in [
        ("welcome", "play-rate-not-a-step.json"),
        ("error", "format-with-detail.json"),
        ("start", "xy-one-number.json"),
        ("start", "xy-three-numbers.json"),
    ] {
        let (_, v) = files("invalid", m)
            .into_iter()
            .find(|(n, _)| n == name)
            .unwrap_or_else(|| panic!("invalid/{m}/{name}"));
        let back = through_type(m, &v);
        assert_eq!(
            schema::errors(m, &back),
            Vec::<String>::new(),
            "invalid/{m}/{name} read back: {back}"
        );
        seen += 1;
    }
    assert_eq!(seen, 4);
}

/// A welcome with every field the type has, each as a receiver would send it.
fn every_field() -> Welcome {
    let decoder = VideoDecoder {
        decoder: Some("c2.mtk.hevc.decoder".into()),
        hardware: Some(true),
        max: Some("3840x2160".into()),
        p1080_60: Some(true),
        p1080_120: Some(false),
        p2160_30: Some(true),
        p2160_60: Some(true),
        ten_bit: Some(true),
        low_latency: Some(true),
    };
    let s = |v: &[&str]| Some(v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    Welcome {
        v: 1,
        id: "0b6f1c2a-5d1e-4c33-9a57-1f2e3d4c5b6a".into(),
        name: "Living room TV".into(),
        model: Some("TV".into()),
        app: Some("luchd/0.7".into()),
        tls_port: Some(47802),
        decoders: s(&["video/avc", "video/hevc"]),
        max: Some("3840x2160".into()),
        modes: s(&["mirror", "audio"]),
        apps: s(&["youtube"]),
        media_types: s(&["video/mp4"]),
        image_types: s(&["image/jpeg"]),
        sub_types: s(&["application/pgs"]),
        sleep: Some("on".into()),
        volume: Some(Volume {
            level: 40.0,
            muted: false,
        }),
        show: Some(every_show()),
        sdk: Some(34),
        limits: Some(Limits {
            audio_latency_ms: Some(20),
            limits: s(&["hdr_info"]),
        }),
        sync: Some(WelcomeSync {
            v: Some(1),
            clock: Some(true),
            probe: Some(true),
            mic: Some(false),
        }),
        hw: Some(Hardware {
            video: Some([("video/hevc".to_string(), decoder)].into()),
            audio: s(&["audio/opus", "audio/pcm"]),
            audio_red: Some(true),
            play: Some(Play {
                v: Some(1),
                video: Some(
                    [(
                        "video/hevc".to_string(),
                        PlayCodec {
                            decoder: "c2.mtk.hevc.decoder".into(),
                            hw: true,
                            max: "3840x2160".into(),
                            max_fps: 60,
                            fps: rates(&[("2160", 60), ("1080", 60)]),
                            by: Some("points".into()),
                            profiles: s(&["main", "main10"]),
                            ten_bit: Some(true),
                            hdr: s(&["hdr10"]),
                            lowered: Some(rates(&[("2160", 60)])),
                            fallback: Some(PlayDecoder {
                                decoder: "c2.android.hevc.decoder".into(),
                                hw: false,
                                max: "1920x1080".into(),
                                max_fps: 30,
                                fps: rates(&[("2160", 0), ("1080", 30)]),
                            }),
                        },
                    )]
                    .into(),
                ),
                audio: Some([("audio/vnd.dts".to_string(), PlaySound { by: "ext".into() })].into()),
            }),
            display: Some(Display {
                kind: Some("tv".into()),
                current: Some("1920x1080@60".into()),
                output: Some("3840x2160@60".into()),
                modes: s(&["3840x2160@60"]),
                rotation: Some(0),
                refresh: Some(60),
                density: Some(2.0),
                hdr: s(&["hdr10", "hlg"]),
                game_mode: Some(true),
                width: Some(3840),
                height: Some(2160),
            }),
            device: Some(Device {
                battery: Some(80),
                charge_mah: Some(4000),
                charging: Some(false),
                thermal: Some("light".into()),
                headroom: Some(0.4),
                power_save: Some(false),
                interactive: Some(true),
            }),
        }),
        camera: Some(Camera {
            v: 1,
            lenses: Some(vec![Lens {
                id: "0".into(),
                facing: "back".into(),
                max: Some("1920x1080".into()),
                fps: Some(vec![30, 60]),
                torch: Some(true),
                zoom: Some(8.0),
            }]),
            video: s(&["video/hevc", "video/avc"]),
            audio: s(&["audio/pcm", "audio/opus"]),
        }),
        input: s(&["touch", "keyboard"]),
        input_sealed: Some(true),
        touch_points: Some(10),
        bench: Some(Bench {
            prefer: Some("video/hevc".into()),
            res: Some("1920x1080".into()),
            key: Some("34/x/0.7".into()),
            results: [(
                "video/hevc".to_string(),
                BenchResult {
                    ms: Some(5.2),
                    p95: Some(6.0),
                    frames: Some(115),
                    decoder: Some("c2.mtk.hevc.decoder".into()),
                    error: None,
                },
            )]
            .into(),
        }),
        probe: Some(true),
        token: Some("ok".into()),
        calls: Some(crate::calls::WelcomeCalls {
            v: 1,
            mode: Some("voice".into()),
            can: vec!["answer".into(), "dial".into()],
            voice: Some(vec!["luch".into()]),
            bt_name: Some("Pixel 8".into()),
        }),
    }
}

/// A show with every field, as a receiver would send it to a paired sender.
fn every_show() -> Show {
    Show {
        kind: "media".into(),
        from: Some(ShowFrom {
            id: "5f0c3a52-8d7e-4c1b-9a51-2b7d0e9f4c10".into(),
            name: Some("Linux Laptop".into()),
        }),
        title: Some("Big Buck Bunny".into()),
        state: Some("playing".into()),
        pos: Some(12.5),
        dur: Some(Some(596.5)),
        rate: Some(1.0),
        live: Some(false),
        at: Some(0),
        of: Some(1),
        can: Some(vec!["pause".into(), "stop".into()]),
    }
}

/// The fields the schema names for each object of `value`, against the ones `value` has: the same, at every level.
/// Maps keyed by MIME type (patternProperties, additionalProperties schemas) are walked into, not compared.
fn same_fields(root: &Value, node: &Value, value: &Value, at: &str, missing: &mut Vec<String>) {
    // A piece of common.json (the show) is walked in there, its own `$ref`s against it.
    if let Some(path) = node["$ref"]
        .as_str()
        .and_then(|r| r.strip_prefix("common.json#/"))
    {
        let common = schema::schema("common");
        let piece = path.split('/').fold(&common, |n, k| &n[k]).clone();
        return same_fields(&common, &piece, value, at, missing);
    }
    let node = resolve(root, node);
    for key in ["oneOf", "anyOf"] {
        if let Some(alts) = node[key].as_array() {
            for alt in alts.iter().map(|a| resolve(root, a)) {
                if alt["type"] == value_type(value)
                    || alt.get("properties").is_some() && value.is_object()
                {
                    same_fields(root, &alt, value, at, missing);
                    return;
                }
            }
        }
    }
    let Some(obj) = value.as_object() else { return };
    if let Some(props) = node["properties"].as_object() {
        for k in props.keys() {
            if !obj.contains_key(k) {
                missing.push(format!("{at}/{k}: in the schema, not in the type"));
            }
        }
        for (k, v) in obj {
            match props.get(k) {
                Some(p) => same_fields(root, p, v, &format!("{at}/{k}"), missing),
                None => match node["patternProperties"]
                    .as_object()
                    .and_then(|pp| pp.values().next())
                {
                    Some(p) => same_fields(root, p, v, &format!("{at}/{k}"), missing),
                    None => missing.push(format!("{at}/{k}: in the type, not in the schema")),
                },
            }
        }
    } else if let Some(each) = node.get("additionalProperties").filter(|a| a.is_object()) {
        for (k, v) in obj {
            same_fields(root, each, v, &format!("{at}/{k}"), missing);
        }
    }
}

fn value_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Object(_) => "object",
        _ => "",
    }
}

/// A `$ref` within the schema followed (`same_fields` follows those into `common.json`).
fn resolve(root: &Value, node: &Value) -> Value {
    match node["$ref"].as_str().and_then(|r| r.strip_prefix("#/")) {
        Some(path) => resolve(root, path.split('/').fold(root, |n, k| &n[k])),
        None => node.clone(),
    }
}

#[test]
fn the_welcome_type_has_every_field_of_the_schema_and_no_other() {
    let w = every_field().to_value();
    schema::assert_valid("welcome", &w);
    let root = schema::schema("welcome");
    let mut faults = Vec::new();
    same_fields(&root, &root, &w, "", &mut faults);
    assert_eq!(faults, Vec::<String>::new());
    // And the comparison does see a field the type would not have, or one the schema does not name.
    let mut less = w.clone();
    less["hw"]["display"]
        .as_object_mut()
        .unwrap()
        .remove("output");
    less["hw"]["display"]["hdr_types"] = json!([]);
    same_fields(&root, &root, &less, "", &mut faults);
    assert_eq!(
        faults,
        [
            "/hw/display/output: in the schema, not in the type",
            "/hw/display/hdr_types: in the type, not in the schema"
        ]
    );
}

#[test]
fn the_other_types_have_every_field_of_their_schemas() {
    let s = |v: &str| Some(v.to_string());
    let hello = Hello {
        v: 1,
        id: "x".into(),
        name: "L".into(),
        app: s("luchd/0.7"),
        want: Some(vec!["mirror".into()]),
        probe: Some(true),
        token: s("0badf00d"),
        pair: Some(true),
        via: s("ble"),
    };
    let display = DisplayMessage {
        current: "1920x1080@60".into(),
        output: s("3840x2160@60"),
        rotation: Some(0),
    };
    let error = Error {
        code: "busy".into(),
        for_t: s("probe"),
        detail: s("Someone else is showing"),
        id: s("p7"),
        why: s("cannot_decode"),
        format: Some(ErrorFormat {
            codec: "video/x-vnd.on2.vp9".into(),
            w: Some(3840),
            h: Some(2160),
            fps: Some(30.0),
        }),
        sleep: s("off"),
    };
    let start = Start {
        mode: "mirror".into(),
        video: Some(StartVideo {
            codec: "video/hevc".into(),
            width: 1920,
            height: 1080,
            fps: 60,
            operating_rate: Some(true),
            color: Some(StartColor {
                primaries: "bt2020".into(),
                transfer: "pq".into(),
                matrix: "bt2020nc".into(),
                range: "limited".into(),
                bits: 10,
                hdr_meta: Some(StartHdrMeta {
                    max_cll: Some(1000.0),
                    max_fall: Some(400.0),
                    mastering: Some(StartMastering {
                        r: Some([0.708, 0.292]),
                        g: Some([0.17, 0.797]),
                        b: Some([0.131, 0.046]),
                        white: Some([0.3127, 0.329]),
                        max_nits: Some(1000.0),
                        min_nits: Some(0.0001),
                    }),
                }),
            }),
        }),
        audio: Some(StartAudio {
            codec: s("audio/opus"),
            rate: Some(48000),
            channels: Some(2),
            frame_ms: Some(5.0),
            sync: Some(true),
        }),
        watch_device: Some(true),
        group: Some(
            json!({"id": "g1", "timeline": 7, "role": "both", "mode": "watch", "tolerance_ms": 20.0,
            "offset_ms": 0.0}),
        ),
    };
    let device = DeviceMessage {
        battery: Some(79),
        charging: false,
    };
    let request = ScreenRequest {
        id: "6f1c2a9e-4b7d-4e3a-9c21-0d5e8f7a6b13".into(),
        name: "Living room TV".into(),
        app: Some("luch-android/0.5.3".into()),
    };
    let started = ReportStarted {
        id: "6f1c2a9e-4b7d-4e3a-9c21-0d5e8f7a6b13".into(),
        name: "Living room TV".into(),
        report: "0123456789abcdef0123456789abcdef".into(),
        app: Some("luch-android/0.6.3".into()),
    };
    let refused = ScreenAnswer {
        answer: "no".into(),
        reason: Some("busy".into()),
        retry_s: Some(30),
        detail: Some("Another TV is asking".into()),
        remembered: None,
    };
    let remembered = ScreenAnswer {
        answer: "yes".into(),
        remembered: Some(true),
        ..ScreenAnswer::default()
    };
    // A refusal and a remembered yes never share their fields (the schema's allOf): between them, all of them.
    schema::assert_valid("screen_answer", &remembered.to_value());
    schema::assert_valid("screen_answer", &refused.to_value());
    let mut both: Vec<String> = [refused.to_value(), remembered.to_value()]
        .iter()
        .flat_map(|v| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>())
        .collect();
    both.sort();
    both.dedup();
    let mut named: Vec<String> = schema::schema("screen_answer")["properties"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    named.sort();
    assert_eq!(both, named, "screen_answer");
    let show = ShowState {
        show: Some(every_show()),
    };
    let cmd = MediaCmd {
        do_: "sub".into(),
        pos: Some(1.0),
        by: Some(-10.0),
        rate: Some(1.5),
        id: Some(None),
    };
    let stats = SenderStats {
        rtt_ms: Some(Some(4.2)),
        host_ms: Some(6.1),
        fps: Some(60.0),
        mbps: Some(8.4),
        encoder: s("h264_vaapi"),
        res: s("1920x1080"),
        virtual_monitor: Some(false),
        capture: s(CAPTURE_SCREEN_OFF),
    };
    let camera_start = CameraStart {
        video: Some(CameraWant {
            lens: s("back"),
            width: Some(1280),
            height: Some(720),
            fps: Some(30),
            codecs: vec!["video/hevc".into(), "video/avc".into()],
        }),
        audio: Some(CameraSound {
            codecs: vec!["audio/pcm".into()],
        }),
        video_port: Some(47910),
        audio_port: Some(47911),
        crypt: "aes-128-gcm".into(),
        key: "AAECAwQFBgcICQoLDA0ODw==".into(),
    };
    let camera_set = CameraSet {
        lens: s("front"),
        torch: Some(true),
        zoom: Some(2.0),
        width: Some(1920),
        height: Some(1080),
        fps: Some(30),
    };
    // On and off never share their fields (the schema's allOf): between them, all of them.
    let camera_on = CameraState {
        state: "on".into(),
        video: Some(CameraVideo {
            codec: "video/hevc".into(),
            width: 1280,
            height: 720,
            fps: 30,
            lens: s("0"),
            facing: s("back"),
            torch: Some(false),
            zoom: Some(1.0),
            rotation: Some(90),
            mirrored: Some(false),
            encoder: s("c2.exynos.hevc.encoder"),
        }),
        audio: Some(CameraAudio {
            codec: "audio/pcm".into(),
            rate: 48000,
            channels: 1,
            frame_ms: 5.0,
        }),
        remembered: Some(true),
        ..CameraState::default()
    };
    let camera_off = CameraState {
        state: "off".into(),
        reason: s("busy"),
        detail: s("Office PC is using the camera"),
        ..CameraState::default()
    };
    schema::assert_valid("camera_state", &camera_on.to_value());
    schema::assert_valid("camera_state", &camera_off.to_value());
    let mut merged = camera_on.to_value();
    for (k, v) in camera_off.to_value().as_object().unwrap() {
        merged[k.as_str()] = v.clone();
    }
    let root = schema::schema("camera_state");
    let mut faults = Vec::new();
    same_fields(&root, &root, &merged, "", &mut faults);
    assert_eq!(faults, Vec::<String>::new(), "camera_state");
    for (m, v) in [
        ("camera_start", camera_start.to_value()),
        ("camera_set", camera_set.to_value()),
        ("sender_stats", stats.to_value()),
        ("show_state", show.to_value()),
        ("media_cmd", cmd.to_value()),
        ("screen_request", request.to_value()),
        ("report_started", started.to_value()),
        ("device", device.to_value()),
        ("hello", hello.to_value()),
        ("display", display.to_value()),
        ("error", error.to_value()),
        ("start", start.to_value()),
    ] {
        schema::assert_valid(m, &v);
        let root = schema::schema(m);
        let mut faults = Vec::new();
        same_fields(&root, &root, &v, "", &mut faults);
        assert_eq!(faults, Vec::<String>::new(), "{m}");
    }
}

#[test]
fn what_luch_proto_builds_validates() {
    schema::assert_valid(
        "hello",
        &crate::control::hello("id-1", "Linux Laptop", &["mirror"]),
    );
    let video = crate::control::Video {
        codec: "video/hevc",
        width: 1920,
        height: 1080,
        fps: 60,
    };
    let audio = json!({"codec": "audio/opus", "rate": 48000, "channels": 2, "frame_ms": 5});
    let mut s = crate::control::start(Some(&video), Some(&audio));
    crate::control::watch_device(&mut s, true);
    schema::assert_valid("start", &s);
    schema::assert_valid("start", &crate::control::start(None, Some(&audio)));
}

/// hw.display.output (PROTOCOL.md 5): only the Android receiver sends it (Android 6+), the mode its screen really runs
/// at; a welcome or display message without it is read as `current`. Sizes read by rule 1 of section 5.
#[test]
fn output_reads_and_sizes_read_as_protocol_5_says() {
    let tv = Welcome::read(&json!({"t": "welcome", "v": 1, "id": "x", "name": "TV",
        "hw": {"display": {"current": "1920x1080@60", "output": "3840x2160@60"}}}));
    assert_eq!(tv.display().output.as_deref(), Some("3840x2160@60"));
    let mac = Welcome::read(&json!({"t": "welcome", "v": 1, "id": "x", "name": "Mac",
        "hw": {"display": {"current": "2560x1440@60"}}}));
    assert_eq!(mac.display().output, None);
    let turned = DisplayMessage::read(
        &json!({"t": "display", "current": "2404x1080@120", "output": "2992x1344@120", "rotation": 90}),
    );
    assert_eq!(turned.output.as_deref(), Some("2992x1344@120"));
    assert_eq!(size_of("3840x2160@60"), Some((3840, 2160)));
    assert_eq!(size_of("3840X2160"), Some((3840, 2160)));
    assert_eq!(size_of("1920x1080"), Some((1920, 1080)));
    for bad in [
        "0x1080",
        "1920x0",
        "1920",
        "x1080",
        "1920x-1",
        "1920.5x1080",
        "+1920x1080",
        " 1920x1080",
        "",
    ] {
        assert_eq!(size_of(bad), None, "{bad}");
    }
}

/// The show (PROTOCOL.md 4o): null is kept apart from left out where the schema allows it (a live stream's `dur`,
/// subtitles off), a value of the wrong type reads as absent, and a push whose show is not an object carries none.
#[test]
fn a_show_and_a_media_cmd_read_as_the_schema_has_them() {
    let s = ShowState::read(
        &json!({"t": "show_state", "show": {"kind": "media", "dur": null, "at": 2.0,
        "of": "12", "title": 3, "from": {"id": "x"}}}),
    )
    .show
    .unwrap();
    assert_eq!(
        (s.dur, s.at, s.of, s.title, s.from.unwrap().name),
        (Some(None), Some(2), None, None, None)
    );
    assert_eq!(
        Show::read(&json!({"kind": "media", "dur": 5})).dur,
        Some(Some(5.0))
    );
    assert_eq!(Show::read(&json!({"kind": "media"})).dur, None);
    for none in [
        json!({"t": "show_state"}),
        json!({"t": "show_state", "show": "busy"}),
    ] {
        assert_eq!(ShowState::read(&none).show, None, "{none}");
    }
    let off = MediaCmd::read(&json!({"t": "media_cmd", "do": "sub", "id": null}));
    assert_eq!((off.do_.as_str(), off.id), ("sub", Some(None)));
    let skip = MediaCmd {
        do_: "skip".into(),
        by: Some(10.0),
        ..MediaCmd::default()
    };
    assert_eq!(
        skip.to_value(),
        json!({"t": "media_cmd", "do": "skip", "by": 10.0})
    );
    schema::assert_valid("media_cmd", &skip.to_value());
}
