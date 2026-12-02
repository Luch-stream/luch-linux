//! The receivers luchd knows, from `Receivers()` (docs/dbus.md).

/// A row of `Receivers()`, the tuple `a(sssssqbb)`: id, name, model, address, interface, control port, whether a
/// control channel is open, whether it is being mirrored to.
pub type Row = (String, String, String, String, String, u16, bool, bool);

#[derive(Clone, Debug, PartialEq)]
pub struct Receiver {
    pub id: String,
    pub name: String,
    pub model: String,
    pub mirroring: bool,
}

impl Receiver {
    /// A TV that runs no Luch is listed too (to play files), but cannot show the screen. A TV that speaks several
    /// ways is one row named by its best one, so these prefixes mean there is no Luch on it.
    pub fn can_mirror(&self) -> bool {
        !(self.id.starts_with("cast:") || self.id.starts_with("dlna:"))
    }

    /// luchd does not say what kind of device this is; a projector usually says so in its name or model.
    pub fn is_projector(&self) -> bool {
        [&self.name, &self.model].iter().any(|text| {
            let text = text.to_lowercase();
            ["projector", "проектор", "проєктор"]
                .iter()
                .any(|word| text.contains(word))
        })
    }
}

impl From<Row> for Receiver {
    fn from((id, name, model, _, _, _, _, mirroring): Row) -> Self {
        Receiver {
            id,
            name,
            model,
            mirroring,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, name: &str, model: &str, mirroring: bool) -> Row {
        let empty = String::new();
        (
            id.into(),
            name.into(),
            model.into(),
            empty.clone(),
            empty,
            0,
            false,
            mirroring,
        )
    }

    #[test]
    fn a_row_keeps_what_the_window_shows() {
        let r = Receiver::from(row("0b6f", "Living room TV", "Android TV", true));
        assert_eq!(
            (
                r.id.as_str(),
                r.name.as_str(),
                r.model.as_str(),
                r.mirroring
            ),
            ("0b6f", "Living room TV", "Android TV", true)
        );
    }

    #[test]
    fn only_a_tv_with_luch_can_show_the_screen() {
        let can = |id| Receiver::from(row(id, "TV", "", false)).can_mirror();
        assert!(can("0b6f1c2a-4a0e-4c1b-9d3a-2f6f0c9b8e11"));
        assert!(!can("cast:1c4f"));
        assert!(!can("dlna:5f1c"));
    }

    #[test]
    fn a_projector_is_known_by_its_name_or_model() {
        let is = |name, model| Receiver::from(row("a", name, model, false)).is_projector();
        assert!(is("Bedroom", "Smart Projector"));
        assert!(is("Проєктор у спальні", ""));
        assert!(!is("Living room TV", "Chromecast"));
    }
}
