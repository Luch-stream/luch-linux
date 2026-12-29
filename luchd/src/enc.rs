//! Safe wrapper over enc.c: DMA-BUF NV12 -> VA-API, plus software H.264 encoder probing.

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
        vbv_ms: c_int,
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
    #[allow(clippy::too_many_arguments)]
    fn luch_enc_encode_yuv(
        e: *mut Raw,
        y: *const u8,
        ys: c_int,
        u: *const u8,
        us: c_int,
        v: *const u8,
        vs: c_int,
        pts_us: i64,
        force_idr: c_int,
        out: *mut *const u8,
        is_key: *mut c_int,
        err: *mut c_char,
        n: usize,
    ) -> c_int;
    fn luch_enc_close(e: *mut Raw);
    fn luch_display_render(out: *mut c_char, n: usize) -> c_int;
    #[allow(clippy::too_many_arguments)]
    fn luch_still_encode(
        node: *const c_char,
        codec: *const c_char,
        w: c_int,
        h: c_int,
        i420: *const u8,
        qp: c_int,
        profile: *const c_char,
        count: c_int,
        out: *mut *mut u8,
        sizes: *mut c_int,
        err: *mut c_char,
        n: usize,
    ) -> c_int;
    fn luch_free(p: *mut u8);
    #[cfg(test)]
    fn luch_has_h264_decoder() -> c_int;
    #[cfg(test)]
    fn luch_h264_luma(
        au: *const u8,
        n: c_int,
        y: *mut u8,
        cap: usize,
        w: *mut c_int,
        h: *mut c_int,
    ) -> c_int;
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
            let r = Encoder::open(node, ffmpeg_name(m), 1920, 1080, 60, 20_000, 16, None);
            if let Err(e) = &r {
                eprintln!("[luchd] {node}: no {} ({e})", ffmpeg_name(m));
            }
            seen.lock().unwrap().insert(key, r.is_ok());
            r.is_ok()
        })
        .collect()
}

/// The FFmpeg NVENC encoder of a codec (as ffmpeg_name): luch-kms' encoder after VA-API, on NVIDIA's driver.
pub fn nvenc_name(mime: &str) -> &'static str {
    match mime {
        AV1 => "av1_nvenc",
        HEVC => "hevc_nvenc",
        _ => "h264_nvenc",
    }
}

/// Which of `mimes` luch-kms encodes on the GPU, the order kept, and whether by NVENC: those VA-API opens (`va`);
/// only when it opens none and the screen is NVIDIA's (`nvidia`; its VA-API driver decodes only), those NVENC opens
/// (`nvenc`, not asked otherwise). VA-API's zero copy is never passed over for NVENC, which reads the picture back, and
/// on a laptop whose screen is Intel's or AMD's NVENC would wake the NVIDIA GPU.
fn gpu_codecs(
    mimes: &[&'static str],
    va: &[&'static str],
    nvidia: bool,
    nvenc: impl Fn(&'static str) -> bool,
) -> (Vec<&'static str>, bool) {
    if !va.is_empty() || !nvidia {
        return (
            mimes.iter().copied().filter(|m| va.contains(m)).collect(),
            false,
        );
    }
    (mimes.iter().copied().filter(|m| nvenc(m)).collect(), true)
}

/// Whether the kernel driver behind a render node is NVIDIA's, from where `/sys/class/drm/<node>/device/driver`
/// links (`.../drivers/nvidia`).
fn nvidia_driver(link: &std::path::Path) -> bool {
    link.file_name().is_some_and(|n| n == "nvidia")
}

/// Whether the render node `node` (`/dev/dri/renderD128`) is NVIDIA's GPU.
fn node_is_nvidia(node: &str) -> bool {
    let Some(name) = std::path::Path::new(node).file_name() else {
        return false;
    };
    let link = std::path::Path::new("/sys/class/drm")
        .join(name)
        .join("device/driver");
    std::fs::read_link(link).is_ok_and(|l| nvidia_driver(&l))
}

/// Whether the GPU at `node` encodes by NVENC (kms_encoders found no VA-API encoder there and NVENC opened).
pub fn nvenc_on(node: &str) -> bool {
    nvenc_nodes().lock().unwrap().contains(node)
}

/// The render nodes whose GPU codecs luch-kms encodes with NVENC (kms_encoders found no VA-API encoder there).
fn nvenc_nodes() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static NODES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    NODES.get_or_init(Default::default)
}

/// Which of `mimes` luch-kms encodes on the GPU at `node`: VA-API's (encoders); on NVIDIA's GPU without them, NVENC's,
/// found by opening it once at 1920x1080 (remembered for the life of the process; what did not open is said once).
pub fn kms_encoders(node: &str, mimes: &[&'static str]) -> Vec<&'static str> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static SEEN: OnceLock<Mutex<HashMap<&'static str, bool>>> = OnceLock::new();
    let seen = SEEN.get_or_init(Default::default);
    let va = encoders(node, mimes);
    let (out, by_nvenc) = gpu_codecs(mimes, &va, !va.is_empty() || node_is_nvidia(node), |m| {
        let name = nvenc_name(m);
        if let Some(ok) = seen.lock().unwrap().get(name) {
            return *ok;
        }
        let r = Encoder::open("", name, 1920, 1080, 60, 20_000, 16, None);
        if let Err(e) = &r {
            eprintln!("[luchd] {node}: no {name} ({e})");
        }
        seen.lock().unwrap().insert(name, r.is_ok());
        r.is_ok()
    });
    let mut nodes = nvenc_nodes().lock().unwrap();
    // Named NVENC only where it opened something: a GPU rung luchd tries with nothing found is luch-kms' VA-API first.
    if by_nvenc && !out.is_empty() {
        nodes.insert(node.to_string());
    } else {
        nodes.remove(node);
    }
    out
}

/// The encoder luch-kms uses for a codec on the GPU at `node`: NVENC's where kms_encoders found that, else VA-API's.
pub fn kms_encoder(node: &str, mime: &str) -> &'static str {
    if nvenc_nodes().lock().unwrap().contains(node) {
        nvenc_name(mime)
    } else {
        ffmpeg_name(mime)
    }
}

/// The software H.264 encoder to use when the GPU has no VA-API encoder.
pub fn software_encoder() -> Option<&'static str> {
    ["libx264", "libopenh264"]
        .into_iter()
        .find(|codec| Encoder::open("", codec, 64, 64, 60, 1_000, 16, None).is_ok())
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
    /// `codec`: an FFmpeg VA-API encoder name, or `libx264`/`libopenh264`/an NVENC one for an availability probe. `profile`: FFmpeg's name
    /// of the profile a sink was promised ("constrained_baseline", "high"), None for the encoder's own.
    pub fn open(
        render_node: &str,
        codec: &str,
        w: u32,
        h: u32,
        fps: u32,
        kbps: u32,
        vbv_ms: u32,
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
                vbv_ms as c_int,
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

impl Encoder {
    /// Encodes an I420 picture in memory (Y, U and V planes and their strides) with a software encoder (`libx264`,
    /// `libopenh264`, opened at the picture's size); calls `out(bytes, is_idr)` with the packet before returning.
    pub fn encode_yuv(
        &mut self,
        planes: [&[u8]; 3],
        strides: [i32; 3],
        pts_us: i64,
        force_idr: bool,
        out: impl FnOnce(&[u8], bool),
    ) -> Result<(), String> {
        let mut err = [0 as c_char; 256];
        let (mut data, mut key) = (std::ptr::null(), 0);
        // SAFETY: self.0 is a live encoder opened at the picture's size; the planes are valid for the call (FFmpeg
        // copies a frame it does not own before keeping it).
        let n = unsafe {
            luch_enc_encode_yuv(
                self.0,
                planes[0].as_ptr(),
                strides[0],
                planes[1].as_ptr(),
                strides[1],
                planes[2].as_ptr(),
                strides[2],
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

/// Encodes one I420 picture in memory (`w`x`h`, even; Y, then U, then V) `count` times (1 or 2), each one H.264 IDR
/// access unit with its SPS and PPS (Annex B), at constant quantizer `qp`. `render_node`: on that GPU with `codec`, a
/// VA-API encoder (`h264_vaapi`), the picture uploaded to a surface; None: `codec` is a software encoder (`libx264`,
/// `libopenh264`). Two pictures carry different `idr_pic_id`s, so they may follow each other.
#[allow(clippy::too_many_arguments)]
pub fn encode_still(
    render_node: Option<&str>,
    codec: &str,
    (w, h): (u32, u32),
    i420: &[u8],
    qp: u32,
    profile: Option<&str>,
    count: usize,
) -> Result<Vec<Vec<u8>>, String> {
    if w % 2 != 0
        || h % 2 != 0
        || i420.len() < (w * h * 3 / 2) as usize
        || !(1..=2).contains(&count)
    {
        return Err(format!(
            "a still of {w}x{h} in {} bytes, {count} times",
            i420.len()
        ));
    }
    let node = render_node
        .map(CString::new)
        .transpose()
        .map_err(|e| e.to_string())?;
    let codec = CString::new(codec).map_err(|e| e.to_string())?;
    let profile = profile
        .map(CString::new)
        .transpose()
        .map_err(|e| e.to_string())?;
    let mut err = [0 as c_char; 256];
    let mut sizes = [0 as c_int; 2];
    let mut out = std::ptr::null_mut();
    // SAFETY: valid C strings or NULL, a picture of w*h*3/2 bytes (checked above), room for `count` sizes; on success
    // `out` holds the returned number of bytes until luch_free.
    let n = unsafe {
        luch_still_encode(
            node.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
            codec.as_ptr(),
            w as c_int,
            h as c_int,
            i420.as_ptr(),
            qp as c_int,
            profile.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
            count as c_int,
            &mut out,
            sizes.as_mut_ptr(),
            err.as_mut_ptr(),
            err.len(),
        )
    };
    if n < 0 {
        return Err(msg(&err));
    }
    // SAFETY: as above; freed once, after copying.
    let all = unsafe { std::slice::from_raw_parts(out, n as usize) }.to_vec();
    unsafe { luch_free(out) };
    let mut at = 0;
    Ok(sizes[..count]
        .iter()
        .map(|&s| {
            let u = all[at..at + s as usize].to_vec();
            at += s as usize;
            u
        })
        .collect())
}

/// Whether FFmpeg here has an H.264 decoder to check a picture with (CI's static build has encoders only).
#[cfg(test)]
pub fn has_h264_decoder() -> bool {
    // SAFETY: no arguments; it only looks the decoder up.
    unsafe { luch_has_h264_decoder() != 0 }
}

/// Decodes one H.264 access unit with FFmpeg's decoder: its luma and size, None when it is no picture (tests).
#[cfg(test)]
pub fn decode_luma(au: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut y = vec![0u8; 4096 * 2304];
    let (mut w, mut h) = (0, 0);
    // SAFETY: `au` and `y` are valid for their lengths; the C side writes at most `cap` bytes.
    let r = unsafe {
        luch_h264_luma(
            au.as_ptr(),
            au.len() as c_int,
            y.as_mut_ptr(),
            y.len(),
            &mut w,
            &mut h,
        )
    };
    (r == 0).then(|| {
        y.truncate((w * h) as usize);
        (w as u32, h as u32, y)
    })
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: self.0 came from luch_enc_open and is freed exactly once.
        unsafe { luch_enc_close(self.0) }
    }
}

#[cfg(test)]
mod tests {
    use super::{gpu_codecs, kms_encoder, nvenc_name, nvenc_nodes, nvidia_driver, Encoder};
    use luch_proto::session::{AV1, AVC, HEVC};

    /// On NVIDIA no codec opens on VA-API (its driver decodes only) while NVENC opens HEVC and H.264 (an RTX 3060;
    /// AV1 from the RTX 40s): luch-kms' GPU encodes those, the most compact first. Where VA-API opens anything, its
    /// codecs alone, NVENC not even asked (an Optimus laptop: no NVIDIA GPU woken, no read-back preferred to zero copy).
    #[test]
    fn nvenc_counts_as_the_gpu_for_luch_kms() {
        let all = [AV1, HEVC, AVC];
        let rtx3060 = |m| m != AV1;
        assert_eq!(
            gpu_codecs(&all, &[], true, rtx3060),
            (vec![HEVC, AVC], true)
        );
        assert_eq!(
            gpu_codecs(&all, &[AV1, AVC], true, |_| unreachable!()),
            (vec![AV1, AVC], false)
        );
        assert_eq!(
            gpu_codecs(&all, &[AVC], true, |_| unreachable!()),
            (vec![AVC], false)
        );
        assert_eq!(
            gpu_codecs(&all, &[], false, |_| unreachable!()),
            (vec![], false),
            "not NVIDIA's screen"
        );
        assert_eq!(gpu_codecs(&all, &[], true, |_| false), (vec![], true));
        assert_eq!(
            [AV1, HEVC, AVC].map(nvenc_name),
            ["av1_nvenc", "hevc_nvenc", "h264_nvenc"]
        );
        assert!(nvidia_driver("../../../../bus/pci/drivers/nvidia".as_ref()));
        for other in [
            "../../../../bus/pci/drivers/i915",
            "../../bus/pci/drivers/amdgpu",
            "/drivers/nouveau",
        ] {
            assert!(!nvidia_driver(other.as_ref()), "{other}");
        }
        // Named by the encoder that does it: no NVENC rung logged or reported as VA-API's.
        assert_eq!(kms_encoder("/dev/dri/renderD199", HEVC), "hevc_vaapi");
        nvenc_nodes()
            .lock()
            .unwrap()
            .insert("/dev/dri/renderD199".into());
        assert_eq!(kms_encoder("/dev/dri/renderD199", HEVC), "hevc_nvenc");
        nvenc_nodes().lock().unwrap().remove("/dev/dri/renderD199");
    }

    /// NVENC opens for pictures in memory, as the software encoders do, and needs no render node: here (no NVIDIA
    /// driver) it is refused in its own words, not in VA-API's.
    #[test]
    fn nvenc_is_opened_on_its_own() {
        match Encoder::open("", "h264_nvenc", 1920, 1080, 60, 20_000, 16, None) {
            Ok(_) => eprintln!("h264_nvenc opens here: an NVIDIA GPU"),
            Err(e) if e.contains("not available") => eprintln!("this FFmpeg has no NVENC: {e}"),
            Err(e) => assert!(
                e.contains("h264_nvenc") && !e.contains("vaapi") && !e.contains("drm device"),
                "{e}"
            ),
        }
    }
}
