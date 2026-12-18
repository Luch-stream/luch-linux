//! A sliding-window code for sound (PROTOCOL.md 4, audio, "The code"): a random linear code over the last `window`
//! frames (RFC 8681's idea). Each packet carries its own frame and `repairs` repair symbols, each a GF(256) sum
//! c₁·s₁ + … + c_W·s_W of the W frames before it, the coefficients drawn from the numbers alone so none are sent. A
//! receiver keeps what came and the repairs it could not use yet, and solves for the frames missing as soon as the
//! equations it holds allow: a lost frame comes back with the next packet if only it is missing, a burst once enough
//! repairs after it have come, and never later than the window. No blocks, so no wait for a block to end.
//!
//! A symbol is the frame's whole datagram as it went (header and sealed payload), its length in front, so a recovered
//! one is the same bytes, authenticated as the original: a receiver opens it with its own header, as it does a copy
//! (`red`). Nothing new goes out under a nonce: a repair is a sum of bytes that went already.
//!
//! On the wire (flags bit6, only to a receiver whose welcome has `hw.audio_code`, when `start`'s
//! `audio.repair.mode` is `code`): after the frame's `frame length` bytes come a u8 count of repair symbols; when it
//! is not 0, a u8 `back` (the first frame summed is this packet's number less `back`), a u8 `span` (how many frames
//! are summed, in a row), a u16 length, then `count` symbols of that length, the k-th with id k. A symbol that does
//! not fit the datagram is left out (raw PCM never has room). Pure code; `tests::compare` runs it against copies and
//! Reed-Solomon on simulated losses.

use crate::wire::{Header, HEADER, KIND_AUDIO, SHARD};
use std::collections::{BTreeMap, HashMap};

/// GF(2⁸) with the polynomial x⁸+x⁴+x³+x²+1 (0x11d), by log and exp tables.
mod gf {
    const fn tables() -> ([u8; 512], [u8; 256]) {
        let mut exp = [0u8; 512];
        let mut log = [0u8; 256];
        let mut x: u16 = 1;
        let mut i = 0;
        while i < 255 {
            exp[i] = x as u8;
            log[x as usize] = i as u8;
            x <<= 1;
            if x & 0x100 != 0 {
                x ^= 0x11d;
            }
            i += 1;
        }
        while i < 512 {
            exp[i] = exp[i - 255];
            i += 1;
        }
        (exp, log)
    }
    const T: ([u8; 512], [u8; 256]) = tables();
    const EXP: [u8; 512] = T.0;
    const LOG: [u8; 256] = T.1;

    pub fn mul(a: u8, b: u8) -> u8 {
        if a == 0 || b == 0 {
            0
        } else {
            EXP[LOG[a as usize] as usize + LOG[b as usize] as usize]
        }
    }
    pub fn inv(a: u8) -> u8 {
        debug_assert!(a != 0);
        EXP[255 - LOG[a as usize] as usize]
    }
    /// dst += c·src, over the shorter of the two.
    pub fn axpy(dst: &mut [u8], c: u8, src: &[u8]) {
        if c == 0 {
            return;
        }
        if c == 1 {
            dst.iter_mut().zip(src).for_each(|(d, s)| *d ^= s);
            return;
        }
        let lc = LOG[c as usize] as usize;
        for (d, &s) in dst.iter_mut().zip(src) {
            if s != 0 {
                *d ^= EXP[lc + LOG[s as usize] as usize];
            }
        }
    }
    pub fn scale(v: &mut [u8], c: u8) {
        v.iter_mut().for_each(|x| *x = mul(*x, c));
    }
}

/// The coefficient of frame `src` in repair `id` of packet `seq`: never 0, the same on both sides.
fn coef(seq: u32, id: u8, src: u32) -> u8 {
    let mut z = (seq as u64) << 32 ^ (src as u64) ^ ((id as u64) << 56) ^ 0x9e37_79b9_7f4a_7c15;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    (z % 255) as u8 + 1
}

/// A frame as a symbol: its length (u16) in front, then its bytes.
fn symbol(frame: &[u8]) -> Vec<u8> {
    let mut s = Vec::with_capacity(frame.len() + 2);
    s.extend_from_slice(&(frame.len() as u16).to_be_bytes());
    s.extend_from_slice(frame);
    s
}

/// One repair symbol: the sum over frames `first .. first + count`, made by packet `seq`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repair {
    pub seq: u32,
    pub id: u8,
    pub first: u32,
    pub count: u8,
    pub data: Vec<u8>,
}

/// Flags bit6: repair symbols follow the frame.
pub const FLAG: u8 = 0x40;
/// The most of a datagram a packet with repair symbols may take: the header and one shard.
pub const MAX_DATAGRAM: usize = HEADER + SHARD;
/// What a trailer with symbols takes besides them: count, back, span, length.
pub const TRAILER: usize = 5;
/// The longest window and the most repair symbols a packet a receiver of ours decodes (`hw.audio_code`): 32 frames
/// are 160 ms of 5 ms frames, beyond what a playout waits; 4 symbols of an Opus frame still fit a datagram.
pub const MAX_WINDOW: u8 = 32;
pub const MAX_REPAIRS: u8 = 4;
/// A number this far from the newest is another stream's (the sender started its pipeline again), as the playout
/// takes it.
const NEW_STREAM: u32 = 2_000;

/// The repair symbols in a datagram of frame `seq` whose own frame ends at `frame_end`. A trailer that does not add
/// up has none.
pub fn repairs(datagram: &[u8], frame_end: usize, seq: u32) -> Vec<Repair> {
    let Some(t) = datagram.get(frame_end..) else {
        return Vec::new();
    };
    if t.len() < TRAILER || t[0] == 0 {
        return Vec::new();
    }
    let (count, back, span) = (t[0] as usize, t[1], t[2]);
    let len = u16::from_be_bytes([t[3], t[4]]) as usize;
    // A symbol holds at least a length and a header; the frames summed all lie before this one.
    if len < 2 + HEADER || span == 0 || back < span || t.len() < TRAILER + count * len {
        return Vec::new();
    }
    (0..count)
        .map(|k| Repair {
            seq,
            id: k as u8,
            first: seq.wrapping_sub(back as u32),
            count: span,
            data: t[TRAILER + k * len..TRAILER + (k + 1) * len].to_vec(),
        })
        .collect()
}

/// A frame the code brought back, as its datagram went: its header and its payload (still sealed, if the stream is).
/// None for bytes that are no sound frame of number `seq` (a forged or damaged repair solved to nonsense).
pub fn recovered(seq: u32, datagram: &[u8]) -> Option<(Header, &[u8])> {
    let (h, rest) = Header::parse(datagram)?;
    (h.kind == KIND_AUDIO && h.seq == seq && h.data_shards == 1 && h.len as usize == rest.len())
        .then_some((h, rest))
}

/// The sender's side.
pub struct Encoder {
    window: usize,
    repairs: u8,
    ring: std::collections::VecDeque<(u32, Vec<u8>)>,
}

impl Encoder {
    pub fn new(window: usize, repairs: u8) -> Encoder {
        Encoder {
            window,
            repairs,
            ring: Default::default(),
        }
    }

    /// Appends the repair symbols to `packet`, frame `seq` as it goes out (its header already has `FLAG`), and keeps
    /// the frame for later packets. As many of the symbols as fit the datagram.
    pub fn append(&mut self, packet: &mut Vec<u8>, seq: u32) {
        let reps = self.push(seq, packet);
        let own = packet.len();
        packet.push(0);
        let Some(first) = reps.first() else {
            return;
        };
        let len = first.data.len();
        let fits = MAX_DATAGRAM.saturating_sub(own + TRAILER) / len.max(1);
        let count = reps.len().min(fits);
        if count == 0 {
            return;
        }
        packet[own] = count as u8;
        packet.push(seq.wrapping_sub(first.first) as u8);
        packet.push(first.count);
        packet.extend_from_slice(&(len as u16).to_be_bytes());
        for r in &reps[..count] {
            packet.extend_from_slice(&r.data);
        }
    }

    /// The repairs to send with frame `seq` (over the frames before it), then `frame` kept for the next ones.
    pub fn push(&mut self, seq: u32, frame: &[u8]) -> Vec<Repair> {
        // The frames summed are a run of numbers: after a jump (a new stream) the window starts over.
        if self
            .ring
            .back()
            .is_some_and(|(last, _)| seq != last.wrapping_add(1))
        {
            self.ring.clear();
        }
        let out = match (self.ring.front(), self.ring.back()) {
            (Some(&(first, _)), Some(_)) => {
                let len = self.ring.iter().map(|(_, s)| s.len()).max().unwrap_or(0);
                (0..self.repairs)
                    .map(|id| {
                        let mut data = vec![0u8; len];
                        for (s, sym) in &self.ring {
                            gf::axpy(&mut data, coef(seq, id, *s), sym);
                        }
                        Repair {
                            seq,
                            id,
                            first,
                            count: self.ring.len() as u8,
                            data,
                        }
                    })
                    .collect()
            }
            _ => Vec::new(),
        };
        self.ring.push_back((seq, symbol(frame)));
        while self.ring.len() > self.window {
            self.ring.pop_front();
        }
        out
    }
}

/// An equation not solved yet: Σ coef·frame = data, over frames still missing.
struct Eq {
    coefs: BTreeMap<u32, u8>,
    data: Vec<u8>,
}

/// The receiver's side.
pub struct Decoder {
    /// Frames further back than this behind the newest are given up.
    horizon: u32,
    newest: Option<u32>,
    known: HashMap<u32, Vec<u8>>,
    eqs: Vec<Eq>,
}

impl Decoder {
    pub fn new(window: usize) -> Decoder {
        Decoder {
            horizon: 2 * window as u32 + 2,
            newest: None,
            known: HashMap::new(),
            eqs: Vec::new(),
        }
    }

    /// A packet came: its frame and its repairs. Returns the frames recovered by it, in order, as their bytes.
    pub fn packet(&mut self, seq: u32, frame: &[u8], repairs: &[Repair]) -> Vec<(u32, Vec<u8>)> {
        // Another stream (the sender started its pipeline again): what is held is of no use to it.
        if self
            .newest
            .is_some_and(|n| seq.wrapping_sub(n).min(n.wrapping_sub(seq)) > NEW_STREAM)
        {
            self.newest = None;
            self.known.clear();
            self.eqs.clear();
        }
        if self.newest.is_none_or(|n| seq.wrapping_sub(n) as i32 > 0) {
            self.newest = Some(seq);
        }
        let mut learned = Vec::new();
        if let std::collections::hash_map::Entry::Vacant(e) = self.known.entry(seq) {
            e.insert(symbol(frame));
            learned.push(seq);
        }
        for r in repairs {
            let mut data = r.data.clone();
            let mut coefs = BTreeMap::new();
            for i in 0..r.count as u32 {
                let s = r.first.wrapping_add(i);
                let c = coef(r.seq, r.id, s);
                match self.known.get(&s) {
                    Some(sym) => gf::axpy(&mut data, c, sym),
                    None => {
                        coefs.insert(s, c);
                    }
                }
            }
            if !coefs.is_empty() {
                self.eqs.push(Eq { coefs, data });
            }
        }
        let mut out = Vec::new();
        self.substitute(&learned);
        loop {
            let solved = self.eliminate();
            if solved.is_empty() {
                break;
            }
            for (s, sym) in &solved {
                let len = u16::from_be_bytes([sym[0], sym[1]]) as usize;
                out.push((*s, sym[2..2 + len.min(sym.len() - 2)].to_vec()));
            }
            let seqs: Vec<u32> = solved.iter().map(|(s, _)| *s).collect();
            for (s, sym) in solved {
                self.known.insert(s, sym);
            }
            self.substitute(&seqs);
        }
        self.forget();
        out.sort_by_key(|(s, _)| s.wrapping_sub(seq) as i32);
        out
    }

    /// Frames now known taken out of every equation.
    fn substitute(&mut self, seqs: &[u32]) {
        for e in &mut self.eqs {
            for s in seqs {
                if let Some(c) = e.coefs.remove(s) {
                    gf::axpy(&mut e.data, c, &self.known[s]);
                }
            }
        }
        self.eqs.retain(|e| !e.coefs.is_empty());
    }

    /// Gauss-Jordan over the equations held; each row left with one unknown is a frame.
    fn eliminate(&mut self) -> Vec<(u32, Vec<u8>)> {
        if self.eqs.is_empty() {
            return Vec::new();
        }
        let cols: Vec<u32> = {
            let mut c: Vec<u32> = self
                .eqs
                .iter()
                .flat_map(|e| e.coefs.keys().copied())
                .collect();
            c.sort_unstable();
            c.dedup();
            c
        };
        let idx: HashMap<u32, usize> = cols.iter().enumerate().map(|(i, s)| (*s, i)).collect();
        let len = self.eqs.iter().map(|e| e.data.len()).max().unwrap_or(0);
        let mut rows: Vec<(Vec<u8>, Vec<u8>)> = self
            .eqs
            .drain(..)
            .map(|e| {
                let mut m = vec![0u8; cols.len()];
                for (s, c) in &e.coefs {
                    m[idx[s]] = *c;
                }
                let mut d = e.data;
                d.resize(len, 0);
                (m, d)
            })
            .collect();
        let mut r = 0;
        for c in 0..cols.len() {
            let Some(p) = (r..rows.len()).find(|&i| rows[i].0[c] != 0) else {
                continue;
            };
            rows.swap(r, p);
            let iv = gf::inv(rows[r].0[c]);
            gf::scale(&mut rows[r].0, iv);
            gf::scale(&mut rows[r].1, iv);
            let (pm, pd) = rows[r].clone();
            for (i, row) in rows.iter_mut().enumerate() {
                if i != r && row.0[c] != 0 {
                    let f = row.0[c];
                    gf::axpy(&mut row.0, f, &pm);
                    gf::axpy(&mut row.1, f, &pd);
                }
            }
            r += 1;
        }
        let mut solved = Vec::new();
        for (m, d) in rows.into_iter().take(r) {
            let nz: Vec<usize> = (0..m.len()).filter(|&i| m[i] != 0).collect();
            if nz.len() == 1 {
                solved.push((cols[nz[0]], d));
            } else {
                let coefs = nz.into_iter().map(|i| (cols[i], m[i])).collect();
                self.eqs.push(Eq { coefs, data: d });
            }
        }
        solved
    }

    fn forget(&mut self) {
        let n = match self.newest {
            Some(n) => n,
            None => return,
        };
        let h = self.horizon;
        self.known.retain(|s, _| n.wrapping_sub(*s) <= h);
        let keep: Vec<Eq> = std::mem::take(&mut self.eqs)
            .into_iter()
            .filter(|e| !e.coefs.keys().any(|s| n.wrapping_sub(*s) > h))
            .collect();
        self.eqs = keep;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame's bytes: different for each number, of a length that varies a little.
    fn frame(seq: u32) -> Vec<u8> {
        let len = 100 + (seq % 21) as usize;
        (0..len)
            .map(|i| (seq.wrapping_mul(31) as usize + i * 7) as u8)
            .collect()
    }

    #[test]
    fn the_field_inverts() {
        for a in 1..=255u8 {
            assert_eq!(gf::mul(a, gf::inv(a)), 1, "{a}");
        }
    }

    #[test]
    fn a_lost_frame_comes_back_with_the_next_packet_the_same_bytes() {
        let (mut e, mut d) = (Encoder::new(8, 1), Decoder::new(8));
        for s in 0..20u32 {
            let r = e.push(s, &frame(s));
            if s == 9 {
                continue;
            }
            let got = d.packet(s, &frame(s), &r);
            if s == 10 {
                assert_eq!(got, vec![(9, frame(9))]);
            } else {
                assert!(got.is_empty(), "{s}: {got:?}");
            }
        }
    }

    #[test]
    fn a_burst_of_three_comes_back_once_three_repairs_have_come() {
        let (mut e, mut d) = (Encoder::new(8, 1), Decoder::new(8));
        let mut back = Vec::new();
        for s in 0..20u32 {
            let r = e.push(s, &frame(s));
            if (5..8).contains(&s) {
                continue;
            }
            for (f, b) in d.packet(s, &frame(s), &r) {
                back.push((s, f));
                assert_eq!(b, frame(f));
            }
        }
        assert_eq!(back, vec![(10, 5), (10, 6), (10, 7)]);
    }

    #[test]
    fn the_numbers_wrap_around() {
        let (mut e, mut d) = (Encoder::new(6, 1), Decoder::new(6));
        let start = u32::MAX - 5;
        for i in 0..12u32 {
            let s = start.wrapping_add(i);
            let r = e.push(s, &frame(s));
            if s == u32::MAX || s == 0 {
                continue;
            }
            let got = d.packet(s, &frame(s), &r);
            if s == 2 {
                assert_eq!(got, vec![(u32::MAX, frame(u32::MAX)), (0, frame(0))]);
            }
        }
    }

    // ---- On the wire ------------------------------------------------------------------------------------------

    /// Frame `seq` as a sender's datagram: the header with `FLAG`, pts seq·5 ms, a payload of `len` bytes.
    fn datagram(seq: u32, len: usize) -> Vec<u8> {
        let mut b = Header {
            kind: KIND_AUDIO,
            flags: FLAG,
            index: 0,
            data_shards: 1,
            parity_shards: 0,
            seq,
            pts_us: seq.wrapping_mul(5000),
            len: len as u32,
            host: 7,
            delay: 150,
        }
        .to_bytes()
        .to_vec();
        b.extend((0..len).map(|i| (seq as usize * 13 + i) as u8));
        b
    }

    #[test]
    fn the_trailer_is_a_count_the_window_a_length_and_the_symbols() {
        let mut e = Encoder::new(4, 2);
        let mut last = Vec::new();
        for seq in 0..=10 {
            last = datagram(seq, 96);
            e.append(&mut last, seq);
        }
        let own = HEADER + 96;
        // Each symbol is the longest datagram of the window with its two bytes of length.
        let len = own + 2;
        assert_eq!(last.len(), own + TRAILER + 2 * len);
        assert_eq!(
            &last[own..own + TRAILER],
            &[2, 4, 4, (len >> 8) as u8, len as u8],
            "two symbols over the four frames before"
        );
        let got = repairs(&last, own, 10);
        assert_eq!(got.len(), 2);
        assert_eq!(
            got.iter()
                .map(|r| (r.seq, r.id, r.first, r.count, r.data.len()))
                .collect::<Vec<_>>(),
            [(10, 0, 6, 4, len), (10, 1, 6, 4, len)]
        );
        // The first packet of a stream has nothing before it: a count of 0 and no more.
        let mut first = datagram(0, 96);
        Encoder::new(4, 2).append(&mut first, 0);
        assert_eq!(first.len(), own + 1);
        assert!(repairs(&first, own, 0).is_empty());
    }

    #[test]
    fn a_lost_datagram_comes_back_from_the_next_ones_trailer_header_and_all() {
        let (mut e, mut d) = (Encoder::new(4, 1), Decoder::new(4));
        for seq in 0..30u32 {
            // Lengths that differ, as Opus frames do.
            let len = 80 + (seq % 9) as usize;
            let own = HEADER + len;
            let mut p = datagram(seq, len);
            e.append(&mut p, seq);
            if seq == 17 {
                continue;
            }
            let back = d.packet(seq, &p[..own], &repairs(&p, own, seq));
            if seq == 18 {
                assert_eq!(back.len(), 1);
                let (s, bytes) = &back[0];
                assert_eq!((*s, bytes), (17, &datagram(17, 80 + 17 % 9)));
                let (h, payload) = recovered(*s, bytes).expect("a sound frame");
                assert_eq!((h.seq, h.pts_us, h.host, h.delay), (17, 85_000, 7, 150));
                assert_eq!(payload.len(), 80 + 17 % 9);
            } else {
                assert!(back.is_empty(), "{seq}");
            }
        }
    }

    #[test]
    fn symbols_that_do_not_fit_the_datagram_are_left_out() {
        // Raw PCM: 960 bytes a frame, no room for a symbol of 986.
        let mut e = Encoder::new(4, 2);
        let mut last = Vec::new();
        for seq in 0..6 {
            last = datagram(seq, 960);
            e.append(&mut last, seq);
        }
        assert_eq!(last.len(), HEADER + 960 + 1);
        assert_eq!(last[HEADER + 960], 0);
        // Long Opus frames: of three symbols asked for, the two that fit.
        let mut e = Encoder::new(4, 3);
        for seq in 0..6 {
            last = datagram(seq, 400);
            e.append(&mut last, seq);
        }
        assert_eq!(last[HEADER + 400], 2);
        assert!(last.len() <= MAX_DATAGRAM);
    }

    #[test]
    fn a_trailer_that_does_not_add_up_has_no_symbols() {
        let own = HEADER + 10;
        let with = |t: &[u8]| {
            let mut p = datagram(9, 10);
            p.extend_from_slice(t);
            repairs(&p, own, 9).len()
        };
        assert_eq!(with(&[]), 0, "an older sender's frame");
        assert_eq!(with(&[2, 4, 4, 0, 40]), 0, "two symbols said, none there");
        assert_eq!(with(&[1, 4, 4, 0, 3, 1, 2, 3]), 0, "shorter than a header");
        let sym = [0u8; 40];
        let t = |back: u8, span: u8| [&[1, back, span, 0, 40][..], &sym[..]].concat();
        assert_eq!(with(&t(4, 4)), 1);
        assert_eq!(
            with(&t(2, 4)),
            0,
            "frames from this one on are not before it"
        );
        assert_eq!(with(&t(4, 0)), 0, "a sum of nothing");
        // Bytes that solve to something that is no sound frame of that number are not played.
        assert!(recovered(9, &datagram(9, 10)).is_some());
        assert!(recovered(8, &datagram(9, 10)).is_none());
        assert!(recovered(9, &datagram(9, 10)[..own - 1]).is_none());
        assert!(recovered(9, &[0u8; 5]).is_none());
    }

    #[test]
    fn a_new_stream_starts_the_window_and_the_decoder_over() {
        let (mut e, mut d) = (Encoder::new(4, 1), Decoder::new(4));
        let send = |e: &mut Encoder, seq: u32| {
            let mut p = datagram(seq, 50);
            e.append(&mut p, seq);
            p
        };
        let own = HEADER + 50;
        for seq in 5000..5010 {
            let p = send(&mut e, seq);
            d.packet(seq, &p[..own], &repairs(&p, own, seq));
        }
        // The sender's pipeline started again, its numbers from 0: the first packet sums nothing of the old stream.
        let p = send(&mut e, 0);
        assert_eq!(p[own], 0);
        d.packet(0, &p[..own], &repairs(&p, own, 0));
        let _lost = send(&mut e, 1);
        let p = send(&mut e, 2);
        let back = d.packet(2, &p[..own], &repairs(&p, own, 2));
        assert_eq!(back, vec![(1, datagram(1, 50))]);
    }

    // ---- The comparison on simulated losses ------------------------------------------------------------------

    /// Which packets are lost: independent, or in bursts (Gilbert-Elliott: a bad state that loses every packet,
    /// entered and left so the average loss is `p` and a burst `burst` packets long on average).
    struct Losses {
        p: f64,
        burst: f64,
        bad: bool,
        rng: u64,
        /// Pauses instead (as AWDL's): every `every` ms or so (±25 %), `gap` ms with nothing through, else nothing lost.
        pauses: Option<(f64, f64)>,
        pause_at: f64,
        pauses_seen: u32,
    }
    impl Losses {
        fn new(p: f64, burst: f64, seed: u64) -> Losses {
            Losses {
                p,
                burst,
                bad: false,
                rng: seed | 1,
                pauses: None,
                pause_at: 0.0,
                pauses_seen: 0,
            }
        }
        fn pauses(gap: f64, every: f64, seed: u64) -> Losses {
            let mut l = Losses::new(0.0, 1.0, seed);
            l.pauses = Some((gap, every));
            l.pause_at = 500.0 + every * l.uniform();
            l
        }
        /// Whether a datagram sent at `t` ms is lost; `t` never goes back.
        fn lost_at(&mut self, t: f64) -> bool {
            let Some((gap, every)) = self.pauses else {
                return self.lost();
            };
            while t >= self.pause_at + gap {
                self.pause_at += every * (0.75 + 0.5 * self.uniform());
            }
            let lost = t >= self.pause_at;
            if lost && !self.bad {
                self.pauses_seen += 1;
            }
            self.bad = lost;
            lost
        }
        fn uniform(&mut self) -> f64 {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 7;
            self.rng ^= self.rng << 17;
            (self.rng >> 11) as f64 / (1u64 << 53) as f64
        }
        fn lost(&mut self) -> bool {
            if self.burst <= 1.0 {
                return self.uniform() < self.p;
            }
            let leave = 1.0 / self.burst;
            let enter = self.p * leave / (1.0 - self.p);
            let u = self.uniform();
            self.bad = if self.bad { u >= leave } else { u < enter };
            self.bad
        }
    }

    const N: u32 = 40_000;
    /// For the tests that run every time: 20 s of 5 ms frames, enough for a few hundred losses.
    const QUICK: u32 = 4_000;
    /// A frame's datagram: 24-byte header, 80 bytes of Opus (128 kbit/s, 5 ms), 16-byte tag.
    const FRAME: usize = 120;

    /// When each frame became playable, in frames after its own time (None: never), and the bytes sent per frame.
    type Run = (Vec<Option<u32>>, f64);

    fn none(l: &mut Losses) -> Run {
        let at = (0..N)
            .map(|n| (!l.lost_at(n as f64 * 5.0)).then_some(0))
            .collect();
        (at, FRAME as f64)
    }

    /// Our copies: frame n again in packets n + d.
    fn copies(l: &mut Losses, ds: &[u32]) -> Run {
        copies_n(l, ds, N)
    }

    /// The same over `frames` frames.
    fn copies_n(l: &mut Losses, ds: &[u32], frames: u32) -> Run {
        let came: Vec<bool> = (0..frames + 8)
            .map(|n| !l.lost_at(n as f64 * 5.0))
            .collect();
        let at = (0..frames)
            .map(|n| {
                std::iter::once(0)
                    .chain(ds.iter().copied())
                    .find(|&d| came[(n + d) as usize])
            })
            .collect();
        (at, (FRAME + 1 + ds.len() * FRAME) as f64)
    }

    /// Reed-Solomon k + m as Sunshine sends it: k frames, then m parity datagrams right after the k-th; any k of
    /// the k + m bring the block back, when the k-th of them comes.
    fn rs(l: &mut Losses, k: u32, m: u32) -> Run {
        let mut at = Vec::with_capacity(N as usize);
        for b in 0..N / k {
            let came: Vec<bool> = (0..k + m)
                .map(|j| !l.lost_at((b * k + j.min(k - 1)) as f64 * 5.0))
                .collect();
            let got = came.iter().filter(|c| **c).count() as u32;
            for i in 0..k {
                at.push(if came[i as usize] {
                    Some(0)
                } else if got >= k {
                    // Recovered once the k-th datagram that came is there; parity comes at the block's last frame.
                    let mut seen = 0;
                    let mut when = 0;
                    for (j, c) in came.iter().enumerate() {
                        if *c {
                            seen += 1;
                            if seen == k {
                                when = (j as u32).min(k - 1);
                                break;
                            }
                        }
                    }
                    Some(when.saturating_sub(i))
                } else {
                    None
                });
            }
        }
        // RTP header on a parity datagram; the frames' own datagrams are counted as ours.
        (
            at,
            FRAME as f64 + m as f64 / k as f64 * (FRAME + 28 + 12) as f64,
        )
    }

    /// The sliding-window code, `r` repairs in each frame's datagram over the `w` frames before it.
    fn rlc(l: &mut Losses, w: usize, r: u8) -> Run {
        rlc_with(l, w, r, false)
    }

    /// The same with a plain copy of frame n−1 in each datagram too.
    fn rlc_with(l: &mut Losses, w: usize, r: u8, copy: bool) -> Run {
        rlc_n(l, w, r, copy, N)
    }

    /// The same over `frames` frames.
    fn rlc_n(l: &mut Losses, w: usize, r: u8, copy: bool, frames: u32) -> Run {
        let (mut e, mut d) = (Encoder::new(w, r), Decoder::new(w));
        let mut at: Vec<Option<u32>> = vec![None; frames as usize];
        let mut bytes = 0usize;
        let f = vec![0x5au8; FRAME];
        for s in 0..frames + w as u32 {
            let rep = e.push(s, &f);
            // As `Encoder::append` lays them out: a count, and with symbols the rest of the trailer.
            bytes += FRAME + 1 + rep.iter().map(|x| x.data.len()).sum::<usize>();
            if !rep.is_empty() {
                bytes += TRAILER - 1;
            }
            if copy {
                bytes += FRAME + 1;
            }
            if l.lost_at(s as f64 * 5.0) {
                continue;
            }
            if s < frames {
                at[s as usize] = Some(0);
            }
            if copy && s > 0 {
                let p = s - 1;
                if p < frames && at[p as usize].is_none() {
                    at[p as usize] = Some(1);
                }
                for (g, _) in d.packet(p, &f, &[]) {
                    if g < frames && at[g as usize].is_none() {
                        at[g as usize] = Some(s - g);
                    }
                }
            }
            for (g, _) in d.packet(s, &f, &rep) {
                if g < frames && at[g as usize].is_none() {
                    at[g as usize] = Some(s - g);
                }
            }
        }
        (at, bytes as f64 / (frames + w as u32) as f64)
    }

    /// A way of repair by its name in the tables.
    type Scheme = (&'static str, Box<dyn Fn(&mut Losses) -> Run>);

    /// Frames not playable within `wait` frames, in %.
    fn residual(at: &[Option<u32>], wait: u32) -> f64 {
        100.0 * at.iter().filter(|a| a.is_none_or(|a| a > wait)).count() as f64 / at.len() as f64
    }

    /// What the experiment found, kept as a test on a tenth of its frames: at 5 % of packets lost one at a time, one
    /// symbol over four frames has nearly every lost frame back within 5 ms, where the copies have none back yet
    /// (the nearest comes after 10 ms), at two thirds of their bytes.
    #[test]
    fn losses_one_at_a_time_come_back_sooner_from_the_code_and_cost_less() {
        let mut l = Losses::new(0.05, 1.0, 0x1234_5678 ^ 50);
        let (code, code_bytes) = rlc_n(&mut l, 4, 1, false, QUICK);
        let mut l = Losses::new(0.05, 1.0, 0x1234_5678 ^ 50);
        let (copies, copies_bytes) = copies_n(&mut l, &[2, 4], QUICK);
        let lost = residual(&copies, 0);
        assert!((3.5..6.5).contains(&lost), "{lost} % lost");
        // Within 5 ms: the code has all back but those whose next packet was lost too; the copies none.
        assert!(residual(&code, 1) < 0.6, "{}", residual(&code, 1));
        assert_eq!(residual(&copies, 1), lost);
        // In the end both leave a few hundredths of a percent.
        assert!(residual(&code, 8) < 0.1, "{}", residual(&code, 8));
        assert!(residual(&copies, 8) < 0.1, "{}", residual(&copies, 8));
        assert!(
            code_bytes < copies_bytes * 0.7,
            "{code_bytes} against {copies_bytes}"
        );
    }

    /// The other half of what it found: when packets are lost three in a row on average, one symbol a packet over
    /// four frames brings back fewer than the copies do (a burst longer than the window is gone for good), and
    /// three symbols over sixteen frames bring back more than either, at more bytes than the copies.
    #[test]
    fn bursts_want_a_longer_window_and_more_symbols_than_losses_one_at_a_time() {
        let run =
            |f: &dyn Fn(&mut Losses) -> Run| f(&mut Losses::new(0.10, 3.0, 0x1234_5678 ^ 100));
        let (small, small_bytes) = run(&|l| rlc_n(l, 4, 1, false, QUICK));
        let (big, big_bytes) = run(&|l| rlc_n(l, 16, 3, false, QUICK));
        let (copies, copies_bytes) = run(&|l| copies_n(l, &[2, 4], QUICK));
        // Waiting 40 ms, by when every way has brought back what it can.
        let (small, big, copies) = (residual(&small, 8), residual(&big, 8), residual(&copies, 8));
        assert!(small > copies, "code w4 r1 {small} %, copies {copies} %");
        assert!(big < copies, "code w16 r3 {big} %, copies {copies} %");
        assert!(big < small / 2.0, "code w16 r3 {big} %, w4 r1 {small} %");
        assert!(small_bytes < copies_bytes && copies_bytes < big_bytes);
    }

    /// The table: run with `cargo test --release -p luch-proto fec::tests::compare -- --ignored --nocapture`.
    #[test]
    #[ignore = "a table of seventeen ways of repair on six networks, 40 000 frames each, for reading: --nocapture"]
    fn compare() {
        let schemes: Vec<Scheme> = vec![
            ("none", Box::new(none)),
            ("copies n-2,n-4 (now)", Box::new(|l| copies(l, &[2, 4]))),
            ("copies n-1,n-2", Box::new(|l| copies(l, &[1, 2]))),
            ("copies n-1,n-3,n-6", Box::new(|l| copies(l, &[1, 3, 6]))),
            ("RS 4+2 (Sunshine)", Box::new(|l| rs(l, 4, 2))),
            ("RS 4+4", Box::new(|l| rs(l, 4, 4))),
            ("RLC w6 r1", Box::new(|l| rlc(l, 6, 1))),
            ("RLC w8 r1", Box::new(|l| rlc(l, 8, 1))),
            ("RLC w3 r2", Box::new(|l| rlc(l, 3, 2))),
            ("RLC w4 r2", Box::new(|l| rlc(l, 4, 2))),
            ("RLC w6 r2", Box::new(|l| rlc(l, 6, 2))),
            ("RLC w8 r2", Box::new(|l| rlc(l, 8, 2))),
            ("copies n-1,n-2,n-3", Box::new(|l| copies(l, &[1, 2, 3]))),
            ("copies n-1,n-2,n-4", Box::new(|l| copies(l, &[1, 2, 4]))),
            ("RLC w8 r3", Box::new(|l| rlc(l, 8, 3))),
            (
                "copy n-1 + RLC w8 r1",
                Box::new(|l| rlc_with(l, 8, 1, true)),
            ),
            (
                "copy n-1 + RLC w8 r2",
                Box::new(|l| rlc_with(l, 8, 2, true)),
            ),
        ];
        let waits = [0u32, 1, 2, 4, 6, 8];
        for (p, burst) in [
            (0.05, 1.0),
            (0.10, 1.0),
            (0.20, 1.0),
            (0.30, 1.0),
            (0.10, 3.0),
            (0.30, 3.0),
        ] {
            println!(
                "\nloss {:.0} %, {} — frames lost (%) if waiting at most:",
                p * 100.0,
                if burst > 1.0 {
                    format!("bursts of {burst} on average")
                } else {
                    "independent".into()
                }
            );
            print!("{:<22}{:>8}", "", "B/frame");
            for w in waits {
                print!("{:>8}", format!("{} ms", w * 5));
            }
            println!();
            for (name, f) in &schemes {
                let mut l = Losses::new(p, burst, 0x1234_5678 ^ (p * 1000.0) as u64);
                let (at, b) = f(&mut l);
                print!("{name:<22}{b:>8.0}");
                for w in waits {
                    print!("{:>8.2}", residual(&at, w));
                }
                println!();
            }
        }
    }

    fn table(
        title: &str,
        schemes: &[Scheme],
        waits: &[u32],
        make: &dyn Fn() -> Losses,
        per_pause: bool,
    ) {
        println!("\n{title}");
        print!("{:<22}{:>8}", "", "B/frame");
        for w in waits {
            print!("{:>8}", format!("{} ms", w * 5));
        }
        println!();
        for (name, f) in schemes {
            let mut l = make();
            let (at, b) = f(&mut l);
            print!("{name:<22}{b:>8.0}");
            for &w in waits {
                if per_pause {
                    let lost = at.iter().filter(|a| a.is_none_or(|a| a > w)).count();
                    print!("{:>8.1}", lost as f64 * 5.0 / l.pauses_seen.max(1) as f64);
                } else {
                    print!("{:>8.2}", residual(&at, w));
                }
            }
            println!();
        }
    }

    fn three() -> Vec<Scheme> {
        vec![
            ("none", Box::new(none)),
            ("RS 4+2 (Sunshine)", Box::new(|l| rs(l, 4, 2))),
            ("RS 4+8 (our traffic)", Box::new(|l| rs(l, 4, 8))),
            ("copies n-2,n-4 (now)", Box::new(|l| copies(l, &[2, 4]))),
            ("stream w4 r2", Box::new(|l| rlc(l, 4, 2))),
            ("stream w8 r2", Box::new(|l| rlc(l, 8, 2))),
            ("stream w16 r2", Box::new(|l| rlc(l, 16, 2))),
            ("stream w16 r1", Box::new(|l| rlc(l, 16, 1))),
        ]
    }

    /// `cargo test --release -p luch-proto --lib fec::tests::sweep -- --ignored --nocapture`
    #[test]
    #[ignore = "the long sweep: eight ways of repair at six loss rates, 40 000 frames each, printed as a table"]
    fn sweep() {
        let s = three();
        for p in [0.1, 0.2, 0.3, 0.4, 0.5, 0.6] {
            table(
                &format!(
                    "loss {:.0} %, independent — frames lost (%) if waiting at most:",
                    p * 100.0
                ),
                &s,
                &[1, 2, 4, 6, 8],
                &|| Losses::new(p, 1.0, 0xfeed ^ (p * 1000.0) as u64),
                false,
            );
        }
    }

    /// One pause now and then, nothing lost between (AWDL leaving the channel): sound lost per pause, in ms.
    /// `cargo test --release -p luch-proto --lib fec::tests::pauses -- --ignored --nocapture`
    #[test]
    #[ignore = "a table of eight ways of repair over five lengths of pause, 40 000 frames each, for reading"]
    fn pauses() {
        let s = three();
        for gap in [10.0, 20.0, 40.0, 60.0, 80.0] {
            table(
                &format!("a pause of {gap} ms about once a second — sound lost per pause (ms) if waiting at most:"),
                &s,
                &[2, 4, 8, 12, 16, 20, 24],
                &|| Losses::pauses(gap, 1000.0, 0xa1d1 ^ gap as u64),
                true,
            );
        }
    }
}
