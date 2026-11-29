//! `luchctl receive on|off|status`: this computer as a receiver too. luch-recv runs as the user service
//! luch-recv.service (contrib/, installed by install.sh); on enables and starts it, off stops and disables it, as the
//! GNOME extension's "Receive on this computer" switch does. luchd is not involved.

use std::process::Command;

pub const UNIT: &str = "luch-recv.service";

/// The systemctl arguments for a `receive` command; None for an unknown one.
pub fn argv(what: &str) -> Option<Vec<&'static str>> {
    Some(match what {
        "on" => vec!["--user", "enable", "--now", UNIT],
        "off" => vec!["--user", "disable", "--now", UNIT],
        "status" => vec!["--user", "show", "--property=LoadState,ActiveState", UNIT],
        _ => return None,
    })
}

/// What `systemctl show` says, in words.
pub fn describe(show: &str) -> &'static str {
    let get = |k: &str| {
        show.lines()
            .find_map(|l| l.trim().strip_prefix(k)?.strip_prefix('='))
            .unwrap_or("")
    };
    match (get("LoadState"), get("ActiveState")) {
        ("not-found", _) | ("", _) => {
            "not installed: run install.sh (it puts luch-recv.service in place)"
        }
        (_, "active" | "activating" | "reloading") => "on: senders list this computer",
        (_, "failed") => "off: it failed; journalctl --user -u luch-recv says why",
        _ => "off",
    }
}

pub fn run(what: &str) -> Result<(), String> {
    let args = argv(what).ok_or_else(|| "usage: luchctl receive on|off|status".to_string())?;
    let out = Command::new("systemctl")
        .args(&args)
        .output()
        .map_err(|e| format!("systemctl: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "systemctl {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let show = |o: &[u8]| describe(&String::from_utf8_lossy(o)).to_string();
    match what {
        "status" => println!("receiving on this computer: {}", show(&out.stdout)),
        _ => {
            let now = Command::new("systemctl")
                .args(argv("status").unwrap())
                .output()
                .map_err(|e| format!("systemctl: {e}"))?;
            println!("receiving on this computer: {}", show(&now.stdout));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_and_off_are_for_this_and_later_logins() {
        assert_eq!(argv("on").unwrap(), ["--user", "enable", "--now", UNIT]);
        assert_eq!(argv("off").unwrap(), ["--user", "disable", "--now", UNIT]);
        assert!(argv("maybe").is_none());
    }

    #[test]
    fn the_state_reads_in_words() {
        assert!(describe("LoadState=loaded\nActiveState=active\n").starts_with("on"));
        assert_eq!(describe("LoadState=loaded\nActiveState=inactive\n"), "off");
        assert!(
            describe("LoadState=not-found\nActiveState=inactive\n").starts_with("not installed")
        );
        assert!(describe("LoadState=loaded\nActiveState=failed").contains("journalctl"));
    }
}
