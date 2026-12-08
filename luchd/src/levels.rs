//! The TV's levels next to its name (PROTOCOL.md 4e): its volume, and its battery when it has one, for the menus.
//! A Luch receiver tells them in its welcome and pushes every change to a connected sender; one not connected is asked
//! with the short query (a probe hello: the TV shows and keeps nothing) when a menu opens (`RefreshLevels`). A Cast TV
//! is asked for its RECEIVER_STATUS, a DLNA renderer for its RenderingControl's volume and mute. Each answer is told
//! as it comes (`LevelsChanged`); none is waited for, and one that does not come in time leaves the old values.

use std::{net::SocketAddr, time::Duration};

use futures_util::{stream::FuturesUnordered, StreamExt};
pub use luch_proto::levels::Levels;
use serde_json::Value;
use zbus::{object_server::SignalEmitter, Connection};

use crate::{tv, Luch, Shared};

/// How long one TV is given to answer the short query.
pub const WITHIN: Duration = Duration::from_millis(1500);

/// A Luch receiver's levels by the short query: a probe hello on its plain port, the welcome, bye (PROTOCOL.md 1b,
/// 4e). `id` and `host` are this computer's, as in every hello. None when nothing like a welcome comes `within`.
pub async fn query(
    addr: SocketAddr,
    ifname: Option<&str>,
    id: &str,
    host: &str,
    within: Duration,
) -> Option<Levels> {
    let w = tokio::time::timeout(within, crate::probe(addr, ifname, id, host, None, within))
        .await
        .ok()?
        .ok()?;
    (w["t"] == "welcome").then(|| {
        let mut l = Levels::default();
        l.apply_welcome(&w);
        l
    })
}

/// Applies `f` to what is known of `id`; when that changed, tells it (`LevelsChanged`, the tray).
pub async fn update(st: &Shared, conn: &Connection, id: &str, f: impl FnOnce(&mut Levels)) {
    let now = {
        let mut s = st.lock().await;
        let l = s.levels.entry(id.to_string()).or_default();
        let before = l.clone();
        f(l);
        (*l != before).then(|| l.to_json())
    };
    if let Some(json) = now {
        crate::tray::changed();
        if let Ok(e) = SignalEmitter::new(conn, luch_proto::DBUS_PATH) {
            let _ = Luch::levels_changed(&e, id, &json.to_string()).await;
        }
    }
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

/// Who to ask: Luch receivers listed but not connected (a connection's pushes keep those current), Cast TVs and DLNA
/// renderers. A way already being asked is left alone, so menus opened one after another ask each TV once.
async fn whom(st: &Shared, tvs: &tv::Tvs) -> Vec<(String, Ask)> {
    let mut s = st.lock().await;
    let mut out = Vec::new();
    for r in s.found.values() {
        if s.conns.contains_key(&r.id) || !crate::listed(&s, r) {
            continue;
        }
        // The web receiver and a TV on its own Wi-Fi Direct network have no address to ask here.
        let Ok(ip) = r.address.parse::<std::net::IpAddr>() else {
            continue;
        };
        let ifname = Some(r.ifname.clone()).filter(|i| !i.is_empty());
        out.push((r.id.clone(), Ask::Luch(SocketAddr::new(ip, r.port), ifname)));
    }
    for d in tvs.devices() {
        match d.kind {
            tv::Kind::Cast => out.push((d.id.clone(), Ask::Cast(d))),
            tv::Kind::Dlna => out.push((d.id.clone(), Ask::Dlna(d))),
            _ => {}
        }
    }
    out.retain(|(id, _)| s.asking.insert(id.clone()));
    out
}

/// The short query to every TV at once; each answer is applied as it comes. Returns when all answered or gave up.
pub async fn refresh(
    st: Shared,
    conn: Connection,
    tvs: std::sync::Arc<tv::Tvs>,
    http: reqwest::Client,
    sender_id: String,
    host: String,
) {
    let asks = whom(&st, &tvs).await;
    let mut all: FuturesUnordered<_> = asks
        .into_iter()
        .map(|(id, ask)| {
            let (http, sender_id, host) = (&http, &sender_id, &host);
            async move {
                let got = match ask {
                    Ask::Luch(addr, ifname) => {
                        query(addr, ifname.as_deref(), sender_id, host, WITHIN).await
                    }
                    Ask::Cast(d) => tokio::time::timeout(WITHIN, tv::castv2::status(&d))
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .map(|status| {
                            let mut l = Levels::default();
                            l.apply_cast(&status);
                            l
                        }),
                    Ask::Dlna(d) => tokio::time::timeout(WITHIN, tv::dlna::levels(&d, http))
                        .await
                        .ok()
                        .flatten()
                        .map(|(volume, mute)| {
                            let mut l = Levels::default();
                            l.apply_dlna(Some(&volume), mute.as_deref());
                            l
                        }),
                };
                (id, got)
            }
        })
        .collect();
    while let Some((id, got)) = all.next().await {
        st.lock().await.asking.remove(&id);
        if let Some(l) = got {
            update(&st, &conn, &id, |old| *old = l).await;
        }
    }
}

/// The levels of a row of `Devices`: those of its first way that has any.
pub fn of_row(s: &crate::State, ways: &[tv::Entry]) -> Option<Value> {
    ways.iter()
        .filter_map(|w| s.levels.get(&w.id))
        .find(|l| !l.is_empty())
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
