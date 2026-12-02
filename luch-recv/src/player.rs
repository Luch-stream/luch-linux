//! The picture and the sound: each frame goes into GStreamer as it arrives, nothing waits for a clock. The picture
//! is decoded (in hardware when the system has a decoder for it) and shown in a window of the stream's proportions;
//! the sound is Opus or raw PCM, decoded (Opus) and played through a short audio buffer.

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
    /// Raw PCM before Opus in the welcome's `hw.audio`: a sender on auto then sends PCM (no codec, more bits).
    pub prefer_pcm: bool,
    /// Writes the sound played to this WAV file (dac.rs): what the speakers got, to be checked for crackle.
    pub tap: Option<std::path::PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            video_sink: "autovideosink".into(),
            audio_sink: "autoaudiosink".into(),
            window: Some((1280, 800)),
            audio_buffer_ms: 20,
            prefer_pcm: false,
            tap: None,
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
    /// Push to the sink, summed over `timed`, in µs.
    pub latency_us: AtomicU64,
    /// The frames that reached the sink with their timestamp: those `latency_us` knows about.
    pub timed: AtomicU32,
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
                s.latency_us
                    .fetch_add(now.saturating_sub(pts).useconds(), Ordering::Relaxed);
                s.timed.fetch_add(1, Ordering::Relaxed);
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
    codec: &'static str,
}

impl Video {
    pub fn new(codec: &str, cfg: &Config) -> Result<Video, String> {
        init()?;
        let (_, caps, parse) = CODECS
            .iter()
            .find(|c| c.0 == codec)
            .ok_or_else(|| format!("no decoder for {codec}"))?;
        let dec = best_decoder(caps).ok_or_else(|| format!("no decoder for {codec}"))?;
        let caps = match codec {
            AV1 => "video/x-av1,stream-format=obu-stream,alignment=tu".to_string(),
            _ => format!("{caps},stream-format=byte-stream,alignment=au"),
        };
        // The box's size is a frame in memory from the start: videoscale only passes a GPU decoder's frames
        // (VAMemory, D3D, CUDA) through and cannot scale them, so with the filter open at first a VA-API decoder
        // would settle on its own memory, and every frame after the size is set would fail to negotiate: nothing
        // shown, and no error either.
        let fit_to = if cfg.window.is_some() {
            "videoscale name=scale add-borders=false ! capsfilter name=fit caps=video/x-raw ! "
        } else {
            ""
        };
        // The decoder is named, not left to decodebin: a hardware one wins over a software one of a higher rank
        // (dav1d's is above the VA-API AV1 decoder's).
        let desc = format!(
            "appsrc name=src is-live=true format=time do-timestamp=true block=false max-bytes=0 max-buffers=8 \
             leaky-type=downstream ! {parse} ! {name} name=dec ! videoconvert ! {fit_to}{sink} name=sink sync=false",
            name = dec.name,
            sink = cfg.video_sink
        );
        let (pipeline, src) = launch(&desc)?;
        src.set_caps(Some(
            &gst::Caps::from_str(&caps).map_err(|e| e.to_string())?,
        ));
        let shown = Arc::new(Shown::default());
        *shown.decoder.lock().unwrap() = dec.name;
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
            codec: CODECS.iter().find(|c| c.0 == codec).map_or("", |c| c.0),
        })
    }

    pub fn push(&self, au: &[u8]) {
        let au = match self.codec {
            // Each SPS told the stream has no reordering (luch_proto::h264): else GStreamer's hardware decoders keep
            // a picture back.
            AVC => luch_proto::h264::low_delay_access_unit(au).unwrap_or_else(|| au.to_vec()),
            AV1 => with_temporal_delimiter(au),
            _ => au.to_vec(),
        };
        let _ = self.src.push_buffer(gst::Buffer::from_slice(au));
    }

    pub fn error(&self) -> Option<(String, bool)> {
        bus_error(&self.pipeline)
    }

    /// What the window sees (keys, mouse, touch), as fractions of the picture: navigation events going up from
    /// the sink, read where they reach the decoder, which has the picture's own size.
    pub fn navigation(&self, tx: std::sync::mpsc::Sender<crate::input::Nav>) {
        let Some(pad) = self
            .pipeline
            .by_name("dec")
            .and_then(|d| d.static_pad("src"))
        else {
            return;
        };
        pad.add_probe(gst::PadProbeType::EVENT_UPSTREAM, move |pad, info| {
            if let Some(e) = info.event() {
                if e.type_() == gst::EventType::Navigation {
                    let size = pad
                        .current_caps()
                        .and_then(|c| gst_video_size(&c).ok())
                        .unwrap_or((0, 0));
                    if let Some(n) = crate::input::nav(e, size) {
                        let _ = tx.send(n);
                    }
                }
            }
            gst::PadProbeReturn::Ok
        });
    }
}

/// An AV1 temporal unit opened by a temporal delimiter, as a sender may leave it out (PROTOCOL.md 5): without one,
/// GStreamer's AV1 decoders on the GPU (vaav1dec) put out every picture but the first without a timestamp, and the
/// stats could not tell how long a picture took.
fn with_temporal_delimiter(tu: &[u8]) -> Vec<u8> {
    const TD: [u8; 2] = [0x12, 0x00]; // OBU type 2, with its size field, of size 0
    if tu.first().is_some_and(|h| (h >> 3) & 0xf == 2) {
        return tu.to_vec();
    }
    let mut out = Vec::with_capacity(tu.len() + TD.len());
    out.extend_from_slice(&TD);
    out.extend_from_slice(tu);
    out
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

/// The sound formats (PROTOCOL.md 4): Opus, or raw 16-bit little-endian PCM, interleaved, in frames of 5 ms.
pub const OPUS: &str = "audio/opus";
pub const PCM: &str = "audio/pcm";

/// The sound as it comes: one packet per datagram, 5 ms each, decoded (Opus) and played as soon as it is in.
pub struct Audio {
    pipeline: gst::Pipeline,
    src: gst_app::AppSrc,
    format: Mutex<(u32, u32)>,
    /// Raw PCM: its frames, mended where one is missing. None for Opus.
    pcm: Option<Mutex<PcmMend>>,
    pub shown: Arc<Shown>,
    /// The audio device's buffer as the sink took it, in ms (0 until known).
    pub buffer_ms: Arc<AtomicU32>,
    /// What is played written to a file (`Config::tap`).
    pub tap: Option<crate::dac::Tap>,
}

fn opus_caps(rate: u32, channels: u32) -> gst::Caps {
    gst::Caps::builder("audio/x-opus")
        .field("channel-mapping-family", 0i32)
        .field("rate", rate as i32)
        .field("channels", channels as i32)
        .build()
}

fn pcm_caps(rate: u32, channels: u32) -> gst::Caps {
    gst::Caps::builder("audio/x-raw")
        .field("format", "S16LE")
        .field("layout", "interleaved")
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
    /// `codec`: OPUS or PCM (the session refuses any other before this).
    pub fn new(codec: &str, rate: u32, channels: u32, cfg: &Config) -> Result<Audio, String> {
        init()?;
        let pcm = codec == PCM;
        // A short queue that drops its oldest packets: a sender whose clock runs a little fast cannot pile up sound.
        let desc = format!(
            "appsrc name=src is-live=true format=time do-timestamp=true block=false max-bytes=0 max-buffers=4 \
             leaky-type=downstream ! {}audioconvert ! audioresample ! {} name=sink sync=false",
            if pcm { "" } else { "opusdec ! " },
            cfg.audio_sink
        );
        let (pipeline, src) = launch(&desc)?;
        src.set_caps(Some(&if pcm {
            pcm_caps(rate, channels)
        } else {
            opus_caps(rate, channels)
        }));
        let buffer_ms = Arc::new(AtomicU32::new(0));
        let want_us = cfg.audio_buffer_ms as i64 * 1000;
        let set = {
            let b = buffer_ms.clone();
            move |el: &gst::Element| {
                if el.find_property("buffer-time").is_some()
                    && el.find_property("latency-time").is_some()
                {
                    // The device's ring buffer: about 20 ms, written 5 ms (one frame) at a time.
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
        *shown.decoder.lock().unwrap() = if pcm { "pcm" } else { "opusdec" }.into();
        count_at_sink(&pipeline, &shown);
        let tap = match &cfg.tap {
            Some(path) => Some(crate::dac::tap(&pipeline, path)?),
            None => None,
        };
        pipeline
            .set_state(gst::State::Playing)
            .map_err(|e| format!("cannot play sound: {e}"))?;
        Ok(Audio {
            pipeline,
            src,
            format: Mutex::new((rate, channels)),
            pcm: pcm.then(|| Mutex::new(PcmMend::new(channels as usize))),
            shown,
            buffer_ms,
            tap,
        })
    }

    /// The codec-config packet: a sender's own rate and channels, when they differ from what `start` said. PCM has
    /// none.
    pub fn config(&self, head: &[u8]) {
        if self.pcm.is_some() {
            return;
        }
        if let Some(f) = opus_head(head) {
            let mut cur = self.format.lock().unwrap();
            if *cur != f {
                *cur = f;
                self.src.set_caps(Some(&opus_caps(f.0, f.1)));
            }
        }
    }

    /// A packet, after `lost` that never came.
    pub fn push(&self, packet: &[u8], lost: u32) {
        let Some(mend) = &self.pcm else {
            return self.push_buffer(packet.to_vec());
        };
        for frame in mend.lock().unwrap().take(packet, lost) {
            self.push_buffer(frame);
        }
    }

    fn push_buffer(&self, data: Vec<u8>) {
        let _ = self.src.push_buffer(gst::Buffer::from_mut_slice(data));
    }

    pub fn error(&self) -> Option<(String, bool)> {
        bus_error(&self.pipeline)
    }
}

/// Raw PCM frames mended where some are missing: a hole would jump from the sound to silence and back, two clicks.
/// So the frame before it plays once more backwards (it goes on from its own last sample) fading out, and the next
/// one fades in; the first frame fades in too. The rest of a longer hole is left out: the sound catches up.
pub struct PcmMend {
    channels: usize,
    /// The last frame in, as samples.
    last: Option<Vec<i16>>,
}

impl PcmMend {
    /// The fade in after a hole, in samples a channel: 2.5 ms at 48 kHz.
    const FADE_IN: usize = 120;

    pub fn new(channels: usize) -> PcmMend {
        PcmMend {
            channels: channels.max(1),
            last: None,
        }
    }

    /// What to play for `frame` (S16LE, interleaved), coming after `lost` frames that never came: one frame, or the
    /// fade out of the one before and then this one.
    pub fn take(&mut self, frame: &[u8], lost: u32) -> Vec<Vec<u8>> {
        let ch = self.channels;
        let mut now: Vec<i16> = frame
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b))
            .collect();
        let mut out = Vec::with_capacity(2);
        let hole = lost > 0 || self.last.is_none();
        if let (true, Some(last)) = (lost > 0, &self.last) {
            let n = last.len() / ch;
            let mut tail = Vec::with_capacity(last.len());
            for i in 0..n {
                let g = 0.5 + 0.5 * (std::f64::consts::PI * i as f64 / n as f64).cos();
                let at = (n - 1 - i) * ch;
                tail.extend(last[at..at + ch].iter().map(|&x| (x as f64 * g) as i16));
            }
            out.push(tail);
        }
        if hole {
            let n = (now.len() / ch).min(Self::FADE_IN);
            for i in 0..n {
                let g = 0.5 - 0.5 * (std::f64::consts::PI * i as f64 / n as f64).cos();
                for x in &mut now[i * ch..(i + 1) * ch] {
                    *x = (*x as f64 * g) as i16;
                }
            }
        }
        self.last = Some(now.clone());
        out.push(now);
        out.into_iter()
            .map(|f| f.iter().flat_map(|x| x.to_le_bytes()).collect())
            .collect()
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

pub use luch_proto::session::{AV1, AVC, HEVC};

/// The codecs this receiver takes: MIME type, GStreamer caps, parser.
const CODECS: [(&str, &str, &str); 3] = [
    (AVC, "video/x-h264", "h264parse"),
    (HEVC, "video/x-h265", "h265parse"),
    (AV1, "video/x-av1", "av1parse"),
];

/// A decoder this computer has for a codec, and what it can do (PROTOCOL.md 5, `hw.video`).
#[derive(Debug, Clone, PartialEq)]
pub struct Decoder {
    pub mime: &'static str,
    /// The GStreamer element: `vaav1dec`, `nvh265dec`, `dav1ddec`...
    pub name: String,
    /// It runs on the GPU or a media engine (its klass says Hardware), not on the processor.
    pub hardware: bool,
    /// The largest frame it takes, when its caps say (VA-API and NVDEC decoders read it from the driver).
    pub max: Option<(u32, u32)>,
    /// It takes 10-bit streams (a 10-bit profile in its caps, or a 10-bit format out).
    pub ten_bit: bool,
}

/// What this computer decodes, for the welcome: each codec with a parser and a decoder, and the decoder used for it.
/// A hardware decoder (VA-API, NVDEC, V4L2) beats a software one whatever their ranks; among the same kind, the
/// higher rank wins, as decodebin would choose.
pub fn decoders() -> Vec<Decoder> {
    if init().is_err() {
        return vec![];
    }
    CODECS
        .iter()
        .filter(|c| gst::ElementFactory::find(c.2).is_some())
        .filter_map(|(mime, caps, _)| {
            let f = best_decoder(caps)?;
            Some(Decoder { mime, ..f })
        })
        .collect()
}

/// The decoder for raw `caps` ("video/x-av1"), `mime` left for the caller.
fn best_decoder(caps: &str) -> Option<Decoder> {
    let caps = gst::Caps::new_empty_simple(caps);
    let mut list = gst::ElementFactory::factories_with_type(
        gst::ElementFactoryType::DECODER | gst::ElementFactoryType::MEDIA_VIDEO,
        gst::Rank::MARGINAL,
    )
    .into_iter()
    .filter(|f| f.can_sink_any_caps(&caps))
    .collect::<Vec<_>>();
    let hardware = |f: &gst::ElementFactory| {
        f.metadata(gst::ELEMENT_METADATA_KLASS)
            .is_some_and(|k| k.contains("Hardware"))
    };
    list.sort_by_key(|f| std::cmp::Reverse((hardware(f), f.rank())));
    let f = list.first()?;
    let template = |dir: gst::PadDirection| {
        f.static_pad_templates()
            .into_iter()
            .filter(|t| t.direction() == dir)
            .map(|t| t.caps())
            .collect::<Vec<_>>()
    };
    let sink = template(gst::PadDirection::Sink);
    let src = template(gst::PadDirection::Src);
    Some(Decoder {
        mime: "",
        name: f.name().to_string(),
        hardware: hardware(f),
        max: sink.iter().find_map(|c| max_size(c, &caps)),
        ten_bit: sink.iter().chain(&src).any(|c| ten_bit(&c.to_string())),
    })
}

/// The largest width and height of `caps`' structures that take `media` (an int range, as the driver reports it).
fn max_size(caps: &gst::Caps, media: &gst::Caps) -> Option<(u32, u32)> {
    let name = media.structure(0)?.name();
    let upper = |s: &gst::StructureRef, k: &str| {
        s.get::<gst::IntRange<i32>>(k)
            .map(|r| r.max())
            .or_else(|_| s.get::<i32>(k))
            .ok()
            .filter(|v| *v > 0)
    };
    caps.iter()
        .filter(|s| s.name() == name)
        .find_map(|s| Some((upper(s, "width")? as u32, upper(s, "height")? as u32)))
}

/// A decoder's template caps (as text) name a 10-bit profile or put out a 10-bit format.
fn ten_bit(caps: &str) -> bool {
    ["main-10", "high-10", "P010_10LE", "NV12_10LE"]
        .iter()
        .any(|k| caps.contains(k))
}

/// `hw.video` and `bench` of the welcome. Only hardware decoders go into `hw.video`, as on Android: a sender picks HEVC
/// or AV1 by itself only where the GPU decodes it. There is no decoder benchmark, but a desktop GPU decodes all three
/// in a millisecond or two, so `prefer` is the best codec it decodes in hardware (AV1, HEVC, then H.264).
pub fn announce(dec: &[Decoder]) -> (serde_json::Value, serde_json::Value) {
    use serde_json::json;
    let mut video = serde_json::Map::new();
    for d in dec.iter().filter(|d| d.hardware) {
        let mut c =
            json!({"decoder": d.name, "hardware": true, "low_latency": true, "10bit": d.ten_bit});
        if let Some((w, h)) = d.max {
            c["max"] = json!(format!("{w}x{h}"));
        }
        video.insert(d.mime.to_string(), c);
    }
    let prefer = luch_proto::session::CODECS
        .into_iter()
        .find(|m| video.contains_key(*m))
        .unwrap_or(AVC);
    (video.into(), json!({"prefer": prefer}))
}

/// Whether Opus can be played here.
pub fn plays_opus() -> bool {
    init().is_ok() && gst::ElementFactory::find("opusdec").is_some()
}

/// The welcome's `hw.audio`: the sound formats played here, best first. PCM needs no decoder, so it is always there;
/// Opus first (a fraction of the bits) unless PCM is preferred.
pub fn sound_formats(opus: bool, prefer_pcm: bool) -> Vec<&'static str> {
    match (opus, prefer_pcm) {
        (false, _) => vec![PCM],
        (true, false) => vec![OPUS, PCM],
        (true, true) => vec![PCM, OPUS],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gstreamer_video as gst_video;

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

    fn dec(mime: &'static str, hardware: bool) -> Decoder {
        Decoder {
            mime,
            name: format!("{}dec", &mime[6..]),
            hardware,
            max: hardware.then_some((8192, 8192)),
            ten_bit: hardware,
        }
    }

    #[test]
    fn only_hardware_decoders_are_announced_as_hardware_and_the_best_is_preferred() {
        let (video, bench) = announce(&[dec(AVC, true), dec(HEVC, true), dec(AV1, true)]);
        assert_eq!(bench["prefer"], AV1);
        assert_eq!(video[AV1]["max"], "8192x8192");
        assert_eq!(video[AV1]["hardware"], true);
        assert_eq!(video[HEVC]["10bit"], true);
        // AV1 by dav1d on the processor: in decoders, not in hw.video, and HEVC is what to send.
        let (video, bench) = announce(&[dec(AVC, true), dec(HEVC, true), dec(AV1, false)]);
        assert!(video.get(AV1).is_none());
        assert_eq!(bench["prefer"], HEVC);
        let (video, bench) = announce(&[dec(AVC, false)]);
        assert_eq!(video, serde_json::json!({}));
        assert_eq!(bench["prefer"], AVC, "nothing in hardware");
    }

    #[test]
    fn a_decoders_caps_tell_its_largest_frame_and_10_bit() {
        init().unwrap();
        let media = gst::Caps::new_empty_simple("video/x-h265");
        let caps = gst::Caps::from_str(
            "video/x-h265, profile=(string){ main, main-10 }, width=(int)[ 1, 8192 ], height=(int)[ 1, 4352 ]; \
             video/x-h264, width=(int)[ 1, 4096 ], height=(int)[ 1, 4096 ]",
        )
        .unwrap();
        assert_eq!(max_size(&caps, &media), Some((8192, 4352)));
        assert!(ten_bit(&caps.to_string()));
        let plain = gst::Caps::from_str("video/x-h265, profile=(string)main").unwrap();
        assert_eq!(max_size(&plain, &media), None);
        assert!(!ten_bit(&plain.to_string()));
    }

    /// A click on the scaled-down picture reaches the input as a fraction of the stream's own picture: videoscale
    /// takes its scaling out on the way up. Needs x264enc and an H.264 decoder; skipped without them.
    #[test]
    fn the_window_says_where_on_the_picture_it_was_clicked() {
        init().unwrap();
        if gst::ElementFactory::find("x264enc").is_none() || best_decoder("video/x-h264").is_none()
        {
            return eprintln!("no x264enc or H.264 decoder: skipped");
        }
        let cfg = Config {
            video_sink: "fakesink".into(),
            audio_sink: "fakesink".into(),
            window: Some((200, 100)),
            audio_buffer_ms: 20,
            prefer_pcm: false,
            tap: None,
        };
        let v = Video::new(AVC, &cfg).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        v.navigation(tx);
        let enc = gst::parse::launch(
            "videotestsrc num-buffers=10 ! video/x-raw,width=320,height=240,framerate=30/1 ! \
             x264enc tune=zerolatency speed-preset=ultrafast ! \
             video/x-h264,stream-format=byte-stream,alignment=au,profile=baseline ! appsink name=out sync=false",
        )
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let out = enc
            .by_name("out")
            .unwrap()
            .downcast::<gst_app::AppSink>()
            .unwrap();
        enc.set_state(gst::State::Playing).unwrap();
        while let Ok(sample) = out.pull_sample() {
            v.push(&sample.buffer().unwrap().map_readable().unwrap());
        }
        enc.set_state(gst::State::Null).unwrap();
        let shown = std::time::Instant::now();
        while v.shown.frames.load(Ordering::Relaxed) == 0 && shown.elapsed().as_secs() < 5 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // The sink's picture is 132x100 (320x240 within 200x100): its middle is the stream's middle.
        let sink = v.pipeline.by_name("sink").unwrap();
        sink.send_event(gst_video::NavigationEvent::new_mouse_move(66.0, 50.0).build());
        sink.send_event(gst_video::NavigationEvent::new_mouse_button_press(1, 132.0, 0.0).build());
        let got: Vec<_> = rx.try_iter().collect();
        assert_eq!(
            got,
            [
                crate::input::Nav::Move(0.5, 0.5),
                crate::input::Nav::Button {
                    bit: 0,
                    down: true,
                    at: (1.0, 0.0)
                }
            ]
        );
    }

    #[test]
    fn an_av1_temporal_unit_is_opened_by_one_delimiter() {
        let frame = [0x32, 0x02, 0xaa, 0xbb]; // a frame OBU
        assert_eq!(
            with_temporal_delimiter(&frame),
            [0x12, 0x00, 0x32, 0x02, 0xaa, 0xbb]
        );
        let opened = with_temporal_delimiter(&frame);
        assert_eq!(with_temporal_delimiter(&opened), opened, "not twice");
    }

    #[test]
    fn pcm_is_listed_after_opus_unless_preferred() {
        assert_eq!(sound_formats(true, false), [OPUS, PCM]);
        assert_eq!(sound_formats(true, true), [PCM, OPUS]);
        assert_eq!(
            sound_formats(false, false),
            [PCM],
            "without opusdec: PCM still plays"
        );
    }

    /// One 5 ms stereo frame of a 750 Hz tone, from sample `from`.
    fn tone(from: usize) -> Vec<u8> {
        (from..from + 240)
            .flat_map(|i| {
                let x = ((i as f64 * 2.0 * std::f64::consts::PI * 750.0 / 48_000.0).sin()
                    * 20_000.0) as i16;
                [x, x]
            })
            .flat_map(|x| x.to_le_bytes())
            .collect()
    }

    fn samples(frames: &[Vec<u8>]) -> Vec<i16> {
        frames
            .concat()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b))
            .collect()
    }

    /// The biggest step from one sample of a channel to the next: a click is a step much bigger than the tone's own.
    fn biggest_step(s: &[i16]) -> i32 {
        s.as_chunks::<2>()
            .0
            .windows(2)
            .map(|w| (w[1][0] as i32 - w[0][0] as i32).abs())
            .max()
            .unwrap()
    }

    #[test]
    fn a_missing_pcm_frame_fades_out_and_in_instead_of_clicking() {
        let tone_step = biggest_step(&samples(&[tone(0), tone(240)]));
        let mut m = PcmMend::new(2);
        let first = m.take(&tone(0), 0);
        assert_eq!(first.len(), 1);
        assert_eq!(samples(&first)[0], 0, "the first frame fades in");
        let on = m.take(&tone(240), 0);
        assert_eq!(on, [tone(240)], "frames in a row go as they came");
        // Frame 2 never came: frame 1 again, backwards and fading out, then frame 3 fading in.
        let mended = m.take(&tone(720), 1);
        assert_eq!(mended.len(), 2);
        assert_eq!(mended[0].len(), 960, "the fade out is one frame long");
        let all = samples(&[on[0].clone(), mended[0].clone(), mended[1].clone()]);
        assert!(
            biggest_step(&all) <= tone_step + tone_step / 4,
            "no click: {} against the tone's {tone_step}",
            biggest_step(&all)
        );
        let s = samples(&mended);
        assert!(
            s[478].abs() < 100 && s[480] == 0,
            "silent where the two meet"
        );
        assert_eq!(
            &mended[1][480..],
            &tone(720)[480..],
            "past the fade, the frame itself"
        );
        // Without the mending the hole is a jump of the tone's whole height.
        let raw = samples(&[tone(240), tone(720)]);
        assert!(biggest_step(&raw) > 2 * tone_step);
    }

    #[test]
    fn opus_head_gives_rate_and_channels() {
        assert_eq!(opus_head(&luch_proto::wire::opus_head()), Some((48_000, 2)));
        assert_eq!(opus_head(b"OpusTags..........."), None);
        assert_eq!(opus_head(b"short"), None);
    }
}
