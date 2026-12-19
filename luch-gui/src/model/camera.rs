//! Phones' cameras: what luchd listed, the newest pictures, and what the person asks of them.

use std::time::{Duration, Instant};

use serde_json::json;

use super::Model;
use crate::{
    camera::{Mode, Phone, Shot},
    messages::Command,
};

/// How often the camera page reads the list again, for what a phone says between `StateChanged`s (its frames).
const RELIST: Duration = Duration::from_secs(2);
/// How often a preview is asked for: ten pictures a second.
const PREVIEW_EVERY: Duration = Duration::from_millis(100);

/// The cameras as the window knows them.
#[derive(Default)]
pub struct Cameras {
    /// `None` until luchd said, and from a luchd without cameras.
    pub phones: Option<Vec<Phone>>,
    /// The newest picture of each phone's camera.
    pub shots: std::collections::HashMap<String, Shot>,
    /// Phones with a call under way: their buttons wait.
    pub busy: std::collections::HashSet<String>,
    /// A preview asked for and not answered: no second one meanwhile.
    previewing: std::collections::HashSet<String>,
    last_list: Option<Instant>,
    last_preview: Option<Instant>,
}

impl Model {
    pub(super) fn cameras_listed(&mut self, phones: Option<Vec<Phone>>) {
        // Pictures of a camera that is off now are no preview of it.
        if let Some(list) = &phones {
            self.cameras
                .shots
                .retain(|id, _| list.iter().any(|p| &p.id == id && p.showing()));
        }
        self.cameras.phones = phones;
    }

    pub(super) fn camera_done(&mut self, id: &str, answer: Result<(), String>) {
        self.cameras.busy.remove(id);
        if let Err(why) = answer {
            self.error = Some(why);
        }
    }

    pub(super) fn previewed(&mut self, id: String, shot: Option<Shot>) {
        self.cameras.previewing.remove(&id);
        match shot {
            Some(s) => {
                self.cameras.shots.insert(id, s);
            }
            None => {
                self.cameras.shots.remove(&id);
            }
        }
    }

    /// Whether any phone offers its camera or microphone here, or is enabled: then the window has a way to it.
    pub fn any_camera(&self) -> bool {
        self.cameras.phones.as_ref().is_some_and(|p| !p.is_empty())
    }

    pub fn camera(&self, id: &str) -> Option<&Phone> {
        self.cameras.phones.as_ref()?.iter().find(|p| p.id == id)
    }

    /// The camera page is open: the list read again now and then, the pictures of every camera that is on.
    pub fn cameras_tick(&mut self, now: Instant) -> Vec<Command> {
        let mut out = Vec::new();
        if self
            .cameras
            .last_list
            .is_none_or(|t| now.duration_since(t) >= RELIST)
        {
            self.cameras.last_list = Some(now);
            out.push(Command::LoadCameras);
        }
        if self
            .cameras
            .last_preview
            .is_none_or(|t| now.duration_since(t) >= PREVIEW_EVERY)
        {
            self.cameras.last_preview = Some(now);
            let showing: Vec<String> = self
                .cameras
                .phones
                .iter()
                .flatten()
                .filter(|p| p.showing())
                .map(|p| p.id.clone())
                .collect();
            for id in showing {
                if self.cameras.previewing.insert(id.clone()) {
                    out.push(Command::PreviewCamera(id));
                }
            }
        }
        out
    }

    fn camera_ask(&mut self, id: &str, command: Command) -> Vec<Command> {
        self.cameras.busy.insert(id.to_string());
        vec![command]
    }

    /// Enables a phone with these nodes, or changes which it has.
    pub fn camera_mode(&mut self, id: &str, mode: Mode) -> Vec<Command> {
        let options = mode.options().to_string();
        self.camera_ask(id, Command::EnableCamera(id.into(), options))
    }

    pub fn camera_disable(&mut self, id: &str) -> Vec<Command> {
        self.cameras.shots.remove(id);
        self.camera_ask(id, Command::DisableCamera(id.into()))
    }

    pub fn camera_start(&mut self, id: &str) -> Vec<Command> {
        self.camera_ask(id, Command::StartCamera(id.into()))
    }

    pub fn camera_stop(&mut self, id: &str) -> Vec<Command> {
        self.cameras.shots.remove(id);
        self.camera_ask(id, Command::StopCamera(id.into()))
    }

    pub fn camera_size(&mut self, id: &str, (width, height): (u32, u32), fps: u32) -> Vec<Command> {
        let change = json!({"width": width, "height": height, "fps": fps}).to_string();
        self.camera_ask(id, Command::ChangeCamera(id.into(), change))
    }

    /// Another lens: to the running camera, else for the next start (then the nodes are made anew with it).
    pub fn camera_lens(&mut self, id: &str, lens: Option<&str>) -> Vec<Command> {
        let running = self.camera(id).is_some_and(Phone::showing);
        match (running, lens) {
            (true, Some(l)) => {
                let change = json!({ "lens": l }).to_string();
                self.camera_ask(id, Command::ChangeCamera(id.into(), change))
            }
            _ => {
                let options = json!({ "lens": lens.unwrap_or("auto") }).to_string();
                self.camera_ask(id, Command::EnableCamera(id.into(), options))
            }
        }
    }

    pub fn camera_torch(&mut self, id: &str, on: bool) -> Vec<Command> {
        let change = json!({ "torch": on }).to_string();
        self.camera_ask(id, Command::ChangeCamera(id.into(), change))
    }

    pub fn camera_zoom(&mut self, id: &str, zoom: f64) -> Vec<Command> {
        let change = json!({ "zoom": zoom.max(1.0) }).to_string();
        self.camera_ask(id, Command::ChangeCamera(id.into(), change))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::Event;

    /// A call's JSON as a value: the order of its keys is serde_json's.
    fn asked(commands: Vec<Command>) -> (String, &'static str, serde_json::Value) {
        match commands.as_slice() {
            [Command::EnableCamera(id, j)] => {
                (id.clone(), "enable", serde_json::from_str(j).unwrap())
            }
            [Command::ChangeCamera(id, j)] => {
                (id.clone(), "change", serde_json::from_str(j).unwrap())
            }
            other => panic!("{other:?}"),
        }
    }

    fn phones(on: bool) -> Vec<Phone> {
        let state = if on {
            r#"{"state":"on","video":{"width":1280,"height":720,"fps":30,"lens":"0","facing":"back"}}"#
        } else {
            r#"{"state":"off","reason":"idle"}"#
        };
        crate::camera::parse(&format!(
            r#"[{{"id":"p","name":"Pixel","connected":true,"enabled":true,
                "camera":{{"lenses":[{{"id":"0","facing":"back","fps":[30]}}],"video":["video/avc"],"audio":["audio/pcm"]}},
                "options":{{"video":true,"audio":true,"width":1280,"height":720,"fps":30}},"state":{state}}}]"#
        ))
        .unwrap()
    }

    #[test]
    fn the_page_lists_now_and_then_and_previews_what_is_on_one_at_a_time() {
        let mut m = Model::default();
        let t = Instant::now();
        m.apply(Event::Cameras(Some(phones(false))), t);
        assert!(m.any_camera());
        assert_eq!(m.cameras_tick(t), [Command::LoadCameras]);
        assert_eq!(m.cameras_tick(t + Duration::from_millis(500)), []);
        m.apply(Event::Cameras(Some(phones(true))), t);
        let t2 = t + Duration::from_millis(600);
        assert_eq!(m.cameras_tick(t2), [Command::PreviewCamera("p".into())]);
        // Not answered yet: no second one.
        assert_eq!(m.cameras_tick(t2 + PREVIEW_EVERY), []);
        let shot = Shot {
            width: 2,
            height: 1,
            rgba: vec![0; 8],
            seq: 1,
        };
        m.apply(Event::Preview("p".into(), Some(shot.clone())), t2);
        assert_eq!(m.cameras.shots["p"], shot);
        assert_eq!(
            m.cameras_tick(t2 + PREVIEW_EVERY * 2),
            [Command::PreviewCamera("p".into())]
        );
        // Off again: its picture goes.
        m.apply(Event::Cameras(Some(phones(false))), t2);
        assert!(m.cameras.shots.is_empty());
        assert_eq!(m.cameras_tick(t2 + RELIST * 2), [Command::LoadCameras]);
    }

    #[test]
    fn a_call_waits_and_its_failure_is_told() {
        let mut m = Model::default();
        let t = Instant::now();
        m.apply(Event::Cameras(Some(phones(true))), t);
        assert_eq!(
            asked(m.camera_mode("p", Mode::Microphone)),
            ("p".into(), "enable", json!({"video": false, "audio": true}))
        );
        assert!(m.cameras.busy.contains("p"));
        m.apply(
            Event::CameraDone("p".into(), Err("PipeWire does not answer".into())),
            t,
        );
        assert!(m.cameras.busy.is_empty());
        assert_eq!(m.error.as_deref(), Some("PipeWire does not answer"));
        // A lens: to the running camera; for one that is off, for its next start.
        assert_eq!(
            asked(m.camera_lens("p", Some("front"))),
            ("p".into(), "change", json!({"lens": "front"}))
        );
        m.apply(Event::Cameras(Some(phones(false))), t);
        assert_eq!(
            asked(m.camera_lens("p", None)),
            ("p".into(), "enable", json!({"lens": "auto"}))
        );
        assert_eq!(
            asked(m.camera_size("p", (1920, 1080), 60)),
            (
                "p".into(),
                "change",
                json!({"width": 1920, "height": 1080, "fps": 60})
            )
        );
    }
}
