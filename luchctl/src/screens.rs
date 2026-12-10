//! What a show of the screen or a window shows on an X11 desktop that luchd records itself (luchd's x11.rs, LUCH-44):
//! `Screens()` lists the monitors and windows, each with the source that shows it; `luchctl screens` prints them, and
//! `luchctl mirror [r] window` (or `monitor` with several) asks which on the terminal. Elsewhere the portal's
//! dialog asks.

use std::io::{BufRead, IsTerminal, Write};

use serde_json::Value;

/// The monitors (`window` false) or windows of `Screens()` as (source, words), when luchd records the X server.
pub fn choices(v: &Value, window: bool) -> Vec<(String, String)> {
    if v["route"] != "x11" {
        return Vec::new();
    }
    let list = if window {
        &v["windows"]
    } else {
        &v["monitors"]
    };
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let source = e["source"].as_str()?.to_string();
            let (w, h) = (
                e["width"].as_u64().unwrap_or(0),
                e["height"].as_u64().unwrap_or(0),
            );
            let words = if window {
                let (title, app) = (
                    e["title"].as_str().unwrap_or(""),
                    e["app"].as_str().unwrap_or(""),
                );
                match (title.is_empty(), app.is_empty()) {
                    (false, false) => format!("{title} ({app}, {w}x{h})"),
                    (false, true) => format!("{title} ({w}x{h})"),
                    (true, false) => format!("{app} ({w}x{h})"),
                    (true, true) => format!("{} ({w}x{h})", e["id"].as_str().unwrap_or("")),
                }
            } else {
                let primary = if e["primary"] == true {
                    ", primary"
                } else {
                    ""
                };
                format!("{} ({w}x{h}{primary})", e["name"].as_str().unwrap_or(""))
            };
            Some((source, words))
        })
        .collect()
}

/// Whether `source` (`monitor` or `window`) is to be asked about: there are windows to choose, or more than one
/// monitor. A named one (`window:0x…`) or any other source is not.
pub fn to_ask(v: &Value, source: &str) -> Option<Vec<(String, String)>> {
    let window = match source {
        "window" => true,
        "monitor" => false,
        _ => return None,
    };
    let all = choices(v, window);
    let enough = if window { 1 } else { 2 };
    (all.len() >= enough).then_some(all)
}

/// `luchctl screens`: the route and what it can show, a line each with its source.
pub fn print(v: &Value) -> String {
    let mut out = match v["route"].as_str() {
        Some("x11") => "luchd records the X server (no ScreenCast portal here)".to_string(),
        Some("portal-then-x11") => {
            "the desktop's screen-sharing dialog picks (the X server's picture if it refuses)"
                .to_string()
        }
        _ => "the desktop's screen-sharing dialog picks what is shown".to_string(),
    };
    if let Some(e) = v["error"].as_str() {
        out += &format!("\n{e}");
    }
    for (title, window) in [("monitors", false), ("windows", true)] {
        let all = choices(v, window);
        if all.is_empty() {
            continue;
        }
        out += &format!("\n{title}:");
        for (source, words) in all {
            out += &format!("\n  {source:<22} {words}");
        }
    }
    out
}

/// Asks on the terminal which one of `all`: Ok(None) without a terminal (luchd then takes the primary monitor, or
/// the window the person clicks), an error when no answer picks one (an empty line, the end of input).
pub fn ask(all: &[(String, String)], window: bool) -> Result<Option<String>, String> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Ok(None);
    }
    let none = || "nothing was chosen to show".to_string();
    let what = if window {
        "Which window?"
    } else {
        "Which monitor?"
    };
    println!("{what}\n{}", crate::choice::menu(all, None));
    let mut lines = std::io::stdin().lock().lines();
    loop {
        print!("number or name: ");
        let _ = std::io::stdout().flush();
        let line = lines.next().and_then(|l| l.ok()).ok_or_else(none)?;
        if line.trim().is_empty() {
            return Err(none());
        }
        if let Some(source) = crate::choice::pick(&line, all, None) {
            return Ok(Some(source));
        }
        println!("no such {}", if window { "window" } else { "monitor" });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn x11() -> Value {
        json!({"route": "x11",
            "monitors": [
                {"id": "eDP-1", "name": "eDP-1", "width": 1920, "height": 1200, "primary": true, "source": "monitor:eDP-1"},
                {"id": "HDMI-1", "name": "HDMI-1", "width": 1920, "height": 1080, "primary": false, "source": "monitor:HDMI-1"}],
            "windows": [{"id": "0x3a00007", "title": "Notes", "app": "Xed", "width": 800, "height": 600,
                "source": "window:0x3a00007"}]})
    }

    #[test]
    fn the_x11_lists_are_offered_with_their_sources() {
        let w = choices(&x11(), true);
        assert_eq!(
            w,
            vec![("window:0x3a00007".into(), "Notes (Xed, 800x600)".into())]
        );
        let m = choices(&x11(), false);
        assert_eq!(
            m[0],
            ("monitor:eDP-1".into(), "eDP-1 (1920x1200, primary)".into())
        );
        assert_eq!(m.len(), 2);
        assert!(print(&x11()).contains("window:0x3a00007"));
    }

    #[test]
    fn only_a_choice_is_asked_and_only_on_the_x11_route() {
        assert!(to_ask(&x11(), "window").is_some());
        assert!(to_ask(&x11(), "monitor").is_some());
        assert!(
            to_ask(&x11(), "window:0x3a00007").is_none(),
            "named already"
        );
        assert!(to_ask(&x11(), "fast").is_none());
        let mut one = x11();
        one["monitors"].as_array_mut().unwrap().truncate(1);
        assert!(
            to_ask(&one, "monitor").is_none(),
            "one monitor: nothing to choose"
        );
        let portal = json!({"route": "portal", "monitors": [], "windows": []});
        assert!(
            to_ask(&portal, "window").is_none(),
            "the portal's dialog asks"
        );
    }
}
