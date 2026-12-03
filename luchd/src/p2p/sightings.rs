//! Miracast sinks heard lately, as rows of the device list (`Devices`, kind "miracast"). A TV that is also on the
//! LAN (found by mDNS, SSDP, Cast, MS-MICE) is one row, not two: its Wi-Fi Direct row takes the LAN row's address
//! when it can be told to be the same TV. By the address its WFD IE gives (subelement 8), by its MAC (a Wi-Fi Direct
//! device address is mostly the Wi-Fi MAC with the "locally administered" bit set), or by an exact, unique name.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use super::Sink;
use crate::tv::{Entry, Kind};

/// A search runs only when asked; a sink stays listed for a while after.
const FORGET_AFTER: Duration = Duration::from_secs(300);

static SEEN: Mutex<Option<HashMap<String, (Sink, Instant)>>> = Mutex::new(None);

pub fn note(sinks: &[Sink]) {
    let mut g = SEEN.lock().unwrap();
    let seen = g.get_or_insert_with(HashMap::new);
    for s in sinks {
        seen.insert(s.addr.clone(), (s.clone(), Instant::now()));
    }
    seen.retain(|_, (_, t)| t.elapsed() < FORGET_AFTER);
}

pub fn fresh() -> Vec<Sink> {
    let g = SEEN.lock().unwrap();
    let mut v: Vec<Sink> = g
        .iter()
        .flat_map(|m| m.values())
        .filter(|(_, t)| t.elapsed() < FORGET_AFTER)
        .map(|(s, _)| s.clone())
        .collect();
    v.sort_by(|a, b| (&a.name, &a.addr).cmp(&(&b.name, &b.addr)));
    v
}

/// The sink a row id names.
pub fn by_id(id: &str) -> Option<Sink> {
    let addr = id.strip_prefix("miracast:")?;
    fresh().into_iter().find(|s| s.addr == addr)
}

/// The rows of the sinks heard lately, placed next to the LAN's (`lan`), reading the neighbour table.
pub fn entries(lan: &[Entry]) -> Vec<Entry> {
    let arp = std::fs::read_to_string("/proc/net/arp").unwrap_or_default();
    place(&fresh(), lan, &arp)
}

/// Whether two MACs belong to one device: equal, or equal but for the locally administered bit.
fn same_device(p2p: &str, lan: &str) -> bool {
    let bytes = |m: &str| -> Option<Vec<u8>> {
        m.split(':')
            .map(|x| u8::from_str_radix(x, 16).ok())
            .collect()
    };
    match (bytes(p2p), bytes(lan)) {
        (Some(a), Some(b)) if a.len() == 6 && b.len() == 6 => {
            a[1..] == b[1..] && (a[0] | 2) == (b[0] | 2)
        }
        _ => false,
    }
}

/// Each sink as a row: at the address of the LAN row that is the same TV, else at "p2p:<its address>" (a row of
/// its own).
pub fn place(sinks: &[Sink], lan: &[Entry], arp: &str) -> Vec<Entry> {
    let lan: Vec<&Entry> = lan.iter().filter(|e| e.kind != Kind::Miracast).collect();
    let macs: Vec<(String, String)> = super::arp(arp)
        .into_iter()
        .map(|(ip, mac, _)| (ip.to_string(), mac))
        .collect();
    sinks
        .iter()
        .map(|s| {
            let by_ip = s
                .wfd
                .local_ip
                .map(|ip| ip.to_string())
                .filter(|ip| lan.iter().any(|e| &e.address == ip));
            let by_mac = || {
                lan.iter().find(|e| {
                    macs.iter()
                        .any(|(ip, mac)| *ip == e.address && same_device(&s.addr, mac))
                })
            };
            let by_name = || {
                let named: Vec<&&Entry> = lan
                    .iter()
                    .filter(|e| e.name.eq_ignore_ascii_case(&s.name))
                    .collect();
                (named.len() == 1).then(|| named[0])
            };
            let address = by_ip
                .or_else(|| by_mac().map(|e| e.address.clone()))
                .or_else(|| by_name().map(|e| e.address.clone()))
                .unwrap_or_else(|| format!("p2p:{}", s.addr));
            Entry {
                kind: Kind::Miracast,
                id: format!("miracast:{}", s.addr),
                name: s.name.clone(),
                model: s.model.clone(),
                address,
                ifname: String::new(),
                port: s.wfd.rtsp_port,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{p2p::wfd, tv};

    fn sink(addr: &str, name: &str, ie: &[u8]) -> Sink {
        Sink {
            addr: addr.into(),
            name: name.into(),
            model: String::new(),
            wfd: wfd::parse(ie).unwrap(),
            owner: false,
            signal: None,
            path: String::new(),
        }
    }

    fn lan(kind: Kind, id: &str, name: &str, address: &str) -> Entry {
        Entry {
            kind,
            id: id.into(),
            name: name.into(),
            model: String::new(),
            address: address.into(),
            ifname: "wlan0".into(),
            port: 0,
        }
    }

    const SINK_IE: [u8; 9] = [0, 0, 6, 0x01, 0x11, 0x1c, 0x44, 0, 0x36];

    #[test]
    fn a_tv_on_the_lan_too_is_one_row() {
        let arp = "IP address       HW type     Flags       HW address            Mask     Device
192.168.1.21     0x1         0x2         a8:23:fe:00:00:21     *        wlan0
192.168.1.30     0x1         0x2         10:00:00:00:00:30     *        wlan0
192.168.1.40     0x1         0x0         00:00:00:00:00:00     *        wlan0
";
        let mut with_ip = SINK_IE.to_vec();
        with_ip.extend([8, 0, 5, 1, 192, 168, 1, 40]);
        let sinks = [
            // Its P2P address is its MAC with the locally administered bit set.
            sink("aa:23:fe:00:00:21", "[TV] Samsung 7 Series (55)", &SINK_IE),
            // It says its LAN address in its WFD IE.
            sink("02:00:00:00:00:41", "Bedroom TV", &with_ip),
            // Only its name, and that name is unique on the LAN.
            sink("02:00:00:00:00:51", "Living room TV", &SINK_IE),
            // Nothing in common: a row of its own.
            sink("02:00:00:00:00:61", "Hotel TV", &SINK_IE),
        ];
        let lan = [
            lan(
                Kind::Dlna,
                "dlna:uuid:1",
                "[TV] Samsung 7 Series (55)",
                "192.168.1.21",
            ),
            lan(Kind::Cast, "cast:2", "Kitchen", "192.168.1.30"),
            lan(Kind::Dlna, "dlna:uuid:3", "Bedroom", "192.168.1.40"),
            lan(
                Kind::Luch,
                "0b6f1c2a-0000-4000-8000-000000000001",
                "living room tv",
                "192.168.1.50",
            ),
        ];
        let rows = place(&sinks, &lan, arp);
        let at: Vec<(&str, &str)> = rows
            .iter()
            .map(|e| (e.id.as_str(), e.address.as_str()))
            .collect();
        assert_eq!(
            at,
            vec![
                ("miracast:aa:23:fe:00:00:21", "192.168.1.21"),
                ("miracast:02:00:00:00:00:41", "192.168.1.40"),
                ("miracast:02:00:00:00:00:51", "192.168.1.50"),
                ("miracast:02:00:00:00:00:61", "p2p:02:00:00:00:00:61"),
            ]
        );
        // The list puts them together: the LAN's way names the row, Miracast is one of its ways.
        let groups = tv::group(lan.iter().cloned().chain(rows));
        assert_eq!(groups.len(), 5);
        let samsung = groups
            .iter()
            .find(|g| g.ways[0].address == "192.168.1.21")
            .unwrap();
        assert_eq!(
            samsung.ways.iter().map(|w| w.kind).collect::<Vec<_>>(),
            vec![Kind::Dlna, Kind::Miracast]
        );
        let alone = groups
            .iter()
            .find(|g| g.ways[0].name == "Hotel TV")
            .unwrap();
        assert_eq!(tv::describe(alone)["kind"], "miracast");
        assert_eq!(tv::describe(alone)["can"], serde_json::json!(["mirror"]));
    }

    #[test]
    fn a_name_two_lan_rows_share_says_nothing() {
        let sinks = [sink("02:00:00:00:00:71", "TV", &SINK_IE)];
        let lan = [
            lan(Kind::Dlna, "dlna:a", "TV", "192.168.1.2"),
            lan(Kind::Cast, "cast:b", "tv", "192.168.1.3"),
        ];
        assert_eq!(place(&sinks, &lan, "")[0].address, "p2p:02:00:00:00:00:71");
        assert!(same_device("02:11:22:33:44:55", "00:11:22:33:44:55"));
        assert!(!same_device("02:11:22:33:44:55", "00:11:22:33:44:56"));
        assert!(!same_device("02:11:22:33:44:55", "not a mac"));
    }
}
