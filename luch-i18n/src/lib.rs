//! Luch's texts, one Fluent file per language, bundled into the program (`include_str!`). English is complete and
//! fills the gaps of the others; a language not bundled gets English. luch-gui, luchd and luch-recv keep their own
//! files (their `lang/`), and the same checks of them (`check`, for the tests).

use fluent_bundle::{concurrent::FluentBundle, FluentArgs, FluentResource};
use unic_langid::LanguageIdentifier;

/// The bundled languages: code and file, English first.
pub type Languages = &'static [(&'static str, &'static str)];

/// Every bundled language's texts, made once.
pub struct Catalog {
    /// English first.
    bundles: Vec<(&'static str, FluentBundle<FluentResource>)>,
}

impl Catalog {
    pub fn new(languages: Languages) -> Catalog {
        assert_eq!(
            languages.first().map(|l| l.0),
            Some("en"),
            "English comes first"
        );
        let bundles = languages
            .iter()
            .map(|(code, source)| {
                let language: LanguageIdentifier =
                    code.parse().expect("a bundled language has a valid code");
                let resource =
                    FluentResource::try_new((*source).into()).expect("bundled texts parse");
                let mut bundle = FluentBundle::new_concurrent(vec![language]);
                // Fluent would wrap arguments in invisible direction marks: some fonts draw them as boxes, and the
                // texts would not be what they say.
                bundle.set_use_isolating(false);
                bundle.add_resource(resource).expect("no id twice");
                (*code, bundle)
            })
            .collect();
        Catalog { bundles }
    }

    /// The bundled languages' codes, English first.
    pub fn codes(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.bundles.iter().map(|(code, _)| *code)
    }

    /// The code of a bundled language, if `code` is one.
    pub fn bundled(&self, code: &str) -> Option<&'static str> {
        self.codes().find(|c| *c == code)
    }

    /// The bundled language a locale ("uk_UA.UTF-8", "ru") names, else English.
    pub fn of_locale(&self, locale: &str) -> &'static str {
        self.bundled(&code(locale)).unwrap_or("en")
    }

    /// The text `id` in the language `code`, its `{ $arguments }` filled from `args`; English where that language
    /// lacks it, the id itself where English does too (the tests make sure none is missing).
    pub fn text(&self, code: &str, id: &str, args: &[(&str, &str)]) -> String {
        let mut named = FluentArgs::new();
        for (name, value) in args {
            named.set(*name, *value);
        }
        let chosen = self.bundles.iter().find(|(c, _)| *c == code);
        for (_, bundle) in chosen.into_iter().chain(self.bundles.first()) {
            if let Some(pattern) = bundle.get_message(id).and_then(|m| m.value()) {
                let mut errors = Vec::new();
                return bundle
                    .format_pattern(pattern, Some(&named), &mut errors)
                    .into_owned();
            }
        }
        id.into()
    }
}

/// The language part of a locale, as gettext names it: "uk_UA.UTF-8", "uk@euro" and a LANGUAGE list's first "uk:en"
/// give "uk", "C" gives "c".
pub fn code(locale: &str) -> String {
    let name = locale
        .split(['_', '.', '@', ':'])
        .next()
        .unwrap_or_default();
    name.to_lowercase()
}

/// The language of messages from the environment, as gettext picks it: the first language of `LANGUAGE`'s list that
/// is `bundled`, else the locale of `LC_ALL`, `LC_MESSAGES` or `LANG`. The C locale ignores `LANGUAGE`.
pub fn language(
    var: impl Fn(&str) -> Option<String>,
    bundled: impl Fn(&str) -> Option<&'static str>,
) -> String {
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

/// The tests' look at the files: every language has English's ids with the same arguments, and the code asks for
/// exactly those ids.
#[cfg(feature = "check")]
pub mod check {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::Path;

    use fluent_syntax::ast;

    use super::Languages;

    /// Every message of a file with the names of its `{ $arguments }`.
    pub fn messages(source: &str) -> BTreeMap<String, BTreeSet<String>> {
        let tree = fluent_syntax::parser::parse(source).expect("parses without errors");
        tree.body
            .iter()
            .filter_map(|entry| match entry {
                ast::Entry::Message(m) => Some(m),
                ast::Entry::Junk { content } => panic!("not a message: {content}"),
                _ => None,
            })
            .map(|m| {
                let mut arguments = BTreeSet::new();
                if let Some(p) = &m.value {
                    pattern_arguments(p, &mut arguments);
                }
                (m.id.name.to_string(), arguments)
            })
            .collect()
    }

    fn pattern_arguments(pattern: &ast::Pattern<&str>, into: &mut BTreeSet<String>) {
        for element in &pattern.elements {
            if let ast::PatternElement::Placeable { expression } = element {
                expression_arguments(expression, into);
            }
        }
    }

    fn expression_arguments(expression: &ast::Expression<&str>, into: &mut BTreeSet<String>) {
        match expression {
            ast::Expression::Inline(inline) => inline_arguments(inline, into),
            ast::Expression::Select { selector, variants } => {
                inline_arguments(selector, into);
                for v in variants {
                    pattern_arguments(&v.value, into);
                }
            }
        }
    }

    fn inline_arguments(inline: &ast::InlineExpression<&str>, into: &mut BTreeSet<String>) {
        match inline {
            ast::InlineExpression::VariableReference { id } => {
                into.insert(id.name.to_string());
            }
            ast::InlineExpression::Placeable { expression } => {
                expression_arguments(expression, into)
            }
            _ => {}
        }
    }

    /// Every language has every text of English, no other, with the same arguments; and no long dash.
    pub fn complete(languages: Languages) {
        let english = messages(languages[0].1);
        for (code, source) in languages {
            assert_eq!(messages(source), english, "{code} and en differ");
            assert!(!source.contains('\u{2014}'), "{code} has a long dash");
        }
    }

    /// The ids the code under `dir` gives its text calls (each of `calls`, "t(" or ".tf(\"", is followed by the id
    /// as the first string after it), leaving out a file's `#[cfg(test)] mod tests` and tests.rs.
    pub fn ids_in_code(dir: &Path, calls: &[&str]) -> BTreeSet<String> {
        let mut ids = BTreeSet::new();
        let mut folders = vec![dir.to_path_buf()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                let tests = path.file_name().is_some_and(|n| n == "tests.rs");
                if tests || path.extension().is_none_or(|e| e != "rs") {
                    continue;
                }
                let code = std::fs::read_to_string(path).unwrap();
                let code = code
                    .split("#[cfg(test)]\nmod tests")
                    .next()
                    .unwrap_or_default();
                for call in calls {
                    for after in code.split(call).skip(1) {
                        let after = if call.ends_with('"') {
                            after
                        } else {
                            after.split_once('"').map_or("", |(_, a)| a)
                        };
                        ids.extend(after.split('"').next().map(String::from));
                    }
                }
            }
        }
        ids
    }

    /// The ids English has.
    pub fn english_ids(languages: Languages) -> BTreeSet<String> {
        messages(languages[0].1).into_keys().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LANGUAGES: Languages = &[
        ("en", "hello = Hello, { $name }\nonly-en = Only English\n"),
        ("uk", "hello = Привіт, { $name }\n"),
    ];

    #[test]
    fn a_missing_text_or_language_is_english() {
        let c = Catalog::new(LANGUAGES);
        assert_eq!(c.text("uk", "hello", &[("name", "TV")]), "Привіт, TV");
        assert_eq!(c.text("uk", "only-en", &[]), "Only English");
        assert_eq!(c.text("de", "hello", &[("name", "TV")]), "Hello, TV");
        assert_eq!(c.text("en", "nothing", &[]), "nothing");
        assert_eq!(c.of_locale("uk_UA.UTF-8"), "uk");
        assert_eq!(c.of_locale("de_DE"), "en");
        assert_eq!(c.of_locale(""), "en");
    }

    #[test]
    fn the_language_comes_from_the_environment() {
        let c = Catalog::new(LANGUAGES);
        let of = |vars: &[(&str, &str)]| {
            language(
                |name| {
                    vars.iter()
                        .find(|(n, _)| *n == name)
                        .map(|(_, v)| v.to_string())
                },
                |code| c.bundled(code),
            )
        };
        assert_eq!(of(&[("LANG", "uk_UA.UTF-8")]), "uk");
        assert_eq!(
            of(&[("LC_ALL", ""), ("LC_MESSAGES", "ru_RU"), ("LANG", "uk")]),
            "ru"
        );
        assert_eq!(of(&[("LC_ALL", "C"), ("LANG", "uk_UA")]), "c");
        assert_eq!(of(&[]), "en");
        assert_eq!(of(&[("LANG", "en_US"), ("LANGUAGE", "uk:en")]), "uk");
        assert_eq!(of(&[("LANG", "en_US"), ("LANGUAGE", "de:uk_UA")]), "uk");
        assert_eq!(of(&[("LANG", "C"), ("LANGUAGE", "uk")]), "c");
    }
}
