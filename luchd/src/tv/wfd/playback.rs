//! A video, a sound or a link on a Miracast sink (docs/miracast.md, "Photos, presentations and files"): the sink
//! takes only the session's stream, so the file is decoded here and encoded again into it, as the session agreed:
//! H.264 in Constrained Baseline at the sink's mode (fitted with bars, at its rate), and LPCM when it takes sound.
//!
//! GStreamer does it: `uridecodebin` (a file, or a link it can open: HTTP, HLS; fetched here with the page's headers),
//! then for the picture `videoconvert`, `videoflip` (upright by its tags), `videoscale` with bars, `videorate`, an
//! H.264 encoder (`vah264enc` on the GPU, else `x264enc`, else `openh264enc`; each tried once on a few frames), and
//! for the sound S16 at 48 kHz stereo; both into appsinks that keep the file's pace (`sync`), whose samples go into
//! the session's `Sender` the moment they come, as a capture's do. A file without a picture (a song) gets a black
//! still (feed.rs) under its sound. The sink's keyframe requests become the encoder's.
//!
//! Its controls are the other ways' (`media_cmd`): play, pause, toggle, seek, skip, state; its states are told as
//! `media_state` with the position every second. While paused the stream keeps its clock (PCR) going.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, OnceLock,
};
use std::time::Duration;

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc};

use super::feed::{self, Feeder, Rtsp};
use super::{send::Sender, Opened};
use crate::airplay::still::{Coder, I420};
use crate::mirror::{Cmd, MediaSink};
use crate::tv;

/// How long the file may take to open (a link fetched, its first pictures decoded).
const OPEN_WITHIN: Duration = Duration::from_secs(20);
/// How often the position is read and told.
const TELL_EVERY: Duration = Duration::from_millis(500);
/// A keyframe at least this often (s): a sink that lost a packet waits no longer.
const GOP_S: u32 = 2;

/// What to play.
#[derive(Clone, Debug, Default)]
pub struct Play {
    /// A local path, a `file://` URI or a link.
    pub item: String,
    pub title: String,
    /// Where to start (s).
    pub start: f64,
    pub paused: bool,
    /// A link's headers from its page (Referer, User-Agent, Cookie...).
    pub headers: Vec<(String, String)>,
    /// The encoder to use (a GStreamer element name); None: the best that works here (`encoder`).
    pub encoder: Option<String>,
}

/// The URI GStreamer opens for an item: a link as it is, a path as `file://`.
pub fn uri_of(item: &str) -> Result<String, String> {
    if item.contains("://") {
        return Ok(item.to_string());
    }
    let p = std::fs::canonicalize(item).map_err(|e| format!("{item}: {e}"))?;
    gst::init().map_err(|e| format!("GStreamer: {e}"))?;
    gst::glib::filename_to_uri(&p, None)
        .map(|u| u.to_string())
        .map_err(|e| e.to_string())
}

/// The bitrate (kbit/s) for a mode: what a sink's Wi-Fi Direct link takes with room to spare.
fn kbps_for(w: u32, h: u32) -> u32 {
    match w * h {
        p if p >= 1920 * 1080 => 10_000,
        p if p >= 1280 * 720 => 6_000,
        _ => 3_000,
    }
}

/// The GStreamer description of `enc` making Constrained Baseline at `kbps`, a keyframe every `gop` pictures, and
/// what follows it to the appsink: byte-stream access units with SPS and PPS before each keyframe.
fn encoder_desc(enc: &str, kbps: u32, gop: u32) -> Option<String> {
    let e = match enc {
        "vah264enc" => format!(
            "videoconvert ! vah264enc bitrate={kbps} key-int-max={gop} b-frames=0 rate-control=cbr \
             ! video/x-h264,profile=constrained-baseline"
        ),
        "x264enc" => format!(
            "x264enc tune=zerolatency speed-preset=veryfast bitrate={kbps} key-int-max={gop} bframes=0 \
             ! video/x-h264,profile=constrained-baseline"
        ),
        "openh264enc" => format!(
            "openh264enc bitrate={} gop-size={gop} rate-control=bitrate complexity=low",
            kbps * 1000
        ),
        _ => return None,
    };
    Some(format!(
        "{e} ! h264parse config-interval=-1 ! video/x-h264,stream-format=byte-stream,alignment=au"
    ))
}

/// Whether `enc` encodes here: a few small pictures through it, once per process.
fn encodes(enc: &str) -> bool {
    static SEEN: OnceLock<Mutex<std::collections::HashMap<String, bool>>> = OnceLock::new();
    let seen = SEEN.get_or_init(Default::default);
    if let Some(&ok) = seen.lock().unwrap().get(enc) {
        return ok;
    }
    let ok = (|| {
        gst::init().ok()?;
        for e in [enc, "h264parse", "videotestsrc"] {
            gst::ElementFactory::find(e)?;
        }
        let p = gst::parse::launch(&format!(
            "videotestsrc num-buffers=3 ! video/x-raw,format=I420,width=320,height=240,framerate=30/1 ! {} \
             ! fakesink",
            encoder_desc(enc, 1000, 30)?
        ))
        .ok()?;
        p.set_state(gst::State::Playing).ok()?;
        let m = p.bus()?.timed_pop_filtered(
            gst::ClockTime::from_seconds(5),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        );
        let _ = p.set_state(gst::State::Null);
        matches!(m.map(|m| m.type_()), Some(gst::MessageType::Eos)).then_some(())
    })()
    .is_some();
    eprintln!(
        "[luchd] miracast files: {enc} {}",
        if ok {
            "encodes"
        } else {
            "does not encode here"
        }
    );
    seen.lock().unwrap().insert(enc.to_string(), ok);
    ok
}

#[cfg(test)]
pub(crate) fn encodes_for_tests(enc: &str) -> bool {
    encodes(enc)
}

/// The encoder files are encoded with here: the GPU's, else x264, else openh264.
pub fn encoder() -> Option<&'static str> {
    ["vah264enc", "x264enc", "openh264enc"]
        .into_iter()
        .find(|e| encodes(e))
}

/// What the pipeline found and holds.
struct Built {
    pipeline: gst::Pipeline,
    /// The picture's appsink, once the file's picture is linked: keyframe requests go up from it.
    video: Arc<Mutex<Option<gst_app::AppSink>>>,
    /// Whether the file has a picture (known once its pads are all there).
    has_video: Arc<AtomicBool>,
}

fn build(
    uri: &str,
    headers: &[(String, String)],
    sender: Arc<Sender>,
    (w, h, fps): (u32, u32, u32),
    enc: &str,
) -> Result<Built, String> {
    gst::init().map_err(|e| format!("GStreamer: {e}"))?;
    for e in [
        "uridecodebin",
        "videoconvert",
        "videoflip",
        "videoscale",
        "videorate",
        "audioconvert",
        "audioresample",
        "appsink",
        "h264parse",
    ] {
        if gst::ElementFactory::find(e).is_none() {
            return Err(format!(
                "GStreamer's {e} is missing: install the GStreamer base, good and bad plugins to play files over \
                 Miracast"
            ));
        }
    }
    let pipeline = gst::Pipeline::new();
    let dec = gst::ElementFactory::make("uridecodebin")
        .property("uri", uri)
        .build()
        .map_err(|e| e.to_string())?;
    pipeline.add(&dec).map_err(|e| e.to_string())?;
    // A link's headers, for the HTTP source it opens.
    if !headers.is_empty() {
        let headers = headers.to_vec();
        dec.connect("source-setup", false, move |args| {
            let src = args[1].get::<gst::Element>().ok()?;
            if src.find_property("extra-headers").is_some() {
                let mut s = gst::Structure::new_empty("extra-headers");
                for (k, v) in &headers {
                    if k.eq_ignore_ascii_case("user-agent")
                        && src.find_property("user-agent").is_some()
                    {
                        src.set_property("user-agent", v);
                    } else {
                        s.set(k.as_str(), v);
                    }
                }
                src.set_property("extra-headers", s);
            }
            None
        });
    }
    let video = Arc::new(Mutex::new(None));
    let has_video = Arc::new(AtomicBool::new(false));
    let audio_linked = Arc::new(AtomicBool::new(false));
    let gop = fps * GOP_S;
    let vdesc = format!(
        "queue max-size-buffers=0 max-size-bytes=0 max-size-time=2000000000 ! videoconvert ! videoflip method=automatic \
         ! videoscale add-borders=true ! videorate \
         ! video/x-raw,format=I420,width={w},height={h},pixel-aspect-ratio=1/1,framerate={fps}/1 \
         ! {} ! appsink name=v sync=true max-buffers=8",
        encoder_desc(enc, kbps_for(w, h), gop).ok_or("no such encoder")?
    );
    let adesc = "queue max-size-buffers=0 max-size-bytes=0 max-size-time=2000000000 ! audioconvert ! audioresample \
                 ! audio/x-raw,format=S16LE,rate=48000,channels=2,layout=interleaved \
                 ! appsink name=a sync=true max-buffers=32";
    let weak = pipeline.downgrade();
    {
        let (video, has_video) = (video.clone(), has_video.clone());
        dec.connect_pad_added(move |_, pad| {
            let Some(pipeline) = weak.upgrade() else {
                return;
            };
            let caps = pad.current_caps().unwrap_or_else(|| pad.query_caps(None));
            let Some(kind) = caps.structure(0).map(|s| s.name().to_string()) else {
                return;
            };
            let is_video = kind.starts_with("video/");
            let is_audio = kind.starts_with("audio/");
            let first = |flag: &AtomicBool| !flag.swap(true, Ordering::SeqCst);
            if !(is_video && first(&has_video) || is_audio && first(&audio_linked)) {
                // Subtitles, a second sound track: taken at their pace and dropped, never waited for.
                if let Ok(f) = gst::ElementFactory::make("fakesink")
                    .property("sync", true)
                    .property("async", false)
                    .build()
                {
                    if pipeline.add(&f).is_ok() {
                        let _ = f.sync_state_with_parent();
                        if let Some(to) = f.static_pad("sink") {
                            let _ = pad.link(&to);
                        }
                    }
                }
                return;
            }
            let desc = if is_video { vdesc.as_str() } else { adesc };
            let bin = match gst::parse::bin_from_description(desc, true) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("[luchd] miracast files: {e}");
                    return;
                }
            };
            let sink = bin
                .by_name(if is_video { "v" } else { "a" })
                .and_then(|e| e.downcast::<gst_app::AppSink>().ok());
            let Some(sink) = sink else { return };
            let sender = sender.clone();
            if is_video {
                sink.set_callbacks(
                    gst_app::AppSinkCallbacks::builder()
                        .new_sample(move |s| {
                            let sample = s.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                            let buf = sample.buffer().ok_or(gst::FlowError::Error)?;
                            let key = !buf.flags().contains(gst::BufferFlags::DELTA_UNIT);
                            let map = buf.map_readable().map_err(|_| gst::FlowError::Error)?;
                            // The appsink keeps the file's pace: a picture comes at its moment, stamped with it.
                            sender.video(&map, key, feed::mono_us());
                            Ok(gst::FlowSuccess::Ok)
                        })
                        .build(),
                );
                *video.lock().unwrap() = Some(sink);
            } else {
                sink.set_callbacks(
                    gst_app::AppSinkCallbacks::builder()
                        .new_sample(move |s| {
                            let sample = s.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                            let buf = sample.buffer().ok_or(gst::FlowError::Error)?;
                            let map = buf.map_readable().map_err(|_| gst::FlowError::Error)?;
                            sender.audio(&map, feed::mono_us());
                            Ok(gst::FlowSuccess::Ok)
                        })
                        .build(),
                );
            }
            if pipeline.add(&bin).is_err() {
                return;
            }
            let _ = bin.sync_state_with_parent();
            if let Some(to) = bin.static_pad("sink") {
                if let Err(e) = pad.link(&to) {
                    eprintln!("[luchd] miracast files: {kind}: {e:?}");
                }
            }
        });
    }
    Ok(Built {
        pipeline,
        video,
        has_video,
    })
}

/// The pipeline set to NULL when dropped.
struct Down(gst::Pipeline);

impl Drop for Down {
    fn drop(&mut self) {
        let _ = self.0.set_state(gst::State::Null);
    }
}

/// Where the file is (s): the picture's appsink's position, else the pipeline's (a song). None while a seek settles.
fn position(b: &Built) -> Option<f64> {
    let v = b.video.lock().unwrap().clone();
    match v {
        Some(v) => v.query_position::<gst::ClockTime>(),
        None => b.pipeline.query_position::<gst::ClockTime>(),
    }
    .map(|c| c.seconds_f64())
}

/// Waits (blocking) for the pipeline to reach PAUSED, or its error.
fn prerolled(p: &gst::Pipeline) -> Result<(), String> {
    let bus = p.bus().ok_or("no bus")?;
    let m = bus.timed_pop_filtered(
        gst::ClockTime::from_mseconds(OPEN_WITHIN.as_millis() as u64),
        &[gst::MessageType::AsyncDone, gst::MessageType::Error],
    );
    match m.as_ref().map(|m| m.view()) {
        Some(gst::MessageView::AsyncDone(_)) => Ok(()),
        Some(gst::MessageView::Error(e)) => Err(words(e)),
        _ => Err("the file did not open in time".into()),
    }
}

/// A GStreamer error in words: its message, and what it says beyond it.
fn words(e: &gst::message::Error) -> String {
    let m = e.error().to_string();
    match e.debug() {
        Some(d) if !d.is_empty() => format!("{m} ({})", d.lines().last().unwrap_or("")),
        _ => m,
    }
}

/// Plays `p` on the sink of the session `o` (agreed on up to PLAY) as a stream made here; until it ends, is stopped
/// here or on the TV. Returns once the file is open and its first picture is on its way, with the session and its
/// states.
pub async fn play(
    o: Opened,
    p: Play,
) -> Result<(tv::Session, mpsc::UnboundedReceiver<Value>), String> {
    let mode = o.neg.video.mode;
    let (w, h, fps) = (mode.width, mode.height, mode.fps);
    let name = o.name.clone();
    let sender = o.sender.clone();
    let rtsp = Rtsp::start(o);
    let opened = async {
        let uri = uri_of(&p.item)?;
        let enc = match &p.encoder {
            Some(e) => e.clone(),
            None => tokio::task::spawn_blocking(encoder)
                .await
                .map_err(|e| e.to_string())?
                .ok_or("this computer has no H.264 encoder GStreamer opens (vah264enc, x264enc, openh264enc)")?
                .to_string(),
        };
        let (sender, headers) = (sender.clone(), p.headers.clone());
        let (start, paused) = (p.start, p.paused);
        tokio::task::spawn_blocking(move || -> Result<Built, String> {
            let b = build(&uri, &headers, sender, (w, h, fps), &enc)?;
            b.pipeline
                .set_state(gst::State::Paused)
                .map_err(|_| "the file could not be opened".to_string())
                .and_then(|_| prerolled(&b.pipeline))
                .inspect_err(|_| {
                    let _ = b.pipeline.set_state(gst::State::Null);
                })?;
            if start > 0.0 {
                let _ = b.pipeline.seek_simple(
                    gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT,
                    gst::ClockTime::from_seconds_f64(start),
                );
                let _ = prerolled(&b.pipeline);
            }
            if !paused {
                let _ = b.pipeline.set_state(gst::State::Playing);
            }
            Ok(b)
        })
        .await
        .map_err(|e| e.to_string())?
    };
    let built = match opened.await {
        Ok(b) => b,
        Err(e) => {
            rtsp.end().await;
            return Err(e);
        }
    };
    // A song: a black picture under its sound, so the sink has a stream to show.
    let still = if built.has_video.load(Ordering::SeqCst) {
        None
    } else {
        let coder = tokio::task::spawn_blocking(Coder::best).await.ok();
        let black = coder.map(|c| feed::encode(&c, &I420::filled(w, h, (16, 128, 128))));
        let f = Feeder::start(sender.clone(), fps);
        f.show(black);
        Some(f)
    };
    eprintln!(
        "[luchd] miracast {name}: playing {} as a stream made here ({w}x{h}, {})",
        if still.is_some() {
            "a sound"
        } else {
            "a video"
        },
        if p.paused { "paused" } else { "playing" }
    );
    let (s, mut ends, states) = tv::session();
    ends.tell.asked();
    let mut paused = p.paused;
    // Where it is: the picture's (or the sound's) position; the last one known while a seek settles.
    let mut last_pos = 0.0;
    let mut tell = move |t: &mut tv::Teller, b: &Built, paused: bool| {
        if let Some(p) = position(b) {
            last_pos = p;
        }
        let dur = b
            .pipeline
            .query_duration::<gst::ClockTime>()
            .map(|c| c.seconds_f64());
        t.tell(
            if paused { "paused" } else { "playing" },
            last_pos,
            dur,
            1.0,
        );
    };
    if !p.title.is_empty() {
        ends.tell.with("title", json!(p.title));
    }
    tell(&mut ends.tell, &built, paused);
    tokio::spawn(async move {
        let Rtsp {
            cmd,
            mut events,
            mut done,
        } = rtsp;
        let pl = built.pipeline.clone();
        // However the task ends (dropped too), the pipeline is taken down.
        let _down = Down(pl.clone());
        let mut bus = pl.bus().map(|b| b.stream());
        let mut tick = tokio::time::interval(TELL_EVERY);
        let mut idle = tokio::time::interval(Duration::from_millis(25));
        let end = |pl: &gst::Pipeline| {
            let _ = pl.set_state(gst::State::Null);
        };
        let (reason, detail) = loop {
            tokio::select! {
                a = ends.asks.recv() => {
                    let Some((a, reply)) = a else { break ("replaced", String::new()) };
                    match a {
                        tv::Ask::Stop | tv::Ask::Leave => {
                            let replaced = matches!(a, tv::Ask::Leave);
                            end(&pl);
                            drop(still);
                            let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                            let _ = tokio::time::timeout(Duration::from_secs(5), &mut done).await;
                            let _ = reply.send(Ok(json!({})));
                            ends.tell.stopped(if replaced { "replaced" } else { "sender" });
                            return;
                        }
                        tv::Ask::Cmd(c) => {
                            ends.tell.asked();
                            let pos = || position(&built).unwrap_or(0.0);
                            let seek = |to: f64| {
                                let to = match pl.query_duration::<gst::ClockTime>() {
                                    Some(d) => to.clamp(0.0, (d.seconds_f64() - 1.0).max(0.0)),
                                    None => to.max(0.0),
                                };
                                pl.seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT,
                                               gst::ClockTime::from_seconds_f64(to))
                                    .map(|_| json!({}))
                                    .map_err(|_| "this one cannot be sought".to_string())
                            };
                            let r = match c["do"].as_str().unwrap_or("") {
                                "play" => { paused = false; Ok(()) }
                                "pause" => { paused = true; Ok(()) }
                                "toggle" => { paused = !paused; Ok(()) }
                                "seek" => match c["pos"].as_f64() {
                                    Some(to) => seek(to).map(|_| ()),
                                    None => Err("seek needs pos".to_string()),
                                },
                                "skip" => match c["by"].as_f64() {
                                    Some(by) => seek(pos() + by).map(|_| ()),
                                    None => Err("skip needs by".to_string()),
                                },
                                "rate" if c["rate"].as_f64() == Some(1.0) => Ok(()),
                                "rate" => Err("over Miracast this plays at one speed".to_string()),
                                "sub" | "audio" => Err("over Miracast the file's first sound track plays, without subtitles".to_string()),
                                "state" => Ok(()),
                                d => Err(format!("unknown media command {d}")),
                            };
                            if matches!(c["do"].as_str(), Some("play" | "pause" | "toggle")) {
                                let _ = pl.set_state(if paused { gst::State::Paused } else { gst::State::Playing });
                            }
                            tell(&mut ends.tell, &built, paused);
                            let _ = reply.send(r.map(|_| json!({})));
                        }
                        tv::Ask::Volume(_) => {
                            let _ = reply.send(Err("over Miracast the TV keeps its volume to itself".into()));
                        }
                    }
                }
                m = async { match bus.as_mut() { Some(b) => futures_util::StreamExt::next(b).await, None => std::future::pending().await } } => {
                    match m.as_ref().map(|m| m.view()) {
                        Some(gst::MessageView::Eos(_)) => break ("ended", String::new()),
                        Some(gst::MessageView::Error(e)) => {
                            let w = words(e);
                            ends.tell.error(&w);
                            break ("error", w);
                        }
                        Some(_) => {}
                        None => bus = None,
                    }
                }
                e = events.recv() => match e {
                    Ok(v) if v["t"] == "keyframe" => {
                        if let Some(v) = built.video.lock().unwrap().as_ref() {
                            v.send_event(gstreamer_video::UpstreamForceKeyUnitEvent::builder().all_headers(true).build());
                        }
                        if let Some(f) = &still {
                            f.keyframe();
                        }
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => {
                        let why = (&mut done).await.unwrap_or_default();
                        break (feed::ended_by(&why), why);
                    }
                },
                why = &mut done => {
                    let why = why.unwrap_or_default();
                    break (feed::ended_by(&why), why);
                }
                _ = tick.tick() => tell(&mut ends.tell, &built, paused),
                // Paused: no pictures, the clock kept for the sink.
                _ = idle.tick(), if paused && still.is_none() => sender.idle(),
            }
        };
        end(&pl);
        drop(still);
        // Played out or failed: our end of the session.
        if matches!(reason, "ended" | "error") {
            let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
            let _ = tokio::time::timeout(Duration::from_secs(5), &mut done).await;
        }
        eprintln!("[luchd] miracast {name}: the file's stream ended ({reason}: {detail})");
        let detail = if matches!(reason, "gone" | "error") {
            detail
        } else {
            String::new()
        };
        ends.tell.stopped_because(reason, &detail);
    });
    Ok((s, states))
}
