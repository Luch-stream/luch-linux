//! The wireless start against head units scripted after the orders seen in the wild: a built-in one (version
//! request, start request, network on request), an adapter (start request alone, which hangs up unless the next
//! thing it reads is the info request), and one that sends its network unasked.

use super::*;
use std::sync::{Arc, Mutex as StdMutex};
use tokio::io::{duplex, DuplexStream};

struct FakeJoin {
    seen: StdMutex<Vec<Credentials>>,
    ok: bool,
}

impl Join for FakeJoin {
    fn join<'a>(
        &'a self,
        c: &'a Credentials,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Joined> + Send + 'a>> {
        self.seen.lock().unwrap().push(c.clone());
        let ok = self.ok;
        Box::pin(async move {
            if ok {
                Joined::Yes {
                    local: Some("192.168.43.20".into()),
                    gateway: Some("192.168.43.1".into()),
                }
            } else {
                Joined::No {
                    status: status::WIFI_NETWORK_UNAVAILABLE,
                    why: "no such network".into(),
                }
            }
        })
    }
}

fn join(ok: bool) -> FakeJoin {
    FakeJoin {
        seen: StdMutex::new(Vec::new()),
        ok,
    }
}

fn quick(h: Handshake) -> Options {
    Options {
        first_message: Duration::from_secs(2),
        message: Duration::from_secs(2),
        info_retry: Duration::from_millis(300),
        ping_every: Duration::from_millis(200),
        frame_gap: Duration::from_millis(5),
        handshake: h,
        device_serial: "serial".into(),
        device_id: "id".into(),
        ..Options::default()
    }
}

fn notes() -> (Note, Arc<StdMutex<Vec<String>>>) {
    let all = Arc::new(StdMutex::new(Vec::new()));
    let a = all.clone();
    (Box::new(move |s| a.lock().unwrap().push(s)), all)
}

async fn send(hu: &mut DuplexStream, id: u16, m: impl prost::Message) {
    hu.write_all(&encode(id, &m.encode_to_vec())).await.unwrap();
}

/// The next frame that is not a ping or a ping's answer.
async fn next(hu: &mut DuplexStream) -> Frame {
    loop {
        let f = read_frame(hu).await.unwrap().unwrap();
        if f.id != id::PING_REQUEST && f.id != id::PING_RESPONSE {
            return f;
        }
    }
}

fn network() -> InfoResponse {
    InfoResponse {
        ssid: Some("CarNet".into()),
        key: Some("secret-key".into()),
        bssid: Some("aa:bb:cc:dd:ee:ff".into()),
        security_mode: Some(8),
        access_point_type: Some(1),
    }
}

#[tokio::test]
async fn builtin_head_unit_in_its_order() {
    let (phone, mut hu) = duplex(4096);
    let j = join(true);
    let (note, log) = notes();
    let car = tokio::spawn(async move {
        send(
            &mut hu,
            id::VERSION_REQUEST,
            VersionRequest {
                major: Some(5),
                minor: Some(1),
                supported_wifi_channel_type: Some(2),
                car_info: Some(CarInfo {
                    make: Some("Make".into()),
                    model: Some("Model".into()),
                    head_unit_make: Some("Unit".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await;
        let v = next(&mut hu).await;
        assert_eq!(v.id, id::VERSION_RESPONSE);
        let v = VersionResponse::decode(v.payload.as_slice()).unwrap();
        assert_eq!((v.major, v.minor, v.status), (Some(5), Some(1), Some(0)));
        assert_eq!(v.device_serial.as_deref(), Some("serial"));
        assert_eq!(v.selected_wifi_channel_type, Some(2));
        assert_eq!(v.device_info.unwrap().device_id.as_deref(), Some("id"));
        send(
            &mut hu,
            id::START_REQUEST,
            StartRequest {
                ip_address: Some("192.168.43.1".into()),
                port: Some(5288),
                reason: None,
            },
        )
        .await;
        assert_eq!(next(&mut hu).await.id, id::INFO_REQUEST);
        send(&mut hu, id::INFO_RESPONSE, network()).await;
        let r = next(&mut hu).await;
        assert_eq!(
            r.id,
            id::START_RESPONSE,
            "the start response before the status"
        );
        let s = next(&mut hu).await;
        assert_eq!(s.id, id::CONNECTION_STATUS);
        assert_eq!(
            ConnectionStatus::decode(s.payload.as_slice())
                .unwrap()
                .status,
            Some(0)
        );
        // The phone pings on its own after the version exchange.
        let mut pinged = false;
        for _ in 0..5 {
            if read_frame(&mut hu).await.unwrap().unwrap().id == id::PING_REQUEST {
                pinged = true;
                break;
            }
        }
        assert!(pinged);
        hu
    });
    let (ready, _link) = bootstrap(phone, quick(Handshake::Builtin), &j, &note)
        .await
        .unwrap();
    assert_eq!(ready.ip, "192.168.43.1");
    assert_eq!(ready.port, 5288);
    assert_eq!(ready.car.as_deref(), Some("Make Model"));
    assert_eq!(ready.version, Some((5, 1)));
    let _hu = car.await.unwrap();
    let seen = j.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].ssid, "CarNet");
    assert_eq!(seen[0].bssid.as_deref(), Some("AA:BB:CC:DD:EE:FF"));
    // The key never goes into the log.
    assert!(!log.lock().unwrap().iter().any(|l| l.contains("secret-key")));
}

#[tokio::test]
async fn adapter_wants_the_info_request_next() {
    let (phone, mut hu) = duplex(4096);
    let j = join(true);
    let (note, _) = notes();
    let car = tokio::spawn(async move {
        send(
            &mut hu,
            id::START_REQUEST,
            StartRequest {
                ip_address: Some("10.0.0.1".into()),
                port: Some(5288),
                reason: None,
            },
        )
        .await;
        // The adapter order acknowledges the start request first, then asks.
        assert_eq!(next(&mut hu).await.id, id::START_RESPONSE);
        assert_eq!(next(&mut hu).await.id, id::INFO_REQUEST);
        send(&mut hu, id::INFO_RESPONSE, network()).await;
        let s = next(&mut hu).await;
        assert_eq!(
            s.id,
            id::CONNECTION_STATUS,
            "nothing but the status once joined"
        );
    });
    let (ready, _link) = bootstrap(phone, quick(Handshake::Adapter), &j, &note)
        .await
        .unwrap();
    assert_eq!(ready.ip, "10.0.0.1");
    car.await.unwrap();
}

#[tokio::test]
async fn network_before_it_is_asked_for_and_quotes() {
    let (phone, mut hu) = duplex(4096);
    let j = join(true);
    let (note, _) = notes();
    let car = tokio::spawn(async move {
        let mut n = network();
        n.ssid = Some("\"CarNet\"".into());
        send(&mut hu, id::INFO_RESPONSE, n).await;
        send(
            &mut hu,
            id::START_REQUEST,
            StartRequest {
                ip_address: Some("0.0.0.0".into()),
                port: Some(5288),
                reason: Some(1),
            },
        )
        .await;
        assert_eq!(next(&mut hu).await.id, id::START_RESPONSE);
        assert_eq!(next(&mut hu).await.id, id::CONNECTION_STATUS);
    });
    let (ready, _link) = bootstrap(phone, quick(Handshake::Builtin), &j, &note)
        .await
        .unwrap();
    // 0.0.0.0 stands for "the network's gateway".
    assert_eq!(ready.ip, "192.168.43.1");
    assert_eq!(j.seen.lock().unwrap()[0].ssid, "CarNet");
    car.await.unwrap();
}

#[tokio::test]
async fn info_request_repeated_until_the_network_comes() {
    let (phone, mut hu) = duplex(4096);
    let j = join(true);
    let (note, _) = notes();
    let car = tokio::spawn(async move {
        send(
            &mut hu,
            id::START_REQUEST,
            StartRequest {
                ip_address: Some("10.0.0.1".into()),
                port: Some(5288),
                reason: None,
            },
        )
        .await;
        assert_eq!(next(&mut hu).await.id, id::INFO_REQUEST);
        assert_eq!(next(&mut hu).await.id, id::INFO_REQUEST, "asked again");
        send(&mut hu, id::INFO_RESPONSE, network()).await;
        assert_eq!(next(&mut hu).await.id, id::START_RESPONSE);
    });
    bootstrap(phone, quick(Handshake::Builtin), &j, &note)
        .await
        .unwrap();
    car.await.unwrap();
}

#[tokio::test]
async fn pings_answered_while_joining_and_failure_told() {
    let (phone, mut hu) = duplex(4096);
    let j = join(false);
    let (note, _) = notes();
    let car = tokio::spawn(async move {
        send(
            &mut hu,
            id::PING_REQUEST,
            Ping {
                timestamp: Some(42),
            },
        )
        .await;
        let p = read_frame(&mut hu).await.unwrap().unwrap();
        assert_eq!(p.id, id::PING_RESPONSE);
        assert_eq!(
            Ping::decode(p.payload.as_slice()).unwrap().timestamp,
            Some(42)
        );
        send(
            &mut hu,
            id::START_REQUEST,
            StartRequest {
                ip_address: Some("10.0.0.1".into()),
                port: Some(5288),
                reason: None,
            },
        )
        .await;
        assert_eq!(next(&mut hu).await.id, id::INFO_REQUEST);
        send(&mut hu, id::INFO_RESPONSE, network()).await;
        let s = next(&mut hu).await;
        assert_eq!(s.id, id::CONNECTION_STATUS);
        assert_eq!(
            ConnectionStatus::decode(s.payload.as_slice())
                .unwrap()
                .status,
            Some(status::WIFI_NETWORK_UNAVAILABLE)
        );
    });
    let e = bootstrap(phone, quick(Handshake::Builtin), &j, &note)
        .await
        .err()
        .unwrap();
    assert!(e.why.contains("could not join"), "{e}");
    assert!(!e.negotiating);
    car.await.unwrap();
}

#[tokio::test]
async fn open_network_refused() {
    let (phone, mut hu) = duplex(4096);
    let j = join(true);
    let (note, _) = notes();
    tokio::spawn(async move {
        let mut n = network();
        n.security_mode = Some(1);
        n.key = Some(String::new());
        send(&mut hu, id::INFO_RESPONSE, n).await;
        send(
            &mut hu,
            id::START_REQUEST,
            StartRequest {
                ip_address: Some("10.0.0.1".into()),
                port: Some(5288),
                reason: None,
            },
        )
        .await;
        let _ = next(&mut hu).await;
    });
    let e = bootstrap(phone, quick(Handshake::Builtin), &j, &note)
        .await
        .err()
        .unwrap();
    assert!(e.why.contains("open network"), "{e}");
    assert!(j.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn silent_head_unit_times_out() {
    let (phone, _hu) = duplex(4096);
    let j = join(true);
    let (note, _) = notes();
    let mut o = quick(Handshake::Builtin);
    o.first_message = Duration::from_millis(200);
    let e = bootstrap(phone, o, &j, &note).await.err().unwrap();
    assert!(e.negotiating);
    assert!(e.why.contains("first message"), "{e}");
}

/// A failed exchange lets the link go: the car reads its end, and the phone's pings stop.
#[tokio::test]
async fn a_failed_exchange_closes_the_link() {
    let (phone, mut hu) = duplex(4096);
    let j = join(true);
    let (note, _) = notes();
    let mut o = quick(Handshake::Builtin);
    o.message = Duration::from_millis(400);
    send(
        &mut hu,
        id::VERSION_REQUEST,
        VersionRequest {
            major: Some(1),
            minor: Some(7),
            ..Default::default()
        },
    )
    .await;
    // The phone answers the version and starts pinging; then the car says nothing more.
    let e = bootstrap(phone, o, &j, &note).await.err().unwrap();
    assert!(e.negotiating, "{e}");
    let closed = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match read_frame(&mut hu).await {
                Ok(Some(_)) => continue,
                Ok(None) | Err(_) => return,
            }
        }
    })
    .await;
    assert!(closed.is_ok(), "the link stayed open after the failure");
}

#[test]
fn adapters_by_name() {
    assert_eq!(
        Handshake::for_name("AndroidAuto-Dongle"),
        Handshake::Adapter
    );
    assert_eq!(Handshake::for_name("Toyota Multimedia"), Handshake::Builtin);
    assert_eq!(security(8, "k"), Security::Wpa2);
    assert_eq!(security(5, ""), Security::Open);
    assert_eq!(security(40, "k"), Security::Wpa2Wpa3);
    assert_eq!(security(99, "k"), Security::Unsupported);
}
