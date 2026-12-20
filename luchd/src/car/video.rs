//! The picture for the car: Luch's own car screen (the dashboard) or this computer's screen, as H.264 constrained
//! baseline, the one codec every head unit decodes.
//!
//! Two pipelines. The first makes raw pictures (the dashboard, or the portal's PipeWire stream fitted into the car's
//! visible area) into an appsink that keeps only the newest. The second encodes: a picture goes into it only while
//! the car has credit for one (car/stream.rs), so no picture is ever made that would have to be dropped, and a dropped
//! picture never breaks the chain of references. Without a new picture the last one goes again once a second, as
//! head units expect. The parameter sets go out as codec configuration, the pictures without them.

use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use linauto_ipc::{ToCompositor, ToSession};
use tokio::sync::mpsc;

/// What the raw pipeline shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Dashboard,
    /// The portal's stream: its remote's fd and node.
    Screen {
        fd: i32,
        node: u32,
    },
}

/// The words on the dashboard, changed while it runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Board {
    pub status: String,
    pub hint: String,
    pub playing: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    pub margin_w: u32,
    pub margin_h: u32,
    pub fps: u32,
}

impl Mode {
    pub fn visible(&self) -> (u32, u32) {
        (
            self.width.saturating_sub(self.margin_w).max(2) & !1,
            self.height.saturating_sub(self.margin_h).max(2) & !1,
        )
    }
}

/// The encoders tried, in order: the GPU's, then the CPU's.
const ENCODERS: &[(&str, &str)] = &[
    (
        "vah264lpenc",
        "vah264lpenc b-frames=0 key-int-max={gop} rate-control=cbr bitrate={kbps} target-usage=7",
    ),
    (
        "vah264enc",
        "vah264enc b-frames=0 key-int-max={gop} rate-control=cbr bitrate={kbps} target-usage=7",
    ),
    (
        "x264enc",
        "x264enc tune=zerolatency speed-preset=ultrafast bframes=0 key-int-max={gop} bitrate={kbps} \
         byte-stream=true aud=false",
    ),
    (
        "openh264enc",
        "openh264enc complexity=low gop-size={gop} bitrate={bps} rate-control=bitrate",
    ),
];

/// The parser every encoder's pictures go through (encode_pipeline): gst-plugins-bad's. Without it no encoder is of use.
const PARSER: &str = "h264parse";

/// The first encoder there is, its pipeline text for `mode`; `skip`: names that failed before. None without PARSER:
/// x264enc (gst-plugins-ugly) without gst-plugins-bad was taken as there, and failed at every start.
pub fn encoder(mode: &Mode, skip: &[String]) -> Option<(String, String)> {
    gst::ElementFactory::find(PARSER)?;
    let kbps = bitrate_kbps(mode);
    ENCODERS
        .iter()
        .filter(|(name, _)| !skip.iter().any(|s| s == name))
        .find(|(name, _)| gst::ElementFactory::find(name).is_some())
        .map(|(name, text)| {
            (
                name.to_string(),
                text.replace("{gop}", &(mode.fps.max(1) * 2).to_string())
                    .replace("{kbps}", &kbps.to_string())
                    .replace("{bps}", &(kbps * 1000).to_string()),
            )
        })
}

/// About 0.1 bit a pixel at its rate: 720p30 gets ~2.8 Mbit/s, within what a car's Wi-Fi or USB carries easily.
pub fn bitrate_kbps(mode: &Mode) -> u32 {
    let px = mode.width as u64 * mode.height as u64 * mode.fps.max(1) as u64;
    ((px / 10_000) as u32).clamp(1000, 8000)
}

/// The raw pipeline's text.
pub fn raw_pipeline(source: &Source, mode: &Mode, logo: Option<&str>) -> String {
    let (vw, vh) = mode.visible();
    let (pad_l, pad_t) = (mode.margin_w / 2, mode.margin_h / 2);
    let (pad_r, pad_b) = (mode.margin_w - pad_l, mode.margin_h - pad_t);
    let fps = mode.fps.max(1);
    // The visible area padded to the whole picture: the car crops the margins.
    let pad = format!(
        "videobox left=-{pad_l} right=-{pad_r} top=-{pad_t} bottom=-{pad_b} fill=black ! \
         video/x-raw,width={w},height={h}",
        w = mode.width,
        h = mode.height
    );
    let tail = "videoconvert ! video/x-raw,format=I420 ! appsink name=raw max-buffers=1 drop=true sync=false async=false emit-signals=false";
    match source {
        Source::Dashboard => {
            let big = (vh / 9).max(16);
            let mid = (vh / 22).max(10);
            let small = (vh / 30).max(8);
            let logo = match logo {
                Some(path) if gst::ElementFactory::find("gdkpixbufoverlay").is_some() => format!(
                    "gdkpixbufoverlay location=\"{path}\" offset-x={x} offset-y={y} overlay-width={s} overlay-height={s} ! ",
                    x = vh / 14,
                    y = vh / 14,
                    s = vh / 6
                ),
                _ => String::new(),
            };
            let text = gst::ElementFactory::find("textoverlay").is_some();
            let words = if text {
                format!(
                    "textoverlay name=title text=\"{title}\" font-desc=\"Sans Bold {t}px\" halignment=left valignment=top \
                     xpad={tx} ypad={ty} color=0xffffb547 shaded-background=false draw-shadow=false ! \
                     clockoverlay time-format=\"%H:%M\" font-desc=\"Sans Bold {big}px\" halignment=center \
                     valignment=center color=0xffeceef5 draw-shadow=false shaded-background=false ! \
                     textoverlay name=status text=\" \" font-desc=\"Sans {mid}px\" halignment=center valignment=center \
                     deltay={sy} color=0xff9ba3b8 draw-shadow=false ! \
                     textoverlay name=playing text=\" \" font-desc=\"Sans {small}px\" halignment=center \
                     valignment=center deltay={py} color=0xff9ba3b8 draw-shadow=false ! \
                     textoverlay name=hint text=\" \" font-desc=\"Sans Bold {mid}px\" halignment=center \
                     valignment=bottom ypad={hy} color=0xffffb547 draw-shadow=false ! ",
                    title = super::words::title(),
                    t = mid * 3 / 2,
                    tx = vh / 14 + vh / 6 + vh / 30,
                    ty = vh / 14 + vh / 12 - mid,
                    sy = big,
                    py = big + mid * 2,
                    hy = vh / 12
                )
            } else {
                String::new()
            };
            format!(
                "videotestsrc is-live=true pattern=solid-color foreground-color=0xff12151f ! \
                 video/x-raw,format=BGRA,width={vw},height={vh},framerate={fps}/1 ! {logo}videoconvert ! {words}{pad} ! {tail}"
            )
        }
        Source::Screen { fd, node } => format!(
            "pipewiresrc fd={fd} path={node} do-timestamp=true keepalive-time=1000 always-copy=false ! \
             videoconvert ! videoscale add-borders=true ! \
             video/x-raw,width={vw},height={vh},pixel-aspect-ratio=1/1 ! videorate drop-only=true max-rate={fps} ! \
             {pad} ! {tail}"
        ),
    }
}

pub fn encode_pipeline(mode: &Mode, enc: &str) -> String {
    format!(
        "appsrc name=src is-live=true format=time do-timestamp=false \
         caps=video/x-raw,format=I420,width={w},height={h},framerate={fps}/1 ! \
         videoconvert ! {enc} ! {PARSER} config-interval=-1 ! \
         video/x-h264,stream-format=byte-stream,alignment=au,profile=constrained-baseline ! \
         appsink name=out sync=false async=false emit-signals=false",
        w = mode.width,
        h = mode.height,
        fps = mode.fps.max(1)
    )
}

/// The NAL units of an Annex B access unit: (type, the unit with its start code).
pub fn nal_units(data: &[u8]) -> Vec<(u8, &[u8])> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let begin = if i > 0 && data[i - 1] == 0 { i - 1 } else { i };
            starts.push((begin, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (k, &(begin, body)) in starts.iter().enumerate() {
        let end = starts.get(k + 1).map(|s| s.0).unwrap_or(data.len());
        if body < end {
            out.push((data[body] & 0x1f, &data[begin..end]));
        }
    }
    out
}

/// An access unit split into its parameter sets (SPS, PPS) and the rest; whether it holds an IDR picture.
pub fn split_au(data: &[u8]) -> (Vec<u8>, Vec<u8>, bool) {
    let mut config = Vec::new();
    let mut picture = Vec::new();
    let mut idr = false;
    for (t, unit) in nal_units(data) {
        match t {
            7 | 8 => config.extend_from_slice(unit),
            // Access unit delimiters and SEI carry nothing a head unit needs.
            9 | 6 => {}
            5 => {
                idr = true;
                picture.extend_from_slice(unit);
            }
            _ => picture.extend_from_slice(unit),
        }
    }
    (config, picture, idr)
}

/// A running source: commands in, encoded units out.
pub struct VideoSource {
    cmd: std_mpsc::Sender<Cmd>,
    pub output: mpsc::UnboundedReceiver<ToSession>,
    pub encoder: String,
    thread: Option<std::thread::JoinHandle<()>>,
}

enum Cmd {
    Session(ToCompositor),
    Board(Board),
    Quit,
}

impl VideoSource {
    pub fn send(&self, m: ToCompositor) {
        let _ = self.cmd.send(Cmd::Session(m));
    }

    pub fn board(&self, b: Board) {
        let _ = self.cmd.send(Cmd::Board(b));
    }
}

impl Drop for VideoSource {
    fn drop(&mut self) {
        let _ = self.cmd.send(Cmd::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn launch(text: &str) -> Result<gst::Pipeline, String> {
    gst::parse::launch(text)
        .map_err(|e| format!("{e}"))?
        .downcast::<gst::Pipeline>()
        .map_err(|_| "not a pipeline".to_string())
}

/// One picture of this size through the encoder to the end: an encoder that is there but cannot take the size or
/// this GPU (VA-API's low-power one on many) fails here, at the formats' agreement, not once the car waits.
fn probe(mode: &Mode, enc: &str) -> Result<(), String> {
    let p = launch(&format!(
        "videotestsrc num-buffers=2 pattern=black ! video/x-raw,format=I420,width={w},height={h},framerate={fps}/1 ! \
         videoconvert ! {enc} ! {PARSER} ! fakesink",
        w = mode.width,
        h = mode.height,
        fps = mode.fps.max(1)
    ))?;
    p.set_state(gst::State::Playing)
        .map_err(|_| "the encoder did not start".to_string())?;
    let bus = p.bus().ok_or("no bus")?;
    let r = match bus.timed_pop_filtered(
        gst::ClockTime::from_seconds(5),
        &[gst::MessageType::Eos, gst::MessageType::Error],
    ) {
        Some(m) => match m.view() {
            gst::MessageView::Eos(_) => Ok(()),
            gst::MessageView::Error(e) => Err(format!("the encoder failed: {}", e.error())),
            _ => Ok(()),
        },
        None => Err("the encoder gave nothing in 5 s".into()),
    };
    let _ = p.set_state(gst::State::Null);
    r
}

fn play(p: &gst::Pipeline, what: &str) -> Result<(), String> {
    p.set_state(gst::State::Playing)
        .map_err(|_| format!("the {what} pipeline did not start"))?;
    let (r, _, _) = p.state(gst::ClockTime::from_seconds(5));
    r.map(|_| ()).map_err(|_| {
        let bus = p.bus();
        let why = bus
            .and_then(|b| b.pop_filtered(&[gst::MessageType::Error]))
            .and_then(|m| match m.view() {
                gst::MessageView::Error(e) => Some(e.error().to_string()),
                _ => None,
            })
            .unwrap_or_else(|| "it stopped".into());
        format!("the {what} pipeline did not start: {why}")
    })
}

/// The logo next to the word on the dashboard, written once where GStreamer can read it.
fn logo_file() -> Option<String> {
    static LOGO: &[u8] = include_bytes!("../../../assets/luch.png");
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from)?;
    let path = dir.join("luch-car-logo.png");
    if std::fs::metadata(&path).map(|m| m.len() as usize).ok() != Some(LOGO.len()) {
        std::fs::write(&path, LOGO).ok()?;
    }
    path.to_str().map(str::to_string)
}

/// Starts a source for `mode`. Fails when no encoder starts: each one there is tried.
pub fn start(
    source: Source,
    mode: Mode,
    board: Board,
    note: Arc<dyn Fn(String) + Send + Sync>,
) -> Result<VideoSource, String> {
    let _ = gst::init();
    let logo = matches!(source, Source::Dashboard)
        .then(logo_file)
        .flatten();
    let raw = launch(&raw_pipeline(&source, &mode, logo.as_deref()))?;
    let mut tried = Vec::new();
    let (enc, name) = loop {
        let Some((name, text)) = encoder(&mode, &tried) else {
            if gst::ElementFactory::find(PARSER).is_none() {
                return Err(format!(
                    "no {PARSER} here: install gstreamer's plugins-bad (its video parsers)"
                ));
            }
            return Err(format!(
                "no H.264 encoder starts here (tried {}): install gstreamer's x264 or openh264 plugin",
                if tried.is_empty() { "none".into() } else { tried.join(", ") }
            ));
        };
        let probed = std::time::Instant::now();
        let ready = probe(&mode, &text).and_then(|_| {
            launch(&encode_pipeline(&mode, &text)).and_then(|p| play(&p, "encoder").map(|_| p))
        });
        note(format!(
            "video: {name} checked in {} ms",
            probed.elapsed().as_millis()
        ));
        match ready {
            Ok(p) => break (p, name),
            Err(why) => {
                note(format!("video: {name}: {why}"));
                tried.push(name);
            }
        }
    };
    play(&raw, "picture")?;
    note(format!(
        "video: {} {}x{} (visible {}x{}) at {} fps, {name}, {} kbit/s",
        match source {
            Source::Dashboard => "Luch's car screen",
            Source::Screen { .. } => "this computer's screen",
        },
        mode.width,
        mode.height,
        mode.visible().0,
        mode.visible().1,
        mode.fps,
        bitrate_kbps(&mode)
    ));
    let (cmd_tx, cmd_rx) = std_mpsc::channel();
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    let thread = std::thread::Builder::new()
        .name("luchd-car-video".into())
        .spawn(move || run(raw, enc, mode, board, cmd_rx, out_tx))
        .map_err(|e| e.to_string())?;
    Ok(VideoSource {
        cmd: cmd_tx,
        output: out_rx,
        encoder: name,
        thread: Some(thread),
    })
}

fn set_board(raw: &gst::Pipeline, b: &Board) {
    for (name, text) in [
        ("status", &b.status),
        ("hint", &b.hint),
        ("playing", &b.playing),
    ] {
        if let Some(e) = raw.by_name(name) {
            // An empty text keeps the last one in some versions: a space clears it.
            e.set_property("text", if text.is_empty() { " " } else { text.as_str() });
        }
    }
}

fn run(
    raw: gst::Pipeline,
    enc: gst::Pipeline,
    mode: Mode,
    board: Board,
    cmd: std_mpsc::Receiver<Cmd>,
    out: mpsc::UnboundedSender<ToSession>,
) {
    let sink = raw
        .by_name("raw")
        .and_then(|e| e.downcast::<gst_app::AppSink>().ok());
    let src = enc
        .by_name("src")
        .and_then(|e| e.downcast::<gst_app::AppSrc>().ok());
    let encoded = enc
        .by_name("out")
        .and_then(|e| e.downcast::<gst_app::AppSink>().ok());
    let (Some(sink), Some(src), Some(encoded)) = (sink, src, encoded) else {
        return;
    };
    set_board(&raw, &board);
    let frame = Duration::from_secs(1) / mode.fps.max(1);
    let mut credit: u32 = 0;
    let mut producing = false;
    let mut key = true;
    let mut last: Option<gst::Buffer> = None;
    let mut last_push = Instant::now();
    let mut pushed: u64 = 0;
    let started = Instant::now();
    let mut config: Option<Vec<u8>> = None;
    let pending = Arc::new(Mutex::new(0u32));
    'outer: loop {
        loop {
            match cmd.try_recv() {
                Ok(Cmd::Session(m)) => match m {
                    ToCompositor::Start => producing = true,
                    ToCompositor::Stop | ToCompositor::Release => producing = false,
                    ToCompositor::Credit(n) => credit = credit.saturating_add(n),
                    ToCompositor::SetCredit(n) => credit = n,
                    ToCompositor::Keyframe => key = true,
                    _ => {}
                },
                Ok(Cmd::Board(b)) => set_board(&raw, &b),
                Ok(Cmd::Quit) | Err(std_mpsc::TryRecvError::Disconnected) => break 'outer,
                Err(std_mpsc::TryRecvError::Empty) => break,
            }
        }
        // What the encoder made: the parameter sets apart, then the picture.
        while let Some(s) = encoded.try_pull_sample(gst::ClockTime::ZERO) {
            let Some(b) = s.buffer() else { continue };
            let Ok(map) = b.map_readable() else { continue };
            let (cfg, picture, idr) = split_au(map.as_slice());
            if !cfg.is_empty() && config.as_deref() != Some(cfg.as_slice()) {
                config = Some(cfg.clone());
                let _ = out.send(ToSession::CodecConfig(cfg));
            }
            if picture.is_empty() {
                continue;
            }
            let ts = b.pts().map(|t| t.useconds()).unwrap_or(0);
            if out
                .send(ToSession::Picture {
                    timestamp_us: ts,
                    keyframe: idr,
                    data: picture,
                })
                .is_err()
            {
                break 'outer;
            }
            let mut p = pending.lock().unwrap();
            *p = p.saturating_sub(1);
        }
        if !(producing && credit > 0) {
            // Pictures are kept fresh meanwhile, so the first one after the credit is current.
            if let Some(s) = sink.try_pull_sample(gst::ClockTime::from_mseconds(20)) {
                last = s.buffer_owned();
            }
            continue;
        }
        let fresh = sink
            .try_pull_sample(gst::ClockTime::from_nseconds(frame.as_nanos() as u64))
            .and_then(|s| s.buffer_owned());
        let picture = match fresh {
            Some(b) => {
                last = Some(b.clone());
                Some(b)
            }
            // Nothing new: the last one again, once a second.
            None if last_push.elapsed() >= Duration::from_secs(1) => last.clone(),
            None => None,
        };
        let Some(mut b) = picture else { continue };
        {
            let b = b.make_mut();
            let pts = gst::ClockTime::from_nseconds(started.elapsed().as_nanos() as u64);
            b.set_pts(pts);
            b.set_dts(pts);
            b.set_duration(gst::ClockTime::from_nseconds(frame.as_nanos() as u64));
        }
        if key {
            key = false;
            let ev = gstreamer_video::DownstreamForceKeyUnitEvent::builder()
                .all_headers(true)
                .build();
            src.send_event(ev);
        }
        if src.push_buffer(b).is_err() {
            break;
        }
        credit -= 1;
        pushed += 1;
        *pending.lock().unwrap() += 1;
        last_push = Instant::now();
    }
    let _ = pushed;
    let _ = raw.set_state(gst::State::Null);
    let _ = enc.set_state(gst::State::Null);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_split() {
        let au = [
            0, 0, 0, 1, 0x09, 0xf0, // AUD
            0, 0, 0, 1, 0x67, 1, 2, // SPS
            0, 0, 0, 1, 0x68, 3, // PPS
            0, 0, 1, 0x65, 4, 5, 6, // IDR
        ];
        let (cfg, pic, idr) = split_au(&au);
        assert_eq!(cfg, vec![0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3]);
        assert_eq!(pic, vec![0, 0, 1, 0x65, 4, 5, 6]);
        assert!(idr);
        let (cfg, pic, idr) = split_au(&[0, 0, 0, 1, 0x41, 9, 9]);
        assert!(cfg.is_empty());
        assert_eq!(pic.len(), 7);
        assert!(!idr);
    }

    #[test]
    fn visible_area_and_rate() {
        let _ = gst::init();
        let m = Mode {
            width: 1280,
            height: 720,
            margin_w: 0,
            margin_h: 90,
            fps: 30,
        };
        assert_eq!(m.visible(), (1280, 630));
        assert_eq!(bitrate_kbps(&m), 2764);
        let t = raw_pipeline(&Source::Dashboard, &m, None);
        assert!(t.contains("top=-45 bottom=-45"), "{t}");
        assert!(t.contains("width=1280,height=720"), "{t}");
    }

    /// The whole chain on this machine's GStreamer: the dashboard encoded, pictures only with credit.
    #[test]
    fn dashboard_pictures_with_credit_only() {
        let _ = gst::init();
        if encoder(
            &Mode {
                width: 800,
                height: 480,
                margin_w: 0,
                margin_h: 0,
                fps: 30,
            },
            &[],
        )
        .is_none()
        {
            std::eprintln!("no H.264 encoder here: skipped");
            return;
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let mode = Mode {
                width: 800,
                height: 480,
                margin_w: 0,
                margin_h: 0,
                fps: 30,
            };
            let mut v = start(
                Source::Dashboard,
                mode,
                Board::default(),
                Arc::new(|s| std::eprintln!("{s}")),
            )
            .unwrap();
            v.send(ToCompositor::Start);
            tokio::time::sleep(Duration::from_millis(500)).await;
            assert!(v.output.try_recv().is_err(), "nothing without credit");
            v.send(ToCompositor::SetCredit(3));
            let mut config = false;
            let mut pictures = 0;
            let mut first_key = None;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while pictures < 3 && tokio::time::Instant::now() < deadline {
                match tokio::time::timeout(Duration::from_millis(200), v.output.recv()).await {
                    Ok(Some(ToSession::CodecConfig(c))) => {
                        assert_eq!(c[4] & 0x1f, 7, "the SPS first");
                        config = true;
                    }
                    Ok(Some(ToSession::Picture { keyframe, .. })) => {
                        first_key.get_or_insert(keyframe);
                        pictures += 1;
                    }
                    _ => {}
                }
            }
            assert!(config);
            assert_eq!(pictures, 3);
            assert_eq!(first_key, Some(true));
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(v.output.try_recv().is_err(), "no more than the credit");
        });
    }
}
