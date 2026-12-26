//! Which interfaces are no LAN by what they are, not by their name (scan.rs `scannable`): a phone's modem is
//! `qmapmux0.0` on one and `wwan0` on another, and a search sent there finds nothing and keeps the modem awake.
//! NetworkManager is asked; what it does not know, or without it, the kernel's own type tells (sysfs).

use std::{collections::HashMap, sync::RwLock};

use zbus::{zvariant::OwnedObjectPath, Connection};

/// NetworkManager's device types (NMDeviceType) that are no LAN: Bluetooth's network of a phone, a modem, a tunnel
/// (tun, IP tunnel), WireGuard, PPP.
const NOT_LAN: [u32; 6] = [5, 8, 16, 17, 23, 29];
/// Its types that are one whatever the kernel says.
const LAN: [u32; 2] = [1, 2]; // Ethernet, Wi-Fi

/// What NetworkManager says of each interface: its device type.
static NM: RwLock<Option<HashMap<String, u32>>> = RwLock::new(None);

/// ARPHRD_ETHER: Ethernet, Wi-Fi, bridges. A modem's is raw IP (519) or PPP (512).
const ETHER: &str = "1";
/// Modems' names on Linux where nothing else tells.
const MODEMS: [&str; 1] = ["qmap"];

/// Whether `name` is no LAN. `ty`, `uevent`: its files in /sys/class/net, empty when they cannot be read.
fn judge(name: &str, nm: Option<u32>, ty: &str, uevent: &str) -> bool {
    match nm {
        Some(t) if NOT_LAN.contains(&t) => return true,
        Some(t) if LAN.contains(&t) => return false,
        _ => {}
    }
    let ty = ty.trim();
    MODEMS.iter().any(|p| name.starts_with(p))
        || (!ty.is_empty() && ty != ETHER)
        || uevent.lines().any(|l| l.trim() == "DEVTYPE=wwan")
}

/// Whether the interface is no LAN by its type.
pub fn never(name: &str) -> bool {
    let nm = NM
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(name).copied());
    let read =
        |f: &str| std::fs::read_to_string(format!("/sys/class/net/{name}/{f}")).unwrap_or_default();
    judge(name, nm, &read("type"), &read("uevent"))
}

/// Asks NetworkManager for its devices anew; without it, what was known goes and sysfs tells alone.
pub async fn learn(sys: &Connection) {
    let known = ask(sys).await.ok();
    *NM.write().unwrap_or_else(|e| e.into_inner()) = known;
}

async fn ask(sys: &Connection) -> zbus::Result<HashMap<String, u32>> {
    const NAME: &str = "org.freedesktop.NetworkManager";
    const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
    let nm = zbus::Proxy::new(sys, NAME, "/org/freedesktop/NetworkManager", NAME).await?;
    let devices: Vec<OwnedObjectPath> = nm.call("GetDevices", &()).await?;
    let mut out = HashMap::new();
    for path in devices {
        // One that went meanwhile is left out.
        let Ok(d) = zbus::Proxy::new(sys, NAME, path, DEVICE).await else {
            continue;
        };
        let Ok(ty) = d.get_property::<u32>("DeviceType").await else {
            continue;
        };
        // A modem's `Interface` is its control port; the network is on `IpInterface`.
        for p in ["Interface", "IpInterface"] {
            if let Ok(name) = d.get_property::<String>(p).await {
                if !name.is_empty() {
                    note(&mut out, name, ty);
                }
            }
        }
    }
    Ok(out)
}

/// One interface may be two devices: a modem's `qmapmux0.0` is also a generic one of its own. The word that it is no
/// LAN stands, in whatever order they come.
fn note(known: &mut HashMap<String, u32>, name: String, ty: u32) {
    let had = known.entry(name).or_insert(ty);
    if NOT_LAN.contains(&ty) {
        *had = ty;
    }
}

/// The kernel's word that an address came or went on some interface (rtnetlink); None where it cannot be had.
pub fn addresses() -> std::io::Result<tokio::net::UdpSocket> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    // SAFETY: a plain socket call; the descriptor is checked and owned at once.
    let fd = unsafe {
        let fd = libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            libc::NETLINK_ROUTE,
        );
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        OwnedFd::from_raw_fd(fd)
    };
    // SAFETY: sockaddr_nl is plain data, zero is valid.
    let mut a: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    a.nl_family = libc::AF_NETLINK as u16;
    a.nl_groups = (libc::RTMGRP_IPV4_IFADDR | libc::RTMGRP_IPV6_IFADDR) as u32;
    // SAFETY: `a` is a sockaddr_nl of the length given.
    let r = unsafe {
        libc::bind(
            fd.as_raw_fd(),
            (&a as *const libc::sockaddr_nl).cast(),
            std::mem::size_of::<libc::sockaddr_nl>() as u32,
        )
    };
    if r < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // Only recv() is used on it, which asks nothing of the address family.
    tokio::net::UdpSocket::from_std(std::net::UdpSocket::from(fd))
}

/// The LAN addresses this device has now, IPv4 and IPv6 (no link-local ones: they are always there).
pub fn here() -> std::collections::BTreeSet<String> {
    let flags = super::scan::iface_flags();
    super::scan::interfaces()
        .iter()
        .filter(|i| super::scan::scannable(i))
        .map(|i| format!("{} {}/{}", i.name, i.addr, i.prefix))
        .chain(
            // The network of an IPv6 address, not the address: privacy ones change by themselves.
            super::scan::interfaces6()
                .iter()
                .filter(|i| !i.addr.is_unicast_link_local() && super::scan::lan6(&i.name, &flags))
                .map(|i| format!("{} {:x?}", i.name, &i.addr.segments()[..4])),
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_modem_is_no_lan_however_it_is_told() {
        // By NetworkManager.
        assert!(judge("eth7", Some(8), "1", ""));
        assert!(judge("corp", Some(29), "", ""));
        // Without it: raw IP, PPP, a USB modem with Ethernet framing, a name.
        assert!(judge("qmapmux0.0", None, "519\n", ""));
        assert!(judge("ppp7", None, "512\n", ""));
        assert!(judge("wwx0", None, "1\n", "DEVTYPE=wwan\nINTERFACE=wwx0\n"));
        assert!(judge("qmapmux0.0", None, "", ""));
    }

    /// As a OnePlus 6T has them: the modem's network listed as a generic device too, the one for calls (IMS) only so.
    #[test]
    fn a_modem_listed_twice_stays_one() {
        for order in [[8, 14], [14, 8]] {
            let mut m = HashMap::new();
            for ty in order {
                note(&mut m, "qmapmux0.0".into(), ty);
            }
            assert_eq!(m["qmapmux0.0"], 8);
        }
        assert!(judge(
            "rmnet_ipa0",
            Some(14),
            "519\n",
            "INTERFACE=rmnet_ipa0\n"
        ));
        assert!(judge("qmapmux0.1", Some(14), "519\n", ""));
        assert!(!judge("usb0", Some(1), "1\n", "DEVTYPE=gadget\n"));
    }

    #[test]
    fn wifi_cable_and_bridges_are() {
        assert!(!judge("wlan0", Some(2), "1\n", "DEVTYPE=wlan\n"));
        assert!(!judge("enp3s0", Some(1), "1\n", ""));
        assert!(!judge("br0", Some(13), "1\n", "DEVTYPE=bridge\n"));
        assert!(!judge("wlan0", None, "1\n", "DEVTYPE=wlan\n"));
        // Nothing known of it: as before.
        assert!(!judge("eth0", None, "", ""));
    }

    #[tokio::test]
    async fn the_kernel_lets_addresses_be_followed() {
        addresses().unwrap();
    }
}
