//! The car over the air: Bluetooth to learn the car's Wi-Fi, then TCP on it (docs/car.md).
//!
//! The computer must be paired with the car first, as a phone is (the car's Bluetooth settings). luchd registers
//! the client side of the car's wireless service with BlueZ ([`wpp::UUID`]) and asks BlueZ to connect it on every
//! paired, connected device that offers it; BlueZ hands the RFCOMM socket over (Profile1.NewConnection). Then the
//! exchange of car/wpp.rs, NetworkManager joins the car's network (direct/nm.rs: kept in memory only, never the
//! default route), and the session runs over TCP to the head unit's server. When it ends this computer goes back
//! to the network it was on.

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::time::Duration;

use tokio::sync::mpsc;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value as ZValue};
use zbus::{interface, Connection};

use super::wpp;
use crate::direct::nm::{self, NmBus};

pub const PROFILE_PATH: &str = "/dev/luch/car/wireless";

/// A device that offers the car's wireless service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CarDevice {
    pub path: String,
    pub name: String,
    pub connected: bool,
}

/// BlueZ's call with the RFCOMM socket.
struct Profile {
    tx: mpsc::UnboundedSender<(String, OwnedFd)>,
}

#[interface(name = "org.bluez.Profile1")]
impl Profile {
    async fn release(&self) {}

    async fn new_connection(
        &self,
        device: ObjectPath<'_>,
        fd: zbus::zvariant::OwnedFd,
        _props: HashMap<String, OwnedValue>,
    ) {
        let _ = self.tx.send((device.to_string(), fd.into()));
    }

    async fn request_disconnection(&self, _device: ObjectPath<'_>) {}
}

/// Registers the profile; the sockets come on the returned channel.
pub async fn register(
    sys: &Connection,
) -> Result<mpsc::UnboundedReceiver<(String, OwnedFd)>, String> {
    let (tx, rx) = mpsc::unbounded_channel();
    // A registration left from before (the output turned on again, its worker restarted) goes first: BlueZ takes
    // one per path, and the old object's sockets would go nowhere.
    unregister(sys).await;
    sys.object_server()
        .at(PROFILE_PATH, Profile { tx })
        .await
        .map_err(|e| e.to_string())?;
    let opts: HashMap<&str, ZValue> = HashMap::from([
        ("Name", ZValue::from("Luch car output")),
        ("Role", ZValue::from("client")),
        ("RequireAuthentication", ZValue::from(true)),
        ("AutoConnect", ZValue::from(false)),
    ]);
    sys.call_method(
        Some("org.bluez"),
        "/org/bluez",
        Some("org.bluez.ProfileManager1"),
        "RegisterProfile",
        &(ObjectPath::try_from(PROFILE_PATH).unwrap(), wpp::UUID, opts),
    )
    .await
    .map_err(|e| format!("BlueZ did not take the car profile: {e}"))?;
    Ok(rx)
}

pub async fn unregister(sys: &Connection) {
    let _ = sys
        .call_method(
            Some("org.bluez"),
            "/org/bluez",
            Some("org.bluez.ProfileManager1"),
            "UnregisterProfile",
            &(ObjectPath::try_from(PROFILE_PATH).unwrap(),),
        )
        .await;
    let _ = sys.object_server().remove::<Profile, _>(PROFILE_PATH).await;
}

type Objects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

/// Paired devices that offer the car's wireless service.
pub async fn cars(sys: &Connection) -> Result<Vec<CarDevice>, String> {
    let reply = sys
        .call_method(
            Some("org.bluez"),
            "/",
            Some("org.freedesktop.DBus.ObjectManager"),
            "GetManagedObjects",
            &(),
        )
        .await
        .map_err(|e| format!("BlueZ: {e}"))?;
    let objects: Objects = reply.body().deserialize().map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for (path, ifaces) in objects {
        let Some(d) = ifaces.get("org.bluez.Device1") else {
            continue;
        };
        let b = |k: &str| {
            d.get(k)
                .and_then(|v| bool::try_from(v).ok())
                .unwrap_or(false)
        };
        let uuids: Vec<String> = d
            .get("UUIDs")
            .and_then(|v| Vec::<String>::try_from(v.try_clone().ok()?).ok())
            .unwrap_or_default();
        if !b("Paired") || !uuids.iter().any(|u| u.eq_ignore_ascii_case(wpp::UUID)) {
            continue;
        }
        let name = d
            .get("Alias")
            .or_else(|| d.get("Name"))
            .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
            .unwrap_or_default();
        out.push(CarDevice {
            path: path.to_string(),
            name,
            connected: b("Connected"),
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// Asks BlueZ to connect the car's service on `device`: the socket comes through the profile.
pub async fn connect(sys: &Connection, device: &str) -> Result<(), String> {
    sys.call_method(
        Some("org.bluez"),
        device,
        Some("org.bluez.Device1"),
        "ConnectProfile",
        &(wpp::UUID,),
    )
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// The RFCOMM socket as a tokio stream: plain read and write on a stream socket.
pub fn stream(fd: OwnedFd) -> std::io::Result<tokio::net::UnixStream> {
    let s = std::os::unix::net::UnixStream::from(fd);
    s.set_nonblocking(true)?;
    tokio::net::UnixStream::from_std(s)
}

/// Joining the car's network through NetworkManager; what to undo, kept for [`leave`].
pub struct NmJoin {
    pub sys: Connection,
    pub joined: tokio::sync::Mutex<Option<nm::Joined>>,
}

impl wpp::Join for NmJoin {
    fn join<'a>(
        &'a self,
        c: &'a wpp::Credentials,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = wpp::Joined> + Send + 'a>> {
        Box::pin(async move {
            match nm::join(&NmBus(self.sys.clone()), &c.ssid, &c.key, "Luch car").await {
                Ok(j) => {
                    let gateway = guess_gateway(&j.iface);
                    *self.joined.lock().await = Some(j);
                    wpp::Joined::Yes {
                        local: None,
                        gateway,
                    }
                }
                Err(why) => wpp::Joined::No {
                    status: if why.contains("not heard") {
                        wpp::status::WIFI_NETWORK_UNAVAILABLE
                    } else {
                        wpp::status::WIFI_INCORRECT_CREDENTIALS
                    },
                    why: scrub(&why, &c.ssid),
                },
            }
        })
    }
}

impl NmJoin {
    /// Back to the network this computer was on; says what it did.
    pub async fn leave(&self) -> Option<String> {
        let j = self.joined.lock().await.take()?;
        let said = nm::leave(&NmBus(self.sys.clone()), &j).await;
        // Network names stay out of the record: they go into reports.
        Some(if said.starts_with("back on") {
            "back on this computer's own network".into()
        } else {
            "left the car's network".into()
        })
    }
}

/// NetworkManager's words for the record: the car's network unnamed, and a car's, not a TV's.
fn scrub(why: &str, ssid: &str) -> String {
    let mut s = why.replace("the TV's network", "the car's network");
    if let Some(i) = s.find("; back on '") {
        s.truncate(i);
        s.push_str("; back on this computer's own network");
    }
    if !ssid.is_empty() {
        s = s
            .replace(&format!("'{ssid}'"), "it")
            .replace(ssid, "the car's network");
    }
    s
}

/// The head unit is the network's first address as a rule: used only when it gave none (0.0.0.0).
fn guess_gateway(iface: &str) -> Option<String> {
    let out = std::process::Command::new("ip")
        .args(["-4", "-o", "addr", "show", "dev", iface])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let addr = text
        .split_whitespace()
        .skip_while(|w| *w != "inet")
        .nth(1)?;
    let ip: std::net::Ipv4Addr = addr.split('/').next()?.parse().ok()?;
    let o = ip.octets();
    Some(format!("{}.{}.{}.1", o[0], o[1], o[2]))
}

/// Opens the TCP connection to the head unit's server on its network, a few tries (its server may take a moment).
pub async fn dial(ip: &str, port: u16) -> Result<tokio::net::TcpStream, String> {
    let mut last = String::new();
    for _ in 0..5 {
        match tokio::time::timeout(
            Duration::from_secs(5),
            tokio::net::TcpStream::connect((ip, port)),
        )
        .await
        {
            Ok(Ok(s)) => {
                let _ = s.set_nodelay(true);
                return Ok(s);
            }
            Ok(Err(e)) => last = e.to_string(),
            Err(_) => last = "no answer in 5 s".into(),
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
    Err(format!(
        "the head unit's server {ip}:{port} did not answer: {last}"
    ))
}

#[cfg(test)]
#[test]
fn network_names_stay_out() {
    let s = scrub(
        "the TV's network 'Car 1234' is not heard here: the TV may be too far",
        "Car 1234",
    );
    assert!(!s.contains("Car 1234"), "{s}");
    let s = scrub(
        "could not join 'Car 1234' (refused); back on 'Home'",
        "Car 1234",
    );
    assert!(!s.contains("Car 1234") && !s.contains("Home"), "{s}");
}

/// What the wireless start of one attempt was, for the record.
pub fn summary(
    device: &CarDevice,
    h: wpp::Handshake,
    r: &Result<wpp::Ready, String>,
) -> serde_json::Value {
    serde_json::json!({
        "bluetooth_name": device.name,
        "handshake": h,
        "ready": r.is_ok(),
        "error": r.as_ref().err(),
        "car": r.as_ref().ok().and_then(|x| x.car.clone()),
        "head_unit": r.as_ref().ok().and_then(|x| x.head_unit.clone()),
        "wpp_version": r.as_ref().ok().and_then(|x| x.version.map(|(a, b)| format!("{a}.{b}"))),
        "port": r.as_ref().ok().map(|x| x.port),
    })
}
