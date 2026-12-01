//! Who may use this receiver (PROTOCOL.md 3a), as the Android receiver's Gate decides it: the paired senders, known by
//! their certificate, and what an unknown one gets instead: a question on this computer, or nothing while it is banned
//! or questions are coming too often. A sender chooses its own id and key, so refusals count against its key and its
//! address both. Plain logic with the time passed in: the tests go through hours in milliseconds.

use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    fs, io,
    path::PathBuf,
};

pub const MAX_PAIRED: usize = 20;
/// Refusals (Deny, a wrong code) after which a sender is not asked about again for BAN_MS.
pub const STRIKES: u32 = 3;
pub const BAN_MS: u64 = 60 * 60_000;
/// At most PROMPTS questions in PROMPT_WINDOW_MS, whoever asks: a flood of new keys and addresses stays quiet.
pub const PROMPTS: usize = 5;
pub const PROMPT_WINDOW_MS: u64 = 10 * 60_000;
/// What a sender is told to wait while another question is up.
pub const BUSY_RETRY_MS: u64 = 30_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Paired: in without a question.
    Paired,
    /// Unknown: ask the person; `prompt_ended` must follow.
    Prompt,
    /// Refused too often lately: not asked about.
    Banned,
    /// Another question is up, or too many came lately.
    Busy,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sender {
    pub fp: String,
    pub id: String,
    pub name: String,
    pub paired: u64,
    pub used: u64,
}

#[derive(Default)]
struct Strikes {
    count: u32,
    since: u64,
    banned_until: u64,
}

pub struct Gate {
    /// paired.json in the config directory; None keeps the pins in memory only (tests).
    file: Option<PathBuf>,
    paired: HashMap<String, Sender>,
    strikes: HashMap<String, Strikes>,
    prompts: VecDeque<u64>,
    prompting: bool,
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn keys(fp: Option<&str>, address: &str) -> Vec<String> {
    let mut k = Vec::with_capacity(2);
    if let Some(f) = fp {
        k.push(format!("key:{f}"));
    }
    k.push(format!("ip:{address}"));
    k
}

impl Gate {
    pub fn load(file: Option<PathBuf>) -> Gate {
        let mut g = Gate {
            file,
            paired: HashMap::new(),
            strikes: HashMap::new(),
            prompts: VecDeque::new(),
            prompting: false,
        };
        let saved: Option<Value> = g
            .file
            .as_ref()
            .and_then(|f| fs::read(f).ok())
            .and_then(|b| serde_json::from_slice(&b).ok());
        // A damaged list pairs everyone again rather than trusting part of it.
        if let Some(list) = saved.as_ref().and_then(|v| v["paired"].as_array()) {
            for p in list {
                let Some(fp) = p["fp"].as_str() else {
                    g.paired.clear();
                    break;
                };
                g.paired.insert(
                    fp.to_string(),
                    Sender {
                        fp: fp.to_string(),
                        id: p["id"].as_str().unwrap_or("").to_string(),
                        name: p["name"].as_str().unwrap_or("").to_string(),
                        paired: p["paired"].as_u64().unwrap_or(0),
                        used: p["used"].as_u64().unwrap_or(0),
                    },
                );
            }
        }
        g
    }

    fn save(&self) -> io::Result<()> {
        let Some(f) = &self.file else { return Ok(()) };
        let mut list: Vec<&Sender> = self.paired.values().collect();
        list.sort_by_key(|s| std::cmp::Reverse(s.used));
        let v = json!({"paired": list.iter().map(|s| json!({
            "fp": s.fp, "id": s.id, "name": s.name, "paired": s.paired, "used": s.used
        })).collect::<Vec<_>>()});
        if let Some(d) = f.parent() {
            fs::create_dir_all(d)?;
        }
        let tmp = f.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&v)?)?;
        fs::rename(tmp, f)
    }

    /// What to do with a sender whose certificate has fingerprint `fp` (None: an older sender without TLS).
    pub fn check(&mut self, fp: Option<&str>, address: &str, now: u64) -> Verdict {
        if let Some(s) = fp.and_then(|f| self.paired.get_mut(f)) {
            s.used = now;
            let _ = self.save();
            return Verdict::Paired;
        }
        self.ask(fp, address, now)
    }

    /// A sender that asks to pair (`"pair": true` in its hello: it lost its pin for this receiver) is asked about
    /// even when paired, under the same limits as a new one; its pairing stays until a new one replaces it.
    pub fn check_pairing(&mut self, fp: &str, address: &str, now: u64) -> Verdict {
        self.ask(Some(fp), address, now)
    }

    fn ask(&mut self, fp: Option<&str>, address: &str, now: u64) -> Verdict {
        if self.ban_left(fp, address, now) > 0 {
            return Verdict::Banned;
        }
        if self.prompting {
            return Verdict::Busy;
        }
        while self
            .prompts
            .front()
            .is_some_and(|t| now.saturating_sub(*t) >= PROMPT_WINDOW_MS)
        {
            self.prompts.pop_front();
        }
        if self.prompts.len() >= PROMPTS {
            return Verdict::Busy;
        }
        self.prompting = true;
        self.prompts.push_back(now);
        Verdict::Prompt
    }

    /// The question that `check` allowed is gone (answered, closed or timed out).
    pub fn prompt_ended(&mut self) {
        self.prompting = false;
    }

    /// How long a refused sender should wait before asking again, in ms (0: it may ask now).
    pub fn retry_ms(&self, fp: Option<&str>, address: &str, now: u64) -> u64 {
        let ban = self.ban_left(fp, address, now);
        if ban > 0 {
            return ban;
        }
        if self.prompting {
            return BUSY_RETRY_MS;
        }
        if self.prompts.len() >= PROMPTS {
            return (self.prompts[0] + PROMPT_WINDOW_MS).saturating_sub(now);
        }
        0
    }

    /// The person said no, or the code was wrong: counts against the key and the address.
    pub fn strike(&mut self, fp: Option<&str>, address: &str, now: u64) {
        for k in keys(fp, address) {
            let s = self.strikes.entry(k).or_default();
            if s.count == 0 || now.saturating_sub(s.since) >= BAN_MS {
                s.count = 0;
                s.since = now;
            }
            s.count += 1;
            if s.count >= STRIKES {
                s.banned_until = now + BAN_MS;
                s.count = 0;
                s.since = now;
            }
        }
    }

    /// Remembers a sender after its code was right: one key per sender id, the least recently used dropped past 20.
    pub fn pair(&mut self, fp: &str, id: &str, name: &str, now: u64) {
        self.paired.retain(|_, s| s.id != id || id.is_empty());
        self.paired.insert(
            fp.to_string(),
            Sender {
                fp: fp.to_string(),
                id: id.to_string(),
                name: name.to_string(),
                paired: now,
                used: now,
            },
        );
        while self.paired.len() > MAX_PAIRED {
            let oldest = self
                .paired
                .values()
                .min_by_key(|s| s.used)
                .map(|s| s.fp.clone())
                .unwrap();
            self.paired.remove(&oldest);
        }
        if let Err(e) = self.save() {
            eprintln!("[luch-recv] cannot keep the pairing: {e}");
        }
    }

    pub fn is_paired(&self, fp: &str) -> bool {
        self.paired.contains_key(fp)
    }

    /// The paired senders, the most recently used first.
    pub fn paired(&self) -> Vec<Sender> {
        let mut v: Vec<Sender> = self.paired.values().cloned().collect();
        v.sort_by_key(|s| std::cmp::Reverse(s.used));
        v
    }

    /// Forgets one sender by its fingerprint, id or name; all with None. How many went.
    pub fn forget(&mut self, who: Option<&str>) -> usize {
        let before = self.paired.len();
        match who {
            None => self.paired.clear(),
            Some(w) => self
                .paired
                .retain(|fp, s| fp != w && s.id != w && s.name != w),
        }
        let _ = self.save();
        before - self.paired.len()
    }

    fn ban_left(&self, fp: Option<&str>, address: &str, now: u64) -> u64 {
        keys(fp, address)
            .iter()
            .filter_map(|k| self.strikes.get(k))
            .map(|s| s.banned_until.saturating_sub(now))
            .max()
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IP: &str = "192.168.1.2";

    #[test]
    fn a_paired_sender_that_asks_to_pair_is_asked_again_within_the_limits() {
        let mut g = Gate::load(None);
        g.pair("aa", "laptop", "Linux Laptop", 0);
        assert_eq!(g.check_pairing("aa", IP, 1), Verdict::Prompt);
        assert_eq!(
            g.check_pairing("aa", IP, 2),
            Verdict::Busy,
            "one question at a time"
        );
        g.prompt_ended();
        assert_eq!(
            g.check(Some("aa"), IP, 3),
            Verdict::Paired,
            "still paired meanwhile"
        );
        for t in 4..4 + STRIKES as u64 {
            g.strike(Some("aa"), IP, t);
        }
        assert_eq!(g.check_pairing("aa", IP, 10), Verdict::Banned);
    }

    #[test]
    fn a_paired_sender_is_in_and_an_unknown_one_is_asked_one_at_a_time() {
        let mut g = Gate::load(None);
        assert_eq!(g.check(Some("aa"), IP, 0), Verdict::Prompt);
        assert_eq!(g.check(Some("bb"), "192.168.1.3", 1), Verdict::Busy);
        assert_eq!(g.retry_ms(Some("bb"), "192.168.1.3", 1), BUSY_RETRY_MS);
        g.pair("aa", "laptop", "Linux Laptop", 2);
        g.prompt_ended();
        assert_eq!(g.check(Some("aa"), IP, 3), Verdict::Paired);
        assert_eq!(g.check(Some("bb"), "192.168.1.3", 4), Verdict::Prompt);
    }

    #[test]
    fn three_refusals_ban_the_key_and_the_address_for_an_hour() {
        let mut g = Gate::load(None);
        for t in 0..3 {
            assert_eq!(g.check(Some("aa"), IP, t), Verdict::Prompt);
            g.strike(Some("aa"), IP, t);
            g.prompt_ended();
        }
        assert_eq!(g.check(Some("aa"), "192.168.1.9", 10), Verdict::Banned);
        assert_eq!(g.check(Some("new key"), IP, 10), Verdict::Banned);
        assert_eq!(g.check(None, IP, 10), Verdict::Banned, "a plain sender too");
        assert!(g.retry_ms(Some("aa"), IP, 10) > BAN_MS - 100);
        assert_eq!(g.check(Some("aa"), IP, 2 + BAN_MS), Verdict::Prompt);
    }

    #[test]
    fn at_most_five_questions_in_ten_minutes() {
        let mut g = Gate::load(None);
        for i in 0..PROMPTS as u64 {
            assert_eq!(
                g.check(Some(&format!("k{i}")), &format!("10.0.0.{i}"), i),
                Verdict::Prompt
            );
            g.prompt_ended();
        }
        assert_eq!(g.check(Some("k9"), "10.0.0.9", 100), Verdict::Busy);
        assert_eq!(
            g.retry_ms(Some("k9"), "10.0.0.9", 100),
            PROMPT_WINDOW_MS - 100
        );
        assert_eq!(
            g.check(Some("k9"), "10.0.0.9", PROMPT_WINDOW_MS),
            Verdict::Prompt
        );
    }

    #[test]
    fn pins_are_kept_on_disk_one_key_per_sender_at_most_twenty() {
        let dir = std::env::temp_dir().join(format!("luch-recv-gate-{}", uuid::Uuid::new_v4()));
        let file = dir.join("paired.json");
        let mut g = Gate::load(Some(file.clone()));
        g.pair("old", "laptop", "Linux Laptop", 1);
        g.pair("new", "laptop", "Linux Laptop", 2);
        for i in 0..MAX_PAIRED {
            g.pair(&format!("fp{i}"), &format!("id{i}"), "x", 10 + i as u64);
        }
        let g = Gate::load(Some(file));
        assert!(!g.is_paired("old"), "the same sender's new key replaced it");
        assert!(!g.is_paired("new"), "the least recently used went past 20");
        assert!(g.is_paired("fp0") && g.is_paired("fp19"));
        assert_eq!(g.paired().len(), MAX_PAIRED);
        assert_eq!(g.paired()[0].fp, "fp19");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn forgetting_by_name_id_or_all() {
        let mut g = Gate::load(None);
        g.pair("a", "id-a", "Linux Laptop", 1);
        g.pair("b", "id-b", "Phone", 2);
        g.pair("c", "id-c", "Tablet", 3);
        assert_eq!(g.forget(Some("Phone")), 1);
        assert_eq!(g.forget(Some("id-a")), 1);
        assert_eq!(g.forget(None), 1);
        assert!(g.paired().is_empty());
    }
}
