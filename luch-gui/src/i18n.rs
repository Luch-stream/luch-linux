//! The window's texts, in Fluent files under lang/. Only the window is translated: luchd's own words (the reason a
//! show failed) stay as luchd says them.

use std::sync::LazyLock;

use fluent_bundle::{FluentArgs, FluentBundle, FluentResource};
use unic_langid::LanguageIdentifier;

/// The languages bundled in: code and file. English is complete and fills the gaps of the others.
pub const LANGUAGES: &[(&str, &str)] = &[
    ("en", include_str!("../lang/en.ftl")),
    ("ru", include_str!("../lang/ru.ftl")),
    ("uk", include_str!("../lang/uk.ftl")),
];

pub struct Texts {
    chosen: FluentBundle<FluentResource>,
    english: FluentBundle<FluentResource>,
}

fn bundle(code: &str) -> FluentBundle<FluentResource> {
    let (code, source) = LANGUAGES
        .iter()
        .find(|(c, _)| *c == code)
        .unwrap_or(&LANGUAGES[0]);
    let language: LanguageIdentifier = code.parse().expect("a bundled language has a valid code");
    let resource = FluentResource::try_new((*source).into()).expect("bundled texts parse");
    let mut bundle = FluentBundle::new(vec![language]);
    // Fluent would wrap arguments in invisible direction marks, which the fonts draw as boxes.
    bundle.set_use_isolating(false);
    bundle.add_resource(resource).expect("no id twice");
    bundle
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
    LANGUAGES.iter().map(|(c, _)| *c).find(|c| *c == code)
}

/// The language of messages from the environment, as gettext picks it: the first language of `LANGUAGE`'s list that
/// the window has, else the locale of `LC_ALL`, `LC_MESSAGES` or `LANG`. The C locale ignores `LANGUAGE`.
pub fn language(var: impl Fn(&str) -> Option<String>) -> String {
    let code = |locale: &str| {
        let name = locale.split(['_', '.', '@']).next().unwrap_or_default();
        name.to_lowercase()
    };
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(&var)
        .find(|v| !v.is_empty())
        .map(|v| code(&v));
    let Some(locale) = locale else {
        return "en".into();
    };
    if locale != "c" && locale != "posix" {
        let list = var("LANGUAGE").unwrap_or_default();
        if let Some(first) = list.split(':').find_map(|l| bundled(&code(l))) {
            return first.into();
        }
    }
    locale
}

impl Texts {
    /// A language not bundled gives English.
    pub fn new(code: &str) -> Texts {
        Texts {
            chosen: bundle(code),
            english: bundle("en"),
        }
    }

    /// The language chosen in the window, else the system's.
    pub fn chosen(choice: Option<&str>) -> Texts {
        choice.map_or_else(Texts::system, Texts::new)
    }

    pub fn system() -> Texts {
        Texts::new(&language(|name| std::env::var(name).ok()))
    }

    pub fn t(&self, id: &str) -> String {
        self.format(id, None)
    }

    pub fn tf(&self, id: &str, args: &[(&str, &str)]) -> String {
        let mut named = FluentArgs::new();
        for (name, value) in args {
            named.set(*name, *value);
        }
        self.format(id, Some(&named))
    }

    fn format(&self, id: &str, args: Option<&FluentArgs>) -> String {
        for bundle in [&self.chosen, &self.english] {
            if let Some(pattern) = bundle.get_message(id).and_then(|m| m.value()) {
                let mut errors = Vec::new();
                return bundle
                    .format_pattern(pattern, args, &mut errors)
                    .into_owned();
            }
        }
        // The tests make sure no id of the code is missing.
        id.into()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use fluent_syntax::ast;

    use super::*;

    /// Every message of a file with the names of its `{ $arguments }`.
    fn messages(source: &str) -> BTreeMap<String, BTreeSet<String>> {
        let tree = fluent_syntax::parser::parse(source).expect("parses without errors");
        tree.body
            .iter()
            .filter_map(|entry| match entry {
                ast::Entry::Message(m) => Some(m),
                ast::Entry::Junk { content } => panic!("not a message: {content}"),
                _ => None,
            })
            .map(|m| {
                let elements = m.value.iter().flat_map(|p| &p.elements);
                let arguments = elements
                    .filter_map(|e| match e {
                        ast::PatternElement::Placeable {
                            expression:
                                ast::Expression::Inline(ast::InlineExpression::VariableReference {
                                    id,
                                }),
                        } => Some(id.name.to_string()),
                        _ => None,
                    })
                    .collect();
                (m.id.name.to_string(), arguments)
            })
            .collect()
    }

    #[test]
    fn every_language_has_every_text_with_the_same_arguments() {
        let english = messages(LANGUAGES[0].1);
        for (code, source) in LANGUAGES {
            assert_eq!(messages(source), english, "{code} and en differ");
        }
    }

    #[test]
    fn no_long_dashes() {
        for (code, source) in LANGUAGES {
            assert!(!source.contains('\u{2014}'), "{code}");
        }
    }

    #[test]
    fn the_code_names_only_texts_that_exist() {
        let english = messages(LANGUAGES[0].1);
        for id in ids_in_code() {
            assert!(english.contains_key(&id), "no text {id:?} in en.ftl");
        }
    }

    /// The ids given to `t("…")` and `tf("…")` anywhere in src/.
    fn ids_in_code() -> BTreeSet<String> {
        let mut ids = BTreeSet::new();
        let mut folders = vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                let code = std::fs::read_to_string(path).unwrap();
                let code = code.split("#[cfg(test)]").next().unwrap_or_default();
                for call in [".t(\"", ".tf(\""] {
                    for after in code.split(call).skip(1) {
                        ids.extend(after.split('"').next().map(String::from));
                    }
                }
            }
        }
        ids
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
