//! The TV's volume from this computer (PROTOCOL.md 4e). While a session sends this computer's sound and plays none
//! of it here (LocalAudio off), the default output is luchd's null sink `luch_cast`: the volume keys then change that
//! sink, and luchd moves the TV's volume a step up or down with them. The null sink is made with its monitor taken
//! before its volume (`monitor.channel-volumes=false`: PipeWire 1.6 takes it after by default), so the sound itself is
//! not turned down twice. While a group plays here in step too (in_step.rs), the null sink is the default as well,
//! and this computer's own output moves as the keys move the null sink.

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};

const SINK: &str = "luch_cast";

/// The `volume` message for a word from luchctl or D-Bus: "40", "+", "-", "mute", "unmute".
pub fn message(what: &str) -> Result<Value, String> {
    Ok(match what.trim() {
        "+" | "up" => json!({"t": "volume", "step": 1}),
        "-" | "down" => json!({"t": "volume", "step": -1}),
        "mute" => json!({"t": "volume", "muted": true}),
        "unmute" => json!({"t": "volume", "muted": false}),
        n => {
            let level: u8 = n
                .trim_end_matches('%')
                .parse()
                .ok()
                .filter(|l| *l <= 100)
                .ok_or(format!("volume: 0..100, +, -, mute or unmute, not {n}"))?;
            json!({"t": "volume", "level": level})
        }
    })
}

/// The first percentage in `pactl get-sink-volume` output.
pub fn parse_percent(out: &str) -> Option<u8> {
    out.split('/')
        .map(str::trim)
        .find_map(|p| {
            p.strip_suffix('%')
                .and_then(|n| n.trim().parse::<u32>().ok())
        })
        .map(|p| p.min(100) as u8)
}

fn pactl(args: &[&str]) -> Option<String> {
    let o = std::process::Command::new("pactl")
        .env("LC_ALL", "C")
        .args(args)
        .output()
        .ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// The cast sink's level and mute, when it is the default output now.
fn cast_sink_volume() -> Option<(u8, bool)> {
    if pactl(&["get-default-sink"])?.trim() != SINK {
        return None;
    }
    let level = parse_percent(&pactl(&["get-sink-volume", SINK])?)?;
    let muted = pactl(&["get-sink-mute", SINK])?.contains("yes");
    Some((level, muted))
}

/// This computer's own output moved as the keys moved the null sink: by as much, never to its level (the null sink
/// starts at 100 %, the speakers may be at 18 %).
fn follow_here(sink: &str, before: (u8, bool), now: (u8, bool)) {
    if let Some(step) = here_step(before, now) {
        let _ = pactl(&["set-sink-volume", sink, &step]);
    }
    if now.1 != before.1 {
        let _ = pactl(&["set-sink-mute", sink, if now.1 { "1" } else { "0" }]);
    }
}

/// `pactl set-sink-volume`'s relative argument for a move of the keys, None when the level did not move.
fn here_step(before: (u8, bool), now: (u8, bool)) -> Option<String> {
    match now.0.cmp(&before.0) {
        std::cmp::Ordering::Greater => Some(format!("+{}%", now.0 - before.0)),
        std::cmp::Ordering::Less => Some(format!("-{}%", before.0 - now.0)),
        std::cmp::Ordering::Equal => None,
    }
}

/// What a change of the cast sink means for the TV: a step up or down, or mute on/off. Steps, not the level
/// itself: the TV keeps its own volume, and the keys only move it (a laptop at 80 % must not set the TV to 80 %).
pub fn change(before: (u8, bool), now: (u8, bool)) -> Option<Value> {
    if now.1 != before.1 {
        return Some(json!({"t": "volume", "muted": now.1}));
    }
    match now.0.cmp(&before.0) {
        std::cmp::Ordering::Greater => Some(json!({"t": "volume", "step": 1})),
        std::cmp::Ordering::Less => Some(json!({"t": "volume", "step": -1})),
        std::cmp::Ordering::Equal => None,
    }
}

/// Calls `tell` with a `volume` message whenever the cast sink's volume moves (the keys while a session sends the
/// sound). Runs as long as `pactl subscribe` does.
pub async fn follow(mut tell: impl FnMut(Value) + Send) {
    let mut cmd = tokio::process::Command::new("pactl");
    // Its events are read: in English whatever the desktop's language ("Событие «изменение»…" otherwise).
    cmd.arg("subscribe")
        .env("LC_ALL", "C")
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true);
    // kill_on_drop needs luchd to end in order; a luchd that is killed (a service stop) left `pactl subscribe` behind,
    // and in a Flatpak that kept the old sandbox alive, one more at every restart. The kernel ends it with luchd.
    // SAFETY: prctl is async-signal-safe and touches only the child between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let Ok(mut child) = cmd.spawn() else {
        return;
    };
    let Some(out) = child.stdout.take() else {
        return;
    };
    let mut lines = BufReader::new(out).lines();
    let mut last: Option<(u8, bool)> = None;
    while let Ok(Some(line)) = lines.next_line().await {
        if line.contains("'change' on server") {
            // Another default output: a branch playing here in step is quiet until the session follows it.
            let _ = tokio::task::spawn_blocking(crate::mirror::output_changed).await;
            continue;
        }
        if !line.contains("'change' on sink #") {
            continue;
        }
        let now = tokio::task::spawn_blocking(cast_sink_volume)
            .await
            .ok()
            .flatten();
        if let (Some(before), Some(now)) = (last, now) {
            if let Some(m) = change(before, now) {
                tell(m);
                if let Some(own) = crate::mirror::in_step_volume_target() {
                    // This computer plays in step: its own output moves as the keys moved the null sink.
                    tokio::task::spawn_blocking(move || follow_here(&own, before, now));
                }
            }
        }
        last = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        assert_eq!(message("40").unwrap(), json!({"t": "volume", "level": 40}));
        assert_eq!(message("40%").unwrap()["level"], 40);
        assert_eq!(message("+").unwrap()["step"], 1);
        assert_eq!(message("down").unwrap()["step"], -1);
        assert_eq!(message("mute").unwrap()["muted"], true);
        assert!(message("140").is_err());
        assert!(message("loud").is_err());
    }

    #[test]
    fn this_computer_moves_by_as_much_as_the_keys() {
        assert_eq!(here_step((100, false), (95, false)).as_deref(), Some("-5%"));
        assert_eq!(here_step((40, false), (45, false)).as_deref(), Some("+5%"));
        assert_eq!(here_step((40, false), (40, true)), None);
    }

    #[test]
    fn keys_move_the_tv_by_steps() {
        assert_eq!(change((50, false), (55, false)).unwrap()["step"], 1);
        assert_eq!(change((50, false), (45, false)).unwrap()["step"], -1);
        assert_eq!(change((50, false), (50, true)).unwrap()["muted"], true);
        assert!(change((50, false), (50, false)).is_none());
        // Never a level: a loud laptop must not make the TV loud.
        assert!(change((10, false), (90, false))
            .unwrap()
            .get("level")
            .is_none());
    }

    #[test]
    fn pactl_output() {
        let out = "Volume: front-left: 32768 /  50% / -18.06 dB,   front-right: 32768 /  50% / -18.06 dB\n        balance 0.00\n";
        assert_eq!(parse_percent(out), Some(50));
        assert_eq!(
            parse_percent("Volume: mono: 98304 / 150% / 10.57 dB"),
            Some(100)
        );
        assert_eq!(parse_percent("nothing"), None);
    }
}

#[cfg(test)]
mod every_pactl {
    /// pactl speaks the desktop's language, and luchd reads what it says: every pactl luchd runs, in English. A
    /// Russian desktop never found the call's stream nor followed the TV's volume keys.
    #[test]
    fn every_pactl_luchd_runs_speaks_english() {
        let src = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let mut files = vec![std::path::PathBuf::from(src)];
        let mut bad = Vec::new();
        while let Some(p) = files.pop() {
            if p.is_dir() {
                files.extend(std::fs::read_dir(&p).unwrap().map(|e| e.unwrap().path()));
                continue;
            }
            if p.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&p).unwrap();
            for (i, _) in text.match_indices("Command::new(\"pactl\")") {
                let after = &text[i..text.len().min(i + 400)];
                let call = after.split(';').next().unwrap_or(after);
                let next = after.split("cmd.").nth(1).unwrap_or("");
                if !call.contains("LC_ALL")
                    && !next.contains("LC_ALL")
                    && !after[..after.len().min(300)].contains("LC_ALL")
                {
                    bad.push(format!("{}:{}", p.display(), text[..i].lines().count() + 1));
                }
            }
        }
        assert!(bad.is_empty(), "pactl without LC_ALL=C: {bad:?}");
    }
}
