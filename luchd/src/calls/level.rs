//! The far end's voice in a call over Bluetooth hands-free, brought to the loudness of everything else, as
//! broadcast and the big players do it: an AGC that holds the output's loudness (ITU-R BS.1770, the last 3 s) at
//! [`TARGET`] (YouTube's −14 LUFS), a compressor that brings the loud syllables down, and a look-ahead limiter
//! that lets no sample above [`CEILING`].
//!
//! Measured with a Pixel on a laptop: the call came at −37 dBFS RMS with peaks 20 dB above its loudness, so that a
//! plain gain hit full scale at −20.6 LUFS while YouTube played at −14.1 beside it. Speech on a phone line keeps
//! that room; music is mixed without it.
//!
//! The way: the call's stream (`bluez_input.<address>.0`, a playback stream PipeWire's hands-free makes) is moved to
//! a null sink of luchd's own, its monitor is read, worked on here, and played to the default output as "Call"
//! (Luch). The null sink goes with the call, and with it the stream goes back where it was. Pauses and the line's
//! noise are not pulled up.

use std::{collections::VecDeque, time::Duration};

/// The loudness aimed at, LUFS.
pub const TARGET: f64 = -14.0;
/// No sample goes above this, dBFS.
pub const CEILING: f64 = -1.0;
/// The most the AGC raises, dB.
pub const MOST: f64 = 45.0;
/// A block is speech when it is this far above the line's noise (its quietest blocks), and above BS.1770's
/// absolute gate: only speech moves the gains and counts in the loudness, as in WebRTC's AGC2 and dialogue-gated
/// loudness (Netflix, Dolby). LU and LUFS.
const OVER_NOISE: f64 = 10.0;
const GATE: f64 = -75.0;
/// The noise is not raised above this, LUFS (WebRTC's AGC2 caps it so too).
const NOISE_OUT: f64 = -45.0;
/// The noise is the quietest block of the last 5 s (minimum statistics): speech pauses within that.
const NOISE_BLOCKS: usize = 25;
/// The least gain: a voice that comes too loud is brought down, dB.
const LEAST: f64 = -12.0;
/// The AGC's steps per block of speech: 4 dB a second up, so a person who walked away from a speakerphone is back
/// in a few seconds, 6 down; slower, and it would lag, faster, and it would pump.
const UP: f64 = 0.8;
const DOWN: f64 = 1.2;
/// The compressor: above the threshold (dBFS, after the AGC), 2:1 with a soft knee: speech's syllables evened a
/// little, not squashed (the phone and the codec have compressed it already).
const THRESHOLD: f64 = -16.0;
const RATIO: f64 = 2.0;
const KNEE: f64 = 6.0;
const ATTACK: Duration = Duration::from_millis(5);
const RELEASE: Duration = Duration::from_millis(120);
/// The limiter: it looks this far ahead and lets go this fast.
const LOOK: Duration = Duration::from_millis(3);
const LET_GO: Duration = Duration::from_millis(60);
/// A block: 200 ms, about a syllable, so speech and pauses part.
pub const BLOCK: Duration = Duration::from_millis(200);
/// Blocks of speech in the loudness window: 3 s of speech.
const WINDOW: usize = 15;
/// The rate the K-weighting's coefficients are for, and the chain runs at.
pub const RATE: u32 = 48000;

/// A biquad, direct form I.
#[derive(Clone, Copy, Default)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    x: [f64; 2],
    y: [f64; 2],
}

impl Biquad {
    fn new(b: [f64; 3], a: [f64; 2]) -> Biquad {
        Biquad {
            b,
            a,
            ..Default::default()
        }
    }

    fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1]
            - self.a[0] * self.y[0]
            - self.a[1] * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

/// BS.1770 loudness over blocks: K-weighted mean squares.
struct Meter {
    shelf: Biquad,
    high: Biquad,
    n: usize,
    sum: f64,
    blocks: VecDeque<f64>,
}

impl Meter {
    fn new() -> Meter {
        Meter {
            // BS.1770-4's two stages at 48 kHz: the head's shelf, then the high-pass.
            shelf: Biquad::new(
                [
                    1.535_124_859_586_97,
                    -2.691_696_189_406_38,
                    1.198_392_810_852_85,
                ],
                [-1.690_659_293_182_41, 0.732_480_774_215_85],
            ),
            high: Biquad::new(
                [1.0, -2.0, 1.0],
                [-1.990_047_454_833_98, 0.990_072_250_366_21],
            ),
            n: 0,
            sum: 0.0,
            blocks: VecDeque::new(),
        }
    }

    /// One sample; the block's loudness when it is whole.
    fn add(&mut self, x: f64) -> Option<f64> {
        let k = self.high.run(self.shelf.run(x));
        self.sum += k * k;
        self.n += 1;
        if self.n < per_block() {
            return None;
        }
        let ms = self.sum / self.n as f64;
        (self.n, self.sum) = (0, 0.0);
        Some(lufs(ms))
    }

    /// A block that counts (speech) into the window.
    fn keep(&mut self, l: f64) {
        self.blocks.push_back(10f64.powf((l + 0.691) / 10.0));
        if self.blocks.len() > WINDOW {
            self.blocks.pop_front();
        }
    }

    fn loudness(&self) -> Option<f64> {
        (!self.blocks.is_empty())
            .then(|| lufs(self.blocks.iter().sum::<f64>() / self.blocks.len() as f64))
    }
}

fn per_block() -> usize {
    (RATE as f64 * BLOCK.as_secs_f64()) as usize
}

fn lufs(ms: f64) -> f64 {
    -0.691 + 10.0 * ms.max(1e-12).log10()
}

fn db(v: f64) -> f64 {
    20.0 * v.max(1e-9).log10()
}

fn amp(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// A one-pole smoothing coefficient for a time.
fn coef(t: Duration) -> f64 {
    (-1.0 / (t.as_secs_f64() * RATE as f64)).exp()
}

/// The chain: AGC, compressor, limiter. Mono samples at [`RATE`].
pub struct Chain {
    /// What came in and what goes out, for the AGC.
    input: Meter,
    output: Meter,
    /// The AGC's gain, dB.
    pub agc: f64,
    /// The compressor's level follower, dB.
    env: f64,
    /// The limiter: the samples held back, and its gain.
    held: VecDeque<f64>,
    lim: f64,
    /// The line's noise: its quietest block lately, LUFS, and the blocks it is of.
    floor: f64,
    recent: VecDeque<f64>,
    /// Whether the input's last block was speech.
    speech: bool,
    /// For the log: the most the limiter took, dB.
    pub limited: f64,
}

impl Default for Chain {
    fn default() -> Chain {
        Chain::new()
    }
}

impl Chain {
    pub fn new() -> Chain {
        Chain {
            input: Meter::new(),
            output: Meter::new(),
            agc: 0.0,
            env: -120.0,
            held: VecDeque::new(),
            lim: 1.0,
            floor: -70.0,
            recent: VecDeque::new(),
            speech: false,
            limited: 0.0,
        }
    }

    fn compress(&mut self, x: f64) -> f64 {
        let level = db(x.abs());
        let c = if level > self.env {
            coef(ATTACK)
        } else {
            coef(RELEASE)
        };
        self.env = level + c * (self.env - level);
        // Soft knee around the threshold.
        let over = self.env - THRESHOLD;
        let cut = if over <= -KNEE / 2.0 {
            0.0
        } else if over >= KNEE / 2.0 {
            over * (1.0 - 1.0 / RATIO)
        } else {
            (1.0 - 1.0 / RATIO) * (over + KNEE / 2.0).powi(2) / (2.0 * KNEE)
        };
        x * amp(-cut)
    }

    fn limit(&mut self, x: f64) -> f64 {
        let look = (LOOK.as_secs_f64() * RATE as f64) as usize;
        self.held.push_back(x);
        // The gain that keeps the loudest sample ahead under the ceiling, reached before it comes out.
        let top = self.held.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        let need = (amp(CEILING) / top.max(1e-9)).min(1.0);
        self.lim = if need < self.lim {
            need
        } else {
            need + coef(LET_GO) * (self.lim - need)
        };
        self.limited = self.limited.max(-db(self.lim));
        if self.held.len() <= look {
            return 0.0;
        }
        let out = self.held.pop_front().unwrap_or(0.0) * self.lim;
        out.clamp(-amp(CEILING), amp(CEILING))
    }

    /// Works on `samples` in place.
    pub fn run(&mut self, samples: &mut [f32]) {
        for s in samples.iter_mut() {
            let x = *s as f64;
            if let Some(l) = self.input.add(x) {
                self.recent.push_back(l);
                if self.recent.len() > NOISE_BLOCKS {
                    self.recent.pop_front();
                }
                self.floor = self.recent.iter().copied().fold(f64::INFINITY, f64::min);
                self.speech = l > GATE && l > self.floor + OVER_NOISE;
            }
            let c = self.compress(x * amp(self.agc));
            let y = self.limit(c);
            if let Some(l) = self.output.add(y) {
                if self.speech {
                    // Toward the target by the speech's loudness as it goes out.
                    self.output.keep(l);
                    let want = TARGET - self.output.loudness().unwrap_or(TARGET);
                    self.agc += want.clamp(-DOWN, UP);
                }
                // The noise not raised over NOISE_OUT, in speech and out of it.
                let most = if self.floor < -90.0 {
                    MOST
                } else {
                    (NOISE_OUT - self.floor).clamp(0.0, MOST)
                };
                self.agc = self.agc.clamp(LEAST, most);
            }
            *s = y as f32;
        }
    }
}

async fn pactl(args: &[&str]) -> Option<String> {
    let o = tokio::time::timeout(
        Duration::from_secs(3),
        // Its listings are read: in English whatever the desktop's language ("Вход аудиоприёмника №…" otherwise,
        // and the call's stream was never found).
        tokio::process::Command::new("pactl")
            .env("LC_ALL", "C")
            .args(args)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// The call's stream, `bluez_input.<address>.0`, in `pactl list sink-inputs`: its index. `address`: the phone's,
/// with `_` or `:`; None: the only such stream there is.
pub fn stream_index(list: &str, address: Option<&str>) -> Option<u32> {
    let want = address.map(|a| format!("bluez_input.{}.0", a.replace(':', "_").to_uppercase()));
    let mut found = Vec::new();
    let mut index = None;
    for l in list.lines() {
        if let Some(i) = l.strip_prefix("Sink Input #") {
            index = i.trim().parse::<u32>().ok();
        } else if let Some(v) = l.trim().strip_prefix("node.name = ") {
            let name = v.trim_matches('"');
            let is_call = name.starts_with("bluez_input.")
                && name.ends_with(".0")
                && name.len() == "bluez_input.".len() + 17 + 2;
            if let (true, Some(i)) = (is_call, index) {
                found.push((i, name.to_string()));
            }
        }
    }
    match &want {
        Some(w) => found.into_iter().find(|(_, n)| n == w).map(|(i, _)| i),
        None => match found.as_slice() {
            [(i, _)] => Some(*i),
            _ => None,
        },
    }
}

const SINK: &str = "luch_call";

/// For as long as `stop` is not sent nor dropped, keeps the voice of the call of the phone at `address` (its
/// Bluetooth address; None: the only call stream there is) at [`TARGET`]. Waits up to 10 s for the call's stream:
/// a call whose voice stays on the phone has none, and this ends. Needs pactl (pipewire-pulse) and GStreamer's
/// pulsesrc and pulsesink; without them the voice plays as it comes.
pub async fn keep(address: Option<String>, mut stop: tokio::sync::oneshot::Receiver<()>) {
    let mut index = None;
    for _ in 0..20 {
        if let Some(list) = pactl(&["list", "sink-inputs"]).await {
            index = stream_index(&list, address.as_deref());
        }
        if index.is_some() {
            break;
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            _ = &mut stop => return,
        }
    }
    let Some(index) = index else {
        let names = pactl(&["list", "sink-inputs"]).await.unwrap_or_default();
        let names: Vec<&str> = names
            .lines()
            .filter_map(|l| l.trim().strip_prefix("node.name = "))
            .collect();
        eprintln!(
            "[luchd] calls: the call's voice plays as it comes: no stream of its own in 10 s (address {address:?}, \
             streams {names:?})"
        );
        return;
    };
    eprintln!("[luchd] calls: the call's voice, stream #{index}, to -14 LUFS");
    let Some(module) = pactl(&[
        "load-module",
        "module-null-sink",
        &format!("sink_name={SINK}"),
        "sink_properties=device.description=Luch-call-internal",
    ])
    .await
    else {
        eprintln!("[luchd] calls: the call's voice plays as it comes (no null sink)");
        return;
    };
    let module = module.trim().to_string();
    let moved = pactl(&["move-sink-input", &index.to_string(), SINK])
        .await
        .is_some();
    let worked = if moved {
        run(&mut stop).await
    } else {
        Err("the call's stream could not be moved".into())
    };
    // The null sink goes, and the call's stream with it back to where it played (pipewire-pulse moves it).
    let _ = pactl(&["unload-module", &module]).await;
    match worked {
        Ok((agc, limited)) => eprintln!(
            "[luchd] calls: the call's voice was kept at {TARGET} LUFS: raised by up to {agc:.0} dB, its peaks limited by up to {limited:.0} dB"
        ),
        Err(e) => eprintln!("[luchd] calls: the call's voice plays as it comes ({e})"),
    }
}

/// The two pipelines and the chain between them, until `stop`. The most the AGC raised and the limiter took.
async fn run(stop: &mut tokio::sync::oneshot::Receiver<()>) -> Result<(f64, f64), String> {
    use gstreamer as gst;
    use gstreamer::prelude::*;
    use gstreamer_app as gst_app;
    gst::init().map_err(|e| format!("GStreamer: {e}"))?;
    let caps = format!("audio/x-raw,format=F32LE,channels=1,rate={RATE},layout=interleaved");
    let input = gst::parse::launch(&format!(
        "pulsesrc device={SINK}.monitor buffer-time=20000 latency-time=10000 ! audioconvert ! audioresample ! \
         {caps} ! appsink name=in sync=false max-buffers=20 drop=true"
    ))
    .map_err(|_| "no pulsesrc")?;
    let output = gst::parse::launch(&format!(
        "appsrc name=out format=time is-live=true do-timestamp=true caps={caps} ! audioconvert ! \
         pulsesink client-name=Luch buffer-time=40000 latency-time=10000 \
         stream-properties=\"props,media.role=phone,media.name=Call,application.name=Luch\""
    ))
    .map_err(|_| "no pulsesink")?;
    let sink = input
        .downcast_ref::<gst::Bin>()
        .and_then(|b| b.by_name("in"))
        .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
        .ok_or("no appsink")?;
    let src = output
        .downcast_ref::<gst::Bin>()
        .and_then(|b| b.by_name("out"))
        .and_then(|e| e.downcast::<gst_app::AppSrc>().ok())
        .ok_or("no appsrc")?;
    output
        .set_state(gst::State::Playing)
        .map_err(|_| "the output would not start")?;
    input
        .set_state(gst::State::Playing)
        .map_err(|_| "the input would not start")?;
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<f32>>(16);
    let puller = std::thread::spawn(move || {
        while let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_seconds(3)) {
            let Some(buf) = sample.buffer() else { continue };
            let Ok(map) = buf.map_readable() else {
                continue;
            };
            let s: Vec<f32> = map
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_le_bytes(*b))
                .collect();
            if tx.blocking_send(s).is_err() {
                break;
            }
        }
    });
    let mut chain = Chain::new();
    let mut most = 0.0f64;
    loop {
        tokio::select! {
            got = rx.recv() => {
                let Some(mut s) = got else { break };
                chain.run(&mut s);
                most = most.max(chain.agc);
                let bytes: Vec<u8> = s.iter().flat_map(|v| v.to_le_bytes()).collect();
                if src.push_buffer(gst::Buffer::from_slice(bytes)).is_err() {
                    break;
                }
            }
            _ = &mut *stop => break,
        }
    }
    let _ = input.set_state(gst::State::Null);
    let _ = output.set_state(gst::State::Null);
    drop(rx);
    let _ = puller.join();
    Ok((most, chain.limited))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Speech as a phone gives it, roughly: bursts of noise in syllables of 200 ms with pauses, loud clicks, a
    /// crest of about 20 dB, at `level` (the bursts' RMS, dBFS).
    fn speech(secs: f64, level: f64, seed: u32) -> Vec<f32> {
        let n = (RATE as f64 * secs) as usize;
        let mut s = vec![0f32; n];
        let mut r = seed;
        let mut rnd = || {
            r = r.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (r >> 8) as f64 / (1u32 << 24) as f64 - 0.5
        };
        let rms = amp(level) * 12f64.sqrt();
        for (i, v) in s.iter_mut().enumerate() {
            let t = i as f64 / RATE as f64;
            let syllable = (t * 5.0).fract() < 0.6 && (t * 0.5).fract() < 0.85;
            let shape = (std::f64::consts::PI * (t * 5.0).fract() / 0.6)
                .sin()
                .max(0.0);
            // The line's noise under it all, 40 dB below the voice (after the phone's noise suppression).
            let noise = rnd() * amp(level - 40.0) * 12f64.sqrt();
            *v = if syllable {
                (rnd() * rms * shape * 1.4 + noise) as f32
            } else {
                noise as f32
            };
            if syllable && i % 9600 == 4877 {
                *v = amp(level + 20.0).min(0.99) as f32;
            }
        }
        s
    }

    fn after(chain: &mut Chain, mut s: Vec<f32>) -> Vec<f32> {
        for c in s.chunks_mut(480) {
            chain.run(c);
        }
        s
    }

    fn loudness(s: &[f32]) -> f64 {
        // BS.1770's integrated loudness (blocks not overlapped): first every block above the absolute gate.
        let mut m = Meter::new();
        let mut all = Vec::new();
        for v in s {
            if let Some(l) = m.add(*v as f64).filter(|l| *l > -70.0) {
                all.push(10f64.powf((l + 0.691) / 10.0));
            }
        }
        // And the relative gate, 10 LU under what the absolute one let through: BS.1770's integrated loudness,
        // which YouTube's −14 is.
        let first = lufs(all.iter().sum::<f64>() / all.len() as f64);
        let kept: Vec<f64> = all
            .into_iter()
            .filter(|ms| lufs(*ms) > first - 10.0)
            .collect();
        lufs(kept.iter().sum::<f64>() / kept.len() as f64)
    }

    fn peak(s: &[f32]) -> f64 {
        db(s.iter().fold(0f32, |m, v| m.max(v.abs())) as f64)
    }

    /// The Pixel's call: −37 dBFS, peaks 20 dB above. Out at −14 LUFS within a dB and a half, no sample over the
    /// ceiling: where a plain gain stopped at −20.6.
    #[test]
    fn a_quiet_phone_voice_comes_out_at_the_target_and_never_over_the_ceiling() {
        let mut c = Chain::new();
        after(&mut c, speech(15.0, -37.0, 7));
        let out = after(&mut c, speech(6.0, -37.0, 9));
        let l = loudness(&out);
        assert!((l - TARGET).abs() < 1.5, "{l}");
        assert!(peak(&out) <= CEILING + 1e-6, "{}", peak(&out));
    }

    /// A voice already loud is not raised before the compressor, comes out at the target too, and its peaks are held.
    #[test]
    fn a_loud_voice_is_not_raised_and_its_peaks_are_held() {
        let mut c = Chain::new();
        after(&mut c, speech(15.0, -10.0, 3));
        let out = after(&mut c, speech(6.0, -10.0, 4));
        assert!(c.agc < 3.0, "{}", c.agc);
        let l = loudness(&out);
        assert!((l - TARGET).abs() < 1.5, "{l}");
        assert!(peak(&out) <= CEILING + 1e-6);
    }

    /// The person walks away from the speakerphone: 18 dB quieter. In 6 s the voice is at the target again.
    #[test]
    fn a_voice_gone_far_from_the_phone_is_brought_back() {
        let mut c = Chain::new();
        after(&mut c, speech(15.0, -37.0, 7));
        after(&mut c, speech(6.0, -55.0, 8));
        let out = after(&mut c, speech(6.0, -55.0, 9));
        let l = loudness(&out);
        assert!((l - TARGET).abs() < 2.0, "{l}");
    }

    /// The pauses: the gain a voice earned stays, and silence stays silence.
    #[test]
    fn a_pause_holds_the_gain_and_stays_quiet() {
        let mut c = Chain::new();
        after(&mut c, speech(15.0, -37.0, 5));
        let had = c.agc;
        let out = after(&mut c, vec![0.0; RATE as usize * 3]);
        assert_eq!(c.agc, had);
        assert!(out.iter().skip(RATE as usize / 10).all(|v| *v == 0.0));
        // And the line's noise (the speech's, 40 dB under it) in a long pause is not raised over NOISE_OUT.
        after(&mut c, speech(6.0, -37.0, 6));
        let mut r = 1u32;
        let hiss: Vec<f32> = (0..RATE * 3)
            .map(|_| {
                r = r.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (((r >> 8) as f64 / (1u32 << 24) as f64 - 0.5) * amp(-77.0) * 12f64.sqrt()) as f32
            })
            .collect();
        let out = after(&mut c, hiss);
        assert!(
            loudness(&out[RATE as usize..]) < NOISE_OUT + 1.0,
            "{}",
            loudness(&out[RATE as usize..])
        );
    }

    /// A full-scale 1 kHz sine is BS.1770's −3.01 LUFS.
    #[test]
    fn the_meter_is_bs1770() {
        let s: Vec<f32> = (0..RATE * 3)
            .map(|i| (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / RATE as f64).sin() as f32)
            .collect();
        assert!((loudness(&s) - (-3.01)).abs() < 0.1, "{}", loudness(&s));
    }

    #[test]
    fn the_calls_stream_is_found_by_the_phones_address() {
        let list = "\
Sink Input #115
\tProperties:
\t\tnode.name = \"Convey\"
Sink Input #131
\tProperties:
\t\tnode.name = \"bluez_input.64_9D_38_BE_B7_AE.0\"
Sink Input #140
\tProperties:
\t\tnode.name = \"Google Chrome\"
";
        assert_eq!(stream_index(list, Some("64:9D:38:BE:B7:AE")), Some(131));
        assert_eq!(stream_index(list, Some("64_9d_38_be_b7_ae")), Some(131));
        assert_eq!(stream_index(list, None), Some(131));
        assert_eq!(stream_index(list, Some("11:22:33:44:55:66")), None);
        assert_eq!(stream_index("", None), None);
    }
}
