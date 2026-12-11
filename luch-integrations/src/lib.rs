//! Luch in the desktops (docs/desktop-integration.md): GNOME Shell's extension, KDE Plasma's widget, Phosh's tile
//! and the menus of GNOME Files and Dolphin. None of them is needed: luchd, luchctl and the window work on any Linux.
//! Each is found here, installed for one person from the copy Luch ships (`share/luch/integrations`, no network), kept
//! up to date with Luch, and left alone where the system's own package brought it.
//!
//! Only files and the desktops' own programs (`gnome-extensions`, `kpackagetool6`, `gsettings`), each asked only on
//! the desktop it belongs to: nothing here links a desktop's library.

use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use serde_json::{json, Value};

/// The GNOME Shell extension's uuid, its folder's name.
pub const GNOME_UUID: &str = "luch@toxblh.github.io";
/// The KDE Plasma widget's id (packaging/plasmoid/metadata.json), its folder's name.
pub const PLASMOID: &str = "toxblh.luch.panel";
/// Phosh's name for the tile (phosh-plugin/meson.build).
pub const PHOSH_TILE: &str = "luch-quick-setting";
/// Dolphin's menu entries.
const SERVICE_MENUS: [&str; 2] = ["luch-show.desktop", "luch-present.desktop"];
/// Where Plasma 6 reads a person's service menus, then Plasma 5.
const SERVICE_MENU_DIRS: [&str; 2] = ["kio/servicemenus", "kservices5/ServiceMenus"];
/// Phosh's settings of plugins: from 0.59 on, then before.
const PHOSH_SCHEMAS: [&str; 2] = ["mobi.phosh.shell.plugins", "sm.puri.phosh.plugins"];

/// One of the desktop integrations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Gnome,
    Plasma,
    Phosh,
    Nautilus,
    Dolphin,
}

pub const KINDS: [Kind; 5] = [
    Kind::Gnome,
    Kind::Plasma,
    Kind::Phosh,
    Kind::Nautilus,
    Kind::Dolphin,
];

impl Kind {
    /// Its name in the D-Bus API and on the command line, and its folder in `share/luch/integrations`.
    pub fn id(self) -> &'static str {
        match self {
            Kind::Gnome => "gnome-shell",
            Kind::Plasma => "plasma",
            Kind::Phosh => "phosh",
            Kind::Nautilus => "nautilus",
            Kind::Dolphin => "dolphin",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        KINDS.into_iter().find(|k| k.id() == s)
    }

    /// The distribution's package that brings it for everyone (build-aux/altlinux/luch.spec.in).
    pub fn package(self) -> &'static str {
        match self {
            Kind::Gnome => "gnome-shell-extension-luch",
            Kind::Plasma => "plasma-applet-luch",
            Kind::Phosh => "luch-phosh",
            Kind::Nautilus => "luch-nautilus",
            Kind::Dolphin => "luch-dolphin",
        }
    }
}

/// Where things are: the person's folders, the system's, the programs and Luch's own copies. From the process
/// ([`Env::from_process`]), or a test's temporary home.
#[derive(Clone, Debug)]
pub struct Env {
    pub home: PathBuf,
    /// `$XDG_DATA_HOME`, else `~/.local/share`.
    pub data_home: PathBuf,
    /// `$XDG_CONFIG_HOME`, else `~/.config`.
    pub config_home: PathBuf,
    /// `$XDG_DATA_DIRS`, else `/usr/local/share:/usr/share`: where packages put shared files.
    pub data_dirs: Vec<PathBuf>,
    /// Where programs are looked for: `$PATH`.
    pub path: Vec<PathBuf>,
    /// Where helpers that are no command live (`/usr/libexec/phosh`).
    pub libexec: Vec<PathBuf>,
    /// The library folders a package puts Phosh's plugins under (`<dir>/phosh/plugins`).
    pub lib_dirs: Vec<PathBuf>,
    /// The copies this Luch ships (`share/luch/integrations`); None when none were installed with it.
    pub shipped: Option<PathBuf>,
    /// The folder of luchctl, for the menus' `Exec=` lines; None where it is on every PATH (`/usr/bin`).
    pub bin: Option<PathBuf>,
    /// `$XDG_CURRENT_DESKTOP`.
    pub desktop: String,
    /// The system's state of Luch (`/var/lib/luch`): what its package found when it was upgraded.
    pub system_state: PathBuf,
}

fn split_paths(v: Option<OsString>, default: &str) -> Vec<PathBuf> {
    let v = v
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.into());
    std::env::split_paths(&v).collect()
}

impl Env {
    /// The running session's places; None without a home.
    pub fn from_process() -> Option<Env> {
        let var = std::env::var_os;
        let home = PathBuf::from(var("HOME").filter(|h| !h.is_empty())?);
        let data_home = var("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map_or_else(|| home.join(".local/share"), PathBuf::from);
        let config_home = var("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map_or_else(|| home.join(".config"), PathBuf::from);
        let data_dirs = split_paths(var("XDG_DATA_DIRS"), "/usr/local/share:/usr/share");
        let mut path = split_paths(var("PATH"), "/usr/local/bin:/usr/bin:/bin");
        // A user service's PATH may be short; the desktops' programs are in the system's folders.
        for p in ["/usr/local/bin", "/usr/bin", "/bin"] {
            if !path.iter().any(|q| q == Path::new(p)) {
                path.push(p.into());
            }
        }
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(Path::to_path_buf));
        Some(Env {
            shipped: shipped_dir(
                var("LUCH_INTEGRATIONS").map(PathBuf::from),
                exe_dir.as_deref(),
                &data_home,
                &data_dirs,
            ),
            bin: exe_dir
                .filter(|d| d.join("luchctl").exists() && !system_bin(d) && !cargo_target(d)),
            home,
            data_home,
            config_home,
            data_dirs,
            path,
            libexec: ["/usr/libexec", "/usr/lib/phosh", "/usr/local/libexec"]
                .map(PathBuf::from)
                .to_vec(),
            lib_dirs: lib_dirs(Path::new("/usr/lib")),
            desktop: std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
            system_state: PathBuf::from("/var/lib/luch"),
        })
    }

    /// A program by its name on `path`.
    pub fn tool(&self, name: &str) -> Option<PathBuf> {
        self.path
            .iter()
            .map(|d| d.join(name))
            .find(|p| is_executable(p))
    }

    /// Runs a program of the desktop with this environment's folders; None when it is not there or does not start.
    /// A program being written at that moment (a package manager updating it) is "Text file busy" for a moment: it
    /// is tried again for up to a second before it counts as not starting.
    fn run(&self, name: &str, args: &[&str]) -> Option<Output> {
        let tool = self.tool(name)?;
        let mut tries = 0;
        loop {
            let r = Command::new(&tool)
                .args(args)
                .env("HOME", &self.home)
                .env("XDG_DATA_HOME", &self.data_home)
                .env("XDG_CONFIG_HOME", &self.config_home)
                // Their words are read here: `Enabled: Yes`, not a translation.
                .env("LC_ALL", "C")
                .env_remove("LANGUAGE")
                .stdin(std::process::Stdio::null())
                .output();
            match r {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 20 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                r => return r.ok(),
            }
        }
    }

    /// Runs it and says whether it succeeded.
    fn ran(&self, name: &str, args: &[&str]) -> bool {
        self.run(name, args).is_some_and(|o| o.status.success())
    }

    fn named(&self, name: &str) -> bool {
        self.desktop
            .split(':')
            .any(|d| d.eq_ignore_ascii_case(name))
    }

    /// The session is GNOME Shell's. Budgie and GNOME Flashback call themselves GNOME too, but run no GNOME Shell.
    pub fn gnome_shell_session(&self) -> bool {
        self.named("gnome")
            && !self.desktop.split(':').any(|d| {
                let d = d.to_ascii_lowercase();
                d == "budgie" || d.starts_with("gnome-flashback")
            })
    }

    /// The session is KDE Plasma's.
    pub fn plasma_session(&self) -> bool {
        self.named("kde")
    }
}

/// Folders every session's PATH has: luchctl there is found by its name.
fn system_bin(dir: &Path) -> bool {
    ["/usr/bin", "/bin", "/usr/local/bin"]
        .iter()
        .any(|d| dir == Path::new(d))
}

/// A build's folder (`target/debug`): gone with the next `cargo clean`, no place for a menu to point at.
fn cargo_target(dir: &Path) -> bool {
    let mut parts = dir.components().rev();
    let profile = parts.next();
    profile.is_some_and(|p| matches!(p.as_os_str().to_str(), Some("debug" | "release")))
        && parts.next().is_some_and(|t| t.as_os_str() == "target")
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

/// Luch's copies: `$LUCH_INTEGRATIONS`, else beside the programs (`/usr/bin` → `/usr/share/luch/integrations`,
/// `~/.local/bin` → `~/.local/share/luch/integrations`), else in the person's or the system's data folders.
pub fn shipped_dir(
    given: Option<PathBuf>,
    exe_dir: Option<&Path>,
    data_home: &Path,
    data_dirs: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(given) = given {
        return Some(given).filter(|d| d.is_dir());
    }
    let beside = exe_dir
        .and_then(Path::parent)
        .map(|prefix| prefix.join("share/luch/integrations"));
    beside
        .into_iter()
        .chain(std::iter::once(data_home.join("luch/integrations")))
        .chain(data_dirs.iter().map(|d| d.join("luch/integrations")))
        .find(|d| d.is_dir())
}

/// The library folders Phosh's plugins may be under: lib64, lib and Debian's `lib/<triplet>`.
pub fn lib_dirs(usr_lib: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = ["/usr/lib64", "/usr/local/lib64", "/usr/local/lib"]
        .map(PathBuf::from)
        .to_vec();
    dirs.push(usr_lib.to_path_buf());
    if let Ok(entries) = fs::read_dir(usr_lib) {
        let mut triplets: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains("-linux-"))
            .map(|e| e.path())
            .collect();
        triplets.sort();
        dirs.extend(triplets);
    }
    dirs
}

/// Where an integration is installed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Where {
    Nowhere,
    /// In the person's home, by Luch.
    User,
    /// By the system's package, for everyone.
    System,
}

impl Where {
    pub fn as_str(self) -> &'static str {
        match self {
            Where::Nowhere => "none",
            Where::User => "user",
            Where::System => "system",
        }
    }
}

/// One integration on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub kind: Kind,
    /// Its desktop or file manager is on this computer: offered only then.
    pub here: bool,
    /// The system's copy wins over Luch's own in what is said: a person's copy beside it is [`Status::user_copy`].
    pub installed: Where,
    /// A copy in the person's home (also one beside the system's, which then hides it).
    pub user_copy: bool,
    /// Switched on, where that is apart from installing (GNOME's extension, Plasma's widget in a panel or the
    /// system tray, Phosh's tile); None where it is not known or not a thing.
    pub enabled: Option<bool>,
    /// The installed copy's version, where it has one.
    pub version: String,
    /// The version of the copy this Luch ships; empty when it ships none.
    pub shipped: String,
    /// The person's copy differs from the one this Luch ships.
    pub update: bool,
    /// Luch can install it for this person (Phosh's tile only comes with the system's package).
    pub can_install: bool,
    /// What it needs that is missing: a package's name (`nautilus-python`).
    pub needs: String,
    /// A new login is needed before the desktop shows the installed copy.
    pub relogin: bool,
}

impl Status {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.kind.id(),
            "here": self.here,
            "installed": self.installed.as_str(),
            "user_copy": self.user_copy,
            "enabled": self.enabled,
            "version": self.version,
            "shipped": self.shipped,
            "update": self.update,
            "can_install": self.can_install,
            "needs": self.needs,
            "package": self.kind.package(),
            "relogin": self.relogin,
        })
    }
}

/// What a person does after an install, for the front-ends to say in their words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    Nothing,
    /// Log out and back in: GNOME Shell loads extensions at login.
    Relogin,
    /// Put the widget in a panel (it is in the system tray already).
    AddWidget,
    /// Close GNOME Files once (`nautilus -q`): it reads its extensions when it starts.
    RestartFiles,
    /// Turn the tile on in Phosh's quick settings (Mobile Settings) where Luch could not.
    TurnOnTile,
}

impl Next {
    pub fn as_str(self) -> &'static str {
        match self {
            Next::Nothing => "",
            Next::Relogin => "relogin",
            Next::AddWidget => "add-widget",
            Next::RestartFiles => "restart-files",
            Next::TurnOnTile => "turn-on-tile",
        }
    }
}

/// Every integration, whether its desktop is here or not.
pub fn all(env: &Env) -> Vec<Status> {
    KINDS.into_iter().map(|k| status(env, k)).collect()
}

/// The folder or file of the copy Luch ships.
fn shipped_copy(env: &Env, kind: Kind) -> Option<PathBuf> {
    let base = env.shipped.as_ref()?.join(kind.id());
    let p = match kind {
        Kind::Gnome => base.join(GNOME_UUID),
        Kind::Plasma => base.join(PLASMOID),
        Kind::Nautilus => base.join("luch.py"),
        Kind::Dolphin => base,
        Kind::Phosh => return None,
    };
    p.exists().then_some(p)
}

/// The person's copy: a folder, or for the menus their first file.
fn user_path(env: &Env, kind: Kind) -> PathBuf {
    let d = &env.data_home;
    match kind {
        Kind::Gnome => d.join("gnome-shell/extensions").join(GNOME_UUID),
        Kind::Plasma => d.join("plasma/plasmoids").join(PLASMOID),
        Kind::Nautilus => d.join("nautilus-python/extensions/luch.py"),
        Kind::Dolphin => d.join(SERVICE_MENU_DIRS[0]).join(SERVICE_MENUS[0]),
        Kind::Phosh => PathBuf::new(),
    }
}

/// The system's copy, where a package put one.
fn system_path(env: &Env, kind: Kind) -> Option<PathBuf> {
    let in_data = |rel: &str| {
        env.data_dirs
            .iter()
            .map(|d| d.join(rel))
            .find(|p| p.exists())
    };
    match kind {
        Kind::Gnome => in_data(&format!("gnome-shell/extensions/{GNOME_UUID}")),
        Kind::Plasma => in_data(&format!("plasma/plasmoids/{PLASMOID}")),
        Kind::Nautilus => in_data("nautilus-python/extensions/luch.py"),
        Kind::Dolphin => SERVICE_MENU_DIRS
            .iter()
            .find_map(|dir| in_data(&format!("{dir}/{}", SERVICE_MENUS[0]))),
        Kind::Phosh => env
            .lib_dirs
            .iter()
            .map(|d| d.join("phosh/plugins").join(format!("{PHOSH_TILE}.plugin")))
            .find(|p| p.exists()),
    }
}

/// Whether the desktop or file manager is on this computer.
fn here(env: &Env, kind: Kind) -> bool {
    match kind {
        Kind::Gnome => env.tool("gnome-shell").is_some(),
        Kind::Plasma => env.tool("plasmashell").is_some(),
        Kind::Phosh => {
            env.tool("phosh").is_some()
                || env.tool("phosh-session").is_some()
                || env.libexec.iter().any(|d| is_executable(&d.join("phosh")))
        }
        Kind::Nautilus => env.tool("nautilus").is_some(),
        Kind::Dolphin => env.tool("dolphin").is_some(),
    }
}

/// The version a copy says of itself.
fn version_of(kind: Kind, copy: &Path) -> String {
    let meta = || -> Option<Value> {
        serde_json::from_str(&fs::read_to_string(copy.join("metadata.json")).ok()?).ok()
    };
    let v = match kind {
        Kind::Gnome => meta().and_then(|m| {
            m.get("version-name")
                .and_then(Value::as_str)
                .map(String::from)
                .or_else(|| match m.get("version")? {
                    Value::String(v) => Some(v.clone()),
                    Value::Number(v) => Some(v.to_string()),
                    _ => None,
                })
        }),
        Kind::Plasma => meta().and_then(|m| m["KPlugin"]["Version"].as_str().map(String::from)),
        _ => None,
    };
    v.unwrap_or_default()
}

/// The status of one integration.
pub fn status(env: &Env, kind: Kind) -> Status {
    let shipped = shipped_copy(env, kind);
    let system = system_path(env, kind);
    let user = user_path(env, kind);
    let user_copy = kind != Kind::Phosh && user.exists();
    let installed = match (&system, user_copy) {
        (Some(_), _) => Where::System,
        (None, true) => Where::User,
        (None, false) => Where::Nowhere,
    };
    let version = match (user_copy, &system) {
        (true, _) => version_of(kind, &user),
        (false, Some(s)) => version_of(kind, s),
        _ => String::new(),
    };
    let update = user_copy
        && shipped
            .as_ref()
            .is_some_and(|s| differs(env, kind, s, &user));
    let here = here(env, kind);
    let enabled = match installed {
        Where::Nowhere => None,
        _ if !here => None,
        _ => enabled(env, kind),
    };
    let needs = match kind {
        Kind::Nautilus if here && !nautilus_python(env) => "nautilus-python".into(),
        _ => String::new(),
    };
    let relogin = kind == Kind::Gnome && installed != Where::Nowhere && gnome_relogin(env);
    Status {
        kind,
        here,
        installed,
        user_copy,
        enabled,
        version,
        shipped: shipped
            .as_ref()
            .map(|s| version_of(kind, s))
            .unwrap_or_default(),
        update,
        can_install: shipped.is_some(),
        needs,
        relogin,
    }
}

/// Whether the person's copy is not what Luch would install now.
fn differs(env: &Env, kind: Kind, shipped: &Path, user: &Path) -> bool {
    match kind {
        Kind::Gnome | Kind::Plasma => !same_tree(shipped, user),
        Kind::Nautilus => fs::read(shipped).ok() != fs::read(user).ok(),
        Kind::Dolphin => SERVICE_MENUS.iter().any(|name| {
            let want = fs::read_to_string(shipped.join(name))
                .ok()
                .map(|t| with_luchctl(&t, env.bin.as_deref()));
            SERVICE_MENU_DIRS
                .iter()
                .any(|dir| fs::read_to_string(env.data_home.join(dir).join(name)).ok() != want)
        }),
        Kind::Phosh => false,
    }
}

/// Two folders hold the same files with the same contents.
fn same_tree(a: &Path, b: &Path) -> bool {
    fn files(root: &Path, at: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
        for e in fs::read_dir(at)? {
            let e = e?;
            let p = e.path();
            if e.file_type()?.is_dir() {
                files(root, &p, out)?;
            } else {
                out.push(p.strip_prefix(root).unwrap_or(&p).to_path_buf());
            }
        }
        Ok(())
    }
    let (mut x, mut y) = (Vec::new(), Vec::new());
    if files(a, a, &mut x).is_err() || files(b, b, &mut y).is_err() {
        return false;
    }
    x.sort();
    y.sort();
    x == y
        && x.iter()
            .all(|f| fs::read(a.join(f)).ok() == fs::read(b.join(f)).ok())
}

/// A menu's `Exec=luchctl …` with luchctl's folder where a session's PATH may not have it (`~/.local/bin`).
pub fn with_luchctl(text: &str, bin: Option<&Path>) -> String {
    let Some(bin) = bin else {
        return text.to_string();
    };
    let full = format!("Exec={} ", exec_arg(&bin.join("luchctl").to_string_lossy()));
    text.lines()
        .map(|l| match l.strip_prefix("Exec=luchctl ") {
            Some(rest) => format!("{full}{rest}"),
            None => l.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
        + if text.ends_with('\n') { "\n" } else { "" }
}

/// One argument of an `Exec=` line (Desktop Entry Specification, "The Exec key"): quoted where it has a reserved
/// character, with `"`, `` ` ``, `$` and `\` escaped inside the quotes, then every `\` doubled as the string value
/// it is in, and `%` written `%%`.
pub fn exec_arg(arg: &str) -> String {
    const RESERVED: &str = " \t\n\"'\\><~|&;$*?#()`%=";
    if !arg.is_empty() && !arg.chars().any(|c| RESERVED.contains(c)) {
        return arg.to_string();
    }
    let mut quoted = String::from('"');
    for c in arg.chars() {
        match c {
            '"' | '`' | '$' | '\\' => quoted.push('\\'),
            // A literal percent sign is `%%` in an Exec line.
            '%' => quoted.push('%'),
            _ => {}
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted.replace('\\', "\\\\")
}

fn nautilus_python(env: &Env) -> bool {
    env.lib_dirs.iter().any(|d| {
        ["nautilus/extensions-4", "nautilus/extensions-3.0"]
            .iter()
            .any(|e| d.join(e).join("libnautilus-python.so").exists())
    })
}

// ---------- switched on ----------

fn enabled(env: &Env, kind: Kind) -> Option<bool> {
    match kind {
        Kind::Gnome => gnome_enabled(env),
        Kind::Plasma => Some(plasma_enabled(env)),
        Kind::Phosh => phosh_tiles(env).map(|(_, tiles)| tiles.iter().any(|t| t == PHOSH_TILE)),
        Kind::Nautilus | Kind::Dolphin => None,
    }
}

/// What GNOME Shell says of the extension (`gnome-extensions info`): None when it does not know it (not running, or
/// installed since the login on Wayland).
fn gnome_info(env: &Env) -> Option<String> {
    let o = env.run("gnome-extensions", &["info", GNOME_UUID])?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// `Enabled: Yes` (GNOME 46 on), or the state ACTIVE (46 on) or ENABLED (before).
fn info_says_on(info: &str) -> bool {
    info.lines().any(|l| {
        let l = l.trim();
        l.eq_ignore_ascii_case("Enabled: Yes")
            || l.strip_prefix("State:")
                .is_some_and(|s| matches!(s.trim(), "ACTIVE" | "ENABLED"))
    })
}

fn gnome_enabled(env: &Env) -> Option<bool> {
    if let Some(info) = gnome_info(env) {
        return Some(info_says_on(&info));
    }
    // The shell does not know it yet: what it will do at the next login.
    let list = |key| gsettings_list(env, "org.gnome.shell", key);
    let on = list("enabled-extensions")?;
    let off = list("disabled-extensions").unwrap_or_default();
    Some(on.iter().any(|u| u == GNOME_UUID) && !off.iter().any(|u| u == GNOME_UUID))
}

/// Installed but not loaded by the running GNOME Shell: GNOME Shell takes new extensions at the next login.
fn gnome_relogin(env: &Env) -> bool {
    if !env.gnome_shell_session() || env.tool("gnome-extensions").is_none() {
        return false;
    }
    match gnome_info(env) {
        None => true,
        // The shell runs another version than the files hold (updated since the login).
        Some(info) => {
            let running = info.lines().find_map(|l| {
                l.trim()
                    .strip_prefix("Version:")
                    .map(|v| v.trim().to_string())
            });
            let copy = user_path(env, Kind::Gnome);
            let copy = if copy.exists() {
                copy
            } else {
                match system_path(env, Kind::Gnome) {
                    Some(s) => s,
                    None => return false,
                }
            };
            running.is_some_and(|v| v != version_of(Kind::Gnome, &copy))
        }
    }
}

/// The widget is in a panel or the system tray: Plasma's layout names it in a `plugin=` line, or among the tray's
/// `extraItems` (a tray item it shows; `knownItems` lists also those switched off).
fn plasma_enabled(env: &Env) -> bool {
    let layout = env
        .config_home
        .join("plasma-org.kde.plasma.desktop-appletsrc");
    let Ok(text) = fs::read_to_string(layout) else {
        return false;
    };
    text.lines().any(|l| {
        let l = l.trim();
        l == format!("plugin={PLASMOID}")
            || l.strip_prefix("extraItems=")
                .is_some_and(|items| items.split(',').any(|i| i.trim() == PLASMOID))
    })
}

// ---------- gsettings ----------

/// A string array as gsettings prints it: `['a', 'b']`, `@as []`.
pub fn parse_strv(text: &str) -> Option<Vec<String>> {
    let t = text.trim();
    let t = t.strip_prefix("@as").map_or(t, str::trim);
    let inner = t.strip_prefix('[')?.strip_suffix(']')?;
    let mut out = Vec::new();
    let mut chars = inner.chars().peekable();
    loop {
        while chars.peek().is_some_and(|c| c.is_whitespace() || *c == ',') {
            chars.next();
        }
        let Some(quote) = chars.next() else {
            return Some(out);
        };
        if quote != '\'' && quote != '"' {
            return None;
        }
        let mut s = String::new();
        loop {
            match chars.next()? {
                // GVariant's text format: `\\n`, `\\uXXXX` and the like; an escape not known here is no list read.
                '\\' => s.push(match chars.next()? {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    'v' => '\u{b}',
                    c @ ('\\' | '\'' | '"') => c,
                    u @ ('u' | 'U') => {
                        let n = if u == 'u' { 4 } else { 8 };
                        let hex: String = (0..n).map_while(|_| chars.next()).collect();
                        if hex.len() != n {
                            return None;
                        }
                        char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?
                    }
                    _ => return None,
                }),
                c if c == quote => break,
                c => s.push(c),
            }
        }
        out.push(s);
    }
}

/// A string array as gsettings takes it.
pub fn format_strv(items: &[String]) -> String {
    let quoted: Vec<String> = items
        .iter()
        .map(|i| {
            let mut q = String::from("'");
            for c in i.chars() {
                match c {
                    '\\' | '\'' => {
                        q.push('\\');
                        q.push(c);
                    }
                    c if c.is_control() => q.push_str(&format!("\\u{:04x}", c as u32)),
                    c => q.push(c),
                }
            }
            q + "'"
        })
        .collect();
    format!("[{}]", quoted.join(", "))
}

fn gsettings_list(env: &Env, schema: &str, key: &str) -> Option<Vec<String>> {
    let o = env.run("gsettings", &["get", schema, key])?;
    if !o.status.success() {
        return None;
    }
    parse_strv(&String::from_utf8_lossy(&o.stdout))
}

fn gsettings_set_list(env: &Env, schema: &str, key: &str, items: &[String]) -> bool {
    env.ran("gsettings", &["set", schema, key, &format_strv(items)])
}

/// Phosh's schema of plugins this Phosh has, and the tiles on in its quick settings.
fn phosh_tiles(env: &Env) -> Option<(&'static str, Vec<String>)> {
    PHOSH_SCHEMAS
        .into_iter()
        .find_map(|schema| gsettings_list(env, schema, "quick-settings").map(|t| (schema, t)))
}

/// Puts Luch's tile among Phosh's quick settings, after those already there; false where Phosh has no such setting.
pub fn enable_phosh(env: &Env) -> bool {
    let Some((schema, mut tiles)) = phosh_tiles(env) else {
        return false;
    };
    if tiles.iter().any(|t| t == PHOSH_TILE) {
        return true;
    }
    tiles.push(PHOSH_TILE.into());
    gsettings_set_list(env, schema, "quick-settings", &tiles)
}

/// Takes the tile out of Phosh's quick settings, leaving the others.
pub fn disable_phosh(env: &Env) -> bool {
    let Some((schema, tiles)) = phosh_tiles(env) else {
        return false;
    };
    let rest: Vec<String> = tiles.into_iter().filter(|t| t != PHOSH_TILE).collect();
    gsettings_set_list(env, schema, "quick-settings", &rest)
}

/// Switches the extension on: at once where the shell knows it, else in the setting it reads at the next login.
fn enable_gnome(env: &Env) -> bool {
    if env.ran("gnome-extensions", &["enable", GNOME_UUID]) {
        return true;
    }
    let schema = "org.gnome.shell";
    let Some(mut on) = gsettings_list(env, schema, "enabled-extensions") else {
        return false;
    };
    if !on.iter().any(|u| u == GNOME_UUID) {
        on.push(GNOME_UUID.into());
        if !gsettings_set_list(env, schema, "enabled-extensions", &on) {
            return false;
        }
    }
    if let Some(off) = gsettings_list(env, schema, "disabled-extensions") {
        if off.iter().any(|u| u == GNOME_UUID) {
            let rest: Vec<String> = off.into_iter().filter(|u| u != GNOME_UUID).collect();
            gsettings_set_list(env, schema, "disabled-extensions", &rest);
        }
    }
    true
}

// ---------- installing ----------

/// Why an install did not happen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Luch ships no copy of it (an install without `share/luch/integrations`).
    NotShipped,
    /// Only the system's package brings it (Phosh loads plugins from its own folder only): its name.
    Package(&'static str),
    /// The system's package has it already.
    System(&'static str),
    Failed(String),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::NotShipped => write!(f, "this install of Luch has no copy of it to install"),
            Refused::Package(p) => write!(f, "only the system's package {p} installs it"),
            Refused::System(p) => write!(f, "the system's package {p} has installed it"),
            Refused::Failed(e) => write!(f, "{e}"),
        }
    }
}

fn failed(what: &str, e: io::Error) -> Refused {
    Refused::Failed(format!("{what}: {e}"))
}

/// Where copies are made before they take their place: Luch's own folder, not one a desktop reads (GNOME Shell and
/// Plasma read every folder in theirs), on the same file system as the person's.
fn staging(env: &Env) -> PathBuf {
    env.data_home.join("luch/staging")
}

/// Copies a folder, replacing what was there: into a new folder in `staging`, then in its place, the old one moved
/// out first and back where the new one cannot go.
fn copy_tree(from: &Path, to: &Path, staging: &Path) -> io::Result<()> {
    fn copy(from: &Path, to: &Path) -> io::Result<()> {
        fs::create_dir_all(to)?;
        for e in fs::read_dir(from)? {
            let e = e?;
            let target = to.join(e.file_name());
            if e.file_type()?.is_dir() {
                copy(&e.path(), &target)?;
            } else {
                fs::copy(e.path(), &target)?;
            }
        }
        Ok(())
    }
    let parent = to
        .parent()
        .ok_or_else(|| io::Error::other("no parent folder"))?;
    fs::create_dir_all(parent)?;
    fs::create_dir_all(staging)?;
    let name = to.file_name().unwrap_or_default().to_string_lossy();
    let pid = std::process::id();
    let fresh = staging.join(format!("{name}.{pid}.new"));
    let old = staging.join(format!("{name}.{pid}.old"));
    let _ = fs::remove_dir_all(&fresh);
    let _ = fs::remove_dir_all(&old);
    if let Err(e) = copy(from, &fresh) {
        let _ = fs::remove_dir_all(&fresh);
        return Err(e);
    }
    let had = to.symlink_metadata().is_ok();
    if had {
        fs::rename(to, &old)?;
    }
    if let Err(e) = fs::rename(&fresh, to) {
        if had {
            let _ = fs::rename(&old, to);
        }
        let _ = fs::remove_dir_all(&fresh);
        return Err(e);
    }
    let _ = fs::remove_dir_all(&old);
    let _ = fs::remove_dir(staging);
    Ok(())
}

fn write_file(to: &Path, data: &[u8], mode: u32) -> io::Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    let name = to.file_name().unwrap_or_default().to_string_lossy();
    // Hidden and of no kind a file manager reads (`.py`, `.desktop`) until it takes its place.
    let fresh = to.with_file_name(format!(".{name}.{}.new", std::process::id()));
    if let Err(e) = fs::write(&fresh, data) {
        let _ = fs::remove_file(&fresh);
        return Err(e);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fresh, fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    fs::rename(&fresh, to)
}

/// Installs or updates the integration for this person from the copy Luch ships, and switches it on where `enable`
/// (an update keeps it as the person left it). Phosh's tile is the system's package's: [`Refused::Package`] (luchd
/// then asks PackageKit), then [`enable_phosh`].
pub fn install(env: &Env, kind: Kind, enable: bool) -> Result<Next, Refused> {
    let next = install_copy(env, kind, enable)?;
    if kind != Kind::Phosh && user_path(env, kind).exists() {
        mark(env, kind, true);
    }
    Ok(next)
}

/// The list of the copies Luch put in the person's home: those it keeps up to date by itself.
fn marks(env: &Env) -> PathBuf {
    env.data_home.join("luch/installed-integrations")
}

fn marked(env: &Env, kind: Kind) -> bool {
    fs::read_to_string(marks(env)).is_ok_and(|t| t.lines().any(|l| l.trim() == kind.id()))
}

fn mark(env: &Env, kind: Kind, on: bool) {
    let mut ids: Vec<String> = fs::read_to_string(marks(env))
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty() && l != kind.id())
        .collect();
    if on {
        ids.push(kind.id().into());
    }
    let _ = write_file(&marks(env), (ids.join("\n") + "\n").as_bytes(), 0o644);
}

/// `a` is a later version than `b` (`0.7.10` after `0.7.9`); false where either is not one.
fn newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| -> Option<Vec<u64>> { v.split('.').map(|p| p.parse().ok()).collect() };
    match (parse(a), parse(b)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

fn install_copy(env: &Env, kind: Kind, enable: bool) -> Result<Next, Refused> {
    let before = status(env, kind);
    if kind == Kind::Phosh {
        return match before.installed {
            Where::Nowhere => Err(Refused::Package(kind.package())),
            _ if enable && !enable_phosh(env) => Ok(Next::TurnOnTile),
            _ => Ok(Next::Nothing),
        };
    }
    // A person's copy beside the system's is kept up to date; none is made over it. The system's copy is switched on.
    if before.installed == Where::System && !before.user_copy {
        return match kind {
            Kind::Gnome if enable => Ok(if !enable_gnome(env) || gnome_relogin(env) {
                Next::Relogin
            } else {
                Next::Nothing
            }),
            Kind::Plasma if enable => Ok(if plasma_enabled(env) {
                Next::Nothing
            } else {
                Next::AddWidget
            }),
            _ => Err(Refused::System(kind.package())),
        };
    }
    let shipped = shipped_copy(env, kind).ok_or(Refused::NotShipped)?;
    let user = user_path(env, kind);
    let changed = !before.user_copy || before.update;
    match kind {
        Kind::Gnome => {
            if changed {
                copy_tree(&shipped, &user, &staging(env))
                    .map_err(|e| failed("copying the extension", e))?;
            }
            let on = !enable || enable_gnome(env);
            // The running shell loads it, or its new version, only at the next login.
            Ok(
                if changed && env.gnome_shell_session() || !on || gnome_relogin(env) {
                    Next::Relogin
                } else {
                    Next::Nothing
                },
            )
        }
        Kind::Plasma => {
            if changed {
                let verb = if before.user_copy { "-u" } else { "-i" };
                let from = shipped.to_string_lossy();
                if !env.ran("kpackagetool6", &["-t", "Plasma/Applet", verb, &from]) {
                    // Without Plasma's tool (or where it refused), the same files in the same place.
                    copy_tree(&shipped, &user, &staging(env))
                        .map_err(|e| failed("copying the widget", e))?;
                }
            }
            Ok(if plasma_enabled(env) {
                Next::Nothing
            } else {
                Next::AddWidget
            })
        }
        Kind::Nautilus => {
            if changed {
                let data = fs::read(&shipped).map_err(|e| failed("reading luch.py", e))?;
                write_file(&user, &data, 0o644).map_err(|e| failed("writing luch.py", e))?;
            }
            Ok(if changed {
                Next::RestartFiles
            } else {
                Next::Nothing
            })
        }
        Kind::Dolphin => {
            for name in SERVICE_MENUS {
                let text = fs::read_to_string(shipped.join(name))
                    .map_err(|e| failed(&format!("reading {name}"), e))?;
                let text = with_luchctl(&text, env.bin.as_deref());
                // Plasma 6 wants them executable.
                for dir in SERVICE_MENU_DIRS {
                    write_file(&env.data_home.join(dir).join(name), text.as_bytes(), 0o755)
                        .map_err(|e| failed(&format!("writing {name}"), e))?;
                }
            }
            Ok(Next::Nothing)
        }
        Kind::Phosh => unreachable!(),
    }
}

/// Takes the person's copy away. The system's copy stays (its package's to remove); Phosh's tile is only switched off.
pub fn remove(env: &Env, kind: Kind) -> Result<Next, Refused> {
    let next = remove_copy(env, kind)?;
    if kind != Kind::Phosh {
        mark(env, kind, false);
    }
    let _ = fs::remove_dir_all(staging(env));
    Ok(next)
}

fn remove_copy(env: &Env, kind: Kind) -> Result<Next, Refused> {
    let user = user_path(env, kind);
    match kind {
        Kind::Phosh => {
            disable_phosh(env);
            Ok(Next::Nothing)
        }
        Kind::Gnome => {
            if !env.ran("gnome-extensions", &["uninstall", GNOME_UUID]) {
                env.ran("gnome-extensions", &["disable", GNOME_UUID]);
            }
            if user.exists() {
                fs::remove_dir_all(&user).map_err(|e| failed("removing the extension", e))?;
            }
            Ok(Next::Nothing)
        }
        Kind::Plasma => {
            if user.exists() && !env.ran("kpackagetool6", &["-t", "Plasma/Applet", "-r", PLASMOID])
            {
                fs::remove_dir_all(&user).map_err(|e| failed("removing the widget", e))?;
            }
            let _ = fs::remove_dir_all(&user);
            Ok(Next::Nothing)
        }
        Kind::Nautilus => {
            let _ = fs::remove_file(&user);
            Ok(Next::RestartFiles)
        }
        Kind::Dolphin => {
            for dir in SERVICE_MENU_DIRS {
                for name in SERVICE_MENUS {
                    let _ = fs::remove_file(env.data_home.join(dir).join(name));
                }
            }
            Ok(Next::Nothing)
        }
    }
}

/// Brings the person's copies up to the ones this Luch ships (after Luch itself was updated), switched on or off as
/// they were. Only copies Luch put there, or older versions of its own from before it kept the list; a link (a
/// developer's checkout) or a copy of the person's making is theirs, updated only when they ask. What was updated,
/// with what to do next.
pub fn update_installed(env: &Env) -> Vec<(Kind, Result<Next, Refused>)> {
    KINDS
        .into_iter()
        .filter(|&k| k != Kind::Phosh)
        .filter(|&k| {
            let s = status(env, k);
            let link =
                fs::symlink_metadata(user_path(env, k)).is_ok_and(|m| m.file_type().is_symlink());
            s.user_copy && s.update && !link && (marked(env, k) || newer(&s.shipped, &s.version))
        })
        .map(|k| (k, install(env, k, false)))
        .collect()
}

/// Written by the package `luch` when it replaces one from before 0.7.0, which carried the file managers' menus itself
/// (build-aux/altlinux/luch.spec.in, `%pre`): the ids of those it had, one per line.
pub const MENUS_BEFORE_UPGRADE: &str = "menus-before-upgrade";

/// After an upgrade from a Luch that carried the menus of GNOME Files and Dolphin in its own package: the menus it had
/// are installed for this person, once, where the file manager is here and no copy is (the packages `luch-nautilus`,
/// `luch-dolphin` bring them for everyone now). A person who removes one later does not get it back. What was done.
pub fn restore_menus(env: &Env) -> Vec<(Kind, Result<Next, Refused>)> {
    let Ok(had) = fs::read_to_string(env.system_state.join(MENUS_BEFORE_UPGRADE)) else {
        return Vec::new();
    };
    let done_file = env.data_home.join("luch/menus-restored");
    let mut done: Vec<String> = fs::read_to_string(&done_file)
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    let mut out = Vec::new();
    for kind in had.lines().filter_map(|l| Kind::parse(l.trim())) {
        if !matches!(kind, Kind::Nautilus | Kind::Dolphin)
            || done.iter().any(|d| d == kind.id())
            || !here(env, kind)
        {
            continue;
        }
        done.push(kind.id().into());
        if status(env, kind).installed == Where::Nowhere {
            out.push((kind, install(env, kind, true)));
        }
    }
    if !done.is_empty() {
        let _ = write_file(&done_file, (done.join("\n") + "\n").as_bytes(), 0o644);
    }
    out
}

/// Luch's own menu is in the desktop's panel already: GNOME's extension or Plasma's widget is on. The tray icon is
/// then off unless the person turned it on.
pub fn panel_has_luch(env: &Env) -> bool {
    [Kind::Gnome, Kind::Plasma].into_iter().any(|k| {
        in_session(env, k)
            && here(env, k)
            && (user_path(env, k).exists() || system_path(env, k).is_some())
            && enabled(env, k) == Some(true)
    })
}

/// [`panel_has_luch`] from statuses already asked.
pub fn panel_has_luch_in(env: &Env, list: &[Status]) -> bool {
    list.iter().any(|s| {
        matches!(s.kind, Kind::Gnome | Kind::Plasma)
            && in_session(env, s.kind)
            && s.installed != Where::Nowhere
            && s.enabled == Some(true)
    })
}

/// The running session is the desktop whose panel this is: GNOME's extension on counts in GNOME Shell only,
/// Plasma's widget in a panel only in Plasma (both may be installed, one person using either at times).
fn in_session(env: &Env, kind: Kind) -> bool {
    match kind {
        Kind::Gnome => env.gnome_shell_session(),
        Kind::Plasma => env.plasma_session(),
        _ => false,
    }
}

/// Every integration and the tray as `Integrations()` tells them (docs/dbus.md).
pub fn to_json(list: &[Status]) -> Value {
    Value::Array(list.iter().map(Status::to_json).collect())
}

#[cfg(test)]
mod tests;
