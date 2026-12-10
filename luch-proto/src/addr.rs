//! Addresses of both families (PROTOCOL.md 1e, 2): how a receiver's link names its host and how a sender reads it,
//! which of a receiver's addresses mDNS resolved a sender connects to, what limits count a peer by, and which of its
//! own addresses a receiver writes in its link. luch-parity spec/addresses.json has the cases (`addr_spec` below
//! checks every row of it). No platform code: an interface's index for a zone is asked of the caller.

use std::net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6};

/// Names that are never a LAN with a TV on it: VPNs and other tunnels, cellular links (Android's `rmnet`, `ccmni`, its
/// 464xlat `v4-`), the bridges of containers and virtual machines, and Apple's peer-to-peer Wi-Fi. One list on every
/// platform (PROTOCOL.md 1b; luch-parity spec/sweep.json `not_a_lan`).
pub const NOT_A_LAN: [&str; 36] = [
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
        let (t, zone) = match t.split_once('%') {
            Some((a, z)) if !z.is_empty() && !z.contains('%') => (a, z),
            Some(_) => return None,
            None => (t, ""),
        };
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
    let digits = |p: &str| -> Option<u32> {
        (!p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit()))
            .then(|| p.parse().ok())
            .flatten()
    };
    let (mut host, mut port, mut token, mut id) =
        (None, u32::from(crate::CONTROL_PORT), None, String::new());
    if let Some(query) = text.strip_prefix("luch://connect?") {
        for kv in query.split('&') {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            match k {
                "host" => host = Host::parse(&unescape(v)?).map(|h| h.ip),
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

/// A link's percent-escapes undone (`%25` before a zone); None for a broken one.
fn unescape(v: &str) -> Option<String> {
    let b = v.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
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

    /// Every row of luch-parity's spec/addresses.json, as it is at the commit that added it.
    #[test]
    fn addr_spec() {
        type Want<'a> = Option<(&'a str, u16, Option<&'a str>)>;
        let links: [(&str, Want); 14] = [
            (
                "luch://connect?host=192.168.1.20&port=47800&id=3f0c2a8e&t=0badf00d",
                Some(("192.168.1.20", 47800, Some("0badf00d"))),
            ),
            (
                "luch://connect?host=[2001:db8::20]&port=47800&t=0badf00d",
                Some(("2001:db8::20", 47800, Some("0badf00d"))),
            ),
            (
                "luch://connect?host=[fe80::1c2b:3cff:fe4d:5e6f]&port=47802",
                Some(("fe80::1c2b:3cff:fe4d:5e6f", 47802, None)),
            ),
            (
                "luch://connect?host=[fe80::1%25wlan0]&port=47800",
                Some(("fe80::1", 47800, None)),
            ),
            (
                "luch://connect?host=fe80::1&port=47800",
                Some(("fe80::1", 47800, None)),
            ),
            (
                "luch://connect?host=[2001:DB8:0:0:0:0:0:20]&port=47800",
                Some(("2001:db8::20", 47800, None)),
            ),
            (
                " [2001:db8::20]:47801 ",
                Some(("2001:db8::20", 47801, None)),
            ),
            ("2001:db8::20", Some(("2001:db8::20", 47800, None))),
            ("192.168.1.21:5000", Some(("192.168.1.21", 5000, None))),
            ("luch://connect?host=tv.local&port=47800", None),
            ("luch://connect?host=[::]&port=47800", None),
            ("[2001:db8::20:47801", None),
            (
                "luch://connect?host=[::ffff:192.168.1.20]&port=47800",
                Some(("192.168.1.20", 47800, None)),
            ),
            ("luch://connect?host=192.168.1.20&port=+5", None),
        ];
        for (text, want) in links {
            let got = read_link(text).map(|l| (l.host.to_string(), l.port, l.token));
            let want = want.map(|(h, p, t)| (h.to_string(), p, t.map(String::from)));
            assert_eq!(got, want, "{text}");
        }
        for (a, want) in [
            ("192.168.1.20", "192.168.1.20"),
            ("2001:db8::20", "[2001:db8::20]"),
            (
                "fe80::1c2b:3cff:fe4d:5e6f%en0",
                "[fe80::1c2b:3cff:fe4d:5e6f]",
            ),
        ] {
            assert_eq!(write_host(a).as_deref(), Some(want), "{a}");
        }
        type Found<'a> = &'a [(&'a str, &'a str)];
        let picks: [(Found, Option<&str>); 15] = [
            (
                &[
                    ("fe80::1", "en0"),
                    ("2001:db8::20", "en0"),
                    ("192.168.1.20", "en0"),
                ],
                Some("192.168.1.20"),
            ),
            (
                &[("fe80::1", "wlan0"), ("2001:db8::20", "wlan0")],
                Some("2001:db8::20"),
            ),
            (
                &[("fe80::1", "eth0"), ("fd12:3456:789a::20", "eth0")],
                Some("fd12:3456:789a::20"),
            ),
            (&[("fe80::1", "en0")], Some("fe80::1%en0")),
            (
                &[("169.254.3.4", "en0"), ("fe80::1", "en0")],
                Some("fe80::1%en0"),
            ),
            (&[("169.254.3.4", "en0")], Some("169.254.3.4")),
            (
                &[("fe80::a8bb:ccff:fedd:eeff", "awdl0")],
                Some("fe80::a8bb:ccff:fedd:eeff%awdl0"),
            ),
            (
                &[
                    ("fe80::a8bb:ccff:fedd:eeff", "awdl0"),
                    ("192.168.1.20", "en0"),
                ],
                Some("192.168.1.20"),
            ),
            (
                &[("fe80::a8bb:ccff:fedd:eeff", "awdl0"), ("fe80::1", "en0")],
                Some("fe80::1%en0"),
            ),
            (&[("2001:db8::77", "awdl0")], None),
            (
                &[
                    ("10.8.0.5", "utun3"),
                    ("fd00:8::5", "utun3"),
                    ("fe80::1", "en0"),
                ],
                Some("fe80::1%en0"),
            ),
            (&[("10.8.0.5", "utun3"), ("fe80::5", "wg0")], None),
            (
                &[("192.168.1.20", "en0"), ("10.42.0.20", "en1")],
                Some("192.168.1.20"),
            ),
            (&[("fe80::1%en0", "")], Some("fe80::1%en0")),
            (&[("fe80::1%en5", "en0")], Some("fe80::1%en0")),
        ];
        for (found, want) in picks {
            assert_eq!(pick(found).as_deref(), want, "{found:?}");
        }
    }
}
