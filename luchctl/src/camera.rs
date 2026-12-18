//! `luchctl camera`: phones' cameras and microphones as this computer's (luchd's `dev.luch.Camera1`,
//! docs/camera.md).

use serde_json::{json, Map, Value};

#[zbus::proxy(
    interface = "dev.luch.Camera1",
    default_service = "dev.luch.Luch1",
    default_path = "/dev/luch/Luch1"
)]
trait Camera1 {
    #[zbus(property(emits_changed_signal = "false"))]
    fn available(&self) -> zbus::Result<bool>;
    #[zbus(property(emits_changed_signal = "false"))]
    fn phones(&self) -> zbus::Result<String>;
    fn enable(&self, id: &str, options: &str) -> zbus::Result<String>;
    fn disable(&self, id: &str) -> zbus::Result<()>;
    fn start(&self, id: &str) -> zbus::Result<()>;
    fn stop(&self, id: &str) -> zbus::Result<()>;
    fn change(&self, id: &str, change: &str) -> zbus::Result<()>;
    fn state(&self, id: &str) -> zbus::Result<String>;
}

pub const USAGE: &str = "camera [list] | camera enable [phone] [camera|mic] [WxH] [<n>fps] [front|back|lens=<id>] \
| camera disable|start|stop|state [phone] | camera set [phone] [front|back|next|lens=<id>] [torch=on|off] [zoom=<x>] [WxH] [<n>fps]";

/// "1280x720" as a size.
fn size(word: &str) -> Option<(u64, u64)> {
    let (w, h) = word.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// The words after `enable <phone>` or `set <phone>` as the JSON object luchd takes; `set` also takes the torch and
/// the zoom, `enable` which of the two nodes there are.
pub fn options(words: &[&str], set: bool) -> Result<Value, String> {
    let mut o = Map::new();
    for word in words {
        let (key, value) = word.split_once('=').unwrap_or((word, ""));
        let on = |v: &str| match v {
            "on" | "true" | "1" => Ok(true),
            "off" | "false" | "0" => Ok(false),
            _ => Err(format!("{key} is on or off, not '{v}'")),
        };
        match (key, value) {
            ("front" | "back" | "external", "") => {
                o.insert("lens".into(), json!(key));
            }
            ("next", "") if set => {
                o.insert("lens".into(), json!("next"));
            }
            ("lens", v) if !v.is_empty() => {
                o.insert("lens".into(), json!(v));
            }
            ("torch", v) if set => {
                o.insert("torch".into(), json!(on(v)?));
            }
            ("zoom", v) if set => {
                let z: f64 = v
                    .parse()
                    .map_err(|_| format!("zoom is a number, not '{v}'"))?;
                o.insert("zoom".into(), json!(z));
            }
            ("camera", "") if !set => {
                o.insert("video".into(), json!(true));
                o.insert("audio".into(), json!(false));
            }
            ("mic" | "microphone", "") if !set => {
                o.insert("video".into(), json!(false));
                o.insert("audio".into(), json!(true));
            }
            ("both", "") if !set => {
                o.insert("video".into(), json!(true));
                o.insert("audio".into(), json!(true));
            }
            (w, "") if size(w).is_some() => {
                let (width, height) = size(w).unwrap_or_default();
                o.insert("width".into(), json!(width));
                o.insert("height".into(), json!(height));
            }
            (w, "")
                if w.strip_suffix("fps")
                    .is_some_and(|n| n.parse::<u64>().is_ok()) =>
            {
                let fps: u64 = w.trim_end_matches("fps").parse().unwrap_or(30);
                o.insert("fps".into(), json!(fps));
            }
            _ => {
                return Err(format!(
                    "'{word}' is not understood\nusage: luchctl {USAGE}"
                ))
            }
        }
    }
    Ok(Value::Object(o))
}

/// What is asked of a phone, in words: "camera 1280x720@30 (front) + microphone".
fn asked(options: &Value) -> String {
    let mut parts = Vec::new();
    if options["video"] == true {
        let lens = options["lens"]
            .as_str()
            .map(|l| format!(" ({l})"))
            .unwrap_or_default();
        parts.push(format!(
            "camera {}x{}@{}{lens}",
            options["width"], options["height"], options["fps"]
        ));
    }
    if options["audio"] == true {
        parts.push("microphone".into());
    }
    parts.join(" + ")
}

/// A phone's state in a line: "on: video/hevc 1280x720@30, back lens, audio/pcm".
pub fn state_line(s: &Value) -> String {
    let mut line = s["state"].as_str().unwrap_or("?").to_string();
    if let Some(r) = s["reason"].as_str() {
        line += &format!(" ({r})");
    }
    if let Some(d) = s["detail"].as_str() {
        line += &format!(": {d}");
    }
    let mut what = Vec::new();
    if let Some(v) = s["video"].as_object() {
        let mut video = format!(
            "{} {}x{}@{}",
            v["codec"].as_str().unwrap_or("?"),
            v["width"],
            v["height"],
            v["fps"]
        );
        if let Some(f) = v.get("facing").and_then(Value::as_str) {
            video += &format!(", {f} lens");
        }
        if v.get("torch") == Some(&json!(true)) {
            video += ", torch on";
        }
        if let Some(z) = v.get("zoom").and_then(Value::as_f64).filter(|z| *z != 1.0) {
            video += &format!(", zoom {z}");
        }
        if let Some(r) = v
            .get("rotation")
            .and_then(Value::as_u64)
            .filter(|r| *r != 0)
        {
            video += &format!(", turned {r}");
        }
        what.push(video);
    }
    if let Some(a) = s["audio"].as_object() {
        what.push(a["codec"].as_str().unwrap_or("?").to_string());
    }
    if !what.is_empty() {
        line += &format!(": {}", what.join(", "));
    }
    let used: Vec<&str> = ["camera", "microphone"]
        .into_iter()
        .filter(|k| s["used"][k] == true)
        .collect();
    if !used.is_empty() {
        line += &format!("; in use: {}", used.join(" and "));
    }
    line
}

/// The list as text, one phone a line.
pub fn list(phones: &Value) -> String {
    let rows = phones.as_array().map(Vec::as_slice).unwrap_or_default();
    if rows.is_empty() {
        return "no phone has offered its camera yet: connect to one with Luch on it (`luchctl connect <phone>`); \
                it offers its camera to a paired computer"
            .into();
    }
    rows.iter()
        .map(|r| {
            let lenses: Vec<String> = r["camera"]["lenses"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|l| {
                    format!(
                        "{} {}",
                        l["facing"].as_str().unwrap_or("?"),
                        l["max"].as_str().unwrap_or("")
                    )
                })
                .collect();
            let offers = if lenses.is_empty() {
                "microphone only".to_string()
            } else {
                lenses.join(", ")
            };
            let mut line = format!(
                "{}  {}  [{offers}]",
                r["name"].as_str().unwrap_or("?"),
                r["id"].as_str().unwrap_or("?")
            );
            if r["enabled"] == true {
                line += &format!(
                    "\n    enabled: {}\n    {}",
                    asked(&r["options"]),
                    state_line(&r["state"])
                );
            } else {
                line += "\n    not enabled (`luchctl camera enable`)";
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The phone meant by `key` (its id or its name), or the only one there is.
fn phone(phones: &Value, key: Option<&str>) -> Result<String, String> {
    let rows = phones.as_array().map(Vec::as_slice).unwrap_or_default();
    let id = |r: &Value| r["id"].as_str().unwrap_or_default().to_string();
    let Some(key) = key else {
        return match rows {
            [one] => Ok(id(one)),
            [] => Err(list(phones)),
            _ => Err("several phones offer a camera: name one (see `luchctl camera`)".into()),
        };
    };
    let hits: Vec<&Value> = rows
        .iter()
        .filter(|r| {
            r["id"] == key
                || r["name"]
                    .as_str()
                    .is_some_and(|n| n.eq_ignore_ascii_case(key))
        })
        .collect();
    match hits.as_slice() {
        [one] => Ok(id(one)),
        [] => Err(format!(
            "no phone '{key}' offers a camera (see `luchctl camera`)"
        )),
        _ => Err(format!("'{key}' is ambiguous, use the id")),
    }
}

/// Whether `word` is one of `options`' words rather than a phone's name.
fn is_option(word: &str, set: bool) -> bool {
    options(&[word], set).is_ok()
}

pub async fn run(
    conn: &zbus::Connection,
    args: &[&str],
    e: impl Fn(zbus::Error) -> String,
) -> Result<(), String> {
    let p = Camera1Proxy::new(conn).await.map_err(|x| x.to_string())?;
    let phones = || async {
        let text = p.phones().await.map_err(&e)?;
        serde_json::from_str::<Value>(&text).map_err(|x| x.to_string())
    };
    match args {
        [] | ["list"] => {
            if !p.available().await.map_err(&e)? {
                println!("PipeWire is not installed here: a phone's camera needs it");
            }
            println!("{}", list(&phones().await?));
        }
        [verb @ ("enable" | "set"), rest @ ..] => {
            let set = *verb == "set";
            let (key, words) = match rest.split_first() {
                Some((first, more)) if !is_option(first, set) => (Some(*first), more),
                _ => (None, rest),
            };
            let id = phone(&phones().await?, key)?;
            let o = options(words, set)?.to_string();
            if set {
                p.change(&id, &o).await.map_err(&e)?;
            } else {
                let row: Value =
                    serde_json::from_str(&p.enable(&id, &o).await.map_err(&e)?).unwrap_or_default();
                println!(
                    "{}: {}\nprograms see it as \"{} (Luch)\"; the phone is asked when one opens it",
                    row["name"].as_str().unwrap_or(&id),
                    asked(&row["options"]),
                    row["name"].as_str().unwrap_or("the phone")
                );
            }
        }
        [verb @ ("disable" | "start" | "stop" | "state"), key @ ..] if key.len() <= 1 => {
            let id = phone(&phones().await?, key.first().copied())?;
            match *verb {
                "disable" => p.disable(&id).await.map_err(&e)?,
                "start" => p.start(&id).await.map_err(&e)?,
                "stop" => p.stop(&id).await.map_err(&e)?,
                _ => {
                    let s: Value = serde_json::from_str(&p.state(&id).await.map_err(&e)?)
                        .map_err(|x| x.to_string())?;
                    println!("{}", state_line(&s));
                }
            }
        }
        _ => return Err(format!("usage: luchctl {USAGE}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_become_what_luchd_takes() {
        assert_eq!(
            options(&["mic"], false).unwrap(),
            json!({"video": false, "audio": true})
        );
        assert_eq!(
            options(&["camera", "1920x1080", "60fps", "front"], false).unwrap(),
            json!({"video": true, "audio": false, "width": 1920, "height": 1080, "fps": 60, "lens": "front"})
        );
        assert_eq!(
            options(&["next", "torch=on", "zoom=2.5"], true).unwrap(),
            json!({"lens": "next", "torch": true, "zoom": 2.5})
        );
        assert_eq!(options(&["lens=2"], true).unwrap(), json!({"lens": "2"}));
        assert_eq!(options(&[], false).unwrap(), json!({}));
        // The torch is the running camera's, not an option of the node; a word nobody knows is said so.
        assert!(options(&["torch=on"], false).is_err());
        assert!(options(&["torch=maybe"], true).is_err());
        assert!(options(&["mic"], true).is_err());
        assert!(options(&["bright"], true).unwrap_err().contains("usage"));
    }

    #[test]
    fn a_phone_is_meant_by_name_or_id_or_being_the_only_one() {
        let phones = json!([{"id": "a1", "name": "Pixel"}, {"id": "b2", "name": "Galaxy"}]);
        assert_eq!(phone(&phones, Some("pixel")).unwrap(), "a1");
        assert_eq!(phone(&phones, Some("b2")).unwrap(), "b2");
        assert!(phone(&phones, None).unwrap_err().contains("several"));
        assert!(phone(&phones, Some("Nokia"))
            .unwrap_err()
            .contains("no phone 'Nokia'"));
        assert_eq!(
            phone(&json!([{"id": "a1", "name": "Pixel"}]), None).unwrap(),
            "a1"
        );
        assert!(phone(&json!([]), None)
            .unwrap_err()
            .contains("no phone has offered"));
        // A phone's name is no option, an option no name.
        assert!(
            !is_option("Pixel", false) && is_option("1280x720", false) && is_option("front", true)
        );
    }

    #[test]
    fn the_list_and_the_state_read_as_lines() {
        let on = json!({"state": "on", "used": {"camera": true, "microphone": false},
            "video": {"codec": "video/hevc", "width": 1280, "height": 720, "fps": 30, "facing": "back", "torch": true,
                "zoom": 2.0, "rotation": 90},
            "audio": {"codec": "audio/pcm"}});
        assert_eq!(
            state_line(&on),
            "on: video/hevc 1280x720@30, back lens, torch on, zoom 2, turned 90, audio/pcm; in use: camera"
        );
        assert_eq!(
            state_line(
                &json!({"state": "off", "reason": "busy", "detail": "Office PC is using the camera"})
            ),
            "off (busy): Office PC is using the camera"
        );
        let phones = json!([{"id": "a1", "name": "Pixel", "enabled": true,
            "camera": {"lenses": [{"facing": "back", "max": "1920x1080"}, {"facing": "front", "max": "1280x720"}]},
            "options": {"video": true, "audio": true, "width": 1280, "height": 720, "fps": 30, "lens": "front"},
            "state": {"state": "off", "reason": "idle"}},
            {"id": "b2", "name": "Old phone", "enabled": false, "camera": {"lenses": []}}]);
        assert_eq!(
            list(&phones),
            "Pixel  a1  [back 1920x1080, front 1280x720]\n    enabled: camera 1280x720@30 (front) + microphone\n    \
             off (idle)\nOld phone  b2  [microphone only]\n    not enabled (`luchctl camera enable`)"
        );
    }
}
