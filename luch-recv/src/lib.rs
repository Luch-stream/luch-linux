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
    let args = (
        -1i32,
        0i32,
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
    match TcpListener::bind((ip, port)).await {
        Ok(l) => Ok(l),
        Err(_) => TcpListener::bind((ip, 0)).await,
    }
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
    #[cfg(feature = "desktop")]
    let announced = if opts.announce {
        let model = rx.media.about().model;
        match announce(
            &rx.name,
            plain_port,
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
