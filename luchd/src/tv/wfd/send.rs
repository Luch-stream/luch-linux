//! The stream to a Miracast sink: encoded pictures and PCM (as LPCM, or made AAC here) from the session's capture, muxed into MPEG-TS and sent as
//! RTP over UDP the moment they come, on the thread that made them (no queue, as for a Luch receiver).
//!
//! One clock times everything: the PCR is this process' monotonic clock, and each frame's capture time is put on it
//! once, at the first frame, so the PTS of picture and sound and the PCR all move together. A sink that honours PTS
//! shows a frame `lead` after its PCR; most sinks show pictures as they come and buffer a few frames, which is why the
//! session keeps its mode's frames a second (60, or 30 for a sink that offers more pixels at 30) coming (mirror.rs
//! repeats the last one on a still screen).
//!
//! The sender lives as long as the RTSP session: a capture started again behind it keeps the SSRC, the sequence
//! numbers and the continuity counters, so the sink sees one stream (Samsung ends a session whose stream starts over).

use std::{
    io,
    net::{SocketAddr, UdpSocket},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};

use serde_json::{json, Value};

use super::ts::{Mux, Rtp, VideoInfo, LPCM_BYTES, LPCM_SAMPLES, TS};
use crate::tv::cast_stream::aac;

/// At most this long between two PCRs (H.222.0 allows 100 ms, WFD sinks lose their clock beyond 40).
pub const PCR_EVERY_US: u64 = 30_000;
/// At most this long between two PAT/PMT (D.4.2: 100 ms).
pub const PSI_EVERY_US: u64 = 80_000;
/// A frame whose capture time is this far off the stream's clock means the capture started again: the clock is put
/// on it anew instead of sending PTS that are seconds away.
const JUMP_US: u64 = 2_000_000;
/// Sound whose time drifts this far from its sample count is put back on its capture time.
const AUDIO_SLIP_US: u64 = 40_000;
/// How long the sound must be late, without a moment in time, before it is put back in step with the stream.
const SOUND_LATE_FOR_US: u64 = 1_000_000;
/// The least lateness that counts as one, whatever the lead (µs): below it, it is the capture's own delay.
const SOUND_LATE_US: u64 = 60_000;
/// RTP packets sent back to back before a short pause, so that an IDR does not overflow the Wi-Fi queue.
const BURST: usize = 16;
const BURST_GAP: Duration = Duration::from_micros(250);

/// The numbers of a session's stream, for `Stats`.
#[derive(Default)]
pub struct Counters {
    pub frames: AtomicU64,
    pub idr: AtomicU64,
    pub bytes: AtomicU64,
    pub nulls: AtomicU64,
    pub audio_pes: AtomicU64,
    pub resyncs: AtomicU64,
    /// The sound that came from the capture (stereo samples), how many of them were not silence, and the loudest
    /// one: whether a silent TV was sent silence.
    pub samples: AtomicU64,
    pub loud: AtomicU64,
    pub peak: AtomicU64,
    /// The sound's times put anew on the capture's (`AUDIO_SLIP_US`).
    pub audio_slips: AtomicU64,
    /// The sound put back in step with the stream after its capture fell behind (`Sender::on_sound_clock`).
    pub sound_late: AtomicU64,
    /// Datagrams the socket refused.
    pub unsent: AtomicU64,
}

/// A sample louder than this is sound (of 32768: about -66 dB; a capture's dither is under it).
const SILENCE: u16 = 16;

/// What the stream needs to know of the session.
#[derive(Clone, Copy, Debug)]
pub struct Knobs {
    pub video: VideoInfo,
    pub audio: bool,
    /// The sound goes as AAC, not as LPCM.
    pub aac: bool,
    /// How far each PTS is ahead of the PCR (µs): the sink's buffer, for a sink that honours PTS.
    pub lead_us: u64,
    /// The least rate of the transport stream (kbit/s): a still screen is padded with null packets up to it.
    pub floor_kbps: u32,
}

struct State {
    mux: Mux,
    rtp: Rtp,
    /// Capture time + `offset` = our clock (µs since the sender opened, `Clock`).
    offset: Option<i64>,
    /// Added to the sound's times on our clock: how far its capture fell behind the picture's (µs).
    sound_shift: i64,
    /// Since when the sound's lateness is watched, and the least of it since.
    sound_lag: Option<(u64, i64)>,
    last_psi: Option<u64>,
    last_pcr: Option<u64>,
    /// The bytes sent since the last picture, and when that was: for the null padding.
    since_video: (u64, u64),
    /// PCM waiting to make a whole 10 ms PES, big-endian already.
    pcm: Vec<u8>,
    /// The sound's start on our clock (µs) and the samples sent since.
    audio: Option<(u64, u64)>,
    out: Vec<u8>,
    /// Makes the capture's PCM AAC (`Knobs::aac`).
    aac: Option<aac::Encoder>,
}

/// The stream's clock (the PCR's).
enum Clock {
    /// This process' monotonic clock since the sender opened.
    Since(Instant),
    /// A test's (`Sender::on_hand_clock`).
    #[cfg(test)]
    Hand(std::sync::Arc<AtomicU64>),
}

pub struct Sender {
    sock: UdpSocket,
    knobs: Knobs,
    clock: Clock,
    st: Mutex<State>,
    pub counters: Counters,
    /// The sink's PAUSE: nothing goes out until its PLAY.
    paused: AtomicBool,
    /// After a PLAY: pictures wait for the keyframe asked for, as the sink has nothing to predict them from.
    need_idr: AtomicBool,
}

impl Sender {
    /// The socket the stream goes out of, bound before the session is agreed on: its port is in the answer to SETUP.
    pub fn socket(local: std::net::IpAddr) -> io::Result<UdpSocket> {
        use socket2::{Domain, Protocol, Socket, Type};
        let at = SocketAddr::new(local, 0);
        let s = Socket::new(Domain::for_address(at), Type::DGRAM, Some(Protocol::UDP))?;
        if at.is_ipv4() {
            s.set_tos_v4(40 << 2)?; // CS5: Wi-Fi's video queue (WMM), as for a Luch receiver
        }
        s.set_send_buffer_size(1 << 20)?;
        s.bind(&at.into())?;
        Ok(s.into())
    }

    /// A sender to the sink's RTP port; the socket is connected, so a sink that is gone shows as a send error.
    pub fn open(sock: UdpSocket, to: SocketAddr, knobs: Knobs) -> io::Result<Sender> {
        sock.connect(to)?;
        let encoder = if knobs.aac {
            Some(aac::Encoder::new().map_err(io::Error::other)?)
        } else {
            None
        };
        Ok(Sender {
            sock,
            knobs,
            clock: Clock::Since(Instant::now()),
            st: Mutex::new(State {
                mux: if knobs.aac {
                    Mux::new(knobs.video, false).with_aac()
                } else {
                    Mux::new(knobs.video, knobs.audio)
                },
                rtp: Rtp {
                    ssrc: uuid::Uuid::new_v4().as_u128() as u32,
                    seq: uuid::Uuid::new_v4().as_u128() as u16,
                },
                offset: None,
                sound_shift: 0,
                sound_lag: None,
                last_psi: None,
                last_pcr: None,
                since_video: (0, 0),
                pcm: Vec::with_capacity(LPCM_BYTES * 2),
                audio: None,
                out: Vec::with_capacity(256 * 1024),
                aac: encoder,
            }),
            counters: Counters::default(),
            paused: AtomicBool::new(false),
            need_idr: AtomicBool::new(false),
        })
    }

    /// The sink paused the stream (RTSP PAUSE): the session stays, the media stops.
    pub fn pause(&self) {
        self.paused.store(true, Ordering::Relaxed);
    }

    /// The sink's PLAY after a PAUSE: the stream goes on from the next keyframe (the caller asks for one).
    pub fn resume(&self) {
        self.need_idr.store(true, Ordering::Relaxed);
        self.paused.store(false, Ordering::Relaxed);
    }

    /// The capture's PCM made AAC, one PES a frame, each stamped with its own first sample's time (a frame comes out
    /// about 43 ms after it: within the lead).
    fn encode(&self, st: &mut State, pcm_le: &[u8], pts_us: u64, now: u64) {
        // The stream's clock is set by when the PCM came, not by the older frames the encoder gives back; after a
        // jump the sound still in it belongs to the old clock.
        let was = st.offset.map(|o| o + st.sound_shift);
        self.on_sound_clock(st, pts_us, now);
        let Some(offset) = st.offset.map(|o| o + st.sound_shift) else {
            return;
        };
        if was.is_some_and(|w| w != offset) {
            st.aac = aac::Encoder::new().ok();
        }
        let Some(enc) = &mut st.aac else { return };
        let frames = enc.push(pcm_le, pts_us, Instant::now());
        for (f, pts, _) in &frames {
            // The first frame starts before the first sample (the encoder's priming): maybe before the clock too.
            let t = (*pts as i64 + offset + self.knobs.lead_us as i64).max(0) as u64;
            self.timing(st, now, false);
            st.mux.aac(f, t * 9 / 100, &mut st.out);
            self.counters.audio_pes.fetch_add(1, Ordering::Relaxed);
        }
        if !frames.is_empty() {
            self.flush(st, now);
        }
    }

    /// Between pictures that come seldom (a still whose IDR goes again now and then): a PCR now, PAT/PMT when due,
    /// and null packets up to the floor rate, so the sink keeps its clock and its rate.
    pub fn idle(&self) {
        if self.paused() {
            return;
        }
        let mut st = self.st.lock().unwrap();
        let now = self.now();
        let st = &mut *st;
        if st.offset.is_none() {
            return; // no picture yet: nothing to keep up
        }
        self.timing(st, now, true);
        let (since, sent) = st.since_video;
        let dt = now.saturating_sub(since).min(33_333);
        let want = self.knobs.floor_kbps as u64 * dt / 8_000;
        let have = sent + st.out.len() as u64;
        if want > have {
            let n = ((want - have) / TS as u64) as usize;
            Mux::nulls(n, &mut st.out);
            self.counters.nulls.fetch_add(n as u64, Ordering::Relaxed);
        }
        self.flush(st, now);
        st.since_video = (now, 0);
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    fn now(&self) -> u64 {
        match &self.clock {
            Clock::Since(epoch) => epoch.elapsed().as_micros() as u64,
            #[cfg(test)]
            Clock::Hand(us) => us.load(Ordering::SeqCst),
        }
    }

    /// The sender on a clock of the test's own (µs, from 0), moved by hand: what it sends does not hang on how
    /// busy the machine is.
    #[cfg(test)]
    pub(crate) fn on_hand_clock(mut self) -> (Sender, std::sync::Arc<AtomicU64>) {
        let us = std::sync::Arc::new(AtomicU64::new(0));
        self.clock = Clock::Hand(us.clone());
        (self, us)
    }

    /// The capture time `pts` on our clock; the clock is set at the first frame and again after a jump.
    fn on_clock(&self, st: &mut State, pts: u64, now: u64) -> u64 {
        let at = |o: i64| pts as i64 + o;
        match st.offset {
            Some(o) if at(o).abs_diff(now as i64) < JUMP_US => at(o).max(0) as u64,
            Some(_) => {
                self.counters.resyncs.fetch_add(1, Ordering::Relaxed);
                st.audio = None;
                st.sound_shift = 0;
                st.sound_lag = None;
                st.offset = Some(now as i64 - pts as i64);
                now
            }
            None => {
                st.offset = Some(now as i64 - pts as i64);
                now
            }
        }
    }

    /// The sound's capture time `pts` on our clock. The sound never moves the stream's clock, which is the picture's:
    /// its capture may stall (a busy computer) and its times then stay behind for good, as pulsesrc's clock counts
    /// the samples it got. With one clock for both, a sound 2 s behind and the picture pulled it to and fro at every
    /// frame (LUCH-C061C123: 32480 times in 17 minutes). Instead the sound alone is moved: at once after a jump, and
    /// when for a whole second none of it was on time for the sink (later than the lead), by the least it was late.
    fn on_sound_clock(&self, st: &mut State, pts: u64, now: u64) -> u64 {
        let offset = *st.offset.get_or_insert(now as i64 - pts as i64);
        let lag = now as i64 - (pts as i64 + offset + st.sound_shift);
        let (since, least) = st.sound_lag.unwrap_or((now, lag));
        let least = least.min(lag);
        st.sound_lag = Some((since, least));
        let late = self.knobs.lead_us.max(SOUND_LATE_US) as i64;
        let by = if lag.unsigned_abs() >= JUMP_US {
            lag
        } else if now.saturating_sub(since) < SOUND_LATE_FOR_US {
            0
        } else {
            st.sound_lag = None;
            if least > late {
                least
            } else {
                0
            }
        };
        if by != 0 {
            st.sound_shift += by;
            st.sound_lag = None;
            st.audio = None;
            self.counters.sound_late.fetch_add(1, Ordering::Relaxed);
        }
        (pts as i64 + offset + st.sound_shift).max(0) as u64
    }

    /// A PCR and PAT/PMT when they are due (`pcr`: a PCR now in any case). PAT/PMT always come with a PCR, so a
    /// sink that joins on them has the clock at once.
    fn timing(&self, st: &mut State, now: u64, pcr: bool) {
        let psi = st.last_psi.is_none_or(|t| now - t >= PSI_EVERY_US);
        if pcr || psi || st.last_pcr.is_none_or(|t| now - t >= PCR_EVERY_US) {
            st.mux.pcr(now * 27, &mut st.out);
            st.last_pcr = Some(now);
        }
        if psi {
            st.mux.tables(&mut st.out);
            st.last_psi = Some(now);
        }
    }

    /// Sends what was muxed, as RTP stamped with the PCR's time.
    fn flush(&self, st: &mut State, now: u64) {
        let State { rtp, out, .. } = st;
        let ts90 = (now * 9 / 100) as u32;
        for (i, p) in rtp.packets(out, ts90).enumerate() {
            if i > 0 && i % BURST == 0 {
                std::thread::sleep(BURST_GAP);
            }
            // A lost datagram costs the sink a picture until the next IDR it asks for; the RTSP session notices a
            // sink that is gone.
            if self.sock.send(&p).is_err() {
                self.counters.unsent.fetch_add(1, Ordering::Relaxed);
            }
        }
        self.counters
            .bytes
            .fetch_add(out.len() as u64, Ordering::Relaxed);
        st.since_video.1 += out.len() as u64;
        out.clear();
    }

    pub fn stats(&self) -> Value {
        let c = &self.counters;
        let n = |a: &AtomicU64| a.load(Ordering::Relaxed);
        json!({"frames": n(&c.frames), "idr": n(&c.idr), "bytes": n(&c.bytes), "nulls": n(&c.nulls),
               "audio_pes": n(&c.audio_pes), "resyncs": n(&c.resyncs), "unsent": n(&c.unsent),
               "audio_ms": n(&c.samples) / 48, "loud_ms": n(&c.loud) / 48, "peak": n(&c.peak),
               "audio_slips": n(&c.audio_slips), "sound_late": n(&c.sound_late)})
    }

    /// The sound so far in one line for the log (a report carries it): what came from the capture, whether it was
    /// silence, and what went out.
    pub fn sound_line(&self) -> String {
        let c = &self.counters;
        let n = |a: &AtomicU64| a.load(Ordering::Relaxed);
        let samples = n(&c.samples);
        if samples == 0 {
            return "nothing came from the capture".into();
        }
        let peak = match n(&c.peak) {
            0 => "silence".to_string(),
            p => format!("peak {:.0} dB", 20.0 * (p as f64 / 32768.0).log10()),
        };
        format!(
            "{:.1} s from the capture ({peak}, {}% not silent), {} packets of it sent, {} time slips, {} times put back in step, {} resyncs, {} datagrams refused",
            samples as f64 / 48_000.0,
            n(&c.loud) * 100 / samples,
            n(&c.audio_pes),
            n(&c.audio_slips),
            n(&c.sound_late),
            n(&c.resyncs),
            n(&c.unsent),
        )
    }

    /// Counts what the capture gave: its length, what was not silence, the loudest sample.
    fn heard(&self, pcm_le: &[u8]) {
        let (mut n, mut loud, mut peak) = (0u64, 0u64, 0u16);
        for f in pcm_le.as_chunks::<4>().0 {
            let l = i16::from_le_bytes([f[0], f[1]]).unsigned_abs();
            let r = i16::from_le_bytes([f[2], f[3]]).unsigned_abs();
            let v = l.max(r);
            n += 1;
            loud += (v > SILENCE) as u64;
            peak = peak.max(v);
        }
        let c = &self.counters;
        c.samples.fetch_add(n, Ordering::Relaxed);
        c.loud.fetch_add(loud, Ordering::Relaxed);
        c.peak.fetch_max(peak as u64, Ordering::Relaxed);
    }
}

impl crate::mirror::MediaSink for Sender {
    fn video(&self, au: &[u8], idr: bool, pts_us: u64) {
        if self.paused() || (!idr && self.need_idr.load(Ordering::Relaxed)) {
            return;
        }
        self.need_idr.store(false, Ordering::Relaxed);
        let mut st = self.st.lock().unwrap();
        // Read under the lock: another thread's later time is never written before this one's (timing subtracts).
        let now = self.now();
        let st = &mut *st;
        let t = self.on_clock(st, pts_us, now);
        // A keyframe starts with fresh tables, so a sink that just joined has everything in one burst.
        if idr {
            st.last_psi = None;
            self.counters.idr.fetch_add(1, Ordering::Relaxed);
        }
        self.timing(st, now, true);
        st.mux
            .video(au, (t + self.knobs.lead_us) * 9 / 100, &mut st.out);
        // Null packets up to the floor rate for the time since the last picture (at most two frames' worth).
        let (since, sent) = st.since_video;
        let dt = now.saturating_sub(since).min(33_333);
        let want = self.knobs.floor_kbps as u64 * dt / 8_000;
        let have = sent + st.out.len() as u64;
        if since > 0 && want > have {
            let n = ((want - have) / TS as u64) as usize;
            Mux::nulls(n, &mut st.out);
            self.counters.nulls.fetch_add(n as u64, Ordering::Relaxed);
        }
        self.flush(st, now);
        st.since_video = (now, 0);
        self.counters.frames.fetch_add(1, Ordering::Relaxed);
    }

    /// PCM as the capture gives it (48 kHz, stereo, 16-bit little-endian, any length): cut into 10 ms PES, each
    /// stamped from the samples sent so far, so the sound's PTS step exactly 900 ticks.
    fn audio(&self, pcm_le: &[u8], pts_us: u64) {
        if !(self.knobs.audio || self.knobs.aac) || self.paused() {
            return;
        }
        self.heard(pcm_le);
        let mut st = self.st.lock().unwrap();
        // Read under the lock: another thread's later time is never written before this one's (timing subtracts).
        let now = self.now();
        let st = &mut *st;
        if self.knobs.aac {
            return self.encode(st, pcm_le, pts_us, now);
        }
        // The time of the first sample still waiting in `pcm`.
        let waiting = (st.pcm.len() / 4) as u64 * 1_000_000 / 48_000;
        let t = self.on_sound_clock(st, pts_us, now).saturating_sub(waiting);
        match st.audio {
            Some((start, samples))
                if (start + samples * 1_000 / 48).abs_diff(t) < AUDIO_SLIP_US => {}
            Some(_) => {
                self.counters.audio_slips.fetch_add(1, Ordering::Relaxed);
                st.audio = Some((t, 0));
            }
            None => st.audio = Some((t, 0)),
        }
        st.pcm
            .extend(pcm_le.as_chunks::<2>().0.iter().flat_map(|s| [s[1], s[0]]));
        while st.pcm.len() >= LPCM_BYTES {
            let (start, samples) = st.audio.unwrap();
            let pts90 = (start + self.knobs.lead_us) * 9 / 100 + samples * 15 / 8;
            self.timing(st, now, false);
            let State { mux, pcm, out, .. } = st;
            mux.lpcm(&pcm[..LPCM_BYTES], pts90, out);
            pcm.drain(..LPCM_BYTES);
            st.audio = Some((start, samples + LPCM_SAMPLES as u64));
            self.counters.audio_pes.fetch_add(1, Ordering::Relaxed);
        }
        if !st.out.is_empty() {
            self.flush(st, now);
        }
    }
}
