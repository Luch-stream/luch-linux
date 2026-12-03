//! The desktop's light or dark, from the settings portal (xdg-desktop-portal), which any desktop can serve.

use futures_util::StreamExt;
use zbus::{
    zvariant::{OwnedValue, Value},
    Connection,
};

const NAMESPACE: &str = "org.freedesktop.appearance";
const KEY: &str = "color-scheme";

#[zbus::proxy(
    interface = "org.freedesktop.portal.Settings",
    default_service = "org.freedesktop.portal.Desktop",
    default_path = "/org/freedesktop/portal/desktop",
    gen_blocking = false
)]
trait Settings {
    fn read_one(&self, namespace: &str, key: &str) -> zbus::Result<OwnedValue>;
    /// What older portals have: the value wrapped twice.
    fn read(&self, namespace: &str, key: &str) -> zbus::Result<OwnedValue>;
    #[zbus(signal)]
    fn setting_changed(&self, namespace: &str, key: &str, value: Value<'_>) -> zbus::Result<()>;
}

/// `color-scheme`: 1 prefers dark; 2 prefers light and 0 has no preference, which desktops show light.
fn dark(value: &Value) -> Option<bool> {
    match value {
        Value::Value(inner) => dark(inner),
        Value::U32(scheme) => Some(*scheme == 1),
        _ => None,
    }
}

/// Tells whether the desktop is dark, now and at each change. Says nothing without a portal.
pub async fn follow(conn: Connection, tell: impl Fn(bool)) -> zbus::Result<()> {
    let settings = SettingsProxy::new(&conn).await?;
    let mut changes = settings.receive_setting_changed().await?;
    let now = match settings.read_one(NAMESPACE, KEY).await {
        Ok(value) => Ok(value),
        Err(_) => settings.read(NAMESPACE, KEY).await,
    };
    if let Some(dark) = now.ok().and_then(|v| dark(&v)) {
        tell(dark);
    }
    while let Some(change) = changes.next().await {
        let Ok(a) = change.args() else { continue };
        if *a.namespace() == NAMESPACE && *a.key() == KEY {
            if let Some(dark) = dark(a.value()) {
                tell(dark);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_color_scheme_however_wrapped() {
        assert_eq!(dark(&Value::U32(1)), Some(true));
        assert_eq!(dark(&Value::U32(2)), Some(false));
        assert_eq!(dark(&Value::U32(0)), Some(false));
        let twice = Value::Value(Box::new(Value::U32(1)));
        assert_eq!(dark(&twice), Some(true));
        assert_eq!(dark(&Value::from("dark")), None);
    }
}
