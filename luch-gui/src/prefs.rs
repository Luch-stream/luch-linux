//! What the window keeps of its own, in `~/.config/luch/gui` beside luchd's files: the theme, the shape of the
//! cards and the language. Everything else is luchd's.

use std::path::{Path, PathBuf};

use crate::i18n;

/// The theme the person chose.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Look {
    /// As the desktop asks.
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Prefs {
    pub look: Look,
    /// One line per receiver; else every way to show always in view.
    pub compact: bool,
    /// A code of a bundled language; `None` follows the system.
    pub language: Option<&'static str>,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            look: Look::System,
            compact: true,
            language: None,
        }
    }
}

/// `$XDG_CONFIG_HOME/luch/gui`, as luchd finds its own directory.
pub fn path(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| var("HOME").map(|home| Path::new(&home).join(".config")))
        .map(|config| config.join("luch").join("gui"))
}

/// The ways picked by hand for TVs, beside the preferences: `gui-ways`, one `id=kind` line each.
pub fn ways_path(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    path(var).map(|p| p.with_file_name("gui-ways"))
}

pub fn parse_ways(text: &str) -> std::collections::HashMap<String, String> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .filter(|(id, kind)| !id.is_empty() && !kind.is_empty())
        .map(|(id, kind)| (id.to_string(), kind.to_string()))
        .collect()
}

pub fn format_ways(ways: &std::collections::HashMap<String, String>) -> String {
    let mut lines: Vec<String> = ways
        .iter()
        .map(|(id, kind)| format!("{id}={kind}\n"))
        .collect();
    lines.sort();
    lines.concat()
}

impl Prefs {
    /// `key=value` lines; what is missing or unknown stays as by default.
    pub fn parse(text: &str) -> Prefs {
        let mut prefs = Prefs::default();
        for line in text.lines() {
            match line.split_once('=') {
                Some(("theme", "light")) => prefs.look = Look::Light,
                Some(("theme", "dark")) => prefs.look = Look::Dark,
                Some(("cards", "full")) => prefs.compact = false,
                Some(("language", code)) => prefs.language = i18n::bundled(code),
                _ => {}
            }
        }
        prefs
    }

    pub fn format(&self) -> String {
        let theme = match self.look {
            Look::System => "system",
            Look::Light => "light",
            Look::Dark => "dark",
        };
        let cards = if self.compact { "compact" } else { "full" };
        let language = self
            .language
            .map(|code| format!("language={code}\n"))
            .unwrap_or_default();
        format!("theme={theme}\ncards={cards}\n{language}")
    }

    pub fn load(path: &Path) -> Prefs {
        std::fs::read_to_string(path).map_or_else(|_| Prefs::default(), |t| Prefs::parse(&t))
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(path, self.format())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_is_read_back() {
        for look in [Look::System, Look::Light, Look::Dark] {
            for (compact, language) in [(true, None), (false, Some("uk"))] {
                let prefs = Prefs {
                    look,
                    compact,
                    language,
                };
                assert_eq!(Prefs::parse(&prefs.format()), prefs);
            }
        }
        assert_eq!(Prefs::parse("language=tlh\n").language, None);
        assert_eq!(Prefs::parse("theme=neon\nsomething"), Prefs::default());
    }

    #[test]
    fn the_ways_picked_are_read_back() {
        let ways: std::collections::HashMap<String, String> = [
            ("tv".to_string(), "airplay".to_string()),
            ("den".into(), "cast".into()),
        ]
        .into();
        assert_eq!(parse_ways(&format_ways(&ways)), ways);
        assert!(parse_ways("=cast\nbroken\n").is_empty());
    }

    #[test]
    fn the_file_is_beside_luchds() {
        let of = |config: Option<&str>| {
            path(|name| match name {
                "XDG_CONFIG_HOME" => config.map(Into::into),
                "HOME" => Some("/home/a".into()),
                _ => None,
            })
        };
        assert_eq!(of(None), Some("/home/a/.config/luch/gui".into()));
        assert_eq!(of(Some("/c")), Some("/c/luch/gui".into()));
    }

    #[test]
    fn saved_into_a_directory_that_was_not_there() {
        let folder = std::env::temp_dir().join(format!("luch-gui-{}", std::process::id()));
        let file = folder.join("luch").join("gui");
        assert_eq!(Prefs::load(&file), Prefs::default());
        let dark = Prefs {
            look: Look::Dark,
            compact: false,
            language: Some("ru"),
        };
        dark.save(&file).unwrap();
        assert_eq!(Prefs::load(&file), dark);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
