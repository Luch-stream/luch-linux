//! The sound's playout: packets in as they arrive, 5 ms of sound out each time the sound card has room. Between the
//! two, a jitter buffer just long enough for this network, kept there by a regulator that also takes up the drift
//! between the sender's clock and the sound card's. The same algorithm as the Android receiver's group playout
//! (sync/AudioPlayout.java) and the web receiver's (web.html), see docs/audio.md:
//!
//! - **How long to wait.** Each packet's lag behind its pts (arrival − pts, on two clocks, so up to a constant) is
//!   measured against the floor, the lag of the fastest packets (it follows them down at once and rises slowly, so it
//!   tracks the drift between the clocks). Packets that come at once are one arrival, as late as the first of them.
//!   The target is the 95th percentile of that jitter over the last 2 s, plus the card's cycle (the frames it takes
//!   at once: 5 ms or more) and 2 ms: it grows at once and shrinks by at most 0.1 % of the time passed.
//! - **Keeping to it.** Before each packet is decoded its own wait (now − pts − floor) is compared with the target.
//!   A PI controller turns the error into a rate of single samples to drop or repeat, at most 0.1 % (inaudible).
//!   Each one is spread over 20 ms by interpolation (the fifo read a quarter sample a frame faster or slower), so even
//!   a pure tone keeps its phase smooth; the frames in between are the sender's samples untouched. Beyond 20 ms of error (a jump of the network, a new
//!   stream) it is put right at once with 3 ms fades: a skip or a moment of silence.
//! - **A packet not there in time** (lost, or later than the target allows) is concealed from the sound before it
//!   (a stretch of 10 to 15 ms back that matches the last 5 ms, at full level for 20 ms, then fading out by 60 ms),
//!   and the concealment fades into the next real frame. A late one that comes after is dropped; but when nothing at
//!   all is there and the sound plays sooner than the target, it is awaited (the wait grows by a frame). Only when
//!   nothing has come for 40 ms does the sound fade out (an underrun), to start again at the target.
//! - **Late packets and stalls are held.** A packet that came after its turn raises the target to its lateness (up
//!   to 5 ms past the quantile), and a stall of the network (nothing for a while, then a burst) to its length (up to
//!   250 ms), for a minute: the next ones like it are played through, not concealed or run dry for again.
//! - **Copies.** A sender may put copies of earlier frames into each packet (PROTOCOL.md 4, audio): one that has not
//!   come is played from its copy instead of being concealed. While losses come (a copy that came before its frame,
//!   in the last 30 s), the target also covers the wait for the nearest copy (10 ms for 5 ms frames, which come again
//!   two packets later).
//!
//! - **Packets of any length.** A sender's frames may be 2.5 to 60 ms long (`start.audio.frame_ms`; Opus also says it
//!   in each packet). Each is decoded whole, its own length; skips, concealment and the stats count in that length,
//!   while the card is still fed 5 ms at a time. A 20 ms packet decoded into 5 ms never fit: each was concealed.
//!
//! Pure code on 16-bit interleaved PCM at 48 kHz, its clock passed in: the tests run it against simulated networks.

use std::collections::{BTreeMap, VecDeque};

pub const RATE: u32 = 48_000;
/// Samples a channel in one 5 ms frame for the card (and in a 5 ms packet).
pub const FRAME: usize = 240;
const FRAME_US: i64 = 5_000;
/// The longest packet: Opus's 120 ms.
pub const MAX_PACKET: usize = 5_760;

const KP: f64 = 0.1; // s⁻¹
const KI: f64 = 0.005; // s⁻²
/// The most samples dropped or repeated: 0.1 %.
const MAX_RATE: f64 = 0.001;
/// Below this error the proportional term rests (µs): the measurement's own noise.
const DEAD_US: f64 = 200.0;
/// Beyond this error the playout jumps instead of sliding (µs).
const HARD_US: f64 = 20_000.0;
/// 3 ms fades for the jumps, in samples.
const FADE: usize = 144;
/// The jitter measured over this long (µs), and the share of it waited for.
const WINDOW_US: i64 = 2_000_000;
/// Packets that come closer together than this (µs) came at once: one arrival for the quantile.
const TOGETHER_US: i64 = 500;
const QUANTILE: f64 = 0.95;
/// Past the quantile and the card's cycle. A packet is needed when the frame before it is pulled, up to a frame and
/// 3 samples before it is heard (on a card's worse phase), and the regulator holds the wait to ±0.2 ms: of these
/// 2 ms, about 1.7 are left for a packet later than the quantile. With 1 ms, a few tenths were.
const MARGIN_US: f64 = 2_000.0;
/// How fast the floor may rise, in µs a µs: faster than any clock drift (500 ppm), slow beside the jitter.
const FLOOR_RISE: f64 = 0.0005;
/// How long the jitter is watched before the sound starts (µs).
const SETTLE_US: i64 = 300_000;
/// What the start waits beyond the target, a share of the quantile: shed over the next seconds.
const START: f64 = 0.1;
/// Samples a channel concealed in a row, with nothing waiting, before the sound fades out: 40 ms.
const STARVE: usize = 8 * FRAME;
/// The concealment's search: the last 20 ms kept; lags of 10 to 15 ms, so that the frame and the 5 ms after it are
/// one stretch of the past, not a short period repeated (whose error would add up); some whole number of pitch
/// periods of any voice or note falls there.
const HISTORY: usize = 4 * FRAME;
const MIN_LAG: usize = 2 * FRAME;
const MAX_LAG: usize = 3 * FRAME;
/// A dropped or repeated sample is spread over this many frames (20 ms): the phase of a tone moves 0.007 rad a ms.
const SLIDE: u32 = 4;
/// The stretch matched: the last 5 ms.
const MATCH: usize = FRAME;
/// The most frames a card takes in one cycle (40 ms). More pulled at once are a sink that does not keep time yet
/// (while it starts, frames go in as fast as they are made), not a card's cycle.
const MAX_CYCLE: u32 = 8;
/// The lateness of a packet that came after its turn is covered this long (µs), never more than HOLD_MAX_US past the
/// quantile; then the target falls as it does, by 1 ms a second.
const HOLD_US: i64 = 60_000_000;
const HOLD_MAX_US: f64 = 5_000.0;
/// A stall of the network is covered as long, up to this (µs). Over 15 minutes of a Mac's Wi-Fi, stalls were 40 to
/// 80 ms most of the time, one in ten 150 ms or more, one in a hundred 250 ms or more (up to 420): those are rare
/// enough to run dry for, rather than to wait that long for a minute.
const STALL_MAX_US: f64 = 250_000.0;
/// After a frame was lost, the target covers the wait for a copy this long (µs).
const RED_WAIT_FOR_US: i64 = 30_000_000;

/// Turns a packet into PCM.
pub trait Decode: Send {
    /// Decodes `packet` into the start of `out` (interleaved, room for MAX_PACKET frames), or with None conceals a
    /// packet that never came. The samples written (all channels): the packet's own length; 0 when it cannot: the
    /// playout conceals it itself.
    fn decode(&mut self, packet: Option<&[u8]>, out: &mut [i16]) -> usize;
    /// The frames `packet` holds, `ch` channels, without decoding it.
    fn frames(&self, packet: &[u8], ch: usize) -> Option<usize>;
}

/// Raw PCM, S16LE: nothing to decode, concealed by the playout. Any whole number of samples is a frame of that
/// length (senders send 5 ms).
pub struct Pcm;

impl Decode for Pcm {
    fn decode(&mut self, packet: Option<&[u8]>, out: &mut [i16]) -> usize {
        let Some(p) = packet else {
            return 0;
        };
        let n = (p.len() / 2).min(out.len());
        for (o, b) in out[..n].iter_mut().zip(p.as_chunks::<2>().0) {
            *o = i16::from_le_bytes(*b);
        }
        n
    }

    fn frames(&self, packet: &[u8], ch: usize) -> Option<usize> {
        Some((packet.len() / 2 / ch).min(MAX_PACKET)).filter(|&n| n > 0)
    }
}

/// Opus through libopus. A missing packet is concealed by the playout, while the decoder is given the last packet
/// again, its output unused: that keeps its state (band energies predicted from frame to frame, the overlap, the pitch
/// filter) in step with the encoder's, and the packets after the gap decode as if none was missing. On a steady tone
/// libopus's own concealment (a decode without data) was clean for one loss, but a second within two packets of it
/// fell to noise near silence, and the packets after came back 10 dB down for tens of ms; a decoder left without the
/// packet (skipped) came back off in phase for several frames (docs/audio.md).
pub struct Opus {
    dec: crate::opus::Decoder,
    last: Vec<u8>,
    spare: Vec<i16>,
}

impl Opus {
    pub fn new(dec: crate::opus::Decoder) -> Opus {
        Opus {
            dec,
            last: Vec::new(),
            spare: Vec::new(),
        }
    }
}

impl Decode for Opus {
    fn decode(&mut self, packet: Option<&[u8]>, out: &mut [i16]) -> usize {
        let Some(p) = packet else {
            if !self.last.is_empty() {
                self.spare.resize(out.len(), 0);
                let _ = self.dec.decode(Some(&self.last), &mut self.spare);
            }
            return 0;
        };
        self.last.clear();
        self.last.extend_from_slice(p);
        // The whole packet, however long (2.5 to 120 ms): libopus decodes it all into a buffer that has room.
        self.dec
            .decode(Some(p), out)
            .map_or(0, |n| n * self.dec.channels())
    }

    fn frames(&self, packet: &[u8], _ch: usize) -> Option<usize> {
        crate::opus::packet_samples(packet)
    }
}

/// What the playout counted (all since the start, but `audio_ms`: the last 2 s). Packets are counted as they come,
/// whatever their length.
#[derive(Debug, Default, Clone)]
pub struct Stats {
    /// Times the sound ran dry and faded out.
    pub underruns: u32,
    /// Packets thrown away for being too far ahead (a jump of the network, a burst after a stall).
    pub overflow_dropped: u32,
    /// Packets concealed: lost, or later than the target allowed.
    pub plc: u32,
    /// Packets that came after they were concealed.
    pub late: u32,
    /// Frames played from a copy in a later packet (PROTOCOL.md 4, audio), the frame itself lost or late.
    pub repaired: u32,
    /// Of `plc`, frames concealed while nothing at all was here: the packet awaited was played after them, later.
    pub stretched: u32,
    /// Samples dropped and repeated by the regulator.
    pub dropped: u32,
    pub repeated: u32,
    /// Jumps of more than 20 ms (skips and silences with fades).
    pub resyncs: u32,
    /// The wait the jitter buffer aims for, and the jitter's 95th percentile, in ms.
    pub target_ms: f64,
    pub jitter_ms: f64,
    /// Arrival to the speaker of each packet over the last 2 s: the jitter buffer, the decoded sound waiting, and what
    /// lies after (`pull`'s `ahead_us`), in ms.
    pub audio_ms: VecDeque<f32>,
}

impl Stats {
    /// The `p`th fraction of `audio_ms` (0.5, 0.99).
    pub fn audio_ms_at(&self, p: f64) -> f64 {
        let mut v: Vec<f32> = self.audio_ms.iter().copied().collect();
        if v.is_empty() {
            return 0.0;
        }
        v.sort_by(f32::total_cmp);
        v[((v.len() - 1) as f64 * p).round() as usize] as f64
    }
}

struct Packet {
    pts: i64,
    arrival: i64,
    data: Vec<u8>,
    /// From a copy in a later packet.
    copy: bool,
}

/// Packets that came at once.
#[derive(Clone, Copy)]
struct Arrival {
    /// When the last of them came, how many, and how much sound they brought (µs).
    at: i64,
    packets: u32,
    sound: f64,
    /// How long nothing came before them, and how much of that the arrival before brought sound for (µs).
    quiet: f64,
    covered: f64,
}

/// What the regulator makes of a packet about to be played.
enum Act {
    Play,
    /// Too far behind: this packet and those after it, so many in all, are skipped, and so many samples of the
    /// first one played after them (the rest of the error, less than a packet) are left out.
    Skip(i64, usize),
    /// Too far ahead: this many samples of silence before it.
    Silence(usize),
}

pub struct Playout {
    ch: usize,
    dec: Box<dyn Decode>,
    queue: BTreeMap<i64, Packet>,
    /// The next packet to play; None until started, and after an underrun.
    next: Option<i64>,
    last_seq: Option<i64>,
    last_pts: Option<i64>,
    /// The floor of arrival − pts (µs), and when it was last moved.
    floor: Option<(f64, i64)>,
    /// (arrival, jitter) over the last WINDOW_US, packets that came at once as one, as late as the latest of them.
    jitter: VecDeque<(i64, f64)>,
    /// The target wait (µs), and when it was last set (None before the first packet).
    target: f64,
    target_at: Option<i64>,
    integral: f64,
    /// The last packet's wait less the target, in µs: below 0, the sound plays too soon.
    error: f64,
    rate: f64,
    acc: f64,
    /// A dropped (dir 1) or repeated (-1) sample being spread: frames of it left, and the fifo's read position
    /// between samples meanwhile.
    slide: u32,
    dir: f64,
    frac: f64,
    last_ctl: Option<i64>,
    /// The card's cycle: frames pulled already in this one, when the last was, and each cycle's frames over the last
    /// WINDOW_US (with when it started).
    burst: u32,
    last_pull: Option<i64>,
    cycles: VecDeque<(i64, u32)>,
    /// Decoded sound waiting to be played, interleaved; `prev` is the frame played just before its first.
    fifo: VecDeque<i16>,
    prev: Vec<i16>,
    /// The decoded stream's last HISTORY frames, for the concealment.
    hist: VecDeque<i16>,
    /// Samples a channel concealed in a row, and the concealment's continuation, faded into the next real frame.
    concealed: usize,
    tail: Vec<i16>,
    /// The next frame into the fifo fades in (a start, a jump), its first `trim` frames left out.
    fade_in: bool,
    trim: usize,
    /// How far behind its packet the nearest copy comes (µs; 0 before any), when a copy last came before its frame
    /// (a loss), and the last frame played or concealed (a copy of it or one before is of no use, also while stopped).
    red_wait: f64,
    fed: Option<i64>,
    last_gap: Option<i64>,
    /// The frames that came in their own packets, bit k for `last_seq` − k.
    seen: u64,
    /// The packets that came last, at once (copies aside).
    arrival: Option<Arrival>,
    /// The lateness held, of packets that came after their turn and of stalls, over the last HOLD_US: (when, µs),
    /// each later one less than the one before (one that is no more than a later one's is of no more use).
    holds: VecDeque<(i64, f64)>,
    pub stats: Stats,
    frame: Vec<i16>,
    /// The sender's frame length (`start.audio.frame_ms`), and the last packet's, in samples a channel: how long a
    /// packet that never came is.
    nominal: usize,
    packet: usize,
}

impl Playout {
    pub fn new(channels: usize, dec: Box<dyn Decode>) -> Playout {
        Playout {
            ch: channels.max(1),
            dec,
            queue: BTreeMap::new(),
            next: None,
            last_seq: None,
            last_pts: None,
            floor: None,
            jitter: VecDeque::new(),
            target: 0.0,
            target_at: None,
            integral: 0.0,
            error: 0.0,
            rate: 0.0,
            acc: 0.0,
            slide: 0,
            dir: 0.0,
            frac: 0.0,
            last_ctl: None,
            burst: 0,
            last_pull: None,
            cycles: VecDeque::new(),
            fifo: VecDeque::new(),
            prev: vec![0; channels.max(1)],
            hist: VecDeque::new(),
            concealed: 0,
            tail: Vec::new(),
            fade_in: false,
            trim: 0,
            red_wait: 0.0,
            fed: None,
            last_gap: None,
            seen: 0,
            arrival: None,
            holds: VecDeque::new(),
            stats: Stats::default(),
            frame: vec![0; MAX_PACKET * channels.max(1)],
            nominal: FRAME,
            packet: FRAME,
        }
    }

    /// The sender's frame length, from `start.audio.frame_ms` (2.5 to 60 ms; 5 when not said). Packets that say
    /// otherwise are played at their own length.
    pub fn with_frame_ms(mut self, ms: f64) -> Playout {
        let n = (ms * RATE as f64 / 1000.0).round() as usize;
        self.nominal = n.clamp(FRAME / 2, MAX_PACKET);
        self.packet = self.nominal;
        self
    }

    /// The length of the packet of `data` (µs), or the last one's.
    fn length_us(&self, data: &[u8]) -> f64 {
        let n = self.dec.frames(data, self.ch).unwrap_or(self.packet);
        n as f64 * 1e6 / RATE as f64
    }

    /// A u32 from the wire as the i64 nearest the last one.
    fn unwrap(last: Option<i64>, v: u32) -> i64 {
        match last {
            None => v as i64 + (1 << 32),
            Some(l) => l + (v.wrapping_sub(l as u32) as i32) as i64,
        }
    }

    /// A packet as it arrives: its sequence and pts (µs) from the header, at `now` (µs, this receiver's clock).
    pub fn push(&mut self, seq: u32, pts: u32, data: Vec<u8>, now: i64) {
        let s = Self::unwrap(self.last_seq, seq);
        let p = Self::unwrap(self.last_pts, pts);
        if self.last_seq.is_some_and(|l| (s - l).abs() > 2_000) {
            // A new stream (the sender started its pipeline again): everything starts over.
            self.restart();
            return self.push(seq, pts, data, now);
        }
        self.seen = match self.last_seq {
            Some(l) if s > l => (if s - l < 64 { self.seen << (s - l) } else { 0 }) | 1,
            Some(l) if l - s < 64 => self.seen | 1 << (l - s),
            Some(_) => self.seen,
            None => 1,
        };
        self.last_seq = Some(self.last_seq.map_or(s, |l| l.max(s)));
        self.last_pts = Some(self.last_pts.map_or(p, |l| l.max(p)));
        // Late ones count most: they are the jitter the target has to cover.
        let late = self.next.is_some_and(|n| s < n);
        let len = self.length_us(&data);
        self.arrival = Some(match self.arrival {
            Some(a) if (now - a.at).abs() < TOGETHER_US => Arrival {
                at: now,
                packets: a.packets + 1,
                sound: a.sound + len,
                ..a
            },
            a => Arrival {
                at: now,
                packets: 1,
                sound: len,
                quiet: a.map_or(0.0, |a| (now - a.at) as f64),
                covered: a.map_or(0.0, |a| a.sound),
            },
        });
        self.measure(p, now, late, len);
        if late {
            self.stats.late += 1;
            return;
        }
        // Over its copy, if that came first: then it was not lost after all.
        self.queue.insert(
            s,
            Packet {
                pts: p,
                arrival: now,
                data,
                copy: false,
            },
        );
        while self.queue.len() > 400 {
            self.queue.pop_first();
            self.stats.overflow_dropped += 1;
        }
    }

    /// A copy of an earlier frame found in a packet arriving now (PROTOCOL.md 4, audio), `back_us` behind that
    /// packet's own frame: it waits in the frame's place unless the frame is here already or its time has gone.
    /// It is not measured as jitter: it was meant to come late.
    pub fn push_copy(&mut self, seq: u32, pts: u32, data: Vec<u8>, back_us: i64, now: i64) {
        let Some(last) = self.last_seq else {
            return;
        };
        if back_us > 0 {
            let b = back_us as f64;
            self.red_wait = if self.red_wait > 0.0 {
                self.red_wait.min(b)
            } else {
                b
            };
        }
        let s = Self::unwrap(Some(last), seq);
        // The copy came before its frame: that one was lost (or comes later than its copy), and copies are worth
        // waiting for. A gap in the sequence alone is not a loss: packets reordered on the way fill it.
        if s <= last && last - s < 64 && self.seen & 1 << (last - s) == 0 {
            self.last_gap = Some(now);
        }
        if (s - last).abs() > 2_000
            || self.next.is_some_and(|n| s < n)
            || self.fed.is_some_and(|f| s <= f)
            || self.queue.contains_key(&s)
        {
            return;
        }
        let packet = Packet {
            pts: Self::unwrap(self.last_pts, pts),
            arrival: now,
            data,
            copy: true,
        };
        self.queue.insert(s, packet);
    }

    fn restart(&mut self) {
        let stats = std::mem::take(&mut self.stats);
        let fresh = Playout::new(self.ch, std::mem::replace(&mut self.dec, Box::new(Pcm)));
        let nominal = self.nominal;
        *self = fresh;
        (self.nominal, self.packet) = (nominal, nominal);
        self.stats = stats;
        self.stats.resyncs += 1;
    }

    /// The jitter of a packet `len` µs long arriving now, and the target from it.
    fn measure(&mut self, pts: i64, now: i64, late: bool, len: f64) {
        let lag = (now - pts) as f64;
        let floor = match self.floor {
            Some((f, at)) => (f + FLOOR_RISE * (now - at) as f64).min(lag),
            None => lag,
        };
        if (lag - floor).abs() > 1e6 && self.floor.is_some() {
            // A second off the floor: the sender's clock was set anew, not a network. Measured from here.
            self.floor = Some((lag, now));
            self.jitter.clear();
            self.holds.clear();
            return;
        }
        self.floor = Some((floor, now));
        // Packets that come at once (a sender that sends the frames of a 20 ms buffer together, a burst after a stall)
        // are one arrival, as late as its first frame: that is the one waited for. Counted one by one, the frames right
        // behind it would push it out of the quantile: with four 5 ms frames a send, the first of each is a quarter of
        // the packets, and the 95th percentile covered only its 80th.
        match self.jitter.back_mut() {
            Some(j) if now - j.0 < TOGETHER_US => *j = (now, j.1.max(lag - floor)),
            _ => self.jitter.push_back((now, lag - floor)),
        }
        while self.jitter.front().is_some_and(|j| now - j.0 > WINDOW_US) {
            self.jitter.pop_front();
        }
        let mut j: Vec<f64> = self.jitter.iter().map(|j| j.1).collect();
        j.sort_by(f64::total_cmp);
        let q = j[((j.len() - 1) as f64 * QUANTILE).round() as usize];
        // A packet that came after its turn (it was concealed): its lateness is held, so that a late one that recurs
        // (a sender's timer, a card's period) is not concealed every time. Only up to HOLD_MAX_US past the
        // quantile: a long tail is concealment's, not a delay kept for a minute.
        if late {
            self.hold(now, (lag - floor).min(q + HOLD_MAX_US));
        }
        // A stall: a Wi-Fi link that stops sending for a while, then sends all it kept at once. Most of the time the
        // sound has run dry and starts again, and those of the burst are not late (nothing was waiting for them);
        // but a stall comes again, as long or less. So its length is held as a late packet's lateness is, and the
        // stalls after it are played through. It lasted no longer than the quiet before the burst, nor than the
        // burst's lateness and a packet (the first one held up may have been sent up to a packet after it began),
        // and the next as long may begin just as one is sent: that much is held. It is a stall when several packets
        // come together after nothing came for longer than the sound the last arrival brought, a late packet's hold
        // and a packet: a shorter one cannot be told from a packet late on its own, which the next follows closely.
        if let Some(a) = self
            .arrival
            .filter(|a| a.packets > 1 && a.quiet - a.covered > q + HOLD_MAX_US + len)
        {
            let burst = self.jitter.back().map_or(0.0, |j| j.1);
            self.hold(now, (burst + len).min(a.quiet).min(STALL_MAX_US));
        }
        while self.holds.front().is_some_and(|h| now - h.0 > HOLD_US) {
            self.holds.pop_front();
        }
        let held = self.holds.front().map_or(0.0, |h| h.1);
        // A packet is decoded when the frame its first sample falls in is taken: up to a frame before it is heard, and
        // a card that takes several frames a cycle takes them all at the first. While losses come, a lost frame's copy
        // is waited for too.
        let losing = self.last_gap.is_some_and(|g| now - g < RED_WAIT_FOR_US);
        let red = if losing { self.red_wait } else { 0.0 };
        // Before the sound starts, the quantile is of a few dozen arrivals, and the seconds after often lie higher:
        // the regulator follows a growing target at 1 ms a second. So the start waits a tenth of the quantile more, which
        // the target then sheds as fast as the regulator follows (nothing on a steady network).
        let starting = if self.next.is_none() { START * q } else { 0.0 };
        let want =
            q.max(held) + (self.cycle() * FRAME_US as u32) as f64 + MARGIN_US + red + starting;
        let shrunk = match self.target_at {
            Some(at) => self.target - MAX_RATE * (now - at).max(0) as f64,
            None => 0.0,
        };
        // Until the sound plays there is nothing to keep steady: the target is what this moment wants. A one-off
        // before the start (the card's buffer filled at once, a heap of packets) leaves nothing behind.
        self.target = if self.next.is_none() {
            want
        } else {
            want.max(shrunk)
        };
        self.target_at = Some(now);
        self.stats.target_ms = self.target / 1000.0;
        self.stats.jitter_ms = q / 1000.0;
    }

    /// Holds `us` of lateness from `now` on, for HOLD_US.
    fn hold(&mut self, now: i64, us: f64) {
        while self.holds.back().is_some_and(|h| h.1 <= us) {
            self.holds.pop_back();
        }
        self.holds.push_back((now, us));
    }

    /// The frames the card takes a cycle: the 90th percentile of the last WINDOW_US, so that a one-off is left out.
    /// The first fill of its buffer is one, and a late wake of the output thread: the frames it then pulls at once are
    /// pulled later than their turn, not sooner.
    fn cycle(&self) -> u32 {
        let mut n: Vec<u32> = self
            .cycles
            .iter()
            .map(|c| c.1)
            .filter(|&n| n <= MAX_CYCLE)
            .collect();
        n.sort_unstable();
        n.get(((n.len().max(1) - 1) as f64 * 0.9).round() as usize)
            .copied()
            .unwrap_or(1)
    }

    /// How much sooner this frame is pulled than heard, for those pulled before it in this cycle of the card (µs).
    fn ahead_in_cycle(&self) -> i64 {
        if self.burst < MAX_CYCLE {
            self.burst as i64 * FRAME_US
        } else {
            0
        }
    }

    /// How long the packet of `pts` has waited by `now`, beyond the fastest packets' lag (µs).
    fn waited(&self, pts: i64, now: i64) -> f64 {
        let floor = self
            .floor
            .map_or(0.0, |(f, at)| f + FLOOR_RISE * (now - at) as f64);
        (now - pts) as f64 - floor
    }

    /// The next 5 ms (FRAME frames, interleaved) for the sound card, at `now`; `ahead_us` is what is queued after this
    /// (the output's buffer), for the latency.
    pub fn pull(&mut self, out: &mut [i16], now: i64, ahead_us: i64) {
        debug_assert_eq!(out.len(), FRAME * self.ch);
        // A card that takes several frames a cycle has them pulled together: the last as early as the first, though it
        // is heard a few frames later. The target covers a whole cycle.
        self.burst = match self.last_pull {
            Some(t) if now - t < FRAME_US / 4 => self.burst + 1,
            _ => 0,
        };
        self.last_pull = Some(now);
        match self.cycles.back_mut() {
            Some(c) if self.burst > 0 => c.1 += 1,
            _ => self.cycles.push_back((now, 1)),
        }
        while self.cycles.front().is_some_and(|c| now - c.0 > WINDOW_US) {
            self.cycles.pop_front();
        }
        if self.next.is_none() && !self.start(now) {
            out.fill(0);
            return;
        }
        // Enough for this frame, a dropped sample and the interpolation's look ahead.
        while self.fifo.len() < (FRAME + 3) * self.ch && self.next.is_some() {
            self.feed(now, ahead_us);
        }
        if self.fifo.len() < (FRAME + 2) * self.ch {
            // Ran dry: what is left, faded out, then silence.
            (self.slide, self.frac) = (0, 0.0);
            // (Up to a frame of it: a sample or two more, kept for the interpolation, go.)
            let n = (self.fifo.len() / self.ch).min(FRAME);
            out.fill(0);
            for (i, s) in self.fifo.drain(..).take(n * self.ch).enumerate() {
                let g = 1.0 - (i / self.ch) as f64 / n.max(1) as f64;
                out[i] = (s as f64 * g) as i16;
            }
            return;
        }
        self.render(out);
    }

    /// Starts when the first packet waiting has waited the target, to the sample: packets that waited a frame longer
    /// go, and what the first waited beyond is left out of its start, which fades in.
    fn start(&mut self, now: i64) -> bool {
        // The jitter of a few hundred packets first: a target from the first two would be met by half the rest.
        if self.jitter.front().is_none_or(|j| now - j.0 < SETTLE_US) {
            return false;
        }
        while let Some((&s, p)) = self.queue.first_key_value() {
            let e = self.waited(p.pts, now + self.ahead_in_cycle()) - self.target;
            let len = self.length_us(&p.data);
            if e >= len {
                // Gone, and a copy of it coming later is of no use either.
                self.queue.remove(&s);
                self.stats.overflow_dropped += 1;
                self.fed = Some(s);
                continue;
            }
            if e < 0.0 {
                return false;
            }
            self.next = Some(s);
            self.fade_in = true;
            self.trim = (e * RATE as f64 / 1e6) as usize;
            self.integral = 0.0;
            self.rate = 0.0;
            self.last_ctl = None;
            self.concealed = 0;
            self.tail.clear();
            return true;
        }
        false
    }

    /// Decodes (or conceals) the next packet into the fifo.
    fn feed(&mut self, now: i64, ahead_us: i64) {
        let Some(seq) = self.next else {
            return;
        };
        while self.queue.first_key_value().is_some_and(|(&s, _)| s < seq) {
            self.queue.pop_first();
        }
        let mut frame = std::mem::take(&mut self.frame);
        frame.resize(MAX_PACKET * self.ch, 0);
        let mut hold = false;
        if let Some(p) = self.queue.remove(&seq) {
            // When its first sample will be heard: after the sound already waiting, and the frames pulled before it in
            // this cycle of the card.
            let waiting_us = (self.fifo.len() / self.ch) as f64 * 1e6 / RATE as f64;
            // The start may leave out the first samples (as many as the packet waited too long): the first heard is
            // that much later in the packet. (Under 5 ms with 5 ms packets; up to most of a longer one.)
            let len = self.length_us(&p.data);
            let trimmed = (self.trim as f64 * 1e6 / RATE as f64) as i64;
            match self.regulate(
                p.pts + trimmed,
                now + waiting_us as i64 + self.ahead_in_cycle(),
                len,
            ) {
                Act::Skip(k, n) => {
                    self.fade_tail();
                    self.fade_in = true;
                    // From this packet's start, after what the start already leaves out of it; or the next's.
                    self.trim = if k > 0 { n } else { self.trim + n };
                    if k > 0 {
                        self.stats.overflow_dropped += k as u32;
                        self.next = Some(seq + k);
                        self.frame = frame;
                        return;
                    }
                }
                Act::Silence(n) => {
                    self.fade_tail();
                    self.fifo.extend(std::iter::repeat_n(0, n * self.ch));
                    self.fade_in = true;
                }
                Act::Play => {}
            }
            // Whole frames of all channels.
            let n = self.dec.decode(Some(&p.data), &mut frame) / self.ch;
            if n == 0 {
                self.conceal(&mut frame, None);
            } else {
                frame.truncate(n * self.ch);
                self.packet = n;
            }
            if p.copy {
                self.stats.repaired += 1;
            }
            self.mend(&mut frame);
            self.concealed = 0;
            let ms = ((now - p.arrival) as f64 + waiting_us + ahead_us as f64) / 1000.0;
            self.stats.audio_ms.push_back(ms as f32);
            // The last 2 s of packets.
            let keep = (2.0 * RATE as f64 / self.packet as f64).round().max(1.0) as usize;
            while self.stats.audio_ms.len() > keep {
                self.stats.audio_ms.pop_front();
            }
        } else if self.queue.is_empty() && self.concealed >= STARVE.max(2 * self.packet) {
            // Nothing for 40 ms (two packets, if longer): the sound has faded out; start again at the target when
            // packets come. One long packet lost is no underrun: the next is due as the concealment ends.
            self.stats.underruns += 1;
            self.next = None;
            self.frame = frame;
            return;
        } else {
            self.stats.plc += 1;
            // The sound plays too soon for the target (which has just grown) and nothing at all is here: the packet is
            // late, not lost. A stretch of concealment is played before it, the sound that much later: the quick way
            // to the target, where the regulator would take seconds. Otherwise it is skipped.
            // (Whatever the packets' length: a stretch is a lag of 10 to 15 ms, and 60 ms packets waited 11 ms short
            // for seconds behind a target that grew at the start, a packet in three concealed.)
            let short = self.queue.is_empty() && self.error < -(FRAME_US as f64) / 2.0;
            let packet = self.packet * self.ch;
            self.dec.decode(None, &mut frame[..packet]);
            let (n, stretch) = self.conceal(&mut frame, short.then_some(-self.error));
            self.concealed += n;
            if stretch {
                self.error += n as f64 * 1e6 / RATE as f64;
                self.stats.stretched += 1;
                hold = true;
            }
        }
        if !hold {
            self.next = Some(seq + 1);
            self.fed = Some(seq);
        }
        self.hist.extend(frame.iter().copied());
        while self.hist.len() > HISTORY * self.ch {
            self.hist.pop_front();
        }
        // Never the whole packet.
        let len = frame.len() / self.ch;
        let from = std::mem::take(&mut self.trim).min(len.saturating_sub(1)) * self.ch;
        if std::mem::take(&mut self.fade_in) {
            for i in 0..FADE.min(len - from / self.ch) {
                let g = (i + 1) as f64 / (FADE + 1) as f64;
                for c in 0..self.ch {
                    let at = from + i * self.ch + c;
                    frame[at] = (frame[at] as f64 * g) as i16;
                }
            }
        }
        self.fifo.extend(frame[from..].iter().copied());
        self.frame = frame;
    }

    /// Fades out the sound waiting in the fifo, ahead of a jump.
    fn fade_tail(&mut self) {
        let waiting = self.fifo.len() / self.ch;
        let k = waiting.min(FADE);
        for i in 0..k {
            let g = 1.0 - (i + 1) as f64 / k as f64;
            for c in 0..self.ch {
                let at = (waiting - k + i) * self.ch + c;
                self.fifo[at] = (self.fifo[at] as f64 * g) as i16;
            }
        }
        self.tail.clear();
    }

    /// The error of the packet of `pts`, `len_us` long, first heard `at`: the rate of drops or repeats from it, or a
    /// jump: whole packets skipped, or the part of one that is too much.
    fn regulate(&mut self, pts: i64, at: i64, len_us: f64) -> Act {
        let e = self.waited(pts, at) - self.target;
        self.error = e;
        if e.abs() > HARD_US {
            self.stats.resyncs += 1;
            self.integral = 0.0;
            self.rate = 0.0;
            self.last_ctl = None;
            return if e > 0.0 {
                // Whole packets, and the rest from the start of the next: to the sample, whatever their length.
                let k = (e / len_us).floor();
                Act::Skip(k as i64, ((e - k * len_us) * RATE as f64 / 1e6) as usize)
            } else {
                Act::Silence((-e * RATE as f64 / 1e6) as usize)
            };
        }
        let dt = self
            .last_ctl
            .map_or(0.0, |l| ((at - l) as f64 / 1e6).clamp(0.0, 1.0));
        self.last_ctl = Some(at);
        let es = e / 1e6;
        self.integral = (self.integral + es * dt).clamp(-MAX_RATE / KI, MAX_RATE / KI);
        let p = if e.abs() < DEAD_US { 0.0 } else { KP * es };
        self.rate = (p + KI * self.integral).clamp(-MAX_RATE, MAX_RATE);
        Act::Play
    }

    /// A real frame after a concealment: the concealment goes on over its first half, then fades into it. An Opus
    /// decoder that missed a packet blends the sound before the gap into the first 2.5 ms it decodes after it (the
    /// codec's overlap); that half is not heard.
    fn mend(&mut self, frame: &mut [i16]) {
        if self.tail.is_empty() {
            return;
        }
        let n = (self.tail.len() / self.ch).min(frame.len() / self.ch);
        let hold = n / 2;
        for i in 0..n {
            let g = (i + 1).saturating_sub(hold) as f64 / (n - hold + 1) as f64;
            for c in 0..self.ch {
                let at = i * self.ch + c;
                frame[at] = (self.tail[at] as f64 * (1.0 - g) + frame[at] as f64 * g) as i16;
            }
        }
        self.tail.clear();
    }

    /// A frame for a packet that never came (as long as the last packet), from the sound before it: the stretch one lag
    /// back, the lag whose past best matches the last 5 ms, fading out after 20 ms in a row. Its continuation is kept to fade into
    /// the next real frame. `short`: the sound is that many µs early; if a whole lag is no more than twice that, the
    /// stretch is a whole lag (a whole number of the sound's periods) in place of a frame, and its length in samples
    /// is returned, with true. A frame put in alone (5 ms: 4.99 periods of 997 Hz) leaves the sound after it out of
    /// phase.
    fn conceal(&mut self, frame: &mut Vec<i16>, short: Option<f64>) -> (usize, bool) {
        let ch = self.ch;
        let h: Vec<i16> = self.hist.iter().copied().collect();
        let len = h.len() / ch;
        let packet = self.packet;
        frame.clear();
        frame.resize(packet * ch, 0);
        self.tail.clear();
        if len < MAX_LAG + MATCH {
            return (packet, false);
        }
        let mono = |i: usize| {
            h[i * ch..(i + 1) * ch]
                .iter()
                .map(|&s| s as f64)
                .sum::<f64>()
        };
        let score = |l: usize| {
            let (mut xy, mut yy) = (0.0, 0.0);
            for i in len - MATCH..len {
                // The latest samples count most: the continuation starts from them.
                let w = ((i + MATCH + 1 - len) as f64 / MATCH as f64).powi(2);
                let y = mono(i - l);
                xy += w * mono(i) * y;
                yy += w * y * y;
            }
            if yy > 0.0 {
                xy / yy.sqrt()
            } else {
                0.0
            }
        };
        let last = MAX_LAG.min(len - MATCH);
        let scores: Vec<f64> = (MIN_LAG..=last).map(score).collect();
        let k = (0..scores.len())
            .max_by(|&a, &b| scores[a].total_cmp(&scores[b]))
            .unwrap_or(0);
        // The lag to a fraction of a sample, from the peak's neighbours: a whole number of samples is a whole number
        // of periods of hardly any note (997 Hz is 48.14 samples), and the half sample it misses by is a step of up to
        // 0.065 rad in a tone at the splice.
        let frac = if k > 0 && k + 1 < scores.len() {
            let (a, b, c) = (scores[k - 1], scores[k], scores[k + 1]);
            let d = a - 2.0 * b + c;
            if d < 0.0 {
                (0.5 * (a - c) / d).clamp(-0.5, 0.5)
            } else {
                0.0
            }
        } else {
            0.0
        };
        let lag = (MIN_LAG + k) as f64 + frac;
        let (n, stretch) = match short {
            Some(us) if lag.round() * 1e6 / RATE as f64 <= 2.0 * us => (lag.round() as usize, true),
            _ => (packet, false),
        };
        // Gains at the frame's start and end: whole for 20 ms, then down to silence by 60 ms (as G.711's Appendix I
        // concealment: a few pitch periods repeated are not heard as such, a long buzz is).
        let gain =
            |k: usize| (1.0 - k.saturating_sub(4 * FRAME) as f64 / (8 * FRAME) as f64).max(0.0);
        let (g0, g1) = (gain(self.concealed), gain(self.concealed + n));
        // The history and its continuation as one signal, each new sample the one `lag` before it (Catmull-Rom
        // between the samples around that point).
        let mut sig: Vec<f64> = h.iter().map(|&v| v as f64).collect();
        // The continuation the next real frame fades in from: 5 ms, 10 ms after packets of 20 ms or more, whose decoder
        // takes longer to come back after a gap (libopus: -10 dB off in its first ms, -25 dB by its 5th, against -32
        // dB in the first ms with 5 ms packets): the phase step at the splice went from 0.19 to 0.08 rad.
        let tail = (packet / 2).clamp(FRAME, 2 * FRAME);
        for i in 0..n + tail {
            let x = (len + i) as f64 - lag;
            let j = x.floor() as usize;
            let t = x - j as f64;
            for c in 0..ch {
                let at = |n: usize| sig[n.min(len + i - 1) * ch + c];
                let (p0, p1, p2, p3) = (at(j - 1), at(j), at(j + 1), at(j + 2));
                let v = p1
                    + 0.5
                        * t
                        * (p2 - p0
                            + t * (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3
                                + t * (3.0 * (p1 - p2) + p3 - p0)));
                sig.push(v);
            }
        }
        let ext: Vec<i16> = sig[len * ch..]
            .iter()
            .map(|v| v.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16)
            .collect();
        frame.resize(n * ch, 0);
        for i in 0..n {
            let g = g0 + (g1 - g0) * i as f64 / n as f64;
            for c in 0..ch {
                frame[i * ch + c] = (ext[i * ch + c] as f64 * g) as i16;
            }
        }
        self.tail = ext[n * ch..]
            .iter()
            .map(|&v| (v as f64 * g1) as i16)
            .collect();
        (n, stretch)
    }

    /// One frame out of the fifo: the samples as they are, or, while a dropped or repeated sample is spread over
    /// SLIDE frames, read at FRAME ± 1/SLIDE samples a frame.
    fn render(&mut self, out: &mut [i16]) {
        let ch = self.ch;
        self.acc += self.rate * FRAME as f64;
        if self.slide == 0 {
            if self.acc >= 1.0 {
                self.acc -= 1.0;
                self.stats.dropped += 1;
                (self.slide, self.dir) = (SLIDE, 1.0);
            } else if self.acc <= -1.0 {
                self.acc += 1.0;
                self.stats.repeated += 1;
                (self.slide, self.dir) = (SLIDE, -1.0);
            }
        }
        let d = if self.slide > 0 {
            self.slide -= 1;
            self.dir / SLIDE as f64
        } else {
            0.0
        };
        let used = if self.frac == 0.0 && d == 0.0 {
            for (o, s) in out.iter_mut().zip(self.fifo.iter()) {
                *o = *s;
            }
            FRAME
        } else {
            // Catmull-Rom between the samples around each position: frac + k · (FRAME + d) / FRAME.
            let span = FRAME as f64 + d;
            let at = |i: i64, c: usize| -> f64 {
                if i < 0 {
                    self.prev[c] as f64
                } else {
                    self.fifo[(i as usize).min(self.fifo.len() / ch - 1) * ch + c] as f64
                }
            };
            for k in 0..FRAME {
                let x = self.frac + k as f64 * span / FRAME as f64;
                let i = x.floor() as i64;
                let t = x - i as f64;
                for c in 0..ch {
                    let (p0, p1, p2, p3) = (at(i - 1, c), at(i, c), at(i + 1, c), at(i + 2, c));
                    let v = p1
                        + 0.5
                            * t
                            * (p2 - p0
                                + t * (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3
                                    + t * (3.0 * (p1 - p2) + p3 - p0)));
                    out[k * ch + c] = v.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16;
                }
            }
            let end = self.frac + span;
            // Back on whole samples at the end of a slide (to the float's error).
            let end = if (end - end.round()).abs() < 1e-6 {
                end.round()
            } else {
                end
            };
            let used = end.floor();
            self.frac = end - used;
            used as usize
        };
        for c in 0..ch {
            self.prev[c] = self.fifo[(used - 1) * ch + c];
        }
        self.fifo.drain(..used * ch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    /// The sender: a 997 Hz tone at half scale, in 5 ms PCM packets, its clock `ppm` off.
    struct Tone {
        n: u64,
    }

    impl Tone {
        fn packet(&mut self) -> Vec<u8> {
            self.samples(FRAME)
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect()
        }

        /// The next `n` frames, stereo, interleaved.
        fn samples(&mut self, n: usize) -> Vec<i16> {
            let mut b = Vec::with_capacity(n * 2);
            for _ in 0..n {
                let v =
                    (0.5 * 32767.0 * (2.0 * PI * 997.0 * self.n as f64 / RATE as f64).sin()) as i16;
                b.extend_from_slice(&[v, v]);
                self.n += 1;
            }
            b
        }
    }

    /// What the sender sends: PCM, or Opus as Luch's senders encode it.
    #[derive(Clone, Copy, Debug)]
    enum Codec {
        Pcm,
        Opus,
    }

    /// A small seeded generator.
    pub(super) struct Rng(pub(super) u64);
    impl Rng {
        pub(super) fn next(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    struct Net {
        loss: f64,
        /// On the way: `base_us`, and up to 4 × `jitter_us` more (most packets much less).
        base_us: f64,
        jitter_us: f64,
        /// Each packet also carries copies of frames n−2 and n−4, as luchd sends them.
        red: bool,
        /// netem's `delay 5ms 10ms distribution pareto` (clipped at 45 ms) on top of 2 ms, in place of `jitter_us`.
        pareto: bool,
        /// Frames sent two at a time every 10 ms, as a sound card hands them out, in place of one every 5 ms.
        pairs: bool,
        /// Until this many seconds in, every packet this many µs longer on the way.
        step: (f64, f64),
        /// Stalls of a Wi-Fi link, as a Mac's showed them: until this many seconds in, every 5 to 20 s nothing gets
        /// through for 80 to 250 ms (seeded), and what was held back comes at its end in a burst, 50 µs apart.
        stalls: (f64, u64),
    }

    const STEADY: Net = Net {
        loss: 0.0,
        base_us: 1_000.0,
        jitter_us: 0.0,
        red: false,
        pareto: false,
        pairs: false,
        step: (0.0, 0.0),
        stalls: (0.0, 0),
    };

    /// `secs` of the tone through `net`, the sender `ppm` fast, played by a card on this receiver's clock; the
    /// left channel of what it played, and the stats.
    fn simulate(secs: f64, ppm: f64, net: Net) -> (Vec<f64>, Stats) {
        simulate_as(secs, ppm, net, Codec::Pcm, 5.0)
    }

    /// The same in `ms` packets of `codec`, with the copies a sender puts in for that length; None without libopus.
    fn simulate_as(secs: f64, ppm: f64, net: Net, codec: Codec, ms: f64) -> (Vec<f64>, Stats) {
        simulate_with(secs, ppm, net, codec, ms, |_, _| {})
    }

    /// The same, `watch` shown the playout after each frame played (at µs).
    fn simulate_with(
        secs: f64,
        ppm: f64,
        net: Net,
        codec: Codec,
        ms: f64,
        mut watch: impl FnMut(i64, &Playout),
    ) -> (Vec<f64>, Stats) {
        let mut enc = match codec {
            Codec::Opus => Some(crate::opus::Encoder::new(RATE, 2).expect("libopus")),
            Codec::Pcm => None,
        };
        let dec: Box<dyn Decode> = match codec {
            Codec::Opus => Box::new(Opus::new(crate::opus::Decoder::new(RATE, 2).unwrap())),
            Codec::Pcm => Box::new(Pcm),
        };
        let mut p = Playout::new(2, dec).with_frame_ms(ms);
        let frames = (ms * RATE as f64 / 1000.0) as usize;
        let len_us = ms * 1000.0;
        let back = luch_proto::red::distances(ms as u32);
        let mut tone = Tone { n: 0 };
        let mut rng = Rng(7);
        // Packets in flight: (arrival µs, seq, pts).
        let mut flight: Vec<(i64, u32, u32, Vec<u8>)> = Vec::new();
        // Every packet sent, for the copies.
        let mut all: Vec<(u32, Vec<u8>)> = Vec::new();
        let period = len_us / (1.0 + ppm / 1e6); // the sender's frame on the receiver's clock
        let (mut sent, mut seq) = (0.0f64, 0u32);
        let mut out = vec![0i16; FRAME * 2];
        let mut played = Vec::new();
        let mut now = 0i64;
        let end = (secs * 1e6) as i64;
        let stalls = stalls(net.stalls);
        let mut burst = 0i64;
        while now < end {
            while sent <= now as f64 {
                let pts = (seq as f64 * len_us) as u32 + 12_345;
                let pcm = tone.samples(frames);
                let data = match enc.as_mut() {
                    Some(e) => e.encode(&pcm),
                    None => pcm.iter().flat_map(|v| v.to_le_bytes()).collect(),
                };
                all.push((pts, data.clone()));
                if rng.next() >= net.loss {
                    let j = rng.next();
                    let delay = if net.pareto {
                        let x = 1.0 / (1.0 - j).powf(1.0 / 3.0);
                        2_000.0
                            + (5_000.0 + 10_000.0 * (x - 1.5) / 0.75f64.sqrt()).clamp(0.0, 45_000.0)
                    } else {
                        net.base_us + net.jitter_us * j * j * j * 4.0
                    };
                    // The first of a pair waits for the second.
                    let held = if net.pairs && seq % 2 == 0 {
                        period
                    } else {
                        0.0
                    };
                    let step = if sent < net.step.0 * 1e6 {
                        net.step.1
                    } else {
                        0.0
                    };
                    let mut at = sent + held + delay + step;
                    // Held back by a stall that the packet's way crosses: out at its end, behind those before it.
                    if let Some(&(_, to)) =
                        stalls.iter().find(|&&(from, to)| at > from && sent < to)
                    {
                        burst = if at < to { burst + 1 } else { burst };
                        at = at.max(to + net.base_us + 50.0 * burst as f64);
                    } else {
                        burst = 0;
                    }
                    flight.push((at as i64, seq, pts, data));
                }
                seq += 1;
                sent += period;
            }
            flight.sort_by_key(|f| f.0);
            while flight.first().is_some_and(|f| f.0 <= now) {
                let (at, s, pts, d) = flight.remove(0);
                p.push(s, pts, d, at);
                for &back in back.iter().filter(|&&b| net.red && s >= b) {
                    let (cpts, c) = &all[(s - back) as usize];
                    p.push_copy(
                        s - back,
                        *cpts,
                        c.clone(),
                        (back as f64 * len_us) as i64,
                        at,
                    );
                }
            }
            p.pull(&mut out, now, 0);
            played.extend(out.iter().step_by(2).map(|&v| v as f64 / 32768.0));
            watch(now, &p);
            now += FRAME_US;
        }
        (played, p.stats.clone())
    }

    /// `Net::stalls`' stalls: (from, to) in µs.
    fn stalls((secs, seed): (f64, u64)) -> Vec<(f64, f64)> {
        let mut v = Vec::new();
        let mut rng = Rng(seed | 1);
        let mut t = 0.0;
        loop {
            t += 5e6 + 15e6 * rng.next();
            if t >= secs * 1e6 {
                return v;
            }
            v.push((t, t + 80e3 + 170e3 * rng.next()));
        }
    }

    /// The discontinuities of a take (luch-latency's tone detector), its first second left out.
    fn analyse(x: &[f64]) -> luch_latency::tone::Report {
        luch_latency::tone::analyse(x, RATE, &Default::default())
    }

    #[test]
    fn a_steady_network_plays_the_tone_untouched_at_a_short_target() {
        let (x, s) = simulate(
            5.0,
            0.0,
            Net {
                loss: 0.0,
                jitter_us: 0.0,
                red: false,
                ..STEADY
            },
        );
        let r = analyse(&x);
        assert!(r.events.is_empty(), "{}", r.summary());
        assert!(r.thdn_db < -80.0, "the samples untouched: {}", r.summary());
        assert_eq!((s.plc, s.underruns, s.resyncs), (0, 0, 0), "{s:?}");
        assert!(s.dropped + s.repeated <= 2, "{s:?}");
        assert!(s.target_ms < 8.0, "{s:?}");
    }

    #[test]
    fn clock_drift_of_200_ppm_either_way_is_taken_up_without_a_click() {
        for ppm in [200.0, -200.0] {
            let (x, s) = simulate(
                60.0,
                ppm,
                Net {
                    loss: 0.0,
                    jitter_us: 2_000.0,
                    red: false,
                    ..STEADY
                },
            );
            let r = analyse(&x);
            assert!(r.events.is_empty(), "{ppm} ppm: {} {s:?}", r.summary());
            // 9.6 samples a second to take up, after the regulator has found the rate.
            let (want, got) = if ppm > 0.0 {
                (s.dropped, s.repeated)
            } else {
                (s.repeated, s.dropped)
            };
            assert!((450..=620).contains(&want), "{ppm} ppm: {s:?}");
            assert!(got < 20, "{ppm} ppm: {s:?}");
            assert_eq!(s.resyncs, 0, "{s:?}");
        }
    }

    #[test]
    fn lost_packets_are_concealed_without_a_click() {
        let (x, s) = simulate(
            30.0,
            100.0,
            Net {
                loss: 0.01,
                jitter_us: 3_000.0,
                red: false,
                ..STEADY
            },
        );
        let r = analyse(&x);
        assert!(s.plc > 40, "{s:?}");
        assert!(r.events.is_empty(), "{} {s:?}", r.summary());
    }

    /// The same network with copies in every packet: nearly every lost frame is played from its copy, and the target
    /// has grown by the nearest copy's 10 ms wait.
    #[test]
    fn lost_packets_are_played_from_their_copies() {
        let net = |red| Net {
            loss: 0.02,
            jitter_us: 2_000.0,
            red,
            ..STEADY
        };
        let (_, without) = simulate(30.0, 100.0, net(false));
        let (x, s) = simulate(30.0, 100.0, net(true));
        let r = analyse(&x);
        assert!(r.events.is_empty(), "{}", r.summary());
        assert_eq!(
            (without.repaired, s.resyncs, s.underruns),
            (0, 0, 0),
            "{s:?}"
        );
        // About 120 of 6000 lost: nearly all played from copies, a tenth as many concealed (lost or late).
        assert!(s.repaired > 100, "{s:?}");
        assert!(s.plc * 10 < without.plc, "{s:?} {without:?}");
        assert!(s.target_ms > without.target_ms + 9.0, "{s:?} {without:?}");
    }

    /// Heavy loss, with and without jitter, frames sent in pairs: a lost frame with nothing after it here yet (the
    /// second of a pair) is a loss, not a wait. Never an underrun, never a step in phase: the time made up while the
    /// target grows is whole lags of the sound (a 5 ms frame put in stepped it by 0.037 rad here). A dip is the
    /// fade of a concealment past 20 ms, five frames gone in a row.
    #[test]
    fn heavy_loss_never_stalls_or_clicks() {
        for loss in [0.05, 0.1] {
            for pareto in [false, true] {
                for red in [false, true] {
                    let net = Net {
                        loss,
                        red,
                        pareto,
                        pairs: true,
                        ..STEADY
                    };
                    let (x, s) = simulate(60.0, 200.0, net);
                    let r = analyse(&x);
                    let name = format!("loss {loss} jitter {pareto} copies {red}");
                    eprintln!("{name}: {} {s:?}", r.summary());
                    assert_eq!((s.underruns, s.resyncs), (0, 0), "{name}: {s:?}");
                    let clicks = r
                        .events
                        .iter()
                        .filter(|e| !matches!(e.kind, luch_latency::tone::Kind::Dip))
                        .count();
                    assert_eq!(clicks, 0, "{name}: {} {s:?}", r.summary());
                    assert!(r.worst_phase_rad < 0.02, "{name}: {} {s:?}", r.summary());
                }
            }
        }
    }

    #[test]
    fn the_target_follows_the_jitter_up_at_once_and_down_slowly() {
        let mut p = Playout::new(2, Box::new(Pcm));
        // Playing (no packet is pulled here): the target is kept steady.
        p.next = Some(0);
        let mut tone = Tone { n: 0 };
        for i in 0..400u32 {
            let late = if i == 300 { 30_000 } else { 0 };
            p.push(
                i,
                i * 5_000,
                tone.packet(),
                (i * 5_000) as i64 + 1_000 + late,
            );
        }
        assert!((p.stats.target_ms - 7.0).abs() < 0.5, "{:?}", p.stats);
        // Thirty packets 30 ms late in a row: above the 95th percentile of the 2 s.
        for i in 400..430u32 {
            p.push(i, i * 5_000, tone.packet(), (i * 5_000) as i64 + 31_000);
        }
        assert!(p.stats.target_ms > 35.0, "at once: {:?}", p.stats);
        let high = p.stats.target_ms;
        for i in 430..1_010u32 {
            p.push(i, i * 5_000, tone.packet(), (i * 5_000) as i64 + 1_000);
        }
        // 2.9 s later: down by 0.1 % of it at most, though the jitter is gone.
        assert!(p.stats.target_ms >= high - 3.0, "{:?}", p.stats);
    }

    /// Running dry with a sample more than a frame left (kept for the interpolation): one frame out, no more.
    #[test]
    fn running_dry_with_a_frame_and_a_sample_left() {
        let mut p = Playout::new(2, Box::new(Pcm));
        p.next = Some(5);
        p.concealed = STARVE;
        p.fifo.extend(std::iter::repeat_n(1000i16, (FRAME + 1) * 2));
        let mut out = vec![0i16; FRAME * 2];
        p.pull(&mut out, 0, 0);
        assert_eq!(out[0], 1000);
        assert!(p.fifo.is_empty());
        assert_eq!(p.stats.underruns, 1);
    }

    #[test]
    fn nothing_for_a_while_fades_out_once_and_starts_again() {
        let mut p = Playout::new(2, Box::new(Pcm));
        let mut tone = Tone { n: 0 };
        let mut out = vec![0i16; FRAME * 2];
        let mut now = 0i64;
        let mut seq = 0u32;
        let mut tail = Vec::new();
        for step in 0..600 {
            // 1 s of nothing from the sender in the middle.
            if !(200..400).contains(&step) {
                p.push(seq, seq * 5_000, tone.packet(), now + 1_000);
                seq += 1;
            }
            p.pull(&mut out, now, 0);
            if (195..215).contains(&step) {
                tail.extend(out.iter().step_by(2).copied());
            }
            now += FRAME_US;
        }
        assert_eq!(p.stats.underruns, 1, "{:?}", p.stats);
        assert!(p.next.is_some(), "playing again");
        // No step bigger than the tone's own on the way out.
        let steps = tail
            .windows(2)
            .map(|w| (w[1] as i32 - w[0] as i32).abs())
            .max()
            .unwrap();
        assert!(steps < 2_200, "{steps}");
    }

    #[test]
    fn a_late_packet_is_concealed_then_dropped_and_counted() {
        let mut p = Playout::new(2, Box::new(Pcm));
        let mut tone = Tone { n: 0 };
        let mut out = vec![0i16; FRAME * 2];
        let packets: Vec<Vec<u8>> = (0..100).map(|_| tone.packet()).collect();
        for (i, d) in packets.iter().enumerate() {
            let now = i as i64 * 5_000;
            if i != 80 {
                p.push(i as u32, now as u32, d.clone(), now);
            }
            p.pull(&mut out, now, 0);
        }
        assert_eq!(p.stats.plc, 1, "{:?}", p.stats);
        p.push(80, 400_000, packets[80].clone(), 500_000);
        assert_eq!(p.stats.late, 1);
    }

    #[test]
    fn a_new_stream_starts_over() {
        let mut p = Playout::new(2, Box::new(Pcm));
        let mut tone = Tone { n: 0 };
        for i in 0..10u32 {
            p.push(i, i * 5_000, tone.packet(), i as i64 * 5_000);
        }
        p.push(90_000, 7, tone.packet(), 50_000);
        assert_eq!(p.queue.len(), 1);
        assert_eq!(p.stats.resyncs, 1);
    }

    /// Every Opus frame length the protocol allows. A Mac sender sends 20 ms: decoded into 5 ms, each packet failed
    /// and was concealed (305 concealed, 614 resyncs in 30 s on a real link with 3 ms of jitter).
    const OPUS_MS: [f64; 6] = [2.5, 5.0, 10.0, 20.0, 40.0, 60.0];

    /// The tone's discontinuities that are the playout's. CELT in 2.5 ms frames is itself rough on a pure tone (THD+N
    /// -38 dB and a step of phase every few dozen ms, decoded straight from the encoder): there only the counts
    /// say whether the playout kept every packet.
    fn heard(ms: f64, r: &luch_latency::tone::Report) -> usize {
        if ms < 5.0 {
            0
        } else {
            r.events.len()
        }
    }

    fn have_opus() -> bool {
        let ok = crate::opus::Encoder::new(RATE, 2).is_ok();
        if !ok {
            eprintln!("no libopus here: the Opus tests are skipped");
        }
        ok
    }

    /// Runs `check` for each length, every result printed, and fails with all that failed.
    fn each(lengths: &[f64], check: impl Fn(f64) -> Result<String, String>) {
        let mut bad = Vec::new();
        for &ms in lengths {
            match check(ms) {
                Ok(line) => eprintln!("{line}"),
                Err(line) => {
                    eprintln!("FAILED {line}");
                    bad.push(line);
                }
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    fn short(s: &Stats) -> String {
        format!(
            "plc {} late {} repaired {} underruns {} resyncs {} skipped {} dropped {} repeated {} target {:.1} ms \
             jitter {:.1} ms",
            s.plc,
            s.late,
            s.repaired,
            s.underruns,
            s.resyncs,
            s.overflow_dropped,
            s.dropped,
            s.repeated,
            s.target_ms,
            s.jitter_ms
        )
    }

    /// A little jitter and a clock 100 ppm off: each length plays the tone untouched, every packet in its turn, at
    /// the same wait (the jitter, the card's 5 ms and the margin: never a packet's length more).
    #[test]
    fn opus_of_any_frame_length_plays_a_clean_tone() {
        if !have_opus() {
            return;
        }
        each(&OPUS_MS, |ms| {
            let net = Net {
                jitter_us: 2_000.0,
                ..STEADY
            };
            let (x, s) = simulate_as(20.0, 100.0, net, Codec::Opus, ms);
            let r = analyse(&x);
            let line = format!("{ms} ms: {} | {}", r.summary(), short(&s));
            // At the start, the packets that waited too long go (300 ms of them): after that, every one in its turn.
            let ok = heard(ms, &r) == 0
                && (s.plc, s.late, s.underruns, s.resyncs) == (0, 0, 0, 0)
                && (s.overflow_dropped as f64) * ms <= 300.0
                // 100 ppm: about 96 samples dropped in 20 s. With 60 ms packets the 2 s of jitter are 33 arrivals,
                // whose 95th percentile is nearly their latest: the target rises by a few ms, taken up by repeats.
                && s.dropped < 150
                && s.repeated < if ms < 60.0 { 10 } else { 200 }
                && s.target_ms < s.jitter_ms + 7.5;
            if ok {
                Ok(line)
            } else {
                Err(line)
            }
        });
    }

    /// PCM in other lengths than the senders' 5 ms (2.5 and 10 ms) plays as cleanly.
    #[test]
    fn pcm_of_other_lengths_plays_a_clean_tone() {
        each(&[2.5, 10.0], |ms| {
            let net = Net {
                jitter_us: 2_000.0,
                ..STEADY
            };
            let (x, s) = simulate_as(10.0, -100.0, net, Codec::Pcm, ms);
            let r = analyse(&x);
            let line = format!("{ms} ms: {} | {}", r.summary(), short(&s));
            let ok = r.events.is_empty() && (s.plc, s.underruns, s.resyncs) == (0, 0, 0);
            if ok {
                Ok(line)
            } else {
                Err(line)
            }
        });
    }

    /// Jitter of up to 20 ms (most packets within a few ms, as on a quiet Wi-Fi) and a clock 200 ppm off: every
    /// packet in its turn, no click. Then netem's pareto jitter (5 ms ± 10 ms, up to 45, each packet on its own, so
    /// reordered too): 1 to 2.5 % of the packets later than the target allowed (as with 5 ms ones), never dry, never
    /// a jump, no noise.
    /// A late 5 ms packet's concealment is not heard; a longer one's may be (a step of phase, a dip past 20 ms).
    #[test]
    fn opus_of_any_frame_length_rides_out_jitter() {
        if !have_opus() {
            return;
        }
        each(&OPUS_MS, |ms| {
            let net = Net {
                jitter_us: 5_000.0,
                ..STEADY
            };
            let (x, s) = simulate_as(30.0, 200.0, net, Codec::Opus, ms);
            let r = analyse(&x);
            let line = format!("{ms} ms: {} | {}", r.summary(), short(&s));
            // A few concealed at the start at most, while the target grows past the first arrivals' jitter (with long
            // packets, stretches of a lag or two that bring the sound to it).
            let ok = heard(ms, &r) == 0 && s.plc <= 3 && (s.underruns, s.resyncs) == (0, 0);
            if ok {
                Ok(line)
            } else {
                Err(line)
            }
        });
        each(&OPUS_MS, |ms| {
            let net = Net {
                pareto: true,
                ..STEADY
            };
            let (x, s) = simulate_as(30.0, 200.0, net, Codec::Opus, ms);
            let r = analyse(&x);
            let line = format!("pareto {ms} ms: {} | {}", r.summary(), short(&s));
            let sent = 30_000.0 / ms;
            let noise = r
                .events
                .iter()
                .filter(|e| matches!(e.kind, luch_latency::tone::Kind::Noise))
                .count();
            let ok = (ms < 5.0 || noise == 0 && (ms > 5.0 || r.events.is_empty()))
                && (s.underruns, s.resyncs) == (0, 0)
                && (s.plc as f64) < sent * 0.03;
            if ok {
                Ok(line)
            } else {
                Err(line)
            }
        });
    }

    /// 2 % lost with 2 ms of jitter, with copies and without. Without, each loss is concealed for the packet's own
    /// length, never noise or a stall: with 5 ms packets unheard, with 10 ms a step of phase under 0.1 rad now and
    /// then; with 20 ms and more, steps up to 0.1 to 0.3 rad and dips, as libopus itself takes 10 to 40 ms to come
    /// back after a gap in long frames. With copies (n−2 and n−4, n−1 and n−2, n−1, as senders put them in),
    /// all but a few are played from their copies, and the tone is clean at every length.
    #[test]
    fn opus_of_any_frame_length_conceals_or_repairs_losses() {
        if !have_opus() {
            return;
        }
        each(&OPUS_MS, |ms| {
            let net = |red| Net {
                loss: 0.02,
                jitter_us: 2_000.0,
                red,
                ..STEADY
            };
            let (x, without) = simulate_as(60.0, 100.0, net(false), Codec::Opus, ms);
            let (y, with) = simulate_as(60.0, 100.0, net(true), Codec::Opus, ms);
            let (r, q) = (analyse(&x), analyse(&y));
            let line = format!(
                "{ms} ms:\n  without {} | {}\n  with {} | {}",
                r.summary(),
                short(&without),
                q.summary(),
                short(&with)
            );
            let noise = |r: &luch_latency::tone::Report| {
                r.events
                    .iter()
                    .filter(|e| matches!(e.kind, luch_latency::tone::Kind::Noise))
                    .count()
            };
            let sent = 60_000.0 / ms;
            let clean = ms < 5.0
                || (noise(&r), noise(&q)) == (0, 0)
                    && (ms > 10.0 || r.worst_phase_rad < 0.1)
                    && heard(ms, &q) == 0;
            let ok = clean
                && [&without, &with]
                    .iter()
                    .all(|s| (s.underruns, s.resyncs) == (0, 0))
                // About 2 % of the packets lost, each concealed once.
                && (without.plc as f64) > sent * 0.01
                && (without.plc as f64) < sent * 0.04
                && with.repaired as f64 > sent * 0.01
                && with.plc * 5 < without.plc;
            if ok {
                Ok(line)
            } else {
                Err(line)
            }
        });
    }

    /// The network 30 ms quicker all at once, with packets longer than that: the playout is too late by less than a
    /// packet, so that much of the next one is left out (behind a fade), where a skip of whole packets would leave
    /// out none or 40 ms. Never a stall.
    #[test]
    fn a_jump_shorter_than_a_packet_leaves_out_part_of_one() {
        if !have_opus() {
            return;
        }
        for ms in [40.0, 60.0] {
            let net = Net {
                jitter_us: 1_000.0,
                step: (5.0, 30_000.0),
                ..STEADY
            };
            let (x, s) = simulate_as(15.0, 0.0, net, Codec::Opus, ms);
            let r = analyse(&x);
            let name = format!("{ms} ms: {} {s:?}", r.summary());
            eprintln!("{name}");
            assert_eq!((s.underruns, s.plc), (0, 0), "{name}");
            assert!(s.resyncs <= 1, "{name}");
            assert!(r.events.len() <= 3, "{name}");
        }
    }

    /// Wi-Fi that stalls, as a Mac's did on real runs (nothing through for 70 to 420 ms every few seconds to minutes,
    /// then all of it at once; 4 ms on the way otherwise): here 80 to 250 ms every 5 to 20 s for 90 s, then 150 s
    /// without one. Opus of 5, 10 and 20 ms with copies and without, and PCM.
    ///
    /// The first stall runs the sound dry: nothing was there to play. Its length is then held as a late packet's
    /// lateness is, so the stalls after it that are no longer are played through: no underrun, no click, nothing
    /// skipped. The wait is no more than the longest stall of the last minute needs; a minute after the last one it
    /// starts to fall, at 1 ms a second.
    ///
    /// Before, every stall ran it dry and it started again at the target of the last 2 s (a few ms): 4 to 7 underruns
    /// and a dozen clicks or more in each take.
    #[test]
    fn a_stall_is_played_through_once_its_length_is_held() {
        if !have_opus() {
            return;
        }
        const STALLS: (f64, u64) = (90.0, 23);
        const SECS: f64 = 240.0;
        let st = stalls(STALLS);
        // The stalls longer than any in the minute before: only these may run the sound dry.
        let longest = |i: usize| {
            st[..i]
                .iter()
                .filter(|p| st[i].1 - p.1 < HOLD_US as f64)
                .map(|p| p.1 - p.0)
                .fold(0.0, f64::max)
        };
        let records: Vec<usize> = (0..st.len())
            .filter(|&i| st[i].1 - st[i].0 > longest(i))
            .collect();
        // The longest of the last minute's stalls, held after the last.
        let last = st.last().unwrap();
        let held = st
            .iter()
            .filter(|p| last.1 - p.1 < HOLD_US as f64)
            .max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0)))
            .unwrap();
        let held_us = held.1 - held.0;
        let mut cases = vec![(Codec::Pcm, 5.0, false)];
        for ms in [5.0, 10.0, 20.0] {
            cases.extend([(Codec::Opus, ms, false), (Codec::Opus, ms, true)]);
        }
        let mut bad = Vec::new();
        for (codec, ms, red) in cases {
            let net = Net {
                base_us: 4_000.0,
                jitter_us: 250.0,
                red,
                stalls: STALLS,
                ..STEADY
            };
            // When each underrun came, and the target after the last stall, before the hold of the longest one ends,
            // and at the end.
            let (mut dry, mut runs) = (Vec::new(), 0);
            let mut at = [0.0; 3];
            let marks = [last.1 + 1e6, held.1 + 59e6, SECS * 1e6 - FRAME_US as f64];
            let (x, s) = simulate_with(SECS, 50.0, net, codec, ms, |now, p| {
                if p.stats.underruns > runs {
                    runs = p.stats.underruns;
                    dry.push(now as f64);
                }
                for (m, a) in marks.iter().zip(at.iter_mut()) {
                    if (now as f64 - m).abs() < FRAME_US as f64 / 2.0 {
                        *a = p.target / 1000.0;
                    }
                }
            });
            let r = analyse(&x);
            // Within a stall that was the longest of its minute, or just after it.
            let in_record = |t: f64| records.iter().any(|&i| t > st[i].0 && t < st[i].1 + 300e3);
            let stray_dry = dry.iter().filter(|&&t| !in_record(t)).count();
            let stray_clicks = r.events.iter().filter(|e| !in_record(e.at_s * 1e6)).count();
            let line = format!(
                "{codec:?} {ms} ms{}: {} stalls, {} longest of their minute | {} | {} | target {:.1} ms after the \
                 last stall, {:.1} as the hold ends, {:.1} at the end",
                if red { " with copies" } else { "" },
                st.len(),
                records.len(),
                r.summary(),
                short(&s),
                at[0],
                at[1],
                at[2]
            );
            let ok = stray_dry == 0
                && s.underruns as usize <= records.len()
                && stray_clicks == 0
                // It covers the longest stall, and not much more: up to a packet (the stall may have begun as one
                // was sent), the jitter's few ms, the card and the margin; with copies, the wait for one (packets
                // sent after the stall may come before the last of the burst, a copy before its frame). Held for a
                // minute, then falling.
                && at[0] * 1000.0 > held_us
                && at[0] * 1000.0 < held_us + ms * 1000.0 + 15_000.0 + if red { 20_000.0 } else { 0.0 }
                && at[1] * 1000.0 > held_us
                && at[2] < at[1] - 50.0;
            if ok {
                eprintln!("{line}");
            } else {
                eprintln!("FAILED {line} (underruns at {dry:?})");
                bad.push(line);
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }
}

#[cfg(test)]
mod replay {
    //! Arrivals recorded (or made up) beforehand, played on a model card: the same take every run.
    use super::tests::Rng;
    use super::*;
    use std::f64::consts::PI;

    /// Frame `seq` of a 997 Hz tone at half scale, as 5 ms of stereo PCM.
    pub fn tone(seq: u32) -> Vec<u8> {
        let mut b = Vec::with_capacity(FRAME * 4);
        for i in 0..FRAME as u64 {
            let n = seq as u64 * FRAME as u64 + i;
            let v = (0.5 * 32767.0 * (2.0 * PI * 997.0 * n as f64 / RATE as f64).sin()) as i16;
            b.extend_from_slice(&v.to_le_bytes());
            b.extend_from_slice(&v.to_le_bytes());
        }
        b
    }

    pub fn pts(seq: u32) -> u32 {
        seq * FRAME_US as u32 + 12_345
    }

    /// A sender's timer: `per` frames sent at once every `per` × 5 ms, each send up to `late_us` late (uniformly,
    /// never before the last one), then `net_us` on the way and up to `net_jitter_us` more for the whole send. The
    /// frames of one send come 30 µs apart. (arrival µs, seq), for `secs`.
    pub fn sends(
        secs: f64,
        per: u32,
        late_us: f64,
        net_us: f64,
        net_jitter_us: f64,
        seed: u64,
    ) -> Vec<(i64, u32)> {
        let mut rng = Rng(seed);
        let mut v = Vec::new();
        let mut last = 0.0f64;
        let mut seq = 0u32;
        while (seq as f64) * (FRAME_US as f64) < secs * 1e6 {
            let due = seq as f64 * FRAME_US as f64;
            last = last.max(due + late_us * rng.next());
            let at = last + net_us + net_jitter_us * rng.next();
            for k in 0..per {
                v.push((at as i64 + 30 * k as i64, seq + k));
            }
            seq += per;
        }
        v.sort_by_key(|a| a.0);
        v
    }

    /// The card: every `period` frames' worth of time from `phase_us`, it takes `period` frames at once. At the start
    /// it fills its 20 ms buffer: four frames more.
    pub struct Card {
        pub phase_us: i64,
        pub period: u32,
    }

    /// `arrivals` played on `card`, with copies of frames n−2 and n−4 in every packet if `red`: the left channel of
    /// what was played, and the stats.
    pub fn replay(arrivals: &[(i64, u32)], red: bool, card: Card) -> (Vec<f64>, Stats) {
        let mut p = Playout::new(2, Box::new(Pcm));
        let mut out = vec![0i16; FRAME * 2];
        let mut played = Vec::new();
        let end = arrivals.last().map_or(0, |a| a.0);
        let mut next = 0;
        let mut now = card.phase_us;
        while now < end {
            while next < arrivals.len() && arrivals[next].0 <= now {
                let (at, s) = arrivals[next];
                p.push(s, pts(s), tone(s), at);
                for back in [2, 4].into_iter().filter(|&b| red && s >= b) {
                    p.push_copy(
                        s - back,
                        pts(s - back),
                        tone(s - back),
                        back as i64 * FRAME_US,
                        at,
                    );
                }
                next += 1;
            }
            let fill = if now == card.phase_us { 4 } else { 0 };
            for _ in 0..card.period + fill {
                p.pull(&mut out, now, 0);
                played.extend(out.iter().step_by(2).map(|&v| v as f64 / 32768.0));
            }
            now += card.period as i64 * FRAME_US;
        }
        (played, p.stats.clone())
    }

    /// The take's discontinuities (luch-latency's tone detector), its first second left out.
    pub fn clicks(x: &[f64]) -> usize {
        luch_latency::tone::analyse(x, RATE, &Default::default())
            .events
            .len()
    }

    /// Copies on a network that loses nothing change nothing: none is played, none is measured as jitter or taken
    /// for a frame of its own, and the target waits for none. The same arrivals (a sender's timer late by up to
    /// 9 ms each send, a little network jitter) played with copies and without give the same sound and stats.
    #[test]
    fn copies_on_a_lossless_network_change_nothing() {
        for seed in [3, 11, 29] {
            let a = sends(30.0, 1, 9_000.0, 300.0, 500.0, seed);
            for phase_us in [0, 1_700, 3_900] {
                let card = || Card {
                    phase_us,
                    period: 1,
                };
                let (x, plain) = replay(&a, false, card());
                let (y, red) = replay(&a, true, card());
                assert_eq!(
                    format!("{plain:?}"),
                    format!("{red:?}"),
                    "seed {seed} phase {phase_us}"
                );
                assert!(x == y, "seed {seed} phase {phase_us}: the same sound");
                assert_eq!(
                    (red.repaired, red.late, red.underruns, red.resyncs),
                    (0, 0, 0, 0),
                    "{red:?}"
                );
                assert_eq!(clicks(&y), 0, "{red:?}");
            }
        }
    }

    /// Four 5 ms frames a send every 20 ms (PCM cut from a capture's 20 ms buffers), each send up to 9 ms late: the
    /// first of the four is 15 ms later than the last. The quantile is taken over sends, as late as their first frame,
    /// so the frames behind it change nothing (22.5 ms). Taken over packets it was 21.6 ms with all four in, 22.3 ms
    /// with two: the first frames' 80th and 90th percentiles.
    #[test]
    fn frames_that_come_together_are_one_arrival_for_the_quantile() {
        let jitter = |keep: &dyn Fn(u32) -> bool| {
            let mut p = Playout::new(2, Box::new(Pcm));
            for (at, s) in sends(10.0, 4, 9_000.0, 300.0, 0.0, 5) {
                if keep(s % 4) {
                    p.push(s, pts(s), tone(s), at);
                }
            }
            p.stats.jitter_ms
        };
        let (all, ends) = (jitter(&|_| true), jitter(&|k| k == 0 || k == 3));
        assert!((all - ends).abs() < 0.01 && all > 22.4, "{all} {ends}");
    }

    /// A card that takes 10 or 20 ms at a time has those frames pulled together, the last of them 5 or 15 ms before
    /// it is heard. The target covers the whole cycle. Before, it covered one frame: with 5 ms frames each up to 9 ms
    /// late, a 10 ms card concealed up to 1059 frames in 30 s, depending on its phase.
    #[test]
    fn a_card_that_takes_several_frames_at_once_has_them_all_in_time() {
        let a = sends(30.0, 1, 9_000.0, 300.0, 0.0, 11);
        for period in [2, 4] {
            for k in 0..10 {
                let phase_us = k * 500 * period as i64;
                let (x, s) = replay(&a, false, Card { phase_us, period });
                let name = format!("{} ms, phase {phase_us}: {s:?}", period * 5);
                assert_eq!((s.plc, s.underruns, s.resyncs), (0, 0, 0), "{name}");
                assert!(s.target_ms < 9.0 + 5.0 * period as f64 + 1.5, "{name}");
                if k == 0 {
                    assert_eq!(clicks(&x), 0, "{name}");
                }
            }
        }
    }

    /// PCM sent as a capture cuts it: four 5 ms frames at once every 20 ms, each send up to 9 ms late, 0.3 ms on the
    /// way, on a 5 ms card at ten phases. Nothing late, nothing concealed, no click, and the wait no longer than the
    /// four frames' 15 ms, the timer's 9 ms and the target's 5 + 2 ms. On seed 11 the worse phases concealed 41 to
    /// 78 frames in 30 s with the quantile over packets, 10 to 30 over arrivals, 4 with a 2 ms margin, and none with
    /// the start's extra wait.
    #[test]
    fn pcm_sent_four_frames_at_once_is_never_concealed() {
        for seed in [11, 12, 13] {
            let a = sends(30.0, 4, 9_000.0, 300.0, 0.0, seed);
            for k in 0..10 {
                let phase_us = k * 500;
                let (x, s) = replay(
                    &a,
                    false,
                    Card {
                        phase_us,
                        period: 1,
                    },
                );
                let name = format!("seed {seed} phase {phase_us}: {s:?}");
                assert_eq!(
                    (s.plc, s.late, s.underruns, s.resyncs),
                    (0, 0, 0, 0),
                    "{name}"
                );
                assert!(s.audio_ms_at(0.99) < 31.0, "{name}");
                if k == 0 {
                    assert_eq!(clicks(&x), 0, "{name}");
                }
            }
        }
    }

    /// 5 ms frames with a little jitter, and one a second 6 ms later than the rest (a sender's timer that slips now
    /// and then): only 0.5 % of the packets, below the quantile. Each came after its turn and was concealed: 30 in
    /// 30 s at most phases of the card. Its lateness is now held for a minute. The regulator takes the sound to the
    /// new target at up to 1 ms a second, so a few more are concealed on the way (6 at most), none after 15 s.
    #[test]
    fn a_late_packet_that_recurs_is_concealed_only_until_it_is_held() {
        let mut a = sends(30.0, 1, 1_000.0, 300.0, 0.0, 17);
        for (at, s) in a.iter_mut() {
            if *s % 200 == 100 {
                *at += 6_000;
            }
        }
        a.sort_by_key(|a| a.0);
        let first: Vec<_> = a.iter().copied().filter(|a| a.0 < 15_000_000).collect();
        for k in 0..10 {
            let card = || Card {
                phase_us: k * 500,
                period: 1,
            };
            let early = replay(&first, false, card()).1;
            let (x, s) = replay(&a, false, card());
            let name = format!("phase {}: {early:?}\n{s:?}", k * 500);
            assert!(s.plc <= 8 && s.plc == early.plc, "{name}");
            assert!(s.target_ms < 14.0, "{name}");
            assert_eq!(clicks(&x), 0, "{name}");
        }
    }

    /// One packet 100 ms late in a steady stream: it is concealed, and the target holds no more than 5 ms past the
    /// quantile for it, for a minute, then falls back by 1 ms a second.
    #[test]
    fn the_hold_is_capped_and_falls_after_a_minute() {
        let mut a = sends(90.0, 1, 1_000.0, 300.0, 0.0, 19);
        a.iter_mut()
            .filter(|a| a.1 == 1_000)
            .for_each(|a| a.0 += 100_000);
        a.sort_by_key(|a| a.0);
        let at = |secs: f64| {
            let until: Vec<_> = a
                .iter()
                .copied()
                .filter(|a| a.0 < (secs * 1e6) as i64)
                .collect();
            replay(
                &until,
                false,
                Card {
                    phase_us: 0,
                    period: 1,
                },
            )
            .1
        };
        let base = at(4.9);
        let (held, still, fallen) = (at(10.0), at(64.0), at(85.0));
        let name = format!("{base:?}\n{held:?}\n{still:?}\n{fallen:?}");
        assert_eq!((held.plc, held.late), (1, 1), "{name}");
        assert!(held.target_ms > base.target_ms + 3.0, "{name}");
        assert!(
            held.target_ms < base.jitter_ms + 5.0 + 7.5,
            "capped: {name}"
        );
        assert!(still.target_ms > base.target_ms + 3.0, "{name}");
        assert!(fallen.target_ms < base.target_ms + 0.5, "{name}");
        assert_eq!(
            (fallen.plc, fallen.underruns, fallen.resyncs),
            (1, 0, 0),
            "{name}"
        );
    }

    /// A sink that does not keep time yet (while it starts) takes frames as fast as they are made: dozens pulled at
    /// once are not a card's cycle. Before, the target grew by that many frames and shrank at 1 ms a second (to 8 s
    /// and 67 s in the loopback tests run in debug, where the sink took long to start).
    #[test]
    fn a_sink_that_takes_frames_as_fast_as_they_come_is_no_cycle() {
        let mut p = Playout::new(2, Box::new(Pcm));
        let mut out = vec![0i16; FRAME * 2];
        for s in 0..1_000u32 {
            let now = s as i64 * FRAME_US;
            p.push(s, pts(s), tone(s), now + 300);
            for _ in 0..if s < 200 { 20 } else { 1 } {
                p.pull(&mut out, now + 1_000, 0);
            }
        }
        assert!(p.stats.target_ms < 10.0, "{:?}", p.stats);
    }

    /// The packets of the first 100 ms read at once (they queued in the socket while the sound was set up), then a
    /// steady stream. Each packet of the heap is measured against the floor as it comes, which the heap itself lowers
    /// (each is less late than the one before), so it neither lifts the target nor fills the buffer for a hard skip
    /// later; the start drops what waited too long. Within 5 s the wait is the steady stream's. (This held before
    /// the arrivals were grouped too.)
    #[test]
    fn a_heap_of_packets_at_the_start_leaves_no_lasting_delay() {
        let mut rng = Rng(9);
        let a: Vec<(i64, u32)> = (0..6_000u32)
            .map(|s| match s {
                0..20 => (100_000 + 30 * s as i64, s),
                _ => (
                    (s as f64 * 5_000.0 + 300.0 + 1_000.0 * rng.next()) as i64,
                    s,
                ),
            })
            .collect();
        let early = replay(
            &a[..1_000],
            false,
            Card {
                phase_us: 0,
                period: 1,
            },
        )
        .1;
        let (x, s) = replay(
            &a,
            false,
            Card {
                phase_us: 0,
                period: 1,
            },
        );
        let name = format!("{early:?} {s:?}");
        assert_eq!((s.plc, s.underruns, s.resyncs), (0, 0, 0), "{name}");
        assert!(early.target_ms < 10.0 && s.target_ms < 9.0, "{name}");
        assert!(s.audio_ms_at(0.99) < 9.0, "{name}");
        assert_eq!(clicks(&x), 0, "{name}");
    }
}
