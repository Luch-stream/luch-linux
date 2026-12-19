//! The record of each car connection: the extended log the experimental car output keeps so that more cars work
//! (docs/car.md). One folder per connection under `$XDG_STATE_HOME/luch/car` (`~/.local/state/luch/car`):
//!
//! - `report.json`: what the car is, what it offered, what was chosen, how far the connection got and why it ended;
//! - `log.txt`: every step and every message (direction, channel, id, size), media data counted, not listed;
//! - `messages.cap`: linauto's binary record (linauto-capture), for its reader: each message's kind and time, never
//!   its body (the media's first bytes only).
//!
//! Never in them: the car's location (not even asked for), its VIN, Bluetooth addresses, the Wi-Fi key, the picture
//! sent. "Report a problem" carries the newest records' report.json and log.txt (problem.rs); nothing leaves the
//! computer without that press. The oldest folders go beyond [`KEEP`].

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use linauto_capture::format::{DIR_RX, DIR_TX};
use linauto_protocol::link::{Direction, Tap};
use linauto_protocol::phone::{CarInfo, CarServices, SensorEvent};
use linauto_protocol::tls::TlsInfo;
use serde_json::{json, Value};

/// Connections kept.
pub const KEEP: usize = 30;
/// Media data messages listed one by one at the start; the rest are counted.
const LISTED_MEDIA: u64 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// The way to the car (Bluetooth and Wi-Fi, USB) is being made.
    Transport,
    /// A byte stream to the head unit is open.
    Connected,
    /// TLS is up.
    Secure,
    /// The car described its services.
    Discovered,
    /// The car took the video setup.
    VideoReady,
    /// The car shows Luch's picture.
    Projected,
}

pub fn root() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(base.join("luch").join("car"))
}

struct Inner {
    log: Option<std::fs::File>,
    summary: Value,
    media: u64,
}

pub struct Record {
    pub dir: Option<PathBuf>,
    inner: Mutex<Inner>,
    capture: Option<linauto_capture::CarCapture>,
    started: Instant,
}

fn utc_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    luch_proto::crash::utc(secs)
}

fn read(p: &str) -> String {
    std::fs::read_to_string(p)
        .unwrap_or_default()
        .trim()
        .to_string()
}

impl Record {
    /// A new record for a connection over `transport` ("wireless", "usb", "tcp"). Without a place to write, it
    /// only keeps the summary in memory (and the lines in luchd's log).
    pub fn new(transport: &str) -> Arc<Record> {
        let dir = root().and_then(|r| {
            std::fs::create_dir_all(&r).ok()?;
            prune(&r);
            let stamp = utc_now().replace([':', '-'], "");
            let d = r.join(format!("car-{stamp}-{}", std::process::id() % 1000));
            std::fs::create_dir(&d).ok()?;
            Some(d)
        });
        let log = dir
            .as_ref()
            .and_then(|d| std::fs::File::create(d.join("log.txt")).ok());
        let capture = dir.as_ref().and_then(|d| {
            linauto_capture::CarCapture::create(
                d,
                linauto_capture::CarSettings {
                    video_seconds: 0,
                    max_bytes: 8 << 20,
                    raw_bytes: 16 << 10,
                },
            )
            .ok()
        });
        let summary = json!({
            "luchd": env!("CARGO_PKG_VERSION"),
            "linauto_protocol": "0.6.0",
            "kernel": read("/proc/sys/kernel/osrelease"),
            "machine": read("/sys/class/dmi/id/product_name"),
            "transport": transport,
            "started": utc_now(),
            "stage": Stage::Transport,
            "outcome": Value::Null,
            "counts": {"pictures": 0, "keyframes": 0, "acks": 0, "touches": 0, "media_messages": 0},
            "sensors_seen": [],
        });
        let r = Arc::new(Record {
            dir,
            inner: Mutex::new(Inner {
                log,
                summary,
                media: 0,
            }),
            capture,
            started: Instant::now(),
        });
        if let Some(c) = &r.capture {
            c.meta(&format!(
                "luchd {} car output over {transport}",
                env!("CARGO_PKG_VERSION")
            ));
        }
        r.note(&format!("car connection over {transport}"));
        r.save();
        r
    }

    fn line(&self, s: &str) {
        let t = self.started.elapsed();
        let mut g = self.inner.lock().unwrap();
        if let Some(f) = g.log.as_mut() {
            let _ = writeln!(f, "{:>4}.{:03} {s}", t.as_secs(), t.subsec_millis());
        }
    }

    /// A step, in this record and in luchd's log.
    pub fn note(&self, s: &str) {
        eprintln!("[luchd] car: {s}");
        self.line(s);
        if let Some(c) = &self.capture {
            c.log_line(linauto_capture::mono_ns(), s);
        }
    }

    fn set(&self, key: &str, v: Value) {
        self.inner.lock().unwrap().summary[key] = v;
        self.save();
    }

    fn count(&self, key: &str) {
        let mut g = self.inner.lock().unwrap();
        let n = g.summary["counts"][key].as_u64().unwrap_or(0) + 1;
        g.summary["counts"][key] = n.into();
    }

    pub fn summary(&self) -> Value {
        let mut s = self.inner.lock().unwrap().summary.clone();
        s["seconds"] = self.started.elapsed().as_secs().into();
        s
    }

    fn save(&self) {
        if let Some(d) = &self.dir {
            let _ = std::fs::write(
                d.join("report.json"),
                serde_json::to_string_pretty(&self.summary()).unwrap_or_default(),
            );
        }
    }

    /// The furthest step reached.
    pub fn stage(&self, s: Stage) {
        let mut g = self.inner.lock().unwrap();
        let reached = g.summary["reached"].as_array().cloned().unwrap_or_default();
        let name = serde_json::to_value(s).unwrap();
        if !reached.contains(&name) {
            let mut r = reached;
            r.push(name.clone());
            g.summary["reached"] = Value::Array(r);
        }
        g.summary["stage"] = name;
        drop(g);
        self.note(&format!("stage: {s:?}"));
        self.save();
    }

    pub fn fail(&self, at: Stage, why: &str) {
        self.set("failed_at", serde_json::to_value(at).unwrap());
        self.set("error", why.into());
        self.note(&format!("failed at {at:?}: {why}"));
    }

    /// How it ended: "ended" (by either side, cleanly) or the error.
    pub fn finish(&self, r: &Result<(), String>) {
        match r {
            Ok(()) => self.set("outcome", "ended".into()),
            Err(e) => {
                self.set("outcome", "error".into());
                if self.inner.lock().unwrap().summary["error"].is_null() {
                    self.set("error", e.clone().into());
                }
            }
        }
        self.note(&format!(
            "finished: {}",
            match r {
                Ok(()) => "ended".to_string(),
                Err(e) => e.clone(),
            }
        ));
        if let Some(c) = &self.capture {
            c.finish(&format!("{r:?}"));
        }
        self.save();
    }

    pub fn wireless(&self, v: Value) {
        self.set("wireless", v);
    }

    pub fn tls(&self, i: &TlsInfo) {
        self.note(&format!(
            "TLS {} {}; the car's certificate {}",
            i.version,
            i.cipher,
            i.peer_subject.as_deref().unwrap_or("none")
        ));
        self.set(
            "tls",
            json!({
                "version": i.version,
                "cipher": i.cipher,
                "car_certificate": i.peer_subject,
                "car_fingerprint": i.peer_fingerprint.as_deref().map(linauto_protocol::tls::fingerprint_hex),
            }),
        );
        if let (Some(c), false) = (&self.capture, i.peer_chain_pem.is_empty()) {
            c.save("car-chain.pem", &i.peer_chain_pem);
        }
    }

    pub fn car(&self, car: &CarInfo, s: &CarServices) {
        self.note(&format!(
            "car: {} {} {} (head unit {} {} {}, shown as {:?})",
            car.make,
            car.model,
            car.year,
            car.unit_make,
            car.unit_model,
            car.unit_version,
            car.display_name
        ));
        let video = s.video.as_ref().map(|v| {
            for m in &v.modes {
                self.note(&format!(
                    "  video channel {}: mode {} {}x{}@{} margins {}x{} dpi {} codec {}",
                    v.channel, m.index, m.width, m.height, m.fps, m.width_margin, m.height_margin, m.density, m.codec
                ));
            }
            json!({
                "channel": v.channel,
                "modes": v.modes.iter().map(|m| json!({
                    "index": m.index, "width": m.width, "height": m.height, "fps": m.fps,
                    "margin_w": m.width_margin, "margin_h": m.height_margin, "dpi": m.density, "codec": m.codec,
                })).collect::<Vec<_>>(),
            })
        });
        for a in &s.audio {
            self.note(&format!(
                "  audio channel {}: stream {} {} Hz {} bit {} ch",
                a.channel, a.stream, a.format.rate, a.format.bits, a.format.channels
            ));
        }
        for (c, n) in &s.other {
            self.note(&format!("  channel {c}: {n} (not used)"));
        }
        self.set(
            "car",
            json!({
                "make": car.make, "model": car.model, "year": car.year,
                "head_unit_make": car.unit_make, "head_unit_model": car.unit_model,
                "head_unit_software": car.unit_version, "display_name": car.display_name,
            }),
        );
        self.set(
            "services",
            json!({
                "video": video,
                "audio": s.audio.iter().map(|a| json!({
                    "channel": a.channel, "stream": a.stream, "rate": a.format.rate,
                    "bits": a.format.bits, "channels": a.format.channels,
                })).collect::<Vec<_>>(),
                "microphone": s.microphone.as_ref().map(|m| json!({"rate": m.format.rate, "channels": m.format.channels})),
                "input": s.input.as_ref().map(|i| json!({"touchscreen": i.touchscreen, "keys": i.keycodes.len()})),
                "sensors": s.sensors.as_ref().map(|x| x.types.clone()),
                "bluetooth": s.bluetooth.as_ref().map(|b| json!({"pairing_methods": b.pairing_methods})),
                "other": s.other.iter().map(|(c, n)| json!({"channel": c, "name": n})).collect::<Vec<_>>(),
            }),
        );
    }

    pub fn chose(&self, m: &super::video::Mode) {
        self.set(
            "chosen",
            json!({"width": m.width, "height": m.height, "fps": m.fps, "margin_w": m.margin_w, "margin_h": m.margin_h}),
        );
    }

    pub fn encoder(&self, name: &str) {
        self.set("encoder", name.into());
    }

    pub fn picture(&self, key: bool) {
        self.count("pictures");
        if key {
            self.count("keyframes");
        }
    }

    pub fn acked(&self) {
        self.count("acks");
    }

    pub fn touch(&self) {
        self.count("touches");
    }

    /// Which sensors spoke, and the driving status and gear as they change: not where the car is.
    pub fn sensor(&self, s: &SensorEvent) {
        let kind = match s {
            SensorEvent::NightMode(_) => "night_mode",
            SensorEvent::DrivingStatus(_) => "driving_status",
            SensorEvent::Location { .. } => "location",
            SensorEvent::Speed { .. } => "speed",
            SensorEvent::Gear(_) => "gear",
            SensorEvent::ParkingBrake(_) => "parking_brake",
        };
        let mut g = self.inner.lock().unwrap();
        let seen = g.summary["sensors_seen"].as_array_mut().unwrap();
        let new = !seen.iter().any(|x| x == kind);
        if new {
            seen.push(kind.into());
        }
        drop(g);
        match s {
            SensorEvent::DrivingStatus(d) => self.note(&format!("sensor: driving status {d}")),
            SensorEvent::ParkingBrake(b) => self.note(&format!("sensor: parking brake {b}")),
            SensorEvent::Gear(x) => self.note(&format!("sensor: gear {x}")),
            SensorEvent::NightMode(n) => self.note(&format!("sensor: night {n}")),
            _ if new => self.note(&format!("sensor: {kind} (values not kept)")),
            _ => {}
        }
    }

    pub fn raw_in(&self, data: &[u8]) {
        if let Some(c) = &self.capture {
            c.raw(DIR_RX, data);
        }
    }

    /// The protocol's tap: every message into messages.cap and the log, media data counted.
    pub fn tap(self: &Arc<Self>) -> RecordTap {
        RecordTap(self.clone())
    }
}

pub struct RecordTap(Arc<Record>);

impl Tap for RecordTap {
    fn message(&mut self, dir: Direction, channel: u8, flags: u8, body: &[u8]) {
        let r = &self.0;
        let d = match dir {
            Direction::Rx => DIR_RX,
            Direction::Tx => DIR_TX,
        };
        let id = body
            .get(..2)
            .map(|b| u16::from_be_bytes([b[0], b[1]]))
            .unwrap_or(0);
        let media = channel != 0 && (id == 0x0000 || id == 0x0001 || id == 0x8004);
        if let Some(c) = &r.capture {
            // The bodies of the car's messages hold what never goes in a record (its id, its Bluetooth address):
            // only their kind goes into messages.cap, sizes are in log.txt. Media keep linauto's few first bytes
            // (this computer's own pictures' headers, the acknowledgements).
            c.message(
                d,
                channel,
                flags,
                if media {
                    body
                } else {
                    &body[..body.len().min(2)]
                },
            );
        }
        if media {
            let n = {
                let mut g = r.inner.lock().unwrap();
                g.media += 1;
                g.summary["counts"]["media_messages"] = g.media.into();
                g.media
            };
            if n > LISTED_MEDIA {
                return;
            }
        }
        r.line(&format!(
            "{} ch {channel} id 0x{id:04x} {} B{}",
            if d == DIR_RX { "<-" } else { "->" },
            body.len(),
            if flags & linauto_protocol::frame::FLAG_ENCRYPTED != 0 {
                " (TLS)"
            } else {
                ""
            }
        ));
    }

    fn bad_frame(&mut self, channel: u8, flags: u8, body: &[u8], error: &str) {
        if let Some(c) = &self.0.capture {
            c.bad_frame(channel, flags, body, error);
        }
        self.0.note(&format!(
            "a frame on channel {channel} could not be read: {error}"
        ));
    }
}

/// The oldest folders beyond [`KEEP`] go.
fn prune(root: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("car-"))
        })
        .collect();
    dirs.sort();
    while dirs.len() >= KEEP {
        let _ = std::fs::remove_dir_all(dirs.remove(0));
    }
}

/// The newest records' report.json and log.txt (at most `n`, newest first), for "Report a problem".
pub fn newest(n: usize) -> Vec<(String, String)> {
    let Some(root) = root() else {
        return Vec::new();
    };
    let Ok(rd) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs.reverse();
    let mut out = Vec::new();
    for d in dirs.into_iter().take(n) {
        let name = d
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        for f in ["report.json", "log.txt"] {
            if let Ok(t) = std::fs::read_to_string(d.join(f)) {
                // The tail of a long log: where it stopped is what matters.
                let t = if t.len() > 200_000 {
                    let mut cut = t.len() - 200_000;
                    while !t.is_char_boundary(cut) {
                        cut += 1;
                    }
                    t[cut..].to_string()
                } else {
                    t
                };
                out.push((format!("car/{name}/{f}"), t));
            }
        }
    }
    out
}
