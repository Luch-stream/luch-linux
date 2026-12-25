//! The open questions "May … control this computer?" for a panel that asks them itself: a Steam Deck's Game Mode has no
//! notification server, so the Decky plugin shows the question as its own window (docs/dbus.md, `InputQuestion`).

use std::sync::{
    atomic::{AtomicU32, AtomicUsize, Ordering},
    Mutex, MutexGuard,
};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::{oneshot, watch};

use super::ask::Answer;

/// How long a panel's call waits for news; it calls again then.
pub const WAIT: Duration = Duration::from_secs(50);
/// Between two of its calls a panel still counts as there.
const BETWEEN: Duration = Duration::from_secs(5);

struct Open {
    n: u32,
    says: Value,
    answer: oneshot::Sender<Answer>,
}

pub struct Panel {
    open: Mutex<Vec<Open>>,
    news: watch::Sender<()>,
    next: AtomicU32,
    waiting: AtomicUsize,
    seen: Mutex<Option<Instant>>,
}

/// An open question: gone from every panel once this is dropped.
pub struct Question<'a>(&'a Panel, u32);

impl Drop for Question<'_> {
    fn drop(&mut self) {
        self.0.lock().retain(|o| o.n != self.1);
        self.0.news.send_replace(());
    }
}

/// A panel's call under way, also when the call is dropped.
struct Waiting<'a>(&'a Panel);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        *self.0.seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        self.0.waiting.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Panel {
    pub fn new() -> Self {
        Panel {
            open: Mutex::default(),
            news: watch::channel(()).0,
            next: AtomicU32::new(1),
            waiting: AtomicUsize::new(0),
            seen: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Open>> {
        self.open.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Opens a question; the receiver gives a panel's answer.
    pub fn ask(
        &self,
        receiver: &str,
        devices: &[String],
    ) -> (Question<'_>, oneshot::Receiver<Answer>) {
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        let (answer, rx) = oneshot::channel();
        let says = json!({"question": n, "name": receiver, "devices": devices});
        self.lock().push(Open { n, says, answer });
        self.news.send_replace(());
        (Question(self, n), rx)
    }

    /// False when that question is not open (any more).
    pub fn answer(&self, n: u32, a: Answer) -> bool {
        let mut open = self.lock();
        let Some(i) = open.iter().position(|o| o.n == n) else {
            return false;
        };
        let o = open.remove(i);
        drop(open);
        self.news.send_replace(());
        o.answer.send(a).is_ok()
    }

    /// The oldest open question (`{}`: none), as soon as it is another than `seen` (0: none), else after `wait`.
    pub async fn next(&self, seen: u32, wait: Duration) -> Value {
        self.waiting.fetch_add(1, Ordering::Relaxed);
        let _here = Waiting(self);
        let mut news = self.news.subscribe();
        let end = tokio::time::Instant::now() + wait;
        loop {
            news.borrow_and_update();
            let (n, says) = self
                .lock()
                .first()
                .map_or((0, json!({})), |o| (o.n, o.says.clone()));
            if n != seen {
                return says;
            }
            if tokio::time::timeout_at(end, news.changed()).await.is_err() {
                return says;
            }
        }
    }

    /// Whether a panel is there to ask the person.
    pub fn there(&self) -> bool {
        self.waiting.load(Ordering::Relaxed) > 0
            || self
                .seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some_and(|t| t.elapsed() < BETWEEN)
    }
}

/// luchd's own.
pub static PANEL: std::sync::LazyLock<Panel> = std::sync::LazyLock::new(Panel::new);

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_panel_hears_a_question_and_its_answer_comes_back_once() {
        let p = Panel::new();
        assert!(!p.there());
        let (said, (_q, rx)) = tokio::join!(p.next(0, Duration::from_secs(5)), async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert!(p.there(), "its call waits");
            p.ask("Laptop", &["mouse".into()])
        });
        assert_eq!(said["name"], "Laptop");
        assert_eq!(said["devices"], json!(["mouse"]));
        let n = said["question"].as_u64().unwrap() as u32;
        assert!(p.there(), "between two calls");
        assert!(!p.answer(n + 1, Answer::Always), "another question's");
        assert!(p.answer(n, Answer::Once));
        assert!(!p.answer(n, Answer::Always), "answered already");
        assert_eq!(rx.await.unwrap(), Answer::Once);
        assert_eq!(p.next(n, Duration::from_secs(5)).await, json!({}));
    }

    #[tokio::test]
    async fn a_question_withdrawn_is_taken_off_the_panel_and_the_next_one_shows() {
        let p = Panel::new();
        let (a, _ra) = p.ask("A", &[]);
        let (_b, _rb) = p.ask("B", &[]);
        let n = p.next(0, Duration::ZERO).await["question"]
            .as_u64()
            .unwrap() as u32;
        assert_eq!(
            p.next(n, Duration::from_millis(10)).await["name"],
            "A",
            "no news: the same one after the wait"
        );
        let (said, ()) = tokio::join!(p.next(n, Duration::from_secs(5)), async { drop(a) });
        assert_eq!(said["name"], "B");
    }
}
