//! Sound and no picture (PROTOCOL.md 4, "When sound comes and no picture"): each mirror session counts the video
//! datagrams and sound packets that reach it, keeps luch-proto's judge (`no_picture::NoPicture`) and, once a second,
//! says a new reason in plain words on this computer's screen (a desktop notification, the way luch-recv shows
//! everything it says), in the log, and takes the words down when the picture comes. Only the newest session shows or
//! takes down words: one that ended in the second before its check never puts them back over the next one's picture.

use crate::desktop::Prompt;
use luch_proto::msg::{Message, SenderStats};
use luch_proto::no_picture::{NoPicture, Why};
use serde_json::Value;
use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Instant,
};

/// The notification's key: a later one replaces it.
pub const KEY: &str = "no_picture";

/// One receiver's place for the words: which session is the newest (only it may show words), and whose words are up
/// now, if any (held while words go up or come down).
#[derive(Default)]
pub struct Slot {
    newest: AtomicU64,
    shown: Mutex<Option<u64>>,
}

/// The languages bundled in (lang/*.ftl): code and file, English first.
pub const LANGUAGES: luch_i18n::Languages = &[
    ("en", include_str!("../lang/en.ftl")),
    ("ru", include_str!("../lang/ru.ftl")),
    ("uk", include_str!("../lang/uk.ftl")),
    ("it", include_str!("../lang/it.ftl")),
];

fn catalog() -> &'static luch_i18n::Catalog {
    static CATALOG: std::sync::LazyLock<luch_i18n::Catalog> =
        std::sync::LazyLock::new(|| luch_i18n::Catalog::new(LANGUAGES));
    &CATALOG
}

/// The words for `why`, in the desktop's language (`locale` as LANGUAGE/LC_* name it; lang/*.ftl has en, ru, uk,
/// it, the others get English), about `who`, the sender's name. As the Android receiver's no_picture_* strings.
pub fn words(locale: &str, why: Why, who: &str) -> String {
    let c = catalog();
    let lang = c.of_locale(locale);
    let who = [("who", who)];
    match why {
        Why::AppHidden => c.text(lang, "no-picture-app-hidden", &who),
        Why::ScreenOff => c.text(lang, "no-picture-screen-off", &who),
        Why::NotMade => c.text(lang, "no-picture-not-made", &who),
        Why::NotArriving => c.text(lang, "no-picture-not-arriving", &who),
        Why::Unknown => c.text(lang, "no-picture-unknown", &who),
    }
}

/// The language of messages, as gettext picks it: LANGUAGE's first unless the locale is C, else LC_ALL,
/// LC_MESSAGES, LANG.
pub fn locale() -> String {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| var(k))
        .unwrap_or_default();
    match var("LANGUAGE") {
        Some(l) if locale != "C" && locale != "POSIX" => l,
        _ => locale,
    }
}

/// The log's line of a verdict (PROTOCOL.md 4), with what the sender's latest `sender_stats` (`stats`) said as it
/// said it: its fps (none when it gave none) and its capture, whatever it is.
pub fn line(secs: u64, why: Why, sound: u64, datagrams: u64, stats: Option<&Value>) -> String {
    let sender = match stats {
        None => ", no sender_stats".to_string(),
        Some(v) => format!(
            ", sender says fps {}{}",
            match &v["fps"] {
                Value::Number(n) => n.to_string(),
                _ => "none".to_string(),
            },
            v["capture"]
                .as_str()
                .map_or(String::new(), |c| format!(", capture {c}"))
        ),
    };
    format!(
        "no picture {secs} s after the start: {}; sound packets {sound}, video datagrams {datagrams}{sender}",
        why.wire()
    )
}

/// One session's watch.
pub struct Watch {
    id: u64,
    sender: String,
    started: Instant,
    judge: Mutex<NoPicture>,
    datagrams: AtomicU64,
    sound: AtomicU64,
    /// The picture's access units handed to the player, and what was lost (the picture's and the sound's).
    frames: AtomicU64,
    lost: AtomicU64,
    /// The sender's latest sender_stats, as it came.
    stats: Mutex<Option<Value>>,
    prompt: Arc<dyn Prompt>,
    locale: String,
    slot: Arc<Slot>,
}

impl Watch {
    /// A new session's: the newest from now on, and any words of an earlier one come down.
    pub fn new(slot: Arc<Slot>, sender: &str, prompt: Arc<dyn Prompt>) -> Watch {
        Self::with_locale(slot, sender, prompt, locale())
    }

    pub fn with_locale(
        slot: Arc<Slot>,
        sender: &str,
        prompt: Arc<dyn Prompt>,
        locale: String,
    ) -> Watch {
        let mut shown = slot.shown.lock().unwrap();
        let id = slot.newest.fetch_add(1, Ordering::SeqCst) + 1;
        if shown.take().is_some() {
            prompt.untell(KEY);
        }
        Watch {
            id,
            sender: sender.to_string(),
            started: Instant::now(),
            judge: Mutex::new(NoPicture::new(0)),
            datagrams: AtomicU64::new(0),
            sound: AtomicU64::new(0),
            frames: AtomicU64::new(0),
            lost: AtomicU64::new(0),
            stats: Mutex::new(None),
            prompt,
            locale,
            slot: slot.clone(),
        }
    }

    fn now(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    /// A video datagram (from any address, as it reached the socket): the first is logged, with how late it came.
    pub fn video(&self, from: SocketAddr) {
        if self.datagrams.fetch_add(1, Ordering::Relaxed) == 0 {
            let now = self.now();
            let late = self.judge.lock().unwrap().video(now);
            eprintln!(
                "[luch-recv] {}: {}",
                self.sender,
                video_line(from, now, late.is_some())
            );
        }
    }

    /// A sound packet from the sender.
    pub fn audio(&self) {
        if self.sound.fetch_add(1, Ordering::Relaxed) == 0 {
            self.judge.lock().unwrap().audio(self.now());
        }
    }

    /// The sender's `sender_stats`.
    pub fn sender_stats(&self, v: &Value) {
        *self.stats.lock().unwrap() = Some(v.clone());
        let s = SenderStats::read(v);
        self.judge
            .lock()
            .unwrap()
            .sender_stats(s.fps, s.capture.as_deref());
    }

    /// Once a second, while the session runs: words up for a new reason, down when the picture came.
    pub fn tick(&self) {
        let now = self.now();
        let (cleared, why) = {
            let mut j = self.judge.lock().unwrap();
            (j.cleared(), j.changed(now))
        };
        let mut shown = self.slot.shown.lock().unwrap();
        if cleared && *shown == Some(self.id) {
            *shown = None;
            self.prompt.untell(KEY);
        }
        // A session no longer the newest (it ends in a moment) says nothing.
        let Some(why) = why.filter(|_| self.slot.newest.load(Ordering::SeqCst) == self.id) else {
            return;
        };
        let l = line(
            now / 1000,
            why,
            self.sound.load(Ordering::Relaxed),
            self.datagrams.load(Ordering::Relaxed),
            self.stats.lock().unwrap().as_ref(),
        );
        eprintln!("[luch-recv] {}: {l}", self.sender);
        {
            *shown = Some(self.id);
            self.prompt
                .tell_until_untold(KEY, &words(&self.locale, why, &self.sender), "");
        }
    }

    /// The picture thread's counts so far: access units handed to the player, frames lost.
    pub fn picture_counts(&self, frames: u64, lost: u64) {
        self.frames.store(frames, Ordering::Relaxed);
        self.lost.store(lost, Ordering::Relaxed);
    }

    /// For the end's line: `in=N lost=N datagrams=N sound=M`.
    pub fn counts(&self) -> String {
        format!(
            "in={} lost={} datagrams={} sound={}",
            self.frames.load(Ordering::Relaxed),
            self.lost.load(Ordering::Relaxed),
            self.datagrams.load(Ordering::Relaxed),
            self.sound.load(Ordering::Relaxed)
        )
    }
}

impl Drop for Watch {
    /// An ended session's words go with it, unless a newer session's are up.
    fn drop(&mut self) {
        let mut shown = self.slot.shown.lock().unwrap();
        if *shown == Some(self.id) {
            *shown = None;
            self.prompt.untell(KEY);
        }
    }
}

/// The log's line of the first video datagram.
pub fn video_line(from: SocketAddr, ms: u64, late: bool) -> String {
    format!(
        "video from {from}, {ms} ms after the start{}",
        if late {
            ": the picture came late, after the TV said it had none"
        } else {
            ""
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::Asked;

    /// What was put up and taken down, in order.
    #[derive(Default)]
    struct Screen(Mutex<Vec<String>>);

    impl Prompt for Screen {
        fn code(&self, _: &str, _: &str) -> Asked {
            Asked::new(None).0
        }
        fn ask(&self, _: &str, _: &str) -> Option<Asked> {
            None
        }
        fn tell(&self, key: &str, summary: &str, _: &str) {
            self.0.lock().unwrap().push(format!("up {key}: {summary}"));
        }
        fn untell(&self, key: &str) {
            self.0.lock().unwrap().push(format!("down {key}"));
        }
    }

    fn watch(slot: &Arc<Slot>, screen: &Arc<Screen>) -> Watch {
        Watch::with_locale(slot.clone(), "Pixel", screen.clone(), "en".into())
    }

    /// Five seconds on: the judge's clock is the session's, so the test moves the start back.
    fn age(w: &mut Watch) {
        w.started -= std::time::Duration::from_millis(5200);
    }

    /// The old words (a one-off check, issue #31) for `why`, in the desktop's language (`locale` as LANGUAGE/LC_* name it: en, ru, uk, it), about
    /// `who`, the sender's name. As the Android receiver's no_picture_* strings.
    fn old_words(locale: &str, why: Why, who: &str) -> String {
        let lang = locale.get(..2).unwrap_or("");
        let t = match (lang, why) {
            ("ru", Why::AppHidden) => "{} показывает одно приложение, а его нет на экране. Откройте его там, чтобы увидеть здесь.",
            ("ru", Why::ScreenOff) => "Экран {} выключен. Включите его, чтобы увидеть здесь.",
            ("ru", Why::NotMade) => "Звук от {} идёт, но изображение там не создаётся. Остановите показ там и начните снова.",
            ("ru", Why::NotArriving) => "Звук от {} идёт, а изображение до этого компьютера не доходит: его теряет сеть. Попробуйте другую Wi-Fi или поставьте их ближе.",
            ("ru", Why::Unknown) => "Звук от {} идёт, изображения пока нет. Если оно не появится, остановите показ там и начните снова.",
            ("uk", Why::AppHidden) => "{} показує один застосунок, а його немає на екрані. Відкрийте його там, щоб побачити тут.",
            ("uk", Why::ScreenOff) => "Екран {} вимкнено. Увімкніть його, щоб побачити тут.",
            ("uk", Why::NotMade) => "Звук від {} іде, але зображення там не створюється. Зупиніть показ там і почніть знову.",
            ("uk", Why::NotArriving) => "Звук від {} іде, а зображення до цього комп'ютера не доходить: його губить мережа. Спробуйте іншу Wi-Fi або поставте їх ближче.",
            ("uk", Why::Unknown) => "Звук від {} іде, зображення поки немає. Якщо воно не з'явиться, зупиніть показ там і почніть знову.",
            ("it", Why::AppHidden) => "{} condivide una sola app, e quell'app non è sul suo schermo. Aprila lì per vederla qui.",
            ("it", Why::ScreenOff) => "Lo schermo di {} è spento. Accendilo per vederlo qui.",
            ("it", Why::NotMade) => "Arriva l'audio da {}, ma l'immagine non viene creata. Ferma la trasmissione lì e riavviala.",
            ("it", Why::NotArriving) => "Arriva l'audio da {}, ma la sua immagine non raggiunge questo computer: la rete la perde. Prova un'altra Wi-Fi o avvicina i due dispositivi.",
            ("it", Why::Unknown) => "Arriva l'audio da {}, ma ancora nessuna immagine. Se non arriva, ferma la trasmissione lì e riavviala.",
            (_, Why::AppHidden) => "{} shares one app, and that app is not on its screen. Open it there to see it here.",
            (_, Why::ScreenOff) => "The screen of {} is off. Turn it on to see it here.",
            (_, Why::NotMade) => "Sound comes from {}, but it makes no picture. Stop the show there and start it again.",
            (_, Why::NotArriving) => "Sound comes from {}, but its picture does not reach this computer. The network drops it: try another Wi-Fi, or bring the two closer.",
            (_, Why::Unknown) => "Sound comes from {}, but no picture yet. If it does not come, stop the show there and start it again.",
        };
        t.replace("{}", who)
    }

    #[test]
    fn the_files_say_what_the_code_said() {
        for locale in [
            "en_US.UTF-8",
            "ru_RU.UTF-8",
            "uk",
            "uk_UA",
            "it_IT",
            "it",
            "de_DE",
            "",
            "C",
        ] {
            for w in [
                Why::AppHidden,
                Why::ScreenOff,
                Why::NotMade,
                Why::NotArriving,
                Why::Unknown,
            ] {
                assert_eq!(
                    words(locale, w, "Pixel 9"),
                    old_words(locale, w, "Pixel 9"),
                    "{locale} {w:?}"
                );
            }
        }
    }

    #[test]
    fn every_language_has_every_text_with_the_same_arguments() {
        luch_i18n::check::complete(LANGUAGES);
    }

    #[test]
    fn the_code_and_english_name_the_same_texts() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        assert_eq!(
            luch_i18n::check::ids_in_code(&src, &["c.text(lang, \""]),
            luch_i18n::check::english_ids(LANGUAGES)
        );
    }

    #[test]
    fn words_in_four_languages() {
        let all = [
            Why::AppHidden,
            Why::ScreenOff,
            Why::NotMade,
            Why::NotArriving,
            Why::Unknown,
        ];
        for lang in ["en_US.UTF-8", "ru_RU.UTF-8", "uk", "it_IT"] {
            for w in all {
                let s = words(lang, w, "Pixel");
                assert!(s.contains("Pixel"), "{lang} {w:?}: {s}");
            }
        }
        assert_eq!(
            words("ru_RU.UTF-8", Why::ScreenOff, "Pixel"),
            "Экран Pixel выключен. Включите его, чтобы увидеть здесь."
        );
        assert!(words("de_DE", Why::NotMade, "X").starts_with("Sound comes from X"));
        assert!(words("it", Why::Unknown, "X").starts_with("Arriva l'audio da X"));
        assert!(words("uk_UA", Why::AppHidden, "X").starts_with("X показує"));
    }

    #[test]
    fn the_log_lines_are_as_protocol_md_has_them() {
        assert_eq!(
            line(5, Why::NotArriving, 250, 0, Some(&serde_json::json!({"fps": 59.8}))),
            "no picture 5 s after the start: not_arriving; sound packets 250, video datagrams 0, sender says fps 59.8"
        );
        assert_eq!(
            line(6, Why::AppHidden, 3, 0, Some(&serde_json::json!({"fps": 0, "capture": "app_hidden"}))),
            "no picture 6 s after the start: app_hidden; sound packets 3, video datagrams 0, sender says fps 0, capture app_hidden"
        );
        assert_eq!(
            line(5, Why::Unknown, 1, 0, None),
            "no picture 5 s after the start: unknown; sound packets 1, video datagrams 0, no sender_stats"
        );
        let from: SocketAddr = "192.168.5.84:40000".parse().unwrap();
        assert_eq!(
            video_line(from, 7300, true),
            "video from 192.168.5.84:40000, 7300 ms after the start: the picture came late, after the TV said it had none"
        );
        assert_eq!(
            video_line(from, 40, false),
            "video from 192.168.5.84:40000, 40 ms after the start"
        );
    }

    #[test]
    fn words_go_up_once_a_reason_and_come_down_with_the_picture() {
        let (slot, screen) = (Arc::new(Slot::default()), Arc::new(Screen::default()));
        let mut w = watch(&slot, &screen);
        w.audio();
        w.audio();
        w.tick();
        assert!(screen.0.lock().unwrap().is_empty(), "too early");
        age(&mut w);
        w.tick();
        w.tick();
        w.sender_stats(
            &serde_json::json!({"t": "sender_stats", "fps": 0, "capture": "screen_off"}),
        );
        w.tick();
        w.video("127.0.0.1:1".parse().unwrap());
        w.tick();
        w.picture_counts(1, 0);
        assert_eq!(w.counts(), "in=1 lost=0 datagrams=1 sound=2");
        // The latest stats as they came: no fps is none, a capture this receiver does not know is said as it is.
        assert_eq!(
            line(9, Why::Unknown, 1, 0, Some(&serde_json::json!({"capture": "minimized"}))),
            "no picture 9 s after the start: unknown; sound packets 1, video datagrams 0, sender says fps none, capture minimized"
        );
        assert_eq!(
            *screen.0.lock().unwrap(),
            [
                "up no_picture: Sound comes from Pixel, but no picture yet. If it does not come, stop the show there and start it again.",
                "up no_picture: The screen of Pixel is off. Turn it on to see it here.",
                "down no_picture",
            ]
        );
        drop(w);
        assert_eq!(
            screen.0.lock().unwrap().len(),
            3,
            "nothing up: nothing to take down"
        );
    }

    #[test]
    fn an_ended_sessions_words_never_stay_over_the_next_one() {
        let (slot, screen) = (Arc::new(Slot::default()), Arc::new(Screen::default()));
        let mut old = watch(&slot, &screen);
        old.audio();
        age(&mut old);
        old.tick();
        // The next session starts: the old one's words come down.
        let mut new = watch(&slot, &screen);
        assert_eq!(screen.0.lock().unwrap().last().unwrap(), "down no_picture");
        // The old one, in the second before it ended, judges again: logged, never shown.
        old.sender_stats(&serde_json::json!({"t": "sender_stats", "fps": 30}));
        old.tick();
        assert_eq!(screen.0.lock().unwrap().len(), 2);
        // The new one's words, then the old one ends: the new one's stay.
        new.audio();
        age(&mut new);
        new.tick();
        drop(old);
        assert_eq!(
            screen.0.lock().unwrap().last().unwrap().split(':').next(),
            Some("up no_picture")
        );
        drop(new);
        assert_eq!(screen.0.lock().unwrap().last().unwrap(), "down no_picture");
    }
}
