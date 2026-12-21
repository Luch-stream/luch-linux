//! Files on a receiver (`Cast`): the receiver plays them itself, so this computer only sends them and steers.

use super::{After, Model};
use crate::{
    media::{Playback, State},
    messages::{Command, Pick},
    pairing::refusal,
};

/// What a receiver has from this computer. No entry: nothing.
#[derive(Clone, Debug, PartialEq)]
pub enum Casting {
    /// With the files, to send them again after pairing.
    Sending(Vec<String>),
    /// Video or sound.
    Media(Playback),
    /// A photo or a document. luchd does not say when these end, so they stay until stopped here.
    Photo,
    /// With "page/pages" once turned, and the presenter view's address if presenting.
    Document {
        page: Option<String>,
        presenter: Option<String>,
    },
    /// With luchd's words.
    Failed(String),
}

impl Model {
    pub fn casting(&self, id: &str) -> Option<&Casting> {
        self.casts.get(id)
    }

    /// The person wants to send files: ask which, in a dialog with this title.
    pub fn pick_files(&self, id: &str, what: Pick, title: &str) -> Vec<Command> {
        vec![Command::PickFiles(id.into(), what, title.into())]
    }

    pub fn cast(&mut self, id: &str, files: Vec<String>) -> Vec<Command> {
        // None chosen: the dialog was closed.
        if files.is_empty() {
            return Vec::new();
        }
        self.casts
            .insert(id.into(), Casting::Sending(files.clone()));
        vec![Command::Cast(id.into(), files)]
    }

    /// `Cast` answered with what the receiver does with it.
    pub(super) fn cast_answered(
        &mut self,
        id: &str,
        answer: Result<String, String>,
    ) -> Vec<Command> {
        // Stopped meanwhile.
        let Some(Casting::Sending(files)) = self.casts.get(id) else {
            return Vec::new();
        };
        match answer.as_deref() {
            // What it does from now on comes as `MediaStateChanged`.
            Ok("media") => {
                let loading = Casting::Media(Playback::default());
                self.casts.insert(id.into(), loading);
                Vec::new()
            }
            Ok("photo") => {
                self.casts.insert(id.into(), Casting::Photo);
                Vec::new()
            }
            Ok("doc") => {
                let document = Casting::Document {
                    page: None,
                    presenter: None,
                };
                self.casts.insert(id.into(), document);
                Vec::new()
            }
            // An app on the TV (a YouTube link): nothing to steer from here.
            Ok(_) => {
                self.casts.remove(id);
                Vec::new()
            }
            Err(why) => {
                match refusal(why) {
                    Some((pair, step)) => {
                        let files = files.clone();
                        self.casts.remove(id);
                        self.ask_pairing(pair, step, After::Cast(id.into(), files), why);
                    }
                    None => {
                        let why = why.into();
                        self.casts.insert(id.into(), Casting::Failed(why));
                    }
                }
                Vec::new()
            }
        }
    }

    /// `MediaStateChanged`: also for what was sent from elsewhere (`luchctl cast`, a file manager).
    pub(super) fn media(&mut self, id: &str, playback: Option<Playback>) -> Vec<Command> {
        match playback {
            Some(playback) => {
                let before = self.casts.insert(id.into(), Casting::Media(playback));
                // The player shows the volume: read it once, as it starts.
                if !matches!(before, Some(Casting::Media(_))) {
                    return vec![Command::LoadVolume(id.into())];
                }
            }
            None => {
                if matches!(self.casts.get(id), Some(Casting::Media(_))) {
                    self.casts.remove(id);
                }
            }
        }
        Vec::new()
    }

    /// A presentation: luchd shows the slides and serves the presenter view, which opens in the browser.
    pub fn present(&mut self, id: &str, file: String) -> Vec<Command> {
        self.casts
            .insert(id.into(), Casting::Sending(vec![file.clone()]));
        vec![Command::Present(id.into(), file)]
    }

    pub(super) fn presented(&mut self, id: &str, answer: Result<String, String>) -> Vec<Command> {
        if !matches!(self.casts.get(id), Some(Casting::Sending(_))) {
            return Vec::new();
        }
        match answer {
            Ok(presenter) => {
                let document = Casting::Document {
                    page: None,
                    presenter: Some(presenter.clone()),
                };
                self.casts.insert(id.into(), document);
                vec![Command::Open(presenter)]
            }
            Err(why) => {
                self.casts.insert(id.into(), Casting::Failed(why));
                Vec::new()
            }
        }
    }

    pub fn turn(&self, id: &str, forward: bool) -> Vec<Command> {
        let to = if forward { "next" } else { "prev" };
        vec![Command::DocPage(id.into(), to.into())]
    }

    pub(super) fn turned(&mut self, id: &str, now_at: String) {
        if let Some(Casting::Document { page, .. }) = self.casts.get_mut(id) {
            *page = Some(now_at);
        }
    }

    /// Ends what was sent, or gives up sending.
    /// What plays on `from` goes to `to` (PROTOCOL.md 4p): luchd starts it there and stops it here once it plays;
    /// the panel follows the TVs' states. Only to a TV luchd offers and does not grey out.
    pub fn move_show(&mut self, from: &str, to: &str) -> Vec<Command> {
        let offered = self
            .receivers
            .iter()
            .find(|r| r.id == from)
            .is_some_and(|r| r.moves.iter().any(|m| m.id == to && m.enabled));
        if offered && self.moving.insert(from.to_string()) {
            vec![Command::MoveShow(from.into(), to.into())]
        } else {
            Vec::new()
        }
    }

    pub fn stop_cast(&mut self, id: &str) -> Vec<Command> {
        self.casts.remove(id);
        vec![Command::StopCast(id.into())]
    }

    /// Put away the message about a file that failed.
    pub fn dismiss_cast(&mut self, id: &str) {
        self.casts.remove(id);
    }

    /// Play or pause; at the end, start over.
    pub fn play_pause(&mut self, id: &str) -> Vec<Command> {
        let command = match self.casts.get(id) {
            Some(Casting::Media(p)) if p.state == State::Ended => r#"{"do":"seek","pos":0}"#,
            _ => r#"{"do":"toggle"}"#,
        };
        vec![Command::MediaCommand(id.into(), command.into())]
    }

    pub fn seek(&mut self, id: &str, position: f64) -> Vec<Command> {
        // Shown at once; the receiver's next state confirms it.
        if let Some(Casting::Media(p)) = self.casts.get_mut(id) {
            p.position = position;
            p.reported = Some(std::time::Instant::now());
        }
        let command = format!(r#"{{"do":"seek","pos":{}}}"#, position.round() as u64);
        vec![Command::MediaCommand(id.into(), command)]
    }

    /// Shown at once; the receiver's answer confirms it.
    pub fn set_volume(&mut self, id: &str, level: u8) -> Vec<Command> {
        if let Some(v) = self.volumes.get_mut(id) {
            (v.level, v.muted) = (level, false);
        }
        vec![Command::SetVolume(id.into(), level.to_string())]
    }

    pub fn mute(&mut self, id: &str, muted: bool) -> Vec<Command> {
        if let Some(v) = self.volumes.get_mut(id) {
            v.muted = muted;
        }
        let word = if muted { "mute" } else { "unmute" };
        vec![Command::SetVolume(id.into(), word.into())]
    }

    pub fn skip(&self, id: &str, seconds: i32) -> Vec<Command> {
        let command = format!(r#"{{"do":"skip","by":{seconds}}}"#);
        vec![Command::MediaCommand(id.into(), command)]
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::{media::Volume, messages::Event, pairing::Step};

    fn files() -> Vec<String> {
        vec!["/home/a/film.mkv".into()]
    }

    fn playing(position: f64) -> Playback {
        Playback {
            state: State::Playing,
            position,
            duration: Some(100.0),
            rate: 1.0,
            reported: None,
        }
    }

    fn sent() -> Model {
        let mut m = Model::default();
        assert_eq!(m.cast("tv", files()), [Command::Cast("tv".into(), files())]);
        m
    }

    /// A move goes to luchd only to a TV it offers for that row and does not grey out.
    #[test]
    fn a_show_moves_only_where_luchd_offers() {
        use crate::receivers::{Move, Receiver};
        let mut m = Model::default();
        let to = |id: &str, enabled| Move {
            id: id.into(),
            name: id.into(),
            enabled,
            reason: None,
        };
        m.receivers = vec![Receiver {
            id: "tv".into(),
            moves: vec![to("bedroom", true), to("kitchen", false)],
            ..Receiver::default()
        }];
        assert_eq!(
            m.move_show("tv", "bedroom"),
            [Command::MoveShow("tv".into(), "bedroom".into())]
        );
        assert!(m.moving.contains("tv"), "Moving… until luchd says");
        assert!(
            m.move_show("tv", "bedroom").is_empty(),
            "one move at a time"
        );
        m.apply(Event::Moved("tv".into()), Instant::now());
        assert!(m.moving.is_empty());
        assert!(m.move_show("tv", "kitchen").is_empty());
        assert!(m.move_show("tv", "garage").is_empty());
        assert!(m.move_show("bedroom", "tv").is_empty());
    }

    #[test]
    fn a_closed_file_dialog_sends_nothing() {
        let mut m = Model::default();
        assert!(m.cast("tv", Vec::new()).is_empty());
        assert_eq!(m.casting("tv"), None);
    }

    #[test]
    fn a_film_is_followed_until_it_stops() {
        let mut m = sent();
        m.cast_answered("tv", Ok("media".into()));
        m.media("tv", Some(playing(3.0)));
        assert_eq!(m.casting("tv"), Some(&Casting::Media(playing(3.0))));
        m.media("tv", None);
        assert_eq!(m.casting("tv"), None);
    }

    #[test]
    fn youtube_app_is_not_controlled_but_media_is() {
        let mut m = Model::default();
        let link = vec!["https://www.youtube.com/watch?v=example".into()];
        assert_eq!(
            m.cast("tv", link.clone()),
            [Command::Cast("tv".into(), link.clone())]
        );
        m.cast_answered("tv", Ok("app".into()));
        assert_eq!(m.casting("tv"), None);

        m.cast("tv", link);
        m.cast_answered("tv", Ok("media".into()));
        m.media("tv", Some(playing(3.0)));
        assert_eq!(
            m.play_pause("tv"),
            [Command::MediaCommand(
                "tv".into(),
                r#"{"do":"toggle"}"#.into()
            )]
        );
        assert_eq!(
            m.seek("tv", 42.0),
            [Command::MediaCommand(
                "tv".into(),
                r#"{"do":"seek","pos":42}"#.into()
            )]
        );
        assert_eq!(m.stop_cast("tv"), [Command::StopCast("tv".into())]);
    }

    #[test]
    fn photos_stay_until_stopped_here() {
        let mut m = sent();
        m.cast_answered("tv", Ok("photo".into()));
        m.media("tv", None);
        assert_eq!(m.casting("tv"), Some(&Casting::Photo));
        assert_eq!(m.stop_cast("tv"), [Command::StopCast("tv".into())]);
        assert_eq!(m.casting("tv"), None);
    }

    #[test]
    fn a_refusal_is_kept_and_an_answer_after_stop_ignored() {
        let mut m = sent();
        m.cast_answered("tv", Err("media_failed".into()));
        assert_eq!(
            m.casting("tv"),
            Some(&Casting::Failed("media_failed".into()))
        );

        let mut m = sent();
        m.stop_cast("tv");
        assert!(m.cast_answered("tv", Ok("media".into())).is_empty());
        assert_eq!(m.casting("tv"), None);
    }

    #[test]
    fn pairing_first_and_then_the_files() {
        let mut m = sent();
        let refused = "TV asks for pairing: enter the code it shows (`luchctl pair tv`)";
        m.apply(
            Event::Cast("tv".into(), Err(refused.into())),
            Instant::now(),
        );
        assert_eq!(m.casting("tv"), None);
        assert_eq!(m.pairing.as_ref().unwrap().step, Step::Code);
        assert_eq!(
            m.apply(Event::Paired("tv".into(), Ok(())), Instant::now()),
            [Command::Cast("tv".into(), files())]
        );
    }

    #[test]
    fn a_presentation_opens_its_view_and_turns_pages() {
        let mut m = Model::default();
        let file = "/home/a/talk.odp".to_string();
        assert_eq!(
            m.present("tv", file.clone()),
            [Command::Present("tv".into(), file)]
        );
        let view = "http://127.0.0.1:1234/t/";
        assert_eq!(
            m.apply(
                Event::Presented("tv".into(), Ok(view.into())),
                Instant::now()
            ),
            [Command::Open(view.into())]
        );
        assert_eq!(
            m.turn("tv", true),
            [Command::DocPage("tv".into(), "next".into())]
        );
        m.apply(Event::Page("tv".into(), "2/9".into()), Instant::now());
        assert_eq!(
            m.casting("tv"),
            Some(&Casting::Document {
                page: Some("2/9".into()),
                presenter: Some(view.into())
            })
        );
    }

    #[test]
    fn the_volume_shows_at_once() {
        let mut m = sent();
        let volume = Volume {
            level: 20,
            muted: true,
        };
        m.apply(Event::Volume("tv".into(), Some(volume)), Instant::now());
        assert_eq!(
            m.set_volume("tv", 60),
            [Command::SetVolume("tv".into(), "60".into())]
        );
        assert_eq!(
            m.volumes["tv"],
            Volume {
                level: 60,
                muted: false
            }
        );
        assert_eq!(
            m.mute("tv", true),
            [Command::SetVolume("tv".into(), "mute".into())]
        );
    }

    #[test]
    fn a_film_that_ended_plays_again_from_the_start() {
        let mut m = sent();
        m.media("tv", Some(playing(100.0)));
        assert_eq!(
            m.play_pause("tv"),
            [Command::MediaCommand(
                "tv".into(),
                r#"{"do":"toggle"}"#.into()
            )]
        );
        m.media(
            "tv",
            Some(Playback {
                state: State::Ended,
                ..playing(100.0)
            }),
        );
        assert_eq!(
            m.play_pause("tv"),
            [Command::MediaCommand(
                "tv".into(),
                r#"{"do":"seek","pos":0}"#.into()
            )]
        );
    }
}
