//! A fake TV with YouTube behind DIAL, and a fake Lounge (`youtube.rs`): an SSDP answer to a unicast M-SEARCH,
//! the DIAL description and app resource, Lounge's pairing, its BrowserChannel bind (the session, the long-poll
//! event stream, the commands, each number taken once and in order, the remote's leave) and a player that answers
//! the commands as a TV's YouTube app does. Everything on 127.0.0.1; nothing goes to the LAN or to YouTube.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    sync::{broadcast, mpsc},
};

pub const SCREEN: &str = "fake-screen-id";
const TOKEN: &str = "fake-lounge-token";
const SID: &str = "fake-sid";
const DURATION: f64 = 300.0;

/// What the fake was asked, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Seen {
    Launch,
    Pair,
    Bind,
    /// A Lounge command: its name and arguments (without `req0_`).
    Command(String, HashMap<String, String>),
    /// A command numbered past the next one expected (`ofs` ahead of the server): BrowserChannel does not run it.
    Lost(String),
    /// The remote left (BrowserChannel's terminate).
    Terminate,
}

#[derive(Default)]
struct Player {
    running: bool,
    video: String,
    pos: f64,
    playing: bool,
    aid: u64,
    /// The number the next command must have: each is taken once, in order.
    next_ofs: u64,
    /// A remote is bound and has not left: the TV's app shows it as connected.
    connected: bool,
    /// Commands are answered this much later (taken first): a reply the sender may give up on.
    ack_delay: std::time::Duration,
    /// The next command request never reaches the server: its connection is dropped unread.
    lose_next: bool,
}

pub struct FakeYouTube {
    pub ssdp_port: u16,
    pub http_port: u16,
    pub seen: mpsc::UnboundedReceiver<Seen>,
    player: Arc<Mutex<Player>>,
    events: broadcast::Sender<String>,
}

impl FakeYouTube {
    pub async fn start() -> FakeYouTube {
        let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_port = http.local_addr().unwrap().port();
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let ssdp_port = udp.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            while let Ok((n, peer)) = udp.recv_from(&mut buf).await {
                let ask = String::from_utf8_lossy(&buf[..n]);
                if !ask.starts_with("M-SEARCH") || !ask.contains("urn:dial-multiscreen-org") {
                    continue;
                }
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nEXT:\r\n\
                     LOCATION: http://127.0.0.1:{http_port}/dd.xml\r\n\
                     ST: urn:dial-multiscreen-org:service:dial:1\r\n\
                     USN: uuid:fake-dial::urn:dial-multiscreen-org:service:dial:1\r\n\r\n"
                );
                let _ = udp.send_to(answer.as_bytes(), peer).await;
            }
        });
        let (seen_tx, seen) = mpsc::unbounded_channel();
        let player = Arc::new(Mutex::new(Player::default()));
        let (events, _) = broadcast::channel(64);
        let (p, ev) = (player.clone(), events.clone());
        tokio::spawn(async move {
            while let Ok((c, _)) = http.accept().await {
                let (p, ev, seen) = (p.clone(), ev.clone(), seen_tx.clone());
                tokio::spawn(serve(c, http_port, p, ev, seen));
            }
        });
        FakeYouTube {
            ssdp_port,
            http_port,
            seen,
            player,
            events,
        }
    }

    /// Points youtube.rs at this fake.
    pub fn endpoints(&self) -> super::youtube::Endpoints {
        super::youtube::Endpoints {
            lounge: format!("http://127.0.0.1:{}", self.http_port),
            group: None,
            ssdp_port: self.ssdp_port,
        }
    }

    /// The TV's own remote pauses, unannounced to the sender but on the event stream.
    pub fn remote_pause(&self, at: f64) {
        let mut p = self.player.lock().unwrap();
        p.playing = false;
        p.pos = at;
        let e = state_change(&p);
        emit(&mut p, &self.events, e);
    }

    /// Whether the TV's YouTube app would list a connected remote now.
    pub fn remote_connected(&self) -> bool {
        self.player.lock().unwrap().connected
    }

    /// The next command request is lost on its way: the sender gets no answer, the server never saw it.
    pub fn lose_next_command(&self) {
        self.player.lock().unwrap().lose_next = true;
    }

    /// Commands are taken at once but answered `d` later.
    pub fn slow_acks(&self, d: std::time::Duration) {
        self.player.lock().unwrap().ack_delay = d;
    }

    pub fn video(&self) -> (String, f64, bool) {
        let p = self.player.lock().unwrap();
        (p.video.clone(), p.pos, p.playing)
    }
}

fn now_playing(p: &Player) -> Value {
    json!(["nowPlaying", {"videoId": p.video, "currentTime": p.pos.to_string(),
        "duration": DURATION.to_string(), "state": if p.playing { "1" } else { "2" }}])
}

fn state_change(p: &Player) -> Value {
    json!(["onStateChange", {"currentTime": p.pos.to_string(), "duration": DURATION.to_string(),
        "state": if p.playing { "1" } else { "2" }}])
}

fn emit(p: &mut Player, events: &broadcast::Sender<String>, e: Value) {
    p.aid += 1;
    let data = json!([[p.aid, e]]).to_string();
    let _ = events.send(format!("{}\n{data}", data.len()));
}

fn form(body: &[u8]) -> HashMap<String, String> {
    reqwest::Url::parse(&format!("http://x/?{}", String::from_utf8_lossy(body)))
        .unwrap()
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

async fn reply(c: &mut TcpStream, status: &str, headers: &str, body: &str) {
    let _ = c
        .write_all(
            format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await;
}

async fn serve(
    mut c: TcpStream,
    port: u16,
    player: Arc<Mutex<Player>>,
    events: broadcast::Sender<String>,
    seen: mpsc::UnboundedSender<Seen>,
) {
    let mut buf = Vec::new();
    let end = loop {
        let mut chunk = [0u8; 8192];
        let Ok(n) = c.read(&mut chunk).await else {
            return;
        };
        if n == 0 {
            return;
        }
        buf.extend(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
    };
    let head = String::from_utf8_lossy(&buf[..end]).to_string();
    let len = head
        .lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .map_or(0, |(_, v)| v.trim().parse().unwrap());
    let mut body = buf[end + 4..].to_vec();
    while body.len() < len {
        let mut chunk = [0u8; 8192];
        match c.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => body.extend(&chunk[..n]),
        }
    }
    let line = head.lines().next().unwrap_or_default().to_string();
    let mut parts = line.split(' ');
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let query = form(query.as_bytes());
    match (method, path) {
        ("GET", "/dd.xml") => {
            let app = format!("Application-URL: http://127.0.0.1:{port}/apps/\r\n");
            reply(&mut c, "200 OK", &app, "<root/>").await
        }
        ("GET", "/apps/YouTube") => {
            let running = player.lock().unwrap().running;
            let (state, extra) = if running {
                (
                    "running",
                    format!("<additionalData><screenId>{SCREEN}</screenId></additionalData>"),
                )
            } else {
                ("stopped", String::new())
            };
            let xml = format!(
                "<?xml version=\"1.0\"?><service xmlns=\"urn:dial-multiscreen-org:schemas:dial\">\
                 <name>YouTube</name><options allowStop=\"true\"/><state>{state}</state>{extra}</service>"
            );
            reply(&mut c, "200 OK", "Content-Type: text/xml\r\n", &xml).await
        }
        ("POST", "/apps/YouTube") => {
            player.lock().unwrap().running = true;
            let _ = seen.send(Seen::Launch);
            let at = format!("Location: http://127.0.0.1:{port}/apps/YouTube/run\r\n");
            reply(&mut c, "201 Created", &at, "").await
        }
        ("POST", "/api/lounge/pairing/get_lounge_token_batch") => {
            if form(&body).get("screen_ids").map(String::as_str) != Some(SCREEN) {
                return reply(&mut c, "400 Bad Request", "", "").await;
            }
            let _ = seen.send(Seen::Pair);
            let screens = json!({"screens": [{"screenId": SCREEN, "loungeToken": TOKEN}]});
            reply(&mut c, "200 OK", "", &screens.to_string()).await
        }
        ("POST", "/api/lounge/bc/bind") if !query.contains_key("SID") => {
            if query.get("loungeIdToken").map(String::as_str) != Some(TOKEN) {
                return reply(&mut c, "401 Unauthorized", "", "").await;
            }
            let _ = seen.send(Seen::Bind);
            let data = json!([[0, ["c", SID, "", 8]], [1, ["S", "fake-gsession"]]]).to_string();
            {
                let mut p = player.lock().unwrap();
                p.aid = p.aid.max(1);
                p.next_ofs = 0;
                p.connected = true;
            }
            reply(&mut c, "200 OK", "", &format!("{}\n{data}\n", data.len())).await
        }
        ("GET", "/api/lounge/bc/bind") if query.get("SID").map(String::as_str) == Some(SID) => {
            // The long poll: headers now, then each event as it happens, until the client goes.
            let mut rx = events.subscribe();
            if c.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n",
            )
            .await
            .is_err()
            {
                return;
            }
            while let Ok(frame) = rx.recv().await {
                // The session ended: the long poll with it.
                if frame.is_empty() || c.write_all(frame.as_bytes()).await.is_err() {
                    return;
                }
            }
        }
        ("POST", "/api/lounge/bc/bind") if query.get("SID").map(String::as_str) == Some(SID) => {
            let f = form(&body);
            if !player.lock().unwrap().connected {
                return reply(&mut c, "400 Unknown SID", "", "").await;
            }
            if std::mem::take(&mut player.lock().unwrap().lose_next) {
                return;
            }
            if f.get("TYPE").map(String::as_str) == Some("terminate") {
                player.lock().unwrap().connected = false;
                let _ = seen.send(Seen::Terminate);
                let _ = events.send(String::new());
                return reply(&mut c, "200 OK", "", "").await;
            }
            let count: u64 = f.get("count").and_then(|v| v.parse().ok()).unwrap_or(0);
            let ofs: u64 = f.get("ofs").and_then(|v| v.parse().ok()).unwrap_or(0);
            let (ack, delay) = {
                let mut p = player.lock().unwrap();
                for i in 0..count {
                    let name = f.get(&format!("req{i}__sc")).cloned().unwrap_or_default();
                    let prefix = format!("req{i}_");
                    let args: HashMap<String, String> = f
                        .iter()
                        .filter_map(|(k, v)| {
                            Some((k.strip_prefix(&prefix)?.to_string(), v.clone()))
                        })
                        .filter(|(k, _)| k != "_sc")
                        .collect();
                    // BrowserChannel: a number already taken is a repeat, one past the next a gap.
                    match (ofs + i).cmp(&p.next_ofs) {
                        std::cmp::Ordering::Less => continue,
                        std::cmp::Ordering::Greater => {
                            let _ = seen.send(Seen::Lost(name));
                            continue;
                        }
                        std::cmp::Ordering::Equal => p.next_ofs += 1,
                    }
                    let _ = seen.send(Seen::Command(name.clone(), args.clone()));
                    let num = |k: &str| args.get(k).and_then(|v| v.parse::<f64>().ok());
                    let e = match name.as_str() {
                        "setPlaylist" => {
                            p.video = args.get("videoId").cloned().unwrap_or_default();
                            p.pos = num("currentTime").unwrap_or(0.0);
                            p.playing = true;
                            Some(now_playing(&p))
                        }
                        "play" | "pause" => {
                            p.playing = name == "play";
                            Some(state_change(&p))
                        }
                        "seekTo" => {
                            p.pos = num("newTime").unwrap_or(p.pos);
                            Some(state_change(&p))
                        }
                        "getNowPlaying" => Some(now_playing(&p)),
                        _ => None,
                    };
                    if let Some(e) = e {
                        emit(&mut p, &events, e);
                    }
                }
                (format!("[{},{},0]", p.aid + 1, p.aid), p.ack_delay)
            };
            tokio::time::sleep(delay).await;
            reply(&mut c, "200 OK", "", &format!("{}\n{ack}\n", ack.len())).await
        }
        _ => reply(&mut c, "404 Not Found", "", "").await,
    }
}
