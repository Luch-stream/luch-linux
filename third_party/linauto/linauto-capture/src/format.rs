//! Binary record file `messages.cap`.
//!
//! The file starts with [`MAGIC`]. Each record is `u32 length` (little
//! endian, bytes after the length field), `u8 kind`, `u64 time`
//! (`CLOCK_MONOTONIC` ns, little endian) and the body of the kind:
//!
//! - meta, log: UTF-8 text
//! - message: `u8 direction`, `u8 channel`, `u8 flags`, `u32 length of the
//!   message`, message (starts with the u16 id; media data is cut short)
//! - raw: `u8 direction`, transport bytes
//! - bad frame: `u8 channel`, `u8 flags`, `u16 length`, error text, body
//!
//! A record that was cut off at the end of the file (power loss) is
//! ignored by the reader.

pub const MAGIC: &[u8] = b"linauto capture 1\n";

pub const KIND_META: u8 = 1;
pub const KIND_LOG: u8 = 2;
pub const KIND_MESSAGE: u8 = 3;
pub const KIND_RAW: u8 = 4;
pub const KIND_BAD_FRAME: u8 = 5;

/// From the car.
pub const DIR_RX: u8 = 0;
/// To the car.
pub const DIR_TX: u8 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    Meta {
        t: u64,
        text: String,
    },
    Log {
        t: u64,
        text: String,
    },
    Message {
        t: u64,
        dir: u8,
        channel: u8,
        flags: u8,
        len: u32,
        body: Vec<u8>,
    },
    Raw {
        t: u64,
        dir: u8,
        data: Vec<u8>,
    },
    BadFrame {
        t: u64,
        channel: u8,
        flags: u8,
        error: String,
        body: Vec<u8>,
    },
}

impl Record {
    pub fn time(&self) -> u64 {
        match self {
            Record::Meta { t, .. }
            | Record::Log { t, .. }
            | Record::Message { t, .. }
            | Record::Raw { t, .. }
            | Record::BadFrame { t, .. } => *t,
        }
    }
}

/// Encodes one record; `parts` are concatenated to form the body.
pub fn encode(kind: u8, t: u64, parts: &[&[u8]]) -> Vec<u8> {
    let body: usize = parts.iter().map(|p| p.len()).sum();
    let len = (1 + 8 + body) as u32;
    let mut out = Vec::with_capacity(4 + len as usize);
    out.extend_from_slice(&len.to_le_bytes());
    out.push(kind);
    out.extend_from_slice(&t.to_le_bytes());
    for p in parts {
        out.extend_from_slice(p);
    }
    out
}

pub fn encode_record(r: &Record) -> Vec<u8> {
    match r {
        Record::Meta { t, text } => encode(KIND_META, *t, &[text.as_bytes()]),
        Record::Log { t, text } => encode(KIND_LOG, *t, &[text.as_bytes()]),
        Record::Message {
            t,
            dir,
            channel,
            flags,
            len,
            body,
        } => encode(
            KIND_MESSAGE,
            *t,
            &[&[*dir, *channel, *flags], &len.to_le_bytes(), body],
        ),
        Record::Raw { t, dir, data } => encode(KIND_RAW, *t, &[&[*dir], data]),
        Record::BadFrame {
            t,
            channel,
            flags,
            error,
            body,
        } => {
            let e = &error.as_bytes()[..error.len().min(u16::MAX as usize)];
            encode(
                KIND_BAD_FRAME,
                *t,
                &[
                    &[*channel, *flags],
                    &(e.len() as u16).to_le_bytes(),
                    e,
                    body,
                ],
            )
        }
    }
}

fn decode_one(kind: u8, t: u64, b: &[u8]) -> Option<Record> {
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    Some(match kind {
        KIND_META => Record::Meta { t, text: text(b) },
        KIND_LOG => Record::Log { t, text: text(b) },
        KIND_MESSAGE => {
            if b.len() < 7 {
                return None;
            }
            let len = u32::from_le_bytes(b[3..7].try_into().ok()?);
            Record::Message {
                t,
                dir: b[0],
                channel: b[1],
                flags: b[2],
                len,
                body: b[7..].to_vec(),
            }
        }
        KIND_RAW => Record::Raw {
            t,
            dir: *b.first()?,
            data: b.get(1..)?.to_vec(),
        },
        KIND_BAD_FRAME => {
            if b.len() < 4 {
                return None;
            }
            let n = u16::from_le_bytes([b[2], b[3]]) as usize;
            let e = b.get(4..4 + n)?;
            Record::BadFrame {
                t,
                channel: b[0],
                flags: b[1],
                error: text(e),
                body: b[4 + n..].to_vec(),
            }
        }
        _ => return None,
    })
}

/// Reads the records of a file. The second value describes a problem at
/// the end of the data (a cut-off record), if any.
pub fn read_records(data: &[u8]) -> (Vec<Record>, Option<String>) {
    let mut out = Vec::new();
    let Some(mut rest) = data.strip_prefix(MAGIC) else {
        return (out, Some("not a linauto capture file".into()));
    };
    while !rest.is_empty() {
        if rest.len() < 4 {
            return (out, Some(format!("{} trailing bytes", rest.len())));
        }
        let len = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
        if len < 9 || rest.len() < 4 + len {
            return (
                out,
                Some(format!(
                    "record cut off ({} of {} bytes)",
                    rest.len() - 4,
                    len
                )),
            );
        }
        let r = &rest[4..4 + len];
        let t = u64::from_le_bytes(r[1..9].try_into().unwrap());
        if let Some(rec) = decode_one(r[0], t, &r[9..]) {
            out.push(rec);
        }
        rest = &rest[4 + len..];
    }
    (out, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_cut_off() {
        let recs = vec![
            Record::Meta {
                t: 1,
                text: "start".into(),
            },
            Record::Message {
                t: 2,
                dir: DIR_RX,
                channel: 3,
                flags: 8,
                len: 100,
                body: vec![0x80, 4, 8, 1],
            },
            Record::Raw {
                t: 3,
                dir: DIR_TX,
                data: vec![1, 2, 3],
            },
            Record::BadFrame {
                t: 4,
                channel: 0,
                flags: 0x0b,
                error: "bad mac".into(),
                body: vec![9; 5],
            },
            Record::Log {
                t: 5,
                text: "INFO x".into(),
            },
        ];
        let mut f = MAGIC.to_vec();
        for r in &recs {
            f.extend(encode_record(r));
        }
        let (back, err) = read_records(&f);
        assert_eq!(back, recs);
        assert!(err.is_none());
        let (back, err) = read_records(&f[..f.len() - 3]);
        assert_eq!(back.len(), 4);
        assert!(err.is_some());
    }
}
