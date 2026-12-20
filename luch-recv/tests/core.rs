//! The receiver's network side without GStreamer (`--no-default-features --features testing`): a program's own
//! media (`media::Media`, as the OBS source has) gets every access unit with the sender's pts and the sound paced by
//! the wall clock, after pairing with the code shown, and says of itself what its `About` says.

use luch_recv::{
    desktop::{Asked, Prompt},
    media::{self, About, AudioOut, Decoder, Media, Paced, Shown, VideoOut},
    testing::{self, Laptop},
    Options,
};
use serde_json::{json, Value};
use std::{
    net::IpAddr,
    sync::{atomic::Ordering, Arc, Mutex},
    time::Duration,
};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

/// The codes shown go to the channel; what is told and taken down to `Seen::told`.
struct Codes(UnboundedSender<String>, Arc<Mutex<Seen>>);

impl Prompt for Codes {
    fn code(&self, _: &str, code: &str) -> Asked {
        let _ = self.0.send(code.to_string());
        Asked::new(None).0
    }
    fn ask(&self, _: &str, _: &str) -> Option<Asked> {
        None
    }
    fn tell(&self, key: &str, summary: &str, _: &str) {
        let mut g = self.1.lock().unwrap_or_else(|e| e.into_inner());
        g.told.push(format!("up {key}: {summary}"));
    }
    fn untell(&self, key: &str) {
        let mut g = self.1.lock().unwrap_or_else(|e| e.into_inner());
        g.told.push(format!("down {key}"));
    }
}

#[derive(Default)]
struct Seen {
    /// The decoder says it waits for a key frame.
    wants_key: bool,
    opened: Vec<(String, String)>,
    units: Vec<(Vec<u8>, u32)>,
    loud: usize,
    frames: usize,
    /// What the receiver put on the screen and took down.
    told: Vec<String>,
    /// How far the picture was turned clockwise, each time.
    turns: Vec<u32>,
}

struct Rec(Arc<Mutex<Seen>>);

struct Pic(Arc<Mutex<Seen>>, Shown);

impl VideoOut for Pic {
    fn push(&self, au: &[u8], pts_us: u32) {
        self.0.lock().unwrap().units.push((au.to_vec(), pts_us));
        self.1.frames.fetch_add(1, Ordering::Relaxed);
    }
    fn error(&self) -> Option<(String, bool)> {
        None
    }
    fn shown(&self) -> &Shown {
        &self.1
    }
    fn wants_keyframe(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).wants_key
    }
    fn turn(&self, clockwise: u32) {
        self.0.lock().unwrap().turns.push(clockwise);
    }
}

impl Media for Rec {
    fn decoders(&self) -> Vec<Decoder> {
        vec![Decoder {
            mime: media::AVC,
            name: "h264".into(),
            hardware: false,
            max: None,
            ten_bit: false,
        }]
    }
    fn sound(&self) -> Vec<&'static str> {
        media::sound_formats(media::plays_opus(), false)
    }
    fn about(&self) -> About {
        About {
            model: "Test".into(),
            max: (1920, 1080),
            input: false,
            turns: true,
        }
    }
    fn video(&self, codec: &str, _: &Value, sender: &str) -> Result<Box<dyn VideoOut>, String> {
        self.0
            .lock()
            .unwrap()
            .opened
            .push((codec.into(), sender.into()));
        Ok(Box::new(Pic(self.0.clone(), Shown::default())))
    }
    fn audio(
        &self,
        codec: &str,
        rate: u32,
        channels: u32,
        frame_ms: f64,
        _: &str,
    ) -> Result<Box<dyn AudioOut>, String> {
        let seen = self.0.clone();
        Ok(Box::new(Paced::new(
            codec,
            rate,
            channels,
            frame_ms,
            30,
            Box::new(move |s, _, _| {
                let mut g = seen.lock().unwrap_or_else(|e| e.into_inner());
                g.frames += 1;
                if s.iter().any(|&v| v.unsigned_abs() > 1000) {
                    g.loud += 1;
                }
            }),
        )?))
    }
}

async fn receiver_with(
    seen: Arc<Mutex<Seen>>,
) -> (
    luch_recv::Running,
    UnboundedReceiver<String>,
    Arc<Mutex<Seen>>,
    std::path::PathBuf,
) {
    receiver_on(seen, [127, 0, 0, 1].into()).await
}

async fn receiver_on(
    seen: Arc<Mutex<Seen>>,
    listen: std::net::Ipv4Addr,
) -> (
    luch_recv::Running,
    UnboundedReceiver<String>,
    Arc<Mutex<Seen>>,
    std::path::PathBuf,
) {
    let dir = std::env::temp_dir().join(format!("luch-recv-core-{}", uuid::Uuid::new_v4()));
    let (tx, codes) = unbounded_channel();
    let running = luch_recv::start(
        Options {
            dir: dir.clone(),
            name: "OBS: Test".into(),
            allow_plain: false,
            announce: false,
            listen,
            plain_port: 0,
            tls_port: 0,
            media: Arc::new(Rec(seen.clone())),
        },
        Arc::new(Codes(tx, seen.clone())),
    )
    .await
    .unwrap();
    (running, codes, seen, dir)
}

async fn receiver() -> (
    luch_recv::Running,
    UnboundedReceiver<String>,
    Arc<Mutex<Seen>>,
    std::path::PathBuf,
) {
    receiver_with(Arc::new(Mutex::new(Seen::default()))).await
}

/// A receiver on every address listens on IPv4 and IPv6 at the same ports (PROTOCOL.md 2): a sender over IPv6 pairs,
/// starts and has its picture taken from its own address, a sender over IPv4 too (its mapped address read as IPv4).
#[tokio::test(flavor = "multi_thread")]
async fn senders_of_both_families_pair_and_show_on_one_port() {
    if std::net::TcpListener::bind("[::1]:0").is_err() {
        return eprintln!("no IPv6 loopback here: skipped");
    }
    let seen = Arc::new(Mutex::new(Seen::default()));
    let (running, mut codes, _, dir) = receiver_on(seen.clone(), [0, 0, 0, 0].into()).await;
    for host in ["::1", "127.0.0.1"] {
        let host: IpAddr = host.parse().unwrap();
        let me = Laptop::new();
        let (mut c, _) = testing::pair(host, running.tls_port, &me, || async {
            tokio::time::timeout(Duration::from_secs(5), codes.recv())
                .await
                .ok()
                .flatten()
        })
        .await
        .unwrap();
        c.send(json!({"t": "start", "mode": "mirror",
            "video": {"codec": "video/avc", "width": 320, "height": 240, "fps": 30}}))
            .await;
        let ready = c.until("ready").await.unwrap();
        let before = seen.lock().unwrap().units.len();
        let mut video = testing::Media::new(&ready, "video_port", host).unwrap();
        let mut au = vec![0, 0, 0, 1, 9, 0xf0, 0, 0, 1, 5];
        au.extend(std::iter::repeat_n(7u8, 100));
        for i in 0..20u32 {
            video.video(&au, i == 0, i * 33_333);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let after = seen.lock().unwrap().units.len();
        assert!(after > before, "{host}: no picture taken");
        c.send(json!({"t": "stop"})).await;
        drop(c);
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    drop(running);
    let _ = std::fs::remove_dir_all(dir);
}

/// A decoder that waits for a key frame (opened again mid-stream) has the sender asked for one every 300 ms, not
/// only after a loss.
#[tokio::test(flavor = "multi_thread")]
async fn a_decoder_waiting_for_a_key_frame_has_one_asked_for() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let (running, mut codes, _, dir) = receiver_with(seen.clone()).await;
    let host: IpAddr = [127, 0, 0, 1].into();
    let me = Laptop::new();
    let (mut c, _) = testing::pair(host, running.tls_port, &me, || async {
        tokio::time::timeout(Duration::from_secs(5), codes.recv())
            .await
            .ok()
            .flatten()
    })
    .await
    .unwrap();
    c.send(json!({"t": "start", "mode": "mirror",
        "video": {"codec": "video/avc", "width": 320, "height": 240, "fps": 30}}))
        .await;
    let ready = c.until("ready").await.unwrap();
    let mut video = testing::Media::new(&ready, "video_port", host).unwrap();
    let unit = |idr: bool| {
        let mut au = vec![0, 0, 0, 1, 9, 0xf0, 0, 0, 1, if idr { 5 } else { 1 }];
        au.extend(std::iter::repeat_n(7u8, 1000));
        au
    };
    // Pictures at 30 fps, the first an IDR: the stream itself wants nothing. `phase` is how long it goes on, and
    // what it counts are the key frames asked for meanwhile.
    let mut n = 0u32;
    let mut phase = async |c: &mut testing::Channel, ms: u64| {
        let mut asked = 0;
        let until = std::time::Instant::now() + Duration::from_millis(ms);
        while std::time::Instant::now() < until {
            video.video(&unit(n == 0), n == 0, n * 33_333);
            n += 1;
            let next = std::time::Instant::now() + Duration::from_millis(33);
            while let Some(w) = next.checked_duration_since(std::time::Instant::now()) {
                if let Ok(Some(v)) = tokio::time::timeout(w, c.recv()).await {
                    if v["t"] == "keyframe" {
                        asked += 1;
                    }
                }
            }
        }
        asked
    };
    phase(&mut c, 500).await; // the one asked with `ready`
    assert_eq!(phase(&mut c, 700).await, 0, "a stream that has its IDR");
    seen.lock().unwrap().wants_key = true;
    let asked = phase(&mut c, 1_000).await;
    // Every 300 ms: three or four in a second, not one a picture.
    assert!((3..=5).contains(&asked), "asked {asked} times in a second");
    seen.lock().unwrap().wants_key = false;
    phase(&mut c, 400).await; // what was asked before is read first
    assert_eq!(phase(&mut c, 800).await, 0, "no more once it has one");
    drop(running);
    let _ = std::fs::remove_dir_all(dir);
}

/// PROTOCOL.md 4, Turning: a sender that sends its screen as the panel is says how it stands; the picture is turned
/// back, (360 - rotation) clockwise, each time it changes.
#[tokio::test(flavor = "multi_thread")]
async fn a_senders_turned_screen_is_turned_back() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let (running, mut codes, _, dir) = receiver_with(seen.clone()).await;
    let host: IpAddr = [127, 0, 0, 1].into();
    let me = Laptop::new();
    let (mut c, welcome) = testing::pair(host, running.tls_port, &me, || async {
        tokio::time::timeout(Duration::from_secs(5), codes.recv())
            .await
            .ok()
            .flatten()
    })
    .await
    .unwrap();
    assert_eq!(welcome["turns"], true, "{welcome}");
    c.send(json!({"t": "start", "mode": "mirror",
        "video": {"codec": "video/avc", "width": 720, "height": 1440, "fps": 60}}))
        .await;
    c.until("ready").await.unwrap();
    for rotation in [0, 270, 270, 180, 90, 0] {
        c.send(json!({"t": "display", "current": "1440x720@60", "rotation": rotation}))
            .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    // Not answered as an unknown message.
    while let Ok(Some(v)) = tokio::time::timeout(Duration::from_millis(100), c.recv()).await {
        assert_ne!(v["t"], "error", "{v}");
    }
    assert_eq!(seen.lock().unwrap().turns, vec![0, 90, 180, 270, 0]);
    drop(running);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_programs_own_media_gets_the_picture_and_the_sound() {
    if !media::plays_opus() {
        eprintln!("skipped: no libopus here");
        return;
    }
    let (running, mut codes, seen, dir) = receiver().await;
    let host: IpAddr = [127, 0, 0, 1].into();
    let me = Laptop::new();
    let (mut c, welcome) = testing::pair(host, running.tls_port, &me, || async {
        tokio::time::timeout(Duration::from_secs(5), codes.recv())
            .await
            .ok()
            .flatten()
    })
    .await
    .unwrap();
    assert_eq!(welcome["model"], "Test");
    assert_eq!(welcome["max"], "1920x1080");
    assert!(
        welcome.get("input").is_none(),
        "no window, no input: {welcome}"
    );
    assert_eq!(welcome["decoders"], json!(["video/avc"]));

    c.send(json!({"t": "start", "mode": "mirror",
        "video": {"codec": "video/avc", "width": 320, "height": 240, "fps": 30},
        "audio": {"codec": "audio/opus", "rate": 48000, "channels": 2, "frame_ms": 5}}))
        .await;
    let ready = c.until("ready").await.unwrap();
    assert_eq!(ready["crypt"], "aes-128-gcm", "sealed over TLS");
    let mut video = testing::Media::new(&ready, "video_port", host).unwrap();
    let mut audio = testing::Media::new(&ready, "audio_port", host).unwrap();
    let packets = testing::opus_tone(200, 5).unwrap();
    let units: Vec<Vec<u8>> = (0..30u8)
        .map(|i| {
            let mut au = vec![0, 0, 0, 1, 9, 0xf0, 0, 0, 1, if i == 0 { 5 } else { 1 }];
            au.extend(std::iter::repeat_n(i, 3000)); // three shards each
            au
        })
        .collect();
    let stalls = testing::Stalls::watch();
    let start = std::time::Instant::now();
    for (k, p) in packets.iter().enumerate() {
        let due = start + Duration::from_millis(5 * k as u64);
        if let Some(w) = due.checked_duration_since(std::time::Instant::now()) {
            tokio::time::sleep(w).await;
        }
        audio.audio(p, false, (k as u32) * 5_000);
        if k % 6 == 0 && k / 6 < units.len() {
            let i = k / 6;
            video.video(&units[i], i == 0, (i as u32) * 33_333);
        }
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    {
        let g = seen.lock().unwrap();
        assert_eq!(
            g.opened,
            vec![("video/avc".to_string(), "Linux Laptop".to_string())]
        );
        assert_eq!(g.units.len(), units.len(), "every access unit, whole");
        for (i, (au, pts)) in g.units.iter().enumerate() {
            assert_eq!(au, &units[i]);
            assert_eq!(*pts, i as u32 * 33_333, "the sender's pts");
        }
        // The sound came out and was decoded; how much of it whole only a machine that kept time can tell.
        assert!(
            g.frames > 0 && g.loud > 0,
            "{} frames, {} loud",
            g.frames,
            g.loud
        );
        if stalls.kept() {
            assert!(g.frames >= 150, "sound paced 5 ms a frame: {}", g.frames);
            assert!(
                g.loud >= 100,
                "the tone came out of the decoder: {} loud of {}",
                g.loud,
                g.frames
            );
        }
    }
    c.send(json!({"t": "stop"})).await;
    c.send(json!({"t": "bye"})).await;
    drop(c);

    // Paired: the same sender comes straight in, no code.
    let mut again = testing::Channel::tls(host, running.tls_port, &me)
        .await
        .unwrap();
    again.hello(false, &["mirror"]).await;
    let w = again.until("welcome").await.unwrap();
    assert_eq!(w["v"], 1);
    assert!(codes.try_recv().is_err(), "no code the second time");
    drop(running);
    let _ = std::fs::remove_dir_all(dir);
}

/// Sound and no picture (PROTOCOL.md 4, "When sound comes and no picture"): 5 s after the start, with the sender's
/// stats saying its shared window is hidden, the words go up; the first video datagram takes them down.
#[tokio::test(flavor = "multi_thread")]
async fn sound_and_no_picture_is_said_and_unsaid() {
    let (running, mut codes, seen, dir) = receiver().await;
    let host: IpAddr = [127, 0, 0, 1].into();
    let me = Laptop::new();
    let (mut c, _) = testing::pair(host, running.tls_port, &me, || async {
        tokio::time::timeout(Duration::from_secs(5), codes.recv())
            .await
            .ok()
            .flatten()
    })
    .await
    .unwrap();
    // From before the start: the session's own clock starts later, so 5 s here is at least as long.
    let start = std::time::Instant::now();
    c.send(json!({"t": "start", "mode": "mirror",
        "video": {"codec": "video/avc", "width": 320, "height": 240, "fps": 30},
        "audio": {"codec": "audio/pcm", "rate": 48000, "channels": 2, "frame_ms": 5}}))
        .await;
    let ready = c.until("ready").await.unwrap();
    let mut video = testing::Media::new(&ready, "video_port", host).unwrap();
    let mut audio = testing::Media::new(&ready, "audio_port", host).unwrap();
    let silence = vec![0u8; 960];
    let says = |what: &str| {
        seen.lock()
            .unwrap()
            .told
            .iter()
            .any(|t| t.starts_with(what))
    };
    let mut k = 0u32;
    while start.elapsed() < Duration::from_secs(8) && !says("up no_picture") {
        audio.audio(&silence, false, k * 5_000);
        k += 1;
        if k % 200 == 1 {
            c.send(json!({"t": "sender_stats", "fps": 0, "capture": "app_hidden"}))
                .await;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let after = start.elapsed();
    assert!(
        says("up no_picture: Linux Laptop shares one app"),
        "{:?}",
        seen.lock().unwrap().told
    );
    assert!(after >= Duration::from_secs(5), "not before 5 s: {after:?}");
    let mut au = vec![0, 0, 0, 1, 9, 0xf0, 0, 0, 1, 5];
    au.extend(std::iter::repeat_n(7u8, 1000));
    video.video(&au, true, 0);
    let until = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < until && !says("down no_picture") {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(says("down no_picture"), "{:?}", seen.lock().unwrap().told);
    drop(running);
    let _ = std::fs::remove_dir_all(dir);
}
