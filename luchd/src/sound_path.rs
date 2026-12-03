//! The sound path end to end, proven free of crackle (docs/audio.md): luchd sends its test tone (997 Hz, its clock
//! made to drift) to a real luch-recv on 127.0.0.1 through a bad network (loss, Pareto jitter, reordering); the
//! receiver plays into a model sound card that writes what it plays to a WAV; luch-latency's `tone` finds every
//! discontinuity in it. The numbers are printed (`--nocapture`), the test asserts none.

use crate::{hello, mirror, open_channel, read_msg, send};
use serde_json::{json, Value};
use std::{
    collections::BinaryHeap,
    net::{SocketAddr, UdpSocket},
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::sync::{broadcast, mpsc};

/// The network between the two: what netem's `loss 1% delay 5ms 10ms distribution pareto reorder 2%` does.
#[derive(Clone, Copy)]
pub struct Bad {
    pub loss: f64,
    pub delay_ms: f64,
    pub jitter_ms: f64,
    /// Sent at once, ahead of the packets still held back.
    pub reorder: f64,
}

#[derive(Default)]
pub struct ShimCount {
    pub passed: AtomicU32,
    pub lost: AtomicU32,
    pub reordered: AtomicU32,
}

/// A small, seeded generator: the same bad network every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Pareto (α 3), shifted and scaled to mean 0 and deviation 1: a long tail of late packets, like netem's table.
    fn pareto(&mut self) -> f64 {
        let x = 1.0 / (1.0 - self.next()).powf(1.0 / 3.0);
        (x - 1.5) / 0.866
    }
}

/// Forwards UDP from its own port to `to` through the bad network, until `stop`.
pub fn shim(bad: Bad, to: SocketAddr, stop: Arc<AtomicBool>) -> (u16, Arc<ShimCount>) {
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = sock.local_addr().unwrap().port();
    let count = Arc::new(ShimCount::default());
    let c = count.clone();
    std::thread::spawn(move || {
        let mut rng = Rng(0x5eed_1e55);
        // Held packets by when they go: a min-heap on (due, order).
        let mut held: BinaryHeap<std::cmp::Reverse<(Instant, u64, Vec<u8>)>> = BinaryHeap::new();
        let mut n = 0u64;
        let mut buf = [0u8; 2048];
        while !stop.load(Ordering::Relaxed) {
            let wait = held
                .peek()
                .map(|h| h.0 .0.saturating_duration_since(Instant::now()))
                .unwrap_or(Duration::from_millis(50))
                .max(Duration::from_micros(100));
            sock.set_read_timeout(Some(wait)).unwrap();
            if let Ok(len) = sock.recv(&mut buf) {
                n += 1;
                if rng.next() < bad.loss {
                    c.lost.fetch_add(1, Ordering::Relaxed);
                } else {
                    let delay = if rng.next() < bad.reorder {
                        c.reordered.fetch_add(1, Ordering::Relaxed);
                        0.0
                    } else {
                        (bad.delay_ms + bad.jitter_ms * rng.pareto()).max(0.0)
                    };
                    let due = Instant::now() + Duration::from_secs_f64(delay / 1000.0);
                    held.push(std::cmp::Reverse((due, n, buf[..len].to_vec())));
                }
            }
            while held.peek().is_some_and(|h| h.0 .0 <= Instant::now()) {
                let p = held.pop().unwrap().0 .2;
                let _ = sock.send_to(&p, to);
                c.passed.fetch_add(1, Ordering::Relaxed);
            }
        }
    });
    (port, count)
}

/// One run's numbers.
pub struct Run {
    pub report: luch_latency::tone::Report,
    /// The receiver's last stats.
    pub receiver: Value,
    pub shim: (u32, u32, u32),
    /// The model card's own numbers (luch-recv dac.rs): underruns, push to play.
    pub card: Value,
}

/// luchd's test tone to luch-recv for `secs`, through `bad`, the sender's clock `drift_ppm` off.
pub async fn run(codec: &'static str, secs: u64, drift_ppm: f64, bad: Bad) -> Run {
    // One at a time: runs side by side share the CPU, and a stall of the test machine is not the sound path's.
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    let dir = std::env::temp_dir().join(format!("luch-sound-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("played.wav");
    let tv = luch_recv::start(
        luch_recv::Options {
            dir: dir.clone(),
            name: "Living room TV".into(),
            allow_plain: true,
            announce: false,
            listen: [127, 0, 0, 1].into(),
            plain_port: 0,
            tls_port: 0,
            media: luch_recv::player::Config {
                video_sink: "fakesink".into(),
                // The model sound card (luch-recv's dac.rs): a 20 ms ring, played by the wall clock.
                audio_sink: "appsink caps=audio/x-raw,format=S16LE,layout=interleaved,rate=48000,channels=2 \
                             max-buffers=4 drop=false"
                    .into(),
                window: None,
                audio_buffer_ms: 20,
                prefer_pcm: codec == crate::limits::PCM,
                tap: Some(wav.clone()),
            },
        },
        Arc::new(NoOne),
    )
    .await
    .unwrap();

    // The control channel, bridged to the session as luchd's own connection task does; `ready` is pointed at the shim.
    let addr: SocketAddr = ([127, 0, 0, 1], tv.plain_port).into();
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let o = open_channel(
        stream,
        &hello("sender-id", "Linux Laptop", None, false),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(o.first["t"], "welcome", "{}", o.first);
    let (mut rd, mut wr) = (o.rd, o.wr);
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<mirror::Cmd>(64);
    let (ev_tx, ev_rx) = broadcast::channel::<Value>(256);
    let stop = Arc::new(AtomicBool::new(false));
    let shim_count: Arc<Mutex<Option<Arc<ShimCount>>>> = Arc::default();
    tokio::spawn(async move {
        while let Some(c) = cmd_rx.recv().await {
            match c {
                mirror::Cmd::Send(v) => {
                    let _ = send(&mut wr, &v).await;
                }
                mirror::Cmd::Bye => break,
            }
        }
    });
    {
        let (stop, shim_count) = (stop.clone(), shim_count.clone());
        tokio::spawn(async move {
            while let Ok(Some(mut v)) = read_msg(&mut rd).await {
                if v["t"] == "ready" {
                    if let Some(p) = v["audio_port"].as_u64() {
                        let (port, count) =
                            shim(bad, ([127, 0, 0, 1], p as u16).into(), stop.clone());
                        v["audio_port"] = json!(port);
                        *shim_count.lock().unwrap() = Some(count);
                    }
                }
                let _ = ev_tx.send(v);
            }
        });
    }
    let (left, _left_rx) = mpsc::unbounded_channel();
    let target = mirror::Target {
        name: "Living room TV".into(),
        address: [127, 0, 0, 1].into(),
        ifname: "lo".into(),
        source: ashpd::desktop::screencast::SourceType::MONITOR,
        size: Default::default(),
        kms: false,
        codec: "video/avc",
        niri_virtual: false,
        mirror169: false,
        ws: None,
        audio: Some(json!({"codec": codec, "rate": 48000, "channels": 2, "frame_ms": 5})),
        sound: codec,
        audio_only: true,
        virtual_scale: 1.0,
        input: None,
        id: "tv".into(),
        group: None,
        left,
        tone: Some(mirror::Tone {
            freq: 997.0,
            drift_ppm,
        }),
    };
    let stats = mirror::Stats::default();
    let (ctl_tx, ctl_rx) = mpsc::channel(4);
    let session = tokio::spawn(mirror::run(target, cmd_tx, ev_rx, ctl_rx, stats.clone()));
    let mut receiver = Value::Null;
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until {
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(
            !session.is_finished(),
            "the session ended early: {:?}",
            session.await
        );
        let r = stats.lock().unwrap()["receiver"].clone();
        if r.is_object() {
            receiver = r;
        }
    }
    // What the card played until the stop is the run; the stop itself (the sender gone, the playout fading out over
    // what it still holds) is not. The file is behind the card by its write buffer at most, so this is all before it.
    let played = std::fs::metadata(&wav).map_or(0, |m| m.len().saturating_sub(44)) as usize / 4;
    let _ = ctl_tx.send(mirror::Ctl::Stop).await;
    let ended = tokio::time::timeout(Duration::from_secs(10), session).await;
    assert!(ended.is_ok(), "the session did not stop");
    stop.store(true, Ordering::Relaxed);
    // The receiver ends its session at the stop: the card's file is complete once its sizes are written.
    let bytes = loop {
        let b = std::fs::read(&wav).unwrap_or_default();
        if b.len() > 44 && b[40..44] != [0, 0, 0, 0] {
            break b;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    drop(tv);
    let (mut x, rate) = luch_latency::tone::read_wav(&bytes).unwrap();
    x.truncate(played);
    let report = luch_latency::tone::analyse(&x, rate, &Default::default());
    let card = std::fs::read_to_string(wav.with_extension("json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    if let Ok(keep) = std::env::var("LUCH_SOUND_TEST_KEEP") {
        let _ = std::fs::copy(
            &wav,
            format!("{keep}/{}-{drift_ppm}.wav", codec.replace('/', "-")),
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
    let shim = shim_count
        .lock()
        .unwrap()
        .as_ref()
        .map(|c| {
            (
                c.passed.load(Ordering::Relaxed),
                c.lost.load(Ordering::Relaxed),
                c.reordered.load(Ordering::Relaxed),
            )
        })
        .unwrap_or_default();
    Run {
        report,
        receiver,
        shim,
        card,
    }
}

/// Nobody at the receiver: the plain port lets this sender in by `allow_plain`.
struct NoOne;

impl luch_recv::desktop::Prompt for NoOne {
    fn code(&self, _sender: &str, _code: &str) -> luch_recv::desktop::Asked {
        luch_recv::desktop::Asked::new(None).0
    }
    fn ask(&self, _sender: &str, _question: &str) -> Option<luch_recv::desktop::Asked> {
        None
    }
    fn tell(&self, _key: &str, _summary: &str, _body: &str) {}
}

pub const NETEM: Bad = Bad {
    loss: 0.01,
    delay_ms: 5.0,
    jitter_ms: 10.0,
    reorder: 0.02,
};

fn secs() -> u64 {
    std::env::var("LUCH_SOUND_TEST_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(60)
}

fn print(name: &str, r: &Run) {
    eprintln!(
        "[sound path] {name}: {}\n[sound path] {name}: shim passed {} lost {} reordered {}; card {}; receiver {}",
        r.report.summary(),
        r.shim.0,
        r.shim.1,
        r.shim.2,
        r.card,
        r.receiver
    );
    for e in r.report.events.iter().take(10) {
        eprintln!("[sound path]   {:8.3} s {:?} {:.3}", e.at_s, e.kind, e.size);
    }
}

/// The harness itself: a good network and one clock give a clean take in a few seconds.
#[tokio::test(flavor = "multi_thread")]
async fn a_good_network_and_one_clock_are_clean() {
    if !luch_recv::player::plays_opus() {
        return eprintln!("no Opus here: skipped");
    }
    let good = Bad {
        loss: 0.0,
        delay_ms: 1.0,
        jitter_ms: 0.0,
        reorder: 0.0,
    };
    let r = run(crate::limits::OPUS, 8, 0.0, good).await;
    print("opus, good network", &r);
    assert!(r.report.events.is_empty(), "{}", r.report.summary());
    assert!(r.report.thdn_db < -40.0, "{}", r.report.summary());
}

/// A minute of Opus, the sender 200 ppm fast, through loss, jitter and reordering: not one discontinuity.
#[tokio::test(flavor = "multi_thread")]
async fn opus_through_a_bad_network_and_a_fast_clock_has_no_crackle() {
    if !luch_recv::player::plays_opus() {
        return eprintln!("no Opus here: skipped");
    }
    let r = run(crate::limits::OPUS, secs(), 200.0, NETEM).await;
    print("opus +200 ppm", &r);
    assert!(
        r.report.seconds > secs() as f64 * 0.8,
        "{}",
        r.report.summary()
    );
    assert!(r.report.events.is_empty(), "{}", r.report.summary());
}

/// The same with raw PCM, the sender 200 ppm slow.
#[tokio::test(flavor = "multi_thread")]
async fn pcm_through_a_bad_network_and_a_slow_clock_has_no_crackle() {
    let r = run(crate::limits::PCM, secs(), -200.0, NETEM).await;
    print("pcm -200 ppm", &r);
    assert!(
        r.report.seconds > secs() as f64 * 0.8,
        "{}",
        r.report.summary()
    );
    assert!(r.report.events.is_empty(), "{}", r.report.summary());
}

/// Ten minutes of each: `cargo test -p luchd -- --ignored ten_minutes --nocapture`.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn ten_minutes_of_each_have_no_crackle() {
    for (codec, ppm) in [(crate::limits::OPUS, 200.0), (crate::limits::PCM, -200.0)] {
        let r = run(codec, 600, ppm, NETEM).await;
        print(&format!("{codec} {ppm} ppm, 10 min"), &r);
        assert!(r.report.events.is_empty(), "{}", r.report.summary());
    }
}
