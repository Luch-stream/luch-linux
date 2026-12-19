//! A phone's camera and microphone as this computer's webcam and microphone (PROTOCOL.md 4q; docs/camera.md).
//!
//! The other way round from a mirror: the phone sends, luchd receives. A phone that offers its camera (its welcome's
//! `camera`) and is enabled here gets two PipeWire nodes (pw.rs), a camera and a microphone, there whether the phone
//! is in reach or not, so that a program's choice of them holds. Nothing is asked of the phone until a program opens
//! one: the node starts streaming, luchd connects, sends `camera_start` with its own ports and key, and the phone
//! (after its person agreed there) sends the media of section 4, which is decoded into the nodes. A few seconds after
//! the last program left, `camera_stop`. Only the microphone's node in use asks for the microphone alone.
//!
//! One task per phone (`Actor`) holds all of it; the D-Bus interface `dev.luch.Camera1` and `luchctl camera` talk to
//! the `Manager`.

pub mod api;
pub mod decode;
pub mod pw;

use std::collections::HashMap;
use std::future::Future;
use std::net::IpAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use luch_proto::crypt::Seal;
use luch_proto::msg::{self, Message};
use luch_proto::wire::{self, Assembler, Header};
use luch_recv::playout::{self, Playout};
use serde_json::{json, Value};
use tokio::net::UdpSocket;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::Instant;

use crate::mirror::Cmd;

pub const AVC: &str = "video/avc";
pub const HEVC: &str = "video/hevc";
pub const PCM: &str = "audio/pcm";
pub const OPUS: &str = "audio/opus";

/// Where a node's pictures go.
pub trait Picture: Send + Sync {
    /// The next picture, I420 at the node's size.
    fn frame(&self, i420: Vec<u8>);
}

impl Picture for pw::Node {
    fn frame(&self, i420: Vec<u8>) {
        pw::Node::frame(self, i420)
    }
}

/// The widest picture `Preview` gives: enough to see the framing and the light, small enough for D-Bus ten times a
/// second.
pub const PREVIEW_WIDTH: u32 = 480;
/// How long a preview is made after the last `Preview`: nothing is converted while nobody looks.
const PREVIEW_LOOKED: Duration = Duration::from_secs(3);
/// A picture older than this is no preview of the camera now.
const PREVIEW_FRESH: Duration = Duration::from_secs(2);

/// A small copy of a camera's newest picture, RGBA, for a settings window to show (`Preview`).
#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    pub width: u32,
    pub height: u32,
    /// `width` * `height` * 4 bytes, rows top first.
    pub rgba: Vec<u8>,
    /// Counts the pictures taken for previews: a window repaints only on a new one.
    pub seq: u64,
}

/// The newest picture of a camera's node, made small while somebody looks at it.
pub struct Peek {
    width: u32,
    height: u32,
    looked: Mutex<Option<std::time::Instant>>,
    last: Mutex<Option<(Shot, std::time::Instant)>>,
}

impl Peek {
    pub fn new(width: u32, height: u32) -> Peek {
        Peek {
            width,
            height,
            looked: Mutex::new(None),
            last: Mutex::new(None),
        }
    }

    fn wanted(&self) -> bool {
        locked(&self.looked).is_some_and(|t| t.elapsed() < PREVIEW_LOOKED)
    }

    /// A node's picture (I420 at the node's size): kept small when somebody looked lately.
    pub fn offer(&self, i420: &[u8]) {
        if !self.wanted() {
            return;
        }
        let Some((w, h, rgba)) = small_rgba(i420, self.width, self.height, PREVIEW_WIDTH) else {
            return;
        };
        let mut last = locked(&self.last);
        let seq = last.as_ref().map_or(1, |(s, _)| s.seq + 1);
        *last = Some((
            Shot {
                width: w,
                height: h,
                rgba,
                seq,
            },
            std::time::Instant::now(),
        ));
    }

    /// The newest picture if it is fresh; from now on pictures are kept for a while.
    pub fn look(&self) -> Option<Shot> {
        *locked(&self.looked) = Some(std::time::Instant::now());
        locked(&self.last)
            .as_ref()
            .filter(|(_, at)| at.elapsed() < PREVIEW_FRESH)
            .map(|(s, _)| s.clone())
    }
}

/// I420 of `width` x `height` made at most `most` wide, RGBA (BT.601, limited range, as the decoder gives it): each
/// pixel the nearest one, enough for a preview. None for a buffer of another size.
pub fn small_rgba(i420: &[u8], width: u32, height: u32, most: u32) -> Option<(u32, u32, Vec<u8>)> {
    let (w, h) = (width as usize, height as usize);
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    if w == 0 || h == 0 || i420.len() < w * h + 2 * cw * ch {
        return None;
    }
    let (y, rest) = i420.split_at(w * h);
    let (u, v) = rest.split_at(cw * ch);
    let ow = width.min(most).max(1) as usize;
    let oh = ((h * ow) / w).max(1);
    let mut out = Vec::with_capacity(ow * oh * 4);
    for oy in 0..oh {
        let sy = oy * h / oh;
        for ox in 0..ow {
            let sx = ox * w / ow;
            let yy = (y[sy * w + sx] as i32 - 16) * 298;
            let uu = u[(sy / 2) * cw + sx / 2] as i32 - 128;
            let vv = v[(sy / 2) * cw + sx / 2] as i32 - 128;
            let c = |x: i32| ((x + 128) >> 8).clamp(0, 255) as u8;
            out.extend_from_slice(&[
                c(yy + 409 * vv),
                c(yy - 100 * uu - 208 * vv),
                c(yy + 516 * uu),
                255,
            ]);
        }
    }
    Some((ow as u32, oh as u32, out))
}

/// A camera's pictures to its node, and a small copy of them to its preview.
struct Tee {
    node: Arc<dyn Picture>,
    peek: Arc<Peek>,
}

impl Picture for Tee {
    fn frame(&self, i420: Vec<u8>) {
        self.peek.offer(&i420);
        self.node.frame(i420)
    }
}

/// A camera stream's decoder.
pub trait VideoDecode: Send {
    /// One access unit; false when the decoder has failed and wants a key frame, or a new start.
    fn push(&mut self, au: &[u8]) -> bool;
    /// The frames are to be turned `rotation` degrees clockwise from now on.
    fn turn(&mut self, rotation: u32);
}

/// What the nodes and the decoders are made of: PipeWire and GStreamer (`Real`), or a test's own.
pub trait Backend: Send + Sync + 'static {
    /// The video codecs decoded here, best first.
    fn video_codecs(&self) -> Vec<String>;
    /// The sound formats taken here, best first.
    fn audio_codecs(&self) -> Vec<String>;
    fn camera(
        &self,
        named: &pw::Named,
        width: u32,
        height: u32,
        fps: u32,
        used: pw::Used,
    ) -> Result<Arc<dyn Picture>, String>;
    /// A microphone of one channel; the node lives as long as what is returned.
    fn microphone(
        &self,
        named: &pw::Named,
        fill: pw::Fill,
        used: pw::Used,
    ) -> Result<Box<dyn std::any::Any + Send + Sync>, String>;
    fn decoder(
        &self,
        codec: &str,
        width: u32,
        height: u32,
        rotation: u32,
        out: Arc<dyn Picture>,
    ) -> Result<Box<dyn VideoDecode>, String>;
}

/// PipeWire's nodes and GStreamer's decoders.
pub struct Real;

impl Backend for Real {
    fn video_codecs(&self) -> Vec<String> {
        decode::decoders()
            .into_iter()
            .map(|(m, _)| m.to_string())
            .collect()
    }

    fn audio_codecs(&self) -> Vec<String> {
        // On a LAN the raw samples: 5 ms a packet and nothing to decode. Opus for a phone that sends nothing else.
        let mut all = vec![PCM.to_string()];
        if luch_recv::opus::available() {
            all.push(OPUS.to_string());
        }
        all
    }

    fn camera(
        &self,
        named: &pw::Named,
        width: u32,
        height: u32,
        fps: u32,
        used: pw::Used,
    ) -> Result<Arc<dyn Picture>, String> {
        Ok(Arc::new(pw::Node::camera(named, width, height, fps, used)?))
    }

    fn microphone(
        &self,
        named: &pw::Named,
        fill: pw::Fill,
        used: pw::Used,
    ) -> Result<Box<dyn std::any::Any + Send + Sync>, String> {
        Ok(Box::new(pw::Node::microphone(named, 1, fill, used)?))
    }

    fn decoder(
        &self,
        codec: &str,
        width: u32,
        height: u32,
        rotation: u32,
        out: Arc<dyn Picture>,
    ) -> Result<Box<dyn VideoDecode>, String> {
        let (_, name) = decode::decoders()
            .into_iter()
            .find(|(m, _)| *m == codec)
            .ok_or_else(|| format!("no decoder for {codec} here"))?;
        Ok(Box::new(decode::Decoder::new(
            codec, &name, width, height, rotation, out,
        )?))
    }
}

/// A control channel to a phone: lines to it, its lines, and both ends' addresses on it (the media comes from the
/// phone's to this computer's).
pub struct Link {
    pub cmd: mpsc::Sender<Cmd>,
    pub events: broadcast::Receiver<Value>,
    pub local: IpAddr,
    pub peer: IpAddr,
}

/// A phone that offers its camera: its welcome's `camera`.
#[derive(Clone, Debug)]
pub struct Offer {
    pub id: String,
    pub name: String,
    pub camera: Value,
    pub connected: bool,
}

type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The phones luchd knows, and the way to one.
pub trait Phones: Send + Sync + 'static {
    /// The phones whose welcome offered a camera or a microphone.
    fn offers(&self) -> Boxed<'_, Vec<Offer>>;
    /// The control channel to `id`, connecting first when there is none.
    fn link<'a>(&'a self, id: &'a str) -> Boxed<'a, Result<Link, String>>;
}

/// What is asked of a phone, kept per phone in ~/.config/luch/cameras.json.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Options {
    /// The camera's node is there.
    pub video: bool,
    /// The microphone's node is there.
    pub audio: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// A lens's id, or "front", "back", "external"; none: the phone's choice (the one used last for this computer).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub lens: Option<String>,
}

impl Options {
    /// What a phone offering `camera` is asked for when nothing else is said: its camera at 1280x720, 30 a second,
    /// and its microphone.
    pub fn default_for(camera: &Value) -> Options {
        let c: msg::Camera = serde_json::from_value(camera.clone()).unwrap_or_default();
        Options {
            video: c.lenses.as_ref().is_some_and(|l| !l.is_empty())
                && c.video.as_ref().is_some_and(|v| !v.is_empty()),
            audio: c.audio.as_ref().is_some_and(|a| !a.is_empty()),
            width: 1280,
            height: 720,
            fps: 30,
            lens: None,
        }
    }

    /// `self` with what `change` says ({"video","audio","width","height","fps","lens"}, each optional), checked.
    pub fn with(&self, change: &Value, camera: &Value) -> Result<Options, String> {
        let mut o = self.clone();
        let offered = Options::default_for(camera);
        let flag = |k: &str| match &change[k] {
            Value::Null => Ok(None),
            Value::Bool(b) => Ok(Some(*b)),
            other => Err(format!("{k} must be true or false, not {other}")),
        };
        let number = |k: &str, least: u64, most: u64| match &change[k] {
            Value::Null => Ok(None),
            v => v
                .as_u64()
                .filter(|n| (least..=most).contains(n))
                .map(|n| Some(n as u32))
                .ok_or_else(|| format!("{k} must be {least} to {most}, not {v}")),
        };
        if let Some(v) = flag("video")? {
            o.video = v;
        }
        if let Some(a) = flag("audio")? {
            o.audio = a;
        }
        if let Some(w) = number("width", 160, 3840)? {
            o.width = w;
        }
        if let Some(h) = number("height", 120, 2160)? {
            o.height = h;
        }
        if let Some(f) = number("fps", 1, 120)? {
            o.fps = f;
        }
        match &change["lens"] {
            Value::Null => {}
            Value::String(s) if s.is_empty() || s == "auto" => o.lens = None,
            Value::String(s) => o.lens = Some(s.clone()),
            other => return Err(format!("lens must be a string, not {other}")),
        }
        if !o.width.is_multiple_of(2) || !o.height.is_multiple_of(2) {
            return Err(format!(
                "the size must be even, not {}x{}",
                o.width, o.height
            ));
        }
        if o.video && !offered.video {
            return Err("this phone offers no camera".into());
        }
        if o.audio && !offered.audio {
            return Err("this phone offers no microphone".into());
        }
        if !o.video && !o.audio {
            return Err("neither the camera nor the microphone: nothing to enable".into());
        }
        Ok(o)
    }
}

/// How long things wait; shorter in tests.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// From a node's first use to `camera_start`: a program that opens the camera and the microphone together asks
    /// for both at once.
    pub debounce: Duration,
    /// From the last program's leaving to `camera_stop`: a program that reopens the camera finds it still on.
    pub grace: Duration,
    /// For the phone's first word after `camera_start`.
    pub answer: Duration,
    /// For its person's answer once it says it is asking.
    pub asking: Duration,
    /// Before the next try after the connection failed or was lost, three times.
    pub retry: Duration,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            debounce: Duration::from_millis(150),
            grace: Duration::from_secs(5),
            answer: Duration::from_secs(10),
            asking: Duration::from_secs(90),
            retry: Duration::from_secs(3),
        }
    }
}

const RETRIES: u32 = 3;
/// A key frame is asked for at most this often.
const KEYFRAME_EVERY: Duration = Duration::from_millis(500);

/// Told every change of a phone's state: its id and the state (as `Manager::state`).
pub type Changed = Arc<dyn Fn(&str, &Value) + Send + Sync>;

#[derive(Default)]
struct Counters {
    /// Whole pictures and packets of sound that came from the phone.
    frames: AtomicU64,
    packets: AtomicU64,
}

enum Ask {
    /// A node's first program came, or its last one left.
    Used {
        video: bool,
        on: bool,
    },
    Start(oneshot::Sender<Result<(), String>>),
    Stop(oneshot::Sender<Result<(), String>>),
    Set(msg::CameraSet, oneshot::Sender<Result<(), String>>),
    Close(oneshot::Sender<()>),
}

fn now_us() -> i64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_micros() as i64
}

type Sound = Arc<Mutex<Option<Playout>>>;
type Decoding = Arc<Mutex<Option<Box<dyn VideoDecode>>>>;

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The microphone node's samples: the playout's, 5 ms at a time, cut to what the graph asks for. Silence while the
/// phone sends nothing.
fn fill_from(sound: Sound) -> pw::Fill {
    let mut carry: Vec<i16> = Vec::with_capacity(16 * playout::FRAME);
    Box::new(move |out: &mut [i16]| {
        let mut slot = locked(&sound);
        let Some(p) = slot.as_mut() else {
            carry.clear();
            out.fill(0);
            return;
        };
        while carry.len() < out.len() {
            let mut block = [0i16; playout::FRAME];
            let ahead = carry.len() as i64 * 1_000_000 / playout::RATE as i64;
            p.pull(&mut block, now_us(), ahead);
            carry.extend_from_slice(&block);
        }
        out.copy_from_slice(&carry[..out.len()]);
        carry.drain(..out.len());
    })
}

/// An address as it is compared: an IPv4 one inside IPv6 is the IPv4 one.
fn plain(a: IpAddr) -> IpAddr {
    match a {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(a, IpAddr::V4),
        a => a,
    }
}

/// The camera's packets (PROTOCOL.md 4, sealed): joined, opened, and given to the decoder from a key frame on.
/// Packets from anybody but the phone are dropped unread.
async fn video_rx(
    sock: UdpSocket,
    peer: IpAddr,
    seal: Seal,
    decoder: Decoding,
    fresh: Arc<AtomicBool>,
    keyframe: mpsc::Sender<()>,
    counters: Arc<Counters>,
) {
    let mut asm = Assembler::sealed(Box::new(move |h: &Header, f: &mut Vec<u8>| {
        seal.open(&h.to_bytes(), f)
    }));
    let mut buf = vec![0u8; 2048];
    let mut waiting = true;
    loop {
        let Ok((n, from)) = sock.recv_from(&mut buf).await else {
            break;
        };
        if plain(from.ip()) != peer {
            continue;
        }
        let Some((h, data)) = Header::parse(&buf[..n]) else {
            continue;
        };
        if h.kind != wire::KIND_VIDEO {
            continue;
        }
        let pushed = asm.push(&h, data);
        // A frame was lost, or the key frame asked for half a second ago has not come.
        if pushed.want_keyframe || asm.retry_keyframe(KEYFRAME_EVERY.as_millis()) {
            waiting = true;
            let _ = keyframe.try_send(());
        }
        let Some(frame) = pushed.frame else {
            continue;
        };
        counters.frames.fetch_add(1, Ordering::Relaxed);
        if fresh.swap(false, Ordering::SeqCst) {
            waiting = true;
        }
        let mut slot = locked(&decoder);
        let Some(dec) = slot.as_mut() else {
            waiting = true;
            continue;
        };
        if waiting && !frame.idr {
            let _ = keyframe.try_send(());
            continue;
        }
        waiting = !dec.push(&frame.data);
        if waiting {
            let _ = keyframe.try_send(());
        }
    }
}

/// The microphone's packets: opened and queued for the playout.
async fn audio_rx(
    sock: UdpSocket,
    peer: IpAddr,
    seal: Seal,
    sound: Sound,
    counters: Arc<Counters>,
) {
    let mut buf = vec![0u8; 8192];
    loop {
        let Ok((n, from)) = sock.recv_from(&mut buf).await else {
            break;
        };
        if plain(from.ip()) != peer {
            continue;
        }
        let Some((h, data)) = Header::parse(&buf[..n]) else {
            continue;
        };
        // An Opus stream's header packet says nothing a microphone's decoder needs (one channel, 48 kHz).
        if h.kind != wire::KIND_AUDIO
            || h.flags & wire::F_CONFIG != 0
            || h.data_shards != 1
            || h.index != 0
            || data.len() < h.len as usize
        {
            continue;
        }
        let mut frame = data[..h.len as usize].to_vec();
        if !seal.open(&h.to_bytes(), &mut frame) {
            continue;
        }
        counters.packets.fetch_add(1, Ordering::Relaxed);
        if let Some(p) = locked(&sound).as_mut() {
            p.push(h.seq, h.pts_us, frame, now_us());
        }
    }
}

/// What is being received from the phone on one `camera_start`.
struct Session {
    cmd: mpsc::Sender<Cmd>,
    events: broadcast::Receiver<Value>,
    local: IpAddr,
    peer: IpAddr,
    /// The camera and the microphone as asked for.
    asked: (bool, bool),
    /// By when the phone is to say something.
    answer_by: Option<Instant>,
    on: bool,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    decoder: Decoding,
    fresh: Arc<AtomicBool>,
    /// What the decoder was made for: codec, width, height, rotation.
    decodes: Option<(String, u32, u32, u32)>,
}

impl Session {
    fn end_media(&mut self) {
        for t in self.tasks.drain(..) {
            t.abort();
        }
        *locked(&self.decoder) = None;
        self.decodes = None;
    }
}

struct Actor {
    id: String,
    opts: Options,
    timing: Timing,
    backend: Arc<dyn Backend>,
    phones: Arc<dyn Phones>,
    state: Arc<Mutex<Value>>,
    changed: Changed,
    picture: Option<Arc<dyn Picture>>,
    sound: Sound,
    counters: Arc<Counters>,
    used: (bool, bool),
    /// Started by hand (`Start`): on whether a program uses the nodes or not.
    forced: bool,
    /// The phone said no, or was stopped by hand: not asked again until the nodes are left and used anew, or `Start`.
    refused: bool,
    session: Option<Session>,
    start_at: Option<Instant>,
    stop_at: Option<Instant>,
    retry_at: Option<Instant>,
    retries: u32,
    keyframe: mpsc::Sender<()>,
    last_keyframe: Option<Instant>,
}

impl Actor {
    fn want(&self) -> (bool, bool) {
        (
            self.opts.video && (self.used.0 || self.forced),
            self.opts.audio && (self.used.1 || self.forced),
        )
    }

    /// The state as everybody is told it: what the phone said last, and who uses the nodes.
    fn say(&self, mut state: Value) {
        state["used"] = json!({"camera": self.used.0, "microphone": self.used.1});
        state["forced"] = json!(self.forced);
        let new = {
            let mut s = locked(&self.state);
            let new = *s != state;
            *s = state.clone();
            new
        };
        if new {
            (self.changed)(&self.id, &state);
        }
    }

    fn said(&self) -> Value {
        let mut s = locked(&self.state).clone();
        if let Some(o) = s.as_object_mut() {
            o.remove("used");
            o.remove("forced");
        }
        s
    }

    fn off(&self, reason: &str, detail: Option<&str>) {
        let mut s = json!({"state": "off", "reason": reason});
        if let Some(d) = detail {
            s["detail"] = json!(d);
        }
        self.say(s);
    }

    async fn send(&self, v: Value) {
        if let Some(s) = &self.session {
            let _ = s.cmd.send(Cmd::Send(v)).await;
        }
    }

    fn end_session(&mut self) {
        if let Some(mut s) = self.session.take() {
            s.end_media();
        }
        *locked(&self.sound) = None;
    }

    /// The nodes' use or the person's wish changed: what follows from it.
    fn reconsider(&mut self) {
        let want = self.want();
        let now = Instant::now();
        if want == (false, false) {
            self.start_at = None;
            self.retry_at = None;
            self.refused = false;
            self.retries = 0;
            if self.session.is_some() && self.stop_at.is_none() {
                self.stop_at = Some(now + self.timing.grace);
            }
            self.say(self.said());
            return;
        }
        self.stop_at = None;
        let asked = self.session.as_ref().map(|s| s.asked);
        if self.refused || asked == Some(want) {
            self.start_at = None;
        } else if asked.is_some_and(|a| (a.0 || !want.0) && (a.1 || !want.1)) {
            // Less than is on (the camera's program left, the microphone's stays): after the grace, as a stop is.
            self.start_at = Some(now + self.timing.grace);
        } else if self.start_at.is_none_or(|t| t > now + self.timing.debounce) {
            self.start_at = Some(now + self.timing.debounce);
        }
        self.say(self.said());
    }

    /// `camera_start` for what is wanted now, on the connection there is or a new one.
    async fn begin(&mut self) {
        let want = self.want();
        if want == (false, false) || self.refused {
            return;
        }
        if self.session.is_none() {
            self.say(json!({"state": "connecting"}));
            match self.phones.link(&self.id).await {
                Ok(l) => {
                    self.session = Some(Session {
                        cmd: l.cmd,
                        events: l.events,
                        local: plain(l.local),
                        peer: plain(l.peer),
                        asked: (false, false),
                        answer_by: None,
                        on: false,
                        tasks: Vec::new(),
                        decoder: Arc::new(Mutex::new(None)),
                        fresh: Arc::new(AtomicBool::new(true)),
                        decodes: None,
                    });
                }
                Err(e) => {
                    eprintln!("[luchd] camera {}: {e}", self.id);
                    self.off("unreachable", Some(&e));
                    self.again();
                    return;
                }
            }
        }
        if let Err(e) = self.ask(want).await {
            eprintln!("[luchd] camera {}: {e}", self.id);
            self.end_session();
            self.off("failed", Some(&e));
            self.refused = true;
        }
    }

    /// Another try in a while, a few times; then nothing until the nodes are used anew.
    fn again(&mut self) {
        if self.retries < RETRIES {
            self.retries += 1;
            self.retry_at = Some(Instant::now() + self.timing.retry);
        } else {
            self.refused = true;
        }
    }

    /// Opens the ports, makes the key and sends `camera_start` (PROTOCOL.md 4q: who receives does both).
    async fn ask(&mut self, want: (bool, bool)) -> Result<(), String> {
        let opts = self.opts.clone();
        let (videos, audios) = (self.backend.video_codecs(), self.backend.audio_codecs());
        if want.0 && videos.is_empty() {
            return Err("no H.264 or HEVC decoder here: install GStreamer's (gstreamer1.0-libav or a VA-API one)".into());
        }
        let key: [u8; 16] = luch_proto::crypt::random().ok_or("no random numbers")?;
        let counters = self.counters.clone();
        let keyframe = self.keyframe.clone();
        let sound = self.sound.clone();
        let s = self.session.as_mut().ok_or("no connection")?;
        s.end_media();
        *locked(&sound) = None;
        s.on = false;
        // A link-local IPv6 address binds only with its interface: any address of the family then, the phone's
        // address is checked on every packet anyway.
        let at = match s.local {
            IpAddr::V6(v6) if (v6.segments()[0] & 0xffc0) == 0xfe80 => {
                IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED)
            }
            a => a,
        };
        let seal = || Seal::new(&key).ok_or("no cipher");
        let mut start = msg::CameraStart {
            crypt: "aes-128-gcm".into(),
            key: base64::engine::general_purpose::STANDARD.encode(key),
            ..Default::default()
        };
        if want.0 {
            let sock = UdpSocket::bind((at, 0)).await.map_err(|e| e.to_string())?;
            let _ = socket2::SockRef::from(&sock).set_recv_buffer_size(4 << 20);
            start.video_port = Some(sock.local_addr().map_err(|e| e.to_string())?.port());
            start.video = Some(msg::CameraWant {
                lens: opts.lens.clone(),
                width: Some(opts.width),
                height: Some(opts.height),
                fps: Some(opts.fps),
                codecs: videos,
            });
            s.fresh.store(true, Ordering::SeqCst);
            s.tasks.push(tokio::spawn(video_rx(
                sock,
                s.peer,
                seal()?,
                s.decoder.clone(),
                s.fresh.clone(),
                keyframe,
                counters.clone(),
            )));
        }
        if want.1 {
            let sock = UdpSocket::bind((at, 0)).await.map_err(|e| e.to_string())?;
            start.audio_port = Some(sock.local_addr().map_err(|e| e.to_string())?.port());
            start.audio = Some(msg::CameraSound { codecs: audios });
            s.tasks.push(tokio::spawn(audio_rx(
                sock,
                s.peer,
                seal()?,
                sound,
                counters,
            )));
        }
        s.asked = want;
        s.answer_by = Some(Instant::now() + self.timing.answer);
        s.cmd
            .send(Cmd::Send(start.to_value()))
            .await
            .map_err(|_| "the connection to the phone closed".to_string())?;
        self.say(json!({"state": "connecting"}));
        Ok(())
    }

    /// The phone's word on our `camera_start`.
    async fn heard(&mut self, v: Value) {
        match v["t"].as_str().unwrap_or("") {
            "camera_state" => {
                let s = msg::CameraState::read(&v);
                match s.state.as_str() {
                    "asking" => {
                        if let Some(sess) = self.session.as_mut() {
                            sess.answer_by = Some(Instant::now() + self.timing.asking);
                        }
                        self.say(json!({"state": "asking"}));
                    }
                    "on" => {
                        if let Err(e) = self.on(&s, &v) {
                            eprintln!("[luchd] camera {}: {e}", self.id);
                            self.send(json!({"t": "camera_stop"})).await;
                            self.end_session();
                            self.off("failed", Some(&e));
                            self.refused = true;
                        }
                    }
                    "off" => {
                        let reason = s.reason.as_deref().unwrap_or("failed");
                        self.end_session();
                        self.off(reason, s.detail.as_deref());
                        // Its person said no (or stopped it there): the same program still holding the node asks
                        // nobody again.
                        self.refused = true;
                    }
                    _ => {}
                }
            }
            // A phone older than section 4q, or a TV: it does not know the message.
            "error" if v["for"] == "camera_start" => {
                let code = v["code"].as_str().unwrap_or("error");
                self.end_session();
                if code == "unknown" {
                    self.off(
                        "unsupported",
                        Some("this Luch on the phone is older than its camera for a computer: update it"),
                    );
                } else {
                    self.off("failed", Some(code));
                }
                self.refused = true;
            }
            _ => {}
        }
    }

    /// The phone sends: the decoder and the playout for what it says it sends.
    fn on(&mut self, s: &msg::CameraState, said: &Value) -> Result<(), String> {
        let (width, height) = (self.opts.width, self.opts.height);
        let sess = self.session.as_mut().ok_or("no session")?;
        sess.answer_by = None;
        if let (Some(v), Some(picture)) = (&s.video, &self.picture) {
            let rotation = v.rotation.unwrap_or(0);
            let made_for = (v.codec.clone(), v.width, v.height, rotation);
            match &sess.decodes {
                Some(d) if *d == made_for => {}
                Some(d) if (&d.0, d.1, d.2) == (&v.codec, v.width, v.height) => {
                    if let Some(dec) = locked(&sess.decoder).as_mut() {
                        dec.turn(rotation);
                    }
                    sess.decodes = Some(made_for);
                }
                _ => {
                    let dec =
                        self.backend
                            .decoder(&v.codec, width, height, rotation, picture.clone())?;
                    *locked(&sess.decoder) = Some(dec);
                    sess.fresh.store(true, Ordering::SeqCst);
                    sess.decodes = Some(made_for);
                    // What came before the decoder was there is gone: a key frame to start from.
                    let _ = self.keyframe.try_send(());
                }
            }
        }
        if let Some(a) = &s.audio {
            if a.channels != 1 || a.rate != playout::RATE {
                return Err(format!(
                    "a microphone is one channel at 48000 Hz, not {} at {}",
                    a.channels, a.rate
                ));
            }
            if locked(&self.sound).is_none() || !sess.on {
                let dec = luch_recv::media::decoder_for(&a.codec, a.rate, 1)?;
                *locked(&self.sound) = Some(Playout::new(1, dec).with_frame_ms(a.frame_ms));
            }
        }
        sess.on = true;
        self.retries = 0;
        let mut state = json!({"state": "on"});
        for k in ["video", "audio", "remembered"] {
            if !said[k].is_null() {
                state[k] = said[k].clone();
            }
        }
        self.say(state);
        Ok(())
    }

    async fn timers(&mut self) {
        let now = Instant::now();
        let due = |t: &mut Option<Instant>| {
            if t.is_some_and(|t| t <= now) {
                *t = None;
                true
            } else {
                false
            }
        };
        if due(&mut self.stop_at) && self.want() == (false, false) && self.session.is_some() {
            self.send(json!({"t": "camera_stop"})).await;
            self.end_session();
            self.off("idle", None);
        }
        if due(&mut self.start_at) | due(&mut self.retry_at) {
            self.begin().await;
        }
        if self
            .session
            .as_ref()
            .and_then(|s| s.answer_by)
            .is_some_and(|t| t <= now)
        {
            self.send(json!({"t": "camera_stop"})).await;
            self.end_session();
            self.off("no_answer", Some("the phone did not answer"));
            self.refused = true;
        }
    }

    fn next_timer(&self) -> Option<Instant> {
        [
            self.start_at,
            self.stop_at,
            self.retry_at,
            self.session.as_ref().and_then(|s| s.answer_by),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    async fn asked(&mut self, ask: Ask) -> bool {
        match ask {
            Ask::Used { video, on } => {
                if video {
                    self.used.0 = on;
                } else {
                    self.used.1 = on;
                }
                self.reconsider();
            }
            Ask::Start(done) => {
                self.forced = true;
                self.refused = false;
                self.retries = 0;
                self.reconsider();
                if self.start_at.is_some() {
                    self.start_at = Some(Instant::now());
                }
                let _ = done.send(Ok(()));
            }
            Ask::Stop(done) => {
                self.forced = false;
                self.start_at = None;
                self.retry_at = None;
                if self.session.is_some() {
                    self.send(json!({"t": "camera_stop"})).await;
                    self.end_session();
                }
                // A program still holding a node gets nothing more until it lets go, or Start.
                self.refused = self.want() != (false, false);
                self.off("stopped", None);
                let _ = done.send(Ok(()));
            }
            Ask::Set(set, done) => {
                if let Some(l) = &set.lens {
                    self.opts.lens = Some(l.clone());
                }
                let r = if self.session.as_ref().is_some_and(|s| s.on) {
                    self.send(set.to_value()).await;
                    Ok(())
                } else if set.torch.is_some() || set.zoom.is_some() {
                    Err("the camera is not on".to_string())
                } else {
                    Ok(())
                };
                let _ = done.send(r);
            }
            Ask::Close(done) => {
                if self.session.is_some() {
                    self.send(json!({"t": "camera_stop"})).await;
                    self.end_session();
                }
                let _ = done.send(());
                return false;
            }
        }
        true
    }

    async fn run(
        mut self,
        mut asks: mpsc::UnboundedReceiver<Ask>,
        mut keyframes: mpsc::Receiver<()>,
    ) {
        loop {
            let timer = self.next_timer();
            tokio::select! {
                a = asks.recv() => {
                    let Some(a) = a else { break };
                    if !self.asked(a).await {
                        break;
                    }
                }
                e = next_event(&mut self.session) => match e {
                    Ok(v) => self.heard(v).await,
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => {
                        // The connection went (the phone left the network, or Luch was closed on it).
                        self.end_session();
                        self.off("disconnected", None);
                        if self.want() != (false, false) && !self.refused {
                            self.again();
                        }
                    }
                },
                _ = at(timer) => self.timers().await,
                Some(()) = keyframes.recv() => {
                    let now = Instant::now();
                    if self.last_keyframe.is_none_or(|t| now - t >= KEYFRAME_EVERY)
                        && self.session.as_ref().is_some_and(|s| s.on)
                    {
                        self.last_keyframe = Some(now);
                        self.send(json!({"t": "keyframe"})).await;
                    }
                }
            }
        }
        self.end_session();
    }
}

async fn next_event(s: &mut Option<Session>) -> Result<Value, broadcast::error::RecvError> {
    match s {
        Some(s) => s.events.recv().await,
        None => std::future::pending().await,
    }
}

async fn at(t: Option<Instant>) {
    match t {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending().await,
    }
}

/// A phone whose nodes are there.
struct Device {
    name: String,
    camera: Value,
    opts: Options,
    asks: mpsc::UnboundedSender<Ask>,
    state: Arc<Mutex<Value>>,
    counters: Arc<Counters>,
    nodes: (Option<String>, Option<String>),
    /// The camera's preview; none without a camera's node.
    peek: Option<Arc<Peek>>,
}

/// The phones enabled here and their nodes.
pub struct Manager {
    backend: Arc<dyn Backend>,
    phones: Arc<dyn Phones>,
    /// cameras.json; none: nothing is kept (tests).
    file: Option<PathBuf>,
    timing: Timing,
    changed: Changed,
    devices: tokio::sync::Mutex<HashMap<String, Device>>,
}

/// A phone's id as part of a node's name.
fn node_part(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

impl Manager {
    pub fn new(
        backend: Arc<dyn Backend>,
        phones: Arc<dyn Phones>,
        file: Option<PathBuf>,
        timing: Timing,
        changed: Changed,
    ) -> Manager {
        Manager {
            backend,
            phones,
            file,
            timing,
            changed,
            devices: Default::default(),
        }
    }

    fn saved(&self) -> Value {
        self.file
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}))
    }

    fn save(&self, devices: &HashMap<String, Device>) {
        let Some(file) = &self.file else { return };
        let all: serde_json::Map<String, Value> = devices
            .iter()
            .map(|(id, d)| {
                (
                    id.clone(),
                    json!({"name": d.name, "camera": d.camera, "options": d.opts}),
                )
            })
            .collect();
        let text = serde_json::to_string_pretty(&Value::Object(all)).unwrap_or_default();
        if let Err(e) = std::fs::write(file, text) {
            eprintln!("[luchd] camera: {}: {e}", file.display());
        }
    }

    /// The nodes of the phones enabled before luchd was started last. Returns what could not be made (PipeWire not
    /// up yet), to try again.
    pub async fn restore(&self) -> Result<(), String> {
        let saved = self.saved();
        let mut devices = self.devices.lock().await;
        let mut failed = Ok(());
        for (id, d) in saved.as_object().into_iter().flatten() {
            if devices.contains_key(id) {
                continue;
            }
            let Ok(opts) = serde_json::from_value::<Options>(d["options"].clone()) else {
                continue;
            };
            let name = d["name"].as_str().unwrap_or("Phone");
            match self.make(id, name, &d["camera"], opts) {
                Ok(dev) => {
                    devices.insert(id.clone(), dev);
                }
                Err(e) => failed = Err(format!("{name}: {e}")),
            }
        }
        failed
    }

    /// The nodes and the task of one phone.
    fn make(&self, id: &str, name: &str, camera: &Value, opts: Options) -> Result<Device, String> {
        let (asks, asked) = mpsc::unbounded_channel();
        let (keyframe, keyframes) = mpsc::channel(1);
        let sound: Sound = Arc::new(Mutex::new(None));
        let used = |video: bool| -> pw::Used {
            let asks = asks.clone();
            Box::new(move |on| {
                let _ = asks.send(Ask::Used { video, on });
            })
        };
        let part = node_part(id);
        let named = |kind: &str| pw::Named {
            name: format!("luch.{kind}.{part}"),
            description: format!("{name} (Luch)"),
        };
        let peek = opts
            .video
            .then(|| Arc::new(Peek::new(opts.width, opts.height)));
        let picture = match &peek {
            Some(peek) => Some(Arc::new(Tee {
                node: self.backend.camera(
                    &named("camera"),
                    opts.width,
                    opts.height,
                    opts.fps,
                    used(true),
                )?,
                peek: peek.clone(),
            }) as Arc<dyn Picture>),
            None => None,
        };
        let microphone = match opts.audio {
            true => Some(self.backend.microphone(
                &named("microphone"),
                fill_from(sound.clone()),
                used(false),
            )?),
            false => None,
        };
        let state = Arc::new(Mutex::new(json!({
            "state": "off",
            "reason": "idle",
            "used": {"camera": false, "microphone": false},
            "forced": false,
        })));
        let counters = Arc::new(Counters::default());
        let actor = Actor {
            id: id.to_string(),
            opts: opts.clone(),
            timing: self.timing,
            backend: self.backend.clone(),
            phones: self.phones.clone(),
            state: state.clone(),
            changed: self.changed.clone(),
            picture,
            sound,
            counters: counters.clone(),
            used: (false, false),
            forced: false,
            refused: false,
            session: None,
            start_at: None,
            stop_at: None,
            retry_at: None,
            retries: 0,
            keyframe,
            last_keyframe: None,
        };
        tokio::spawn(async move {
            actor.run(asked, keyframes).await;
            // The microphone's node goes with its task: after the last word to the phone.
            drop(microphone);
        });
        Ok(Device {
            name: name.to_string(),
            camera: camera.clone(),
            nodes: (
                opts.video.then(|| named("camera").name),
                opts.audio.then(|| named("microphone").name),
            ),
            opts,
            asks,
            state,
            counters,
            peek,
        })
    }

    async fn close(dev: Device) {
        let (tx, rx) = oneshot::channel();
        if dev.asks.send(Ask::Close(tx)).is_ok() {
            let _ = rx.await;
        }
    }

    async fn offer(&self, id: &str) -> Option<Offer> {
        self.phones.offers().await.into_iter().find(|o| o.id == id)
    }

    /// Makes the phone's nodes (or makes them anew with other options): {"video","audio","width","height","fps",
    /// "lens"}, each optional. Returns the phone's row as in `phones`.
    pub async fn enable(&self, id: &str, options: &Value) -> Result<Value, String> {
        let offer = self.offer(id).await;
        let mut devices = self.devices.lock().await;
        let (name, camera, base) = match (&offer, devices.get(id)) {
            (Some(o), Some(d)) => (o.name.clone(), o.camera.clone(), d.opts.clone()),
            (Some(o), None) => (
                o.name.clone(),
                o.camera.clone(),
                Options::default_for(&o.camera),
            ),
            (None, Some(d)) => (d.name.clone(), d.camera.clone(), d.opts.clone()),
            (None, None) => {
                return Err(format!(
                    "{id} has not offered a camera: connect to the phone first (`luchctl connect {id}`), with Luch \
                     0.8 or newer on it"
                ))
            }
        };
        let opts = base.with(options, &camera)?;
        if let Some(old) = devices.remove(id) {
            if old.opts == opts {
                devices.insert(id.to_string(), old);
                return Ok(Self::row(id, devices.get(id), offer.as_ref()));
            }
            // The nodes' size is theirs for life: other options are other nodes.
            Self::close(old).await;
        }
        let made = self.make(id, &name, &camera, opts);
        let result = made.map(|dev| {
            devices.insert(id.to_string(), dev);
            Self::row(id, devices.get(id), offer.as_ref())
        });
        self.save(&devices);
        result
    }

    /// Takes the phone's nodes away, stopping its camera first.
    pub async fn disable(&self, id: &str) -> Result<(), String> {
        let mut devices = self.devices.lock().await;
        let dev = devices
            .remove(id)
            .ok_or_else(|| format!("{id} is not enabled"))?;
        Self::close(dev).await;
        self.save(&devices);
        (self.changed)(id, &json!({"state": "off", "reason": "disabled"}));
        Ok(())
    }

    async fn ask(
        &self,
        id: &str,
        make: impl FnOnce(oneshot::Sender<Result<(), String>>) -> Ask,
    ) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        {
            let devices = self.devices.lock().await;
            let dev = devices.get(id).ok_or_else(|| {
                format!("{id} is not enabled: `luchctl camera enable {id}` first")
            })?;
            dev.asks
                .send(make(tx))
                .map_err(|_| "the camera's task ended".to_string())?;
        }
        rx.await
            .map_err(|_| "the camera's task ended".to_string())?
    }

    /// Asks the phone for what is enabled now, whether a program uses the nodes or not.
    pub async fn start(&self, id: &str) -> Result<(), String> {
        self.ask(id, Ask::Start).await
    }

    /// Stops the phone's camera and microphone now; they start again when a program opens a node anew, or on `start`.
    pub async fn stop(&self, id: &str) -> Result<(), String> {
        self.ask(id, Ask::Stop).await
    }

    /// Changes what the phone sends ({"lens","torch","zoom"}: at once, on the running camera) or what is asked of it
    /// ({"width","height","fps","video","audio"}: the nodes are made anew).
    pub async fn set(&self, id: &str, change: &Value) -> Result<(), String> {
        if !change.is_object() {
            return Err("the change must be a JSON object".into());
        }
        let known = [
            "lens", "torch", "zoom", "width", "height", "fps", "video", "audio",
        ];
        if let Some(k) = change
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, _)| k)
            .find(|k| !known.contains(&k.as_str()))
        {
            return Err(format!("{k} is not something to set: {}", known.join(", ")));
        }
        let remake = ["width", "height", "fps", "video", "audio"]
            .iter()
            .any(|k| !change[*k].is_null());
        let set = msg::CameraSet {
            lens: change["lens"].as_str().map(String::from),
            torch: change["torch"].as_bool(),
            zoom: change["zoom"].as_f64().filter(|z| *z >= 1.0),
            ..Default::default()
        };
        if !change["zoom"].is_null() && set.zoom.is_none() {
            return Err("zoom must be a number, 1 or more".into());
        }
        if !change["torch"].is_null() && set.torch.is_none() {
            return Err("torch must be true or false".into());
        }
        if remake {
            self.enable(id, change).await?;
            if set.torch.is_none() && set.zoom.is_none() {
                return Ok(());
            }
        }
        if set.lens.is_some() || set.torch.is_some() || set.zoom.is_some() {
            let lens = set.lens.clone();
            self.ask(id, |tx| Ask::Set(set, tx)).await?;
            if let Some(l) = lens {
                let mut devices = self.devices.lock().await;
                if let Some(d) = devices.get_mut(id) {
                    d.opts.lens = Some(l);
                }
                self.save(&devices);
            }
        }
        Ok(())
    }

    fn state_of(dev: &Device) -> Value {
        let mut s = locked(&dev.state).clone();
        s["nodes"] = json!({"camera": dev.nodes.0, "microphone": dev.nodes.1});
        s["frames"] = json!(dev.counters.frames.load(Ordering::Relaxed));
        s["packets"] = json!(dev.counters.packets.load(Ordering::Relaxed));
        s
    }

    fn row(id: &str, dev: Option<&Device>, offer: Option<&Offer>) -> Value {
        let mut row = json!({
            "id": id,
            "name": offer.map(|o| o.name.as_str()).or(dev.map(|d| d.name.as_str())),
            "connected": offer.is_some_and(|o| o.connected),
            "enabled": dev.is_some(),
            "camera": offer.map(|o| &o.camera).or(dev.map(|d| &d.camera)),
        });
        if let Some(d) = dev {
            row["options"] = json!(d.opts);
            row["state"] = Self::state_of(d);
        }
        row
    }

    /// A phone's state: {"state": "off" | "connecting" | "asking" | "on", "reason", "detail", "video", "audio",
    /// "used", "forced", "nodes", "frames", "packets"}.
    pub async fn state(&self, id: &str) -> Result<Value, String> {
        let devices = self.devices.lock().await;
        devices
            .get(id)
            .map(Self::state_of)
            .ok_or_else(|| format!("{id} is not enabled"))
    }

    /// The camera's newest picture, small (`PREVIEW_WIDTH` wide at most), while it is on: None until a picture
    /// came after the first look, and while the camera is off. Pictures are kept for a preview only for a while
    /// after each call.
    pub async fn preview(&self, id: &str) -> Result<Option<Shot>, String> {
        let devices = self.devices.lock().await;
        let dev = devices
            .get(id)
            .ok_or_else(|| format!("{id} is not enabled"))?;
        let peek = dev
            .peek
            .as_ref()
            .ok_or_else(|| format!("{id}: only its microphone is enabled, no camera to look at"))?;
        Ok(peek.look())
    }

    /// Every phone that offers a camera or is enabled, by name.
    pub async fn phones(&self) -> Value {
        let offers = self.phones.offers().await;
        let devices = self.devices.lock().await;
        let mut rows: Vec<Value> = offers
            .iter()
            .map(|o| Self::row(&o.id, devices.get(&o.id), Some(o)))
            .collect();
        for (id, d) in devices.iter() {
            if !offers.iter().any(|o| &o.id == id) {
                rows.push(Self::row(id, Some(d), None));
            }
        }
        rows.sort_by(|a, b| {
            (a["name"].as_str(), a["id"].as_str()).cmp(&(b["name"].as_str(), b["id"].as_str()))
        });
        Value::Array(rows)
    }
}

#[cfg(test)]
mod tests;
