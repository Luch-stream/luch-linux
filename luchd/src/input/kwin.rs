//! KWin gives a touch screen it knows nothing of to the laptop's own panel, also when that panel is off, and its
//! touches go nowhere. Luch's is given the screen that is shown, as System Settings → Touchscreen would.

use std::time::Duration;
use zbus::{
    zvariant::{OwnedValue, Value},
    Connection,
};

const KWIN: &str = "org.kde.KWin";
const DEVICES: &str = "/org/kde/KWin/InputDevice";
const MANAGER: &str = "org.kde.KWin.InputDeviceManager";
const DEVICE: &str = "org.kde.KWin.InputDevice";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// A point of the upright screen as one of the unturned panel: what KWin takes a touch screen's points for, and then
/// turns with the output (`turns` quarter turns).
pub fn panel_point(turns: u8, (x, y): (f64, f64)) -> (f64, f64) {
    match turns {
        1 => (y, 1.0 - x),
        2 => (1.0 - x, 1.0 - y),
        3 => (1.0 - y, x),
        _ => (x, y),
    }
}

/// Gives the input device called `device` the output `output`, once KWin has seen it: a new device takes a moment.
pub async fn give(conn: &Connection, device: &str, output: &str) -> zbus::Result<()> {
    for _ in 0..20 {
        if assign(conn, device, output).await? {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(zbus::Error::Failure(format!("KWin shows no {device}")))
}

async fn get(
    conn: &Connection,
    path: &str,
    interface: &str,
    name: &str,
) -> zbus::Result<OwnedValue> {
    let reply = conn
        .call_method(
            Some(KWIN),
            path,
            Some(PROPERTIES),
            "Get",
            &(interface, name),
        )
        .await?;
    reply.body().deserialize()
}

/// Whether there was such a device to give it to.
async fn assign(conn: &Connection, device: &str, output: &str) -> zbus::Result<bool> {
    let names: Vec<String> = get(conn, DEVICES, MANAGER, "devicesSysNames")
        .await?
        .try_into()?;
    let mut found = false;
    for sys in names {
        let path = format!("{DEVICES}/{sys}");
        // One that left meanwhile has no name to give.
        let Ok(name) = get(conn, &path, DEVICE, "name").await else {
            continue;
        };
        if String::try_from(name).is_ok_and(|n| n == device) {
            let set = (DEVICE, "outputName", Value::from(output));
            conn.call_method(Some(KWIN), path.as_str(), Some(PROPERTIES), "Set", &set)
                .await?;
            found = true;
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn a_turned_monitor_is_touched_where_it_shows() {
        // KWin's devicePointToGlobalPosition for a 1920x1080 panel, as fractions of what then shows.
        let kwin = |turns, (x, y): (f64, f64)| {
            let (w, h) = (1920.0, 1080.0);
            let (dx, dy) = (x * w, y * h);
            match turns {
                1 => ((h - dy) / h, dx / w),
                2 => ((w - dx) / w, (h - dy) / h),
                3 => (dy / h, (w - dx) / w),
                _ => (dx / w, dy / h),
            }
        };
        for turns in 0..4 {
            let (x, y) = kwin(turns, panel_point(turns, (0.25, 0.1)));
            assert!((x - 0.25).abs() < 1e-9 && (y - 0.1).abs() < 1e-9, "{turns}");
        }
    }

    struct Manager;

    #[zbus::interface(name = "org.kde.KWin.InputDeviceManager")]
    impl Manager {
        #[zbus(property, name = "devicesSysNames")]
        fn devices(&self) -> Vec<String> {
            vec!["event1".into(), "event2".into()]
        }
    }

    struct Device(&'static str, Arc<Mutex<String>>);

    #[zbus::interface(name = "org.kde.KWin.InputDevice")]
    impl Device {
        #[zbus(property, name = "name")]
        fn name(&self) -> String {
            self.0.into()
        }

        #[zbus(property, name = "outputName")]
        fn output_name(&self) -> String {
            self.1.lock().unwrap().clone()
        }

        #[zbus(property, name = "outputName")]
        fn set_output_name(&mut self, name: String) {
            *self.1.lock().unwrap() = name;
        }
    }

    #[tokio::test]
    async fn only_the_named_device_gets_the_output() {
        let (mouse, touch) = (Arc::default(), Arc::<Mutex<String>>::default());
        let kwin = async {
            zbus::connection::Builder::session()?
                .serve_at(DEVICES, Manager)?
                .serve_at(
                    format!("{DEVICES}/event1"),
                    Device("A mouse", Arc::clone(&mouse)),
                )?
                .serve_at(
                    format!("{DEVICES}/event2"),
                    Device("Luch touch screen", Arc::clone(&touch)),
                )?
                .name(KWIN)?
                .replace_existing_names(false)
                .allow_name_replacements(false)
                .build()
                .await
        };
        // A desktop's own KWin owns the name: run under dbus-run-session.
        let Ok(_kwin) = kwin.await else {
            return eprintln!("no session bus of our own: skipped");
        };
        let conn = Connection::session().await.unwrap();
        give(&conn, "Luch touch screen", "HDMI-A-1").await.unwrap();
        assert_eq!(touch.lock().unwrap().as_str(), "HDMI-A-1");
        assert_eq!(mouse.lock().unwrap().as_str(), "");
        assert!(give(&conn, "No such thing", "HDMI-A-1").await.is_err());
    }
}
