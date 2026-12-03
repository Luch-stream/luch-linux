//! Opus decoded by libopus itself, opened at run time: the library every system with GStreamer's Opus plugin has, so
//! nothing more is needed to build or install. Called directly, one packet at a time, it conceals a packet that never
//! came (a decode without data: the codec's own packet loss concealment) and keeps its state across the gap, which a
//! decoder behind a queue cannot do at the moment the sound is due.

use std::ffi::{c_int, c_uchar, c_void};
use std::sync::OnceLock;

type Create = unsafe extern "C" fn(i32, c_int, *mut c_int) -> *mut c_void;
type Decode =
    unsafe extern "C" fn(*mut c_void, *const c_uchar, i32, *mut i16, c_int, c_int) -> c_int;
type Destroy = unsafe extern "C" fn(*mut c_void);

struct Lib {
    create: Create,
    decode: Decode,
    destroy: Destroy,
}

fn lib() -> Option<&'static Lib> {
    static LIB: OnceLock<Option<Lib>> = OnceLock::new();
    LIB.get_or_init(|| {
        // SAFETY: dlopen and dlsym with NUL-terminated names; the handle is never closed, so the symbols stay valid for
        // the process, and they have libopus's documented C signatures.
        unsafe {
            let h = ["libopus.so.0\0", "libopus.so\0"]
                .iter()
                .map(|n| libc::dlopen(n.as_ptr().cast(), libc::RTLD_NOW | libc::RTLD_LOCAL))
                .find(|h| !h.is_null())?;
            let sym = |n: &str| {
                let p = libc::dlsym(h, n.as_ptr().cast());
                (!p.is_null()).then_some(p)
            };
            Some(Lib {
                create: std::mem::transmute::<*mut c_void, Create>(sym("opus_decoder_create\0")?),
                decode: std::mem::transmute::<*mut c_void, Decode>(sym("opus_decode\0")?),
                destroy: std::mem::transmute::<*mut c_void, Destroy>(sym(
                    "opus_decoder_destroy\0",
                )?),
            })
        }
    })
    .as_ref()
}

/// Whether Opus can be decoded here.
pub fn available() -> bool {
    lib().is_some()
}

pub struct Decoder {
    lib: &'static Lib,
    st: *mut c_void,
    channels: usize,
}

// SAFETY: an OpusDecoder is plain memory owned by this value, used by one thread at a time (&mut self).
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new(rate: u32, channels: usize) -> Result<Decoder, String> {
        let lib = lib().ok_or("no libopus")?;
        let mut err: c_int = 0;
        // SAFETY: valid arguments; the result is checked before use.
        let st = unsafe { (lib.create)(rate as i32, channels as c_int, &mut err) };
        if st.is_null() || err != 0 {
            return Err(format!("opus_decoder_create: {err}"));
        }
        Ok(Decoder { lib, st, channels })
    }

    /// Decodes `packet` into `out` (interleaved, its length a whole number of frames), or with None conceals a packet
    /// that never came, as long as `out`. Returns the frames written.
    pub fn decode(&mut self, packet: Option<&[u8]>, out: &mut [i16]) -> Result<usize, String> {
        let frames = out.len() / self.channels;
        let (data, len) = match packet {
            Some(p) => (p.as_ptr(), p.len() as i32),
            None => (std::ptr::null(), 0),
        };
        // SAFETY: `out` holds `frames` frames of `channels` samples; a null packet asks for concealment.
        let n =
            unsafe { (self.lib.decode)(self.st, data, len, out.as_mut_ptr(), frames as c_int, 0) };
        if n < 0 {
            return Err(format!("opus_decode: {n}"));
        }
        Ok(n as usize)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: made by opus_decoder_create, destroyed once.
        unsafe { (self.lib.destroy)(self.st) }
    }
}
