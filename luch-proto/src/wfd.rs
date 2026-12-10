//! Wi-Fi Display information elements (Wi-Fi Display spec, "WFD IE"): what a Miracast device says about itself in
//! its Wi-Fi Direct frames, and what we say. The payload is a run of subelements, each an id, a 16-bit length and a
//! body; NetworkManager (`WfdIEs`, `wifi-p2p.wfd-ies`) and wpa_supplicant (`WFDIEs`, a peer's `IEs`) pass exactly
//! that run. Over the air it sits in a vendor IE (`dd`, length, `50 6f 9a 0a`), and `wpa_cli` prints the device
//! information body alone: `parse` takes all three.
//!
//! Around it, what a sender reads from the other IEs of a Wi-Fi Direct frame (`read`): the SSID of a group owner's
//! beacon (`DIRECT-…`), the P2P IE's device address and whether it owns a group, the WSC IE's device category and
//! name, and an MS-MICE sink's host name and addresses in its WSC vendor extension (`mice`). And which peers a
//! picker lists (`listing`): sinks, and "possible screens" that answered without a WFD IE.

use std::net::{IpAddr, Ipv4Addr};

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
        // A truncated element ends the run; what came before it stands (as `elements` reads it).
        let Some(body) = b.get(i + 2..i + 2 + len as usize) else {
            break;
        };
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
    // A vendor element's own header (`dd..`) is none: 0xdd would set the bitmap's reserved bits.
    if info.is_none() && b.len() == 6 && b[..3] != [DEVICE_INFO, 0, 6] && b[0] != 0xdd {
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

/// The Wi-Fi Alliance's P2P IE (`dd`, length, `50 6f 9a 09`) and the WSC IE (`00 50 f2 04`).
const WFA_P2P: [u8; 4] = [0x50, 0x6f, 0x9a, 0x09];
const WSC: [u8; 4] = [0x00, 0x50, 0xf2, 0x04];
/// Microsoft's vendor id in a WSC vendor extension (MS-MICE 2.2.8).
pub const MICE_VENDOR: [u8; 3] = [0x00, 0x01, 0x37];

/// WSC device categories (Wi-Fi Simple Configuration, primary device type).
pub const CATEGORY_COMPUTER: u16 = 1;
pub const CATEGORY_PRINTER: u16 = 3;
pub const CATEGORY_DISPLAY: u16 = 7;
pub const CATEGORY_MULTIMEDIA: u16 = 8;
pub const CATEGORY_TELEPHONE: u16 = 10;

/// An MS-MICE sink's own words in its WSC vendor extension: where to reach it on the LAN instead of over a group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mice {
    /// Its host name, not fully qualified (MS-MICE 2.2.8.2); one with a dot must not be used.
    pub host: String,
    /// Its addresses (2.2.8.5), as its mDNS responder would give them.
    pub ips: Vec<IpAddr>,
}

/// What a frame's IEs say (a beacon, a probe response, or the IEs a peer object keeps).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ies {
    pub ssid: Option<Vec<u8>>,
    /// The P2P IE was there.
    pub p2p: bool,
    /// The P2P device address (P2P Device ID or Device Info attribute).
    pub device: Option<[u8; 6]>,
    /// It owns a group now (the P2P Capability attribute's group owner bit): it is joined, not negotiated with.
    pub group_owner: bool,
    pub wfd: Option<Info>,
    /// The WSC primary device type's category.
    pub category: Option<u16>,
    /// The name it gives (WSC Device Name, or the P2P Device Info's).
    pub name: Option<String>,
    pub mice: Option<Mice>,
}

impl Ies {
    /// A Wi-Fi Direct group owner's beacon of a Miracast sink: SSID `DIRECT-…`, a P2P IE and a sink's WFD IE.
    pub fn go_sink(&self) -> bool {
        self.ssid
            .as_deref()
            .is_some_and(|s| s.starts_with(b"DIRECT-"))
            && self.p2p
            && self.wfd.as_ref().is_some_and(Info::is_sink)
    }
}

/// Reads a run of 802.11 IEs.
pub fn read(ies: &[u8]) -> Ies {
    let mut out = Ies::default();
    let (mut p2p, mut wsc) = (Vec::new(), Vec::new());
    for (id, body) in elements(ies) {
        match id {
            0 if out.ssid.is_none() => out.ssid = Some(body.to_vec()),
            0xdd if body.len() >= 4 && body[..4] == WFA_P2P => {
                out.p2p = true;
                p2p.extend_from_slice(&body[4..]);
            }
            0xdd if body.len() >= 4 && body[..4] == WSC => wsc.extend_from_slice(&body[4..]),
            _ => {}
        }
    }
    out.wfd = from_vendor_ies(ies).and_then(|run| parse(&run));
    let mut p2p_name = None;
    // P2P attributes: an id, a little-endian length, the body.
    let mut i = 0;
    while let Some(h) = p2p.get(i..i + 3) {
        let len = u16::from_le_bytes([h[1], h[2]]) as usize;
        let Some(body) = p2p.get(i + 3..i + 3 + len) else {
            break;
        };
        match (h[0], body.len()) {
            (P2P_CAPABILITY, 2..) => out.group_owner = body[1] & 1 != 0,
            (P2P_DEVICE_ID, 6..) => out.device = Some(mac(body)),
            (P2P_DEVICE_INFO, 17..) => {
                out.device = Some(mac(body));
                out.category = Some(u16::from_be_bytes([body[8], body[9]]));
                let names = 17 + 8 * body[16] as usize;
                p2p_name = body
                    .get(names..)
                    .and_then(|t| wsc_attrs(t).find(|(id, _)| *id == WSC_NAME))
                    .map(|(_, n)| String::from_utf8_lossy(n).into_owned());
            }
            _ => {}
        }
        i += 3 + len;
    }
    for (id, body) in wsc_attrs(&wsc) {
        match (id, body.len()) {
            (WSC_PRIMARY_TYPE, 8..) => out.category = Some(u16::from_be_bytes([body[0], body[1]])),
            (WSC_NAME, _) => out.name = Some(String::from_utf8_lossy(body).into_owned()),
            (WSC_VENDOR_EXTENSION, _) if out.mice.is_none() => out.mice = mice(body),
            _ => {}
        }
    }
    out.name = out.name.or(p2p_name).filter(|n| !n.is_empty());
    out
}

/// P2P attribute ids (Wi-Fi P2P spec table 6) and WSC attribute types.
const P2P_CAPABILITY: u8 = 2;
const P2P_DEVICE_ID: u8 = 3;
const P2P_DEVICE_INFO: u8 = 13;
const WSC_NAME: u16 = 0x1011;
const WSC_VENDOR_EXTENSION: u16 = 0x1049;
const WSC_PRIMARY_TYPE: u16 = 0x1054;
/// MS-MICE's attributes in its vendor extension.
const MICE_HOST_NAME: u16 = 0x2002;
const MICE_IP_ADDRESS: u16 = 0x2005;

/// 802.11 elements: an id, a length byte, the body; stops at the first that does not fit.
fn elements(b: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut i = 0;
    std::iter::from_fn(move || {
        let &[id, len] = b.get(i..i + 2)? else {
            return None;
        };
        let body = b.get(i + 2..i + 2 + len as usize)?;
        i += 2 + len as usize;
        Some((id, body))
    })
}

/// WSC-style attributes (MS-MICE's too): a big-endian type and length, the body.
fn wsc_attrs(b: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    let mut i = 0;
    std::iter::from_fn(move || {
        let h = b.get(i..i + 4)?;
        let len = u16::from_be_bytes([h[2], h[3]]) as usize;
        let body = b.get(i + 4..i + 4 + len)?;
        i += 4 + len;
        Some((u16::from_be_bytes([h[0], h[1]]), body))
    })
}

/// An MS-MICE sink's details from one WSC vendor extension body (its vendor id first), None for another vendor's.
pub fn mice(vendor_ext: &[u8]) -> Option<Mice> {
    let attrs = vendor_ext.strip_prefix(&MICE_VENDOR[..])?;
    let (mut host, mut ips) = (None, Vec::new());
    let mut end = 0;
    for (id, body) in wsc_attrs(attrs) {
        end += 4 + body.len();
        let text = std::str::from_utf8(body).ok();
        match id {
            MICE_HOST_NAME => host = text.map(str::to_string),
            MICE_IP_ADDRESS => ips.extend(text.and_then(|t| t.parse::<IpAddr>().ok())),
            _ => {}
        }
    }
    // Cut short: not to be trusted. A dotted (qualified) name must not be used.
    if end != attrs.len() {
        return None;
    }
    let host = host.filter(|h| !h.is_empty() && !h.contains('.'))?;
    Some(Mice { host, ips })
}

/// How a picker lists a Wi-Fi Direct peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listing {
    /// Its WFD IE says sink: a Miracast screen.
    Sink,
    /// No WFD IE, but it may be a screen that answers only sources that send theirs (the Wi-Fi Display spec lets a
    /// sink leave its IE out of a probe response to a probe without one): listed apart, marked, and connected to
    /// all the same.
    Possible,
    /// A source (a phone, a laptop), or plainly not a screen (a printer, a phone by its category).
    No,
}

/// Which peers a picker shows: by the WFD IE when there is one; without it, by the WSC category when known (a
/// display or a multimedia device), else by what its name and maker say (printers are many and never screens).
pub fn listing(wfd: Option<&Info>, category: Option<u16>, name: &str, maker: &str) -> Listing {
    if let Some(w) = wfd {
        return if w.is_sink() {
            Listing::Sink
        } else {
            Listing::No
        };
    }
    match category {
        Some(CATEGORY_DISPLAY | CATEGORY_MULTIMEDIA) => Listing::Possible,
        Some(_) => Listing::No,
        None if printer(name) || printer(maker) => Listing::No,
        None => Listing::Possible,
    }
}

/// A printer by its words: "print" anywhere, or a printer maker's or line's name as a word of its own.
fn printer(s: &str) -> bool {
    const MAKERS: [&str; 11] = [
        "hp",
        "epson",
        "canon",
        "brother",
        "xerox",
        "kyocera",
        "ricoh",
        "lexmark",
        "officejet",
        "laserjet",
        "deskjet",
    ];
    let s = s.to_ascii_lowercase();
    s.contains("print")
        || s.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| MAKERS.contains(&w))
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

    /// A Roku-like TV's group owner beacon: SSID, a P2P IE (capability with the group owner bit, device id), its
    /// WFD IE in two fragments, a WSC IE with the display category and a name.
    #[test]
    fn a_group_owner_s_beacon_is_read() {
        let beacon = hex(concat!(
            "0012",
            "4449524543542d726f6b752d4c6976696e67", // SSID DIRECT-roku-Living
            "0301",
            "06", // DS parameter set: channel 6
            "dd12506f9a09",
            "020200",
            "2b01",
            "030600",
            "020000000022", // P2P: capability (GO), device id
            "dd09506f9a0a",
            "0000060111", // WFD, first fragment
            "dd08506f9a0a",
            "1c440032", // the rest
            "dd230050f204",
            "104a000110",
            "10540008",
            "0007",
            "0050f204",
            "0001",
            "1011000a",
            "526f6b75204c6976696e"
        ));
        let i = read(&beacon);
        assert_eq!(i.ssid.as_deref(), Some(&b"DIRECT-roku-Living"[..]));
        assert!(i.p2p && i.group_owner);
        assert_eq!(i.device, Some([2, 0, 0, 0, 0, 0x22]));
        let w = i.wfd.as_ref().unwrap();
        assert_eq!(
            (w.role, w.available, w.rtsp_port, w.max_mbps),
            (Role::PrimarySink, true, 7236, 50)
        );
        assert_eq!(
            (i.category, i.name.as_deref()),
            (Some(CATEGORY_DISPLAY), Some("Roku Livin"))
        );
        assert!(i.go_sink());
        // An access point that is no group owner, and a printer's group: not Miracast screens.
        assert!(!read(&hex("00044c756368dd0d506f9a0a00000601111c440032")).go_sink());
        assert!(!read(&hex(
            "00124449524543542d48502d4c617365724a6574dd09506f9a090202002b01"
        ))
        .go_sink());
        // Truncated or broken: read as far as it goes, never a panic.
        for b in [
            hex("dd"),
            hex("00ff41"),
            hex("dd04506f9a09"),
            hex("dd0a506f9a0902ff00"),
        ] {
            let _ = read(&b);
        }
    }

    /// A probe response's P2P Device Info (address, config methods, the primary device type, no secondary ones,
    /// the WSC-style device name) and an MS-MICE vendor extension in its WSC IE.
    #[test]
    fn a_probe_response_names_the_device_and_its_mice_address() {
        let mut p2p = hex("0d1e00");
        p2p.extend(hex("020000000081")); // device address
        p2p.extend(hex("0188")); // config methods
        p2p.extend(hex("00070050f2040001")); // display
        p2p.extend(hex("00")); // no secondary types
        p2p.extend(hex("10110009")); // name, 9 bytes
        p2p.extend(b"Office TV");
        let mut frame = vec![0xdd, (p2p.len() + 4) as u8];
        frame.extend(WFA_P2P);
        frame.extend(&p2p);
        let mut ext = MICE_VENDOR.to_vec();
        ext.extend(hex("20020008")); // host name
        ext.extend(b"OFFICETV");
        ext.extend(hex("2005000c")); // an IPv4 address as text
        ext.extend(b"192.168.1.60");
        ext.extend(hex("20050007"));
        ext.extend(b"fe80::1");
        let mut wsc = WSC.to_vec();
        wsc.extend(hex("1049"));
        wsc.extend((ext.len() as u16).to_be_bytes());
        wsc.extend(&ext);
        frame.push(0xdd);
        frame.push(wsc.len() as u8);
        frame.extend(&wsc);
        let i = read(&frame);
        assert_eq!(i.device, Some([2, 0, 0, 0, 0, 0x81]));
        assert_eq!(
            (i.category, i.name.as_deref()),
            (Some(CATEGORY_DISPLAY), Some("Office TV"))
        );
        assert!(!i.group_owner && i.wfd.is_none());
        let m = i.mice.unwrap();
        assert_eq!(m.host, "OFFICETV");
        assert_eq!(
            m.ips,
            vec![
                "192.168.1.60".parse::<IpAddr>().unwrap(),
                "fe80::1".parse().unwrap()
            ]
        );
        // wpa_supplicant's peer property `VendorExtension` holds the extension body alone.
        assert_eq!(mice(&ext).unwrap().host, "OFFICETV");
        // Another vendor's extension, a MICE one without the host name it must have, one cut short.
        assert_eq!(mice(&hex("00372a000120")), None);
        assert_eq!(mice(&hex("000137200500073139322e312e31")), None);
        assert_eq!(mice(&hex("0001372002ff")), None);
        // A host name with a dot must not be used (MS-MICE 2.2.8.2).
        let mut dotted = MICE_VENDOR.to_vec();
        dotted.extend(hex("20020005"));
        dotted.extend(b"tv.lan");
        assert_eq!(mice(&dotted[..dotted.len() - 1]), None, "cut short");
        dotted = MICE_VENDOR.to_vec();
        dotted.extend(hex("20020006"));
        dotted.extend(b"tv.lan");
        assert_eq!(mice(&dotted), None);
    }

    #[test]
    fn a_picker_lists_sinks_and_possible_screens_never_sources_or_printers() {
        let sink = parse(&hex("00000601111c440036")).unwrap();
        let phone = parse(&hex("00000601101c440032")).unwrap();
        assert_eq!(
            listing(Some(&sink), None, "[TV] Samsung", "Samsung"),
            Listing::Sink
        );
        // A sink says so even with a category that says otherwise (a PC with Wireless Display).
        assert_eq!(
            listing(Some(&sink), Some(CATEGORY_COMPUTER), "Desktop", ""),
            Listing::Sink
        );
        assert_eq!(
            listing(Some(&phone), Some(CATEGORY_TELEPHONE), "Phone", ""),
            Listing::No
        );
        // No WFD IE: the category decides when there is one.
        assert_eq!(
            listing(None, Some(CATEGORY_DISPLAY), "[TV] Samsung", ""),
            Listing::Possible
        );
        assert_eq!(
            listing(None, Some(CATEGORY_MULTIMEDIA), "Living room", ""),
            Listing::Possible
        );
        assert_eq!(
            listing(None, Some(CATEGORY_PRINTER), "Office", ""),
            Listing::No
        );
        assert_eq!(
            listing(None, Some(CATEGORY_TELEPHONE), "Pixel", "Google"),
            Listing::No
        );
        // NetworkManager gives no category: a printer is told by its name or maker, the rest may be screens.
        assert_eq!(
            listing(None, None, "[TV] Samsung 7 Series", "Samsung"),
            Listing::Possible
        );
        assert_eq!(
            listing(None, None, "DIRECT-6B-HP OfficeJet 8010", ""),
            Listing::No
        );
        assert_eq!(listing(None, None, "Office", "EPSON"), Listing::No);
        assert_eq!(listing(None, None, "Printer", "Acme"), Listing::No);
    }

    #[test]
    fn a_vendor_header_alone_is_no_ie_and_a_truncated_element_after_one_keeps_it() {
        assert_eq!(parse(&hex("dd04506f9a09")), None);
        let mut run = hex("dd0d506f9a0a00000601111c440032");
        run.extend(hex("dd10506f9a09")); // says 16 bytes, has 4
        let i = parse(&run).expect("the WFD IE before the cut");
        assert_eq!(i.rtsp_port, 7236);
    }
}
