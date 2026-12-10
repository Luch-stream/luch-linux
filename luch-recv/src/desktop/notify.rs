//! The desktop's notifications (org.freedesktop.Notifications on the session bus), or the log when there are none.

use super::{spaced, Answer, Asked, Prompt};
use futures_util::StreamExt;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc::UnboundedSender;
use zbus::{zvariant::Value as ZValue, Connection, MatchRule, MessageStream};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

/// The desktop's notifications, or the log when there are none.
pub struct Desktop {
    bus: Option<Bus>,
}

struct Bus {
    conn: Connection,
    /// The server shows buttons (GNOME, KDE, most others); without them nothing can be asked.
    actions: bool,
    waiting: Arc<Mutex<HashMap<u32, UnboundedSender<Answer>>>>,
    shown: Arc<Mutex<HashMap<String, u32>>>,
    /// What `tell` put up, by key, for `untell`.
    told: Mutex<HashMap<String, Arc<Mutex<Notice>>>>,
    /// The runtime the bus was opened on: a notification is asked from threads without one (the window's input
    /// thread, "luch-recv-input"), where `tokio::spawn` panics (LUCH-4K).
    rt: tokio::runtime::Handle,
}

impl Desktop {
    /// Only the log.
    pub fn none() -> Desktop {
        Desktop { bus: None }
    }

    /// The session bus's notification server, when there is one.
    pub async fn connect() -> Desktop {
        match Bus::connect().await {
            Ok(b) => {
                eprintln!(
                    "[luch-recv] desktop notifications{}",
                    if b.actions {
                        ""
                    } else {
                        " without buttons: nothing can be allowed there"
                    }
                );
                Desktop { bus: Some(b) }
            }
            Err(e) => {
                eprintln!("[luch-recv] no desktop notifications ({e}): codes go to this log only");
                Desktop::none()
            }
        }
    }

    pub fn can_ask(&self) -> bool {
        self.bus.as_ref().is_some_and(|b| b.actions)
    }
}

impl Bus {
    async fn connect() -> zbus::Result<Bus> {
        Bus::on(Connection::session().await?).await
    }

    /// The notification server at the other end of `conn`.
    async fn on(conn: Connection) -> zbus::Result<Bus> {
        let caps: Vec<String> = conn
            .call_method(Some(NAME), PATH, Some(NAME), "GetCapabilities", &())
            .await?
            .body()
            .deserialize()?;
        let waiting: Arc<Mutex<HashMap<u32, UnboundedSender<Answer>>>> = Arc::default();
        let rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(NAME)?
            .path(PATH)?
            .build();
        let mut stream = MessageStream::for_match_rule(rule, &conn, None).await?;
        let w = waiting.clone();
        tokio::spawn(async move {
            while let Some(Ok(m)) = stream.next().await {
                let h = m.header();
                let member = h.member().map(|m| m.to_string()).unwrap_or_default();
                let answer = match member.as_str() {
                    "ActionInvoked" => {
                        m.body().deserialize::<(u32, String)>().ok().map(|(id, a)| {
                            (
                                id,
                                if a == "allow" {
                                    Answer::Allow
                                } else {
                                    Answer::Deny
                                },
                            )
                        })
                    }
                    // 2: dismissed by the person. Expiring (1) or our own close (3) answer nothing.
                    "NotificationClosed" => m
                        .body()
                        .deserialize::<(u32, u32)>()
                        .ok()
                        .filter(|(_, why)| *why == 2)
                        .map(|(id, _)| (id, Answer::Dismissed)),
                    _ => None,
                };
                if let Some((id, a)) = answer {
                    if let Some(tx) = w.lock().unwrap().get(&id) {
                        let _ = tx.send(a);
                    }
                }
            }
        });
        Ok(Bus {
            conn,
            actions: caps.iter().any(|c| c == "actions"),
            waiting,
            shown: Arc::default(),
            told: Mutex::default(),
            rt: tokio::runtime::Handle::current(),
        })
    }

    /// Shows a notification; with `answers` its buttons and closing go there. Returns at once: the id follows.
    fn notify(
        &self,
        replaces: Option<String>,
        summary: String,
        body: String,
        actions: Vec<&'static str>,
        answers: Option<UnboundedSender<Answer>>,
        sticky: bool,
    ) -> Arc<Mutex<Notice>> {
        let notice = Arc::new(Mutex::new(Notice::default()));
        let (conn, waiting, shown, n) = (
            self.conn.clone(),
            self.waiting.clone(),
            self.shown.clone(),
            notice.clone(),
        );
        self.rt.spawn(async move {
            let old = replaces
                .as_ref()
                .and_then(|k| shown.lock().unwrap().get(k).copied())
                .unwrap_or(0);
            let mut hints: HashMap<&str, ZValue> = HashMap::new();
            // A question, or words that stay until taken down (no_picture).
            let asking = answers.is_some() || sticky;
            if asking {
                // Stays up until answered: critical urgency, and resident where the server knows it.
                hints.insert("urgency", ZValue::U8(2));
                hints.insert("resident", ZValue::Bool(true));
            }
            hints.insert("desktop-entry", ZValue::from("luch-recv"));
            let args = (
                "Luch",
                old,
                "video-display",
                summary.as_str(),
                body.as_str(),
                actions,
                hints,
                if asking { 0i32 } else { -1 },
            );
            let id: u32 = match conn
                .call_method(Some(NAME), PATH, Some(NAME), "Notify", &args)
                .await
                .and_then(|r| r.body().deserialize())
            {
                Ok(id) => id,
                Err(e) => {
                    eprintln!("[luch-recv] notification failed: {e}");
                    return;
                }
            };
            if let Some(k) = replaces {
                shown.lock().unwrap().insert(k, id);
            }
            let closed = {
                let mut n = n.lock().unwrap();
                n.id = Some(id);
                n.closed
            };
            if let Some(tx) = answers {
                waiting.lock().unwrap().insert(id, tx);
            }
            if closed {
                close(&conn, &waiting, id).await;
            }
        });
        notice
    }

    fn closer(&self, notice: Arc<Mutex<Notice>>) -> Box<dyn FnOnce() + Send> {
        let (conn, waiting, rt) = (self.conn.clone(), self.waiting.clone(), self.rt.clone());
        Box::new(move || {
            let id = {
                let mut n = notice.lock().unwrap();
                n.closed = true;
                n.id
            };
            if let Some(id) = id {
                rt.spawn(async move { close(&conn, &waiting, id).await });
            }
        })
    }
}

#[derive(Default)]
struct Notice {
    id: Option<u32>,
    /// Taken down before the server gave its id: closed as soon as it does.
    closed: bool,
}

async fn close(conn: &Connection, waiting: &Mutex<HashMap<u32, UnboundedSender<Answer>>>, id: u32) {
    waiting.lock().unwrap().remove(&id);
    let _ = conn
        .call_method(Some(NAME), PATH, Some(NAME), "CloseNotification", &(id,))
        .await;
}

impl Desktop {
    /// Says something under `key`; `sticky`: it stays up, critical (shown over a fullscreen window), until untold.
    fn say(&self, key: &str, summary: &str, body: &str, sticky: bool) {
        eprintln!(
            "[luch-recv] {summary}{}{body}",
            if body.is_empty() { "" } else { ": " }
        );
        if let Some(b) = &self.bus {
            let n = b.notify(
                Some(key.to_string()),
                summary.to_string(),
                body.to_string(),
                vec![],
                None,
                sticky,
            );
            b.told.lock().unwrap().insert(key.to_string(), n);
        }
    }
}

impl Prompt for Desktop {
    fn code(&self, sender: &str, code: &str) -> Asked {
        let code = spaced(code);
        eprintln!("[luch-recv] {sender} wants to pair: type the code {code} on it");
        let Some(b) = &self.bus else {
            return Asked::new(None).0;
        };
        let (mut asked, tx) = Asked::new(None);
        let n = b.notify(
            None,
            format!("{sender} wants to connect"),
            format!("Type the code on it: {code}"),
            if b.actions {
                vec!["deny", "Deny"]
            } else {
                vec![]
            },
            Some(tx),
            false,
        );
        asked.on_close(b.closer(n));
        asked
    }

    fn ask(&self, sender: &str, question: &str) -> Option<Asked> {
        let b = self.bus.as_ref().filter(|b| b.actions)?;
        eprintln!("[luch-recv] asking on the desktop: {sender} {question}");
        let (mut asked, tx) = Asked::new(None);
        let n = b.notify(
            None,
            format!("{sender} {question}"),
            String::new(),
            vec!["allow", "Allow", "deny", "Deny"],
            Some(tx),
            false,
        );
        asked.on_close(b.closer(n));
        Some(asked)
    }

    fn tell(&self, key: &str, summary: &str, body: &str) {
        self.say(key, summary, body, false);
    }

    fn tell_until_untold(&self, key: &str, summary: &str, body: &str) {
        self.say(key, summary, body, true);
    }

    fn untell(&self, key: &str) {
        let Some(b) = &self.bus else { return };
        // The notice as `tell` left it: closed once the server has given its id, if it has not yet.
        let told = b.told.lock().unwrap().remove(key);
        if let Some(n) = told {
            b.closer(n)();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn without_a_desktop_nothing_is_asked_and_the_code_waits() {
        let d = Desktop::none();
        assert!(d.ask("Linux Laptop", "wants to connect").is_none());
        let mut shown = d.code("Linux Laptop", "123456");
        assert!(
            shown.answers.try_recv().is_err(),
            "no answer: the code stays until the sender is done"
        );
    }

    /// A notification server on a private connection: what it was asked to show, and the ids it was asked to close.
    struct Server(
        Arc<Mutex<Vec<String>>>,
        Arc<Mutex<Vec<u32>>>,
        Arc<Mutex<Vec<(u8, i32)>>>,
    );

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl Server {
        fn get_capabilities(&self) -> Vec<String> {
            vec!["actions".into(), "body".into()]
        }

        #[allow(clippy::too_many_arguments)]
        fn notify(
            &self,
            _app: String,
            _replaces: u32,
            _icon: String,
            summary: String,
            _body: String,
            _actions: Vec<String>,
            hints: HashMap<String, zbus::zvariant::OwnedValue>,
            timeout: i32,
        ) -> u32 {
            let urgency = hints
                .get("urgency")
                .and_then(|u| u8::try_from(u).ok())
                .unwrap_or(1);
            self.2.lock().unwrap().push((urgency, timeout));
            let mut shown = self.0.lock().unwrap();
            shown.push(summary);
            shown.len() as u32
        }

        fn close_notification(&self, id: u32) {
            self.1.lock().unwrap().push(id);
        }
    }

    /// A desktop on a private notification server: what it shows, what it closes, and the server's connection.
    async fn private_desktop() -> (
        Desktop,
        Arc<Mutex<Vec<String>>>,
        Arc<Mutex<Vec<u32>>>,
        Arc<Mutex<Vec<(u8, i32)>>>,
        Connection,
    ) {
        let (a, b) = tokio::net::UnixStream::pair().unwrap();
        let (shown, closed, how) = (
            Arc::new(Mutex::new(Vec::new())),
            Arc::new(Mutex::new(Vec::new())),
            Arc::new(Mutex::new(Vec::new())),
        );
        let guid = zbus::Guid::generate();
        let server = zbus::connection::Builder::unix_stream(a)
            .server(guid)
            .unwrap()
            .p2p()
            .serve_at(PATH, Server(shown.clone(), closed.clone(), how.clone()))
            .unwrap()
            .build();
        let client = zbus::connection::Builder::unix_stream(b).p2p().build();
        let (server, client) = tokio::join!(server, client);
        let d = Desktop {
            bus: Some(Bus::on(client.unwrap()).await.unwrap()),
        };
        (d, shown, closed, how, server.unwrap())
    }

    /// Words told and taken down at once (a session's "no picture" when its picture comes): the notification is
    /// closed even when the server had not yet given its id; one never told closes nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn what_was_told_can_be_taken_down() {
        let (d, shown, closed, how, _server) = private_desktop().await;
        d.untell("no_picture");
        d.tell_until_untold(
            "no_picture",
            "Sound comes from Pixel, but no picture yet.",
            "",
        );
        d.untell("no_picture");
        for _ in 0..100 {
            if !closed.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(shown.lock().unwrap().len(), 1);
        assert_eq!(*closed.lock().unwrap(), [1], "the id the server gave it");
        assert_eq!(
            *how.lock().unwrap(),
            [(2, 0)],
            "critical, never expiring: it stays, over a fullscreen window too, until taken down"
        );
    }

    /// LUCH-4K: the window's input thread (no runtime of its own) says something; it is shown, nothing panics.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_thread_without_a_runtime_can_tell() {
        let (d, shown, _closed, _how, _server) = private_desktop().await;
        assert!(d.can_ask());
        let d = Arc::new(d);
        let t = d.clone();
        std::thread::Builder::new()
            .name("luch-recv-input".into())
            .spawn(move || {
                t.tell("input", "Keys go to Linux Laptop", "");
                drop(t.code("Linux Laptop", "123456"));
            })
            .unwrap()
            .join()
            .expect("told from a thread without a runtime");
        for _ in 0..100 {
            if shown.lock().unwrap().len() == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        // Each goes on a task of its own: in either order.
        let mut got = shown.lock().unwrap().clone();
        got.sort();
        assert_eq!(
            got,
            ["Keys go to Linux Laptop", "Linux Laptop wants to connect"]
        );
    }
}
