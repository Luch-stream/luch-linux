//! Miracast over Infrastructure (MS-MICE): a Miracast sink on the normal network, found as `_display._tcp` over
//! mDNS, told on TCP 7250 that a source is ready (SOURCE_READY: our name, our RTSP port, our id); it then connects to
//! our RTSP port and the session goes on as over Wi-Fi Direct. STOP_PROJECTION ends it, from either side.
//!
//! Not done: the DTLS handshake and the PIN (SECURITY_HANDSHAKE, SESSION_REQUEST, PIN_CHALLENGE), which a sink asks
//! for when it wants its stream encrypted; such a sink refuses us (docs/miracast.md).

use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use futures_util::future::BoxFuture;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{tcp::OwnedReadHalf, tcp::OwnedWriteHalf, TcpStream},
};

use super::super::{Control, Device, Kind};

pub const SERVICE: &str = "_display._tcp";
pub const PORT: u16 = 7250;
const VERSION: u8 = 1;

pub const SOURCE_READY: u8 = 1;
pub const STOP_PROJECTION: u8 = 2;

pub const TLV_FRIENDLY_NAME: u8 = 0;
pub const TLV_RTSP_PORT: u8 = 2;
pub const TLV_SOURCE_ID: u8 = 3;

/// A friendly name is at most this many UTF-16 units (520 bytes).
const NAME_UNITS: usize = 260;

/// One MICE message: a command and its TLVs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Msg {
    pub command: u8,
    pub tlvs: Vec<(u8, Vec<u8>)>,
}

impl Msg {
    /// Size (2 bytes, the whole message), version, command, then each TLV: type, length (2 bytes), value; all
    /// big-endian (MS-MICE 2.2).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = vec![0, 0, VERSION, self.command];
        for (t, v) in &self.tlvs {
            b.push(*t);
            b.extend_from_slice(&(v.len() as u16).to_be_bytes());
            b.extend_from_slice(v);
        }
        let n = b.len() as u16;
        b[..2].copy_from_slice(&n.to_be_bytes());
        b
    }

    /// The first whole message of `b` and its length; None until one is in, an error for a broken one.
    pub fn parse(b: &[u8]) -> Result<Option<(Msg, usize)>, String> {
        if b.len() < 4 {
            return Ok(None);
        }
        let size = u16::from_be_bytes([b[0], b[1]]) as usize;
        if size < 4 {
            return Err(format!("a MICE message of {size} bytes"));
        }
        if b.len() < size {
            return Ok(None);
        }
        if b[2] != VERSION {
            return Err(format!("MICE version {}", b[2]));
        }
        let mut tlvs = Vec::new();
        let mut at = 4;
        while at < size {
            if at + 3 > size {
                return Err("a MICE TLV cut short".into());
            }
            let len = u16::from_be_bytes([b[at + 1], b[at + 2]]) as usize;
            if at + 3 + len > size {
                return Err("a MICE TLV longer than its message".into());
            }
            tlvs.push((b[at], b[at + 3..at + 3 + len].to_vec()));
            at += 3 + len;
        }
        Ok(Some((
            Msg {
                command: b[3],
                tlvs,
            },
            size,
        )))
    }

    #[cfg(test)]
    pub fn tlv(&self, t: u8) -> Option<&[u8]> {
        self.tlvs
            .iter()
            .find(|(k, _)| *k == t)
            .map(|(_, v)| v.as_slice())
    }
}

/// A name in UTF-16, little-endian as in the spec's example, cut to what the TLV holds.
pub fn utf16(name: &str) -> Vec<u8> {
    name.encode_utf16()
        .take(NAME_UNITS)
        .flat_map(u16::to_le_bytes)
        .collect()
}

#[cfg(test)]
pub fn from_utf16(b: &[u8]) -> String {
    let units: Vec<u16> = b
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .filter(|u| *u != 0xfeff)
        .collect();
    String::from_utf16_lossy(&units)
}

pub fn source_ready(name: &str, rtsp_port: u16, id: [u8; 16]) -> Msg {
    Msg {
        command: SOURCE_READY,
        tlvs: vec![
            (TLV_FRIENDLY_NAME, utf16(name)),
            (TLV_RTSP_PORT, rtsp_port.to_be_bytes().to_vec()),
            (TLV_SOURCE_ID, id.to_vec()),
        ],
    }
}

pub fn stop_projection(name: &str, id: [u8; 16]) -> Msg {
    Msg {
        command: STOP_PROJECTION,
        tlvs: vec![
            (TLV_FRIENDLY_NAME, utf16(name)),
            (TLV_SOURCE_ID, id.to_vec()),
        ],
    }
}

/// A sink from its mDNS record: the instance name is its friendly name, `container_id` its stable id (MS-MICE
/// 3.1.3). One without a container id is known by its name and address.
pub fn device(
    name: &str,
    address: &str,
    port: u16,
    txt: &HashMap<String, String>,
) -> Option<Device> {
    let address: IpAddr = address.parse().ok()?;
    let key = match txt.get("container_id").filter(|c| !c.is_empty()) {
        Some(c) => c
            .trim_matches(|c| c == '{' || c == '}')
            .to_ascii_lowercase(),
        None => format!("{name}@{address}"),
    };
    Some(Device {
        id: format!("miracast:{key}"),
        kind: Kind::Miracast,
        name: name.to_string(),
        model: "Miracast".into(),
        address,
        port: if port == 0 { PORT } else { port },
        control: Control::Mice,
    })
}

/// The way to a MICE sink: its 7250 connection, opened by `invite`.
pub struct Mice {
    sink: SocketAddr,
    local: IpAddr,
    /// Our name as the sink shows it.
    name: String,
    id: [u8; 16],
    read: Option<OwnedReadHalf>,
    write: Option<OwnedWriteHalf>,
}

impl Mice {
    pub fn new(sink: SocketAddr, name: &str) -> std::io::Result<Mice> {
        Ok(Mice {
            sink,
            local: super::super::local_for(sink.ip())?,
            name: name.to_string(),
            id: *uuid::Uuid::new_v4().as_bytes(),
            read: None,
            write: None,
        })
    }
}

impl super::Reach for Mice {
    fn sink(&self) -> IpAddr {
        self.sink.ip()
    }

    fn local(&self) -> IpAddr {
        self.local
    }

    /// Any free port: SOURCE_READY tells the sink which.
    fn rtsp_port(&self) -> u16 {
        0
    }

    fn invite(&mut self, rtsp: SocketAddr) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let s = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(self.sink))
                .await
                .map_err(|_| format!("{}: no answer on the Miracast port", self.sink))?
                .map_err(|e| format!("{}: {e}", self.sink))?;
            let (r, mut w) = s.into_split();
            w.write_all(&source_ready(&self.name, rtsp.port(), self.id).to_bytes())
                .await
                .map_err(|e| format!("MICE: {e}"))?;
            (self.read, self.write) = (Some(r), Some(w));
            Ok(())
        })
    }

    /// Ends when the sink sends STOP_PROJECTION. Its closing the 7250 connection alone ends nothing: the RTSP
    /// connection is what tells a sink that is gone.
    fn gone(&mut self) -> BoxFuture<'_, String> {
        Box::pin(async move {
            let Some(r) = self.read.as_mut() else {
                return std::future::pending().await;
            };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                match r.read(&mut chunk).await {
                    Ok(0) | Err(_) => return std::future::pending().await,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
                while let Ok(Some((m, used))) = Msg::parse(&buf) {
                    buf.drain(..used);
                    if m.command == STOP_PROJECTION {
                        return "the sink stopped the projection".to_string();
                    }
                }
            }
        })
    }

    fn end(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Some(mut w) = self.write.take() {
                let _ = w
                    .write_all(&stop_projection(&self.name, self.id).to_bytes())
                    .await;
                let _ = w.shutdown().await;
            }
            self.read = None;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MS-MICE 4.2 and 4.3, byte for byte.
    #[test]
    fn source_ready_and_stop_projection_are_the_specs_examples() {
        let id = [
            0x91, 0xF4, 0xAB, 0xE9, 0xEF, 0xF5, 0x46, 0x4A, 0xAE, 0xE2, 0x69, 0x72, 0x2A, 0xED,
            0x11, 0xB5,
        ];
        let name: Vec<u8> = [
            0x44, 0x00, 0x75, 0x00, 0x6D, 0x00, 0x6D, 0x00, 0x79, 0x00, 0x31, 0x00, 0x2D, 0x00,
            0x4B, 0x00, 0x61, 0x00, 0x62, 0x00, 0x79, 0x00, 0x6C, 0x00, 0x61, 0x00, 0x6B, 0x00,
            0x65, 0x00,
        ]
        .to_vec();
        let mut ready = vec![0x00, 0x3D, 0x01, 0x01, 0x00, 0x00, 0x1E];
        ready.extend_from_slice(&name);
        ready.extend_from_slice(&[0x02, 0x00, 0x02, 0x1C, 0x44, 0x03, 0x00, 0x10]);
        ready.extend_from_slice(&id);
        assert_eq!(source_ready("Dummy1-Kabylake", 7236, id).to_bytes(), ready);

        let mut stop = vec![0x00, 0x38, 0x01, 0x02, 0x00, 0x00, 0x1E];
        stop.extend_from_slice(&name);
        stop.extend_from_slice(&[0x03, 0x00, 0x10]);
        stop.extend_from_slice(&id);
        assert_eq!(stop_projection("Dummy1-Kabylake", id).to_bytes(), stop);

        let (m, used) = Msg::parse(&ready).unwrap().unwrap();
        assert_eq!(used, ready.len());
        assert_eq!(
            from_utf16(m.tlv(TLV_FRIENDLY_NAME).unwrap()),
            "Dummy1-Kabylake"
        );
        assert_eq!(m.tlv(TLV_RTSP_PORT).unwrap(), &[0x1C, 0x44]);
    }

    #[test]
    fn a_broken_message_is_refused_and_a_partial_one_waits() {
        let b = source_ready("Linux Laptop", 7236, [7; 16]).to_bytes();
        assert_eq!(Msg::parse(&b[..b.len() - 1]).unwrap(), None);
        let mut long_tlv = b.clone();
        long_tlv[5] = 0xff; // the name's length beyond the message
        assert!(Msg::parse(&long_tlv).is_err());
        let mut v2 = b;
        v2[2] = 2;
        assert!(Msg::parse(&v2).is_err());
    }

    #[test]
    fn a_long_name_is_cut_to_what_the_tlv_holds() {
        assert_eq!(utf16(&"ж".repeat(400)).len(), 520);
    }

    #[test]
    fn a_sink_is_known_by_its_container_id() {
        let txt =
            crate::txt_map(&[b"container_id={5F1C2E3D-0000-1000-8000-0123456789AB}".to_vec()]);
        let d = device("Living room TV", "192.168.1.40", 7250, &txt).unwrap();
        assert_eq!(d.id, "miracast:5f1c2e3d-0000-1000-8000-0123456789ab");
        assert_eq!((d.kind, d.port), (Kind::Miracast, 7250));
        let d = device("Office PC", "192.168.1.41", 7250, &HashMap::new()).unwrap();
        assert_eq!(d.id, "miracast:Office PC@192.168.1.41");
    }
}
