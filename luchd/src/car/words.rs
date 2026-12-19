//! The words on Luch's car screen, in the desktop's language (English, Russian, Ukrainian; others get English).

fn lang() -> &'static str {
    let l = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
        .unwrap_or_default();
    match l.get(..2) {
        Some("ru") => "ru",
        Some("uk") => "uk",
        _ => "en",
    }
}

pub fn title() -> &'static str {
    match lang() {
        "ru" | "uk" => "Луч",
        _ => "Luch",
    }
}

/// Under the clock: the computer is with the car.
pub fn status(car: &str) -> String {
    let car = car.trim();
    match (lang(), car.is_empty()) {
        ("ru", true) => "Компьютер подключён к машине".into(),
        ("ru", false) => format!("Компьютер подключён: {car}"),
        ("uk", true) => "Комп'ютер під'єднано до машини".into(),
        ("uk", false) => format!("Комп'ютер під'єднано: {car}"),
        (_, true) => "This computer is connected to the car".into(),
        (_, false) => format!("This computer is connected: {car}"),
    }
}

/// At the bottom: what a tap does, or why it does nothing now.
pub fn hint(moving: bool) -> String {
    match (lang(), moving) {
        ("ru", false) => "Коснитесь, чтобы показать экран компьютера".into(),
        ("ru", true) => "Во время движения экран не показывается".into(),
        ("uk", false) => "Торкніться, щоб показати екран комп'ютера".into(),
        ("uk", true) => "Під час руху екран не показується".into(),
        (_, false) => "Tap to show this computer's screen".into(),
        (_, true) => "The screen is not shown while driving".into(),
    }
}
