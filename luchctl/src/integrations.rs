//! `luchctl desktop`: Luch in the desktops as luchd tells it (`Integrations`, docs/dbus.md).

use serde_json::Value;

/// One line per integration whose desktop is here, then the tray icon.
pub fn table(v: &Value) -> String {
    let mut out = String::new();
    for it in v["items"].as_array().into_iter().flatten() {
        if it["here"] != true {
            continue;
        }
        let id = it["id"].as_str().unwrap_or("?");
        let package = it["package"].as_str().unwrap_or("");
        let mut state = match it["installed"].as_str() {
            Some("user") => "installed for you".to_string(),
            Some("system") => format!("installed by the package {package}"),
            _ if it["can_install"] == true => "not installed".to_string(),
            _ => format!("not installed (package {package})"),
        };
        let version = it["version"].as_str().unwrap_or("");
        if !version.is_empty() {
            state += &format!(", {version}");
        }
        match it["enabled"].as_bool() {
            Some(true) => state += ", on",
            Some(false) => state += ", off",
            None => {}
        }
        if it["update"] == true {
            let shipped = it["shipped"].as_str().unwrap_or("");
            state += &format!(", update to {shipped}");
        }
        if it["relogin"] == true {
            state += ", shows after the next login";
        }
        if let Some(needs) = it["needs"].as_str().filter(|n| !n.is_empty()) {
            state += &format!(", needs {needs}");
        }
        out += &format!("{id:<12} {state}\n");
    }
    let tray = &v["tray"];
    let shown = if tray["shown"] == true {
        "shown"
    } else {
        "hidden"
    };
    out += &format!(
        "{:<12} {} ({shown})\n",
        "tray",
        tray["choice"].as_str().unwrap_or("auto")
    );
    out
}

/// What to do after an install or a removal.
pub fn next(v: &Value) -> &'static str {
    match v["next"].as_str().unwrap_or("") {
        "relogin" => "Done: log out and back in once, GNOME Shell loads it at login.",
        "add-widget" => {
            "Done: it is in the system tray; to put it in the panel, right-click the panel, Add Widgets…, Luch."
        }
        "restart-files" => "Done: close GNOME Files once (nautilus -q) for its menu to change.",
        "turn-on-tile" => "Done: turn the Luch tile on in Mobile Settings, Quick Settings.",
        "package" => "Asked the system to install the package (it may ask for your password).",
        _ => "Done.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_is_here_in_one_line_each() {
        let v = json!({
            "tray": {"choice": "auto", "shown": false},
            "items": [
                {"id": "gnome-shell", "here": true, "installed": "user", "version": "0.7.0", "enabled": true,
                 "update": true, "shipped": "0.8.0", "relogin": true, "package": "gnome-shell-extension-luch"},
                {"id": "plasma", "here": false, "installed": "none"},
                {"id": "phosh", "here": true, "installed": "none", "can_install": false, "package": "luch-phosh"},
                {"id": "nautilus", "here": true, "installed": "system", "package": "luch-nautilus",
                 "needs": "nautilus-python"}
            ]
        });
        assert_eq!(
            table(&v),
            "gnome-shell  installed for you, 0.7.0, on, update to 0.8.0, shows after the next login\n\
             phosh        not installed (package luch-phosh)\n\
             nautilus     installed by the package luch-nautilus, needs nautilus-python\n\
             tray         auto (hidden)\n"
        );
        assert!(next(&json!({"next": "relogin"})).contains("log out"));
        assert_eq!(next(&json!({})), "Done.");
    }
}
