//! A YouTube link on a TV without Luch. Discover DIAL only on demand; the app, not the
//! sender, fetches the video. Lounge is a private API: keep its credentials in this session
//! and never forward reqwest errors (which may contain the entire request URL).
use super::{ssdp, xml, Ask, Ends, Session};
use reqwest::{Client, RequestBuilder, Response, Url};
use serde_json::{json, Value};
use std::{
    net::IpAddr,
    time::{Duration, Instant},
};
use tokio::{
    sync::{mpsc, oneshot},
    time::{sleep, timeout},
};

const DIAL: &str = "urn:dial-multiscreen-org:service:dial:1";
const ORIGIN: &str = "https://www.youtube.com";
const PAIR: &str = "/api/lounge/pairing/get_lounge_token_batch";
const BIND: &str = "/api/lounge/bc/bind";
const LIMIT: usize = 256 * 1024;
// Together these must fit the extension's 180 s Cast deadline. A slow TV should
// not make a failed discovery take longer, or cause a second setPlaylist.
const SETUP_WAIT: Duration = Duration::from_secs(22);
const PLAYBACK_WAIT: Duration = Duration::from_secs(150);
// Stop's pause and then the leave, inside Session::ask's ten seconds.
const PAUSE_WAIT: Duration = Duration::from_secs(7);
const LEAVE_WAIT: Duration = Duration::from_secs(2);
type Result<T> = std::result::Result<T, &'static str>;

/// Where DIAL is searched for and Lounge is reached. Tests point both at fakes on this machine
/// (`fake_youtube.rs`), so nothing goes out to the LAN or to YouTube.
#[derive(Clone)]
pub(crate) struct Endpoints {
    pub lounge: String,
    /// The SSDP group as well as the TV itself; None: only the TV, by unicast.
    pub group: Option<ssdp::Target>,
    pub ssdp_port: u16,
}

impl Default for Endpoints {
    fn default() -> Self {
        Endpoints {
            lounge: ORIGIN.into(),
            group: Some(ssdp::Target::default()),
            ssdp_port: 1900,
        }
    }
}

#[cfg(test)]
pub(crate) static TEST_ENDPOINTS: std::sync::Mutex<Option<Endpoints>> = std::sync::Mutex::new(None);

fn endpoints() -> Endpoints {
    #[cfg(test)]
    if let Some(e) = TEST_ENDPOINTS.lock().unwrap().clone() {
        return e;
    }
    Endpoints::default()
}

async fn send(request: RequestBuilder) -> Result<Response> {
    let r = request
        .header("Origin", ORIGIN)
        .send()
        .await
        .map_err(|_| "YouTube did not answer")?;
    if !r.status().is_success() {
        return Err("YouTube refused the request");
    }
    Ok(r)
}

async fn body(request: RequestBuilder) -> Result<Vec<u8>> {
    let mut r = send(request.timeout(Duration::from_secs(6))).await?;
    let mut bytes = vec![];
    while let Some(chunk) = r.chunk().await.map_err(|_| "lost the YouTube response")? {
        if bytes.len() + chunk.len() > LIMIT {
            return Err("oversized YouTube response");
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

// Neither SSDP nor the Application-URL header may send us off the selected TV.
fn local(raw: &str, tv: IpAddr) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    // An IPv6 host comes in brackets.
    let host = url.host_str()?;
    let host: IpAddr = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host)
        .parse()
        .ok()?;
    (url.scheme() == "http" && host == tv && url.username().is_empty() && url.password().is_none())
        .then_some(url)
}

async fn location(tv: IpAddr) -> Result<Url> {
    let e = endpoints();
    let sock = match e.group {
        Some(group) => ssdp::discover(group, DIAL, Duration::from_secs(1)).await,
        None => tokio::net::UdpSocket::bind("0.0.0.0:0").await,
    }
    .map_err(|_| "cannot search for DIAL")?;
    // Asked of the TV itself too (UPnP 1.1 unicast M-SEARCH): it answers even where the group's
    // packets are dropped (a Wi-Fi that filters multicast, a route into a VPN).
    let ask = ssdp::m_search(DIAL, 1);
    for _ in 0..2 {
        let _ = sock.send_to(ask.as_bytes(), (tv, e.ssdp_port)).await;
    }
    let mut buf = [0; 4096];
    loop {
        let (n, peer) = sock
            .recv_from(&mut buf)
            .await
            .map_err(|_| "DIAL search failed")?;
        if peer.ip() != tv {
            continue;
        }
        let Some(h) = ssdp::parse(&String::from_utf8_lossy(&buf[..n])) else {
            continue;
        };
        if h.get("st").is_some_and(|s| s.eq_ignore_ascii_case(DIAL)) {
            if let Some(url) = h.get("location").and_then(|u| local(u, tv)) {
                return Ok(url);
            }
        }
    }
}

async fn screen(http: &Client, tv: IpAddr, launch: bool) -> Result<String> {
    let desc = timeout(Duration::from_secs(3), location(tv))
        .await
        .map_err(|_| "this TV did not advertise DIAL for YouTube")??;
    let r = send(http.get(desc)).await?;
    let mut app = r
        .headers()
        .get("application-url")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| local(s, tv))
        .ok_or("no DIAL application URL on this TV")?;
    app.set_path(&format!("{}/YouTube", app.path().trim_end_matches('/')));
    let mut launched = false;
    loop {
        let bytes = body(http.get(app.clone())).await?;
        let data = String::from_utf8_lossy(&bytes);
        if xml::text(&data, "name").as_deref() != Some("YouTube") {
            return Err("no YouTube app on this TV");
        }
        match xml::text(&data, "state").as_deref() {
            Some("running") => {
                if let Some(id) = xml::text(&data, "screenId").filter(|s| !s.is_empty()) {
                    return Ok(id);
                }
            }
            Some("stopped") if launch && !launched => {
                send(
                    http.post(app.clone())
                        .header("Content-Type", "text/plain")
                        .body(""),
                )
                .await?;
                launched = true;
            }
            _ => {}
        }
        sleep(Duration::from_millis(500)).await;
    }
}

// BrowserChannel frames are length-prefixed JSON arrays, possibly split across HTTP chunks.
fn frame(bytes: &mut Vec<u8>) -> Result<Option<Vec<Value>>> {
    const BAD: &str = "invalid YouTube event stream";
    let Some(end) = bytes.iter().position(|b| *b == b'\n') else {
        return if bytes.len() > 8 { Err(BAD) } else { Ok(None) };
    };
    let len = std::str::from_utf8(&bytes[..end])
        .ok()
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|n| *n <= LIMIT)
        .ok_or(BAD)?;
    let next = end + 1 + len;
    if bytes.len() < next {
        return Ok(None);
    }
    let events = serde_json::from_slice(&bytes[end + 1..next]).map_err(|_| BAD)?;
    bytes.drain(..next);
    Ok(Some(events))
}

// BrowserChannel numbers each command (a "map") it sends: `ofs` is the first one's number in a request, and the
// server takes every number once, in order. A request cut short (the 1 s limit on the periodic check, a lost
// reply) may or may not have reached the server. Skipping its number could leave a gap that holds back every later
// command; reusing it could get a later command dropped as a repeat. So such a number is sent again with the next
// command, as a harmless getNowPlaying: a server that had it skips it, one that did not runs it.
const UNSURE_MAX: u64 = 32;

struct Channel {
    http: Client,
    url: Url,
    aid: u64,
    /// Maps the server has acknowledged: the next one's number.
    sent: u64,
    /// Maps after `sent` given out in a request that was cut or failed: sent again first.
    unsure: u64,
    /// The last request's number (the bind's is 1).
    rid: u64,
}

impl Channel {
    async fn connect(http: Client, screen: &str, base: &str) -> Result<Self> {
        let reply = body(
            http.post(format!("{base}{PAIR}"))
                .form(&[("screen_ids", screen)]),
        )
        .await?;
        let data: Value =
            serde_json::from_slice(&reply).map_err(|_| "invalid YouTube pairing response")?;
        let token = data["screens"][0]["loungeToken"]
            .as_str()
            .ok_or("YouTube could not pair with this TV")?;
        let mut url = Url::parse(&format!("{base}{BIND}")).map_err(|_| "no YouTube address")?;
        url.query_pairs_mut().extend_pairs([
            ("device", "REMOTE_CONTROL"),
            ("id", &uuid::Uuid::new_v4().to_string()),
            ("name", "Luch"),
            ("VER", "8"),
            ("v", "2"),
            ("app", "youtube-desktop"),
            ("mdxVersion", "3"),
            ("loungeIdToken", token),
        ]);
        let mut bytes = body(
            http.post(url.clone())
                .query(&[("RID", "1"), ("CVER", "1")])
                .form(&[("count", "0")]),
        )
        .await?;
        let events = frame(&mut bytes)?.ok_or("no YouTube session")?;
        for (tag, key) in [("c", "SID"), ("S", "gsessionid")] {
            let value = events
                .iter()
                .find(|e| e[1][0] == tag)
                .and_then(|e| e[1][1].as_str())
                .ok_or("incomplete YouTube session")?;
            url.query_pairs_mut().append_pair(key, value);
        }
        let aid = events
            .last()
            .and_then(|e| e[0].as_u64())
            .ok_or("no YouTube sequence")?;
        Ok(Self {
            http,
            url,
            aid,
            sent: 0,
            unsure: 0,
            rid: 1,
        })
    }

    async fn command(&mut self, name: &str, args: &[(&str, &str)]) -> Result<()> {
        if self.unsure >= UNSURE_MAX {
            return Err("YouTube stopped acknowledging commands");
        }
        let last = self.unsure;
        let mut fields = vec![
            ("count".to_owned(), (last + 1).to_string()),
            ("ofs".into(), self.sent.to_string()),
        ];
        fields.extend((0..last).map(|i| (format!("req{i}__sc"), "getNowPlaying".to_owned())));
        fields.push((format!("req{last}__sc"), name.to_owned()));
        fields.extend(
            args.iter()
                .map(|(k, v)| (format!("req{last}_{k}"), v.to_string())),
        );
        // Counted as given out before the request goes: if it is cut from here on, nobody knows whether it went.
        self.unsure += 1;
        self.rid += 1;
        body(
            self.http
                .post(self.url.clone())
                .query(&[("RID", self.rid), ("AID", self.aid)])
                .form(&fields),
        )
        .await?;
        self.sent += self.unsure;
        self.unsure = 0;
        Ok(())
    }

    /// Ends the session, as a remote leaving does: the TV's YouTube app no longer lists Luch as connected.
    async fn leave(&mut self) -> Result<()> {
        self.rid += 1;
        body(
            self.http
                .post(self.url.clone())
                .query(&[
                    ("CVER", "1".to_owned()),
                    ("RID", self.rid.to_string()),
                    ("AID", self.aid.to_string()),
                    ("auth_failure_option", "send_error".to_owned()),
                ])
                .form(&[
                    ("ui", ""),
                    ("TYPE", "terminate"),
                    (
                        "clientDisconnectReason",
                        "MDX_SESSION_DISCONNECT_REASON_DISCONNECTED_BY_USER",
                    ),
                ]),
        )
        .await?;
        Ok(())
    }

    async fn listen(&self) -> Result<Response> {
        send(self.http.get(self.url.clone()).query(&[
            ("RID", "rpc"),
            ("CI", "0"),
            ("TYPE", "xmlhttp"),
            ("AID", &self.aid.to_string()),
        ]))
        .await
    }
}

#[derive(Default)]
struct Player {
    matched: bool,
    pos: f64,
    dur: Option<f64>,
    playing_since: Option<Instant>,
}

impl Player {
    fn position(&self) -> f64 {
        self.pos + self.playing_since.map_or(0., |t| t.elapsed().as_secs_f64())
    }

    fn event(&mut self, video: &str, e: &Value) -> Option<&'static str> {
        let data = &e[1];
        match e[0].as_str()? {
            "nowPlaying" if data["videoId"] != video => return self.matched.then_some("replaced"),
            "nowPlaying" => self.matched = true,
            "onStateChange" if self.matched => {}
            "loungeScreenDisconnected" | "stop" => return Some("gone"),
            _ => return None,
        }
        let number = |key: &str| {
            data[key]
                .as_f64()
                .or_else(|| data[key].as_str()?.parse::<f64>().ok())
                .filter(|v| v.is_finite())
        };
        self.dur = number("duration").filter(|d| *d > 0.).or(self.dur);
        let state = match number("state")? as i32 {
            1 => "playing",
            2 => "paused",
            3 | -1 => "loading",
            0 => "ended",
            -1000 => "error",
            _ => return None,
        };
        self.pos = number("currentTime").unwrap_or_else(|| self.position());
        self.playing_since = (state == "playing").then(Instant::now);
        Some(state)
    }

    async fn control(&self, channel: &mut Channel, cmd: &Value) -> Result<()> {
        match cmd["do"].as_str() {
            Some("play") => channel.command("play", &[]).await,
            Some("pause") => channel.command("pause", &[]).await,
            Some("toggle") => {
                channel
                    .command(
                        if self.playing_since.is_some() {
                            "pause"
                        } else {
                            "play"
                        },
                        &[],
                    )
                    .await
            }
            Some("seek" | "skip") => {
                let pos = if cmd["do"] == "seek" {
                    cmd["pos"].as_f64().ok_or("seek needs pos")?
                } else {
                    self.position() + cmd["by"].as_f64().ok_or("skip needs by")?
                };
                channel
                    .command(
                        "seekTo",
                        &[(
                            "newTime",
                            &pos.clamp(0., self.dur.unwrap_or(f64::MAX)).to_string(),
                        )],
                    )
                    .await
            }
            Some("state") => channel.command("getNowPlaying", &[]).await,
            _ => Err("this command is not supported by YouTube"),
        }
    }
}

// A switch can take longer than a control request. Don't open another remote
// while the first one is between sessions waiting for the TV to confirm.
#[derive(Default)]
pub struct Starting(std::sync::Mutex<std::collections::HashSet<IpAddr>>);

pub struct Pending<'a> {
    starting: &'a Starting,
    tv: IpAddr,
}

impl Starting {
    pub fn begin(&self, tv: IpAddr) -> std::result::Result<Pending<'_>, String> {
        if !self.0.lock().unwrap().insert(tv) {
            return Err("YouTube is already starting on this TV".into());
        }
        Ok(Pending { starting: self, tv })
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.starting.0.lock().unwrap().remove(&self.tv);
    }
}

#[derive(Clone)]
pub(super) struct Remote {
    tv: IpAddr,
    take: mpsc::Sender<oneshot::Sender<Playback>>,
}

struct Playback {
    channel: Channel,
    stream: Response,
    bytes: Vec<u8>,
    video: String,
    player: Player,
}

impl Playback {
    // All partial reads live in self: a command can interrupt the wait for the next event.
    async fn update(&mut self, tell: &mut super::Teller) -> Result<&'static str> {
        loop {
            while let Some(events) = frame(&mut self.bytes)? {
                let mut last = None;
                for e in events {
                    let aid = e[0].as_u64().ok_or("invalid YouTube event number")?;
                    if aid <= self.channel.aid {
                        continue;
                    }
                    self.channel.aid = aid;
                    if let Some(state) = self.player.event(&self.video, &e[1]) {
                        if matches!(state, "gone" | "replaced" | "error") {
                            return Ok(state);
                        }
                        // A snapshot corrects even a short seek that Teller would
                        // otherwise suppress. It isn't a command from the sender.
                        if e[1][0] == "nowPlaying" {
                            tell.force = true;
                        }
                        tell.tell(state, self.player.pos, self.player.dur, 1.);
                        if state == "ended" {
                            return Ok(state);
                        }
                        last = Some(state);
                    }
                }
                if let Some(s) = last {
                    return Ok(s);
                }
            }
            match self
                .stream
                .chunk()
                .await
                .map_err(|_| "YouTube event stream disconnected")?
            {
                Some(chunk) => self.bytes.extend_from_slice(&chunk),
                None => {
                    self.bytes.clear();
                    self.stream = self.channel.listen().await?;
                }
            }
        }
    }

    // A successful POST alone can leave just the home screen on the TV.
    async fn confirm(&mut self, paused: bool, tell: &mut super::Teller) -> Result<()> {
        tell.asked();
        timeout(PLAYBACK_WAIT, async {
            loop {
                match self.update(tell).await? {
                    "playing" if paused => self.channel.command("pause", &[]).await?,
                    "paused" if !paused => self.channel.command("play", &[]).await?,
                    "paused" | "playing" => return Ok(()),
                    "loading" => continue,
                    _ => return Err("YouTube did not start this video"),
                }
            }
        })
        .await
        .map_err(|_| "YouTube did not confirm playback in time")?
    }

    // Some TV apps accept "stop" but keep playing after the remote leaves.
    // Pause instead, and don't mistake a successful POST for the TV's answer.
    async fn pause_before_leaving(&mut self, tell: &mut super::Teller) -> Result<()> {
        tell.asked();
        self.channel.command("pause", &[]).await?;
        if tell.last["state"] == "paused" {
            // A second pause need not generate a state change.
            self.channel.command("getNowPlaying", &[]).await?;
        }
        loop {
            match self.update(tell).await? {
                "paused" | "ended" => return Ok(()),
                "playing" | "loading" => continue,
                _ => return Err("YouTube did not confirm the pause"),
            }
        }
    }

    fn follow(self, tv: IpAddr, session: &mut Session, mut ends: Ends) {
        let (take, mut requests) = mpsc::channel(1);
        session.youtube = Some(Remote { tv, take });
        tokio::spawn(async move {
            match self.run(&mut ends, &mut requests).await {
                Ok(reason) => ends.tell.stopped(reason),
                Err(detail) => ends.tell.stopped_because("error", detail),
            }
        });
    }

    async fn run(
        mut self,
        ends: &mut Ends,
        requests: &mut mpsc::Receiver<oneshot::Sender<Playback>>,
    ) -> Result<&'static str> {
        let outcome = self.steer(ends, requests).await;
        match outcome {
            // The next video goes on in this remote: nothing to end.
            Ok(Steered::HandOver(reply)) => {
                let _ = reply.send(self);
                Ok("replaced")
            }
            Ok(Steered::Left(reason, reply)) => {
                // Done before Stop's reply: whoever stopped it sees the TV without Luch's remote.
                self.leave_quietly().await;
                if let Some(reply) = reply {
                    let _ = reply.send(Ok(json!({})));
                }
                Ok(reason)
            }
            Ok(Steered::Failed(detail, reply)) => {
                self.leave_quietly().await;
                let _ = reply.send(Err(detail.into()));
                Err(detail)
            }
            Err(detail) => {
                self.leave_quietly().await;
                Err(detail)
            }
        }
    }

    // Without it the TV's YouTube app lists Luch as a connected remote until Lounge gives up on it.
    async fn leave_quietly(&mut self) {
        if !matches!(timeout(LEAVE_WAIT, self.channel.leave()).await, Ok(Ok(()))) {
            eprintln!("[luchd] YouTube: the TV's remote list may still show Luch for a while");
        }
    }

    async fn steer(
        &mut self,
        ends: &mut Ends,
        requests: &mut mpsc::Receiver<oneshot::Sender<Playback>>,
    ) -> Result<Steered> {
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        let period = Duration::from_secs(10);
        let mut check = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                Some(reply) = requests.recv() => {
                    if reply.is_closed() {
                        continue;
                    }
                    // Transfer the stream, partial frame and sequence counters together,
                    // between commands. Old controls must never reach the next video.
                    ends.asks.close();
                    return Ok(Steered::HandOver(reply));
                }
                a = ends.asks.recv() => {
                    let Some((ask, reply)) = a else { return Ok(Steered::Left("replaced", None)) };
                    let result = match ask {
                        Ask::Leave => return Ok(Steered::Left("replaced", Some(reply))),
                        Ask::Stop => {
                            // Leave time for the leave and the reply inside Session::ask's ten-second limit.
                            let r = timeout(PAUSE_WAIT, self.pause_before_leaving(&mut ends.tell))
                                .await
                                .unwrap_or(Err("YouTube did not confirm the pause in time"));
                            return Ok(match r {
                                Ok(()) => Steered::Left("sender", Some(reply)),
                                Err(e) => Steered::Failed(e, reply),
                            });
                        }
                        Ask::Volume(_) => Err("use the TV remote for YouTube volume"),
                        Ask::Cmd(cmd) => {
                            ends.tell.asked();
                            self.player.control(&mut self.channel, &cmd).await
                        }
                    };
                    let _ = reply.send(result.map(|_| json!({})).map_err(String::from));
                }
                state = self.update(&mut ends.tell) => match state? {
                    "error" => return Err("YouTube could not play this video"),
                    s @ ("gone" | "ended" | "replaced") => return Ok(Steered::Left(s, None)),
                    _ => {}
                },
                _ = check.tick() => {
                    // A change from the TV remote can go unannounced, even on pause.
                    // The answer comes on the event stream. Don't hold up Stop or
                    // tear down a working session over a slow or failed check: a check
                    // cut here is sent again with the next command (Channel::command).
                    let _ = timeout(Duration::from_secs(1), self.channel.command("getNowPlaying", &[])).await;
                }
                _ = tick.tick() => {
                    // Lounge can be silent between changes of state.
                    if self.player.playing_since.is_some() {
                        ends.tell.tell("playing", self.player.position(), self.player.dur, 1.);
                    }
                }
            }
        }
    }
}

/// How a remote's steering ended.
enum Steered {
    /// The next video takes this remote over.
    HandOver(oneshot::Sender<Playback>),
    /// The remote leaves the TV, for this reason; Stop and Leave are answered once it has.
    Left(&'static str, Option<super::Reply>),
    /// Stop could not confirm the pause: the remote leaves all the same, and Stop is told why.
    Failed(&'static str, super::Reply),
}

async fn connect(tv: IpAddr) -> Result<Playback> {
    let http = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(4))
        .read_timeout(PLAYBACK_WAIT)
        .build()
        .map_err(|_| "cannot start the YouTube client")?;
    let screen = screen(&http, tv, true).await?;
    let channel = Channel::connect(http, &screen, &endpoints().lounge).await?;
    // Subscribe before setPlaylist: some TVs miss commands sent before the
    // event stream opens, even though Lounge acknowledges the POST.
    let stream = channel.listen().await?;
    Ok(Playback {
        channel,
        stream,
        bytes: vec![],
        video: String::new(),
        player: Player::default(),
    })
}

async fn start(tv: IpAddr, msg: &Value, previous: Option<Session>) -> Result<Playback> {
    let video = msg["id"].as_str().ok_or("missing video ID")?;
    let start = msg["start"]
        .as_f64()
        .unwrap_or_default()
        .max(0.)
        .to_string();
    let mut playback = match previous
        .as_ref()
        .and_then(|s| s.youtube.as_ref())
        .filter(|r| r.tv == tv)
    {
        Some(remote) => {
            let (tx, rx) = oneshot::channel();
            remote
                .take
                .send(tx)
                .await
                .map_err(|_| "YouTube session ended")?;
            rx.await.map_err(|_| "YouTube session ended")?
        }
        None => connect(tv).await?,
    };
    playback.video = video.into();
    playback.player = Player::default();
    playback
        .channel
        .command(
            "setPlaylist",
            &[("videoId", video), ("currentTime", &start)],
        )
        .await?;
    Ok(playback)
}

pub async fn play(
    tv: IpAddr,
    msg: &Value,
    paused: bool,
    previous: Option<Session>,
) -> std::result::Result<(Session, mpsc::UnboundedReceiver<Value>), String> {
    let (mut session, mut ends, states) = super::session();
    let mut playback = timeout(SETUP_WAIT, start(tv, msg, previous))
        .await
        .map_err(|_| "YouTube setup timed out")??;
    playback.confirm(paused, &mut ends.tell).await?;
    playback.follow(tv, &mut session, ends);
    Ok((session, states))
}

#[cfg(test)]
mod tests {
    use super::*;

    // With YouTube already playing on the TV. No launch, selection or change to playback.
    #[tokio::test]
    #[ignore = "needs LUCH_DIAL_TV and a running YouTube player"]
    async fn live_now_playing() {
        let tv = std::env::var("LUCH_DIAL_TV").unwrap().parse().unwrap();
        timeout(SETUP_WAIT + PLAYBACK_WAIT, async {
            let http = Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap();
            let id = screen(&http, tv, false).await.unwrap();
            let mut channel = Channel::connect(http, &id, ORIGIN).await.unwrap();
            let mut stream = channel.listen().await.unwrap();
            channel.command("getNowPlaying", &[]).await.unwrap();
            let mut bytes = vec![];
            while let Some(chunk) = stream.chunk().await.ok().flatten() {
                bytes.extend_from_slice(&chunk);
                while let Some(events) = frame(&mut bytes).unwrap() {
                    for e in events {
                        if e[1][0] == "nowPlaying" {
                            let video = e[1][1]["videoId"].as_str().unwrap();
                            assert!(!video.is_empty());
                            let mut player = Player::default();
                            assert!(matches!(
                                player.event(video, &e[1]),
                                Some("playing" | "paused")
                            ));
                            return;
                        }
                    }
                }
            }
            panic!("no YouTube player state");
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn switching_videos_keeps_the_remote_but_not_the_old_timeline() {
        use futures_util::StreamExt;

        let (port, mut requests) =
            crate::report_send::tests::fake_server(vec![(200, "8\n[1,6,0]\n")]).await;
        let (tx, rx) = tokio::sync::oneshot::channel::<String>();
        let events =
            futures_util::stream::once(async { Ok::<_, std::io::Error>(rx.await.unwrap()) })
                .chain(futures_util::stream::pending());
        let stream =
            tokio_tungstenite::tungstenite::http::Response::new(reqwest::Body::wrap_stream(events));
        let tv = "127.0.0.1".parse().unwrap();
        let playback = Playback {
            channel: Channel {
                http: Client::builder().no_proxy().build().unwrap(),
                url: format!("http://127.0.0.1:{port}/bind?SID=fake")
                    .parse()
                    .unwrap(),
                aid: 5,
                sent: 2,
                unsure: 0,
                rid: 3,
            },
            stream: stream.into(),
            video: "first".into(),
            player: Player {
                matched: true,
                pos: 71.,
                dur: Some(300.),
                ..Player::default()
            },
            bytes: vec![],
        };
        let (mut previous, ends, _states) = super::super::session();
        playback.follow(tv, &mut previous, ends);
        let reply = async {
            let request = requests.recv().await.unwrap();
            assert!(request.line.starts_with("POST /bind?SID=fake&RID=4&AID=5 "));
            assert_eq!(
                request.body,
                b"count=1&ofs=2&req0__sc=setPlaylist&req0_videoId=second&req0_currentTime=7"
            );
            let data = json!([
                [6, ["onStateChange", {"state":"1","currentTime":"72","duration":"300"}]],
                [7, ["nowPlaying", {"videoId":"second","state":"1","currentTime":"7"}]]
            ])
            .to_string();
            tx.send(format!("{}\n{data}", data.len())).unwrap();
        };
        let msg = json!({"id":"second","start":7});
        let (result, ()) = tokio::join!(play(tv, &msg, false, Some(previous.clone())), reply);
        let (next, mut states) = result.unwrap();
        assert!(previous.ended());
        assert_eq!(states.recv().await.unwrap()["pos"], 7.);
        assert_eq!(next.state()["pos"], 7.);
        assert!(next.state()["dur"].is_null());
        next.ask(Ask::Leave).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_missed_remote_pause_and_seek_are_picked_up_even_while_paused() {
        let (port, mut requests) = crate::report_send::tests::fake_server(vec![
            (200, "8\n[1,6,0]\n"),
            (200, "8\n[1,7,0]\n"),
        ])
        .await;
        let (tx, rx) = mpsc::unbounded_channel::<String>();
        let events = futures_util::stream::unfold(rx, |mut rx| async move {
            let frame = rx.recv().await?;
            Some((Ok::<_, std::io::Error>(frame), rx))
        });
        let stream =
            tokio_tungstenite::tungstenite::http::Response::new(reqwest::Body::wrap_stream(events));
        let playback = Playback {
            channel: Channel {
                http: Client::builder().no_proxy().build().unwrap(),
                url: format!("http://127.0.0.1:{port}/bind").parse().unwrap(),
                aid: 5,
                sent: 1,
                unsure: 0,
                rid: 2,
            },
            stream: stream.into(),
            video: "wanted".into(),
            player: Player {
                matched: true,
                playing_since: Some(Instant::now()),
                ..Player::default()
            },
            bytes: vec![],
        };
        let (mut session, ends, mut states) = super::super::session();
        playback.follow("127.0.0.1".parse().unwrap(), &mut session, ends);
        tokio::task::yield_now().await;
        for (aid, pos) in [(6, 42), (7, 43)] {
            tokio::time::advance(Duration::from_secs(10)).await;
            // Keep the HTTP exchange on real time.
            tokio::time::resume();
            timeout(Duration::from_secs(2), async {
                let request = requests.recv().await.unwrap();
                assert_eq!(request.body, format!("count=1&ofs={}&req0__sc=getNowPlaying", aid - 5).as_bytes());
                let data = json!([[aid, ["nowPlaying", {"videoId":"wanted","state":"2","currentTime":pos}]]]).to_string();
                tx.send(format!("{}\n{data}", data.len())).unwrap();
                loop {
                    let state = states.recv().await.unwrap();
                    if state["state"] == "paused" {
                        assert_eq!(state["pos"], pos as f64);
                        assert_eq!(state["by"], "receiver");
                        break;
                    }
                }
            }).await.unwrap();
            tokio::time::pause();
        }
        session.ask(Ask::Leave).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn late_playback_keeps_the_controls() {
        // Lounge can accept setPlaylist long before the TV reports the new video.
        let events = futures_util::stream::once(async {
            sleep(Duration::from_secs(120)).await;
            Ok::<_, std::io::Error>("72\n[[6,[\"nowPlaying\",{\"videoId\":\"wanted\",\"state\":\"1\",\"currentTime\":\"11\"}]]]")
        });
        let stream =
            tokio_tungstenite::tungstenite::http::Response::new(reqwest::Body::wrap_stream(events));
        let mut playback = Playback {
            channel: Channel {
                http: Client::new(),
                url: "http://127.0.0.1/bind".parse().unwrap(),
                aid: 5,
                sent: 1,
                unsure: 0,
                rid: 2,
            },
            stream: stream.into(),
            player: Player::default(),
            video: "wanted".into(),
            bytes: vec![],
        };
        let (session, mut ends, _states) = super::super::session();
        playback.confirm(false, &mut ends.tell).await.unwrap();
        assert_eq!(session.state()["state"], "playing");
        assert_eq!(session.state()["pos"], 11.);
        assert_eq!(playback.channel.sent, 1);
    }

    #[tokio::test]
    async fn seek_and_read_the_tvs_reply() {
        let (port, mut requests) = crate::report_send::tests::fake_server(vec![
            (200, "8\n[1,5,0]\n"),
            (200, "72\n[[6,[\"nowPlaying\",{\"videoId\":\"wanted\",\"state\":\"2\",\"currentTime\":\"11\"}]]]"),
        ]).await;
        let mut channel = Channel {
            http: Client::builder().no_proxy().build().unwrap(),
            url: format!("http://127.0.0.1:{port}/bind").parse().unwrap(),
            aid: 5,
            sent: 0,
            unsure: 0,
            rid: 1,
        };
        let player = Player::default();
        player
            .control(&mut channel, &json!({"do":"seek", "pos":11}))
            .await
            .unwrap();
        let request = requests.recv().await.unwrap();
        assert!(request.line.starts_with("POST /bind?RID=2&AID=5 "));
        assert_eq!(
            request.body,
            b"count=1&ofs=0&req0__sc=seekTo&req0_newTime=11"
        );
        let mut playback = Playback {
            stream: channel.listen().await.unwrap(),
            channel,
            player,
            video: "wanted".into(),
            bytes: vec![],
        };
        let (session, mut ends, _states) = super::super::session();
        assert_eq!(playback.update(&mut ends.tell).await.unwrap(), "paused");
        assert_eq!(session.state()["pos"], 11.);
        assert_eq!(playback.channel.aid, 6);
    }

    #[tokio::test]
    async fn stop_pauses_the_tv_before_leaving() {
        let (port, mut requests) = crate::report_send::tests::fake_server(vec![
            (200, "72\n[[6,[\"nowPlaying\",{\"videoId\":\"wanted\",\"state\":\"2\",\"currentTime\":\"11\"}]]]"),
            (200, "8\n[1,6,0]\n"),
        ]).await;
        let channel = Channel {
            http: Client::builder().no_proxy().build().unwrap(),
            url: format!("http://127.0.0.1:{port}/bind").parse().unwrap(),
            aid: 5,
            sent: 0,
            unsure: 0,
            rid: 1,
        };
        let mut playback = Playback {
            stream: channel.listen().await.unwrap(),
            channel,
            player: Player::default(),
            video: "wanted".into(),
            bytes: vec![],
        };
        requests.recv().await.unwrap();
        let (session, mut ends, _states) = super::super::session();
        playback.pause_before_leaving(&mut ends.tell).await.unwrap();
        assert_eq!(
            requests.recv().await.unwrap().body,
            b"count=1&ofs=0&req0__sc=pause"
        );
        assert_eq!(session.state()["state"], "paused");
    }

    // Against the fake Lounge, which takes each command's number once and in order, as BrowserChannel does.
    async fn fake_channel() -> (super::super::fake_youtube::FakeYouTube, Channel) {
        use super::super::fake_youtube::{FakeYouTube, Seen, SCREEN};
        let mut yt = FakeYouTube::start().await;
        let http = Client::builder().no_proxy().build().unwrap();
        let base = yt.endpoints().lounge;
        let mut channel = Channel::connect(http, SCREEN, &base).await.unwrap();
        channel
            .command(
                "setPlaylist",
                &[("videoId", "wanted"), ("currentTime", "0")],
            )
            .await
            .unwrap();
        assert_eq!(yt.seen.recv().await, Some(Seen::Pair));
        assert_eq!(yt.seen.recv().await, Some(Seen::Bind));
        assert!(matches!(yt.seen.recv().await, Some(Seen::Command(n, _)) if n == "setPlaylist"));
        (yt, channel)
    }

    fn commands(yt: &mut super::super::fake_youtube::FakeYouTube) -> Vec<String> {
        use super::super::fake_youtube::Seen;
        let mut out = vec![];
        while let Ok(s) = yt.seen.try_recv() {
            out.push(match s {
                Seen::Command(n, _) => n,
                Seen::Lost(n) => format!("lost {n}"),
                other => format!("{other:?}"),
            });
        }
        out
    }

    #[tokio::test]
    async fn a_check_lost_on_its_way_does_not_lose_the_next_command() {
        let (mut yt, mut channel) = fake_channel().await;
        // The periodic check never reached the server (as one cut before it went).
        yt.lose_next_command();
        assert!(channel.command("getNowPlaying", &[]).await.is_err());
        assert!(commands(&mut yt).is_empty());
        channel.command("pause", &[]).await.unwrap();
        assert_eq!(commands(&mut yt), ["getNowPlaying", "pause"]);
        assert!(!yt.video().2, "the pause was lost");
        channel.command("play", &[]).await.unwrap();
        assert_eq!(commands(&mut yt), ["play"]);
        assert!(yt.video().2);
    }

    #[tokio::test]
    async fn a_check_cut_by_its_time_limit_does_not_lose_the_next_command() {
        let (mut yt, mut channel) = fake_channel().await;
        // As the periodic check is cut: whether its request went out or not, the next command is taken.
        let cut = timeout(Duration::ZERO, channel.command("getNowPlaying", &[])).await;
        assert!(cut.is_err());
        channel.command("pause", &[]).await.unwrap();
        assert_eq!(commands(&mut yt), ["getNowPlaying", "pause"]);
        assert!(!yt.video().2, "the pause was lost");
    }

    #[tokio::test]
    async fn a_check_whose_reply_was_cut_does_not_lose_the_next_command() {
        let (mut yt, mut channel) = fake_channel().await;
        // Taken by the server, its acknowledgment given up on.
        yt.slow_acks(Duration::from_millis(1500));
        let cut = timeout(
            Duration::from_millis(300),
            channel.command("getNowPlaying", &[]),
        )
        .await;
        assert!(cut.is_err());
        yt.slow_acks(Duration::ZERO);
        sleep(Duration::from_millis(100)).await;
        assert_eq!(commands(&mut yt), ["getNowPlaying"]);
        channel.command("pause", &[]).await.unwrap();
        // Its number is not run twice, and the pause is not taken for a repeat.
        assert_eq!(commands(&mut yt), ["pause"]);
        assert!(!yt.video().2, "the pause was lost");
    }

    #[tokio::test]
    async fn a_session_that_ends_leaves_the_tvs_remote_list() {
        use super::super::fake_youtube::Seen;
        let (mut yt, channel) = fake_channel().await;
        assert!(yt.remote_connected());
        let stream = channel.listen().await.unwrap();
        let mut playback = Playback {
            stream,
            channel,
            player: Player::default(),
            video: "wanted".into(),
            bytes: vec![],
        };
        playback.leave_quietly().await;
        assert_eq!(yt.seen.recv().await, Some(Seen::Terminate));
        assert!(!yt.remote_connected());
        // And the event stream ends with it.
        while let Ok(Some(_)) = playback.stream.chunk().await {}
    }

    #[test]
    fn dial_urls_stay_on_the_tv() {
        let tv: IpAddr = "192.168.1.20".parse().unwrap();
        assert!(local("http://192.168.1.20:8008/ssdp/device-desc.xml", tv).is_some());
        for bad in [
            "http://192.168.1.21:8008/apps/",
            "https://192.168.1.20/apps/",
            "http://user:pw@192.168.1.20/apps/",
            "http://tv.local:8008/apps/",
            "file:///etc/passwd",
        ] {
            assert!(local(bad, tv).is_none(), "{bad}");
        }
        let v6: IpAddr = "fe80::1".parse().unwrap();
        assert!(local("http://[fe80::1]:8008/apps/", v6).is_some());
        assert!(local("http://[fe80::2]:8008/apps/", v6).is_none());
    }

    #[test]
    fn fragmented_and_coalesced_events() {
        let mut bytes = b"15\n[[6,[\"no".to_vec();
        assert!(frame(&mut bytes).unwrap().is_none());
        bytes.extend_from_slice(b"op\"]]]\n15\n[[7,\n[\"noop\"]]]");
        assert_eq!(frame(&mut bytes).unwrap().unwrap()[0][0], 6);
        assert_eq!(frame(&mut bytes).unwrap().unwrap()[0][0], 7);
        assert!(frame(&mut bytes).unwrap().is_none());
        assert!(frame(&mut b"99999999\n".to_vec()).is_err());
    }

    #[test]
    fn only_the_requested_video_can_take_control() {
        let mut player = Player::default();
        assert_eq!(
            player.event("wanted", &json!(["onStateChange", {"state":"1"}])),
            None
        );
        assert_eq!(
            player.event(
                "wanted",
                &json!(["nowPlaying", {"videoId":"old","state":"1"}])
            ),
            None
        );
        assert_eq!(player.event("wanted", &json!(["nowPlaying", {"videoId":"wanted","state":"1","duration":"42","currentTime":"5.1"}])), Some("playing"));
        assert_eq!(
            player.event(
                "wanted",
                &json!(["onStateChange", {"state":"2","currentTime":"11"}])
            ),
            Some("paused")
        );
        assert_eq!((player.pos, player.dur), (11., Some(42.)));
        assert_eq!(
            player.event("wanted", &json!(["nowPlaying", {"videoId":"another"}])),
            Some("replaced")
        );
    }
}
