//! AirPlay devices as speakers of an in-step group (PROTOCOL.md 4k, docs/airplay.md "In-step groups").
//!
//! A group plays each sound frame at `pts + D` on the pipeline's clock, every member at the same moment. An AirPlay
//! device plays each frame at the NTP time the syncs name, on our clock (`rtp::Clock`, the monotonic one): it is told
//! that moment. The sound comes off the group's tee (`in_step::TEE`) before the Opus encoder, by a branch of its own
//! (`audioconvert ! audioresample ! S16BE 44100/2 ! appsink`); each buffer's pts is turned into the moment it has on
//! the monotonic clock, from the pipeline's running time read at the same instant, and goes to every AirPlay member
//! with its delay: D plus the member's offset (`SetOffset`, kept per device as for a receiver). A change of either is
//! the session's clean jump (`FLUSH`, then a marked sync).
//!
//! The device needs D to be at least `NEED_MS`: its shortest realtime buffer (`latencyMin`, 11025 frames: 250 ms)
//! and a margin for the capture and Wi-Fi. It says so to the group's policy like a receiver's `need_ms`, so a group
//! with one rises to that.

use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};

use super::session::{Ask, Chunk, Session, Stats};
use crate::mirror::MemberId;

/// What D must at least be for an AirPlay device: `latencyMin` (250 ms) and 50 ms for the capture and Wi-Fi.
pub const NEED_MS: f64 = 300.0;

pub type AskTx = mpsc::Sender<(Ask, oneshot::Sender<Result<Value, String>>)>;

/// An AirPlay device whose session is open and running, waiting for a group's sound.
pub struct Speaker {
    pub who: MemberId,
    pcm: mpsc::Sender<Chunk>,
    /// Where its volume and its stop go.
    pub asks: AskTx,
    /// Its session's own numbers (`airplay` in the group's stats).
    pub stats: Stats,
    done: oneshot::Receiver<String>,
}

impl Speaker {
    /// Runs `session` for a group: it plays what the group's branch gives it, until stopped, the device ends it or
    /// goes, or the group ends (its sound stops: a `TEARDOWN` then too).
    pub fn start(who: MemberId, session: Session) -> Speaker {
        let (pcm, rx) = mpsc::channel(400);
        let (asks, arx) = mpsc::channel(8);
        let stats = Stats::default();
        let (done_tx, done) = oneshot::channel();
        let st = stats.clone();
        tokio::spawn(async move {
            let why = session.run(rx, arx, st).await;
            let _ = done_tx.send(why);
        });
        Speaker {
            who,
            pcm,
            asks,
            stats,
            done,
        }
    }
}

/// One member's share of the branch: its session's sound and the delay it plays at.
struct Feed {
    tx: mpsc::Sender<Chunk>,
    /// ns; `WAITING` until the group gave it one, and nothing goes to it before.
    delay: AtomicU64,
}

const WAITING: u64 = u64::MAX;

/// The moment the pipeline's running time is `pts`, on the monotonic clock: from the running time `now_rt` read at
/// `now`.
pub fn instant_of(pts: gst::ClockTime, now_rt: gst::ClockTime, now: Instant) -> Instant {
    if pts >= now_rt {
        now + Duration::from_nanos((pts - now_rt).nseconds())
    } else {
        let back = Duration::from_nanos((now_rt - pts).nseconds());
        now.checked_sub(back).unwrap_or(now)
    }
}

/// The branch off the group's tee that the AirPlay members' sound comes from: AirPlay's PCM, each buffer stamped with
/// the moment of its pts.
struct Branch {
    feeds: Arc<Mutex<Vec<Arc<Feed>>>>,
}

impl Branch {
    fn start(p: &gst::Pipeline) -> Result<Branch, String> {
        let tee = p
            .by_name(crate::in_step::TEE)
            .ok_or("no tee in the pipeline")?;
        let e = |e: gst::glib::BoolError| format!("the AirPlay branch: {e}");
        // Never in the way of the receivers' branch: it drops, it does not block.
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
        let resample = gst::ElementFactory::make("audioresample")
            .build()
            .map_err(e)?;
        let caps = gst::ElementFactory::make("capsfilter")
            .property(
                "caps",
                gst::Caps::builder("audio/x-raw")
                    .field("format", "S16BE")
                    .field("rate", super::rtp::RATE as i32)
                    .field("channels", 2i32)
                    .field("layout", "interleaved")
                    .build(),
            )
            .build()
            .map_err(e)?;
        let sink = gst_app::AppSink::builder()
            .sync(false)
            .max_buffers(400)
            .drop(true)
            .build();
        // Added to a playing pipeline: no preroll to wait for.
        sink.set_property("async", false);
        let feeds: Arc<Mutex<Vec<Arc<Feed>>>> = Arc::default();
        let f = feeds.clone();
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |s| {
                    let sample = s.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let feeds = f.lock().unwrap().clone();
                    if feeds.is_empty() {
                        return Ok(gst::FlowSuccess::Ok);
                    }
                    let buf = sample.buffer().ok_or(gst::FlowError::Error)?;
                    // The pts and the running time now, read together: the moment of the pts on the monotonic clock,
                    // the clock the devices follow.
                    let now = Instant::now();
                    let pts = buf.pts().unwrap_or(gst::ClockTime::ZERO);
                    let at = match s.current_running_time() {
                        Some(rt) => instant_of(pts, rt, now),
                        None => now,
                    };
                    let map = buf.map_readable().map_err(|_| gst::FlowError::Error)?;
                    for fd in feeds {
                        let d = fd.delay.load(Ordering::Relaxed);
                        if d == WAITING {
                            continue;
                        }
                        // A session that lags loses this chunk rather than hold the others back; the next one's time
                        // puts it right.
                        let _ = fd.tx.try_send(Chunk {
                            pcm: map.as_slice().to_vec(),
                            at,
                            delay: Some(Duration::from_nanos(d)),
                        });
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        let sink: gst::Element = sink.upcast();
        let all = [&queue, &convert, &resample, &caps, &sink];
        p.add_many(all).map_err(e)?;
        let undo = || {
            let _ = p.remove_many(all);
        };
        if gst::Element::link_many(all).is_err() {
            undo();
            return Err("the AirPlay branch does not link (audioconvert, audioresample?)".into());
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
        for el in all.iter().rev() {
            let _ = el.sync_state_with_parent();
        }
        Ok(Branch { feeds })
    }
}

struct Link {
    k: usize,
    id: String,
    feed: Arc<Feed>,
    asks: AskTx,
    stats: Stats,
}

/// A running group's AirPlay members, by their number in the group.
#[derive(Default)]
pub struct Speakers {
    branch: Option<Branch>,
    list: Vec<Link>,
}

impl Speakers {
    /// `sp` plays as member `k`: its sound from the branch (made off the tee for the first one), from the first D the
    /// group gives it on; its session's end comes to `events` as member `k`'s `_closed`.
    pub fn add(
        &mut self,
        p: &gst::Pipeline,
        k: usize,
        sp: Speaker,
        events: mpsc::Sender<(usize, Value)>,
    ) -> Result<(), String> {
        if self.branch.is_none() {
            self.branch = Some(Branch::start(p)?);
        }
        let feed = Arc::new(Feed {
            tx: sp.pcm,
            delay: AtomicU64::new(WAITING),
        });
        if let Some(b) = &self.branch {
            b.feeds.lock().unwrap().push(feed.clone());
        }
        let done = sp.done;
        tokio::spawn(async move {
            let why = done.await.unwrap_or_else(|_| "ended".into());
            let _ = events.send((k, json!({"t": "_closed", "why": why}))).await;
        });
        self.list.push(Link {
            k,
            id: sp.who.id,
            feed,
            asks: sp.asks,
            stats: sp.stats,
        });
        Ok(())
    }

    pub fn has(&self, k: usize) -> bool {
        self.list.iter().any(|l| l.k == k)
    }

    /// The members' numbers.
    pub fn members(&self) -> Vec<usize> {
        self.list.iter().map(|l| l.k).collect()
    }

    /// Member `k` plays at the group's D for the sound plus its offset, from the next chunk on; nothing before the
    /// group has a D.
    pub fn set_delay(&self, k: usize, d_audio_ms: f64, offset_ms: f64) {
        if d_audio_ms <= 0.0 {
            return;
        }
        let ns = ((d_audio_ms + offset_ms).max(0.0) * 1e6).round() as u64;
        if let Some(l) = self.list.iter().find(|l| l.k == k) {
            l.feed.delay.store(ns, Ordering::Relaxed);
        }
    }

    /// Member `k` leaves: no more sound to it, and its session ends (`TEARDOWN`).
    pub fn remove(&mut self, k: usize) {
        let Some(i) = self.list.iter().position(|l| l.k == k) else {
            return;
        };
        let l = self.list.remove(i);
        if let Some(b) = &self.branch {
            b.feeds.lock().unwrap().retain(|f| !Arc::ptr_eq(f, &l.feed));
        }
        let (tx, _) = oneshot::channel();
        let _ = l.asks.try_send((Ask::Stop, tx));
    }

    /// The group ends: every session ends with its `TEARDOWN` (2 s at most each, all at once).
    pub async fn stop_all(&mut self) {
        if let Some(b) = &self.branch {
            b.feeds.lock().unwrap().clear();
        }
        let stops = self.list.drain(..).map(|l| async move {
            let (tx, rx) = oneshot::channel();
            if l.asks.send((Ask::Stop, tx)).await.is_ok() {
                let _ = tokio::time::timeout(Duration::from_secs(3), rx).await;
            }
        });
        futures_util::future::join_all(stops).await;
    }

    /// Each AirPlay member's own numbers in its entry of the group's stats: `airplay` (the way, the delay it plays
    /// at, how early the newest packet went, flushes...).
    pub fn decorate(&self, group: &mut Value) {
        let Some(members) = group["members"].as_array_mut() else {
            return;
        };
        for m in members {
            if let Some(l) = self.list.iter().find(|l| m["id"] == l.id.as_str()) {
                m["airplay"] = l.stats.lock().unwrap()["airplay"].clone();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pts_is_a_moment_on_the_monotonic_clock() {
        let now = Instant::now();
        let ms = gst::ClockTime::from_mseconds;
        assert_eq!(
            instant_of(ms(1500), ms(1000), now),
            now + Duration::from_millis(500)
        );
        assert_eq!(
            instant_of(ms(800), ms(1000), now),
            now - Duration::from_millis(200)
        );
    }
}
