//! Whether anyone looks at a list of TVs: what is asked of the LAN again and again (the SSDP search, the receivers'
//! check, resolving anew) is asked only then. Each such packet wakes a sleeping phone and keeps a modem up, on this
//! device and on the others. mDNS announcements are listened to always.
//!
//! A list is open while a front-end says so (`Picker`), and for `LINGER` after a `Refresh` or a `Find`: Phosh's tile,
//! the Plasma widget and the tray's menu say only that they opened. Receivers as sound outputs (speakers.rs) are a
//! list too, the desktop's own, always open: looked at rarely (`QUIET_PACE`). Nothing is asked while the device goes
//! to sleep.

use std::{
    collections::HashSet,
    sync::{LazyLock, Mutex},
    time::Duration,
};

use tokio::{sync::watch, time::Instant};

/// How long after a `Refresh` its list counts as open.
const LINGER: Duration = Duration::from_secs(120);
/// How often, at most, the receivers are asked for the sound outputs alone.
const QUIET_PACE: Duration = Duration::from_secs(300);

#[derive(Default)]
struct State {
    holders: HashSet<String>,
    until: Option<Instant>,
    speakers: bool,
    asleep: bool,
}

pub struct Attention {
    st: Mutex<State>,
    /// Counts the changes of `st`.
    changes: watch::Sender<u64>,
}

static ATTENTION: LazyLock<Attention> = LazyLock::new(Attention::new);

pub fn get() -> &'static Attention {
    &ATTENTION
}

impl Attention {
    fn new() -> Attention {
        Attention {
            st: Mutex::default(),
            changes: watch::channel(0).0,
        }
    }

    fn change(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.st.lock().unwrap_or_else(|e| e.into_inner()));
        self.changes.send_modify(|n| *n += 1);
    }

    /// `who` (a caller on the bus) opened a list.
    pub fn open(&self, who: &str) {
        self.change(|s| {
            s.holders.insert(who.to_string());
        });
    }

    /// `who` closed its list, or left the bus.
    pub fn close(&self, who: &str) {
        let held = self.st.lock().unwrap_or_else(|e| e.into_inner());
        if held.holders.contains(who) {
            drop(held);
            self.change(|s| {
                s.holders.remove(who);
            });
        }
    }

    /// A list was opened by someone who does not say when it closes.
    pub fn touch(&self) {
        self.change(|s| s.until = Some(Instant::now() + LINGER));
    }

    pub fn speakers(&self, on: bool) {
        self.change(|s| s.speakers = on);
    }

    pub fn asleep(&self, asleep: bool) {
        self.change(|s| s.asleep = asleep);
    }

    /// Whether a list is open, and until when if that is known.
    fn list(s: &State) -> (bool, Option<Instant>) {
        if s.asleep {
            return (false, None);
        }
        if !s.holders.is_empty() {
            return (true, None);
        }
        match s.until {
            Some(t) if t > Instant::now() => (true, Some(t)),
            _ => (false, None),
        }
    }

    /// Whether what is found is to be kept fresh now.
    pub fn watched(&self) -> bool {
        let s = self.st.lock().unwrap_or_else(|e| e.into_inner());
        Self::list(&s).0 || (s.speakers && !s.asleep)
    }

    /// Resolves once `watched` is no longer `was`.
    pub async fn turned(&self, was: bool) {
        let mut rx = self.changes.subscribe();
        loop {
            rx.borrow_and_update();
            if self.watched() != was {
                return;
            }
            let until = Self::list(&self.st.lock().unwrap_or_else(|e| e.into_inner())).1;
            tokio::select! {
                _ = rx.changed() => {}
                _ = async { match until { Some(t) => tokio::time::sleep_until(t).await, None => std::future::pending().await } } => {}
            }
        }
    }

    /// The next turn of something done every `pace` while a list is open (`since`: when it was done last): right
    /// away when a list opens later than that, never while none is.
    pub async fn turn(&self, since: Instant, pace: Duration) {
        let mut rx = self.changes.subscribe();
        loop {
            rx.borrow_and_update();
            let due = {
                let s = self.st.lock().unwrap_or_else(|e| e.into_inner());
                if Self::list(&s).0 {
                    Some(since + pace)
                } else if s.speakers && !s.asleep {
                    Some(since + pace.max(QUIET_PACE))
                } else {
                    None
                }
            };
            tokio::select! {
                _ = rx.changed() => {}
                // Asked again at the time: the list may have closed by itself meanwhile (`LINGER`).
                _ = async { match due { Some(t) => tokio::time::sleep_until(t).await, None => std::future::pending().await } } => {
                    if self.watched() {
                        return;
                    }
                    // Its `LINGER` ran out: the next change is waited for.
                    let _ = rx.changed().await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    async fn comes(f: impl std::future::Future<Output = ()>, within: Duration) -> bool {
        tokio::time::timeout(within, f).await.is_ok()
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_is_due_while_no_list_is_open() {
        let a = Attention::new();
        assert!(!a.watched());
        assert!(!comes(a.turn(Instant::now(), 20 * S), 3600 * S).await);
    }

    #[tokio::test(start_paused = true)]
    async fn an_open_list_is_kept_fresh_until_it_closes() {
        let a = Attention::new();
        a.open(":1.5");
        a.open(":1.5");
        let t = Instant::now();
        assert!(!comes(a.turn(t, 20 * S), 19 * S).await);
        assert!(comes(a.turn(t, 20 * S), 2 * S).await);
        // Opened long after the last time: due at once.
        a.close(":1.5");
        assert!(!comes(a.turn(t, 20 * S), 3600 * S).await);
        a.open(":1.6");
        assert!(comes(a.turn(t, 20 * S), S).await);
        a.close(":1.5"); // not its list
        assert!(a.watched());
    }

    #[tokio::test(start_paused = true)]
    async fn a_refresh_counts_as_open_for_a_while() {
        let a = Attention::new();
        a.touch();
        assert!(a.watched());
        assert!(!comes(a.turned(true), LINGER - S).await);
        assert!(comes(a.turned(true), 2 * S).await);
        assert!(!a.watched());
        // Due only after the list closed by itself: never.
        a.touch();
        assert!(!comes(a.turn(Instant::now(), LINGER + S), 3600 * S).await);
    }

    #[tokio::test(start_paused = true)]
    async fn sound_outputs_are_looked_at_rarely_and_a_sleeping_device_asks_nothing() {
        let a = Attention::new();
        a.speakers(true);
        let t = Instant::now();
        assert!(!comes(a.turn(t, 20 * S), QUIET_PACE - S).await);
        assert!(comes(a.turn(t, 20 * S), 2 * S).await);
        a.open(":1.5");
        a.asleep(true);
        assert!(!a.watched());
        assert!(!comes(a.turn(t, 20 * S), 3600 * S).await);
        a.asleep(false);
        assert!(comes(a.turn(t, 20 * S), S).await);
    }
}
