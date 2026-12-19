//! Messages between the USB gadget service (`linauto-usbd`) and a session.
//!
//! The service listens on a Unix seqpacket socket. One packet is one
//! message: `u8 type | payload`. Strings are UTF-8, each followed by a NUL
//! byte. The endpoint files of the accessory function travel with the
//! `Attached` message as `SCM_RIGHTS` ancillary data: first the bulk IN
//! endpoint (phone to car), then the bulk OUT endpoint (car to phone).

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

/// Default socket path of the service.
pub const SOCKET: &str = "/run/linauto/usbd.sock";

/// Largest message in bytes.
pub const MAX_MESSAGE: usize = 4096;

/// Identification strings the car sent before switching to accessory mode.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CarStrings {
    pub manufacturer: String,
    pub model: String,
    pub description: String,
    pub version: String,
    pub uri: String,
    pub serial: String,
}

impl CarStrings {
    pub fn get(&self, index: u16) -> Option<&str> {
        Some(match index {
            0 => &self.manufacturer,
            1 => &self.model,
            2 => &self.description,
            3 => &self.version,
            4 => &self.uri,
            5 => &self.serial,
            _ => return None,
        })
    }

    pub fn set(&mut self, index: u16, value: String) -> bool {
        let slot = match index {
            0 => &mut self.manufacturer,
            1 => &mut self.model,
            2 => &mut self.description,
            3 => &mut self.version,
            4 => &mut self.uri,
            5 => &mut self.serial,
            _ => return false,
        };
        *slot = value;
        true
    }
}

/// Session to service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToUsbd {
    /// The session accepts a car now (`true`) or not (`false`). Without a
    /// ready session the service does not answer accessory requests.
    Ready(bool),
    /// Switch to accessory mode without waiting for the car to ask
    /// (for cars that expect the accessory device right away).
    Accessory,
    /// The session with the car ended; the service returns to the normal
    /// gadget. Sent once for every `Attached`, in order.
    Ended,
}

/// Service to session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromUsbd {
    /// The car opened the accessory interface. Carries the endpoint files.
    Attached(CarStrings),
    /// The car left accessory mode (unplugged, reset or switched off).
    Detached,
    /// The service refused the connection.
    Denied(String),
}

const T_READY: u8 = 1;
const T_ACCESSORY: u8 = 2;
const T_ENDED: u8 = 3;
const T_ATTACHED: u8 = 0x81;
const T_DETACHED: u8 = 0x82;
const T_DENIED: u8 = 0x83;

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend(s.bytes().filter(|&b| b != 0));
    out.push(0);
}

fn strings(mut p: &[u8], n: usize) -> Option<Vec<String>> {
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        let e = p.iter().position(|&b| b == 0)?;
        v.push(String::from_utf8_lossy(&p[..e]).into_owned());
        p = &p[e + 1..];
    }
    p.is_empty().then_some(v)
}

impl ToUsbd {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            ToUsbd::Ready(r) => vec![T_READY, *r as u8],
            ToUsbd::Accessory => vec![T_ACCESSORY],
            ToUsbd::Ended => vec![T_ENDED],
        }
    }

    pub fn decode(p: &[u8]) -> Option<Self> {
        match p {
            [T_READY, r] if *r <= 1 => Some(ToUsbd::Ready(*r == 1)),
            [T_ACCESSORY] => Some(ToUsbd::Accessory),
            [T_ENDED] => Some(ToUsbd::Ended),
            _ => None,
        }
    }
}

impl FromUsbd {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            FromUsbd::Attached(c) => {
                out.push(T_ATTACHED);
                for s in [
                    &c.manufacturer,
                    &c.model,
                    &c.description,
                    &c.version,
                    &c.uri,
                    &c.serial,
                ] {
                    put_str(&mut out, s);
                }
            }
            FromUsbd::Detached => out.push(T_DETACHED),
            FromUsbd::Denied(r) => {
                out.push(T_DENIED);
                put_str(&mut out, r);
            }
        }
        out
    }

    pub fn decode(p: &[u8]) -> Option<Self> {
        let (&t, rest) = p.split_first()?;
        match t {
            T_ATTACHED => {
                let s = strings(rest, 6)?;
                let mut c = CarStrings::default();
                for (i, v) in s.into_iter().enumerate() {
                    c.set(i as u16, v);
                }
                Some(FromUsbd::Attached(c))
            }
            T_DETACHED if rest.is_empty() => Some(FromUsbd::Detached),
            T_DENIED => Some(FromUsbd::Denied(strings(rest, 1)?.remove(0))),
            _ => None,
        }
    }
}

/// Sends one packet with optional file descriptors.
pub fn send(sock: RawFd, data: &[u8], fds: &[RawFd]) -> io::Result<()> {
    let mut iov = libc::iovec {
        iov_base: data.as_ptr() as *mut _,
        iov_len: data.len(),
    };
    let space = unsafe { libc::CMSG_SPACE(std::mem::size_of_val(fds) as u32) } as usize;
    let mut cbuf = vec![0u64; space.div_ceil(8).max(1)];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    if !fds.is_empty() {
        msg.msg_control = cbuf.as_mut_ptr() as *mut _;
        msg.msg_controllen = space as _;
        unsafe {
            let c = libc::CMSG_FIRSTHDR(&msg);
            (*c).cmsg_level = libc::SOL_SOCKET;
            (*c).cmsg_type = libc::SCM_RIGHTS;
            (*c).cmsg_len = libc::CMSG_LEN(std::mem::size_of_val(fds) as u32) as _;
            std::ptr::copy_nonoverlapping(
                fds.as_ptr(),
                libc::CMSG_DATA(c) as *mut RawFd,
                fds.len(),
            );
        }
    }
    let n = unsafe { libc::sendmsg(sock, &msg, libc::MSG_NOSIGNAL) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Receives one packet and the file descriptors that came with it.
/// Returns `Ok(None)` when the peer closed the socket.
pub fn recv(sock: RawFd, nonblocking: bool) -> io::Result<Option<(Vec<u8>, Vec<OwnedFd>)>> {
    let mut data = vec![0u8; MAX_MESSAGE];
    let mut iov = libc::iovec {
        iov_base: data.as_mut_ptr() as *mut _,
        iov_len: data.len(),
    };
    let space = unsafe { libc::CMSG_SPACE((4 * std::mem::size_of::<RawFd>()) as u32) } as usize;
    let mut cbuf = vec![0u64; space.div_ceil(8)];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cbuf.as_mut_ptr() as *mut _;
    msg.msg_controllen = space as _;
    let flags = libc::MSG_CMSG_CLOEXEC | if nonblocking { libc::MSG_DONTWAIT } else { 0 };
    let n = unsafe { libc::recvmsg(sock, &mut msg, flags) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut fds = Vec::new();
    unsafe {
        let mut c = libc::CMSG_FIRSTHDR(&msg);
        while !c.is_null() {
            if (*c).cmsg_level == libc::SOL_SOCKET && (*c).cmsg_type == libc::SCM_RIGHTS {
                let len = (*c).cmsg_len as usize - libc::CMSG_LEN(0) as usize;
                let p = libc::CMSG_DATA(c) as *const RawFd;
                for i in 0..len / std::mem::size_of::<RawFd>() {
                    fds.push(OwnedFd::from_raw_fd(std::ptr::read_unaligned(p.add(i))));
                }
            }
            c = libc::CMSG_NXTHDR(&msg, c);
        }
    }
    if n == 0 && fds.is_empty() {
        return Ok(None);
    }
    if msg.msg_flags & libc::MSG_TRUNC != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message truncated",
        ));
    }
    data.truncate(n as usize);
    Ok(Some((data, fds)))
}

/// User and process id of the peer of a connected Unix socket.
pub fn peer_credentials(sock: &impl AsRawFd) -> io::Result<(u32, i32)> {
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let r = unsafe {
        libc::getsockopt(
            sock.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut _ as *mut _,
            &mut len,
        )
    };
    if r < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((cred.uid, cred.pid))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Seek, Write};
    use std::os::fd::IntoRawFd;

    #[test]
    fn messages_round_trip() {
        for m in [
            ToUsbd::Ready(true),
            ToUsbd::Ready(false),
            ToUsbd::Accessory,
            ToUsbd::Ended,
        ] {
            assert_eq!(ToUsbd::decode(&m.encode()), Some(m));
        }
        let c = CarStrings {
            manufacturer: "Maker".into(),
            model: "Unit".into(),
            description: "".into(),
            version: "1.0".into(),
            uri: "u".into(),
            serial: "s".into(),
        };
        for m in [
            FromUsbd::Attached(c),
            FromUsbd::Detached,
            FromUsbd::Denied("no".into()),
        ] {
            assert_eq!(FromUsbd::decode(&m.encode()), Some(m));
        }
        assert_eq!(FromUsbd::decode(&[T_ATTACHED, b'a', 0]), None);
        assert_eq!(ToUsbd::decode(&[T_READY, 2]), None);
    }

    #[test]
    fn descriptors_travel() {
        let mut pair = [0; 2];
        assert_eq!(
            unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET, 0, pair.as_mut_ptr()) },
            0
        );
        let path = std::env::temp_dir().join(format!("linauto-usbd-test-{}", std::process::id()));
        let mut f = std::fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        f.write_all(b"endpoint").unwrap();
        send(
            pair[0],
            &FromUsbd::Detached.encode(),
            &[f.as_raw_fd(), f.as_raw_fd()],
        )
        .unwrap();
        let (d, fds) = recv(pair[1], false).unwrap().unwrap();
        assert_eq!(FromUsbd::decode(&d), Some(FromUsbd::Detached));
        assert_eq!(fds.len(), 2);
        let mut g =
            unsafe { std::fs::File::from_raw_fd(fds.into_iter().next().unwrap().into_raw_fd()) };
        g.rewind().unwrap();
        let mut s = String::new();
        g.read_to_string(&mut s).unwrap();
        assert_eq!(s, "endpoint");
        unsafe {
            libc::close(pair[0]);
        }
        assert!(recv(pair[1], false).unwrap().is_none());
        unsafe {
            libc::close(pair[1]);
        }
    }
}
