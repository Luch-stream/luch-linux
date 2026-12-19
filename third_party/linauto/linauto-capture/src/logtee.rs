//! Logger that writes to stderr (journal) through env_logger and, once a
//! recording is active, also every line of the linauto crates down to
//! debug level into the text log of the process and into the record of the
//! current car connection.
//!
//! Apart from recordings there is the history: a small text file that
//! keeps every line of the linauto crates from info level up, across
//! restarts and long after the journal has dropped them. Several processes
//! append to the same file.

use std::fs::File;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use log::{LevelFilter, Log, Metadata, Record};

use crate::CarCapture;

struct Tee {
    inner: env_logger::Logger,
    active: AtomicBool,
    file: Mutex<Option<File>>,
    car: Mutex<Option<CarCapture>>,
    history_active: AtomicBool,
    history: Mutex<Option<History>>,
}

/// Environment variable that passes the history to child processes:
/// `PATH` or `PATH:MAX_BYTES`.
pub const HISTORY_ENV: &str = "LINAUTO_HISTORY";

struct History {
    path: PathBuf,
    max: u64,
    tag: String,
    file: File,
    /// Lines until the size is looked at again.
    check_in: u32,
}

/// Lines between two looks at the size of the history.
const HISTORY_CHECK: u32 = 32;

impl History {
    fn open(path: &Path) -> std::io::Result<File> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        File::options()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(path)
    }

    /// Starts a new file when this one is full (the old one stays as
    /// `NAME.1`), and follows when another process did that.
    fn rotate(&mut self) {
        let ours = self.file.metadata().ok();
        let current = std::fs::metadata(&self.path).ok();
        let same = matches!((&ours, &current), (Some(a), Some(b)) if a.ino() == b.ino() && a.dev() == b.dev());
        if same && ours.is_some_and(|m| m.len() > self.max) {
            let mut old = self.path.clone().into_os_string();
            old.push(".1");
            let _ = std::fs::rename(&self.path, old);
        } else if same {
            return;
        }
        if let Ok(f) = Self::open(&self.path) {
            self.file = f;
        }
    }

    fn line(&mut self, r: &Record) {
        if self.check_in == 0 {
            self.rotate();
            self.check_in = HISTORY_CHECK;
        }
        self.check_in -= 1;
        // One write per line: lines of several processes do not mix.
        let line = format!(
            "{} {} {:<5} {}: {}\n",
            crate::local_time(crate::realtime_ns()),
            self.tag,
            r.level(),
            r.target(),
            r.args()
        );
        let _ = self.file.write_all(line.as_bytes());
    }
}

fn history_line(m: &Metadata) -> bool {
    m.level() <= LevelFilter::Info && m.target().starts_with("linauto")
}

static TEE: OnceLock<Tee> = OnceLock::new();

fn ours(m: &Metadata) -> bool {
    m.level() <= LevelFilter::Debug && m.target().starts_with("linauto")
}

impl Log for Tee {
    fn enabled(&self, m: &Metadata) -> bool {
        self.inner.enabled(m)
            || (self.active.load(Ordering::Relaxed) && ours(m))
            || (self.history_active.load(Ordering::Relaxed) && history_line(m))
    }

    fn log(&self, r: &Record) {
        if self.inner.matches(r) {
            self.inner.log(r);
        }
        if self.history_active.load(Ordering::Relaxed) && history_line(r.metadata()) {
            if let Ok(mut h) = self.history.lock() {
                if let Some(h) = h.as_mut() {
                    h.line(r);
                }
            }
        }
        if !self.active.load(Ordering::Relaxed) || !(ours(r.metadata()) || self.inner.matches(r)) {
            return;
        }
        let (mono, real) = (crate::mono_ns(), crate::realtime_ns());
        let text = format!("{:<5} {}: {}", r.level(), r.target(), r.args());
        if let Ok(mut f) = self.file.lock() {
            if let Some(f) = f.as_mut() {
                let line = format!(
                    "{} {}.{:06} {text}\n",
                    crate::local_time(real),
                    mono / 1_000_000_000,
                    (mono / 1000) % 1_000_000
                );
                let _ = f.write_all(line.as_bytes());
            }
        }
        // The recorder may log while it holds its own lock.
        if let Ok(c) = self.car.try_lock() {
            if let Some(c) = c.as_ref() {
                c.log_line(mono, &text);
            }
        }
    }

    fn flush(&self) {
        self.inner.flush();
    }
}

/// Installs the logger. `default_filter` applies when `RUST_LOG` is unset.
pub fn init(default_filter: &str) {
    let inner =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(default_filter))
            .format_timestamp_millis()
            .build();
    let max = inner.filter();
    let tee = TEE.get_or_init(|| Tee {
        inner,
        active: AtomicBool::new(false),
        file: Mutex::new(None),
        car: Mutex::new(None),
        history_active: AtomicBool::new(false),
        history: Mutex::new(None),
    });
    if log::set_logger(tee).is_ok() {
        log::set_max_level(max);
    }
}

/// From now on every log line also goes to `file`, starting with a line
/// that relates the monotonic clock to the wall clock.
pub fn record_to(mut file: File) {
    let Some(t) = TEE.get() else { return };
    let _ = writeln!(
        file,
        "{} {}",
        crate::local_time(crate::realtime_ns()),
        crate::clock_line()
    );
    *t.file.lock().unwrap() = Some(file);
    t.active.store(true, Ordering::Relaxed);
    log::set_max_level(t.inner.filter().max(LevelFilter::Debug));
}

/// From now on every line of the linauto crates from info level up also
/// goes to the history file `path`, marked with `tag` (the process). The
/// file is kept below about twice `max_bytes` (itself and one predecessor).
pub fn history(path: &Path, max_bytes: u64, tag: &str) -> std::io::Result<()> {
    let Some(t) = TEE.get() else { return Ok(()) };
    let file = History::open(path)?;
    *t.history.lock().unwrap() = Some(History {
        path: path.into(),
        max: max_bytes.max(4096),
        tag: tag.into(),
        file,
        check_in: 0,
    });
    t.history_active.store(true, Ordering::Relaxed);
    log::set_max_level(log::max_level().max(LevelFilter::Info));
    Ok(())
}

/// The value of [`HISTORY_ENV`] for a child process.
pub fn history_env(path: &Path, max_bytes: u64) -> std::ffi::OsString {
    let mut v = path.as_os_str().to_os_string();
    v.push(format!(":{max_bytes}"));
    v
}

/// Starts the history named by [`HISTORY_ENV`], if it is set.
pub fn history_from_env(tag: &str) {
    let Some(v) = std::env::var_os(HISTORY_ENV) else {
        return;
    };
    let v = v.to_string_lossy().into_owned();
    let (path, max) = match v.rsplit_once(':') {
        Some((p, n)) if n.parse::<u64>().is_ok() => (p.to_string(), n.parse().unwrap_or(0)),
        _ => (v, 1 << 20),
    };
    if let Err(e) = history(Path::new(&path), max, tag) {
        log::warn!("history {path}: {e}");
    }
}

/// Log lines also go into the record of `car` while it is set.
pub fn set_car(car: Option<CarCapture>) {
    if let Some(t) = TEE.get() {
        *t.car.lock().unwrap() = car;
    }
}

/// Writes the text log to the storage device.
pub fn sync() {
    if let Some(t) = TEE.get() {
        if let Ok(f) = t.file.lock() {
            if let Some(f) = f.as_ref() {
                let _ = f.sync_data();
            }
        }
    }
}
