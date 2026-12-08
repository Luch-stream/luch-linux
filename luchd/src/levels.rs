//! The TV's levels next to its name (PROTOCOL.md 4e): its volume, and its battery when it has one, for the menus.
//! A Luch receiver tells them in its welcome and pushes every change to a connected sender; one not connected is asked
//! with the short query (a probe hello: the TV shows and keeps nothing) when a menu opens (`RefreshLevels`). A Cast TV
//! is asked for its RECEIVER_STATUS, a DLNA renderer for its RenderingControl's volume and mute. Each answer is told
//! as it comes (`LevelsChanged`); none is waited for, and one that does not come in time leaves the old values.

use std::{
    collections::HashSet,
    net::SocketAddr,
    time::{Duration, Instant},
};

use futures_util::{stream::FuturesUnordered, StreamExt};
pub use luch_proto::levels::{should_ask, Levels};
use serde_json::Value;
use zbus::{object_server::SignalEmitter, Connection};

use crate::{tv, Luch, Shared, State};

/// How long one TV is given to answer the short query: connecting and its answer together.
pub const WITHIN: Duration = Duration::from_millis(1500);

/// A Luch receiver's welcome to the short query: a probe hello on its plain port, the welcome, bye (PROTOCOL.md 1b,
/// 4e). `id` and `host` are this computer's, as in every hello. None when nothing like a welcome comes `within`, the
/// connection included.
async fn welcome(
    addr: SocketAddr,
    ifname: Option<&str>,
    id: &str,
    host: &str,
    within: Duration,
) -> Option<Value> {
    let w = tokio::time::timeout(within, crate::probe(addr, ifname, id, host, None, within))
        .await
        .ok()?
        .ok()?;
    (w["t"] == "welcome").then_some(w)
}

/// A Luch receiver's levels by the short query, as a TV nothing was known of shows them (the tests' and luch-parity's
/// way in; `refresh` applies the welcome to what is known).
#[cfg_attr(not(test), allow(dead_code))]
pub async fn query(
    addr: SocketAddr,
    ifname: Option<&str>,
    id: &str,
    host: &str,
    within: Duration,
) -> Option<Levels> {
    let w = welcome(addr, ifname, id, host, within).await?;
    let mut l = Levels::default();
    l.apply_welcome(&w);
    Some(l)
}

/// Applies `f` to what is known of `id`, the values heard now (`heard`) or not; when they changed, tells it
/// (`LevelsChanged`, the tray).
async fn change(
    st: &Shared,
    conn: &Connection,
    id: &str,
    heard: bool,
    f: impl FnOnce(&mut Levels, Duration),
) {
    let now = {
        let mut s = st.lock().await;
        let ago = s.heard.get(id).map_or(Duration::MAX, Instant::elapsed);
        if heard {
            s.heard.insert(id.to_string(), Instant::now());
        }
        let l = s.levels.entry(id.to_string()).or_default();
        let before = l.clone();
        f(l, ago);
        (*l != before).then(|| l.to_json())
    };
    if let Some(json) = now {
        crate::tray::changed();
        if let Ok(e) = SignalEmitter::new(conn, luch_proto::DBUS_PATH) {
            let _ = Luch::levels_changed(&e, id, &json.to_string()).await;
        }
    }
}

/// Applies a line heard from or about `id` (a welcome, a pushed line, an answer) to what is known of it.
pub async fn update(st: &Shared, conn: &Connection, id: &str, f: impl FnOnce(&mut Levels)) {
    change(st, conn, id, true, |l, _| f(l)).await;
}

/// A line a connected receiver sent: its levels when it is about them (`volume`, `device`, `stats`).
pub async fn heard(st: &Shared, conn: &Connection, id: &str, v: &Value) {
    if matches!(v["t"].as_str(), Some("volume" | "device" | "stats")) {
        update(st, conn, id, |l| l.apply(v)).await;
    }
}

/// What one way to a TV is asked, and where.
enum Ask {
    Luch(SocketAddr, Option<String>),
    Cast(tv::Device),
    Dlna(tv::Device),
}

/// What it answered.
enum Got {
    Welcome(Value),
    Cast(Value),
    Dlna(String, Option<String>),
}

/// Who to ask now (PROTOCOL.md 4e, "Whom it asks"), each marked as asked at `now`: Luch receivers listed that speak
/// the probe (`tls_port` in their last welcome or `tls` in their TXT), Cast TVs and DLNA renderers; none this computer
/// is connected or sending to (`playing`: the ways something plays on for us), none asked in the last 5 s.
fn whom(
    s: &mut State,
    devices: Vec<tv::Device>,
    playing: &HashSet<String>,
    now: Instant,
) -> Vec<(String, Ask)> {
    let mut out = Vec::new();
    for r in s.found.values() {
        if !crate::listed(s, r) {
            continue;
        }
        // The web receiver and a TV on its own Wi-Fi Direct network have no address to ask here.
        let Ok(ip) = r.address.parse::<std::net::IpAddr>() else {
            continue;
        };
        let ifname = Some(r.ifname.clone()).filter(|i| !i.is_empty());
        out.push((r.id.clone(), Ask::Luch(SocketAddr::new(ip, r.port), ifname)));
    }
    for d in devices {
        match d.kind {
            tv::Kind::Cast => out.push((d.id.clone(), Ask::Cast(d))),
            tv::Kind::Dlna => out.push((d.id.clone(), Ask::Dlna(d))),
            _ => {}
        }
    }
    out.retain(|(id, ask)| {
        // A Cast TV or a DLNA renderer always takes its question; a Luch receiver only from 0.5 on (the probe).
        let tls = match ask {
            Ask::Luch(..) => {
                s.found.get(id).is_some_and(|r| r.tls_port > 0)
                    || s.welcomes.get(id).is_some_and(|w| w["tls_port"].is_u64())
            }
            _ => true,
        };
        let connected =
            s.conns.contains_key(id) || s.mirrors.contains_key(id) || playing.contains(id);
        let asked = s.asked.get(id).map(|t| now.saturating_duration_since(*t));
        should_ask(tls, connected, asked) && !s.asking.contains(id)
    });
    for (id, _) in &out {
        s.asked.insert(id.clone(), now);
        s.asking.insert(id.clone());
    }
    out
}

/// The short query to every TV that is to be asked, all at once; each answer is applied as it comes, each failure
/// keeps young values and clears old ones. Returns when all answered or gave up.
pub async fn refresh(
    st: Shared,
    conn: Connection,
    tvs: std::sync::Arc<tv::Tvs>,
    http: reqwest::Client,
    sender_id: String,
    host: String,
) {
    let devices = tvs.devices();
    let mut playing = HashSet::new();
    let ids: Vec<String> = {
        let s = st.lock().await;
        s.found
            .keys()
            .cloned()
            .chain(devices.iter().map(|d| d.id.clone()))
            .collect()
    };
    for id in ids {
        if tvs.with(&id, |_| ()).await.is_some() {
            playing.insert(id);
        }
    }
    let asks = whom(&mut *st.lock().await, devices, &playing, Instant::now());
    let mut all: FuturesUnordered<_> = asks
        .into_iter()
        .map(|(id, ask)| {
            let (http, sender_id, host) = (&http, &sender_id, &host);
            async move {
                let got = match ask {
                    Ask::Luch(addr, ifname) => {
                        welcome(addr, ifname.as_deref(), sender_id, host, WITHIN)
                            .await
                            .map(Got::Welcome)
                    }
                    Ask::Cast(d) => tokio::time::timeout(WITHIN, tv::castv2::status(&d))
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .map(Got::Cast),
                    Ask::Dlna(d) => tokio::time::timeout(WITHIN, tv::dlna::levels(&d, http))
                        .await
                        .ok()
                        .flatten()
                        .map(|(volume, mute)| Got::Dlna(volume, mute)),
                };
                (id, got)
            }
        })
        .collect();
    while let Some((id, got)) = all.next().await {
        st.lock().await.asking.remove(&id);
        match got {
            Some(Got::Welcome(w)) => update(&st, &conn, &id, |l| l.apply_welcome(&w)).await,
            Some(Got::Cast(status)) => update(&st, &conn, &id, |l| l.apply_cast(&status)).await,
            Some(Got::Dlna(volume, mute)) => {
                update(&st, &conn, &id, |l| {
                    l.apply_dlna(Some(&volume), mute.as_deref())
                })
                .await
            }
            None => change(&st, &conn, &id, false, |l, ago| l.query_failed(ago)).await,
        }
    }
}

/// The levels of a row of `Devices`: those of its first way that has something to show (a full battery alone
/// shows nothing, and another way's volume goes first then).
pub fn of_row(s: &crate::State, ways: &[tv::Entry]) -> Option<Value> {
    ways.iter()
        .filter_map(|w| s.levels.get(&w.id))
        .find(|l| !l.text().is_empty())
        .map(Levels::to_json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    /// A receiver on localhost answering one hello with `welcome`; it hands back the hello it got.
    async fn receiver(welcome: Value) -> (SocketAddr, tokio::task::JoinHandle<Value>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let (rd, mut wr) = s.into_split();
            let mut lines = BufReader::new(rd).lines();
            let hello: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            wr.write_all(format!("{welcome}\n").as_bytes())
                .await
                .unwrap();
            let bye = lines.next_line().await.unwrap().unwrap_or_default();
            assert_eq!(serde_json::from_str::<Value>(&bye).unwrap()["t"], "bye");
            hello
        });
        (at, task)
    }

    /// A Luch receiver found by mDNS, its TXT `tls` given as `tls_port`.
    fn found(s: &mut State, id: &str, tls_port: u16) {
        s.found.insert(
            id.to_string(),
            crate::Receiver {
                id: id.to_string(),
                name: id.to_string(),
                model: String::new(),
                address: "192.0.2.7".into(),
                ifname: String::new(),
                ifindex: 0,
                port: 47801,
                tls_port,
                service: "x".into(),
            },
        );
    }

    fn asked(s: &mut State, at: Instant) -> Vec<String> {
        let mut ids: Vec<String> = whom(s, Vec::new(), &HashSet::new(), at)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        for id in &ids {
            s.asking.remove(id); // as if each had answered at once
        }
        ids.sort();
        ids
    }

    #[test]
    fn a_full_battery_alone_leaves_the_row_to_another_way() {
        let way = |kind, id: &str| tv::Entry {
            kind,
            id: id.to_string(),
            name: "TV".into(),
            model: String::new(),
            address: "192.0.2.7".into(),
            ifname: String::new(),
            port: 0,
            can: Vec::new(),
            screen: true,
            media_last: false,
        };
        let mut s = State::default();
        let mut luch = Levels::default();
        luch.apply_welcome(&json!({"hw": {"device": {"battery": 100, "charging": true}}}));
        s.levels.insert("luch".into(), luch);
        let mut cast = Levels::default();
        cast.apply_cast(&json!({"volume": {"level": 0.35, "muted": false}}));
        s.levels.insert("cast".into(), cast);
        let ways = [way(tv::Kind::Luch, "luch"), way(tv::Kind::Cast, "cast")];
        assert_eq!(of_row(&s, &ways).unwrap()["text"], "🔊 35%");
        assert_eq!(of_row(&s, &ways[..1]), None, "a full battery alone shows nothing");
    }

    #[test]
    fn a_tv_is_asked_once_in_5_s() {
        let mut s = State::default();
        found(&mut s, "a", 47802);
        let t = Instant::now();
        assert_eq!(asked(&mut s, t), ["a"]);
        // A menu opened again, `luchctl list` in a loop: not again before its 5 s are up.
        assert!(asked(&mut s, t + Duration::from_millis(100)).is_empty());
        assert!(asked(&mut s, t + Duration::from_millis(4900)).is_empty());
        assert_eq!(asked(&mut s, t + Duration::from_secs(5)), ["a"]);
    }

    #[test]
    fn a_tv_being_asked_is_not_asked_again() {
        let mut s = State::default();
        found(&mut s, "a", 47802);
        let t = Instant::now();
        assert_eq!(whom(&mut s, Vec::new(), &HashSet::new(), t).len(), 1);
        assert!(whom(
            &mut s,
            Vec::new(),
            &HashSet::new(),
            t + Duration::from_secs(6)
        )
        .is_empty());
    }

    #[test]
    fn a_tv_this_computer_is_connected_or_sending_to_is_not_asked() {
        let mut s = State::default();
        found(&mut s, "connected", 47802);
        found(&mut s, "mirrored", 47802);
        found(&mut s, "playing", 47802);
        found(&mut s, "free", 47802);
        let (cmd, _) = tokio::sync::mpsc::channel(1);
        let (events, _) = tokio::sync::broadcast::channel(1);
        s.conns.insert(
            "connected".into(),
            crate::Conn {
                cmd,
                events,
                media: None,
                addrs: None,
            },
        );
        s.mirrors
            .insert("mirrored".into(), tokio::sync::mpsc::channel(1).0);
        let playing = HashSet::from(["playing".to_string()]);
        let got: Vec<String> = whom(&mut s, Vec::new(), &playing, Instant::now())
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(got, ["free"]);
    }

    #[test]
    fn a_receiver_older_than_0_5_is_not_asked() {
        let mut s = State::default();
        found(&mut s, "old", 0);
        found(&mut s, "txt", 47802);
        found(&mut s, "welcome", 0);
        s.welcomes
            .insert("welcome".into(), json!({"t": "welcome", "tls_port": 47802}));
        s.welcomes.insert("old".into(), json!({"t": "welcome"}));
        assert_eq!(asked(&mut s, Instant::now()), ["txt", "welcome"]);
    }

    #[tokio::test]
    async fn the_short_query_is_a_probe_and_reads_the_welcome() {
        let (at, rx) = receiver(json!({"t": "welcome", "v": 0, "id": "r", "name": "Living room TV",
            "volume": {"level": 35, "muted": false}, "hw": {"device": {"battery": 80, "charging": false}}}))
        .await;
        let l = query(at, None, "s", "Linux Laptop", WITHIN).await.unwrap();
        assert_eq!(l.text(), "🔊 35% · 🔋 80%");
        let hello = rx.await.unwrap();
        assert_eq!(
            (hello["t"].as_str(), hello["probe"].as_bool()),
            (Some("hello"), Some(true))
        );
    }

    #[tokio::test]
    async fn a_silent_receiver_is_given_up_on_quietly_and_in_time() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        // Takes the connection and says nothing, as a TV that hangs.
        let _keep = tokio::spawn(async move {
            let (_s, _) = l.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(10)).await;
        });
        let t = std::time::Instant::now();
        let within = Duration::from_millis(300);
        assert!(query(at, None, "s", "Linux Laptop", within).await.is_none());
        assert!(t.elapsed() < within + Duration::from_millis(200));
    }

    #[tokio::test]
    async fn nobody_on_the_port_is_none() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        drop(l);
        assert!(query(at, None, "s", "Linux Laptop", WITHIN).await.is_none());
    }
}
