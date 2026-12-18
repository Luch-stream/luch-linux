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
pub mod plan;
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
    calls::{self as proto, Call, CallCmd, CallVoice, Calls, VoiceAudio, WelcomeCalls},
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
    /// The tests' microphone and speaker in place of the real ones.
    pipes: Mutex<Option<fn() -> voice::Pipes>>,
    /// Ringing calls' notifications: (phone, call) -> the notification's id.
    notes: Mutex<HashMap<(String, String), u32>>,
    /// Receivers asked whether they are phones with calls, since they were last listed.
    probed: Mutex<HashSet<String>>,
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
                },
            );
        }
        tokio::spawn(self.clone().run(id.to_string(), rx));
    }

    /// One phone's subscription, for as long as it is listed, paired and has calls on for this computer.
    async fn run(self, id: String, mut rx: mpsc::Receiver<Ask>) {
        let mut wait = RETRY_FIRST;
        while let Some(t) = self.target(&id).await {
            match self.session(&id, &t, &mut rx).await {
                Lost::Off => break,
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
        lock(&self.0.phones).remove(&id);
        lock(&self.0.probed).remove(&id);
        self.changed().await;
    }

    /// One connection to the phone, until it ends.
    async fn session(&self, id: &str, t: &Target, rx: &mut mpsc::Receiver<Ask>) -> Lost {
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
        eprintln!("[luchd] calls: subscribed to {}", t.name);
        if let Some(p) = lock(&self.0.phones).get_mut(id) {
            p.name = t.name.clone();
            p.caps = caps;
            p.connected = true;
        }
        self.changed().await;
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
                        Some("error") if matches!(v["for"].as_str(), Some("call_cmd" | "call_voice")) => {
                            if let Some((a, _)) = pending.take() {
                                let _ = a.reply.send(Err(proto::refusal(&v)));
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
                Some(a) = rx.recv(), if pending.is_none() => {
                    if crate::send(&mut wr, &a.msg).await.is_err() {
                        let _ = a.reply.send(Err("the phone is not connected now".into()));
                        break Lost::Was(true);
                    }
                    let within = match a.wait {
                        Wait::Refusal => ANSWER,
                        Wait::VoiceReady => VOICE_READY,
                    };
                    pending = Some((a, tokio::time::Instant::now() + within));
                }
                _ = tokio::time::sleep_until(deadline), if pending.is_some() => {
                    if let Some((a, _)) = pending.take() {
                        let _ = a.reply.send(match a.wait {
                            Wait::Refusal => Ok(Value::Null),
                            Wait::VoiceReady => Err("the phone did not answer".into()),
                        });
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
        let name = lock(&self.0.phones)
            .get(id)
            .map(|p| p.name.clone())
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
            .filter_map(|c| Some((c, note(&name, c)?)))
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
            let of = lock(&self.0.notes)
                .iter()
                .find(|(_, n)| **n == nid)
                .map(|(k, _)| k.clone());
            let Some((phone, call)) = of else { continue };
            let hub = self.clone();
            tokio::spawn(async move {
                let done = match action.as_str() {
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

    // ---------- what D-Bus tells ----------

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
                if let (true, Some((_, why))) = (way == "phone", &p.bluez) {
                    detail = format!("control only: {why}");
                }
                let mut row = json!({
                    "phone": id, "phone_name": p.name, "id": c.id, "state": c.state, "muted": p.muted,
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
                let (hfp, detail) = match (plan::gateway(&hands, bt), &p.bluez) {
                    (Some(_), _) => (
                        true,
                        format!(
                            "this computer is the phone's Bluetooth hands-free ({})",
                            hands.service.unwrap_or("?")
                        ),
                    ),
                    (None, Some((_, why))) => (false, format!("control only: {why}")),
                    (None, None) => (
                        false,
                        match plan::dial(&hands, bt) {
                            Step::Luch(why) => why,
                            _ => String::new(),
                        },
                    ),
                };
                json!({
                    "id": id, "name": p.name, "connected": p.connected, "can": p.caps.can,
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
            "no phone has calls on for this computer (switch it on in Luch on the phone: Settings, Calls on \
             computers)",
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
    async fn hands_for(&self, id: &str, caps: &WelcomeCalls) -> (Option<Telephony>, Hands) {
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
        Ok(())
    }

    /// Ends hands-free call of `c`, for a phone that does not end calls for a computer over Luch (a permission
    /// is missing on it) but is on this computer's hands-free link.
    async fn hf_hangup(&self, caps: &WelcomeCalls, c: &Call) -> Option<Result<(), String>> {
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
            if done.is_err() {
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
        let (t, hands) = self.hands().await;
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
        let missing = voice::Pipes::missing();
        if real && !missing.is_empty() {
            return Err(format!("{NOT}: GStreamer has no {}", missing.join(", ")));
        }
        let t = self.target(id).await.ok_or("the phone is gone")?;
        let sock = voice::socket(t.addr.ip(), t.ifname.as_deref())
            .map_err(|e| format!("{NOT}: no UDP port ({e})"))?;
        let port = sock.local_addr().map_err(|e| e.to_string())?.port();
        let start = CallVoice::start(call, port, VoiceAudio::opus());
        let ready = CallVoice::read(&self.cmd(id, start.to_value(), Wait::VoiceReady).await?);
        let stop = || async {
            let _ = self
                .cmd(id, CallVoice::stop().to_value(), Wait::Refusal)
                .await;
        };
        let sound = ready.audio.clone().unwrap_or_default();
        if sound.codec != "audio/opus" || sound.rate.unwrap_or(48000) != 48000 {
            stop().await;
            return Err(format!(
                "{NOT}: the phone sends its voice in a format luchd does not play yet"
            ));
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
        let pipes = lock(&self.0.pipes).map_or_else(voice::Pipes::real, |f| f());
        let session = tokio::task::spawn_blocking(move || {
            voice::Session::start(sock, phone, &key, &key_up, &pipes)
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
        eprintln!("[luchd] calls: the voice runs over Luch (experimental)");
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
    /// The phone has calls off for this computer, or the pairing is gone: no more tries.
    Off,
    /// Lost; true when it had been up.
    Was(bool),
}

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
pub fn note(phone: &str, c: &Call) -> Option<Note> {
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
            actions: vec!["answer", "Answer", "decline", "Decline"],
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

    /// The phones that have calls on for this computer, a JSON array.
    async fn phones(&self) -> String {
        self.0.phones_json().await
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
}
