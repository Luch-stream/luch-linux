//! The browser's way (`via: browser`, browser-extension/README.md, "The host's messages"): links the browser fetches
//! itself, so its proxy or VPN extension, its cookies and its certificates apply. luchd relays such a link as any
//! other (cast.rs), but asks this gateway on the loopback instead of the origin; each of its requests becomes a
//! `fetch` to the extension over the native port, and the extension's `head`, `body` and `end` its answer. The gateway
//! lives in `luchctl native-host`, the process the browser started, and goes with it.
//!
//! A request is `GET /<secret>/<the link, percent-encoded>` with the TV's Range; the answer carries the origin's
//! status and headers, where the link ended up after redirects (`X-Luch-URL`), and closes the connection at its end.

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

/// How much the extension may send ahead: it starts with two of these and gets one more for each passed on.
pub const WINDOW: usize = 4 * 1024 * 1024;
/// The headers of the browser's answer that go on, as the relay passes them to the TV.
const PASSED: [&str; 6] = [
    "content-type",
    "content-length",
    "content-range",
    "accept-ranges",
    "last-modified",
    "etag",
];

#[derive(Debug)]
enum Event {
    Head {
        status: u16,
        url: Option<String>,
        headers: serde_json::Map<String, Value>,
    },
    Body(String),
    End,
    Fail,
}

type SendFn = Box<dyn Fn(Value) + Send + Sync>;

pub struct Gateway {
    secret: String,
    port: u16,
    send: SendFn,
    fetches: Mutex<HashMap<u64, mpsc::UnboundedSender<Event>>>,
    next: AtomicU64,
    closed: AtomicBool,
    accept: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// How long the browser has to answer a request with its head.
    head_timeout: Duration,
}

impl Gateway {
    /// Listens on a free loopback port; `send` passes a message to the extension (a native messaging frame).
    pub async fn start(send: impl Fn(Value) + Send + Sync + 'static) -> io::Result<Arc<Gateway>> {
        Self::start_with(Box::new(send), Duration::from_secs(30)).await
    }

    async fn start_with(send: SendFn, head_timeout: Duration) -> io::Result<Arc<Gateway>> {
        let l = TcpListener::bind(("127.0.0.1", 0)).await?;
        let mut secret = [0u8; 16];
        getrandom(&mut secret)?;
        let g = Arc::new(Gateway {
            secret: secret.iter().map(|b| format!("{b:02x}")).collect(),
            port: l.local_addr()?.port(),
            send,
            fetches: Mutex::default(),
            next: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            accept: Mutex::default(),
            head_timeout,
        });
        let me = Arc::downgrade(&g);
        let task = tokio::spawn(async move {
            while let Ok((sock, _)) = l.accept().await {
                let Some(g) = me.upgrade() else { return };
                tokio::spawn(async move {
                    let _ = g.serve(sock).await;
                });
            }
        });
        *g.accept.lock().unwrap() = Some(task);
        Ok(g)
    }

    /// What luchd is given as the cast's `through`: the gateway's address and secret, ending in "/".
    pub fn prefix(&self) -> String {
        format!("http://127.0.0.1:{}/{}/", self.port, self.secret)
    }

    /// One message of the extension's about a fetch: `head`, `body`, `end` or `fail`.
    pub fn take(&self, m: &Value) {
        let Some(id) = m["id"].as_u64() else { return };
        let ev = match m["t"].as_str().unwrap_or("") {
            "head" => Event::Head {
                status: m["status"].as_u64().unwrap_or(502) as u16,
                url: m["url"].as_str().map(String::from),
                headers: m["headers"].as_object().cloned().unwrap_or_default(),
            },
            "body" => Event::Body(m["data"].as_str().unwrap_or("").to_string()),
            "end" => Event::End,
            "fail" => Event::Fail,
            _ => return,
        };
        if let Some(tx) = self.fetches.lock().unwrap().get(&id) {
            let _ = tx.send(ev);
        }
    }

    /// The extension went (its port closed): every fetch fails at once, and nothing more is served.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        for (_, tx) in self.fetches.lock().unwrap().drain() {
            let _ = tx.send(Event::Fail);
        }
        if let Some(t) = self.accept.lock().unwrap().take() {
            t.abort();
        }
    }

    #[cfg(test)]
    fn pending(&self) -> usize {
        self.fetches.lock().unwrap().len()
    }

    async fn serve(&self, sock: TcpStream) -> io::Result<()> {
        let (rd, mut wr) = sock.into_split();
        let mut rd = BufReader::new(rd);
        let mut first = String::new();
        rd.read_line(&mut first).await?;
        let (mut range, mut referer) = (None, None);
        let mut total = first.len();
        loop {
            let mut line = String::new();
            let n = rd.read_line(&mut line).await?;
            total += n;
            if n == 0 || total > 16 * 1024 {
                return Ok(());
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                match k.trim().to_ascii_lowercase().as_str() {
                    "range" => range = Some(v.trim().to_string()),
                    "referer" => referer = Some(v.trim().to_string()),
                    _ => {}
                }
            }
        }
        let mut parts = first.split_whitespace();
        let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let mine = format!("/{}/", self.secret);
        let url = path.strip_prefix(&mine).and_then(decode);
        let Some(url) = url.filter(|u| u.starts_with("http://") || u.starts_with("https://"))
        else {
            return respond(&mut wr, 404, "Not Found").await;
        };
        if method != "GET" && method != "HEAD" {
            return respond(&mut wr, 405, "Method Not Allowed").await;
        }
        let (tx, mut rx) = mpsc::unbounded_channel();
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        {
            let mut all = self.fetches.lock().unwrap();
            if self.closed.load(Ordering::SeqCst) {
                drop(all);
                return respond(&mut wr, 502, "Bad Gateway").await;
            }
            all.insert(id, tx);
        }
        let r = self
            .pass_on(&mut wr, &mut rx, id, &url, method, range, referer)
            .await;
        self.fetches.lock().unwrap().remove(&id);
        r
    }

    #[allow(clippy::too_many_arguments)]
    async fn pass_on(
        &self,
        wr: &mut tokio::net::tcp::OwnedWriteHalf,
        rx: &mut mpsc::UnboundedReceiver<Event>,
        id: u64,
        url: &str,
        method: &str,
        range: Option<String>,
        referer: Option<String>,
    ) -> io::Result<()> {
        let mut ask = json!({"t": "fetch", "id": id, "url": url, "method": method});
        if let Some(r) = range {
            ask["range"] = json!(r);
        }
        if let Some(r) = referer.filter(|r| r.starts_with("http")) {
            ask["referer"] = json!(r);
        }
        (self.send)(ask);
        let cancel = || (self.send)(json!({"t": "cancel", "id": id}));
        let first = match tokio::time::timeout(self.head_timeout, rx.recv()).await {
            Ok(Some(e)) => e,
            Ok(None) => return respond(wr, 502, "Bad Gateway").await,
            Err(_) => {
                cancel();
                return respond(wr, 504, "Gateway Timeout").await;
            }
        };
        let Event::Head {
            status,
            url: last,
            headers,
        } = first
        else {
            return respond(wr, 502, "Bad Gateway").await;
        };
        let clean = |v: &str| !v.contains(['\r', '\n']);
        let mut head = format!(
            "HTTP/1.1 {status} {}\r\n",
            if status < 400 { "OK" } else { "Error" }
        );
        for k in PASSED {
            if let Some(v) = headers.get(k).and_then(Value::as_str).filter(|v| clean(v)) {
                head.push_str(&format!("{k}: {v}\r\n"));
            }
        }
        if let Some(u) = last.filter(|u| clean(u)) {
            head.push_str(&format!("X-Luch-URL: {u}\r\n"));
        }
        head.push_str("Connection: close\r\n\r\n");
        if wr.write_all(head.as_bytes()).await.is_err() {
            cancel();
            return Ok(());
        }
        let mut passed = 0usize;
        loop {
            let ev = match tokio::time::timeout(Duration::from_secs(120), rx.recv()).await {
                Ok(Some(e)) => e,
                Ok(None) => return Ok(()),
                Err(_) => {
                    cancel();
                    return Ok(());
                }
            };
            match ev {
                Event::Body(b64) => {
                    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) else {
                        cancel();
                        return Ok(());
                    };
                    if wr.write_all(&bytes).await.is_err() {
                        cancel(); // the TV let go
                        return Ok(());
                    }
                    let before = passed / WINDOW;
                    passed += bytes.len();
                    for _ in before..passed / WINDOW {
                        (self.send)(json!({"t": "more", "id": id}));
                    }
                }
                // At the end the connection closes; after a failure, short of its length, which the relay sees.
                Event::End | Event::Fail | Event::Head { .. } => return Ok(()),
            }
        }
    }
}

async fn respond(
    wr: &mut tokio::net::tcp::OwnedWriteHalf,
    code: u16,
    reason: &str,
) -> io::Result<()> {
    let head =
        format!("HTTP/1.1 {code} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    wr.write_all(head.as_bytes()).await
}

/// A percent-encoded path segment back to text; None when it is not valid UTF-8.
fn decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A secret for the gateway's path, from the system's randomness.
fn getrandom(buf: &mut [u8]) -> io::Result<()> {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")?.read_exact(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    /// The extension's side, as background.js answers: each fetch from `files` (link → status, headers, body), in
    /// 256 KB pieces within the credit. Returns what the gateway sent.
    struct FakeExtension {
        heard: Arc<Mutex<Vec<Value>>>,
    }

    impl FakeExtension {
        fn heard(&self, t: &str) -> Vec<Value> {
            self.heard
                .lock()
                .unwrap()
                .iter()
                .filter(|m| m["t"] == t)
                .cloned()
                .collect()
        }
    }

    type Files = HashMap<String, (u16, Vec<u8>)>;

    async fn gateway(
        files: Files,
        silent: bool,
        head_timeout: Duration,
    ) -> (Arc<Gateway>, FakeExtension) {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        let h = heard.clone();
        let g = Gateway::start_with(
            Box::new(move |m| {
                h.lock().unwrap().push(m.clone());
                let _ = tx.send(m);
            }),
            head_timeout,
        )
        .await
        .unwrap();
        let weak = Arc::downgrade(&g);
        let credit: Arc<Mutex<HashMap<u64, i64>>> = Arc::default();
        let cancelled: Arc<Mutex<std::collections::HashSet<u64>>> = Arc::default();
        let files = Arc::new(files);
        tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                let id = m["id"].as_u64().unwrap();
                match m["t"].as_str().unwrap() {
                    "more" => *credit.lock().unwrap().entry(id).or_default() += WINDOW as i64,
                    "cancel" => {
                        cancelled.lock().unwrap().insert(id);
                    }
                    "fetch" if !silent => {
                        let (weak, files, credit, cancelled) = (
                            weak.clone(),
                            files.clone(),
                            credit.clone(),
                            cancelled.clone(),
                        );
                        tokio::spawn(async move {
                            let Some(g) = weak.upgrade() else { return };
                            let url = m["url"].as_str().unwrap();
                            let Some((status, body)) = files.get(url).cloned() else {
                                g.take(&json!({"t": "head", "id": id, "status": 404, "url": url, "headers": {}}));
                                g.take(&json!({"t": "end", "id": id}));
                                return;
                            };
                            let (status, body, mut headers) = match m["range"].as_str() {
                                Some(r) => {
                                    let (a, b) = r[6..].split_once('-').unwrap();
                                    let a: usize = a.parse().unwrap();
                                    let b: usize = b.parse().unwrap_or(body.len() - 1);
                                    let cr = format!("bytes {a}-{b}/{}", body.len());
                                    (206, body[a..=b].to_vec(), json!({"content-range": cr}))
                                }
                                None => (status, body, json!({})),
                            };
                            headers["content-length"] = json!(body.len().to_string());
                            headers["content-type"] = json!("video/mp4");
                            g.take(&json!({"t": "head", "id": id, "status": status, "url": url, "headers": headers}));
                            credit.lock().unwrap().insert(id, 2 * WINDOW as i64);
                            for piece in body.chunks(256 * 1024) {
                                loop {
                                    if cancelled.lock().unwrap().contains(&id) {
                                        return;
                                    }
                                    if *credit.lock().unwrap().get(&id).unwrap()
                                        >= piece.len() as i64
                                    {
                                        break;
                                    }
                                    tokio::time::sleep(Duration::from_millis(2)).await;
                                }
                                *credit.lock().unwrap().get_mut(&id).unwrap() -= piece.len() as i64;
                                let data = base64::engine::general_purpose::STANDARD.encode(piece);
                                g.take(&json!({"t": "body", "id": id, "data": data}));
                            }
                            g.take(&json!({"t": "end", "id": id}));
                        });
                    }
                    _ => {}
                }
            }
        });
        (g, FakeExtension { heard })
    }

    fn enc(u: &str) -> String {
        u.bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                    (b as char).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect()
    }

    /// A raw GET: (status, headers in lower case, body), reading to the connection's end.
    async fn get(g: &Gateway, path: &str, extra: &str) -> (u16, String, Vec<u8>) {
        let mut s = TcpStream::connect(("127.0.0.1", g.port)).await.unwrap();
        s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n{extra}\r\n").as_bytes())
            .await
            .unwrap();
        let mut all = Vec::new();
        s.read_to_end(&mut all).await.unwrap();
        let at = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&all[..at]).to_ascii_lowercase();
        let code = head.split_whitespace().nth(1).unwrap().parse().unwrap();
        (code, head, all[at + 4..].to_vec())
    }

    fn film(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 31 % 251) as u8).collect()
    }

    #[tokio::test]
    async fn the_browsers_answer_goes_on_with_range_and_credit() {
        let body = film(11 * 1024 * 1024 + 5);
        let files = HashMap::from([(
            "https://office.test/v/film.mp4".to_string(),
            (200, body.clone()),
        )]);
        let (g, ext) = gateway(files, false, Duration::from_secs(5)).await;
        let path = format!("/{}/{}", g.secret, enc("https://office.test/v/film.mp4"));
        let (code, head, got) = get(&g, &path, "Referer: https://office.test/watch\r\n").await;
        assert_eq!(code, 200);
        assert!(head.contains("content-type: video/mp4"), "{head}");
        assert!(
            head.contains("x-luch-url: https://office.test/v/film.mp4"),
            "{head}"
        );
        assert!(got == body, "the whole film, in order");
        let ask = &ext.heard("fetch")[0];
        assert_eq!(ask["referer"], "https://office.test/watch");
        assert_eq!(ask["method"], "GET");
        // 11 MB passed on: a credit after each 4 MB of it
        assert_eq!(ext.heard("more").len(), 2);
        let (code, head, got) = get(&g, &path, "Range: bytes=100-199\r\n").await;
        assert_eq!(code, 206);
        assert!(
            head.contains(&format!("content-range: bytes 100-199/{}", body.len())),
            "{head}"
        );
        assert_eq!(got, body[100..200]);
        assert_eq!(ext.heard("fetch")[1]["range"], "bytes=100-199");
        // not ours: no secret, or not a link
        assert_eq!(get(&g, "/nope/x", "").await.0, 404);
        let file = format!("/{}/{}", g.secret, enc("file:///etc/passwd"));
        assert_eq!(get(&g, &file, "").await.0, 404);
        assert_eq!(ext.heard("fetch").len(), 2);
    }

    #[tokio::test]
    async fn an_origins_refusal_goes_on_as_it_is() {
        let files = HashMap::from([(
            "https://cdn.example/gone.mp4".to_string(),
            (410, b"Gone".to_vec()),
        )]);
        let (g, _) = gateway(files, false, Duration::from_secs(5)).await;
        let path = format!("/{}/{}", g.secret, enc("https://cdn.example/gone.mp4"));
        assert_eq!(get(&g, &path, "").await.0, 410);
    }

    /// The TV let go (a seek, a stop): the browser is told to stop fetching, having sent only its credit.
    #[tokio::test]
    async fn a_connection_closed_early_cancels_the_browsers_fetch() {
        let files = HashMap::from([(
            "https://office.test/big.mp4".to_string(),
            (200, film(40 << 20)),
        )]);
        let (g, ext) = gateway(files, false, Duration::from_secs(5)).await;
        let mut s = TcpStream::connect(("127.0.0.1", g.port)).await.unwrap();
        let path = format!("/{}/{}", g.secret, enc("https://office.test/big.mp4"));
        s.write_all(format!("GET {path} HTTP/1.1\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut buf = vec![0u8; 1 << 20];
        let mut got = 0;
        while got < 1 << 20 {
            got += s.read(&mut buf).await.unwrap();
        }
        drop(s);
        for _ in 0..200 {
            if !ext.heard("cancel").is_empty() && g.pending() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(ext.heard("cancel").len(), 1);
        assert!(
            ext.heard("more").len() < 3,
            "the browser was not asked for the whole film"
        );
        assert_eq!(g.pending(), 0);
    }

    #[tokio::test]
    async fn the_browser_going_fails_what_waits_and_all_that_follows() {
        let (g, ext) = gateway(HashMap::new(), true, Duration::from_secs(5)).await;
        let path = format!("/{}/{}", g.secret, enc("https://office.test/a.mp4"));
        let g2 = g.clone();
        let p2 = path.clone();
        let waiting = tokio::spawn(async move { get(&g2, &p2, "").await.0 });
        for _ in 0..100 {
            if !ext.heard("fetch").is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        g.close();
        assert_eq!(waiting.await.unwrap(), 502);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            TcpStream::connect(("127.0.0.1", g.port)).await.is_err(),
            "nothing listens any more"
        );
    }

    #[tokio::test]
    async fn a_browser_that_does_not_answer_times_out() {
        let (g, ext) = gateway(HashMap::new(), true, Duration::from_millis(300)).await;
        let path = format!("/{}/{}", g.secret, enc("https://office.test/a.mp4"));
        assert_eq!(get(&g, &path, "").await.0, 504);
        assert_eq!(ext.heard("cancel").len(), 1);
    }

    #[test]
    fn links_come_back_from_their_encoding() {
        let u = "https://office.test/v/a b.m3u8?x=1&y=%2F";
        assert_eq!(decode(&enc(u)).as_deref(), Some(u));
        assert_eq!(decode("%zz"), None);
        assert_eq!(decode("%4"), Some("%4".into()));
    }
}
