//! Each integration in a home of its own, with fake desktop programs (shell scripts that keep their state in files).

use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use super::*;

static N: AtomicUsize = AtomicUsize::new(0);

/// A temporary computer: a home, the system's folders, a folder of programs and Luch's shipped copies.
struct Box_ {
    root: PathBuf,
    env: Env,
}

impl Drop for Box_ {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn write(p: &Path, text: &str) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn script(p: &Path, body: &str) {
    write(p, &format!("#!/bin/sh\n{body}\n"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

const SHOW_MENU: &str = "[Desktop Entry]\nType=Service\nActions=show\n\n[Desktop Action show]\nName=Show on TV with Luch\nExec=luchctl --pick cast %F\n";

impl Box_ {
    fn new() -> Box_ {
        let root = std::env::temp_dir().join(format!(
            "luch-integrations-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&root);
        let home = root.join("home");
        let shipped = root.join("usr/share/luch/integrations");
        write(
            &shipped
                .join("gnome-shell")
                .join(GNOME_UUID)
                .join("metadata.json"),
            r#"{"uuid": "luch@toxblh.github.io", "shell-version": ["46"], "version-name": "0.7.0"}"#,
        );
        write(
            &shipped
                .join("gnome-shell")
                .join(GNOME_UUID)
                .join("extension.js"),
            "// the extension\n",
        );
        write(
            &shipped.join("plasma").join(PLASMOID).join("metadata.json"),
            r#"{"KPlugin": {"Id": "toxblh.luch.panel", "Version": "1.2"}}"#,
        );
        write(
            &shipped
                .join("plasma")
                .join(PLASMOID)
                .join("contents/ui/main.qml"),
            "// the widget\n",
        );
        write(&shipped.join("nautilus/luch.py"), "# the menu\n");
        write(&shipped.join("dolphin/luch-show.desktop"), SHOW_MENU);
        write(
            &shipped.join("dolphin/luch-present.desktop"),
            &SHOW_MENU.replace("cast", "present"),
        );
        let state = root.join("state");
        fs::create_dir_all(state.join("gs")).unwrap();
        let env = Env {
            data_home: home.join(".local/share"),
            config_home: home.join(".config"),
            home,
            data_dirs: vec![root.join("usr/local/share"), root.join("usr/share")],
            path: vec![root.join("bin")],
            libexec: vec![root.join("usr/libexec")],
            lib_dirs: vec![root.join("usr/lib64"), root.join("usr/lib")],
            shipped: Some(shipped),
            bin: Some(root.join("home/.local/bin")),
            desktop: String::new(),
            system_state: root.join("var/lib/luch"),
        };
        fs::create_dir_all(root.join("bin")).unwrap();
        Box_ { root, env }
    }

    fn state(&self) -> PathBuf {
        self.root.join("state")
    }

    /// A program that only is there.
    fn program(&self, name: &str) {
        script(&self.root.join("bin").join(name), "exit 0");
    }

    /// GNOME Shell and its `gnome-extensions`; `knows` once the running shell has loaded the extension. It speaks
    /// Russian unless asked in the C locale, as a person's session does.
    fn gnome(&self) {
        self.program("gnome-shell");
        let s = self.state().display().to_string();
        script(
            &self.root.join("bin/gnome-extensions"),
            &format!(
                r#"S={s}
echo "$*" >>$S/gnome.log
case $1 in
info) [ -f $S/known ] || {{ echo "Extension “$2” doesn't exist" >&2; exit 2; }}
    echo "$2"; echo "  Version: $(cat $S/running)"
    if [ "$LC_ALL" != C ] || [ -n "$LANGUAGE" ]; then
        if [ -f $S/on ]; then echo "  Включено: Да"; echo "  Состояние: ACTIVE"; else echo "  Включено: Нет"; fi
    elif [ -f $S/on ]; then echo "  Enabled: Yes"; echo "  State: ACTIVE"; else echo "  Enabled: No"; echo "  State: INACTIVE"; fi ;;
enable) [ -f $S/known ] || exit 2; touch $S/on ;;
disable) [ -f $S/known ] || exit 2; rm -f $S/on ;;
uninstall) [ -f $S/known ] || exit 2; rm -f $S/on; rm -rf "$XDG_DATA_HOME/gnome-shell/extensions/$2" ;;
esac"#
            ),
        );
    }

    /// The running shell has the extension loaded, in this version.
    fn shell_knows(&self, version: &str) {
        write(&self.state().join("known"), "");
        write(&self.state().join("running"), version);
    }

    /// `gsettings` over files: a key exists once it has a file (`state/gs/<schema>.<key>`).
    fn gsettings(&self) {
        let s = self.state().display().to_string();
        script(
            &self.root.join("bin/gsettings"),
            &format!(
                r#"f="{s}/gs/$2.$3"
case $1 in
get) [ -f "$f" ] || {{ echo "No such schema “$2”" >&2; exit 1; }}; cat "$f" ;;
set) [ -f "$f" ] || exit 1; printf '%s\n' "$4" >"$f" ;;
esac"#
            ),
        );
    }

    fn key(&self, schema: &str, key: &str) -> PathBuf {
        self.state().join("gs").join(format!("{schema}.{key}"))
    }

    fn set_key(&self, schema: &str, key: &str, value: &str) {
        write(&self.key(schema, key), &format!("{value}\n"));
    }

    fn get_key(&self, schema: &str, key: &str) -> String {
        fs::read_to_string(self.key(schema, key))
            .unwrap()
            .trim()
            .to_string()
    }

    /// Plasma and its `kpackagetool6`, which copies the widget where Plasma reads a person's widgets.
    fn plasma(&self) {
        self.program("plasmashell");
        let s = self.state().display().to_string();
        script(
            &self.root.join("bin/kpackagetool6"),
            &format!(
                r#"echo "$*" >>{s}/kpackage.log
d="$XDG_DATA_HOME/plasma/plasmoids/toxblh.luch.panel"
case $3 in
-i) [ -e "$d" ] && exit 1; mkdir -p "$d" && cp -r "$4"/. "$d" ;;
-u) rm -rf "$d"; mkdir -p "$d" && cp -r "$4"/. "$d" ;;
-r) rm -rf "$d" ;;
esac"#
            ),
        );
    }

    fn log(&self, name: &str) -> String {
        fs::read_to_string(self.state().join(name)).unwrap_or_default()
    }

    fn user(&self, rel: &str) -> PathBuf {
        self.env.data_home.join(rel)
    }

    fn status(&self, kind: Kind) -> Status {
        status(&self.env, kind)
    }
}

#[test]
fn nothing_is_offered_without_its_desktop() {
    let b = Box_::new();
    for s in all(&b.env) {
        assert!(!s.here, "{:?}", s.kind);
        assert_eq!(s.installed, Where::Nowhere);
        assert_eq!(s.enabled, None);
        assert!(!s.relogin && !s.update);
    }
    assert!(!panel_has_luch(&b.env));
    let json = to_json(&all(&b.env));
    assert_eq!(json[0]["id"], "gnome-shell");
    assert_eq!(json[0]["package"], "gnome-shell-extension-luch");
    assert_eq!(json[0]["shipped"], "0.7.0");
    assert_eq!(json[1]["shipped"], "1.2");
    assert_eq!(
        json[2]["can_install"], false,
        "Phosh's tile is the package's"
    );
}

#[test]
fn gnome_on_wayland_is_switched_on_for_the_next_login() {
    let mut b = Box_::new();
    b.env.desktop = "ubuntu:GNOME".into();
    b.gnome();
    b.gsettings();
    b.set_key("org.gnome.shell", "enabled-extensions", "['other@x']");
    b.set_key(
        "org.gnome.shell",
        "disabled-extensions",
        "['luch@toxblh.github.io']",
    );
    let s = b.status(Kind::Gnome);
    assert!(s.here && s.can_install && s.installed == Where::Nowhere);

    assert_eq!(install(&b.env, Kind::Gnome, true), Ok(Next::Relogin));
    let copy = b.user("gnome-shell/extensions/luch@toxblh.github.io");
    assert_eq!(
        fs::read_to_string(copy.join("extension.js")).unwrap(),
        "// the extension\n"
    );
    // The shell does not know it before the next login: its settings say it is on then.
    assert_eq!(
        b.get_key("org.gnome.shell", "enabled-extensions"),
        "['other@x', 'luch@toxblh.github.io']"
    );
    assert_eq!(b.get_key("org.gnome.shell", "disabled-extensions"), "[]");
    let s = b.status(Kind::Gnome);
    assert_eq!(s.installed, Where::User);
    assert_eq!(s.enabled, Some(true));
    assert_eq!(s.version, "0.7.0");
    assert!(s.relogin && !s.update);
    assert!(panel_has_luch(&b.env));

    // After the login.
    b.shell_knows("0.7.0");
    b.env.desktop = "GNOME".into();
    write(&b.state().join("on"), "");
    let s = b.status(Kind::Gnome);
    assert!(!s.relogin && s.enabled == Some(true));
}

#[test]
fn gnome_that_knows_the_extension_switches_it_on_at_once() {
    let mut b = Box_::new();
    b.env.desktop = "GNOME".into();
    b.gnome();
    b.shell_knows("0.7.0");
    // Copied by hand before, switched off.
    install(&b.env, Kind::Gnome, false).unwrap();
    assert!(!b.state().join("on").exists());
    assert_eq!(b.status(Kind::Gnome).enabled, Some(false));
    assert!(!panel_has_luch(&b.env));
    assert_eq!(install(&b.env, Kind::Gnome, true), Ok(Next::Nothing));
    assert!(b.log("gnome.log").contains("enable luch@toxblh.github.io"));
    assert_eq!(b.status(Kind::Gnome).enabled, Some(true));

    assert_eq!(remove(&b.env, Kind::Gnome), Ok(Next::Nothing));
    assert!(!b
        .user("gnome-shell/extensions/luch@toxblh.github.io")
        .exists());
    assert!(b
        .log("gnome.log")
        .contains("uninstall luch@toxblh.github.io"));
    assert_eq!(b.status(Kind::Gnome).installed, Where::Nowhere);
}

#[test]
fn an_update_of_luch_updates_the_persons_copies_and_leaves_them_on_or_off() {
    let mut b = Box_::new();
    b.env.desktop = "GNOME".into();
    b.gnome();
    b.shell_knows("0.7.0");
    b.program("nautilus");
    install(&b.env, Kind::Gnome, false).unwrap();
    install(&b.env, Kind::Nautilus, true).unwrap();
    assert!(update_installed(&b.env).is_empty(), "nothing to update");

    let shipped = b.env.shipped.clone().unwrap();
    write(
        &shipped
            .join("gnome-shell")
            .join(GNOME_UUID)
            .join("extension.js"),
        "// newer\n",
    );
    write(
        &shipped
            .join("gnome-shell")
            .join(GNOME_UUID)
            .join("metadata.json"),
        r#"{"version-name": "0.8.0"}"#,
    );
    write(&shipped.join("nautilus/luch.py"), "# newer\n");
    let s = b.status(Kind::Gnome);
    assert!(s.update && s.version == "0.7.0" && s.shipped == "0.8.0");

    let done = update_installed(&b.env);
    assert_eq!(
        done,
        [
            (Kind::Gnome, Ok(Next::Relogin)),
            (Kind::Nautilus, Ok(Next::RestartFiles))
        ]
    );
    let copy = b.user("gnome-shell/extensions/luch@toxblh.github.io");
    assert_eq!(
        fs::read_to_string(copy.join("extension.js")).unwrap(),
        "// newer\n"
    );
    assert!(!b.log("gnome.log").contains("enable"), "left off");
    // The shell still runs 0.7.0 until the next login.
    let s = b.status(Kind::Gnome);
    assert!(!s.update && s.relogin && s.version == "0.8.0");
    // A file left over from the old version counts as a difference too.
    write(&copy.join("old.js"), "");
    assert!(b.status(Kind::Gnome).update);
}

#[test]
fn a_system_package_is_never_installed_over() {
    let mut b = Box_::new();
    b.env.desktop = "GNOME".into();
    b.gnome();
    b.plasma();
    let system = b
        .root
        .join("usr/share/gnome-shell/extensions")
        .join(GNOME_UUID);
    write(
        &system.join("metadata.json"),
        r#"{"version-name": "0.6.9"}"#,
    );
    write(
        &b.root
            .join("usr/share/plasma/plasmoids")
            .join(PLASMOID)
            .join("metadata.json"),
        r#"{"KPlugin": {"Version": "1.1"}}"#,
    );
    let s = b.status(Kind::Gnome);
    assert_eq!(s.installed, Where::System);
    assert!(!s.user_copy && s.version == "0.6.9");
    assert_eq!(
        install(&b.env, Kind::Gnome, false),
        Err(Refused::System("gnome-shell-extension-luch"))
    );
    // Asked to switch it on: switched on (here the shell does not know it yet), never copied.
    assert_eq!(install(&b.env, Kind::Gnome, true), Ok(Next::Relogin));
    assert!(!b.user("gnome-shell/extensions").exists());
    assert_eq!(
        install(&b.env, Kind::Plasma, false),
        Err(Refused::System("plasma-applet-luch"))
    );
    assert_eq!(install(&b.env, Kind::Plasma, true), Ok(Next::AddWidget));
    assert!(!b.user("plasma").exists());
    assert_eq!(b.log("kpackage.log"), "");

    // A copy of the person's own from before the package: told apart, kept up to date, and removable.
    let mine = b.user("gnome-shell/extensions/luch@toxblh.github.io");
    write(&mine.join("metadata.json"), r#"{"version-name": "0.5.0"}"#);
    let s = b.status(Kind::Gnome);
    assert!(s.installed == Where::System && s.user_copy && s.update && s.version == "0.5.0");
    assert_eq!(update_installed(&b.env).len(), 1);
    remove(&b.env, Kind::Gnome).unwrap();
    assert!(!mine.exists() && system.exists());
    assert_eq!(b.status(Kind::Gnome).installed, Where::System);
}

#[test]
fn plasma_installs_with_its_own_tool_and_counts_as_on_in_a_panel_or_the_tray() {
    let mut b = Box_::new();
    b.env.desktop = "KDE".into();
    b.plasma();
    let s = b.status(Kind::Plasma);
    assert!(s.here && s.installed == Where::Nowhere);
    assert_eq!(install(&b.env, Kind::Plasma, true), Ok(Next::AddWidget));
    let copy = b.user("plasma/plasmoids/toxblh.luch.panel");
    assert!(copy.join("contents/ui/main.qml").exists());
    assert!(b.log("kpackage.log").contains("-t Plasma/Applet -i "));
    let s = b.status(Kind::Plasma);
    assert!(s.installed == Where::User && s.version == "1.2" && !s.update);
    assert_eq!(s.enabled, Some(false));

    // Known to the tray but switched off there.
    let layout = b
        .env
        .config_home
        .join("plasma-org.kde.plasma.desktop-appletsrc");
    write(
        &layout,
        "[Containments][8][General]\nknownItems=org.kde.plasma.battery,toxblh.luch.panel\nextraItems=org.kde.plasma.battery\n",
    );
    assert_eq!(b.status(Kind::Plasma).enabled, Some(false));
    assert!(!panel_has_luch(&b.env));
    write(
        &layout,
        "[Containments][8][General]\nextraItems=org.kde.plasma.battery,toxblh.luch.panel\n",
    );
    assert_eq!(b.status(Kind::Plasma).enabled, Some(true));
    assert!(panel_has_luch(&b.env));
    assert!(panel_has_luch_in(&b.env, &all(&b.env)));
    write(
        &layout,
        "[Containments][2][Applets][5]\nplugin=toxblh.luch.panel\n",
    );
    assert!(panel_has_luch(&b.env));
    // The same person in another session: Plasma's panel is not there.
    b.env.desktop = "GNOME".into();
    assert!(!panel_has_luch(&b.env));
    assert!(!panel_has_luch_in(&b.env, &all(&b.env)));
    b.env.desktop = "KDE".into();
    assert_eq!(install(&b.env, Kind::Plasma, true), Ok(Next::Nothing));

    let shipped = b.env.shipped.clone().unwrap();
    write(
        &shipped
            .join("plasma")
            .join(PLASMOID)
            .join("contents/ui/main.qml"),
        "// newer\n",
    );
    assert!(b.status(Kind::Plasma).update);
    install(&b.env, Kind::Plasma, true).unwrap();
    assert!(b.log("kpackage.log").contains("-t Plasma/Applet -u "));
    assert!(!b.status(Kind::Plasma).update);

    remove(&b.env, Kind::Plasma).unwrap();
    assert!(b.log("kpackage.log").contains("-r toxblh.luch.panel"));
    assert!(!copy.exists());
}

#[test]
fn plasma_without_its_tool_gets_the_same_files() {
    let b = Box_::new();
    b.program("plasmashell");
    install(&b.env, Kind::Plasma, true).unwrap();
    let copy = b.user("plasma/plasmoids/toxblh.luch.panel");
    assert!(same_tree(
        &b.env
            .shipped
            .as_ref()
            .unwrap()
            .join("plasma")
            .join(PLASMOID),
        &copy
    ));
    remove(&b.env, Kind::Plasma).unwrap();
    assert!(!copy.exists());
}

#[test]
fn phoshs_tile_comes_with_the_package_and_is_switched_on_in_its_settings() {
    let b = Box_::new();
    script(&b.root.join("usr/libexec/phosh"), "exit 0");
    b.gsettings();
    let s = b.status(Kind::Phosh);
    assert!(s.here && !s.can_install && s.installed == Where::Nowhere);
    assert_eq!(
        install(&b.env, Kind::Phosh, true),
        Err(Refused::Package("luch-phosh"))
    );

    // The package's plugin, under a library folder.
    write(
        &b.root
            .join("usr/lib/phosh/plugins/luch-quick-setting.plugin"),
        "[Plugin]\n",
    );
    // Phosh before 0.59: sm.puri.phosh.plugins.
    b.set_key(
        "sm.puri.phosh.plugins",
        "quick-settings",
        "['wifi-hotspot-quick-setting']",
    );
    let s = b.status(Kind::Phosh);
    assert_eq!((s.installed, s.enabled), (Where::System, Some(false)));
    assert_eq!(install(&b.env, Kind::Phosh, true), Ok(Next::Nothing));
    assert_eq!(
        b.get_key("sm.puri.phosh.plugins", "quick-settings"),
        "['wifi-hotspot-quick-setting', 'luch-quick-setting']"
    );
    assert_eq!(b.status(Kind::Phosh).enabled, Some(true));
    // Twice is once.
    assert!(enable_phosh(&b.env));
    assert_eq!(
        b.get_key("sm.puri.phosh.plugins", "quick-settings"),
        "['wifi-hotspot-quick-setting', 'luch-quick-setting']"
    );
    remove(&b.env, Kind::Phosh).unwrap();
    assert_eq!(
        b.get_key("sm.puri.phosh.plugins", "quick-settings"),
        "['wifi-hotspot-quick-setting']"
    );
    assert!(
        b.root.join("usr/lib/phosh/plugins").exists(),
        "the package's"
    );

    // Phosh 0.59 on: mobi.phosh.shell.plugins, first.
    b.set_key("mobi.phosh.shell.plugins", "quick-settings", "@as []");
    assert!(enable_phosh(&b.env));
    assert_eq!(
        b.get_key("mobi.phosh.shell.plugins", "quick-settings"),
        "['luch-quick-setting']"
    );
    assert_eq!(
        b.get_key("sm.puri.phosh.plugins", "quick-settings"),
        "['wifi-hotspot-quick-setting']"
    );
}

#[test]
fn phosh_without_its_setting_is_told_to_turn_the_tile_on() {
    let b = Box_::new();
    b.program("phosh");
    write(
        &b.root
            .join("usr/lib64/phosh/plugins/luch-quick-setting.plugin"),
        "[Plugin]\n",
    );
    let s = b.status(Kind::Phosh);
    assert!(s.here && s.installed == Where::System && s.enabled.is_none());
    assert_eq!(install(&b.env, Kind::Phosh, true), Ok(Next::TurnOnTile));
}

#[test]
fn gnome_files_needs_nautilus_python_for_the_menu() {
    let b = Box_::new();
    b.program("nautilus");
    assert_eq!(b.status(Kind::Nautilus).needs, "nautilus-python");
    write(
        &b.root
            .join("usr/lib64/nautilus/extensions-4/libnautilus-python.so"),
        "",
    );
    let s = b.status(Kind::Nautilus);
    assert!(s.here && s.needs.is_empty() && s.enabled.is_none());
    assert_eq!(
        install(&b.env, Kind::Nautilus, true),
        Ok(Next::RestartFiles)
    );
    let copy = b.user("nautilus-python/extensions/luch.py");
    assert_eq!(fs::read_to_string(&copy).unwrap(), "# the menu\n");
    assert_eq!(b.status(Kind::Nautilus).installed, Where::User);
    assert_eq!(install(&b.env, Kind::Nautilus, true), Ok(Next::Nothing));
    remove(&b.env, Kind::Nautilus).unwrap();
    assert!(!copy.exists());
}

#[test]
fn dolphins_menus_run_luchctl_by_its_full_path_for_plasma_6_and_5() {
    let mut b = Box_::new();
    b.program("dolphin");
    install(&b.env, Kind::Dolphin, true).unwrap();
    let bin = b.root.join("home/.local/bin").display().to_string();
    for dir in ["kio/servicemenus", "kservices5/ServiceMenus"] {
        let show = b.user(&format!("{dir}/luch-show.desktop"));
        let text = fs::read_to_string(&show).unwrap();
        assert!(
            text.contains(&format!("Exec={bin}/luchctl --pick cast %F\n")),
            "{text}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&show).unwrap().permissions().mode() & 0o777,
                0o755
            );
        }
        assert!(b.user(&format!("{dir}/luch-present.desktop")).exists());
    }
    let s = b.status(Kind::Dolphin);
    assert!(s.installed == Where::User && !s.update);
    // luchctl moved to the system's PATH (a package): the menus are out of date.
    b.env.bin = None;
    assert!(b.status(Kind::Dolphin).update);
    install(&b.env, Kind::Dolphin, true).unwrap();
    let text = fs::read_to_string(b.user("kio/servicemenus/luch-show.desktop")).unwrap();
    assert!(text.contains("\nExec=luchctl --pick cast %F\n"));
    remove(&b.env, Kind::Dolphin).unwrap();
    assert!(!b.user("kio/servicemenus/luch-show.desktop").exists());
    assert!(!b
        .user("kservices5/ServiceMenus/luch-present.desktop")
        .exists());

    // A system package's menus.
    write(
        &b.root.join("usr/share/kio/servicemenus/luch-show.desktop"),
        SHOW_MENU,
    );
    assert_eq!(b.status(Kind::Dolphin).installed, Where::System);
}

#[test]
fn without_shipped_copies_nothing_can_be_installed() {
    let mut b = Box_::new();
    b.env.shipped = None;
    b.program("nautilus");
    let s = b.status(Kind::Nautilus);
    assert!(!s.can_install && s.shipped.is_empty());
    assert_eq!(
        install(&b.env, Kind::Nautilus, true),
        Err(Refused::NotShipped)
    );
}

#[test]
fn the_shipped_copies_are_found_beside_the_programs_or_in_the_data_folders() {
    let b = Box_::new();
    let usr = b.root.join("usr");
    let shipped = usr.join("share/luch/integrations");
    let data_home = b.env.data_home.clone();
    assert_eq!(
        shipped_dir(None, Some(&usr.join("bin")), &data_home, &[]),
        Some(shipped.clone())
    );
    assert_eq!(
        shipped_dir(
            None,
            Some(&b.root.join("elsewhere/bin")),
            &data_home,
            &[usr.join("share")]
        ),
        Some(shipped.clone())
    );
    let mine = data_home.join("luch/integrations");
    fs::create_dir_all(&mine).unwrap();
    assert_eq!(
        shipped_dir(
            None,
            Some(&b.root.join("home/.cargo/bin")),
            &data_home,
            &[usr.join("share")]
        ),
        Some(mine)
    );
    assert_eq!(
        shipped_dir(
            Some(b.root.join("none")),
            Some(&usr.join("bin")),
            &data_home,
            &[]
        ),
        None
    );
}

#[test]
fn phosh_plugins_are_looked_for_under_debians_triplet_too() {
    let b = Box_::new();
    let lib = b.root.join("lib");
    fs::create_dir_all(lib.join("aarch64-linux-gnu")).unwrap();
    fs::create_dir_all(lib.join("python3")).unwrap();
    let dirs = lib_dirs(&lib);
    assert!(dirs.contains(&lib.join("aarch64-linux-gnu")) && dirs.contains(&lib));
    assert!(!dirs.contains(&lib.join("python3")));
}

#[test]
fn string_arrays_as_gsettings_says_them() {
    assert_eq!(parse_strv("@as []"), Some(vec![]));
    assert_eq!(parse_strv("[]\n"), Some(vec![]));
    assert_eq!(
        parse_strv("['a@b', \"it's\", 'x\\'y']"),
        Some(vec!["a@b".into(), "it's".into(), "x'y".into()])
    );
    assert_eq!(parse_strv("true"), None);
    assert_eq!(parse_strv("['open"), None);
    let items = vec!["a".to_string(), "it's".into()];
    assert_eq!(format_strv(&items), r"['a', 'it\'s']");
    assert_eq!(parse_strv(&format_strv(&items)), Some(items));
}

#[test]
fn info_of_every_gnome() {
    assert!(info_says_on("x\n  Enabled: Yes\n  State: ACTIVE\n"));
    assert!(info_says_on("x\n  State: ENABLED\n"));
    assert!(!info_says_on("x\n  Enabled: No\n  State: INACTIVE\n"));
    assert!(!info_says_on("x\n  State: ERROR\n"));
}

#[test]
fn kinds_by_their_names() {
    for k in KINDS {
        assert_eq!(Kind::parse(k.id()), Some(k));
    }
    assert_eq!(Kind::parse("kde"), None);
}

#[test]
fn gnome_is_asked_in_the_c_locale_whatever_the_persons_language() {
    let mut b = Box_::new();
    b.env.desktop = "GNOME".into();
    b.gnome();
    b.shell_knows("0.7.0");
    install(&b.env, Kind::Gnome, true).unwrap();
    // The fake speaks Russian unless LC_ALL=C and no LANGUAGE, as the tests' own process may not be in the C
    // locale: read in Russian it would say off.
    let s = b.status(Kind::Gnome);
    assert_eq!(s.enabled, Some(true));
    assert!(!s.relogin);
}

#[test]
fn a_system_copy_is_switched_on_not_copied() {
    let mut b = Box_::new();
    b.env.desktop = "GNOME".into();
    b.gnome();
    b.shell_knows("0.6.9");
    write(
        &b.root
            .join("usr/share/gnome-shell/extensions")
            .join(GNOME_UUID)
            .join("metadata.json"),
        r#"{"version-name": "0.6.9"}"#,
    );
    let s = b.status(Kind::Gnome);
    assert!(s.installed == Where::System && s.enabled == Some(false));
    assert_eq!(install(&b.env, Kind::Gnome, true), Ok(Next::Nothing));
    assert!(b.log("gnome.log").contains("enable luch@toxblh.github.io"));
    assert!(!b.user("gnome-shell/extensions").exists());
    assert_eq!(b.status(Kind::Gnome).enabled, Some(true));
    assert!(panel_has_luch(&b.env));
    // Budgie calls itself GNOME too, and has no GNOME Shell's panel.
    b.env.desktop = "Budgie:GNOME".into();
    assert!(!panel_has_luch(&b.env));
}

#[test]
fn copies_of_the_persons_own_and_links_are_not_updated_by_themselves() {
    let b = Box_::new();
    b.program("nautilus");
    b.program("plasmashell");
    let shipped = b.env.shipped.clone().unwrap();
    // A copy put there by hand, of the same version: the person's.
    let widget = b.user("plasma/plasmoids/toxblh.luch.panel");
    write(
        &widget.join("metadata.json"),
        r#"{"KPlugin": {"Version": "1.2"}}"#,
    );
    write(&b.user("nautilus-python/extensions/luch.py"), "# mine\n");
    assert!(b.status(Kind::Plasma).update && b.status(Kind::Nautilus).update);
    assert!(update_installed(&b.env).is_empty());
    // Installed by Luch: kept up to date from then on.
    install(&b.env, Kind::Nautilus, true).unwrap();
    write(&shipped.join("nautilus/luch.py"), "# newer\n");
    assert_eq!(
        update_installed(&b.env),
        [(Kind::Nautilus, Ok(Next::RestartFiles))]
    );
    remove(&b.env, Kind::Nautilus).unwrap();
    assert!(!marked(&b.env, Kind::Nautilus));
    // A developer's link to a checkout.
    #[cfg(unix)]
    {
        let gnome = b.user("gnome-shell/extensions");
        fs::create_dir_all(&gnome).unwrap();
        let checkout = b.root.join("checkout");
        write(
            &checkout.join("metadata.json"),
            r#"{"version-name": "0.1"}"#,
        );
        std::os::unix::fs::symlink(&checkout, gnome.join(GNOME_UUID)).unwrap();
        b.program("gnome-shell");
        assert!(b.status(Kind::Gnome).update);
        assert!(update_installed(&b.env).is_empty());
        assert!(checkout.join("metadata.json").exists());
    }
}

#[test]
fn a_copy_is_made_outside_the_folders_the_desktops_read() {
    let mut b = Box_::new();
    b.env.desktop = "GNOME".into();
    b.gnome();
    b.shell_knows("0.7.0");
    install(&b.env, Kind::Gnome, false).unwrap();
    let shipped = b.env.shipped.clone().unwrap();
    write(
        &shipped
            .join("gnome-shell")
            .join(GNOME_UUID)
            .join("extension.js"),
        "// newer\n",
    );
    install(&b.env, Kind::Gnome, false).unwrap();
    let names: Vec<String> = fs::read_dir(b.user("gnome-shell/extensions"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, [GNOME_UUID]);
    assert!(!b.user("luch/staging").exists());
}

#[test]
fn exec_lines_quote_a_path_as_the_desktop_entry_spec_says() {
    assert_eq!(
        exec_arg("/home/a/.local/bin/luchctl"),
        "/home/a/.local/bin/luchctl"
    );
    assert_eq!(
        exec_arg("/home/a b/bin/luchctl"),
        r#""/home/a b/bin/luchctl""#
    );
    assert_eq!(exec_arg(r#"/x/$y"z"#), r#""/x/\\$y\\"z""#);
    assert_eq!(exec_arg("/x/100%"), r#""/x/100%%""#);
    let text = with_luchctl(SHOW_MENU, Some(Path::new("/home/a b/bin")));
    assert!(
        text.contains("\nExec=\"/home/a b/bin/luchctl\" --pick cast %F\n"),
        "{text}"
    );
    assert!(cargo_target(Path::new("/src/luch/target/debug")));
    assert!(!cargo_target(Path::new("/home/a/.local/bin")));
}

#[test]
fn versions_compare_by_their_numbers() {
    assert!(newer("0.7.10", "0.7.9"));
    assert!(!newer("0.7.0", "0.7.0"));
    assert!(!newer("1.2", ""));
    assert!(!newer("0.6", "0.7.0"));
}

#[test]
fn gsettings_escapes_are_read_and_written() {
    assert_eq!(
        parse_strv(r"['a\nb', 'tab\there', 'é']"),
        Some(vec!["a\nb".into(), "tab\there".into(), "é".into()])
    );
    assert_eq!(parse_strv(r"['\q']"), None);
    assert_eq!(parse_strv(r"['\u00']"), None);
    let items = vec!["line\nbreak".to_string(), "back\\slash".into()];
    assert_eq!(parse_strv(&format_strv(&items)), Some(items));
}

#[test]
fn an_upgrade_from_the_package_that_carried_the_menus_installs_them_for_the_person_once() {
    let b = Box_::new();
    b.program("nautilus");
    b.program("dolphin");
    // Nothing was upgraded: nothing done.
    assert!(restore_menus(&b.env).is_empty());
    write(
        &b.env.system_state.join(MENUS_BEFORE_UPGRADE),
        "nautilus\ndolphin\ngnome-shell\n",
    );
    // luch-dolphin is installed beside the new luch: Dolphin's are there already.
    write(
        &b.root.join("usr/share/kio/servicemenus/luch-show.desktop"),
        SHOW_MENU,
    );
    assert_eq!(
        restore_menus(&b.env),
        [(Kind::Nautilus, Ok(Next::RestartFiles))]
    );
    assert!(b.user("nautilus-python/extensions/luch.py").exists());
    assert!(!b.user("kio/servicemenus/luch-show.desktop").exists());
    // Once: removed by the person, not brought back.
    remove(&b.env, Kind::Nautilus).unwrap();
    assert!(restore_menus(&b.env).is_empty());
    assert!(!b.user("nautilus-python/extensions/luch.py").exists());
}

#[test]
fn a_file_manager_installed_after_the_upgrade_gets_no_menu_by_itself_until_it_is_here() {
    let b = Box_::new();
    write(&b.env.system_state.join(MENUS_BEFORE_UPGRADE), "dolphin\n");
    assert!(restore_menus(&b.env).is_empty(), "no Dolphin here");
    b.program("dolphin");
    let done = restore_menus(&b.env);
    assert_eq!(done, [(Kind::Dolphin, Ok(Next::Nothing))]);
    assert!(b.user("kio/servicemenus/luch-show.desktop").exists());
    assert!(restore_menus(&b.env).is_empty());
}

/// A desktop's program that is being written at that moment (a package manager updating it; in these tests, another
/// thread's fork holding a fake script still open for writing) cannot be started for a moment ("Text file busy"):
/// it is tried again, not taken for a program that is not there (which made Plasma's widget be copied by hand).
#[cfg(target_os = "linux")]
#[test]
fn a_program_busy_being_written_is_tried_again() {
    let b = Box_::new();
    let tool = b.root.join("bin/busy-tool");
    script(&tool, "exit 0");
    let open = fs::OpenOptions::new().write(true).open(&tool).unwrap();
    let held = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        drop(open);
    });
    assert!(b.env.ran("busy-tool", &[]));
    held.join().unwrap();
}
