//! This computer in step with a group (docs/dbus.md, `LocalInStep`): while a group plays, the computer's own sound
//! is played here too, as late as the receivers play it.
//!
//! The session's sound goes to luchd's null sink (`luch_cast`, the default output for the session), whose monitor is
//! what the receivers get. A second branch of the same capture plays it to the output that was the default before,
//! with `sync` on the pipeline's clock: the sample of pts p is heard at p + D_a + this computer's offset, the moment
//! every receiver presents it. The sink's own latency, as the sound server reports it, is GStreamer's to take off
//! (PipeWire's PulseAudio server reports none for an ALSA output: about a quantum is left, for the offset); it only
//! makes D larger when the sink needs more than D gives.
//! The picture on this screen is the source and cannot wait: only the sound plays in step.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use gstreamer::{self as gst, prelude::*};
use gstreamer_base::prelude::*;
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

/// The delay the branch's sink is given (ns): the sample of pts p is then heard at p + D_a + offset. The pipeline's
/// latency is what the sink adds by itself.
pub fn ts_offset_ns(d_audio_ms: f64, offset_ms: f64, latency_ms: f64) -> i64 {
    ((d_audio_ms + offset_ms - latency_ms) * 1e6).round() as i64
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

/// The branch from the tee to a sink of this computer.
struct Player {
    pad: gst::Pad,
    queue: gst::Element,
    sink: gst::Element,
    device: String,
}

impl Player {
    fn start(p: &gst::Pipeline, device: &str) -> Result<Player, String> {
        let tee = p.by_name(TEE).ok_or("no tee in the pipeline")?;
        let e = |e: gst::glib::BoolError| e.to_string();
        // Room for D (up to a few seconds) and never in the way of the receivers' branch: it drops, it does not block.
        let queue = gst::ElementFactory::make("queue")
            .property("max-size-time", 4_000_000_000u64)
            .property("max-size-buffers", 0u32)
            .property("max-size-bytes", 0u32)
            .property_from_str("leaky", "downstream")
            .build()
            .map_err(e)?;
        // Its own clock stays out (the pipeline's is the pts clock the receivers are on); async off, so that a sink
        // added to a playing pipeline does not send it back to wait for a preroll.
        let sink = gst::ElementFactory::make("pulsesink")
            .property("device", device)
            .property("provide-clock", false)
            .property("async", false)
            .property("sync", true)
            .property("mute", true)
            .property("client-name", "Luch")
            .build()
            .map_err(e)?;
        p.add_many([&queue, &sink]).map_err(e)?;
        let undo = || {
            let _ = p.remove_many([&queue, &sink]);
        };
        if queue.link(&sink).is_err() {
            undo();
            return Err("cannot link the sink".into());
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
        let _ = sink.sync_state_with_parent();
        let _ = queue.sync_state_with_parent();
        let _ = p.recalculate_latency();
        PLAYING.lock().unwrap().push(sink.clone());
        Ok(Player {
            pad,
            queue,
            sink,
            device: device.to_string(),
        })
    }

    /// The latency the pipeline gave this sink, ms.
    fn latency_ms(&self) -> f64 {
        self.sink
            .downcast_ref::<gstreamer_base::BaseSink>()
            .map_or(0.0, |s| s.latency().nseconds() as f64 / 1e6)
    }

    fn set_delay(&self, ns: i64) {
        if self.sink.property::<i64>("ts-offset") != ns {
            self.sink.set_property("ts-offset", ns);
        }
    }

    fn set_muted(&self, muted: bool) {
        if self.sink.property::<bool>("mute") != muted {
            self.sink.set_property("mute", muted);
        }
    }

    /// Off the playing pipeline: the tee's pad unlinked when no buffer is on it, the branch stopped and removed.
    fn stop(self, p: &gst::Pipeline) {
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
        let _ = self.sink.set_state(gst::State::Null);
        let _ = self.queue.set_state(gst::State::Null);
        let _ = p.remove_many([&self.queue, &self.sink]);
        let _ = p.recalculate_latency();
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        PLAYING.lock().unwrap().retain(|s| s != &self.sink);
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
            pl.set_delay(ts_offset_ns(d_audio_ms, offset, lat).max(0));
            pl.set_muted(false);
        } else {
            pl.set_muted(true);
        }
        let r = |x: f64| (x * 10.0).round() / 10.0;
        // Its sink needs more than the group waits: it plays as soon as it can, late.
        let late = self.need.is_some_and(|n| n > d_audio_ms + offset.max(0.0));
        json!({"in_step": true, "playing": d_audio_ms > 0.0, "sink": pl.device, "offset_ms": offset,
               "latency_ms": r(lat), "sink_latency_ms": r(sink_ms), "need_ms": self.need,
               "delay_ms": r(d_audio_ms + offset), "late": late})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_delay_is_d_and_the_offset_less_what_the_pipeline_adds() {
        assert_eq!(ts_offset_ns(150.0, 0.0, 10.0), 140_000_000);
        assert_eq!(ts_offset_ns(150.0, -20.5, 10.0), 119_500_000);
        assert_eq!(ts_offset_ns(150.0, 12.0, 0.0), 162_000_000);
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
