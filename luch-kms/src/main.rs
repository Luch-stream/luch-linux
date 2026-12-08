//! luch-kms: see src/kms.c. Kept as a separate, minimal binary so only it needs CAP_SYS_ADMIN.
//!
//! `luch-kms --serve SOCKET [--uid N]` runs it as a small root service instead (for a sandboxed luchd, e.g. in
//! Flatpak, where file capabilities do not work): each connection to SOCKET sends one line of options
//! (`--size WxH --fps N --kbps N --codec h264|hevc|av1 [--encode cpu]`), then gets the same stream and control a
//! child would (packets out, `k` in, end of connection quits). The socket belongs to `--uid` and is mode 0600.
use std::ffi::{c_char, c_int, c_ulong, CString, OsStr, OsString};
use std::io::Read;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{fchown, OpenOptionsExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

extern "C" {
    fn luch_kms_main(argc: c_int, argv: *const *const c_char) -> c_int;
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
            "--fps" | "--kbps" | "--keepalive-ms" | "--max-fps" => v.parse::<u32>().is_ok(),
            "--codec" => ["h264", "hevc", "av1"].contains(&v),
            // H.264 on the CPU at once: luchd's last rung, after the GPU's encoders refused.
            "--encode" => ["va", "cpu"].contains(&v),
            "--profile" => ["constrained_baseline", "main", "high"].contains(&v),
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

/// The serving socket at `path`: mode 0600, `uid`'s, in a directory made `uid`'s. Root runs this in a directory that
/// user owns (`$XDG_RUNTIME_DIR`), so no link there may be followed: the directory is opened once, not through a link,
/// and the socket is made inside it as that user, leaving no owner or mode to change by name.
fn listen(path: &Path, uid: Option<u32>) -> std::io::Result<UnixListener> {
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty());
    let dir = dir.unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let dir = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(dir)?;
    if uid.is_some() {
        fchown(&dir, uid, None)?;
    }
    let socket = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd())).join(name);
    as_user(uid, || {
        // A link there goes, not what it points at.
        let _ = std::fs::remove_file(&socket);
        // Born 0600.
        // SAFETY: sets this process's file mode mask and puts it back; nothing else creates files meanwhile.
        let mask = unsafe { libc::umask(0o177) };
        let listener = UnixListener::bind(&socket);
        // SAFETY: as above.
        unsafe { libc::umask(mask) };
        listener
    })
}

/// `make` with the file system seeing this thread as `uid`: what it creates is theirs, and it can do no more there
/// than they could.
fn as_user<T>(uid: Option<u32>, make: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    let Some(uid) = uid else { return make() };
    // SAFETY: changes only this thread's file system identity, put back below. It reports no failure: asking for an
    // impossible one (-1) afterwards tells which is in force.
    let before = unsafe { libc::setfsuid(uid) } as u32;
    let made = if unsafe { libc::setfsuid(u32::MAX) } as u32 == uid {
        make()
    } else {
        Err(std::io::ErrorKind::PermissionDenied.into())
    };
    // SAFETY: as above.
    unsafe { libc::setfsuid(before) };
    made
}

fn serve(path: &str, uid: Option<u32>) -> std::io::Result<()> {
    let listener = listen(Path::new(path), uid)?;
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
luch-kms: the screen straight from KMS, encoded on the GPU or CPU, for luchd (it starts it; nothing to run by hand)

usage: luch-kms [--size WxH] [--fps N] [--kbps N] [--codec h264|hevc|av1] [--encode va|cpu]
                [--profile NAME] [--keepalive-ms N] [--max-fps N] [--bench]
                                    packets on stdout, `k` on stdin for a key frame, EOF quits;
                                    --bench: no packets, timing on stderr;
                                    an encoder that refuses exits with status 3,
                                    its last words starting \"encoder refused: \"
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
    use super::{command, listen, options, own, Run, USAGE};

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
    fn the_serving_socket_is_made_through_no_link() {
        use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
        use std::os::unix::net::UnixStream;
        let root = std::env::temp_dir().join(format!("luch-kms-serve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("elsewhere")).unwrap();
        let me = std::fs::metadata("/proc/self").unwrap().uid();
        let mode = |p: &str| {
            let meta = std::fs::symlink_metadata(root.join(p)).unwrap();
            meta.permissions().mode() & 0o777
        };
        let socket = root.join("luch/kms.sock");

        // A link where the directory should be: refused, and nothing made behind it.
        symlink(root.join("elsewhere"), root.join("luch")).unwrap();
        assert!(listen(&socket, Some(me)).is_err());
        assert!(!root.join("elsewhere/kms.sock").exists());

        // A link where the socket should be: replaced, its target left as it was.
        std::fs::remove_file(root.join("luch")).unwrap();
        std::fs::create_dir(root.join("luch")).unwrap();
        std::fs::write(root.join("other"), "x").unwrap();
        std::fs::set_permissions(root.join("other"), std::fs::Permissions::from_mode(0o644))
            .unwrap();
        symlink(root.join("other"), &socket).unwrap();
        let _listener = listen(&socket, Some(me)).unwrap();
        assert_eq!(std::fs::symlink_metadata(&socket).unwrap().uid(), me);
        if me != 0 {
            assert!(
                listen(&socket, Some(me.wrapping_add(1))).is_err(),
                "only root may make one for someone else"
            );
        }
        let _listener = listen(&socket, Some(me)).unwrap();
        assert_eq!(mode("other"), 0o644);
        assert_eq!(std::fs::read(root.join("other")).unwrap(), b"x");
        assert_eq!(mode("luch/kms.sock"), 0o600);
        UnixStream::connect(&socket).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_client_names_one_of_the_three_codecs() {
        for codec in ["h264", "hevc", "av1"] {
            let line = format!("--size 1920x1080 --fps 60 --kbps 20000 --codec {codec}");
            assert_eq!(options(&line).unwrap().last().unwrap(), codec);
        }
        assert!(options("--codec vp9").is_none());
        // A Miracast sink's session: a promised profile, and a frame every 16 ms on a still screen.
        assert!(options(
            "--codec h264 --profile constrained_baseline --keepalive-ms 16 --max-fps 60"
        )
        .is_some());
        assert!(options("--max-fps fast").is_none());
        assert!(options("--profile main10").is_none());
        assert!(options("--keepalive-ms soon").is_none());
        assert!(
            options("--codec av1 --card /dev/dri/card0").is_none(),
            "only the grabber's options"
        );
        assert!(options("--size big").is_none());
    }

    /// luchd's last rung of the fast mode: H.264 on the CPU, asked for (an encoder on the GPU that opened and then
    /// refused its first frames).
    #[test]
    fn a_client_may_ask_for_the_cpu() {
        for way in ["va", "cpu"] {
            let line = format!("--codec h264 --encode {way}");
            assert_eq!(options(&line).unwrap().last().unwrap(), way);
        }
        assert!(options("--encode gpu").is_none());
        assert_eq!(run(&["--codec", "h264", "--encode", "cpu"]), Run::Grab);
    }

    extern "C" {
        fn luch_kms_encoder_refusal(
            render: *const std::ffi::c_char,
            codec: *const std::ffi::c_char,
            cpu: std::ffi::c_int,
            why: *mut std::ffi::c_char,
            n: usize,
        ) -> std::ffi::c_int;
    }

    /// Whether luch-kms' encoder opens on `render` (as it does for a show, at a small size), and its words if not.
    fn refusal(render: &str, codec: &str, cpu: bool) -> Option<String> {
        let (render, codec) = (
            std::ffi::CString::new(render).unwrap(),
            std::ffi::CString::new(codec).unwrap(),
        );
        let mut why = [0 as std::ffi::c_char; 256];
        // SAFETY: valid C strings and a buffer of its length; the C side NUL-terminates it.
        let r = unsafe {
            luch_kms_encoder_refusal(
                render.as_ptr(),
                codec.as_ptr(),
                cpu as std::ffi::c_int,
                why.as_mut_ptr(),
                why.len(),
            )
        };
        // SAFETY: NUL-terminated by the C side (zeroed before).
        (r != 0).then(|| {
            unsafe { std::ffi::CStr::from_ptr(why.as_ptr()) }
                .to_string_lossy()
                .into_owned()
        })
    }

    /// AV1 and HEVC have no fallback in luch-kms: without their VA-API encoder it refuses, in words that say so (and
    /// that luchd tells from a screen that is off or a missing permission). H.264 goes to the CPU instead.
    #[test]
    fn an_encoder_that_will_not_open_is_a_refusal() {
        let nowhere = "/nonexistent/renderD199";
        for codec in ["av1_vaapi", "hevc_vaapi"] {
            let why = refusal(nowhere, codec, false).expect("refused");
            assert!(why.contains(codec) || why.contains("vaapi"), "{why}");
        }
        // This FFmpeg's software H.264 (CI's has libx264): no refusal, with or without the CPU asked for.
        let has_sw = refusal(nowhere, "h264_vaapi", true).is_none();
        if has_sw {
            assert_eq!(refusal(nowhere, "h264_vaapi", false), None);
        } else {
            assert!(refusal(nowhere, "h264_vaapi", false).is_some());
        }
    }

    extern "C" {
        fn luch_kms_frag_source(uv: std::ffi::c_int, n: std::ffi::c_int) -> *mut std::ffi::c_char;
        fn luch_kms_shaders_refusal(
            n: std::ffi::c_int,
            why: *mut std::ffi::c_char,
            len: usize,
        ) -> std::ffi::c_int;
        fn luch_kms_broke(
            dry: *mut std::ffi::c_int,
            got: std::ffi::c_int,
            given: std::ffi::c_long,
            fail_after: std::ffi::c_long,
        ) -> *const std::ffi::c_char;
    }

    /// The layer counts luch-kms tries, as programs() does: six, then three, then one.
    const LAYER_TRIES: [i32; 3] = [6, 3, 1];

    /// The fragment shader luch-kms builds for `n` layers (Y, or UV with `uv`).
    fn frag_source(uv: bool, n: i32) -> String {
        // SAFETY: returns a malloc'ed NUL-terminated string (or exits on no memory), freed here.
        unsafe {
            let p = luch_kms_frag_source(uv as std::ffi::c_int, n);
            let s = std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned();
            libc::free(p.cast());
            s
        }
    }

    /// NVIDIA's GLSL compiler takes no sampler as a function's parameter (LUCH-3N: "error C1102: incompatible type
    /// for parameter #2"), though GLSL ES allows it: every layer's texture is read where its sampler is named, so a
    /// sampler's type is never written between a function's parentheses.
    #[test]
    fn no_shader_function_takes_a_sampler() {
        for n in LAYER_TRIES {
            for uv in [false, true] {
                let src = frag_source(uv, n);
                let mut depth = 0i32;
                for (at, ch) in src.char_indices() {
                    match ch {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ if depth > 0 && src[at..].starts_with("sampler") => {
                            let line = src[..at].matches('\n').count() + 1;
                            panic!("{n} layer(s), uv {uv}: a sampler in parentheses on line {line}:\n{src}");
                        }
                        _ => {}
                    }
                }
                for i in 0..n {
                    assert!(
                        src.contains(&format!("texture(l{i},")),
                        "{n} layer(s): l{i} is not read\n{src}"
                    );
                }
            }
        }
    }

    /// Every program luch-kms may ask a driver for builds, here on Mesa's software GL (llvmpipe, EGL surfaceless).
    /// Without a GLES 3 context to build them in (no Mesa), there is nothing to check.
    #[test]
    fn the_shaders_build() {
        for n in LAYER_TRIES {
            let mut why = [0 as std::ffi::c_char; 2048];
            // SAFETY: a buffer of its length; the C side NUL-terminates it.
            let r = unsafe { luch_kms_shaders_refusal(n, why.as_mut_ptr(), why.len()) };
            // SAFETY: NUL-terminated by the C side.
            let why = unsafe { std::ffi::CStr::from_ptr(why.as_ptr()) }.to_string_lossy();
            if r < 0 {
                // CI has Mesa (LUCH_KMS_GL_REQUIRED=1): a missing context there is a failure, not a skip.
                assert!(
                    std::env::var_os("LUCH_KMS_GL_REQUIRED").is_none(),
                    "no EGL/GLES 3 context, and CI asks for one"
                );
                eprintln!("no EGL/GLES 3 context here: the shaders are not built");
                return;
            }
            assert_eq!(r, 0, "{n} layer(s): {why}");
            eprintln!("{n} layer(s): the shaders build on {why}");
        }
    }

    /// What one picture given to the encoder came to: None while the show goes on, else why its encoder broke.
    fn broke(dry: &mut i32, got: bool, given: i64, fail_after: i64) -> Option<String> {
        // SAFETY: a valid pointer; the C side returns NULL or a static string.
        let w = unsafe { luch_kms_broke(dry, got as std::ffi::c_int, given as _, fail_after as _) };
        (!w.is_null()).then(|| {
            unsafe { std::ffi::CStr::from_ptr(w) }
                .to_string_lossy()
                .into_owned()
        })
    }

    /// An encoder that took pictures and gave none for a long while has stopped (a GPU that reset, a driver gone
    /// wrong): luch-kms ends as for a refusal, and luchd goes on with the next rung of its ladder. A packet out in
    /// between starts the count again. LUCH_ENCODER=fail-after:N breaks it on purpose, for a test of that.
    #[test]
    fn an_encoder_that_gives_no_pictures_broke_mid_show() {
        let mut dry = 0;
        for given in 1..120 {
            assert_eq!(broke(&mut dry, false, given, 0), None);
        }
        assert_eq!(broke(&mut dry, true, 120, 0), None);
        for given in 121..240 {
            assert_eq!(broke(&mut dry, false, given, 0), None);
        }
        assert_eq!(
            broke(&mut dry, false, 240, 0).as_deref(),
            Some("no picture out of the encoder for 120 pictures in")
        );
        let mut dry = 0;
        assert_eq!(broke(&mut dry, true, 299, 300), None);
        assert_eq!(
            broke(&mut dry, true, 300, 300).as_deref(),
            Some("LUCH_ENCODER=fail-after: broken on purpose")
        );
    }
}
