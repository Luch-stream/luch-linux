//! Addresses of both families (PROTOCOL.md 1e, 2): how a receiver's link names its host and how a sender reads it,
//! which of a receiver's addresses mDNS resolved a sender connects to, what limits count a peer by, and which of its
//! own addresses a receiver writes in its link. luch-parity spec/addresses.json has the cases (`addr_spec` below
//! checks every row of it). No platform code: an interface's index for a zone is asked of the caller.

use std::net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6};

/// Names that are never a LAN with a TV on it: VPNs and other tunnels, cellular links (Android's `rmnet`, `ccmni`, its
/// 464xlat `v4-`), the bridges of containers and virtual machines, and Apple's peer-to-peer Wi-Fi. One list on every
/// platform (PROTOCOL.md 1b; luch-parity spec/sweep.json `not_a_lan`), Kubernetes', LXD's and Incus' bridges too.
pub const NOT_A_LAN: [&str; 45] = [
    "tun",
    "tap",
    "wg",
    "ppp",
    "ipsec",
    "utun",
    "gif",
    "stf",
    "tailscale",
    "zt",
    "nordlynx",
    "proton",
    "docker",
    "br-",
    "veth",
    "virbr",
    "lxc",
    "podman",
    "vmnet",
    "vboxnet",
    "awdl",
    "llw",
    "anpi",
    "rmnet",
    "r_rmnet",
    "rev_rmnet",
    "v4-",
    "clat",
    "ccmni",
    "pdp",
    "seth_lte",
    "wwan",
    "epdg",
    "dummy",
    "sit",
    "ip6tnl",
    "cni",
    "flannel",
    "cali",
    "cilium",
    "kube-",
    "vxlan",
    "weave",
    "lxdbr",
    "incusbr",
];

/// Apple's peer-to-peer Wi-Fi (AWDL and its low-latency link): not a LAN, but a service mDNS found on it is reached
/// there with its IPv6 link-local address (PROTOCOL.md 2). Other systems have none.
pub const PEER_TO_PEER: [&str; 2] = ["awdl", "llw"];

/// Whether the interface named so is never a LAN (`NOT_A_LAN`).
pub fn not_a_lan(iface: &str) -> bool {
    NOT_A_LAN.iter().any(|p| iface.starts_with(p))
}

fn peer_to_peer(iface: &str) -> bool {
    PEER_TO_PEER.iter().any(|p| iface.starts_with(p))
}

/// An IPv4-mapped IPv6 address (`::ffff:a.b.c.d`, how a dual-stack socket says an IPv4 peer) is that IPv4 address.
pub fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

/// 169.254/16 or fe80::/10.
pub fn is_link_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => a.is_link_local(),
        IpAddr::V6(a) => a.segments()[0] & 0xffc0 == 0xfe80,
    }
}

/// An address of either family as written, with the zone of an IPv6 one (`fe80::1%eth0`): never a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub ip: IpAddr,
    /// The interface a link-local IPv6 address is reached on (its name or number); empty for none.
    pub zone: String,
}

impl Host {
    /// `192.168.1.20`, `2001:db8::20`, `fe80::1%eth0`, the same in brackets; an IPv4-mapped address is the IPv4 one.
    /// None for a name, an unclosed bracket, the unspecified address or anything else.
    pub fn parse(text: &str) -> Option<Host> {
        let bracketed = text.starts_with('[');
        if bracketed != text.ends_with(']') {
            return None;
        }
        let t = if bracketed {
            text.get(1..text.len() - 1)?
        } else {
            text
        };
        // Everything after the first `%` is the zone, an empty one none (as runner/addresses.py reads it).
        let (t, zone) = t.split_once('%').unwrap_or((t, ""));
        let ip = canonical(t.parse::<IpAddr>().ok()?);
        if ip.is_unspecified() {
            return None;
        }
        let zone = match ip {
            IpAddr::V6(_) => zone.to_string(),
            IpAddr::V4(_) => String::new(),
        };
        Some(Host { ip, zone })
    }

    /// With its zone: what a sender keeps as a receiver's address and connects to.
    pub fn text(&self) -> String {
        if self.zone.is_empty() {
            self.ip.to_string()
        } else {
            format!("{}%{}", self.ip, self.zone)
        }
    }
}

/// How a URL or a link names an address (RFC 3986): brackets around IPv6, never a zone (it names an interface of
/// the device that wrote it, which means nothing to another).
pub fn url_host(ip: IpAddr) -> String {
    match canonical(ip) {
        IpAddr::V4(a) => a.to_string(),
        IpAddr::V6(a) => format!("[{a}]"),
    }
}

/// What a receiver writes as its link's `host=` for one of its addresses (`url_host`); None for no address.
pub fn write_host(address: &str) -> Option<String> {
    Host::parse(address).map(|h| url_host(h.ip))
}

/// `host:port` for a log or a person: `[2001:db8::20]:47800`, a zone kept (`[fe80::1%eth0]:47800`).
pub fn host_port(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// What a sender reads from a receiver's QR link or a person's text (PROTOCOL.md 1e).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// Without a zone: a link-local one is reached with the zone of the interface it is tried on.
    pub host: IpAddr,
    pub port: u16,
    /// 8 lowercase hex digits.
    pub token: Option<String>,
    /// `id=`, lowercase, as given (8 hex digits from a QR code); empty when there is none.
    pub id: String,
}

/// `luch://connect?host=<host>&port=<port>&id=<8 hex>&t=<token>`, or a typed `host`, `host:port`, `[v6]:port`.
/// None when it names no address, or a port that is not digits alone.
pub fn read_link(text: &str) -> Option<Link> {
    let text = text.trim();
    // Digits alone, leading zeros allowed; too many for a port is out of range (None).
    let digits = |p: &str| -> Option<u32> {
        (!p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            .then(|| p.trim_start_matches('0'))
            .filter(|d| d.len() <= 5)
            .map(|d| d.parse().unwrap_or(0))
    };
    let (mut host, mut port, mut token, mut id) =
        (None, u32::from(crate::CONTROL_PORT), None, String::new());
    if let Some(query) = text.strip_prefix("luch://connect?") {
        for kv in query.split('&') {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            match k {
                "host" => host = Host::parse(&unescape(v)).map(|h| h.ip),
                "port" => port = digits(v)?,
                "t" => {
                    token = (v.len() == 8 && v.bytes().all(|b| b.is_ascii_hexdigit()))
                        .then(|| v.to_ascii_lowercase())
                }
                "id" => id = v.to_ascii_lowercase(),
                _ => {}
            }
        }
    } else if text.starts_with('[') {
        let close = text.find(']')?;
        host = Host::parse(&text[..=close]).map(|h| h.ip);
        let rest = &text[close + 1..];
        if !rest.is_empty() {
            port = digits(rest.strip_prefix(':')?)?;
        }
    } else if text.matches(':').count() == 1 {
        let (h, p) = text.split_once(':')?;
        port = digits(p)?;
        host = Host::parse(h).map(|h| h.ip);
    } else {
        host = Host::parse(text).map(|h| h.ip);
    }
    let port = u16::try_from(port).ok().filter(|p| *p != 0)?;
    Some(Link {
        host: host?,
        port,
        token,
        id,
    })
}

/// A link's percent-escapes undone (`%25` before a zone); one that is not an escape (`%wlan0`) kept as it is.
fn unescape(v: &str) -> String {
    let b = v.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = b
            .get(i + 1..i + 3)
            .filter(|h| h.iter().all(u8::is_ascii_hexdigit))
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (b[i], hex) {
            (b'%', Some(x)) => {
                out.push(x);
                i += 3;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Which of a receiver's addresses to connect to, of all that mDNS resolved, each with the interface it came on, in
/// the order they came (PROTOCOL.md 2, spec/addresses.json `pick`): IPv4 outside 169.254/16 first; else a global or
/// unique-local IPv6 one; else IPv6 link-local, with its interface as the zone; IPv4 link-local last. Never through
/// an interface that is not a LAN, but for peer-to-peer Wi-Fi's link-local IPv6 after a LAN's of the same rank.
pub fn pick(found: &[(&str, &str)]) -> Option<String> {
    let mut best: Option<((u8, bool, usize), Host, &str)> = None;
    for (at, (address, iface)) in found.iter().enumerate() {
        let Some(h) = Host::parse(address) else {
            continue;
        };
        let p2p = peer_to_peer(iface);
        if p2p {
            if !(h.ip.is_ipv6() && is_link_local(h.ip)) {
                continue;
            }
        } else if not_a_lan(iface) {
            continue;
        }
        let rank = match (h.ip.is_ipv4(), is_link_local(h.ip)) {
            (true, false) => 0,
            (false, false) => 1,
            (false, true) => 2,
            (true, true) => 3,
        };
        let key = (rank, p2p, at);
        if best.as_ref().is_none_or(|(b, _, _)| key < *b) {
            best = Some((key, h, iface));
        }
    }
    let (_, mut h, iface) = best?;
    if h.ip.is_ipv6() && is_link_local(h.ip) {
        if !iface.is_empty() {
            h.zone = iface.to_string();
        }
    } else {
        h.zone.clear();
    }
    Some(h.text())
}

/// Whether `ip` is in `net`/`prefix` (the same family).
fn within(ip: IpAddr, net: IpAddr, prefix: u8) -> bool {
    match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(n)) => {
            let p = u32::from(prefix.min(32));
            let mask = if p == 0 { 0 } else { u32::MAX << (32 - p) };
            u32::from(a) & mask == u32::from(n) & mask
        }
        (IpAddr::V6(a), IpAddr::V6(n)) => {
            let p = u32::from(prefix.min(128));
            let mask = if p == 0 { 0 } else { u128::MAX << (128 - p) };
            u128::from(a) & mask == u128::from(n) & mask
        }
        _ => false,
    }
}

/// Every one of a receiver's addresses worth trying, in the order a sender tries them (PROTOCOL.md 2,
/// spec/addresses.json `order`), of all that mDNS resolved (`found`: each with the interface it came on, in the order
/// they came) and this device's own addresses (`own`: interface, address, prefix): IPv4 on a subnet of one of its LAN
/// interfaces first; then other IPv4 outside 169.254/16; then global or unique-local IPv6; then IPv6 link-local with
/// the zone of the interface it was heard on; IPv4 link-local last. Left out: what was heard on an interface that is
/// not a LAN (Apple's peer-to-peer Wi-Fi for its link-local IPv6 alone, after a LAN's of the same rank), an address
/// whose most specific own subnet is a container's or VM's bridge here (it would go into that bridge), the same one
/// twice. `pick` is its first with no `own`.
pub fn order(found: &[(&str, &str)], own: &[(&str, IpAddr, u8)]) -> Vec<String> {
    let mut out: Vec<((u8, bool, usize), String)> = Vec::new();
    for (at, (address, iface)) in found.iter().enumerate() {
        let Some(mut h) = Host::parse(address) else {
            continue;
        };
        let p2p = peer_to_peer(iface);
        if p2p {
            if !(h.ip.is_ipv6() && is_link_local(h.ip)) {
                continue;
            }
        } else if not_a_lan(iface) {
            continue;
        }
        let mut on_lan = false;
        if !is_link_local(h.ip) {
            // The most specific; of two as specific, the first (as runner/addresses.py takes it).
            let holding = own
                .iter()
                .filter(|(_, net, prefix)| within(h.ip, *net, *prefix))
                .fold(None::<&(&str, IpAddr, u8)>, |best, o| match best {
                    Some(b) if b.2 >= o.2 => Some(b),
                    _ => Some(o),
                });
            if let Some((i, _, _)) = holding {
                if not_a_lan(i) && !peer_to_peer(i) {
                    continue;
                }
                on_lan = true;
            }
        }
        let rank = match (h.ip.is_ipv4(), is_link_local(h.ip)) {
            (true, false) if on_lan => 0,
            (true, false) => 1,
            (false, false) => 2,
            (false, true) => 3,
            (true, true) => 4,
        };
        if h.ip.is_ipv6() && is_link_local(h.ip) {
            if !iface.is_empty() {
                h.zone = iface.to_string();
            }
        } else {
            h.zone.clear();
        }
        let text = h.text();
        if out.iter().any(|(_, t)| *t == text) {
            continue;
        }
        out.push(((rank, p2p, at), text));
    }
    out.sort_by_key(|(k, _)| *k);
    out.into_iter().map(|(_, t)| t).collect()
}

/// One of a receiver's own interfaces, for `announce`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Iface {
    pub name: String,
    pub addrs: Vec<IpAddr>,
    pub up: bool,
    pub loopback: bool,
    /// It has the default route (of either family).
    pub default_route: bool,
}

/// The families a receiver's control ports take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listens {
    Both,
    V4,
    V6,
}

impl Listens {
    fn takes(self, ip: IpAddr) -> bool {
        match self {
            Listens::Both => true,
            Listens::V4 => ip.is_ipv4(),
            Listens::V6 => ip.is_ipv6(),
        }
    }
}

/// Which of its own addresses a receiver announces in mDNS, and on which interface (PROTOCOL.md 2,
/// spec/addresses.json `announce`): only of a family it listens on; on interfaces up, not loopback and not in
/// `NOT_A_LAN` (Apple's peer-to-peer Wi-Fi with its IPv6 link-local address alone, last), the one with the default
/// route first; every interface up when none of those has one (a VPN that is the only network). `only`, an interface
/// a person chose: that one alone when it is up with an address.
pub fn announce(ifaces: &[Iface], listens: Listens, only: Option<&str>) -> Vec<(String, IpAddr)> {
    let usable = |ip: &IpAddr| {
        listens.takes(*ip)
            && !ip.is_loopback()
            && !ip.is_unspecified()
            && !ip.is_multicast()
            && !matches!(ip, IpAddr::V6(a) if a.to_ipv4_mapped().is_some())
    };
    let of = |i: &Iface, p2p: bool| -> Vec<(String, IpAddr)> {
        i.addrs
            .iter()
            .filter(|a| usable(a) && (!p2p || (a.is_ipv6() && is_link_local(**a))))
            .map(|a| (i.name.clone(), *a))
            .collect()
    };
    let up: Vec<&Iface> = ifaces.iter().filter(|i| i.up && !i.loopback).collect();
    if let Some(name) = only.filter(|n| !n.is_empty()) {
        if let Some(i) = up.iter().find(|i| i.name == name) {
            let a = of(i, false);
            if !a.is_empty() {
                return a;
            }
        }
    }
    let mut first: Vec<&&Iface> = up.iter().filter(|i| !not_a_lan(&i.name)).collect();
    first.sort_by_key(|i| !i.default_route);
    let mut out: Vec<(String, IpAddr)> = first.iter().flat_map(|i| of(i, false)).collect();
    if out.is_empty() {
        let mut all: Vec<&&Iface> = up.iter().filter(|i| !peer_to_peer(&i.name)).collect();
        all.sort_by_key(|i| !i.default_route);
        out = all.iter().flat_map(|i| of(i, false)).collect();
    }
    out.extend(
        up.iter()
            .filter(|i| peer_to_peer(&i.name))
            .flat_map(|i| of(i, true)),
    );
    out
}

/// What limits and bans count a peer by (PROTOCOL.md 2, 3a, 4n): IPv4 and link-local IPv6 by the address, any other
/// IPv6 address by its /64, which one device has whole and takes temporary addresses in.
pub fn peer_key(ip: IpAddr) -> String {
    match canonical(ip) {
        IpAddr::V6(a) if !is_link_local(IpAddr::V6(a)) => {
            let s = a.segments();
            format!("{}/64", Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
        }
        other => other.to_string(),
    }
}

/// Whether `a` and `b` are one peer for a share or a limit: the same address, or for a global IPv6 one the same /64.
pub fn same_peer(a: IpAddr, b: IpAddr) -> bool {
    peer_key(a) == peer_key(b)
}

/// The socket address of `address` (as `Host::text` writes it) at `port`; a zone becomes the scope id, by its number
/// or by `index` (the interface's index for its name, 0 when unknown).
pub fn socket_addr(address: &str, port: u16, index: impl Fn(&str) -> u32) -> Option<SocketAddr> {
    let h = Host::parse(address)?;
    Some(match h.ip {
        IpAddr::V4(a) => SocketAddr::new(IpAddr::V4(a), port),
        IpAddr::V6(a) => {
            let scope = if h.zone.is_empty() {
                0
            } else {
                h.zone.parse().unwrap_or_else(|_| index(&h.zone))
            };
            SocketAddr::V6(SocketAddrV6::new(a, port, 0, scope))
        }
    })
}

/// One of a receiver's own addresses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Own {
    pub ip: IpAddr,
    pub iface: String,
    /// A temporary (RFC 4941) or deprecated IPv6 address: never put in a link, it goes away.
    pub temporary: bool,
}

/// What a receiver puts in its link (PROTOCOL.md 1e): an IPv4 address on a LAN, outside 169.254/16; else a stable
/// global or unique-local IPv6 one; else its IPv6 link-local one (written without the zone); 169.254/16 last.
pub fn own_host(addrs: &[Own]) -> Option<IpAddr> {
    addrs
        .iter()
        .filter(|o| {
            !o.temporary && !o.ip.is_loopback() && !o.ip.is_unspecified() && !not_a_lan(&o.iface)
        })
        .filter(|o| !matches!(o.ip, IpAddr::V4(a) if a.is_multicast() || a.is_broadcast()))
        .filter(
            |o| !matches!(o.ip, IpAddr::V6(a) if a.is_multicast() || a.to_ipv4_mapped().is_some()),
        )
        .min_by_key(|o| match (o.ip.is_ipv4(), is_link_local(o.ip)) {
            (true, false) => 0,
            (false, false) => 1,
            (false, true) => 2,
            (true, true) => 3,
        })
        .map(|o| o.ip)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn hosts_are_read_with_their_zone_and_written_without() {
        let h = Host::parse("fe80::1%eth0").unwrap();
        assert_eq!((h.ip, h.zone.as_str()), (ip("fe80::1"), "eth0"));
        assert_eq!(h.text(), "fe80::1%eth0");
        assert_eq!(
            Host::parse("[2001:DB8::20]").unwrap().text(),
            "2001:db8::20"
        );
        assert_eq!(
            Host::parse("::ffff:192.168.1.20").unwrap().ip,
            ip("192.168.1.20")
        );
        assert_eq!(Host::parse("tv.local"), None);
        assert_eq!(Host::parse("[2001:db8::20"), None);
        assert_eq!(Host::parse("::"), None);
        assert_eq!(url_host(ip("fe80::1")), "[fe80::1]");
        assert_eq!(url_host(ip("192.168.1.20")), "192.168.1.20");
        assert_eq!(host_port("fe80::1%eth0", 47800), "[fe80::1%eth0]:47800");
        assert_eq!(host_port("192.168.1.20", 47800), "192.168.1.20:47800");
    }

    #[test]
    fn a_zone_is_the_scope_id_of_its_interface() {
        let idx = |n: &str| if n == "eth0" { 3 } else { 0 };
        let a = socket_addr("fe80::1%eth0", 47800, idx).unwrap();
        let SocketAddr::V6(v6) = a else { panic!() };
        assert_eq!((v6.scope_id(), v6.port()), (3, 47800));
        let SocketAddr::V6(n) = socket_addr("fe80::1%7", 1, idx).unwrap() else {
            panic!()
        };
        assert_eq!(n.scope_id(), 7);
        assert_eq!(
            socket_addr("192.168.1.20", 5, idx),
            Some("192.168.1.20:5".parse().unwrap())
        );
        assert_eq!(socket_addr("tv.local", 5, idx), None);
    }

    #[test]
    fn limits_count_a_global_ipv6_peer_by_its_64() {
        assert_eq!(peer_key(ip("2001:db8:1:2:aaaa::1")), "2001:db8:1:2::/64");
        assert!(same_peer(
            ip("2001:db8:1:2::1"),
            ip("2001:db8:1:2:dead:beef::9")
        ));
        assert!(!same_peer(ip("2001:db8:1:2::1"), ip("2001:db8:1:3::1")));
        assert!(same_peer(ip("::ffff:192.168.1.20"), ip("192.168.1.20")));
        assert!(!same_peer(ip("192.168.1.20"), ip("192.168.1.21")));
        assert!(
            !same_peer(ip("fe80::1"), ip("fe80::2")),
            "link-local by the address"
        );
        assert!(same_peer(
            ip("fd12:3456:789a:1::5"),
            ip("fd12:3456:789a:1::6")
        ));
    }

    #[test]
    fn a_receiver_writes_ipv4_then_a_stable_ipv6_then_link_local() {
        let own = |a: &str, i: &str, t: bool| Own {
            ip: ip(a),
            iface: i.into(),
            temporary: t,
        };
        let all = [
            own("127.0.0.1", "lo", false),
            own("fe80::1c2b:3cff:fe4d:5e6f", "wlan0", false),
            own("2001:db8::99", "wlan0", true),
            own("2001:db8::20", "wlan0", false),
            own("10.8.0.5", "wg0", false),
            own("192.168.1.20", "wlan0", false),
        ];
        assert_eq!(own_host(&all), Some(ip("192.168.1.20")));
        assert_eq!(own_host(&all[..5]), Some(ip("2001:db8::20")));
        assert_eq!(own_host(&all[..3]), Some(ip("fe80::1c2b:3cff:fe4d:5e6f")));
        assert_eq!(own_host(&all[..1]), None);
        let ll4 = [own("169.254.3.4", "eth0", false)];
        assert_eq!(own_host(&ll4), Some(ip("169.254.3.4")));
    }

    #[test]
    fn mapped_and_link_local() {
        assert_eq!(canonical(ip("::ffff:10.0.0.1")), ip("10.0.0.1"));
        assert_eq!(canonical(ip("2001:db8::1")), ip("2001:db8::1"));
        assert!(is_link_local(ip("fe80::1")) && is_link_local(ip("169.254.1.1")));
        assert!(!is_link_local(ip("fd12:3456:789a::1")));
    }

    /// Every row of luch-parity's spec/addresses.json (copied as addresses_cases.json).
    #[test]
    fn addr_spec() {
        let spec: serde_json::Value =
            serde_json::from_str(include_str!("addresses_cases.json")).unwrap();
        let mut rows = 0;
        for r in spec["links"].as_array().unwrap() {
            let got = read_link(r["text"].as_str().unwrap()).map(|l| {
                serde_json::json!({"host": l.host.to_string(), "port": l.port, "token": l.token})
            });
            assert_eq!(got.unwrap_or_default(), r["want"], "links/{}", r["id"]);
            rows += 1;
        }
        for r in spec["hosts"].as_array().unwrap() {
            let got = write_host(r["address"].as_str().unwrap());
            assert_eq!(serde_json::json!(got), r["want"], "hosts/{}", r["id"]);
            rows += 1;
        }
        for r in spec["pick"].as_array().unwrap() {
            let found: Vec<(&str, &str)> = r["found"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| (f["addr"].as_str().unwrap(), f["iface"].as_str().unwrap()))
                .collect();
            assert_eq!(
                serde_json::json!(pick(&found)),
                r["want"],
                "pick/{}",
                r["id"]
            );
            rows += 1;
        }
        for r in spec["order"].as_array().unwrap() {
            let found: Vec<(&str, &str)> = r["found"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| (f["addr"].as_str().unwrap(), f["iface"].as_str().unwrap()))
                .collect();
            let own: Vec<(&str, IpAddr, u8)> = r["own"]
                .as_array()
                .unwrap()
                .iter()
                .map(|o| {
                    let (a, p) = cidr(o["addr"].as_str().unwrap());
                    (o["iface"].as_str().unwrap(), a, p)
                })
                .collect();
            assert_eq!(
                serde_json::json!(order(&found, &own)),
                r["want"],
                "order/{}",
                r["id"]
            );
            rows += 1;
        }
        for r in spec["announce"].as_array().unwrap() {
            let ifaces: Vec<Iface> = r["ifaces"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| Iface {
                    name: i["name"].as_str().unwrap().into(),
                    addrs: i["addrs"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|a| cidr(a.as_str().unwrap()).0)
                        .collect(),
                    up: i["up"].as_bool().unwrap(),
                    loopback: i["loopback"].as_bool().unwrap(),
                    default_route: i["default_route"].as_bool().unwrap(),
                })
                .collect();
            let listens = match r["listens"].as_str().unwrap() {
                "both" => Listens::Both,
                "ipv4" => Listens::V4,
                _ => Listens::V6,
            };
            let got: Vec<serde_json::Value> = announce(&ifaces, listens, r["only"].as_str())
                .into_iter()
                .map(|(i, a)| serde_json::json!({"iface": i, "addr": a.to_string()}))
                .collect();
            assert_eq!(serde_json::json!(got), r["want"], "announce/{}", r["id"]);
            rows += 1;
        }
        assert_eq!(rows, 56);
    }

    fn cidr(s: &str) -> (IpAddr, u8) {
        let (a, p) = s.split_once('/').unwrap();
        (ip(a), p.parse().unwrap())
    }

    /// Two own subnets as specific holding the address: the first decides, as the reference takes it.
    #[test]
    fn of_two_own_subnets_as_specific_the_first_decides() {
        let lan_first = [
            ("eth0", ip("10.1.0.5"), 16),
            ("docker0", ip("10.1.0.1"), 16),
        ];
        assert_eq!(order(&[("10.1.0.7", "eth0")], &lan_first), ["10.1.0.7"]);
        let bridge_first = [
            ("docker0", ip("10.1.0.1"), 16),
            ("eth0", ip("10.1.0.5"), 16),
        ];
        assert!(order(&[("10.1.0.7", "eth0")], &bridge_first).is_empty());
    }

    /// pick is order with no own addresses: its first.
    #[test]
    fn pick_is_the_first_of_order() {
        let spec: serde_json::Value =
            serde_json::from_str(include_str!("addresses_cases.json")).unwrap();
        for r in spec["pick"].as_array().unwrap() {
            let found: Vec<(&str, &str)> = r["found"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| (f["addr"].as_str().unwrap(), f["iface"].as_str().unwrap()))
                .collect();
            assert_eq!(
                order(&found, &[]).first().cloned(),
                pick(&found),
                "{}",
                r["id"]
            );
        }
    }

    /// The names of luch-parity's spec/sweep.json `not_a_lan`, every one.
    #[test]
    fn the_names_that_are_never_a_lan_are_the_specs() {
        for n in [
            "cni0",
            "flannel.1",
            "cali12ab",
            "cilium_host",
            "kube-bridge",
            "vxlan.calico",
            "weave",
            "lxdbr0",
            "incusbr0",
        ] {
            assert!(not_a_lan(n), "{n}");
        }
        for n in ["eth0", "wlan0", "br0", "enp3s0", "wlp2s0"] {
            assert!(!not_a_lan(n), "{n}");
        }
    }

    /// What the Python rule (luch-parity runner/addresses.py) takes too: a zone not escaped, an empty one, a port
    /// with leading zeros; a broken percent-escape is kept as it is.
    #[test]
    fn links_are_read_as_leniently_as_the_reference() {
        let at = |t: &str| read_link(t).map(|l| (l.host.to_string(), l.port));
        let ll = Some(("fe80::1".to_string(), 47800));
        assert_eq!(at("luch://connect?host=[fe80::1%wlan0]&port=47800"), ll);
        assert_eq!(at("luch://connect?host=[fe80::1%]&port=47800"), ll);
        assert_eq!(at("luch://connect?host=fe80::1%25wlan0&port=047800"), ll);
        assert_eq!(at("luch://connect?host=[fe80::1%zz]&port=47800"), ll);
        assert_eq!(
            at("luch://connect?host=192.168.1.20&port=0000000000047800"),
            Some(("192.168.1.20".into(), 47800))
        );
        assert_eq!(at("luch://connect?host=192.168.1.20&port=65536"), None);
        assert_eq!(
            at("luch://connect?host=192.168.1.20&port=99999999999999999999999"),
            None
        );
        assert_eq!(at("[fe80::1%en0]:047801"), Some(("fe80::1".into(), 47801)));
    }
}
