//! Experimental: a call's voice over Luch (PROTOCOL.md 4r, `call_voice`). Two sound streams of section 4, sealed
//! with a key each: *down*, the far end's voice, from the phone to this computer; *up*, this computer's microphone,
//! to the phone. Off unless switched on (`VoiceOverLuch`), and only with a phone that lists `luch`.
//!
//! The nodes in PipeWire (through its PulseAudio server, as luchd's other sound):
//!
//! ```text
//! default microphone ─▶ [echo-cancel] ─▶ "Luch call" record stream ─▶ Opus 20 ms mono ─▶ up, sealed ─▶ phone
//! phone ─▶ down, sealed ─▶ Opus ─▶ "Luch call" playback stream ─▶ default output
//!                                        └─▶ (reference of echo-cancel)
//! ```
//!
//! Both streams have `media.role=phone`, so the session manager treats them as a call (ducking, routing to a
//! headset). Echo cancelling is not built here: it is this end's own business, on the microphone before it is sent,
//! and where it goes is PipeWire's `libpipewire-module-echo-cancel` between the microphone and the record stream,
//! with the playback stream's sink as its reference; the later intercom between Luch devices uses this same pair of
//! streams and that same place. Until then a person on speakers hears themselves at the far end; a headset does not.
//!
//! The sound is Opus (48 kHz mono) where the phone carries it, else plain samples (`audio/pcm`: S16LE mono, 16 kHz
//! in 10 or 20 ms frames, or 48 kHz in 10 ms ones, so that a frame is one datagram); each stream has its own
//! format: what this computer said in `start` goes up, what the phone said in `ready` comes down. GStreamer
//! resamples on both sides of it.
//!
//! What is tested: the packets both ways (sealing, the two keys, redundant copies, the phone's address only) and the
//! whole path through GStreamer against a fake phone in this process, in Opus and in PCM, with a test tone for the
//! microphone and an appsink for the speaker. Not run: against a sound server, against a phone.

use std::{
    net::{IpAddr, SocketAddr, UdpSocket},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use luch_proto::{
    calls::VoiceAudio,
    crypt::{Seal, TAG},
    red,
    wire::{self, Header, HEADER, KIND_AUDIO},
};

/// Frames of the up stream, ms: what `call_voice` says.
pub const FRAME_MS: u32 = 20;

/// The sound of one stream.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Format {
    /// Plain S16LE samples (`audio/pcm`); else Opus.
    pub pcm: bool,
    pub rate: u32,
    pub frame_ms: u32,
}

impl Format {
    pub const OPUS: Format = Format {
        pcm: false,
        rate: 48000,
        frame_ms: FRAME_MS,
    };
    /// What is offered to a phone that answers `codec` to Opus.
    pub const PCM: Format = Format {
        pcm: true,
        rate: 16000,
        frame_ms: FRAME_MS,
    };

    /// The format `audio` says, when it is one that can travel: mono; Opus at 48 kHz in 10 or 20 ms frames; PCM
    /// at 16 kHz in 10 or 20 ms frames or at 48 kHz in 10 ms ones (a frame is one datagram).
    pub fn of(audio: &VoiceAudio) -> Option<Format> {
        if audio.channels.unwrap_or(1) != 1 {
            return None;
        }
        let frame_ms = audio.frame_ms.unwrap_or(FRAME_MS);
        match (audio.codec.as_str(), audio.rate, frame_ms) {
            ("audio/opus", None | Some(48000), 10 | 20) => Some(Format {
                pcm: false,
                rate: 48000,
                frame_ms,
            }),
            ("audio/pcm", Some(rate @ 16000), 10 | 20) | ("audio/pcm", Some(rate @ 48000), 10) => {
                Some(Format {
                    pcm: true,
                    rate,
                    frame_ms,
                })
            }
            _ => None,
        }
    }

    pub fn audio(&self) -> VoiceAudio {
        VoiceAudio {
            codec: if self.pcm { "audio/pcm" } else { "audio/opus" }.into(),
            rate: Some(self.rate),
            channels: Some(1),
            frame_ms: Some(self.frame_ms),
        }
    }

    /// The bytes of one PCM frame.
    pub fn frame_bytes(&self) -> usize {
        (self.rate * self.frame_ms / 1000 * 2) as usize
    }
}

/// Cuts captured samples into frames of one length, whatever the lengths they come in.
pub struct Chunker {
    size: usize,
    held: Vec<u8>,
}

impl Chunker {
    pub fn new(size: usize) -> Chunker {
        Chunker {
            size: size.max(2),
            held: Vec::new(),
        }
    }

    /// The whole frames there are now, `bytes` added; the rest waits for more.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        self.held.extend_from_slice(bytes);
        let whole = self.held.len() / self.size * self.size;
        let rest = self.held.split_off(whole);
        let frames = self.held.chunks(self.size).map(<[u8]>::to_vec).collect();
        self.held = rest;
        frames
    }
}

/// The receiving end of one stream: opens what the peer sealed, takes redundant copies for frames that were lost,
/// and gives each frame once, in order.
pub struct Taker {
    seal: Seal,
    peer: IpAddr,
    /// The last frame given.
    last: Option<u32>,
}

impl Taker {
    pub fn new(key: &[u8], peer: IpAddr) -> Option<Taker> {
        Some(Taker {
            seal: Seal::new(key)?,
            peer: luch_proto::addr::canonical(peer),
            last: None,
        })
    }

    fn newer(&self, seq: u32) -> bool {
        // Sequence numbers wrap: newer is within half the ring ahead.
        self.last
            .is_none_or(|l| seq != l && seq.wrapping_sub(l) < u32::MAX / 2)
    }

    fn open(&self, h: &Header, sealed: &[u8]) -> Option<Vec<u8>> {
        let mut frame = sealed.to_vec();
        self.seal.open(&h.to_bytes(), &mut frame).then_some(frame)
    }

    /// The frames a datagram from `from` brings, oldest first: copies of frames not had yet, then its own. Nothing
    /// from another address, of another kind, under another key, or had before.
    pub fn take(&mut self, from: IpAddr, datagram: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        if luch_proto::addr::canonical(from) != self.peer {
            return out;
        }
        let Some((h, rest)) = Header::parse(datagram) else {
            return out;
        };
        let len = h.len as usize;
        // A sound frame is one datagram; a codec-config packet (an OpusHead) is not sound.
        if h.kind != KIND_AUDIO
            || h.data_shards != 1
            || h.index != 0
            || h.flags & wire::F_CONFIG != 0
            || len < TAG
            || len > rest.len()
        {
            return out;
        }
        if h.flags & red::FLAG != 0 {
            let mut copies: Vec<(Header, &[u8])> = red::copies(datagram, HEADER + len).collect();
            copies.sort_by_key(|(c, _)| c.seq);
            for (c, sealed) in copies {
                if c.seq != h.seq && self.newer(c.seq) && h.seq.wrapping_sub(c.seq) <= red::MAX_BACK
                {
                    if let Some(frame) = self.open(&c, sealed) {
                        self.last = Some(c.seq);
                        out.push(frame);
                    }
                }
            }
        }
        if self.newer(h.seq) {
            if let Some(frame) = self.open(&h, &rest[..len]) {
                self.last = Some(h.seq);
                out.push(frame);
            }
        }
        out
    }
}

/// The sending end of one stream: seals each frame under its own sequence number and adds copies of earlier ones.
pub struct Giver {
    seal: Seal,
    seq: u32,
    sent: red::Sent,
}

impl Giver {
    pub fn new(key: &[u8], frame_ms: u32) -> Option<Giver> {
        Some(Giver {
            seal: Seal::new(key)?,
            seq: 0,
            sent: red::Sent::new(frame_ms),
        })
    }

    /// The datagram for one frame captured at `pts_us`.
    pub fn packet(&mut self, pts_us: u32, frame: &[u8]) -> Vec<u8> {
        let seq = self.seq;
        // One key seals 2^32 frames at most: 2.7 years of 20 ms ones. A call ends sooner.
        self.seq = self.seq.wrapping_add(1);
        let h = wire::header(
            KIND_AUDIO,
            red::FLAG,
            0,
            1,
            seq,
            pts_us,
            (frame.len() + TAG) as u32,
            0,
        );
        let mut pkt = Vec::with_capacity(red::MAX_DATAGRAM);
        pkt.extend_from_slice(&h);
        pkt.extend_from_slice(&self.seal.seal(&h, frame));
        self.sent.append(&mut pkt, seq);
        pkt
    }
}

/// The two GStreamer pipelines of a session, as `gst::parse::launch` reads them. `up` ends in an appsink `out`
/// giving the up stream's sound (Opus frames, or samples that are cut into frames here); `down` begins with an
/// appsrc `in` taking the down stream's frames.
pub struct Pipes {
    pub up: String,
    pub down: String,
}

/// Makes the pipelines for an up and a down format (the tests' in place of `Pipes::real`).
pub type MakePipes = fn(&Format, &Format) -> Pipes;

const OPUS_CAPS: &str = "audio/x-opus,rate=48000,channels=1,channel-mapping-family=0";

impl Pipes {
    /// The real ones: the default microphone and the default output, as a call's streams, sending `up` and
    /// playing `down`.
    pub fn real(up: &Format, down: &Format) -> Pipes {
        let props = |name: &str| {
            format!("stream-properties=\"props,media.role=phone,media.name=\\\"{name}\\\"\"")
        };
        Pipes {
            up: format!(
                "pulsesrc client-name=\"Luch call\" {} buffer-time=40000 latency-time=10000 \
                 ! audioconvert ! audioresample {}",
                props("Luch call: microphone"),
                Self::encode(up)
            ),
            down: format!(
                "{} ! pulsesink client-name=\"Luch call\" {} buffer-time=40000 latency-time=10000",
                Self::decode(down),
                props("Luch call: voice")
            ),
        }
    }

    /// The end of the up pipeline, after `audioconvert ! audioresample`: Opus as `call_voice` says it (48 kHz
    /// mono, a voice's bitrate), or S16LE mono samples at the format's rate.
    pub fn encode(f: &Format) -> String {
        const OUT: &str = "appsink name=out sync=false max-buffers=8 drop=true";
        if f.pcm {
            return format!(
                "! audio/x-raw,format=S16LE,rate={},channels=1,layout=interleaved ! {OUT}",
                f.rate
            );
        }
        format!(
            "! audio/x-raw,rate=48000,channels=1 \
             ! opusenc audio-type=voice frame-size={} bitrate=32000 bitrate-type=cbr ! {OUT}",
            f.frame_ms
        )
    }

    /// The beginning of the down pipeline, to `audioconvert ! audioresample`.
    pub fn decode(f: &Format) -> String {
        const IN: &str =
            "appsrc name=in is-live=true format=time do-timestamp=true max-bytes=65536";
        if f.pcm {
            return format!(
                "{IN} caps=\"audio/x-raw,format=S16LE,rate={},channels=1,layout=interleaved\" \
                 ! audioconvert ! audioresample",
                f.rate
            );
        }
        format!("{IN} caps=\"{OPUS_CAPS}\" ! opusdec plc=true ! audioconvert ! audioresample")
    }

    /// The GStreamer elements the real pipelines for `up` and `down` need that are not there.
    pub fn missing(up: &Format, down: &Format) -> Vec<&'static str> {
        let mut need = vec!["pulsesrc", "pulsesink", "appsrc", "appsink"];
        if !up.pcm {
            need.push("opusenc");
        }
        if !down.pcm {
            need.push("opusdec");
        }
        need.into_iter()
            .filter(|e| gst::ElementFactory::find(e).is_none())
            .collect()
    }
}

/// A running session: both pipelines and the thread that takes the down stream. Dropping it ends them.
pub struct Session {
    stop: Arc<AtomicBool>,
    up: gst::Element,
    pub(crate) down: gst::Element,
    taker: Option<std::thread::JoinHandle<()>>,
}

impl Session {
    /// Starts both streams on `sock` (this computer's port, as `call_voice` `start` named it): the down stream from
    /// `phone`'s address opened with `key`, the up stream (in the format `up`) to `phone` sealed with `key_up`.
    pub fn start(
        sock: UdpSocket,
        phone: SocketAddr,
        key: &[u8],
        key_up: &[u8],
        up_format: Format,
        pipes: &Pipes,
    ) -> Result<Session, String> {
        gst::init().map_err(|e| format!("GStreamer: {e}"))?;
        let mut taker = Taker::new(key, phone.ip()).ok_or("the phone's key is no key")?;
        let giver = Giver::new(key_up, up_format.frame_ms).ok_or("the phone's key is no key")?;
        // Samples come from the pipeline in lengths of its own: cut into the frames the phone was told of.
        let mut cut = up_format
            .pcm
            .then(|| (Chunker::new(up_format.frame_bytes()), 0u32));
        let launch = |desc: &str| {
            gst::parse::launch(desc).map_err(|e| format!("voice over Luch: no pipeline ({e})"))
        };
        let (up, down) = (launch(&pipes.up)?, launch(&pipes.down)?);
        let by_name = |p: &gst::Element, n: &str| {
            p.downcast_ref::<gst::Bin>()
                .and_then(|b| b.by_name(n))
                .ok_or_else(|| format!("voice over Luch: no {n} in the pipeline"))
        };
        let out = by_name(&up, "out")?
            .downcast::<gst_app::AppSink>()
            .map_err(|_| "voice over Luch: out is no appsink")?;
        let src = by_name(&down, "in")?
            .downcast::<gst_app::AppSrc>()
            .map_err(|_| "voice over Luch: in is no appsrc")?;
        sock.set_read_timeout(Some(Duration::from_millis(200)))
            .map_err(|e| format!("voice over Luch: {e}"))?;
        let send = sock
            .try_clone()
            .map_err(|e| format!("voice over Luch: {e}"))?;
        let giver = Mutex::new((giver, cut.take()));
        out.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let Some(buf) = sample.buffer() else {
                        return Ok(gst::FlowSuccess::Ok);
                    };
                    let Ok(map) = buf.map_readable() else {
                        return Ok(gst::FlowSuccess::Ok);
                    };
                    let mut g = giver.lock().unwrap_or_else(|e| e.into_inner());
                    let (giver, cut) = &mut *g;
                    // A datagram that does not go is a lost frame: the copies in the next ones stand in.
                    match cut {
                        None => {
                            let pts_us = buf.pts().map_or(0, |t| t.useconds()) as u32;
                            let _ = send.send_to(&giver.packet(pts_us, &map), phone);
                        }
                        Some((chunker, n)) => {
                            for frame in chunker.push(&map) {
                                let pts_us = n.wrapping_mul(up_format.frame_ms * 1000);
                                *n = n.wrapping_add(1);
                                let _ = send.send_to(&giver.packet(pts_us, &frame), phone);
                            }
                        }
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let taker = std::thread::Builder::new()
            .name("luch-call-voice".into())
            .spawn(move || {
                let mut buf = [0u8; 4096];
                while !stopped.load(Ordering::Relaxed) {
                    let Ok((n, from)) = sock.recv_from(&mut buf) else {
                        continue;
                    };
                    for frame in taker.take(from.ip(), &buf[..n]) {
                        if src.push_buffer(gst::Buffer::from_slice(frame)).is_err() {
                            return;
                        }
                    }
                }
            })
            .map_err(|e| format!("voice over Luch: {e}"))?;
        let session = Session {
            stop,
            up,
            down,
            taker: Some(taker),
        };
        for p in [&session.down, &session.up] {
            p.set_state(gst::State::Playing)
                .map_err(|e| format!("voice over Luch: the sound did not start ({e})"))?;
        }
        Ok(session)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.up.set_state(gst::State::Null);
        let _ = self.down.set_state(gst::State::Null);
        if let Some(t) = self.taker.take() {
            let _ = t.join();
        }
    }
}

/// A UDP socket for the down stream, in the family of `phone` and on the interface it is reached through.
pub fn socket(phone: IpAddr, ifname: Option<&str>) -> std::io::Result<UdpSocket> {
    let s = socket2::Socket::new(
        socket2::Domain::for_address(SocketAddr::new(phone, 0)),
        socket2::Type::DGRAM,
        None,
    )?;
    if let Some(i) = ifname {
        s.bind_device(Some(i.as_bytes()))?;
    }
    let any: SocketAddr = if phone.is_ipv4() {
        (std::net::Ipv4Addr::UNSPECIFIED, 0).into()
    } else {
        (std::net::Ipv6Addr::UNSPECIFIED, 0).into()
    };
    s.bind(&any.into())?;
    Ok(s.into())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub const KEY: [u8; 16] = [1; 16];
    pub const KEY_UP: [u8; 16] = [2; 16];
    const PHONE: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);

    #[test]
    fn a_frame_sealed_by_one_end_is_opened_by_the_other_once() {
        let mut phone = Giver::new(&KEY, 20).unwrap();
        let mut here = Taker::new(&KEY, PHONE).unwrap();
        let first = phone.packet(0, b"frame zero");
        assert_eq!(here.take(PHONE, &first), [b"frame zero".to_vec()]);
        // The same datagram again (a duplicate on the way) is nothing new.
        assert!(here.take(PHONE, &first).is_empty());
        let second = phone.packet(20_000, b"frame one");
        assert_eq!(here.take(PHONE, &second), [b"frame one".to_vec()]);
        // The plain bytes never travel.
        assert!(!first.windows(10).any(|w| w == b"frame zero"));
    }

    #[test]
    fn another_key_another_address_and_a_changed_packet_bring_nothing() {
        let mut phone = Giver::new(&KEY, 20).unwrap();
        let pkt = phone.packet(0, b"frame zero");
        // The up stream's key does not open the down stream.
        assert!(Taker::new(&KEY_UP, PHONE)
            .unwrap()
            .take(PHONE, &pkt)
            .is_empty());
        // Only the phone's address, the control connection's.
        let stranger: IpAddr = "192.0.2.7".parse().unwrap();
        assert!(Taker::new(&KEY, PHONE)
            .unwrap()
            .take(stranger, &pkt)
            .is_empty());
        // One bit changed, in the sound or in the header: not opened.
        for at in [HEADER + 2, 13] {
            let mut bad = pkt.clone();
            bad[at] ^= 1;
            assert!(
                Taker::new(&KEY, PHONE)
                    .unwrap()
                    .take(PHONE, &bad)
                    .is_empty(),
                "{at}"
            );
        }
        // Too short, a video packet, garbage: nothing, and no panic.
        let mut video = pkt.clone();
        video[0] = wire::KIND_VIDEO;
        for bad in [&pkt[..10], &video[..], &[0u8; 64][..], &pkt[..HEADER + 4]] {
            assert!(Taker::new(&KEY, PHONE).unwrap().take(PHONE, bad).is_empty());
        }
        // And an IPv4 peer seen as a mapped IPv6 address is the same peer.
        let mapped: IpAddr = "::ffff:127.0.0.1".parse().unwrap();
        assert_eq!(Taker::new(&KEY, PHONE).unwrap().take(mapped, &pkt).len(), 1);
    }

    #[test]
    fn a_lost_frame_is_taken_from_the_next_packets_copy_in_order() {
        let mut phone = Giver::new(&KEY, 20).unwrap();
        let mut here = Taker::new(&KEY, PHONE).unwrap();
        let p0 = phone.packet(0, b"zero");
        let _lost = phone.packet(20_000, b"one");
        let p2 = phone.packet(40_000, b"two");
        assert_eq!(here.take(PHONE, &p0), [b"zero".to_vec()]);
        assert_eq!(here.take(PHONE, &p2), [b"one".to_vec(), b"two".to_vec()]);
        // The copy of a frame already had is not given again.
        let p3 = phone.packet(60_000, b"three");
        assert_eq!(here.take(PHONE, &p3), [b"three".to_vec()]);
    }

    /// The phone's end, for the tests: takes the up stream and sends every frame back as the down stream. Gives
    /// its socket and the frames it took.
    pub fn echoing_phone(computer_port: u16) -> (UdpSocket, Arc<Mutex<Vec<Vec<u8>>>>) {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let (s, count) = (sock.try_clone().unwrap(), heard.clone());
        std::thread::spawn(move || {
            let mut up = Taker::new(&KEY_UP, PHONE).unwrap();
            let mut down = Giver::new(&KEY, FRAME_MS).unwrap();
            let mut buf = [0u8; 4096];
            let mut pts = 0u32;
            while let Ok((n, from)) = s.recv_from(&mut buf) {
                for frame in up.take(from.ip(), &buf[..n]) {
                    count.lock().unwrap().push(frame.clone());
                    let pkt = down.packet(pts, &frame);
                    pts = pts.wrapping_add(FRAME_MS * 1000);
                    let _ = s.send_to(&pkt, ("127.0.0.1", computer_port));
                }
            }
        });
        (sock, heard)
    }

    /// The test's microphone and speaker: a tone, and an appsink `heard` with what came down, as samples at the
    /// rate it came at (PCM is then heard as it was sent, byte for byte).
    pub fn test_pipes(up: &Format, down: &Format) -> Pipes {
        Pipes {
            up: format!(
                "audiotestsrc is-live=true wave=sine freq=440 ! audio/x-raw,rate=48000,channels=1 \
                 ! audioconvert ! audioresample {}",
                Pipes::encode(up)
            ),
            down: format!(
                "{} ! audio/x-raw,format=S16LE,rate={},channels=1 ! appsink name=heard sync=false",
                Pipes::decode(down),
                down.rate
            ),
        }
    }

    #[test]
    fn the_formats_that_can_travel_are_told_from_those_that_cannot() {
        assert_eq!(Format::of(&VoiceAudio::opus()), Some(Format::OPUS));
        assert_eq!(Format::of(&VoiceAudio::pcm()), Some(Format::PCM));
        assert_eq!(Format::OPUS.audio(), VoiceAudio::opus());
        assert_eq!(Format::PCM.audio(), VoiceAudio::pcm());
        assert_eq!(Format::PCM.frame_bytes(), 640);
        let pcm = |rate, frame_ms| VoiceAudio {
            codec: "audio/pcm".into(),
            rate: Some(rate),
            channels: Some(1),
            frame_ms: Some(frame_ms),
        };
        assert_eq!(Format::of(&pcm(16000, 10)).unwrap().frame_bytes(), 320);
        assert_eq!(Format::of(&pcm(48000, 10)).unwrap().frame_bytes(), 960);
        // 1920 bytes are no datagram; other rates and frames are not the protocol's.
        for no in [
            pcm(48000, 20),
            pcm(8000, 20),
            pcm(16000, 40),
            pcm(44100, 10),
        ] {
            assert_eq!(Format::of(&no), None, "{no:?}");
        }
        let stereo = VoiceAudio {
            channels: Some(2),
            ..VoiceAudio::pcm()
        };
        assert_eq!(Format::of(&stereo), None);
        let opus_16k = VoiceAudio {
            rate: Some(16000),
            ..VoiceAudio::opus()
        };
        assert_eq!(Format::of(&opus_16k), None);
        assert_eq!(Format::of(&VoiceAudio::default()), None);
        // A PCM frame with the copies of the two before it is still one datagram.
        let mut g = Giver::new(&KEY, 20).unwrap();
        for i in 0..4 {
            assert!(g.packet(i * 20_000, &[7u8; 960]).len() <= red::MAX_DATAGRAM);
        }
    }

    #[test]
    fn samples_are_cut_into_frames_of_one_length_and_none_is_lost() {
        let mut c = Chunker::new(640);
        let all: Vec<u8> = (0..2000u32).map(|i| (i % 251) as u8).collect();
        let mut frames = Vec::new();
        for part in [&all[..100], &all[100..700], &all[700..701], &all[701..2000]] {
            frames.extend(c.push(part));
        }
        assert_eq!(frames.len(), 3);
        assert!(frames.iter().all(|f| f.len() == 640));
        assert_eq!(frames.concat(), all[..1920]);
        // The rest waits for more.
        assert_eq!(c.push(&[0u8; 560]).concat()[..80], all[1920..]);
    }

    fn heard_sink(session: &Session) -> gst_app::AppSink {
        session
            .down
            .downcast_ref::<gst::Bin>()
            .unwrap()
            .by_name("heard")
            .unwrap()
            .downcast::<gst_app::AppSink>()
            .unwrap()
    }

    /// The whole path in PCM, as an Android phone carries it: the tone is resampled to 16 kHz and cut into 20 ms
    /// frames of 640 bytes, each sealed and sent up; the fake phone sends them back down, and what is played here
    /// is those samples, byte for byte.
    #[test]
    fn plain_samples_go_up_in_whole_frames_and_come_down_as_they_were_sent() {
        gst::init().unwrap();
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = sock.local_addr().unwrap().port();
        let (phone, sent_up) = echoing_phone(port);
        let session = Session::start(
            sock,
            phone.local_addr().unwrap(),
            &KEY,
            &KEY_UP,
            Format::PCM,
            &test_pipes(&Format::PCM, &Format::PCM),
        )
        .unwrap();
        let heard = heard_sink(&session);
        let mut down: Vec<u8> = Vec::new();
        let until = std::time::Instant::now() + Duration::from_secs(10);
        // A quarter of a second of 16 kHz samples.
        while down.len() < 8000 && std::time::Instant::now() < until {
            let Some(s) = heard.try_pull_sample(gst::ClockTime::from_mseconds(500)) else {
                continue;
            };
            down.extend_from_slice(&s.buffer().unwrap().map_readable().unwrap());
        }
        drop(session);
        assert!(down.len() >= 8000, "only {} bytes came down", down.len());
        let up = sent_up.lock().unwrap().clone();
        assert!(up.len() >= 12, "only {} frames went up", up.len());
        assert!(
            up.iter().all(|f| f.len() == 640),
            "a frame is not 20 ms of 16 kHz"
        );
        // What went up is the tone, not silence.
        let loud = |bytes: &[u8]| {
            bytes
                .iter()
                .step_by(2)
                .zip(bytes.iter().skip(1).step_by(2))
                .any(|(lo, hi)| i16::from_le_bytes([*lo, *hi]).unsigned_abs() > 1000)
        };
        assert!(loud(&up.concat()));
        // And what came down is what the phone sent, sample for sample (nothing is lost on the loopback).
        let sent = up.concat();
        let n = down.len().min(sent.len());
        assert!(n >= 8000);
        assert_eq!(down[..n], sent[..n]);
    }

    /// The whole path: a tone as the microphone is encoded, sealed with the up key and sent to the fake phone, which
    /// opens it and sends it back sealed with the down key; what is decoded here is sound, not silence.
    #[test]
    fn the_voice_goes_up_to_the_phone_and_comes_down_as_sound() {
        gst::init().unwrap();
        if gst::ElementFactory::find("opusenc").is_none()
            || gst::ElementFactory::find("opusdec").is_none()
        {
            std::eprintln!("no Opus in this GStreamer: the voice path is not tested here");
            return;
        }
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = sock.local_addr().unwrap().port();
        let (phone, sent_up) = echoing_phone(port);
        let session = Session::start(
            sock,
            phone.local_addr().unwrap(),
            &KEY,
            &KEY_UP,
            Format::OPUS,
            &test_pipes(&Format::OPUS, &Format::OPUS),
        )
        .unwrap();
        let heard = heard_sink(&session);
        let (mut samples, mut loud) = (0usize, false);
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while samples < 48_000 / 4 && std::time::Instant::now() < until {
            let Some(s) = heard.try_pull_sample(gst::ClockTime::from_mseconds(500)) else {
                continue;
            };
            let map = s.buffer().unwrap().map_readable().unwrap();
            samples += map.len() / 2;
            loud |= map
                .iter()
                .step_by(2)
                .zip(map.iter().skip(1).step_by(2))
                .any(|(lo, hi)| i16::from_le_bytes([*lo, *hi]).unsigned_abs() > 1000);
        }
        assert!(samples >= 48_000 / 4, "only {samples} samples came down");
        assert!(loud, "what came down is silence");
        assert!(sent_up.lock().unwrap().len() >= 10);
        drop(session);
    }
}
