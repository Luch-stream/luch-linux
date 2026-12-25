//! "May Living room TV control this computer?": a notification with three answers, and the same question for a panel that
//! shows it itself (panel.rs). The first answer counts; none in time is a no.

use std::{collections::HashMap, future::Future, time::Duration};

use futures_util::StreamExt;
use zbus::{zvariant, Connection, MatchRule, MessageStream};

use super::panel::Panel;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Once,
    Always,
    No,
}

impl Answer {
    /// The `grant` of the `input` message (PROTOCOL.md 4i).
    pub fn grant(self) -> &'static str {
        match self {
            Answer::Once => "once",
            Answer::Always => "always",
            Answer::No => "no",
        }
    }

    /// An answer by its name, as a notification's button and a panel give it.
    pub fn of(name: &str) -> Option<Self> {
        [Answer::Once, Answer::Always, Answer::No]
            .into_iter()
            .find(|a| a.grant() == name)
    }
}

pub const TIMEOUT: Duration = Duration::from_secs(60);
pub const CHOICES_FILE: &str = "input";

/// What a saved choice means for a new session: `always` grants at once, anything else asks.
pub fn remembered(saved: Option<&str>) -> Option<Answer> {
    (saved == Some("always")).then_some(Answer::Always)
}

/// Asks the person through the notification server and a panel (where there is one) and waits for a button, the timeout
/// or `gone` (the show ended: nothing is left to allow).
pub async fn ask(
    conn: &Connection,
    panel: &Panel,
    receiver: &str,
    devices: &[String],
    timeout: Duration,
    gone: impl Future<Output = ()>,
) -> Answer {
    let (_open, mut on_panel) = panel.ask(receiver, devices);
    let shown = Shown::show(conn, receiver, devices).await;
    let by_panel = async { (&mut on_panel).await.unwrap_or(Answer::No) };
    let by_notification = async {
        match &shown {
            Some(s) => s.answer().await,
            // No notification server (a Steam Deck's Game Mode): the panel's answer, where one asks.
            None if panel.there() => std::future::pending().await,
            None => Answer::No,
        }
    };
    let answer = tokio::select! {
        biased;
        a = by_panel => a,
        a = by_notification => a,
        _ = gone => Answer::No,
        _ = tokio::time::sleep(timeout) => Answer::No,
    };
    if let Some(s) = shown {
        s.close().await;
    }
    answer
}

/// The notification on the screen.
struct Shown {
    proxy: zbus::Proxy<'static>,
    signals: tokio::sync::Mutex<MessageStream>,
    id: u32,
}

impl Shown {
    /// `None` when there is nobody to show it.
    async fn show(conn: &Connection, receiver: &str, devices: &[String]) -> Option<Self> {
        let what = if devices.is_empty() {
            "input".to_string()
        } else {
            devices.join(", ")
        };
        let proxy = zbus::Proxy::new(
            conn,
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
        )
        .await
        .ok()?;
        // Listen before asking: a quick click must not be missed.
        let rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("org.freedesktop.Notifications")
            .and_then(|b| b.path("/org/freedesktop/Notifications"))
            .map(|b| b.build())
            .ok()?;
        let signals = MessageStream::for_match_rule(rule, conn, Some(16))
            .await
            .ok()?;
        let mut hints: HashMap<&str, zvariant::Value> = HashMap::new();
        hints.insert("urgency", zvariant::Value::U8(2));
        hints.insert("resident", zvariant::Value::Bool(true));
        let actions = vec![
            "once",
            "Allow once",
            "always",
            "Always allow",
            "no",
            "Don't allow",
        ];
        let summary = format!("May {receiver} control this computer?");
        let body = format!(
            "It wants to use its {what} on this desktop. You can take it back from the Luch menu."
        );
        let id: zbus::Result<u32> = proxy
            .call(
                "Notify",
                &(
                    "Luch",
                    0u32,
                    "input-touchscreen",
                    summary.as_str(),
                    body.as_str(),
                    actions,
                    hints,
                    0i32,
                ),
            )
            .await;
        match id {
            Ok(id) => Some(Shown {
                proxy,
                signals: signals.into(),
                id,
            }),
            Err(e) => {
                eprintln!("[luchd] input: notification: {e}");
                None
            }
        }
    }

    /// The button pressed; dismissed without one is a no.
    async fn answer(&self) -> Answer {
        let mut signals = self.signals.lock().await;
        while let Some(Ok(m)) = signals.next().await {
            let member = m
                .header()
                .member()
                .map(|m| m.to_string())
                .unwrap_or_default();
            match member.as_str() {
                "ActionInvoked" => {
                    if let Ok((nid, action)) = m.body().deserialize::<(u32, String)>() {
                        if nid == self.id {
                            return Answer::of(&action).unwrap_or(Answer::No);
                        }
                    }
                }
                "NotificationClosed"
                    if m.body()
                        .deserialize::<(u32, u32)>()
                        .is_ok_and(|(nid, _)| nid == self.id) =>
                {
                    return Answer::No;
                }
                _ => {}
            }
        }
        Answer::No
    }

    async fn close(self) {
        let _ = self
            .proxy
            .call::<_, _, ()>("CloseNotification", &(self.id,))
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn only_always_is_remembered() {
        assert_eq!(remembered(Some("always")), Some(Answer::Always));
        assert_eq!(remembered(Some("ask")), None);
        assert_eq!(remembered(None), None);
    }

    type Seen = Arc<Mutex<Vec<(String, Vec<String>)>>>;

    /// A notification server that clicks the given action on our question. Other tests' notifications may come
    /// to it too: they get their own ids and no click.
    struct FakeNotifications {
        click: Arc<Mutex<Option<&'static str>>>,
        seen: Seen,
        next: std::sync::atomic::AtomicU32,
    }

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl FakeNotifications {
        #[allow(clippy::too_many_arguments)]
        async fn notify(
            &self,
            _app: String,
            _replaces: u32,
            _icon: String,
            summary: String,
            _body: String,
            actions: Vec<String>,
            _hints: HashMap<String, zvariant::OwnedValue>,
            _timeout: i32,
            #[zbus(signal_emitter)] e: zbus::object_server::SignalEmitter<'_>,
        ) -> u32 {
            let id = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            let ours = summary.starts_with("May ");
            if !ours {
                return id;
            }
            self.seen.lock().unwrap().push((summary, actions));
            let click = *self.click.lock().unwrap();
            if let Some(a) = click {
                let e = e.to_owned();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    let _ = Self::action_invoked(&e, id, a).await;
                });
            }
            id
        }

        async fn close_notification(&self, _id: u32) {}

        #[zbus(signal)]
        async fn action_invoked(
            e: &zbus::object_server::SignalEmitter<'_>,
            id: u32,
            action: &str,
        ) -> zbus::Result<()>;
    }

    /// `None` when a real notification server already owns the name, as on a desktop's own session bus.
    async fn serve() -> Option<(Connection, Seen, Arc<Mutex<Option<&'static str>>>)> {
        let (seen, click) = (Seen::default(), Arc::new(Mutex::new(None)));
        let fake = FakeNotifications {
            click: click.clone(),
            seen: seen.clone(),
            next: Default::default(),
        };
        let conn = match zbus::connection::Builder::session()
            .unwrap()
            .name("org.freedesktop.Notifications")
            .unwrap()
            // Never the desktop's own server's place, even one that allows it (zbus asks for it by default).
            .allow_name_replacements(false)
            .replace_existing_names(false)
            .serve_at("/org/freedesktop/Notifications", fake)
            .unwrap()
            .build()
            .await
        {
            Ok(conn) => conn,
            Err(zbus::Error::NameTaken) => return None,
            Err(e) => panic!("the fake notification server did not start: {e}"),
        };
        Some((conn, seen, click))
    }

    async fn answer_on(p: &Panel, a: Answer) {
        let said = p.next(0, Duration::from_secs(5)).await;
        assert!(p.answer(said["question"].as_u64().unwrap() as u32, a));
    }

    /// Game Mode: a bus where nobody shows notifications (a peer connection of our own: no server's name on it).
    #[tokio::test]
    async fn without_a_notification_server_the_panel_asks_and_without_a_panel_it_is_a_no() {
        let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
        let guid = zbus::Guid::generate();
        let server = zbus::connection::Builder::unix_stream(theirs)
            .server(guid)
            .unwrap()
            .p2p();
        let client = zbus::connection::Builder::unix_stream(ours).p2p();
        let (me, server) = tokio::join!(client.build(), server.build());
        let (me, server) = (me.unwrap(), server.unwrap());
        server.object_server(); // answers every call: no such object
        let long = Duration::from_secs(20);
        let p = Panel::new();
        let t = std::time::Instant::now();
        let a = ask(&me, &p, "TV", &[], long, std::future::pending()).await;
        assert_eq!(a, Answer::No);
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "nobody to ask: at once"
        );
        let (a, _) = tokio::join!(
            async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                ask(&me, &p, "TV", &[], long, std::future::pending()).await
            },
            answer_on(&p, Answer::Always)
        );
        assert_eq!(a, Answer::Always);
    }

    /// Runs on the private session bus of `dbus-run-session -- cargo test`. Skipped where a notification server
    /// already owns the name, as on a desktop's own session bus.
    #[tokio::test]
    async fn the_person_is_asked_and_the_button_decides() {
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
            eprintln!("no session bus: skipped");
            return;
        }
        let Some((_server, seen, click)) = serve().await else {
            eprintln!("a notification server is already running: skipped, use dbus-run-session");
            return;
        };
        *click.lock().unwrap() = Some("always");
        let me = Connection::session().await.unwrap();
        let a = ask(
            &me,
            &Panel::new(),
            "Living room TV",
            &["touch".into(), "keyboard".into()],
            Duration::from_secs(5),
            std::future::pending(),
        )
        .await;
        assert_eq!(a, Answer::Always);
        let (summary, actions) = seen.lock().unwrap()[0].clone();
        assert_eq!(summary, "May Living room TV control this computer?");
        assert_eq!(
            actions
                .iter()
                .step_by(2)
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["once", "always", "no"]
        );

        // Nobody answers: no.
        *click.lock().unwrap() = None;
        let p = Panel::new();
        let short = Duration::from_millis(200);
        let a = ask(&me, &p, "TV", &[], short, std::future::pending()).await;
        assert_eq!(a, Answer::No);

        // A panel's answer counts with the notification still up, and the end of the show ends the question.
        let long = Duration::from_secs(20);
        let (a, _) = tokio::join!(
            ask(&me, &p, "TV", &[], long, std::future::pending()),
            answer_on(&p, Answer::Once)
        );
        assert_eq!(a, Answer::Once);
        let a = ask(&me, &p, "TV", &[], long, async {}).await;
        assert_eq!(a, Answer::No);
        assert_eq!(p.next(0, Duration::ZERO).await, serde_json::json!({}));
    }
}
