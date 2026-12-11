//! The tray icon (StatusNotifierItem): there all the time unless the person turned it off ([`Choice`]; on "auto" it is
//! off where GNOME's extension or Plasma's widget already puts Luch in the panel, and on GNOME Shell, which has no
//! tray). Its menu names what is shown, whoever started it, with a way to stop it, lists the TVs this screen can go to
//! and, where Luch's window is installed, opens it and its settings; it switches the start at login and quits Luch.
//! Nothing of luchd's state is kept here: [`run`] asks what is shown whenever [`changed`] says something may have
//! changed, and hands back what the person asked for.

use std::{
    future::Future,
    sync::atomic::{AtomicBool, Ordering},
};

use ksni::{
    menu::{CheckmarkItem, StandardItem},
    MenuItem, ToolTip, TrayMethods,
};
use tokio::sync::{mpsc, Notify};

/// One show: a receiver, or the receivers of a group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Show {
    /// Whom to stop; any member stands for a group.
    pub id: String,
    pub name: String,
    /// This computer's screen or sound (`StopMirror`), else a file the receiver holds (`StopCast`).
    pub screen: bool,
    /// The TV's volume and battery as the menus say them (`🔊 35% · 🔋 80%`), empty when it told none.
    pub levels: String,
}

/// A TV this computer's screen can be shown on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tv {
    pub id: String,
    pub name: String,
}

/// What the person asked the icon for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
    Stop(Show),
    /// Show this computer's screen on this TV.
    Mirror(String),
    /// Open Luch's window; with the tray's token for it to come to the front, where the tray gave one.
    Open(Option<String>),
    /// The same, with the window's settings open.
    Settings(Option<String>),
    /// Start Luch at login, or not.
    Autostart(bool),
    /// End all of Luch: the shows, the window, luchd.
    Quit,
    /// Give the fast mode its permission again after an update: polkit asks for the password.
    AllowFast,
}

static CHANGED: Notify = Notify::const_new();
/// Whether the icon is shown at all ([`shown_by`]).
static SHOWN: AtomicBool = AtomicBool::new(false);
/// Whether an update left the fast mode waiting for the password ([`fast_asked`]).
static FAST: AtomicBool = AtomicBool::new(false);
/// Set by [`quit`]: the icon does not come back.
static GONE: AtomicBool = AtomicBool::new(false);

/// What is shown, or the TVs, may have changed.
pub fn changed() {
    CHANGED.notify_one();
}

/// Whether the menu offers to allow the fast mode again (root's luch-kms waits for the password after an update).
pub fn fast_asked(on: bool) {
    if FAST.swap(on, Ordering::SeqCst) != on {
        changed();
    }
}

/// Shows or hides the icon.
pub fn show(on: bool) {
    SHOWN.store(on && !GONE.load(Ordering::SeqCst), Ordering::SeqCst);
    changed();
}

/// Takes the icon away for good: luchd is being quit.
pub fn quit() {
    GONE.store(true, Ordering::SeqCst);
    show(false);
}

/// Whether the icon is shown now.
pub fn is_shown() -> bool {
    SHOWN.load(Ordering::SeqCst)
}

/// The person's choice of the icon (`TrayIcon`, kept in ~/.config/luch/tray).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// As fits the desktop ([`shown_by`]).
    Auto,
    On,
    Off,
}

impl Choice {
    pub fn parse(s: &str) -> Option<Choice> {
        match s.trim() {
            "auto" => Some(Choice::Auto),
            "on" => Some(Choice::On),
            "off" => Some(Choice::Off),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Choice::Auto => "auto",
            Choice::On => "on",
            Choice::Off => "off",
        }
    }
}

/// Whether the icon is shown: as the person chose; on "auto" where the desktop has a tray ([`wanted`]) and Luch's own
/// menu is not in its panel already (`panel_has_luch`: GNOME's extension or Plasma's widget on). Never in a Flatpak,
/// which may not own the item's bus name and comes with a widget of its own. Turned on by hand on GNOME Shell, it
/// shows where an extension gives the shell a tray (AppIndicator, as Ubuntu has).
pub fn shown_by(choice: Choice, desktop: &str, flatpak: bool, panel_has_luch: bool) -> bool {
    match choice {
        _ if flatpak => false,
        Choice::On => true,
        Choice::Off => false,
        Choice::Auto => wanted(desktop, false) && !panel_has_luch,
    }
}

/// Whether an icon belongs here by itself. GNOME Shell has no tray of its own, and Luch's extension for its top bar;
/// a Flatpak may not own the item's bus name, and comes with a widget of its own.
pub fn wanted(desktop: &str, flatpak: bool) -> bool {
    let named: Vec<String> = desktop.split(':').map(str::to_ascii_lowercase).collect();
    // Budgie and GNOME Flashback call themselves GNOME too, but have a tray and no GNOME Shell.
    let shell = named.iter().any(|d| d == "gnome")
        && !named
            .iter()
            .any(|d| d == "budgie" || d.starts_with("gnome-flashback"));
    !flatpak && !shell
}

/// The menu's words, in the desktop's language.
struct Words {
    showing_on: &'static str,
    stop: &'static str,
    stop_on: &'static str,
    stop_all: &'static str,
    open: &'static str,
    show_here: &'static str,
    no_tvs: &'static str,
    settings: &'static str,
    autostart: &'static str,
    quit: &'static str,
    allow_fast: &'static str,
}

fn words(locale: &str) -> Words {
    if locale.starts_with("uk") {
        Words {
            showing_on: "Показ на {}",
            stop: "Зупинити показ",
            stop_on: "Зупинити показ на {}",
            stop_all: "Зупинити все",
            open: "Відкрити Luch",
            show_here: "Показати екран на",
            no_tvs: "Телевізорів поки не знайдено",
            settings: "Налаштування",
            autostart: "Запускати при вході в систему",
            quit: "Вимкнути Luch",
            allow_fast: "Знову дозволити швидкий режим (запитає пароль)",
        }
    } else if locale.starts_with("ru") {
        Words {
            showing_on: "Идёт показ на {}",
            stop: "Остановить показ",
            stop_on: "Остановить показ на {}",
            stop_all: "Остановить всё",
            open: "Открыть Luch",
            show_here: "Показать экран на",
            no_tvs: "Телевизоры пока не найдены",
            settings: "Настройки",
            autostart: "Запускать при входе в систему",
            quit: "Выйти из Luch",
            allow_fast: "Разрешить быстрый режим снова (спросит пароль)",
        }
    } else {
        Words {
            showing_on: "Showing on {}",
            stop: "Stop showing",
            stop_on: "Stop showing on {}",
            stop_all: "Stop all",
            open: "Open Luch",
            show_here: "Show this screen on",
            no_tvs: "No TVs found yet",
            settings: "Settings",
            autostart: "Start at login",
            quit: "Quit Luch",
            allow_fast: "Allow the fast mode again (asks for the password)",
        }
    }
}

struct Tray {
    shows: Vec<Show>,
    /// The TVs this screen can go to.
    tvs: Vec<Tv>,
    words: Words,
    /// Whether there is a window to open.
    window: bool,
    /// Whether Luch starts at login; None where that cannot be switched here.
    autostart: Option<bool>,
    /// Whether the fast mode waits for the password after an update.
    fast: bool,
    asked: mpsc::UnboundedSender<Asked>,
    /// Where Luch's tray mark was written ([`write_marks`]), None where it could not be: the app's icon then.
    marks: Option<std::path::PathBuf>,
}

/// Luch's tray mark while something is shown (luch-linux assets/transports `tray-showing`, the Mac's menu-bar mark
/// with the live dot; copied by icons.copies).
const SHOWING: &str = include_str!("../icons/tray-showing-symbolic.svg");
const SHOWING_NAME: &str = "luch-tray-showing-symbolic";
/// The mark at rest, nothing shown (`tray-idle`, as GNOME's toggle and Phosh's tile wear it).
const IDLE: &str = include_str!("../icons/tray-idle-symbolic.svg");
const IDLE_NAME: &str = "luch-tray-idle-symbolic";
/// Both marks, by the names the item gives.
const MARKS: [(&str, &str); 2] = [(SHOWING_NAME, SHOWING), (IDLE_NAME, IDLE)];

/// The mark as written for the host: GTK recolours a `-symbolic` icon itself; Plasma takes the text colour of its
/// theme where the drawing asks for it (the `ColorScheme-Text` class and its style sheet), and a host that does neither
/// draws the ink of the copy.
fn host_svg(mark: &str) -> String {
    // Qt reads the style sheet as it goes: it comes first, the class is on a group after it, not on the root.
    mark.replacen(
            r##" fill="#222222">"##,
            r##"><style id="current-color-scheme" type="text/css">.ColorScheme-Text { color:#222222; }</style><g class="ColorScheme-Text" fill="currentColor">"##,
            1,
        )
        .replacen("</svg>", "</g></svg>", 1)
}

/// Writes the mark into `dir` for the tray host to find by name: flat, and as an icon theme (hicolor) for hosts that
/// read the path as a theme. None when it cannot be written.
fn write_marks(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    for at in [dir.to_path_buf(), dir.join("hicolor/scalable/status")] {
        std::fs::create_dir_all(&at).ok()?;
        for (name, mark) in MARKS {
            std::fs::write(at.join(format!("{name}.svg")), host_svg(mark)).ok()?;
        }
    }
    Some(dir.to_path_buf())
}

/// The folder for the mark: the session's runtime folder, else none.
fn marks_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(|d| std::path::PathBuf::from(d).join("luch/tray-icons"))
}

impl Tray {
    fn headline(&self) -> String {
        if self.shows.is_empty() {
            return String::new();
        }
        let names: Vec<&str> = self.shows.iter().map(|s| s.name.as_str()).collect();
        self.words.showing_on.replace("{}", &names.join(", "))
    }

    /// A menu item that stops `shows`.
    fn stops(label: String, shows: Vec<Show>) -> MenuItem<Tray> {
        StandardItem {
            // In a menu label a single underscore marks the next letter as the access key and is not shown.
            label: label.replace('_', "__"),
            activate: Box::new(move |tray: &mut Tray| {
                for show in &shows {
                    // The receiving end lives as long as luchd.
                    let _ = tray.asked.send(Asked::Stop(show.clone()));
                }
            }),
            ..Default::default()
        }
        .into()
    }

    /// The TVs this screen can be shown on, but for those that show something of this computer already.
    fn tv_items(&self) -> Vec<MenuItem<Self>> {
        let busy = |tv: &Tv| self.shows.iter().any(|s| s.id == tv.id);
        let free: Vec<&Tv> = self.tvs.iter().filter(|tv| !busy(tv)).collect();
        if free.is_empty() {
            return if self.shows.is_empty() {
                vec![Tray::note(self.words.no_tvs)]
            } else {
                Vec::new()
            };
        }
        let mut items = vec![Tray::note(self.words.show_here)];
        items.extend(free.into_iter().map(|tv| {
            let id = tv.id.clone();
            StandardItem {
                label: tv.name.replace('_', "__"),
                activate: Box::new(move |tray: &mut Tray| {
                    let _ = tray.asked.send(Asked::Mirror(id.clone()));
                }),
                ..Default::default()
            }
            .into()
        }));
        items
    }

    fn open(&self) {
        if self.window {
            let token = ksni::current_xdg_activation_token();
            let _ = self.asked.send(Asked::Open(token));
        }
    }

    /// An item of Luch's own: `activate` says what it asks for.
    fn item(label: &str, activate: fn(&mut Tray)) -> MenuItem<Tray> {
        StandardItem {
            label: label.into(),
            activate: Box::new(activate),
            ..Default::default()
        }
        .into()
    }

    /// Luch itself, under what it does: its window, the start at login, and the way out.
    fn own_items(&self) -> Vec<MenuItem<Self>> {
        let mut items = Vec::new();
        if self.fast {
            items.push(Tray::item(self.words.allow_fast, |tray| {
                let _ = tray.asked.send(Asked::AllowFast);
            }));
            items.push(MenuItem::Separator);
        }
        if self.window {
            items.push(Tray::item(self.words.open, |tray| tray.open()));
            items.push(Tray::item(self.words.settings, |tray| {
                let token = ksni::current_xdg_activation_token();
                let _ = tray.asked.send(Asked::Settings(token));
            }));
            items.push(MenuItem::Separator);
        }
        if let Some(on) = self.autostart {
            let autostart = CheckmarkItem {
                label: self.words.autostart.into(),
                checked: on,
                activate: Box::new(move |tray: &mut Tray| {
                    let _ = tray.asked.send(Asked::Autostart(!on));
                }),
                ..Default::default()
            };
            items.push(autostart.into());
        }
        items.push(Tray::item(self.words.quit, |tray| {
            let _ = tray.asked.send(Asked::Quit);
        }));
        items
    }

    /// A line that only tells something.
    fn note(label: &str) -> MenuItem<Tray> {
        StandardItem {
            label: label.replace('_', "__"),
            enabled: false,
            ..Default::default()
        }
        .into()
    }

    /// The items for what is shown: one show named with its levels and its Stop, or the levels of each, a Stop each
    /// and one for all.
    fn show_items(&self) -> Vec<MenuItem<Self>> {
        if self.shows.is_empty() {
            return Vec::new();
        }
        if let [only] = self.shows.as_slice() {
            let mut items = vec![Tray::note(&self.headline())];
            if !only.levels.is_empty() {
                items.push(Tray::note(&only.levels));
            }
            items.push(Tray::stops(self.words.stop.into(), vec![only.clone()]));
            return items;
        }
        let mut items: Vec<MenuItem<Self>> = self
            .shows
            .iter()
            .filter(|s| !s.levels.is_empty())
            .map(|s| Tray::note(&format!("{}: {}", s.name, s.levels)))
            .collect();
        if !items.is_empty() {
            items.push(MenuItem::Separator);
        }
        items.extend(self.shows.iter().map(|s| {
            let label = self.words.stop_on.replace("{}", &s.name);
            Tray::stops(label, vec![s.clone()])
        }));
        items.push(MenuItem::Separator);
        items.push(Tray::stops(self.words.stop_all.into(), self.shows.clone()));
        items
    }
}

impl ksni::Tray for Tray {
    /// A click on the icon opens the window, as other icons do; the menu is on the other button.
    fn activate(&mut self, _x: i32, _y: i32) {
        self.open();
    }

    fn id(&self) -> String {
        "luch".into()
    }

    fn title(&self) -> String {
        "Luch".into()
    }

    // Luch's tray mark, as every platform's tray has it; the app's icon (as install.sh and the packages install it)
    // where the mark could not be written.
    fn icon_name(&self) -> String {
        if self.marks.is_none() {
            "luch".into()
        } else if self.shows.is_empty() {
            IDLE_NAME.into()
        } else {
            SHOWING_NAME.into()
        }
    }

    fn icon_theme_path(&self) -> String {
        self.marks
            .as_ref()
            .map(|d| d.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "Luch".into(),
            // The description may hold markup, and receivers name themselves.
            description: self
                .headline()
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;"),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items = self.show_items();
        let tvs = self.tv_items();
        if !items.is_empty() && !tvs.is_empty() {
            items.push(MenuItem::Separator);
        }
        items.extend(tvs);
        if !items.is_empty() {
            items.push(MenuItem::Separator);
        }
        items.extend(self.own_items());
        items
    }
}

/// Keeps the icon while [`show`] says so, for as long as luchd runs. Without a tray (none at all, or a panel that
/// starts after luchd) nothing happens until one appears.
pub async fn run<F, Fut, T, TFut, W, WFut, A, AFut>(
    shown: F,
    tvs: T,
    window: W,
    autostart: A,
    asked: mpsc::UnboundedSender<Asked>,
    locale: String,
) where
    F: Fn() -> Fut,
    Fut: Future<Output = Vec<Show>>,
    T: Fn() -> TFut,
    TFut: Future<Output = Vec<Tv>>,
    W: Fn() -> WFut,
    WFut: Future<Output = bool>,
    A: Fn() -> AFut,
    AFut: Future<Output = Option<bool>>,
{
    let mut icon: Option<ksni::Handle<Tray>> = None;
    loop {
        CHANGED.notified().await;
        if !SHOWN.load(Ordering::SeqCst) {
            if let Some(handle) = icon.take() {
                handle.shutdown().await;
            }
            continue;
        }
        let shows = shown().await;
        let list = tvs().await;
        // Luch's window may have been installed or removed since the icon came.
        let has_window = window().await;
        let at_login = autostart().await;
        let fast = FAST.load(Ordering::SeqCst);
        if let Some(handle) = icon.as_ref().filter(|h| !h.is_closed()) {
            handle
                .update(|tray| {
                    tray.shows = shows;
                    tray.tvs = list;
                    tray.window = has_window;
                    tray.autostart = at_login;
                    tray.fast = fast;
                })
                .await;
        } else {
            let tray = Tray {
                shows,
                tvs: list,
                words: words(&locale),
                window: has_window,
                autostart: at_login,
                fast,
                asked: asked.clone(),
                marks: marks_dir().and_then(|d| write_marks(&d)),
            };
            match tray.assume_sni_available(true).spawn().await {
                Ok(handle) => icon = Some(handle),
                Err(e) => eprintln!("[luchd] no tray icon: {e}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex},
        time::Duration,
    };

    use zbus::zvariant::{OwnedValue, Structure, Value};

    use super::*;

    fn show(id: &str, name: &str) -> Show {
        Show {
            id: id.into(),
            name: name.into(),
            screen: true,
            levels: String::new(),
        }
    }

    fn tray(locale: &str, shows: Vec<Show>) -> (Tray, mpsc::UnboundedReceiver<Asked>) {
        let (asked, asks) = mpsc::unbounded_channel();
        let tray = Tray {
            shows,
            tvs: Vec::new(),
            words: words(locale),
            window: false,
            autostart: None,
            fast: false,
            asked,
            marks: None,
        };
        (tray, asks)
    }

    fn tray_with(name: &str) -> (Tray, mpsc::UnboundedReceiver<Asked>) {
        tray("en", vec![show("a", name)])
    }

    /// The menu as text: a disabled line in brackets, a separator as "-", a check box with its state.
    fn lines(tray: &Tray) -> Vec<String> {
        ksni::Tray::menu(tray)
            .into_iter()
            .map(|item| match item {
                MenuItem::Standard(i) if !i.enabled => format!("[{}]", i.label),
                MenuItem::Standard(i) => i.label,
                MenuItem::Separator => "-".into(),
                MenuItem::Checkmark(i) => {
                    format!("{} {}", if i.checked { "[x]" } else { "[ ]" }, i.label)
                }
                _ => "?".into(),
            })
            .collect()
    }

    fn click(tray: &mut Tray, line: usize) {
        match ksni::Tray::menu(tray).swap_remove(line) {
            MenuItem::Standard(item) => (item.activate)(tray),
            MenuItem::Checkmark(item) => (item.activate)(tray),
            _ => panic!("nothing to click in line {line}"),
        }
    }

    #[test]
    fn one_show_is_named_and_stopped_in_the_desktops_language() {
        for (locale, headline, stop) in [
            ("en_GB.UTF-8", "[Showing on TV]", "Stop showing"),
            ("uk_UA.UTF-8", "[Показ на TV]", "Зупинити показ"),
            ("ru_RU.UTF-8", "[Идёт показ на TV]", "Остановить показ"),
            ("", "[Showing on TV]", "Stop showing"),
        ] {
            let (mut tray, mut stops) = tray(locale, vec![show("a", "TV")]);
            assert_eq!(lines(&tray)[..3], [headline, stop, "-"], "{locale}");
            click(&mut tray, 1);
            assert_eq!(stops.try_recv(), Ok(Asked::Stop(show("a", "TV"))));
        }
    }

    #[test]
    fn several_shows_stop_one_by_one_or_all_at_once() {
        let (a, b) = (show("a", "Hall"), show("b", "Bedroom"));
        let (mut tray, mut stops) = tray("en", vec![a.clone(), b.clone()]);
        assert_eq!(
            lines(&tray),
            [
                "Stop showing on Hall",
                "Stop showing on Bedroom",
                "-",
                "Stop all",
                "-",
                "Quit Luch"
            ]
        );
        click(&mut tray, 1);
        assert_eq!(stops.try_recv(), Ok(Asked::Stop(b.clone())));
        assert!(stops.try_recv().is_err());
        click(&mut tray, 3);
        assert_eq!(stops.try_recv(), Ok(Asked::Stop(a)));
        assert_eq!(stops.try_recv(), Ok(Asked::Stop(b)));
    }

    #[test]
    fn the_tvs_levels_stand_under_its_name() {
        let mut one = show("a", "TV");
        one.levels = "🔊 35% · 🔋 80%".into();
        let (single, _stops) = tray("en", vec![one.clone()]);
        assert_eq!(
            lines(&single)[..3],
            ["[Showing on TV]", "[🔊 35% · 🔋 80%]", "Stop showing"]
        );
        // Several shows: each TV that told its levels gets a line of its own, before the stops.
        let (several, _stops) = tray("en", vec![one, show("b", "Bedroom")]);
        assert_eq!(
            lines(&several),
            [
                "[TV: 🔊 35% · 🔋 80%]",
                "-",
                "Stop showing on TV",
                "Stop showing on Bedroom",
                "-",
                "Stop all",
                "-",
                "Quit Luch"
            ]
        );
    }

    /// After an update the fast mode waits for the password: the tray offers it, in the desktop's language, first
    /// among Luch's own items; a click asks luchd, which asks polkit.
    #[test]
    fn the_fast_mode_is_allowed_again_from_the_tray() {
        for (locale, label) in [
            (
                "en_GB.UTF-8",
                "Allow the fast mode again (asks for the password)",
            ),
            (
                "ru_RU.UTF-8",
                "Разрешить быстрый режим снова (спросит пароль)",
            ),
            (
                "uk_UA.UTF-8",
                "Знову дозволити швидкий режим (запитає пароль)",
            ),
        ] {
            let (mut tray, mut asks) = tray(locale, Vec::new());
            assert!(!lines(&tray).iter().any(|l| l == label), "{locale}");
            tray.fast = true;
            let menu = lines(&tray);
            let at = menu.iter().position(|l| l == label).expect(locale);
            assert_eq!(menu[at + 1], "-");
            click(&mut tray, at);
            assert_eq!(asks.try_recv(), Ok(Asked::AllowFast));
        }
    }

    #[test]
    fn an_installed_window_opens_by_a_click_and_from_the_menu() {
        let (mut tray, mut asks) = tray("uk", vec![show("a", "TV")]);
        ksni::Tray::activate(&mut tray, 0, 0);
        assert!(asks.try_recv().is_err(), "no window: nothing to open");

        tray.window = true;
        assert_eq!(
            lines(&tray),
            [
                "[Показ на TV]",
                "Зупинити показ",
                "-",
                "Відкрити Luch",
                "Налаштування",
                "-",
                "Вимкнути Luch"
            ]
        );
        ksni::Tray::activate(&mut tray, 0, 0);
        click(&mut tray, 3);
        assert_eq!(asks.try_recv(), Ok(Asked::Open(None)));
        assert_eq!(asks.try_recv(), Ok(Asked::Open(None)));
    }

    #[test]
    fn an_underscore_in_a_name_is_not_taken_for_an_access_key() {
        let (tray, _stops) = tray("en", vec![show("a", "my_tv")]);
        assert_eq!(lines(&tray)[0], "[Showing on my__tv]");
        assert_eq!(ksni::Tray::tool_tip(&tray).description, "Showing on my_tv");
        let (tray, _asked) = tray_with("<b>&</b>");
        let told = ksni::Tray::tool_tip(&tray).description;
        assert_eq!(told, "Showing on &lt;b&gt;&amp;&lt;/b&gt;");
    }

    /// A tray that only notes who registers with it.
    struct Watcher(mpsc::UnboundedSender<String>);

    #[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
    impl Watcher {
        async fn register_status_notifier_item(&self, service: String) {
            let _ = self.0.send(service);
        }
        #[zbus(property)]
        async fn is_status_notifier_host_registered(&self) -> bool {
            true
        }
        #[zbus(property)]
        async fn protocol_version(&self) -> i32 {
            0
        }
    }

    async fn soon<T>(what: &str, f: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(5), f)
            .await
            .unwrap_or_else(|_| panic!("no {what}"))
    }

    /// The icon as a panel meets it: it registers when shown, its menu stops the show, and it leaves when switched off.
    /// Runs on the private bus of `dbus-run-session -- cargo test`; skipped where a real tray owns the name.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_tray_gets_the_icon_while_something_is_shown() {
        let (registered, mut items) = mpsc::unbounded_channel();
        let Ok(builder) = zbus::connection::Builder::session() else {
            return eprintln!("no session bus: skipped");
        };
        let panel = builder
            .name("org.kde.StatusNotifierWatcher")
            .unwrap()
            .allow_name_replacements(false)
            .replace_existing_names(false)
            .serve_at("/StatusNotifierWatcher", Watcher(registered))
            .unwrap()
            .build()
            .await;
        let panel = match panel {
            Ok(c) => c,
            Err(zbus::Error::NameTaken) => return eprintln!("a tray owns the name: skipped"),
            Err(e) => return eprintln!("no session bus ({e}): skipped"),
        };

        let shows = Arc::new(Mutex::new(vec![show("a", "TV")]));
        let (stop, mut stops) = mpsc::unbounded_channel();
        let read = shows.clone();
        let icon = tokio::spawn(run(
            move || std::future::ready(read.lock().unwrap().clone()),
            || {
                std::future::ready(vec![Tv {
                    id: "b".into(),
                    name: "Bedroom".into(),
                }])
            },
            || std::future::ready(false),
            || std::future::ready(None),
            stop,
            "en".into(),
        ));
        super::show(true);
        let item = soon("registration", items.recv()).await.unwrap();

        let menu = zbus::Proxy::new(&panel, item.as_str(), "/MenuBar", "com.canonical.dbusmenu")
            .await
            .unwrap();
        let reply = soon(
            "menu",
            menu.call_method("GetLayout", &(0i32, -1i32, Vec::<&str>::new())),
        )
        .await
        .unwrap();
        type Node = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);
        let (_, (_, _, children)): (u32, Node) = reply.body().deserialize().unwrap();
        let stop_item = children
            .into_iter()
            .filter_map(|child| Structure::try_from(child).ok())
            .filter_map(|child| <(i32, HashMap<String, Value>, Vec<Value>)>::try_from(child).ok())
            .find(|(_, props, _)| {
                props
                    .get("label")
                    .is_some_and(|l| *l == Value::from("Stop showing"))
            })
            .expect("a Stop item")
            .0;
        menu.call_method("Event", &(stop_item, "clicked", Value::from(0i32), 0u32))
            .await
            .unwrap();
        let asked = soon("stop", stops.recv()).await;
        assert_eq!(asked, Some(Asked::Stop(show("a", "TV"))));

        // Nothing shown: the icon stays, with the TVs; switched off, it leaves.
        shows.lock().unwrap().clear();
        changed();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let bus = zbus::fdo::DBusProxy::new(&panel).await.unwrap();
        let name = zbus::names::BusName::try_from(item.as_str()).unwrap();
        assert!(bus.name_has_owner(name.clone()).await.unwrap());
        super::show(false);
        let name = zbus::names::BusName::try_from(item.as_str()).unwrap();
        soon("goodbye", async {
            while bus.name_has_owner(name.clone()).await.unwrap() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        icon.abort();
    }

    fn tv(id: &str, name: &str) -> Tv {
        Tv {
            id: id.into(),
            name: name.into(),
        }
    }

    #[test]
    fn with_nothing_shown_the_menu_lists_the_tvs_and_opens_the_window() {
        let (mut tray, mut asks) = tray("en", Vec::new());
        assert_eq!(lines(&tray), ["[No TVs found yet]", "-", "Quit Luch"]);
        assert_eq!(ksni::Tray::tool_tip(&tray).description, "");
        tray.tvs = vec![tv("a", "Hall"), tv("b", "my_tv")];
        tray.window = true;
        assert_eq!(
            lines(&tray),
            [
                "[Show this screen on]",
                "Hall",
                "my__tv",
                "-",
                "Open Luch",
                "Settings",
                "-",
                "Quit Luch"
            ]
        );
        click(&mut tray, 2);
        assert_eq!(asks.try_recv(), Ok(Asked::Mirror("b".into())));
        click(&mut tray, 4);
        assert_eq!(asks.try_recv(), Ok(Asked::Open(None)));
        click(&mut tray, 5);
        assert_eq!(asks.try_recv(), Ok(Asked::Settings(None)));
        click(&mut tray, 7);
        assert_eq!(asks.try_recv(), Ok(Asked::Quit));
    }

    #[test]
    fn the_start_at_login_is_a_check_box_where_it_can_be_switched() {
        let (mut tray, mut asks) = tray("uk", Vec::new());
        for (on, line) in [
            (true, "[x] Запускати при вході в систему"),
            (false, "[ ] Запускати при вході в систему"),
        ] {
            tray.autostart = Some(on);
            assert_eq!(lines(&tray)[2..], [line, "Вимкнути Luch"]);
            click(&mut tray, 2);
            assert_eq!(asks.try_recv(), Ok(Asked::Autostart(!on)));
        }
    }

    #[test]
    fn a_tv_that_shows_is_stopped_not_offered() {
        let (mut tray, _asks) = tray("ru", vec![show("a", "Зал")]);
        tray.tvs = vec![tv("a", "Зал"), tv("b", "Спальня")];
        assert_eq!(
            lines(&tray),
            [
                "[Идёт показ на Зал]",
                "Остановить показ",
                "-",
                "[Показать экран на]",
                "Спальня",
                "-",
                "Выйти из Luch"
            ]
        );
        tray.tvs.pop();
        assert_eq!(
            lines(&tray),
            [
                "[Идёт показ на Зал]",
                "Остановить показ",
                "-",
                "Выйти из Luch"
            ]
        );
    }

    #[test]
    fn the_icon_is_there_as_chosen_and_on_auto_where_no_panel_has_luch() {
        use Choice::*;
        assert!(shown_by(Auto, "KDE", false, false));
        assert!(!shown_by(Auto, "KDE", false, true), "Plasma's widget is on");
        assert!(
            !shown_by(Auto, "GNOME", false, false),
            "GNOME Shell has no tray"
        );
        assert!(shown_by(Auto, "XFCE", false, false));
        assert!(shown_by(On, "KDE", false, true));
        assert!(shown_by(On, "ubuntu:GNOME", false, true), "AppIndicator");
        assert!(!shown_by(Off, "KDE", false, false));
        assert!(!shown_by(On, "KDE", true, false), "never in a Flatpak");
        for c in [Auto, On, Off] {
            assert_eq!(Choice::parse(c.as_str()), Some(c));
        }
        assert_eq!(Choice::parse("yes"), None);
    }

    #[test]
    fn gnome_and_flatpak_go_without() {
        assert!(wanted("KDE", false));
        assert!(wanted("", false));
        assert!(wanted("Budgie:GNOME", false));
        assert!(wanted("GNOME-Flashback:GNOME", false));
        assert!(!wanted("GNOME", false));
        assert!(!wanted("ubuntu:GNOME", false));
        assert!(!wanted("KDE", true));
    }

    #[test]
    fn the_mark_is_luchs_tray_mark_while_showing_written_where_the_host_finds_it() {
        let dir = std::env::temp_dir().join(format!("luch-tray-{}", std::process::id()));
        let (mut tray, _) = tray_with("TV");
        tray.marks = write_marks(&dir);
        assert_eq!(ksni::Tray::icon_name(&tray), "luch-tray-showing-symbolic");
        assert_eq!(ksni::Tray::icon_theme_path(&tray), dir.to_string_lossy());
        // Flat for hosts that read the path as a folder of icons, and as a theme for those that read it as one.
        for at in ["", "hicolor/scalable/status/"] {
            for (name, mark) in MARKS {
                let svg = std::fs::read_to_string(dir.join(format!("{at}{name}.svg"))).unwrap();
                assert_eq!(svg, host_svg(mark));
            }
        }
        // Nothing shown: the mark at rest.
        tray.shows.clear();
        assert_eq!(ksni::Tray::icon_name(&tray), "luch-tray-idle-symbolic");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_written_mark_takes_the_panels_text_colour_and_keeps_the_drawing() {
        for (_, mark) in MARKS {
            a_mark_takes_the_panels_text_colour(mark);
        }
    }

    fn a_mark_takes_the_panels_text_colour(mark: &str) {
        let svg = host_svg(mark);
        assert!(
            svg.contains(r#"class="ColorScheme-Text""#) && svg.contains("current-color-scheme")
        );
        assert!(svg.contains(r#"fill="currentColor""#) && !svg.contains("#222222\">"));
        // Qt's SVG reader takes a class's colour only from a style sheet it has already read: the sheet comes before
        // the element that wears the class, and the root keeps no class of its own.
        let style = svg.find("<style").unwrap();
        let class = svg.find(r#"class="ColorScheme-Text""#).unwrap();
        let root_end = svg
            .find("<svg")
            .map(|i| i + svg[i..].find('>').unwrap())
            .unwrap();
        assert!(style < class && class > root_end);
        assert!(svg.trim_end().ends_with("</g></svg>"));
        let paths = |s: &str| s.matches("<path ").count();
        assert_eq!(paths(&svg), paths(mark));
        assert!(paths(mark) > 10);
    }

    #[test]
    fn without_a_place_for_the_mark_it_is_luchs_icon() {
        let (tray, _) = tray_with("TV");
        assert_eq!(ksni::Tray::icon_name(&tray), "luch");
        assert_eq!(ksni::Tray::icon_theme_path(&tray), "");
    }
}
