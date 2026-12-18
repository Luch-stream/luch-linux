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
            let n = note("Pixel 8", &call);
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
        "control only: the Bluetooth hands-free link was connected, but no telephony gateway came of it"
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
    let n = note("<u>Phone</u>", &c).unwrap();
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
        if *heard_up.lock().unwrap() >= 10 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(*heard_up.lock().unwrap() >= 10);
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
