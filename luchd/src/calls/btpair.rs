//! Bluetooth paired over Luch (PROTOCOL.md 4r, `calls_bt`): the phone and this computer make their Bluetooth bond
//! by themselves as far as the systems let them, over the Luch connection they already trust, so that the phone's
//! calls have their voice here.
//!
//! This end, through BlueZ on the system bus: the adapter is made pairable for the window (2 minutes) and told to
//! the phone (`do: pair` with its address and name); the phone makes the bond to it and sends on the six digits its
//! pairing shows (`confirm`). For the window luchd is BlueZ's default agent: asked to confirm a passkey, it says
//! yes when, and only when, that passkey is the one that came over Luch (it waits up to 10 s for the line), and no
//! to everything else (a PIN, a pairing without a passkey, another device's passkey). Then the device is trusted,
//! its hands-free profile connected, and the telephony gateway waited for. Whatever happens, the adapter's
//! `Pairable` and its timeout are put back and the agent is unregistered.
//!
//! While luchd is the default agent (those 2 minutes at most), the desktop's own agent is not asked about
//! pairings: one started by hand in that window is refused here and must be tried again after it.
//!
//! Tested against a fake BlueZ in this file. **Not run against a real BlueZ or a phone**: that the phone's passkey
//! and BlueZ's are the same number shown the same way, that BlueZ asks the default agent (and not the desktop's)
//! for an incoming pairing, and that polkit lets a user's process set `Pairable` and register an agent, are what
//! the documentation says, not what was seen.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::future::BoxFuture;
use luch_proto::{calls::CallsBt, msg::Message};
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use zbus::{
    fdo, interface,
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value as Variant},
    Connection,
};

use super::bluez::HFP_AG;

/// HFP's hands-free side: this computer's.
const HFP_HF: &str = "0000111e-0000-1000-8000-00805f9b34fb";
/// Where luchd's agent is, on its system bus connection.
pub const AGENT: &str = "/dev/luch/CallsAgent";

/// How long each part may take.
#[derive(Clone, Copy)]
pub struct Timings {
    /// The adapter is pairable, and the whole pairing may take, this long.
    pub window: Duration,
    /// The phone's passkey is waited for this long once BlueZ asks.
    pub passkey: Duration,
    /// The telephony gateway may take this long to come after the profile was connected.
    pub gateway: Duration,
}

impl Timings {
    /// The protocol's: 2 minutes pairable, 10 s for the passkey. In the tests, moments.
    pub fn real() -> Timings {
        if cfg!(test) {
            return Timings {
                window: Duration::from_millis(1500),
                passkey: Duration::from_millis(300),
                gateway: Duration::from_millis(400),
            };
        }
        Timings {
            window: Duration::from_secs(120),
            passkey: Duration::from_secs(10),
            gateway: Duration::from_secs(15),
        }
    }
}

/// Why a pairing failed: the protocol's reason, and words.
#[derive(Debug, Clone, PartialEq)]
pub struct Fail {
    pub reason: &'static str,
    pub detail: String,
}

fn fail(reason: &'static str, detail: impl Into<String>) -> Fail {
    Fail {
        reason,
        detail: detail.into(),
    }
}

/// What the two ends told each other while pairing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Done {
    /// The phone's device in BlueZ.
    pub device: String,
    /// The bond was there already: nothing was paired.
    pub was_bonded: bool,
    /// The phone said `connected` with `hfp` true.
    pub phone_hfp: bool,
}

type Props = HashMap<String, OwnedValue>;
type Managed = HashMap<OwnedObjectPath, HashMap<String, Props>>;

fn get<T: TryFrom<OwnedValue>>(p: &Props, key: &str) -> Option<T> {
    T::try_from(p.get(key)?.try_clone().ok()?).ok()
}

async fn managed(system: &Connection) -> Option<Managed> {
    let asked = system.call_method(
        Some("org.bluez"),
        "/",
        Some("org.freedesktop.DBus.ObjectManager"),
        "GetManagedObjects",
        &(),
    );
    let m = tokio::time::timeout(Duration::from_secs(3), asked)
        .await
        .ok()?
        .ok()?;
    m.body().deserialize().ok()
}

async fn set(system: &Connection, path: &str, iface: &str, name: &str, v: Variant<'_>) -> bool {
    let body = (iface, name, v);
    let asked = system.call_method(
        Some("org.bluez"),
        path,
        Some("org.freedesktop.DBus.Properties"),
        "Set",
        &body,
    );
    matches!(
        tokio::time::timeout(Duration::from_secs(3), asked).await,
        Ok(Ok(_))
    )
}

/// The phone's device as BlueZ has it now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Device {
    pub path: String,
    pub address: String,
    pub alias: String,
    pub paired: bool,
    pub trusted: bool,
    pub connected: bool,
}

/// The device at `path`, else the paired one named `bt_name` that offers hands-free calls.
pub async fn device(
    system: &Connection,
    path: Option<&str>,
    bt_name: Option<&str>,
) -> Option<Device> {
    let objects = managed(system).await?;
    objects.iter().find_map(|(p, ifaces)| {
        let d = ifaces.get("org.bluez.Device1")?;
        let paired = get::<bool>(d, "Paired").unwrap_or(false);
        let named = || {
            let name = get::<String>(d, "Alias").or_else(|| get::<String>(d, "Name"));
            let offers = get::<Vec<String>>(d, "UUIDs")
                .is_some_and(|u| u.iter().any(|u| u.eq_ignore_ascii_case(HFP_AG)));
            paired && offers && matches!((name, bt_name), (Some(a), Some(b)) if a.trim().eq_ignore_ascii_case(b.trim()))
        };
        let this = match path {
            Some(want) => p.as_str() == want,
            None => named(),
        };
        this.then(|| Device {
            path: p.to_string(),
            address: get::<String>(d, "Address").unwrap_or_default(),
            alias: get::<String>(d, "Alias")
                .or_else(|| get::<String>(d, "Name"))
                .unwrap_or_default(),
            paired,
            trusted: get::<bool>(d, "Trusted").unwrap_or(false),
            connected: get::<bool>(d, "Connected").unwrap_or(false),
        })
    })
}

/// What the agent and the pairing share.
struct Shared {
    /// The passkey the phone sent over Luch, six digits.
    passkey: watch::Receiver<Option<String>>,
    wait: Duration,
    /// The device whose passkey was confirmed.
    confirmed: Mutex<Option<String>>,
    /// A passkey was asked about that was not the phone's.
    mismatch: Mutex<bool>,
}

/// BlueZ's agent for the window of a pairing: yes to the passkey that came over Luch, no to anything else.
struct Agent(Arc<Shared>);

fn rejected<T>() -> fdo::Result<T> {
    // BlueZ reads any error from its agent as a no; this is its own name for one.
    Err(fdo::Error::AccessDenied("org.bluez.Error.Rejected".into()))
}

#[interface(name = "org.bluez.Agent1")]
impl Agent {
    /// Numeric comparison: both ends show `passkey`. Confirmed only when it is the one the phone sent over Luch.
    async fn request_confirmation(&self, device: ObjectPath<'_>, passkey: u32) -> fdo::Result<()> {
        let shown = format!("{passkey:06}");
        let mut rx = self.0.passkey.clone();
        let told = tokio::time::timeout(self.0.wait, async {
            loop {
                if let Some(p) = rx.borrow_and_update().clone() {
                    return Some(p);
                }
                if rx.changed().await.is_err() {
                    return None;
                }
            }
        })
        .await
        .ok()
        .flatten();
        if told.as_deref() == Some(shown.as_str()) {
            *self.0.confirmed.lock().unwrap_or_else(|e| e.into_inner()) = Some(device.to_string());
            eprintln!("[luchd] calls: the Bluetooth passkey is the phone's: confirmed");
            return Ok(());
        }
        *self.0.mismatch.lock().unwrap_or_else(|e| e.into_inner()) = true;
        eprintln!(
            "[luchd] calls: a Bluetooth pairing was refused: {}",
            if told.is_some() {
                "its passkey is not the one the phone sent"
            } else {
                "the phone sent no passkey for it"
            }
        );
        rejected()
    }

    /// The hands-free profile of the device just confirmed may connect; nothing else is authorized here.
    async fn authorize_service(&self, device: ObjectPath<'_>, uuid: String) -> fdo::Result<()> {
        let ours = self
            .0
            .confirmed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_deref()
            == Some(device.as_str());
        if ours
            && [HFP_AG, HFP_HF]
                .iter()
                .any(|u| u.eq_ignore_ascii_case(&uuid))
        {
            return Ok(());
        }
        rejected()
    }

    /// A pairing without a passkey to compare (just works): not Luch's.
    async fn request_authorization(&self, _device: ObjectPath<'_>) -> fdo::Result<()> {
        rejected()
    }

    async fn request_pin_code(&self, _device: ObjectPath<'_>) -> fdo::Result<String> {
        rejected()
    }

    async fn request_passkey(&self, _device: ObjectPath<'_>) -> fdo::Result<u32> {
        rejected()
    }

    async fn display_passkey(&self, _device: ObjectPath<'_>, _passkey: u32, _entered: u16) {}

    async fn display_pin_code(&self, _device: ObjectPath<'_>, _pincode: String) -> fdo::Result<()> {
        rejected()
    }

    async fn cancel(&self) {}

    async fn release(&self) {}
}

async fn manager(system: &Connection, member: &str, capability: Option<&str>) -> bool {
    let path = ObjectPath::try_from(AGENT).expect("a path");
    let asked = async {
        match capability {
            Some(c) => {
                system
                    .call_method(
                        Some("org.bluez"),
                        "/org/bluez",
                        Some("org.bluez.AgentManager1"),
                        member,
                        &(path, c),
                    )
                    .await
            }
            None => {
                system
                    .call_method(
                        Some("org.bluez"),
                        "/org/bluez",
                        Some("org.bluez.AgentManager1"),
                        member,
                        &(path,),
                    )
                    .await
            }
        }
    };
    matches!(
        tokio::time::timeout(Duration::from_secs(3), asked).await,
        Ok(Ok(_))
    )
}

/// What the phone says, whenever it says it: its passkey to the agent, its word of the link kept; its failure
/// returned.
fn heard(
    v: &Value,
    done: &mut Done,
    passkey: Option<&watch::Sender<Option<String>>>,
) -> Option<CallsBt> {
    let m = CallsBt::read(v);
    match m.state.as_deref() {
        Some("confirm") => {
            if let (Some(tx), Some(p)) = (passkey, m.passkey.clone()) {
                let _ = tx.send(Some(p));
            }
        }
        Some("connected") => done.phone_hfp = m.hfp == Some(true),
        Some("failed") => return Some(m),
        _ => {}
    }
    None
}

/// Pairs with the phone and brings the hands-free link up. `to_phone`: the `calls_bt` lines this end sends;
/// `from_phone`: the phone's; `bt_name`: the phone's Bluetooth name, by which a bond that is there already is found;
/// `gateway`: whether the telephony service has the phone's gateway now. Every failure is also told to the phone.
pub async fn pair(
    system: &Connection,
    to_phone: mpsc::Sender<Value>,
    mut from_phone: mpsc::Receiver<Value>,
    bt_name: Option<&str>,
    gateway: impl Fn() -> BoxFuture<'static, bool>,
    t: Timings,
) -> Result<Done, Fail> {
    let say = |m: CallsBt| {
        let to_phone = to_phone.clone();
        async move {
            let _ = to_phone.send(m.to_value()).await;
        }
    };
    let failed = |f: Fail| {
        let say = &say;
        async move {
            say(CallsBt::failed(f.reason, &f.detail)).await;
            f
        }
    };
    let Some(objects) = managed(system).await else {
        return Err(failed(fail(
            "no_bluetooth",
            "this computer has no Bluetooth service (BlueZ)",
        ))
        .await);
    };
    let adapter = objects.iter().find_map(|(p, i)| {
        let a = i.get("org.bluez.Adapter1")?;
        get::<bool>(a, "Powered")
            .unwrap_or(false)
            .then(|| (p.to_string(), a))
    });
    let Some((adapter, props)) = adapter else {
        return Err(failed(fail(
            "no_bluetooth",
            "Bluetooth is switched off on this computer, or it has none",
        ))
        .await);
    };
    let address = get::<String>(props, "Address").unwrap_or_default();
    let alias = get::<String>(props, "Alias")
        .or_else(|| get::<String>(props, "Name"))
        .unwrap_or_default();
    let mut done = Done::default();
    let bonded = device(system, None, bt_name).await;
    let path = match bonded {
        Some(d) => {
            done.was_bonded = true;
            say(CallsBt::state("bonded")).await;
            d.path
        }
        None => {
            // The window: pairable, luchd the default agent, the phone told where to pair.
            let was_pairable = get::<bool>(props, "Pairable").unwrap_or(false);
            let was_timeout = get::<u32>(props, "PairableTimeout").unwrap_or(0);
            // Pairable alone lets in only devices BlueZ knows: the kernel turns a phone it has never seen away at
            // the connection (HCI 0x0f, "unacceptable address") unless the adapter is discoverable, so it is for
            // the window too.
            let was_discoverable = get::<bool>(props, "Discoverable").unwrap_or(false);
            let was_discoverable_timeout = get::<u32>(props, "DiscoverableTimeout").unwrap_or(0);
            let (key_tx, key_rx) = watch::channel(None);
            let shared = Arc::new(Shared {
                passkey: key_rx,
                wait: t.passkey,
                confirmed: Mutex::new(None),
                mismatch: Mutex::new(false),
            });
            let served = system
                .object_server()
                .at(AGENT, Agent(shared.clone()))
                .await
                .unwrap_or(false);
            let registered = served
                && manager(system, "RegisterAgent", Some("DisplayYesNo")).await
                && manager(system, "RequestDefaultAgent", None).await;
            let secs = t.window.as_secs().max(1) as u32;
            let pairable = registered
                && set(
                    system,
                    &adapter,
                    "org.bluez.Adapter1",
                    "PairableTimeout",
                    Variant::U32(secs),
                )
                .await
                && set(
                    system,
                    &adapter,
                    "org.bluez.Adapter1",
                    "Pairable",
                    Variant::Bool(true),
                )
                .await
                && set(
                    system,
                    &adapter,
                    "org.bluez.Adapter1",
                    "DiscoverableTimeout",
                    Variant::U32(secs),
                )
                .await
                && set(
                    system,
                    &adapter,
                    "org.bluez.Adapter1",
                    "Discoverable",
                    Variant::Bool(true),
                )
                .await;
            let result = if !pairable {
                Err(fail(
                    "no_permission",
                    "BlueZ did not let Luch make this computer pairable or answer its pairing (its policy for this \
                     user): pair the phone in the desktop's Bluetooth settings instead",
                ))
            } else {
                say(CallsBt::pair(&address, &alias)).await;
                let end = tokio::time::Instant::now() + t.window;
                let mut tick =
                    tokio::time::interval(Duration::from_millis(if cfg!(test) { 20 } else { 500 }));
                loop {
                    tokio::select! {
                        _ = tokio::time::sleep_until(end) => {
                            let mismatch = *shared.mismatch.lock().unwrap_or_else(|e| e.into_inner());
                            break Err(if mismatch {
                                fail("mismatch", "the passkey this computer was asked about is not the one the phone \
                                                  sent: nothing was confirmed")
                            } else {
                                fail("timeout", "the phone did not pair in time")
                            });
                        }
                        v = from_phone.recv() => {
                            let Some(v) = v else { break Err(fail("timeout", "the phone's connection ended")) };
                            if let Some(f) = heard(&v, &mut done, Some(&key_tx)) {
                                break Err(fail("refused", format!("the phone: {}", f.failure())));
                            }
                        }
                        _ = tick.tick() => {
                            let confirmed = shared.confirmed.lock().unwrap_or_else(|e| e.into_inner()).clone();
                            if let Some(p) = confirmed {
                                if device(system, Some(&p), None).await.is_some_and(|d| d.paired) {
                                    break Ok(p);
                                }
                            }
                        }
                    }
                }
            };
            // Put back, whatever happened.
            if registered {
                manager(system, "UnregisterAgent", None).await;
            }
            if served {
                let _ = system.object_server().remove::<Agent, _>(AGENT).await;
            }
            if pairable || registered {
                set(
                    system,
                    &adapter,
                    "org.bluez.Adapter1",
                    "Pairable",
                    Variant::Bool(was_pairable),
                )
                .await;
                set(
                    system,
                    &adapter,
                    "org.bluez.Adapter1",
                    "PairableTimeout",
                    Variant::U32(was_timeout),
                )
                .await;
                set(
                    system,
                    &adapter,
                    "org.bluez.Adapter1",
                    "Discoverable",
                    Variant::Bool(was_discoverable),
                )
                .await;
                set(
                    system,
                    &adapter,
                    "org.bluez.Adapter1",
                    "DiscoverableTimeout",
                    Variant::U32(was_discoverable_timeout),
                )
                .await;
            }
            match result {
                Ok(p) => {
                    say(CallsBt::state("bonded")).await;
                    p
                }
                Err(f) => return Err(failed(f).await),
            }
        }
    };
    done.device = path.clone();
    set(
        system,
        &path,
        "org.bluez.Device1",
        "Trusted",
        Variant::Bool(true),
    )
    .await;
    let mut connect = None;
    let mut up = false;
    for attempt in 0..2 {
        if attempt == 1 {
            // BlueZ 5.84 and later has a hands-free of its own (org.bluez.Telephony1 under the device): when it
            // took the phone's link, the telephony service never hears of it. The link is made again once, for
            // PipeWire's (or oFono's) to take.
            eprintln!(
                "[luchd] calls: no telephony service took the phone's hands-free link: connecting it again"
            );
            let _ = tokio::time::timeout(
                Duration::from_secs(5),
                system.call_method(
                    Some("org.bluez"),
                    path.as_str(),
                    Some("org.bluez.Device1"),
                    "DisconnectProfile",
                    &(HFP_AG,),
                ),
            )
            .await;
            tokio::time::sleep(Duration::from_millis(if cfg!(test) { 20 } else { 1500 })).await;
        }
        let asked = system.call_method(
            Some("org.bluez"),
            path.as_str(),
            Some("org.bluez.Device1"),
            "ConnectProfile",
            &(HFP_AG,),
        );
        connect = match tokio::time::timeout(t.gateway, asked).await {
            Ok(Ok(_)) => None,
            Ok(Err(zbus::Error::MethodError(name, _, _)))
                if name.as_str().ends_with(".AlreadyConnected") =>
            {
                None
            }
            Ok(Err(zbus::Error::MethodError(name, _, _))) => Some(name.as_str().to_string()),
            _ => Some("no answer".into()),
        };
        // The gateway comes a moment after the profile; the phone's own word of it meanwhile.
        let end = tokio::time::Instant::now() + t.gateway;
        up = gateway().await;
        while !up && tokio::time::Instant::now() < end {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(if cfg!(test) { 20 } else { 500 })) => {}
                Some(v) = from_phone.recv() => { heard(&v, &mut done, None); }
            }
            up = gateway().await;
        }
        if up || connect.is_some() {
            break;
        }
    }
    while let Ok(v) = from_phone.try_recv() {
        heard(&v, &mut done, None);
    }
    if !up {
        let why = match connect {
            Some(e) => format!("BlueZ could not connect the phone's hands-free profile ({e})"),
            None if super::bluez::own_telephony(system, path.as_str()).await => super::bluez::BLUEZ_OWN.into(),
            None => "the hands-free profile was connected, but no telephony service has the phone (PipeWire 1.4 \
                     with the hfp_hf role, or oFono)"
                .to_string(),
        };
        return Err(failed(fail("no_hfp", why)).await);
    }
    say(CallsBt::connected(true)).await;
    Ok(done)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::calls::tests::p2p;

    /// A fake BlueZ's state: the adapter, one device, and what was asked of it.
    #[derive(Default)]
    pub struct State {
        pub powered: bool,
        pub pairable: bool,
        pub pairable_timeout: u32,
        pub discoverable: bool,
        pub discoverable_timeout: u32,
        pub paired: bool,
        pub trusted: bool,
        pub connected: bool,
        pub asked: Vec<String>,
    }

    pub type Fake = Arc<Mutex<State>>;

    struct Adapter(Fake);

    #[interface(name = "org.bluez.Adapter1")]
    impl Adapter {
        #[zbus(property)]
        fn powered(&self) -> bool {
            self.0.lock().unwrap().powered
        }
        #[zbus(property)]
        fn address(&self) -> String {
            "00:1A:7D:DA:71:13".into()
        }
        #[zbus(property)]
        fn alias(&self) -> String {
            "Linux Laptop".into()
        }
        #[zbus(property)]
        fn pairable(&self) -> bool {
            self.0.lock().unwrap().pairable
        }
        #[zbus(property)]
        fn set_pairable(&self, on: bool) {
            let mut s = self.0.lock().unwrap();
            s.pairable = on;
            s.asked.push(format!("Pairable {on}"));
        }
        #[zbus(property)]
        fn pairable_timeout(&self) -> u32 {
            self.0.lock().unwrap().pairable_timeout
        }
        #[zbus(property)]
        fn set_pairable_timeout(&self, s: u32) {
            let mut st = self.0.lock().unwrap();
            st.pairable_timeout = s;
            st.asked.push(format!("PairableTimeout {s}"));
        }
        #[zbus(property)]
        fn discoverable(&self) -> bool {
            self.0.lock().unwrap().discoverable
        }
        #[zbus(property)]
        fn set_discoverable(&self, on: bool) {
            let mut s = self.0.lock().unwrap();
            s.discoverable = on;
            s.asked.push(format!("Discoverable {on}"));
        }
        #[zbus(property)]
        fn discoverable_timeout(&self) -> u32 {
            self.0.lock().unwrap().discoverable_timeout
        }
        #[zbus(property)]
        fn set_discoverable_timeout(&self, s: u32) {
            let mut st = self.0.lock().unwrap();
            st.discoverable_timeout = s;
            st.asked.push(format!("DiscoverableTimeout {s}"));
        }
    }

    struct Dev(Fake);

    #[interface(name = "org.bluez.Device1")]
    impl Dev {
        fn connect_profile(&self, uuid: String) {
            let mut s = self.0.lock().unwrap();
            s.connected = true;
            s.asked.push(format!("ConnectProfile {uuid}"));
        }
        fn disconnect_profile(&self, uuid: String) {
            let mut s = self.0.lock().unwrap();
            s.asked.push(format!("DisconnectProfile {uuid}"));
        }
        #[zbus(property)]
        fn alias(&self) -> String {
            "Pixel 8".into()
        }
        #[zbus(property)]
        fn address(&self) -> String {
            "AA:BB:CC:DD:EE:01".into()
        }
        #[zbus(property)]
        fn paired(&self) -> bool {
            self.0.lock().unwrap().paired
        }
        #[zbus(property)]
        fn connected(&self) -> bool {
            self.0.lock().unwrap().connected
        }
        #[zbus(property)]
        fn trusted(&self) -> bool {
            self.0.lock().unwrap().trusted
        }
        #[zbus(property)]
        fn set_trusted(&self, on: bool) {
            let mut s = self.0.lock().unwrap();
            s.trusted = on;
            s.asked.push(format!("Trusted {on}"));
        }
        #[zbus(property, name = "UUIDs")]
        fn uuids(&self) -> Vec<String> {
            vec![HFP_AG.to_string()]
        }
    }

    struct Agents(Fake);

    #[interface(name = "org.bluez.AgentManager1")]
    impl Agents {
        fn register_agent(&self, path: OwnedObjectPath, capability: String) {
            self.0
                .lock()
                .unwrap()
                .asked
                .push(format!("RegisterAgent {path} {capability}"));
        }
        fn request_default_agent(&self, path: OwnedObjectPath) {
            self.0
                .lock()
                .unwrap()
                .asked
                .push(format!("RequestDefaultAgent {path}"));
        }
        fn unregister_agent(&self, path: OwnedObjectPath) {
            self.0
                .lock()
                .unwrap()
                .asked
                .push(format!("UnregisterAgent {path}"));
        }
    }

    pub const DEVICE: &str = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01";

    /// A fake BlueZ on `server`: a powered adapter (`powered`), and the phone as a device, bonded or not.
    pub async fn fake(server: &Connection, powered: bool, paired: bool) -> Fake {
        let st: Fake = Arc::new(Mutex::new(State {
            powered,
            paired,
            pairable_timeout: 0,
            ..Default::default()
        }));
        let os = server.object_server();
        os.at("/", fdo::ObjectManager).await.unwrap();
        os.at("/org/bluez", Agents(st.clone())).await.unwrap();
        os.at("/org/bluez/hci0", Adapter(st.clone())).await.unwrap();
        os.at(DEVICE, Dev(st.clone())).await.unwrap();
        st
    }

    /// BlueZ asks luchd's agent to confirm `passkey` for `device`: whether it said yes.
    pub async fn ask_agent(server: &Connection, device: &str, passkey: u32) -> bool {
        server
            .call_method(
                None::<&str>,
                AGENT,
                Some("org.bluez.Agent1"),
                "RequestConfirmation",
                &(ObjectPath::try_from(device).unwrap(), passkey),
            )
            .await
            .is_ok()
    }

    fn quick() -> Timings {
        Timings {
            window: Duration::from_millis(1500),
            passkey: Duration::from_millis(300),
            gateway: Duration::from_millis(400),
        }
    }

    struct Rig {
        server: Connection,
        st: Fake,
        to_luchd: mpsc::Sender<Value>,
        from_luchd: mpsc::Receiver<Value>,
        up: Arc<Mutex<bool>>,
        pairing: tokio::task::JoinHandle<Result<Done, Fail>>,
    }

    impl Rig {
        /// Everything this end told the phone so far, by state or do.
        fn told(&mut self) -> Vec<String> {
            let mut out = Vec::new();
            while let Ok(v) = self.from_luchd.try_recv() {
                luch_proto::schema::assert_valid("calls_bt", &v);
                let m = CallsBt::read(&v);
                out.push(match (m.do_, m.state, m.reason) {
                    (Some(d), _, _) => d,
                    (_, Some(s), Some(r)) => format!("{s} {r}"),
                    (_, Some(s), None) => s,
                    _ => "?".into(),
                });
            }
            out
        }

        async fn agent_is_up(&self) {
            for _ in 0..200 {
                if self
                    .st
                    .lock()
                    .unwrap()
                    .asked
                    .iter()
                    .any(|a| a == "Pairable true")
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            panic!("never pairable: {:?}", self.st.lock().unwrap().asked);
        }
    }

    async fn rig(powered: bool, paired: bool, t: Timings) -> Rig {
        let (client, server) = p2p().await;
        let st = fake(&server, powered, paired).await;
        let (out_tx, from_luchd) = mpsc::channel(32);
        let (to_luchd, in_rx) = mpsc::channel(32);
        let up = Arc::new(Mutex::new(false));
        let gw = up.clone();
        let pairing = tokio::spawn(async move {
            let gateway = move || -> BoxFuture<'static, bool> {
                let gw = gw.clone();
                Box::pin(async move { *gw.lock().unwrap() })
            };
            pair(&client, out_tx, in_rx, Some("Pixel 8"), gateway, t).await
        });
        Rig {
            server,
            st,
            to_luchd,
            from_luchd,
            up,
            pairing,
        }
    }

    /// BlueZ's own hands-free (5.84+) took the link and the telephony service never saw the phone: the profile
    /// is made again once, and the gateway the second link brings counts. Seen on BlueZ 5.87 with PipeWire 1.6.
    #[tokio::test]
    async fn a_link_no_telephony_service_took_is_made_again_once() {
        let r = rig(true, true, quick()).await;
        let (st, up) = (r.st.clone(), r.up.clone());
        let watch = tokio::spawn(async move {
            loop {
                if st
                    .lock()
                    .unwrap()
                    .asked
                    .iter()
                    .any(|a| a.starts_with("DisconnectProfile"))
                {
                    *up.lock().unwrap() = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        let done = r.pairing.await.unwrap().unwrap();
        watch.await.unwrap();
        assert!(done.was_bonded);
        let asked = r.st.lock().unwrap().asked.clone();
        let hfp: Vec<&String> = asked.iter().filter(|a| a.contains("Profile ")).collect();
        assert_eq!(
            hfp,
            [
                &format!("ConnectProfile {HFP_AG}"),
                &format!("DisconnectProfile {HFP_AG}"),
                &format!("ConnectProfile {HFP_AG}"),
            ]
        );
    }

    /// Twice no gateway: given up, with words that say what is missing.
    #[tokio::test]
    async fn a_link_no_telephony_service_takes_twice_ends_as_no_hfp() {
        let r = rig(true, true, quick()).await;
        let f = r.pairing.await.unwrap().unwrap_err();
        assert_eq!(f.reason, "no_hfp");
        let connects =
            r.st.lock()
                .unwrap()
                .asked
                .iter()
                .filter(|a| a.starts_with("ConnectProfile"))
                .count();
        assert_eq!(connects, 2);
    }

    fn confirm(passkey: &str) -> Value {
        serde_json::json!({"t": "calls_bt", "state": "confirm", "passkey": passkey})
    }

    /// The whole way: pairable for the window with luchd as the default agent, the phone told the adapter, the
    /// phone's passkey confirmed, the device trusted and connected, everything put back.
    #[tokio::test]
    async fn the_phones_passkey_is_confirmed_and_the_link_comes_up() {
        let mut r = rig(true, false, quick()).await;
        r.agent_is_up().await;
        let first = r.from_luchd.recv().await.unwrap();
        assert_eq!(
            first,
            serde_json::json!({"t": "calls_bt", "do": "pair", "addr": "00:1A:7D:DA:71:13", "name": "Linux Laptop"})
        );
        r.to_luchd
            .send(serde_json::json!({"t": "calls_bt", "state": "pairing"}))
            .await
            .unwrap();
        r.to_luchd.send(confirm("012345")).await.unwrap();
        // The passkey as BlueZ has it, a number: shown with its leading zero.
        assert!(ask_agent(&r.server, DEVICE, 12345).await);
        r.st.lock().unwrap().paired = true;
        *r.up.lock().unwrap() = true;
        r.to_luchd
            .send(serde_json::json!({"t": "calls_bt", "state": "connected", "hfp": true}))
            .await
            .unwrap();
        let done = (&mut r.pairing).await.unwrap().unwrap();
        assert_eq!(done.device, DEVICE);
        assert!(!done.was_bonded);
        assert_eq!(r.told(), ["bonded", "connected"]);
        assert_eq!(
            r.st.lock().unwrap().asked,
            [
                "RegisterAgent /dev/luch/CallsAgent DisplayYesNo",
                "RequestDefaultAgent /dev/luch/CallsAgent",
                "PairableTimeout 1",
                "Pairable true",
                "DiscoverableTimeout 1",
                "Discoverable true",
                "UnregisterAgent /dev/luch/CallsAgent",
                "Pairable false",
                "PairableTimeout 0",
                "Discoverable false",
                "DiscoverableTimeout 0",
                "Trusted true",
                &format!("ConnectProfile {HFP_AG}"),
            ]
        );
        // The agent is gone: BlueZ asking again reaches nobody.
        assert!(!ask_agent(&r.server, DEVICE, 12345).await);
    }

    /// Another passkey than the phone's is not confirmed, nor one from another device while the phone's own is
    /// waited for; at the window's end it is a mismatch, and everything is put back.
    #[tokio::test]
    async fn another_passkey_is_refused_and_ends_as_a_mismatch() {
        let mut r = rig(true, false, quick()).await;
        r.agent_is_up().await;
        r.to_luchd.send(confirm("123456")).await.unwrap();
        assert!(!ask_agent(&r.server, DEVICE, 654321).await);
        assert!(!ask_agent(&r.server, "/org/bluez/hci0/dev_99", 111111).await);
        // Nothing but a passkey to compare is ever agreed to.
        for (member, sig) in [
            ("RequestAuthorization", 0),
            ("RequestPinCode", 0),
            ("RequestPasskey", 0),
            ("AuthorizeService", 1),
        ] {
            let dev = ObjectPath::try_from(DEVICE).unwrap();
            let asked = if sig == 1 {
                r.server
                    .call_method(
                        None::<&str>,
                        AGENT,
                        Some("org.bluez.Agent1"),
                        member,
                        &(dev, HFP_AG),
                    )
                    .await
            } else {
                r.server
                    .call_method(
                        None::<&str>,
                        AGENT,
                        Some("org.bluez.Agent1"),
                        member,
                        &(dev,),
                    )
                    .await
            };
            assert!(asked.is_err(), "{member}");
        }
        let f = (&mut r.pairing).await.unwrap().unwrap_err();
        assert_eq!(f.reason, "mismatch");
        assert_eq!(r.told(), ["pair", "failed mismatch"]);
        let st = r.st.lock().unwrap();
        assert!(!st.pairable && !st.discoverable && !st.trusted && !st.connected);
        assert_eq!(st.asked.last().unwrap(), "DiscoverableTimeout 0");
        assert!(st
            .asked
            .contains(&"UnregisterAgent /dev/luch/CallsAgent".to_string()));
    }

    /// BlueZ asks before the phone said anything, and the phone never does: refused after the wait.
    #[tokio::test]
    async fn a_passkey_the_phone_never_sent_is_refused() {
        let mut r = rig(true, false, quick()).await;
        r.agent_is_up().await;
        let asked = std::time::Instant::now();
        assert!(!ask_agent(&r.server, DEVICE, 123456).await);
        assert!(asked.elapsed() >= Duration::from_millis(250));
        // But one that comes while BlueZ waits is taken.
        let (server, to_luchd) = (r.server.clone(), r.to_luchd.clone());
        let late = tokio::spawn(async move { ask_agent(&server, DEVICE, 123456).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        to_luchd.send(confirm("123456")).await.unwrap();
        assert!(late.await.unwrap());
        // After the confirmation the device's hands-free profile is authorized, another device's is not.
        let authorize = |dev: &'static str| {
            let server = r.server.clone();
            async move {
                server
                    .call_method(
                        None::<&str>,
                        AGENT,
                        Some("org.bluez.Agent1"),
                        "AuthorizeService",
                        &(ObjectPath::try_from(dev).unwrap(), HFP_AG),
                    )
                    .await
                    .is_ok()
            }
        };
        assert!(authorize(DEVICE).await);
        assert!(!authorize("/org/bluez/hci0/dev_99").await);
        // The bond never comes: a mismatch was seen, so that is what the end says.
        assert_eq!(
            (&mut r.pairing).await.unwrap().unwrap_err().reason,
            "mismatch"
        );
        assert_eq!(r.told(), ["pair", "failed mismatch"]);
    }

    #[tokio::test]
    async fn nobody_pairing_is_a_timeout_and_the_phones_refusal_ends_it_at_once() {
        let mut r = rig(true, false, quick()).await;
        let f = (&mut r.pairing).await.unwrap().unwrap_err();
        assert_eq!(f.reason, "timeout");
        assert_eq!(r.told(), ["pair", "failed timeout"]);
        assert!(!r.st.lock().unwrap().pairable);

        let long = Timings {
            window: Duration::from_secs(30),
            ..quick()
        };
        let mut r = rig(true, false, long).await;
        r.agent_is_up().await;
        r.to_luchd
            .send(
                serde_json::json!({"t": "calls_bt", "state": "failed", "reason": "no_permission"}),
            )
            .await
            .unwrap();
        let f = tokio::time::timeout(Duration::from_secs(5), &mut r.pairing)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(f.reason, "refused");
        assert!(f.detail.contains("permission"), "{}", f.detail);
        assert!(!r.st.lock().unwrap().pairable);
    }

    #[tokio::test]
    async fn bluetooth_off_fails_and_a_bond_that_is_there_goes_straight_to_connecting() {
        let mut r = rig(false, false, quick()).await;
        assert_eq!(
            (&mut r.pairing).await.unwrap().unwrap_err().reason,
            "no_bluetooth"
        );
        assert_eq!(r.told(), ["failed no_bluetooth"]);
        assert!(r.st.lock().unwrap().asked.is_empty());

        let mut r = rig(true, true, quick()).await;
        *r.up.lock().unwrap() = true;
        let done = (&mut r.pairing).await.unwrap().unwrap();
        assert!(done.was_bonded);
        assert_eq!(r.told(), ["bonded", "connected"]);
        // Nothing was made pairable and no agent registered.
        assert_eq!(
            r.st.lock().unwrap().asked,
            ["Trusted true", &format!("ConnectProfile {HFP_AG}")]
        );

        // Bonded, but no telephony service takes the phone: no_hfp, in words.
        let mut r = rig(true, true, quick()).await;
        let f = (&mut r.pairing).await.unwrap().unwrap_err();
        assert_eq!(f.reason, "no_hfp");
        assert!(f.detail.contains("telephony"), "{}", f.detail);
        assert_eq!(r.told(), ["bonded", "failed no_hfp"]);
    }
}
