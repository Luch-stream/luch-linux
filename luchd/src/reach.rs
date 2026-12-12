//! Reaching a receiver at one of several addresses (PROTOCOL.md 2, luch-parity spec/addresses.json `order` and
//! `fallback`): every address worth trying in the order luch_proto::addr::order gives, raced as RFC 8305 says, so
//! that one that refuses (an IPv6 address where the receiver listens on IPv4 alone, its Docker bridge's link-local
//! address) never drops the receiver.

use std::{future::Future, io, net::IpAddr, net::SocketAddr, pin::Pin, time::Duration};

use futures_util::stream::{FuturesUnordered, StreamExt};

/// How long an attempt has before the next one starts beside it (RFC 8305's Connection Attempt Delay).
pub(crate) const NEXT_AFTER: Duration = Duration::from_millis(250);

/// How soon a probe that only asks whether something answers starts the next address (`answers_any`: a second for
/// them all).
pub(crate) const PROBE_NEXT_AFTER: Duration = Duration::from_millis(100);

/// The addresses that failed, each with why, in the order they failed.
pub(crate) type Failures = Vec<(SocketAddr, io::Error)>;

/// Connects to the first of `targets` that answers: the first at once, each next one when the one before failed or
/// `next_after` after it started, whichever is first; the first connection made is kept and the attempts still
/// going are dropped (which closes them). Err: every one failed (empty `targets` included).
pub(crate) async fn race<T, F, Fut>(
    targets: &[SocketAddr],
    next_after: Duration,
    connect: F,
) -> Result<(T, SocketAddr, Failures), Failures>
where
    F: Fn(SocketAddr) -> Fut,
    T: Send,
    Fut: Future<Output = io::Result<T>> + Send,
{
    type Attempt<'a, T> = Pin<Box<dyn Future<Output = (SocketAddr, io::Result<T>)> + Send + 'a>>;
    let mut going: FuturesUnordered<Attempt<'_, T>> = FuturesUnordered::new();
    let mut failed = Failures::new();
    let mut next = targets.iter().copied();
    let start = |a: SocketAddr| -> Attempt<'_, T> {
        let f = connect(a);
        Box::pin(async move { (a, f.await) })
    };
    if let Some(a) = next.next() {
        going.push(start(a));
    }
    let mut more = targets.len() > 1;
    while !going.is_empty() {
        let tick = tokio::time::sleep(next_after);
        tokio::pin!(tick);
        tokio::select! {
            Some((a, r)) = going.next() => match r {
                Ok(t) => return Ok((t, a, failed)),
                Err(e) => {
                    failed.push((a, e));
                    // A failure starts the next at once.
                    if let Some(n) = next.next() {
                        going.push(start(n));
                    }
                }
            },
            _ = &mut tick, if more => {
                if let Some(n) = next.next() {
                    going.push(start(n));
                }
            }
        }
        more = next.len() > 0;
    }
    Err(failed)
}

/// One line for a person of every address that failed: `[::1]:47800 refused, 192.168.1.20:47800 timed out`.
pub(crate) fn said(failed: &Failures) -> String {
    failed
        .iter()
        .map(|(a, e)| format!("{a}: {e}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// This computer's own addresses with their prefixes, for luch_proto::addr::order (which of a receiver's addresses
/// are on one of its LANs, and which would go into its own container or VM bridge).
pub(crate) fn own() -> Vec<(String, IpAddr, u8)> {
    let mut out: Vec<(String, IpAddr, u8)> = crate::find::scan::interfaces()
        .into_iter()
        .map(|i| (i.name, IpAddr::V4(i.addr), i.prefix))
        .collect();
    out.extend(
        crate::find::scan::interfaces6()
            .into_iter()
            .map(|i| (i.name, IpAddr::V6(i.addr), i.prefix)),
    );
    out
}

/// Whether `address` (as kept, a zone maybe) is an IPv4 address on a subnet of one of this computer's LAN interfaces:
/// what order takes first, so nothing more is asked for it.
pub(crate) fn on_own_lan(address: &str, own: &[(String, IpAddr, u8)]) -> bool {
    let found = [(address, "")];
    let own: Vec<(&str, IpAddr, u8)> = own.iter().map(|(n, a, p)| (n.as_str(), *a, *p)).collect();
    let Some(h) = luch_proto::addr::Host::parse(address) else {
        return false;
    };
    h.ip.is_ipv4()
        && !luch_proto::addr::is_link_local(h.ip)
        && !luch_proto::addr::order(&found, &own).is_empty()
        && own
            .iter()
            .any(|(i, net, p)| !luch_proto::addr::not_a_lan(i) && same_net(h.ip, *net, *p))
}

fn same_net(a: IpAddr, b: IpAddr, prefix: u8) -> bool {
    match (a, b) {
        (IpAddr::V4(a), IpAddr::V4(b)) => {
            let p = u32::from(prefix.min(32));
            let m = if p == 0 { 0 } else { u32::MAX << (32 - p) };
            u32::from(a) & m == u32::from(b) & m
        }
        _ => false,
    }
}

/// Every address of `found` (each with the interface it was heard on) worth trying, in order (luch_proto::addr::order
/// with this computer's own addresses).
pub(crate) fn ordered(found: &[(&str, &str)], own: &[(String, IpAddr, u8)]) -> Vec<String> {
    let own: Vec<(&str, IpAddr, u8)> = own.iter().map(|(n, a, p)| (n.as_str(), *a, *p)).collect();
    luch_proto::addr::order(found, &own)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use tokio::net::{TcpListener, TcpStream};

    /// A port on `ip` that listens (the listener kept), or that refuses (bound, then let go). None: no such family here.
    async fn target(ip: &str, listens: bool) -> Option<(SocketAddr, Option<TcpListener>)> {
        let l = TcpListener::bind((ip.parse::<IpAddr>().unwrap(), 0))
            .await
            .ok()?;
        let a = l.local_addr().unwrap();
        Some((a, listens.then_some(l)))
    }

    /// Every row of luch-parity's spec/addresses.json `fallback`, over real sockets on loopback.
    #[tokio::test]
    async fn fallback_spec() {
        let spec: serde_json::Value =
            serde_json::from_str(include_str!("../../luch-proto/src/addresses_cases.json"))
                .unwrap();
        let mut ran = 0;
        'rows: for r in spec["fallback"].as_array().unwrap() {
            let mut targets = Vec::new();
            let mut keep = Vec::new();
            for t in r["targets"].as_array().unwrap() {
                let Some((a, l)) =
                    target(t["addr"].as_str().unwrap(), t["listens"].as_bool().unwrap()).await
                else {
                    eprintln!("skipped fallback/{}: no IPv6 here", r["id"]);
                    continue 'rows;
                };
                targets.push(a);
                keep.push(l);
            }
            let t0 = Instant::now();
            let got = race(&targets, NEXT_AFTER, TcpStream::connect).await;
            let ms = t0.elapsed().as_millis() as u64;
            let ip = |a: &SocketAddr| a.ip().to_string();
            let (connected, failed) = match &got {
                Ok((_, a, f)) => (
                    serde_json::json!(ip(a)),
                    f.iter().map(|(a, _)| ip(a)).collect::<Vec<_>>(),
                ),
                Err(f) => (
                    serde_json::Value::Null,
                    f.iter().map(|(a, _)| ip(a)).collect(),
                ),
            };
            assert_eq!(connected, r["want"]["connected"], "fallback/{}", r["id"]);
            assert_eq!(
                serde_json::json!(failed),
                r["want"]["failed"],
                "fallback/{}",
                r["id"]
            );
            assert!(
                ms < r["want"]["within_ms"].as_u64().unwrap(),
                "fallback/{}: {ms} ms",
                r["id"]
            );
            ran += 1;
        }
        assert!(ran >= 1);
    }

    /// An address that never answers holds the next one back only NEXT_AFTER, not its whole timeout.
    #[tokio::test]
    async fn a_silent_address_holds_the_next_back_only_a_moment() {
        let (good, _l) = target("127.0.0.1", true).await.unwrap();
        let silent: SocketAddr = "192.0.2.1:47800".parse().unwrap();
        let t0 = Instant::now();
        let got = race(&[silent, good], Duration::from_millis(50), |a| async move {
            if a == silent {
                std::future::pending::<io::Result<TcpStream>>().await
            } else {
                TcpStream::connect(a).await
            }
        })
        .await;
        let (_, at, failed) = got.unwrap();
        assert_eq!(at, good);
        assert!(failed.is_empty());
        assert!(t0.elapsed() < Duration::from_millis(1000));
    }

    /// The field report's case: an OBS receiver on Wi-Fi announced its IPv6 address, where it did not listen, and the
    /// link-local one of its Docker bridge; this computer has a Docker bridge of its own. IPv4 first, the Docker
    /// subnet's address never tried, the rest after.
    #[test]
    fn a_docker_bridge_and_wifi() {
        let own = vec![
            ("wlan0".to_string(), "192.168.0.10".parse().unwrap(), 24),
            ("wlan0".to_string(), "2001:db8::10".parse().unwrap(), 64),
            ("docker0".to_string(), "172.17.0.1".parse().unwrap(), 16),
            ("br-3f2a9c".to_string(), "172.18.0.1".parse().unwrap(), 16),
        ];
        let found = [
            ("fe80::1c78:19ff:fe7f:d6dd", "wlan0"),
            ("2001:db8::26", "wlan0"),
            ("172.18.0.1", "wlan0"),
            ("192.168.0.26", "wlan0"),
        ];
        assert_eq!(
            ordered(&found, &own),
            [
                "192.168.0.26",
                "2001:db8::26",
                "fe80::1c78:19ff:fe7f:d6dd%wlan0"
            ]
        );
    }

    #[test]
    fn an_ipv4_address_on_a_lan_subnet_here() {
        let own = vec![
            ("wlan0".to_string(), "192.168.0.10".parse().unwrap(), 24),
            ("docker0".to_string(), "172.17.0.1".parse().unwrap(), 16),
        ];
        assert!(on_own_lan("192.168.0.26", &own));
        assert!(!on_own_lan("172.17.0.1", &own), "Docker's subnet here");
        assert!(!on_own_lan("10.0.0.5", &own), "on no subnet here");
        assert!(!on_own_lan("2001:db8::1", &own));
    }

    #[test]
    fn failures_are_said_in_one_line() {
        let f: Failures = vec![
            (
                "[::1]:47800".parse().unwrap(),
                io::Error::from(io::ErrorKind::ConnectionRefused),
            ),
            (
                "10.0.0.1:47800".parse().unwrap(),
                io::Error::new(io::ErrorKind::TimedOut, "connect timed out"),
            ),
        ];
        assert_eq!(
            said(&f),
            "[::1]:47800: connection refused; 10.0.0.1:47800: connect timed out"
        );
    }
}
