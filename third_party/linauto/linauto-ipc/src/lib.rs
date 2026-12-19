//! Messages between the session (protocol side) and the compositor (image
//! side), exchanged over a Unix stream socket.
//!
//! Each message is `u32 length (LE) | u8 type | payload`, where length
//! counts type and payload. Integers are little endian.
#![allow(clippy::all, clippy::pedantic)] // linauto's code as it came (third_party/linauto/README.md)

pub mod usbd;

/// Environment variable naming the inherited socket file descriptor.
pub const FD_ENV: &str = "LINAUTO_IPC_FD";

/// Upper bound for one message (an encoded picture).
pub const MAX_MESSAGE: usize = 16 << 20;

#[derive(Debug, Clone, PartialEq)]
pub enum ToCompositor {
    /// Size of the encoded picture, the margins the car crops from it,
    /// frame rate, display density (dpi), encoder and colour converter
    /// selection.
    Configure {
        width: u32,
        height: u32,
        margin_w: u32,
        margin_h: u32,
        fps: u32,
        density: u32,
        encoder: String,
        converter: String,
    },
    /// The car shows the projection: produce pictures.
    Start,
    /// The car shows its own screen: stop producing pictures.
    Stop,
    /// Permission to send `n` more pictures.
    Credit(u32),
    /// Replaces the credit: the session forgot the pictures in flight
    /// (the car will not acknowledge them).
    SetCredit(u32),
    /// Next picture must be a keyframe.
    Keyframe,
    /// The car is gone: stop and release the encoder and its buffers. The
    /// compositor and its clients keep running for the next car, which
    /// starts with `Configure`.
    Release,
    /// Touch in coordinates normalised to the car touch screen (0..1).
    Touch {
        action: TouchAction,
        id: u32,
        x: f32,
        y: f32,
    },
    /// Key with Android key code.
    Key { code: u32, down: bool },
    /// Relative input (rotary controller), Android key code and steps.
    Relative { code: u32, delta: i32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchAction {
    Down,
    Up,
    Motion,
    Cancel,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ToSession {
    /// Parameter sets to send before the next picture.
    CodecConfig(Vec<u8>),
    /// One encoded picture (Annex B) with presentation time in µs.
    Picture {
        timestamp_us: u64,
        keyframe: bool,
        data: Vec<u8>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum DecodeError {
    TooLarge(usize),
    Invalid(&'static str),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::TooLarge(n) => write!(f, "message of {n} bytes too large"),
            DecodeError::Invalid(s) => write!(f, "invalid message: {s}"),
        }
    }
}

impl std::error::Error for DecodeError {}

struct W(Vec<u8>);

impl W {
    fn new(kind: u8) -> Self {
        W(vec![0, 0, 0, 0, kind])
    }
    fn u32(mut self, v: u32) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn i32(mut self, v: i32) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u64(mut self, v: u64) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn f32(mut self, v: f32) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u8(mut self, v: u8) -> Self {
        self.0.push(v);
        self
    }
    fn bytes(mut self, v: &[u8]) -> Self {
        self.0.extend_from_slice(v);
        self
    }
    /// String with a u16 length.
    fn str(mut self, v: &str) -> Self {
        let b = &v.as_bytes()[..v.len().min(u16::MAX as usize)];
        self.0.extend_from_slice(&(b.len() as u16).to_le_bytes());
        self.0.extend_from_slice(b);
        self
    }
    fn finish(mut self) -> Vec<u8> {
        let len = (self.0.len() - 4) as u32;
        self.0[..4].copy_from_slice(&len.to_le_bytes());
        self.0
    }
}

struct R<'a>(&'a [u8]);

impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        if self.0.len() < n {
            return Err(DecodeError::Invalid("truncated"));
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u32(&mut self) -> Result<u32, DecodeError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn i32(&mut self) -> Result<i32, DecodeError> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, DecodeError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn f32(&mut self) -> Result<f32, DecodeError> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn str(&mut self) -> Result<String, DecodeError> {
        let n = u16::from_le_bytes(self.take(2)?.try_into().unwrap()) as usize;
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }
    fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take(1)?[0])
    }
    fn rest(&mut self) -> &'a [u8] {
        std::mem::take(&mut self.0)
    }
}

impl ToCompositor {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            ToCompositor::Configure {
                width,
                height,
                margin_w,
                margin_h,
                fps,
                density,
                encoder,
                converter,
            } => W::new(1)
                .u32(*width)
                .u32(*height)
                .u32(*margin_w)
                .u32(*margin_h)
                .u32(*fps)
                .u32(*density)
                .str(converter)
                .bytes(encoder.as_bytes())
                .finish(),
            ToCompositor::Start => W::new(2).finish(),
            ToCompositor::Stop => W::new(3).finish(),
            ToCompositor::Credit(n) => W::new(4).u32(*n).finish(),
            ToCompositor::Keyframe => W::new(5).finish(),
            ToCompositor::Touch { action, id, x, y } => {
                let a = match action {
                    TouchAction::Down => 0,
                    TouchAction::Up => 1,
                    TouchAction::Motion => 2,
                    TouchAction::Cancel => 3,
                };
                W::new(6).u8(a).u32(*id).f32(*x).f32(*y).finish()
            }
            ToCompositor::Key { code, down } => W::new(7).u32(*code).u8(*down as u8).finish(),
            ToCompositor::Relative { code, delta } => W::new(8).u32(*code).i32(*delta).finish(),
            ToCompositor::SetCredit(n) => W::new(9).u32(*n).finish(),
            ToCompositor::Release => W::new(10).finish(),
        }
    }

    fn decode(kind: u8, mut r: R<'_>) -> Result<Self, DecodeError> {
        Ok(match kind {
            1 => ToCompositor::Configure {
                width: r.u32()?,
                height: r.u32()?,
                margin_w: r.u32()?,
                margin_h: r.u32()?,
                fps: r.u32()?,
                density: r.u32()?,
                converter: r.str()?,
                encoder: String::from_utf8_lossy(r.rest()).into_owned(),
            },
            2 => ToCompositor::Start,
            3 => ToCompositor::Stop,
            4 => ToCompositor::Credit(r.u32()?),
            5 => ToCompositor::Keyframe,
            9 => ToCompositor::SetCredit(r.u32()?),
            10 => ToCompositor::Release,
            6 => {
                let action = match r.u8()? {
                    0 => TouchAction::Down,
                    1 => TouchAction::Up,
                    2 => TouchAction::Motion,
                    3 => TouchAction::Cancel,
                    _ => return Err(DecodeError::Invalid("touch action")),
                };
                ToCompositor::Touch {
                    action,
                    id: r.u32()?,
                    x: r.f32()?,
                    y: r.f32()?,
                }
            }
            7 => ToCompositor::Key {
                code: r.u32()?,
                down: r.u8()? != 0,
            },
            8 => ToCompositor::Relative {
                code: r.u32()?,
                delta: r.i32()?,
            },
            _ => return Err(DecodeError::Invalid("unknown type")),
        })
    }
}

impl ToSession {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            ToSession::CodecConfig(d) => W::new(1).bytes(d).finish(),
            ToSession::Picture {
                timestamp_us,
                keyframe,
                data,
            } => W::new(2)
                .u64(*timestamp_us)
                .u8(*keyframe as u8)
                .bytes(data)
                .finish(),
        }
    }

    fn decode(kind: u8, mut r: R<'_>) -> Result<Self, DecodeError> {
        Ok(match kind {
            1 => ToSession::CodecConfig(r.rest().to_vec()),
            2 => ToSession::Picture {
                timestamp_us: r.u64()?,
                keyframe: r.u8()? != 0,
                data: r.rest().to_vec(),
            },
            _ => return Err(DecodeError::Invalid("unknown type")),
        })
    }
}

/// Incremental decoder for a byte stream of messages.
pub struct Decoder<T> {
    buf: Vec<u8>,
    _t: std::marker::PhantomData<T>,
}

impl<T> Default for Decoder<T> {
    fn default() -> Self {
        Self {
            buf: Vec::new(),
            _t: std::marker::PhantomData,
        }
    }
}

pub trait Decode: Sized {
    fn decode_one(kind: u8, payload: &[u8]) -> Result<Self, DecodeError>;
}

impl Decode for ToCompositor {
    fn decode_one(kind: u8, payload: &[u8]) -> Result<Self, DecodeError> {
        ToCompositor::decode(kind, R(payload))
    }
}

impl Decode for ToSession {
    fn decode_one(kind: u8, payload: &[u8]) -> Result<Self, DecodeError> {
        ToSession::decode(kind, R(payload))
    }
}

impl<T: Decode> Decoder<T> {
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    pub fn next(&mut self) -> Result<Option<T>, DecodeError> {
        if self.buf.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_le_bytes(self.buf[..4].try_into().unwrap()) as usize;
        if len == 0 {
            return Err(DecodeError::Invalid("empty message"));
        }
        if len > MAX_MESSAGE {
            return Err(DecodeError::TooLarge(len));
        }
        if self.buf.len() < 4 + len {
            return Ok(None);
        }
        let msg = T::decode_one(self.buf[4], &self.buf[5..4 + len]);
        self.buf.drain(..4 + len);
        msg.map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let msgs = vec![
            ToCompositor::Configure {
                width: 800,
                height: 480,
                margin_w: 0,
                margin_h: 0,
                fps: 30,
                density: 140,
                encoder: "auto".into(),
                converter: "auto".into(),
            },
            ToCompositor::Credit(2),
            ToCompositor::SetCredit(3),
            ToCompositor::Release,
            ToCompositor::Touch {
                action: TouchAction::Down,
                id: 1,
                x: 0.5,
                y: 0.25,
            },
            ToCompositor::Key {
                code: 4,
                down: true,
            },
            ToCompositor::Relative {
                code: 65536,
                delta: -1,
            },
        ];
        let mut d = Decoder::<ToCompositor>::default();
        for m in &msgs {
            for b in m.encode() {
                d.push(&[b]);
            }
        }
        for m in &msgs {
            assert_eq!(&d.next().unwrap().unwrap(), m);
        }
        assert!(d.next().unwrap().is_none());

        let p = ToSession::Picture {
            timestamp_us: 7,
            keyframe: true,
            data: vec![1, 2, 3],
        };
        let mut d = Decoder::<ToSession>::default();
        d.push(&p.encode());
        assert_eq!(d.next().unwrap().unwrap(), p);
    }
}
