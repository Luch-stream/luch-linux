//! Input datagrams from the receiver (PROTOCOL.md 4i): a 20-byte header, then type-length records, in the clear
//! (version 0) or sealed under the session's media key (version 1). The records carry state, not events, so one lost
//! datagram costs only an in-between position. The sender (luchd) parses them, a receiver (luch-recv) writes them.

use crate::crypt::{Seal, INPUT_HEADER};

pub const KIND_INPUT: u8 = 3;
/// Version 0: the records in the clear.
pub const VERSION: u8 = 0;
/// Version 1: the records sealed (a sender that granted `"sealed":true` takes only these).
pub const VERSION_SEALED: u8 = 1;
pub const HEADER: usize = INPUT_HEADER;

pub const REC_TOUCH: u8 = 1;
pub const REC_POINTER: u8 = 2;
pub const REC_KEYS: u8 = 3;
pub const REC_GAMEPAD: u8 = 4;
pub const REC_PEN: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Finger,
    Stylus,
    Eraser,
}

/// One contact that is down (or a stylus hovering) now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contact {
    pub id: u8,
    pub tool: Tool,
    /// The stylus's barrel button.
    pub button: bool,
    /// Near the screen, not touching it (a stylus only).
    pub hover: bool,
    pub x: u16,
    pub y: u16,
    /// 0..65535, 0 when the receiver does not know.
    pub pressure: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pointer {
    /// bit 0 left, 1 right, 2 middle, 3 back, 4 forward.
    pub buttons: u8,
    pub abs: Option<(u16, u16)>,
    /// The wheel comes from a touchpad: continuous, not in notches.
    pub smooth: bool,
    /// Running totals since the session began, 1/16 logical pixel.
    pub rel: (i32, i32),
    /// Running totals, 120 per notch, positive down / right: (y, x).
    pub wheel: (i32, i32),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Keys {
    /// Number of the first event in `events`; the next ones count up from it.
    pub first: u16,
    pub events: Vec<(u16, bool)>,
    pub held: Vec<u16>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pad {
    pub index: u8,
    pub connected: bool,
    /// SDL order: A, B, X, Y, back, guide, start, left stick, right stick, LB, RB, up, down, left, right.
    pub buttons: u32,
    pub left: (i16, i16),
    pub right: (i16, i16),
    pub triggers: (u16, u16),
}

/// What a pen adds to its type-1 contact `id` (record 5); None where the receiver does not know it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PenInfo {
    pub id: u8,
    /// Towards +x (right) / +y (down) from the screen's normal, hundredths of a degree, -9000..9000.
    pub tilt: Option<(i16, i16)>,
    /// The barrel's turn about its axis, hundredths of a degree, 0..35999.
    pub rotation: Option<u16>,
    /// Height above the screen while hovering: 0 touching .. 65535 at the edge of detection.
    pub distance: Option<u16>,
    /// Bit 0 barrel button, 1 second barrel button, 2 squeeze, 3 double-tap.
    pub buttons: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Record {
    Touch(Vec<Contact>),
    Pointer(Pointer),
    Keys(Keys),
    Gamepad(Pad),
    Pen(Vec<PenInfo>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    pub seq: u32,
    pub time_us: u32,
    pub token: u64,
    pub records: Vec<Record>,
}

/// `a` comes after `b` in a wrapping u32 sequence.
pub fn newer(a: u32, b: u32) -> bool {
    a != b && a.wrapping_sub(b) < 1 << 31
}

/// `a` comes after `b` in a wrapping u16 event numbering.
pub fn newer16(a: u16, b: u16) -> bool {
    a != b && a.wrapping_sub(b) < 1 << 15
}

struct Rd<'a>(&'a [u8]);

impl Rd<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }
    fn i16(&mut self) -> Option<i16> {
        self.u16().map(|v| v as i16)
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn i32(&mut self) -> Option<i32> {
        self.u32().map(|v| v as i32)
    }
}

fn touch(r: &mut Rd) -> Option<Record> {
    let n = r.u8()?;
    let mut v = Vec::with_capacity(n as usize);
    for _ in 0..n {
        let id = r.u8()?;
        let t = r.u8()?;
        let tool = match t & 0x3f {
            1 => Tool::Finger,
            2 => Tool::Stylus,
            3 => Tool::Eraser,
            _ => return None,
        };
        v.push(Contact {
            id,
            tool,
            button: t & 0x40 != 0,
            hover: t & 0x80 != 0 && tool != Tool::Finger,
            x: r.u16()?,
            y: r.u16()?,
            pressure: r.u16()?,
        });
    }
    Some(Record::Touch(v))
}

fn pointer(r: &mut Rd) -> Option<Record> {
    let buttons = r.u8()?;
    let flags = r.u8()?;
    let (x, y) = (r.u16()?, r.u16()?);
    Some(Record::Pointer(Pointer {
        buttons,
        abs: (flags & 1 != 0).then_some((x, y)),
        smooth: flags & 2 != 0,
        rel: (r.i32()?, r.i32()?),
        wheel: (r.i32()?, r.i32()?),
    }))
}

fn keys(r: &mut Rd) -> Option<Record> {
    let first = r.u16()?;
    let n = r.u8()?;
    let mut events = Vec::with_capacity(n as usize);
    for _ in 0..n {
        events.push((r.u16()?, r.u8()? != 0));
    }
    let h = r.u8()?;
    let mut held = Vec::with_capacity(h as usize);
    for _ in 0..h {
        held.push(r.u16()?);
    }
    Some(Record::Keys(Keys {
        first,
        events,
        held,
    }))
}

fn gamepad(r: &mut Rd) -> Option<Record> {
    Some(Record::Gamepad(Pad {
        index: r.u8()?,
        connected: r.u8()? & 1 != 0,
        buttons: r.u32()?,
        left: (r.i16()?, r.i16()?),
        right: (r.i16()?, r.i16()?),
        triggers: (r.u16()?, r.u16()?),
    }))
}

fn pen(r: &mut Rd) -> Option<Record> {
    let n = r.u8()?;
    let mut v = Vec::with_capacity(n as usize);
    for _ in 0..n {
        let (id, valid) = (r.u8()?, r.u8()?);
        let (tx, ty, rotation, distance, buttons) =
            (r.i16()?, r.i16()?, r.u16()?, r.u16()?, r.u8()?);
        let has = |bit: u8| valid & 1 << bit != 0;
        v.push(PenInfo {
            id,
            tilt: has(0).then_some((tx, ty)),
            rotation: has(1).then_some(rotation),
            distance: has(2).then_some(distance),
            buttons: has(3).then_some(buttons),
        });
    }
    Some(Record::Pen(v))
}

/// Parses one datagram: version 0 in the clear, version 1 opened with `seal` (the session's media key). Also says
/// whether it came sealed: a sender that granted sealed input drops the others. A record cut short or malformed
/// spoils the whole datagram (it is garbage, not input); an unknown record type is skipped.
pub fn parse(buf: &[u8], seal: Option<&Seal>) -> Result<(Packet, bool), &'static str> {
    if buf.len() < HEADER {
        return Err("short");
    }
    if buf[0] != KIND_INPUT {
        return Err("not input");
    }
    let header: &[u8; HEADER] = buf[..HEADER].try_into().unwrap();
    let opened;
    let (records, sealed) = match (buf[1], seal) {
        (VERSION, _) => (&buf[HEADER..], false),
        (VERSION_SEALED, Some(s)) => {
            opened = s
                .open_input(header, &buf[HEADER..])
                .ok_or("does not open")?;
            (&opened[..], true)
        }
        (VERSION_SEALED, None) => return Err("sealed, without a key"),
        _ => return Err("unknown version"),
    };
    let mut h = Rd(&buf[4..HEADER]);
    let (seq, time_us) = (h.u32().unwrap(), h.u32().unwrap());
    let token = u64::from_be_bytes(buf[12..20].try_into().unwrap());
    let mut rest = Rd(records);
    let mut records = Vec::new();
    while !rest.0.is_empty() {
        let (ty, len) = (
            rest.u8().ok_or("bad record")?,
            rest.u8().ok_or("bad record")?,
        );
        let body = rest.take(len as usize).ok_or("record cut short")?;
        let mut r = Rd(body);
        let rec = match ty {
            REC_TOUCH => touch(&mut r),
            REC_POINTER => pointer(&mut r),
            REC_KEYS => keys(&mut r),
            REC_GAMEPAD => gamepad(&mut r),
            REC_PEN => pen(&mut r),
            _ => continue,
        };
        records.push(rec.ok_or("bad record")?);
    }
    Ok((
        Packet {
            seq,
            time_us,
            token,
            records,
        },
        sealed,
    ))
}

/// The receiver's side: the datagram for `p`, sealed (version 1) with `seal`, else in the clear (version 0).
pub fn encode(p: &Packet, seal: Option<&Seal>) -> Vec<u8> {
    let mut out = vec![
        KIND_INPUT,
        if seal.is_some() {
            VERSION_SEALED
        } else {
            VERSION
        },
        0,
        0,
    ];
    out.extend_from_slice(&p.seq.to_be_bytes());
    out.extend_from_slice(&p.time_us.to_be_bytes());
    out.extend_from_slice(&p.token.to_be_bytes());
    let records = records(&p.records);
    match seal {
        Some(s) => {
            let header: [u8; HEADER] = out[..HEADER].try_into().unwrap();
            out.extend(s.seal_input(&header, &records));
        }
        None => out.extend(records),
    }
    out
}

fn records(records: &[Record]) -> Vec<u8> {
    let mut out = Vec::new();
    for rec in records {
        let mut b = Vec::new();
        let ty = match rec {
            Record::Touch(cs) => {
                b.push(cs.len() as u8);
                for c in cs {
                    let tool = match c.tool {
                        Tool::Finger => 1,
                        Tool::Stylus => 2,
                        Tool::Eraser => 3,
                    } | if c.button { 0x40 } else { 0 }
                        | if c.hover { 0x80 } else { 0 };
                    b.extend_from_slice(&[c.id, tool]);
                    for v in [c.x, c.y, c.pressure] {
                        b.extend_from_slice(&v.to_be_bytes());
                    }
                }
                REC_TOUCH
            }
            Record::Pointer(p) => {
                let flags = p.abs.is_some() as u8 | (p.smooth as u8) << 1;
                let (x, y) = p.abs.unwrap_or_default();
                b.extend_from_slice(&[p.buttons, flags]);
                b.extend_from_slice(&x.to_be_bytes());
                b.extend_from_slice(&y.to_be_bytes());
                for v in [p.rel.0, p.rel.1, p.wheel.0, p.wheel.1] {
                    b.extend_from_slice(&v.to_be_bytes());
                }
                REC_POINTER
            }
            Record::Keys(k) => {
                b.extend_from_slice(&k.first.to_be_bytes());
                b.push(k.events.len() as u8);
                for (code, down) in &k.events {
                    b.extend_from_slice(&code.to_be_bytes());
                    b.push(*down as u8);
                }
                b.push(k.held.len() as u8);
                for code in &k.held {
                    b.extend_from_slice(&code.to_be_bytes());
                }
                REC_KEYS
            }
            Record::Gamepad(g) => {
                b.extend_from_slice(&[g.index, g.connected as u8]);
                b.extend_from_slice(&g.buttons.to_be_bytes());
                for v in [g.left.0, g.left.1, g.right.0, g.right.1] {
                    b.extend_from_slice(&v.to_be_bytes());
                }
                b.extend_from_slice(&g.triggers.0.to_be_bytes());
                b.extend_from_slice(&g.triggers.1.to_be_bytes());
                REC_GAMEPAD
            }
            Record::Pen(ps) => {
                b.push(ps.len() as u8);
                for p in ps {
                    let valid = p.tilt.is_some() as u8
                        | (p.rotation.is_some() as u8) << 1
                        | (p.distance.is_some() as u8) << 2
                        | (p.buttons.is_some() as u8) << 3;
                    let (tx, ty) = p.tilt.unwrap_or_default();
                    b.extend_from_slice(&[p.id, valid]);
                    b.extend_from_slice(&tx.to_be_bytes());
                    b.extend_from_slice(&ty.to_be_bytes());
                    b.extend_from_slice(&p.rotation.unwrap_or(0).to_be_bytes());
                    b.extend_from_slice(&p.distance.unwrap_or(0).to_be_bytes());
                    b.push(p.buttons.unwrap_or(0));
                }
                REC_PEN
            }
        };
        out.push(ty);
        out.push(b.len() as u8);
        out.extend_from_slice(&b);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Packet {
        Packet {
            seq: 7,
            time_us: 123_456,
            token: 0x0123_4567_89ab_cdef,
            records: vec![
                Record::Touch(vec![
                    Contact {
                        id: 0,
                        tool: Tool::Finger,
                        button: false,
                        hover: false,
                        x: 0,
                        y: 65535,
                        pressure: 0,
                    },
                    Contact {
                        id: 3,
                        tool: Tool::Stylus,
                        button: true,
                        hover: true,
                        x: 32768,
                        y: 100,
                        pressure: 4000,
                    },
                ]),
                Record::Pointer(Pointer {
                    buttons: 0b101,
                    abs: Some((10, 20)),
                    smooth: true,
                    rel: (-16, 32),
                    wheel: (-120, 240),
                }),
                Record::Keys(Keys {
                    first: 65535,
                    events: vec![(30, true), (30, false)],
                    held: vec![42],
                }),
                Record::Gamepad(Pad {
                    index: 1,
                    connected: true,
                    buttons: 1 << 14,
                    left: (-32768, 32767),
                    right: (0, -1),
                    triggers: (0, 65535),
                }),
                Record::Pen(vec![PenInfo {
                    id: 3,
                    tilt: Some((-9000, 4500)),
                    rotation: None,
                    distance: Some(1234),
                    buttons: Some(0b11),
                }]),
            ],
        }
    }

    #[test]
    fn round_trips_every_record() {
        let p = sample();
        assert_eq!(parse(&encode(&p, None), None).unwrap().0, p);
    }

    #[test]
    fn header_bytes_are_as_documented() {
        let b = encode(
            &Packet {
                seq: 0x01020304,
                time_us: 0x0a0b0c0d,
                token: 0x1122334455667788,
                records: vec![],
            },
            None,
        );
        assert_eq!(
            b,
            [
                3, 0, 0, 0, 1, 2, 3, 4, 0x0a, 0x0b, 0x0c, 0x0d, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66,
                0x77, 0x88
            ]
        );
    }

    #[test]
    fn touch_record_bytes_are_as_documented() {
        let b = encode(
            &Packet {
                seq: 0,
                time_us: 0,
                token: 0,
                records: vec![Record::Touch(vec![Contact {
                    id: 2,
                    tool: Tool::Eraser,
                    button: false,
                    hover: true,
                    x: 0x1234,
                    y: 0x5678,
                    pressure: 0x9abc,
                }])],
            },
            None,
        );
        assert_eq!(
            &b[HEADER..],
            [1, 9, 1, 2, 0x83, 0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc]
        );
    }

    #[test]
    fn unknown_records_are_skipped_and_broken_ones_refused() {
        let mut b = encode(&sample(), None);
        let known = parse(&b, None).unwrap().0.records.len();
        b.extend_from_slice(&[99, 3, 1, 2, 3]);
        assert_eq!(parse(&b, None).unwrap().0.records.len(), known);
        b.extend_from_slice(&[REC_POINTER, 30, 0]); // says 30 bytes, has 1
        assert_eq!(parse(&b, None), Err("record cut short"));
        assert_eq!(parse(&[3, 0, 0], None), Err("short"));
        let mut v = encode(&sample(), None);
        v[0] = 1;
        assert_eq!(parse(&v, None), Err("not input"));
        // a pointer record with too few bytes for its fields
        let mut w = encode(
            &Packet {
                seq: 0,
                time_us: 0,
                token: 0,
                records: vec![],
            },
            None,
        );
        w.extend_from_slice(&[REC_POINTER, 2, 0, 0]);
        assert_eq!(parse(&w, None), Err("bad record"));
    }

    fn unhex(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    /// PROTOCOL.md 4i's known vector (the Android receiver's InputSealedTest): a stylus with its button, and its
    /// pen record, sealed.
    #[test]
    fn the_sealed_vector_of_the_protocol() {
        let key = unhex("000102030405060708090a0b0c0d0e0f");
        let seal = Seal::new(&key).unwrap();
        let datagram = unhex(
            "0301000000000000000123450123456789abcdef eec1a2af2f230475c0202de8e605a11d332331b6da28a45621 \
             508ed90b0203a282fcd9665ec82e2f92",
        );
        let p = Packet {
            seq: 0,
            time_us: 0x12345,
            token: 0x0123_4567_89ab_cdef,
            records: vec![
                Record::Touch(vec![Contact {
                    id: 0,
                    tool: Tool::Stylus,
                    button: true,
                    hover: false,
                    x: 0x8000,
                    y: 0x4000,
                    pressure: 0xc000,
                }]),
                Record::Pen(vec![PenInfo {
                    id: 0,
                    tilt: Some((3000, -1000)),
                    rotation: None,
                    distance: Some(0),
                    buttons: Some(1),
                }]),
            ],
        };
        assert_eq!(
            &records(&p.records),
            &unhex("01 09 01 00 42 8000 4000 c000 05 0c 01 00 0d 0bb8 fc18 0000 0000 01")
        );
        assert_eq!(encode(&p, Some(&seal)), datagram);
        assert_eq!(parse(&datagram, Some(&seal)).unwrap(), (p, true));
        // Without the key, or tampered with: nothing.
        assert_eq!(parse(&datagram, None), Err("sealed, without a key"));
        let mut bad = datagram.clone();
        bad[30] ^= 1;
        assert_eq!(parse(&bad, Some(&seal)), Err("does not open"));
        let other = Seal::new(&[7; 16]).unwrap();
        assert_eq!(parse(&datagram, Some(&other)), Err("does not open"));
    }

    #[test]
    fn sequence_comparison_wraps() {
        assert!(newer(1, 0));
        assert!(newer(0, u32::MAX));
        assert!(!newer(5, 5));
        assert!(!newer(u32::MAX, 0));
        assert!(newer16(2, 65534));
        assert!(!newer16(65534, 2));
    }
}
