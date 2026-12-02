//! A show from the button to the first picture, the way `luchctl mirror` follows it.

use std::time::{Duration, Instant};

use super::Model;
use crate::{
    messages::{Command, Request},
    stats::Stats,
};

/// Without a picture for this long, the screen-sharing dialog of this computer is probably what everyone waits for.
const DIALOG_AFTER: Duration = Duration::from_millis(1500);

/// What a show is doing. No entry means nothing is shown there.
#[derive(Clone, Debug, PartialEq)]
pub enum Show {
    /// `since` is when `Mirror` answered; `None` while it has not.
    Starting {
        since: Option<Instant>,
    },
    /// Waiting for the screen-sharing dialog.
    Waiting,
    Showing(Stats),
    /// With the reason in luchd's words, empty when it gave none.
    Failed(String),
}

impl Model {
    pub fn show(&self, id: &str) -> Option<&Show> {
        self.shows.get(id)
    }

    /// The person asked for a show.
    pub fn start(&mut self, request: Request) -> Vec<Command> {
        self.shows
            .insert(request.id.clone(), Show::Starting { since: None });
        self.requests.insert(request.id.clone(), request.clone());
        vec![Command::Mirror(request)]
    }

    /// The same show as the last one asked for on this receiver.
    pub fn retry(&mut self, id: &str) -> Vec<Command> {
        match self.requests.get(id).cloned() {
            Some(request) => self.start(request),
            None => Vec::new(),
        }
    }

    pub(super) fn mirrored(&mut self, id: &str, answer: Result<(), String>, now: Instant) {
        // An answer for a show the person has meanwhile cancelled changes nothing.
        let Some(show @ Show::Starting { .. }) = self.shows.get_mut(id) else {
            return;
        };
        *show = match answer {
            Ok(()) => Show::Starting { since: Some(now) },
            Err(why) => Show::Failed(why),
        };
    }

    pub(super) fn stats(&mut self, id: &str, stats: Stats, now: Instant) {
        let Some(show) = self.shows.get_mut(id) else {
            return;
        };
        match show {
            Show::Starting { since: Some(_) } | Show::Waiting if stats.fps > 0 => {
                *show = Show::Showing(stats)
            }
            Show::Starting { since: Some(since) }
                if stats.asking || now.duration_since(*since) > DIALOG_AFTER =>
            {
                *show = Show::Waiting
            }
            Show::Showing(last) if stats.fps > 0 => *last = stats,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> Request {
        Request {
            id: "tv".into(),
            source: "fast".into(),
            size: None,
        }
    }

    fn picture() -> Stats {
        Stats {
            fps: 60,
            ..Stats::default()
        }
    }

    fn later(t: Instant, ms: u64) -> Instant {
        t + Duration::from_millis(ms)
    }

    #[test]
    fn from_the_button_to_the_picture() {
        let (mut m, t) = (Model::default(), Instant::now());
        assert_eq!(m.start(request()), [Command::Mirror(request())]);
        m.stats("tv", picture(), t);
        assert_eq!(
            m.show("tv"),
            Some(&Show::Starting { since: None }),
            "not before Mirror answers"
        );
        m.mirrored("tv", Ok(()), t);
        m.stats("tv", Stats::default(), later(t, 200));
        assert_eq!(m.show("tv"), Some(&Show::Starting { since: Some(t) }));
        m.stats("tv", picture(), later(t, 400));
        assert_eq!(m.show("tv"), Some(&Show::Showing(picture())));
    }

    #[test]
    fn a_long_wait_or_asking_means_the_dialog() {
        let (mut m, t) = (Model::default(), Instant::now());
        m.start(request());
        m.mirrored("tv", Ok(()), t);
        m.stats("tv", Stats::default(), later(t, 1600));
        assert_eq!(m.show("tv"), Some(&Show::Waiting));
        m.stats("tv", picture(), later(t, 9000));
        assert!(matches!(m.show("tv"), Some(Show::Showing(_))));

        m.start(request());
        m.mirrored("tv", Ok(()), t);
        let asking = Stats {
            asking: true,
            ..Stats::default()
        };
        m.stats("tv", asking, later(t, 10));
        assert_eq!(m.show("tv"), Some(&Show::Waiting));
    }

    #[test]
    fn a_refusal_keeps_the_reason_and_can_be_retried() {
        let (mut m, t) = (Model::default(), Instant::now());
        m.start(request());
        m.mirrored("tv", Err("sleep is off".into()), t);
        assert_eq!(m.show("tv"), Some(&Show::Failed("sleep is off".into())));
        assert_eq!(m.retry("tv"), [Command::Mirror(request())]);
        assert_eq!(m.show("tv"), Some(&Show::Starting { since: None }));
    }
}
