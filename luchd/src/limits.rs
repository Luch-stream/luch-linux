//! What a receiver says works worse on its Android (`sdk`, `limits` in its welcome; luch-android PROTOCOL.md,
//! section 5), the audio mode that follows from it, and the reasons a receiver gives when it ends a session.

use serde_json::{json, Value};

pub const AUDIO_MODES: [&str; 4] = ["auto", "on", "off", "sync"];

/// A person's choice of the sound's format: "auto" (the receiver's own order, best first), "opus" (small, the network
/// barely notices it) or "pcm" (raw, no encoder or decoder in the way, about 1.5 Mbit/s). Per receiver also
/// "default": what is chosen for every receiver.
pub const AUDIO_FORMATS: [&str; 3] = ["auto", "opus", "pcm"];

fn has(welcome: &Value, limit: &str) -> bool {
    welcome["limits"]["limits"]
        .as_array()
        .is_some_and(|l| l.iter().any(|x| x.as_str() == Some(limit)))
}

/// How far the receiver's sound trails its picture, in ms (about 20 on Android 7+), if it says.
pub fn audio_latency_ms(welcome: &Value) -> Option<u64> {
    welcome["limits"]["audio_latency_ms"].as_u64()
}

/// "Android 5.1" from the API level, for people.
pub fn android(sdk: u64) -> String {
    let v = match sdk {
        21 => "5.0",
        22 => "5.1",
        23 => "6.0",
        24 => "7.0",
        25 => "7.1",
        26 => "8.0",
        27 => "8.1",
        28 => "9",
        29 => "10",
        30 => "11",
        31 => "12",
        32 => "12L",
        33 => "13",
        34 => "14",
        35 => "15",
        36 => "16",
        _ => return format!("API {sdk}"),
    };
    format!("Android {v}")
}

/// One line per limit, in plain words; unknown limits as they are.
pub fn describe(welcome: &Value) -> Vec<String> {
    let lag = audio_latency_ms(welcome).unwrap_or(0);
    welcome["limits"]["limits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|l| match l {
            "audio_lag" => format!(
                "sound trails the picture by about {lag} ms (Android 5 and 6 cannot shorten it): \
                 `luchctl audio <r> sync` holds the picture back to match, `off` leaves the sound out"
            ),
            "decoder_low_latency" => "no low-latency decoder mode (Android 11+)".into(),
            "game_mode" => "the display is not asked for its game mode (Android 11+)".into(),
            "wifi_low_latency" => "no low-latency Wi-Fi mode (Android 10+)".into(),
            "hdr_info" => "HDR support unknown (Android 7+)".into(),
            "display_modes" => "only the current display mode is known (Android 6+)".into(),
            other => other.to_string(),
        })
        .collect()
}

/// The sound formats luchd sends: Opus, or raw 16-bit PCM for a receiver without an Opus decoder (the iOS app).
pub const OPUS: &str = "audio/opus";
pub const PCM: &str = "audio/pcm";

/// The sound formats a receiver plays, best first, of those luchd sends: its welcome's `hw.audio` (PROTOCOL.md 5).
/// A receiver older than that list plays Opus, as every receiver then did.
pub fn plays(welcome: &Value) -> Vec<&'static str> {
    match welcome["hw"]["audio"].as_array() {
        Some(list) => list
            .iter()
            .filter_map(|c| match c.as_str()? {
                OPUS => Some(OPUS),
                PCM => Some(PCM),
                _ => None,
            })
            .collect(),
        None => vec![OPUS],
    }
}

/// `plays` with the format a person chose (AUDIO_FORMATS) first, when the receiver plays it; else as the receiver
/// orders it (a choice it cannot play falls back to its best, see `unplayed`).
pub fn prefer(mut plays: Vec<&'static str>, choice: &str) -> Vec<&'static str> {
    if let Some(i) = plays.iter().position(|c| Some(*c) == format_of(choice)) {
        let c = plays.remove(i);
        plays.insert(0, c);
    }
    plays
}

/// The MIME type of a choice: "opus" and "pcm"; None for "auto" and anything else.
pub fn format_of(choice: &str) -> Option<&'static str> {
    match choice {
        "opus" => Some(OPUS),
        "pcm" => Some(PCM),
        _ => None,
    }
}

/// The chosen format when the receiver does not play it (said in the log), None when it does or nothing was chosen.
pub fn unplayed(plays: &[&'static str], choice: &str) -> Option<&'static str> {
    format_of(choice).filter(|f| !plays.contains(f))
}

/// The one format a session's sound goes in, for receivers that play `lists` (the first one's order decides): the
/// first that every one of them plays, else the first one's best (the others then go without sound). None when
/// nobody plays anything luchd sends.
pub fn agree(lists: &[&[&'static str]]) -> Option<&'static str> {
    let first = lists.first()?;
    first
        .iter()
        .find(|c| lists.iter().all(|l| l.contains(c)))
        .or(first.first())
        .copied()
}

/// Whether a receiver reads redundant copies of sound frames in its packets: `hw.audio_red` in its welcome
/// (PROTOCOL.md 4, audio).
pub fn reads_red(welcome: &Value) -> bool {
    welcome["hw"]["audio_red"].as_bool() == Some(true)
}

/// Whether the session's sound carries copies of earlier frames: Opus to receivers that all read them, as the format
/// is one all play (`agree`). Raw PCM never does: a 960-byte frame leaves no room for a copy in the datagram.
pub fn agree_red(sound: &str, reads: &[bool]) -> bool {
    sound == OPUS && !reads.is_empty() && reads.iter().all(|&r| r)
}

/// One who hears a group's sound, as far as its format goes.
#[derive(Clone, Copy, Debug)]
pub enum Ear<'a> {
    /// A Luch receiver: the formats it plays (`plays`, best first) and whether it reads copies (`reads_red`).
    Luch {
        plays: &'a [&'static str],
        red: bool,
    },
    /// An AirPlay device: it takes the sound off the group's tee before it is encoded (airplay/group.rs), so it has
    /// no say in the format nor in the copies.
    AirPlay,
}

/// The sound of a session heard by `ears` (the first one's order decides): its one format (`agree`, Opus when no
/// Luch receiver hears it) and whether its packets carry copies (`agree_red`, over the receivers that play that
/// format; the others go without sound).
pub fn agree_group(ears: &[Ear]) -> (&'static str, bool) {
    let luch = || {
        ears.iter().filter_map(|e| match e {
            Ear::Luch { plays, red } => Some((*plays, *red)),
            Ear::AirPlay => None,
        })
    };
    let lists: Vec<&[&'static str]> = luch().map(|(plays, _)| plays).collect();
    let sound = agree(&lists).unwrap_or(OPUS);
    let reads: Vec<bool> = luch()
        .filter(|(plays, _)| plays.contains(&sound))
        .map(|(_, red)| red)
        .collect();
    (sound, agree_red(sound, &reads))
}

/// The `audio` part of `start` for a mode, in the receiver's best sound format, or None to send the picture only
/// (sound off, or a receiver that plays no format luchd sends). "auto": `sync` where the sound cannot be made short
/// (`audio_lag`), else plain sound.
pub fn start_audio(mode: &str, welcome: &Value, frame_ms: u32) -> Option<Value> {
    let sync = match mode {
        "off" => return None,
        "sync" => true,
        "on" => false,
        _ => has(welcome, "audio_lag"),
    };
    let codec = *plays(welcome).first()?;
    let mut a = json!({"codec": codec, "rate": 48000, "channels": 2, "frame_ms": frame_ms});
    if sync {
        a["sync"] = json!(true);
    }
    Some(a)
}

/// `block` (an `audio` of `start`) in `codec`, for a receiver that plays `plays`; None when it does not play it.
pub fn in_codec(block: Option<Value>, codec: &str, plays: &[&'static str]) -> Option<Value> {
    let mut a = block?;
    if !plays.contains(&codec) {
        return None;
    }
    a["codec"] = json!(codec);
    Some(a)
}

/// The receiver's `screen_not_shown` (PROTOCOL.md 4, "When the screen does not come up"): the show waits on the TV.
/// `lang` as update::lang(); one text with the other senders.
pub fn not_shown_text(lang: &str) -> &'static str {
    match lang {
        "ru" => {
            "ТВ не открыл плеер. Откройте Луч на ТВ: показ откроется сам (ждёт минуту). \
             Чтобы открывалось без этого: на ТВ Луч → Настройки → «Открывать показ самому»."
        }
        "uk" => {
            "ТВ не відкрив плеєр. Відкрийте Luch на ТВ: показ відкриється сам (чекає хвилину). \
             Щоб відкривалося без цього: на ТВ Luch → Налаштування → «Відкривати показ самому»."
        }
        _ => {
            "The TV did not open the player. Open Luch on the TV and the show opens (it waits a minute). \
             To have it open by itself: Luch's settings on the TV, \"Open shows by itself\"."
        }
    }
}

/// The receiver's `stop` with reason `screen_not_shown` (a show or mirroring): nobody opened it in its minute.
pub fn nobody_opened_text(lang: &str) -> &'static str {
    match lang {
        "ru" => "Никто не открыл показ на ТВ",
        "uk" => "Ніхто не відкрив показ на ТВ",
        _ => "Nobody opened the show on the TV",
    }
}

/// The receiver's `stop` with reason `stopped_elsewhere` (PROTOCOL.md 4o): `who`, the hello name of the device that
/// stopped this computer's show, already one plain line; another device when it is empty.
pub fn stopped_elsewhere_text(lang: &str, who: &str) -> String {
    match (lang, who.is_empty()) {
        ("ru", true) => "Показ остановили с другого устройства".into(),
        ("ru", false) => format!("{who} остановил(а) показ"),
        ("uk", true) => "Показ зупинили з іншого пристрою".into(),
        ("uk", false) => format!("{who} зупинив(-ла) показ"),
        (_, true) => "Another device stopped the show".into(),
        (_, false) => format!("{who} stopped the show"),
    }
}

/// What the receiver's `{"t":"stop","by":"receiver","reason":...}` means.
pub fn stop_reason(v: &Value) -> &'static str {
    match v["reason"].as_str() {
        Some("back") => "Back pressed on the receiver",
        Some("screen_closed") => {
            "the picture was closed on the receiver (Home, another app, or its screen went off)"
        }
        Some("screen_not_shown") => nobody_opened_text("en"),
        Some("stopped_elsewhere") => "another device stopped it",
        _ => "stopped by receiver",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn old() -> Value {
        json!({"sdk": 22, "limits": {"audio_latency_ms": 120, "limits": ["audio_lag", "decoder_low_latency", "x_new"]}})
    }

    #[test]
    fn auto_syncs_only_where_sound_lags() {
        assert_eq!(start_audio("auto", &old(), 5).unwrap()["sync"], true);
        let new = json!({"sdk": 34, "limits": {"audio_latency_ms": 20, "limits": []}});
        assert!(start_audio("auto", &new, 5).unwrap().get("sync").is_none());
        // Receivers before limits existed: plain sound, as always.
        assert!(start_audio("auto", &json!({}), 5)
            .unwrap()
            .get("sync")
            .is_none());
    }

    #[test]
    fn the_sound_goes_in_a_format_the_receiver_plays() {
        let ios = json!({"hw": {"audio": ["audio/pcm"]}});
        let both = json!({"hw": {"audio": ["audio/pcm", "audio/opus"]}});
        let recv = json!({"hw": {"audio": ["audio/opus"]}});
        assert_eq!(plays(&ios), [PCM]);
        assert_eq!(
            plays(&json!({"hw": {}})),
            [OPUS],
            "older than the list: Opus"
        );
        assert_eq!(
            plays(&json!({"hw": {"audio": ["audio/aac"]}})),
            Vec::<&str>::new()
        );
        assert_eq!(start_audio("on", &ios, 5).unwrap()["codec"], PCM);
        assert_eq!(start_audio("on", &recv, 5).unwrap()["codec"], OPUS);
        assert!(start_audio("on", &json!({"hw": {"audio": ["audio/aac"]}}), 5).is_none());
        // A group: a format every member plays, in the first one's order; else the first one's best.
        assert_eq!(agree(&[&plays(&both), &plays(&recv)]), Some(OPUS));
        assert_eq!(agree(&[&plays(&both), &plays(&ios)]), Some(PCM));
        assert_eq!(agree(&[&plays(&recv), &plays(&ios)]), Some(OPUS));
        assert_eq!(agree(&[]), None);
        let red = json!({"hw": {"audio": ["audio/opus"], "audio_red": true}});
        assert!(reads_red(&red) && !reads_red(&recv) && !reads_red(&json!({})));
        assert!(agree_red(OPUS, &[true, true]));
        assert!(
            !agree_red(OPUS, &[true, false]),
            "a group agrees, as on the format"
        );
        assert!(!agree_red(PCM, &[true]), "no copy fits beside a PCM frame");
        assert!(!agree_red(OPUS, &[]));
        let a = start_audio("on", &both, 5);
        assert_eq!(
            in_codec(a.clone(), OPUS, &plays(&both)).unwrap()["codec"],
            OPUS
        );
        assert_eq!(in_codec(a, OPUS, &plays(&ios)), None);
    }

    #[test]
    fn a_mixed_group_agrees_on_one_sound_and_its_copies() {
        let red = json!({"hw": {"audio": ["audio/opus"], "audio_red": true}});
        let plain = json!({"hw": {"audio": ["audio/opus"]}});
        let ios = json!({"hw": {"audio": ["audio/pcm"]}});
        let (red_plays, plain_plays, ios_plays) = (plays(&red), plays(&plain), plays(&ios));
        fn luch<'a>(plays: &'a [&'static str], welcome: &Value) -> Ear<'a> {
            Ear::Luch {
                plays,
                red: reads_red(welcome),
            }
        }
        // A Luch receiver with copies, one without, and an AirPlay speaker: Opus for both receivers, no copies (one
        // would not read them); the speaker changes neither, it takes the sound before the encoder.
        let mixed = [
            luch(&red_plays, &red),
            luch(&plain_plays, &plain),
            Ear::AirPlay,
        ];
        assert_eq!(agree_group(&mixed), (OPUS, false));
        assert_eq!(agree_group(&mixed[..2]), (OPUS, false));
        // Without the receiver that reads none, the copies go; the speaker still has no say.
        assert_eq!(
            agree_group(&[luch(&red_plays, &red), Ear::AirPlay]),
            (OPUS, true)
        );
        assert_eq!(
            agree_group(&[Ear::AirPlay, luch(&red_plays, &red)]),
            (OPUS, true)
        );
        // The iOS app leads: PCM, which leaves no room for copies; the receiver with copies plays no PCM and goes
        // without sound, the speaker plays on.
        assert_eq!(
            agree_group(&[luch(&ios_plays, &ios), luch(&red_plays, &red), Ear::AirPlay]),
            (PCM, false)
        );
        // One that plays nothing of the agreed format is not asked about copies: it goes without sound.
        assert_eq!(
            agree_group(&[luch(&red_plays, &red), luch(&ios_plays, &ios)]),
            (OPUS, true)
        );
        // AirPlay devices alone: this computer's own copy is Opus, without copies.
        assert_eq!(agree_group(&[Ear::AirPlay, Ear::AirPlay]), (OPUS, false));
        assert_eq!(agree_group(&[]), (OPUS, false));
    }

    #[test]
    fn a_chosen_format_goes_first_when_the_receiver_plays_it() {
        let both = plays(&json!({"hw": {"audio": ["audio/opus", "audio/pcm"]}}));
        let ios = plays(&json!({"hw": {"audio": ["audio/pcm"]}}));
        let old = plays(&json!({"hw": {}}));
        assert_eq!(
            prefer(both.clone(), "auto"),
            [OPUS, PCM],
            "auto: the receiver's order"
        );
        assert_eq!(prefer(both.clone(), "pcm"), [PCM, OPUS]);
        assert_eq!(prefer(both.clone(), "opus"), [OPUS, PCM]);
        assert_eq!(
            prefer(ios.clone(), "opus"),
            [PCM],
            "Opus it cannot play: PCM"
        );
        assert_eq!(unplayed(&ios, "opus"), Some(OPUS));
        assert_eq!(
            prefer(old.clone(), "pcm"),
            [OPUS],
            "older than the list: Opus only"
        );
        assert_eq!(unplayed(&old, "pcm"), Some(PCM));
        assert_eq!(unplayed(&both, "pcm"), None);
        assert_eq!(unplayed(&both, "auto"), None);
        // A group follows the first one's choice when every member plays it, else its next best they all play.
        let opus_tv = plays(&json!({"hw": {"audio": ["audio/opus"]}}));
        assert_eq!(agree(&[&prefer(both.clone(), "pcm"), &both]), Some(PCM));
        assert_eq!(agree(&[&prefer(both.clone(), "pcm"), &opus_tv]), Some(OPUS));
        assert_eq!(agree(&[&prefer(both, "pcm"), &ios]), Some(PCM));
    }

    #[test]
    fn a_chosen_mode_wins() {
        assert!(start_audio("off", &old(), 5).is_none());
        assert!(start_audio("on", &old(), 5).unwrap().get("sync").is_none());
        assert_eq!(start_audio("sync", &json!({}), 5).unwrap()["sync"], true);
    }

    #[test]
    fn limits_read_in_plain_words() {
        let d = describe(&old());
        assert!(d[0].contains("120 ms"), "{d:?}");
        assert_eq!(d[2], "x_new");
        assert_eq!(android(22), "Android 5.1");
    }

    #[test]
    fn stop_reasons() {
        assert_eq!(stop_reason(&json!({})), "stopped by receiver");
        // Mirroring nobody opened on the TV: the same short words as every sender's.
        assert_eq!(
            stop_reason(&json!({"reason": "screen_not_shown"})),
            "Nobody opened the show on the TV"
        );
        assert_eq!(
            stop_reason(&json!({"reason": "stopped_elsewhere", "who": "Phone"})),
            "another device stopped it"
        );
    }

    /// Another paired device stopped this computer's show (PROTOCOL.md 4o): the person hears who.
    #[test]
    fn who_stopped_the_show_is_said() {
        assert_eq!(
            stopped_elsewhere_text("en", "Phone"),
            "Phone stopped the show"
        );
        assert_eq!(
            stopped_elsewhere_text("en", ""),
            "Another device stopped the show"
        );
        assert_eq!(
            stopped_elsewhere_text("ru", "Phone"),
            "Phone остановил(а) показ"
        );
    }

    #[test]
    fn the_tv_not_opening_the_player_is_said_in_words() {
        assert_eq!(
            not_shown_text("ru"),
            "ТВ не открыл плеер. Откройте Луч на ТВ: показ откроется сам (ждёт минуту). \
             Чтобы открывалось без этого: на ТВ Луч → Настройки → «Открывать показ самому»."
        );
        assert_eq!(
            not_shown_text("uk"),
            "ТВ не відкрив плеєр. Відкрийте Luch на ТВ: показ відкриється сам (чекає хвилину). \
             Щоб відкривалося без цього: на ТВ Luch → Налаштування → «Відкривати показ самому»."
        );
        assert_eq!(
            not_shown_text("en"),
            "The TV did not open the player. Open Luch on the TV and the show opens (it waits a minute). \
             To have it open by itself: Luch's settings on the TV, \"Open shows by itself\"."
        );
        assert_eq!(nobody_opened_text("ru"), "Никто не открыл показ на ТВ");
        assert_eq!(nobody_opened_text("uk"), "Ніхто не відкрив показ на ТВ");
        assert_eq!(nobody_opened_text("en"), "Nobody opened the show on the TV");
    }
}
