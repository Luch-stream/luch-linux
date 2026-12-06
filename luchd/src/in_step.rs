//! This computer in step with a group (docs/dbus.md, `LocalInStep`): while a group plays, the computer's own sound
//! is played here too, as late as the receivers play it.
//!
//! The session's sound goes to luchd's null sink (`luch_cast`, the default output for the session), whose monitor is
//! what the receivers get. A second branch of the same capture plays it to the output that was the default before:
//! the sample of pts p is heard at p + D_a + this computer's offset, the moment every receiver presents it.
//!
//! The output keeps its own time, its sound card's, which drifts from the pipeline's clock (the group's). A sink
//! slaved to the pipeline's clock by GStreamer jumps when the drift adds up (40 ms by default: a click every few
//! minutes at 200 ppm). So the branch ends in an appsink, and its own pipeline plays the output by the card's clock;
//! between the two, `Follow` keeps each sample on time as the receivers' playout does (luch-recv's playout.rs): a PI
//! regulator on the error between when a sample is heard and when it is due, single samples dropped or repeated, each
//! spread over 20 ms. When a sample is heard is exact: its time on the output's clock plus the output pipeline's
//! latency, mapped to the pipeline's clock by reading both. The sink's own latency, as the sound server reports it,
//! only makes D larger when the sink needs more than D gives.
//! The picture on this screen is the source and cannot wait: only the sound plays in step.

use crate::compat::AsChunks as _;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gstreamer::{self as gst, prelude::*};
use gstreamer_app as gst_app;
use serde_json::{json, Value};

/// The id this computer has in `SetOffset` and in a group's stats.
pub const LOCAL_ID: &str = "local";

/// The tee in a group's pipeline that the sound to the receivers and the branch here both come from.
pub const TEE: &str = "at";

static ON: AtomicBool = AtomicBool::new(true);
/// Bumped when this computer's offset changes, so that a playing group reads it again.
static OFFSET_GEN: AtomicU64 = AtomicU64::new(0);

/// "This computer plays in step": on by default.
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Saved in ~/.config/luch/local-in-step; a playing group follows it within a second.
pub fn set(on: bool) {
    if !on {
        silence_all();
    }
    ON.store(on, Ordering::Relaxed);
    if let Ok(d) = crate::config_dir() {
        let _ = std::fs::write(d.join("local-in-step"), if on { "1" } else { "0" });
    }
}

/// At start: the saved setting.
pub fn load() {
    if let Ok(d) = crate::config_dir() {
        let on = std::fs::read_to_string(d.join("local-in-step")).map_or(true, |t| t.trim() != "0");
        ON.store(on, Ordering::Relaxed);
    }
}

/// This computer's offset changed (`SetOffset("local", ..)`).
pub fn offset_changed() {
    OFFSET_GEN.fetch_add(1, Ordering::Relaxed);
}

/// The branches playing now, to be silenced at once from anywhere: before the output they play to could become the
/// one the session records (which would play every sound again, D later, over and over).
static PLAYING: Mutex<Vec<gst::Element>> = Mutex::new(Vec::new());

/// Mutes every branch playing here; the session takes it away or plays it again at its next tick.
pub fn silence_all() {
    for s in PLAYING.lock().unwrap().iter() {
        s.set_property("mute", true);
    }
}

/// The delay the branch plays at (ns): the sample of pts p is heard at p + D_a + offset.
pub fn delay_ns(d_audio_ms: f64, offset_ms: f64) -> f64 {
    (d_audio_ms + offset_ms) * 1e6
}

/// Beyond this need this computer does not hold the whole group back: an output that reports seconds of latency (a
/// PulseAudio null sink, a network sink) plays late rather than make every receiver wait.
pub const MAX_NEED_MS: f64 = 500.0;

/// How late a captured buffer reaches the branch at least (the capture's 10 ms buffer), when the pipeline gave the
/// sink no latency of its own.
const CAPTURE_MS: f64 = 10.0;

/// What D must at least be for this computer (like a receiver's `need_ms`): the capture's latency, the sink's own,
/// and a little room; more by an offset that plays earlier.
pub fn need_ms(latency_ms: f64, sink_latency_ms: f64, offset_ms: f64) -> f64 {
    let r = latency_ms.max(CAPTURE_MS) + sink_latency_ms + 5.0 + (-offset_ms).max(0.0);
    (r * 10.0).round() / 10.0
}

/// A sink's latency in ms from `pactl list sinks`: its `Latency: N usec`.
pub fn parse_sink_latency(list: &str, name: &str) -> Option<f64> {
    let mut mine = false;
    for line in list.lines() {
        let l = line.trim();
        if l.starts_with("Sink #") {
            mine = false;
        } else if let Some(n) = l.strip_prefix("Name: ") {
            mine = n.trim() == name;
        } else if let (true, Some(rest)) = (mine, l.strip_prefix("Latency: ")) {
            let us: f64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(us / 1000.0);
        }
    }
    None
}

fn sink_latency_ms(name: &str) -> Option<f64> {
    let o = std::process::Command::new("pactl")
        .env("LC_ALL", "C")
        .args(["list", "sinks"])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    parse_sink_latency(&String::from_utf8_lossy(&o.stdout), name)
}

/// The branch from the tee to a sink of this computer: an appsink on the session's pipeline, and the output's own
/// pipeline fed from it through `Follow`.
struct Player {
    pad: gst::Pad,
    queue: gst::Element,
    convert: gst::Element,
    appsink: gst::Element,
    out: gst::Pipeline,
    sink: gst::Element,
    device: String,
    follow: Arc<Mutex<Follow>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Player {
    fn start(p: &gst::Pipeline, device: &str) -> Result<Player, String> {
        let tee = p.by_name(TEE).ok_or("no tee in the pipeline")?;
        let e = |e: gst::glib::BoolError| e.to_string();
        // Never in the way of the receivers' branch: it drops, it does not block. The appsink takes everything at
        // once; Follow holds the sound until it is due.
        let queue = gst::ElementFactory::make("queue")
            .property("max-size-time", 1_000_000_000u64)
            .property("max-size-buffers", 0u32)
            .property("max-size-bytes", 0u32)
            .property_from_str("leaky", "downstream")
            .build()
            .map_err(e)?;
        let convert = gst::ElementFactory::make("audioconvert")
            .build()
            .map_err(e)?;
        let appsink = gst_app::AppSink::builder()
            .caps(&pcm_caps())
            .sync(false)
            .build();
        let follow = Arc::new(Mutex::new(Follow::default()));
        {
            let follow = follow.clone();
            appsink.set_callbacks(
                gst_app::AppSinkCallbacks::builder()
                    .new_sample(move |s| {
                        let sample = s.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                        let buf = sample.buffer().ok_or(gst::FlowError::Error)?;
                        let (Some(pts), Ok(map)) = (buf.pts(), buf.map_readable()) else {
                            return Ok(gst::FlowSuccess::Ok);
                        };
                        let pcm: Vec<i16> = map
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|b| i16::from_le_bytes(*b))
                            .collect();
                        follow.lock().unwrap().push(pts.nseconds(), &pcm);
                        Ok(gst::FlowSuccess::Ok)
                    })
                    .build(),
            );
        }
        let appsink: gst::Element = appsink.upcast();
        // The output by its own clock: pulsesink provides the pipeline's clock (the card's), and plays each buffer at
        // its time.
        let out = gst::parse::launch(&format!(
            "appsrc name=src format=time is-live=false block=true max-bytes={} caps={} \
             ! audioconvert ! audioresample ! pulsesink name=sink buffer-time=40000 latency-time=10000 sync=true",
            FRAME * CH * 2 * 2,
            pcm_caps()
        ))
        .map_err(|e| e.to_string())?
        .downcast::<gst::Pipeline>()
        .map_err(|_| "not a pipeline".to_string())?;
        let sink = out.by_name("sink").ok_or("no sink")?;
        sink.set_property("device", device);
        sink.set_property("mute", true);
        sink.set_property("client-name", "Luch");
        let src = out
            .by_name("src")
            .and_then(|s| s.downcast::<gst_app::AppSrc>().ok())
            .ok_or("no appsrc")?;
        p.add_many([&queue, &convert, &appsink]).map_err(e)?;
        let undo = || {
            let _ = p.remove_many([&queue, &convert, &appsink]);
        };
        if gst::Element::link_many([&queue, &convert, &appsink]).is_err() {
            undo();
            return Err("cannot link the branch".into());
        }
        let Some(pad) = tee.request_pad_simple("src_%u") else {
            undo();
            return Err("no pad on the tee".into());
        };
        let sink_pad = queue.static_pad("sink").ok_or("queue without a pad")?;
        if pad.link(&sink_pad).is_err() {
            tee.release_request_pad(&pad);
            undo();
            return Err("cannot link the tee".into());
        }
        for el in [&appsink, &convert, &queue] {
            let _ = el.sync_state_with_parent();
        }
        if out.set_state(gst::State::Playing).is_err() {
            let _ = out.set_state(gst::State::Null);
            return Err(format!("cannot play to {device}"));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (follow, stop, main, out) = (follow.clone(), stop.clone(), p.clone(), out.clone());
            std::thread::Builder::new()
                .name("luchd-in-step".into())
                .spawn(move || feed(&src, &out, &main, &follow, &stop))
                .map_err(|e| e.to_string())?
        };
        PLAYING.lock().unwrap().push(sink.clone());
        Ok(Player {
            pad,
            queue,
            convert,
            appsink,
            out,
            sink,
            device: device.to_string(),
            follow,
            stop,
            thread: Some(thread),
        })
    }

    /// The latency of the output's pipeline, ms: from a buffer's time to it being heard.
    fn latency_ms(&self) -> f64 {
        latency_ns(&self.out) / 1e6
    }

    fn set_delay(&self, ns: f64) {
        self.follow.lock().unwrap().delay = Some(ns);
    }

    fn set_muted(&self, muted: bool) {
        if self.sink.property::<bool>("mute") != muted {
            self.sink.set_property("mute", muted);
        }
    }

    /// Off the playing pipeline: the tee's pad unlinked when no buffer is on it, the branch stopped and removed.
    fn stop(mut self, p: &gst::Pipeline) {
        self.set_muted(true);
        let (tx, rx) = std::sync::mpsc::channel();
        self.pad.add_probe(gst::PadProbeType::IDLE, move |pad, _| {
            if let Some(peer) = pad.peer() {
                let _ = pad.unlink(&peer);
            }
            let _ = tx.send(());
            gst::PadProbeReturn::Remove
        });
        let _ = rx.recv_timeout(Duration::from_millis(500));
        if let Some(tee) = p.by_name(TEE) {
            tee.release_request_pad(&self.pad);
        }
        for el in [&self.appsink, &self.convert, &self.queue] {
            let _ = el.set_state(gst::State::Null);
        }
        let _ = p.remove_many([&self.queue, &self.convert, &self.appsink]);
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.out.set_state(gst::State::Null);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn pcm_caps() -> gst::Caps {
    gst::Caps::builder("audio/x-raw")
        .field("format", "S16LE")
        .field("layout", "interleaved")
        .field("rate", 48_000i32)
        .field("channels", CH as i32)
        .build()
}

/// A pipeline's running time now, ns.
fn running_ns(p: &gst::Pipeline) -> Option<f64> {
    let now = p.clock()?.time();
    Some(now.nseconds() as f64 - p.base_time()?.nseconds() as f64)
}

/// A pipeline's latency, ns: what its sinks add to a buffer's time when they play it (0 unless it is live).
fn latency_ns(p: &gst::Pipeline) -> f64 {
    let mut q = gst::query::Latency::new();
    if !p.query(&mut q) {
        return 0.0;
    }
    match q.result() {
        (true, min, _) => min.nseconds() as f64,
        _ => 0.0,
    }
}

/// The output's thread: a frame at a time from `follow` into the output's pipeline, which takes them as its card
/// plays (the push blocks while it holds two). Each frame is stamped on from the last: the output's own time, by
/// which it is heard at its stamp plus the pipeline's latency.
fn feed(
    src: &gst_app::AppSrc,
    out: &gst::Pipeline,
    main: &gst::Pipeline,
    follow: &Mutex<Follow>,
    stop: &AtomicBool,
) {
    let mut n: u64 = 0;
    let mut frame = vec![0i16; FRAME * CH];
    while !stop.load(Ordering::Relaxed) {
        let at = gst::ClockTime::from_nseconds(n * FRAME as u64 * 1_000_000_000 / 48_000);
        // When this frame is heard, on the session pipeline's clock: both clocks read together.
        let heard = match (running_ns(main), running_ns(out)) {
            (Some(m), Some(o)) => {
                let lat = latency_ns(out);
                // Before the output runs (its first frames), it is heard at once, at its latency.
                Some(m + (at.nseconds() as f64 + lat - o).max(lat))
            }
            _ => None,
        };
        match heard {
            Some(h) => follow.lock().unwrap().pull(&mut frame, h),
            None => frame.fill(0),
        }
        let bytes: Vec<u8> = frame.iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut buf = gst::Buffer::from_mut_slice(bytes);
        if let Some(b) = buf.get_mut() {
            b.set_pts(at);
            b.set_duration(gst::ClockTime::from_nseconds(
                FRAME as u64 * 1_000_000_000 / 48_000,
            ));
        }
        if src.push_buffer(buf).is_err() {
            break;
        }
        n += 1;
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        PLAYING.lock().unwrap().retain(|s| s != &self.sink);
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.out.set_state(gst::State::Null);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

const FRAME: usize = 240;
const CH: usize = 2;
const NS: f64 = 1e9 / 48_000.0;
/// The regulator, as the receivers' playout's (luch-recv playout.rs): KP in s⁻¹, KI in s⁻², at most 0.1 %.
const KP: f64 = 0.1;
const KI: f64 = 0.005;
const MAX_RATE: f64 = 0.001;
/// The error is averaged over about this long first (the clocks are read once a frame, a little apart), ns.
const SMOOTH_NS: f64 = 500e6;
const DEAD_NS: f64 = 200e3;
/// Beyond this the sound jumps (a new D, a stall), with 3 ms fades, ns.
const HARD_NS: f64 = 20e6;
const FADE: usize = 144;
/// A dropped or repeated sample is read out over this many frames (20 ms).
const SLIDE: u32 = 4;
/// At most this much sound is held, ns (D is at most a few seconds; more is a capture that ran ahead).
const HOLD_NS: f64 = 5e9;

/// What `Follow` counted.
#[derive(Clone, Debug, Default)]
pub struct FollowStats {
    pub dropped: u32,
    pub repeated: u32,
    pub resyncs: u32,
    pub underruns: u32,
    /// The last error, ms: heard minus due (above 0: late).
    pub error_ms: f64,
}

/// The captured sound held until it is due, and played out on time by the output's clock (see the top of the file).
#[derive(Default)]
pub struct Follow {
    fifo: VecDeque<i16>,
    /// The pts of the fifo's first sample, ns on the session pipeline's clock.
    head: Option<f64>,
    /// D_a + offset, ns; None: not playing yet.
    pub delay: Option<f64>,
    smooth: Option<f64>,
    integral: f64,
    rate: f64,
    acc: f64,
    last: Option<f64>,
    slide: u32,
    dir: f64,
    frac: f64,
    prev: [i16; CH],
    fade_in: bool,
    playing: bool,
    pub stats: FollowStats,
}

impl Follow {
    /// Captured sound: interleaved stereo, its first sample's pts in ns.
    pub fn push(&mut self, pts: u64, pcm: &[i16]) {
        let pts = pts as f64;
        let end = self.head.map(|h| h + (self.fifo.len() / CH) as f64 * NS);
        if end.is_none_or(|e| (pts - e).abs() > 2e6) {
            // The first sound, or after a gap of the capture: held from this buffer's pts.
            self.fifo.clear();
            self.head = Some(pts);
            (self.slide, self.frac) = (0, 0.0);
        }
        self.fifo.extend(pcm.iter().copied());
        let most = (HOLD_NS / NS) as usize * CH;
        if self.fifo.len() > most {
            let n = (self.fifo.len() - most) / CH;
            self.fifo.drain(..n * CH);
            self.head = self.head.map(|h| h + n as f64 * NS);
        }
    }

    /// The next FRAME frames for the output, the first of them heard at `heard` (ns on the session's clock).
    pub fn pull(&mut self, out: &mut [i16], heard: f64) {
        out.fill(0);
        let (Some(head), Some(delay)) = (self.head, self.delay) else {
            return;
        };
        if self.fifo.len() < (FRAME + 3) * CH {
            if self.playing {
                self.stats.underruns += 1;
                self.playing = false;
            }
            self.fade_in = true;
            return;
        }
        let e = heard - (head + delay);
        self.stats.error_ms = e / 1e6;
        if !self.playing || e.abs() > HARD_NS {
            if self.playing {
                self.stats.resyncs += 1;
            }
            self.jump(out, e);
            return;
        }
        // The error, averaged, into the regulator.
        let dt = self.last.map_or(0.0, |l| (heard - l).clamp(0.0, 1e9));
        self.last = Some(heard);
        let s = match self.smooth {
            Some(s) => s + (e - s) * (dt / SMOOTH_NS).min(1.0),
            None => e,
        };
        self.smooth = Some(s);
        let es = s / 1e9;
        self.integral = (self.integral + es * dt / 1e9).clamp(-MAX_RATE / KI, MAX_RATE / KI);
        let p = if s.abs() < DEAD_NS { 0.0 } else { KP * es };
        self.rate = (p + KI * self.integral).clamp(-MAX_RATE, MAX_RATE);
        self.render(out);
    }

    /// On time at once: what is past due skipped, or silence until the first sample is due; the sound fades in.
    fn jump(&mut self, out: &mut [i16], e: f64) {
        (self.slide, self.frac, self.acc, self.integral, self.rate) = (0, 0.0, 0.0, 0.0, 0.0);
        (self.smooth, self.last) = (None, None);
        let mut from = 0;
        if e > 0.0 {
            let n = ((e / NS) as usize).min(self.fifo.len() / CH);
            self.fifo.drain(..n * CH);
            self.head = self.head.map(|h| h + n as f64 * NS);
        } else {
            from = (-e / NS) as usize;
        }
        self.fade_in = true;
        // Not playing until a sample is played: silence until the first is due is a wait, not a jump.
        self.playing = false;
        if from >= FRAME || self.fifo.len() < (FRAME + 3) * CH {
            return;
        }
        self.playing = true;
        let n = FRAME - from;
        for (o, s) in out[from * CH..].iter_mut().zip(self.fifo.drain(..n * CH)) {
            *o = s;
        }
        self.head = self.head.map(|h| h + n as f64 * NS);
        self.prev.copy_from_slice(&out[(FRAME - 1) * CH..]);
        self.fade(out, from);
    }

    fn fade(&mut self, out: &mut [i16], from: usize) {
        if std::mem::take(&mut self.fade_in) {
            for i in 0..FADE.min(FRAME - from) {
                let g = (i + 1) as f64 / (FADE + 1) as f64;
                for c in 0..CH {
                    let at = (from + i) * CH + c;
                    out[at] = (out[at] as f64 * g) as i16;
                }
            }
        }
    }

    /// One frame: the samples as they are, or while a dropped or repeated one is spread, read FRAME ± 1/SLIDE apart.
    fn render(&mut self, out: &mut [i16]) {
        self.acc += self.rate * FRAME as f64;
        if self.slide == 0 {
            if self.acc >= 1.0 {
                self.acc -= 1.0;
                self.stats.dropped += 1;
                (self.slide, self.dir) = (SLIDE, 1.0);
            } else if self.acc <= -1.0 {
                self.acc += 1.0;
                self.stats.repeated += 1;
                (self.slide, self.dir) = (SLIDE, -1.0);
            }
        }
        let d = if self.slide > 0 {
            self.slide -= 1;
            self.dir / SLIDE as f64
        } else {
            0.0
        };
        let used = if self.frac == 0.0 && d == 0.0 {
            for (o, s) in out.iter_mut().zip(self.fifo.iter()) {
                *o = *s;
            }
            FRAME
        } else {
            let span = FRAME as f64 + d;
            let last = self.fifo.len() / CH - 1;
            let at = |i: i64, c: usize| -> f64 {
                if i < 0 {
                    self.prev[c] as f64
                } else {
                    self.fifo[(i as usize).min(last) * CH + c] as f64
                }
            };
            for k in 0..FRAME {
                let x = self.frac + k as f64 * span / FRAME as f64;
                let i = x.floor() as i64;
                let t = x - i as f64;
                for c in 0..CH {
                    let (p0, p1, p2, p3) = (at(i - 1, c), at(i, c), at(i + 1, c), at(i + 2, c));
                    let v = p1
                        + 0.5
                            * t
                            * (p2 - p0
                                + t * (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3
                                    + t * (3.0 * (p1 - p2) + p3 - p0)));
                    out[k * CH + c] = v.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16;
                }
            }
            let end = self.frac + span;
            let end = if (end - end.round()).abs() < 1e-6 {
                end.round()
            } else {
                end
            };
            let used = end.floor();
            self.frac = end - used;
            used as usize
        };
        for c in 0..CH {
            self.prev[c] = self.fifo[(used - 1) * CH + c];
        }
        self.fifo.drain(..used * CH);
        self.head = self.head.map(|h| h + used as f64 * NS);
        self.fade(out, 0);
    }
}

/// This computer's part of a playing group: the branch when it plays, its offset and what its sink needs.
pub struct Local {
    player: Option<Player>,
    /// The output it plays to and its offset there, read again when `SetOffset` changes it.
    offset: (String, f64, u64),
    sink_latency: Option<(String, f64, Instant)>,
    why: &'static str,
    need: Option<f64>,
}

impl Default for Local {
    fn default() -> Self {
        Local {
            player: None,
            offset: (String::new(), 0.0, u64::MAX),
            sink_latency: None,
            why: "starting",
            need: None,
        }
    }
}

impl Local {
    /// What D must at least be for this computer, while it plays (none beyond MAX_NEED_MS).
    pub fn need(&self) -> Option<f64> {
        self.player
            .as_ref()
            .and(self.need)
            .filter(|n| *n <= MAX_NEED_MS)
    }

    /// The branch matched to the settings and to where the sound goes now: started, moved to the output that is the
    /// target now, or stopped. Called at the start and once a second, before D is chosen.
    pub fn follow(&mut self, p: &gst::Pipeline) {
        let target = crate::mirror::in_step_target();
        let want = match (target, on(), crate::mirror::local_audio()) {
            (_, false, _) => Err("off"),
            (_, _, false) => Err("local_audio_off"),
            (t, true, true) => t,
        };
        match want {
            Err(why) => {
                if let Some(pl) = self.player.take() {
                    pl.stop(p);
                }
                if why != self.why {
                    eprintln!("[luchd] this computer does not play in step: {why}");
                }
                self.why = why;
            }
            Ok(device) => {
                if self.player.as_ref().is_some_and(|pl| pl.device != device) {
                    if let Some(pl) = self.player.take() {
                        pl.stop(p);
                    }
                }
                if self.player.is_none() {
                    match Player::start(p, &device) {
                        Ok(pl) => {
                            eprintln!("[luchd] this computer plays in step on {device}");
                            self.player = Some(pl);
                            self.why = "";
                        }
                        Err(e) => {
                            if self.why != "no_sink" {
                                eprintln!("[luchd] this computer cannot play in step: {e}");
                            }
                            self.why = "no_sink";
                        }
                    }
                }
                self.refresh(&device);
            }
        }
    }

    /// Its offset for this output and the output's latency (read again every 5 s).
    fn refresh(&mut self, device: &str) {
        let gen = OFFSET_GEN.load(Ordering::Relaxed);
        if self.offset.0 != device || self.offset.2 != gen {
            crate::remember_route(LOCAL_ID, device);
            let key = crate::sync::offset_key(LOCAL_ID, device);
            self.offset = (
                device.to_string(),
                crate::saved_offset(&key).unwrap_or(0.0),
                gen,
            );
        }
        let stale = self
            .sink_latency
            .as_ref()
            .is_none_or(|(d, _, at)| d != device || at.elapsed() >= Duration::from_secs(5));
        if stale {
            let ms = sink_latency_ms(device).unwrap_or(0.0);
            self.sink_latency = Some((device.to_string(), ms, Instant::now()));
        }
    }

    /// The group's D for the sound: this computer plays it that late (plus its offset), and says what it needs.
    /// Its part of the group's stats.
    pub fn apply(&mut self, d_audio_ms: f64) -> Value {
        let offset = self.offset.1;
        let sink_ms = self.sink_latency.as_ref().map_or(0.0, |s| s.1);
        let Some(pl) = &self.player else {
            self.need = None;
            return json!({"in_step": on(), "playing": false, "why": self.why});
        };
        let lat = pl.latency_ms();
        self.need = Some(need_ms(lat, sink_ms, offset));
        // Silent until there is a D to play at, and while the output might be the one recorded (silence_all).
        if d_audio_ms > 0.0 {
            pl.set_delay(delay_ns(d_audio_ms, offset));
            pl.set_muted(false);
        } else {
            pl.set_muted(true);
        }
        let r = |x: f64| (x * 10.0).round() / 10.0;
        let f = pl.follow.lock().unwrap().stats.clone();
        // Its sink needs more than the group waits: it plays as soon as it can, late.
        let late = self.need.is_some_and(|n| n > d_audio_ms + offset.max(0.0));
        json!({"in_step": true, "playing": d_audio_ms > 0.0, "sink": pl.device, "offset_ms": offset,
               "latency_ms": r(lat), "sink_latency_ms": r(sink_ms), "need_ms": self.need,
               "delay_ms": r(d_audio_ms + offset), "late": late,
               "follow": {"error_ms": r(f.error_ms), "dropped": f.dropped, "repeated": f.repeated,
                          "resyncs": f.resyncs, "underruns": f.underruns}})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_delay_is_d_and_the_offset() {
        assert_eq!(delay_ns(150.0, 0.0), 150e6);
        assert_eq!(delay_ns(150.0, -20.5), 129.5e6);
    }

    /// The capture (on the session's clock) played on an output whose card runs `ppm` off, for `minutes`, the time
    /// it is heard read with a little noise: what the output plays, the left channel, and Follow's numbers.
    fn follow(ppm: f64, minutes: f64, mut check: impl FnMut(&[f64], usize)) -> FollowStats {
        let mut f = Follow {
            delay: Some(150e6),
            ..Default::default()
        };
        let mut rng = 0x1234_5678_9abc_u64;
        let mut noise = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            ((rng >> 11) as f64 / (1u64 << 53) as f64 - 0.5) * 200e3 // ±0.1 ms
        };
        let w = 2.0 * std::f64::consts::PI * 997.0 / 48_000.0;
        let (mut captured, mut frame) = (0u64, vec![0i16; FRAME * CH]);
        let frames = (minutes * 60.0 * 200.0) as u64;
        // A minute at a time, checked as it goes: 30 min of samples would not fit.
        let mut chunk: Vec<f64> = Vec::with_capacity(48_000 * 61);
        let mut done = 0usize;
        for n in 0..frames {
            // The card takes 5 ms of its own time: 5 ms·(1 + ppm) of the session's.
            let t = n as f64 * 5e6 * (1.0 + ppm * 1e-6);
            // Captured as the session's clock runs, in 10 ms buffers.
            while (captured as f64) * NS < t + 20e6 {
                let pcm: Vec<i16> = (0..480)
                    .flat_map(|i| {
                        let v = ((captured + i) as f64 * w).sin() * 16000.0;
                        [v as i16, v as i16]
                    })
                    .collect();
                f.push((captured as f64 * NS) as u64, &pcm);
                captured += 480;
            }
            // Heard 40 ms after it is handed over (the output's buffer).
            f.pull(&mut frame, t + 40e6 + noise());
            chunk.extend(frame.iter().step_by(2).map(|&v| v as f64 / 32768.0));
            if chunk.len() >= 48_000 * 61 || n + 1 == frames {
                check(&chunk, done);
                done += 1;
                // The next minute is checked with the last second of this one before it (the detector settles 1 s).
                chunk.drain(..chunk.len() - 48_000);
            }
        }
        f.stats
    }

    /// 30 minutes, the card 200 ppm off either way: the output never jumps; it slides a sample at a time, spread so
    /// that the tone's phase stays smooth, and plays every sample within a millisecond of when it is due.
    #[test]
    fn the_output_follows_the_groups_clock_without_a_jump() {
        for ppm in [200.0, -200.0] {
            let mut events = 0;
            let mut worst = 0.0f64;
            let s = follow(ppm, 30.0, |x, minute| {
                let r = luch_latency::tone::analyse(x, 48_000, &Default::default());
                // The first second of the first minute: the sound starting (it fades in).
                let skip = if minute == 0 { 2.0 } else { 0.0 };
                events += r.events.iter().filter(|e| e.at_s > skip).count();
                worst = worst.max(r.worst_phase_rad);
                assert!((r.level_dbfs + 6.3).abs() < 0.5, "{}", r.summary());
            });
            assert_eq!(events, 0, "{ppm} ppm: worst phase step {worst}, {s:?}");
            assert_eq!((s.resyncs, s.underruns), (0, 0), "{ppm} ppm: {s:?}");
            // 30 min at 200 ppm is 0.36 s of drift: 17 280 samples, taken up one at a time.
            // The card slow (above 0) plays late: samples dropped.
            let n = if ppm > 0.0 { s.dropped } else { s.repeated };
            assert!((17_000..=17_600).contains(&n), "{ppm} ppm: {s:?}");
            assert!(s.error_ms.abs() < 1.0, "{ppm} ppm: {s:?}");
        }
    }

    /// A new D (or offset) is a jump, faded: the sound plays at the new delay at once.
    #[test]
    fn a_new_delay_jumps_to_it() {
        let mut f = Follow {
            delay: Some(100e6),
            ..Default::default()
        };
        f.push(0, &vec![1000i16; 48_000 * 2]);
        let mut out = vec![0i16; FRAME * CH];
        f.pull(&mut out, 100e6);
        assert_eq!(f.stats.error_ms, 0.0);
        f.pull(&mut out, 105e6);
        assert_eq!(out[FRAME * CH - 1], 1000);
        f.delay = Some(150e6);
        f.pull(&mut out, 110e6);
        assert_eq!(f.stats.resyncs, 1);
        assert!(out.iter().all(|&v| v == 0), "silent until the sound is due");
    }

    #[test]
    fn need_is_the_capture_the_sink_and_room() {
        assert_eq!(need_ms(10.0, 40.0, 0.0), 55.0);
        // A Bluetooth headset that reports 180 ms; a sink given no latency still waits for the capture.
        assert_eq!(need_ms(10.0, 180.0, 0.0), 195.0);
        assert_eq!(need_ms(0.0, 40.0, 0.0), 55.0);
        // An offset that plays earlier needs D to be larger by as much; a later one does not lower it.
        assert_eq!(need_ms(10.0, 40.0, -30.0), 85.0);
        assert_eq!(need_ms(10.0, 40.0, 30.0), 55.0);
    }

    #[test]
    fn sink_latency_from_pactl() {
        let list = "Sink #63\n\tState: RUNNING\n\tName: alsa_output.hdmi\n\tLatency: 100000 usec, configured 0 usec\n\
                    Sink #64\n\tState: RUNNING\n\tName: alsa_output.speaker\n\tDescription: Speaker\n\
                    \tLatency: 23219 usec, configured 21333 usec\n\tFlags: HARDWARE\n";
        assert_eq!(
            parse_sink_latency(list, "alsa_output.speaker"),
            Some(23.219)
        );
        assert_eq!(parse_sink_latency(list, "alsa_output.hdmi"), Some(100.0));
        assert_eq!(parse_sink_latency(list, "bluez_output.x"), None);
    }
}
