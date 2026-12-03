//! luch-kms: see src/kms.c. Kept as a separate, minimal binary so only it needs CAP_SYS_ADMIN.
//!
//! `luch-kms --serve SOCKET [--uid N]` runs it as a small root service instead (for a sandboxed luchd, e.g. in
//! Flatpak, where file capabilities do not work): each connection to SOCKET sends one line of options
//! (`--size WxH --fps N --kbps N --codec h264|hevc|av1`), then gets the same stream and control a child would
//! (packets out, `k` in, end of connection quits). The socket belongs to `--uid` and is mode 0600.
use std::ffi::{c_char, c_int, c_ulong, CString, OsStr, OsString};
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixListener;
use std::process::{Command, Stdio};

extern "C" {
    fn luch_kms_main(argc: c_int, argv: *const *const c_char) -> c_int;
    fn chown(path: *const c_char, uid: u32, gid: u32) -> c_int;
    fn getauxval(kind: c_ulong) -> c_ulong;
    fn clearenv() -> c_int;
}

/// The kernel's mark on a program that runs with more rights than whoever started it: file capabilities, set-uid.
const AT_SECURE: c_ulong = 23;

/// Whether a variable is one of luch-kms's own settings.
fn own(name: &OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b"LUCH_")
}

/// With privileges (`setcap`), nothing of the caller's environment stays but luch-kms's own settings: the graphics
/// libraries it loads take paths of code from there, and not all of them hold back in such a process.
fn drop_foreign_environment() {
    // SAFETY: reads a value the kernel gave this process.
    if unsafe { getauxval(AT_SECURE) } == 0 {
        return;
    }
    let kept: Vec<(OsString, OsString)> = std::env::vars_os().filter(|(n, _)| own(n)).collect();
    // SAFETY: first thing in main, so nothing else is reading the environment.
    unsafe { clearenv() };
    for (name, value) in kept {
        std::env::set_var(name, value);
    }
    // Without HOME in the environment Mesa still finds the caller's, and would load shaders cached there.
    std::env::set_var("MESA_SHADER_CACHE_DISABLE", "true");
}

/// One option line from a client: only the options the grabber takes, with plain values.
fn options(line: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut it = line.split_whitespace();
    while let Some(k) = it.next() {
        let v = it.next()?;
        let ok = match k {
            "--size" => v
                .split_once('x')
                .is_some_and(|(w, h)| w.parse::<u32>().is_ok() && h.parse::<u32>().is_ok()),
            "--fps" | "--kbps" => v.parse::<u32>().is_ok(),
            "--codec" => ["h264", "hevc", "av1"].contains(&v),
            _ => false,
        };
        if !ok {
            return None;
        }
        out.push(k.to_string());
        out.push(v.to_string());
    }
    Some(out)
}

fn serve(path: &str, uid: Option<u32>) -> std::io::Result<()> {
    if let Some(dir) = std::path::Path::new(path).parent() {
        std::fs::create_dir_all(dir)?;
        if let Some(u) = uid {
            let c = CString::new(dir.to_string_lossy().as_bytes()).unwrap();
            // SAFETY: valid NUL-terminated path.
            unsafe { chown(c.as_ptr(), u, u32::MAX) };
        }
    }
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        if let Some(u) = uid {
            let c = CString::new(path).unwrap();
            // SAFETY: valid NUL-terminated path.
            unsafe { chown(c.as_ptr(), u, u32::MAX) };
        }
    }
    eprintln!("luch-kms: serving {path}");
    let exe = std::env::current_exe()?;
    for conn in listener.incoming() {
        let Ok(mut conn) = conn else { continue };
        // The first line, read byte by byte so nothing of the stream is swallowed.
        let mut line = Vec::new();
        let mut b = [0u8; 1];
        while line.len() < 256
            && conn.read(&mut b).map(|n| n == 1).unwrap_or(false)
            && b[0] != b'\n'
        {
            line.push(b[0]);
        }
        let Some(args) = options(&String::from_utf8_lossy(&line)) else {
            eprintln!("luch-kms: refused options");
            continue;
        };
        let Ok(input) = conn.try_clone() else {
            continue;
        };
        // One child per client and the loop goes on: two receivers can be shown to at once, and a session that is still
        // running (a phone left on) must not keep the next one waiting with a black picture.
        if let Ok(mut child) = Command::new(&exe)
            .args(args)
            .stdin(Stdio::from(OwnedFd::from(input)))
            .stdout(Stdio::from(OwnedFd::from(conn)))
            .spawn()
        {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
    Ok(())
}

const USAGE: &str = "\
luch-kms: the screen straight from KMS, encoded on the GPU, for luchd (it starts it; nothing to run by hand)

usage: luch-kms [--size WxH] [--fps N] [--kbps N] [--codec h264|hevc|av1] [--bench]
                                    packets on stdout, `k` on stdin for a key frame, EOF quits;
                                    --bench: no packets, timing on stderr
       luch-kms --serve SOCKET [--uid N]
                                    the same for a sandboxed luchd, one client a connection (as root)
       luch-kms --version | --help";

/// What luch-kms' command line asks for.
#[derive(Debug, PartialEq)]
enum Run {
    /// The grabber, with its options as given.
    Grab,
    Serve(String, Option<u32>),
    Print(String),
    Wrong(String),
}

fn command(args: &[String]) -> Run {
    match args {
        [a] if a == "--version" || a == "-V" => {
            return Run::Print(format!("luch-kms {}", env!("CARGO_PKG_VERSION")))
        }
        [a] if a == "--help" || a == "-h" => return Run::Print(USAGE.into()),
        _ => {}
    }
    if args.first().is_some_and(|a| a == "--serve") {
        return match args {
            [_, path] if !path.starts_with('-') => Run::Serve(path.clone(), None),
            [_, path, uid, n] if !path.starts_with('-') && uid == "--uid" => match n.parse() {
                Ok(n) => Run::Serve(path.clone(), Some(n)),
                Err(_) => Run::Wrong(format!("--uid takes a number, not {n}\n\n{USAGE}")),
            },
            _ => Run::Wrong(USAGE.into()),
        };
    }
    // The grabber's options, checked as a client's are; --bench anywhere among them.
    let line: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| *a != "--bench")
        .collect();
    match options(&line.join(" ")) {
        Some(_)
            if line
                .iter()
                .all(|a| !a.is_empty() && !a.contains(char::is_whitespace)) =>
        {
            Run::Grab
        }
        _ => Run::Wrong(format!("luch-kms takes no {}\n\n{USAGE}", args.join(" "))),
    }
}

fn main() {
    drop_foreign_environment(); // before any library gets to read it
    let args: Vec<String> = std::env::args().collect();
    match command(&args[1..]) {
        Run::Grab => {}
        Run::Serve(path, uid) => {
            if serve(&path, uid).is_err() {
                eprintln!("luch-kms: cannot serve {path}");
                std::process::exit(1);
            }
            return;
        }
        Run::Print(s) => {
            // Quietly when stdout is closed (`luch-kms --help | head -1`): no panic.
            use std::io::Write;
            let _ = writeln!(std::io::stdout(), "{s}");
            return;
        }
        Run::Wrong(s) => {
            eprintln!("{s}");
            std::process::exit(2);
        }
    }
    let args: Vec<CString> = args.into_iter().map(|a| CString::new(a).unwrap()).collect();
    let ptrs: Vec<*const c_char> = args.iter().map(|a| a.as_ptr()).collect();
    // SAFETY: argv-style array of valid C strings that outlives the call.
    std::process::exit(unsafe { luch_kms_main(ptrs.len() as c_int, ptrs.as_ptr()) });
}

#[cfg(test)]
mod tests {
    use super::{command, options, own, Run, USAGE};

    fn run(a: &[&str]) -> Run {
        command(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn only_the_grabbers_own_options_start_it() {
        assert_eq!(run(&[]), Run::Grab);
        assert_eq!(
            run(&[
                "--size",
                "1920x1080",
                "--fps",
                "60",
                "--kbps",
                "20000",
                "--codec",
                "av1"
            ]),
            Run::Grab
        );
        assert_eq!(run(&["--bench", "--size", "1280x720"]), Run::Grab);
        assert_eq!(
            run(&["--version"]),
            Run::Print(format!("luch-kms {}", env!("CARGO_PKG_VERSION")))
        );
        assert_eq!(run(&["-h"]), Run::Print(USAGE.into()));
        assert_eq!(
            run(&["--serve", "/run/luch/kms"]),
            Run::Serve("/run/luch/kms".into(), None)
        );
        assert_eq!(
            run(&["--serve", "/run/luch/kms", "--uid", "1000"]),
            Run::Serve("/run/luch/kms".into(), Some(1000))
        );
        for wrong in [
            &["--verbose"][..],
            &["--size"],
            &["--codec", "vp9"],
            &["--size", "1920x1080", "--version"],
            &["--serve"],
            &["--serve", "/run/luch/kms", "--uid", "me"],
            &["--size", "1920x1080 --fps"],
        ] {
            assert!(matches!(run(wrong), Run::Wrong(_)), "{wrong:?}");
        }
    }

    #[test]
    fn with_privileges_only_its_own_variables_are_kept() {
        for name in ["LUCH_KMS_CARD", "LUCH_ASPECT"] {
            assert!(own(name.as_ref()), "{name}");
        }
        for name in [
            "PATH",
            "__EGL_VENDOR_LIBRARY_DIRS",
            "LIBGL_DRIVERS_PATH",
            "MY_LUCH_",
            "luch_x",
        ] {
            assert!(!own(name.as_ref()), "{name}");
        }
    }

    #[test]
    fn a_client_names_one_of_the_three_codecs() {
        for codec in ["h264", "hevc", "av1"] {
            let line = format!("--size 1920x1080 --fps 60 --kbps 20000 --codec {codec}");
            assert_eq!(options(&line).unwrap().last().unwrap(), codec);
        }
        assert!(options("--codec vp9").is_none());
        assert!(
            options("--codec av1 --card /dev/dri/card0").is_none(),
            "only the grabber's options"
        );
        assert!(options("--size big").is_none());
    }
}
