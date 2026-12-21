//! luchd's own words (the tray's menu, its notifications, the car's screen) in Fluent files under lang/, one per
//! language, bundled in. English is complete and fills the gaps of the others. The language is `update::lang`'s.

use std::sync::LazyLock;

use luch_i18n::{Catalog, Languages};

/// The languages bundled in: code and file, English first. Another language is one more file and line here.
pub const LANGUAGES: Languages = &[
    ("en", include_str!("../lang/en.ftl")),
    ("ru", include_str!("../lang/ru.ftl")),
    ("uk", include_str!("../lang/uk.ftl")),
];

fn catalog() -> &'static Catalog {
    static CATALOG: LazyLock<Catalog> = LazyLock::new(|| Catalog::new(LANGUAGES));
    &CATALOG
}

/// The bundled language a locale or LANGUAGE list names by its first ("uk_UA.UTF-8", "ru:en"), else English.
pub fn of_locale(locale: &str) -> &'static str {
    catalog().of_locale(locale)
}

/// The text `id` in `lang` (a bundled code; another gives English).
pub fn t(lang: &str, id: &str) -> String {
    catalog().text(lang, id, &[])
}

/// The text `id` in `lang`, its `{ $arguments }` filled from `args`.
pub fn tf(lang: &str, id: &str, args: &[(&str, &str)]) -> String {
    catalog().text(lang, id, args)
}

#[cfg(test)]
mod tests {
    use luch_i18n::check;

    use super::*;

    #[test]
    fn every_language_has_every_text_with_the_same_arguments() {
        check::complete(LANGUAGES);
    }

    #[test]
    fn the_code_and_english_name_the_same_texts() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        assert_eq!(
            check::ids_in_code(&src, &["i18n::t(", "i18n::tf("]),
            check::english_ids(LANGUAGES)
        );
    }

    #[test]
    fn the_locale_picks_a_bundled_language() {
        assert_eq!(of_locale("uk_UA.UTF-8"), "uk");
        assert_eq!(of_locale("ru"), "ru");
        assert_eq!(of_locale("ru:en"), "ru");
        assert_eq!(of_locale("de_DE.UTF-8"), "en");
        assert_eq!(of_locale("C"), "en");
        assert_eq!(of_locale(""), "en");
    }

    #[test]
    fn arguments_go_in_as_they_are() {
        assert_eq!(
            tf("de", "tray-stop-on", &[("name", "TV_1")]),
            "Stop showing on TV_1"
        );
        assert_eq!(
            tf("uk", "stopped-elsewhere", &[("who", "{ $x }")]),
            "{ $x } зупинив(-ла) показ"
        );
    }
}
