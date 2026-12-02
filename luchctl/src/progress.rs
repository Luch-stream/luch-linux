//! `luchctl update now` on a terminal: one line redrawn while the release downloads. A flashlight (Luch is a beam of
//! light) lights the way as far as the download has come.

/// The width of the beam at 100%.
const WIDTH: usize = 30;

/// What the terminal can draw.
#[derive(Clone, Copy)]
pub struct Style {
    pub unicode: bool,
    pub color: bool,
}

/// Whether the terminal's locale draws Unicode.
pub fn unicode(var: impl Fn(&str) -> Option<String>) -> bool {
    ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .filter_map(var)
        .find(|v| !v.is_empty())
        .is_some_and(|v| {
            let v = v.to_lowercase();
            v.contains("utf-8") || v.contains("utf8")
        })
}

/// The torch, the lit part of its beam and the dark rest. `flicker` makes the beam's tip shimmer.
fn beam(
    percent: u64,
    width: usize,
    flicker: bool,
    unicode: bool,
) -> (&'static str, String, String) {
    let lit = width * percent.min(100) as usize / 100;
    let (torch, body, tip, dark) = match (unicode, flicker) {
        (true, false) => ("▐█◗", '▓', ['▒', '░'], '·'),
        (true, true) => ("▐█◗", '▓', ['▓', '▒'], '·'),
        (false, false) => ("[=D", '=', ['-', '-'], '.'),
        (false, true) => ("[=D", '=', ['=', '~'], '.'),
    };
    // The last two lit cells fade out, until the beam reaches the end.
    let fading = if lit < width { lit.min(tip.len()) } else { 0 };
    let light = std::iter::repeat_n(body, lit - fading)
        .chain(tip[tip.len() - fading..].iter().copied())
        .collect();
    (
        torch,
        light,
        std::iter::repeat_n(dark, width - lit).collect(),
    )
}

/// The whole line, redrawn over itself.
pub fn line(latest: &str, percent: u64, flicker: bool, style: Style) -> String {
    let (torch, light, dark) = beam(percent, WIDTH, flicker, style.unicode);
    let paint = |code: &str, text: &str| match style.color {
        true => format!("\x1b[{code}m{text}\x1b[0m"),
        false => text.to_string(),
    };
    let percent = percent.min(100);
    // Back to the start of the line, and clear what a longer line left behind.
    format!(
        "\rdownloading Luch {latest} {}{}{} {percent:>3}%\x1b[K",
        paint("1", torch),
        paint("1;33", &light),
        paint("2", &dark),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_beam_reaches_as_far_as_the_download() {
        let at = |p| {
            let (_, light, dark) = beam(p, 6, false, true);
            light + &dark
        };
        assert_eq!(at(0), "······");
        assert_eq!(at(17), "░·····");
        assert_eq!(at(50), "▓▒░···");
        assert_eq!(at(100), "▓▓▓▓▓▓");
        assert_eq!(at(250), "▓▓▓▓▓▓");
    }

    #[test]
    fn the_tip_shimmers_and_ascii_terminals_get_ascii() {
        assert_eq!(beam(50, 6, true, true).1, "▓▓▒");
        assert_eq!(
            beam(50, 6, false, false),
            ("[=D", "=--".into(), "...".into())
        );
    }

    #[test]
    fn colour_only_when_wanted() {
        let plain = Style {
            unicode: true,
            color: false,
        };
        let text = line("0.5.2", 7, false, plain);
        assert!(text.starts_with("\rdownloading Luch 0.5.2 ▐█◗▒░"));
        assert!(text.ends_with("   7%\x1b[K"));
        assert!(!text.contains("\x1b[1;33m"));
        let color = Style {
            color: true,
            ..plain
        };
        assert!(line("0.5.2", 7, false, color).contains("\x1b[1;33m▒░\x1b[0m"));
    }

    #[test]
    fn unicode_by_the_locale() {
        let of = |v: &str| unicode(|name| (name == "LANG").then(|| v.to_string()));
        assert!(of("uk_UA.UTF-8") && of("en_US.utf8"));
        assert!(!of("C") && !unicode(|_| None));
    }
}
