//! One capture of the screen of our own on a wlroots compositor (wlr-screencopy), thrown away: a still screen's
//! first picture. xdg-desktop-portal-wlr sends a picture only when the screen changes, and a phone's clock ticking
//! did not count on Phosh: a show waited 11 to 77 s for it. Another client's capture (grim's) made the portal's come
//! within a second, so the show asks for one itself while it has none (mirror.rs, nudge_until_picture).

use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::time::{Duration, Instant};

use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

/// How long the compositor has to hand the picture over.
const WAIT: Duration = Duration::from_secs(2);

#[derive(Default)]
struct State {
    /// The shm buffer the compositor asks for: format, width, height, stride.
    shm: Option<(wl_shm::Format, u32, u32, u32)>,
    /// All the buffer kinds told (version 3; before it, the shm one is the last).
    told: bool,
    done: Option<bool>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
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

impl Dispatch<ZwlrScreencopyFrameV1, ()> for State {
    fn event(
        s: &mut Self,
        frame: &ZwlrScreencopyFrameV1,
        e: zwlr_screencopy_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_screencopy_frame_v1::Event;
        match e {
            Event::Buffer {
                format: WEnum::Value(f),
                width,
                height,
                stride,
            } => {
                s.shm = Some((f, width, height, stride));
                s.told |= wayland_client::Proxy::version(frame) < 3;
            }
            Event::BufferDone => s.told = true,
            Event::Ready { .. } => s.done = Some(true),
            Event::Failed => s.done = Some(false),
            _ => {}
        }
    }
}

delegate_noop!(State: ignore wl_output::WlOutput);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ZwlrScreencopyManagerV1);

/// The session's Wayland socket: WAYLAND_DISPLAY, under XDG_RUNTIME_DIR unless it is a path.
fn socket() -> Option<std::path::PathBuf> {
    let display = std::path::PathBuf::from(std::env::var_os("WAYLAND_DISPLAY")?);
    if display.is_absolute() {
        return Some(display);
    }
    Some(std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join(display))
}

/// One capture of the first output, thrown away. Ok(false): no Wayland compositor here, or one without
/// wlr-screencopy (GNOME, KDE): nothing to ask.
pub fn nudge() -> Result<bool, String> {
    socket().map_or(Ok(false), |s| nudge_at(&s))
}

fn nudge_at(socket: &std::path::Path) -> Result<bool, String> {
    let Some(conn) = std::os::unix::net::UnixStream::connect(socket)
        .ok()
        .and_then(|s| Connection::from_socket(s).ok())
    else {
        return Ok(false);
    };
    let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| e.to_string())?;
    let qh = queue.handle();
    let Ok(manager) = globals.bind::<ZwlrScreencopyManagerV1, _, _>(&qh, 1..=3, ()) else {
        return Ok(false);
    };
    let output = globals
        .bind::<wl_output::WlOutput, _, _>(&qh, 1..=4, ())
        .map_err(|e| format!("no output: {e}"))?;
    let shm = globals
        .bind::<wl_shm::WlShm, _, _>(&qh, 1..=1, ())
        .map_err(|e| format!("no wl_shm: {e}"))?;
    let frame = manager.capture_output(0, &output, &qh, ());
    let mut s = State::default();
    let until = Instant::now() + WAIT;
    let mut copied = None;
    while s.done.is_none() {
        if copied.is_none() && s.told {
            let (format, w, h, stride) = s.shm.ok_or("no shm buffer offered")?;
            let size = stride as usize * h as usize;
            let fd = memfd(size)?;
            let pool = shm.create_pool(fd.as_fd(), size as i32, &qh, ());
            let buffer = pool.create_buffer(0, w as i32, h as i32, stride as i32, format, &qh, ());
            frame.copy(&buffer);
            copied = Some((fd, pool, buffer));
        }
        dispatch_for(&conn, &mut queue, &mut s, until)?;
    }
    frame.destroy();
    if let Some((_, pool, buffer)) = copied {
        buffer.destroy();
        pool.destroy();
    }
    let _ = conn.flush();
    s.done
        .filter(|ok| *ok)
        .map(|_| true)
        .ok_or_else(|| "the compositor failed the capture".into())
}

/// The queue's events, waiting for them until `until`.
fn dispatch_for(
    conn: &Connection,
    queue: &mut wayland_client::EventQueue<State>,
    s: &mut State,
    until: Instant,
) -> Result<(), String> {
    queue.dispatch_pending(s).map_err(|e| e.to_string())?;
    if s.done.is_some() {
        return Ok(());
    }
    conn.flush().map_err(|e| e.to_string())?;
    let Some(guard) = queue.prepare_read() else {
        return Ok(());
    };
    let left = until.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err("the compositor gave no picture in 2 s".into());
    }
    let mut pfd = libc::pollfd {
        fd: std::os::fd::AsRawFd::as_raw_fd(&guard.connection_fd()),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one pollfd, alive for the call.
    let n = unsafe { libc::poll(&mut pfd, 1, left.as_millis() as i32) };
    if n > 0 {
        guard.read().map_err(|e| e.to_string())?;
    }
    queue.dispatch_pending(s).map_err(|e| e.to_string())?;
    Ok(())
}

/// Anonymous shared memory of `size` bytes.
fn memfd(size: usize) -> Result<OwnedFd, String> {
    // SAFETY: a fresh descriptor, owned at once; the name is a C string.
    let fd = unsafe { libc::memfd_create(c"luch-nudge".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: the descriptor is ours and open.
    if unsafe { libc::ftruncate(std::os::fd::AsRawFd::as_raw_fd(&fd), size as libc::off_t) } < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(fd)
}

#[cfg(test)]
mod tests {
    #[test]
    fn without_a_compositor_there_is_nothing_to_ask() {
        let none = std::env::temp_dir().join(format!("luchd-no-wayland-{}", std::process::id()));
        let t = std::time::Instant::now();
        assert_eq!(super::nudge_at(&none), Ok(false));
        assert!(t.elapsed() < std::time::Duration::from_secs(1));
    }
}
