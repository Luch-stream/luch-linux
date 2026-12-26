//! What a Miracast sink shows other than this screen (docs/miracast.md, "Photos, presentations and files"). Miracast
//! carries only a stream, so luchd makes the pictures itself and sends them in the session's MPEG-TS, as it does for
//! an AirPlay device without `/photo` (airplay/still.rs).
//!
//! Photos, an album and a presentation's pages go as stills (`stills`): each fitted into the mode the sink agreed on
//! with bars, encoded once as two IDRs (still.rs' `Coder`, in Constrained Baseline as the session is), then followed
//! by pictures that skip every macroblock (`still::Skips`, a few bytes each) at the mode's rate, so the sink gets a
//! picture every frame as from a capture and shows a turn as soon as it is decoded. The IDR goes again when the sink
//! asks for one (M13 `wfd_idr_request`, its PLAY after a PAUSE) and every `AGAIN`. A stream that skips cannot follow
//! (CABAC) has its IDR sent again every `AGAIN_ALONE` instead, with the PCR kept going between (`Sender::idle`).
//! Files and links are decoded here and encoded again (playback.rs).

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc};

use super::{send::Sender, serve, Opened};
use crate::airplay::still::{self, Coder, Load, Render, Skips, I420};
use crate::mirror::{Cmd, MediaSink};
use crate::tv;

/// Every how long a still's IDR goes again while skips follow it (a sink that lost a packet, or joined late).
pub const AGAIN: Duration = Duration::from_secs(3);
/// Every how long it goes again when nothing follows it.
pub const AGAIN_ALONE: Duration = Duration::from_secs(1);
/// How often the PCR goes out between IDRs that nothing follows.
const IDLE_EVERY: Duration = Duration::from_millis(25);
/// How long our end of the session may take (the TEARDOWN trigger, the sink's TEARDOWN, the link).
const END_WITHIN: Duration = Duration::from_secs(5);

/// What a session for photos, pages and files offers the sink: H.264 in Constrained Baseline (what the stills'
/// skipped pictures follow, and what every sink decodes), at most 1920x1080, chosen as for mirroring (60 frames
/// first: some sinks have nothing else).
pub fn ours() -> super::proto::Ours {
    super::proto::Ours {
        codecs: vec![super::proto::Codec::H264],
        max: (1920, 1080),
        fps: crate::mirror::FPS,
        baseline_only: true,
        above_level: None,
        sound: super::proto::SoundChoice::Auto,
    }
}

/// This computer's monotonic clock (µs): what every picture and sound fed into a session here is stamped with, the
/// clock GStreamer's system clock runs on too.
pub fn mono_us() -> u64 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid timespec to fill.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as u64 * 1_000_000 + t.tv_nsec as u64 / 1_000
}

/// A still made ready to send: its two IDRs, and how the pictures after them are made (None: none follow).
#[derive(Clone)]
pub struct Prepared {
    pub idrs: Arc<[Vec<u8>; 2]>,
    pub skips: Option<Skips>,
}

/// Two IDRs of one picture (`Coder::pictures_as`) made ready to be followed by skips, where they can be.
pub fn prepare(pics: [Vec<u8>; 2]) -> Prepared {
    match (still::skips(&pics[0]), still::skips(&pics[1])) {
        (Some((a, s)), Some((b, _))) => Prepared {
            idrs: Arc::new([a, b]),
            skips: Some(s),
        },
        _ => Prepared {
            idrs: Arc::new(pics),
            skips: None,
        },
    }
}

/// Encodes `img` for the session (Constrained Baseline) and makes it ready.
pub fn encode(coder: &Coder, img: &I420) -> Prepared {
    prepare(coder.pictures_or_pcm_as(img, true))
}

struct Shown {
    still: Option<Prepared>,
    /// One more each time `still` changes.
    gen: u64,
}

/// Sends the still shown now into a session's stream on a thread of its own, frame by frame, at the mode's rate.
pub struct Feeder {
    shown: Arc<Mutex<Shown>>,
    idr: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Feeder {
    pub fn start(sender: Arc<Sender>, fps: u32) -> Feeder {
        let shown = Arc::new(Mutex::new(Shown {
            still: None,
            gen: 0,
        }));
        let (idr, stop) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let thread = {
            let (shown, idr, stop) = (shown.clone(), idr.clone(), stop.clone());
            std::thread::Builder::new()
                .name("luchd-wfd-still".into())
                .spawn(move || feed(&sender, fps.max(1), &shown, &idr, &stop))
                .ok()
        };
        Feeder {
            shown,
            idr,
            stop,
            thread,
        }
    }

    /// Shows `p` from the next frame (`None`: nothing is sent; the stream waits).
    pub fn show(&self, p: Option<Prepared>) {
        let mut s = self.shown.lock().unwrap();
        s.still = p;
        s.gen += 1;
    }

    /// The sink asked for a keyframe: the IDR goes again at the next frame.
    pub fn keyframe(&self) {
        self.idr.store(true, Ordering::Relaxed);
    }
}

impl Drop for Feeder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn feed(sender: &Sender, fps: u32, shown: &Mutex<Shown>, idr: &AtomicBool, stop: &AtomicBool) {
    let frame = Duration::from_secs_f64(1.0 / fps as f64);
    let (mut gen, mut which, mut n) = (u64::MAX, 0usize, 0u32);
    let mut last_idr: Option<Instant> = None;
    let mut next = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let (still, g) = {
            let s = shown.lock().unwrap();
            (s.still.clone(), s.gen)
        };
        let pts = mono_us();
        let every = match still.as_ref().map(|p| p.skips.is_some()) {
            Some(true) => frame,
            _ => IDLE_EVERY,
        };
        if let Some(p) = still {
            let again = if p.skips.is_some() {
                AGAIN
            } else {
                AGAIN_ALONE
            };
            let due = g != gen
                || idr.swap(false, Ordering::Relaxed)
                || last_idr.is_none_or(|t| t.elapsed() >= again);
            if due {
                // Two IDRs in a row never share an idr_pic_id: the picture's two take turns.
                which = 1 - which;
                sender.video(&p.idrs[which], true, pts);
                (gen, n, last_idr) = (g, 0, Some(Instant::now()));
            } else if let Some(s) = &p.skips {
                n += 1;
                sender.video(&s.picture(n), false, pts);
            } else {
                sender.idle();
            }
        }
        next += every;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now;
        }
    }
}

/// What `stills` shows: `count` pictures read by `load` (photo n's bytes, or a page's), made pictures by `render`
/// and encoded by `coder`, from `index`; `blank`: a black picture is offered (a presentation's B key).
pub struct Pictures {
    pub count: usize,
    pub index: usize,
    pub load: Load,
    pub render: Render,
    pub coder: Coder,
    pub blank: bool,
}

/// Picture `n` fitted into `size` and encoded for the session.
async fn picture(p: &Pictures, n: usize, size: (u32, u32)) -> Result<Prepared, String> {
    let bytes = (p.load)(n).await?;
    let (render, coder) = (p.render.clone(), p.coder.clone());
    tokio::task::spawn_blocking(move || render(bytes, size).map(|img| encode(&coder, &img)))
        .await
        .map_err(|e| e.to_string())?
}

/// The session's RTSP side, run beside what feeds its stream: `serve` with its commands and events.
pub(crate) struct Rtsp {
    pub cmd: mpsc::Sender<Cmd>,
    pub events: broadcast::Receiver<Value>,
    pub done: tokio::task::JoinHandle<String>,
}

impl Rtsp {
    pub fn start(o: Opened) -> Rtsp {
        let (cmd, cmd_rx) = mpsc::channel(8);
        let (ev_tx, events) = broadcast::channel(64);
        let done = tokio::spawn(serve(o, cmd_rx, ev_tx));
        Rtsp { cmd, events, done }
    }

    /// Our end of the session: TEARDOWN, then the link; waits for it a little.
    pub async fn end(self) {
        let _ = self.cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
        let _ = tokio::time::timeout(END_WITHIN, self.done).await;
    }
}

/// How a session that the sink or the link ended is told: "receiver" for the sink's own end, else "gone".
pub(crate) fn ended_by(why: &str) -> &'static str {
    if super::ordinary_end(why) {
        "receiver"
    } else {
        "gone"
    }
}

/// Shows picture `p.index` of `p.count` on the sink of the session `o` (agreed on up to PLAY) as stills, and turns as
/// asked (`media_cmd` `photo_index`, `next`, `prev`, `blank`); until stopped here or on the TV. Returns once the first
/// picture is made, with the session and its states.
pub async fn stills(
    o: Opened,
    p: Pictures,
) -> Result<(tv::Session, mpsc::UnboundedReceiver<Value>), String> {
    let size = (o.neg.video.mode.width, o.neg.video.mode.height);
    let fps = o.neg.video.mode.fps;
    let name = o.name.clone();
    let sender = o.sender.clone();
    let rtsp = Rtsp::start(o);
    let count = p.count;
    let mut index = p.index.min(count.saturating_sub(1));
    let first = if count == 0 {
        Err("no photo".to_string())
    } else {
        let t = Instant::now();
        let r = picture(&p, index, size).await;
        eprintln!(
            "[luchd] miracast {name}: the first still made in {} ms",
            t.elapsed().as_millis()
        );
        r
    };
    let first = match first {
        Ok(f) => f,
        Err(e) => {
            rtsp.end().await;
            return Err(e);
        }
    };
    let feeder = Feeder::start(sender, fps);
    feeder.show(Some(first));
    let (s, mut ends, states) = tv::session();
    let mut blanked = false;
    let tell = move |t: &mut tv::Teller, index: usize, blanked: bool| {
        t.with("photos", json!(count));
        t.with("photo_index", json!(index));
        t.with("blank", if blanked { json!(true) } else { Value::Null });
        t.tell("playing", 0.0, None, 0.0);
    };
    ends.tell.asked();
    tell(&mut ends.tell, index, blanked);
    tokio::spawn(async move {
        let Rtsp {
            cmd,
            mut events,
            mut done,
        } = rtsp;
        let mut black: Option<Prepared> = None;
        let (reason, detail) = loop {
            tokio::select! {
                a = ends.asks.recv() => {
                    let Some((a, reply)) = a else {
                        break ("replaced", String::new());
                    };
                    match a {
                        tv::Ask::Stop | tv::Ask::Leave => {
                            let replaced = matches!(a, tv::Ask::Leave);
                            drop(feeder);
                            let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                            let _ = tokio::time::timeout(END_WITHIN, &mut done).await;
                            let _ = reply.send(Ok(json!({})));
                            ends.tell.stopped(if replaced { "replaced" } else { "sender" });
                            return;
                        }
                        tv::Ask::Cmd(c) => {
                            ends.tell.asked();
                            let t = Instant::now();
                            let to = match c["do"].as_str() {
                                Some("photo_index") => c["index"].as_u64().map(|n| Ok(n as usize)),
                                Some("next") => Some(Ok((index + 1).min(count - 1))),
                                Some("prev") => Some(Ok(index.saturating_sub(1))),
                                Some("state") => Some(Ok(index)),
                                Some("blank") if p.blank => Some(Err(c["on"].as_bool().unwrap_or(!blanked))),
                                Some("blank") => {
                                    let _ = reply.send(Err("this TV cannot black its screen from here".into()));
                                    continue;
                                }
                                _ => None,
                            };
                            let r = match to {
                                Some(Ok(n)) if n < count => {
                                    if n != index || blanked {
                                        match picture(&p, n, size).await {
                                            Ok(pic) => {
                                                (index, blanked) = (n, false);
                                                feeder.show(Some(pic));
                                                eprintln!("[luchd] miracast {name}: turned to {} in {} ms", n + 1,
                                                          t.elapsed().as_millis());
                                                Ok(json!({}))
                                            }
                                            Err(e) => Err(e),
                                        }
                                    } else {
                                        Ok(json!({}))
                                    }
                                }
                                Some(Ok(n)) => Err(format!("photo {n} of {count}: there is no such")),
                                Some(Err(on)) if on == blanked => Ok(json!({})),
                                Some(Err(true)) => {
                                    if black.is_none() {
                                        let coder = p.coder.clone();
                                        black = tokio::task::spawn_blocking(move || {
                                            encode(&coder, &I420::filled(size.0, size.1, (16, 128, 128)))
                                        })
                                        .await
                                        .ok();
                                    }
                                    feeder.show(black.clone());
                                    blanked = true;
                                    Ok(json!({}))
                                }
                                Some(Err(false)) => match picture(&p, index, size).await {
                                    Ok(pic) => {
                                        feeder.show(Some(pic));
                                        blanked = false;
                                        Ok(json!({}))
                                    }
                                    Err(e) => Err(e),
                                },
                                None => Err("a photo takes photo_index, next and prev".into()),
                            };
                            tell(&mut ends.tell, index, blanked);
                            let _ = reply.send(r);
                        }
                        tv::Ask::Volume(_) => {
                            let _ = reply.send(Err("a photo has no sound".into()));
                        }
                    }
                }
                e = events.recv() => match e {
                    Ok(v) if v["t"] == "keyframe" => feeder.keyframe(),
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => {
                        let why = (&mut done).await.unwrap_or_default();
                        break (ended_by(&why), why);
                    }
                },
                why = &mut done => {
                    let why = why.unwrap_or_default();
                    break (ended_by(&why), why);
                }
            }
        };
        drop(feeder);
        eprintln!("[luchd] miracast {name}: the stills ended ({reason}: {detail})");
        let detail = if reason == "gone" {
            detail
        } else {
            String::new()
        };
        ends.tell.stopped_because(reason, &detail);
    });
    Ok((s, states))
}
