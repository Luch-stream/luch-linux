//! Redundant sound (PROTOCOL.md 4, audio): each sound packet also carries earlier frames again, exactly as they went
//! out (their own header, their sealed payload), so a frame lost on the way is still played from a later packet. With
//! flags bit5 set, after the frame's `frame length` bytes come a u8 count, then per copy its 24-byte header and its
//! payload (that header's frame length). Copies are of frames n−2 and n−4 with 5 ms frames, so that two lost in a row
//! are repaired too, n−1 and n−2 with 10 ms ones, n−1 with longer ones: each repair comes 10 to 20 ms after the frame.
//! A copy that does not fit the datagram (raw PCM never does) is left out. Only to receivers whose welcome has
//! `hw.audio_red`; older ones read the frame and never look past it. The same as luch-android's `AudioRed`.
//!
//! Sealed copies are the bytes that went the first time: the same nonce over the same plaintext, nothing new for
//! anyone to learn.

use crate::wire::{Header, HEADER, KIND_AUDIO, SHARD};

/// Flags bit5: copies follow the frame.
pub const FLAG: u8 = 0x20;
/// The most of a datagram a packet with copies may take: the header and one shard.
pub const MAX_DATAGRAM: usize = HEADER + SHARD;
/// Frames further back than this are never copies.
pub const MAX_BACK: u32 = 8;

/// Which frames back are copied for frames of `frame_ms`.
pub fn distances(frame_ms: u32) -> &'static [u32] {
    match frame_ms {
        0..=5 => &[2, 4],
        6..=10 => &[1, 2],
        _ => &[1],
    }
}

/// The sender's side: the packets sent last, to copy into the next ones.
pub struct Sent {
    back: &'static [u32],
    ring: [Option<(u32, Vec<u8>)>; MAX_BACK as usize + 1],
}

impl Sent {
    pub fn new(frame_ms: u32) -> Sent {
        Sent {
            back: distances(frame_ms),
            ring: Default::default(),
        }
    }

    /// Appends the copies to `packet`, frame `seq` as it goes out (its header already has `FLAG`), and keeps the
    /// frame for later packets.
    pub fn append(&mut self, packet: &mut Vec<u8>, seq: u32) {
        let own = packet.len();
        packet.push(0);
        let mut count = 0u8;
        for &d in self.back {
            let want = seq.wrapping_sub(d);
            let slot = &self.ring[want as usize % self.ring.len()];
            let Some((_, c)) = slot.as_ref().filter(|(s, _)| *s == want) else {
                continue;
            };
            if packet.len() + c.len() > MAX_DATAGRAM {
                continue;
            }
            packet.extend_from_slice(c);
            count += 1;
        }
        packet[own] = count;
        let slot = &mut self.ring[seq as usize % (MAX_BACK as usize + 1)];
        match slot {
            Some((s, keep)) => {
                *s = seq;
                keep.clear();
                keep.extend_from_slice(&packet[..own]);
            }
            None => *slot = Some((seq, packet[..own].to_vec())),
        }
    }
}

/// The receiver's side: the copies in a datagram whose own frame ends at `frame_end`, each its header and its payload
/// (still sealed, if the stream is). A trailer that does not add up is read up to where it stops making sense.
pub fn copies(datagram: &[u8], frame_end: usize) -> impl Iterator<Item = (Header, &[u8])> {
    let count = datagram.get(frame_end).copied().unwrap_or(0);
    let mut at = frame_end + 1;
    (0..count).map_while(move |_| {
        let (h, rest) = Header::parse(datagram.get(at..)?)?;
        let len = h.len as usize;
        if h.kind != KIND_AUDIO || len == 0 || len > rest.len() {
            return None;
        }
        at += HEADER + len;
        Some((h, &rest[..len]))
    })
}

#[cfg(test)]
mod tests {
    //! The vectors of luch-android's AudioRedTest, byte for byte.
    use super::*;

    /// Frame `seq` as the Android test builds it: flags bit5, pts seq·5 ms, payload bytes seq + i.
    fn frame(seq: u32, len: usize) -> Vec<u8> {
        let mut b = Header {
            kind: KIND_AUDIO,
            flags: FLAG,
            index: 0,
            data_shards: 1,
            parity_shards: 0,
            seq,
            pts_us: seq.wrapping_mul(5000),
            len: len as u32,
            host: 0,
            delay: 0,
        }
        .to_bytes()
        .to_vec();
        b.extend((0..len).map(|i| (seq as usize + i) as u8));
        b
    }

    #[test]
    fn five_millisecond_frames_carry_the_two_and_four_before() {
        let mut red = Sent::new(5);
        let mut last = Vec::new();
        for seq in 0..=10 {
            last = frame(seq, 96);
            red.append(&mut last, seq);
        }
        let got: Vec<_> = copies(&last, HEADER + 96).collect();
        assert_eq!(
            got.iter().map(|(h, _)| h.seq).collect::<Vec<_>>(),
            [8, 6],
            "n−2, then n−4"
        );
        for (h, payload) in &got {
            assert_eq!(h.len, 96);
            assert_eq!(*payload, &frame(h.seq, 96)[HEADER..]);
        }
        assert_eq!(last.len(), HEADER + 96 + 1 + 2 * (HEADER + 96));
        // The copies are the earlier packets as they went: their headers too.
        assert_eq!(&last[HEADER + 97..2 * HEADER + 97], &frame(8, 96)[..HEADER]);
    }

    #[test]
    fn copies_that_do_not_fit_are_left_out_and_long_frames_carry_the_one_before() {
        assert_eq!(distances(20), [1]);
        assert_eq!(distances(10), [1, 2]);
        let mut red = Sent::new(5);
        let mut last = Vec::new();
        for seq in 0..=4 {
            last = frame(seq, 960); // raw PCM: no room for a copy
            red.append(&mut last, seq);
        }
        assert_eq!(last.len(), HEADER + 960 + 1);
        assert_eq!(last[HEADER + 960], 0);
    }

    #[test]
    fn a_trailer_that_does_not_add_up_is_ignored() {
        let mut p = frame(9, 10);
        p.push(3); // three copies said, none there
        p.extend_from_slice(&[0; 5]);
        assert_eq!(copies(&p, HEADER + 10).count(), 0);
        // A frame with no trailer at all (an older sender's) has none.
        assert_eq!(copies(&frame(9, 10), HEADER + 10).count(), 0);
    }

    #[test]
    fn the_sequence_wraps_around() {
        let mut red = Sent::new(20);
        let (a, b) = (u32::MAX, 0);
        let mut p = frame(a, 50);
        red.append(&mut p, a);
        let mut q = frame(b, 50);
        red.append(&mut q, b);
        let got: Vec<_> = copies(&q, HEADER + 50).map(|(h, _)| h.seq).collect();
        assert_eq!(got, [u32::MAX]);
    }
}
