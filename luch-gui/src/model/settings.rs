//! The service itself, the settings luchd keeps and the one choice it does not (the size of a show).

use super::Model;
use crate::messages::{Command, Request, SenderSettings};

impl Model {
    /// luchd appeared or went away; without it nothing the window knows holds.
    pub(super) fn service_changed(&mut self, up: bool) -> Vec<Command> {
        let start = std::mem::take(&mut self.start_when_down) && !up;
        if !up {
            *self = Model {
                sizes: std::mem::take(&mut self.sizes),
                dark_desktop: self.dark_desktop,
                ..Model::default()
            };
        }
        self.service = Some(up);
        self.starting_service &= !up;
        if start {
            return self.start_service();
        }
        Vec::new()
    }

    /// The window was opened, or asked for again: Luch starts with it, where it does not run. Not when luchd goes
    /// away while the window is there: it was stopped on purpose.
    pub fn opened(&mut self) -> Vec<Command> {
        match self.service {
            None => self.start_when_down = true,
            Some(false) if !self.starting_service => return self.start_service(),
            Some(_) => {}
        }
        Vec::new()
    }

    /// What the settings page shows and luchd does not tell by itself: asked for each time it is opened.
    pub fn open_settings(&mut self) -> Vec<Command> {
        let mut commands = vec![Command::LoadReceiving, Command::LoadCar];
        commands.extend(self.load_desktop());
        commands
    }

    pub fn start_service(&mut self) -> Vec<Command> {
        self.starting_service = true;
        vec![Command::StartService]
    }

    /// A show of `source` on this receiver, with the size chosen for it.
    pub fn request(&self, id: &str, source: &str) -> Request {
        Request {
            id: id.into(),
            source: source.into(),
            size: self.sizes.get(id).copied(),
            way: self.way_id(id),
        }
    }

    /// The way picked by hand for a TV, while it still has it; `None`: luchd's pick (its first).
    pub fn way(&self, id: &str) -> Option<&str> {
        let kind = self.ways.get(id)?;
        let r = self.receivers.iter().find(|r| r.id == id)?;
        r.ways
            .iter()
            .skip(1)
            .find(|w| &w.kind == kind)
            .map(|w| w.kind.as_str())
    }

    /// The row a show's id names: itself, or the row whose picked way it is.
    pub fn row_of(&self, id: &str) -> String {
        self.requests
            .values()
            .find(|r| r.way.as_deref() == Some(id))
            .map_or_else(|| id.to_string(), |r| r.id.clone())
    }

    fn way_id(&self, id: &str) -> Option<String> {
        let kind = self.way(id)?;
        let r = self.receivers.iter().find(|r| r.id == id)?;
        r.ways.iter().find(|w| w.kind == kind).map(|w| w.id.clone())
    }

    /// Picks a way for a TV (`None`: luchd's own pick again); kept in the window's ways file.
    pub fn pick_way(&mut self, id: &str, kind: Option<&str>) -> Vec<Command> {
        match kind {
            Some(kind) => self.ways.insert(id.into(), kind.into()),
            None => self.ways.remove(id),
        };
        vec![Command::SaveWays(self.ways.clone())]
    }

    pub fn size(&self, id: &str) -> Option<(u32, u32)> {
        self.sizes.get(id).copied()
    }

    /// `MirrorSized` takes the size with each show; luchd does not keep it, so it holds until the window closes.
    pub fn set_size(&mut self, id: &str, size: Option<(u32, u32)>) {
        match size {
            Some(size) => self.sizes.insert(id.into(), size),
            None => self.sizes.remove(id),
        };
    }

    pub fn set_audio(&mut self, id: &str, mode: &str) -> Vec<Command> {
        if let Some(settings) = self.receiver_settings.get_mut(id) {
            settings.audio = mode.into();
        }
        vec![Command::SetAudio(id.into(), mode.into())]
    }

    pub fn set_codec(&mut self, id: &str, codec: &str) -> Vec<Command> {
        if let Some(settings) = self.receiver_settings.get_mut(id) {
            settings.codec = codec.into();
        }
        vec![Command::SetCodec(id.into(), codec.into())]
    }

    /// Changes one of luchd's settings, shown at once.
    pub fn set_sender(&mut self, new: SenderSettings) -> Vec<Command> {
        let Some(old) = self.sender.replace(new) else {
            return Vec::new();
        };
        let mut commands = Vec::new();
        if new.local_audio != old.local_audio {
            commands.push(Command::SetLocalAudio(new.local_audio));
        }
        if let Some(on) = new
            .local_in_step
            .filter(|_| new.local_in_step != old.local_in_step)
        {
            commands.push(Command::SetLocalInStep(on));
        }
        if new.watch_device != old.watch_device {
            commands.push(Command::SetWatchDevice(new.watch_device));
        }
        if new.update_check != old.update_check {
            commands.push(Command::SetUpdateCheck(new.update_check));
        }
        if let Some(on) = new.speakers.filter(|_| new.speakers != old.speakers) {
            commands.push(Command::SetSpeakers(on));
        }
        commands
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::messages::{Event, ReceiverSettings};

    const ON: SenderSettings = SenderSettings {
        local_audio: true,
        local_in_step: Some(true),
        watch_device: false,
        update_check: true,
        speakers: Some(false),
    };

    #[test]
    fn a_show_takes_the_chosen_size() {
        let mut m = Model::default();
        assert_eq!(m.request("tv", "fast").size, None);
        m.set_size("tv", Some((1280, 720)));
        assert_eq!(m.request("tv", "fast").size, Some((1280, 720)));
        m.set_size("tv", None);
        assert_eq!(m.size("tv"), None);
    }

    #[test]
    fn only_what_changed_is_written() {
        let mut m = Model::default();
        m.apply(Event::Sender(ON), Instant::now());
        let off = SenderSettings {
            local_audio: false,
            ..ON
        };
        assert_eq!(m.set_sender(off), [Command::SetLocalAudio(false)]);
        assert_eq!(m.set_sender(off), []);
        let apart = SenderSettings {
            local_in_step: Some(false),
            ..off
        };
        assert_eq!(m.set_sender(apart), [Command::SetLocalInStep(false)]);
        let outputs = SenderSettings {
            speakers: Some(true),
            ..apart
        };
        assert_eq!(m.set_sender(outputs), [Command::SetSpeakers(true)]);
        // A luchd without the setting is not asked to change it.
        let mut old = Model::default();
        let none = SenderSettings {
            speakers: None,
            ..ON
        };
        old.apply(Event::Sender(none), Instant::now());
        assert_eq!(old.set_sender(none), []);
    }

    #[test]
    fn a_receivers_choice_shows_at_once() {
        let (mut m, t) = (Model::default(), Instant::now());
        let settings = ReceiverSettings {
            audio: "auto".into(),
            codec: "auto".into(),
            sizes: Vec::new(),
            in_step: None,
        };
        m.apply(Event::Receiver("tv".into(), settings), t);
        assert_eq!(
            m.set_audio("tv", "off"),
            [Command::SetAudio("tv".into(), "off".into())]
        );
        assert_eq!(m.receiver_settings["tv"].audio, "off");
    }

    #[test]
    fn a_list_that_comes_after_the_service_left_is_dropped() {
        let (mut m, t) = (Model::default(), Instant::now());
        m.apply(Event::Service(false), t);
        let tv = crate::receivers::Receiver {
            id: "tv".into(),
            ..Default::default()
        };
        m.apply(Event::Receivers(vec![tv]), t);
        assert!(m.receivers.is_empty());
    }

    #[test]
    fn an_opened_window_starts_a_service_that_does_not_run() {
        let t = Instant::now();
        // At launch, before it is known: the first news starts it, once.
        let mut m = Model::default();
        assert_eq!(m.opened(), []);
        assert_eq!(m.apply(Event::Service(false), t), [Command::StartService]);
        assert!(m.starting_service);
        assert_eq!(m.opened(), [], "on its way already");
        assert_eq!(m.apply(Event::Service(true), t), []);
        // Stopped while the window is there (quit, systemctl): left so.
        assert_eq!(m.apply(Event::Service(false), t), []);
        // Asked for again: started.
        assert_eq!(m.opened(), [Command::StartService]);

        // It runs: nothing to start, also not when it goes away later.
        let mut m = Model::default();
        m.opened();
        assert_eq!(m.apply(Event::Service(true), t), []);
        assert_eq!(m.opened(), []);
        assert_eq!(m.apply(Event::Service(false), t), []);
    }

    #[test]
    fn without_the_service_nothing_holds_but_the_choices_of_the_window() {
        let (mut m, t) = (Model::default(), Instant::now());
        m.apply(Event::Service(true), t);
        m.apply(Event::Sources(vec!["fast".into()]), t);
        m.set_size("tv", Some((1280, 720)));
        m.apply(Event::DarkDesktop(false), t);
        m.apply(Event::Service(false), t);
        assert_eq!(m.service, Some(false));
        assert!(m.sources.is_empty());
        assert_eq!(m.size("tv"), Some((1280, 720)));
        assert_eq!(m.dark_desktop, Some(false));
    }
}
