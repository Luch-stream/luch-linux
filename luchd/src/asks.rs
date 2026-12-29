//! A TV asking for this computer's screen (PROTOCOL.md 4n, in luch-android), or a phone or a computer that receives:
//! "the TV" is whichever asks (this computer asking is asker.rs). The ask port is announced as `ask=<port>`
//! in this sender's `_luchsrc._tcp` TXT. A TV connects over TLS with the certificate it paired with, says
//! `screen_request`, and is answered by `luch_proto::screen_ask` from its pin, the person's setting for it and the
//! limits; a question goes to the person through the [`Host`] (a notification, luchctl), and a yes starts the usual
//! mirror. Nothing is shown and nobody is asked for a TV whose certificate is not the one pinned under its id. The
//! same port takes a TV's `report_started` (PROTOCOL.md 6d): its person is reporting a problem there, and the person
//! here is offered to join the report (luch_proto::report_files::Started: once per report, a pace per TV); nothing
//! is answered.
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::future::BoxFuture;
use luch_proto::msg::{Message, ReportStarted, ScreenRequest};
use luch_proto::report_files::Started;
use luch_proto::screen_ask::{self as rule, Decision, Facts, History, Person, Setting};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, BufReader},
    net::{TcpListener, TcpStream},
};

use crate::pair;

/// The port asked for first; any free one when it is taken.
pub const PORT: u16 = 47804;
/// The TLS handshake and the request must come this fast.
const HELLO: Duration = Duration::from_secs(5);
/// How long the person is asked.
const ASK: Duration = Duration::from_secs(rule::ASK_S);

/// What the ask port needs from luchd: whether it shows its screen on a TV, the question to the person, and the
/// show itself.
pub trait Host: Send + Sync + 'static {
    fn showing(&self, tv: &str) -> BoxFuture<'_, bool>;
    /// The question for `name` (`always`: with Allow always). Dropped when the TV withdraws the request or nobody
    /// answers in time: it then takes its question away.
    fn ask(&self, tv: &str, name: &str, always: bool) -> BoxFuture<'_, Person>;
    /// Starts showing this screen on the TV, as Mirror does, and says so while it shows.
    fn start(&self, tv: &str, name: &str);
    /// The TV's person is reporting a problem there (PROTOCOL.md 6d): offer the person here to join `report`.
    fn report_started(&self, tv: &str, name: &str, report: &str);
}

// ---------- the person's setting per TV ----------

/// ~/.config/luch/screen-asks.json: receiver id -> {"setting": "first"|"ask"|"never", "always": bool}.
fn settings(dir: &Path) -> HashMap<String, Value> {
    fs::read(dir.join("screen-asks.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Written whole under another name and renamed: a crash in between leaves the old settings, never none.
fn save(dir: &Path, all: &HashMap<String, Value>) -> io::Result<()> {
    let tmp = dir.join("screen-asks.json.new");
    fs::write(&tmp, serde_json::to_vec_pretty(all)?)?;
    fs::rename(tmp, dir.join("screen-asks.json"))
}

/// The pin a remembered yes belongs to: the TV paired again under its id with another key is asked again.
fn pin_of(dir: &Path, tv: &str) -> String {
    pair::pinned_fp(dir, tv)
        .map(|f| pair::hex(&f))
        .unwrap_or_default()
}

/// The setting for a TV and whether Allow always was chosen for it, with the certificate it is paired with now.
pub fn setting(dir: &Path, tv: &str) -> (Setting, bool) {
    let all = settings(dir);
    let Some(v) = all.get(tv) else {
        return (Setting::First, false);
    };
    let pin = pin_of(dir, tv);
    (
        v["setting"]
            .as_str()
            .and_then(Setting::parse)
            .unwrap_or_default(),
        v["always"].as_bool().unwrap_or(false) && !pin.is_empty() && v["fp"] == pin.as_str(),
    )
}

pub fn set(dir: &Path, tv: &str, setting: Setting, always: bool) -> io::Result<()> {
    let mut all = settings(dir);
    all.insert(
        tv.to_string(),
        json!({"setting": setting.as_str(), "always": always, "fp": pin_of(dir, tv)}),
    );
    save(dir, &all)
}

/// Forgetting a TV's pairing forgets its setting.
pub fn forget(dir: &Path, tv: &str) -> io::Result<()> {
    let mut all = settings(dir);
    if all.remove(tv).is_some() {
        save(dir, &all)?;
    }
    Ok(())
}

/// A TV's name as it may be shown: one line, at most 200 characters (the schema's bound), no control characters.
pub fn clean_name(name: &str) -> String {
    let one: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(200)
        .collect();
    let one = one.trim().to_string();
    if one.is_empty() {
        "A device".into()
    } else {
        one
    }
}

/// Connections at once, in all and from one address: what a stranger on the LAN can hold open here.
const CONNS: usize = 16;
const CONNS_PER_ADDRESS: usize = 4;

// ---------- the port ----------

/// The questions under way and every TV's history, shared by all connections.
pub struct Asks {
    dir: PathBuf,
    acceptor: tokio_rustls::TlsAcceptor,
    host: Arc<dyn Host>,
    /// This computer's name, for the words a TV shows.
    me: String,
    limits: Mutex<(History, bool)>,
    /// The TVs' report_started taken.
    started: Mutex<Started>,
    /// Open connections by address (CONNS, CONNS_PER_ADDRESS), a global IPv6 one by its /64
    /// (luch_proto::addr::peer_key: one device has it whole).
    open: Mutex<HashMap<String, usize>>,
    /// How long the person is asked (`ASK`; a test's own).
    ask: Duration,
}

/// One connection counted while it lasts.
struct Open<'a>(&'a Mutex<HashMap<String, usize>>, String);

impl Drop for Open<'_> {
    fn drop(&mut self) {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = m.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                m.remove(&self.1);
            }
        }
    }
}

/// Lets the one question go when its connection ends, however it ends.
struct Asking<'a>(&'a Mutex<(History, bool)>);

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).1 = false;
    }
}

impl Asks {
    pub fn new(
        dir: PathBuf,
        ident: &pair::Identity,
        host: Arc<dyn Host>,
        me: String,
    ) -> io::Result<Arc<Self>> {
        Self::asking_for(dir, ident, host, me, ASK)
    }

    /// `new`, the person asked for `ask`.
    fn asking_for(
        dir: PathBuf,
        ident: &pair::Identity,
        host: Arc<dyn Host>,
        me: String,
        ask: Duration,
    ) -> io::Result<Arc<Self>> {
        Ok(Arc::new(Asks {
            dir,
            acceptor: ident.acceptor()?,
            host,
            me,
            limits: Mutex::new((History::default(), false)),
            started: Mutex::default(),
            open: Mutex::default(),
            ask,
        }))
    }

    /// The ask port: [`PORT`], else any free one.
    pub async fn bind() -> io::Result<TcpListener> {
        // IPv4 and IPv6 alike (PROTOCOL.md 4n).
        crate::listen_both(PORT).or_else(|_| crate::listen_both(0))
    }

    /// Takes TVs' requests on `listener` for as long as luchd runs.
    pub async fn serve(self: Arc<Self>, listener: TcpListener) {
        loop {
            let Ok((s, from)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            {
                let mut m = self.open.lock().unwrap_or_else(|e| e.into_inner());
                let all: usize = m.values().sum();
                let here = m.entry(luch_proto::addr::peer_key(from.ip())).or_default();
                if all >= CONNS || *here >= CONNS_PER_ADDRESS {
                    continue; // dropped: closed at once
                }
                *here += 1;
            }
            let me = self.clone();
            tokio::spawn(async move {
                let _open = Open(&me.open, luch_proto::addr::peer_key(from.ip()));
                if let Err(e) = me.one(s).await {
                    eprintln!("[luchd] a TV's request from {from}: {e}");
                }
            });
        }
    }

    /// Wall-clock seconds: the windows of the limits go on while the computer sleeps.
    fn now(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    async fn one(&self, s: TcpStream) -> io::Result<()> {
        let _ = s.set_nodelay(true);
        // The handshake and the request within one deadline.
        let (fp, mut rd, mut wr, first) = tokio::time::timeout(HELLO, async {
            let tls = self.acceptor.accept(s).await?;
            let fp = pair::client_fp(tls.get_ref().1)
                .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "no certificate"))?;
            let (rd, wr) = tokio::io::split(tls);
            let mut rd = BufReader::new(rd);
            let first = crate::read_msg(&mut rd)
                .await?
                .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "closed"))?;
            Ok::<_, io::Error>((fp, rd, wr, first))
        })
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "no TLS handshake and request in time",
            )
        })??;
        if first["t"] == ReportStarted::T {
            let fp_hex = pair::hex(&fp);
            self.report_started(&fp, &fp_hex, &ReportStarted::read(&first));
            // Nothing is answered: the TV is told nothing of what this computer does with it.
            return Ok(());
        }
        if first["t"] != ScreenRequest::T {
            let t = first["t"].as_str().unwrap_or("").to_string();
            crate::send(&mut wr, &json!({"t": "error", "code": "unknown", "for": t})).await?;
            return Ok(());
        }
        let req = ScreenRequest::read(&first);
        // The pin under the request's id, and that pin alone: an id is the TV's own claim, its key is not.
        let paired = pair::pinned_fp(&self.dir, &req.id) == Some(fp);
        let name = pair::pinned(&self.dir)
            .get(&req.id)
            .and_then(|v| v["name"].as_str().map(str::to_string))
            .filter(|n| !n.is_empty() && paired)
            .unwrap_or_else(|| req.name.clone());
        let name = clean_name(&name);
        let (setting, always) = setting(&self.dir, &req.id);
        let showing = paired && self.host.showing(&req.id).await;
        let key = pair::hex(&fp);
        let decision = {
            let mut l = self.limits.lock().unwrap_or_else(|e| e.into_inner());
            // A TV that is not paired leaves nothing behind (it gets not_paired whatever its history).
            let (asked, denied) = if paired {
                l.0.ages(&key, self.now())
            } else {
                (Vec::new(), Vec::new())
            };
            let d = rule::decide(&Facts {
                paired,
                setting,
                always,
                showing,
                asking_other: l.1,
                asked: &asked,
                denied: &denied,
            });
            if let Decision::Ask { .. } = d {
                l.1 = true;
                let now = self.now();
                l.0.asked(&key, now);
            }
            d
        };
        eprintln!(
            "[luchd] {name} asks for this screen: {}",
            match &decision {
                Decision::Yes { .. } => "yes".to_string(),
                Decision::No { reason, .. } => format!("no ({reason})"),
                Decision::Ask { .. } => "asking".to_string(),
            }
        );
        let Decision::Ask { always: offer } = decision else {
            let detail = self.detail(&decision, &name);
            crate::send(&mut wr, &rule::answer_line(&decision, detail.as_deref())).await?;
            if decision == (Decision::Yes { remembered: true }) {
                self.host.start(&req.id, &name);
            }
            return Ok(());
        };
        let _asking = Asking(&self.limits);
        crate::send(&mut wr, &rule::answer_line(&decision, None)).await?;
        // The TV saying anything more, or going, withdraws the request.
        let withdrawn = async {
            let mut one = [0u8; 1];
            let _ = rd.read(&mut one).await;
        };
        let person = tokio::select! {
            p = tokio::time::timeout(self.ask, self.host.ask(&req.id, &name, offer)) => p.unwrap_or(Person::Timeout),
            _ = withdrawn => {
                eprintln!("[luchd] {name} withdrew its request");
                return Ok(());
            }
        };
        let after = rule::answered(setting, always, person);
        if after.always != always || after.setting != setting {
            let _ = set(&self.dir, &req.id, after.setting, after.always);
        }
        if after.strike {
            let now = self.now();
            self.limits
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .0
                .denied(&key, now);
        }
        let detail = self.detail(&after.decision, &name);
        crate::send(
            &mut wr,
            &rule::answer_line(&after.decision, detail.as_deref()),
        )
        .await?;
        if let Decision::Yes { .. } = after.decision {
            self.host.start(&req.id, &name);
        }
        Ok(())
    }

    /// A TV's report_started: shown only from the TV whose certificate is pinned under its id, once per report id
    /// and at most 5 per TV in 10 minutes (luch_proto::report_files::started); anything else leaves nothing behind.
    fn report_started(&self, fp: &[u8; 32], key: &str, m: &ReportStarted) {
        let paired = luch_proto::report_files::is_report_id(&m.report)
            && pair::pinned_fp(&self.dir, &m.id).as_ref() == Some(fp);
        let now = self.now();
        let take = self
            .started
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take(key, &m.report, now, paired);
        if !take {
            return;
        }
        let name = pair::pinned(&self.dir)
            .get(&m.id)
            .and_then(|v| v["name"].as_str().map(str::to_string))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| m.name.clone());
        let name = clean_name(&name);
        eprintln!(
            "[luchd] {name} is reporting a problem ({})",
            luch_proto::report_files::number(&m.report)
        );
        self.host.report_started(&m.id, &name, &m.report);
    }

    /// Words for the TV's person with a refusal.
    fn detail(&self, d: &Decision, tv: &str) -> Option<String> {
        let me = &self.me;
        Some(match d {
            Decision::No {
                reason: "not_paired",
                ..
            } => format!(
                "{tv} is not paired with {me}: show something on it from {me} once, then ask again"
            ),
            Decision::No {
                reason: "never", ..
            } => {
                format!("{me} is set to never show its screen on {tv}")
            }
            Decision::No {
                reason: "denied", ..
            } => format!("Denied on {me}"),
            Decision::No { reason: "busy", .. } => format!("{me} is answering another request"),
            Decision::No {
                reason: "timeout", ..
            } => format!("Nobody answered on {me}"),
            Decision::No {
                reason: "dismissed",
                ..
            } => format!("The question was closed on {me}"),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::AsyncWriteExt;

    /// The person and the show, made of what the test wants.
    struct Fake {
        answer: Mutex<Option<Person>>,
        asked: Mutex<Vec<(String, bool)>>,
        dropped: AtomicUsize,
        started: Mutex<Vec<String>>,
        showing: Mutex<Vec<String>>,
        reported: Mutex<Vec<(String, String, String)>>,
    }

    struct Dropped<'a>(&'a AtomicUsize);
    impl Drop for Dropped<'_> {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl Host for Fake {
        fn showing(&self, tv: &str) -> BoxFuture<'_, bool> {
            let yes = self.showing.lock().unwrap().iter().any(|t| t == tv);
            Box::pin(async move { yes })
        }
        fn ask(&self, tv: &str, _name: &str, always: bool) -> BoxFuture<'_, Person> {
            self.asked.lock().unwrap().push((tv.to_string(), always));
            let answer = *self.answer.lock().unwrap();
            Box::pin(async move {
                let _d = Dropped(&self.dropped);
                match answer {
                    Some(p) => {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        p
                    }
                    None => std::future::pending().await,
                }
            })
        }
        fn start(&self, tv: &str, _name: &str) {
            self.started.lock().unwrap().push(tv.to_string());
        }
        fn report_started(&self, tv: &str, name: &str, report: &str) {
            self.reported
                .lock()
                .unwrap()
                .push((tv.into(), name.into(), report.into()));
        }
    }

    struct Rig {
        dir: PathBuf,
        port: u16,
        sender: Arc<pair::Identity>,
        tv: pair::Identity,
        fake: Arc<Fake>,
    }

    const TV: &str = "6f1c2a9e-4b7d-4e3a-9c21-0d5e8f7a6b13";

    /// The person asked for a minute: a test's TVs come and go within it however busy the machine is.
    async fn rig(answer: Option<Person>) -> Rig {
        rig_asking_for(answer, Duration::from_secs(60)).await
    }

    async fn rig_asking_for(answer: Option<Person>, ask: Duration) -> Rig {
        let dir = std::env::temp_dir().join(format!("luch-asks-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(dir.join("tv")).unwrap();
        let sender = Arc::new(pair::Identity::load(&dir).unwrap());
        let tv = pair::Identity::load(&dir.join("tv")).unwrap();
        let fake = Arc::new(Fake {
            answer: Mutex::new(answer),
            asked: Mutex::default(),
            dropped: AtomicUsize::new(0),
            started: Mutex::default(),
            showing: Mutex::default(),
            reported: Mutex::default(),
        });
        let asks = Asks::asking_for(
            dir.clone(),
            &sender,
            fake.clone(),
            "Linux Laptop".into(),
            ask,
        )
        .unwrap();
        let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(asks.serve(l));
        Rig {
            dir,
            port,
            sender,
            tv,
            fake,
        }
    }

    type Tls = tokio_rustls::client::TlsStream<TcpStream>;

    /// The TV's side: TLS with its certificate, the sender's checked against its pin, then the request.
    async fn request(r: &Rig, id: &str) -> BufReader<Tls> {
        let (connector, _) = r.tv.connector(Some(r.sender.fp)).unwrap();
        let s = TcpStream::connect(("127.0.0.1", r.port)).await.unwrap();
        let name = tokio_rustls::rustls::pki_types::ServerName::try_from("luch").unwrap();
        let mut tls = connector.connect(name, s).await.unwrap();
        let line = json!({"t": "screen_request", "id": id, "name": "Living room TV"});
        luch_proto::schema::assert_valid("screen_request", &line);
        tls.write_all(format!("{line}\n").as_bytes()).await.unwrap();
        BufReader::new(tls)
    }

    async fn answer(rd: &mut BufReader<Tls>) -> Value {
        let v = tokio::time::timeout(Duration::from_secs(5), crate::read_msg(rd))
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        luch_proto::schema::assert_valid("screen_answer", &v);
        v
    }

    /// The TV's side of 6d: TLS as for a request, the one line, then nothing comes back before the sender closes.
    async fn tell(r: &Rig, id: &str, report: &str) {
        let (connector, _) = r.tv.connector(Some(r.sender.fp)).unwrap();
        let s = TcpStream::connect(("127.0.0.1", r.port)).await.unwrap();
        let name = tokio_rustls::rustls::pki_types::ServerName::try_from("luch").unwrap();
        let mut tls = connector.connect(name, s).await.unwrap();
        let line = json!({"t": "report_started", "id": id, "name": "Living room TV", "report": report,
                          "app": "luch-android/0.6.3"});
        luch_proto::schema::assert_valid("report_started", &line);
        tls.write_all(format!("{line}\n").as_bytes()).await.unwrap();
        let mut rest = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), tls.read_to_end(&mut rest))
            .await
            .expect("the sender closes");
        assert!(
            rest.is_empty(),
            "answered {:?}",
            String::from_utf8_lossy(&rest)
        );
    }

    fn report(i: u32) -> String {
        format!("{i:032x}")
    }

    #[tokio::test]
    async fn a_paired_tvs_report_is_offered_once() {
        let r = rig(None).await;
        pair::pin(&r.dir, TV, &r.tv.fp, "Living room TV (pinned)").unwrap();
        tell(&r, TV, &report(1)).await;
        tell(&r, TV, &report(1)).await;
        assert_eq!(
            *r.fake.reported.lock().unwrap(),
            vec![(
                TV.to_string(),
                "Living room TV (pinned)".to_string(),
                report(1)
            )]
        );
        assert!(r.fake.asked.lock().unwrap().is_empty());
        fs::remove_dir_all(&r.dir).unwrap();
    }

    #[tokio::test]
    async fn a_report_from_a_tv_not_pinned_under_its_id_shows_nothing() {
        let r = rig(None).await;
        tell(&r, TV, &report(1)).await;
        pair::pin(&r.dir, "another-tv", &r.tv.fp, "Kitchen TV").unwrap();
        tell(&r, TV, &report(2)).await;
        assert!(r.fake.reported.lock().unwrap().is_empty());
        // Nothing was kept of them: paired now, the same reports are offered.
        pair::pin(&r.dir, TV, &r.tv.fp, "Living room TV").unwrap();
        tell(&r, TV, &report(1)).await;
        assert_eq!(r.fake.reported.lock().unwrap().len(), 1);
        fs::remove_dir_all(&r.dir).unwrap();
    }

    #[tokio::test]
    async fn at_most_five_reports_of_a_tv_in_ten_minutes() {
        let r = rig(None).await;
        pair::pin(&r.dir, TV, &r.tv.fp, "Living room TV").unwrap();
        for i in 0..7 {
            tell(&r, TV, &report(i)).await;
        }
        assert_eq!(r.fake.reported.lock().unwrap().len(), 5);
        // A screen request is answered as before: the reports are not its questions.
        let mut rd = request(&r, TV).await;
        assert_eq!(answer(&mut rd).await["answer"], "asking");
        fs::remove_dir_all(&r.dir).unwrap();
    }

    #[tokio::test]
    async fn another_first_line_is_unknown() {
        let r = rig(None).await;
        let (connector, _) = r.tv.connector(Some(r.sender.fp)).unwrap();
        let s = TcpStream::connect(("127.0.0.1", r.port)).await.unwrap();
        let name = tokio_rustls::rustls::pki_types::ServerName::try_from("luch").unwrap();
        let mut tls = connector.connect(name, s).await.unwrap();
        tls.write_all(b"{\"t\":\"hello\"}\n").await.unwrap();
        let mut rd = BufReader::new(tls);
        let v = crate::read_msg(&mut rd).await.unwrap().unwrap();
        assert_eq!(v, json!({"t": "error", "code": "unknown", "for": "hello"}));
        fs::remove_dir_all(&r.dir).unwrap();
    }

    #[tokio::test]
    async fn an_unpaired_tv_is_refused_and_nobody_is_asked() {
        let r = rig(Some(Person::Allow)).await;
        let mut rd = request(&r, TV).await;
        let a = answer(&mut rd).await;
        assert_eq!(
            (a["answer"].as_str(), a["reason"].as_str()),
            (Some("no"), Some("not_paired"))
        );
        assert!(a["detail"].as_str().unwrap().contains("Linux Laptop"));
        assert!(r.fake.asked.lock().unwrap().is_empty());
        assert!(r.fake.started.lock().unwrap().is_empty());
        fs::remove_dir_all(&r.dir).unwrap();
    }

    #[tokio::test]
    async fn a_pin_under_another_id_is_not_this_tv() {
        let r = rig(Some(Person::Allow)).await;
        pair::pin(&r.dir, "another-tv", &r.tv.fp, "Kitchen TV").unwrap();
        let mut rd = request(&r, TV).await;
        assert_eq!(answer(&mut rd).await["reason"], "not_paired");
        assert!(r.fake.asked.lock().unwrap().is_empty());
        fs::remove_dir_all(&r.dir).unwrap();
    }

    #[tokio::test]
    async fn allow_always_starts_now_and_answers_yes_unasked_later() {
        let r = rig(Some(Person::AllowAlways)).await;
        pair::pin(&r.dir, TV, &r.tv.fp, "Living room TV").unwrap();
        let mut rd = request(&r, TV).await;
        assert_eq!(answer(&mut rd).await["answer"], "asking");
        assert_eq!(
            answer(&mut rd).await,
            json!({"t": "screen_answer", "answer": "yes"})
        );
        assert_eq!(*r.fake.asked.lock().unwrap(), vec![(TV.to_string(), true)]);
        assert_eq!(*r.fake.started.lock().unwrap(), vec![TV.to_string()]);
        assert_eq!(setting(&r.dir, TV), (Setting::First, true));
        // Again: yes at once, nobody asked, the show started again.
        let mut rd = request(&r, TV).await;
        assert_eq!(
            answer(&mut rd).await,
            json!({"t": "screen_answer", "answer": "yes", "remembered": true})
        );
        assert_eq!(r.fake.asked.lock().unwrap().len(), 1);
        assert_eq!(r.fake.started.lock().unwrap().len(), 2);
        // Already showing on it: yes, nothing new started.
        r.fake.showing.lock().unwrap().push(TV.to_string());
        let mut rd = request(&r, TV).await;
        assert_eq!(answer(&mut rd).await["answer"], "yes");
        assert_eq!(r.fake.started.lock().unwrap().len(), 2);
        fs::remove_dir_all(&r.dir).unwrap();
    }

    #[tokio::test]
    async fn ask_every_time_offers_no_always_and_deny_starts_nothing() {
        let r = rig(Some(Person::Deny)).await;
        pair::pin(&r.dir, TV, &r.tv.fp, "Living room TV").unwrap();
        set(&r.dir, TV, Setting::Ask, false).unwrap();
        let mut rd = request(&r, TV).await;
        assert_eq!(answer(&mut rd).await["answer"], "asking");
        let a = answer(&mut rd).await;
        assert_eq!(
            (a["answer"].as_str(), a["reason"].as_str()),
            (Some("no"), Some("denied"))
        );
        assert_eq!(*r.fake.asked.lock().unwrap(), vec![(TV.to_string(), false)]);
        assert!(r.fake.started.lock().unwrap().is_empty());
        assert_eq!(setting(&r.dir, TV), (Setting::Ask, false));
        fs::remove_dir_all(&r.dir).unwrap();
    }

    #[tokio::test]
    async fn never_refuses_without_asking() {
        let r = rig(Some(Person::Allow)).await;
        pair::pin(&r.dir, TV, &r.tv.fp, "Living room TV").unwrap();
        set(&r.dir, TV, Setting::Never, true).unwrap();
        let mut rd = request(&r, TV).await;
        assert_eq!(answer(&mut rd).await["reason"], "never");
        assert!(r.fake.asked.lock().unwrap().is_empty());
        fs::remove_dir_all(&r.dir).unwrap();
    }

    #[tokio::test]
    async fn the_tv_going_takes_the_question_away_and_a_second_tv_is_busy_meanwhile() {
        let r = rig(None).await;
        pair::pin(&r.dir, TV, &r.tv.fp, "Living room TV").unwrap();
        let mut rd = request(&r, TV).await;
        assert_eq!(answer(&mut rd).await["answer"], "asking");
        // Another paired TV while the question is up.
        let other_dir = r.dir.join("other");
        fs::create_dir_all(&other_dir).unwrap();
        let other = pair::Identity::load(&other_dir).unwrap();
        pair::pin(&r.dir, "kitchen", &other.fp, "Kitchen TV").unwrap();
        let r2 = Rig {
            dir: r.dir.clone(),
            port: r.port,
            sender: r.sender.clone(),
            tv: other,
            fake: r.fake.clone(),
        };
        let mut rd2 = request(&r2, "kitchen").await;
        let a = answer(&mut rd2).await;
        assert_eq!(
            (a["reason"].as_str(), a["retry_s"].as_u64()),
            (Some("busy"), Some(30))
        );
        drop(rd);
        for _ in 0..50 {
            if r.fake.dropped.load(Ordering::SeqCst) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            r.fake.dropped.load(Ordering::SeqCst),
            1,
            "the question went"
        );
        assert!(r.fake.started.lock().unwrap().is_empty());
        // The question gone, the other TV is asked about.
        let mut rd2 = request(&r2, "kitchen").await;
        assert_eq!(answer(&mut rd2).await["answer"], "asking");
        fs::remove_dir_all(&r.dir).unwrap();
    }

    #[tokio::test]
    async fn nobody_answering_is_a_timeout() {
        let r = rig_asking_for(None, Duration::from_millis(500)).await;
        pair::pin(&r.dir, TV, &r.tv.fp, "Living room TV").unwrap();
        let mut rd = request(&r, TV).await;
        assert_eq!(answer(&mut rd).await["answer"], "asking");
        assert_eq!(answer(&mut rd).await["reason"], "timeout");
        assert_eq!(r.fake.dropped.load(Ordering::SeqCst), 1);
        fs::remove_dir_all(&r.dir).unwrap();
    }

    #[tokio::test]
    async fn three_denies_and_the_tv_is_not_asked_about_for_an_hour() {
        let r = rig(Some(Person::Deny)).await;
        pair::pin(&r.dir, TV, &r.tv.fp, "Living room TV").unwrap();
        for _ in 0..3 {
            let mut rd = request(&r, TV).await;
            assert_eq!(answer(&mut rd).await["answer"], "asking");
            assert_eq!(answer(&mut rd).await["reason"], "denied");
        }
        let mut rd = request(&r, TV).await;
        let a = answer(&mut rd).await;
        assert_eq!(a["reason"], "denied");
        assert!(a["retry_s"].as_u64().unwrap() > 3500);
        assert_eq!(r.fake.asked.lock().unwrap().len(), 3);
        fs::remove_dir_all(&r.dir).unwrap();
    }

    #[test]
    fn allow_always_belongs_to_the_pairing_it_was_given_under() {
        let dir = std::env::temp_dir().join(format!("luch-asks-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        pair::pin(&dir, TV, &[1; 32], "Living room TV").unwrap();
        set(&dir, TV, Setting::First, true).unwrap();
        assert_eq!(setting(&dir, TV), (Setting::First, true));
        // Paired again under its id with another key: asked again, the setting kept.
        pair::pin(&dir, TV, &[2; 32], "Living room TV").unwrap();
        assert_eq!(setting(&dir, TV), (Setting::First, false));
        set(&dir, TV, Setting::Never, false).unwrap();
        assert!(!dir.join("screen-asks.json.new").exists());
        assert_eq!(setting(&dir, TV), (Setting::Never, false));
        forget(&dir, TV).unwrap();
        assert_eq!(setting(&dir, TV), (Setting::First, false));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_tvs_name_is_one_short_line() {
        assert_eq!(clean_name("Living\nroom\u{7}TV"), "Living room TV");
        assert_eq!(clean_name(&"x".repeat(5000)).chars().count(), 200);
        assert_eq!(clean_name(" \t "), "A device");
    }

    #[tokio::test]
    async fn an_unpaired_certificate_leaves_no_history() {
        let r = rig(Some(Person::Allow)).await;
        for _ in 0..3 {
            let mut rd = request(&r, TV).await;
            assert_eq!(answer(&mut rd).await["reason"], "not_paired");
        }
        fs::remove_dir_all(&r.dir).unwrap();
    }

    // ---------- both ends: this computer's asker (asker.rs) against this answerer ----------

    use crate::asker::{self, State};
    use tokio::sync::mpsc;

    /// This computer asks `r`'s sender as its receiver, whose certificate is luch-recv's own.
    async fn ask_as_receiver(r: &Rig, say: &mpsc::UnboundedSender<State>) -> State {
        let recv = r.dir.join("recv");
        luch_recv::tls::Identity::load(&recv).unwrap();
        let me = pair::Identity::receiver(&recv).unwrap();
        let s = TcpStream::connect(("127.0.0.1", r.port)).await.unwrap();
        let request = ScreenRequest {
            id: TV.into(),
            name: "Office computer".into(),
            app: Some(luch_proto::APP.into()),
        };
        luch_proto::schema::assert_valid("screen_request", &request.to_value());
        asker::ask(s, &me, r.sender.fp, &request, say).await
    }

    fn pin_receiver(r: &Rig) {
        let fp = luch_recv::tls::Identity::load(&r.dir.join("recv"))
            .unwrap()
            .fp;
        pair::pin(&r.dir, TV, &fp, "Office computer").unwrap();
    }

    #[tokio::test]
    async fn a_computer_asks_and_is_told_the_answer() {
        for (person, reason) in [
            (Person::Allow, None),
            (Person::Deny, Some("denied")),
            (Person::Dismissed, Some("dismissed")),
        ] {
            let r = rig(Some(person)).await;
            pin_receiver(&r);
            let (say, mut said) = mpsc::unbounded_channel();
            let last = ask_as_receiver(&r, &say).await;
            assert_eq!(said.try_recv(), Ok(State::Asking));
            match (reason, last) {
                (None, State::Yes) => {}
                (Some(want), State::No { reason, .. }) => assert_eq!(reason, want),
                (_, other) => panic!("{person:?}: {other:?}"),
            }
            let started = r.fake.started.lock().unwrap().len();
            assert_eq!(started, usize::from(reason.is_none()));
            fs::remove_dir_all(&r.dir).unwrap();
        }
    }

    #[tokio::test]
    async fn a_computer_the_sender_does_not_know_is_told_so_and_nobody_is_asked() {
        let r = rig(Some(Person::Allow)).await;
        let (say, mut said) = mpsc::unbounded_channel();
        let last = ask_as_receiver(&r, &say).await;
        assert!(matches!(&last, State::No { reason, .. } if reason == "not_paired"));
        assert!(said.try_recv().is_err());
        assert!(r.fake.asked.lock().unwrap().is_empty());
        fs::remove_dir_all(&r.dir).unwrap();
    }

    #[tokio::test]
    async fn a_computer_that_cancels_takes_the_question_away() {
        let r = rig(None).await;
        pin_receiver(&r);
        let (say, mut said) = mpsc::unbounded_channel();
        tokio::select! {
            last = ask_as_receiver(&r, &say) => panic!("{last:?}"),
            s = said.recv() => assert_eq!(s, Some(State::Asking)),
        }
        // Dropped by the select: the connection closed.
        for _ in 0..100 {
            if r.fake.dropped.load(Ordering::SeqCst) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(r.fake.dropped.load(Ordering::SeqCst), 1);
        assert!(r.fake.started.lock().unwrap().is_empty());
        fs::remove_dir_all(&r.dir).unwrap();
    }
}
