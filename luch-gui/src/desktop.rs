//! Luch in the desktops and the tray icon, as luchd tells them (`Integrations`, docs/dbus.md): the settings page's
//! "Desktop integration".

use serde_json::Value;

/// The tray icon.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tray {
    /// `auto`, `on` or `off`.
    pub choice: String,
    pub shown: bool,
    /// GNOME Shell: no tray without an extension, Luch's own extension is offered instead.
    pub gnome_shell: bool,
    pub flatpak: bool,
    /// This session's panel has Luch's menu, as luchd decides it; None from a luchd before 0.7.0.
    pub panel: Option<bool>,
}

/// Where an integration is installed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Installed {
    #[default]
    No,
    /// For this person, by Luch.
    User,
    /// By the system's package.
    System,
}

/// One integration whose desktop or file manager is on this computer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    /// `gnome-shell`, `plasma`, `phosh`, `nautilus` or `dolphin`.
    pub id: String,
    pub installed: Installed,
    pub user_copy: bool,
    pub enabled: Option<bool>,
    pub version: String,
    pub shipped: String,
    pub update: bool,
    pub can_install: bool,
    pub needs: String,
    pub package: String,
    pub relogin: bool,
}

impl Item {
    /// What its button does, if anything: install, update, switch on, remove the person's copy.
    pub fn action(&self) -> Option<Action> {
        match self.installed {
            Installed::No if self.can_install || self.id == "phosh" => Some(Action::Install),
            Installed::No => None,
            _ if self.update => Some(Action::Update),
            _ if self.enabled == Some(false) && self.id != "plasma" => Some(Action::Enable),
            _ => None,
        }
    }

    /// Whether Luch can take it away: the person's own copy, or Phosh's tile switched on.
    pub fn removable(&self) -> bool {
        self.user_copy || (self.id == "phosh" && self.enabled == Some(true))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Install,
    Update,
    Enable,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Desktop {
    pub tray: Tray,
    /// Only those whose desktop is here.
    pub items: Vec<Item>,
}

impl Desktop {
    pub fn parse(json: &str) -> Desktop {
        let v: Value = serde_json::from_str(json).unwrap_or_default();
        let t = &v["tray"];
        let s = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
        let b = |v: &Value, k: &str| v[k].as_bool().unwrap_or(false);
        let tray = Tray {
            choice: t["choice"].as_str().unwrap_or("auto").into(),
            shown: b(t, "shown"),
            gnome_shell: b(t, "gnome_shell"),
            flatpak: b(t, "flatpak"),
            panel: t["panel_has_luch"].as_bool(),
        };
        let items = v["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|i| b(i, "here"))
            .map(|i| Item {
                id: s(i, "id"),
                installed: match i["installed"].as_str() {
                    Some("user") => Installed::User,
                    Some("system") => Installed::System,
                    _ => Installed::No,
                },
                user_copy: b(i, "user_copy"),
                enabled: i["enabled"].as_bool(),
                version: s(i, "version"),
                shipped: s(i, "shipped"),
                update: b(i, "update"),
                can_install: b(i, "can_install"),
                needs: s(i, "needs"),
                package: s(i, "package"),
                relogin: b(i, "relogin"),
            })
            .collect();
        Desktop { tray, items }
    }

    /// Luch's menu is in this session's panel: GNOME's extension or Plasma's widget is on (as luchd says, which knows
    /// the session; else from the items).
    pub fn panel_has_luch(&self) -> bool {
        if let Some(panel) = self.tray.panel {
            return panel;
        }
        self.items.iter().any(|i| {
            matches!(i.id.as_str(), "gnome-shell" | "plasma")
                && i.installed != Installed::No
                && i.enabled == Some(true)
        })
    }
}

/// What an install or a removal says to do next (`next`).
pub fn next_of(json: &str) -> String {
    let v: Value = serde_json::from_str(json).unwrap_or_default();
    v["next"].as_str().unwrap_or_default().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const JSON: &str = r#"{"tray": {"choice": "auto", "shown": false, "gnome_shell": true, "flatpak": false},
      "items": [
        {"id": "gnome-shell", "here": true, "installed": "user", "user_copy": true, "enabled": true,
         "version": "0.7.0", "shipped": "0.8.0", "update": true, "can_install": true, "needs": "",
         "package": "gnome-shell-extension-luch", "relogin": false},
        {"id": "plasma", "here": false, "installed": "none", "user_copy": false, "enabled": null,
         "can_install": true, "package": "plasma-applet-luch"},
        {"id": "phosh", "here": true, "installed": "none", "user_copy": false, "enabled": null,
         "can_install": false, "package": "luch-phosh"},
        {"id": "nautilus", "here": true, "installed": "system", "user_copy": false, "enabled": null,
         "can_install": true, "needs": "nautilus-python", "package": "luch-nautilus"}
      ]}"#;

    #[test]
    fn only_what_is_here_with_what_can_be_done() {
        let d = Desktop::parse(JSON);
        assert!(d.tray.gnome_shell && !d.tray.shown && d.tray.choice == "auto");
        let ids: Vec<&str> = d.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["gnome-shell", "phosh", "nautilus"]);
        let gnome = &d.items[0];
        assert_eq!(gnome.action(), Some(Action::Update));
        assert!(gnome.removable());
        assert!(d.panel_has_luch());
        // luchd knows the session: GNOME's extension on counts nothing in Plasma.
        let d = Desktop::parse(&JSON.replace(
            r#""flatpak": false"#,
            r#""flatpak": false, "panel_has_luch": false"#,
        ));
        assert!(!d.panel_has_luch());
        // Phosh's tile: asked of the system's packages.
        assert_eq!(d.items[1].action(), Some(Action::Install));
        assert!(!d.items[1].removable());
        // The package's: nothing to do from here.
        assert_eq!(d.items[2].action(), None);
        assert!(!d.items[2].removable());
        assert_eq!(d.items[2].needs, "nautilus-python");
    }

    #[test]
    fn switched_off_is_switched_on_but_plasmas_widget_goes_in_by_hand() {
        let mut item = Item {
            id: "gnome-shell".into(),
            installed: Installed::User,
            user_copy: true,
            enabled: Some(false),
            ..Item::default()
        };
        assert_eq!(item.action(), Some(Action::Enable));
        item.id = "plasma".into();
        assert_eq!(item.action(), None);
        item.id = "phosh".into();
        item.installed = Installed::System;
        item.user_copy = false;
        assert_eq!(item.action(), Some(Action::Enable));
    }

    #[test]
    fn nothing_from_an_older_luchd() {
        assert_eq!(Desktop::parse("").items, []);
        assert_eq!(next_of(r#"{"next": "relogin"}"#), "relogin");
    }
}
