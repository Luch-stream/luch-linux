//! Recording of car connections.
//!
//! A recording directory holds, per process start, a text log of the
//! process (`<name>-<time>.log`) and, per car connection, a directory
//! `car-<time>` with the binary message record `messages.cap`, the first
//! seconds of the video stream sent to the car (`video.h264`) and the
//! certificates of the car (`car-chain.pem`). Files are only appended to
//! and every new file gets a new name, so later connections never
//! overwrite earlier ones; the oldest entries are removed when the
//! directory grows beyond its limit.
//!
//! Time stamps are `CLOCK_MONOTONIC` in nanoseconds, the clock the kernel
//! tracer uses with `trace_clock=mono`; text lines carry the local time as
//! well.
#![allow(clippy::all, clippy::pedantic)] // linauto's code as it came (third_party/linauto/README.md)

pub mod car;
pub mod format;
pub mod logtee;

/// Version of the build: the package version if the build names one
/// (`LINAUTO_VERSION`, with the commit), else the version of the crates.
pub fn version() -> &'static str {
    option_env!("LINAUTO_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
}

/// Kernel release and device model, for reports.
pub fn system() -> String {
    let read = |p: &str| {
        std::fs::read_to_string(p)
            .ok()
            .map(|s| s.trim_matches(['\0', '\n', ' ']).to_string())
            .filter(|s| !s.is_empty())
    };
    let kernel = read("/proc/sys/kernel/osrelease").unwrap_or_else(|| "unknown".into());
    let device = read("/proc/device-tree/model")
        .or_else(|| read("/sys/class/dmi/id/product_name"))
        .unwrap_or_else(|| "unknown".into());
    format!("kernel {kernel}, device {device}")
}
pub mod store;

pub use car::{CarCapture, CarSettings};
pub use format::{Record, read_records};

/// `CLOCK_MONOTONIC` in nanoseconds.
pub fn mono_ns() -> u64 {
    clock(libc::CLOCK_MONOTONIC)
}

/// `CLOCK_REALTIME` in nanoseconds since the epoch.
pub fn realtime_ns() -> u64 {
    clock(libc::CLOCK_REALTIME)
}

fn clock(id: libc::clockid_t) -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    unsafe { libc::clock_gettime(id, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

unsafe extern "C" {
    fn tzset();
}

fn local_tm(secs: i64) -> libc::tm {
    let t: libc::time_t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        tzset();
        libc::localtime_r(&t, &mut tm);
    }
    tm
}

/// Local time with milliseconds and UTC offset, e.g.
/// `2026-12-04T15:16:20.123+0100`.
pub fn local_time(realtime_ns: u64) -> String {
    let secs = (realtime_ns / 1_000_000_000) as i64;
    let ms = (realtime_ns / 1_000_000) % 1000;
    let tm = local_tm(secs);
    let off = tm.tm_gmtoff / 60;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}{}{:02}{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
        ms,
        if off < 0 { '-' } else { '+' },
        off.abs() / 60,
        off.abs() % 60
    )
}

/// Local time for file names, e.g. `20261204-151620`.
pub fn file_time(realtime_ns: u64) -> String {
    let tm = local_tm((realtime_ns / 1_000_000_000) as i64);
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

/// Time line written at the start of every recording: both clocks, so
/// that monotonic stamps can be turned into wall clock time.
pub fn clock_line() -> String {
    let (m, r) = (mono_ns(), realtime_ns());
    format!("clock mono_ns={m} realtime_ns={r} local={}", local_time(r))
}
