//! The worker against a fake luchd on a peer-to-peer connection.

use std::{
    io::{BufRead, BufReader},
    process::{Child, Stdio},
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

use luch_gui::{
    messages::{Command, Event, GroupRequest, SenderSettings},
    model::{Casting, GroupError, Model, Show},
    receivers::Row,
    single::{self, Action, Asked, Claim},
    worker::{proxy, serve, session, Events},
};
use zbus::{fdo, object_server::SignalEmitter, Connection};

const PATH: &str = "/dev/luch/Luch1";

/// What the fake has been asked and what it answers, shared with the test.
#[derive(Default)]
struct State {
    calls: Vec<String>,
    mirroring: bool,
    stats: String,
    watch_device: bool,
    /// Holds `Mirror` back, as connecting does, until notified.
    connecting: Option<Arc<tokio::sync::Notify>>,
    /// What the fake says its version is.
    version: &'static str,
    /// The code the receiver shows; `None` once paired (or never asked to be).
    code: Option<&'static str>,
    /// A second receiver is listed, for groups.
    den: bool,
    local_in_step: bool,
    /// What the window said of itself as a picker (`Picker`), apart from the calls the tests compare.
    picker: Vec<bool>,
    /// The phone's camera is on (`dev.luch.Camera1`), and what was asked of it.
    camera_on: bool,
    camera_calls: Vec<String>,
}

type Shared = Arc<Mutex<State>>;

struct FakeLuchd(Shared);

fn asks_for_pairing(id: &str) -> fdo::Error {
    fdo::Error::AccessDenied(format!(
        "TV asks for pairing: enter the code it shows (`luchctl pair {id}`)"
    ))
}

#[zbus::interface(name = "dev.luch.Luch1")]
impl FakeLuchd {
    fn refresh(&self) {}

    fn devices(&self) -> String {
        r#"[{"id":"tv","can":["mirror","media","photo","doc","volume"]}]"#.into()
    }

    async fn mirror(&self, id: &str, source: &str) -> fdo::Result<()> {
        let connecting = self.0.lock().unwrap().connecting.clone();
        if let Some(connecting) = connecting {
            connecting.notified().await;
        }
        let mut state = self.0.lock().unwrap();
        state.calls.push(format!("Mirror {id} {source}"));
        if state.code.is_some() {
            return Err(asks_for_pairing(id));
        }
        state.mirroring = true;
        Ok(())
    }

    async fn mirror_sized(
        &self,
        id: &str,
        source: &str,
        width: u32,
        height: u32,
    ) -> fdo::Result<()> {
        self.mirror(id, source).await?;
        let mut state = self.0.lock().unwrap();
        state.calls.push(format!("sized {width}x{height}"));
        Ok(())
    }

    fn mirror_group(
        &self,
        ids: Vec<String>,
        roles: Vec<String>,
        source: &str,
        mode: &str,
    ) -> fdo::Result<()> {
        let mut state = self.0.lock().unwrap();
        state.calls.push(format!(
            "MirrorGroup {} {} {source} {mode}",
            ids.join(","),
            roles.join(",")
        ));
        state.mirroring = true;
        // As luchd numbers a group: every member's Stats has the same `group` part.
        state.stats = r#"{"sender":{"fps":60},"group":{"id":"g","mode":"watch","d_video_ms":150,
            "d_audio_ms":150,"members":[{"id":"tv","name":"Living room TV","role":"both","offset_ms":0},
            {"id":"den","name":"Den","role":"audio","offset_ms":0}]}}"#
            .into();
        Ok(())
    }

    fn add_to_group(&self, member: &str, id: &str, role: &str) -> fdo::Result<()> {
        let mut state = self.0.lock().unwrap();
        state.calls.push(format!("AddToGroup {member} {id} {role}"));
        Err(fdo::Error::NotSupported(format!(
            "{id} cannot play in step yet: update it"
        )))
    }

    fn remove_from_group(&self, id: &str) -> fdo::Result<()> {
        let mut state = self.0.lock().unwrap();
        state.calls.push(format!("RemoveFromGroup {id}"));
        Ok(())
    }

    fn set_offset(&self, id: &str, ms: f64) {
        let mut state = self.0.lock().unwrap();
        state.calls.push(format!("SetOffset {id} {ms}"));
    }

    #[zbus(property)]
    fn local_in_step(&self) -> bool {
        self.0.lock().unwrap().local_in_step
    }

    #[zbus(property)]
    fn set_local_in_step(&mut self, on: bool) {
        let mut state = self.0.lock().unwrap();
        state.local_in_step = on;
        state.calls.push(format!("LocalInStep {on}"));
    }

    fn connect(&self, id: &str) -> fdo::Result<String> {
        let mut state = self.0.lock().unwrap();
        state.calls.push(format!("Connect {id}"));
        match state.code {
            Some(_) => Err(asks_for_pairing(id)),
            None => Ok("{}".into()),
        }
    }

    fn pair(&self, id: &str, code: &str) -> fdo::Result<String> {
        let mut state = self.0.lock().unwrap();
        state.calls.push(format!("Pair {id} {code}"));
        if state.code != Some(code) {
            return Err(fdo::Error::Failed("wrong code".into()));
        }
        state.code = None;
        Ok("{}".into())
    }

    fn stop_mirror(&self, id: &str) -> fdo::Result<()> {
        let mut state = self.0.lock().unwrap();
        state.calls.push(format!("StopMirror {id}"));
        if !state.mirroring {
            // As luchd says it, before a show is registered or after it is gone.
            return Err(fdo::Error::InvalidArgs(format!("not mirroring: {id}")));
        }
        state.mirroring = false;
        Ok(())
    }

    fn get_audio(&self, _id: &str) -> String {
        "auto".into()
    }

    fn get_codec(&self, _id: &str) -> String {
        "hevc".into()
    }

    fn capabilities(&self, _id: &str) -> String {
        r#"{"hw":{"display":{"modes":["1920x1080@60"]}},"sync":{"v":1,"clock":true}}"#.into()
    }

    fn set_audio(&self, id: &str, mode: &str) {
        self.0
            .lock()
            .unwrap()
            .calls
            .push(format!("SetAudio {id} {mode}"));
    }

    fn set_codec(&self, id: &str, codec: &str) -> fdo::Result<()> {
        Err(fdo::Error::InvalidArgs(format!("no {codec} for {id}")))
    }

    fn stats(&self, _id: &str) -> String {
        self.0.lock().unwrap().stats.clone()
    }

    fn sources(&self) -> Vec<String> {
        vec!["fast".into(), "monitor".into()]
    }

    fn receivers(&self) -> Vec<Row> {
        let state = self.0.lock().unwrap();
        let row = |id: &str, name: &str| {
            let none = String::new();
            let model = "Android TV".to_string();
            (
                id.into(),
                name.into(),
                model,
                none.clone(),
                none,
                0,
                false,
                state.mirroring,
            )
        };
        let mut rows = vec![row("tv", "Living room TV")];
        if state.den {
            rows.push(row("den", "Den"));
        }
        rows
    }

    #[zbus(property)]
    fn local_audio(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn watch_device(&self) -> bool {
        self.0.lock().unwrap().watch_device
    }

    #[zbus(property)]
    fn update_check(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn update(&self) -> String {
        let version = self.0.lock().unwrap().version;
        format!(r#"{{"current":"{version}"}}"#)
    }

    fn check_update(&self) -> String {
        r#"{"current":"0.5.2","latest":"0.5.3","available":true,"can_install":true}"#.into()
    }

    async fn cast(
        &self,
        id: &str,
        items: Vec<String>,
        _options: &str,
        #[zbus(signal_emitter)] e: SignalEmitter<'_>,
    ) -> String {
        self.0
            .lock()
            .unwrap()
            .calls
            .push(format!("Cast {id} {}", items.join(" ")));
        let e = e.to_owned();
        let id = id.to_string();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let state = r#"{"state":"playing","pos":0,"dur":60}"#;
            let _ = FakeLuchd::media_state_changed(&e, &id, state).await;
        });
        "media".into()
    }

    fn media_cmd(&self, id: &str, cmd: &str) {
        self.0
            .lock()
            .unwrap()
            .calls
            .push(format!("MediaCmd {id} {cmd}"));
    }

    fn media_state(&self, _id: &str) -> String {
        "{}".into()
    }

    fn picker(&self, open: bool) {
        self.0.lock().unwrap().picker.push(open);
    }

    async fn find(&self, mode: &str, #[zbus(signal_emitter)] e: SignalEmitter<'_>) {
        self.0.lock().unwrap().calls.push(format!("Find {mode}"));
        let status =
            r#"{"running":false,"rungs":[{"rung":"mdns","state":"done","note":"1 found"}]}"#;
        let _ = FakeLuchd::find_progress(&e, status).await;
    }

    fn add_receiver(&self, link: &str) -> fdo::Result<String> {
        Err(fdo::Error::Failed(format!("{link} does not answer")))
    }

    #[zbus(signal)]
    async fn find_progress(e: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;

    fn known(&self) -> String {
        r#"[{"id":"bedroom","name":"Bedroom","online":false,"wake":["wol"]}]"#.into()
    }

    fn info(&self, _id: &str) -> String {
        r#"{"paired":true,"android":"Android 12","limits":[]}"#.into()
    }

    fn input_choice(&self, _id: &str) -> String {
        "ask".into()
    }

    fn set_input_choice(&self, id: &str, choice: &str) {
        self.0
            .lock()
            .unwrap()
            .calls
            .push(format!("SetInputChoice {id} {choice}"));
    }

    fn sleep(&self, id: &str) {
        self.0.lock().unwrap().calls.push(format!("Sleep {id}"));
    }

    fn wake(&self, id: &str) -> String {
        self.0.lock().unwrap().calls.push(format!("Wake {id}"));
        "wol".into()
    }

    fn forget(&self, id: &str) {
        self.0.lock().unwrap().calls.push(format!("Forget {id}"));
    }

    fn get_volume(&self, _id: &str) -> String {
        r#"{"level":30,"muted":false}"#.into()
    }

    fn set_volume(&self, id: &str, what: &str) -> String {
        self.0
            .lock()
            .unwrap()
            .calls
            .push(format!("SetVolume {id} {what}"));
        format!(r#"{{"level":{what},"muted":false}}"#)
    }

    async fn stop_cast(&self, id: &str, #[zbus(signal_emitter)] e: SignalEmitter<'_>) {
        self.0.lock().unwrap().calls.push(format!("StopCast {id}"));
        let state = r#"{"state":"stopped","reason":"sender"}"#;
        let _ = FakeLuchd::media_state_changed(&e, id, state).await;
    }

    #[zbus(signal)]
    async fn media_state_changed(e: &SignalEmitter<'_>, id: &str, state: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn receivers_changed(e: &SignalEmitter<'_>) -> zbus::Result<()>;

    fn screen_sources(&self) -> String {
        r#"[{"id":"p","name":"Phone","paired":true}]"#.into()
    }

    async fn request_screen(&self, id: &str, #[zbus(signal_emitter)] e: SignalEmitter<'_>) {
        let state = r#"{"state":"asking","text":"Waiting for the answer on Phone"}"#;
        let _ = Self::screen_request_changed(&e, id, state).await;
    }

    async fn cancel_screen_request(&self, id: &str, #[zbus(signal_emitter)] e: SignalEmitter<'_>) {
        let _ = Self::screen_request_changed(&e, id, r#"{"state":"cancelled"}"#).await;
    }

    #[zbus(signal)]
    async fn screen_request_changed(
        e: &SignalEmitter<'_>,
        id: &str,
        state: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn mirror_failed(e: &SignalEmitter<'_>, id: &str, reason: &str) -> zbus::Result<()>;
}

/// A worker connected to a fake luchd, and the model its events go into.
struct Rig {
    fake: Shared,
    /// The fake luchd's end.
    server: Option<Connection>,
    commands: tokio::sync::mpsc::UnboundedSender<Command>,
    events: mpsc::Receiver<Event>,
    model: Model,
}

impl Rig {
    async fn new() -> Rig {
        let fake = Shared::default();
        {
            let mut state = fake.lock().unwrap();
            (state.version, state.local_in_step) = ("0.5.2", true);
        }
        let (a, b) = tokio::net::UnixStream::pair().unwrap();
        let server = zbus::connection::Builder::unix_stream(a)
            .server(zbus::Guid::generate())
            .unwrap()
            .p2p()
            .serve_at(PATH, FakeLuchd(fake.clone()))
            .unwrap()
            .serve_at(PATH, FakeCamera(fake.clone()))
            .unwrap()
            .build();
        let client = zbus::connection::Builder::unix_stream(b).p2p().build();
        let (server, client) = tokio::try_join!(server, client).unwrap();
        let luchd = proxy(&client).await.unwrap();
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
            server: Some(server),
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
            let watch = self.model.watch_changed();
            self.send(watch.into_iter().collect());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn emitter(&self) -> SignalEmitter<'_> {
        SignalEmitter::new(self.server.as_ref().unwrap(), PATH).unwrap()
    }
}

#[tokio::test]
async fn learns_everything_when_luchd_appears() {
    let mut rig = Rig::new().await;
    rig.until("the first load", |m, _| {
        m.service == Some(true)
            && m.sources == ["fast", "monitor"]
            && m.receivers.len() == 1
            && m.receivers[0].able("doc")
            && m.sender
                == Some(SenderSettings {
                    local_audio: true,
                    local_in_step: Some(true),
                    watch_device: false,
                    update_check: true,
                    speakers: None,
                })
            && m.update.current == "0.5.2"
    })
    .await;
    // The window is a picker: luchd searches for Miracast screens while it is open (and stops when the window's
    // connection leaves the bus).
    rig.until("the picker said open", |_, f| {
        f.lock().unwrap().picker == [true]
    })
    .await;
    // "Search Miracast screens" asks for that search alone.
    let find = rig.model.find_miracast();
    rig.send(find);
    rig.until("a Miracast search", |_, f| {
        f.lock().unwrap().calls.iter().any(|c| c == "Find miracast")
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

    // As luchd does it: the receiver leaves the shows, the list says so, then why.
    rig.fake.lock().unwrap().mirroring = false;
    FakeLuchd::receivers_changed(&rig.emitter()).await.unwrap();
    FakeLuchd::mirror_failed(&rig.emitter(), "tv", "receiver went away")
        .await
        .unwrap();
    rig.until("the failure", |m, _| {
        m.show("tv") == Some(&Show::Failed("receiver went away".into()))
    })
    .await;
}

#[tokio::test]
async fn shows_until_stopped() {
    let mut rig = Rig::new().await;
    rig.until("the list", |m, _| m.receivers.len() == 1).await;

    rig.model.set_size("tv", Some((1280, 720)));
    let request = rig.model.request("tv", "fast");
    let commands = rig.model.start(request);
    rig.send(commands);
    rig.until("waiting for the first picture", |m, fake| {
        fake.lock().unwrap().mirroring
            && matches!(m.show("tv"), Some(Show::Starting { since: Some(_) }))
    })
    .await;
    rig.fake.lock().unwrap().stats = r#"{"sender":{"fps":60}}"#.into();
    rig.until(
        "the picture, read by polling",
        |m, _| matches!(m.show("tv"), Some(Show::Showing(s)) if s.fps == 60),
    )
    .await;

    let commands = rig.model.stop("tv");
    rig.send(commands);
    rig.until("the end", |m, _| m.show("tv").is_none()).await;
    assert_eq!(
        rig.fake.lock().unwrap().calls,
        ["Mirror tv fast", "sized 1280x720", "StopMirror tv"]
    );
}

#[tokio::test]
async fn pairs_before_the_first_show() {
    let mut rig = Rig::new().await;
    rig.fake.lock().unwrap().code = Some("123456");
    rig.until("the list", |m, _| m.receivers.len() == 1).await;

    let request = rig.model.request("tv", "monitor");
    let commands = rig.model.start(request);
    rig.send(commands);
    rig.until("the question for the code", |m, _| m.pairing.is_some())
        .await;

    let commands = rig.model.send_code("000000");
    rig.send(commands);
    rig.until("the wrong code, and a new one asked for", |m, fake| {
        m.pairing
            .as_ref()
            .is_some_and(|p| p.error.as_deref() == Some("wrong code"))
            && fake
                .lock()
                .unwrap()
                .calls
                .contains(&"Connect tv".to_string())
    })
    .await;

    let commands = rig.model.send_code("123456");
    rig.send(commands);
    rig.until("the show asked for", |m, fake| {
        m.pairing.is_none() && fake.lock().unwrap().mirroring
    })
    .await;
    assert_eq!(
        rig.fake.lock().unwrap().calls,
        [
            "Mirror tv monitor",
            "Pair tv 000000",
            "Connect tv",
            "Pair tv 123456",
            "Mirror tv monitor"
        ]
    );
}

#[tokio::test]
async fn reads_and_writes_a_receivers_settings() {
    let mut rig = Rig::new().await;
    rig.until("the list", |m, _| m.receivers.len() == 1).await;
    rig.send(vec![Command::Load("tv".into())]);
    rig.until("the receiver's settings", |m, _| {
        m.receiver_settings.get("tv").is_some_and(|s| {
            s.audio == "auto"
                && s.codec == "hevc"
                && s.sizes == [(1280, 720), (1920, 1080)]
                && s.in_step == Some(true)
        })
    })
    .await;

    let commands = rig.model.set_audio("tv", "off");
    rig.send(commands);
    rig.until("the write", |_, fake| {
        fake.lock().unwrap().calls == ["SetAudio tv off"]
    })
    .await;

    // A refused write is told, and the window goes back to what luchd has.
    let commands = rig.model.set_codec("tv", "av1");
    rig.send(commands);
    rig.until("the refusal", |m, _| {
        m.error.as_deref() == Some("no av1 for tv") && m.receiver_settings["tv"].codec == "hevc"
    })
    .await;
}

#[tokio::test]
async fn asks_for_a_new_release() {
    let mut rig = Rig::new().await;
    rig.until("the first load", |m, _| m.update.current == "0.5.2")
        .await;
    rig.send(vec![Command::CheckUpdate]);
    rig.until("the news", |m, _| {
        m.update.available && m.update.latest == "0.5.3"
    })
    .await;
}

/// No service directories: asking for the portal must not start the desktop's real one.
const BUS_CONFIG: &str = r#"<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>"#;

/// A bus of the test's own, so the desktop's luchd is never in it.
struct Bus {
    daemon: Child,
    config: std::path::PathBuf,
    address: String,
}

impl Bus {
    fn start() -> Option<Bus> {
        let config = std::env::temp_dir().join(format!("luch-gui-bus-{}.conf", std::process::id()));
        std::fs::write(&config, BUS_CONFIG).ok()?;
        let mut daemon = std::process::Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .ok()?;
        let mut address = String::new();
        BufReader::new(daemon.stdout.take()?)
            .read_line(&mut address)
            .ok()?;
        Some(Bus {
            daemon,
            config,
            address: address.trim().into(),
        })
    }

    async fn luchd(&self, fake: Shared) -> Connection {
        zbus::connection::Builder::address(self.address.as_str())
            .unwrap()
            .name("dev.luch.Luch1")
            .unwrap()
            .serve_at(PATH, FakeLuchd(fake))
            .unwrap()
            .build()
            .await
            .unwrap()
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
        let _ = std::fs::remove_file(&self.config);
    }
}

#[tokio::test]
async fn follows_luchd_coming_and_going() {
    let Some(bus) = Bus::start() else {
        eprintln!("no dbus-daemon: skipped");
        return;
    };
    let window = zbus::connection::Builder::address(bus.address.as_str())
        .unwrap()
        .build()
        .await
        .unwrap();
    let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
    let (to, events) = mpsc::channel();
    tokio::spawn(session(
        window,
        command_rx,
        Events {
            to,
            wake: Arc::new(|| {}),
        },
    ));
    let mut rig = Rig {
        fake: Shared::default(),
        server: None,
        commands,
        events,
        model: Model::default(),
    };
    rig.until("no service", |m, _| m.service == Some(false))
        .await;

    // Twice: signals of a restarted luchd must be heard too, and its settings and version read anew (an update
    // restarts it).
    for (round, version, watch) in [("first", "0.5.2", false), ("restarted", "0.5.3", true)] {
        {
            let mut fake = rig.fake.lock().unwrap();
            (fake.mirroring, fake.version, fake.watch_device) = (false, version, watch);
        }
        rig.server = Some(bus.luchd(rig.fake.clone()).await);
        rig.until(round, |m, _| {
            m.service == Some(true)
                && m.receivers.len() == 1
                && m.sender.is_some_and(|s| s.watch_device == watch)
                && m.update.current == version
        })
        .await;
        rig.fake.lock().unwrap().mirroring = true;
        FakeLuchd::receivers_changed(&rig.emitter()).await.unwrap();
        rig.until(round, |m, _| matches!(m.show("tv"), Some(Show::Showing(_))))
            .await;
        rig.server.take().unwrap().close().await.unwrap();
        rig.until("gone", |m, _| {
            m.service == Some(false) && m.receivers.is_empty()
        })
        .await;
    }
}

#[tokio::test]
async fn follows_a_setting_changed_elsewhere() {
    let mut rig = Rig::new().await;
    rig.until("the first load", |m, _| m.sender.is_some()).await;
    rig.fake.lock().unwrap().watch_device = true;
    let server = rig.server.as_ref().unwrap().object_server();
    let luchd = server.interface::<_, FakeLuchd>(PATH).await.unwrap();
    let fake = luchd.get().await;
    fake.watch_device_changed(luchd.signal_emitter())
        .await
        .unwrap();
    drop(fake);
    rig.until("the change", |m, _| {
        m.sender.is_some_and(|s| s.watch_device)
    })
    .await;
}

#[tokio::test]
async fn a_show_cancelled_while_connecting_does_not_run() {
    let mut rig = Rig::new().await;
    let connecting = Arc::new(tokio::sync::Notify::new());
    rig.fake.lock().unwrap().connecting = Some(connecting.clone());
    rig.until("the list", |m, _| m.receivers.len() == 1).await;

    let request = rig.model.request("tv", "fast");
    let commands = rig.model.start(request);
    rig.send(commands);
    let commands = rig.model.stop("tv");
    rig.send(commands);
    rig.until("the refused stop", |_, fake| {
        fake.lock().unwrap().calls == ["StopMirror tv"]
    })
    .await;
    connecting.notify_one();
    rig.until("stopped once started", |m, fake| {
        let fake = fake.lock().unwrap();
        m.show("tv").is_none() && !fake.mirroring && fake.calls.len() == 3
    })
    .await;
    assert_eq!(rig.model.error, None);
}

/// The portal's file chooser: answers every request with two files.
struct FakeChooser;

#[zbus::interface(name = "org.freedesktop.portal.FileChooser")]
impl FakeChooser {
    async fn open_file(
        &self,
        _parent_window: String,
        _title: String,
        options: std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> zbus::zvariant::OwnedObjectPath {
        let token: String = options["handle_token"]
            .try_clone()
            .unwrap()
            .try_into()
            .unwrap();
        let sender = header
            .sender()
            .unwrap()
            .trim_start_matches(':')
            .replace('.', "_");
        let path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
        let (conn, at) = (conn.clone(), path.clone());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let uris = zbus::zvariant::Value::from(vec![
                "file:///home/a/a%20film.mkv".to_string(),
                "file:///home/a/subs.srt".to_string(),
            ]);
            let results = std::collections::HashMap::from([("uris", uris)]);
            conn.emit_signal(
                None::<()>,
                at,
                "org.freedesktop.portal.Request",
                "Response",
                &(0u32, results),
            )
            .await
            .unwrap();
        });
        zbus::zvariant::ObjectPath::try_from(path).unwrap().into()
    }
}

#[tokio::test]
async fn picks_files_through_the_portal() {
    let Some(bus) = Bus::start() else {
        eprintln!("no dbus-daemon: skipped");
        return;
    };
    let _portal = zbus::connection::Builder::address(bus.address.as_str())
        .unwrap()
        .name("org.freedesktop.portal.Desktop")
        .unwrap()
        .serve_at("/org/freedesktop/portal/desktop", FakeChooser)
        .unwrap()
        .build()
        .await
        .unwrap();
    let window = zbus::connection::Builder::address(bus.address.as_str())
        .unwrap()
        .build()
        .await
        .unwrap();
    let picked = luch_gui::chooser::pick(&window, "Pick", true, None);
    let picked = tokio::time::timeout(Duration::from_secs(5), picked)
        .await
        .expect("the portal's answer is heard")
        .unwrap();
    assert_eq!(picked, ["/home/a/a film.mkv", "/home/a/subs.srt"]);
}

#[tokio::test]
async fn sends_a_film_and_steers_it() {
    let mut rig = Rig::new().await;
    rig.until("the list", |m, _| m.receivers.len() == 1).await;
    let commands = rig.model.cast("tv", vec!["/home/a/film.mkv".into()]);
    rig.send(commands);
    rig.until(
        "it plays",
        |m, _| matches!(m.casting("tv"), Some(Casting::Media(p)) if p.duration == Some(60.0)),
    )
    .await;
    let commands = rig.model.skip("tv", 10);
    rig.send(commands);
    rig.until("the skip", |_, fake| fake.lock().unwrap().calls.len() == 2)
        .await;
    let commands = rig.model.stop_cast("tv");
    rig.send(commands);
    rig.until("the end", |m, fake| {
        m.casting("tv").is_none() && fake.lock().unwrap().calls.len() == 3
    })
    .await;
    assert_eq!(
        rig.fake.lock().unwrap().calls,
        [
            "Cast tv /home/a/film.mkv",
            r#"MediaCmd tv {"do":"skip","by":10}"#,
            "StopCast tv"
        ]
    );
}

#[tokio::test]
async fn reads_and_sets_the_volume() {
    let mut rig = Rig::new().await;
    rig.until("the list", |m, _| m.receivers.len() == 1).await;
    rig.send(vec![Command::LoadVolume("tv".into())]);
    rig.until("the volume", |m, _| {
        m.volumes.get("tv").is_some_and(|v| v.level == 30)
    })
    .await;
    let commands = rig.model.set_volume("tv", 55);
    rig.send(commands);
    rig.until("the write", |m, fake| {
        fake.lock().unwrap().calls == ["SetVolume tv 55"] && m.volumes["tv"].level == 55
    })
    .await;
}

#[tokio::test]
async fn looks_after_a_tv() {
    let mut rig = Rig::new().await;
    rig.until("the known", |m, _| m.off().len() == 1).await;
    rig.send(vec![Command::LoadInfo("tv".into())]);
    rig.until("what is known of it", |m, _| {
        m.infos
            .get("tv")
            .is_some_and(|i| i.paired && i.android == "Android 12")
    })
    .await;
    let commands = rig.model.wake("bedroom");
    rig.send(commands);
    let commands = rig.model.sleep("tv");
    rig.send(commands);
    let commands = rig.model.set_input_choice("tv", "always");
    rig.send(commands);
    let commands = rig.model.forget("tv");
    rig.send(commands);
    rig.until("all done", |_, fake| fake.lock().unwrap().calls.len() == 4)
        .await;
    let mut calls = rig.fake.lock().unwrap().calls.clone();
    calls.sort();
    assert_eq!(
        calls,
        [
            "Forget tv",
            "SetInputChoice tv always",
            "Sleep tv",
            "Wake bedroom"
        ]
    );
}

#[tokio::test]
async fn searches_and_adds_by_address() {
    let mut rig = Rig::new().await;
    rig.until("the list", |m, _| m.receivers.len() == 1).await;
    let commands = rig.model.find();
    rig.send(commands);
    rig.until("the search's end", |m, _| {
        m.search
            .as_ref()
            .is_some_and(|s| !s.running && s.rungs.len() == 1)
    })
    .await;
    let commands = rig.model.add_receiver("192.0.2.5");
    rig.send(commands);
    rig.until("the refusal", |m, _| {
        m.adding == Some(Err("192.0.2.5 does not answer".into()))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_window_hands_over_to_the_first() {
    let Some(bus) = Bus::start() else {
        eprintln!("no dbus-daemon: skipped");
        return;
    };
    let claim = |token: Option<&str>| {
        let (address, token) = (bus.address.clone(), token.map(String::from));
        tokio::task::spawn_blocking(move || single::claim(Some(address), token))
    };
    let Claim::Ours(first) = claim(None).await.unwrap() else {
        panic!("the first window takes the name");
    };
    assert!(matches!(claim(Some("t1")).await.unwrap(), Claim::Theirs));
    assert!(matches!(claim(None).await.unwrap(), Claim::Theirs));
    // The tray menu's asks: the settings, and the close on quitting Luch.
    let tray = zbus::connection::Builder::address(bus.address.as_str())
        .unwrap()
        .build()
        .await
        .unwrap();
    for action in ["settings", "quit"] {
        let nothing: Vec<zbus::zvariant::Value> = Vec::new();
        let data = std::collections::HashMap::<&str, zbus::zvariant::Value>::new();
        tray.call_method(
            Some("dev.luch.Luch"),
            "/dev/luch/Luch",
            Some("org.freedesktop.Application"),
            "ActivateAction",
            &(action, nothing, data),
        )
        .await
        .unwrap();
    }
    let asked: Vec<_> = first.pending().collect();
    let plain = |action, token: Option<&str>| Asked {
        action,
        token: token.map(String::from),
    };
    assert_eq!(
        asked,
        [
            plain(Action::Show, Some("t1")),
            plain(Action::Show, None),
            plain(Action::Settings, None),
            plain(Action::Quit, None),
        ]
    );
}

#[tokio::test]
async fn plays_a_group_and_changes_it() {
    let mut rig = Rig::new().await;
    rig.fake.lock().unwrap().den = true;
    FakeLuchd::receivers_changed(&rig.emitter()).await.unwrap();
    rig.until("both listed", |m, _| m.receivers.len() == 2)
        .await;

    let commands = rig.model.start_group(GroupRequest {
        ids: vec!["tv".into(), "den".into()],
        roles: vec!["both".into(), "audio".into()],
        source: "fast".into(),
        mode: "watch".into(),
    });
    rig.send(commands);
    rig.until("playing as a group, read from both", |m, _| {
        m.groups().len() == 1 && m.group_of("tv").is_some() && m.group_of("den").is_some()
    })
    .await;

    let commands = rig.model.add_to_group("tv", "attic", "both");
    rig.send(commands);
    rig.until("the refusal", |m, _| {
        matches!(&m.group_error, Some(GroupError::Add(why)) if why.contains("cannot play in step"))
    })
    .await;
    let commands = rig.model.set_offset("den", 40);
    rig.send(commands);
    let mut apart = rig.model.sender.unwrap();
    apart.local_in_step = Some(false);
    let commands = rig.model.set_sender(apart);
    rig.send(commands);
    let commands = rig.model.remove_from_group("den");
    rig.send(commands);
    rig.until("the changes", |_, fake| {
        fake.lock().unwrap().calls.len() == 5
    })
    .await;

    let commands = rig.model.stop("den");
    rig.send(commands);
    rig.until("the end of all of it", |m, _| {
        m.show("tv").is_none() && m.show("den").is_none()
    })
    .await;
    let calls = rig.fake.lock().unwrap().calls.clone();
    assert_eq!(calls[0], "MirrorGroup tv,den both,audio fast watch");
    let mut middle = calls[1..5].to_vec();
    middle.sort();
    assert_eq!(
        middle,
        [
            "AddToGroup tv attic both",
            "LocalInStep false",
            "RemoveFromGroup den",
            "SetOffset den 40"
        ]
    );
    assert_eq!(calls[5..], ["StopMirror den"]);
    assert!(!rig.fake.lock().unwrap().local_in_step);
}

/// The phones' cameras of the fake luchd: one phone, enabled, its camera off or on.
struct FakeCamera(Shared);

#[zbus::interface(name = "dev.luch.Camera1")]
impl FakeCamera {
    #[zbus(property)]
    fn phones(&self) -> String {
        let state = if self.0.lock().unwrap().camera_on {
            r#"{"state":"on","video":{"width":1280,"height":720,"fps":30,"lens":"0","facing":"back"}}"#
        } else {
            r#"{"state":"off","reason":"idle"}"#
        };
        format!(
            r#"[{{"id":"p","name":"Pixel","connected":true,"enabled":true,
                "camera":{{"lenses":[{{"id":"0","facing":"back","fps":[30]}}],"video":["video/avc"],"audio":["audio/pcm"]}},
                "options":{{"video":true,"audio":true,"width":1280,"height":720,"fps":30}},"state":{state}}}]"#
        )
    }

    fn start(&self, id: &str) {
        let mut s = self.0.lock().unwrap();
        s.camera_on = true;
        s.camera_calls.push(format!("Start {id}"));
    }

    fn change(&self, id: &str, change: &str) -> fdo::Result<()> {
        self.0
            .lock()
            .unwrap()
            .camera_calls
            .push(format!("Change {id} {change}"));
        Err(fdo::Error::Failed("the torch is not on this lens".into()))
    }

    fn preview(&self, _id: &str) -> (u32, u32, Vec<u8>, u64) {
        if self.0.lock().unwrap().camera_on {
            (2, 1, vec![9; 8], 7)
        } else {
            (0, 0, Vec::new(), 0)
        }
    }

    #[zbus(signal)]
    async fn state_changed(e: &SignalEmitter<'_>, id: &str, state: &str) -> zbus::Result<()>;
}

#[tokio::test]
async fn a_phones_camera_is_listed_started_and_looked_at() {
    let mut rig = Rig::new().await;
    rig.until("the phone listed", |m, _| {
        m.camera("p")
            .is_some_and(|p| p.options.is_some() && !p.showing())
    })
    .await;
    let start = rig.model.camera_start("p");
    rig.send(start);
    rig.until("started, and listed on", |m, f| {
        f.lock().unwrap().camera_calls == ["Start p"] && m.camera("p").is_some_and(|p| p.showing())
    })
    .await;
    rig.send(vec![Command::PreviewCamera("p".into())]);
    rig.until("its picture", |m, _| {
        m.cameras
            .shots
            .get("p")
            .is_some_and(|s| (s.width, s.height, s.seq) == (2, 1, 7))
    })
    .await;
    // A refusal is told in luchd's words, and the buttons wait no longer.
    let torch = rig.model.camera_torch("p", true);
    rig.send(torch);
    rig.until("the refusal", |m, _| {
        m.error.as_deref() == Some("the torch is not on this lens") && m.cameras.busy.is_empty()
    })
    .await;
    // Turned off elsewhere: StateChanged reads the list again.
    rig.fake.lock().unwrap().camera_on = false;
    let server = rig.server.as_ref().unwrap();
    let e = SignalEmitter::new(server, PATH).unwrap();
    FakeCamera::state_changed(&e, "p", r#"{"state":"off","reason":"stopped"}"#)
        .await
        .unwrap();
    rig.until("off again", |m, _| {
        m.camera("p").is_some_and(|p| !p.showing())
    })
    .await;
}

#[tokio::test]
async fn a_phone_is_asked_for_its_screen_and_the_request_withdrawn() {
    let mut rig = Rig::new().await;
    rig.until("luchd", |m, _| m.service == Some(true)).await;
    let look = rig.model.look_for_sources();
    rig.send(look);
    rig.until("the phone", |m, _| {
        m.asks.sources.as_ref().is_some_and(|s| s[0].paired) && !m.asks.looking
    })
    .await;
    rig.send(vec![Command::AskScreen("p".into())]);
    rig.until("the question", |m, _| {
        m.asks
            .asked
            .as_ref()
            .is_some_and(|a| a.waiting && a.text == "Waiting for the answer on Phone")
    })
    .await;
    rig.send(vec![Command::CancelAsk("p".into())]);
    rig.until("withdrawn", |m, _| {
        m.asks.asked.as_ref().is_some_and(|a| !a.waiting)
    })
    .await;
}
