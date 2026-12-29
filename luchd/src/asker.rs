//! Asking another device, a computer or a phone, for its screen, to be shown here (PROTOCOL.md 4n, in luch-android;
//! asks.rs is the answering side). This computer asks as its receiver, luch-recv: with the receiver's id and
//! certificate, and only a device that receiver paired with. The device decides; on a yes it starts its usual mirror,
//! which luch-recv takes as any other.
//!
//! Who can be asked is looked for only when a person opens the list (`look`): nothing is browsed or kept meanwhile.
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    time::Duration,
};

use futures_util::StreamExt;
use luch_proto::msg::{Message, ScreenAnswer, ScreenRequest};
use serde_json::{json, Value};
use tokio::{
    io::BufReader,
    net::TcpStream,
    sync::mpsc,
    task::{AbortHandle, JoinHandle},
    time::{timeout, Instant},
};
use tokio_rustls::rustls::pki_types::ServerName;
use zbus::{message::Type as MsgType, Connection, MatchRule, MessageStream};

use crate::{discovery, i18n, pair, Receiver, AVAHI, HANDSHAKE_TIMEOUT};

/// How long senders are looked for, unless Avahi says earlier that these are all.
const LOOK: Duration = Duration::from_secs(2);
/// The question waits 60 s there; a little more here before giving up on it.
const ANSWER: Duration = Duration::from_secs(70);
/// After a yes, the mirror should come within this.
const START: Duration = Duration::from_secs(20);
/// luch-recv, started for the request, should listen within this.
const RECEIVER_UP: Duration = Duration::from_secs(10);

// ---------- who can be asked ----------

/// A device that takes requests: where it was found, and its ask port.
#[derive(Clone, Debug)]
pub struct Source {
    pub at: Receiver,
    pub port: u16,
}

/// The ask port in a sender's TXT record: none when it takes no requests for its screen (1a: `asks` without `screen`).
fn ask_port(txt: &HashMap<String, String>) -> Option<u16> {
    let screen = txt
        .get("asks")
        .is_none_or(|a| a.split(',').any(|w| w.trim() == "screen"));
    let port = txt.get("ask")?.trim().parse().ok()?;
    (screen && port > 0).then_some(port)
}

/// Each device once, by its id, without this computer's own sender (`own`); one found on several interfaces is asked
/// over the LAN's (`lan`).
fn listed(found: Vec<(Receiver, HashMap<String, String>)>, own: &str, lan: &str) -> Vec<Source> {
    let mut out: Vec<Source> = Vec::new();
    for (at, txt) in found {
        let Some(port) = ask_port(&txt).filter(|_| at.id != own) else {
            continue;
        };
        match out.iter_mut().find(|s| s.at.id == at.id) {
            Some(s) if at.ifname == lan => *s = Source { at, port },
            Some(_) => {}
            None => out.push(Source { at, port }),
        }
    }
    out
}

/// The senders announced now, as Avahi's (interface, protocol, name, domain).
async fn announced(sys: &Connection) -> zbus::Result<Vec<(i32, i32, String, String)>> {
    let rule = MatchRule::builder()
        .msg_type(MsgType::Signal)
        .sender(AVAHI)?
        .interface("org.freedesktop.Avahi.ServiceBrowser")?
        .build();
    let mut signals = MessageStream::for_match_rule(rule, sys, None).await?;
    let path = discovery::browser(sys, luch_proto::SENDER_TYPE).await?;
    let (mut out, mut seen) = (Vec::new(), HashSet::new());
    let _ = timeout(LOOK, async {
        while let Some(Ok(msg)) = signals.next().await {
            let header = msg.header();
            if header.path().map(|p| p.as_str()) != Some(path.as_str()) {
                continue;
            }
            match header.member().map(|m| m.as_str()).unwrap_or_default() {
                "ItemNew" => {
                    let item = msg
                        .body()
                        .deserialize::<(i32, i32, String, String, String, u32)>();
                    // Announced over IPv4 and IPv6 alike: resolved once.
                    if let Ok((iface, proto, name, _, domain, _)) = item {
                        if !crate::is_tunnel(&crate::ifname(iface))
                            && seen.insert((iface, name.clone()))
                        {
                            out.push((iface, proto, name, domain));
                        }
                    }
                }
                "AllForNow" | "Failure" => break,
                _ => {}
            }
        }
    })
    .await;
    discovery::free_browser(sys, &path).await;
    Ok(out)
}

/// The devices on the network that can be asked now; `own`: this computer's sender id.
pub async fn look(own: &str) -> Result<Vec<Source>, String> {
    let sys = Connection::system().await.map_err(|e| e.to_string())?;
    let names = announced(&sys).await.map_err(|e| format!("Avahi: {e}"))?;
    let resolved = names.iter().map(|(iface, proto, name, domain)| {
        let one = crate::resolve_txt(&sys, *iface, *proto, name, luch_proto::SENDER_TYPE, domain);
        timeout(HANDSHAKE_TIMEOUT, one)
    });
    let found = futures_util::future::join_all(resolved)
        .await
        .into_iter()
        .filter_map(|r| r.ok()?.ok()?.ok())
        .collect();
    Ok(listed(found, own, &crate::lan_iface()))
}

/// The certificate luch-recv (its config `dir`) paired with under the sender id `id`.
fn pin_of(dir: &Path, id: &str) -> Option<pair::Fingerprint> {
    let gate = luch_recv::gate::Gate::load(Some(dir.join("paired.json")));
    let paired = gate.paired();
    let s = paired.iter().find(|s| !id.is_empty() && s.id == id)?;
    pair::unhex(&s.fp)?.try_into().ok()
}

/// ScreenSources' rows: those that can be asked first, then by name.
pub fn rows(found: &[Source], dir: &Path, lang: &str) -> Value {
    let mut rows: Vec<(bool, String, &str)> = found
        .iter()
        .map(|s| {
            let paired = pin_of(dir, &s.at.id).is_some();
            (
                paired,
                crate::asks::clean_name(&s.at.name),
                s.at.id.as_str(),
            )
        })
        .collect();
    rows.sort_by_cached_key(|(paired, name, _)| (!paired, name.to_lowercase()));
    rows.iter()
        .map(|(paired, name, id)| {
            let mut row = json!({"id": id, "name": name, "paired": paired});
            if !paired {
                row["hint"] = json!(i18n::t(lang, "ask-pair-first"));
            }
            row
        })
        .collect()
}

// ---------- a request ----------

/// Where a request stands.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Starting this computer's receiver, connecting, sending the request.
    Connecting,
    /// The device's person is being asked.
    Asking,
    /// Yes: its mirror is on the way.
    Yes,
    /// Its mirror is here.
    Started,
    /// It said yes, but no mirror came.
    NotStarted,
    No {
        reason: String,
        retry_s: Option<u64>,
        detail: String,
    },
    /// No answer: the connection failed or broke.
    Failed(String),
    /// This computer's receiver could not be started: nobody was asked.
    NoReceiver(String),
    /// Withdrawn here.
    Cancelled,
}

fn no(reason: &str) -> State {
    State::No {
        reason: reason.into(),
        retry_s: None,
        detail: String::new(),
    }
}

/// The language of a request's words: the desktop's, as the tray's.
pub fn lang() -> &'static str {
    i18n::of_locale(&crate::update::message_locale())
}

impl State {
    /// A device's line; None for one that says nothing of the request. An `error` is a device that takes none.
    fn read(line: &Value) -> Option<State> {
        if line["t"] == "error" {
            return Some(no("unavailable"));
        }
        if line["t"] != ScreenAnswer::T {
            return None;
        }
        let a = ScreenAnswer::read(line);
        Some(match a.answer.as_str() {
            "asking" => State::Asking,
            "yes" => State::Yes,
            _ => State::No {
                reason: a.reason.unwrap_or_else(|| "unavailable".into()),
                retry_s: a.retry_s,
                detail: a.detail.unwrap_or_default(),
            },
        })
    }

    fn word(&self) -> &'static str {
        match self {
            State::Connecting => "connecting",
            State::Asking => "asking",
            State::Yes => "yes",
            State::Started => "started",
            State::NotStarted => "not_started",
            State::No { .. } => "no",
            State::Failed(_) => "failed",
            State::NoReceiver(_) => "no_receiver",
            State::Cancelled => "cancelled",
        }
    }

    /// Whether nothing comes after it.
    fn last(&self) -> bool {
        !matches!(self, State::Connecting | State::Asking | State::Yes)
    }

    /// The state in words, for the person here.
    fn text(&self, lang: &str, name: &str) -> String {
        let args = [("name", name)];
        match self {
            State::Connecting => i18n::tf(lang, "ask-connecting", &args),
            State::Asking => i18n::tf(lang, "ask-waiting", &args),
            State::Yes => i18n::tf(lang, "ask-starting", &args),
            State::Started => i18n::tf(lang, "ask-started", &args),
            State::NotStarted => i18n::tf(lang, "ask-not-started", &args),
            State::Failed(_) => i18n::tf(lang, "ask-failed", &args),
            State::NoReceiver(_) => i18n::t(lang, "ask-no-receiver"),
            State::Cancelled => i18n::tf(lang, "ask-cancelled", &args),
            State::No {
                reason,
                retry_s,
                detail,
            } => {
                let wait = retry_s.filter(|s| *s > 0).map(|s| wait(lang, s));
                let later = wait.as_deref().map(|w| [("name", name), ("wait", w)]);
                match (reason.as_str(), later) {
                    ("denied", None) => i18n::tf(lang, "ask-denied", &args),
                    ("denied", Some(a)) => i18n::tf(lang, "ask-denied-retry", &a),
                    ("never", _) => i18n::tf(lang, "ask-never", &args),
                    ("not_paired", _) => i18n::tf(lang, "ask-not-paired", &args),
                    ("busy", None) => i18n::tf(lang, "ask-busy", &args),
                    ("busy", Some(a)) => i18n::tf(lang, "ask-busy-retry", &a),
                    ("timeout", _) => i18n::tf(lang, "ask-timeout", &args),
                    ("dismissed", _) => i18n::tf(lang, "ask-dismissed", &args),
                    // A reason newer than this luchd is said by its detail.
                    (r, _) if r != "unavailable" && !detail.is_empty() => {
                        crate::asks::clean_name(detail)
                    }
                    _ => i18n::tf(lang, "ask-unavailable", &args),
                }
            }
        }
    }

    /// ScreenRequestChanged's JSON.
    fn json(&self, lang: &str, name: &str) -> Value {
        let mut v = json!({"state": self.word(), "name": name, "text": self.text(lang, name)});
        match self {
            State::No {
                reason,
                retry_s,
                detail,
            } => {
                v["reason"] = json!(reason);
                if let Some(s) = retry_s {
                    v["retry_s"] = json!(s);
                }
                if !detail.is_empty() {
                    v["detail"] = json!(detail);
                }
            }
            State::Failed(why) | State::NoReceiver(why) => v["detail"] = json!(why),
            _ => {}
        }
        v
    }
}

/// A wait: seconds under a minute, else minutes rounded up.
fn wait(lang: &str, s: u64) -> String {
    if s < 60 {
        i18n::tf(lang, "ask-seconds", &[("n", &s.to_string())])
    } else {
        i18n::tf(lang, "ask-minutes", &[("n", &s.div_ceil(60).to_string())])
    }
}

type Say = mpsc::UnboundedSender<State>;

/// The request on a connected stream: TLS as this computer's receiver (`me`), the device's certificate checked against
/// `pin` before anything is sent, then its answers; Asking goes to `say`, the last one is returned. Dropped, it closes
/// the connection, which withdraws the request.
pub async fn ask(
    stream: TcpStream,
    me: &pair::Identity,
    pin: pair::Fingerprint,
    request: &ScreenRequest,
    say: &Say,
) -> State {
    let (connector, seen) = match me.connector(Some(pin)) {
        Ok(c) => c,
        Err(e) => return State::Failed(e.to_string()),
    };
    let name = ServerName::try_from("luch").expect("a valid name");
    let tls = match timeout(HANDSHAKE_TIMEOUT, connector.connect(name, stream)).await {
        Ok(Ok(tls)) => tls,
        // Another device at its address or under its name.
        Ok(Err(_)) if seen.seen.lock().unwrap().is_some_and(|fp| fp != pin) => {
            return no("not_paired")
        }
        Ok(Err(e)) => return State::Failed(e.to_string()),
        Err(_) => return State::Failed("TLS handshake timed out".into()),
    };
    let (rd, mut wr) = tokio::io::split(tls);
    let mut rd = BufReader::new(rd);
    if let Err(e) = crate::send(&mut wr, &request.to_value()).await {
        return State::Failed(e.to_string());
    }
    loop {
        let line = match timeout(ANSWER, crate::read_msg(&mut rd)).await {
            Ok(Ok(Some(line))) => line,
            Ok(Ok(None)) => return State::Failed("closed without an answer".into()),
            Ok(Err(e)) => return State::Failed(e.to_string()),
            Err(_) => return State::Failed("no answer in time".into()),
        };
        match State::read(&line) {
            Some(State::Asking) => {
                let _ = say.send(State::Asking);
            }
            Some(last) => return last,
            None => {}
        }
    }
}

/// Whose session luch-recv shows now (its bus.rs), empty for none; an error while it does not listen.
async fn showing(conn: &Connection) -> zbus::Result<String> {
    use luch_recv::bus::{NAME, PATH};
    conn.call_method(Some(NAME), PATH, Some(NAME), "Showing", &())
        .await?
        .body()
        .deserialize()
}

/// Asks `showing` until its answer is `good`, for at most `within`.
async fn comes<F>(
    showing: impl Fn() -> F,
    good: impl Fn(zbus::Result<String>) -> bool,
    within: Duration,
) -> bool
where
    F: std::future::Future<Output = zbus::Result<String>>,
{
    let until = Instant::now() + within;
    loop {
        if good(showing().await) {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// This computer's receiver listens, started when it was off: a yes would find nobody otherwise. It stays on until
/// logout or until it is switched off.
async fn receiver_up(conn: &Connection) -> Result<(), String> {
    if showing(conn).await.is_ok() {
        return Ok(());
    }
    crate::desktop::run_receiver().await?;
    if comes(|| showing(conn), |s| s.is_ok(), RECEIVER_UP).await {
        Ok(())
    } else {
        Err("luch-recv does not answer on D-Bus".into())
    }
}

/// The whole request: its states go to `say`, the last one is returned.
async fn run(conn: &Connection, mut source: Source, say: &Say) -> State {
    let _ = say.send(State::Connecting);
    let dir = discovery::own_dir();
    let id = source.at.id.clone();
    let Some(pin) = pin_of(&dir, &id) else {
        return no("not_paired");
    };
    if let Err(why) = receiver_up(conn).await {
        return State::NoReceiver(why);
    }
    let me = match pair::Identity::receiver(&dir) {
        Ok(me) => me,
        Err(e) => return State::NoReceiver(e.to_string()),
    };
    let request = ScreenRequest {
        id: luch_recv::receiver_id(&dir),
        name: luch_recv::host_name(),
        app: Some(luch_proto::APP.into()),
    };
    let stream = match crate::reach_receiver(&mut source.at, source.port).await {
        Ok(s) => s,
        Err(e) => return State::Failed(e.to_string()),
    };
    let answer = ask(stream, &me, pin, &request, say).await;
    if answer != State::Yes {
        return answer;
    }
    let _ = say.send(State::Yes);
    if comes(
        || showing(conn),
        |s| s.is_ok_and(|shown| shown == id),
        START,
    )
    .await
    {
        State::Started
    } else {
        State::NotStarted
    }
}

/// The request under way.
pub struct Asking {
    pub id: String,
    run: AbortHandle,
    told: JoinHandle<()>,
}

impl Asking {
    pub fn start(conn: Connection, source: Source) -> Asking {
        let id = source.at.id.clone();
        let name = crate::asks::clean_name(&source.at.name);
        let (say, mut states) = mpsc::unbounded_channel();
        let bus = conn.clone();
        let run = tokio::spawn(async move {
            let last = run(&bus, source, &say).await;
            let _ = say.send(last);
        })
        .abort_handle();
        let of = id.clone();
        let told = tokio::spawn(async move {
            loop {
                // The channel closed before a last state: withdrawn.
                let state = states.recv().await.unwrap_or(State::Cancelled);
                eprintln!("[luchd] asking {name} for its screen: {state:?}");
                crate::Luch::tell_screen_request(&conn, &of, &state.json(lang(), &name)).await;
                if state.last() {
                    return;
                }
            }
        });
        Asking { id, run, told }
    }

    /// Withdraws it; Cancelled has been told when this returns.
    pub async fn withdraw(self) {
        self.run.abort();
        let _ = self.told.await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::AsyncReadExt, net::TcpListener};

    fn at(id: &str, name: &str, ifname: &str) -> Receiver {
        Receiver {
            id: id.into(),
            name: name.into(),
            model: String::new(),
            address: "192.0.2.7".into(),
            others: Vec::new(),
            ifname: ifname.into(),
            ifindex: 2,
            port: 9,
            tls_port: 0,
            service: name.into(),
        }
    }

    fn txt(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn dir() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("luch-asker-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn only_a_sender_that_takes_requests_for_its_screen_can_be_asked() {
        assert_eq!(ask_port(&txt(&[("ask", "47804")])), Some(47804));
        assert_eq!(
            ask_port(&txt(&[("ask", "5000"), ("asks", "report,screen")])),
            Some(5000)
        );
        assert_eq!(ask_port(&txt(&[("ask", "5000"), ("asks", "report")])), None);
        assert_eq!(ask_port(&txt(&[])), None);
        assert_eq!(ask_port(&txt(&[("ask", "0")])), None);
        assert_eq!(ask_port(&txt(&[("ask", "70000")])), None);
    }

    #[test]
    fn a_device_is_listed_once_over_the_lan_and_this_computer_never() {
        let ask = txt(&[("ask", "47804")]);
        let found = vec![
            (at("me", "Linux Laptop", "wlan0"), ask.clone()),
            (at("phone", "Phone", "eth1"), ask.clone()),
            (at("phone", "Phone", "wlan0"), ask.clone()),
            (at("phone", "Phone", "eth2"), ask),
            (at("old", "Old Laptop", "wlan0"), txt(&[])),
        ];
        let l = listed(found, "me", "wlan0");
        assert_eq!(l.len(), 1);
        assert_eq!(
            (l[0].at.id.as_str(), l[0].at.ifname.as_str()),
            ("phone", "wlan0")
        );
    }

    #[test]
    fn an_unpaired_device_is_listed_after_the_paired_with_what_to_do() {
        let d = dir();
        let mut gate = luch_recv::gate::Gate::load(Some(d.join("paired.json")));
        gate.pair(&pair::hex(&[7; 32]), "phone", "Phone", 1);
        let source = |id, name| Source {
            at: at(id, name, "wlan0"),
            port: 1,
        };
        let found = [source("new", "A new laptop"), source("phone", "Phone")];
        assert_eq!(
            rows(&found, &d, "en"),
            json!([
                {"id": "phone", "name": "Phone", "paired": true},
                {"id": "new", "name": "A new laptop", "paired": false,
                 "hint": "Show something from that device here once first"},
            ])
        );
        assert_eq!(pin_of(&d, "phone"), Some([7; 32]));
        assert_eq!(pin_of(&d, ""), None);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn this_computer_asks_with_its_receivers_certificate() {
        let d = dir();
        let theirs = luch_recv::tls::Identity::load(&d).unwrap().fp;
        assert_eq!(pair::Identity::receiver(&d).unwrap().fp, theirs);
        assert!(!d.join("sender-cert.pem").exists());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn every_reason_reads_in_words() {
        let say = |v: Value| State::read(&v).unwrap().text("en", "Phone");
        let no = |reason: &str, retry: Option<u64>| {
            let mut v =
                json!({"t": "screen_answer", "answer": "no", "reason": reason, "detail": "Theirs"});
            if let Some(s) = retry {
                v["retry_s"] = json!(s);
            }
            say(v)
        };
        let mut all = HashSet::new();
        for reason in [
            "denied",
            "never",
            "not_paired",
            "busy",
            "timeout",
            "dismissed",
            "unavailable",
        ] {
            let words = no(reason, None);
            assert!(words.contains("Phone"), "{reason}: {words}");
            assert!(all.insert(words), "{reason} reads as another");
        }
        assert!(no("busy", Some(30)).contains("30 s"));
        assert!(no("denied", Some(61)).contains("2 min"));
        assert_eq!(no("on_fire", None), "Theirs");
        // An older sender, and a line that is none of ours.
        assert_eq!(
            say(json!({"t": "error", "code": "unknown", "for": "screen_request"})),
            no("unavailable", None)
        );
        assert_eq!(State::read(&json!({"t": "ping"})), None);
    }

    #[test]
    fn the_signal_carries_the_reason_and_the_words() {
        let s = State::No {
            reason: "busy".into(),
            retry_s: Some(30),
            detail: "x".into(),
        };
        let v = s.json("en", "Phone");
        assert_eq!(
            (&v["state"], &v["reason"], &v["retry_s"], &v["detail"]),
            (&json!("no"), &json!("busy"), &json!(30), &json!("x"))
        );
        assert_eq!(State::Asking.json("en", "Phone")["state"], "asking");
    }

    /// A sender under the right name with another certificate: the handshake ends there, before any request.
    #[tokio::test]
    async fn a_wrong_certificate_is_sent_nothing() {
        let d = dir();
        let me = pair::Identity::receiver(&d).unwrap();
        let other = pair::Identity::load(&d).unwrap();
        let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let to = l.local_addr().unwrap();
        let theirs = tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            match other.acceptor().unwrap().accept(s).await {
                Ok(mut tls) => {
                    let mut got = Vec::new();
                    let _ = tls.read_to_end(&mut got).await;
                    panic!("let in, and sent {got:?}");
                }
                Err(e) => e.to_string(),
            }
        });
        let (say, mut said) = mpsc::unbounded_channel();
        let stream = TcpStream::connect(to).await.unwrap();
        let request = ScreenRequest::default();
        let last = ask(stream, &me, [1; 32], &request, &say).await;
        assert_eq!(last, no("not_paired"));
        assert!(said.try_recv().is_err());
        theirs.await.unwrap();
        std::fs::remove_dir_all(d).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_mirror_that_does_not_come_is_given_up_on() {
        let since = Instant::now();
        let is_phone = |s: zbus::Result<String>| s.is_ok_and(|id| id == "phone");
        let another = || async { Ok("another".to_string()) };
        assert!(!comes(another, is_phone, START).await);
        assert!(since.elapsed() >= START);
        let phone = move || async move {
            Ok(if since.elapsed() > START + Duration::from_secs(5) {
                "phone".into()
            } else {
                String::new()
            })
        };
        assert!(comes(phone, is_phone, START).await);
    }
}
