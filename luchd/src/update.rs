//! Updates (docs/install.md, "Updates"). Once a day luchd asks GitHub which release is the latest: a plain GET with no
//! cookie, token or id of this computer, only `User-Agent: luchd`, which GitHub requires. When a newer one is out,
//! the GNOME menu offers it, one notification says so and `luchctl` prints a line.
//!
//! What updating does depends on how Luch was installed (`Kind`): a release installed by install.sh is updated here
//! (the tarball is downloaded, its SHA-256 checked, its install.sh run in update mode, luchd restarted once nothing is
//! shown); a system package or a Flatpak updates with the system, and a build from source with `git pull`. Off with
//! `luchctl update off` (the switch is kept in ~/.config/luch/update). `LUCH_UPDATE_URL` points the check elsewhere
//! (tests, a fake release).

use std::{
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde_json::{json, Value};

pub const LATEST: &str = "https://api.github.com/repos/Luch-stream/luch-linux/releases/latest";
pub const EVERY: Duration = Duration::from_secs(24 * 3600);
const SETTINGS: &str = "update";

/// The running version.
pub fn current() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// "v0.5.1" or "0.5.1" as numbers; None for anything else (a pre-release tag, a branch name).
pub fn parse_version(s: &str) -> Option<Vec<u64>> {
    let s = s.trim().trim_start_matches('v');
    let v: Option<Vec<u64>> = s.split('.').map(|p| p.parse().ok()).collect();
    v.filter(|v| !v.is_empty() && v.len() <= 4)
}

/// Whether `latest` is a newer version than `current`.
pub fn newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(mut a), Some(mut b)) => {
            let n = a.len().max(b.len());
            a.resize(n, 0);
            b.resize(n, 0);
            a > b
        }
        _ => false,
    }
}

/// How the running luchd was installed, so what "Update" can do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A release tarball's install.sh put it into `bin`: updated by luchd itself.
    Release {
        bin: PathBuf,
    },
    /// A distribution's package (ALT's rpm): the system's updater brings the new version.
    Package {
        atomic: bool,
        alt: bool,
    },
    Flatpak,
    /// Built by install.sh from a source checkout, or `cargo install`.
    Source,
}

impl Kind {
    pub fn name(&self) -> &'static str {
        match self {
            Kind::Release { .. } => "release",
            Kind::Package { .. } => "package",
            Kind::Flatpak => "flatpak",
            Kind::Source => "source",
        }
    }

    /// What a person does to update, in one plain sentence in `lang` (as [`lang`]); empty for a release, where the
    /// button does it.
    pub fn how(&self, lang: &str) -> &'static str {
        match (self, lang) {
            (Kind::Release { .. }, _) => "",
            (Kind::Package { atomic: true, .. }, "ru") => {
                "Луч входит в систему: он обновится со следующим обновлением системы."
            }
            (Kind::Package { atomic: true, .. }, "uk") => {
                "Luch входить до системи: він оновиться з наступним оновленням системи."
            }
            (Kind::Package { atomic: true, .. }, _) => {
                "Luch comes with the system: it is updated with the next system update."
            }
            (Kind::Package { alt: true, .. }, "ru") => {
                "Обновите его вместе с системой: в «Центре приложений» (Обновления) или в терминале: sudo apt-get update && sudo apt-get dist-upgrade"
            }
            (Kind::Package { alt: true, .. }, "uk") => {
                "Оновіть його разом із системою: у «Центрі програм» (Оновлення) або в терміналі: sudo apt-get update && sudo apt-get dist-upgrade"
            }
            (Kind::Package { alt: true, .. }, _) => {
                "Update it with the system: in Software (Updates), or in a terminal: sudo apt-get update && sudo apt-get dist-upgrade"
            }
            (Kind::Package { .. }, "ru") => {
                "Обновите его так же, как систему: в «Центре приложений» или менеджером пакетов."
            }
            (Kind::Package { .. }, "uk") => {
                "Оновіть його так само, як систему: у «Центрі програм» або менеджером пакетів."
            }
            (Kind::Package { .. }, _) => {
                "Update it the way you update the system: the Software app or the package manager."
            }
            (Kind::Flatpak, "ru") => {
                "Обновите его в Discover или «Центре приложений», или в терминале: flatpak update"
            }
            (Kind::Flatpak, "uk") => {
                "Оновіть його в Discover чи «Центрі програм» або в терміналі: flatpak update"
            }
            (Kind::Flatpak, _) => "Update it in Discover or Software, or in a terminal: flatpak update",
            (Kind::Source, "ru") => {
                "Собран из исходников: в его папке выполните git pull && ./install.sh"
            }
            (Kind::Source, "uk") => {
                "Зібраний із вихідного коду: у його теці виконайте git pull && ./install.sh"
            }
            (Kind::Source, _) => "Built from source: in its folder run git pull && ./install.sh",
        }
    }
}

/// The marker install.sh leaves for a release it installed: `kind=release`, `bin=<dir>`, `version=<x.y.z>`.
pub fn marker() -> Option<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".local/share")))?;
    Some(data.join("luch/install"))
}

/// Finds out how `exe` was installed: `marker` is install.sh's file, `root` the filesystem root (tests use another).
pub fn kind_of(exe: &Path, marker: Option<&str>, root: &Path) -> Kind {
    if root.join(".flatpak-info").exists() || std::env::var_os("FLATPAK_ID").is_some() {
        return Kind::Flatpak;
    }
    let field = |k: &str| {
        marker?
            .lines()
            .find_map(|l| l.strip_prefix(k)?.strip_prefix('='))
            .map(str::trim)
    };
    let dir = exe.parent().unwrap_or(Path::new("/"));
    if field("kind") == Some("release") && field("bin").map(Path::new) == Some(dir) {
        return Kind::Release {
            bin: dir.to_path_buf(),
        };
    }
    if exe.starts_with("/usr") || exe.starts_with("/app") {
        let os = std::fs::read_to_string(root.join("etc/os-release")).unwrap_or_default();
        // ALT, and systems built on it (ALT Atomic says ID=alt-atomic-…, ID_LIKE=altlinux).
        let alt = os.lines().any(|l| {
            let v = l.split_once('=').map(|(k, v)| (k, v.trim_matches('"')));
            matches!(v, Some(("ID" | "ID_LIKE", v)) if v.split(' ').any(|w| w == "altlinux"))
        });
        let atomic =
            root.join("run/ostree-booted").exists() || root.join("run/bootc-booted").exists();
        return Kind::Package { atomic, alt };
    }
    Kind::Source
}

pub fn kind() -> Kind {
    let exe = std::env::current_exe().unwrap_or_default();
    let m = marker().and_then(|p| std::fs::read_to_string(p).ok());
    kind_of(&exe, m.as_deref(), Path::new("/"))
}

/// One of the environment's language variables (LC_ALL, LC_MESSAGES, LANG, LANGUAGE), when set. luchd's own tests
/// speak English whatever desktop runs them: LANG=en_US.UTF-8 and nothing else. A test of another language asks for
/// it by name (`moving::words_in("ru", …)`, `message_locale_from`).
pub(crate) fn lang_var(k: &str) -> Option<String> {
    if cfg!(test) {
        return (k == "LANG").then(|| "en_US.UTF-8".to_string());
    }
    std::env::var(k).ok().filter(|v| !v.is_empty())
}

/// The desktop's language, as the environment names it ("uk_UA.UTF-8"); empty without one.
pub fn locale() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"]
        .iter()
        .find_map(|k| lang_var(k))
        .unwrap_or_default()
}

/// The language of messages as gettext picks it: LANGUAGE (the desktop's choice of language, which may differ from
/// its formats) unless the locale is plain C, else the locale.
pub fn message_locale() -> String {
    message_locale_from(lang_var)
}

fn message_locale_from(var: impl Fn(&str) -> Option<String>) -> String {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| var(k))
        .unwrap_or_default();
    match var("LANGUAGE") {
        Some(language) if locale != "C" && locale != "POSIX" => language,
        _ => locale,
    }
}

/// "ru", "uk" or "en": the desktop's language among those luchd's notifications are written in.
pub fn lang() -> &'static str {
    let l = locale();
    if l.starts_with("ru") {
        "ru"
    } else if l.starts_with("uk") {
        "uk"
    } else {
        "en"
    }
}

/// What the latest release offers for this computer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    /// The release's page, for "what is new".
    pub page: String,
    /// The tarball for this architecture, and where its SHA-256 comes from.
    pub tarball: Option<String>,
    pub sha_url: Option<String>,
    /// GitHub's own digest of the tarball ("sha256:…"), used when the release has no .sha256 file.
    pub digest: Option<String>,
}

/// Reads GitHub's "latest release" answer. Only `luch-linux-<tag>-<arch>.tar.gz` (and `….sha256`) count.
pub fn parse_release(v: &Value, arch: &str) -> Option<Release> {
    let tag = v["tag_name"].as_str()?;
    if v["draft"].as_bool() == Some(true) || v["prerelease"].as_bool() == Some(true) {
        return None;
    }
    parse_version(tag)?;
    let name = format!("luch-linux-{tag}-{arch}.tar.gz");
    let assets = v["assets"].as_array().cloned().unwrap_or_default();
    let find = |n: &str| assets.iter().find(|a| a["name"].as_str() == Some(n));
    let tar = find(&name);
    Some(Release {
        version: tag.trim_start_matches('v').to_string(),
        page: v["html_url"].as_str().unwrap_or_default().to_string(),
        tarball: tar.and_then(|a| a["browser_download_url"].as_str().map(String::from)),
        sha_url: find(&format!("{name}.sha256"))
            .and_then(|a| a["browser_download_url"].as_str().map(String::from)),
        digest: tar
            .and_then(|a| a["digest"].as_str())
            .and_then(|d| d.strip_prefix("sha256:"))
            .map(str::to_lowercase),
    })
}

/// Downloads go over HTTPS; plain HTTP only to this computer (the tests' fake release).
pub fn allowed(url: &str) -> bool {
    url.starts_with("https://")
        || url.starts_with("http://127.0.0.1:")
        || url.starts_with("http://localhost:")
}

pub fn url() -> String {
    std::env::var("LUCH_UPDATE_URL")
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| LATEST.into())
}

/// Asks for the latest release.
pub async fn fetch(http: &reqwest::Client, url: &str) -> Result<Release, String> {
    if !allowed(url) {
        return Err(format!("not an https address: {url}"));
    }
    let r = http
        .get(url)
        .header("User-Agent", "luchd")
        .header("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("{url}: HTTP {}", r.status().as_u16()));
    }
    let body = r.bytes().await.map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    parse_release(&v, std::env::consts::ARCH).ok_or_else(|| "no release in the answer".into())
}

/// The first word of a `sha256sum` line, if it is a SHA-256.
pub fn sha_of_line(text: &str) -> Option<String> {
    let w = text.split_whitespace().next()?.to_lowercase();
    (w.len() == 64 && w.bytes().all(|b| b.is_ascii_hexdigit())).then_some(w)
}

/// Downloads the tarball into `dir`, checking it against the release's SHA-256 on the way; returns its path.
pub async fn download(
    http: &reqwest::Client,
    rel: &Release,
    dir: &Path,
    mut progress: impl FnMut(u64, u64),
) -> Result<PathBuf, String> {
    use futures_util::StreamExt;
    let url = rel
        .tarball
        .as_deref()
        .ok_or("this release has no file for this computer")?;
    if !allowed(url) {
        return Err(format!("not an https address: {url}"));
    }
    let want = match (&rel.sha_url, &rel.digest) {
        (Some(s), _) if allowed(s) => {
            let text = get(http, s)
                .await?
                .text()
                .await
                .map_err(|e| e.to_string())?;
            sha_of_line(&text).ok_or("the release's checksum file is not a SHA-256")?
        }
        (_, Some(d)) => d.clone(),
        _ => return Err("the release has no checksum: not installed".into()),
    };
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let name = url.rsplit('/').next().unwrap_or("luch.tar.gz");
    let path = dir.join(name);
    let mut f = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    let r = get(http, url).await?;
    let total = r.content_length().unwrap_or(0);
    let mut sha = ring::digest::Context::new(&ring::digest::SHA256);
    let mut got = 0u64;
    let mut body = r.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|e| e.to_string())?;
        sha.update(&chunk);
        f.write_all(&chunk).map_err(|e| e.to_string())?;
        got += chunk.len() as u64;
        progress(got, total);
    }
    f.flush().map_err(|e| e.to_string())?;
    let have = crate::pair::hex(sha.finish().as_ref());
    if have != want {
        let _ = std::fs::remove_file(&path);
        return Err(format!(
            "the download does not match its checksum (got {have}, want {want})"
        ));
    }
    Ok(path)
}

async fn get(http: &reqwest::Client, url: &str) -> Result<reqwest::Response, String> {
    let r = http
        .get(url)
        .header("User-Agent", "luchd")
        .timeout(Duration::from_secs(600))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if r.status().is_success() {
        Ok(r)
    } else {
        Err(format!("{url}: HTTP {}", r.status().as_u16()))
    }
}

/// What install.sh said about it, in update mode.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Installed {
    /// Root's copy of luch-kms (the one with the capability) is not the new program: it is made again from
    /// `setcap_from`, the user's copy, with a password (install.sh's KMS_ROOT_SH).
    pub setcap: Option<String>,
    pub setcap_from: Option<String>,
    /// The GNOME extension changed: GNOME Shell loads it at the next login.
    pub relogin: bool,
}

/// Unpacks the tarball next to it and runs its install.sh in update mode into `bin`.
pub async fn install(tarball: &Path, bin: &Path) -> Result<Installed, String> {
    let dir = tarball.with_extension("d");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let out = tokio::process::Command::new("tar")
        .arg("-xzf")
        .arg(tarball)
        .arg("-C")
        .arg(&dir)
        .output()
        .await
        .map_err(|e| format!("tar: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "tar: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let script = std::fs::read_dir(&dir)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .map(|e| e.path().join("install.sh"))
        .find(|p| p.is_file())
        .ok_or("the release has no install.sh")?;
    // Bounded, so that a Quit (which waits for it) cannot hang behind an install.sh that never ends.
    let run = tokio::process::Command::new("sh")
        .arg(&script)
        .arg("--update")
        .env("LUCH_BIN", bin)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(std::time::Duration::from_secs(600), run)
        .await
        .map_err(|_| "install.sh: did not end in 10 minutes".to_string())?
        .map_err(|e| format!("install.sh: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    eprint!("{text}");
    eprint!("{}", String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        let last = String::from_utf8_lossy(&out.stderr)
            .lines()
            .last()
            .unwrap_or("failed")
            .to_string();
        return Err(format!("install.sh: {last}"));
    }
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_file(tarball);
    Ok(parse_installed(&text))
}

pub fn parse_installed(text: &str) -> Installed {
    let line = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key))
            .map(|s| s.trim().to_string())
    };
    Installed {
        setcap: line("LUCH_SETCAP="),
        setcap_from: line("LUCH_KMS_FROM="),
        relogin: text.lines().any(|l| l.trim() == "LUCH_RELOGIN=1"),
    }
}

/// Whether root's luch-kms at `path` is ready: it has its capability and is the program at `from` (the user's copy an
/// update brought), when there is one to compare with.
pub fn kms_ready(path: &str, from: Option<&str>) -> bool {
    has_cap(path) && from.is_none_or(|f| same_content(path, f))
}

/// Root's two places for its luch-kms: the only ones install.sh's KMS_ROOT_SH writes to.
pub const ROOT_KMS: [&str; 2] = [
    "/usr/local/libexec/luch/luch-kms",
    "/var/lib/luch-kms/luch-kms",
];

/// The user's copy root's luch-kms at `setcap` is made from: what the update said (`from`), or, from an older luchd
/// that kept only `setcap`, the luch-kms in `dir` (this luchd's folder, where install.sh put both) when it is a
/// plain file of user `uid`'s own, the only one root's step takes.
pub fn kms_from(setcap: &str, from: Option<String>, dir: &Path, uid: u32) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let plain = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_file());
    // What the update named, while it is there; gone since, the copy beside luchd.
    if let Some(f) = from.filter(|f| !f.is_empty() && plain(Path::new(f))) {
        return Some(f);
    }
    if !ROOT_KMS.contains(&setcap) || uid == 0 {
        return None;
    }
    let mine = dir.join("luch-kms");
    let meta = std::fs::symlink_metadata(&mine).ok()?;
    (meta.file_type().is_file() && meta.uid() == uid && mine != Path::new(setcap))
        .then(|| mine.to_string_lossy().into_owned())
}

/// What root runs to make its luch-kms from the user's copy: the same lines as install.sh's KMS_ROOT_SH (`$1` the
/// user's copy, `$2` root's, `$3` setcap). The capability goes only to a file root owns.
pub const KMS_ROOT_SH: &str = r#"set -e; umask 022; case $2 in /usr/local/libexec/luch/luch-kms|/var/lib/luch-kms/luch-kms) ;; *) echo "luch: not a place for luch-kms: $2" >&2; exit 2;; esac; case $3 in setcap|/usr/sbin/setcap|/sbin/setcap|/usr/bin/setcap|/bin/setcap) ;; *) echo "luch: not setcap: $3" >&2; exit 2;; esac; [ -f "$1" ] && [ ! -L "$1" ] || { echo "luch: not a plain file: $1" >&2; exit 2; }; exec 3<"$1"; u=$(stat -L -c %u /dev/fd/3); [ -f /dev/fd/3 ] && [ ! -L "$1" ] && [ "$(stat -L -c %d:%i /dev/fd/3)" = "$(stat -c %d:%i -- "$1")" ] && [ "$u" != 0 ] && [ "$u" = "${PKEXEC_UID:-${SUDO_UID:-$u}}" ] || { echo "luch: $1 is not a file of the user who asked" >&2; exit 2; }; install -d -o root -g root -m 0755 "${2%/*}"; rm -f "$2.new"; cat <&3 >"$2.new"; chown root:root "$2.new"; chmod 0755 "$2.new"; "$3" cap_sys_admin+ep "$2.new"; mv -f "$2.new" "$2""#;

/// The notification after an update that left the fast mode waiting for the password: title, text, its button.
pub fn fast_notice(lang: &str) -> (&'static str, &'static str, &'static str) {
    match lang {
        "ru" => (
            "Луч обновился: быстрому режиму снова нужен пароль",
            "Обновление заменило помощника быстрого режима, и его право читать экран нужно дать снова. Остальные режимы работают.",
            "Разрешить",
        ),
        "uk" => (
            "Luch оновився: швидкому режиму знову потрібен пароль",
            "Оновлення замінило помічника швидкого режиму, і його право читати екран треба надати знову. Інші режими працюють.",
            "Дозволити",
        ),
        _ => (
            "Luch was updated: the fast mode needs your password again",
            "The update replaced the fast mode's helper, and its permission to read the screen must be given again. The other modes work.",
            "Allow",
        ),
    }
}

/// What the notification says when the fast mode was not allowed: with `no_copy`, there was nothing to make root's
/// copy from, and installing again is the way.
pub fn fast_failed(lang: &str, no_copy: bool) -> &'static str {
    match (lang, no_copy) {
        ("ru", true) => "Помощник быстрого режима не найден. Установите Луч заново через install.sh (строка с сайта): установка сама спросит пароль. Остальные режимы работают.",
        ("uk", true) => "Помічника швидкого режиму не знайдено. Встановіть Luch знову через install.sh (рядок із сайту): встановлення саме запитає пароль. Інші режими працюють.",
        (_, true) => "The fast mode's helper was not found. Install Luch again with install.sh (the line from the site), and it asks for the password itself. The other modes work.",
        ("ru", false) => "Быстрый режим не разрешён: остальные режимы работают",
        ("uk", false) => "Швидкий режим не дозволено: інші режими працюють",
        (_, false) => "The fast mode is not allowed: the other modes work",
    }
}

/// Where setcap is: pkexec wants its full path, and a user service's PATH often lacks /usr/sbin.
pub const SETCAP: [&str; 3] = ["/usr/sbin/setcap", "/sbin/setcap", "/usr/bin/setcap"];

/// What gives the fast mode its permission again through polkit's password dialog: root's copy `kms` made from the
/// user's `from` by `setcap`.
pub fn allow_argv(setcap: &str, kms: &str, from: &str) -> Vec<String> {
    [
        "pkexec",
        "/bin/sh",
        "-c",
        KMS_ROOT_SH,
        "sh",
        from,
        kms,
        setcap,
    ]
    .map(String::from)
    .to_vec()
}

/// What this luchd changes in the kept settings (`saved`) about root's luch-kms, at its start and whenever it says
/// its `Update`: whatever an older luchd left heals by itself, and doing it again changes nothing. A `setcap` without
/// `setcap_from` (a luchd before 0.7.0 kept only that) gets the user's copy beside this luchd (`dir`, [`kms_from`]); one
/// left where nothing asks for it (a package, a Flatpak) or already made (`ready`, [`kms_ready`]) goes. What is left
/// is one password, which the window, the menus, the tray and a notification offer.
pub fn heal(
    saved: &std::collections::HashMap<String, String>,
    kind: &Kind,
    dir: Option<&Path>,
    uid: u32,
    ready: impl Fn(&str, Option<&str>) -> bool,
) -> Vec<(&'static str, String)> {
    let get = |k: &str| saved.get(k).filter(|v| !v.is_empty()).cloned();
    let Some(setcap) = get("setcap") else {
        return Vec::new();
    };
    let clear = || {
        [("setcap", String::new()), ("setcap_from", String::new())]
            .into_iter()
            .filter(|(k, _)| saved.get(*k).is_some_and(|v| !v.is_empty()))
            .collect()
    };
    // Not root's (an older Luch gave the capability to the user's own file, which install.sh has since taken back):
    // nothing to make, and setcap never goes to a file the user owns.
    if !asks_setcap(kind) || !ROOT_KMS.contains(&setcap.as_str()) {
        return clear();
    }
    let saved_from = get("setcap_from");
    let from = match dir {
        Some(d) => kms_from(&setcap, saved_from.clone(), d, uid),
        None => saved_from.clone(),
    };
    if ready(&setcap, from.as_deref()) {
        return clear();
    }
    match from {
        Some(f) if saved_from.as_deref() != Some(f.as_str()) => vec![("setcap_from", f)],
        _ => Vec::new(),
    }
}

/// All the kept settings.
pub fn settings() -> std::collections::HashMap<String, String> {
    crate::saved_choices(SETTINGS)
}

/// Whether root's copy can be asked for here: only install.sh's update leaves it to do. A package gives the
/// capability in its own %post and a Flatpak has none, so a `setcap` an earlier install.sh left is not theirs.
pub fn asks_setcap(kind: &Kind) -> bool {
    !matches!(kind, Kind::Package { .. } | Kind::Flatpak)
}

fn same_content(a: &str, b: &str) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// Whether `path` carries a file capability (what `setcap` sets; reinstalling the file drops it).
pub fn has_cap(path: &str) -> bool {
    let Ok(c) = std::ffi::CString::new(path) else {
        return false;
    };
    let name = c"security.capability";
    // SAFETY: both are NUL-terminated strings; a null buffer of size 0 only asks for the size.
    unsafe { libc::getxattr(c.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0) > 0 }
}

/// Where downloads wait: ~/.cache/luch/update.
pub fn cache_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir)
        .join("luch/update")
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The kept settings: `check` (on|off), `checked` (when, unix seconds), `latest`, `page`, `notified` (the version
/// the notification was shown for), `updating` (the version an update installed, for the next start's notice).
pub fn setting(key: &str) -> Option<String> {
    crate::saved_choices(SETTINGS).remove(key)
}

pub fn set(key: &str, value: &str) {
    crate::save_choice(SETTINGS, key, value)
}

/// Whether the daily check is on (it is unless switched off).
pub fn check_on() -> bool {
    std::env::var("LUCH_UPDATE_CHECK").map_or(true, |v| v != "0" && v != "off")
        && setting("check").as_deref() != Some("off")
}

/// How long to wait before the next check, from the last one.
pub fn next_in(checked: Option<u64>, now: u64) -> Duration {
    match checked {
        Some(t) if t <= now => EVERY.saturating_sub(Duration::from_secs(now - t)),
        _ => Duration::ZERO,
    }
}

/// The state the D-Bus property `Update` shows.
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub latest: Option<Release>,
    /// "idle", "checking", "downloading", "installing", "waiting" (for the TV to stop), "restarting", "failed".
    pub state: String,
    pub error: String,
    /// Downloaded percent while downloading.
    pub percent: u8,
    pub setcap: Option<String>,
    pub setcap_from: Option<String>,
    pub relogin: bool,
}

impl Status {
    pub fn json(&self, kind: &Kind, lang: &str) -> Value {
        let latest = self.latest.as_ref();
        let available = latest.is_some_and(|r| newer(&r.version, current()));
        json!({
            "current": current(),
            "latest": latest.map(|r| r.version.as_str()).unwrap_or(""),
            "available": available,
            "page": latest.map(|r| r.page.as_str()).unwrap_or(""),
            "kind": kind.name(),
            "can_install": available && matches!(kind, Kind::Release { .. })
                && latest.is_some_and(|r| r.tarball.is_some()),
            "how": kind.how(lang),
            "check": check_on(),
            "state": if self.state.is_empty() { "idle" } else { self.state.as_str() },
            "error": self.error,
            "percent": self.percent,
            "setcap": self.setcap.as_deref().unwrap_or(""),
            "setcap_from": self.setcap_from.as_deref().unwrap_or(""),
            "relogin": self.relogin,
        })
    }
}

/// The latest release remembered from the last check, so a restart without network still knows it.
pub fn remembered() -> Option<Release> {
    let version = setting("latest")?;
    parse_version(&version)?;
    Some(Release {
        version,
        page: setting("page").unwrap_or_default(),
        ..Default::default()
    })
}

/// The notification's words: (summary, body, button) for `version`.
pub fn notice(version: &str, kind: &Kind, lang: &str) -> (String, String, Option<&'static str>) {
    let (summary, body, button) = match lang {
        "ru" => (
            format!("Вышел Луч {version}"),
            "Обновление займёт минуту; показ на ТВ оно не прервёт.",
            "Обновить",
        ),
        "uk" => (
            format!("Вийшов Luch {version}"),
            "Оновлення займе хвилину; показ на ТБ воно не перерве.",
            "Оновити",
        ),
        _ => (
            format!("Luch {version} is out"),
            "Updating takes a minute and does not interrupt a show on the TV.",
            "Update",
        ),
    };
    match kind {
        Kind::Release { .. } => (summary, body.into(), Some(button)),
        _ => (summary, kind.how(lang).into(), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers() {
        assert!(newer("v0.5.1", "0.5.0"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("1.0", "0.99.99"));
        assert!(!newer("v0.5.0", "0.5.0"));
        assert!(!newer("0.5.0", "0.5.1"));
        assert!(!newer("v0.6.0-rc1", "0.5.0"));
        assert!(!newer("latest", "0.5.0"));
        assert_eq!(parse_version("v0.5.0"), Some(vec![0, 5, 0]));
    }

    fn github(tag: &str) -> Value {
        json!({
            "tag_name": tag, "html_url": format!("https://github.com/Luch-stream/luch-linux/releases/tag/{tag}"),
            "draft": false, "prerelease": false,
            "assets": [
                {"name": format!("luch-linux-{tag}-x86_64.tar.gz"),
                 "browser_download_url": format!("https://github.com/d/{tag}/luch-linux-{tag}-x86_64.tar.gz"),
                 "digest": "sha256:D5CBDC8F030FE86CA9E7EA881EA579BFB134B5514D901EBBF05F2AC84EF82534"},
                {"name": format!("luch-linux-{tag}-x86_64.tar.gz.sha256"),
                 "browser_download_url": format!("https://github.com/d/{tag}/luch-linux-{tag}-x86_64.tar.gz.sha256")},
                {"name": "luch@toxblh.github.io.shell-extension.zip", "browser_download_url": "https://x/z.zip"}
            ]
        })
    }

    #[test]
    fn the_release_gives_this_architectures_tarball_and_checksum() {
        let r = parse_release(&github("v0.5.1"), "x86_64").unwrap();
        assert_eq!(r.version, "0.5.1");
        assert!(r.page.ends_with("/tag/v0.5.1"));
        assert!(r
            .tarball
            .as_deref()
            .unwrap()
            .ends_with("luch-linux-v0.5.1-x86_64.tar.gz"));
        assert!(r.sha_url.as_deref().unwrap().ends_with(".tar.gz.sha256"));
        assert_eq!(
            r.digest.as_deref(),
            Some("d5cbdc8f030fe86ca9e7ea881ea579bfb134b5514d901ebbf05f2ac84ef82534")
        );
        // Another architecture: the version is known, there is nothing to install.
        let a = parse_release(&github("v0.5.1"), "aarch64").unwrap();
        assert_eq!((a.tarball, a.sha_url, a.digest), (None, None, None));
        let mut pre = github("v0.6.0");
        pre["prerelease"] = json!(true);
        assert_eq!(parse_release(&pre, "x86_64"), None);
        assert_eq!(
            parse_release(&json!({"message": "rate limited"}), "x86_64"),
            None
        );
    }

    #[test]
    fn only_https_or_this_computer() {
        assert!(allowed("https://api.github.com/x"));
        assert!(allowed("http://127.0.0.1:8080/x"));
        assert!(!allowed("http://example.com/x"));
        assert!(!allowed("file:///etc/passwd"));
    }

    #[test]
    fn a_checksum_line_gives_its_hash() {
        let h = "d5cbdc8f030fe86ca9e7ea881ea579bfb134b5514d901ebbf05f2ac84ef82534";
        assert_eq!(
            sha_of_line(&format!("{h}  luch.tar.gz\n")).as_deref(),
            Some(h)
        );
        assert_eq!(sha_of_line("Not Found"), None);
    }

    #[test]
    fn the_kind_follows_the_install() {
        let root = std::env::temp_dir().join(format!("luch-kind-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("etc")).unwrap();
        let exe = Path::new("/home/a/.local/bin/luchd");
        let m = "kind=release\nbin=/home/a/.local/bin\nversion=0.5.0\n";
        assert_eq!(
            kind_of(exe, Some(m), &root),
            Kind::Release {
                bin: "/home/a/.local/bin".into()
            }
        );
        // The marker is for another directory (an older install elsewhere): not this one's to update.
        assert_eq!(
            kind_of(Path::new("/home/a/.cargo/bin/luchd"), Some(m), &root),
            Kind::Source
        );
        assert_eq!(kind_of(exe, None, &root), Kind::Source);
        std::fs::write(
            root.join("etc/os-release"),
            "NAME=\"ALT Atomic\"\nID=\"alt-atomic-onyx-stable\"\nID_LIKE=\"altlinux\"\n",
        )
        .unwrap();
        assert_eq!(
            kind_of(Path::new("/usr/bin/luchd"), None, &root),
            Kind::Package {
                atomic: false,
                alt: true
            }
        );
        std::fs::create_dir_all(root.join("run")).unwrap();
        std::fs::write(root.join("run/ostree-booted"), "").unwrap();
        assert_eq!(
            kind_of(Path::new("/usr/bin/luchd"), None, &root),
            Kind::Package {
                atomic: true,
                alt: true
            }
        );
        assert!(Kind::Package {
            atomic: true,
            alt: true
        }
        .how("en")
        .contains("system update"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn install_sh_tells_what_is_left() {
        let i = parse_installed(
            "installed\nLUCH_SETCAP=/usr/local/libexec/luch/luch-kms\nLUCH_KMS_FROM=/home/a/.local/bin/luch-kms\nLUCH_RELOGIN=1\n",
        );
        assert_eq!(
            i.setcap.as_deref(),
            Some("/usr/local/libexec/luch/luch-kms")
        );
        assert_eq!(
            i.setcap_from.as_deref(),
            Some("/home/a/.local/bin/luch-kms")
        );
        assert!(i.relogin);
        assert_eq!(parse_installed("ok\n"), Installed::default());
    }

    #[test]
    fn roots_luch_kms_is_ready_only_as_the_new_program() {
        let dir = std::env::temp_dir().join(format!("luch-kms-ready-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::write(&a, b"one").unwrap();
        std::fs::write(&b, b"one").unwrap();
        assert!(same_content(a.to_str().unwrap(), b.to_str().unwrap()));
        std::fs::write(&b, b"two").unwrap();
        assert!(!same_content(a.to_str().unwrap(), b.to_str().unwrap()));
        assert!(!same_content(
            a.to_str().unwrap(),
            dir.join("none").to_str().unwrap()
        ));
        // No capability on a file a test makes: never ready.
        assert!(!kms_ready(a.to_str().unwrap(), None));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A luchd before setcap_from kept only `setcap` (an install.sh that could not ask for the password). The copy
    /// root's is made from is then the user's luch-kms beside this luchd: never a link, root's file, or root's own.
    #[test]
    fn an_update_that_kept_only_setcap_takes_the_copy_beside_luchd() {
        use std::os::unix::fs::MetadataExt;
        let dir = std::env::temp_dir().join(format!("luch-kms-from-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mine = dir.join("luch-kms");
        std::fs::write(&mine, b"kms").unwrap();
        // As root (a container), the user's copy is someone else's.
        if std::fs::metadata(&mine).unwrap().uid() == 0 {
            std::os::unix::fs::chown(&mine, Some(1000), Some(1000)).unwrap();
        }
        let uid = std::fs::metadata(&mine).unwrap().uid();
        let var = "/var/lib/luch-kms/luch-kms";
        // Root's places are the ones install.sh's root step takes.
        let install =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../install.sh")).unwrap();
        assert!(install.contains(&format!("case $2 in {}|{})", ROOT_KMS[0], ROOT_KMS[1])));
        let mine_s = mine.to_str().unwrap().to_string();
        assert_eq!(kms_from(var, None, &dir, uid), Some(mine_s.clone()));
        assert_eq!(
            kms_from("/usr/local/libexec/luch/luch-kms", None, &dir, uid),
            Some(mine_s.clone())
        );
        // What the update said stays while it is there; gone since, the copy beside luchd.
        let named = dir.join("named");
        std::fs::write(&named, b"kms").unwrap();
        let named_s = named.to_string_lossy().into_owned();
        assert_eq!(
            kms_from(var, Some(named_s.clone()), &dir, uid),
            Some(named_s)
        );
        assert_eq!(
            kms_from(var, Some("/home/a/.local/bin/luch-kms".into()), &dir, uid),
            Some(mine_s.clone())
        );
        // An empty one is none.
        assert_eq!(kms_from(var, Some(String::new()), &dir, uid), Some(mine_s));
        // Not one of root's two places (an older Luch gave the capability to the user's own file): no copy.
        assert_eq!(kms_from(&mine.to_string_lossy(), None, &dir, uid), None);
        assert_eq!(kms_from("/tmp/luch-kms", None, &dir, uid), None);
        // Someone else's file, or root's (a package's luchd in /usr/bin): root's step would refuse it.
        assert_eq!(kms_from(var, None, &dir, uid + 1), None);
        assert_eq!(kms_from(var, None, &dir, 0), None);
        // Nothing beside luchd, or only a link to it.
        let empty = dir.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(kms_from(var, None, &empty, uid), None);
        std::os::unix::fs::symlink(&mine, empty.join("luch-kms")).unwrap();
        assert_eq!(kms_from(var, None, &empty, uid), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The notification's words in each language, the "install again" one naming install.sh.
    #[test]
    fn the_fast_mode_notices_have_words_in_each_language() {
        for lang in ["en", "ru", "uk"] {
            let (title, body, button) = fast_notice(lang);
            assert!(
                !title.is_empty() && !body.is_empty() && !button.is_empty(),
                "{lang}"
            );
            assert!(fast_failed(lang, true).contains("install.sh"), "{lang}");
            assert!(!fast_failed(lang, false).is_empty(), "{lang}");
        }
        assert!(fast_failed("ru", true).contains("Луч"));
        assert_ne!(fast_notice("ru").0, fast_notice("en").0);
        assert_ne!(fast_notice("uk").0, fast_notice("en").0);
    }

    /// luchd's own way to the password (the tray, the notification): root's step as install.sh has it.
    #[test]
    fn luchd_gives_the_fast_mode_to_roots_copy_only() {
        let argv = allow_argv(
            "/usr/sbin/setcap",
            "/var/lib/luch-kms/luch-kms",
            "/home/a/.local/bin/luch-kms",
        );
        assert_eq!(argv[..4], ["pkexec", "/bin/sh", "-c", KMS_ROOT_SH]);
        assert_eq!(
            argv[4..],
            [
                "sh",
                "/home/a/.local/bin/luch-kms",
                "/var/lib/luch-kms/luch-kms",
                "/usr/sbin/setcap"
            ]
        );
        let install =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../install.sh")).unwrap();
        assert!(install.contains(&format!("KMS_ROOT_SH='{KMS_ROOT_SH}'")));
        assert!(SETCAP.iter().all(|p| p.starts_with('/')));
    }

    /// The settings file exactly as the luchd before 0.7.0 left it on a computer where install.sh could not ask for
    /// the password: only `setcap`, root's folder never made. The first start of this luchd names the copy, and
    /// doing it again changes nothing; root's copy waits for the one password.
    #[test]
    fn a_setcap_an_older_luchd_left_alone_heals_and_stays_healed() {
        let (dir, uid) = user_copy("heal-old");
        let var = "/var/lib/luch-kms/luch-kms";
        let mut saved = crate::parse_choices("setcap=/var/lib/luch-kms/luch-kms\n");
        let kind = Kind::Release { bin: dir.clone() };
        let mine = dir.join("luch-kms").to_string_lossy().into_owned();
        let first = heal(&saved, &kind, Some(&dir), uid, kms_ready);
        assert_eq!(first, [("setcap_from", mine.clone())]);
        saved.extend(first.into_iter().map(|(k, v)| (k.to_string(), v)));
        assert_eq!(heal(&saved, &kind, Some(&dir), uid, kms_ready), []);
        assert_eq!(saved["setcap"], var);
        assert_eq!(saved["setcap_from"], mine);
        // The Update the window and the menus read: the password, from the user's copy, never setcap alone.
        let s = Status {
            setcap: Some(saved["setcap"].clone()),
            setcap_from: Some(saved["setcap_from"].clone()),
            ..Default::default()
        };
        let v = s.json(&kind, "en");
        assert_eq!(
            (v["setcap"].as_str(), v["setcap_from"].as_str()),
            (Some(var), Some(mine.as_str()))
        );
        // Once root's copy is made, both go, and stay gone.
        let made = heal(&saved, &kind, Some(&dir), uid, |_, _| true);
        assert_eq!(
            made,
            [("setcap", String::new()), ("setcap_from", String::new())]
        );
        saved.extend(made.into_iter().map(|(k, v)| (k.to_string(), v)));
        assert_eq!(heal(&saved, &kind, Some(&dir), uid, kms_ready), []);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 0.7.0's luchd runs the update to the next one: it keeps both (tag v0.7.0, main.rs `update::set`), in this
    /// order after its daily check. The new luchd keeps them as they are.
    #[test]
    fn what_0_7_0_left_after_its_update_is_kept_as_it_is() {
        let (dir, uid) = user_copy("heal-070");
        let mine = dir.join("luch-kms").to_string_lossy().into_owned();
        let text = |from: &str| {
            format!(
                "check=on\nchecked=1765400000\nlatest=0.7.1\n\
            page=https://github.com/Luch-stream/luch-linux/releases/tag/v0.7.1\nnotified=0.7.1\nupdating=0.7.1\n\
            relogin=\nsetcap=/var/lib/luch-kms/luch-kms\nsetcap_from={from}\n"
            )
        };
        let saved = crate::parse_choices(&text(&mine));
        let kind = Kind::Release { bin: dir.clone() };
        assert_eq!(heal(&saved, &kind, Some(&dir), uid, kms_ready), []);
        assert_eq!(heal(&saved, &kind, None, uid, kms_ready), []);
        // The copy it named is gone since (moved): the one beside this luchd, once.
        let mut moved = crate::parse_choices(&text("/home/u/.local/bin/luch-kms"));
        let healed = heal(&moved, &kind, Some(&dir), uid, kms_ready);
        assert_eq!(healed, [("setcap_from", mine.clone())]);
        moved.extend(healed.into_iter().map(|(k, v)| (k.to_string(), v)));
        assert_eq!(heal(&moved, &kind, Some(&dir), uid, kms_ready), []);
        // Already made by a password given meanwhile: gone.
        assert_eq!(heal(&saved, &kind, Some(&dir), uid, |_, _| true).len(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A `setcap` on the user's own file (an older Luch's; install.sh has taken that capability back): nothing to make,
    /// and setcap never goes to a file the user owns. It goes, with what it was made from.
    #[test]
    fn a_setcap_on_the_users_own_file_goes() {
        let (dir, uid) = user_copy("heal-own");
        let mine = dir.join("luch-kms").to_string_lossy().into_owned();
        let saved = crate::parse_choices(&format!("setcap={mine}\n"));
        let kind = Kind::Release { bin: dir.clone() };
        assert_eq!(
            heal(&saved, &kind, Some(&dir), uid, kms_ready),
            [("setcap", String::new())]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A package or a Flatpak over an earlier install.sh: its `setcap` is not theirs to ask for, and goes.
    #[test]
    fn a_setcap_left_under_a_package_goes() {
        let saved = crate::parse_choices("setcap=/var/lib/luch-kms/luch-kms\n");
        for kind in [
            Kind::Flatpak,
            Kind::Package {
                atomic: true,
                alt: true,
            },
        ] {
            let gone = heal(&saved, &kind, Some(Path::new("/usr/bin")), 1000, kms_ready);
            assert_eq!(gone, [("setcap", String::new())], "{kind:?}");
        }
        assert_eq!(
            heal(
                &crate::parse_choices("check=on\n"),
                &Kind::Flatpak,
                None,
                1000,
                kms_ready
            ),
            []
        );
    }

    /// A user's luch-kms in a folder of its own, and the user's id (as root, a container, someone else's).
    fn user_copy(name: &str) -> (PathBuf, u32) {
        use std::os::unix::fs::MetadataExt;
        let dir = std::env::temp_dir().join(format!("luch-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mine = dir.join("luch-kms");
        std::fs::write(&mine, b"kms").unwrap();
        if std::fs::metadata(&mine).unwrap().uid() == 0 {
            std::os::unix::fs::chown(&mine, Some(1000), Some(1000)).unwrap();
        }
        let uid = std::fs::metadata(&mine).unwrap().uid();
        (dir, uid)
    }

    /// Only install.sh's update asks for root's copy; a package (its own %post) or a Flatpak never does, so a
    /// `setcap` left from an earlier install.sh is not asked for there.
    #[test]
    fn root_copy_is_asked_for_only_where_install_sh_updates() {
        assert!(asks_setcap(&Kind::Release {
            bin: "/home/a/.local/bin".into()
        }));
        assert!(asks_setcap(&Kind::Source));
        assert!(!asks_setcap(&Kind::Flatpak));
        assert!(!asks_setcap(&Kind::Package {
            atomic: true,
            alt: true
        }));
    }

    #[test]
    fn the_update_says_where_roots_copy_comes_from() {
        let s = Status {
            setcap: Some("/usr/local/libexec/luch/luch-kms".into()),
            setcap_from: Some("/home/a/.local/bin/luch-kms".into()),
            ..Default::default()
        };
        let v = s.json(&Kind::Source, "en");
        assert_eq!(v["setcap"], "/usr/local/libexec/luch/luch-kms");
        assert_eq!(v["setcap_from"], "/home/a/.local/bin/luch-kms");
    }

    /// A notice and what to do, in each language luchd's notifications have: none falls back to English.
    #[test]
    fn every_way_of_updating_has_words_in_each_language() {
        let kinds = [
            Kind::Package {
                atomic: true,
                alt: false,
            },
            Kind::Package {
                atomic: false,
                alt: true,
            },
            Kind::Package {
                atomic: false,
                alt: false,
            },
            Kind::Flatpak,
            Kind::Source,
        ];
        let release = Kind::Release { bin: "/b".into() };
        for lang in ["ru", "uk"] {
            for k in &kinds {
                assert_ne!(k.how(lang), k.how("en"), "{k:?} {lang}");
                assert_eq!(notice("1.0", k, lang).1, k.how(lang), "{k:?} {lang}");
            }
            let (summary, body, button) = notice("1.0", &release, lang);
            let en = notice("1.0", &release, "en");
            assert!(summary != en.0 && body != en.1 && button != en.2, "{lang}");
        }
    }

    #[test]
    fn the_check_waits_a_day_from_the_last() {
        assert_eq!(next_in(None, 1000), Duration::ZERO);
        assert_eq!(
            next_in(Some(1000), 1000 + 3600),
            EVERY - Duration::from_secs(3600)
        );
        assert_eq!(next_in(Some(0), 2 * 24 * 3600), Duration::ZERO);
        // A clock set back: check now rather than in years.
        assert_eq!(next_in(Some(5000), 1000), Duration::ZERO);
    }

    /// The whole way against a fake release on this computer: the answer, the tarball and its checksum.
    #[tokio::test]
    async fn a_fake_release_is_found_downloaded_and_checked() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        let tar = b"not really a tarball".to_vec();
        let sha = crate::pair::hex(ring::digest::digest(&ring::digest::SHA256, &tar).as_ref());
        let latest = json!({"tag_name": "v9.0.0", "html_url": format!("{base}/page"), "assets": [
            {"name": format!("luch-linux-v9.0.0-{}.tar.gz", std::env::consts::ARCH),
             "browser_download_url": format!("{base}/t.tar.gz")},
            {"name": format!("luch-linux-v9.0.0-{}.tar.gz.sha256", std::env::consts::ARCH),
             "browser_download_url": format!("{base}/t.sha256")}]});
        let bad = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let bad2 = bad.clone();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let mut buf = vec![0; 4096];
                let n = s.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                assert!(req.contains("User-Agent: luchd") || req.contains("user-agent: luchd"));
                let path = req.split_whitespace().nth(1).unwrap_or("").to_string();
                let body: Vec<u8> = match path.as_str() {
                    "/latest" => latest.to_string().into_bytes(),
                    "/t.tar.gz" if bad2.load(std::sync::atomic::Ordering::SeqCst) => {
                        b"tampered".to_vec()
                    }
                    "/t.tar.gz" => tar.clone(),
                    "/t.sha256" => format!("{sha}  t.tar.gz\n").into_bytes(),
                    _ => Vec::new(),
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&body).await;
            }
        });
        let http = reqwest::Client::new();
        let rel = fetch(&http, &format!("{base}/latest")).await.unwrap();
        assert_eq!(rel.version, "9.0.0");
        assert!(newer(&rel.version, current()));
        let dir = std::env::temp_dir().join(format!("luch-dl-{}", uuid::Uuid::new_v4()));
        let mut seen = 0;
        let path = download(&http, &rel, &dir, |got, _| seen = got)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"not really a tarball");
        assert_eq!(seen, 20);
        bad.store(true, std::sync::atomic::Ordering::SeqCst);
        let err = download(&http, &rel, &dir, |_, _| {}).await.unwrap_err();
        assert!(err.contains("does not match"), "{err}");
        assert!(!path.exists(), "a file that does not match is not kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn messages_follow_the_chosen_language_not_the_formats() {
        let from = |vars: &[(&str, &str)]| {
            message_locale_from(|k| {
                vars.iter()
                    .find(|(name, _)| *name == k)
                    .map(|(_, v)| v.to_string())
            })
        };
        assert_eq!(
            from(&[("LANG", "en_US.UTF-8"), ("LANGUAGE", "uk:en")]),
            "uk:en"
        );
        assert_eq!(from(&[("LANG", "uk_UA.UTF-8")]), "uk_UA.UTF-8");
        assert_eq!(from(&[("LC_ALL", "C"), ("LANGUAGE", "uk")]), "C");
        assert_eq!(from(&[]), "");
    }
}
