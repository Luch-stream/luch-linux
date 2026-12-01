//! luchd's command line, run as a program: `--version`, `--help` and a mistake print and exit without starting a
//! daemon, and a second luchd stops at the bus name, leaving the running one's session alone.
//!
//! Every run is fenced off from this computer's session: buses that do not exist (but the private one of the
//! second test), its own config directory, no reports sent, and a PATH whose `pactl`, `niri` and the rest only
//! write down that they were called.

use std::{
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new() -> Sandbox {
        let dir = std::env::temp_dir().join(format!("luchd-cli-{}", uuid::Uuid::new_v4()));
        let bin = dir.join("bin");
        std::fs::create_dir_all(dir.join("config/luch")).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        let log = dir.join("called");
        for tool in [
            "pactl",
            "niri",
            "niri-virtual",
            "nmcli",
            "gsettings",
            "systemctl",
        ] {
            let p = bin.join(tool);
            std::fs::write(
                &p,
                format!("#!/bin/sh\necho \"{tool} $*\" >> '{}'\n", log.display()),
            )
            .unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Sandbox { dir }
    }

    fn config(&self) -> PathBuf {
        self.dir.join("config/luch")
    }

    /// The tools luchd called, one line each.
    fn called(&self) -> String {
        std::fs::read_to_string(self.dir.join("called")).unwrap_or_default()
    }

    /// luchd with `args`, given `session_bus`; killed (and the test failed) if it is still running after 20 s.
    fn luchd(&self, args: &[&str], session_bus: &str) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_luchd"))
            .args(args)
            .env_clear()
            .env("PATH", self.dir.join("bin"))
            .env("HOME", &self.dir)
            .env("XDG_CONFIG_HOME", self.dir.join("config"))
            .env("XDG_RUNTIME_DIR", &self.dir)
            .env("DBUS_SESSION_BUS_ADDRESS", session_bus)
            .env("DBUS_SYSTEM_BUS_ADDRESS", nowhere(&self.dir))
            .env(
                "PULSE_SERVER",
                format!("unix:{}", self.dir.join("pulse").display()),
            )
            .env("LUCH_REPORT_DSN", "")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if start.elapsed() > Duration::from_secs(20) {
                let _ = child.kill();
                let out = child.wait_with_output().unwrap();
                panic!(
                    "luchd {args:?} is still running after 20 s: it started a daemon\n{}",
                    String::from_utf8_lossy(&out.stderr)
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        child.wait_with_output().unwrap()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A bus address with nobody behind it.
fn nowhere(dir: &Path) -> String {
    format!("unix:path={}", dir.join("no-bus").display())
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
fn version_help_and_a_mistake_print_and_exit() {
    let s = Sandbox::new();
    let bus = nowhere(&s.dir);
    for v in ["--version", "-V"] {
        let out = s.luchd(&[v], &bus);
        assert!(out.status.success(), "{v}: {out:?}");
        assert_eq!(
            text(&out.stdout),
            format!("luchd {}\n", env!("CARGO_PKG_VERSION"))
        );
    }
    for h in ["--help", "-h"] {
        let out = s.luchd(&[h], &bus);
        assert!(out.status.success(), "{h}: {out:?}");
        assert!(text(&out.stdout).starts_with("luchd: "), "{out:?}");
        assert!(text(&out.stdout).contains("usage: luchd"), "{out:?}");
    }
    let out = s.luchd(&["--frobnicate"], &bus);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(text(&out.stderr).contains("--frobnicate"), "{out:?}");
    assert!(text(&out.stderr).contains("usage: luchd"), "{out:?}");
    assert_eq!(s.called(), "", "nothing of the session was touched");
    assert!(
        std::fs::read_dir(s.config()).unwrap().next().is_none(),
        "nothing written"
    );
}

/// The running luchd is the one that owns dev.luch.Luch1: here the test owns it. Only on a private bus
/// (`dbus-run-session -- cargo test`): on a desktop's, where a real luchd owns the name, it is skipped.
#[test]
fn a_second_luchd_leaves_the_running_ones_session_alone() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let Ok(bus) = std::env::var("DBUS_SESSION_BUS_ADDRESS") else {
        return eprintln!("no session bus: skipped");
    };
    let owner = rt.block_on(async {
        zbus::connection::Builder::session()?
            .name(luch_proto::DBUS_NAME)?
            .allow_name_replacements(false)
            .replace_existing_names(false)
            .build()
            .await
    });
    let _owner = match owner {
        Ok(c) => c,
        Err(e) => return eprintln!("{} is not free here ({e}): skipped", luch_proto::DBUS_NAME),
    };
    let s = Sandbox::new();
    // What the running luchd will undo itself when it stops: its null sink, its virtual screen.
    std::fs::write(s.config().join("restore-audio"), "speakers 536870913").unwrap();
    std::fs::write(s.config().join("restore-mode"), "LUCH-1 1920x1080").unwrap();
    let out = s.luchd(&[], &bus);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(text(&out.stderr).contains("already running"), "{out:?}");
    assert_eq!(s.called(), "", "the running luchd's session was touched");
    assert!(s.config().join("restore-audio").exists());
    assert!(s.config().join("restore-mode").exists());
}
