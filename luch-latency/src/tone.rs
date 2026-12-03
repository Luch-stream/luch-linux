//! The sound path's proof of no crackle: a steady sine (997 Hz, a tone no frame length divides) goes through the
//! whole path, the receiver writes what it plays to a WAV, and this reads it back in 1 ms blocks. Each block is fitted
//! with the tone's sine: its amplitude, phase and what is left over. A clean path changes them only slowly (a clock
//! drift corrected by resampling moves the phase by thousandths of a radian a block); a dropped or doubled frame, a
//! click, an underrun or a hard skip moves them at once. A discontinuity is a block whose phase jumps more than
//! 0.05 rad from the trend, whose level dips more than 1 dB under the recent level, or whose leftover (anything not
//! the tone) rises above -30 dB of it. THD+N is the leftover after a notch at the tone, over the whole take.
//! See docs/audio.md.

use std::f64::consts::PI;

/// What a discontinuity was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Phase,
    Dip,
    Noise,
}

/// One discontinuity: where (seconds into the file), what, and how big (radians, dB or dB of leftover).
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub at_s: f64,
    pub kind: Kind,
    pub size: f64,
}

/// The thresholds and what to read.
#[derive(Debug, Clone)]
pub struct Options {
    pub freq: f64,
    /// Leftover the codec's own noise stays under, in dB below the tone.
    pub noise_db: f64,
    pub phase_rad: f64,
    pub dip_db: f64,
    /// Skipped after the tone first sounds: the receiver's start (its fade in, its buffer settling).
    pub settle_s: f64,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            freq: 997.0,
            noise_db: -30.0,
            phase_rad: 0.05,
            dip_db: 1.0,
            settle_s: 1.0,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    /// The seconds read, after the start and the settling.
    pub seconds: f64,
    pub events: Vec<Event>,
    /// THD+N over the take, in dB (negative: below the tone).
    pub thdn_db: f64,
    /// The tone's level, dB of full scale.
    pub level_dbfs: f64,
    /// The worst phase step from the trend and the deepest dip seen, events or not.
    pub worst_phase_rad: f64,
    pub worst_dip_db: f64,
}

impl Report {
    pub fn count(&self, k: Kind) -> usize {
        self.events.iter().filter(|e| e.kind == k).count()
    }

    pub fn summary(&self) -> String {
        format!(
            "{:.1} s: {} discontinuities ({} phase, {} dip, {} noise), worst phase step {:.3} rad, worst dip {:.2} dB, \
             THD+N {:.1} dB, level {:.1} dBFS",
            self.seconds,
            self.events.len(),
            self.count(Kind::Phase),
            self.count(Kind::Dip),
            self.count(Kind::Noise),
            self.worst_phase_rad,
            self.worst_dip_db,
            self.thdn_db,
            self.level_dbfs
        )
    }
}

/// A block's fit: amplitude, phase (of cos(ωn + φ), n counted from the file's start) and the RMS of what is left.
fn fit(x: &[f64], from: usize, w: f64) -> (f64, f64, f64) {
    let (mut cc, mut ss, mut cs, mut xc, mut xs) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (i, v) in x.iter().enumerate() {
        let a = w * (from + i) as f64;
        let (s, c) = a.sin_cos();
        cc += c * c;
        ss += s * s;
        cs += c * s;
        xc += v * c;
        xs += v * s;
    }
    let det = cc * ss - cs * cs;
    let a = (xc * ss - xs * cs) / det;
    let b = (xs * cc - xc * cs) / det;
    let mut e = 0.0;
    for (i, v) in x.iter().enumerate() {
        let t = w * (from + i) as f64;
        let r = v - a * t.cos() - b * t.sin();
        e += r * r;
    }
    (
        (a * a + b * b).sqrt(),
        (-b).atan2(a),
        (e / x.len() as f64).sqrt(),
    )
}

fn wrap(a: f64) -> f64 {
    (a + PI).rem_euclid(2.0 * PI) - PI
}

fn median(v: &[f64]) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    s[s.len() / 2]
}

/// Reads one channel of a take (samples in -1..1 at `rate`).
pub fn analyse(x: &[f64], rate: u32, o: &Options) -> Report {
    let peak = x.iter().fold(0f64, |m, v| m.max(v.abs()));
    let mut r = Report::default();
    if peak == 0.0 {
        return r;
    }
    let first = x.iter().position(|v| v.abs() > peak * 0.1).unwrap_or(0);
    let last = x.iter().rposition(|v| v.abs() > peak * 0.1).unwrap_or(0);
    let block = (rate / 1000) as usize;
    let start = first + (o.settle_s * rate as f64) as usize;
    // The end may be cut mid-fade (the session stopping): leave its last 20 ms out.
    let end = last.saturating_sub(rate as usize / 50);
    if end <= start + block * 4 {
        return r;
    }
    let w = 2.0 * PI * o.freq / rate as f64;
    let blocks: Vec<(f64, f64, f64)> = (start..end - block)
        .step_by(block)
        .map(|b| fit(&x[b..b + block], b, w))
        .collect();
    r.seconds = (blocks.len() * block) as f64 / rate as f64;
    let level = median(&blocks.iter().map(|b| b.0).collect::<Vec<_>>());
    r.level_dbfs = 20.0 * level.log10();

    // The trend: the median phase step and level of the clean blocks before.
    let mut steps: Vec<f64> = Vec::new();
    let mut levels: Vec<f64> = Vec::new();
    let mut last_event: Option<usize> = None;
    for k in 1..blocks.len() {
        let (amp, ph, res) = blocks[k];
        let step = wrap(ph - blocks[k - 1].1);
        let trend = if steps.is_empty() {
            step
        } else {
            median(&steps)
        };
        let reference = if levels.is_empty() {
            amp
        } else {
            median(&levels)
        };
        let jump = wrap(step - trend).abs();
        let dip = 20.0 * (amp / reference).log10();
        let noise = 20.0 * (res / amp.max(1e-9)).log10();
        r.worst_phase_rad = r.worst_phase_rad.max(jump);
        r.worst_dip_db = r.worst_dip_db.min(dip);
        let kind = if dip < -o.dip_db {
            Some((Kind::Dip, dip))
        } else if jump > o.phase_rad {
            Some((Kind::Phase, jump))
        } else if noise > o.noise_db {
            Some((Kind::Noise, noise))
        } else {
            None
        };
        match kind {
            Some((kind, size)) => {
                // Blocks next to each other are one event.
                if last_event.is_none_or(|l| k > l + 3) {
                    r.events.push(Event {
                        at_s: (start + k * block) as f64 / rate as f64,
                        kind,
                        size,
                    });
                }
                last_event = Some(k);
            }
            None => {
                steps.push(step);
                levels.push(amp);
                if steps.len() > 32 {
                    steps.remove(0);
                }
                if levels.len() > 64 {
                    levels.remove(0);
                }
            }
        }
    }
    r.worst_dip_db = -r.worst_dip_db;
    r.thdn_db = thd_n(&x[start..end], rate, o.freq);
    r
}

/// THD+N: the RMS of what a notch at `freq` (and a 20 Hz high-pass) leaves, against the RMS of the whole, in dB.
pub fn thd_n(x: &[f64], rate: u32, freq: f64) -> f64 {
    let notch = Biquad::notch(rate as f64, freq, 1.0);
    let hp = Biquad::highpass(rate as f64, 20.0);
    let (mut n, mut h) = (notch, hp);
    let skip = rate as usize / 10; // the filters' own start
    let (mut rest, mut all) = (0.0, 0.0);
    for (i, &v) in x.iter().enumerate() {
        let y = n.run(h.run(v));
        if i >= skip {
            rest += y * y;
            all += v * v;
        }
    }
    if all == 0.0 {
        return 0.0;
    }
    10.0 * (rest / all).max(1e-20).log10()
}

/// An RBJ biquad.
#[derive(Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    fn new(b: [f64; 3], a0: f64, a: [f64; 2]) -> Biquad {
        Biquad {
            b: b.map(|v| v / a0),
            a: a.map(|v| v / a0),
            z: [0.0; 2],
        }
    }

    fn notch(rate: f64, f: f64, q: f64) -> Biquad {
        let w = 2.0 * PI * f / rate;
        let alpha = w.sin() / (2.0 * q);
        let c = w.cos();
        Biquad::new([1.0, -2.0 * c, 1.0], 1.0 + alpha, [-2.0 * c, 1.0 - alpha])
    }

    fn highpass(rate: f64, f: f64) -> Biquad {
        let w = 2.0 * PI * f / rate;
        let alpha = w.sin() / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
        let c = w.cos();
        Biquad::new(
            [(1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0],
            1.0 + alpha,
            [-2.0 * c, 1.0 - alpha],
        )
    }

    fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// A WAV file's samples, one channel (the first), in -1..1: 16-bit PCM or 32-bit float.
pub fn read_wav(bytes: &[u8]) -> Result<(Vec<f64>, u32), String> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let (mut fmt, mut data) = (None, None);
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let len = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        let body = &bytes[at + 8..(at + 8 + len).min(bytes.len())];
        match id {
            b"fmt " => fmt = Some(body),
            b"data" => data = Some(body),
            _ => {}
        }
        at += 8 + len + (len & 1);
    }
    let (fmt, data) = (fmt.ok_or("no fmt chunk")?, data.ok_or("no data chunk")?);
    if fmt.len() < 16 {
        return Err("short fmt chunk".into());
    }
    let u16_at = |i: usize| u16::from_le_bytes([fmt[i], fmt[i + 1]]);
    let (format, channels, bits) = (u16_at(0), u16_at(2) as usize, u16_at(14));
    let rate = u32::from_le_bytes(fmt[4..8].try_into().unwrap());
    let x = match (format, bits) {
        (1, 16) => data
            .chunks_exact(2 * channels)
            .map(|f| i16::from_le_bytes([f[0], f[1]]) as f64 / 32768.0)
            .collect(),
        (3, 32) => data
            .chunks_exact(4 * channels)
            .map(|f| f32::from_le_bytes([f[0], f[1], f[2], f[3]]) as f64)
            .collect(),
        _ => return Err(format!("WAV format {format} with {bits} bits not read")),
    };
    Ok((x, rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn sine(n: usize) -> Vec<f64> {
        (0..n)
            .map(|i| 0.5 * (2.0 * PI * 997.0 * i as f64 / RATE as f64).sin())
            .collect()
    }

    fn run(x: &[f64]) -> Report {
        analyse(x, RATE, &Options::default())
    }

    #[test]
    fn a_clean_tone_has_no_discontinuity_and_a_low_thd_n() {
        let r = run(&sine(RATE as usize * 3));
        assert!(r.events.is_empty(), "{}", r.summary());
        assert!(r.thdn_db < -90.0, "{}", r.summary());
        assert!((r.seconds - 1.98).abs() < 0.05, "{}", r.summary());
    }

    #[test]
    fn a_dropped_frame_of_5_ms_is_a_phase_jump() {
        let mut x = sine(RATE as usize * 3);
        x.drain(96_000..96_240);
        let r = run(&x);
        assert_eq!(r.events.len(), 1, "{}", r.summary());
        assert!((r.events[0].at_s - 2.0).abs() < 0.01, "{:?}", r.events);
    }

    #[test]
    fn one_dropped_sample_is_found_but_not_when_it_is_spread_over_5_ms() {
        let mut x = sine(RATE as usize * 3);
        x.remove(96_000);
        assert_eq!(run(&x).events.len(), 1, "a sample dropped at once");
        // The same sample dropped by a crossfade over 240 samples to the stream one sample ahead.
        let s = sine(RATE as usize * 3 + 1);
        let mut y: Vec<f64> = s[..96_000].to_vec();
        for k in 0..240 {
            let g = k as f64 / 240.0;
            y.push((1.0 - g) * s[96_000 + k] + g * s[96_001 + k]);
        }
        y.extend_from_slice(&s[96_241..]);
        let r = run(&y);
        assert!(r.events.is_empty(), "{}", r.summary());
        assert!(r.worst_phase_rad < 0.04, "{}", r.summary());
    }

    #[test]
    fn a_gap_of_silence_a_dip_and_a_click_are_each_found() {
        let mut x = sine(RATE as usize * 4);
        for v in &mut x[96_000..96_240] {
            *v = 0.0;
        }
        for v in &mut x[120_000..120_200] {
            *v *= 0.8; // -1.9 dB
        }
        x[150_000] += 0.3;
        let r = run(&x);
        assert_eq!(r.events.len(), 3, "{:?}", r.events);
        assert_eq!(r.count(Kind::Dip), 2, "{:?}", r.events);
        assert_eq!(r.count(Kind::Noise), 1, "{:?}", r.events);
    }

    #[test]
    fn thd_n_sees_a_harmonic() {
        let x: Vec<f64> = sine(RATE as usize)
            .iter()
            .enumerate()
            .map(|(i, v)| v + 0.005 * (2.0 * PI * 2991.0 * i as f64 / RATE as f64).sin())
            .collect();
        let t = thd_n(&x, RATE, 997.0);
        assert!((t + 40.0).abs() < 1.5, "1 % third harmonic: {t}");
    }

    #[test]
    fn a_wav_reads_back() {
        let s: Vec<i16> = vec![0, 0, 16384, -16384];
        let mut w = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&[1, 0, 2, 0]);
        w.extend_from_slice(&RATE.to_le_bytes());
        w.extend_from_slice(&(RATE * 4).to_le_bytes());
        w.extend_from_slice(&[4, 0, 16, 0]);
        w.extend_from_slice(b"data");
        w.extend_from_slice(&8u32.to_le_bytes());
        for v in s {
            w.extend_from_slice(&v.to_le_bytes());
        }
        let (x, rate) = read_wav(&w).unwrap();
        assert_eq!(rate, RATE);
        assert_eq!(x, [0.0, 0.5]);
    }
}
