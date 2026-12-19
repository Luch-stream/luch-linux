//! From linauto (https://github.com/masterxq/linauto, crates/linauto-session/src/stream.rs, 0.6.0), GPL-3.0-or-later,
//! as it is but for the log lines; the compositor there is the picture source here (car/video.rs).
//!
//! Flow control of the video stream towards the car.
//!
//! The car accepts a fixed number of unacknowledged units (codec
//! configuration and pictures). The compositor produces a picture only with
//! a credit from the session; units that do not fit yet wait in a short
//! queue here.
//!
//! Units go out only while the car grants projected video focus: a head
//! unit discards what arrives before its focus notification without
//! acknowledging it. The phone asks for the focus when the stream starts;
//! cars that grant it on their own are answered the same way. Head units
//! reset their decoder while they show their own screen: on the way back
//! the stream starts over with the codec configuration and a keyframe.
//!
//! The parameter sets (SPS/PPS) travel only as codec configuration, the
//! media data units carry the pictures alone, as from an Android encoder.
//! Some head units take a data unit that starts with an SPS for codec
//! configuration and never show the picture in it.
//!
//! A car that does not acknowledge is waited for; the stream is not started
//! over behind its back. A compositor that makes no pictures while the car
//! has room for them is replaced ([`VideoStream::source_silent`]).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use linauto_ipc::ToCompositor;
use linauto_protocol::ids::video_focus;
use linauto_protocol::phone::PhoneSession;
use linauto_protocol::Error;

/// Longest time without a picture from the compositor while the car has
/// room for one. With credit the compositor makes a picture at least every
/// second; opening its encoder again takes about three seconds.
pub const SOURCE_SILENCE: Duration = Duration::from_secs(6);

/// How long the media start waits for projected focus after the car
/// accepted the setup. Some head units grant focus only after the start;
/// they get it after this time.
pub const FOCUS_WAIT: Duration = Duration::from_millis(1500);

enum Unit {
    Config(Vec<u8>),
    Picture { timestamp_us: u64, data: Vec<u8> },
}

pub struct VideoStream {
    pub channel: u8,
    queue: VecDeque<Unit>,
    /// Codec configuration (SPS/PPS) of the stream.
    config: Option<Vec<u8>>,
    /// The car accepted the media setup.
    ready: bool,
    /// Media start sent and not stopped since.
    started: bool,
    /// Projected focus was asked for and not answered yet.
    focus_requested: bool,
    /// Without focus by then the media start goes out anyway.
    start_due: Option<Instant>,
    /// The car granted projected video focus and shows the projection.
    projected: bool,
    /// Pictures are held back (phone locked and projection not allowed).
    blocked: bool,
    /// Pictures up to the next keyframe are dropped.
    await_keyframe: bool,
    /// Last picture of the compositor taken into the stream, or the time
    /// pictures were last asked for anew.
    last_picture: Instant,
    pub pictures: u64,
    pub dropped: u64,
}

impl VideoStream {
    pub fn new(channel: u8) -> Self {
        Self {
            channel,
            queue: VecDeque::new(),
            config: None,
            ready: false,
            started: false,
            focus_requested: false,
            start_due: None,
            projected: false,
            blocked: false,
            await_keyframe: false,
            last_picture: Instant::now(),
            pictures: 0,
            dropped: 0,
        }
    }

    /// The compositor should produce pictures.
    pub fn producing(&self) -> bool {
        self.started && self.projected && !self.blocked
    }

    fn run_command(&self) -> ToCompositor {
        if self.producing() {
            ToCompositor::Start
        } else {
            ToCompositor::Stop
        }
    }

    /// Sends queued units while the car has room for them.
    fn flush(&mut self, phone: &mut PhoneSession) -> Result<(), Error> {
        while !self.queue.is_empty() && phone.media_can_send(self.channel) {
            match self.queue.pop_front().unwrap() {
                Unit::Config(c) => phone.media_codec_config(self.channel, &c)?,
                Unit::Picture { timestamp_us, data } => {
                    phone.media_send(self.channel, timestamp_us, &data)?;
                    self.pictures += 1;
                }
            }
        }
        Ok(())
    }

    /// Starts over: forgets what is in flight, codec configuration first,
    /// then a keyframe. Only while projected. Returns the messages for the
    /// compositor.
    fn restart(&mut self, phone: &mut PhoneSession) -> Result<Vec<ToCompositor>, Error> {
        phone.media_reset_credit(self.channel)?;
        self.queue.clear();
        let max = phone.media_max_unacked(self.channel);
        let mut reserved = 0;
        if let Some(c) = &self.config {
            self.queue.push_back(Unit::Config(c.clone()));
            reserved = 1;
        }
        self.await_keyframe = self.config.is_some();
        self.last_picture = Instant::now();
        self.flush(phone)?;
        // With a single unit in flight the picture waits for the
        // acknowledgement of the configuration.
        Ok(vec![
            ToCompositor::SetCredit(max.saturating_sub(reserved).max(1)),
            ToCompositor::Keyframe,
            self.run_command(),
        ])
    }

    /// The car accepted the media setup. Returns whether the media start
    /// goes out now, with projected focus already granted. Otherwise
    /// projected focus is asked for and the start follows the car's focus
    /// notification, as Android phones do; some head units bind their
    /// decoder to the projection surface at the start and show nothing for
    /// a stream started before.
    pub fn on_ready(&mut self, phone: &mut PhoneSession, now: Instant) -> Result<bool, Error> {
        self.ready = true;
        if self.projected {
            return Ok(true);
        }
        self.request_focus(phone)?;
        self.start_due = Some(now + FOCUS_WAIT);
        Ok(false)
    }

    fn request_focus(&mut self, phone: &mut PhoneSession) -> Result<(), Error> {
        if !self.focus_requested {
            self.focus_requested = true;
            phone.request_video_focus(self.channel, video_focus::PROJECTED)?;
        }
        Ok(())
    }

    /// Whether the media start is due: projected focus granted after the
    /// setup, or no answer to the focus request within [`FOCUS_WAIT`].
    pub fn start_wanted(&self, now: Instant) -> bool {
        self.ready && !self.started && (self.projected || self.start_due.is_some_and(|d| now >= d))
    }

    /// Media start sent and not stopped since.
    pub fn started(&self) -> bool {
        self.started
    }

    /// The stream was started (media start sent after the car accepted the
    /// setup). Without projected focus yet, asks the car for it; the stream
    /// begins with the car's focus notification.
    pub fn on_started(&mut self, phone: &mut PhoneSession) -> Result<Vec<ToCompositor>, Error> {
        self.started = true;
        self.start_due = None;
        if !self.projected {
            self.request_focus(phone)?;
            return Ok(vec![ToCompositor::Stop]);
        }
        self.restart(phone)
    }

    /// The media stream was stopped (the car shows its own screen); the
    /// next projected focus starts a new one.
    pub fn on_stopped(&mut self) -> Vec<ToCompositor> {
        self.started = false;
        self.queue.clear();
        vec![ToCompositor::Stop]
    }

    /// A new video source replaced one that ended; the car keeps what it
    /// has in flight.
    pub fn on_source_restarted(&mut self, phone: &PhoneSession) -> Vec<ToCompositor> {
        self.queue.retain(|u| matches!(u, Unit::Config(_)));
        self.await_keyframe = self.config.is_some();
        self.last_picture = Instant::now();
        let free = phone
            .media_max_unacked(self.channel)
            .saturating_sub(phone.media_unacked(self.channel) + self.queue.len() as u32);
        if !self.started {
            return Vec::new();
        }
        vec![
            ToCompositor::SetCredit(free),
            ToCompositor::Keyframe,
            self.run_command(),
        ]
    }

    pub fn on_config(&mut self, phone: &mut PhoneSession, config: Vec<u8>) -> Result<(), Error> {
        self.config = Some(config.clone());
        if self.started && self.projected {
            self.queue.push_back(Unit::Config(config));
            self.flush(phone)?;
        }
        Ok(())
    }

    /// A picture from the compositor; returns messages for it.
    pub fn on_picture(
        &mut self,
        phone: &mut PhoneSession,
        timestamp_us: u64,
        keyframe: bool,
        data: Vec<u8>,
    ) -> Result<Vec<ToCompositor>, Error> {
        if !self.producing() {
            // Made before the car left the projection.
            self.dropped += 1;
            return Ok(Vec::new());
        }
        if !keyframe && self.await_keyframe {
            // Refers to what the car's decoder no longer has: dropped, the
            // credit goes back to the compositor.
            self.dropped += 1;
            return Ok(vec![ToCompositor::Keyframe, ToCompositor::Credit(1)]);
        }
        if keyframe {
            self.await_keyframe = false;
        }
        self.last_picture = Instant::now();
        self.queue.push_back(Unit::Picture { timestamp_us, data });
        self.flush(phone)?;
        let mut out = Vec::new();
        let max = phone.media_max_unacked(self.channel) as usize;
        let pictures = self
            .queue
            .iter()
            .filter(|u| matches!(u, Unit::Picture { .. }))
            .count();
        if pictures > max.max(1) {
            // More than the car takes: the credits got out of step. Keep
            // the newest picture's place for a keyframe.
            eprintln!("[luchd] car: video: {pictures} pictures waiting, dropping them");
            self.queue.retain(|u| matches!(u, Unit::Config(_)));
            self.dropped += pictures as u64;
            self.await_keyframe = true;
            out.push(ToCompositor::Keyframe);
        }
        Ok(out)
    }

    /// The car acknowledged a unit.
    pub fn on_ack(&mut self, phone: &mut PhoneSession) -> Result<Vec<ToCompositor>, Error> {
        let had_queue = !self.queue.is_empty();
        self.flush(phone)?;
        // A unit that waited took the place; otherwise the compositor may
        // make the next picture.
        Ok(if had_queue {
            Vec::new()
        } else {
            vec![ToCompositor::Credit(1)]
        })
    }

    /// Video focus from the car: `native` while it shows its own screen.
    pub fn on_focus(
        &mut self,
        phone: &mut PhoneSession,
        native: bool,
    ) -> Result<Vec<ToCompositor>, Error> {
        self.focus_requested = false;
        if native {
            // The codec configuration goes out again on the way back.
            self.projected = false;
            self.queue.clear();
            return Ok(vec![ToCompositor::Stop]);
        }
        if !self.projected {
            self.projected = true;
            if self.started {
                return self.restart(phone);
            }
            return Ok(Vec::new());
        }
        Ok(vec![ToCompositor::Keyframe])
    }

    /// Phone lock state, if projection is not allowed while locked (linauto's; luchd has no lock gate).
    #[allow(dead_code)]
    pub fn set_blocked(&mut self, blocked: bool) -> Option<ToCompositor> {
        if self.blocked == blocked {
            return None;
        }
        self.blocked = blocked;
        if !blocked {
            self.last_picture = Instant::now();
        }
        self.started.then(|| self.run_command())
    }

    /// Whether the compositor has made no picture for [`SOURCE_SILENCE`]
    /// although pictures are wanted, none waits here and the car has room
    /// for one: then it holds credit it does not use and is to be replaced.
    /// A car that does not acknowledge is not the compositor's fault.
    pub fn source_silent(&self, phone: &PhoneSession, now: Instant) -> bool {
        self.producing()
            && !self.queue.iter().any(|u| matches!(u, Unit::Picture { .. }))
            && phone.media_can_send(self.channel)
            && now.saturating_duration_since(self.last_picture) > SOURCE_SILENCE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use linauto_protocol::identity;
    use linauto_protocol::phone::{Event, PhoneConfig};
    use linauto_protocol::sim::{HeadUnit, HeadUnitConfig, SimEvent, SimVideoFocus, CH_VIDEO};
    use linauto_protocol::tls::{PeerVerify, TlsConfig};

    const SPS: &[u8] = b"\0\0\0\x01\x67\x42sps\0\0\0\x01\x68pps";
    const IDR: &[u8] = b"\0\0\0\x01\x65idr";
    const P: &[u8] = b"\0\0\0\x01\x41p";

    struct Pair {
        phone: PhoneSession,
        car: HeadUnit,
        phone_events: Vec<Event>,
        car_events: Vec<SimEvent>,
    }

    impl Pair {
        fn new() -> Self {
            Self::with_focus(SimVideoFocus::AfterSetup)
        }

        fn with_focus(focus: SimVideoFocus) -> Self {
            Self::with_car(focus, false)
        }

        fn with_car(focus: SimVideoFocus, decoder_bound_at_start: bool) -> Self {
            let tls = |name: &str| {
                let id = identity::create_self_signed(name, 1).unwrap();
                let mut t = TlsConfig::new(id.cert_pem, id.key_pem);
                t.verify = PeerVerify::None;
                t
            };
            let phone = PhoneSession::new(PhoneConfig::new(tls("phone"))).unwrap();
            let mut cfg = HeadUnitConfig::wide(tls("car"));
            cfg.video_focus = focus;
            cfg.decoder_bound_at_start = decoder_bound_at_start;
            let mut car = HeadUnit::new(cfg).unwrap();
            car.start().unwrap();
            let mut p = Self {
                phone,
                car,
                phone_events: Vec::new(),
                car_events: Vec::new(),
            };
            p.pump();
            p.phone.open_channel(CH_VIDEO).unwrap();
            p.pump();
            p
        }

        /// Starts the stream as the session does: focus notifications that
        /// arrived before go to the stream first, then the media start and
        /// the notifications that follow it.
        fn start(&mut self, s: &mut VideoStream) -> Vec<ToCompositor> {
            let mut out = self.focus(s);
            self.phone.media_start(CH_VIDEO, 0).unwrap();
            out.extend(s.on_started(&mut self.phone).unwrap());
            self.pump();
            out.extend(self.focus(s));
            out
        }

        /// Starts the stream as the session does: after the accepted setup
        /// with projected focus, else when [`VideoStream::start_wanted`]
        /// says so at `now`.
        fn start_on_focus(&mut self, s: &mut VideoStream, now: Instant) -> Vec<ToCompositor> {
            let mut out = self.focus(s);
            if s.on_ready(&mut self.phone, now).unwrap() {
                self.phone.media_start(CH_VIDEO, 0).unwrap();
                out.extend(s.on_started(&mut self.phone).unwrap());
            }
            self.pump();
            out.extend(self.poll_start(s, now));
            out
        }

        /// Focus notifications to the stream, then the media start if due.
        fn poll_start(&mut self, s: &mut VideoStream, now: Instant) -> Vec<ToCompositor> {
            let mut out = self.focus(s);
            if s.start_wanted(now) {
                self.phone.media_start(CH_VIDEO, 0).unwrap();
                out.extend(s.on_started(&mut self.phone).unwrap());
                self.pump();
                out.extend(self.focus(s));
            }
            out
        }

        fn hidden(&self) -> usize {
            self.car_events
                .iter()
                .filter(|e| matches!(e, SimEvent::VideoHidden { .. }))
                .count()
        }

        fn starts(&self) -> Vec<i32> {
            self.car_events
                .iter()
                .filter_map(|e| {
                    if let SimEvent::MediaStarted { session, .. } = e {
                        Some(*session)
                    } else {
                        None
                    }
                })
                .collect()
        }

        /// Passes the focus notifications received by the phone to the stream.
        fn focus(&mut self, s: &mut VideoStream) -> Vec<ToCompositor> {
            let modes: Vec<i32> = self
                .phone_events
                .iter()
                .filter_map(|e| {
                    if let Event::VideoFocus { mode, .. } = e {
                        Some(*mode)
                    } else {
                        None
                    }
                })
                .collect();
            self.phone_events
                .retain(|e| !matches!(e, Event::VideoFocus { .. }));
            let mut out = Vec::new();
            for m in modes {
                let native = m == video_focus::NATIVE || m == video_focus::NATIVE_TRANSIENT;
                out.extend(s.on_focus(&mut self.phone, native).unwrap());
            }
            out
        }

        fn pump(&mut self) {
            for _ in 0..100 {
                let to_phone = self.car.take_output();
                let to_car = self.phone.take_output();
                if to_phone.is_empty() && to_car.is_empty() {
                    return;
                }
                if !to_phone.is_empty() {
                    self.phone_events
                        .extend(self.phone.feed(&to_phone).unwrap());
                }
                if !to_car.is_empty() {
                    self.car_events.extend(self.car.feed(&to_car).unwrap());
                }
            }
            panic!("no quiescence");
        }

        /// Feeds the acknowledgements to the stream; returns the credit
        /// given to the compositor.
        fn acks(&mut self, s: &mut VideoStream) -> u32 {
            let n = self
                .phone_events
                .iter()
                .filter(|e| matches!(e, Event::MediaAcked { channel: CH_VIDEO }))
                .count();
            self.phone_events
                .retain(|e| !matches!(e, Event::MediaAcked { .. }));
            let mut credit = 0;
            for _ in 0..n {
                for m in s.on_ack(&mut self.phone).unwrap() {
                    if let ToCompositor::Credit(c) = m {
                        credit += c;
                    }
                }
            }
            credit
        }

        fn received(&mut self) -> Vec<Vec<u8>> {
            let r = self
                .car_events
                .iter()
                .filter_map(|e| {
                    if let SimEvent::MediaData {
                        channel: CH_VIDEO,
                        data,
                        ..
                    } = e
                    {
                        Some(data.clone())
                    } else {
                        None
                    }
                })
                .collect();
            self.car_events.clear();
            r
        }
    }

    fn set_credit(out: &[ToCompositor]) -> Option<u32> {
        out.iter().find_map(|m| {
            if let ToCompositor::SetCredit(n) = m {
                Some(*n)
            } else {
                None
            }
        })
    }

    #[test]
    fn credits_count_the_codec_configuration() {
        let mut p = Pair::new();
        let mut s = VideoStream::new(CH_VIDEO);
        let out = p.start(&mut s);
        assert_eq!(set_credit(&out), Some(4));
        // The compositor uses its four credits; with the configuration
        // that is one unit more than the car takes.
        s.on_config(&mut p.phone, SPS.to_vec()).unwrap();
        assert!(s
            .on_picture(&mut p.phone, 0, true, IDR.to_vec())
            .unwrap()
            .is_empty());
        for i in 1..4 {
            assert!(s
                .on_picture(&mut p.phone, i, false, P.to_vec())
                .unwrap()
                .is_empty());
        }
        assert_eq!(p.phone.media_unacked(CH_VIDEO), 4);
        p.pump();
        // Five acknowledgements: the first frees the place of the waiting
        // picture, the other four become credit.
        assert_eq!(p.acks(&mut s), 3);
        p.pump();
        assert_eq!(p.acks(&mut s), 1);
        assert_eq!(p.phone.media_unacked(CH_VIDEO), 0);
        assert_eq!(s.pictures, 4);
        assert_eq!(s.dropped, 0);
    }

    #[test]
    fn return_from_the_native_screen() {
        let mut p = Pair::new();
        let mut s = VideoStream::new(CH_VIDEO);
        p.start(&mut s);
        s.on_config(&mut p.phone, SPS.to_vec()).unwrap();
        s.on_picture(&mut p.phone, 0, true, IDR.to_vec()).unwrap();
        p.pump();
        p.acks(&mut s);
        p.received();

        p.car.send_video_focus(true).unwrap();
        p.pump();
        assert_eq!(
            s.on_focus(&mut p.phone, true).unwrap(),
            vec![ToCompositor::Stop]
        );
        // A picture made before the stop does not go out.
        s.on_picture(&mut p.phone, 1, false, P.to_vec()).unwrap();
        p.pump();
        assert!(p.received().is_empty());

        p.car.send_video_focus(false).unwrap();
        p.pump();
        let out = s.on_focus(&mut p.phone, false).unwrap();
        assert_eq!(set_credit(&out), Some(3));
        assert!(out.contains(&ToCompositor::Keyframe) && out.contains(&ToCompositor::Start));
        // A late P picture is dropped and its credit goes back; the
        // parameter sets go only as codec configuration.
        assert_eq!(
            s.on_picture(&mut p.phone, 2, false, P.to_vec()).unwrap(),
            vec![ToCompositor::Keyframe, ToCompositor::Credit(1)]
        );
        assert!(s
            .on_picture(&mut p.phone, 3, true, IDR.to_vec())
            .unwrap()
            .is_empty());
        assert!(s
            .on_picture(&mut p.phone, 4, false, P.to_vec())
            .unwrap()
            .is_empty());
        p.pump();
        assert!(p.car_events.iter().any(|e| matches!(
            e,
            SimEvent::CodecConfig {
                channel: CH_VIDEO,
                ..
            }
        )));
        assert!(!p
            .car_events
            .iter()
            .any(|e| matches!(e, SimEvent::VideoDiscarded { .. })));
        let got = p.received();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], IDR);
        assert_eq!(got[1], P);
        p.acks(&mut s);
        assert_eq!(p.phone.media_unacked(CH_VIDEO), 0);
    }

    /// Runs a stream start against a head unit that grants focus as given:
    /// nothing goes out before the focus, then the codec configuration and
    /// the pictures, every unit acknowledged, no parameter sets in the
    /// pictures.
    fn start_with_focus(focus: SimVideoFocus) {
        let mut p = Pair::with_focus(focus);
        let mut s = VideoStream::new(CH_VIDEO);
        let out = p.start(&mut s);
        assert!(p
            .car_events
            .contains(&SimEvent::VideoFocusRequested(video_focus::PROJECTED)));
        assert!(out.contains(&ToCompositor::Start) && out.contains(&ToCompositor::Keyframe));
        s.on_config(&mut p.phone, SPS.to_vec()).unwrap();
        s.on_picture(&mut p.phone, 0, true, IDR.to_vec()).unwrap();
        s.on_picture(&mut p.phone, 1, false, P.to_vec()).unwrap();
        p.pump();
        assert!(!p.car_events.iter().any(|e| matches!(
            e,
            SimEvent::VideoUnfocused | SimEvent::VideoDiscarded { .. }
        )));
        assert!(p.car_events.contains(&SimEvent::CodecConfig {
            channel: CH_VIDEO,
            data: SPS.to_vec()
        }));
        assert_eq!(p.received(), vec![IDR.to_vec(), P.to_vec()]);
        p.acks(&mut s);
        assert_eq!(p.phone.media_unacked(CH_VIDEO), 0);
    }

    #[test]
    fn focus_only_on_request() {
        start_with_focus(SimVideoFocus::OnRequest);
    }

    #[test]
    fn focus_after_the_media_start() {
        start_with_focus(SimVideoFocus::AfterStart);
    }

    /// Codec configuration from the encoder before the car granted focus
    /// waits for it.
    #[test]
    fn nothing_goes_out_before_the_focus() {
        let mut p = Pair::with_focus(SimVideoFocus::OnRequest);
        let mut s = VideoStream::new(CH_VIDEO);
        p.phone.media_start(CH_VIDEO, 0).unwrap();
        assert_eq!(
            s.on_started(&mut p.phone).unwrap(),
            vec![ToCompositor::Stop]
        );
        s.on_config(&mut p.phone, SPS.to_vec()).unwrap();
        assert!(s
            .on_picture(&mut p.phone, 0, true, IDR.to_vec())
            .unwrap()
            .is_empty());
        assert_eq!(p.phone.media_unacked(CH_VIDEO), 0);
        p.pump();
        assert!(!p
            .car_events
            .iter()
            .any(|e| matches!(e, SimEvent::VideoUnfocused | SimEvent::CodecConfig { .. })));
        let out = p.focus(&mut s);
        assert_eq!(set_credit(&out), Some(3));
        p.pump();
        assert!(p.car_events.contains(&SimEvent::CodecConfig {
            channel: CH_VIDEO,
            data: SPS.to_vec()
        }));
        assert_eq!(s.dropped, 1);
    }

    #[test]
    fn a_silent_car_is_waited_for() {
        let mut p = Pair::new();
        let mut s = VideoStream::new(CH_VIDEO);
        p.start(&mut s);
        s.on_config(&mut p.phone, SPS.to_vec()).unwrap();
        p.car.set_ack_media(false);
        s.on_picture(&mut p.phone, 0, true, IDR.to_vec()).unwrap();
        for i in 1..8 {
            s.on_picture(&mut p.phone, i, false, P.to_vec()).unwrap();
        }
        p.pump();
        // The window is full, the rest waits; nothing is sent again.
        assert_eq!(p.phone.media_unacked(CH_VIDEO), 4);
        let sent = p
            .car_events
            .iter()
            .filter(|e| matches!(e, SimEvent::MediaData { .. } | SimEvent::CodecConfig { .. }))
            .count();
        assert_eq!(sent, 4);
        p.car.set_ack_media(true);
        p.car_events.clear();
        s.on_picture(&mut p.phone, 8, false, P.to_vec()).unwrap();
        p.pump();
        assert_eq!(p.phone.media_unacked(CH_VIDEO), 4);
    }

    /// A compositor that stops making pictures is noticed once the car has
    /// had room for SOURCE_SILENCE; a car that does not acknowledge, a
    /// blocked stream or a new compositor is not.
    #[test]
    fn silent_compositor() {
        let mut p = Pair::new();
        let mut s = VideoStream::new(CH_VIDEO);
        p.start(&mut s);
        s.on_config(&mut p.phone, SPS.to_vec()).unwrap();
        s.on_picture(&mut p.phone, 0, true, IDR.to_vec()).unwrap();
        p.pump();
        p.acks(&mut s);
        let later = || Instant::now() + SOURCE_SILENCE + Duration::from_millis(100);
        assert!(!s.source_silent(&p.phone, Instant::now()));
        assert!(s.source_silent(&p.phone, later()));
        // A picture resets the time.
        s.on_picture(&mut p.phone, 1, false, P.to_vec()).unwrap();
        assert!(!s.source_silent(
            &p.phone,
            Instant::now() + SOURCE_SILENCE - Duration::from_millis(100)
        ));
        // The car does not acknowledge and its window fills: waiting for it.
        p.car.set_ack_media(false);
        p.pump();
        for i in 2..6 {
            s.on_picture(&mut p.phone, i, false, P.to_vec()).unwrap();
        }
        p.pump();
        assert!(!p.phone.media_can_send(CH_VIDEO));
        assert!(!s.source_silent(&p.phone, later()));
        p.car.set_ack_media(true);
        // Phone locked with projection not allowed: no pictures wanted.
        let mut q = Pair::new();
        let mut t = VideoStream::new(CH_VIDEO);
        q.start(&mut t);
        t.set_blocked(true);
        assert!(!t.source_silent(&q.phone, later()));
        t.set_blocked(false);
        assert!(!t.source_silent(&q.phone, Instant::now()));
        assert!(t.source_silent(&q.phone, later()));
        // A new compositor gets the full time again.
        t.on_source_restarted(&q.phone);
        assert!(!t.source_silent(&q.phone, Instant::now()));
    }

    #[test]
    fn media_start_follows_projected_focus() {
        // Model of a head unit that binds its decoder at the start: the old
        // order (start, then focus) is acknowledged but not shown.
        let mut p = Pair::with_car(SimVideoFocus::OnRequest, true);
        let mut s = VideoStream::new(CH_VIDEO);
        p.start(&mut s);
        s.on_config(&mut p.phone, SPS.to_vec()).unwrap();
        s.on_picture(&mut p.phone, 0, true, IDR.to_vec()).unwrap();
        p.pump();
        assert_eq!(p.hidden(), 1);

        let mut p = Pair::with_car(SimVideoFocus::OnRequest, true);
        let mut s = VideoStream::new(CH_VIDEO);
        let now = Instant::now();
        p.start_on_focus(&mut s, now);
        let requested = p
            .car_events
            .iter()
            .position(|e| matches!(e, SimEvent::VideoFocusRequested(_)))
            .unwrap();
        let started = p
            .car_events
            .iter()
            .position(|e| matches!(e, SimEvent::MediaStarted { .. }))
            .unwrap();
        assert!(requested < started);
        s.on_config(&mut p.phone, SPS.to_vec()).unwrap();
        s.on_picture(&mut p.phone, 0, true, IDR.to_vec()).unwrap();
        p.pump();
        assert_eq!(p.hidden(), 0);
        assert_eq!(p.received().len(), 1);
    }

    #[test]
    fn media_start_without_focus_after_the_wait() {
        // A head unit that grants focus only after the start.
        let mut p = Pair::with_car(SimVideoFocus::AfterStart, false);
        let mut s = VideoStream::new(CH_VIDEO);
        let now = Instant::now();
        p.start_on_focus(&mut s, now);
        assert!(p.starts().is_empty());
        p.poll_start(&mut s, now + FOCUS_WAIT / 2);
        assert!(p.starts().is_empty());
        p.poll_start(&mut s, now + FOCUS_WAIT);
        assert_eq!(p.starts().len(), 1);
        assert!(s.producing());
        s.on_config(&mut p.phone, SPS.to_vec()).unwrap();
        s.on_picture(&mut p.phone, 0, true, IDR.to_vec()).unwrap();
        p.pump();
        assert_eq!(p.received().len(), 1);
    }

    #[test]
    fn native_screen_ends_the_media_session() {
        let mut p = Pair::with_car(SimVideoFocus::OnRequest, true);
        let mut s = VideoStream::new(CH_VIDEO);
        let now = Instant::now();
        p.start_on_focus(&mut s, now);
        let first = p.starts();
        assert_eq!(first.len(), 1);
        s.on_config(&mut p.phone, SPS.to_vec()).unwrap();
        s.on_picture(&mut p.phone, 0, true, IDR.to_vec()).unwrap();
        p.pump();
        p.acks(&mut s);
        p.received();

        // As the session does on NATIVE: stop, then a new start on the return.
        p.car.send_video_focus(true).unwrap();
        p.pump();
        p.focus(&mut s);
        p.phone.media_stop(CH_VIDEO).unwrap();
        s.on_stopped();
        p.pump();
        assert!(p
            .car_events
            .iter()
            .any(|e| matches!(e, SimEvent::MediaStopped { .. })));
        assert!(!s.producing());

        p.car.send_video_focus(false).unwrap();
        p.pump();
        p.poll_start(&mut s, now);
        let starts = p.starts();
        assert_eq!(starts.len(), 1);
        assert_ne!(starts[0], first[0]);
        s.on_picture(&mut p.phone, 1, true, IDR.to_vec()).unwrap();
        p.pump();
        assert_eq!(p.hidden(), 0);
        assert!(p
            .car_events
            .iter()
            .any(|e| matches!(e, SimEvent::CodecConfig { .. })));
    }
}
