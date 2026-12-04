//! Safe wrapper over enc.c: DMA-BUF NV12 -> h264_vaapi or av1_vaapi with Sunshine-style low-latency settings.

use std::ffi::{c_char, c_int, CStr, CString};
use std::os::fd::RawFd;

#[repr(C)]
struct Raw {
    _p: [u8; 0],
}

extern "C" {
    fn luch_enc_open(
        node: *const c_char,
        codec: *const c_char,
        w: c_int,
        h: c_int,
        fps: c_int,
        kbps: c_int,
        profile: *const c_char,
        err: *mut c_char,
        n: usize,
    ) -> *mut Raw;
    fn luch_enc_encode(
        e: *mut Raw,
        fd: c_int,
        modifier: u64,
        off0: u32,
        pitch0: u32,
        off1: u32,
        pitch1: u32,
        pts_us: i64,
        force_idr: c_int,
        out: *mut *const u8,
        is_key: *mut c_int,
        err: *mut c_char,
        n: usize,
    ) -> c_int;
    fn luch_enc_close(e: *mut Raw);
    fn luch_display_render(out: *mut c_char, n: usize) -> c_int;
}

use luch_proto::session::{AV1, HEVC};

/// The FFmpeg VA-API encoder of a codec (a MIME type of PROTOCOL.md: `video/av01`, `video/hevc`, `video/avc`).
pub fn ffmpeg_name(mime: &str) -> &'static str {
    match mime {
        AV1 => "av1_vaapi",
        HEVC => "hevc_vaapi",
        _ => "h264_vaapi",
    }
}

/// The render node of the GPU that shows the screen (the one luch-kms encodes on): `LUCH_KMS_RENDER`, else the card
/// with a plane on, else None.
pub fn display_render_node() -> Option<String> {
    if let Some(n) = std::env::var("LUCH_KMS_RENDER")
        .ok()
        .filter(|n| !n.is_empty())
    {
        return Some(n);
    }
    let mut out = [0 as c_char; 64];
    // SAFETY: the buffer is valid for its length; the C side NUL-terminates it with snprintf.
    (unsafe { luch_display_render(out.as_mut_ptr(), out.len()) } == 1).then(|| msg(&out))
}

/// Which of `mimes` the GPU at `node` encodes, found by opening each encoder once at 1920x1080 with the session's
/// settings: FFmpeg (built with it?), libva and the driver (an entrypoint for the profile?) all have their say, as
/// they will for the session. Remembered for the life of the process; a failure is said once in the log.
pub fn encoders(node: &str, mimes: &[&'static str]) -> Vec<&'static str> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static SEEN: OnceLock<Mutex<HashMap<(String, &'static str), bool>>> = OnceLock::new();
    let seen = SEEN.get_or_init(Default::default);
    mimes
        .iter()
        .copied()
        .filter(|m| {
            let key = (node.to_string(), *m);
            if let Some(ok) = seen.lock().unwrap().get(&key) {
                return *ok;
            }
            let r = Encoder::open(node, ffmpeg_name(m), 1920, 1080, 60, 20_000, None);
            if let Err(e) = &r {
                eprintln!("[luchd] {node}: no {} ({e})", ffmpeg_name(m));
            }
            seen.lock().unwrap().insert(key, r.is_ok());
            r.is_ok()
        })
        .collect()
}

/// One NV12 DMA-BUF frame: a single fd holding both planes.
pub struct Nv12Dmabuf {
    pub fd: RawFd,
    pub modifier: u64,
    pub offsets: [u32; 2],
    pub pitches: [u32; 2],
}

pub struct Encoder(*mut Raw);

// The C encoder is used from one thread at a time (callers hold a Mutex).
unsafe impl Send for Encoder {}

fn msg(buf: &[c_char]) -> String {
    // SAFETY: enc.c always NUL-terminates via snprintf, and the buffer was zeroed.
    unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

impl Encoder {
    /// `codec`: an FFmpeg encoder name, `h264_vaapi` or `av1_vaapi` (see `crate::codecs`). `profile`: FFmpeg's name
    /// of the profile a sink was promised ("constrained_baseline", "high"), None for the encoder's own.
    pub fn open(
        render_node: &str,
        codec: &str,
        w: u32,
        h: u32,
        fps: u32,
        kbps: u32,
        profile: Option<&str>,
    ) -> Result<Self, String> {
        let node = CString::new(render_node).map_err(|e| e.to_string())?;
        let codec = CString::new(codec).map_err(|e| e.to_string())?;
        let profile = profile
            .map(CString::new)
            .transpose()
            .map_err(|e| e.to_string())?;
        let mut err = [0 as c_char; 256];
        // SAFETY: valid C string and error buffer; returns NULL on failure.
        let p = unsafe {
            luch_enc_open(
                node.as_ptr(),
                codec.as_ptr(),
                w as c_int,
                h as c_int,
                fps as c_int,
                kbps as c_int,
                profile.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
                err.as_mut_ptr(),
                err.len(),
            )
        };
        if p.is_null() {
            return Err(format!("encoder: {}", msg(&err)));
        }
        Ok(Encoder(p))
    }

    /// Encodes a frame; calls `out(bytes, is_idr)` with the packet before returning.
    pub fn encode(
        &mut self,
        f: &Nv12Dmabuf,
        pts_us: i64,
        force_idr: bool,
        out: impl FnOnce(&[u8], bool),
    ) -> Result<(), String> {
        let mut err = [0 as c_char; 256];
        let (mut data, mut key) = (std::ptr::null(), 0);
        // SAFETY: self.0 is a live encoder; the fd stays valid for the call (caller holds the buffer).
        let n = unsafe {
            luch_enc_encode(
                self.0,
                f.fd,
                f.modifier,
                f.offsets[0],
                f.pitches[0],
                f.offsets[1],
                f.pitches[1],
                pts_us,
                force_idr as c_int,
                &mut data,
                &mut key,
                err.as_mut_ptr(),
                err.len(),
            )
        };
        if n < 0 {
            return Err(format!("encode: {}", msg(&err)));
        }
        if n > 0 {
            // SAFETY: enc.c guarantees `data` points at `n` bytes until the next encode call.
            out(
                unsafe { std::slice::from_raw_parts(data, n as usize) },
                key != 0,
            );
        }
        Ok(())
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: self.0 came from luch_enc_open and is freed exactly once.
        unsafe { luch_enc_close(self.0) }
    }
}
