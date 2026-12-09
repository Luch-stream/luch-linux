//! The text rule of PROTOCOL.md 4b, as on every side: what a page or another device made up (an episode's title, a
//! show's title and its sender's name, 4o) is shown as one plain line.

/// At most this many code points.
pub const TEXT_MAX: usize = 200;

/// Control, invisible and direction characters (line breaks, U+2028, U+200B, U+202E…) as a space, runs of spaces as
/// one, trimmed, at most 200 code points, trimmed again.
pub fn line(s: &str) -> String {
    let unsafe_char = |c: char| {
        c.is_control()
            || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}'
                | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
    };
    let spaced: String = s
        .chars()
        .map(|c| if unsafe_char(c) { ' ' } else { c })
        .collect();
    let one = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    one.chars()
        .take(TEXT_MAX)
        .collect::<String>()
        .trim_end()
        .to_string()
}
