//! TVs and speakers as this computer's sound outputs (docs/speakers.md). With `Speakers` on, every receiver that
//! plays this computer's sound alone (a Luch receiver, Google Cast, AirPlay, DLNA: `tv::RANKING`'s "audio") is a
//! null sink of the sound server, named after it: picked in the desktop's sound settings or for one program, its
//! sound goes to that receiver. A program playing into the sink starts a show of sound only (`Mirror(id, "audio")`)
//! that records that sink's monitor and nothing else; once nothing has played into it for `IDLE_STOP` the show is
//! stopped. The volume of the sink moves the receiver's by steps, as the keys do in a show (volume.rs).
//!
//! Miracast is left out: its sink takes a picture always, and a TV switches to its Miracast input to show it, so it
//! would be no speaker.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};

use serde_json::{json, Value};
use zbus::Connection;

/// Every sink of ours starts with this: what a leftover after a crash is known by.
pub const PREFIX: &str = "luch_spk_";
/// How often the receivers and the sinks are looked at.
const TICK: Duration = Duration::from_millis(700);
/// A receiver not heard for this long loses its sink: a TV whose mDNS answer was missed once keeps it.
pub const GONE_AFTER: Duration = Duration::from_secs(90);
/// The show is stopped once nothing has played into the sink for this long: a pause between songs keeps it.
pub const IDLE_STOP: Duration = Duration::from_secs(15);
/// After a show that would not start, or that the receiver ended, none is tried again before the program stops
/// playing and starts again, or this much later.
pub const RETRY_AFTER: Duration = Duration::from_secs(30);
/// Where the sink's level starts: room for the keys both ways, the sound recorded before it anyway.
const START_LEVEL: &str = "50%";

static ON: AtomicBool = AtomicBool::new(false);

/// Whether receivers are sound outputs here (`Speakers`), off by default: a sink for every TV around is the person's
/// choice.
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Saved in ~/.config/luch/speakers; the sinks follow within a tick.
pub fn set_on(on: bool) {
    ON.store(on, Ordering::Relaxed);
    crate::attention::get().speakers(on);
    if let Ok(d) = crate::config_dir() {
        let _ = std::fs::write(d.join("speakers"), if on { "1" } else { "0" });
    }
}

pub fn restore() {
    let on = crate::config_dir()
        .ok()
        .and_then(|d| std::fs::read_to_string(d.join("speakers")).ok())
        .is_some_and(|s| s.trim() == "1");
    ON.store(on, Ordering::Relaxed);
    crate::attention::get().speakers(on);
}

// ---------- which sink a show records ----------

/// Every id a speaker's show may be started or run under (the row's and each of its ways'), and the sink it records.
static CLAIMS: Mutex<Vec<(Vec<String>, &'static str)>> = Mutex::new(Vec::new());

/// The sink names, each kept once for the life of luchd (a few, one per receiver ever seen): `SoundIn` is `Copy`.
fn interned(name: &str) -> &'static str {
    static NAMES: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut n = NAMES.lock().unwrap();
    let set = n.get_or_insert_with(HashSet::new);
    if let Some(s) = set.get(name) {
        return s;
    }
    let s: &'static str = Box::leak(name.to_string().into_boxed_str());
    set.insert(s);
    s
}

/// The sink a show to `id` records, when it is a speaker's: then its sound is that sink's monitor, and the default
/// output is left alone (no `MuteSession`).
pub fn capture_sink(id: &str) -> Option<&'static str> {
    CLAIMS
        .lock()
        .unwrap()
        .iter()
        .find(|(ids, _)| ids.iter().any(|i| i == id))
        .map(|(_, s)| *s)
}

/// Whether a show to `id` is a speaker's (the volume keys of a screen's show leave it alone).
pub fn claimed(id: &str) -> bool {
    capture_sink(id).is_some()
}

fn claim(ids: &[String], sink: &str) {
    let mut c = CLAIMS.lock().unwrap();
    c.retain(|(i, _)| !i.iter().any(|x| ids.contains(x)));
    c.push((ids.to_vec(), interned(sink)));
}

fn release(sink: &str) {
    CLAIMS.lock().unwrap().retain(|(_, s)| *s != sink);
}

/// What records a sink's sound: its monitor, as `mirror::sound_capture` records the default one.
pub fn capture_of(sink: &str, pipewire: bool, period_ms: u32) -> String {
    if pipewire {
        format!(
            "pipewiresrc target-object={sink} min-buffers=4 do-timestamp=false \
             stream-properties=\"props,media.type=Audio,media.category=Capture,stream.capture.sink=true,\
             node.latency=256/48000,node.name=luchd-capture\" \
             ! audio/x-raw,rate=48000,channels=2"
        )
    } else {
        format!(
            "pulsesrc device={sink}.monitor buffer-time=40000 latency-time={}",
            period_ms * 1000
        )
    }
}

// ---------- the sinks ----------

/// A receiver that plays sound alone, as `Devices` lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Want {
    /// The row's id: what the show is started with.
    pub row: String,
    /// The row's and every way's id: a sink stays the same while the TV gains or loses a way.
    pub ids: Vec<String>,
    pub name: String,
    /// A TV (it has a screen) or a speaker: the sink's form factor.
    pub screen: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Show {
    /// Nothing plays into the sink, or nothing is sent.
    Idle,
    /// `Mirror` was called and has not answered yet.
    Starting,
    /// Ours runs; `quiet` is when nothing last started to play into the sink.
    Ours { quiet: Option<Instant> },
    /// Another show (a screen's, one asked by hand) runs to the receiver: the sink does not fight it.
    Other,
    /// It would not start, or the receiver ended it: none again until the program stops and plays again, or later.
    Resting { since: Instant, quiet_seen: bool },
}

#[derive(Debug)]
pub struct Sink {
    /// The node's name: `PREFIX` and a short hash of the first id it was made for.
    pub name: String,
    pub want: Want,
    /// The pactl module that made it.
    pub module: Option<String>,
    pub missing: Option<Instant>,
    pub show: Show,
    /// The sink's level and mute last seen while ours ran: the keys move the receiver by steps from there.
    pub level: Option<(u8, bool)>,
}

/// The node name for a receiver: stable across restarts, made of letters pactl and PipeWire take as they are.
pub fn sink_name(id: &str) -> String {
    // FNV-1a: the same in every build, unlike std's hasher.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in id.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    let kind: String = id
        .split(':')
        .next()
        .filter(|k| k.len() < id.len())
        .unwrap_or("luch")
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .collect::<String>()
        .to_ascii_lowercase();
    format!(
        "{PREFIX}{}_{:08x}",
        if kind.is_empty() { "luch" } else { &kind },
        h as u32
    )
}

/// A name inside pactl's `sink_properties='device.description="…"'`: no quote or backslash to end it early, no
/// control character.
pub fn description(name: &str) -> String {
    let d: String = name
        .chars()
        .filter(|c| !matches!(c, '\'' | '"' | '\\') && !c.is_control())
        .collect::<String>()
        .trim()
        .to_string();
    if d.is_empty() {
        "Luch".into()
    } else {
        d
    }
}

/// The arguments of `pactl load-module` for a receiver's sink: as luchd's own `luch_cast` (48 kHz stereo 16-bit,
/// its monitor before its volume, never suspended), with the receiver's name and a network icon.
pub fn load_args(name: &str, want: &Want) -> Vec<String> {
    vec![
        "load-module".into(),
        "module-null-sink".into(),
        format!("sink_name={name}"),
        "rate=48000".into(),
        "channels=2".into(),
        "format=s16le".into(),
        format!(
            "sink_properties='device.description=\"{}\" device.icon_name=network-wireless \
             device.form_factor={} device.bus=network luch.receiver=1 monitor.channel-volumes=false \
             node.pause-on-idle=false session.suspend-timeout-seconds=0'",
            description(&want.name),
            if want.screen { "tv" } else { "speaker" }
        ),
    ]
}

#[derive(Debug, PartialEq)]
pub enum Change {
    Load {
        name: String,
    },
    Unload {
        name: String,
        module: Option<String>,
    },
}

/// Brings the sinks in line with the receivers found: a new one gets its sink at once, one not heard for
/// `GONE_AFTER` loses it (unless its show runs), one that comes back within that keeps the same. A TV that gains or
/// loses a way (its Luch app found beside its Cast) keeps its sink: matched by any id they share.
pub fn reconcile(sinks: &mut Vec<Sink>, wants: &[Want], now: Instant) -> Vec<Change> {
    let mut out = Vec::new();
    let mut seen = vec![false; sinks.len()];
    for w in wants {
        match sinks
            .iter()
            .position(|s| s.want.ids.iter().any(|i| w.ids.contains(i)))
        {
            Some(i) => {
                seen[i] = true;
                let s = &mut sinks[i];
                s.missing = None;
                // The name as it shows now (the description stays as it was made: the sink is not made again).
                s.want = Want {
                    name: s.want.name.clone(),
                    ..w.clone()
                };
            }
            None => {
                let name = sink_name(&w.ids[0]);
                out.push(Change::Load { name: name.clone() });
                sinks.push(Sink {
                    name,
                    want: w.clone(),
                    module: None,
                    missing: None,
                    show: Show::Idle,
                    level: None,
                });
                seen.push(true);
            }
        }
    }
    let mut i = 0;
    while i < sinks.len() {
        let s = &mut sinks[i];
        if !seen[i] {
            let since = *s.missing.get_or_insert(now);
            let busy = matches!(s.show, Show::Ours { .. } | Show::Starting);
            if now.duration_since(since) >= GONE_AFTER && !busy {
                out.push(Change::Unload {
                    name: s.name.clone(),
                    module: s.module.clone(),
                });
                sinks.remove(i);
                seen.remove(i);
                continue;
            }
        }
        i += 1;
    }
    out
}

#[derive(Debug, PartialEq)]
pub enum Step {
    Start,
    Stop,
}

/// What the sink's show does now: `playing` a program plays into it (not paused), `running` a show to the receiver
/// runs (ours or another's), `ours_running` that show is the one this sink started.
pub fn step(show: &mut Show, playing: bool, running: bool, now: Instant) -> Option<Step> {
    match show.clone() {
        Show::Idle | Show::Other => {
            if running {
                *show = Show::Other;
                None
            } else if playing {
                *show = Show::Starting;
                Some(Step::Start)
            } else {
                *show = Show::Idle;
                None
            }
        }
        Show::Starting => None,
        Show::Ours { quiet } => {
            if !running {
                // The receiver ended it (stopped on the TV, another phone took it): not started again under it.
                *show = Show::Resting {
                    since: now,
                    quiet_seen: !playing,
                };
                return None;
            }
            match (playing, quiet) {
                (true, _) => {
                    *show = Show::Ours { quiet: None };
                    None
                }
                (false, None) => {
                    *show = Show::Ours { quiet: Some(now) };
                    None
                }
                (false, Some(q)) if now.duration_since(q) >= IDLE_STOP => {
                    *show = Show::Idle;
                    Some(Step::Stop)
                }
                (false, Some(_)) => None,
            }
        }
        Show::Resting { since, quiet_seen } => {
            let quiet_seen = quiet_seen || !playing;
            if running {
                *show = Show::Other;
            } else if playing && (quiet_seen || now.duration_since(since) >= RETRY_AFTER) {
                *show = Show::Starting;
                return Some(Step::Start);
            } else {
                *show = Show::Resting { since, quiet_seen };
            }
            None
        }
    }
}

/// The sinks with a program playing into them now, by index: `pactl list sink-inputs`' streams that are not paused
/// (`Corked: no`).
pub fn playing_sinks(sink_inputs: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    let (mut sink, mut corked) = (None::<String>, false);
    let mut flush = |sink: &mut Option<String>, corked: bool| {
        if let Some(s) = sink.take() {
            if !corked {
                out.insert(s);
            }
        }
    };
    for l in sink_inputs.lines() {
        let t = l.trim();
        if t.starts_with("Sink Input #") {
            flush(&mut sink, corked);
            corked = false;
        } else if let Some(s) = t.strip_prefix("Sink: ") {
            sink = Some(s.trim().to_string());
        } else if let Some(c) = t.strip_prefix("Corked: ") {
            corked = c.trim() == "yes";
        }
    }
    flush(&mut sink, corked);
    out
}

/// `pactl list short sinks`: name → index.
pub fn sink_indexes(short: &str) -> HashMap<String, String> {
    short
        .lines()
        .filter_map(|l| {
            let mut c = l.split('\t');
            let idx = c.next()?.trim().to_string();
            Some((c.next()?.trim().to_string(), idx))
        })
        .collect()
}

/// The modules of our sinks a luchd before this one left (`pactl list short modules`): unloaded at the start.
pub fn leftovers(short_modules: &str) -> Vec<String> {
    short_modules
        .lines()
        .filter(|l| l.contains("module-null-sink") && l.contains(&format!("sink_name={PREFIX}")))
        .filter_map(|l| l.split('\t').next().map(|s| s.trim().to_string()))
        .collect()
}

/// The words for `SetVolume` a move of the sink means, by steps (volume::change).
pub fn volume_word(before: (u8, bool), now: (u8, bool)) -> Option<&'static str> {
    let m = crate::volume::change(before, now)?;
    Some(match (m["muted"].as_bool(), m["step"].as_i64()) {
        (Some(true), _) => "mute",
        (Some(false), _) => "unmute",
        (_, Some(s)) if s > 0 => "+",
        _ => "-",
    })
}

/// The rows of `Devices` that play sound alone, with every id of theirs.
pub fn wants(groups: &[crate::tv::Group], luch_without_sound: &HashSet<String>) -> Vec<Want> {
    groups
        .iter()
        .filter_map(|g| {
            let w = crate::tv::best_for(g, "audio")?;
            // A browser tab comes and goes; a Luch receiver too old for sound alone would only fail.
            if w.kind == crate::tv::Kind::Luch
                && (w.id.starts_with("web-") || luch_without_sound.contains(&w.id))
            {
                return None;
            }
            let row = &g.ways[0];
            Some(Want {
                row: row.id.clone(),
                ids: g.ways.iter().map(|w| w.id.clone()).collect(),
                name: row.name.clone(),
                screen: g.ways.iter().any(|w| w.screen),
            })
        })
        .collect()
}

/// `SpeakerSinks`' rows.
pub fn rows(sinks: &[Sink], playing: &HashSet<String>, idx: &HashMap<String, String>) -> Value {
    Value::Array(
        sinks
            .iter()
            .map(|s| {
                json!({
                    "id": s.want.row,
                    "name": s.want.name,
                    "sink": s.name,
                    "made": s.module.is_some(),
                    "playing": idx.get(&s.name).is_some_and(|i| playing.contains(i)),
                    "show": match s.show {
                        Show::Idle => "idle",
                        Show::Starting => "starting",
                        Show::Ours { .. } => "playing",
                        Show::Other => "other",
                        Show::Resting { .. } => "resting",
                    },
                })
            })
            .collect(),
    )
}

// ---------- running it ----------

fn pactl(args: &[&str]) -> Option<String> {
    let o = std::process::Command::new("pactl")
        .env("LC_ALL", "C")
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// The sinks as the loop keeps them, for `SpeakerSinks`.
static SHOWN: Mutex<Value> = Mutex::new(Value::Null);

pub fn listed() -> Value {
    match &*SHOWN.lock().unwrap() {
        Value::Null => json!([]),
        v => v.clone(),
    }
}

fn load(s: &mut Sink) {
    let args = load_args(&s.name, &s.want);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    s.module = pactl(&args);
    match &s.module {
        Some(_) => {
            let _ = pactl(&["set-sink-volume", &s.name, START_LEVEL]);
            eprintln!(
                "[luchd] speakers: {} is a sound output ({})",
                s.want.name, s.name
            );
        }
        None => eprintln!(
            "[luchd] speakers: the sound server made no sink for {}",
            s.want.name
        ),
    }
}

fn unload(name: &str, module: Option<&str>) {
    if let Some(m) = module {
        let _ = pactl(&["unload-module", m]);
    }
    release(name);
}

fn level_of(name: &str) -> Option<(u8, bool)> {
    let level = crate::volume::parse_percent(&pactl(&["get-sink-volume", name])?)?;
    let muted = pactl(&["get-sink-mute", name])?.contains("yes");
    Some((level, muted))
}

/// Started once from main: follows the receivers and the sinks for as long as luchd runs.
pub fn start(conn: Connection) {
    restore();
    tokio::spawn(run(conn));
}

struct Seen {
    playing: HashSet<String>,
    idx: HashMap<String, String>,
}

fn look() -> Seen {
    let idx = sink_indexes(&pactl(&["list", "short", "sinks"]).unwrap_or_default());
    let playing = playing_sinks(&pactl(&["list", "sink-inputs"]).unwrap_or_default());
    Seen { playing, idx }
}

async fn run(conn: Connection) {
    let _ = tokio::task::spawn_blocking(|| {
        for m in leftovers(&pactl(&["list", "short", "modules"]).unwrap_or_default()) {
            let _ = pactl(&["unload-module", &m]);
        }
    })
    .await;
    let mut sinks: Vec<Sink> = Vec::new();
    // What each started show answered: the sink's name and whether it runs.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(String, Result<(), String>)>();
    loop {
        tokio::time::sleep(TICK).await;
        let Ok(luch) = conn
            .object_server()
            .interface::<_, crate::Luch>(luch_proto::DBUS_PATH)
            .await
        else {
            continue;
        };
        let luch = luch.get().await;
        while let Ok((name, r)) = rx.try_recv() {
            if let Some(s) = sinks.iter_mut().find(|s| s.name == name) {
                match r {
                    Ok(()) => {
                        s.show = Show::Ours { quiet: None };
                        s.level = None;
                    }
                    Err(e) => {
                        eprintln!("[luchd] speakers: {} does not play: {e}", s.want.name);
                        release(&s.name);
                        s.show = Show::Resting {
                            since: Instant::now(),
                            quiet_seen: false,
                        };
                    }
                }
            }
        }
        if !on() {
            for mut s in sinks.drain(..) {
                if matches!(s.show, Show::Ours { .. }) {
                    let _ = luch.stop_mirror(s.want.row.clone()).await;
                }
                let module = s.module.take();
                let _ =
                    tokio::task::spawn_blocking(move || unload(&s.name, module.as_deref())).await;
            }
            *SHOWN.lock().unwrap() = json!([]);
            continue;
        }
        let groups = luch.groups().await;
        let old_luch: HashSet<String> = {
            let st = luch.st.lock().await;
            st.welcomes
                .iter()
                .filter(|(_, w)| {
                    w["modes"].is_array()
                        && !w["modes"].as_array().unwrap().iter().any(|m| m == "audio")
                })
                .map(|(id, _)| id.clone())
                .collect()
        };
        let now = Instant::now();
        for c in reconcile(&mut sinks, &wants(&groups, &old_luch), now) {
            match c {
                Change::Load { name } => {
                    if let Some(i) = sinks.iter().position(|s| s.name == name) {
                        let mut s = sinks.remove(i);
                        s = tokio::task::spawn_blocking(move || {
                            load(&mut s);
                            s
                        })
                        .await
                        .expect("pactl");
                        sinks.insert(i, s);
                    }
                }
                Change::Unload { name, module } => {
                    eprintln!("[luchd] speakers: {name} gone with its receiver");
                    let _ =
                        tokio::task::spawn_blocking(move || unload(&name, module.as_deref())).await;
                }
            }
        }
        let seen = tokio::task::spawn_blocking(look).await.expect("pactl");
        for s in sinks.iter_mut().filter(|s| s.module.is_some()) {
            let playing = seen
                .idx
                .get(&s.name)
                .is_some_and(|i| seen.playing.contains(i));
            let key = luch.mirror_key(s.want.row.clone()).await;
            let running = luch.st.lock().await.mirrors.contains_key(&key);
            match step(&mut s.show, playing, running, now) {
                Some(Step::Start) => {
                    eprintln!(
                        "[luchd] speakers: sound into {}: playing it there",
                        s.want.name
                    );
                    claim(&s.want.ids, &s.name);
                    let (conn, tx, name, row) =
                        (conn.clone(), tx.clone(), s.name.clone(), s.want.row.clone());
                    tokio::spawn(async move {
                        let Ok(l) = conn
                            .object_server()
                            .interface::<_, crate::Luch>(luch_proto::DBUS_PATH)
                            .await
                        else {
                            return;
                        };
                        let r = l.get().await.mirror(row, "audio".into(), &conn).await;
                        let _ = tx.send((name, r.map_err(|e| e.to_string())));
                    });
                }
                Some(Step::Stop) => {
                    eprintln!(
                        "[luchd] speakers: {} quiet for a while: its show stopped",
                        s.want.name
                    );
                    if let Err(e) = luch.stop_mirror(s.want.row.clone()).await {
                        eprintln!("[luchd] speakers: {}: {e}", s.want.name);
                    }
                    release(&s.name);
                    s.level = None;
                }
                None => {}
            }
            if !matches!(s.show, Show::Ours { .. }) {
                if !matches!(s.show, Show::Starting) {
                    release(&s.name);
                }
                continue;
            }
            let name = s.name.clone();
            let now_level = tokio::task::spawn_blocking(move || level_of(&name))
                .await
                .ok()
                .flatten();
            if let (Some(before), Some(after)) = (s.level, now_level) {
                if let Some(word) = volume_word(before, after) {
                    if let Err(e) = luch
                        .set_volume(s.want.row.clone(), word.into(), &conn)
                        .await
                    {
                        eprintln!("[luchd] speakers: {} takes no volume: {e}", s.want.name);
                    }
                }
            }
            s.level = now_level;
        }
        *SHOWN.lock().unwrap() = rows(&sinks, &seen.playing, &seen.idx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn want(row: &str, ids: &[&str], name: &str) -> Want {
        Want {
            row: row.into(),
            ids: ids.iter().map(|s| s.to_string()).collect(),
            name: name.into(),
            screen: true,
        }
    }

    #[test]
    fn a_sink_name_is_stable_and_plain() {
        let a = sink_name("cast:3f2a9c0b5e");
        assert_eq!(a, sink_name("cast:3f2a9c0b5e"));
        assert!(a.starts_with("luch_spk_cast_"), "{a}");
        assert_ne!(a, sink_name("cast:3f2a9c0b5f"));
        assert!(sink_name("airplay:AA:BB:CC").starts_with("luch_spk_airplay_"));
        // A Luch receiver's UUID has no kind.
        let l = sink_name("8f1e2d3c-1111-2222-3333-444455556666");
        assert!(l.starts_with("luch_spk_luch_"), "{l}");
        for n in [a, l, sink_name("dlna:uuid:x y/z")] {
            assert!(
                n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
                "{n}"
            );
        }
    }

    #[test]
    fn a_name_cannot_end_the_quotes() {
        assert_eq!(description("Living Room TV"), "Living Room TV");
        assert_eq!(description("Bob's \"TV\"\\\n"), "Bobs TV");
        assert_eq!(description("  "), "Luch");
        let args = load_args("luch_spk_x", &want("a", &["a"], "Kid's room"));
        assert!(
            args[6].contains("device.description=\"Kids room\""),
            "{}",
            args[6]
        );
        assert!(args[6].contains("monitor.channel-volumes=false"));
        assert!(args[6].contains("device.form_factor=tv"));
        let mut s = want("a", &["a"], "Speaker");
        s.screen = false;
        assert!(load_args("n", &s)[6].contains("device.form_factor=speaker"));
    }

    #[test]
    fn sinks_come_with_receivers_and_go_late() {
        let t0 = Instant::now();
        let mut sinks = Vec::new();
        let w = [
            want("cast:1", &["cast:1"], "TV"),
            want("airplay:2", &["airplay:2"], "Box"),
        ];
        let c = reconcile(&mut sinks, &w, t0);
        assert_eq!(c.len(), 2);
        assert!(matches!(&c[0], Change::Load { name } if name == &sink_name("cast:1")));
        // The same again: nothing.
        assert!(reconcile(&mut sinks, &w, t0 + Duration::from_secs(1)).is_empty());
        // The Box missed for a while: kept.
        let only_tv = [w[0].clone()];
        assert!(reconcile(&mut sinks, &only_tv, t0 + Duration::from_secs(2)).is_empty());
        assert!(reconcile(&mut sinks, &only_tv, t0 + Duration::from_secs(60)).is_empty());
        // Back before GONE_AFTER: still the same sink, and its clock starts over.
        assert!(reconcile(&mut sinks, &w, t0 + Duration::from_secs(70)).is_empty());
        assert!(reconcile(&mut sinks, &only_tv, t0 + Duration::from_secs(80)).is_empty());
        let c = reconcile(
            &mut sinks,
            &only_tv,
            t0 + Duration::from_secs(80) + GONE_AFTER,
        );
        assert_eq!(
            c,
            vec![Change::Unload {
                name: sink_name("airplay:2"),
                module: None
            }]
        );
        assert_eq!(sinks.len(), 1);
    }

    #[test]
    fn a_tv_that_gains_a_way_keeps_its_sink() {
        let t0 = Instant::now();
        let mut sinks = Vec::new();
        reconcile(&mut sinks, &[want("cast:1", &["cast:1"], "TV")], t0);
        // Its Luch app found: the row is the Luch receiver's now, the Cast way beside it.
        let c = reconcile(
            &mut sinks,
            &[want("uuid-9", &["uuid-9", "cast:1"], "TV")],
            t0,
        );
        assert!(c.is_empty(), "{c:?}");
        assert_eq!(sinks[0].name, sink_name("cast:1"));
        assert_eq!(sinks[0].want.row, "uuid-9");
    }

    #[test]
    fn a_playing_sink_outlives_its_receiver_going_quiet_on_the_network() {
        let t0 = Instant::now();
        let mut sinks = Vec::new();
        reconcile(&mut sinks, &[want("cast:1", &["cast:1"], "TV")], t0);
        sinks[0].show = Show::Ours { quiet: None };
        assert!(reconcile(&mut sinks, &[], t0 + GONE_AFTER * 2).is_empty());
    }

    #[test]
    fn a_show_starts_with_the_sound_and_stops_after_the_quiet() {
        let t0 = Instant::now();
        let mut s = Show::Idle;
        assert_eq!(step(&mut s, false, false, t0), None);
        assert_eq!(step(&mut s, true, false, t0), Some(Step::Start));
        assert_eq!(s, Show::Starting);
        // Mirror answered.
        s = Show::Ours { quiet: None };
        assert_eq!(step(&mut s, true, true, t0), None);
        // A pause between songs.
        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(step(&mut s, false, true, t1), None);
        assert_eq!(step(&mut s, false, true, t1 + IDLE_STOP / 2), None);
        assert_eq!(step(&mut s, true, true, t1 + IDLE_STOP / 2), None);
        assert_eq!(s, Show::Ours { quiet: None });
        // Then quiet for good.
        let t2 = t1 + IDLE_STOP;
        assert_eq!(step(&mut s, false, true, t2), None);
        assert_eq!(step(&mut s, false, true, t2 + IDLE_STOP), Some(Step::Stop));
        assert_eq!(s, Show::Idle);
    }

    #[test]
    fn another_show_is_not_fought() {
        let t0 = Instant::now();
        let mut s = Show::Idle;
        assert_eq!(step(&mut s, true, true, t0), None);
        assert_eq!(s, Show::Other);
        // It ended: the sound that still plays goes there now.
        assert_eq!(step(&mut s, true, false, t0), Some(Step::Start));
    }

    #[test]
    fn a_show_the_receiver_ended_waits_for_the_program() {
        let t0 = Instant::now();
        let mut s = Show::Ours { quiet: None };
        // Stopped on the TV while the music plays on: not started again under the person.
        assert_eq!(step(&mut s, true, false, t0), None);
        assert!(matches!(s, Show::Resting { .. }));
        assert_eq!(step(&mut s, true, false, t0 + Duration::from_secs(5)), None);
        // The program paused and played again: the person wants it there.
        assert_eq!(
            step(&mut s, false, false, t0 + Duration::from_secs(6)),
            None
        );
        assert_eq!(
            step(&mut s, true, false, t0 + Duration::from_secs(7)),
            Some(Step::Start)
        );
        // Or the music never stopped: tried again only after RETRY_AFTER.
        let mut s = Show::Resting {
            since: t0,
            quiet_seen: false,
        };
        assert_eq!(step(&mut s, true, false, t0 + RETRY_AFTER / 2), None);
        assert_eq!(
            step(&mut s, true, false, t0 + RETRY_AFTER),
            Some(Step::Start)
        );
    }

    #[test]
    fn paused_streams_do_not_play() {
        let out = "Sink Input #115\n\tDriver: PipeWire\n\tOwner Module: n/a\n\tClient: 77\n\tSink: 1145\n\tCorked: no\n\
                   \tProperties:\n\t\tapplication.name = \"Convey\"\n\n\
                   Sink Input #116\n\tSink: 48283\n\tCorked: yes\n\n\
                   Sink Input #117\n\tSink: 48290\n\tCorked: no\n";
        let p = playing_sinks(out);
        assert!(p.contains("1145") && p.contains("48290"));
        assert!(!p.contains("48283"));
        assert!(playing_sinks("").is_empty());
    }

    #[test]
    fn indexes_and_leftovers() {
        let short = "48283\tluch_spk_cast_1a2b3c4d\tPipeWire\ts16le 2ch 48000Hz\tIDLE\n1145\talsa_output.x\tPipeWire\tfloat32le 2ch 48000Hz\tRUNNING";
        let i = sink_indexes(short);
        assert_eq!(i["luch_spk_cast_1a2b3c4d"], "48283");
        let modules =
            "536870917\tmodule-null-sink\tsink_name=luch_spk_cast_1a2b3c4d sink_properties='x'\n\
                       536870918\tmodule-null-sink\tsink_name=luch_cast rate=48000\n\
                       12\tmodule-loopback\tsource=luch_spk_cast_1a2b3c4d.monitor";
        assert_eq!(leftovers(modules), vec!["536870917".to_string()]);
    }

    #[test]
    fn the_capture_records_that_sink_only() {
        let c = capture_of("luch_spk_cast_1", false, 5);
        assert!(
            c.starts_with("pulsesrc device=luch_spk_cast_1.monitor "),
            "{c}"
        );
        assert!(!c.contains("DEFAULT"));
        assert!(c.contains("latency-time=5000"));
        let p = capture_of("luch_spk_cast_1", true, 5);
        assert!(
            p.contains("target-object=luch_spk_cast_1 ") && p.contains("stream.capture.sink=true")
        );
    }

    #[test]
    fn claims_say_which_sink_a_show_records() {
        let ids = vec!["row-x1".to_string(), "airplay:x1".to_string()];
        claim(&ids, "luch_spk_test_a");
        assert_eq!(capture_sink("airplay:x1"), Some("luch_spk_test_a"));
        assert_eq!(capture_sink("row-x1"), Some("luch_spk_test_a"));
        assert!(capture_sink("cast:other").is_none());
        // Claimed again by another sink (the TV's ways changed hands): the older claim goes.
        claim(&["airplay:x1".to_string()], "luch_spk_test_b");
        assert_eq!(capture_sink("airplay:x1"), Some("luch_spk_test_b"));
        assert!(capture_sink("row-x1").is_none());
        release("luch_spk_test_b");
        release("luch_spk_test_a");
        assert!(!claimed("airplay:x1"));
    }

    #[test]
    fn the_sinks_volume_moves_the_receiver_by_steps() {
        assert_eq!(volume_word((50, false), (55, false)), Some("+"));
        assert_eq!(volume_word((50, false), (45, false)), Some("-"));
        assert_eq!(volume_word((50, false), (50, true)), Some("mute"));
        assert_eq!(volume_word((50, true), (50, false)), Some("unmute"));
        assert_eq!(volume_word((50, false), (50, false)), None);
    }
}
