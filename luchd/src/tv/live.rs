//! This computer's sound as a live HTTP stream, for a speaker that plays only what it fetches: a Google Cast speaker
//! group (and a Cast speaker without the audio mirroring app) through the Default Media Receiver, a DLNA/UPnP
//! renderer through SetAVTransportURI. The capture's PCM (48 kHz stereo, 16-bit, in 5 ms frames) goes out as the
//! renderer takes it: LPCM (`audio/L16`, DLNA's own mandatory format, no encoding), WAV, or AAC in ADTS frames (the
//! encoder of cast_stream/aac.rs). Each fetch gets the sound from the moment it connects; one that falls behind
//! loses what it missed instead of falling further behind.
//!
//! What it costs: these renderers buffer before they play, seconds rather than Luch's milliseconds (`CAST_HTTP_MS`,
//! `DLNA_MS`): fine for music, not for a video watched here. A Cast speaker with the audio mirroring app plays
//! through Cast Streaming instead (`CAST_STREAM_MS`).

use std::sync::{
    atomic::{AtomicU64, AtomicUsize, Ordering},
    Arc, Mutex,
};

use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, oneshot};

use super::cast_stream::aac;
use crate::mirror::Cmd;

/// About how long a Cast speaker playing through Cast Streaming (its audio mirroring app) is behind (ms).
pub const CAST_STREAM_MS: u32 = 300;
/// About how long a Cast speaker group's Default Media Receiver is behind a live HTTP stream (ms): it buffers a few
/// seconds before it plays.
pub const CAST_HTTP_MS: u32 = 3000;
/// About how long a DLNA renderer is behind (ms): between one second and several, by renderer.
pub const DLNA_MS: u32 = 3000;
/// The model a Cast speaker group announces in its TXT record (`md`).
pub const CAST_GROUP_MODEL: &str = "Google Cast Group";

/// The Cast speakers (by device id) that refused Cast Streaming: they play the live stream, `CAST_HTTP_MS` behind.
static NO_CAST_STREAMING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// `id` refused Cast Streaming's audio app: its sound goes as the live stream from now on.
pub fn refused_cast_streaming(id: &str) {
    let mut all = NO_CAST_STREAMING.lock().unwrap();
    if !all.iter().any(|x| x == id) {
        all.push(id.to_string());
    }
}

/// Whether `id` refused Cast Streaming before.
pub fn without_cast_streaming(id: &str) -> bool {
    NO_CAST_STREAMING.lock().unwrap().iter().any(|x| x == id)
}

/// Whether Cast Streaming's failure means the device has no way to take it (no app, no stream it takes): then the
/// live stream is worth trying. A device that cannot be reached is not.
pub fn worth_the_live_stream(why: &str) -> bool {
    why.contains("NOT_FOUND") || why.contains("no supported streams")
}

const RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
/// Frames kept for a fetch that is slow for a moment: about 2.5 s of 5 ms frames (or of AAC frames, 21 ms each).
const BACKLOG: usize = 512;

/// The form the sound goes out in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Raw big-endian 16-bit PCM (`audio/L16;rate=48000;channels=2`).
    L16,
    /// A WAV header with no end, then little-endian PCM.
    Wav,
    /// AAC-LC in ADTS frames.
    Adts,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Format {
    pub kind: Kind,
    /// The MIME type as the renderer spells it (`audio/x-wav`, `audio/vnd.dlna.adts`...).
    pub mime: String,
}

impl Format {
    pub fn of(kind: Kind) -> Format {
        let mime = match kind {
            Kind::L16 => "audio/L16;rate=48000;channels=2",
            Kind::Wav => "audio/wav",
            Kind::Adts => aac::MIME,
        };
        Format {
            kind,
            mime: mime.into(),
        }
    }

    /// The file name in the link: some renderers look at its extension.
    pub fn file(&self) -> &'static str {
        match self.kind {
            Kind::L16 => "sound.pcm",
            Kind::Wav => "sound.wav",
            Kind::Adts => "sound.aac",
        }
    }

    /// The DLNA profile name of the format, where DLNA has one.
    pub fn dlna_pn(&self) -> Option<&'static str> {
        match self.kind {
            Kind::L16 => Some("LPCM"),
            Kind::Adts => Some("AAC_ADTS"),
            Kind::Wav => None,
        }
    }

    /// `contentFeatures.dlna.org` of a live stream: its profile, no seeking (OP=00), streaming transfer.
    pub fn dlna_features(&self) -> String {
        let pn = self
            .dlna_pn()
            .map(|p| format!("DLNA.ORG_PN={p};"))
            .unwrap_or_default();
        format!("{pn}DLNA.ORG_OP=00;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000")
    }
}

/// What a Cast receiver gets: AAC where this build encodes it (the smallest, and what internet radio sends), else
/// WAV. Both are in the Default Media Receiver's list.
pub fn for_cast(aac_ok: bool) -> Format {
    Format::of(if aac_ok { Kind::Adts } else { Kind::Wav })
}

/// The MIME types of a renderer's `GetProtocolInfo` Sink ("http-get:*:audio/L16;rate=44100;channels=2:..."), each
/// lowercased with its parameters.
fn sink_mimes(sink: &[String]) -> Vec<String> {
    sink.iter()
        .filter_map(|p| {
            let mut parts = p.trim().splitn(4, ':');
            let proto = parts.next()?;
            let _net = parts.next()?;
            let mime = parts.next()?;
            (proto.eq_ignore_ascii_case("http-get")).then(|| mime.trim().to_ascii_lowercase())
        })
        .collect()
}

/// Whether an L16 entry takes 48 kHz stereo: no rate named, or 48000; no channels named, or 2.
fn l16_takes(mime: &str) -> bool {
    let mut rate_ok = true;
    let mut channels_ok = true;
    for p in mime.split(';').skip(1) {
        match p.trim().split_once('=') {
            Some(("rate", r)) => rate_ok = r.trim() == "48000",
            Some(("channels", c)) => channels_ok = c.trim() == "2",
            _ => {}
        }
    }
    rate_ok && channels_ok
}

/// The format for a DLNA renderer from what it says it plays (`sink`, from GetProtocolInfo): LPCM first (no
/// encoding, every DLNA audio renderer must take it), then WAV, then AAC in ADTS. A renderer that said nothing gets
/// LPCM; one that takes none of them (MP3 only) is told so.
pub fn for_dlna(sink: &[String], aac_ok: bool) -> Result<Format, String> {
    let mimes = sink_mimes(sink);
    if mimes.is_empty() {
        return Ok(Format::of(Kind::L16));
    }
    let base = |m: &str| m.split(';').next().unwrap_or("").trim().to_string();
    if mimes.iter().any(|m| base(m) == "audio/l16" && l16_takes(m)) {
        return Ok(Format::of(Kind::L16));
    }
    for wav in ["audio/wav", "audio/x-wav", "audio/wave"] {
        if mimes.iter().any(|m| base(m) == wav) {
            return Ok(Format {
                kind: Kind::Wav,
                mime: wav.into(),
            });
        }
    }
    if aac_ok {
        for adts in [
            "audio/aac",
            "audio/vnd.dlna.adts",
            "audio/x-aac",
            "audio/aacp",
        ] {
            if mimes.iter().any(|m| base(m) == adts) {
                return Ok(Format {
                    kind: Kind::Adts,
                    mime: adts.into(),
                });
            }
        }
    }
    // "Anything" (`*`, `audio/*`): as good as saying nothing.
    if mimes
        .iter()
        .any(|m| ["*", "audio/*"].contains(&base(m).as_str()))
    {
        return Ok(Format::of(Kind::L16));
    }
    Err("it takes none of the live sound formats this computer sends (LPCM, WAV or AAC)".into())
}

/// Whether a renderer plays sound and nothing to look at: a speaker (its row says it has no screen).
pub fn sink_is_speaker(sink: &[String]) -> bool {
    let mimes = sink_mimes(sink);
    mimes.iter().any(|m| m.starts_with("audio/"))
        && !mimes
            .iter()
            .any(|m| m.starts_with("video/") || m.starts_with("image/"))
}

/// A WAV header for a stream with no end: the sizes at their largest, as live WAV streams have them.
pub fn wav_header() -> Vec<u8> {
    let mut h = Vec::with_capacity(44);
    let block = CHANNELS * 2;
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&u32::MAX.to_le_bytes());
    h.extend_from_slice(b"WAVEfmt ");
    h.extend_from_slice(&16u32.to_le_bytes());
    h.extend_from_slice(&1u16.to_le_bytes()); // PCM
    h.extend_from_slice(&CHANNELS.to_le_bytes());
    h.extend_from_slice(&RATE.to_le_bytes());
    h.extend_from_slice(&(RATE * block as u32).to_le_bytes());
    h.extend_from_slice(&block.to_le_bytes());
    h.extend_from_slice(&16u16.to_le_bytes());
    h.extend_from_slice(b"data");
    // An endless stream's size: 0xFFFFFFFF, the "unknown" players take, not a length a renderer would stop at.
    h.extend_from_slice(&u32::MAX.to_le_bytes());
    h
}

/// One live stream: the capture hands it PCM (`MediaSink::audio`), every fetch of its link gets what comes next.
pub struct Live {
    pub format: Format,
    /// None once the stream is over (`end`): every fetch then ends.
    tx: Mutex<Option<broadcast::Sender<Arc<Vec<u8>>>>>,
    aac: Option<Mutex<aac::Encoder>>,
    bytes: AtomicU64,
    listeners: Arc<AtomicUsize>,
}

impl std::fmt::Debug for Live {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Live({})", self.format.mime)
    }
}

/// One stream is only ever itself.
impl PartialEq for Live {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Live {
    pub fn new(format: Format) -> Result<Arc<Live>, String> {
        let aac = match format.kind {
            Kind::Adts => Some(Mutex::new(aac::Encoder::new()?)),
            _ => None,
        };
        let (tx, _) = broadcast::channel(BACKLOG);
        Ok(Arc::new(Live {
            format,
            tx: Mutex::new(Some(tx)),
            aac,
            bytes: AtomicU64::new(0),
            listeners: Arc::default(),
        }))
    }

    /// What a new fetch is sent first (WAV's header), and the frames from now on; None once the stream is over.
    pub fn listen(&self) -> Option<Listener> {
        let rx = self.tx.lock().unwrap().as_ref()?.subscribe();
        self.listeners.fetch_add(1, Ordering::Relaxed);
        Some(Listener {
            head: match self.format.kind {
                Kind::Wav => wav_header(),
                _ => Vec::new(),
            },
            rx,
            count: self.listeners.clone(),
        })
    }

    /// The stream is over: every fetch ends (the speaker sees the end of its HTTP answer), no new one starts.
    pub fn end(&self) {
        self.tx.lock().unwrap().take();
    }

    /// How many fetch it now, and what went out (bytes, all fetches together).
    pub fn stats(&self) -> Value {
        json!({"listeners": self.listeners.load(Ordering::Relaxed),
               "bytes": self.bytes.load(Ordering::Relaxed), "format": self.format.mime})
    }

    fn out(&self, b: Vec<u8>) {
        let tx = self.tx.lock().unwrap();
        let Some(tx) = tx.as_ref() else { return };
        if tx.receiver_count() > 0 {
            self.bytes
                .fetch_add((b.len() * tx.receiver_count()) as u64, Ordering::Relaxed);
            let _ = tx.send(Arc::new(b));
        }
    }
}

impl crate::mirror::MediaSink for Live {
    fn video(&self, _data: &[u8], _idr: bool, _pts_us: u64) {}

    /// 16-bit little-endian interleaved stereo at 48 kHz.
    fn audio(&self, pcm: &[u8], pts_us: u64) {
        match self.format.kind {
            Kind::Wav => self.out(pcm.to_vec()),
            Kind::L16 => {
                let mut be = pcm.to_vec();
                for s in be.as_chunks_mut::<2>().0 {
                    s.swap(0, 1);
                }
                self.out(be);
            }
            Kind::Adts => {
                let Some(enc) = &self.aac else { return };
                let frames = enc
                    .lock()
                    .unwrap()
                    .push(pcm, pts_us, std::time::Instant::now());
                for (f, _, _) in frames {
                    self.out(f);
                }
            }
        }
    }
}

/// One fetch of the stream.
pub struct Listener {
    pub head: Vec<u8>,
    rx: broadcast::Receiver<Arc<Vec<u8>>>,
    count: Arc<AtomicUsize>,
}

impl Listener {
    /// The next piece; one that lagged skips what it missed. None once the stream is over.
    pub async fn next(&mut self) -> Option<Arc<Vec<u8>>> {
        loop {
            match self.rx.recv().await {
                Ok(b) => return Some(b),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.count.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The session's control channel for a speaker that fetches the stream: the capture's `start` is answered with
/// `ready` at once (the renderer fetches only once the capture runs); once the renderer plays (`tv`) its end (stopped
/// on the speaker, another app or phone took it) stops the capture, and the capture's end stops the renderer. A
/// renderer that never took the link (`tv` dropped) ends the session too. A renderer that could not play it (its
/// end's reason "error") leaves its words in `failed` before the capture is stopped, for the person to be told.
pub async fn serve(
    live: Arc<Live>,
    tv: oneshot::Receiver<super::Session>,
    mut cmd: mpsc::Receiver<Cmd>,
    events: broadcast::Sender<Value>,
    failed: Arc<Mutex<Option<String>>>,
) {
    let mut tv = tv;
    let mut session: Option<super::Session> = None;
    let mut state: Option<tokio::sync::watch::Receiver<Value>> = None;
    let mut second = tokio::time::interval(std::time::Duration::from_secs(1));
    let stopped = |events: &broadcast::Sender<Value>, reason: &str| {
        let _ = events.send(json!({"t": "stop", "by": "receiver", "reason": reason}));
    };
    loop {
        tokio::select! {
            c = cmd.recv() => match c {
                Some(Cmd::Send(v)) if v["t"] == "start" => {
                    let _ = events.send(json!({"t": "ready", "way": "http"}));
                }
                Some(Cmd::Send(v)) if v["t"] != "stop" => {}
                Some(_) | None => {
                    // A speaker that took the link just now, its session not yet taken here, is stopped too.
                    if session.is_none() {
                        tv.close();
                        session = tv.try_recv().ok();
                    }
                    if let Some(s) = &session {
                        let _ = s.ask(super::Ask::Stop).await;
                    }
                    return;
                }
            },
            s = &mut tv, if session.is_none() => match s {
                Ok(s) => {
                    state = Some(s.watch());
                    session = Some(s);
                }
                Err(_) => {
                    stopped(&events, "screen_closed");
                    return;
                }
            },
            Some(changed) = async {
                match state.as_mut() {
                    Some(w) => Some(w.changed().await),
                    None => std::future::pending().await,
                }
            } => {
                let end = state.as_ref().map(|w| w.borrow().clone()).unwrap_or_default();
                if end["state"] == "stopped" && end["reason"] == "error" {
                    let why = end["detail"].as_str().unwrap_or("it could not play the stream");
                    *failed.lock().unwrap() = Some(why.to_string());
                }
                if changed.is_err() || end["state"] == "stopped" {
                    stopped(&events, "screen_closed");
                    return;
                }
            }
            _ = second.tick() => {
                let mut v = live.stats();
                v["t"] = json!("stats");
                let _ = events.send(v);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mirror::MediaSink;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn a_renderer_gets_lpcm_then_wav_then_aac_as_it_takes_them() {
        assert_eq!(for_dlna(&[], true).unwrap().kind, Kind::L16, "said nothing");
        let tv = s(&[
            "http-get:*:video/mp4:*",
            "http-get:*:audio/mpeg:DLNA.ORG_PN=MP3",
            "http-get:*:audio/L16;rate=48000;channels=2:DLNA.ORG_PN=LPCM",
            "http-get:*:audio/x-wav:*",
        ]);
        assert_eq!(for_dlna(&tv, true).unwrap().kind, Kind::L16);
        // LPCM at 44.1 kHz only: not ours.
        let wav = s(&[
            "http-get:*:audio/L16;rate=44100;channels=2:DLNA.ORG_PN=LPCM",
            "http-get:*:audio/x-wav:*",
        ]);
        assert_eq!(
            for_dlna(&wav, true).unwrap(),
            Format {
                kind: Kind::Wav,
                mime: "audio/x-wav".into()
            }
        );
        let adts = s(&["http-get:*:audio/vnd.dlna.adts:DLNA.ORG_PN=AAC_ADTS"]);
        assert_eq!(for_dlna(&adts, true).unwrap().mime, "audio/vnd.dlna.adts");
        assert!(for_dlna(&adts, false).is_err(), "no AAC encoder here");
        let any = s(&["http-get:*:*:*"]);
        assert_eq!(for_dlna(&any, true).unwrap().kind, Kind::L16, "anything");
        let audio_any = s(&["http-get:*:audio/*:*"]);
        assert_eq!(for_dlna(&audio_any, false).unwrap().kind, Kind::L16);
        let mp3 = s(&["http-get:*:audio/mpeg:*"]);
        let e = for_dlna(&mp3, true).unwrap_err();
        assert!(e.contains("LPCM, WAV or AAC"), "{e}");
    }

    #[test]
    fn a_renderer_with_sound_and_no_pictures_is_a_speaker() {
        assert!(sink_is_speaker(&s(&[
            "http-get:*:audio/mpeg:*",
            "http-get:*:audio/L16:*"
        ])));
        assert!(!sink_is_speaker(&s(&[
            "http-get:*:audio/mpeg:*",
            "http-get:*:image/jpeg:*"
        ])));
        assert!(!sink_is_speaker(&[]), "said nothing: a TV as before");
    }

    #[test]
    fn a_cast_receiver_gets_aac_or_wav() {
        assert_eq!(for_cast(true).mime, "audio/aac");
        assert_eq!(for_cast(false).mime, "audio/wav");
    }

    #[test]
    fn the_wav_header_says_48_khz_stereo_16_bit_with_no_end() {
        let h = wav_header();
        // Endless: RIFF and data both 0xFFFFFFFF, the size players take as unknown.
        assert_eq!(&h[4..8], &u32::MAX.to_le_bytes());
        assert_eq!(&h[40..44], &u32::MAX.to_le_bytes());
        assert_eq!(h.len(), 44);
        assert_eq!(&h[0..4], b"RIFF");
        assert_eq!(&h[8..16], b"WAVEfmt ");
        assert_eq!(u16::from_le_bytes([h[22], h[23]]), 2);
        assert_eq!(u32::from_le_bytes([h[24], h[25], h[26], h[27]]), 48_000);
        assert_eq!(u16::from_le_bytes([h[34], h[35]]), 16);
        assert_eq!(&h[36..40], b"data");
    }

    #[test]
    fn the_live_features_say_no_seeking_and_the_profile() {
        let f = Format::of(Kind::L16).dlna_features();
        assert!(f.starts_with("DLNA.ORG_PN=LPCM;DLNA.ORG_OP=00;"), "{f}");
        assert!(!Format::of(Kind::Wav).dlna_features().contains("PN="));
    }

    #[tokio::test]
    async fn lpcm_goes_out_big_endian_to_each_listener_from_when_it_listens() {
        let live = Live::new(Format::of(Kind::L16)).unwrap();
        live.audio(&[1, 2, 3, 4], 0); // nobody listens yet: gone
        let mut a = live.listen().unwrap();
        assert!(a.head.is_empty());
        live.audio(&[1, 2, 3, 4], 5_000);
        let mut b = live.listen().unwrap();
        live.audio(&[5, 6, 7, 8], 10_000);
        assert_eq!(*a.next().await.unwrap(), vec![2, 1, 4, 3]);
        assert_eq!(*a.next().await.unwrap(), vec![6, 5, 8, 7]);
        assert_eq!(*b.next().await.unwrap(), vec![6, 5, 8, 7]);
        assert_eq!(live.stats()["listeners"], 2);
        drop(a);
        assert_eq!(live.stats()["listeners"], 1);
        // Its end ends every fetch, and no new one starts.
        live.end();
        assert!(b.next().await.is_none());
        assert!(live.listen().is_none());
        drop(b);
        assert_eq!(live.stats()["listeners"], 0);
    }

    #[tokio::test]
    async fn a_wav_listener_gets_the_header_first() {
        let live = Live::new(Format::of(Kind::Wav)).unwrap();
        let mut l = live.listen().unwrap();
        assert_eq!(l.head, wav_header());
        live.audio(&[1, 2, 3, 4], 0);
        assert_eq!(*l.next().await.unwrap(), vec![1, 2, 3, 4], "as it is");
    }

    #[tokio::test]
    async fn aac_comes_out_in_adts_frames() {
        if !aac::available() {
            eprintln!("no AAC encoder in this FFmpeg: skipped");
            return;
        }
        let live = Live::new(Format::of(Kind::Adts)).unwrap();
        let mut l = live.listen().unwrap();
        // 0.1 s of silence in 5 ms frames.
        for n in 0..20u64 {
            live.audio(&[0u8; 960], n * 5_000);
        }
        let f = l.next().await.unwrap();
        assert_eq!((f[0], f[1] & 0xf6), (0xff, 0xf0), "an ADTS sync word");
    }

    /// The capture's start is answered at once; the renderer's end ends the session; without a renderer that took
    /// the link the session ends too.
    #[tokio::test]
    async fn the_bridge_answers_the_start_and_follows_the_renderer() {
        let live = Live::new(Format::of(Kind::L16)).unwrap();
        let (tv_tx, tv_rx) = oneshot::channel();
        let (cmd, cmd_rx) = mpsc::channel(4);
        let (ev, mut evs) = broadcast::channel(16);
        let task = tokio::spawn(serve(live.clone(), tv_rx, cmd_rx, ev, Arc::default()));
        cmd.send(Cmd::Send(json!({"t": "start"}))).await.unwrap();
        let ready = loop {
            let v = evs.recv().await.unwrap();
            if v["t"] != "stats" {
                break v;
            }
        };
        assert_eq!(ready["t"], "ready");
        let (session, mut ends, _) = super::super::session();
        tv_tx.send(session).ok().unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        ends.tell.stopped("receiver");
        let stop = loop {
            let v = evs.recv().await.unwrap();
            if v["t"] != "stats" {
                break v;
            }
        };
        assert_eq!(stop["t"], "stop");
        task.await.unwrap();

        let (tv_tx, tv_rx) = oneshot::channel::<super::super::Session>();
        let (_cmd, cmd_rx) = mpsc::channel(4);
        let (ev, mut evs) = broadcast::channel(16);
        let task = tokio::spawn(serve(live, tv_rx, cmd_rx, ev, Arc::default()));
        drop(tv_tx);
        let stop = loop {
            let v = evs.recv().await.unwrap();
            if v["t"] != "stats" {
                break v;
            }
        };
        assert_eq!(stop["reason"], "screen_closed");
        task.await.unwrap();
    }
}
