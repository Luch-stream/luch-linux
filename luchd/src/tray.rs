//! The tray icon (StatusNotifierItem): there while something is shown for someone, whoever started it, with a way to
//! stop it. Nothing of luchd's state is kept here: [`run`] asks what is shown whenever [`changed`] says something may
//! have changed, and hands back the shows the person wants stopped.

use std::future::Future;

use ksni::{menu::StandardItem, MenuItem, ToolTip, TrayMethods};
use tokio::sync::{mpsc, Notify};

/// One show: a receiver, or the receivers of a group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Show {
    /// Whom to stop; any member stands for a group.
    pub id: String,
    pub name: String,
    /// This computer's screen or sound (`StopMirror`), else a file the receiver holds (`StopCast`).
    pub screen: bool,
}

static CHANGED: Notify = Notify::const_new();

/// What is shown may have changed.
pub fn changed() {
    CHANGED.notify_one();
}

/// Whether an icon belongs here. GNOME has no tray of its own and Luch's menu in its top bar; a Flatpak may not own
/// the item's bus name, and comes with a widget of its own.
pub fn wanted(desktop: &str, flatpak: bool) -> bool {
    !flatpak && !desktop.split(':').any(|d| d.eq_ignore_ascii_case("gnome"))
}

/// The menu's words, in the desktop's language.
struct Words {
    showing_on: &'static str,
    stop: &'static str,
    stop_on: &'static str,
    stop_all: &'static str,
}

fn words(locale: &str) -> Words {
    if locale.starts_with("uk") {
        Words {
            showing_on: "Показ на {}",
            stop: "Зупинити показ",
            stop_on: "Зупинити показ на {}",
            stop_all: "Зупинити все",
        }
    } else if locale.starts_with("ru") {
        Words {
            showing_on: "Идёт показ на {}",
            stop: "Остановить показ",
            stop_on: "Остановить показ на {}",
            stop_all: "Остановить всё",
        }
    } else {
        Words {
            showing_on: "Showing on {}",
            stop: "Stop showing",
            stop_on: "Stop showing on {}",
            stop_all: "Stop all",
        }
    }
}

struct Tray {
    shows: Vec<Show>,
    words: Words,
    stop: mpsc::UnboundedSender<Show>,
}

impl Tray {
    fn headline(&self) -> String {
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
                    let _ = tray.stop.send(show.clone());
                }
            }),
            ..Default::default()
        }
        .into()
    }
}

impl ksni::Tray for Tray {
    // There is no window to open: a click shows the menu.
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        "luch".into()
    }

    fn title(&self) -> String {
        "Luch".into()
    }

    // The app's icon, as install.sh and the packages install it.
    fn icon_name(&self) -> String {
        "luch".into()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "Luch".into(),
            description: self.headline(),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        if let [only] = self.shows.as_slice() {
            let headline = StandardItem {
                label: self.headline().replace('_', "__"),
                enabled: false,
                ..Default::default()
            };
            return vec![
                headline.into(),
                Tray::stops(self.words.stop.into(), vec![only.clone()]),
            ];
        }
        let mut items: Vec<MenuItem<Self>> = self
            .shows
            .iter()
            .map(|s| {
                let label = self.words.stop_on.replace("{}", &s.name);
                Tray::stops(label, vec![s.clone()])
            })
            .collect();
        items.push(MenuItem::Separator);
        items.push(Tray::stops(self.words.stop_all.into(), self.shows.clone()));
        items
    }
}

/// Keeps the icon for as long as luchd runs. Without a tray (none at all, or a panel that starts after luchd) nothing
/// happens until one appears.
pub async fn run<F, Fut>(shown: F, stop: mpsc::UnboundedSender<Show>, locale: String)
where
    F: Fn() -> Fut,
    Fut: Future<Output = Vec<Show>>,
{
    let mut icon: Option<ksni::Handle<Tray>> = None;
    loop {
        CHANGED.notified().await;
        let shows = shown().await;
        if shows.is_empty() {
            if let Some(handle) = icon.take() {
                handle.shutdown().await;
            }
        } else if let Some(handle) = icon.as_ref().filter(|h| !h.is_closed()) {
            handle.update(|tray| tray.shows = shows).await;
        } else {
            let tray = Tray {
                shows,
                words: words(&locale),
                stop: stop.clone(),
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
    use super::*;

    fn show(id: &str, name: &str) -> Show {
        Show {
            id: id.into(),
            name: name.into(),
            screen: true,
        }
    }

    fn tray(locale: &str, shows: Vec<Show>) -> (Tray, mpsc::UnboundedReceiver<Show>) {
        let (stop, stops) = mpsc::unbounded_channel();
        let tray = Tray {
            shows,
            words: words(locale),
            stop,
        };
        (tray, stops)
    }

    /// The menu as text: a disabled line in brackets, a separator as "-".
    fn lines(tray: &Tray) -> Vec<String> {
        ksni::Tray::menu(tray)
            .into_iter()
            .map(|item| match item {
                MenuItem::Standard(i) if !i.enabled => format!("[{}]", i.label),
                MenuItem::Standard(i) => i.label,
                MenuItem::Separator => "-".into(),
                _ => "?".into(),
            })
            .collect()
    }

    fn click(tray: &mut Tray, line: usize) {
        match ksni::Tray::menu(tray).swap_remove(line) {
            MenuItem::Standard(item) => (item.activate)(tray),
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
            assert_eq!(lines(&tray), [headline, stop], "{locale}");
            click(&mut tray, 1);
            assert_eq!(stops.try_recv(), Ok(show("a", "TV")));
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
                "Stop all"
            ]
        );
        click(&mut tray, 1);
        assert_eq!(stops.try_recv(), Ok(b.clone()));
        assert!(stops.try_recv().is_err());
        click(&mut tray, 3);
        assert_eq!(stops.try_recv(), Ok(a));
        assert_eq!(stops.try_recv(), Ok(b));
    }

    #[test]
    fn an_underscore_in_a_name_is_not_taken_for_an_access_key() {
        let (tray, _stops) = tray("en", vec![show("a", "my_tv")]);
        assert_eq!(lines(&tray)[0], "[Showing on my__tv]");
        assert_eq!(ksni::Tray::tool_tip(&tray).description, "Showing on my_tv");
    }

    #[test]
    fn gnome_and_flatpak_go_without() {
        assert!(wanted("KDE", false));
        assert!(wanted("", false));
        assert!(!wanted("GNOME", false));
        assert!(!wanted("ubuntu:GNOME", false));
        assert!(!wanted("KDE", true));
    }
}
