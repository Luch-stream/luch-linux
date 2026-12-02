//! Wi-Fi Display information elements (Wi-Fi Display spec, "WFD IE"): what a Miracast device says about itself in
//! its Wi-Fi Direct frames, and what we say. The payload is a run of subelements, each an id, a 16-bit length and a
//! body; NetworkManager (`WfdIEs`, `wifi-p2p.wfd-ies`) and wpa_supplicant (`WFDIEs`, a peer's `IEs`) pass exactly
//! that run. Over the air it sits in a vendor IE (`dd`, length, `50 6f 9a 0a`), and `wpa_cli` prints the device
//! information body alone: `parse` takes all three.

use std::net::Ipv4Addr;

/// The Wi-Fi Alliance OUI and the WFD type of the vendor IE.
const WFA_WFD: [u8; 4] = [0x50, 0x6f, 0x9a, 0x0a];

/// Subelement ids (spec table 27; 11 is Wi-Fi Display R2).
const DEVICE_INFO: u8 = 0;
const ASSOCIATED_BSSID: u8 = 1;
const COUPLED_SINK: u8 = 6;
const EXTENDED_CAPABILITY: u8 = 7;
const LOCAL_IP: u8 = 8;
const R2_DEVICE_INFO: u8 = 11;

/// The port every Miracast device uses for RTSP unless it says otherwise.
pub const RTSP_PORT: u16 = 7236;

/// Bits 0-1 of the device information: what the device is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Source,
    PrimarySink,
    SecondarySink,
    /// Source or primary sink, as asked.
    Dual,
}

impl Role {
    fn from_bits(b: u16) -> Role {
        match b & 0b11 {
            0 => Role::Source,
            1 => Role::PrimarySink,
            2 => Role::SecondarySink,
            _ => Role::Dual,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Role::Source => "source",
            Role::PrimarySink => "sink",
            Role::SecondarySink => "secondary-sink",
            Role::Dual => "dual-role",
        }
    }
}

/// A coupled sink (a second screen paired with the first): its state and its address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Coupled {
    /// 0 not coupled (may be), 1 coupled, 2 teardown of the coupling, 3 reserved.
    pub status: u8,
    pub mac: Option<[u8; 6]>,
}

/// What a device says in its WFD IE.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub role: Role,
    /// Bits 4-5: whether it takes a session now. A TV that asks "Allow?" says no until it is answered, and some say
    /// no for a while after a session; NetworkManager may also keep an old value. Shown, never a reason to hide it.
    pub available: bool,
    pub rtsp_port: u16,
    /// Mbps, as the device says (advice only).
    pub max_mbps: u16,
    /// Bit 8: HDCP 2.x content protection.
    pub hdcp: bool,
    /// Bits 2 and 3: coupled sink operation supported as a source, as a sink.
    pub coupled_by_source: bool,
    pub coupled_by_sink: bool,
    /// Bit 7: prefers TDLS over Wi-Fi Direct (the same network instead of a group).
    pub prefers_tdls: bool,
    pub coupled: Option<Coupled>,
    /// The access point it is on, when it says (subelement 1).
    pub bssid: Option<[u8; 6]>,
    /// Its address on that network (subelement 8, for TDLS): the surest way to tell it from the LAN list.
    pub local_ip: Option<Ipv4Addr>,
    /// Subelement 7: bit 0 UIBC (input back from the TV), 1 I2C, 2 preferred display mode, 3 standby and resume.
    pub ext: Option<u16>,
    /// Wi-Fi Display R2 (subelement 11): its R2 role, when it has one.
    pub r2: Option<Role>,
}

impl Info {
    /// Whether a stream can be sent to it: a source (another laptop, a phone) cannot take one.
    pub fn is_sink(&self) -> bool {
        self.role != Role::Source
    }

    pub fn uibc(&self) -> bool {
        self.ext.is_some_and(|e| e & 1 != 0)
    }
}

/// The subelements of a run, as (id, body); stops at the first that does not fit.
pub fn subelements(b: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut i = 0;
    std::iter::from_fn(move || {
        let h = b.get(i..i + 3)?;
        let len = u16::from_be_bytes([h[1], h[2]]) as usize;
        let body = b.get(i + 3..i + 3 + len)?;
        i += 3 + len;
        Some((h[0], body))
    })
}

/// The WFD payload inside a run of 802.11 IEs (`dd` vendor IEs; several are concatenated when long).
fn from_vendor_ies(b: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut any = false;
    while let Some(&[id, len]) = b.get(i..i + 2) {
        let body = b.get(i + 2..i + 2 + len as usize)?;
        if id == 0xdd && body.len() >= 4 && body[..4] == WFA_WFD {
            out.extend_from_slice(&body[4..]);
            any = true;
        }
        i += 2 + len as usize;
    }
    any.then_some(out)
}

/// Reads a WFD IE: a run of subelements, 802.11 vendor IEs carrying it, or the 6-byte device information body
/// alone. None without a readable device information subelement.
pub fn parse(b: &[u8]) -> Option<Info> {
    if b.first() == Some(&0xdd) {
        if let Some(run) = from_vendor_ies(b) {
            return parse(&run);
        }
    }
    let mut info = None;
    let (mut coupled, mut bssid, mut local_ip, mut ext, mut r2) = (None, None, None, None, None);
    for (id, body) in subelements(b) {
        match (id, body.len()) {
            (DEVICE_INFO, 6..) => info = Some(device_info(body)),
            (ASSOCIATED_BSSID, 6) => bssid = Some(mac(body)),
            (COUPLED_SINK, 1..) => {
                coupled = Some(Coupled {
                    status: body[0] & 0b11,
                    mac: (body.len() >= 7).then(|| mac(&body[1..7])),
                })
            }
            (EXTENDED_CAPABILITY, 2..) => ext = Some(u16::from_be_bytes([body[0], body[1]])),
            // Version 1, then IPv4.
            (LOCAL_IP, 5..) if body[0] == 1 => {
                local_ip = Some(Ipv4Addr::new(body[1], body[2], body[3], body[4]))
            }
            (R2_DEVICE_INFO, 2..) => {
                r2 = Some(Role::from_bits(u16::from_be_bytes([body[0], body[1]])))
            }
            _ => {}
        }
    }
    // wpa_cli's `wfd_dev_info=`: the body without its header (not a header with its body cut off).
    if info.is_none() && b.len() == 6 && b[..3] != [DEVICE_INFO, 0, 6] {
        info = Some(device_info(b));
    }
    let mut info = info?;
    (info.coupled, info.bssid, info.local_ip, info.ext, info.r2) =
        (coupled, bssid, local_ip, ext, r2);
    Some(info)
}

fn mac(b: &[u8]) -> [u8; 6] {
    let mut m = [0; 6];
    m.copy_from_slice(&b[..6]);
    m
}

fn device_info(body: &[u8]) -> Info {
    let bits = u16::from_be_bytes([body[0], body[1]]);
    let port = u16::from_be_bytes([body[2], body[3]]);
    Info {
        role: Role::from_bits(bits),
        available: (bits >> 4) & 0b11 == 0b01,
        rtsp_port: if port == 0 { RTSP_PORT } else { port },
        max_mbps: u16::from_be_bytes([body[4], body[5]]),
        hdcp: bits & (1 << 8) != 0,
        coupled_by_source: bits & (1 << 2) != 0,
        coupled_by_sink: bits & (1 << 3) != 0,
        prefers_tdls: bits & (1 << 7) != 0,
        coupled: None,
        bssid: None,
        local_ip: None,
        ext: None,
        r2: None,
    }
}

/// Our own WFD IE, as a source: available for a session, RTSP on `rtsp_port`, no HDCP, no coupled sink. What
/// NetworkManager's `wifi-p2p.wfd-ies` and wpa_supplicant's `WFDIEs` take.
pub fn source(rtsp_port: u16, max_mbps: u16) -> Vec<u8> {
    let bits: u16 = 0b01 << 4;
    let mut v = vec![DEVICE_INFO, 0, 6];
    v.extend_from_slice(&bits.to_be_bytes());
    v.extend_from_slice(&rtsp_port.to_be_bytes());
    v.extend_from_slice(&max_mbps.to_be_bytes());
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    /// Vectors from real devices, as other open Miracast sources recorded them: a Samsung TV (Tizen) available and
    /// while it asks, an LG webOS TV (dual-role), an Android phone (a source, with HDCP), and the source IEs that
    /// gnome-network-displays and wpa_cli users send.
    #[test]
    fn device_information_from_real_devices() {
        let samsung = parse(&hex("00000601111c440036")).unwrap();
        assert_eq!(
            (
                samsung.role,
                samsung.available,
                samsung.rtsp_port,
                samsung.max_mbps,
                samsung.hdcp
            ),
            (Role::PrimarySink, true, 7236, 54, true)
        );
        assert!(samsung.is_sink());
        // The same TV while its "Allow?" is on screen, and just after a session.
        let asking = parse(&hex("00000601011c440036")).unwrap();
        assert!(!asking.available && asking.is_sink());

        // wpa_cli prints the body alone.
        let lg = parse(&hex("01131c440032")).unwrap();
        assert_eq!((lg.role, lg.available, lg.max_mbps), (Role::Dual, true, 50));
        assert!(lg.is_sink());

        let phone = parse(&hex("00000601101c440032")).unwrap();
        assert_eq!((phone.role, phone.hdcp), (Role::Source, true));
        assert!(!phone.is_sink());

        let gnome = parse(&hex("00000600901c4400c8")).unwrap();
        assert_eq!(
            (
                gnome.role,
                gnome.available,
                gnome.prefers_tdls,
                gnome.max_mbps
            ),
            (Role::Source, true, true, 200)
        );
    }

    /// An association request captured over the air from an Android phone joining a TV's group: a P2P IE, the WFD
    /// IE and two other vendor IEs. Only the WFD one is read.
    #[test]
    fn the_wfd_ie_is_found_among_the_frame_s_ies() {
        let frame = hex(concat!(
            "dd32506f9a0902020027000d26004c50dd218bc40188000a0050f204000500101100114361737065722773205468696e6b506164",
            "dd0d506f9a0a00000601101c440032",
            "dd0b0000f022000104000000ed",
            "dd0b506f9a23000104010f010f"
        ));
        let i = parse(&frame).unwrap();
        assert_eq!((i.role, i.rtsp_port, i.max_mbps), (Role::Source, 7236, 50));
        // No WFD IE at all: a printer, a phone that is not casting.
        assert_eq!(parse(&hex("dd0b0000f022000104000000ed")), None);
    }

    #[test]
    fn the_other_subelements_are_read() {
        let mut b = hex("00000600111c440064"); // a sink, available, 100 Mbps
        b.extend(hex("010006020000000001")); // associated BSSID
        b.extend(hex("06000701020000000002")); // coupled: status 1 and a MAC
        b.extend(hex("0700020001")); // UIBC
        b.extend(hex("08000501c0a80115")); // 192.168.1.21
        b.extend(hex("0b00020001")); // R2: a primary sink
        b.extend(hex("63000101")); // an id from a later spec: skipped
        let i = parse(&b).unwrap();
        assert_eq!(i.bssid, Some([2, 0, 0, 0, 0, 1]));
        assert_eq!(
            i.coupled,
            Some(Coupled {
                status: 1,
                mac: Some([2, 0, 0, 0, 0, 2])
            })
        );
        assert!(i.uibc());
        assert_eq!(i.local_ip, Some(Ipv4Addr::new(192, 168, 1, 21)));
        assert_eq!(i.r2, Some(Role::PrimarySink));
    }

    #[test]
    fn broken_ies_are_none_not_a_panic() {
        for b in [
            vec![],
            hex("000006"),
            hex("000006051c44"), // a body cut short, seen in the wild
            hex("00ffff0011"),
            hex("dd05506f9a0a00"),
            hex("dd"),
        ] {
            assert_eq!(parse(&b), None, "{b:02x?}");
        }
        // A port of 0 means the default.
        assert_eq!(
            parse(&hex("00000600110000000a")).unwrap().rtsp_port,
            RTSP_PORT
        );
    }

    #[test]
    fn ours_says_source_available_and_reads_back() {
        let ours = source(7236, 200);
        assert_eq!(ours, hex("00000600101c4400c8"));
        let back = parse(&ours).unwrap();
        assert_eq!(
            (back.role, back.available, back.rtsp_port, back.hdcp),
            (Role::Source, true, 7236, false)
        );
        assert_eq!(parse(&source(17236, 50)).unwrap().rtsp_port, 17236);
    }
}
