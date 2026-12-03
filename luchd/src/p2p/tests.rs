//! Wi-Fi Direct against fake wpa_supplicant and NetworkManager on a private bus (fake.rs), with scripted TVs: what
//! is asked of each service and in which order, the group and its addresses, the waits, the refusals, the cleanup.

use std::{
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use zbus::Connection;

use super::{
    channel::tests::intel,
    fake::{Peer, Tv, World, NM_ACTIVE},
    *,
};

pub(super) const SAMSUNG: [u8; 6] = [0x02, 0, 0, 0, 0, 0x11];
pub(super) const ROKU: [u8; 6] = [0x02, 0, 0, 0, 0, 0x22];
pub(super) const ASKS: [u8; 6] = [0x02, 0, 0, 0, 0, 0x33];
pub(super) const NO: [u8; 6] = [0x02, 0, 0, 0, 0, 0x44];
const LG: [u8; 6] = [0x02, 0, 0, 0, 0, 0x55];

/// A Samsung TV's WFD IE (a primary sink, available, HDCP), and the same while it asks or just after a session.
const SINK: [u8; 9] = [0, 0, 6, 0x01, 0x11, 0x1c, 0x44, 0, 0x36];
const SINK_BUSY: [u8; 9] = [0, 0, 6, 0x01, 0x01, 0x1c, 0x44, 0, 0x36];
/// A phone that casts (a source) and a printer (no WFD IE at all).
const PHONE: [u8; 9] = [0, 0, 6, 0x01, 0x10, 0x1c, 0x44, 0, 0x32];

pub(super) fn mac(a: [u8; 6]) -> String {
    a.iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

fn tvs() -> Vec<Peer> {
    let mut samsung = Peer::new(SAMSUNG, "[TV] Samsung 7 Series", &SINK, Tv::Negotiates(7));
    // NetworkManager kept what it heard during the last session's end.
    samsung.nm_ies = SINK_BUSY.to_vec();
    vec![
        samsung,
        Peer::new(ROKU, "Roku Living", &SINK, Tv::OwnGroup),
        Peer::new(
            ASKS,
            "Bedroom TV",
            &SINK,
            Tv::AsksFirst(Duration::from_millis(1500), 7),
        ),
        Peer::new(NO, "Neighbour TV", &SINK, Tv::Refuses),
        Peer::new(
            LG,
            "LG webOS TV",
            &[0, 0, 6, 0x01, 0x13, 0x1c, 0x44, 0, 0x32],
            Tv::Negotiates(3),
        ),
        Peer::new(
            [0x02, 0, 0, 0, 0, 0x66],
            "Phone",
            &PHONE,
            Tv::Negotiates(15),
        ),
        Peer::new([0x02, 0, 0, 0, 0, 0x77], "Printer", &[], Tv::Negotiates(15)),
    ]
}

static N: AtomicU32 = AtomicU32::new(0);

/// A world, its services on the test bus under names of their own, and how luchd finds them.
pub(super) struct Rig {
    pub world: Arc<World>,
    pub names: Names,
    pub client: Connection,
    _wpas: Option<Connection>,
    _nm: Connection,
    dir: std::path::PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// `wpas`: whether wpa_supplicant is on the bus; `set` changes the world first.
pub(super) async fn rig(wpas: bool, set: impl FnOnce(&mut fake::St)) -> Option<Rig> {
    let client = Connection::session().await.ok()?;
    let n = N.fetch_add(1, Ordering::SeqCst);
    let pid = std::process::id();
    let world = World::new(tvs());
    world.with(set);
    let dir = std::env::temp_dir().join(format!("luch-p2p-{pid}-{n}"));
    std::fs::create_dir_all(&dir).unwrap();
    let names = Names {
        nm: format!("org.freedesktop.NetworkManager.t{pid}x{n}"),
        wpas: format!("fi.w1.wpa_supplicant1.t{pid}x{n}"),
        phy: Some(intel()),
        // On 2.4 GHz channel 11.
        sta: Some(2462),
        arp: dir.join("arp"),
        owner: nm::OWNER_ADDRESS,
    };
    let w = if wpas {
        Some(world.serve_wpas(&names.wpas).await)
    } else {
        None
    };
    let nm = world.serve_nm(&names.nm).await;
    Some(Rig {
        world,
        names,
        client,
        _wpas: w,
        _nm: nm,
        dir,
    })
}

pub(super) fn want(within: Duration) -> Want {
    Want {
        name: "Linux Laptop".into(),
        rtsp_port: 7236,
        within,
    }
}

/// The steps a connection went through.
pub(super) fn steps() -> (Arc<Mutex<Vec<Step>>>, impl Fn(Step) + Send + Sync) {
    let v = Arc::new(Mutex::new(Vec::new()));
    let w = v.clone();
    (v, move |s| w.lock().unwrap().push(s))
}

pub(super) async fn sink(p: &P2p, addr: [u8; 6]) -> Sink {
    p.find(Duration::from_millis(300))
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.addr == mac(addr))
        .unwrap()
}

/// One test at a time may hold "the radio" (`busy`).
pub(super) static RADIO: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn a_search_says_who_we_are_first_and_lists_only_sinks_as_they_are_now() {
    let Some(r) = rig(true, |_| {}).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    assert_eq!(p.caps.find, Some("wpa_supplicant"));
    let sinks = p.find(Duration::from_millis(300)).await.unwrap();
    let names: Vec<&str> = sinks.iter().map(|s| s.name.as_str()).collect();
    // The phone (a source) and the printer (no WFD) are not TVs.
    assert_eq!(names.len(), 5, "{names:?}");
    assert!(!names.contains(&"Phone") && !names.contains(&"Printer"));
    let samsung = sinks.iter().find(|s| s.addr == mac(SAMSUNG)).unwrap();
    assert!(
        samsung.wfd.available,
        "wpa_supplicant's IE is the one the TV sends now"
    );
    assert_eq!((samsung.wfd.rtsp_port, samsung.signal), (7236, Some(90)));
    assert!(sinks.iter().find(|s| s.addr == mac(ROKU)).unwrap().owner);
    // Our IE (a source, available, RTSP 7236) went to wpa_supplicant before the search.
    let calls = r.world.calls();
    let ie = calls
        .iter()
        .position(|c| c == "wfd-ies 00000600101c4400c8")
        .expect("our WFD IE");
    let find = calls
        .iter()
        .position(|c| c.starts_with("find "))
        .expect("a search");
    assert!(ie < find, "{calls:?}");
}

#[tokio::test]
async fn networkmanager_alone_searches_but_may_show_an_old_availability() {
    let Some(r) = rig(false, |_| {}).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    assert_eq!(
        (p.caps.find, p.caps.connect),
        (Some("NetworkManager"), Some("NetworkManager"))
    );
    let samsung = sink(&p, SAMSUNG).await;
    assert!(
        !samsung.wfd.available,
        "NetworkManager's copy is from before"
    );
    assert!(!samsung.owner, "NetworkManager cannot tell");
    assert!(r.world.calls().iter().any(|c| c == "nm find 1s"));
}

#[tokio::test]
async fn a_samsung_like_tv_negotiates_and_we_own_the_group_on_our_channel() {
    let _radio = RADIO.lock().await;
    let Some(r) = rig(true, |_| {}).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    let tv = sink(&p, SAMSUNG).await;
    // On 2.4 GHz channel 11, where this Intel radio may start a group: own it there.
    let plan = p.plan(&tv);
    assert_eq!(
        (plan.join, plan.intent, plan.channel.freq, plan.channel.same),
        (false, 14, Some(2462), true)
    );
    let (seen, progress) = steps();
    let link = p
        .connect(&tv, &want(Duration::from_secs(10)), &progress)
        .await
        .unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        vec![Step::Negotiating, Step::Addressing]
    );
    assert_eq!(
        (link.iface.as_str(), link.role, link.ours, link.prefix),
        (
            "p2p-wlan0-0",
            Role::Owner,
            std::net::Ipv4Addr::new(192, 168, 49, 1),
            24
        )
    );
    assert_eq!(
        (link.ssid.as_deref(), link.freq, link.how),
        (
            Some("DIRECT-SZ-Samsung"),
            Some(2462),
            "wpa_supplicant+NetworkManager"
        )
    );
    assert_eq!(busy().as_deref(), Some("p2p-wlan0-0"));

    let calls = r.world.calls();
    let order = |prefix: &str| {
        calls
            .iter()
            .position(|c| c.starts_with(prefix))
            .unwrap_or_else(|| panic!("{prefix}: {calls:?}"))
    };
    // Who we are, our intent and channel, then NetworkManager's connection (bound to us, in memory only), its own
    // request replaced by ours, the group, and our address moved onto 192.168.49.0/24.
    assert!(
        calls.contains(
            &"config DeviceName=Linux Laptop GOIntent=14 OperChannel=11 OperRegClass=81"
                .to_string()
        ),
        "{calls:?}"
    );
    assert!(calls.contains(&format!(
        "nm activate Luch Miracast: [TV] Samsung 7 Series peer={} wfd-ies=00000600101c4400c8 volatile dbus-client ipv4=auto",
        mac(SAMSUNG)
    )), "{calls:?}");
    assert!(order("config ") < order("nm activate"));
    assert!(order("connect by nm") < order("cancel"));
    assert!(order("cancel") < order("connect by us"));
    assert!(
        calls.contains(&"connect by us to [TV] Samsung 7 Series join=false intent=14".to_string())
    );
    assert!(calls.contains(&"wpas connect freq=2462".to_string()));
    assert!(calls.contains(&"nm reapply ipv4=shared 192.168.49.1".to_string()));

    // The TV takes its address from our DHCP: the neighbour table has it.
    std::fs::write(
        &r.names.arp,
        "IP address       HW type     Flags       HW address            Mask     Device\n\
         192.168.1.1      0x1         0x2         02:00:00:00:00:01     *        wlan0\n\
         192.168.49.23    0x1         0x2         02:00:00:00:00:12     *        p2p-wlan0-0\n",
    )
    .unwrap();
    assert_eq!(
        p.peer(&link, Duration::from_secs(1)).await,
        Some(std::net::Ipv4Addr::new(192, 168, 49, 23))
    );

    assert_eq!(
        p.close(&link).await,
        "left the Wi-Fi Direct group with [TV] Samsung 7 Series"
    );
    assert!(r
        .world
        .calls()
        .contains(&format!("nm deactivate {NM_ACTIVE}")));
    assert_eq!(busy(), None);
}

#[tokio::test]
async fn with_networkmanager_alone_the_tv_owns_or_we_move_to_its_subnet() {
    let _radio = RADIO.lock().await;
    let Some(r) = rig(false, |_| {}).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    // Samsung at intent 7 against NetworkManager's 7: the TV owns the group and gives us an address.
    let (_, progress) = steps();
    let link = p
        .connect(
            &sink(&p, SAMSUNG).await,
            &want(Duration::from_secs(10)),
            &progress,
        )
        .await
        .unwrap();
    assert_eq!(
        (link.role, link.ours, link.peer, link.how),
        (
            Role::Client,
            std::net::Ipv4Addr::new(192, 168, 49, 23),
            Some(std::net::Ipv4Addr::new(192, 168, 49, 1)),
            "NetworkManager"
        )
    );
    p.close(&link).await;
    // LG at intent 3: we own it, and NetworkManager's 10.42.0.1 is moved to 192.168.49.1.
    let link = p
        .connect(
            &sink(&p, LG).await,
            &want(Duration::from_secs(10)),
            &progress,
        )
        .await
        .unwrap();
    assert_eq!(
        (link.role, link.ours, link.peer),
        (Role::Owner, std::net::Ipv4Addr::new(192, 168, 49, 1), None)
    );
    p.close(&link).await;
    let calls = r.world.calls();
    assert!(
        !calls
            .iter()
            .any(|c| c.starts_with("connect by us") || c == "cancel"),
        "{calls:?}"
    );
}

#[tokio::test]
async fn a_roku_like_tv_that_keeps_its_group_is_joined() {
    let _radio = RADIO.lock().await;
    let Some(r) = rig(true, |_| {}).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    let tv = sink(&p, ROKU).await;
    assert!(p.plan(&tv).join);
    let (seen, progress) = steps();
    let link = p
        .connect(&tv, &want(Duration::from_secs(10)), &progress)
        .await
        .unwrap();
    assert_eq!(seen.lock().unwrap()[0], Step::Joining);
    // The addresses came in the handshake (P2P IP allocation): the TV's is known at once.
    assert_eq!(
        (link.role, link.ours, link.peer, link.ssid.as_deref()),
        (
            Role::Client,
            std::net::Ipv4Addr::new(192, 168, 49, 10),
            Some(std::net::Ipv4Addr::new(192, 168, 49, 1)),
            Some("DIRECT-roku-Living")
        )
    );
    let calls = r.world.calls();
    // NetworkManager's negotiation went unanswered; our join replaced it, and NetworkManager took the group.
    assert!(
        calls.contains(&"connect by nm to Roku Living join=false intent=7".to_string()),
        "{calls:?}"
    );
    assert!(
        calls.contains(&"connect by us to Roku Living join=true intent=14".to_string()),
        "{calls:?}"
    );
    assert!(
        calls.contains(&"wpas connect freq=-".to_string()),
        "a join takes the TV's channel: {calls:?}"
    );
    p.close(&link).await;
}

#[tokio::test]
async fn without_wpa_supplicant_a_roku_like_tv_fails_with_the_way_out() {
    let _radio = RADIO.lock().await;
    let Some(r) = rig(false, |s| s.nm_gives_up = Duration::from_millis(800)).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    let (_, progress) = steps();
    let e = p
        .connect(
            &sink(&p, ROKU).await,
            &want(Duration::from_secs(10)),
            &progress,
        )
        .await
        .unwrap_err();
    assert!(
        e.starts_with(
            "Roku Living did not finish the Wi-Fi Direct handshake within NetworkManager's 45 s"
        ),
        "{e}"
    );
    assert!(e.contains("wpa_supplicant access"), "{e}");
    assert_eq!(busy(), None);
}

#[tokio::test]
async fn a_tv_that_asks_its_person_is_waited_for_not_asked_again() {
    let _radio = RADIO.lock().await;
    let Some(r) = rig(true, |_| {}).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    let tv = sink(&p, ASKS).await;
    let (seen, progress) = steps();
    let link = p
        .connect(&tv, &want(Duration::from_secs(10)), &progress)
        .await
        .unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        vec![Step::Negotiating, Step::Asking, Step::Addressing]
    );
    assert_eq!(
        r.world.with(|s| s.prompts["Bedroom TV"]),
        1,
        "one prompt on the TV"
    );
    // Our one request (replacing NetworkManager's), none after the "not now".
    let ours = r
        .world
        .calls()
        .iter()
        .filter(|c| c.starts_with("connect by us"))
        .count();
    assert_eq!(ours, 1);
    p.close(&link).await;
}

#[tokio::test]
async fn refusals_and_silence_are_said_and_leave_nothing_behind() {
    let _radio = RADIO.lock().await;
    let Some(r) = rig(true, |_| {}).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    let (_, progress) = steps();
    let e = p
        .connect(
            &sink(&p, NO).await,
            &want(Duration::from_secs(10)),
            &progress,
        )
        .await
        .unwrap_err();
    assert_eq!(e, "Neighbour TV refused this computer (Deny on the TV)");
    assert_eq!(
        r.world.calls().last().unwrap(),
        &format!("nm deactivate {NM_ACTIVE}")
    );

    // Nobody answers the TV's "Allow?" in time.
    let (seen, progress) = steps();
    let e = p
        .connect(
            &sink(&p, ASKS).await,
            &want(Duration::from_millis(1200)),
            &progress,
        )
        .await
        .unwrap_err();
    assert_eq!(e, "Bedroom TV did not let this computer in within 1 s: answer Allow on the TV, then try again");
    assert!(seen.lock().unwrap().contains(&Step::Asking));
    assert_eq!(
        r.world.calls().last().unwrap(),
        &format!("nm deactivate {NM_ACTIVE}")
    );
    assert_eq!(busy(), None);

    // A TV that is not around any more.
    let gone = Sink {
        addr: "02:00:00:00:00:99".into(),
        name: "Gone TV".into(),
        ..sink(&p, SAMSUNG).await
    };
    let e = p
        .connect(&gone, &want(Duration::from_secs(5)), &progress)
        .await
        .unwrap_err();
    assert_eq!(
        e,
        "Gone TV is not heard over Wi-Fi Direct now: is screen mirroring open on it?"
    );
}

#[tokio::test]
async fn what_an_earlier_run_left_is_taken_back() {
    let Some(r) = rig(true, |s| {
        s.old = vec![
            ("Luch Miracast: Old TV".into(), "wifi-p2p".into()),
            ("Home".into(), "802-11-wireless".into()),
        ];
        s.leftover = Some("p2p-wlan0-3".into());
    })
    .await
    else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    // At start only ours; before a connection also a group nothing owns, which holds the radio's only group slot.
    assert_eq!(
        p.cleanup(false).await,
        vec!["/org/freedesktop/NetworkManager/ActiveConnection/100"]
    );
    assert_eq!(p.cleanup(true).await, vec!["p2p-wlan0-3"]);
    let calls = r.world.calls();
    assert!(calls.contains(
        &"nm deactivate /org/freedesktop/NetworkManager/ActiveConnection/100".to_string()
    ));
    assert!(calls.contains(&"disconnect p2p-wlan0-3".to_string()));
    assert!(
        !calls.iter().any(|c| c.contains("ActiveConnection/101")),
        "the Wi-Fi network stays: {calls:?}"
    );
}

#[tokio::test]
async fn wpa_supplicant_closed_to_us_leaves_networkmanager_and_says_how_to_open_it() {
    let Some(r) = rig(true, |s| s.wpas_denied = true).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    assert_eq!(p.caps.connect, Some("NetworkManager"));
    assert!(
        p.caps.hints[0].contains("D-Bus policy"),
        "{:?}",
        p.caps.hints
    );
    assert!(!p.caps.to_json()["hints"].as_array().unwrap().is_empty());
}

#[test]
fn a_direct_connection_is_checked_before_the_wifi_is_left() {
    let phy = intel();
    assert_eq!(before_direct(5180, Some(&phy), None), Ok(()));
    assert_eq!(before_direct(0, Some(&phy), None), Ok(()));
    assert_eq!(
        before_direct(5340, Some(&phy), None),
        Err("cannot join the TV's network: 5 GHz channel 68 is switched off on this computer's Wi-Fi (its country rules)".into())
    );
    assert_eq!(
        before_direct(5180, Some(&phy), Some("p2p-wlan0-0")),
        Err("this computer's Wi-Fi is in a Miracast group now (p2p-wlan0-0): stop showing there first".into())
    );
}

#[test]
fn the_neighbour_table_is_read() {
    let t = "IP address       HW type     Flags       HW address            Mask     Device\n\
             192.168.49.23    0x1         0x2         02:00:00:00:00:12     *        p2p-wlan0-0\n\
             192.168.49.24    0x1         0x0         00:00:00:00:00:00     *        p2p-wlan0-0\n\
             garbage\n";
    assert_eq!(
        arp_peer(t, "p2p-wlan0-0"),
        Some(std::net::Ipv4Addr::new(192, 168, 49, 23))
    );
    assert_eq!(arp_peer(t, "wlan0"), None);
    assert_eq!(arp(t).len(), 1);
}
