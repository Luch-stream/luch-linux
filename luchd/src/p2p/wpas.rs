//! wpa_supplicant's own Wi-Fi Direct interface (`fi.w1.wpa_supplicant1.Interface.P2PDevice`): what NetworkManager
//! does not let us choose. Our WFD IE set on the root object before any search, so TVs see a source from the first
//! probe; the group owner intent and the operating channel; the peers' IEs as they are now (NetworkManager may keep
//! an old "not available"); whether a TV runs its own group; and joining such a group, which NetworkManager never
//! does. wpa_supplicant answers only root unless its D-Bus policy lets a group in (docs/wifi-direct.md).

use std::collections::HashMap;

use zbus::{
    zvariant::{ObjectPath, OwnedValue, Value},
    MessageStream,
};

use super::{
    bus::{self, field, Bus},
    gather, guessed, wfd, Role, Search, Sink, Started, HEARD_P2P,
};

pub const NAME: &str = "fi.w1.wpa_supplicant1";
pub const ROOT: &str = "/fi/w1/wpa_supplicant1";
const IFACE: &str = "fi.w1.wpa_supplicant1.Interface";
pub const P2P: &str = "fi.w1.wpa_supplicant1.Interface.P2PDevice";
const PEER: &str = "fi.w1.wpa_supplicant1.Peer";
const GROUP: &str = "fi.w1.wpa_supplicant1.Group";

/// What wpa_supplicant lets us do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    /// Not on the bus (or hidden from a sandbox).
    Absent,
    /// On the bus, but its policy answers only root.
    Denied,
    /// Its capabilities (`p2p` among them when built with CONFIG_P2P), and whether it was built with
    /// CONFIG_WIFI_DISPLAY (only then has it `WFDIEs`).
    Open { caps: Vec<String>, wfd: bool },
}

pub async fn access(b: &Bus) -> Access {
    match b.get(ROOT, NAME, "Capabilities").await {
        Ok(v) => Access::Open {
            caps: bus::strings(&v),
            wfd: b.get(ROOT, NAME, "WFDIEs").await.is_ok(),
        },
        Err(e) if bus::denied(&e) => Access::Denied,
        Err(_) => Access::Absent,
    }
}

/// What a peer's Wi-Fi Direct signals say.
#[derive(Debug)]
pub enum Event {
    /// A group is up (GroupStarted's dictionary).
    Started(HashMap<String, OwnedValue>),
    /// GO negotiation failed with this status (Wi-Fi P2P spec table 3); 1 is "not now": the TV asks its person.
    Refused(i32),
    /// The group did not form (WPS or the 4-way handshake).
    Formation(String),
}

/// One interface of wpa_supplicant that does Wi-Fi Direct: `p2p-dev-<wifi>` where the driver has a P2P device,
/// else the Wi-Fi interface itself.
#[derive(Clone)]
pub struct Wpas {
    pub bus: Bus,
    pub dev: String,
    pub ifname: String,
}

impl Wpas {
    pub async fn open(b: Bus, wifi: Option<&str>) -> Result<Wpas, String> {
        let all = b.get(ROOT, NAME, "Interfaces").await?;
        let all = bus::paths(&all);
        let mut named = Vec::new();
        for p in all {
            if let Ok(v) = b.get(&p, IFACE, "Ifname").await {
                named.push((p, bus::string(&v).unwrap_or_default()));
            }
        }
        let rank = |n: &str| match (n.strip_prefix("p2p-dev-"), wifi) {
            (Some(w), Some(want)) if w == want => 0,
            (Some(_), _) => 1,
            (None, Some(want)) if n == want => 2,
            // A group interface of somebody's is no place to search from.
            (None, _) if n.starts_with("p2p-") => 9,
            _ => 3,
        };
        named.sort_by_key(|(_, n)| rank(n));
        for (p, n) in named.into_iter().filter(|(_, n)| rank(n) < 9) {
            if b.get(&p, P2P, "P2PDeviceConfig").await.is_ok() {
                return Ok(Wpas {
                    bus: b,
                    dev: p,
                    ifname: n,
                });
            }
        }
        Err("wpa_supplicant runs no interface that does Wi-Fi Direct".into())
    }

    /// Our WFD IE (the root object's, for every interface): before a search, so a TV that only answers sources
    /// answers us.
    pub async fn set_wfd_ies(&self, ies: &[u8]) -> Result<(), String> {
        self.bus
            .set(ROOT, NAME, "WFDIEs", Value::from(ies.to_vec()))
            .await
    }

    /// The name TVs show, our group owner intent (0-15) and the channel of a group we own.
    pub async fn configure(
        &self,
        name: Option<&str>,
        intent: Option<u8>,
        oper: Option<(u8, u8)>,
    ) -> Result<(), String> {
        let mut c: HashMap<&str, Value> = HashMap::new();
        if let Some(n) = name {
            c.insert("DeviceName", Value::from(n.to_string()));
        }
        if let Some(i) = intent {
            c.insert("GOIntent", Value::from(u32::from(i.min(15))));
        }
        if let Some((class, ch)) = oper {
            c.insert("OperRegClass", Value::from(u32::from(class)));
            c.insert("OperChannel", Value::from(u32::from(ch)));
        }
        if c.is_empty() {
            return Ok(());
        }
        self.bus
            .set(&self.dev, P2P, "P2PDeviceConfig", Value::from(c))
            .await
    }

    /// The listen phase of our searches on social channel `ch` (1, 6 or 11): the Wi-Fi network's, so that it
    /// costs that network nothing.
    pub async fn listen_on(&self, ch: u8) -> Result<(), String> {
        let c: HashMap<&str, Value> = HashMap::from([
            ("ListenRegClass", Value::from(81u32)),
            ("ListenChannel", Value::from(u32::from(ch))),
        ]);
        self.bus
            .set(&self.dev, P2P, "P2PDeviceConfig", Value::from(c))
            .await
    }

    /// Searches as `s` says (or until the peer at `want` is heard): the sinks and possible screens heard.
    pub async fn find(&self, s: &Search<'_>, want: Option<&str>) -> Result<Vec<Sink>, String> {
        let secs = s.within.as_secs().max(1) as i32;
        let device = self.bus.signals(&self.dev, P2P).await?;
        let changed = self
            .bus
            .signals_under(
                &format!("{}/Peers", self.dev),
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
            )
            .await?;
        let mut args: HashMap<&str, Value> = HashMap::from([("Timeout", Value::from(secs))]);
        if s.how != super::Discovery::Full {
            args.insert("DiscoveryType", Value::from(s.how.as_str()));
        }
        self.bus.call(&self.dev, P2P, "Find", &(args,)).await?;
        let first = self
            .bus
            .get(&self.dev, P2P, "Peers")
            .await
            .map(|v| bus::paths(&v))
            .unwrap_or_default();
        let sinks = gather(
            first,
            device,
            changed,
            |p| async move { self.sink(&p).await },
            s.within,
            want,
            s.heard,
            s.stop.clone(),
        )
        .await;
        let _ = self.bus.call(&self.dev, P2P, "StopFind", &()).await;
        Ok(sinks)
    }

    /// A peer as a picker lists it (`wfd::listing`, with its WSC category), and an MS-MICE sink's details from its
    /// WSC vendor extensions.
    pub async fn sink(&self, path: &str) -> Option<Sink> {
        let p = self.bus.get_all(path, PEER).await.ok()?;
        let ie = wfd::parse(&field(&p, "IEs", bus::bytes).unwrap_or_default());
        let addr = bus::mac(&field(&p, "DeviceAddress", bus::bytes)?)?;
        let owner = field(&p, "groupcapability", bus::uint).is_some_and(|c| c & 1 != 0)
            || p.get("Groups").is_some_and(|g| !bus::paths(g).is_empty());
        let category = field(&p, "PrimaryDeviceType", bus::bytes)
            .filter(|t| t.len() == 8)
            .map(|t| u16::from_be_bytes([t[0], t[1]]))
            .filter(|c| *c != 0);
        let mice = p.get("VendorExtension").and_then(|v| match &**v {
            zbus::zvariant::Value::Array(a) => a.iter().find_map(|e| wfd::mice(&bus::bytes(e)?)),
            _ => None,
        });
        let model = [
            field(&p, "Manufacturer", bus::string),
            field(&p, "ModelName", bus::string),
        ]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
        let name = field(&p, "DeviceName", bus::string)
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| addr.clone());
        let possible = match wfd::listing(ie.as_ref(), category, &name, &model) {
            wfd::Listing::Sink => false,
            // An MS-MICE sink says what it is in its vendor extension.
            wfd::Listing::Possible | wfd::Listing::No if mice.is_some() && ie.is_none() => false,
            wfd::Listing::Possible => true,
            wfd::Listing::No => return None,
        };
        Some(Sink {
            name,
            addr,
            model,
            wfd: ie.unwrap_or_else(guessed),
            owner,
            // dBm to a percentage as NetworkManager shows it: -100 is 0, -50 and above is 100.
            signal: field(&p, "level", bus::int).map(|dbm| (2 * (dbm + 100)).clamp(0, 100) as u8),
            path: path.to_string(),
            possible,
            heard: HEARD_P2P,
            mice,
        })
    }

    /// GO negotiation with the peer at `path`, or joining its group (`join`), push button on both sides.
    pub async fn connect(
        &self,
        path: &str,
        join: bool,
        intent: u8,
        freq: Option<u32>,
    ) -> Result<(), String> {
        let peer = ObjectPath::try_from(path).map_err(|e| e.to_string())?;
        let mut args: HashMap<&str, Value> = HashMap::from([
            ("peer", Value::from(peer)),
            ("wps_method", Value::from("pbc")),
            ("join", Value::from(join)),
            ("persistent", Value::from(false)),
            ("go_intent", Value::from(i32::from(intent.min(15)))),
        ]);
        if let Some(f) = freq.filter(|_| !join) {
            args.insert("frequency", Value::from(f as i32));
        }
        self.bus
            .call(&self.dev, P2P, "Connect", &(args,))
            .await
            .map(|_| ())
    }

    /// Stops a negotiation under way (NetworkManager's own, before ours).
    pub async fn cancel(&self) {
        let _ = self.bus.call(&self.dev, P2P, "Cancel", &()).await;
    }

    pub async fn events(&self) -> Result<MessageStream, String> {
        self.bus.signals(&self.dev, P2P).await
    }

    /// The group that started, read from GroupStarted and the objects it names.
    pub async fn started(&self, args: &HashMap<String, OwnedValue>) -> Started {
        let ip4 = |k: &str| {
            field(args, k, bus::bytes)
                .filter(|b| b.len() == 4)
                .map(|b| std::net::Ipv4Addr::new(b[0], b[1], b[2], b[3]))
        };
        let iface = match field(args, "interface_object", bus::string) {
            Some(p) => self
                .bus
                .get(&p, IFACE, "Ifname")
                .await
                .ok()
                .and_then(|v| bus::string(&v)),
            None => None,
        };
        let group = match field(args, "group_object", bus::string) {
            Some(p) => self.bus.get_all(&p, GROUP).await.unwrap_or_default(),
            None => HashMap::new(),
        };
        let prefix = ip4("IpAddrMask")
            .map(|m| u32::from(m).count_ones() as u8)
            .unwrap_or(24);
        Started {
            role: if field(args, "role", bus::string).as_deref() == Some("GO") {
                Role::Owner
            } else {
                Role::Client
            },
            iface,
            ssid: field(&group, "SSID", bus::bytes)
                .map(|s| String::from_utf8_lossy(&s).into_owned()),
            freq: field(&group, "Frequency", bus::uint),
            ours: ip4("IpAddr").map(|a| (a, prefix)),
            go: ip4("IpAddrGo"),
        }
    }

    /// Group interfaces wpa_supplicant runs now (`p2p-<wifi>-N`): (object, name).
    pub async fn groups(&self) -> Vec<(String, String)> {
        let all = self
            .bus
            .get(ROOT, NAME, "Interfaces")
            .await
            .map(|v| bus::paths(&v))
            .unwrap_or_default();
        let mut out = Vec::new();
        for p in all {
            let n = self
                .bus
                .get(&p, IFACE, "Ifname")
                .await
                .ok()
                .and_then(|v| bus::string(&v))
                .unwrap_or_default();
            if n.starts_with("p2p-") && !n.starts_with("p2p-dev-") {
                out.push((p, n));
            }
        }
        out
    }

    /// Ends the group run on the interface object `path`.
    pub async fn disconnect(&self, path: &str) -> Result<(), String> {
        self.bus
            .call(path, P2P, "Disconnect", &())
            .await
            .map(|_| ())
    }
}

/// A signal of the P2P device as an event; None for the others.
pub fn event(m: &zbus::Message) -> Option<Event> {
    let h = m.header();
    let body = m.body();
    match h.member()?.as_str() {
        "GroupStarted" => body
            .deserialize::<HashMap<String, OwnedValue>>()
            .ok()
            .map(Event::Started),
        "GONegotiationFailure" => {
            let d = body.deserialize::<HashMap<String, OwnedValue>>().ok()?;
            Some(Event::Refused(
                field(&d, "status", bus::int).unwrap_or(-1) as i32
            ))
        }
        "GroupFormationFailure" => Some(Event::Formation(
            body.deserialize::<String>().unwrap_or_default(),
        )),
        _ => None,
    }
}

/// A GO negotiation status in words (Wi-Fi P2P spec, table 3); `tv` is the TV's name.
pub fn refusal(status: i32, tv: &str) -> String {
    match status {
        2 | 4 => format!("{tv} and this computer could not agree on the Wi-Fi Direct settings"),
        3 => format!("{tv} has as many devices connected as it takes"),
        5 => format!("{tv} cannot take one more connection now"),
        6 => format!("{tv} is still busy with an earlier attempt: try again in a moment"),
        7 => format!(
            "{tv} and this computer have no channel both can use (the TV may want 5 GHz, where this computer may \
             not start a network)"
        ),
        8 => format!("{tv} no longer runs that group"),
        9 => format!("{tv} and this computer both insist on owning the group"),
        10 => format!("{tv} wants a PIN instead of a push button"),
        11 => format!("{tv} refused this computer (Deny on the TV)"),
        s if s < 0 => format!("{tv} did not answer"),
        s => format!("Wi-Fi Direct with {tv} failed (status {s})"),
    }
}
