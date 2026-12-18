//! The sound's playout: packets in as they arrive, 5 ms of sound out each time the sound card has room. Between the
//! two, a jitter buffer just long enough for this network, kept there by a regulator that also takes up the drift
//! between the sender's clock and the sound card's. The same algorithm as the Android receiver's group playout
//! (sync/AudioPlayout.java) and the web receiver's (web.html), see docs/audio.md:
//!
//! - **How long to wait.** Each packet's lag behind its pts (arrival − pts, on two clocks, so up to a constant) is
//!   measured against the floor, the lag of the fastest packets (it follows them down at once and rises slowly, so it
//!   tracks the drift between the clocks). Packets that come at once are one arrival, as late as the first of them.
//!   The target covers the larger of the 95th percentile of that jitter over the last 2 s and, as WebRTC's NetEq
//!   keeps it, the 95th percentile of the latest arrival of each half second over the last 30 s; never more than
//!   30 ms (`with_max_wait`). Then the card's cycle (the frames it takes at once: 5 ms or more) and 2 ms. It grows at
//!   once and shrinks by at most 1 % of the time passed.
//! - **Keeping to it.** Before each packet is decoded its own wait (now − pts − floor) is compared with the target.
//!   A PI controller turns the error into a rate of single samples to drop or repeat, at most 0.1 % (inaudible).
//!   Each one is spread over 20 ms by interpolation (the fifo read a quarter sample a frame faster or slower), so even
//!   a pure tone keeps its phase smooth; the frames in between are the sender's samples untouched. Later than the
//!   target by a whole period of the sound or more, one period (10 to 15 ms) is left out, cross-faded, at most every
//!   100 ms (every 30 ms beyond 50 ms late): NetEq's "accelerate". Beyond 120 ms it skips at once, cross-faded; too
//!   soon by 20 ms, it fades out and waits in silence.
//! - **A packet not there in time.** With nothing at all here (a stall, or a loss with nothing after it yet), the
//!   sound is stretched a whole period at a time from the sound before it (NetEq's "expand"), and what comes is
//!   played, not dropped: what that added is caught up by leaving periods out. With packets after it here, it is
//!   concealed for its own length and skipped, unless its copy is still on the way (below). The concealment repeats a stretch 10 to 15 ms back that matches the
//!   last 5 ms, at full level for 30 ms, then fading out by 90 ms, when the sound stops (an underrun) to start again
//!   at the target. The sound that goes into a continuation is blended into it over 2 ms, and the continuation into
//!   the next real frame.
//! - **No step.** The gain moves by 1/240 a sample at most: every start, stop, skip and concealment's fade takes
//!   5 ms or more, every jump is a cross-fade, as ALVR's playout does them.
//! - **Copies.** A sender may put copies of earlier frames into each packet (PROTOCOL.md 4, audio): one that has not
//!   come is played from its copy instead of being concealed. While losses come (a copy that came before its frame,
//!   in the last 30 s), the target also covers the wait for the nearest copy (10 ms for 5 ms frames, which come again
//!   two packets later). With copies sent, a frame not here whose nearest copy's packet has not come either is
//!   waited for as a stall is (stretched), the first loss of a stream too, for at most the copy's distance and the
//!   network's cap (10 + 30 ms): with a few ms of jitter the packets behind a lost frame come before its turn, its
//!   copy just after it (before December 2026 it was concealed, and its copy thrown away as late).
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
/// Beyond this error (too soon) the playout puts in silence at once instead of sliding (µs).
const HARD_US: f64 = 20_000.0;
/// The gain moves at most this many samples from silence to whole: every start, end, jump and concealment's fade
/// takes 5 ms at least, as ALVR's batches of 10 ms do. Steps of a sample or a few, as when a fade had only what was
/// left of a packet, were clicks (100 in 150 s of stalls before).
const FADE: usize = 240;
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
/// Samples a channel concealed in a row, with nothing waiting, before the sound stops: 90 ms, when the
/// concealment has faded out (`plc_gain`).
const STARVE: usize = 18 * FRAME;
/// The samples a continuation's start is overlapped with (2 ms: a quarter of a period of 125 Hz).
const SPLICE: usize = 96;
/// Real sound needed since a start before a stall is stretched over: less, and the period found is of the decoder's
/// first milliseconds and the fade in (on real runs, a stall just after a start then repeated a step every period,
/// -17 dB, or played the history back and forth). It fades out instead: a soft gap.
const HEARD: usize = 8 * FRAME;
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
/// The network's lateness over a longer memory, as WebRTC's NetEq keeps it: the latest arrival of each SLOT_US, the
/// last SLOTS of them (30 s), and their 95th percentile. A Wi-Fi link that stalls for 40 to 80 ms every second or so
/// has a stall in most slots, so the target covers them; one late packet or one long stall a minute is in too few
/// slots, so it is concealed instead of kept as a delay.
const SLOT_US: i64 = 500_000;
const SLOTS: usize = 60;
/// The floor goes up when no packet has come within this of it for half a second (µs).
const REBASE_US: f64 = 2_000.0;
/// The network's part of the wait is never more than this (µs, `with_max_wait`): what a longer stall leaves is
/// concealed, then caught up. ITU-R BT.1359 allows sound up to about 100 ms behind the picture before it is noticed;
/// the device's buffer (20 to 40 ms) comes on top.
const MAX_WAIT_US: f64 = 30_000.0;
/// How fast the target falls, a share of the time passed (1 %: 10 ms a second). The playout follows it by leaving
/// out periods of the sound.
const SHRINK: f64 = 0.01;
/// At most one period left out this often (µs), while the sound is late by less than FAST_US; beyond, every
/// ACCEL_FAST_US (NetEq's "fast accelerate"). Beyond HARD_LATE_US late it skips at once, cross-faded.
const ACCEL_EVERY_US: i64 = 100_000;
const ACCEL_FAST_US: i64 = 30_000;
const FAST_US: f64 = 50_000.0;
const HARD_LATE_US: f64 = 120_000.0;
/// After a frame was lost, the target covers the wait for a copy this long (µs).
const RED_WAIT_FOR_US: i64 = 30_000_000;

/// The concealment's level after `k` samples a channel concealed in a row: whole for 30 ms, then down to silence by
/// 90 ms. A few pitch periods repeated are not heard as such, a long buzz is (G.711 Appendix I fades after 10 ms,
/// libopus's own concealment keeps a pitch for about 100 ms); for music nothing conceals much longer.
fn plc_gain(k: usize) -> f64 {
    (1.0 - k.saturating_sub(6 * FRAME) as f64 / (12 * FRAME) as f64).max(0.0)
}

/// The gain a sample on from `g`, heading for `want`: never more than 1/FADE a sample.
fn step_gain(g: f64, want: f64) -> f64 {
    let d = 1.0 / FADE as f64;
    if want > g {
        (g + d).min(want)
    } else {
        (g - d).max(want)
    }
}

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
    /// Frames played from a copy in a later packet or brought back by the code (PROTOCOL.md 4, audio), the frame
    /// itself lost or late; and of those, the ones the code brought back.
    pub repaired: u32,
    pub repaired_code: u32,
    /// Sound made up in place of frames that were lost or too late (ms), and stretched while nothing was here (ms):
    /// `plc` and `stretched` count the same in frames, whatever their length.
    pub concealed_ms: f64,
    pub stretched_ms: f64,
    /// Arrival to the speaker of every packet played since the start: the session's own p50 and p95, where
    /// `audio_ms` is the last 2 s.
    pub lag: Lag,
    /// Of `plc`, frames concealed while nothing at all was here: the packet awaited was played after them, later.
    pub stretched: u32,
    /// Samples dropped and repeated by the regulator.
    pub dropped: u32,
    pub repeated: u32,
    /// Jumps of more than 20 ms (skips and silences with fades).
    pub resyncs: u32,
    /// Periods of the sound left out to catch up (each 10 to 15 ms, cross-faded).
    pub accelerated: u32,
    /// The wait the jitter buffer aims for, and the jitter's 95th percentile, in ms.
    pub target_ms: f64,
    pub jitter_ms: f64,
    /// Arrival to the speaker of each packet over the last 2 s: the jitter buffer, the decoded sound waiting, and what
    /// lies after (`pull`'s `ahead_us`), in ms.
    pub audio_ms: VecDeque<f32>,
}

/// The most lag (ms) the session's histogram tells apart.
const LAG_MS: usize = 500;

/// How long packets took from arrival to the speaker over a whole session: a count for each whole ms, the last one
/// for `LAG_MS` and beyond. A session of any length costs the same 2 kB.
#[derive(Default, Clone)]
pub struct Lag(Vec<u32>);

impl Lag {
    fn add(&mut self, ms: f64) {
        if self.0.is_empty() {
            self.0 = vec![0; LAG_MS + 1];
        }
        self.0[(ms.max(0.0) as usize).min(LAG_MS)] += 1;
    }

    /// The `p`th fraction (ms; 0 before any packet was played).
    pub fn at(&self, p: f64) -> f64 {
        let total: u64 = self.0.iter().map(|&n| n as u64).sum();
        if total == 0 {
            return 0.0;
        }
        let want = ((total - 1) as f64 * p).round() as u64;
        let mut seen = 0u64;
        for (ms, &n) in self.0.iter().enumerate() {
            seen += n as u64;
            if seen > want {
                return ms as f64;
            }
        }
        LAG_MS as f64
    }
}

impl std::fmt::Debug for Lag {
    /// The two figures the stats give, not five hundred counts.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "p50 {} p95 {}", self.at(0.5), self.at(0.95))
    }
}

impl Stats {
    /// The `p`th fraction of the lag over the whole session (ms; 0 before any packet was played).
    pub fn lag_ms_at(&self, p: f64) -> f64 {
        self.lag.at(p)
    }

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
    /// From a copy in a later packet, or brought back by the code.
    copy: bool,
    code: bool,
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
    /// Samples a channel of real sound since the start: too few to go on from (`HEARD`), a stall fades out.
    heard: usize,
    tail: Vec<i16>,
    /// The gain the samples go into the fifo with: it heads for 1, for the concealment's level while concealing, for
    /// 0 before a silence, by 1/FADE a sample at most. The next frame's first `trim` frames are left out.
    gain: f64,
    trim: usize,
    /// How far behind its packet the nearest copy comes (µs; 0 before any), when a copy last came before its frame
    /// (a loss), and the last frame played or concealed (a copy of it or one before is of no use, also while stopped).
    red_wait: f64,
    fed: Option<i64>,
    last_gap: Option<i64>,
    /// The frames that came in their own packets, bit k for `last_seq` − k.
    seen: u64,
    /// The latest arrival of each of the last SLOTS slots: (when the slot began, µs late).
    slots: VecDeque<(i64, f64)>,
    /// Since when no packet has come within REBASE_US of the floor, and the least late of them.
    rebase: Option<(i64, f64)>,
    pub stats: Stats,
    frame: Vec<i16>,
    spare: Vec<i16>,
    /// The sender's frame length (`start.audio.frame_ms`), and the last packet's, in samples a channel: how long a
    /// packet that never came is.
    nominal: usize,
    packet: usize,
    /// The most the network's part of the wait may be (µs), how fast the target may fall (µs a µs), and beyond what
    /// lateness the playout skips at once (µs) rather than leaving out periods.
    max_wait: f64,
    shrink: f64,
    hard_us: f64,
    /// When a period was last left out.
    last_accel: Option<i64>,
    /// How many times the lag was searched for (a few hundred thousand multiplications each): for the tests.
    searches: std::cell::Cell<u32>,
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
            heard: 0,
            tail: Vec::new(),
            gain: 0.0,
            trim: 0,
            red_wait: 0.0,
            fed: None,
            last_gap: None,
            seen: 0,
            slots: VecDeque::new(),
            rebase: None,
            stats: Stats::default(),
            frame: vec![0; MAX_PACKET * channels.max(1)],
            spare: Vec::new(),
            nominal: FRAME,
            packet: FRAME,
            max_wait: MAX_WAIT_US,
            shrink: SHRINK,
            hard_us: HARD_LATE_US,
            last_accel: None,
            searches: std::cell::Cell::new(0),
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

    /// The most the network's part of the wait may be (ms; 30 when not said). More rides out longer stalls whole, at
    /// that much more delay.
    pub fn with_max_wait(mut self, ms: f64) -> Playout {
        self.max_wait = ms.max(0.0) * 1000.0;
        self
    }

    /// How fast the target falls (a share of the time passed), and the skip's threshold (ms): for the tests.
    #[cfg(test)]
    fn with_tuning(mut self, shrink: f64, hard_ms: f64) -> Playout {
        (self.shrink, self.hard_us) = (shrink, hard_ms * 1000.0);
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
        self.measure(p, now);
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
                code: false,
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
        self.push_repair(seq, pts, data, back_us, now, false)
    }

    /// A frame the sliding-window code brought back with a packet arriving now (PROTOCOL.md 4, audio, "The code"):
    /// it waits in the frame's place as a copy does. `wait_us` is how long the session waits for a frame to come
    /// back (`start`'s `audio.repair`: one frame's length unless told), where a copy's is how far back it is.
    pub fn push_code(&mut self, seq: u32, pts: u32, data: Vec<u8>, wait_us: i64, now: i64) {
        self.push_repair(seq, pts, data, wait_us, now, true)
    }

    fn push_repair(
        &mut self,
        seq: u32,
        pts: u32,
        data: Vec<u8>,
        back_us: i64,
        now: i64,
        code: bool,
    ) {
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
            code,
        };
        self.queue.insert(s, packet);
    }

    fn restart(&mut self) {
        // What is waiting plays out, fading to silence, before the new stream starts.
        self.fade_out();
        let (fifo, prev) = (std::mem::take(&mut self.fifo), self.prev.clone());
        let stats = std::mem::take(&mut self.stats);
        let fresh = Playout::new(self.ch, std::mem::replace(&mut self.dec, Box::new(Pcm)));
        let (nominal, tuning) = (self.nominal, (self.max_wait, self.shrink, self.hard_us));
        *self = fresh;
        (self.nominal, self.packet) = (nominal, nominal);
        (self.max_wait, self.shrink, self.hard_us) = tuning;
        (self.fifo, self.prev) = (fifo, prev);
        self.stats = stats;
        self.stats.resyncs += 1;
    }

    /// The jitter of a packet arriving now, and the target from it.
    fn measure(&mut self, pts: i64, now: i64) {
        let lag = (now - pts) as f64;
        let floor = match self.floor {
            Some((f, at)) => (f + FLOOR_RISE * (now - at) as f64).min(lag),
            None => lag,
        };
        if (lag - floor).abs() > 1e6 && self.floor.is_some() {
            // A second off the floor: the sender's clock was set anew, not a network. Measured from here.
            self.floor = Some((lag, now));
            self.jitter.clear();
            self.slots.clear();
            return;
        }
        // A network slower for good (a longer way, a sender that paused and went on with its pts): no packet has come
        // within REBASE_US of the floor for half a second. The floor goes up to the least of them; else, with the wait
        // capped, every packet would be too late for it.
        let floor = match self.rebase {
            Some((since, least)) if lag - floor > REBASE_US => {
                let least = least.min(lag - floor);
                if now - since >= SLOT_US {
                    self.rebase = None;
                    let up = least;
                    self.jitter
                        .iter_mut()
                        .for_each(|j| j.1 = (j.1 - up).max(0.0));
                    self.slots
                        .iter_mut()
                        .for_each(|j| j.1 = (j.1 - up).max(0.0));
                    floor + up
                } else {
                    self.rebase = Some((since, least));
                    floor
                }
            }
            _ if lag - floor > REBASE_US => {
                self.rebase = Some((now, lag - floor));
                floor
            }
            _ => {
                self.rebase = None;
                floor
            }
        };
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
        // The slots: each one's latest, the last 30 s of them, and their 95th percentile. The jitter of the last 2 s
        // still counts at once (within a slot, the slot's own latest does too).
        let late = lag - floor;
        match self.slots.back_mut() {
            Some(w) if now - w.0 < SLOT_US => w.1 = w.1.max(late),
            _ => self.slots.push_back((now, late)),
        }
        while self.slots.len() > SLOTS {
            self.slots.pop_front();
        }
        // The 95th percentile of 60: the fourth latest slot (none while there are fewer than four).
        let mut w: Vec<f64> = self.slots.iter().map(|w| w.1).collect();
        w.sort_by(|a, b| b.total_cmp(a));
        let slow = w
            .get(SLOTS - 1 - ((SLOTS - 1) as f64 * QUANTILE).round() as usize)
            .copied()
            .unwrap_or(0.0);
        // A packet is decoded when the frame its first sample falls in is taken: up to a frame before it is heard, and
        // a card that takes several frames a cycle takes them all at the first. While losses come, a lost frame's copy
        // is waited for too.
        let losing = self.last_gap.is_some_and(|g| now - g < RED_WAIT_FOR_US);
        let red = if losing { self.red_wait } else { 0.0 };
        // Before the sound starts, the quantile is of a few dozen arrivals, and the seconds after often lie higher:
        // the regulator follows a growing target at 1 ms a second. So the start waits a tenth of the quantile more, which
        // the target then sheds as fast as the regulator follows (nothing on a steady network).
        let starting = if self.next.is_none() { START * q } else { 0.0 };
        let want = q.max(slow).min(self.max_wait)
            + (self.cycle() * FRAME_US as u32) as f64
            + MARGIN_US
            + red
            + starting;
        let shrunk = match self.target_at {
            Some(at) => self.target - self.shrink * (now - at).max(0) as f64,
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
        self.stats.jitter_ms = q.max(slow) / 1000.0;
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
        // Stopped: what is left plays out first (it ends in a fade to silence), then the sound may start again.
        if self.next.is_none() && (!self.fifo.is_empty() || !self.start(now)) {
            self.drain(out);
            return;
        }
        // Enough for this frame, a dropped sample and the interpolation's look ahead.
        while self.fifo.len() < (FRAME + 3) * self.ch && self.next.is_some() {
            self.feed(now, ahead_us);
        }
        if self.fifo.len() < (FRAME + 2) * self.ch {
            self.drain(out);
            return;
        }
        self.render(out);
    }

    /// Ran dry: up to a frame of what is left (the fade out of an underrun, a restart), then silence.
    fn drain(&mut self, out: &mut [i16]) {
        (self.slide, self.frac) = (0, 0.0);
        out.fill(0);
        let n = self.fifo.len().min(out.len());
        for (o, s) in out.iter_mut().zip(self.fifo.drain(..n)) {
            *o = s;
        }
        // A sample or two, kept for the interpolation: nothing to play them with.
        if self.fifo.len() < 3 * self.ch {
            self.fifo.clear();
        }
        if let Some(last) = out.chunks_exact(self.ch).nth((n / self.ch).max(1) - 1) {
            self.prev.copy_from_slice(last);
        }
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
            // From silence: the gain rises from where it is (0 after an underrun's fade). The history before the
            // silence is no sound to go on from: a period found across the two would not be one.
            self.hist.clear();
            self.trim = (e * RATE as f64 / 1e6) as usize;
            self.integral = 0.0;
            self.rate = 0.0;
            self.last_ctl = None;
            self.concealed = 0;
            self.heard = 0;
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
        // Concealed: how many samples were before this frame (its gain follows the concealment's).
        let mut plc = None;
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
                    // A cross-fade, as ALVR's on an overflow: the sound before goes on (extrapolated) into the
                    // first of the packet played next, which takes over from it.
                    self.tail = self.continuation(self.tail_len());
                    // From this packet's start, after what the start already leaves out of it; or the next's.
                    self.trim = if k > 0 { n } else { self.trim + n };
                    if k > 0 {
                        // The decoder still decodes them, unheard: its state goes on as the encoder's did, and the
                        // packet played next decodes as if nothing was left out.
                        let mut spare = std::mem::take(&mut self.spare);
                        spare.resize(MAX_PACKET * self.ch, 0);
                        self.dec.decode(Some(&p.data), &mut spare);
                        for s in seq + 1..seq + k {
                            let q = self.queue.remove(&s);
                            self.dec.decode(q.as_ref().map(|q| &q.data[..]), &mut spare);
                        }
                        self.spare = spare;
                        self.stats.overflow_dropped += k as u32;
                        self.next = Some(seq + k);
                        self.frame = frame;
                        return;
                    }
                }
                Act::Silence(n) => {
                    // Faded out (the sound before goes on as it fades), the rest silent, and the gain rises again
                    // with the packet.
                    let m = self.fade_out();
                    self.hist.clear();
                    self.fifo
                        .extend(std::iter::repeat_n(0, n.saturating_sub(m) * self.ch));
                }
                Act::Play => {}
            }
            // Whole frames of all channels.
            let n = self.dec.decode(Some(&p.data), &mut frame) / self.ch;
            if n == 0 {
                plc = Some(self.concealed);
                let (n, _) = self.conceal(&mut frame, None);
                self.concealed += n;
            } else {
                frame.truncate(n * self.ch);
                self.packet = n;
                self.concealed = 0;
            }
            if p.copy {
                self.stats.repaired += 1;
            }
            if p.code {
                self.stats.repaired_code += 1;
            }
            let ms = ((now - p.arrival) as f64 + waiting_us + ahead_us as f64) / 1000.0;
            self.stats.audio_ms.push_back(ms as f32);
            self.stats.lag.add(ms);
            // The last 2 s of packets.
            let keep = (2.0 * RATE as f64 / self.packet as f64).round().max(1.0) as usize;
            while self.stats.audio_ms.len() > keep {
                self.stats.audio_ms.pop_front();
            }
        } else if self.queue.is_empty()
            && (self.concealed >= STARVE.max(2 * self.packet)
                || self.heard < HEARD.min(self.packet))
        {
            // Nothing for 90 ms (two packets, if longer), or nothing here this soon after a start: the sound fades out
            // the rest of the way, over 5 ms at most; start again at the target when packets come. One long packet lost is no underrun: the next is due as
            // the concealment ends.
            self.stats.underruns += 1;
            self.next = None;
            self.fade_out();
            self.frame = frame;
            return;
        } else {
            self.stats.plc += 1;
            // Nothing at all is here: the packet is late (a stall), or lost with nothing after it yet. It is waited
            // for, the sound stretched by a whole period at a time (NetEq's "expand"), so that whatever comes is
            // played, not thrown away as late; what that adds is caught up after by leaving periods out. With
            // packets after it here, it was lost (or comes later than they): concealed for its length, and skipped;
            // unless copies are sent and its copy is still on the way (`copy_to_come`): that is waited for the same way.
            let expand = self.queue.is_empty() || self.copy_to_come(seq);
            plc = Some(self.concealed);
            let (n, stretch) = self.conceal(&mut frame, expand.then_some(f64::INFINITY));
            self.concealed += n;
            if !stretch {
                // The decoder is given the last packet again for the one it misses (none for a stretch: the packet
                // it misses is still to come).
                let packet = self.packet * self.ch;
                let mut spare = std::mem::take(&mut self.spare);
                spare.resize(packet, 0);
                self.dec.decode(None, &mut spare);
                self.spare = spare;
            }
            let made_ms = n as f64 * 1000.0 / RATE as f64;
            if stretch {
                self.error += n as f64 * 1e6 / RATE as f64;
                self.stats.stretched += 1;
                self.stats.stretched_ms += made_ms;
                hold = true;
            } else {
                self.stats.concealed_ms += made_ms;
            }
        }
        if !hold {
            self.next = Some(seq + 1);
            self.fed = Some(seq);
        }
        // Never the whole packet.
        let len = frame.len() / self.ch;
        // (What a start or a skip leaves out is of the packet's own sound: a concealment goes on from the sound before
        // it, and a part of it left out would be a jump.)
        let trim = std::mem::take(&mut self.trim);
        let from = if plc.is_some() {
            0
        } else {
            trim.min(len.saturating_sub(1)) * self.ch
        };
        // The sound before (a concealment's, or a skip's) goes on into the first that is heard.
        if plc.is_none() {
            self.mend(&mut frame[from..]);
        }
        // The history is the sound as decoded or concealed, before any gain: what it goes on from has no fade in it.
        self.hist.extend(frame[from..].iter().copied());
        while self.hist.len() > HISTORY * self.ch {
            self.hist.pop_front();
        }
        if plc.is_none() {
            // (The whole packet: one longer than HEARD is enough on its own, trimmed or not.)
            self.heard += len;
        }
        self.put(&frame[from..], plc);
        self.frame = frame;
    }

    /// With copies sent (`red_wait`: the nearest one's distance), whether frame `seq` may still come as a copy: the
    /// packet that carries its nearest copy has not come, nor any after it. The target covers that wait only while
    /// losses come, and once the regulator has followed it (1 ms a second): until then, with jitter, the packets right
    /// behind the lost one are here before its turn and it was concealed, its copy coming a few ms later and thrown
    /// away. With 4 to 5 ms of jitter none of the first 19 losses of a stream was played from its copy. Not only while
    /// losses come: the first loss of a stream is waited for too. Waited for no longer than the copy's distance and
    /// the most the network's part of the target may be (10 + 30 ms; the concealment holds its full level for 30 ms):
    /// a carrier lost as well, or a network gone quiet with a packet behind the lost frame here, ends in a
    /// concealment, not in a stretch without end.
    fn copy_to_come(&self, seq: i64) -> bool {
        let waited_us = self.concealed as f64 * 1e6 / RATE as f64;
        if self.red_wait <= 0.0 || waited_us >= self.red_wait + self.max_wait {
            return false;
        }
        let len_us = self.packet as f64 * 1e6 / RATE as f64;
        let carrier = seq + (self.red_wait / len_us).round().max(1.0) as i64;
        self.last_seq.is_some_and(|l| l < carrier)
    }

    /// Samples into the fifo, the gain heading for the concealment's level (`plc`: samples concealed before these) or
    /// for 1, by 1/FADE a sample at most.
    fn put(&mut self, frame: &[i16], plc: Option<usize>) {
        let ch = self.ch;
        for (i, f) in frame.chunks_exact(ch).enumerate() {
            let want = plc.map_or(1.0, |k| plc_gain(k + i));
            self.gain = step_gain(self.gain, want);
            self.fifo
                .extend(f.iter().map(|&v| (v as f64 * self.gain).round() as i16));
        }
    }

    /// The sound goes on (extrapolated) as the gain falls to 0, by 1/FADE a sample: the samples it took (FADE at most).
    fn fade_out(&mut self) -> usize {
        let n = (self.gain * FADE as f64).ceil() as usize;
        let more = self.continuation(n);
        for f in more.chunks_exact(self.ch) {
            self.gain = step_gain(self.gain, 0.0);
            self.fifo
                .extend(f.iter().map(|&v| (v as f64 * self.gain).round() as i16));
        }
        self.gain = 0.0;
        self.tail.clear();
        n
    }

    /// How much of the sound before a real frame fades into it: 5 ms, 10 ms before packets of 20 ms or more, whose
    /// decoder takes longer to come back after a gap (libopus: -10 dB off in its first ms, -25 dB by its 5th, against
    /// -32 dB in the first ms with 5 ms packets): the phase step at the splice went from 0.19 to 0.08 rad.
    fn tail_len(&self) -> usize {
        (self.packet / 2).clamp(FRAME, 2 * FRAME)
    }

    /// The error of the packet of `pts`, `len_us` long, first heard `at`: the rate of drops or repeats from it, or a
    /// jump: whole packets skipped, or the part of one that is too much.
    fn regulate(&mut self, pts: i64, at: i64, len_us: f64) -> Act {
        let e = self.waited(pts, at) - self.target;
        self.error = e;
        if e > self.hard_us || e < -HARD_US {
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
        // Too late by a whole period of the sound or more: one period is left out, the sound before going on
        // (extrapolated) into the sound a period later, which for any steady pitch is the same. As NetEq's
        // "accelerate", at most one every ACCEL_EVERY_US (10 to 15 % faster; 30 to 50 % beyond FAST_US): what a
        // stall left behind is played and caught up within a second, where the regulator's 0.1 % took a minute.
        // The lag is searched for only when a period may be left out: late by the shortest lag at least, and not too
        // soon after the last. Searched for every frame, it was most of the playout's processor time.
        let every = if e > FAST_US {
            ACCEL_FAST_US
        } else {
            ACCEL_EVERY_US
        };
        let may = e > MIN_LAG as f64 * 1e6 / RATE as f64 + MARGIN_US / 2.0
            && self.last_accel.is_none_or(|t| at - t >= every);
        if let Some(lag) = may
            .then(|| self.lag())
            .flatten()
            .map(|l| l.round())
            .filter(|&l| e > l * 1e6 / RATE as f64 + MARGIN_US / 2.0)
        {
            self.last_accel = Some(at);
            self.stats.accelerated += 1;
            self.integral = 0.0;
            self.rate = 0.0;
            self.last_ctl = None;
            // This packet's start (what is already left out of it, and the period), or the next ones'.
            let len = (len_us * RATE as f64 / 1e6).round().max(1.0) as usize;
            let cut = self.trim + lag as usize;
            return if cut < len {
                Act::Skip(0, lag as usize)
            } else {
                Act::Skip((cut / len) as i64, cut % len)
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
        if self.tail.is_empty() || frame.is_empty() {
            self.tail.clear();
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
    /// back, the lag whose past best matches the last 5 ms. Its level is the gain's (`plc_gain`: whole for 30 ms in a
    /// row, then fading), not the frame's. Its continuation is kept to fade into the next real frame. `short`: the
    /// sound is that many µs early; if a whole lag is no more than twice that, the stretch is a whole lag (a whole
    /// number of the sound's periods) in place of a frame, and its length in samples is returned, with true. A frame
    /// put in alone (5 ms: 4.99 periods of 997 Hz) leaves the sound after it out of phase.
    fn conceal(&mut self, frame: &mut Vec<i16>, short: Option<f64>) -> (usize, bool) {
        let ch = self.ch;
        let packet = self.packet;
        let lag = self.lag();
        let (n, stretch) = match (short, lag) {
            (Some(us), Some(lag)) if lag.round() * 1e6 / RATE as f64 <= 2.0 * us => {
                (lag.round() as usize, true)
            }
            _ => (packet, false),
        };
        self.splice(lag);
        let ext = self.extrapolate(lag, n + self.tail_len());
        frame.clear();
        frame.extend_from_slice(&ext[..n * ch]);
        self.tail = ext[n * ch..].to_vec();
        (n, stretch)
    }

    /// The lag (10 to 15 ms) whose past best matches the last 5 ms of the history, to a fraction of a sample; None
    /// while the history is shorter.
    fn lag(&self) -> Option<f64> {
        let ch = self.ch;
        let len = self.hist.len() / ch;
        if len < MAX_LAG + MATCH {
            return None;
        }
        self.searches.set(self.searches.get() + 1);
        // The channels summed once (the search reads each sample a few hundred times).
        let mono: Vec<f64> = (0..len)
            .map(|i| (0..ch).map(|c| self.hist[i * ch + c] as f64).sum::<f64>())
            .collect();
        let mono = |i: usize| mono[i];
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
        // Then to a twentieth of a sample, the history read between its samples: the parabola alone missed by up to a
        // third of a sample, a step of 0.04 rad at the splice that a stretch of several periods repeats each period
        // (a click every 10 ms in a tone).
        let at = |x: f64| {
            let j = x.floor() as usize;
            let t = x - j as f64;
            let (p0, p1, p2, p3) = (
                mono(j - 1),
                mono(j),
                mono(j + 1),
                mono((j + 2).min(len - 1)),
            );
            p1 + 0.5
                * t
                * (p2 - p0
                    + t * (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3 + t * (3.0 * (p1 - p2) + p3 - p0)))
        };
        let fine = |l: f64| {
            let (mut xy, mut yy) = (0.0, 0.0);
            for i in len - MATCH..len {
                let w = ((i + MATCH + 1 - len) as f64 / MATCH as f64).powi(2);
                let y = at(i as f64 - l);
                xy += w * mono(i) * y;
                yy += w * y * y;
            }
            if yy > 0.0 {
                xy / yy.sqrt()
            } else {
                0.0
            }
        };
        let rough = (MIN_LAG + k) as f64 + frac;
        let best = (-10..=10)
            .map(|d| (rough + d as f64 * 0.05).clamp(MIN_LAG as f64, last as f64 - 2.0))
            .map(|l| (l, fine(l)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(rough, |(l, _)| l);
        Some(best)
    }

    /// `n` samples a channel that go on from the history: the best lag's, or with no lag (the history short, as just
    /// after a start) the history backwards from its end, which has no step either. Silence would.
    fn continuation(&mut self, n: usize) -> Vec<i16> {
        let lag = self.lag();
        self.splice(lag);
        self.extrapolate(lag, n)
    }

    /// Readies the sound waiting for a continuation one `lag` back: its last SPLICE samples (not heard yet) blend into
    /// the sound one lag before them, which the continuation goes on from, as G.711 Appendix I overlaps the last
    /// quarter period. Where the history is not quite periodic (just after a cross-fade, or in music) the continuation
    /// starts off its course by a step, and a stretch of several periods repeats it each period: a click every 10 ms.
    fn splice(&mut self, lag: Option<f64>) {
        let Some(lag) = lag else {
            return;
        };
        let ch = self.ch;
        let len = self.hist.len() / ch;
        let k = SPLICE
            .min(self.fifo.len() / ch)
            .min(len.saturating_sub(lag as usize + 3));
        let (fifo_len, g) = (self.fifo.len() / ch, self.gain);
        for i in 0..k {
            let w = (i + 1) as f64 / (k + 1) as f64;
            let x = (len - k + i) as f64 - lag;
            let j = x.floor() as usize;
            let t = x - j as f64;
            for c in 0..ch {
                let at = |n: usize| self.hist[n * ch + c] as f64;
                let (p0, p1, p2, p3) = (at(j - 1), at(j), at(j + 1), at(j + 2));
                let v = p1
                    + 0.5
                        * t
                        * (p2 - p0
                            + t * (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3
                                + t * (3.0 * (p1 - p2) + p3 - p0)));
                let h = (len - k + i) * ch + c;
                let blended = self.hist[h] as f64 * (1.0 - w) + v * w;
                self.hist[h] = blended.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16;
                let f = (fifo_len - k + i) * ch + c;
                self.fifo[f] = (self.fifo[f] as f64 * (1.0 - w) + v * g * w)
                    .round()
                    .clamp(i16::MIN as f64, i16::MAX as f64) as i16;
            }
        }
    }

    fn extrapolate(&self, lag: Option<f64>, n: usize) -> Vec<i16> {
        let ch = self.ch;
        let len = self.hist.len() / ch;
        let Some(lag) = lag else {
            let mut v = Vec::with_capacity(n * ch);
            for i in 0..n {
                for c in 0..ch {
                    v.push(if len == 0 {
                        0
                    } else {
                        // Back and forth over the history: len-1, len-2, ... 0, 0, 1, ...
                        let k = i % (2 * len);
                        let at = if k < len { len - 1 - k } else { k - len };
                        self.hist[at * ch + c]
                    });
                }
            }
            return v;
        };
        // The history and its continuation as one signal, each new sample the one `lag` before it (Catmull-Rom
        // between the samples around that point).
        let mut sig: Vec<f64> = self.hist.iter().map(|&v| v as f64).collect();
        for i in 0..n {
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
        sig[len * ch..]
            .iter()
            .map(|v| v.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16)
            .collect()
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
        /// Lost only from this many seconds in: a network that starts losing while the sound plays.
        loss_from: f64,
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
        /// A Mac's Wi-Fi as real runs showed it (seeded; 0: none): nothing through for 40 to 80 ms every 0.3 to 1.2 s,
        /// for 150 to 250 ms every 10 to 20 s, what was held back coming at the end in a burst.
        wifi: u64,
    }

    const STEADY: Net = Net {
        loss: 0.0,
        loss_from: 0.0,
        base_us: 1_000.0,
        jitter_us: 0.0,
        red: false,
        pareto: false,
        pairs: false,
        step: (0.0, 0.0),
        stalls: (0.0, 0),
        wifi: 0,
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
        let (wait, shrink, hard) = TUNING.with(|c| c.get());
        let mut p = Playout::new(2, dec)
            .with_frame_ms(ms)
            .with_max_wait(wait)
            .with_tuning(shrink, hard);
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
        let mut stalls = stalls(net.stalls);
        stalls.extend(wifi(secs, net.wifi));
        stalls.sort_by(|a, b| a.0.total_cmp(&b.0));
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
                if rng.next() >= net.loss || sent < net.loss_from * 1e6 {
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

    /// `Net::wifi`'s stalls: (from, to) in µs.
    fn wifi(secs: f64, seed: u64) -> Vec<(f64, f64)> {
        if seed == 0 {
            return Vec::new();
        }
        let mut v = Vec::new();
        let mut rng = Rng(seed);
        let (mut t, mut long) = (0.0, 10e6 * rng.next());
        while t < secs * 1e6 {
            let len = if t >= long {
                long = t + 10e6 + 10e6 * rng.next();
                150e3 + 100e3 * rng.next()
            } else {
                40e3 + 40e3 * rng.next()
            };
            v.push((t, t + len));
            t += len + 300e3 + 900e3 * rng.next();
        }
        v.retain(|s| s.0 > 0.0);
        v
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

    /// The lag search is for concealing and for sound late by a period: a steady stream never needs it, and running it
    /// for every frame took a tenth of the receiver's processor time.
    #[test]
    fn a_steady_stream_never_searches_for_a_lag() {
        let mut searches = 0;
        simulate_with(
            5.0,
            0.0,
            Net {
                loss: 0.0,
                jitter_us: 0.0,
                red: false,
                ..STEADY
            },
            Codec::Pcm,
            5.0,
            |_, p| searches = p.searches.get(),
        );
        assert_eq!(searches, 0);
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

    /// A network that starts losing while the sound plays, with 4 to 5 ms of jitter: the frames right behind a lost
    /// one are here before its turn, its copy (two packets later) a few ms after. The target grows by the copy's wait
    /// at once, the sound follows at 1 ms a second; meanwhile the copy is waited for (stretched), not given up. Before,
    /// none of the first 19 losses was played from its copy (18 of 19 without jitter); now all 19 (18 while only losses after the first were waited for), the wait (p99) 25 to 26 ms.
    #[test]
    fn a_copy_on_its_way_is_waited_for_when_losses_begin() {
        for jitter_us in [1_000.0, 1_250.0] {
            let net = |red| Net {
                loss: 0.03,
                loss_from: 5.0,
                jitter_us,
                red,
                ..STEADY
            };
            let (_, without) = simulate(8.0, 100.0, net(false));
            let (x, s) = simulate(8.0, 100.0, net(true));
            let lost = without.plc - without.stretched;
            let name = format!("{jitter_us} µs: {lost} lost, {s:?}");
            assert!(lost > 10, "{name}");
            assert_eq!(s.repaired, lost, "{name}");
            assert_eq!((s.underruns, s.resyncs), (0, 0), "{name}");
            assert!(s.audio_ms_at(0.99) < 30.0, "{name}");
            assert!(analyse(&x).events.is_empty(), "{}", analyse(&x).summary());
        }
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
                    // No click, no gap. A wait for a packet that was lost (a stretch of the sound, then the loss
                    // concealed after all) moves the tone's phase by up to 0.08 rad, over the splice's 2 ms: no
                    // step. (Before stretches, the phase moved less than 0.02 rad.)
                    assert!(
                        r.clicks.is_empty() && r.gaps.is_empty(),
                        "{name}: {} {s:?}",
                        r.summary()
                    );
                    assert!(r.worst_phase_rad < 0.1, "{name}: {} {s:?}", r.summary());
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
        // 2.9 s later: down by 1 % of it at most (the playout follows by leaving out periods), though the jitter is
        // gone. (It fell by 0.1 % before.)
        assert!(p.stats.target_ms >= high - 29.5, "{:?}", p.stats);
        assert!(p.stats.target_ms < high, "{:?}", p.stats);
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
            "plc {} late {} repaired {} underruns {} resyncs {} skipped {} accel {} dropped {} repeated {} target \
             {:.1} ms jitter {:.1} ms",
            s.plc,
            s.late,
            s.repaired,
            s.underruns,
            s.resyncs,
            s.overflow_dropped,
            s.accelerated,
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
                // (Waits for a packet that turned out lost are concealment too, counted in `stretched`.)
                && ((without.plc - without.stretched) as f64) > sent * 0.01
                && ((without.plc - without.stretched) as f64) < sent * 0.04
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

    thread_local! {
        /// The caps the simulations' playouts get (ms): a stall's hold, the network's part of the wait.
        static TUNING: std::cell::Cell<(f64, f64, f64)> =
            const { std::cell::Cell::new((MAX_WAIT_US / 1000.0, SHRINK, HARD_LATE_US / 1000.0)) };
    }

    /// What a take through `Net::wifi` came to.
    struct Take {
        p50: f64,
        p99: f64,
        report: luch_latency::tone::Report,
        stats: Stats,
    }

    impl Take {
        fn line(&self) -> String {
            let r = &self.report;
            format!(
                "delay p50 {:5.1} p99 {:5.1} ms | clicks {:3} | gaps {:3} ({:3} soft, {:5.0} ms) | {}",
                self.p50,
                self.p99,
                r.clicks.len(),
                r.gaps.len(),
                r.soft_gaps(),
                r.gaps.iter().map(|g| g.ms).sum::<f64>(),
                short(&self.stats)
            )
        }
    }

    /// `secs` of the tone in `ms` packets of `codec` (with copies if `red`) over a Mac's Wi-Fi (`Net::wifi`, seed
    /// `seed`), the sender 50 ppm fast: arrival to the card's p50 and p99 over the whole take, its clicks and gaps.
    fn wifi_take(codec: Codec, ms: f64, red: bool, secs: f64, seed: u64) -> Take {
        let net = Net {
            base_us: 4_000.0,
            jitter_us: 250.0,
            red,
            wifi: seed,
            ..STEADY
        };
        let mut all: Vec<f32> = Vec::new();
        let (x, stats) = simulate_with(secs, 50.0, net, codec, ms, |now, p| {
            if now % 2_000_000 == 0 && now > 0 {
                all.extend(p.stats.audio_ms.iter());
            }
        });
        if let Ok(path) = std::env::var("DUMP") {
            let b: Vec<u8> = x
                .iter()
                .flat_map(|v| ((v * 32768.0) as i16).to_le_bytes())
                .collect();
            std::fs::write(path, b).unwrap();
        }
        all.sort_by(f32::total_cmp);
        let at = |q: f64| {
            all.get(((all.len().max(1) - 1) as f64 * q) as usize)
                .map_or(0.0, |&v| v as f64)
        };
        Take {
            p50: at(0.5),
            p99: at(0.99),
            report: analyse(&x),
            stats,
        }
    }

    /// The cases the Wi-Fi takes run: PCM, and Opus of 5, 10 and 20 ms with copies and without.
    fn wifi_cases() -> Vec<(Codec, f64, bool)> {
        let mut cases = vec![(Codec::Pcm, 5.0, false)];
        for ms in [5.0, 10.0, 20.0] {
            cases.extend([(Codec::Opus, ms, false), (Codec::Opus, ms, true)]);
        }
        cases
    }

    /// A Mac's Wi-Fi as real runs showed it (`Net::wifi`: 40 to 80 ms with nothing through every 0.3 to 1.2 s, 150
    /// to 250 ms every 10 to 20 s, a burst after each), 60 s of PCM and of Opus in 5, 10 and 20 ms packets, with copies
    /// and without. The short stalls are waited out within the cap (30 ms) and stretched past it, what they leave
    /// behind caught up by leaving out periods; only the long ones run dry, faded. No click anywhere, every gap soft,
    /// and the wait no more than the cap's: p50 37 to 52 ms here (the card's 5 ms, the margin, the copies' wait).
    /// Before (December 2026), each stall's length was held for a minute: 250 to 300 ms of delay, or, before that,
    /// 100 clicks in 150 s.
    #[test]
    fn a_wifi_that_stalls_plays_without_a_click_at_a_low_wait() {
        if !have_opus() {
            return;
        }
        let long = wifi(60.0, 5).iter().filter(|s| s.1 - s.0 > 100e3).count() as u32;
        let mut bad = Vec::new();
        for (codec, ms, red) in wifi_cases() {
            let t = wifi_take(codec, ms, red, 60.0, 5);
            let line = format!(
                "{codec:?} {ms}{}: {}",
                if red { " red" } else { "" },
                t.line()
            );
            let ok = t.report.clicks.is_empty()
                && t.report.soft_gaps() == t.report.gaps.len()
                && t.p50 < 55.0
                && t.stats.underruns <= long + 1
                && t.stats.resyncs == 0;
            eprintln!("{}{line}", if ok { "" } else { "FAILED " });
            if !ok {
                bad.push(line);
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    /// The Wi-Fi takes, printed: `cargo test -p luch-recv --release wifi_table -- --ignored --nocapture`.
    #[test]
    #[ignore = "a table for reading: every Wi-Fi take through the playout, --nocapture"]
    fn wifi_table() {
        if !have_opus() {
            return;
        }
        // TUNING="max wait ms,shrink,hard ms;..." to try others.
        let tunings: Vec<(f64, f64, f64)> = std::env::var("TUNING")
            .map(|t| {
                t.split(';')
                    .map(|c| {
                        let v: Vec<f64> = c.split(',').map(|x| x.parse().unwrap()).collect();
                        (v[0], v[1], v[2])
                    })
                    .collect()
            })
            .unwrap_or(vec![TUNING.with(|c| c.get())]);
        let seeds: Vec<u64> = std::env::var("SEEDS")
            .unwrap_or("5,6".into())
            .split(',')
            .map(|s| s.parse().unwrap())
            .collect();
        for tuning in tunings {
            TUNING.with(|c| c.set(tuning));
            for &seed in &seeds {
                for (codec, ms, red) in wifi_cases() {
                    let name = format!("{codec:?} {ms}{}", if red { " red" } else { "" });
                    if std::env::var("ONLY").is_ok_and(|o| o != name) {
                        continue;
                    }
                    let t = wifi_take(codec, ms, red, 150.0, seed);
                    eprintln!("{tuning:?} seed {seed} {name:14} {}", t.line());
                }
            }
        }
    }
}

#[cfg(test)]
mod awdl {
    //! One Wi-Fi pause frame by frame through this playout: what the card plays each 5 ms, and how far behind the
    //! sound is, for a pause that holds packets back (AWDL as real runs showed it) and one that loses them, with no
    //! repair, our copies, the sliding-window code and Reed-Solomon 4 + 2.
    //! `cargo test --release -p luch-recv --lib playout::awdl -- --ignored --nocapture` (PAUSE=ms, default 60).
    use super::tests::Rng;
    use super::*;
    use luch_proto::fec;

    fn tone(seq: u32) -> Vec<u8> {
        (0..FRAME as u32)
            .flat_map(|i| {
                let n = (seq * FRAME as u32 + i) as f64;
                let v =
                    (0.5 * 32767.0 * (2.0 * std::f64::consts::PI * 997.0 * n / RATE as f64).sin())
                        as i16;
                [v, v]
            })
            .flat_map(|v| v.to_le_bytes())
            .collect()
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Fix {
        None,
        Copies,
        /// The sliding-window code; the wait the playout is told for a repair: as far back as it came (None), or this
        /// many µs (the next packet's 5 ms: what one loss takes; 10 ms: a cap for games).
        Stream(Option<i64>),
        /// The code with its window, repairs per datagram and told wait (µs).
        Code(usize, u8, i64),
        /// Copies at these distances, told this wait (µs; None: as far back as they are).
        CopiesAt(&'static [u32], Option<i64>),
        Rs,
    }

    /// Losses besides the pauses: independent (`p`), or in bursts of `burst` datagrams on average (Gilbert).
    #[derive(Clone, Copy)]
    struct Drop {
        p: f64,
        burst: f64,
    }
    const NO_DROP: Drop = Drop { p: 0.0, burst: 1.0 };

    const PERIOD: i64 = 5_000;
    const BASE: i64 = 4_000;
    const PTS0: u32 = 12_345;

    /// Lines of what was played around the pause, and a summary.
    fn run(pause_ms: i64, held: bool, fix: Fix) -> (String, String, String) {
        run_over(
            &[(3_000_000, 3_000_000 + pause_ms * 1000)],
            40_000_000,
            held,
            fix,
            NO_DROP,
            11,
        )
        .0
    }

    /// Pauses (from, to) in µs over `end` µs; also the lag (ms) every 5 ms after the first.
    fn run_over(
        pauses: &[(i64, i64)],
        end: i64,
        held: bool,
        fix: Fix,
        drop: Drop,
        seed: u64,
    ) -> ((String, String, String), Vec<f64>) {
        let mut p = Playout::new(2, Box::new(Pcm)).with_frame_ms(5.0);
        let (from, to) = pauses[0];
        let mut all_lags = Vec::new();
        let mut rng = Rng(seed);
        let mut lrng = Rng(seed * 7 + 3);
        let mut bad = false;
        // Gilbert: from good to bad with `a`, bad to good with `b`; lost in bad. Mean burst 1/b, share a/(a+b).
        let gb = 1.0 / drop.burst.max(1.0);
        let ga = if drop.p > 0.0 {
            drop.p * gb / (1.0 - drop.p)
        } else {
            0.0
        };
        let mut flight: Vec<(i64, u32, Vec<fec::Repair>)> = Vec::new();
        let (w, r) = match fix {
            Fix::Code(w, r, _) => (w, r),
            _ => (8, 2),
        };
        let (mut enc, mut dec) = (fec::Encoder::new(w, r), fec::Decoder::new(w));
        // RS: per block of 4, when each of its 6 datagrams arrives (None: lost).
        let mut rs_block: Vec<Option<i64>> = Vec::new();
        let mut rs_recover: Vec<(i64, u32)> = Vec::new();
        let mut out = vec![0i16; FRAME * 2];
        let (mut now, mut seq, mut burst) = (0i64, 0u32, 0i64);
        let (mut marks, mut lags) = (String::new(), String::new());
        let mut last = p.stats.clone();
        let mut back_at: Option<i64> = None;
        let mut first_real: Option<i64> = None;
        let mut lag0 = 0.0;
        let mut at5: Option<(i64, Stats)> = None;
        let mut way = |sent: i64, rng: &mut Rng, burst: &mut i64| -> Option<i64> {
            if drop.p > 0.0 {
                let u = lrng.next();
                bad = if drop.burst <= 1.0 {
                    u < drop.p
                } else if bad {
                    u >= gb
                } else {
                    u < ga
                };
                if bad {
                    return None;
                }
            }
            let at = sent + BASE + (250.0 * rng.next().powi(3) * 4.0) as i64;
            if let Some(&(_, to)) = pauses.iter().find(|&&(f, t)| at > f && sent < t) {
                if !held {
                    return None;
                }
                *burst += 1;
                return Some(at.max(to + BASE + 50 * *burst));
            }
            *burst = 0;
            Some(at)
        };
        while now < end {
            while (seq as i64) * PERIOD <= now {
                let sent = seq as i64 * PERIOD;
                let data = tone(seq);
                let rep = if matches!(fix, Fix::Stream(_) | Fix::Code(..)) {
                    enc.push(seq, &data)
                } else {
                    Vec::new()
                };
                let at = way(sent, &mut rng, &mut burst);
                if let Some(at) = at {
                    flight.push((at, seq, rep));
                }
                if fix == Fix::Rs {
                    rs_block.push(at);
                    if rs_block.len() == 4 {
                        // The two parity datagrams go right after the block's last frame.
                        for _ in 0..2 {
                            let a = way(sent, &mut rng, &mut burst);
                            rs_block.push(a);
                        }
                        let mut came: Vec<i64> = rs_block.iter().flatten().copied().collect();
                        came.sort();
                        if came.len() >= 4 {
                            let when = came[3];
                            for (i, at) in rs_block.iter().take(4).enumerate() {
                                if at.is_none_or(|a| a > when) {
                                    rs_recover.push((when, seq - 3 + i as u32));
                                }
                            }
                        }
                        rs_block.clear();
                    }
                }
                seq += 1;
            }
            flight.sort_by_key(|f| f.0);
            rs_recover.sort();
            while flight.first().is_some_and(|f| f.0 <= now)
                || rs_recover.first().is_some_and(|r| r.0 <= now)
            {
                let take_rs = rs_recover
                    .first()
                    .is_some_and(|r| flight.first().is_none_or(|f| r.0 < f.0));
                if take_rs {
                    let (at, s) = rs_recover.remove(0);
                    p.push_copy(s, s * 5000 + PTS0, tone(s), 15_000, at);
                    continue;
                }
                let (at, s, rep) = flight.remove(0);
                p.push(s, s * 5000 + PTS0, tone(s), at);
                match fix {
                    Fix::Copies => {
                        for b in luch_proto::red::distances(5) {
                            if s >= *b {
                                p.push_copy(
                                    s - b,
                                    (s - b) * 5000 + PTS0,
                                    tone(s - b),
                                    *b as i64 * PERIOD,
                                    at,
                                );
                            }
                        }
                    }
                    Fix::Stream(told) => {
                        for (g, d) in dec.packet(s, &tone(s), &rep) {
                            if g != s {
                                let back = told.unwrap_or((s - g) as i64 * PERIOD);
                                p.push_code(g, g * 5000 + PTS0, d, back, at);
                            }
                        }
                    }
                    Fix::Code(_, _, told) => {
                        for (g, d) in dec.packet(s, &tone(s), &rep) {
                            if g != s {
                                p.push_code(g, g * 5000 + PTS0, d, told, at);
                            }
                        }
                    }
                    Fix::CopiesAt(ds, told) => {
                        for b in ds {
                            if s >= *b {
                                let back = told.unwrap_or(*b as i64 * PERIOD);
                                p.push_copy(s - b, (s - b) * 5000 + PTS0, tone(s - b), back, at);
                            }
                        }
                    }
                    _ => {}
                }
            }
            p.pull(&mut out, now, 0);
            // How far behind the sender the sound heard now is (ms), less the way's own BASE.
            let lag = p.fed.map(|f| {
                let pos = (f - (1 << 32) + 1) * PERIOD
                    - (p.fifo.len() / 2) as i64 * 1_000_000 / RATE as i64;
                (now - pos - BASE) as f64 / 1000.0
            });
            let s = &p.stats;
            let c = if s.underruns > last.underruns || s.resyncs > last.resyncs {
                '_'
            } else if s.stretched > last.stretched {
                's'
            } else if s.plc > last.plc {
                'x'
            } else if s.repaired > last.repaired {
                'r'
            } else if s.accelerated > last.accelerated {
                'a'
            } else {
                '.'
            };
            last = s.clone();
            if now == from - PERIOD {
                lag0 = lag.unwrap_or(0.0);
            }
            if now >= to && c == '.' && first_real.is_none() {
                first_real = Some(now);
            }
            if now > to && back_at.is_none() && lag.is_some_and(|l| l <= lag0 + 1.0) && c == '.' {
                back_at = Some(now);
            }
            if now >= from.min(2_000_000) {
                all_lags.push(lag.unwrap_or(0.0));
            }
            if now == 5_000_000 {
                at5 = Some((now, p.stats.clone()));
            }
            if now >= from - 20_000 && now < from + 400_000 {
                marks.push(c);
                if (now - from + 20_000) % 20_000 == 0 {
                    lags.push_str(&format!("{:>4.0}", lag.unwrap_or(0.0)));
                }
            }
            now += PERIOD;
        }
        let s = &p.stats;
        let skew = from - from.min(2_000_000);
        let at = |t: i64| {
            all_lags
                .get(((t + skew) / PERIOD) as usize)
                .copied()
                .unwrap_or(-1.0)
        };
        let sum = format!(
            "lag at +1 s {:.0}, +5 s {:.0}, +20 s {:.0}, +35 s {:.0} ms; stretched {} ms; concealed {} ms; \
             from repairs {} ms; left out {} periods",
            at(1_000_000),
            at(5_000_000),
            at(20_000_000),
            at(35_000_000),
            s.stretched * 5,
            (s.plc - s.stretched) * 5,
            s.repaired * 5,
            s.accelerated,
        );
        let _ = (lag0, first_real, back_at);
        if let Some((t5, s5)) = &at5 {
            let n = ((end - t5) / PERIOD) as u64;
            STATS.with(|c| {
                c.set((
                    n,
                    (s.stretched - s5.stretched) as u64,
                    ((s.plc - s.stretched) - (s5.plc - s5.stretched)) as u64,
                    (s.accelerated - s5.accelerated) as u64,
                ))
            });
        }
        ((marks, lags, sum), all_lags)
    }

    /// A Mac's Wi-Fi with AWDL as it was seen: 40 to 80 ms with nothing through every 0.3 to 1.2 s, for 60 s.
    /// `cargo test --release -p luch-recv --lib playout::awdl::all_minute -- --ignored --nocapture`
    #[test]
    #[ignore = "a table for reading: a minute of AWDL-like pauses through seven ways of repair, --nocapture"]
    fn all_minute() {
        let mut rng = Rng(5);
        let mut pauses = Vec::new();
        let mut t = 2_000_000.0;
        while t < 62e6 {
            let len = 40e3 + 40e3 * rng.next();
            pauses.push((t as i64, (t + len) as i64));
            t += len + 300e3 + 900e3 * rng.next();
        }
        println!(
            "{} pauses of 40 to 80 ms in 60 s; lag behind the sender after the first 5 s:",
            pauses.len()
        );
        for (name, held, fix) in cases() {
            let ((_, _, sum), lags) = run_over(&pauses, 62_000_000, held, fix, NO_DROP, 11);
            let mut v: Vec<f64> = lags[1000..].to_vec();
            v.sort_by(f64::total_cmp);
            let q = |x: f64| v[((v.len() - 1) as f64 * x) as usize];
            let fake = sum
                .split("; ")
                .filter(|x| {
                    x.starts_with("stretched")
                        || x.starts_with("concealed")
                        || x.starts_with("from repairs")
                        || x.starts_with("left out")
                })
                .collect::<Vec<_>>()
                .join(", ");
            println!(
                "  {name:30} p50 {:4.0}  p95 {:4.0}  max {:4.0} ms | {fake}",
                q(0.5),
                q(0.95),
                q(1.0)
            );
        }
    }

    fn cases() -> Vec<(&'static str, bool, Fix)> {
        vec![
            ("held back (AWDL), no repair", true, Fix::None),
            ("lost, no repair", false, Fix::None),
            ("lost, copies n-2,n-4 (now)", false, Fix::Copies),
            ("lost, stream w8 r2", false, Fix::Stream(None)),
            ("lost, stream, waits 5 ms", false, Fix::Stream(Some(5_000))),
            (
                "lost, stream, waits 10 ms",
                false,
                Fix::Stream(Some(10_000)),
            ),
            ("lost, RS 4+2", false, Fix::Rs),
        ]
    }

    /// The balance for games: the least delay with the most of the sound heard as it was sent. Every way of repair
    /// on networks from clean to bad, 60 s each: the lag behind the sender (p50, p95 after the first 5 s), the share
    /// of the sound heard as sent (a repaired frame is the sent one), and what was made up instead (stretched,
    /// concealed) or left out to catch up.
    /// `cargo test --release -p luch-recv --no-default-features --lib playout::awdl::balance -- --ignored --nocapture`
    #[test]
    #[ignore = "the long sweep: 39 ways of repair on 8 networks, a simulated minute each (minutes even in release)"]
    fn balance() {
        let awdl = |seed: u64, lo: f64, hi: f64, gap_lo: f64, gap_hi: f64| {
            let mut rng = Rng(seed);
            let mut v = Vec::new();
            let mut t = 2_000_000.0;
            while t < 62e6 {
                let len = gap_lo + (gap_hi - gap_lo) * rng.next();
                v.push((t as i64, (t + len) as i64));
                t += len + lo + (hi - lo) * rng.next();
            }
            v
        };
        let none = vec![(1i64 << 50, (1i64 << 50) + 1)];
        type Net = (&'static str, Vec<(i64, i64)>, bool, Drop);
        let nets: Vec<Net> = vec![
            ("clean", none.clone(), false, NO_DROP),
            (
                "5% lost",
                none.clone(),
                false,
                Drop {
                    p: 0.05,
                    burst: 1.0,
                },
            ),
            (
                "15% lost",
                none.clone(),
                false,
                Drop {
                    p: 0.15,
                    burst: 1.0,
                },
            ),
            (
                "30% lost",
                none.clone(),
                false,
                Drop {
                    p: 0.30,
                    burst: 1.0,
                },
            ),
            (
                "10% in bursts of 3",
                none.clone(),
                false,
                Drop {
                    p: 0.10,
                    burst: 3.0,
                },
            ),
            (
                "a 60 ms hole every 5 s",
                awdl(9, 4e6, 6e6, 50e3, 70e3),
                false,
                NO_DROP,
            ),
            (
                "AWDL lost (heavy)",
                awdl(5, 300e3, 1200e3, 40e3, 80e3),
                false,
                NO_DROP,
            ),
            (
                "AWDL held back",
                awdl(5, 300e3, 1200e3, 40e3, 80e3),
                true,
                NO_DROP,
            ),
        ];
        let mut fixes: Vec<(String, Fix, usize)> = vec![
            ("none".into(), Fix::None, 120),
            ("copies 2,4 (now)".into(), Fix::Copies, 361),
            (
                "copies 1,2 wait 0".into(),
                Fix::CopiesAt(&[1, 2], Some(0)),
                361,
            ),
            (
                "copies 1,2 wait 5".into(),
                Fix::CopiesAt(&[1, 2], Some(5_000)),
                361,
            ),
            (
                "copies 2,4 wait 0".into(),
                Fix::CopiesAt(&[2, 4], Some(0)),
                361,
            ),
            (
                "copies 2,4 wait 5".into(),
                Fix::CopiesAt(&[2, 4], Some(5_000)),
                361,
            ),
            ("RS 4+2".into(), Fix::Rs, 180),
        ];
        for (w, r) in [
            (4, 1),
            (4, 2),
            (8, 1),
            (8, 2),
            (8, 3),
            (16, 2),
            (16, 3),
            (16, 4),
        ] {
            for told in [0, 2_500, 5_000, 10_000] {
                fixes.push((
                    format!("code w{w} r{r} wait {:.1}", told as f64 / 1000.0),
                    Fix::Code(w, r, told),
                    120 + 125 * r as usize,
                ));
            }
        }
        let only = std::env::var("NET").ok();
        for (net, pauses, held, drop) in &nets {
            if only.as_deref().is_some_and(|o| !net.contains(o)) {
                continue;
            }
            println!("\n== {net}   (lag p50/p95 ms | heard as sent % | ms stretched, concealed per minute; times a period was left out)");
            for (name, fix, bytes) in &fixes {
                if *held
                    && !matches!(
                        fix,
                        Fix::None | Fix::Copies | Fix::Code(8, 2, 0 | 5_000) | Fix::Code(16, 3, 0)
                    )
                {
                    continue;
                }
                let ((_, _, _), lags) = run_over(pauses, 62_000_000, *held, *fix, *drop, 11);
                let p = &stats_of(pauses, *held, *fix, *drop);
                let mut v: Vec<f64> = lags[1000.min(lags.len())..].to_vec();
                v.sort_by(f64::total_cmp);
                let q = |x: f64| v[((v.len() - 1) as f64 * x) as usize];
                let total = p.0 as f64;
                let made = p.1 + p.2;
                println!(
                    "  {name:24} {bytes:4} B  {:4.0} {:4.0} | {:5.1} % | {:5} {:5} {:4}",
                    q(0.5),
                    q(0.95),
                    100.0 * (total - made as f64) / total,
                    p.1 * 5,
                    p.2 * 5,
                    p.3,
                );
            }
        }
    }

    /// Half a minute of one network with one way of repair, no pauses: the lag behind the sender (p50, ms) and the
    /// share of the sound heard as it was sent (%), both after the first 5 s.
    fn half_minute(fix: Fix, drop: Drop) -> (f64, f64) {
        let none = [(1i64 << 50, (1i64 << 50) + 1)];
        let (_, lags) = run_over(&none, 35_000_000, false, fix, drop, 11);
        let (played, stretched, concealed, _) = STATS.with(|c| c.get());
        let mut v: Vec<f64> = lags[1000..].to_vec();
        v.sort_by(f64::total_cmp);
        let heard = 100.0 * (played - stretched - concealed) as f64 / played as f64;
        (v[v.len() / 2], heard)
    }

    /// What the balance found, kept as a test on half a minute: with 5 % of packets lost one at a time, one symbol
    /// over four frames (the playout told to wait a frame for it) has at least as much of the sound heard as sent as
    /// the copies have, and plays it sooner: the copies' wait is the two packets their nearest one rides behind.
    #[test]
    fn losses_one_at_a_time_are_played_sooner_from_the_code_than_from_copies() {
        let drop = Drop {
            p: 0.05,
            burst: 1.0,
        };
        let (plain_lag, plain) = half_minute(Fix::None, drop);
        let (copies_lag, copies) = half_minute(Fix::Copies, drop);
        let (code_lag, code) = half_minute(Fix::Code(4, 1, 5_000), drop);
        let all = format!(
            "none {plain:.2} % at {plain_lag:.1} ms, copies {copies:.2} % at {copies_lag:.1} ms, code {code:.2} % at \
             {code_lag:.1} ms"
        );
        assert!(plain < 96.5, "{all}");
        assert!(copies > 99.0 && code > 99.0, "{all}");
        assert!(code >= copies - 0.2, "{all}");
        assert!(code_lag < copies_lag - 3.0, "{all}");
    }

    /// The other half: with packets lost three in a row on average, the copies (n−2 and n−4) leave less made up
    /// than one symbol over four frames does, and three symbols over sixteen frames less than either.
    #[test]
    fn bursts_are_played_better_from_copies_than_from_a_short_window() {
        let drop = Drop {
            p: 0.10,
            burst: 3.0,
        };
        let (_, copies) = half_minute(Fix::Copies, drop);
        let (_, small) = half_minute(Fix::Code(4, 1, 5_000), drop);
        let (_, big) = half_minute(Fix::Code(16, 3, 5_000), drop);
        let all = format!("copies {copies:.2} %, code w4 r1 {small:.2} %, code w16 r3 {big:.2} %");
        assert!(small < copies, "{all}");
        assert!(big > copies, "{all}");
    }

    /// (periods played, stretched, concealed, left out) of a run like `run_over`'s, after its first 5 s.
    fn stats_of(pauses: &[(i64, i64)], held: bool, fix: Fix, drop: Drop) -> (u64, u64, u64, u64) {
        let _ = (pauses, held, fix, drop);
        STATS.with(|c| c.get())
    }

    thread_local! {
        static STATS: std::cell::Cell<(u64, u64, u64, u64)> = const { std::cell::Cell::new((0, 0, 0, 0)) };
    }

    #[test]
    #[ignore = "a picture for reading: one pause frame by frame through seven ways of repair, --nocapture"]
    fn one_pause_frame_by_frame() {
        let pause: i64 = std::env::var("PAUSE").map_or(60, |v| v.parse().unwrap());
        println!("A pause of {pause} ms at 0. One mark per 5 ms played, from -20 ms:");
        println!(
            "  . sound as sent   r a repaired frame (copy, code)   s stretched (nothing here)"
        );
        println!("  x concealed (lost)   a a period left out to catch up   _ faded out / skipped");
        println!("Below: how far behind the sound is, every 20 ms.\n");
        for (name, held, fix) in cases() {
            let (m, l, s) = run(pause, held, fix);
            println!("{name}\n  {m}\n {l}\n  {s}\n");
        }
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
                // (The latest of each half second, not the 95th percentile of the arrivals: up to 1 ms more.)
                assert!(s.target_ms < 9.0 + 5.0 * period as f64 + 2.5, "{name}");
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
            // (Covered once it is in four half-second slots: up to 10 concealed on the way, 8 when the quantile was
            // of arrivals and late packets were held.)
            assert!(s.plc <= 10 && s.plc == early.plc, "{name}");
            assert!(s.target_ms < 14.0, "{name}");
            assert_eq!(clicks(&x), 0, "{name}");
        }
    }

    /// One packet 100 ms late in a steady stream: it is concealed (the sound stretched while nothing came, then
    /// the packet skipped), and it raises the target for no more than the 2 s it is in the jitter's window: one late
    /// slot of the 60 is not in their 95th percentile. Before, its lateness was held for a minute (5 ms of it).
    #[test]
    fn one_late_packet_is_concealed_and_not_kept_as_a_delay() {
        let mut a = sends(30.0, 1, 1_000.0, 300.0, 0.0, 19);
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
        };
        let base = at(4.9).1;
        let (x, after) = at(30.0);
        let name = format!("{base:?}\n{after:?}");
        assert_eq!(
            (after.late, after.underruns, after.resyncs),
            (1, 0, 0),
            "{name}"
        );
        assert!(after.plc >= 1 && after.plc - after.stretched <= 1, "{name}");
        assert!(after.target_ms < base.target_ms + 0.5, "{name}");
        assert_eq!(
            luch_latency::tone::analyse(&x, RATE, &Default::default())
                .clicks
                .len(),
            0,
            "{name}"
        );
    }

    /// With copies sent, a lost frame whose copy's packet has not come is waited for (`copy_to_come`); but when that
    /// packet never comes either and nothing more does (the network gone quiet, one packet behind the lost frame
    /// here), the wait ends: concealed, the packet behind played, and the sound stops as any starved one does. Before
    /// the bound it was stretched on, without end, the packet behind it never played.
    #[test]
    fn a_copy_waited_for_is_given_up_when_nothing_more_comes() {
        let mut p = Playout::new(2, Box::new(Pcm));
        let mut out = vec![0i16; FRAME * 2];
        let mut now = 0i64;
        // 2 s steady with copies; frame 200 lost (so losses come: its copy comes before it), then 300 lost and only
        // 301 after it, then nothing for a second.
        for s in 0..=301u32 {
            let at = s as i64 * FRAME_US + 300;
            while now < at {
                p.pull(&mut out, now, 0);
                now += FRAME_US;
            }
            if s == 200 || s == 300 {
                continue;
            }
            p.push(s, pts(s), tone(s), at);
            for back in [2, 4].into_iter().filter(|&b| s >= b) {
                p.push_copy(
                    s - back,
                    pts(s - back),
                    tone(s - back),
                    back as i64 * FRAME_US,
                    at,
                );
            }
        }
        assert_eq!(p.stats.repaired, 1, "{:?}", p.stats);
        let before = p.stats.clone();
        for _ in 0..200 {
            p.pull(&mut out, now, 0);
            now += FRAME_US;
        }
        let s = &p.stats;
        let name = format!("{before:?}\n{s:?}");
        // Stretched by periods of 10 to 15 ms: for the copy up to red_wait + max_wait (40 ms), then 301 played, then up
        // to the 90 ms a starved sound is concealed for: (40 + 90) / 10 at most. Then it stopped.
        assert!(s.stretched - before.stretched <= 13, "{name}");
        // 301 taken in, no longer waiting: decoded, its 5 ms here part of the period left out (`accelerated`) to catch up
        // the 40 ms waited.
        assert!(p.queue.is_empty(), "301 taken: {name}");
        assert_eq!(s.accelerated - before.accelerated, 1, "{name}");
        assert_eq!(s.underruns - before.underruns, 1, "{name}");
        assert!(p.next.is_none(), "{name}");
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
