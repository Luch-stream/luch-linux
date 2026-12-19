//! A phone's camera for this computer against a fake phone: it says what protocol/examples say a phone says, checks
//! every line luchd sends against protocol/schema, and sends the media sealed and cut as a phone does. luch-android's
//! CameraSessionTest plays the computer against the phone's own code with the same examples, and both sides' wire
//! tests make the bytes of examples/camera_media.json, so the two are held to one text.
//!
//! The nodes and the decoder are a test's own here (`Fake`): what is checked is who is asked what and when, and that
//! the frames come out as they went in. PipeWire's nodes and GStreamer's decoder are `real.rs`'s.

use std::net::{Ipv4Addr, UdpSocket as StdSocket};
use std::sync::atomic::AtomicU32;

use luch_proto::schema;

use super::*;

mod real;

const PHONE: &str = "7d3c2b1a-0f9e-4d8c-b7a6-5e4d3c2b1a09";

fn example(path: &str) -> Value {
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../luch-proto/protocol/examples")
        .join(format!("{path}.json"));
    serde_json::from_str(
        &std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{file:?}: {e}")),
    )
    .unwrap()
}

/// A node as it was made: its name, its description, width, height, rate (0 for a microphone).
type Made = (String, String, u32, u32, u32);

/// Nodes and decoders that only remember what they were given.
#[derive(Default)]
pub(super) struct Fake {
    video: Mutex<Vec<String>>,
    camera_used: Mutex<Option<pw::Used>>,
    microphone_used: Mutex<Option<pw::Used>>,
    fill: Mutex<Option<pw::Fill>>,
    nodes: Mutex<Vec<Made>>,
    /// Every decoder made: codec, the node's size, the turn.
    decoders: Mutex<Vec<(String, u32, u32, u32)>>,
    turns: Mutex<Vec<u32>>,
    units: Arc<Mutex<Vec<Vec<u8>>>>,
    no_pipewire: AtomicBool,
}

struct Shown;

impl Picture for Shown {
    fn frame(&self, _: Vec<u8>) {}
}

struct Remembers {
    units: Arc<Mutex<Vec<Vec<u8>>>>,
    fake: Arc<Fake>,
    /// Each unit comes out as a picture of this size, of one colour (BT.601 red: Y 81, U 90, V 240).
    out: Arc<dyn Picture>,
    size: (u32, u32),
}

/// A picture of one colour, I420.
pub(super) fn i420(width: u32, height: u32, (y, u, v): (u8, u8, u8)) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let c = w.div_ceil(2) * h.div_ceil(2);
    let mut f = vec![y; w * h];
    f.extend(std::iter::repeat_n(u, c));
    f.extend(std::iter::repeat_n(v, c));
    f
}

impl VideoDecode for Remembers {
    fn push(&mut self, au: &[u8]) -> bool {
        // The picture first: a test that sees the unit sees its picture too.
        self.out
            .frame(i420(self.size.0, self.size.1, (81, 90, 240)));
        locked(&self.units).push(au.to_vec());
        true
    }

    fn turn(&mut self, rotation: u32) {
        locked(&self.fake.turns).push(rotation);
    }
}

struct FakeBackend(Arc<Fake>);

impl Backend for FakeBackend {
    fn video_codecs(&self) -> Vec<String> {
        locked(&self.0.video).clone()
    }

    fn audio_codecs(&self) -> Vec<String> {
        vec![PCM.into(), OPUS.into()]
    }

    fn camera(
        &self,
        named: &pw::Named,
        width: u32,
        height: u32,
        fps: u32,
        used: pw::Used,
    ) -> Result<Arc<dyn Picture>, String> {
        if self.0.no_pipewire.load(Ordering::SeqCst) {
            return Err("PipeWire does not answer".into());
        }
        locked(&self.0.nodes).push((
            named.name.clone(),
            named.description.clone(),
            width,
            height,
            fps,
        ));
        *locked(&self.0.camera_used) = Some(used);
        Ok(Arc::new(Shown))
    }

    fn microphone(
        &self,
        named: &pw::Named,
        fill: pw::Fill,
        used: pw::Used,
    ) -> Result<Box<dyn std::any::Any + Send + Sync>, String> {
        locked(&self.0.nodes).push((named.name.clone(), named.description.clone(), 0, 0, 0));
        *locked(&self.0.microphone_used) = Some(used);
        *locked(&self.0.fill) = Some(fill);
        Ok(Box::new(()))
    }

    fn decoder(
        &self,
        codec: &str,
        width: u32,
        height: u32,
        rotation: u32,
        out: Arc<dyn Picture>,
    ) -> Result<Box<dyn VideoDecode>, String> {
        locked(&self.0.decoders).push((codec.to_string(), width, height, rotation));
        Ok(Box::new(Remembers {
            units: self.0.units.clone(),
            fake: self.0.clone(),
            out,
            size: (width, height),
        }))
    }
}

impl Fake {
    fn new() -> Arc<Fake> {
        let fake = Arc::new(Fake::default());
        *locked(&fake.video) = vec![HEVC.into(), AVC.into()];
        fake
    }

    fn backend(self: &Arc<Fake>) -> Arc<dyn Backend> {
        Arc::new(FakeBackend(self.clone()))
    }

    /// A program opened the camera's node (true) or the last one left it.
    fn camera(&self, on: bool) {
        (locked(&self.camera_used).as_ref().expect("a camera node"))(on);
    }

    fn microphone(&self, on: bool) {
        (locked(&self.microphone_used)
            .as_ref()
            .expect("a microphone node"))(on);
    }
}

/// The phone's end: what luchd sent it, and its own lines.
pub(super) struct Phone {
    offers: Mutex<Vec<Offer>>,
    heard: mpsc::UnboundedSender<Value>,
    says: Mutex<Option<broadcast::Sender<Value>>>,
    links: AtomicU32,
    unreachable: AtomicBool,
}

impl Phones for Phone {
    fn offers(&self) -> Boxed<'_, Vec<Offer>> {
        Box::pin(async move { locked(&self.offers).clone() })
    }

    fn link<'a>(&'a self, _id: &'a str) -> Boxed<'a, Result<Link, String>> {
        Box::pin(async move {
            self.links.fetch_add(1, Ordering::SeqCst);
            if self.unreachable.load(Ordering::SeqCst) {
                return Err("Pixel does not answer".to_string());
            }
            let (cmd, mut cmds) = mpsc::channel(8);
            let (says, events) = broadcast::channel(16);
            *locked(&self.says) = Some(says);
            let heard = self.heard.clone();
            tokio::spawn(async move {
                while let Some(c) = cmds.recv().await {
                    if let Cmd::Send(v) = c {
                        let _ = heard.send(v);
                    }
                }
            });
            Ok(Link {
                cmd,
                events,
                local: IpAddr::V4(Ipv4Addr::LOCALHOST),
                peer: IpAddr::V4(Ipv4Addr::LOCALHOST),
            })
        })
    }
}

pub(super) struct Rig {
    pub manager: Manager,
    pub fake: Arc<Fake>,
    pub phone: Arc<Phone>,
    heard: mpsc::UnboundedReceiver<Value>,
    states: Arc<Mutex<Vec<Value>>>,
}

pub(super) fn quick() -> Timing {
    Timing {
        debounce: Duration::from_millis(40),
        grace: Duration::from_millis(300),
        answer: Duration::from_millis(600),
        asking: Duration::from_secs(2),
        retry: Duration::from_millis(100),
    }
}

impl Rig {
    fn new() -> Rig {
        let fake = Fake::new();
        Rig::with(fake.clone(), fake.backend(), None, quick())
    }

    /// A rig with `backend`'s nodes: `fake`'s own, or the real ones (then `fake` stays unused).
    pub fn with(
        fake: Arc<Fake>,
        backend: Arc<dyn Backend>,
        file: Option<PathBuf>,
        timing: Timing,
    ) -> Rig {
        let (tx, heard) = mpsc::unbounded_channel();
        let welcome = example("welcome/android-phone-camera");
        schema::assert_valid("welcome", &welcome);
        let phone = Arc::new(Phone {
            offers: Mutex::new(vec![Offer {
                id: PHONE.into(),
                name: "Pixel".into(),
                camera: welcome["camera"].clone(),
                connected: true,
            }]),
            heard: tx,
            says: Mutex::new(None),
            links: AtomicU32::new(0),
            unreachable: AtomicBool::new(false),
        });
        let states = Arc::new(Mutex::new(Vec::new()));
        let told = states.clone();
        let manager = Manager::new(
            backend,
            phone.clone(),
            file,
            timing,
            Arc::new(move |id, state| {
                assert_eq!(id, PHONE);
                locked(&told).push(state.clone());
            }),
        );
        Rig {
            manager,
            fake,
            phone,
            heard,
            states,
        }
    }

    /// luchd's next line to the phone, checked against its schema.
    pub async fn hears(&mut self) -> Value {
        let v = tokio::time::timeout(Duration::from_secs(5), self.heard.recv())
            .await
            .expect("luchd says something")
            .unwrap();
        match v["t"].as_str().unwrap() {
            t @ ("camera_start" | "camera_set") => schema::assert_valid(t, &v),
            "camera_stop" | "keyframe" => assert_eq!(v.as_object().unwrap().len(), 1, "{v}"),
            t => panic!("luchd sent the phone a {t}"),
        }
        v
    }

    pub async fn hears_nothing(&mut self, ms: u64) {
        if let Ok(v) = tokio::time::timeout(Duration::from_millis(ms), self.heard.recv()).await {
            panic!("luchd said {v:?}, and should have said nothing");
        }
    }

    /// A line from the phone, as protocol/examples has it.
    pub fn says(&self, v: &Value) {
        if v["t"] == "camera_state" {
            schema::assert_valid("camera_state", v);
        }
        locked(&self.phone.says)
            .as_ref()
            .expect("a connection")
            .send(v.clone())
            .unwrap();
    }

    pub async fn state(&self) -> Value {
        self.manager.state(PHONE).await.unwrap()
    }

    /// Waits until the state is `state` (with `reason`, when given).
    pub async fn becomes(&self, state: &str, reason: Option<&str>) -> Value {
        for _ in 0..500 {
            let s = self.state().await;
            if s["state"] == state && reason.is_none_or(|r| s["reason"] == r) {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never {state} {reason:?}: {}", self.state().await);
    }
}

/// The phone's media for a `camera_start`: sealed under its key and sent to its ports, as section 4 says.
pub(super) struct Media {
    seal: Seal,
    video: Option<(StdSocket, u16)>,
    audio: Option<(StdSocket, u16)>,
    pub video_seq: u32,
    pub audio_seq: u32,
}

impl Media {
    pub fn of(start: &Value) -> Media {
        Media::from(start, Ipv4Addr::LOCALHOST)
    }

    fn from(start: &Value, from: Ipv4Addr) -> Media {
        let key = base64::engine::general_purpose::STANDARD
            .decode(start["key"].as_str().unwrap())
            .unwrap();
        let to = |k: &str| {
            start[k]
                .as_u64()
                .map(|p| (StdSocket::bind((from, 0)).unwrap(), p as u16))
        };
        Media {
            seal: Seal::new(&key).unwrap(),
            video: to("video_port"),
            audio: to("audio_port"),
            video_seq: 0,
            audio_seq: 0,
        }
    }

    fn send(
        &self,
        to: &Option<(StdSocket, u16)>,
        kind: u8,
        flags: u8,
        seq: u32,
        pts: u32,
        frame: &[u8],
    ) {
        let (sock, port) = to.as_ref().expect("a port for it");
        let len = (frame.len() + luch_proto::crypt::TAG) as u32;
        let n = (len as usize).div_ceil(wire::SHARD).max(1) as u16;
        let sealed = self
            .seal
            .seal(&wire::header(kind, flags, 0, n, seq, pts, len, 0), frame);
        for (h, d) in wire::shards(kind, flags, seq, pts, 0, &sealed) {
            sock.send_to(&[&h[..], d].concat(), (Ipv4Addr::LOCALHOST, *port))
                .unwrap();
        }
    }

    pub fn video(&mut self, frame: &[u8], idr: bool, pts: u32) {
        let flags = if idr { wire::F_IDR } else { 0 };
        self.send(
            &self.video,
            wire::KIND_VIDEO,
            flags,
            self.video_seq,
            pts,
            frame,
        );
        self.video_seq += 1;
    }

    pub fn audio(&mut self, frame: &[u8], pts: u32) {
        self.send(&self.audio, wire::KIND_AUDIO, 0, self.audio_seq, pts, frame);
        self.audio_seq += 1;
    }
}

/// `start` with an example's ports and key: the rest is to be the example's, word for word.
fn as_example(start: &Value, name: &str) -> Value {
    let want = example(&format!("camera_start/{name}"));
    let mut got = start.clone();
    for k in ["video_port", "audio_port", "key"] {
        if !got[k].is_null() {
            got[k] = want[k].clone();
        }
    }
    assert_eq!(got, want, "camera_start/{name}");
    got
}

fn unhex(v: &Value) -> Vec<u8> {
    luch_proto::crypt::unhex(v.as_str().unwrap()).unwrap()
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..500 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never: {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_opening_the_camera_asks_the_phone_and_its_frames_reach_the_decoder() {
    let mut rig = Rig::new();
    let row = rig
        .manager
        .enable(PHONE, &json!({"lens": "back"}))
        .await
        .unwrap();
    assert_eq!(row["enabled"], true);
    assert_eq!(
        row["options"],
        json!({"video": true, "audio": true, "width": 1280, "height": 720, "fps": 30, "lens": "back"})
    );
    // Two nodes, named after the phone, and nothing asked of it yet.
    assert_eq!(
        *locked(&rig.fake.nodes),
        [
            (
                format!("luch.camera.{PHONE}"),
                "Pixel (Luch)".to_string(),
                1280,
                720,
                30
            ),
            (
                format!("luch.microphone.{PHONE}"),
                "Pixel (Luch)".to_string(),
                0,
                0,
                0
            ),
        ]
    );
    rig.hears_nothing(150).await;
    assert_eq!(rig.phone.links.load(Ordering::SeqCst), 0);
    assert_eq!(rig.state().await["state"], "off");

    // A program opens the camera and the microphone together (a call): one camera_start for both, the example's.
    rig.fake.camera(true);
    rig.fake.microphone(true);
    let start = rig.hears().await;
    as_example(&start, "camera-and-microphone");
    assert_ne!(
        start["key"],
        example("camera_start/camera-and-microphone")["key"],
        "a key of its own"
    );
    rig.hears_nothing(100).await;

    // The phone asks its person, who agrees.
    rig.says(&example("camera_state/asking"));
    rig.becomes("asking", None).await;
    rig.says(&example("camera_state/on"));
    let on = rig.becomes("on", None).await;
    assert_eq!(on["video"], example("camera_state/on")["video"]);
    assert_eq!(on["audio"], example("camera_state/on")["audio"]);
    assert_eq!(on["used"], json!({"camera": true, "microphone": true}));
    assert_eq!(
        *locked(&rig.fake.decoders),
        [(HEVC.to_string(), 1280, 720, 0)]
    );
    // Once the decoder is there, a key frame is asked for: what came before it is gone.
    assert_eq!(rig.hears().await, json!({"t": "keyframe"}));

    // The media of examples/camera_media.json, under this session's key: the frame comes out whole.
    let vector = example("camera_media");
    let frame = unhex(&vector["video"]["frame"]);
    let mut media = Media::of(&start);
    media.video(&frame, true, 1_234_567);
    until("the frame reaches the decoder", || {
        locked(&rig.fake.units).len() == 1
    })
    .await;
    assert_eq!(locked(&rig.fake.units)[0], frame);
    media.video(&[9, 8, 7], false, 1_267_900);
    until("the next one too", || locked(&rig.fake.units).len() == 2).await;
    assert_eq!(rig.state().await["frames"], 2);

    // The camera's program leaves and comes back within the grace: nothing changes.
    rig.fake.camera(false);
    rig.hears_nothing(150).await;
    rig.fake.camera(true);
    rig.hears_nothing(400).await;
    assert_eq!(rig.state().await["state"], "on");
    // It leaves for good, the microphone's stays: after the grace the camera goes off, the microphone stays on.
    rig.fake.camera(false);
    rig.hears_nothing(150).await;
    as_example(&rig.hears().await, "microphone-only");
    rig.says(&example("camera_state/on-microphone-only"));
    rig.becomes("on", None).await;
    assert!(rig.state().await["video"].is_null());
    // The last one leaves: after the grace, camera_stop.
    rig.fake.microphone(false);
    assert_eq!(rig.hears().await, json!({"t": "camera_stop"}));
    let off = rig.becomes("off", Some("idle")).await;
    assert_eq!(off["used"], json!({"camera": false, "microphone": false}));
    // Everybody was told every step, in order.
    let mut steps: Vec<String> = locked(&rig.states)
        .iter()
        .map(|s| s["state"].as_str().unwrap().to_string())
        .collect();
    steps.dedup();
    assert_eq!(
        steps,
        [
            "off",
            "connecting",
            "asking",
            "on",
            "connecting",
            "on",
            "off"
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_microphone_alone_asks_for_no_camera_and_its_sound_fills_the_node() {
    let mut rig = Rig::new();
    rig.manager.enable(PHONE, &json!({})).await.unwrap();
    rig.fake.microphone(true);
    let start = rig.hears().await;
    as_example(&start, "microphone-only");
    // The example's answer is Opus; this phone sends the first format asked for, PCM.
    let mut on = example("camera_state/on-microphone-only");
    on["audio"] = example("camera_state/on")["audio"].clone();
    rig.says(&on);
    let state = rig.becomes("on", None).await;
    assert!(state["video"].is_null());
    assert_eq!(state["remembered"], true);
    assert!(
        locked(&rig.fake.decoders).is_empty(),
        "no decoder for a microphone"
    );

    // 5 ms packets of a tone, at their pace by the clock; the node's graph takes as much, 256 frames at a time.
    let mut media = Media::of(&start);
    let mut fill = locked(&rig.fake.fill).take().unwrap();
    let mut loudest = 0i16;
    let mut out = [0i16; 256];
    let began = std::time::Instant::now();
    let mut taken = 0u64;
    for n in 0..160u32 {
        let pcm: Vec<u8> = (0..240)
            .flat_map(|i| {
                let t = (n * 240 + i) as f64 / 48_000.0;
                (((t * 440.0 * std::f64::consts::TAU).sin() * 8000.0) as i16).to_le_bytes()
            })
            .collect();
        media.audio(&pcm, n * 5_000);
        let due = began + Duration::from_millis(5 * (n as u64 + 1));
        tokio::time::sleep(due.saturating_duration_since(std::time::Instant::now())).await;
        while taken + 256 <= began.elapsed().as_micros() as u64 * 48 / 1000 {
            fill(&mut out);
            taken += 256;
            loudest = loudest.max(out.iter().map(|s| s.saturating_abs()).max().unwrap());
        }
    }
    assert!(loudest > 4000, "the tone reaches the node: {loudest}");
    assert!(rig.state().await["packets"].as_u64().unwrap() > 100);

    // The phone's person stops it there: silence, and nobody is asked again while the same program holds the node.
    rig.says(&example("camera_state/off-stopped"));
    rig.becomes("off", Some("stopped")).await;
    fill(&mut out);
    fill(&mut out);
    assert!(out.iter().all(|s| *s == 0));
    rig.hears_nothing(300).await;
    // The program lets go and another opens it: asked anew.
    rig.fake.microphone(false);
    tokio::time::sleep(Duration::from_millis(50)).await;
    rig.fake.microphone(true);
    as_example(&rig.hears().await, "microphone-only");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_camera_alone_at_the_size_asked_and_a_no_is_a_no() {
    let fake = Fake::new();
    *locked(&fake.video) = vec![AVC.into()];
    let mut rig = Rig::with(fake.clone(), fake.backend(), None, quick());
    rig.manager
        .enable(
            PHONE,
            &json!({"audio": false, "width": 1920, "height": 1080, "fps": 60}),
        )
        .await
        .unwrap();
    assert_eq!(locked(&fake.nodes).len(), 1, "no microphone node");
    rig.fake.camera(true);
    as_example(&rig.hears().await, "camera-only");
    rig.says(&example("camera_state/asking"));
    rig.says(&example("camera_state/off-denied"));
    let off = rig.becomes("off", Some("denied")).await;
    assert_eq!(off["used"]["camera"], true);
    rig.hears_nothing(400).await;

    // Busy for another computer: its words are kept.
    rig.fake.camera(false);
    tokio::time::sleep(Duration::from_millis(50)).await;
    rig.fake.camera(true);
    rig.hears().await;
    rig.says(&example("camera_state/off-busy"));
    let off = rig.becomes("off", Some("busy")).await;
    assert_eq!(off["detail"], "Office PC is using the camera");

    // Nobody answers the question on the phone, and the phone says nothing either: luchd gives up and says so.
    rig.fake.camera(false);
    tokio::time::sleep(Duration::from_millis(50)).await;
    rig.fake.camera(true);
    rig.hears().await;
    assert_eq!(rig.hears().await, json!({"t": "camera_stop"}));
    rig.becomes("off", Some("no_answer")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn lens_torch_and_zoom_go_to_the_running_camera_and_a_turned_phone_turns_the_picture() {
    let mut rig = Rig::new();
    rig.manager
        .enable(PHONE, &json!({"audio": false}))
        .await
        .unwrap();
    // The torch of a camera that is off: refused in words.
    let e = rig
        .manager
        .set(PHONE, &json!({"torch": true}))
        .await
        .unwrap_err();
    assert_eq!(e, "the camera is not on");

    rig.manager.start(PHONE).await.unwrap();
    let start = rig.hears().await;
    assert!(start["audio"].is_null() && start["video"]["lens"].is_null());
    let mut on = example("camera_state/on");
    on.as_object_mut().unwrap().remove("audio");
    rig.says(&on);
    assert_eq!(rig.becomes("on", None).await["forced"], true);
    assert_eq!(rig.hears().await["t"], "keyframe");

    rig.manager
        .set(PHONE, &json!({"torch": true, "zoom": 2.5}))
        .await
        .unwrap();
    assert_eq!(rig.hears().await, example("camera_set/torch-and-zoom"));
    rig.manager
        .set(PHONE, &json!({"lens": "front"}))
        .await
        .unwrap();
    assert_eq!(rig.hears().await, example("camera_set/lens"));
    // The front lens sends H.264 here, turned: another decoder, and a key frame for it.
    rig.says(&example("camera_state/on-front-turned"));
    until("the decoder for the front lens", || {
        locked(&rig.fake.decoders).len() == 2
    })
    .await;
    assert_eq!(
        locked(&rig.fake.decoders)[1],
        (AVC.to_string(), 1280, 720, 90)
    );
    // The phone is turned upright: the same decoder turns.
    let mut upright = example("camera_state/on-front-turned");
    upright["video"]["rotation"] = json!(0);
    rig.says(&upright);
    until("the turn", || *locked(&rig.fake.turns) == [0]).await;
    assert_eq!(locked(&rig.fake.decoders).len(), 2);
    assert_eq!(rig.state().await["video"]["rotation"], 0);
    // The lens is remembered for the next start.
    let rows = rig.manager.phones().await;
    assert_eq!(rows[0]["options"]["lens"], "front");

    assert!(rig.manager.set(PHONE, &json!({"zoom": 0.5})).await.is_err());
    assert!(rig
        .manager
        .set(PHONE, &json!({"colour": "red"}))
        .await
        .is_err());

    // Stopped by hand: at once, whoever uses the node.
    while rig.heard.try_recv().is_ok() {}
    rig.manager.stop(PHONE).await.unwrap();
    assert_eq!(rig.hears().await, json!({"t": "camera_stop"}));
    assert_eq!(rig.becomes("off", Some("stopped")).await["forced"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn frames_before_a_key_frame_and_packets_from_elsewhere_are_not_decoded() {
    let mut rig = Rig::new();
    rig.manager
        .enable(PHONE, &json!({"audio": false}))
        .await
        .unwrap();
    rig.fake.camera(true);
    let start = rig.hears().await;
    let mut on = example("camera_state/on");
    on.as_object_mut().unwrap().remove("audio");
    rig.says(&on);
    rig.becomes("on", None).await;
    assert_eq!(rig.hears().await["t"], "keyframe");

    // Somebody else on the network who learnt the port: not the phone's address, dropped unread (and without the
    // key its frames would not open either).
    let mut stranger = Media::from(&start, Ipv4Addr::new(127, 0, 0, 2));
    stranger.video(&[1, 1, 1], true, 0);
    let mut wrong_key = start.clone();
    wrong_key["key"] = json!("AAECAwQFBgcICQoLDA0ODw==");
    Media::of(&wrong_key).video(&[2, 2, 2], true, 0);

    // The phone's frame that is no key frame: not decoded, a key frame asked for (not more than twice a second).
    let mut media = Media::of(&start);
    media.video_seq = 1;
    tokio::time::sleep(Duration::from_millis(550)).await;
    media.video(&[3, 3, 3], false, 33_000);
    assert_eq!(rig.hears().await["t"], "keyframe");
    media.video(&[4, 4, 4], true, 66_000);
    media.video(&[5, 5, 5], false, 99_000);
    until("the frames from the key frame on", || {
        locked(&rig.fake.units).len() == 2
    })
    .await;
    assert_eq!(*locked(&rig.fake.units), [vec![4, 4, 4], vec![5, 5, 5]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_out_of_reach_or_too_old_is_said_so() {
    let mut rig = Rig::new();
    rig.manager.enable(PHONE, &json!({})).await.unwrap();
    rig.phone.unreachable.store(true, Ordering::SeqCst);
    rig.fake.camera(true);
    let off = rig.becomes("off", Some("unreachable")).await;
    assert_eq!(off["detail"], "Pixel does not answer");
    // Tried a few times, then left alone until the node is used anew.
    until("the tries", || {
        rig.phone.links.load(Ordering::SeqCst) == 1 + RETRIES
    })
    .await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(rig.phone.links.load(Ordering::SeqCst), 1 + RETRIES);

    // In reach again, but its Luch does not know the message.
    rig.phone.unreachable.store(false, Ordering::SeqCst);
    rig.fake.camera(false);
    tokio::time::sleep(Duration::from_millis(50)).await;
    rig.fake.camera(true);
    rig.hears().await;
    rig.says(&json!({"t": "error", "code": "unknown", "for": "camera_start"}));
    rig.becomes("off", Some("unsupported")).await;

    // The connection goes while the camera is on: off, and connected again for the program still there.
    rig.fake.camera(false);
    tokio::time::sleep(Duration::from_millis(50)).await;
    rig.fake.camera(true);
    rig.hears().await;
    let mut on = example("camera_state/on");
    on.as_object_mut().unwrap().remove("audio");
    rig.says(&on);
    rig.becomes("on", None).await;
    let links = rig.phone.links.load(Ordering::SeqCst);
    *locked(&rig.phone.says) = None;
    until("a new connection", || {
        rig.phone.links.load(Ordering::SeqCst) == links + 1
    })
    .await;
    assert!(locked(&rig.states)
        .iter()
        .any(|s| s["reason"] == "disconnected"));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_enabled_is_kept_and_the_options_are_checked() {
    let dir = std::env::temp_dir().join(format!("luch-camera-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("cameras.json");
    let fake = Fake::new();
    let rig = Rig::with(fake.clone(), fake.backend(), Some(file.clone()), quick());
    let unknown = rig.manager.enable("someone", &json!({})).await.unwrap_err();
    assert!(unknown.contains("has not offered a camera"), "{unknown}");
    for (wrong, why) in [
        (json!({"width": 1281}), "even"),
        (json!({"fps": 0}), "fps must be 1 to 120"),
        (json!({"video": false, "audio": false}), "nothing to enable"),
        (json!({"video": "yes"}), "true or false"),
    ] {
        let e = rig.manager.enable(PHONE, &wrong).await.unwrap_err();
        assert!(e.contains(why), "{e}");
    }
    assert!(rig
        .manager
        .start(PHONE)
        .await
        .unwrap_err()
        .contains("not enabled"));
    rig.manager
        .enable(PHONE, &json!({"video": false}))
        .await
        .unwrap();
    // Other options: other nodes.
    rig.manager
        .set(PHONE, &json!({"video": true, "width": 640, "height": 480}))
        .await
        .unwrap();
    assert_eq!(
        locked(&fake.nodes)
            .iter()
            .map(|n| (n.2, n.3))
            .collect::<Vec<_>>(),
        [(0, 0), (640, 480), (0, 0)]
    );
    drop(rig);

    // luchd starts again: the nodes are there before the phone is.
    let fake = Fake::new();
    let rig = Rig::with(fake.clone(), fake.backend(), Some(file.clone()), quick());
    locked(&rig.phone.offers).clear();
    fake.no_pipewire.store(true, Ordering::SeqCst);
    assert!(
        rig.manager.restore().await.is_err(),
        "PipeWire is not up yet"
    );
    fake.no_pipewire.store(false, Ordering::SeqCst);
    rig.manager.restore().await.unwrap();
    assert_eq!(
        locked(&fake.nodes)[0],
        (
            format!("luch.camera.{PHONE}"),
            "Pixel (Luch)".to_string(),
            640,
            480,
            30
        )
    );
    let rows = rig.manager.phones().await;
    assert_eq!(rows[0]["name"], "Pixel");
    assert_eq!(rows[0]["connected"], false);
    assert_eq!(rows[0]["enabled"], true);
    assert_eq!(
        rows[0]["camera"],
        example("welcome/android-phone-camera")["camera"]
    );

    rig.manager.disable(PHONE).await.unwrap();
    assert_eq!(rig.manager.phones().await, json!([]));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_preview_is_the_newest_picture_small_and_made_only_while_somebody_looks() {
    let mut rig = Rig::new();
    rig.manager.enable(PHONE, &json!({})).await.unwrap();
    rig.manager.start(PHONE).await.unwrap();
    let start = rig.hears().await;
    rig.says(&example("camera_state/on"));
    rig.becomes("on", None).await;
    assert_eq!(rig.hears().await, json!({"t": "keyframe"}));
    let mut media = Media::of(&start);
    media.video(&[1, 2, 3], true, 1_000_000);
    until("the frame reaches the decoder", || {
        locked(&rig.fake.units).len() == 1
    })
    .await;
    // Nobody looked when it came: nothing was kept.
    assert_eq!(rig.manager.preview(PHONE).await.unwrap(), None);
    // Looked at now: the next picture is kept, 480 wide at the node's shape, red.
    media.video(&[4, 5, 6], false, 1_033_000);
    until("the next one too", || locked(&rig.fake.units).len() == 2).await;
    let shot = rig
        .manager
        .preview(PHONE)
        .await
        .unwrap()
        .expect("a preview");
    assert_eq!((shot.width, shot.height, shot.seq), (480, 270, 1));
    assert_eq!(shot.rgba.len(), 480 * 270 * 4);
    let px = &shot.rgba[..4];
    assert!(
        px[0] > 240 && px[1] < 10 && px[2] < 10 && px[3] == 255,
        "red: {px:?}"
    );
    media.video(&[7, 8, 9], false, 1_066_000);
    until("a third", || locked(&rig.fake.units).len() == 3).await;
    assert_eq!(rig.manager.preview(PHONE).await.unwrap().unwrap().seq, 2);
    // Its microphone alone has no picture to look at; a phone not enabled is said so.
    rig.manager
        .enable(PHONE, &json!({"video": false}))
        .await
        .unwrap();
    assert!(rig
        .manager
        .preview(PHONE)
        .await
        .unwrap_err()
        .contains("microphone"));
    assert!(rig
        .manager
        .preview("nobody")
        .await
        .unwrap_err()
        .contains("not enabled"));
}

#[test]
fn small_rgba_keeps_the_shape_and_the_colours() {
    // White, black, and 640x360 made 480x270; a picture smaller than the most stays its size.
    let (w, h, px) = small_rgba(&i420(640, 360, (235, 128, 128)), 640, 360, 480).unwrap();
    assert_eq!((w, h), (480, 270));
    assert!(px.chunks(4).all(|p| p == [255, 255, 255, 255]));
    let (w, h, px) = small_rgba(&i420(320, 240, (16, 128, 128)), 320, 240, 480).unwrap();
    assert_eq!((w, h), (320, 240));
    assert!(px.chunks(4).all(|p| p == [0, 0, 0, 255]));
    // An odd size has its chroma rounded up; a buffer of another size is no picture.
    assert!(small_rgba(&i420(161, 121, (128, 128, 128)), 161, 121, 480).is_some());
    assert_eq!(small_rgba(&[0; 10], 640, 360, 480), None);
}
