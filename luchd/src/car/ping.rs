//! From linauto (https://github.com/masterxq/linauto, crates/linauto-session/src/ping.rs, 0.6.0), GPL-3.0-or-later,
//! as it is but for the log lines.
//!
//! Pings to the car. The car states in its service discovery response how
//! often the phone pings and how long an answer may take; the phone keeps
//! its own pings going besides answering the pings of the car.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use linauto_protocol::phone::PhoneSession;

/// Unanswered pings that are remembered.
const PENDING_MAX: usize = 16;

pub struct Pinger {
    interval: Duration,
    timeout: Duration,
    epoch: Instant,
    next: Instant,
    /// Sent pings without answer: time stamp, send time.
    pending: VecDeque<(i64, Instant)>,
    /// An unanswered ping was reported and no answer came since.
    late: bool,
    answered: u64,
    rtt_max: Duration,
}

impl Pinger {
    pub fn new(interval_ms: u32, timeout_ms: u32) -> Self {
        let now = Instant::now();
        eprintln!("[luchd] car: pinging the car every {interval_ms} ms, answer expected within {timeout_ms} ms");
        Self {
            interval: Duration::from_millis(interval_ms.max(100) as u64),
            timeout: Duration::from_millis(timeout_ms.max(100) as u64),
            epoch: now,
            next: now,
            pending: VecDeque::new(),
            late: false,
            answered: 0,
            rtt_max: Duration::ZERO,
        }
    }

    /// Sends the next ping when it is due; reports a ping without answer
    /// within the timeout once.
    pub fn tick(&mut self, phone: &mut PhoneSession) -> Result<(), linauto_protocol::Error> {
        let now = Instant::now();
        if now >= self.next {
            // Time stamps in microseconds; the car echoes them.
            let ts = now.duration_since(self.epoch).as_micros() as i64;
            phone.ping(ts)?;
            if self.pending.len() == PENDING_MAX {
                self.pending.pop_front();
            }
            self.pending.push_back((ts, now));
            self.next = (self.next + self.interval).max(now);
        }
        if !self.late
            && self
                .pending
                .front()
                .is_some_and(|p| now.duration_since(p.1) > self.timeout)
        {
            self.late = true;
            eprintln!(
                "[luchd] car: the car did not answer a ping within {} ms ({} answered before)",
                self.timeout.as_millis(),
                self.answered
            );
        }
        Ok(())
    }

    /// The car answered the ping with time stamp `ts`.
    pub fn answered(&mut self, ts: i64) {
        let Some(i) = self.pending.iter().position(|p| p.0 == ts) else {
            eprintln!("[luchd] car: ping answer {ts} without a request");
            return;
        };
        let rtt = self.pending[i].1.elapsed();
        self.pending.drain(..=i);
        self.answered += 1;
        if rtt > self.rtt_max {
            self.rtt_max = rtt;
            eprintln!(
                "[luchd] car: ping round trip {:.1} ms (longest so far)",
                rtt.as_secs_f64() * 1e3
            );
        }
        if self.late {
            self.late = false;
            eprintln!(
                "[luchd] car: the car answers pings again ({:.0} ms)",
                rtt.as_secs_f64() * 1e3
            );
        }
    }
}
