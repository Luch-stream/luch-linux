//! GNOME gives a touch screen it knows nothing of to the laptop's own panel (Mutter's input mapper), whichever
//! screen is shown: of two monitors a finger at the edge of the picture landed in the middle of the panel. Luch's
//! devices are given the screen that is shown, by the setting Mutter reads for each device.

use super::uinput::Spec;
use crate::display::{Screen, Shown};

/// The setting for the device `spec` (`group`: touchscreen or tablet) and the monitor it is given: `gsettings set`'s
/// arguments. A second monitor of the same `edid` (`twin`) is told apart by its connector, which GNOME reads from 47
/// on; an older one takes three words only.
fn setting(group: &str, spec: &Spec, screen: &Screen, twin: bool) -> Option<[String; 4]> {
    let mut words = screen.edid.clone()?.to_vec();
    if twin {
        words.push(screen.name.clone());
    }
    let quoted: Vec<String> = words
        .iter()
        .map(|w| format!("'{}'", w.replace('\\', "\\\\").replace('\'', "\\'")))
        .collect();
    Some([
        "set".into(),
        format!(
            "org.gnome.desktop.peripherals.{group}:/org/gnome/desktop/peripherals/{group}s/{:04x}:{:04x}/",
            spec.vendor, spec.product
        ),
        "output".into(),
        format!("[{}]", quoted.join(", ")),
    ])
}

/// Gives the device its screen, before the device is made or after. An error is why not.
pub fn give(group: &str, spec: &Spec, shown: &Shown) -> Result<(), String> {
    // A sandbox's settings are its own: Mutter never sees them.
    if std::path::Path::new("/.flatpak-info").exists() {
        return Err("GNOME's settings are out of the sandbox's reach".into());
    }
    let args = setting(group, spec, &shown.screen, shown.twin).ok_or("not GNOME's monitor")?;
    let o = std::process::Command::new("gsettings")
        .args(&args)
        .output()
        .map_err(|e| format!("gsettings: {e}"))?;
    if o.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{display::Size, input::map::Rect, input::uinput};

    #[test]
    fn the_shown_monitor_is_named_as_mutter_reads_it() {
        let screen = Screen {
            name: "HDMI-1".into(),
            edid: Some(["GSM".into(), "LG's TV".into(), "0x01".into()]),
            turns: 0,
            primary: false,
            px: Size::default(),
            area: Rect {
                x: 0.0,
                y: 0.0,
                w: 1920.0,
                h: 1080.0,
            },
        };
        let s = setting("touchscreen", &uinput::touchscreen(), &screen, false).unwrap();
        assert_eq!(
            s[1],
            "org.gnome.desktop.peripherals.touchscreen:/org/gnome/desktop/peripherals/touchscreens/1d6b:4c02/"
        );
        assert_eq!(s[3], "['GSM', 'LG\\'s TV', '0x01']");
        let s = setting("tablet", &uinput::pen(), &screen, true).unwrap();
        assert!(s[1].ends_with("/tablets/1d6b:4c03/"), "{}", s[1]);
        assert_eq!(s[3], "['GSM', 'LG\\'s TV', '0x01', 'HDMI-1']");
        let kde = Screen {
            edid: None,
            ..screen
        };
        assert_eq!(setting("tablet", &uinput::pen(), &kde, true), None);
    }
}
