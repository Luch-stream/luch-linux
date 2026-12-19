//! The wireless start of a car connection: the small exchange over Bluetooth RFCOMM in which the car's head unit tells
//! the phone which Wi-Fi network to join and where its server listens (docs/car.md).
//!
//! The car publishes the RFCOMM service [`UUID`]; the phone (luchd here) connects to it. Every message is
//! `[u16 BE payload length][u16 BE message id][protobuf payload]`. The orders seen in the wild are all taken: a
//! version request first, a bare start request, the credentials before they are asked for. Two orders of answers
//! ([`Handshake`]): built-in head units want the full version answer, the start response and pings; aftermarket
//! adapters want the short one and refuse anything else.
//!
//! The behaviour follows AARE's `WirelessBootstrap` (https://github.com/prototux/AARE, GPL-3.0), which was tried on
//! 78 cars; the message fields are from its protocol definitions.

use std::time::Duration;

use prost::Message;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, Mutex};
use tokio::time::Instant;

/// The RFCOMM service class the head unit publishes over SDP.
pub const UUID: &str = "4de17a00-52cb-11e6-bdf4-0800200c9a66";

pub mod id {
    pub const START_REQUEST: u16 = 1;
    pub const INFO_REQUEST: u16 = 2;
    pub const INFO_RESPONSE: u16 = 3;
    pub const VERSION_REQUEST: u16 = 4;
    pub const VERSION_RESPONSE: u16 = 5;
    pub const CONNECTION_STATUS: u16 = 6;
    pub const START_RESPONSE: u16 = 7;
    pub const PING_REQUEST: u16 = 8;
    pub const PING_RESPONSE: u16 = 9;
    pub const CONNECTION_REJECTION: u16 = 10;

    pub fn name(id: u16) -> String {
        match id {
            START_REQUEST => "WifiStartRequest".into(),
            INFO_REQUEST => "WifiInfoRequest".into(),
            INFO_RESPONSE => "WifiInfoResponse".into(),
            VERSION_REQUEST => "WifiVersionRequest".into(),
            VERSION_RESPONSE => "WifiVersionResponse".into(),
            CONNECTION_STATUS => "WifiConnectionStatus".into(),
            START_RESPONSE => "WifiStartResponse".into(),
            PING_REQUEST => "WifiPingRequest".into(),
            PING_RESPONSE => "WifiPingResponse".into(),
            CONNECTION_REJECTION => "WifiConnectionRejection".into(),
            other => format!("unknown({other})"),
        }
    }
}

/// Status codes of the start response, the connection status and the version response.
pub mod status {
    pub const SUCCESS: i32 = 0;
    pub const WIFI_INCORRECT_CREDENTIALS: i32 = -3;
    pub const PROJECTION_ALREADY_STARTED: i32 = -4;
    pub const WIFI_NOT_YET_STARTED: i32 = -6;
    pub const INVALID_HOST: i32 = -7;
    pub const PHONE_WIFI_DISABLED: i32 = -10;
    pub const WIFI_NETWORK_UNAVAILABLE: i32 = -11;
}

#[derive(Clone, PartialEq, Message)]
pub struct StartRequest {
    #[prost(string, optional, tag = "1")]
    pub ip_address: Option<String>,
    #[prost(uint32, optional, tag = "2")]
    pub port: Option<u32>,
    #[prost(int32, optional, tag = "3")]
    pub reason: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct InfoResponse {
    #[prost(string, optional, tag = "1")]
    pub ssid: Option<String>,
    #[prost(string, optional, tag = "2")]
    pub key: Option<String>,
    #[prost(string, optional, tag = "3")]
    pub bssid: Option<String>,
    #[prost(int32, optional, tag = "4")]
    pub security_mode: Option<i32>,
    #[prost(int32, optional, tag = "5")]
    pub access_point_type: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct CarInfo {
    #[prost(string, optional, tag = "1")]
    pub make: Option<String>,
    #[prost(string, optional, tag = "2")]
    pub model: Option<String>,
    #[prost(string, optional, tag = "3")]
    pub model_year: Option<String>,
    #[prost(string, optional, tag = "4")]
    pub vehicle_id: Option<String>,
    #[prost(string, optional, tag = "5")]
    pub head_unit_make: Option<String>,
    #[prost(string, optional, tag = "6")]
    pub head_unit_model: Option<String>,
    #[prost(string, optional, tag = "7")]
    pub head_unit_software_build: Option<String>,
    #[prost(string, optional, tag = "8")]
    pub head_unit_software_version: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct WppInfo {
    #[prost(string, optional, tag = "1")]
    pub ip_address: Option<String>,
    #[prost(int32, optional, tag = "2")]
    pub port: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct VersionRequest {
    #[prost(int32, optional, tag = "1")]
    pub major: Option<i32>,
    #[prost(int32, optional, tag = "2")]
    pub minor: Option<i32>,
    /// 0 5 GHz only, 1 2.4 GHz only, 2 both, 3 none.
    #[prost(int32, optional, tag = "3")]
    pub supported_wifi_channel_type: Option<i32>,
    #[prost(int32, repeated, packed = "false", tag = "4")]
    pub supported_wifi_channels: Vec<i32>,
    #[prost(message, optional, tag = "5")]
    pub car_info: Option<CarInfo>,
    #[prost(message, optional, tag = "6")]
    pub wpp_info: Option<WppInfo>,
}

#[derive(Clone, PartialEq, Message)]
pub struct DeviceInfo {
    #[prost(string, optional, tag = "1")]
    pub device_id: Option<String>,
    #[prost(string, optional, tag = "2")]
    pub connectivity_lifetime_id: Option<String>,
    #[prost(string, optional, tag = "3")]
    pub device_name: Option<String>,
    #[prost(string, optional, tag = "4")]
    pub bluetooth_address: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct VersionResponse {
    #[prost(int32, optional, tag = "1")]
    pub major: Option<i32>,
    #[prost(int32, optional, tag = "2")]
    pub minor: Option<i32>,
    #[prost(string, optional, tag = "3")]
    pub device_serial: Option<String>,
    #[prost(int32, optional, tag = "4")]
    pub status: Option<i32>,
    #[prost(int32, optional, tag = "5")]
    pub selected_wifi_channel_type: Option<i32>,
    #[prost(message, optional, tag = "6")]
    pub device_info: Option<DeviceInfo>,
}

#[derive(Clone, PartialEq, Message)]
pub struct StartResponse {
    #[prost(string, optional, tag = "1")]
    pub ip_address: Option<String>,
    #[prost(uint32, optional, tag = "2")]
    pub port: Option<u32>,
    #[prost(int32, optional, tag = "3")]
    pub status: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ConnectionStatus {
    #[prost(int32, optional, tag = "1")]
    pub status: Option<i32>,
    #[prost(string, optional, tag = "2")]
    pub error_message: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Ping {
    #[prost(int64, optional, tag = "1")]
    pub timestamp: Option<i64>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ConnectionRejection {
    #[prost(int32, optional, tag = "1")]
    pub reason: Option<i32>,
}

/// One message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub id: u16,
    pub payload: Vec<u8>,
}

impl std::fmt::Display for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({} B)", id::name(self.id), self.payload.len())
    }
}

pub fn encode(id: u16, payload: &[u8]) -> Vec<u8> {
    let len = payload.len().min(u16::MAX as usize) as u16;
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&payload[..len as usize]);
    out
}

/// One frame; None at a clean end between frames.
pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> std::io::Result<Option<Frame>> {
    let mut head = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        let n = r.read(&mut head[got..]).await?;
        if n == 0 {
            return if got == 0 {
                Ok(None)
            } else {
                Err(std::io::ErrorKind::UnexpectedEof.into())
            };
        }
        got += n;
    }
    let len = u16::from_be_bytes([head[0], head[1]]) as usize;
    let id = u16::from_be_bytes([head[2], head[3]]);
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload).await?;
    Ok(Some(Frame { id, payload }))
}

/// Which answers the head unit gets, and in which order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Handshake {
    /// Built-in head units: the version answer with the device's serial and name, credentials asked for at once, the
    /// start response and the connection status once on the network, pings throughout.
    Builtin,
    /// Aftermarket adapters: a status-only version answer (6.1), a start response right after the start request and
    /// only then the info request, the connection status alone once on the network, no pings of ours.
    Adapter,
}

impl Handshake {
    /// Adapters by their usual Bluetooth names; anything else is taken for a car's own head unit.
    pub fn for_name(name: &str) -> Handshake {
        if [
            "Intercooler",
            "AndroidAuto-",
            "AAWireless",
            "Carlinkit",
            "CPC200",
            "Ottocast",
        ]
        .iter()
        .any(|n| name.contains(n))
        {
            Handshake::Adapter
        } else {
            Handshake::Builtin
        }
    }

    pub fn other(self) -> Handshake {
        match self {
            Handshake::Builtin => Handshake::Adapter,
            Handshake::Adapter => Handshake::Builtin,
        }
    }
}

#[derive(Clone)]
pub struct Options {
    pub first_message: Duration,
    pub message: Duration,
    pub info_retry: Duration,
    pub ping_every: Duration,
    /// Between our frames: openauto reads one frame per socket read, a second that arrives with it stays stuck.
    pub frame_gap: Duration,
    pub handshake: Handshake,
    pub device_serial: String,
    pub device_id: String,
    pub device_name: String,
    /// After a version exchange, our own start request if the head unit sent none after this long (0: never).
    pub phone_start_after: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            first_message: Duration::from_secs(12),
            message: Duration::from_secs(15),
            info_retry: Duration::from_secs(3),
            ping_every: Duration::from_secs(1),
            frame_gap: Duration::from_millis(100),
            handshake: Handshake::Builtin,
            device_serial: String::new(),
            device_id: String::new(),
            device_name: "Luch".into(),
            phone_start_after: Duration::ZERO,
        }
    }
}

/// The car's network, as it sent it. Its Display leaves the key out.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    pub ssid: String,
    pub key: String,
    pub bssid: Option<String>,
    pub security_mode: i32,
    pub access_point_type: Option<i32>,
}

impl std::fmt::Display for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "security mode {}, access point type {}, bssid {}, key {}",
            self.security_mode,
            self.access_point_type
                .map(|t| t.to_string())
                .unwrap_or("-".into()),
            if self.bssid.is_some() { "given" } else { "-" },
            if self.key.is_empty() {
                "none".to_string()
            } else {
                format!("{} characters", self.key.chars().count())
            }
        )
    }
}

/// What kind of network a security mode is. Lenient where a mistake is plausible (AARE's table): 4 and 12 take a
/// WPA2 key, 5 is what an aasdk-based head unit may send for WPA2, 0 with a key can only be a PSK network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    Open,
    Wpa2,
    Wpa3,
    Wpa2Wpa3,
    Unsupported,
}

pub fn security(mode: i32, key: &str) -> Security {
    match mode {
        1 => Security::Open,
        4 | 8 | 12 => Security::Wpa2,
        32 => Security::Wpa3,
        40 => Security::Wpa2Wpa3,
        0 | 5 if key.is_empty() => Security::Open,
        0 | 5 => Security::Wpa2,
        _ => Security::Unsupported,
    }
}

/// How joining the car's network went.
pub enum Joined {
    Yes {
        local: Option<String>,
        gateway: Option<String>,
    },
    No {
        status: i32,
        why: String,
    },
}

/// Joins a network; bounded in time by itself (head units wait about 45 s).
pub trait Join: Send + Sync {
    fn join<'a>(
        &'a self,
        c: &'a Credentials,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Joined> + Send + 'a>>;
}

/// The head unit's server and how to reach it, once the phone is on its network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ready {
    pub ip: String,
    pub port: u16,
    pub car: Option<String>,
    pub head_unit: Option<String>,
    pub version: Option<(i32, i32)>,
}

#[derive(Debug)]
pub struct Failed {
    pub why: String,
    /// Before the head unit gave its server and network: trying again later may work.
    pub negotiating: bool,
    /// The head unit answered our version answer and then waited for us.
    pub no_start_request: bool,
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

/// Every step, for the car's log (docs/car.md): what came, what went, what was decided. Never the network's key.
pub type Note = Box<dyn Fn(String) + Send + Sync>;

struct Writer<W> {
    w: Mutex<(W, Option<Instant>)>,
    gap: Duration,
}

impl<W: AsyncWrite + Unpin + Send> Writer<W> {
    async fn send(&self, id: u16, payload: &[u8]) -> std::io::Result<()> {
        let mut g = self.w.lock().await;
        if let Some(last) = g.1 {
            let due = last + self.gap;
            if Instant::now() < due {
                tokio::time::sleep_until(due).await;
            }
        }
        g.0.write_all(&encode(id, payload)).await?;
        g.0.flush().await?;
        g.1 = Some(Instant::now());
        Ok(())
    }
}

fn unquoted(s: &str) -> String {
    if s.len() > 1 && s.starts_with('"') && s.ends_with('"') {
        s[1..s.len() - 1].to_string()
    } else {
        s.to_string()
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Runs the exchange on an RFCOMM stream: returns once the phone is on the car's network and the head unit was told
/// so, with where its server listens. `hold`: the stream is handed back afterwards to be kept open (head units hold it
/// for the whole session and answer pings on it), see [`hold`].
pub async fn bootstrap<S>(
    stream: S,
    opts: Options,
    join: &dyn Join,
    note: &Note,
) -> Result<(Ready, Link<S>), Failed>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut rd, wr) = tokio::io::split(stream);
    let writer = std::sync::Arc::new(Writer {
        w: Mutex::new((wr, None)),
        gap: opts.frame_gap,
    });
    let adapter = opts.handshake == Handshake::Adapter;
    let (tx, mut rx) = mpsc::unbounded_channel::<Result<Frame, String>>();
    // Pings are answered at once, here, even while the network is being joined.
    let reader = {
        let writer = writer.clone();
        tokio::spawn(async move {
            loop {
                match read_frame(&mut rd).await {
                    Ok(Some(f)) if f.id == id::PING_REQUEST => {
                        let _ = writer.send(id::PING_RESPONSE, &f.payload).await;
                    }
                    Ok(Some(f)) => {
                        if tx.send(Ok(f)).is_err() {
                            break;
                        }
                    }
                    Ok(None) => {
                        let _ = tx.send(Err("the head unit closed the Bluetooth link".into()));
                        break;
                    }
                    Err(e) => {
                        let _ = tx.send(Err(format!("the Bluetooth link broke: {e}")));
                        break;
                    }
                }
            }
            rd
        })
    };
    // Every task here ends with the exchange when it fails: none keeps the RFCOMM socket open or pings the car.
    let mut tasks = Tasks(vec![reader.abort_handle()]);
    let fail = |why: String, negotiating: bool, no_start: bool| {
        note(format!("wireless: {why}"));
        Failed {
            why,
            negotiating,
            no_start_request: no_start,
        }
    };
    let send = |id: u16, payload: Vec<u8>| {
        let writer = writer.clone();
        async move {
            note(format!(
                "wireless: -> {} ({} B)",
                id::name(id),
                payload.len()
            ));
            writer.send(id, &payload).await
        }
    };

    // Phase 1: the server and the network, in whatever order they come.
    let mut start: Option<(String, u32, bool)> = None;
    let mut creds: Option<(Credentials, Option<Credentials>)> = None;
    let mut info_asked: Option<Instant> = None;
    let mut heard = false;
    let mut version_answered = false;
    let mut version: Option<(i32, i32)> = None;
    let mut car = None;
    let mut head_unit = None;
    let mut deadline = Instant::now() + opts.first_message;
    let mut phone_start_due: Option<Instant> = None;
    let mut pinger: Option<tokio::task::JoinHandle<()>> = None;
    while start.is_none() || creds.is_none() {
        let info_due = info_asked
            .filter(|_| creds.is_none())
            .map(|t| t + opts.info_retry);
        let wake = [Some(deadline), info_due, phone_start_due]
            .into_iter()
            .flatten()
            .min()
            .unwrap();
        let got = tokio::select! {
            m = rx.recv() => m,
            _ = tokio::time::sleep_until(wake) => {
                let now = Instant::now();
                if now >= deadline {
                    let waiting = if !heard {
                        "the head unit's first message (is a projection already running on it?)"
                    } else if start.is_none() && creds.is_none() {
                        "a WifiStartRequest"
                    } else if start.is_none() {
                        "a WifiStartRequest after the network"
                    } else {
                        "a WifiInfoResponse"
                    };
                    return Err(fail(format!("timed out waiting for {waiting}"), true, start.is_none() && version_answered));
                }
                if info_due.is_some_and(|d| now >= d) {
                    note("wireless: no network yet, asking again".into());
                    let _ = send(id::INFO_REQUEST, Vec::new()).await;
                    info_asked = Some(now);
                }
                if phone_start_due.is_some_and(|d| now >= d) {
                    note("wireless: no WifiStartRequest from the head unit, sending ours".into());
                    phone_start_due = None;
                    let _ = send(id::START_REQUEST, Vec::new()).await;
                }
                continue;
            }
        };
        let frame = match got {
            Some(Ok(f)) => f,
            Some(Err(why)) => return Err(fail(why, true, false)),
            None => return Err(fail("the link ended".into(), true, false)),
        };
        note(format!("wireless: <- {frame}"));
        if !heard {
            heard = true;
        }
        deadline = Instant::now() + opts.message;
        match frame.id {
            id::VERSION_REQUEST => {
                let req = VersionRequest::decode(frame.payload.as_slice()).ok();
                match &req {
                    Some(r) => {
                        version = Some((r.major.unwrap_or(0), r.minor.unwrap_or(0)));
                        if let Some(c) = &r.car_info {
                            let words = |a: &Option<String>, b: &Option<String>| {
                                format!(
                                    "{} {}",
                                    a.as_deref().unwrap_or(""),
                                    b.as_deref().unwrap_or("")
                                )
                                .trim()
                                .to_string()
                            };
                            car = Some(words(&c.make, &c.model)).filter(|s| !s.is_empty());
                            head_unit = Some(words(&c.head_unit_make, &c.head_unit_model))
                                .filter(|s| !s.is_empty());
                        }
                        note(format!(
                            "wireless: head unit WPP {}.{}, car {:?}, head unit {:?}, software {:?}, channel type {:?}, {} channels{}",
                            r.major.unwrap_or(0),
                            r.minor.unwrap_or(0),
                            car,
                            head_unit,
                            r.car_info.as_ref().and_then(|c| c.head_unit_software_version.clone()),
                            r.supported_wifi_channel_type,
                            r.supported_wifi_channels.len(),
                            if r.wpp_info.is_some() { ", offers WPP over TCP (not used)" } else { "" }
                        ));
                    }
                    None => note(format!(
                        "wireless: unparsable WifiVersionRequest ({} B), answering anyway",
                        frame.payload.len()
                    )),
                }
                let answer = if adapter {
                    VersionResponse {
                        major: Some(6),
                        minor: Some(1),
                        status: Some(status::SUCCESS),
                        ..Default::default()
                    }
                } else {
                    VersionResponse {
                        major: Some(req.as_ref().and_then(|r| r.major).unwrap_or(1)),
                        minor: Some(req.as_ref().and_then(|r| r.minor).unwrap_or(0)),
                        device_serial: Some(opts.device_serial.clone()).filter(|s| !s.is_empty()),
                        status: Some(status::SUCCESS),
                        selected_wifi_channel_type: req
                            .as_ref()
                            .and_then(|r| r.supported_wifi_channel_type),
                        device_info: (!opts.device_id.is_empty()).then(|| DeviceInfo {
                            device_id: Some(opts.device_id.clone()),
                            device_name: Some(opts.device_name.clone()),
                            ..Default::default()
                        }),
                    }
                };
                let _ = send(id::VERSION_RESPONSE, answer.encode_to_vec()).await;
                version_answered = true;
                phone_start_due = (start.is_none() && !opts.phone_start_after.is_zero())
                    .then(|| Instant::now() + opts.phone_start_after);
                if !adapter && pinger.is_none() && !opts.ping_every.is_zero() {
                    let writer = writer.clone();
                    let every = opts.ping_every;
                    let p = tokio::spawn(async move {
                        loop {
                            tokio::time::sleep(every).await;
                            let p = Ping {
                                timestamp: Some(now_ms()),
                            };
                            if writer
                                .send(id::PING_REQUEST, &p.encode_to_vec())
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                    });
                    tasks.0.push(p.abort_handle());
                    pinger = Some(p);
                }
            }
            id::START_REQUEST => {
                let Ok(r) = StartRequest::decode(frame.payload.as_slice()) else {
                    return Err(fail("a malformed WifiStartRequest".into(), true, false));
                };
                let port = r.port.unwrap_or(0);
                note(format!(
                    "wireless: head unit's server {}:{port}{}",
                    r.ip_address.as_deref().unwrap_or("?"),
                    r.reason
                        .map(|x| format!(" (reason {x})"))
                        .unwrap_or_default()
                ));
                if port > 65535 {
                    send_status(&send, status::INVALID_HOST).await;
                    return Err(fail(
                        format!("the head unit sent an invalid port {port}"),
                        true,
                        false,
                    ));
                }
                start = Some((r.ip_address.unwrap_or_default(), port, false));
                phone_start_due = None;
                if adapter {
                    let ack = StartResponse {
                        status: Some(status::SUCCESS),
                        ..Default::default()
                    };
                    let _ = send(id::START_RESPONSE, ack.encode_to_vec()).await;
                }
                if creds.is_none() && info_asked.is_none() {
                    let _ = send(id::INFO_REQUEST, Vec::new()).await;
                    info_asked = Some(Instant::now());
                }
            }
            id::START_RESPONSE => {
                let Ok(r) = StartResponse::decode(frame.payload.as_slice()) else {
                    continue;
                };
                match r.status.unwrap_or(0) {
                    status::SUCCESS if start.is_none() => {
                        start = Some((r.ip_address.unwrap_or_default(), r.port.unwrap_or(0), true));
                        if creds.is_none() && info_asked.is_none() {
                            let _ = send(id::INFO_REQUEST, Vec::new()).await;
                            info_asked = Some(Instant::now());
                        }
                    }
                    status::WIFI_NOT_YET_STARTED | status::PROJECTION_ALREADY_STARTED => {
                        phone_start_due = Some(Instant::now() + Duration::from_secs(2));
                    }
                    s => note(format!(
                        "wireless: the head unit answered our start request with {s}"
                    )),
                }
            }
            id::INFO_RESPONSE => {
                let Ok(r) = InfoResponse::decode(frame.payload.as_slice()) else {
                    return Err(fail("a malformed WifiInfoResponse".into(), true, false));
                };
                let bssid = r
                    .bssid
                    .as_deref()
                    .map(str::trim)
                    .filter(|b| {
                        b.len() == 17 && b.split(':').count() == 6 && *b != "00:00:00:00:00:00"
                    })
                    .map(str::to_uppercase);
                let make = |ssid: String, key: String| Credentials {
                    ssid,
                    key,
                    bssid: bssid.clone(),
                    security_mode: r.security_mode.unwrap_or(0),
                    access_point_type: r.access_point_type,
                };
                let (ssid, key) = (
                    r.ssid.clone().unwrap_or_default(),
                    r.key.clone().unwrap_or_default(),
                );
                // Below WPP 4.5 one pair of quotes may wrap both (Android's quoted form); as sent is the fallback.
                let unquote = !version.is_some_and(|(a, b)| a > 4 || (a == 4 && b >= 5));
                let first = if unquote {
                    make(unquoted(&ssid), unquoted(&key))
                } else {
                    make(ssid.clone(), key.clone())
                };
                let fallback = (first.ssid != ssid || first.key != key).then(|| make(ssid, key));
                note(format!("wireless: the car's network: {first}"));
                creds = Some((first, fallback));
            }
            id::CONNECTION_REJECTION => {
                let reason = ConnectionRejection::decode(frame.payload.as_slice())
                    .ok()
                    .and_then(|r| r.reason);
                return Err(fail(
                    format!("the head unit refused the phone (reason {reason:?})"),
                    true,
                    false,
                ));
            }
            _ => note(format!("wireless: ignoring {frame}")),
        }
    }
    let (ip, port, phone_started) = start.unwrap();
    let (creds, fallback) = creds.unwrap();

    // Phase 2: the car's network.
    let invalid = match security(creds.security_mode, &creds.key) {
        _ if creds.ssid.is_empty() => Some("the head unit sent no network name".to_string()),
        Security::Unsupported => Some(format!(
            "unsupported Wi-Fi security mode {}",
            creds.security_mode
        )),
        // Anyone in range could stand for the car on an open network.
        Security::Open => Some("an open network is not joined".to_string()),
        _ => None,
    };
    if let Some(why) = invalid {
        send_status(&send, status::WIFI_INCORRECT_CREDENTIALS).await;
        return Err(fail(why, false, false));
    }
    // Some cars give up on a silent link within about 15 s, and joining can take longer.
    let keepalive = (!adapter && pinger.is_none()).then(|| {
        let writer = writer.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let p = Ping {
                    timestamp: Some(now_ms()),
                };
                if writer
                    .send(id::PING_REQUEST, &p.encode_to_vec())
                    .await
                    .is_err()
                {
                    break;
                }
            }
        })
    });
    if let Some(k) = &keepalive {
        tasks.0.push(k.abort_handle());
    }
    let mut joined = join.join(&creds).await;
    if let (Joined::No { status: s, why }, Some(f)) = (&joined, &fallback) {
        if *s != status::PHONE_WIFI_DISABLED {
            note(format!(
                "wireless: joining without the quotes failed ({why}), trying them as sent"
            ));
            joined = join.join(f).await;
        }
    }
    if let Some(k) = keepalive {
        k.abort();
    }
    let (local, gateway) = match joined {
        Joined::Yes { local, gateway } => {
            note(format!(
                "wireless: on the car's network (address {}, gateway {})",
                if local.is_some() { "given" } else { "?" },
                gateway.as_deref().unwrap_or("?")
            ));
            (local, gateway)
        }
        Joined::No { status: s, why } => {
            send_status(&send, s).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            return Err(fail(
                format!("could not join the car's network: {why}"),
                false,
                false,
            ));
        }
    };
    let ip = Some(ip.trim().to_string())
        .filter(|i| !i.is_empty() && i != "0.0.0.0")
        .or(gateway);
    let Some(ip) = ip else {
        send_status(&send, status::INVALID_HOST).await;
        return Err(fail(
            "the head unit gave no address and the network no gateway".into(),
            false,
            false,
        ));
    };
    // Built-in head units expect the start response, then the status; adapters had theirs already.
    if !adapter && !phone_started {
        let r = StartResponse {
            ip_address: local,
            status: Some(status::SUCCESS),
            ..Default::default()
        };
        let _ = send(id::START_RESPONSE, r.encode_to_vec()).await;
    }
    send_status(&send, status::SUCCESS).await;
    let ready = Ready {
        ip,
        port: port as u16,
        car,
        head_unit,
        version,
    };
    note(format!(
        "wireless: ready, the head unit's server at {}:{}",
        ready.ip, ready.port
    ));
    // The link keeps them from here on.
    tasks.0.clear();
    Ok((
        ready,
        Link {
            rx,
            reader,
            pinger,
            _writer: writer,
        },
    ))
}

async fn send_status<F, Fut>(send: &F, s: i32)
where
    F: Fn(u16, Vec<u8>) -> Fut,
    Fut: std::future::Future<Output = std::io::Result<()>>,
{
    let m = ConnectionStatus {
        status: Some(s),
        error_message: (s == status::PHONE_WIFI_DISABLED)
            .then(|| "Turn on Wi-Fi on the computer to use the wireless connection".to_string()),
    };
    let _ = send(id::CONNECTION_STATUS, m.encode_to_vec()).await;
}

/// The exchange's tasks, stopped when it fails.
struct Tasks(Vec<tokio::task::AbortHandle>);

impl Drop for Tasks {
    fn drop(&mut self) {
        for t in &self.0 {
            t.abort();
        }
    }
}

/// The Bluetooth link after the exchange: kept open while the session runs (pings answered by its reader).
pub struct Link<S> {
    rx: mpsc::UnboundedReceiver<Result<Frame, String>>,
    reader: tokio::task::JoinHandle<tokio::io::ReadHalf<S>>,
    pinger: Option<tokio::task::JoinHandle<()>>,
    _writer: std::sync::Arc<Writer<tokio::io::WriteHalf<S>>>,
}

impl<S> Link<S> {
    /// Until the head unit closes the link; what it sends meanwhile is noted. A new version or start request is the
    /// head unit starting over: returned then.
    pub async fn hold(&mut self, note: &Note) -> String {
        while let Some(m) = self.rx.recv().await {
            match m {
                Ok(f) if matches!(f.id, id::VERSION_REQUEST | id::START_REQUEST) => {
                    return format!("the head unit started its wireless setup over ({f})");
                }
                Ok(f) => note(format!("wireless: during the session <- {f}")),
                Err(why) => return why,
            }
        }
        "the link ended".into()
    }
}

impl<S> Drop for Link<S> {
    fn drop(&mut self) {
        self.reader.abort();
        if let Some(p) = &self.pinger {
            p.abort();
        }
    }
}

#[cfg(test)]
mod tests;
