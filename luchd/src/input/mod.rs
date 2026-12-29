//! The receiver's input on this computer (PROTOCOL.md 4i, docs/input.md): datagrams on the video flow, the
//! person's permission, injection through the RemoteDesktop portal or uinput.

pub mod ask;
mod gnome;
pub mod inject;
mod kwin;
pub mod map;
pub mod panel;
pub mod portal;
pub mod state;
pub mod uinput;
pub mod wire;

#[cfg(test)]
mod fake_portal;
#[cfg(test)]
mod tests;

use std::{
    net::UdpSocket,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use serde_json::{json, Value};
use std::time::Instant;
use tokio::sync::mpsc;

pub use ask::Answer;
use inject::Injector;
use state::Tracker;

/// One session's input: the receiving thread, the injecting task and whether the person allowed it.
pub struct Input {
    pub token: u64,
    /// The grant asks for sealed input (version 1): the receiver can seal it and the session has a media key.
    sealed: bool,
    granted: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    accept: Vec<&'static str>,
    area: (u32, u32),
    /// Nothing can be injected yet, but a RemoteDesktop session can be opened when the person allows control.
    portal_on_demand: bool,
    attach: mpsc::UnboundedSender<(Arc<portal::Remote>, map::Geometry)>,
    /// The person's answer in this session, once given.
    answered: Option<Answer>,
    asking: bool,
    /// The thread reading the socket: `end` waits for it.
    reader: Option<std::thread::JoinHandle<()>>,
    /// The last datagram taken, + 1 (0: none): handed on by `end`.
    seen: Arc<AtomicU64>,
    /// The task injecting what the thread read: `end` waits for it too.
    task: Option<tokio::task::JoinHandle<()>>,
    /// Why nothing can be injected in this show, told to the person once when the receiver asks (`untold`).
    cannot: Option<Cannot>,
    told: bool,
}

/// Why nothing can be injected in a show: the receiver's request is answered no, and the person is told why
/// instead of the receiver's keys and mouse silently doing nothing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cannot {
    /// `LUCH_INPUT=off`.
    Off,
    /// The RemoteDesktop session came without keyboard, pointer and touch screen: remote interaction was left off in
    /// the screen-sharing dialog (and its restore token would keep it off).
    InteractionOff,
    /// A single window on KDE: its RemoteDesktop session shares whole screens only, so the window goes without it.
    KdeWindow,
    /// No RemoteDesktop session (no portal for it here, as on niri or wlroots, or it was refused), no X server whose
    /// XTest luchd drives (an X11 desktop is controlled through XTest, x11.rs) and `/dev/uinput` is not writable for
    /// this user.
    NoWay,
}

impl Cannot {
    /// What stops injection in a show: `mode` (`mode()`), the devices of its RemoteDesktop session if it has one,
    /// whether luchd has devices of its own (`own`: uinput, or the X server's XTest on X11), and whether a single
    /// window is shared on KDE. None: something can inject.
    pub fn of(
        mode: &str,
        remote: Option<ashpd::desktop::remote_desktop::DeviceType>,
        own: bool,
        kde_window: bool,
    ) -> Option<Cannot> {
        use ashpd::desktop::remote_desktop::DeviceType as D;
        if mode == "off" {
            return Some(Cannot::Off);
        }
        if own {
            return None;
        }
        match remote {
            Some(d) if d.intersects(D::KEYBOARD | D::POINTER | D::TOUCHSCREEN) => None,
            Some(_) => Some(Cannot::InteractionOff),
            None if kde_window => Some(Cannot::KdeWindow),
            None => Some(Cannot::NoWay),
        }
    }

    /// The fast mode's answer: the person said `a`, the receiver gets `sent`, the RemoteDesktop session opened for it
    /// gave `devices` (None: it did not open). Why, when a yes came out a no.
    pub fn of_answer(
        a: Answer,
        sent: &Value,
        devices: Option<ashpd::desktop::remote_desktop::DeviceType>,
    ) -> Option<Cannot> {
        (a != Answer::No && sent["grant"] == "no")
            .then(|| Cannot::of(mode(), devices, false, false).unwrap_or(Cannot::NoWay))
    }

    /// The notification: its summary and body.
    pub fn words(self, receiver: &str) -> (String, String) {
        let body = match self {
            Cannot::Off => "Control from receivers is turned off here (LUCH_INPUT=off).".to_string(),
            Cannot::InteractionOff => "Remote interaction was left off when the screen was shared. The next show \
                asks again: leave it on there."
                .to_string(),
            Cannot::KdeWindow => format!(
                "On KDE a single window is shared without control. Share a whole screen to control this computer \
                 from {receiver}."
            ),
            Cannot::NoWay => match mode() {
                "portal" => "The remote-desktop portal gave no control (it is missing here, or it was refused), \
                    and LUCH_INPUT=portal keeps Luch from making input devices (/dev/uinput)."
                    .to_string(),
                "uinput" => "LUCH_INPUT=uinput leaves out the remote-desktop portal, and Luch may not make input \
                    devices (/dev/uinput). Install the steam-devices udev rules or join the input group, then log \
                    in again."
                    .to_string(),
                _ => "This desktop gave no remote-control permission (it has no remote-desktop portal, or it was \
                    refused), and Luch may not make input devices (/dev/uinput). Install the steam-devices udev \
                    rules or join the input group, then log in again."
                    .to_string(),
            },
        };
        (format!("{receiver} cannot control this computer"), body)
    }
}

/// What a session's input hands on to the next rung's when an encoder breaks mid-show (ladder.rs): the person's
/// answer, or a question still on the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Carry {
    pub answered: Option<Answer>,
    pub asking: bool,
    /// Its token: kept by the next rung's input when the receiver had no new start (`start_with`).
    pub token: u64,
    /// The last datagram it took: the next rung's, under the same token, takes only newer ones (no replay).
    pub last_seq: Option<u32>,
}

/// What to do with an `input_request`.
#[derive(Debug, PartialEq)]
pub enum Step {
    /// Answer the receiver with this message right away.
    Reply(Value),
    /// Ask the person, then call `answer`.
    Ask,
    /// A question is already on the screen.
    Wait,
}

impl Input {
    /// `start_with` under a new token.
    #[cfg(test)]
    pub fn start(
        video: &UdpSocket,
        injector: Injector,
        clock: Arc<std::sync::OnceLock<crate::sync::Now>>,
        seal: Option<luch_proto::crypt::Seal>,
    ) -> std::io::Result<Self> {
        Self::start_with(video, injector, clock, seal, None, None)
    }

    /// Listens on (a clone of) the session's video socket: input comes back on the flow the video goes out on.
    /// Nothing is injected before `grant(true)`.
    /// `clock`: in a group, the pts clock once it runs; the clock requests that come on this socket (a receiver
    /// without sound sends them on its video flow, PROTOCOL.md 4k) are answered here, as this is the socket's only
    /// reader.
    /// `seal`: the session's media key, when the receiver seals input (`input_sealed` in its welcome): the grant then
    /// asks for version 1 and only sealed datagrams that open are taken.
    /// `token`: the input before's, in the same start of the session (a rung of the same codec and size taking over
    /// mid-show), which the receiver still sends with; None for a new one. `last_seq`: the last datagram that input
    /// took; only newer ones are taken here. What came while no input read the socket (the next rung starting, up to
    /// seconds) is dropped, not played at once: taps and keys from then are stale.
    pub fn start_with(
        video: &UdpSocket,
        injector: Injector,
        clock: Arc<std::sync::OnceLock<crate::sync::Now>>,
        seal: Option<luch_proto::crypt::Seal>,
        token: Option<u64>,
        last_seq: Option<u32>,
    ) -> std::io::Result<Self> {
        let sealed = seal.is_some();
        let sock = video.try_clone()?;
        if token.is_some() {
            drain(&sock);
        }
        // A timeout, not O_NONBLOCK: that flag would be shared with the encoder thread's sending socket.
        sock.set_read_timeout(Some(Duration::from_millis(100)))?;
        let token = token.unwrap_or_else(|| {
            u64::from_be_bytes(uuid::Uuid::new_v4().as_bytes()[..8].try_into().unwrap())
        });
        let (granted, stop) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let (accept, area) = (injector.accepts(), injector.geometry().area_size());
        let (tx, rx) = mpsc::channel::<wire::Packet>(64);
        let (attach, attached) = mpsc::unbounded_channel();
        let st = stop.clone();
        let reader = std::thread::Builder::new()
            .name("luch-input".into())
            .spawn(move || {
                let mut buf = [0u8; 2048];
                while !st.load(Ordering::Relaxed) {
                    match sock.recv(&mut buf) {
                        Ok(n) => {
                            let pkt = &buf[..n];
                            // Both are kind 3: input carries the grant's token where a clock request has its pts
                            // and length, so a datagram without the token that reads as a request is one.
                            if pkt.get(12..20) != Some(&token.to_be_bytes()[..]) {
                                if let Some(r) =
                                    clock.get().and_then(|now| crate::sync::answer(pkt, now))
                                {
                                    let _ = sock.send(&r);
                                    continue;
                                }
                            }
                            let parsed = wire::parse(pkt, seal.as_ref());
                            let dbg = inject::debug();
                            match parsed {
                                // Sealed input was granted: one in the clear is not taken (no downgrade).
                                Ok((_, false)) if seal.is_some() => {
                                    eprintln!("[luchd] input: dropped a datagram in the clear")
                                }
                                // A full queue means the injector is behind: the newer state will follow.
                                Ok((p, sealed)) => {
                                    let summary =
                                        dbg.then(|| describe(&p, sealed, p.token == token));
                                    let queued = tx.try_send(p);
                                    if let Some(s) = summary {
                                        eprintln!(
                                            "[luchd] input: {s}{}",
                                            if queued.is_err() {
                                                " DROPPED (injector behind)"
                                            } else {
                                                ""
                                            }
                                        );
                                    }
                                }
                                Err(e) => eprintln!("[luchd] input: dropped a datagram ({e})"),
                            }
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                            ) => {}
                        // ECONNREFUSED from an ICMP error on the connected socket: the receiver is gone for a moment.
                        Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {}
                        Err(e) => {
                            eprintln!("[luchd] input: {e}");
                            break;
                        }
                    }
                }
            })?;
        let seen = Arc::new(AtomicU64::new(0));
        let task = tokio::spawn(run(
            rx,
            attached,
            Tracker::going_on(token, last_seq, seen.clone()),
            injector,
            granted.clone(),
        ));
        Ok(Input {
            token,
            sealed,
            granted,
            stop,
            accept,
            area,
            portal_on_demand: false,
            attach,
            answered: None,
            asking: false,
            reader: Some(reader),
            task: Some(task),
            seen,
            cannot: None,
            told: false,
        })
    }

    /// The last datagram taken, if any.
    pub fn last_seq(&self) -> Option<u32> {
        match self.seen.load(Ordering::Relaxed) {
            0 => None,
            n => Some((n - 1) as u32),
        }
    }

    /// Ends this input for the next rung's (a mid-show handover): waits until its thread no longer reads the socket,
    /// as two readers of one socket would each take datagrams meant for the other, and says what goes on.
    pub async fn end(mut self) -> Carry {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(r) = self.reader.take() {
            // Within its read timeout (100 ms).
            let _ = tokio::task::spawn_blocking(move || r.join()).await;
        }
        // The injecting task ends with the thread's queue: what was queued is played, what is held let go, before
        // the next rung's input starts; the last it took is then known. A portal that stalls is not waited for long.
        if let Some(t) = self.task.take() {
            let _ = tokio::time::timeout(Duration::from_secs(1), t).await;
        }
        Carry {
            answered: self.answered,
            asking: self.asking,
            token: self.token,
            last_seq: self.last_seq(),
        }
    }

    /// The input of the rung before goes on here: its answer holds here too, and a question still open is answered
    /// here when it comes, not asked twice. After a new start (`restarted`) the receiver has forgotten the answer,
    /// which is returned to send it again; in the same start it keeps the grant and its token (`start_with`), and
    /// nothing is sent.
    pub fn take_over(&mut self, c: Carry, restarted: bool) -> Option<Value> {
        self.asking = c.asking && c.answered.is_none();
        let m = self.answer(c.answered?);
        restarted.then_some(m)
    }

    /// Why nothing can be injected in this show (None: something can, or a RemoteDesktop session may still open).
    pub fn cannot(&mut self, why: Option<Cannot>) {
        self.cannot = why;
    }

    /// After a request answered no: why, the first time, when nothing could be injected; the person is told it.
    pub fn untold(&mut self) -> Option<Cannot> {
        if self.can_inject() || self.told {
            return None;
        }
        self.told = true;
        Some(self.cannot.unwrap_or(Cannot::NoWay))
    }

    pub fn can_inject(&self) -> bool {
        !self.accept.is_empty() || self.portal_on_demand
    }

    /// Nothing injects yet, but a RemoteDesktop session may be opened once the person allows control.
    pub fn portal_on_demand(&mut self) {
        self.portal_on_demand = self.accept.is_empty();
    }

    /// Whether the person's yes must first open the RemoteDesktop session (`attach`).
    pub fn needs_portal(&self) -> bool {
        self.portal_on_demand && self.accept.is_empty()
    }

    /// The RemoteDesktop session opened for this session's input: what it injects goes there from now on, and the
    /// grant names what it can do.
    pub fn attach(&mut self, remote: Arc<portal::Remote>, geo: map::Geometry) {
        let probe = Injector::new(Some(remote.clone()), false, geo);
        (self.accept, self.area) = (probe.accepts(), probe.geometry().area_size());
        let _ = self.attach.send((remote, geo));
    }

    pub fn grant(&self, on: bool) {
        self.granted.store(on, Ordering::Relaxed);
    }

    /// At the start of a session: a receiver the person said "always" to is granted without a request.
    pub fn remembered(&mut self, always: bool) -> Option<Value> {
        (always && self.can_inject()).then(|| self.answer(Answer::Always))
    }

    /// The receiver asks for control (PROTOCOL.md 4i): the answer given before, a no if nothing can be
    /// injected here, or a question for the person.
    pub fn request(&mut self) -> Step {
        if !self.can_inject() {
            self.answered = Some(Answer::No);
        }
        match self.answered {
            Some(a) => Step::Reply(self.message(a)),
            None if self.asking => Step::Wait,
            None => {
                self.asking = true;
                Step::Ask
            }
        }
    }

    /// An answer is on its way without a question (the "always" of a show whose RemoteDesktop session opens first):
    /// a request meanwhile waits for it.
    pub fn asking(&mut self) {
        if self.answered.is_none() {
            self.asking = true;
        }
    }

    /// The person answered: the gate opens (or stays shut) and this goes to the receiver.
    pub fn answer(&mut self, a: Answer) -> Value {
        self.asking = false;
        // A yes with nothing to inject (the RemoteDesktop session was refused) is a no.
        let a = if self.accept.is_empty() {
            Answer::No
        } else {
            a
        };
        self.answered = Some(a);
        self.grant(a != Answer::No);
        self.message(a)
    }

    /// The `input` control message for an answer.
    pub fn message(&self, a: Answer) -> Value {
        if a == Answer::No || self.accept.is_empty() {
            return json!({"t": "input", "grant": "no"});
        }
        let mut m = json!({"t": "input", "grant": a.grant(), "token": format!("{:016x}", self.token),
                           "accept": self.accept, "area": [self.area.0, self.area.1]});
        if self.sealed {
            m["sealed"] = json!(true);
        }
        m
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        // The thread ends within its read timeout; the task then lets everything go.
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Drops what waits on the socket, without waiting (MSG_DONTWAIT: the socket's own flags are shared with the sender).
fn drain(sock: &UdpSocket) {
    use std::os::fd::AsRawFd;
    let mut buf = [0u8; 2048];
    // Until nothing waits: an error the socket had pending (ECONNREFUSED from an ICMP error, as the reader takes it)
    // or a signal does not end it. Bounded: a socket that keeps failing is left to the reader.
    for _ in 0..4096 {
        // SAFETY: a valid socket and a buffer of the length given.
        let n = unsafe {
            libc::recv(
                sock.as_raw_fd(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                libc::MSG_DONTWAIT,
            )
        };
        if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock {
            break;
        }
    }
}

async fn run(
    mut rx: mpsc::Receiver<wire::Packet>,
    mut attached: mpsc::UnboundedReceiver<(Arc<portal::Remote>, map::Geometry)>,
    mut tracker: Tracker,
    mut inj: Injector,
    granted: Arc<AtomicBool>,
) {
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        let events = tokio::select! {
            Some((remote, geo)) = attached.recv() => {
                inj.attach(remote, geo);
                vec![]
            }
            p = rx.recv() => match p {
                Some(p) if granted.load(Ordering::Relaxed) => {
                    let ev = tracker.apply(&p, Instant::now());
                    if inject::debug() {
                        eprintln!("[luchd] input: seq {} gives {} events", p.seq, ev.len());
                    }
                    ev
                }
                Some(p) => {
                    if inject::debug() {
                        eprintln!("[luchd] input: seq {} before the grant: ignored", p.seq);
                    }
                    vec![]
                }
                None => break,
            },
            _ = tick.tick() => {
                if granted.load(Ordering::Relaxed) {
                    tracker.watchdog(Instant::now())
                } else {
                    // Taken back with something held: let it go.
                    tracker.release_all()
                }
            }
        };
        if granted.load(Ordering::Relaxed) {
            inj.prepare();
        }
        for e in events {
            inj.inject(e).await;
        }
    }
    for e in tracker.release_all() {
        inj.inject(e).await;
    }
}

/// A datagram in a line, for LUCH_INPUT_DEBUG: version, sequence, token, records.
fn describe(p: &wire::Packet, sealed: bool, ours: bool) -> String {
    use wire::{Record, Tool};
    let recs: Vec<String> = p
        .records
        .iter()
        .map(|r| match r {
            Record::Touch(cs) => format!(
                "touch[{}]",
                cs.iter()
                    .map(|c| format!(
                        "{}:{}{}{} {},{} p{}",
                        c.id,
                        match c.tool {
                            Tool::Finger => "finger",
                            Tool::Stylus => "stylus",
                            Tool::Eraser => "eraser",
                        },
                        if c.hover { " hover" } else { "" },
                        if c.button { " btn" } else { "" },
                        c.x,
                        c.y,
                        c.pressure
                    ))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            Record::Pen(ps) => format!(
                "pen[{}]",
                ps.iter()
                    .map(|i| format!(
                        "{}: tilt {:?} rot {:?} dist {:?} btn {:?}",
                        i.id, i.tilt, i.rotation, i.distance, i.buttons
                    ))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            Record::Pointer(ptr) => format!(
                "pointer[btn {:#b} abs {:?} rel {:?} wheel {:?}]",
                ptr.buttons, ptr.abs, ptr.rel, ptr.wheel
            ),
            Record::Keys(k) => format!(
                "keys[first {} events {:?} held {:?}]",
                k.first, k.events, k.held
            ),
            Record::Gamepad(g) => format!("gamepad[{} btn {:#x}]", g.index, g.buttons),
        })
        .collect();
    format!(
        "v{} seq {} {}{}",
        sealed as u8,
        p.seq,
        if ours { "" } else { "WRONG TOKEN " },
        recs.join(" ")
    )
}

/// The input part of a session, as `luchd` decides it before the capture starts.
pub struct Config {
    pub dbus: zbus::Connection,
    /// The receiver said "input" in its welcome.
    pub receiver_can: bool,
    /// The person said "always" for this receiver before.
    pub always: bool,
    /// The receiver seals input (`input_sealed` in its welcome, PROTOCOL.md 4i).
    pub receiver_seals: bool,
}

/// Where input may come from at all: `LUCH_INPUT=off` turns it off, `uinput` skips the portal.
pub fn mode() -> &'static str {
    match std::env::var("LUCH_INPUT").as_deref() {
        Ok("off") => "off",
        Ok("uinput") => "uinput",
        Ok("portal") => "portal",
        _ => "auto",
    }
}
