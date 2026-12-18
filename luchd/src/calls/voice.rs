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
//! What is tested: the packets both ways (sealing, the two keys, redundant copies, the phone's address only) and the
//! whole path through GStreamer against a fake phone in this process, with a test tone for the microphone and an
//! appsink for the speaker. Not run: against a sound server, against a phone.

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
    crypt::{Seal, TAG},
    red,
    wire::{self, Header, HEADER, KIND_AUDIO},
};

/// Frames of the up stream, ms: what `call_voice` says.
pub const FRAME_MS: u32 = 20;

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
/// giving Opus frames; `down` begins with an appsrc `in` taking them.
pub struct Pipes {
    pub up: String,
    pub down: String,
}

const OPUS_CAPS: &str = "audio/x-opus,rate=48000,channels=1,channel-mapping-family=0";

impl Pipes {
    /// The real ones: the default microphone and the default output, as a call's streams.
    pub fn real() -> Pipes {
        let props = |name: &str| {
            format!("stream-properties=\"props,media.role=phone,media.name=\\\"{name}\\\"\"")
        };
        Pipes {
            up: format!(
                "pulsesrc client-name=\"Luch call\" {} buffer-time=40000 latency-time=10000 \
                 ! audioconvert ! audioresample ! audio/x-raw,rate=48000,channels=1 {}",
                props("Luch call: microphone"),
                Self::encode()
            ),
            down: format!(
                "{} ! pulsesink client-name=\"Luch call\" {} buffer-time=40000 latency-time=10000",
                Self::decode(),
                props("Luch call: voice")
            ),
        }
    }

    /// Opus as `call_voice` says it: 48 kHz mono, 20 ms frames, a voice's bitrate.
    pub fn encode() -> String {
        format!(
            "! opusenc audio-type=voice frame-size={FRAME_MS} bitrate=32000 bitrate-type=cbr \
             ! appsink name=out sync=false max-buffers=8 drop=true"
        )
    }

    pub fn decode() -> String {
        format!(
            "appsrc name=in is-live=true format=time do-timestamp=true max-bytes=65536 caps=\"{OPUS_CAPS}\" \
             ! opusdec plc=true ! audioconvert ! audioresample"
        )
    }

    /// The GStreamer elements the real pipelines need that are not there.
    pub fn missing() -> Vec<&'static str> {
        [
            "pulsesrc",
            "pulsesink",
            "opusenc",
            "opusdec",
            "appsrc",
            "appsink",
        ]
        .into_iter()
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
    /// `phone`'s address opened with `key`, the up stream to `phone` sealed with `key_up`.
    pub fn start(
        sock: UdpSocket,
        phone: SocketAddr,
        key: &[u8],
        key_up: &[u8],
        pipes: &Pipes,
    ) -> Result<Session, String> {
        gst::init().map_err(|e| format!("GStreamer: {e}"))?;
        let mut taker = Taker::new(key, phone.ip()).ok_or("the phone's key is no key")?;
        let giver = Giver::new(key_up, FRAME_MS).ok_or("the phone's key is no key")?;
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
        let giver = Mutex::new(giver);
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
                    let pts_us = buf.pts().map_or(0, |t| t.useconds()) as u32;
                    let pkt = giver
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .packet(pts_us, &map);
                    // A datagram that does not go is a lost frame: the copies in the next ones stand in.
                    let _ = send.send_to(&pkt, phone);
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let taker = std::thread::Builder::new()
            .name("luch-call-voice".into())
            .spawn(move || {
                let mut buf = [0u8; 2048];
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

    /// The phone's end, for the tests: takes the up stream and sends every frame back as the down stream.
    pub fn echoing_phone(computer_port: u16) -> (UdpSocket, Arc<Mutex<usize>>) {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let heard = Arc::new(Mutex::new(0usize));
        let (s, count) = (sock.try_clone().unwrap(), heard.clone());
        std::thread::spawn(move || {
            let mut up = Taker::new(&KEY_UP, PHONE).unwrap();
            let mut down = Giver::new(&KEY, FRAME_MS).unwrap();
            let mut buf = [0u8; 2048];
            let mut pts = 0u32;
            while let Ok((n, from)) = s.recv_from(&mut buf) {
                for frame in up.take(from.ip(), &buf[..n]) {
                    *count.lock().unwrap() += 1;
                    let pkt = down.packet(pts, &frame);
                    pts = pts.wrapping_add(FRAME_MS * 1000);
                    let _ = s.send_to(&pkt, ("127.0.0.1", computer_port));
                }
            }
        });
        (sock, heard)
    }

    /// The test's microphone and speaker: a tone, and an appsink `heard` with what was decoded.
    pub fn test_pipes() -> Pipes {
        Pipes {
            up: format!(
                "audiotestsrc is-live=true wave=sine freq=440 ! audio/x-raw,rate=48000,channels=1 {}",
                Pipes::encode()
            ),
            down: format!(
                "{} ! audio/x-raw,format=S16LE,rate=48000,channels=1 ! appsink name=heard sync=false",
                Pipes::decode()
            ),
        }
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
            &test_pipes(),
        )
        .unwrap();
        let heard = session
            .down
            .downcast_ref::<gst::Bin>()
            .unwrap()
            .by_name("heard")
            .unwrap()
            .downcast::<gst_app::AppSink>()
            .unwrap();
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
        assert!(*sent_up.lock().unwrap() >= 10);
        drop(session);
    }
}
