//! Luch in the desktops (luch-integrations): the tray icon's switch, what `Integrations` tells, installing and removing
//! for this person, the copies brought up to date when Luch was, and Phosh's tile through PackageKit, which asks for
//! the password itself. Also the services the tray's menu switches: the start at login, and the receiver on Quit.

use std::time::Duration;

use futures_util::StreamExt;
use luch_integrations::{self as integ, Env, Kind, Next, Refused};
use serde_json::{json, Value};
use zbus::{zvariant::OwnedObjectPath, Connection};

use crate::tray;

const TRAY: &str = "tray";

/// The person's choice of the tray icon (~/.config/luch/tray), "auto" by default.
pub fn tray_choice() -> tray::Choice {
    crate::config_dir()
        .ok()
        .and_then(|d| std::fs::read_to_string(d.join(TRAY)).ok())
        .and_then(|t| tray::Choice::parse(&t))
        .unwrap_or(tray::Choice::Auto)
}

pub fn save_tray_choice(choice: tray::Choice) -> std::io::Result<()> {
    std::fs::write(
        crate::config_dir()?.join(TRAY),
        format!("{}\n", choice.as_str()),
    )
}

const SERVICE: &str = "luchd.service";
/// This computer as a receiver ("Receive on this computer").
const RECEIVER: &str = "luch-recv.service";
/// Left while the person has the start at login switched off: install.sh, which an update runs, leaves it off.
const NO_AUTOSTART: &str = "no-autostart";

/// [`autostart`]'s last answer: the tray asks at every refresh, which a TV's volume alone brings often.
static AUTOSTART: std::sync::Mutex<Option<(std::time::Instant, Option<bool>)>> =
    std::sync::Mutex::new(None);
/// How long that answer holds; a change made with `systemctl` itself shows after it.
const AUTOSTART_KEPT: Duration = Duration::from_secs(30);

fn autostart_kept() -> std::sync::MutexGuard<'static, Option<(std::time::Instant, Option<bool>)>> {
    AUTOSTART.lock().unwrap_or_else(|e| e.into_inner())
}

async fn systemctl(args: &[&str]) -> std::io::Result<std::process::Output> {
    let run = tokio::process::Command::new("systemctl")
        .args(args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    tokio::time::timeout(Duration::from_secs(5), run)
        .await
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))?
}

/// Whether luchd starts at login; None where this person cannot switch that: no systemd unit, or one switched on for
/// everyone (a package's preset), which `disable --user` leaves on.
pub async fn autostart() -> Option<bool> {
    if let Some((at, answer)) = *autostart_kept() {
        if at.elapsed() < AUTOSTART_KEPT {
            return answer;
        }
    }
    let answer = ask_autostart().await;
    *autostart_kept() = Some((std::time::Instant::now(), answer));
    answer
}

async fn ask_autostart() -> Option<bool> {
    let said = |o: std::process::Output| String::from_utf8_lossy(&o.stdout).trim().to_string();
    let user = said(systemctl(&["--user", "is-enabled", SERVICE]).await.ok()?);
    let global = said(systemctl(&["--global", "is-enabled", SERVICE]).await.ok()?);
    autostart_state(&user, &global)
}

/// What `systemctl is-enabled` says of the person's unit and of everyone's.
pub(crate) fn autostart_state(user: &str, global: &str) -> Option<bool> {
    match user {
        _ if global == "enabled" => None,
        "enabled" => Some(true),
        "disabled" => Some(false),
        _ => None,
    }
}

/// Switches the start at login. Off, the note is written first: an update's install.sh that runs meanwhile must not
/// find the unit disabled and no note, and enable it again. On, it goes after the unit is enabled, for the same reason.
pub async fn set_autostart(on: bool) -> Result<(), String> {
    let note = crate::config_dir()
        .map_err(|e| e.to_string())?
        .join(NO_AUTOSTART);
    let unnote = |note: &std::path::Path| match std::fs::remove_file(note) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    };
    // Only a note this call wrote is taken back on a failure.
    let noted = note.exists();
    if !on {
        std::fs::write(&note, "").map_err(|e| e.to_string())?;
    }
    let verb = if on { "enable" } else { "disable" };
    let done = systemctl(&["--user", verb, SERVICE]).await;
    *autostart_kept() = None;
    let failed = match done {
        Ok(done) if done.status.success() => None,
        Ok(done) => Some(String::from_utf8_lossy(&done.stderr).trim().to_string()),
        Err(e) => Some(format!("systemctl: {e}")),
    };
    if let Some(why) = failed {
        // Still enabled, unless systemd says otherwise (a timeout may have disabled it after all): no note that
        // would keep an update from enabling it.
        let still_enabled = matches!(systemctl(&["--user", "is-enabled", "--quiet", SERVICE]).await,
            Ok(o) if o.status.success());
        if !on && !noted && still_enabled {
            let _ = unnote(&note);
        }
        return Err(why);
    }
    if on {
        unnote(&note)?;
    }
    Ok(())
}

/// Receiving on this computer, where it is switched on (its unit enabled), comes back with luchd, whoever starts
/// luchd: Quit stopped both. Never in a Flatpak, which has no `systemctl`.
pub async fn start_receiver() {
    if flatpak() {
        return;
    }
    let enabled = systemctl(&["--user", "is-enabled", "--quiet", RECEIVER]).await;
    if !matches!(&enabled, Ok(o) if o.status.success()) {
        return;
    }
    match systemctl(&["--user", "start", RECEIVER]).await {
        Ok(o) if o.status.success() => {}
        Ok(o) => eprintln!(
            "[luchd] {RECEIVER}: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ),
        Err(e) => eprintln!("[luchd] {RECEIVER}: {e}"),
    }
}

/// Stops receiving on this computer for now (Quit): switched on, it is back with the next start.
pub async fn stop_receiver() {
    // Nothing to tell: without systemd or the unit there is no receiver service to stop.
    let _ = systemctl(&["--user", "stop", RECEIVER]).await;
}

fn desktop() -> String {
    std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default()
}

fn flatpak() -> bool {
    std::path::Path::new("/.flatpak-info").exists()
}

/// Whether GNOME Shell's extension is on here: it asks for the fast mode's password itself after an update.
pub async fn shell_asks_fast() -> bool {
    if tray::wanted(&desktop(), false) {
        return false;
    }
    tokio::task::spawn_blocking(|| Env::from_process().is_some_and(|e| integ::panel_has_luch(&e)))
        .await
        .unwrap_or(false)
}

/// Shows or hides the tray icon as the choice, the desktop and whether Luch's menu is in its panel already
/// (`panel`, asked when None) say; returns whether it is shown.
async fn decide_tray(panel: Option<bool>) -> bool {
    let choice = tray_choice();
    let desktop = desktop();
    // Asked only where it decides something: the desktop's programs are run for it.
    let asks = choice == tray::Choice::Auto && tray::wanted(&desktop, false);
    let panel = match panel {
        Some(p) => p,
        None if asks => tokio::task::spawn_blocking(|| {
            Env::from_process().is_some_and(|e| integ::panel_has_luch(&e))
        })
        .await
        .unwrap_or(false),
        None => false,
    };
    let on = tray::shown_by(choice, &desktop, flatpak(), panel);
    tray::show(on);
    on
}

pub async fn apply_tray() -> bool {
    decide_tray(None).await
}

/// The tray's state as `Integrations` tells it.
pub fn tray_json(shown: bool, panel: bool) -> Value {
    json!({
        "choice": tray_choice().as_str(),
        "shown": shown,
        // GNOME Shell shows no tray icon without an extension: the front-ends offer Luch's own there.
        "gnome_shell": !tray::wanted(&desktop(), false) && !flatpak(),
        "flatpak": flatpak(),
        // This session's panel has Luch's menu (GNOME's extension or Plasma's widget): "auto" hides the icon.
        "panel_has_luch": panel,
    })
}

/// Every integration (docs/dbus.md, `Integrations`), and the tray, decided again: the desktops' programs asked once.
pub async fn integrations() -> Value {
    let (list, panel) = tokio::task::spawn_blocking(|| {
        Env::from_process()
            .map(|e| {
                let list = integ::all(&e);
                let panel = integ::panel_has_luch_in(&e, &list);
                (list, panel)
            })
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default();
    let shown = decide_tray(Some(panel)).await;
    json!({"tray": tray_json(shown, panel), "items": integ::to_json(&list)})
}

async fn status_of(kind: Kind) -> Value {
    tokio::task::spawn_blocking(move || {
        Env::from_process()
            .map(|e| integ::status(&e, kind).to_json())
            .unwrap_or(Value::Null)
    })
    .await
    .unwrap_or(Value::Null)
}

/// What an install or a removal did: `{"id", "next", "status"}`, `next` what the person does now.
async fn done(kind: Kind, next: Next) -> String {
    json!({"id": kind.id(), "next": next.as_str(), "status": status_of(kind).await}).to_string()
}

/// The words for a refusal, with what to do.
fn refused(kind: Kind, r: Refused) -> String {
    match r {
        Refused::Package(p) => format!(
            "{p} is installed with the system's packages (Phosh loads plugins only from its own folder): \
             install the package {p}, or build phosh-plugin/ with meson (docs/usage.md, \"Phosh\")"
        ),
        Refused::NotShipped => format!(
            "this install of Luch carries no copy of the {} integration (share/luch/integrations): reinstall Luch, \
             or install the package {}",
            kind.id(),
            kind.package()
        ),
        r => r.to_string(),
    }
}

/// Installs or updates `id` for this person. Phosh's tile is the system's package's: it is asked of PackageKit in the
/// background (its own password dialog), `{"next": "package"}` at once and `IntegrationsChanged` when it is over.
pub async fn install(id: &str) -> Result<String, String> {
    let kind = Kind::parse(id).ok_or_else(|| format!("no integration {id}"))?;
    let env = Env::from_process().ok_or("no home folder")?;
    let result = tokio::task::spawn_blocking(move || {
        // An update keeps the copy on or off as the person left it; a new copy, or one switched off and current
        // (the "Switch on" button), is switched on.
        let s = integ::status(&env, kind);
        integ::install(&env, kind, !(s.user_copy && s.update))
    })
    .await
    .map_err(|e| e.to_string())?;
    let next = match result {
        Ok(next) => next,
        Err(Refused::Package(p)) => {
            return Ok(json!({"id": kind.id(), "next": "package", "package": p,
                             "status": status_of(kind).await})
            .to_string())
        }
        Err(r) => return Err(refused(kind, r)),
    };
    apply_tray().await;
    Ok(done(kind, next).await)
}

/// A PackageKit install is under way: one at a time.
static INSTALLING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Phosh's tile from the package, through PackageKit, then switched on in Phosh's settings. Only where Phosh is.
pub async fn install_package(kind: Kind) -> Result<String, String> {
    use std::sync::atomic::Ordering;
    let here = status_of(kind).await["here"].as_bool().unwrap_or(false);
    if !here {
        return Err(format!(
            "{} is for Phosh, and there is no Phosh here",
            kind.package()
        ));
    }
    if INSTALLING.swap(true, Ordering::SeqCst) {
        return Err("a package is being installed already".into());
    }
    let result = packagekit_install(kind.package()).await;
    INSTALLING.store(false, Ordering::SeqCst);
    result.map_err(|e| format!("{e}; {}", refused(kind, Refused::Package(kind.package()))))?;
    let env = Env::from_process().ok_or("no home folder")?;
    let next = tokio::task::spawn_blocking(move || integ::install(&env, kind, true))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|r| refused(kind, r))?;
    Ok(done(kind, next).await)
}

pub async fn remove(id: &str) -> Result<String, String> {
    let kind = Kind::parse(id).ok_or_else(|| format!("no integration {id}"))?;
    let env = Env::from_process().ok_or("no home folder")?;
    let next = tokio::task::spawn_blocking(move || integ::remove(&env, kind))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|r| refused(kind, r))?;
    apply_tray().await;
    Ok(done(kind, next).await)
}

/// Brings the person's copies up to this Luch's (at the start: Luch may have been updated); returns the ids updated
/// and whether a new login is needed for one of them.
pub async fn update_copies() -> (Vec<&'static str>, bool) {
    let done =
        tokio::task::spawn_blocking(|| Env::from_process().map(|e| integ::update_installed(&e)))
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
    let mut ids = Vec::new();
    let mut relogin = false;
    for (kind, result) in done {
        match result {
            Ok(next) => {
                eprintln!("[luchd] the {} integration is updated", kind.id());
                relogin |= next == Next::Relogin;
                ids.push(kind.id());
            }
            Err(e) => eprintln!("[luchd] the {} integration is not updated: {e}", kind.id()),
        }
    }
    (ids, relogin)
}

/// After an upgrade from the package that carried the file managers' menus itself: those menus for this person, once
/// (luch-integrations, `restore_menus`). The notice to show, if anything was done.
pub async fn restore_menus(lang: &str) -> Option<(Vec<&'static str>, String, String)> {
    let done =
        tokio::task::spawn_blocking(|| Env::from_process().map(|e| integ::restore_menus(&e)))
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
    if done.is_empty() {
        return None;
    }
    let ids = done.iter().map(|(k, _)| k.id()).collect();
    let failed: Vec<&str> = done
        .iter()
        .filter_map(|(k, r)| match r {
            Ok(_) => None,
            Err(e) => {
                eprintln!("[luchd] the {} menu is not installed: {e}", k.id());
                Some(k.package())
            }
        })
        .collect();
    for (k, r) in &done {
        if r.is_ok() {
            eprintln!(
                "[luchd] the {} menu, once in the luch package, is installed for this person",
                k.id()
            );
        }
    }
    let (title, body) = menus_notice(&failed, lang);
    Some((ids, title, body))
}

/// The notice after the menus came back: where they are kept now, or the packages to install where they could not.
/// `lang` as update::lang().
pub fn menus_notice(failed: &[&str], lang: &str) -> (String, String) {
    let packages = failed.join(", ");
    match (failed.is_empty(), lang) {
        (true, "ru") => (
            "Меню «Показать на ТВ» Луча сохранено".into(),
            "Меню файлового менеджера больше не входит в пакет luch: теперь оно установлено для вас, управлять им \
             можно в настройках Луча, «Встраивание в рабочий стол». Закройте файловый менеджер один раз, чтобы \
             оно появилось."
                .into(),
        ),
        (true, "uk") => (
            "Меню Luch «Show on TV» збережено".into(),
            "Меню файлового менеджера більше не входить до пакета luch: тепер його встановлено для вас, керувати \
             ним можна в налаштуваннях Luch, «Вбудовування в робочий стіл». Закрийте файловий менеджер один раз, \
             щоб воно з’явилося."
                .into(),
        ),
        (true, _) => (
            "Luch's \"Show on TV\" menu is kept".into(),
            "The file manager's menu no longer comes with the luch package: it is installed for you now, and in \
             Luch's Settings, Desktop integration. Close the file manager once to see it."
                .into(),
        ),
        (false, "ru") => (
            "Меню «Показать на ТВ» Луча пропало".into(),
            format!(
                "Меню файлового менеджера больше не входит в пакет luch: установите {packages} или меню в настройках \
                 Луча, «Встраивание в рабочий стол»."
            ),
        ),
        (false, "uk") => (
            "Меню Luch «Show on TV» зникло".into(),
            format!(
                "Меню файлового менеджера більше не входить до пакета luch: встановіть {packages} або меню в \
                 налаштуваннях Luch, «Вбудовування в робочий стіл»."
            ),
        ),
        (false, _) => (
            "Luch's \"Show on TV\" menu is gone".into(),
            format!(
                "The file manager's menu no longer comes with the luch package: install {packages}, or the menu in \
                 Luch's Settings, Desktop integration."
            ),
        ),
    }
}

/// The TVs this screen can be shown on, for the tray: `Devices`' rows that mirror and have a screen, in its order.
pub fn screen_tvs(devices: &str) -> Vec<tray::Tv> {
    let rows: Vec<Value> = serde_json::from_str(devices).unwrap_or_default();
    rows.iter()
        .filter(|r| !r["mirror"].is_null())
        .filter(|r| r["screen"] != json!(false) && r["possible"] != json!(true))
        .filter_map(|r| {
            Some(tray::Tv {
                id: r["id"].as_str()?.to_string(),
                name: r["name"].as_str()?.to_string(),
            })
        })
        .collect()
}

// ---------- PackageKit ----------

const PK: &str = "org.freedesktop.PackageKit";
/// `PK_FILTER_ENUM_NOT_INSTALLED` as a bit.
const NOT_INSTALLED: u64 = 1 << 3;
/// `PK_TRANSACTION_FLAG_ENUM_ONLY_TRUSTED` as a bit.
const ONLY_TRUSTED: u64 = 1 << 1;
/// `PK_EXIT_ENUM_SUCCESS`.
const SUCCESS: u32 = 1;

/// One PackageKit transaction: `call` with `args`, the package ids it names, until it finishes.
async fn transaction<A>(sys: &Connection, method: &str, args: &A) -> Result<Vec<String>, String>
where
    A: serde::Serialize + zbus::zvariant::DynamicType,
{
    let e = |e: zbus::Error| format!("PackageKit: {e}");
    let pk = zbus::Proxy::new(sys, PK, "/org/freedesktop/PackageKit", PK)
        .await
        .map_err(e)?;
    let path: OwnedObjectPath = pk.call("CreateTransaction", &()).await.map_err(e)?;
    let tx = zbus::Proxy::new(sys, PK, path, "org.freedesktop.PackageKit.Transaction")
        .await
        .map_err(e)?;
    let mut packages = tx.receive_signal("Package").await.map_err(e)?;
    let mut errors = tx.receive_signal("ErrorCode").await.map_err(e)?;
    let mut finished = tx.receive_signal("Finished").await.map_err(e)?;
    // The password dialog may be shown.
    let _ = tx
        .call_method("SetHints", &(vec!["interactive=true"],))
        .await;
    tx.call_method(method, args).await.map_err(e)?;
    let mut ids = Vec::new();
    let mut error = None;
    let wait = async {
        loop {
            tokio::select! {
                Some(m) = packages.next() => {
                    if let Ok((_, id, _)) = m.body().deserialize::<(u32, String, String)>() {
                        ids.push(id);
                    }
                }
                Some(m) = errors.next() => {
                    if let Ok((_, details)) = m.body().deserialize::<(u32, String)>() {
                        error = Some(details);
                    }
                }
                Some(m) = finished.next() => {
                    return m.body().deserialize::<(u32, u32)>().map(|(exit, _)| exit).unwrap_or(0);
                }
                else => return 0,
            }
        }
    };
    // Long enough for a person to type a password and a download.
    let exit = tokio::time::timeout(Duration::from_secs(1800), wait)
        .await
        .map_err(|_| "PackageKit did not finish".to_string())?;
    match (exit, error) {
        (SUCCESS, _) => Ok(ids),
        (_, Some(details)) => Err(format!("PackageKit: {details}")),
        (exit, None) => Err(format!("PackageKit ended with {exit}")),
    }
}

/// Installs a package by its name through PackageKit.
async fn packagekit_install(name: &str) -> Result<(), String> {
    let sys = Connection::system()
        .await
        .map_err(|e| format!("no system bus: {e}"))?;
    let found = transaction(&sys, "Resolve", &(NOT_INSTALLED, vec![name])).await?;
    let id = pick(found, name)
        .ok_or_else(|| format!("no package {name} in this system's repositories"))?;
    transaction(&sys, "InstallPackages", &(ONLY_TRUSTED, vec![id])).await?;
    Ok(())
}

/// Of PackageKit's ids (`name;version;arch;repo`), the one of this name for this computer's architecture, else one
/// for any (`noarch`, Debian's `all`), else the first: a 32-bit build beside a 64-bit one is not what Phosh loads.
fn pick(ids: Vec<String>, name: &str) -> Option<String> {
    let native: &[&str] = match std::env::consts::ARCH {
        "x86_64" => &["x86_64", "amd64"],
        "aarch64" => &["aarch64", "arm64"],
        "x86" => &["i586", "i686", "i386"],
        "arm" => &["armh", "armhf", "armv7hl"],
        a => std::slice::from_ref(match a {
            "riscv64" => &"riscv64",
            "loongarch64" => &"loongarch64",
            _ => &"",
        }),
    };
    let ours: Vec<String> = ids
        .into_iter()
        .filter(|id| id.split(';').next() == Some(name))
        .collect();
    let arch = |id: &String| id.split(';').nth(2).unwrap_or_default().to_string();
    ours.iter()
        .find(|id| native.contains(&arch(id).as_str()))
        .or_else(|| {
            ours.iter()
                .find(|id| matches!(arch(id).as_str(), "noarch" | "all"))
        })
        .or(ours.first())
        .cloned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_start_at_login_is_offered_only_where_the_person_can_switch_it() {
        use super::autostart_state as state;
        assert_eq!(state("enabled", "not-found"), Some(true));
        assert_eq!(state("disabled", "disabled"), Some(false));
        assert_eq!(state("enabled", "enabled"), None, "on for everyone");
        assert_eq!(state("not-found", "not-found"), None, "no unit");
        assert_eq!(state("masked", "disabled"), None);
    }

    use super::*;

    #[test]
    fn the_tray_lists_the_tvs_that_show_a_screen() {
        let devices = r#"[
            {"id": "luch-1", "name": "Hall", "mirror": "luch"},
            {"id": "dlna:1", "name": "Radio", "mirror": null, "screen": false},
            {"id": "airplay:2", "name": "HomePod", "mirror": "airplay", "screen": false},
            {"id": "p2p:3", "name": "Maybe", "mirror": "miracast", "possible": true},
            {"id": "cast:4", "name": "Kitchen", "mirror": "cast"}
        ]"#;
        let tvs = screen_tvs(devices);
        let names: Vec<&str> = tvs.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Hall", "Kitchen"]);
        assert_eq!(tvs[1].id, "cast:4");
        assert!(screen_tvs("not json").is_empty());
    }

    #[test]
    fn the_menus_notice_names_the_packages_where_luch_could_not_install_them() {
        let (title, body) = menus_notice(&[], "en");
        assert!(title.contains("kept") && body.contains("installed for you"));
        let (title, body) = menus_notice(&["luch-nautilus"], "ru");
        assert!(title.contains("пропало") && body.contains("установите luch-nautilus"));
        let (title, body) = menus_notice(&["luch-nautilus"], "uk");
        assert!(title.contains("зникло") && body.contains("встановіть luch-nautilus"));
        let (title, body) = menus_notice(&[], "uk");
        assert!(title.contains("збережено") && body.contains("встановлено для вас"));
    }

    #[test]
    fn packagekit_gives_the_package_for_this_computer() {
        let native = match std::env::consts::ARCH {
            "aarch64" => "aarch64",
            _ => "x86_64",
        };
        let ids = vec![
            "luch-phosh-debuginfo;0.7.0;x86_64;sisyphus".to_string(),
            "luch-phosh;0.7.0;i586;sisyphus".into(),
            format!("luch-phosh;0.7.0;{native};sisyphus"),
        ];
        assert_eq!(
            pick(ids, "luch-phosh"),
            Some(format!("luch-phosh;0.7.0;{native};sisyphus"))
        );
        assert_eq!(pick(vec!["other;1;x86_64;r".into()], "luch-phosh"), None);
    }
}
