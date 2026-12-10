//! The live numbers of a show, from `Stats(id)`.

use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    /// Frames a second this computer sends; zero until the first picture.
    pub fps: u32,
    /// Capture to decoded picture, without the screen's own delay.
    pub latency_ms: Option<u32>,
    /// The stream's size, e.g. `1920x1080`.
    pub res: Option<String>,
    /// This computer is asked for the picture: its screen-sharing dialog waits for an answer, or (`click`) a click on
    /// the window to show (LUCH-44: an X11 desktop where luchd records the X server itself).
    pub asking: bool,
    /// What `asking` waits for is a click on a window, not a dialog (luchd's `asks`, docs/dbus.md).
    pub click: bool,
    /// luchd has numbers of this computer's side, which it has from the moment a show runs.
    pub running: bool,
    /// The receiver plays in step with others (`MirrorGroup`); every member's `Stats` has the same.
    pub group: Option<Group>,
}

/// The `group` part of `Stats`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    pub id: String,
    /// `interactive` or `watch`.
    pub mode: String,
    pub sound_only: bool,
    /// How late the picture and the sound play after the capture, D.
    pub video_ms: u32,
    pub audio_ms: u32,
    /// The receivers playing now.
    pub members: Vec<Member>,
    /// This computer, when it may play in step (`LocalInStep`).
    pub local: Option<Local>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Member {
    pub id: String,
    pub name: String,
    /// `video`, `audio` or `both`.
    pub role: String,
    /// Its own correction, positive = later.
    pub offset_ms: i32,
}

/// This computer in a group.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Local {
    /// The setting.
    pub in_step: bool,
    pub playing: bool,
    pub offset_ms: i32,
    /// Its output needs more than the group waits: its sound comes late.
    pub late: bool,
    /// Why it does not play, in luchd's word (`off`, `local_audio_off`, `no_cast_sink`, …).
    pub why: Option<String>,
}

fn number(x: &Value) -> Option<u32> {
    x.as_f64().map(|n| n.round().max(0.0) as u32)
}

fn signed(x: &Value) -> i32 {
    x.as_f64().map_or(0, |n| n.round() as i32)
}

fn text(x: &Value) -> String {
    x.as_str().unwrap_or_default().into()
}

impl Stats {
    /// luchd answers `{}` while nothing is shown; anything unreadable counts as that too.
    pub fn parse(json: &str) -> Stats {
        let v: Value = serde_json::from_str(json).unwrap_or_default();
        Stats {
            fps: number(&v["sender"]["fps"]).unwrap_or(0),
            latency_ms: number(&v["est_ms"]),
            res: v["sender"]["res"].as_str().map(String::from),
            asking: v["state"] == "asking",
            click: v["state"] == "asking" && v["asks"] == "click",
            running: v["sender"].is_object(),
            group: Group::parse(&v["group"]),
        }
    }
}

impl Group {
    fn parse(g: &Value) -> Option<Group> {
        let members = g["members"].as_array()?;
        Some(Group {
            id: text(&g["id"]),
            mode: text(&g["mode"]),
            sound_only: g["sound_only"] == true,
            video_ms: number(&g["d_video_ms"]).unwrap_or(0),
            audio_ms: number(&g["d_audio_ms"]).unwrap_or(0),
            members: members
                .iter()
                .map(|m| Member {
                    id: text(&m["id"]),
                    name: text(&m["name"]),
                    role: text(&m["role"]),
                    offset_ms: signed(&m["offset_ms"]),
                })
                .collect(),
            local: g["local"].is_object().then(|| {
                let l = &g["local"];
                Local {
                    in_step: l["in_step"] == true,
                    playing: l["playing"] == true,
                    offset_ms: signed(&l["offset_ms"]),
                    late: l["late"] == true,
                    why: l["why"].as_str().map(String::from),
                }
            }),
        })
    }

    pub fn has(&self, id: &str) -> bool {
        self.members.iter().any(|m| m.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_show() {
        let s = Stats::parse(
            r#"{"est_ms": 13.5, "sender": {"fps": 45, "res": "1920x1080"}, "receiver": {"fps": 47}}"#,
        );
        assert_eq!(
            s,
            Stats {
                fps: 45,
                latency_ms: Some(14),
                res: Some("1920x1080".into()),
                asking: false,
                click: false,
                running: true,
                group: None,
            }
        );
    }

    #[test]
    fn waiting_for_the_screen_sharing_dialog() {
        assert!(Stats::parse(r#"{"state": "asking"}"#).asking);
        let dialog = Stats::parse(r#"{"state": "asking", "asks": "dialog"}"#);
        assert!(dialog.asking && !dialog.click);
    }

    #[test]
    fn waiting_for_a_click_on_a_window() {
        let s = Stats::parse(r#"{"state": "asking", "asks": "click", "waiting_for": "a click"}"#);
        assert!(s.asking && s.click);
        assert!(!Stats::parse(r#"{"asks": "click"}"#).click);
    }

    #[test]
    fn nothing_shown_or_unreadable() {
        assert_eq!(Stats::parse("{}"), Stats::default());
        assert_eq!(Stats::parse(""), Stats::default());
    }

    #[test]
    fn a_group_with_this_computer_in_step() {
        let s = Stats::parse(
            r#"{"sender": {"fps": 60}, "group": {"id": "g1", "mode": "watch", "sound_only": false,
                "d_video_ms": 150.4, "d_audio_ms": 162.0,
                "members": [
                    {"id": "tv", "name": "Living room", "role": "both", "present": true, "need_ms": 45.5,
                     "video_pts_ms": 31.2, "route": "hdmi_arc", "offset_ms": 40.0},
                    {"id": "den", "name": "Den", "role": "audio", "offset_ms": -12.6}],
                "local": {"in_step": true, "playing": true, "sink": "alsa_output.pci", "offset_ms": -15,
                          "delay_ms": 147, "late": false}}}"#,
        );
        let g = s.group.unwrap();
        assert_eq!(
            (g.id.as_str(), g.mode.as_str(), g.video_ms, g.audio_ms),
            ("g1", "watch", 150, 162)
        );
        assert_eq!(
            g.members[1],
            Member {
                id: "den".into(),
                name: "Den".into(),
                role: "audio".into(),
                offset_ms: -13
            }
        );
        assert!(g.has("tv") && !g.has("kitchen"));
        let local = g.local.unwrap();
        assert!(local.in_step && local.playing && !local.late && local.why.is_none());
        assert_eq!(local.offset_ms, -15);
    }

    #[test]
    fn this_computer_says_why_it_does_not_play() {
        let s = Stats::parse(
            r#"{"group": {"members": [], "sound_only": true,
                "local": {"in_step": true, "playing": false, "why": "local_audio_off"}}}"#,
        );
        let g = s.group.unwrap();
        assert!(g.sound_only);
        let local = g.local.unwrap();
        assert_eq!(
            (local.playing, local.why.as_deref()),
            (false, Some("local_audio_off"))
        );
    }
}
