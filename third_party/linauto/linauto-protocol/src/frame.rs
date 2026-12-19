//! Transport framing.
//!
//! Every frame starts with a 4 byte header: channel (u8), flags (u8) and the
//! length of the frame body (u16, big endian). The first frame of a message
//! that is split over several frames carries an additional u32 (big endian)
//! with the total length of the message. Bits 0-1 of the flags give the
//! position of the frame inside its message, bit 2 marks a channel control
//! message (channel open/close on a service channel) and bit 3 marks a body
//! that is one TLS record.

use crate::Error;

pub const FLAG_FIRST: u8 = 0x01;
pub const FLAG_LAST: u8 = 0x02;
pub const FLAG_CONTROL: u8 = 0x04;
pub const FLAG_ENCRYPTED: u8 = 0x08;
const POSITION_MASK: u8 = 0x03;

/// Largest plaintext carried by one frame. The peer decrypts exactly one
/// TLS record per frame, so a frame body never exceeds one record.
pub const MAX_FRAME_PLAINTEXT: usize = 0x4000;

/// Default upper bound for a reassembled message.
pub const DEFAULT_MAX_MESSAGE: usize = 4 << 20;

/// Position of a frame inside its message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Position {
    Middle,
    First,
    Last,
    Whole,
}

impl Position {
    fn from_flags(flags: u8) -> Self {
        match flags & POSITION_MASK {
            0 => Position::Middle,
            FLAG_FIRST => Position::First,
            FLAG_LAST => Position::Last,
            _ => Position::Whole,
        }
    }

    fn bits(self) -> u8 {
        match self {
            Position::Middle => 0,
            Position::First => FLAG_FIRST,
            Position::Last => FLAG_LAST,
            Position::Whole => FLAG_FIRST | FLAG_LAST,
        }
    }
}

/// One frame as read from the transport (body still encrypted if flagged).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawFrame {
    pub channel: u8,
    pub flags: u8,
    pub total_len: Option<u32>,
    pub body: Vec<u8>,
}

impl RawFrame {
    pub fn position(&self) -> Position {
        Position::from_flags(self.flags)
    }

    pub fn encrypted(&self) -> bool {
        self.flags & FLAG_ENCRYPTED != 0
    }

    pub fn control(&self) -> bool {
        self.flags & FLAG_CONTROL != 0
    }
}

/// Incremental frame parser over a byte stream.
#[derive(Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
    pos: usize,
}

impl FrameDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, data: &[u8]) {
        if self.pos > 0 && self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
        self.buf.extend_from_slice(data);
    }

    /// Returns the next complete frame, if the buffer holds one.
    pub fn next_frame(&mut self) -> Option<RawFrame> {
        let avail = &self.buf[self.pos..];
        if avail.len() < 4 {
            self.compact();
            return None;
        }
        let channel = avail[0];
        let flags = avail[1];
        let len = u16::from_be_bytes([avail[2], avail[3]]) as usize;
        let (hdr, total_len) = if Position::from_flags(flags) == Position::First {
            if avail.len() < 8 {
                self.compact();
                return None;
            }
            (
                8,
                Some(u32::from_be_bytes([avail[4], avail[5], avail[6], avail[7]])),
            )
        } else {
            (4, None)
        };
        if avail.len() < hdr + len {
            self.compact();
            return None;
        }
        let body = avail[hdr..hdr + len].to_vec();
        self.pos += hdr + len;
        Some(RawFrame {
            channel,
            flags,
            total_len,
            body,
        })
    }

    fn compact(&mut self) {
        if self.pos > 0 {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
    }

    pub fn buffered(&self) -> usize {
        self.buf.len() - self.pos
    }
}

/// Appends one frame to `out`.
/// Size of the frame at the start of `data` (header and body), if the
/// header is complete.
pub fn frame_size(data: &[u8]) -> Option<usize> {
    let h = data.get(..4)?;
    let len = u16::from_be_bytes([h[2], h[3]]) as usize;
    let hdr = if Position::from_flags(h[1]) == Position::First {
        8
    } else {
        4
    };
    Some(hdr + len)
}

pub fn write_frame(
    out: &mut Vec<u8>,
    channel: u8,
    flags: u8,
    position: Position,
    total_len: Option<u32>,
    body: &[u8],
) {
    debug_assert!(body.len() <= u16::MAX as usize);
    out.push(channel);
    out.push((flags & !POSITION_MASK) | position.bits());
    out.extend_from_slice(&(body.len() as u16).to_be_bytes());
    if position == Position::First {
        out.extend_from_slice(&total_len.unwrap_or(0).to_be_bytes());
    }
    out.extend_from_slice(body);
}

/// Splits `payload` into frames of at most [`MAX_FRAME_PLAINTEXT`] bytes and
/// appends them to `out`. `seal` turns a plaintext chunk into the frame body
/// (identity for clear frames, one TLS record for encrypted frames).
pub fn write_message<F>(
    out: &mut Vec<u8>,
    channel: u8,
    flags: u8,
    payload: &[u8],
    mut seal: F,
) -> Result<(), Error>
where
    F: FnMut(&[u8]) -> Result<Vec<u8>, Error>,
{
    let total = payload.len();
    if total <= MAX_FRAME_PLAINTEXT {
        let body = seal(payload)?;
        write_frame(out, channel, flags, Position::Whole, None, &body);
        return Ok(());
    }
    let mut chunks = payload.chunks(MAX_FRAME_PLAINTEXT).peekable();
    let mut first = true;
    while let Some(chunk) = chunks.next() {
        let position = if first {
            Position::First
        } else if chunks.peek().is_none() {
            Position::Last
        } else {
            Position::Middle
        };
        first = false;
        let body = seal(chunk)?;
        write_frame(out, channel, flags, position, Some(total as u32), &body);
    }
    Ok(())
}

/// Reassembles messages from decrypted frame bodies, per channel.
pub struct Assembler {
    partial: Vec<Option<Vec<u8>>>,
    max_message: usize,
}

impl Default for Assembler {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_MESSAGE)
    }
}

impl Assembler {
    pub fn new(max_message: usize) -> Self {
        Self {
            partial: vec![None; 256],
            max_message,
        }
    }

    /// Feeds one decrypted frame body; returns the message once complete.
    pub fn push(
        &mut self,
        channel: u8,
        position: Position,
        body: Vec<u8>,
    ) -> Result<Option<Vec<u8>>, Error> {
        let slot = &mut self.partial[channel as usize];
        match position {
            Position::Whole => {
                if slot.take().is_some() {
                    log::warn!("channel {channel}: incomplete message dropped");
                }
                Ok(Some(body))
            }
            Position::First => {
                if slot.is_some() {
                    log::warn!("channel {channel}: incomplete message dropped");
                }
                if body.len() > self.max_message {
                    return Err(Error::MessageTooLarge(body.len()));
                }
                *slot = Some(body);
                Ok(None)
            }
            Position::Middle | Position::Last => {
                let Some(buf) = slot.as_mut() else {
                    return Err(Error::Framing("continuation frame without first frame"));
                };
                if buf.len() + body.len() > self.max_message {
                    *slot = None;
                    return Err(Error::MessageTooLarge(self.max_message));
                }
                buf.extend_from_slice(&body);
                if position == Position::Last {
                    Ok(slot.take())
                } else {
                    Ok(None)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_all(bytes: &[u8]) -> Vec<RawFrame> {
        let mut d = FrameDecoder::new();
        let mut frames = Vec::new();
        // feed byte by byte to exercise partial headers
        for b in bytes {
            d.push(std::slice::from_ref(b));
            while let Some(f) = d.next_frame() {
                frames.push(f);
            }
        }
        assert_eq!(d.buffered(), 0);
        frames
    }

    #[test]
    fn single_frame_roundtrip() {
        let mut out = Vec::new();
        write_message(&mut out, 3, FLAG_ENCRYPTED, b"hello", |c| Ok(c.to_vec())).unwrap();
        assert_eq!(&out[..4], &[3, FLAG_ENCRYPTED | 3, 0, 5]);
        let frames = decode_all(&out);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].position(), Position::Whole);
        assert_eq!(frames[0].body, b"hello");
    }

    #[test]
    fn split_and_reassemble() {
        let payload: Vec<u8> = (0..(MAX_FRAME_PLAINTEXT * 2 + 100))
            .map(|i| i as u8)
            .collect();
        let mut out = Vec::new();
        write_message(&mut out, 7, 0, &payload, |c| Ok(c.to_vec())).unwrap();
        let frames = decode_all(&out);
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].position(), Position::First);
        assert_eq!(frames[0].total_len, Some(payload.len() as u32));
        assert_eq!(frames[1].position(), Position::Middle);
        assert_eq!(frames[2].position(), Position::Last);
        let s0 = frame_size(&out).unwrap();
        assert_eq!(s0, 8 + MAX_FRAME_PLAINTEXT);
        let s1 = frame_size(&out[s0..]).unwrap();
        assert_eq!(s0 + s1 + frame_size(&out[s0 + s1..]).unwrap(), out.len());
        assert_eq!(frame_size(&out[..3]), None);
        let mut asm = Assembler::default();
        let mut result = None;
        for f in frames {
            let pos = f.position();
            if let Some(m) = asm.push(f.channel, pos, f.body).unwrap() {
                result = Some(m);
            }
        }
        assert_eq!(result.unwrap(), payload);
    }

    #[test]
    fn interleaved_channels() {
        let a: Vec<u8> = vec![1; MAX_FRAME_PLAINTEXT + 1];
        let mut out_a = Vec::new();
        write_message(&mut out_a, 1, 0, &a, |c| Ok(c.to_vec())).unwrap();
        let mut out_b = Vec::new();
        write_message(&mut out_b, 2, 0, b"x", |c| Ok(c.to_vec())).unwrap();
        let fa = decode_all(&out_a);
        let fb = decode_all(&out_b);
        let mut asm = Assembler::default();
        assert!(
            asm.push(1, fa[0].position(), fa[0].body.clone())
                .unwrap()
                .is_none()
        );
        assert_eq!(
            asm.push(2, fb[0].position(), fb[0].body.clone())
                .unwrap()
                .unwrap(),
            b"x"
        );
        assert_eq!(
            asm.push(1, fa[1].position(), fa[1].body.clone())
                .unwrap()
                .unwrap(),
            a
        );
    }

    #[test]
    fn limits() {
        let mut asm = Assembler::new(10);
        assert!(asm.push(0, Position::Last, vec![0]).is_err());
        assert!(asm.push(0, Position::First, vec![0; 8]).unwrap().is_none());
        assert!(asm.push(0, Position::Middle, vec![0; 8]).is_err());
        // state was reset; a new message works
        assert_eq!(
            asm.push(0, Position::Whole, vec![1]).unwrap().unwrap(),
            vec![1]
        );
    }
}
