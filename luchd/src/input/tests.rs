//! The whole way on a private bus (`dbus-run-session`): datagrams on a UDP socket pair, the permission gate, the
//! tracker, the injector and ashpd's portal calls, against `fake_portal`.

use std::{net::UdpSocket, sync::Arc, time::Duration};

use ashpd::desktop::{remote_desktop::DeviceType, screencast::SourceType};

use super::{
    fake_portal::{self, Log, NODE},
    inject::Injector,
    map::Geometry,
    portal,
    wire::{encode, Contact, Keys, Packet, Pointer, Record, Tool},
    Answer, Input,
};

fn finger(id: u8, x: u16, y: u16) -> Contact {
    Contact {
        id,
        tool: Tool::Finger,
        button: false,
        hover: false,
        x,
        y,
        pressure: 0,
    }
}

/// The receiver's video socket and luchd's connected one, as in a session.
fn flow() -> (UdpSocket, UdpSocket) {
    let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
    let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
    sender.connect(receiver.local_addr().unwrap()).unwrap();
    receiver.connect(sender.local_addr().unwrap()).unwrap();
    (sender, receiver)
}

/// The calls after `from`, once there are `want` of them (a minute at most: a busy machine is slow, not wrong).
async fn calls_after(log: &Log, from: usize, want: usize) -> Vec<String> {
    for _ in 0..3000 {
        let calls = log.lock().unwrap()[from..].to_vec();
        if calls.len() >= want {
            return calls;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    log.lock().unwrap()[from..].to_vec()
}

fn len(log: &Log) -> usize {
    log.lock().unwrap().len()
}

#[tokio::test(flavor = "multi_thread")]
async fn portal_session_permission_and_injection() {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        eprintln!("no session bus: skipped");
        return;
    }
    let Some((portal, log)) = fake_portal::serve(7).await else {
        eprintln!("a real portal owns the name (a desktop's session bus): skipped");
        return;
    };
    let dir = std::env::temp_dir().join(format!("luch-input-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    // One RemoteDesktop session that carries the screencast: devices, sources, start, the PipeWire remote.
    let (remote, _fd) = portal::open(SourceType::MONITOR, &dir, &tokio::sync::Notify::new())
        .await
        .unwrap();
    assert_eq!(
        log.lock().unwrap().clone(),
        [
            "CreateSession",
            "SelectDevices types=7 persist=2 restore=None",
            "SelectSources types=1",
            "Start",
            "OpenPipeWireRemote"
        ]
    );
    assert_eq!(remote.node, NODE);
    assert_eq!(
        (remote.position, remote.size),
        (Some((1920, 0)), Some((1920, 1080)))
    );
    assert_eq!(
        remote.devices,
        DeviceType::KEYBOARD | DeviceType::POINTER | DeviceType::TOUCHSCREEN
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("restore-token-remote")).unwrap(),
        "token-from-the-fake"
    );

    // The next session restores with the token: no dialog.
    let mark = len(&log);
    let (pointer_only, _fd2) = portal::open(SourceType::MONITOR, &dir, &tokio::sync::Notify::new())
        .await
        .unwrap();
    assert_eq!(
        log.lock().unwrap()[mark + 1],
        "SelectDevices types=7 persist=2 restore=Some(\"token-from-the-fake\")"
    );

    let remote = Arc::new(remote);
    let geo = Geometry::from_stream(remote.position, remote.size, (1920, 1080), None);
    let (video, rx) = flow();
    let input = Input::start(
        &video,
        Injector::new(Some(remote.clone()), false, geo),
        Default::default(),
        None,
    )
    .unwrap();
    let grant = input.message(Answer::Once);
    assert_eq!(grant["grant"], "once");
    assert_eq!(
        grant["accept"],
        serde_json::json!(["touch", "pointer", "keyboard"])
    );
    assert_eq!(grant["area"], serde_json::json!([1920, 1080]));
    assert_eq!(grant["token"].as_str().unwrap().len(), 16);
    assert_eq!(
        input.message(Answer::No),
        serde_json::json!({"t": "input", "grant": "no"})
    );

    let send = |seq: u32, token: u64, records: Vec<Record>| {
        rx.send(&encode(
            &Packet {
                seq,
                time_us: 0,
                token,
                records,
            },
            None,
        ))
        .unwrap();
    };

    // Before the grant nothing is injected.
    let mark = len(&log);
    send(1, input.token, vec![Record::Touch(vec![finger(0, 0, 0)])]);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(len(&log), mark, "no input before the grant");

    input.grant(true);
    // A wrong token is dropped; the right one lands at stream coordinates of node 42.
    send(
        2,
        input.token ^ 1,
        vec![Record::Touch(vec![finger(0, 65535, 65535)])],
    );
    send(
        3,
        input.token,
        vec![Record::Touch(vec![
            finger(0, 32768, 16384),
            finger(1, 65535, 0),
        ])],
    );
    send(
        4,
        input.token,
        vec![Record::Touch(vec![finger(1, 0, 65535)])],
    );
    let calls = calls_after(&log, mark, 4).await;
    let x0 = 32768.0 / 65535.0 * 1920.0;
    let y0 = 16384.0 / 65535.0 * 1080.0;
    assert_eq!(
        calls,
        [
            format!("TouchDown stream=42 slot=0 {x0} {y0}"),
            "TouchDown stream=42 slot=1 1920 0".to_string(),
            "TouchUp slot=0".to_string(),
            "TouchMotion stream=42 slot=1 0 1080".to_string(),
        ]
    );

    // Pointer: the first record is the base; then motion, a click, a wheel notch, a smooth scroll and its end.
    let mark = len(&log);
    let p = |rel, buttons, wheel, smooth| {
        Record::Pointer(Pointer {
            buttons,
            abs: None,
            smooth,
            rel,
            wheel,
        })
    };
    send(
        5,
        input.token,
        vec![Record::Touch(vec![]), p((0, 0), 0, (0, 0), false)],
    );
    send(6, input.token, vec![p((80, -16), 1, (120, 0), false)]);
    send(7, input.token, vec![p((80, -16), 0, (180, 0), true)]);
    send(8, input.token, vec![p((80, -16), 0, (180, 0), true)]);
    let calls = calls_after(&log, mark, 7).await;
    assert_eq!(
        calls,
        [
            "TouchUp slot=1",
            "PointerMotion 5 -1",
            "PointerAxisDiscrete axis=0 1",
            "PointerButton 0x110 1",
            "PointerAxis 0 7.5 finish=false",
            "PointerButton 0x110 0",
            "PointerAxis 0 0 finish=true",
        ]
    );
    // Keys: shift and A; a key still held when the receiver falls silent is let go by the watchdog.
    let mark = len(&log);
    send(
        9,
        input.token,
        vec![Record::Keys(Keys {
            first: 0,
            events: vec![(42, true), (30, true), (30, false)],
            held: vec![42],
        })],
    );
    let calls = calls_after(&log, mark, 4).await;
    assert_eq!(
        calls,
        [
            "KeyboardKeycode 42 1",
            "KeyboardKeycode 30 1",
            "KeyboardKeycode 30 0",
            "KeyboardKeycode 42 0"
        ]
    );

    // Taken back during the session: nothing more is injected.
    input.grant(false);
    let mark = len(&log);
    send(10, input.token, vec![Record::Touch(vec![finger(3, 1, 1)])]);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(len(&log), mark);
    drop(input);

    // The fast mode: the session's Input starts with nothing to inject; the RemoteDesktop session opened once the
    // person allowed it is attached, and what comes after goes there.
    let (video2, rx2) = flow();
    let mut fast = Input::start(
        &video2,
        Injector::new(None, false, geo),
        Default::default(),
        None,
    )
    .unwrap();
    fast.portal_on_demand();
    assert_eq!(fast.request(), super::Step::Ask);
    fast.attach(remote.clone(), geo);
    let grant = fast.answer(Answer::Once);
    assert_eq!(grant["grant"], "once");
    assert_eq!(
        grant["accept"],
        serde_json::json!(["touch", "pointer", "keyboard"])
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mark = len(&log);
    rx2.send(&encode(
        &Packet {
            seq: 1,
            time_us: 0,
            token: fast.token,
            records: vec![Record::Touch(vec![finger(0, 65535, 0)])],
        },
        None,
    ))
    .unwrap();
    assert_eq!(
        calls_after(&log, mark, 1).await,
        ["TouchDown stream=42 slot=0 1920 0"]
    );
    drop(fast);
    tokio::time::sleep(Duration::from_millis(250)).await;

    // A desktop that gives the pointer but no touch screen: the first finger is the pointer.
    let mut pointer_only = pointer_only;
    pointer_only.devices = DeviceType::POINTER;
    let (video, rx) = flow();
    // With sealed media and a receiver that seals input: the grant asks for version 1, and the clear is not taken.
    let key = [9u8; 16];
    let input = Input::start(
        &video,
        Injector::new(Some(Arc::new(pointer_only)), false, geo),
        Default::default(),
        luch_proto::crypt::Seal::new(&key),
    )
    .unwrap();
    let grant = input.message(Answer::Always);
    assert_eq!(grant["accept"], serde_json::json!(["touch", "pointer"]));
    assert_eq!(grant["sealed"], true);
    input.grant(true);
    let mark = len(&log);
    let seal = luch_proto::crypt::Seal::new(&key).unwrap();
    let packet = |seq: u32, records: Vec<Record>| Packet {
        seq,
        time_us: 0,
        token: input.token,
        records,
    };
    rx.send(&encode(
        &packet(1, vec![Record::Touch(vec![finger(5, 0, 0)])]),
        None,
    ))
    .unwrap();
    let forged = luch_proto::crypt::Seal::new(&[1u8; 16]).unwrap();
    rx.send(&encode(
        &packet(1, vec![Record::Touch(vec![finger(5, 0, 0)])]),
        Some(&forged),
    ))
    .unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        len(&log),
        mark,
        "in the clear, or under another key: nothing"
    );
    let send = |seq: u32, records: Vec<Record>| {
        rx.send(&encode(&packet(seq, records), Some(&seal)))
            .unwrap()
    };
    send(
        1,
        vec![Record::Touch(vec![
            finger(5, 0, 0),
            finger(6, 65535, 65535),
        ])],
    );
    send(2, vec![Record::Touch(vec![])]);
    let calls = calls_after(&log, mark, 3).await;
    assert_eq!(
        calls,
        [
            "PointerMotionAbsolute stream=42 0 0",
            "PointerButton 0x110 1",
            "PointerButton 0x110 0"
        ]
    );

    remote.session.close().await.unwrap();
    assert!(log.lock().unwrap().iter().any(|c| c == "Session.Close"));
    let _ = std::fs::remove_dir_all(dir);

    // A portal that stops answering mid-session: the call is given up after the injector's limit, and the next events
    // do not wait for it (here: nothing else can take the pointer, so they are dropped at once).
    fake_portal::STALL_POINTER.store(true, std::sync::atomic::Ordering::SeqCst);
    let limit = Duration::from_secs(1);
    let mut stuck = Injector::new(Some(remote.clone()), false, geo).with_portal_call(limit);
    let t0 = std::time::Instant::now();
    stuck
        .inject(super::state::Event::PointerAbs { x: 0.5, y: 0.5 })
        .await;
    let first = t0.elapsed();
    assert!(
        first >= limit && first < 10 * limit,
        "the stuck call is given up: {first:?}"
    );
    // Without waiting for the stuck call again: well under its limit, however busy the machine.
    let t1 = std::time::Instant::now();
    stuck
        .inject(super::state::Event::PointerAbs { x: 0.1, y: 0.1 })
        .await;
    assert!(
        t1.elapsed() < limit / 2,
        "the next event does not wait for the stuck portal: {:?}",
        t1.elapsed()
    );
    fake_portal::STALL_POINTER.store(false, std::sync::atomic::Ordering::SeqCst);
    fake_portal::UNSTALL.notify_waiters();
    drop(stuck);

    // A dialog nobody answers (a locked screen): a Stop takes it away (its request closed, then the session: closing
    // the session alone leaves GNOME's dialog up) and ends the wait.
    fake_portal::STALL_START.store(true, std::sync::atomic::Ordering::SeqCst);
    let cancel = Arc::new(tokio::sync::Notify::new());
    let mark = len(&log);
    let stall_dir = std::env::temp_dir().join(format!("luch-input-stall-{}", std::process::id()));
    std::fs::create_dir_all(&stall_dir).unwrap();
    let waiting = {
        let (dir, cancel) = (stall_dir.clone(), cancel.clone());
        tokio::spawn(async move { portal::open(SourceType::MONITOR, &dir, &cancel).await })
    };
    // The dialog is up (Start asked), then nobody answers it.
    for _ in 0..3000 {
        if log.lock().unwrap()[mark..].iter().any(|c| c == "Start") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!waiting.is_finished(), "still waiting for the person");
    cancel.notify_one();
    let r = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the stop ends the wait")
        .unwrap();
    assert_eq!(r.err().as_deref(), Some(crate::mirror::PORTAL_STOPPED));
    let calls = calls_after(&log, mark, 6).await;
    assert!(
        calls.iter().any(|c| c == "Start")
            && calls.ends_with(&["Request.Close".to_string(), "Session.Close".to_string()]),
        "{calls:?}"
    );
    fake_portal::STALL_START.store(false, std::sync::atomic::Ordering::SeqCst);
    let _ = std::fs::remove_dir_all(stall_dir);

    // Gone with its connection: the name is not held for the rest of the tests by a fake nobody answers in.
    drop((remote, portal));
    let bus = zbus::fdo::DBusProxy::new(&zbus::Connection::session().await.unwrap())
        .await
        .unwrap();
    let name = zbus::names::BusName::try_from("org.freedesktop.portal.Desktop").unwrap();
    let released = tokio::time::timeout(Duration::from_secs(5), async {
        while bus.name_has_owner(name.clone()).await.unwrap() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(released.is_ok(), "the fake portal still owns its name");
}

#[tokio::test]
async fn the_permission_steps() {
    use super::Step;
    let geo = Geometry::alone(1920.0, 1080.0);
    let (video, _rx) = flow();
    // The fast mode without uinput: nothing injects, but a RemoteDesktop session may be opened once allowed. The
    // question is asked; a yes without the session (refused in its dialog) is a no.
    let mut i = Input::start(
        &video,
        Injector::new(None, false, geo),
        Default::default(),
        None,
    )
    .unwrap();
    assert_eq!(
        i.request(),
        Step::Reply(serde_json::json!({"t": "input", "grant": "no"}))
    );
    let mut i = Input::start(
        &video,
        Injector::new(None, false, geo),
        Default::default(),
        None,
    )
    .unwrap();
    i.portal_on_demand();
    assert!(i.needs_portal());
    assert_eq!(i.request(), Step::Ask);
    assert_eq!(
        i.answer(Answer::Once),
        serde_json::json!({"t": "input", "grant": "no"})
    );

    // uinput stands in for "something can be injected" without a portal.
    let mut i = Input::start(
        &video,
        Injector::new(None, true, geo),
        Default::default(),
        None,
    )
    .unwrap();
    assert_eq!(i.remembered(false), None);
    assert_eq!(i.request(), Step::Ask);
    assert_eq!(i.request(), Step::Wait, "one question at a time");
    let m = i.answer(Answer::Once);
    assert_eq!(m["grant"], "once");
    assert_eq!(
        m["accept"],
        serde_json::json!(["touch", "pointer", "keyboard", "gamepad", "pen"])
    );
    assert!(i.granted.load(std::sync::atomic::Ordering::Relaxed));
    assert_eq!(
        i.request(),
        Step::Reply(m),
        "asked again in the session: the same answer"
    );

    let mut i = Input::start(
        &video,
        Injector::new(None, true, geo),
        Default::default(),
        None,
    )
    .unwrap();
    assert_eq!(i.request(), Step::Ask);
    assert_eq!(
        i.answer(Answer::No),
        serde_json::json!({"t": "input", "grant": "no"})
    );
    assert!(!i.granted.load(std::sync::atomic::Ordering::Relaxed));
    assert_eq!(
        i.request(),
        Step::Reply(serde_json::json!({"t": "input", "grant": "no"})),
        "no holds for the session"
    );

    // "Always" before: granted at the start, no question.
    let mut i = Input::start(
        &video,
        Injector::new(None, true, geo),
        Default::default(),
        None,
    )
    .unwrap();
    assert_eq!(i.remembered(true).unwrap()["grant"], "always");
    assert!(matches!(i.request(), Step::Reply(m) if m["grant"] == "always"));

    // Nothing to inject with: no, without asking, even after an "always".
    let mut i = Input::start(
        &video,
        Injector::new(None, false, geo),
        Default::default(),
        None,
    )
    .unwrap();
    assert_eq!(i.remembered(true), None);
    assert_eq!(
        i.request(),
        Step::Reply(serde_json::json!({"t": "input", "grant": "no"}))
    );
}

/// A receiver without sound sends its clock requests on the video flow too (PROTOCOL.md 4k): the input reader, the
/// socket's only reader, answers them once the pts clock is there.
#[tokio::test]
async fn clock_requests_on_the_input_socket_are_answered() {
    let geo = Geometry::alone(1920.0, 1080.0);
    let (video, rx) = flow();
    rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let clock: Arc<std::sync::OnceLock<crate::sync::Now>> = Arc::default();
    let _i = Input::start(&video, Injector::new(None, false, geo), clock.clone(), None).unwrap();
    let _ = clock.set(Arc::new(|| Some(1_000_000)));
    let mut req = vec![0u8; 32];
    req[0] = crate::sync::KIND_CLOCK;
    req[8..12].copy_from_slice(&9u32.to_be_bytes());
    req[16..20].copy_from_slice(&8u32.to_be_bytes());
    req[24..32].copy_from_slice(&0xabcdefu64.to_be_bytes());
    rx.send(&req).unwrap();
    let mut buf = [0u8; 64];
    let n = rx.recv(&mut buf).unwrap();
    assert_eq!(n, 48);
    assert_eq!(buf[1], crate::sync::F_REPLY);
    assert_eq!(
        u64::from_be_bytes(buf[32..40].try_into().unwrap()),
        1_000_000
    );
}

/// An iPad's Pencil as the iOS receiver sends it: hovering in, down, fifty strokes with pressure and tilt, up,
/// hovering out, nothing. Through the tracker and the uinput pen, the device sees the pen come, touch, move every
/// time, lift and leave; and a Pencil that falls silent while down is let go by the watchdog.
#[test]
fn an_ipad_pencil_comes_draws_lifts_and_leaves() {
    use super::inject::pen_step;
    use super::state::{Event, Tracker, WATCHDOG};
    use super::uinput::{
        ABS_DISTANCE, ABS_PRESSURE, ABS_TILT_X, ABS_X, ABS_Y, BTN_TOOL_PEN, BTN_TOUCH, EV_ABS,
        EV_KEY,
    };
    use super::wire::PenInfo;
    use std::time::Instant;
    const TOKEN: u64 = 0x1234;
    let geo = Geometry::alone(1920.0, 1080.0);
    let stylus = |x: u16, y: u16, pressure: u16, hover: bool| Contact {
        id: 0,
        tool: Tool::Stylus,
        button: false,
        hover,
        x,
        y,
        pressure,
    };
    let pen = |tilt: (i16, i16), distance: u16| PenInfo {
        id: 0,
        tilt: Some(tilt),
        rotation: None,
        distance: Some(distance),
        buttons: Some(0),
    };
    let mut seq = 0;
    let mut packet = |records: Vec<Record>| {
        seq += 1;
        Packet {
            seq,
            time_us: seq * 8000,
            token: TOKEN,
            records,
        }
    };
    let mut tracker = Tracker::new(TOKEN);
    let mut last = None;
    let start = Instant::now();
    // Every report the device gets, in order (each ends with its own SYN).
    let mut device = |events: Vec<Event>| -> Vec<Vec<(u16, u16, i32)>> {
        events
            .into_iter()
            .flat_map(|e| match e {
                Event::Pen(p) => pen_step(&mut last, Some(p), Some(geo.layout_fraction(p.x, p.y))),
                Event::PenOut => pen_step(&mut last, None, None),
                other => panic!("only the pen: {other:?}"),
            })
            .collect()
    };
    let has =
        |frames: &[Vec<(u16, u16, i32)>], e: (u16, u16, i32)| frames.iter().any(|f| f.contains(&e));

    // Hovering in: the pen is near, not touching.
    let f = device(tracker.apply(
        &packet(vec![
            Record::Touch(vec![stylus(30000, 20000, 0, true)]),
            Record::Pen(vec![pen((1500, 3300), 20000)]),
        ]),
        start,
    ));
    assert_eq!(f.len(), 1);
    assert_eq!(f[0][0], (EV_KEY, BTN_TOOL_PEN, 1));
    assert!(has(&f, (EV_KEY, BTN_TOUCH, 0)) && has(&f, (EV_ABS, ABS_TILT_X, 1500)));
    assert!(f[0].iter().any(|e| e.1 == ABS_DISTANCE && e.2 > 0), "{f:?}");
    // Down.
    let f = device(tracker.apply(
        &packet(vec![
            Record::Touch(vec![stylus(30000, 20000, 5243, false)]),
            Record::Pen(vec![pen((1526, 3377), 0)]),
        ]),
        start,
    ));
    assert!(
        has(&f, (EV_KEY, BTN_TOUCH, 1)) && has(&f, (EV_ABS, ABS_PRESSURE, 5243)),
        "{f:?}"
    );
    assert!(has(&f, (EV_ABS, ABS_DISTANCE, 0)));
    // Fifty strokes: every one moves the pen, with its pressure and tilt.
    for i in 0..50u16 {
        let (x, y) = (30000 + i * 200, 20000 + i * 100);
        let f = device(tracker.apply(
            &packet(vec![
                Record::Touch(vec![stylus(x, y, 5000 + i * 100, false)]),
                Record::Pen(vec![pen((1500 + i as i16, 3300), 0)]),
            ]),
            start,
        ));
        assert_eq!(f.len(), 1, "stroke {i}");
        let ax = (geo.layout_fraction(x as f64 / 65535.0, 0.0).0 * 32767.0).round() as i32;
        assert!(has(&f, (EV_ABS, ABS_X, ax)), "stroke {i}: {f:?}");
        assert!(f[0].iter().any(|e| e.1 == ABS_Y));
        assert!(has(&f, (EV_ABS, ABS_PRESSURE, (5000 + i * 100) as i32)));
        assert!(!has(&f, (EV_KEY, BTN_TOOL_PEN, 0)), "it stays in");
    }
    // Up, hovering: no touch, no pressure, still in.
    let f = device(tracker.apply(
        &packet(vec![
            Record::Touch(vec![stylus(40000, 25000, 0, true)]),
            Record::Pen(vec![pen((1500, 3300), 9000)]),
        ]),
        start,
    ));
    assert!(
        has(&f, (EV_KEY, BTN_TOUCH, 0)) && has(&f, (EV_ABS, ABS_PRESSURE, 0)),
        "{f:?}"
    );
    assert!(!has(&f, (EV_KEY, BTN_TOOL_PEN, 0)));
    // Gone: the contact list is empty.
    let f = device(tracker.apply(&packet(vec![Record::Touch(vec![])]), start));
    assert_eq!(f, [vec![(EV_KEY, BTN_TOOL_PEN, 0)]]);
    // And nothing more while nothing changes.
    assert!(device(tracker.apply(&packet(vec![Record::Touch(vec![])]), start)).is_empty());

    // Down again, then silence: the watchdog lifts it and takes it out.
    device(tracker.apply(
        &packet(vec![Record::Touch(vec![stylus(1000, 1000, 30000, false)])]),
        start,
    ));
    assert!(device(tracker.watchdog(start + WATCHDOG / 2)).is_empty());
    let f = device(tracker.watchdog(start + WATCHDOG * 2));
    // Lifted, then gone: two reports, as a real tablet sends them.
    assert_eq!(
        f,
        [
            vec![
                (EV_KEY, BTN_TOUCH, 0),
                (EV_ABS, ABS_PRESSURE, 0),
                (EV_ABS, ABS_DISTANCE, 1)
            ],
            vec![(EV_KEY, BTN_TOOL_PEN, 0)]
        ]
    );
}

/// A rung that takes over mid-show (ladder.rs) makes the session's input again: the person's answer goes with it, so a
/// grant for this session alone is not lost. In the same start the receiver keeps its grant and token, and the new
/// input takes that token, sending nothing; after a new start the grant goes again, under a new token. The old input
/// lets go of the socket before the new one reads it.
#[tokio::test]
async fn the_answer_goes_on_to_the_next_rungs_input() {
    use super::{Carry, Step};
    let geo = Geometry::alone(1920.0, 1080.0);
    let (video, _rx) = flow();
    let start = |token| {
        Input::start_with(
            &video,
            Injector::new(None, true, geo),
            Default::default(),
            None,
            token,
            None,
        )
        .unwrap()
    };
    let mut old = start(None);
    assert_eq!(old.request(), Step::Ask);
    let first = old.answer(Answer::Once);
    let token = old.token;
    let carry = old.end().await;
    assert_eq!(
        carry,
        Carry {
            answered: Some(Answer::Once),
            asking: false,
            token,
            last_seq: None,
        }
    );

    // The same start: the same token, granted, nothing sent.
    let mut same = start(Some(carry.token));
    assert_eq!(same.token, token);
    assert_eq!(same.take_over(carry, false), None);
    assert!(same.granted.load(std::sync::atomic::Ordering::Relaxed));
    assert_eq!(
        same.request(),
        Step::Reply(first.clone()),
        "not asked again"
    );
    let carry = same.end().await;

    // A new start: the grant again, under the new input's own token.
    let mut next = start(None);
    let again = next
        .take_over(carry, true)
        .expect("the grant is sent again");
    assert_eq!(again["grant"], "once");
    assert_ne!(again["token"], first["token"]);
    assert_eq!(
        again["token"].as_str().unwrap(),
        format!("{:016x}", next.token)
    );
    assert!(next.granted.load(std::sync::atomic::Ordering::Relaxed));
    assert_eq!(next.request(), Step::Reply(again), "not asked again");

    // A "no" is the receiver's to hear again only after a new start.
    let mut no = start(None);
    assert_eq!(no.request(), Step::Ask);
    no.answer(Answer::No);
    let carry = no.end().await;
    assert_eq!(start(Some(carry.token)).take_over(carry, false), None);
    assert_eq!(
        start(None).take_over(carry, true),
        Some(serde_json::json!({"t": "input", "grant": "no"}))
    );

    // A question still on the screen: its answer, when it comes, is the next input's; no second question.
    let mut asking = start(None);
    assert_eq!(asking.request(), Step::Ask);
    let carry = asking.end().await;
    assert_eq!(carry.answered, None);
    assert!(carry.asking);
    let mut next = start(Some(carry.token));
    assert_eq!(next.take_over(carry, false), None);
    assert_eq!(next.request(), Step::Wait);
    assert_eq!(next.answer(Answer::Always)["grant"], "always");
}

/// In the same start the next rung's input takes only datagrams newer than the last its input before took (a
/// replayed one is not injected again), and what came while no input read the socket is dropped, not played at once.
#[tokio::test(flavor = "multi_thread")]
async fn the_next_rungs_input_takes_only_newer_datagrams() {
    let geo = Geometry::alone(1920.0, 1080.0);
    let (video, rx) = flow();
    let start = |token, last| {
        Input::start_with(
            &video,
            Injector::new(None, true, geo),
            Default::default(),
            None,
            token,
            last,
        )
        .unwrap()
    };
    let send = |seq: u32, token: u64| {
        rx.send(&encode(
            &Packet {
                seq,
                time_us: 0,
                token,
                records: vec![Record::Touch(vec![finger(0, 100, 100)])],
            },
            None,
        ))
        .unwrap();
    };
    let taken = |i: &Input, want: Option<u32>| {
        let i = i.seen.clone();
        async move {
            for _ in 0..50 {
                let n = i.load(std::sync::atomic::Ordering::Relaxed);
                if (n != 0).then(|| (n - 1) as u32) == want {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            match i.load(std::sync::atomic::Ordering::Relaxed) {
                0 => None,
                n => Some((n - 1) as u32),
            }
        }
    };
    let old = start(None, None);
    old.grant(true);
    let token = old.token;
    send(5, token);
    assert_eq!(taken(&old, Some(5)).await, Some(5));
    let carry = old.end().await;
    assert_eq!(carry.last_seq, Some(5));

    // Sent while nothing reads the socket: dropped when the next input starts.
    send(6, token);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let same = start(Some(token), carry.last_seq);
    same.grant(true);
    assert_eq!(same.last_seq(), Some(5));
    // A replay of the last one taken is not taken; a newer one is.
    send(5, token);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        same.last_seq(),
        Some(5),
        "neither the replay nor the stale one is taken"
    );
    send(7, token);
    assert_eq!(taken(&same, Some(7)).await, Some(7));
}

/// The "always" of a show whose RemoteDesktop session opens first: a request before its answer waits, nobody is asked.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_before_the_always_answer_waits() {
    use super::Step;
    let geo = Geometry::alone(1920.0, 1080.0);
    let (video, _rx) = flow();
    let mut i = Input::start(
        &video,
        Injector::new(None, true, geo),
        Default::default(),
        None,
    )
    .unwrap();
    i.asking();
    assert_eq!(i.request(), Step::Wait);
    let grant = i.answer(Answer::Always);
    assert_eq!(i.request(), Step::Reply(grant));
}

/// What stops injection in a show, and the words the person gets for it (docs/input.md): a GNOME person who left
/// remote interaction off, a wlroots desktop without the portal and without /dev/uinput, a KDE window, input
/// turned off. Where anything can inject, nothing is told.
#[test]
fn what_stops_injection_is_named() {
    use super::Cannot;
    let all = DeviceType::KEYBOARD | DeviceType::POINTER;
    assert_eq!(Cannot::of("auto", Some(all), false, false), None);
    assert_eq!(
        Cannot::of("auto", Some(DeviceType::TOUCHSCREEN), false, false),
        None
    );
    assert_eq!(
        Cannot::of("auto", None, true, false),
        None,
        "uinput alone injects"
    );
    assert_eq!(
        Cannot::of("auto", Some(DeviceType::empty()), true, false),
        None
    );
    assert_eq!(
        Cannot::of("auto", Some(DeviceType::empty()), false, false),
        Some(Cannot::InteractionOff)
    );
    assert_eq!(Cannot::of("auto", None, false, false), Some(Cannot::NoWay));
    assert_eq!(
        Cannot::of("portal", None, false, true),
        Some(Cannot::KdeWindow)
    );
    assert_eq!(Cannot::of("off", Some(all), true, false), Some(Cannot::Off));
    for why in [
        Cannot::Off,
        Cannot::InteractionOff,
        Cannot::KdeWindow,
        Cannot::NoWay,
    ] {
        let (summary, body) = why.words("Living room TV");
        assert_eq!(summary, "Living room TV cannot control this computer");
        assert!(!body.is_empty() && !body.contains("  "), "{body}");
    }
    assert!(Cannot::NoWay.words("TV").1.contains("/dev/uinput"));
    assert!(Cannot::InteractionOff.words("TV").1.contains("asks again"));
}

/// A receiver asks and nothing can inject: the answer is no, and the person is told why once in the show (the
/// receiver may ask again for another kind); where something can, nobody is told anything.
#[tokio::test]
async fn a_request_nothing_can_inject_is_told_once() {
    use super::{Cannot, Step};
    let geo = Geometry::alone(1920.0, 1080.0);
    let (video, _rx) = flow();
    let mut i = Input::start(
        &video,
        Injector::new(None, false, geo),
        Arc::default(),
        None,
    )
    .unwrap();
    i.cannot(Some(Cannot::InteractionOff));
    assert_eq!(
        i.request(),
        Step::Reply(serde_json::json!({"t": "input", "grant": "no"}))
    );
    assert_eq!(i.untold(), Some(Cannot::InteractionOff));
    assert_eq!(
        i.request(),
        Step::Reply(serde_json::json!({"t": "input", "grant": "no"}))
    );
    assert_eq!(i.untold(), None, "once a show");

    let (video, _rx) = flow();
    let mut i = Input::start(&video, Injector::new(None, true, geo), Arc::default(), None).unwrap();
    assert_eq!(i.request(), Step::Ask);
    assert_eq!(i.untold(), None);
}

/// Remote interaction left off: the kept RemoteDesktop session is forgotten, so the next show asks in the dialog
/// again instead of restoring the same choice for good.
#[test]
fn interaction_left_off_is_asked_again_next_show() {
    let dir = std::env::temp_dir().join(format!("luch-forget-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("restore-token-remote"), "t").unwrap();
    std::fs::write(dir.join("restore-token-remote-virtual"), "v").unwrap();
    portal::forget(SourceType::MONITOR, &dir);
    assert!(!dir.join("restore-token-remote").exists());
    assert!(
        dir.join("restore-token-remote-virtual").exists(),
        "another source's is kept"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The fast mode: the person allowed control, but the RemoteDesktop session did not open or came without any device;
/// the receiver gets a no and the person is told why. Their own no, or a yes that holds, is told nothing.
#[test]
fn a_yes_that_came_out_a_no_is_named() {
    use super::Cannot;
    let no = serde_json::json!({"t": "input", "grant": "no"});
    let yes = serde_json::json!({"t": "input", "grant": "once"});
    assert_eq!(
        Cannot::of_answer(Answer::Once, &no, None),
        Some(Cannot::NoWay)
    );
    assert_eq!(
        Cannot::of_answer(Answer::Always, &no, Some(DeviceType::empty())),
        Some(Cannot::InteractionOff)
    );
    assert_eq!(Cannot::of_answer(Answer::No, &no, None), None);
    assert_eq!(
        Cannot::of_answer(Answer::Once, &yes, Some(DeviceType::POINTER)),
        None
    );
}
