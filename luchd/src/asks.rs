//! A TV asking for this computer's screen (PROTOCOL.md 4n, in luch-android): the ask port, announced as `ask=<port>`
//! in this sender's `_luchsrc._tcp` TXT. A TV connects over TLS with the certificate it paired with, says
//! `screen_request`, and is answered by `luch_proto::screen_ask` from its pin, the person's setting for it and the
//! limits; a question goes to the person through the [`Host`] (a notification, luchctl), and a yes starts the usual
//! mirror. Nothing is shown and nobody is asked for a TV whose certificate is not the one pinned under its id.
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures_util::future::BoxFuture;
use luch_proto::msg::{Message, ScreenRequest};
use luch_proto::screen_ask::{self as rule, Decision, Facts, History, Person, Setting};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::{TcpListener, TcpStream},
};

use crate::pair;

/// The port asked for first; any free one when it is taken.
pub const PORT: u16 = 47804;
/// The TLS handshake and the request must come this fast.
const HELLO: Duration = Duration::from_secs(5);
/// How long the person is asked.
const ASK: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(rule::ASK_S)
};

/// What the ask port needs from luchd: whether it shows its screen on a TV, the question to the person, and the
/// show itself.
pub trait Host: Send + Sync + 'static {
    fn showing(&self, tv: &str) -> BoxFuture<'_, bool>;
    /// The question for `name` (`always`: with Allow always). Dropped when the TV withdraws the request or nobody
    /// answers in time: it then takes its question away.
    fn ask(&self, tv: &str, name: &str, always: bool) -> BoxFuture<'_, Person>;
    /// Starts showing this screen on the TV, as Mirror does, and says so while it shows.
    fn start(&self, tv: &str, name: &str);
}

// ---------- the person's setting per TV ----------

/// ~/.config/luch/screen-asks.json: receiver id -> {"setting": "first"|"ask"|"never", "always": bool}.
fn settings(dir: &Path) -> HashMap<String, Value> {
    fs::read(dir.join("screen-asks.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// The setting for a TV and whether Allow always was chosen for it.
pub fn setting(dir: &Path, tv: &str) -> (Setting, bool) {
    let all = settings(dir);
    let Some(v) = all.get(tv) else {
        return (Setting::First, false);
    };
    (
        v["setting"]
            .as_str()
            .and_then(Setting::parse)
            .unwrap_or_default(),
        v["always"].as_bool().unwrap_or(false),
    )
}

pub fn set(dir: &Path, tv: &str, setting: Setting, always: bool) -> io::Result<()> {
    let mut all = settings(dir);
    all.insert(
        tv.to_string(),
        json!({"setting": setting.as_str(), "always": always}),
    );
    fs::write(
        dir.join("screen-asks.json"),
        serde_json::to_vec_pretty(&all)?,
    )
}

/// Forgetting a TV's pairing forgets its setting.
pub fn forget(dir: &Path, tv: &str) -> io::Result<()> {
    let mut all = settings(dir);
    if all.remove(tv).is_some() {
        fs::write(
            dir.join("screen-asks.json"),
            serde_json::to_vec_pretty(&all)?,
        )?;
    }
    Ok(())
}

// ---------- the port ----------

/// The questions under way and every TV's history, shared by all connections.
pub struct Asks {
    dir: PathBuf,
    acceptor: tokio_rustls::TlsAcceptor,
    host: Arc<dyn Host>,
    /// This computer's name, for the words a TV shows.
    me: String,
    limits: Mutex<(History, bool)>,
    start: Instant,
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
        Ok(Arc::new(Asks {
            dir,
            acceptor: ident.acceptor()?,
            host,
            me,
            limits: Mutex::new((History::default(), false)),
            start: Instant::now(),
        }))
    }

    /// The ask port: [`PORT`], else any free one.
    pub async fn bind() -> io::Result<TcpListener> {
        match TcpListener::bind(("0.0.0.0", PORT)).await {
            Ok(l) => Ok(l),
            Err(_) => TcpListener::bind(("0.0.0.0", 0)).await,
        }
    }

    /// Takes TVs' requests on `listener` for as long as luchd runs.
    pub async fn serve(self: Arc<Self>, listener: TcpListener) {
        loop {
            let Ok((s, from)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            let me = self.clone();
            tokio::spawn(async move {
                if let Err(e) = me.one(s).await {
                    eprintln!("[luchd] screen request from {from}: {e}");
                }
            });
        }
    }

    fn now(&self) -> u64 {
        self.start.elapsed().as_secs()
    }

    async fn one(&self, s: TcpStream) -> io::Result<()> {
        let _ = s.set_nodelay(true);
        let tls = tokio::time::timeout(HELLO, self.acceptor.accept(s))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "no TLS handshake"))??;
        let fp = pair::client_fp(tls.get_ref().1)
            .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "no certificate"))?;
        let (rd, mut wr) = tokio::io::split(tls);
        let mut rd = BufReader::new(rd);
        let first = tokio::time::timeout(HELLO, crate::read_msg(&mut rd))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "no request"))??
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "closed"))?;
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
        let (setting, always) = setting(&self.dir, &req.id);
        let showing = paired && self.host.showing(&req.id).await;
        let key = pair::hex(&fp);
        let decision = {
            let mut l = self.limits.lock().unwrap_or_else(|e| e.into_inner());
            let (asked, denied) = l.0.ages(&key, self.now());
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
            let mut junk = String::new();
            let _ = rd.read_line(&mut junk).await;
        };
        let person = tokio::select! {
            p = tokio::time::timeout(ASK, self.host.ask(&req.id, &name, offer)) => p.unwrap_or(Person::Timeout),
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
    }

    struct Rig {
        dir: PathBuf,
        port: u16,
        sender: Arc<pair::Identity>,
        tv: pair::Identity,
        fake: Arc<Fake>,
    }

    const TV: &str = "6f1c2a9e-4b7d-4e3a-9c21-0d5e8f7a6b13";

    async fn rig(answer: Option<Person>) -> Rig {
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
        });
        let asks = Asks::new(dir.clone(), &sender, fake.clone(), "Linux Laptop".into()).unwrap();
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
        let r = rig(None).await;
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
}
