//! The words on Luch's car screen, in the desktop's language (lang/*.ftl, `car-*`; others get English).

use crate::i18n;

fn lang() -> &'static str {
    crate::update::lang()
}

pub fn title() -> String {
    i18n::t(lang(), "car-title")
}

/// Under the clock: the computer is with the car.
pub fn status(car: &str) -> String {
    let car = car.trim();
    if car.is_empty() {
        i18n::t(lang(), "car-status-unnamed")
    } else {
        i18n::tf(lang(), "car-status", &[("car", car)])
    }
}

/// At the bottom: what a tap does, or why it does nothing now.
pub fn hint(moving: bool) -> String {
    if moving {
        i18n::t(lang(), "car-hint-moving")
    } else {
        i18n::t(lang(), "car-hint")
    }
}
