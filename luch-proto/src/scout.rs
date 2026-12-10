//! When a sender searches for Miracast screens over Wi-Fi Direct by itself (luchd's docs/wifi-direct.md, "Searching
//! in the background"). A search takes a computer's only radio off its network's channel for a few hundred ms at a
//! time, so it runs only while a person is choosing a screen (a menu or a window open, a search asked for), in
//! bursts, never while this sender is showing something, and not for ever: a picker left open stops searching after
//! a while without anything done in it.
//!
//! Every sender with a Wi-Fi Direct search keeps this one schedule (luchd, luch-win): the same bursts at the same
//! times, so a parity table can hold them all to it. Times are durations from any fixed point the caller chooses
//! (its own clock), so the rule is pure.

use std::time::Duration;

/// The schedule's numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    /// The first burst when a picker opens: long enough for a TV in listen to be heard on all three social
    /// channels and for a full scan first.
    pub first: Duration,
    /// Each burst after it.
    pub burst: Duration,
    /// From the start of one burst to the next, while the picker is fresh.
    pub every: Duration,
    /// After this long open, bursts come more seldom.
    pub late_after: Duration,
    pub every_late: Duration,
    /// Nothing done in the picker for this long: no more bursts until the person asks (a search, the picker
    /// opened again).
    pub idle_stop: Duration,
}

impl Default for Policy {
    fn default() -> Policy {
        let s = Duration::from_secs;
        Policy {
            first: s(12),
            burst: s(8),
            every: s(42),
            late_after: s(120),
            every_late: s(75),
            idle_stop: s(300),
        }
    }
}

/// How a burst searches: all channels once first (`start_with_full` in wpa_supplicant and NetworkManager), or the
/// social channels 1, 6 and 11 alone, where every device waiting to be found listens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Discovery {
    Full,
    Social,
}

impl Discovery {
    /// The name wpa_supplicant's `Find` (`DiscoveryType`) and NetworkManager's `StartFind` (`discovery-type`) take.
    pub fn as_str(self) -> &'static str {
        match self {
            Discovery::Full => "start_with_full",
            Discovery::Social => "social",
        }
    }
}

/// Why no burst runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Off {
    /// No picker is open.
    Closed,
    /// The person switched background searching off.
    Disabled,
    /// This sender shows something, or holds a direct connection: the radio stays on its channel.
    Busy,
    /// The picker has been open with nothing done in it for `idle_stop`.
    Idle,
}

impl Off {
    pub fn as_str(self) -> &'static str {
        match self {
            Off::Closed => "closed",
            Off::Disabled => "off",
            Off::Busy => "busy",
            Off::Idle => "idle",
        }
    }
}

/// What to do now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Start a burst this long, searching this way.
    Search(Duration, Discovery),
    /// Nothing until then (from now).
    Wait(Duration),
    Off(Off),
}

/// One sender's schedule: when its pickers opened, when the person last did something, when the last burst began.
#[derive(Clone, Debug, Default)]
pub struct Scout {
    pub policy: Policy,
    opened: Option<Duration>,
    active: Duration,
    last: Option<Duration>,
    bursts: u32,
}

impl Scout {
    pub fn new(policy: Policy) -> Scout {
        Scout {
            policy,
            ..Default::default()
        }
    }

    /// A picker opened (or the first of several did): a fresh start, with a full first burst.
    pub fn open(&mut self, now: Duration) {
        if self.opened.is_none() {
            (self.opened, self.last, self.bursts) = (Some(now), None, 0);
        }
        self.active = now;
    }

    /// The last picker closed: the burst running stops now.
    pub fn close(&mut self) {
        self.opened = None;
    }

    pub fn is_open(&self) -> bool {
        self.opened.is_some()
    }

    /// The person did something in the picker: it is not idle.
    pub fn touch(&mut self, now: Duration) {
        self.active = now;
    }

    /// A burst began now (one of the schedule's, or one the person asked for).
    pub fn started(&mut self, now: Duration) {
        self.last = Some(now);
        self.bursts += 1;
    }

    /// What to do at `now`: `enabled` is the person's setting, `busy` whether this sender shows something or holds
    /// a direct connection.
    pub fn next(&self, now: Duration, enabled: bool, busy: bool) -> Next {
        let p = &self.policy;
        let Some(opened) = self.opened else {
            return Next::Off(Off::Closed);
        };
        if !enabled {
            return Next::Off(Off::Disabled);
        }
        if busy {
            return Next::Off(Off::Busy);
        }
        if now.saturating_sub(self.active) >= p.idle_stop {
            return Next::Off(Off::Idle);
        }
        let Some(last) = self.last.filter(|_| self.bursts > 0) else {
            return Next::Search(p.first, Discovery::Full);
        };
        let every = if now.saturating_sub(opened) >= p.late_after {
            p.every_late
        } else {
            p.every
        };
        match (last + every).checked_sub(now) {
            Some(wait) if !wait.is_zero() => Next::Wait(wait),
            _ => Next::Search(p.burst, Discovery::Social),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    /// Runs the schedule from 0 to `until`, a second at a time, as a sender would: each Search is started at once.
    /// Returns (when, how long, how) of each burst.
    fn run(sc: &mut Scout, from: u64, until: u64) -> Vec<(u64, u64, Discovery)> {
        let mut out = Vec::new();
        for t in from..until {
            if let Next::Search(len, how) = sc.next(s(t), true, false) {
                sc.started(s(t));
                out.push((t, len.as_secs(), how));
            }
        }
        out
    }

    #[test]
    fn a_picker_gets_a_long_full_burst_then_short_social_ones_then_fewer_then_none() {
        let mut sc = Scout::default();
        assert_eq!(sc.next(s(0), true, false), Next::Off(Off::Closed));
        sc.open(s(0));
        let bursts = run(&mut sc, 0, 400);
        use Discovery::*;
        assert_eq!(
            bursts,
            vec![
                (0, 12, Full),
                (42, 8, Social),
                (84, 8, Social),
                // Open for 2 minutes: every 75 s.
                (159, 8, Social),
                (234, 8, Social),
            ],
            "nothing done in it for 5 minutes: no more"
        );
        assert_eq!(sc.next(s(300), true, false), Next::Off(Off::Idle));
        // Between bursts it says how long to wait.
        let mut sc = Scout::default();
        sc.open(s(0));
        sc.started(s(0));
        assert_eq!(sc.next(s(12), true, false), Next::Wait(s(30)));
    }

    #[test]
    fn the_person_doing_something_keeps_it_searching_and_a_search_asked_for_counts_as_a_burst() {
        let mut sc = Scout::default();
        sc.open(s(0));
        run(&mut sc, 0, 290);
        sc.touch(s(290));
        // Still searching after 5 minutes, at the late pace.
        let later = run(&mut sc, 290, 520);
        assert_eq!(later.first().map(|b| b.0), Some(309), "{later:?}");
        assert!(later.iter().all(|b| b.2 == Discovery::Social));
        // Idle again 5 minutes after the touch.
        assert_eq!(sc.next(s(590), true, false), Next::Off(Off::Idle));
        // Asked for by the person: it is a burst, and it wakes the picker.
        sc.touch(s(600));
        sc.started(s(600));
        assert_eq!(sc.next(s(601), true, false), Next::Wait(s(74)));
    }

    #[test]
    fn closed_off_or_busy_means_no_burst_and_opening_again_starts_afresh() {
        let mut sc = Scout::default();
        sc.open(s(0));
        sc.started(s(0));
        assert_eq!(sc.next(s(50), false, false), Next::Off(Off::Disabled));
        assert_eq!(sc.next(s(50), true, true), Next::Off(Off::Busy));
        // The show ended: the next burst as due.
        assert!(matches!(
            sc.next(s(50), true, false),
            Next::Search(_, Discovery::Social)
        ));
        sc.close();
        assert_eq!(sc.next(s(60), true, false), Next::Off(Off::Closed));
        assert!(!sc.is_open());
        sc.open(s(70));
        assert_eq!(
            sc.next(s(70), true, false),
            Next::Search(s(12), Discovery::Full)
        );
        // A second picker opening while one is open changes nothing but the activity.
        sc.started(s(70));
        sc.open(s(80));
        assert_eq!(sc.next(s(80), true, false), Next::Wait(s(32)));
        assert_eq!(Discovery::Social.as_str(), "social");
        assert_eq!(Discovery::Full.as_str(), "start_with_full");
    }
}
