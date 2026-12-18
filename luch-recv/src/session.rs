//! One session (PROTOCOL.md 4 and 4d): the UDP sockets the `ready` names, bound to the interface the sender's control
//! connection came in on, the threads that read them, open sealed frames and feed the players, and the stats that
//! go back once a second. Dropping it ends all of that.

use crate::input;
use crate::media::{self, AudioOut, Media, VideoOut};
use crate::no_picture::Watch;
use luch_proto::{
    crypt::Seal,
    fec, red,
    repair::Mode,
    wire::{self, Header, F_CONFIG, HEADER, KIND_AUDIO},
};
use serde_json::{json, Value};
use socket2::{Domain, SockRef, Socket, Type};
use std::{
    net::{IpAddr, SocketAddr, UdpSocket},
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tokio::sync::mpsc::UnboundedSender;

/// Lines to the sender's control connection.
pub type Out = UnboundedSender<String>;

pub fn line(v: Value) -> String {
    luch_proto::control::line(&v)
}

/// The video and sound ports a firewall can be told about: 47802 and 47803; any free port when those are taken.
pub const VIDEO_PORT: u16 = 47802;
pub const AUDIO_PORT: u16 = 47803;

/// The interface a connection's own address is on: by its scope id when it has one (a link-local IPv6 address, the
/// same on several interfaces), else the interface that has `ip`.
pub fn ifname_at(ip: IpAddr, scope: u32) -> Option<String> {
    if scope != 0 {
        let mut buf = [0 as libc::c_char; libc::IF_NAMESIZE];
        // SAFETY: if_indextoname writes at most IF_NAMESIZE bytes, NUL-terminated, into buf.
        let named = unsafe { libc::if_indextoname(scope, buf.as_mut_ptr()) };
        if !named.is_null() {
            // SAFETY: buf holds the NUL-terminated name just written.
            return Some(
                unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    ifname_of(ip)
}

/// The interface that has `ip`, by name: what sockets for a peer reached through it are pinned to (section 2).
pub fn ifname_of(ip: IpAddr) -> Option<String> {
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills `list` with a linked list freed below; nothing outlives it.
    unsafe {
        if libc::getifaddrs(&mut list) != 0 {
            return None;
        }
        let mut cur = list;
        let mut found = None;
        while !cur.is_null() {
            let a = (*cur).ifa_addr;
            let here = if a.is_null() {
                None
            } else if (*a).sa_family as i32 == libc::AF_INET {
                let sin = &*(a as *const libc::sockaddr_in);
                Some(IpAddr::from(std::net::Ipv4Addr::from(u32::from_be(
                    sin.sin_addr.s_addr,
                ))))
            } else if (*a).sa_family as i32 == libc::AF_INET6 {
                let sin6 = &*(a as *const libc::sockaddr_in6);
                Some(IpAddr::from(sin6.sin6_addr.s6_addr))
            } else {
                None
            };
            if let Some(addr) = here {
                if addr == ip {
                    found = Some(
                        std::ffi::CStr::from_ptr((*cur).ifa_name)
                            .to_string_lossy()
                            .into_owned(),
                    );
                    break;
                }
            }
            cur = (*cur).ifa_next;
        }
        libc::freeifaddrs(list);
        found
    }
}

/// DSCP EF (46) in the TOS byte: what the receiver sends back (input) goes in Wi-Fi's voice queue.
pub const INPUT_TOS: u32 = 46 << 2;

/// The video socket. The window's input goes back on it, marked EF for Wi-Fi's voice queue as the Mac and Android
/// receivers send it; the mark is a wish, the session goes on without it.
fn video_udp(local: IpAddr, scope: u32) -> std::io::Result<UdpSocket> {
    let s = udp(local, scope, VIDEO_PORT)?;
    let _ = if local.is_ipv4() {
        SockRef::from(&s).set_tos_v4(INPUT_TOS)
    } else {
        SockRef::from(&s).set_tclass_v6(INPUT_TOS)
    };
    Ok(s)
}

/// A UDP socket on `local` (the address the sender reached this computer at), pinned to its interface when the
/// kernel lets an unprivileged process do that (Linux 5.7 and later): a VPN's routes never decide where it listens.
/// An IPv6 one in its family, a link-local one with the scope id of the control connection's (PROTOCOL.md 2, 4: IPv6
/// control, IPv6 media).
fn udp(local: IpAddr, scope: u32, preferred: u16) -> std::io::Result<UdpSocket> {
    let dev = ifname_at(local, scope).filter(|n| n != "lo");
    let at = |port: u16| match local {
        IpAddr::V6(a) => SocketAddr::V6(std::net::SocketAddrV6::new(a, port, 0, scope)),
        v4 => SocketAddr::new(v4, port),
    };
    let bind = |port: u16| -> std::io::Result<Socket> {
        let s = Socket::new(Domain::for_address(at(port)), Type::DGRAM, None)?;
        let _ = s.set_recv_buffer_size(4 << 20);
        if let Some(d) = &dev {
            let _ = s.bind_device(Some(d.as_bytes()));
        }
        s.bind(&at(port).into())?;
        Ok(s)
    };
    let s = bind(preferred).or_else(|_| bind(0))?;
    s.set_read_timeout(Some(Duration::from_millis(100)))?;
    Ok(s.into())
}

/// What a session needs from its connection.
pub struct Params {
    pub out: Out,
    pub sender: String,
    /// Media is taken only from the control connection's address (section 4).
    pub peer: IpAddr,
    /// Where the sender reached this computer: the sockets listen there.
    pub local: IpAddr,
    /// The scope id of `local` when it is a link-local IPv6 address, else 0.
    pub scope: u32,
    /// The session's media key over TLS: every frame comes sealed.
    pub key: Option<[u8; luch_proto::crypt::KEY]>,
    pub media: std::sync::Arc<dyn Media>,
    /// The sender said "input" in its hello's `want`: the window's keys, mouse and touch may ask to control it.
    pub wants_input: bool,
    pub prompt: std::sync::Arc<dyn crate::desktop::Prompt>,
    /// The receiver's place for "no picture" words.
    pub no_picture: Arc<crate::no_picture::Slot>,
}

pub struct Session {
    stop: Arc<AtomicBool>,
    /// Still running: false once the receiver ended it itself (its window closed).
    alive: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    pub video_port: u16,
    pub audio_port: u16,
    /// The window's input, when there is a picture.
    input: Option<Arc<input::Shared>>,
    key: Option<[u8; luch_proto::crypt::KEY]>,
    /// Sound and no picture (PROTOCOL.md 4): the counts and the judge.
    watch: Arc<Watch>,
    /// For the end's line: who, and "mirror" or "audio".
    sender: String,
    mode: &'static str,
    /// The sound's numbers, for the end's line.
    sound: Arc<AudioStats>,
}

impl Session {
    /// The sender's `sender_stats`: what its capture shows, for the judge of a missing picture.
    pub fn sender_stats(&self, v: &Value) {
        self.watch.sender_stats(v);
    }

    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    /// The sender's `input` message: its grant, a no, or control taken back.
    pub fn input(&self, v: &Value) {
        if let Some(i) = &self.input {
            i.answer(v, self.key.as_ref().map(|k| &k[..]));
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Each thread notices within its 100 ms read timeout; waiting frees the ports for the next session.
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        eprintln!(
            "[luch-recv] {}: {} ended: {}",
            self.sender,
            self.mode,
            self.watch.counts()
        );
        // How the sound's repair fared (docs/audio.md): one line, read when a test of copies against the code failed.
        let detail = self.sound.detail.lock().unwrap().clone();
        if let Some(line) = luch_proto::repair::summary(&Value::Null, &detail) {
            eprintln!("[luch-recv] {}: sound: {line}", self.sender);
        }
        // The players ended with their threads: what they freed goes back to the system.
        give_back_memory();
    }
}

/// glibc keeps memory freed by a thread in that thread's arena for the next allocation: after a few 1080p sessions,
/// some 90 MB of a decoder's pictures, held while no session runs, maybe for hours. This returns it to the kernel.
fn give_back_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim only gives free pages of the allocator's own heaps back; nothing in use is touched.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// What the sound thread tells the stats.
#[derive(Default)]
struct AudioStats {
    latency_ms: AtomicU32,
    lost: AtomicU32,
    /// Frames handed to the audio device.
    decoded: AtomicU32,
    /// The playout's numbers (`audio` in the stats), refreshed each second.
    detail: std::sync::Mutex<Value>,
}

/// What the sound thread counts of the packets as they come: how the sound is protected and what each way of repair
/// brought (PROTOCOL.md 4, "Sound stats").
struct Repairs {
    /// What `start` said (None: an older sender, which says nothing), and whether any packet carried copies.
    said: Option<Mode>,
    copies_seen: bool,
    frame_ms: f64,
    /// Sound frames that came in their own packets, those of the sequence so far that did not, and the datagrams'
    /// bytes.
    frames: u32,
    lost: u32,
    bytes: u64,
    /// Repair symbols that came, and frames the code brought back (played or not).
    symbols: u32,
    recovered: u32,
}

impl Repairs {
    fn new(said: Option<Mode>, frame_ms: f64) -> Repairs {
        Repairs {
            said,
            copies_seen: false,
            frame_ms,
            frames: 0,
            lost: 0,
            bytes: 0,
            symbols: 0,
            recovered: 0,
        }
    }

    /// The mode in use: what `start` said, else what the packets carry.
    fn mode(&self) -> Mode {
        self.said.unwrap_or(if self.copies_seen {
            Mode::Copies
        } else {
            Mode::None
        })
    }
}

/// The stats' `audio`: the playout's counts since the start and its latency over the last 2 s (docs/audio.md), and
/// how the repair fares.
fn audio_detail(s: &crate::playout::Stats, r: &Repairs) -> Value {
    let mode = r.mode();
    let mut v = json!({
        "underruns": s.underruns, "overflow_dropped": s.overflow_dropped, "accelerated": s.accelerated, "plc": s.plc, "stretched": s.stretched, "late": s.late,
        "repaired": s.repaired,
        "dropped": s.dropped, "repeated": s.repeated, "resyncs": s.resyncs,
        "target_ms": round1(s.target_ms), "jitter_ms": round1(s.jitter_ms),
        "audio_ms_p50": round1(s.audio_ms_at(0.5)), "audio_ms_p99": round1(s.audio_ms_at(0.99)),
        "repair": mode.name(),
        "frames": r.frames, "frames_lost": r.lost,
        "bytes_per_packet": round1(r.bytes as f64 / r.frames.max(1) as f64),
        "repaired_copy": s.repaired - s.repaired_code, "repaired_code": s.repaired_code,
        "code_symbols": r.symbols, "code_recovered": r.recovered,
        "concealed_ms": s.concealed_ms.round() as u64, "stretched_ms": s.stretched_ms.round() as u64,
        "lag_ms_p50": s.lag_ms_at(0.5) as u64, "lag_ms_p95": s.lag_ms_at(0.95) as u64,
    });
    if let Mode::Code {
        window, repairs, ..
    } = mode
    {
        v["repair_window"] = json!(window);
        v["repair_repairs"] = json!(repairs);
        v["repair_wait_ms"] = json!(round1(mode.wait_us(r.frame_ms) as f64 / 1000.0));
    }
    v
}

impl Session {
    /// Starts what `start` asks for: mirroring (`video`, maybe `audio`) or sound only (`"mode":"audio"`).
    pub fn start(msg: &Value, p: Params) -> Result<Session, String> {
        let mode = match msg["mode"].as_str().unwrap_or("mirror") {
            "mirror" => "mirror",
            "audio" => "audio",
            other => return Err(format!("mode {other} not supported")),
        };
        let audio_msg = msg["audio"].as_object();
        if mode == "audio" && audio_msg.is_none() {
            return Err("mode audio needs an audio block".into());
        }
        let video = if mode == "mirror" {
            let codec = msg["video"]["codec"].as_str().unwrap_or("video/avc");
            Some(p.media.video(codec, msg, &p.sender)?)
        } else {
            None
        };
        // How the sound is protected (PROTOCOL.md 4, audio): said only by a sender that read `hw.audio_code` here.
        let repair = Mode::of_start(&msg["audio"]);
        let audio_frame_ms = msg["audio"]["frame_ms"].as_f64().unwrap_or(5.0);
        let audio = match audio_msg {
            Some(a) => {
                let codec = a.get("codec").and_then(Value::as_str).unwrap_or("");
                if codec != media::OPUS && codec != media::PCM {
                    return Err(format!("no decoder for {codec}"));
                }
                let rate = a.get("rate").and_then(Value::as_u64).unwrap_or(48_000) as u32;
                let ch = a.get("channels").and_then(Value::as_u64).unwrap_or(2) as u32;
                // The sender's frame length (PROTOCOL.md 4, audio): Mac senders send 20 ms, luchd 5 ms.
                let frame_ms = a.get("frame_ms").and_then(Value::as_f64).unwrap_or(5.0);
                Some(
                    p.media
                        .audio(codec, rate, ch.clamp(1, 2), frame_ms, &p.sender)?,
                )
            }
            None => None,
        };
        let vsock = video_udp(p.local, p.scope).map_err(|e| e.to_string())?;
        let asock = udp(p.local, p.scope, AUDIO_PORT).map_err(|e| e.to_string())?;
        let ports = (
            vsock.local_addr().map_err(|e| e.to_string())?.port(),
            asock.local_addr().map_err(|e| e.to_string())?.port(),
        );
        eprintln!(
            "[luch-recv] {}: {mode}{}{}{}{} on {}:{}/{}",
            p.sender,
            match &video {
                Some(_) => format!(
                    " {} {}x{} at {} fps",
                    msg["video"]["codec"].as_str().unwrap_or("video/avc"),
                    msg["video"]["width"],
                    msg["video"]["height"],
                    msg["video"]["fps"]
                ),
                None => String::new(),
            },
            match (&audio, msg["audio"]["codec"].as_str()) {
                (Some(_), Some(media::PCM)) => ", PCM sound",
                (Some(_), _) => ", Opus sound",
                _ => "",
            },
            match (&audio, repair) {
                (Some(_), Some(m)) => format!(" (repair {})", m.word()),
                _ => String::new(),
            },
            if p.key.is_some() { ", sealed" } else { "" },
            p.local,
            ports.0,
            ports.1
        );
        let stop = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let seal = |k: &Option<[u8; 16]>| k.as_ref().and_then(|k| Seal::new(k));
        let astats = Arc::new(AudioStats::default());
        let sound_stats = astats.clone();
        let has_video = video.is_some();
        let watch = Arc::new(Watch::new(
            p.no_picture.clone(),
            &p.sender,
            p.prompt.clone(),
        ));
        let mut threads = Vec::new();
        {
            let (stop, alive, out, astats) =
                (stop.clone(), alive.clone(), p.out.clone(), astats.clone());
            let w = watch.clone();
            let (peer, s) = (p.peer, seal(&p.key));
            threads.push(
                std::thread::Builder::new()
                    .name("luch-recv-audio".into())
                    .spawn(move || {
                        sound(
                            asock,
                            audio,
                            Repairs::new(repair, audio_frame_ms),
                            peer,
                            s,
                            &astats,
                            &w,
                            if has_video { None } else { Some(&out) },
                            &stop,
                            &alive,
                        )
                    })
                    .map_err(|e| e.to_string())?,
            );
        }
        let mut shared_input = None;
        if let Some(v) = video {
            // The window's keys, mouse and touch go back on the video socket, to where the video comes from.
            let shared = Arc::new(input::Shared::default());
            let (tx, navs) = std::sync::mpsc::channel();
            v.navigation(tx);
            let isock = vsock.try_clone().map_err(|e| e.to_string())?;
            {
                let (stop, out, shared) = (stop.clone(), p.out.clone(), shared.clone());
                let (wanted, sender, prompt) = (p.wants_input, p.sender.clone(), p.prompt.clone());
                threads.push(
                    std::thread::Builder::new()
                        .name("luch-recv-input".into())
                        .spawn(move || {
                            input::run(navs, shared, isock, out, wanted, sender, prompt, &stop)
                        })
                        .map_err(|e| e.to_string())?,
                );
            }
            let (stop, alive, out) = (stop.clone(), alive.clone(), p.out.clone());
            let (peer, s, from, w) = (p.peer, seal(&p.key), shared.clone(), watch.clone());
            threads.push(
                std::thread::Builder::new()
                    .name("luch-recv-video".into())
                    .spawn(move || {
                        picture(vsock, v, peer, s, out, &astats, &w, &from, &stop, &alive)
                    })
                    .map_err(|e| e.to_string())?,
            );
            shared_input = Some(shared);
        }
        Ok(Session {
            stop,
            alive,
            threads,
            video_port: ports.0,
            audio_port: ports.1,
            input: shared_input,
            key: p.key,
            watch,
            sender: p.sender,
            mode,
            sound: sound_stats,
        })
    }
}

/// The receiver ends the session itself: the sender is told why, and the threads stop.
fn end(out: &Out, reason: &str, alive: &AtomicBool) {
    if alive.swap(false, Ordering::Relaxed) {
        eprintln!("[luch-recv] session ended here: {reason}");
        let _ = out.send(line(
            json!({"t": "stop", "by": "receiver", "reason": reason}),
        ));
    }
}

/// From the sender only: anything from another address is dropped unread.
fn from_peer(from: &SocketAddr, peer: IpAddr) -> bool {
    let (from, peer) = (
        luch_proto::addr::canonical(from.ip()),
        luch_proto::addr::canonical(peer),
    );
    from == peer || (peer.is_loopback() && from.is_loopback())
}

/// Stats once a second (PROTOCOL.md 4): what was decoded and shown, how long it took, what was lost.
struct Tick {
    at: Instant,
    shown_before: u32,
    timed_before: u32,
    latency_before: u64,
    host_sum: u64,
    frames: u32,
}

impl Tick {
    fn new() -> Tick {
        Tick {
            at: Instant::now(),
            shown_before: 0,
            timed_before: 0,
            latency_before: 0,
            host_sum: 0,
            frames: 0,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn picture(
    sock: UdpSocket,
    player: Box<dyn VideoOut>,
    peer: IpAddr,
    seal: Option<Seal>,
    out: Out,
    astats: &AudioStats,
    watch: &Watch,
    input: &input::Shared,
    stop: &AtomicBool,
    alive: &AtomicBool,
) {
    let debug = std::env::var_os("LUCH_RECV_DEBUG").is_some();
    let mut asm = match seal {
        Some(s) => wire::Assembler::sealed(Box::new(move |h: &Header, f: &mut Vec<u8>| {
            s.open(&h.to_bytes(), f)
        })),
        None => wire::Assembler::new(),
    };
    let mut buf = vec![0u8; 2048];
    let mut tick = Tick::new();
    let mut shown_seq = 0u32;
    let mut asked_decoder_keyframe = None;
    let mut pushed = 0u64;
    while !stop.load(Ordering::Relaxed) && alive.load(Ordering::Relaxed) {
        if let Ok((n, from)) = sock.recv_from(&mut buf) {
            // Counted as it reached the socket, from any address (PROTOCOL.md 4, "When sound comes and no picture").
            watch.video(from);
            if !from_peer(&from, peer) {
                continue;
            }
            input.video_from(from);
            if debug {
                eprintln!("[luch-recv] video packet {n} bytes");
            }
            if let Some((h, data)) = Header::parse(&buf[..n]) {
                let r = asm.push(&h, data);
                if let Some(f) = r.frame {
                    player.push(&f.data, f.pts_us);
                    pushed += 1;
                    tick.frames += 1;
                    tick.host_sum += f.host as u64;
                    shown_seq = f.seq;
                }
                if r.want_keyframe {
                    let _ = out.send(line(json!({"t": "keyframe"})));
                }
            }
        }
        if asm.retry_keyframe(300) {
            let _ = out.send(line(json!({"t": "keyframe"})));
        }
        // The decoder itself waits for one (a GPU decoder given up mid-stream for the processor's): asked again
        // every 300 ms until it has it.
        if player.wants_keyframe()
            && asked_decoder_keyframe
                .is_none_or(|t: Instant| t.elapsed() >= Duration::from_millis(300))
        {
            let _ = out.send(line(json!({"t": "keyframe"})));
            asked_decoder_keyframe = Some(Instant::now());
        }
        if let Some((e, from_sink)) = player.error() {
            eprintln!("[luch-recv] picture: {e}");
            // A window closed by its person is no failure.
            if !from_sink {
                luch_proto::crash::error("picture", &e);
            }
            end(
                &out,
                if from_sink {
                    "screen_closed"
                } else {
                    "decoder_failed"
                },
                alive,
            );
            break;
        }
        if tick.at.elapsed() >= Duration::from_secs(1) {
            watch.tick();
            watch.picture_counts(
                pushed,
                (asm.lost + astats.lost.load(Ordering::Relaxed)) as u64,
            );
            let shown = player.shown().frames.load(Ordering::Relaxed);
            let lat = player.shown().latency_us.load(Ordering::Relaxed);
            let n = shown.wrapping_sub(tick.shown_before);
            // Averaged over the frames that kept their timestamp: one without tells nothing of how long it took.
            let timed = player.shown().timed.load(Ordering::Relaxed);
            let decode_ms = match timed.wrapping_sub(tick.timed_before) {
                0 => 0.0,
                t => (lat - tick.latency_before) as f64 / t as f64 / 1000.0,
            };
            let host_ms = if tick.frames == 0 {
                0.0
            } else {
                tick.host_sum as f64 / tick.frames as f64 / 10.0
            };
            let secs = tick.at.elapsed().as_secs_f64();
            let _ = out.send(line(json!({
                "t": "stats", "decode_ms": round1(decode_ms), "host_ms": round1(host_ms),
                "fps": (n as f64 / secs).round() as u32, "lost": asm.lost + astats.lost.load(Ordering::Relaxed),
                "dropped": tick.frames.saturating_sub(n), "shown_seq": shown_seq,
                "decoder": player.shown().decoder.lock().unwrap().clone(),
                "audio_latency_ms": astats.latency_ms.load(Ordering::Relaxed), "video_hold_ms": 0,
                "audio_decoded": astats.decoded.load(Ordering::Relaxed),
                "audio": astats.detail.lock().unwrap().clone()
            })));
            tick = Tick {
                shown_before: shown,
                timed_before: timed,
                latency_before: lat,
                ..Tick::new()
            };
        }
    } // For the end's line: what came to the last.
    watch.picture_counts(
        pushed,
        (asm.lost + astats.lost.load(Ordering::Relaxed)) as u64,
    );
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// The sound: one Opus packet or PCM frame a datagram, sealed as a frame of its own over TLS; Opus's config packet
/// carries OpusHead.
/// Without a picture (sound only) it sends the stats itself. With no `audio` in `start` the port is only held open.
#[allow(clippy::too_many_arguments)]
fn sound(
    sock: UdpSocket,
    player: Option<Box<dyn AudioOut>>,
    mut count: Repairs,
    peer: IpAddr,
    seal: Option<Seal>,
    stats: &AudioStats,
    watch: &Watch,
    out: Option<&Out>,
    stop: &AtomicBool,
    alive: &AtomicBool,
) {
    let mut buf = vec![0u8; 2048];
    let (mut seal_failed, mut got, mut span) = (0u32, 0u32, None::<(u32, u32)>);
    let mut tick = Instant::now();
    let mut packets = 0u32;
    // The code's side (PROTOCOL.md 4, audio, "The code"): made with the first packet that carries symbols, for the
    // window `start` said (the longest this receiver takes, if it said none); and how long the playout waits.
    let mut code: Option<fec::Decoder> = None;
    let window = match count.said {
        Some(Mode::Code { window, .. }) => window,
        _ => fec::MAX_WINDOW,
    };
    let wait_us = match count.said {
        Some(m @ Mode::Code { .. }) => m.wait_us(count.frame_ms),
        _ => (count.frame_ms * 1000.0) as i64,
    } as i32;
    luch_proto::crash::set_tag("audio_repair", &count.mode().word());
    while !stop.load(Ordering::Relaxed) && alive.load(Ordering::Relaxed) {
        // Each second, packets or not (the counts go on while the network is silent).
        if let (true, Some(p)) = (tick.elapsed() >= Duration::from_secs(1), &player) {
            let a = p.stats();
            // The sound trails its arrival by this much: the jitter buffer, and the device's buffer after it.
            stats
                .latency_ms
                .store(a.audio_ms_at(0.5).round() as u32, Ordering::Relaxed);
            stats
                .decoded
                .store(p.shown().frames.load(Ordering::Relaxed), Ordering::Relaxed);
            let detail = audio_detail(&a, &count);
            // An error reported from now on says how the sound fared (docs/crash-reports.md).
            if let Some(line) = luch_proto::repair::summary(&Value::Null, &detail) {
                luch_proto::crash::set_extra("sound", &line);
            }
            *stats.detail.lock().unwrap() = detail;
            if let Some(o) = out {
                let _ = o.send(line(json!({
                    "t": "stats", "decode_ms": 0.0, "host_ms": 0.0, "fps": 0,
                    "lost": stats.lost.load(Ordering::Relaxed), "dropped": 0, "shown_seq": 0,
                    "decoder": p.shown().decoder.lock().unwrap().clone(), "packets": packets,
                    "audio_decoded": p.shown().frames.load(Ordering::Relaxed),
                    "audio_latency_ms": stats.latency_ms.load(Ordering::Relaxed), "video_hold_ms": 0,
                    "audio": stats.detail.lock().unwrap().clone()
                })));
            }
            (tick, packets) = (Instant::now(), 0);
        }
        let Ok((n, from)) = sock.recv_from(&mut buf) else {
            if let Some(p) = &player {
                if let Some((e, _)) = p.error() {
                    eprintln!("[luch-recv] sound: {e}");
                    luch_proto::crash::error("sound", &e);
                    if let Some(o) = out {
                        end(o, "decoder_failed", alive);
                    }
                    break;
                }
            }
            continue;
        };
        let (Some(p), true) = (&player, from_peer(&from, peer)) else {
            continue;
        };
        let Some((h, data)) = Header::parse(&buf[..n]) else {
            continue;
        };
        if h.kind != KIND_AUDIO || h.data_shards != 1 {
            continue;
        }
        watch.audio();
        let mut frame = data[..data.len().min(h.len as usize)].to_vec();
        if let Some(s) = &seal {
            if !s.open(&h.to_bytes(), &mut frame) {
                seal_failed += 1;
                continue;
            }
        }
        if h.flags & F_CONFIG != 0 {
            p.config(&frame);
            continue;
        }
        // Frames the network lost: those of the sequence so far that never came (late ones came). Order and
        // lateness are the playout's, which conceals what is missing when it is due.
        let (first, top) = span.get_or_insert((h.seq, h.seq));
        if h.seq.wrapping_sub(*top) < u32::MAX / 2 {
            *top = h.seq;
        }
        got += 1;
        let lost = (top.wrapping_sub(*first) + 1).saturating_sub(got);
        (count.frames, count.lost) = (got, lost);
        count.bytes += n as u64;
        p.push(h.seq, h.pts_us, &frame);
        // Repair symbols of the sliding-window code (PROTOCOL.md 4, audio): with this frame's datagram as it came
        // (it opened, so it is the sender's), they may bring earlier frames back, each the datagram it was sent as:
        // opened with its own header, as a copy is, and played in its place.
        let own = HEADER + h.len as usize;
        if h.flags & fec::FLAG != 0 && own <= n {
            let symbols = fec::repairs(&buf[..n], own, h.seq);
            count.symbols += symbols.len() as u32;
            let dec = code.get_or_insert_with(|| fec::Decoder::new(window as usize));
            for (seq, datagram) in dec.packet(h.seq, &buf[..own], &symbols) {
                let Some((c, body)) = fec::recovered(seq, &datagram) else {
                    continue;
                };
                let mut back = body.to_vec();
                if seal
                    .as_ref()
                    .is_some_and(|s| !s.open(&c.to_bytes(), &mut back))
                {
                    continue;
                }
                count.recovered += 1;
                p.push_code(c.seq, c.pts_us, &back, wait_us);
            }
        }
        // Copies of earlier frames (PROTOCOL.md 4, audio), each sealed under its own header: in the place of any
        // that has not come.
        if h.flags & red::FLAG != 0 {
            count.copies_seen = true;
            for (c, body) in red::copies(&buf[..n], HEADER + h.len as usize) {
                let back = h.seq.wrapping_sub(c.seq);
                if back == 0 || back > red::MAX_BACK {
                    continue;
                }
                let mut copy = body.to_vec();
                if seal
                    .as_ref()
                    .is_some_and(|s| !s.open(&c.to_bytes(), &mut copy))
                {
                    continue;
                }
                p.push_copy(
                    c.seq,
                    c.pts_us,
                    &copy,
                    h.pts_us.wrapping_sub(c.pts_us) as i32,
                );
            }
        }
        packets += 1;
        stats.lost.store(lost + seal_failed, Ordering::Relaxed);
    }
    // For the end's line: the numbers as they stood at the last packet, not at the last whole second.
    if let Some(p) = &player {
        *stats.detail.lock().unwrap() = audio_detail(&p.stats(), &count);
    }
    luch_proto::crash::set_extra("sound", "");
}

#[cfg(test)]
mod net_tests {
    use super::*;

    /// A link-local address is on the interface its scope id names, not the first one that has the same address.
    #[test]
    fn the_interface_is_the_scopes() {
        let lo = std::ffi::CString::new("lo").unwrap();
        // SAFETY: a plain lookup by a valid C string.
        let index = unsafe { libc::if_nametoindex(lo.as_ptr()) };
        assert_eq!(
            ifname_at("fe80::1".parse().unwrap(), index).as_deref(),
            Some("lo")
        );
        assert_eq!(
            ifname_at("127.0.0.1".parse().unwrap(), 0).as_deref(),
            Some("lo")
        );
    }

    /// The video socket the input goes back on carries EF.
    #[test]
    fn input_goes_back_marked_ef() {
        let s = video_udp(IpAddr::from([127, 0, 0, 1]), 0).unwrap();
        assert_eq!(SockRef::from(&s).tos_v4().unwrap(), 0xB8);
    }

    /// Media is taken from the control connection's address alone, in its family (PROTOCOL.md 4): an IPv4 one said
    /// as IPv4-mapped is the same; another address, or the other family, is not.
    #[test]
    fn media_only_from_the_control_address() {
        let from = |a: &str| a.parse::<SocketAddr>().unwrap();
        let ip = |a: &str| a.parse::<IpAddr>().unwrap();
        assert!(from_peer(&from("192.168.1.5:9"), ip("::ffff:192.168.1.5")));
        assert!(from_peer(
            &from("[::ffff:192.168.1.5]:9"),
            ip("192.168.1.5")
        ));
        assert!(from_peer(&from("[2001:db8::5]:9"), ip("2001:db8::5")));
        assert!(!from_peer(&from("[2001:db8::6]:9"), ip("2001:db8::5")));
        assert!(!from_peer(&from("192.168.1.6:9"), ip("192.168.1.5")));
        if std::net::UdpSocket::bind("[::1]:0").is_ok() {
            // The sockets are of the control connection's family.
            let s = video_udp(ip("::1"), 0).unwrap();
            assert!(s.local_addr().unwrap().is_ipv6());
        }
    }
}
