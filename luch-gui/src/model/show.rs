//! A show from the button to the first picture, the way `luchctl mirror` follows it.

use std::time::{Duration, Instant};

use super::Model;
use crate::{
    messages::{Command, Request},
    receivers::Receiver,
    stats::Stats,
};

/// Without a picture for this long, a portal mode is probably waiting for this computer's screen-sharing dialog.
const DIALOG_AFTER: Duration = Duration::from_millis(1500);
/// luchd lets go of a show that failed first and says why a moment later.
const REASON_WITHIN: Duration = Duration::from_secs(1);

/// luchd's words (mirror.rs) for a screen choice the person gave up: nothing to tell about.
const GIVEN_UP: [&str; 2] = [
    "no screen was chosen (the dialog was cancelled)",
    "stopped while the screen-sharing dialog was open",
];

/// What a show is doing. No entry means nothing is shown there.
#[derive(Clone, Debug, PartialEq)]
pub enum Show {
    /// `since` is when `Mirror` answered; `None` while it has not.
    Starting {
        since: Option<Instant>,
    },
    /// This computer is asked for the picture: its screen-sharing dialog, or (`click`, luchd's `asks`) a click on the
    /// window to show.
    Waiting {
        click: bool,
    },
    Showing(Stats),
    /// Gone from luchd before its first picture; the reason may still be on its way.
    Ending(Instant),
    /// The person asked to stop; luchd has not let go yet. `pending`: `Mirror` has not answered, and luchd may not
    /// even know of the show it will start.
    Stopping {
        pending: bool,
    },
    /// With the reason in luchd's words, empty when it gave none.
    Failed(String),
}

impl Model {
    pub fn show(&self, id: &str) -> Option<&Show> {
        self.shows.get(id)
    }

    /// The person asked for a show.
    pub fn start(&mut self, request: Request) -> Vec<Command> {
        self.group_requests.remove(&request.id);
        self.shows
            .insert(request.id.clone(), Show::Starting { since: None });
        self.requests.insert(request.id.clone(), request.clone());
        vec![Command::Mirror(request)]
    }

    /// The same show as the last one asked for on this receiver.
    pub fn retry(&mut self, id: &str) -> Vec<Command> {
        if let Some(group) = self.group_requests.get(id).cloned() {
            return self.start_group(group);
        }
        match self.requests.get(id).cloned() {
            Some(request) => self.start(request),
            None => Vec::new(),
        }
    }

    /// Stop a show, or give up one that is starting. luchd stops a whole group when one of it is stopped.
    pub fn stop(&mut self, id: &str) -> Vec<Command> {
        for member in self.together_with(id) {
            let pending = matches!(
                self.shows.get(&member),
                Some(Show::Starting { since: None } | Show::Stopping { pending: true })
            );
            self.shows.insert(member, Show::Stopping { pending });
        }
        vec![Command::Stop(id.into())]
    }

    /// Put away the message about a show that failed.
    pub fn dismiss(&mut self, id: &str) {
        self.shows.remove(id);
    }

    /// The other receivers a show runs on or is starting on.
    pub fn busy_besides(&self, id: &str) -> Vec<&Receiver> {
        self.receivers
            .iter()
            .filter(|r| r.id != id)
            .filter(|r| {
                !matches!(
                    self.shows.get(&r.id),
                    None | Some(Show::Failed(_) | Show::Stopping { .. })
                )
            })
            .collect()
    }

    /// The receivers whose `Stats` and listing are worth reading over and over.
    pub fn watched(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .shows
            .iter()
            .filter(|(_, show)| {
                !matches!(
                    show,
                    Show::Failed(_)
                        | Show::Starting { since: None }
                        | Show::Stopping { pending: true }
                )
            })
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// A new `Watch` for the worker, when what is worth watching has changed.
    pub fn watch_changed(&mut self) -> Option<Command> {
        let watched = self.watched();
        (watched != self.watching).then(|| {
            self.watching.clone_from(&watched);
            Command::Watch(watched)
        })
    }

    /// luchd's list is the truth about what is being shown, whoever started it.
    pub(super) fn listed(&mut self, receivers: Vec<Receiver>, now: Instant) -> Vec<Command> {
        // A TV gone from the list says no more about its move.
        self.moving
            .retain(|id| receivers.iter().any(|r| &r.id == id));
        // What a receiver already plays is asked once, when it first appears.
        let new: Vec<Command> = receivers
            .iter()
            .filter(|r| r.able("media") && self.receivers.iter().all(|old| old.id != r.id))
            .map(|r| Command::LoadMedia(r.id.clone()))
            .collect();
        self.note_leavers(&receivers);
        self.casts
            .retain(|id, _| receivers.iter().any(|r| &r.id == id));
        self.waking
            .retain(|id| receivers.iter().all(|r| &r.id != id));
        for r in &receivers {
            match self.shows.get_mut(&r.id) {
                // Started somewhere else: `luchctl`, the GNOME menu, this window before a restart.
                None if r.mirroring => {
                    self.group_requests.remove(&r.id);
                    self.shows
                        .insert(r.id.clone(), Show::Showing(Stats::default()));
                }
                // A list read before the show failed can still arrive after it.
                Some(Show::Failed(_))
                    if r.mirroring
                        && self
                            .failed_at
                            .get(&r.id)
                            .is_none_or(|at| now.duration_since(*at) > REASON_WITHIN) =>
                {
                    self.shows
                        .insert(r.id.clone(), Show::Showing(Stats::default()));
                }
                Some(show @ (Show::Starting { since: Some(_) } | Show::Waiting { .. }))
                    if !r.mirroring =>
                {
                    *show = Show::Ending(now)
                }
                Some(show @ Show::Ending(_)) if r.mirroring => {
                    *show = Show::Starting { since: Some(now) }
                }
                Some(Show::Showing(_) | Show::Stopping { pending: false }) if !r.mirroring => {
                    self.shows.remove(&r.id);
                }
                _ => {}
            }
        }
        // A receiver that left takes its show with it; what it failed with stays until read.
        self.shows.retain(|id, show| {
            matches!(
                show,
                Show::Failed(_) | Show::Starting { since: None } | Show::Stopping { pending: true }
            ) || receivers.iter().any(|r| &r.id == id)
        });
        self.receivers = receivers;
        if self.groups().is_empty() {
            self.left.clear();
        }
        new
    }

    /// `MirrorFailed`: why a show ended after `Mirror`, errors and ordinary ends alike.
    pub(super) fn failed(&mut self, id: &str, reason: String, now: Instant) {
        if GIVEN_UP.contains(&reason.as_str()) {
            self.shows.remove(id);
        } else {
            self.failed_at.insert(id.into(), now);
            self.shows.insert(id.into(), Show::Failed(reason));
        }
    }

    /// Lets time pass: a show that ended without saying why failed anyway.
    pub fn tick(&mut self, now: Instant) {
        for (id, show) in &mut self.shows {
            if matches!(show, Show::Ending(since) if now.duration_since(*since) > REASON_WITHIN) {
                self.failed_at.insert(id.clone(), now);
                *show = Show::Failed(String::new());
            }
        }
    }

    pub(super) fn mirrored(
        &mut self,
        id: &str,
        answer: Result<(), String>,
        now: Instant,
    ) -> Vec<Command> {
        match self.shows.get_mut(id) {
            Some(show @ Show::Starting { .. }) => {
                *show = match answer {
                    Ok(()) => Show::Starting { since: Some(now) },
                    Err(why) => Show::Failed(why),
                }
            }
            // Given up while luchd was still connecting, when there was nothing to stop yet.
            Some(show @ Show::Stopping { pending: true }) => {
                if answer.is_ok() {
                    *show = Show::Stopping { pending: false };
                    return vec![Command::Stop(id.into())];
                }
                self.shows.remove(id);
            }
            // An answer for a show the window has meanwhile let go of changes nothing.
            _ => {}
        }
        Vec::new()
    }

    /// `StopMirror` refused for another reason than there being nothing to stop: luchd's list says what runs.
    pub(super) fn stop_failed(&mut self, id: &str, why: String) {
        self.shows.remove(id);
        self.error = Some(why);
    }

    /// Sound only, the receiver as a speaker (asked for from this window).
    pub fn sound_only(&self, id: &str) -> bool {
        self.requests.get(id).is_some_and(|r| r.source == "audio")
    }

    pub(super) fn stats(&mut self, id: &str, stats: Stats, now: Instant) {
        // Without a picture there are never frames to wait for.
        let on = stats.fps > 0 || (stats.running && self.sound_only(id));
        // luchd says when it asks and for what (`asks`). Without its word, a slow start is guessed to be a dialog: only
        // these ask on this computer (`fast` reads the screen by itself), and where luchd records the X server itself
        // (LUCH-44: it lists the monitors) there is no dialog at all, a picked monitor or window (`window:0x3a00007`)
        // never has one.
        let x11 = !self.screens.monitors.is_empty();
        let portal = !x11
            && self
                .requests
                .get(id)
                .is_some_and(|r| ["monitor", "window", "virtual"].contains(&r.source.as_str()));
        let Some(show) = self.shows.get_mut(id) else {
            return;
        };
        match show {
            Show::Starting { since: Some(_) } | Show::Waiting { .. } | Show::Ending(_) if on => {
                *show = Show::Showing(stats)
            }
            Show::Starting { since: Some(_) } | Show::Waiting { .. } if stats.asking => {
                *show = Show::Waiting { click: stats.click }
            }
            Show::Starting { since: Some(since) }
                if portal && now.duration_since(*since) > DIALOG_AFTER =>
            {
                *show = Show::Waiting { click: false }
            }
            // Also one learnt from luchd's list, whose numbers have no frames when it is sound only.
            Show::Showing(last) if on || stats.running || stats.group.is_some() => *last = stats,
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
            way: None,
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
    fn sound_only_runs_without_a_single_frame() {
        let (mut m, t) = (Model::default(), Instant::now());
        m.start(Request {
            source: "audio".into(),
            ..request()
        });
        m.mirrored("tv", Ok(()), t);
        let running = Stats {
            running: true,
            ..Stats::default()
        };
        m.stats("tv", running.clone(), later(t, 100));
        assert_eq!(m.show("tv"), Some(&Show::Showing(running)));
    }

    #[test]
    fn a_long_wait_in_the_fast_mode_is_still_starting() {
        let (mut m, t) = (Model::default(), Instant::now());
        m.start(request());
        m.mirrored("tv", Ok(()), t);
        m.stats("tv", Stats::default(), later(t, 9000));
        assert_eq!(m.show("tv"), Some(&Show::Starting { since: Some(t) }));
    }

    #[test]
    fn a_long_wait_or_asking_means_the_dialog() {
        let (mut m, t) = (Model::default(), Instant::now());
        let request = || Request {
            source: "monitor".into(),
            ..request()
        };
        m.start(request());
        m.mirrored("tv", Ok(()), t);
        m.stats("tv", Stats::default(), later(t, 1600));
        assert_eq!(m.show("tv"), Some(&Show::Waiting { click: false }));
        m.stats("tv", picture(), later(t, 9000));
        assert!(matches!(m.show("tv"), Some(Show::Showing(_))));

        m.start(request());
        m.mirrored("tv", Ok(()), t);
        let asking = Stats {
            asking: true,
            ..Stats::default()
        };
        m.stats("tv", asking.clone(), later(t, 10));
        assert_eq!(m.show("tv"), Some(&Show::Waiting { click: false }));

        // A monitor or window picked on an X11 desktop (LUCH-44) has no dialog: a slow start (software encoding) is
        // no answer awaited, unless luchd says it asks.
        m.start(Request {
            source: "window:0x3a00007".into(),
            ..request()
        });
        m.mirrored("tv", Ok(()), t);
        m.stats("tv", Stats::default(), later(t, 9000));
        assert_eq!(m.show("tv"), Some(&Show::Starting { since: Some(t) }));

        // Nor a plain monitor there (one monitor: nothing to pick); the click luchd waits for is said by it.
        m.screens = crate::screens::Screens {
            monitors: vec![("monitor:Virtual-1".into(), "Virtual-1 (1280×800)".into())],
            windows: Vec::new(),
        };
        m.start(request());
        m.mirrored("tv", Ok(()), t);
        m.stats("tv", Stats::default(), later(t, 9000));
        assert_eq!(m.show("tv"), Some(&Show::Starting { since: Some(t) }));
        m.stats("tv", asking.clone(), later(t, 9100));
        assert_eq!(m.show("tv"), Some(&Show::Waiting { click: false }));
    }

    /// What is awaited is luchd's word (`asks`), not a guess from the monitors listed when the window opened: the
    /// portal's dialog where the list says X11 (a portal started since), and a click after it where the portal did not
    /// share (portal-then-x11).
    #[test]
    fn the_wait_is_for_what_luchd_asks() {
        let (mut m, t) = (Model::default(), Instant::now());
        let (dialog, click) = (
            Stats::parse(r#"{"state": "asking", "asks": "dialog"}"#),
            Stats::parse(r#"{"state": "asking", "asks": "click"}"#),
        );
        m.screens = crate::screens::Screens {
            monitors: vec![("monitor:Virtual-1".into(), "Virtual-1 (1280×800)".into())],
            windows: Vec::new(),
        };
        m.start(Request {
            source: "window".into(),
            ..request()
        });
        m.mirrored("tv", Ok(()), t);
        m.stats("tv", dialog.clone(), later(t, 10));
        assert_eq!(m.show("tv"), Some(&Show::Waiting { click: false }));
        m.stats("tv", click.clone(), later(t, 5000));
        assert_eq!(m.show("tv"), Some(&Show::Waiting { click: true }));
        m.stats("tv", Stats::default(), later(t, 5250));
        assert_eq!(m.show("tv"), Some(&Show::Waiting { click: true }));
        m.stats("tv", picture(), later(t, 6000));
        assert!(matches!(m.show("tv"), Some(Show::Showing(_))));
    }

    fn tv(mirroring: bool) -> Vec<Receiver> {
        vec![Receiver {
            id: "tv".into(),
            name: "TV".into(),
            mirroring,
            ..Receiver::default()
        }]
    }

    fn starting(t: Instant) -> Model {
        let mut m = Model::default();
        m.listed(tv(false), t);
        m.start(request());
        m.mirrored("tv", Ok(()), t);
        m
    }

    #[test]
    fn gone_before_the_picture_waits_for_the_reason() {
        let t = Instant::now();
        let mut m = starting(t);
        m.listed(tv(false), later(t, 100));
        assert_eq!(m.show("tv"), Some(&Show::Ending(later(t, 100))));
        m.tick(later(t, 900));
        assert!(matches!(m.show("tv"), Some(Show::Ending(_))));
        m.failed("tv", "portal: cancelled".into(), later(t, 950));
        assert_eq!(
            m.show("tv"),
            Some(&Show::Failed("portal: cancelled".into()))
        );

        let mut m = starting(t);
        m.listed(tv(false), t);
        m.tick(later(t, 1100));
        assert_eq!(m.show("tv"), Some(&Show::Failed(String::new())));
    }

    #[test]
    fn an_old_list_does_not_end_a_show() {
        let t = Instant::now();
        let mut m = starting(t);
        m.listed(tv(false), t);
        m.listed(tv(true), later(t, 250));
        m.stats("tv", picture(), later(t, 500));
        assert!(matches!(m.show("tv"), Some(Show::Showing(_))));
    }

    #[test]
    fn a_show_started_elsewhere_is_seen_and_its_end_too() {
        let (mut m, t) = (Model::default(), Instant::now());
        m.listed(tv(true), t);
        assert_eq!(m.show("tv"), Some(&Show::Showing(Stats::default())));
        assert_eq!(m.watched(), ["tv"]);
        m.listed(tv(false), t);
        assert_eq!(m.show("tv"), None, "ended on the TV: nothing to report");
        m.failed("tv", "receiver went away".into(), t);
        assert!(matches!(m.show("tv"), Some(Show::Failed(_))));
    }

    #[test]
    fn a_sound_only_show_started_elsewhere_still_takes_its_numbers() {
        let (mut m, t) = (Model::default(), Instant::now());
        m.listed(tv(true), t);
        let numbers = Stats {
            running: true,
            ..Stats::default()
        };
        m.stats("tv", numbers.clone(), t);
        assert_eq!(m.show("tv"), Some(&Show::Showing(numbers)));
    }

    #[test]
    fn stop_holds_until_luchd_lets_go() {
        let t = Instant::now();
        let mut m = starting(t);
        assert_eq!(m.stop("tv"), [Command::Stop("tv".into())]);
        m.listed(tv(true), t);
        assert_eq!(m.show("tv"), Some(&Show::Stopping { pending: false }));
        m.listed(tv(false), t);
        assert_eq!(m.show("tv"), None);
    }

    #[test]
    fn the_worker_is_told_what_to_watch_once() {
        let t = Instant::now();
        let mut m = starting(t);
        assert_eq!(m.watch_changed(), Some(Command::Watch(vec!["tv".into()])));
        assert_eq!(m.watch_changed(), None);
        m.listed(tv(true), t);
        m.stop("tv");
        m.listed(tv(false), t);
        assert_eq!(m.watch_changed(), Some(Command::Watch(Vec::new())));
    }

    #[test]
    fn a_show_given_up_while_connecting_is_stopped_once_it_starts() {
        let (mut m, t) = (Model::default(), Instant::now());
        m.listed(tv(false), t);
        m.start(request());
        m.stop("tv");
        m.listed(tv(false), t);
        assert_eq!(m.show("tv"), Some(&Show::Stopping { pending: true }));
        assert_eq!(m.mirrored("tv", Ok(()), t), [Command::Stop("tv".into())]);
        m.listed(tv(false), t);
        assert_eq!(m.show("tv"), None);

        // And when it fails instead, there is nothing left to say.
        m.start(request());
        m.stop("tv");
        assert_eq!(m.mirrored("tv", Err("no".into()), t), []);
        assert_eq!(m.show("tv"), None);
    }

    #[test]
    fn giving_up_the_screen_choice_is_not_a_failure() {
        let t = Instant::now();
        for reason in GIVEN_UP {
            let mut m = starting(t);
            m.failed("tv", reason.into(), t);
            assert_eq!(m.show("tv"), None);
        }
    }

    #[test]
    fn an_old_list_does_not_undo_a_failure() {
        let t = Instant::now();
        let mut m = starting(t);
        m.failed("tv", "pipeline".into(), t);
        m.listed(tv(true), later(t, 100));
        assert!(matches!(m.show("tv"), Some(Show::Failed(_))));
        // Mirroring again much later was started elsewhere.
        m.listed(tv(true), later(t, 5000));
        assert!(matches!(m.show("tv"), Some(Show::Showing(_))));
    }

    #[test]
    fn a_receiver_that_left_takes_its_show_along() {
        let (mut m, t) = (Model::default(), Instant::now());
        m.listed(tv(true), t);
        m.listed(Vec::new(), t);
        assert_eq!(m.show("tv"), None);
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
