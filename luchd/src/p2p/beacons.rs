//! Miracast TVs found without a search: a TV that keeps a Wi-Fi Direct group of its own (a Roku) sends beacons as
//! `DIRECT-…`, with its P2P IE and its WFD IE. The kernel keeps what the Wi-Fi's last scans heard, and reading that
//! (nl80211 `GET_SCAN`, a dump) needs no root, unlike starting a scan. Samsung and LG TVs wait in listen and send no
//! beacons: only a search finds those.

use std::time::Duration;

use super::{wfd, Sink, HEARD_BEACON};

/// One BSS of the kernel's scan results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bss {
    pub bssid: [u8; 6],
    pub freq: u32,
    /// dBm × 100.
    pub signal_mbm: Option<i32>,
    /// What its last probe response said, else its beacon.
    pub ies: Vec<u8>,
    /// How long ago it was last heard.
    pub age: Option<Duration>,
}

/// A beacon heard longer ago than this is from a group that may be gone.
const STALE: Duration = Duration::from_secs(60);

/// The Miracast sinks among the scan results: group owners' beacons with a sink's WFD IE.
pub fn sinks(all: &[Bss]) -> Vec<Sink> {
    all.iter()
        .filter(|b| b.age.is_none_or(|a| a < STALE))
        .filter_map(|b| {
            let i = wfd::read(&b.ies);
            if !i.go_sink() {
                return None;
            }
            let addr = bus_mac(i.device.unwrap_or(b.bssid));
            let ssid = String::from_utf8_lossy(i.ssid.as_deref().unwrap_or_default()).into_owned();
            Some(Sink {
                name: i.name.clone().unwrap_or(ssid),
                addr,
                model: String::new(),
                wfd: i.wfd.clone()?,
                // It runs its group: joined, not negotiated with.
                owner: true,
                signal: b
                    .signal_mbm
                    .map(|m| (2 * (m / 100 + 100)).clamp(0, 100) as u8),
                path: String::new(),
                possible: false,
                heard: HEARD_BEACON,
                mice: i.mice.clone(),
            })
        })
        .collect()
}

fn bus_mac(m: [u8; 6]) -> String {
    super::bus::mac(&m).unwrap_or_default()
}

// ---------- nl80211 over generic netlink ----------

const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NLM_F_REQUEST: u16 = 1;
const NLM_F_DUMP: u16 = 0x300;
const GENL_ID_CTRL: u16 = 16;
const CTRL_CMD_GETFAMILY: u8 = 3;
const CTRL_ATTR_FAMILY_ID: u16 = 1;
const CTRL_ATTR_FAMILY_NAME: u16 = 2;
const NL80211_CMD_GET_SCAN: u8 = 32;
const NL80211_ATTR_IFINDEX: u16 = 3;
const NL80211_ATTR_BSS: u16 = 47;
const NL80211_BSS_BSSID: u16 = 1;
const NL80211_BSS_FREQUENCY: u16 = 2;
const NL80211_BSS_INFORMATION_ELEMENTS: u16 = 6;
const NL80211_BSS_SIGNAL_MBM: u16 = 7;
const NL80211_BSS_SEEN_MS_AGO: u16 = 10;
const NL80211_BSS_BEACON_IES: u16 = 11;

/// Netlink attributes: a length (with the 4-byte header), a type (nested and byte-order bits masked), the body,
/// padded to 4.
fn attrs(b: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    let mut i = 0;
    std::iter::from_fn(move || {
        let h = b.get(i..i + 4)?;
        let len = u16::from_ne_bytes([h[0], h[1]]) as usize;
        let kind = u16::from_ne_bytes([h[2], h[3]]) & 0x3fff;
        let body = b.get(i + 4..i + len.max(4))?;
        i += (len.max(4) + 3) & !3;
        Some((kind, body))
    })
}

fn attr(kind: u16, body: &[u8]) -> Vec<u8> {
    let mut v = ((4 + body.len()) as u16).to_ne_bytes().to_vec();
    v.extend(kind.to_ne_bytes());
    v.extend(body);
    while !v.len().is_multiple_of(4) {
        v.push(0);
    }
    v
}

/// A generic netlink request: the netlink header, the generic one (`cmd`, version 1), the attributes.
fn request(family: u16, flags: u16, seq: u32, cmd: u8, body: &[u8]) -> Vec<u8> {
    let len = (16 + 4 + body.len()) as u32;
    let mut v = len.to_ne_bytes().to_vec();
    v.extend(family.to_ne_bytes());
    v.extend((NLM_F_REQUEST | flags).to_ne_bytes());
    v.extend(seq.to_ne_bytes());
    v.extend(0u32.to_ne_bytes());
    v.extend([cmd, 1, 0, 0]);
    v.extend(body);
    v
}

/// The messages in what one read gave: (type, the generic payload's attributes), and whether the dump is done.
/// Err for a netlink error.
/// Each message's type and body, and whether the dump ended (NLMSG_DONE).
type Messages<'a> = (Vec<(u16, &'a [u8])>, bool);

fn messages(buf: &[u8]) -> Result<Messages<'_>, String> {
    let (mut out, mut done, mut i) = (Vec::new(), false, 0);
    while let Some(h) = buf.get(i..i + 16) {
        let len = u32::from_ne_bytes([h[0], h[1], h[2], h[3]]) as usize;
        let kind = u16::from_ne_bytes([h[4], h[5]]);
        let Some(m) = buf.get(i + 16..i + len.max(16)) else {
            break;
        };
        match kind {
            NLMSG_DONE => done = true,
            NLMSG_ERROR => {
                let code = m
                    .get(..4)
                    .map(|c| i32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
                    .unwrap_or(0);
                if code != 0 {
                    return Err(format!(
                        "nl80211: {}",
                        std::io::Error::from_raw_os_error(-code)
                    ));
                }
                done = true;
            }
            _ => out.push((kind, m.get(4..).unwrap_or_default())),
        }
        i += (len.max(16) + 3) & !3;
    }
    Ok((out, done))
}

/// The BSSs in a GET_SCAN dump's messages.
pub fn parse_dump(buf: &[u8]) -> Result<(Vec<Bss>, bool), String> {
    let (msgs, done) = messages(buf)?;
    let mut out = Vec::new();
    for (_, payload) in msgs {
        for (k, bss) in attrs(payload) {
            if k != NL80211_ATTR_BSS {
                continue;
            }
            let mut b = Bss {
                bssid: [0; 6],
                freq: 0,
                signal_mbm: None,
                ies: Vec::new(),
                age: None,
            };
            let mut beacon = Vec::new();
            for (k, v) in attrs(bss) {
                match (k, v.len()) {
                    (NL80211_BSS_BSSID, 6) => b.bssid.copy_from_slice(v),
                    (NL80211_BSS_FREQUENCY, 4) => {
                        b.freq = u32::from_ne_bytes([v[0], v[1], v[2], v[3]])
                    }
                    (NL80211_BSS_SIGNAL_MBM, 4) => {
                        b.signal_mbm = Some(i32::from_ne_bytes([v[0], v[1], v[2], v[3]]))
                    }
                    (NL80211_BSS_SEEN_MS_AGO, 4) => {
                        b.age = Some(Duration::from_millis(
                            u32::from_ne_bytes([v[0], v[1], v[2], v[3]]).into(),
                        ))
                    }
                    (NL80211_BSS_INFORMATION_ELEMENTS, _) => b.ies = v.to_vec(),
                    (NL80211_BSS_BEACON_IES, _) => beacon = v.to_vec(),
                    _ => {}
                }
            }
            if b.ies.is_empty() {
                b.ies = beacon;
            }
            out.push(b);
        }
    }
    Ok((out, done))
}

/// The Wi-Fi interface's scan results, as the kernel keeps them (no root, no scan started).
#[cfg(target_os = "linux")]
pub fn read(ifname: &str) -> Result<Vec<Bss>, String> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let index = std::ffi::CString::new(ifname)
        .ok()
        .map(|n| unsafe { libc::if_nametoindex(n.as_ptr()) })
        .filter(|i| *i != 0)
        .ok_or_else(|| format!("no interface {ifname}"))?;
    let fd = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC,
            libc::NETLINK_GENERIC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let tv = libc::timeval {
        tv_sec: 2,
        tv_usec: 0,
    };
    unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            &tv as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::timeval>() as u32,
        );
    }
    let send = |m: &[u8]| -> Result<(), String> {
        let n = unsafe { libc::send(fd.as_raw_fd(), m.as_ptr() as *const _, m.len(), 0) };
        (n == m.len() as isize)
            .then_some(())
            .ok_or_else(|| std::io::Error::last_os_error().to_string())
    };
    let mut buf = vec![0u8; 65536];
    let mut recv = || -> Result<Vec<u8>, String> {
        let n = unsafe { libc::recv(fd.as_raw_fd(), buf.as_mut_ptr() as *mut _, buf.len(), 0) };
        if n < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(buf[..n as usize].to_vec())
    };
    send(&request(
        GENL_ID_CTRL,
        0,
        1,
        CTRL_CMD_GETFAMILY,
        &attr(CTRL_ATTR_FAMILY_NAME, b"nl80211\0"),
    ))?;
    let reply = recv()?;
    let family = messages(&reply)?
        .0
        .iter()
        .flat_map(|(_, p)| attrs(p))
        .find(|(k, v)| *k == CTRL_ATTR_FAMILY_ID && v.len() >= 2)
        .map(|(_, v)| u16::from_ne_bytes([v[0], v[1]]))
        .ok_or("no nl80211 in this kernel")?;
    send(&request(
        family,
        NLM_F_DUMP,
        2,
        NL80211_CMD_GET_SCAN,
        &attr(NL80211_ATTR_IFINDEX, &index.to_ne_bytes()),
    ))?;
    let mut all = Vec::new();
    loop {
        let (bss, done) = parse_dump(&recv()?)?;
        all.extend(bss);
        if done {
            return Ok(all);
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub fn read(_ifname: &str) -> Result<Vec<Bss>, String> {
    Err("nl80211 is Linux's".into())
}

/// The sinks a Wi-Fi interface's scan results show, or none.
pub async fn heard(ifname: String) -> Vec<Sink> {
    tokio::task::spawn_blocking(move || read(&ifname))
        .await
        .ok()
        .and_then(Result::ok)
        .map(|b| sinks(&b))
        .unwrap_or_default()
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

    /// A GET_SCAN reply as the kernel sends it: one message per BSS (generic header, the interface, the BSS nested),
    /// then DONE.
    /// A BSS for `dump`: its address, frequency, signal (mBm), IEs and age (ms).
    type Heard<'a> = (&'a [u8; 6], u32, i32, &'a [u8], u32);

    fn dump(bsss: &[Heard]) -> Vec<u8> {
        let mut out = Vec::new();
        for (bssid, freq, mbm, ies, ago) in bsss {
            let mut nested = attr(NL80211_BSS_BSSID, &bssid[..]);
            nested.extend(attr(NL80211_BSS_FREQUENCY, &freq.to_ne_bytes()));
            nested.extend(attr(NL80211_BSS_SIGNAL_MBM, &mbm.to_ne_bytes()));
            nested.extend(attr(NL80211_BSS_SEEN_MS_AGO, &ago.to_ne_bytes()));
            // A beacon only (no probe response heard).
            nested.extend(attr(NL80211_BSS_BEACON_IES, ies));
            let mut body = attr(NL80211_ATTR_IFINDEX, &3u32.to_ne_bytes());
            body.extend(attr(NL80211_ATTR_BSS | 0x8000, &nested));
            out.extend(request(30, NLM_F_DUMP, 2, 34, &body));
        }
        let mut done = 20u32.to_ne_bytes().to_vec();
        done.extend(NLMSG_DONE.to_ne_bytes());
        done.extend([0; 14]);
        out.extend(done);
        out
    }

    /// The beacon of luch-proto's wfd tests: a Roku-like TV's group, DIRECT-roku-Living on channel 6.
    fn roku() -> Vec<u8> {
        hex(concat!(
            "00124449524543542d726f6b752d4c6976696e67",
            "dd12506f9a090202002b01030600020000000022",
            "dd0d506f9a0a00000601111c440032",
            "dd230050f204104a000110105400080007",
            "0050f20400011011000a526f6b75204c6976696e"
        ))
    }

    #[test]
    fn a_group_owner_s_beacon_in_the_scan_dump_is_a_sink_to_join() {
        let ap = hex("0004486f6d65dd0d506f9a0a00000601111c440032"); // "Home": not a group, WFD IE or not
        let printer = hex("00124449524543542d48502d4c617365724a6574dd09506f9a090202002b01");
        let old = roku();
        let d = dump(&[
            (&[0x02, 0, 0, 0, 0, 0x22], 2437, -5500, &roku(), 800),
            (&[0x10, 0, 0, 0, 0, 0x01], 5180, -4000, &ap, 100),
            (&[0x02, 0, 0, 0, 0, 0x33], 2412, -7000, &printer, 100),
            // The same TV's beacon from long ago: its group may be gone.
            (&[0x02, 0, 0, 0, 0, 0x44], 2462, -6000, &old, 120_000),
        ]);
        let (bss, done) = parse_dump(&d).unwrap();
        assert!(done);
        assert_eq!(bss.len(), 4);
        assert_eq!((bss[0].freq, bss[0].signal_mbm), (2437, Some(-5500)));
        assert_eq!(bss[0].age, Some(Duration::from_millis(800)));
        let sinks = sinks(&bss);
        assert_eq!(sinks.len(), 1, "{sinks:?}");
        let s = &sinks[0];
        assert_eq!(
            (
                s.addr.as_str(),
                s.name.as_str(),
                s.owner,
                s.heard,
                s.possible
            ),
            ("02:00:00:00:00:22", "Roku Livin", true, HEARD_BEACON, false)
        );
        assert_eq!((s.wfd.rtsp_port, s.signal), (7236, Some(90)));
        // A dump cut in the middle, or a netlink error, is not a panic.
        assert!(parse_dump(&d[..d.len() / 2]).is_ok());
        let mut err = 36u32.to_ne_bytes().to_vec();
        err.extend(NLMSG_ERROR.to_ne_bytes());
        err.extend([0; 10]);
        err.extend((-1i32).to_ne_bytes());
        err.extend([0; 16]);
        assert!(parse_dump(&err).unwrap_err().contains("nl80211"));
    }
}
