//! The screen of a wlroots compositor (phoc, sway, labwc...) copied by luchd itself, for H.264 on the VPU: the
//! portal's stream (xdg-desktop-portal-wlr) asks for one frame after another and gave a PinePhone Pro 35 pictures a
//! second of a screen at 60. Here two copies wait for the screen at all times (zwlr_screencopy_v1 3,
//! copy_with_damage), each into a picture buffer of the VPU's own memory (hantro::export_pictures, linear XRGB, given
//! to the compositor through linux-dmabuf), which the encoder then reads where it is: no copy by the processor, no
//! converter; the VPU turns a screen on its side (the output's transform).
//!
//! The portal's session and its dialog stay as they are (the person said yes to the show); only the frames come this
//! way. Said in the log when it is used; LUCH_WLR_CAPTURE=0 leaves it to the portal's stream. Only with one output
//! (which one the portal's choice meant is not known here) and a compositor that copies into DMA-BUFs.

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_allocators::{prelude::*, DmaBufAllocator, FdMemoryFlags};
use gstreamer_app as gst_app;
use std::os::fd::{AsFd, AsRawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, QueueHandle, WEnum};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

/// DRM_FORMAT_XRGB8888: B,G,R,X bytes, what the VPU takes.
const XRGB8888: u32 = 0x3432_5258;
/// Picture buffers: two waiting for the screen, one in the encoder.
const BUFFERS: u32 = 3;
const IN_FLIGHT: usize = 2;
/// A still screen's last picture again this often: a receiver that lost a packet and asked for an IDR gets one.
const KEEPALIVE: Duration = Duration::from_millis(100);
/// The start of the error a capture that could not begin ends its pipeline with: mirror.rs builds it again with the
/// portal's stream.
pub const FAILED: &str = "the wlroots capture failed";

/// Set when a capture failed here: the portal's stream from then on.
static BROKEN: AtomicBool = AtomicBool::new(false);

/// Whether the VPU's show copies the screen itself: a wlroots compositor with screencopy 3 and linux-dmabuf, one
/// output, not turned off (LUCH_WLR_CAPTURE=0) and not failed before.
pub fn usable() -> bool {
    static FOUND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if std::env::var("LUCH_WLR_CAPTURE").is_ok_and(|v| v == "0") || BROKEN.load(Ordering::Relaxed) {
        return false;
    }
    *FOUND.get_or_init(|| {
        let Some((globals, _, _)) = connect() else {
            return false;
        };
        let list = globals.contents().clone_list();
        let has = |name: &str, v: u32| list.iter().any(|g| g.interface == name && g.version >= v);
        let outputs = list.iter().filter(|g| g.interface == "wl_output").count();
        has("zwlr_screencopy_manager_v1", 3) && has("zwp_linux_dmabuf_v1", 3) && outputs == 1
    })
}

/// The screen as the compositor has it: the panel's own size (its current mode, not turned) and how far its picture
/// is turned clockwise to stand upright (the output's transform; 0, 90, 180 or 270).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Screen {
    pub width: u32,
    pub height: u32,
    pub turn: u32,
}

impl Screen {
    /// Its size the way it stands now, "WxH".
    pub fn standing(&self) -> (u32, u32) {
        if self.turn % 180 == 90 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }
}

/// What the VPU is told to turn by (its `rotation`) for a screen turned `turn`: 90 and 270 (on its side, a landscape
/// picture), 0 for 0 and 180 (a portrait picture: the panel as it is, upside down or not).
pub fn encoder_turn(turn: u32) -> i32 {
    if turn % 180 == 90 {
        turn as i32
    } else {
        0
    }
}

/// Whether a screen turned `a` and one turned `b` are pictures of the same shape (both portrait or both landscape).
pub fn same_shape(a: u32, b: u32) -> bool {
    a % 180 == b % 180
}

/// The clockwise turn that stands an output's picture upright; None for a mirrored one.
fn turn_of(t: Option<wl_output::Transform>) -> Option<u32> {
    match t {
        Some(wl_output::Transform::Normal) | None => Some(0),
        Some(wl_output::Transform::_90) => Some(90),
        Some(wl_output::Transform::_180) => Some(180),
        Some(wl_output::Transform::_270) => Some(270),
        Some(_) => None,
    }
}

/// The one output's mode and transform, asked of the compositor now; None with more than one output (which one
/// the portal's choice meant is not known here) or none.
pub fn screen() -> Option<Screen> {
    let (globals, mut queue, _conn) = connect()?;
    let outputs = globals
        .contents()
        .clone_list()
        .iter()
        .filter(|g| g.interface == "wl_output")
        .count();
    if outputs != 1 {
        return None;
    }
    let qh = queue.handle();
    let _output = globals
        .bind::<wl_output::WlOutput, _, _>(&qh, 1..=4, ())
        .ok()?;
    let mut s = Cap::default();
    queue.roundtrip(&mut s).ok()?;
    let (width, height) = s.mode?;
    Some(Screen {
        width,
        height,
        turn: turn_of(s.transform)?,
    })
}

/// The bus message wlrcopy posts when the screen turned mid-show: its structure's name, with `turn` (clockwise, as
/// Screen::turn), `width` and `height` (as it stands).
pub const TURNED: &str = "luch-screen-turned";

fn connect() -> Option<(
    wayland_client::globals::GlobalList,
    EventQueue<Cap>,
    Connection,
)> {
    let display = std::path::PathBuf::from(std::env::var_os("WAYLAND_DISPLAY")?);
    let socket = if display.is_absolute() {
        display
    } else {
        std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join(display)
    };
    let conn =
        Connection::from_socket(std::os::unix::net::UnixStream::connect(socket).ok()?).ok()?;
    let (globals, queue) = registry_queue_init::<Cap>(&conn).ok()?;
    Some((globals, queue, conn))
}

/// What a frame said.
#[derive(Clone, Copy, Debug)]
enum Ev {
    Dmabuf(u32, u32, u32),
    BufferDone,
    Flags(u32),
    Ready,
    Failed,
}

#[derive(Default)]
struct Cap {
    transform: Option<wl_output::Transform>,
    /// The output's current mode: the panel's own size, not turned.
    mode: Option<(u32, u32)>,
    events: Vec<(usize, Ev)>,
    buffer_failed: bool,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Cap {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_output::WlOutput, ()> for Cap {
    fn event(
        s: &mut Self,
        _: &wl_output::WlOutput,
        e: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            wl_output::Event::Geometry {
                transform: WEnum::Value(t),
                ..
            } => s.transform = Some(t),
            wl_output::Event::Mode {
                flags: WEnum::Value(f),
                width,
                height,
                ..
            } if f.contains(wl_output::Mode::Current) => {
                s.mode = Some((width as u32, height as u32))
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, usize> for Cap {
    fn event(
        s: &mut Self,
        _: &ZwlrScreencopyFrameV1,
        e: zwlr_screencopy_frame_v1::Event,
        slot: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_screencopy_frame_v1::Event as E;
        let ev = match e {
            E::LinuxDmabuf {
                format,
                width,
                height,
            } => Ev::Dmabuf(format, width, height),
            E::BufferDone => Ev::BufferDone,
            E::Flags { flags } => Ev::Flags(match flags {
                WEnum::Value(f) => f.bits(),
                WEnum::Unknown(u) => u,
            }),
            E::Ready { .. } => Ev::Ready,
            E::Failed => Ev::Failed,
            _ => return,
        };
        s.events.push((*slot, ev));
    }
}

impl Dispatch<ZwpLinuxBufferParamsV1, ()> for Cap {
    fn event(
        s: &mut Self,
        _: &ZwpLinuxBufferParamsV1,
        e: zwp_linux_buffer_params_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_linux_buffer_params_v1::Event::Failed = e {
            s.buffer_failed = true;
        }
    }
}

delegate_noop!(Cap: ignore ZwlrScreencopyManagerV1);
delegate_noop!(Cap: ignore ZwpLinuxDmabufV1);
delegate_noop!(Cap: ignore wl_buffer::WlBuffer);

/// The queue's events, waiting at most `ms` for more.
fn pump(
    conn: &Connection,
    queue: &mut EventQueue<Cap>,
    s: &mut Cap,
    ms: i32,
) -> Result<(), String> {
    queue.dispatch_pending(s).map_err(|e| e.to_string())?;
    conn.flush().map_err(|e| e.to_string())?;
    if let Some(guard) = queue.prepare_read() {
        let mut pfd = libc::pollfd {
            fd: guard.connection_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one pollfd.
        if unsafe { libc::poll(&mut pfd, 1, ms) } > 0 {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(e))
                    if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.to_string()),
            }
        }
    }
    queue.dispatch_pending(s).map_err(|e| e.to_string())?;
    Ok(())
}

/// Frees its picture buffer when GStreamer lets go of the picture (the encoder has read it).
struct Release(Arc<AtomicBool>);

impl AsMut<[u8]> for Release {
    fn as_mut(&mut self) -> &mut [u8] {
        &mut []
    }
}

impl Drop for Release {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Copies the screen into `p`'s appsrc (named `source`) until the pipeline goes; the encoder `venc` told the turn.
/// A capture that cannot begin ends the pipeline with FAILED.
pub fn start(p: &gst::Pipeline, source: &str) {
    let Some(src) = p
        .by_name(source)
        .and_then(|e| e.downcast::<gst_app::AppSrc>().ok())
    else {
        return;
    };
    let venc = p.by_name("venc");
    let weak = p.downgrade();
    eprintln!(
        "[luchd] the screen is copied by the compositor's wlroots screencopy into the VPU's buffers, not taken from \
         the portal's stream (LUCH_WLR_CAPTURE=0 turns this off)"
    );
    std::thread::spawn(move || {
        if let Err(e) = run(&src, venc.as_ref(), &weak) {
            if weak.upgrade().is_some() {
                BROKEN.store(true, Ordering::Relaxed);
                eprintln!("[luchd] {FAILED}: {e}");
                gst::element_error!(src, gst::StreamError::Failed, ["{}: {}", FAILED, e]);
            }
        }
    });
}

fn run(
    src: &gst_app::AppSrc,
    venc: Option<&gst::Element>,
    weak: &gst::glib::WeakRef<gst::Pipeline>,
) -> Result<(), String> {
    let (globals, mut queue, conn) = connect().ok_or("no Wayland compositor")?;
    let qh = queue.handle();
    let manager = globals
        .bind::<ZwlrScreencopyManagerV1, _, _>(&qh, 3..=3, ())
        .map_err(|e| format!("no screencopy 3: {e}"))?;
    let dmabuf = globals
        .bind::<ZwpLinuxDmabufV1, _, _>(&qh, 3..=4, ())
        .map_err(|e| format!("no linux-dmabuf: {e}"))?;
    let output = globals
        .bind::<wl_output::WlOutput, _, _>(&qh, 1..=4, ())
        .map_err(|e| format!("no output: {e}"))?;
    let mut s = Cap::default();

    // The screen's size and format, from a first frame's offer.
    let probe = manager.capture_output(0, &output, &qh, usize::MAX);
    let until = Instant::now() + Duration::from_secs(3);
    let mut offer = None;
    loop {
        pump(&conn, &mut queue, &mut s, 50)?;
        for (_, e) in s.events.drain(..) {
            match e {
                Ev::Dmabuf(f, w, h) => offer = Some((f, w, h)),
                Ev::BufferDone => {}
                Ev::Failed => return Err("the compositor failed the first frame".into()),
                _ => {}
            }
        }
        if offer.is_some() || Instant::now() > until {
            break;
        }
    }
    probe.destroy();
    let (format, w, h) = offer.ok_or("the compositor copies into no DMA-BUF")?;
    if format != XRGB8888 {
        return Err(format!("the compositor copies into {format:#x}, not XRGB"));
    }
    let mut turn = turn_of(s.transform).ok_or("the output is mirrored")?;
    // The encoder stands the picture upright as it reads it: on its side (90, 270) turned into a landscape picture;
    // upright or upside down (0, 180) the panel as it is, a portrait picture.
    if let Some(v) = venc {
        v.set_property("rotation", encoder_turn(turn));
    }
    let turned = |turn: u32| {
        let (sw, sh) = Screen {
            width: w,
            height: h,
            turn,
        }
        .standing();
        let msg = gst::Structure::builder(TURNED)
            .field("turn", turn as i32)
            .field("width", sw as i32)
            .field("height", sh as i32)
            .build();
        let _ = src.post_message(gst::message::Application::builder(msg).src(src).build());
    };

    // The VPU's picture buffers, each the compositor's wl_buffer too.
    let node = crate::hantro::device().ok_or("no VPU")?;
    let pics = crate::hantro::export_pictures(&node, w, h, BUFFERS).map_err(|e| e.to_string())?;
    let buffers: Vec<wl_buffer::WlBuffer> = pics
        .fds
        .iter()
        .map(|fd| {
            let params = dmabuf.create_params(&qh, ());
            params.add(fd.as_fd(), 0, 0, pics.stride, 0, 0);
            let b = params.create_immed(
                w as i32,
                h as i32,
                XRGB8888,
                zwp_linux_buffer_params_v1::Flags::empty(),
                &qh,
                (),
            );
            params.destroy();
            b
        })
        .collect();
    pump(&conn, &mut queue, &mut s, 0)?;
    let busy: Vec<Arc<AtomicBool>> = (0..buffers.len())
        .map(|_| Arc::new(AtomicBool::new(false)))
        .collect();
    src.set_caps(Some(
        &gst::Caps::builder("video/x-raw")
            .features(["memory:DMABuf"])
            .field("format", "DMA_DRM")
            .field("drm-format", "XR24")
            .field("width", w as i32)
            .field("height", h as i32)
            .field("framerate", gst::Fraction::new(0, 1))
            .build(),
    ));
    let allocator = DmaBufAllocator::new();

    // Frames waiting for the screen: (buffer, frame, copy asked).
    let mut waiting: Vec<(usize, ZwlrScreencopyFrameV1, bool)> = Vec::new();
    let mut first = true;
    let mut pictures = 0u64;
    let mut failures = 0u32;
    let mut played = false;
    let mut resized = false;
    // The last picture's buffer, kept for the keepalive, and when it went.
    let mut last: Option<usize> = None;
    let mut sent = Instant::now();
    let push = |i: usize| -> Result<bool, String> {
        // SAFETY: the fd stays open (DONT_CLOSE; `pics` outlives every picture GStreamer holds, see the end), and the
        // buffer is not given to the compositor again until Release says the encoder is done with it.
        let mem = unsafe {
            allocator.alloc_fd(
                pics.fds[i].as_raw_fd(),
                pics.size as usize,
                FdMemoryFlags::DONT_CLOSE,
            )
        }
        .map_err(|e| e.to_string())?;
        let mut buf = gst::Buffer::new();
        {
            let b = buf.get_mut().unwrap();
            b.append_memory(mem);
            let release = gst::Buffer::from_mut_slice(Release(busy[i].clone()));
            gst::ParentBufferMeta::add(b, &release);
        }
        Ok(src.push_buffer(buf).is_ok())
    };
    loop {
        let Some(p) = weak.upgrade() else {
            break;
        };
        let state = p.current_state();
        drop(p);
        if state >= gst::State::Paused {
            played = true;
        } else if played {
            break;
        } else {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        if s.buffer_failed {
            return Err("the compositor took none of the VPU's buffers".into());
        }
        while waiting.len() < IN_FLIGHT {
            let Some(i) = (0..buffers.len()).find(|&i| {
                !busy[i].load(Ordering::Acquire)
                    && last != Some(i)
                    && !waiting.iter().any(|(b, _, _)| *b == i)
            }) else {
                break;
            };
            busy[i].store(true, Ordering::Release);
            waiting.push((i, manager.capture_output(0, &output, &qh, i), false));
        }
        if let Some(l) =
            last.filter(|&l| sent.elapsed() >= KEEPALIVE && !busy[l].load(Ordering::Acquire))
        {
            busy[l].store(true, Ordering::Release);
            sent = Instant::now();
            if !push(l)? {
                break;
            }
        }
        pump(&conn, &mut queue, &mut s, 4)?;
        // The screen turned (the output's transform; the buffers keep the panel's size). Into the other shape
        // (portrait and landscape): said on the bus, where the show starts again at the new size. Within the same
        // shape (90 and 270): the VPU turns the other way, from a new IDR, at the same size.
        match turn_of(s.transform) {
            Some(t) if t != turn => {
                if same_shape(t, turn) {
                    if let Some(v) =
                        venc.filter(|v| v.property::<i32>("rotation") != encoder_turn(t))
                    {
                        eprintln!("[luchd] wlroots capture: the screen turned {turn} -> {t}, the VPU turns it by {}", encoder_turn(t));
                        v.set_property("rotation", encoder_turn(t));
                    }
                } else {
                    turned(t);
                }
                turn = t;
            }
            _ => {}
        }
        for (i, e) in std::mem::take(&mut s.events) {
            let Some(at) = waiting.iter().position(|(b, _, _)| *b == i) else {
                continue;
            };
            match e {
                Ev::BufferDone if !waiting[at].2 => {
                    // The first picture at once (a still screen has none to wait for), then each change.
                    if first {
                        waiting[at].1.copy(&buffers[i]);
                        first = false;
                    } else {
                        waiting[at].1.copy_with_damage(&buffers[i]);
                    }
                    waiting[at].2 = true;
                }
                Ev::Dmabuf(_, nw, nh) if (nw, nh) != (w, h) && !resized => {
                    resized = true;
                    eprintln!(
                        "[luchd] wlroots capture: the compositor now copies {nw}x{nh}, not {w}x{h}"
                    );
                }
                Ev::Flags(f) if f & 1 != 0 => {
                    return Err("the compositor copies upside down".into())
                }
                Ev::Ready => {
                    let (_, frame, _) = waiting.remove(at);
                    frame.destroy();
                    failures = 0;
                    pictures += 1;
                    last = Some(i);
                    sent = Instant::now();
                    if !push(i)? {
                        break;
                    }
                }
                Ev::Failed => {
                    let (_, frame, _) = waiting.remove(at);
                    frame.destroy();
                    busy[i].store(false, Ordering::Release);
                    failures += 1;
                    if failures > 30 {
                        return Err("the compositor failed 30 frames in a row".into());
                    }
                }
                _ => {}
            }
        }
    }
    for (i, frame, _) in waiting {
        frame.destroy();
        busy[i].store(false, Ordering::Release);
    }
    // Not dropped before GStreamer has let go of every picture (the fds must outlive them).
    let until = Instant::now() + Duration::from_secs(2);
    while busy.iter().any(|b| b.load(Ordering::Acquire)) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    for b in buffers {
        b.destroy();
    }
    let _ = conn.flush();
    eprintln!("[luchd] wlroots capture: {pictures} pictures");
    if busy.iter().any(|b| b.load(Ordering::Acquire)) {
        // A picture still held somewhere: its fd stays open rather than closed under it.
        std::mem::forget(pics);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_vpu_stands_a_screen_on_its_side_and_keeps_a_portrait_one() {
        // on its side: turned into a landscape picture, either way
        assert_eq!((encoder_turn(90), encoder_turn(270)), (90, 270));
        // upright or upside down: the panel as it is, a portrait picture
        assert_eq!((encoder_turn(0), encoder_turn(180)), (0, 0));
        assert!(same_shape(0, 180) && same_shape(90, 270));
        assert!(!same_shape(0, 90) && !same_shape(180, 270));
        let panel = Screen {
            width: 720,
            height: 1440,
            turn: 270,
        };
        assert_eq!(panel.standing(), (1440, 720));
        assert_eq!(Screen { turn: 180, ..panel }.standing(), (720, 1440));
        assert_eq!(turn_of(Some(wl_output::Transform::_270)), Some(270));
        assert_eq!(turn_of(Some(wl_output::Transform::Flipped)), None);
    }
}
