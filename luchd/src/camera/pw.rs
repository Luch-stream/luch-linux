//! A camera and a microphone as PipeWire nodes: `Video/Source` and `Audio/Source` streams that every program sees
//! as a webcam and a microphone (through the camera portal too), with no kernel module. libpipewire is opened at run
//! time, as libopus is in luch-recv: nothing more to build with, and a system without PipeWire runs luchd as before,
//! without this.
//!
//! A node is there as long as its `Node` lives. PipeWire tells when somebody uses it: the stream goes from paused to
//! streaming when a program links to it, and back some seconds after the last one left (the session manager suspends
//! an idle node). That is when the phone is asked for its camera, and told to stop (camera/mod.rs).
//!
//! The picture is I420 at the node's fixed size and rate; the node drives its own graph (a camera has no clock but
//! its frames), one cycle a frame. The sound is S16 at 48 kHz, pulled by the graph a quantum at a time.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

// ---------- SPA pods, as spa/pod/builder.h writes them ----------

const SPA_TYPE_ID: u32 = 3;
const SPA_TYPE_INT: u32 = 4;
const SPA_TYPE_RECTANGLE: u32 = 10;
const SPA_TYPE_FRACTION: u32 = 11;
const SPA_TYPE_ARRAY: u32 = 13;
const SPA_TYPE_OBJECT: u32 = 15;
const SPA_TYPE_CHOICE: u32 = 19;
const SPA_TYPE_OBJECT_FORMAT: u32 = 0x40003;
const SPA_TYPE_OBJECT_PARAM_BUFFERS: u32 = 0x40004;
const SPA_TYPE_OBJECT_PARAM_META: u32 = 0x40005;
const SPA_PARAM_ENUM_FORMAT: u32 = 3;
const SPA_PARAM_FORMAT: u32 = 4;
const SPA_PARAM_BUFFERS: u32 = 5;
const SPA_PARAM_META: u32 = 6;
const SPA_FORMAT_MEDIA_TYPE: u32 = 1;
const SPA_FORMAT_MEDIA_SUBTYPE: u32 = 2;
const SPA_FORMAT_AUDIO_FORMAT: u32 = 0x10001;
const SPA_FORMAT_AUDIO_RATE: u32 = 0x10003;
const SPA_FORMAT_AUDIO_CHANNELS: u32 = 0x10004;
const SPA_FORMAT_AUDIO_POSITION: u32 = 0x10005;
const SPA_FORMAT_VIDEO_FORMAT: u32 = 0x20001;
const SPA_FORMAT_VIDEO_SIZE: u32 = 0x20003;
const SPA_FORMAT_VIDEO_FRAMERATE: u32 = 0x20004;
const SPA_MEDIA_TYPE_AUDIO: u32 = 1;
const SPA_MEDIA_TYPE_VIDEO: u32 = 2;
const SPA_MEDIA_SUBTYPE_RAW: u32 = 1;
const SPA_VIDEO_FORMAT_I420: u32 = 2;
const SPA_AUDIO_FORMAT_S16_LE: u32 = 259;
const SPA_AUDIO_CHANNEL_MONO: u32 = 2;
const SPA_AUDIO_CHANNEL_FL: u32 = 3;
const SPA_AUDIO_CHANNEL_FR: u32 = 4;
const SPA_PARAM_BUFFERS_BUFFERS: u32 = 1;
const SPA_PARAM_BUFFERS_BLOCKS: u32 = 2;
const SPA_PARAM_BUFFERS_SIZE: u32 = 3;
const SPA_PARAM_BUFFERS_STRIDE: u32 = 4;
const SPA_PARAM_BUFFERS_DATA_TYPE: u32 = 6;
const SPA_PARAM_META_TYPE: u32 = 1;
const SPA_PARAM_META_SIZE: u32 = 2;
const SPA_META_HEADER: u32 = 1;
const SPA_DATA_MEM_PTR: u32 = 1;
const SPA_DATA_MEM_FD: u32 = 2;
const SPA_CHOICE_RANGE: u32 = 1;
const SPA_CHOICE_FLAGS: u32 = 4;

fn words(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|w| w.to_ne_bytes()).collect()
}

/// A pod: its size, its type, its body padded to 8 bytes.
fn pod(kind: u32, body: &[u8]) -> Vec<u8> {
    let mut out = words(&[body.len() as u32, kind]);
    out.extend_from_slice(body);
    out.resize(out.len().next_multiple_of(8), 0);
    out
}

fn id(v: u32) -> Vec<u8> {
    pod(SPA_TYPE_ID, &words(&[v]))
}

fn int(v: i32) -> Vec<u8> {
    pod(SPA_TYPE_INT, &words(&[v as u32]))
}

fn rectangle(w: u32, h: u32) -> Vec<u8> {
    pod(SPA_TYPE_RECTANGLE, &words(&[w, h]))
}

fn fraction(num: u32, denom: u32) -> Vec<u8> {
    pod(SPA_TYPE_FRACTION, &words(&[num, denom]))
}

fn id_array(v: &[u32]) -> Vec<u8> {
    let mut body = words(&[4, SPA_TYPE_ID]);
    body.extend(words(v));
    pod(SPA_TYPE_ARRAY, &body)
}

/// Ints to choose from: a range is default, least, most; flags are one value.
fn int_choice(kind: u32, v: &[i32]) -> Vec<u8> {
    let mut body = words(&[kind, 0, 4, SPA_TYPE_INT]);
    body.extend(v.iter().flat_map(|w| w.to_ne_bytes()));
    pod(SPA_TYPE_CHOICE, &body)
}

fn object(kind: u32, id: u32, props: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut body = words(&[kind, id]);
    for (key, value) in props {
        body.extend(words(&[*key, 0]));
        body.extend_from_slice(value);
    }
    pod(SPA_TYPE_OBJECT, &body)
}

fn video_format(width: u32, height: u32, fps: u32) -> Vec<u8> {
    object(
        SPA_TYPE_OBJECT_FORMAT,
        SPA_PARAM_ENUM_FORMAT,
        &[
            (SPA_FORMAT_MEDIA_TYPE, id(SPA_MEDIA_TYPE_VIDEO)),
            (SPA_FORMAT_MEDIA_SUBTYPE, id(SPA_MEDIA_SUBTYPE_RAW)),
            (SPA_FORMAT_VIDEO_FORMAT, id(SPA_VIDEO_FORMAT_I420)),
            (SPA_FORMAT_VIDEO_SIZE, rectangle(width, height)),
            (SPA_FORMAT_VIDEO_FRAMERATE, fraction(fps, 1)),
        ],
    )
}

fn audio_format(channels: u32) -> Vec<u8> {
    let position: &[u32] = if channels == 1 {
        &[SPA_AUDIO_CHANNEL_MONO]
    } else {
        &[SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR]
    };
    object(
        SPA_TYPE_OBJECT_FORMAT,
        SPA_PARAM_ENUM_FORMAT,
        &[
            (SPA_FORMAT_MEDIA_TYPE, id(SPA_MEDIA_TYPE_AUDIO)),
            (SPA_FORMAT_MEDIA_SUBTYPE, id(SPA_MEDIA_SUBTYPE_RAW)),
            (SPA_FORMAT_AUDIO_FORMAT, id(SPA_AUDIO_FORMAT_S16_LE)),
            (SPA_FORMAT_AUDIO_RATE, int(RATE as i32)),
            (SPA_FORMAT_AUDIO_CHANNELS, int(channels as i32)),
            (SPA_FORMAT_AUDIO_POSITION, id_array(position)),
        ],
    )
}

fn buffers(size: usize, stride: usize) -> Vec<u8> {
    object(
        SPA_TYPE_OBJECT_PARAM_BUFFERS,
        SPA_PARAM_BUFFERS,
        &[
            (
                SPA_PARAM_BUFFERS_BUFFERS,
                int_choice(SPA_CHOICE_RANGE, &[4, 2, 8]),
            ),
            (SPA_PARAM_BUFFERS_BLOCKS, int(1)),
            (SPA_PARAM_BUFFERS_SIZE, int(size as i32)),
            (SPA_PARAM_BUFFERS_STRIDE, int(stride as i32)),
            (
                SPA_PARAM_BUFFERS_DATA_TYPE,
                int_choice(
                    SPA_CHOICE_FLAGS,
                    &[(1 << SPA_DATA_MEM_PTR) | (1 << SPA_DATA_MEM_FD)],
                ),
            ),
        ],
    )
}

/// The header each buffer carries (its time and number): what a reader stamps the frame with.
fn header_meta() -> Vec<u8> {
    object(
        SPA_TYPE_OBJECT_PARAM_META,
        SPA_PARAM_META,
        &[
            (SPA_PARAM_META_TYPE, id(SPA_META_HEADER)),
            (
                SPA_PARAM_META_SIZE,
                int(std::mem::size_of::<SpaMetaHeader>() as i32),
            ),
        ],
    )
}

// ---------- libpipewire ----------

#[repr(C)]
struct SpaDictItem {
    key: *const c_char,
    value: *const c_char,
}

#[repr(C)]
struct SpaDict {
    flags: u32,
    n_items: u32,
    items: *const SpaDictItem,
}

#[repr(C)]
struct SpaChunk {
    offset: u32,
    size: u32,
    stride: i32,
    flags: i32,
}

#[repr(C)]
struct SpaData {
    kind: u32,
    flags: u32,
    fd: i64,
    mapoffset: u32,
    maxsize: u32,
    data: *mut c_void,
    chunk: *mut SpaChunk,
}

#[repr(C)]
struct SpaMeta {
    kind: u32,
    size: u32,
    data: *mut c_void,
}

#[repr(C)]
struct SpaMetaHeader {
    flags: u32,
    offset: u32,
    pts: i64,
    dts_offset: i64,
    seq: u64,
}

#[repr(C)]
struct SpaBuffer {
    n_metas: u32,
    n_datas: u32,
    metas: *mut SpaMeta,
    datas: *mut SpaData,
}

/// `struct pw_buffer` as every 0.3 and 1.x has it; `requested` came with 0.3.49 and is read only there.
#[repr(C)]
struct PwBuffer {
    buffer: *mut SpaBuffer,
    user_data: *mut c_void,
    size: u64,
    requested: u64,
}

/// `struct pw_stream_events`, version 2 (0.3.39 and later; an older library reads the entries it knows).
#[repr(C)]
struct StreamEvents {
    version: u32,
    destroy: Option<unsafe extern "C" fn(*mut c_void)>,
    state_changed: Option<unsafe extern "C" fn(*mut c_void, c_int, c_int, *const c_char)>,
    control_info: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    io_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *mut c_void, u32)>,
    param_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    add_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
    remove_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
    process: Option<unsafe extern "C" fn(*mut c_void)>,
    drained: Option<unsafe extern "C" fn(*mut c_void)>,
    command: Option<unsafe extern "C" fn(*mut c_void, *const c_void)>,
    trigger_done: Option<unsafe extern "C" fn(*mut c_void)>,
}

const PW_DIRECTION_OUTPUT: c_int = 1;
const PW_ID_ANY: u32 = u32::MAX;
const PW_STREAM_FLAG_MAP_BUFFERS: c_int = 1 << 2;
const PW_STREAM_FLAG_DRIVER: c_int = 1 << 3;
const PW_STREAM_FLAG_RT_PROCESS: c_int = 1 << 4;
const PW_STREAM_STATE_STREAMING: c_int = 3;

type P = *mut c_void;

struct Lib {
    version: (u32, u32, u32),
    thread_loop_new: unsafe extern "C" fn(*const c_char, *const SpaDict) -> P,
    thread_loop_destroy: unsafe extern "C" fn(P),
    thread_loop_start: unsafe extern "C" fn(P) -> c_int,
    thread_loop_stop: unsafe extern "C" fn(P),
    thread_loop_lock: unsafe extern "C" fn(P),
    thread_loop_unlock: unsafe extern "C" fn(P),
    thread_loop_get_loop: unsafe extern "C" fn(P) -> P,
    properties_new_dict: unsafe extern "C" fn(*const SpaDict) -> P,
    stream_new_simple:
        unsafe extern "C" fn(P, *const c_char, P, *const StreamEvents, *mut c_void) -> P,
    stream_destroy: unsafe extern "C" fn(P),
    stream_connect: unsafe extern "C" fn(P, c_int, u32, c_int, *mut *const c_void, u32) -> c_int,
    stream_update_params: unsafe extern "C" fn(P, *mut *const c_void, u32) -> c_int,
    stream_dequeue_buffer: unsafe extern "C" fn(P) -> *mut PwBuffer,
    stream_queue_buffer: unsafe extern "C" fn(P, *mut PwBuffer) -> c_int,
    stream_trigger_process: unsafe extern "C" fn(P) -> c_int,
}

// Each symbol is transmuted to the type of the field it fills, written once, in `Lib`.
#[allow(clippy::missing_transmute_annotations)]
fn lib() -> Option<&'static Lib> {
    static LIB: OnceLock<Option<Lib>> = OnceLock::new();
    LIB.get_or_init(|| {
        // SAFETY: dlopen and dlsym with NUL-terminated names; the handle is never closed, so the symbols stay valid
        // for the process, and they have the C signatures of pipewire/*.h, the same since 0.3.
        unsafe {
            let h = libc::dlopen(
                c"libpipewire-0.3.so.0".as_ptr(),
                libc::RTLD_NOW | libc::RTLD_GLOBAL,
            );
            if h.is_null() {
                return None;
            }
            macro_rules! sym {
                ($name:literal) => {{
                    let p = libc::dlsym(h, concat!($name, "\0").as_ptr().cast());
                    if p.is_null() {
                        return None;
                    }
                    std::mem::transmute::<*mut c_void, _>(p)
                }};
            }
            let init: unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char) = sym!("pw_init");
            let get_version: unsafe extern "C" fn() -> *const c_char =
                sym!("pw_get_library_version");
            init(std::ptr::null_mut(), std::ptr::null_mut());
            let v = get_version();
            let version = if v.is_null() {
                (0, 0, 0)
            } else {
                parse_version(&CStr::from_ptr(v).to_string_lossy())
            };
            Some(Lib {
                version,
                thread_loop_new: sym!("pw_thread_loop_new"),
                thread_loop_destroy: sym!("pw_thread_loop_destroy"),
                thread_loop_start: sym!("pw_thread_loop_start"),
                thread_loop_stop: sym!("pw_thread_loop_stop"),
                thread_loop_lock: sym!("pw_thread_loop_lock"),
                thread_loop_unlock: sym!("pw_thread_loop_unlock"),
                thread_loop_get_loop: sym!("pw_thread_loop_get_loop"),
                properties_new_dict: sym!("pw_properties_new_dict"),
                stream_new_simple: sym!("pw_stream_new_simple"),
                stream_destroy: sym!("pw_stream_destroy"),
                stream_connect: sym!("pw_stream_connect"),
                stream_update_params: sym!("pw_stream_update_params"),
                stream_dequeue_buffer: sym!("pw_stream_dequeue_buffer"),
                stream_queue_buffer: sym!("pw_stream_queue_buffer"),
                stream_trigger_process: sym!("pw_stream_trigger_process"),
            })
        }
    })
    .as_ref()
}

#[cfg(test)]
mod used_tests {
    #[test]
    fn a_source_is_recorded_only_while_running() {
        let list = "2156\tluch.microphone.p1\tPipeWire\ts16le 1ch 48000Hz\tIDLE\n\
                    1147\talsa_input.mic1\tPipeWire\ts32le 2ch 48000Hz\tRUNNING\n\
                    2157\tluch.microphone.p2\tPipeWire\ts16le 1ch 48000Hz\tRUNNING\n";
        assert_eq!(super::source_running(list, "luch.microphone.p1"), Some(false));
        assert_eq!(super::source_running(list, "luch.microphone.p2"), Some(true));
        assert_eq!(super::source_running(list, "luch.microphone.p3"), None);
    }
}

/// "1.0.5" as numbers; what does not read is 0.
fn parse_version(s: &str) -> (u32, u32, u32) {
    let mut n = s.split('.').map(|p| {
        p.chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .unwrap_or(0)
    });
    (
        n.next().unwrap_or(0),
        n.next().unwrap_or(0),
        n.next().unwrap_or(0),
    )
}

/// Whether nodes can be made here: libpipewire is installed. Whether its daemon runs shows when one is made.
pub fn available() -> bool {
    lib().is_some()
}

pub const RATE: u32 = 48_000;

/// Whether somebody takes the node's frames now: called from PipeWire's thread, so it must not wait.
pub type Used = Box<dyn Fn(bool) + Send + Sync>;

/// The microphone's samples for the next stretch of the graph (interleaved S16): called from PipeWire's real-time
/// thread, so it must not wait either.
pub type Fill = Box<dyn FnMut(&mut [i16]) + Send>;

/// How a node is named to programs and people.
#[derive(Clone, Debug)]
pub struct Named {
    /// `node.name`: stable and unique, what scripts and a program's saved choice hold on to.
    pub name: String,
    /// `node.description`: what the person reads in a program's list of cameras.
    pub description: String,
}

enum Source {
    Video {
        width: u32,
        height: u32,
        /// The newest picture, taken by the next cycle; none since the last one: the cycle repeats nothing.
        next: Mutex<Option<Vec<u8>>>,
    },
    Audio {
        channels: u32,
        fill: Mutex<Fill>,
    },
}

struct Inner {
    lib: &'static Lib,
    stream: std::sync::atomic::AtomicPtr<c_void>,
    source: Source,
    used: Used,
    streaming: AtomicBool,
    seq: AtomicU64,
}

/// A node in PipeWire's graph, there until dropped.
pub struct Node {
    inner: Arc<Inner>,
    thread_loop: P,
    /// Read by libpipewire as long as the stream lives.
    _events: Box<StreamEvents>,
}

// SAFETY: the loop and the stream are touched only under the thread loop's lock or from its own thread; the rest is
// atomics and mutexes.
unsafe impl Send for Node {}
unsafe impl Sync for Node {}

fn now_ns() -> i64 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: valid out-pointer for clock_gettime.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    (t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64) as i64
}

unsafe extern "C" fn on_state(data: *mut c_void, _old: c_int, state: c_int, _error: *const c_char) {
    // SAFETY: `data` is the Arc<Inner> the Node keeps alive until the stream is destroyed.
    let inner = unsafe { &*(data as *const Inner) };
    let streaming = state == PW_STREAM_STATE_STREAMING;
    if inner.streaming.swap(streaming, Ordering::SeqCst) != streaming {
        (inner.used)(streaming);
    }
}

unsafe extern "C" fn on_param(data: *mut c_void, id: u32, param: *const c_void) {
    if param.is_null() || id != SPA_PARAM_FORMAT {
        return;
    }
    // SAFETY: as in on_state; called in the loop's thread with its lock held, where the stream may be used.
    let inner = unsafe { &*(data as *const Inner) };
    let stream = inner.stream.load(Ordering::SeqCst);
    if stream.is_null() {
        return;
    }
    let mut pods = match &inner.source {
        Source::Video { width, height, .. } => vec![
            buffers((*width * *height * 3 / 2) as usize, *width as usize),
            header_meta(),
        ],
        // Room for the largest quantum a graph runs (8192 frames).
        Source::Audio { channels, .. } => {
            let stride = 2 * *channels as usize;
            vec![buffers(8192 * stride, stride)]
        }
    };
    let mut params: Vec<*const c_void> = pods.iter_mut().map(|p| p.as_ptr().cast()).collect();
    // SAFETY: the pods are whole and live through the call, which copies them.
    unsafe { (inner.lib.stream_update_params)(stream, params.as_mut_ptr(), params.len() as u32) };
}

/// Whether somebody records the node `name` now, as PipeWire's server says it (`RUNNING`, against `IDLE` or
/// `SUSPENDED`): None when that cannot be asked (no pactl).
fn recorded(name: &str) -> Option<bool> {
    let out = std::process::Command::new("pactl")
        .env("LC_ALL", "C")
        .args(["list", "short", "sources"])
        .output()
        .ok()?;
    let list = String::from_utf8_lossy(&out.stdout);
    source_running(&list, name)
}

/// `pactl list short sources`: whether the source `name` is RUNNING; None when it is not listed.
fn source_running(list: &str, name: &str) -> Option<bool> {
    list.lines().find_map(|l| {
        let f: Vec<&str> = l.split('\t').collect();
        (f.get(1) == Some(&name)).then(|| f.last() == Some(&"RUNNING"))
    })
}

/// The microphone's node in use, as the server says: a stream nobody records any more stays `streaming` for
/// PipeWire's client library (and the graph still asks it for samples), and the phone's microphone would stay on.
/// Asked once a second until the node goes; twice not recorded in a row is let go.
fn watch_use(inner: std::sync::Weak<Inner>, name: String) {
    let mut idle = 0;
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let Some(inner) = inner.upgrade() else { return };
        match recorded(&name) {
            Some(true) => {
                idle = 0;
                if !inner.streaming.swap(true, Ordering::SeqCst) {
                    (inner.used)(true);
                }
            }
            Some(false) => {
                idle += 1;
                if idle >= 2 && inner.streaming.swap(false, Ordering::SeqCst) {
                    (inner.used)(false);
                }
            }
            None => {}
        }
    }
}

unsafe extern "C" fn on_process(data: *mut c_void) {
    // SAFETY: as in on_state.
    let inner = unsafe { &*(data as *const Inner) };

    let stream = inner.stream.load(Ordering::SeqCst);
    if stream.is_null() {
        return;
    }
    // SAFETY: a buffer dequeued from the stream is ours until queued back; its one block is mapped (MAP_BUFFERS) and
    // `maxsize` long.
    unsafe {
        let b = (inner.lib.stream_dequeue_buffer)(stream);
        if b.is_null() {
            return;
        }
        let buf = &*(*b).buffer;
        if buf.n_datas == 0 || (*buf.datas).data.is_null() {
            (inner.lib.stream_queue_buffer)(stream, b);
            return;
        }
        let d = &mut *buf.datas;
        let room = d.maxsize as usize;
        let written = match &inner.source {
            Source::Video { width, next, .. } => {
                let frame = next.try_lock().ok().and_then(|mut n| n.take());
                match frame {
                    Some(f) if f.len() <= room => {
                        std::ptr::copy_nonoverlapping(f.as_ptr(), d.data.cast::<u8>(), f.len());
                        (*d.chunk).stride = *width as i32;
                        f.len()
                    }
                    _ => 0,
                }
            }
            Source::Audio { channels, fill } => {
                let stride = 2 * *channels as usize;
                // What the graph asks for this cycle; a library before 0.3.49 does not say, and takes the buffer full.
                let asked = if inner.lib.version >= (0, 3, 49) {
                    (*b).requested as usize
                } else {
                    0
                };
                let frames = if asked > 0 { asked } else { room / stride }.min(room / stride);
                let out = std::slice::from_raw_parts_mut(
                    d.data.cast::<i16>(),
                    frames * *channels as usize,
                );
                match fill.try_lock() {
                    Ok(mut f) => f(out),
                    Err(_) => out.fill(0),
                }
                (*d.chunk).stride = stride as i32;
                frames * stride
            }
        };
        (*d.chunk).offset = 0;
        (*d.chunk).size = written as u32;
        (*d.chunk).flags = 0;
        for m in 0..buf.n_metas as usize {
            let meta = &*buf.metas.add(m);
            if meta.kind == SPA_META_HEADER
                && meta.size as usize >= std::mem::size_of::<SpaMetaHeader>()
                && !meta.data.is_null()
            {
                let h = &mut *meta.data.cast::<SpaMetaHeader>();
                h.flags = 0;
                h.offset = 0;
                h.pts = now_ns();
                h.dts_offset = 0;
                h.seq = inner.seq.fetch_add(1, Ordering::Relaxed);
            }
        }
        (inner.lib.stream_queue_buffer)(stream, b);
    }
}

impl Node {
    /// A camera: `width`x`height` I420 at `fps`, shown to programs as `named`. Its pictures come with `frame`.
    pub fn camera(
        named: &Named,
        width: u32,
        height: u32,
        fps: u32,
        used: Used,
    ) -> Result<Node, String> {
        let source = Source::Video {
            width,
            height,
            next: Mutex::new(None),
        };
        let props = [
            ("media.type", "Video"),
            ("media.category", "Capture"),
            ("media.role", "Camera"),
            ("media.class", "Video/Source"),
            ("device.form-factor", "webcam"),
        ];
        Node::new(
            named,
            source,
            &props,
            video_format(width, height, fps),
            PW_STREAM_FLAG_DRIVER | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS,
            used,
        )
    }

    /// A microphone: S16 at 48 kHz, `channels` of it, asked from `fill` as the graph runs.
    pub fn microphone(
        named: &Named,
        channels: u32,
        fill: Fill,
        used: Used,
    ) -> Result<Node, String> {
        let source = Source::Audio {
            channels,
            fill: Mutex::new(fill),
        };
        let props = [
            ("media.type", "Audio"),
            ("media.category", "Capture"),
            ("media.role", "Communication"),
            ("media.class", "Audio/Source"),
            ("device.form-factor", "microphone"),
            // Run only while somebody records: a stream is otherwise kept in the graph after its last reader went,
            // and it never pauses, so the phone's microphone would stay on.
            ("node.always-process", "false"),
            ("node.pause-on-idle", "true"),
        ];
        Node::new(
            named,
            source,
            &props,
            audio_format(channels),
            PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS,
            used,
        )
    }

    fn new(
        named: &Named,
        source: Source,
        props: &[(&str, &str)],
        mut format: Vec<u8>,
        flags: c_int,
        used: Used,
    ) -> Result<Node, String> {
        let lib = lib().ok_or("PipeWire is not installed (no libpipewire-0.3.so.0)")?;
        let text = |s: &str| CString::new(s.replace('\0', " ")).unwrap_or_default();
        // The phone is on the network, and is one: programs and the desktop's settings show it so. Not `node.virtual`:
        // it is a real camera, and the lists that leave virtual devices out would leave it out.
        let mut all: Vec<(CString, CString)> =
            props.iter().map(|(k, v)| (text(k), text(v))).collect();
        for (k, v) in [
            ("node.name", named.name.as_str()),
            ("node.description", named.description.as_str()),
            ("node.nick", named.description.as_str()),
            ("node.network", "true"),
            ("device.icon-name", "phone"),
            ("application.name", "Luch"),
            ("application.icon-name", "dev.luch.Luch"),
        ] {
            all.push((text(k), text(v)));
        }
        let items: Vec<SpaDictItem> = all
            .iter()
            .map(|(k, v)| SpaDictItem {
                key: k.as_ptr(),
                value: v.as_ptr(),
            })
            .collect();
        let dict = SpaDict {
            flags: 0,
            n_items: items.len() as u32,
            items: items.as_ptr(),
        };
        let inner = Arc::new(Inner {
            lib,
            stream: std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()),
            source,
            used,
            streaming: AtomicBool::new(false),
            seq: AtomicU64::new(0),
        });
        let events = Box::new(StreamEvents {
            version: 2,
            destroy: None,
            state_changed: Some(on_state),
            control_info: None,
            io_changed: None,
            param_changed: Some(on_param),
            add_buffer: None,
            remove_buffer: None,
            process: Some(on_process),
            drained: None,
            command: None,
            trigger_done: None,
        });
        let name = text("luch-camera");
        // SAFETY: libpipewire's calls in the order its documentation gives; every pointer handed over lives as long
        // as said there (the properties are taken over by the stream, the dictionary and the format are copied, the
        // events and `inner` live in the Node until its stream is destroyed).
        unsafe {
            let thread_loop = (lib.thread_loop_new)(name.as_ptr(), std::ptr::null());
            if thread_loop.is_null() {
                return Err("PipeWire: no loop".into());
            }
            (lib.thread_loop_lock)(thread_loop);
            let stream = (lib.stream_new_simple)(
                (lib.thread_loop_get_loop)(thread_loop),
                name.as_ptr(),
                (lib.properties_new_dict)(&dict),
                &*events,
                Arc::as_ptr(&inner) as *mut c_void,
            );
            if stream.is_null() {
                (lib.thread_loop_unlock)(thread_loop);
                (lib.thread_loop_destroy)(thread_loop);
                return Err("PipeWire does not answer: is it running for this session?".into());
            }
            inner.stream.store(stream, Ordering::SeqCst);
            let mut params = [format.as_mut_ptr().cast_const().cast::<c_void>()];
            let r = (lib.stream_connect)(
                stream,
                PW_DIRECTION_OUTPUT,
                PW_ID_ANY,
                flags,
                params.as_mut_ptr(),
                1,
            );
            (lib.thread_loop_unlock)(thread_loop);
            let node = Node {
                inner,
                thread_loop,
                _events: events,
            };
            if r < 0 {
                return Err(format!("PipeWire: the node could not be made ({r})"));
            }
            if (lib.thread_loop_start)(thread_loop) < 0 {
                return Err("PipeWire: the loop did not start".into());
            }
            if matches!(node.inner.source, Source::Audio { .. }) {
                let (weak, name) = (Arc::downgrade(&node.inner), named.name.clone());
                std::thread::Builder::new()
                    .name("luch-mic-use".into())
                    .spawn(move || watch_use(weak, name))
                    .ok();
            }
            Ok(node)
        }
    }

    /// The next picture, I420 at the node's size. Nobody watching: dropped.
    pub fn frame(&self, i420: Vec<u8>) {
        let Source::Video {
            width,
            height,
            next,
        } = &self.inner.source
        else {
            return;
        };
        if i420.len() != (*width * *height * 3 / 2) as usize || !self.streaming() {
            return;
        }
        *next.lock().unwrap_or_else(|e| e.into_inner()) = Some(i420);
        let l = self.inner.lib;
        // SAFETY: the stream lives as long as self; used under the loop's lock.
        unsafe {
            (l.thread_loop_lock)(self.thread_loop);
            (l.stream_trigger_process)(self.inner.stream.load(Ordering::SeqCst));
            (l.thread_loop_unlock)(self.thread_loop);
        }
    }

    /// Whether a program takes the node's frames now.
    pub fn streaming(&self) -> bool {
        self.inner.streaming.load(Ordering::SeqCst)
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        let l = self.inner.lib;
        // SAFETY: stopped first, so no callback runs while the stream goes; then the loop.
        unsafe {
            (l.thread_loop_stop)(self.thread_loop);
            let stream = self
                .inner
                .stream
                .swap(std::ptr::null_mut(), Ordering::SeqCst);
            if !stream.is_null() {
                (l.stream_destroy)(stream);
            }
            (l.thread_loop_destroy)(self.thread_loop);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The pods are the bytes spa/pod/builder.h's macros write (taken from a C program built against PipeWire 1.0.5,
    /// on a little-endian machine): a format, a sound's format, the buffers.
    #[test]
    #[cfg(target_endian = "little")]
    fn the_pods_are_the_c_builders() {
        assert_eq!(
            hex(&video_format(1280, 720, 30)),
            "800000000f00000003000400030000000100000000000000040000000300000002000000000000000200000000000000\
             040000000300000001000000000000000100020000000000040000000300000002000000000000000300020000000000\
             080000000a00000000050000d00200000400020000000000080000000b0000001e00000001000000"
        );
        assert_eq!(
            hex(&audio_format(1)),
            "a00000000f00000003000400030000000100000000000000040000000300000001000000000000000200000000000000\
             040000000300000001000000000000000100010000000000040000000300000003010000000000000300010000000000\
             040000000400000080bb00000000000004000100000000000400000004000000010000000000000005000100000000000\
             c0000000d00000004000000030000000200000000000000"
        );
        assert_eq!(
            hex(&buffers(1_382_400, 1280)),
            "a80000000f000000040004000500000001000000000000001c0000001300000001000000000000000400000004000000\
             040000000200000008000000000000000200000000000000040000000400000001000000000000000300000000000000\
             040000000400000000181500000000000400000000000000040000000400000000050000000000000600000000000000\
             1400000013000000040000000000000004000000040000000600000000000000"
        );
    }

    #[test]
    fn versions_read() {
        assert_eq!(parse_version("1.0.5"), (1, 0, 5));
        assert_eq!(parse_version("0.3.48"), (0, 3, 48));
        assert!(parse_version("0.3.48") < (0, 3, 49));
        assert_eq!(parse_version("1.2.0-rc1"), (1, 2, 0));
        assert_eq!(parse_version(""), (0, 0, 0));
    }
}
