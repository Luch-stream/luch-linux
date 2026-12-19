//! The car output, experimental: this computer's screen on a car's head unit, luchd standing for the phone in the
//! projection protocol head units speak (the one Android Auto uses), by wire or over the air (docs/car.md). The
//! protocol is linauto's (third_party/linauto).
//!
//! Off until the person turns it on and accepts that it is an experiment and keeps extended records of every
//! connection (car/record.rs) to make more cars work. Then luchd waits for a car three ways at once: over the air
//! (car/wireless.rs: a car paired over Bluetooth that offers its wireless service), by USB through linauto-usbd
//! (car/usb.rs), and for tests over TCP to a head unit (ConnectTcp: linauto's simulator, or a head unit on the
//! network). One car at a time.
//!
//! While the car moves only Luch's car screen is shown (the car's driving status, its speed); the screen only parked.
//! Neither Luch nor linauto is affiliated with Google; "Android Auto" is Google's trademark and named here only to say
//! which head units this is meant for.

pub mod api;
mod ping;
pub mod record;
pub mod session;
mod stream;
pub mod usb;
pub mod video;
pub mod wireless;
pub mod words;
pub mod wpp;

use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{mpsc, Mutex};
use zbus::Connection;

use record::{Record, Stage};
use session::{Ask, Told};

/// What the person chose (car.json in luchd's folder).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    pub enabled: bool,
    /// The warning was read and accepted: experimental, extended records kept.
    pub accepted: bool,
    pub wireless: bool,
    pub usb: bool,
    /// The largest picture and rate asked of a car.
    pub max_width: u32,
    pub max_height: u32,
    pub max_fps: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            enabled: false,
            accepted: false,
            wireless: true,
            usb: true,
            max_width: 1920,
            max_height: 1080,
            max_fps: 30,
        }
    }
}

fn settings_path() -> Option<std::path::PathBuf> {
    crate::config_dir().ok().map(|d| d.join("car.json"))
}

pub fn load() -> Settings {
    settings_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save(s: &Settings) {
    if let Some(p) = settings_path() {
        let _ = std::fs::write(p, serde_json::to_string_pretty(s).unwrap_or_default());
    }
}

/// The phone's certificate the car sees: made once, kept (car/phone.crt, car/phone.key).
fn identity() -> Result<linauto_protocol::tls::TlsConfig, String> {
    let dir = crate::config_dir().map_err(|e| e.to_string())?.join("car");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let (c, k) = (dir.join("phone.crt"), dir.join("phone.key"));
    if let (Ok(cert), Ok(key)) = (std::fs::read(&c), std::fs::read(&k)) {
        return Ok(linauto_protocol::tls::TlsConfig::new(cert, key));
    }
    let id =
        linauto_protocol::identity::create_self_signed("Luch", 3650).map_err(|e| e.to_string())?;
    std::fs::write(&c, &id.cert_pem).map_err(|e| e.to_string())?;
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&k)
            .map_err(|e| e.to_string())?;
        f.write_all(&id.key_pem).map_err(|e| e.to_string())?;
    }
    Ok(linauto_protocol::tls::TlsConfig::new(
        id.cert_pem,
        id.key_pem,
    ))
}

/// The connection that runs now.
struct Running {
    asks: mpsc::UnboundedSender<Ask>,
    transport: &'static str,
    car: String,
    showing: &'static str,
    driving: bool,
    record: Arc<Record>,
}

pub struct Manager {
    pub settings: Mutex<Settings>,
    running: Mutex<Option<Running>>,
    last: Mutex<Option<Value>>,
    /// What the wireless side is doing, in words.
    wireless_state: Mutex<String>,
    playing: Arc<std::sync::Mutex<String>>,
    changed: Box<dyn Fn() + Send + Sync>,
    /// The workers of the transports, stopped when the output is turned off.
    workers: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    sys: Option<Connection>,
    session_bus: Option<Connection>,
}

impl Manager {
    pub fn new(
        sys: Option<Connection>,
        session_bus: Option<Connection>,
        changed: Box<dyn Fn() + Send + Sync>,
    ) -> Arc<Manager> {
        Arc::new(Manager {
            settings: Mutex::new(load()),
            running: Mutex::new(None),
            last: Mutex::new(None),
            wireless_state: Mutex::new(String::new()),
            playing: Arc::new(std::sync::Mutex::new(String::new())),
            changed,
            workers: Mutex::new(Vec::new()),
            sys,
            session_bus,
        })
    }

    pub async fn state(&self) -> Value {
        let s = self.settings.lock().await.clone();
        let r = self.running.lock().await;
        let controllers = usb::controllers();
        json!({
            "enabled": s.enabled,
            "accepted": s.accepted,
            "wireless": s.wireless,
            "usb": s.usb,
            "max": [s.max_width, s.max_height, s.max_fps],
            "state": match (&*r, s.enabled) {
                (Some(_), _) => "connected",
                (None, true) => "waiting",
                (None, false) => "off",
            },
            "transport": r.as_ref().map(|x| x.transport),
            "car": r.as_ref().map(|x| x.car.clone()),
            "showing": r.as_ref().map(|x| x.showing),
            "driving": r.as_ref().map(|x| x.driving),
            "stage": r.as_ref().map(|x| x.record.summary()["stage"].clone()),
            "last": self.last.lock().await.clone(),
            "bluetooth": self.wireless_state.lock().await.clone(),
            "usb_controllers": controllers,
            "usb_service": std::path::Path::new(usb::SOCKET).exists(),
            "records": record::root().map(|p| p.display().to_string()),
        })
    }

    /// Turns the output on (`accept`: the warning was accepted, needed the first time) or changes its ways.
    pub async fn enable(self: &Arc<Self>, accept: bool, options: &Value) -> Result<(), String> {
        {
            let mut s = self.settings.lock().await;
            if accept {
                s.accepted = true;
            }
            if !s.accepted {
                return Err("the car output is experimental: accept its warning first".into());
            }
            if let Some(b) = options["wireless"].as_bool() {
                s.wireless = b;
            }
            if let Some(b) = options["usb"].as_bool() {
                s.usb = b;
            }
            for (k, f) in [("max_width", 0usize), ("max_height", 1), ("max_fps", 2)] {
                if let Some(n) = options[k].as_u64() {
                    let n = n as u32;
                    match f {
                        0 => s.max_width = n.clamp(320, 3840),
                        1 => s.max_height = n.clamp(240, 2160),
                        _ => s.max_fps = n.clamp(10, 60),
                    }
                }
            }
            s.enabled = true;
            save(&s);
        }
        self.start_workers().await;
        (self.changed)();
        Ok(())
    }

    pub async fn disable(&self) {
        {
            let mut s = self.settings.lock().await;
            s.enabled = false;
            save(&s);
        }
        for w in self.workers.lock().await.drain(..) {
            w.abort();
        }
        self.end_session().await;
        if let Some(sys) = &self.sys {
            wireless::unregister(sys).await;
        }
        (self.changed)();
    }

    /// Ends a running session and waits (up to 5 s) until it said goodbye and let the car's network go.
    async fn end_session(&self) {
        if let Some(r) = self.running.lock().await.as_ref() {
            let _ = r.asks.send(Ask::Stop);
        }
        for _ in 0..50 {
            if self.running.lock().await.is_none() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        eprintln!("[luchd] car: the session did not end within 5 s");
    }

    pub async fn ask(&self, a: Ask) -> Result<(), String> {
        match self.running.lock().await.as_ref() {
            Some(r) => r
                .asks
                .send(a)
                .map_err(|_| "the connection ended".to_string()),
            None => Err("no car is connected".into()),
        }
    }

    /// The workers of the ways chosen; the ones before stop.
    pub async fn start_workers(self: &Arc<Self>) {
        let s = self.settings.lock().await.clone();
        let mut w = self.workers.lock().await;
        for old in w.drain(..) {
            old.abort();
        }
        if !s.enabled {
            return;
        }
        // Now playing, for Luch's car screen.
        if let Some(bus) = self.session_bus.clone() {
            let playing = self.playing.clone();
            w.push(tokio::spawn(async move {
                loop {
                    let line = crate::mpris::now(&bus)
                        .await
                        .filter(|(v, _)| v["state"] == "playing")
                        .map(|(v, _)| {
                            [v["artist"].as_str(), v["title"].as_str()]
                                .into_iter()
                                .flatten()
                                .collect::<Vec<_>>()
                                .join(" — ")
                        })
                        .unwrap_or_default();
                    *playing.lock().unwrap() = line;
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }));
        }
        if s.wireless {
            if let Some(sys) = self.sys.clone() {
                let me = self.clone();
                w.push(tokio::spawn(async move { me.wireless_worker(sys).await }));
            } else {
                *self.wireless_state.lock().await = "no system bus: no Bluetooth".into();
            }
        }
        if s.usb {
            let me = self.clone();
            w.push(tokio::spawn(async move { me.usb_worker().await }));
        }
    }

    async fn set_wireless(&self, s: String) {
        let mut g = self.wireless_state.lock().await;
        if *g != s {
            *g = s;
            drop(g);
            (self.changed)();
        }
    }

    async fn wireless_worker(self: Arc<Self>, sys: Connection) {
        // BlueZ may be away (not started yet, restarted): asked again until it takes the profile.
        let mut sockets = loop {
            match wireless::register(&sys).await {
                Ok(rx) => break rx,
                Err(why) => {
                    self.set_wireless(why).await;
                    tokio::time::sleep(Duration::from_secs(30)).await;
                }
            }
        };
        let join = Arc::new(wireless::NmJoin {
            sys: sys.clone(),
            joined: Mutex::new(None),
        });
        // Per car: the handshake to try next (the other one after a failure), and when to try again.
        let mut tries: std::collections::HashMap<String, (wpp::Handshake, tokio::time::Instant)> =
            Default::default();
        loop {
            let cars = wireless::cars(&sys).await;
            match &cars {
                Ok(c) if c.is_empty() => {
                    self.set_wireless("no paired car offers the wireless connection".into())
                        .await
                }
                Ok(c) => {
                    let names: Vec<String> = c
                        .iter()
                        .map(|d| {
                            format!(
                                "{}{}",
                                d.name,
                                if d.connected { "" } else { " (not connected)" }
                            )
                        })
                        .collect();
                    self.set_wireless(format!("cars paired: {}", names.join(", ")))
                        .await;
                }
                Err(e) => self.set_wireless(e.clone()).await,
            }
            let idle = self.running.lock().await.is_none();
            if let (true, Ok(cars)) = (idle, cars) {
                let now = tokio::time::Instant::now();
                if let Some(car) = cars
                    .into_iter()
                    .filter(|d| d.connected)
                    .find(|d| tries.get(&d.path).is_none_or(|t| now >= t.1))
                {
                    let h = tries
                        .get(&car.path)
                        .map(|t| t.0)
                        .unwrap_or_else(|| wpp::Handshake::for_name(&car.name));
                    let rec = Record::new("wireless");
                    rec.note(&format!(
                        "asking the car's head unit over Bluetooth, the {h:?} handshake"
                    ));
                    // A socket left from before (it came after the wait) is not this attempt's.
                    while sockets.try_recv().is_ok() {}
                    let ok = match wireless::connect(&sys, &car.path).await {
                        Err(e) => {
                            rec.note(&format!(
                                "Bluetooth: the car's service did not connect: {e}"
                            ));
                            false
                        }
                        Ok(()) => {
                            match tokio::time::timeout(Duration::from_secs(10), sockets.recv())
                                .await
                            {
                                Ok(Some((_dev, fd))) => {
                                    // Its own task: turning the output off stops the session through Stop and
                                    // waits for it, so this computer always goes back to its own network.
                                    let (me, car, join, rec) =
                                        (self.clone(), car.clone(), join.clone(), rec.clone());
                                    tokio::spawn(async move {
                                        me.wireless_attempt(fd, &car, h, &join, rec).await
                                    })
                                    .await
                                    .unwrap_or(false)
                                }
                                _ => {
                                    rec.note("Bluetooth: no socket from BlueZ");
                                    false
                                }
                            }
                        }
                    };
                    if !ok {
                        rec.finish(&Err(rec.summary()["error"]
                            .as_str()
                            .unwrap_or("failed")
                            .to_string()));
                        *self.last.lock().await = Some(rec.summary());
                    }
                    // Another try in 20 s with the other handshake after a failure; a finished one in a minute.
                    tries.insert(
                        car.path.clone(),
                        (
                            if ok { h } else { h.other() },
                            tokio::time::Instant::now()
                                + Duration::from_secs(if ok { 60 } else { 20 }),
                        ),
                    );
                    (self.changed)();
                }
            }
            // A socket BlueZ handed over unasked (the car connected first) waits for the next round.
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }

    /// One wireless attempt on an RFCOMM socket; true if the session ran.
    async fn wireless_attempt(
        self: Arc<Self>,
        fd: std::os::fd::OwnedFd,
        car: &wireless::CarDevice,
        h: wpp::Handshake,
        join: &Arc<wireless::NmJoin>,
        rec: Arc<Record>,
    ) -> bool {
        let stream = match wireless::stream(fd) {
            Ok(s) => s,
            Err(e) => {
                rec.note(&format!("Bluetooth socket: {e}"));
                return false;
            }
        };
        let note: wpp::Note = {
            let rec = rec.clone();
            Box::new(move |s| rec.note(&s))
        };
        let host = std::fs::read_to_string("/etc/hostname").unwrap_or_default();
        let opts = wpp::Options {
            handshake: h,
            device_serial: crate::car::serial(),
            device_id: crate::car::serial(),
            device_name: format!("Luch {}", host.trim()).trim().to_string(),
            ..Default::default()
        };
        let r = wpp::bootstrap(stream, opts, join.as_ref(), &note).await;
        rec.wireless(wireless::summary(
            car,
            h,
            &r.as_ref().map(|x| x.0.clone()).map_err(|e| e.why.clone()),
        ));
        let (ready, mut link) = match r {
            Ok(x) => x,
            Err(e) => {
                rec.fail(Stage::Transport, &e.why);
                rec.note(&format!(
                    "wireless: {}{}",
                    if e.negotiating {
                        "failed while negotiating (the car may not be ready yet)"
                    } else {
                        "failed after the car gave its network"
                    },
                    if e.no_start_request {
                        "; the head unit waited for the phone to start"
                    } else {
                        ""
                    }
                ));
                if let Some(back) = join.leave().await {
                    rec.note(&format!("Wi-Fi: {back}"));
                }
                return false;
            }
        };
        let tcp = wireless::dial(&ready.ip, ready.port).await;
        let ran = match tcp {
            Ok(s) => {
                let (rd, wr) = s.into_split();
                let me = self.clone();
                let session = me.run_session("wireless", rd, wr, rec.clone());
                tokio::pin!(session);
                tokio::select! {
                    _ = &mut session => {}
                    why = link.hold(&note) => {
                        rec.note(&format!("Bluetooth: {why}"));
                        let _ = self.ask(Ask::Stop).await;
                        session.await;
                    }
                }
                true
            }
            Err(e) => {
                rec.fail(Stage::Transport, &e);
                false
            }
        };
        if let Some(back) = join.leave().await {
            rec.note(&format!("Wi-Fi: {back}"));
        }
        ran
    }

    async fn usb_worker(self: Arc<Self>) {
        let path = std::path::Path::new(usb::SOCKET);
        loop {
            if !path.exists() {
                tokio::time::sleep(Duration::from_secs(10)).await;
                continue;
            }
            let usbd = match usb::Usbd::connect(path).await {
                Ok(u) => u,
                Err(e) => {
                    eprintln!("[luchd] car: USB: {e}");
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    continue;
                }
            };
            if usbd.send(&linauto_ipc::usbd::ToUsbd::Ready(true)).is_err() {
                tokio::time::sleep(Duration::from_secs(10)).await;
                continue;
            }
            eprintln!("[luchd] car: waiting for a car on USB (linauto-usbd)");
            loop {
                match usbd.recv().await {
                    Ok(Some((linauto_ipc::usbd::FromUsbd::Attached(car), fds))) => {
                        let rec = Record::new("usb");
                        rec.note(&format!(
                            "USB accessory: manufacturer {:?} model {:?} description {:?} version {:?}",
                            car.manufacturer, car.model, car.description, car.version
                        ));
                        let mut fds = fds.into_iter();
                        match (fds.next(), fds.next()) {
                            (Some(a), Some(b)) => match usb::usb(a, b) {
                                Ok((rd, wr)) => {
                                    let (me, rec) = (self.clone(), rec.clone());
                                    let _ = tokio::spawn(me.run_session("usb", rd, wr, rec)).await;
                                }
                                Err(e) => rec.fail(Stage::Transport, &e.to_string()),
                            },
                            _ => rec
                                .fail(Stage::Transport, "the accessory came without its endpoints"),
                        }
                        let _ = usbd.send(&linauto_ipc::usbd::ToUsbd::Ended);
                    }
                    Ok(Some((linauto_ipc::usbd::FromUsbd::Denied(why), _))) => {
                        eprintln!("[luchd] car: USB: linauto-usbd refused: {why}");
                        tokio::time::sleep(Duration::from_secs(10)).await;
                        break;
                    }
                    Ok(Some(_)) => {}
                    Ok(None) | Err(_) => break,
                }
            }
        }
    }

    /// A session over TCP to a head unit at `address` (linauto's simulator, a head unit on the network).
    pub async fn connect_tcp(self: &Arc<Self>, address: &str) -> Result<(), String> {
        if !self.settings.lock().await.accepted {
            return Err("the car output is experimental: accept its warning first".into());
        }
        if self.running.lock().await.is_some() {
            return Err("a car is connected already".into());
        }
        let rec = Record::new("tcp");
        let s = match tokio::time::timeout(
            Duration::from_secs(10),
            tokio::net::TcpStream::connect(address),
        )
        .await
        .unwrap_or_else(|_| Err(std::io::Error::other("no answer in 10 s")))
        {
            Ok(s) => s,
            Err(e) => {
                let why = format!("{address}: {e}");
                rec.fail(Stage::Transport, &why);
                rec.finish(&Err(why.clone()));
                return Err(why);
            }
        };
        let _ = s.set_nodelay(true);
        let (rd, wr) = s.into_split();
        let me = self.clone();
        tokio::spawn(async move { me.run_session("tcp", rd, wr, rec).await });
        Ok(())
    }

    async fn run_session<R, W>(
        self: Arc<Self>,
        transport: &'static str,
        rd: R,
        wr: W,
        rec: Arc<Record>,
    ) where
        R: tokio::io::AsyncRead + Unpin,
        W: tokio::io::AsyncWrite + Unpin,
    {
        let tls = match identity() {
            Ok(t) => t,
            Err(e) => {
                rec.fail(Stage::Connected, &format!("the phone's certificate: {e}"));
                rec.finish(&Err(e));
                return;
            }
        };
        let (ask_tx, ask_rx) = mpsc::unbounded_channel();
        let (tell_tx, mut tell_rx) = mpsc::unbounded_channel();
        {
            let mut r = self.running.lock().await;
            if r.is_some() {
                rec.finish(&Err("a car is connected already".into()));
                return;
            }
            *r = Some(Running {
                asks: ask_tx,
                transport,
                car: String::new(),
                showing: "dashboard",
                driving: false,
                record: rec.clone(),
            });
        }
        (self.changed)();
        let s = self.settings.lock().await.clone();
        let setup = session::Setup {
            tls,
            name: "Luch".into(),
            open_screen: open_screen(),
            board: video::Board {
                status: words::status(""),
                hint: words::hint(false),
                playing: String::new(),
            },
            max: (s.max_width, s.max_height, s.max_fps),
            playing: self.playing.clone(),
        };
        let me = self.clone();
        let teller = tokio::spawn(async move {
            while let Some(t) = tell_rx.recv().await {
                if let Some(r) = me.running.lock().await.as_mut() {
                    match t {
                        Told::Car(c) => r.car = c,
                        Told::Showing(s) => r.showing = s,
                        Told::Driving(d) => r.driving = d,
                    }
                }
                (me.changed)();
            }
        });
        let result = session::run(rd, wr, setup, rec.clone(), ask_rx, tell_tx).await;
        teller.abort();
        rec.finish(&result);
        *self.last.lock().await = Some(rec.summary());
        *self.running.lock().await = None;
        (self.changed)();
    }
}

/// This computer's screen through the desktop's portal (the same choice the screen shows on TVs use, kept until
/// revoked), for the car.
fn open_screen() -> session::OpenScreen {
    Arc::new(|| {
        Box::pin(async {
            let cancel = tokio::sync::Notify::new();
            let (sc, sess, fd, node, _size) =
                crate::mirror::portal(ashpd::desktop::screencast::SourceType::MONITOR, &cancel)
                    .await?;
            use std::os::fd::AsRawFd;
            let raw = fd.as_raw_fd();
            struct Keep(
                Option<ashpd::desktop::Session<ashpd::desktop::screencast::Screencast>>,
                #[allow(dead_code)] ashpd::desktop::screencast::Screencast,
                #[allow(dead_code)] std::os::fd::OwnedFd,
            );
            impl Drop for Keep {
                fn drop(&mut self) {
                    if let Some(s) = self.0.take() {
                        tokio::spawn(async move {
                            let _ = s.close().await;
                        });
                    }
                }
            }
            let keep: Box<dyn std::any::Any + Send> = Box::new(Keep(Some(sess), sc, fd));
            Ok((video::Source::Screen { fd: raw, node }, keep))
        })
    })
}

/// A stable id of this computer for the car (its machine id's start), never its name or address.
pub fn serial() -> String {
    let id = std::fs::read_to_string("/etc/machine-id").unwrap_or_default();
    // Hashed with a word of its own: the car cannot tell the machine id from it.
    let d = ring::digest::digest(
        &ring::digest::SHA256,
        format!("luch car {}", id.trim()).as_bytes(),
    );
    let hex: String = d.as_ref()[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!("luch-{hex}")
}
