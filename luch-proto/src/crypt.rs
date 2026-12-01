//! What both ends of a paired connection compute alike (PROTOCOL.md 3a and 4): the certificate fingerprints, the code
//! check's commitments and the sealed media (AES-128-GCM over each whole frame). Behind the `crypt` feature, so a
//! sender that never pairs builds without ring.

use ring::{aead, digest, rand::SecureRandom};

use crate::wire::{F_PARITY, HEADER};

/// Digits of the pairing code the receiver shows.
pub const DIGITS: usize = 6;
/// Bytes of each round's nonce.
pub const NONCE: usize = 16;
const LABEL: &[u8] = b"luch-pair-1";
/// Who commits, as the byte that goes into the commitment: one side's is never valid as the other's.
pub const SENDER: u8 = b'S';
pub const RECEIVER: u8 = b'R';

pub type Fingerprint = [u8; 32];

/// SHA-256 of a certificate's DER: what each side pins.
pub fn fingerprint(der: &[u8]) -> Fingerprint {
    let mut fp = [0u8; 32];
    fp.copy_from_slice(digest::digest(&digest::SHA256, der).as_ref());
    fp
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Even-length hex, either case; None for anything else.
pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// SHA-256 of "luch-pair-1" | role | round | digit (ASCII) | nonce (16) | sender fp (32) | receiver fp (32): the same
/// bytes on every implementation (the Android receiver's Pairing.hash).
pub fn commitment(
    role: u8,
    round: usize,
    digit: u8,
    nonce: &[u8],
    sender: &Fingerprint,
    receiver: &Fingerprint,
) -> [u8; 32] {
    let mut d = digest::Context::new(&digest::SHA256);
    d.update(LABEL);
    d.update(&[role, round as u8, digit]);
    d.update(nonce);
    d.update(sender);
    d.update(receiver);
    let mut out = [0u8; 32];
    out.copy_from_slice(d.finish().as_ref());
    out
}

/// Random bytes from the system; None only where the system has none.
pub fn random<const N: usize>() -> Option<[u8; N]> {
    let mut b = [0u8; N];
    ring::rand::SystemRandom::new().fill(&mut b).ok()?;
    Some(b)
}

/// A fresh code for a receiver to show: six decimal digits, ASCII.
pub fn new_code() -> Option<[u8; DIGITS]> {
    let mut code = [0u8; DIGITS];
    let mut i = 0;
    while i < DIGITS {
        // Bytes below 250 only, so every digit is equally likely.
        for b in random::<16>()? {
            if b < 250 && i < DIGITS {
                code[i] = b'0' + b % 10;
                i += 1;
            }
        }
    }
    Some(code)
}

/// The GCM tag after each sealed frame.
pub const TAG: usize = 16;

/// Bytes of a session's media key.
pub const KEY: usize = 16;

/// The media of a paired session (PROTOCOL.md 4): AES-128-GCM over each whole frame, the key from `ready` over TLS.
/// One seal per frame, not per datagram: tens of microseconds for a 1080p frame, and nothing waits on it.
pub struct Seal(aead::LessSafeKey);

/// kind | 0 0 0 | seq | 0 0 0 0: never the same twice under one session's key.
fn nonce(header: &[u8; HEADER]) -> aead::Nonce {
    let mut n = [0u8; 12];
    n[0] = header[0];
    n[4..8].copy_from_slice(&header[8..12]);
    aead::Nonce::assume_unique_for_key(n)
}

/// The header as authenticated: the shard index zeroed and the parity bit cleared, the same for every shard.
fn aad(header: &[u8; HEADER]) -> aead::Aad<[u8; HEADER]> {
    let mut a = *header;
    a[1] &= !F_PARITY;
    a[2] = 0;
    a[3] = 0;
    aead::Aad::from(a)
}

impl Seal {
    pub fn new(key: &[u8]) -> Option<Self> {
        aead::UnboundKey::new(&aead::AES_128_GCM, key)
            .ok()
            .map(|k| Seal(aead::LessSafeKey::new(k)))
    }

    /// The frame as it goes on the wire, ciphertext and tag; `header` is the frame's header (any shard index), whose
    /// fields but the index and the parity bit are authenticated, with `len` already counting the tag.
    pub fn seal(&self, header: &[u8; HEADER], data: &[u8]) -> Vec<u8> {
        let mut buf = Vec::with_capacity(data.len() + TAG);
        buf.extend_from_slice(data);
        self.0
            .seal_in_place_append_tag(nonce(header), aad(header), &mut buf)
            .expect("a frame is far below GCM's limit");
        buf
    }

    /// The receiver's side: opens a whole frame (ciphertext and tag, cut to `len`) in place, leaving the plain bytes.
    /// False when it does not authenticate: a forged or damaged frame, to be counted as lost.
    pub fn open(&self, header: &[u8; HEADER], frame: &mut Vec<u8>) -> bool {
        match self.0.open_in_place(nonce(header), aad(header), frame) {
            Ok(plain) => {
                let n = plain.len();
                frame.truncate(n);
                true
            }
            Err(_) => false,
        }
    }
}

/// Bytes of an input datagram's header (PROTOCOL.md 4i), the AAD of a sealed one.
pub const INPUT_HEADER: usize = 20;

/// 0x83 | 0 0 0 | input sequence | 0 0 0 0: receiver to sender, input; never a media nonce (those start 1..3).
fn input_nonce(header: &[u8; INPUT_HEADER]) -> aead::Nonce {
    let mut n = [0u8; 12];
    n[0] = 0x83;
    n[4..8].copy_from_slice(&header[4..8]);
    aead::Nonce::assume_unique_for_key(n)
}

impl Seal {
    /// Input version 1 (PROTOCOL.md 4i): the records sealed under the session's media key, with the header (version
    /// byte 1) as AAD; ciphertext then tag.
    pub fn seal_input(&self, header: &[u8; INPUT_HEADER], records: &[u8]) -> Vec<u8> {
        let mut buf = records.to_vec();
        self.0
            .seal_in_place_append_tag(input_nonce(header), aead::Aad::from(*header), &mut buf)
            .expect("a datagram is far below GCM's limit");
        buf
    }

    /// The records of a version-1 input datagram; None when it does not authenticate.
    pub fn open_input(&self, header: &[u8; INPUT_HEADER], sealed: &[u8]) -> Option<Vec<u8>> {
        let mut buf = sealed.to_vec();
        let n = self
            .0
            .open_in_place(input_nonce(header), aead::Aad::from(*header), &mut buf)
            .ok()?
            .len();
        buf.truncate(n);
        Some(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{header, KIND_AUDIO, KIND_VIDEO};

    /// The same bytes as the receiver's PairingTest.commitmentIsTheSameOnEveryImplementation (luch-android).
    #[test]
    fn commitment_matches_the_android_receiver() {
        let nonce: Vec<u8> = (0..16).collect();
        let c = commitment(SENDER, 0, b'4', &nonce, &[0x11; 32], &[0x22; 32]);
        assert_eq!(
            hex(&c),
            "48826a53f4d157eb5596913e25946f39730c10aeafabc935e98c7ac732544373"
        );
    }

    #[test]
    fn hex_round_trips_and_refuses_junk() {
        assert_eq!(unhex(&hex(&[0, 0xab, 0xff])).unwrap(), vec![0, 0xab, 0xff]);
        assert_eq!(unhex("ABcd").unwrap(), vec![0xab, 0xcd]);
        assert!(unhex("abc").is_none());
        assert!(unhex("zz").is_none());
    }

    #[test]
    fn codes_are_six_digits() {
        for _ in 0..50 {
            let c = new_code().unwrap();
            assert!(c.iter().all(u8::is_ascii_digit));
        }
    }

    #[test]
    fn a_sealed_frame_opens_under_any_shard_index_and_nothing_else() {
        let key = random::<KEY>().unwrap();
        let seal = Seal::new(&key).unwrap();
        let data = b"an access unit".to_vec();
        let h = header(KIND_VIDEO, 1, 0, 1, 42, 1000, (data.len() + TAG) as u32, 5);
        let sealed = seal.seal(&h, &data);
        assert_eq!(sealed.len(), data.len() + TAG);
        // The last shard's header: another index, the parity bit set; both left out of what is authenticated.
        let mut last = h;
        last[3] = 7;
        last[1] |= F_PARITY;
        let mut f = sealed.clone();
        assert!(Seal::new(&key).unwrap().open(&last, &mut f));
        assert_eq!(f, data);
        // Another sequence number, another kind, a changed byte, another key: none opens.
        let mut other = h;
        other[11] = 43;
        assert!(!seal.open(&other, &mut sealed.clone()));
        let mut audio = h;
        audio[0] = KIND_AUDIO;
        assert!(!seal.open(&audio, &mut sealed.clone()));
        let mut bad = sealed.clone();
        bad[0] ^= 1;
        assert!(!seal.open(&h, &mut bad));
        assert!(!Seal::new(&[9; KEY]).unwrap().open(&h, &mut sealed.clone()));
        assert!(!seal.open(&h, &mut vec![1, 2, 3]), "shorter than a tag");
    }

    /// A sealed session's frames as a sender cuts them (crate::wire::shards over the sealed bytes) come out of the
    /// assembler opened; a forged one is a lost frame and asks for an IDR.
    #[test]
    fn the_assembler_opens_sealed_frames_and_drops_forged_ones() {
        use crate::wire::{shards, Assembler, Header, F_IDR, SHARD};
        let key = [3u8; KEY];
        let seal = Seal::new(&key).unwrap();
        let frame = |seq: u32, idr: bool, body: &[u8], forge: bool| -> Vec<Vec<u8>> {
            let flags = if idr { F_IDR } else { 0 };
            let len = body.len() + TAG;
            let mut h = header(
                KIND_VIDEO,
                flags,
                0,
                len.div_ceil(SHARD) as u16,
                seq,
                0,
                len as u32,
                0,
            );
            h[22..24].copy_from_slice(&1500u16.to_be_bytes()); // a playout delay, authenticated too
            let mut sealed = seal.seal(&h, body);
            if forge {
                sealed[5] ^= 0x40;
            }
            shards(KIND_VIDEO, flags, seq, 0, 0, &sealed)
                .map(|(mut hh, d)| {
                    hh[22..24].copy_from_slice(&1500u16.to_be_bytes());
                    let mut p = hh.to_vec();
                    p.extend_from_slice(d);
                    p
                })
                .collect()
        };
        let open = Seal::new(&key).unwrap();
        let mut a = Assembler::sealed(Box::new(move |h: &Header, f: &mut Vec<u8>| {
            open.open(&h.to_bytes(), f)
        }));
        let big: Vec<u8> = (0..SHARD * 3).map(|i| i as u8).collect();
        let mut got = Vec::new();
        for p in frame(1, true, &big, false) {
            let (h, d) = Header::parse(&p).unwrap();
            if let Some(f) = a.push(&h, d).frame {
                got.push(f.data);
            }
        }
        assert_eq!(got, vec![big.clone()]);
        let mut asked = false;
        for p in frame(2, false, b"forged", true) {
            let (h, d) = Header::parse(&p).unwrap();
            let r = a.push(&h, d);
            assert!(r.frame.is_none());
            asked |= r.want_keyframe;
        }
        assert!(
            asked,
            "a frame that does not open is lost: an IDR is asked for"
        );
        assert_eq!(a.lost, 1);
        for p in frame(3, false, b"plain p-frame", false) {
            let (h, d) = Header::parse(&p).unwrap();
            assert!(a.push(&h, d).frame.is_none(), "dropped until the IDR");
        }
        for p in frame(4, true, b"idr", false) {
            let (h, d) = Header::parse(&p).unwrap();
            assert_eq!(a.push(&h, d).frame.unwrap().data, b"idr");
        }
    }
}
