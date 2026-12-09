//! A problem report's files (PROTOCOL.md 6b, in luch-android) and a TV's report that a computer joins (6d): which
//! file goes in the event and which to luch-files, the names they get, what each answer of luch-files means (done, a
//! retry after so many seconds, or failed), how the event lists them, and whether a TV's `report_started` is shown.
//! Plain logic, no I/O and no clock of its own, the same for every sender (luch-parity's `spec/report_files.json` and
//! `spec/report_started.json`): luchd and luch-win do the sending and say what time it is.
use std::collections::HashMap;

use serde_json::{json, Map, Value};

/// The files in the event together at most, before base64.
pub const INLINE_MAX: u64 = 280 * 1024;
/// One upload at most, and all of an event's.
pub const UPLOAD_MAX: u64 = 200 * 1024 * 1024;
pub const EVENT_UPLOADS_MAX: u64 = 400 * 1024 * 1024;
/// Uploads per event at most.
pub const UPLOADS: usize = 12;
/// A name at most, in characters.
pub const NAME_MAX: usize = 80;
/// A file over this, and only such a file, is asked about first (luch-files' `OPTIONS <its address>?size=<bytes>`):
/// any 2xx (204 from luch-files, or a proxy answering OPTIONS itself: never taken as done) or 405/501 (a service
/// without the check) and it is PUT; any other answer is that file's answer for [`next`].
pub const CHECK_OVER: u64 = 1 << 20;

/// Whether the pre-check's answer lets the PUT go.
pub fn check_lets_put(status: u16) -> bool {
    (200..=299).contains(&status) || check_unknown(status)
}

/// Whether the pre-check's answer says the service does not know OPTIONS: the rest of the report's uploads are PUT
/// without asking.
pub fn check_unknown(status: u16) -> bool {
    status == 405 || status == 501
}

/// Whether a big file's retry after the PUT's `reply` asks again: not after 429 or 503 (the question would spend the
/// rate token the answer asked to wait for), yes after any other (network, `incomplete`, `event_unknown`).
pub fn ask_again_after(reply: &Reply) -> bool {
    !matches!(
        reply,
        Reply::Answer {
            status: 429 | 503,
            ..
        }
    )
}

/// An upload is sent again at most this many times.
pub const RETRIES: usize = 4;
/// The pauses before each retry: after a network error, `400 incomplete`, 429 and 503 (unless `Retry-After` says,
/// at most [`RETRY_AFTER_MAX`]), and after `403 event_unknown` (GlitchTip's queue has not taken the event yet).
pub const PAUSES: [u64; RETRIES] = [2, 4, 8, 16];
pub const QUEUE_PAUSES: [u64; RETRIES] = [5, 10, 20, 40];
pub const RETRY_AFTER_MAX: u64 = 60;
/// The words a file in the event carries in `extra.attachments`, as Android writes them.
pub const HOW: &str = "base64 in extra; tools/report_files.py LUCH-… writes it out";

/// Where a file goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// Base64 in the event's `extra`.
    Inline,
    /// PUT to luch-files once the event is in.
    Upload,
    /// Beyond the limits: the person is told.
    LeftOut,
}

impl Way {
    /// As the parity table and luchd's answers say it.
    pub fn as_str(self) -> &'static str {
        match self {
            Way::Inline => "inline",
            Way::Upload => "upload",
            Way::LeftOut => "left_out",
        }
    }
}

/// A file of the plan: its safe name, size and way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    pub name: String,
    pub bytes: u64,
    pub way: Way,
}

/// The files (as named by the person or the device, and their sizes) in their order: each inline while those inline
/// so far stay within [`INLINE_MAX`], else an upload within its limits, else left out.
pub fn plan(files: &[(&str, u64)]) -> Vec<Planned> {
    let files: Vec<(&str, Option<u64>)> = files.iter().map(|&(n, b)| (n, Some(b))).collect();
    plan_files(&files)
}

/// [`plan`], with a file that cannot be read (`None`) left out: it takes its name in the event and no room.
pub fn plan_files(files: &[(&str, Option<u64>)]) -> Vec<Planned> {
    let mut names = Names::default();
    let (mut inline, mut uploaded, mut uploads) = (0u64, 0u64, 0usize);
    files
        .iter()
        .map(|&(raw, bytes)| {
            let name = names.take(raw);
            let Some(bytes) = bytes else {
                return Planned {
                    name,
                    bytes: 0,
                    way: Way::LeftOut,
                };
            };
            let way = match (inline.checked_add(bytes), uploaded.checked_add(bytes)) {
                (Some(i), _) if i <= INLINE_MAX => {
                    inline = i;
                    Way::Inline
                }
                (_, Some(u))
                    if bytes <= UPLOAD_MAX && uploads < UPLOADS && u <= EVENT_UPLOADS_MAX =>
                {
                    uploaded = u;
                    uploads += 1;
                    Way::Upload
                }
                _ => Way::LeftOut,
            };
            Planned { name, bytes, way }
        })
        .collect()
}

/// A name luch-files takes: `[A-Za-z0-9._-]`, 1 to [`NAME_MAX`], not starting with a dot. Any other character (code
/// point) becomes `-`, leading dots are dropped (nothing left: `file`), a longer name keeps its last 80 characters
/// (leading dots dropped again).
pub fn safe_name(raw: &str) -> String {
    let s: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let mut s = s.trim_start_matches('.');
    if s.len() > NAME_MAX {
        s = s[s.len() - NAME_MAX..].trim_start_matches('.');
    }
    if s.is_empty() {
        "file".into()
    } else {
        s.into()
    }
}

/// The names taken in one event: a name already taken gets `-2`, `-3`... before its extension (from its last dot).
#[derive(Default, Debug)]
pub struct Names(std::collections::HashSet<String>);

impl Names {
    pub fn take(&mut self, raw: &str) -> String {
        let name = safe_name(raw);
        let (stem, ext) = match name.rfind('.') {
            Some(i) => name.split_at(i),
            None => (name.as_str(), ""),
        };
        let mut n = 1;
        let mut out = name.clone();
        while self.0.contains(&out) {
            n += 1;
            let mut tail = format!("-{n}{ext}");
            if tail.len() > NAME_MAX {
                // an odd extension: the tail keeps its last NAME_MAX characters (all ASCII by now)
                tail = tail[tail.len() - NAME_MAX..].to_string();
            }
            // Within the limit: the stem gives way from its start; never a leading dot.
            let room = NAME_MAX.saturating_sub(tail.len());
            let stem = &stem[stem.len().saturating_sub(room)..];
            out = format!("{stem}{tail}").trim_start_matches('.').to_string();
            if out.is_empty() {
                out = format!("file-{n}");
            }
        }
        self.0.insert(out.clone());
        out
    }
}

/// luch-files' address next to the GlitchTip of a DSN: `<scheme>://<host[:port]>/luch-files/`.
pub fn files_base(dsn: &str) -> Option<String> {
    let (scheme, rest) = dsn.trim().split_once("://")?;
    if scheme != "https" && scheme != "http" {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?;
    if host.is_empty() || host.contains(char::is_whitespace) {
        return None;
    }
    Some(format!("{scheme}://{host}/luch-files/"))
}

/// Where one file of an event goes: `<base><event id>/<name>`.
pub fn upload_url(base: &str, event_id: &str, name: &str) -> String {
    format!("{base}{event_id}/{name}")
}

/// What one PUT came back with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    /// No answer: the connection failed or broke.
    Network,
    Answer {
        status: u16,
        /// The answer's `error` ("" without one).
        error: String,
        /// `Retry-After` in seconds, as given.
        retry_after: Option<u64>,
        /// A 409's `sha256` is the file's own.
        same_sha: bool,
    },
}

/// An answer read: its status, its JSON body, its `Retry-After` header and the file's own sha256 (hex).
pub fn reply(status: u16, body: &str, retry_after: Option<&str>, sha256: &str) -> Reply {
    let v: Value = serde_json::from_str(body).unwrap_or_default();
    Reply::Answer {
        status,
        error: v["error"].as_str().unwrap_or("").to_string(),
        retry_after: retry_after.and_then(|s| s.trim().parse().ok()),
        same_sha: v["sha256"]
            .as_str()
            .is_some_and(|s| !s.is_empty() && s.eq_ignore_ascii_case(sha256)),
    }
}

/// What comes after an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    Done,
    /// Send again after so many seconds.
    Retry(u64),
    /// This file did not go; `stop_rest`: the event's files after it are left out too.
    Failed {
        stop_rest: bool,
    },
}

/// What follows `reply` after `retries` retries of that file (PROTOCOL.md 6b, "Retries").
pub fn next(reply: &Reply, retries: usize) -> Next {
    let (status, error, retry_after, same_sha) = match reply {
        Reply::Network => (0, "", None, false),
        Reply::Answer {
            status,
            error,
            retry_after,
            same_sha,
        } => (*status, error.as_str(), *retry_after, *same_sha),
    };
    let retry = |pauses: &[u64; RETRIES], stop_rest| match pauses.get(retries) {
        Some(p) => Next::Retry(retry_after.map_or(*p, |s| s.min(RETRY_AFTER_MAX))),
        None => Next::Failed { stop_rest },
    };
    match (status, error) {
        (200..=299, _) => Next::Done,
        (409, "exists") if same_sha => Next::Done,
        (0, _) | (400, "incomplete") | (429, _) | (503, _) => retry(&PAUSES, false),
        (403, "event_unknown") => match QUEUE_PAUSES.get(retries) {
            Some(p) => Next::Retry(*p),
            None => Next::Failed { stop_rest: true },
        },
        (507, _) | (_, "event_expired" | "event_too_large" | "too_many_files" | "storage_full") => {
            Next::Failed { stop_rest: true }
        }
        _ => Next::Failed { stop_rest: false },
    }
}

/// Why a file did not go, for the person and the log.
pub fn why(reply: &Reply) -> String {
    match reply {
        Reply::Network => "the server could not be reached".into(),
        Reply::Answer { status, error, .. } if error.is_empty() => {
            format!("the server answered HTTP {status}")
        }
        Reply::Answer { status, error, .. } => {
            format!("the server refused it: {error} (HTTP {status})")
        }
    }
}

/// A file that goes in the event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inline {
    pub name: String,
    pub mime: String,
    pub title: String,
    pub bytes: Vec<u8>,
}

/// A file that goes to luch-files, as the event lists it before it goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upload {
    pub name: String,
    pub mime: String,
    pub bytes: u64,
    pub title: String,
    pub url: String,
}

/// Puts the report's id and files into a Sentry event: the tag `report`, the inline files in `extra` under
/// `file:<name>` and listed in `extra.attachments`, the uploads in `extra.uploads` and their count in the tag `uploads`.
pub fn describe(event: &mut Value, report: &str, inline: &[Inline], uploads: &[Upload]) {
    let obj = |v: &mut Value, k: &str| {
        if !v[k].is_object() {
            v[k] = Value::Object(Map::new());
        }
    };
    obj(event, "tags");
    obj(event, "extra");
    event["tags"]["report"] = json!(report);
    if !uploads.is_empty() {
        event["tags"]["uploads"] = json!(uploads.len().to_string());
    }
    if !inline.is_empty() {
        let mut list = Vec::new();
        for f in inline {
            let key = format!("file:{}", f.name);
            event["extra"][&key] = json!(base64(&f.bytes));
            list.push(
                json!({"name": f.name, "mime": f.mime, "bytes": f.bytes.len(), "title": f.title,
                             "key": key, "how": HOW}),
            );
        }
        event["extra"]["attachments"] = Value::Array(list);
    }
    if !uploads.is_empty() {
        event["extra"]["uploads"] = uploads
            .iter()
            .map(|f| json!({"name": f.name, "mime": f.mime, "bytes": f.bytes, "title": f.title, "url": f.url}))
            .collect();
    }
}

/// Standard base64 with padding.
pub fn base64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A report's id (6b): 32 lowercase hex digits.
pub fn is_report_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The number the person is shown: `LUCH-` and the report id's first 8 digits, upper case.
pub fn number(report: &str) -> String {
    let start: String = report.chars().take(8).collect();
    format!("LUCH-{}", start.to_uppercase())
}

/// A file's type for `mime` in the event, by its name's extension (luch-files reads its own from the bytes).
pub fn mime_of(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some("zip") => "application/zip",
        Some("json") => "application/json",
        Some("txt" | "log") => "text/plain",
        Some("mp4") => "video/mp4",
        Some("mov") => "video/quicktime",
        Some("webm") => "video/webm",
        Some("m4a") => "audio/mp4",
        Some("ogg" | "opus") => "audio/ogg",
        Some("wav") => "audio/wav",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("heic") => "image/heic",
        _ => "application/octet-stream",
    }
}

/// At most this many `report_started` per TV within [`STARTED_WINDOW_S`] are shown.
pub const STARTED_PACE: usize = 5;
pub const STARTED_WINDOW_S: u64 = 600;
/// Report ids are remembered this long, and at most so many.
const SEEN_S: u64 = 24 * 3600;
const SEEN_MAX: usize = 1024;

/// Whether a TV's `report_started` is shown (PROTOCOL.md 6d): only from the receiver whose certificate is pinned
/// under its id (`paired`), once per report id (`seen`), at most [`STARTED_PACE`] per TV in [`STARTED_WINDOW_S`]
/// (`earlier`: how many seconds ago this TV's earlier ones were taken).
pub fn started(paired: bool, seen: bool, earlier: &[u64]) -> bool {
    paired && !seen && earlier.iter().filter(|a| **a < STARTED_WINDOW_S).count() < STARTED_PACE
}

/// The `report_started` taken: report ids and, per TV (by its certificate), when. In memory only; nothing is kept for
/// one not taken.
#[derive(Default, Debug)]
pub struct Started {
    seen: HashMap<String, u64>,
    taken: HashMap<String, Vec<u64>>,
}

impl Started {
    /// Whether to show this one, at `now` (seconds); a shown one is remembered.
    pub fn take(&mut self, tv: &str, report: &str, now: u64, paired: bool) -> bool {
        if !paired {
            return false;
        }
        self.seen.retain(|_, t| now.saturating_sub(*t) < SEEN_S);
        let earlier: Vec<u64> = self
            .taken
            .get(tv)
            .map(|l| l.iter().map(|t| now.saturating_sub(*t)).collect())
            .unwrap_or_default();
        if !started(paired, self.seen.contains_key(report), &earlier) {
            return false;
        }
        if self.seen.len() >= SEEN_MAX {
            if let Some(oldest) = self
                .seen
                .iter()
                .min_by_key(|(_, t)| **t)
                .map(|(r, _)| r.clone())
            {
                self.seen.remove(&oldest);
            }
        }
        self.seen.insert(report.to_string(), now);
        let list = self.taken.entry(tv.to_string()).or_default();
        list.retain(|t| now.saturating_sub(*t) < STARTED_WINDOW_S);
        list.push(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MIB: u64 = 1024 * 1024;

    fn planned(files: &[(&str, u64)]) -> Vec<(&'static str, String)> {
        plan(files)
            .into_iter()
            .map(|p| (p.way.as_str(), p.name))
            .collect()
    }

    fn want(w: &[(&'static str, &str)]) -> Vec<(&'static str, String)> {
        w.iter().map(|(a, b)| (*a, b.to_string())).collect()
    }

    // The rows of luch-parity's spec/report_files.json, `plan`.
    #[test]
    fn small_files_go_inline_in_order_while_they_fit() {
        assert_eq!(
            planned(&[("voice.m4a", 204_800)]),
            want(&[("inline", "voice.m4a")])
        );
        assert_eq!(planned(&[("a.txt", 286_720)]), want(&[("inline", "a.txt")]));
        assert_eq!(planned(&[("a.txt", 286_721)]), want(&[("upload", "a.txt")]));
        assert_eq!(
            planned(&[
                ("voice.m4a", 204_800),
                ("logs.zip", 102_400),
                ("note.txt", 10_240)
            ]),
            want(&[
                ("inline", "voice.m4a"),
                ("upload", "logs.zip"),
                ("inline", "note.txt")
            ])
        );
        assert_eq!(
            planned(&[("phone.mp4", 50 * MIB), ("voice.m4a", 102_400)]),
            want(&[("upload", "phone.mp4"), ("inline", "voice.m4a")])
        );
    }

    #[test]
    fn uploads_keep_to_their_limits() {
        assert_eq!(
            planned(&[("big.mp4", 200 * MIB + 1), ("ok.mp4", 200 * MIB)]),
            want(&[("left_out", "big.mp4"), ("upload", "ok.mp4")])
        );
        assert_eq!(
            planned(&[
                ("a.mp4", 150 * MIB),
                ("b.mp4", 150 * MIB),
                ("c.mp4", 150 * MIB),
                ("d.mp4", 100 * MIB)
            ]),
            want(&[
                ("upload", "a.mp4"),
                ("upload", "b.mp4"),
                ("left_out", "c.mp4"),
                ("upload", "d.mp4")
            ])
        );
        let names: Vec<String> = (0..13).map(|i| format!("v{i}.mp4")).collect();
        let files: Vec<(&str, u64)> = names.iter().map(|n| (n.as_str(), MIB)).collect();
        let p = plan(&files);
        assert!(p[..12].iter().all(|f| f.way == Way::Upload));
        assert_eq!((p[12].way, p[12].name.as_str()), (Way::LeftOut, "v12.mp4"));
    }

    #[test]
    fn huge_or_unreadable_files_never_overflow_the_plan() {
        assert_eq!(
            planned(&[
                ("a.bin", u64::MAX),
                ("b.txt", 10),
                ("c.mp4", u64::MAX - 5),
                ("d.mp4", MIB)
            ]),
            want(&[
                ("left_out", "a.bin"),
                ("inline", "b.txt"),
                ("left_out", "c.mp4"),
                ("upload", "d.mp4")
            ])
        );
        let p = plan_files(&[("gone.mp4", None), ("gone.mp4", Some(10)), ("x", None)]);
        let got: Vec<(Way, &str, u64)> = p
            .iter()
            .map(|f| (f.way, f.name.as_str(), f.bytes))
            .collect();
        assert_eq!(
            got,
            [
                (Way::LeftOut, "gone.mp4", 0),
                (Way::Inline, "gone-2.mp4", 10),
                (Way::LeftOut, "x", 0)
            ],
            "an unreadable file takes a name and no room"
        );
    }

    #[test]
    fn names_are_made_safe_and_numbered() {
        assert_eq!(
            planned(&[
                ("Снимок экрана 1.png", MIB),
                (".hidden.png", MIB),
                ("a/b:c.png", MIB)
            ]),
            want(&[
                ("upload", "--------------1.png"),
                ("upload", "hidden.png"),
                ("upload", "a-b-c.png")
            ])
        );
        let long = format!("{}.mp4", "x".repeat(100));
        assert_eq!(
            planned(&[(&long, MIB)]),
            want(&[("upload", &format!("{}.mp4", "x".repeat(76)))])
        );
        assert_eq!(
            planned(&[("shot.png", MIB), ("shot.png", MIB), ("shot.png", 10)]),
            want(&[
                ("upload", "shot.png"),
                ("upload", "shot-2.png"),
                ("inline", "shot-3.png")
            ])
        );
        assert_eq!(safe_name("..."), "file");
        assert_eq!(safe_name(""), "file");
        assert_eq!(
            safe_name(&format!("{}{}", "y".repeat(10), ".".repeat(85))),
            "file"
        );
        let mut n = Names::default();
        assert_eq!(n.take("Makefile"), "Makefile");
        assert_eq!(n.take("Makefile"), "Makefile-2");
        assert_eq!(n.take("a.tar.gz"), "a.tar.gz");
        assert_eq!(n.take("a.tar.gz"), "a.tar-2.gz");
    }

    #[test]
    fn the_files_address_is_the_dsns_host() {
        assert_eq!(
            files_base("https://key@glitch.example.org/3").as_deref(),
            Some("https://glitch.example.org/luch-files/")
        );
        assert_eq!(
            files_base("http://k:s@127.0.0.1:8080/sub/path/3").as_deref(),
            Some("http://127.0.0.1:8080/luch-files/")
        );
        assert_eq!(files_base("not a dsn"), None);
        assert_eq!(files_base("ftp://k@h/3"), None);
        assert_eq!(
            upload_url(
                "http://h/luch-files/",
                "0123456789abcdef0123456789abcdef",
                "a.zip"
            ),
            "http://h/luch-files/0123456789abcdef0123456789abcdef/a.zip"
        );
    }

    /// The pauses and the outcome of one upload's answers, as the parity table writes them.
    fn run(replies: &[Reply]) -> (&'static str, Vec<u64>, bool) {
        let mut pauses = Vec::new();
        for (n, r) in replies.iter().enumerate() {
            match next(r, n) {
                Next::Done => return ("done", pauses, false),
                Next::Failed { stop_rest } => return ("failed", pauses, stop_rest),
                Next::Retry(s) => pauses.push(s),
            }
        }
        panic!("the answers ran out: {replies:?}")
    }

    fn st(status: u16, error: &str) -> Reply {
        Reply::Answer {
            status,
            error: error.into(),
            retry_after: None,
            same_sha: false,
        }
    }

    // The rows of luch-parity's spec/report_files.json, `answers`.
    #[test]
    fn answers_are_retried_paused_or_given_up_as_6b_says() {
        assert_eq!(run(&[st(201, "")]), ("done", vec![], false));
        assert_eq!(
            run(&[Reply::Network, st(201, "")]),
            ("done", vec![2], false)
        );
        assert_eq!(
            run(&[st(400, "incomplete"), st(400, "incomplete"), st(201, "")]),
            ("done", vec![2, 4], false)
        );
        let after = |status, error: &str, s| Reply::Answer {
            status,
            error: error.into(),
            retry_after: Some(s),
            same_sha: false,
        };
        assert_eq!(
            run(&[after(429, "rate_limited", 7), st(201, "")]),
            ("done", vec![7], false)
        );
        assert_eq!(
            run(&[after(503, "busy", 600), st(201, "")]),
            ("done", vec![60], false)
        );
        assert_eq!(
            run(&vec![st(503, "busy"); 5]),
            ("failed", vec![2, 4, 8, 16], false)
        );
        assert_eq!(
            run(&[
                st(403, "event_unknown"),
                st(403, "event_unknown"),
                st(201, "")
            ]),
            ("done", vec![5, 10], false)
        );
        assert_eq!(
            run(&vec![st(403, "event_unknown"); 5]),
            ("failed", vec![5, 10, 20, 40], true)
        );
        let exists = |same| Reply::Answer {
            status: 409,
            error: "exists".into(),
            retry_after: None,
            same_sha: same,
        };
        assert_eq!(run(&[exists(true)]), ("done", vec![], false));
        assert_eq!(run(&[exists(false)]), ("failed", vec![], false));
        assert_eq!(run(&[st(403, "event_expired")]), ("failed", vec![], true));
        assert_eq!(
            run(&[st(415, "type_not_allowed")]),
            ("failed", vec![], false)
        );
        assert_eq!(run(&[st(413, "file_too_large")]), ("failed", vec![], false));
        assert_eq!(run(&[st(413, "too_many_files")]), ("failed", vec![], true));
        assert_eq!(run(&[st(413, "event_too_large")]), ("failed", vec![], true));
        assert_eq!(run(&[st(507, "storage_full")]), ("failed", vec![], true));
        assert_eq!(run(&[st(400, "bad_name")]), ("failed", vec![], false));
    }

    #[test]
    fn an_answer_is_read_from_its_status_body_and_headers() {
        assert_eq!(
            reply(
                429,
                r#"{"error":"rate_limited","detail":"slow down"}"#,
                Some(" 7 "),
                "ab"
            ),
            Reply::Answer {
                status: 429,
                error: "rate_limited".into(),
                retry_after: Some(7),
                same_sha: false
            }
        );
        assert_eq!(
            reply(
                409,
                r#"{"error":"exists","size":3,"sha256":"AB"}"#,
                None,
                "ab"
            ),
            Reply::Answer {
                status: 409,
                error: "exists".into(),
                retry_after: None,
                same_sha: true
            }
        );
        assert_eq!(
            reply(
                502,
                "<html>bad gateway</html>",
                Some("Wed, 21 Oct 2015 07:28:00 GMT"),
                "ab"
            ),
            Reply::Answer {
                status: 502,
                error: String::new(),
                retry_after: None,
                same_sha: false
            }
        );
        assert_eq!(
            why(&st(413, "file_too_large")),
            "the server refused it: file_too_large (HTTP 413)"
        );
        assert_eq!(why(&Reply::Network), "the server could not be reached");
    }

    #[test]
    fn the_event_lists_the_inline_files_and_the_uploads() {
        let mut ev = json!({"tags": {"app": "luchd/0.6.2"}, "extra": {"what happened": "x"}});
        let inline = [Inline {
            name: "voice.m4a".into(),
            mime: "audio/mp4".into(),
            title: "Voice".into(),
            bytes: b"hi!!".to_vec(),
        }];
        let uploads = [Upload {
            name: "logs.zip".into(),
            mime: "application/zip".into(),
            bytes: 300_000,
            title: "Logs".into(),
            url: "https://h/luch-files/e/logs.zip".into(),
        }];
        describe(
            &mut ev,
            "0123456789abcdef0123456789abcdef",
            &inline,
            &uploads,
        );
        assert_eq!(ev["tags"]["report"], "0123456789abcdef0123456789abcdef");
        assert_eq!(ev["tags"]["uploads"], "1");
        assert_eq!(ev["extra"]["file:voice.m4a"], "aGkhIQ==");
        assert_eq!(
            ev["extra"]["attachments"],
            json!([{"name": "voice.m4a", "mime": "audio/mp4", "bytes": 4, "title": "Voice", "key": "file:voice.m4a",
                    "how": "base64 in extra; tools/report_files.py LUCH-… writes it out"}])
        );
        assert_eq!(
            ev["extra"]["uploads"],
            json!([{"name": "logs.zip", "mime": "application/zip", "bytes": 300_000, "title": "Logs",
                    "url": "https://h/luch-files/e/logs.zip"}])
        );
        let mut bare = json!({"tags": {}, "extra": {}});
        describe(&mut bare, "0123456789abcdef0123456789abcdef", &[], &[]);
        assert_eq!(bare["extra"], json!({}));
        assert_eq!(
            bare["tags"],
            json!({"report": "0123456789abcdef0123456789abcdef"})
        );
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn report_ids_numbers_and_types() {
        assert!(is_report_id("0123456789abcdef0123456789abcdef"));
        assert!(!is_report_id("0123456789ABCDEF0123456789abcdef"));
        assert!(!is_report_id("LUCH-01234567"));
        assert_eq!(number("7f3c0a1b2c3d4e5f6a7b8c9d0e1f2a3b"), "LUCH-7F3C0A1B");
        assert_eq!(mime_of("a.ZIP"), "application/zip");
        assert_eq!(mime_of("v.mp4"), "video/mp4");
        assert_eq!(mime_of("x"), "application/octet-stream");
    }

    #[test]
    fn the_pre_check_lets_the_put_go_on_204_and_405_only() {
        assert!(check_lets_put(204) && check_lets_put(200) && check_lets_put(299));
        assert!(check_lets_put(405) && check_lets_put(501));
        assert!(!check_lets_put(403) && !check_lets_put(409) && !check_lets_put(503));
        assert!(check_unknown(405) && check_unknown(501) && !check_unknown(204));
        assert!(!ask_again_after(&st(429, "rate")) && !ask_again_after(&st(503, "busy")));
        assert!(ask_again_after(&Reply::Network) && ask_again_after(&st(400, "incomplete")));
        assert!(ask_again_after(&st(403, "event_unknown")));
        assert_eq!(CHECK_OVER, 1_048_576);
    }

    // The rows of luch-parity's spec/report_started.json.
    #[test]
    fn report_started_notifies_once_per_report_within_the_pace() {
        assert!(started(true, false, &[]));
        assert!(!started(false, false, &[]));
        assert!(!started(true, true, &[30]));
        assert!(!started(true, false, &[10, 100, 200, 300, 400]));
        assert!(started(true, false, &[10, 100, 200, 300, 600]));
        assert!(started(true, false, &[10, 20, 30, 40]));
    }

    #[test]
    fn the_history_keeps_report_ids_and_each_tvs_pace() {
        let mut h = Started::default();
        let r = |i: u32| format!("{i:032x}");
        assert!(h.take("tv", &r(1), 1000, true));
        assert!(!h.take("tv", &r(1), 1001, true), "the same report once");
        assert!(!h.take("tv", &r(2), 1002, false), "an unpaired TV");
        assert!(
            h.take("tv", &r(2), 1003, true),
            "nothing kept of the stranger's"
        );
        let mut h = Started::default();
        for i in 0..5 {
            assert!(h.take("tv", &r(i), 1000 + u64::from(i), true));
        }
        assert!(!h.take("tv", &r(9), 1100, true), "a sixth in ten minutes");
        assert!(
            h.take("other", &r(10), 1100, true),
            "another TV has its own pace"
        );
        assert!(
            h.take("tv", &r(11), 1600, true),
            "the first went out of the window"
        );
        assert!(!h.take("tv", &r(12), 1600, true));
    }

    #[test]
    fn a_taken_name_with_an_odd_extension_stays_a_name_of_80() {
        let raw = format!("a.{}", "x".repeat(78));
        let mut names = Names::default();
        let first = names.take(&raw);
        let second = names.take(&raw);
        assert_eq!(first.len(), 80);
        assert_ne!(first, second);
        assert!(second.len() <= 80 && !second.starts_with('.'), "{second}");
    }
}
