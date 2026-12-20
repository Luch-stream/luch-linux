//! H.264 encoded on the Rockchip RK3399's VEPU2 (a PinePhone Pro, a Pinebook Pro, RockPro64) through the
//! luch-hantro-enc kernel module: a hantro-vpu of ours whose memory-to-memory encoder takes the screen's 32-bit RGB
//! and gives one H.264 slice a picture. The mainline module encodes only JPEG on that chip, so the stream's headers
//! (SPS, PPS) and its rate are ours: the uAPI is luch-hantro-enc's `luch-h264e.h` (a private format, LH64, so that
//! no browser or GStreamer element takes the device for a stateful encoder).
//!
//! The screen goes in as the portal's DMA-BUF (linear XRGB, written by the compositor on the GPU): the VPU reads it
//! where it is and turns a screen on its side as it reads it (luch-hantro-enc 0.4), no converter and no copy by the
//! processor (a PinePhone Pro: 35 pictures a second, the compositor's limit, from 12 in memory). Otherwise in memory
//! (BGRx), turned and scaled by the RGA (mirror.rs), placed in the encoder's own buffer with black bars to the
//! stream's size. The encoder converts to YUV itself (BT.709, full range: the VUI says so). One picture in flight:
//! its parameters are set, it goes in, its slice comes out, 9 ms for 720x1440.
//!
//! `luchhantroh264enc` is the GStreamer element mirror.rs puts in place of x264enc: a keyframe when asked
//! (force-key-unit), Annex B access units with SPS and PPS before each IDR.

use gstreamer as gst;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::path::PathBuf;

/// The element's name in a pipeline.
pub const ELEMENT: &str = "luchhantroh264enc";

const fn fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
    a as u32 | (b as u32) << 8 | (c as u32) << 16 | (d as u32) << 24
}

/// luch-h264e.h's coded format.
const PIX_FMT_LUCH_H264: u32 = fourcc(b'L', b'H', b'6', b'4');
/// Bytes B, G, R, X: GStreamer's BGRx.
const PIX_FMT_XRGB32: u32 = fourcc(b'B', b'X', b'2', b'4');
const ABI: u32 = 1;
const CID_CODEC_BASE: u32 = 0x00990000 | 0x900;
const CID_PARAMS: u32 = CID_CODEC_BASE + 0x1f00;
const CID_FEEDBACK: u32 = CID_PARAMS + 1;
const FRAME_P: u8 = 0;
const FRAME_IDR: u8 = 1;
const CSC_BT709: u8 = 1;

const MB: u32 = 16;
/// What the module's format allows (frmsize of LH64).
pub const MAX_SIDE: u32 = 1920;
const MIN_SIDE: u32 = 96;

/// struct luch_h264e_params.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Params {
    abi: u32,
    frame_type: u8,
    qp: u8,
    qp_min: u8,
    qp_max: u8,
    pic_init_qp: u8,
    chroma_qp_index_offset: i8,
    pps_id: u8,
    disable_deblocking: u8,
    slice_alpha_c0_offset_div2: i8,
    slice_beta_offset_div2: i8,
    cabac: u8,
    cabac_init_idc: u8,
    transform_8x8: u8,
    constrained_intra_pred: u8,
    slice_size_mb_rows: u8,
    csc: u8,
    frame_num: u16,
    idr_pic_id: u16,
    cp_distance_mbs: u32,
    cp_target: [u32; 10],
    cp_target_error: [i32; 6],
    cp_qp_delta: [i32; 7],
    mad_threshold: u32,
    mad_qp_delta: i32,
    rotate: u8,
    reserved8: [u8; 3],
    reserved: [u32; 7],
}

/// struct luch_h264e_feedback.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
struct Feedback {
    abi: u32,
    sequence: u32,
    status: u32,
    bytes: u32,
    qp_sum: u32,
    rlc_count: u32,
    mad_count: u32,
    cp: [u32; 10],
    hw_ns: u32,
    reserved: [u32; 8],
}

// ---- V4L2, as linux/videodev2.h has it on 64-bit Linux (checked on aarch64: sizes in the tests) ----

const BUF_TYPE_CAPTURE_MPLANE: u32 = 9;
const BUF_TYPE_OUTPUT_MPLANE: u32 = 10;
const MEMORY_MMAP: u32 = 1;
const MEMORY_DMABUF: u32 = 4;
/// Whether a luch-hantro-enc version ("0.4-luch-h264e") turns pictures.
fn module_version_turns(v: &str) -> bool {
    let mut n = v.split(['.', '-']).map(|x| x.parse::<u32>().ok());
    matches!((n.next(), n.next()), (Some(Some(maj)), Some(Some(min))) if maj > 0 || min >= 4)
}

/// The start of the element's error when the VPU cannot take the screen's DMA-BUFs (mirror.rs tries the frames in
/// memory then).
pub const NO_SUCH_DMABUF: &str = "the VPU takes no such DMA-BUF";
/// params.rotate: the picture turned as the VPU reads it.
pub const ROTATE_NONE: u8 = 0;
pub const ROTATE_CW: u8 = 1;
pub const ROTATE_CCW: u8 = 2;
const CAP_VIDEO_M2M_MPLANE: u32 = 0x00004000;
const CAP_DEVICE_CAPS: u32 = 0x80000000;
const BUF_FLAG_ERROR: u32 = 0x40;
const CTRL_WHICH_CUR_VAL: u32 = 0;

#[repr(C)]
struct Capability {
    driver: [u8; 16],
    card: [u8; 32],
    bus_info: [u8; 32],
    version: u32,
    capabilities: u32,
    device_caps: u32,
    reserved: [u32; 3],
}

#[repr(C)]
struct FmtDesc {
    index: u32,
    type_: u32,
    flags: u32,
    description: [u8; 32],
    pixelformat: u32,
    mbus_code: u32,
    reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PlanePixFormat {
    sizeimage: u32,
    bytesperline: u32,
    reserved: [u16; 6],
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct PixFormatMplane {
    width: u32,
    height: u32,
    pixelformat: u32,
    field: u32,
    colorspace: u32,
    plane_fmt: [PlanePixFormat; 8],
    num_planes: u8,
    flags: u8,
    ycbcr_enc: u8,
    quantization: u8,
    xfer_func: u8,
    reserved: [u8; 7],
}

#[repr(C)]
struct Format {
    type_: u32,
    // The union is 200 bytes, 8-aligned (v4l2_window has pointers).
    _pad: u32,
    fmt: FormatUnion,
}

#[repr(C)]
union FormatUnion {
    pix_mp: PixFormatMplane,
    raw: [u8; 200],
}

#[repr(C)]
struct RequestBuffers {
    count: u32,
    type_: u32,
    memory: u32,
    capabilities: u32,
    flags: u8,
    reserved: [u8; 3],
}

/// struct v4l2_exportbuffer.
#[repr(C)]
#[derive(Clone, Copy)]
struct ExportBuffer {
    type_: u32,
    index: u32,
    plane: u32,
    flags: u32,
    fd: i32,
    reserved: [u32; 11],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Plane {
    bytesused: u32,
    length: u32,
    m: u64,
    data_offset: u32,
    reserved: [u32; 11],
}

#[repr(C)]
struct Buffer {
    index: u32,
    type_: u32,
    bytesused: u32,
    flags: u32,
    field: u32,
    timestamp: libc::timeval,
    timecode: [u32; 4],
    sequence: u32,
    memory: u32,
    m: u64,
    length: u32,
    reserved2: u32,
    request_fd: i32,
}

#[repr(C, packed)]
struct ExtControl {
    id: u32,
    size: u32,
    reserved2: u32,
    ptr: u64,
}

#[repr(C)]
struct ExtControls {
    which: u32,
    count: u32,
    error_idx: u32,
    request_fd: i32,
    reserved: u32,
    controls: *mut ExtControl,
}

const fn ioc(dir: u32, nr: u32, size: usize) -> libc::c_ulong {
    ((dir << 30) | ((size as u32) << 16) | ((b'V' as u32) << 8) | nr) as libc::c_ulong
}
const R: u32 = 2;
const W: u32 = 1;
const RW: u32 = 3;
const QUERYCAP: libc::c_ulong = ioc(R, 0, std::mem::size_of::<Capability>());
const ENUM_FMT: libc::c_ulong = ioc(RW, 2, std::mem::size_of::<FmtDesc>());
const S_FMT: libc::c_ulong = ioc(RW, 5, std::mem::size_of::<Format>());
const REQBUFS: libc::c_ulong = ioc(RW, 8, std::mem::size_of::<RequestBuffers>());
const QUERYBUF: libc::c_ulong = ioc(RW, 9, std::mem::size_of::<Buffer>());
const QBUF: libc::c_ulong = ioc(RW, 15, std::mem::size_of::<Buffer>());
const DQBUF: libc::c_ulong = ioc(RW, 17, std::mem::size_of::<Buffer>());
const EXPBUF: libc::c_ulong = ioc(RW, 16, std::mem::size_of::<ExportBuffer>());
const STREAMON: libc::c_ulong = ioc(W, 18, std::mem::size_of::<libc::c_int>());
const STREAMOFF: libc::c_ulong = ioc(W, 19, std::mem::size_of::<libc::c_int>());
const G_EXT_CTRLS: libc::c_ulong = ioc(RW, 71, std::mem::size_of::<ExtControls>());
const S_EXT_CTRLS: libc::c_ulong = ioc(RW, 72, std::mem::size_of::<ExtControls>());

fn xioctl<T>(fd: RawFd, req: libc::c_ulong, arg: &mut T) -> io::Result<()> {
    loop {
        // SAFETY: `arg` is the #[repr(C)] struct `req` is defined with (its size is in `req`).
        let r = unsafe { libc::ioctl(fd, req as _, arg as *mut T) };
        if r >= 0 {
            return Ok(());
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

fn zeroed<T>() -> T {
    // SAFETY: only used for the plain-data V4L2 structs above, for which all zeroes is valid.
    unsafe { std::mem::zeroed() }
}

/// The encoder's device: a V4L2 memory-to-memory node whose CAPTURE side offers LH64. Looked up once a process;
/// LUCH_HANTRO=0 turns it off (x264 as before), LUCH_HANTRO=/dev/videoN names it.
pub fn device() -> Option<PathBuf> {
    static DEV: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DEV.get_or_init(|| {
        let var = std::env::var("LUCH_HANTRO").unwrap_or_default();
        if var == "0" {
            return None;
        }
        let found = if var.starts_with('/') {
            Some(PathBuf::from(var)).filter(|p| offers_lh64(p))
        } else {
            let mut nodes: Vec<PathBuf> = std::fs::read_dir("/dev")
                .ok()?
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                        n.strip_prefix("video")
                            .is_some_and(|d| d.parse::<u32>().is_ok())
                    })
                })
                .collect();
            nodes.sort();
            nodes.into_iter().find(|p| offers_lh64(p))
        };
        if let Some(p) = &found {
            eprintln!(
                "[luchd] H.264 on the VPU: {} (luch-hantro-enc)",
                p.display()
            );
        }
        found
    })
    .clone()
}

fn open_node(p: &std::path::Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(p)
}

fn offers_lh64(p: &std::path::Path) -> bool {
    let Ok(f) = open_node(p) else {
        return false;
    };
    let fd = f.as_raw_fd();
    let mut cap: Capability = zeroed();
    if xioctl(fd, QUERYCAP, &mut cap).is_err() {
        return false;
    }
    let caps = if cap.capabilities & CAP_DEVICE_CAPS != 0 {
        cap.device_caps
    } else {
        cap.capabilities
    };
    if caps & CAP_VIDEO_M2M_MPLANE == 0 {
        return false;
    }
    (0..32).any(|i| {
        let mut d: FmtDesc = zeroed();
        d.index = i;
        d.type_ = BUF_TYPE_CAPTURE_MPLANE;
        xioctl(fd, ENUM_FMT, &mut d).is_ok() && d.pixelformat == PIX_FMT_LUCH_H264
    })
}

/// A buffer of the device mapped here.
struct Map {
    ptr: *mut u8,
    len: usize,
}

// SAFETY: the mapping is owned by its Encoder and only touched through it.
unsafe impl Send for Map {}

impl Map {
    fn new(fd: RawFd, type_: u32) -> io::Result<Map> {
        let mut planes = [Plane {
            bytesused: 0,
            length: 0,
            m: 0,
            data_offset: 0,
            reserved: [0; 11],
        }];
        let mut b: Buffer = zeroed();
        b.type_ = type_;
        b.memory = MEMORY_MMAP;
        b.index = 0;
        b.m = planes.as_mut_ptr() as u64;
        b.length = 1;
        xioctl(fd, QUERYBUF, &mut b)?;
        let len = planes[0].length as usize;
        let offset = planes[0].m as u32;
        // SAFETY: a mapping of the buffer the driver just described.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                offset as libc::off_t,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Map {
            ptr: ptr as *mut u8,
            len,
        })
    }

    fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: the mapping is `len` bytes long and lives as long as self.
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

impl Drop for Map {
    fn drop(&mut self) {
        // SAFETY: unmaps what new() mapped.
        unsafe { libc::munmap(self.ptr as *mut libc::c_void, self.len) };
    }
}

/// A picture to encode: BGRx rows of `stride` bytes.
pub struct Picture<'a> {
    pub data: &'a [u8],
    pub stride: usize,
    pub width: u32,
    pub height: u32,
}

/// What came out for a picture: an access unit (SPS, PPS and the slice for an IDR) and whether it is one.
pub struct Coded {
    pub data: Vec<u8>,
    pub key: bool,
    /// The encoder's own time for it.
    pub hw_us: u32,
    pub qp: u8,
}

/// The encoder, open at a size: the stream's (`width` x `height`, what the receiver was told), in whole macroblocks
/// on the device, cropped in the SPS.
pub struct Encoder {
    // Unmapped before the file closes (fields drop in order).
    /// The picture's buffer; None when the pictures come as DMA-BUFs (open_dmabuf).
    src: Option<Map>,
    dst: Map,
    file: File,
    width: u32,
    height: u32,
    stride: usize,
    /// The size and place of the last picture put in the buffer: another one clears the bars.
    placed: Option<(u32, u32)>,
    rate: Rate,
    frame_num: u16,
    idr_id: u16,
    need_idr: bool,
    /// When the last IDR went: another one after SAFETY_IDR whatever is asked.
    last_idr: Option<std::time::Instant>,
    headers: Vec<u8>,
    errors: u32,
    rotate: u8,
}

/// An IDR at least this often, unasked: a receiver whose request was lost, or one that missed a loss, has its
/// picture whole again within it (a 720x1440 IDR at 8 Mbit/s is about a twentieth of the bits of those 2 s).
const SAFETY_IDR: std::time::Duration = std::time::Duration::from_secs(2);

/// Picture buffers of the VPU's own memory as DMA-BUFs (XRGB, `width` x `height`), for a compositor to copy the
/// screen into (wlrcopy.rs) and the encoder to read where they are: no other allocator needed (DMA heaps are root's,
/// GBM is C). The buffers live while a DMA-BUF of theirs is open.
pub struct Exported {
    pub fds: Vec<std::os::fd::OwnedFd>,
    pub stride: u32,
    pub size: u32,
    _file: File,
}

pub fn export_pictures(
    node: &std::path::Path,
    width: u32,
    height: u32,
    n: u32,
) -> io::Result<Exported> {
    use std::os::fd::FromRawFd;
    let bad = |m: String| io::Error::new(io::ErrorKind::InvalidInput, m);
    if width % MB != 0 || height % MB != 0 {
        return Err(bad(format!("{width}x{height} is not in whole macroblocks")));
    }
    let file = open_node(node)?;
    let fd = file.as_raw_fd();
    let mut f: Format = zeroed();
    f.type_ = BUF_TYPE_CAPTURE_MPLANE;
    // Writing a union's Copy fields is safe; pix_mp is the member for the mplane types.
    f.fmt.pix_mp.pixelformat = PIX_FMT_LUCH_H264;
    f.fmt.pix_mp.width = width.max(height);
    f.fmt.pix_mp.height = width.min(height);
    f.fmt.pix_mp.num_planes = 1;
    xioctl(fd, S_FMT, &mut f)?;
    let mut f: Format = zeroed();
    f.type_ = BUF_TYPE_OUTPUT_MPLANE;
    f.fmt.pix_mp.pixelformat = PIX_FMT_XRGB32;
    f.fmt.pix_mp.width = width;
    f.fmt.pix_mp.height = height;
    f.fmt.pix_mp.num_planes = 1;
    xioctl(fd, S_FMT, &mut f)?;
    // SAFETY: the driver filled pix_mp (an mplane type).
    let (w, h, stride, size) = unsafe {
        let p = f.fmt.pix_mp;
        (
            p.width,
            p.height,
            p.plane_fmt[0].bytesperline,
            p.plane_fmt[0].sizeimage,
        )
    };
    if (w, h) != (width, height) {
        return Err(bad(format!("the VPU took {w}x{h}, not {width}x{height}")));
    }
    let mut rb = RequestBuffers {
        count: n,
        type_: BUF_TYPE_OUTPUT_MPLANE,
        memory: MEMORY_MMAP,
        capabilities: 0,
        flags: 0,
        reserved: [0; 3],
    };
    xioctl(fd, REQBUFS, &mut rb)?;
    let mut fds = Vec::new();
    for index in 0..rb.count.min(n) {
        let mut e = ExportBuffer {
            type_: BUF_TYPE_OUTPUT_MPLANE,
            index,
            plane: 0,
            flags: (libc::O_CLOEXEC | libc::O_RDWR) as u32,
            fd: -1,
            reserved: [0; 11],
        };
        xioctl(fd, EXPBUF, &mut e)?;
        // SAFETY: EXPBUF gave a new fd of ours.
        fds.push(unsafe { std::os::fd::OwnedFd::from_raw_fd(e.fd) });
    }
    if fds.len() < n as usize {
        return Err(bad(format!("the VPU gave {} buffers of {n}", fds.len())));
    }
    Ok(Exported {
        fds,
        stride,
        size,
        _file: file,
    })
}

/// Where the VPU reads a picture from.
#[derive(Clone, Copy)]
enum Source {
    Mapped,
    /// A DMA-BUF's fd and size.
    DmaBuf(RawFd, u32),
}

impl Encoder {
    pub fn open(
        node: &std::path::Path,
        width: u32,
        height: u32,
        kbps: u32,
        fps: u32,
    ) -> io::Result<Encoder> {
        Self::open_as(node, width, height, kbps, fps, None)
    }

    /// The encoder for pictures that come as DMA-BUFs of XRGB (B,G,R,X bytes): `width` x `height` with rows of
    /// `stride` bytes, as they are in memory, turned by `rotate` (ROTATE_*) as the VPU reads them. The stream is the
    /// picture turned; with a turn both sides are a multiple of 16.
    pub fn open_dmabuf(
        node: &std::path::Path,
        width: u32,
        height: u32,
        stride: u32,
        rotate: u8,
        kbps: u32,
        fps: u32,
    ) -> io::Result<Encoder> {
        let bad = |m: String| io::Error::new(io::ErrorKind::InvalidInput, m);
        if width % MB != 0 || height % MB != 0 {
            return Err(bad(format!(
                "a {width}x{height} DMA-BUF is not in whole macroblocks"
            )));
        }
        if stride < width * 4 || stride % (MB * 4) != 0 {
            return Err(bad(format!("a DMA-BUF's stride of {stride} bytes")));
        }
        let (w, h) = if rotate != ROTATE_NONE {
            (height, width)
        } else {
            (width, height)
        };
        if rotate != ROTATE_NONE && node.exists() && !Self::module_turns() {
            return Err(bad(
                "this luch-hantro-enc turns no picture (0.4 does)".into()
            ));
        }
        Self::open_as(node, w, h, kbps, fps, Some((stride, rotate)))
    }

    /// Whether the loaded module turns pictures (params.rotate, from 0.4; an older one would leave the field alone and
    /// send the screen on its side).
    fn module_turns() -> bool {
        let v = std::fs::read_to_string("/sys/module/hantro_vpu/version").unwrap_or_default();
        module_version_turns(v.trim())
    }

    /// `dmabuf`: the source's stride and turn, its pictures DMA-BUFs.
    fn open_as(
        node: &std::path::Path,
        width: u32,
        height: u32,
        kbps: u32,
        fps: u32,
        dmabuf: Option<(u32, u8)>,
    ) -> io::Result<Encoder> {
        let bad = |m: String| io::Error::new(io::ErrorKind::InvalidInput, m);
        if !(MIN_SIDE..=MAX_SIDE).contains(&width) || !(MIN_SIDE..=MAX_SIDE).contains(&height) {
            return Err(bad(format!("{width}x{height} is not one the VPU encodes")));
        }
        let (width, height) = (width & !1, height & !1);
        let file = open_node(node)?;
        let fd = file.as_raw_fd();
        let (coded_w, coded_h) = (width.div_ceil(MB) * MB, height.div_ceil(MB) * MB);
        let rotate = dmabuf.map_or(ROTATE_NONE, |d| d.1);
        // The source as it is in memory: on its side when the VPU turns it.
        let (src_w, src_h) = if rotate != ROTATE_NONE {
            (coded_h, coded_w)
        } else {
            (coded_w, coded_h)
        };

        let mut f: Format = zeroed();
        f.type_ = BUF_TYPE_CAPTURE_MPLANE;
        // SAFETY: pix_mp is the union's member for the mplane types.
        unsafe {
            f.fmt.pix_mp.pixelformat = PIX_FMT_LUCH_H264;
            f.fmt.pix_mp.width = coded_w;
            f.fmt.pix_mp.height = coded_h;
            f.fmt.pix_mp.num_planes = 1;
            f.fmt.pix_mp.plane_fmt[0].sizeimage = coded_w * coded_h * 3 / 2;
        }
        xioctl(fd, S_FMT, &mut f)?;
        let got = unsafe { f.fmt.pix_mp.pixelformat };
        if got != PIX_FMT_LUCH_H264 {
            return Err(bad("the module has no LH64 any more".into()));
        }

        let mut f: Format = zeroed();
        f.type_ = BUF_TYPE_OUTPUT_MPLANE;
        // Writing a union's Copy field is safe.
        f.fmt.pix_mp.pixelformat = PIX_FMT_XRGB32;
        f.fmt.pix_mp.width = src_w;
        f.fmt.pix_mp.height = src_h;
        f.fmt.pix_mp.num_planes = 1;
        if let Some((stride, _)) = dmabuf {
            // SAFETY: pix_mp is the union's member for the mplane types (the struct is zeroed).
            unsafe { f.fmt.pix_mp.plane_fmt[0].bytesperline = stride };
        }
        xioctl(fd, S_FMT, &mut f)?;
        let (pf, w, h, bpl) = unsafe {
            let p = f.fmt.pix_mp;
            (
                p.pixelformat,
                p.width,
                p.height,
                p.plane_fmt[0].bytesperline,
            )
        };
        if pf != PIX_FMT_XRGB32 || w != src_w || h != src_h {
            return Err(bad(format!(
                "the VPU took {w}x{h}, not {src_w}x{src_h} XRGB"
            )));
        }
        if let Some((stride, _)) = dmabuf.filter(|d| d.0 != bpl) {
            return Err(bad(format!(
                "the VPU took rows of {bpl} bytes, not {stride}"
            )));
        }

        for type_ in [BUF_TYPE_CAPTURE_MPLANE, BUF_TYPE_OUTPUT_MPLANE] {
            let mut rb = RequestBuffers {
                count: 1,
                type_,
                memory: if type_ == BUF_TYPE_OUTPUT_MPLANE && dmabuf.is_some() {
                    MEMORY_DMABUF
                } else {
                    MEMORY_MMAP
                },
                capabilities: 0,
                flags: 0,
                reserved: [0; 3],
            };
            xioctl(fd, REQBUFS, &mut rb)?;
            if rb.count < 1 {
                return Err(bad("no buffer".into()));
            }
        }
        let dst = Map::new(fd, BUF_TYPE_CAPTURE_MPLANE)?;
        let stride = bpl as usize;
        let src = if dmabuf.is_some() {
            None
        } else {
            let mut src = Map::new(fd, BUF_TYPE_OUTPUT_MPLANE)?;
            if src.len < stride * coded_h as usize {
                return Err(bad("the picture's buffer is too small".into()));
            }
            // Black: BGRx all zeroes.
            src.bytes().fill(0);
            Some(src)
        };
        for type_ in [BUF_TYPE_OUTPUT_MPLANE, BUF_TYPE_CAPTURE_MPLANE] {
            let mut t = type_ as libc::c_int;
            xioctl(fd, STREAMON, &mut t)?;
        }
        let rate = Rate::new(kbps, fps, (coded_w / MB) * (coded_h / MB));
        let headers = sps_pps(width, height, rate.init_qp(), Color::Bt709Full);
        Ok(Encoder {
            src,
            dst,
            file,
            width,
            height,
            stride,
            placed: None,
            rate,
            frame_num: 0,
            idr_id: 0,
            need_idr: true,
            last_idr: None,
            headers,
            errors: 0,
            rotate,
        })
    }

    /// The stream's size.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Puts `pic` in the middle of the encoder's picture, scaled by nothing: a larger one is cut to fit.
    fn place(&mut self, pic: &Picture) {
        let (w, h) = (pic.width.min(self.width), pic.height.min(self.height));
        let (x, y) = (((self.width - w) / 2) & !1, ((self.height - h) / 2) & !1);
        let stride = self.stride;
        let fresh = self.placed != Some((w, h));
        self.placed = Some((w, h));
        let Some(src) = self.src.as_mut() else {
            return;
        };
        let buf = src.bytes();
        if fresh {
            buf.fill(0);
        }
        let row = w as usize * 4;
        for r in 0..h as usize {
            let from = &pic.data[r * pic.stride..r * pic.stride + row];
            let at = (y as usize + r) * stride + x as usize * 4;
            buf[at..at + row].copy_from_slice(from);
        }
    }

    /// Encodes `pic`; an IDR when `idr` or after an error. A picture the encoder failed on gives an error once; three
    /// in a row are the end of it.
    pub fn encode(&mut self, pic: &Picture, idr: bool) -> io::Result<Coded> {
        if pic.data.len()
            < pic.stride * (pic.height.saturating_sub(1) as usize) + pic.width as usize * 4
        {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "short picture"));
        }
        if self.src.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the encoder takes DMA-BUFs",
            ));
        }
        self.place(pic);
        self.encode_from(Source::Mapped, idr)
    }

    /// Encodes the picture in the DMA-BUF `fd` (open_dmabuf's size, stride and turn), read by the VPU where it is.
    pub fn encode_dmabuf(&mut self, fd: RawFd, idr: bool) -> io::Result<Coded> {
        if self.src.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the encoder takes pictures in memory",
            ));
        }
        // SAFETY: lseek on a DMA-BUF's fd reads its size; its position is used for nothing else.
        let size = unsafe { libc::lseek(fd, 0, libc::SEEK_END) };
        if size <= 0 || size > u32::MAX as i64 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a DMA-BUF"));
        }
        self.encode_from(Source::DmaBuf(fd, size as u32), idr)
    }

    fn encode_from(&mut self, from: Source, idr: bool) -> io::Result<Coded> {
        let safety = self.last_idr.is_some_and(|t| t.elapsed() >= SAFETY_IDR);
        if idr && !self.need_idr {
            eprintln!("[luchd] luchhantroh264enc: a keyframe asked for: an IDR on this picture");
        }
        let key = idr || self.need_idr || safety;
        let qp = self.rate.qp_for(key);
        let mut p = Params {
            abi: ABI,
            frame_type: if key { FRAME_IDR } else { FRAME_P },
            qp,
            qp_min: qp,
            qp_max: qp,
            pic_init_qp: self.rate.init_qp(),
            csc: CSC_BT709,
            rotate: self.rotate,
            ..Default::default()
        };
        if key {
            self.frame_num = 0;
            p.idr_pic_id = self.idr_id & 0xf;
            self.idr_id = self.idr_id.wrapping_add(1);
        } else {
            self.frame_num = self.frame_num.wrapping_add(1);
        }
        p.frame_num = self.frame_num;
        match self.run(&mut p, from) {
            Ok((slice_len, fb)) => {
                self.errors = 0;
                self.need_idr = false;
                if key {
                    self.last_idr = Some(std::time::Instant::now());
                }
                self.rate.done(slice_len as u32, qp, key);
                let slice = &self.dst.bytes()[..slice_len];
                let mut data =
                    Vec::with_capacity(slice_len + if key { self.headers.len() } else { 0 });
                if key {
                    data.extend_from_slice(&self.headers);
                }
                data.extend_from_slice(slice);
                Ok(Coded {
                    data,
                    key,
                    hw_us: fb.hw_ns / 1000,
                    qp,
                })
            }
            Err(e) => {
                // The reference is as it was, but the receiver did not get this picture: begin again with an IDR,
                // at a coarser QP (a full stream buffer is the usual reason).
                self.need_idr = true;
                self.rate.failed();
                self.errors += 1;
                if self.errors >= 3 {
                    return Err(io::Error::other(format!(
                        "the VPU failed 3 pictures in a row: {e}"
                    )));
                }
                Err(io::Error::new(io::ErrorKind::WouldBlock, e.to_string()))
            }
        }
    }

    fn run(&mut self, p: &mut Params, from: Source) -> io::Result<(usize, Feedback)> {
        let fd = self.file.as_raw_fd();
        set_ctrl(fd, CID_PARAMS, p, false)?;
        let mut planes = [Plane {
            bytesused: 0,
            length: self.dst.len as u32,
            m: 0,
            data_offset: 0,
            reserved: [0; 11],
        }];
        let mut b: Buffer = zeroed();
        b.type_ = BUF_TYPE_CAPTURE_MPLANE;
        b.memory = MEMORY_MMAP;
        b.m = planes.as_mut_ptr() as u64;
        b.length = 1;
        xioctl(fd, QBUF, &mut b)?;
        let (len, m, memory) = match from {
            Source::Mapped => (
                self.src.as_ref().map_or(0, |s| s.len as u32),
                0,
                MEMORY_MMAP,
            ),
            // The plane's union holds the fd.
            Source::DmaBuf(fd, size) => (size, fd as u32 as u64, MEMORY_DMABUF),
        };
        let mut planes = [Plane {
            bytesused: len,
            length: len,
            m,
            data_offset: 0,
            reserved: [0; 11],
        }];
        let mut b: Buffer = zeroed();
        b.type_ = BUF_TYPE_OUTPUT_MPLANE;
        b.memory = memory;
        b.m = planes.as_mut_ptr() as u64;
        b.length = 1;
        if let Err(e) = xioctl(fd, QBUF, &mut b) {
            self.reset();
            return Err(e);
        }
        // The module's watchdog ends a stuck picture with an error after 2 s; this one waits a little longer.
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one pollfd.
        let r = unsafe { libc::poll(&mut pfd, 1, 3000) };
        if r <= 0 {
            self.reset();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the VPU gave nothing in 3 s",
            ));
        }
        let mut planes = [Plane {
            bytesused: 0,
            length: 0,
            m: 0,
            data_offset: 0,
            reserved: [0; 11],
        }];
        let mut cap: Buffer = zeroed();
        cap.type_ = BUF_TYPE_CAPTURE_MPLANE;
        cap.memory = MEMORY_MMAP;
        cap.m = planes.as_mut_ptr() as u64;
        cap.length = 1;
        if let Err(e) = xioctl(fd, DQBUF, &mut cap) {
            self.reset();
            return Err(e);
        }
        let used = planes[0].bytesused as usize;
        // The OUTPUT buffer is done with the same job.
        let mut out: Buffer = zeroed();
        out.type_ = BUF_TYPE_OUTPUT_MPLANE;
        out.memory = memory;
        out.m = planes.as_mut_ptr() as u64;
        out.length = 1;
        let mut tries = 0;
        while let Err(e) = xioctl(fd, DQBUF, &mut out) {
            tries += 1;
            if e.kind() != io::ErrorKind::WouldBlock || tries > 200 {
                self.reset();
                return Err(e);
            }
            std::thread::sleep(std::time::Duration::from_micros(100));
        }
        let mut fb = Feedback::default();
        set_ctrl(fd, CID_FEEDBACK, &mut fb, true)?;
        if cap.flags & BUF_FLAG_ERROR != 0 || used < 5 || used > self.dst.len {
            return Err(io::Error::other(format!(
                "the VPU failed a picture (status {:#x}, {used} bytes)",
                fb.status
            )));
        }
        Ok((used, fb))
    }

    /// Both queues off and on again: whatever was queued comes back.
    fn reset(&mut self) {
        let fd = self.file.as_raw_fd();
        for type_ in [BUF_TYPE_CAPTURE_MPLANE, BUF_TYPE_OUTPUT_MPLANE] {
            let mut t = type_ as libc::c_int;
            let _ = xioctl(fd, STREAMOFF, &mut t);
        }
        for type_ in [BUF_TYPE_OUTPUT_MPLANE, BUF_TYPE_CAPTURE_MPLANE] {
            let mut t = type_ as libc::c_int;
            let _ = xioctl(fd, STREAMON, &mut t);
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        let fd = self.file.as_raw_fd();
        for type_ in [BUF_TYPE_CAPTURE_MPLANE, BUF_TYPE_OUTPUT_MPLANE] {
            let mut t = type_ as libc::c_int;
            let _ = xioctl(fd, STREAMOFF, &mut t);
        }
    }
}

fn set_ctrl<T>(fd: RawFd, id: u32, v: &mut T, get: bool) -> io::Result<()> {
    let mut c = ExtControl {
        id,
        size: std::mem::size_of::<T>() as u32,
        reserved2: 0,
        ptr: v as *mut T as u64,
    };
    let mut cs = ExtControls {
        which: CTRL_WHICH_CUR_VAL,
        count: 1,
        error_idx: 0,
        request_fd: 0,
        reserved: 0,
        controls: &mut c,
    };
    xioctl(fd, if get { G_EXT_CTRLS } else { S_EXT_CTRLS }, &mut cs)
}

// ---- The stream's headers ----

/// How the encoder's YUV is to be read.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Color {
    /// What the module's RGB input gives with LUCH_H264E_CSC_BT709: BT.709, full range.
    Bt709Full,
}

/// Bits, with emulation prevention when they become a NAL unit.
#[derive(Default)]
struct Bits {
    buf: Vec<u8>,
    n: usize,
}

impl Bits {
    fn put(&mut self, v: u32, len: u32) {
        for i in (0..len).rev() {
            if self.n % 8 == 0 {
                self.buf.push(0);
            }
            if (v >> i) & 1 != 0 {
                *self.buf.last_mut().unwrap() |= 0x80 >> (self.n % 8);
            }
            self.n += 1;
        }
    }

    fn ue(&mut self, v: u32) {
        let x = v + 1;
        let len = 32 - x.leading_zeros();
        self.put(0, len - 1);
        self.put(x, len);
    }

    fn se(&mut self, v: i32) {
        self.ue(if v > 0 {
            2 * v as u32 - 1
        } else {
            (-2 * v) as u32
        });
    }

    /// rbsp_trailing_bits, then the NAL unit with its start code.
    fn nal(mut self, out: &mut Vec<u8>) {
        self.put(1, 1);
        while self.n % 8 != 0 {
            self.put(0, 1);
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        let mut zeros = 0;
        for (i, &b) in self.buf.iter().enumerate() {
            if i > 0 && zeros >= 2 && b <= 3 {
                out.push(3);
                zeros = 0;
            }
            out.push(b);
            zeros = if b == 0 { zeros + 1 } else { 0 };
        }
    }
}

/// SPS and PPS for the VPU's slices at `width` x `height` (cropped from whole macroblocks): Constrained Baseline,
/// CAVLC, the fields the hardware's slice header assumes (luch-h264e.h), a VUI with the colour and no reordering
/// (a decoder that would otherwise hold pictures back shows each at once).
pub fn sps_pps(width: u32, height: u32, init_qp: u8, color: Color) -> Vec<u8> {
    let (wmb, hmb) = (width.div_ceil(MB), height.div_ceil(MB));
    let (crop_r, crop_b) = ((wmb * MB - width) / 2, (hmb * MB - height) / 2);
    let mut out = Vec::new();
    let mut b = Bits::default();
    b.put(0x67, 8); // nal_ref_idc 3, SPS
    b.put(66, 8); // Baseline
    b.put(0xc0, 8); // constraint_set0/1: Constrained Baseline
    b.put(level(wmb * hmb), 8);
    b.ue(0); // seq_parameter_set_id
    b.ue(12); // log2_max_frame_num_minus4: the hardware's 16 bits
    b.ue(2); // pic_order_cnt_type: the hardware's
    b.ue(1); // max_num_ref_frames
    b.put(0, 1); // gaps_in_frame_num_value_allowed_flag
    b.ue(wmb - 1);
    b.ue(hmb - 1);
    b.put(1, 1); // frame_mbs_only_flag
    b.put(1, 1); // direct_8x8_inference_flag
    let crop = crop_r != 0 || crop_b != 0;
    b.put(crop as u32, 1);
    if crop {
        b.ue(0);
        b.ue(crop_r);
        b.ue(0);
        b.ue(crop_b);
    }
    b.put(1, 1); // vui_parameters_present_flag
    b.put(0, 1); // aspect_ratio_info_present_flag
    b.put(0, 1); // overscan_info_present_flag
    b.put(1, 1); // video_signal_type_present_flag
    b.put(5, 3); // video_format: unspecified
    let (full, primaries, transfer, matrix) = match color {
        Color::Bt709Full => (1, 1, 1, 1),
    };
    b.put(full, 1); // video_full_range_flag
    b.put(1, 1); // colour_description_present_flag
    b.put(primaries, 8);
    b.put(transfer, 8);
    b.put(matrix, 8);
    b.put(0, 1); // chroma_loc_info_present_flag
    b.put(0, 1); // timing_info_present_flag
    b.put(0, 1); // nal_hrd_parameters_present_flag
    b.put(0, 1); // vcl_hrd_parameters_present_flag
    b.put(0, 1); // pic_struct_present_flag
    b.put(1, 1); // bitstream_restriction_flag
    b.put(1, 1); // motion_vectors_over_pic_boundaries_flag
    b.ue(0); // max_bytes_per_pic_denom
    b.ue(0); // max_bits_per_mb_denom
             // The VEPU2's motion search reaches no further (ChromeOS's encoder says the same).
    b.ue(9); // log2_max_mv_length_horizontal
    b.ue(7); // log2_max_mv_length_vertical
    b.ue(0); // max_num_reorder_frames
    b.ue(1); // max_dec_frame_buffering
    b.nal(&mut out);

    let mut b = Bits::default();
    b.put(0x68, 8); // PPS
    b.ue(0); // pic_parameter_set_id
    b.ue(0); // seq_parameter_set_id
    b.put(0, 1); // entropy_coding_mode_flag: CAVLC
    b.put(0, 1); // bottom_field_pic_order_in_frame_present_flag
    b.ue(0); // num_slice_groups_minus1
    b.ue(0); // num_ref_idx_l0_default_active_minus1
    b.ue(0); // num_ref_idx_l1_default_active_minus1
    b.put(0, 1); // weighted_pred_flag
    b.put(0, 2); // weighted_bipred_idc
    b.se(init_qp as i32 - 26); // pic_init_qp_minus26
    b.se(0); // pic_init_qs_minus26
    b.se(0); // chroma_qp_index_offset
    b.put(1, 1); // deblocking_filter_control_present_flag: the hardware's
    b.put(0, 1); // constrained_intra_pred_flag
    b.put(0, 1); // redundant_pic_cnt_present_flag
    b.nal(&mut out);
    out
}

/// The least level whose frame size holds `mbs` macroblocks at 30 a second and more (3.1 for 720p, 4.0 for 1080p).
fn level(mbs: u32) -> u32 {
    match mbs {
        0..=1620 => 31,
        1621..=3600 => 32,
        _ => 40,
    }
}

// ---- Rate ----

/// The QP from picture to picture, for the stream's bit rate. A picture's bits go roughly as 1/Qstep, and Qstep
/// doubles every 6 QP, so `bits * 2^(qp/6)` is a picture's complexity whatever its QP: kept smoothed from the P
/// pictures, the next QP is the one at which that complexity spends the next picture's target. The target is the
/// rate's share less what went over (or under) in the last pictures, spread over a window; the step is held to a few
/// QP a picture. A still screen's credit is capped, so the first moving picture after it is not encoded too finely.
/// IDRs (only when asked for) at a slightly coarser QP and out of the model. The approach is informed by ChromeOS's
/// libvepu and Rockchip MPP (an R-Q model with a virtual buffer); much simpler, ours.
#[derive(Clone, Debug)]
pub struct Rate {
    /// Bits a picture at the rate.
    share: f64,
    /// Bits spent over the shares so far (negative: under).
    bucket: f64,
    /// Smoothed `bits * 2^(qp/6)` of P pictures; None before the first.
    complexity: Option<f64>,
    qp: u8,
}

/// The pictures a second the rate is shared over, from the caps' framerate. A variable one (0/1: the screen's
/// DMA-BUFs, the wlroots capture) is as many as a screen draws, 60: taken as 30, each picture's share was twice what
/// the bitrate allows and a moving screen went out at QP_MIN, far over the rate (22 Mbit/s for 720x1440 at 60 a
/// second), and the network lost what did not fit.
pub fn rate_fps(numer: i32, denom: i32) -> u32 {
    if numer > 0 && denom > 0 {
        ((numer / denom).max(1) as u32).min(120)
    } else {
        60
    }
}

pub const QP_MIN: u8 = 18;
pub const QP_MAX: u8 = 46;
const IDR_QP_OFFSET: u8 = 2;
/// Pictures over which the bucket is paid back.
const WINDOW: f64 = 15.0;
/// The most QP changes from one picture to the next.
const STEP: i32 = 4;
/// Bits a macroblock of a moving screen takes at QP 28 (measured on VEPU2: 720x1440, Sintel and a desktop).
const BITS_PER_MB_AT_28: f64 = 43.0;

fn qstep_scale(qp: f64) -> f64 {
    (qp / 6.0).exp2()
}

impl Rate {
    pub fn new(kbps: u32, fps: u32, mbs: u32) -> Rate {
        let share = (kbps.max(100) as f64 * 1000.0) / fps.clamp(1, 120) as f64;
        // Where to begin: the QP at which a typical picture of this size spends its share.
        let per_mb = share / mbs.max(1) as f64;
        let qp = 28.0 - 6.0 * (per_mb / BITS_PER_MB_AT_28).log2();
        Rate {
            share,
            bucket: 0.0,
            complexity: None,
            qp: qp.round().clamp(QP_MIN as f64, QP_MAX as f64) as u8,
        }
    }

    pub fn qp_for(&self, key: bool) -> u8 {
        if key {
            (self.qp + IDR_QP_OFFSET).min(QP_MAX)
        } else {
            self.qp
        }
    }

    /// pic_init_qp of the PPS: slices code their QP as a difference from it.
    pub fn init_qp(&self) -> u8 {
        26
    }

    /// A picture of `bytes` went out at `qp`.
    pub fn done(&mut self, bytes: u32, qp: u8, key: bool) {
        let bits = (bytes as f64 * 8.0).max(1.0);
        self.bucket = (self.bucket + bits - self.share).clamp(-2.0 * self.share, 10.0 * self.share);
        if key {
            return;
        }
        let c = bits * qstep_scale(qp as f64);
        let c = match self.complexity {
            Some(old) => 0.5 * old + 0.5 * c,
            None => c,
        };
        self.complexity = Some(c);
        let target = (self.share - self.bucket / WINDOW).max(self.share / 4.0);
        let want = 6.0 * (c / target).log2();
        let qp = (want.round() as i32).clamp(self.qp as i32 - STEP, self.qp as i32 + STEP);
        self.qp = qp.clamp(QP_MIN as i32, QP_MAX as i32) as u8;
    }

    /// A picture failed (its stream buffer full, most likely).
    pub fn failed(&mut self) {
        self.qp = (self.qp + 4).min(QP_MAX);
        self.bucket = 0.0;
    }
}

// ---- The GStreamer element ----

/// Registers `luchhantroh264enc` in this process (once).
pub fn register() -> bool {
    use gst::prelude::*;
    static DONE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DONE.get_or_init(|| {
        gst::Element::register(
            None,
            ELEMENT,
            gst::Rank::NONE,
            element::HantroH264Enc::static_type(),
        )
        .map_err(|e| eprintln!("[luchd] {ELEMENT}: not registered: {e}"))
        .is_ok()
    })
}

mod element {
    use gst::glib;
    use gst::prelude::*;
    use gst::subclass::prelude::*;
    use gst_video::prelude::*;
    use gst_video::subclass::prelude::*;
    use gstreamer as gst;
    use gstreamer_video as gst_video;
    use std::sync::Mutex;

    glib::wrapper! {
        pub struct HantroH264Enc(ObjectSubclass<imp::HantroH264Enc>)
            @extends gst_video::VideoEncoder, gst::Element, gst::Object;
    }

    mod imp {
        use super::*;

        #[derive(Clone, Copy)]
        struct Settings {
            kbps: u32,
            width: u32,
            height: u32,
            /// DMA-BUFs turned clockwise by this (0, 90, 270); -1: as the tags say.
            rotation: i32,
        }

        impl Default for Settings {
            fn default() -> Self {
                Settings {
                    kbps: 4000,
                    width: 0,
                    height: 0,
                    rotation: -1,
                }
            }
        }

        struct State {
            enc: crate::hantro::Encoder,
            info: gst_video::VideoInfo,
            /// For DMA-BUFs: the stride and turn the encoder was opened with.
            dmabuf: Option<(u32, u8)>,
            frames: u64,
            hw_us: u64,
            bytes: u64,
            qp_sum: u64,
        }

        /// A DMA-BUF stream's size and rate, the encoder opened at its first picture (its stride and turn known).
        #[derive(Clone, Copy)]
        struct DmaBufIn {
            width: u32,
            height: u32,
            fps: u32,
            framerate: gst::Fraction,
        }

        #[derive(Default)]
        pub struct HantroH264Enc {
            settings: Mutex<Settings>,
            state: Mutex<Option<State>>,
            dmabuf_in: Mutex<Option<DmaBufIn>>,
            /// The screen's turn as its tags say (ROTATE_*), for DMA-BUFs: the VPU turns them.
            rotate: Mutex<u8>,
        }

        impl HantroH264Enc {
            /// The output's caps at the encoder's size, negotiated.
            fn negotiate_out(
                &self,
                (w, h): (u32, u32),
                framerate: gst::Fraction,
                state: Option<
                    &gst_video::VideoCodecState<'static, gst_video::video_codec_state::Readable>,
                >,
            ) -> Result<(), gst::LoggableError> {
                let caps = gst::Caps::builder("video/x-h264")
                    .field("stream-format", "byte-stream")
                    .field("alignment", "au")
                    .field("profile", "constrained-baseline")
                    .field("width", w as i32)
                    .field("height", h as i32)
                    .field("framerate", framerate)
                    .field("pixel-aspect-ratio", gst::Fraction::new(1, 1))
                    .build();
                let obj = self.obj();
                let out = obj
                    .set_output_state(caps, state)
                    .map_err(|_| gst::loggable_error!(gst::CAT_RUST, "output state"))?;
                obj.negotiate(out)
                    .map_err(|_| gst::loggable_error!(gst::CAT_RUST, "not negotiated"))?;
                // One picture in it at a time, encoded at once: no latency of its own beyond a picture's time.
                obj.set_latency(
                    gst::ClockTime::ZERO,
                    Some(gst::ClockTime::from_mseconds(33)),
                );
                Ok(())
            }

            /// Encodes a DMA-BUF picture, the encoder (re)opened for its stride and the screen's turn.
            fn encode_dmabuf(
                &self,
                d: DmaBufIn,
                input: &gst::BufferRef,
                force: bool,
            ) -> Result<crate::hantro::Coded, std::io::Error> {
                use gstreamer_allocators::DmaBufMemory;
                let bad =
                    |m: &str| std::io::Error::new(std::io::ErrorKind::InvalidInput, m.to_string());
                let fd = (input.n_memory() == 1)
                    .then(|| input.peek_memory(0))
                    .and_then(|m| m.downcast_memory_ref::<DmaBufMemory>().map(|m| m.fd()))
                    .ok_or_else(|| bad("a picture that is not one DMA-BUF"))?;
                let stride = input
                    .meta::<gst_video::VideoMeta>()
                    .and_then(|m| m.stride().first().copied())
                    .map_or(d.width * 4, |s| s as u32);
                let rotate = match self.settings.lock().unwrap().rotation {
                    90 => crate::hantro::ROTATE_CW,
                    270 => crate::hantro::ROTATE_CCW,
                    0 => crate::hantro::ROTATE_NONE,
                    _ => *self.rotate.lock().unwrap(),
                };
                let mut st = self.state.lock().unwrap();
                if st.as_ref().and_then(|s| s.dmabuf) != Some((stride, rotate)) {
                    let node =
                        crate::hantro::device().ok_or_else(|| bad("no luch-hantro-enc device"))?;
                    let kbps = self.settings.lock().unwrap().kbps;
                    let old = st.take();
                    drop(old);
                    let enc = crate::hantro::Encoder::open_dmabuf(
                        &node, d.width, d.height, stride, rotate, kbps, d.fps,
                    )
                    .map_err(|e| {
                        std::io::Error::other(format!("{}: {e}", crate::hantro::NO_SUCH_DMABUF))
                    })?;
                    let size = enc.size();
                    let info = gst_video::VideoInfo::builder(
                        gst_video::VideoFormat::Bgrx,
                        d.width,
                        d.height,
                    )
                    .build()
                    .map_err(|_| bad("video info"))?;
                    *st = Some(State {
                        enc,
                        info,
                        dmabuf: Some((stride, rotate)),
                        frames: 0,
                        hw_us: 0,
                        bytes: 0,
                        qp_sum: 0,
                    });
                    drop(st);
                    eprintln!(
                        "[luchd] {}: the screen's DMA-BUFs straight into the VPU, {}x{} (rows of {} bytes){}",
                        crate::hantro::ELEMENT,
                        d.width,
                        d.height,
                        stride,
                        match rotate {
                            crate::hantro::ROTATE_CW => ", turned clockwise",
                            crate::hantro::ROTATE_CCW => ", turned counter-clockwise",
                            _ => "",
                        }
                    );
                    self.negotiate_out(size, d.framerate, None)
                        .map_err(|e| std::io::Error::other(e.to_string()))?;
                    st = self.state.lock().unwrap();
                }
                let s = st.as_mut().ok_or_else(|| bad("no encoder"))?;
                let first = s.frames == 0;
                let c = s.enc.encode_dmabuf(fd, force).map_err(|e| {
                    // The first picture refused (its import): the frames in memory may do.
                    if first && e.kind() != std::io::ErrorKind::WouldBlock {
                        std::io::Error::other(format!("{}: {e}", crate::hantro::NO_SUCH_DMABUF))
                    } else {
                        e
                    }
                })?;
                s.frames += 1;
                s.hw_us += c.hw_us as u64;
                s.bytes += c.data.len() as u64;
                s.qp_sum += c.qp as u64;
                Ok(c)
            }
        }

        #[glib::object_subclass]
        impl ObjectSubclass for HantroH264Enc {
            const NAME: &'static str = "LuchHantroH264Enc";
            type Type = super::HantroH264Enc;
            type ParentType = gst_video::VideoEncoder;
        }

        impl ObjectImpl for HantroH264Enc {
            fn properties() -> &'static [glib::ParamSpec] {
                static P: std::sync::OnceLock<Vec<glib::ParamSpec>> = std::sync::OnceLock::new();
                P.get_or_init(|| {
                    vec![
                        glib::ParamSpecUInt::builder("bitrate")
                            .nick("Bit rate")
                            .blurb("kbit/s")
                            .minimum(100)
                            .maximum(100_000)
                            .default_value(4000)
                            .build(),
                        glib::ParamSpecUInt::builder("width")
                            .blurb(
                                "the stream's width, the picture in its middle (0: the picture's)",
                            )
                            .maximum(crate::hantro::MAX_SIDE)
                            .build(),
                        glib::ParamSpecUInt::builder("height")
                            .blurb("the stream's height (0: the picture's)")
                            .maximum(crate::hantro::MAX_SIDE)
                            .build(),
                        glib::ParamSpecInt::builder("rotation")
                            .blurb("DMA-BUFs turned clockwise by 0, 90 or 270 degrees (-1: as the tags say)")
                            .minimum(-1)
                            .maximum(270)
                            .default_value(-1)
                            .build(),
                    ]
                })
            }

            fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
                let mut s = self.settings.lock().unwrap();
                if pspec.name() == "rotation" {
                    s.rotation = value.get::<i32>().unwrap_or(-1);
                    return;
                }
                let v = value.get::<u32>().unwrap_or(0);
                match pspec.name() {
                    "bitrate" => s.kbps = v,
                    "width" => s.width = v,
                    "height" => s.height = v,
                    _ => {}
                }
            }

            fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
                let s = self.settings.lock().unwrap();
                match pspec.name() {
                    "bitrate" => s.kbps.to_value(),
                    "width" => s.width.to_value(),
                    "rotation" => s.rotation.to_value(),
                    _ => s.height.to_value(),
                }
            }
        }

        impl GstObjectImpl for HantroH264Enc {}

        impl ElementImpl for HantroH264Enc {
            fn metadata() -> Option<&'static gst::subclass::ElementMetadata> {
                static M: std::sync::OnceLock<gst::subclass::ElementMetadata> =
                    std::sync::OnceLock::new();
                Some(M.get_or_init(|| {
                    gst::subclass::ElementMetadata::new(
                        "Luch H.264 on RK3399 VEPU2",
                        "Codec/Encoder/Video/Hardware",
                        "H.264 through luch-hantro-enc",
                        "Luch",
                    )
                }))
            }

            fn pad_templates() -> &'static [gst::PadTemplate] {
                static T: std::sync::OnceLock<Vec<gst::PadTemplate>> = std::sync::OnceLock::new();
                T.get_or_init(|| {
                    let side = gst::IntRange::new(
                        super::super::MIN_SIDE as i32,
                        super::super::MAX_SIDE as i32,
                    );
                    let mut sink = gst::Caps::builder("video/x-raw")
                        .field("format", "BGRx")
                        .field("width", side)
                        .field("height", side)
                        .build();
                    // Linear XRGB DMA-BUFs (a compositor's screen), read by the VPU where they are.
                    sink.get_mut().unwrap().append(
                        gst::Caps::builder("video/x-raw")
                            .features(["memory:DMABuf"])
                            .field("format", "DMA_DRM")
                            .field("drm-format", "XR24")
                            .field("width", side)
                            .field("height", side)
                            .build(),
                    );
                    let src = gst::Caps::builder("video/x-h264")
                        .field("stream-format", "byte-stream")
                        .field("alignment", "au")
                        .field("profile", "constrained-baseline")
                        .build();
                    vec![
                        gst::PadTemplate::new(
                            "sink",
                            gst::PadDirection::Sink,
                            gst::PadPresence::Always,
                            &sink,
                        )
                        .unwrap(),
                        gst::PadTemplate::new(
                            "src",
                            gst::PadDirection::Src,
                            gst::PadPresence::Always,
                            &src,
                        )
                        .unwrap(),
                    ]
                })
            }
        }

        impl VideoEncoderImpl for HantroH264Enc {
            fn stop(&self) -> Result<(), gst::ErrorMessage> {
                if let Some(s) = self.state.lock().unwrap().take() {
                    if s.frames > 0 {
                        eprintln!(
                            "[luchd] {}: {} pictures, {:.1} ms each on the VPU, {} kB, QP {:.1} on average",
                            crate::hantro::ELEMENT,
                            s.frames,
                            s.hw_us as f64 / s.frames as f64 / 1000.0,
                            s.bytes / 1000,
                            s.qp_sum as f64 / s.frames as f64
                        );
                    }
                }
                Ok(())
            }

            fn set_format(
                &self,
                state: &gst_video::VideoCodecState<'static, gst_video::video_codec_state::Readable>,
            ) -> Result<(), gst::LoggableError> {
                let info = state.info();
                let s = *self.settings.lock().unwrap();
                let (w, h) = (
                    if s.width > 0 { s.width } else { info.width() },
                    if s.height > 0 {
                        s.height
                    } else {
                        info.height()
                    },
                );
                let fps = info.fps();
                let fps_n = crate::hantro::rate_fps(fps.numer(), fps.denom());
                let framerate = if fps.numer() > 0 {
                    fps
                } else {
                    gst::Fraction::new(0, 1)
                };
                let dmabuf = state
                    .caps()
                    .and_then(|c| c.features(0).map(|f| f.contains("memory:DMABuf")))
                    .unwrap_or(false);
                if dmabuf {
                    *self.dmabuf_in.lock().unwrap() = Some(DmaBufIn {
                        width: info.width(),
                        height: info.height(),
                        fps: fps_n.min(60),
                        framerate,
                    });
                    // Opened at the first picture, when its stride and the screen's turn are known.
                    self.state.lock().unwrap().take();
                    return Ok(());
                }
                *self.dmabuf_in.lock().unwrap() = None;
                let mut st = self.state.lock().unwrap();
                // The same size again (a turn of the screen keeps the stream's): the encoder goes on, the picture
                // is placed anew.
                if let Some(x) = st.as_mut().filter(|x| x.enc.size() == (w & !1, h & !1)) {
                    x.info = info.clone();
                    return Ok(());
                }
                let node = crate::hantro::device().ok_or_else(|| {
                    gst::loggable_error!(gst::CAT_RUST, "no luch-hantro-enc device")
                })?;
                let enc = crate::hantro::Encoder::open(&node, w, h, s.kbps, fps_n.min(60))
                    .map_err(|e| gst::loggable_error!(gst::CAT_RUST, "the VPU: {}", e))?;
                let (ew, eh) = enc.size();
                *st = Some(State {
                    enc,
                    info: info.clone(),
                    dmabuf: None,
                    frames: 0,
                    hw_us: 0,
                    bytes: 0,
                    qp_sum: 0,
                });
                drop(st);
                self.negotiate_out((ew, eh), framerate, Some(state))
            }

            fn sink_event(&self, event: gst::Event) -> bool {
                // The screen's turn, for DMA-BUFs (in memory a converter has turned the picture before).
                if let gst::EventView::Tag(t) = event.view() {
                    if let Some(o) = t.tag().get::<gst::tags::ImageOrientation>() {
                        let r = match o.get() {
                            "rotate-90" => Some(crate::hantro::ROTATE_CW),
                            "rotate-270" => Some(crate::hantro::ROTATE_CCW),
                            "rotate-0" => Some(crate::hantro::ROTATE_NONE),
                            _ => None,
                        };
                        if let Some(r) = r {
                            *self.rotate.lock().unwrap() = r;
                        }
                    }
                }
                self.parent_sink_event(event)
            }

            fn handle_frame(
                &self,
                mut frame: gst_video::VideoCodecFrame,
            ) -> Result<gst::FlowSuccess, gst::FlowError> {
                let obj = self.obj();
                let force = frame
                    .flags()
                    .contains(gst_video::VideoCodecFrameFlags::FORCE_KEYFRAME);
                let dmabuf_in = *self.dmabuf_in.lock().unwrap();
                if let Some(d) = dmabuf_in {
                    let input = frame.input_buffer_owned().ok_or(gst::FlowError::Error)?;
                    return match self.encode_dmabuf(d, input.as_ref(), force) {
                        Ok(c) => {
                            if c.key {
                                frame.set_flags(gst_video::VideoCodecFrameFlags::SYNC_POINT);
                            }
                            frame.set_output_buffer(gst::Buffer::from_mut_slice(c.data));
                            obj.finish_frame(frame)
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            eprintln!("[luchd] {}: a picture dropped: {e}", crate::hantro::ELEMENT);
                            obj.finish_frame(frame)
                        }
                        Err(e) => {
                            gst::element_imp_error!(self, gst::StreamError::Encode, ["{}", e]);
                            Err(gst::FlowError::Error)
                        }
                    };
                }
                let mut st = self.state.lock().unwrap();
                let st = st.as_mut().ok_or(gst::FlowError::NotNegotiated)?;
                let info = st.info.clone();
                let input = frame.input_buffer_owned().ok_or(gst::FlowError::Error)?;
                let vf = gst_video::VideoFrameRef::from_buffer_ref_readable(input.as_ref(), &info)
                    .map_err(|_| gst::FlowError::Error)?;
                let pic = crate::hantro::Picture {
                    data: vf.plane_data(0).map_err(|_| gst::FlowError::Error)?,
                    stride: vf.plane_stride()[0] as usize,
                    width: info.width(),
                    height: info.height(),
                };
                match st.enc.encode(&pic, force) {
                    Ok(c) => {
                        st.frames += 1;
                        st.hw_us += c.hw_us as u64;
                        st.bytes += c.data.len() as u64;
                        st.qp_sum += c.qp as u64;
                        if c.key {
                            frame.set_flags(gst_video::VideoCodecFrameFlags::SYNC_POINT);
                        }
                        frame.set_output_buffer(gst::Buffer::from_mut_slice(c.data));
                        drop(vf);
                        obj.finish_frame(frame)
                    }
                    // One picture lost: the next is an IDR.
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        eprintln!("[luchd] {}: a picture dropped: {e}", crate::hantro::ELEMENT);
                        drop(vf);
                        obj.finish_frame(frame)
                    }
                    Err(e) => {
                        drop(vf);
                        gst::element_imp_error!(self, gst::StreamError::Encode, ["{}", e]);
                        Err(gst::FlowError::Error)
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_module_from_0_4_turns() {
        assert!(module_version_turns("0.4-luch-h264e"));
        assert!(module_version_turns("0.10-luch-h264e"));
        assert!(module_version_turns("1.0-luch-h264e"));
        assert!(!module_version_turns("0.3-luch-h264e"));
        assert!(!module_version_turns(""));
    }

    #[test]
    fn a_dmabuf_the_vpu_cannot_read_is_refused_before_the_device() {
        let nowhere = std::path::Path::new("/nonexistent/video");
        let refused = |w, h, stride, rotate| {
            Encoder::open_dmabuf(nowhere, w, h, stride, rotate, 4000, 30)
                .err()
                .map(|e| e.kind())
        };
        // Not whole macroblocks, a short or odd stride, a turned side over the VPU's most.
        assert_eq!(
            refused(720, 1436, 2880, ROTATE_CW),
            Some(io::ErrorKind::InvalidInput)
        );
        assert_eq!(
            refused(720, 1440, 2000, ROTATE_CW),
            Some(io::ErrorKind::InvalidInput)
        );
        assert_eq!(
            refused(720, 1440, 2900, ROTATE_CW),
            Some(io::ErrorKind::InvalidInput)
        );
        assert_eq!(
            refused(1088, 2400, 4352, ROTATE_CW),
            Some(io::ErrorKind::InvalidInput)
        );
        // A good one gets as far as the device.
        assert_eq!(
            refused(720, 1440, 2880, ROTATE_CW),
            Some(io::ErrorKind::NotFound)
        );
    }

    /// Reads back what Bits wrote (emulation prevention removed).
    struct Reader<'a> {
        b: &'a [u8],
        n: usize,
    }

    impl Reader<'_> {
        fn bit(&mut self) -> u32 {
            let v = (self.b[self.n / 8] >> (7 - self.n % 8)) & 1;
            self.n += 1;
            v as u32
        }
        fn u(&mut self, len: u32) -> u32 {
            (0..len).fold(0, |a, _| (a << 1) | self.bit())
        }
        fn ue(&mut self) -> u32 {
            let mut z = 0;
            while self.bit() == 0 {
                z += 1;
            }
            (1 << z) - 1 + self.u(z)
        }
        fn se(&mut self) -> i32 {
            let k = self.ue() as i32;
            if k % 2 == 1 {
                (k + 1) / 2
            } else {
                -k / 2
            }
        }
    }

    fn nals(s: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let mut i = 0;
        let mut starts = Vec::new();
        while i + 4 <= s.len() {
            if s[i..i + 4] == [0, 0, 0, 1] {
                starts.push(i + 4);
                i += 4;
            } else {
                i += 1;
            }
        }
        for (k, &st) in starts.iter().enumerate() {
            let end = starts.get(k + 1).map_or(s.len(), |n| n - 4);
            let mut rbsp = Vec::new();
            let mut zeros = 0;
            for &b in &s[st..end] {
                if zeros >= 2 && b == 3 {
                    zeros = 0;
                    continue;
                }
                rbsp.push(b);
                zeros = if b == 0 { zeros + 1 } else { 0 };
            }
            out.push(rbsp);
        }
        out
    }

    #[test]
    fn v4l2_structs_are_the_kernels() {
        // linux/videodev2.h on aarch64 and x86_64.
        assert_eq!(std::mem::size_of::<Capability>(), 104);
        assert_eq!(std::mem::size_of::<FmtDesc>(), 64);
        assert_eq!(std::mem::size_of::<Format>(), 208);
        assert_eq!(std::mem::size_of::<PixFormatMplane>(), 192);
        assert_eq!(std::mem::size_of::<RequestBuffers>(), 20);
        assert_eq!(std::mem::size_of::<Buffer>(), 88);
        assert_eq!(std::mem::size_of::<Plane>(), 64);
        assert_eq!(std::mem::size_of::<ExtControl>(), 20);
        assert_eq!(std::mem::size_of::<ExtControls>(), 32);
        assert_eq!(std::mem::offset_of!(Buffer, sequence), 56);
        assert_eq!(std::mem::offset_of!(Buffer, m), 64);
        assert_eq!(std::mem::offset_of!(Buffer, request_fd), 80);
        assert_eq!(QUERYCAP, 0x80685600);
        assert_eq!(S_FMT, 0xc0d05605);
        assert_eq!(QBUF, 0xc058560f);
        assert_eq!(DQBUF, 0xc0585611);
        assert_eq!(S_EXT_CTRLS, 0xc0205648);
        assert_eq!(STREAMON, 0x40045612);
        // luch-h264e.h's.
        assert_eq!(std::mem::size_of::<Params>(), 160);
        assert_eq!(std::mem::size_of::<Feedback>(), 104);
        assert_eq!(std::mem::offset_of!(Params, frame_num), 20);
        assert_eq!(std::mem::offset_of!(Params, cp_distance_mbs), 24);
        assert_eq!(CID_PARAMS, 0x00992800);
        assert_eq!(PIX_FMT_LUCH_H264, 0x3436484c);
        assert_eq!(PIX_FMT_XRGB32, 0x34325842);
    }

    #[test]
    fn sps_says_size_crop_and_full_range_bt709() {
        for (w, h) in [(1280u32, 720u32), (1920, 1080), (720, 1440), (1366, 768)] {
            let s = sps_pps(w, h, 26, Color::Bt709Full);
            let n = nals(&s);
            assert_eq!(n.len(), 2, "SPS and PPS");
            let mut r = Reader { b: &n[0], n: 0 };
            assert_eq!(r.u(8), 0x67);
            assert_eq!(r.u(8), 66);
            assert_eq!(r.u(8), 0xc0);
            let lvl = r.u(8);
            assert!(lvl >= 31 && lvl <= 40);
            assert_eq!(r.ue(), 0);
            assert_eq!(r.ue(), 12);
            assert_eq!(r.ue(), 2);
            assert_eq!(r.ue(), 1);
            assert_eq!(r.bit(), 0);
            let (wmb, hmb) = (r.ue() + 1, r.ue() + 1);
            assert_eq!((wmb, hmb), (w.div_ceil(16), h.div_ceil(16)));
            assert_eq!(r.bit(), 1);
            assert_eq!(r.bit(), 1);
            let (mut cw, mut ch) = (wmb * 16, hmb * 16);
            if r.bit() == 1 {
                let (l, rr, t, b) = (r.ue(), r.ue(), r.ue(), r.ue());
                cw -= 2 * (l + rr);
                ch -= 2 * (t + b);
            }
            assert_eq!((cw, ch), (w, h), "cropped to the picture");
            assert_eq!(r.bit(), 1, "VUI");
            assert_eq!(r.bit(), 0);
            assert_eq!(r.bit(), 0);
            assert_eq!(r.bit(), 1, "video_signal_type");
            assert_eq!(r.u(3), 5);
            assert_eq!(r.bit(), 1, "full range");
            assert_eq!(r.bit(), 1);
            assert_eq!((r.u(8), r.u(8), r.u(8)), (1, 1, 1), "BT.709");
            assert_eq!(r.u(5), 0);
            assert_eq!(r.bit(), 1, "bitstream_restriction");
            assert_eq!(r.bit(), 1);
            assert_eq!((r.ue(), r.ue(), r.ue(), r.ue()), (0, 0, 9, 7));
            assert_eq!(r.ue(), 0, "no reordering");
            assert_eq!(r.ue(), 1);
            assert_eq!(r.bit(), 1, "stop bit");

            let mut r = Reader { b: &n[1], n: 0 };
            assert_eq!(r.u(8), 0x68);
            assert_eq!((r.ue(), r.ue()), (0, 0));
            assert_eq!(r.u(2), 0, "CAVLC");
            assert_eq!((r.ue(), r.ue(), r.ue()), (0, 0, 0));
            assert_eq!(r.u(3), 0);
            assert_eq!(r.se(), 0, "pic_init_qp 26");
            assert_eq!((r.se(), r.se()), (0, 0));
            assert_eq!(r.bit(), 1, "deblocking_filter_control_present");
            assert_eq!(r.u(2), 0);
        }
    }

    #[test]
    fn headers_keep_no_start_code_inside() {
        // Emulation prevention: within a NAL unit no 00 00 0x (x <= 3), whatever the size and QP.
        for w in (96..=1920).step_by(8) {
            for qp in [QP_MIN, 26, QP_MAX] {
                let s = sps_pps(w, 1080, qp, Color::Bt709Full);
                assert_eq!(&s[..4], &[0, 0, 0, 1]);
                let second = (4..s.len() - 4)
                    .find(|&i| s[i..i + 4] == [0, 0, 0, 1])
                    .unwrap();
                for body in [&s[4..second], &s[second + 4..]] {
                    assert!(
                        !body.windows(3).any(|x| x[0] == 0 && x[1] == 0 && x[2] <= 3),
                        "width {w} qp {qp}"
                    );
                    assert_ne!(*body.last().unwrap(), 0, "ends with its stop bit");
                }
            }
        }
    }

    #[test]
    fn level_holds_the_picture() {
        assert_eq!(level(80 * 45), 32);
        assert_eq!(level(45 * 90), 40);
        assert_eq!(level(40 * 23), 31);
    }

    /// A picture's bits at `qp` for a content of `c` (the model's own law, with some noise left to the tests).
    fn bits_at(c: f64, qp: u8) -> u32 {
        (c / qstep_scale(qp as f64) / 8.0) as u32
    }

    #[test]
    fn rate_begins_where_the_size_spends_its_share() {
        let r = Rate::new(4000, 30, 80 * 45);
        assert!(
            (27..=31).contains(&r.qp_for(false)),
            "720p at 4 Mbit/s: {}",
            r.qp_for(false)
        );
        let r = Rate::new(500, 30, 120 * 68);
        assert!(r.qp_for(false) > 36, "1080p at 0.5 Mbit/s: coarse");
        let r = Rate::new(20000, 30, 40 * 23);
        assert_eq!(r.qp_for(false), QP_MIN);
    }

    #[test]
    fn rate_settles_on_the_share() {
        let mut r = Rate::new(4000, 30, 3600);
        let share = 4000.0 * 1000.0 / 30.0;
        // A content that at the start QP would take 3x its share.
        let c = 3.0 * share * qstep_scale(r.qp_for(false) as f64);
        let mut last = Vec::new();
        for _ in 0..60 {
            let qp = r.qp_for(false);
            let b = bits_at(c, qp);
            r.done(b, qp, false);
            last.push(b as f64 * 8.0);
        }
        let avg: f64 = last[30..].iter().sum::<f64>() / 30.0;
        assert!((avg / share - 1.0).abs() < 0.2, "{avg} vs {share}");
    }

    #[test]
    fn rate_steps_are_bounded_and_held_to_the_range() {
        let mut r = Rate::new(4000, 30, 3600);
        let q0 = r.qp_for(false);
        r.done(1_000_000, q0, false);
        assert_eq!(r.qp_for(false), q0 + STEP as u8);
        for _ in 0..50 {
            let qp = r.qp_for(false);
            r.done(1_000_000, qp, false);
        }
        assert_eq!(r.qp_for(false), QP_MAX);
        assert_eq!(r.qp_for(true), QP_MAX);
        for _ in 0..50 {
            let qp = r.qp_for(false);
            r.done(10, qp, false);
        }
        assert_eq!(r.qp_for(false), QP_MIN);
    }

    #[test]
    fn a_variable_framerate_is_shared_over_a_screens_60() {
        assert_eq!(rate_fps(0, 1), 60);
        assert_eq!(rate_fps(30, 1), 30);
        assert_eq!(rate_fps(30000, 1001), 29);
        // A moving 720x1440 screen at 60 a second and 8 Mbit/s settles near its share, not at QP_MIN.
        let mut r = Rate::new(8_000, rate_fps(0, 1), 45 * 90);
        for _ in 0..120 {
            let qp = r.qp_for(false);
            // bits a moving picture of 4050 macroblocks takes at `qp` (BITS_PER_MB_AT_28 halving per 6 QP)
            let bits = 4050.0 * BITS_PER_MB_AT_28 * 1.6 * (-(qp as f64 - 28.0) / 6.0).exp2();
            r.done((bits / 8.0) as u32, qp, false);
        }
        assert!(r.qp_for(false) > QP_MIN + 6, "QP {}", r.qp_for(false));
    }

    #[test]
    fn rate_leaves_idrs_out_of_the_model() {
        let mut r = Rate::new(2000, 30, 3600);
        let qp = r.qp_for(false);
        r.done(200_000, qp + IDR_QP_OFFSET, true);
        assert_eq!(r.qp_for(false), qp, "an IDR moves no QP");
        assert_eq!(r.qp_for(true), qp + IDR_QP_OFFSET);
    }

    #[test]
    fn a_still_screen_does_not_bank_credit() {
        let mut r = Rate::new(4000, 30, 3600);
        for _ in 0..1000 {
            let qp = r.qp_for(false);
            r.done(50, qp, false);
        }
        assert!(r.bucket >= -2.0 * r.share);
        assert_eq!(r.qp_for(false), QP_MIN);
        // Motion after it: coarser at once.
        let qp = r.qp_for(false);
        r.done(bits_at(4.0 * r.share * qstep_scale(30.0), qp), qp, false);
        assert_eq!(r.qp_for(false), QP_MIN + STEP as u8);
    }

    #[test]
    fn a_failed_picture_goes_coarser() {
        let mut r = Rate::new(4000, 30, 3600);
        let q = r.qp_for(false);
        r.failed();
        assert_eq!(r.qp_for(false), q + 4);
    }

    /// On a device with luch-hantro-enc only (LUCH_HANTRO_LIVE=out.h264): a test picture through the element into a
    /// file, for a decoder to check.
    #[test]
    #[ignore]
    fn live_element_encodes() {
        use gst::prelude::*;
        let Ok(out) = std::env::var("LUCH_HANTRO_LIVE") else {
            return;
        };
        gst::init().unwrap();
        assert!(register());
        assert!(device().is_some(), "no LH64 device");
        let desc = format!(
            "videotestsrc is-live=true num-buffers=90 pattern=smpte ! video/x-raw,format=BGRx,width=1280,height=640,framerate=30/1 \
             ! {ELEMENT} name=venc width=1280 height=720 bitrate=3000 \
             ! video/x-h264,stream-format=byte-stream,alignment=au ! filesink location={out}"
        );
        let p = gst::parse::launch(&desc).unwrap();
        p.set_state(gst::State::Playing).unwrap();
        let bus = p.bus().unwrap();
        let mut keys = 0;
        let pad = p
            .downcast_ref::<gst::Bin>()
            .unwrap()
            .by_name("venc")
            .unwrap()
            .static_pad("src")
            .unwrap();
        let k = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let k2 = k.clone();
        pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            if let Some(b) = info.buffer() {
                if !b.flags().contains(gst::BufferFlags::DELTA_UNIT) {
                    k2.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            }
            gst::PadProbeReturn::Ok
        });
        // A keyframe asked for in the middle.
        let venc = p
            .downcast_ref::<gst::Bin>()
            .unwrap()
            .by_name("venc")
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1500));
        venc.send_event(
            gstreamer_video::UpstreamForceKeyUnitEvent::builder()
                .all_headers(true)
                .build(),
        );
        for msg in bus.iter_timed(gst::ClockTime::from_seconds(20)) {
            match msg.view() {
                gst::MessageView::Eos(..) => break,
                gst::MessageView::Error(e) => panic!("{}", e.error()),
                _ => {}
            }
        }
        p.set_state(gst::State::Null).unwrap();
        keys += k.load(std::sync::atomic::Ordering::Relaxed);
        assert!(keys >= 2, "the first and the asked-for keyframe: {keys}");
    }
}
