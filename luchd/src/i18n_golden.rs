//! A one-off check that the Fluent files say word for word what the code said before them (issue #31): the old
//! functions, copied as they were, against the new ones in every language.

#![allow(dead_code, clippy::all)]

use crate::update::Kind;

/// The menu's words, in the desktop's language.
pub struct OldWords {
    pub showing_on: &'static str,
    pub stop: &'static str,
    pub stop_on: &'static str,
    pub stop_all: &'static str,
    pub open: &'static str,
    pub show_here: &'static str,
    pub no_tvs: &'static str,
    pub settings: &'static str,
    pub autostart: &'static str,
    pub quit: &'static str,
    pub allow_fast: &'static str,
}
pub fn old_words(locale: &str) -> OldWords {
    if locale.starts_with("uk") {
        OldWords {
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
        OldWords {
            showing_on: "Идёт показ на {}",
            stop: "Остановить показ",
            stop_on: "Остановить показ на {}",
            stop_all: "Остановить всё",
            open: "Открыть Луч",
            show_here: "Показать экран на",
            no_tvs: "Телевизоры пока не найдены",
            settings: "Настройки",
            autostart: "Запускать при входе в систему",
            quit: "Выйти из Луча",
            allow_fast: "Разрешить быстрый режим снова (спросит пароль)",
        }
    } else {
        OldWords {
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

pub fn old_how(kind: &Kind, lang: &str) -> &'static str {
    match (kind, lang) {
            (Kind::Release { .. }, _) => "",
            (Kind::Package { atomic: true, .. }, "ru") => {
                "Луч входит в систему: он обновится со следующим обновлением системы."
            }
            (Kind::Package { atomic: true, .. }, "uk") => {
                "Luch входить до системи: він оновиться з наступним оновленням системи."
            }
            (Kind::Package { atomic: true, .. }, _) => {
                "Luch comes with the system: it is updated with the next system update."
            }
            (Kind::Package { alt: true, .. }, "ru") => {
                "Обновите его вместе с системой: в «Центре приложений» (Обновления) или в терминале: sudo apt-get update && sudo apt-get dist-upgrade"
            }
            (Kind::Package { alt: true, .. }, "uk") => {
                "Оновіть його разом із системою: у «Центрі програм» (Оновлення) або в терміналі: sudo apt-get update && sudo apt-get dist-upgrade"
            }
            (Kind::Package { alt: true, .. }, _) => {
                "Update it with the system: in Software (Updates), or in a terminal: sudo apt-get update && sudo apt-get dist-upgrade"
            }
            (Kind::Package { .. }, "ru") => {
                "Обновите его так же, как систему: в «Центре приложений» или менеджером пакетов."
            }
            (Kind::Package { .. }, "uk") => {
                "Оновіть його так само, як систему: у «Центрі програм» або менеджером пакетів."
            }
            (Kind::Package { .. }, _) => {
                "Update it the way you update the system: the Software app or the package manager."
            }
            (Kind::Flatpak, "ru") => {
                "Обновите его в Discover или «Центре приложений», или в терминале: flatpak update"
            }
            (Kind::Flatpak, "uk") => {
                "Оновіть його в Discover чи «Центрі програм» або в терміналі: flatpak update"
            }
            (Kind::Flatpak, _) => "Update it in Discover or Software, or in a terminal: flatpak update",
            (Kind::Source, "ru") => {
                "Собран из исходников: в его папке выполните git pull && ./install.sh"
            }
            (Kind::Source, "uk") => {
                "Зібраний із вихідного коду: у його теці виконайте git pull && ./install.sh"
            }
            (Kind::Source, _) => "Built from source: in its folder run git pull && ./install.sh",
        }
}

pub fn old_fast_notice(lang: &str) -> (&'static str, &'static str, &'static str) {
    match lang {
        "ru" => (
            "Луч обновился: быстрому режиму снова нужен пароль",
            "Обновление заменило помощника быстрого режима, и его право читать экран нужно дать снова. Остальные режимы работают.",
            "Разрешить",
        ),
        "uk" => (
            "Luch оновився: швидкому режиму знову потрібен пароль",
            "Оновлення замінило помічника швидкого режиму, і його право читати екран треба надати знову. Інші режими працюють.",
            "Дозволити",
        ),
        _ => (
            "Luch was updated: the fast mode needs your password again",
            "The update replaced the fast mode's helper, and its permission to read the screen must be given again. The other modes work.",
            "Allow",
        ),
    }
}

pub fn old_fast_failed(lang: &str, no_copy: bool) -> &'static str {
    match (lang, no_copy) {
        ("ru", true) => "Помощник быстрого режима не найден. Установите Луч заново через install.sh (строка с сайта): установка сама спросит пароль. Остальные режимы работают.",
        ("uk", true) => "Помічника швидкого режиму не знайдено. Встановіть Luch знову через install.sh (рядок із сайту): встановлення саме запитає пароль. Інші режими працюють.",
        (_, true) => "The fast mode's helper was not found. Install Luch again with install.sh (the line from the site), and it asks for the password itself. The other modes work.",
        ("ru", false) => "Быстрый режим не разрешён: остальные режимы работают",
        ("uk", false) => "Швидкий режим не дозволено: інші режими працюють",
        (_, false) => "The fast mode is not allowed: the other modes work",
    }
}

pub fn old_notice(
    version: &str,
    kind: &Kind,
    lang: &str,
) -> (String, String, Option<&'static str>) {
    let (summary, body, button) = match lang {
        "ru" => (
            format!("Вышел Луч {version}"),
            "Обновление займёт минуту; показ на ТВ оно не прервёт.",
            "Обновить",
        ),
        "uk" => (
            format!("Вийшов Luch {version}"),
            "Оновлення займе хвилину; показ на ТБ воно не перерве.",
            "Оновити",
        ),
        _ => (
            format!("Luch {version} is out"),
            "Updating takes a minute and does not interrupt a show on the TV.",
            "Update",
        ),
    };
    match kind {
        Kind::Release { .. } => (summary, body.into(), Some(button)),
        _ => (summary, old_how(kind, lang).into(), None),
    }
}

pub fn old_not_shown_text(lang: &str) -> &'static str {
    match lang {
        "ru" => {
            "ТВ не открыл плеер. Откройте Луч на ТВ: показ откроется сам (ждёт минуту). \
             Чтобы открывалось без этого: на ТВ Луч → Настройки → «Открывать показ самому»."
        }
        "uk" => {
            "ТБ не відкрив плеєр. Відкрийте Luch на ТБ: показ відкриється сам (чекає хвилину). \
             Щоб відкривалося без цього: на ТБ Luch → Налаштування → «Відкривати показ самому»."
        }
        _ => {
            "The TV did not open the player. Open Luch on the TV and the show opens (it waits a minute). \
             To have it open by itself: Luch's settings on the TV, \"Open shows by itself\"."
        }
    }
}

pub fn old_nobody_opened_text(lang: &str) -> &'static str {
    match lang {
        "ru" => "Никто не открыл показ на ТВ",
        "uk" => "Ніхто не відкрив показ на ТБ",
        _ => "Nobody opened the show on the TV",
    }
}

pub fn old_stopped_elsewhere_text(lang: &str, who: &str) -> String {
    match (lang, who.is_empty()) {
        ("ru", true) => "Показ остановили с другого устройства".into(),
        ("ru", false) => format!("{who} остановил(а) показ"),
        ("uk", true) => "Показ зупинили з іншого пристрою".into(),
        ("uk", false) => format!("{who} зупинив(-ла) показ"),
        (_, true) => "Another device stopped the show".into(),
        (_, false) => format!("{who} stopped the show"),
    }
}

pub fn old_menus_notice(failed: &[&str], lang: &str) -> (String, String) {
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

pub fn old_words_in(lang: &str, words: &str) -> String {
    let (moved, failed, still, no_start, no_start_30) = match lang {
        "ru" => (
            "Перенесено на",
            "Не получилось перенести на",
            "Осталось на",
            "не начало показывать",
            "не начало показывать за 30 с",
        ),
        "uk" => (
            "Перенесено на",
            "Не вдалося перенести на",
            "Залишилося на",
            "не почав показувати",
            "не почав показувати за 30 с",
        ),
        _ => return words.to_string(),
    };
    if let Some(to) = words.strip_prefix("Moved to ") {
        return format!("{moved} {to}");
    }
    let Some(rest) = words.strip_prefix("Could not move to ") else {
        return words.to_string();
    };
    let (rest, on) = match rest.rsplit_once(". Still on ") {
        Some((rest, on)) => (rest.to_string(), Some(on.trim_end_matches('.').to_string())),
        None => (rest.trim_end_matches('.').to_string(), None),
    };
    let (to, why) = rest.split_once(": ").unwrap_or((rest.as_str(), ""));
    let why = match why {
        "it did not start" => no_start,
        "it did not start within 30 s" => no_start_30,
        w => w,
    };
    match on {
        Some(on) => format!("{failed} {to}: {why}. {still} {on}."),
        None => format!("{failed} {to}: {why}."),
    }
}

pub fn old_car_title(lang: &str) -> &'static str {
    match lang {
        "ru" | "uk" => "Луч",
        _ => "Luch",
    }
}

pub fn old_car_status(lang: &str, car: &str) -> String {
    let car = car.trim();
    match (lang, car.is_empty()) {
        ("ru", true) => "Компьютер подключён к машине".into(),
        ("ru", false) => format!("Компьютер подключён: {car}"),
        ("uk", true) => "Комп'ютер під'єднано до машини".into(),
        ("uk", false) => format!("Комп'ютер під'єднано: {car}"),
        (_, true) => "This computer is connected to the car".into(),
        (_, false) => format!("This computer is connected: {car}"),
    }
}

pub fn old_car_hint(lang: &str, moving: bool) -> String {
    match (lang, moving) {
        ("ru", false) => "Коснитесь, чтобы показать экран компьютера".into(),
        ("ru", true) => "Во время движения экран не показывается".into(),
        ("uk", false) => "Торкніться, щоб показати екран комп'ютера".into(),
        ("uk", true) => "Під час руху екран не показується".into(),
        (_, false) => "Tap to show this computer's screen".into(),
        (_, true) => "The screen is not shown while driving".into(),
    }
}

/// main.rs's check_updates, after an update: title and body.
pub fn old_updated(lang: &str, relogin: bool, v: &str) -> (String, &'static str) {
    let body = match (relogin, lang) {
        (false, _) => "",
        (true, "ru") => "Меню в верхней панели обновится при следующем входе в систему.",
        (true, "uk") => "Меню у верхній панелі оновиться під час наступного входу в систему.",
        (true, _) => "The menu in the top bar updates at your next login.",
    };
    let title = match lang {
        "ru" => format!("Луч обновлён до {v}"),
        "uk" => format!("Luch оновлено до {v}"),
        _ => format!("Luch is updated to {v}"),
    };
    (title, body)
}

#[test]
fn the_files_say_what_the_code_said() {
    use crate::{desktop, i18n, limits, moving, update};
    let kinds = [
        Kind::Release { bin: "/b".into() },
        Kind::Package {
            atomic: true,
            alt: false,
        },
        Kind::Package {
            atomic: true,
            alt: true,
        },
        Kind::Package {
            atomic: false,
            alt: true,
        },
        Kind::Package {
            atomic: false,
            alt: false,
        },
        Kind::Flatpak,
        Kind::Source,
    ];
    let mut checked = 0;
    for (locale, lang) in [
        ("en_US.UTF-8", "en"),
        ("ru_RU.UTF-8", "ru"),
        ("uk_UA.UTF-8", "uk"),
        ("uk:en", "uk"),
    ] {
        assert_eq!(i18n::of_locale(locale), lang);
        let old = old_words(locale);
        let t = |id: &str| i18n::t(lang, id);
        let pairs = [
            (old.stop, t("tray-stop")),
            (old.stop_all, t("tray-stop-all")),
            (old.open, t("tray-open")),
            (old.show_here, t("tray-show-here")),
            (old.no_tvs, t("tray-no-tvs")),
            (old.settings, t("tray-settings")),
            (old.autostart, t("tray-autostart")),
            (old.quit, t("tray-quit")),
            (old.allow_fast, t("tray-allow-fast")),
        ];
        for (o, n) in pairs {
            assert_eq!(o, n, "{lang}");
            checked += 1;
        }
        assert_eq!(
            old.showing_on.replace("{}", "A, B"),
            i18n::tf(lang, "tray-showing-on", &[("names", "A, B")])
        );
        assert_eq!(
            old.stop_on.replace("{}", "TV"),
            i18n::tf(lang, "tray-stop-on", &[("name", "TV")])
        );
        for k in &kinds {
            assert_eq!(old_how(k, lang), k.how(lang), "{k:?} {lang}");
            let (s, b, button) = old_notice("1.2.3", k, lang);
            assert_eq!(
                (s, b, button.map(String::from)),
                update::notice("1.2.3", k, lang),
                "{k:?} {lang}"
            );
            checked += 2;
        }
        let (a, b, c) = old_fast_notice(lang);
        assert_eq!((a.into(), b.into(), c.into()), update::fast_notice(lang));
        for no_copy in [true, false] {
            assert_eq!(
                old_fast_failed(lang, no_copy),
                update::fast_failed(lang, no_copy)
            );
        }
        assert_eq!(old_not_shown_text(lang), limits::not_shown_text(lang));
        assert_eq!(
            old_nobody_opened_text(lang),
            limits::nobody_opened_text(lang)
        );
        for who in ["", "Phone"] {
            assert_eq!(
                old_stopped_elsewhere_text(lang, who),
                limits::stopped_elsewhere_text(lang, who)
            );
        }
        for failed in [
            &[][..],
            &["luch-nautilus"][..],
            &["luch-nautilus", "luch-dolphin"][..],
        ] {
            assert_eq!(
                old_menus_notice(failed, lang),
                desktop::menus_notice(failed, lang),
                "{lang}"
            );
        }
        for words in [
            "Moved to Bedroom TV",
            "Could not move to Bedroom TV: it did not start within 30 s. Still on Living room TV.",
            "Could not move to Bedroom TV: it did not start. Still on Living room TV.",
            "Could not move to Bedroom TV: it did not start.",
            "Could not move to Bedroom TV: LOAD_FAILED.",
            "Could not move to Bedroom TV: LOAD_FAILED",
            "Could not move to Bedroom TV.",
            "Something else",
        ] {
            assert_eq!(
                old_words_in(lang, words),
                moving::words_in(lang, words),
                "{lang} {words}"
            );
        }
        assert_eq!(old_car_title(lang), i18n::t(lang, "car-title"));
        for car in ["", "Simulated Car"] {
            let new = if car.is_empty() {
                i18n::t(lang, "car-status-unnamed")
            } else {
                i18n::tf(lang, "car-status", &[("car", car)])
            };
            assert_eq!(old_car_status(lang, car), new);
        }
        assert_eq!(old_car_hint(lang, false), i18n::t(lang, "car-hint"));
        assert_eq!(old_car_hint(lang, true), i18n::t(lang, "car-hint-moving"));
        for relogin in [false, true] {
            let (title, body) = old_updated(lang, relogin, "1.2.3");
            assert_eq!(
                (title, body.to_string()),
                crate::updated_words(lang, relogin, "1.2.3")
            );
        }
    }
    assert!(checked > 50);
}
