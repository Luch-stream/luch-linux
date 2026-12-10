//! Luch in the desktops (luch-integrations): the tray icon's switch, what `Integrations` tells, installing and removing
//! for this person, the copies brought up to date when Luch was, and Phosh's tile through PackageKit, which asks for
//! the password itself.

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

fn desktop() -> String {
    std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default()
}

fn flatpak() -> bool {
    std::path::Path::new("/.flatpak-info").exists()
}

/// Shows or hides the tray icon as the choice and the desktop say; returns whether it is shown.
pub async fn apply_tray() -> bool {
    let choice = tray_choice();
    let desktop = desktop();
    // Asked only where it decides something: the desktop's programs are run for it.
    let panel = choice == tray::Choice::Auto
        && tray::wanted(&desktop, false)
        && tokio::task::spawn_blocking(|| {
            Env::from_process().is_some_and(|e| integ::panel_has_luch(&e))
        })
        .await
        .unwrap_or(false);
    let on = tray::shown_by(choice, &desktop, flatpak(), panel);
    tray::show(on);
    on
}

/// The tray's state as `Integrations` tells it.
pub fn tray_json(shown: bool) -> Value {
    json!({
        "choice": tray_choice().as_str(),
        "shown": shown,
        // GNOME Shell shows no tray icon without an extension: the front-ends offer Luch's own there.
        "gnome_shell": !tray::wanted(&desktop(), false) && !flatpak(),
        "flatpak": flatpak(),
    })
}

/// Every integration (docs/dbus.md, `Integrations`), and the tray, decided again.
pub async fn integrations() -> Value {
    let list = tokio::task::spawn_blocking(|| Env::from_process().map(|e| integ::all(&e)))
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let shown = apply_tray().await;
    json!({"tray": tray_json(shown), "items": integ::to_json(&list)})
}

fn status_of(kind: Kind) -> Value {
    Env::from_process()
        .map(|e| integ::status(&e, kind).to_json())
        .unwrap_or(Value::Null)
}

/// What an install or a removal did: `{"id", "next", "status"}`, `next` what the person does now.
fn done(kind: Kind, next: Next) -> String {
    json!({"id": kind.id(), "next": next.as_str(), "status": status_of(kind)}).to_string()
}

/// The words for a refusal, with what to do.
fn refused(kind: Kind, r: Refused) -> String {
    match r {
        Refused::Package(p) => format!(
            "{p} is installed with the system's packages (Phosh loads plugins only from its own folder): \
             install the package {p}, or build phosh-plugin/ with meson (README.md, \"Phosh\")"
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
    let result = tokio::task::spawn_blocking(move || integ::install(&env, kind, true))
        .await
        .map_err(|e| e.to_string())?;
    let next = match result {
        Ok(next) => next,
        Err(Refused::Package(p)) => return Ok(
            json!({"id": kind.id(), "next": "package", "package": p, "status": status_of(kind)})
                .to_string(),
        ),
        Err(r) => return Err(refused(kind, r)),
    };
    apply_tray().await;
    Ok(done(kind, next))
}

/// Phosh's tile from the package, through PackageKit, then switched on in Phosh's settings.
pub async fn install_package(kind: Kind) -> Result<String, String> {
    packagekit_install(kind.package())
        .await
        .map_err(|e| format!("{e}; {}", refused(kind, Refused::Package(kind.package()))))?;
    let env = Env::from_process().ok_or("no home folder")?;
    let next = tokio::task::spawn_blocking(move || integ::install(&env, kind, true))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|r| refused(kind, r))?;
    Ok(done(kind, next))
}

pub async fn remove(id: &str) -> Result<String, String> {
    let kind = Kind::parse(id).ok_or_else(|| format!("no integration {id}"))?;
    let env = Env::from_process().ok_or("no home folder")?;
    let next = tokio::task::spawn_blocking(move || integ::remove(&env, kind))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|r| refused(kind, r))?;
    apply_tray().await;
    Ok(done(kind, next))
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
    let id = found
        .into_iter()
        .find(|id| id.split(';').next() == Some(name))
        .ok_or_else(|| format!("no package {name} in this system's repositories"))?;
    transaction(&sys, "InstallPackages", &(ONLY_TRUSTED, vec![id])).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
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
}
