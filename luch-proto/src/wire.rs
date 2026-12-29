//! The media datagram of PROTOCOL.md section 4: the 24-byte header, cutting a frame into shards, joining shards back
//! into frames. Pure code without sockets, so every sender and receiver (Linux, Windows) shares one copy.

use std::time::Instant;

pub const HEADER: usize = 24;
/// Data bytes per datagram: HEADER + SHARD = 1400, safe under a 1500 MTU.
pub const SHARD: usize = 1376;

pub const KIND_VIDEO: u8 = 1;
pub const KIND_AUDIO: u8 = 2;
pub const F_IDR: u8 = 1;
pub const F_CONFIG: u8 = 2;
pub const F_PARITY: u8 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Header {
    pub kind: u8,
    pub flags: u8,
    pub index: u16,
    pub data_shards: u16,
    pub parity_shards: u16,
    pub seq: u32,
    pub pts_us: u32,
    pub len: u32,
    /// Capture to send on the sender, in 0.1 ms.
    pub host: u16,
    /// The playout delay D in 0.1 ms (PROTOCOL.md 4k); 0 = as soon as possible. Sealed frames authenticate it.
    pub delay: u16,
}

impl Header {
    /// Big-endian bytes. A sender's `header` leaves the playout delay D (bytes 22..24, PROTOCOL.md 4k) at 0, "as soon
    /// as possible": one playing to a group writes each receiver's own D over it.
    pub fn to_bytes(&self) -> [u8; HEADER] {
        let mut h = [0u8; HEADER];
        h[0] = self.kind;
        h[1] = self.flags;
        h[2..4].copy_from_slice(&self.index.to_be_bytes());
        h[4..6].copy_from_slice(&self.data_shards.to_be_bytes());
        h[6..8].copy_from_slice(&self.parity_shards.to_be_bytes());
        h[8..12].copy_from_slice(&self.seq.to_be_bytes());
        h[12..16].copy_from_slice(&self.pts_us.to_be_bytes());
        h[16..20].copy_from_slice(&self.len.to_be_bytes());
        h[20..22].copy_from_slice(&self.host.to_be_bytes());
        h[22..24].copy_from_slice(&self.delay.to_be_bytes());
        h
    }

    /// The header and the shard that follows it.
    pub fn parse(b: &[u8]) -> Option<(Header, &[u8])> {
        if b.len() < HEADER {
            return None;
        }
        let u16at = |o: usize| u16::from_be_bytes([b[o], b[o + 1]]);
        let u32at = |o: usize| u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        let h = Header {
            kind: b[0],
            flags: b[1],
            index: u16at(2),
            data_shards: u16at(4),
            parity_shards: u16at(6),
            seq: u32at(8),
            pts_us: u32at(12),
            len: u32at(16),
            host: u16at(20),
            delay: u16at(22),
        };
        Some((h, &b[HEADER..]))
    }
}

/// The header as loose fields, in wire order (no FEC yet, so no parity shards).
#[allow(clippy::too_many_arguments)]
pub fn header(
    kind: u8,
    flags: u8,
    index: u16,
    data_shards: u16,
    seq: u32,
    pts_us: u32,
    len: u32,
    host: u16,
) -> [u8; HEADER] {
    Header {
        kind,
        flags,
        index,
        data_shards,
        parity_shards: 0,
        seq,
        pts_us,
        len,
        host,
        delay: 0,
    }
    .to_bytes()
}

/// One frame cut into datagram parts: a header for each shard and the shard itself. An empty frame still makes one
/// (empty) shard so the receiver sees its sequence number. The last shard is not padded; `len` cuts the frame.
pub fn shards<'a>(
    kind: u8,
    flags: u8,
    seq: u32,
    pts_us: u32,
    host: u16,
    data: &'a [u8],
) -> impl Iterator<Item = ([u8; HEADER], &'a [u8])> + 'a {
    let n = data.len().div_ceil(SHARD).max(1);
    (0..n).map(move |i| {
        let chunk = &data[(i * SHARD).min(data.len())..((i + 1) * SHARD).min(data.len())];
        let h = header(
            kind,
            flags,
            i as u16,
            n as u16,
            seq,
            pts_us,
            data.len() as u32,
            host,
        );
        (h, chunk)
    })
}

/// How many parity shards go with a frame of `data` shards: one for each ten, at least one.
pub fn parity_count(data: usize) -> usize {
    data.div_ceil(10)
}

/// A frame's `count` parity shards: number j is the XOR of the data shards i with i % count == j, the last one padded
/// with zeros. One loss in each group is put back, so a run of up to `count` lost datagrams is too.
pub fn parity(data: &[u8], count: usize) -> Vec<Vec<u8>> {
    let mut out = vec![vec![0u8; SHARD]; count];
    if count > 0 {
        for (i, shard) in data.chunks(SHARD).enumerate() {
            xor(&mut out[i % count], shard);
        }
    }
    out
}

fn xor(to: &mut [u8], from: &[u8]) {
    for (t, f) in to.iter_mut().zip(from) {
        *t ^= f;
    }
}

/// 19-byte OpusHead (RFC 7845) for 48 kHz stereo: the audio codec-config packet, MediaCodec CSD-0.
pub fn opus_head() -> [u8; 19] {
    let mut h = [0u8; 19];
    h[..8].copy_from_slice(b"OpusHead");
    h[8] = 1; // version
    h[9] = 2; // channels
              // Pre-skip: the encoder's lookahead, the samples before the first real one. 2.5 ms for the restricted-lowdelay
              // encoder luchd runs (no SILK, no delay compensation); 312 (6.5 ms) is that of the voip and audio modes. A
              // decoder that takes it skips that much at the start and puts its timing that much behind.
    h[10..12].copy_from_slice(&120u16.to_le_bytes());
    h[12..16].copy_from_slice(&48_000u32.to_le_bytes());
    h
}

pub struct Frame {
    pub seq: u32,
    pub pts_us: u32,
    pub idr: bool,
    pub host: u16,
    pub data: Vec<u8>,
}

#[derive(Default)]
pub struct Push {
    pub frame: Option<Frame>,
    /// An IDR is needed and has not been asked for yet.
    pub want_keyframe: bool,
}

struct Cur {
    hdr: Header,
    /// The shards one after another as they came: in order (as they nearly always come) they are the frame already.
    buf: Vec<u8>,
    /// Where each shard is in `buf` (offset, length); None until it comes.
    at: Vec<Option<(u32, u32)>>,
    got: usize,
    in_order: bool,
    /// The parity shards that came.
    spare: Vec<Option<Vec<u8>>>,
}

impl Cur {
    /// Puts the missing shards back when every group lacks at most one and has its parity; how many, or None.
    fn repair(&mut self) -> Option<u32> {
        let groups = self.spare.len();
        if self.at.len() - self.got > groups {
            return None;
        }
        let mut lost = vec![None; groups];
        for i in (0..self.at.len()).filter(|&i| self.at[i].is_none()) {
            self.spare[i % groups].as_ref()?;
            if lost[i % groups].replace(i).is_some() {
                return None;
            }
        }
        let mut back = 0;
        for (j, i) in lost.into_iter().enumerate() {
            let Some(i) = i else { continue };
            let mut shard = self.spare[j].take()?;
            for (o, n) in self.at.iter().skip(j).step_by(groups).flatten() {
                xor(&mut shard, &self.buf[*o as usize..(*o + *n) as usize]);
            }
            // Every shard is full but the last.
            shard.truncate((self.hdr.len as usize).saturating_sub(i * SHARD));
            self.at[i] = Some((self.buf.len() as u32, shard.len() as u32));
            self.buf.extend_from_slice(&shard);
            self.got += 1;
            back += 1;
        }
        self.in_order = false;
        Some(back)
    }
}

/// Opens a sealed frame in place (PROTOCOL.md 4, sealed media), given its header; false when it does not.
pub type Opener = Box<dyn FnMut(&Header, &mut Vec<u8>) -> bool + Send>;

/// Frames from shards, the way the protocol's receiver rules say: a frame goes out the moment its last shard is in, a
/// frame is lost when a packet of a later frame arrives, after a loss everything is dropped until an IDR.
pub struct Assembler {
    cur: Option<Cur>,
    open: Option<Opener>,
    last_done: Option<u32>,
    wait_idr: bool,
    asked: bool,
    asked_at: Option<Instant>,
    pub lost: u32,
    /// Shards put back from the parity.
    pub repaired: u32,
}

impl Default for Assembler {
    fn default() -> Self {
        Self::new()
    }
}

/// `a` is later than `b`, with the counter wrapping.
fn later(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

impl Assembler {
    pub fn new() -> Self {
        Assembler {
            cur: None,
            open: None,
            last_done: None,
            wait_idr: true,
            asked: true,
            asked_at: Some(Instant::now()),
            lost: 0,
            repaired: 0,
        }
    }

    /// Frames of a sealed session: each is opened the moment its last shard is in, before anything in it counts; one
    /// that does not open is a lost frame, and an IDR is asked for.
    pub fn sealed(open: Opener) -> Self {
        Assembler {
            open: Some(open),
            ..Self::new()
        }
    }

    pub fn push(&mut self, h: &Header, data: &[u8]) -> Push {
        let mut out = Push::default();
        if h.kind != KIND_VIDEO
            || h.data_shards == 0
            || h.data_shards > 4096
            || h.parity_shards > h.data_shards
        {
            return out;
        }
        if self.last_done.is_some_and(|d| !later(h.seq, d)) {
            return out; // an old or repeated frame
        }
        match &self.cur {
            Some(c) if c.hdr.seq == h.seq => {}
            Some(c) if later(h.seq, c.hdr.seq) => {
                self.lost += 1;
                self.wait_idr = true;
                self.cur = None;
            }
            Some(_) => return out, // a late shard of a frame already given up
            // A whole frame (or more) that never came: a still screen's frames are one datagram each, and one lost
            // went unnoticed, the next pictures decoded on a reference that was not there and the damage stayed on
            // every still part of the picture (P_Skip) until an IDR that nobody asked for.
            None if self.last_done.is_some_and(|d| h.seq != d.wrapping_add(1)) => {
                self.lost += h
                    .seq
                    .wrapping_sub(self.last_done.unwrap_or(0))
                    .wrapping_sub(1);
                self.wait_idr = true;
            }
            None => {}
        }
        // One buffer for the whole frame, sized by its header (no more than its shards can carry: a forged length
        // reserves nothing), instead of one per shard: a 1080p key frame is over a hundred shards.
        let cur = self.cur.get_or_insert_with(|| Cur {
            hdr: *h,
            buf: Vec::with_capacity((h.len as usize).min(h.data_shards as usize * SHARD)),
            at: vec![None; h.data_shards as usize],
            got: 0,
            in_order: true,
            spare: vec![None; h.parity_shards as usize],
        });
        let i = h.index as usize;
        if h.flags & F_PARITY != 0 {
            if data.len() == SHARD {
                if let Some(s) = cur.spare.get_mut(i) {
                    s.get_or_insert_with(|| data.to_vec());
                }
            }
        } else if i < cur.at.len() && cur.at[i].is_none() {
            cur.in_order &= i == cur.got;
            cur.at[i] = Some((cur.buf.len() as u32, data.len() as u32));
            cur.buf.extend_from_slice(data);
            cur.got += 1;
        }
        if cur.got < cur.at.len() {
            match cur.repair() {
                Some(n) => self.repaired += n,
                None => return out,
            }
        }
        let c = self.cur.take().unwrap();
        self.last_done = Some(c.hdr.seq);
        let mut data = if c.in_order {
            c.buf
        } else {
            let mut d = Vec::with_capacity(c.buf.len());
            for &(o, n) in c.at.iter().flatten() {
                d.extend_from_slice(&c.buf[o as usize..(o + n) as usize]);
            }
            d
        };
        data.truncate(c.hdr.len as usize);
        if let Some(open) = self.open.as_mut() {
            if !open(&c.hdr, &mut data) {
                self.lost += 1;
                self.wait_idr = true;
                if !self.asked {
                    self.asked = true;
                    self.asked_at = Some(Instant::now());
                    out.want_keyframe = true;
                }
                return out;
            }
        }
        let idr = c.hdr.flags & F_IDR != 0;
        if self.wait_idr && !idr {
            if !self.asked {
                self.asked = true;
                self.asked_at = Some(Instant::now());
                out.want_keyframe = true;
            }
            return out;
        }
        if idr {
            self.wait_idr = false;
            self.asked = false;
            self.asked_at = None;
        }
        out.frame = Some(Frame {
            seq: c.hdr.seq,
            pts_us: c.hdr.pts_us,
            idr,
            host: c.hdr.host,
            data,
        });
        out
    }

    /// Whether an IDR was asked for a while ago and has not come: ask again.
    pub fn retry_keyframe(&mut self, after_ms: u128) -> bool {
        if self.wait_idr
            && self.asked
            && self
                .asked_at
                .is_some_and(|t| t.elapsed().as_millis() > after_ms)
        {
            self.asked_at = Some(Instant::now());
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hdr(seq: u32, index: u16, shards: u16, len: u32, idr: bool) -> Header {
        Header {
            kind: KIND_VIDEO,
            flags: if idr { F_IDR } else { 0 },
            index,
            data_shards: shards,
            parity_shards: 0,
            seq,
            pts_us: seq.wrapping_mul(1000),
            len,
            host: 0,
            delay: 0,
        }
    }

    #[test]
    fn header_layout() {
        let h = header(KIND_VIDEO, F_IDR, 2, 5, 0x01020304, 0x0a0b0c0d, 7000, 33);
        assert_eq!(&h[..8], &[1, 1, 0, 2, 0, 5, 0, 0]);
        assert_eq!(&h[8..12], &[1, 2, 3, 4]);
        assert_eq!(&h[12..16], &[0x0a, 0x0b, 0x0c, 0x0d]);
        assert_eq!(u32::from_be_bytes(h[16..20].try_into().unwrap()), 7000);
        assert_eq!(u16::from_be_bytes(h[20..22].try_into().unwrap()), 33);
        assert_eq!(&h[22..], &[0, 0], "D = 0: as soon as possible");
    }

    #[test]
    fn header_round_trips() {
        let h = Header {
            kind: KIND_AUDIO,
            flags: F_CONFIG | F_PARITY,
            index: 9,
            data_shards: 10,
            parity_shards: 2,
            seq: u32::MAX,
            pts_us: 123_456,
            len: 13_000,
            host: 57,
            delay: 1500,
        };
        let mut b = h.to_bytes().to_vec();
        b.extend_from_slice(&[7, 8]);
        let (back, rest) = Header::parse(&b).unwrap();
        assert_eq!(back, h);
        assert_eq!(rest, &[7, 8]);
        assert!(Header::parse(&b[..HEADER - 1]).is_none());
    }

    #[test]
    fn opus_head_is_rfc7845() {
        let h = opus_head();
        assert_eq!(&h[..8], b"OpusHead");
        assert_eq!((h[8], h[9]), (1, 2));
        assert_eq!(u32::from_le_bytes(h[12..16].try_into().unwrap()), 48_000);
    }

    #[test]
    fn shards_cut_a_frame_and_the_assembler_joins_it() {
        let frame: Vec<u8> = (0..SHARD * 2 + 100).map(|i| i as u8).collect();
        let parts: Vec<_> = shards(KIND_VIDEO, F_IDR, 7, 1234, 5, &frame).collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[2].1.len(), 100, "the last shard is not padded");
        let mut a = Assembler::new();
        // Out of order, the way Wi-Fi sometimes delivers them.
        let mut out = None;
        for i in [2, 0, 1] {
            let mut datagram = parts[i].0.to_vec();
            datagram.extend_from_slice(parts[i].1);
            let (h, rest) = Header::parse(&datagram).unwrap();
            assert_eq!((h.index, h.data_shards, h.seq), (i as u16, 3, 7));
            out = a.push(&h, rest).frame.or(out);
        }
        let f = out.unwrap();
        assert_eq!((f.seq, f.pts_us, f.idr, f.host), (7, 1234, true, 5));
        assert_eq!(f.data, frame);
    }

    /// Every single loss and every run as long as the parity is put back, at every size of the last shard.
    #[test]
    fn parity_puts_losses_back() {
        for bytes in [1, SHARD, SHARD + 1, 10 * SHARD, 40_000, 200_000] {
            let frame: Vec<u8> = (0..bytes).map(|i| (i * 31 + i / 251) as u8).collect();
            let n = bytes.div_ceil(SHARD);
            let p = parity_count(n);
            let mut parts: Vec<(Header, Vec<u8>)> = shards(KIND_VIDEO, F_IDR, 1, 0, 0, &frame)
                .map(|(h, d)| (Header::parse(&h).unwrap().0, d.to_vec()))
                .collect();
            for (j, d) in parity(&frame, p).into_iter().enumerate() {
                let mut h = parts[0].0;
                h.flags |= F_PARITY;
                h.index = j as u16;
                parts.push((h, d));
            }
            for (h, _) in parts.iter_mut() {
                h.parity_shards = p as u16;
            }
            for from in 0..n {
                let mut a = Assembler::new();
                let mut got = None;
                for (i, (h, d)) in parts.iter().enumerate() {
                    if !(from..(from + p).min(n)).contains(&i) {
                        got = a.push(h, d).frame.or(got);
                    }
                }
                assert!(
                    got.is_some_and(|f| f.data == frame),
                    "{bytes} bytes, lost from {from}"
                );
                assert_eq!(a.repaired as usize, p.min(n - from));
            }
            if n >= 10 {
                let mut a = Assembler::new();
                let lost = [0, p];
                assert!(parts
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !lost.contains(i))
                    .all(|(_, (h, d))| a.push(h, d).frame.is_none()));
            }
        }
    }

    #[test]
    fn an_empty_frame_is_one_empty_shard() {
        let parts: Vec<_> = shards(KIND_AUDIO, 0, 1, 0, 0, &[]).collect();
        assert_eq!(parts.len(), 1);
        assert!(parts[0].1.is_empty());
        assert_eq!(u16::from_be_bytes([parts[0].0[4], parts[0].0[5]]), 1);
    }

    #[test]
    fn joins_shards_in_any_order_and_cuts_to_length() {
        let mut a = Assembler::new();
        let r = a.push(&hdr(1, 1, 2, 5, true), &[4, 5, 0, 0]);
        assert!(r.frame.is_none());
        let r = a.push(&hdr(1, 0, 2, 5, true), &[1, 2, 3]);
        assert_eq!(r.frame.unwrap().data, vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn a_loss_drops_everything_until_an_idr_asked_once() {
        let mut a = Assembler::new();
        assert!(a.push(&hdr(1, 0, 1, 1, true), &[1]).frame.is_some());
        // frame 2 loses its second shard, then a packet of frame 3 arrives
        assert!(a.push(&hdr(2, 0, 2, 2, false), &[2]).frame.is_none());
        assert!(a.push(&hdr(3, 0, 1, 1, false), &[3]).want_keyframe);
        assert_eq!(a.lost, 1);
        let r = a.push(&hdr(4, 0, 1, 1, false), &[4]);
        assert!(r.frame.is_none() && !r.want_keyframe, "asked once");
        assert!(
            a.push(&hdr(5, 0, 1, 1, true), &[5]).frame.is_some(),
            "an IDR resumes"
        );
        assert!(a.push(&hdr(6, 0, 1, 1, false), &[6]).frame.is_some());
    }

    #[test]
    fn a_whole_frame_lost_between_two_is_a_loss_too() {
        let mut a = Assembler::new();
        assert!(a.push(&hdr(1, 0, 1, 1, true), &[1]).frame.is_some());
        assert!(a.push(&hdr(2, 0, 1, 1, false), &[2]).frame.is_some());
        // frame 3 (one datagram) never comes: 4 is complete but its reference is gone
        let r = a.push(&hdr(4, 0, 1, 1, false), &[4]);
        assert!(r.frame.is_none() && r.want_keyframe);
        assert_eq!(a.lost, 1);
        assert!(a.push(&hdr(5, 0, 1, 1, false), &[5]).frame.is_none());
        assert!(
            a.push(&hdr(6, 0, 1, 1, true), &[6]).frame.is_some(),
            "an IDR resumes"
        );
        // across the counter's wrap as well
        let mut a = Assembler::new();
        assert!(a
            .push(&hdr(u32::MAX - 1, 0, 1, 1, true), &[1])
            .frame
            .is_some());
        assert!(a.push(&hdr(0, 0, 1, 1, false), &[2]).want_keyframe);
        assert_eq!(a.lost, 1);
    }

    #[test]
    fn old_frames_and_wrapping_counters() {
        let mut a = Assembler::new();
        assert!(a.push(&hdr(u32::MAX, 0, 1, 1, true), &[1]).frame.is_some());
        assert!(
            a.push(&hdr(0, 0, 1, 1, false), &[2]).frame.is_some(),
            "0 follows u32::MAX"
        );
        assert!(
            a.push(&hdr(u32::MAX, 0, 1, 1, true), &[1]).frame.is_none(),
            "repeat"
        );
    }

    /// A newer sender (PROTOCOL.md 4k) sets the playout delay in the last field and a timeline flag on its first
    /// frame. This receiver predates both: it must read and assemble those packets exactly as before.
    #[test]
    fn a_newer_senders_packets_read_as_before() {
        let mut b = vec![0u8; 24];
        b[0] = 1;
        b[1] = 1 | 8; // IDR, and the new timeline flag
        b[4..6].copy_from_slice(&1u16.to_be_bytes());
        b[16..20].copy_from_slice(&3u32.to_be_bytes());
        b[22..24].copy_from_slice(&1500u16.to_be_bytes()); // D = 150 ms
        b.extend_from_slice(&[7, 8, 9]);
        let (h, rest) = Header::parse(&b).unwrap();
        assert_eq!((h.kind, h.index, h.data_shards, h.len), (1, 0, 1, 3));
        assert_eq!(h.delay, 1500);
        let mut a = Assembler::new();
        let f = a.push(&h, rest).frame.expect("the frame is shown at once");
        assert!(f.idr);
        assert_eq!(f.data, vec![7, 8, 9]);
    }
}

#[cfg(all(test, feature = "crypt"))]
mod camera_media_tests {
    use super::*;
    use crate::crypt::Seal;
    use serde_json::Value;

    fn unhex(v: &Value) -> Vec<u8> {
        crate::crypt::unhex(v.as_str().unwrap()).unwrap()
    }

    fn key(b64: &str) -> Vec<u8> {
        const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let (mut bits, mut n, mut out) = (0u32, 0, Vec::new());
        for c in b64.bytes().take_while(|c| *c != b'=') {
            bits = bits << 6 | ABC.iter().position(|a| *a == c).unwrap() as u32;
            n += 6;
            if n >= 8 {
                n -= 8;
                out.push((bits >> n) as u8);
            }
        }
        out
    }

    /// protocol/examples/camera_media.json (PROTOCOL.md 4q): a camera's frames as luch-android's phone puts them on
    /// the wire (its CameraSessionTest makes these very datagrams), read back here as luchd reads them; and made here
    /// from the frames, the same bytes.
    #[test]
    fn a_cameras_media_reads_as_the_phone_sends_it() {
        let v: Value =
            serde_json::from_str(include_str!("../protocol/examples/camera_media.json")).unwrap();
        let key = key(v["key"].as_str().unwrap());
        let seal = Seal::new(&key).unwrap();

        let video = &v["video"];
        let frame = unhex(&video["frame"]);
        let (seq, pts) = (
            video["seq"].as_u64().unwrap() as u32,
            video["pts_us"].as_u64().unwrap() as u32,
        );
        let host = video["host"].as_u64().unwrap() as u16;
        let open = Seal::new(&key).unwrap();
        let mut asm = Assembler::sealed(Box::new(move |h: &Header, f: &mut Vec<u8>| {
            open.open(&h.to_bytes(), f)
        }));
        let mut got = None;
        let datagrams: Vec<Vec<u8>> = video["datagrams"]
            .as_array()
            .unwrap()
            .iter()
            .map(unhex)
            .collect();
        for d in &datagrams {
            let (h, data) = Header::parse(d).unwrap();
            got = asm.push(&h, data).frame.or(got);
        }
        let got = got.expect("the frame came out");
        assert_eq!(got.data, frame);
        assert!(got.idr);
        assert_eq!((got.seq, got.pts_us, got.host), (seq, pts, host));

        // And the other way: sealed and cut here, the phone's bytes.
        let n = (frame.len() + crate::crypt::TAG).div_ceil(SHARD) as u16;
        let aad = header(
            KIND_VIDEO,
            F_IDR,
            0,
            n,
            seq,
            pts,
            (frame.len() + crate::crypt::TAG) as u32,
            host,
        );
        let sealed = seal.seal(&aad, &frame);
        let made: Vec<Vec<u8>> = shards(KIND_VIDEO, F_IDR, seq, pts, host, &sealed)
            .map(|(h, d)| [&h[..], d].concat())
            .collect();
        assert_eq!(made, datagrams);

        for (name, flags) in [("audio", 0), ("opus_head", F_CONFIG)] {
            let a = &v[name];
            let d = unhex(&a["datagram"]);
            let (h, data) = Header::parse(&d).unwrap();
            assert_eq!(
                (h.kind, h.flags, h.data_shards),
                (KIND_AUDIO, flags, 1),
                "{name}"
            );
            assert_eq!(h.seq as u64, a["seq"].as_u64().unwrap(), "{name}");
            let mut f = data[..h.len as usize].to_vec();
            assert!(seal.open(&h.to_bytes(), &mut f), "{name} opens");
            assert_eq!(f, unhex(&a["frame"]), "{name}");
        }
    }
}
