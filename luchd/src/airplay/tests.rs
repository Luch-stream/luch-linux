//! A whole session against the fake receiver: pairing each way a device asks for it, the sound that arrives, the
//! syncs, the clock, a lost packet sent again, the volume, the end.

use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot};

use super::{
    fake::{self, Fake},
    session::{self, Ask, Auth, Chunk, Fail, Options, Proto, Session, Target},
};

fn target(addr: std::net::SocketAddr, proto: Proto) -> Target {
    Target {
        name: "Fake speaker".into(),
        addr,
        ifname: None,
        proto,
        flags: 0,
        password: false,
        auth_setup: false,
        our_id: "02:00:00:00:00:01".into(),
        our_name: "Luch test".into(),
    }
}

/// A 440 Hz tone at -30 dBFS, 16-bit big-endian stereo, `frames` long.
pub fn tone(frames: usize) -> Vec<u8> {
    let amp = 32767.0 * 10f64.powf(-30.0 / 20.0);
    let mut out = Vec::with_capacity(frames * 4);
    for i in 0..frames {
        let v = (amp * (2.0 * std::f64::consts::PI * 440.0 * i as f64 / 44100.0).sin()) as i16;
        out.extend_from_slice(&v.to_be_bytes());
        out.extend_from_slice(&v.to_be_bytes());
    }
    out
}

struct Playing {
    pcm: mpsc::Sender<Chunk>,
    asks: mpsc::Sender<(Ask, oneshot::Sender<Result<serde_json::Value, String>>)>,
    run: tokio::task::JoinHandle<String>,
    stats: session::Stats,
}

fn play(s: Session) -> Playing {
    let (pcm, rx) = mpsc::channel(256);
    let (asks, arx) = mpsc::channel(4);
    let stats = session::Stats::default();
    let run = tokio::spawn(s.run(rx, arx, stats.clone()));
    Playing {
        pcm,
        asks,
        run,
        stats,
    }
}

impl Playing {
    async fn feed(&self, pcm: &[u8]) {
        for c in pcm.chunks(441 * 4) {
            self.pcm
                .send(Chunk {
                    pcm: c.to_vec(),
                    at: Instant::now(),
                    delay: None,
                })
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    async fn ask(&self, a: Ask) -> Result<serde_json::Value, String> {
        let (tx, rx) = oneshot::channel();
        self.asks.send((a, tx)).await.unwrap();
        rx.await.unwrap()
    }
}

async fn until(f: &Fake, what: &str, ok: impl Fn(&fake::Log) -> bool) {
    for _ in 0..300 {
        if ok(&f.log.lock().unwrap()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!(
        "the fake never got {what}: {:?}",
        f.log.lock().unwrap().requests
    );
}

/// The PCM of the packets the fake opened, in order from the first.
fn heard(f: &Fake) -> Vec<u8> {
    f.log.lock().unwrap().pcm().1
}

fn must_fail(r: Result<Session, Fail>) -> Fail {
    match r {
        Ok(_) => panic!("the session started"),
        Err(e) => e,
    }
}

#[tokio::test]
async fn an_airplay_2_speaker_plays_the_tone_after_a_transient_pairing() {
    let f = Fake::start(fake::Config::default()).await;
    let o = Options {
        delay: Duration::from_millis(300),
        volume: Some(20.0),
    };
    let s = Session::start(&target(f.addr, Proto::AirPlay2), &Auth::None, &o)
        .await
        .ok()
        .unwrap();
    assert_eq!(s.how, "transient");
    let p = play(s);
    let t = tone(22050);
    p.feed(&t).await;
    // 22050 frames are 62 whole packets; the lost one (index 5) comes again.
    until(&f, "62 packets", |l| l.audio.len() >= 62).await;
    assert_eq!(heard(&f)[..62 * 1408], t[..62 * 1408]);
    assert_eq!(
        p.ask(Ask::Volume(serde_json::json!({"level": 40})))
            .await
            .unwrap()["level"],
        40
    );
    assert_eq!(p.ask(Ask::Stop).await.unwrap(), serde_json::json!({}));
    assert_eq!(p.run.await.unwrap(), "stopped");
    let l = f.log.lock().unwrap();
    assert_eq!(l.bad_packets, 0);
    assert_eq!(l.first_marker, Some(true));
    assert_eq!(l.resent.len(), 1, "the lost packet sent again");
    assert!(
        l.timing_answered >= 1,
        "the sender answers the device's clock requests"
    );
    assert!(
        l.event_answered,
        "the sender answers on the events connection"
    );
    assert_eq!(l.volumes, ["volume: -24.000000", "volume: -18.000000"]);
    assert!(l.teardown);
    // The first sync names the first frame sent and comes marked; the frame it names plays `delay` after it was heard.
    let s0 = l.syncs[0];
    assert_eq!(s0[0], 0x90);
    let first_rtp = l.pcm().0;
    assert_eq!(u32::from_be_bytes(s0[4..8].try_into().unwrap()), first_rtp);
    assert_eq!(
        u32::from_be_bytes(s0[16..20].try_into().unwrap()).wrapping_sub(first_rtp),
        (0.3f64 * 44100.0) as u32
    );
    let order: Vec<&str> = l
        .requests
        .iter()
        .map(|r| r.split(' ').next().unwrap())
        .collect();
    assert_eq!(
        order[..6],
        ["GET", "POST", "POST", "SETUP", "RECORD", "SETUP"],
        "{:?}",
        l.requests
    );
    let stream = l
        .setup_stream
        .as_ref()
        .unwrap()
        .get("streams")
        .unwrap()
        .as_array()
        .unwrap()[0]
        .clone();
    assert_eq!(
        stream.get("ct").and_then(super::plist::Plist::as_u64),
        Some(1)
    );
    assert_eq!(
        stream
            .get("audioFormat")
            .and_then(super::plist::Plist::as_u64),
        Some(0x800)
    );
    drop(l);
    let st = p.stats.lock().unwrap().clone();
    assert_eq!(st["airplay"]["proto"], "airplay2");
    assert_eq!(st["airplay"]["resent"], 1);
}

#[tokio::test]
async fn a_device_showing_a_code_pairs_once_and_lets_us_in_after() {
    let f = Fake::start(fake::Config {
        pairing: fake::Pairing::Code("4821".into()),
        ..Default::default()
    })
    .await;
    let t = target(f.addr, Proto::AirPlay2);
    let Fail::Code(pending) = must_fail(Session::start(&t, &Auth::None, &Options::default()).await)
    else {
        panic!("no code asked for");
    };
    assert!(f.log.lock().unwrap().pin_shown);
    let wrong = pending.finish("0000").await.unwrap_err();
    assert!(wrong.contains("wrong"), "{wrong}");
    let Fail::Code(pending) = must_fail(Session::start(&t, &Auth::None, &Options::default()).await)
    else {
        panic!("no code asked for");
    };
    let pairing = pending.finish("4821").await.unwrap();
    assert_eq!(pairing.their_id, f.id);
    let s = Session::start(&t, &Auth::Paired(pairing), &Options::default())
        .await
        .ok()
        .unwrap();
    assert_eq!(s.how, "paired");
    let p = play(s);
    p.feed(&tone(4410)).await;
    until(&f, "audio over a verified pairing", |l| l.audio.len() >= 12).await;
    assert_eq!(f.log.lock().unwrap().bad_packets, 0);
    p.ask(Ask::Stop).await.unwrap();
}

#[tokio::test]
async fn a_password_is_asked_for_and_pairs() {
    let f = Fake::start(fake::Config {
        pairing: fake::Pairing::Password("hunter2".into()),
        ..Default::default()
    })
    .await;
    let t = target(f.addr, Proto::AirPlay2);
    assert!(matches!(
        must_fail(Session::start(&t, &Auth::None, &Options::default()).await),
        Fail::Password
    ));
    assert!(session::pair_with_password(&t, "nope")
        .await
        .unwrap_err()
        .contains("wrong"));
    let pairing = session::pair_with_password(&t, "hunter2").await.unwrap();
    let s = Session::start(&t, &Auth::Paired(pairing), &Options::default()).await;
    assert!(s.is_ok());
}

#[tokio::test]
async fn refusals_and_a_busy_device_are_told_in_words() {
    let f = Fake::start(fake::Config {
        pairing: fake::Pairing::Refuse,
        ..Default::default()
    })
    .await;
    let e = must_fail(
        Session::start(
            &target(f.addr, Proto::AirPlay2),
            &Auth::None,
            &Options::default(),
        )
        .await,
    );
    assert!(matches!(e, Fail::Refused(_)));
    assert!(e.to_string().contains("Anyone on the Same Network"), "{e}");
    let f = Fake::start(fake::Config {
        busy: true,
        ..Default::default()
    })
    .await;
    let e = must_fail(
        Session::start(
            &target(f.addr, Proto::AirPlay2),
            &Auth::None,
            &Options::default(),
        )
        .await,
    );
    assert_eq!(e.to_string(), "it is busy playing for another device");
}

#[tokio::test]
async fn an_airplay_1_speaker_with_a_password_plays_plain_pcm() {
    let f = Fake::start(fake::Config {
        raop: true,
        raop_password: Some("pw".into()),
        ..Default::default()
    })
    .await;
    let mut t = target(f.addr, Proto::Raop);
    t.password = true;
    assert!(matches!(
        must_fail(Session::start(&t, &Auth::None, &Options::default()).await),
        Fail::Password
    ));
    let e =
        must_fail(Session::start(&t, &Auth::Password("wrong".into()), &Options::default()).await);
    assert!(e.to_string().contains("password is wrong"), "{e}");
    let s = Session::start(&t, &Auth::Password("pw".into()), &Options::default())
        .await
        .ok()
        .unwrap();
    let p = play(s);
    let tn = tone(8820);
    p.feed(&tn).await;
    until(&f, "25 packets", |l| l.audio.len() >= 25).await;
    assert_eq!(heard(&f)[..25 * 1408], tn[..25 * 1408]);
    p.ask(Ask::Stop).await.unwrap();
    let l = f.log.lock().unwrap();
    assert!(l
        .announce
        .as_ref()
        .unwrap()
        .contains("a=rtpmap:96 L16/44100/2"));
    assert!(l.teardown);
    assert_eq!(l.resent.len(), 1);
    // RAOP's sync is read with the receiver's 11025 extra frames (flags 7): its time is 250 ms before the play time.
    assert_eq!(l.syncs[0][2..4], [0, 7]);
}

/// Milliseconds from `a` to `b`, either way.
fn ms(a: Instant, b: Instant) -> f64 {
    if b >= a {
        b.duration_since(a).as_secs_f64() * 1000.0
    } else {
        -(a.duration_since(b).as_secs_f64() * 1000.0)
    }
}

/// In a group each chunk says the moment of its first frame and the delay: every sync names, for its frame, that
/// moment plus the delay (as the fake hears our clock); a new delay is a FLUSH naming the next packet, then a marked
/// sync and a marked packet from there, at the new time.
#[tokio::test]
async fn in_a_group_each_frame_plays_at_its_moment_and_a_new_delay_is_a_clean_jump() {
    let f = Fake::start(fake::Config {
        lose: None,
        ..Default::default()
    })
    .await;
    let s = Session::start(
        &target(f.addr, Proto::AirPlay2),
        &Auth::None,
        &Options::default(),
    )
    .await
    .ok()
    .unwrap();
    let p = play(s);
    let t0 = Instant::now();
    let delay = |n: usize| Duration::from_millis(if n < 22050 { 300 } else { 450 });
    for (i, c) in tone(44100).chunks(441 * 4).enumerate() {
        let n = i * 441;
        p.pcm
            .send(Chunk {
                pcm: c.to_vec(),
                at: t0 + Duration::from_secs_f64(n as f64 / 44100.0),
                delay: Some(delay(n)),
            })
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    until(&f, "125 packets, a flush and the clock", |l| {
        l.audio.len() >= 125 && l.flushes.len() == 1 && l.timing_answered >= 3
    })
    .await;
    let st = p.stats.clone();
    p.ask(Ask::Stop).await.unwrap();
    let l = f.log.lock().unwrap();
    assert_eq!(l.bad_packets, 0);
    let (rtp_first, _) = l.pcm();
    // The packet after the flush is marked, and the flush names it.
    assert_eq!(l.marked.len(), 2, "{:?}", l.marked);
    let after = l.marked[1];
    let flush_rtp = l.audio[&after].0;
    assert_eq!(l.flushes[0], format!("seq={after};rtptime={flush_rtp}"));
    // 62 packets went at 300 ms; the frames not yet sent take the new delay.
    assert_eq!(flush_rtp.wrapping_sub(rtp_first), 62 * 352);
    assert!(
        l.syncs
            .iter()
            .any(|s| s[0] == 0x90 && u32::from_be_bytes(s[4..8].try_into().unwrap()) == flush_rtp),
        "a marked sync at the jump"
    );
    assert!(l.syncs.len() >= 2);
    for s in &l.syncs {
        let frame =
            u32::from_be_bytes(s[4..8].try_into().unwrap()).wrapping_sub(rtp_first) as usize;
        let d = if frame >= 62 * 352 { 450 } else { 300 };
        let want = t0 + Duration::from_secs_f64(frame as f64 / 44100.0) + Duration::from_millis(d);
        let got = l.instant_of(u64::from_be_bytes(s[8..16].try_into().unwrap()));
        let off = ms(want, got);
        assert!(off.abs() < 1.0, "frame {frame}: {off:.3} ms off");
    }
    drop(l);
    let st = st.lock().unwrap().clone();
    assert_eq!(st["airplay"]["timed"], "pts");
    assert_eq!(st["airplay"]["flushes"], 1);
    assert_eq!(st["airplay"]["delay_ms"], 450);
}
