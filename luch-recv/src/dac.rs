//! What the speakers play, written to a WAV file: the proof that the sound has no crackle (docs/audio.md).
//!
//! `Config::tap` names the file. With a real audio sink the samples are written as they are handed to it. With an
//! `appsink` as the sink (tests) a model of a sound card plays them instead: every 5 ms of the wall clock it takes
//! 5 ms of sound, and plays silence for what is not there in time (an underrun), as a card's DMA does. Its sink
//! holds a few buffers and then blocks, like a card's ring buffer. The file then holds exactly what that card played.

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use std::{
    io::{Seek, SeekFrom, Write},
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// A 16-bit PCM WAV file, its sizes written when it is dropped.
pub struct Wav {
    file: std::io::BufWriter<std::fs::File>,
    bytes: u32,
}

impl Wav {
    pub fn create(path: &Path, rate: u32, channels: u16) -> std::io::Result<Wav> {
        let mut file = std::io::BufWriter::new(std::fs::File::create(path)?);
        let mut h = Vec::with_capacity(44);
        h.extend_from_slice(b"RIFF\0\0\0\0WAVEfmt ");
        h.extend_from_slice(&16u32.to_le_bytes());
        h.extend_from_slice(&1u16.to_le_bytes());
        h.extend_from_slice(&channels.to_le_bytes());
        h.extend_from_slice(&rate.to_le_bytes());
        h.extend_from_slice(&(rate * channels as u32 * 2).to_le_bytes());
        h.extend_from_slice(&(channels * 2).to_le_bytes());
        h.extend_from_slice(&16u16.to_le_bytes());
        h.extend_from_slice(b"data\0\0\0\0");
        file.write_all(&h)?;
        Ok(Wav { file, bytes: 0 })
    }

    /// S16LE samples, interleaved.
    pub fn write(&mut self, s: &[u8]) {
        if self.file.write_all(s).is_ok() {
            self.bytes += s.len() as u32;
        }
    }

    fn finish(&mut self) -> std::io::Result<()> {
        self.file.flush()?;
        let f = self.file.get_mut();
        f.seek(SeekFrom::Start(4))?;
        f.write_all(&(36 + self.bytes).to_le_bytes())?;
        f.seek(SeekFrom::Start(40))?;
        f.write_all(&self.bytes.to_le_bytes())?;
        f.flush()
    }
}

impl Drop for Wav {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

/// What the model card counted.
#[derive(Default)]
pub struct Played {
    /// 5 ms periods it played, and those it found (partly) empty.
    pub periods: AtomicU32,
    pub underruns: AtomicU32,
    /// Periods it took more than a period late: the machine did not let it keep time (a busy test machine).
    pub late_wakes: AtomicU32,
    /// Each period's first sample: how long from its push into the pipeline (its buffer's timestamp, the running time
    /// it was pushed at) to being played, in ms.
    pub latency_ms: Mutex<Vec<f32>>,
}

impl Played {
    /// The numbers, as JSON: written next to the WAV when the card stops.
    pub fn json(&self) -> String {
        let mut l = self.latency_ms.lock().unwrap().clone();
        l.sort_by(f32::total_cmp);
        let q = |p: f64| {
            l.get(((l.len() as f64 - 1.0) * p).round() as usize)
                .copied()
                .unwrap_or(0.0)
        };
        format!(
            "{{\"periods\":{},\"underruns\":{},\"late_wakes\":{},\"push_to_play_ms_p50\":{:.1},\
             \"push_to_play_ms_p99\":{:.1}}}",
            self.periods.load(Ordering::Relaxed),
            self.underruns.load(Ordering::Relaxed),
            self.late_wakes.load(Ordering::Relaxed),
            q(0.5),
            q(0.99)
        )
    }
}

/// The tap of one sound pipeline: the model card's thread, stopped and joined when dropped.
pub struct Tap {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub played: Arc<Played>,
}

impl Drop for Tap {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

const RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
/// One period of the model card: 5 ms.
const PERIOD: usize = RATE as usize / 200 * CHANNELS as usize * 2;

/// Writes what the pipeline's `sink` plays to `path` (S16LE, 48 kHz, stereo, as the sink takes it).
pub fn tap(pipeline: &gst::Pipeline, path: &Path) -> Result<Tap, String> {
    let wav = Wav::create(path, RATE, CHANNELS).map_err(|e| format!("{}: {e}", path.display()))?;
    let sink = pipeline.by_name("sink").ok_or("no sink")?;
    let stop = Arc::new(AtomicBool::new(false));
    let played = Arc::new(Played::default());
    if let Ok(card) = sink.clone().downcast::<gst_app::AppSink>() {
        let (stop2, played2) = (stop.clone(), played.clone());
        let numbers = path.with_extension("json");
        let thread = std::thread::Builder::new()
            .name("luch-recv-card".into())
            .spawn(move || {
                model_card(card, wav, &stop2, &played2);
                let _ = std::fs::write(numbers, played2.json());
            })
            .map_err(|e| e.to_string())?;
        return Ok(Tap {
            stop,
            thread: Some(thread),
            played,
        });
    }
    let pad = sink.static_pad("sink").ok_or("no sink pad")?;
    let wav = Mutex::new(wav);
    pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if let Some(map) = info.buffer().and_then(|b| b.map_readable().ok()) {
            wav.lock().unwrap().write(&map);
        }
        gst::PadProbeReturn::Ok
    });
    Ok(Tap {
        stop,
        thread: None,
        played,
    })
}

/// The model card: 5 ms every 5 ms by the wall clock, silence for what is missing.
fn model_card(card: gst_app::AppSink, mut wav: Wav, stop: &AtomicBool, played: &Played) {
    let mut fifo: Vec<u8> = Vec::new();
    // The running time of the fifo's first byte when it was pushed, and of each buffer after it.
    let mut stamps: std::collections::VecDeque<(usize, gst::ClockTime)> = Default::default();
    let mut taken = 0usize;
    fn take(
        s: gst::Sample,
        taken: usize,
        fifo: &mut Vec<u8>,
        stamps: &mut std::collections::VecDeque<(usize, gst::ClockTime)>,
    ) {
        if let Some((b, m)) = s.buffer().and_then(|b| Some((b, b.map_readable().ok()?))) {
            if let Some(pts) = b.pts() {
                stamps.push_back((taken + fifo.len(), pts));
            }
            fifo.extend_from_slice(&m);
        }
    }
    let start = Instant::now();
    let mut started = false;
    let mut n: u32 = 0;
    while !stop.load(Ordering::Relaxed) {
        // It starts with the first sound, as a card starts when it is first written to.
        if !started {
            match card.try_pull_sample(gst::ClockTime::from_mseconds(100)) {
                Some(s) => {
                    take(s, taken, &mut fifo, &mut stamps);
                    started = true;
                }
                None => continue,
            }
        }
        while fifo.len() < PERIOD {
            match card.try_pull_sample(gst::ClockTime::ZERO) {
                Some(s) => take(s, taken, &mut fifo, &mut stamps),
                None => break,
            }
        }
        let have = fifo.len().min(PERIOD);
        // The period's first sample: its buffer's push time and how far into it.
        while stamps.len() > 1 && stamps[1].0 <= taken {
            stamps.pop_front();
        }
        if let (true, Some(&(at, pts)), Some(now)) =
            (have > 0, stamps.front(), card.current_running_time())
        {
            let into = gst::ClockTime::from_nseconds(
                ((taken - at) / 4) as u64 * 1_000_000_000 / RATE as u64,
            );
            let ms = now.nseconds() as f64 / 1e6 - (pts + into).nseconds() as f64 / 1e6;
            played.latency_ms.lock().unwrap().push(ms as f32);
        }
        taken += have;
        wav.write(&fifo[..have]);
        fifo.drain(..have);
        if have < PERIOD {
            wav.write(&vec![0u8; PERIOD - have]);
            played.underruns.fetch_add(1, Ordering::Relaxed);
        }
        played.periods.fetch_add(1, Ordering::Relaxed);
        n += 1;
        let next = start + Duration::from_micros(5_000 * n as u64);
        match next.checked_duration_since(Instant::now()) {
            Some(wait) => std::thread::sleep(wait),
            None if Instant::now() - next > Duration::from_millis(5) => {
                played.late_wakes.fetch_add(1, Ordering::Relaxed);
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_card_plays_on_time_and_silence_when_starved() {
        gst::init().unwrap();
        let p = gst::parse::launch(
            "appsrc name=src format=time caps=audio/x-raw,format=S16LE,layout=interleaved,rate=48000,channels=2 \
             ! appsink name=sink sync=false max-buffers=4 drop=false",
        )
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let src = p
            .by_name("src")
            .unwrap()
            .downcast::<gst_app::AppSrc>()
            .unwrap();
        let path = std::env::temp_dir().join(format!("luch-card-{}.wav", std::process::id()));
        let tap = tap(&p, &path).unwrap();
        p.set_state(gst::State::Playing).unwrap();
        // 50 ms of a constant level in 5 ms buffers, then nothing.
        for _ in 0..10 {
            src.push_buffer(gst::Buffer::from_mut_slice(
                [0x10u8, 0x00].repeat(480).to_vec(),
            ))
            .unwrap();
        }
        let stalls = crate::testing::Stalls::watch();
        std::thread::sleep(Duration::from_millis(120));
        drop(tap);
        p.set_state(gst::State::Null).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let data = &bytes[44..];
        assert_eq!(
            u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as usize,
            data.len()
        );
        let periods = data.len() / PERIOD;
        // What the card took in 120 ms is judged only on a machine that kept time: a stalled one may not even
        // have played the sound by then.
        if !stalls.kept() {
            return;
        }
        assert!(
            (20..=30).contains(&periods),
            "{periods} periods of 5 ms in about 120 ms"
        );
        assert!(
            data[..10 * PERIOD].iter().step_by(2).all(|&b| b == 0x10),
            "the sound first"
        );
        assert!(data[10 * PERIOD..].iter().all(|&b| b == 0), "then silence");
    }
}
