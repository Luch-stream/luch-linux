//! Calls against a fake phone: an in-process TLS receiver (the tests' `Tv`) that sends the protocol's own examples
//! (`luch-proto/protocol/examples/calls`) and receives what luchd sends, which must be the examples of `call_cmd`
//! and `call_voice`. luch-android's tests drive its side with the same files, so the two agree by them.

use std::sync::atomic::AtomicU32;

use super::*;
use crate::tests::tv::Tv;
use luch_proto::calls::redact;
use zbus::zvariant::OwnedValue;

const PHONE: &str = "phone-1";

/// A D-Bus connection of its own (peer to peer): (client, server).
pub(crate) async fn p2p() -> (Connection, Connection) {
    let (a, b) = tokio::net::UnixStream::pair().unwrap();
    let guid = zbus::Guid::generate();
    let (server, client) = tokio::join!(
        zbus::connection::Builder::unix_stream(a)
            .server(guid)
            .unwrap()
            .p2p()
            .build(),
        zbus::connection::Builder::unix_stream(b).p2p().build(),
    );
    (client.unwrap(), server.unwrap())
}

fn example(path: &str) -> Value {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../luch-proto/protocol/examples")
        .join(path);
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

/// The fake phone's ends in a test: what it pushes, what luchd sent it (pings left out), and its hello.
struct FakePhone {
    push: mpsc::Sender<Value>,
    got: mpsc::Receiver<Value>,
    hello: oneshot::Receiver<Value>,
}

impl FakePhone {
    async fn next(&mut self) -> Value {
        tokio::time::timeout(Duration::from_secs(5), self.got.recv())
            .await
            .expect("luchd sent nothing")
            .expect("the connection ended")
    }

    /// Nothing more came from luchd for a moment.
    async fn quiet(&mut self) -> bool {
        tokio::time::timeout(Duration::from_millis(300), self.got.recv())
            .await
            .is_err()
    }
}

/// A fake phone answering its first sender with `welcome`, and a hub subscribed to it.
async fn phone_and_hub(welcome: Value) -> (Hub, FakePhone) {
    let tv = Tv::new();
    let (push, mut pushes) = mpsc::channel::<Value>(16);
    let (got_tx, got) = mpsc::channel::<Value>(16);
    let (hello_tx, hello) = oneshot::channel();
    let addr = tv
        .serve(move |h, mut rd, mut wr, _| async move {
            let _ = hello_tx.send(h);
            crate::send(&mut wr, &welcome).await.unwrap();
            let (ltx, mut lines) = mpsc::channel::<Value>(16);
            let reader = tokio::spawn(async move {
                while let Ok(Some(v)) = crate::read_msg(&mut rd).await {
                    // The copy of the contacts is asked for in voice (4r): its own test.
                    if v["t"] == "contacts" {
                        luch_proto::schema::assert_valid("contacts", &v);
                        continue;
                    }
                    if ltx.send(v).await.is_err() {
                        break;
                    }
                }
            });
            loop {
                tokio::select! {
                    v = pushes.recv() => match v {
                        Some(v) => crate::send(&mut wr, &v).await.unwrap(),
                        // The test let go of the phone: its connection ends.
                        None => {
                            use tokio::io::AsyncWriteExt;
                            reader.abort();
                            let _ = wr.shutdown().await;
                            return;
                        }
                    },
                    Some(v) = lines.recv() => {
                        if v["t"] != "ping" && v["t"] != "bye" {
                            let _ = got_tx.send(v).await;
                        }
                    }
                }
            }
        })
        .await;
    let dir = std::env::temp_dir().join(format!("luch-calls-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let me = pair::Identity::load(&dir).unwrap();
    let hub = Hub::new(Some(Arc::new(me)), "sender-1", "Linux Laptop", None);
    lock(&hub.0.targets).insert(
        PHONE.into(),
        Target {
            name: "Pixel 8".into(),
            addr,
            ifname: None,
            pin: tv.fp,
        },
    );
    hub.offer(PHONE);
    (hub, FakePhone { push, got, hello })
}

fn welcome() -> Value {
    example("welcome/android-phone-calls.json")
}

/// The example's welcome with `tones` among what the phone can do.
fn welcome_with_tones() -> Value {
    let mut w = welcome();
    w["calls"]["can"] = json!(["answer", "decline", "hangup", "dial", "tones", "mute"]);
    w
}

async fn rows(hub: &Hub) -> Vec<Value> {
    serde_json::from_str(&hub.calls_json().await).unwrap()
}

/// Waits (5 s at most) until `Calls` says what `ok` wants, and gives it.
async fn calls_when(hub: &Hub, ok: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    for _ in 0..500 {
        let r = rows(hub).await;
        if ok(&r) {
            return r;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("Calls never said it: {}", hub.calls_json().await);
}

async fn connected(hub: &Hub) {
    for _ in 0..500 {
        if lock(&hub.0.phones).get(PHONE).is_some_and(|p| p.connected) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the phone was never subscribed to");
}

/// What `Calls` adds to a call of the protocol.
const OURS: [&str; 5] = ["phone", "phone_name", "muted", "voice", "voice_detail"];

/// The cross-check's first half: every example of `calls` the phone may send is told on D-Bus as it is, and shown
/// (or not) as the notification 4r asks for.
#[tokio::test]
async fn every_example_of_calls_is_told_as_it_is() {
    let (hub, mut phone) = phone_and_hub(welcome()).await;
    let hello = (&mut phone.hello).await.unwrap();
    assert_eq!(hello["want"], json!(["calls"]));
    assert_eq!(hello["v"], 1);
    luch_proto::schema::assert_valid("hello", &hello);
    connected(&hub).await;

    // The file, and the notification of each of its calls: (title, body, ringing).
    type Shown = Option<(&'static str, &'static str, bool)>;
    let cases: [(&str, &[Shown]); 11] = [
        ("idle", &[]),
        (
            "ringing",
            &[Some((
                "Incoming call: Alice Example",
                "+15550100 · SIM 1 · on Pixel 8",
                true,
            ))],
        ),
        (
            "ringing-no-number",
            &[Some(("Incoming call: Unknown caller", "on Pixel 8", true))],
        ),
        ("active", &[None]),
        ("active-muted", &[None]),
        ("outgoing", &[None]),
        ("dialing", &[None]),
        (
            "held-and-waiting",
            &[None, Some(("Incoming call: +15550177", "on Pixel 8", true))],
        ),
        (
            "missed",
            &[Some((
                "Missed call: Alice Example",
                "+15550100 · SIM 1 · on Pixel 8",
                false,
            ))],
        ),
        ("declined", &[None]),
        ("ended", &[None]),
    ];
    let mut seen = 0;
    for (name, notes) in cases {
        let sent = example(&format!("calls/{name}.json"));
        luch_proto::schema::assert_valid("calls", &sent);
        phone.push.send(sent.clone()).await.unwrap();
        let want = sent["calls"].as_array().unwrap().clone();
        let stripped = |rows: &[Value]| -> Vec<Value> {
            rows.iter()
                .map(|r| {
                    let mut r = r.clone();
                    for k in OURS {
                        r.as_object_mut().unwrap().remove(k);
                    }
                    r
                })
                .collect()
        };
        let muted = sent["muted"].as_bool().unwrap_or(false);
        let told = calls_when(&hub, |r| {
            stripped(r) == want && r.iter().all(|r| r["muted"] == muted)
        })
        .await;
        for (row, shown) in told.iter().zip(notes) {
            assert_eq!(row["phone"], PHONE, "{name}");
            assert_eq!(row["phone_name"], "Pixel 8", "{name}");
            // No hands-free link in this test: the voice stays on the phone, and that is said.
            assert_eq!(row["voice"], "phone", "{name}");
            assert!(
                row["voice_detail"]
                    .as_str()
                    .unwrap()
                    .starts_with("control only"),
                "{name}"
            );
            let call = Calls::read(&sent)
                .calls
                .into_iter()
                .find(|c| row["id"] == c.id.as_str())
                .unwrap();
            let n = note("Pixel 8", &call, &WelcomeCalls::default());
            assert_eq!(
                n.as_ref()
                    .map(|n| (n.summary.as_str(), n.body.as_str(), n.ringing)),
                *shown,
                "{name}"
            );
            if let Some(n) = n {
                assert_eq!(
                    n.actions,
                    if n.ringing {
                        vec!["answer", "Answer", "decline", "Decline"]
                    } else {
                        vec![]
                    }
                );
            }
        }
        assert_eq!(told.len(), notes.len(), "{name}");
        seen += 1;
    }
    // Every example there is was one of these.
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../luch-proto/protocol/examples/calls");
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), seen);
}

/// The cross-check's second half: what luchd sends for each thing a person can do is the protocol's example of it,
/// and nothing of a call's number or name is in luchd's log afterwards (4r, Privacy).
#[tokio::test]
async fn every_command_sent_is_the_protocols_example_and_the_log_names_nobody() {
    let (hub, mut phone) = phone_and_hub(welcome_with_tones()).await;
    connected(&hub).await;
    phone
        .push
        .send(example("calls/ringing.json"))
        .await
        .unwrap();
    calls_when(&hub, |r| r.len() == 1 && r[0]["state"] == "ringing").await;

    // Answer with nothing named: the one call that rings on the one phone.
    hub.answer("", "").await.unwrap();
    assert_eq!(phone.next().await, example("call_cmd/answer.json"));
    hub.decline("Pixel 8", "1").await.unwrap();
    assert_eq!(phone.next().await, example("call_cmd/decline.json"));

    phone.push.send(example("calls/active.json")).await.unwrap();
    calls_when(&hub, |r| r.len() == 1 && r[0]["state"] == "active").await;
    // An active call is not answered or declined: nothing is sent.
    assert!(hub.answer("", "1").await.is_err());
    assert!(hub.decline("", "").await.is_err());
    hub.hangup(PHONE, "1").await.unwrap();
    assert_eq!(phone.next().await, example("call_cmd/hangup.json"));
    hub.hangup("", "").await.unwrap();
    assert_eq!(phone.next().await, example("call_cmd/hangup-all.json"));
    hub.tones("", "", "12#").await.unwrap();
    assert_eq!(phone.next().await, example("call_cmd/tones.json"));
    hub.mute("", true).await.unwrap();
    assert_eq!(phone.next().await, example("call_cmd/mute.json"));
    hub.mute("", false).await.unwrap();
    assert_eq!(phone.next().await, example("call_cmd/unmute.json"));
    // A number as a person writes it.
    hub.dial("", "+1 (555) 01-23").await.unwrap();
    assert_eq!(phone.next().await, example("call_cmd/dial.json"));

    // What cannot be: no such call, no such phone, no number; nothing goes to the phone.
    assert!(hub.hangup("", "9").await.is_err());
    assert!(hub.answer("Nokia", "").await.is_err());
    assert!(hub.dial("", "tel:+15550123").await.is_err());
    assert!(hub.tones("", "", "12x").await.is_err());
    assert!(phone.quiet().await);

    // The phone's refusal comes back in its own words.
    let refused = {
        let hub = hub.clone();
        tokio::spawn(async move { hub.hangup("", "1").await })
    };
    phone.next().await;
    phone
        .push
        .send(example("error/call-no-call.json"))
        .await
        .unwrap();
    assert_eq!(refused.await.unwrap(), Err("That call is over.".into()));

    phone.push.send(example("calls/missed.json")).await.unwrap();
    calls_when(&hub, |r| r.len() == 1 && r[0]["end"] == "missed").await;

    // The log: every line luchd said (what it keeps for its reports) has no digit run of a number and no part of the name.
    // (This test's own lines: its runtime has one thread, and the log keeps what each thread said.)
    let log = crate::log::said();
    assert!(
        log.iter()
            .any(|l| l.contains("calls: Pixel 8: call 1 ringing in number <8 digits> named")),
        "{log:?}"
    );
    assert!(
        log.iter().any(|l| l.contains("dialled over Luch")),
        "{log:?}"
    );
    for line in &log {
        for number in ["+15550100", "+15550123", "+15550177"] {
            assert!(!redact::leaks(line, number, "Alice Example"), "{line}");
        }
    }
}

#[tokio::test]
async fn a_phone_that_cannot_is_not_asked_and_one_that_is_gone_has_no_calls() {
    let mut w = welcome();
    w["calls"]["can"] = json!(["answer"]);
    let (hub, mut phone) = phone_and_hub(w).await;
    connected(&hub).await;
    phone
        .push
        .send(example("calls/ringing.json"))
        .await
        .unwrap();
    calls_when(&hub, |r| r.len() == 1).await;
    let e = hub.decline("", "").await.unwrap_err();
    assert!(e.contains("cannot decline"), "{e}");
    // Tones without the phone's own way and without a hands-free link: said why.
    phone.push.send(example("calls/active.json")).await.unwrap();
    calls_when(&hub, |r| r.len() == 1 && r[0]["state"] == "active").await;
    let e = hub.tones("", "", "1").await.unwrap_err();
    assert!(e.contains("Bluetooth hands-free"), "{e}");
    assert!(phone.quiet().await);
    let phones: Vec<Value> = serde_json::from_str(&hub.phones_json().await).unwrap();
    assert_eq!(phones[0]["id"], PHONE);
    assert_eq!(phones[0]["name"], "Pixel 8");
    assert_eq!(phones[0]["connected"], true);
    assert_eq!(phones[0]["can"], json!(["answer"]));
    assert_eq!(phones[0]["bt_name"], "Pixel 8");
    assert_eq!(phones[0]["hfp"], false);
    // The connection ends: its calls are not known any more.
    drop(phone);
    calls_when(&hub, |r| r.is_empty()).await;
    let phones: Vec<Value> = serde_json::from_str(&hub.phones_json().await).unwrap();
    assert_eq!(phones[0]["connected"], false);
    assert_eq!(
        hub.mute("", true).await,
        Err("the phone is not connected now".into())
    );
}

#[tokio::test]
async fn a_phone_with_calls_off_is_let_go() {
    // The plain phone's welcome has no `calls`: the person switched them off for this computer.
    let (hub, mut phone) = phone_and_hub(example("welcome/android-phone.json")).await;
    (&mut phone.hello).await.unwrap();
    for _ in 0..500 {
        if lock(&hub.0.phones).is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the phone is still kept");
}

/// With the phone on this computer's hands-free link, answering and dialling go there, so the phone sends the voice
/// here; nothing is asked over Luch.
#[tokio::test]
async fn with_a_hands_free_link_the_call_is_answered_and_dialled_there() {
    let (hub, mut phone) = phone_and_hub(welcome()).await;
    connected(&hub).await;
    let (client, server) = p2p().await;
    let asked =
        telephony::tests::fake_pipewire(&server, Some("Pixel 8"), "incoming", "+15550100").await;
    *lock(&hub.0.telephony) = Some(Telephony::on(client, telephony::Kind::PipeWire));
    phone
        .push
        .send(example("calls/ringing.json"))
        .await
        .unwrap();
    let told = calls_when(&hub, |r| r.len() == 1).await;
    assert_eq!(told[0]["voice"], "hfp");
    assert_eq!(
        told[0]["voice_detail"],
        "over Bluetooth hands-free (pipewire)"
    );
    hub.answer("", "").await.unwrap();
    hub.dial("", "+15550123").await.unwrap();
    // The phone lists no `tones`: they go over the link too.
    phone.push.send(example("calls/active.json")).await.unwrap();
    calls_when(&hub, |r| r.len() == 1 && r[0]["state"] == "active").await;
    hub.tones("", "", "12#").await.unwrap();
    assert_eq!(
        *asked.lock().unwrap(),
        ["Answer", "Dial +15550123", "SendTones 12#"]
    );
    assert!(phone.quiet().await);
    let phones: Vec<Value> = serde_json::from_str(&hub.phones_json().await).unwrap();
    assert_eq!(phones[0]["hfp"], true);
    assert_eq!(phones[0]["hfp_service"], "pipewire");
}

/// A telephony service without the phone's gateway: BlueZ is asked once to connect the paired phone's hands-free
/// profile; when no gateway comes of it the command goes over Luch and Calls says the voice stays on the phone.
#[tokio::test]
async fn without_the_gateway_bluez_is_asked_once_then_it_is_control_only() {
    let (hub, mut phone) = phone_and_hub(welcome()).await;
    connected(&hub).await;
    let (client, server) = p2p().await;
    server
        .object_server()
        .at("/org/pipewire/Telephony", fdo::ObjectManager)
        .await
        .unwrap();
    *lock(&hub.0.telephony) = Some(Telephony::on(client, telephony::Kind::PipeWire));
    let (system, bluez_server) = p2p().await;
    let asked = bluez::tests::fake_bluez(&bluez_server, false).await;
    *lock(&hub.0.system) = Some(system);
    phone
        .push
        .send(example("calls/ringing.json"))
        .await
        .unwrap();
    calls_when(&hub, |r| r.len() == 1).await;
    hub.answer("", "").await.unwrap();
    assert_eq!(phone.next().await, example("call_cmd/answer.json"));
    assert_eq!(
        *asked.lock().unwrap(),
        [format!("Pixel 8 {}", bluez::HFP_AG)]
    );
    let told = rows(&hub).await;
    assert_eq!(told[0]["voice"], "phone");
    assert_eq!(
        told[0]["voice_detail"],
        "control only: the Bluetooth hands-free link was connected, but no telephony gateway came of it; to hear \
         it here, pair over Bluetooth: luchctl call pair"
    );
    // Not asked again for the next command.
    hub.dial("", "+15550123").await.unwrap();
    assert_eq!(phone.next().await, example("call_cmd/dial.json"));
    assert_eq!(asked.lock().unwrap().len(), 1);
}

/// A fake org.freedesktop.Notifications: what was shown and closed.
struct Notes(Arc<Mutex<Vec<String>>>, AtomicU32);

#[interface(name = "org.freedesktop.Notifications")]
impl Notes {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        _app: String,
        _replaces: u32,
        _icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        _timeout: i32,
    ) -> u32 {
        let id = self.1.fetch_add(1, Ordering::Relaxed) + 1;
        let mut keys: Vec<&String> = hints.keys().collect();
        keys.sort();
        lock(&self.0).push(format!("{id} {summary} | {body} | {actions:?} | {keys:?}"));
        id
    }

    fn close_notification(&self, id: u32) {
        lock(&self.0).push(format!("closed {id}"));
    }
}

/// A ringing call is a notification with Answer and Decline; Answer there answers the call; it goes when the call
/// rings no more; a missed call's stays.
#[tokio::test]
async fn the_notifications_buttons_answer_and_it_goes_when_the_ringing_stops() {
    let (hub, mut phone) = phone_and_hub(welcome()).await;
    connected(&hub).await;
    let (client, server) = p2p().await;
    let shown = Arc::new(Mutex::new(Vec::new()));
    server
        .object_server()
        .at(
            "/org/freedesktop/Notifications",
            Notes(shown.clone(), AtomicU32::new(0)),
        )
        .await
        .unwrap();
    *lock(&hub.0.dbus) = Some(client.clone());
    let buttons = tokio::spawn(hub.clone().buttons(client));
    phone
        .push
        .send(example("calls/ringing.json"))
        .await
        .unwrap();
    calls_when(&hub, |r| r.len() == 1).await;
    let shown_when = |n: usize| {
        let shown = shown.clone();
        async move {
            for _ in 0..500 {
                if lock(&shown).len() >= n {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("only {:?} was shown", lock(&shown));
        }
    };
    shown_when(1).await;
    assert_eq!(
        *lock(&shown),
        [
            "1 Incoming call: Alice Example | +15550100 · SIM 1 · on Pixel 8 | \
          [\"answer\", \"Answer\", \"decline\", \"Decline\"] | [\"category\", \"urgency\"]"
        ]
    );
    // The same calls told again (another field changed) show nothing new.
    phone
        .push
        .send(example("calls/ringing.json"))
        .await
        .unwrap();
    // The person presses Answer.
    tokio::time::sleep(Duration::from_millis(100)).await;
    server
        .emit_signal(
            None::<()>,
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "ActionInvoked",
            &(1u32, "answer"),
        )
        .await
        .unwrap();
    assert_eq!(phone.next().await, example("call_cmd/answer.json"));
    phone.push.send(example("calls/active.json")).await.unwrap();
    calls_when(&hub, |r| r.len() == 1 && r[0]["state"] == "active").await;
    shown_when(2).await;
    assert_eq!(lock(&shown)[1..], ["closed 1"]);
    phone.push.send(example("calls/missed.json")).await.unwrap();
    calls_when(&hub, |r| r.len() == 1 && r[0]["state"] == "ended").await;
    shown_when(3).await;
    assert_eq!(
        lock(&shown)[2..],
        [
            "2 Missed call: Alice Example | +15550100 · SIM 1 · on Pixel 8 | [] | \
          [\"category\", \"resident\"]"
        ]
    );
    buttons.abort();
}

#[test]
fn a_notification_shows_names_as_plain_text() {
    let c = Call {
        id: "1".into(),
        state: "ringing".into(),
        name: Some("<b>Tom</b> & Jerry\n".into()),
        line: Some("<i>SIM</i>".into()),
        ..Default::default()
    };
    let n = note("<u>Phone</u>", &c, &WelcomeCalls::default()).unwrap();
    assert_eq!(n.summary, "Incoming call: <b>Tom</b> & Jerry");
    assert_eq!(
        n.body,
        "&lt;i&gt;SIM&lt;/i&gt; · on &lt;u&gt;Phone&lt;/u&gt;"
    );
}

/// The experiment, against a fake phone that takes the up stream and sends it back as the down stream: luchd's
/// start is the protocol's example (its own port apart), the streams run under the phone's two keys, and end with
/// the call.
#[tokio::test(flavor = "multi_thread")]
async fn the_voice_runs_over_luch_when_it_is_switched_on_and_the_phone_can() {
    use base64::Engine;
    gstreamer::init().unwrap();
    let mut w = welcome();
    w["calls"]["voice"] = json!(["luch"]);
    let (hub, mut phone) = phone_and_hub(w).await;
    connected(&hub).await;
    phone.push.send(example("calls/active.json")).await.unwrap();
    calls_when(&hub, |r| r.len() == 1).await;
    // Off by default.
    let e = hub.voice_start(PHONE, "1").await.unwrap_err();
    assert!(e.starts_with("voice over Luch is not available"), "{e}");
    assert!(phone.quiet().await);
    if gstreamer::ElementFactory::find("opusenc").is_none() {
        std::eprintln!("no Opus in this GStreamer: the voice over Luch is not tested here");
        return;
    }
    hub.0.voice_on.store(true, Ordering::Relaxed);
    *lock(&hub.0.pipes) = Some(voice::tests::test_pipes);
    let starting = {
        let hub = hub.clone();
        tokio::spawn(async move { hub.voice_start(PHONE, "1").await })
    };
    let start = phone.next().await;
    luch_proto::schema::assert_valid("call_voice", &start);
    let port = start["port"].as_u64().unwrap() as u16;
    let mut same = example("call_voice/start.json");
    same["port"] = json!(port);
    assert_eq!(start, same);
    let (echo, heard_up) = voice::tests::echoing_phone(port);
    let b64 = |k: &[u8]| base64::engine::general_purpose::STANDARD.encode(k);
    let mut ready = example("call_voice/ready.json");
    ready["port"] = json!(echo.local_addr().unwrap().port());
    ready["key"] = json!(b64(&voice::tests::KEY));
    ready["key_up"] = json!(b64(&voice::tests::KEY_UP));
    luch_proto::schema::assert_valid("call_voice", &ready);
    phone.push.send(ready).await.unwrap();
    starting.await.unwrap().unwrap();
    assert_eq!(rows(&hub).await[0]["voice"], "luch");
    // The microphone's frames reach the phone, opened with the up key.
    for _ in 0..500 {
        if heard_up.lock().unwrap().len() >= 10 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(heard_up.lock().unwrap().len() >= 10);
    // A second one is refused; the call ends, and the voice with it.
    assert!(hub.voice_start(PHONE, "1").await.is_err());
    phone.push.send(example("calls/ended.json")).await.unwrap();
    calls_when(&hub, |r| r.len() == 1 && r[0]["voice"] == "phone").await;
    assert!(lock(&hub.0.phones)[PHONE].voice.is_none());

    // A phone that refuses says why, and nothing is left running.
    phone.push.send(example("calls/active.json")).await.unwrap();
    calls_when(&hub, |r| r.len() == 1 && r[0]["state"] == "active").await;
    let starting = {
        let hub = hub.clone();
        tokio::spawn(async move { hub.voice_start(PHONE, "1").await })
    };
    phone.next().await;
    phone
        .push
        .send(example("error/call-voice-unavailable.json"))
        .await
        .unwrap();
    assert_eq!(
        starting.await.unwrap(),
        Err("This phone cannot hand a call's voice to Luch.".into())
    );
    assert!(lock(&hub.0.phones)[PHONE].voice.is_none());
}

/// An Android phone carries only plain samples: it answers `codec` to the Opus start, luchd starts again with
/// audio/pcm at 16 kHz in 20 ms frames, takes the phone's PCM `ready`, and the microphone goes up in frames of
/// 640 bytes. A phone that refuses that too is reported, and nothing is left running.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_without_opus_is_offered_plain_samples() {
    use base64::Engine;
    gstreamer::init().unwrap();
    let mut w = welcome();
    w["calls"]["voice"] = json!(["luch"]);
    let (hub, mut phone) = phone_and_hub(w).await;
    connected(&hub).await;
    phone.push.send(example("calls/active.json")).await.unwrap();
    calls_when(&hub, |r| r.len() == 1).await;
    hub.0.voice_on.store(true, Ordering::Relaxed);
    *lock(&hub.0.pipes) = Some(voice::tests::test_pipes);
    let codec = json!({"t": "error", "code": "codec", "for": "call_voice"});
    luch_proto::schema::assert_valid("error", &codec);
    let pcm = json!({"codec": "audio/pcm", "rate": 16000, "channels": 1, "frame_ms": 20});

    let starting = {
        let hub = hub.clone();
        tokio::spawn(async move { hub.voice_start(PHONE, "1").await })
    };
    let first = phone.next().await;
    assert_eq!(first["audio"]["codec"], "audio/opus");
    phone.push.send(codec.clone()).await.unwrap();
    let second = phone.next().await;
    luch_proto::schema::assert_valid("call_voice", &second);
    assert_eq!(
        (second["do"].as_str(), second["id"].as_str()),
        (Some("start"), Some("1"))
    );
    assert_eq!(second["audio"], pcm);
    let port = second["port"].as_u64().unwrap() as u16;
    assert_eq!(first["port"], second["port"]);
    let (echo, heard_up) = voice::tests::echoing_phone(port);
    let b64 = |k: &[u8]| base64::engine::general_purpose::STANDARD.encode(k);
    let mut ready = example("call_voice/ready.json");
    ready["port"] = json!(echo.local_addr().unwrap().port());
    ready["key"] = json!(b64(&voice::tests::KEY));
    ready["key_up"] = json!(b64(&voice::tests::KEY_UP));
    // The phone's own frames are 10 ms ones: each stream has its format.
    ready["audio"] = json!({"codec": "audio/pcm", "rate": 16000, "channels": 1, "frame_ms": 10});
    luch_proto::schema::assert_valid("call_voice", &ready);
    phone.push.send(ready.clone()).await.unwrap();
    starting.await.unwrap().unwrap();
    assert_eq!(rows(&hub).await[0]["voice"], "luch");
    for _ in 0..500 {
        if heard_up.lock().unwrap().len() >= 10 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let up = heard_up.lock().unwrap().clone();
    assert!(up.len() >= 10, "only {} frames went up", up.len());
    assert!(up.iter().all(|f| f.len() == 640));
    hub.voice_stop(PHONE).await.unwrap();
    assert_eq!(phone.next().await, example("call_voice/stop.json"));

    // A format that is no datagram (48 kHz in 20 ms frames) is not played: stopped, and said.
    let starting = {
        let hub = hub.clone();
        tokio::spawn(async move { hub.voice_start(PHONE, "1").await })
    };
    phone.next().await;
    let mut big = ready.clone();
    big["audio"] = json!({"codec": "audio/pcm", "rate": 48000, "channels": 1, "frame_ms": 20});
    phone.push.send(big).await.unwrap();
    assert_eq!(phone.next().await, example("call_voice/stop.json"));
    let e = starting.await.unwrap().unwrap_err();
    assert!(e.ends_with("in a format luchd does not play"), "{e}");
    assert!(lock(&hub.0.phones)[PHONE].voice.is_none());

    // Refused in Opus and in PCM: the phone's refusal is the answer, after two starts and no third.
    let starting = {
        let hub = hub.clone();
        tokio::spawn(async move { hub.voice_start(PHONE, "1").await })
    };
    assert_eq!(phone.next().await["audio"]["codec"], "audio/opus");
    phone.push.send(codec.clone()).await.unwrap();
    assert_eq!(phone.next().await["audio"]["codec"], "audio/pcm");
    phone.push.send(codec).await.unwrap();
    let e = starting.await.unwrap().unwrap_err();
    assert_eq!(e, "the phone refused it (codec)");
    assert!(phone.quiet().await);
    assert!(lock(&hub.0.phones)[PHONE].voice.is_none());
}

// ---------- the three settings, Bluetooth paired over Luch, the voice check ----------

/// A fake phone that takes every connection luchd makes, one after another: each is welcomed with what `welcome`
/// holds then. `conns`: how many came.
struct Phone2 {
    welcome: Arc<Mutex<Value>>,
    push: mpsc::Sender<Value>,
    got: mpsc::Receiver<Value>,
    conns: Arc<AtomicU32>,
}

impl Phone2 {
    async fn next(&mut self) -> Value {
        tokio::time::timeout(Duration::from_secs(5), self.got.recv())
            .await
            .expect("luchd sent nothing")
            .expect("the phone is gone")
    }

    async fn quiet(&mut self) -> bool {
        tokio::time::timeout(Duration::from_millis(300), self.got.recv())
            .await
            .is_err()
    }

    async fn push(&self, example_path: &str) {
        self.push.send(example(example_path)).await.unwrap();
    }
}

/// The phone and a hub that knows where it is but has not been told of it yet (`hub.offer(PHONE)` does).
async fn phone_for_setup(welcome: Value) -> (Hub, Phone2) {
    let tv = Tv::new();
    let welcome = Arc::new(Mutex::new(welcome));
    let (push, pushes) = mpsc::channel::<Value>(16);
    let pushes = Arc::new(tokio::sync::Mutex::new(pushes));
    let (got_tx, got) = mpsc::channel::<Value>(32);
    let conns = Arc::new(AtomicU32::new(0));
    let (w, n) = (welcome.clone(), conns.clone());
    let addr = tv
        .serve_each(move |h, mut rd, mut wr, _| {
            let (w, n, pushes, got_tx) = (w.clone(), n.clone(), pushes.clone(), got_tx.clone());
            async move {
                assert_eq!(h["want"], json!(["calls"]));
                n.fetch_add(1, Ordering::Relaxed);
                let welcome = lock(&w).clone();
                crate::send(&mut wr, &welcome).await.unwrap();
                // One connection at a time has the test's pushes.
                let mut pushes = pushes.lock().await;
                let (ltx, mut lines) = mpsc::channel::<Value>(16);
                let reader = tokio::spawn(async move {
                    while let Ok(Some(v)) = crate::read_msg(&mut rd).await {
                        if v["t"] == "contacts" {
                            luch_proto::schema::assert_valid("contacts", &v);
                            continue;
                        }
                        if ltx.send(v).await.is_err() {
                            break;
                        }
                    }
                });
                loop {
                    tokio::select! {
                        Some(v) = pushes.recv() => {
                            if crate::send(&mut wr, &v).await.is_err() {
                                break;
                            }
                        }
                        line = lines.recv() => match line {
                            // luchd closed: the next connection may come.
                            None => break,
                            Some(v) if v["t"] == "bye" => break,
                            Some(v) if v["t"] == "ping" => {}
                            Some(v) => {
                                let _ = got_tx.send(v).await;
                            }
                        },
                    }
                }
                reader.abort();
            }
        })
        .await;
    let dir = std::env::temp_dir().join(format!("luch-calls-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let me = pair::Identity::load(&dir).unwrap();
    let hub = Hub::new(Some(Arc::new(me)), "sender-1", "Linux Laptop", None);
    lock(&hub.0.targets).insert(
        PHONE.into(),
        Target {
            name: "Pixel 8".into(),
            addr,
            ifname: None,
            pin: tv.fp,
        },
    );
    (
        hub,
        Phone2 {
            welcome,
            push,
            got,
            conns,
        },
    )
}

async fn phones(hub: &Hub) -> Vec<Value> {
    serde_json::from_str(&hub.phones_json().await).unwrap()
}

/// Waits (5 s at most) until `Phones` says what `ok` wants of the phone.
async fn phone_when(hub: &Hub, ok: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..500 {
        if let Some(p) = phones(hub).await.into_iter().find(|p| ok(p)) {
            return p;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("Phones never said it: {}", hub.phones_json().await);
}

/// A fake notification service on a bus of its own, luchd's side of it set in the hub: (what was shown, the
/// service's end, the task of the buttons).
async fn with_notes(
    hub: &Hub,
) -> (
    Arc<Mutex<Vec<String>>>,
    Connection,
    tokio::task::JoinHandle<()>,
) {
    let (client, server) = p2p().await;
    let shown = Arc::new(Mutex::new(Vec::new()));
    server
        .object_server()
        .at(
            "/org/freedesktop/Notifications",
            Notes(shown.clone(), AtomicU32::new(0)),
        )
        .await
        .unwrap();
    *lock(&hub.0.dbus) = Some(client.clone());
    let buttons = tokio::spawn(hub.clone().buttons(client));
    // The buttons' subscription is made before anything is pressed.
    tokio::time::sleep(Duration::from_millis(100)).await;
    (shown, server, buttons)
}

async fn shown_when(
    shown: &Arc<Mutex<Vec<String>>>,
    ok: impl Fn(&[String]) -> bool,
) -> Vec<String> {
    for _ in 0..500 {
        let now = lock(shown).clone();
        if ok(&now) {
            return now;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("only {:?} was shown", lock(shown));
}

async fn press(server: &Connection, nid: u32, action: &str) {
    server
        .emit_signal(
            None::<()>,
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "ActionInvoked",
            &(nid, action),
        )
        .await
        .unwrap();
}

/// A phone with calls off for this computer is listed as `off` and holds no connection; a setup makes one, asks,
/// follows the phone's `asking` to `set` or `refused`, and keeps or drops the connection by the setting; the
/// phone's own `set` changes it; the ask port's word has the phone connected to anew.
#[tokio::test]
async fn the_three_settings_are_asked_for_followed_and_kept() {
    let (hub, mut phone) = phone_for_setup(example("welcome/android-phone-calls-off.json")).await;
    hub.offer(PHONE);
    let p = phone_when(&hub, |p| p["mode"] == "off" && p["name"] == "Pixel 8").await;
    assert_eq!(
        (p["connected"].as_bool(), p["hfp"].as_bool()),
        (Some(false), Some(false))
    );
    assert_eq!(
        p["hfp_detail"],
        "calls are off for this computer on the phone: luchctl call setup"
    );
    assert_eq!(p["can"], json!([]));
    assert!(phone.quiet().await);
    assert_eq!(phone.conns.load(Ordering::Relaxed), 1);
    // Nothing is done with its calls meanwhile, and no connection is made for trying.
    assert_eq!(
        hub.dial("", "+15550123").await,
        Err("the phone is not connected now".into())
    );
    assert_eq!(
        hub.setup("", "loud").await,
        Err("the setting is one of voice, notify and off".into())
    );
    assert_eq!(phone.conns.load(Ordering::Relaxed), 1);

    // The setup: a connection for it, the phone's person asked, then yes.
    let asking = {
        let hub = hub.clone();
        tokio::spawn(async move { hub.setup("", "voice").await })
    };
    assert_eq!(phone.next().await, example("calls_setup/want-voice.json"));
    assert_eq!(phone.conns.load(Ordering::Relaxed), 2);
    phone.push("calls_setup/asking.json").await;
    // Longer than a phone that asks nobody may take: `asking` gave the person their time.
    tokio::time::sleep(SETUP_FIRST + Duration::from_millis(300)).await;
    *lock(&phone.welcome) = welcome();
    phone.push("calls_setup/set-voice.json").await;
    assert_eq!(asking.await.unwrap(), Ok("voice".into()));
    let p = phone_when(&hub, |p| p["mode"] == "voice").await;
    assert_eq!(
        (p["connected"].as_bool(), p["bt_name"].as_str()),
        (Some(true), Some("Pixel 8"))
    );
    assert_eq!(
        p["can"],
        json!(["answer", "decline", "hangup", "dial", "mute"])
    );

    // The phone's person changes it there: the phone says so by itself.
    phone.push("calls_setup/set-notify.json").await;
    let p = phone_when(&hub, |p| p["mode"] == "notify").await;
    assert_eq!(
        (p["connected"].as_bool(), p["bt_name"].as_str()),
        (Some(true), Some(""))
    );
    assert_eq!(p["can"], json!(["decline"]));
    assert!(p["hfp_detail"].as_str().unwrap().starts_with("shown only"));

    // Less is given at once; with `off` the connection is let go.
    let off = {
        let hub = hub.clone();
        tokio::spawn(async move { hub.setup("", "off").await })
    };
    assert_eq!(phone.next().await, example("calls_setup/want-off.json"));
    *lock(&phone.welcome) = example("welcome/android-phone-calls-off.json");
    phone.push("calls_setup/set-off.json").await;
    assert_eq!(off.await.unwrap(), Ok("off".into()));
    phone_when(&hub, |p| p["mode"] == "off" && p["connected"] == false).await;
    assert_eq!(phone.conns.load(Ordering::Relaxed), 2);

    // A no on the phone: said in words, and the connection made for asking is let go again.
    let refused = {
        let hub = hub.clone();
        tokio::spawn(async move { hub.setup("Pixel 8", "notify").await })
    };
    assert_eq!(phone.next().await, example("calls_setup/want-notify.json"));
    phone.push("calls_setup/refused.json").await;
    assert_eq!(
        refused.await.unwrap(),
        Err("the phone's person said no".into())
    );
    phone_when(&hub, |p| p["mode"] == "off" && p["connected"] == false).await;
    assert_eq!(phone.conns.load(Ordering::Relaxed), 3);

    // The phone's person switches it on there, and the phone says so on the ask port (asks.rs): luchd connects and
    // hears the setting in the welcome.
    *lock(&phone.welcome) = example("welcome/android-phone-calls-notify.json");
    hub.wake(PHONE);
    phone_when(&hub, |p| p["mode"] == "notify" && p["connected"] == true).await;
    assert_eq!(phone.conns.load(Ordering::Relaxed), 4);
    assert!(phone.quiet().await);
}

/// In `notify` a call is a card with Decline and no Answer; nothing is answered here, no Bluetooth is looked at or
/// touched, and the voice over Luch is never tried.
#[tokio::test]
async fn in_notify_a_call_is_shown_with_decline_only_and_bluetooth_is_left_alone() {
    let (hub, mut phone) =
        phone_for_setup(example("welcome/android-phone-calls-notify.json")).await;
    let (shown, notes, buttons) = with_notes(&hub).await;
    hub.0.voice_on.store(true, Ordering::Relaxed);
    // A hands-free gateway and a BlueZ are there, and are not this phone's business.
    let (client, server) = p2p().await;
    let hf = telephony::tests::fake_pipewire(&server, None, "incoming", "+15550100").await;
    *lock(&hub.0.telephony) = Some(Telephony::on(client, telephony::Kind::PipeWire));
    let (system, bluez_server) = p2p().await;
    let bt = btpair::tests::fake(&bluez_server, true, true).await;
    *lock(&hub.0.system) = Some(system);
    hub.offer(PHONE);
    phone_when(&hub, |p| p["mode"] == "notify" && p["connected"] == true).await;
    phone.push("calls/ringing.json").await;
    let told = calls_when(&hub, |r| r.len() == 1).await;
    assert_eq!(told[0]["voice"], "phone");
    assert!(told[0]["voice_detail"]
        .as_str()
        .unwrap()
        .starts_with("shown only"));
    let cards = shown_when(&shown, |s| !s.is_empty()).await;
    assert_eq!(
        cards,
        ["1 Incoming call: Alice Example | +15550100 · SIM 1 · on Pixel 8 | [\"decline\", \"Decline\"] | \
          [\"category\", \"urgency\"]"]
    );
    assert_eq!(
        hub.answer("", "").await,
        Err("this computer does not take this phone's calls: to take them here, luchctl call setup voice".into())
    );
    // A press on the card answers nothing; Decline declines, over Luch.
    press(&notes, 1, "default").await;
    assert!(phone.quiet().await);
    press(&notes, 1, "decline").await;
    assert_eq!(phone.next().await, example("call_cmd/decline.json"));
    assert!(hub.dial("", "+15550123").await.is_err());
    assert!(hub
        .pair_bluetooth("")
        .await
        .unwrap_err()
        .contains("luchctl call setup voice"));
    assert!(hub
        .test_voice("")
        .await
        .unwrap_err()
        .contains("luchctl call setup voice"));
    assert!(phone.quiet().await);
    assert!(hf.lock().unwrap().is_empty(), "{:?}", hf.lock().unwrap());
    assert!(bt.lock().unwrap().asked.is_empty());
    // No pairing was offered either.
    assert_eq!(lock(&shown).len(), 1);
    buttons.abort();
}

/// In `voice` without the hands-free link, "control only" is not left at that: pairing is offered once when the
/// phone is subscribed to, again after a call answered that way, and Pair on the notification starts it. The phone
/// asking with a bare `do: pair` starts it too.
#[tokio::test]
async fn without_the_link_pairing_is_offered_and_the_button_or_the_phone_starts_it() {
    let (hub, mut phone) = phone_for_setup(welcome()).await;
    let (shown, notes, buttons) = with_notes(&hub).await;
    hub.offer(PHONE);
    phone_when(&hub, |p| p["mode"] == "voice" && p["connected"] == true).await;
    const OFFER: &str = "Calls from Pixel 8: the voice stays on the phone | Pair over Bluetooth? | [\"pair\", \"Pair\"] | []";
    assert_eq!(
        shown_when(&shown, |s| !s.is_empty()).await,
        [format!("1 {OFFER}")]
    );
    let p = phone_when(&hub, |p| p["mode"] == "voice").await;
    assert!(p["hfp_detail"]
        .as_str()
        .unwrap()
        .ends_with("to hear calls here, pair over Bluetooth: luchctl call pair"));
    // Not offered again by itself.
    hub.offer_pair(PHONE, false).await;
    assert_eq!(lock(&shown).len(), 1);
    // A call answered with the voice left on the phone: offered again, beside the call's own card.
    phone.push("calls/ringing.json").await;
    calls_when(&hub, |r| r.len() == 1).await;
    shown_when(&shown, |s| s.len() == 2).await;
    hub.answer("", "").await.unwrap();
    assert_eq!(phone.next().await, example("call_cmd/answer.json"));
    let all = shown_when(&shown, |s| s.len() == 3).await;
    assert_eq!(all[2], format!("3 {OFFER}"));
    // Pair: this computer has no Bluetooth in this test, which is what the phone is told and the person shown.
    press(&notes, 3, "pair").await;
    let failed = phone.next().await;
    luch_proto::schema::assert_valid("calls_bt", &failed);
    assert_eq!(
        (failed["state"].as_str(), failed["reason"].as_str()),
        (Some("failed"), Some("no_bluetooth"))
    );
    let all = shown_when(&shown, |s| s.len() == 4).await;
    assert!(
        all[3].starts_with(
            "4 Calls on this computer: voice does not work yet: this computer has no system bus"
        ),
        "{}",
        all[3]
    );
    // The phone asks this computer to begin: the same.
    phone.push("calls_bt/pair-please.json").await;
    assert_eq!(phone.next().await["reason"], "no_bluetooth");
    phone_when(&hub, |p| p["pairing"] == false).await;
    buttons.abort();
}

/// The whole of it against a fake BlueZ, a fake telephony service and the fake phone: the adapter is told to the
/// phone as the protocol's example, the phone's passkey is confirmed, both ends say `bonded` and `connected`, the
/// voice check runs and passes, and `Phones` and a notification say so. The passkey is in no log line.
#[tokio::test]
async fn bluetooth_is_paired_over_luch_and_the_voice_check_passes() {
    let (hub, mut phone) = phone_for_setup(welcome()).await;
    let (shown, _notes, buttons) = with_notes(&hub).await;
    let (system, bluez) = p2p().await;
    let bt = btpair::tests::fake(&bluez, true, false).await;
    *lock(&hub.0.system) = Some(system);
    let (client, server) = p2p().await;
    telephony::tests::fake_pipewire(&server, Some("Pixel 8"), "incoming", "+15550100").await;
    *lock(&hub.0.telephony) = Some(Telephony::on(client, telephony::Kind::PipeWire));
    *lock(&hub.0.pw_dump) = Some(Ok(check::tests::good_dump()));
    hub.offer(PHONE);
    phone_when(&hub, |p| p["connected"] == true).await;
    // The phone's gateway is there (another computer's pairing, say): nothing is offered.
    let pairing = {
        let hub = hub.clone();
        tokio::spawn(async move { hub.pair_bluetooth("").await })
    };
    assert_eq!(phone.next().await, example("calls_bt/pair.json"));
    assert_eq!(
        phone_when(&hub, |p| p["pairing"] == true).await["mode"],
        "voice"
    );
    assert_eq!(
        hub.pair_bluetooth("").await,
        Err("a pairing with this phone runs already".into())
    );
    phone.push("calls_bt/pairing.json").await;
    phone.push("calls_bt/confirm.json").await;
    assert!(btpair::tests::ask_agent(&bluez, btpair::tests::DEVICE, 123456).await);
    bt.lock().unwrap().paired = true;
    assert_eq!(phone.next().await, example("calls_bt/bonded.json"));
    assert_eq!(phone.next().await, example("calls_bt/connected.json"));
    // The check at the end asks the phone how it stands.
    assert_eq!(phone.next().await, example("calls_bt/check.json"));
    phone.push("calls_bt/connected.json").await;
    let report: Value = serde_json::from_str(&pairing.await.unwrap().unwrap()).unwrap();
    assert_eq!(
        (
            report["ok"].as_bool(),
            report["paired"].as_bool(),
            report["was_bonded"].as_bool()
        ),
        (Some(true), Some(true), Some(false)),
        "{report}"
    );
    let steps: Vec<(&str, &str)> = report["check"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["step"].as_str().unwrap(), s["status"].as_str().unwrap()))
        .collect();
    assert_eq!(
        steps,
        [
            ("bluetooth", "pass"),
            ("telephony", "pass"),
            ("pipewire", "pass"),
            ("phone", "pass"),
            ("audio", "skipped")
        ]
    );
    let p = phone_when(&hub, |p| p["pairing"] == false).await;
    assert_eq!(p["hfp_check"], report["check"]);
    assert_eq!(p["hfp"], true);
    {
        let st = bt.lock().unwrap();
        assert!(st.trusted && st.connected && !st.pairable && !st.discoverable);
        assert!(
            st.asked.contains(&"Discoverable true".to_string()),
            "a phone BlueZ never saw is let in only while discoverable"
        );
    }
    let all = shown_when(&shown, |s| !s.is_empty()).await;
    assert_eq!(all, ["1 Calls on this computer: voice works |  | [] | []"]);
    let said = crate::log::said().join("\n");
    assert!(said.contains("the voice check: bluetooth pass"), "{said}");
    assert!(!said.contains("123456"), "{said}");

    // Each way the check fails, by its step and in words; the last report is the one Phones has.
    async fn check(hub: &Hub, phone: &mut Phone2, answer: Option<&str>) -> Value {
        let run = {
            let hub = hub.clone();
            tokio::spawn(async move { hub.test_voice("").await })
        };
        assert_eq!(phone.next().await, example("calls_bt/check.json"));
        if let Some(a) = answer {
            phone.push(a).await;
        }
        serde_json::from_str(&run.await.unwrap().unwrap()).unwrap()
    }
    let failed = |r: &Value| -> Vec<String> {
        r["steps"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["status"] == "fail")
            .map(|s| s["step"].as_str().unwrap().to_string())
            .collect()
    };
    let ok = check(&hub, &mut phone, Some("calls_bt/connected.json")).await;
    assert_eq!(ok["ok"], true);
    // The phone does not see the link, or says nothing.
    let r = check(&hub, &mut phone, Some("calls_bt/no-hfp.json")).await;
    assert_eq!(
        (r["ok"].as_bool(), failed(&r)),
        (Some(false), vec!["phone".to_string()])
    );
    assert_eq!(
        r["reason"],
        "the phone: Paired, but the phone did not open its hands-free link."
    );
    let r = check(&hub, &mut phone, None).await;
    assert_eq!(failed(&r), ["phone"]);
    assert_eq!(
        r["reason"],
        "the phone did not say how its Bluetooth stands"
    );
    // PipeWire's own telephony has the phone's gateway: that is its hands-free at work, and pw-dump (which ALT
    // Atomic has not) is not asked, whatever it would say.
    *lock(&hub.0.pw_dump) = Some(Ok(check::tests::dump(
        &["off", "audio-gateway"],
        "off",
        None,
    )));
    let r = check(&hub, &mut phone, Some("calls_bt/connected.json")).await;
    assert_eq!(failed(&r), Vec::<String>::new());
    *lock(&hub.0.pw_dump) = Some(Err("pw-dump: not found".into()));
    let r = check(&hub, &mut phone, Some("calls_bt/connected.json")).await;
    assert_eq!(failed(&r), Vec::<String>::new());
    assert_eq!(r["ok"], true);
    *lock(&hub.0.pw_dump) = Some(Ok(check::tests::good_dump()));
    // BlueZ no longer trusts the device.
    bt.lock().unwrap().trusted = false;
    let r = check(&hub, &mut phone, Some("calls_bt/connected.json")).await;
    assert_eq!(failed(&r), ["bluetooth"]);
    bt.lock().unwrap().trusted = true;
    // The telephony service has no gateway of the phone.
    let (client, server) = p2p().await;
    server
        .object_server()
        .at("/org/pipewire/Telephony", fdo::ObjectManager)
        .await
        .unwrap();
    *lock(&hub.0.telephony) = Some(Telephony::on(client, telephony::Kind::PipeWire));
    let r = check(&hub, &mut phone, Some("calls_bt/connected.json")).await;
    assert_eq!(failed(&r), ["telephony"]);
    assert_eq!(
        r["reason"],
        "pipewire runs, but has no hands-free gateway for the phone"
    );
    let p = phone_when(&hub, |p| p["hfp_check"]["ok"] == false).await;
    assert_eq!(p["hfp_check"], r);
    let all = lock(&shown).clone();
    assert_eq!(
        all.last().unwrap().split(" | ").next().unwrap().split_once(' ').unwrap().1,
        "Calls on this computer: voice does not work yet: pipewire runs, but has no hands-free gateway for the phone"
    );
    buttons.abort();
}

/// A passkey that is not the phone's is not confirmed: the pairing fails as `mismatch`, both ends are told, and
/// the adapter is as it was.
#[tokio::test]
async fn a_pairing_whose_passkeys_differ_fails_and_says_so() {
    let (hub, mut phone) = phone_for_setup(welcome()).await;
    let (shown, _notes, buttons) = with_notes(&hub).await;
    let (system, bluez) = p2p().await;
    let bt = btpair::tests::fake(&bluez, true, false).await;
    *lock(&hub.0.system) = Some(system);
    hub.offer(PHONE);
    phone_when(&hub, |p| p["connected"] == true).await;
    let pairing = {
        let hub = hub.clone();
        tokio::spawn(async move { hub.pair_bluetooth("").await })
    };
    assert_eq!(phone.next().await, example("calls_bt/pair.json"));
    phone.push("calls_bt/confirm.json").await;
    assert!(!btpair::tests::ask_agent(&bluez, btpair::tests::DEVICE, 654321).await);
    let failed = phone.next().await;
    luch_proto::schema::assert_valid("calls_bt", &failed);
    assert_eq!(
        (failed["state"].as_str(), failed["reason"].as_str()),
        (Some("failed"), Some("mismatch"))
    );
    let report: Value = serde_json::from_str(&pairing.await.unwrap().unwrap()).unwrap();
    assert_eq!(
        (
            report["ok"].as_bool(),
            report["paired"].as_bool(),
            report["reason"].as_str()
        ),
        (Some(false), Some(false), Some("mismatch"))
    );
    {
        let st = bt.lock().unwrap();
        assert!(!st.pairable && !st.discoverable && !st.trusted && !st.connected && !st.paired);
    }
    let all = shown_when(&shown, |s| {
        s.iter().any(|n| n.contains("voice does not work yet"))
    })
    .await;
    assert!(
        all.last()
            .unwrap()
            .contains("is not the one the phone sent"),
        "{all:?}"
    );
    assert_eq!(phones(&hub).await[0]["pairing"], false);
    buttons.abort();
}

/// The copy of the contacts (4r): the phone's parts make it, it is searched here, and it goes when the phone's
/// setting leaves voice.
#[tokio::test]
async fn the_copy_of_the_contacts_is_kept_searched_and_deleted() {
    let (hub, phone) = phone_and_hub(welcome()).await;
    connected(&hub).await;
    phone
        .push
        .send(example("contacts/list.json"))
        .await
        .unwrap();
    phone
        .push
        .send(example("contacts/list-no-recent.json"))
        .await
        .unwrap();
    let mut found = None;
    for _ in 0..100 {
        if let Ok(f) = hub.find_contacts("", "ali", 10) {
            found = Some(f);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let hits: Value = serde_json::from_str(&found.expect("the copy was not kept")).unwrap();
    assert_eq!(hits.as_array().unwrap().len(), 2);
    assert_eq!(hits[0]["name"], "Alice");
    let recent: Value = serde_json::from_str(&hub.recent_calls("").unwrap()).unwrap();
    assert_eq!(recent[0]["name"], "Alice");
    assert_eq!(recent[0]["end"], "missed");
    assert!(recent[1].get("name").is_none());
    // The phone's next get says the tag it has.
    assert_eq!(hub.book_get(PHONE)["have"], "b3f1c0");
    // Set to notify on the phone: the copy goes.
    phone
        .push
        .send(example("calls_setup/set-notify.json"))
        .await
        .unwrap();
    for _ in 0..100 {
        if hub.find_contacts("", "ali", 10).is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the copy stayed after the setting left voice");
}
