//! The TV's levels next to its name (PROTOCOL.md 4e): its volume, and its battery when it has one, for the menus.
//! A Luch receiver tells them in its welcome and pushes every change to a connected sender; one not connected is asked
//! with the short query (a probe hello: the TV shows and keeps nothing) when a menu opens (`RefreshLevels`). A Cast TV
//! is asked for its RECEIVER_STATUS, a DLNA renderer for its RenderingControl's volume and mute. Each answer is told
//! as it comes (`LevelsChanged`); none is waited for, and one that does not come in time leaves the old values.
//! What a Luch TV shows (PROTOCOL.md 4o, show.rs) comes with the same welcomes and pushes, and is told the same way:
//! a paired TV is asked over TLS with its pin, so that its welcome says what it shows and who shows it.

use std::{
    collections::HashSet,
    net::SocketAddr,
    time::{Duration, Instant},
};

use futures_util::{stream::FuturesUnordered, StreamExt};
pub use luch_proto::levels::{should_ask, Levels};
use serde_json::Value;
use zbus::{object_server::SignalEmitter, Connection};

use crate::{pair, show::Show, tv, Luch, Shared, State};

/// How long one TV is given to answer the short query: connecting and its answer together.
pub const WITHIN: Duration = Duration::from_millis(1500);

/// A Luch receiver's welcome to the short query: a probe hello, the welcome, bye (PROTOCOL.md 1b, 4e). On its plain
/// port, or with `tls` (this computer's certificate and the TV's pin) on its TLS port at `addr`, for a TV paired
/// with this computer: only that welcome says what it shows (4o). `id` and `host` are this computer's, as in every
/// hello. None when nothing like a welcome comes `within`, the connection included.
pub async fn welcome(
    addr: SocketAddr,
    ifname: Option<&str>,
    tls: Option<(&pair::Identity, pair::Fingerprint)>,
    id: &str,
    host: &str,
    within: Duration,
) -> Option<Value> {
    let w = tokio::time::timeout(
        within,
        crate::probe_over(addr, ifname, tls, id, host, within),
    )
    .await
    .ok()?
    .ok()?;
    (w["t"] == "welcome").then_some(w)
}

/// The short query of a Luch receiver, all of it `within`: a TV paired with this computer over TLS (`tls`: its TLS
/// address, this computer's certificate and the TV's pin), any other on its `plain` address. A TLS answer that is no
/// welcome or a TLS failure that is not the time running out (another certificate, a TV that asks to pair again)
/// falls back to the plain port in the time left. A plain port's welcome tells the levels, never the show, paired or
/// not (to an unpaired sender a show is only busy; a receiver that says more there is not taken at its word). The
/// welcome, and whether its show counts: only a TLS one's.
pub async fn ask_luch(
    plain: SocketAddr,
    tls: Option<(SocketAddr, &pair::Identity, pair::Fingerprint)>,
    ifname: Option<&str>,
    id: &str,
    host: &str,
    within: Duration,
) -> Option<(Value, bool)> {
    let deadline = tokio::time::Instant::now() + within;
    if let Some((at, me, pin)) = tls {
        let asked = crate::probe_over(at, ifname, Some((me, pin)), id, host, within);
        match tokio::time::timeout_at(deadline, asked).await {
            Err(_) => return None,
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::TimedOut => return None,
            Ok(Ok(w)) if w["t"] == "welcome" => return Some((w, true)),
            Ok(_) => {}
        }
    }
    let left = deadline.saturating_duration_since(tokio::time::Instant::now());
    if left.is_zero() {
        return None;
    }
    let w = welcome(plain, ifname, None, id, host, left).await?;
    Some((w, false))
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
    let w = welcome(addr, ifname, None, id, host, within).await?;
    let mut l = Levels::default();
    l.apply_welcome(&w);
    Some(l)
}

/// Applies `f` to what is known of `id`, its levels and its show, heard now (`heard`) or not; when they changed,
/// tells it (`LevelsChanged`, the tray).
async fn change(
    st: &Shared,
    conn: &Connection,
    id: &str,
    heard: bool,
    f: impl FnOnce(&mut Levels, &mut Show, Duration),
) {
    let now = {
        let mut guard = st.lock().await;
        let s = &mut *guard;
        let ago = s.heard.get(id).map_or(Duration::MAX, Instant::elapsed);
        if heard {
            s.heard.insert(id.to_string(), Instant::now());
        }
        let l = s.levels.entry(id.to_string()).or_default();
        let show = s.shows.entry(id.to_string()).or_default();
        let before = (l.clone(), show.clone());
        f(l, show, ago);
        ((l.clone(), show.clone()) != before).then(|| way_json(l, show, &s.own_id))
    };
    if let Some(json) = now {
        crate::tray::changed();
        if let Ok(e) = SignalEmitter::new(conn, luch_proto::DBUS_PATH) {
            let _ = Luch::levels_changed(&e, id, &json.to_string()).await;
        }
    }
}

/// A way's levels as `LevelsChanged` tells them, with its show (`show`, as in `Devices`) when something is shown.
fn way_json(l: &Levels, show: &Show, own_id: &str) -> Value {
    let mut v = l.to_json();
    let s = show.to_json(own_id);
    if s.get("text").is_some() {
        v["show"] = s;
    }
    v
}

/// Applies a line heard from or about `id` (a welcome, a pushed line, an answer) to what is known of it.
pub async fn update(st: &Shared, conn: &Connection, id: &str, f: impl FnOnce(&mut Levels)) {
    change(st, conn, id, true, |l, _, _| f(l)).await;
}

/// A welcome from `id` (a connection's, the short query's): its levels and what it shows.
pub async fn welcomed(st: &Shared, conn: &Connection, id: &str, w: &Value) {
    // A phone that has calls on for this computer says so here (calls/).
    crate::calls::welcomed(id, w);
    change(st, conn, id, true, |l, s, _| {
        l.apply_welcome(w);
        s.apply_welcome(w);
    })
    .await;
}

/// The short query's welcome: its levels and its show. One from a plain port (a TV not paired with this computer, or
/// a paired one whose TLS refused it: it forgot the pairing, or another certificate answers) is taken as an unpaired
/// sender sees it, as every sender does: busy or none at most, so no title, sender or buttons from it.
fn take_query(l: &mut Levels, s: &mut Show, w: &Value, counts: bool) {
    l.apply_welcome(w);
    if counts {
        s.apply_welcome(w);
    } else {
        let kind = match w["show"]["kind"].as_str() {
            Some(k @ ("busy" | "none")) => k,
            Some(_) => "busy",
            None => "none",
        };
        s.apply_welcome(&serde_json::json!({"t": "welcome", "show": {"kind": kind}}));
    }
}

/// A line a connected receiver sent: its levels when it is about them (`volume`, `device`, `stats`), its show
/// (`show_state`).
pub async fn heard(st: &Shared, conn: &Connection, id: &str, v: &Value) {
    match v["t"].as_str() {
        Some("volume" | "device" | "stats") => update(st, conn, id, |l| l.apply(v)).await,
        Some("show_state") => change(st, conn, id, true, |_, s, _| s.apply(v)).await,
        _ => {}
    }
}

/// What one way to a TV is asked, and where.
enum Ask {
    /// Its plain address, its interface, and its TLS port (0: none).
    Luch(SocketAddr, Option<String>, u16),
    Cast(tv::Device),
    Dlna(tv::Device),
}

/// What it answered.
enum Got {
    /// A welcome, and whether what it says of the show counts (not from the plain port of a paired TV).
    Welcome(Value, bool),
    Cast(Value),
    Dlna(String, Option<String>),
}

/// Who to ask now (PROTOCOL.md 4e, "Whom it asks"), each marked as asked at `now`: Luch receivers listed that speak
/// the probe (`tls_port` in their last welcome or `tls` in their TXT), Cast TVs and DLNA renderers; none this computer
/// is connected or sending to (`playing`: the ways something plays on for us), none asked in the last 5 s.
/// The same address on another port, its scope id kept (a link-local IPv6 one).
fn with_port(mut a: SocketAddr, port: u16) -> SocketAddr {
    a.set_port(port);
    a
}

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
        // An IPv6 one of either kind (a link-local one with its zone as the scope id).
        let Ok(at) = crate::at(&r.address, r.port) else {
            continue;
        };
        let ifname = Some(r.ifname.clone()).filter(|i| !i.is_empty());
        let tls_port = crate::tls_port_of(s, r);
        out.push((r.id.clone(), Ask::Luch(at, ifname, tls_port)));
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
            Ask::Luch(_, _, tls_port) => *tls_port > 0,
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
/// keeps young values and clears old ones. Returns when all answered or gave up. A Luch TV paired with this computer
/// (`ident`, and its pin) is asked on its TLS port, any other on its plain one.
pub async fn refresh(
    st: Shared,
    conn: Connection,
    tvs: std::sync::Arc<tv::Tvs>,
    http: reqwest::Client,
    ident: Option<std::sync::Arc<pair::Identity>>,
    sender_id: String,
    host: String,
) {
    let dir = crate::config_dir().ok();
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
            let pinned = dir.as_deref().and_then(|d| pair::pinned_fp(d, &id));
            let me = ident.as_deref();
            async move {
                let got = match ask {
                    Ask::Luch(addr, ifname, tls_port) => {
                        let tls = match (me, pinned) {
                            (Some(me), Some(pin)) if tls_port > 0 => {
                                Some((with_port(addr, tls_port), me, pin))
                            }
                            _ => None,
                        };
                        ask_luch(addr, tls, ifname.as_deref(), sender_id, host, WITHIN)
                            .await
                            .map(|(w, show)| Got::Welcome(w, show))
                    }
                    Ask::Cast(d) => tokio::time::timeout(WITHIN, tv::castv2::status(&d))
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .map(Got::Cast),
                    Ask::Dlna(d) => tv::dlna::levels(&d, http, WITHIN)
                        .await
                        .map(|(volume, mute)| Got::Dlna(volume, mute)),
                };
                (id, got)
            }
        })
        .collect();
    while let Some((id, got)) = all.next().await {
        st.lock().await.asking.remove(&id);
        match got {
            Some(Got::Welcome(w, counts)) => {
                change(&st, &conn, &id, true, |l, s, _| {
                    take_query(l, s, &w, counts)
                })
                .await
            }
            Some(Got::Cast(status)) => update(&st, &conn, &id, |l| l.apply_cast(&status)).await,
            Some(Got::Dlna(volume, mute)) => {
                update(&st, &conn, &id, |l| {
                    l.apply_dlna(Some(&volume), mute.as_deref())
                })
                .await
            }
            None => {
                change(&st, &conn, &id, false, |l, s, ago| {
                    l.query_failed(ago);
                    s.query_failed(ago);
                })
                .await
            }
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

/// The show of a row of `Devices`: that of its first way that shows something, as `Show::to_json` has it.
pub fn show_of_row(s: &crate::State, ways: &[tv::Entry]) -> Option<Value> {
    ways.iter()
        .filter_map(|w| s.shows.get(&w.id))
        .map(|sh| sh.to_json(&s.own_id))
        .find(|j| j.get("text").is_some())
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
                others: Vec::new(),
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
            possible: false,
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
        assert_eq!(
            of_row(&s, &ways[..1]),
            None,
            "a full battery alone shows nothing"
        );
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

    #[test]
    fn a_paired_tv_heard_only_on_its_plain_port_shows_busy_at_most() {
        let (mut l, mut s) = (Levels::default(), Show::default());
        let showing = json!({"t": "welcome", "v": 0, "volume": {"level": 20, "muted": false},
            "show": {"kind": "media", "title": "Film", "state": "playing", "from": {"id": "x", "name": "Phone"},
                     "can": ["pause", "stop"]}});
        take_query(&mut l, &mut s, &showing, true);
        assert!(s.to_json("me").get("text").is_some());
        let plain = json!({"t": "welcome", "v": 0, "volume": {"level": 35, "muted": false}, "show": {"kind": "busy"}});
        take_query(&mut l, &mut s, &plain, false);
        assert_eq!(s.to_json("me")["text"], "▶ busy");
        assert!(s
            .to_json("me")
            .get("buttons")
            .is_none_or(|b| b.as_array().is_some_and(|b| b.is_empty())));
        assert!(l.text().contains("35"));
        // Whatever more its plain port says is not taken.
        take_query(&mut l, &mut s, &showing, false);
        assert_eq!(s.to_json("me")["text"], "▶ busy");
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

    /// A paired TV whose TLS port shows another certificate is still asked on its plain port, within the one
    /// deadline: its levels count, the show it tells an unpaired sender does not.
    #[tokio::test]
    async fn a_failed_tls_query_falls_back_to_the_plain_port_for_the_levels() {
        let dir = std::env::temp_dir().join(format!("luch-fallback-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let me = pair::Identity::load(&dir).unwrap();
        let (tv, other) = (crate::tests::tv::Tv::new(), crate::tests::tv::Tv::new());
        let tls_at = tv.serve(|_, _, _, _| async {}).await;
        let (plain, rx) = receiver(
            json!({"t": "welcome", "v": 0, "volume": {"level": 35, "muted": false},
            "show": {"kind": "busy"}}),
        )
        .await;
        let t = Instant::now();
        let (w, show) = ask_luch(
            plain,
            Some((tls_at, &me, other.fp)),
            None,
            "s",
            "Linux Laptop",
            WITHIN,
        )
        .await
        .unwrap();
        assert!(t.elapsed() < WITHIN);
        assert_eq!((w["volume"]["level"].as_u64(), show), (Some(35), false));
        assert_eq!(rx.await.unwrap()["probe"], true);
        // Unpaired: the plain port, whose show never counts; a receiver that tells all there is cut to busy.
        let (plain, _rx) = receiver(json!({"t": "welcome", "v": 0, "show": {"kind": "media",
            "from": {"id": "x", "name": "Phone"}, "title": "Film", "can": ["pause", "stop"]}}))
        .await;
        let (w, show) = ask_luch(plain, None, None, "s", "Linux Laptop", WITHIN)
            .await
            .unwrap();
        assert!(!show);
        let (mut l, mut s) = (Levels::default(), Show::default());
        take_query(&mut l, &mut s, &w, show);
        assert_eq!((s.text("s"), s.buttons().len()), ("▶ busy".to_string(), 0));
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
