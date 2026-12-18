//! A phone's calls on this computer (PROTOCOL.md 4r; docs/calls.md): the phone, a Luch receiver paired with this
//! computer whose person switched calls on for it, tells its calls on a quiet connection of its own (`want`
//! `calls`), and takes answer, decline, hangup, dial, tones and mute. Here they are `dev.luch.Calls1` on D-Bus, a
//! notification with Answer and Decline for a ringing call, and `luchctl call`.
//!
//! The voice is not Luch's business in the baseline: where this computer is also the phone's Bluetooth hands-free
//! (telephony.rs), answering and dialling go through that link and the phone sends the voice here (plan.rs decides);
//! where it is not, the command goes over Luch and the voice stays on the phone, said as "control only". voice.rs is
//! the experiment that carries the voice over Luch itself.
//!
//! A number and a name are shown to the person (D-Bus, the notification) and never written anywhere: every line
//! logged here says a call by `Call::log`, and an error that goes to the log is one of this file's own sentences.

pub mod bluez;
pub mod book;
pub mod btpair;
pub mod check;
pub mod level;
pub mod plan;
pub mod ring;
pub mod telephony;
pub mod voice;

#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

use futures_util::StreamExt;
use luch_proto::{
    calls::{self as proto, Call, CallCmd, CallVoice, Calls, CallsBt, CallsSetup, WelcomeCalls},
    msg::Message,
};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};
use zbus::{fdo, interface, object_server::SignalEmitter, Connection};

use crate::pair;
use plan::{Hands, Step};
use telephony::Telephony;

/// The object `dev.luch.Calls1` is served at, on luchd's bus name.
pub const PATH: &str = "/dev/luch/Calls1";

/// How long a command waits for the phone's refusal; silence is a yes (the next `calls` says what it did).
const ANSWER: Duration = Duration::from_millis(if cfg!(test) { 400 } else { 1500 });
/// How long the phone may take to say `ready` to `call_voice`.
const VOICE_READY: Duration = Duration::from_secs(3);
/// How long the connection may take to open, TLS and welcome included.
const OPEN_WITHIN: Duration = Duration::from_secs(5);
/// Section 3: a ping every 10 s while idle, 30 s of silence is a dead connection.
const PING: Duration = Duration::from_secs(10);
const DEAD: Duration = Duration::from_secs(30);
/// The pauses between tries to reach a phone that is listed: from 2 s, doubled, to a minute.
const RETRY_FIRST: Duration = Duration::from_secs(2);
const RETRY_MOST: Duration = Duration::from_secs(60);
/// How long the phone may take to answer `calls_setup`: at once when nobody is asked there, else its person has
/// 60 s (said by `asking`).
const SETUP_FIRST: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 10 });
const SETUP_ASKED: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 70 });
/// How long the phone may take to answer `calls_bt` `check`.
const CHECK: Duration = Duration::from_millis(if cfg!(test) { 400 } else { 3000 });
/// A phone with calls off is looked for among the receivers this often, without a connection.
const IDLE_LOOK: Duration = Duration::from_secs(30);
/// BlueZ is asked for the hands-free link at most this often per phone.
const BLUEZ_AGAIN: Duration = Duration::from_secs(60);

/// Where a phone is reached: its TLS port, the interface it was found on, and the certificate pinned for it.
#[derive(Clone)]
pub struct Target {
    pub name: String,
    pub addr: SocketAddr,
    pub ifname: Option<String>,
    pub pin: pair::Fingerprint,
}

/// What a command waits for.
enum Wait {
    /// A refusal within `ANSWER`, else it is done.
    Refusal,
    /// `call_voice`'s `ready`.
    VoiceReady,
    /// `calls_setup`'s `set` or `refused`.
    Setup,
    /// Nothing: sent, and that is all. With no message at all: only the connection is wanted (a phone with calls
    /// off said on the ask port that its setting changed).
    Sent,
}

struct Ask {
    msg: Value,
    wait: Wait,
    reply: oneshot::Sender<Result<Value, String>>,
}

struct Phone {
    name: String,
    caps: WelcomeCalls,
    calls: Vec<Call>,
    muted: bool,
    connected: bool,
    cmd: mpsc::Sender<Ask>,
    /// The call whose voice runs over Luch, and its streams.
    voice: Option<(String, voice::Session)>,
    /// Calls answered or dialled through the hands-free link here.
    hfp: HashSet<String>,
    /// When BlueZ was last asked to connect the hands-free link, and what came of it.
    bluez: Option<(Instant, String)>,
    /// Where the phone's `calls_bt` lines go while a pairing or a check listens.
    bt: Option<mpsc::Sender<Value>>,
    /// A Bluetooth pairing over Luch runs.
    pairing: bool,
    /// The phone's device in BlueZ, once a pairing found it.
    bt_device: Option<String>,
    /// The last voice check's report.
    check: Option<Value>,
    /// Pairing was offered in a notification since luchd started.
    offered: bool,
}

/// The phone's word of calls as kept here: outside `voice` nothing of Bluetooth or of the voice is its business.
fn tamed(mut caps: WelcomeCalls) -> WelcomeCalls {
    if caps.mode() != proto::VOICE {
        caps.bt_name = None;
        caps.voice = None;
    }
    caps
}

/// The next thing to send: the one the connection was opened for, then what comes.
async fn next_ask(first: &mut Option<Ask>, rx: &mut mpsc::Receiver<Ask>) -> Option<Ask> {
    match first.take() {
        Some(a) => Some(a),
        None => rx.recv().await,
    }
}

struct Inner {
    phones: Mutex<BTreeMap<String, Phone>>,
    hands: Mutex<Hands>,
    me: Option<Arc<pair::Identity>>,
    sender_id: String,
    host: String,
    /// luchd's state, where the phones are found; None in tests, which give `targets`.
    st: Option<crate::Shared>,
    targets: Mutex<HashMap<String, Target>>,
    dbus: Mutex<Option<Connection>>,
    system: Mutex<Option<Connection>>,
    telephony: Mutex<Option<Telephony>>,
    voice_on: AtomicBool,
    /// Where the copies of phones' contacts are kept (book.rs); a directory of its own in tests.
    book_dir: Option<std::path::PathBuf>,
    /// Per phone, the loudness keeping of its call's voice (level.rs) while a call is up: dropped, it stops.
    levels: Mutex<HashMap<String, oneshot::Sender<()>>>,
    /// Per phone, its ringing here (ring.rs) while a call rings in: dropped, it stops.
    rings: Mutex<HashMap<String, oneshot::Sender<()>>>,
    /// The tests' microphone and speaker in place of the real ones.
    pipes: Mutex<Option<voice::MakePipes>>,
    /// Ringing calls' notifications: (phone, call) -> the notification's id.
    notes: Mutex<HashMap<(String, String), u32>>,
    /// Receivers asked whether they are phones with calls, since they were last listed.
    probed: Mutex<HashSet<String>>,
    /// The notifications that offer Bluetooth pairing: the notification's id -> the phone.
    offers: Mutex<HashMap<u32, String>>,
    /// The tests' `pw-dump` in place of the real one.
    pw_dump: Mutex<Option<Result<Value, String>>>,
}

/// Every phone's calls, and what is done with them.
#[derive(Clone)]
pub struct Hub(Arc<Inner>);

static HUB: OnceLock<Hub> = OnceLock::new();

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where the choice of the experimental voice is kept.
fn voice_file() -> Option<std::path::PathBuf> {
    crate::config_dir().ok().map(|d| d.join("call-voice"))
}

/// Starts calls in luchd: `dev.luch.Calls1` at `PATH` on `conn`, the notifications' buttons, and the watch for
/// phones among the receivers.
pub async fn start(
    st: crate::Shared,
    conn: &Connection,
    me: Option<Arc<pair::Identity>>,
    sender_id: &str,
    host: &str,
) {
    let voice_on = std::env::var("LUCH_CALL_VOICE").is_ok_and(|v| v == "luch")
        || voice_file()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .is_some_and(|s| s.trim() == "luch");
    let hub = Hub::new(me, sender_id, host, Some(st));
    hub.0.voice_on.store(voice_on, Ordering::Relaxed);
    *lock(&hub.0.dbus) = Some(conn.clone());
    if let Err(e) = conn.object_server().at(PATH, Api(hub.clone())).await {
        eprintln!("[luchd] calls: no {PATH} on D-Bus ({e})");
    }
    let _ = HUB.set(hub.clone());
    tokio::spawn(hub.clone().buttons(conn.clone()));
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        loop {
            hub.look(false).await;
            tokio::time::sleep(Duration::from_secs(20)).await;
        }
    });
}

/// The system bus, once luchd has it: BlueZ and oFono live there.
pub fn set_system(system: &Connection) {
    if let Some(h) = HUB.get() {
        *lock(&h.0.system) = Some(system.clone());
    }
}

/// A welcome from receiver `id` (a connection's, the short query's): one with `calls` is a phone to subscribe to.
pub fn welcomed(id: &str, w: &Value) {
    if let (Some(h), true) = (HUB.get(), w["calls"].is_object()) {
        h.offer(id);
    }
}

/// The phone `id` said on the ask port (4n) that its setting for this computer changed (asks.rs checked that it is
/// the one pinned under that id): it is connected to and asked.
pub fn setup_told(id: &str) {
    if let Some(h) = HUB.get() {
        h.offer(id);
        h.wake(id);
    }
}

impl Hub {
    pub fn new(
        me: Option<Arc<pair::Identity>>,
        sender_id: &str,
        host: &str,
        st: Option<crate::Shared>,
    ) -> Hub {
        Hub(Arc::new(Inner {
            phones: Mutex::default(),
            hands: Mutex::default(),
            me,
            sender_id: sender_id.into(),
            host: host.into(),
            st,
            targets: Mutex::default(),
            dbus: Mutex::new(None),
            system: Mutex::new(None),
            telephony: Mutex::new(None),
            voice_on: AtomicBool::new(false),
            pipes: Mutex::new(None),
            notes: Mutex::default(),
            probed: Mutex::default(),
            offers: Mutex::default(),
            pw_dump: Mutex::new(None),
            levels: Mutex::default(),
            rings: Mutex::default(),
            book_dir: if cfg!(test) {
                static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                Some(std::env::temp_dir().join(format!(
                    "luch-books-{}-{}",
                    std::process::id(),
                    N.fetch_add(1, Ordering::Relaxed)
                )))
            } else {
                book::dir()
            },
        }))
    }

    /// Where phone `id` is now: listed, with a TLS port, and paired. None ends its subscription.
    async fn target(&self, id: &str) -> Option<Target> {
        let Some(st) = &self.0.st else {
            return lock(&self.0.targets).get(id).cloned();
        };
        let (name, address, ifname, port) = {
            let s = st.lock().await;
            let r = s.found.get(id)?;
            (
                r.name.clone(),
                r.address.clone(),
                r.ifname.clone(),
                crate::tls_port_of(&s, r),
            )
        };
        // Never the plain port: no TLS, no calls.
        if port == 0 {
            return None;
        }
        let pin = pair::pinned_fp(&crate::config_dir().ok()?, id)?;
        Some(Target {
            name,
            addr: SocketAddr::new(address.parse().ok()?, port),
            ifname: Some(ifname).filter(|i| !i.is_empty()),
            pin,
        })
    }

    /// Asks every paired receiver listed, once since it was listed (`again`: every one anew), whether it is a phone
    /// with calls for this computer: the TLS probe, which shows nothing there.
    async fn look(&self, again: bool) {
        let (Some(st), Some(me)) = (&self.0.st, &self.0.me) else {
            return;
        };
        let ids: Vec<String> = st.lock().await.found.keys().cloned().collect();
        {
            let mut probed = lock(&self.0.probed);
            probed.retain(|p| ids.contains(p));
            if again {
                probed.clear();
            }
        }
        if again {
            // A phone with calls off is asked anew how it stands.
            let idle: Vec<String> = lock(&self.0.phones)
                .iter()
                .filter(|(_, p)| !p.connected)
                .map(|(id, _)| id.clone())
                .collect();
            for id in idle {
                self.wake(&id);
            }
        }
        for id in ids {
            if lock(&self.0.phones).contains_key(&id) || !lock(&self.0.probed).insert(id.clone()) {
                continue;
            }
            let Some(t) = self.target(&id).await else {
                continue;
            };
            let asked = crate::probe_over(
                t.addr,
                t.ifname.as_deref(),
                Some((me.as_ref(), t.pin)),
                &self.0.sender_id,
                &self.0.host,
                OPEN_WITHIN,
            );
            match tokio::time::timeout(OPEN_WITHIN, asked).await {
                Ok(Ok(w)) if w["calls"].is_object() => self.offer(&id),
                Ok(Ok(_)) => {}
                // Not reached this time: asked again at the next look.
                _ => {
                    lock(&self.0.probed).remove(&id);
                }
            }
        }
    }

    /// Subscribes to phone `id`, unless that runs already.
    pub fn offer(&self, id: &str) {
        let (tx, rx) = mpsc::channel(8);
        {
            let mut phones = lock(&self.0.phones);
            if phones.contains_key(id) {
                return;
            }
            phones.insert(
                id.to_string(),
                Phone {
                    name: String::new(),
                    caps: WelcomeCalls::default(),
                    calls: Vec::new(),
                    muted: false,
                    connected: false,
                    cmd: tx,
                    voice: None,
                    hfp: HashSet::new(),
                    bluez: None,
                    bt: None,
                    pairing: false,
                    bt_device: None,
                    check: None,
                    offered: false,
                },
            );
        }
        tokio::spawn(self.clone().run(id.to_string(), rx));
    }

    /// Has a phone that holds no connection (calls off) connected to once more, to hear how it stands now.
    fn wake(&self, id: &str) {
        let tx = lock(&self.0.phones)
            .get(id)
            .filter(|p| !p.connected)
            .map(|p| p.cmd.clone());
        if let Some(tx) = tx {
            let (reply, _) = oneshot::channel();
            let _ = tx.try_send(Ask {
                msg: Value::Null,
                wait: Wait::Sent,
                reply,
            });
        }
    }

    /// One phone's subscription, for as long as it is listed, paired and has calls on for this computer.
    async fn run(self, id: String, mut rx: mpsc::Receiver<Ask>) {
        let mut wait = RETRY_FIRST;
        let mut first: Option<Ask> = None;
        'run: while let Some(t) = self.target(&id).await {
            match self.session(&id, &t, &mut rx, first.take()).await {
                Lost::Off => break,
                Lost::Idle => {
                    // Calls are off for this computer: no connection is held. One is made for a setup, or when
                    // the phone says on the ask port that its setting changed.
                    self.dropped(&id).await;
                    self.phones_changed().await;
                    first = loop {
                        tokio::select! {
                            a = rx.recv() => match a {
                                None => break 'run,
                                Some(a) if a.msg.is_null() || matches!(a.wait, Wait::Setup) => break Some(a),
                                Some(a) => {
                                    let _ = a.reply.send(Err(OFF_HERE.into()));
                                }
                            },
                            _ = tokio::time::sleep(IDLE_LOOK) => {
                                if self.target(&id).await.is_none() {
                                    break 'run;
                                }
                            }
                        }
                    };
                    wait = RETRY_FIRST;
                    continue;
                }
                Lost::Was(up) => {
                    if up {
                        wait = RETRY_FIRST;
                    }
                }
            }
            self.dropped(&id).await;
            // Meanwhile a command has nowhere to go.
            let until = tokio::time::Instant::now() + wait;
            loop {
                tokio::select! {
                    _ = tokio::time::sleep_until(until) => break,
                    Some(a) = rx.recv() => {
                        let _ = a.reply.send(Err("the phone is not connected now".into()));
                    }
                }
            }
            wait = (wait * 2).min(RETRY_MOST);
        }
        self.dropped(&id).await;
        // Its pairing is forgotten, or calls are off for this computer: so is the copy of its contacts.
        self.book_forget(&id);
        lock(&self.0.phones).remove(&id);
        lock(&self.0.probed).remove(&id);
        self.changed().await;
        self.phones_changed().await;
    }

    /// One connection to the phone, until it ends.
    async fn session(
        &self,
        id: &str,
        t: &Target,
        rx: &mut mpsc::Receiver<Ask>,
        mut first: Option<Ask>,
    ) -> Lost {
        let Some(me) = &self.0.me else {
            return Lost::Off;
        };
        let mut hello = crate::hello(&self.0.sender_id, &self.0.host, None, false);
        hello["want"] = json!(["calls"]);
        let opened = tokio::time::timeout(OPEN_WITHIN, async {
            let stream = crate::connect_from(t.addr, t.ifname.as_deref(), OPEN_WITHIN).await?;
            crate::open_channel(stream, &hello, Some(me.as_ref()), Some(t.pin)).await
        })
        .await;
        let Ok(Ok(mut o)) = opened else {
            if let Some(a) = first {
                let _ = a.reply.send(Err("the phone could not be reached".into()));
            }
            return Lost::Was(false);
        };
        let caps = match o.first["t"].as_str() {
            Some("welcome") => luch_proto::msg::Welcome::read(&o.first).calls,
            // It forgot the pairing: calls are not this computer's any more.
            Some("pair" | "pair_refused") => None,
            _ => return Lost::Was(false),
        };
        let Some(caps) = caps else {
            let _ = crate::send(&mut o.wr, &json!({"t": "bye"})).await;
            eprintln!("[luchd] calls: {} has them off for this computer", t.name);
            return Lost::Off;
        };
        let caps = tamed(caps);
        let mode = caps.mode().to_string();
        // A connection that was only to hear the setting has heard it.
        if first.as_ref().is_some_and(|a| a.msg.is_null()) {
            first = None;
        }
        let stay = mode != proto::OFF || first.is_some();
        if let Some(p) = lock(&self.0.phones).get_mut(id) {
            p.name = t.name.clone();
            p.caps = caps;
            p.connected = stay;
        }
        if !stay {
            let _ = crate::send(&mut o.wr, &json!({"t": "bye"})).await;
            eprintln!(
                "[luchd] calls: {} has them off for this computer (luchctl call setup)",
                t.name
            );
            return Lost::Idle;
        }
        eprintln!("[luchd] calls: subscribed to {} ({mode})", t.name);
        self.changed().await;
        self.phones_changed().await;
        if mode == proto::VOICE {
            let hub = self.clone();
            let id = id.to_string();
            tokio::spawn(async move { hub.offer_pair(&id, false).await });
        }
        // read_msg is not safe to cancel half-way through a line: its own task, the lines through a channel.
        let (ltx, mut lines) = mpsc::channel::<Value>(16);
        let mut rd = o.rd;
        let reader = tokio::spawn(async move {
            while let Ok(Some(v)) = crate::read_msg(&mut rd).await {
                if ltx.send(v).await.is_err() {
                    break;
                }
            }
        });
        let mut wr = o.wr;
        // The copy of the phone's contacts and recent calls (4r): asked for at once in voice, with the tag it has.
        let mut parts = book::Parts::default();
        if mode == proto::VOICE && crate::send(&mut wr, &self.book_get(id)).await.is_err() {
            reader.abort();
            return Lost::Was(true);
        }
        let mut pending: Option<(Ask, tokio::time::Instant)> = None;
        let mut heard = Instant::now();
        let mut ping = tokio::time::interval(PING);
        ping.tick().await;
        let mut n = 0u64;
        let end = loop {
            let deadline = pending
                .as_ref()
                .map_or_else(tokio::time::Instant::now, |p| p.1);
            tokio::select! {
                line = lines.recv() => {
                    let Some(v) = line else { break Lost::Was(true) };
                    heard = Instant::now();
                    match v["t"].as_str() {
                        Some("calls") => self.heard(id, Calls::read(&v)).await,
                        Some("ping") => {
                            if crate::send(&mut wr, &json!({"t": "pong", "n": v["n"]})).await.is_err() {
                                break Lost::Was(true);
                            }
                        }
                        Some("error") if matches!(v["for"].as_str(), Some("call_cmd" | "call_voice" | "calls_setup")) => {
                            if let Some((a, _)) = pending.take() {
                                // A voice's start is told the refusal itself: `codec` is tried again otherwise.
                                let _ = a.reply.send(match a.wait {
                                    Wait::VoiceReady => Ok(v),
                                    _ => Err(proto::refusal(&v)),
                                });
                            }
                        }
                        // A refusal of calls_bt goes where its lines go, as a failure.
                        Some("error") if v["for"] == "calls_bt" => {
                            let reason = if v["code"] == "not_allowed" { "no_permission" } else { "refused" };
                            self.bt_line(id, CallsBt::failed(reason, &proto::refusal(&v)).to_value());
                        }
                        Some("calls_bt") => self.bt_line(id, v),
                        Some("contacts") => match v["state"].as_str() {
                            Some("list") => {
                                if let Some(b) = parts.add(&v) {
                                    self.book_came(id, &t.name, &b);
                                }
                            }
                            Some("changed") if crate::send(&mut wr, &self.book_get(id)).await.is_err() => {
                                break Lost::Was(true);
                            }
                            _ => {}
                        },
                        Some("error") if v["for"] == "contacts" => {
                            eprintln!(
                                "[luchd] calls: {} keeps its contacts: {}",
                                t.name,
                                proto::redact::word(v["code"].as_str().unwrap_or_default())
                            );
                        }
                        Some("calls_setup") => {
                            let m = CallsSetup::read(&v);
                            match m.state.as_deref() {
                                Some("asking") => {
                                    eprintln!("[luchd] calls: the person at {} is asked", t.name);
                                    if let Some((Ask { wait: Wait::Setup, .. }, until)) = &mut pending {
                                        *until = tokio::time::Instant::now() + SETUP_ASKED;
                                    }
                                }
                                Some(state @ ("set" | "refused")) => {
                                    let mode = self.mode_set(id, &m).await;
                                    eprintln!("[luchd] calls: {}: the setting is {} ({state})", t.name, proto::redact::word(&mode));
                                    if mode != proto::VOICE {
                                        self.book_forget(id);
                                    } else if state == "set" && crate::send(&mut wr, &self.book_get(id)).await.is_err() {
                                        break Lost::Was(true);
                                    }
                                    if matches!(pending, Some((Ask { wait: Wait::Setup, .. }, _))) {
                                        if let Some((a, _)) = pending.take() {
                                            let _ = a.reply.send(if state == "set" { Ok(v) } else { Err(m.refusal()) });
                                        }
                                    }
                                    if mode == proto::OFF {
                                        break Lost::Idle;
                                    }
                                }
                                _ => {}
                            }
                        }
                        Some("call_voice") => match (v["state"].as_str(), &pending) {
                            (Some("ready"), Some((Ask { wait: Wait::VoiceReady, .. }, _))) => {
                                if let Some((a, _)) = pending.take() {
                                    let _ = a.reply.send(Ok(v));
                                }
                            }
                            (Some("stopped"), _) => self.voice_ended(id, "the phone stopped it").await,
                            _ => {}
                        },
                        Some("bye") => break Lost::Was(true),
                        _ => {}
                    }
                }
                Some(a) = next_ask(&mut first, rx), if pending.is_none() => {
                    if a.msg.is_null() {
                        let _ = a.reply.send(Ok(Value::Null));
                        continue;
                    }
                    if crate::send(&mut wr, &a.msg).await.is_err() {
                        let _ = a.reply.send(Err("the phone is not connected now".into()));
                        break Lost::Was(true);
                    }
                    let within = match a.wait {
                        Wait::Refusal => ANSWER,
                        Wait::VoiceReady => VOICE_READY,
                        Wait::Setup => SETUP_FIRST,
                        Wait::Sent => {
                            let _ = a.reply.send(Ok(Value::Null));
                            continue;
                        }
                    };
                    pending = Some((a, tokio::time::Instant::now() + within));
                }
                _ = tokio::time::sleep_until(deadline), if pending.is_some() => {
                    if let Some((a, _)) = pending.take() {
                        let off = matches!(a.wait, Wait::Setup);
                        let _ = a.reply.send(match a.wait {
                            Wait::Refusal | Wait::Sent => Ok(Value::Null),
                            Wait::VoiceReady | Wait::Setup => Err("the phone did not answer".into()),
                        });
                        // A connection made for a setup that came to nothing is not kept.
                        if off && lock(&self.0.phones).get(id).is_some_and(|p| p.caps.mode() == proto::OFF) {
                            break Lost::Idle;
                        }
                    }
                }
                _ = ping.tick() => {
                    n += 1;
                    if heard.elapsed() > DEAD
                        || crate::send(&mut wr, &json!({"t": "ping", "n": n})).await.is_err()
                    {
                        break Lost::Was(true);
                    }
                }
            }
        };
        reader.abort();
        if let Some((a, _)) = pending.take() {
            let _ = a
                .reply
                .send(Err("the phone's connection ended before it answered".into()));
        }
        let _ = crate::send(&mut wr, &json!({"t": "bye"})).await;
        eprintln!("[luchd] calls: the connection to {} ended", t.name);
        end
    }

    /// The phone's connection is gone: nothing is known of its calls, and nothing of them is left on the screen.
    async fn dropped(&self, id: &str) {
        let had = {
            let mut phones = lock(&self.0.phones);
            let Some(p) = phones.get_mut(id) else { return };
            let had = p.connected || !p.calls.is_empty();
            p.connected = false;
            p.calls.clear();
            p.hfp.clear();
            // A pairing or a check that listens hears no more.
            p.bt = None;
            had
        };
        self.voice_ended(id, "the phone's connection ended").await;
        if had {
            self.notes(id, &[]).await;
            self.changed().await;
        }
    }

    /// The phone's calls, as it just told them.
    async fn heard(&self, id: &str, now: Calls) {
        let (name, before, voice_over) = {
            let mut phones = lock(&self.0.phones);
            let Some(p) = phones.get_mut(id) else { return };
            let before = std::mem::replace(&mut p.calls, now.calls.clone());
            p.muted = now.muted.unwrap_or(false);
            let live = |c: &str| now.calls.iter().any(|n| n.id == c && !n.ended());
            p.hfp.retain(|c| live(c));
            let over = p.voice.as_ref().is_some_and(|(c, _)| !live(c));
            (p.name.clone(), before, over)
        };
        for c in &now.calls {
            if before.iter().find(|b| b.id == c.id) != Some(c) {
                eprintln!("[luchd] calls: {name}: {}", c.log());
            }
        }
        if voice_over {
            self.voice_ended(id, "the call ended").await;
        }
        // A call up: its voice, where it comes here over hands-free, kept at a common loudness (level.rs).
        let up = now.calls.iter().any(|c| c.state == proto::ACTIVE);
        let address = lock(&self.0.phones).get(id).and_then(|p| {
            p.bt_device
                .as_deref()?
                .rsplit_once("dev_")
                .map(|(_, a)| a.to_string())
        });
        let start = {
            let mut levels = lock(&self.0.levels);
            if !up {
                levels.remove(id);
                None
            } else if levels.contains_key(id) || cfg!(test) {
                None
            } else {
                let (tx, rx) = oneshot::channel();
                levels.insert(id.to_string(), tx);
                Some(rx)
            }
        };
        if let Some(rx) = start {
            tokio::spawn(level::keep(address, rx));
        }
        // A call ringing in: this computer rings too, where it is set to tell of calls.
        let ringing = now.calls.iter().any(|c| c.state == proto::RINGING);
        let ring = {
            let mut rings = lock(&self.0.rings);
            if !ringing {
                rings.remove(id);
                None
            } else if rings.contains_key(id) || cfg!(test) {
                None
            } else {
                let (tx, rx) = oneshot::channel();
                rings.insert(id.to_string(), tx);
                Some(rx)
            }
        };
        if let Some(rx) = ring {
            tokio::spawn(ring::ring(rx));
        }
        self.notes(id, &now.calls).await;
        self.changed().await;
    }

    // ---------- notifications ----------

    async fn notifier(&self) -> Option<zbus::Proxy<'static>> {
        let conn = lock(&self.0.dbus).clone()?;
        zbus::Proxy::new(
            &conn,
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
        )
        .await
        .ok()
    }

    /// Brings the notifications of phone `id` in line with its `calls`: one for each ringing call, with Answer and
    /// Decline, gone when it rings no more; one that stays for a missed call.
    async fn notes(&self, id: &str, calls: &[Call]) {
        let (name, caps) = lock(&self.0.phones)
            .get(id)
            .map(|p| (p.name.clone(), p.caps.clone()))
            .unwrap_or_default();
        let stale: Vec<u32> = {
            let mut notes = lock(&self.0.notes);
            let gone: Vec<(String, String)> = notes
                .keys()
                .filter(|(p, c)| p == id && !calls.iter().any(|k| &k.id == c && k.ringing()))
                .cloned()
                .collect();
            gone.iter().filter_map(|k| notes.remove(k)).collect()
        };
        let wanted: Vec<(&Call, Note)> = calls
            .iter()
            .filter_map(|c| Some((c, note(&name, c, &caps)?)))
            .filter(|(c, _)| !lock(&self.0.notes).contains_key(&(id.to_string(), c.id.clone())))
            .collect();
        if stale.is_empty() && wanted.is_empty() {
            return;
        }
        let Some(proxy) = self.notifier().await else {
            return;
        };
        for nid in stale {
            let _: zbus::Result<()> = proxy.call("CloseNotification", &(nid,)).await;
        }
        for (c, n) in wanted {
            let mut hints: HashMap<&str, zbus::zvariant::Value> = HashMap::new();
            if n.ringing {
                hints.insert("urgency", zbus::zvariant::Value::U8(2));
                hints.insert("category", zbus::zvariant::Value::from("call.incoming"));
            } else {
                hints.insert("resident", zbus::zvariant::Value::Bool(true));
                hints.insert("category", zbus::zvariant::Value::from("call.unanswered"));
            }
            let shown: zbus::Result<u32> = proxy
                .call(
                    "Notify",
                    &(
                        "Luch",
                        0u32,
                        if n.ringing {
                            "call-start"
                        } else {
                            "call-missed"
                        },
                        n.summary,
                        n.body,
                        n.actions,
                        hints,
                        0i32,
                    ),
                )
                .await;
            match shown {
                Ok(nid) if n.ringing => {
                    lock(&self.0.notes).insert((id.to_string(), c.id.clone()), nid);
                }
                Ok(_) => {}
                Err(_) => eprintln!("[luchd] calls: no notification could be shown"),
            }
        }
    }

    /// Answer and Decline on a ringing call's notification: the same as the D-Bus methods.
    async fn buttons(self, conn: Connection) {
        let Ok(proxy) = zbus::Proxy::new(
            &conn,
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
        )
        .await
        else {
            return;
        };
        let Ok(mut clicks) = proxy.receive_signal("ActionInvoked").await else {
            return;
        };
        while let Some(m) = clicks.next().await {
            let Ok((nid, action)) = m.body().deserialize::<(u32, String)>() else {
                continue;
            };
            let offered = lock(&self.0.offers).remove(&nid);
            if let Some(phone) = offered {
                if matches!(action.as_str(), "pair" | "default") {
                    let hub = self.clone();
                    // What came of it is a notification of its own (pair_bluetooth).
                    tokio::spawn(async move { hub.pair_bluetooth(&phone).await });
                }
                continue;
            }
            let of = lock(&self.0.notes)
                .iter()
                .find(|(_, n)| **n == nid)
                .map(|(k, _)| k.clone());
            let Some((phone, call)) = of else { continue };
            let hub = self.clone();
            tokio::spawn(async move {
                let voice = hub.caps(&phone).is_ok_and(|c| c.mode() == proto::VOICE);
                let done = match action.as_str() {
                    // A press on the card itself answers only where this computer takes the phone's calls.
                    "default" if !voice => return,
                    "answer" | "default" => hub.answer(&phone, &call).await,
                    "decline" => hub.decline(&phone, &call).await,
                    _ => return,
                };
                if let Err(e) = done {
                    // The reason is the phone's words: for the person, not for the log.
                    eprintln!("[luchd] calls: a notification's {action} was not done");
                    if let Some(p) = hub.notifier().await {
                        let hints: HashMap<&str, zbus::zvariant::Value> = HashMap::new();
                        let _: zbus::Result<u32> = p
                            .call(
                                "Notify",
                                &(
                                    "Luch",
                                    0u32,
                                    "dialog-warning",
                                    "The call could not be taken here",
                                    crate::markup(&e),
                                    Vec::<&str>::new(),
                                    hints,
                                    -1i32,
                                ),
                            )
                            .await;
                    }
                }
            });
        }
    }

    /// A plain notification of Luch's: its id.
    async fn say(&self, icon: &str, summary: &str, body: &str, actions: &[&str]) -> Option<u32> {
        let p = self.notifier().await?;
        let hints: HashMap<&str, zbus::zvariant::Value> = HashMap::new();
        p.call(
            "Notify",
            &(
                "Luch",
                0u32,
                icon,
                summary,
                crate::markup(body),
                actions,
                hints,
                -1i32,
            ),
        )
        .await
        .ok()
    }

    /// Offers Bluetooth pairing for a phone in `voice` whose voice would stay on the phone: once per phone since
    /// luchd started, and again (`again`) when a call was just answered that way.
    async fn offer_pair(&self, id: &str, again: bool) {
        let (name, bt) = {
            let phones = lock(&self.0.phones);
            let Some(p) = phones.get(id) else { return };
            if p.caps.mode() != proto::VOICE || !p.connected || p.pairing || (p.offered && !again) {
                return;
            }
            (p.name.clone(), p.caps.bt_name.clone())
        };
        let (_, hands) = self.hands().await;
        // Only the phone's own gateway counts: another phone's link is not this one's.
        if hands.gateways.iter().any(|g| {
            matches!((g.name.as_deref(), bt.as_deref()), (Some(a), Some(b)) if a.trim().eq_ignore_ascii_case(b.trim()))
        }) {
            return;
        }
        if let Some(p) = lock(&self.0.phones).get_mut(id) {
            p.offered = true;
        }
        let name = match luch_proto::show::short(&name) {
            n if n.is_empty() => "the phone".to_string(),
            n => n,
        };
        let shown = self
            .say(
                "bluetooth",
                &format!("Calls from {name}: the voice stays on the phone"),
                "Pair over Bluetooth?",
                &["pair", "Pair"],
            )
            .await;
        if let Some(nid) = shown {
            lock(&self.0.offers).insert(nid, id.to_string());
        }
    }

    // ---------- the three settings ----------

    /// Takes the phone's `set` or `refused`: the setting and what the phone can do now. Gives the mode.
    async fn mode_set(&self, id: &str, m: &CallsSetup) -> String {
        let mode = {
            let mut phones = lock(&self.0.phones);
            let Some(p) = phones.get_mut(id) else {
                return String::new();
            };
            let before = p.caps.mode().to_string();
            if let Some(c) = m.calls.clone() {
                p.caps = c;
            }
            // The line's own mode is the one that counts.
            if let Some(mode) = &m.mode {
                p.caps.mode = Some(mode.clone());
            }
            p.caps = tamed(p.caps.clone());
            if p.caps.mode() != proto::VOICE {
                p.bluez = None;
                p.check = None;
            }
            if p.caps.mode() == proto::OFF {
                p.caps.can.clear();
            }
            if before != p.caps.mode() {
                p.offered = false;
            }
            p.caps.mode().to_string()
        };
        // The notifications follow what may be done now.
        self.changed().await;
        self.phones_changed().await;
        if mode == proto::VOICE {
            let hub = self.clone();
            let id = id.to_string();
            tokio::spawn(async move { hub.offer_pair(&id, false).await });
        }
        mode
    }

    /// Asks the phone for setting `mode` (`voice`, `notify` or `off`) for this computer; the phone's person is
    /// asked there when it is more than it has. Gives the setting as it is afterwards.
    pub async fn setup(&self, phone: &str, mode: &str) -> Result<String, String> {
        let want = CallsSetup::want(mode).ok_or("the setting is one of voice, notify and off")?;
        let id = self.phone(phone, "", |_| false)?;
        let tx = lock(&self.0.phones)
            .get(&id)
            .map(|p| p.cmd.clone())
            .ok_or("the phone is gone")?;
        let (reply, answer) = oneshot::channel();
        tx.send(Ask {
            msg: want.to_value(),
            wait: Wait::Setup,
            reply,
        })
        .await
        .map_err(|_| "the phone is gone".to_string())?;
        tokio::time::timeout(SETUP_FIRST + SETUP_ASKED + OPEN_WITHIN, answer)
            .await
            .map_err(|_| "the phone did not answer".to_string())?
            .map_err(|_| "the phone could not be reached".to_string())??;
        self.caps(&id).map(|c| c.mode().to_string())
    }

    // ---------- Bluetooth, paired over Luch ----------

    /// A `calls_bt` line of the phone: to the pairing or the check that listens; a bare `do: pair` with nobody
    /// listening is the phone asking this computer to begin.
    fn bt_line(&self, id: &str, v: Value) {
        let to = lock(&self.0.phones).get(id).and_then(|p| p.bt.clone());
        match to {
            Some(tx) => {
                let _ = tx.try_send(v);
            }
            None if v["do"] == "pair" => {
                let hub = self.clone();
                let id = id.to_string();
                tokio::spawn(async move { hub.pair_bluetooth(&id).await });
            }
            None => {}
        }
    }

    /// Pairs this computer's Bluetooth with the phone's over Luch (btpair.rs), brings the hands-free link up and
    /// runs the voice check. Gives a JSON report: `ok`, `paired`, `was_bonded`, `reason`, `detail`, `check`.
    pub async fn pair_bluetooth(&self, phone: &str) -> Result<String, String> {
        let id = self.phone(phone, "", |_| false)?;
        let system = lock(&self.0.system).clone();
        let (rx, bt_name) = {
            let mut phones = lock(&self.0.phones);
            let p = phones.get_mut(&id).ok_or("the phone is gone")?;
            if p.caps.mode() != proto::VOICE {
                return Err(format!("{NOT_VOICE}: luchctl call setup voice"));
            }
            if !p.connected {
                return Err("the phone is not connected now".into());
            }
            if p.pairing || p.bt.is_some() {
                return Err("a pairing with this phone runs already".into());
            }
            let (tx, rx) = mpsc::channel(32);
            p.bt = Some(tx);
            p.pairing = true;
            (rx, p.caps.bt_name.clone())
        };
        self.phones_changed().await;
        eprintln!("[luchd] calls: pairing Bluetooth with the phone over Luch");
        let (out, mut lines) = mpsc::channel::<Value>(32);
        let sender = {
            let (hub, id) = (self.clone(), id.clone());
            tokio::spawn(async move {
                while let Some(v) = lines.recv().await {
                    let _ = hub.cmd(&id, v, Wait::Sent).await;
                }
            })
        };
        let done = match &system {
            None => {
                let f = CallsBt::failed(
                    "no_bluetooth",
                    "this computer has no system bus to ask BlueZ on",
                );
                let _ = out.send(f.to_value()).await;
                drop(out);
                Err(btpair::Fail {
                    reason: "no_bluetooth",
                    detail: f.detail.unwrap_or_default(),
                })
            }
            Some(system) => {
                let gateway = {
                    let (hub, bt) = (self.clone(), bt_name.clone());
                    move || -> futures_util::future::BoxFuture<'static, bool> {
                        let (hub, bt) = (hub.clone(), bt.clone());
                        Box::pin(async move {
                            let (_, hands) = hub.hands().await;
                            plan::gateway(&hands, bt.as_deref()).is_some()
                        })
                    }
                };
                btpair::pair(
                    system,
                    out,
                    rx,
                    bt_name.as_deref(),
                    gateway,
                    btpair::Timings::real(),
                )
                .await
            }
        };
        // Everything said to the phone is on its way before anything else is.
        let _ = sender.await;
        if let Some(p) = lock(&self.0.phones).get_mut(&id) {
            p.bt = None;
            p.pairing = false;
            if let Ok(d) = &done {
                p.bt_device = Some(d.device.clone());
                p.bluez = None;
            }
        }
        let report = match done {
            Ok(d) => {
                eprintln!("[luchd] calls: Bluetooth is paired and the hands-free link is up");
                let check = self.check(&id).await;
                json!({"ok": check["ok"], "paired": true, "was_bonded": d.was_bonded, "reason": "",
                       "detail": check["reason"], "check": check})
            }
            Err(f) => {
                eprintln!("[luchd] calls: Bluetooth pairing failed ({})", f.reason);
                let report = json!({"ok": false, "reason": f.detail, "steps": []});
                self.say("dialog-warning", &check::title(&report), "", &[])
                    .await;
                json!({"ok": false, "paired": false, "was_bonded": false, "reason": f.reason,
                       "detail": f.detail, "check": Value::Null})
            }
        };
        self.phones_changed().await;
        self.changed().await;
        Ok(report.to_string())
    }

    /// The phone's answer to `calls_bt` `check`.
    async fn phone_bt(&self, id: &str) -> Result<CallsBt, String> {
        let mut rx = {
            let mut phones = lock(&self.0.phones);
            let p = phones.get_mut(id).ok_or("the phone is gone")?;
            if !p.connected {
                return Err("the phone is not connected now".into());
            }
            if p.bt.is_some() {
                return Err("a pairing with this phone runs now".into());
            }
            let (tx, rx) = mpsc::channel(8);
            p.bt = Some(tx);
            rx
        };
        let sent = self.cmd(id, CallsBt::check().to_value(), Wait::Sent).await;
        let answer = tokio::time::timeout(CHECK, async {
            while let Some(v) = rx.recv().await {
                let m = CallsBt::read(&v);
                if matches!(m.state.as_deref(), Some("connected" | "bonded" | "failed")) {
                    return Some(m);
                }
            }
            None
        })
        .await;
        if let Some(p) = lock(&self.0.phones).get_mut(id) {
            p.bt = None;
        }
        sent?;
        answer
            .ok()
            .flatten()
            .ok_or_else(|| "the phone did not say how its Bluetooth stands".to_string())
    }

    /// `pw-dump`'s JSON.
    async fn pw_dump(&self) -> Result<Value, String> {
        if let Some(fake) = lock(&self.0.pw_dump).clone() {
            return fake;
        }
        let run = tokio::process::Command::new("pw-dump")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();
        match tokio::time::timeout(Duration::from_secs(5), run).await {
            Err(_) => Err("pw-dump did not answer".into()),
            Ok(Err(e)) => Err(format!("pw-dump: {}", e.kind())),
            Ok(Ok(o)) if !o.status.success() => Err("pw-dump failed".into()),
            Ok(Ok(o)) => {
                serde_json::from_slice(&o.stdout).map_err(|_| "pw-dump's answer is not JSON".into())
            }
        }
    }

    /// The voice check of phone `id` (check.rs): kept for `Phones`, and said in a notification.
    async fn check(&self, id: &str) -> Value {
        let (bt_name, known) = lock(&self.0.phones)
            .get(id)
            .map(|p| (p.caps.bt_name.clone(), p.bt_device.clone()))
            .unwrap_or_default();
        let system = lock(&self.0.system).clone();
        let device = match &system {
            None => Err("this computer has no system bus to ask BlueZ on"),
            Some(s) => Ok(match known {
                Some(path) => btpair::device(s, Some(&path), None).await,
                None => btpair::device(s, None, bt_name.as_deref()).await,
            }),
        };
        let address = match &device {
            Ok(Some(d)) => d.address.clone(),
            _ => String::new(),
        };
        // The gateway's name is the device's, where the phone did not tell its own.
        let named = bt_name.or_else(|| match &device {
            Ok(Some(d)) if !d.alias.is_empty() => Some(d.alias.clone()),
            _ => None,
        });
        let (_, hands) = self.hands().await;
        let bluez_own = match (&system, &device) {
            (Some(s), Ok(Some(d))) => bluez::own_telephony(s, &d.path).await,
            _ => false,
        };
        // PipeWire's own telephony holding the phone's gateway is PipeWire's hands-free at work: nothing more to
        // ask. Otherwise (oFono) its card is read from pw-dump, which not every system has (ALT Atomic has not).
        let pipewire = if hands.service == Some("pipewire")
            && crate::calls::plan::gateway(&hands, named.as_deref()).is_some()
        {
            check::Step {
                step: "pipewire",
                status: check::PASS,
                detail: "PipeWire's own hands-free has the phone's link".into(),
            }
        } else {
            let dump = self.pw_dump().await;
            check::pipewire(dump.as_ref().map_err(String::as_str), &address)
        };
        let said = self.phone_bt(id).await;
        let steps = [
            check::bluetooth(device.as_ref().map(Option::as_ref).map_err(|e| *e)),
            check::telephony(&hands, named.as_deref(), bluez_own),
            pipewire,
            check::phone(said.as_ref().map_err(String::as_str)),
            check::audio(),
        ];
        let report = check::report(&steps);
        eprintln!(
            "[luchd] calls: the voice check: {}",
            steps
                .iter()
                .map(|s| format!("{} {}", s.step, s.status))
                .collect::<Vec<_>>()
                .join(", ")
        );
        if let Some(p) = lock(&self.0.phones).get_mut(id) {
            p.check = Some(report.clone());
        }
        let icon = if report["ok"] == true {
            "call-start"
        } else {
            "dialog-warning"
        };
        self.say(icon, &check::title(&report), "", &[]).await;
        self.phones_changed().await;
        report
    }

    /// Checks whether a call of `phone` would have its voice here, without a call: a JSON report (check.rs).
    pub async fn test_voice(&self, phone: &str) -> Result<String, String> {
        let id = self.phone(phone, "", |_| false)?;
        let caps = self.caps(&id)?;
        if caps.mode() != proto::VOICE {
            return Err(format!("{NOT_VOICE}: luchctl call setup voice"));
        }
        Ok(self.check(&id).await.to_string())
    }

    // ---------- what D-Bus tells ----------

    async fn phones_changed(&self) {
        let Some(conn) = lock(&self.0.dbus).clone() else {
            return;
        };
        let json = self.phones_json().await;
        if let Ok(e) = SignalEmitter::new(&conn, PATH) {
            let _ = Api::phones_changed(&e, &json).await;
        }
    }

    async fn changed(&self) {
        let Some(conn) = lock(&self.0.dbus).clone() else {
            return;
        };
        let json = self.calls_json().await;
        if let Ok(e) = SignalEmitter::new(&conn, PATH) {
            let _ = Api::calls_changed(&e, &json).await;
        }
    }

    async fn telephony(&self) -> Option<Telephony> {
        if let Some(t) = lock(&self.0.telephony).clone() {
            return Some(t);
        }
        let session = lock(&self.0.dbus).clone()?;
        let system = lock(&self.0.system).clone();
        Telephony::find(&session, system.as_ref()).await
    }

    /// The hands-free service's gateways and calls now, kept for what is told next.
    async fn hands(&self) -> (Option<Telephony>, Hands) {
        let t = self.telephony().await;
        let hands = match &t {
            Some(t) => t.hands().await,
            None => Hands::default(),
        };
        *lock(&self.0.hands) = hands.clone();
        (t, hands)
    }

    /// Every call of every phone, as `Calls` tells them.
    pub async fn calls_json(&self) -> String {
        let (_, hands) = self.hands().await;
        let phones = lock(&self.0.phones);
        let mut rows = Vec::new();
        for (id, p) in phones.iter() {
            for c in &p.calls {
                let over_luch = p.voice.as_ref().is_some_and(|(v, _)| v == &c.id);
                let (way, mut detail) =
                    plan::voice(&hands, p.caps.bt_name.as_deref(), c, over_luch);
                let (way, detail) = if p.caps.mode() != proto::VOICE {
                    ("phone", SHOWN_ONLY.to_string())
                } else {
                    if let (true, Some((_, why))) = (way == "phone", &p.bluez) {
                        detail = format!("control only: {why}");
                    }
                    if way == "phone" {
                        detail = format!(
                            "{detail}; to hear it here, pair over Bluetooth: luchctl call pair"
                        );
                    }
                    (way, detail)
                };
                let shown = plan::state(&hands, p.caps.bt_name.as_deref(), c);
                let mut row = json!({
                    "phone": id, "phone_name": p.name, "id": c.id, "state": shown, "muted": p.muted,
                    "voice": way, "voice_detail": detail,
                });
                for (k, v) in [
                    ("dir", &c.dir),
                    ("end", &c.end),
                    ("number", &c.number),
                    ("name", &c.name),
                    ("line", &c.line),
                ] {
                    if let Some(v) = v {
                        row[k] = json!(v);
                    }
                }
                rows.push(row);
            }
        }
        Value::Array(rows).to_string()
    }

    /// The phones with calls on for this computer, as `Phones` tells them.
    pub async fn phones_json(&self) -> String {
        let (_, hands) = self.hands().await;
        let over_luch = self.0.voice_on.load(Ordering::Relaxed);
        let phones = lock(&self.0.phones);
        let rows: Vec<Value> = phones
            .iter()
            .map(|(id, p)| {
                let bt = p.caps.bt_name.as_deref();
                let mode = p.caps.mode();
                let (hfp, detail) = match (plan::gateway(&hands, bt), &p.bluez) {
                    _ if mode == proto::OFF => (false, OFF_HERE.to_string()),
                    _ if mode == proto::NOTIFY => (false, SHOWN_ONLY.to_string()),
                    (Some(_), _) => (
                        true,
                        format!(
                            "this computer is the phone's Bluetooth hands-free ({})",
                            hands.service.unwrap_or("?")
                        ),
                    ),
                    (None, Some((_, why))) => (false, format!("control only: {why}; {PAIR_HINT}")),
                    (None, None) => (
                        false,
                        match plan::dial(&hands, bt) {
                            Step::Luch(why) => format!("{why}; {PAIR_HINT}"),
                            _ => String::new(),
                        },
                    ),
                };
                json!({
                    "id": id, "name": p.name, "connected": p.connected, "mode": mode, "can": p.caps.can,
                    "pairing": p.pairing, "hfp_check": p.check.clone().unwrap_or(Value::Null),
                    "voice": p.caps.voice.clone().unwrap_or_default(),
                    "voice_over_luch": over_luch && p.caps.voice_luch(),
                    "bt_name": bt.unwrap_or(""), "hfp": hfp,
                    "hfp_service": hands.service.unwrap_or(""), "hfp_detail": detail,
                })
            })
            .collect();
        Value::Array(rows).to_string()
    }

    // ---------- what is done ----------

    // ---------- the copy of a phone's contacts (4r, "Contacts and recent calls") ----------

    fn book_dir(&self) -> Option<std::path::PathBuf> {
        self.0.book_dir.clone()
    }

    /// `contacts get` with the tag of the copy held.
    fn book_get(&self, id: &str) -> Value {
        let mut m = json!({"t": "contacts", "do": "get"});
        if let Some(b) = self.book_dir().and_then(|d| book::load(&d, id)) {
            m["have"] = b.tag.into();
        }
        m
    }

    fn book_came(&self, id: &str, name: &str, b: &book::Book) {
        let Some(d) = self.book_dir() else { return };
        match book::save(&d, id, b) {
            Ok(()) => eprintln!(
                "[luchd] calls: {name}: the copy of its contacts: {}",
                b.counts()
            ),
            Err(e) => eprintln!(
                "[luchd] calls: {name}: its contacts could not be kept: {}",
                e.kind()
            ),
        }
    }

    fn book_forget(&self, id: &str) {
        if let Some(d) = self.book_dir() {
            if book::remove(&d, id) {
                eprintln!("[luchd] calls: the copy of a phone's contacts is deleted");
            }
        }
    }

    /// The copy of `phone` (its id or name; empty: the only one there is), with the phone's id.
    pub fn book(&self, phone: &str) -> Result<(String, book::Book), String> {
        let d = self
            .book_dir()
            .ok_or("no place for the copy of a phone's contacts")?;
        let id = match self.phone(phone, "", |_| true) {
            Ok(id) => id,
            // A phone away has its copy still.
            Err(e) => {
                let ids: Vec<String> = std::fs::read_dir(&d)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|f| {
                        f.file_name()
                            .to_str()?
                            .strip_suffix(".json")
                            .map(String::from)
                    })
                    .filter(|i| phone.is_empty() || i == phone)
                    .collect();
                match ids.as_slice() {
                    [one] => one.clone(),
                    _ => return Err(e),
                }
            }
        };
        let b = book::load(&d, &id).ok_or(
            "no copy of this phone's contacts yet: it comes when the phone takes calls here and may read them",
        )?;
        Ok((id, b))
    }

    /// The contacts a search finds, a JSON array of `name`, `number`, `kind`, `star`.
    pub fn find_contacts(&self, phone: &str, q: &str, limit: u32) -> Result<String, String> {
        let (_, b) = self.book(phone)?;
        Ok(
            serde_json::to_string(&book::find(&b, q, limit.clamp(1, 200) as usize))
                .unwrap_or_default(),
        )
    }

    /// The recent calls, newest first, a JSON array of `number`, `name` (the copy's), `dir`, `end`, `at`, `line`.
    pub fn recent_calls(&self, phone: &str) -> Result<String, String> {
        let (_, b) = self.book(phone)?;
        let rows: Vec<Value> = b
            .recent
            .iter()
            .flatten()
            .map(|r| {
                let mut v = serde_json::to_value(r).unwrap_or_default();
                if let Some(n) = r.number.as_deref().and_then(|n| b.name_of(n)) {
                    v["name"] = n.into();
                }
                v
            })
            .collect();
        Ok(Value::Array(rows).to_string())
    }

    /// The phone meant by `phone` (its id or its name; empty: the one that has call `call`, else the one with a
    /// call `fits`, else the only one), with its name for people's errors.
    fn phone(
        &self,
        phone: &str,
        call: &str,
        fits: impl Fn(&Call) -> bool,
    ) -> Result<String, String> {
        let phones = lock(&self.0.phones);
        if !phone.is_empty() {
            return phones
                .iter()
                .find(|(id, p)| id.as_str() == phone || p.name.eq_ignore_ascii_case(phone))
                .map(|(id, _)| id.clone())
                .ok_or_else(|| {
                    "no phone of that id or name has calls on for this computer".to_string()
                });
        }
        let one = |ids: Vec<&String>, none: &str| match ids.as_slice() {
            [id] => Ok((*id).clone()),
            [] => Err(none.to_string()),
            _ => Err("more than one phone fits: say which (its id or name)".to_string()),
        };
        if !call.is_empty() {
            let has = phones
                .iter()
                .filter(|(_, p)| p.calls.iter().any(|c| c.id == call))
                .map(|(id, _)| id)
                .collect();
            return one(has, "there is no such call now");
        }
        let fitting: Vec<&String> = phones
            .iter()
            .filter(|(_, p)| p.calls.iter().any(&fits))
            .map(|(id, _)| id)
            .collect();
        if !fitting.is_empty() {
            return one(fitting, "");
        }
        one(
            phones.keys().collect(),
            "no paired phone that tells of its calls is in reach",
        )
    }

    /// Call `call` of phone `id` (empty: its only call that `fits`), with what the phone can do.
    fn call(
        &self,
        id: &str,
        call: &str,
        fits: impl Fn(&Call) -> bool,
        none: &str,
    ) -> Result<(Call, WelcomeCalls), String> {
        let phones = lock(&self.0.phones);
        let p = phones.get(id).ok_or("the phone is gone")?;
        let c = if call.is_empty() {
            let mut all = p.calls.iter().filter(|c| fits(c));
            match (all.next(), all.next()) {
                (Some(c), None) => c,
                (None, _) => return Err(none.to_string()),
                _ => return Err("more than one call fits: say which (its id)".to_string()),
            }
        } else {
            p.calls
                .iter()
                .find(|c| c.id == call)
                .ok_or("there is no such call now")?
        };
        Ok((c.clone(), p.caps.clone()))
    }

    fn caps(&self, id: &str) -> Result<WelcomeCalls, String> {
        lock(&self.0.phones)
            .get(id)
            .map(|p| p.caps.clone())
            .ok_or_else(|| "the phone is gone".to_string())
    }

    /// Sends `msg` on the phone's connection and waits as `wait` says.
    async fn cmd(&self, id: &str, msg: Value, wait: Wait) -> Result<Value, String> {
        let tx = {
            let phones = lock(&self.0.phones);
            let p = phones.get(id).ok_or("the phone is gone")?;
            if !p.connected {
                return Err("the phone is not connected now".into());
            }
            p.cmd.clone()
        };
        let (reply, answer) = oneshot::channel();
        tx.send(Ask { msg, wait, reply })
            .await
            .map_err(|_| "the phone is not connected now".to_string())?;
        tokio::time::timeout(Duration::from_secs(8), answer)
            .await
            .map_err(|_| "the phone did not answer".to_string())?
            .map_err(|_| "the phone is not connected now".to_string())?
    }

    /// A `do` over Luch, when the phone lists it.
    async fn luch(&self, id: &str, caps: &WelcomeCalls, cmd: CallCmd) -> Result<(), String> {
        if !lock(&self.0.phones).get(id).is_some_and(|p| p.connected) {
            return Err("the phone is not connected now".into());
        }
        if !caps.can(&cmd.do_) {
            return Err(format!(
                "the phone cannot {} from a computer now (a permission is missing on it)",
                proto::redact::word(&cmd.do_)
            ));
        }
        self.cmd(id, cmd.to_value(), Wait::Refusal)
            .await
            .map(|_| ())
    }

    /// The hands-free service's state for an action on phone `id`; where the phone has no gateway there, BlueZ is
    /// asked once (per `BLUEZ_AGAIN`) to connect the hands-free link of the paired device of the phone's name.
    /// Outside `voice` nothing of Bluetooth is looked at or touched.
    async fn hands_for(&self, id: &str, caps: &WelcomeCalls) -> (Option<Telephony>, Hands) {
        if caps.mode() != proto::VOICE {
            return (None, Hands::default());
        }
        let (t, mut hands) = self.hands().await;
        let (Some(tel), Some(bt)) = (&t, caps.bt_name.as_deref()) else {
            return (t, hands);
        };
        if plan::gateway(&hands, Some(bt)).is_some() {
            if let Some(p) = lock(&self.0.phones).get_mut(id) {
                p.bluez = None;
            }
            return (t, hands);
        }
        let lately = lock(&self.0.phones)
            .get(id)
            .and_then(|p| p.bluez.as_ref().map(|b| b.0.elapsed() < BLUEZ_AGAIN))
            .unwrap_or(false);
        let system = lock(&self.0.system).clone();
        if let (false, Some(system)) = (lately, system) {
            let outcome = bluez::connect_hfp(&system, bt).await;
            if outcome == bluez::Outcome::Connected {
                // The gateway comes a moment after the profile.
                for _ in 0..4 {
                    tokio::time::sleep(Duration::from_millis(if cfg!(test) { 20 } else { 500 }))
                        .await;
                    hands = tel.hands().await;
                    if plan::gateway(&hands, Some(bt)).is_some() {
                        break;
                    }
                }
                *lock(&self.0.hands) = hands.clone();
            }
            let found = plan::gateway(&hands, Some(bt)).is_some();
            if let Some(p) = lock(&self.0.phones).get_mut(id) {
                p.bluez = (!found).then(|| (Instant::now(), outcome.words()));
            }
        }
        (t, hands)
    }

    /// Answers a ringing call: on the hands-free link when the call is there (the voice then comes to this
    /// computer), else over Luch (the voice stays on the phone, or runs over Luch where that is switched on).
    pub async fn answer(&self, phone: &str, call: &str) -> Result<(), String> {
        let id = self.phone(phone, call, Call::ringing)?;
        let (c, caps) = self.call(&id, call, Call::ringing, "no call is ringing")?;
        if !c.ringing() {
            return Err("that call is not ringing".into());
        }
        if caps.mode() != proto::VOICE {
            return Err(format!(
                "{NOT_VOICE}: to take them here, luchctl call setup voice"
            ));
        }
        let (t, hands) = self.hands_for(&id, &caps).await;
        if let (Some(t), Step::HfCall(path)) =
            (&t, plan::on_call(&hands, caps.bt_name.as_deref(), &c))
        {
            match t.answer(&path).await {
                Ok(()) => {
                    eprintln!(
                        "[luchd] calls: answered over Bluetooth hands-free: {}",
                        c.log()
                    );
                    if let Some(p) = lock(&self.0.phones).get_mut(&id) {
                        p.hfp.insert(c.id.clone());
                    }
                    return Ok(());
                }
                // The service's refusal names no number (telephony.rs).
                Err(e) => eprintln!("[luchd] calls: {e}; answering over Luch"),
            }
        }
        self.luch(&id, &caps, CallCmd::answer(&c.id)).await?;
        eprintln!("[luchd] calls: answered over Luch: {}", c.log());
        if self.0.voice_on.load(Ordering::Relaxed) && caps.voice_luch() {
            // Why not may be the phone's own words: for D-Bus (`Voice`), not for the log.
            if self.voice_start(&id, &c.id).await.is_err() {
                eprintln!(
                    "[luchd] calls: the voice did not start over Luch; it stays on the phone"
                );
            }
        }
        // Control only is never left at that: the voice is on the phone, and pairing is offered.
        let on_luch = lock(&self.0.phones)
            .get(&id)
            .is_some_and(|p| p.voice.is_some());
        if !on_luch {
            let hub = self.clone();
            tokio::spawn(async move { hub.offer_pair(&id, true).await });
        }
        Ok(())
    }

    /// Ends hands-free call of `c`, for a phone that does not end calls for a computer over Luch (a permission
    /// is missing on it) but is on this computer's hands-free link.
    async fn hf_hangup(&self, caps: &WelcomeCalls, c: &Call) -> Option<Result<(), String>> {
        if caps.mode() != proto::VOICE {
            return None;
        }
        let (t, hands) = self.hands().await;
        match (t, plan::on_call(&hands, caps.bt_name.as_deref(), c)) {
            (Some(t), Step::HfCall(path)) => Some(t.hangup(&path).await),
            _ => None,
        }
    }

    /// Declines a ringing call.
    pub async fn decline(&self, phone: &str, call: &str) -> Result<(), String> {
        let id = self.phone(phone, call, Call::ringing)?;
        let (c, caps) = self.call(&id, call, Call::ringing, "no call is ringing")?;
        if !c.ringing() {
            return Err("that call is not ringing".into());
        }
        if !caps.can("decline") {
            if let Some(done) = self.hf_hangup(&caps, &c).await {
                return done;
            }
        }
        self.luch(&id, &caps, CallCmd::decline(&c.id)).await
    }

    /// Ends call `call`; every call of the phone without one.
    pub async fn hangup(&self, phone: &str, call: &str) -> Result<(), String> {
        let live = |c: &Call| !c.ended();
        let id = self.phone(phone, call, live)?;
        if call.is_empty() {
            let caps = self.caps(&id)?;
            let done = self.luch(&id, &caps, CallCmd::hangup(None)).await;
            // A phone that cannot over Luch, or a call dialled over the hands-free link that the phone has not
            // told of yet: the link ends them.
            if done.is_err() && caps.mode() == proto::VOICE {
                let (t, hands) = self.hands().await;
                if let (Some(t), Some(g)) = (t, plan::gateway(&hands, caps.bt_name.as_deref())) {
                    return t.hangup_all(&g.path).await;
                }
            }
            return done;
        }
        let (c, caps) = self.call(&id, call, live, "there is no call")?;
        if !caps.can("hangup") {
            if let Some(done) = self.hf_hangup(&caps, &c).await {
                return done;
            }
        }
        self.luch(&id, &caps, CallCmd::hangup(Some(&c.id))).await
    }

    /// Dials `number` on the phone: through its hands-free gateway when this computer is one (the voice then comes
    /// here), else over Luch.
    pub async fn dial(&self, phone: &str, number: &str) -> Result<(), String> {
        let cmd = CallCmd::dial(number)?;
        let id = self.phone(phone, "", |_| false)?;
        let caps = self.caps(&id)?;
        let (t, hands) = self.hands_for(&id, &caps).await;
        if let (Some(t), Step::HfGateway(g)) = (&t, plan::dial(&hands, caps.bt_name.as_deref())) {
            match t.dial(&g, cmd.number.as_deref().unwrap_or_default()).await {
                Ok(()) => {
                    eprintln!("[luchd] calls: dialled over Bluetooth hands-free: {cmd:?}");
                    return Ok(());
                }
                Err(e) => eprintln!("[luchd] calls: {e}; dialling over Luch"),
            }
        }
        self.luch(&id, &caps, cmd.clone()).await?;
        eprintln!("[luchd] calls: dialled over Luch: {cmd:?}");
        Ok(())
    }

    /// DTMF tones in a call.
    pub async fn tones(&self, phone: &str, call: &str, tones: &str) -> Result<(), String> {
        let tones = proto::check_tones(tones)?;
        let talking = |c: &Call| c.state == proto::ACTIVE;
        let id = self.phone(phone, call, talking)?;
        let (c, caps) = self.call(&id, call, talking, "no call is active")?;
        let (t, hands) = self.hands_for(&id, &caps).await;
        match plan::tones(&hands, caps.bt_name.as_deref(), caps.can("tones"), &c)? {
            Step::HfGateway(g) => match t {
                Some(t) => t.tones(&g, &tones).await,
                None => Err("the Bluetooth telephony service is gone".into()),
            },
            _ => self.luch(&id, &caps, CallCmd::tones(&c.id, &tones)?).await,
        }
    }

    /// Mutes or opens the phone's microphone in its call.
    pub async fn mute(&self, phone: &str, on: bool) -> Result<(), String> {
        let id = self.phone(phone, "", |c| !c.ended())?;
        let caps = self.caps(&id)?;
        self.luch(&id, &caps, CallCmd::mute(on)).await
    }

    // ---------- the experimental voice over Luch ----------

    /// Starts the voice of call `call` over Luch: `call_voice` `start` with this computer's port, the phone's
    /// `ready` with its port and the two keys, then both streams (voice.rs).
    pub async fn voice_start(&self, id: &str, call: &str) -> Result<(), String> {
        const NOT: &str = "voice over Luch is not available";
        if !self.0.voice_on.load(Ordering::Relaxed) {
            return Err(format!(
                "{NOT}: it is experimental and switched off (VoiceOverLuch)"
            ));
        }
        let caps = self.caps(id)?;
        if !caps.voice_luch() {
            return Err(format!(
                "{NOT}: the phone cannot hand a call's voice to Luch (it needs Shizuku and a modem that allows it)"
            ));
        }
        if lock(&self.0.phones)
            .get(id)
            .is_some_and(|p| p.voice.is_some())
        {
            return Err("the voice of a call runs over Luch already".into());
        }
        let real = lock(&self.0.pipes).is_none();
        let have =
            |e: &str| gstreamer::init().is_ok() && gstreamer::ElementFactory::find(e).is_some();
        // Opus first; plain samples to a phone that carries none (an Android phone), or where there is no Opus here.
        let mut up = if real && !(have("opusenc") && have("opusdec")) {
            voice::Format::PCM
        } else {
            voice::Format::OPUS
        };
        let t = self.target(id).await.ok_or("the phone is gone")?;
        let sock = voice::socket(t.addr.ip(), t.ifname.as_deref())
            .map_err(|e| format!("{NOT}: no UDP port ({e})"))?;
        let port = sock.local_addr().map_err(|e| e.to_string())?.port();
        let answer = loop {
            let start = CallVoice::start(call, port, up.audio());
            let v = self.cmd(id, start.to_value(), Wait::VoiceReady).await?;
            if v["t"] != "error" {
                break v;
            }
            if v["code"] == "codec" && !up.pcm {
                eprintln!("[luchd] calls: the phone carries no Opus: the voice is offered as plain samples");
                up = voice::Format::PCM;
                continue;
            }
            return Err(proto::refusal(&v));
        };
        let ready = CallVoice::read(&answer);
        let stop = || async {
            let _ = self
                .cmd(id, CallVoice::stop().to_value(), Wait::Refusal)
                .await;
        };
        let Some(down) = ready.audio.as_ref().and_then(voice::Format::of) else {
            stop().await;
            return Err(format!(
                "{NOT}: the phone sends its voice in a format luchd does not play"
            ));
        };
        let missing = voice::Pipes::missing(&up, &down);
        if real && !missing.is_empty() {
            stop().await;
            return Err(format!("{NOT}: GStreamer has no {}", missing.join(", ")));
        }
        use base64::Engine;
        let b64 = |k: &Option<String>| {
            k.as_deref()
                .and_then(|k| base64::engine::general_purpose::STANDARD.decode(k).ok())
                .filter(|k| k.len() == luch_proto::crypt::KEY)
        };
        let (Some(key), Some(key_up), Some(up_port)) =
            (b64(&ready.key), b64(&ready.key_up), ready.port)
        else {
            stop().await;
            return Err(format!("{NOT}: the phone's answer has no keys"));
        };
        let phone = SocketAddr::new(t.addr.ip(), up_port);
        let pipes = match *lock(&self.0.pipes) {
            Some(f) => f(&up, &down),
            None => voice::Pipes::real(&up, &down),
        };
        let session = tokio::task::spawn_blocking(move || {
            voice::Session::start(sock, phone, &key, &key_up, up, &pipes)
        })
        .await
        .map_err(|_| format!("{NOT}: the sound did not start"))?;
        let session = match session {
            Ok(s) => s,
            Err(e) => {
                stop().await;
                return Err(e);
            }
        };
        if let Some(p) = lock(&self.0.phones).get_mut(id) {
            p.voice = Some((call.to_string(), session));
        }
        eprintln!(
            "[luchd] calls: the voice runs over Luch (experimental; up {}, down {})",
            if up.pcm { "pcm" } else { "opus" },
            if down.pcm { "pcm" } else { "opus" }
        );
        self.changed().await;
        Ok(())
    }

    /// Stops the voice over Luch of phone `id` and tells the phone.
    pub async fn voice_stop(&self, id: &str) -> Result<(), String> {
        if lock(&self.0.phones)
            .get(id)
            .is_none_or(|p| p.voice.is_none())
        {
            return Err("no call's voice runs over Luch".into());
        }
        let _ = self
            .cmd(id, CallVoice::stop().to_value(), Wait::Refusal)
            .await;
        self.voice_ended(id, "stopped here").await;
        self.changed().await;
        Ok(())
    }

    async fn voice_ended(&self, id: &str, why: &str) {
        let session = lock(&self.0.phones)
            .get_mut(id)
            .and_then(|p| p.voice.take());
        if let Some((_, s)) = session {
            eprintln!("[luchd] calls: the voice over Luch ended ({why})");
            // Stopping GStreamer and the stream's thread may take a moment.
            let _ = tokio::task::spawn_blocking(move || drop(s)).await;
        }
    }
}

/// How a subscription's connection ended.
enum Lost {
    /// The receiver says nothing of calls to this computer (no phone, or the pairing is gone): no more tries.
    Off,
    /// The phone has calls off for this computer: it stays listed, without a connection.
    Idle,
    /// Lost; true when it had been up.
    Was(bool),
}

const OFF_HERE: &str = "calls are off for this computer on the phone: luchctl call setup";
const SHOWN_ONLY: &str =
    "shown only: this computer shows this phone's calls and takes none (luchctl call setup voice)";
const NOT_VOICE: &str = "this computer does not take this phone's calls";
const PAIR_HINT: &str = "to hear calls here, pair over Bluetooth: luchctl call pair";

/// A call's notification.
#[derive(Debug, PartialEq)]
pub struct Note {
    pub summary: String,
    pub body: String,
    /// Pairs of key and label, as org.freedesktop.Notifications takes them.
    pub actions: Vec<&'static str>,
    /// Ringing: urgent, until answered; else a missed call's, which stays.
    pub ringing: bool,
}

/// Who a call is with, for a person: the contact's name, else the number, else "Unknown caller". One plain line.
pub fn who(c: &Call) -> String {
    let line = |s: &String| luch_proto::show::short(s);
    c.name
        .as_ref()
        .map(line)
        .filter(|s| !s.is_empty())
        .or_else(|| c.number.as_ref().map(line).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "Unknown caller".into())
}

/// The notification for call `c` of the phone named `phone`: one with Answer and Decline while it rings, one that
/// stays when it was missed, none otherwise. The one place a number and a name are put on the screen.
pub fn note(phone: &str, c: &Call, caps: &WelcomeCalls) -> Option<Note> {
    let phone = match luch_proto::show::short(phone) {
        p if p.is_empty() => "the phone".to_string(),
        p => p,
    };
    // The number under the name; alone it is the title already.
    let mut parts: Vec<String> = Vec::new();
    if let (Some(_), Some(n)) = (&c.name, &c.number) {
        parts.push(luch_proto::show::short(n));
    }
    if let Some(l) = &c.line {
        parts.push(luch_proto::show::short(l));
    }
    parts.push(format!("on {phone}"));
    let body = crate::markup(&parts.join(" · "));
    if c.ringing() {
        Some(Note {
            summary: format!("Incoming call: {}", who(c)),
            body,
            actions: match (caps.mode(), caps.can("decline")) {
                (proto::VOICE, _) => vec!["answer", "Answer", "decline", "Decline"],
                // Shown only: nothing is answered here.
                (_, true) => vec!["decline", "Decline"],
                _ => Vec::new(),
            },
            ringing: true,
        })
    } else if c.missed() {
        Some(Note {
            summary: format!("Missed call: {}", who(c)),
            body,
            actions: Vec::new(),
            ringing: false,
        })
    } else {
        None
    }
}

/// `dev.luch.Calls1` (docs/calls.md).
pub struct Api(pub Hub);

fn failed<T>(r: Result<T, String>) -> fdo::Result<T> {
    r.map_err(fdo::Error::Failed)
}

#[interface(name = "dev.luch.Calls1")]
impl Api {
    /// Every call of every phone, a JSON array: `phone`, `phone_name`, `id`, `state`, `dir`, `end`, `number`,
    /// `name`, `line`, `muted`, `voice` (`hfp`, `luch` or `phone`) and `voice_detail`.
    async fn calls(&self) -> String {
        self.0.calls_json().await
    }

    /// The phones that tell this computer of calls, a JSON array; `mode` is `voice`, `notify` or `off`.
    async fn phones(&self) -> String {
        self.0.phones_json().await
    }

    /// Asks the phone for the setting `mode` (`voice`, `notify`, `off`) for this computer. The phone's person is
    /// asked there when it is more than it has (up to a minute). Gives the setting as it is afterwards.
    async fn setup(&self, phone: String, mode: String) -> fdo::Result<String> {
        failed(self.0.setup(&phone, &mode).await)
    }

    /// Pairs this computer's Bluetooth with the phone's over Luch and connects hands-free, then runs the voice
    /// check (up to two and a half minutes). A JSON report.
    async fn pair_bluetooth(&self, phone: String) -> fdo::Result<String> {
        failed(self.0.pair_bluetooth(&phone).await)
    }

    /// Checks, without a call, whether the phone's calls would have their voice here. A JSON report.
    async fn test_voice(&self, phone: String) -> fdo::Result<String> {
        failed(self.0.test_voice(&phone).await)
    }

    /// The phone's contacts that `query` finds in the copy kept here (by the start of a name's words, or by digits;
    /// empty: the favourites), at most `limit` numbers: a JSON array of `name`, `number`, `kind`, `star`. `phone`:
    /// its id or name, empty for the only one.
    async fn find_contacts(&self, phone: String, query: String, limit: u32) -> fdo::Result<String> {
        failed(self.0.find_contacts(&phone, &query, limit))
    }

    /// The phone's recent calls from the copy kept here, newest first: a JSON array of `number`, `name`, `dir`,
    /// `end` (`missed`, `declined`, `answered`), `at` (Unix seconds), `line`.
    async fn recent_calls(&self, phone: String) -> fdo::Result<String> {
        failed(self.0.recent_calls(&phone))
    }

    /// Asks every paired receiver again whether it is a phone with calls on for this computer.
    async fn refresh(&self) {
        let hub = self.0.clone();
        tokio::spawn(async move { hub.look(true).await });
    }

    async fn answer(&self, phone: String, call: String) -> fdo::Result<()> {
        failed(self.0.answer(&phone, &call).await)
    }

    async fn decline(&self, phone: String, call: String) -> fdo::Result<()> {
        failed(self.0.decline(&phone, &call).await)
    }

    async fn hangup(&self, phone: String, call: String) -> fdo::Result<()> {
        failed(self.0.hangup(&phone, &call).await)
    }

    async fn dial(&self, phone: String, number: String) -> fdo::Result<()> {
        failed(self.0.dial(&phone, &number).await)
    }

    async fn send_tones(&self, phone: String, call: String, tones: String) -> fdo::Result<()> {
        failed(self.0.tones(&phone, &call, &tones).await)
    }

    async fn mute(&self, phone: String, on: bool) -> fdo::Result<()> {
        failed(self.0.mute(&phone, on).await)
    }

    /// Experimental: starts (`on`) or stops the voice of a call over Luch.
    async fn voice(&self, phone: String, call: String, on: bool) -> fdo::Result<()> {
        let live = |c: &Call| !c.ended();
        let id = failed(self.0.phone(&phone, &call, live))?;
        if !on {
            return failed(self.0.voice_stop(&id).await);
        }
        let (c, _) = failed(self.0.call(&id, &call, live, "there is no call"))?;
        failed(self.0.voice_start(&id, &c.id).await)
    }

    /// Experimental, off by default: a call answered over Luch has its voice carried over Luch too, with a phone
    /// that can (`voice` lists `luch`). Kept in `~/.config/luch/call-voice`.
    #[zbus(property)]
    fn voice_over_luch(&self) -> bool {
        self.0 .0.voice_on.load(Ordering::Relaxed)
    }

    #[zbus(property)]
    fn set_voice_over_luch(&self, on: bool) {
        self.0 .0.voice_on.store(on, Ordering::Relaxed);
        if let Some(f) = voice_file() {
            let _ = if on {
                std::fs::write(f, "luch\n")
            } else {
                std::fs::remove_file(f)
            };
        }
    }

    /// The calls changed: `calls` is what `Calls` would say now.
    #[zbus(signal)]
    async fn calls_changed(e: &SignalEmitter<'_>, calls: &str) -> zbus::Result<()>;

    /// A phone came or went, or its setting, its pairing or its voice check changed: `phones` is what `Phones`
    /// would say now.
    #[zbus(signal)]
    async fn phones_changed(e: &SignalEmitter<'_>, phones: &str) -> zbus::Result<()>;
}
