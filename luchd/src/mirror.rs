//! Screen mirroring: xdg-desktop-portal ScreenCast -> PipeWire -> VA-API H.264 + Opus -> Luch v1 UDP.
//!
//! Latency rules borrowed from Sunshine/Moonlight: newest frame only, no B-frames, one reference,
//! one-frame CPB, IDR only on request, packets sent straight from the encoder thread.

use std::{
    net::{IpAddr, SocketAddr, UdpSocket},
    os::fd::{AsRawFd, OwnedFd},
    sync::{
        atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use ashpd::desktop::{
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType, StartCastOptions},
    PersistMode,
};
use futures_util::StreamExt;
use gstreamer::{self as gst, prelude::*};
use gstreamer_app as gst_app;
use serde_json::{json, Value};
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{broadcast, mpsc};

use crate::display::{Layout, Size};
use crate::ladder::{Begun, Climb, Refusal, Rung, Start, Step};

static VIRTUAL_SETUP: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
use luch_proto::control;
use luch_proto::red;
pub use luch_proto::session::{kbps_for, session_size, AUDIO_BPS, AUDIO_FRAME_MS, FPS};
use luch_proto::wire::{
    self, header, opus_head, F_CONFIG, F_IDR, HEADER, KIND_AUDIO, KIND_VIDEO, SHARD,
};

/// Latest numbers for one mirroring session, shared with D-Bus `Stats`.
pub type Stats = Arc<Mutex<Value>>;

/// The web receiver's media, one bounded queue per kind to its websocket writer: a sound frame never takes a picture's
/// place, and either kind keeps its order.
#[derive(Clone)]
pub struct WebMedia {
    pub video: mpsc::Sender<Vec<u8>>,
    pub audio: mpsc::Sender<Vec<u8>>,
}

impl WebMedia {
    /// The queues and their ends for the writer: a few frames of picture (a browser that lags must skip to a keyframe
    /// rather than fall behind) and more of sound, whose frames are small and frequent.
    pub fn new() -> (Self, mpsc::Receiver<Vec<u8>>, mpsc::Receiver<Vec<u8>>) {
        let (video, vrx) = mpsc::channel(4);
        let (audio, arx) = mpsc::channel(8);
        (WebMedia { video, audio }, vrx, arx)
    }
}

/// A stream that is not Luch's own, such as a Miracast sink's MPEG-TS (tv/wfd): it gets every frame straight from the
/// encoder and the capture, on their threads, as a Luch receiver's sockets do.
pub trait MediaSink: Send + Sync {
    /// One encoded picture; `idr` when it is a keyframe with its parameter sets. `pts_us` is the capture time.
    fn video(&self, data: &[u8], idr: bool, pts_us: u64);
    /// A frame of sound in the session's format (PCM for a sink).
    fn audio(&self, data: &[u8], pts_us: u64);
}

/// A sink's part of a session: where the frames go and how they must be made.
#[derive(Clone)]
pub struct Sink {
    pub media: Arc<dyn MediaSink>,
    /// The H.264 profile the sink was promised, by FFmpeg's name ("constrained_baseline", "high"); None for the
    /// encoder's own.
    pub profile: Option<&'static str>,
    /// Pictures a second, as its mode says.
    pub fps: u32,
    /// Its player buffers seconds before it plays (DLNA): a keyframe may take the room of many pictures.
    pub buffered: bool,
}

/// How a session's pictures are made: by both of its captures, the portal's encoder and luch-kms.
#[derive(Clone, Copy)]
struct Picture {
    codec: &'static str,
    size: Size,
    /// The bitrate (kbit/s): `kbps_for` the size, capped by what the receiver takes (`Target::kbps`).
    kbps: u32,
    /// The H.264 profile, by FFmpeg's name; None for the encoder's own.
    profile: Option<&'static str>,
    /// A frame every 1/fps s even on a still screen (a sink), not every 2/fps s.
    steady: bool,
    /// Pictures a second: FPS, or a sink's mode's rate (a sink offering 1080p30 but 640x480 at 60 gets 30).
    fps: u32,
    /// The receiver buffers seconds (`Sink::buffered`): see `vbv_ms`.
    buffered: bool,
    /// The portal's path: how it encodes (luch-kms encodes by itself).
    encoding: Encoding,
    /// luch-kms's: whether the stream is HDR10, for a receiver that takes both; luch-kms then tells when the picture's
    /// own colour becomes the other. None: SDR throughout, an HDR picture tone-mapped.
    hdr: Option<bool>,
}

impl Picture {
    /// The encoder's rate buffer (ms): one picture, so that none waits behind a large one on the link; for a receiver
    /// that buffers seconds, half a second. Its stream has a keyframe every second, and one held to a picture's share
    /// (33 KB at 8 Mbit/s and 30 fps) broke the whole screen into blocks each time, a still one too.
    fn vbv_ms(&self) -> u32 {
        if self.buffered {
            500
        } else {
            (1000 / self.fps).max(1)
        }
    }
}

/// How often a picture goes out on a still screen (ms): at half the rate for a Luch receiver; at the full rate for a
/// sink, which buffers a number of frames rather than a time, so fewer frames would mean more delay.
fn keepalive_ms(steady: bool, fps: u32) -> u32 {
    if steady {
        1000 / fps
    } else {
        2000 / fps
    }
}

/// Keeps a capture to `fps` pictures a second on a faster screen (120, 144 Hz): a sink was promised its mode's rate
/// and buffers frames, so more of them is only more delay. A picture is let through when it is at most a quarter
/// frame early for its slot; the slots do not pile up after a pause. Frames are dropped before they are encoded, so
/// no reference is lost.
pub struct Pacer {
    frame_us: u64,
    due_us: Option<u64>,
}

impl Pacer {
    pub fn new(fps: u32) -> Pacer {
        Pacer {
            frame_us: 1_000_000 / fps.max(1) as u64,
            due_us: None,
        }
    }

    /// Whether the picture captured at `now_us` goes out; a forced keyframe always does.
    pub fn take(&mut self, now_us: u64, force: bool) -> bool {
        let due = self.due_us.unwrap_or(now_us);
        if !force && now_us + self.frame_us / 4 < due {
            return false;
        }
        let next = due + self.frame_us;
        self.due_us = Some(if next > now_us {
            next
        } else {
            now_us + self.frame_us
        });
        true
    }
}

/// What this computer's picture can be (luch_proto::color): SDR only from the portal, whose capture takes no HDR yet;
/// the start says BT.709 and the encoders write it (enc.c, cpu_chain).
const COLOR: luch_proto::color::Sender<'static> = luch_proto::color::SDR_ONLY;
/// luch-kms's while the picture itself is HDR (a game that draws in it, an HDR screen): HDR10, in HEVC.
const KMS_HDR: luch_proto::color::Sender<'static> = luch_proto::color::Sender {
    hdr: &["pq"],
    ten_bit: &[luch_proto::session::HEVC],
};

/// Whether the fast mode's picture in `codec` can go to the receiver of `welcome` in HDR10 when it is HDR.
fn takes_hdr(welcome: &Value, codec: &str) -> bool {
    luch_proto::color::choose(welcome, codec, &KMS_HDR)
        .color
        .is_hdr()
}

/// Where and what to mirror.
pub struct Target {
    pub name: String,
    /// The receiver's welcome, for the picture's colour (luch_proto::color::choose); null for a receiver not of ours
    /// (a browser, Cast, a Miracast sink), which gets SDR.
    pub welcome: Value,
    /// The receiver's address, of either family (a link-local IPv6 one is reached on `ifname`).
    pub address: IpAddr,
    /// This computer's address on the control connection: the media is sent from it (PROTOCOL.md 2, 4), the
    /// receiver takes it only from there. None where there is no such connection (Cast, Miracast, the browser).
    pub local: Option<IpAddr>,
    pub ifname: String,
    pub source: SourceType,
    pub size: Size,
    /// Full screen straight from KMS scanout via the privileged luch-kms helper (lowest latency).
    pub kms: bool,
    /// The picture's codec (luch_proto::session::pick_codec): one this path encodes (`encoders`) and the receiver
    /// decodes, "video/av01", "video/hevc" or "video/avc".
    pub codec: &'static str,
    /// The codecs every receiver of the picture shows (luch_proto::session::shows), when they are receivers of ours:
    /// the ladder's other rungs (ladder.rs) when `codec`'s encoder refuses at the start. Empty for any other receiver,
    /// which keeps `codec`.
    pub shows: Vec<&'static str>,
    /// The size of each rung of the ladder (ladder::Sizes, display::rung_size): a step down to another codec, or to
    /// H.264 on the CPU, starts again at that one's size. None: every rung at `size` (a virtual monitor, a receiver
    /// not of ours whose size was agreed).
    pub sizes: Option<crate::ladder::Sizes>,
    /// Web receiver: browsers take no UDP, media goes over its websocket instead.
    pub niri_virtual: bool,
    pub mirror169: bool,
    /// The receiver draws the picture as it comes over its whole screen (the old way's AirPlay receivers): the
    /// shared screen's shape is kept inside the box with bars of ours, not sent as its own shape.
    pub boxed: bool,
    pub ws: Option<WebMedia>,
    /// A TV with Google Cast: media goes into its Cast Streaming session instead (tv/cast_stream).
    pub cast: Option<crate::tv::cast_stream::Media>,
    /// The most bitrate the receiver takes (kbit/s), 0 for no limit: the picture gets `kbps_for` its size, or this.
    pub kbps: u32,
    /// A sink that takes the media itself (a Miracast sink): no Luch streams, no sockets of ours.
    pub sink: Option<Sink>,
    /// The `audio` part of `start` (limits::start_audio), or None for the picture only.
    pub audio: Option<Value>,
    /// The format the session's sound is captured in (limits::agree): Opus, or raw PCM (limits::PCM).
    pub sound: &'static str,
    /// Each sound packet carries copies of earlier frames (limits::agree_red, PROTOCOL.md 4): to every receiver of the
    /// sound at the start, and to one that joins later if it reads them.
    pub red: bool,
    /// Sound only, like a speaker (PROTOCOL.md 4d): no capture of the screen, no video stream.
    pub audio_only: bool,
    /// The scale of a virtual monitor (display::virtual_scale): 2 for an iPad, so its desktop is at Retina size.
    pub virtual_scale: f64,
    /// The receiver's input may drive this computer once the person allows it (PROTOCOL.md 4i).
    pub input: Option<crate::input::Config>,
    /// The receiver's id: what an "always" is remembered by.
    pub id: String,
    /// Played in step with other receivers (PROTOCOL.md 4k), None for a session of its own as before.
    pub group: Option<Group>,
    /// Hears the id of each member that leaves the group (removed, or by itself) while the others play on.
    pub left: mpsc::UnboundedSender<String>,
    /// A test tone instead of this computer's sound (Tone::from_env).
    pub tone: Option<Tone>,
    /// The monitor or window named with the source (`monitor:HDMI-1`, `window:0x3a00007`): the X11 path's (x11.rs).
    pub pick: Option<crate::x11::Pick>,
}

/// A steady sine sent instead of the computer's sound, to measure the sound path (docs/audio.md):
/// `LUCH_TEST_TONE=997` (Hz), and `LUCH_TEST_DRIFT_PPM=200` for a sender whose sound clock runs that much fast
/// (48009.6 samples a second at 200), as a sound card's crystal may.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tone {
    pub freq: f64,
    pub drift_ppm: f64,
    /// Set (the sound path's recorded runs): the tone is not live but made a 5 ms buffer at a time as the gate lets
    /// one through, so what luchd sends is the same however busy the machine is (no wall clock to fall behind).
    pub gate: Option<&'static Gate>,
}

/// Lets a paced tone's buffers through one permit each (`Tone::gate`); once closed, none.
#[derive(Debug, Default)]
pub struct Gate {
    /// Permits left, and whether it is closed.
    state: Mutex<(u64, bool)>,
    turn: std::sync::Condvar,
}

impl PartialEq for Gate {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Gate {
    /// `n` more buffers may go.
    #[cfg(test)]
    pub fn allow(&self, n: u64) {
        self.state.lock().unwrap().0 += n;
        self.turn.notify_all();
    }

    /// Nothing more goes: a buffer waiting is let go of (and dropped).
    #[cfg(test)]
    pub fn close(&self) {
        self.state.lock().unwrap().1 = true;
        self.turn.notify_all();
    }

    /// Waits for a permit and takes it; false once closed.
    fn pass(&self) -> bool {
        let mut s = self.state.lock().unwrap();
        loop {
            if s.1 {
                return false;
            }
            if s.0 > 0 {
                s.0 -= 1;
                return true;
            }
            s = self.turn.wait(s).unwrap();
        }
    }
}

impl Tone {
    pub fn from_env() -> Option<Tone> {
        let num = |k: &str| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.trim().parse::<f64>().ok())
        };
        let freq = num("LUCH_TEST_TONE").filter(|f| *f > 0.0 && *f < 24_000.0)?;
        Some(Tone {
            freq,
            drift_ppm: num("LUCH_TEST_DRIFT_PPM").unwrap_or(0.0),
            gate: None,
        })
    }

    /// The source in a pipeline description: half of full scale, in 5 ms buffers.
    fn source(&self) -> String {
        format!(
            "audiotestsrc is-live={} wave=sine freq={} volume=0.5 samplesperbuffer=240 \
             ! audio/x-raw,format=S16LE,rate=48000,channels=2",
            self.gate.is_none(),
            self.freq
        )
    }

    /// The tone's pipeline clock: the system clock, `drift_ppm` fast. The live tone is made by it, and the pts are on
    /// it, as on a computer whose crystal is off; the receiver plays by its own.
    fn clock(&self) -> gst::Clock {
        let c = gst::glib::Object::new::<gst::SystemClock>();
        let now = c.internal_time();
        let denom = 10_000_000u64;
        let num = (denom as f64 * (1.0 + self.drift_ppm / 1e6)).round() as u64;
        c.set_calibration(now, now, num, denom);
        c.upcast()
    }
}

/// A group session (PROTOCOL.md 4k): this target and its other members present every frame at pts + D.
pub struct Group {
    pub id: String,
    pub timeline: u32,
    pub mode: crate::sync::Mode,
    pub tolerance_ms: f64,
    pub floor_ms: f64,
    /// The target's own part: its id (for its correction), role and correction.
    pub primary: MemberId,
    pub members: Vec<Member>,
    /// AirPlay devices playing the sound with it, their sessions open (airplay/group.rs).
    pub speakers: Vec<crate::airplay::group::Speaker>,
}

/// Who a member is and what it presents.
#[derive(Clone)]
pub struct MemberId {
    pub id: String,
    pub name: String,
    /// "video", "audio" or "both".
    pub role: String,
    pub offset_ms: f64,
}

/// Another receiver of a group: its control channel and where its streams go.
pub struct Member {
    pub who: MemberId,
    pub address: IpAddr,
    /// This computer's address on its control connection (`Target::local`).
    pub local: Option<IpAddr>,
    pub ifname: String,
    pub audio: Option<Value>,
    /// The sound formats it plays (limits::plays): it gets sound only in the session's own.
    pub plays: Vec<&'static str>,
    /// It reads redundant copies of sound frames (limits::reads_red).
    pub red: bool,
    pub cmd: mpsc::Sender<Cmd>,
    pub events: broadcast::Receiver<Value>,
    /// The codecs it shows (luch_proto::session::shows): what a group's picture may be in while it is a member.
    pub shows: Vec<&'static str>,
}

impl MemberId {
    pub fn video(&self) -> bool {
        self.role != "audio"
    }

    pub fn audio(&self) -> bool {
        self.role != "video"
    }
}

/// The person cancelled the portal's dialog: the show did not start, and nothing failed.
pub const PORTAL_CANCELLED: &str = "no screen was chosen (the dialog was cancelled)";
/// The show was stopped while the portal's dialog waited for an answer.
pub const PORTAL_STOPPED: &str = "stopped while the screen-sharing dialog was open";
/// The Stats of a show while its picture is asked for (docs/dbus.md): the portal's dialog, or on an X11 desktop without
/// one (LUCH-44) the click on the window to show when none is named; a named X11 monitor or window asks nobody (`{}`).
pub fn asking(route: crate::x11::Route, source: SourceType, picked: bool) -> Value {
    use crate::x11::Route;
    match route {
        Route::X11 if source == SourceType::WINDOW && !picked => json!({
            "state": "asking", "asks": "click",
            "waiting_for": "a click on the window to show, on this computer (a right click cancels)",
        }),
        Route::X11 => json!({}),
        Route::Portal | Route::PortalThenX11 => json!({
            "state": "asking", "asks": "dialog",
            "waiting_for": "the screen-sharing dialog on this computer",
        }),
    }
}

/// Nobody answered the portal's dialog in `PORTAL_WAIT`.
pub const PORTAL_UNANSWERED: &str =
    "nobody answered the screen-sharing dialog in 2 minutes (is this computer's screen locked?)";
/// How long a portal's dialog may wait for its answer.
pub const PORTAL_WAIT: Duration = Duration::from_secs(120);

/// A portal call that shows a dialog (Start), until the person answers it, the show is stopped (`cancel`), or
/// `wait` passes: the caller then closes the session, which takes the dialog away, and the show's slot is free.
pub(crate) async fn dialog<T>(
    answer: impl std::future::Future<Output = ashpd::Result<T>>,
    cancel: &tokio::sync::Notify,
    wait: Duration,
) -> Result<ashpd::Result<T>, &'static str> {
    tokio::select! {
        r = tokio::time::timeout(wait, answer) => r.map_err(|_| PORTAL_UNANSWERED),
        _ = cancel.notified() => Err(PORTAL_STOPPED),
    }
}

/// The handle token of a portal call's options (ashpd makes one for each call): its Request's object path ends in it.
pub(crate) fn handle_token<T: serde::Serialize + ashpd::zbus::wire::Type>(
    options: &T,
) -> Option<String> {
    use ashpd::zbus::wire::{serialized::Context, to_bytes, OwnedVariant, LE};
    let data = to_bytes(Context::new(LE, 0), options).ok()?;
    let (all, _): (std::collections::HashMap<String, OwnedVariant>, _) = data.deserialize().ok()?;
    String::try_from(all.get("handle_token")?.try_clone().ok()?).ok()
}

/// The object path of the portal's Request for a call made on `conn` with `token` (the portal's documented form).
fn request_path(unique_name: &str, token: &str) -> String {
    format!(
        "/org/freedesktop/portal/desktop/request/{}/{token}",
        unique_name.trim_start_matches(':').replace('.', "_")
    )
}

/// The dialog of a portal call given up on (nobody answered it, or the show was stopped) taken away (Request.Close):
/// closing the session alone leaves xdg-desktop-portal-gnome's dialog on the screen. Nothing happens where the
/// request is gone already.
pub(crate) async fn close_request(conn: &ashpd::zbus::Connection, token: Option<String>) {
    let (Some(token), Some(me)) = (token, conn.unique_name()) else {
        return;
    };
    let path = request_path(me.as_str(), &token);
    let close = conn.call_method(
        Some("org.freedesktop.portal.Desktop"),
        path.as_str(),
        Some("org.freedesktop.portal.Request"),
        "Close",
        &(),
    );
    if let Ok(Err(e)) = tokio::time::timeout(Duration::from_secs(2), close).await {
        eprintln!("[luchd] portal: the dialog's request did not close ({e})");
    }
}

const RECEIVER_ENDED: &str = "the receiver ended it: ";

/// A show that ended or did not start for a reason that is nobody's failure: the person cancelled the screen
/// choice, closed the receiver's window, another device took the receiver, or the screen is off (the fast mode). Clients hear it (MirrorFailed); it
/// is never sent as a crash report.
pub fn expected_end(e: &str) -> bool {
    quiet_end(e)
        || e.starts_with(RECEIVER_BUSY)
        || e.starts_with(KMS_MISSING)
        || e.starts_with(NO_SCREENCAST)
        || e.contains(SCREEN_GONE)
        || e.starts_with(crate::x11::WINDOW_GONE)
        || e.starts_with(X11_NO_VIRTUAL)
        || e.starts_with(PICK_NOT_HERE)
}

/// Of those, the ends that need no words at all where a show's failure is told only when it is one (a cancelled
/// dialog, the receiver's own stop, the screen off).
pub fn quiet_end(e: &str) -> bool {
    [
        PORTAL_CANCELLED,
        PORTAL_STOPPED,
        PORTAL_UNANSWERED,
        crate::x11::NOT_CLICKED,
    ]
    .contains(&e)
        || e.starts_with(RECEIVER_ENDED)
        || e.contains(SCREEN_OFF)
}

/// The start of the words for a receiver that refused the start as busy (another device shows, and nobody there
/// let this one in).
const RECEIVER_BUSY: &str = "the receiver is busy: ";
/// The start of the words for the fast mode without luch-kms installed.
const KMS_MISSING: &str = "the fast mode needs luch-kms, which is not installed here";
/// pipewiresrc's "target not found" in words: the portal's stream is gone (LUCH-19, 38).
const SCREEN_GONE: &str =
    "the shared screen went away (sharing stopped from the desktop, or the screen was unplugged)";
/// The desktop's xdg-desktop-portal has no screen sharing at all (LUCH-44).
const NO_SCREENCAST: &str = "this desktop has no screen sharing (its xdg-desktop-portal has no \
     org.freedesktop.portal.ScreenCast; on X11 luchd records the X server instead); the fast mode (luch-kms) \
     captures without it";
/// The compositor's stream and the capture agreed on no format (LUCH-4D, 3V): the kept choice is forgotten.
const FORMAT_REFUSED: &str =
    "the desktop's screen sharing offered no picture format this capture takes; the \
     screen chosen before is forgotten: show again to pick it anew";

/// How a show ended or did not start, when not as asked: an outcome is told to the person (MirrorFailed) and is
/// nobody's failure, so it is never sent as a crash report; a failure is both.
#[derive(Debug, PartialEq)]
pub enum End {
    Outcome(String),
    Failure(String),
}

impl End {
    pub fn text(&self) -> &str {
        match self {
            End::Outcome(s) | End::Failure(s) => s,
        }
    }

    pub fn is_outcome(&self) -> bool {
        matches!(self, End::Outcome(_))
    }
}

impl std::fmt::Display for End {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.text())
    }
}

/// An error in words from the code under a show: an outcome when its words are one (`expected_end`).
impl From<String> for End {
    fn from(e: String) -> End {
        if expected_end(&e) {
            End::Outcome(e)
        } else {
            End::Failure(e)
        }
    }
}

impl From<&str> for End {
    fn from(e: &str) -> End {
        End::from(e.to_string())
    }
}

/// Why luch-kms' stream ended (`why`, its last words or how it stopped), as the show's end. Without CAP_SYS_ADMIN it
/// reads no screen: the person's to set right (LUCH-2B), said with why when the file has it and the kernel ignores it.
fn kms_end(why: String) -> End {
    if kms_without_gl(&why) {
        *KMS_UNUSABLE.lock().unwrap() = Some((why.clone(), None));
    }
    kms_end_in(why, x11_here())
}

/// Whether luchd runs in an X11 session (x11_session).
fn x11_here() -> bool {
    let var = |n: &str| std::env::var(n).unwrap_or_default();
    x11_session(
        &var("XDG_SESSION_TYPE"),
        &var("WAYLAND_DISPLAY"),
        &var("DISPLAY"),
    )
}

/// How long the fast mode is left alone after luch-kms crashed a show to its end: a GPU reset may be over by then, a
/// driver that aborts it every time (NVIDIA's on Linux Mint, LUCH-EP) costs a few seconds once in a while.
const KMS_CRASHED_FOR: Duration = Duration::from_secs(3600);

/// In the words of a show that luch-kms' crashes ended: luchd starts it again by the screen's other way by itself.
const KMS_GOES_ON: &str = "the fast mode crashed on this computer's GPU";

/// Whether the show that ended with `reason` is to start again by the screen's other way (kms_crash_end).
pub fn goes_on_otherwise(reason: &str) -> bool {
    reason.contains(KMS_GOES_ON)
}

/// The end of a show whose luch-kms crashed (`why`) with nothing left to go on with in the fast mode: remembered, so
/// that the next show, which luchd starts at once (main.rs mirror_failed), goes the other way. An outcome: the crash
/// itself is reported where it is met.
pub(crate) fn kms_crash_end(why: String) -> End {
    *KMS_UNUSABLE.lock().unwrap() = Some((why.clone(), Some(std::time::Instant::now())));
    kms_crash_words(&why, x11_here())
}

fn kms_crash_words(why: &str, x11: bool) -> End {
    End::Outcome(format!(
        "{KMS_GOES_ON}: the screen goes on through {} (the `monitor` mode) ({why})",
        other_way(x11)
    ))
}

/// What shows the screen where the fast mode cannot.
fn other_way(x11: bool) -> &'static str {
    if x11 {
        "the X server"
    } else {
        "the desktop's screen sharing"
    }
}

/// Whether luchd runs in an X11 session, from XDG_SESSION_TYPE, WAYLAND_DISPLAY and DISPLAY. A systemd user unit often
/// has no XDG_SESSION_TYPE (i3, Xfce, Cinnamon and MATE import only DISPLAY and XAUTHORITY), and startx leaves "tty":
/// then a DISPLAY without a WAYLAND_DISPLAY is X11.
pub(crate) fn x11_session(session_type: &str, wayland_display: &str, display: &str) -> bool {
    session_type == "x11"
        || (session_type != "wayland" && wayland_display.is_empty() && !display.is_empty())
}

/// luch-kms' note when no plane shows a picture and NVIDIA's card has a display (kms.c no_screen_words): a screen that
/// is off, or NVIDIA's X driver, which shows the screen without KMS.
const KMS_NVIDIA_NO_PLANE: &str =
    "(NVIDIA: under X11 NVIDIA's X driver shows the screen without KMS)";

/// kms_end in an X11 session (`x11`) or another: under X11 luch-kms' NVIDIA note is NVIDIA's X driver, the person's to
/// choose around, said, and no quiet screen that is off.
/// luch-kms found no OpenGL ES it can convert the screen with on the GPU that shows it (LUCH-B4: "EGL context
/// failed" on nouveau, Linux Mint with an Intel and an NVIDIA GPU): remembered for this run of luchd, and the fast
/// mode's next shows go the screen's other way (main.rs without_kms) instead of failing the same way.
/// A luch-kms that crashed is remembered the same way, since when it did (KMS_CRASHED_FOR).
static KMS_UNUSABLE: Mutex<Option<(String, Option<std::time::Instant>)>> = Mutex::new(None);

/// Whether luch-kms' last words `why` are its GPU's OpenGL ES failing it (kms.c egl_init).
fn kms_without_gl(why: &str) -> bool {
    [
        "EGL init failed",
        "EGL context failed",
        "no glEGLImageTargetTexture2DOES",
    ]
    .iter()
    .any(|k| why.contains(k))
}

/// Why the fast mode cannot run on this computer's GPU, once luch-kms said so in this run (KMS_UNUSABLE).
pub fn kms_unusable() -> Option<String> {
    unusable_at(&KMS_UNUSABLE.lock().unwrap(), std::time::Instant::now())
}

fn unusable_at(
    known: &Option<(String, Option<std::time::Instant>)>,
    now: std::time::Instant,
) -> Option<String> {
    let (why, crashed) = known.as_ref()?;
    crashed
        .is_none_or(|t| now.duration_since(t) < KMS_CRASHED_FOR)
        .then(|| why.clone())
}

fn kms_end_in(why: String, x11: bool) -> End {
    if kms_without_gl(&why) {
        return End::Outcome(format!(
            "the fast mode cannot use this computer's GPU to read the screen ({why}): show again, and the screen goes \
             through {} instead (the `monitor` mode); a GPU driver with OpenGL ES 3 lets the fast mode work",
            other_way(x11)
        ));
    }
    if why.contains(KMS_NVIDIA_NO_PLANE) && x11 {
        return End::Outcome(
            "the fast mode cannot read this screen: under X11 NVIDIA's own X driver shows it without the kernel's \
             modesetting, which is what the fast mode reads. Choose another mode, or a Wayland session"
                .into(),
        );
    }
    if why.contains("without CAP_SYS_ADMIN") {
        return End::Outcome(kms_cap_ignored().unwrap_or(why));
    }
    End::from(why)
}

/// Why the fast mode cannot read the screen although luch-kms at `path` has the capability on file (`has_cap`): the
/// kernel ignores file capabilities on a file system mounted `nosuid` (a home of its own) and for a process with
/// `no_new_privs` (a systemd unit's NoNewPrivileges=, a sandbox), which its children inherit. None when it has no
/// capability on file (setcap is the answer then) or nothing keeps it from working.
fn cap_ignored(has_cap: bool, nosuid: bool, no_new_privs: bool, path: &str) -> Option<String> {
    if !has_cap {
        return None;
    }
    if nosuid {
        return Some(format!(
            "the fast mode cannot read the screen: luch-kms has its permission, but {path} is on a file system \
             mounted nosuid, where the kernel ignores it. Install luch-kms elsewhere (/usr/local/bin) and set \
             LUCH_KMS to it. The other modes work meanwhile"
        ));
    }
    no_new_privs.then(|| {
        "the fast mode cannot read the screen: luch-kms has its permission, but luchd runs with NoNewPrivileges \
         (its systemd unit, or a sandbox), which keeps the programs it starts from using it. Take NoNewPrivileges= \
         out of luchd's unit, or run `luch-kms --serve` outside it. The other modes work meanwhile"
            .to_string()
    })
}

/// cap_ignored for the luch-kms this luchd starts.
fn kms_cap_ignored() -> Option<String> {
    let exe = kms_exe();
    let path = exe.to_str()?;
    cap_ignored(
        crate::update::has_cap(path),
        mounted_nosuid(path),
        no_new_privs(),
        path,
    )
}

/// Whether `path` is on a file system mounted nosuid.
fn mounted_nosuid(path: &str) -> bool {
    let Ok(c) = std::ffi::CString::new(path) else {
        return false;
    };
    // SAFETY: a NUL-terminated path and a zeroed struct for statvfs to fill.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statvfs(c.as_ptr(), &mut st) } == 0) && st.f_flag & libc::ST_NOSUID != 0
}

/// Whether luchd runs with no_new_privs (inherited by luch-kms).
fn no_new_privs() -> bool {
    std::fs::read_to_string("/proc/self/status").is_ok_and(|s| {
        s.lines()
            .any(|l| l.starts_with("NoNewPrivs:") && l.trim_end().ends_with('1'))
    })
}

/// luch-kms' words when no display shows a picture (kms.c): the screen is off, nothing failed.
const SCREEN_OFF: &str = "the screen is off or asleep";

/// A receiver's `stop` that is an ordinary end, in words; None for any other.
fn receiver_stop(v: &Value) -> Option<String> {
    let why = match v["reason"].as_str()? {
        "back" => "Back was pressed on it",
        "screen_closed" => "it left the picture (Home, another app, or its window closed)",
        "replaced" => "another device took its place",
        "stopped_elsewhere" => "another device stopped it",
        _ => return None,
    };
    Some(format!("{RECEIVER_ENDED}{why}"))
}

/// A portal call's failure in words, or PORTAL_CANCELLED when the person closed its dialog. A D-Bus error is told by
/// its name and message: ashpd shows one the bus knows (org.freedesktop.DBus.Error.*) only as "FDO error" (LUCH-2P).
pub(crate) fn portal_error(what: &str, e: ashpd::Error) -> String {
    use ashpd::zbus::{DBusError, Error as Bus};
    let bus = |e: &Bus| match e {
        Bus::FDO(f) => format!("{}: {}", f.name(), f.description().unwrap_or("no details")),
        e => e.to_string(),
    };
    // LUCH-44: a portal without the interface at all (Cinnamon, MATE, Xfce on X11) answers InvalidArgs or
    // UnknownInterface naming it, in the desktop's language.
    let no_screencast = |e: &Bus| match e {
        Bus::FDO(f) => {
            let name = f.name();
            let words = f.description().unwrap_or("");
            (name.ends_with(".InvalidArgs")
                || name.ends_with(".UnknownInterface")
                || name.ends_with(".UnknownMethod"))
                && (words.contains("org.freedesktop.portal.ScreenCast")
                    || words.contains("org.freedesktop.portal.RemoteDesktop"))
        }
        _ => false,
    };
    match e {
        ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled) => PORTAL_CANCELLED.into(),
        ashpd::Error::Zbus(z) | ashpd::Error::Portal(ashpd::PortalError::ZBus(z))
            if no_screencast(&z) =>
        {
            NO_SCREENCAST.to_string()
        }
        ashpd::Error::Zbus(z) | ashpd::Error::Portal(ashpd::PortalError::ZBus(z)) => {
            format!("{what}: {}", bus(&z))
        }
        e => format!("{what}: {e}"),
    }
}

/// The portal refused a kept restore token (from an older portal, or written by another one): it is forgotten and
/// the person asked again.
pub(crate) fn refused_restore_token(e: &ashpd::Error) -> bool {
    matches!(e, ashpd::Error::Portal(ashpd::PortalError::InvalidArgument(m)) if m.contains("estore token"))
}

/// The cursor drawn into the picture where the portal can, else what it offers: a portal without the embedded
/// cursor (wlroots' before 0.8, some X11 setups) refuses a request for it outright ("Unavailable cursor mode 2").
/// None when it does not say: the request then names no mode.
pub(crate) async fn cursor_mode(sc: &Screencast) -> Option<CursorMode> {
    let offered = sc.available_cursor_modes().await.ok()?;
    [
        CursorMode::EMBEDDED,
        CursorMode::METADATA,
        CursorMode::HIDDEN,
    ]
    .into_iter()
    .find(|m| offered.contains(*m))
}

/// The kinds of picture this desktop's portal captures (its AvailableSourceTypes); None when it cannot be asked.
/// As bits: monitor 1, window 2, virtual 4 (the portal's own).
pub(crate) async fn portal_source_types() -> Option<u32> {
    let sc = Screencast::new().await.ok()?;
    sc.available_source_types().await.ok().map(|f| f.bits())
}

/// Whether a show of `source` ("monitor", "window", "virtual") can be had from a portal that captures `offered`.
/// The fast mode and niri's own screen do without the portal; a portal that cannot be asked is taken to give all.
pub(crate) fn portal_gives(source: &str, offered: Option<u32>) -> bool {
    let Some(offered) = offered else {
        return true;
    };
    match source {
        "monitor" => offered & 1 != 0,
        "window" => offered & 2 != 0,
        "virtual" => {
            offered & 4 != 0
                || (std::env::var_os("NIRI_SOCKET").is_some() && niri_virtual_available())
        }
        _ => true,
    }
}

/// Whether this desktop's portal can capture `source` at all: a virtual screen is GNOME's and KDE's, not wlroots'
/// or Hyprland's (LUCH-14 asked for one on such a desktop). Said in words before the person sees any dialog.
pub(crate) async fn offers(sc: &Screencast, source: SourceType) -> Result<(), String> {
    let Ok(offered) = sc.available_source_types().await else {
        return Ok(());
    };
    if offered.contains(source) {
        return Ok(());
    }
    let what = if source == SourceType::VIRTUAL {
        "a second (virtual) screen"
    } else if source == SourceType::WINDOW {
        "one window"
    } else {
        "the whole screen"
    };
    let mut can = Vec::new();
    if offered.contains(SourceType::MONITOR) {
        can.push("the whole screen");
    }
    if offered.contains(SourceType::WINDOW) {
        can.push("one window");
    }
    if offered.contains(SourceType::VIRTUAL) {
        can.push("a second screen");
    }
    Err(format!(
        "this desktop's screen sharing (its xdg-desktop-portal) cannot show {what}; it can show: {}",
        if can.is_empty() { "nothing".to_string() } else { can.join(", ") }
    ))
}

/// The start of a refusal of the sound's format: the show then goes on without sound (`start_without_sound`).
const SOUND_REFUSED: &str = "the receiver does not play the sound format ";

/// `{"t":"error","code":"codec","detail":"audio/…","for":"start"}`: the receiver refuses the sound, not the show.
fn sound_refused(v: &Value) -> bool {
    v["t"] == "error"
        && v["code"] == "codec"
        && v["detail"]
            .as_str()
            .is_some_and(|d| d.starts_with("audio/"))
}

/// A start whose sound the receiver refused, sent again without it: the picture goes on, silent, said in the log.
/// The receiver's `ready`; None when there was no sound to drop (the refusal stands).
async fn start_without_sound(
    name: &str,
    why: &str,
    start: &mut Value,
    cmd: &mpsc::Sender<Cmd>,
    events: &mut broadcast::Receiver<Value>,
) -> Option<Result<Value, String>> {
    start.as_object_mut()?.remove("audio")?;
    eprintln!("[luchd] {name}: {why}: showing without sound");
    if cmd.send(Cmd::Send(start.clone())).await.is_err() {
        return Some(Err("control channel closed".into()));
    }
    Some(await_ready(events).await)
}

/// A start in `codec` (the show's first, or the next rung of its ladder after a refusal, as a new size is: the same
/// start with its codec changed, and the picture's colour for it and the receiver of `welcome`: PROTOCOL.md 4,
/// `video.color`, luch_proto::color), and the receiver's `ready` with the ports and key of the session it made anew. A
/// receiver that refuses its sound gets the start again without it (start_without_sound), and `start` keeps that.
#[allow(clippy::too_many_arguments)]
async fn start_in(
    name: &str,
    codec: &'static str,
    welcome: &Value,
    start: &mut Value,
    cmd: &mpsc::Sender<Cmd>,
    events: &mut broadcast::Receiver<Value>,
    full_range: bool,
    colour: &luch_proto::color::Sender<'_>,
) -> Result<Value, String> {
    if let Some(video) = start.get_mut("video") {
        video["codec"] = json!(codec);
    }
    luch_proto::color::put(start, welcome, colour);
    // The VPU's YUV is full range (hantro.rs), as its SPS says.
    if full_range {
        if let Some(c) = start
            .get_mut("video")
            .and_then(|v| v.get_mut("color"))
            .filter(|c| c.is_object())
        {
            c["range"] = json!("full");
        }
    }
    cmd.send(Cmd::Send(start.clone()))
        .await
        .map_err(|_| "control channel closed")?;
    match await_ready(events).await {
        Err(e) if e.starts_with(SOUND_REFUSED) => {
            match start_without_sound(name, &e, start, cmd, events).await {
                Some(r) => r,
                None => Err(e),
            }
        }
        r => r,
    }
}

/// A receiver's error or stop after a start, in words: an ordinary stop, a busy receiver (LUCH-2U), its refusal by
/// its code and words; the message itself only when it says neither.
fn receiver_error(v: &Value) -> String {
    if let Some(stop) = receiver_stop(v) {
        return stop;
    }
    let detail = v["detail"].as_str().filter(|d| !d.trim().is_empty());
    match (v["t"].as_str(), v["code"].as_str()) {
        (Some("error"), Some("busy")) => format!(
            "{RECEIVER_BUSY}{}; nobody there let this computer show instead",
            detail.unwrap_or("it is asking about another device, or another one shows on it")
        ),
        (Some("error"), Some(code)) => match detail {
            Some(d) => format!("the receiver refused the show ({code}): {d}"),
            None => format!("the receiver refused the show ({code})"),
        },
        _ => format!("receiver: {v}"),
    }
}

/// The fast mode asked for, but luch-kms (`exe`) is not there (LUCH-2E).
fn kms_not_installed(exe: &std::path::Path) -> String {
    format!(
        "{KMS_MISSING} ({} not found): install Luch's luch-kms, or choose another mode",
        exe.display()
    )
}

/// Why the fast mode cannot start here because luch-kms is not installed: no `luch-kms --serve` socket and no
/// luch-kms next to luchd, at LUCH_KMS or on the PATH. None when there is one.
pub fn kms_missing() -> Option<String> {
    if kms_socket().is_some() {
        return None;
    }
    let exe = kms_exe();
    let found = if exe.components().count() > 1 {
        exe.is_file()
    } else {
        std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(&exe).is_file()))
    };
    (!found).then(|| kms_not_installed(&exe))
}

/// How long a start waits for the receiver's answer. A TV that shows another computer's screen asks its person
/// before it lets this one in (PROTOCOL.md 4: Allow, Deny, or `busy` when nobody answers), and the question waits 60 s
/// (3a); a start that gave up after 5 s failed while the TV was still asking (LUCH-4J). The person can stop it meanwhile
/// (`stopped`).
const START_ANSWER: Duration = Duration::from_secs(65);

/// How long a group member's start waits, while the group's start waits on it and Stop is not heard: as before.
const MEMBER_ANSWER: Duration = Duration::from_secs(5);

/// Waits for a receiver's `ready` (or its refusal) after a start.
async fn await_ready(events: &mut broadcast::Receiver<Value>) -> Result<Value, String> {
    await_ready_within(events, START_ANSWER).await
}

/// `await_ready` for at most `within`.
async fn await_ready_within(
    events: &mut broadcast::Receiver<Value>,
    within: Duration,
) -> Result<Value, String> {
    tokio::time::timeout(within, async {
        loop {
            match events.recv().await {
                Ok(v) if v["t"] == "ready" => return Ok(v),
                Ok(v) if sound_refused(&v) => {
                    return Err(format!(
                        "{SOUND_REFUSED}{}",
                        v["detail"].as_str().unwrap_or("?")
                    ))
                }
                Ok(v) if v["t"] == "stop" || answers_start(&v) => return Err(receiver_error(&v)),
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return Err("control channel closed".to_string()),
            }
        }
    })
    .await
    .map_err(|_| "receiver did not answer start".to_string())?
}

/// Until the person stops the show (or its session goes), while it has not started yet: what else comes is answered
/// that it has not.
async fn stopped(ctl: &mut mpsc::Receiver<Ctl>) {
    loop {
        match ctl.recv().await {
            Some(Ctl::Stop) | None => return,
            Some(Ctl::Join(_, tx)) | Some(Ctl::JoinAirPlay(_, tx)) => {
                let _ = tx.send(Err("the show has not started yet".into()));
            }
            Some(Ctl::Leave(_, tx)) => {
                let _ = tx.send(Err("the show has not started yet".into()));
            }
            Some(Ctl::Offset(..)) => {}
        }
    }
}

/// An error that refuses the start: one for `start`, or for nothing named (older receivers). One for another request
/// on the same connection (a `media_cmd` of 4o, a `volume`) is not about this show.
fn answers_start(v: &Value) -> bool {
    v["t"] == "error" && matches!(v["for"].as_str(), None | Some("start"))
}

fn port_of(ready: &Value, k: &str) -> Option<u16> {
    ready[k]
        .as_u64()
        .filter(|p| *p > 0 && *p < 65536)
        .map(|p| p as u16)
}

/// A member's start: the streams of its role, and its part of the group.
fn member_start(
    video: &Value,
    audio: &Option<Value>,
    (id, timeline, mode, tolerance_ms): (&str, u32, crate::sync::Mode, f64),
    who: &MemberId,
) -> Value {
    let mut start = if who.video() {
        let mut video = video.clone();
        // One picture for every TV of the group: SDR BT.709, whatever the first TV's start chose (as the Mac and
        // Windows send it).
        if video.is_object() {
            video["color"] = luch_proto::color::SDR.json();
        }
        json!({"t": "start", "mode": "mirror", "video": video})
    } else {
        json!({"t": "start", "mode": "audio"})
    };
    if let (true, Some(a)) = (who.audio(), audio) {
        start["audio"] = a.clone();
    }
    start["group"] =
        crate::sync::group_block(id, timeline, &who.role, mode, tolerance_ms, who.offset_ms);
    control::watch_device(&mut start, watch_device());
    start
}

/// Restores the monitor's mode when the session ends.
struct ModeGuard {
    output: String,
    orig: String,
}

impl Drop for ModeGuard {
    fn drop(&mut self) {
        let _ = std::process::Command::new("niri")
            .args(["msg", "output", &self.output, "mode", &self.orig])
            .output();
        if let Ok(d) = crate::config_dir() {
            let _ = std::fs::remove_file(d.join("restore-mode"));
        }
    }
}

/// After a crash or restart mid-session: put the monitor's mode back and drop headless outputs we made.
pub fn restore_leftovers() {
    use std::process::Command;
    if let Some(d) = crate::config_dir().ok().map(|d| d.join("restore-mode")) {
        if let Some((out, mode)) = std::fs::read_to_string(&d).ok().and_then(|t| {
            t.trim()
                .split_once(' ')
                .map(|(a, b)| (a.to_string(), b.to_string()))
        }) {
            let _ = Command::new("niri")
                .args(["msg", "output", &out, "mode", &mode])
                .output();
        }
        let _ = std::fs::remove_file(d);
    }
    let Ok(o) = Command::new("niri").args(["msg", "-j", "outputs"]).output() else {
        return;
    };
    let Ok(v) = serde_json::from_slice::<Value>(&o.stdout) else {
        return;
    };
    for name in v
        .as_object()
        .into_iter()
        .flat_map(|m| m.keys())
        .filter(|n| n.starts_with("LUCH-"))
    {
        let _ = Command::new("niri-virtual")
            .args(["msg", "remove-virtual-output", name])
            .output();
    }
}

fn mode_spec(m: &Value) -> Option<(u64, u64, String)> {
    let (w, h, r) = (
        m["width"].as_u64()?,
        m["height"].as_u64()?,
        m["refresh_rate"].as_u64()?,
    );
    Some((w, h, format!("{w}x{h}@{:.3}", r as f64 / 1000.0)))
}

/// Switch the biggest real output to a 16:9 mode at least `want_w` wide (else the widest 16:9),
/// highest refresh first. `None` when already 16:9, or Niri doesn't answer.
async fn switch_to_16x9(want_w: u32) -> Option<ModeGuard> {
    let out = tokio::process::Command::new("niri")
        .args(["msg", "-j", "outputs"])
        .output()
        .await
        .ok()?;
    let v: Value = serde_json::from_slice(&out.stdout).ok()?;
    let area = |o: &Value| {
        o["modes"]
            .get(o["current_mode"].as_u64().unwrap_or(0) as usize)
            .and_then(mode_spec)
            .map_or(0, |(w, h, _)| w * h)
    };
    let (name, o) = v
        .as_object()?
        .iter()
        .filter(|(n, _)| !n.starts_with("LUCH-"))
        .max_by_key(|(_, o)| area(o))?;
    let modes = o["modes"].as_array()?;
    let (cw, ch, orig) = modes
        .get(o["current_mode"].as_u64()? as usize)
        .and_then(mode_spec)?;
    if cw * 9 == ch * 16 {
        return None;
    }
    let want = want_w as u64;
    let best = modes
        .iter()
        .filter_map(|m| {
            mode_spec(m).map(|(w, h, spec)| (w, h, m["refresh_rate"].as_u64().unwrap_or(0), spec))
        })
        .filter(|(w, h, _, _)| w * 9 == h * 16)
        .max_by_key(|(w, _, r, _)| (*w >= want, if *w >= want { u64::MAX - w } else { *w }, *r))?;
    let st = tokio::process::Command::new("niri")
        .args(["msg", "output", name, "mode", &best.3])
        .status()
        .await
        .ok()?;
    if !st.success() {
        return None;
    }
    eprintln!(
        "[luchd] monitor {name}: {orig} -> {} for the mirror",
        best.3
    );
    if let Ok(d) = crate::config_dir() {
        let _ = std::fs::write(d.join("restore-mode"), format!("{name} {orig}"));
    }
    tokio::time::sleep(Duration::from_millis(1200)).await; // modeset
    Some(ModeGuard {
        output: name.clone(),
        orig,
    })
}

/// A headless Niri output created for one session, and the Mutter-compatible ScreenCast session on it.
struct NiriVirtual {
    _output: VirtualOutput,
    session: zbus::Proxy<'static>,
    node: u32,
}

struct VirtualOutput(String);

impl Drop for VirtualOutput {
    fn drop(&mut self) {
        let _ = std::process::Command::new("niri-virtual")
            .args(["msg", "remove-virtual-output", &self.0])
            .output();
    }
}

/// Capture sources this machine can actually use, best first. Niri-only ones appear only under Niri.
static LOCAL_AUDIO: AtomicBool = AtomicBool::new(true);

/// Whether the sender keeps playing the sound itself while mirroring (default yes).
pub fn local_audio() -> bool {
    LOCAL_AUDIO.load(Ordering::Relaxed)
}

pub fn set_local_audio(on: bool) {
    if !on {
        crate::in_step::silence_all();
    }
    LOCAL_AUDIO.store(on, Ordering::Relaxed);
    if let Ok(d) = crate::config_dir() {
        let _ = std::fs::write(d.join("local-audio"), if on { "1" } else { "0" });
    }
}

static WATCH_DEVICE: AtomicBool = AtomicBool::new(false);

/// "Watch the TV's heat": a start asks the receiver for its heat badge (PROTOCOL.md 5). Off by default.
pub fn watch_device() -> bool {
    WATCH_DEVICE.load(Ordering::Relaxed)
}

/// Saved in ~/.config/luch/watch-device; the next start follows it.
pub fn set_watch_device(on: bool) {
    WATCH_DEVICE.store(on, Ordering::Relaxed);
    if let Ok(d) = crate::config_dir() {
        let _ = std::fs::write(d.join("watch-device"), if on { "1" } else { "0" });
    }
}

fn pactl(args: &[&str]) -> Option<String> {
    // Its long listings are parsed: in English whatever the desktop's language.
    let o = std::process::Command::new("pactl")
        .env("LC_ALL", "C")
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Index of the sink called `name` (first column of `pactl list short sinks`).
fn sink_index(name: &str) -> Option<String> {
    pactl(&["list", "short", "sinks"])?.lines().find_map(|l| {
        let mut c = l.split('\t');
        let (idx, n) = (c.next()?, c.next()?);
        (n == name).then(|| idx.to_string())
    })
}

/// Ids of the playback streams currently on sink `idx`, but luchd's own (the branch that plays in step here: moved
/// to the null sink, it would play every sound again, D later, over and over).
fn inputs_on(idx: &str) -> Vec<String> {
    others_inputs_on(
        &pactl(&["list", "sink-inputs"]).unwrap_or_default(),
        idx,
        std::process::id(),
    )
}

/// From `pactl list sink-inputs`: the streams on sink `idx` of processes other than `pid`.
fn others_inputs_on(list: &str, idx: &str, pid: u32) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Option<(String, bool, bool)> = None; // (id, on idx, ours)
    let mut flush = |c: Option<(String, bool, bool)>| {
        if let Some((id, on, ours)) = c {
            if on && !ours {
                out.push(id);
            }
        }
    };
    let ours = format!("application.process.id = \"{pid}\"");
    for line in list.lines() {
        let l = line.trim();
        if let Some(id) = l.strip_prefix("Sink Input #") {
            flush(cur.take());
            cur = Some((id.trim().to_string(), false, false));
        } else if let Some(c) = cur.as_mut() {
            if l.strip_prefix("Sink: ").is_some_and(|s| s.trim() == idx) {
                c.1 = true;
            } else if l == ours {
                c.2 = true;
            }
        }
    }
    flush(cur);
    out
}

const CAST_SINK: &str = "luch_cast";

/// Undo `LocalMute`: default sink and streams back where they were, the null sink unloaded.
fn restore_audio_state(prev: &str, module: &str) {
    if let Some(cast) = sink_index(CAST_SINK) {
        if sink_index(prev).is_some() {
            for id in inputs_on(&cast) {
                let _ = pactl(&["move-sink-input", &id, prev]);
            }
        }
    }
    if sink_index(prev).is_some() {
        let _ = pactl(&["set-default-sink", prev]);
    }
    let _ = pactl(&["unload-module", module]);
}

/// While a session runs the sender's own sound goes to a null sink, which `luchd` records, so the
/// receiver plays it and the sender stays silent (no echo with the receiver, no Bluetooth delay).
struct LocalMute {
    prev: String,
    module: String,
    /// The loopback that plays the null sink's sound on `prev` (MuteStep::HearHere).
    hear: Option<String>,
}

impl LocalMute {
    fn new() -> Option<Self> {
        let prev = pactl(&["get-default-sink"])?;
        // The default output is a receiver of its own (speakers.rs): its programs stay on it, and the show records
        // what it plays.
        if prev.starts_with(crate::speakers::PREFIX) {
            return None;
        }
        let module = pactl(&[
            "load-module",
            "module-null-sink",
            &format!("sink_name={CAST_SINK}"),
            // The stream's own format: nothing resampled or converted before it is recorded.
            "rate=48000",
            "channels=2",
            "format=s16le",
            // Its monitor before its volume (PipeWire takes it after by default): what is recorded for the receivers,
            // and played here in step, is the sound at full level whatever the keys did to the null sink.
            // Never suspended while idle: the monitor keeps time (silence) and the first sound is not cut.
            "sink_properties='device.description=Luch monitor.channel-volumes=false node.pause-on-idle=false \
             session.suspend-timeout-seconds=0'",
        ])?;
        let mute = LocalMute {
            prev: prev.clone(),
            module: module.clone(),
            hear: None,
        };
        if let Ok(d) = crate::config_dir() {
            let _ = std::fs::write(d.join("restore-audio"), format!("{prev} {module}"));
        }
        let (Some(old), Some(_)) = (sink_index(&prev), sink_index(CAST_SINK)) else {
            return Some(mute);
        };
        let moving = inputs_on(&old);
        let _ = pactl(&["set-default-sink", CAST_SINK]);
        for id in moving {
            let _ = pactl(&["move-sink-input", &id, CAST_SINK]);
        }
        Some(mute)
    }
}

impl Drop for LocalMute {
    fn drop(&mut self) {
        self.hear_here(false);
        restore_audio_state(&self.prev, &self.module);
        if let Ok(d) = crate::config_dir() {
            let _ = std::fs::remove_file(d.join("restore-audio"));
        }
    }
}

impl LocalMute {
    /// The null sink's sound played on this computer's output too (`on`), through a loopback, or no longer.
    fn hear_here(&mut self, on: bool) {
        match (on, self.hear.take()) {
            (true, None) => {
                self.hear = pactl(&[
                    "load-module",
                    "module-loopback",
                    &format!("source={CAST_SINK}.monitor"),
                    &format!("sink={}", self.prev),
                    "latency_msec=40",
                    "source_dont_move=true",
                    "sink_dont_move=true",
                ]);
                eprintln!(
                    "[luchd] sound: played here too, through {CAST_SINK} (the show records it: it stays until the show ends)"
                );
            }
            (true, Some(m)) => self.hear = Some(m),
            (false, Some(m)) => {
                let _ = pactl(&["unload-module", &m]);
            }
            (false, None) => {}
        }
    }

    /// The person chose another output while this computer plays in step (the sound menu): that output is the one
    /// played to from now on, and is put back at the end; the null sink is the default again and its streams on it.
    fn follow_choice(&mut self) {
        let Some(now) = pactl(&["get-default-sink"]) else {
            return;
        };
        if now == CAST_SINK || now.is_empty() {
            return;
        }
        let (Some(new), Some(_)) = (sink_index(&now), sink_index(CAST_SINK)) else {
            return;
        };
        crate::in_step::silence_all();
        eprintln!(
            "[luchd] output {now} chosen: in step there, the sound still through {CAST_SINK}"
        );
        let moving = inputs_on(&new);
        let _ = pactl(&["set-default-sink", CAST_SINK]);
        for id in moving {
            let _ = pactl(&["move-sink-input", &id, CAST_SINK]);
        }
        self.prev = now;
        if let Ok(d) = crate::config_dir() {
            let _ = std::fs::write(
                d.join("restore-audio"),
                format!("{} {}", self.prev, self.module),
            );
        }
    }
}

static MUTE: std::sync::Mutex<Option<LocalMute>> = std::sync::Mutex::new(None);

/// What the shared mute does when sessions start or end or a setting changes.
#[derive(Debug, PartialEq)]
enum MuteStep {
    /// As it is (and not heard here, when the null sink is there).
    Nothing,
    /// The null sink made the default.
    Make,
    /// The null sink unloaded, the output back.
    Unload,
    /// The null sink stays, as a show records it; its sound is played on this computer's output too.
    HearHere,
}

/// `active`: a session runs; `recording`: a show records the computer's sound already (a setting changed mid-show,
/// or another session starts or ends); `made`: the null sink is there; `wanted`: the settings want the sound through
/// it. The sink a show records is never unloaded under it: pulsesrc's stream would end, and the show with it
/// (LUCH-3I). Nor made under it: the show goes on recording the output, whose sound would have moved away.
fn mute_step(active: bool, recording: bool, made: bool, wanted: bool) -> MuteStep {
    match (active, recording, made, wanted) {
        (false, _, true, _) => MuteStep::Unload,
        (true, true, true, false) => MuteStep::HearHere,
        (true, false, true, false) => MuteStep::Unload,
        (true, false, false, true) => MuteStep::Make,
        _ => MuteStep::Nothing,
    }
}

/// The sound server started again mid-show (pipewire-pulse restarted: LUCH-7T/7U, ALT with GNOME): the null sink
/// luchd made went with the old one, and `@DEFAULT_MONITOR@` still named it ("No such entity"), so every restart of
/// the capture failed and the TV went silent for the rest of the show. Made again on the new server before the
/// capture is started again; true when it was. The old one's module and loopback are not unloaded by their numbers:
/// those were the old server's, and on the new one the same number may be another module.
fn heal_cast_sink() -> bool {
    let mut m = MUTE.lock().unwrap();
    if m.is_none() || pactl(&["info"]).is_none() || sink_index(CAST_SINK).is_some() {
        return false;
    }
    if let Some(gone) = m.take() {
        std::mem::forget(gone);
    }
    *m = LocalMute::new();
    m.is_some()
}

/// Whether a group plays with this computer in step now (a group session runs and the setting is on).
fn in_step_wanted() -> bool {
    IN_STEP_SESSIONS.load(Ordering::SeqCst) > 0 && crate::in_step::on()
}

/// Make the sender's sound match the setting: silent while a session runs and LocalAudio is off; through the null
/// sink, played here by the group's own branch, while a group plays with this computer in step.
/// Called when a session starts or ends and when the setting changes. One shared mute, so with
/// several sessions at once the sender is silent as long as any of them runs.
///
/// `recording`: a show records the computer's sound already (the setting changed mid-show, or another session starts
/// or ends): the null sink it records is then kept, and a change waits for the next show (mute_step).
pub fn sync_mute(session_active: bool, recording: bool) {
    let mut m = MUTE.lock().unwrap();
    let wanted = !local_audio() || in_step_wanted();
    match mute_step(session_active, recording, m.is_some(), wanted) {
        MuteStep::Make => *m = LocalMute::new(),
        MuteStep::Unload => {
            // The branch must be quiet before its output is the one recorded again.
            crate::in_step::silence_all();
            *m = None;
        }
        MuteStep::HearHere => {
            crate::in_step::silence_all();
            if let Some(mute) = m.as_mut() {
                mute.hear_here(true);
            }
        }
        MuteStep::Nothing => {
            if let Some(mute) = m.as_mut().filter(|_| wanted) {
                mute.hear_here(false);
            }
            if session_active && recording && m.is_none() && wanted {
                eprintln!("[luchd] sound: the show records this computer's output; the change applies from the next show");
            }
        }
    }
}

/// The output this computer plays the group's sound to (the default before the session), while the session's sound
/// goes through the null sink; else why not (`no_cast_sink`: no pactl, the null sink not made or not the default;
/// `no_output`: the output is gone; `recording_elsewhere`: luchd records something else than the null sink). A
/// choice of another output in the meantime is followed first.
pub fn in_step_target() -> Result<String, &'static str> {
    let mut m = MUTE.lock().unwrap();
    let mute = m
        .as_mut()
        .filter(|_| in_step_wanted())
        .ok_or("no_cast_sink")?;
    mute.follow_choice();
    if pactl(&["get-default-sink"]).as_deref() != Some(CAST_SINK) {
        return Err("no_cast_sink");
    }
    if sink_index(&mute.prev).is_none() {
        return Err("no_output");
    }
    if !recording_cast() {
        return Err("recording_elsewhere");
    }
    Ok(mute.prev.clone())
}

/// Whether everything luchd records is the null sink's monitor: only then can the branch play here without being
/// recorded again.
fn recording_cast() -> bool {
    let monitor = format!("{CAST_SINK}.monitor");
    let Some(idx) = pactl(&["list", "short", "sources"]).and_then(|l| {
        l.lines().find_map(|l| {
            let mut c = l.split('\t');
            let (idx, n) = (c.next()?, c.next()?);
            (n == monitor).then(|| idx.to_string())
        })
    }) else {
        return false;
    };
    let list = pactl(&["list", "source-outputs"]).unwrap_or_default();
    let ours = list_sources_of(&list, std::process::id());
    !ours.is_empty() && ours.iter().all(|s| *s == idx)
}

/// From `pactl list source-outputs`: the source of each recording stream of process `pid`.
fn list_sources_of(list: &str, pid: u32) -> Vec<String> {
    outputs_of(list, pid).into_iter().map(|(_, s)| s).collect()
}

/// From `pactl list source-outputs`: each recording stream of process `pid`, (its number, its source's).
fn outputs_of(list: &str, pid: u32) -> Vec<(String, String)> {
    let ours = format!("application.process.id = \"{pid}\"");
    let mut out = Vec::new();
    let mut cur: Option<(String, Option<String>, bool)> = None;
    let mut flush = |c: Option<(String, Option<String>, bool)>| {
        if let Some((n, Some(src), true)) = c {
            out.push((n, src));
        }
    };
    for line in list.lines() {
        let l = line.trim();
        if let Some(n) = l.strip_prefix("Source Output #") {
            flush(cur.take());
            cur = Some((n.trim().to_string(), None, false));
        } else if let Some(c) = cur.as_mut() {
            if let Some(src) = l.strip_prefix("Source: ") {
                c.1 = Some(src.trim().to_string());
            } else if l == ours {
                c.2 = true;
            }
        }
    }
    flush(cur);
    out
}

/// Of luchd's recording streams (`ours`: number, source), those to move to `want` (the new default output's monitor):
/// each recording another output's monitor. The null sink's is never moved (a show records it on purpose), nor
/// anything that is not a monitor.
fn to_follow(
    ours: &[(String, String)],
    names: &std::collections::HashMap<String, String>,
    want: &str,
) -> Vec<String> {
    let cast = format!("{CAST_SINK}.monitor");
    ours.iter()
        .filter(|(_, src)| {
            src != want
                && names
                    .get(src)
                    .is_some_and(|n| n.ends_with(".monitor") && *n != cast)
        })
        .map(|(n, _)| n.clone())
        .collect()
}

/// The default output changed while luchd records an output (a Bluetooth headset came back and the session manager
/// made it the default, or the person chose another): the sound went there, and a recording left on the old output's
/// monitor would send the TV silence for the rest of the show. It is moved to the new one's.
fn follow_default_monitor() {
    let Some(def) = pactl(&["get-default-sink"]).filter(|d| !d.is_empty() && d != CAST_SINK) else {
        return;
    };
    let list = pactl(&["list", "source-outputs"]).unwrap_or_default();
    let ours = outputs_of(&list, std::process::id());
    if ours.is_empty() {
        return;
    }
    let names: std::collections::HashMap<String, String> = pactl(&["list", "short", "sources"])
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut c = l.split('\t');
            Some((c.next()?.to_string(), c.next()?.to_string()))
        })
        .collect();
    let monitor = format!("{def}.monitor");
    let Some(want) = names
        .iter()
        .find(|(_, n)| **n == monitor)
        .map(|(i, _)| i.clone())
    else {
        return;
    };
    for n in to_follow(&ours, &names, &want) {
        if pactl(&["move-source-output", &n, &monitor]).is_some() {
            eprintln!("[luchd] sound: output {def} is the default now: recording it");
        }
    }
}

/// The default output changed (`pactl subscribe`): until the session's next tick follows it, the branch is quiet,
/// since its output may be the one recorded now.
///
/// Without a group in step, the change is followed at once: with the null sink there (this computer silent while
/// it shows), the new output is the one put back at the end and the null sink the default again, its streams on it;
/// without it, luchd's recording moves to the new output's monitor (follow_default_monitor).
pub fn output_changed() {
    {
        let mut m = MUTE.lock().unwrap();
        if let Some(mute) = m.as_mut() {
            if pactl(&["get-default-sink"]).is_some_and(|d| d != CAST_SINK) {
                if in_step_wanted() {
                    crate::in_step::silence_all();
                } else {
                    mute.follow_choice();
                }
            }
            return;
        }
    }
    follow_default_monitor();
}

/// The output whose volume the keys move while a group plays here in step: the keys change the null sink (the
/// default), and this computer's own output follows it (the receivers move by steps, volume.rs).
pub fn in_step_volume_target() -> Option<String> {
    let m = MUTE.lock().unwrap();
    m.as_ref()
        .filter(|_| in_step_wanted() && local_audio())
        .map(|m| m.prev.clone())
}

/// Held by a running session.
static MUTE_SESSIONS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Of those, the group sessions (this computer plays in step with them).
static IN_STEP_SESSIONS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub(crate) struct MuteSession {
    group: bool,
}

impl MuteSession {
    pub(crate) fn start(group: bool) -> Self {
        let before = MUTE_SESSIONS.fetch_add(1, Ordering::SeqCst);
        if group {
            IN_STEP_SESSIONS.fetch_add(1, Ordering::SeqCst);
        }
        sync_mute(true, before > 0);
        MuteSession { group }
    }
}

impl Drop for MuteSession {
    fn drop(&mut self) {
        if self.group {
            IN_STEP_SESSIONS.fetch_sub(1, Ordering::SeqCst);
        }
        let others = MUTE_SESSIONS.fetch_sub(1, Ordering::SeqCst) > 1;
        sync_mute(others, others);
    }
}

/// At start: read the saved settings, and undo a mute a crash left behind.
pub fn restore_audio() {
    let Ok(d) = crate::config_dir() else { return };
    LOCAL_AUDIO.store(
        std::fs::read_to_string(d.join("local-audio"))
            .map(|t| t.trim() != "0")
            .unwrap_or(true),
        Ordering::Relaxed,
    );
    WATCH_DEVICE.store(
        std::fs::read_to_string(d.join("watch-device")).is_ok_and(|t| t.trim() == "1"),
        Ordering::Relaxed,
    );
    let f = d.join("restore-audio");
    if let Some((prev, module)) = std::fs::read_to_string(&f).ok().and_then(|t| {
        t.trim()
            .split_once(' ')
            .map(|(a, b)| (a.to_string(), b.to_string()))
    }) {
        restore_audio_state(&prev, &module);
    }
    let _ = std::fs::remove_file(f);
}

/// Capture sources this machine can actually use, best first.
pub fn available_sources() -> Vec<&'static str> {
    let on_path = |name: &str| {
        std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
            || std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(|d| d.join(name).is_file()))
                .unwrap_or(false)
    };
    let niri = std::env::var_os("NIRI_SOCKET").is_some() && on_path("niri");
    let mut v = Vec::new();
    let kms_set = std::env::var_os("LUCH_KMS").is_some_and(|p| std::path::Path::new(&p).is_file());
    if (kms_set || on_path("luch-kms") || kms_socket().is_some()) && kms_reads(&crate::log::cards())
    {
        v.push("fast");
        if niri {
            v.push("fast169");
        }
    }
    if !niri || niri_virtual_available() {
        v.push("virtual");
    }
    v.extend(["monitor", "window"]);
    v
}

/// Whether luch-kms can read a screen of these GPUs (`log::cards`: vendor, kernel driver): not when nouveau drives
/// every one, whose tiled pictures it gets none of (LUCH-9K, 9L: no first picture, and the show ended). Not knowing
/// the GPUs leaves the fast mode offered.
fn kms_reads(cards: &[(String, String)]) -> bool {
    cards.is_empty() || cards.iter().any(|(_, driver)| driver != "nouveau")
}

async fn niri_outputs() -> Option<Value> {
    let o = tokio::process::Command::new("niri")
        .args(["msg", "-j", "outputs"])
        .output()
        .await
        .ok()?;
    serde_json::from_slice(&o.stdout).ok()
}

pub fn niri_virtual_available() -> bool {
    std::env::var_os("NIRI_SOCKET").is_some()
        && std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("niri-virtual").is_file()))
        && niri_virtual_answers(std::path::Path::new("niri-virtual"))
}

/// Whether the niri-virtual on PATH is one that makes outputs and reaches this Niri. Found on PATH is not enough
/// (LUCH-90..92): a copy saved with Windows line ends ("env: 'bash\r'"), a build without virtual outputs
/// ("unrecognized subcommand 'create-virtual-output'"), one that cannot reach the running Niri's socket. Each
/// ended the show at its start; without it the "virtual" source is not offered and the others serve.
fn niri_virtual_answers(tool: &std::path::Path) -> bool {
    use std::process::{Command, Stdio};
    let run = |args: &[&str]| -> Option<String> {
        let mut child = Command::new(tool)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        // A hung tool must not hold the sources list up.
        let until = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let mut out = String::new();
                    use std::io::Read;
                    child.stdout.take()?.read_to_string(&mut out).ok()?;
                    return status.success().then_some(out);
                }
                Ok(None) if std::time::Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
    };
    run(&["msg", "--help"]).is_some_and(|help| help.contains("create-virtual-output"))
        && run(&["msg", "version"]).is_some()
}

async fn niri_virtual(name: &str, (w, h): (u32, u32)) -> Result<NiriVirtual, String> {
    use std::collections::HashMap;
    use zbus::zvariant::{OwnedObjectPath, Value};
    let out = tokio::process::Command::new("niri-virtual")
        .args([
            "msg",
            "create-virtual-output",
            "--name",
            name,
            "--width",
            &w.to_string(),
            "--height",
            &h.to_string(),
            "--refresh-rate",
            &FPS.to_string(),
        ])
        .output()
        .await
        .map_err(|e| format!("niri-virtual: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "niri-virtual: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let output = VirtualOutput(name.to_string());
    // The guard removes the output on every failure below.
    let e = |e: zbus::Error| format!("niri screencast: {e}");
    let conn = zbus::Connection::session().await.map_err(e)?;
    const DEST: &str = "org.gnome.Mutter.ScreenCast";
    let sc = zbus::Proxy::new(&conn, DEST, "/org/gnome/Mutter/ScreenCast", DEST)
        .await
        .map_err(e)?;
    let opts: HashMap<&str, Value> = HashMap::new();
    let spath: OwnedObjectPath = sc.call("CreateSession", &(opts,)).await.map_err(e)?;
    let session = zbus::Proxy::new(&conn, DEST, spath, "org.gnome.Mutter.ScreenCast.Session")
        .await
        .map_err(e)?;
    let mut ropts: HashMap<&str, Value> = HashMap::new();
    ropts.insert("cursor-mode", Value::U32(1)); // embedded
    let stream_path: OwnedObjectPath = session
        .call("RecordMonitor", &(name, ropts))
        .await
        .map_err(e)?;
    let stream = zbus::Proxy::new(
        &conn,
        DEST,
        stream_path,
        "org.gnome.Mutter.ScreenCast.Stream",
    )
    .await
    .map_err(e)?;
    let mut added = stream
        .receive_signal("PipeWireStreamAdded")
        .await
        .map_err(e)?;
    session.call::<_, _, ()>("Start", &()).await.map_err(e)?;
    let msg = tokio::time::timeout(Duration::from_secs(5), added.next())
        .await
        .map_err(|_| "niri screencast: no stream".to_string())?
        .ok_or("niri screencast: closed")?;
    let node: u32 = msg
        .body()
        .deserialize()
        .map_err(|e| format!("niri screencast: {e}"))?;
    Ok(NiriVirtual {
        _output: output,
        session,
        node,
    })
}

/// Holds the screen awake (org.freedesktop.ScreenSaver, as KDE, GNOME and Steam answer it) while a session
/// runs: a screen that goes to sleep has nothing to capture.
struct ScreenAwake(Option<(zbus::Connection, String, u32)>);

impl ScreenAwake {
    async fn start() -> Self {
        let Ok(conn) = zbus::Connection::session().await else {
            return ScreenAwake(None);
        };
        for path in ["/org/freedesktop/ScreenSaver", "/ScreenSaver"] {
            let Ok(p) = zbus::Proxy::new(
                &conn,
                "org.freedesktop.ScreenSaver",
                path,
                "org.freedesktop.ScreenSaver",
            )
            .await
            else {
                continue;
            };
            if let Ok(cookie) = p
                .call::<_, _, u32>("Inhibit", &("Luch", "Mirroring to a receiver"))
                .await
            {
                return ScreenAwake(Some((conn, path.to_string(), cookie)));
            }
        }
        ScreenAwake(None)
    }
}

impl Drop for ScreenAwake {
    fn drop(&mut self) {
        if let Some((conn, path, cookie)) = self.0.take() {
            tokio::spawn(async move {
                if let Ok(p) = zbus::Proxy::new(
                    &conn,
                    "org.freedesktop.ScreenSaver",
                    path,
                    "org.freedesktop.ScreenSaver",
                )
                .await
                {
                    let _ = p.call::<_, _, ()>("UnInhibit", &(cookie,)).await;
                }
            });
        }
    }
}

/// Whether the screen is off, blanked or locked (PROTOCOL.md 4, sender_stats' `capture` screen_off), as the screen
/// saver's GetActive says, asked once a second on a task of its own: org.freedesktop.ScreenSaver at the path that took
/// luchd's inhibition (KDE and others; KDE says true only while its locker runs), then org.gnome.ScreenSaver (GNOME
/// Shell) and org.freedesktop.ScreenSaver's usual path. Not known (None) while none answers; asked again each second.
struct ScreenWatch {
    /// 0 not known, 1 on, 2 off.
    state: Arc<std::sync::atomic::AtomicU8>,
    task: tokio::task::JoinHandle<()>,
}

impl ScreenWatch {
    fn start(awake: &ScreenAwake) -> Self {
        let given = awake.0.as_ref().map(|(c, p, _)| (c.clone(), p.clone()));
        let state = Arc::new(std::sync::atomic::AtomicU8::new(0));
        let st = state.clone();
        let task = tokio::spawn(async move {
            let (conn, path) = match given {
                Some((c, p)) => (c, Some(p)),
                // The inhibition failed: a connection of its own, made once.
                None => match zbus::Connection::session().await {
                    Ok(c) => (c, None),
                    Err(_) => return,
                },
            };
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                tick.tick().await;
                let active = tokio::time::timeout(
                    Duration::from_millis(500),
                    screen_saver_active(&conn, path.as_deref()),
                )
                .await
                .ok()
                .flatten();
                st.store(
                    match active {
                        None => 0,
                        Some(false) => 1,
                        Some(true) => 2,
                    },
                    Ordering::Relaxed,
                );
            }
        });
        ScreenWatch { state, task }
    }

    fn off(&self) -> Option<bool> {
        match self.state.load(Ordering::Relaxed) {
            1 => Some(false),
            2 => Some(true),
            _ => None,
        }
    }
}

impl Drop for ScreenWatch {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The first screen saver that answers GetActive, on `conn` (`path`: where luchd's inhibition went).
async fn screen_saver_active(conn: &zbus::Connection, path: Option<&str>) -> Option<bool> {
    const FDO: &str = "org.freedesktop.ScreenSaver";
    let mut tried: Vec<(&str, &str, &str)> = Vec::new();
    if let Some(p) = path {
        tried.push((FDO, p, FDO));
    }
    tried.push((
        "org.gnome.ScreenSaver",
        "/org/gnome/ScreenSaver",
        "org.gnome.ScreenSaver",
    ));
    tried.push((FDO, "/org/freedesktop/ScreenSaver", FDO));
    for (name, path, iface) in tried {
        if let Ok(p) = zbus::Proxy::new(conn, name, path, iface).await {
            if let Ok(active) = p.call::<_, _, bool>("GetActive", &()).await {
                return Some(active);
            }
        }
    }
    None
}

/// sender_stats' `capture` (PROTOCOL.md 4, "When sound comes and no picture"): screen_off when the screen saver says
/// the screen is off or locked (`off`), the whole screen when it says it is on and a screen is shared; nothing when
/// not known: a shared window that is minimized or behind others cannot be told from one that is still (the portal's
/// stream just sends nothing new), so luchd never says app_hidden, and sound only has no capture of the picture.
fn capture_shows(off: Option<bool>, window: bool, audio_only: bool) -> Option<&'static str> {
    use luch_proto::msg::{CAPTURE_SCREEN, CAPTURE_SCREEN_OFF};
    match off {
        _ if audio_only => None,
        Some(true) => Some(CAPTURE_SCREEN_OFF),
        Some(false) if !window => Some(CAPTURE_SCREEN),
        _ => None,
    }
}

/// sender_stats as it goes on the wire and to D-Bus: a whole number of frames as an integer (`"fps": 60`, as luchd
/// always sent it; luchctl, luch-gui and the GNOME extension read it so).
fn sender_value(s: &luch_proto::msg::SenderStats) -> Value {
    let mut v = luch_proto::msg::Message::to_value(s);
    if let Some(f) = s
        .fps
        .filter(|f| f.fract() == 0.0 && *f >= 0.0 && *f < u32::MAX as f64)
    {
        v["fps"] = json!(f as u64);
    }
    v
}

/// Messages to the control-channel task.
pub enum Cmd {
    Bye,
    Send(Value),
}

/// The media of a paired session (PROTOCOL.md 4), sealed the way every implementation seals it.
pub use luch_proto::crypt::{Seal, TAG};

/// One receiver of a kind's stream: its socket, pinned to the LAN interface, and the playout delay D (0.1 ms) its
/// packets carry. Sealed when that receiver gave a key (TLS): each receiver of a group has its own.
pub struct Dest {
    sock: UdpSocket,
    delay: AtomicU16,
    seal: Option<Seal>,
    /// The receiver's id: what its leaving the group removes.
    member: String,
    /// It joined a stream already running: it gets nothing before the frame it can start from (a picture's IDR, the
    /// sound's OpusHead), so that it never decodes a P-frame of a picture it never had.
    waiting: AtomicBool,
    /// Its sound packets carry copies of the frames sent to it before (PROTOCOL.md 4, audio).
    red: Copies,
}

/// The sound frames sent to one receiver lately, as they went (sealed for it, with its D), to copy into its next
/// packets; None for a receiver that does not read copies.
type Copies = Option<Mutex<red::Sent>>;

fn copies(on: bool) -> Copies {
    on.then(|| Mutex::new(red::Sent::new(AUDIO_FRAME_MS)))
}

impl Dest {
    /// A socket to `to` on `ifname`, bound first to `local` (the control connection's own address, PROTOCOL.md 2:
    /// else the kernel may pick an IPv6 temporary address, and the receiver takes media from the control's alone).
    fn open(
        ifname: &str,
        local: Option<IpAddr>,
        to: SocketAddr,
        dscp: u32,
        seal: Option<Seal>,
    ) -> std::io::Result<Self> {
        use socket2::{Domain, Protocol, Socket, Type};
        let s = Socket::new(Domain::for_address(to), Type::DGRAM, Some(Protocol::UDP))?;
        s.bind_device(Some(ifname.as_bytes()))?;
        // CS5 video / CS6 audio -> Wi-Fi WMM video/voice queues
        if to.is_ipv4() {
            s.set_tos_v4(dscp << 2)?;
        } else {
            s.set_tclass_v6(dscp << 2)?;
        }
        s.set_send_buffer_size(1 << 20)?;
        if let Some(from) = local
            .map(luch_proto::addr::canonical)
            .filter(|l| l.is_ipv4() == to.is_ipv4() && !l.is_unspecified())
        {
            s.bind(&media_to(ifname, from, 0).into())?;
        }
        s.connect(&to.into())?;
        Ok(Dest {
            seal,
            ..Dest::of(s.into())
        })
    }

    fn of(sock: UdpSocket) -> Self {
        Dest {
            sock,
            delay: AtomicU16::new(0),
            seal: None,
            member: String::new(),
            waiting: AtomicBool::new(false),
            red: None,
        }
    }

    /// Its sound packets carry copies of earlier frames when `on`.
    fn with_red(mut self, on: bool) -> Self {
        self.red = copies(on);
        self
    }

    fn of_member(mut self, id: &str) -> Self {
        self.member = id.to_string();
        self
    }

    /// Whether this frame goes to this receiver: always, unless it waits for the frame it can start from.
    fn takes(&self, kind: u8, flags: u8) -> bool {
        if !self.waiting.load(Ordering::Relaxed) {
            return true;
        }
        let start = if kind == KIND_VIDEO { F_IDR } else { F_CONFIG };
        if flags & start == 0 {
            return false;
        }
        self.waiting.store(false, Ordering::Relaxed);
        true
    }
}

/// The shortest time between two IDRs asked for: one receiver's requests must not turn a group's stream into keyframes
/// only.
pub const IDR_COOLDOWN: Duration = Duration::from_millis(500);

/// The keyframe requests of a whole session (every member of a group, a web receiver's full queue) merged into one
/// IDR, at most one per cooldown: receivers that all lost the same frame get one keyframe, not one each, and a request
/// within the cooldown waits for its end instead of being lost.
pub struct IdrGate {
    want: AtomicBool,
    last: Mutex<Option<std::time::Instant>>,
    cooldown: Duration,
    /// Requests that found none pending, those merged into one already pending, and the IDRs forced.
    asked: AtomicU64,
    merged: AtomicU64,
    sent: AtomicU64,
}

impl IdrGate {
    pub fn new(cooldown: Duration) -> Self {
        IdrGate {
            want: AtomicBool::new(false),
            last: Mutex::new(None),
            cooldown,
            asked: AtomicU64::new(0),
            merged: AtomicU64::new(0),
            sent: AtomicU64::new(0),
        }
    }

    pub fn request(&self) {
        let counter = if self.want.swap(true, Ordering::Relaxed) {
            &self.merged
        } else {
            &self.asked
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    /// A keyframe asked for by luchd itself (a first-frame nudge, ladder::FirstFrame): served as a receiver's request
    /// is, not counted among them.
    pub fn nudge(&self) {
        self.want.store(true, Ordering::Relaxed);
    }

    /// Whether the encoder must make the next frame an IDR now: one is pending and the last forced one is older than
    /// the cooldown. Asked once per frame.
    pub fn due(&self, now: std::time::Instant) -> bool {
        if !self.want.load(Ordering::Relaxed) {
            return false;
        }
        let mut last = self.last.lock().unwrap();
        if last.is_some_and(|t| now.duration_since(t) < self.cooldown) {
            return false;
        }
        *last = Some(now);
        self.want.store(false, Ordering::Relaxed);
        self.sent.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// Whether a keyframe is asked for and not yet made.
    pub fn pending(&self) -> bool {
        self.want.load(Ordering::Relaxed)
    }

    /// For the stats: requests, those merged into another, IDRs forced.
    fn counters(&self) -> Value {
        json!({"asked": self.asked.load(Ordering::Relaxed), "merged": self.merged.load(Ordering::Relaxed),
               "sent": self.sent.load(Ordering::Relaxed)})
    }
}

/// Where one receiver's stream goes: its interface, its address, its media key (from its `ready`, TLS only) and its id.
type MediaTo = (String, Option<IpAddr>, SocketAddr, Option<Vec<u8>>, String);

/// `address` at `port` reached on `ifname`: a link-local IPv6 address with that interface's scope id.
pub fn media_to(ifname: &str, address: IpAddr, port: u16) -> SocketAddr {
    let mut a = SocketAddr::new(address, port);
    if let (SocketAddr::V6(v6), true) = (&mut a, luch_proto::addr::is_link_local(address)) {
        v6.set_scope_id(crate::if_index(ifname));
    }
    a
}

/// How far back the capture's sound may come and be dropped as already filled with silence (`Tx::send`): about a
/// stall's worth, never a clock that jumped.
const SOUND_BACK_US: u64 = 1_000_000;

/// One media kind's stream to its receivers over UDP — or a websocket for the web receiver.
struct Tx {
    out: Out,
    kind: u8,
    seq: AtomicU32,
    /// The OpusHead's own numbers (PROTOCOL.md 4, audio): from the top half, so the frames' run on without a gap.
    config_seq: AtomicU32,
    /// Nothing sent yet: the first packet says a group's timeline starts anew.
    first: AtomicBool,
    /// The web receiver's copies of earlier sound frames (a receiver over UDP has its own, in its Dest).
    red: Copies,
    warned: AtomicBool,
    bytes: AtomicU64,
    lat_sum: AtomicU64, // host latency, 0.1 ms units, summed over frames
    /// A group's stream: its first frame carries the new-timeline flag.
    timeline: AtomicBool,
    /// The D every receiver of this kind gets now, and one that joins.
    delay: AtomicU16,
    /// Added to every pts (µs): a rung of the same codec that takes over mid-show has a new pipeline, whose running
    /// time starts over, while the stream goes on (`go_on`).
    pts_base: AtomicU64,
    /// The latest pts sent, with its base, and when its frame was captured (µs of the monotonic clock, `mono_us`:
    /// when it went less its host latency; 0: none yet).
    pts_last: AtomicU64,
    /// The latest sound frame's pts, with its base (not an OpusHead's, which goes with the frame after it).
    sound_last: AtomicU64,
    captured_at: AtomicU64,
    /// A new pipeline goes on in this stream (`go_on`): its base, set at the first frame of either kind.
    rebase: Mutex<Option<Arc<Rebase>>>,
    /// Counts the new pipelines (`go_on`): a pts made on an older one's timeline (the silence keeper's, from the
    /// capture's last frame) is not sent once the next has begun (`send_filler`).
    epoch: AtomicU64,
}

/// Where the pts of a new pipeline in a running stream go on from, shared by its picture and its sound.
struct Rebase {
    /// The latest pts sent before, of both kinds, and when its frame was captured (`mono_us`; 0: none).
    last: u64,
    at: u64,
    /// last + the time from then to the new pipeline's start (the first new frame's capture less its own pts), at
    /// least HANDOVER_GAP_US: added to every pts from then on.
    base: std::sync::OnceLock<u64>,
}

/// The least gap left between the last frame of a rung that broke and the first of the one that goes on in its
/// stream; the time the handover took, when longer.
const HANDOVER_GAP_US: u64 = 20_000;

/// A new pipeline goes on in the stream (a rung of the same codec mid-show, ladder.rs; the capture started again after
/// its format was lost): its running time, and so its pts, start over while the numbers go on. Its pts are put after
/// the last ones sent, by the time that passed between the capture of the last frame and of its first (at least
/// HANDOVER_GAP_US), the picture's and the sound's alike, to keep them together; capture, not sending, so that a first
/// frame slow out of a fresh encoder does not move the whole timeline on by its wait. Without it the receivers would
/// see the pts go back (luch-recv takes a jump back of less than a second as sound that came late, and drops it).
fn go_on(video: &Tx, audio: &Tx) {
    // Both locks held while reading: a frame either is in what is read, or waits and goes on the new timeline.
    let mut locks = [video, audio].map(|tx| tx.rebase.lock().unwrap());
    let (last, at) = [video, audio]
        .iter()
        .map(|tx| {
            (
                tx.pts_last.load(Ordering::Relaxed),
                tx.captured_at.load(Ordering::Relaxed),
            )
        })
        .max()
        .unwrap_or_default();
    let r = Arc::new(Rebase {
        last,
        at,
        base: std::sync::OnceLock::new(),
    });
    for (tx, rebase) in [video, audio].into_iter().zip(locks.iter_mut()) {
        tx.epoch.fetch_add(1, Ordering::Relaxed);
        **rebase = Some(r.clone());
    }
}

enum Out {
    /// Every receiver of this kind: one, or the members of a group, who come and go while it plays.
    Udp(std::sync::RwLock<Vec<Arc<Dest>>>),
    /// Whole frame per message (websocket framing is reliable and ordered); on a full queue the frame is dropped — the
    /// browser lags, the stream must not — and a picture's asks for an IDR (none for the sound's: it needs none).
    Ws(mpsc::Sender<Vec<u8>>, Option<Arc<IdrGate>>),
    /// A Cast Streaming stream: it numbers, encrypts, packetizes and resends frames itself (None: the TV took none).
    Cast(Option<Arc<crate::tv::cast_stream::Stream>>),
    /// A sink that muxes the frames itself.
    Sink(Arc<dyn MediaSink>),
}

/// Shards per burst before a short pause, so a big IDR doesn't overflow the Wi-Fi queue. LUCH_UDP_BURST and
/// LUCH_UDP_GAP_US (µs) change them, to measure what a network loses.
fn burst() -> (usize, Duration) {
    static B: std::sync::OnceLock<(usize, Duration)> = std::sync::OnceLock::new();
    *B.get_or_init(|| {
        let n = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u64>().ok());
        (
            n("LUCH_UDP_BURST")
                .filter(|&b| b > 0)
                .map_or(16, |b| b as usize),
            Duration::from_micros(n("LUCH_UDP_GAP_US").unwrap_or(250)),
        )
    })
}

impl Tx {
    /// The same stream to several receivers (a group), each on its own socket.
    /// `to`: each receiver's interface, address, media key (from its `ready`, over TLS only) and id.
    /// `red`: their sound packets carry copies of earlier frames.
    fn open_many(kind: u8, to: &[MediaTo], dscp: u32, red: bool) -> std::io::Result<Self> {
        let dests = to
            .iter()
            .map(|(ifname, local, addr, key, id)| {
                Dest::open(
                    ifname,
                    *local,
                    *addr,
                    dscp,
                    key.as_deref().and_then(Seal::new),
                )
                .map(|d| d.of_member(id).with_red(red))
            })
            .collect::<std::io::Result<Vec<_>>>()?;
        Ok(Self::udp(kind, dests))
    }

    fn udp(kind: u8, dests: Vec<Dest>) -> Self {
        Self::with(
            kind,
            Out::Udp(std::sync::RwLock::new(
                dests.into_iter().map(Arc::new).collect(),
            )),
        )
    }

    fn ws(kind: u8, tx: mpsc::Sender<Vec<u8>>, idr: Option<Arc<IdrGate>>) -> Self {
        Self::with(kind, Out::Ws(tx, idr))
    }

    fn cast(kind: u8, stream: Option<Arc<crate::tv::cast_stream::Stream>>) -> Self {
        Self::with(kind, Out::Cast(stream))
    }

    fn with(kind: u8, out: Out) -> Self {
        Tx {
            out,
            kind,
            seq: AtomicU32::new(0),
            config_seq: AtomicU32::new(0),
            first: AtomicBool::new(true),
            red: None,
            warned: AtomicBool::new(false),
            bytes: AtomicU64::new(0),
            lat_sum: AtomicU64::new(0),
            timeline: AtomicBool::new(false),
            delay: AtomicU16::new(0),
            pts_base: AtomicU64::new(0),
            pts_last: AtomicU64::new(0),
            sound_last: AtomicU64::new(0),
            captured_at: AtomicU64::new(0),
            rebase: Mutex::new(None),
            epoch: AtomicU64::new(0),
        }
    }

    /// The web receiver's sound packets carry copies of earlier frames when `on`.
    fn with_red(mut self, on: bool) -> Self {
        self.red = copies(on);
        self
    }

    /// This stream plays to a group: its first frame says its pts start anew.
    fn start_timeline(&self) {
        self.timeline.store(true, Ordering::Relaxed);
    }

    /// The receivers now; a frame goes to these, whoever joins or leaves meanwhile.
    fn dests(&self) -> Vec<Arc<Dest>> {
        match &self.out {
            Out::Udp(d) => d.read().unwrap().clone(),
            Out::Ws(..) | Out::Cast(_) | Out::Sink(_) => Vec::new(),
        }
    }

    /// Sets the playout delay D (0.1 ms) of every receiver's packets, from the next frame on: at the same frame for
    /// all, so a change is one resync everywhere.
    fn set_delay(&self, units: u16) {
        self.delay.store(units, Ordering::Relaxed);
        for d in self.dests() {
            d.delay.store(units, Ordering::Relaxed);
        }
    }

    /// A receiver joins the running stream: from the frame it can start from on, at the D of everyone else.
    fn join(&self, d: Dest) -> Arc<Dest> {
        d.delay
            .store(self.delay.load(Ordering::Relaxed), Ordering::Relaxed);
        d.waiting.store(true, Ordering::Relaxed);
        let d = Arc::new(d);
        if let Out::Udp(all) = &self.out {
            all.write().unwrap().push(d.clone());
        }
        d
    }

    /// Stops sending to a receiver (it left the group).
    fn drop_member(&self, id: &str) {
        if let Out::Udp(all) = &self.out {
            all.write().unwrap().retain(|d| d.member != id);
        }
    }

    /// Answers the receivers' clock requests (PROTOCOL.md 4k) on every socket, with t2 and t3 from `now_us` (the pts
    /// clock), until each leaves or this Tx is dropped. `skip_first`: the first socket already has a reader (the
    /// receiver's input, which answers the clock too); two readers on one socket would each take datagrams meant for
    /// the other.
    fn answer_clock(&self, now_us: crate::sync::Now, skip_first: bool) {
        for d in self.dests().iter().skip(skip_first as usize) {
            answer_clock_on(d, now_us.clone());
        }
    }

    /// The first receiver's UDP socket, for the input that comes back on the same flow.
    fn first(&self) -> Option<Arc<Dest>> {
        self.dests().into_iter().next()
    }

    /// The pipelines gone on to in this stream so far (`go_on`): what `send_filler` is given.
    fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Relaxed)
    }

    /// Silence in place of the capture's sound (`keep_even`), its pts on from the last frame of the pipeline `epoch`
    /// counted: sent only while that pipeline is still the stream's; false, and nothing sent, once another has begun,
    /// whose base the old timeline's pts must neither set nor take.
    fn send_filler(&self, data: &[u8], pts_us: u64, epoch: u64) -> bool {
        self.send(data, 0, pts_us, 0, Some(epoch))
    }

    fn send_frame(&self, data: &[u8], flags: u8, pts_us: u64, host_lat: u16) {
        self.send(data, flags, pts_us, host_lat, None);
    }

    // ponytail: one send() per shard; sendmmsg/UDP_SEGMENT if the syscall count ever shows up in profiles.
    fn send(&self, data: &[u8], flags: u8, pts_us: u64, host_lat: u16, epoch: Option<u64>) -> bool {
        let now = mono_us();
        // When the frame was captured: host_lat is in 0.1 ms.
        let captured = now.saturating_sub(host_lat as u64 * 100);
        let pts_us = {
            let mut rebase = self.rebase.lock().unwrap();
            if epoch.is_some_and(|e| e != self.epoch.load(Ordering::Relaxed)) {
                return false;
            }
            if let Some(r) = rebase.take() {
                // The new pipeline's start (its running time's zero) goes `since` after the last frame: every pts of
                // it, the picture's and the sound's whichever comes first, is after the last ones sent.
                // Nothing sent before: the first frame goes at HANDOVER_GAP_US.
                let base = *r.base.get_or_init(|| match r.at {
                    0 => (r.last + HANDOVER_GAP_US).saturating_sub(pts_us),
                    at => {
                        r.last
                            + captured
                                .saturating_sub(at)
                                .saturating_sub(pts_us)
                                .max(HANDOVER_GAP_US)
                    }
                });
                self.pts_base.store(base, Ordering::Relaxed);
            }
            // Under the lock: go_on reads them under it, so a frame let through before it is in what it reads.
            let pts_us = pts_us + self.pts_base.load(Ordering::Relaxed);
            // The capture's sound for a time the silence keeper filled already (the capture stalled past
            // Filler::START, a busy machine, and came back with what it held): it would go back in time, which a
            // receiver takes as sound come too late and drops. It does not go; the numbers go on without it. Only a
            // short way back (`SOUND_BACK_US`): a capture whose clock jumped back further goes on from there, as before.
            // Only to Luch receivers (UDP): a muxed stream (a speaker's, the browser's, Cast's) takes it in order.
            if self.kind == KIND_AUDIO && flags & F_CONFIG == 0 {
                let last = self.sound_last.load(Ordering::Relaxed);
                if epoch.is_none()
                    && matches!(self.out, Out::Udp(_))
                    && last != 0
                    && pts_us <= last
                    && last - pts_us < SOUND_BACK_US
                {
                    return false;
                }
                if epoch.is_none() {
                    self.sound_last.store(pts_us, Ordering::Relaxed);
                } else {
                    // Silence never takes the line back.
                    self.sound_last.fetch_max(pts_us, Ordering::Relaxed);
                }
            }
            self.pts_last.fetch_max(pts_us, Ordering::Relaxed);
            self.captured_at.store(captured, Ordering::Relaxed);
            pts_us
        };
        // An OpusHead takes a number from the top half (PROTOCOL.md 4, audio), a nonce of its own when sealed: the
        // frames' numbers run on without a gap, which a receiver would stand in for as a lost frame.
        let config = self.kind == KIND_AUDIO && flags & F_CONFIG != 0;
        let seq = if config {
            0x8000_0000 | self.config_seq.fetch_add(1, Ordering::Relaxed)
        } else {
            self.seq.fetch_add(1, Ordering::Relaxed)
        };
        let first = self.first.swap(false, Ordering::Relaxed);
        // In a group, the first packet of a pipeline marks its pts as starting anew (PROTOCOL.md 4k).
        let flags = if first && self.timeline.load(Ordering::Relaxed) {
            flags | crate::sync::F_TIMELINE
        } else {
            flags
        };
        // Copies of earlier frames ride on every sound frame (not on an OpusHead) to a receiver that reads them.
        let with_copies = |r: &Copies| {
            if self.kind == KIND_AUDIO && !config && r.is_some() {
                flags | red::FLAG
            } else {
                flags
            }
        };
        self.bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
        self.lat_sum.fetch_add(host_lat as u64, Ordering::Relaxed);
        if first {
            eprintln!(
                "[luchd] first {} frame: {} bytes",
                if self.kind == KIND_VIDEO {
                    "video"
                } else {
                    "audio"
                },
                data.len()
            );
        }
        match &self.out {
            Out::Udp(_) => {
                let dests = self.dests();
                // Each receiver's frame: sealed with its own key over the header it will carry, its own delay D
                // included (PROTOCOL.md 4, 4k), so the receiver authenticates exactly what it gets: D is read once.
                type Body<'a> = (&'a Dest, [u8; 2], u8, std::borrow::Cow<'a, [u8]>);
                let frames: Vec<Body> = dests
                    .iter()
                    .filter(|d| d.takes(self.kind, flags))
                    .map(|d| {
                        let delay = d.delay.load(Ordering::Relaxed).to_be_bytes();
                        let flags = with_copies(&d.red);
                        let body = match &d.seal {
                            Some(seal) => {
                                let len = data.len() + TAG;
                                let mut h = header(
                                    self.kind,
                                    flags,
                                    0,
                                    len.div_ceil(SHARD).max(1) as u16,
                                    seq,
                                    pts_us as u32,
                                    len as u32,
                                    host_lat,
                                );
                                h[22..24].copy_from_slice(&delay);
                                std::borrow::Cow::Owned(seal.seal(&h, data))
                            }
                            None => std::borrow::Cow::Borrowed(data),
                        };
                        (&**d, delay, flags, body)
                    })
                    .collect();
                let parts: Vec<(&Dest, [u8; 2], Vec<_>)> = frames
                    .iter()
                    .map(|(d, delay, flags, body)| {
                        let p = wire::shards(self.kind, *flags, seq, pts_us as u32, host_lat, body);
                        (*d, *delay, p.collect())
                    })
                    .collect();
                let most = parts.iter().map(|(_, _, p)| p.len()).max().unwrap_or(0);
                let mut pkt = Vec::with_capacity(HEADER + SHARD);
                // Shard by shard to every receiver, so none of a group waits for the others' whole frame.
                let (per_burst, gap) = burst();
                for i in 0..most {
                    if i > 0 && i % per_burst == 0 {
                        std::thread::sleep(gap); // ponytail: fixed pacing, ~3 ms for a 200 KB IDR
                    }
                    for (d, delay, p) in &parts {
                        let Some((h, chunk)) = p.get(i) else {
                            continue;
                        };
                        pkt.clear();
                        pkt.extend_from_slice(h);
                        pkt[22..24].copy_from_slice(delay);
                        pkt.extend_from_slice(chunk);
                        // A sound frame is one datagram: the earlier ones follow it, and it is kept for the next.
                        if let (Some(r), true) = (&d.red, pkt[1] & red::FLAG != 0 && p.len() == 1) {
                            r.lock().unwrap().append(&mut pkt, seq);
                        }
                        // A lost datagram is recovered by the receiver's keyframe request; just report the first failure.
                        if let Err(e) = d.sock.send(&pkt) {
                            if !self.warned.swap(true, Ordering::Relaxed) {
                                eprintln!("[luchd] udp send (kind {}): {e}", self.kind);
                            }
                        }
                    }
                }
            }
            Out::Sink(sink) if self.kind == KIND_VIDEO => {
                sink.video(data, flags & F_IDR != 0, pts_us)
            }
            Out::Sink(sink) => sink.audio(data, pts_us),
            Out::Ws(tx, idr) => {
                let flags = with_copies(&self.red);
                let mut msg = Vec::with_capacity(red::MAX_DATAGRAM);
                msg.extend_from_slice(&header(
                    self.kind,
                    flags,
                    0,
                    1,
                    seq,
                    pts_us as u32,
                    data.len() as u32,
                    host_lat,
                ));
                msg.extend_from_slice(data);
                if let (Some(r), true) = (&self.red, flags & red::FLAG != 0) {
                    r.lock().unwrap().append(&mut msg, seq);
                }
                if let (Err(TrySendError::Full(_) | TrySendError::Closed(_)), Some(idr)) =
                    (tx.try_send(msg), idr)
                {
                    idr.request();
                }
            }
            // Cast receivers set up Opus from the OFFER: the OpusHead is not for them. The frame plays at its capture
            // time (now less the host latency) plus the playout delay.
            Out::Cast(Some(s)) if flags & F_CONFIG == 0 => {
                let host = Duration::from_micros(host_lat as u64 * 100);
                let now = std::time::Instant::now();
                s.send_frame(
                    data,
                    flags & F_IDR != 0,
                    pts_us,
                    now.checked_sub(host).unwrap_or(now),
                );
            }
            Out::Cast(_) => {}
        }
        true
    }
}

/// Answers one receiver's clock requests (PROTOCOL.md 4k) on its socket until it leaves: a thread of its own, so a
/// request is answered the moment it is read.
fn answer_clock_on(d: &Arc<Dest>, now_us: crate::sync::Now) {
    let Ok(sock) = d.sock.try_clone() else {
        return;
    };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(200)));
    let weak = Arc::downgrade(d);
    std::thread::Builder::new()
        .name("luchd-clock".into())
        .spawn(move || {
            let mut buf = [0u8; 128];
            while weak.strong_count() > 0 {
                let n = match sock.recv(&mut buf) {
                    Ok(n) => n,
                    // Timeouts, and the ICMP "unreachable" of a receiver not listening yet: go on.
                    Err(_) => continue,
                };
                if let Some(r) = crate::sync::answer(&buf[..n], &now_us) {
                    let _ = sock.send(&r);
                }
            }
        })
        .ok();
}

/// The media key a receiver gives in `ready` over TLS (PROTOCOL.md 4); none from an older receiver.
pub(crate) fn media_key(ready: &Value) -> Result<Option<Vec<u8>>, String> {
    use base64::Engine;
    match (ready["crypt"].as_str(), ready["key"].as_str()) {
        (None, _) => Ok(None),
        (Some("aes-128-gcm"), Some(k)) => base64::engine::general_purpose::STANDARD
            .decode(k)
            .ok()
            .filter(|k| k.len() == 16)
            .map(Some)
            .ok_or_else(|| format!("bad media key in {ready}")),
        (Some(other), _) => Err(format!(
            "the receiver wants media sealed with {other}, unknown here"
        )),
    }
}

pub(crate) async fn portal(
    source: SourceType,
    cancel: &tokio::sync::Notify,
) -> Result<
    (
        Screencast,
        ashpd::desktop::Session<Screencast>,
        OwnedFd,
        u32,
        Option<(i32, i32)>,
    ),
    String,
> {
    let e = |e: ashpd::Error| portal_error("portal", e);
    let token_name = if source == SourceType::VIRTUAL {
        "restore-token-virtual"
    } else if source == SourceType::WINDOW {
        "restore-token-window"
    } else {
        "restore-token"
    };
    let token_path = crate::config_dir()
        .map(|d| d.join(token_name))
        .map_err(|e| e.to_string())?;
    // A window is picked each time (the person shows one window, then another): no choice is restored or kept.
    // A screen or a virtual one is kept until revoked: it is the same one show after show.
    let pick_each_time = source == SourceType::WINDOW;
    let token = std::fs::read_to_string(&token_path)
        .ok()
        .or_else(|| {
            token_path
                .parent()
                .and_then(|d| std::fs::read_to_string(d.join("restore-token")).ok())
        })
        .filter(|t| !t.trim().is_empty() && !pick_each_time);
    let persist = if pick_each_time {
        PersistMode::DoNot
    } else {
        PersistMode::ExplicitlyRevoked
    };
    let sc = Screencast::new().await.map_err(e)?;
    offers(&sc, source).await?;
    let cursor = cursor_mode(&sc).await;
    // Old installations shared one token across source types. If it restores another type,
    // close it and ask for the requested source instead of streaming the wrong desktop.
    for restore in [token.as_deref().map(str::trim), None] {
        let session = sc.create_session(Default::default()).await.map_err(e)?;
        let opts = SelectSourcesOptions::default()
            .set_cursor_mode(cursor)
            .set_sources(source)
            .set_multiple(false)
            .set_persist_mode(persist)
            .set_restore_token(restore);
        match sc.select_sources(&session, opts).await {
            Ok(_) => {}
            Err(err) if restore.is_some() && refused_restore_token(&err) => {
                eprintln!("[luchd] portal: {err}; asking again");
                let _ = std::fs::remove_file(&token_path);
                let _ = session.close().await;
                continue;
            }
            Err(err) => return Err(e(err)),
        }
        let options = StartCastOptions::default();
        let token = handle_token(&options);
        let streams = match dialog(sc.start(&session, None, options), cancel, PORTAL_WAIT).await {
            Ok(r) => r.map_err(e)?.response().map_err(e)?,
            Err(why) => {
                close_request(sc.connection(), token).await;
                let _ = session.close().await;
                return Err(why.into());
            }
        };
        let stream = streams
            .streams()
            .first()
            .ok_or("portal: no stream selected")?;
        // Only a kept token can restore another type than asked; what the person picked in the dialog is what they
        // want shown, whatever type the portal calls it (LUCH-2M: some portals name a screen a window, or none).
        if restore.is_some() && stream.source_type().is_some_and(|actual| actual != source) {
            let _ = session.close().await;
            continue;
        }
        if let Some(t) = streams.restore_token() {
            let _ = std::fs::write(&token_path, t);
        }
        let (node, size) = (stream.pipe_wire_node_id(), stream.size());
        let fd = sc
            .open_pipe_wire_remote(&session, Default::default())
            .await
            .map_err(e)?;
        return Ok((sc, session, fd, node, size));
    }
    Err("portal returned a different source type".into())
}

/// What the portal gave for a session: a plain screencast, or the RemoteDesktop session that carries it and
/// the receiver's input (one approval for both).
enum Capture {
    /// The proxy lives as long as its session.
    Cast(
        #[allow(dead_code)] Screencast,
        ashpd::desktop::Session<Screencast>,
        OwnedFd,
        u32,
        Option<(i32, i32)>,
    ),
    Remote(Arc<crate::input::portal::Remote>, OwnedFd),
    /// No portal: the X server's picture (x11.rs).
    X11(crate::x11::Grab),
}

/// Where a show's picture comes from: a PipeWire stream (the portal's, with its remote's fd; niri's own output and
/// the tests' made-up screen without), or the X server.
#[derive(Clone, Debug, PartialEq)]
enum VideoIn {
    PipeWire { fd: Option<i32>, node: u32 },
    X11(crate::x11::Grab),
}

impl VideoIn {
    /// The portal's stream (it comes with its fd): the one a kept choice may be behind.
    fn portals(&self) -> bool {
        matches!(self, VideoIn::PipeWire { fd: Some(_), node } if !test_node(*node))
    }
}

impl Capture {
    fn video_in(&self) -> VideoIn {
        match self {
            Capture::Cast(_, _, fd, node, _) => VideoIn::PipeWire {
                fd: Some(fd.as_raw_fd()),
                node: *node,
            },
            Capture::Remote(r, fd) => VideoIn::PipeWire {
                fd: Some(fd.as_raw_fd()),
                node: r.node,
            },
            Capture::X11(g) => VideoIn::X11(g.clone()),
        }
    }

    /// The size of what the portal shares (logical pixels), when it says; what the X server records.
    fn stream_size(&self) -> Option<(i32, i32)> {
        match self {
            Capture::Cast(.., size) => *size,
            Capture::Remote(r, _) => r.size,
            Capture::X11(g) => Some((g.size.0 as i32, g.size.1 as i32)),
        }
    }

    fn remote(&self) -> Option<Arc<crate::input::portal::Remote>> {
        match self {
            Capture::Remote(r, _) => Some(r.clone()),
            Capture::Cast(..) | Capture::X11(_) => None,
        }
    }

    fn x11(&self) -> Option<&crate::x11::Grab> {
        match self {
            Capture::X11(g) => Some(g),
            _ => None,
        }
    }

    async fn close(&self) {
        let _ = match self {
            Capture::Cast(_, session, ..) => session.close().await,
            Capture::Remote(r, _) => r.session.close().await,
            Capture::X11(_) => Ok(()),
        };
    }
}

/// The portal session of a show, closed when the show ends early: an error after the portal was opened (the pipeline
/// not linking, the receiver going away) used to leave it open, and the desktop kept a "screen is being shared" mark
/// for every failed try. The normal end takes it out and closes it itself.
/// The RemoteDesktop session the fast mode opens for input alone, and the PipeWire remote of its stream (kept
/// open, not read: the picture is luch-kms').
type InputPortal = (Arc<crate::input::portal::Remote>, OwnedFd);

/// A show the tests drive on a made-up screen (TEST_NODE), by its target's name: its ladder, and after how many
/// pictures out each of its encoders breaks.
type TestShow = (Vec<Rung>, u64);

#[cfg(test)]
static TEST_SHOWS: Mutex<Vec<(String, TestShow)>> = Mutex::new(Vec::new());

/// The tests' show of this name, if any; never outside the tests.
fn test_show(_name: &str) -> Option<TestShow> {
    #[cfg(test)]
    if let Some((_, s)) = TEST_SHOWS.lock().unwrap().iter().find(|(n, _)| n == _name) {
        return Some(s.clone());
    }
    None
}

/// The PipeWire node that stands for the tests' made-up screen (a videotestsrc): never one in a show.
const TEST_NODE: u32 = u32::MAX;

/// Whether `node` is the tests' made-up screen; never outside the tests.
fn test_node(node: u32) -> bool {
    cfg!(test) && node == TEST_NODE
}

/// Where the input of the fast mode's RemoteDesktop session lands in a picture of `size`: luch-kms fits the screen
/// into the picture at its shape, and its bars are no part of it. The session's stream is what the person chose in its
/// dialog, the whole desktop perhaps: with the monitor shown known, points are that monitor's wherever the stream starts.
fn portal_geo(
    r: &crate::input::portal::Remote,
    size: Size,
    shown: Option<&crate::display::Shown>,
) -> crate::input::map::Geometry {
    if let (Some(m), Some(at)) = (shown, r.position) {
        return of_shown(m, size).in_stream(at);
    }
    let geo = crate::input::map::Geometry::from_stream(
        r.position,
        r.size,
        (size.width, size.height),
        None,
    );
    match r.size.filter(|s| s.0 > 0 && s.1 > 0) {
        Some((w, h)) => geo.fitted((size.width, size.height), (w as u32, h as u32)),
        None => geo,
    }
}

/// Where a picture of `size` that luch-kms made of the monitor `m` lies.
fn of_shown(m: &crate::display::Shown, size: Size) -> crate::input::map::Geometry {
    crate::input::map::Geometry::of_monitor(m.screen.area, m.layout).fitted(
        (size.width, size.height),
        (m.screen.px.width, m.screen.px.height),
    )
}

/// Whether the stream of a RemoteDesktop session has the monitor shown in it: the portal takes no point outside.
fn covers(r: &crate::input::portal::Remote, m: &crate::display::Shown) -> bool {
    let (Some((x, y)), Some((w, h))) = (r.position, r.size) else {
        return true;
    };
    let a = m.screen.area;
    let (x, y, w, h) = (x as f64, y as f64, w as f64, h as f64);
    // The desktops round a scaled monitor's size each their own way.
    a.x >= x - 2.0 && a.y >= y - 2.0 && a.x + a.w <= x + w + 2.0 && a.y + a.h <= y + h + 2.0
}

/// The receiver asked for control and nothing can inject here: the person is told why (a notification, and the log).
fn tell_cannot(dbus: zbus::Connection, receiver: &str, why: crate::input::Cannot) {
    let (summary, body) = why.words(receiver);
    eprintln!("[luchd] input: {summary}: {body}");
    tokio::spawn(async move { crate::reports::notify(&dbus, &summary, &body, None).await });
}

/// The person's answer to the show; one that comes after the show ended closes the RemoteDesktop session it opened.
async fn hand_answer(
    tx: &mpsc::Sender<(crate::input::Answer, Option<InputPortal>)>,
    answer: (crate::input::Answer, Option<InputPortal>),
) {
    if let Err(mpsc::error::SendError((_, Some((r, _fd))))) = tx.send(answer).await {
        let _ = r.session.close().await;
    }
}

/// The person allowed control in the fast mode: the RemoteDesktop session for it, the same monitor as the screen
/// (asked once: its restore token is kept). Without it the answer is a no.
async fn with_input_portal(a: crate::input::Answer) -> (crate::input::Answer, Option<InputPortal>) {
    let dir = match crate::config_dir() {
        Ok(d) => d,
        Err(_) => return (crate::input::Answer::No, None),
    };
    let never = tokio::sync::Notify::new();
    let shown = crate::display::biggest_monitor().await;
    let mut opened = crate::input::portal::open(SourceType::MONITOR, &dir, &never).await;
    // Another monitor than the one shown was chosen (or kept from an earlier choice): its points would land there.
    // Asked once more, without the kept choice.
    if let (Ok((r, _)), Some(m)) = (&opened, &shown) {
        if !covers(r, m) {
            eprintln!(
                "[luchd] input: the control was given for another monitor than the one shown ({}): asking again",
                m.screen.name
            );
            let _ = r.session.close().await;
            crate::input::portal::forget(SourceType::MONITOR, &dir);
            opened = crate::input::portal::open(SourceType::MONITOR, &dir, &never).await;
        }
    }
    match opened {
        Ok((r, fd)) => (a, Some((Arc::new(r), fd))),
        Err(e) => {
            eprintln!("[luchd] input: no RemoteDesktop session for the fast mode: {e}");
            (crate::input::Answer::No, None)
        }
    }
}

struct ClosePortal(Option<Capture>);

impl Drop for ClosePortal {
    fn drop(&mut self) {
        if let Some(c) = self.0.take() {
            tokio::spawn(async move { c.close().await });
        }
    }
}

/// Whether a show whose capture would not start again mid-show asks the portal for a new stream: its picture came
/// from the portal's ScreenCast (or the RemoteDesktop session's), not niri's own output, the X server or the tests'.
fn portal_again(source: Option<&VideoIn>, capture: &Option<Capture>) -> bool {
    portal_stream_again(
        source,
        matches!(capture, Some(Capture::Cast(..) | Capture::Remote(..))),
    )
}

/// portal_again on whether the show's capture is the portal's (`portals`: a ScreenCast or RemoteDesktop session).
fn portal_stream_again(source: Option<&VideoIn>, portals: bool) -> bool {
    portals && source.is_some_and(VideoIn::portals)
}

/// A new ScreenCast stream of the same kind from the portal, for a show whose stream stopped taking a consumer. A
/// kept choice (restore token) gives the same screen without a dialog; a window, picked each time, asks again.
async fn stream_again(source: SourceType) -> Result<Capture, String> {
    let never = tokio::sync::Notify::new();
    let (sc, session, fd, node, size) = portal(source, &never).await?;
    Ok(Capture::Cast(sc, session, fd, node, size))
}

/// Takes what is waiting in a pipeline's bus stream now (what a stopped run posted), and says how many.
fn drain_bus(bus: &mut gst::bus::BusStream) -> usize {
    use futures_util::FutureExt;
    let mut n = 0;
    while let Some(Some(_)) = bus.next().now_or_never() {
        n += 1;
    }
    n
}

/// The capture of a show on its route (x11::route): the portal, the X server (LUCH-44: X11 desktops without the ScreenCast
/// portal), or the portal and then the X server when the portal refuses or fails, never when the person cancelled
/// its dialog or the show was stopped. `pick`: the monitor or window the person named (the X11 path's). `asks` hears
/// what is asked of the person from then on (the show's Stats, `asking`) when that changes on the way: the portal did
/// not share, and the X server waits for a click instead of the dialog.
async fn capture(
    source: SourceType,
    with_input: bool,
    route: crate::x11::Route,
    pick: Option<crate::x11::Pick>,
    cancel: &tokio::sync::Notify,
    asks: &(dyn Fn(Value) + Send + Sync),
) -> Result<Capture, String> {
    use crate::x11::Route;
    let by_x11 = |pick: Option<crate::x11::Pick>| async move {
        if source == SourceType::VIRTUAL {
            return Err(X11_NO_VIRTUAL.to_string());
        }
        // After the portal: its element was what was checked before the show.
        if gst::ElementFactory::find("ximagesrc").is_none() {
            return Err(missing_words(
                Missing::Plugin("ximagesrc"),
                family(),
                None,
                false,
            ));
        }
        crate::x11::grab_async(source == SourceType::WINDOW, pick, cancel)
            .await
            .map(Capture::X11)
    };
    match route {
        Route::X11 => return by_x11(pick).await,
        Route::PortalThenX11 => match Box::pin(portal_capture(source, with_input, cancel)).await {
            // Not when the person said no or the show was stopped; a portal without ScreenCast is the X server's.
            Err(e) if !quiet_end(&e) && source != SourceType::VIRTUAL => {
                eprintln!("[luchd] the portal did not share the screen ({e}); the X server's picture instead");
                asks(asking(Route::X11, source, pick.is_some()));
                return by_x11(pick).await;
            }
            r => return r,
        },
        Route::Portal => {}
    }
    portal_capture(source, with_input, cancel).await
}

/// A source naming its monitor or window where the portal's dialog picks.
const PICK_NOT_HERE: &str = "a monitor or window is named only where luchd records the X server itself (an X11 \
     desktop without the ScreenCast portal): here the desktop's screen-sharing dialog picks; show `monitor` or \
     `window`";

/// The X11 path makes no second screen.
const X11_NO_VIRTUAL: &str =
    "this X11 desktop cannot make a second (virtual) screen to show: show the screen or \
     one window instead";

/// The screencast, inside a RemoteDesktop session when the receiver's input may be wanted. A desktop without
/// that portal (niri, wlroots) or a person who refuses it gets the plain screencast: input then goes by uinput.
async fn portal_capture(
    source: SourceType,
    with_input: bool,
    cancel: &tokio::sync::Notify,
) -> Result<Capture, String> {
    // KDE's RemoteDesktop session shares whole screens only: asked for a window it hands a screen, which is refused,
    // and the plain screencast then asked the person a second time. A single window goes there without the input.
    if with_input && !(source == SourceType::WINDOW && on_kde()) {
        let dir = crate::config_dir().map_err(|e| e.to_string())?;
        match crate::input::portal::open(source, &dir, cancel).await {
            Ok((r, fd)) => return Ok(Capture::Remote(Arc::new(r), fd)),
            // Stopped, or nobody there: no second dialog.
            Err(e) if !remote_falls_back(&e) => return Err(e),
            // A desktop without the RemoteDesktop portal (Phosh, wlroots): said as that, not as the ScreenCast
            // error the attempt's lookup words it in, which read as if there were no screen sharing at all.
            Err(e) if e.starts_with(NO_SCREENCAST) => {
                eprintln!("[luchd] no RemoteDesktop portal here: screencast only")
            }
            Err(e) => eprintln!("[luchd] {e}; screencast only"),
        }
    }
    let (sc, session, fd, node, size) = portal(source, cancel).await?;
    Ok(Capture::Cast(sc, session, fd, node, size))
}

/// Whether the RemoteDesktop session's failure `e` leaves the plain screencast to try: any but a stop or nobody there.
/// A portal without RemoteDesktop at all (xdg-desktop-portal-wlr: Phosh, Sway) names that interface and comes out as
/// NO_SCREENCAST, which says nothing of its ScreenCast.
fn remote_falls_back(e: &str) -> bool {
    !expected_end(e) || e.starts_with(NO_SCREENCAST)
}

/// Whether the session is Plasma's (XDG_CURRENT_DESKTOP carries it, inside a Flatpak too).
pub(crate) fn on_kde() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .is_ok_and(|d| d.split(':').any(|x| x.eq_ignore_ascii_case("KDE")))
}

/// Whether the portal's frames come in memory rather than as DMA-BUFs. In a Flatpak on Plasma they do: the host's
/// PipeWire (1.6 on SteamOS) and the runtime's pipewiresrc (1.4) agree on no DMA-BUF modifier, KWin picks one the
/// pipeline did not offer and the stream stops with "unhandled format". Memory costs a copy, the fast mode none.
/// LUCH_PORTAL_MEMORY=1 or 0 decides it by hand.
fn portal_in_memory() -> bool {
    match std::env::var("LUCH_PORTAL_MEMORY").as_deref() {
        Ok("1") => true,
        Ok("0") => false,
        _ => std::path::Path::new("/.flatpak-info").exists() && on_kde(),
    }
}

/// How long the first pictures of a portal's DMA-BUF capture may be of one colour before the frames are asked for in
/// memory.
const BLACK_FOR: Duration = Duration::from_millis(1500);

/// A distribution's family, for the names of its packages (install.sh's families).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Family {
    Debian,
    Fedora,
    Arch,
    Alt,
    Suse,
    Other,
}

fn family() -> Family {
    let text = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let field = |k: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(&format!("{k}=")))
            .unwrap_or("")
            .trim_matches('"')
            .to_string()
    };
    let ids = format!("{} {}", field("ID"), field("ID_LIKE"));
    let has = |w: &str| ids.split_whitespace().any(|i| i == w);
    if has("altlinux") {
        Family::Alt
    } else if has("fedora") || has("rhel") {
        Family::Fedora
    } else if has("arch") {
        Family::Arch
    } else if has("debian") || has("ubuntu") {
        Family::Debian
    } else if has("suse") || has("opensuse") {
        Family::Suse
    } else {
        Family::Other
    }
}

/// The GPU's vendor (PCI id) behind the render node the encoder uses.
fn gpu_vendor() -> Option<u16> {
    let node = render_node();
    let name = std::path::Path::new(&node)
        .file_name()?
        .to_str()?
        .to_string();
    let v = std::fs::read_to_string(format!("/sys/class/drm/{name}/device/vendor")).ok()?;
    u16::from_str_radix(v.trim().trim_start_matches("0x"), 16).ok()
}

/// What a GStreamer element the capture needs is missing for, in words that say what to install.
#[derive(Debug, PartialEq, Clone, Copy)]
enum Missing {
    /// An element whose plugin is not installed.
    Plugin(&'static str),
    /// The VA-API plugin is there, but finds no video processing on this GPU: no VA-API driver for it.
    VaDriver,
}

fn missing_words(m: Missing, f: Family, vendor: Option<u16>, fast: bool) -> String {
    let pkg = |debian: &str, fedora: &str, arch: &str, alt: &str, suse: &str| match f {
        Family::Debian => debian.to_string(),
        Family::Fedora => fedora.to_string(),
        Family::Arch => arch.to_string(),
        Family::Alt => alt.to_string(),
        Family::Suse => suse.to_string(),
        Family::Other => format!("{debian} (its name on Debian)"),
    };
    let plugin = |what: &str, p: String| {
        let or_fast = if fast {
            "; or show in the fast mode, which does not need it"
        } else {
            ""
        };
        format!("GStreamer's {what} is not installed: install {p}, then show again{or_fast}")
    };
    // Without VA-API the picture can be encoded on the CPU, by GStreamer's x264enc (openh264enc on Fedora).
    let cpu = format!(
        "; or, to encode on the CPU instead, install {}",
        pkg(
            "gstreamer1.0-plugins-ugly",
            "gstreamer1-plugin-openh264",
            "gst-plugins-ugly",
            "gst-plugins-ugly1.0",
            "gstreamer-plugins-ugly",
        )
    );
    let words = match m {
        Missing::Plugin("vapostproc") => plugin(
            "VA-API plugin (vapostproc)",
            pkg(
                "gstreamer1.0-plugins-bad",
                "gstreamer1-plugins-bad-free",
                "gst-plugin-va",
                "gst-plugins-bad1.0",
                "gstreamer-plugins-bad",
            ),
        ),
        Missing::Plugin("pipewiresrc") => plugin(
            "PipeWire plugin",
            pkg(
                "gstreamer1.0-pipewire",
                "pipewire-gstreamer",
                "gst-plugin-pipewire",
                "pipewire",
                "gstreamer-plugin-pipewire",
            ),
        ),
        Missing::Plugin("ximagesrc") => plugin(
            "X11 screen capture (ximagesrc)",
            pkg(
                "gstreamer1.0-plugins-good",
                "gstreamer1-plugins-good",
                "gst-plugins-good",
                "gst-plugins-good1.0",
                "gstreamer-plugins-good",
            ),
        ),
        Missing::Plugin("pulsesrc") => plugin(
            "PulseAudio plugin (this computer's sound)",
            pkg(
                "gstreamer1.0-pulseaudio",
                "gstreamer1-plugins-good",
                "gst-plugins-good",
                "gst-plugins-good1.0",
                "gstreamer-plugins-good",
            ),
        ),
        Missing::Plugin(e) => plugin(
            &format!("{e} element"),
            pkg(
                "gstreamer1.0-plugins-base",
                "gstreamer1-plugins-base",
                "gst-plugins-base",
                "gst-plugins-base1.0",
                "gstreamer-plugins-base",
            ),
        ),
        Missing::VaDriver => match vendor {
            Some(0x10de) => "this GPU (NVIDIA) has no VA-API video processing and encoding for showing the screen, and \
                             there is no software H.264 encoder"
                .into(),
            Some(0x1002) => {
                let driver = pkg(
                    "mesa-va-drivers",
                    "mesa-va-drivers-freeworld (RPM Fusion: Fedora's own mesa-va-drivers cannot encode H.264)",
                    "libva-mesa-driver",
                    "mesa-dri-drivers",
                    "Mesa-dri",
                );
                format!("no VA-API driver for this GPU (AMD) answers: install {driver}, then show again")
            }
            Some(0x8086) => {
                let driver = pkg(
                    "intel-media-va-driver",
                    "libva-intel-media-driver",
                    "intel-media-driver",
                    "libva-intel-media-driver",
                    "intel-media-driver",
                );
                format!("no VA-API driver for this GPU (Intel) answers: install {driver}, then show again")
            }
            _ => "no VA-API driver answers for this computer's GPU: install its VA-API driver (`vainfo` tells whether one works), then show again"
                .into(),
        },
    };
    // Only the GPU's way is missing (lacks): the CPU's would do too.
    match m {
        Missing::VaDriver | Missing::Plugin("vapostproc") => format!("{words}{cpu}"),
        Missing::Plugin(_) => words,
    }
}

/// How the computer's sound is recorded: the monitor of the default sink (the `luch_cast` null sink while a session
/// runs), timestamped by the capture's own clock as it hands the samples out, never by when they reach the pipeline
/// (do-timestamp would put the scheduling jitter of every buffer into the stream; docs/audio.md).
///
/// `pulsesrc` with 40 ms of buffer in 5 ms periods: one late wake of luchd loses nothing.
///
/// `LUCH_AUDIO_CAPTURE=pipewire`: `pipewiresrc` straight on the sink instead (`stream.capture.sink`; `media.type`, or
/// the session manager looks for a video node of that name and finds none), its quantum 256 samples (5.3 ms) and at
/// least 4 of them buffered. Not the default until it has been checked on real computers (docs/audio.md): in a
/// container it recorded, but not every time.
pub fn sound_capture() -> String {
    let pipewire = std::env::var("LUCH_AUDIO_CAPTURE").as_deref() == Ok("pipewire")
        && gst::ElementFactory::find("pipewiresrc").is_some();
    let sink = pactl(&["get-default-sink"]).filter(|s| !s.is_empty() && !s.contains(' '));
    match (pipewire, sink) {
        (true, Some(sink)) => format!(
            "pipewiresrc target-object={sink} min-buffers=4 do-timestamp=false \
             stream-properties=\"props,media.type=Audio,media.category=Capture,stream.capture.sink=true,\
             node.latency=256/48000,node.name=luchd-capture\" \
             ! audio/x-raw,rate=48000,channels=2"
        ),
        _ => format!(
            "pulsesrc device=@DEFAULT_MONITOR@ buffer-time=40000 latency-time={lat}",
            lat = AUDIO_FRAME_MS * 1000
        ),
    }
}

/// The capture of one receiver's own sink (speakers.rs), the same way `sound_capture` records the default one.
pub fn sound_capture_of(sink: &str) -> String {
    let pipewire = std::env::var("LUCH_AUDIO_CAPTURE").as_deref() == Ok("pipewire")
        && gst::ElementFactory::find("pipewiresrc").is_some();
    crate::speakers::capture_of(sink, pipewire, AUDIO_FRAME_MS)
}

/// What the capture lacks on this computer, in words, before the person is asked to pick a screen: None when every
/// element is there. `video`: the portal's (or niri's) picture goes through vapostproc; else only the sound.
/// `opus`: the sound is encoded (not raw PCM).
/// `tone`: a test tone instead of the computer's sound.
/// `screen`: the element the picture comes from, pipewiresrc (the portal's) or ximagesrc (the X server's).
pub fn capture_missing(
    video: bool,
    screen: &'static str,
    opus: bool,
    tone: bool,
) -> Option<String> {
    let have = |e: &str| gst::ElementFactory::find(e).is_some();
    let va_plugin = gst::Registry::get().find_plugin("va").is_some();
    let can = if video { Can::here() } else { Can::default() };
    let m = lacks(video, screen, opus, tone, have, va_plugin, &can)?;
    let fast = available_sources().contains(&"fast");
    Some(missing_words(m, family(), gpu_vendor(), fast))
}

/// What the capture lacks, from the elements there are (`have`), whether GStreamer's VA plugin is installed, and what
/// the picture can be encoded with.
#[allow(clippy::too_many_arguments)]
fn lacks(
    video: bool,
    screen: &'static str,
    opus: bool,
    tone: bool,
    have: impl Fn(&str) -> bool,
    va_plugin: bool,
    can: &Can,
) -> Option<Missing> {
    let sound = if tone { "audiotestsrc" } else { "pulsesrc" };
    let mut needed: Vec<&'static str> = if video {
        vec![screen, "vapostproc", sound, "appsink"]
    } else {
        vec![sound, "appsink"]
    };
    if opus {
        needed.push("opusenc");
    }
    // Without vapostproc the picture goes to the CPU, when it can.
    let m = needed
        .iter()
        .find(|e| !have(e) && !(**e == "vapostproc" && can.software()))?;
    Some(if *m == "vapostproc" && va_plugin {
        Missing::VaDriver
    } else {
        Missing::Plugin(m)
    })
}

/// How the portal's picture is encoded: zero copy on the GPU (vapostproc into an FFmpeg VA-API encoder), or, without
/// one, H.264 on the CPU: GStreamer's x264enc or openh264enc in the pipeline, else FFmpeg's libx264 or libopenh264 when
/// this build has them (a release's static FFmpeg has none).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Encoding {
    Va,
    Gst(&'static str),
    Ffmpeg(&'static str),
}

impl Encoding {
    /// Its encoder's name, for the stats and the log.
    pub fn name(self, codec: &str) -> &'static str {
        match self {
            Encoding::Va => crate::enc::ffmpeg_name(codec),
            Encoding::Gst(e) | Encoding::Ffmpeg(e) => e,
        }
    }
}

/// The CPU's encoding was said in the log (once a run).
static SOFTWARE_TOLD: AtomicBool = AtomicBool::new(false);

/// What this computer has for the portal's picture.
#[derive(Clone, Debug, Default)]
pub struct Can {
    /// vapostproc is there: GStreamer's VA plugin found a VA driver with video processing.
    pub vapostproc: bool,
    /// The codecs the FFmpeg VA-API encoders open on the render node.
    pub va: Vec<&'static str>,
    /// GStreamer's software H.264 encoder.
    pub gst: Option<&'static str>,
    /// FFmpeg's.
    pub ffmpeg: Option<&'static str>,
    /// videoconvert and videoscale, which the CPU's way needs.
    pub convert: bool,
}

impl Can {
    /// This computer's, looked up once a process (opening the encoders takes a moment; enc::encoders keeps its own).
    pub fn here() -> Can {
        use luch_proto::session::{AV1, AVC};
        let find = |e: &str| gst::ElementFactory::find(e).is_some();
        Can {
            vapostproc: find("vapostproc"),
            // Not one that refused at a start before (ladder.rs).
            va: crate::ladder::offered(
                &render_node(),
                crate::enc::encoders(&render_node(), &[AV1, AVC]),
                |m| crate::enc::ffmpeg_name(m).to_string(),
            ),
            gst: ["x264enc", "openh264enc"].into_iter().find(|e| find(e)),
            ffmpeg: crate::enc::software_encoder(),
            convert: find("videoconvert") && find("videoscale"),
        }
    }
}

impl Can {
    /// The codecs the GPU's way encodes: the VA-API encoders that open, fed by vapostproc.
    fn gpu(&self) -> Vec<&'static str> {
        if self.vapostproc {
            self.va.clone()
        } else {
            Vec::new()
        }
    }

    /// H.264 on the CPU: GStreamer's encoder, else FFmpeg's, with videoconvert and videoscale to feed it.
    fn cpu(&self) -> Option<Encoding> {
        self.gst
            .map(Encoding::Gst)
            .or(self.ffmpeg.map(Encoding::Ffmpeg))
            .filter(|_| self.convert)
    }
}

/// What a show's path encodes with: the codecs its GPU encodes (`gpu`, without the ones that refused at a start
/// before), H.264 on the CPU (`cpu`), and the ladder they make for the show (ladder.rs), on the render node its
/// refusals are known by.
pub struct Ways {
    kms: bool,
    node: String,
    gpu: Vec<&'static str>,
    cpu: Option<Encoding>,
    rungs: Vec<Rung>,
}

impl Ways {
    /// A show of sound only: no picture to encode.
    fn sound_only(codec: &'static str) -> Ways {
        Ways {
            kms: false,
            node: String::new(),
            gpu: Vec::new(),
            cpu: None,
            rungs: vec![Rung {
                codec,
                gpu: true,
                vpu: false,
            }],
        }
    }

    /// This computer's for a show in `codec` to a receiver that shows `shows` (empty: one not of ours, which keeps
    /// its codec), on luch-kms' path (`kms`) or the portal's. Opens encoders the first time: not on the runtime.
    fn here(kms: bool, codec: &'static str, shows: &[&'static str]) -> Ways {
        use luch_proto::session::{AV1, AVC, HEVC};
        let (node, gpu, cpu) = if kms {
            let node = crate::enc::display_render_node().unwrap_or_else(render_node);
            let gpu = crate::ladder::offered(
                &node,
                crate::enc::kms_encoders(&node, &[AV1, HEVC, AVC]),
                |m| encoder_name(true, &node, m, Encoding::Va),
            );
            (
                node,
                gpu,
                crate::enc::software_encoder().map(Encoding::Ffmpeg),
            )
        } else {
            let can = Can::here();
            (render_node(), can.gpu(), can.cpu())
        };
        let mut rungs = rungs_for(codec, shows, &gpu, cpu.is_some());
        // H.264 on the VPU (luch-hantro-enc, hantro.rs) before the CPU's, on the portal's path.
        if !kms && crate::hantro::device().is_some() {
            rungs = crate::ladder::with_vpu(rungs, codec, shows);
        }
        // luch-kms with nothing found here: it is tried as before, it may have what this luchd's FFmpeg has not.
        if rungs.is_empty() && kms {
            rungs.push(Rung {
                codec,
                gpu: true,
                vpu: false,
            });
        }
        let mut ways = Ways {
            kms,
            node,
            gpu,
            cpu,
            rungs,
        };
        let rungs = std::mem::take(&mut ways.rungs);
        ways.rungs = crate::ladder::usable(rungs, |r| {
            (r.gpu || r.vpu) && crate::ladder::refused(&ways.node, r.codec, &ways.name(*r))
        });
        ways
    }

    /// How a rung is encoded on this path.
    fn encoding(&self, r: Rung) -> Encoding {
        if r.vpu {
            return Encoding::Gst(crate::hantro::ELEMENT);
        }
        match (r.gpu, self.cpu) {
            (true, _) => Encoding::Va,
            (false, Some(e)) => e,
            (false, None) => Encoding::Ffmpeg("libx264"),
        }
    }

    /// A rung's encoder by name, for the log, the reports and the refusals: `av1_vaapi`, `x264enc`,
    /// `luch-kms/hevc_vaapi`, `luch-kms/hevc_nvenc`, `luch-kms/cpu`.
    fn name(&self, r: Rung) -> String {
        encoder_name(self.kms, &self.node, r.codec, self.encoding(r))
    }
}

/// An encoder by name (Ways::name); luch-kms' on the GPU at `node` as enc::kms_encoder found it (VA-API's or NVENC's).
fn encoder_name(kms: bool, node: &str, codec: &str, e: Encoding) -> String {
    match (kms, e) {
        (true, Encoding::Va) => format!("luch-kms/{}", crate::enc::kms_encoder(node, codec)),
        (true, _) => "luch-kms/cpu".into(),
        (false, e) => e.name(codec).to_string(),
    }
}

/// A show's rungs: the ladder (ladder::build) for a receiver of ours, which says what it shows (`shows`); for any
/// other (a browser, a Chromecast, a Miracast sink, AirPlay) its one codec, as far as it goes: on the GPU where this
/// path has it, then H.264 on the CPU. Another codec mid-show is ours only (a new start), but the same codec from
/// another encoder needs only the keyframe it begins with, at the same size, which every one of them takes (AirPlay's
/// codec packet is sent again with the new parameter sets, airplay::screen::Packer). LUCH-80/82 (ALT, an old Intel
/// on i965): h264_vaapi opened and gave nothing, and with no rung after it AirPlay and Cast showed nothing at all.
fn rungs_for(
    codec: &'static str,
    shows: &[&'static str],
    gpu: &[&'static str],
    cpu: bool,
) -> Vec<Rung> {
    if !shows.is_empty() {
        return crate::ladder::build(codec, shows, gpu, cpu);
    }
    let mut rungs = Vec::new();
    if gpu.contains(&codec) {
        rungs.push(Rung {
            codec,
            gpu: true,
            vpu: false,
        });
    }
    if codec == luch_proto::session::AVC && cpu {
        rungs.push(Rung {
            codec,
            gpu: false,
            vpu: false,
        });
    }
    rungs
}

impl Can {
    /// H.264 can be encoded on the CPU.
    fn software(&self) -> bool {
        self.convert && (self.gst.is_some() || self.ffmpeg.is_some())
    }
}

/// The codecs the portal's path encodes with `can`, the most compact first: the GPU's (only with vapostproc to feed
/// them), then H.264 on the CPU.
pub fn portal_codecs(can: &Can) -> Vec<&'static str> {
    use luch_proto::session::AVC;
    let mut out = if can.vapostproc {
        can.va.clone()
    } else {
        Vec::new()
    };
    if !out.contains(&AVC) && can.software() {
        out.push(AVC);
    }
    out
}

/// What a session's sound is made of: raw 16-bit PCM (`pcm`, limits::PCM) or Opus, from this computer's sound or a
/// test tone (`tone`).
#[derive(Clone, Copy)]
struct SoundIn {
    pcm: bool,
    tone: Option<Tone>,
    /// The show is its sound alone: no picture anywhere (not luch-kms's either), so a sound that cannot start ends it.
    alone: bool,
    /// A receiver that is this computer's sound output (speakers.rs): its own sink's monitor is recorded, not the
    /// default one's.
    from: Option<&'static str>,
}

/// Frames in memory turned as the portal says (pipewiresrc's image-orientation from PipeWire's VideoTransform): a
/// phone turned on its side gives buffers of the panel's upright shape with "rotate-90", which would go out on their
/// side in a portrait box.
fn turned_in_memory(in_memory: bool) -> &'static str {
    if in_memory && gst::ElementFactory::find("videoflip").is_some() {
        "! videoflip video-direction=auto "
    } else {
        ""
    }
}

/// Frames in memory turned, their colours made I420, on a V4L2 memory-to-memory converter (v4l2convert: Rockchip's
/// RGA, i.MX's PXP, ...), not by the processor: on a PinePhone Pro videoflip and videoconvertscale took 35 ms of a
/// core a picture, the RGA 7 (luchd 178% to 130%, 10 to 12 pictures a second). Turned as the portal says by
/// turn_with, which puts a converter with the turn's controls in its place.
const TURNED_ON_CONVERTER: &str =
    "! videoconvert ! video/x-raw,format=BGRx ! v4l2convert name=turn ! capsfilter name=turned caps=video/x-raw,format=I420 ";

/// The same for H.264 on the VPU (hantro.rs): turned and scaled into the stream's box on the converter, still BGRx,
/// which the VPU converts to YUV itself; the bars are the encoder's.
const TURNED_ON_CONVERTER_BGRX: &str =
    "! videoconvert ! video/x-raw,format=BGRx ! v4l2convert name=turn ! capsfilter name=turned caps=video/x-raw,format=BGRx ";

/// What pipewiresrc is asked for on the VPU's DMA-BUF path: linear XRGB, which the VPU reads where it is (hantro.rs).
/// The compositor writes the screen into it on the GPU: no copy back into memory (phoc's glReadPixels into shared
/// memory held a PinePhone Pro's screen to 15-17 pictures a second at 70% of a core), no converter, no copy by the
/// processor; the VPU turns a screen on its side as it reads it. Not Rockchip's RGA in between: it maps only as many
/// pages as its format's size, and a compositor's buffer has more ("Failed to map video buffer to RGA").
const VPU_DMABUF_CAPS: &str = "video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format=XR24";

/// Whether the VPU's show takes the portal's frames as DMA-BUFs (LUCH_VPU_DMABUF=0: in memory, through the converter).
fn vpu_dmabuf() -> bool {
    std::env::var("LUCH_VPU_DMABUF").map_or(true, |v| v != "0")
}

/// A screen's turn as pipewiresrc tells it (image-orientation: rotate-90, flip-rotate-0, ...) in degrees clockwise and
/// whether it is mirrored.
fn turn_of(orientation: &str) -> Option<(u32, bool)> {
    let (flip, turn) = match orientation.strip_prefix("flip-") {
        Some(t) => (true, t),
        None => (false, orientation),
    };
    let deg = turn.strip_prefix("rotate-")?.parse().ok()?;
    matches!(deg, 0 | 90 | 180 | 270).then_some((deg, flip))
}

/// A V4L2 converter that turns by `turn`: its rotate and horizontal_flip controls.
fn v4l2_turner((deg, flip): (u32, bool)) -> Option<gst::Element> {
    let e = gst::ElementFactory::make("v4l2convert").build().ok()?;
    let controls = gst::Structure::builder("c")
        .field("rotate", deg as i32)
        .field("horizontal_flip", flip as i32)
        .build();
    e.set_property("extra-controls", &controls);
    Some(e)
}

/// Whether there is a V4L2 converter here that takes the screen's frames and turns them clockwise, tried once on a
/// picture whose left half is white: turned, its top half is (a converter without the rotate control, or none, and
/// the processor does it). LUCH_CONVERTER=cpu: the processor always.
fn converter_turns() -> bool {
    static TURNS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TURNS.get_or_init(|| {
        if std::env::var("LUCH_CONVERTER").is_ok_and(|v| v == "cpu")
            || gst::ElementFactory::find("v4l2convert").is_none()
        {
            return false;
        }
        let turns = turns_clockwise(v4l2_turner).unwrap_or_else(|e| {
            eprintln!(
                "[luchd] the V4L2 converter does not turn the screen ({e}): the processor does"
            );
            false
        });
        if turns {
            eprintln!("[luchd] the screen is turned and converted on the V4L2 converter");
        }
        turns
    })
}

/// Whether `make`'s element turns a 64x32 BGRx picture, its left half white, by 90 degrees clockwise into I420.
fn turns_clockwise(make: fn((u32, bool)) -> Option<gst::Element>) -> Result<bool, String> {
    let p = gst::Pipeline::new();
    let src = gst_app::AppSrc::builder()
        .caps(
            &gst::Caps::builder("video/x-raw")
                .field("format", "BGRx")
                .field("width", 64i32)
                .field("height", 32i32)
                .field("framerate", gst::Fraction::new(0, 1))
                .build(),
        )
        .format(gst::Format::Time)
        .build();
    let turner = make((90, false)).ok_or("no element")?;
    let caps = gst::ElementFactory::make("capsfilter")
        .property(
            "caps",
            gst::Caps::builder("video/x-raw")
                .field("format", "I420")
                .field("width", 32i32)
                .field("height", 64i32)
                .build(),
        )
        .build()
        .map_err(|e| e.to_string())?;
    let sink = gst_app::AppSink::builder().sync(false).build();
    p.add_many([src.upcast_ref(), &turner, &caps, sink.upcast_ref()])
        .map_err(|e| e.to_string())?;
    gst::Element::link_many([src.upcast_ref(), &turner, &caps, sink.upcast_ref()])
        .map_err(|e| e.to_string())?;
    p.set_state(gst::State::Playing)
        .map_err(|e| e.to_string())?;
    let mut frame = vec![0u8; 64 * 32 * 4];
    for row in frame.chunks_mut(64 * 4) {
        row[..32 * 4].fill(255);
    }
    let _ = src.push_buffer(gst::Buffer::from_mut_slice(frame));
    let got = sink.try_pull_sample(gst::ClockTime::from_seconds(2));
    let _ = p.set_state(gst::State::Null);
    let got = got.ok_or("no picture out of it")?;
    let b = got
        .buffer()
        .ok_or("no buffer")?
        .map_readable()
        .map_err(|e| e.to_string())?;
    let mean = |rows: std::ops::Range<usize>| {
        rows.clone().map(|r| b[r * 32 + 16] as u32).sum::<u32>() / rows.len() as u32
    };
    Ok(mean(4..28) > 150 && mean(36..60) < 60)
}

/// The converter named `name` in `p` put in again, made by `make` for the screen's turn, each time pipewiresrc tells
/// of a new one (a phone turned on its side mid-show): a converter's turn is set when it starts. The size after it,
/// the capsfilter `fit`'s, is the screen's turned, at its shape: a converter scales too, and would stretch the
/// picture to the stream's size (a portrait screen across the whole frame). What comes after fits it with borders.
fn turn_with(
    p: &gst::Pipeline,
    name: &str,
    fit: &str,
    fit_in: Option<(i32, i32)>,
    make: impl Fn((u32, bool)) -> Option<gst::Element> + Send + Sync + 'static,
) {
    let Some(first) = p.by_name(name) else {
        return;
    };
    let fit = p.by_name(fit);
    // The converter's output format as the pipeline has it (I420, or BGRx for the VPU).
    let format = fit
        .as_ref()
        .and_then(|f| f.property::<Option<gst::Caps>>("caps"))
        .and_then(|c| c.structure(0)?.get::<String>("format").ok())
        .unwrap_or_else(|| "I420".into());
    let shape = move |size: Option<(i32, i32)>, (deg, _): (u32, bool)| {
        let (Some(fit), Some((w, h))) = (&fit, size) else {
            return;
        };
        let (w, h) = if deg % 180 == 90 { (h, w) } else { (w, h) };
        let (w, h) = fit_in.map_or((w, h), |b| fitted((w, h), b));
        let caps = gst::Caps::builder("video/x-raw")
            .field("format", format.as_str())
            .field("width", w)
            .field("height", h)
            .field("pixel-aspect-ratio", gst::Fraction::new(1, 1))
            .build();
        fit.set_property("caps", caps);
    };
    let Some(up) = first.static_pad("sink").and_then(|s| s.peer()) else {
        return;
    };
    let bin = p.downgrade();
    // The converter, its turn and the screen's size as it comes.
    let now = Mutex::new((first, (0u32, false), None::<(i32, i32)>));
    up.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |up, info| {
        let Some(gst::PadProbeData::Event(ev)) = &info.data else {
            return gst::PadProbeReturn::Ok;
        };
        let t = match ev.view() {
            gst::EventView::Caps(c) => {
                let mut now = now.lock().unwrap();
                now.2 = c.caps().structure(0).and_then(|s| {
                    Some((s.get::<i32>("width").ok()?, s.get::<i32>("height").ok()?))
                });
                shape(now.2, now.1);
                return gst::PadProbeReturn::Ok;
            }
            gst::EventView::Tag(t) => t,
            _ => return gst::PadProbeReturn::Ok,
        };
        let Some(turn) = t
            .tag()
            .get::<gst::tags::ImageOrientation>()
            .and_then(|o| turn_of(o.get()))
        else {
            return gst::PadProbeReturn::Ok;
        };
        let mut now = now.lock().unwrap();
        let (Some(bin), true) = (bin.upgrade(), now.1 != turn) else {
            return gst::PadProbeReturn::Ok;
        };
        let Some(new) = make(turn) else {
            return gst::PadProbeReturn::Ok;
        };
        // The converter works in the thread that pushes into it, this one: no frame is in it now.
        let old = now.0.clone();
        let down = old.static_pad("src").and_then(|s| s.peer());
        if let Some(sink) = old.static_pad("sink") {
            let _ = up.unlink(&sink);
        }
        if let (Some(src), Some(d)) = (old.static_pad("src"), &down) {
            let _ = src.unlink(d);
        }
        let _ = old.set_state(gst::State::Null);
        let _ = bin.remove(&old);
        shape(now.2, turn);
        let linked = bin.add(&new).is_ok()
            && new.static_pad("sink").is_some_and(|s| up.link(&s).is_ok())
            && down
                .as_ref()
                .zip(new.static_pad("src"))
                .is_some_and(|(d, s)| s.link(d).is_ok())
            && new.sync_state_with_parent().is_ok();
        if !linked {
            eprintln!("[luchd] the screen turned, and its converter could not be put in again");
            return gst::PadProbeReturn::Ok;
        }
        eprintln!(
            "[luchd] the screen turned: {} degrees{}",
            turn.0,
            if turn.1 { ", mirrored" } else { "" }
        );
        now.0 = new;
        now.1 = turn;
        gst::PadProbeReturn::Ok
    });
}

/// The processor's cores, for soft_size.
fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// The size a picture encoded on the processor goes at: H.264 in software at 1920x1080 keeps a phone's or a small
/// board's processor busy for 7-10 frames a second (a PinePhone Pro: x264 ultrafast, 170 ms a frame), so it goes at
/// 720p at most (480p with two cores or fewer), its shape kept; the receiver scales it up. Not for a Miracast sink,
/// promised its mode's size, nor on the GPU. LUCH_SOFT_HEIGHT overrides the height (0: as it is).
/// The most the VPU's show sends, kbit/s (LUCH_VPU_KBPS): a phone of its class (a PinePhone Pro) is on a Wi-Fi that
/// lost a tenth of the datagrams of 20 Mbit/s, and every loss broke the picture until the next IDR.
fn vpu_kbps() -> u32 {
    std::env::var("LUCH_VPU_KBPS")
        .ok()
        .and_then(|k| k.parse().ok())
        .filter(|&k: &u32| k >= 500)
        .unwrap_or(VPU_KBPS)
}
const VPU_KBPS: u32 = 8_000;

/// The size the VPU's show goes at, and how.
struct VpuScreen {
    size: Size,
    /// The frames in memory, scaled (and boxed) to `size` on the converter: a receiver of a size of its own, or one
    /// that cannot decode the screen's.
    scaled: bool,
}

/// The largest picture the VPU's memory path keeps up with: `size` scaled down into 1280x720 in its shape, in
/// whole macroblocks.
fn boxed_on_vpu(size: Size) -> Size {
    const MAX: (u32, u32) = (1280, 720);
    if size.width <= MAX.0 && size.height <= MAX.1 {
        return size;
    }
    let k = f64::min(
        f64::from(MAX.0) / f64::from(size.width),
        f64::from(MAX.1) / f64::from(size.height),
    );
    whole_macroblocks(Size {
        width: (f64::from(size.width) * k).round() as u32,
        height: (f64::from(size.height) * k).round() as u32,
    })
}

/// The VPU takes the screen's DMA-BUFs as they are and has no scaler: the picture is the screen's own size (`shared`,
/// the portal's stream as it stands, or its one output's mode as it stands), whatever the ladder sized it
/// for, so that the start says the size the encoder makes. Only a receiver that cannot decode that size gets it
/// scaled down, in memory (the converter scales). Any other encoder, or no portal stream, keeps `size`.
fn vpu_screen(
    size: Size,
    encoding: Encoding,
    shared: Option<Size>,
    welcome: &Value,
    screen: Option<crate::wlrcopy::Screen>,
    exact: bool,
) -> VpuScreen {
    let keep = VpuScreen {
        size,
        scaled: false,
    };
    if encoding != Encoding::Gst(crate::hantro::ELEMENT) {
        return keep;
    }
    // A receiver told a size of its own (a Cast or AirPlay TV, a Miracast sink, a boxed picture: no `shared`
    // shape) gets exactly that, the screen in it with bars (turned as it stands): the frames in memory, scaled and
    // boxed on the converter and the encoder, never the panel's DMA-BUFs, which a TV stretched to its 16:9.
    // Scaled and boxed in memory the VPU path gives some 8 pictures a second at 1920x1080 and 60 at 1280x720: a TV
    // that scales whatever it gets (Cast, AirPlay, DLNA) gets 720p of the same shape; a Miracast sink, promised its
    // mode exactly, keeps it.
    let Some(shared) = shared else {
        let size = if exact { size } else { boxed_on_vpu(size) };
        return VpuScreen { size, scaled: true };
    };
    // A picture of the screen's own shape, scaled in memory: in whole macroblocks.
    let in_memory = VpuScreen {
        size: whole_macroblocks(size),
        scaled: true,
    };
    if !vpu_dmabuf() {
        return in_memory;
    }
    // The screen's pixels as it stands (its one output's mode, turned by the encoder): the DMA-BUFs' size, not the
    // portal's (which a scaled desktop gives in its own units: 411x822 for a PinePhone Pro's 720x1440 at 1.75).
    let screen = match screen {
        Some(s) => {
            let (width, height) = s.standing();
            Size { width, height }
        }
        None => shared,
    };
    if !decodes(welcome, screen) {
        return in_memory;
    }
    VpuScreen {
        size: screen,
        scaled: false,
    }
}

/// `size` down to whole macroblocks (16), the shape kept within a macroblock: what the VPU encodes from memory.
fn whole_macroblocks(size: Size) -> Size {
    let down = |v: u32| (v / 16 * 16).max(16);
    Size {
        width: down(size.width),
        height: down(size.height),
    }
}

/// Whether the receiver's H.264 decoder takes a picture of `size` (its welcome's `max`, either way up); a receiver
/// that says nothing takes it.
fn decodes(welcome: &Value, size: Size) -> bool {
    let Some((w, h)) = welcome["max"]
        .as_str()
        .and_then(|m| m.split_once('x'))
        .and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?)))
    else {
        return true;
    };
    let (long, short) = (w.max(h), w.min(h));
    size.width.max(size.height) <= long && size.width.min(size.height) <= short
}

fn soft_size(size: Size, encoding: Encoding, sink: bool, cores: usize) -> Size {
    // The VPU is hardware: a picture of any size it takes costs the processor nothing more.
    if sink
        || encoding == Encoding::Gst(crate::hantro::ELEMENT)
        || !matches!(encoding, Encoding::Gst(_) | Encoding::Ffmpeg(_))
    {
        return size;
    }
    let most = match std::env::var("LUCH_SOFT_HEIGHT")
        .ok()
        .and_then(|h| h.parse::<u32>().ok())
    {
        Some(0) => return size,
        Some(h) => h,
        None if cores <= 2 => 480,
        None => 720,
    };
    if size.height <= most {
        return size;
    }
    let even = |v: u64| ((v as u32) / 2 * 2).max(2);
    Size {
        width: even(size.width as u64 * most as u64 / size.height as u64),
        height: even(most as u64),
    }
}

/// Video from the portal's PipeWire stream or the X server (`video_in`) plus audio, or audio only when luch-kms does
/// video.
/// `sound.pcm`: the sound goes as raw 16-bit PCM (limits::PCM, a receiver without Opus), else as Opus.
/// `pic.encoding`: vapostproc hands DMA-BUFs to the VA-API encoder in `wire`; on the CPU the frames are converted to
/// I420 in memory, then encoded in the pipeline (GStreamer's encoder, `venc`) or in `wire` (FFmpeg's).
#[allow(clippy::too_many_arguments)]
fn pipeline(
    video_in: Option<&VideoIn>,
    size: Size,
    virtual_source: bool,
    group: bool,
    in_memory: bool,
    sound: SoundIn,
    steady: bool,
    pic: Picture,
) -> Result<gst::Pipeline, String> {
    let SoundIn {
        pcm, tone, from, ..
    } = sound;
    let on_gpu = pic.encoding == Encoding::Va;
    let vpu = pic.encoding == Encoding::Gst(crate::hantro::ELEMENT);
    let portal = matches!(video_in, Some(VideoIn::PipeWire { node, .. }) if !test_node(*node));
    // The VPU's show takes the portal's DMA-BUFs as they are (vpu_dmabuf); the CPU the frames in memory only.
    let vpu_dmabuf = vpu && portal && !in_memory && vpu_dmabuf();
    let in_memory = in_memory || !(on_gpu || vpu_dmabuf);
    // On a wlroots compositor the VPU's show copies the screen itself, at the screen's rate (wlrcopy.rs).
    let wlr = vpu_dmabuf && crate::wlrcopy::usable();
    let keepalive = keepalive_ms(steady, pic.fps); // the last frame again while the screen is still

    // Newer gst-plugins-bad dropped vapostproc's `scale-method`; only pass it where it exists.
    let has_scale = gst::ElementFactory::make("vapostproc")
        .build()
        .is_ok_and(|e| e.find_property("scale-method").is_some());
    let scale = if has_scale {
        format!(
            "scale-method={}",
            std::env::var("LUCH_SCALE").unwrap_or_else(|_| "fast".into())
        )
    } else {
        String::new()
    };
    // A screen turned on its side (a phone, a tablet: the portal's buffers keep the panel's shape and say how they are
    // turned): DMA-BUFs are turned by vapostproc, frames in memory by videoflip (turned_in_memory).
    let scale = if on_gpu
        && !in_memory
        && gst::ElementFactory::make("vapostproc")
            .build()
            .is_ok_and(|e| e.find_property("video-direction").is_some())
    {
        format!("{scale} video-direction=auto")
    } else {
        scale
    };
    // The NV12 modifiers vapostproc offers on this GPU (they differ per driver: Intel's tiled ones do not negotiate
    // on AMD and the other way round); a list of the usual ones when its caps say nothing. LUCH_DRM_FORMAT overrides.
    let drm = std::env::var("LUCH_DRM_FORMAT")
        .map(|d| format!("\"{}\"", drm_format_spelled(&d)))
        .or_else(|e| if on_gpu { Err(e) } else { Ok(String::new()) })
        .unwrap_or_else(|_| {
            let offered = vapostproc_nv12_formats();
            drm_caps_list(if offered.is_empty() {
                // Said once a run: what the failure reports of such a GPU need to tell its probe's answer.
                static TOLD: AtomicBool = AtomicBool::new(false);
                if !TOLD.swap(true, Ordering::Relaxed) {
                    eprintln!(
                        "[luchd] vapostproc names no NV12 DMA-BUF format here: trying {FALLBACK_DRM_FORMATS:?}"
                    );
                }
                FALLBACK_DRM_FORMATS.iter().map(|s| s.to_string()).collect()
            } else {
                offered
            })
        });
    // Zero copy: compositor DMA-BUF -> GPU conversion -> DMA-BUF -> VA-API encoder; or the frames in memory, uploaded by
    // vapostproc (see portal_in_memory). In memory a window or screen of another shape keeps it, with black bars: the
    // frame is the receiver's size, and a window came out stretched. Not by vapostproc's add-borders: on AMD it cannot
    // work them out for a DMA-BUF output, and paints them green (NV12) or white (RGB).
    let (width, height) = (size.width, size.height);
    let (capture_caps, fit) = if vpu_dmabuf {
        (VPU_DMABUF_CAPS.to_string(), String::new())
    } else {
        capture_caps(in_memory, on_gpu, virtual_source, width, height)
    };
    if vpu && !crate::hantro::register() {
        return Err("pipeline: the VPU's encoder element is not there".into());
    }
    // The portal's frames in memory turned (and for the VPU scaled) on a V4L2 converter.
    let on_converter = portal && in_memory && pic.encoding != Encoding::Va && converter_turns();
    let encode = match pic.encoding {
        Encoding::Va => format!(
            "{fit}! vapostproc {scale} ! {} ",
            va_caps(&drm, width, height)
        ),
        _ if vpu && (on_converter || vpu_dmabuf) => vpu_encoder(pic),
        _ => cpu_chain(size, pic),
    };
    let video = match video_in {
        // The tests' made-up screen: a picture of its own, in memory, through the same encoder and sink.
        Some(VideoIn::PipeWire { node, .. }) if test_node(*node) => format!(
            "videotestsrc is-live=true pattern=ball ! video/x-raw,width={width},height={height},framerate=30/1 \
             {encode}! appsink name=v sync=false max-buffers=1 drop=true "
        ),
        Some(VideoIn::PipeWire { .. }) if wlr => format!(
            "appsrc name={PORTAL_SOURCE} is-live=true format=time do-timestamp=true leaky-type=downstream \
               max-buffers=1 ! queue max-size-buffers=1 max-size-bytes=0 max-size-time=0 leaky=downstream \
               {encode}! appsink name=v sync=false max-buffers=1 drop=true "
        ),
        Some(VideoIn::PipeWire { fd, node }) => format!(
            "pipewiresrc name={PORTAL_SOURCE} {} path={node} do-timestamp=true always-copy={} keepalive-time={keepalive} \
               ! {capture_caps} ! queue max-size-buffers=1 max-size-bytes=0 max-size-time=0 leaky=downstream \
               {}{encode}! appsink name=v sync=false max-buffers=1 drop=true ",
            fd.map(|f| format!("fd={f}")).unwrap_or_default(),
            // In memory the portal's buffer is copied and given back at once: held for the keepalive and the
            // encoder, xdg-desktop-portal-wlr (a few buffers) had none left to fill, and the show went on repeating
            // one picture (a PinePhone Pro, after a minute). DMA-BUFs go on zero copy.
            in_memory,
            if vpu_dmabuf {
                ""
            } else if on_converter && vpu {
                TURNED_ON_CONVERTER_BGRX
            } else if on_converter {
                TURNED_ON_CONVERTER
            } else {
                turned_in_memory(in_memory)
            }
        ),
        // The X server's picture, in memory as it comes (x11.rs). Screen pixels are square whatever size in mm the
        // monitor says, which is what ximagesrc's pixel aspect ratio is worked out from.
        Some(VideoIn::X11(g)) => {
            crate::x11::quiet_xlib_errors();
            let square = if gst::ElementFactory::find("capssetter").is_some() {
                "! capssetter caps=\"video/x-raw,pixel-aspect-ratio=1/1\" "
            } else {
                ""
            };
            format!(
                "{}{square}! queue max-size-buffers=1 max-size-bytes=0 max-size-time=0 leaky=downstream \
                 {encode}! appsink name=v sync=false max-buffers=1 drop=true ",
                crate::x11::ximagesrc(g, FPS)
            )
        }
        None => String::new(),
    };
    // A group's sound is also played here, in step (in_step.rs): its branch comes off this tee while it plays.
    let tee = if group {
        format!("! tee name={} ", crate::in_step::TEE)
    } else {
        String::new()
    };
    // PCM: little-endian 16-bit, interleaved, cut into 5 ms frames by `wire` (PROTOCOL.md 4, the iOS app's format).
    let encode = if pcm {
        "! audioconvert ! audio/x-raw,format=S16LE,layout=interleaved,rate=48000,channels=2"
            .to_string()
    } else {
        format!(
            "! opusenc audio-type=restricted-lowdelay frame-size={AUDIO_FRAME_MS} bitrate={AUDIO_BPS} \
             bitrate-type=cbr"
        )
    };
    let capture = named_first(
        &match tone {
            Some(t) => t.source(),
            None => match from {
                Some(sink) => sound_capture_of(sink),
                None => sound_capture(),
            },
        },
        SOUND_ELEMENT,
    );
    let desc = format!(
        "{video} {capture} ! audioconvert ! audioresample ! audio/x-raw,rate=48000,channels=2 {tee}\
           {encode} ! appsink name=a sync=false"
    );
    let p = gst::parse::launch(&desc)
        .map_err(|e| format!("pipeline: {e}"))?
        .downcast::<gst::Pipeline>()
        .map_err(|_| "pipeline: not a pipeline".to_string())?;
    if let Some(t) = tone.filter(|t| t.drift_ppm != 0.0) {
        p.use_clock(Some(&t.clock()));
    }
    if let Some(gate) = tone.and_then(|t| t.gate) {
        let pad = p
            .by_name(SOUND_ELEMENT)
            .and_then(|e| e.static_pad("src"))
            .ok_or("pipeline: the tone has no source pad")?;
        pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            if gate.pass() {
                gst::PadProbeReturn::Ok
            } else {
                // Closed: the session is ending; the tone waits instead of spinning until the pipeline stops.
                std::thread::sleep(std::time::Duration::from_millis(AUDIO_FRAME_MS as u64));
                gst::PadProbeReturn::Drop
            }
        });
    }
    // For the VPU the converter also scales the screen into the stream's box.
    let fit_in = vpu.then_some((width as i32, height as i32));
    turn_with(&p, "turn", "turned", fit_in, v4l2_turner);
    if wlr {
        crate::wlrcopy::start(&p, PORTAL_SOURCE);
    } else {
        nudge_until_picture(&p, crate::screencopy::nudge);
        if portal {
            stream_turned(&p, PORTAL_SOURCE);
        }
    }
    if std::env::var_os("LUCH_STAGE_FPS").is_some() {
        count_stages(&p);
    }
    // A window that is closed ends the show (ximagesrc would repeat its last picture).
    if let Some(VideoIn::X11(crate::x11::Grab {
        what: crate::x11::Grabbed::Window(id),
        ..
    })) = video_in
    {
        crate::x11::watch(*id, &p);
    }
    Ok(p)
}

/// LUCH_STAGE_FPS: pictures a second at each stage of the picture's pipeline (the portal's, after the converter,
/// into and out of the encoder, into the sink), said every 5 s while the pipeline lives. For finding where a show
/// loses its rate.
fn count_stages(p: &gst::Pipeline) {
    use std::sync::atomic::AtomicU32;
    let stages: [(&str, &str, &str); 5] = [
        ("portal", PORTAL_SOURCE, "src"),
        ("converted", "turned", "src"),
        ("into encoder", "venc", "sink"),
        ("encoded", "venc", "src"),
        ("sink", "v", "sink"),
    ];
    let counts: Arc<Vec<(&'static str, AtomicU32)>> = Arc::new(
        stages
            .iter()
            .map(|(n, _, _)| (*n, AtomicU32::new(0)))
            .collect(),
    );
    for (i, (_, el, pad)) in stages.iter().enumerate() {
        let Some(pad) = p.by_name(el).and_then(|e| e.static_pad(pad)) else {
            continue;
        };
        let c = counts.clone();
        pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            c[i].1.fetch_add(1, Ordering::Relaxed);
            gst::PadProbeReturn::Ok
        });
    }
    let weak = p.downgrade();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(5));
        if weak.upgrade().is_none() {
            return;
        }
        let line: Vec<String> = counts
            .iter()
            .map(|(n, c)| format!("{n} {:.1}", c.swap(0, Ordering::Relaxed) as f64 / 5.0))
            .collect();
        eprintln!("[luchd] pictures a second: {}", line.join(", "));
    });
}

/// What pipewiresrc is asked for, and what puts it at the receiver's size after it (`fit`, in memory on the GPU; the
/// CPU's chain scales on its own). A virtual screen is asked at the receiver's size first, then at any: KWin's
/// virtual output (a restored one, or one resized mid-show) can be another size, and fixed width and height then
/// agree on nothing ("no more input formats" at the start, not-negotiated mid-show: LUCH-4D..4I, 3V, 40).
fn capture_caps(
    in_memory: bool,
    on_gpu: bool,
    virtual_source: bool,
    width: u32,
    height: u32,
) -> (String, String) {
    // KWin leaves the pixel aspect ratio open (1/2147483647 once fixated): the bars cannot be worked out from that.
    // Screen pixels are square.
    let kind = if in_memory {
        "video/x-raw,pixel-aspect-ratio=1/1"
    } else {
        "video/x-raw(memory:DMABuf)"
    };
    let caps = if virtual_source {
        format!("{kind},width={width},height={height};{kind}")
    } else {
        kind.to_string()
    };
    let fit = if in_memory && on_gpu {
        let scaler = if gst::ElementFactory::find("videoconvertscale").is_some() {
            "videoconvertscale n-threads=4"
        } else {
            "videoscale"
        };
        format!("! {scaler} add-borders=true ! video/x-raw,width={width},height={height},pixel-aspect-ratio=1/1 ")
    } else {
        String::new()
    };
    (caps, fit)
}

/// What vapostproc hands the VA-API encoder: NV12 DMA-BUFs of `drm` at the picture's size, converted with BT.709
/// (what enc.c writes into the stream's VUI) whatever the size: GStreamer would otherwise pick the matrix by height,
/// BT.601 up to 576 lines and BT.2020 from 2160.
fn va_caps(drm: &str, width: u32, height: u32) -> String {
    format!(
        "video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format={drm},width={width},height={height},\
         colorimetry=bt709"
    )
}

/// The CPU's part of the picture's pipeline: scaled to `size` (with bars) and converted to I420 with the BT.709
/// matrix (limited range, what `start.video.color` says; x264enc writes it into the VUI), then encoded by GStreamer's
/// encoder, or handed as it is to FFmpeg's in `wire`.
fn cpu_chain(size: Size, pic: Picture) -> String {
    if pic.encoding == Encoding::Gst(crate::hantro::ELEMENT) {
        // Scaled with bars into the stream's BGRx by the processor (no converter to do it), the VPU converts.
        let (width, height) = (size.width, size.height);
        let scale = if gst::ElementFactory::find("videoconvertscale").is_some() {
            "videoconvertscale n-threads=4 add-borders=true"
        } else {
            "videoscale add-borders=true ! videoconvert n-threads=4"
        };
        return format!(
            "! {scale} ! video/x-raw,format=BGRx,width={width},height={height},pixel-aspect-ratio=1/1 {}",
            vpu_encoder(pic)
        );
    }
    let convert = cpu_convert(size);
    match pic.encoding {
        Encoding::Gst(e) => format!("{convert}{}", gst_encoder(e, pic)),
        _ => convert,
    }
}

/// `pic` the size of a whole stream `b`'s box, its shape kept: the largest even size within it.
fn fitted((w, h): (i32, i32), (bw, bh): (i32, i32)) -> (i32, i32) {
    if w <= 0 || h <= 0 {
        return (bw, bh);
    }
    let even = |v: i64| ((v / 2) * 2).max(2) as i32;
    if w as i64 * bh as i64 > h as i64 * bw as i64 {
        (bw / 2 * 2, even(h as i64 * bw as i64 / w as i64))
    } else {
        (even(w as i64 * bh as i64 / h as i64), bh / 2 * 2)
    }
}

/// H.264 on the VPU (luch-hantro-enc, hantro.rs) after BGRx of any size up to the stream's: placed in its middle
/// with black bars at `pic.size`, at the show's rate, keyframes when asked as x264enc's.
fn vpu_encoder(pic: Picture) -> String {
    let pace = if pic.steady {
        format!("! videorate drop-only=true max-rate={} ", pic.fps)
    } else {
        String::new()
    };
    format!(
        "{pace}! {} name=venc width={} height={} bitrate={} ! video/x-h264,stream-format=byte-stream,alignment=au ",
        crate::hantro::ELEMENT,
        pic.size.width,
        pic.size.height,
        pic.kbps
    )
}

/// cpu_chain's scaling and conversion: what comes out is the stream's I420 at `size` whatever went in.
fn cpu_convert(size: Size) -> String {
    let (width, height) = (size.width, size.height);
    if gst::ElementFactory::find("videoconvertscale").is_some() {
        format!(
            "! videoconvertscale n-threads=4 add-borders=true \
             ! video/x-raw,format=I420,width={width},height={height},pixel-aspect-ratio=1/1,colorimetry=bt709 "
        )
    } else {
        format!(
            "! videoscale add-borders=true ! video/x-raw,width={width},height={height},pixel-aspect-ratio=1/1 \
             ! videoconvert n-threads=4 ! video/x-raw,format=I420,colorimetry=bt709 "
        )
    }
}

/// GStreamer's software H.264 encoder `e` (x264enc, openh264enc) as Luch encodes: no B-frames, no lookahead, a
/// keyframe only when asked for (force-key-unit from `wire`) with its SPS and PPS, a one-frame VBV, Annex B access
/// units. A sink's steady pace is kept before it (videorate): an encoded frame cannot be dropped after it.
fn gst_encoder(e: &str, pic: Picture) -> String {
    let pace = if pic.steady {
        format!("! videorate drop-only=true max-rate={} ", pic.fps)
    } else {
        String::new()
    };
    let enc = match e {
        "openh264enc" => format!(
            "openh264enc name=venc usage-type=screen complexity=low rate-control=bitrate bitrate={} \
             gop-size=32767 enable-frame-skip=false",
            pic.kbps * 1000
        ),
        _ => format!(
            "x264enc name=venc tune=zerolatency speed-preset=ultrafast bframes=0 key-int-max=32767 \
             bitrate={} vbv-buf-capacity={} byte-stream=true option-string=\"repeat-headers=1:scenecut=0\"",
            pic.kbps,
            pic.vbv_ms()
        ),
    };
    let profile = match pic.profile {
        Some("constrained_baseline") => ",profile=constrained-baseline",
        Some("main") => ",profile=main",
        Some("high") => ",profile=high",
        _ => "",
    };
    format!("{pace}! {enc} ! video/x-h264,stream-format=byte-stream,alignment=au{profile} ")
}

/// The NV12 modifiers tried when vapostproc's caps list none: Intel Y-tiled, AMD DCC, AMD 64KB tiled, linear. Linear
/// is a bare "NV12": GStreamer writes a drm-format without a modifier when it is linear, and does not read "NV12:0x0".
const FALLBACK_DRM_FORMATS: [&str; 4] = [
    "NV12:0x0100000000000009",
    "NV12:0x0200000010401b04",
    "NV12:0x0200000000082305",
    "NV12",
];

/// A drm-format as GStreamer spells it: linear ("NV12:0x0", "NV12:0x0000000000000000") as the bare fourcc. Caps
/// compare drm-formats as strings, so another spelling of linear never links (GlitchTip 149-193).
fn drm_format_spelled(f: &str) -> String {
    match f.split_once(':') {
        Some((fourcc, m))
            if m.strip_prefix("0x")
                .or(m.strip_prefix("0X"))
                .is_some_and(|h| u64::from_str_radix(h, 16) == Ok(0)) =>
        {
            fourcc.to_string()
        }
        _ => f.to_string(),
    }
}

/// The NV12 `drm-format`s of a DMA_DRM caps (vapostproc's src template, probed from the driver): the VA-API encoder
/// imports NV12 only. A plain "NV12" is linear, and stays so spelled.
fn nv12_drm_formats(caps: &gst::Caps) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for s in caps.iter() {
        if s.get::<&str>("format").ok() != Some("DMA_DRM") {
            continue;
        }
        let one = s.get::<String>("drm-format").ok().map(|f| vec![f]);
        let all = one.or_else(|| {
            s.get::<gst::List>("drm-format")
                .ok()
                .map(|l| l.iter().filter_map(|x| x.get::<String>().ok()).collect())
        });
        for f in all.unwrap_or_default() {
            let f = drm_format_spelled(&f);
            if (f == "NV12" || f.starts_with("NV12:")) && !v.contains(&f) {
                v.push(f);
            }
        }
    }
    v
}

/// The NV12 drm-formats vapostproc puts out on this GPU, as its driver says once opened: the registry's template can
/// be from another driver or GPU than the one here now, and a modifier from it that the driver cannot produce fails
/// the link ("could not link vapostproc1 to v", LUCH-16). The template when the element does not open.
fn vapostproc_nv12_formats() -> Vec<String> {
    let template = || {
        gst::ElementFactory::find("vapostproc")
            .and_then(|f| {
                f.static_pad_templates()
                    .into_iter()
                    .find(|t| t.name_template() == "src")
            })
            .map(|t| nv12_drm_formats(&t.caps()))
            .unwrap_or_default()
    };
    let Ok(e) = gst::ElementFactory::make("vapostproc").build() else {
        return template();
    };
    let opened = e.set_state(gst::State::Ready).is_ok();
    let live = e
        .static_pad("src")
        .filter(|_| opened)
        .map(|p| nv12_drm_formats(&p.query_caps(None)))
        .unwrap_or_default();
    let _ = e.set_state(gst::State::Null);
    if live.is_empty() {
        template()
    } else {
        live
    }
}

/// Whether a capture that failed may work with the portal's frames in memory: the compositor's DMA-BUF and
/// pipewiresrc agreed on no format ("unhandled format": a modifier one side does not know, LUCH-15; "no more input
/// formats": PipeWire found none both sides take, LUCH-2N), or caps did not negotiate, or the VPU could not take the
/// DMA-BUFs. Not a missing element or a stream that went away.
fn memory_may_help(e: &str) -> bool {
    [
        "unhandled format",
        "no more input formats",
        "not-negotiated",
        "not negotiated",
        "could not link",
        crate::hantro::NO_SUCH_DMABUF,
    ]
    .iter()
    .any(|k| e.contains(k))
}

/// Builds the capture, `prepare`s it and plays it until its first picture: zero copy first (unless
/// `portal_in_memory`), then, when the DMA-BUF path cannot agree on a format, with the frames in memory. A pipeline
/// without the portal's video (the fast mode's sound) is only played.
/// `in_memory`: only with the frames in memory (a show whose DMA-BUF capture stopped working). Returns also whether
/// the frames come in memory.
#[allow(clippy::too_many_arguments)]
fn play_capture<R>(
    video_in: Option<&VideoIn>,
    size: Size,
    virtual_source: bool,
    group: bool,
    sound: SoundIn,
    pic: Picture,
    in_memory: bool,
    prepare: impl Fn(&gst::Pipeline) -> R,
) -> Result<(gst::Pipeline, R, bool), String> {
    let steady = pic.steady;
    // The X server's picture is in memory.
    let x11 = matches!(video_in, Some(VideoIn::X11(_)));
    // DMA-BUFs first for the GPU's encoder and for the VPU's (into its converter).
    let zero_copy = match pic.encoding {
        Encoding::Va => true,
        Encoding::Gst(e) => e == crate::hantro::ELEMENT && vpu_dmabuf(),
        _ => false,
    };
    let first = in_memory || x11 || portal_in_memory() || !zero_copy;
    let ways: &[bool] = match (video_in.is_some(), first) {
        (true, false) => &[false, true],
        _ => &[first],
    };
    let mut last = String::new();
    // A wlroots capture that failed is tried again the same way, with the portal's stream (wlrcopy::usable is false
    // from then on).
    let mut ways: Vec<bool> = ways.to_vec();
    let mut i = 0;
    while let Some(&in_memory) = ways.get(i) {
        i += 1;
        let tried = pipeline(
            video_in,
            size,
            virtual_source,
            group,
            in_memory,
            sound,
            steady,
            pic,
        )
        .and_then(|p| {
            // Its sinks connected before it plays: nothing queues up ahead of the receivers.
            let r = prepare(&p);
            first_picture(&p, video_in.is_some(), !sound.alone).map(|_| (p, r))
        });
        match tried {
            Ok((p, r)) => {
                if in_memory && !first {
                    eprintln!("[luchd] capture: the DMA-BUF path failed ({last}); the frames come in memory");
                }
                return Ok((p, r, in_memory));
            }
            Err(e) if e.contains(crate::wlrcopy::FAILED) && !crate::wlrcopy::usable() => {
                ways.insert(i, in_memory);
                last = e;
            }
            Err(e) if memory_may_help(&e) => last = e,
            Err(e) => return Err(e),
        }
    }
    // Neither way agreed with the portal's stream: a kept choice (a restored virtual output) is forgotten, so the
    // next show asks with the dialog and gets a fresh stream instead of failing the same way at once.
    // Only a portal's stream (it comes with its fd): niri's own output keeps no choice.
    if video_in.is_some_and(VideoIn::portals) && forgets_choice(&last) {
        if let Ok(dir) = crate::config_dir() {
            forget_restore_tokens(&dir);
        }
        return Err(format_failure_words(&last));
    }
    Err(last)
}

/// Whether a capture that would not start is one the portal's kept choice may be behind: pipewiresrc and the
/// compositor's stream agreed on no format, not an encoder's refusal (vapostproc's not-negotiated, a link) that the
/// ladder steps past in the same session.
fn forgets_choice(e: &str) -> bool {
    (e.contains("no more input formats") || e.contains("unhandled format"))
        && !crate::ladder::portal_refused(e)
}

/// The portal's kept choices (`portal`'s restore tokens) in `dir`, removed.
fn forget_restore_tokens(dir: &std::path::Path) {
    // The plain ScreenCast's (portal) and the RemoteDesktop's that carries the receiver's input (input::portal).
    for f in [
        "restore-token",
        "restore-token-virtual",
        "restore-token-window",
        "restore-token-remote",
        "restore-token-remote-virtual",
        "restore-token-remote-window",
    ] {
        let _ = std::fs::remove_file(dir.join(f));
    }
}

/// A format failure in words for the person, with the pipeline's own after it for the report.
fn format_failure_words(e: &str) -> String {
    if forgets_choice(e) {
        format!("{FORMAT_REFUSED} ({e})")
    } else {
        e.to_string()
    }
}

/// What a show does about an error on its pipeline's bus.
#[derive(Debug, PartialEq)]
enum OnError {
    /// The show ends, for this reason.
    Ends(String),
    /// The sound's capture failed (pipewire-pulse restarted, the sink it recorded went away): the sound is started
    /// again, or the picture goes on without it.
    Sound,
}

/// The name of the element that records the sound in a show's pipeline.
const SOUND_ELEMENT: &str = "luch_sound";

/// `err` from a show's pipeline: one of its sound's capture leaves the picture alone (LUCH-3I); any other ends the
/// show.
fn on_error(err: &gst::message::Error) -> OnError {
    if err.src().is_some_and(|s| s.name() == SOUND_ELEMENT) {
        OnError::Sound
    } else {
        OnError::Ends(pipeline_error(err))
    }
}

/// The sound's capture of a playing show started again (a new connection to the sound server); false when it
/// does not start, which leaves it stopped.
fn restart_sound(p: &gst::Pipeline) -> bool {
    let Some(snd) = p.by_name(SOUND_ELEMENT) else {
        return false;
    };
    let _ = snd.set_state(gst::State::Null);
    snd.sync_state_with_parent().is_ok() || {
        let _ = snd.set_state(gst::State::Null);
        false
    }
}

/// `desc`'s first element given `name` (a description that starts with an element and its properties).
fn named_first(desc: &str, name: &str) -> String {
    match desc.split_once(' ') {
        Some((element, rest)) => format!("{element} name={name} {rest}"),
        None => format!("{desc} name={name}"),
    }
}

/// A capture pipeline's error in words: pipewiresrc's "target not found" is the portal's stream gone (LUCH-19).
fn pipeline_error(err: &gst::message::Error) -> String {
    let e = err.error().to_string();
    if e.contains("target not found") {
        format!("{SCREEN_GONE}: show again")
    } else if e == crate::x11::WINDOW_GONE {
        e
    } else {
        format!("pipeline: {} ({:?})", err.error(), err.debug())
    }
}

/// Plays `p` and, with video, waits up to 3 s for its first picture or its first error. Nothing in 3 s is no error:
/// a compositor may send nothing until the screen changes. In a show with a `picture` (in `p`, or luch-kms's beside
/// it), a sound capture that cannot start (no sound server, or one without any output to record: a desktop without
/// sound, a VM) leaves the picture alone, as one that fails mid-show does (LUCH-3I): silence takes the sound's place,
/// so the sound's branch has something to play.
fn first_picture(p: &gst::Pipeline, video: bool, picture: bool) -> Result<(), String> {
    let error = |m: &gst::Message| match m.view() {
        gst::MessageView::Error(err) => Some(pipeline_error(err)),
        _ => None,
    };
    let sound_failed = |m: &gst::Message| matches!(m.view(), gst::MessageView::Error(err) if on_error(err) == OnError::Sound);
    let seen = Arc::new(AtomicBool::new(false));
    if video {
        if let Some(pad) = p.by_name("v").and_then(|v| v.static_pad("sink")) {
            let seen = seen.clone();
            pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                seen.store(true, Ordering::Relaxed);
                gst::PadProbeReturn::Remove
            });
        }
    }
    keep_sound_open(p);
    let bus = p.bus().ok_or("pipeline: no bus")?;
    let mut sound_let_go = false;
    let mut let_sound_go = |m: &gst::Message| -> bool {
        if !picture || sound_let_go || !sound_failed(m) {
            return false;
        }
        sound_let_go = true;
        if !silence_for_sound(p, false) {
            return false;
        }
        eprintln!(
            "[luchd] the sound's capture did not start ({}): the picture goes on, with silence for its sound",
            error(m).unwrap_or_default()
        );
        true
    };
    loop {
        match p.set_state(gst::State::Playing) {
            Ok(_) => break,
            Err(e) => {
                let m = bus.timed_pop_filtered(
                    gst::ClockTime::from_mseconds(500),
                    &[gst::MessageType::Error],
                );
                if m.as_ref().is_some_and(&mut let_sound_go) {
                    // Started again from the start, with the silence in place.
                    let _ = p.set_state(gst::State::Null);
                    continue;
                }
                let _ = p.set_state(gst::State::Null);
                return Err(m
                    .and_then(|m| error(&m))
                    .unwrap_or_else(|| format!("pipeline: {e}")));
            }
        }
    }
    if !video {
        return Ok(());
    }
    let until = std::time::Instant::now() + Duration::from_secs(3);
    while !seen.load(Ordering::Relaxed) && std::time::Instant::now() < until {
        if let Some(m) = bus.timed_pop_filtered(
            gst::ClockTime::from_mseconds(50),
            &[gst::MessageType::Error],
        ) {
            if let_sound_go(&m) {
                // A failure in the middle of the start may have left the pipeline short of playing: started again.
                let _ = p.set_state(gst::State::Null);
                let _ = p.set_state(gst::State::Playing);
                continue;
            }
            let _ = p.set_state(gst::State::Null);
            return Err(error(&m).unwrap_or_else(|| "pipeline: error".into()));
        }
    }
    Ok(())
}

/// The sound's capture of `p` replaced by live silence of its own, linked where it was: the rest of the sound's branch
/// then plays as before. While the show starts (`playing` false) `p` is left stopped (NULL), to be played again from
/// the start; in a playing show the silence joins it where its running time is, and the picture goes on untouched.
/// False when it cannot be.
fn silence_for_sound(p: &gst::Pipeline, playing: bool) -> bool {
    use gst::prelude::*;
    let Some(old) = p.by_name(SOUND_ELEMENT) else {
        return false;
    };
    let Some((src, peer)) = old
        .static_pad("src")
        .and_then(|src| src.peer().map(|peer| (src, peer)))
    else {
        return false;
    };
    let Ok(silence) = gst::ElementFactory::make("audiotestsrc")
        .name(SOUND_ELEMENT)
        .property_from_str("wave", "silence")
        .property("is-live", true)
        .property("samplesperbuffer", 240i32)
        .build()
    else {
        return false;
    };
    if playing {
        // Its first frame at the pipeline's running time now, as the picture's are, not at 0 (long past).
        let now = p.current_running_time().map_or(0, |t| t.nseconds());
        silence.set_property("timestamp-offset", i64::try_from(now).unwrap_or(0));
        old.set_locked_state(true);
        let _ = old.set_state(gst::State::Null);
    } else {
        // Stopped as a whole first: nothing of the silence plays before the start again from the start (the
        // callers'), whose running time it shares with the picture.
        let _ = p.set_state(gst::State::Null);
    }
    let _ = src.unlink(&peer);
    if p.remove(&old).is_err() || p.add(&silence).is_err() {
        return false;
    }
    // Its own end kept from the branch too, as the capture's was.
    keep_sound_open(p);
    silence
        .static_pad("src")
        .is_some_and(|s| s.link(&peer).is_ok())
        && (!playing || silence.sync_state_with_parent().is_ok())
}

/// Whether the sound's capture of `p` ever handed out sound since `p` started: one that never did cannot record here
/// (a sound server without any output to record: a desktop without sound, a VM), and one that did has stopped (a
/// restart of pipewire-pulse, its sink gone). True where `p` has no sound to tell by.
fn sound_came(p: &gst::Pipeline) -> bool {
    // Its sink keeps the last sound it had (basesink's last-sample, on by default) until it stops.
    p.by_name("a")
        .filter(|a| {
            a.find_property("last-sample").is_some() && a.property::<bool>("enable-last-sample")
        })
        .is_none_or(|a| a.property::<Option<gst::Sample>>("last-sample").is_some())
}

/// A live sound capture of `p` never ends by itself: the end of its stream follows only its error (basesrc's flow
/// error), whose silence (silence_for_sound) goes on in the same branch. Kept from the branch, that end would leave
/// its sink ended for good, and end a luch-kms show, whose only sink it is. A sound that is not live (a test tone)
/// ends as it does.
fn keep_sound_open(p: &gst::Pipeline) {
    let Some(snd) = p.by_name(SOUND_ELEMENT) else {
        return;
    };
    // pulsesrc and pipewiresrc are live by their base class, with no `is-live` of their own.
    use gstreamer_base::prelude::BaseSrcExt;
    if !snd
        .downcast_ref::<gstreamer_base::BaseSrc>()
        .is_some_and(|s| s.is_live())
    {
        return;
    }
    if let Some(pad) = snd.static_pad("src") {
        pad.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, |_, info| {
            match info.event() {
                Some(e) if e.type_() == gst::EventType::Eos => gst::PadProbeReturn::Drop,
                _ => gst::PadProbeReturn::Ok,
            }
        });
    }
}

/// Whether `err` is from the sound's capture `p` has now, not one replaced already (its stream's own error, posted
/// after the first).
fn sound_is_now(p: &gst::Pipeline, err: &gst::message::Error) -> bool {
    match (err.src(), p.by_name(SOUND_ELEMENT)) {
        (Some(s), Some(now)) => s == now.upcast_ref::<gst::Object>(),
        _ => false,
    }
}

/// `{"A","B"}`: a caps list of drm-formats for the pipeline's description.
fn drm_caps_list(formats: Vec<String>) -> String {
    let quoted: Vec<String> = formats.iter().map(|f| format!("\"{f}\"")).collect();
    format!("{{{}}}", quoted.join(","))
}

/// `pts` of a buffer of `sample` as running time, by the sample's segment: an encoder's segment need not start at
/// its pts' zero (x264enc's after a still screen ran 26 s behind the pipeline's running time: the picture went that
/// far behind the sound, and its latency read as 6553.5 ms). Without a time segment, `pts` as it is.
fn running_time(sample: &gst::Sample, pts: Option<gst::ClockTime>) -> Option<gst::ClockTime> {
    let seg = sample
        .segment()
        .and_then(|s| s.downcast_ref::<gst::ClockTime>().cloned());
    match (seg, pts) {
        (Some(seg), Some(pts)) => seg.to_running_time(pts).or(Some(pts)),
        _ => pts,
    }
}

/// Microseconds of pipeline running time for `pts`, and capture->now latency in 0.1 ms.
fn timing(sink: &gst_app::AppSink, pts: Option<gst::ClockTime>) -> (u64, u16) {
    // GstVideoEncoder shifts output PTS by 1000 h so DTS can't go negative; undo it so video and
    // audio share the pipeline running-time base again.
    const ENC_OFFSET: gst::ClockTime = gst::ClockTime::from_seconds(1000 * 3600);
    let pts = pts.unwrap_or(gst::ClockTime::ZERO);
    let pts = if pts >= ENC_OFFSET {
        pts - ENC_OFFSET
    } else {
        pts
    };
    let now = sink.current_running_time().unwrap_or(pts);
    let lat = now.saturating_sub(pts).useconds() / 100;
    (pts.useconds(), lat.min(u16::MAX as u64) as u16)
}

/// A picture for the encoder of `wire`: made and taken at once, one at a time, so the mapped frame stays unboxed.
#[allow(clippy::large_enum_variant)]
enum Frame {
    Dmabuf(crate::enc::Nv12Dmabuf),
    Memory(gstreamer_video::VideoFrame<gstreamer_video::video_frame::Readable>),
}

/// An I420 sample in memory, mapped for reading.
fn i420_of(
    sample: &gst::Sample,
) -> Result<gstreamer_video::VideoFrame<gstreamer_video::video_frame::Readable>, String> {
    let buf = sample.buffer_owned().ok_or("no buffer")?;
    let info = sample
        .caps()
        .and_then(|c| gstreamer_video::VideoInfo::from_caps(c).ok())
        .ok_or("no video caps")?;
    if info.format() != gstreamer_video::VideoFormat::I420 {
        return Err(format!("expected I420, got {:?}", info.format()));
    }
    gstreamer_video::VideoFrame::from_buffer_readable(buf, &info)
        .map_err(|_| "cannot map the picture".to_string())
}

/// fd, modifier, plane offsets and pitches of an NV12 DMA-BUF sample.
fn dmabuf_of(sample: &gst::Sample) -> Result<crate::enc::Nv12Dmabuf, String> {
    let buf = sample.buffer().ok_or("no buffer")?;
    let caps = sample.caps().ok_or("no caps")?;
    let drm = caps
        .structure(0)
        .and_then(|s| s.get::<String>("drm-format").ok())
        .ok_or("no drm-format")?;
    let (fourcc, modifier) = drm.split_once(':').unwrap_or((&drm, "0x0"));
    if fourcc != "NV12" {
        return Err(format!("expected NV12, got {drm}"));
    }
    let modifier =
        u64::from_str_radix(modifier.trim_start_matches("0x"), 16).map_err(|e| e.to_string())?;
    if buf.n_memory() != 1 {
        return Err(format!("{} memories, expected 1", buf.n_memory()));
    }
    let mem = buf.peek_memory(0);
    let dmabuf = mem
        .downcast_memory_ref::<gstreamer_allocators::DmaBufMemory>()
        .ok_or("not a DMA-BUF")?;
    let meta = buf
        .meta::<gstreamer_video::VideoMeta>()
        .ok_or("no video meta")?;
    let (off, stride) = (meta.offset(), meta.stride());
    Ok(crate::enc::Nv12Dmabuf {
        fd: dmabuf.fd(),
        modifier,
        offsets: [off[0] as u32, off[1] as u32],
        pitches: [stride[0] as u32, stride[1] as u32],
    })
}

pub(crate) fn render_node() -> String {
    let mut nodes: Vec<_> = std::fs::read_dir("/dev/dri")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path().to_string_lossy().into_owned())
        .filter(|p| p.contains("renderD"))
        .collect();
    nodes.sort();
    nodes
        .into_iter()
        .next()
        .unwrap_or_else(|| "/dev/dri/renderD128".into())
}

/// Whether the encoder breaks now for LUCH_ENCODER=fail-after:N (ladder::fail_after), counting a picture out of it
/// in `out` each time it does not.
fn broken_on_purpose(out: &AtomicU64, started: &Start) -> bool {
    let Some(n) = started.fail_after else {
        return false;
    };
    out.fetch_add(1, Ordering::Relaxed) >= n
}

/// The portal's pipewiresrc in a capture pipeline.
const PORTAL_SOURCE: &str = "pw";

/// How long a show waits for the portal's first picture before it asks the compositor for one (screencopy.rs), how
/// often it asks again while none comes, and how many times.
const NUDGE_AFTER: Duration = Duration::from_secs(1);
const NUDGE_EVERY: Duration = Duration::from_secs(3);
const NUDGES: u32 = 10;

/// While the portal's source in `p` has sent no picture for NUDGE_AFTER of playing, `nudge` (a capture of our own on
/// a wlroots compositor, thrown away) every NUDGE_EVERY, NUDGES times at most: xdg-desktop-portal-wlr sends a picture
/// only when the screen changes, and another client's capture makes it send one. `nudge` saying there is nothing to
/// ask (no wlr-screencopy: GNOME, KDE) or failing ends it. The picture's path is not touched.
fn nudge_until_picture(p: &gst::Pipeline, nudge: fn() -> Result<bool, String>) {
    let Some(pad) = p.by_name(PORTAL_SOURCE).and_then(|s| s.static_pad("src")) else {
        return;
    };
    let came = Arc::new(AtomicBool::new(false));
    {
        let came = came.clone();
        pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            came.store(true, Ordering::Release);
            gst::PadProbeReturn::Remove
        });
    }
    let pipeline = p.downgrade();
    let spawned = std::thread::Builder::new()
        .name("luchd-nudge".into())
        .spawn(move || {
            let born = std::time::Instant::now();
            let mut playing: Option<std::time::Instant> = None;
            let mut asked = 0u32;
            loop {
                std::thread::sleep(Duration::from_millis(50));
                if came.load(Ordering::Acquire) {
                    if let (Some(t), true) = (playing, asked > 0) {
                        eprintln!(
                            "[luchd] the screen's first picture {} ms after the show began, asked of the compositor {asked} times",
                            t.elapsed().as_millis()
                        );
                    }
                    return;
                }
                let Some(p) = pipeline.upgrade() else { return };
                // Asked to play: a sink waits for its first picture to get there, and none comes.
                let is_playing = p.current_state() == gst::State::Playing
                    || p.pending_state() == gst::State::Playing;
                drop(p);
                let Some(t) = playing.or_else(|| is_playing.then(std::time::Instant::now)) else {
                    if born.elapsed() > Duration::from_secs(30) {
                        return;
                    }
                    continue;
                };
                playing = Some(t);
                if asked >= NUDGES {
                    return;
                }
                if t.elapsed() < NUDGE_AFTER + NUDGE_EVERY * asked {
                    continue;
                }
                asked += 1;
                match nudge() {
                    Ok(true) if asked == 1 => eprintln!(
                        "[luchd] the screen sends no picture yet (a still screen): asked the compositor for one"
                    ),
                    Ok(true) => {}
                    Ok(false) => return,
                    Err(e) => {
                        eprintln!("[luchd] could not ask the compositor for the screen's picture: {e}");
                        return;
                    }
                }
            }
        });
    if let Err(e) = spawned {
        eprintln!("[luchd] still screen nudge: {e}");
    }
}

/// How long a show waits for the screen's first picture before black goes in its place (keep_black_until_picture).
const STILL_WAIT: Duration = Duration::from_secs(1);
/// How often the black keyframe goes while the screen sends nothing.
const STILL_EVERY: Duration = Duration::from_millis(250);

/// One black keyframe at the stream's size, encoded by `pic`'s GStreamer encoder as the show's (its own little
/// pipeline: nothing of the show's is touched): Y 16, U and V 128, with its parameter sets.
fn black_keyframe(pic: Picture) -> Result<Vec<u8>, String> {
    let Encoding::Gst(e) = pic.encoding else {
        return Err("not GStreamer's encoder".into());
    };
    let (w, h) = (pic.size.width, pic.size.height);
    let desc = format!(
        "videotestsrc num-buffers=1 pattern=black ! video/x-raw,width={w},height={h},pixel-aspect-ratio=1/1,\
         framerate={}/1 {}{}! appsink name=k sync=false",
        pic.fps.max(1),
        // The VPU's own chain for it (cpu_chain), else the CPU's encoder after the I420 it takes.
        if e == crate::hantro::ELEMENT {
            let _ = crate::hantro::register();
            cpu_chain(pic.size, pic)
        } else {
            cpu_convert(pic.size)
        },
        if e == crate::hantro::ELEMENT {
            String::new()
        } else {
            gst_encoder(e, pic)
        }
    );
    let p = gst::parse::launch(&desc)
        .map_err(|e| e.to_string())?
        .downcast::<gst::Pipeline>()
        .map_err(|_| "not a pipeline".to_string())?;
    let k = p
        .by_name("k")
        .and_then(|k| k.downcast::<gst_app::AppSink>().ok())
        .ok_or("no appsink")?;
    p.set_state(gst::State::Playing)
        .map_err(|e| e.to_string())?;
    let got = k
        .try_pull_sample(gst::ClockTime::from_seconds(5))
        .and_then(|s| {
            s.buffer()
                .and_then(|b| b.map_readable().ok().map(|m| m.to_vec()))
        });
    let _ = p.set_state(gst::State::Null);
    got.ok_or_else(|| "no black keyframe".into())
}

/// Between keep_black_until_picture and the screen's pictures: the black goes only before the first of them, and
/// the screen's go on after the black's timeline.
#[derive(Default)]
struct Still {
    came: AtomicBool,
    /// Held while a black frame goes, and while the screen's first picture takes over: none goes after it.
    sent: Mutex<bool>,
}

impl Still {
    fn black(&self, send: impl FnOnce()) {
        let mut sent = self.sent.lock().unwrap();
        if !self.came.load(Ordering::Acquire) {
            send();
            *sent = true;
        }
    }

    /// The screen's picture is here. The first after black: the screen's pts are put after the black's (go_on).
    /// pipewiresrc's run behind the pipeline's running time by as long as the screen sent nothing, so they would go
    /// back in time by all of it and the receiver would drop every picture until they caught up.
    fn screen_came(&self, video: &Tx, audio: &Tx) {
        if self.came.load(Ordering::Acquire) {
            return;
        }
        let sent = self.sent.lock().unwrap();
        if !self.came.swap(true, Ordering::AcqRel) && *sent {
            go_on(video, audio);
        }
    }
}

/// A still screen's first picture can be a long time coming: xdg-desktop-portal-wlr (Phosh, Sway) sends one only when
/// something on the screen changes (55 s on a PinePhone Pro), and a receiver closes a show without pictures (Cast:
/// screen_closed; DLNA: a stream with nothing in it). After STILL_WAIT without one, a black keyframe of the show's own
/// encoder goes every STILL_EVERY, its timestamp the show's running time, until the screen's first picture
/// (`screen_came`): the screen's path, the sound's and the encoder are not touched.
fn keep_black_until_picture(
    vsink: &gst_app::AppSink,
    video: Arc<Tx>,
    still: Arc<Still>,
    pic: Picture,
    need_head: Arc<AtomicBool>,
) {
    let sink = vsink.downgrade();
    let spawned = std::thread::Builder::new()
        .name("luchd-still".into())
        .spawn(move || {
            let t0 = std::time::Instant::now();
            let mut black: Option<Vec<u8>> = None;
            let mut told = false;
            loop {
                std::thread::sleep(STILL_EVERY);
                if still.came.load(Ordering::Acquire) {
                    if told {
                        eprintln!(
                            "[luchd] the screen's first picture after {} ms (black until then)",
                            t0.elapsed().as_millis()
                        );
                    }
                    return;
                }
                let Some(s) = sink.upgrade() else { return };
                if s.current_state() == gst::State::Null || t0.elapsed() < STILL_WAIT {
                    continue;
                }
                if black.is_none() {
                    match black_keyframe(pic) {
                        Ok(k) => black = Some(k),
                        Err(e) => {
                            eprintln!("[luchd] no black picture for a still screen: {e}");
                            return;
                        }
                    }
                }
                if !told {
                    told = true;
                    eprintln!("[luchd] the screen sends no picture yet (a still screen): black in its place");
                }
                let pts = s.current_running_time().unwrap_or(gst::ClockTime::ZERO);
                need_head.store(true, Ordering::Relaxed);
                if let Some(k) = &black {
                    still.black(|| video.send_frame(k, F_IDR, pts.useconds(), 0));
                }
            }
        });
    if let Err(e) = spawned {
        eprintln!("[luchd] still screen keeper: {e}");
    }
}

/// Hooks the appsinks to the senders; returns the "resend OpusHead" flag (set on every video IDR).
/// `idr` takes every keyframe request of the session; the encoder asks it once per frame.
/// Without a "v" sink only audio is wired.
#[allow(clippy::too_many_arguments)]
fn wire(
    p: &gst::Pipeline,
    video: Arc<Tx>,
    audio: Arc<Tx>,
    idr: Arc<IdrGate>,
    pic: Picture,
    pcm: bool,
    started: Arc<Start>,
) -> Arc<AtomicBool> {
    let (size, codec) = (pic.size, pic.codec);
    let need_head = Arc::new(AtomicBool::new(true));
    let encoder: Arc<Mutex<Option<crate::enc::Encoder>>> = Arc::default();
    let warned = AtomicBool::new(false);
    let dbg = Mutex::new((0f64, 0f64, 0u32));
    // A sink's pictures at its mode's rate whatever the screen's (the portal may hand out 144 a second).
    let pacer = pic.steady.then(|| Mutex::new(Pacer::new(pic.fps)));
    let t0 = std::time::Instant::now();
    let asink = p
        .by_name("a")
        .unwrap()
        .downcast::<gst_app::AppSink>()
        .unwrap();
    let nh_audio = need_head.clone();

    let nh = need_head.clone();
    let vsink = p
        .by_name("v")
        .and_then(|v| v.downcast::<gst_app::AppSink>().ok());
    if let (Some(vsink), Encoding::Gst(_)) = (&vsink, pic.encoding) {
        // Encoded in the pipeline: each access unit as it comes; a keyframe asked of the encoder when the gate lets
        // one through.
        let venc = p.by_name("venc");
        // A picture into the encoder, for the first-frame deadline (ladder::FirstFrame): measured, not assumed, as a
        // portal's stream may send nothing (a minimized window, a still screen).
        if let Some(pad) = venc.as_ref().and_then(|e| e.static_pad("sink")) {
            let started = started.clone();
            pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                started.give();
                gst::PadProbeReturn::Remove
            });
        }
        let still = Arc::new(Still::default());
        keep_black_until_picture(vsink, video.clone(), still.clone(), pic, nh.clone());
        let audio_tx = audio.clone();
        let video = video.clone();
        let idr = idr.clone();
        let started = started.clone();
        let out = AtomicU64::new(0);
        // LUCH_VIDEO_DUMP=FILE: the stream as sent, access unit after access unit (an encoder looked at on its own).
        let dump = std::env::var_os("LUCH_VIDEO_DUMP")
            .and_then(|p| std::fs::File::create(p).ok())
            .map(std::sync::Mutex::new);
        vsink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |s| {
                    let sample = s.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let buf = sample.buffer().ok_or(gst::FlowError::Error)?;
                    still.screen_came(&video, &audio_tx);
                    if broken_on_purpose(&out, &started) {
                        started.failed(crate::ladder::FAILED_ON_PURPOSE);
                        return Ok(gst::FlowSuccess::Ok);
                    }
                    started.sent();
                    if idr.due(std::time::Instant::now()) {
                        if let Some(e) = &venc {
                            e.send_event(
                                gstreamer_video::UpstreamForceKeyUnitEvent::builder()
                                    .all_headers(true)
                                    .build(),
                            );
                        }
                    }
                    let key = !buf.flags().contains(gst::BufferFlags::DELTA_UNIT);
                    if key {
                        nh.store(true, Ordering::Relaxed);
                    }
                    let (pts, lat) = timing(s, running_time(&sample, buf.pts()));
                    let map = buf.map_readable().map_err(|_| gst::FlowError::Error)?;
                    // Started before it goes: what the receiver sees has begun (ladder.rs). Parameter sets alone are
                    // no picture.
                    if key && crate::ladder::has_picture(codec, &map[..]) {
                        started.keyframe(map.len());
                    }
                    if let Some(f) = dump.as_ref() {
                        use std::io::Write;
                        let _ = f.lock().unwrap().write_all(&map);
                    }
                    video.send_frame(&map, if key { F_IDR } else { 0 }, pts, lat);
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
    } else if let Some(vsink) = vsink {
        let on_gpu = pic.encoding == Encoding::Va;
        let sent = AtomicU64::new(0);
        // vapostproc only hands out DMA-BUFs to a peer that understands VideoMeta (plane offsets/strides). Answered on
        // the sink's pad, not with AppSinkCallbacks' propose_allocation: that is GStreamer 1.24's, and the release is
        // built on Ubuntu 22.04's 1.20 (ci.yml's build). A probe that handles the query answers it, as the callback did.
        if let Some(pad) = vsink.static_pad("sink") {
            pad.add_probe(gst::PadProbeType::QUERY_DOWNSTREAM, |_, info| {
                if let Some(gst::QueryViewMut::Allocation(q)) =
                    info.query_mut().map(|q| q.view_mut())
                {
                    q.add_allocation_meta::<gstreamer_video::VideoMeta>(None);
                    return gst::PadProbeReturn::Handled;
                }
                gst::PadProbeReturn::Ok
            });
        }
        vsink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |s| {
                    // Runs on the capture thread: encode and send right here, no queue in between.
                    let sample = s.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    // Before the first keyframe an encoder's failure is a refusal at the start: the show takes the next
                    // rung of its ladder and reports it there (ladder.rs). After it, the show's own.
                    let report = |e: String| {
                        if started.failed(&e) {
                            return;
                        }
                        if !warned.swap(true, Ordering::Relaxed) {
                            eprintln!("[luchd] video: {e}");
                            luch_proto::crash::error("video", &e);
                        }
                    };
                    // On the GPU a DMA-BUF; on the CPU (FFmpeg's encoder) an I420 picture in memory.
                    let frame = match if on_gpu {
                        dmabuf_of(&sample).map(Frame::Dmabuf)
                    } else {
                        i420_of(&sample).map(Frame::Memory)
                    } {
                        Ok(f) => f,
                        Err(e) => {
                            report(e);
                            return Ok(gst::FlowSuccess::Ok);
                        }
                    };
                    let pts_rt = sample.buffer().and_then(|b| b.pts());
                    if let Some(pacer) = &pacer {
                        let now = t0.elapsed().as_micros() as u64;
                        if !pacer.lock().unwrap().take(now, idr.pending()) {
                            return Ok(gst::FlowSuccess::Ok);
                        }
                    }
                    let at_sink = timing(s, pts_rt).1;
                    let mut enc = encoder.lock().unwrap();
                    if enc.is_none() {
                        match crate::enc::Encoder::open(
                            &render_node(),
                            pic.encoding.name(codec),
                            size.width,
                            size.height,
                            pic.fps,
                            pic.kbps,
                            pic.vbv_ms(),
                            pic.profile,
                        ) {
                            Ok(e) => *enc = Some(e),
                            Err(e) => {
                                report(e);
                                return Err(gst::FlowError::Error);
                            }
                        }
                    }
                    let force = idr.due(std::time::Instant::now());
                    let (pts, _) = timing(s, pts_rt);
                    if broken_on_purpose(&sent, &started) {
                        report(crate::ladder::FAILED_ON_PURPOSE.into());
                        return Ok(gst::FlowSuccess::Ok);
                    }
                    started.fed();
                    let out = |bytes: &[u8], idr: bool| {
                        started.sent();
                        if idr {
                            nh.store(true, Ordering::Relaxed); // receiver may have (re)started its audio decoder
                        }
                        let (_, lat) = timing(s, pts_rt); // capture -> encoded, measured after encode
                        if idr && crate::ladder::has_picture(codec, bytes) {
                            started.keyframe(bytes.len());
                        }
                        video.send_frame(bytes, if idr { F_IDR } else { 0 }, pts, lat);
                    };
                    let enc = enc.as_mut().unwrap();
                    let r = match &frame {
                        Frame::Dmabuf(f) => enc.encode(f, pts as i64, force, out),
                        Frame::Memory(f) => {
                            use gstreamer_video::prelude::VideoFrameExt;
                            let planes = [f.plane_data(0), f.plane_data(1), f.plane_data(2)];
                            match planes {
                                [Ok(y), Ok(u), Ok(v)] => enc.encode_yuv(
                                    [y, u, v],
                                    [
                                        f.plane_stride()[0],
                                        f.plane_stride()[1],
                                        f.plane_stride()[2],
                                    ],
                                    pts as i64,
                                    force,
                                    out,
                                ),
                                _ => Err("an I420 picture without its planes".into()),
                            }
                        }
                    };
                    if let Err(e) = r {
                        report(e);
                    }
                    if std::env::var_os("LUCH_PROBE").is_some() {
                        let mut a = dbg.lock().unwrap();
                        a.0 += at_sink as f64 / 10.0;
                        a.1 += timing(s, pts_rt).1 as f64 / 10.0;
                        a.2 += 1;
                        if a.2 == 60 {
                            eprintln!(
                                "[probe] appsink entry {:.1} ms, after encode+send {:.1} ms",
                                a.0 / 60.0,
                                a.1 / 60.0
                            );
                            *a = (0.0, 0.0, 0);
                        }
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
    }
    let frames = Mutex::new(PcmFrames::default());
    let last: Arc<Mutex<Option<(std::time::Instant, u64)>>> = Arc::default();
    // Bumped (under `last`'s lock) each time the capture delivered sound: what ends a stretch of silence.
    let delivered = Arc::new(AtomicU64::new(0));
    // A sound source that is not live (a paced test tone, `Tone::gate`) makes its sound as it is let, never by the
    // wall clock: it has no stall to fill, and a busy machine's slowness is no capture's stop.
    let live = p
        .by_name(SOUND_ELEMENT)
        .filter(|e| e.find_property("is-live").is_some())
        .is_none_or(|e| e.property::<bool>("is-live"));
    if live {
        keep_even(
            asink.downgrade(),
            audio.clone(),
            last.clone(),
            delivered.clone(),
            pcm,
        );
    }
    asink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |s| {
                let sample = s.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let buf = sample.buffer().ok_or(gst::FlowError::Error)?;
                let map = buf.map_readable().map_err(|_| gst::FlowError::Error)?;
                let (pts, lat) = timing(s, running_time(&sample, buf.pts()));
                if pcm {
                    // Raw PCM: no head, frames of 5 ms, one a datagram.
                    let mut last = last.lock().unwrap();
                    for (frame, at) in frames.lock().unwrap().push(&map, pts) {
                        audio.send_frame(&frame, 0, at, lat);
                        *last = Some((std::time::Instant::now(), sound_line(*last, at)));
                        delivered.fetch_add(1, Ordering::Relaxed);
                    }
                    return Ok(gst::FlowSuccess::Ok);
                }
                if nh_audio.swap(false, Ordering::Relaxed) {
                    // With the sound's latency: on a new pipeline it is the first packet, whose capture places the
                    // new timeline (go_on).
                    audio.send_frame(&opus_head(), F_CONFIG, pts, lat);
                }
                let mut last = last.lock().unwrap();
                audio.send_frame(&map, 0, pts, lat);
                *last = Some((std::time::Instant::now(), sound_line(*last, pts)));
                delivered.fetch_add(1, Ordering::Relaxed);
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    need_head
}

/// The silence keeper's line after the capture's frame at `pts`: never a short way back (`SOUND_BACK_US`), where
/// `Tx::send` dropped the frame as filled already; a clock that jumped further back is followed.
fn sound_line(last: Option<(std::time::Instant, u64)>, pts: u64) -> u64 {
    match last {
        Some((_, l)) if l > pts && l - pts < SOUND_BACK_US => l,
        _ => pts,
    }
}

/// While the capture hands out nothing (PipeWire stopped the stream: a suspend, a switch of sinks, a stall), silence
/// in its place: a frame every 5 ms, its pts on from the last one's, so the receiver's playout keeps its timing
/// instead of running dry, and has no gap to conceal. It starts after 100 ms without sound (a luchd that is merely
/// slow sends its own sound late, and silence on top of it would be a gap) and stops when the capture delivers sound
/// again. It lasts as long as the pipeline: through a restart of the capture (its format lost), when it starts over
/// from the new pipeline's first sound (`Keeper`).
fn keep_even(
    sink: gst::glib::WeakRef<gst_app::AppSink>,
    audio: Arc<Tx>,
    last: Arc<Mutex<Option<(std::time::Instant, u64)>>>,
    delivered: Arc<AtomicU64>,
    pcm: bool,
) {
    let spawned = std::thread::Builder::new()
        .name("luchd-silence".into())
        .spawn(move || {
            let frame = std::time::Duration::from_millis(AUDIO_FRAME_MS as u64);
            let mut silence: Option<Vec<u8>> = None;
            let mut keeper = Keeper::new(&audio);
            loop {
                std::thread::sleep(frame);
                match sink.upgrade() {
                    None => break,
                    // Not started yet, or stopped to start again: nothing to keep even.
                    Some(s) if s.current_state() == gst::State::Null => continue,
                    Some(_) => {}
                }
                let silence = silence.get_or_insert_with(|| {
                    if pcm {
                        vec![0u8; PcmFrames::FRAME]
                    } else {
                        opus_silence()
                    }
                });
                if silence.is_empty() {
                    continue;
                }
                let mut l = last.lock().unwrap();
                if keeper.turn(
                    &audio,
                    std::time::Instant::now(),
                    &mut l,
                    delivered.load(Ordering::Relaxed),
                    silence,
                ) {
                    eprintln!("[luchd] the sound capture stopped: silence in its place");
                }
            }
        });
    if let Err(e) = spawned {
        eprintln!("[luchd] silence keeper: {e}");
    }
}

/// The silence keeper's turn, within one pipeline of the stream: when another has begun (`go_on`, the capture started
/// again), the last frame it knew is on the old timeline, so it is forgotten and the keeper waits for the new
/// pipeline's first sound.
struct Keeper {
    filler: Filler,
    epoch: u64,
}

impl Keeper {
    fn new(audio: &Tx) -> Self {
        Keeper {
            filler: Filler::default(),
            epoch: audio.epoch(),
        }
    }

    /// Sends the silence due at `now` after `last` (the capture's last frame, moved on past it); whether a stretch
    /// of silence started.
    fn turn(
        &mut self,
        audio: &Tx,
        now: std::time::Instant,
        last: &mut Option<(std::time::Instant, u64)>,
        delivered: u64,
        silence: &[u8],
    ) -> bool {
        if audio.epoch() != self.epoch {
            self.forget(audio, last);
            return false;
        }
        let (due, started) = self.filler.turn(now, last, delivered);
        for pts in due {
            if !audio.send_filler(silence, pts, self.epoch) {
                self.forget(audio, last);
                return false;
            }
        }
        started
    }

    fn forget(&mut self, audio: &Tx, last: &mut Option<(std::time::Instant, u64)>) {
        *self = Keeper::new(audio);
        *last = None;
    }
}

/// When silence is due in place of the capture's sound, turn by turn.
#[derive(Default)]
struct Filler {
    /// Silence is being sent: since the capture last delivered (`delivered` was `seen`).
    filling: bool,
    seen: u64,
}

impl Filler {
    /// Frames without sound before silence starts: 100 ms.
    const START: u32 = 20;

    /// The pts of the silent frames due at `now`, after the last frame sent (`last`, moved on past them), and
    /// whether a stretch of silence starts with them. `delivered` counts what the capture delivered.
    fn turn(
        &mut self,
        now: std::time::Instant,
        last: &mut Option<(std::time::Instant, u64)>,
        delivered: u64,
    ) -> (Vec<u64>, bool) {
        let Some((at, pts)) = *last else {
            return (Vec::new(), false);
        };
        if self.filling && delivered != self.seen {
            self.filling = false;
        }
        let frame = std::time::Duration::from_millis(AUDIO_FRAME_MS as u64);
        let step = AUDIO_FRAME_MS as u64 * 1000;
        let behind = (now.saturating_duration_since(at).as_micros() / frame.as_micros()) as u32;
        let started = !self.filling;
        if started && behind < Self::START {
            return (Vec::new(), false);
        }
        if started || behind > Self::START {
            // The first (or after a stall of this thread): at once, at where now is; what was missed is too late.
            self.filling = true;
            self.seen = delivered;
            let pts = pts + behind as u64 * step;
            *last = Some((at + frame * behind, pts));
            return (vec![pts], started);
        }
        // Then each frame as it falls due.
        let due: Vec<u64> = (1..=behind as u64).map(|i| pts + i * step).collect();
        if let Some(&p) = due.last() {
            *last = Some((at + frame * behind, p));
        }
        (due, false)
    }
}

/// One 5 ms Opus packet of silence, encoded as the stream is (empty if it cannot be made).
fn opus_silence() -> Vec<u8> {
    let make = || -> Option<Vec<u8>> {
        let p = gst::parse::launch(&format!(
            "audiotestsrc wave=silence num-buffers=20 samplesperbuffer=240 \
             ! audio/x-raw,format=S16LE,rate=48000,channels=2 \
             ! opusenc audio-type=restricted-lowdelay frame-size={AUDIO_FRAME_MS} bitrate={AUDIO_BPS} \
               bitrate-type=cbr ! appsink name=out sync=false"
        ))
        .ok()?
        .downcast::<gst::Pipeline>()
        .ok()?;
        let out = p.by_name("out")?.downcast::<gst_app::AppSink>().ok()?;
        p.set_state(gst::State::Playing).ok()?;
        let mut packets = Vec::new();
        while let Some(s) = out.try_pull_sample(gst::ClockTime::from_seconds(2)) {
            packets.push(s.buffer()?.map_readable().ok()?.to_vec());
        }
        let _ = p.set_state(gst::State::Null);
        // One from the middle: the encoder settled on silence.
        packets.get(packets.len() / 2).cloned()
    };
    make().unwrap_or_default()
}

/// Raw PCM (48 kHz, stereo, 16-bit little-endian) cut into frames of `AUDIO_FRAME_MS`, one a datagram, as a PCM
/// receiver reads it: whatever lengths the capture hands out, each frame is whole, with the pts of its first sample.
#[derive(Default)]
struct PcmFrames {
    rest: Vec<u8>,
    /// The pts (µs) of `rest`'s first byte.
    rest_pts: u64,
    started: bool,
}

impl PcmFrames {
    const BYTES_PER_US: f64 = 48_000.0 * 4.0 / 1_000_000.0;
    const FRAME: usize = (48 * 4) * AUDIO_FRAME_MS as usize; // 960 bytes at 5 ms

    /// A buffer whose pts is off from where the last one ended by more than this (µs) follows a gap of the capture
    /// (or a jump of its clock): the frames start over at its pts, and the part frame before it is dropped.
    const GAP_US: u64 = 2_000;

    fn push(&mut self, data: &[u8], pts: u64) -> Vec<(Vec<u8>, u64)> {
        let expected = self.rest_pts + (self.rest.len() as f64 / Self::BYTES_PER_US).round() as u64;
        if self.rest.is_empty() || (self.started && pts.abs_diff(expected) > Self::GAP_US) {
            self.rest.clear();
            self.rest_pts = pts;
        }
        self.started = true;
        self.rest.extend_from_slice(data);
        let mut out = Vec::new();
        while self.rest.len() >= Self::FRAME {
            let frame: Vec<u8> = self.rest.drain(..Self::FRAME).collect();
            out.push((frame, self.rest_pts));
            self.rest_pts += (Self::FRAME as f64 / Self::BYTES_PER_US).round() as u64;
        }
        out
    }
}

/// Where a privileged `luch-kms --serve` listens, when there is one (env `LUCH_KMS_SOCKET`, else
/// `$XDG_RUNTIME_DIR/luch/kms.sock`): used by a luchd that cannot run luch-kms itself (a Flatpak sandbox).
pub fn kms_socket() -> Option<std::path::PathBuf> {
    let p = std::env::var_os("LUCH_KMS_SOCKET")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("XDG_RUNTIME_DIR")
                .map(|d| std::path::PathBuf::from(d).join("luch/kms.sock"))
        })?;
    p.exists().then_some(p)
}

/// The KMS grabber: a child process (or a connection to a `luch-kms --serve`) and the thread reading its stream. The
/// thread is owned here: a stop kills the helper, wakes the reader and joins it, so no frame is sent after the session
/// ended; a helper that dies by itself is reported instead of leaving the picture frozen.
struct Grabber {
    kind: GrabberKind,
    reader: Option<std::thread::JoinHandle<()>>,
    /// Set before a stop of ours, so that its EOF is not taken for a dead helper.
    stopping: Arc<AtomicBool>,
    kick: Arc<KmsKick>,
}

/// `k` to luch-kms when the session's gate lets an IDR through: at once on a request, else from the reader at the
/// first frame after the cooldown.
struct KmsKick {
    idr: Arc<IdrGate>,
    to: Mutex<Box<dyn std::io::Write + Send>>,
}

impl KmsKick {
    fn kick(&self) {
        if self.idr.due(std::time::Instant::now()) {
            let _ = self.to.lock().unwrap().write_all(b"k");
        }
    }
}

enum GrabberKind {
    Child(Arc<KmsChild>),
    Socket(std::os::unix::net::UnixStream),
}

/// luch-kms as a child: the process, and the last lines it wrote on stderr (each also goes to luchd's log), which
/// say why it went when it went without its last words (a crash in a driver).
struct KmsChild {
    process: Mutex<std::process::Child>,
    said: Arc<Mutex<std::collections::VecDeque<String>>>,
    /// Set when its stderr closed: every line it wrote is in `said`.
    done: Arc<AtomicBool>,
    /// It said it is prepared: its shaders are built and its encoder is open (ladder::KMS_READY).
    ready: Arc<AtomicBool>,
}

/// Lines of luch-kms' stderr kept for the words of its end.
const KMS_LINES: usize = 12;

impl KmsChild {
    /// How the child ended (waited for up to a second: its stdout can close a moment before it is gone) and its last
    /// lines, as words to add to why its stream stopped.
    fn epitaph(&self) -> String {
        let until = std::time::Instant::now() + Duration::from_secs(1);
        let status = loop {
            match self.process.lock().unwrap().try_wait() {
                Ok(Some(s)) => break Some(s),
                Ok(None) if std::time::Instant::now() < until => {}
                _ => break None,
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        while !self.done.load(Ordering::SeqCst) && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        let said: Vec<String> = self.said.lock().unwrap().iter().cloned().collect();
        kms_epitaph(status, &said)
    }
}

/// `; it was killed by SIGSEGV; its last lines: …`, from how luch-kms ended (None: still running) and what it said.
fn kms_epitaph(status: Option<std::process::ExitStatus>, said: &[String]) -> String {
    use std::os::unix::process::ExitStatusExt;
    let how = match status {
        None => "it was still running".to_string(),
        Some(s) => match (s.code(), s.signal()) {
            (Some(c), _) => format!("it exited with status {c}"),
            (None, Some(n)) => format!(
                "it was killed by {}{}",
                signal_name(n),
                if s.core_dumped() {
                    " (core dumped)"
                } else {
                    ""
                }
            ),
            _ => format!("it ended ({s})"),
        },
    };
    if said.is_empty() {
        format!("; {how}, saying nothing")
    } else {
        format!("; {how}; its last lines: {}", said.join(" | "))
    }
}

fn signal_name(n: i32) -> String {
    match n {
        libc::SIGABRT => "SIGABRT".into(),
        libc::SIGBUS => "SIGBUS".into(),
        libc::SIGFPE => "SIGFPE".into(),
        libc::SIGILL => "SIGILL".into(),
        libc::SIGKILL => "SIGKILL".into(),
        libc::SIGSEGV => "SIGSEGV".into(),
        libc::SIGTERM => "SIGTERM".into(),
        libc::SIGPIPE => "SIGPIPE".into(),
        n => format!("signal {n}"),
    }
}

impl Grabber {
    /// Whether it is prepared to make pictures; a helper on a socket does not say, and is taken for ready.
    fn ready(&self) -> bool {
        match &self.kind {
            GrabberKind::Child(c) => c.ready.load(Ordering::SeqCst),
            GrabberKind::Socket(_) => true,
        }
    }

    /// An IDR, when the gate has one pending and lets it through.
    fn kick(&self) {
        self.kick.kick();
    }

    fn stop(mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        match &mut self.kind {
            GrabberKind::Child(c) => {
                let mut p = c.process.lock().unwrap();
                let _ = p.kill();
                let _ = p.wait();
            }
            GrabberKind::Socket(s) => {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
        }
        if let Some(r) = self.reader.take() {
            let _ = r.join();
        }
    }
}

/// The helper: `LUCH_KMS` (one installed outside a nosuid /home, where file capabilities do not work), else the one
/// next to luchd, else the PATH's.
/// Why the fast mode cannot start, before it is tried: luch-kms lost its capability (an update replaced the file,
/// and setcap needs a password). None when it has it, or runs elsewhere (a `luch-kms --serve`), or is not a file here.
pub fn kms_permission_missing() -> Option<String> {
    kms_permission_missing_for(&kms_exe(), kms_socket().is_some())
}

fn kms_permission_missing_for(exe: &std::path::Path, served: bool) -> Option<String> {
    if served {
        return None;
    }
    let path = exe
        .to_str()
        .filter(|_| exe.is_absolute() && exe.is_file())?;
    if crate::update::has_cap(path) {
        // On file, but the kernel may ignore it (nosuid, NoNewPrivileges): setcap would not help.
        return cap_ignored(true, mounted_nosuid(path), no_new_privs(), path);
    }
    use std::os::unix::fs::MetadataExt;
    let roots = std::fs::metadata(path).is_ok_and(|m| m.uid() == 0);
    Some(permission_words(path, roots))
}

/// What to do for a luch-kms at `path` without its capability. Only a copy root owns may have it: the owner of a file
/// can rewrite it in place and keep the capability, so on the user's own copy it would be the user's to misuse.
fn permission_words(path: &str, roots: bool) -> String {
    if roots {
        format!(
            "the fast mode needs its permission again (luch-kms was replaced, by an update or a new install): \
             \"Allow the fast mode again\" in the Luch menu asks for your password, or run: \
             sudo setcap cap_sys_admin+ep {path}. The other modes work meanwhile"
        )
    } else {
        format!(
            "the fast mode needs its permission, which only a copy of luch-kms that root owns may have ({path} is \
             yours): \"Allow the fast mode again\" in the Luch menu asks for your password, or run the install \
             again. The other modes work meanwhile"
        )
    }
}

fn kms_exe() -> std::path::PathBuf {
    std::env::var_os("LUCH_KMS")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("luch-kms")))
        })
        .filter(|p| p.exists())
        .unwrap_or_else(|| "luch-kms".into())
}

/// The codecs a session's path encodes, the most compact first (PROTOCOL.md 5 MIME types). `fast` (luch-kms) encodes
/// AV1, HEVC and H.264 on the GPU that shows the screen (VA-API, else NVENC), falling back to software H.264; the portal path AV1 and H.264
/// (its HEVC would need luch-kms' fix of radeonsi's PPS first), H.264 in software without VA-API (portal_codecs).
pub fn encoders(kms: bool) -> Vec<&'static str> {
    use luch_proto::session::{AV1, AVC, HEVC};
    if kms {
        let node = crate::enc::display_render_node().unwrap_or_else(render_node);
        let mut out = crate::ladder::offered(
            &node,
            crate::enc::kms_encoders(&node, &[AV1, HEVC, AVC]),
            |m| encoder_name(true, &node, m, Encoding::Va),
        );
        if !out.contains(&AVC) && crate::enc::software_encoder().is_some() {
            out.push(AVC);
        }
        out
    } else {
        portal_codecs(&Can::here())
    }
}

/// luch-kms' options for a show's picture (`--size … --codec …`), as a child's arguments or a socket's line.
fn kms_options(pic: &Picture) -> String {
    let mut opts = format!(
        "--size {}x{} --fps {} --kbps {} --codec {}",
        pic.size.width,
        pic.size.height,
        pic.fps,
        pic.kbps,
        kms_codec(pic.codec)
    );
    if let Some(p) = pic.profile {
        opts += &format!(" --profile {p}");
    }
    if pic.steady {
        opts += &format!(
            " --keepalive-ms {} --max-fps {}",
            keepalive_ms(true, pic.fps),
            pic.fps
        );
    }
    // A rate below the full one (a Cast TV noted dropping frames at 60): luch-kms keeps to it.
    if !pic.steady && pic.fps < FPS {
        opts += &format!(" --max-fps {}", pic.fps);
    }
    // Only for the CPU's rung: an older `luch-kms --serve` refuses what it does not know.
    if pic.encoding != Encoding::Va {
        opts += " --encode cpu";
    }
    if let Some(hdr) = pic.hdr {
        opts += if hdr { " --colour pq" } else { " --colour sdr" };
    }
    opts
}

/// The version of the socket's talk luchd speaks: `--hello N` ends its options line, and a `luch-kms --serve` that
/// knows it answers one line, `luch-kms <version> hello N`, before the stream. One that does not refuses the option
/// and closes the connection: an older helper, left from before an update (a Steam Deck's Decky plugin).
pub const KMS_HELLO: u32 = 1;
/// How long a `luch-kms --serve` may take to answer the hello.
const KMS_HELLO_WAIT: Duration = Duration::from_secs(3);
/// How long a helper that answered may take to send its first bytes of picture.
const KMS_FIRST_PICTURE: Duration = Duration::from_secs(10);

/// The words for a `luch-kms --serve` older than this luchd.
fn kms_older() -> String {
    format!(
        "the fast mode's helper on this computer (luch-kms --serve) is older than luchd {}: reinstall Luch to update \
         it (on a Steam Deck: the Install Luch shortcut in Desktop Mode, Reinstall). The other modes work meanwhile",
        env!("CARGO_PKG_VERSION")
    )
}

/// The words for a luch-kms file older than this luchd.
fn kms_older_file(exe: &std::path::Path) -> String {
    format!(
        "{} is older than luchd {}: install Luch again to update it",
        exe.display(),
        env!("CARGO_PKG_VERSION")
    )
}

/// Whether luch-kms (`exe`) takes `--colour` (0.8.2 and later), by its own help. One that cannot be asked is started
/// as it is: what is wrong with it is said then.
fn kms_takes(exe: &std::path::Path, option: &str) -> bool {
    std::process::Command::new(exe)
        .arg("--help")
        .stdin(std::process::Stdio::null())
        .output()
        .map_or(true, |o| {
            let help = [o.stdout, o.stderr].concat();
            help.is_empty() || String::from_utf8_lossy(&help).contains(option)
        })
}

/// The helper's answer to the hello, read within KMS_HELLO_WAIT: its words for the log, or why the fast mode cannot go.
fn kms_hello(s: &mut std::os::unix::net::UnixStream) -> Result<String, String> {
    s.set_read_timeout(Some(KMS_HELLO_WAIT))
        .map_err(|e| format!("luch-kms socket: {e}"))?;
    let line = read_line(s);
    let _ = s.set_read_timeout(None);
    hello_answer(line)
}

/// One line, byte by byte so nothing of the stream after it is taken; None on a timeout or error, Some("") on the end.
fn read_line(s: &mut impl std::io::Read) -> Option<String> {
    let mut line = Vec::new();
    let mut b = [0u8; 1];
    while line.len() < 512 {
        match s.read(&mut b) {
            Ok(0) => break,
            Ok(_) if b[0] == b'\n' => break,
            Ok(_) => line.push(b[0]),
            Err(_) => return None,
        }
    }
    Some(String::from_utf8_lossy(&line).into_owned())
}

/// What a helper's answer to the hello means: None, no answer in time; "", it closed (an older helper refusing the
/// option it does not know).
fn hello_answer(line: Option<String>) -> Result<String, String> {
    let Some(line) = line else {
        return Err(format!(
            "the fast mode's helper (luch-kms --serve) did not answer in {} s; {}",
            KMS_HELLO_WAIT.as_secs(),
            kms_older()
        ));
    };
    let line = line.trim();
    if let Some(why) = line.strip_prefix("luch-kms refused: ") {
        return Err(format!(
            "luch-kms --serve refused the options ({why}); {}",
            kms_older()
        ));
    }
    let mut w = line.split_whitespace();
    match (
        w.next(),
        w.next(),
        w.next(),
        w.next().and_then(|n| n.parse::<u32>().ok()),
    ) {
        (Some("luch-kms"), Some(v), Some("hello"), Some(n)) if n >= KMS_HELLO => {
            Ok(format!("luch-kms {v} on its socket"))
        }
        _ if line.is_empty() => Err(kms_older()),
        _ => Err(format!(
            "luch-kms --serve answered {line:?}; {}",
            kms_older()
        )),
    }
}

/// The socket's stream, its first bytes waited for KMS_FIRST_PICTURE at most (the socket's read timeout), then for as
/// long as the show goes.
struct FirstWithin {
    s: std::os::unix::net::UnixStream,
    waiting: bool,
}

impl std::io::Read for FirstWithin {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self.s.read(buf) {
            Ok(n) => {
                if self.waiting && n > 0 {
                    self.waiting = false;
                    let _ = self.s.set_read_timeout(None);
                }
                Ok(n)
            }
            Err(e)
                if self.waiting
                    && matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
            {
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("no picture from it in {} s", KMS_FIRST_PICTURE.as_secs()),
                ))
            }
            Err(e) => Err(e),
        }
    }
}

/// luch-kms' name for a codec.
fn kms_codec(mime: &str) -> &'static str {
    match mime {
        luch_proto::session::AV1 => "av1",
        luch_proto::session::HEVC => "hevc",
        _ => "h264",
    }
}

/// Lowest-latency video: luch-kms (KMS scanout -> EGL NV12 -> VA-API or software H.264 encoder) as a child, or through its
/// socket, forwarding its packets as they come. `k` on its input forces an IDR. `dead` hears why the helper's stream
/// ended when it was not stopped by us; `started`, its first keyframe.
#[allow(clippy::too_many_arguments)]
fn spawn_kms(
    video: Arc<Tx>,
    need_head: Arc<AtomicBool>,
    pic: Picture,
    pipeline: gst::Pipeline,
    idr: Arc<IdrGate>,
    dead: mpsc::UnboundedSender<String>,
    started: Arc<Start>,
) -> Result<Grabber, String> {
    use std::io::Write;
    let opts = kms_options(&pic);
    // Of several monitors the one luchd took for this show: its size and the control's points are of that one.
    let screen = crate::display::kms_screen();
    let codec = pic.codec;
    let connect = || kms_socket().and_then(|p| std::os::unix::net::UnixStream::connect(p).ok());
    let (kind, out, to): KmsIo = match connect() {
        Some(mut s) => {
            let ask = |s: &mut std::os::unix::net::UnixStream, opts: &str| {
                writeln!(s, "{opts} --hello {KMS_HELLO}")
                    .map_err(|e| format!("luch-kms socket: {e}"))?;
                kms_hello(s)
            };
            let screen = screen.map(|n| format!(" --screen {n}")).unwrap_or_default();
            let mut answer = ask(&mut s, &format!("{opts}{screen}"));
            if answer.is_err() && !screen.is_empty() {
                // A helper from before the choice of a monitor: the biggest, as it always took.
                if let Some(again) = connect() {
                    s = again;
                    answer = ask(&mut s, &opts);
                }
            }
            if let (Err(e), Some(false)) = (&answer, pic.hdr) {
                // A helper from before HDR refuses the option: SDR as it always sent.
                eprintln!("[luchd] fast mode without HDR: {e}");
                if let Some(again) = connect() {
                    s = again;
                    answer = ask(&mut s, &kms_options(&Picture { hdr: None, ..pic }));
                }
            }
            let said = answer.inspect_err(|e| eprintln!("[luchd] fast mode: {e}"))?;
            eprintln!("[luchd] fast mode: {said}");
            let err = |e: std::io::Error| format!("luch-kms socket: {e}");
            // The first picture is waited for a bounded time: a helper that took the options and sends nothing
            // must end the start, not leave it waiting (the Steam Deck, 2026-12-24).
            s.set_read_timeout(Some(KMS_FIRST_PICTURE)).map_err(err)?;
            let out = FirstWithin {
                s: s.try_clone().map_err(err)?,
                waiting: true,
            };
            let to = s.try_clone().map_err(err)?;
            (GrabberKind::Socket(s), Box::new(out), Box::new(to))
        }
        None => {
            let exe = kms_exe();
            if let Some(missing) = kms_missing() {
                return Err(missing);
            }
            // One left from before an update (a file of its own in PATH, an unfinished install) does not
            // know the option: SDR as it always sent, as over the socket (LUCH-DF).
            let opts = match pic.hdr {
                Some(hdr) if !kms_takes(&exe, "--colour") => {
                    eprintln!("[luchd] fast mode without HDR: {}", kms_older_file(&exe));
                    if hdr {
                        return Err(kms_older_file(&exe));
                    }
                    kms_options(&Picture { hdr: None, ..pic })
                }
                _ => opts,
            };
            let mut args: Vec<&str> = opts.split(' ').collect();
            if let Some(name) = screen.as_deref().filter(|_| kms_takes(&exe, "--screen")) {
                args.extend(["--screen", name]);
            }
            kms_child(&exe, &args)?
        }
    };
    let kick = Arc::new(KmsKick {
        idr,
        to: Mutex::new(to),
    });
    Ok(Grabber::reading(
        kind, out, video, need_head, pipeline, kick, dead, started, codec,
    ))
}

/// What luch-kms' stream is read from and written to, as a child process.
type KmsIo = (
    GrabberKind,
    Box<dyn std::io::Read + Send>,
    Box<dyn std::io::Write + Send>,
);

/// luch-kms (`exe`) started as a child: its stdout the stream, its stdin the keyframe requests, its stderr read line by
/// line into luchd's log and kept for the words of its end.
fn kms_child(exe: &std::path::Path, args: &[&str]) -> Result<KmsIo, String> {
    use std::process::{Command, Stdio};
    let mut child = Command::new(exe)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {e}", exe.display()))?;
    let (out, to) = (child.stdout.take().unwrap(), child.stdin.take().unwrap());
    let (said, done) = (
        Arc::<Mutex<std::collections::VecDeque<String>>>::default(),
        Arc::new(AtomicBool::new(false)),
    );
    let ready = Arc::new(AtomicBool::new(false));
    if let Some(err) = child.stderr.take() {
        let (said, done, ready) = (said.clone(), done.clone(), ready.clone());
        let _ = std::thread::Builder::new()
            .name("luch-kms-stderr".into())
            .spawn(move || {
                use std::io::BufRead;
                for line in std::io::BufReader::new(err).lines().map_while(Result::ok) {
                    eprintln!("{line}");
                    if line.starts_with(crate::ladder::KMS_READY) {
                        ready.store(true, Ordering::SeqCst);
                    }
                    let mut s = said.lock().unwrap();
                    if s.len() == KMS_LINES {
                        s.pop_front();
                    }
                    s.push_back(line);
                }
                done.store(true, Ordering::SeqCst);
            });
    } else {
        done.store(true, Ordering::SeqCst);
    }
    let child = Arc::new(KmsChild {
        process: Mutex::new(child),
        said,
        done,
        ready,
    });
    Ok((GrabberKind::Child(child), Box::new(out), Box::new(to)))
}

impl Grabber {
    /// Starts the thread that forwards the helper's packets from `out`; `started` hears its first keyframe.
    #[allow(clippy::too_many_arguments)]
    fn reading(
        kind: GrabberKind,
        mut out: Box<dyn std::io::Read + Send>,
        video: Arc<Tx>,
        need_head: Arc<AtomicBool>,
        pipeline: gst::Pipeline,
        kick: Arc<KmsKick>,
        dead: mpsc::UnboundedSender<String>,
        started: Arc<Start>,
        codec: &'static str,
    ) -> Self {
        let stopping = Arc::new(AtomicBool::new(false));
        let ours = stopping.clone();
        let k = kick.clone();
        let child = match &kind {
            GrabberKind::Child(c) => Some(c.clone()),
            GrabberKind::Socket(_) => None,
        };
        let reader = std::thread::spawn(move || {
            let mut hdr = [0u8; 13];
            let mut buf = Vec::new();
            let mut base: Option<u64> = None;
            // Its stream ended without its last words: how it ended, and what it said before (LUCH-24).
            let stopped = |e: std::io::Error| {
                let end = match (&child, ours.load(Ordering::SeqCst)) {
                    (Some(c), false) => c.epitaph(),
                    _ => String::new(),
                };
                format!("luch-kms stopped sending ({e}){end}")
            };
            let why = loop {
                if let Err(e) = out.read_exact(&mut hdr) {
                    break stopped(e);
                }
                let len = u32::from_be_bytes(hdr[0..4].try_into().unwrap()) as usize;
                let idr = hdr[4] & 1 != 0;
                let cap = u64::from_be_bytes(hdr[5..13].try_into().unwrap());
                buf.resize(len, 0);
                if let Err(e) = out.read_exact(&mut buf) {
                    break stopped(e);
                }
                // Not a picture: why it stops, its last words (flags bit1).
                if hdr[4] & 2 != 0 {
                    break format!("luch-kms: {}", String::from_utf8_lossy(&buf));
                }
                let now = mono_us();
                // The pts are the pipeline's running time, as the sound's are (and the clock a group's receivers
                // follow): scanout time minus where the running time started on the monotonic clock. Before the
                // pipeline runs, the first frame's time, as before.
                let base = *base.get_or_insert_with(|| {
                    pipeline
                        .current_running_time()
                        .map_or(cap, |rt| now.saturating_sub(rt.useconds()))
                });
                let lat = (now.saturating_sub(cap) / 100).min(u16::MAX as u64) as u16; // scanout flip -> encoded
                if idr {
                    need_head.store(true, Ordering::Relaxed);
                }
                // The rung has started (ladder.rs), told before the frame goes: once the receiver has it, the show
                // has begun. Parameter sets alone are no picture.
                if idr && crate::ladder::has_picture(codec, &buf) {
                    started.keyframe(buf.len());
                }
                video.send_frame(
                    &buf,
                    if idr { F_IDR } else { 0 },
                    cap.saturating_sub(base),
                    lat,
                );
                k.kick(); // a request the cooldown held back
            };
            if !ours.load(Ordering::SeqCst) {
                let _ = dead.send(why);
            }
        });
        Grabber {
            kind,
            reader: Some(reader),
            stopping,
            kick,
        }
    }
}

fn mono_us() -> u64 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: valid out-pointer for clock_gettime.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as u64 * 1_000_000 + t.tv_nsec as u64 / 1000
}

/// Debug: average (running time - capture pts) at the src pad of each video element, printed every second.
fn probe_stages(p: &gst::Pipeline) {
    const ENC_OFFSET: gst::ClockTime = gst::ClockTime::from_seconds(1000 * 3600);
    let mut it = p.iterate_recurse();
    while let Ok(Some(el)) = it.next() {
        let name = el.name().to_string();
        if ![
            "pipewiresrc",
            "queue",
            "capsfilter",
            "vapostproc",
            "vah264enc",
            "h264parse",
            PORTAL_SOURCE,
            "videoflip",
            "videoconvert",
            "venc",
        ]
        .iter()
        .any(|k| name.starts_with(k))
        {
            continue;
        }
        let Some(pad) = el.static_pad("src") else {
            continue;
        };
        let acc = std::sync::Mutex::new((0f64, 0u32, std::time::Instant::now()));
        let el2 = el.clone();
        pad.add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
            if let Some(buf) = info.buffer() {
                if let (Some(pts), Some(now)) = (buf.pts(), el2.current_running_time()) {
                    let seg = pad
                        .sticky_event::<gst::event::Segment>(0)
                        .and_then(|e| e.segment().downcast_ref::<gst::ClockTime>().cloned());
                    let pts = match seg.as_ref().and_then(|s| s.to_running_time(pts)) {
                        Some(rt) => rt,
                        None if pts >= ENC_OFFSET => pts - ENC_OFFSET,
                        None => pts,
                    };
                    let mut a = acc.lock().unwrap();
                    a.0 += now.saturating_sub(pts).nseconds() as f64 / 1e6;
                    a.1 += 1;
                    if a.2.elapsed().as_secs() >= 1 {
                        eprintln!(
                            "[probe] {:<14} {:6.1} ms  ({} bufs) {:?}",
                            el2.name(),
                            a.0 / a.1 as f64,
                            a.1,
                            seg.map(|s| (s.start(), s.base(), buf.pts()))
                        );
                        *a = (0.0, 0, std::time::Instant::now());
                    }
                }
            }
            gst::PadProbeReturn::Ok
        });
    }
}

/// Capture to picture in ms, of which `sent` is this computer's part and the way to the TV; `rx`: the receiver's side
/// of `Stats`. None where nobody knows: a Miracast or DLNA TV does not say how much it keeps in its own buffer (half a
/// second to several), and this computer's 20 ms alone were shown as the whole delay.
fn whole_delay(sent: f64, rx: &Value) -> Option<f64> {
    match rx["way"].as_str() {
        // A Luch receiver says how long it decodes.
        None if rx.is_object() => Some(sent + rx["decode_ms"].as_f64().unwrap_or(0.0)),
        None => None,
        // The TV shows each picture this long after its capture.
        Some("cast-stream") => rx["receiver_delay_ms"]
            .as_f64()
            .filter(|d| *d > 0.0)
            .or_else(|| rx["delay_ms"].as_f64())
            .map(|d| d.max(sent)),
        Some("airplay-mirror") => rx["video_lead_ms"].as_f64().map(|d| sent + d),
        Some(_) => None,
    }
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// What a running group knows of its members, and the policy choosing its D (PROTOCOL.md 4k). Member 0 is the
/// session's own receiver; those that join later are numbered on, and a number is never given again.
struct GroupState {
    id: String,
    timeline: u32,
    mode: crate::sync::Mode,
    tolerance_ms: f64,
    who: Vec<MemberId>,
    /// Each member's control channel; member 0's is the session's own.
    cmds: Vec<Option<mpsc::Sender<Cmd>>>,
    reports: Vec<crate::sync::Report>,
    present: Vec<bool>,
    /// Each member's correction in use, and the route it was chosen for.
    offsets: Vec<(f64, Option<String>)>,
    pending: Vec<(usize, f64)>,
    policy: crate::sync::Policy,
    started: std::time::Instant,
    d: (f64, f64),
    /// The members' events in one stream, tagged with the member's number.
    events: mpsc::Sender<(usize, Value)>,
}

impl GroupState {
    fn new(g: Group, events: mpsc::Sender<(usize, Value)>) -> Self {
        let mut s = GroupState {
            id: g.id,
            timeline: g.timeline,
            mode: g.mode,
            tolerance_ms: g.tolerance_ms,
            who: Vec::new(),
            cmds: Vec::new(),
            reports: Vec::new(),
            present: Vec::new(),
            offsets: Vec::new(),
            pending: Vec::new(),
            policy: crate::sync::Policy::new(g.mode, g.tolerance_ms, g.floor_ms),
            started: std::time::Instant::now(),
            d: (0.0, 0.0),
            events,
        };
        s.push(g.primary, None);
        for m in g.members {
            s.add(m.who, m.cmd, m.events);
        }
        s
    }

    fn push(&mut self, who: MemberId, cmd: Option<mpsc::Sender<Cmd>>) -> usize {
        self.offsets.push((who.offset_ms, None));
        self.who.push(who);
        self.cmds.push(cmd);
        self.reports.push(Default::default());
        self.present.push(true);
        self.who.len() - 1
    }

    /// A member, at the start or joining later: its events come in with its number.
    fn add(
        &mut self,
        who: MemberId,
        cmd: mpsc::Sender<Cmd>,
        mut events: broadcast::Receiver<Value>,
    ) -> usize {
        let k = self.push(who, Some(cmd));
        let tx = self.events.clone();
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(v) => {
                        if tx.send((k, v)).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => {
                        let _ = tx.send((k, json!({"t": "_closed"}))).await;
                        break;
                    }
                }
            }
        });
        k
    }

    /// An AirPlay device (airplay/group.rs): no control channel, no stats of its own to report; it needs D to be
    /// `NEED_MS` at least, from the start.
    fn add_speaker(&mut self, who: MemberId) -> usize {
        let k = self.push(who, None);
        self.reports[k].need_ms = Some(crate::airplay::group::NEED_MS);
        k
    }

    /// The number of the member playing with this receiver id.
    fn find(&self, id: &str) -> Option<usize> {
        (0..self.who.len()).find(|k| self.present[*k] && self.who[*k].id == id)
    }

    /// The (group id, timeline, mode, tolerance) a member's start carries.
    fn info(&self) -> (&str, u32, crate::sync::Mode, f64) {
        (&self.id, self.timeline, self.mode, self.tolerance_ms)
    }

    /// A member still playing: its control channel (None for member 0, the session's own).
    fn cmd(&self, k: usize) -> Option<&mpsc::Sender<Cmd>> {
        self.cmds.get(k)?.as_ref().filter(|_| self.present[k])
    }

    /// Every member still playing but member 0, with its channel.
    fn others(&self) -> impl Iterator<Item = &mpsc::Sender<Cmd>> {
        (1..self.who.len()).filter_map(|k| self.cmd(k))
    }

    fn report(&mut self, k: usize, stats: &Value) {
        let Some(r) = self.reports.get_mut(k) else {
            return;
        };
        *r = crate::sync::Report::from_stats(stats);
        // A new output route (a soundbar turned on, a speaker swapped): its own saved correction, or the preset.
        if let Some(route) = r.route.clone() {
            if self.offsets[k].1.as_deref() != Some(&route) {
                crate::remember_route(&self.who[k].id, &route);
                let key = crate::sync::offset_key(&self.who[k].id, &route);
                let ms = crate::saved_offset(&key)
                    .unwrap_or_else(|| crate::sync::route_preset_ms(&route, r.audio_ms));
                self.offsets[k] = (ms, Some(route));
                self.pending.push((k, ms));
            }
        }
    }

    /// Member `k` left (removed, or by itself): nothing more goes to it, the others play on. Its receiver id, or
    /// None when it had left already.
    fn leave(&mut self, k: usize, video: &Tx, audio: &Tx) -> Option<String> {
        if !self.present.get(k).copied().unwrap_or(false) {
            return None;
        }
        self.present[k] = false;
        let id = self.who[k].id.clone();
        video.drop_member(&id);
        audio.drop_member(&id);
        Some(id)
    }

    /// How many members play now: none left ends the group.
    fn playing(&self) -> usize {
        self.present.iter().filter(|p| **p).count()
    }

    fn offsets_to_send(&mut self) -> Vec<(usize, f64)> {
        std::mem::take(&mut self.pending)
    }

    /// Once a second: D from what the members reported (and this computer, when it plays in step: `local_need`), into
    /// every packet from now on; the group's stats (the members playing now).
    fn tick(&mut self, video: &Tx, audio: &Tx, local_need: Option<f64>) -> Value {
        let live = |k: &usize| self.present[*k];
        let video_pts: Vec<f64> = (0..self.who.len())
            .filter(|k| live(k) && self.who[*k].video())
            .filter_map(|k| self.reports[k].video_pts_ms)
            .collect();
        let need: Vec<f64> = (0..self.who.len())
            .filter(|k| live(k) && (self.policy_needs_all() || self.who[*k].audio()))
            .filter_map(|k| self.reports[k].need_ms)
            .chain(local_need)
            .collect();
        self.d = self
            .policy
            .update(self.started.elapsed().as_secs_f64(), &video_pts, &need);
        video.set_delay(crate::sync::header_units(self.d.0));
        audio.set_delay(crate::sync::header_units(self.d.1));
        json!({"id": self.id, "mode": self.mode.wire(), "d_video_ms": self.d.0, "d_audio_ms": self.d.1,
               "members": (0..self.who.len()).filter(live).map(|k| {
                   let (w, r) = (&self.who[k], &self.reports[k]);
                   json!({"id": w.id, "name": w.name, "role": w.role, "present": true, "need_ms": r.need_ms,
                          "video_pts_ms": r.video_pts_ms, "route": r.route, "offset_ms": self.offsets[k].0})
               }).collect::<Vec<_>>()})
    }

    fn policy_needs_all(&self) -> bool {
        matches!(self.policy_mode(), crate::sync::Mode::Watching)
    }

    fn policy_mode(&self) -> crate::sync::Mode {
        self.policy.mode()
    }
}

/// Once a second: the group's D (`GroupState::tick`), and what each AirPlay member plays at from it (D plus its
/// offset); the group's stats with each AirPlay member's own numbers.
fn tick_group(
    g: &mut GroupState,
    speakers: &crate::airplay::group::Speakers,
    video: &Tx,
    audio: &Tx,
    local_need: Option<f64>,
) -> Value {
    let mut s = g.tick(video, audio, local_need);
    for k in speakers.members() {
        speakers.set_delay(k, g.d.1, g.offsets[k].0);
    }
    speakers.decorate(&mut s);
    s
}

/// The role a receiver joining a running group plays: the one asked for, or by default a speaker in a group of sound
/// only and the picture with its sound otherwise. Refused when the group cannot give it that (no picture to show, or
/// a codec it cannot decode).
fn join_role(
    asked: &str,
    name: &str,
    sound_only: bool,
    codec: &str,
    shows: &[&str],
) -> Result<String, String> {
    let role = match asked {
        "" if sound_only => "audio",
        "" => "both",
        "video" | "audio" | "both" => asked,
        r => return Err(format!("role video|audio|both, not {r}")),
    };
    if sound_only && role != "audio" {
        return Err(format!(
            "this group plays sound only: {name} can join it as a speaker (role audio)"
        ));
    }
    if role != "audio" && !shows.contains(&codec) {
        let codec = match codec {
            luch_proto::session::AV1 => "AV1",
            luch_proto::session::HEVC => "HEVC",
            _ => "H.264",
        };
        return Err(format!(
            "{name} cannot decode {codec}, the picture of this group"
        ));
    }
    Ok(role.to_string())
}

/// What a running session is told: stop, or a change of its group.
pub enum Ctl {
    Stop,
    /// A receiver joins the group; answered once it plays, or with why not.
    Join(Member, tokio::sync::oneshot::Sender<Result<(), String>>),
    /// A member (by receiver id) leaves; answered with whether it was the last, which ends the group.
    Leave(String, tokio::sync::oneshot::Sender<Result<bool, String>>),
    /// An AirPlay device joins the group as a speaker, its session open; answered once it is in, or with why not.
    JoinAirPlay(
        crate::airplay::group::Speaker,
        tokio::sync::oneshot::Sender<Result<(), String>>,
    ),
    /// A member's correction (ms, `SetOffset`): kept in the group's stats and applied at once.
    Offset(String, f64),
}

/// How long a rung waits for its first keyframe before it counts as started: luch-kms opens its encoder and sends
/// its first picture at once (its start takes a moment on some GPUs); the portal may send nothing while the screen is
/// still, and play_capture waited for its first picture already.
const KMS_START_WAIT: Duration = Duration::from_secs(5);
const PORTAL_START_WAIT: Duration = Duration::from_secs(2);

/// Where a show's capture takes its picture and sound: the portal's stream (or a niri output), the size, a virtual
/// monitor's, played in a group, the sound's format.
type CaptureFrom = (Option<VideoIn>, Size, bool, bool, SoundIn);

/// The capture, built and played until its first picture (play_capture), its frames wired to the receivers'
/// streams (`video`, `audio`, keyframes as `idr` lets them) and its encoder's start told to `started`.
async fn capture_with(
    from: CaptureFrom,
    pic: Picture,
    in_memory: bool,
    (video, audio, idr): (Arc<Tx>, Arc<Tx>, Arc<IdrGate>),
    started: Arc<Start>,
) -> Result<(gst::Pipeline, Arc<AtomicBool>, bool), String> {
    let (source, size, virtual_source, grouped, sound) = from;
    tokio::task::spawn_blocking(move || {
        play_capture(
            source.as_ref(),
            size,
            virtual_source,
            grouped,
            sound,
            pic,
            in_memory,
            |p| {
                if std::env::var_os("LUCH_PROBE").is_some() {
                    probe_stages(p);
                }
                let (v, a, i, s) = (video.clone(), audio.clone(), idr.clone(), started.clone());
                wire(p, v, a, i, pic, sound.pcm, s)
            },
        )
    })
    .await
    .map_err(|e| format!("pipeline: {e}"))
    .and_then(|r| r)
}

/// The refusals of a show's start and the breaks of its encoders mid-show, reported (luch_proto::crash), each once a
/// process for its GPU, codec and encoder, with what took over (`took`): which GPUs refuse or break on what is worth
/// knowing even when the show went on. A break is not remembered as a refusal: the next show offers that encoder
/// again (the GPU may have come back), and only this one stepped past it.
fn report_refusals(ways: &Ways, path: &str, refusals: &[Refusal], took: &str) {
    for r in refusals {
        let key = if r.mid_show {
            format!("{} mid-show", r.encoding)
        } else {
            r.encoding.clone()
        };
        if !crate::ladder::note(&ways.node, r.rung.codec, &key) {
            continue;
        }
        luch_proto::crash::error_with(
            "encoder",
            &format!(
                "encoder {} {} {}: {}",
                r.rung.codec,
                r.encoding,
                r.when(),
                r.error
            ),
            &[
                ("path", path.to_string()),
                ("render_node", ways.node.clone()),
                ("node_gpu", crate::log::node_gpu(&ways.node)),
                ("codec", r.rung.codec.to_string()),
                ("encoding", r.encoding.clone()),
                ("on", if r.rung.gpu { "gpu" } else { "cpu" }.to_string()),
                ("error", r.error.clone()),
                ("took_over", took.to_string()),
            ],
        );
    }
}

/// A receiver that answered its start: it is given its sockets in the session's loop.
type Joined = (
    Member,
    Result<Value, String>,
    tokio::sync::oneshot::Sender<Result<(), String>>,
);

/// Runs one mirroring session until stopped (by us, the receiver, or an error).
pub async fn run(
    t: Target,
    cmd: mpsc::Sender<Cmd>,
    mut events: broadcast::Receiver<Value>,
    mut ctl: mpsc::Receiver<Ctl>,
    stats: Stats,
) -> Result<&'static str, End> {
    let awake = ScreenAwake::start().await;
    let screen_state = ScreenWatch::start(&awake);
    // A receiver that is a sound output here (speakers.rs) records its own sink: the default output stays as it is.
    let from = crate::speakers::capture_sink(&t.id);
    let _mute = from
        .is_none()
        .then(|| MuteSession::start(t.group.is_some()));
    let size = t.size;
    let virtual_source = t.source == SourceType::VIRTUAL && !t.niri_virtual;
    let test_show = test_show(&t.name);
    let screen = !t.kms && !t.audio_only && test_show.is_none();
    // The portal, or the X server on an X11 desktop without the portal's ScreenCast (LUCH-44, x11.rs).
    let route = if screen && !t.niri_virtual {
        match crate::x11::route_here(t.pick.is_some()).await {
            // Without PipeWire's element the portal's stream could not be read: the X server's at once.
            crate::x11::Route::PortalThenX11
                if gst::ElementFactory::find("pipewiresrc").is_none() =>
            {
                crate::x11::Route::X11
            }
            r => r,
        }
    } else {
        crate::x11::Route::Portal
    };
    if route == crate::x11::Route::X11 && t.source == SourceType::VIRTUAL {
        return Err(End::Outcome(X11_NO_VIRTUAL.into()));
    }
    // A monitor or window named is the X server's: elsewhere the portal's dialog picks, and would pick another.
    if t.pick.is_some() && route != crate::x11::Route::X11 && screen {
        return Err(End::Outcome(PICK_NOT_HERE.into()));
    }
    let virtual_setup = if virtual_source {
        Some(VIRTUAL_SETUP.lock().await)
    } else {
        None
    };
    // GNOME: Mutter's layout, to place the virtual monitor and put the others back afterwards. Without Mutter (KDE)
    // the portal makes the virtual monitor and the compositor places it itself.
    let layout = if virtual_source {
        match Layout::capture().await {
            Ok(l) => Some(l),
            Err(e) if e.contains("ServiceUnknown") => None,
            Err(e) => return Err(e.into()),
        }
    } else {
        None
    };
    // Before the person is asked to pick a screen: what this computer lacks for the capture, and what to install.
    let pcm = t.sound == crate::limits::PCM;
    // What this computer lacks is told: nobody's failure.
    let screen_element = if route == crate::x11::Route::X11 {
        "ximagesrc"
    } else {
        "pipewiresrc"
    };
    if let Some(m) = capture_missing(screen, screen_element, !pcm, t.tone.is_some()) {
        return Err(End::Outcome(m));
    }
    // The encoders this show may start with, in order (ladder.rs): the portal's picture on the GPU where it can,
    // else H.264 on the CPU; luch-kms' on the GPU that shows the screen, H.264 on the CPU last. A receiver of our own
    // (`shows`) may be given another codec when one refuses; any other gets its one codec.
    let ways = if t.audio_only {
        Ways::sound_only(t.codec)
    } else if let Some((rungs, _)) = test_show.clone() {
        Ways {
            kms: false,
            node: String::new(),
            gpu: Vec::new(),
            cpu: Can::here().cpu(),
            rungs,
        }
    } else {
        let (kms, codec, shows) = (t.kms, t.codec, t.shows.clone());
        tokio::task::spawn_blocking(move || Ways::here(kms, codec, &shows))
            .await
            .map_err(|e| format!("encoders: {e}"))?
    };
    let Some(first) = ways.rungs.first().copied() else {
        return Err(End::Outcome(format!(
            "this computer encodes no {} for the {} picture, on its GPU or its CPU",
            t.codec,
            if t.kms { "fast mode's" } else { "portal's" }
        )));
    };
    if !t.kms && !first.gpu && !SOFTWARE_TOLD.swap(true, Ordering::Relaxed) {
        eprintln!(
            "[luchd] no VA-API {} for the portal's picture here (VA encoders {:?}): encoding H.264 {} ({})",
            t.codec,
            ways.gpu,
            if first.vpu { "on the VPU" } else { "in software" },
            ways.encoding(first).name(first.codec)
        );
    }
    let wants_input = t.input.as_ref().is_some_and(|i| i.receiver_can) && t.ws.is_none();
    let mut portal = ClosePortal(
        if t.kms || t.niri_virtual || t.audio_only || test_show.is_some() {
            None
        } else {
            let remote = wants_input && !matches!(crate::input::mode(), "off" | "uinput");
            // Asking: the dialog is up (or, on an X11 desktop, the click on a window is awaited). A Stop meanwhile takes
            // it away and frees the slot; nobody answering ends it too.
            let asked = asking(route, t.source, t.pick.is_some());
            if asked["asks"] == "click" {
                eprintln!(
                    "[luchd] {}: click the window to show (a right click cancels)",
                    t.name
                );
            }
            *stats.lock().unwrap() = asked;
            let cancel = tokio::sync::Notify::new();
            let now_asks = |v: Value| *stats.lock().unwrap() = v;
            let asked = capture(t.source, remote, route, t.pick.clone(), &cancel, &now_asks);
            tokio::pin!(asked);
            let captured = loop {
                tokio::select! {
                    c = &mut asked => break c,
                    c = ctl.recv() => match c {
                        Some(Ctl::Stop) | None => cancel.notify_one(),
                        Some(Ctl::Join(_, tx)) => {
                            let _ = tx.send(Err("the show has not started yet".into()));
                        }
                        Some(Ctl::Leave(_, tx)) => {
                            let _ = tx.send(Err("the show has not started yet".into()));
                        }
                        Some(Ctl::JoinAirPlay(_, tx)) => {
                            let _ = tx.send(Err("the show has not started yet".into()));
                        }
                        Some(Ctl::Offset(..)) => {}
                    },
                }
            };
            *stats.lock().unwrap() = json!({});
            match captured {
                Ok(c) => Some(c),
                Err(e) if e == PORTAL_STOPPED => return Ok("stopped before the screen was chosen"),
                Err(e) => return Err(e.into()),
            }
        },
    );
    // The picture keeps the shared screen's or window's shape: a 16:10 laptop screen goes as 1728x1080 into a 1920x1080
    // box, and the receiver puts the bars around it, instead of the screen being squeezed into 16:9. A virtual monitor
    // is made at the receiver's size already.
    // A sink was promised its mode's size exactly, and a Chromecast fills its screen with whatever it gets (a 16:10
    // screen would lose its top and bottom): for both the capture fits the screen into the box with bars instead.
    // The screen turned into the other shape mid-show (stream_turned) changes it: the show starts again at the new
    // shape, in the same session.
    let mut shared = portal
        .0
        .as_ref()
        .and_then(Capture::stream_size)
        .filter(|_| own_shape(virtual_source, t.sink.is_some(), t.cast.is_some(), t.boxed));
    let shaped = |b: Size, shared: Option<(i32, i32)>| match shared {
        Some(shared) => fit_shape(b, shared),
        None => b,
    };
    let mut size = shaped(size, shared);
    let _mode = if t.kms && t.mirror169 {
        switch_to_16x9(size.width).await
    } else {
        None
    };
    let nv = if t.niri_virtual {
        Some(
            niri_virtual(
                &format!("LUCH-{}", t.address.to_string().replace(['.', ':'], "-")),
                (size.width, size.height),
            )
            .await?,
        )
    } else {
        None
    };

    let codec = first.codec;
    let kbps_of = |size: Size| match kbps_for(size.width, size.height) {
        k if t.kbps > 0 => k.min(t.kbps),
        k => k,
    };
    let video = (!t.audio_only).then_some(control::Video {
        codec,
        width: size.width,
        height: size.height,
        fps: FPS,
    });
    let mut group = t.group;
    let first_speakers = group
        .as_mut()
        .map(|g| std::mem::take(&mut g.speakers))
        .unwrap_or_default();
    // In a group the target sends its sound only when its role has sound (PROTOCOL.md 4k).
    let primary_audio = group.as_ref().is_none_or(|g| g.primary.audio());
    let mut start = control::start(video.as_ref(), t.audio.as_ref().filter(|_| primary_audio));
    control::watch_device(&mut start, watch_device());
    if let Some(g) = &group {
        start["group"] = crate::sync::group_block(
            &g.id,
            g.timeline,
            &g.primary.role,
            g.mode,
            g.tolerance_ms,
            g.primary.offset_ms,
        );
    }
    let mut source = portal
        .0
        .as_ref()
        .map(Capture::video_in)
        .or(nv.as_ref().map(|n| VideoIn::PipeWire {
            fd: None,
            node: n.node,
        }))
        .or(test_show.as_ref().map(|_| VideoIn::PipeWire {
            fd: None,
            node: TEST_NODE,
        }));
    let x11_grab = portal.0.as_ref().and_then(Capture::x11).cloned();
    // A screencast the portal gave mid-show next to a RemoteDesktop session that goes on carrying the input
    // (stream_again); closed with the show.
    let mut again = ClosePortal(None);
    let grouped = group.is_some();
    let tone = t.tone;
    let idr = Arc::new(IdrGate::new(IDR_COOLDOWN));
    let (kms_dead, mut kms_died) = mpsc::unbounded_channel::<String>();
    // What a report made during this show says of it (the tags stay until the next show sets its own).
    let path = if t.audio_only {
        "sound only"
    } else if t.kms {
        "kms"
    } else if nv.is_some() {
        "portal (niri virtual output)"
    } else if x11_grab.is_some() {
        "x11"
    } else {
        "portal"
    };
    luch_proto::crash::set_tag("path", path);
    luch_proto::crash::set_extra("journal", "");
    // Down the ladder until a rung starts: a start in its codec (a new one after a refusal, as for a new size: new
    // ports, a new key), the capture, luch-kms, and its first keyframe. An encoder that refuses before it is taken
    // down, said and reported, and the next rung starts; any other failure ends the show as before. An encoder that
    // started and broke later in the show comes back here for the next rung (the one that broke is behind: never
    // tried again in this session); another codec takes a new start, the same codec goes on in the session as it is.
    let mut climb = Climb::new(ways.rungs.clone());
    let mut same: Option<(Value, Arc<Tx>, Arc<Tx>)> = None;
    let mut first_speakers = first_speakers;
    let mut virtual_setup = virtual_setup;
    let mut virtual_monitor: Option<String> = None;
    // The fast mode's RemoteDesktop session for input, once opened; closed with the session.
    let mut input_portal: Option<InputPortal> = None;
    // The person's answers to the receiver's input request, which may come in a later rung than the one that asked.
    let (answer_tx, mut answers) = mpsc::channel::<(crate::input::Answer, Option<InputPortal>)>(1);
    // The input of a rung that broke mid-show: what the next rung's input goes on with.
    let mut carried: Option<crate::input::Carry> = None;
    // The next rung goes on in the same start (same codec and size): the receiver keeps its input grant and token.
    let mut same_start = false;
    // When luch-kms was last started again after a crash mid-show (kms_gone).
    let mut kms_again: Option<std::time::Instant> = None;
    // The fast mode's picture is HDR now, and the encoder refused it (SDR then, tone-mapped).
    let (mut hdr_now, mut no_hdr) = (false, false);
    // The show's size at the screen's new shape, after it turned (stream_turned).
    let mut reshaped: Option<Size> = None;
    let why = 'show: loop {
        if let Some(next) = reshaped.take() {
            size = next;
        }
        // Its rung's start: Ok(None) when stopped meanwhile.
        let climbed = async {
            Ok::<_, End>(Some(loop {
                let rung = climb.rung();
                let (codec, encoding) = (rung.codec, ways.encoding(rung));
                let hdr = (t.kms
                    && !no_hdr
                    && encoding == Encoding::Va
                    && group.is_none()
                    && t.sink.is_none()
                    && takes_hdr(&t.welcome, codec))
                .then_some(hdr_now);
                // Each rung at its own codec's size (ladder::Sizes); the receiver is told it with the start.
                let size = t.sizes.as_ref().map_or(size, |s| shaped(s.of(rung), shared));
                let size = {
                    let soft = soft_size(size, encoding, t.sink.is_some(), cores());
                    if soft != size {
                        eprintln!(
                            "[luchd] {}: {}x{} on the processor, not {}x{}",
                            t.name, soft.width, soft.height, size.width, size.height
                        );
                    }
                    soft
                };
                // The VPU's DMA-BUF paths have no scaler: the screen goes at its own size (vpu_screen).
                let vpu = vpu_screen(
                    size,
                    encoding,
                    shared
                        .filter(|_| source.as_ref().is_some_and(VideoIn::portals))
                        .map(|(w, h)| Size {
                            width: w.max(0) as u32,
                            height: h.max(0) as u32,
                        }),
                    &t.welcome,
                    (encoding == Encoding::Gst(crate::hantro::ELEMENT))
                        .then(crate::wlrcopy::screen)
                        .flatten(),
                    t.sink.is_some(),
                );
                if vpu.size != size || vpu.scaled {
                    eprintln!(
                        "[luchd] {}: {}",
                        t.name,
                        if vpu.scaled {
                            format!(
                                "{}x{} on the VPU, the screen scaled and boxed in memory",
                                vpu.size.width, vpu.size.height
                            )
                        } else {
                            format!("{}x{} on the VPU", vpu.size.width, vpu.size.height)
                        }
                    );
                }
                let size = vpu.size;
                let kbps = match kbps_of(size) {
                    k if encoding == Encoding::Gst(crate::hantro::ELEMENT) => k.min(vpu_kbps()),
                    k => k,
                };
                // A rung of the same codec taking over mid-show goes on in the session as it is: no new start.
                same_start = same.is_some();
                let (ready, video, audio) = match same.take() {
                    Some(going_on) => going_on,
                    None => {
                        if let Some(v) = start.get_mut("video") {
                            v["width"] = json!(size.width);
                            v["height"] = json!(size.height);
                        }
                        // The TV may ask its person first (START_ANSWER): the person here can stop it meanwhile.
                        let ready = tokio::select! {
                            r = start_in(&t.name, codec, &t.welcome, &mut start, &cmd, &mut events, encoding == Encoding::Gst(crate::hantro::ELEMENT), if hdr == Some(true) { &KMS_HDR } else { &COLOR }) => r?,
                            () = stopped(&mut ctl) => {
                                let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                                return Ok(None);
                            }
                        };
                        // The receiver's sound: only when its start has it (sound off, or refused, sends it none).
                        let target_sound = start.get("audio").is_some();
                        // Web receivers take media over their websocket; everything else gets UDP sockets.
                        let (video, audio) = if let Some(ws) = t.ws.clone() {
                            (
                                Arc::new(Tx::ws(KIND_VIDEO, ws.video, Some(idr.clone()))),
                                Arc::new(Tx::ws(KIND_AUDIO, ws.audio, None).with_red(t.red)),
                            )
                        } else if let Some(c) = t.cast.clone() {
                            (
                                Arc::new(Tx::cast(KIND_VIDEO, c.video)),
                                Arc::new(Tx::cast(KIND_AUDIO, c.audio.filter(|_| target_sound))),
                            )
                        } else if let Some(sink) = &t.sink {
                            (
                                Arc::new(Tx::with(KIND_VIDEO, Out::Sink(sink.media.clone()))),
                                Arc::new(Tx::with(KIND_AUDIO, Out::Sink(sink.media.clone()))),
                            )
                        } else {
                            let (vp, ap) = control::ready_ports(&ready)
                                .ok_or(format!("bad ready: {ready}"))?;
                            let io = |e: std::io::Error| format!("udp: {e}");
                            // A group: every member gets the streams of its role, each on its own sockets.
                            // Each receiver seals with the key of its own ready (PROTOCOL.md 4); one key serves both kinds.
                            let key = media_key(&ready)?;
                            let (mut vto, mut ato) = (Vec::new(), Vec::new());
                            let primary = group.as_ref().map(|g| g.primary.clone());
                            if primary.as_ref().is_none_or(|p| p.video()) {
                                vto.push((
                                    t.ifname.clone(),
                                    t.local,
                                    media_to(&t.ifname, t.address, vp),
                                    key.clone(),
                                    t.id.clone(),
                                ));
                            }
                            if primary.as_ref().is_none_or(|p| p.audio()) && target_sound {
                                ato.push((
                                    t.ifname.clone(),
                                    t.local,
                                    media_to(&t.ifname, t.address, ap),
                                    key,
                                    t.id.clone(),
                                ));
                            }
                            if let Some(g) = group.as_mut() {
                                let video_block = start["video"].clone();
                                let gid = g.id.clone();
                                let info = (gid.as_str(), g.timeline, g.mode, g.tolerance_ms);
                                for m in g.members.iter_mut() {
                                    let mut st = member_start(&video_block, &m.audio, info, &m.who);
                                    m.cmd.send(Cmd::Send(st.clone())).await.map_err(|_| {
                                        format!("{}: control channel closed", m.who.name)
                                    })?;
                                    let r = match await_ready_within(&mut m.events, MEMBER_ANSWER).await {
                                        Err(e) if e.starts_with(SOUND_REFUSED) => {
                                            m.audio = None;
                                            match start_without_sound(
                                                &m.who.name,
                                                &e,
                                                &mut st,
                                                &m.cmd,
                                                &mut m.events,
                                            )
                                            .await
                                            {
                                                Some(r) => r,
                                                None => Err(e),
                                            }
                                        }
                                        r => r,
                                    }
                                    .map_err(|e| format!("{}: {e}", m.who.name))?;
                                    let key = media_key(&r)
                                        .map_err(|e| format!("{}: {e}", m.who.name))?;
                                    if let (true, Some(vp)) =
                                        (m.who.video(), port_of(&r, "video_port"))
                                    {
                                        vto.push((
                                            m.ifname.clone(),
                                            m.local,
                                            media_to(&m.ifname, m.address, vp),
                                            key.clone(),
                                            m.who.id.clone(),
                                        ));
                                    }
                                    if let (true, true, Some(ap)) = (
                                        m.who.audio(),
                                        m.audio.is_some(),
                                        port_of(&r, "audio_port"),
                                    ) {
                                        ato.push((
                                            m.ifname.clone(),
                                            m.local,
                                            media_to(&m.ifname, m.address, ap),
                                            key,
                                            m.who.id.clone(),
                                        ));
                                    }
                                }
                            }
                            (
                                Arc::new(Tx::open_many(KIND_VIDEO, &vto, 40, false).map_err(io)?),
                                Arc::new(Tx::open_many(KIND_AUDIO, &ato, 48, t.red).map_err(io)?),
                            )
                        };
                        (ready, video, audio)
                    }
                };

                let pic = Picture {
                    buffered: t.sink.as_ref().is_some_and(|s| s.buffered),
                    codec,
                    size,
                    kbps,
                    profile: t.sink.as_ref().and_then(|s| s.profile),
                    steady: t.sink.is_some(),
                    fps: t
                        .sink
                        .as_ref()
                        .map(|s| s.fps)
                        .or(t.cast.as_ref().map(|c| c.fps))
                        .unwrap_or(FPS),
                    encoding,
                    hdr,
                };
                luch_proto::crash::set_tag("codec", codec);
                luch_proto::crash::set_tag(
                    "encoder",
                    &if t.kms {
                        ways.name(rung)
                    } else {
                        encoding.name(codec).to_string()
                    },
                );
                let (started, mut begun) = Start::failing_after(
                    test_show
                        .as_ref()
                        .map(|s| s.1)
                        .or_else(crate::ladder::fail_after),
                );
                let sound = SoundIn {
                    pcm,
                    tone,
                    alone: t.audio_only,
                    from,
                };
                let captured = capture_with(
                    (source.clone(), size, virtual_source, grouped, sound),
                    pic,
                    vpu.scaled,
                    (video.clone(), audio.clone(), idr.clone()),
                    started.clone(),
                )
                .await;
                let refused = match captured {
                    Ok((p, need_head, in_memory)) => {
                        let kms = if t.kms {
                            match spawn_kms(
                                video.clone(),
                                need_head.clone(),
                                pic,
                                p.clone(),
                                idr.clone(),
                                kms_dead.clone(),
                                started.clone(),
                            ) {
                                Ok(k) => Some(k),
                                Err(e) => {
                                    let _ = p.set_state(gst::State::Null);
                                    let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                                    return Err(e.into());
                                }
                            }
                        } else {
                            None
                        };
                        // Its first keyframe, a refusal before it, or a while without either (a still screen may send
                        // nothing on the portal's path): it has started then. Sound only has no picture to wait for.
                        if t.audio_only {
                            started.stop_waiting();
                        }
                        let wait = tokio::time::sleep(if t.kms {
                            KMS_START_WAIT
                        } else {
                            PORTAL_START_WAIT
                        });
                        tokio::pin!(wait);
                        let refused = loop {
                            tokio::select! {
                                _ = begun.changed() => {
                                    let now = begun.borrow().clone();
                                    match now {
                                        Begun::Refused(e) => break Some(e),
                                        Begun::Started => break None,
                                        // Started and broke at once: the show sees it as soon as it plays.
                                        Begun::Broke(_) => {
                                            begun.mark_changed();
                                            break None;
                                        }
                                        Begun::Waiting => {}
                                    }
                                }
                                _ = &mut wait => {
                                    started.stop_waiting();
                                    break None;
                                }
                                Some(why) = kms_died.recv() => {
                                    // luch-kms started again after a crash (kms_gone) that crashes again before its
                                    // first keyframe: the rung's, as a refusal (the GPU may still be recovering).
                                    let again = kms_again.is_some_and(|t| t.elapsed() < KMS_AGAIN_WITHIN)
                                        && crate::ladder::kms_crashed(&why);
                                    if crate::ladder::kms_refused(&why)
                                        || again
                                        || crate::ladder::kms_colour(&why).is_some()
                                    {
                                        break Some(why);
                                    }
                                    let _ = p.set_state(gst::State::Null);
                                    if let Some(k) = kms {
                                        k.stop();
                                    }
                                    let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                                    if group.is_none() && crate::ladder::kms_crashed(&why) {
                                        luch_proto::crash::error_with(
                                            "kms",
                                            "luch-kms crashed before its first picture",
                                            &[
                                                ("render_node", ways.node.clone()),
                                                ("node_gpu", crate::log::node_gpu(&ways.node)),
                                                ("codec", codec.to_string()),
                                                ("error", why.clone()),
                                            ],
                                        );
                                        return Err(kms_crash_end(why));
                                    }
                                    return Err(kms_end(why));
                                }
                                c = ctl.recv() => match c {
                                    Some(Ctl::Stop) | None => {
                                        let _ = p.set_state(gst::State::Null);
                                        if let Some(k) = kms {
                                            k.stop();
                                        }
                                        let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                                        return Ok(None);
                                    }
                                    Some(Ctl::Join(_, tx)) => {
                                        let _ = tx.send(Err("the show has not started yet".into()));
                                    }
                                    Some(Ctl::Leave(_, tx)) => {
                                        let _ = tx.send(Err("the show has not started yet".into()));
                                    }
                                    Some(Ctl::JoinAirPlay(_, tx)) => {
                                        let _ = tx.send(Err("the show has not started yet".into()));
                                    }
                                    Some(Ctl::Offset(..)) => {}
                                },
                            }
                        };
                        match refused {
                            None => {
                                break (
                                    ready, video, audio, pic, p, need_head, in_memory, kms, begun,
                                    started,
                                )
                            }
                            Some(e) => {
                                let _ = p.set_state(gst::State::Null);
                                if let Some(k) = kms {
                                    k.stop();
                                }
                                while kms_died.try_recv().is_ok() {}
                                e
                            }
                        }
                    }
                    Err(e) => match started.begun() {
                        Begun::Refused(w) => w,
                        _ if crate::ladder::portal_refused(&e) => e,
                        _ => {
                            let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                            return Err(e.into());
                        }
                    },
                };
                let name = ways.name(rung);
                // The same rung again in the picture's own colour, or in SDR when the encoder takes no HDR.
                let colour = crate::ladder::kms_colour(&refused);
                if colour.is_some() || (hdr == Some(true) && crate::ladder::kms_refused(&refused)) {
                    no_hdr |= colour.is_none();
                    hdr_now = colour == Some(true);
                    let why = if no_hdr { refused.as_str() } else { colour_words(hdr_now) };
                    eprintln!(
                        "{}",
                        crate::ladder::again_line(codec, (size.width, size.height), why)
                    );
                    continue;
                }
                match climb.refused(&name, &refused) {
                    Step::Next(_) => {
                        let next = climb.rung();
                        eprintln!(
                            "{}",
                            crate::ladder::refusal_line(
                                climb.refusals.last().unwrap(),
                                Some((next.codec, &ways.name(next)))
                            )
                        );
                        let next_size = t.sizes.as_ref().map_or(size, |s| shaped(s.of(next), shared));
                        eprintln!(
                            "{}",
                            crate::ladder::again_line(
                                next.codec,
                                (next_size.width, next_size.height),
                                &format!("{name} refused at start")
                            )
                        );
                    }
                    Step::End(words) => {
                        eprintln!(
                            "{}",
                            crate::ladder::refusal_line(climb.refusals.last().unwrap(), None)
                        );
                        report_refusals(&ways, path, &climb.refusals, "nothing: the show ended");
                        let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                        if t.kms && crate::ladder::kms_crashed(&refused) {
                            return Err(kms_crash_end(refused));
                        }
                        return Err(words.into());
                    }
                }
            }))
        }
        .await;
        let (
            ready,
            video,
            audio,
            pic,
            mut p,
            mut need_head,
            mut in_memory,
            mut kms,
            mut begun,
            mut started,
        ) = match climbed {
            Ok(Some(up)) => up,
            Ok(None) => break 'show Ok("stopped"),
            Err(e) => break 'show Err(e),
        };
        let (codec, encoding, size) = (pic.codec, pic.encoding, pic.size);
        // Which GPUs refuse what, even when the next rung took over (that is the point).
        if !climb.refusals.is_empty() {
            let took = format!("{} {}", codec, ways.name(climb.rung()));
            report_refusals(&ways, path, &climb.refusals, &took);
        }

        // The receiver's input comes back on the video flow (PROTOCOL.md 4i); nothing is injected before a grant. In a
        // group its socket is the target's own (the first video destination when the target shows the picture), and the
        // clock requests a receiver without sound sends there (4k) are answered by the same reader, once the pts clock
        // is there.
        let clock: Arc<std::sync::OnceLock<crate::sync::Now>> = Arc::default();
        let input_dest = video.first().filter(|d| d.member == t.id);
        let input_sock = input_dest.as_ref().map(|d| &d.sock);
        let mut shown: Option<crate::display::Shown> = None;
        let mut input = match (&t.input, input_sock) {
            (Some(_), Some(sock)) if wants_input && crate::input::mode() != "off" => {
                use crate::input::{inject::Injector, map::Geometry};
                let remote = portal.0.as_ref().and_then(Capture::remote);
                let uinput = crate::input::mode() != "portal" && crate::input::uinput::allowed();
                // The X server's own input (XTest) for its picture, and for the fast mode's on an X11 desktop,
                // whose portal (if any) has no RemoteDesktop: where the shown area is, and its size.
                let x11_input =
                    if matches!(crate::input::mode(), "portal" | "uinput") || remote.is_some() {
                        None
                    } else if let Some(g) = &x11_grab {
                        Some((g.what, g.size))
                    } else if t.kms && crate::x11::session() {
                        tokio::task::spawn_blocking(|| crate::x11::Display::open().ok()?.biggest())
                            .await
                            .ok()
                            .flatten()
                            .map(|m| {
                                let area = crate::x11::Grabbed::Area {
                                    x: m.x,
                                    y: m.y,
                                    w: m.w,
                                    h: m.h,
                                };
                                (area, (m.w, m.h))
                            })
                    } else {
                        None
                    };
                let xtest = match x11_input {
                    Some((what, _)) => {
                        let picture = (size.width, size.height);
                        tokio::task::spawn_blocking(move || crate::x11::XTest::open(what, picture))
                            .await
                            .ok()
                            .flatten()
                    }
                    None => None,
                };
                // The monitor shown: what an absolute uinput device is given, and what the points are fractions of.
                shown = if t.kms {
                    crate::display::biggest_monitor().await
                } else if let Some(r) = remote.as_ref().filter(|_| uinput) {
                    crate::display::monitor_at(r.position, r.size).await
                } else {
                    None
                };
                let geo = match (&remote, &nv) {
                    // XTest takes fractions of the shown area; the picture may have bars around it.
                    (None, _) if xtest.is_some() => {
                        let (w, h) = x11_input.map(|i| i.1).unwrap_or((size.width, size.height));
                        Geometry::alone(w as f64, h as f64)
                            .fitted((size.width, size.height), (w, h))
                    }
                    (Some(r), _) => Geometry::from_stream(
                        r.position,
                        r.size,
                        (size.width, size.height),
                        shown.as_ref().map(|m| m.layout),
                    ),
                    (None, Some(n)) => niri_outputs()
                        .await
                        .and_then(|v| crate::input::map::niri_geometry(&v, &n._output.0))
                        .unwrap_or_else(|| Geometry::alone(size.width as f64, size.height as f64)),
                    // The fast mode: luch-kms takes the biggest monitor and fits it in the picture at its own shape.
                    (None, None) if t.kms => match &shown {
                        Some(m) => of_shown(m, size),
                        None => Geometry::alone(size.width as f64, size.height as f64),
                    },
                    (None, None) => Geometry::alone(size.width as f64, size.height as f64),
                };
                // Sealed input when the receiver can seal it and the session's media is sealed (PROTOCOL.md 4i).
                let seal = t
                    .input
                    .as_ref()
                    .filter(|cfg| cfg.receiver_seals)
                    .and_then(|_| media_key(&ready).ok().flatten())
                    .and_then(|k| Seal::new(&k));
                let on_demand = remote.is_none()
                    && !uinput
                    && xtest.is_none()
                    && t.kms
                    && crate::input::mode() != "uinput";
                let cannot = (!on_demand)
                    .then(|| {
                        crate::input::Cannot::of(
                            crate::input::mode(),
                            remote.as_ref().map(|r| r.devices),
                            uinput || xtest.is_some(),
                            t.source == SourceType::WINDOW && on_kde(),
                        )
                    })
                    .flatten();
                let mut injector = Injector::new(remote, uinput, geo);
                injector.set_xtest(xtest);
                // GNOME needs it only where there are several monitors: its setting stays after the show.
                if let Some(m) = shown
                    .clone()
                    .filter(|m| uinput && (m.screen.edid.is_none() || m.layout != m.screen.area))
                {
                    injector.on_screen(m);
                }
                let going_on = carried.filter(|_| same_start);
                match crate::input::Input::start_with(
                    sock,
                    injector,
                    clock.clone(),
                    seal,
                    going_on.map(|c| c.token),
                    going_on.and_then(|c| c.last_seq),
                ) {
                    // The fast mode takes its picture without the portal, and without a writable /dev/uinput nothing
                    // injects: a RemoteDesktop session is opened for the input alone once the person allows it.
                    Ok(mut i) if on_demand => {
                        i.portal_on_demand();
                        Some(i)
                    }
                    Ok(mut i) => {
                        i.cannot(cannot);
                        Some(i)
                    }
                    Err(e) => {
                        eprintln!("[luchd] input: {e}");
                        None
                    }
                }
            }
            _ => None,
        };
        // The rung before had the person's answer (or a question open): it goes on here, the portal opened for it too.
        if let (Some(i), Some(c)) = (input.as_mut(), carried.take()) {
            if let Some(p) = input_portal
                .as_ref()
                .filter(|_| i.needs_portal() && c.answered.is_some())
            {
                i.attach(p.0.clone(), portal_geo(&p.0, size, shown.as_ref()));
            }
            if let Some(m) = i.take_over(c, !same_start) {
                let _ = cmd.send(Cmd::Send(m)).await;
            }
        } else if let (Some(i), Some(cfg)) = (input.as_mut(), &t.input) {
            if cfg.always && i.needs_portal() {
                // The "always" opens its session now: a request meanwhile waits for it, nobody is asked.
                i.asking();
                let tx = answer_tx.clone();
                tokio::spawn(async move {
                    hand_answer(&tx, with_input_portal(crate::input::Answer::Always).await).await;
                });
            } else if let Some(grant) = i.remembered(cfg.always) {
                let _ = cmd.send(Cmd::Send(grant)).await;
            }
        }

        if group.is_some() {
            // The pts clock is the pipeline's running time, the clock every pts here is on.
            let pc = p.clone();
            let now: crate::sync::Now =
                Arc::new(move || pc.current_running_time().map(|t| t.useconds()));
            let _ = clock.set(now.clone());
            video.answer_clock(now.clone(), input.is_some());
            audio.answer_clock(now, false);
            video.start_timeline();
            audio.start_timeline();
        }
        // The capture built again mid-show (with the frames in memory, after its format was lost): this rung's, its
        // encoder watched as before (`started`).
        // `shown`: the portal's stream it was built from, or a new one the portal gave after it would not start again.
        let start_capture = |shown: Option<VideoIn>, in_memory: bool, started: Arc<Start>| {
            capture_with(
                (
                    shown,
                    size,
                    virtual_source,
                    grouped,
                    SoundIn {
                        pcm,
                        tone,
                        alone: t.audio_only,
                        from,
                    },
                ),
                pic,
                in_memory,
                (video.clone(), audio.clone(), idr.clone()),
                started,
            )
        };
        // A group's members: their events in one stream, tagged with the member's number (1..; 0 is the target).
        let (member_tx, mut member_rx) = mpsc::channel::<(usize, Value)>(64);
        let mut gs = group.take().map(|g| GroupState::new(g, member_tx));
        // Its AirPlay members: their sound off the tee, at the group's moments (airplay/group.rs).
        let mut speakers = crate::airplay::group::Speakers::default();
        if let Some(g) = gs.as_mut() {
            for sp in std::mem::take(&mut first_speakers) {
                let (name, k) = (sp.who.name.clone(), g.add_speaker(sp.who.clone()));
                if let Err(e) = speakers.add(&p, k, sp, g.events.clone()) {
                    eprintln!("[luchd] {name}: cannot play in the group: {e}");
                    if let Some(id) = g.leave(k, &video, &audio) {
                        let _ = t.left.send(id);
                    }
                }
            }
        }
        // Receivers joining the running group, once they answered their start.
        let (joined_tx, mut joined) = mpsc::channel::<Joined>(4);
        let video_block = start["video"].clone();
        // The target is in the session until it leaves a group that plays on without it.
        let mut primary_in = true;
        // Placed once a session: a rung after a break mid-show shows on the same virtual monitor.
        if let (None, Some(layout)) = (&virtual_monitor, &layout) {
            match layout.place_new_right(size, t.virtual_scale).await {
                Ok(connector) => virtual_monitor = Some(connector),
                Err(e) => {
                    let _ = p.set_state(gst::State::Null);
                    let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                    break 'show Err(e.into());
                }
            }
        }
        drop(virtual_setup.take());
        eprintln!(
            "[luchd] mirroring to {} ({}): {}",
            t.name,
            t.address,
            if t.audio_only {
                "sound only".to_string()
            } else if t.kms {
                "fast (luch-kms)".to_string()
            } else if t.niri_virtual {
                "virtual (niri)".to_string()
            } else if let Some(g) = &x11_grab {
                format!("X11 {}, {}", g.name, encoding.name(codec))
            } else {
                format!("portal {:?}, {}", t.source, encoding.name(codec))
            }
        );
        // This computer's part of a group: its sound played here as late as the receivers play it.
        let mut local = gs.as_ref().map(|_| crate::in_step::Local::default());
        if let Some(l) = local.as_mut() {
            l.follow(&p);
        }

        let mut bus = p.bus().unwrap().stream();
        let mut restarts = Restarts::default();
        let mut sound_restarts = Restarts::default();
        let mut second = tokio::time::interval(Duration::from_secs(1));
        // This rung's first picture (ladder::FirstFrame): nudged, then broken when none comes with the screen drawn.
        let rung_from = std::time::Instant::now();
        let mut first = crate::ladder::FirstFrame::new(0);
        let mut deadline = tokio::time::interval(Duration::from_millis(250));
        // Said once, that this rung's first picture went out (only its absence was said before: LUCH-7T/7U's log could
        // not tell whether a picture was shown).
        let mut said_first = false;
        // Plasma's DMA-BUFs once looked at for a picture of one colour: KWin 6.8 on Intel fails to draw into some
        // ("GL_FRAMEBUFFER_INCOMPLETE_ATTACHMENT"), and the TV showed black with no error anywhere (luch-linux #48).
        let mut black_from: Option<std::time::Instant> = None;
        let mut looked = t.kms
            || t.audio_only
            || in_memory
            || gs.is_some()
            || encoding != Encoding::Va
            || !on_kde();
        // The words of an encoder that broke mid-show (ladder.rs): the show goes on with the next rung.
        let mut broke: Option<String> = None;
        // luch-kms crashed mid-show and starts again at this rung (kms_gone).
        let mut crashed: Option<String> = None;
        // The screen turned into the other shape: the show starts again at it (turn_restarts).
        let mut turned: Option<Size> = None;
        // The fast mode's picture became HDR, or SDR again: the show starts again in it (ladder::kms_colour).
        let mut recoloured: Option<bool> = None;
        let (mut rtt, mut rx_stats) = (Value::Null, Value::Null);
        // From where the stream is: a rung that goes on in it mid-show does not count the frames before as its own.
        let (mut last_frames, mut last_bytes, mut last_lat) = (
            video.seq.load(Ordering::Relaxed) as u64,
            video.bytes.load(Ordering::Relaxed),
            video.lat_sum.load(Ordering::Relaxed),
        );
        let why = loop {
            tokio::select! {
                _ = deadline.tick(), if !t.audio_only && !started.pictured() => {
                    // Pictures go in where the encoder is seen to get them (wire's FFmpeg encoders count them, a probe
                    // on GStreamer's sees the first); luch-kms grabs the scanout itself, once it is prepared.
                    let fed = started.given()
                        || (t.kms
                            && crate::ladder::kms_counts(
                                kms.as_ref().is_none_or(|k| k.ready()),
                                rung_from.elapsed(),
                            ));
                    let ms = rung_from.elapsed().as_millis() as u64;
                    let drawn = screen_state.off() != Some(true);
                    let verdict = first.quiet(ms, drawn && fed);
                    // Fed and silent: the next rung now, not after every nudge (LUCH-7V).
                    if let Some(why) = crate::ladder::starved(started.unpictured(), ms).filter(|_| drawn) {
                        started.no_first_frame(&why);
                    } else {
                        match verdict {
                            crate::ladder::Verdict::Fine => {}
                            crate::ladder::Verdict::Nudge => {
                                eprintln!("[luchd] {}: no first picture from {} after {} ms: a keyframe asked for", t.name, encoding.name(codec), ms);
                                match (encoding, p.by_name("venc")) {
                                    // GStreamer's encoder is asked directly: luchd's own request is served only as a
                                    // picture comes out of it.
                                    (Encoding::Gst(_), Some(venc)) => {
                                        venc.send_event(
                                            gstreamer_video::UpstreamForceKeyUnitEvent::builder()
                                                .all_headers(true)
                                                .build(),
                                        );
                                    }
                                    _ => idr.nudge(),
                                }
                                if let Some(k) = &kms {
                                    k.kick();
                                }
                            }
                            crate::ladder::Verdict::Broken => started.no_first_frame(&format!(
                                "no first picture in {} s with the screen on, {} nudges unanswered",
                                ms / 1000,
                                crate::ladder::NUDGES
                            )),
                        }
                    }
                }
                _ = second.tick() => {
                    if !looked && started.pictured() {
                        let since = *black_from.get_or_insert_with(std::time::Instant::now);
                        if since.elapsed() < BLACK_FOR {
                            // Asked again, so that a picture drawn meanwhile makes a keyframe of its own.
                            idr.request();
                        } else {
                            looked = true;
                            if started.flat(u64::from(size.width) * u64::from(size.height)) {
                                eprintln!("[luchd] {}: the compositor's DMA-BUFs show one colour; building the capture with the frames in memory", t.name);
                                let _ = p.set_state(gst::State::Null);
                                let _ = drain_bus(&mut bus);
                                go_on(&video, &audio);
                                let (s, b) = Start::started(&started);
                                (started, begun) = (s, b);
                                first = crate::ladder::FirstFrame::new(rung_from.elapsed().as_millis() as u64);
                                match start_capture(source.clone(), true, started.clone()).await {
                                    Ok((np, nh, mem)) => {
                                        (p, need_head, in_memory) = (np, nh, mem);
                                        bus = p.bus().unwrap().stream();
                                        idr.request();
                                        need_head.store(true, Ordering::Relaxed);
                                    }
                                    Err(e) => {
                                        if primary_in {
                                            let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                                        }
                                        break Err(e.into());
                                    }
                                }
                            }
                        }
                    }
                    if !said_first && !t.audio_only && started.pictured() {
                        said_first = true;
                        eprintln!(
                            "[luchd] {}: first picture out of {} within {} ms",
                            t.name,
                            encoding.name(codec),
                            rung_from.elapsed().as_millis()
                        );
                    }
                    // Sender-side numbers, once a second: to the receiver (for its on-screen overlay) and to D-Bus.
                    let frames = video.seq.load(Ordering::Relaxed) as u64;
                    let bytes = video.bytes.load(Ordering::Relaxed);
                    let lat = video.lat_sum.load(Ordering::Relaxed);
                    let df = frames - last_frames;
                    let host_ms = if df > 0 { (lat - last_lat) as f64 / df as f64 / 10.0 } else { 0.0 };
                    let mbps = (bytes - last_bytes) as f64 * 8.0 / 1e6;
                    (last_frames, last_bytes, last_lat) = (frames, bytes, lat);
                    if started.pictured() {
                        first.frame();
                    }
                    let capture = capture_shows(screen_state.off(), t.source == SourceType::WINDOW, t.audio_only);
                    let sender = luch_proto::msg::SenderStats {
                        rtt_ms: Some(rtt.as_f64()),
                        host_ms: Some(round1(host_ms)),
                        fps: Some(df as f64),
                        mbps: Some(round1(mbps)),
                        encoder: Some(encoding.name(codec).into()),
                        res: Some(format!("{}x{}", size.width, size.height)),
                        // To the receiver whether there is one (sender_stats.json); to D-Bus below its connector.
                        virtual_monitor: Some(virtual_monitor.is_some()),
                        capture: capture.map(String::from),
                    };
                    let sender = sender_value(&sender);
                    if primary_in {
                        let _ = cmd.send(Cmd::Send(sender.clone())).await;
                    }
                    for c in gs.iter().flat_map(|g| g.others()) {
                        let _ = c.send(Cmd::Send(sender.clone())).await;
                    }
                    // Rough glass-to-glass estimate without the display: capture+encode + one-way network + decode.
                    let sent = host_ms + rtt.as_f64().unwrap_or(0.0) / 2.0;
                    let est = whole_delay(sent, &rx_stats).map(round1);
                    let mut all = json!({"sender": sender, "receiver": rx_stats, "est_ms": est, "sent_ms": round1(sent), "idr": idr.counters()});
                    // The GNOME extension draws the pointer on the virtual monitor by its connector (cursor.js).
                    all["sender"]["virtual_monitor"] = json!(virtual_monitor);
                    if let Some(g) = gs.as_mut() {
                        if let Some(l) = local.as_mut() {
                            l.follow(&p);
                        }
                        all["group"] = tick_group(g, &speakers, &video, &audio, local.as_ref().and_then(|l| l.need()));
                        all["group"]["sound_only"] = json!(t.audio_only);
                        if let Some(l) = local.as_mut() {
                            all["group"]["local"] = l.apply(g.d.1);
                        }
                        for (k, offset) in g.offsets_to_send() {
                            let msg = Cmd::Send(json!({"t": "offset", "ms": offset}));
                            match g.cmd(k) {
                                Some(c) => { let _ = c.send(msg).await; }
                                None if k == 0 && primary_in => { let _ = cmd.send(msg).await; }
                                None => {}
                            }
                        }
                    }
                    *stats.lock().unwrap() = all;
                }
                c = ctl.recv() => match c {
                    Some(Ctl::Join(mut m, reply)) => {
                        let Some(g) = gs.as_ref() else {
                            let _ = reply.send(Err("not playing in a group".into()));
                            continue;
                        };
                        if g.find(&m.who.id).is_some() {
                            let _ = reply.send(Err(format!("{} is in the group already", m.who.name)));
                            continue;
                        }
                        match join_role(&m.who.role, &m.who.name, t.audio_only, codec, &m.shows) {
                            Ok(role) => m.who.role = role,
                            Err(e) => {
                                let _ = reply.send(Err(e));
                                continue;
                            }
                        }
                        // Sound in the session's format, or none for a member that does not play it.
                        m.audio = crate::limits::in_codec(m.audio.take(), t.sound, &m.plays);
                        // Its start, with the group's timeline; the session plays on while it answers.
                        let start = member_start(&video_block, &m.audio, g.info(), &m.who);
                        let tx = joined_tx.clone();
                        tokio::spawn(async move {
                            let mut start = start;
                            let r = match m.cmd.send(Cmd::Send(start.clone())).await {
                                Ok(()) => match await_ready(&mut m.events).await {
                                    Err(e) if e.starts_with(SOUND_REFUSED) => {
                                        m.audio = None;
                                        let (name, cmd) = (m.who.name.clone(), m.cmd.clone());
                                        start_without_sound(&name, &e, &mut start, &cmd, &mut m.events)
                                            .await
                                            .unwrap_or(Err(e))
                                    }
                                    r => r,
                                },
                                Err(_) => Err("control channel closed".into()),
                            };
                            let _ = tx.send((m, r, reply)).await;
                        });
                    }
                    Some(Ctl::Leave(id, reply)) => {
                        let Some(g) = gs.as_mut() else {
                            let _ = reply.send(Err("not playing in a group".into()));
                            continue;
                        };
                        let Some(k) = g.find(&id) else {
                            let _ = reply.send(Err(format!("{id} is not in this group")));
                            continue;
                        };
                        let stop = Cmd::Send(json!({"t": "stop"}));
                        let _ = match g.cmd(k) {
                            _ if speakers.has(k) => {
                                speakers.remove(k);
                                Ok(())
                            }
                            Some(c) => c.send(stop).await,
                            None => cmd.send(stop).await,
                        };
                        if let Some(id) = g.leave(k, &video, &audio) {
                            eprintln!("[luchd] {id} left the group");
                            let _ = t.left.send(id);
                        }
                        if k == 0 {
                            primary_in = false;
                            input = None;
                        }
                        let last = g.playing() == 0;
                        let _ = reply.send(Ok(last));
                        if last {
                            break Ok("the last receiver left the group");
                        }
                    }
                    Some(Ctl::JoinAirPlay(sp, reply)) => {
                        let Some(g) = gs.as_mut() else {
                            let _ = reply.send(Err("not playing in a group".into()));
                            continue;
                        };
                        if g.find(&sp.who.id).is_some() {
                            let _ = reply.send(Err(format!("{} is in the group already", sp.who.name)));
                            continue;
                        }
                        // It plays from the next second's D on, which its own need is part of already.
                        let (name, k) = (sp.who.name.clone(), g.add_speaker(sp.who.clone()));
                        match speakers.add(&p, k, sp, g.events.clone()) {
                            Ok(()) => {
                                eprintln!("[luchd] {name} joined the group (AirPlay, audio)");
                                let _ = reply.send(Ok(()));
                            }
                            Err(e) => {
                                g.leave(k, &video, &audio);
                                let _ = reply.send(Err(format!("{name}: {e}")));
                            }
                        }
                    }
                    Some(Ctl::Offset(id, ms)) => {
                        let Some(g) = gs.as_mut() else { continue };
                        let Some(k) = g.find(&id) else { continue };
                        g.offsets[k].0 = ms;
                        if speakers.has(k) {
                            speakers.set_delay(k, g.d.1, ms);
                        } else {
                            let msg = Cmd::Send(json!({"t": "offset", "ms": ms}));
                            match g.cmd(k) {
                                Some(c) => { let _ = c.send(msg).await; }
                                None if k == 0 && primary_in => { let _ = cmd.send(msg).await; }
                                None => {}
                            }
                        }
                    }
                    Some(Ctl::Stop) | None => {
                        if primary_in {
                            let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                        }
                        break Ok("stopped");
                    }
                },
                Some((m, ready, reply)) = joined.recv() => {
                    let name = m.who.name.clone();
                    let Some(g) = gs.as_mut() else { continue };
                    let opened = ready.and_then(|r| {
                        let seal = || media_key(&r).map(|k| k.as_deref().and_then(Seal::new));
                        let io = |e: std::io::Error| format!("udp: {e}");
                        let mut new = Vec::new();
                        if let (true, Some(vp)) = (m.who.video(), port_of(&r, "video_port")) {
                            let d = Dest::open(&m.ifname, m.local, media_to(&m.ifname, m.address, vp), 40, seal()?).map_err(io)?;
                            new.push(video.join(d.of_member(&m.who.id)));
                        }
                        if let (true, true, Some(ap)) = (m.who.audio(), m.audio.is_some(), port_of(&r, "audio_port")) {
                            let d = Dest::open(&m.ifname, m.local, media_to(&m.ifname, m.address, ap), 48, seal()?).map_err(io)?;
                            new.push(audio.join(d.of_member(&m.who.id).with_red(t.red && m.red)));
                        }
                        Ok(new)
                    });
                    match opened {
                        Ok(new) => {
                            if let Some(now) = clock.get() {
                                new.iter().for_each(|d| answer_clock_on(d, now.clone()));
                            }
                            // It starts from the next keyframe and OpusHead, which every member gets anew.
                            if m.who.video() {
                                idr.request();
                                if let Some(k) = &kms {
                                    k.kick();
                                }
                            }
                            need_head.store(true, Ordering::Relaxed);
                            eprintln!("[luchd] {name} joined the group ({})", m.who.role);
                            g.add(m.who, m.cmd, m.events);
                            let _ = reply.send(Ok(()));
                        }
                        Err(e) => {
                            video.drop_member(&m.who.id);
                            audio.drop_member(&m.who.id);
                            let _ = m.cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                            let _ = reply.send(Err(format!("{name}: {e}")));
                        }
                    }
                }
                Some((a, opened)) = answers.recv(), if primary_in => {
                    if let Some(i) = input.as_mut() {
                        // The fast mode's RemoteDesktop session for this answer: what it gives, if it opened.
                        let devices = opened.as_ref().map(|p| p.0.devices);
                        if let Some(p) = opened {
                            i.attach(p.0.clone(), portal_geo(&p.0, size, shown.as_ref()));
                            // One RemoteDesktop session at a time: one opened before this answer is closed.
                            if let Some((old, _fd)) = input_portal.replace(p) {
                                let _ = old.session.close().await;
                            }
                        }
                        let m = i.answer(a);
                        // A yes that came out a no: the session did not open, or opened without any device. The
                        // person who allowed it is told why, not left with a receiver that does nothing.
                        if let Some(why) = crate::input::Cannot::of_answer(a, &m, devices) {
                            if let Some(cfg) = &t.input {
                                if why == crate::input::Cannot::InteractionOff {
                                    if let Ok(dir) = crate::config_dir() {
                                        crate::input::portal::forget(SourceType::MONITOR, &dir);
                                    }
                                }
                                tell_cannot(cfg.dbus.clone(), &t.name, why);
                            }
                        }
                        let _ = cmd.send(Cmd::Send(m)).await;
                    } else if let Some((r, _fd)) = opened {
                        // No input in this rung (it would not start): the session opened for it goes.
                        let _ = r.session.close().await;
                    }
                    if a == crate::input::Answer::Always {
                        crate::save_choice(crate::input::ask::CHOICES_FILE, &t.id, "always");
                    }
                }
                ev = events.recv(), if primary_in => match ev {
                    Ok(v) if v["t"] == "keyframe" => {
                        idr.request();
                        if let Some(k) = &kms {
                            k.kick();
                        }
                    }
                    Ok(v) if v["t"] == "stats" => {
                        if let Some(g) = gs.as_mut() {
                            g.report(0, &v);
                        }
                        rx_stats = v;
                    }
                    Ok(v) if v["t"] == "input_request" => {
                        use crate::input::Step;
                        match (input.as_mut().map(|i| i.request()), &t.input) {
                            (Some(Step::Reply(m)), cfg) => {
                                let _ = cmd.send(Cmd::Send(m)).await;
                                // Nothing can inject here: the person is told why, not left with a receiver whose
                                // keys and mouse do nothing.
                                if let (Some(why), Some(cfg)) = (input.as_mut().and_then(|i| i.untold()), cfg) {
                                    if why == crate::input::Cannot::InteractionOff {
                                        if let Ok(dir) = crate::config_dir() {
                                            crate::input::portal::forget(t.source, &dir);
                                        }
                                    }
                                    tell_cannot(cfg.dbus.clone(), &t.name, why);
                                }
                            }
                            (Some(Step::Ask), Some(cfg)) => {
                                let (dbus, name, tx) = (cfg.dbus.clone(), t.name.clone(), answer_tx.clone());
                                let devices: Vec<String> = v["devices"].as_array().into_iter().flatten()
                                    .filter_map(|d| d.as_str().map(String::from)).collect();
                                let portal = input.as_ref().is_some_and(|i| i.needs_portal());
                                tokio::spawn(async move {
                                    let a = crate::input::ask::ask(
                                        &dbus,
                                        &crate::input::panel::PANEL,
                                        &name,
                                        &devices,
                                        crate::input::ask::TIMEOUT,
                                        tx.closed(),
                                    )
                                    .await;
                                    // The show ended while the person answered: no session to open for it.
                                    let answer = if portal && a != crate::input::Answer::No && !tx.is_closed() {
                                        with_input_portal(a).await
                                    } else {
                                        (a, None)
                                    };
                                    hand_answer(&tx, answer).await;
                                });
                            }
                            (Some(_), _) => {}
                            (None, _) => {
                                let _ = cmd.send(Cmd::Send(json!({"t": "input", "grant": "no"}))).await;
                            }
                        }
                    }
                    Ok(v) if v["t"] == "_rtt" => rtt = json!(round1(v["ms"].as_f64().unwrap_or(0.0))),
                    Ok(v) if v["t"] == "stop" => {
                        eprintln!("[luchd] {}: receiver sent {v}", t.name);
                        let Some(g) = gs.as_mut() else { break Ok(crate::limits::stop_reason(&v)) };
                        // In a group the others play on without it.
                        if let Some(id) = g.leave(0, &video, &audio) {
                            let _ = t.left.send(id);
                        }
                        (primary_in, input) = (false, None);
                        if g.playing() == 0 {
                            break Ok(crate::limits::stop_reason(&v));
                        }
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => {
                        let Some(g) = gs.as_mut() else { break Ok("control channel closed") };
                        if let Some(id) = g.leave(0, &video, &audio) {
                            let _ = t.left.send(id);
                        }
                        (primary_in, input) = (false, None);
                        if g.playing() == 0 {
                            break Ok("control channel closed");
                        }
                    }
                },
                Some((k, v)) = member_rx.recv() => match v["t"].as_str() {
                    Some("keyframe") => {
                        idr.request();
                        if let Some(k) = &kms {
                            k.kick();
                        }
                    }
                    Some("stats") => {
                        if let Some(g) = gs.as_mut() {
                            g.report(k, &v);
                        }
                    }
                    Some("stop") | Some("_closed") => {
                        // A member left by itself: the others go on without it; the last one out ends the group.
                        speakers.remove(k);
                        let Some(g) = gs.as_mut() else { continue };
                        if let Some(id) = g.leave(k, &video, &audio) {
                            eprintln!("[luchd] group member {id} left: {v}");
                            let _ = t.left.send(id);
                        }
                        if g.playing() == 0 {
                            break Ok("the last receiver left the group");
                        }
                    }
                    _ => {}
                },
                Ok(()) = begun.changed() => {
                    if let Begun::Broke(e) = begun.borrow_and_update().clone() {
                        broke = Some(e);
                        break Ok("its encoder broke");
                    }
                }
                Some(why) = kms_died.recv() => {
                    match kms_gone(&why, gs.is_some(), &mut kms_again, std::time::Instant::now()) {
                        KmsGone::Broke => {
                            broke = Some(why);
                            break Ok("its encoder broke");
                        }
                        KmsGone::Colour(hdr) => {
                            recoloured = Some(hdr);
                            break Ok("the picture's colour changed");
                        }
                        KmsGone::Again => {
                            crashed = Some(why);
                            break Ok("luch-kms crashed");
                        }
                        KmsGone::End => {}
                    }
                    if primary_in {
                        let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                    }
                    break Err(kms_end(why));
                }
                msg = bus.next() => match msg.as_ref().map(|m| m.view()) {
                    Some(gst::MessageView::Error(err))
                        if !t.kms && gs.is_none() && format_lost(err) && on_error(err) != OnError::Sound && restarts.allow(std::time::Instant::now()) =>
                    {
                        // The portal's stream changed its format (a window resized, an on-screen keyboard came up) and
                        // pipewiresrc did not agree on the new one: the same stream, started again, negotiates afresh.
                        // A group is left to end: its timeline is the pipeline's running time, which starts over here.
                        eprintln!("[luchd] {}: capture lost its format ({}), starting it again", t.name, err.error());
                        let _ = p.set_state(gst::State::Null);
                        // What the stopped run still said (pipewiresrc's "Internal data stream error" after its
                        // "unhandled format") is of it, not of the restarted one: it ended the show it had just saved.
                        let stale = drain_bus(&mut bus);
                        if stale > 0 {
                            eprintln!("[luchd] {}: {stale} messages of the stopped capture left behind", t.name);
                        }
                        // Its running time starts over with it, built again or not: the pts go on from the last.
                        go_on(&video, &audio);
                        let restarted = p.set_state(gst::State::Playing);
                        let lost = format!("pipeline: {} ({:?})", err.error(), err.debug());
                        first = crate::ladder::FirstFrame::new(rung_from.elapsed().as_millis() as u64);
                        let after = after_format_lost(restarted.is_ok(), in_memory);
                        if after == AfterLoss::Plays {
                            idr.request();
                        } else {
                            let _ = p.set_state(gst::State::Null);
                            let why = restarted.err().map(|e| e.to_string()).unwrap_or_default();
                            // It would not start again in that format (LUCH-2R): built anew, the frames in memory.
                            let built = if after == AfterLoss::InMemory {
                                eprintln!("[luchd] {}: the capture would not start again ({why}); building it with the frames in memory", t.name);
                                let (s, b) = Start::started(&started);
                                (started, begun) = (s, b);
                                // Its first picture is waited for from now, not from before the rebuild.
                                first = crate::ladder::FirstFrame::new(rung_from.elapsed().as_millis() as u64);
                                start_capture(source.clone(), true, started.clone())
                                    .await
                                    .map_err(|e| format!("{lost}; built again in memory: {e}"))
                            } else {
                                Err(format!("{lost}; restart: {why}"))
                            };
                            // The compositor's stream itself took no one any more (LUCH-BM: its port refused every format,
                            // "error set output format: -22"; LUCH-B6: it would not start again): a new one from the
                            // portal, its kept choice restoring the same screen without a dialog, the frames in memory.
                            let built = match built {
                                Err(e) if portal_again(source.as_ref(), &portal.0) => {
                                    eprintln!("[luchd] {}: {e}; asking the portal for the screen again", t.name);
                                    match stream_again(t.source).await {
                                        Ok(c) => {
                                            source = Some(c.video_in());
                                            // The dead stream's session closed, but not a RemoteDesktop one: the
                                            // receiver's input goes on through it.
                                            let old = if matches!(portal.0, Some(Capture::Cast(..))) {
                                                portal.0.replace(c)
                                            } else {
                                                again.0.replace(c)
                                            };
                                            if let Some(old) = old {
                                                old.close().await;
                                            }
                                            let (s, b) = Start::started(&started);
                                            (started, begun) = (s, b);
                                            // Its first picture is waited for from now, not from before the rebuild.
                                            first = crate::ladder::FirstFrame::new(rung_from.elapsed().as_millis() as u64);
                                            start_capture(source.clone(), true, started.clone())
                                                .await
                                                .map_err(|e2| format!("{e}; with the portal's new stream: {e2}"))
                                        }
                                        Err(pe) => Err(format!("{e}; the portal again: {pe}")),
                                    }
                                }
                                r => r,
                            };
                            match built {
                                Ok((np, nh, mem)) => {
                                    (p, need_head, in_memory) = (np, nh, mem);
                                    bus = p.bus().unwrap().stream();
                                    idr.request();
                                    need_head.store(true, Ordering::Relaxed);
                                }
                                Err(e) => {
                                    if primary_in {
                                        let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                                    }
                                    break Err(e.into());
                                }
                            }
                        }
                    }
                    Some(gst::MessageView::Error(err)) if on_error(err) == OnError::Sound => {
                        // The picture goes on. The sound is started again a few times; meanwhile, and for good after
                        // that, the receivers get silence in its place (keep_even), so their playout keeps its timing.
                        let e = format!("{} ({:?})", err.error(), err.debug());
                        if !sound_is_now(&p, err) {
                            // From a capture replaced by silence already.
                        } else if !sound_came(&p) {
                            // It never recorded anything: there is nothing here to record (a desktop without sound,
                            // a VM), as at the start (first_picture), only found out later. Nobody's failure.
                            if t.audio_only {
                                if primary_in {
                                    let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                                }
                                luch_proto::crash::set_extra("journal", &crate::log::sound_journal());
                                break Err(pipeline_error(err).into());
                            }
                            if silence_for_sound(&p, true) {
                                eprintln!("[luchd] {}: the sound's capture did not start ({e}): the picture goes on, with silence for its sound", t.name);
                            } else {
                                eprintln!("[luchd] {}: the sound's capture did not start ({e}): the picture goes on without sound", t.name);
                            }
                        } else if sound_restarts.allow(std::time::Instant::now()) && {
                            if heal_cast_sink() {
                                eprintln!("[luchd] sound: the sound server started again without {CAST_SINK}: made it again");
                            }
                            restart_sound(&p)
                        } {
                            eprintln!("[luchd] {}: the sound's capture failed ({e}); started it again", t.name);
                        } else if t.audio_only {
                            // A sound-only show has nothing left to show (its capture's end is kept from the branch:
                            // keep_sound_open).
                            if primary_in {
                                let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                            }
                            luch_proto::crash::set_extra("journal", &crate::log::sound_journal());
                            break Err(pipeline_error(err).into());
                        } else {
                            eprintln!("[luchd] {}: the sound's capture failed ({e}); the picture goes on without sound", t.name);
                            // For good: reported, with what PipeWire's journal says (the reason is there).
                            luch_proto::crash::error_with(
                                "sound",
                                &format!("the sound's capture failed for good: {e}"),
                                &[("journal", crate::log::sound_journal())],
                            );
                        }
                    }
                    // The portal's encoder (GStreamer's, or vapostproc that feeds the GPU's) broke.
                    Some(gst::MessageView::Error(err)) if crate::ladder::portal_refused(&pipeline_error(err)) => {
                        broke = Some(pipeline_error(err));
                        break Ok("its encoder broke");
                    }
                    Some(gst::MessageView::Error(err)) => {
                        if primary_in {
                            let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                        }
                        // A sound-only show's capture: PipeWire's journal goes with its report.
                        if err.src().is_some_and(|s| s.name().contains("pulse") || s.name() == SOUND_ELEMENT) {
                            luch_proto::crash::set_extra("journal", &crate::log::sound_journal());
                        }
                        break Err(pipeline_error(err).into());
                    }
                    // The screen turned (the VPU's wlroots capture, or the portal's stream): into the other shape, a
                    // receiver shown the screen's own shape gets a new start at it; a receiver of a size of its own
                    // gets the picture boxed again in it, as it is.
                    Some(gst::MessageView::Application(a))
                        if a.structure().is_some_and(|s| s.name() == crate::wlrcopy::TURNED || s.name() == STREAM_TURNED) =>
                    {
                        let s = a.structure().unwrap();
                        let get = |k: &str| s.get::<i32>(k).unwrap_or(0).max(0) as u32;
                        let standing = Size { width: get("width"), height: get("height") };
                        match turn_restarts(shared.is_some(), gs.is_some(), size, standing) {
                            Turned::Again => {
                                eprintln!(
                                    "[luchd] {}: the screen turned: {}x{}, the show starts again at its shape",
                                    t.name, standing.width, standing.height
                                );
                                turned = Some(standing);
                                break Ok("the screen turned");
                            }
                            Turned::Boxed => eprintln!(
                                "[luchd] {}: the screen turned: {}x{}, boxed in {}x{}",
                                t.name, standing.width, standing.height, size.width, size.height
                            ),
                            Turned::InAGroup => eprintln!(
                                "[luchd] {}: the screen turned: {}x{}; a group's picture keeps its shape",
                                t.name, standing.width, standing.height
                            ),
                            Turned::Same => {}
                        }
                    }
                    Some(gst::MessageView::Eos(_)) | None => break Ok("capture ended"),
                    _ => {}
                },
            }
        };
        for c in gs.iter().flat_map(|g| g.others()) {
            let _ = c.send(Cmd::Send(json!({"t": "stop"}))).await;
        }
        speakers.stop_all().await;
        let _ = p.set_state(gst::State::Null);
        if let Some(k) = kms.take() {
            k.stop();
        }
        // Its reader lets the socket go before the next rung's reads it; the person's answer goes on with it.
        if let Some(i) = input.take() {
            carried = Some(i.end().await);
        }
        while kms_died.try_recv().is_ok() {}
        if let Some(standing) = turned {
            // The same rung at the screen's new shape: a new start in the same session (new ports, a new key), as
            // for a rung of another size.
            // The picture's box turned with it (its pixels kept: 540x1080 goes on as 1080x540), the new shape in it.
            shared = Some((standing.width as i32, standing.height as i32));
            let next = shaped(turned_box(size), shared);
            eprintln!(
                "{}",
                crate::ladder::again_line(codec, (next.width, next.height), "the screen turned")
            );
            reshaped = Some(next);
            continue 'show;
        }
        if let Some(hdr) = recoloured {
            // The same rung in the picture's own colour: a new start, which names it (PROTOCOL.md 4, `video.color`).
            hdr_now = hdr;
            eprintln!(
                "{}",
                crate::ladder::again_line(codec, (size.width, size.height), colour_words(hdr))
            );
            continue 'show;
        }
        if let Some(e) = crashed {
            // The same rung goes on in the same start, from a keyframe: the receiver sees a moment's stop.
            eprintln!(
                "[luchd] {}: luch-kms crashed mid-show, starting it again: {e}",
                t.name
            );
            if crate::ladder::note(&ways.node, codec, "luch-kms crash") {
                luch_proto::crash::error_with(
                    "kms",
                    "luch-kms crashed mid-show and was started again",
                    &[
                        ("render_node", ways.node.clone()),
                        ("node_gpu", crate::log::node_gpu(&ways.node)),
                        ("codec", codec.to_string()),
                        ("encoding", ways.name(climb.rung())),
                        ("error", e),
                    ],
                );
            }
            go_on(&video, &audio);
            same = Some((ready, video, audio));
            continue 'show;
        }
        let Some(e) = broke else { break 'show why };
        let (before, name) = (climb.rung(), ways.name(climb.rung()));
        let step = climb.broke(&name, &e);
        let last = climb.refusals.last().unwrap();
        match step {
            // A group's timeline is its pipeline's running time, which a new capture starts over: it ends.
            _ if gs.is_some() => {
                eprintln!("{}", crate::ladder::refusal_line(last, None));
                report_refusals(&ways, path, &climb.refusals, "nothing: a group ends");
                if primary_in {
                    let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                }
                break 'show Err(format!("the encoder {name} broke mid-show: {e}").into());
            }
            Step::Next(_) => {
                let next = climb.rung();
                let next_name = ways.name(next);
                eprintln!(
                    "{}",
                    crate::ladder::refusal_line(last, Some((next.codec, &next_name)))
                );
                if crate::ladder::new_start(before, next, t.sizes.as_ref()) {
                    let next_size = t
                        .sizes
                        .as_ref()
                        .map_or(size, |s| shaped(s.of(next), shared));
                    eprintln!(
                        "{}",
                        crate::ladder::again_line(
                            next.codec,
                            (next_size.width, next_size.height),
                            &format!("{name} broke mid-show")
                        )
                    );
                } else {
                    eprintln!("{}", crate::ladder::same_codec_line(next.codec, &next_name));
                    go_on(&video, &audio);
                    same = Some((ready, video, audio));
                }
            }
            Step::End(words) => {
                eprintln!("{}", crate::ladder::refusal_line(last, None));
                report_refusals(&ways, path, &climb.refusals, "nothing: the show ended");
                if primary_in {
                    let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                }
                if t.kms && crate::ladder::kms_crashed(&e) {
                    break 'show Err(kms_crash_end(e));
                }
                break 'show Err(words.into());
            }
        }
    };
    if let Some(n) = nv {
        let _ = n.session.call::<_, _, ()>("Stop", &()).await;
    }
    for c in [portal.0.take(), again.0.take()].into_iter().flatten() {
        c.close().await;
    }
    // Answers that came too late for the show: the RemoteDesktop sessions opened for them are closed too.
    answers.close();
    while let Ok((_, opened)) = answers.try_recv() {
        if let Some((r, _fd)) = opened {
            let _ = r.session.close().await;
        }
    }
    if let Some((r, _fd)) = input_portal.take() {
        let _ = r.session.close().await;
    }
    // Removing the virtual monitor must not disturb the physical ones: restore the layout that
    // was active before extend, once Mutter has dropped the virtual connector.
    if let (Some(layout), Some(connector)) = (&layout, &virtual_monitor) {
        if let Err(e) = layout.restore(connector).await {
            eprintln!("[luchd] restore display layout: {e}");
        }
    }
    why
}

/// The biggest size inside `the_box` with the shape of `shared` (even sides, as the encoders want), or the box itself
/// when the shapes already agree within 1%.
/// Whether the picture goes in the shared screen's own shape (the receiver puts the bars): not for a virtual monitor
/// (made at the box's size), a Miracast sink (promised its mode's size), a Chromecast (fills its screen with what it
/// gets) nor a receiver that stretches what it gets over its screen (`boxed`: the old way's AirPlay receivers).
/// What a turn of the screen mid-show does.
#[derive(Debug, PartialEq, Eq)]
enum Turned {
    /// A receiver shown the screen's own shape, now in the other shape (portrait and landscape): a new start at it.
    Again,
    /// A receiver of a size of its own (Cast, AirPlay the old way, Miracast, DLNA): the capture boxes the picture
    /// again in it, the bars at the sides for a portrait screen, above and below for a landscape one.
    Boxed,
    /// A group's timeline is its pipeline's running time, which a new start would begin again: it keeps its shape.
    InAGroup,
    /// The same shape as the picture (upright and upside down, or on either side): nothing to do.
    Same,
}

/// What the screen standing `standing` (as the capture now gives it) means for a show of `picture`'s size.
/// `own_shape`: the receiver is shown the screen's own shape (a `shared` size, own_shape).
fn turn_restarts(own_shape: bool, group: bool, picture: Size, standing: Size) -> Turned {
    if !own_shape {
        Turned::Boxed
    } else if (standing.width > standing.height) == (picture.width > picture.height)
        || standing.width == 0
        || standing.height == 0
    {
        Turned::Same
    } else if group {
        Turned::InAGroup
    } else {
        Turned::Again
    }
}

/// A picture's box turned into the other shape: its width and height swapped.
fn turned_box(size: Size) -> Size {
    Size {
        width: size.height,
        height: size.width,
    }
}

/// The bus message the portal's stream posts when its picture stands another way (stream_turned): its structure's
/// name, with `width` and `height` as it stands.
const STREAM_TURNED: &str = "luch-stream-turned";

/// Watches the portal's stream (pipewiresrc, `name`) for the size it comes at and how it is turned (its
/// image-orientation, the screen's transform on a phone or tablet: the buffers keep the panel's shape) and posts
/// STREAM_TURNED whenever the picture as it stands changes shape (portrait and landscape).
fn stream_turned(p: &gst::Pipeline, name: &str) {
    let Some(pad) = p.by_name(name).and_then(|e| e.static_pad("src")) else {
        return;
    };
    let bin = p.downgrade();
    // Its size as it comes, its turn, and the shape last told (landscape or not).
    let now = Mutex::new((None::<(i32, i32)>, 0u32, None::<bool>));
    pad.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
        let Some(gst::PadProbeData::Event(ev)) = &info.data else {
            return gst::PadProbeReturn::Ok;
        };
        let mut now = now.lock().unwrap();
        match ev.view() {
            gst::EventView::Caps(c) => {
                now.0 = c.caps().structure(0).and_then(|s| {
                    Some((s.get::<i32>("width").ok()?, s.get::<i32>("height").ok()?))
                });
            }
            gst::EventView::Tag(t) => {
                match t
                    .tag()
                    .get::<gst::tags::ImageOrientation>()
                    .and_then(|o| turn_of(o.get()))
                {
                    Some((deg, _)) => now.1 = deg,
                    None => return gst::PadProbeReturn::Ok,
                }
            }
            _ => return gst::PadProbeReturn::Ok,
        }
        let Some((w, h)) = now.0.filter(|&(w, h)| w > 0 && h > 0) else {
            return gst::PadProbeReturn::Ok;
        };
        let (w, h) = if now.1 % 180 == 90 { (h, w) } else { (w, h) };
        let landscape = w > h;
        if now.2 == Some(landscape) {
            return gst::PadProbeReturn::Ok;
        }
        now.2 = Some(landscape);
        if let Some(bin) = bin.upgrade() {
            let msg = gst::Structure::builder(STREAM_TURNED)
                .field("width", w)
                .field("height", h)
                .build();
            let _ = bin.post_message(gst::message::Application::builder(msg).src(&bin).build());
        }
        gst::PadProbeReturn::Ok
    });
}

fn own_shape(virtual_source: bool, sink: bool, cast: bool, boxed: bool) -> bool {
    !virtual_source && !sink && !cast && !boxed
}

fn fit_shape(the_box: Size, shared: (i32, i32)) -> Size {
    let (w, h) = (shared.0 as f64, shared.1 as f64);
    if w <= 0.0 || h <= 0.0 {
        return the_box;
    }
    let (bw, bh) = (the_box.width as f64, the_box.height as f64);
    if ((w / h) / (bw / bh) - 1.0).abs() < 0.01 {
        return the_box;
    }
    let even = |v: f64| ((v / 2.0).round() as u32 * 2).max(2);
    if w / h > bw / bh {
        Size {
            width: the_box.width,
            height: even(bw * h / w),
        }
    } else {
        Size {
            width: even(bh * w / h),
            height: the_box.height,
        }
    }
}

/// Whether a pipeline error is the capture failing to agree on a format it changed to mid-stream, which starting the
/// pipeline again (same portal stream) gets past.
fn format_lost(err: &gst::message::Error) -> bool {
    format_lost_words(&format!("{} {:?}", err.error(), err.debug()))
        || err.error().matches(gst::StreamError::Format)
}

/// format_lost on an error's words. pipewiresrc before PipeWire 1.6 forgets what it may take once it negotiated,
/// and answers any new format of the compositor's mid-stream (KWin's after a resize, a window's) with "unhandled
/// format", a resource error (LUCH-94, gstpipewiresrc.c 1.4 handle_format_change); 1.6 can lose the race between
/// the format cleared and the new one and stop with not-negotiated (LUCH-B6). Started again it negotiates afresh.
fn format_lost_words(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    ["not-negotiated", "negotiation failed", "unhandled format"]
        .iter()
        .any(|k| text.contains(k))
}

/// What a show does once its capture lost its format and was started again (`restarted`: it plays again).
#[derive(Debug, PartialEq)]
enum AfterLoss {
    Plays,
    /// Built anew with the portal's frames in memory.
    InMemory,
    Ends,
}

fn after_format_lost(restarted: bool, in_memory: bool) -> AfterLoss {
    match (restarted, in_memory) {
        (true, _) => AfterLoss::Plays,
        (false, false) => AfterLoss::InMemory,
        (false, true) => AfterLoss::Ends,
    }
}

/// Restarts of the capture within a session: a few in a row, then the error ends the show (a stream that keeps
/// failing is not a format change).
#[derive(Default)]
struct Restarts(Vec<std::time::Instant>);

impl Restarts {
    const MAX: usize = 3;
    const WINDOW: Duration = Duration::from_secs(30);

    fn allow(&mut self, now: std::time::Instant) -> bool {
        self.0.retain(|t| now.duration_since(*t) < Self::WINDOW);
        if self.0.len() >= Self::MAX {
            return false;
        }
        self.0.push(now);
        true
    }
}

fn colour_words(hdr: bool) -> &'static str {
    if hdr {
        "the picture is HDR now"
    } else {
        "the picture is SDR now"
    }
}

/// What a show does when luch-kms ended in its middle (`why`, mirror::Grabber).
#[derive(Debug, PartialEq)]
enum KmsGone {
    /// The picture became HDR (true) or SDR again: a new start in it.
    Colour(bool),
    /// It crashed (ladder::kms_crashed): a new luch-kms at the same rung, in the same start.
    Again,
    /// Its encoder broke, or it crashed again soon after it was started again: the next rung (ladder.rs).
    Broke,
    /// Anything else ends the show, as before.
    End,
}

/// luch-kms started again after a crash mid-show (LUCH-4C: the GPU reset under it): once in KMS_AGAIN_WITHIN; a
/// second crash within it is the rung's, and the ladder steps down. A group's timeline is its pipeline's running
/// time, which a new capture starts over: a group ends.
const KMS_AGAIN_WITHIN: Duration = Duration::from_secs(60);

fn kms_gone(
    why: &str,
    grouped: bool,
    last_again: &mut Option<std::time::Instant>,
    now: std::time::Instant,
) -> KmsGone {
    if let Some(hdr) = crate::ladder::kms_colour(why) {
        return KmsGone::Colour(hdr);
    }
    if crate::ladder::kms_refused(why) {
        return KmsGone::Broke;
    }
    if grouped || !crate::ladder::kms_crashed(why) {
        return KmsGone::End;
    }
    if last_again.is_some_and(|t| now.duration_since(t) < KMS_AGAIN_WITHIN) {
        return KmsGone::Broke;
    }
    *last_again = Some(now);
    KmsGone::Again
}

#[cfg(test)]
mod tests {
    use super::Pacer;

    /// LUCH-90..92: only a niri-virtual that has virtual outputs and reaches Niri offers the "virtual" source; a
    /// copy with Windows line ends, an old build, one without the socket, one that hangs do not.
    /// The capture pipeline's video on the CPU with the portal's stand-in (appsrc: BGRx frames of the screen's own
    /// size) and the stream at 160x90 I420.
    fn screen_pipeline() -> (gst::Pipeline, gst_app::AppSrc, gst_app::AppSink) {
        gst::init().unwrap();
        let convert = cpu_convert(Size {
            width: 160,
            height: 90,
        });
        let desc = format!(
            "appsrc name=pw is-live=true format=time do-timestamp=true \
               ! queue max-size-buffers=1 max-size-bytes=0 max-size-time=0 leaky=downstream \
               {}{convert}! appsink name=v sync=false",
            turned_in_memory(true)
        );
        let p = gst::parse::launch(&desc)
            .unwrap()
            .downcast::<gst::Pipeline>()
            .unwrap();
        let src = p
            .by_name("pw")
            .unwrap()
            .downcast::<gst_app::AppSrc>()
            .unwrap();
        let sink = p
            .by_name("v")
            .unwrap()
            .downcast::<gst_app::AppSink>()
            .unwrap();
        (p, src, sink)
    }

    /// An encoder's pictures go at the pipeline's running time by their segment: x264enc's starts a little before
    /// its 1000 h shift, and the picture went behind the sound with its latency read as 6553.5 ms.
    #[test]
    fn an_encoded_pictures_time_is_its_running_time_by_its_segment() {
        gst::init().unwrap();
        let hours = gst::ClockTime::from_seconds(1000 * 3600);
        let mut seg = gst::FormattedSegment::<gst::ClockTime>::new();
        seg.set_start(hours - gst::ClockTime::from_mseconds(89));
        let caps = gst::Caps::builder("video/x-h264").build();
        let sample = gst::Sample::builder().caps(&caps).segment(&seg).build();
        let pts = hours + gst::ClockTime::from_mseconds(24_280);
        assert_eq!(
            running_time(&sample, Some(pts)),
            Some(gst::ClockTime::from_mseconds(24_369))
        );
        // No segment: as it is.
        let bare = gst::Sample::builder().caps(&caps).build();
        assert_eq!(running_time(&bare, Some(pts)), Some(pts));
    }

    /// A white `w`x`h` BGRx frame of the screen.
    fn screen_frame(src: &gst_app::AppSrc, w: usize, h: usize) {
        let caps = gst::Caps::builder("video/x-raw")
            .field("format", "BGRx")
            .field("width", w as i32)
            .field("height", h as i32)
            .field("framerate", gst::Fraction::new(0, 1))
            .field("pixel-aspect-ratio", gst::Fraction::new(1, 1))
            .build();
        src.set_caps(Some(&caps));
        src.push_buffer(gst::Buffer::from_mut_slice(vec![255u8; w * h * 4]))
            .unwrap();
    }

    /// The last 160x90 I420 sample's luma at (x, y), after `frames` were pushed.
    fn last_luma(sink: &gst_app::AppSink, x: usize, y: usize) -> u8 {
        let mut last = None;
        while let Some(s) = sink.try_pull_sample(gst::ClockTime::from_mseconds(300)) {
            last = Some(s);
        }
        let s = last.expect("pictures");
        let b = s.buffer().unwrap().map_readable().unwrap();
        b[y * 160 + x]
    }

    #[test]
    fn a_still_screens_black_is_a_real_black_keyframe_of_the_shows_encoder() {
        gst::init().unwrap();
        if gst::ElementFactory::find("x264enc").is_none()
            || gst::ElementFactory::find("avdec_h264").is_none()
        {
            eprintln!("no x264enc or avdec_h264 here: not tried");
            return;
        }
        let pic = Picture {
            buffered: false,
            codec: luch_proto::session::AVC,
            size: Size {
                width: 320,
                height: 180,
            },
            kbps: 1000,
            profile: Some("constrained_baseline"),
            steady: false,
            fps: 30,
            encoding: Encoding::Gst("x264enc"),
            hdr: None,
        };
        let k = black_keyframe(pic).unwrap();
        assert!(
            crate::ladder::has_picture(pic.codec, &k),
            "a picture, with its parameter sets"
        );
        // Decoded: black (Y 16, U and V 128), not zeros (green).
        let p = gst::parse::launch(
            "appsrc name=s caps=video/x-h264,stream-format=byte-stream,alignment=au ! avdec_h264 \
             ! videoconvert ! video/x-raw,format=I420 ! appsink name=d sync=false",
        )
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let s = p
            .by_name("s")
            .unwrap()
            .downcast::<gst_app::AppSrc>()
            .unwrap();
        let d = p
            .by_name("d")
            .unwrap()
            .downcast::<gst_app::AppSink>()
            .unwrap();
        p.set_state(gst::State::Playing).unwrap();
        s.push_buffer(gst::Buffer::from_slice(k)).unwrap();
        let _ = s.end_of_stream();
        let out = d
            .try_pull_sample(gst::ClockTime::from_seconds(5))
            .expect("decoded");
        let b = out.buffer().unwrap().map_readable().unwrap();
        let (y, u) = (b[90 * 320 + 160], b[320 * 180 + 45 * 160 + 80]);
        assert!(
            (14..=20).contains(&y) && (120..=136).contains(&u),
            "black: Y {y} U {u}"
        );
        let _ = p.set_state(gst::State::Null);
    }

    #[test]
    fn a_picture_encoded_on_the_processor_goes_at_720p_its_shape_kept() {
        let s = |width, height| Size { width, height };
        let x264 = Encoding::Gst("x264enc");
        assert_eq!(soft_size(s(1920, 1080), x264, false, 6), s(1280, 720));
        // the old-way AirPlay box and a phone's own portrait shape alike
        assert_eq!(
            soft_size(s(540, 1080), Encoding::Ffmpeg("libx264"), false, 6),
            s(360, 720)
        );
        assert_eq!(soft_size(s(1920, 1080), x264, false, 2), s(852, 480));
        assert_eq!(soft_size(s(1280, 720), x264, false, 6), s(1280, 720));
        // a Miracast sink keeps its mode; the GPU encodes the full size
        assert_eq!(soft_size(s(1920, 1080), x264, true, 6), s(1920, 1080));
        assert_eq!(
            soft_size(s(1920, 1080), Encoding::Va, false, 6),
            s(1920, 1080)
        );
        // the VPU is hardware too, though a GStreamer element
        let vpu = Encoding::Gst(crate::hantro::ELEMENT);
        assert_eq!(soft_size(s(720, 1440), vpu, false, 6), s(720, 1440));
        assert_eq!(soft_size(s(720, 1440), vpu, false, 2), s(720, 1440));
    }

    #[test]
    fn only_what_the_portal_captures_is_offered() {
        let wlroots = Some(1);
        assert!(portal_gives("monitor", wlroots));
        assert!(!portal_gives("window", wlroots));
        assert!(portal_gives("fast", wlroots));
        let gnome = Some(1 | 2 | 4);
        assert!(portal_gives("window", gnome) && portal_gives("virtual", gnome));
        assert!(
            portal_gives("window", None),
            "a portal that cannot be asked"
        );
    }

    #[test]
    fn the_vpu_sends_the_screen_at_its_own_size_as_it_stands() {
        let s = |width, height| Size { width, height };
        let vpu = Encoding::Gst(crate::hantro::ELEMENT);
        // a PinePhone Pro on its side: the portal's stream stands 1440x720, the panel is 720x1440
        let panel = crate::wlrcopy::Screen {
            width: 720,
            height: 1440,
            turn: 90,
        };
        let shared = Some(s(1440, 720));
        let plain = json!({"max": "1920x1080"});
        // the ladder's box (540x1080, 1080x540) is not what the encoder makes: the screen's own size as it stands is
        let v = vpu_screen(s(1080, 540), vpu, shared, &plain, Some(panel), false);
        assert_eq!((v.size, v.scaled), (s(1440, 720), false));
        // a scaled desktop's portal says its own units: the output's pixels are the panel's
        let v = vpu_screen(
            s(1080, 540),
            vpu,
            Some(s(823, 411)),
            &plain,
            Some(panel),
            false,
        );
        assert_eq!(v.size, s(1440, 720));
        // upright, the panel as it is
        let upright = crate::wlrcopy::Screen { turn: 0, ..panel };
        let v = vpu_screen(
            s(540, 1080),
            vpu,
            Some(s(720, 1440)),
            &plain,
            Some(upright),
            false,
        );
        assert_eq!((v.size, v.scaled), (s(720, 1440), false));
        // with no output to ask, the portal's size
        let v = vpu_screen(s(1080, 540), vpu, shared, &plain, None, false);
        assert_eq!(v.size, s(1440, 720));
        // a receiver that cannot decode the screen's size: scaled in memory, at the ladder's size
        let small = json!({"max": "1280x720"});
        let v = vpu_screen(s(1080, 540), vpu, shared, &small, Some(panel), false);
        assert_eq!((v.size, v.scaled), (s(1072, 528), true));
        // other encoders keep the ladder's size
        let v = vpu_screen(
            s(1080, 540),
            Encoding::Va,
            shared,
            &plain,
            Some(panel),
            false,
        );
        assert_eq!((v.size, v.scaled), (s(1080, 540), false));
        // a receiver told a size of its own (Cast, AirPlay, DLNA: no shape of the screen's) gets it boxed in memory,
        // never the panel's portrait DMA-BUFs, and at 720p, which the memory path keeps up with at 60
        let v = vpu_screen(s(1920, 1080), vpu, None, &plain, Some(panel), false);
        assert_eq!((v.size, v.scaled), (s(1280, 720), true));
        // a Miracast sink, promised its mode, keeps it
        let v = vpu_screen(s(1920, 1080), vpu, None, &plain, Some(panel), true);
        assert_eq!((v.size, v.scaled), (s(1920, 1080), true));
        assert_eq!(boxed_on_vpu(s(1280, 720)), s(1280, 720));
        assert!(decodes(&json!({"max": "1920x1080"}), s(1080, 1920)));
        assert!(decodes(&Value::Null, s(4000, 4000)));
        assert_eq!(
            (panel.standing(), upright.standing()),
            ((1440, 720), (720, 1440))
        );
    }

    #[test]
    fn a_screen_turned_on_its_side_mid_show_fills_the_frame_and_goes_on() {
        gst::init().unwrap();
        if gst::ElementFactory::find("videoconvertscale").is_none() {
            return;
        }
        let (p, src, sink) = screen_pipeline();
        p.set_state(gst::State::Playing).unwrap();
        screen_frame(&src, 64, 128);
        assert!(last_luma(&sink, 5, 45) < 30, "upright: bars at the sides");
        for _ in 0..3 {
            screen_frame(&src, 128, 64);
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
        assert!(
            last_luma(&sink, 5, 45) > 200,
            "turned: the picture reaches the sides"
        );
        let _ = p.set_state(gst::State::Null);
    }

    #[test]
    fn a_screen_the_portal_says_is_turned_goes_out_turned() {
        gst::init().unwrap();
        if gst::ElementFactory::find("videoflip").is_none()
            || gst::ElementFactory::find("videoconvertscale").is_none()
        {
            eprintln!("no videoflip (gst-plugins-good) here: not tried");
            return;
        }
        let (p, src, sink) = screen_pipeline();
        p.set_state(gst::State::Playing).unwrap();
        screen_frame(&src, 64, 128);
        // PipeWire's VideoTransform as pipewiresrc tells it: the panel's upright buffers of a phone on its side.
        let mut tags = gst::TagList::new();
        tags.make_mut()
            .add::<gst::tags::ImageOrientation>(&"rotate-90", gst::TagMergeMode::Replace);
        assert!(src.send_event(gst::event::Tag::new(tags)));
        for _ in 0..3 {
            screen_frame(&src, 64, 128);
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
        assert!(
            last_luma(&sink, 5, 45) > 200,
            "turned: across the whole width, not a portrait box"
        );
        let _ = p.set_state(gst::State::Null);
    }

    /// A still screen: the compositor asked for a picture after NUDGE_AFTER without one and every NUDGE_EVERY after,
    /// not once the screen's has come; nothing more asked where there is nothing to ask.
    #[test]
    fn a_still_screens_compositor_is_asked_for_a_picture_until_one_comes() {
        use std::sync::atomic::AtomicU32;
        static ASKED: AtomicU32 = AtomicU32::new(0);
        static NOTHING: AtomicU32 = AtomicU32::new(0);
        fn ask() -> Result<bool, String> {
            ASKED.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        }
        fn nothing_to_ask() -> Result<bool, String> {
            NOTHING.fetch_add(1, Ordering::SeqCst);
            Ok(false)
        }
        gst::init().unwrap();
        let screen = || {
            let p = gst::parse::launch(&format!(
                "appsrc name={PORTAL_SOURCE} is-live=true format=time do-timestamp=true \
                 caps=video/x-raw,format=BGRx,width=8,height=8,framerate=0/1 ! fakesink sync=false"
            ))
            .unwrap()
            .downcast::<gst::Pipeline>()
            .unwrap();
            let src = p
                .by_name(PORTAL_SOURCE)
                .unwrap()
                .downcast::<gst_app::AppSrc>()
                .unwrap();
            (p, src)
        };
        let (p, src) = screen();
        nudge_until_picture(&p, ask);
        let (q, _q_src) = screen();
        nudge_until_picture(&q, nothing_to_ask);
        p.set_state(gst::State::Playing).unwrap();
        q.set_state(gst::State::Playing).unwrap();
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(ASKED.load(Ordering::SeqCst), 0, "not before NUDGE_AFTER");
        std::thread::sleep(Duration::from_millis(900));
        assert_eq!(
            ASKED.load(Ordering::SeqCst),
            1,
            "after NUDGE_AFTER: {:?}",
            p.current_state()
        );
        src.push_buffer(gst::Buffer::from_mut_slice(vec![0u8; 8 * 8 * 4]))
            .unwrap();
        std::thread::sleep(Duration::from_millis(3200));
        assert_eq!(
            ASKED.load(Ordering::SeqCst),
            1,
            "not once the picture has come"
        );
        assert_eq!(
            NOTHING.load(Ordering::SeqCst),
            1,
            "once, where there is nothing to ask"
        );
        let _ = p.set_state(gst::State::Null);
        let _ = q.set_state(gst::State::Null);
    }

    /// A stand-in for a V4L2 converter's turn: videoflip, set when it is made, and videoconvertscale without borders
    /// (a converter scales too, to whatever size it is asked for).
    fn flip_turner((deg, flip): (u32, bool)) -> Option<gst::Element> {
        let method = match (deg, flip) {
            (0, false) => "none",
            (90, false) => "clockwise",
            (180, false) => "rotate-180",
            (270, false) => "counterclockwise",
            _ => "horizontal-flip",
        };
        // Turned and converted, as a V4L2 converter does.
        gst::parse::bin_from_description(
            &format!("videoflip method={method} ! videoconvertscale add-borders=false"),
            true,
        )
        .ok()
        .map(|b| b.upcast())
    }

    #[test]
    fn a_screens_turn_is_read_as_degrees_and_a_mirror() {
        assert_eq!(turn_of("rotate-0"), Some((0, false)));
        assert_eq!(turn_of("rotate-90"), Some((90, false)));
        assert_eq!(turn_of("rotate-270"), Some((270, false)));
        assert_eq!(turn_of("flip-rotate-180"), Some((180, true)));
        assert_eq!(turn_of("rotate-45"), None);
        assert_eq!(turn_of("sideways"), None);
    }

    #[test]
    fn a_turn_into_the_other_shape_starts_again_and_a_fixed_size_boxes_it() {
        let s = |width, height| Size { width, height };
        let portrait = s(540, 1080);
        // a Luch receiver shown the screen's own shape: on its side, a new start at it
        assert_eq!(
            turn_restarts(true, false, portrait, s(1440, 720)),
            Turned::Again
        );
        assert_eq!(
            turn_restarts(true, false, s(1920, 960), s(720, 1440)),
            Turned::Again
        );
        // upside down, or on the other side: the same shape, nothing to do
        assert_eq!(
            turn_restarts(true, false, portrait, s(720, 1440)),
            Turned::Same
        );
        assert_eq!(
            turn_restarts(true, false, s(1440, 720), s(1440, 720)),
            Turned::Same
        );
        // a size nobody knows yet
        assert_eq!(turn_restarts(true, false, portrait, s(0, 0)), Turned::Same);
        // Cast, AirPlay the old way, Miracast, DLNA: boxed again in their own size
        assert_eq!(
            turn_restarts(false, false, s(1280, 720), s(1440, 720)),
            Turned::Boxed
        );
        assert_eq!(
            turn_restarts(false, false, s(1280, 720), s(720, 1440)),
            Turned::Boxed
        );
        // a group keeps its shape
        assert_eq!(
            turn_restarts(true, true, portrait, s(1440, 720)),
            Turned::InAGroup
        );
        // the box at the new shape: the portrait picture's box turned, the screen on its side in it, and back
        assert_eq!(fit_shape(turned_box(portrait), (1440, 720)), s(1080, 540));
        assert_eq!(fit_shape(turned_box(s(1080, 540)), (720, 1440)), portrait);
        // a 16:10 tablet's landscape picture turned: the portrait screen within the turned box
        assert_eq!(
            fit_shape(turned_box(s(1728, 1080)), (1200, 1920)),
            s(1080, 1728)
        );
    }

    /// The portal's stream says its shape as it stands: the panel's portrait buffers, then turned on its side by
    /// the image-orientation, then upside down (the same shape: nothing said), then back on its side.
    #[test]
    fn the_portals_stream_says_when_it_stands_another_shape() {
        gst::init().unwrap();
        if gst::ElementFactory::find("appsrc").is_none() {
            eprintln!("no appsrc (gst-plugins-base) here: not tried");
            return;
        }
        let p = gst::parse::launch(
            "appsrc name=pw is-live=true format=time do-timestamp=true ! fakesink sync=false",
        )
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        stream_turned(&p, "pw");
        let src = p
            .by_name("pw")
            .unwrap()
            .downcast::<gst_app::AppSrc>()
            .unwrap();
        p.set_state(gst::State::Playing).unwrap();
        let turn = |o: &str| {
            let mut tags = gst::TagList::new();
            tags.make_mut()
                .add::<gst::tags::ImageOrientation>(&o, gst::TagMergeMode::Replace);
            assert!(src.send_event(gst::event::Tag::new(tags)));
            for _ in 0..2 {
                screen_frame(&src, 64, 128);
                std::thread::sleep(Duration::from_millis(30));
            }
        };
        for o in ["rotate-0", "rotate-90", "rotate-270", "rotate-180"] {
            turn(o);
        }
        let bus = p.bus().unwrap();
        let mut said = Vec::new();
        while let Some(m) = bus.timed_pop_filtered(
            gst::ClockTime::from_mseconds(200),
            &[gst::MessageType::Application],
        ) {
            if let gst::MessageView::Application(a) = m.view() {
                let st = a.structure().unwrap();
                if st.name() == STREAM_TURNED {
                    said.push((
                        st.get::<i32>("width").unwrap(),
                        st.get::<i32>("height").unwrap(),
                    ));
                }
            }
        }
        let _ = p.set_state(gst::State::Null);
        assert_eq!(said, vec![(64, 128), (128, 64), (64, 128)]);
    }

    /// The converter that turns the screen, made again for each turn the portal tells of: mid-show, on its side, then
    /// upright again, the picture goes on filling the frame, then in its portrait box.
    #[test]
    fn a_converter_that_turns_the_screen_is_made_again_when_it_turns() {
        gst::init().unwrap();
        if gst::ElementFactory::find("videoflip").is_none()
            || gst::ElementFactory::find("videoconvertscale").is_none()
        {
            eprintln!("no videoflip (gst-plugins-good) here: not tried");
            return;
        }
        assert!(
            turns_clockwise(flip_turner).unwrap(),
            "the stand-in turns clockwise"
        );
        let convert = cpu_convert(Size {
            width: 160,
            height: 90,
        });
        let p = gst::parse::launch(&format!(
            "appsrc name=pw is-live=true format=time do-timestamp=true ! videoconvertscale name=turn add-borders=false \
             ! capsfilter name=turned caps=video/x-raw,format=I420 {convert}! appsink name=v sync=false"
        ))
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        turn_with(&p, "turn", "turned", None, flip_turner);
        let src = p
            .by_name("pw")
            .unwrap()
            .downcast::<gst_app::AppSrc>()
            .unwrap();
        let sink = p
            .by_name("v")
            .unwrap()
            .downcast::<gst_app::AppSink>()
            .unwrap();
        p.set_state(gst::State::Playing).unwrap();
        let turn = |o: &str| {
            let mut tags = gst::TagList::new();
            tags.make_mut()
                .add::<gst::tags::ImageOrientation>(&o, gst::TagMergeMode::Replace);
            assert!(src.send_event(gst::event::Tag::new(tags)));
            for _ in 0..3 {
                screen_frame(&src, 64, 128);
                std::thread::sleep(Duration::from_millis(40));
            }
        };
        turn("rotate-0");
        assert!(last_luma(&sink, 5, 45) < 40, "upright: a portrait box");
        turn("rotate-90");
        assert!(
            last_luma(&sink, 5, 45) > 200,
            "on its side: the whole width"
        );
        turn("rotate-0");
        assert!(last_luma(&sink, 5, 45) < 40, "upright again");
        let _ = p.set_state(gst::State::Null);
    }

    #[test]
    fn the_fast_mode_is_not_offered_where_nouveau_drives_every_screen() {
        let card = |d: &str| ("0x10de".to_string(), d.to_string());
        assert!(!kms_reads(&[card("nouveau")]));
        assert!(kms_reads(&[
            card("nouveau"),
            ("0x8086".into(), "i915".into())
        ]));
        assert!(kms_reads(&[card("nvidia")]));
        assert!(kms_reads(&[]));
    }

    #[test]
    fn niri_virtual_is_offered_only_when_it_answers() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("luchd-niri-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let tool = |name: &str, body: &str| {
            let p = dir.join(name);
            std::fs::write(&p, body).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        let help = "Usage: niri msg <COMMAND>\\n\\nCommands:\\n  version\\n  outputs\\n  create-virtual-output\\n";
        let good = tool(
            "good",
            &format!("#!/bin/sh\ncase \"$2\" in --help) printf '{help}';; version) echo 'Compositor: 25.08';; esac\n"),
        );
        let crlf = tool(
            "crlf",
            &format!("#!/bin/sh\r\ncase \"$2\" in --help) printf '{help}';; esac\r\n"),
        );
        let old = tool(
            "old",
            "#!/bin/sh\ncase \"$2\" in --help) printf 'Commands:\\n  version\\n  outputs\\n';; version) echo ok;; esac\n",
        );
        let no_socket = tool(
            "no-socket",
            &format!(
                "#!/bin/sh\ncase \"$2\" in --help) printf '{help}';; version) echo 'Error: error connecting to the niri socket' >&2; exit 1;; esac\n"
            ),
        );
        let hangs = tool("hangs", "#!/bin/sh\nsleep 30\n");
        assert!(super::niri_virtual_answers(&good));
        assert!(!super::niri_virtual_answers(&crlf));
        assert!(!super::niri_virtual_answers(&old));
        assert!(!super::niri_virtual_answers(&no_socket));
        let t = std::time::Instant::now();
        assert!(!super::niri_virtual_answers(&hangs));
        assert!(t.elapsed() < std::time::Duration::from_secs(4));
        assert!(!super::niri_virtual_answers(&dir.join("missing")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// sender_stats' capture (PROTOCOL.md 4, "When sound comes and no picture"): screen_off when the screen saver
    /// says so, the screen when it says it is on and a screen is shared, nothing a window or sound only can say; what
    /// luchd sends validates against protocol/schema/sender_stats.json.
    #[test]
    fn sender_stats_says_what_the_capture_shows() {
        use super::capture_shows;
        assert_eq!(capture_shows(Some(true), false, false), Some("screen_off"));
        assert_eq!(capture_shows(Some(true), true, false), Some("screen_off"));
        assert_eq!(capture_shows(Some(false), false, false), Some("screen"));
        assert_eq!(
            capture_shows(Some(false), true, false),
            None,
            "a hidden window cannot be told"
        );
        assert_eq!(capture_shows(None, false, false), None);
        assert_eq!(capture_shows(Some(true), false, true), None);
        for capture in [Some("screen_off"), Some("screen"), None] {
            let v = luch_proto::msg::SenderStats {
                rtt_ms: Some(None),
                host_ms: Some(5.3),
                fps: Some(0.0),
                mbps: Some(0.0),
                encoder: Some("h264_vaapi".into()),
                res: Some("1920x1080".into()),
                virtual_monitor: Some(false),
                capture: capture.map(String::from),
            };
            let v = super::sender_value(&v);
            luch_proto::schema::assert_valid("sender_stats", &v);
            assert_eq!(v["fps"].as_u64(), Some(0), "a whole fps is an integer: {v}");
        }
        let some = |fps: f64| luch_proto::msg::SenderStats {
            fps: Some(fps),
            ..Default::default()
        };
        assert_eq!(
            super::sender_value(&some(60.0))["fps"],
            serde_json::json!(60)
        );
        assert_eq!(
            super::sender_value(&some(59.5))["fps"],
            serde_json::json!(59.5)
        );
    }

    #[test]
    fn silence_goes_every_frame_until_the_capture_delivers_again() {
        use super::Filler;
        use std::time::{Duration, Instant};
        let ms = |n: u64| Duration::from_millis(n);
        let t0 = Instant::now();
        let mut f = Filler::default();
        let mut last = Some((t0, 1_000_000u64));
        // Under 100 ms without sound: nothing.
        assert_eq!(f.turn(t0 + ms(95), &mut last, 7), (vec![], false));
        // 100 ms: the first silent frame, at once, told once.
        assert_eq!(f.turn(t0 + ms(100), &mut last, 7), (vec![1_100_000], true));
        // Then one every 5 ms, its pts 5 ms on, without telling again.
        let mut sent = Vec::new();
        for i in 1..=40 {
            let (due, started) = f.turn(t0 + ms(100 + 5 * i), &mut last, 7);
            assert!(!started);
            sent.extend(due);
        }
        assert_eq!(sent.len(), 40);
        assert!(sent.windows(2).all(|w| w[1] - w[0] == 5_000));
        assert_eq!(sent[0], 1_105_000);
        // A turn late: the frames due meanwhile.
        let (due, _) = f.turn(t0 + ms(315), &mut last, 7);
        assert_eq!(due, vec![1_305_000, 1_310_000, 1_315_000]);
        // The capture delivered: silence ends, and the next stall is told again.
        let back = t0 + ms(320);
        last = Some((back, 5_000_000));
        assert_eq!(f.turn(back + ms(5), &mut last, 8), (vec![], false));
        assert_eq!(f.turn(back + ms(50), &mut last, 8), (vec![], false));
        assert_eq!(
            f.turn(back + ms(100), &mut last, 8),
            (vec![5_100_000], true)
        );
    }

    /// Pictures let through in one second of a screen at `hz` (each flip a new picture), and the longest gap.
    fn paced(hz: u64, fps: u32) -> (usize, u64) {
        let mut p = Pacer::new(fps);
        let mut out = Vec::new();
        for i in 0..hz {
            let t = i * 1_000_000 / hz;
            if p.take(t, false) {
                out.push(t);
            }
        }
        let gap = out.windows(2).map(|w| w[1] - w[0]).max().unwrap_or(0);
        (out.len(), gap)
    }

    #[test]
    fn a_fast_screen_is_paced_to_the_sinks_rate() {
        // 60 Hz: every picture. 120 Hz: every other. 144 Hz: 60 or so, two or three flips apart.
        assert_eq!(paced(60, 60).0, 60);
        assert_eq!(paced(120, 60).0, 60);
        let (n, gap) = paced(144, 60);
        assert!((58..=62).contains(&n), "{n} pictures at 144 Hz");
        assert!(gap <= 3 * 1_000_000 / 144 + 1, "a gap of {gap} us");
        let (n, _) = paced(240, 60);
        assert!((59..=61).contains(&n), "{n} pictures at 240 Hz");
        // A screen slower than the rate is not held back, and a keyframe is never held.
        assert_eq!(paced(30, 60).0, 30);
        let mut p = Pacer::new(60);
        assert!(p.take(0, false));
        assert!(!p.take(1000, false));
        assert!(p.take(2000, true));
    }
    use super::*;
    use luch_proto::wire::{F_PARITY, SHARD};

    /// The media goes from the control connection's own address, in its family (PROTOCOL.md 2, 4): IPv4 and IPv6.
    #[test]
    fn media_goes_from_the_control_connections_address() {
        let mut families = vec![("127.0.0.1", "127.0.0.1")];
        if crate::find::tests::has_v6() {
            families.push(("::1", "::1"));
        }
        for (local, to) in families {
            let rx = UdpSocket::bind((to, 0)).unwrap();
            rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let at = rx.local_addr().unwrap();
            let d = Dest::open(
                "lo",
                Some(local.parse().unwrap()),
                media_to("lo", at.ip(), at.port()),
                40,
                None,
            )
            .unwrap();
            d.sock.send(b"x").unwrap();
            let mut b = [0u8; 4];
            let (_, from) = rx.recv_from(&mut b).unwrap();
            assert_eq!(from.ip(), local.parse::<IpAddr>().unwrap());
            assert_eq!(from.port(), d.sock.local_addr().unwrap().port());
        }
        // A link-local receiver is reached with the scope of its interface.
        let SocketAddr::V6(ll) = media_to("lo", "fe80::1".parse().unwrap(), 5) else {
            panic!()
        };
        assert_eq!(ll.scope_id(), crate::if_index("lo"));
        assert_eq!(
            media_to("lo", "2001:db8::1".parse().unwrap(), 5).to_string(),
            "[2001:db8::1]:5"
        );
    }

    #[test]
    fn the_picture_keeps_the_shape_of_what_is_shared() {
        let b = Size {
            width: 1920,
            height: 1080,
        };
        // a 16:10 laptop screen into a 16:9 box: bars at the sides
        assert_eq!(
            fit_shape(b, (1920, 1200)),
            Size {
                width: 1728,
                height: 1080
            }
        );
        // a wide window: bars above and below
        assert_eq!(
            fit_shape(b, (2000, 800)),
            Size {
                width: 1920,
                height: 768
            }
        );
        // the same shape (a 4K 16:9 screen) keeps the box
        assert_eq!(fit_shape(b, (3840, 2160)), b);
        // nonsense from the portal changes nothing
        assert_eq!(fit_shape(b, (0, 0)), b);
    }

    #[test]
    fn a_receiver_that_stretches_gets_the_box_with_our_bars() {
        // a Luch receiver or an Apple TV: the phone's portrait shape, the bars theirs
        assert!(own_shape(false, false, false, false));
        // XGIMI's old-way AirPlay receiver drew a 720x1440 phone at 1920x1080: it gets the box
        assert!(!own_shape(false, false, false, true));
        assert!(!own_shape(false, false, true, false));
        assert!(!own_shape(false, true, false, false));
        assert!(!own_shape(true, false, false, false));
    }

    #[test]
    fn a_capture_is_started_again_a_few_times_then_the_error_ends_the_show() {
        let mut r = Restarts::default();
        let t0 = std::time::Instant::now();
        assert!(r.allow(t0));
        assert!(r.allow(t0 + Duration::from_secs(1)));
        assert!(r.allow(t0 + Duration::from_secs(2)));
        assert!(!r.allow(t0 + Duration::from_secs(3)));
        assert!(r.allow(t0 + Duration::from_secs(31)));
    }

    #[test]
    fn a_format_the_capture_could_not_agree_on_is_told_from_other_errors() {
        gst::init().unwrap();
        let src = gst::ElementFactory::make("fakesrc").build().unwrap();
        let msg = |e: gst::glib::Error, debug: &str| {
            gst::message::Error::builder_from_error(e)
                .src(&src)
                .debug(debug)
                .build()
        };
        let neg = msg(
            gst::glib::Error::new(gst::StreamError::Failed, "Internal data stream error."),
            "streaming stopped, reason not-negotiated (-4)",
        );
        let fmt = msg(
            gst::glib::Error::new(gst::StreamError::Format, "no format"),
            "",
        );
        let pw = msg(
            gst::glib::Error::new(
                gst::ResourceError::Failed,
                "stream error: Format negotiation failed",
            ),
            "",
        );
        let gone = msg(
            gst::glib::Error::new(
                gst::ResourceError::Failed,
                "stream error: no more input formats",
            ),
            "",
        );
        for (m, want) in [(neg, true), (fmt, true), (pw, true), (gone, false)] {
            let gst::MessageView::Error(e) = m.view() else {
                unreachable!()
            };
            assert_eq!(format_lost(e), want, "{:?}", e.error());
        }
    }

    #[test]
    fn vapostproc_says_which_nv12_dma_bufs_it_puts_out() {
        gst::init().unwrap();
        if gst::ElementFactory::find("vapostproc").is_none() {
            return eprintln!("no vapostproc here: skipped");
        }
        let f = vapostproc_nv12_formats();
        eprintln!("vapostproc NV12 out: {f:?}");
        assert!(
            !f.is_empty() && f.iter().all(|x| x.starts_with("NV12:")),
            "{f:?}"
        );
    }

    /// LUCH-2R: a capture that lost its format mid-show and would not start again ("Element failed to change its
    /// state", not-negotiated) ended the show. Unless its frames came in memory already, it is built again in memory.
    #[test]
    fn a_capture_that_will_not_start_again_is_built_again_in_memory() {
        assert_eq!(after_format_lost(true, false), AfterLoss::Plays);
        assert_eq!(after_format_lost(true, true), AfterLoss::Plays);
        assert_eq!(after_format_lost(false, false), AfterLoss::InMemory);
        assert_eq!(after_format_lost(false, true), AfterLoss::Ends);
    }

    /// LUCH-B4: luch-kms found no OpenGL ES 3 on the GPU that shows the screen (nouveau, on Linux Mint with an Intel
    /// and an NVIDIA GPU) and the show failed with "EGL context failed" alone. Now said as what it is and where the
    /// screen goes instead, an outcome (nobody's failure to report); other ends of luch-kms as before.
    #[test]
    fn a_gpu_without_opengl_es_for_the_fast_mode_says_so() {
        for why in [
            "luch-kms: EGL context failed",
            "luch-kms: EGL context failed on /dev/dri/renderD129: no OpenGL ES 3 context there (EGL error 0x3009, Mesa Project)",
            "luch-kms: EGL init failed on /dev/dri/renderD128 (EGL error 0x3001)",
        ] {
            assert!(kms_without_gl(why), "{why}");
            for (x11, way) in [(true, "the X server"), (false, "screen sharing")] {
                let end = kms_end_in(why.into(), x11);
                assert!(end.is_outcome(), "{why}");
                assert!(
                    end.text().contains(way) && end.text().contains("monitor") && end.text().contains(why),
                    "{}",
                    end.text()
                );
            }
        }
        for not in [
            "luch-kms stopped sending (failed to fill whole buffer)",
            "luch-kms: encoder refused: av1_vaapi: Function not implemented",
        ] {
            assert!(!kms_without_gl(not), "{not}");
        }
    }

    /// LUCH-94: pipewiresrc before PipeWire 1.6 answers any format the compositor changes to mid-stream with
    /// "unhandled format", a resource error that was not taken for a lost format and ended the show; started again,
    /// it negotiates afresh (tried on PipeWire 1.4.7 against a source that changes its size). LUCH-B6: 1.6's
    /// not-negotiated, as before. Not a stream that went away, nor a missing element.
    #[test]
    fn a_format_the_compositor_changed_to_mid_stream_starts_the_capture_again() {
        for lost in [
            "stream error: unhandled format (Some(\"../src/gst/gstpipewiresrc.c(748): on_state_changed (): /GstPipeline:pipeline2/GstPipeWireSrc:pipewiresrc1\"))",
            "Internal data stream error. (Some(\"../libs/gst/base/gstbasesrc.c(3187): gst_base_src_loop (): /GstPipeline:pipeline/GstPipeWireSrc:pipewiresrc:\\nstreaming stopped, reason not-negotiated (-4)\"))",
            "negotiation failed",
        ] {
            assert!(format_lost_words(lost), "{lost}");
        }
        for not in [
            "stream error: target not found",
            "Internal data stream error. (streaming stopped, reason error (-5))",
            "no element \"vapostproc\"",
        ] {
            assert!(!format_lost_words(not), "{not}");
        }
    }

    /// LUCH-BM, B6: the compositor's stream took no consumer after it changed its format (started again it would
    /// not start, built anew in memory its port refused the format, -22): only the portal's streams are asked for
    /// again, not niri's own output (no fd) nor the tests' screen, and only when the show's capture is the portal's.
    #[test]
    fn only_a_portals_stream_is_asked_for_again() {
        let portal = VideoIn::PipeWire {
            fd: Some(7),
            node: 42,
        };
        assert!(portal_stream_again(Some(&portal), true));
        assert!(!portal_stream_again(Some(&portal), false));
        let niri = VideoIn::PipeWire { fd: None, node: 42 };
        assert!(!portal_stream_again(Some(&niri), true));
        assert!(!portal_stream_again(None, true));
    }

    /// A capture started again after its format was lost: what the stopped run posted (pipewiresrc's "Internal data
    /// stream error" after its "unhandled format") is taken off the bus first and does not end the restarted show;
    /// what comes after is still heard.
    #[test]
    fn a_stopped_captures_messages_are_left_behind() {
        use futures_util::FutureExt;
        gst::init().unwrap();
        let p = gst::Pipeline::new();
        let mut bus = p.bus().unwrap().stream();
        let post = |what: &str| {
            let _ = p.post_message(gst::message::Error::new(gst::StreamError::Failed, what));
        };
        post("stream error: unhandled format");
        post("Internal data stream error.");
        assert_eq!(drain_bus(&mut bus), 2);
        assert_eq!(drain_bus(&mut bus), 0);
        post("after the restart");
        let got = bus.next().now_or_never().flatten();
        match got.as_ref().map(|m| m.view()) {
            Some(gst::MessageView::Error(e)) => {
                assert_eq!(e.error().message(), "after the restart")
            }
            other => panic!("{other:?}"),
        }
    }

    /// What pipewiresrc is asked for, against what compositors offer as pipewiresrc turns their formats into caps
    /// (gstpipewireformat.c): in memory any size of the shared-memory formats (Mutter's BGRx/BGRA, KWin's, the wlr
    /// portal's xRGB), never a DMA-BUF one; zero copy any DMA-BUF modifier and no shared memory, which the memory
    /// path then takes (play_capture). A virtual screen of another size than asked is taken by the second structure.
    #[test]
    fn the_caps_asked_agree_with_what_each_compositor_offers() {
        gst::init().unwrap();
        let shm = [
            "video/x-raw,format=BGRx,width=1920,height=1080,framerate=0/1,max-framerate=60/1",
            "video/x-raw,format=BGRA,width=2560,height=1600,framerate=0/1,max-framerate=60/1",
            "video/x-raw,format=xRGB,width=720,height=1440,framerate=0/1",
            "video/x-raw,format=RGBx,width=1366,height=768,framerate=60/1",
        ];
        let dmabuf = [
            "video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format=XR24:0x0100000000000009,width=1920,height=1080,framerate=0/1",
            "video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format=AR24:0x0200000018601b04,width=2560,height=1440,framerate=0/1",
            "video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format=XR24,width=1280,height=720,framerate=0/1",
        ];
        let agrees = |asked: &str, offered: &str| {
            let a: gst::Caps = asked.parse().expect(asked);
            let o: gst::Caps = offered.parse().expect(offered);
            a.can_intersect(&o)
        };
        for virtual_source in [false, true] {
            let (memory, _) = capture_caps(true, false, virtual_source, 1920, 1080);
            let (zero_copy, _) = capture_caps(false, true, virtual_source, 1920, 1080);
            for o in shm {
                assert!(agrees(&memory, o), "{memory} / {o}");
                assert!(!agrees(&zero_copy, o), "{zero_copy} / {o}");
            }
            for o in dmabuf {
                assert!(agrees(&zero_copy, o), "{zero_copy} / {o}");
                assert!(!agrees(&memory, o), "{memory} / {o}");
            }
        }
        // Square pixels are asked: a compositor's other aspect ratio is not taken in memory.
        let (memory, _) = capture_caps(true, false, false, 1920, 1080);
        assert!(!agrees(
            &memory,
            "video/x-raw,format=BGRx,width=1920,height=1080,pixel-aspect-ratio=2/1"
        ));
    }

    /// LUCH-3I/3J/3K: "Disconnected: Connection terminated" from pulsesrc ended three shows in a row. Turning "play
    /// the sound here too" on mid-show unloaded the null sink the show was recording; now the sink stays while a show
    /// records it, and this computer hears it through a loopback; one turned off mid-show waits for the next show.
    #[test]
    fn a_sink_being_recorded_is_never_unloaded_mid_show() {
        // Starting or ending sessions, as before.
        assert_eq!(mute_step(true, false, false, true), MuteStep::Make);
        assert_eq!(mute_step(false, false, true, true), MuteStep::Unload);
        assert_eq!(mute_step(true, false, true, false), MuteStep::Unload);
        // A setting changed while a show records the null sink.
        assert_eq!(mute_step(true, true, true, false), MuteStep::HearHere);
        assert_eq!(mute_step(true, true, true, true), MuteStep::Nothing);
        assert_eq!(mute_step(true, true, false, true), MuteStep::Nothing);
    }

    /// A show whose sound cannot be recorded at all (no sound server: a desktop without sound, a VM) starts with its
    /// picture alone, luch-kms's too (its pipeline has no picture of its own); a sound-only show does not.
    #[test]
    fn a_sound_that_cannot_start_leaves_the_picture_alone() {
        gst::init().unwrap();
        if gst::ElementFactory::find("pulsesrc").is_none() {
            return;
        }
        // Live by its base class, with no `is-live` of its own: its end is kept from the branch (keep_sound_open).
        {
            use gstreamer_base::prelude::BaseSrcExt;
            let src = gst::ElementFactory::make("pulsesrc").build().unwrap();
            assert!(src
                .downcast_ref::<gstreamer_base::BaseSrc>()
                .is_some_and(|s| s.is_live()));
        }
        let launch = |video: bool| {
            let desc = format!(
                "{}pulsesrc name={SOUND_ELEMENT} server=/nonexistent/luch-test-pulse ! fakesink sync=false",
                if video {
                    "videotestsrc is-live=true ! video/x-raw,width=64,height=64,framerate=30/1 \
                     ! appsink name=v sync=false max-buffers=1 drop=true "
                } else {
                    ""
                }
            );
            gst::parse::launch(&desc)
                .unwrap()
                .downcast::<gst::Pipeline>()
                .unwrap()
        };
        let p = launch(true);
        assert_eq!(first_picture(&p, true, true), Ok(()));
        let v = p
            .by_name("v")
            .unwrap()
            .downcast::<gst_app::AppSink>()
            .unwrap();
        assert!(
            v.try_pull_sample(gst::ClockTime::from_seconds(2)).is_some(),
            "the picture goes on"
        );
        let _ = p.set_state(gst::State::Null);
        // luch-kms's show: the picture is not in this pipeline, its sound goes on as silence.
        let p = launch(false);
        assert_eq!(first_picture(&p, false, true), Ok(()));
        assert_eq!(
            p.by_name(SOUND_ELEMENT)
                .and_then(|e| e.factory())
                .map(|f| f.name().to_string())
                .as_deref(),
            Some("audiotestsrc")
        );
        let _ = p.set_state(gst::State::Null);
        let p = launch(false);
        let e = first_picture(&p, false, false).unwrap_err();
        assert!(e.starts_with("pipeline:"), "{e}");
    }

    /// A sound capture that never handed out sound and then fails (a sound server without anything to record, found
    /// out after the start) is replaced by silence in the running show, on its running time: the show, which waited
    /// for a first sound, plays with its picture.
    #[test]
    fn a_sound_that_never_came_is_silence_in_the_playing_show() {
        gst::init().unwrap();
        let p = gst::parse::launch(&format!(
            "videotestsrc is-live=true ! video/x-raw,width=64,height=64,framerate=30/1 \
             ! appsink name=v sync=false max-buffers=1 drop=true \
             appsrc name={SOUND_ELEMENT} is-live=true format=time \
               caps=audio/x-raw,format=S16LE,rate=48000,channels=2,layout=interleaved \
             ! audioconvert ! appsink name=a sync=false"
        ))
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        p.set_state(gst::State::Playing).unwrap();
        let (v, a) = (
            p.by_name("v")
                .unwrap()
                .downcast::<gst_app::AppSink>()
                .unwrap(),
            p.by_name("a")
                .unwrap()
                .downcast::<gst_app::AppSink>()
                .unwrap(),
        );
        // Its sound's sink waits for a first sound to play: the whole show waits with it.
        std::thread::sleep(Duration::from_millis(300));
        assert!(!sound_came(&p), "nothing recorded yet");
        let old = p.by_name(SOUND_ELEMENT).unwrap();
        let err = gst::message::Error::builder(gst::ResourceError::Failed, "no source to record")
            .src(&old)
            .build();
        let gst::MessageView::Error(err) = err.view() else {
            unreachable!()
        };
        assert!(sound_is_now(&p, err));
        let at = p.current_running_time().unwrap_or(gst::ClockTime::ZERO);
        assert!(silence_for_sound(&p, true));
        assert!(
            !sound_is_now(&p, err),
            "the old capture's later errors are its own"
        );
        let first = a
            .try_pull_sample(gst::ClockTime::from_seconds(2))
            .expect("silence comes");
        let pts = first.buffer().unwrap().pts().unwrap();
        assert!(
            pts + gst::ClockTime::from_mseconds(50) >= at,
            "{pts} on from {at}"
        );
        assert!(
            v.try_pull_sample(gst::ClockTime::from_seconds(2)).is_some(),
            "the picture goes on"
        );
        assert!(sound_came(&p));
        assert_eq!(
            p.state(gst::ClockTime::from_seconds(2)).1,
            gst::State::Playing,
            "the show plays"
        );
        let _ = p.set_state(gst::State::Null);
    }

    /// The same where the capture's failure also ended its stream (basesrc's flow error: an EOS goes down after the
    /// error): a live capture's end is kept from its branch, which then takes the silence (and a luch-kms show, whose
    /// only sink it is, does not end with it).
    #[test]
    fn a_sound_that_ended_before_it_came_is_silence_too() {
        gst::init().unwrap();
        let p = gst::parse::launch(&format!(
            "videotestsrc is-live=true ! video/x-raw,width=64,height=64,framerate=30/1 \
             ! appsink name=v sync=false max-buffers=1 drop=true \
             appsrc name={SOUND_ELEMENT} is-live=true format=time \
               caps=audio/x-raw,format=S16LE,rate=48000,channels=2,layout=interleaved \
             ! audioconvert ! appsink name=a sync=false"
        ))
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        keep_sound_open(&p);
        p.set_state(gst::State::Playing).unwrap();
        let src = p
            .by_name(SOUND_ELEMENT)
            .unwrap()
            .downcast::<gst_app::AppSrc>()
            .unwrap();
        src.end_of_stream().unwrap();
        let (v, a) = (
            p.by_name("v")
                .unwrap()
                .downcast::<gst_app::AppSink>()
                .unwrap(),
            p.by_name("a")
                .unwrap()
                .downcast::<gst_app::AppSink>()
                .unwrap(),
        );
        std::thread::sleep(Duration::from_millis(300));
        assert!(!a.is_eos() && !sound_came(&p));
        assert!(silence_for_sound(&p, true));
        assert!(
            a.try_pull_sample(gst::ClockTime::from_seconds(2)).is_some(),
            "silence after the old stream's end"
        );
        assert!(v.try_pull_sample(gst::ClockTime::from_seconds(2)).is_some());
        let _ = p.set_state(gst::State::Null);
    }

    /// LUCH-3I/3J/3K: an error of the sound's capture ended the picture too. It restarts the sound alone; the
    /// picture's errors still end the show.
    #[test]
    fn a_sound_capture_error_does_not_end_the_picture() {
        gst::init().unwrap();
        let err = |name: &str, text: &str| {
            let src = gst::ElementFactory::make("fakesrc")
                .name(name)
                .build()
                .unwrap();
            gst::message::Error::builder_from_error(gst::glib::Error::new(
                gst::ResourceError::Failed,
                text,
            ))
            .src(&src)
            .debug("../ext/pulse/pulsesrc.c(1010): gst_pulsesrc_stream_state_changed ()")
            .build()
        };
        let sound = err(SOUND_ELEMENT, "Disconnected: Connection terminated");
        let gst::MessageView::Error(e) = sound.view() else {
            unreachable!()
        };
        assert_eq!(on_error(e), OnError::Sound);
        let picture = err("pipewiresrc0", "stream error: target not found");
        let gst::MessageView::Error(e) = picture.view() else {
            unreachable!()
        };
        assert!(matches!(on_error(e), OnError::Ends(_)));
        // The sound's element in a show's pipeline goes by that name.
        let tone = Tone {
            freq: 440.0,
            drift_ppm: 0.0,
            gate: None,
        };
        for pcm in [true, false] {
            let p = pipeline(
                None,
                Size::default(),
                false,
                false,
                false,
                SoundIn {
                    pcm,
                    tone: Some(tone),
                    alone: false,
                    from: None,
                },
                false,
                Picture {
                    buffered: false,
                    codec: luch_proto::session::AVC,
                    size: Size::default(),
                    kbps: 1000,
                    profile: None,
                    steady: false,
                    fps: FPS,
                    encoding: Encoding::Va,
                    hdr: None,
                },
            )
            .unwrap();
            assert!(p.by_name(SOUND_ELEMENT).is_some());
            if pcm {
                continue;
            }
            // Started again in a playing pipeline, it delivers again.
            let a = p
                .by_name("a")
                .unwrap()
                .downcast::<gst_app::AppSink>()
                .unwrap();
            p.set_state(gst::State::Playing).unwrap();
            let pull = || a.try_pull_sample(gst::ClockTime::from_seconds(2)).is_some();
            assert!(pull());
            assert!(restart_sound(&p));
            for _ in 0..20 {
                let _ = a.try_pull_sample(gst::ClockTime::ZERO);
            }
            assert!(pull());
            p.set_state(gst::State::Null).unwrap();
        }
    }

    #[test]
    fn only_a_format_that_did_not_agree_is_tried_in_memory() {
        assert!(memory_may_help(
            "pipeline: stream error: unhandled format (Some(\"../src/gst/gstpipewiresrc.c(748)\"))"
        ));
        assert!(memory_may_help(
            "pipeline: could not link vapostproc1 to v, vapostproc1 can't handle caps"
        ));
        // LUCH-2N/2O (CachyOS): PipeWire found no format both sides take: in memory there are others to offer.
        assert!(memory_may_help(
            "pipeline: stream error: no more input formats (Some(\"../src/gst/gstpipewiresrc.c(712)\"))"
        ));
        // The VPU refused the screen's DMA-BUFs (a size it cannot read): through the converter in memory.
        assert!(memory_may_help(&format!(
            "pipeline: stream error: {}: a 1080x2340 DMA-BUF is not in whole macroblocks",
            crate::hantro::NO_SUCH_DMABUF
        )));
        assert!(!memory_may_help("pipeline: stream error: target not found"));
        assert!(!memory_may_help("pipeline: no element \"vapostproc\""));
    }

    /// LUCH-3B (NVIDIA), 3C (AMD on SteamOS), 2A (Intel on Fedora): the portal's path needed VA-API and failed with
    /// "no VA-API driver ..." where there was none. With a software H.264 encoder it shows in H.264 on the CPU.
    #[test]
    fn without_va_api_the_portal_path_encodes_h264_in_software() {
        use luch_proto::session::{AV1, AVC};
        // The one rung of a receiver not of ours, and how it is encoded.
        let encoding_for = |codec, can: &Can| {
            rungs_for(codec, &[], &can.gpu(), can.cpu().is_some())
                .first()
                .map(|r| {
                    if r.gpu {
                        Encoding::Va
                    } else {
                        can.cpu().unwrap()
                    }
                })
        };
        let nvidia = Can {
            vapostproc: false,
            va: vec![],
            gst: Some("x264enc"),
            ffmpeg: None,
            convert: true,
        };
        assert_eq!(encoding_for(AVC, &nvidia), Some(Encoding::Gst("x264enc")));
        assert_eq!(portal_codecs(&nvidia), vec![AVC]);
        // Only FFmpeg's encoder (a distribution's build), no GStreamer one.
        let ffmpeg = Can {
            gst: None,
            ffmpeg: Some("libx264"),
            ..nvidia.clone()
        };
        assert_eq!(
            encoding_for(AVC, &ffmpeg),
            Some(Encoding::Ffmpeg("libx264"))
        );
        // VA-API's encoder opens, but vapostproc is not there (Fedora without the VA plugin): the CPU, and no AV1.
        let no_post = Can {
            va: vec![AV1, AVC],
            ..nvidia.clone()
        };
        assert_eq!(portal_codecs(&no_post), vec![AVC]);
        assert_eq!(encoding_for(AV1, &no_post), None);
        assert_eq!(encoding_for(AVC, &no_post), Some(Encoding::Gst("x264enc")));
        // The GPU first where it can.
        let intel = Can {
            vapostproc: true,
            ..no_post.clone()
        };
        assert_eq!(encoding_for(AVC, &intel), Some(Encoding::Va));
        assert_eq!(portal_codecs(&intel), vec![AV1, AVC]);
        // Neither: nothing to offer, and capture_missing says why.
        let none = Can {
            gst: None,
            ..Can::default()
        };
        assert_eq!(encoding_for(AVC, &none), None);
        assert!(portal_codecs(&none).is_empty());
        let have = |e: &str| e != "vapostproc";
        assert_eq!(
            lacks(true, "pipewiresrc", true, false, have, true, &nvidia),
            None,
            "a software encoder is enough"
        );
        assert_eq!(
            lacks(true, "pipewiresrc", true, false, have, true, &none),
            Some(Missing::VaDriver)
        );
        assert_eq!(
            lacks(
                true,
                "pipewiresrc",
                true,
                false,
                |e| e != "pipewiresrc",
                true,
                &nvidia
            ),
            Some(Missing::Plugin("pipewiresrc")),
            "a missing plugin is still told"
        );
        // The X11 path (LUCH-44) needs ximagesrc, not PipeWire's.
        assert_eq!(
            lacks(
                true,
                "ximagesrc",
                true,
                false,
                |e| e != "pipewiresrc",
                true,
                &nvidia
            ),
            None
        );
        assert_eq!(
            lacks(
                true,
                "ximagesrc",
                true,
                false,
                |e| e != "ximagesrc",
                true,
                &nvidia
            ),
            Some(Missing::Plugin("ximagesrc"))
        );
        assert!(
            missing_words(Missing::Plugin("ximagesrc"), Family::Debian, None, false)
                .contains("gstreamer1.0-plugins-good")
        );
    }

    /// The SPS NAL unit (header byte first) of an Annex B access unit's start.
    fn sps_nal(au: &[u8]) -> Option<Vec<u8>> {
        let at = au
            .windows(4)
            .position(|w| w[..3] == [0, 0, 1] && w[3] & 0x1f == 7)?
            + 3;
        let end = au[at..]
            .windows(3)
            .position(|w| w == [0, 0, 1])
            .map_or(au.len(), |n| at + n);
        let mut nal = au[at..end].to_vec();
        while nal.last() == Some(&0) {
            nal.pop(); // the next start code's leading zero
        }
        Some(nal)
    }

    /// The CPU's ways end to end, a test picture in place of the portal's: wired as a session wires them, each sends
    /// an IDR with its SPS first, P-frames after it, and another IDR when one is asked for.
    #[test]
    fn the_cpu_encodes_the_picture_and_a_keyframe_when_asked() {
        gst::init().unwrap();
        let mut ways = Vec::new();
        for e in ["x264enc", "openh264enc"] {
            if gst::ElementFactory::find(e).is_some() {
                ways.push(Encoding::Gst(e));
            } else {
                eprintln!("no {e} here: skipped");
            }
        }
        match crate::enc::software_encoder() {
            Some(e) => ways.push(Encoding::Ffmpeg(e)),
            None => eprintln!("FFmpeg has no software H.264 here: skipped"),
        }
        for encoding in ways {
            let size = Size {
                width: 320,
                height: 180,
            };
            let pic = Picture {
                buffered: false,
                codec: luch_proto::session::AVC,
                size,
                kbps: 2000,
                profile: None,
                steady: false,
                fps: FPS,
                encoding,
                hdr: None,
            };
            let desc = format!(
                "videotestsrc is-live=true pattern=ball ! video/x-raw,width=640,height=480,framerate=30/1 \
                 {}! appsink name=v sync=false max-buffers=1 drop=true \
                 audiotestsrc is-live=true ! audioconvert ! audio/x-raw,rate=48000,channels=2 \
                 ! opusenc frame-size=5 ! appsink name=a sync=false",
                cpu_chain(size, pic)
            );
            let p = gst::parse::launch(&desc)
                .unwrap()
                .downcast::<gst::Pipeline>()
                .unwrap();
            let (rx, d) = pair();
            rx.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let video = Arc::new(Tx::udp(KIND_VIDEO, vec![d]));
            let audio = Arc::new(Tx::udp(KIND_AUDIO, vec![]));
            let idr = Arc::new(IdrGate::new(Duration::from_millis(100)));
            wire(
                &p,
                video,
                audio,
                idr.clone(),
                pic,
                false,
                Start::started(&Start::new().0).0,
            );
            p.set_state(gst::State::Playing).unwrap();
            let mut buf = [0u8; 2048];
            // The first datagram of each frame (its offset 0) and whether it is an IDR.
            let mut next = |want_idr: bool| -> Vec<u8> {
                for _ in 0..400 {
                    let n = rx.recv(&mut buf).expect("a frame");
                    let (h, shard) = luch_proto::wire::Header::parse(&buf[..n]).unwrap();
                    if h.index == 0 && h.flags & 4 == 0 && (h.flags & F_IDR != 0) == want_idr {
                        return shard.to_vec();
                    }
                }
                panic!("{encoding:?}: no frame with idr={want_idr}");
            };
            let sps = |b: &[u8]| {
                b.windows(4)
                    .any(|w| w[..3] == [0, 0, 1] && w[3] & 0x1f == 7)
            };
            let first = next(true);
            assert!(sps(&first), "{encoding:?}: an IDR without its SPS");
            // The SPS says SDR BT.709, limited range, as `start.video.color` does (luch_proto::color::SDR): a
            // receiver does not have to guess the matrix. GStreamer's openh264enc writes no colour description.
            let nal = sps_nal(&first).expect("the SPS");
            let said = luch_proto::h264::read_sps(&nal).and_then(|s| s.signal);
            if encoding != Encoding::Gst("openh264enc") {
                assert_eq!(
                    said,
                    Some(luch_proto::h264::Signal {
                        full_range: false,
                        colour: Some((1, 1, 1))
                    }),
                    "{encoding:?}"
                );
            }
            next(false);
            idr.request();
            assert!(sps(&next(true)), "{encoding:?}: the keyframe asked for");
            p.set_state(gst::State::Null).unwrap();
        }
    }

    /// The portal's rung has started when its first keyframe went out; an encoder that will not open (or encode)
    /// before that is a refusal at the start, which the show answers with the next rung.
    #[test]
    fn the_encoder_tells_the_start_or_its_refusal() {
        use crate::ladder::Begun;
        gst::init().unwrap();
        let run = |encoding: Encoding| {
            let size = Size {
                width: 320,
                height: 180,
            };
            let pic = Picture {
                buffered: false,
                codec: luch_proto::session::AVC,
                size,
                kbps: 2000,
                profile: None,
                steady: false,
                fps: FPS,
                encoding,
                hdr: None,
            };
            let desc = format!(
                "videotestsrc is-live=true pattern=ball ! video/x-raw,width=640,height=480,framerate=30/1 \
                 {}! appsink name=v sync=false max-buffers=1 drop=true \
                 audiotestsrc is-live=true ! audioconvert ! audio/x-raw,rate=48000,channels=2 \
                 ! opusenc frame-size=5 ! appsink name=a sync=false",
                cpu_chain(size, pic)
            );
            let p = gst::parse::launch(&desc)
                .unwrap()
                .downcast::<gst::Pipeline>()
                .unwrap();
            let video = Arc::new(Tx::udp(KIND_VIDEO, vec![]));
            let audio = Arc::new(Tx::udp(KIND_AUDIO, vec![]));
            let idr = Arc::new(IdrGate::new(Duration::from_millis(100)));
            let (started, begun) = Start::new();
            wire(&p, video, audio, idr, pic, false, started);
            p.set_state(gst::State::Playing).unwrap();
            let until = std::time::Instant::now() + Duration::from_secs(5);
            while *begun.borrow() == Begun::Waiting && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            p.set_state(gst::State::Null).unwrap();
            let b = begun.borrow().clone();
            b
        };
        match crate::enc::software_encoder() {
            Some(e) => assert_eq!(run(Encoding::Ffmpeg(e)), Begun::Started),
            None => eprintln!("FFmpeg has no software H.264 here: skipped"),
        }
        if gst::ElementFactory::find("x264enc").is_some() {
            assert_eq!(run(Encoding::Gst("x264enc")), Begun::Started);
        }
        // An encoder FFmpeg does not have: refused before anything went out.
        match run(Encoding::Ffmpeg("no_such_h264_encoder")) {
            Begun::Refused(e) => assert!(crate::ladder::portal_refused(&e), "{e}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_missing_element_is_told_with_the_package_to_install() {
        let fedora_intel = missing_words(Missing::VaDriver, Family::Fedora, Some(0x8086), true);
        assert!(
            fedora_intel.contains("libva-intel-media-driver"),
            "{fedora_intel}"
        );
        let amd = missing_words(Missing::VaDriver, Family::Fedora, Some(0x1002), false);
        assert!(amd.contains("mesa-va-drivers-freeworld"), "{amd}");
        assert!(
            missing_words(Missing::VaDriver, Family::Arch, Some(0x10de), false).contains("NVIDIA")
        );
        let plugin = missing_words(Missing::Plugin("vapostproc"), Family::Arch, None, true);
        assert!(
            plugin.contains("gst-plugin-va") && plugin.contains("fast mode"),
            "{plugin}"
        );
        let alt = missing_words(Missing::Plugin("pipewiresrc"), Family::Alt, None, false);
        assert!(
            alt.contains("install pipewire") && !alt.contains("fast"),
            "{alt}"
        );
        let other = missing_words(Missing::Plugin("pulsesrc"), Family::Other, None, false);
        assert!(
            other.contains("gstreamer1.0-pulseaudio (its name on Debian)"),
            "{other}"
        );
    }

    /// While the picture is asked for, Stats says by what: the portal's dialog, the click an X11 desktop waits for,
    /// and nothing for a monitor or window named on an X11 desktop (no dialog is open there: LUCH-44).
    #[test]
    fn a_show_being_asked_for_says_by_what() {
        use crate::x11::Route;
        let click = asking(Route::X11, SourceType::WINDOW, false);
        assert_eq!(
            (click["state"].as_str(), click["asks"].as_str()),
            (Some("asking"), Some("click"))
        );
        assert!(click["waiting_for"].as_str().unwrap().contains("click"));
        assert_eq!(asking(Route::X11, SourceType::WINDOW, true), json!({}));
        assert_eq!(asking(Route::X11, SourceType::MONITOR, false), json!({}));
        assert_eq!(asking(Route::X11, SourceType::MONITOR, true), json!({}));
        for route in [Route::Portal, Route::PortalThenX11] {
            let d = asking(route, SourceType::MONITOR, false);
            assert_eq!(
                (d["state"].as_str(), d["asks"].as_str()),
                (Some("asking"), Some("dialog"))
            );
            assert!(d["waiting_for"].as_str().unwrap().contains("dialog"));
        }
    }

    /// Where the portal does not share (none here: no session bus), the X server's picture is asked for instead, and
    /// what is asked changes with it: a click on the window to show, not the dialog.
    #[tokio::test]
    async fn the_portal_not_sharing_turns_the_asking_to_a_click() {
        // zbus's own way to the session bus: the address, else the runtime directory's, else /run/user/<uid>'s.
        let dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| format!("/run/user/{}", unsafe { libc::getuid() }).into());
        let bus = dir.join("bus").exists();
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() || bus {
            eprintln!("a session bus (its portal may answer): skipped");
            return;
        }
        gst::init().unwrap();
        let heard = Mutex::new(Vec::new());
        let cancel = tokio::sync::Notify::new();
        // The X server's wait for a click ends at once, wherever a display is there to wait on.
        cancel.notify_one();
        let r = capture(
            SourceType::WINDOW,
            false,
            crate::x11::Route::PortalThenX11,
            None,
            &cancel,
            &|v| heard.lock().unwrap().push(v),
        )
        .await;
        assert!(r.is_err());
        let heard = heard.into_inner().unwrap();
        assert_eq!(heard.len(), 1, "{heard:?}");
        assert_eq!(heard[0]["asks"], "click");
    }

    /// A dialog given up on is closed by its Request's path: ashpd's token for the call, under the caller's name.
    #[test]
    fn a_portal_request_is_found_by_its_token() {
        let (a, b) = (
            handle_token(&StartCastOptions::default()).unwrap(),
            handle_token(&StartCastOptions::default()).unwrap(),
        );
        assert!(a.starts_with("ashpd_") && a != b, "{a} {b}");
        assert!(handle_token(&ashpd::desktop::remote_desktop::StartOptions::default()).is_some());
        assert_eq!(
            request_path(":1.42", "ashpd_x"),
            "/org/freedesktop/portal/desktop/request/1_42/ashpd_x"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_dialog_nobody_answers_ends_with_words() {
        let never = tokio::sync::Notify::new();
        let r = dialog(
            std::future::pending::<ashpd::Result<()>>(),
            &never,
            PORTAL_WAIT,
        )
        .await;
        assert_eq!(r.err(), Some(PORTAL_UNANSWERED));
        assert!(expected_end(PORTAL_UNANSWERED) && expected_end(PORTAL_STOPPED));
        let stop = tokio::sync::Notify::new();
        stop.notify_one(); // a Stop that came before the wait is not lost
        let r = dialog(
            std::future::pending::<ashpd::Result<()>>(),
            &stop,
            PORTAL_WAIT,
        )
        .await;
        assert_eq!(r.err(), Some(PORTAL_STOPPED));
    }

    /// X11 is told by XDG_SESSION_TYPE, and where a user unit lacks it (i3, Xfce, Cinnamon, MATE) or startx left
    /// "tty", by a DISPLAY without a WAYLAND_DISPLAY.
    #[test]
    fn an_x11_session_is_told_without_xdg_session_type() {
        assert!(x11_session("x11", "", ":0"));
        assert!(x11_session("x11", "", ""));
        assert!(x11_session("", "", ":0"), "a user unit with DISPLAY only");
        assert!(x11_session("tty", "", ":0"), "startx");
        assert!(
            !x11_session("wayland", "wayland-0", ":0"),
            "Xwayland's DISPLAY is no X11 session"
        );
        assert!(!x11_session("", "wayland-0", ":0"));
        assert!(!x11_session("tty", "", ""), "a console");
        assert!(!x11_session("", "", ""));
    }

    /// luch-kms' note that NVIDIA's card has a display and no plane, as kms.c writes it: the words luchd looks for.
    #[test]
    fn luch_kms_says_the_nvidia_note_luchd_looks_for() {
        let kms = include_str!("../../luch-kms/src/kms.c");
        assert!(kms.contains(KMS_NVIDIA_NO_PLANE), "{KMS_NVIDIA_NO_PLANE}");
        assert!(kms.contains(&format!("#define SCREEN_OFF_WORDS \"{SCREEN_OFF}")));
    }

    #[test]
    fn a_luch_kms_without_its_permission_is_said_before_the_show() {
        let f = std::env::temp_dir().join(format!("luch-kms-nocap-{}", uuid::Uuid::new_v4()));
        std::fs::write(&f, b"#!/bin/sh\n").unwrap();
        let why = kms_permission_missing_for(&f, false).unwrap();
        assert!(why.contains("Allow the fast mode again"), "{why}");
        // setcap is suggested only for a file root owns.
        let roots = permission_words("/usr/local/libexec/luch/luch-kms", true);
        assert!(
            roots.contains("setcap cap_sys_admin+ep /usr/local/libexec/luch/luch-kms"),
            "{roots}"
        );
        let users = permission_words("/home/a/.local/bin/luch-kms", false);
        assert!(!users.contains("setcap"), "{users}");
        assert!(users.contains("Allow the fast mode again"), "{users}");
        assert_eq!(
            kms_permission_missing_for(&f, true),
            None,
            "a luch-kms --serve has its own"
        );
        assert_eq!(
            kms_permission_missing_for(std::path::Path::new("luch-kms"), false),
            None,
            "not a file here"
        );
        let _ = std::fs::remove_file(f);
    }

    /// What is nobody's failure is told, not reported: a missing CAP_SYS_ADMIN (LUCH-2B), the shared screen gone
    /// (LUCH-38, 19), a busy receiver (LUCH-2U), luch-kms not installed (LUCH-2E).
    #[test]
    fn outcomes_are_told_and_not_reported() {
        // Each case checked, the wrong ones listed together.
        let mut wrong: Vec<String> = Vec::new();
        let mut check = |ok: bool, what: &str| {
            if !ok {
                wrong.push(what.to_string());
            }
        };
        // LUCH-2B: luch-kms' own words.
        let cap = kms_end(
            "luch-kms: cannot read the screen without CAP_SYS_ADMIN: sudo setcap cap_sys_admin+ep /usr/bin/luch-kms"
                .into(),
        );
        check(cap.is_outcome(), "LUCH-2B: CAP_SYS_ADMIN");
        // NVIDIA's card with a display and no plane: under X11 NVIDIA's X driver, told; under Wayland a screen off.
        let nvidia = "luch-kms: the screen is off or asleep: no display shows a picture now \
                      (NVIDIA: under X11 NVIDIA's X driver shows the screen without KMS)";
        let x11 = kms_end_in(nvidia.into(), true);
        check(
            x11.is_outcome() && !quiet_end(x11.text()) && x11.text().contains("X11"),
            "NVIDIA under X11: said, not quiet",
        );
        check(
            quiet_end(kms_end_in(nvidia.into(), false).text()),
            "NVIDIA under Wayland: the screen is off",
        );
        // A dead helper is still a failure.
        check(
            !kms_end("luch-kms stopped sending (failed to fill whole buffer)".into()).is_outcome(),
            "a dead helper is a failure",
        );
        // LUCH-38 / 19: the portal's stream went away.
        gst::init().unwrap();
        let src = gst::ElementFactory::make("fakesrc").build().unwrap();
        let gone = gst::message::Error::builder_from_error(gst::glib::Error::new(
            gst::ResourceError::NotFound,
            "stream error: target not found",
        ))
        .src(&src)
        .build();
        let gst::MessageView::Error(e) = gone.view() else {
            unreachable!()
        };
        check(
            End::from(pipeline_error(e)).is_outcome(),
            "LUCH-38: target not found",
        );
        // LUCH-2U: a receiver that is busy, in words and not as its JSON.
        let busy = receiver_error(&json!({"t": "error", "code": "busy", "for": "start",
            "detail": "Phone is showing its screen here"}));
        check(!busy.contains('{'), "LUCH-2U: busy in words");
        check(End::from(busy).is_outcome(), "LUCH-2U: busy is an outcome");
        // LUCH-2E: the fast mode without luch-kms.
        check(
            End::from(kms_not_installed(std::path::Path::new("luch-kms"))).is_outcome(),
            "LUCH-2E: no luch-kms",
        );
        // The capability on file, but the kernel ignores it.
        let nosuid =
            cap_ignored(true, true, false, "/home/u/.local/bin/luch-kms").unwrap_or_default();
        check(
            nosuid.contains("nosuid") && !nosuid.contains("sudo setcap"),
            "the capability ignored on a nosuid mount",
        );
        let nnp = cap_ignored(true, false, true, "/usr/bin/luch-kms").unwrap_or_default();
        check(
            nnp.contains("NoNewPrivileges"),
            "the capability ignored under NoNewPrivileges",
        );
        check(
            cap_ignored(true, false, false, "/usr/bin/luch-kms").is_none(),
            "a capability that works",
        );
        check(
            cap_ignored(false, true, true, "/usr/bin/luch-kms").is_none(),
            "no capability on file",
        );
        // An unknown error stays a failure.
        check(
            !End::from("pipeline: internal data stream error".to_string()).is_outcome(),
            "an unknown error",
        );
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn a_cancelled_dialog_or_a_receiver_that_ended_it_is_no_failure() {
        let cancelled = portal_error(
            "portal",
            ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled),
        );
        assert!(expected_end(&cancelled));
        for reason in ["screen_closed", "replaced", "back"] {
            let v = json!({"t": "stop", "by": "receiver", "reason": reason});
            assert!(expected_end(&receiver_stop(&v).unwrap()), "{reason}");
        }
        let not_shown = json!({"t": "stop", "by": "receiver", "reason": "screen_not_shown"});
        assert_eq!(receiver_stop(&not_shown), None);
        let failed = portal_error(
            "portal",
            ashpd::Error::Portal(ashpd::PortalError::InvalidArgument(
                "Restore token is not valid".into(),
            )),
        );
        assert!(!expected_end(&failed));
        assert!(!expected_end("pipeline: no element \"vapostproc\""));
        // A D-Bus error by its name and words, not as "FDO error" (LUCH-2P).
        use ashpd::zbus::{fdo, Error as Bus};
        let denied = || Bus::FDO(Box::new(fdo::Error::AccessDenied("not allowed".into())));
        let want = "portal: org.freedesktop.DBus.Error.AccessDenied: not allowed";
        assert_eq!(
            portal_error(
                "portal",
                ashpd::Error::Portal(ashpd::PortalError::ZBus(denied()))
            ),
            want
        );
        assert_eq!(portal_error("portal", ashpd::Error::Zbus(denied())), want);
        assert!(refused_restore_token(&ashpd::Error::Portal(
            ashpd::PortalError::InvalidArgument("Restore token is not valid".into())
        )));
    }

    #[test]
    fn a_portal_without_screen_sharing_is_said_in_words() {
        // LUCH-44: Cinnamon on X11 (xdg-desktop-portal 1.18 with the XApp backend) has no ScreenCast; the bus says
        // so as InvalidArgs, in the desktop's language.
        use ashpd::zbus::{fdo, Error as Bus};
        let missing = |words: &str| Bus::FDO(Box::new(fdo::Error::InvalidArgs(words.into())));
        for words in [
            "Интерфейс “org.freedesktop.portal.ScreenCast” не существует",
            "No such interface “org.freedesktop.portal.ScreenCast”",
        ] {
            let said = portal_error("portal", ashpd::Error::Zbus(missing(words)));
            assert!(said.starts_with(NO_SCREENCAST), "{said}");
            let said = portal_error(
                "portal",
                ashpd::Error::Portal(ashpd::PortalError::ZBus(missing(words))),
            );
            assert!(said.starts_with(NO_SCREENCAST), "{said}");
        }
        let unknown = Bus::FDO(Box::new(fdo::Error::UnknownInterface(
            "org.freedesktop.portal.ScreenCast".into(),
        )));
        let said = portal_error("portal", ashpd::Error::Zbus(unknown));
        assert!(said.starts_with(NO_SCREENCAST));
        // Told to the person, not a crash report: one per attempt on every such desktop (review).
        assert!(expected_end(&said) && !quiet_end(&said));
        // Another InvalidArgs (a bad option) stays as the bus said it.
        let other = portal_error("portal", ashpd::Error::Zbus(missing("bad option")));
        assert_eq!(
            other,
            "portal: org.freedesktop.DBus.Error.InvalidArgs: bad option"
        );
    }
    #[test]
    fn a_portal_without_remote_desktop_still_shares_the_screen() {
        // Phosh's and Sway's portal (wlr) has ScreenCast but no RemoteDesktop: the screencast alone is asked.
        assert!(remote_falls_back(NO_SCREENCAST));
        assert!(remote_falls_back("RemoteDesktop: something else"));
        assert!(!remote_falls_back(PORTAL_CANCELLED));
    }

    #[test]
    fn a_virtual_screen_takes_any_size_when_its_own_will_not_agree() {
        // LUCH-4D..4I, 3V, 40: KWin's virtual output (or a restored one) at another size than the receiver's made
        // fixed width and height agree on nothing ("no more input formats"), at the start or once it changed size
        // mid-show (not-negotiated). The receiver's size first, then any: the scaler makes it the receiver's.
        gst::init().unwrap();
        for (in_memory, on_gpu) in [(true, false), (true, true), (false, true)] {
            let (caps, fit) = capture_caps(in_memory, on_gpu, true, 1920, 1080);
            let parsed: gst::Caps = caps.parse().expect(&caps);
            assert_eq!(parsed.size(), 2, "{caps}");
            let first = parsed.structure(0).unwrap();
            assert_eq!(first.get::<i32>("width").ok(), Some(1920), "{caps}");
            assert_eq!(first.get::<i32>("height").ok(), Some(1080), "{caps}");
            let any = parsed.structure(1).unwrap();
            assert!(
                !any.has_field("width") && !any.has_field("height"),
                "{caps}"
            );
            assert_eq!(
                parsed.features(0).unwrap().contains("memory:DMABuf"),
                !in_memory,
                "{caps}"
            );
            assert_eq!(
                parsed.features(1).unwrap().contains("memory:DMABuf"),
                !in_memory,
                "{caps}"
            );
            // In memory on the GPU the scaler puts it at the receiver's size; on the CPU cpu_chain does.
            assert_eq!(
                fit.contains("add-borders=true"),
                in_memory && on_gpu,
                "{fit}"
            );
        }
        // A screen or a window: any size, as before.
        let (caps, _) = capture_caps(true, false, false, 1920, 1080);
        assert_eq!(caps, "video/x-raw,pixel-aspect-ratio=1/1");
        let (caps, _) = capture_caps(false, true, false, 1920, 1080);
        assert_eq!(caps, "video/x-raw(memory:DMABuf)");
    }

    #[test]
    fn a_kept_choice_that_will_not_agree_on_a_format_is_forgotten() {
        // LUCH-4D..4H, 3V, 40: one show after another failed at once on a restored portal choice; forgotten, the
        // next show asks with the dialog and gets a fresh stream.
        let dir = std::env::temp_dir().join(format!("luch-tokens-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // The plain ScreenCast's and the RemoteDesktop's (input::portal, a receiver that takes input) (review).
        let all = [
            "restore-token",
            "restore-token-virtual",
            "restore-token-window",
            "restore-token-remote",
            "restore-token-remote-virtual",
            "restore-token-remote-window",
        ];
        for f in all.iter().chain(["keep"].iter()) {
            std::fs::write(dir.join(f), "t").unwrap();
        }
        forget_restore_tokens(&dir);
        for f in all {
            assert!(!dir.join(f).exists(), "{f}");
        }
        assert!(dir.join("keep").exists());
        std::fs::remove_dir_all(&dir).unwrap();
        // Which failures forget it: the format ones, not a stream that went away.
        assert!(forgets_choice(
            "pipeline: stream error: no more input formats (Some(\"x\"))"
        ));
        assert!(forgets_choice(
            "pipeline: stream error: unhandled format (Some(\"x\"))"
        ));
        assert!(!forgets_choice(&format!("{SCREEN_GONE}: show again")));
        // An encoder's refusal the ladder steps past is no fault of the kept choice (review).
        assert!(!forgets_choice(
            "pipeline: Internal data stream error. (Some(\"/GstPipeline:pipeline0/GstVaPostProc:vapostproc0: \
             streaming stopped, reason not-negotiated (-4)\"))"
        ));
        assert!(!forgets_choice("pipeline: could not link vapostproc1 to v"));
        // The words the person sees after it.
        let said =
            format_failure_words("pipeline: stream error: no more input formats (Some(\"x\"))");
        assert!(said.starts_with(FORMAT_REFUSED), "{said}");
        assert_eq!(format_failure_words("pipeline: other"), "pipeline: other");
    }

    #[test]
    fn luchds_own_stream_is_never_moved_to_the_null_sink() {
        let list = "Sink Input #362\n\tSink: 64\n\tProperties:\n\t\tapplication.name = \"Cassette\"\n\
                    \t\tapplication.process.id = \"2\"\n\
                    Sink Input #370\n\tSink: 64\n\tProperties:\n\t\tapplication.name = \"Luch\"\n\
                    \t\tapplication.process.id = \"4242\"\n\
                    Sink Input #371\n\tSink: 61\n\tProperties:\n\t\tapplication.process.id = \"77\"\n";
        assert_eq!(others_inputs_on(list, "64", 4242), ["362"]);
        assert_eq!(others_inputs_on(list, "61", 4242), ["371"]);
        assert_eq!(others_inputs_on(list, "64", 1), ["362", "370"]);
    }

    #[test]
    fn what_luchd_records() {
        let list = "Source Output #10\n\tSource: 90\n\tProperties:\n\t\tapplication.process.id = \"4242\"\n\
                    Source Output #11\n\tSource: 56\n\tProperties:\n\t\tapplication.process.id = \"9\"\n";
        assert_eq!(list_sources_of(list, 4242), ["90"]);
        assert!(list_sources_of(list, 1).is_empty());
    }

    /// The headset came back and is the default: luchd's recording of the laptop's speakers' monitor moves there;
    /// one of the null sink, or of a microphone, stays.
    #[test]
    fn a_recording_follows_the_new_default_output() {
        let list = "Source Output #10\n\tSource: 90\n\tProperties:\n\t\tapplication.process.id = \"4242\"\n\
                    Source Output #12\n\tSource: 91\n\tProperties:\n\t\tapplication.process.id = \"4242\"\n\
                    Source Output #13\n\tSource: 92\n\tProperties:\n\t\tapplication.process.id = \"4242\"\n\
                    Source Output #11\n\tSource: 90\n\tProperties:\n\t\tapplication.process.id = \"9\"\n";
        let ours = outputs_of(list, 4242);
        assert_eq!(ours.len(), 3);
        assert_eq!(ours[0], ("10".to_string(), "90".to_string()));
        let names: std::collections::HashMap<String, String> = [
            ("90", "alsa_output.pci.analog-stereo.monitor"),
            ("91", "luch_cast.monitor"),
            ("92", "alsa_input.pci.analog-stereo"),
            ("95", "bluez_output.AA_BB.1.monitor"),
        ]
        .into_iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        assert_eq!(to_follow(&ours, &names, "95"), ["10"]);
        assert!(to_follow(&ours, &names, "90").is_empty(), "on it already");
    }

    #[test]
    fn frame_is_sharded_and_reassembles() {
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        let to = match rx.local_addr().unwrap() {
            std::net::SocketAddr::V4(a) => a,
            _ => unreachable!(),
        };
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.connect(to).unwrap();
        let tx = Tx::udp(KIND_VIDEO, vec![Dest::of(sock)]);
        tx.seq.store(7, Ordering::Relaxed);
        let frame: Vec<u8> = (0..SHARD * 2 + 100).map(|i| i as u8).collect();
        tx.send_frame(&frame, F_IDR, 1234, 5);
        let mut got = Vec::new();
        let mut buf = [0u8; 2000];
        for i in 0..3u16 {
            let n = rx.recv(&mut buf).unwrap();
            assert_eq!(u16::from_be_bytes([buf[2], buf[3]]), i);
            assert_eq!(u16::from_be_bytes([buf[4], buf[5]]), 3);
            assert_eq!(u32::from_be_bytes(buf[8..12].try_into().unwrap()), 7);
            got.extend_from_slice(&buf[HEADER..n]);
        }
        assert_eq!(got, frame);
    }

    /// The same bytes as the receiver's MediaCryptTest.sealedTheSameOnEveryImplementation (luch-android).
    #[test]
    fn a_frame_is_sealed_as_the_receiver_opens_it() {
        let key: Vec<u8> = (0..16).collect();
        let plain = b"luch frame";
        // Video, IDR, shard 3 of 1 (the index is not authenticated), seq 7, pts 1000, host latency 0.5 ms.
        let h = header(
            KIND_VIDEO,
            F_IDR,
            3,
            1,
            7,
            1000,
            (plain.len() + TAG) as u32,
            5,
        );
        let sealed = Seal::new(&key).unwrap().seal(&h, plain);
        assert_eq!(
            sealed
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            "c88e092ce36d77f6a5954720c3a59966db75e601486ef8e09989"
        );
    }

    #[test]
    fn the_media_key_comes_from_ready() {
        assert_eq!(media_key(&json!({"t": "ready"})).unwrap(), None);
        let k =
            media_key(&json!({"crypt": "aes-128-gcm", "key": "AAECAwQFBgcICQoLDA0ODw=="})).unwrap();
        assert_eq!(k.unwrap(), (0..16).collect::<Vec<u8>>());
        assert!(media_key(&json!({"crypt": "aes-128-gcm", "key": "AAEC"})).is_err());
        assert!(media_key(&json!({"crypt": "chacha", "key": "AAEC"})).is_err());
    }

    /// Sealed frames go out sharded like plain ones, the length counting the tag; each receiver of a group gets its
    /// own delay D in the header and its own seal over that header: opened the receiver's way (MediaCrypt.aad: the
    /// header as received, index and parity bit cleared), they are the frame.
    #[test]
    fn a_sealed_frame_is_sharded_and_opens() {
        let keys = [[9u8; 16], [7u8; 16]];
        let (rx_a, mut da) = pair();
        let (rx_b, mut db) = pair();
        da.seal = Seal::new(&keys[0]);
        db.seal = Seal::new(&keys[1]);
        da.delay = AtomicU16::new(1500);
        db.delay = AtomicU16::new(40);
        let tx = Tx::udp(KIND_VIDEO, vec![da, db]);
        tx.seq.store(3, Ordering::Relaxed);
        tx.start_timeline();
        let frame: Vec<u8> = (0..SHARD + 10).map(|i| i as u8).collect();
        tx.send_frame(&frame, F_IDR, 1234, 5);
        for (rx, key, delay) in [(&rx_a, keys[0], 1500u16), (&rx_b, keys[1], 40)] {
            let (mut got, mut buf, mut first) = (Vec::new(), [0u8; 2000], [0u8; HEADER]);
            for i in 0..2 {
                let n = rx.recv(&mut buf).unwrap();
                if i == 0 {
                    first.copy_from_slice(&buf[..HEADER]);
                }
                got.extend_from_slice(&buf[HEADER..n]);
            }
            assert_eq!(u16::from_be_bytes([first[22], first[23]]), delay);
            assert_eq!(
                u32::from_be_bytes(first[16..20].try_into().unwrap()) as usize,
                frame.len() + TAG
            );
            assert_ne!(
                &got[..frame.len()],
                &frame[..],
                "on the wire it is not the frame"
            );
            let mut aad = first;
            aad[1] &= !F_PARITY;
            aad[2] = 0;
            aad[3] = 0;
            let mut nonce = [0u8; 12];
            nonce[0] = KIND_VIDEO;
            nonce[4..8].copy_from_slice(&first[8..12]);
            let open = ring::aead::LessSafeKey::new(
                ring::aead::UnboundKey::new(&ring::aead::AES_128_GCM, &key).unwrap(),
            );
            let plain = open
                .open_in_place(
                    ring::aead::Nonce::assume_unique_for_key(nonce),
                    ring::aead::Aad::from(aad),
                    &mut got,
                )
                .unwrap();
            assert_eq!(plain, &frame[..]);
        }
    }

    /// Sound to a group where one member reads copies (PROTOCOL.md 4, audio): its packets carry frames n−2 and n−4 as
    /// they went to it (header and sealed payload), each opening under its own header; the other's are the frame
    /// alone. An OpusHead carries none and takes its number from the top half: the frames' numbers have no gap.
    #[test]
    fn sound_carries_copies_to_a_receiver_that_reads_them() {
        let key = [9u8; 16];
        let (rx_a, mut da) = pair();
        let (rx_b, db) = pair();
        da.seal = Seal::new(&key);
        let tx = Tx::udp(KIND_AUDIO, vec![da.with_red(true), db]);
        tx.send_frame(&opus_head(), F_CONFIG, 0, 0);
        for i in 0..5u8 {
            tx.send_frame(&[i; 100], 0, i as u64 * 5000, 0);
        }
        let recv = |rx: &UdpSocket| {
            let mut buf = [0u8; 2000];
            let n = rx.recv(&mut buf).unwrap();
            buf[..n].to_vec()
        };
        let seal = Seal::new(&key).unwrap();
        let open = |h: &wire::Header, body: &[u8]| {
            let mut f = body.to_vec();
            assert!(
                seal.open(&h.to_bytes(), &mut f),
                "opens under its own header"
            );
            f
        };
        for rx in [&rx_a, &rx_b] {
            let (h, _) = wire::Header::parse(&recv(rx))
                .map(|(h, d)| (h, d.len()))
                .unwrap();
            assert_eq!((h.seq, h.flags), (0x8000_0000, F_CONFIG));
        }
        let a: Vec<Vec<u8>> = (0..5).map(|_| recv(&rx_a)).collect();
        let (h, rest) = wire::Header::parse(&a[4]).unwrap();
        assert_eq!((h.seq, h.flags), (4, red::FLAG));
        assert_eq!(open(&h, &rest[..h.len as usize]), [4; 100]);
        let copies: Vec<_> = red::copies(&a[4], HEADER + h.len as usize).collect();
        assert_eq!(
            copies.iter().map(|(c, _)| c.seq).collect::<Vec<_>>(),
            [2, 0]
        );
        for (c, body) in copies {
            assert_eq!(
                &a[c.seq as usize][..HEADER + body.len()],
                &[&c.to_bytes()[..], body].concat()
            );
            assert_eq!(open(&c, body), [c.seq as u8; 100]);
        }
        for i in 0..5u8 {
            let b = recv(&rx_b);
            assert_eq!(
                (b[1], b.len()),
                (0, HEADER + 100),
                "no copies for one that does not read them"
            );
            assert_eq!((b[11], &b[HEADER..]), (i, &[i; 100][..]));
        }
    }

    fn pair() -> (UdpSocket, Dest) {
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.connect(rx.local_addr().unwrap()).unwrap();
        (rx, Dest::of(sock))
    }

    #[test]
    fn a_group_gets_the_same_frame_at_one_delay_and_a_member_that_left_nothing() {
        let (a, da) = pair();
        let (b, db) = pair();
        let (c, dc) = pair();
        let tx = Tx::udp(
            KIND_AUDIO,
            vec![da.of_member("a"), db.of_member("b"), dc.of_member("c")],
        );
        tx.start_timeline();
        tx.set_delay(1500);
        tx.drop_member("c"); // left the group
        tx.send_frame(&[1, 2, 3], 0, 0x1_2345_6789, 4);
        tx.send_frame(&[4], 0, 0x1_2345_6790, 4);
        let mut buf = [0u8; 64];
        for rx in [&a, &b] {
            let n = rx.recv(&mut buf).unwrap();
            assert_eq!(&buf[HEADER..n], &[1, 2, 3]);
            assert_eq!(u16::from_be_bytes([buf[22], buf[23]]), 1500);
            assert_eq!(
                buf[1] & crate::sync::F_TIMELINE,
                crate::sync::F_TIMELINE,
                "the first frame"
            );
            assert_eq!(
                u32::from_be_bytes(buf[12..16].try_into().unwrap()),
                0x2345_6789
            );
            rx.recv(&mut buf).unwrap();
            assert_eq!(buf[1] & crate::sync::F_TIMELINE, 0);
        }
        c.set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        assert!(c.recv(&mut buf).is_err(), "nothing to a member that left");
    }

    /// The seq and D of every packet `rx` got, until it has been quiet for a moment.
    fn got(rx: &UdpSocket) -> Vec<(u32, u8, u16)> {
        rx.set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let (mut buf, mut v) = ([0u8; 64], Vec::new());
        while rx.recv(&mut buf).is_ok() {
            let seq = u32::from_be_bytes(buf[8..12].try_into().unwrap());
            v.push((
                seq,
                buf[1] & (F_IDR | F_CONFIG),
                u16::from_be_bytes([buf[22], buf[23]]),
            ));
        }
        v
    }

    #[test]
    fn a_receiver_joining_the_picture_starts_at_the_next_keyframe_at_the_groups_delay() {
        let (a, da) = pair();
        let video = Tx::udp(KIND_VIDEO, vec![da.of_member("tv")]);
        video.set_delay(1500);
        video.send_frame(b"I", F_IDR, 0, 0);
        video.send_frame(b"P", 0, 1, 0);
        let (b, db) = pair();
        video.join(db.of_member("new"));
        // The P-frames before the next keyframe would be of a picture it never had: withheld.
        video.send_frame(b"P", 0, 2, 0);
        video.send_frame(b"P", 0, 3, 0);
        video.send_frame(b"I", F_IDR, 4, 0);
        video.send_frame(b"P", 0, 5, 0);
        // D rises for everyone at the same frame, the newcomer included.
        video.set_delay(1800);
        video.send_frame(b"P", 0, 6, 0);
        assert_eq!(got(&b), [(4, F_IDR, 1500), (5, 0, 1500), (6, 0, 1800)]);
        assert_eq!(got(&a).len(), 7, "the others untouched");
        // Leaving: the others play on.
        video.drop_member("new");
        video.send_frame(b"P", 0, 7, 0);
        assert!(got(&b).is_empty());
        assert_eq!(got(&a), [(7, 0, 1800)]);
    }

    /// The capture's sound for a time the silence keeper filled already does not go to a Luch receiver (it would go
    /// back in time), and takes no number; silence never takes the line back; a clock that jumped back further than
    /// `SOUND_BACK_US` is followed; a muxed stream (here a websocket) gets everything in order.
    #[test]
    fn sound_the_silence_filled_already_is_not_sent_again() {
        let (rx, d) = pair();
        let audio = Tx::udp(KIND_AUDIO, vec![d.of_member("tv")]);
        let e = audio.epoch();
        audio.send_frame(b"a", 0, 1_000_000, 0);
        assert!(audio.send_filler(b"s", 1_020_000, e));
        audio.send_frame(b"b", 0, 1_010_000, 0); // filled already: dropped
        audio.send_frame(b"c", 0, 1_030_000, 0);
        assert!(audio.send_filler(b"t", 1_025_000, e)); // behind the line: sent, the line stays
        audio.send_frame(b"d", 0, 1_028_000, 0); // still behind the line: dropped
        audio.send_frame(b"e", 0, 10_000, 0); // a clock 1 s and more back: followed
        audio.send_frame(b"f", 0, 15_000, 0);
        rx.set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let (mut buf, mut got) = ([0u8; 64], Vec::new());
        while let Ok(n) = rx.recv(&mut buf) {
            got.push((
                u32::from_be_bytes(buf[8..12].try_into().unwrap()),
                buf[HEADER..n].to_vec(),
            ));
        }
        let what: Vec<&[u8]> = got.iter().map(|(_, p)| &p[..]).collect();
        assert_eq!(what, [b"a", b"s", b"c", b"t", b"e", b"f"]);
        assert!(
            got.windows(2).all(|w| w[1].0 == w[0].0 + 1),
            "the numbers run on without the dropped: {got:?}"
        );

        // A websocket (the browser's, muxed in order) takes it all.
        let (tx, mut wrx) = mpsc::channel(16);
        let ws = Tx::ws(KIND_AUDIO, tx, None);
        let e = ws.epoch();
        ws.send_frame(b"a", 0, 1_000_000, 0);
        assert!(ws.send_filler(b"s", 1_020_000, e));
        ws.send_frame(b"b", 0, 1_010_000, 0);
        let mut n = 0;
        while wrx.try_recv().is_ok() {
            n += 1;
        }
        assert_eq!(n, 3);
    }

    #[test]
    fn the_silence_keepers_line_never_goes_a_short_way_back() {
        let t = std::time::Instant::now();
        assert_eq!(sound_line(None, 5), 5);
        assert_eq!(sound_line(Some((t, 1_020_000)), 1_010_000), 1_020_000);
        assert_eq!(sound_line(Some((t, 1_020_000)), 1_030_000), 1_030_000);
        assert_eq!(
            sound_line(Some((t, 3_000_000)), 10_000),
            10_000,
            "a clock that jumped back"
        );
    }

    #[test]
    fn a_speaker_joining_the_sound_starts_at_its_opus_head() {
        let (a, da) = pair();
        let audio = Tx::udp(KIND_AUDIO, vec![da.of_member("tv")]);
        audio.send_frame(&opus_head(), F_CONFIG, 0, 0);
        audio.send_frame(b"o", 0, 1, 0);
        let (b, db) = pair();
        audio.join(db.of_member("speaker"));
        audio.send_frame(b"o", 0, 2, 0);
        audio.send_frame(&opus_head(), F_CONFIG, 3, 0);
        audio.send_frame(b"o", 0, 3, 0);
        // The OpusHeads number from the top half; the frames' numbers run on without them.
        assert_eq!(got(&b), [(0x8000_0001, F_CONFIG, 0), (2, 0, 0)]);
        assert_eq!(got(&a).len(), 5);
    }

    #[test]
    fn the_role_of_a_receiver_joining_a_running_group() {
        use luch_proto::session::{AV1, AVC, HEVC};
        let role = |asked, sound_only, codec, shows: &[&str]| {
            join_role(asked, "Den TV", sound_only, codec, shows)
        };
        assert_eq!(role("", false, AVC, &[AVC]).unwrap(), "both");
        assert_eq!(role("", true, AVC, &[AVC]).unwrap(), "audio");
        assert_eq!(role("video", false, HEVC, &[HEVC, AVC]).unwrap(), "video");
        assert_eq!(role("", false, AV1, &[AV1, HEVC, AVC]).unwrap(), "both");
        // A speaker needs no decoder of the picture.
        assert_eq!(role("audio", false, HEVC, &[AVC]).unwrap(), "audio");
        assert!(role("both", true, AVC, &[AVC])
            .unwrap_err()
            .contains("speaker"));
        assert!(role("", false, HEVC, &[AVC]).unwrap_err().contains("HEVC"));
        assert!(role("", false, AV1, &[HEVC, AVC])
            .unwrap_err()
            .contains("cannot decode AV1"));
        assert!(role("loud", false, AVC, &[AVC]).is_err());
    }

    fn member(id: &str, role: &str) -> (Member, mpsc::Receiver<Cmd>, broadcast::Sender<Value>) {
        let (cmd, cmds) = mpsc::channel(8);
        let (events, _) = broadcast::channel(8);
        let m = Member {
            who: MemberId {
                id: id.into(),
                name: id.into(),
                role: role.into(),
                offset_ms: 0.0,
            },
            address: IpAddr::from([127, 0, 0, 1]),
            local: None,
            ifname: String::new(),
            audio: None,
            plays: vec![crate::limits::OPUS],
            red: false,
            cmd,
            events: events.subscribe(),
            shows: vec![luch_proto::session::AVC],
        };
        (m, cmds, events)
    }

    #[tokio::test]
    async fn members_join_and_leave_a_running_group_until_the_last_one_ends_it() {
        let primary = MemberId {
            id: "tv".into(),
            name: "TV".into(),
            role: "both".into(),
            offset_ms: 0.0,
        };
        let (spk, _spk_cmds, spk_events) = member("speaker", "audio");
        let (tx, mut events) = mpsc::channel(8);
        let mut g = GroupState::new(
            Group {
                id: "g".into(),
                timeline: 7,
                mode: crate::sync::Mode::Watching,
                tolerance_ms: 20.0,
                floor_ms: 150.0,
                primary,
                members: vec![spk],
                speakers: vec![],
            },
            tx,
        );
        let (video, audio) = (Tx::udp(KIND_VIDEO, vec![]), Tx::udp(KIND_AUDIO, vec![]));
        assert_eq!((g.playing(), g.find("speaker")), (2, Some(1)));
        // A member's events come in with its number.
        spk_events.send(json!({"t": "keyframe"})).unwrap();
        assert_eq!(events.recv().await.unwrap(), (1, json!({"t": "keyframe"})));

        // One joins: numbered on, its events too, in the stats with the others.
        let (den, _den_cmds, den_events) = member("den", "both");
        let k = g.add(den.who, den.cmd, den.events);
        assert_eq!((k, g.playing()), (2, 3));
        den_events
            .send(json!({"t": "stats", "need_ms": 230.0}))
            .unwrap();
        let (k, v) = events.recv().await.unwrap();
        g.report(k, &v);
        let s = g.tick(&video, &audio, None);
        assert_eq!(s["d_audio_ms"], 240.0, "D rose once for all");
        let ids = |s: &Value| -> Vec<String> {
            s["members"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m["id"].as_str().unwrap().into())
                .collect()
        };
        assert_eq!(ids(&s), ["tv", "speaker", "den"]);

        // The first one leaves: the others play on; a second leave of it is nothing.
        assert_eq!(g.leave(0, &video, &audio).as_deref(), Some("tv"));
        assert_eq!(g.leave(0, &video, &audio), None);
        assert!(g.cmd(0).is_none());
        assert_eq!(ids(&g.tick(&video, &audio, None)), ["speaker", "den"]);
        assert_eq!(g.others().count(), 2);
        g.leave(1, &video, &audio);
        assert_eq!(g.playing(), 1);
        // A member that comes back is a new member.
        let (spk, _c, _e) = member("speaker", "audio");
        assert_eq!(g.add(spk.who, spk.cmd, spk.events), 3);
        assert_eq!(g.find("speaker"), Some(3));
        g.leave(3, &video, &audio);
        g.leave(2, &video, &audio);
        assert_eq!(g.playing(), 0, "the last one out: the group ends");
    }

    /// The sound of a group as a Luch receiver gets it (pts and D in each frame's header) and as an AirPlay device
    /// does (the RTP frames, and the syncs naming each one's NTP time): for every 10 ms step of a test signal, the
    /// receiver's moment (pts + D on the pipeline's clock) and the device's (from its sync, on the clock it follows).
    struct Heard {
        /// Per step k: the receiver's frame's pts (µs) and D (0.1 ms).
        luch: Arc<Mutex<std::collections::BTreeMap<u32, (u32, u16)>>>,
    }

    /// The fractional RTP frame (from the first) of each rising step to `10 k` in big-endian stereo PCM: where it
    /// crosses the middle between `10 (k - 1)` and `10 k`.
    fn steps(pcm: &[u8]) -> Vec<(u32, f64)> {
        let v: Vec<f64> = pcm
            .as_chunks::<4>()
            .0
            .iter()
            .map(|f| i16::from_be_bytes([f[0], f[1]]) as f64)
            .collect();
        let mut out = Vec::new();
        for i in 1..v.len() {
            let (a, b) = (v[i - 1], v[i]);
            let k = ((b + 5.0) / 10.0).floor();
            let c = 10.0 * k - 5.0;
            if k >= 1.0 && a < c && b >= c {
                out.push((k as u32, (i - 1) as f64 + (c - a) / (b - a)));
            }
        }
        out
    }

    /// An AirPlay member of a group against the fake device, a Luch receiver against a socket, the sound from a test
    /// pipeline with the group's tee: the device plays every frame when the receiver presents it, within 1 ms, as D
    /// rises when it joins, as D rises again for a receiver that needs more, and with its own offset; it leaves and
    /// the receiver plays on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_airplay_speaker_plays_each_frame_when_the_receivers_present_it() {
        use crate::airplay::{
            fake::{self, Fake},
            group::{Speaker, Speakers},
            session::{Auth, Options, Proto, Session, Target},
        };
        gst::init().unwrap();
        let p = gst::parse::launch(&format!(
            "appsrc name=src is-live=true format=time \
               caps=audio/x-raw,format=S16LE,rate=48000,channels=2,layout=interleaved \
             ! tee name={} ! queue ! appsink name=a sync=false",
            crate::in_step::TEE
        ))
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let (rx, d) = pair();
        let video = Arc::new(Tx::udp(KIND_VIDEO, vec![]));
        let audio = Arc::new(Tx::udp(KIND_AUDIO, vec![d.of_member("tv")]));
        wire(
            &p,
            video.clone(),
            audio.clone(),
            Arc::new(IdrGate::new(IDR_COOLDOWN)),
            Picture {
                buffered: false,
                codec: luch_proto::session::AVC,
                size: Size::default(),
                kbps: kbps_for(1920, 1080),
                profile: None,
                steady: false,
                fps: FPS,
                encoding: Encoding::Va,
                hdr: None,
            },
            false,
            Start::started(&Start::new().0).0,
        );
        p.set_state(gst::State::Playing).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        // The receiver: each step's frame, its pts and D.
        let heard = Heard {
            luch: Arc::default(),
        };
        let (luch, stop2) = (heard.luch.clone(), stop.clone());
        rx.set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let collector = std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            let mut frames = 0u32;
            while !stop2.load(Ordering::Relaxed) {
                let Ok(n) = rx.recv(&mut buf) else { continue };
                if n < HEADER + 2 || buf[1] & F_CONFIG != 0 || buf[2..4] != [0, 0] {
                    continue;
                }
                frames += 1;
                let pts = u32::from_be_bytes(buf[12..16].try_into().unwrap());
                let d = u16::from_be_bytes([buf[22], buf[23]]);
                let k = i16::from_le_bytes([buf[HEADER], buf[HEADER + 1]]) as u32 / 10;
                luch.lock().unwrap().insert(k, (pts, d));
            }
            frames
        });
        // The capture: 10 ms buffers, step k at the value 10 k, timestamped as a live source does, in real time.
        let src = p
            .by_name("src")
            .unwrap()
            .downcast::<gst_app::AppSrc>()
            .unwrap();
        let (pc, stop3) = (p.clone(), stop.clone());
        let pusher = std::thread::spawn(move || {
            let rt0 = pc.current_running_time().unwrap();
            let mut k = 0u64;
            while !stop3.load(Ordering::Relaxed) && k < 3000 {
                let v = (k * 10) as i16;
                let mut b = Vec::with_capacity(1920);
                for _ in 0..960 {
                    b.extend_from_slice(&v.to_le_bytes());
                }
                let mut buf = gst::Buffer::from_mut_slice(b);
                {
                    let bm = buf.get_mut().unwrap();
                    bm.set_pts(rt0 + gst::ClockTime::from_mseconds(10 * k));
                    bm.set_duration(gst::ClockTime::from_mseconds(10));
                }
                if src.push_buffer(buf).is_err() {
                    break;
                }
                k += 1;
                let due = rt0 + gst::ClockTime::from_mseconds(10 * k);
                let now = pc.current_running_time().unwrap();
                if due > now {
                    std::thread::sleep(Duration::from_nanos((due - now).nseconds()));
                }
            }
        });
        // Our clock against the pipeline's: the moment of a running time.
        use std::time::Instant;
        let (i0, r0) = (Instant::now(), p.current_running_time().unwrap());
        let rt_us = |i: Instant| -> f64 {
            let us = r0.useconds() as f64;
            if i >= i0 {
                us + i.duration_since(i0).as_secs_f64() * 1e6
            } else {
                us - i0.duration_since(i).as_secs_f64() * 1e6
            }
        };

        let (member_tx, _member_rx) = mpsc::channel(8);
        let mut g = GroupState::new(
            Group {
                id: "g".into(),
                timeline: 1,
                mode: crate::sync::Mode::Watching,
                tolerance_ms: 20.0,
                floor_ms: 150.0,
                primary: MemberId {
                    id: "tv".into(),
                    name: "TV".into(),
                    role: "audio".into(),
                    offset_ms: 0.0,
                },
                members: vec![],
                speakers: vec![],
            },
            member_tx,
        );
        let mut speakers = Speakers::default();
        let s = tick_group(&mut g, &speakers, &video, &audio, None);
        assert_eq!(s["d_audio_ms"], 150.0);
        tokio::time::sleep(Duration::from_millis(300)).await;

        // The AirPlay device joins: D rises to what it needs, for everyone, before it gets its first sound.
        let f = Fake::start(fake::Config {
            lose: None,
            ..Default::default()
        })
        .await;
        let target = Target {
            name: "Fake speaker".into(),
            addr: f.addr,
            ifname: None,
            proto: Proto::AirPlay2,
            flags: 0,
            password: false,
            auth_setup: false,
            features: 0,
            home_only: false,
            our_id: "02:00:00:00:00:01".into(),
            our_name: "Luch test".into(),
        };
        let session = Session::start(&target, &Auth::None, &Options::default())
            .await
            .ok()
            .unwrap();
        let who = MemberId {
            id: "airplay:0011223344aa".into(),
            name: "Fake speaker".into(),
            role: "audio".into(),
            offset_ms: 0.0,
        };
        let k = g.add_speaker(who.clone());
        speakers
            .add(&p, k, Speaker::start(who, session), g.events.clone())
            .unwrap();
        let s = tick_group(&mut g, &speakers, &video, &audio, None);
        assert_eq!(s["d_audio_ms"], 310.0, "300 ms for the device, 10 above");
        let ticks = |n: u32| async move {
            for _ in 0..n {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        };
        // Until the device times its packets by pts (up to 5 s: a busy CI runner took longer than 1.25 s for the
        // first ones, and the check below saw "arrival" and 500 ms).
        let mut s = Value::Null;
        for i in 0..20 {
            ticks(1).await;
            s = tick_group(&mut g, &speakers, &video, &audio, None);
            if i >= 4 && s["members"][1]["airplay"]["timed"] == "pts" {
                break;
            }
        }
        let m = &s["members"][1];
        assert_eq!(
            (
                m["id"].as_str(),
                m["role"].as_str(),
                m["need_ms"].as_f64(),
                m["offset_ms"].as_f64()
            ),
            (
                Some("airplay:0011223344aa"),
                Some("audio"),
                Some(300.0),
                Some(0.0)
            )
        );
        assert_eq!(m["airplay"]["delay_ms"], 310, "{s}");
        assert_eq!(m["airplay"]["timed"], "pts");

        // A receiver needs more: D rises for all; the device follows with a FLUSH.
        g.report(0, &json!({"t": "stats", "need_ms": 400.0}));
        let s = tick_group(&mut g, &speakers, &video, &audio, None);
        assert_eq!(s["d_audio_ms"], 410.0);
        ticks(5).await;
        // Its own offset: later by 25 ms than the group.
        g.offsets[k].0 = 25.0;
        tick_group(&mut g, &speakers, &video, &audio, None);
        ticks(5).await;

        // It leaves: its session ends, the receiver plays on.
        let before = heard.luch.lock().unwrap().len();
        speakers.remove(k);
        g.leave(k, &video, &audio);
        ticks(2).await;
        stop.store(true, Ordering::Relaxed);
        pusher.join().unwrap();
        collector.join().unwrap();
        p.set_state(gst::State::Null).unwrap();
        assert!(
            heard.luch.lock().unwrap().len() > before + 20,
            "the receiver played on"
        );

        let l = f.log.lock().unwrap();
        assert!(l.teardown, "the device was let go");
        assert_eq!(l.bad_packets, 0);
        assert_eq!(l.marked.len(), 3, "the start and two jumps");
        assert_eq!(l.flushes.len(), 2, "{:?}", l.flushes);
        let flush_rtp: Vec<u32> = l.marked[1..].iter().map(|s| l.audio[s].0).collect();
        let (rtp_first, pcm) = l.pcm();
        let syncs: Vec<(u32, u64)> = l
            .syncs
            .iter()
            .map(|s| {
                (
                    u32::from_be_bytes(s[4..8].try_into().unwrap()).wrapping_sub(rtp_first),
                    u64::from_be_bytes(s[8..16].try_into().unwrap()),
                )
            })
            .collect();
        let luch = heard.luch.lock().unwrap();
        let near_a_jump = |n: f64| {
            flush_rtp
                .iter()
                .any(|r| (n - r.wrapping_sub(rtp_first) as f64).abs() < 0.08 * 44100.0)
        };
        let (mut checked, mut by_d) = (0, std::collections::BTreeMap::<(u16, i32), u32>::new());
        for (step, n) in steps(&pcm) {
            let Some(&(pts, d)) = luch.get(&step) else {
                continue;
            };
            // Away from the moments D changed: the two branches take a new D a frame or two apart.
            let same_d = [step.saturating_sub(5), step + 5]
                .iter()
                .all(|s| luch.get(s).is_none_or(|x| x.1 == d));
            // Not the first 10 ms either: the resampler's start is no step of the signal.
            if !same_d || near_a_jump(n) || n < 441.0 {
                continue;
            }
            let offset_ms = if n >= flush_rtp[1].wrapping_sub(rtp_first) as f64 {
                25
            } else {
                0
            };
            // The device's moment: the last sync at or before this frame, at the nominal rate from there.
            let Some(&(sr, ntp)) = syncs.iter().rev().find(|(r, _)| (*r as f64) <= n) else {
                continue;
            };
            let at = l.instant_of(ntp) + Duration::from_secs_f64((n - sr as f64) / 44100.0);
            let want_us = pts as f64 + d as f64 * 100.0 + offset_ms as f64 * 1000.0;
            let off_ms = (rt_us(at) - want_us) / 1000.0;
            assert!(
                off_ms.abs() < 1.0,
                "step {step} (D {d}, offset {offset_ms}): the device plays it {off_ms:.3} ms off"
            );
            checked += 1;
            *by_d.entry((d, offset_ms)).or_default() += 1;
        }
        assert!(checked >= 150, "only {checked} steps checked: {by_d:?}");
        for want in [(3100, 0), (4100, 0), (4100, 25)] {
            assert!(by_d.get(&want).is_some_and(|n| *n >= 30), "{by_d:?}");
        }
    }

    #[test]
    fn clock_requests_are_answered_on_the_media_socket() {
        let (rx, d) = pair();
        let tx = Arc::new(Tx::udp(KIND_AUDIO, vec![d]));
        let sender = tx.first().unwrap().sock.local_addr().unwrap();
        rx.connect(sender).unwrap();
        let ticks = Arc::new(AtomicU64::new(1_000_000));
        let t = ticks.clone();
        tx.answer_clock(
            Arc::new(move || Some(t.fetch_add(150, Ordering::Relaxed))),
            false,
        );
        let mut req = vec![0u8; 32];
        req[0] = crate::sync::KIND_CLOCK;
        req[8..12].copy_from_slice(&9u32.to_be_bytes());
        req[24..32].copy_from_slice(&0xabcdefu64.to_be_bytes());
        rx.send(&req).unwrap();
        let mut buf = [0u8; 64];
        let n = rx.recv(&mut buf).unwrap();
        assert_eq!(n, 48);
        assert_eq!(buf[1], crate::sync::F_REPLY);
        assert_eq!(u32::from_be_bytes(buf[8..12].try_into().unwrap()), 9);
        let at = |o: usize| u64::from_be_bytes(buf[o..o + 8].try_into().unwrap());
        assert_eq!((at(24), at(32), at(40)), (0xabcdef, 1_000_000, 1_000_150));
        // Media packets that come back by mistake are not answered.
        rx.send(&buf[..n]).unwrap();
        rx.set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        assert!(rx.recv(&mut buf).is_err());
        drop(tx); // the answering thread ends with the stream
    }

    #[test]
    fn a_members_start_carries_its_role_and_the_group() {
        let who = MemberId {
            id: "spk".into(),
            name: "Kitchen speaker".into(),
            role: "audio".into(),
            offset_ms: 12.5,
        };
        let video = json!({"codec": "video/avc", "width": 1920, "height": 1080, "fps": 60});
        let audio =
            Some(json!({"codec": "audio/opus", "rate": 48000, "channels": 2, "frame_ms": 5}));
        let info = ("g", 3, crate::sync::Mode::Interactive, 20.0);
        let s = member_start(&video, &audio, info, &who);
        assert_eq!(s["mode"], "audio");
        assert!(s.get("video").is_none());
        assert_eq!(s["audio"]["rate"], 48000);
        assert_eq!(s["group"]["role"], "audio");
        assert_eq!(s["group"]["offset_ms"], 12.5);
        let tv = MemberId {
            role: "video".into(),
            ..who
        };
        let s = member_start(&video, &audio, info, &tv);
        assert_eq!(
            (s["mode"].as_str(), s["video"]["fps"].as_u64()),
            (Some("mirror"), Some(60))
        );
        assert!(s.get("audio").is_none());
        assert!(s.get("watch_device").is_none(), "off by default");
    }

    /// Every start a group's member gets, as luchd builds it (its video as control::start makes it, its sound as
    /// limits::start_audio, the group block), is protocol/schema's: a field start.json lacks fails here.
    #[test]
    fn a_members_start_is_the_schemas() {
        let tv = json!({"hw": {"audio": ["audio/opus", "audio/pcm"]}, "limits": {"limits": ["audio_lag"]}});
        let v = luch_proto::control::Video {
            codec: "video/hevc",
            width: 3840,
            height: 2160,
            fps: 60,
        };
        let video = luch_proto::control::start(Some(&v), None)["video"].clone();
        for (mode, info) in [
            ("on", ("g", 3, crate::sync::Mode::Interactive, 20.0)),
            ("auto", ("g2", 0, crate::sync::Mode::Watching, 0.0)),
        ] {
            let audio = crate::limits::start_audio(mode, &tv, 5);
            assert!(audio.is_some());
            for role in ["audio", "video", "both"] {
                let who = MemberId {
                    id: "m".into(),
                    name: "Member".into(),
                    role: role.into(),
                    offset_ms: -12.5,
                };
                luch_proto::schema::assert_valid(
                    "start",
                    &member_start(&video, &audio, info, &who),
                );
            }
        }
        let who = MemberId {
            id: "m".into(),
            name: "Member".into(),
            role: "video".into(),
            offset_ms: 0.0,
        };
        let mut colored = member_start(
            &video,
            &None,
            ("g", 1, crate::sync::Mode::Interactive, 20.0),
            &who,
        );
        colored["video"]["color"] = json!("bt2020");
        assert!(!luch_proto::schema::errors("start", &colored).is_empty());
    }

    /// A group's members share one picture: SDR BT.709, whatever colour the first TV's start chose (as the Mac and
    /// Windows do).
    #[test]
    fn a_member_is_sent_sdr() {
        let mut video =
            json!({"codec": luch_proto::session::HEVC, "width": 3840, "height": 2160, "fps": 60});
        video["color"] = luch_proto::color::PQ.json();
        let who = MemberId {
            id: "m".into(),
            name: "Member".into(),
            role: "both".into(),
            offset_ms: 0.0,
        };
        let s = member_start(
            &video,
            &None,
            ("g", 1, crate::sync::Mode::Interactive, 20.0),
            &who,
        );
        assert_eq!(s["video"]["color"], luch_proto::color::SDR.json());
        luch_proto::schema::assert_valid("start", &s);
    }

    #[test]
    fn pcm_goes_in_whole_5_ms_frames_with_their_own_pts() {
        let mut f = PcmFrames::default();
        // 7 ms in, 960 bytes a frame: one frame now, its pts the buffer's.
        let out = f.push(&vec![1u8; 1344], 1_000);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].0.len(), out[0].1), (960, 1_000));
        // 4 ms more: the 2 ms left over and 3 of these make the next frame, 5 ms after the first.
        let out = f.push(&vec![2u8; 768], 8_000);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].0.len(), out[0].1), (960, 6_000));
        assert_eq!(&out[0].0[..384], &[1u8; 384][..]);
        assert_eq!(&out[0].0[384..], &[2u8; 576][..]);
    }

    /// The OpusHead sent is the one opusenc makes for the stream luchd encodes: its pre-skip is the encoder's.
    #[test]
    fn the_opus_head_has_the_encoders_pre_skip() {
        gst::init().unwrap();
        if gst::ElementFactory::find("opusenc").is_none() {
            return;
        }
        let p = gst::parse::launch(&format!(
            "audiotestsrc num-buffers=4 samplesperbuffer=240 ! audio/x-raw,rate=48000,channels=2 \
             ! opusenc audio-type=restricted-lowdelay frame-size={AUDIO_FRAME_MS} bitrate={AUDIO_BPS} \
               bitrate-type=cbr ! appsink name=out sync=false"
        ))
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let out = p
            .by_name("out")
            .unwrap()
            .downcast::<gst_app::AppSink>()
            .unwrap();
        p.set_state(gst::State::Playing).unwrap();
        let sample = out.pull_sample().unwrap();
        let _ = p.set_state(gst::State::Null);
        let caps = sample.caps().unwrap().structure(0).unwrap().to_owned();
        let headers = caps.get::<gst::ArrayRef>("streamheader").unwrap();
        let head = headers.as_slice()[0].get::<gst::Buffer>().unwrap();
        let head = head.map_readable().unwrap();
        assert_eq!(&head[..8], b"OpusHead");
        assert_eq!(head[10..12], opus_head()[10..12], "pre-skip");
    }

    /// After a gap of the capture the frames start over at the new buffer's pts: the sound after it is not stamped
    /// as if it had followed on (which would play it early, and the receiver's clock would chase the error).
    #[test]
    fn pcm_frames_start_over_after_a_capture_gap() {
        let mut f = PcmFrames::default();
        assert_eq!(f.push(&vec![1u8; 1344], 1_000)[0].1, 1_000);
        // 2 ms left over; the next buffer comes 30 ms late.
        let out = f.push(&vec![2u8; 1344], 38_000);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].0.len(), out[0].1), (960, 38_000));
        assert!(out[0].0.iter().all(|&b| b == 2));
        // A jitter of under a millisecond is not a gap: the 2 ms left over go on.
        let out = f.push(&vec![3u8; 960], 45_900);
        assert_eq!(out[0].1, 43_000);
        assert_eq!(&out[0].0[..384], &[2u8; 384][..]);
    }

    /// LUCH-4J: a TV that shows another computer's screen asks its person, who may take most of a minute; the start
    /// waited 5 s and failed with "receiver did not answer start". It waits for the answer now, and the ready of a
    /// TV that answered late is the start's.
    #[tokio::test(start_paused = true)]
    async fn a_start_waits_while_the_tv_asks_its_person() {
        let (events_tx, mut events) = broadcast::channel(8);
        let answer = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(40)).await;
            events_tx
                .send(json!({"t": "ready", "video_port": 1, "audio_port": 2}))
                .unwrap();
            events_tx
        });
        let ready = await_ready(&mut events).await.expect("the late ready");
        assert_eq!(ready["video_port"], 1);
        let _still_open = answer.await.unwrap();
        // Nobody answers at all: it ends, once the TV's question is surely over.
        let (_quiet, mut events) = broadcast::channel::<Value>(8);
        let t0 = tokio::time::Instant::now();
        assert_eq!(
            await_ready(&mut events).await.unwrap_err(),
            "receiver did not answer start"
        );
        assert!(t0.elapsed() > Duration::from_secs(60), "{:?}", t0.elapsed());
    }

    /// LUCH-45: a receiver older than `now_playing` refuses it as unknown; that error came while a start waited for its
    /// ready and failed the show. Only an error for `start` (or for nothing named) answers a start.
    #[tokio::test]
    async fn another_messages_error_does_not_fail_the_start() {
        let (events_tx, mut events) = broadcast::channel(8);
        events_tx
            .send(json!({"t": "error", "code": "unknown", "for": "now_playing"}))
            .unwrap();
        events_tx
            .send(json!({"t": "ready", "video_port": 1, "audio_port": 2}))
            .unwrap();
        assert_eq!(await_ready(&mut events).await.unwrap()["t"], "ready");
        events_tx
            .send(json!({"t": "error", "code": "busy", "for": "start"}))
            .unwrap();
        assert!(await_ready(&mut events)
            .await
            .unwrap_err()
            .starts_with(RECEIVER_BUSY));
    }

    /// While the start waits for the TV, the person's Stop ends the wait; a join meanwhile is told the show has not
    /// started.
    #[tokio::test]
    async fn a_stop_ends_the_wait_for_the_start() {
        let (tx, mut ctl) = mpsc::channel(4);
        let (asked, answer) = tokio::sync::oneshot::channel();
        tx.send(Ctl::Leave("tv".into(), asked)).await.unwrap();
        tx.send(Ctl::Stop).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), stopped(&mut ctl))
            .await
            .expect("stopped");
        assert_eq!(
            answer.await.unwrap(),
            Err("the show has not started yet".to_string())
        );
        drop(tx);
        // Its session gone: the same.
        tokio::time::timeout(Duration::from_secs(5), stopped(&mut ctl))
            .await
            .expect("gone");
    }

    /// A receiver without Opus that still gets an Opus start (an older sender's choice, or a welcome that did not
    /// say): it refuses the sound with `codec`, and the show goes on without sound instead of failing.
    #[tokio::test]
    async fn a_refused_sound_format_leaves_the_picture_without_sound() {
        let (cmd, mut sent) = mpsc::channel(4);
        let (events_tx, mut events) = broadcast::channel(8);
        let mut start = control::start(
            Some(&control::Video {
                codec: luch_proto::session::AVC,
                width: 1920,
                height: 1080,
                fps: 60,
            }),
            Some(&json!({"codec": "audio/opus", "rate": 48000, "channels": 2, "frame_ms": 5})),
        );
        // Another request's refusal on the same connection (PROTOCOL.md 4o) is passed over.
        events_tx
            .send(json!({"t": "error", "code": "cannot", "for": "media_cmd"}))
            .unwrap();
        events_tx
            .send(json!({"t": "error", "code": "codec", "detail": "audio/opus", "for": "start"}))
            .unwrap();
        let why = await_ready(&mut events).await.unwrap_err();
        assert!(why.starts_with(SOUND_REFUSED), "{why}");
        let receiver = tokio::spawn(async move {
            let Some(Cmd::Send(again)) = sent.recv().await else {
                panic!("no second start")
            };
            assert!(again.get("audio").is_none(), "{again}");
            assert_eq!(again["video"]["codec"], "video/avc");
            events_tx
                .send(json!({"t": "ready", "video_port": 1, "audio_port": 2}))
                .unwrap();
        });
        let ready = start_without_sound("iPad", &why, &mut start, &cmd, &mut events)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ready["t"], "ready");
        assert!(start.get("audio").is_none());
        receiver.await.unwrap();
        // A refusal with no sound to drop stands.
        assert!(
            start_without_sound("iPad", &why, &mut start, &cmd, &mut events)
                .await
                .is_none()
        );
        // Not a sound refusal: a video codec it does not decode.
        assert!(!sound_refused(
            &json!({"t": "error", "code": "codec", "detail": "video/hevc"})
        ));
    }

    /// A rung that refused at the start: the receiver gets the start again in the next rung's codec, as for a new size,
    /// and its new `ready` (new ports, a new key) is the one the show goes on with. Over the real control messages, a
    /// fake receiver answering.
    #[tokio::test]
    async fn the_next_rung_is_a_new_start_in_its_codec_and_a_new_ready() {
        use luch_proto::session::{AV1, AVC};
        let (cmd, mut sent) = mpsc::channel(4);
        let (events_tx, mut events) = broadcast::channel(8);
        let mut start = control::start(
            Some(&control::Video {
                codec: AV1,
                width: 1920,
                height: 1080,
                fps: 60,
            }),
            Some(&json!({"codec": "audio/opus", "rate": 48000, "channels": 2, "frame_ms": 5})),
        );
        let receiver = tokio::spawn(async move {
            let mut codecs = Vec::new();
            for port in [1000, 2000] {
                let Some(Cmd::Send(s)) = sent.recv().await else {
                    panic!("no start")
                };
                assert_eq!(s["t"], "start");
                assert_eq!(s["audio"]["codec"], "audio/opus", "the sound stays: {s}");
                codecs.push(s["video"]["codec"].as_str().unwrap().to_string());
                // Each start says its picture's colour: SDR BT.709, as Linux captures no HDR yet, even to an HDR TV.
                assert_eq!(s["video"]["color"], luch_proto::color::SDR.json(), "{s}");
                // What the first session said before it was replaced is not its answer.
                events_tx.send(json!({"t": "keyframe"})).unwrap();
                events_tx
                    .send(json!({"t": "ready", "video_port": port, "audio_port": port + 1}))
                    .unwrap();
            }
            codecs
        });
        let hdr_tv = json!({"hw": {"display": {"hdr": ["hdr10", "hlg"]},
            "video": {AV1: {"10bit": true}, AVC: {"10bit": true}}}});
        let first = start_in(
            "TV",
            AV1,
            &hdr_tv,
            &mut start,
            &cmd,
            &mut events,
            false,
            &super::COLOR,
        )
        .await
        .unwrap();
        assert_eq!(port_of(&first, "video_port"), Some(1000));
        let next = start_in(
            "TV",
            AVC,
            &hdr_tv,
            &mut start,
            &cmd,
            &mut events,
            false,
            &super::COLOR,
        )
        .await
        .unwrap();
        assert_eq!(port_of(&next, "video_port"), Some(2000));
        assert_eq!(port_of(&next, "audio_port"), Some(2001));
        assert_eq!(start["video"]["codec"], AVC);
        assert_eq!(receiver.await.unwrap(), vec![AV1, AVC]);

        // A receiver that refuses the next codec: its refusal is the answer.
        let (cmd, mut sent) = mpsc::channel(4);
        let (events_tx, mut events) = broadcast::channel(8);
        tokio::spawn(async move {
            let _ = sent.recv().await;
            events_tx
                .send(
                    json!({"t": "error", "code": "codec", "detail": "video/hevc", "for": "start"}),
                )
                .unwrap();
        });
        let e = start_in(
            "TV",
            luch_proto::session::HEVC,
            &Value::Null,
            &mut start,
            &cmd,
            &mut events,
            false,
            &super::COLOR,
        )
        .await
        .unwrap_err();
        assert!(e.contains("video/hevc"), "{e}");
    }

    /// The VPU's picture scaled into the stream's box by the converter: the largest even size of its shape.
    #[test]
    fn the_vpus_dmabuf_caps_are_what_its_element_takes() {
        gst::init().unwrap();
        assert!(crate::hantro::register());
        let caps: gst::Caps = VPU_DMABUF_CAPS.parse().unwrap();
        assert!(caps.features(0).unwrap().contains("memory:DMABuf"));
        let sink = gst::ElementFactory::find(crate::hantro::ELEMENT)
            .unwrap()
            .static_pad_templates()
            .into_iter()
            .find(|t| t.direction() == gst::PadDirection::Sink)
            .unwrap()
            .caps();
        assert!(caps.can_intersect(&sink), "{sink}");
    }

    #[test]
    fn a_screen_fits_the_vpus_box() {
        gst::init().unwrap();
        assert_eq!(fitted((1440, 720), (1280, 720)), (1280, 640));
        assert_eq!(fitted((720, 1440), (1280, 720)), (360, 720));
        assert_eq!(fitted((1920, 1080), (1280, 720)), (1280, 720));
        assert_eq!(fitted((1366, 768), (1280, 720)), (1280, 718));
        assert_eq!(fitted((0, 0), (1280, 720)), (1280, 720));
        let pic = Picture {
            buffered: false,
            codec: luch_proto::session::AVC,
            size: Size {
                width: 1280,
                height: 720,
            },
            kbps: 4000,
            profile: None,
            steady: false,
            fps: FPS,
            encoding: Encoding::Gst(crate::hantro::ELEMENT),
            hdr: None,
        };
        let chain = vpu_encoder(pic);
        assert!(chain.contains("luchhantroh264enc name=venc width=1280 height=720 bitrate=4000"));
        assert!(chain.contains("alignment=au"));
        // Without the converter the processor scales into BGRx at the stream's size.
        assert!(cpu_chain(pic.size, pic).contains("format=BGRx,width=1280,height=720"));
    }

    /// A receiver of ours gets the ladder; any other keeps its one codec: on the GPU, then H.264 on the CPU.
    #[test]
    fn a_receiver_not_of_ours_keeps_its_one_codec() {
        use luch_proto::session::{AV1, AVC, HEVC};
        let r = |codec, gpu| Rung {
            codec,
            gpu,
            vpu: false,
        };
        assert_eq!(
            rungs_for(AV1, &[AV1, HEVC, AVC], &[AV1, AVC], true),
            vec![r(AV1, true), r(AVC, true), r(AVC, false)]
        );
        // LUCH-80/82: H.264 on the GPU that gives nothing goes on on the CPU, for AirPlay and Cast as for ours.
        assert_eq!(
            rungs_for(AVC, &[], &[AV1, AVC], true),
            vec![r(AVC, true), r(AVC, false)]
        );
        assert_eq!(rungs_for(AVC, &[], &[AV1, AVC], false), vec![r(AVC, true)]);
        assert_eq!(rungs_for(AVC, &[], &[AV1], true), vec![r(AVC, false)]);
        assert_eq!(rungs_for(HEVC, &[], &[HEVC], true), vec![r(HEVC, true)]);
        assert!(rungs_for(HEVC, &[], &[AV1], true).is_empty());
        assert!(rungs_for(AVC, &[], &[], false).is_empty());
        assert_eq!(
            encoder_name(true, "", AV1, Encoding::Va),
            "luch-kms/av1_vaapi"
        );
        assert_eq!(
            encoder_name(true, "", AVC, Encoding::Ffmpeg("libx264")),
            "luch-kms/cpu"
        );
        assert_eq!(encoder_name(false, "", HEVC, Encoding::Va), "hevc_vaapi");
        assert_eq!(
            encoder_name(false, "", AVC, Encoding::Gst("x264enc")),
            "x264enc"
        );
    }

    /// The report of 29 December: a TV half a second to 5 s behind was shown with a delay of 18-20 ms.
    #[test]
    fn the_whole_delay_is_said_only_where_it_is_known() {
        assert_eq!(whole_delay(12.0, &json!({"decode_ms": 6.5})), Some(18.5));
        assert_eq!(whole_delay(18.0, &json!({"way": "miracast"})), None);
        assert_eq!(whole_delay(18.0, &json!({"way": "dlna-live"})), None);
        assert_eq!(whole_delay(18.0, &Value::Null), None, "not heard yet");
        let cast = json!({"way": "cast-stream", "delay_ms": 400, "receiver_delay_ms": 450});
        assert_eq!(whole_delay(18.0, &cast), Some(450.0));
        let air = json!({"way": "airplay-mirror", "video_lead_ms": 80});
        assert_eq!(whole_delay(18.0, &air), Some(98.0));
    }

    /// luch-kms' options for a rung: the codec, and the CPU asked for on the last rung (H.264 in software).
    #[test]
    fn luch_kms_is_asked_for_the_rungs_codec_and_way() {
        use luch_proto::session::{AV1, AVC};
        let pic = |codec, encoding| Picture {
            buffered: false,
            codec,
            size: Size {
                width: 1920,
                height: 1080,
            },
            kbps: 20_000,
            profile: None,
            steady: false,
            fps: FPS,
            encoding,
            hdr: None,
        };
        let gpu = kms_options(&pic(AV1, Encoding::Va));
        assert!(gpu.contains("--codec av1"), "{gpu}");
        assert!(
            !gpu.contains("--encode"),
            "{gpu}: an older luch-kms --serve takes it as before"
        );
        let cpu = kms_options(&pic(AVC, Encoding::Ffmpeg("libx264")));
        assert!(
            cpu.contains("--codec h264") && cpu.ends_with("--encode cpu"),
            "{cpu}"
        );
    }

    /// luch-kms hears of the colour only where the receiver takes HDR10 too, and its last words start the show again.
    #[test]
    fn an_hdr_picture_goes_as_it_is_where_the_receiver_takes_it() {
        use luch_proto::session::{AVC, HEVC};
        let tv = json!({"hw": {"display": {"hdr": ["hdr10"]}, "video": {HEVC: {"10bit": true}, AVC: {}}}});
        assert!(takes_hdr(&tv, HEVC));
        assert!(!takes_hdr(&tv, AVC), "HDR goes in HEVC only");
        let sdr = json!({"hw": {"display": {"hdr": []}, "video": {HEVC: {"10bit": true}}}});
        assert!(!takes_hdr(&sdr, HEVC));
        assert!(!takes_hdr(&Value::Null, HEVC), "a sink, a browser");
        let mut start = json!({"video": {"codec": HEVC}});
        luch_proto::color::put(&mut start, &tv, &KMS_HDR);
        assert_eq!(start["video"]["color"], luch_proto::color::PQ.json());
        let words = "luch-kms: the colour is now pq";
        assert_eq!(
            kms_gone(words, false, &mut None, std::time::Instant::now()),
            KmsGone::Colour(true)
        );
        assert_eq!(
            crate::ladder::kms_colour("luch-kms: the colour is now sdr"),
            Some(false)
        );
        assert_eq!(
            crate::ladder::kms_colour("luch-kms: encoder refused: x"),
            None
        );
        assert!(!crate::ladder::kms_refused(words));
    }

    /// A sink whose mode is at 30 a second gets 30 pictures a second from both captures, a still screen included;
    /// a Luch receiver gets FPS.
    #[test]
    fn a_sinks_mode_rate_paces_both_captures() {
        let pic = |steady, fps| Picture {
            buffered: false,
            codec: luch_proto::session::AVC,
            size: Size {
                width: 1920,
                height: 1080,
            },
            kbps: 20_000,
            profile: None,
            steady,
            fps,
            encoding: Encoding::Va,
            hdr: None,
        };
        let kms = kms_options(&pic(true, 30));
        assert!(kms.starts_with("--size 1920x1080 --fps 30 "), "{kms}");
        assert!(kms.contains("--keepalive-ms 33 --max-fps 30"), "{kms}");
        let kms = kms_options(&pic(true, 60));
        assert!(
            kms.contains("--fps 60 ") && kms.contains("--keepalive-ms 16 --max-fps 60"),
            "{kms}"
        );
        let gst = gst_encoder("x264enc", pic(true, 30));
        assert!(
            gst.starts_with("! videorate drop-only=true max-rate=30 "),
            "{gst}"
        );
        assert!(gst.contains("vbv-buf-capacity=33 "), "{gst}");
        // A player that buffers seconds gets keyframes with room (a DLNA TV: blocks over the screen each second).
        let slow = Picture {
            buffered: true,
            ..pic(true, 30)
        };
        let gst = gst_encoder("x264enc", slow);
        assert!(gst.contains("vbv-buf-capacity=500 "), "{gst}");
        assert!(!gst_encoder("x264enc", pic(false, FPS)).contains("videorate"));
        assert_eq!(keepalive_ms(true, 30), 33);
        assert_eq!(keepalive_ms(false, FPS), 2000 / FPS);
    }

    #[tokio::test]
    async fn kms_idr_resends_opus_head_without_requesting_video_idr() {
        gst::init().unwrap();
        let pipeline =
            gst::parse::launch("appsrc name=src format=time ! appsink name=a sync=false")
                .unwrap()
                .downcast::<gst::Pipeline>()
                .unwrap();
        let src = pipeline
            .by_name("src")
            .unwrap()
            .downcast::<gst_app::AppSrc>()
            .unwrap();
        // Room for the silence keeper's frames, should a busy machine leave the sound alone between pushes.
        let (tx, mut rx) = mpsc::channel(1024);
        let idr = Arc::new(IdrGate::new(IDR_COOLDOWN));
        let video = Arc::new(Tx::ws(KIND_VIDEO, tx.clone(), Some(idr.clone())));
        let audio = Arc::new(Tx::ws(KIND_AUDIO, tx, None));
        let need_head = wire(
            &pipeline,
            video,
            audio,
            idr.clone(),
            Picture {
                buffered: false,
                codec: luch_proto::session::AVC,
                size: Size::default(),
                kbps: kbps_for(1920, 1080),
                profile: None,
                steady: false,
                fps: FPS,
                encoding: Encoding::Va,
                hdr: None,
            },
            false,
            Start::started(&Start::new().0).0,
        );
        pipeline.set_state(gst::State::Playing).unwrap();
        for i in 0..2 {
            // The KMS forwarding thread sets this on every IDR.
            need_head.store(true, Ordering::Relaxed);
            // Each later than any silence the keeper could have filled in meanwhile (that sound is not sent again).
            let mut b = gst::Buffer::from_mut_slice(vec![0xf8, 0xff, 0xfe]);
            b.get_mut()
                .unwrap()
                .set_pts(gst::ClockTime::from_seconds(100 * i));
            src.push_buffer(b).unwrap();
            // The frame pushed, after what came before it; the silence keeper's frames (a busy machine leaves the
            // sound alone for over 100 ms between pushes) are not it.
            let mut before = Vec::new();
            let until = tokio::time::Instant::now() + Duration::from_secs(60);
            let data = loop {
                let m = tokio::time::timeout_at(until, rx.recv())
                    .await
                    .expect("the frame within a minute")
                    .unwrap();
                if m[HEADER..] == [0xf8, 0xff, 0xfe] {
                    break m;
                }
                before.push(m);
            };
            let config = before
                .iter()
                .rev()
                .find(|m| m[1] & F_CONFIG != 0)
                .expect("an OpusHead before the frame");
            assert_eq!(config[1], F_CONFIG);
            assert_eq!(&config[HEADER..], &opus_head());
            assert_eq!(data[1], 0);
            assert!(!idr.due(std::time::Instant::now()));
        }
        pipeline.set_state(gst::State::Null).unwrap();
    }

    #[tokio::test]
    async fn ws_frame_is_one_whole_message() {
        let (tx, mut rx) = mpsc::channel(1);
        let idr = Arc::new(IdrGate::new(IDR_COOLDOWN));
        let t = Tx::ws(KIND_VIDEO, tx, Some(idr.clone()));
        let frame: Vec<u8> = (0..SHARD * 2 + 100).map(|i| i as u8).collect();
        t.send_frame(&frame, F_IDR, 42, 3); // fills the channel
        t.send_frame(&frame, 0, 43, 3); // full: dropped, an IDR is requested instead of stalling
        let msg = rx.recv().await.unwrap();
        assert!(rx.try_recv().is_err());
        assert_eq!(
            &msg[..HEADER],
            &header(KIND_VIDEO, F_IDR, 0, 1, 0, 42, frame.len() as u32, 3)
        );
        assert_eq!(&msg[HEADER..], &frame[..]);
        assert!(idr.due(std::time::Instant::now()));
    }

    #[tokio::test]
    async fn the_web_receivers_sound_never_takes_the_pictures_place() {
        let (ws, mut vrx, mut arx) = WebMedia::new();
        let idr = Arc::new(IdrGate::new(IDR_COOLDOWN));
        let video = Tx::ws(KIND_VIDEO, ws.video, Some(idr.clone()));
        let audio = Tx::ws(KIND_AUDIO, ws.audio, None);
        // A browser that stopped reading: the sound's queue fills, its frames are refused, and nothing asks for a
        // keyframe nor holds back the picture.
        for i in 0..20 {
            audio.send_frame(&[i], 0, i as u64, 0);
        }
        assert!(!idr.due(std::time::Instant::now()));
        video.send_frame(b"idr", F_IDR, 0, 0);
        for i in 1..4 {
            video.send_frame(&[i], 0, i as u64, 0);
        }
        assert!(!idr.due(std::time::Instant::now()), "4 frames fit");
        video.send_frame(b"late", 0, 9, 0);
        assert!(
            idr.due(std::time::Instant::now()),
            "a picture refused asks for a keyframe"
        );
        // Each kind in its order.
        let seqs = |rx: &mut mpsc::Receiver<Vec<u8>>| {
            std::iter::from_fn(|| rx.try_recv().ok())
                .map(|m| u32::from_be_bytes(m[8..12].try_into().unwrap()))
                .collect::<Vec<_>>()
        };
        assert_eq!(seqs(&mut vrx), [0, 1, 2, 3]);
        assert_eq!(seqs(&mut arx), (0..8).collect::<Vec<_>>());
    }

    #[test]
    fn keyframe_requests_are_merged_with_a_cooldown_for_everyone() {
        let gate = IdrGate::new(Duration::from_millis(500));
        let t0 = std::time::Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        assert!(!gate.due(t0), "nothing asked");
        // Three members lost the same frame: one IDR.
        gate.request();
        gate.request();
        gate.request();
        assert!(gate.due(at(1)));
        assert!(!gate.due(at(2)));
        // Asked again soon after: held for the end of the cooldown, then sent, once.
        gate.request();
        assert!(!gate.due(at(100)));
        assert!(!gate.due(at(400)));
        gate.request();
        assert!(gate.due(at(501)));
        assert!(!gate.due(at(1200)));
        assert_eq!(gate.counters(), json!({"asked": 2, "merged": 3, "sent": 2}));
    }

    #[test]
    fn drm_formats_are_the_nv12_ones_vapostproc_offers() {
        gst::init().unwrap();
        // An AMD card's template: modifiers of its own, other formats, and a linear plain NV12.
        let caps: gst::Caps = "video/x-raw(memory:DMABuf), format=(string)DMA_DRM, \
             drm-format=(string){ NV12:0x0200000000082305, P010:0x0200000000082305, NV12:0x0200000010401b04, NV12 }; \
             video/x-raw, format=(string){ NV12, I420 }"
            .parse()
            .unwrap();
        assert_eq!(
            nv12_drm_formats(&caps),
            ["NV12:0x0200000000082305", "NV12:0x0200000010401b04", "NV12"]
        );
        // One modifier alone is a plain string, not a list (an Intel card).
        let one: gst::Caps =
            "video/x-raw(memory:DMABuf), format=(string)DMA_DRM, drm-format=(string)NV12:0x0100000000000009"
                .parse()
                .unwrap();
        assert_eq!(nv12_drm_formats(&one), ["NV12:0x0100000000000009"]);
        // Linear however written is GStreamer's bare "NV12"; a modifier stays as it is.
        assert_eq!(drm_format_spelled("NV12:0x0"), "NV12");
        assert_eq!(drm_format_spelled("NV12:0x0000000000000000"), "NV12");
        assert_eq!(drm_format_spelled("NV12:0X0"), "NV12");
        assert_eq!(drm_format_spelled("NV12:0x0x0"), "NV12:0x0x0");
        assert_eq!(drm_format_spelled("NV12"), "NV12");
        assert_eq!(
            drm_format_spelled("NV12:0x0100000000000009"),
            "NV12:0x0100000000000009"
        );
        // No DMA_DRM at all: nothing, and the pipeline keeps its list.
        let none: gst::Caps = "video/x-raw, format=(string)NV12".parse().unwrap();
        assert!(nv12_drm_formats(&none).is_empty());
        assert_eq!(
            drm_caps_list(vec!["NV12:0x1".into(), "NV12".into()]),
            r#"{"NV12:0x1","NV12"}"#
        );
        // The list is a valid caps field as the pipeline writes it.
        let filter: gst::Caps = format!(
            "video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format={}",
            drm_caps_list(FALLBACK_DRM_FORMATS.iter().map(|s| s.to_string()).collect())
        )
        .parse()
        .unwrap();
        assert_eq!(nv12_drm_formats(&filter).len(), 4);
    }

    /// GlitchTip 149-193 (AMD on ALT 11 and CachyOS, luchd 0.6.2 to 0.7.0): vapostproc offered linear NV12 only, which
    /// GStreamer spells "NV12" (a drm-format never says ":0x0", and "NV12:0x0" does not even parse as one); the
    /// pipeline asked for "NV12:0x0" and every start failed with "could not link vapostproc7 to v". What vapostproc
    /// offers, and the list the pipeline falls back on when it says nothing, both link to the encoder's caps.
    #[test]
    fn a_linear_nv12_that_vapostproc_offers_links_to_the_encoders_caps() {
        gst::init().unwrap();
        let amd = "video/x-raw(memory:DMABuf), format=(string)DMA_DRM, drm-format=(string)NV12";
        let offered = nv12_drm_formats(&amd.parse().unwrap());
        let fallback = FALLBACK_DRM_FORMATS.iter().map(|s| s.to_string()).collect();
        for drm in [drm_caps_list(offered), drm_caps_list(fallback)] {
            // vapostproc as the GPU's driver opens it: a capsfilter that puts out only what it offers.
            let desc = format!(
                "fakesrc ! capsfilter name=vapostproc7 caps=\"{amd}\" ! {} ! appsink name=v",
                va_caps(&drm, 1920, 1080)
            );
            if let Err(e) = gst::parse::launch(&desc) {
                panic!("{drm}: {e}");
            }
        }
        // The stand-in tells them apart: linear spelled "NV12:0x0" fails as it did on those computers.
        let old = format!(
            "fakesrc ! capsfilter name=vapostproc7 caps=\"{amd}\" ! {} ! appsink name=v",
            va_caps("{\"NV12:0x0\"}", 1920, 1080)
        );
        let e = gst::parse::launch(&old).expect_err("NV12:0x0 must not link");
        assert!(
            e.to_string().contains("could not link vapostproc7 to v"),
            "{e}"
        );
    }

    /// vapostproc converts with the matrix the stream's VUI says (BT.709), at 4K and at a small rung alike.
    #[test]
    fn vapostproc_converts_with_bt709_at_every_size() {
        gst::init().unwrap();
        for (w, h) in [(3840, 2160), (1024, 576)] {
            let caps = va_caps("\"NV12\"", w, h);
            assert!(caps.contains("colorimetry=bt709"), "{caps}");
            let parsed: gst::Caps = caps.parse().unwrap();
            let s = parsed.structure(0).unwrap();
            assert_eq!(s.get::<&str>("colorimetry").unwrap(), "bt709");
            assert_eq!(s.get::<i32>("width").unwrap(), w as i32);
        }
    }

    /// LUCH-4C: the GPU reset under luch-kms mid-show and Mesa aborted it; the show ended. A crash now starts it
    /// again at the same rung, once a minute; a second crash within the minute steps down the ladder, and a group, an
    /// exit with a status or a SIGTERM end the show as before.
    #[test]
    fn a_crash_of_luch_kms_mid_show_starts_it_again_once_a_minute() {
        use std::time::{Duration, Instant};
        let gpu_reset = "luch-kms stopped sending (failed to fill whole buffer); it was killed by SIGABRT; its last \
                         lines: amdgpu: The CS has cancelled because the context is lost.";
        let t0 = Instant::now();
        let mut last = None;
        assert_eq!(kms_gone(gpu_reset, false, &mut last, t0), KmsGone::Again);
        assert_eq!(
            kms_gone(gpu_reset, false, &mut last, t0 + Duration::from_secs(20)),
            KmsGone::Broke,
            "again within the minute: the rung's own"
        );
        assert_eq!(
            kms_gone(gpu_reset, false, &mut last, t0 + Duration::from_secs(61)),
            KmsGone::Again,
            "a minute later it is a new crash"
        );
        assert_eq!(
            kms_gone(gpu_reset, true, &mut None, t0),
            KmsGone::End,
            "a group's timeline would start over"
        );
        for end in [
            "luch-kms stopped sending (failed to fill whole buffer); it was killed by SIGTERM, saying nothing",
            "luch-kms stopped sending (failed to fill whole buffer); it exited with status 1, saying nothing",
            "luch-kms: the screen is off or asleep: no display shows a picture now",
        ] {
            assert_eq!(kms_gone(end, false, &mut None, t0), KmsGone::End, "{end}");
        }
        assert_eq!(
            kms_gone(
                "luch-kms: encoder refused: hevc_vaapi: Input/output error",
                false,
                &mut None,
                t0
            ),
            KmsGone::Broke
        );
    }

    /// LUCH-EP: NVIDIA's driver aborted luch-kms twice in seven seconds and the show ended. Its end now has luchd start
    /// the show again by the other way, and the fast mode is left alone for an hour; a GPU without OpenGL ES stays so.
    #[test]
    fn a_show_luch_kms_crashed_goes_on_the_other_way() {
        use std::time::Instant;
        let why = "luch-kms stopped sending (failed to fill whole buffer); it was killed by SIGABRT (core dumped), \
                   saying nothing";
        for (x11, way) in [(true, "the X server"), (false, "screen sharing")] {
            let end = kms_crash_words(why, x11);
            assert!(
                end.is_outcome() && goes_on_otherwise(end.text()),
                "{}",
                end.text()
            );
            assert!(
                end.text().contains(way) && end.text().contains(why),
                "{}",
                end.text()
            );
            // With the TV's name before it, as AirPlay and DLNA tell it.
            assert!(goes_on_otherwise(&format!("TV: {}", end.text())));
            assert!(
                !goes_on_otherwise(kms_end_in(why.into(), x11).text()),
                "a group ends"
            );
        }
        let t0 = Instant::now();
        let crashed = Some((why.to_string(), Some(t0)));
        assert_eq!(
            unusable_at(&crashed, t0 + Duration::from_secs(3599)).as_deref(),
            Some(why)
        );
        assert_eq!(unusable_at(&crashed, t0 + KMS_CRASHED_FOR), None);
        let no_gl = Some(("luch-kms: EGL init failed".to_string(), None));
        assert!(unusable_at(&no_gl, t0 + KMS_CRASHED_FOR * 9).is_some());
        assert_eq!(unusable_at(&None, t0), None);
    }

    /// LUCH-24: "luch-kms stopped sending (failed to fill whole buffer)" said nothing of why. A helper that crashes
    /// mid-stream (here a shell killing itself with SIGSEGV after a line on stderr) is reported with how it ended and
    /// its last lines.
    #[test]
    fn a_helper_that_crashed_is_reported_with_its_signal_and_last_lines() {
        gst::init().unwrap();
        let (_rx, d) = pair();
        let video = Arc::new(Tx::udp(KIND_VIDEO, vec![d]));
        let (kind, out, to) = kms_child(
            std::path::Path::new("/bin/sh"),
            &[
                "-c",
                "echo 'luch-kms: drawing the planes' >&2; kill -SEGV $$",
            ],
        )
        .unwrap();
        let kick = Arc::new(KmsKick {
            idr: Arc::new(IdrGate::new(Duration::from_millis(100))),
            to: Mutex::new(to),
        });
        let (dead, mut died) = mpsc::unbounded_channel();
        let g = Grabber::reading(
            kind,
            out,
            video,
            Arc::new(AtomicBool::new(false)),
            gst::Pipeline::new(),
            kick,
            dead,
            Start::new().0,
            luch_proto::session::AVC,
        );
        let why = died.blocking_recv().unwrap();
        assert!(why.starts_with("luch-kms stopped sending"), "{why}");
        assert!(why.contains("killed by SIGSEGV"), "{why}");
        assert!(why.contains("luch-kms: drawing the planes"), "{why}");
        g.stop();
    }

    #[test]
    fn a_helper_that_died_says_how_and_its_last_lines() {
        use std::os::unix::process::ExitStatusExt;
        let said = vec![
            "luch-kms: render node /dev/dri/renderD128".to_string(),
            "boom".to_string(),
        ];
        assert_eq!(
            kms_epitaph(Some(std::process::ExitStatus::from_raw(libc::SIGSEGV | 0x80)), &said),
            "; it was killed by SIGSEGV (core dumped); its last lines: luch-kms: render node /dev/dri/renderD128 | boom"
        );
        assert_eq!(
            kms_epitaph(Some(std::process::ExitStatus::from_raw(1 << 8)), &[]),
            "; it exited with status 1, saying nothing"
        );
        assert_eq!(
            kms_epitaph(None, &[]),
            "; it was still running, saying nothing"
        );
    }

    /// A luch-kms frame on its stream: length, IDR flag, scanout time, then the bytes.
    fn kms_frame(idr: bool, cap_us: u64, data: &[u8]) -> Vec<u8> {
        let mut v = (data.len() as u32).to_be_bytes().to_vec();
        v.push(idr as u8);
        v.extend_from_slice(&cap_us.to_be_bytes());
        v.extend_from_slice(data);
        v
    }

    /// The Steam Deck, 2026-12-24: the Decky plugin's luch-kms --serve was older than luchd and the start hung with no
    /// word. The helper's answer to the hello says which it is, at once.
    #[test]
    fn an_older_kms_helper_is_told_apart_at_once() {
        let ok = super::hello_answer(Some("luch-kms 0.8.2 hello 1".into()));
        assert_eq!(ok.as_deref(), Ok("luch-kms 0.8.2 on its socket"));
        // Older: it refuses the option it does not know and closes, or never answers.
        for old in [
            Some(String::new()),
            None,
            Some("luch-kms refused: --hello 1".into()),
            Some("garbage".into()),
        ] {
            let e = super::hello_answer(old.clone()).unwrap_err();
            assert!(
                e.contains("older than luchd") && e.contains("Install Luch"),
                "{old:?}: {e}"
            );
        }
        // A real socket: a helper that closes after the line (an older one) and one that says nothing.
        let (mut ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        drop(theirs);
        assert!(super::kms_hello(&mut ours)
            .unwrap_err()
            .contains("older than luchd"));
        let (mut ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let t = std::time::Instant::now();
        assert!(super::kms_hello(&mut ours)
            .unwrap_err()
            .contains("did not answer"));
        assert!(t.elapsed() < super::KMS_HELLO_WAIT + Duration::from_secs(2));
    }

    /// A helper that answered but sends no picture ends its stream with words, not an endless wait; once it sent, a
    /// pause is no end.
    #[test]
    fn a_kms_socket_with_no_first_picture_ends() {
        use std::io::{Read, Write};
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let mut r = super::FirstWithin {
            s: ours,
            waiting: true,
        };
        let mut b = [0u8; 4];
        let e = r.read(&mut b).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
        assert!(e.to_string().contains("no picture from it"), "{e}");
        (&theirs).write_all(b"pict").unwrap();
        assert_eq!(r.read(&mut b).unwrap(), 4);
        assert!(!r.waiting);
        assert_eq!(
            r.s.read_timeout().unwrap(),
            None,
            "no limit once pictures come"
        );
    }

    #[test]
    fn the_kms_grabber_stops_quietly_and_reports_a_helper_that_died() {
        use std::io::Write;
        use std::os::unix::net::UnixStream;
        gst::init().unwrap();
        let (rx, d) = pair();
        rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let video = Arc::new(Tx::udp(KIND_VIDEO, vec![d]));
        let idr = Arc::new(IdrGate::new(Duration::from_millis(100)));
        let start = |video: &Arc<Tx>| {
            let (ours, mut helper) = UnixStream::pair().unwrap();
            let (out, to) = (ours.try_clone().unwrap(), ours.try_clone().unwrap());
            let kick = Arc::new(KmsKick {
                idr: idr.clone(),
                to: Mutex::new(Box::new(to)),
            });
            let (dead, died) = mpsc::unbounded_channel();
            let g = Grabber::reading(
                GrabberKind::Socket(ours),
                Box::new(out),
                video.clone(),
                Arc::new(AtomicBool::new(false)),
                gst::Pipeline::new(),
                kick,
                dead,
                Start::new().0,
                luch_proto::session::AVC,
            );
            helper.write_all(&kms_frame(true, 5_000, b"idr")).unwrap();
            (g, helper, died)
        };
        let mut buf = [0u8; 64];

        // Stopped by us: the reader is joined, nothing is reported.
        let (g, mut helper, mut died) = start(&video);
        let n = rx.recv(&mut buf).unwrap();
        assert_eq!((buf[1] & F_IDR, &buf[HEADER..n]), (F_IDR, &b"idr"[..]));
        // A keyframe asked for: `k` at once; asked again within the cooldown: `k` with the first frame after it.
        let mut k = [0u8; 1];
        idr.request();
        g.kick();
        std::io::Read::read_exact(&mut helper, &mut k).unwrap();
        assert_eq!(&k, b"k");
        idr.request();
        g.kick();
        std::thread::sleep(Duration::from_millis(120));
        helper.write_all(&kms_frame(false, 6_000, b"p")).unwrap();
        std::io::Read::read_exact(&mut helper, &mut k).unwrap();
        assert_eq!(&k, b"k");
        rx.recv(&mut buf).unwrap();
        g.stop();
        assert!(matches!(
            died.try_recv(),
            Err(mpsc::error::TryRecvError::Disconnected)
        ));

        // The helper went away by itself: the session hears it.
        let (g, helper, mut died) = start(&video);
        rx.recv(&mut buf).unwrap();
        drop(helper);
        let why = died.blocking_recv().unwrap();
        assert!(why.starts_with("luch-kms stopped sending"), "{why}");
        g.stop();

        // The helper says why it stops: that is what the session hears, and a screen that is off is no failure.
        let (g, mut helper, mut died) = start(&video);
        rx.recv(&mut buf).unwrap();
        let text = b"the screen is off or asleep: no display shows a picture now";
        let mut last = (text.len() as u32).to_be_bytes().to_vec();
        last.push(2);
        last.extend([0u8; 8]);
        last.extend(text);
        helper.write_all(&last).unwrap();
        drop(helper);
        let why = died.blocking_recv().unwrap();
        assert_eq!(
            why,
            "luch-kms: the screen is off or asleep: no display shows a picture now"
        );
        assert!(expected_end(&why));
        g.stop();
    }

    /// The fast mode's rung has started when luch-kms' first keyframe went out; an encoder that refused before it
    /// says so in its last words, which the show tells from the other ways luch-kms ends.
    #[test]
    fn the_kms_reader_tells_the_start_and_an_encoders_refusal() {
        use crate::ladder::{Begun, Start};
        use std::io::Write;
        use std::os::unix::net::UnixStream;
        gst::init().unwrap();
        let (rx, d) = pair();
        rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let video = Arc::new(Tx::udp(KIND_VIDEO, vec![d]));
        let idr = Arc::new(IdrGate::new(Duration::from_millis(100)));
        let start = || {
            let (ours, helper) = UnixStream::pair().unwrap();
            let (out, to) = (ours.try_clone().unwrap(), ours.try_clone().unwrap());
            let kick = Arc::new(KmsKick {
                idr: idr.clone(),
                to: Mutex::new(Box::new(to)),
            });
            let (dead, died) = mpsc::unbounded_channel();
            let (started, begun) = Start::new();
            let g = Grabber::reading(
                GrabberKind::Socket(ours),
                Box::new(out),
                video.clone(),
                Arc::new(AtomicBool::new(false)),
                gst::Pipeline::new(),
                kick,
                dead,
                started,
                luch_proto::session::AVC,
            );
            (g, helper, died, begun)
        };
        let mut buf = [0u8; 64];

        // A P-frame is no start, nor parameter sets alone flagged as a keyframe; the keyframe with its picture is.
        let (g, mut helper, _died, begun) = start();
        helper.write_all(&kms_frame(false, 1_000, b"p")).unwrap();
        rx.recv(&mut buf).unwrap();
        assert_eq!(*begun.borrow(), Begun::Waiting);
        let sps = [0, 0, 0, 1, 0x67, 0x42, 0, 0, 0, 1, 0x68, 0xce];
        helper.write_all(&kms_frame(true, 1_500, &sps)).unwrap();
        rx.recv(&mut buf).unwrap();
        assert_eq!(*begun.borrow(), Begun::Waiting);
        helper
            .write_all(&kms_frame(true, 2_000, &[0, 0, 0, 1, 0x65, 0x88]))
            .unwrap();
        rx.recv(&mut buf).unwrap();
        assert_eq!(*begun.borrow(), Begun::Started);
        g.stop();

        // Its encoder refused before any picture: those words reach the show, and they are a refusal.
        let (g, mut helper, mut died, begun) = start();
        let text = b"encoder refused: av1_vaapi: Function not implemented";
        let mut last = (text.len() as u32).to_be_bytes().to_vec();
        last.push(2);
        last.extend([0u8; 8]);
        last.extend(text);
        helper.write_all(&last).unwrap();
        drop(helper);
        let why = died.blocking_recv().unwrap();
        assert!(crate::ladder::kms_refused(&why), "{why}");
        assert_eq!(*begun.borrow(), Begun::Waiting);
        g.stop();
    }

    /// A still screen's black, then the screen: the screen's pts, which run behind by as long as it sent nothing, go
    /// on after the black's, and no black goes after the screen's first picture.
    #[test]
    fn the_screen_after_a_still_screens_black_goes_on_from_the_blacks_pts() {
        struct Kept(Mutex<Vec<(Vec<u8>, u64)>>);
        impl MediaSink for Kept {
            fn video(&self, d: &[u8], _: bool, pts_us: u64) {
                self.0.lock().unwrap().push((d.to_vec(), pts_us));
            }
            fn audio(&self, _: &[u8], _: u64) {}
        }
        let kept = Arc::new(Kept(Mutex::default()));
        let (video, audio) = (
            Tx::with(KIND_VIDEO, Out::Sink(kept.clone())),
            Tx::with(KIND_AUDIO, Out::Sink(kept.clone())),
        );
        let still = Still::default();
        // 55 s of black at the pipeline's running time.
        for t in [54_500_000u64, 54_750_000, 55_000_000] {
            still.black(|| video.send_frame(b"black", F_IDR, t, 0));
        }
        // The screen's first picture, its pts 55 s behind.
        still.screen_came(&video, &audio);
        video.send_frame(b"screen", F_IDR, 200_000, 0);
        still.black(|| video.send_frame(b"black", F_IDR, 55_250_000, 0));
        video.send_frame(b"screen", 0, 300_000, 0);
        let got = kept.0.lock().unwrap().clone();
        assert_eq!(got.len(), 5, "no black after the screen: {got:?}");
        assert!(got[3].0 == b"screen" && got[3].1 > 55_000_000, "{got:?}");
        assert_eq!(got[4].1 - got[3].1, 100_000, "{got:?}");
    }

    /// A new pipeline in a running stream (a same-codec rung, the capture started again after its format was lost):
    /// its pts, which start over, go on after the last ones sent by the time that passed until its first frame, the
    /// picture's and the sound's alike.
    #[test]
    fn a_new_pipeline_in_the_stream_goes_on_from_the_last_pts() {
        struct Kept(Mutex<Vec<(bool, u64)>>);
        impl MediaSink for Kept {
            fn video(&self, _: &[u8], _: bool, pts_us: u64) {
                self.0.lock().unwrap().push((true, pts_us));
            }
            fn audio(&self, _: &[u8], pts_us: u64) {
                self.0.lock().unwrap().push((false, pts_us));
            }
        }
        let kept = Arc::new(Kept(Mutex::default()));
        let (video, audio) = (
            Tx::with(KIND_VIDEO, Out::Sink(kept.clone())),
            Tx::with(KIND_AUDIO, Out::Sink(kept.clone())),
        );
        // Nothing sent before: the base waits for something to go on from.
        go_on(&video, &audio);
        video.send_frame(b"v", F_IDR, 1_000, 0);
        audio.send_frame(b"a", 0, 1_000, 0);
        assert_eq!(
            kept.0.lock().unwrap().clone(),
            vec![(true, 20_000), (false, 20_000)]
        );
        video.send_frame(b"v", 0, 2_000_000, 0);
        audio.send_frame(b"a", 0, 2_005_000, 0);
        go_on(&video, &audio);
        std::thread::sleep(Duration::from_millis(60));
        // The new pipeline's first frames: its running time from about 0, the sound a little before the picture.
        audio.send_frame(b"a", 0, 3_000, 0);
        video.send_frame(b"v", F_IDR, 10_000, 0);
        let got = kept.0.lock().unwrap().clone();
        let (a, v) = (got[4].1, got[5].1);
        let last = 2_024_000;
        assert!(a >= last + 60_000 && a < last + 1_000_000, "{got:?}");
        assert_eq!(v - a, 7_000, "one base for both: {got:?}");
    }

    /// The new pipeline's timeline is put on from the capture of the last frame to the capture of its first: a first
    /// frame slow out of its fresh encoder (150 ms here) does not move the whole timeline on by that wait.
    #[test]
    fn a_new_pipeline_goes_on_from_the_capture_of_its_first_frame() {
        struct Kept(Mutex<Vec<u64>>);
        impl MediaSink for Kept {
            fn video(&self, _: &[u8], _: bool, pts_us: u64) {
                self.0.lock().unwrap().push(pts_us);
            }
            fn audio(&self, _: &[u8], _: u64) {}
        }
        let kept = Arc::new(Kept(Mutex::default()));
        let (video, audio) = (
            Tx::with(KIND_VIDEO, Out::Sink(kept.clone())),
            Tx::with(KIND_AUDIO, Out::Sink(kept.clone())),
        );
        let before_first = std::time::Instant::now();
        video.send_frame(b"v", 0, 1_000_000, 0);
        let after_first = std::time::Instant::now();
        std::thread::sleep(Duration::from_millis(200));
        go_on(&video, &audio);
        // Captured 150 ms ago, about 50 ms after the last frame was (more on a busy machine: the sleep is a least).
        let before_second = std::time::Instant::now();
        video.send_frame(b"v", F_IDR, 5_000, 1_500);
        let after_second = std::time::Instant::now();
        let got = kept.0.lock().unwrap().clone();
        let gap = got[1] - got[0];
        let us = |d: Duration| d.as_micros() as u64;
        let (least, most) = (
            us(before_second - after_first).saturating_sub(150_000),
            us(after_second - before_first) - 150_000,
        );
        assert!(
            (least..=most).contains(&gap),
            "{got:?}: the gap {gap} µs, not from the capture in {least}..={most}"
        );
    }

    /// The silence keeper of a capture that started again (its format lost) sends nothing on the old timeline once
    /// the new pipeline has begun: its pts would set (or take) the new base and the stream would jump back. It goes on
    /// from the new pipeline's own sound.
    #[test]
    fn the_silence_of_a_restarted_capture_goes_on_from_the_new_pipeline() {
        struct Kept(Mutex<Vec<(bool, u64)>>);
        impl MediaSink for Kept {
            fn video(&self, _: &[u8], _: bool, pts_us: u64) {
                self.0.lock().unwrap().push((true, pts_us));
            }
            fn audio(&self, _: &[u8], pts_us: u64) {
                self.0.lock().unwrap().push((false, pts_us));
            }
        }
        let kept = Arc::new(Kept(Mutex::default()));
        let (video, audio) = (
            Tx::with(KIND_VIDEO, Out::Sink(kept.clone())),
            Tx::with(KIND_AUDIO, Out::Sink(kept.clone())),
        );
        video.send_frame(b"v", 0, 60_000_000, 0);
        audio.send_frame(b"a", 0, 60_005_000, 0);
        let mut keeper = Keeper::new(&audio);
        let now = std::time::Instant::now();
        // The capture's sound stopped 200 ms ago, on the old pipeline's timeline.
        let mut last = Some((now - Duration::from_millis(200), 60_005_000));
        let stale = audio.epoch();
        go_on(&video, &audio);
        assert!(
            !audio.send_filler(b"s", 60_010_000, stale),
            "an old timeline's silence is not sent"
        );
        assert!(!keeper.turn(&audio, now, &mut last, 0, b"s"));
        assert_eq!(last, None, "the old pipeline's last frame is forgotten");
        assert_eq!(kept.0.lock().unwrap().len(), 2, "nothing sent");
        // The new pipeline: its running time from about 0, its sound the first frame.
        audio.send_frame(b"a", 0, 3_000, 0);
        video.send_frame(b"v", F_IDR, 10_000, 0);
        // Then its sound stops: the keeper fills from its last frame.
        let mut last = Some((now - Duration::from_millis(150), 3_000));
        assert!(keeper.turn(&audio, now, &mut last, 1, b"s"));
        let got = kept.0.lock().unwrap().clone();
        assert_eq!(got.len(), 5, "{got:?}");
        for w in got.windows(2).skip(1) {
            assert!(w[1].1 > 60_005_000, "pts never go back: {got:?}");
        }
        let (a, v, silence) = (got[2].1, got[3].1, got[4].1);
        assert_eq!(v - a, 7_000, "{got:?}");
        assert_eq!(
            silence,
            a + 150_000,
            "30 frames on from the new sound: {got:?}"
        );
    }

    /// An encoder that breaks mid-show (LUCH_ENCODER=fail-after:N, here the test's own) gives way to the next rung
    /// of the same codec and size through the whole show loop, on a made-up screen: no new start, the same stream
    /// under the one key of its ready, its numbers going on and its pts never going back, the sound's with them.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_same_codec_rung_goes_on_in_the_stream_mid_show() {
        use luch_proto::session::AVC;
        let _ = gst::init();
        let Some(_) = Can::here().cpu() else {
            // CI has x264 (LUCH_TEST_X264_REQUIRED=1): a missing one there is a failure, not a skip.
            assert!(
                std::env::var_os("LUCH_TEST_X264_REQUIRED").is_none(),
                "no H.264 on the CPU, and CI asks for one"
            );
            eprintln!("no H.264 on the CPU here: skipped");
            return;
        };
        let name = "Handover TV";
        let cpu = Rung {
            codec: AVC,
            gpu: false,
            vpu: false,
        };
        TEST_SHOWS
            .lock()
            .unwrap()
            .push((name.into(), (vec![cpu, cpu], 40)));
        let (vsock, asock) = (
            std::net::UdpSocket::bind("127.0.0.1:0").unwrap(),
            std::net::UdpSocket::bind("127.0.0.1:0").unwrap(),
        );
        let (vport, aport) = (
            vsock.local_addr().unwrap().port(),
            asock.local_addr().unwrap().port(),
        );
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<Cmd>(16);
        let (ev_tx, ev_rx) = broadcast::channel::<Value>(16);
        let starts = Arc::new(AtomicU64::new(0));
        let counted = starts.clone();
        tokio::spawn(async move {
            while let Some(Cmd::Send(v)) = cmd_rx.recv().await {
                if v["t"] == "start" {
                    counted.fetch_add(1, Ordering::Relaxed);
                    let _ = ev_tx.send(
                        json!({"t": "ready", "video_port": vport, "audio_port": aport,
                        "crypt": "aes-128-gcm", "key": "AAECAwQFBgcICQoLDA0ODw=="}),
                    );
                }
            }
        });
        // Each kind's (seq, pts) per frame, in the order they came.
        let read = |sock: std::net::UdpSocket| {
            std::thread::spawn(move || {
                // Long enough for the show to start; then 3 s without a packet is its end.
                sock.set_read_timeout(Some(Duration::from_secs(30)))
                    .unwrap();
                let mut seen: Vec<(u32, u32)> = Vec::new();
                let mut buf = [0u8; 2048];
                while let Ok(n) = sock.recv(&mut buf) {
                    sock.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                    let (h, _) = luch_proto::wire::Header::parse(&buf[..n]).unwrap();
                    if h.seq & 0x8000_0000 == 0 && seen.last().is_none_or(|l| l.0 != h.seq) {
                        seen.push((h.seq, h.pts_us));
                    }
                }
                seen
            })
        };
        let (video, audio) = (read(vsock), read(asock));
        let (left, _left_rx) = mpsc::unbounded_channel();
        let target = Target {
            name: name.into(),
            welcome: Value::Null,
            address: [127, 0, 0, 1].into(),
            local: None,
            ifname: "lo".into(),
            source: SourceType::MONITOR,
            size: Size {
                width: 320,
                height: 180,
            },
            kms: false,
            codec: AVC,
            shows: Vec::new(),
            sizes: None,
            niri_virtual: false,
            mirror169: false,
            boxed: false,
            ws: None,
            cast: None,
            sink: None,
            kbps: 0,
            audio: Some(
                json!({"codec": crate::limits::OPUS, "rate": 48000, "channels": 2, "frame_ms": 5}),
            ),
            sound: crate::limits::OPUS,
            red: false,
            audio_only: false,
            virtual_scale: 1.0,
            input: None,
            id: "tv".into(),
            group: None,
            left,
            tone: Some(Tone {
                freq: 997.0,
                drift_ppm: 0.0,
                gate: None,
            }),
            pick: None,
        };
        let (_ctl_tx, ctl_rx) = mpsc::channel(4);
        let end = tokio::time::timeout(
            Duration::from_secs(30),
            run(target, cmd_tx, ev_rx, ctl_rx, Stats::default()),
        )
        .await
        .expect("the show ended by itself");
        // Both rungs broke on purpose: the last one ends the show, naming each.
        let why = format!("{:?}", end.expect_err("the show ended in its encoders"));
        assert_eq!(why.matches("broken on purpose").count(), 2, "{why}");
        assert_eq!(
            starts.load(Ordering::Relaxed),
            1,
            "the same codec and size: no new start"
        );
        let (video, audio) = (video.join().unwrap(), audio.join().unwrap());
        assert!(video.len() > 60, "both rungs' pictures: {}", video.len());
        // 5 ms frames over both rungs (about 2.5 s of the show), the second rung's too: its first picture is the 41st
        // (the first broke after 40), and sound goes on past it.
        assert!(audio.len() > 200, "the sound all along: {}", audio.len());
        let second = video[40].1;
        let after = audio
            .iter()
            .filter(|a| a.1.wrapping_sub(second) < 1 << 31)
            .count();
        assert!(
            after > 50,
            "the sound goes on in the second rung: {after} frames after its first picture"
        );
        for (kind, frames) in [("video", &video), ("audio", &audio)] {
            for w in frames.windows(2) {
                assert_eq!(
                    w[1].0,
                    w[0].0 + 1,
                    "{kind}: numbers go on without a gap: {w:?}"
                );
                assert!(
                    w[1].1 > w[0].1 || w[0].1 - w[1].1 > 1 << 31,
                    "{kind}: pts went back: {w:?}"
                );
            }
        }
    }
}

/// The X11 path end to end (LUCH-44), on a real X server: Xvfb with a window manager, run by
/// contrib/tests/x11-test.sh in a throwaway container (`cargo test -p luchd x11_show -- --ignored`). A show records
/// the X server without any portal into a sink of the tests', at the sink's size; a window's show follows the window
/// as it moves and is resized, and ends once it is closed; XTest puts the pointer where the picture shows it.
#[cfg(test)]
mod x11_show {
    use super::*;
    use crate::x11::{Display, Grabbed, Pick, XTest};
    use std::process::{Child, Command};

    /// A sink that keeps every picture.
    struct Frames(Mutex<Vec<Vec<u8>>>);

    impl MediaSink for Frames {
        fn video(&self, data: &[u8], _idr: bool, _pts_us: u64) {
            self.0.lock().unwrap().push(data.to_vec());
        }
        fn audio(&self, _: &[u8], _: u64) {}
    }

    /// The last picture of an H.264 stream, as RGB: its width, height and pixels.
    fn last_picture(frames: &[Vec<u8>]) -> (u32, u32, Vec<u8>) {
        let p = gst::parse::launch(
            "appsrc name=src caps=video/x-h264,stream-format=byte-stream,alignment=au format=time \
             ! h264parse ! avdec_h264 ! videoconvert ! video/x-raw,format=RGB ! appsink name=out sync=false",
        )
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let src = p
            .by_name("src")
            .unwrap()
            .downcast::<gst_app::AppSrc>()
            .unwrap();
        let out = p
            .by_name("out")
            .unwrap()
            .downcast::<gst_app::AppSink>()
            .unwrap();
        p.set_state(gst::State::Playing).unwrap();
        for (i, f) in frames.iter().enumerate() {
            let mut b = gst::Buffer::from_slice(f.clone());
            b.get_mut()
                .unwrap()
                .set_pts(gst::ClockTime::from_mseconds(i as u64 * 16));
            src.push_buffer(b).unwrap();
        }
        src.end_of_stream().unwrap();
        let mut last = None;
        while let Some(s) = out.try_pull_sample(gst::ClockTime::from_seconds(5)) {
            last = Some(s);
        }
        let _ = p.set_state(gst::State::Null);
        let s = last.expect("a decoded picture");
        let st = s.caps().unwrap().structure(0).unwrap().to_owned();
        let (w, h) = (
            st.get::<i32>("width").unwrap() as u32,
            st.get::<i32>("height").unwrap() as u32,
        );
        let map = s.buffer().unwrap().map_readable().unwrap();
        // RGB rows are padded to 4 bytes.
        let stride = (w as usize * 3).div_ceil(4) * 4;
        let mut px = Vec::with_capacity(w as usize * h as usize * 3);
        for row in 0..h as usize {
            px.extend_from_slice(&map[row * stride..row * stride + w as usize * 3]);
        }
        (w, h, px)
    }

    fn at(pic: &(u32, u32, Vec<u8>), x: u32, y: u32) -> (u8, u8, u8) {
        let i = (y as usize * pic.0 as usize + x as usize) * 3;
        (pic.2[i], pic.2[i + 1], pic.2[i + 2])
    }

    fn red((r, g, b): (u8, u8, u8)) -> bool {
        r > 180 && g < 80 && b < 80
    }

    fn blue((r, g, b): (u8, u8, u8)) -> bool {
        b > 180 && r < 80 && g < 80
    }

    /// A window all red, found by its title.
    fn red_window(title: &str, geometry: &str) -> (Child, u32) {
        let mut child = Command::new("xterm")
            // A command of its own: a shell would set the title to its prompt.
            .args([
                "-T",
                title,
                "-bg",
                "red",
                "-fg",
                "red",
                "-geometry",
                geometry,
                "-e",
                "sleep",
                "600",
            ])
            .spawn()
            .expect("xterm");
        let d = Display::open().unwrap();
        for _ in 0..100 {
            if let Some(w) = d.windows().into_iter().find(|w| w.title == title) {
                std::thread::sleep(Duration::from_millis(500));
                return (child, w.id);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!("the window {title} did not come up");
    }

    fn xdotool(args: &[&str]) {
        assert!(Command::new("xdotool")
            .args(args)
            .status()
            .unwrap()
            .success());
    }

    struct Show {
        frames: Arc<Frames>,
        stop: mpsc::Sender<Ctl>,
        end: tokio::task::JoinHandle<Result<&'static str, End>>,
    }

    impl Show {
        fn start(name: &str, source: SourceType, pick: Option<Pick>) -> Show {
            let frames = Arc::new(Frames(Mutex::default()));
            let (cmd_tx, mut cmd_rx) = mpsc::channel::<Cmd>(16);
            let (ev_tx, ev_rx) = broadcast::channel::<Value>(16);
            tokio::spawn(async move {
                while let Some(c) = cmd_rx.recv().await {
                    if let Cmd::Send(v) = c {
                        if v["t"] == "start" {
                            let _ = ev_tx.send(json!({"t": "ready"}));
                        }
                    }
                }
            });
            let (left, _left_rx) = mpsc::unbounded_channel();
            let target = Target {
                name: name.into(),
                welcome: Value::Null,
                address: [127, 0, 0, 1].into(),
                local: None,
                ifname: "lo".into(),
                source,
                size: Size {
                    width: 640,
                    height: 360,
                },
                kms: false,
                codec: luch_proto::session::AVC,
                shows: Vec::new(),
                sizes: None,
                niri_virtual: false,
                mirror169: false,
                boxed: false,
                ws: None,
                cast: None,
                sink: Some(Sink {
                    media: frames.clone(),
                    profile: None,
                    fps: FPS,
                    buffered: false,
                }),
                kbps: 0,
                audio: None,
                sound: crate::limits::PCM,
                red: false,
                audio_only: false,
                virtual_scale: 1.0,
                input: None,
                id: name.into(),
                group: None,
                left,
                tone: Some(Tone {
                    freq: 997.0,
                    drift_ppm: 0.0,
                    gate: None,
                }),
                pick,
            };
            let (stop, ctl_rx) = mpsc::channel(4);
            let end = tokio::spawn(run(target, cmd_tx, ev_rx, ctl_rx, Stats::default()));
            Show { frames, stop, end }
        }

        /// The picture now: what came in the last `ms`, decoded from the start.
        async fn picture_after(&self, ms: u64) -> (u32, u32, Vec<u8>) {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            let frames = self.frames.0.lock().unwrap().clone();
            assert!(frames.len() > 5, "pictures came: {}", frames.len());
            tokio::task::spawn_blocking(move || last_picture(&frames))
                .await
                .unwrap()
        }

        async fn stop(self) -> Result<&'static str, End> {
            let _ = self.stop.send(Ctl::Stop).await;
            tokio::time::timeout(Duration::from_secs(10), self.end)
                .await
                .expect("the show stopped")
                .unwrap()
        }
    }

    fn ready() -> bool {
        let _ = gst::init();
        let have = |e: &str| gst::ElementFactory::find(e).is_some();
        std::env::var_os("DISPLAY").is_some()
            && have("ximagesrc")
            && have("avdec_h264")
            && Can::here().cpu().is_some()
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs an X server: contrib/tests/x11-test.sh"]
    async fn x11_show_of_the_screen_and_of_a_window() {
        assert!(ready(), "DISPLAY, ximagesrc, avdec_h264 and x264enc");
        // No portal here (no session bus): the X server's route.
        assert_eq!(crate::x11::route_here(false).await, crate::x11::Route::X11);
        let (mut xterm, id) = red_window("luch-x11-test", "50x15+60+60");

        // The whole screen (1280x800, 16:10) in the sink's 640x360: bars left and right, the red window at the top
        // left, the blue desktop elsewhere.
        let show = Show::start("X11 TV", SourceType::MONITOR, None);
        let pic = show.picture_after(2500).await;
        assert_eq!((pic.0, pic.1), (640, 360), "the sink's size");
        let (win, _) = Display::open()
            .unwrap()
            .window_area(id)
            .map(|a| ((a.0, a.1), a.2))
            .unwrap();
        let s = 360.0 / 800.0;
        let px = |x: i32, y: i32| (32 + (x as f64 * s) as u32, (y as f64 * s) as u32);
        let (wx, wy) = px(win.0 + 40, win.1 + 40);
        assert!(red(at(&pic, wx, wy)), "the window: {:?}", at(&pic, wx, wy));
        let (dx, dy) = px(1100, 700);
        assert!(
            blue(at(&pic, dx, dy)),
            "the desktop: {:?}",
            at(&pic, dx, dy)
        );
        assert!(
            at(&pic, 5, 180).0 < 40 && at(&pic, 5, 180).2 < 40,
            "the bar: {:?}",
            at(&pic, 5, 180)
        );
        assert!(show.stop().await.is_ok());

        // One window: red at the middle wherever it goes and whatever its size.
        let show = Show::start("X11 TV", SourceType::WINDOW, Some(Pick::Window(id)));
        let pic = show.picture_after(2000).await;
        assert_eq!((pic.0, pic.1), (640, 360));
        assert!(
            red(at(&pic, 320, 180)),
            "the window: {:?}",
            at(&pic, 320, 180)
        );
        xdotool(&["windowmove", &id.to_string(), "700", "400"]);
        let pic = show.picture_after(1500).await;
        assert!(red(at(&pic, 320, 180)), "moved: {:?}", at(&pic, 320, 180));
        // Narrower than 16:9: bars left and right, red at the top of the middle.
        xdotool(&["windowsize", &id.to_string(), "300", "300"]);
        let pic = show.picture_after(1500).await;
        assert!(red(at(&pic, 320, 10)), "narrow: {:?}", at(&pic, 320, 10));
        let bar = at(&pic, 20, 180);
        assert!(bar.0 < 40 && bar.2 < 40, "a bar at the side: {bar:?}");
        // Wider than 16:9: bars above and below now, the picture follows the window's new size.
        xdotool(&["windowsize", &id.to_string(), "500", "200"]);
        let pic = show.picture_after(1500).await;
        assert!(red(at(&pic, 320, 180)), "resized: {:?}", at(&pic, 320, 180));
        let bar = at(&pic, 320, 10);
        assert!(bar.0 < 40 && bar.2 < 40, "a bar above: {bar:?}");
        // XTest: a point of the picture lands where the picture shows it, with the bars as they are now.
        let xt = XTest::open(Grabbed::Window(id), (640, 360)).expect("XTest");
        let d = Display::open().unwrap();
        let pointer_at = |fx: f64, fy: f64| {
            xt.pointer(fx, fy);
            xt.sync();
            use x11rb::protocol::xproto::ConnectionExt as _;
            let p = d.conn.query_pointer(d.root).unwrap().reply().unwrap();
            (p.root_x as i32, p.root_y as i32)
        };
        let area = d.window_area(id).unwrap();
        // xterm keeps to whole characters: about 500x200, wider than 16:9.
        assert!(area.2 * 9 > area.3 * 16, "{area:?}");
        let got = pointer_at(0.25, 0.3);
        assert_eq!(got, crate::x11::picture_point(area, (640, 360), 0.25, 0.3));
        assert!(
            got.1 > area.1 && got.1 < area.1 + 100,
            "below the bar: {got:?} in {area:?}"
        );
        // Narrower: bars left and right again.
        xdotool(&["windowsize", &id.to_string(), "200", "300"]);
        let pic = show.picture_after(1500).await;
        assert!(red(at(&pic, 320, 10)), "shrunk: {:?}", at(&pic, 320, 10));
        let bar = at(&pic, 20, 180);
        assert!(bar.0 < 40 && bar.2 < 40, "a bar at the side: {bar:?}");
        let area = d.window_area(id).unwrap();
        assert_eq!(
            pointer_at(0.5, 0.5),
            crate::x11::picture_point(area, (640, 360), 0.5, 0.5)
        );
        drop(xt);

        // Closed: the show ends, said as an outcome (nobody's failure).
        let _ = xterm.kill();
        let _ = xterm.wait();
        let end = tokio::time::timeout(Duration::from_secs(10), show.end)
            .await
            .expect("the show ended with its window")
            .unwrap();
        match end {
            Err(End::Outcome(why)) => assert!(why.starts_with(crate::x11::WINDOW_GONE), "{why}"),
            other => panic!("{other:?}"),
        }
    }

    /// The receiver's pointer, buttons and keys through the injector on XTest (no portal, no uinput): a window of the
    /// test's own hears the click and the key where the picture shows it.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs an X server: contrib/tests/x11-test.sh"]
    async fn x11_input_goes_in_by_xtest() {
        use crate::input::{inject::Injector, map::Geometry, state::Event};
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::{self, ConnectionExt as _};
        assert!(ready());
        let d = Display::open().unwrap();
        let screen = d.monitors()[0].clone();
        let win = d.conn.generate_id().unwrap();
        let mask = xproto::EventMask::KEY_PRESS | xproto::EventMask::BUTTON_PRESS;
        d.conn
            .create_window(
                0,
                win,
                d.root,
                900,
                500,
                200,
                200,
                0,
                xproto::WindowClass::INPUT_OUTPUT,
                0,
                &xproto::CreateWindowAux::new()
                    .event_mask(mask)
                    .override_redirect(1),
            )
            .unwrap();
        d.conn.map_window(win).unwrap();
        d.conn.flush().unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        d.conn
            .set_input_focus(xproto::InputFocus::PARENT, win, x11rb::CURRENT_TIME)
            .unwrap();
        d.conn.flush().unwrap();
        let what = Grabbed::Area {
            x: screen.x,
            y: screen.y,
            w: screen.w,
            h: screen.h,
        };
        // The whole 1280x800 screen in a 1920x1080 picture: bars left and right.
        let geo = Geometry::alone(screen.w as f64, screen.h as f64)
            .fitted((1920, 1080), (screen.w, screen.h));
        let mut inj = Injector::new(None, false, geo);
        inj.set_xtest(XTest::open(what, (1920, 1080)));
        assert_eq!(inj.accepts(), vec!["touch", "pointer", "keyboard"]);
        assert_eq!(crate::input::Cannot::of("auto", None, true, false), None);
        // The window's middle (1000, 600) in the picture: 1728 wide, 96 from the left.
        let (px, py) = ((96.0 + 1000.0 * 1.35) / 1920.0, 600.0 * 1.35 / 1080.0);
        inj.inject(Event::PointerAbs { x: px, y: py }).await;
        inj.xtest_sync();
        let ptr = d.conn.query_pointer(d.root).unwrap().reply().unwrap();
        assert!(
            (ptr.root_x as i32 - 1000).abs() <= 1 && (ptr.root_y as i32 - 600).abs() <= 1,
            "the pointer at {},{}",
            ptr.root_x,
            ptr.root_y
        );
        inj.inject(Event::Button {
            code: 0x110,
            down: true,
        })
        .await;
        inj.inject(Event::Button {
            code: 0x110,
            down: false,
        })
        .await;
        inj.inject(Event::Key {
            code: 30,
            down: true,
        })
        .await;
        inj.inject(Event::Key {
            code: 30,
            down: false,
        })
        .await;
        let (mut clicked, mut key) = (None, None);
        let until = std::time::Instant::now() + Duration::from_secs(3);
        while (clicked.is_none() || key.is_none()) && std::time::Instant::now() < until {
            match d.conn.poll_for_event().unwrap() {
                Some(x11rb::protocol::Event::ButtonPress(e)) => clicked = Some(e.detail),
                Some(x11rb::protocol::Event::KeyPress(e)) => key = Some(e.detail),
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        assert_eq!(clicked, Some(1), "a left click");
        assert_eq!(key, Some(38), "KEY_A, X's keycode 38");
    }

    /// A click picks the window under it, as `xwininfo` does; a right click cancels.
    #[test]
    #[ignore = "needs an X server: contrib/tests/x11-test.sh"]
    fn x11_a_click_picks_the_window() {
        use std::sync::atomic::AtomicBool;
        assert!(ready());
        let (mut xterm, id) = red_window("luch-x11-pick", "40x10+300+200");
        let (x, y, w, h) = Display::open().unwrap().window_area(id).unwrap();
        let pick = |button: &'static str| {
            let picking = std::thread::spawn(|| {
                Display::open()
                    .unwrap()
                    .click_window(&AtomicBool::new(false), Duration::from_secs(10))
            });
            // Clicked until the pick ends: a click before the pointer is grabbed only goes to the xterm.
            for _ in 0..30 {
                std::thread::sleep(Duration::from_millis(300));
                if picking.is_finished() {
                    break;
                }
                xdotool(&[
                    "mousemove",
                    &(x + w as i32 / 2).to_string(),
                    &(y + h as i32 / 2).to_string(),
                ]);
                xdotool(&["click", button]);
            }
            picking.join().unwrap()
        };
        assert_eq!(pick("1"), Ok(id), "a left click on it");
        // xterm names itself by WM_NAME alone: the show is named by it all the same.
        let g = Display::open()
            .unwrap()
            .grab(true, Some(&Pick::Window(id)), &AtomicBool::new(false))
            .unwrap();
        assert!(g.name.contains("\"luch-x11-pick\""), "{}", g.name);
        assert_eq!(
            pick("3"),
            Err(crate::mirror::PORTAL_CANCELLED.to_string()),
            "a right click"
        );
        let _ = xterm.kill();
        let _ = xterm.wait();
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs an X server: contrib/tests/x11-test.sh"]
    async fn x11_show_of_a_named_monitor_and_no_second_screen() {
        assert!(ready());
        let show = Show::start(
            "X11 TV 2",
            SourceType::MONITOR,
            Some(Pick::Monitor("nonesuch".into())),
        );
        let end = tokio::time::timeout(Duration::from_secs(10), show.end)
            .await
            .unwrap()
            .unwrap();
        let why = format!("{:?}", end.expect_err("no such monitor"));
        assert!(why.contains("no monitor nonesuch"), "{why}");
        let show = Show::start("X11 TV 3", SourceType::VIRTUAL, None);
        let end = tokio::time::timeout(Duration::from_secs(10), show.end)
            .await
            .unwrap()
            .unwrap();
        match end {
            Err(End::Outcome(why)) => assert!(why.starts_with(X11_NO_VIRTUAL), "{why}"),
            other => panic!("{other:?}"),
        }
    }
}
