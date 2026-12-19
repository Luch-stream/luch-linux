//! The car over USB: the head unit is the USB host and wants the computer as an accessory (AOA), which only a
//! computer whose USB port can be a device does (a USB device controller: the Steam Deck, single-board computers,
//! some laptops with it switched on in their firmware). Making the gadget needs root: linauto's `linauto-usbd`
//! service does it and hands the accessory's endpoints over its socket; luchd takes them from there
//! (docs/car.md).
//!
//! From linauto (https://github.com/masterxq/linauto, crates/linauto-session/src/transport.rs, 0.6.0),
//! GPL-3.0-or-later, its errors as text here.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;

use linauto_ipc::usbd::{self as proto, FromUsbd, ToUsbd};
use tokio::io::unix::AsyncFd;
use tokio::io::{AsyncRead, AsyncWrite, Interest};

pub type Reader = Box<dyn AsyncRead + Unpin + Send>;
pub type Writer = Box<dyn AsyncWrite + Unpin + Send>;

/// linauto-usbd's socket.
pub const SOCKET: &str = proto::SOCKET;

/// The USB device controllers this computer has (`/sys/class/udc`): none means no car by wire here.
pub fn controllers() -> Vec<String> {
    std::fs::read_dir("/sys/class/udc")
        .map(|d| {
            d.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// Connection to the gadget service.
pub struct Usbd {
    fd: AsyncFd<OwnedFd>,
}

impl Usbd {
    pub async fn connect(path: &Path) -> Result<Self, String> {
        let fd = unsafe {
            libc::socket(
                libc::AF_UNIX,
                libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
                0,
            )
        };
        if fd < 0 {
            return Err(format!("socket: {}", std::io::Error::last_os_error()));
        }
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        addr.sun_family = libc::AF_UNIX as _;
        let b = path.as_os_str().as_encoded_bytes();
        if b.len() >= addr.sun_path.len() {
            return Err("socket path too long".into());
        }
        for (d, s) in addr.sun_path.iter_mut().zip(b) {
            *d = *s as _;
        }
        let len = std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t;
        if unsafe { libc::connect(fd.as_raw_fd(), &addr as *const _ as *const _, len) } != 0 {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::EINPROGRESS) && e.raw_os_error() != Some(libc::EAGAIN)
            {
                return Err(format!("connecting to {}: {e}", path.display()));
            }
        }
        // SAFETY: the OwnedFd stays open and unchanged inside the AsyncFd.
        let fd =
            unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE | Interest::WRITABLE) }
                .map_err(|e| format!("registering the socket: {e}"))?;
        fd.writable()
            .await
            .map_err(|e| e.to_string())?
            .clear_ready();
        Ok(Usbd { fd })
    }

    pub fn send(&self, m: &ToUsbd) -> Result<(), String> {
        proto::send(self.fd.get_ref().as_raw_fd(), &m.encode(), &[])
            .map_err(|e| format!("writing to linauto-usbd: {e}"))
    }

    /// Next message; `None` when the service closed the connection.
    pub async fn recv(&self) -> Result<Option<(FromUsbd, Vec<OwnedFd>)>, String> {
        loop {
            let mut g = self.fd.readable().await.map_err(|e| e.to_string())?;
            match g.try_io(|f| proto::recv(f.get_ref().as_raw_fd(), true)) {
                Ok(Ok(None)) => return Ok(None),
                Ok(Ok(Some((d, fds)))) => {
                    let m = FromUsbd::decode(&d).ok_or("invalid message from linauto-usbd")?;
                    return Ok(Some((m, fds)));
                }
                Ok(Err(e)) => return Err(format!("reading from linauto-usbd: {e}")),
                Err(_would_block) => continue,
            }
        }
    }
}

/// Length of one read on the bulk OUT endpoint, as in the Android accessory
/// function.
const OUT_REQUEST_SIZE: usize = 16 * 1024;

/// Byte stream over the bulk endpoints. Two threads move the data between
/// the endpoint files and a socket pair: FunctionFS endpoint files do not
/// support polling. Each frame goes to the car as one transfer.
pub fn usb(ep_in: OwnedFd, ep_out: OwnedFd) -> std::io::Result<(Reader, Writer)> {
    let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
    let mut to_car = ours.try_clone()?;
    let mut from_car = ours;
    let mut ep_out = File::from(ep_out);
    let mut ep_in = File::from(ep_in);
    std::thread::Builder::new()
        .name("usb-out".into())
        .spawn(move || {
            // Each read is one request on the OUT endpoint, and device
            // controllers limit the request length (MTU3: 65532 bytes). The
            // data is a byte stream, so a frame may span several reads.
            let mut buf = vec![0u8; OUT_REQUEST_SIZE];
            loop {
                match ep_out.read(&mut buf) {
                    Ok(0) => continue,
                    Ok(n) => {
                        if from_car.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        eprintln!("[luchd] car: USB endpoint closed: {e}");
                        break;
                    }
                }
            }
            let _ = from_car.shutdown(std::net::Shutdown::Write);
        })?;
    std::thread::Builder::new()
        .name("usb-in".into())
        .spawn(move || {
            let mut buf: Vec<u8> = Vec::with_capacity(64 * 1024);
            let mut chunk = vec![0u8; 64 * 1024];
            'outer: loop {
                let n = match to_car.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                buf.extend_from_slice(&chunk[..n]);
                let mut pos = 0;
                while let Some(size) = linauto_protocol::frame::frame_size(&buf[pos..]) {
                    if buf.len() - pos < size {
                        break;
                    }
                    if let Err(e) = ep_in.write_all(&buf[pos..pos + size]) {
                        eprintln!("[luchd] car: USB endpoint closed: {e}");
                        break 'outer;
                    }
                    pos += size;
                }
                buf.drain(..pos);
            }
            let _ = to_car.shutdown(std::net::Shutdown::Both);
        })?;
    theirs.set_nonblocking(true)?;
    let s = tokio::net::UnixStream::from_std(theirs)?;
    let (r, w) = s.into_split();
    Ok((Box::new(r), Box::new(w)))
}
