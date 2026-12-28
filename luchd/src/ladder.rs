//! The encoders a show may start with, in order, and what luchd does when one refuses at the start.
//!
//! A probe opens each encoder once at 1920x1080 (enc::encoders), but an encoder that opened there may still refuse
//! when the show starts: at its real size, against vapostproc's buffers, in luch-kms with its own surfaces, at the
//! first frames. The show then goes on with the next rung of its ladder: the codec the receiver was given first, the
//! other codecs this path encodes on the GPU and the receiver shows (AV1, HEVC, H.264), and only when every one of
//! them refused, H.264 on the CPU. Each refusal is said in the log and reported once a process (which GPUs refuse
//! what is the point), and a GPU's refusal is remembered: neither the offer nor the next show tries it again.
//!
//! An encoder that started may still break later in the show (a GPU that reset, a VA-API error on every picture, no
//! picture out of it for a while): the show goes on with the next rung in the same way, and the rung that broke is not
//! tried again in this session. Another codec takes a new start (PROTOCOL.md 4, "A later start"); the same codec on
//! another encoder only a keyframe, which a new encoder begins with anyway.

use luch_proto::session::{AV1, AVC, HEVC};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;

/// One rung: a codec (a MIME type of PROTOCOL.md), encoded on the GPU or (H.264 only) on the CPU; or H.264 on a
/// V4L2 video encoder of luch-hantro-enc (`vpu`, hantro.rs: a Rockchip RK3399's VEPU2), between the two.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rung {
    pub codec: &'static str,
    pub gpu: bool,
    pub vpu: bool,
}

/// `rungs` with H.264 on the VPU put in before H.264 on the CPU (or last, without one, where the show can be
/// H.264: `first` is, or the receiver shows it).
pub fn with_vpu(mut rungs: Vec<Rung>, first: &'static str, shows: &[&'static str]) -> Vec<Rung> {
    let vpu = Rung {
        codec: AVC,
        gpu: false,
        vpu: true,
    };
    if rungs.contains(&vpu) {
        return rungs;
    }
    match rungs.iter().position(|r| r.codec == AVC && !r.gpu) {
        Some(at) => rungs.insert(at, vpu),
        None if first == AVC || shows.contains(&AVC) => rungs.push(vpu),
        None => {}
    }
    rungs
}

/// The ladder of a show: `first` (the codec the session picked, the receiver's preference) where this path has it on
/// the GPU, then the other codecs it has on the GPU (`gpu`) that the receiver shows (`shows`), the most compact
/// first; then H.264 on the CPU when this computer has a software encoder (`cpu_h264`). `first` only on the CPU
/// (H.264 without a GPU encoder) goes last with it: software only when no hardware encoder could start.
pub fn build(
    first: &'static str,
    shows: &[&'static str],
    gpu: &[&'static str],
    cpu_h264: bool,
) -> Vec<Rung> {
    let on_gpu = |m: &str| gpu.contains(&m);
    let mut out = Vec::new();
    if on_gpu(first) {
        out.push(Rung {
            codec: first,
            gpu: true,
            vpu: false,
        });
    }
    for m in [AV1, HEVC, AVC] {
        if m != first && on_gpu(m) && shows.contains(&m) {
            out.push(Rung {
                codec: m,
                gpu: true,
                vpu: false,
            });
        }
    }
    if cpu_h264 && (first == AVC || shows.contains(&AVC)) {
        out.push(Rung {
            codec: AVC,
            gpu: false,
            vpu: false,
        });
    }
    out
}

/// The size of each rung's picture (display::rung_size): one for each codec on the GPU, its own decoder's, and one for
/// H.264 on the CPU (no raise to the receiver's `output`, at most 1920x1080). A show that steps down to another
/// codec starts it at that codec's size.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sizes {
    pub gpu: Vec<(&'static str, crate::display::Size)>,
    pub cpu: crate::display::Size,
}

impl Sizes {
    /// A codec's size on the GPU (1920x1080 for one not sized).
    pub fn gpu_size(&self, codec: &str) -> crate::display::Size {
        self.gpu
            .iter()
            .find(|(c, _)| *c == codec)
            .map(|(_, s)| *s)
            .unwrap_or_default()
    }

    /// The size of `rung`.
    pub fn of(&self, rung: Rung) -> crate::display::Size {
        if rung.gpu {
            self.gpu_size(rung.codec)
        } else {
            self.cpu
        }
    }
}

/// The codecs a show's picture may step down to: those every receiver of it shows (`welcomes`: the target's and
/// a group's members' that show the picture; luch_proto::session::shows) at the show's size (`fits`: its decoder's
/// largest picture takes it), the most compact first.
pub fn shown_by(
    welcomes: &[&serde_json::Value],
    fits: impl Fn(&serde_json::Value, &'static str) -> bool,
) -> Vec<&'static str> {
    luch_proto::session::CODECS
        .into_iter()
        .filter(|m| {
            welcomes
                .iter()
                .all(|w| luch_proto::session::shows(w, m) && fits(w, m))
        })
        .collect()
}

/// The rungs of `ladder` that did not refuse before in this process (`refused`); all of them again when every one
/// did (a refusal may have been the moment's: a GPU busy, a driver since updated by a restart of the desktop).
pub fn usable(ladder: Vec<Rung>, refused: impl Fn(&Rung) -> bool) -> Vec<Rung> {
    let left: Vec<Rung> = ladder.iter().copied().filter(|r| !refused(r)).collect();
    if left.is_empty() {
        ladder
    } else {
        left
    }
}

/// Encoder refusals already said, by (render node, codec, encoding): each is reported once a process, and a GPU's
/// is not tried again.
#[derive(Default)]
pub struct Refusals(HashSet<(String, &'static str, String)>);

impl Refusals {
    /// Notes a refusal; true the first time for its key (report it then).
    pub fn note(&mut self, node: &str, codec: &'static str, encoding: &str) -> bool {
        self.0
            .insert((node.to_string(), codec, encoding.to_string()))
    }

    pub fn has(&self, node: &str, codec: &'static str, encoding: &str) -> bool {
        self.0
            .contains(&(node.to_string(), codec, encoding.to_string()))
    }
}

/// This process's refusals.
pub static REFUSED: Mutex<Option<Refusals>> = Mutex::new(None);

/// `note` on this process's refusals.
pub fn note(node: &str, codec: &'static str, encoding: &str) -> bool {
    REFUSED
        .lock()
        .unwrap()
        .get_or_insert_with(Default::default)
        .note(node, codec, encoding)
}

/// `has` on this process's refusals.
pub fn refused(node: &str, codec: &'static str, encoding: &str) -> bool {
    REFUSED
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|r| r.has(node, codec, encoding))
}

/// The codecs to offer of those the probe opened on `node` (`codecs`): without the ones whose GPU encoding
/// (`encoding`, its name for each codec) refused at a start in this process, unless that leaves none.
pub fn offered(
    node: &str,
    codecs: Vec<&'static str>,
    encoding: impl Fn(&'static str) -> String,
) -> Vec<&'static str> {
    let left: Vec<&'static str> = codecs
        .iter()
        .copied()
        .filter(|m| !refused(node, m, &encoding(m)))
        .collect();
    if left.is_empty() {
        codecs
    } else {
        left
    }
}

/// One refusal of a show's start, or a break of a rung that had started: the rung, its encoder's name and why.
#[derive(Clone, Debug, PartialEq)]
pub struct Refusal {
    pub rung: Rung,
    pub encoding: String,
    pub error: String,
    /// It had started: it broke in the middle of the show.
    pub mid_show: bool,
}

impl Refusal {
    /// "refused at start" or "broke mid-show", as the log says it.
    pub fn when(&self) -> &'static str {
        if self.mid_show {
            "broke mid-show"
        } else {
            "refused at start"
        }
    }
}

/// What a show does after a rung refused.
#[derive(Debug, PartialEq)]
pub enum Step {
    /// Starts again with this rung (its index in the ladder).
    Next(usize),
    /// Every rung refused: the show ends with these words, which name each refusal.
    End(String),
}

/// A show climbing down its ladder: where it is, and every refusal so far.
pub struct Climb {
    pub rungs: Vec<Rung>,
    pub at: usize,
    pub refusals: Vec<Refusal>,
}

impl Climb {
    pub fn new(rungs: Vec<Rung>) -> Self {
        Climb {
            rungs,
            at: 0,
            refusals: Vec::new(),
        }
    }

    pub fn rung(&self) -> Rung {
        self.rungs[self.at]
    }

    /// The rung now refused (`encoding` its encoder's name, `error` why): the next one, or the end of the show.
    pub fn refused(&mut self, encoding: &str, error: &str) -> Step {
        self.down(encoding, error, false)
    }

    /// The rung that had started broke: the next one, or the end of the show. Rungs only go down, so one that broke
    /// is not tried again in this session.
    pub fn broke(&mut self, encoding: &str, error: &str) -> Step {
        self.down(encoding, error, true)
    }

    fn down(&mut self, encoding: &str, error: &str, mid_show: bool) -> Step {
        self.refusals.push(Refusal {
            rung: self.rung(),
            encoding: encoding.to_string(),
            error: error.to_string(),
            mid_show,
        });
        if self.at + 1 < self.rungs.len() {
            self.at += 1;
            return Step::Next(self.at);
        }
        let each: Vec<String> = self
            .refusals
            .iter()
            .map(|r| {
                let when = if r.mid_show { " broke mid-show" } else { "" };
                format!("{} {}{when}: {}", r.rung.codec, r.encoding, r.error)
            })
            .collect();
        let what = if self.refusals.iter().any(|r| r.mid_show) {
            "go on with"
        } else {
            "start"
        };
        Step::End(format!(
            "no encoder of this computer would {what} the picture: {}",
            each.join("; ")
        ))
    }
}

/// The log's line of a refusal or a break: `[luchd] encoder video/av01 av1_vaapi refused at start: …; next
/// video/avc h264_vaapi`, or `… broke mid-show: …` (PROTOCOL.md 4, "A later start").
pub fn refusal_line(r: &Refusal, next: Option<(&str, &str)>) -> String {
    let next = match next {
        Some((codec, encoding)) => format!("next {codec} {encoding}"),
        None => "no other encoder".to_string(),
    };
    format!(
        "[luchd] encoder {} {} {}: {}; {next}",
        r.rung.codec,
        r.encoding,
        r.when(),
        r.error
    )
}

/// Whether going from rung `before` to `next` in the middle of a show takes a new start: another codec does (the
/// receiver opens another decoder), and so does another size (`sizes`: each rung's; None, one size for all), as
/// PROTOCOL.md 4's "A later start" says; the same codec at the same size needs only the keyframe it begins with.
pub fn new_start(before: Rung, next: Rung, sizes: Option<&Sizes>) -> bool {
    before.codec != next.codec || sizes.is_some_and(|s| s.of(before) != s.of(next))
}

/// The log's line of a start sent again in a session: `[luchd] start again with video/avc 1920x1080: av1_vaapi broke
/// mid-show` (`why`: the encoder and what it did).
pub fn again_line(codec: &str, (width, height): (u32, u32), why: &str) -> String {
    format!("[luchd] start again with {codec} {width}x{height}: {why}")
}

/// The log's line of a rung of the same codec taking over mid-show, without a new start.
pub fn same_codec_line(codec: &str, encoding: &str) -> String {
    format!("[luchd] {codec} goes on with {encoding}: no new start, a keyframe first")
}

/// Failures in a row (no picture out in between) that make a started encoder broken: one now and then is the show's
/// own and is only said.
pub const BREAK_AFTER: u32 = 3;

/// Pictures given in a row to a started encoder that gave none out: it has stopped (two seconds at 60 a second; a
/// still screen gives it none, so it is not counted then). luch-kms counts the same (kms.c, luch_kms_broke).
pub const STALL_FRAMES: u32 = 120;

/// What `LUCH_ENCODER=fail-after:N` asks for: every encoder breaks after N pictures out, for a test of the ladder
/// on a computer whose encoders all work. luch-kms reads the same variable.
pub fn fail_after_of(v: Option<&str>) -> Option<u64> {
    v?.strip_prefix("fail-after:")?.parse().ok()
}

/// This process's `fail_after_of`.
pub fn fail_after() -> Option<u64> {
    fail_after_of(std::env::var("LUCH_ENCODER").ok().as_deref())
}

/// The words of an encoder broken on purpose (`fail_after`).
pub const FAILED_ON_PURPOSE: &str = "LUCH_ENCODER=fail-after: broken on purpose";

/// luch-kms' marker of an encoder that refused (kms.c, die_encoder): its last words start with it after
/// "luch-kms: ", and it exits with KMS_REFUSED_STATUS.
pub const KMS_REFUSED: &str = "encoder refused: ";
pub const KMS_REFUSED_STATUS: i32 = 3;

/// Whether luch-kms ended because its encoder refused (`why`: its last words or how it stopped, mirror::Grabber),
/// which a step down the ladder may help; not for a screen that is off, a missing permission or a crash elsewhere.
pub fn kms_refused(why: &str) -> bool {
    why.contains(&format!("luch-kms: {KMS_REFUSED}"))
        || why.contains(&format!("it exited with status {KMS_REFUSED_STATUS};"))
        || why.contains(&format!("it exited with status {KMS_REFUSED_STATUS},"))
}

/// luch-kms's last words when the picture's own colour became the other one the receiver takes (kms.c, COLOUR_NOW):
/// Some(true) for HDR10, Some(false) for SDR.
pub fn kms_colour(why: &str) -> Option<bool> {
    let (_, now) = why.split_once("luch-kms: the colour is now ")?;
    match now {
        "pq" => Some(true),
        "sdr" => Some(false),
        _ => None,
    }
}

/// Whether luch-kms crashed (`why`: how its stream ended, mirror::Grabber): killed by a signal of its own fault, as
/// Mesa aborts it when the GPU resets under it ("amdgpu: The CS has cancelled because the context is lost", then
/// SIGABRT: LUCH-4C). A new luch-kms opens a new GPU context, so the show may go on; a SIGTERM or SIGKILL is someone
/// else's decision and an exit with a status is luch-kms' own.
pub fn kms_crashed(why: &str) -> bool {
    why.starts_with("luch-kms stopped sending")
        && ["SIGSEGV", "SIGABRT", "SIGBUS", "SIGILL", "SIGFPE"]
            .iter()
            .any(|s| why.contains(&format!("; it was killed by {s}")))
}

/// Whether the portal path's capture failed at its start because of its encoding (`e`: play_capture's words): the
/// FFmpeg encoder in `wire` (enc.rs' "encoder: " and "encode: "), GStreamer's software encoder (named `venc`), or
/// vapostproc that feeds the GPU's encoders, at its run or as the pipeline is built (its output that would not link
/// to the encoder's caps, GlitchTip 149-193). Not the portal's stream gone or the compositor's formats.
pub fn portal_refused(e: &str) -> bool {
    e.starts_with("encoder: ")
        || e.starts_with("encode: ")
        || e.contains(":venc:")
        || e.contains("GstVaPostProc:")
        || e.contains("could not link vapostproc")
        // The X server's picture is in memory: what it is not negotiated with is vapostproc or the encoder after it
        // (LUCH-DO: GStreamer 1.20 on an old radeon), and the error only names where it started.
        || (e.contains("GstXImageSrc:") && e.contains("not-negotiated"))
}

/// What the first frames of a rung came to.
#[derive(Clone, Debug, PartialEq)]
pub enum Begun {
    /// Nothing yet.
    Waiting,
    /// A keyframe went out (or the wait for one ended): what fails after this is no refusal at the start.
    Started,
    /// The encoder refused before its first keyframe went out.
    Refused(String),
    /// The encoder had started and broke in the middle of the show (BREAK_AFTER failures in a row, or STALL_FRAMES
    /// pictures in without one out).
    Broke(String),
}

/// The start of a rung and how its encoder fares after it, told by whoever encodes (wire, the luch-kms reader) and
/// watched by the show.
pub struct Start {
    begun: tokio::sync::watch::Sender<Begun>,
    /// Failures in a row since the last picture out.
    failures: AtomicU32,
    /// Pictures given since the last one out.
    dry: AtomicU32,
    /// A picture was given to the encoder (on the paths that tell: wire's FFmpeg encoders).
    given: AtomicBool,
    /// Pictures given before a first one came out (starved).
    unpictured: AtomicU32,
    /// A real first picture went out (a keyframe with a picture in it, not only parameter sets, nor the end of the
    /// wait for one).
    pictured: AtomicBool,
    /// The biggest keyframe out so far, in bytes.
    biggest: AtomicU32,
    /// `fail_after`: the encoder breaks on purpose after so many pictures out.
    pub fail_after: Option<u64>,
}

impl Start {
    pub fn new() -> (std::sync::Arc<Self>, tokio::sync::watch::Receiver<Begun>) {
        Self::failing_after(fail_after())
    }

    /// A start whose encoder breaks on purpose after `n` pictures out (LUCH_ENCODER=fail-after:N, or a test's).
    pub fn failing_after(
        n: Option<u64>,
    ) -> (std::sync::Arc<Self>, tokio::sync::watch::Receiver<Begun>) {
        let (begun, rx) = tokio::sync::watch::channel(Begun::Waiting);
        let s = Start {
            begun,
            failures: AtomicU32::new(0),
            dry: AtomicU32::new(0),
            given: AtomicBool::new(false),
            unpictured: AtomicU32::new(0),
            pictured: AtomicBool::new(false),
            biggest: AtomicU32::new(0),
            fail_after: n,
        };
        (std::sync::Arc::new(s), rx)
    }

    /// One that has started already: for a capture built again mid-show (`before`'s), its encoder watched as before,
    /// with a first picture only if `before` had made one.
    pub fn started(before: &Start) -> (std::sync::Arc<Self>, tokio::sync::watch::Receiver<Begun>) {
        let (s, rx) = Start::new();
        s.begun.send_replace(Begun::Started);
        s.pictured.store(before.pictured(), Ordering::Relaxed);
        (s, rx)
    }

    /// A picture reached the encoder (a pad probe on GStreamer's, before it; `fed` counts them for wire's).
    pub fn give(&self) {
        self.given.store(true, Ordering::Relaxed);
    }

    /// A picture went out of the encoder: it works.
    pub fn sent(&self) {
        self.failures.store(0, Ordering::Relaxed);
        self.dry.store(0, Ordering::Relaxed);
    }

    /// A picture went into the encoder: after the start, STALL_FRAMES of them in a row without one out break it.
    pub fn fed(&self) {
        self.given.store(true, Ordering::Relaxed);
        if !self.pictured() {
            self.unpictured.fetch_add(1, Ordering::Relaxed);
        }
        if self.begun() != Begun::Started {
            return;
        }
        let dry = self.dry.fetch_add(1, Ordering::Relaxed) + 1;
        if dry >= STALL_FRAMES {
            self.broke(format!(
                "no picture out of the encoder for {dry} pictures in"
            ));
        }
    }

    fn broke(&self, e: String) {
        self.begun.send_if_modified(|b| {
            let started = *b == Begun::Started;
            if started {
                *b = Begun::Broke(e);
            }
            started
        });
    }

    /// A keyframe went out (with a picture in it: `has_picture`).
    pub fn keyframe(&self, bytes: usize) {
        self.biggest.fetch_max(bytes as u32, Ordering::Relaxed);
        self.pictured.store(true, Ordering::Relaxed);
        self.begin();
    }

    fn begin(&self) {
        self.sent();
        self.begun.send_if_modified(|b| {
            let waiting = *b == Begun::Waiting;
            if waiting {
                *b = Begun::Started;
            }
            waiting
        });
    }

    /// The encoder failed (`e`): true when the show answers it with the next rung, a refusal at the start (nothing
    /// went out yet) or the BREAK_AFTERth failure in a row after it; false for one now and then after the start,
    /// which the show only says.
    pub fn failed(&self, e: &str) -> bool {
        let mut ladders = false;
        self.begun.send_if_modified(|b| match b {
            Begun::Waiting => {
                *b = Begun::Refused(e.to_string());
                ladders = true;
                true
            }
            Begun::Refused(_) | Begun::Broke(_) => {
                ladders = true;
                false
            }
            Begun::Started => {
                if self.failures.fetch_add(1, Ordering::Relaxed) + 1 < BREAK_AFTER {
                    return false;
                }
                *b = Begun::Broke(e.to_string());
                ladders = true;
                true
            }
        });
        ladders
    }

    /// The show stopped waiting for a first keyframe (a still screen may send nothing): it counts as started, but no
    /// picture went out yet (`FirstFrame` goes on waiting for one).
    pub fn stop_waiting(&self) {
        self.begin();
    }

    /// Whether a real first picture went out.
    pub fn pictured(&self) -> bool {
        self.pictured.load(Ordering::Relaxed)
    }

    /// Whether every keyframe so far is too small for a picture of `pixels` with anything in it: a single colour takes
    /// a bit or less a block (under 1 KB at 1080p), the plainest desktop tens of kilobytes.
    pub fn flat(&self, pixels: u64) -> bool {
        self.pictured() && u64::from(self.biggest.load(Ordering::Relaxed)) < pixels / 700
    }

    /// Whether a picture was given to the encoder.
    pub fn given(&self) -> bool {
        self.given.load(Ordering::Relaxed)
    }

    /// How many pictures went into the encoder before its first one came out (all of them while none has).
    pub fn unpictured(&self) -> u32 {
        self.unpictured.load(Ordering::Relaxed)
    }

    /// No first picture after every nudge (`FirstFrame`): a refusal while the start still waits, a break after it;
    /// either way the ladder's next rung.
    pub fn no_first_frame(&self, e: &str) {
        self.begun.send_if_modified(|b| match b {
            Begun::Waiting => {
                *b = Begun::Refused(e.to_string());
                true
            }
            Begun::Started if !self.pictured() => {
                *b = Begun::Broke(e.to_string());
                true
            }
            _ => false,
        });
    }

    pub fn begun(&self) -> Begun {
        self.begun.borrow().clone()
    }
}

/// How long an encoder may make no first picture, with the screen on and pictures going in, before it is nudged
/// (PROTOCOL.md 4, "When sound comes and no picture").
pub const FIRST_FRAME_MS: u64 = 3000;
/// Between nudges, and how many before the encoder counts as broken.
pub const NUDGE_EVERY_MS: u64 = 2000;
pub const NUDGES: u32 = 3;

/// Pictures in, none out, and how long after the rung's start, that make an encoder with no first picture broken
/// without waiting for every nudge: the FFmpeg encoders here keep no picture back (async_depth 1, no B-frames,
/// no lookahead), so one fed this many and still silent will not answer a nudge either. LUCH-7V: h264_vaapi on an
/// Intel GPU under KWin took the portal's pictures for 9 s and gave none, every show; x264enc after it at once.
pub const STARVED_PICTURES: u32 = 24;
pub const STARVED_MS: u64 = 1500;

/// starved's words, when an encoder fed `given` pictures by `ms` into its rung gave none out.
pub fn starved(given: u32, ms: u64) -> Option<String> {
    (given >= STARVED_PICTURES && ms >= STARVED_MS)
        .then(|| format!("no first picture out of {given} pictures in {ms} ms"))
}

/// What to do about an encoder with no first picture yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Fine,
    /// Ask it for a keyframe (and luch-kms to grab again): a picture that goes in then comes out.
    Nudge,
    /// Every nudge brought nothing: the ladder's next rung.
    Broken,
}

/// The first-frame deadline of one rung, as Android's EncoderStall for a first frame: quiet for FIRST_FRAME_MS while
/// the screen is drawn is nudged, again every NUDGE_EVERY_MS, and after NUDGES unanswered it is broken. Time with
/// nothing drawn (the screen off or locked, no picture given to the encoder) counts for nothing and starts over.
pub struct FirstFrame {
    seen: bool,
    quiet_from: u64,
    nudged_at: Option<u64>,
    nudged: u32,
}

impl FirstFrame {
    /// A new rung at `now` (ms of any clock).
    pub fn new(now: u64) -> Self {
        FirstFrame {
            seen: false,
            quiet_from: now,
            nudged_at: None,
            nudged: 0,
        }
    }

    /// Its first picture came out: nothing more to wait for.
    pub fn frame(&mut self) {
        self.seen = true;
    }

    /// No first picture yet at `now`; `drawn`: the screen is on and pictures go in.
    pub fn quiet(&mut self, now: u64, drawn: bool) -> Verdict {
        if self.seen {
            return Verdict::Fine;
        }
        if !drawn {
            (self.quiet_from, self.nudged_at, self.nudged) = (now, None, 0);
            return Verdict::Fine;
        }
        match self.nudged_at {
            None if now.saturating_sub(self.quiet_from) < FIRST_FRAME_MS => return Verdict::Fine,
            Some(at) if now.saturating_sub(at) < NUDGE_EVERY_MS => return Verdict::Fine,
            Some(_) if self.nudged >= NUDGES => return Verdict::Broken,
            _ => {}
        }
        self.nudged_at = Some(now);
        self.nudged += 1;
        Verdict::Nudge
    }
}

/// Whether an encoder's access unit (`codec`'s, Annex B for H.264 and HEVC, AV1's OBUs) holds a picture: parameter
/// sets alone (SPS, PPS, VPS, AV1's sequence header) are no first frame.
pub fn has_picture(codec: &str, au: &[u8]) -> bool {
    use luch_proto::session::{AV1, HEVC};
    if codec == AV1 {
        return av1_has_frame(au);
    }
    let picture = |h: u8| {
        if codec == HEVC {
            (h >> 1) & 0x3f < 32
        } else {
            (1..=5).contains(&(h & 0x1f))
        }
    };
    au.windows(4)
        .any(|w| w[0] == 0 && w[1] == 0 && w[2] == 1 && picture(w[3]))
}

/// luch-kms says it is ready to make pictures (its shaders built, its encoder open): its words before that are no sign
/// of a broken encoder. An old GPU's driver builds the shaders for 14 s (LUCH-81), and the show moved to the processor
/// one second after its first picture came out.
pub const KMS_READY: &str = "luch-kms: shaders in ";
/// How long luch-kms may prepare before the first-frame deadline counts all the same.
pub const KMS_PREPARES: std::time::Duration = std::time::Duration::from_secs(40);

/// Whether the wait for luch-kms' first picture counts yet: once it is `ready`, or was never going to say so.
pub fn kms_counts(ready: bool, since: std::time::Duration) -> bool {
    ready || since >= KMS_PREPARES
}

/// AV1's low-overhead OBUs: a frame (6), or a frame header (3) or tile group (4), is a picture.
fn av1_has_frame(mut b: &[u8]) -> bool {
    while let Some(&h) = b.first() {
        let kind = (h >> 3) & 0x0f;
        if matches!(kind, 3 | 4 | 6) {
            return true;
        }
        let mut at = 1 + usize::from(h & 0x04 != 0);
        if h & 0x02 == 0 {
            return false; // no size: the OBU runs to the end
        }
        let mut size = 0usize;
        for i in 0..8 {
            let Some(&byte) = b.get(at) else { return false };
            at += 1;
            size |= usize::from(byte & 0x7f) << (7 * i);
            if byte & 0x80 == 0 {
                break;
            }
        }
        let Some(rest) = b.get(at.saturating_add(size)..) else {
            return false;
        };
        b = rest;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const GPU: bool = true;
    const CPU: bool = false;

    fn r(codec: &'static str, gpu: bool) -> Rung {
        Rung {
            codec,
            gpu,
            vpu: false,
        }
    }

    #[test]
    fn the_vpu_goes_before_the_cpu() {
        let vpu = Rung {
            codec: AVC,
            gpu: false,
            vpu: true,
        };
        // Between the GPU's rungs and H.264 on the CPU.
        assert_eq!(
            with_vpu(vec![r(AV1, GPU), r(AVC, CPU)], AV1, &[AV1, AVC]),
            vec![r(AV1, GPU), vpu, r(AVC, CPU)]
        );
        // Without a software encoder: last, where the show may be H.264.
        assert_eq!(with_vpu(vec![], AVC, &[]), vec![vpu]);
        assert_eq!(
            with_vpu(vec![r(AV1, GPU)], AV1, &[AV1, AVC]),
            vec![r(AV1, GPU), vpu]
        );
        // Not where it may not (a receiver of HEVC alone), and only once.
        assert_eq!(
            with_vpu(vec![r(HEVC, GPU)], HEVC, &[HEVC]),
            vec![r(HEVC, GPU)]
        );
        assert_eq!(
            with_vpu(vec![vpu, r(AVC, CPU)], AVC, &[]),
            vec![vpu, r(AVC, CPU)]
        );
        // Its size is the CPU's.
        let sizes = Sizes {
            gpu: vec![],
            cpu: crate::display::Size {
                width: 1280,
                height: 720,
            },
        };
        assert_eq!(sizes.of(vpu).width, 1280);
    }

    #[test]
    fn each_rung_has_its_own_size() {
        use crate::display::Size;
        let uhd = Size {
            width: 3840,
            height: 2160,
        };
        let sizes = Sizes {
            gpu: vec![(HEVC, uhd), (AVC, Size::default())],
            cpu: Size {
                width: 1280,
                height: 720,
            },
        };
        assert_eq!(sizes.of(r(HEVC, GPU)), uhd);
        assert_eq!(sizes.of(r(AVC, GPU)), Size::default());
        assert_eq!(sizes.of(r(AVC, CPU)).width, 1280);
        // A codec not sized: 1920x1080.
        assert_eq!(sizes.of(r(AV1, GPU)), Size::default());
    }

    #[test]
    fn the_ladder_is_the_pick_then_the_gpus_other_codecs_then_the_cpu() {
        let all = [AV1, HEVC, AVC];
        // The receiver's pick first (HEVC), then AV1 and H.264 on the GPU, H.264 on the CPU last.
        assert_eq!(
            build(HEVC, &all, &all, true),
            vec![r(HEVC, GPU), r(AV1, GPU), r(AVC, GPU), r(AVC, CPU)]
        );
        // Only what the receiver shows: no AV1 for a receiver without its hardware decoder.
        assert_eq!(
            build(HEVC, &[HEVC, AVC], &all, true),
            vec![r(HEVC, GPU), r(AVC, GPU), r(AVC, CPU)]
        );
        // Only what this path has on the GPU (the portal path has no HEVC).
        assert_eq!(
            build(AV1, &all, &[AV1, AVC], true),
            vec![r(AV1, GPU), r(AVC, GPU), r(AVC, CPU)]
        );
        // No software encoder here: the GPU's rungs only.
        assert_eq!(
            build(AV1, &all, &[AV1, AVC], false),
            vec![r(AV1, GPU), r(AVC, GPU)]
        );
        // H.264 picked where the GPU has none: hardware first all the same, the CPU's H.264 last.
        assert_eq!(
            build(AVC, &all, &[AV1], true),
            vec![r(AV1, GPU), r(AVC, CPU)]
        );
        // No GPU encoder at all: H.264 on the CPU, as before.
        assert_eq!(build(AVC, &[AVC], &[], true), vec![r(AVC, CPU)]);
        // Nothing to encode with.
        assert!(build(AVC, &[AVC], &[], false).is_empty());
    }

    #[test]
    fn the_codecs_to_step_down_to_are_those_every_receiver_shows_at_the_size() {
        use serde_json::json;
        let tv = json!({"decoders": [AV1, HEVC, AVC], "hw": {"video": {
            AV1: {"hardware": true}, HEVC: {"hardware": true, "max": "1920x1080"}, AVC: {"hardware": true}}}});
        let phone =
            json!({"decoders": [HEVC, AVC], "hw": {"video": {HEVC: {"hardware": true}, AVC: {}}}});
        let soft_av1 = json!({"decoders": [AV1, AVC], "hw": {"video": {AV1: {"hardware": false}}}});
        let any = |_: &serde_json::Value, _: &'static str| true;
        assert_eq!(shown_by(&[&tv], any), vec![AV1, HEVC, AVC]);
        assert_eq!(
            shown_by(&[&tv, &phone], any),
            vec![HEVC, AVC],
            "a group: what all show"
        );
        assert_eq!(
            shown_by(&[&soft_av1], any),
            vec![AVC],
            "AV1 in software is not shown"
        );
        // At 4K the TV's HEVC decoder (1080p at most) is no rung.
        let at_4k = |w: &serde_json::Value, m: &'static str| {
            w["hw"]["video"][m]["max"]
                .as_str()
                .is_none_or(|x| x == "3840x2160")
        };
        assert_eq!(shown_by(&[&tv], at_4k), vec![AV1, AVC]);
    }

    #[test]
    fn rungs_that_refused_before_are_skipped_unless_all_did() {
        let ladder = vec![r(AV1, GPU), r(AVC, GPU), r(AVC, CPU)];
        assert_eq!(
            usable(ladder.clone(), |x| *x == r(AV1, GPU)),
            vec![r(AVC, GPU), r(AVC, CPU)]
        );
        assert_eq!(
            usable(ladder.clone(), |_| true),
            ladder,
            "all of them again"
        );
        assert_eq!(usable(ladder.clone(), |_| false), ladder);
    }

    #[test]
    fn a_refusal_is_reported_once_per_node_codec_and_encoding() {
        let mut seen = Refusals::default();
        assert!(seen.note("/dev/dri/renderD128", AV1, "av1_vaapi"));
        assert!(
            !seen.note("/dev/dri/renderD128", AV1, "av1_vaapi"),
            "said once"
        );
        assert!(
            seen.note("/dev/dri/renderD129", AV1, "av1_vaapi"),
            "another GPU"
        );
        assert!(
            seen.note("/dev/dri/renderD128", AV1, "luch-kms/av1_vaapi"),
            "another way"
        );
        assert!(
            seen.note("/dev/dri/renderD128", AVC, "h264_vaapi"),
            "another codec"
        );
        assert!(seen.has("/dev/dri/renderD128", AV1, "av1_vaapi"));
        assert!(!seen.has("/dev/dri/renderD128", HEVC, "hevc_vaapi"));
    }

    #[test]
    fn a_gpus_refusal_is_not_offered_again_in_this_process() {
        let node = "/dev/dri/renderD-offered-test";
        let name = |m: &'static str| crate::enc::ffmpeg_name(m).to_string();
        assert_eq!(
            offered(node, vec![AV1, HEVC, AVC], name),
            vec![AV1, HEVC, AVC]
        );
        assert!(note(node, AV1, "av1_vaapi"));
        assert!(!note(node, AV1, "av1_vaapi"));
        assert!(refused(node, AV1, "av1_vaapi"));
        assert_eq!(offered(node, vec![AV1, HEVC, AVC], name), vec![HEVC, AVC]);
        // Another GPU's AV1 is offered still.
        assert_eq!(
            offered("/dev/dri/renderD-other", vec![AV1], name),
            vec![AV1]
        );
        // All of them refused: offered all the same (the ladder tries them again).
        assert_eq!(offered(node, vec![AV1], name), vec![AV1]);
    }

    #[test]
    fn a_refusal_steps_down_and_the_last_one_ends_the_show_naming_each() {
        let mut climb = Climb::new(vec![r(AV1, GPU), r(AVC, GPU), r(AVC, CPU)]);
        assert_eq!(climb.rung(), r(AV1, GPU));
        assert_eq!(
            climb.refused(
                "av1_vaapi",
                "encoder: avcodec_open2: Function not implemented"
            ),
            Step::Next(1)
        );
        assert_eq!(climb.rung(), r(AVC, GPU));
        assert_eq!(
            climb.refused("h264_vaapi", "encode: vaSyncSurface failed"),
            Step::Next(2)
        );
        assert_eq!(climb.rung(), r(AVC, CPU));
        let Step::End(words) = climb.refused("x264enc", "x264enc: could not open") else {
            panic!("the last rung ends the show")
        };
        for said in [
            "video/av01 av1_vaapi: encoder: avcodec_open2: Function not implemented",
            "video/avc h264_vaapi: encode: vaSyncSurface failed",
            "video/avc x264enc: x264enc: could not open",
        ] {
            assert!(words.contains(said), "{words}");
        }
        assert_eq!(climb.refusals.len(), 3);
        // A ladder of one rung ends at its refusal.
        let mut one = Climb::new(vec![r(AVC, CPU)]);
        assert!(matches!(one.refused("libx264", "no"), Step::End(_)));
    }

    #[test]
    fn the_log_says_what_refused_and_what_comes_next() {
        let refusal = Refusal {
            rung: r(AV1, GPU),
            encoding: "av1_vaapi".into(),
            error: "encoder: avcodec_open2: Invalid argument".into(),
            mid_show: false,
        };
        assert_eq!(
            refusal_line(&refusal, Some(("video/avc", "h264_vaapi"))),
            "[luchd] encoder video/av01 av1_vaapi refused at start: encoder: avcodec_open2: Invalid argument; \
             next video/avc h264_vaapi"
        );
        assert_eq!(
            refusal_line(&refusal, None),
            "[luchd] encoder video/av01 av1_vaapi refused at start: encoder: avcodec_open2: Invalid argument; \
             no other encoder"
        );
    }

    #[test]
    fn only_an_encoders_refusal_in_luch_kms_steps_down() {
        // Its last words (kms.c's die_encoder), or its exit status when they did not get through.
        assert!(kms_refused(
            "luch-kms: encoder refused: av1_vaapi: Function not implemented"
        ));
        assert!(kms_refused(
            "luch-kms stopped sending (failed to fill whole buffer); it exited with status 3; its last lines: \
             luch-kms: render node /dev/dri/renderD128"
        ));
        // A screen that is off, a missing permission, a crash, an ordinary error: the show ends as before.
        for not in [
            "luch-kms: the screen is off or asleep: no display shows a picture now",
            "luch-kms: cannot read the screen without CAP_SYS_ADMIN: sudo setcap cap_sys_admin+ep /usr/bin/luch-kms",
            "luch-kms: EGL init failed",
            "luch-kms stopped sending (failed to fill whole buffer); it was killed by SIGSEGV (core dumped), saying nothing",
            "luch-kms stopped sending (failed to fill whole buffer); it exited with status 1; its last lines: \
             luch-kms: link failed: x",
            "luch-kms stopped sending (failed to fill whole buffer); it exited with status 31, saying nothing",
        ] {
            assert!(!kms_refused(not), "{not}");
        }
    }

    /// LUCH-4C: the GPU reset under luch-kms and Mesa aborted it mid-show; a crash is told from an ordinary end.
    #[test]
    fn a_crash_of_luch_kms_is_told_from_its_other_ends() {
        for crashed in [
            "luch-kms stopped sending (failed to fill whole buffer); it was killed by SIGABRT; its last lines: \
             amdgpu: The CS has cancelled because the context is lost. This context is guilty of a hard recovery.",
            "luch-kms stopped sending (failed to fill whole buffer); it was killed by SIGSEGV (core dumped), saying nothing",
            "luch-kms stopped sending (failed to fill whole buffer); it was killed by SIGBUS, saying nothing",
        ] {
            assert!(kms_crashed(crashed), "{crashed}");
            assert!(!kms_refused(crashed), "{crashed}");
        }
        for not in [
            "luch-kms stopped sending (failed to fill whole buffer); it was killed by SIGTERM, saying nothing",
            "luch-kms stopped sending (failed to fill whole buffer); it was killed by SIGKILL, saying nothing",
            "luch-kms stopped sending (failed to fill whole buffer); it exited with status 1; its last lines: \
             it was killed by SIGSEGV",
            "luch-kms stopped sending (failed to fill whole buffer)",
            "luch-kms: the screen is off or asleep: no display shows a picture now",
            "luch-kms: encoder refused: av1_vaapi: Function not implemented",
        ] {
            assert!(!kms_crashed(not), "{not}");
        }
    }

    #[test]
    fn only_the_encoders_failure_in_the_portals_capture_steps_down() {
        for refused in [
            "encoder: avcodec_open2 av1_vaapi: Invalid argument",
            "encode: vaapi_encode: Input/output error",
            "pipeline: Could not initialize supporting library. (Some(\"../ext/x264/gstx264enc.c(1580): \
             gst_x264_enc_init_encoder (): /GstPipeline:pipeline0/GstX264Enc:venc:\\nCannot initialize x264 encoder.\"))",
            "pipeline: Internal data stream error. (Some(\"../libs/gst/base/gstbasetransform.c: \
             /GstPipeline:pipeline0/GstVaPostProc:vapostproc0:\\nstreaming stopped, reason not-negotiated (-4)\"))",
            // GlitchTip 149-193: vapostproc's output and the encoder's caps did not link as the pipeline was built.
            "pipeline: could not link vapostproc7 to v, vapostproc7 can't handle caps video/x-raw(memory:DMABuf), \
             format=(string)DMA_DRM, drm-format=(string){ NV12:0x0 }, width=(int)1920, height=(int)1080",
        ] {
            assert!(portal_refused(refused), "{refused}");
        }
        for not in [
            "the shared screen went away (sharing stopped from the desktop, or the screen was unplugged): show again",
            "pipeline: Internal data stream error. (Some(\"../src/gst/gstpipewiresrc.c: \
             /GstPipeline:pipeline0/GstPipeWireSrc:pipewiresrc0:\\nstreaming stopped, reason not-negotiated (-4)\"))",
            "pipeline: no element \"vapostproc\"",
            "pipeline: error",
        ] {
            assert!(!portal_refused(not), "{not}");
        }
    }

    /// luch-linux #48: KWin drew nothing into its DMA-BUFs, and the TV showed black.
    #[test]
    fn a_picture_of_one_colour_is_told_by_its_keyframes() {
        let hd = 1920 * 1080;
        let (s, _rx) = Start::new();
        assert!(!s.flat(hd), "nothing out yet");
        s.keyframe(900);
        assert!(s.flat(hd));
        s.keyframe(20_000);
        s.keyframe(900);
        assert!(!s.flat(hd), "there was a picture");
    }

    #[test]
    fn a_failure_before_the_first_keyframe_is_a_refusal_and_after_it_is_not() {
        let (s, rx) = Start::new();
        assert_eq!(*rx.borrow(), Begun::Waiting);
        assert!(
            s.failed("encode: vaSyncSurface failed"),
            "nothing went out yet"
        );
        assert_eq!(
            *rx.borrow(),
            Begun::Refused("encode: vaSyncSurface failed".into())
        );
        assert!(s.failed("encode: again"), "the same start, still refused");
        assert_eq!(
            s.begun(),
            Begun::Refused("encode: vaSyncSurface failed".into()),
            "the first words stay"
        );

        let (s, rx) = Start::new();
        s.keyframe(9000);
        assert_eq!(*rx.borrow(), Begun::Started);
        assert!(!s.failed("encode: later"), "mid-show: not the ladder's");
        assert_eq!(s.begun(), Begun::Started);
        s.keyframe(9000);
        assert_eq!(s.begun(), Begun::Started);

        // A still screen sent nothing: the show stopped waiting, and a later failure is the show's own.
        let (s, _rx) = Start::new();
        s.stop_waiting();
        assert!(!s.failed("encode: x"));
        // A keyframe after a refusal does not undo it (the rung is being taken down).
        let (s, _rx) = Start::new();
        assert!(s.failed("encoder: no"));
        s.keyframe(9000);
        assert!(matches!(s.begun(), Begun::Refused(_)));
        assert_eq!(Start::started(&Start::new().0).0.begun(), Begun::Started);
    }

    #[test]
    fn a_working_encoder_that_keeps_failing_broke_mid_show() {
        let (s, rx) = Start::new();
        s.keyframe(9000);
        // A failure now and then is the show's own (said once in the log): the picture goes on.
        for _ in 1..BREAK_AFTER {
            assert!(!s.failed("encode: vaSyncSurface failed"));
        }
        s.sent();
        for _ in 1..BREAK_AFTER {
            assert!(
                !s.failed("encode: vaSyncSurface failed"),
                "a picture out in between starts the count again"
            );
        }
        assert_eq!(s.begun(), Begun::Started);
        // BREAK_AFTER in a row: it broke, and the show steps down.
        assert!(s.failed("encode: Input/output error"));
        assert_eq!(
            *rx.borrow(),
            Begun::Broke("encode: Input/output error".into())
        );
        assert!(s.failed("encode: again"), "the ladder's now, said no more");
        assert_eq!(
            s.begun(),
            Begun::Broke("encode: Input/output error".into()),
            "the first words stay"
        );
        // Before its start the same failure is a refusal, as before.
        let (s, _rx) = Start::new();
        assert!(s.failed("encoder: no"));
        assert!(matches!(s.begun(), Begun::Refused(_)));
    }

    #[test]
    fn an_encoder_that_takes_pictures_and_gives_none_broke_mid_show() {
        let (s, _rx) = Start::new();
        // Before the start the wait for the first keyframe judges it, not this.
        for _ in 0..STALL_FRAMES * 2 {
            s.fed();
        }
        assert_eq!(s.begun(), Begun::Waiting);
        s.keyframe(9000);
        for _ in 1..STALL_FRAMES {
            s.fed();
        }
        s.sent();
        for _ in 1..STALL_FRAMES {
            s.fed();
        }
        assert_eq!(s.begun(), Begun::Started, "a picture out in between");
        s.fed();
        let Begun::Broke(why) = s.begun() else {
            panic!("{:?}", s.begun())
        };
        assert_eq!(
            why,
            format!("no picture out of the encoder for {STALL_FRAMES} pictures in")
        );
    }

    #[test]
    fn a_break_mid_show_steps_down_and_the_last_one_ends_the_show_naming_each() {
        let mut climb = Climb::new(vec![r(AV1, GPU), r(AVC, GPU), r(AVC, CPU)]);
        // AV1 refused at the start, H.264 on the GPU started and later broke, the CPU's H.264 takes over.
        assert_eq!(climb.refused("av1_vaapi", "encoder: no"), Step::Next(1));
        assert_eq!(
            climb.broke("h264_vaapi", "encode: Input/output error"),
            Step::Next(2)
        );
        assert_eq!(climb.rung(), r(AVC, CPU));
        assert_eq!(
            refusal_line(climb.refusals.last().unwrap(), Some(("video/avc", "x264enc"))),
            "[luchd] encoder video/avc h264_vaapi broke mid-show: encode: Input/output error; next video/avc x264enc"
        );
        // A rung that broke is never tried again in the session: the last one breaking ends it.
        let Step::End(words) = climb.broke("x264enc", "x264enc: out of memory") else {
            panic!("the last rung ends the show")
        };
        assert!(
            words.starts_with("no encoder of this computer would go on with the picture: "),
            "{words}"
        );
        for said in [
            "video/av01 av1_vaapi: encoder: no",
            "video/avc h264_vaapi broke mid-show: encode: Input/output error",
            "video/avc x264enc broke mid-show: x264enc: out of memory",
        ] {
            assert!(words.contains(said), "{words}");
        }
        assert_eq!(
            refusal_line(climb.refusals.last().unwrap(), None),
            "[luchd] encoder video/avc x264enc broke mid-show: x264enc: out of memory; no other encoder"
        );
    }

    /// Another codec or another size takes a new start mid-show (PROTOCOL.md 4, "A later start"); the same codec at
    /// the same size needs only the next encoder's keyframe.
    #[test]
    fn another_codec_or_size_takes_a_new_start_mid_show() {
        let uhd = crate::display::Size {
            width: 3840,
            height: 2160,
        };
        let fhd = crate::display::Size {
            width: 1920,
            height: 1080,
        };
        let sizes = Sizes {
            gpu: vec![(AVC, uhd), (AV1, uhd)],
            cpu: fhd,
        };
        assert!(new_start(r(AV1, GPU), r(AVC, GPU), Some(&sizes)));
        assert!(
            new_start(r(AVC, GPU), r(AVC, CPU), Some(&sizes)),
            "H.264 on the CPU is held to 1080p: the receiver is told the new size"
        );
        let same = Sizes {
            gpu: vec![(AVC, fhd)],
            cpu: fhd,
        };
        assert!(
            !new_start(r(AVC, GPU), r(AVC, CPU), Some(&same)),
            "the same codec at the same size: a keyframe is enough"
        );
        assert!(
            !new_start(r(AVC, GPU), r(AVC, CPU), None),
            "one size for all"
        );
        assert!(new_start(r(AV1, GPU), r(AVC, GPU), None));
        assert_eq!(
            again_line(AVC, (1920, 1080), "av1_vaapi broke mid-show"),
            "[luchd] start again with video/avc 1920x1080: av1_vaapi broke mid-show"
        );
        assert_eq!(
            same_codec_line(AVC, "x264enc"),
            "[luchd] video/avc goes on with x264enc: no new start, a keyframe first"
        );
    }

    #[test]
    fn the_test_switch_fails_an_encoder_after_so_many_pictures() {
        assert_eq!(fail_after_of(Some("fail-after:300")), Some(300));
        assert_eq!(fail_after_of(Some("fail-after:x")), None);
        assert_eq!(fail_after_of(Some("vaapi")), None);
        assert_eq!(fail_after_of(None), None);
    }

    #[test]
    fn no_first_frame_is_nudged_then_broken() {
        // A car's TV got sound and never a picture (LUCH-3): an encoder that makes no first frame with the screen on
        // and pictures going in is nudged after FIRST_FRAME_MS, and broken when every nudge brings nothing.
        let mut f = FirstFrame::new(0);
        assert_eq!(f.quiet(2999, true), Verdict::Fine);
        assert_eq!(f.quiet(3001, true), Verdict::Nudge);
        assert_eq!(f.quiet(4000, true), Verdict::Fine);
        assert_eq!(f.quiet(5002, true), Verdict::Nudge);
        assert_eq!(f.quiet(7003, true), Verdict::Nudge);
        assert_eq!(f.quiet(9004, true), Verdict::Broken);
    }

    #[test]
    fn the_deadlines_are_kept_on_the_ms() {
        // Asked four times a second, the break comes at 9 s: 3 s, then a nudge every 2 s, three of them.
        let mut f = FirstFrame::new(0);
        let said: Vec<(u64, Verdict)> = (0..=40u64)
            .map(|k| k * 250)
            .map(|t| (t, f.quiet(t, true)))
            .filter(|(_, v)| *v != Verdict::Fine)
            .collect();
        assert_eq!(
            said[..4],
            [
                (3000, Verdict::Nudge),
                (5000, Verdict::Nudge),
                (7000, Verdict::Nudge),
                (9000, Verdict::Broken)
            ]
        );
    }

    #[test]
    fn no_first_frame_with_nothing_drawn_is_nothing() {
        // The screen off or locked, or nothing given to the encoder: no first frame is no fault of the encoder.
        let mut f = FirstFrame::new(0);
        for t in (0..60_000).step_by(100) {
            assert_eq!(f.quiet(t, false), Verdict::Fine);
        }
        assert_eq!(f.quiet(62_000, true), Verdict::Fine);
        assert_eq!(f.quiet(63_001, true), Verdict::Nudge);
        // Nothing drawn between nudges starts it over.
        assert_eq!(f.quiet(64_000, false), Verdict::Fine);
        assert_eq!(f.quiet(66_000, true), Verdict::Fine);
        assert_eq!(f.quiet(67_001, true), Verdict::Nudge);
    }

    /// LUCH-7V: h264_vaapi took the portal's pictures for 9 s and gave none, every show on one computer, before
    /// x264enc took over. Fed STARVED_PICTURES and silent STARVED_MS into the rung, the next rung comes at once; not
    /// sooner (a first picture takes a moment), not for a few pictures (a still screen sends few), and an encoder that
    /// gave its first picture counts no more.
    #[test]
    fn an_encoder_fed_and_silent_takes_the_next_rung_without_every_nudge() {
        assert_eq!(starved(STARVED_PICTURES - 1, 9000), None);
        assert_eq!(starved(500, STARVED_MS - 1), None);
        assert!(starved(STARVED_PICTURES, STARVED_MS)
            .is_some_and(|w| w.contains(&format!("{STARVED_PICTURES} pictures"))));
        assert!(STARVED_MS < FIRST_FRAME_MS + NUDGES as u64 * NUDGE_EVERY_MS);

        let (s, _rx) = Start::failing_after(None);
        for _ in 0..STARVED_PICTURES {
            s.fed();
        }
        assert_eq!(s.unpictured(), STARVED_PICTURES);
        s.keyframe(9000);
        for _ in 0..100 {
            s.fed();
        }
        assert_eq!(s.unpictured(), STARVED_PICTURES);
    }

    #[test]
    fn a_first_frame_after_a_nudge_is_fine() {
        let mut f = FirstFrame::new(0);
        assert_eq!(f.quiet(3001, true), Verdict::Nudge);
        f.frame();
        for t in (3100..60_000).step_by(500) {
            assert_eq!(f.quiet(t, true), Verdict::Fine);
        }
    }

    #[test]
    fn the_end_of_the_wait_is_no_picture_and_no_first_frame_takes_the_next_rung() {
        let (s, rx) = Start::failing_after(None);
        assert!(!s.pictured() && !s.given());
        // Before the wait ends: a refusal at the start.
        s.no_first_frame("no first picture");
        assert_eq!(*rx.borrow(), Begun::Refused("no first picture".into()));

        let (s, rx) = Start::failing_after(None);
        s.stop_waiting();
        assert_eq!(*rx.borrow(), Begun::Started);
        assert!(!s.pictured(), "a still screen's start is no picture");
        s.fed();
        assert!(s.given());
        s.no_first_frame("no first picture");
        assert_eq!(*rx.borrow(), Begun::Broke("no first picture".into()));

        let (s, rx) = Start::failing_after(None);
        s.keyframe(9000);
        assert!(s.pictured());
        s.no_first_frame("too late");
        assert_eq!(
            *rx.borrow(),
            Begun::Started,
            "a rung that made its picture is not broken by it"
        );
        let (before, _) = Start::failing_after(None);
        assert!(
            !Start::started(&before).0.pictured(),
            "built again before its first picture: none yet"
        );
        before.keyframe(9000);
        assert!(
            Start::started(&before).0.pictured(),
            "built again after it: it had its picture"
        );
        let (s, _) = Start::failing_after(None);
        s.give();
        assert!(s.given(), "GStreamer's encoder was given a picture");
    }

    #[test]
    fn parameter_sets_are_no_picture() {
        use luch_proto::session::{AV1, AVC, HEVC};
        // H.264: SPS and PPS alone; with an IDR slice; a P slice.
        let sps_pps = [0, 0, 0, 1, 0x67, 0x42, 0, 0, 0, 1, 0x68, 0xce];
        assert!(!has_picture(AVC, &sps_pps));
        let mut idr = sps_pps.to_vec();
        idr.extend_from_slice(&[0, 0, 1, 0x65, 0x88]);
        assert!(has_picture(AVC, &idr));
        assert!(has_picture(AVC, &[0, 0, 0, 1, 0x41, 0x9a]));
        // HEVC: VPS, SPS, PPS (32, 33, 34) alone; with an IDR_W_RADL (19).
        let params = [
            0, 0, 0, 1, 0x40, 1, 0, 0, 0, 1, 0x42, 1, 0, 0, 0, 1, 0x44, 1,
        ];
        assert!(!has_picture(HEVC, &params));
        let mut key = params.to_vec();
        key.extend_from_slice(&[0, 0, 0, 1, 0x26, 1, 0xaf]);
        assert!(has_picture(HEVC, &key));
        // AV1: a temporal delimiter and a sequence header alone; then a frame OBU (6).
        let seq = [0x12, 0x00, 0x0a, 0x02, 0xaa, 0xbb];
        assert!(!has_picture(AV1, &seq));
        let mut frame = seq.to_vec();
        frame.extend_from_slice(&[0x32, 0x03, 1, 2, 3]);
        assert!(has_picture(AV1, &frame));
        // A frame header (3) with its tile group (4) is a picture too; an OBU without a size runs to the end.
        assert!(has_picture(
            AV1,
            &[0x12, 0x00, 0x1a, 0x01, 0x00, 0x20, 0xff]
        ));
        assert!(!has_picture(AV1, &[0x12, 0x00, 0x08, 0xaa]));
        assert!(!has_picture(AVC, &[]));
    }
}
