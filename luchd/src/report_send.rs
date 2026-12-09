//! "Send to the developers" (docs/dbus.md, SendReport): a report Report made goes, at the person's press, to the
//! developers' GlitchTip (a Sentry-compatible server) as one Sentry event (what happened, about.txt and the tails of
//! the logs, as redacted as the file), and its files (the files the person attached, then the zip) as PROTOCOL.md 6b
//! says (luch_proto::report_files): the small ones in the event, the others PUT to luch-files next to GlitchTip once
//! the event is in, each tried again after a pause as its answer says. GlitchTip throws Sentry `attachment` items
//! away, so none is sent. No account: the DSN's key is baked into the build and only says "this is Luch". Nothing is
//! sent by itself.

use futures_util::future::BoxFuture;
use luch_proto::report_files::{self as files, Next, Reply, Way};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Each text in the event at most (its tail), and all of them: GlitchTip takes events up to 1 MB.
const EACH: usize = 64 * 1024;
const TOTAL: usize = 700 * 1024;
const WAIT: Duration = Duration::from_secs(60);

/// The DSN (`LUCH_REPORT_DSN`, built in or at run time; empty hides the button), the envelope and its dates are
/// the automatic crash reports' (luch_proto::crash).
pub use luch_proto::crash::{dsn, envelope, utc, Dsn};

/// What a report made by this luchd holds for its event, all as redacted as the file.
#[derive(Clone)]
pub struct Made {
    pub file: String,
    pub what: String,
    /// The archive's texts (name, text), about.txt first.
    pub texts: Vec<(String, String)>,
    /// "luchd/0.4.0".
    pub app: String,
    pub os: String,
    pub kernel: String,
    pub machine: String,
    pub models: Vec<String>,
    pub codec: String,
    /// The report's id (PROTOCOL.md 6b): this computer's own, or the TV's this report joins (6d).
    pub report: String,
    /// The files the person attached, in their order.
    pub attached: Vec<Attached>,
}

/// A file the person attached to a report: where it is and what it is called (as redacted as the report).
#[derive(Clone, Debug, PartialEq)]
pub struct Attached {
    pub path: PathBuf,
    pub name: String,
}

/// The reports this luchd made, by path: only these are sent, so no other file can leave through SendReport.
static MADE: Mutex<Option<HashMap<PathBuf, Made>>> = Mutex::new(None);

pub fn keep(path: &Path, made: Made) {
    MADE.lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(path.to_path_buf(), made);
}

fn made(path: &Path) -> Option<Made> {
    MADE.lock().unwrap().as_ref()?.get(path).cloned()
}

/// "LUCH-" and the report id's first 8 hex digits: what the person tells in a chat, and finds the events by.
pub use luch_proto::report_files::number;

/// A new report id: 32 lowercase hex digits.
pub fn new_report_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// At most `max` bytes of `s`'s end, from a char boundary.
fn tail(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut i = s.len() - max;
    while !s.is_char_boundary(i) {
        i += 1;
    }
    &s[i..]
}

/// A tag's value: one line, 200 characters at most (Sentry's limit).
fn tag(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(200)
        .collect()
}

/// The event for a report: its title is what happened's first line, its `extra` the texts of the file (tails), in
/// what `files` (the base64 of the files in it) leaves of the event's room.
pub fn event(m: &Made, event_id: &str, now: u64, files: usize) -> Value {
    let first = m.what.trim().lines().next().unwrap_or("").trim();
    let title: String = first.chars().take(100).collect();
    let mut tags = Map::new();
    for (k, v) in [
        ("app", m.app.clone()),
        ("os", m.os.clone()),
        ("receivers", m.models.join("; ")),
        ("codec", m.codec.clone()),
    ] {
        if !v.is_empty() {
            tags.insert(k.into(), json!(tag(&v)));
        }
    }
    let mut extra = Map::new();
    let mut left = TOTAL.saturating_sub(files);
    let what = tail(m.what.trim(), EACH.min(left));
    left -= what.len();
    extra.insert("what happened".into(), json!(what));
    for (name, text) in &m.texts {
        let t = tail(text, EACH.min(left));
        left -= t.len();
        extra.insert(name.clone(), json!(t));
    }
    let version = m.app.split('/').nth(1).unwrap_or("?");
    json!({
        "event_id": event_id,
        "timestamp": now,
        "level": "info",
        "platform": "other",
        "logger": "luch.report",
        "message": if title.is_empty() { "Problem report".to_string() } else { format!("Problem report: {title}") },
        "release": format!("luch-linux@{version}"),
        "tags": tags,
        "contexts": {
            "os": {"name": m.os, "kernel_version": m.kernel},
            "device": {"model": m.machine},
        },
        "extra": extra,
    })
}

/// What the server answered, for the person: nothing on a 2xx, else why not.
pub fn answer(status: u16, body: &str, retry_after: Option<&str>) -> Result<(), String> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    // GlitchTip says why in `detail`; a proxy in front of it may answer with a page instead.
    let detail = match serde_json::from_str::<Value>(body) {
        Ok(v) => v["detail"]
            .as_str()
            .or(v["error"].as_str())
            .unwrap_or("")
            .to_string(),
        Err(_) => tag(body),
    };
    Err(match status {
        429 => format!(
            "the developers' server takes no more reports now, try again {}",
            match retry_after.and_then(|s| s.trim().parse::<u64>().ok()) {
                Some(s) if s >= 90 => format!("in {} min", s.div_ceil(60)),
                Some(s) => format!("in {s} s"),
                None => "later".into(),
            }
        ),
        401 | 403 => {
            format!("the developers' server did not take this build's key (HTTP {status})")
        }
        413 => "the report is too big for the developers' server".into(),
        _ if detail.is_empty() => format!("the developers' server answered HTTP {status}"),
        _ => format!("the developers' server answered HTTP {status}: {detail}"),
    })
}

async fn post(http: &reqwest::Client, dsn: &Dsn, body: Vec<u8>) -> Result<(), String> {
    let r = http
        .post(&dsn.url)
        .header(
            "X-Sentry-Auth",
            dsn.auth(concat!("luch/", env!("CARGO_PKG_VERSION"))),
        )
        .header("Content-Type", "application/x-sentry-envelope")
        .timeout(WAIT)
        .body(body)
        .send()
        .await
        .map_err(|e| format!("cannot reach the developers' server: {e}"))?;
    let status = r.status().as_u16();
    let retry = r
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let body = r.text().await.unwrap_or_default();
    answer(status, &body, retry.as_deref())
}

/// The pause before a retry, in seconds: a real sleep, or the tests' record of it.
pub type Pause = Arc<dyn Fn(u64) -> BoxFuture<'static, ()> + Send + Sync>;

pub fn sleep() -> Pause {
    Arc::new(|s| Box::pin(tokio::time::sleep(Duration::from_secs(s))))
}

/// The file's SHA-256 in hex, read again (only for a 409, to tell a lost answer from another file).
fn sha256(path: &Path) -> String {
    let Ok(mut f) = std::fs::File::open(path) else {
        return String::new();
    };
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 1 << 16];
    loop {
        match std::io::Read::read(&mut f, &mut buf) {
            Ok(0) => break,
            Ok(n) => ctx.update(&buf[..n]),
            Err(_) => return String::new(),
        }
    }
    ctx.finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// One PUT of a file to luch-files, streamed from the disk with its Content-Length.
async fn put(http: &reqwest::Client, url: &str, path: &Path, bytes: u64) -> Reply {
    let Ok(file) = tokio::fs::File::open(path).await else {
        return Reply::Network;
    };
    let stream = futures_util::stream::unfold(file, |mut f| async move {
        use tokio::io::AsyncReadExt;
        let mut buf = vec![0u8; 1 << 16];
        match f.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok::<_, std::io::Error>(buf), f))
            }
            Err(e) => Some((Err(e), f)),
        }
    });
    // A minute, and as long again as the file takes at 256 KiB/s.
    let wait = WAIT + Duration::from_secs(bytes / (256 * 1024));
    let r = match http
        .put(url)
        .header("Content-Length", bytes)
        .header("Content-Type", "application/octet-stream")
        .timeout(wait)
        .body(reqwest::Body::wrap_stream(stream))
        .send()
        .await
    {
        Ok(r) => r,
        Err(_) => return Reply::Network,
    };
    let status = r.status().as_u16();
    let retry = r
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let Ok(body) = r.text().await else {
        return Reply::Network;
    };
    let sha = if status == 409 {
        let p = path.to_path_buf();
        tokio::task::spawn_blocking(move || sha256(&p))
            .await
            .unwrap_or_default()
    } else {
        String::new()
    };
    files::reply(status, &body, retry.as_deref(), &sha)
}

/// One file sent, with its retries: Ok, or why not and whether the files after it are left out too.
async fn upload(
    http: &reqwest::Client,
    url: &str,
    path: &Path,
    bytes: u64,
    pause: &Pause,
) -> Result<(), (String, bool)> {
    let mut retries = 0;
    loop {
        let r = put(http, url, path, bytes).await;
        match files::next(&r, retries) {
            Next::Done => return Ok(()),
            Next::Retry(s) => {
                pause(s).await;
                retries += 1;
            }
            Next::Failed { stop_rest } => return Err((files::why(&r), stop_rest)),
        }
    }
}

/// Sends the report at `path` (one this luchd made): the event, then the files that do not fit in it. JSON:
/// `number` (`LUCH-` and the report id's start), `report`, `event_id`, `files` (each `name`, `title`, `bytes`,
/// `way`: inline, upload or left_out, `sent`, and `error` when it did not go) and `not_sent` (the titles of those).
pub async fn send(http: &reqwest::Client, dsn: &Dsn, path: &Path) -> Result<Value, String> {
    send_with(http, dsn, path, &sleep()).await
}

pub async fn send_with(
    http: &reqwest::Client,
    dsn: &Dsn,
    path: &Path,
    pause: &Pause,
) -> Result<Value, String> {
    let m = made(path).ok_or_else(|| {
        format!(
            "{} is not a report luchd made since it started: make a new one",
            path.display()
        )
    })?;
    // The person's files first, then the zip: (title, path, size or why it cannot be read).
    let mut all: Vec<(String, PathBuf, Result<u64, String>)> = m
        .attached
        .iter()
        .map(|a| (a.name.clone(), a.path.clone()))
        .chain([(m.file.clone(), path.to_path_buf())])
        .map(|(title, p)| {
            let size = std::fs::metadata(&p)
                .map_err(|e| format!("cannot read it: {e}"))
                .and_then(|md| {
                    md.is_file()
                        .then_some(md.len())
                        .ok_or_else(|| "not a file".to_string())
                });
            (title, p, size)
        })
        .collect();
    // A file that cannot be read takes no room.
    let sizes: Vec<(&str, u64)> = all
        .iter()
        .map(|(t, _, s)| (t.as_str(), *s.as_ref().unwrap_or(&u64::MAX)))
        .collect();
    let plan = files::plan(&sizes);
    let id = uuid::Uuid::new_v4().simple().to_string();
    let base = files::files_base(&dsn.url).ok_or("the report address has no host")?;
    let mut out: Vec<Value> = Vec::new();
    let (mut inline, mut uploads, mut b64) = (Vec::new(), Vec::new(), 0);
    for ((title, p, size), planned) in all.iter_mut().zip(&plan) {
        let mut row = json!({"name": planned.name, "title": title, "way": planned.way.as_str(), "sent": false});
        match size {
            Err(e) => {
                row["way"] = json!(Way::LeftOut.as_str());
                row["error"] = json!(e);
            }
            Ok(bytes) => {
                row["bytes"] = json!(bytes);
                let mime = files::mime_of(&planned.name).to_string();
                match planned.way {
                    Way::Inline => match std::fs::read(&*p) {
                        Ok(b) => {
                            b64 += b.len().div_ceil(3) * 4;
                            row["sent"] = json!(true);
                            inline.push(files::Inline {
                                name: planned.name.clone(),
                                mime,
                                title: title.clone(),
                                bytes: b,
                            });
                        }
                        Err(e) => row["error"] = json!(format!("cannot read it: {e}")),
                    },
                    Way::Upload => uploads.push(files::Upload {
                        name: planned.name.clone(),
                        mime,
                        bytes: *bytes,
                        title: title.clone(),
                        url: files::upload_url(&base, &id, &planned.name),
                    }),
                    Way::LeftOut => {
                        row["error"] = json!(
                            "too big: at most 200 MiB a file, 12 files and 400 MiB in one report"
                        )
                    }
                }
            }
        }
        out.push(row);
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let header = json!({"event_id": id, "sent_at": utc(now)});
    let mut ev = event(&m, &id, now, b64);
    files::describe(&mut ev, &m.report, &inline, &uploads);
    let ev = ev.to_string();
    post(
        http,
        dsn,
        envelope(&header, &[(json!({"type": "event"}), ev.as_bytes())]),
    )
    .await?;
    // The event is in: the report is sent, whatever the uploads do.
    let mut stop: Option<String> = None;
    for u in &uploads {
        let i = plan
            .iter()
            .position(|p| p.name == u.name)
            .expect("an upload is planned");
        let row = &mut out[i];
        if let Some(why) = &stop {
            row["error"] = json!(why);
            continue;
        }
        match upload(http, &u.url, &all[i].1, u.bytes, pause).await {
            Ok(()) => row["sent"] = json!(true),
            Err((why, stop_rest)) => {
                eprintln!(
                    "[luchd] report {}: {} did not go: {why}",
                    number(&m.report),
                    u.name
                );
                if stop_rest {
                    stop = Some(format!("not sent after {}: {why}", u.name));
                }
                row["error"] = json!(why);
            }
        }
    }
    let not_sent: Vec<Value> = out
        .iter()
        .filter(|r| r["sent"] != true)
        .map(|r| r["title"].clone())
        .collect();
    Ok(
        json!({"number": number(&m.report), "report": m.report, "event_id": id, "files": out,
              "not_sent": not_sent}),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// One request a fake server got: its first line, headers (names lowercased) and body.
    pub struct Got {
        pub line: String,
        pub headers: HashMap<String, String>,
        pub body: Vec<u8>,
    }

    /// What the fake server does with one request.
    pub enum Answer {
        /// Status, body and headers.
        Reply(u16, &'static str, Vec<(&'static str, String)>),
        /// Closes the connection without an answer.
        Drop,
    }

    /// A loopback HTTP server answering each request with the next of `answers` (status, body); what it got comes
    /// back on the channel.
    pub async fn fake_server(
        answers: Vec<(u16, &'static str)>,
    ) -> (u16, tokio::sync::mpsc::UnboundedReceiver<Got>) {
        fake_server_with(
            answers
                .into_iter()
                .map(|(s, b)| Answer::Reply(s, b, Vec::new()))
                .collect(),
        )
        .await
    }

    pub async fn fake_server_with(
        answers: Vec<Answer>,
    ) -> (u16, tokio::sync::mpsc::UnboundedReceiver<Got>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            for answer in answers {
                let (mut c, _) = l.accept().await.unwrap();
                let mut buf = Vec::new();
                let end = loop {
                    let mut chunk = [0u8; 8192];
                    let n = c.read(&mut chunk).await.unwrap();
                    assert!(n > 0, "the request ended early");
                    buf.extend(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..end]).to_string();
                let mut lines = head.split("\r\n");
                let line = lines.next().unwrap().to_string();
                let headers: HashMap<String, String> = lines
                    .filter_map(|l| l.split_once(':'))
                    .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string()))
                    .collect();
                let (status, reply, extra) = match answer {
                    Answer::Drop => {
                        tx.send(Got {
                            line,
                            headers,
                            body: Vec::new(),
                        })
                        .unwrap();
                        drop(c);
                        continue;
                    }
                    Answer::Reply(s, r, h) => (s, r, h),
                };
                let len: usize = headers["content-length"].parse().unwrap();
                let mut body = buf[end + 4..].to_vec();
                while body.len() < len {
                    let mut chunk = [0u8; 65536];
                    let n = c.read(&mut chunk).await.unwrap();
                    assert!(n > 0, "the body ended early");
                    body.extend(&chunk[..n]);
                }
                tx.send(Got {
                    line,
                    headers,
                    body,
                })
                .unwrap();
                let extra: String = extra.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
                let out = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}\
                     Connection: close\r\n\r\n{reply}",
                    reply.len()
                );
                c.write_all(out.as_bytes()).await.unwrap();
            }
        });
        (port, rx)
    }

    /// An envelope's lines: (header, [(item header, payload)]), the payloads taken by their `length`.
    pub fn unframe(b: &[u8]) -> (Value, Vec<(Value, Vec<u8>)>) {
        let nl = b.iter().position(|&c| c == b'\n').unwrap();
        let header = serde_json::from_slice(&b[..nl]).unwrap();
        let mut rest = &b[nl + 1..];
        let mut out = Vec::new();
        while !rest.is_empty() {
            let nl = rest.iter().position(|&c| c == b'\n').unwrap();
            let h: Value = serde_json::from_slice(&rest[..nl]).unwrap();
            let len = h["length"].as_u64().unwrap() as usize;
            let payload = rest[nl + 1..nl + 1 + len].to_vec();
            assert_eq!(rest[nl + 1 + len], b'\n', "a payload ends with a newline");
            rest = &rest[nl + 2 + len..];
            out.push((h, payload));
        }
        (header, out)
    }

    #[test]
    fn the_number_is_the_report_ids_start() {
        assert_eq!(number("7f3c0a1b2c3d4e5f6a7b8c9d0e1f2a3b"), "LUCH-7F3C0A1B");
        assert!(luch_proto::report_files::is_report_id(&new_report_id()));
    }

    fn sample() -> Made {
        Made {
            file: "Luch-report-2026-01-02-0304.zip".into(),
            what: "HEVC stutters on Receiver 1\nsecond line".into(),
            texts: vec![
                ("about.txt".into(), "Luch problem report\n".into()),
                ("computer/luchd.log".into(), "x".repeat(100_000)),
            ],
            app: "luchd/0.4.0".into(),
            os: "Example OS 1".into(),
            kernel: "6.8".into(),
            machine: "Acme Laptop".into(),
            models: vec!["Acme Box".into()],
            codec: "HEVC".into(),
            report: REPORT.into(),
            attached: Vec::new(),
        }
    }

    const REPORT: &str = "7f3c0a1b2c3d4e5f6a7b8c9d0e1f2a3b";

    #[test]
    fn the_event_is_titled_by_what_happened_and_holds_the_tails() {
        let e = event(
            &sample(),
            "0123456789abcdef0123456789abcdef",
            1_767_323_045,
            0,
        );
        assert_eq!(e["message"], "Problem report: HEVC stutters on Receiver 1");
        assert_eq!(e["level"], "info");
        assert_eq!(e["platform"], "other");
        assert_eq!(e["release"], "luch-linux@0.4.0");
        assert_eq!(
            e["tags"],
            json!({"app": "luchd/0.4.0", "os": "Example OS 1", "receivers": "Acme Box", "codec": "HEVC"})
        );
        assert_eq!(e["contexts"]["device"]["model"], "Acme Laptop");
        assert_eq!(
            e["extra"]["what happened"],
            "HEVC stutters on Receiver 1\nsecond line"
        );
        assert_eq!(e["extra"]["about.txt"], "Luch problem report\n");
        assert_eq!(
            e["extra"]["computer/luchd.log"].as_str().unwrap().len(),
            EACH
        );
    }

    #[test]
    fn many_logs_keep_the_event_under_its_limit() {
        let mut m = sample();
        m.texts = (0..30)
            .map(|i| (format!("receivers/{i}.log"), "é".repeat(50_000)))
            .collect();
        m.what = String::new();
        let e = event(&m, "0123456789abcdef0123456789abcdef", 0, 0);
        assert!(e.to_string().len() < 800 * 1024);
        assert_eq!(e["message"], "Problem report");
        assert!(e["extra"]["receivers/0.log"].as_str().unwrap().len() <= EACH);
        assert_eq!(
            e["extra"]["receivers/29.log"], "",
            "nothing left for the last ones"
        );
    }

    #[test]
    fn a_refusal_says_why() {
        assert_eq!(answer(200, r#"{"id":"x"}"#, None), Ok(()));
        assert_eq!(
            answer(429, "", Some("120")),
            Err("the developers' server takes no more reports now, try again in 2 min".into())
        );
        assert_eq!(
            answer(429, "", None),
            Err("the developers' server takes no more reports now, try again later".into())
        );
        assert_eq!(
            answer(403, r#"{"detail":"bad key"}"#, None),
            Err("the developers' server did not take this build's key (HTTP 403)".into())
        );
        assert_eq!(
            answer(400, r#"{"detail":"invalid envelope"}"#, None),
            Err("the developers' server answered HTTP 400: invalid envelope".into())
        );
        assert_eq!(
            answer(502, "", None),
            Err("the developers' server answered HTTP 502".into())
        );
        assert_eq!(
            answer(500, "{}", None),
            Err("the developers' server answered HTTP 500".into())
        );
    }

    /// A report kept as luchd keeps one, in a folder of its own, with these files attached (name, bytes).
    fn made_with(attached: &[(&str, Vec<u8>)]) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("luch-send-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Luch-report-2026-01-02-0304.zip");
        std::fs::write(&path, b"PK\x03\x04 zip bytes").unwrap();
        let mut m = sample();
        for (name, bytes) in attached {
            let p = dir.join(name);
            std::fs::write(&p, bytes).unwrap();
            m.attached.push(Attached {
                path: p,
                name: name.to_string(),
            });
        }
        keep(&path, m);
        (dir, path)
    }

    /// The pauses a send took, without taking them.
    fn pauses() -> (Pause, Arc<Mutex<Vec<u64>>>) {
        let took = Arc::new(Mutex::new(Vec::new()));
        let t = took.clone();
        (
            Arc::new(move |s| {
                t.lock().unwrap().push(s);
                Box::pin(async {})
            }),
            took,
        )
    }

    fn the_event(got: &Got) -> Value {
        let (_, items) = unframe(&got.body);
        assert_eq!(items.len(), 1, "one item: the event, no attachment");
        assert_eq!(items[0].0["type"], "event");
        serde_json::from_slice(&items[0].1).unwrap()
    }

    #[tokio::test]
    async fn a_report_goes_as_one_event_with_its_small_files_in_it() {
        let (dir, path) = made_with(&[("voice.m4a", b"voice!".to_vec())]);
        let (port, mut got) = fake_server(vec![(200, r#"{"id":"x"}"#)]).await;
        let dsn = Dsn::parse(&format!("http://pubkey@127.0.0.1:{port}/3")).unwrap();
        let (pause, took) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();

        let ev = got.recv().await.unwrap();
        assert_eq!(ev.line, "POST /api/3/envelope/ HTTP/1.1");
        assert_eq!(
            ev.headers["x-sentry-auth"],
            format!(
                "Sentry sentry_version=7, sentry_key=pubkey, sentry_client=luch/{}",
                env!("CARGO_PKG_VERSION")
            )
        );
        assert_eq!(ev.headers["content-type"], "application/x-sentry-envelope");
        let (header, _) = unframe(&ev.body);
        let id = header["event_id"].as_str().unwrap().to_string();
        assert_eq!(id.len(), 32);
        assert_ne!(id, REPORT, "each send is an event of its own");
        assert!(header["sent_at"].as_str().unwrap().ends_with('Z'));
        let e = the_event(&ev);
        assert_eq!(e["event_id"], id.as_str());
        assert_eq!(e["message"], "Problem report: HEVC stutters on Receiver 1");
        assert_eq!(e["tags"]["report"], REPORT);
        assert!(e["tags"].get("uploads").is_none());
        assert_eq!(e["extra"]["file:voice.m4a"], "dm9pY2Uh");
        assert_eq!(
            e["extra"]["file:Luch-report-2026-01-02-0304.zip"],
            luch_proto::report_files::base64(b"PK\x03\x04 zip bytes")
        );
        let listed: Vec<&str> = e["extra"]["attachments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["name"].as_str().unwrap())
            .collect();
        assert_eq!(listed, ["voice.m4a", "Luch-report-2026-01-02-0304.zip"]);
        assert_eq!(e["extra"]["attachments"][0]["mime"], "audio/mp4");
        assert_eq!(
            e["extra"]["attachments"][1]["key"],
            "file:Luch-report-2026-01-02-0304.zip"
        );
        assert_eq!(r["number"], "LUCH-7F3C0A1B");
        assert_eq!(r["report"], REPORT);
        assert_eq!(r["event_id"], id.as_str());
        assert_eq!(r["not_sent"], json!([]));
        assert_eq!(
            r["files"][0],
            json!({"name": "voice.m4a", "title": "voice.m4a", "way": "inline", "sent": true, "bytes": 6})
        );
        assert!(took.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_big_file_goes_to_luch_files_after_the_event() {
        let video: Vec<u8> = (0..400_000u32).map(|i| (i % 251) as u8).collect();
        let (dir, path) = made_with(&[("Мой экран.mp4", video.clone())]);
        let (port, mut got) = fake_server(vec![
            (200, "{}"),
            (201, r#"{"name":"--------.mp4","size":400000}"#),
        ])
        .await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, _) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        let ev = got.recv().await.unwrap();
        let (header, _) = unframe(&ev.body);
        let id = header["event_id"].as_str().unwrap().to_string();
        let e = the_event(&ev);
        let url = format!("http://127.0.0.1:{port}/luch-files/{id}/---------.mp4");
        assert_eq!(e["tags"]["uploads"], "1");
        assert_eq!(
            e["extra"]["uploads"],
            json!([{"name": "---------.mp4", "mime": "video/mp4", "bytes": 400_000, "title": "Мой экран.mp4",
                    "url": url}])
        );
        assert!(e["extra"]["file:---------.mp4"].is_null());
        let put = got.recv().await.unwrap();
        assert_eq!(
            put.line,
            format!("PUT /luch-files/{id}/---------.mp4 HTTP/1.1")
        );
        assert_eq!(put.headers["content-length"], "400000");
        assert!(put.body == video, "the file as it is");
        assert_eq!(r["files"][0]["way"], "upload");
        assert_eq!(r["files"][0]["sent"], true);
        assert_eq!(r["files"][1]["way"], "inline", "the zip is small");
        assert_eq!(r["not_sent"], json!([]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn an_upload_is_tried_again_after_its_pauses() {
        let (dir, path) = made_with(&[("a.mp4", vec![7; 300_000])]);
        let after = |s: &str| vec![("Retry-After", s.to_string())];
        let (port, mut got) = fake_server_with(vec![
            Answer::Reply(200, "{}", vec![]),
            Answer::Reply(503, r#"{"error":"busy"}"#, after("3")),
            Answer::Drop,
            Answer::Reply(400, r#"{"error":"incomplete"}"#, vec![]),
            Answer::Reply(429, r#"{"error":"rate_limited"}"#, after("600")),
            Answer::Reply(201, "{}", vec![]),
        ])
        .await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, took) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        assert_eq!(*took.lock().unwrap(), [3, 4, 8, 60]);
        assert_eq!(r["files"][0]["sent"], true);
        for _ in 0..6 {
            got.recv().await.unwrap();
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn an_event_still_in_glitchtips_queue_is_waited_for() {
        let (dir, path) = made_with(&[("a.mp4", vec![7; 300_000])]);
        let (port, _got) = fake_server(vec![
            (200, "{}"),
            (403, r#"{"error":"event_unknown"}"#),
            (403, r#"{"error":"event_unknown"}"#),
            (201, "{}"),
        ])
        .await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, took) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        assert_eq!(*took.lock().unwrap(), [5, 10]);
        assert_eq!(r["not_sent"], json!([]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_file_already_there_is_done_another_of_its_name_is_not() {
        let (dir, path) = made_with(&[("a.mp4", vec![7; 300_000]), ("b.mp4", vec![8; 300_000])]);
        let sha = sha256(&dir.join("a.mp4"));
        assert_eq!(sha.len(), 64);
        let same: &'static str =
            Box::leak(format!(r#"{{"error":"exists","sha256":"{sha}"}}"#).into_boxed_str());
        let (port, _got) = fake_server(vec![
            (200, "{}"),
            (409, same),
            (409, r#"{"error":"exists","sha256":"00"}"#),
        ])
        .await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, took) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        assert!(took.lock().unwrap().is_empty());
        assert_eq!(r["files"][0]["sent"], true);
        assert_eq!(r["files"][1]["sent"], false);
        assert_eq!(r["not_sent"], json!(["b.mp4"]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_refused_file_fails_alone_and_the_report_is_still_sent() {
        let (dir, path) = made_with(&[("a.mp4", vec![7; 300_000]), ("b.bin", vec![8; 300_000])]);
        let (port, _got) = fake_server(vec![
            (200, "{}"),
            (413, r#"{"error":"file_too_large"}"#),
            (415, r#"{"error":"type_not_allowed"}"#),
        ])
        .await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, took) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        assert!(took.lock().unwrap().is_empty());
        assert_eq!(r["number"], "LUCH-7F3C0A1B");
        assert_eq!(r["not_sent"], json!(["a.mp4", "b.bin"]));
        assert_eq!(
            r["files"][1]["error"],
            "the server refused it: type_not_allowed (HTTP 415)"
        );
        assert_eq!(r["files"][2]["sent"], true, "the zip, in the event");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_full_event_leaves_the_files_after_it_out() {
        let (dir, path) = made_with(&[
            ("a.mp4", vec![7; 300_000]),
            ("b.mp4", vec![8; 300_000]),
            ("c.mp4", vec![9; 300_000]),
        ]);
        let (port, mut got) =
            fake_server(vec![(200, "{}"), (413, r#"{"error":"too_many_files"}"#)]).await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, _) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        assert_eq!(r["not_sent"], json!(["a.mp4", "b.mp4", "c.mp4"]));
        assert!(r["files"][1]["error"]
            .as_str()
            .unwrap()
            .starts_with("not sent after a.mp4"));
        got.recv().await.unwrap();
        got.recv().await.unwrap();
        assert!(got.try_recv().is_err(), "b and c were not tried");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_refused_event_is_not_sent() {
        let (dir, path) = made_with(&[]);
        let (port, _got) = fake_server(vec![(429, "{}")]).await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let refused = send(&reqwest::Client::new(), &dsn, &path)
            .await
            .unwrap_err();
        assert!(
            refused.starts_with("the developers' server takes no more reports"),
            "{refused}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_files_in_the_event_leave_less_room_for_the_logs() {
        let mut m = sample();
        m.texts = vec![("computer/luchd.log".into(), "x".repeat(EACH))];
        let e = event(&m, "0123456789abcdef0123456789abcdef", 0, TOTAL - 1000);
        let left = TOTAL - (TOTAL - 1000) - m.what.trim().len();
        assert_eq!(
            e["extra"]["computer/luchd.log"].as_str().unwrap().len(),
            left
        );
    }

    #[tokio::test]
    async fn only_a_report_luchd_made_is_sent() {
        let dsn = Dsn::parse("http://k@127.0.0.1:9/3").unwrap();
        let e = send(&reqwest::Client::new(), &dsn, Path::new("/etc/passwd"))
            .await
            .unwrap_err();
        assert!(e.contains("not a report luchd made"), "{e}");
    }
}
