//! The worker against a fake luchd on a peer-to-peer connection.

use std::{
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

use luch_gui::{
    bus::LuchProxy,
    messages::{Command, Event, SenderSettings},
    model::{Model, Show},
    receivers::Row,
    worker::{serve, Events},
};
use zbus::{object_server::SignalEmitter, Connection};

const PATH: &str = "/dev/luch/Luch1";

/// What the fake has been asked and what it answers, shared with the test.
#[derive(Default)]
struct State {
    mirroring: bool,
}

type Shared = Arc<Mutex<State>>;

struct FakeLuchd(Shared);

#[zbus::interface(name = "dev.luch.Luch1")]
impl FakeLuchd {
    fn refresh(&self) {}

    fn sources(&self) -> Vec<String> {
        vec!["fast".into(), "monitor".into()]
    }

    fn receivers(&self) -> Vec<Row> {
        let mirroring = self.0.lock().unwrap().mirroring;
        let none = String::new();
        vec![(
            "tv".into(),
            "Living room TV".into(),
            "Android TV".into(),
            none.clone(),
            none,
            0,
            false,
            mirroring,
        )]
    }

    #[zbus(property)]
    fn local_audio(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn watch_device(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn update_check(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn update(&self) -> String {
        r#"{"current":"0.5.2"}"#.into()
    }

    #[zbus(signal)]
    async fn receivers_changed(e: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn mirror_failed(e: &SignalEmitter<'_>, id: &str, reason: &str) -> zbus::Result<()>;
}

/// A worker connected to a fake luchd, and the model its events go into.
struct Rig {
    fake: Shared,
    server: Connection,
    commands: tokio::sync::mpsc::UnboundedSender<Command>,
    events: mpsc::Receiver<Event>,
    model: Model,
}

impl Rig {
    async fn new() -> Rig {
        let fake = Shared::default();
        let (a, b) = tokio::net::UnixStream::pair().unwrap();
        let server = zbus::connection::Builder::unix_stream(a)
            .server(zbus::Guid::generate())
            .unwrap()
            .p2p()
            .serve_at(PATH, FakeLuchd(fake.clone()))
            .unwrap()
            .build();
        let client = zbus::connection::Builder::unix_stream(b).p2p().build();
        let (server, client) = tokio::try_join!(server, client).unwrap();
        let luchd = LuchProxy::new(&client).await.unwrap();
        let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
        let (to, events) = mpsc::channel();
        let presence = futures_util::stream::iter([true]);
        tokio::spawn(serve(
            luchd,
            command_rx,
            presence,
            Events {
                to,
                wake: Arc::new(|| {}),
            },
        ));
        Rig {
            fake,
            server,
            commands,
            events,
            model: Model::default(),
        }
    }

    fn send(&self, commands: Vec<Command>) {
        for command in commands {
            self.commands.send(command).unwrap();
        }
    }

    /// Feeds events into the model (and does what it asks) until `done`, for at most five seconds.
    async fn until(&mut self, what: &str, done: impl Fn(&Model, &Shared) -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !done(&self.model, &self.fake) {
            assert!(Instant::now() < end, "never happened: {what}");
            while let Ok(event) = self.events.try_recv() {
                let commands = self.model.apply(event, Instant::now());
                self.send(commands);
            }
            self.model.tick(Instant::now());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn emitter(&self) -> SignalEmitter<'_> {
        SignalEmitter::new(&self.server, PATH).unwrap()
    }
}

#[tokio::test]
async fn learns_everything_when_luchd_appears() {
    let mut rig = Rig::new().await;
    rig.until("the first load", |m, _| {
        m.service == Some(true)
            && m.sources == ["fast", "monitor"]
            && m.receivers.len() == 1
            && m.sender
                == Some(SenderSettings {
                    local_audio: true,
                    watch_device: false,
                    update_check: true,
                })
            && m.update.current == "0.5.2"
    })
    .await;
}

#[tokio::test]
async fn follows_the_signals() {
    let mut rig = Rig::new().await;
    rig.until("the list", |m, _| m.receivers.len() == 1).await;

    rig.fake.lock().unwrap().mirroring = true;
    FakeLuchd::receivers_changed(&rig.emitter()).await.unwrap();
    rig.until("a show started elsewhere", |m, _| {
        matches!(m.show("tv"), Some(Show::Showing(_)))
    })
    .await;

    FakeLuchd::mirror_failed(&rig.emitter(), "tv", "receiver went away")
        .await
        .unwrap();
    rig.until("the failure", |m, _| {
        m.show("tv") == Some(&Show::Failed("receiver went away".into()))
    })
    .await;
}
