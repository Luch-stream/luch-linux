//! luch-recv: a Luch receiver for Linux. It announces itself like a TV does, takes a sender's screen and sound (a
//! phone, another computer) and shows it in a window of its own; a compositor can float that window.

pub mod control;
#[cfg(feature = "gst")]
pub mod dac;
pub mod desktop;
pub mod gate;
pub mod input;
pub mod media;
pub mod no_picture;
pub mod opus;
#[cfg(feature = "gst")]
pub mod player;
pub mod playout;
pub mod session;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod tls;

use std::{net::Ipv4Addr, path::PathBuf, sync::Arc};
use tokio::net::TcpListener;
#[cfg(feature = "desktop")]
use zbus::{zvariant::OwnedObjectPath, Connection};

/// What `run` needs: where it keeps its id, certificate and pins, what it says it is, how it asks.
pub struct Options {
    pub dir: PathBuf,
    pub name: String,
    pub allow_plain: bool,
    pub announce: bool,
    /// The address to listen on; `0.0.0.0` means every address of both families, IPv4 and IPv6 on the same ports
    /// (PROTOCOL.md 2).
    pub listen: Ipv4Addr,
    /// The plain and the TLS control ports to try first; any free one when taken (0: any).
    pub plain_port: u16,
    pub tls_port: u16,
    /// Where the picture and the sound go: `player::Gst` for luch-recv's own window and sound card.
    pub media: Arc<dyn media::Media>,
}

/// ~/.config/luch-recv (or under $XDG_CONFIG_HOME).
pub fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("luch-recv")
}

/// The receiver id: made once and kept. An id from before, when it lived in ~/.config/luch, is moved over so that
/// senders keep knowing this computer.
pub fn receiver_id(dir: &std::path::Path) -> String {
    let file = dir.join("receiver-id");
    let read = |f: &std::path::Path| {
        std::fs::read_to_string(f)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    if let Some(id) = read(&file) {
        return id;
    }
    let old = dir.parent().map(|p| p.join("luch").join("receiver-id"));
    let id = old
        .as_deref()
        .and_then(read)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(&file, &id);
    id
}

pub fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "linux".into())
}

#[cfg(feature = "desktop")]
const AVAHI: &str = "org.freedesktop.Avahi";
#[cfg(feature = "desktop")]
const AVAHI_SERVER: &str = "org.freedesktop.Avahi.Server";

/// The TXT record of section 1a: `tls` says this receiver speaks v1 there.
pub fn txt(id: &str, name: &str, decoders: &[&str], tls_port: u16) -> Vec<String> {
    txt_of("Linux", id, name, decoders, tls_port)
}

/// The TXT record of a receiver whose model is `model` (`media::About::model`).
pub fn txt_of(model: &str, id: &str, name: &str, decoders: &[&str], tls_port: u16) -> Vec<String> {
    let dec: Vec<&str> = decoders
        .iter()
        .map(|d| match *d {
            luch_proto::session::AV1 => "av1", // as Android says it
            d => d.trim_start_matches("video/"),
        })
        .collect();
    let mut t = vec![
        format!("v={}", luch_proto::VERSION),
        format!("id={id}"),
        format!("name={name}"),
        format!("model={model}"),
        format!("dec={}", dec.join(",")),
    ];
    if tls_port > 0 {
        t.push(format!("tls={tls_port}"));
    }
    t
}

#[cfg(feature = "desktop")]
/// Avahi publishes on the LAN interfaces only (tunnels carry no multicast), as section 2 wants.
async fn announce(
    name: &str,
    port: u16,
    both: bool,
    txt: Vec<String>,
) -> zbus::Result<(Connection, OwnedObjectPath)> {
    let sys = Connection::system().await?;
    let group: OwnedObjectPath = sys
        .call_method(Some(AVAHI), "/", Some(AVAHI_SERVER), "EntryGroupNew", &())
        .await?
        .body()
        .deserialize()?;
    let txt: Vec<Vec<u8>> = txt.into_iter().map(String::into_bytes).collect();
    let eg = Some("org.freedesktop.Avahi.EntryGroup");
    // Both families (AVAHI_PROTO_UNSPEC): its A and AAAA records, over mDNS on IPv4 and IPv6 (PROTOCOL.md 2); IPv4
    // alone (AVAHI_PROTO_INET) when it listens on one IPv4 address only.
    let args = (
        -1i32,
        if both { -1i32 } else { 0i32 },
        0u32,
        format!("{name} \u{b7} Luch"),
        luch_proto::RECEIVER_TYPE,
        "",
        "",
        port,
        txt,
    );
    sys.call_method(Some(AVAHI), &group, eg, "AddService", &args)
        .await?;
    sys.call_method(Some(AVAHI), &group, eg, "Commit", &())
        .await?;
    Ok((sys, group))
}

async fn listen(ip: Ipv4Addr, port: u16) -> std::io::Result<TcpListener> {
    if ip.is_unspecified() {
        return both(port).or_else(|_| both(0));
    }
    match TcpListener::bind((ip, port)).await {
        Ok(l) => Ok(l),
        Err(_) => TcpListener::bind((ip, 0)).await,
    }
}

/// A listener on every address of both families on `port` (0: any): IPv6 with IPV6_V6ONLY off, so that an IPv4
/// sender comes as `::ffff:a.b.c.d` (control::canonical reads it as IPv4), else IPv4 alone where IPv6 is off.
fn both(port: u16) -> std::io::Result<TcpListener> {
    use socket2::{Domain, Socket, Type};
    use std::net::{Ipv6Addr, SocketAddr};
    let v6 = (|| {
        let s = Socket::new(Domain::IPV6, Type::STREAM, None)?;
        s.set_only_v6(false)?;
        s.set_reuse_address(true)?;
        s.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)).into())?;
        Ok::<_, std::io::Error>(s)
    })();
    let s = match v6 {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => return Err(e),
        Err(_) => {
            let s = Socket::new(Domain::IPV4, Type::STREAM, None)?;
            s.set_reuse_address(true)?;
            s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())?;
            s
        }
    };
    s.listen(128)?;
    s.set_nonblocking(true)?;
    TcpListener::from_std(s.into())
}

/// This computer's own addresses, IPv6 ones with their flags (/proc/net/if_inet6: a temporary or deprecated one is
/// never put in a link).
pub fn own_addresses() -> Vec<luch_proto::addr::Own> {
    let mut out = Vec::new();
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills `list`, freed below; each entry is read by its family.
    unsafe {
        if libc::getifaddrs(&mut list) == 0 {
            let mut cur = list;
            while !cur.is_null() {
                let a = (*cur).ifa_addr;
                if !a.is_null() && (*a).sa_family as i32 == libc::AF_INET {
                    let sin = &*(a as *const libc::sockaddr_in);
                    out.push(luch_proto::addr::Own {
                        ip: Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)).into(),
                        iface: std::ffi::CStr::from_ptr((*cur).ifa_name)
                            .to_string_lossy()
                            .into_owned(),
                        temporary: false,
                    });
                }
                cur = (*cur).ifa_next;
            }
            libc::freeifaddrs(list);
        }
    }
    let v6 = std::fs::read_to_string("/proc/net/if_inet6").unwrap_or_default();
    out.extend(own_v6(&v6));
    out
}

/// The lines of /proc/net/if_inet6 (`<32 hex> <index> <prefix> <scope> <flags> <name>`); IFA_F_TEMPORARY 0x01,
/// IFA_F_DEPRECATED 0x20, IFA_F_TENTATIVE 0x40.
fn own_v6(text: &str) -> Vec<luch_proto::addr::Own> {
    text.lines()
        .filter_map(|l| {
            let f: Vec<_> = l.split_whitespace().collect();
            let bits = u128::from_str_radix(f.first()?, 16).ok()?;
            let flags = u32::from_str_radix(f.get(4)?, 16).ok()?;
            Some(luch_proto::addr::Own {
                ip: std::net::Ipv6Addr::from(bits).into(),
                iface: f.get(5)?.to_string(),
                temporary: flags & (0x01 | 0x20 | 0x40) != 0,
            })
        })
        .collect()
}

/// The link a person gives a sender for this receiver (PROTOCOL.md 1e, no token: luch-recv shows no QR code): its
/// IPv4 address, else a stable global or unique-local IPv6 one, else its link-local one, in brackets and without a
/// zone. None without an address on a LAN.
pub fn own_link(addrs: &[luch_proto::addr::Own], port: u16) -> Option<String> {
    let host = luch_proto::addr::url_host(luch_proto::addr::own_host(addrs)?);
    Some(format!("luch://connect?host={host}&port={port}"))
}

/// A receiver listening and announced: the ports it took, and the tasks that serve them.
pub struct Running {
    pub receiver: Arc<control::Receiver>,
    pub plain_port: u16,
    pub tls_port: u16,
    #[cfg(feature = "desktop")]
    _announced: Option<(Connection, OwnedObjectPath)>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Running {
    /// Serves until the process is stopped.
    pub async fn wait(mut self) {
        for t in std::mem::take(&mut self.tasks) {
            let _ = t.await;
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

pub async fn start(opts: Options, prompt: Arc<dyn desktop::Prompt>) -> std::io::Result<Running> {
    let id = receiver_id(&opts.dir);
    let identity = match tls::Identity::load(&opts.dir) {
        Ok(i) => Some(i),
        Err(e) => {
            eprintln!("[luch-recv] no TLS port, older senders only: {e}");
            None
        }
    };
    let gate = gate::Gate::load(Some(opts.dir.join("paired.json")));
    let rx = Arc::new(control::Receiver::new(
        id,
        opts.name.clone(),
        identity,
        gate,
        prompt,
        opts.allow_plain,
        opts.media,
    ));
    let plain = listen(opts.listen, opts.plain_port).await?;
    let plain_port = plain.local_addr()?.port();
    let mut tasks = vec![tokio::spawn(control::serve_plain(plain, rx.clone()))];
    let mut tls_port = 0;
    if rx.tls.is_some() {
        let l = listen(opts.listen, opts.tls_port).await?;
        tls_port = l.local_addr()?.port();
        rx.tls_port
            .store(tls_port, std::sync::atomic::Ordering::Relaxed);
        tasks.push(tokio::spawn(control::serve_tls(l, rx.clone())));
    }
    let decoders: Vec<&str> = rx
        .caps
        .decoders
        .iter()
        .flatten()
        .map(String::as_str)
        .collect();
    let hw = rx.caps.hw.clone().unwrap_or_default();
    let hardware: Vec<String> = hw
        .video
        .iter()
        .flatten()
        .map(|(m, d)| format!("{m} by {}", d.decoder.as_deref().unwrap_or("?")))
        .collect();
    let sound: Vec<&str> = hw.audio.iter().flatten().map(String::as_str).collect();
    eprintln!(
        "[luch-recv] {} id={} on port {plain_port}, TLS {tls_port}, decodes {}{}, sound {}",
        rx.name,
        rx.id,
        if decoders.is_empty() {
            "nothing (install the GStreamer plugins)".to_string()
        } else {
            decoders.join(", ")
        },
        if hardware.is_empty() {
            ", none in hardware".to_string()
        } else {
            format!(" (in hardware: {})", hardware.join(", "))
        },
        sound.join(", ")
    );
    // What it is reached at: every address when it listens on all, else the one it listens on.
    let reached: Vec<luch_proto::addr::Own> = if opts.listen.is_unspecified() {
        own_addresses()
    } else {
        own_addresses()
            .into_iter()
            .filter(|o| o.ip == std::net::IpAddr::V4(opts.listen))
            .collect()
    };
    if let Some(link) = own_link(&reached, plain_port) {
        eprintln!("[luch-recv] senders add it by hand with `luchctl add {link}`");
    }
    #[cfg(feature = "desktop")]
    let announced = if opts.announce {
        let model = rx.media.about().model;
        match announce(
            &rx.name,
            plain_port,
            opts.listen.is_unspecified(),
            txt_of(&model, &rx.id, &rx.name, &decoders, tls_port),
        )
        .await
        {
            Ok(a) => Some(a),
            Err(e) => {
                eprintln!(
                    "[luch-recv] cannot announce on the network ({e}); senders must use the address"
                );
                None
            }
        }
    } else {
        None
    };
    #[cfg(not(feature = "desktop"))]
    if opts.announce {
        eprintln!("[luch-recv] built without Avahi (the desktop feature): the program announces this receiver itself");
    }
    Ok(Running {
        receiver: rx,
        plain_port,
        tls_port,
        #[cfg(feature = "desktop")]
        _announced: announced,
        tasks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The link written for a person (PROTOCOL.md 1e): IPv4 first, a stable IPv6 one in brackets, else link-local
    /// without its zone; never a temporary one, a VPN's or loopback.
    #[test]
    fn the_link_names_ipv4_then_a_stable_ipv6_in_brackets() {
        let v6 = own_v6(
            "00000000000000000000000000000001 01 80 10 80       lo\n\
             fe800000000000000000000000000001 02 40 20 80    wlan0\n\
             20010db8000000000000000000000099 02 40 00 01    wlan0\n\
             20010db8000000000000000000000020 02 40 00 00    wlan0\n\
             fd000008000000000000000000000005 03 40 00 00      wg0\n",
        );
        assert_eq!(
            own_link(&v6, 47800).as_deref(),
            Some("luch://connect?host=[2001:db8::20]&port=47800")
        );
        assert_eq!(
            own_link(&v6[..3], 47800).as_deref(),
            Some("luch://connect?host=[fe80::1]&port=47800")
        );
        let mut all = v6.clone();
        all.push(luch_proto::addr::Own {
            ip: [192, 168, 1, 20].into(),
            iface: "wlan0".into(),
            temporary: false,
        });
        assert_eq!(
            own_link(&all, 47800).as_deref(),
            Some("luch://connect?host=192.168.1.20&port=47800")
        );
        assert_eq!(own_link(&v6[..1], 47800), None);
        // What luchd reads back from it.
        let l =
            luch_proto::addr::read_link("luch://connect?host=[2001:db8::20]&port=47800").unwrap();
        assert_eq!(l.host.to_string(), "2001:db8::20");
    }

    #[test]
    fn the_txt_record_names_the_tls_port() {
        let t = txt(
            "abc",
            "Linux Laptop",
            &["video/avc", "video/hevc", "video/av01"],
            47802,
        );
        assert_eq!(
            t,
            vec![
                "v=0",
                "id=abc",
                "name=Linux Laptop",
                "model=Linux",
                "dec=avc,hevc,av1",
                "tls=47802"
            ]
        );
        assert!(!txt("abc", "x", &["video/avc"], 0)
            .iter()
            .any(|e| e.starts_with("tls=")));
    }

    #[test]
    fn the_receiver_id_is_kept_and_an_older_one_moved_over() {
        let base = std::env::temp_dir().join(format!("luch-recv-cfg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(base.join("luch")).unwrap();
        std::fs::write(base.join("luch").join("receiver-id"), "old-id\n").unwrap();
        let dir = base.join("luch-recv");
        assert_eq!(receiver_id(&dir), "old-id");
        std::fs::remove_dir_all(base.join("luch")).unwrap();
        assert_eq!(receiver_id(&dir), "old-id", "kept in its own directory now");
        std::fs::remove_dir_all(base).unwrap();
    }
}
