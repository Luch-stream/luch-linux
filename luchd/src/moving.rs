//! Moving this computer's own show to another TV (PROTOCOL.md 4p, `MoveShow`): which TVs a row's "Move to" offers
//! (luch-proto's `handover::targets` over the TVs luchd knows), what the new TV is asked to start, and the move itself:
//! the new TV first, the old one stopped only once the new one plays, a refusal or 30 s leaving the old one as it was.
//! The rule is luch-proto's; this file only feeds it what luchd knows and does what it says.

use std::{
    collections::HashMap,
    future::Future,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use luch_proto::handover::{self, Did, Handover, Item, Plan, Tv};
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::tv;

/// The ways luchd mirrors this screen to (`Mirror`): DLNA shows no screen.
pub const MIRRORS: [&str; 4] = ["luch", "cast", "miracast", "airplay"];

/// What this computer cast to a TV, to cast it again on another one: under the id it plays under (a Luch receiver's
/// own id, a TV row's id for the others).
#[derive(Clone, Debug)]
pub struct Own {
    /// The id `Cast` was asked with.
    pub row: String,
    pub items: Vec<String>,
    /// `Cast`'s options as JSON (headers, subs, nav, title...).
    pub options: Value,
    /// Who cast it (a D-Bus name): the episodes of the page go on to it.
    pub caller: Option<String>,
}

/// Every `media_state` luchd tells (MediaStateChanged), by the id it is told under, for moves under way.
static STATES: LazyLock<broadcast::Sender<(String, Value)>> =
    LazyLock::new(|| broadcast::channel(64).0);

/// The last `media_state` told for each id, and when: what a move starts from.
static LAST: LazyLock<Mutex<HashMap<String, (Value, Instant)>>> = LazyLock::new(Default::default);

/// A `media_state` luchd tells: kept as the last one of `id` and passed to the moves under way.
pub fn told(id: &str, state: &Value) {
    if let Ok(mut l) = LAST.lock() {
        l.insert(id.to_string(), (state.clone(), Instant::now()));
    }
    let _ = STATES.send((id.to_string(), state.clone()));
}

/// A new show under `id`: the end of the last one is no longer its state.
pub fn forget(id: &str) {
    if let Ok(mut l) = LAST.lock() {
        l.remove(id);
    }
}

/// The states told from now on.
pub fn states() -> broadcast::Receiver<(String, Value)> {
    STATES.subscribe()
}

/// The last `media_state` of `id` and how long ago it was told.
pub fn last(id: &str) -> Option<(Value, Duration)> {
    LAST.lock()
        .ok()?
        .get(id)
        .map(|(v, at)| (v.clone(), at.elapsed()))
}

/// Whether a state is the end of what played.
pub fn over(state: &Value) -> bool {
    matches!(state["state"].as_str(), Some("ended" | "stopped" | "error"))
}

/// Whether media told under `id` still plays: its last state is not an end (none told yet: it is starting).
pub fn plays(id: &str) -> bool {
    last(id).is_none_or(|(v, _)| !over(&v))
}

/// The TVs as the menu lists them, for `handover::targets`: each row's id and name, its ways best first, and its
/// Luch receiver's welcome `modes` when one was heard.
pub fn tvs(groups: &[tv::Group], welcomes: &HashMap<String, Value>) -> Vec<Tv> {
    groups
        .iter()
        .map(|g| {
            let modes = g
                .ways
                .iter()
                .find(|w| w.kind == tv::Kind::Luch)
                .and_then(|w| welcomes.get(&w.id))
                .and_then(|w| w["modes"].as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|m| m.as_str().map(String::from))
                        .collect()
                });
            let mut ways: Vec<String> = Vec::new();
            for w in &g.ways {
                let k = w.kind.as_str().to_string();
                if !ways.contains(&k) {
                    ways.push(k);
                }
            }
            Tv {
                id: g.ways[0].id.clone(),
                name: g.ways[0].name.clone(),
                ways,
                modes,
            }
        })
        .collect()
}

/// The rows without a screen (speakers), by the ids `tvs` gives them.
pub fn speakers(groups: &[tv::Group]) -> Vec<String> {
    groups
        .iter()
        .filter(|g| g.ways.iter().all(|w| !w.screen))
        .map(|g| g.ways[0].id.clone())
        .collect()
}

/// The entries under a row's "Move to" for a show of `kind` on it: luch-proto's rule over the TVs listed. A speaker
/// (`speakers`: rows without a screen) is no place for a picture: offered for this computer's sound alone.
pub fn targets(kind: &str, row: &str, tvs: &[Tv], speakers: &[String]) -> Vec<Item> {
    handover::targets(kind, row, tvs, &MIRRORS)
        .into_iter()
        .filter(|i| kind == "audio" || !speakers.contains(&i.id))
        .collect()
}

/// The entries as `Devices` writes them: `{"id","label","enabled"}`, `reason` on a greyed-out one.
pub fn to_json(items: &[Item]) -> Value {
    json!(items)
}

/// `Cast`'s options for the new TV: the old ones (same title, subtitles, headers, poster, episodes), started where
/// the plan says, at its speed and paused as it was; no way named, the new TV's best is taken.
pub fn options(old: &Value, plan: &Plan) -> Value {
    let mut o = match old {
        Value::Object(_) => old.clone(),
        _ => json!({}),
    };
    let m = o.as_object_mut().expect("an object");
    m.remove("transport");
    m.remove("start");
    m.remove("rate");
    m.remove("paused");
    if let Some(s) = plan.start.filter(|s| *s > 0.0) {
        m.insert("start".into(), json!(s));
    }
    if plan.rate != 1.0 {
        m.insert("rate".into(), json!(plan.rate));
    }
    if plan.paused {
        m.insert("paused".into(), json!(true));
    }
    o
}

/// The state a move starts from: the old TV's last `media_state`, heard `elapsed` ago; before it told any, the
/// media sent counts as `loading` at its start (its options' `start`), no time gone by (PROTOCOL.md 4p).
pub fn state_from(last: Option<(Value, Duration)>, options: &Value) -> (Value, Duration) {
    match last {
        Some((v, at)) if v["state"].is_string() => (v, at),
        _ => (
            json!({"state": "loading", "pos": options["start"].as_f64().unwrap_or(0.0),
                "rate": options["rate"].as_f64().unwrap_or(1.0)}),
            Duration::ZERO,
        ),
    }
}

/// Whether a state lists the new TV's tracks: some audio or subtitles (an Android receiver sends empty lists while
/// it loads).
pub fn lists_tracks(state: &Value) -> bool {
    let some = |k: &str| state["tracks"][k].as_array().is_some_and(|a| !a.is_empty());
    some("audio") || some("sub")
}

/// How long after the move the new TV's tracks are still waited for, to ask for the same audio and subtitles.
pub const TRACKS_WITHIN: Duration = Duration::from_secs(5);

/// What a move does to the TVs and the person; luchd's D-Bus object in luchd, fakes in the tests.
pub trait Steps {
    /// Starts the show on the new TV: Ok(true) when it already shows (a mirror whose session is up), Ok(false) when
    /// its states will tell; Err with the refusal in words.
    fn start_new(&self) -> impl Future<Output = Result<bool, String>> + Send;
    fn stop_new(&self) -> impl Future<Output = ()> + Send;
    fn stop_old(&self) -> impl Future<Output = ()> + Send;
    /// A track asked of the new TV (`media_cmd` without "t").
    fn track(&self, cmd: Value) -> impl Future<Output = ()> + Send;
    fn say(&self, words: &str, moved: bool) -> impl Future<Output = ()> + Send;
}

/// One move from the TV named `from` to the one named `to`. `new_ids`/`old_ids`: the ids their states are told
/// under; `plan`: what the new TV was asked, for its tracks (None for a mirror). `states` must be taken before the
/// start, so that no state of the new TV is missed. Returns whether it moved and the words told.
#[allow(clippy::too_many_arguments)]
pub async fn run<S: Steps>(
    steps: &S,
    from: &str,
    to: &str,
    new_ids: &[String],
    old_ids: &[String],
    plan: Option<&Plan>,
    mut states: broadcast::Receiver<(String, Value)>,
    within: Duration,
) -> (bool, String) {
    let mut h = Handover::new(from, to);
    let mut said = (false, String::new());
    let mut tracks_asked = plan.is_none();
    // Once the move is over, the new TV's tracks are waited for a little longer.
    let mut tracks_until = None;
    // The time runs from when the new TV took the request (`Cast` answered, `Mirror` returned).
    let mut deadline = None;
    // A video the new TV cannot decode is converted for it once (PROTOCOL.md 4b): only a second such error ends it.
    let mut decode_tried = false;
    let mut todo = h.start();
    loop {
        for did in std::mem::take(&mut todo) {
            match did {
                Did::StartNew => {
                    // What the new TV told before it was asked (a show of ours still on it) is not this move's.
                    while !matches!(
                        states.try_recv(),
                        Err(broadcast::error::TryRecvError::Empty
                            | broadcast::error::TryRecvError::Closed)
                    ) {}
                    match steps.start_new().await {
                        Ok(true) => todo.extend(h.new_state("playing", None)),
                        Ok(false) => deadline = Some(tokio::time::Instant::now() + within),
                        Err(e) => todo.extend(h.failed(Some(&e))),
                    }
                }
                Did::StopOld => steps.stop_old().await,
                Did::StopNew => steps.stop_new().await,
                Did::Say(w) => {
                    let moved = w.starts_with("Moved to ");
                    steps.say(&w, moved).await;
                    said = (moved, w);
                }
            }
        }
        if !todo.is_empty() {
            continue;
        }
        if h.over() {
            // Moved: its tracks may come after it plays, for a few seconds more.
            if !said.0 || tracks_asked {
                return said;
            }
            let until =
                *tracks_until.get_or_insert_with(|| tokio::time::Instant::now() + TRACKS_WITHIN);
            tokio::select! {
                _ = tokio::time::sleep_until(until) => return said,
                got = states.recv() => match got {
                    Ok((id, v)) if new_ids.contains(&id) && lists_tracks(&v) => {
                        for c in handover::tracks(plan.expect("media has a plan"), &v) {
                            steps.track(json!(c)).await;
                        }
                        return said;
                    }
                    Err(broadcast::error::RecvError::Closed) => return said,
                    _ => {}
                },
            }
            continue;
        }
        let time_up = async {
            match deadline {
                Some(d) => tokio::time::sleep_until(d).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = time_up => todo = h.timeout(),
            got = states.recv() => match got {
                Ok((id, v)) if new_ids.contains(&id) => {
                    if !tracks_asked && lists_tracks(&v) {
                        tracks_asked = true;
                        for c in handover::tracks(plan.expect("media has a plan"), &v) {
                            steps.track(json!(c)).await;
                        }
                    }
                    let detail = v["detail"].as_str();
                    if v["state"] == "error" && v["why"] == "cannot_decode" && !decode_tried {
                        decode_tried = true;
                        continue;
                    }
                    todo = match v["state"].as_str().unwrap_or("") {
                        // Stopped on the TV (its remote, another sender) before it played: a refusal.
                        "stopped" => h.failed(detail),
                        s => h.new_state(s, detail),
                    };
                }
                Ok((id, v)) if old_ids.contains(&id) && over(&v) => todo = h.old_gone(),
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => todo = h.failed(None),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// A move's steps written down in order; the new TV answers its start as `start` says.
    struct Fake {
        log: Arc<Mutex<Vec<String>>>,
        start: Result<bool, String>,
    }

    impl Fake {
        fn new(start: Result<bool, String>) -> Fake {
            Fake {
                log: Default::default(),
                start,
            }
        }
        fn put(&self, s: String) {
            self.log.lock().unwrap().push(s);
        }
        fn log(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }
    }

    impl Steps for Fake {
        async fn start_new(&self) -> Result<bool, String> {
            self.put("start_new".into());
            self.start.clone()
        }
        async fn stop_new(&self) {
            self.put("stop_new".into());
        }
        async fn stop_old(&self) {
            self.put("stop_old".into());
        }
        async fn track(&self, cmd: Value) {
            self.put(format!("track {cmd}"));
        }
        async fn say(&self, words: &str, moved: bool) {
            self.put(format!("say {moved} {words}"));
        }
    }

    fn ids(s: &str) -> Vec<String> {
        vec![s.to_string()]
    }

    /// The states the TVs tell, sent a moment after the move has begun.
    fn tell(tx: &broadcast::Sender<(String, Value)>, states: Vec<(&str, Value)>) {
        let tx = tx.clone();
        let states: Vec<(String, Value)> = states
            .into_iter()
            .map(|(i, v)| (i.to_string(), v))
            .collect();
        tokio::spawn(async move {
            for s in states {
                tokio::time::sleep(Duration::from_millis(20)).await;
                let _ = tx.send(s);
            }
        });
    }

    /// The new TV loads then plays: its tracks are asked once it lists them, then the old one stops.
    #[tokio::test]
    async fn the_new_tv_plays_then_the_old_one_stops() {
        let (tx, rx) = broadcast::channel(16);
        let f = Fake::new(Ok(false));
        let old = json!({"state": "playing", "pos": 60.0, "dur": 600.0, "rate": 1.0,
            "tracks": {"audio": [{"id": "a1", "lang": "de"}, {"id": "a2", "lang": "en"}], "sub": [{"id": "s1", "lang": "en"}]},
            "sel": {"audio": "a2", "sub": null}});
        let plan = handover::plan(&old, "cast", Duration::from_secs(2));
        assert_eq!(plan.start, Some(62.0));
        tell(
            &tx,
            vec![
                ("tv-a", json!({"state": "playing"})),
                ("tv-b", json!({"state": "loading"})),
                (
                    "tv-b",
                    json!({"state": "playing", "tracks": {"audio": [{"id": "1", "lang": "en"}, {"id": "2", "lang": "de"}],
                    "sub": [{"id": "3", "lang": "en"}]}, "sel": {"audio": "2", "sub": "3"}}),
                ),
            ],
        );
        let r = run(
            &f,
            "Living room TV",
            "Bedroom TV",
            &ids("tv-b"),
            &ids("tv-a"),
            Some(&plan),
            rx,
            Duration::from_secs(5),
        )
        .await;
        assert_eq!(r, (true, "Moved to Bedroom TV".into()));
        assert_eq!(
            f.log(),
            [
                "start_new",
                r#"track {"do":"audio","id":"1"}"#,
                r#"track {"do":"sub","id":null}"#,
                "stop_old",
                "say true Moved to Bedroom TV",
            ]
        );
    }

    /// Empty track lists while the new TV loads are no tracks: the ones it lists once it plays are asked for, after
    /// the move, within a few seconds.
    #[tokio::test]
    async fn tracks_listed_after_it_plays_are_still_asked() {
        let (tx, rx) = broadcast::channel(16);
        let f = Fake::new(Ok(false));
        let old = json!({"state": "playing", "pos": 60.0, "rate": 1.0,
            "tracks": {"audio": [{"id": "a2", "lang": "en"}], "sub": []}, "sel": {"audio": "a2", "sub": null}});
        let plan = handover::plan(&old, "luch", Duration::ZERO);
        tell(
            &tx,
            vec![
                (
                    "tv-b",
                    json!({"state": "loading", "tracks": {"audio": [], "sub": []}}),
                ),
                (
                    "tv-b",
                    json!({"state": "playing", "tracks": {"audio": [], "sub": []}}),
                ),
                (
                    "tv-b",
                    json!({"state": "playing", "tracks": {"audio": [{"id": "1", "lang": "de"}, {"id": "2", "lang": "en"}], "sub": []},
                        "sel": {"audio": "1"}}),
                ),
            ],
        );
        let r = run(
            &f,
            "A",
            "B",
            &ids("tv-b"),
            &ids("tv-a"),
            Some(&plan),
            rx,
            Duration::from_secs(5),
        )
        .await;
        assert!(r.0);
        assert_eq!(
            f.log()[..3],
            ["start_new", "stop_old", "say true Moved to B"]
        );
        assert!(
            f.log()[3..].contains(&r#"track {"do":"audio","id":"2"}"#.to_string()),
            "{:?}",
            f.log()
        );
    }

    /// What the new TV told before it was asked (a show of ours that ended there) is not this move's answer.
    #[tokio::test]
    async fn states_before_the_request_are_not_the_moves() {
        let (tx, rx) = broadcast::channel(16);
        let f = Fake::new(Ok(false));
        tx.send((
            "tv-b".into(),
            json!({"state": "stopped", "reason": "sender"}),
        ))
        .unwrap();
        tell(&tx, vec![("tv-b", json!({"state": "playing"}))]);
        let r = run(
            &f,
            "A",
            "B",
            &ids("tv-b"),
            &ids("tv-a"),
            None,
            rx,
            Duration::from_secs(5),
        )
        .await;
        assert_eq!(r, (true, "Moved to B".into()));
    }

    /// A TV with no screen is not offered a picture, only this computer's sound.
    #[test]
    fn a_speaker_takes_only_the_sound() {
        let tv = |id: &str, ways: &[&str]| Tv {
            id: id.into(),
            name: id.into(),
            ways: ways.iter().map(|w| w.to_string()).collect(),
            modes: None,
        };
        let tvs = [
            tv("a", &["cast"]),
            tv("b", &["cast"]),
            tv("spk", &["airplay"]),
        ];
        let speakers = ["spk".to_string()];
        let ids = |kind| {
            targets(kind, "a", &tvs, &speakers)
                .into_iter()
                .map(|i| i.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("media"), ["b"]);
        assert_eq!(ids("mirror"), ["b"]);
        assert!(ids("audio").contains(&"spk".to_string()));
    }

    /// A refusal of the start: the old TV gets nothing, the person reads why.
    #[tokio::test]
    async fn a_refusal_leaves_the_old_tv_as_it_was() {
        let (_tx, rx) = broadcast::channel(16);
        let f = Fake::new(Err("Bedroom TV: LOAD_FAILED".into()));
        let r = run(
            &f,
            "Living room TV",
            "Bedroom TV",
            &ids("tv-b"),
            &ids("tv-a"),
            None,
            rx,
            Duration::from_secs(5),
        )
        .await;
        let words =
            "Could not move to Bedroom TV: Bedroom TV: LOAD_FAILED. Still on Living room TV.";
        assert_eq!(r, (false, words.to_string()));
        assert_eq!(
            f.log(),
            ["start_new", "stop_new", &format!("say false {words}")]
        );
    }

    /// An error state, or a stop on the new TV before it played, is a refusal too.
    #[tokio::test]
    async fn an_error_or_a_stop_of_the_new_tv_is_a_refusal() {
        for (state, why) in [
            (
                json!({"state": "error", "detail": "no such file"}),
                "no such file",
            ),
            (
                json!({"state": "stopped", "reason": "receiver"}),
                "it did not start",
            ),
        ] {
            let (tx, rx) = broadcast::channel(16);
            let f = Fake::new(Ok(false));
            tell(&tx, vec![("tv-b", state)]);
            let (moved, words) = run(
                &f,
                "A",
                "B",
                &ids("tv-b"),
                &ids("tv-a"),
                None,
                rx,
                Duration::from_secs(5),
            )
            .await;
            assert!(!moved);
            assert_eq!(words, format!("Could not move to B: {why}. Still on A."));
            assert!(!f.log().contains(&"stop_old".to_string()));
        }
    }

    /// Nothing within the time: the new one is stopped, the old one plays on.
    #[tokio::test]
    async fn no_start_in_time_gives_up() {
        let (_tx, rx) = broadcast::channel(16);
        let f = Fake::new(Ok(false));
        let (moved, words) = run(
            &f,
            "A",
            "B",
            &ids("tv-b"),
            &ids("tv-a"),
            None,
            rx,
            Duration::from_millis(100),
        )
        .await;
        assert!(!moved);
        assert_eq!(
            words,
            "Could not move to B: it did not start within 30 s. Still on A."
        );
        assert_eq!(f.log()[..2], ["start_new", "stop_new"]);
    }

    /// The old show ended meanwhile: nothing to stop. A mirror that is up at once is taken at once.
    #[tokio::test]
    async fn an_ended_old_show_is_not_stopped_and_a_mirror_is_taken_once_up() {
        let (tx, rx) = broadcast::channel(16);
        let f = Fake::new(Ok(false));
        tell(
            &tx,
            vec![
                ("tv-a", json!({"state": "ended"})),
                ("tv-b", json!({"state": "paused"})),
            ],
        );
        let r = run(
            &f,
            "A",
            "B",
            &ids("tv-b"),
            &ids("tv-a"),
            None,
            rx,
            Duration::from_secs(5),
        )
        .await;
        assert!(r.0);
        assert_eq!(f.log(), ["start_new", "say true Moved to B"]);

        let (_tx, rx) = broadcast::channel(16);
        let f = Fake::new(Ok(true));
        let r = run(
            &f,
            "A",
            "B",
            &ids("tv-b"),
            &ids("tv-a"),
            None,
            rx,
            Duration::from_secs(5),
        )
        .await;
        assert!(r.0);
        assert_eq!(f.log(), ["start_new", "stop_old", "say true Moved to B"]);
    }

    /// Before the old TV told anything, the media sent counts as loading at its start, no time gone by.
    #[test]
    fn before_any_state_the_sent_start_counts() {
        let o = json!({"start": 30.0, "rate": 1.5, "paused": true});
        let (v, at) = state_from(None, &o);
        assert_eq!(v["state"], "loading");
        let plan = handover::plan(&v, "cast", at);
        assert_eq!(
            (plan.start, plan.rate, plan.paused),
            (Some(30.0), 1.5, false)
        );
        let told = Some((
            json!({"state": "playing", "pos": 10.0}),
            Duration::from_secs(1),
        ));
        let (v, at) = state_from(told, &o);
        assert_eq!(handover::plan(&v, "dlna", at).start, Some(11.0));
    }

    /// A video the new TV cannot decode is converted once, not taken as a refusal.
    #[tokio::test]
    async fn cannot_decode_waits_for_the_converted_one() {
        let (tx, rx) = broadcast::channel(16);
        let f = Fake::new(Ok(false));
        tell(
            &tx,
            vec![
                ("tv-b", json!({"state": "error", "why": "cannot_decode"})),
                ("tv-b", json!({"state": "playing"})),
            ],
        );
        let r = run(
            &f,
            "A",
            "B",
            &ids("tv-b"),
            &ids("tv-a"),
            None,
            rx,
            Duration::from_secs(5),
        )
        .await;
        assert_eq!(r, (true, "Moved to B".into()));
    }

    /// The new TV's options: the old ones, started at the plan's position, speed and pause, no way named.
    #[test]
    fn the_new_tv_gets_the_old_options_where_it_was() {
        let old = json!({"title": "Film", "subs": ["/tmp/a.srt"], "headers": {"Referer": "https://example.org/"},
            "transport": "dlna", "start": 5, "nav": {"title": "Ep 2"}});
        let plan = Plan {
            start: Some(62.5),
            rate: 1.5,
            paused: true,
            ..Plan::default()
        };
        assert_eq!(
            options(&old, &plan),
            json!({"title": "Film", "subs": ["/tmp/a.srt"], "headers": {"Referer": "https://example.org/"},
                "nav": {"title": "Ep 2"}, "start": 62.5, "rate": 1.5, "paused": true})
        );
        let live = Plan {
            start: None,
            rate: 1.0,
            ..Plan::default()
        };
        assert_eq!(options(&Value::Null, &live), json!({}));
    }

    /// The menu's TVs: a row's ways once each, best first, and its Luch receiver's modes.
    #[test]
    fn the_tvs_are_the_rows_with_their_ways_and_modes() {
        let entry = |kind: tv::Kind, id: &str, name: &str, addr: &str| tv::Entry {
            kind,
            id: id.into(),
            name: name.into(),
            model: String::new(),
            address: addr.into(),
            ifname: String::new(),
            port: 1,
            can: kind.can().to_vec(),
            screen: true,
            media_last: false,
            possible: false,
        };
        let groups = tv::group([
            entry(tv::Kind::Luch, "luch-1", "Living room TV", "192.168.1.10"),
            entry(tv::Kind::Cast, "cast:1", "Living room TV", "192.168.1.10"),
            entry(tv::Kind::Dlna, "dlna:2", "Bedroom TV", "192.168.1.11"),
        ]);
        let welcomes = HashMap::from([("luch-1".to_string(), json!({"modes": ["mirror"]}))]);
        let tvs = tvs(&groups, &welcomes);
        let living = tvs.iter().find(|t| t.id == "luch-1").unwrap();
        assert_eq!(living.ways, ["luch", "cast"]);
        assert_eq!(living.modes, Some(vec!["mirror".to_string()]));
        let items = targets("media", "dlna:2", &tvs, &[]);
        assert_eq!(items.len(), 1);
        assert!(
            items[0].enabled,
            "Cast takes it though the receiver does not"
        );
        let items = targets("audio", "luch-1", &tvs, &[]);
        assert_eq!(items[0].label, "Bedroom TV — cannot play this sound");
        assert_eq!(
            to_json(&items)[0],
            json!({"id": "dlna:2", "label": "Bedroom TV — cannot play this sound", "enabled": false,
                "reason": "cannot play this sound"})
        );
    }
}
