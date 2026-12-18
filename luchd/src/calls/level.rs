//! The far end's voice in a call over Bluetooth hands-free, brought to a common loudness: a phone call comes 10 to
//! 15 dB under music (measured with a Pixel: −37 dBFS RMS, peaks −16), as speech on a network is kept with room.
//! As a car or a headset does, luchd raises it: the loudness of the last 3 s by ITU-R BS.1770 (K-weighted, LUFS)
//! is brought to [`TARGET`] (YouTube's −14 LUFS) by the call's own stream volume in PipeWire, never so far that a
//! peak of those 3 s goes over [`CEILING`], never while it is quiet (no noise is pulled up), and never down below
//! as it came. Up slowly, down at once. The person's own volume stays theirs: this is the call's stream only.

use std::{collections::VecDeque, time::Duration};

/// The loudness aimed at, LUFS.
pub const TARGET: f64 = -14.0;
/// No peak goes above this, dBFS.
pub const CEILING: f64 = -1.0;
/// The most it raises, dB.
pub const MOST: f64 = 24.0;
/// Below this a block is quiet (a pause, the line's noise): it moves nothing. LUFS.
const QUIET: f64 = -50.0;
/// How fast it raises, dB per block.
const UP: f64 = 1.5;
/// A block: BS.1770's 400 ms would do; 500 ms makes the steps even.
pub const BLOCK: Duration = Duration::from_millis(500);
/// Blocks in the window: 3 s, BS.1770's short-term loudness.
const WINDOW: usize = 6;
/// The rate the K-weighting's coefficients are for.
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

/// What it measured and what the gain should be now.
pub struct Leveler {
    shelf: Biquad,
    high: Biquad,
    /// Of the block being filled: samples, the sum of the K-weighted squares, the highest |sample|.
    n: usize,
    sum: f64,
    peak: f64,
    /// The last blocks, as they came in before the gain: mean square and peak.
    blocks: VecDeque<(f64, f64)>,
    /// The gain now, dB.
    pub gain: f64,
}

impl Default for Leveler {
    fn default() -> Leveler {
        Leveler::new()
    }
}

fn db(v: f64) -> f64 {
    20.0 * v.max(1e-9).log10()
}

impl Leveler {
    pub fn new() -> Leveler {
        Leveler {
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
            peak: 0.0,
            blocks: VecDeque::new(),
            gain: 0.0,
        }
    }

    /// The loudness of the window as it came, LUFS (None until a block is in).
    pub fn loudness(&self) -> Option<f64> {
        if self.blocks.is_empty() {
            return None;
        }
        let ms = self.blocks.iter().map(|b| b.0).sum::<f64>() / self.blocks.len() as f64;
        Some(-0.691 + 10.0 * ms.max(1e-12).log10())
    }

    /// Samples of the voice as recorded, mono at [`RATE`], -1..1, recorded *after* the gain then in force (the
    /// stream's volume is in what PipeWire gives): taken back out here. The new gain, dB, after each whole block
    /// that moved it by half a decibel or more.
    pub fn push(&mut self, samples: &[f32]) -> Option<f64> {
        let undo = 10f64.powf(-self.gain / 20.0);
        let per_block = (RATE as f64 * BLOCK.as_secs_f64()) as usize;
        let mut moved = None;
        for &s in samples {
            let x = s as f64 * undo;
            let k = self.high.run(self.shelf.run(x));
            self.sum += k * k;
            self.peak = self.peak.max(x.abs());
            self.n += 1;
            if self.n == per_block {
                self.blocks.push_back((self.sum / self.n as f64, self.peak));
                if self.blocks.len() > WINDOW {
                    self.blocks.pop_front();
                }
                (self.n, self.sum, self.peak) = (0, 0.0, 0.0);
                let before = self.gain;
                self.step();
                if (self.gain - before).abs() >= 0.5 || (self.gain == 0.0 && before != 0.0) {
                    moved = Some(self.gain);
                }
            }
        }
        moved
    }

    fn step(&mut self) {
        let Some(last) = self.blocks.back() else {
            return;
        };
        // A quiet block holds the gain: pauses are not pulled up.
        if -0.691 + 10.0 * last.0.max(1e-12).log10() < QUIET {
            return;
        }
        let loud = self.loudness().unwrap_or(QUIET);
        let peak = self.blocks.iter().map(|b| b.1).fold(0.0, f64::max);
        let want = (TARGET - loud).min(CEILING - db(peak)).clamp(0.0, MOST);
        self.gain = if want > self.gain {
            (self.gain + UP).min(want)
        } else {
            want
        };
    }
}

/// wpctl's volume for a gain: it takes the cube root of the amplitude.
pub fn wpctl_volume(gain_db: f64) -> f64 {
    10f64.powf(gain_db / 60.0)
}

/// The call's stream node, `bluez_input.<address>.0`, in `wpctl status`: its id. `address`: the phone's, with
/// `_` or `:`; None: the only such node there is.
pub fn node_id(status: &str, address: Option<&str>) -> Option<(u32, String)> {
    let want = address.map(|a| format!("bluez_input.{}.0", a.replace(':', "_").to_uppercase()));
    let found: Vec<(u32, String)> = status
        .lines()
        .filter_map(|l| {
            let t = l.trim_start_matches(|c: char| !c.is_ascii_digit());
            let (id, rest) = t.split_once(". ")?;
            let name = rest.split_whitespace().next()?;
            let id: u32 = id.trim().parse().ok()?;
            let is_call = name.starts_with("bluez_input.")
                && name.ends_with(".0")
                && name.len() == "bluez_input.".len() + 17 + 2;
            is_call.then(|| (id, name.to_string()))
        })
        .collect();
    match &want {
        Some(w) => found.into_iter().find(|(_, n)| n == w),
        None => match found.as_slice() {
            [one] => Some(one.clone()),
            _ => None,
        },
    }
}

async fn wpctl(args: &[&str]) -> Option<String> {
    let o = tokio::time::timeout(
        Duration::from_secs(3),
        tokio::process::Command::new("wpctl").args(args).output(),
    )
    .await
    .ok()?
    .ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// For as long as `stop` is not sent nor dropped, keeps the voice of the call of the phone at `address` (its
/// Bluetooth address; None: the only call node there is) at [`TARGET`]. Waits up to 10 s for the call's node: a
/// call whose voice stays on the phone has none, and this ends. Needs wpctl and GStreamer's pipewiresrc; without
/// them the voice stays as it comes.
pub async fn keep(address: Option<String>, mut stop: tokio::sync::oneshot::Receiver<()>) {
    use gstreamer as gst;
    use gstreamer::prelude::*;
    use gstreamer_app as gst_app;
    let mut node = None;
    for _ in 0..20 {
        if let Some(status) = wpctl(&["status"]).await {
            node = node_id(&status, address.as_deref());
        }
        if node.is_some() {
            break;
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            _ = &mut stop => return,
        }
    }
    let Some((id, name)) = node else { return };
    if gst::init().is_err() {
        return;
    }
    let desc = format!(
        "pipewiresrc target-object={name} ! audioconvert ! audioresample ! \
         audio/x-raw,format=F32LE,channels=1,rate={RATE} ! appsink name=out sync=false max-buffers=50 drop=true"
    );
    let Ok(pipeline) = gst::parse::launch(&desc) else {
        eprintln!("[luchd] calls: the call's voice is left as it comes (no pipewiresrc)");
        return;
    };
    let Some(sink) = pipeline
        .downcast_ref::<gst::Bin>()
        .and_then(|b| b.by_name("out"))
        .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
    else {
        return;
    };
    if pipeline.set_state(gst::State::Playing).is_err() {
        return;
    }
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
    let mut l = Leveler::new();
    let mut most = 0.0f64;
    let id = id.to_string();
    loop {
        tokio::select! {
            got = rx.recv() => {
                let Some(s) = got else { break };
                if let Some(g) = l.push(&s) {
                    most = most.max(g);
                    let v = format!("{:.3}", wpctl_volume(g));
                    if wpctl(&["set-volume", &id, &v]).await.is_none() {
                        break;
                    }
                }
            }
            _ = &mut stop => break,
        }
    }
    let _ = pipeline.set_state(gst::State::Null);
    drop(rx);
    let _ = puller.join();
    if most > 0.0 {
        eprintln!(
            "[luchd] calls: the call's voice was raised by up to {most:.0} dB, to {TARGET} LUFS"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1 kHz tone of `amp` for `secs`, with what each block said.
    fn tone(l: &mut Leveler, amp: f64, secs: f64) -> Vec<f64> {
        let n = (RATE as f64 * secs) as usize;
        let mut out = Vec::new();
        // Fed in 10 ms pieces, recorded after the gain in force, as PipeWire gives it.
        for chunk in (0..n).collect::<Vec<_>>().chunks(480) {
            let g = 10f64.powf(l.gain / 20.0);
            let s: Vec<f32> = chunk
                .iter()
                .map(|i| {
                    (amp * g
                        * (2.0 * std::f64::consts::PI * 1000.0 * *i as f64 / RATE as f64).sin())
                        as f32
                })
                .collect();
            if let Some(v) = l.push(&s) {
                out.push(v);
            }
        }
        out
    }

    /// A tone is −0.691 + 10·log10(its K-weighted mean square): BS.1770's −3.01 LUFS for a full-scale 1 kHz sine.
    #[test]
    fn a_tone_measures_as_bs1770_says() {
        let mut l = Leveler::new();
        // A full-scale 1 kHz sine is −3.01 LUFS; one of peak 0.01 (−40 dBFS) is −43.0.
        tone(&mut l, 0.01, 3.0);
        let got = l.loudness().unwrap();
        assert!((got - (-43.0)).abs() < 0.3, "{got}");
    }

    /// A call as quiet as the Pixel's is raised to the target in steps, and a loud one is left as it came.
    #[test]
    fn a_quiet_voice_is_raised_slowly_to_the_target_and_a_loud_one_is_not_touched() {
        let mut l = Leveler::new();
        // A tone whose peak is −26 dBFS: −29.0 LUFS, 15 dB to go, and 25 dB to the ceiling.
        let steps = tone(&mut l, 0.05, 8.0);
        assert!(steps.len() >= 5, "{steps:?}");
        assert!(steps.windows(2).all(|w| w[1] - w[0] <= UP + 1e-9));
        assert!((l.gain - 15.0).abs() < 0.3, "{}", l.gain);
        let mut loud = Leveler::new();
        tone(&mut loud, 0.5, 4.0);
        assert_eq!(loud.gain, 0.0);
    }

    /// The peaks bound it: a voice with peaks of −6 dBFS is raised by 5 dB at most, whatever its loudness.
    #[test]
    fn no_peak_goes_over_the_ceiling() {
        let mut l = Leveler::new();
        let n = RATE as usize * 6;
        // Mostly quiet speech-like noise with a click of 0.5 every half second.
        let mut s = vec![0f32; n];
        let mut seed = 1u32;
        for (i, v) in s.iter_mut().enumerate() {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *v = ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.02;
            if i % 24000 == 100 {
                *v = 0.5;
            }
        }
        for c in s.chunks(480) {
            let g = 10f32.powf(l.gain as f32 / 20.0);
            let c: Vec<f32> = c.iter().map(|x| x * g).collect();
            l.push(&c);
        }
        assert!(l.gain <= CEILING - db(0.5) + 1e-9, "{}", l.gain);
        assert!(l.gain > 4.0, "{}", l.gain);
    }

    /// Silence moves nothing: the gain a voice earned stays through a pause.
    #[test]
    fn a_pause_holds_the_gain() {
        let mut l = Leveler::new();
        tone(&mut l, 0.05, 8.0);
        let had = l.gain;
        tone(&mut l, 0.0, 3.0);
        assert_eq!(l.gain, had);
    }

    #[test]
    fn wpctl_takes_the_cube_root() {
        assert!((wpctl_volume(0.0) - 1.0).abs() < 1e-12);
        // 1.5 in wpctl, as tried by hand on the laptop, is about +10.6 dB.
        assert!((wpctl_volume(10.566) - 1.5).abs() < 1e-3);
    }

    #[test]
    fn the_calls_node_is_found_by_the_phones_address() {
        let status = "\
 ├─ Streams:
 │      64. GNOME Settings
 │      73. bluez_output.64_9D_38_BE_B7_AE.1
 │      74. bluez_input.64_9D_38_BE_B7_AE.0
 │      80. bluez_input.E4:58:BC:41:30:A0
";
        let it = Some((74, "bluez_input.64_9D_38_BE_B7_AE.0".to_string()));
        assert_eq!(node_id(status, Some("64:9D:38:BE:B7:AE")), it);
        assert_eq!(node_id(status, Some("64_9d_38_be_b7_ae")), it);
        assert_eq!(node_id(status, None), it);
        assert_eq!(node_id(status, Some("11:22:33:44:55:66")), None);
        assert_eq!(node_id("", None), None);
    }
}
