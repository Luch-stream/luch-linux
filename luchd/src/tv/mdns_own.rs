//! Our own mDNS listener for AirPlay's two service types, next to Avahi's browse (mdns.rs). Some AirPlay responders
//! (a projector's receiver app, "xgimi-dnssd") answer queries to 224.0.0.251:5353 from a source port other than 5353.
//! RFC 6762 §6 and §11 tell a full querier to drop such answers, and Avahi does: the device is announced on the LAN
//! and never found. macOS takes them. So luchd listens on 5353 itself (SO_REUSEADDR + SO_REUSEPORT, beside Avahi), asks
//! for `_airplay._tcp.local` and `_raop._tcp.local` (PTR) at the start and on every `Find`/`Refresh`, and reads every
//! answer whatever port it came from: PTR to the instance, its SRV and TXT, the A of the SRV's target. What it finds
//! goes into the same list as Avahi's (`Tvs::saw_own`); where Avahi knows the same announcement, Avahi's stays.
//! Records live for their TTL (a TTL of 0 is a goodbye); before they run out they are asked for again. While no list
//! of TVs is open (attention.rs) nothing is asked and nothing runs out; the LAN is asked again when one opens.
//!
//! Only IPv4, only these two types, only what a device needs. Every count, length and pointer of a packet is checked:
//! a packet that does not hold together is dropped whole.

use std::{
    collections::{HashMap, HashSet},
    net::{Ipv4Addr, SocketAddrV4},
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::{net::UdpSocket, sync::mpsc, task::JoinHandle};

use super::{mdns::Make, Device, Tvs};
use crate::find::scan::{self, Iface};

const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const PORT: u16 = 5353;
const PTR: u16 = 12;
const TXT: u16 = 16;
const SRV: u16 = 33;
const A: u16 = 1;
/// A record kept longer than this is asked for again anyway (some responders give PTRs a TTL of hours).
const MAX_TTL: u32 = 4500;
/// Without anything to refresh, asked again this often: a device switched on later answers.
const QUERY_EVERY: Duration = Duration::from_secs(300);
/// How long records that ran out while no list was open are kept once one opens.
const SPARED: Duration = Duration::from_secs(3);
/// So many records at most (every responder on the LAN answers into 5353): the soonest to expire go first.
const MAX_RECORDS: usize = 512;
/// Followed compression pointers per name; RFC 1035 names are at most 255 bytes.
const MAX_HOPS: usize = 32;
const MAX_NAME: usize = 255;

/// The service types, each as its labels, and whether it is RAOP.
const TYPES: [(&str, bool); 2] = [("_airplay._tcp.local", false), ("_raop._tcp.local", true)];

/// A domain name as its labels: an instance name may hold dots of its own.
pub type Name = Vec<String>;

fn name_of(s: &str) -> Name {
    s.split('.').map(str::to_string).collect()
}

/// Names compare without regard to ASCII case (RFC 6762 §16).
fn key(n: &[String]) -> Name {
    n.iter().map(|l| l.to_ascii_lowercase()).collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Data {
    Ptr(Name),
    Srv { port: u16, target: Name },
    Txt(Vec<Vec<u8>>),
    A(Ipv4Addr),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub name: Name,
    pub ttl: u32,
    /// The cache-flush bit: this record replaces what was known of its name and type.
    pub flush: bool,
    pub data: Data,
}

impl Record {
    fn rtype(&self) -> u16 {
        match self.data {
            Data::Ptr(_) => PTR,
            Data::Srv { .. } => SRV,
            Data::Txt(_) => TXT,
            Data::A(_) => A,
        }
    }
}

fn u16_at(p: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*p.get(at)?, *p.get(at + 1)?]))
}

fn u32_at(p: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(p.get(at..at + 4)?.try_into().ok()?))
}

/// The name at `at` and where what follows it starts. Pointers lead strictly backwards and only so many times.
fn read_name(p: &[u8], at: usize) -> Option<(Name, usize)> {
    let mut labels = Vec::new();
    let (mut pos, mut end, mut hops, mut len) = (at, None, 0, 0);
    loop {
        let l = *p.get(pos)? as usize;
        match l & 0xc0 {
            0x00 if l == 0 => break,
            0x00 => {
                let label = p.get(pos + 1..pos + 1 + l)?;
                len += l + 1;
                if len > MAX_NAME {
                    return None;
                }
                labels.push(String::from_utf8_lossy(label).into_owned());
                pos += 1 + l;
            }
            0xc0 => {
                let to = ((l & 0x3f) << 8) | *p.get(pos + 1)? as usize;
                hops += 1;
                if to >= pos || hops > MAX_HOPS {
                    return None;
                }
                end.get_or_insert(pos + 2);
                pos = to;
            }
            _ => return None,
        }
    }
    Some((labels, end.unwrap_or(pos + 1)))
}

/// The records of a response: answers, authority and additional. None for a query, an error, or a packet that does
/// not hold together. Records of other types are passed over.
pub fn parse(p: &[u8]) -> Option<Vec<Record>> {
    let flags = u16_at(p, 2)?;
    // A response (QR), a standard query's (opcode 0), no error.
    if flags & 0x8000 == 0 || flags & 0x7800 != 0 || flags & 0x000f != 0 {
        return None;
    }
    let qd = u16_at(p, 4)?;
    let rr = [u16_at(p, 6)?, u16_at(p, 8)?, u16_at(p, 10)?]
        .iter()
        .map(|&n| n as usize)
        .sum::<usize>();
    let mut pos = 12;
    for _ in 0..qd {
        pos = read_name(p, pos)?.1 + 4;
    }
    let mut out = Vec::new();
    for _ in 0..rr {
        let (name, at) = read_name(p, pos)?;
        let (rtype, class, ttl, rdlen) = (
            u16_at(p, at)?,
            u16_at(p, at + 2)?,
            u32_at(p, at + 4)?,
            u16_at(p, at + 8)? as usize,
        );
        let start = at + 10;
        let rdata = p.get(start..start + rdlen)?;
        pos = start + rdlen;
        // IN only (the top bit is cache-flush).
        if class & 0x7fff != 1 {
            continue;
        }
        let data = match rtype {
            PTR => {
                let (target, next) = read_name(p, start)?;
                (next <= pos).then_some(Data::Ptr(target))?
            }
            SRV if rdlen >= 7 => {
                let (target, next) = read_name(p, start + 6)?;
                (next <= pos).then_some(Data::Srv {
                    port: u16_at(rdata, 4)?,
                    target,
                })?
            }
            TXT => {
                let mut strings = Vec::new();
                let mut i = 0;
                while i < rdata.len() {
                    let n = rdata[i] as usize;
                    let s = rdata.get(i + 1..i + 1 + n)?;
                    if !s.is_empty() {
                        strings.push(s.to_vec());
                    }
                    i += 1 + n;
                }
                Data::Txt(strings)
            }
            A if rdlen == 4 => Data::A(Ipv4Addr::new(rdata[0], rdata[1], rdata[2], rdata[3])),
            // An SRV or an A of the wrong length.
            SRV | A => return None,
            _ => continue,
        };
        out.push(Record {
            name,
            ttl,
            flush: class & 0x8000 != 0,
            data,
        });
    }
    Some(out)
}

/// The question we send: PTR for both types, multicast answers wanted (QU off), no known answers.
pub fn query() -> Vec<u8> {
    let mut q = vec![0, 0, 0, 0, 0, TYPES.len() as u8, 0, 0, 0, 0, 0, 0];
    for (t, _) in TYPES {
        for l in t.split('.') {
            q.push(l.len() as u8);
            q.extend_from_slice(l.as_bytes());
        }
        q.extend_from_slice(&[0, 0, PTR as u8, 0, 1]);
    }
    q
}

struct Kept {
    /// Name lower case; the record as it came.
    name: Name,
    rec: Record,
    at: Instant,
    ttl: u32,
}

impl Kept {
    fn expires(&self) -> Instant {
        self.at + Duration::from_secs(self.ttl.into())
    }

    /// Asked for again at 80% and 90% of its life (RFC 6762 §5.2).
    fn stale(&self) -> [Instant; 2] {
        let life = Duration::from_secs(self.ttl.into());
        [self.at + life * 4 / 5, self.at + life * 9 / 10]
    }
}

/// What has been heard, per interface.
#[derive(Default)]
pub struct Cache {
    kept: HashMap<String, Vec<Kept>>,
}

/// A device made from the records: which type, the interface, its instance name.
pub type Key = (bool, String, Name);

impl Cache {
    /// Takes a response's records heard on `ifname`; true when any of AirPlay's was among them.
    pub fn add(&mut self, recs: Vec<Record>, ifname: &str, now: Instant) -> bool {
        let types: Vec<Name> = TYPES.iter().map(|(t, _)| name_of(t)).collect();
        let ours = |n: &Name| {
            types
                .iter()
                .any(|t| n.ends_with(t) && n.len() <= t.len() + 1)
        };
        let kept = self.kept.entry(ifname.to_string()).or_default();
        // The SRV targets known, with those of this packet: only their addresses are kept.
        let mut hosts: HashSet<Name> = kept
            .iter()
            .filter_map(|k| match &k.rec.data {
                Data::Srv { target, .. } => Some(key(target)),
                _ => None,
            })
            .collect();
        let recs: Vec<(Name, Record)> = recs
            .into_iter()
            .map(|r| (key(&r.name), r))
            .filter(|(n, r)| match &r.data {
                Data::Ptr(_) => types.contains(n),
                Data::Srv { .. } | Data::Txt(_) => ours(n),
                Data::A(_) => true,
            })
            .collect();
        for (_, r) in &recs {
            if let Data::Srv { target, .. } = &r.data {
                hosts.insert(key(target));
            }
        }
        let recs: Vec<_> = recs
            .into_iter()
            .filter(|(n, r)| !matches!(r.data, Data::A(_)) || hosts.contains(n))
            .collect();
        if recs.is_empty() {
            return false;
        }
        let flushed: HashSet<(Name, u16)> = recs
            .iter()
            .filter(|(_, r)| r.flush && r.ttl > 0)
            .map(|(n, r)| (n.clone(), r.rtype()))
            .collect();
        kept.retain(|k| !flushed.contains(&(k.name.clone(), k.rec.rtype())));
        for (name, mut rec) in recs {
            rec.flush = false;
            let same = |k: &Kept| k.name == name && k.rec.data == rec.data;
            kept.retain(|k| !same(k));
            if rec.ttl > 0 {
                let ttl = rec.ttl.min(MAX_TTL);
                kept.push(Kept {
                    name,
                    rec,
                    at: now,
                    ttl,
                });
            }
        }
        let total: usize = self.kept.values().map(Vec::len).sum();
        if total > MAX_RECORDS {
            let mut all: Vec<Instant> = self.kept.values().flatten().map(Kept::expires).collect();
            all.sort();
            let cut = all[total - MAX_RECORDS];
            for v in self.kept.values_mut() {
                v.retain(|k| k.expires() > cut);
            }
        }
        true
    }

    /// Drops what has run out; true when anything did.
    pub fn expire(&mut self, now: Instant) -> bool {
        let mut gone = false;
        for v in self.kept.values_mut() {
            let n = v.len();
            v.retain(|k| k.expires() > now);
            gone |= v.len() != n;
        }
        self.kept.retain(|_, v| !v.is_empty());
        gone
    }

    /// The next moment something runs out.
    pub fn next_expiry(&self) -> Option<Instant> {
        self.kept.values().flatten().map(Kept::expires).min()
    }

    /// The first moment after `after` a record is to be asked for again.
    pub fn next_stale(&self, after: Instant) -> Option<Instant> {
        self.kept
            .values()
            .flatten()
            .flat_map(Kept::stale)
            .filter(|&t| t > after)
            .min()
    }

    /// The devices the records make now: PTR to an instance of the type, its SRV and TXT, the SRV target's A.
    pub fn devices(&self, make: impl Fn(bool) -> Make) -> HashMap<Key, Device> {
        let mut out = HashMap::new();
        for (ifname, kept) in &self.kept {
            for (t, raop) in TYPES {
                let t = name_of(t);
                for k in kept.iter().filter(|k| k.name == t) {
                    let Data::Ptr(instance) = &k.rec.data else {
                        continue;
                    };
                    let ik = key(instance);
                    if ik.len() != t.len() + 1 || !ik.ends_with(&t) {
                        continue;
                    }
                    let srv = kept.iter().find_map(|k| match &k.rec.data {
                        Data::Srv { port, target } if k.name == ik => Some((*port, key(target))),
                        _ => None,
                    });
                    let txt = kept.iter().find_map(|k| match &k.rec.data {
                        Data::Txt(t) if k.name == ik => Some(t),
                        _ => None,
                    });
                    let (Some((port, host)), Some(txt)) = (srv, txt) else {
                        continue;
                    };
                    let Some(addr) = kept.iter().find_map(|k| match k.rec.data {
                        Data::A(a) if k.name == host => Some(a),
                        _ => None,
                    }) else {
                        continue;
                    };
                    let txt = crate::txt_map(txt);
                    if let Some(d) = make(raop)(&instance[0], &addr.to_string(), port, &txt, ifname)
                    {
                        out.insert(
                            (raop, ifname.clone(), ik),
                            Device {
                                ifname: ifname.clone(),
                                ..d
                            },
                        );
                    }
                }
            }
        }
        out
    }
}

fn open(i: &Iface) -> std::io::Result<UdpSocket> {
    use socket2::{Domain, InterfaceIndexOrAddress, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    s.set_reuse_port(true)?;
    // Only what comes on this socket's own interface (the default hands it every group joined on the machine).
    s.set_multicast_all_v4(false)?;
    s.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, PORT).into())?;
    s.join_multicast_v4_n(&GROUP, &InterfaceIndexOrAddress::Index(i.index))?;
    s.set_multicast_if_v4(&i.addr)?;
    s.set_multicast_ttl_v4(255)?;
    s.set_multicast_loop_v4(false)?;
    s.set_nonblocking(true)?;
    UdpSocket::from_std(s.into())
}

fn make(raop: bool) -> Make {
    if raop {
        crate::airplay::from_raop
    } else {
        crate::airplay::from_airplay
    }
}

/// Listens and asks for as long as luchd runs; `on_change` after every change to the list. Where 5353 cannot be
/// bound, says so once and leaves AirPlay to Avahi.
pub async fn listen(tvs: Arc<Tvs>, on_change: impl Fn() + Send + Sync) {
    let (tx, mut rx) = mpsc::channel::<(Vec<u8>, String)>(64);
    let mut socks: HashMap<(String, Ipv4Addr), (Arc<UdpSocket>, JoinHandle<()>)> = HashMap::new();
    let mut said = false;
    let mut cache = Cache::default();
    let mut shown: HashMap<Key, Device> = HashMap::new();
    let mut next_query = Instant::now();
    let mut asked = Instant::now();
    let mut watched = true;
    let mut ask = true;
    // What ran out while nobody looked has this long to answer again.
    let mut spared = Instant::now();
    loop {
        let now = Instant::now();
        if ask || (watched && now >= next_query) {
            ask = false;
            // The interfaces as they are now: Wi-Fi comes and goes.
            let ifaces: Vec<Iface> = scan::interfaces()
                .into_iter()
                .filter(|i| scan::scannable(i) && i.flags & libc::IFF_MULTICAST as u32 != 0)
                .collect();
            socks.retain(|(n, a), (_, task)| {
                let keep = ifaces.iter().any(|i| &i.name == n && &i.addr == a);
                if !keep {
                    task.abort();
                }
                keep
            });
            for i in &ifaces {
                let k = (i.name.clone(), i.addr);
                if socks.contains_key(&k) {
                    continue;
                }
                match open(i) {
                    Ok(s) => {
                        let s = Arc::new(s);
                        let (r, tx, ifname) = (s.clone(), tx.clone(), i.name.clone());
                        let task = tokio::spawn(async move {
                            let mut buf = vec![0u8; 9000];
                            while let Ok((n, _)) = r.recv_from(&mut buf).await {
                                if tx.send((buf[..n].to_vec(), ifname.clone())).await.is_err() {
                                    break;
                                }
                            }
                        });
                        socks.insert(k, (s, task));
                    }
                    Err(e) if !said => {
                        said = true;
                        eprintln!(
                            "[luchd] own mDNS listener on {}: {e}; AirPlay through Avahi only",
                            i.name
                        );
                    }
                    Err(_) => {}
                }
            }
            let q = query();
            for (s, _) in socks.values() {
                let _ = s.send_to(&q, SocketAddrV4::new(GROUP, PORT)).await;
            }
            asked = now;
            next_query = now + QUERY_EVERY;
        }
        let wake = [
            Some(next_query),
            cache.next_expiry(),
            cache.next_stale(asked),
        ]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(next_query)
        .max(now + Duration::from_millis(500));
        let mut changed = false;
        tokio::select! {
            got = rx.recv() => {
                let Some((p, ifname)) = got else { return };
                if let Some(recs) = parse(&p) {
                    changed = cache.add(recs, &ifname, Instant::now());
                }
            }
            _ = tvs.ask_mdns.notified() => ask = true,
            _ = crate::attention::get().turned(watched) => {
                watched = !watched;
                if watched {
                    ask = true;
                    spared = Instant::now() + SPARED;
                }
            }
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(wake)), if watched => {
                let now = Instant::now();
                changed = now >= spared && cache.expire(now);
                if cache.next_stale(asked).is_some_and(|s| s <= now) {
                    next_query = now;
                }
            }
        }
        if !changed {
            continue;
        }
        let now_shown = cache.devices(make);
        let mut any = false;
        for (k, d) in &shown {
            if now_shown.get(k).map(|n| &n.id) != Some(&d.id) {
                any |= tvs.forget_own(&d.id, k.0);
            }
        }
        for (k, d) in &now_shown {
            any |= tvs.saw_own(d.clone(), k.0);
        }
        shown = now_shown;
        if any {
            on_change();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name, each label length-prefixed, ending in the root.
    fn name(s: &str) -> Vec<u8> {
        let mut v = Vec::new();
        for l in s.split('.') {
            v.push(l.len() as u8);
            v.extend_from_slice(l.as_bytes());
        }
        v.push(0);
        v
    }

    fn rr(p: &mut Vec<u8>, owner: &[u8], rtype: u16, class: u16, ttl: u32, rdata: &[u8]) {
        p.extend_from_slice(owner);
        p.extend_from_slice(&rtype.to_be_bytes());
        p.extend_from_slice(&class.to_be_bytes());
        p.extend_from_slice(&ttl.to_be_bytes());
        p.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        p.extend_from_slice(rdata);
    }

    fn ptr(at: usize) -> [u8; 2] {
        [0xc0 | (at >> 8) as u8, at as u8]
    }

    fn txt(entries: &[&str]) -> Vec<u8> {
        entries
            .iter()
            .flat_map(|e| std::iter::once(e.len() as u8).chain(e.bytes()))
            .collect()
    }

    pub const RAOP: &str = "0200005E1022@Projector";

    /// Shaped like the projector's answer as captured (anonymised): flags 0x8400, 10 answers and 4 additional
    /// records, sent from port 37912 rather than 5353; names compressed against each other. Both types, each a PTR,
    /// SRV and TXT plus a goodbye PTR for an old name, then an NSEC, a second TXT, ... and the host's A among the
    /// additional ones. With `ttl` for every record (0: the device says goodbye).
    pub fn projector(ttl: u32) -> Vec<u8> {
        let mut p = vec![0, 0, 0x84, 0, 0, 0, 0, 10, 0, 0, 0, 4];
        let raop_t = p.len();
        rr(&mut p, &name("_raop._tcp.local"), PTR, 1, ttl, &{
            let mut d = name(RAOP);
            d.truncate(d.len() - 1);
            d.extend_from_slice(&ptr(raop_t));
            d
        });
        let raop_i = raop_t + 18 + 10; // the PTR's rdata: the instance label, then a pointer to the type
        assert_eq!(p[raop_i] as usize, RAOP.len());
        let host_at = p.len() + 2 + 10 + 6;
        rr(&mut p, &ptr(raop_i), SRV, 0x8001, ttl, &{
            let mut d = vec![0, 0, 0, 0, 0x1b, 0x59]; // port 7001
            d.extend_from_slice(&name("Projector-2.local"));
            d
        });
        rr(
            &mut p,
            &ptr(raop_i),
            TXT,
            0x8001,
            ttl,
            &txt(&[
                "txtvers=1",
                "ch=2",
                "cn=0,1",
                "et=0,3,5",
                "sv=false",
                "da=true",
                "sr=44100",
                "ss=16",
                "pw=false",
                "vn=65537",
                "tp=UDP",
                "md=0,1,2",
                "vs=220.68",
                "sm=false",
                "ek=1",
                "am=AppleTV3,2",
                "sf=0x4",
                "ft=0x5A7FFFF7,0x1E",
            ]),
        );
        let ap_t = p.len();
        rr(&mut p, &name("_airplay._tcp.local"), PTR, 1, ttl, &{
            let mut d = name("Projector");
            d.truncate(d.len() - 1);
            d.extend_from_slice(&ptr(ap_t));
            d
        });
        let ap_i = ap_t + 21 + 10;
        rr(&mut p, &ptr(ap_i), SRV, 0x8001, ttl, &{
            let mut d = vec![0, 0, 0, 0, 0x1b, 0x58]; // port 7000
            d.extend_from_slice(&ptr(host_at));
            d
        });
        rr(
            &mut p,
            &ptr(ap_i),
            TXT,
            0x8001,
            ttl,
            &txt(&[
                "srcvers=220.68",
                "model=AppleTV3,2",
                "features=0x5A7FFFF7,0x1E",
                "flags=0x4",
                "vv=2",
                "pi=00000000-0000-0000-0000-000000000000",
            ]),
        );
        // Another PTR to the same type (an old instance saying goodbye), an AAAA and an NSEC: passed over or gone.
        rr(&mut p, &ptr(ap_t), PTR, 1, 0, &{
            let mut d = name("Old");
            d.truncate(d.len() - 1);
            d.extend_from_slice(&ptr(ap_t));
            d
        });
        rr(
            &mut p,
            &ptr(host_at),
            28,
            0x8001,
            ttl,
            &[0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2],
        );
        rr(
            &mut p,
            &ptr(raop_i),
            47,
            0x8001,
            ttl,
            &[0xc0, 12, 0, 1, 0x40],
        );
        rr(&mut p, &ptr(ap_i), 47, 0x8001, ttl, &[0xc0, 12, 0, 1, 0x40]);
        // Additional: the host's A, an AAAA, an NSEC and the other type's PTR again.
        rr(&mut p, &ptr(host_at), A, 0x8001, ttl, &[192, 0, 2, 82]);
        rr(
            &mut p,
            &ptr(host_at),
            28,
            0x8001,
            ttl,
            &[0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3],
        );
        rr(
            &mut p,
            &ptr(host_at),
            47,
            0x8001,
            ttl,
            &[0xc0, 12, 0, 1, 0x40],
        );
        rr(&mut p, &ptr(raop_t), PTR, 1, ttl, &ptr(raop_i));
        p
    }

    #[test]
    fn the_projectors_answer_parses_with_its_compressed_names() {
        let recs = parse(&projector(120)).expect("a well-formed response");
        let srv: Vec<_> = recs
            .iter()
            .filter_map(|r| match &r.data {
                Data::Srv { port, target } => Some((r.name.join("."), *port, target.join("."))),
                _ => None,
            })
            .collect();
        assert_eq!(
            srv,
            [
                (
                    format!("{RAOP}._raop._tcp.local"),
                    7001,
                    "Projector-2.local".into()
                ),
                (
                    "Projector._airplay._tcp.local".into(),
                    7000,
                    "Projector-2.local".into()
                ),
            ]
        );
        assert!(recs
            .iter()
            .any(|r| r.data == Data::A(Ipv4Addr::new(192, 0, 2, 82)) && r.flush));
        // AAAA and NSEC passed over: 3 PTR + 2 SRV + 2 TXT + 1 PTR goodbye + 1 A.
        assert_eq!(recs.len(), 9);
    }

    #[test]
    fn the_projector_becomes_one_airplay_device_by_both_types() {
        let mut c = Cache::default();
        let t0 = Instant::now();
        assert!(c.add(parse(&projector(120)).unwrap(), "wlan0", t0));
        let ds = c.devices(make);
        assert_eq!(ds.len(), 2, "{ds:?}");
        let raop = &ds[&(
            true,
            "wlan0".into(),
            key(&name_of(&format!("{RAOP}._raop._tcp.local"))),
        )];
        assert_eq!(raop.id, "airplay:0200005e1022");
        assert_eq!(
            (raop.address.to_string().as_str(), raop.port),
            ("192.0.2.82", 7001)
        );
        assert_eq!(raop.ifname, "wlan0");
        let ap = &ds[&(
            false,
            "wlan0".into(),
            key(&name_of("Projector._airplay._tcp.local")),
        )];
        assert_eq!(ap.id, "airplay:at-192.0.2.82");
        assert_eq!((ap.name.as_str(), ap.port), ("Projector", 7000));

        // Into the list: one row, both halves.
        let tvs = Tvs::new();
        for (k, d) in &ds {
            tvs.saw_own(d.clone(), k.0);
        }
        let all = tvs.devices();
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0].id, "airplay:0200005e1022");

        // The TTL runs out without a new answer: both go.
        assert!(!c.expire(t0 + Duration::from_secs(100)));
        assert_eq!(c.next_stale(t0), Some(t0 + Duration::from_secs(96)));
        assert_eq!(
            c.next_stale(t0 + Duration::from_secs(96)),
            Some(t0 + Duration::from_secs(108))
        );
        assert!(c.expire(t0 + Duration::from_secs(121)));
        assert!(c.devices(make).is_empty());
    }

    #[test]
    fn a_goodbye_takes_the_device_away_at_once() {
        let mut c = Cache::default();
        let t0 = Instant::now();
        c.add(parse(&projector(120)).unwrap(), "wlan0", t0);
        c.add(parse(&projector(0)).unwrap(), "wlan0", t0);
        assert!(c.devices(make).is_empty());
        assert_eq!(c.next_expiry(), None);
    }

    #[test]
    fn a_new_address_flushes_the_old_one() {
        let mut c = Cache::default();
        let t0 = Instant::now();
        c.add(parse(&projector(120)).unwrap(), "wlan0", t0);
        let mut p = projector(120);
        let a = p.windows(4).rposition(|w| w == [192, 0, 2, 82]).unwrap();
        p[a + 3] = 83;
        c.add(parse(&p).unwrap(), "wlan0", t0 + Duration::from_secs(1));
        let ds = c.devices(make);
        assert!(
            ds.values().all(|d| d.address.to_string() == "192.0.2.83"),
            "{ds:?}"
        );
    }

    #[test]
    fn avahis_announcement_wins_and_ours_does_not_take_it_away() {
        let mut c = Cache::default();
        let t0 = Instant::now();
        c.add(parse(&projector(120)).unwrap(), "wlan0", t0);
        let ds = c.devices(make);
        let tvs = Tvs::new();
        // Avahi has the RAOP half, ours comes after: Avahi's stays; the `_airplay._tcp` half is ours alone.
        let half = |raop: bool| ds.iter().find(|(k, _)| k.0 == raop).unwrap().1.clone();
        tvs.avahi_saw(&half(true).id, true);
        assert!(tvs.saw(half(true)));
        assert!(!tvs.saw_own(half(true), true));
        assert!(tvs.saw_own(half(false), false));
        assert_eq!(tvs.devices().len(), 1);
        // Ours runs out: the RAOP half stays (Avahi's), the other goes.
        assert!(!tvs.forget_own(&half(true).id, true));
        tvs.forget_own(&half(false).id, false);
        let d = tvs.devices().pop().expect("Avahi's half stays");
        let super::super::Control::AirPlay(info) = &d.control else {
            panic!()
        };
        assert!(info.raop.is_some() && info.ap2.is_none());
    }

    #[test]
    fn queries_and_other_answers_are_passed_over() {
        assert_eq!(parse(&query()), None);
        // An answer about something else entirely: nothing of ours kept.
        let mut p = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0];
        rr(
            &mut p,
            &name("printer.local"),
            A,
            0x8001,
            120,
            &[192, 0, 2, 9],
        );
        let mut c = Cache::default();
        assert!(!c.add(parse(&p).unwrap(), "wlan0", Instant::now()));
        assert_eq!(c.next_expiry(), None);
    }

    #[test]
    fn the_query_asks_for_both_types() {
        let q = query();
        assert_eq!(&q[4..6], &[0, 2]);
        assert!(q.windows(5).any(|w| w == b"_raop"));
        assert!(q.windows(8).any(|w| w == b"_airplay"));
    }

    #[test]
    fn pointer_loops_and_forward_pointers_are_refused() {
        // A pointer to itself, to a later byte, past the end.
        for bad in [ptr(12), ptr(14), ptr(0x3fff)] {
            let mut p = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0];
            rr(&mut p, &bad, A, 1, 120, &[192, 0, 2, 1]);
            assert_eq!(parse(&p), None);
        }
        // Two names pointing at each other.
        let mut p = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0];
        p.extend_from_slice(&[1, b'a', 0xc0, 15, 1, b'b', 0xc0, 12]);
        assert!(read_name(&p, 16).is_none());
        // A name longer than 255 bytes.
        let long = (0..9).map(|_| "x".repeat(60)).collect::<Vec<_>>().join(".");
        assert!(read_name(&name(&long), 0).is_none());
    }

    /// Every cut, every flipped byte and a run of pseudo-random bytes of the projector's packet: no panic, and only a
    /// whole packet parses whole.
    #[test]
    fn broken_packets_never_panic() {
        let good = projector(120);
        for n in 0..good.len() {
            let _ = parse(&good[..n]);
        }
        let mut c = Cache::default();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut rand = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for i in 0..good.len() {
            for v in [0u8, 0xff, 0xc0, 0x3f, rand() as u8] {
                let mut p = good.clone();
                p[i] = v;
                if let Some(r) = parse(&p) {
                    c.add(r, "wlan0", Instant::now());
                }
            }
        }
        for _ in 0..20_000 {
            let n = (rand() % 600) as usize;
            let mut p: Vec<u8> = (0..n).map(|_| rand() as u8).collect();
            if p.len() > 3 {
                p[2] = 0x84;
                p[3] = 0;
            }
            if let Some(r) = parse(&p) {
                c.add(r, "wlan0", Instant::now());
            }
        }
        let _ = c.devices(make);
        // Counts far beyond the packet: refused, not looped over.
        let mut p = projector(120);
        p[6..12].copy_from_slice(&[0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
        assert_eq!(parse(&p), None);
    }

    #[test]
    fn records_are_bounded() {
        let mut c = Cache::default();
        let now = Instant::now();
        for i in 0..2000u32 {
            let mut p = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0];
            let inst = format!("Speaker {i}");
            rr(&mut p, &name("_airplay._tcp.local"), PTR, 1, 120 + i, &{
                let mut d = vec![inst.len() as u8];
                d.extend_from_slice(inst.as_bytes());
                d.extend_from_slice(&ptr(12));
                d
            });
            c.add(parse(&p).unwrap(), "wlan0", now);
        }
        assert!(c.kept.values().map(Vec::len).sum::<usize>() <= MAX_RECORDS);
    }
}
