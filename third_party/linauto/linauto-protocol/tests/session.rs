use std::sync::OnceLock;

use linauto_protocol::identity::{self, Identity};
use linauto_protocol::ids::{self, focus_state, keycode, touch_action};
use linauto_protocol::phone::{Event, InputEvent, PhoneConfig, PhoneSession, SensorEvent, State};
use linauto_protocol::sim::{self, HeadUnit, HeadUnitConfig, SimEvent};
use linauto_protocol::tls::{PeerVerify, TlsConfig};

struct Pki {
    ca: Identity,
    phone: Identity,
    car: Identity,
    stranger: Identity,
}

fn pki() -> &'static Pki {
    static PKI: OnceLock<Pki> = OnceLock::new();
    PKI.get_or_init(|| {
        let ca = identity::create_ca("test ca", 1).unwrap();
        Pki {
            phone: identity::create_signed("test phone", 1, &ca).unwrap(),
            car: identity::create_signed("test car", 1, &ca).unwrap(),
            stranger: identity::create_self_signed("stranger", 1).unwrap(),
            ca,
        }
    })
}

fn tls(id: &Identity, peer_ca: Option<&Identity>) -> TlsConfig {
    let t = TlsConfig::new(id.cert_pem.clone(), id.key_pem.clone());
    match peer_ca {
        Some(ca) => t.with_peer_ca(ca.cert_pem.clone()),
        None => t,
    }
}

struct Pair {
    phone: PhoneSession,
    car: HeadUnit,
    phone_events: Vec<Event>,
    car_events: Vec<SimEvent>,
}

impl Pair {
    fn new(phone_tls: TlsConfig, car_tls: TlsConfig) -> Self {
        let phone = PhoneSession::new(PhoneConfig::new(phone_tls)).unwrap();
        let mut car = HeadUnit::new(HeadUnitConfig::new(car_tls)).unwrap();
        car.start().unwrap();
        Self {
            phone,
            car,
            phone_events: Vec::new(),
            car_events: Vec::new(),
        }
    }

    /// Moves bytes in both directions until both sides are idle.
    fn pump(&mut self) -> Result<(), linauto_protocol::Error> {
        for _ in 0..100 {
            let to_phone = self.car.take_output();
            let to_car = self.phone.take_output();
            if to_phone.is_empty() && to_car.is_empty() {
                return Ok(());
            }
            if !to_phone.is_empty() {
                self.phone_events.extend(self.phone.feed(&to_phone)?);
            }
            if !to_car.is_empty() {
                self.car_events.extend(self.car.feed(&to_car)?);
            }
        }
        panic!("no quiescence");
    }

    fn connect(&mut self) {
        self.pump().unwrap();
        assert_eq!(self.phone.state(), State::Running);
        let s = self.phone.services().clone();
        let mut channels = vec![
            s.video.as_ref().unwrap().channel,
            s.input.as_ref().unwrap().channel,
        ];
        channels.push(s.sensors.as_ref().unwrap().channel);
        channels.push(s.microphone.as_ref().unwrap().channel);
        channels.extend(s.audio.iter().map(|a| a.channel));
        for c in channels {
            self.phone.open_channel(c).unwrap();
        }
        self.pump().unwrap();
    }
}

#[test]
fn full_session() {
    let p = pki();
    let mut pair = Pair::new(tls(&p.phone, Some(&p.ca)), tls(&p.car, Some(&p.ca)));
    pair.connect();

    let secure = pair
        .phone_events
        .iter()
        .find_map(|e| {
            if let Event::Secure(i) = e {
                Some(i.clone())
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(secure.version, "TLSv1.2");
    assert!(secure.cipher.contains("GCM"));
    assert!(secure.peer_subject.unwrap().contains("test car"));

    let (car, services) = pair
        .phone_events
        .iter()
        .find_map(|e| {
            if let Event::Discovered { car, services, .. } = e {
                Some((car.clone(), services.clone()))
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(car.make, "Simulated");
    let video = services.video.unwrap();
    assert_eq!(video.channel, sim::CH_VIDEO);
    assert_eq!(
        (
            video.modes[0].width,
            video.modes[0].height,
            video.modes[0].fps
        ),
        (800, 480, 30)
    );
    assert_eq!(services.audio.len(), 3);
    assert_eq!(
        services.input.as_ref().unwrap().touchscreen,
        Some((800, 480))
    );

    // media channels are set up automatically, keys bound, sensors requested
    let ready: Vec<u8> = pair
        .phone_events
        .iter()
        .filter_map(|e| {
            if let Event::MediaReady { channel, .. } = e {
                Some(*channel)
            } else {
                None
            }
        })
        .collect();
    assert!(ready.contains(&sim::CH_VIDEO) && ready.contains(&sim::CH_MEDIA_AUDIO));
    assert!(pair.phone_events.contains(&Event::KeysBound { status: 0 }));
    assert!(
        pair.car_events
            .contains(&SimEvent::SensorRequested(ids::sensor_type::NIGHT_MODE))
    );
    assert!(
        pair.phone_events
            .contains(&Event::Sensor(SensorEvent::NightMode(false)))
    );
    assert!(
        pair.phone_events
            .iter()
            .any(|e| matches!(e, Event::VideoFocus { mode: 1, .. }))
    );

    // video with flow control: one unit in flight
    let ch = sim::CH_VIDEO;
    pair.phone.media_start(ch, 0).unwrap();
    pair.phone
        .media_codec_config(ch, b"\0\0\0\x01\x67sps")
        .unwrap();
    // codec configuration takes the credit until the car acknowledges it
    assert!(!pair.phone.media_can_send(ch));
    pair.pump().unwrap();
    assert!(pair.phone.media_can_send(ch));
    pair.car.set_ack_media(false);
    let big = vec![0x55u8; 50_000];
    pair.phone.media_send(ch, 0, &big).unwrap();
    assert!(!pair.phone.media_can_send(ch));
    assert!(matches!(
        pair.phone.media_send(ch, 1, b"x"),
        Err(linauto_protocol::Error::NoCredit)
    ));
    pair.pump().unwrap();
    assert!(!pair.phone.media_can_send(ch));
    pair.car.set_ack_media(true);
    let data = pair
        .car_events
        .iter()
        .find_map(|e| {
            if let SimEvent::MediaData { channel, data, .. } = e {
                (*channel == ch).then(|| data.clone())
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(data, big, "multi-frame message reassembled");
    assert!(
        pair.car_events
            .iter()
            .any(|e| matches!(e, SimEvent::CodecConfig { channel, .. } if *channel == ch))
    );
    // acknowledge by hand through a new unit cycle
    pair.car_events.clear();
    pair.phone_events.clear();
    for i in 0..5u64 {
        // the first unit was never acknowledged; restart the stream
        if i == 0 {
            pair.phone.media_stop(ch).unwrap();
            pair.phone.media_start(ch, 0).unwrap();
        }
        assert!(pair.phone.media_can_send(ch));
        pair.phone
            .media_send(ch, i * 33_333, &[i as u8; 100])
            .unwrap();
        pair.pump().unwrap();
    }
    assert_eq!(
        pair.phone_events
            .iter()
            .filter(|e| matches!(e, Event::MediaAcked { .. }))
            .count(),
        5
    );

    // input from the car
    pair.car.send_touch(touch_action::DOWN, 100, 200).unwrap();
    pair.car.send_key(keycode::BACK, true).unwrap();
    pair.pump().unwrap();
    assert!(pair.phone_events.iter().any(|e| matches!(e, Event::Input(InputEvent::Touch { action: 0, pointers, .. }) if pointers[0].x == 100 && pointers[0].y == 200)));
    assert!(pair.phone_events.contains(&Event::Input(InputEvent::Key {
        code: keycode::BACK,
        down: true,
        long_press: false
    })));

    // audio focus and microphone
    pair.phone
        .request_audio_focus(ids::focus_request::GAIN)
        .unwrap();
    pair.car
        .send_audio_focus(focus_state::LOSS_TRANSIENT)
        .unwrap();
    pair.car.send_night_mode(true).unwrap();
    pair.phone.microphone(true).unwrap();
    pair.pump().unwrap();
    assert!(pair.phone_events.contains(&Event::AudioFocus {
        state: focus_state::GAIN,
        unsolicited: false
    }));
    assert!(pair.phone_events.contains(&Event::AudioFocus {
        state: focus_state::LOSS_TRANSIENT,
        unsolicited: true
    }));
    assert!(
        pair.phone_events
            .contains(&Event::Sensor(SensorEvent::NightMode(true)))
    );
    assert!(pair.car.send_microphone(42, &[1, 2, 3, 4]).unwrap());
    pair.pump().unwrap();
    assert!(pair.phone_events.contains(&Event::MicData {
        timestamp: 42,
        data: vec![1, 2, 3, 4]
    }));
    assert!(pair.car_events.contains(&SimEvent::MicAcked));

    // orderly shutdown
    pair.phone.bye_bye(ids::byebye::USER_SELECTION).unwrap();
    pair.pump().unwrap();
    assert!(pair.car_events.contains(&SimEvent::ByeBye { reason: 1 }));
    assert!(pair.phone_events.contains(&Event::Closed));
    assert_eq!(pair.phone.state(), State::Closed);
}

#[test]
fn stranger_rejected_with_peer_ca() {
    let p = pki();
    let mut pair = Pair::new(tls(&p.stranger, None), tls(&p.car, Some(&p.ca)));
    assert!(
        pair.pump().is_err(),
        "car must refuse a phone certificate outside its CA"
    );
    assert_ne!(pair.phone.state(), State::Running);
}

#[test]
fn stranger_accepted_without_check_and_fingerprint_recorded() {
    let p = pki();
    let mut car_tls = tls(&p.car, None);
    car_tls.verify = PeerVerify::None;
    let mut pair = Pair::new(tls(&p.stranger, None), car_tls);
    pair.connect();
    let info = pair
        .phone_events
        .iter()
        .find_map(|e| {
            if let Event::Secure(i) = e {
                Some(i.clone())
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(info.peer_fingerprint.unwrap().len(), 32);
}

#[test]
fn car_ends_session() {
    let p = pki();
    let mut pair = Pair::new(tls(&p.phone, None), tls(&p.car, None));
    pair.connect();
    pair.car.bye_bye(ids::byebye::USER_SELECTION).unwrap();
    pair.pump().unwrap();
    assert!(pair.phone_events.contains(&Event::CarClosed { reason: 1 }));
    assert!(pair.car_events.contains(&SimEvent::Closed));
}

#[test]
fn bluetooth_pairing_over_the_car_connection() {
    let p = pki();
    let phone = PhoneSession::new(PhoneConfig::new(tls(&p.phone, Some(&p.ca)))).unwrap();
    let mut cfg = HeadUnitConfig::new(tls(&p.car, Some(&p.ca)));
    cfg.bluetooth = Some((
        "00:11:22:AA:BB:CC".into(),
        vec![
            ids::pairing_method::NUMERIC_COMPARISON,
            ids::pairing_method::PIN,
        ],
    ));
    let mut car = HeadUnit::new(cfg).unwrap();
    car.start().unwrap();
    let mut pair = Pair {
        phone,
        car,
        phone_events: Vec::new(),
        car_events: Vec::new(),
    };
    pair.pump().unwrap();
    let bt = pair
        .phone
        .services()
        .bluetooth
        .clone()
        .expect("Bluetooth service offered");
    assert_eq!(bt.address, "00:11:22:AA:BB:CC");
    assert_eq!(bt.pairing_methods, vec![2, 4]);
    pair.phone.open_channel(bt.channel).unwrap();
    pair.pump().unwrap();
    pair.phone
        .bluetooth_pair("00:11:22:33:44:55", ids::pairing_method::NUMERIC_COMPARISON)
        .unwrap();
    pair.pump().unwrap();
    assert!(pair.car_events.iter().any(|e| matches!(e, SimEvent::BluetoothPairingRequested { address, method: 2 } if address == "00:11:22:33:44:55")));
    assert!(pair.phone_events.iter().any(|e| matches!(
        e,
        Event::BluetoothPairing {
            status: 0,
            already_paired: false
        }
    )));
    pair.car.send_bluetooth_auth("012345").unwrap();
    pair.pump().unwrap();
    assert!(
        pair.phone_events
            .iter()
            .any(|e| matches!(e, Event::BluetoothAuthData(d) if d == "012345"))
    );
}
