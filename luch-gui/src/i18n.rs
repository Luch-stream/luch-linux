//! The window's texts, in Fluent files under lang/. Only the window is translated: luchd's own words (the reason a
//! show failed) stay as luchd says them.

use std::sync::LazyLock;

use luch_i18n::{Catalog, Languages};

/// The languages bundled in: code and file. English is complete and fills the gaps of the others.
pub const LANGUAGES: Languages = &[
    ("en", include_str!("../lang/en.ftl")),
    ("ru", include_str!("../lang/ru.ftl")),
    ("uk", include_str!("../lang/uk.ftl")),
];

pub struct Texts {
    code: String,
}

fn catalog() -> &'static Catalog {
    static CATALOG: LazyLock<Catalog> = LazyLock::new(|| Catalog::new(LANGUAGES));
    &CATALOG
}

/// Each bundled language's code and its own name, as its file gives it.
pub fn names() -> &'static [(&'static str, String)] {
    static NAMES: LazyLock<Vec<(&str, String)>> = LazyLock::new(|| {
        LANGUAGES
            .iter()
            .map(|(code, _)| (*code, Texts::new(code).t("language-name")))
            .collect()
    });
    &NAMES
}

/// The code of a bundled language, if `code` is one.
pub fn bundled(code: &str) -> Option<&'static str> {
    catalog().bundled(code)
}

/// The language of messages from the environment, as gettext picks it: the first language of `LANGUAGE`'s list that
/// the window has, else the locale of `LC_ALL`, `LC_MESSAGES` or `LANG`. The C locale ignores `LANGUAGE`.
pub fn language(var: impl Fn(&str) -> Option<String>) -> String {
    luch_i18n::language(var, bundled)
}

impl Texts {
    /// A language not bundled gives English.
    pub fn new(code: &str) -> Texts {
        Texts { code: code.into() }
    }

    /// The language chosen in the window, else the system's.
    pub fn chosen(choice: Option<&str>) -> Texts {
        choice.map_or_else(Texts::system, Texts::new)
    }

    pub fn system() -> Texts {
        Texts::new(&language(|name| std::env::var(name).ok()))
    }

    pub fn t(&self, id: &str) -> String {
        catalog().text(&self.code, id, &[])
    }

    pub fn tf(&self, id: &str, args: &[(&str, &str)]) -> String {
        catalog().text(&self.code, id, args)
    }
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
            check::ids_in_code(&src, &[".t(\"", ".tf(\""]),
            check::english_ids(LANGUAGES)
        );
    }

    #[test]
    fn the_language_comes_from_the_environment() {
        let of = |vars: &[(&str, &str)]| {
            language(|name| {
                vars.iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, v)| v.to_string())
            })
        };
        assert_eq!(of(&[("LANG", "uk_UA.UTF-8")]), "uk");
        assert_eq!(
            of(&[("LC_ALL", ""), ("LC_MESSAGES", "ru_RU"), ("LANG", "uk")]),
            "ru"
        );
        assert_eq!(of(&[("LC_ALL", "C"), ("LANG", "uk_UA")]), "c");
        assert_eq!(of(&[]), "en");
        assert_eq!(of(&[("LANG", "en_US"), ("LANGUAGE", "uk:en")]), "uk");
        assert_eq!(of(&[("LANG", "uk_UA"), ("LANGUAGE", "de:ru_RU")]), "ru");
        assert_eq!(of(&[("LANG", "uk_UA"), ("LANGUAGE", "de")]), "uk");
        assert_eq!(of(&[("LANG", "C"), ("LANGUAGE", "uk")]), "c");
    }

    #[test]
    fn arguments_go_in_as_they_are() {
        let texts = Texts::new("de");
        assert_eq!(
            texts.tf("header-showing", &[("name", "TV")]),
            "Showing on TV"
        );
    }
}
