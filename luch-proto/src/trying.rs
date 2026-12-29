//! Experiments, off unless named: `LUCH_TRY=fec,burst` in the environment (`all`: every one). The names are the same
//! in every Luch; one not known here is another's.

/// What this Luch can try:
/// - `fec`: parity shards with every video frame (PROTOCOL.md 4), a lost datagram is put back without a keyframe;
/// - `burst`: no pause between the first 64 datagrams of a frame;
/// - `idr`: a lone receiver's keyframe requests are answered every 120 ms, not every 500;
/// - `cap`: luch-kms sends no more pictures a second than its encoder was told of, also from a 120 Hz screen;
/// - `tear`: luch-win's receiver shows a picture without waiting for the screen's refresh (a tear line may show).
pub const NAMES: [&str; 5] = ["fec", "burst", "idr", "cap", "tear"];

fn named(list: &str, name: &str) -> bool {
    list.split([',', ' '])
        .any(|n| n.eq_ignore_ascii_case(name) || n.eq_ignore_ascii_case("all"))
}

pub fn on(name: &str) -> bool {
    debug_assert!(NAMES.contains(&name));
    static LIST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    named(
        LIST.get_or_init(|| {
            let list = std::env::var("LUCH_TRY").unwrap_or_default();
            if !list.is_empty() {
                let on: Vec<_> = NAMES.into_iter().filter(|n| named(&list, n)).collect();
                eprintln!("[luch] trying: {}", on.join(", "));
            }
            list
        }),
        name,
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_list_names_experiments() {
        assert!(!super::named("", "fec"));
        assert!(super::named("burst, FEC", "fec"));
        assert!(!super::named("burst", "fec"));
        assert!(super::named("all", "fec"));
    }
}
