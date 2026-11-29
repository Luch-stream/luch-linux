//! The picture and the sound: each frame goes into GStreamer as it arrives, nothing waits for a clock. The picture
//! is decoded (in hardware when the system has a decoder for it) and shown in a window of the stream's proportions;
//! the sound is Opus, decoded and played through a short audio buffer.

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use std::{
    str::FromStr,
    sync::{
        atomic::{AtomicU32, AtomicU64, Ordering},
        Arc, Mutex,
    },
};

/// Where the picture and the sound go.
#[derive(Debug, Clone)]
pub struct Config {
    /// A GStreamer sink description: `autovideosink` on a desktop, `fakevideosink` in tests.
    pub video_sink: String,
    pub audio_sink: String,
    /// The box the window opens within (WxH), the picture scaled down to fit at its own proportions; None: the
    /// stream's own size.
    pub window: Option<(u32, u32)>,
    /// The audio device's buffer, in ms: what the sound trails the picture by, at most.
    pub audio_buffer_ms: u32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            video_sink: "autovideosink".into(),
            audio_sink: "autoaudiosink".into(),
            window: Some((1280, 800)),
            audio_buffer_ms: 20,
        }
    }
}

/// The largest size of `w`x`h`'s proportions within the box, never larger than it is, even (4:2:0 chroma).
pub fn fit(w: u32, h: u32, max: (u32, u32)) -> (u32, u32) {
    if w == 0 || h == 0 || (w <= max.0 && h <= max.1) {
        return (w, h);
    }
    let scale = (max.0 as f64 / w as f64).min(max.1 as f64 / h as f64);
    let even = |v: f64| ((v.round() as u32) & !1).max(2);
    (even(w as f64 * scale), even(h as f64 * scale))
}

/// Counts what reached the sink, and how long it took from the push.
#[derive(Default)]
pub struct Shown {
    pub frames: AtomicU32,
    /// Push to the sink, summed over `frames`, in µs.
    pub latency_us: AtomicU64,
    pub decoder: Mutex<String>,
}

fn init() -> Result<(), String> {
    gst::init().map_err(|e| e.to_string())
}

fn launch(desc: &str) -> Result<(gst::Pipeline, gst_app::AppSrc), String> {
    let pipeline = gst::parse::launch(desc)
        .map_err(|e| format!("{desc}: {e}"))?
        .downcast::<gst::Pipeline>()
        .map_err(|_| "not a pipeline".to_string())?;
    let src = pipeline
        .by_name("src")
        .ok_or("no appsrc")?
        .downcast::<gst_app::AppSrc>()
        .map_err(|_| "not an appsrc".to_string())?;
    Ok((pipeline, src))
}

/// Counts buffers reaching the sink's pad; `latency_us` from the push (appsrc stamps each buffer with the running
/// time it was pushed at) to the sink.
fn count_at_sink(pipeline: &gst::Pipeline, shown: &Arc<Shown>) {
    let Some(sink) = pipeline.by_name("sink") else {
        return;
    };
    let Some(pad) = sink.static_pad("sink") else {
        return;
    };
    let (s, p) = (shown.clone(), pipeline.downgrade());
    pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if let (Some(buf), Some(pipeline)) = (info.buffer(), p.upgrade()) {
            s.frames.fetch_add(1, Ordering::Relaxed);
            if let (Some(pts), Some(now)) = (buf.pts(), pipeline.current_running_time()) {
                if now > pts {
                    s.latency_us
                        .fetch_add((now - pts).useconds(), Ordering::Relaxed);
                }
            }
        }
        gst::PadProbeReturn::Ok
    });
}

/// The first error on the bus: its message, and whether it came from the sink (a window closed by its person).
fn bus_error(pipeline: &gst::Pipeline) -> Option<(String, bool)> {
    let bus = pipeline.bus()?;
    let msg = bus.pop_filtered(&[gst::MessageType::Error])?;
    let gst::MessageView::Error(e) = msg.view() else {
        return None;
    };
    let from_sink = msg.src().is_some_and(|s| {
        let path = s.path_string();
        path.contains("sink")
    });
    Some((e.error().to_string(), from_sink))
}

pub struct Video {
    pipeline: gst::Pipeline,
    src: gst_app::AppSrc,
    pub shown: Arc<Shown>,
}

impl Video {
    pub fn new(codec: &str, cfg: &Config) -> Result<Video, String> {
        init()?;
        let (caps, parse) = match codec {
            "video/hevc" => (
                "video/x-h265,stream-format=byte-stream,alignment=au",
                "h265parse",
            ),
            "video/avc" => (
                "video/x-h264,stream-format=byte-stream,alignment=au",
                "h264parse",
            ),
            other => return Err(format!("no decoder for {other}")),
        };
        let fit_to = if cfg.window.is_some() {
            "videoscale name=scale add-borders=false ! capsfilter name=fit ! "
        } else {
            ""
        };
        let desc = format!(
            "appsrc name=src is-live=true format=time do-timestamp=true block=false max-bytes=0 max-buffers=8 \
             leaky-type=downstream ! {parse} ! decodebin name=dec ! videoconvert ! {fit_to}{sink} name=sink sync=false",
            sink = cfg.video_sink
        );
        let (pipeline, src) = launch(&desc)?;
        src.set_caps(Some(&gst::Caps::from_str(caps).map_err(|e| e.to_string())?));
        let shown = Arc::new(Shown::default());
        if let Some(dec) = pipeline.by_name("dec") {
            let s = shown.clone();
            dec.connect("element-added", false, move |args| {
                let el = args[1].get::<gst::Element>().ok()?;
                let f = el.factory()?;
                let klass = f.metadata(gst::ELEMENT_METADATA_KLASS).unwrap_or("");
                if klass.contains("Decoder") {
                    *s.decoder.lock().unwrap() = f.name().to_string();
                }
                None
            });
        }
        // Whatever sink autovideosink picks keeps the picture's proportions when the window is resized.
        if let Some(sink) = pipeline.by_name("sink") {
            if let Ok(bin) = sink.clone().downcast::<gst::Bin>() {
                bin.connect_deep_element_added(|_, _, el| {
                    if el.find_property("force-aspect-ratio").is_some() {
                        el.set_property("force-aspect-ratio", true);
                    }
                });
            }
        }
        if let (Some(max), Some(scale), Some(filter)) = (
            cfg.window,
            pipeline.by_name("scale"),
            pipeline.by_name("fit"),
        ) {
            // The window opens at the stream's proportions within the box: the size follows the stream's caps.
            if let Some(pad) = scale.static_pad("sink") {
                pad.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
                    if let Some(gst::EventView::Caps(c)) = info.event().map(|e| e.view()) {
                        if let Ok(v) = gst_video_size(c.caps()) {
                            let (w, h) = fit(v.0, v.1, max);
                            let caps = gst::Caps::builder("video/x-raw")
                                .field("width", w as i32)
                                .field("height", h as i32)
                                .field("pixel-aspect-ratio", gst::Fraction::new(1, 1))
                                .build();
                            filter.set_property("caps", caps);
                        }
                    }
                    gst::PadProbeReturn::Ok
                });
            }
        }
        count_at_sink(&pipeline, &shown);
        pipeline
            .set_state(gst::State::Playing)
            .map_err(|e| format!("cannot play: {e}"))?;
        Ok(Video {
            pipeline,
            src,
            shown,
        })
    }

    pub fn push(&self, au: &[u8]) {
        let _ = self.src.push_buffer(gst::Buffer::from_slice(au.to_vec()));
    }

    pub fn error(&self) -> Option<(String, bool)> {
        bus_error(&self.pipeline)
    }
}

/// Width and height of raw video caps, the pixel aspect ratio applied (a sender's non-square pixels shown square).
fn gst_video_size(caps: &gst::CapsRef) -> Result<(u32, u32), ()> {
    let s = caps.structure(0).ok_or(())?;
    let w = s.get::<i32>("width").map_err(|_| ())?;
    let h = s.get::<i32>("height").map_err(|_| ())?;
    let par = s
        .get::<gst::Fraction>("pixel-aspect-ratio")
        .unwrap_or(gst::Fraction::new(1, 1));
    let w = (w as i64 * par.numer() as i64 / par.denom().max(1) as i64) as u32;
    Ok((w, h as u32))
}

impl Drop for Video {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

/// Opus as it comes: one packet per datagram, 5 ms each, decoded and played as soon as it is in.
pub struct Audio {
    pipeline: gst::Pipeline,
    src: gst_app::AppSrc,
    format: Mutex<(u32, u32)>,
    pub shown: Arc<Shown>,
    /// The audio device's buffer as the sink took it, in ms (0 until known).
    pub buffer_ms: Arc<AtomicU32>,
}

fn opus_caps(rate: u32, channels: u32) -> gst::Caps {
    gst::Caps::builder("audio/x-opus")
        .field("channel-mapping-family", 0i32)
        .field("rate", rate as i32)
        .field("channels", channels as i32)
        .build()
}

/// Rate and channels of a 19-byte OpusHead (RFC 7845): the codec-config packet.
pub fn opus_head(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 19 || &b[..8] != b"OpusHead" {
        return None;
    }
    let channels = b[9] as u32;
    let rate = u32::from_le_bytes([b[12], b[13], b[14], b[15]]);
    (channels > 0 && channels <= 2).then_some((if rate == 0 { 48_000 } else { rate }, channels))
}

impl Audio {
    pub fn new(rate: u32, channels: u32, cfg: &Config) -> Result<Audio, String> {
        init()?;
        // A short queue that drops its oldest packets: a sender whose clock runs a little fast cannot pile up sound.
        let desc = format!(
            "appsrc name=src is-live=true format=time do-timestamp=true block=false max-bytes=0 max-buffers=4 \
             leaky-type=downstream ! opusdec ! audioconvert ! audioresample ! {} name=sink sync=false",
            cfg.audio_sink
        );
        let (pipeline, src) = launch(&desc)?;
        src.set_caps(Some(&opus_caps(rate, channels)));
        let buffer_ms = Arc::new(AtomicU32::new(0));
        let want_us = cfg.audio_buffer_ms as i64 * 1000;
        let set = {
            let b = buffer_ms.clone();
            move |el: &gst::Element| {
                if el.find_property("buffer-time").is_some()
                    && el.find_property("latency-time").is_some()
                {
                    // The device's ring buffer: about 20 ms, written 5 ms (one Opus frame) at a time.
                    el.set_property("buffer-time", want_us);
                    el.set_property("latency-time", (want_us / 4).max(5000));
                    b.store((want_us / 1000) as u32, Ordering::Relaxed);
                }
            }
        };
        if let Some(sink) = pipeline.by_name("sink") {
            set(&sink);
            if let Ok(bin) = sink.downcast::<gst::Bin>() {
                bin.connect_deep_element_added(move |_, _, el| set(el));
            }
        }
        let shown = Arc::new(Shown::default());
        *shown.decoder.lock().unwrap() = "opusdec".into();
        count_at_sink(&pipeline, &shown);
        pipeline
            .set_state(gst::State::Playing)
            .map_err(|e| format!("cannot play sound: {e}"))?;
        Ok(Audio {
            pipeline,
            src,
            format: Mutex::new((rate, channels)),
            shown,
            buffer_ms,
        })
    }

    /// The codec-config packet: a sender's own rate and channels, when they differ from what `start` said.
    pub fn config(&self, head: &[u8]) {
        if let Some(f) = opus_head(head) {
            let mut cur = self.format.lock().unwrap();
            if *cur != f {
                *cur = f;
                self.src.set_caps(Some(&opus_caps(f.0, f.1)));
            }
        }
    }

    pub fn push(&self, packet: &[u8]) {
        let _ = self
            .src
            .push_buffer(gst::Buffer::from_slice(packet.to_vec()));
    }

    pub fn error(&self) -> Option<(String, bool)> {
        bus_error(&self.pipeline)
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

/// What this computer decodes, for the welcome (PROTOCOL.md 5): each codec with a parser and a decoder, the decoder
/// GStreamer would pick (the highest rank), and whether it is hardware.
pub fn decoders() -> Vec<(&'static str, String, bool)> {
    if init().is_err() {
        return vec![];
    }
    let mut out = Vec::new();
    for (mime, caps, parse) in [
        ("video/avc", "video/x-h264", "h264parse"),
        ("video/hevc", "video/x-h265", "h265parse"),
    ] {
        if gst::ElementFactory::find(parse).is_none() {
            continue;
        }
        let caps = gst::Caps::new_empty_simple(caps);
        let mut list = gst::ElementFactory::factories_with_type(
            gst::ElementFactoryType::DECODER | gst::ElementFactoryType::MEDIA_VIDEO,
            gst::Rank::MARGINAL,
        )
        .into_iter()
        .filter(|f| f.can_sink_any_caps(&caps))
        .collect::<Vec<_>>();
        list.sort_by_key(|f| std::cmp::Reverse(f.rank()));
        if let Some(f) = list.first() {
            let hw = f
                .metadata(gst::ELEMENT_METADATA_KLASS)
                .is_some_and(|k| k.contains("Hardware"));
            out.push((mime, f.name().to_string(), hw));
        }
    }
    out
}

/// Whether Opus can be played here.
pub fn plays_opus() -> bool {
    init().is_ok() && gst::ElementFactory::find("opusdec").is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_keeps_the_streams_proportions_within_its_box() {
        let b = (1280, 800);
        assert_eq!(fit(1920, 1080, b), (1280, 720));
        assert_eq!(fit(1080, 2400, b), (360, 800), "a phone held upright");
        assert_eq!(fit(1280, 720, b), (1280, 720), "never larger");
        assert_eq!(fit(640, 480, b), (640, 480));
        let (w, h) = fit(2560, 1080, b);
        assert!(w % 2 == 0 && h % 2 == 0);
    }

    #[test]
    fn opus_head_gives_rate_and_channels() {
        assert_eq!(opus_head(&luch_proto::wire::opus_head()), Some((48_000, 2)));
        assert_eq!(opus_head(b"OpusTags..........."), None);
        assert_eq!(opus_head(b"short"), None);
    }
}
