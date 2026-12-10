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

/// The samples a channel at 48 kHz in an Opus packet, from its TOC byte and frame count (RFC 6716 3.1), without
/// decoding it: 2.5 to 120 ms. None for a packet that does not say.
pub fn packet_samples(p: &[u8]) -> Option<usize> {
    let toc = *p.first()?;
    let config = toc >> 3;
    // Per frame, in 48 kHz samples: SILK 10/20/40/60 ms, hybrid 10/20 ms, CELT 2.5/5/10/20 ms.
    let per = match config {
        0..=11 => [480, 960, 1920, 2880][config as usize % 4],
        12..=15 => [480, 960][config as usize % 2],
        _ => [120, 240, 480, 960][config as usize % 4],
    };
    let frames = match toc & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => (*p.get(1)? & 0x3f) as usize,
    };
    let n = per * frames;
    (frames > 0 && n <= 5_760).then_some(n)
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

    pub fn channels(&self) -> usize {
        self.channels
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

/// An encoder, as Luch's senders set it up (CELT only, the lowest delay): for the tests, the sender's side of a
/// stream of any frame length.
#[cfg(any(test, feature = "testing"))]
pub struct Encoder {
    st: *mut c_void,
    encode: unsafe extern "C" fn(*mut c_void, *const i16, c_int, *mut c_uchar, i32) -> i32,
    destroy: Destroy,
    channels: usize,
}

#[cfg(any(test, feature = "testing"))]
impl Encoder {
    pub fn new(rate: u32, channels: usize) -> Result<Encoder, String> {
        type Create = unsafe extern "C" fn(i32, c_int, c_int, *mut c_int) -> *mut c_void;
        lib().ok_or("no libopus")?;
        // SAFETY: as in `lib`: libopus's documented C signatures, the handle never closed.
        unsafe {
            let h = libc::dlopen(c"libopus.so.0".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            let sym = |n: &std::ffi::CStr| {
                let p = libc::dlsym(h, n.as_ptr());
                (!p.is_null()).then_some(p).ok_or("no opus encoder")
            };
            let create: Create = std::mem::transmute(sym(c"opus_encoder_create")?);
            type Encode =
                unsafe extern "C" fn(*mut c_void, *const i16, c_int, *mut c_uchar, i32) -> i32;
            let encode = std::mem::transmute::<*mut c_void, Encode>(sym(c"opus_encode")?);
            let destroy: Destroy = std::mem::transmute(sym(c"opus_encoder_destroy")?);
            let mut err: c_int = 0;
            // OPUS_APPLICATION_RESTRICTED_LOWDELAY.
            let st = create(rate as i32, channels as c_int, 2051, &mut err);
            if st.is_null() || err != 0 {
                return Err(format!("opus_encoder_create: {err}"));
            }
            Ok(Encoder {
                st,
                encode,
                destroy,
                channels,
            })
        }
    }

    /// One packet of all of `pcm` (interleaved; 2.5 to 60 ms of it).
    pub fn encode(&mut self, pcm: &[i16]) -> Vec<u8> {
        let mut out = vec![0u8; 4_000];
        let frames = (pcm.len() / self.channels) as c_int;
        // SAFETY: `pcm` holds `frames` frames; `out` is as long as said.
        let n = unsafe { (self.encode)(self.st, pcm.as_ptr(), frames, out.as_mut_ptr(), 4_000) };
        assert!(n > 0, "opus_encode: {n}");
        out.truncate(n as usize);
        out
    }
}

#[cfg(any(test, feature = "testing"))]
impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: made by opus_encoder_create, destroyed once.
        unsafe { (self.destroy)(self.st) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each frame length a sender may use, read back from the packet itself.
    #[test]
    fn a_packet_says_how_long_it_is() {
        let Ok(mut enc) = Encoder::new(48_000, 2) else {
            eprintln!("no libopus here");
            return;
        };
        for n in [120, 240, 480, 960, 1_920, 2_880] {
            let p = enc.encode(&vec![0i16; n * 2]);
            assert_eq!(packet_samples(&p), Some(n), "{n}");
        }
        assert_eq!(packet_samples(&[]), None);
        // Code 3 with no frames.
        assert_eq!(packet_samples(&[0xfb, 0x00]), None);
    }
}
