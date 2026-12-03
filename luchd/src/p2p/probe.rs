//! Whether this computer can do Wi-Fi Direct, and if not, why, in words a person can act on. The facts are gathered
//! without root (D-Bus names, NetworkManager's devices, `iw`, sysfs); the verdict is a pure function of them.

use serde_json::{json, Value};
use zbus::Connection;

use super::{
    bus::Bus,
    channel::{self, Concurrency, Phy},
    nm,
    wpas::{self, Access},
    Names,
};

/// What was found out.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    /// Running inside Flatpak: a name it may not talk to looks absent.
    pub flatpak: bool,
    /// NetworkManager's Wi-Fi devices; None when it is not on the bus.
    pub nm: Option<nm::Facts>,
    /// iwd runs (as NetworkManager's Wi-Fi backend, or alone).
    pub iwd: bool,
    pub wpas: Option<Access>,
    /// The Wi-Fi driver (sysfs), and what `iw` says of the radio.
    pub driver: Option<String>,
    pub phy: Option<Phy>,
    /// The Wi-Fi network's frequency (MHz), when connected.
    pub sta: Option<u32>,
    /// Firewalls that may block DHCP and RTSP on p2p-* interfaces.
    pub firewalls: Vec<&'static str>,
}

/// The verdict.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Caps {
    /// What searches: "wpa_supplicant" or "NetworkManager".
    pub find: Option<&'static str>,
    /// What makes groups: "wpa_supplicant+NetworkManager" (our channel, intent and joins; NetworkManager's
    /// addresses) or "NetworkManager".
    pub connect: Option<&'static str>,
    pub concurrency: Option<Concurrency>,
    /// Why it cannot (empty when it can).
    pub reasons: Vec<String>,
    /// What would make it better.
    pub hints: Vec<String>,
}

impl Caps {
    pub fn to_json(&self) -> Value {
        json!({"find": self.find, "connect": self.connect,
               "concurrency": self.concurrency.map(Concurrency::as_str),
               "reasons": self.reasons, "hints": self.hints})
    }

    /// The reasons in one sentence, for an error.
    pub fn why_not(&self) -> String {
        if self.reasons.is_empty() {
            "Wi-Fi Direct is not available".into()
        } else {
            self.reasons.join("; ")
        }
    }
}

const POLICY: &str = "wpa_supplicant answers only root here: for our channel choice, group owner intent and TVs that \
                      keep their own group (Roku), install the D-Bus policy (packaging/wifi-direct/, \
                      docs/wifi-direct.md)";

pub fn verdict(f: &Facts) -> Caps {
    let mut c = Caps::default();
    let driver = f.driver.as_deref().unwrap_or("its driver");
    let wpas_p2p =
        matches!(&f.wpas, Some(Access::Open { caps, .. }) if caps.iter().any(|x| x == "p2p"));
    let nm_p2p = f.nm.as_ref().is_some_and(|n| n.p2p.is_some());
    let wpas_absent = matches!(f.wpas, None | Some(Access::Absent));

    if f.phy.as_ref().is_some_and(|p| !p.p2p()) {
        let more = if driver.starts_with("rtw88") {
            " (Realtek cards on rtw88 have none)"
        } else {
            ""
        };
        c.reasons.push(format!(
            "this computer's Wi-Fi ({driver}) cannot do Wi-Fi Direct{more}"
        ));
    }
    if f.flatpak && f.nm.is_none() && wpas_absent {
        c.reasons.push(
            "the Flatpak sandbox keeps Luch from NetworkManager and wpa_supplicant: `flatpak override --user \
             --system-talk-name=org.freedesktop.NetworkManager --system-talk-name=fi.w1.wpa_supplicant1 \
             toxblh.luch.Luch`"
                .into(),
        );
    } else if f.nm.is_none() {
        c.reasons.push(
            "NetworkManager is not running: only it can give a Wi-Fi Direct group its addresses without root".into(),
        );
    }
    match &f.wpas {
        Some(Access::Open { caps, .. }) if !caps.iter().any(|x| x == "p2p") => {
            c.reasons.push("wpa_supplicant was built without Wi-Fi Direct (CONFIG_P2P)".into())
        }
        Some(Access::Open { wfd: false, .. }) => c.reasons.push(
            "wpa_supplicant was built without Wi-Fi Display (CONFIG_WIFI_DISPLAY): TVs would not see a source".into(),
        ),
        Some(Access::Denied) => c.hints.push(POLICY.into()),
        _ if f.iwd && !nm_p2p => c.reasons.push(
            "NetworkManager runs Wi-Fi through iwd, which gives it no Wi-Fi Direct here: set `wifi.backend=\
             wpa_supplicant` in NetworkManager.conf"
                .into(),
        ),
        _ => {}
    }
    if f.nm.is_some() && !nm_p2p && c.reasons.is_empty() {
        c.reasons.push(format!(
            "NetworkManager made no Wi-Fi Direct device for this Wi-Fi: {driver} or wpa_supplicant lacks it"
        ));
    }
    if c.reasons.is_empty() {
        c.find = if wpas_p2p {
            Some("wpa_supplicant")
        } else {
            Some("NetworkManager")
        };
        c.connect = if wpas_p2p {
            Some("wpa_supplicant+NetworkManager")
        } else {
            Some("NetworkManager")
        };
        c.concurrency = f.phy.as_ref().map(Phy::concurrency);
        match c.concurrency {
            Some(Concurrency::Never) => c
                .hints
                .push("this Wi-Fi leaves its network while a Wi-Fi Direct group is up".into()),
            Some(Concurrency::SameChannel) => c.hints.push(
                "this Wi-Fi keeps its network only while the group is on the same channel".into(),
            ),
            _ => {}
        }
        for fw in &f.firewalls {
            c.hints.push(format!(
                "{fw} is on: TVs need DHCP (udp 67) and RTSP (tcp 7236) to this computer on p2p-* interfaces \
                 (docs/wifi-direct.md)"
            ));
        }
    }
    c
}

/// Gathers the facts: names on the system bus, what NetworkManager and wpa_supplicant say, `iw`, sysfs.
pub async fn facts(sys: &Connection, names: &Names) -> Facts {
    let has = |name: String| {
        let sys = sys.clone();
        async move {
            let dbus = Bus::new(&sys, "org.freedesktop.DBus");
            dbus.call(
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "NameHasOwner",
                &(name,),
            )
            .await
            .ok()
            .and_then(|m| m.body().deserialize::<bool>().ok())
            .unwrap_or(false)
        }
    };
    let nm = if has(names.nm.clone()).await {
        nm::facts(&Bus::new(sys, &names.nm)).await.ok()
    } else {
        None
    };
    let wpas = if has(names.wpas.clone()).await {
        Some(wpas::access(&Bus::new(sys, &names.wpas)).await)
    } else {
        Some(Access::Absent)
    };
    let (phy, dev) = if names.real() {
        tokio::task::spawn_blocking(channel::read)
            .await
            .unwrap_or((None, None))
    } else {
        (
            names.phy.clone(),
            names.sta.map(|f| ("wlan0".to_string(), f)),
        )
    };
    let sta = dev.as_ref().map(|d| d.1);
    let wifi = nm
        .as_ref()
        .and_then(|n| n.wifi.first().map(|w| w.0.clone()))
        .or(dev.map(|d| d.0));
    let driver = nm
        .as_ref()
        .and_then(|n| n.wifi.first().map(|w| w.1.clone()))
        .filter(|d| !d.is_empty())
        .or_else(|| {
            let w = wifi?;
            let link = std::fs::read_link(format!("/sys/class/net/{w}/device/driver")).ok()?;
            Some(link.file_name()?.to_string_lossy().into_owned())
        });
    let mut firewalls = Vec::new();
    if has("org.fedoraproject.FirewallD1".into()).await {
        firewalls.push("firewalld");
    }
    if std::fs::read_to_string("/etc/ufw/ufw.conf")
        .is_ok_and(|s| s.lines().any(|l| l.trim() == "ENABLED=yes"))
    {
        firewalls.push("ufw");
    }
    Facts {
        flatpak: std::path::Path::new("/.flatpak-info").exists(),
        nm,
        iwd: has("net.connman.iwd".into()).await,
        wpas,
        driver,
        phy,
        sta,
        firewalls,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::p2p::channel::tests::intel;

    fn good() -> Facts {
        Facts {
            nm: Some(nm::Facts {
                wifi: vec![("wlan0".into(), "iwlwifi".into())],
                p2p: Some("/org/freedesktop/NetworkManager/Devices/2".into()),
            }),
            wpas: Some(Access::Open {
                caps: vec!["ap".into(), "p2p".into()],
                wfd: true,
            }),
            driver: Some("iwlwifi".into()),
            phy: Some(intel()),
            ..Default::default()
        }
    }

    #[test]
    fn an_intel_laptop_with_everything_uses_both() {
        let c = verdict(&good());
        assert_eq!(c.reasons, Vec::<String>::new());
        assert_eq!(
            (c.find, c.connect),
            (
                Some("wpa_supplicant"),
                Some("wpa_supplicant+NetworkManager")
            )
        );
        assert_eq!(c.concurrency, Some(Concurrency::AnyChannel));
        assert!(c.hints.is_empty(), "{:?}", c.hints);
    }

    #[test]
    fn wpa_supplicant_closed_to_us_falls_back_to_networkmanager_with_a_hint() {
        let c = verdict(&Facts {
            wpas: Some(Access::Denied),
            firewalls: vec!["firewalld"],
            ..good()
        });
        assert_eq!(
            (c.find, c.connect),
            (Some("NetworkManager"), Some("NetworkManager"))
        );
        assert!(
            c.hints[0].starts_with("wpa_supplicant answers only root here"),
            "{:?}",
            c.hints
        );
        assert!(c.hints[1].starts_with("firewalld is on"), "{:?}", c.hints);
    }

    #[test]
    fn each_missing_piece_is_said_plainly() {
        let mut rtw = good();
        rtw.driver = Some("rtw88_8822ce".into());
        rtw.phy
            .as_mut()
            .unwrap()
            .modes
            .retain(|m| !m.starts_with("P2P"));
        rtw.nm.as_mut().unwrap().p2p = None;
        assert_eq!(
            verdict(&rtw).reasons,
            vec!["this computer's Wi-Fi (rtw88_8822ce) cannot do Wi-Fi Direct (Realtek cards on rtw88 have none)"]
        );

        let iwd = Facts {
            iwd: true,
            wpas: Some(Access::Absent),
            nm: Some(nm::Facts {
                wifi: vec![("wlan0".into(), "iwlwifi".into())],
                p2p: None,
            }),
            ..good()
        };
        assert!(
            verdict(&iwd).reasons[0].contains("through iwd"),
            "{:?}",
            verdict(&iwd).reasons
        );

        let no_p2p = Facts {
            wpas: Some(Access::Open {
                caps: vec!["ap".into()],
                wfd: false,
            }),
            ..good()
        };
        assert_eq!(
            verdict(&no_p2p).reasons,
            vec!["wpa_supplicant was built without Wi-Fi Direct (CONFIG_P2P)"]
        );
        let no_wfd = Facts {
            wpas: Some(Access::Open {
                caps: vec!["p2p".into()],
                wfd: false,
            }),
            ..good()
        };
        assert!(verdict(&no_wfd).reasons[0].contains("CONFIG_WIFI_DISPLAY"));

        let sandbox = Facts {
            flatpak: true,
            nm: None,
            wpas: Some(Access::Absent),
            ..good()
        };
        assert!(verdict(&sandbox).reasons[0].contains("flatpak override"));
        let no_nm = Facts { nm: None, ..good() };
        assert!(verdict(&no_nm).reasons[0].starts_with("NetworkManager is not running"));
        assert_eq!(verdict(&no_nm).connect, None);
    }

    #[test]
    fn a_radio_that_cannot_keep_its_network_is_said() {
        let mut one = good();
        one.phy.as_mut().unwrap().combos.clear();
        assert_eq!(verdict(&one).concurrency, Some(Concurrency::Unknown));
        let mut same = good();
        same.phy.as_mut().unwrap().combos.remove(0);
        let c = verdict(&same);
        assert_eq!(c.concurrency, Some(Concurrency::SameChannel));
        assert_eq!(
            c.hints,
            vec!["this Wi-Fi keeps its network only while the group is on the same channel"]
        );
    }
}
