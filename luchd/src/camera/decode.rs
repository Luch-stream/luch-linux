//! A phone's camera stream decoded for the node (pw.rs): H.264 or HEVC access units in, I420 pictures at the node's
//! size out, turned upright (the phone says how far its frames are to be turned) and fitted into the node's frame with
//! borders, never stretched. GStreamer does it, with the decoder luch-recv would pick: a hardware one first.
//!
//! Nothing here waits: the newest picture replaces one not taken yet, since a camera late is worse than a camera
//! that skipped a frame.

use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use gstreamer_video::VideoFrameExt;

use super::{Picture, AVC, HEVC};

/// The codecs decoded here with the element for each, a hardware decoder's first, then H.264 (the cheaper in
/// software).
pub fn decoders() -> Vec<(&'static str, String)> {
    let mut all: Vec<(&'static str, String, bool)> = luch_recv::player::decoders()
        .into_iter()
        .filter_map(|d| {
            let mime = [AVC, HEVC].into_iter().find(|m| *m == d.mime)?;
            Some((mime, d.name, d.hardware))
        })
        .collect();
    all.sort_by_key(|(mime, _, hardware)| (!*hardware, *mime != AVC));
    all.into_iter().map(|(m, n, _)| (m, n)).collect()
}

/// GStreamer's name for a turn of `rotation` degrees clockwise.
fn direction(rotation: u32) -> &'static str {
    match rotation % 360 {
        90 => "90r",
        180 => "180",
        270 => "90l",
        _ => "identity",
    }
}

pub struct Decoder {
    pipeline: gst::Pipeline,
    src: gst_app::AppSrc,
    turn: gst::Element,
    failed: Arc<AtomicBool>,
}

impl Decoder {
    /// `codec` decoded by the element `name`, into `width`x`height` pictures for `out`.
    pub fn new(
        codec: &str,
        name: &str,
        width: u32,
        height: u32,
        rotation: u32,
        out: Arc<dyn Picture>,
    ) -> Result<Decoder, String> {
        gst::init().map_err(|e| format!("GStreamer: {e}"))?;
        let (caps, parse) = match codec {
            AVC => ("video/x-h264", "h264parse"),
            HEVC => ("video/x-h265", "h265parse"),
            _ => return Err(format!("{codec} is not decoded for a camera")),
        };
        let desc = format!(
            "appsrc name=src is-live=true format=time do-timestamp=true block=false max-bytes=0 max-buffers=8 \
             leaky-type=downstream ! {parse} ! {name} name=dec ! videoconvert ! \
             videoflip name=turn video-direction={dir} ! videoscale add-borders=true ! \
             video/x-raw,format=I420,width={width},height={height},pixel-aspect-ratio=1/1 ! \
             appsink name=out sync=false max-buffers=1 drop=true",
            dir = direction(rotation)
        );
        let pipeline = gst::parse::launch(&desc)
            .map_err(|e| format!("GStreamer: {e}"))?
            .downcast::<gst::Pipeline>()
            .map_err(|_| "GStreamer: not a pipeline".to_string())?;
        let by_name = |n: &str| pipeline.by_name(n).ok_or(format!("GStreamer: no {n}"));
        let src = by_name("src")?
            .downcast::<gst_app::AppSrc>()
            .map_err(|_| "GStreamer: no appsrc".to_string())?;
        let sink = by_name("out")?
            .downcast::<gst_app::AppSink>()
            .map_err(|_| "GStreamer: no appsink".to_string())?;
        let caps = format!("{caps},stream-format=byte-stream,alignment=au");
        src.set_caps(Some(
            &gst::Caps::from_str(&caps).map_err(|e| e.to_string())?,
        ));
        // FFmpeg's decoders hold frames back by their thread count when they thread by frame: by slice, none.
        let dec = by_name("dec")?;
        if dec.find_property("thread-type").is_some() {
            dec.set_property_from_str("thread-type", "slice");
        }
        let size = (width * height * 3 / 2) as usize;
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    if let Some(i420) = tight(&sample, size) {
                        out.frame(i420);
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        let failed = Arc::new(AtomicBool::new(false));
        if let Some(bus) = pipeline.bus() {
            let failed = failed.clone();
            bus.set_sync_handler(move |_, msg| {
                if let gst::MessageView::Error(e) = msg.view() {
                    eprintln!("[luchd] camera: decoder: {}", e.error());
                    failed.store(true, Ordering::SeqCst);
                }
                gst::BusSyncReply::Drop
            });
        }
        pipeline
            .set_state(gst::State::Playing)
            .map_err(|e| format!("GStreamer: {e}"))?;
        let turn = by_name("turn")?;
        Ok(Decoder {
            pipeline,
            src,
            turn,
            failed,
        })
    }
}

/// A sample's picture as I420 without the rows' padding: `size` bytes, or nothing when it is not that.
fn tight(sample: &gst::Sample, size: usize) -> Option<Vec<u8>> {
    let info = gst_video::VideoInfo::from_caps(sample.caps()?).ok()?;
    let frame = gst_video::VideoFrameRef::from_buffer_ref_readable(sample.buffer()?, &info).ok()?;
    let mut out = Vec::with_capacity(size);
    for plane in 0..3u32 {
        let (w, h) = if plane == 0 {
            (info.width() as usize, info.height() as usize)
        } else {
            (
                info.width().div_ceil(2) as usize,
                info.height().div_ceil(2) as usize,
            )
        };
        let stride = frame.plane_stride()[plane as usize] as usize;
        let data = frame.plane_data(plane).ok()?;
        for row in 0..h {
            out.extend_from_slice(data.get(row * stride..row * stride + w)?);
        }
    }
    (out.len() == size).then_some(out)
}

impl super::VideoDecode for Decoder {
    fn push(&mut self, au: &[u8]) -> bool {
        if self.failed.load(Ordering::SeqCst) {
            return false;
        }
        self.src
            .push_buffer(gst::Buffer::from_slice(au.to_vec()))
            .is_ok()
    }

    fn turn(&mut self, rotation: u32) {
        self.turn
            .set_property_from_str("video-direction", direction(rotation));
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}
