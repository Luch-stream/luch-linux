//! The words of the pages luchd serves (the web receiver, web.html; the presenter view, present.js) in JSON files
//! under lang/pages/, one per language, bundled in: each file has a section per page. A page holds `/*luch:words*/{}`
//! where its words go; luchd puts every language's file there as it serves the page, `{"en": {..}, "ru": {..}}`, and
//! the page takes its section in the browser's language, English filling the gaps. The Mac app and luch-win serve
//! the same pages with copies of these files (their tests keep them equal). Another language is one more file and
//! line here.

use std::sync::LazyLock;

/// The languages bundled in: code and file, English first.
pub const LANGUAGES: &[(&str, &str)] = &[
    ("en", include_str!("../lang/pages/en.json")),
    ("ru", include_str!("../lang/pages/ru.json")),
    ("uk", include_str!("../lang/pages/uk.json")),
];

/// Where a page's words go: an empty object until they are put in, so the page also runs as it is (node tests).
pub const MARK: &str = "/*luch:words*/{}";

/// Every language's words as one script object, `{"en": <en.json>, "ru": <ru.json>, ..}`.
pub fn words() -> &'static str {
    static WORDS: LazyLock<String> = LazyLock::new(|| {
        let parts: Vec<String> = LANGUAGES
            .iter()
            .map(|(code, file)| format!("\"{code}\": {}", file.trim_end()))
            .collect();
        format!("{{{}}}", parts.join(", "))
    });
    &WORDS
}

/// The page `src` with the words in its one mark.
pub fn with_words(src: &str) -> String {
    debug_assert_eq!(src.matches(MARK).count(), 1, "a page has one mark");
    src.replacen(MARK, words(), 1)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use serde_json::Value;

    use super::*;

    const PAGES: &[(&str, &str)] = &[
        ("web", include_str!("web.html")),
        ("present", include_str!("present.js")),
    ];

    fn parse(file: &str) -> BTreeMap<String, BTreeMap<String, Value>> {
        serde_json::from_str(file).expect("a language file is JSON of sections of texts")
    }

    #[test]
    fn every_language_has_every_text_of_every_page() {
        let keys = |file: &str| -> BTreeMap<String, BTreeSet<String>> {
            parse(file)
                .into_iter()
                .map(|(page, texts)| (page, texts.into_keys().collect()))
                .collect()
        };
        let english = keys(LANGUAGES[0].1);
        for (code, file) in LANGUAGES {
            assert_eq!(keys(file), english, "{code}.json");
            for (page, texts) in parse(file) {
                for (key, text) in texts {
                    let text = text
                        .as_str()
                        .unwrap_or_else(|| panic!("{code} {page}.{key} is text"));
                    // Put into a <script> as it is: no "</script>" can end it early.
                    assert!(!text.contains('<'), "{code} {page}.{key} has a <");
                }
            }
        }
    }

    /// Each page has its mark once, and the texts it reads (`T.key`) are English's of its section.
    #[test]
    fn the_pages_read_the_texts_english_has() {
        let english = parse(LANGUAGES[0].1);
        for (page, src) in PAGES {
            assert_eq!(src.matches(MARK).count(), 1, "{page}");
            let used: BTreeSet<String> = src
                .match_indices("T.")
                .filter(|(at, _)| {
                    let before = src[..*at].chars().next_back();
                    !before.is_some_and(|c| c.is_alphanumeric() || "_$.".contains(c))
                })
                .map(|(at, _)| {
                    src[at + 2..]
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric())
                        .collect()
                })
                .filter(|k: &String| !k.is_empty())
                .collect();
            let known: BTreeSet<String> = english[*page].keys().cloned().collect();
            assert!(
                used.is_subset(&known),
                "{page} reads {:?}",
                used.difference(&known)
            );
            assert!(!used.is_empty(), "{page}");
        }
    }

    #[test]
    fn the_web_receiver_is_served_with_its_words() {
        assert!(crate::page().contains(words()) && !crate::page().contains(MARK));
    }

    #[test]
    fn the_words_go_in_as_the_files_say() {
        let page = with_words("const TEXTS = /*luch:words*/{};");
        let words: Value =
            serde_json::from_str(&page["const TEXTS = ".len()..page.len() - 1]).unwrap();
        for (code, file) in LANGUAGES {
            assert_eq!(words[code], serde_json::from_str::<Value>(file).unwrap());
        }
        assert_eq!(words.as_object().unwrap().len(), LANGUAGES.len());
    }
}
