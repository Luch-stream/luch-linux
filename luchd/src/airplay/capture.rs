//! The sound an AirPlay session sends: the default output's monitor, as the audio-only show records it (mirror.rs),
//! with this computer kept silent the same way meanwhile when `LocalAudio` is off (the null sink `luch_cast`), as
//! 16-bit big-endian stereo at 44.1 kHz, the format AirPlay's PCM streams carry.

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use tokio::sync::mpsc;

use super::session::Chunk;

pub struct Capture {
    pipeline: gst::Pipeline,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// Why it stopped by itself, if it did.
    pub error: Arc<Mutex<Option<String>>>,
    _mute: Option<crate::mirror::MuteSession>,
}

/// What GStreamer lacks for it, in words.
pub fn missing() -> Option<String> {
    let need = ["pulsesrc", "audioconvert", "audioresample", "appsink"];
    let m = need
        .iter()
        .find(|e| gst::ElementFactory::find(e).is_none())?;
    Some(format!(
        "GStreamer's {m} is missing: install the GStreamer base and good plugins (gst-plugins-base, \
         gst-plugins-good / gstreamer1.0-pulseaudio)"
    ))
}

/// `from`: the sink of a receiver that is this computer's sound output (speakers.rs), recorded instead of the default
/// output, which is then left as it is.
pub fn start(from: Option<&str>) -> Result<(Capture, mpsc::Receiver<Chunk>), String> {
    gst::init().map_err(|e| format!("GStreamer: {e}"))?;
    if let Some(m) = missing() {
        return Err(m);
    }
    // Silent here first (when that is the setting), so what is recorded is the null sink's monitor from the start.
    let mute = from
        .is_none()
        .then(|| crate::mirror::MuteSession::start(false));
    let device = from.map_or_else(
        || "@DEFAULT_MONITOR@".to_string(),
        |s| format!("{s}.monitor"),
    );
    let pipeline = gst::parse::launch(&format!(
        "pulsesrc device={device} do-timestamp=true buffer-time=40000 latency-time=10000 \
           ! audioconvert ! audioresample \
           ! audio/x-raw,format=S16BE,rate=44100,channels=2,layout=interleaved \
           ! appsink name=a sync=false max-buffers=400 drop=false",
    ))
    .map_err(|e| format!("the sound capture: {e}"))?
    .downcast::<gst::Pipeline>()
    .map_err(|_| "the sound capture: not a pipeline".to_string())?;
    let sink = pipeline
        .by_name("a")
        .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
        .ok_or("the sound capture has no sink")?;
    pipeline
        .set_state(gst::State::Playing)
        .map_err(|e| format!("the sound capture does not start: {e}"))?;
    let (tx, rx) = mpsc::channel(400);
    let stop = Arc::new(AtomicBool::new(false));
    let error = Arc::new(Mutex::new(None));
    let bus = pipeline.bus().ok_or("the sound capture has no bus")?;
    let (stop2, error2) = (stop.clone(), error.clone());
    let thread = std::thread::Builder::new()
        .name("airplay-capture".into())
        .spawn(move || {
            while !stop2.load(Ordering::Relaxed) {
                if let Some(msg) = bus.pop_filtered(&[gst::MessageType::Error]) {
                    if let gst::MessageView::Error(e) = msg.view() {
                        *error2.lock().unwrap() =
                            Some(format!("the sound capture failed: {}", e.error()));
                    }
                    break;
                }
                let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_mseconds(100)) else {
                    if sink.is_eos() {
                        *error2.lock().unwrap() = Some("the sound capture ended".into());
                        break;
                    }
                    continue;
                };
                let Some(map) = sample.buffer().and_then(|b| b.map_readable().ok()) else {
                    continue;
                };
                let pcm = map.as_slice().to_vec();
                let frames = pcm.len() / 4;
                // Pulled when its last frame came: its first one was heard this long before.
                let at = Instant::now()
                    .checked_sub(Duration::from_secs_f64(frames as f64 / 44100.0))
                    .unwrap_or_else(Instant::now);
                if tx
                    .blocking_send(Chunk {
                        pcm,
                        at,
                        delay: None,
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok((
        Capture {
            pipeline,
            stop,
            thread: Some(thread),
            error,
            _mute: mute,
        },
        rx,
    ))
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}
