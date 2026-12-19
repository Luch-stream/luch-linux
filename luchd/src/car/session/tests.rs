//! The session against linauto's simulated head unit, in this process: TLS, discovery, the mode, pictures within the
//! credit, a tap that shows the screen, the car moving that takes it away, the car ending it. Needs an H.264
//! encoder in this machine's GStreamer (x264, openh264 or VA-API); without one it says so and passes.

use super::*;
use linauto_protocol::identity;
use linauto_protocol::ids::touch_action;
use linauto_protocol::sim::{HeadUnit, HeadUnitConfig, SimEvent};
use linauto_protocol::tls::{PeerVerify, TlsConfig};
use std::sync::Mutex as StdMutex;
use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};

fn tls(name: &str) -> TlsConfig {
    let id = identity::create_self_signed(name, 1).unwrap();
    let mut t = TlsConfig::new(id.cert_pem, id.key_pem);
    t.verify = PeerVerify::None;
    t
}

fn have_encoder() -> bool {
    let _ = gstreamer::init();
    video::encoder(
        &Mode {
            width: 800,
            height: 480,
            margin_w: 0,
            margin_h: 0,
            fps: 30,
        },
        &[],
    )
    .is_some()
}

struct Car {
    hu: HeadUnit,
    events: Vec<SimEvent>,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_whole_connection_with_the_simulated_head_unit() {
    if !have_encoder() {
        std::eprintln!("no H.264 encoder here: skipped");
        return;
    }
    std::env::set_var(
        "XDG_STATE_HOME",
        std::env::temp_dir().join(format!("luch-car-test-{}", std::process::id())),
    );
    let (phone_io, car_io) = duplex(1 << 20);
    let (prd, pwr) = tokio::io::split(phone_io);
    let (mut crd, mut cwr) = tokio::io::split(car_io);
    let opened = Arc::new(StdMutex::new(0));
    let o = opened.clone();
    let open: OpenScreen = Arc::new(move || {
        *o.lock().unwrap() += 1;
        // A made-up screen: the dashboard's pipeline stands for the portal's here.
        Box::pin(async {
            Ok((
                Source::Dashboard,
                Box::new(()) as Box<dyn std::any::Any + Send>,
            ))
        })
    });
    let setup = Setup {
        tls: tls("phone"),
        name: "Luch".into(),
        open_screen: open,
        board: Board {
            status: super::super::words::status("Simulated Car"),
            hint: super::super::words::hint(false),
            playing: "Artist — Song".into(),
        },
        max: (1920, 1080, 30),
        playing: Arc::new(StdMutex::new(String::new())),
    };
    let rec = Record::new("test");
    let (ask_tx, ask_rx) = mpsc::unbounded_channel();
    let (tell_tx, mut tell_rx) = mpsc::unbounded_channel();
    let phone = tokio::spawn(run(prd, pwr, setup, rec.clone(), ask_rx, tell_tx));

    let mut car = Car {
        hu: HeadUnit::new(HeadUnitConfig::new(tls("car"))).unwrap(),
        events: Vec::new(),
    };
    car.hu.start().unwrap();
    let mut buf = vec![0u8; 1 << 16];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut tapped = false;
    let mut drove = false;
    let mut ended = false;
    let mut moving_tap: Option<tokio::time::Instant> = None;
    let mut stopped = false;
    let mut told = Vec::new();
    loop {
        let out = car.hu.take_output();
        if !out.is_empty() {
            cwr.write_all(&out).await.unwrap();
        }
        let n = tokio::select! {
            r = crd.read(&mut buf) => r.unwrap(),
            _ = tokio::time::sleep(Duration::from_millis(50)) => 0,
        };
        if n > 0 {
            car.events.extend(car.hu.feed(&buf[..n]).unwrap());
        }
        while let Ok(t) = tell_rx.try_recv() {
            told.push(t);
        }
        let pictures = car
            .events
            .iter()
            .filter(|e| matches!(e, SimEvent::MediaData { .. }))
            .count();
        if pictures >= 5 && !tapped {
            tapped = true;
            car.hu.send_touch(touch_action::DOWN, 400, 240).unwrap();
            car.hu.send_touch(touch_action::UP, 400, 240).unwrap();
        }
        if tapped && !drove && told.contains(&Told::Showing("screen")) {
            drove = true;
            car.hu
                .send_driving_status(linauto_protocol::ids::driving_status::NO_VIDEO)
                .unwrap();
        }
        // Moving: a tap does nothing; stopped again: the screen does not come back by itself.
        let dashboards = told
            .iter()
            .filter(|t| **t == Told::Showing("dashboard"))
            .count();
        if drove && moving_tap.is_none() && dashboards >= 2 {
            moving_tap = Some(tokio::time::Instant::now());
            car.hu.send_touch(touch_action::DOWN, 400, 240).unwrap();
            car.hu.send_touch(touch_action::UP, 400, 240).unwrap();
            let _ = ask_tx.send(Ask::Screen);
        }
        if let Some(t) = moving_tap {
            if !stopped && t.elapsed() > Duration::from_millis(700) {
                stopped = true;
                car.hu
                    .send_driving_status(linauto_protocol::ids::driving_status::UNRESTRICTED)
                    .unwrap();
            }
            if stopped && !ended && t.elapsed() > Duration::from_millis(1700) {
                ended = true;
                let _ = ask_tx.send(Ask::Stop);
            }
        }
        if phone.is_finished() || tokio::time::Instant::now() > deadline {
            break;
        }
    }
    let r = phone.await.unwrap();
    assert!(r.is_ok(), "{r:?}");
    assert!(ended, "told: {told:?}; record: {}", rec.summary());
    assert!(
        car.events
            .iter()
            .any(|e| matches!(e, SimEvent::CodecConfig { .. })),
        "the parameter sets went"
    );
    assert!(
        car.events
            .iter()
            .any(|e| matches!(e, SimEvent::ByeBye { .. })),
        "it said goodbye"
    );
    assert_eq!(
        *opened.lock().unwrap(),
        1,
        "the screen asked for once: never while moving"
    );
    assert_eq!(
        told.iter()
            .filter(|t| **t == Told::Showing("screen"))
            .count(),
        1,
        "no screen while moving, nor by itself after stopping: {told:?}"
    );
    assert!(told.contains(&Told::Driving(false)), "{told:?}");
    // LUCH_CAR_DUMP=file.h264: what the car got, to look at (ffmpeg -i file.h264 -frames:v 1 shot.png).
    if let Ok(path) = std::env::var("LUCH_CAR_DUMP") {
        let mut all = Vec::new();
        for e in &car.events {
            match e {
                SimEvent::CodecConfig { data, .. } | SimEvent::MediaData { data, .. } => {
                    all.extend_from_slice(data)
                }
                _ => {}
            }
        }
        std::fs::write(path, all).unwrap();
    }
    assert!(
        told.iter()
            .any(|t| matches!(t, Told::Car(c) if c.contains("Simulated"))),
        "{told:?}"
    );
    let s = rec.summary();
    assert_eq!(s["stage"], "projected", "{s}");
    assert!(s["counts"]["pictures"].as_u64().unwrap() >= 5, "{s}");
    assert!(
        s["services"]["video"]["modes"]
            .as_array()
            .is_some_and(|m| !m.is_empty()),
        "{s}"
    );
    assert!(
        s["tls"]["version"]
            .as_str()
            .is_some_and(|v| v.contains("TLS")),
        "{s}"
    );
    assert!(!s["sensors_seen"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x == "location"));
}

#[test]
fn the_mode_closest_to_the_display() {
    let m = |index, width, height, margin_h| VideoModeInfo {
        index,
        width,
        height,
        fps: 30,
        width_margin: 0,
        height_margin: margin_h,
        density: 160,
        codec: linauto_protocol::ids::codec::VIDEO_H264_BP,
    };
    let modes = vec![m(0, 800, 480, 0), m(1, 1280, 720, 0), m(2, 1920, 1080, 0)];
    // A 1280x720 display: 720p, not the larger one.
    assert_eq!(
        choose_mode(&modes, Some((1280, 720)), (1920, 1080, 30))
            .unwrap()
            .index,
        1
    );
    // No touch screen: the largest allowed.
    assert_eq!(choose_mode(&modes, None, (1280, 720, 30)).unwrap().index, 1);
    assert_eq!(
        choose_mode(&modes, None, (1920, 1080, 30)).unwrap().index,
        2
    );
    // Only other codecs: none.
    let mut h265 = m(3, 1280, 720, 0);
    h265.codec = linauto_protocol::ids::codec::VIDEO_H265;
    assert!(choose_mode(&[h265], None, (1920, 1080, 30)).is_none());
}
