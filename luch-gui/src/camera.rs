//! Phones' cameras and microphones for this computer, as luchd's `dev.luch.Camera1` lists them (docs/camera.md):
//! what the window shows of them and what it asks for. Plain data, read from luchd's JSON.

use serde_json::{json, Value};

/// One lens of a phone, as its welcome offers it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lens {
    pub id: String,
    /// `front`, `back` or `external`.
    pub facing: String,
    /// The largest picture, longer side first.
    pub max: Option<(u32, u32)>,
    pub fps: Vec<u32>,
    pub torch: bool,
    /// The largest zoom; 1 when it has none.
    pub zoom: f64,
}

/// What is enabled for a phone: its nodes and what the phone is asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub video: bool,
    pub audio: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// A lens's id or a facing; `None`: the phone's choice.
    pub lens: Option<String>,
}

/// The running camera as the phone said it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Running {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub lens: String,
    pub facing: String,
    pub torch: bool,
    pub zoom: f64,
}

/// Where a phone's camera is now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// `off`, `connecting`, `asking` or `on`.
    pub state: String,
    /// Why it is off: docs/camera.md's reasons.
    pub reason: Option<String>,
    /// The phone's own words about it.
    pub detail: Option<String>,
    /// The picture, while on with the camera.
    pub video: Option<Running>,
    /// The microphone is on.
    pub audio: bool,
    /// The phone started without asking its person: so it is set there for this computer.
    pub remembered: bool,
    /// A program has the camera's node open, the microphone's.
    pub used: (bool, bool),
    /// On by `Start`, not by a program.
    pub forced: bool,
}

/// One phone that offers its camera or its microphone, or is enabled here.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Phone {
    pub id: String,
    pub name: String,
    pub connected: bool,
    pub lenses: Vec<Lens>,
    /// It sends pictures in a format decoded here (its welcome's `video`).
    pub has_camera: bool,
    pub has_microphone: bool,
    /// Enabled: its nodes are there.
    pub options: Option<Options>,
    pub state: Option<State>,
}

/// A camera's newest picture, small: RGBA rows top first.
#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// A new number for each new picture.
    pub seq: u64,
}

/// Which nodes a phone has: both, the camera alone, the microphone alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Both,
    Camera,
    Microphone,
}

impl Mode {
    pub fn of(video: bool, audio: bool) -> Mode {
        match (video, audio) {
            (true, false) => Mode::Camera,
            (false, true) => Mode::Microphone,
            _ => Mode::Both,
        }
    }

    /// `video` and `audio` as `Enable` takes them.
    pub fn options(self) -> Value {
        let (video, audio) = match self {
            Mode::Both => (true, true),
            Mode::Camera => (true, false),
            Mode::Microphone => (false, true),
        };
        json!({"video": video, "audio": audio})
    }
}

/// "1920x1080" as numbers.
fn size(text: &str) -> Option<(u32, u32)> {
    let (w, h) = text.split_once('x')?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

fn running(v: &Value) -> Option<Running> {
    v.is_object().then(|| Running {
        width: v["width"].as_u64().unwrap_or(0) as u32,
        height: v["height"].as_u64().unwrap_or(0) as u32,
        fps: v["fps"].as_u64().unwrap_or(0) as u32,
        lens: v["lens"].as_str().unwrap_or_default().to_string(),
        facing: v["facing"].as_str().unwrap_or_default().to_string(),
        torch: v["torch"].as_bool().unwrap_or(false),
        zoom: v["zoom"].as_f64().unwrap_or(1.0),
    })
}

impl State {
    /// `State` and `StateChanged`'s JSON, as a value.
    pub fn from_value(v: &Value) -> Option<State> {
        let state = v["state"].as_str()?.to_string();
        let text = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(String::from);
        Some(State {
            state,
            reason: text("reason"),
            detail: text("detail"),
            video: running(&v["video"]),
            audio: v["audio"].is_object(),
            remembered: v["remembered"].as_bool().unwrap_or(false),
            used: (
                v["used"]["camera"].as_bool().unwrap_or(false),
                v["used"]["microphone"].as_bool().unwrap_or(false),
            ),
            forced: v["forced"].as_bool().unwrap_or(false),
        })
    }

    pub fn on(&self) -> bool {
        self.state == "on"
    }
}

impl Phone {
    fn from_value(v: &Value) -> Option<Phone> {
        let id = v["id"].as_str()?.to_string();
        let camera = &v["camera"];
        let lenses: Vec<Lens> = camera["lenses"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| {
                Some(Lens {
                    id: l["id"].as_str()?.to_string(),
                    facing: l["facing"].as_str().unwrap_or("external").to_string(),
                    max: l["max"].as_str().and_then(size),
                    fps: l["fps"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|f| f.as_u64().map(|f| f as u32))
                        .collect(),
                    torch: l["torch"].as_bool().unwrap_or(false),
                    zoom: l["zoom"].as_f64().filter(|z| *z >= 1.0).unwrap_or(1.0),
                })
            })
            .collect();
        let any = |k: &str| camera[k].as_array().is_some_and(|a| !a.is_empty());
        let options = &v["options"];
        Some(Phone {
            name: v["name"].as_str().unwrap_or(&id).to_string(),
            connected: v["connected"].as_bool().unwrap_or(false),
            has_camera: !lenses.is_empty() && any("video"),
            has_microphone: any("audio"),
            lenses,
            options: (v["enabled"].as_bool() == Some(true) && options.is_object()).then(|| {
                Options {
                    video: options["video"].as_bool().unwrap_or(false),
                    audio: options["audio"].as_bool().unwrap_or(false),
                    width: options["width"].as_u64().unwrap_or(1280) as u32,
                    height: options["height"].as_u64().unwrap_or(720) as u32,
                    fps: options["fps"].as_u64().unwrap_or(30) as u32,
                    lens: options["lens"].as_str().map(String::from),
                }
            }),
            state: State::from_value(&v["state"]),
            id,
        })
    }

    /// The lenses' largest picture: the sizes above it are not offered.
    fn largest(&self) -> (u32, u32) {
        self.lenses
            .iter()
            .filter_map(|l| l.max)
            .max_by_key(|(w, h)| w * h)
            .unwrap_or((1920, 1080))
    }

    /// The sizes worth offering, small to large: the usual webcam ones the phone makes.
    pub fn sizes(&self) -> Vec<(u32, u32)> {
        let (mw, mh) = self.largest();
        let mut all: Vec<(u32, u32)> = [
            (640, 360),
            (960, 540),
            (1280, 720),
            (1920, 1080),
            (2560, 1440),
            (3840, 2160),
        ]
        .into_iter()
        .filter(|(w, h)| *w <= mw.max(mh) && *h <= mw.min(mh))
        .collect();
        if all.is_empty() {
            all.push((640, 360));
        }
        if let Some(o) = &self.options {
            if !all.contains(&(o.width, o.height)) {
                all.push((o.width, o.height));
                all.sort_by_key(|(w, h)| w * h);
            }
        }
        all
    }

    /// The frame rates worth offering: every lens's, else 15, 30.
    pub fn rates(&self) -> Vec<u32> {
        let mut all: Vec<u32> = self
            .lenses
            .iter()
            .flat_map(|l| l.fps.iter().copied())
            .collect();
        if all.is_empty() {
            all = vec![30];
        }
        all.push(15);
        if let Some(o) = &self.options {
            all.push(o.fps);
        }
        all.sort_unstable();
        all.dedup();
        all
    }

    /// The lens in use now, else the one chosen: for its torch and its zoom.
    pub fn lens_now(&self) -> Option<&Lens> {
        let running = self.state.as_ref().and_then(|s| s.video.as_ref());
        let wanted = running
            .map(|r| r.lens.clone())
            .or_else(|| self.options.as_ref().and_then(|o| o.lens.clone()));
        let wanted = wanted?;
        self.lenses
            .iter()
            .find(|l| l.id == wanted)
            .or_else(|| self.lenses.iter().find(|l| l.facing == wanted))
    }

    /// Its camera is on: there is a picture to look at.
    pub fn showing(&self) -> bool {
        self.options.as_ref().is_some_and(|o| o.video)
            && self
                .state
                .as_ref()
                .is_some_and(|s| s.on() && s.video.is_some())
    }

    /// Its camera or microphone is on, or on its way.
    pub fn running(&self) -> bool {
        self.state
            .as_ref()
            .is_some_and(|s| matches!(s.state.as_str(), "on" | "asking" | "connecting"))
    }
}

/// `Phones`' JSON: every phone, by name. None for what is not such a list.
pub fn parse(json: &str) -> Option<Vec<Phone>> {
    let v: Value = serde_json::from_str(json).ok()?;
    Some(v.as_array()?.iter().filter_map(Phone::from_value).collect())
}

/// The key of the words for a phone's state (lang/*.ftl `camera-state-…`, `camera-off-…`).
pub fn state_key(state: Option<&State>) -> String {
    let Some(s) = state else {
        return "camera-state-disabled".into();
    };
    match s.state.as_str() {
        "on" | "asking" | "connecting" => format!("camera-state-{}", s.state),
        _ => match s.reason.as_deref() {
            Some(
                r @ ("idle" | "stopped" | "stopped_here" | "denied" | "dismissed" | "timeout"
                | "never" | "busy" | "no_permission" | "no_camera" | "no_microphone"
                | "background" | "failed" | "unreachable" | "disconnected" | "no_answer"
                | "unsupported" | "disabled"),
            ) => format!("camera-off-{}", r.replace('_', "-")),
            _ => "camera-off-other".into(),
        },
    }
}

/// Every key `state_key` gives: each must be in every language.
pub const STATE_KEYS: &[&str] = &[
    "camera-state-disabled",
    "camera-state-on",
    "camera-state-asking",
    "camera-state-connecting",
    "camera-off-idle",
    "camera-off-stopped",
    "camera-off-stopped-here",
    "camera-off-denied",
    "camera-off-dismissed",
    "camera-off-timeout",
    "camera-off-never",
    "camera-off-busy",
    "camera-off-no-permission",
    "camera-off-no-camera",
    "camera-off-no-microphone",
    "camera-off-background",
    "camera-off-failed",
    "camera-off-unreachable",
    "camera-off-disconnected",
    "camera-off-no-answer",
    "camera-off-unsupported",
    "camera-off-disabled",
    "camera-off-other",
];

#[cfg(test)]
mod tests {
    use super::*;

    const PHONES: &str = r#"[{"id":"p1","name":"Pixel","connected":true,"enabled":true,
        "camera":{"v":1,"lenses":[{"id":"0","facing":"back","max":"1920x1080","fps":[30,60],"torch":true,"zoom":8.0},
                                 {"id":"1","facing":"front","max":"1920x1080","fps":[30],"torch":false,"zoom":4.0}],
                  "video":["video/hevc","video/avc"],"audio":["audio/pcm"]},
        "options":{"video":true,"audio":true,"width":1280,"height":720,"fps":30,"lens":"back"},
        "state":{"state":"on","video":{"codec":"video/hevc","width":1280,"height":720,"fps":30,"lens":"0",
                 "facing":"back","torch":false,"zoom":1.0},"audio":{"codec":"audio/pcm"},"remembered":true,
                 "used":{"camera":true,"microphone":false},"forced":false}},
       {"id":"t1","name":"Tablet","connected":false,"enabled":false,
        "camera":{"v":1,"lenses":[],"video":[],"audio":["audio/opus"]}}]"#;

    #[test]
    fn phones_are_read_from_luchds_list() {
        let phones = parse(PHONES).unwrap();
        assert_eq!(phones.len(), 2);
        let p = &phones[0];
        assert!(p.connected && p.has_camera && p.has_microphone);
        assert_eq!(p.lenses[0].max, Some((1920, 1080)));
        let o = p.options.as_ref().unwrap();
        assert_eq!(
            (o.width, o.height, o.fps, o.lens.as_deref()),
            (1280, 720, 30, Some("back"))
        );
        let s = p.state.as_ref().unwrap();
        assert!(s.on() && s.audio && s.remembered && s.used == (true, false));
        assert_eq!(s.video.as_ref().unwrap().facing, "back");
        assert!(p.showing());
        assert_eq!(p.lens_now().unwrap().id, "0");
        assert_eq!(
            p.sizes(),
            [(640, 360), (960, 540), (1280, 720), (1920, 1080)]
        );
        assert_eq!(p.rates(), [15, 30, 60]);
        // The tablet has a microphone only and is not enabled.
        let t = &phones[1];
        assert!(!t.has_camera && t.has_microphone && t.options.is_none() && t.state.is_none());
        assert!(!t.showing() && !t.running());
        assert_eq!(parse("{}"), None);
    }

    #[test]
    fn every_state_has_words() {
        let on = State::from_value(&json!({"state": "on"})).unwrap();
        assert_eq!(state_key(Some(&on)), "camera-state-on");
        let denied =
            State::from_value(&json!({"state": "off", "reason": "no_permission"})).unwrap();
        assert_eq!(state_key(Some(&denied)), "camera-off-no-permission");
        let new = State::from_value(&json!({"state": "off", "reason": "from_the_future"})).unwrap();
        assert_eq!(state_key(Some(&new)), "camera-off-other");
        assert_eq!(state_key(None), "camera-state-disabled");
        for r in [
            "idle",
            "stopped",
            "stopped_here",
            "denied",
            "dismissed",
            "timeout",
            "never",
            "busy",
            "no_permission",
            "no_camera",
            "no_microphone",
            "background",
            "failed",
            "unreachable",
            "disconnected",
            "no_answer",
            "unsupported",
            "disabled",
        ] {
            let s = State::from_value(&json!({"state": "off", "reason": r})).unwrap();
            assert!(STATE_KEYS.contains(&state_key(Some(&s)).as_str()), "{r}");
        }
    }

    #[test]
    fn modes_are_the_nodes() {
        assert_eq!(Mode::of(true, true), Mode::Both);
        assert_eq!(Mode::of(false, true), Mode::Microphone);
        assert_eq!(
            Mode::Camera.options(),
            json!({"video": true, "audio": false})
        );
    }
}
