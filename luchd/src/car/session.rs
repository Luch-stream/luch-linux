//! One connection to a car's head unit: luchd as the phone (docs/car.md). The protocol is linauto's
//! (`linauto_protocol::phone`); this drives it over any byte stream (TCP over the car's Wi-Fi, USB through
//! linauto-usbd, TCP to a simulated head unit), shows Luch's car screen and, when the person taps it while the car
//! is parked, this computer's screen.
//!
//! Every step is written to the connection's record (car/record.rs): what the car is, what it offered, what was
//! chosen, where it stopped. That record is what makes the next car work.

use std::sync::Arc;
use std::time::{Duration, Instant};

use linauto_ipc::{ToCompositor, ToSession};
use linauto_protocol::ids::{driving_status, touch_action, video_focus};
use linauto_protocol::phone::{
    Event, InputEvent, PhoneConfig, PhoneSession, SensorEvent, VideoModeInfo,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use super::record::{Record, Stage};
use super::stream::VideoStream;
use super::video::{self, Board, Mode, Source, VideoSource};

/// A car that says nothing for this long is gone.
const CAR_SILENCE: Duration = Duration::from_secs(10);

/// What the manager asks of a running connection.
#[derive(Debug)]
pub enum Ask {
    /// This computer's screen, where it may be shown (parked).
    Screen,
    /// Luch's car screen.
    Dashboard,
    /// End the connection (bye-bye).
    Stop,
}

/// What a connection tells the manager.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Told {
    Car(String),
    Showing(&'static str),
    Driving(bool),
}

/// Opens this computer's screen for the car: the source and whatever keeps the portal's session open.
pub type OpenScreen = Arc<
    dyn Fn() -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<(Source, Box<dyn std::any::Any + Send>), String>,
                    > + Send,
            >,
        > + Send
        + Sync,
>;

pub struct Setup {
    pub tls: linauto_protocol::tls::TlsConfig,
    pub name: String,
    pub open_screen: OpenScreen,
    pub board: Board,
    pub max: (u32, u32, u32),
    /// What plays on this computer now, for Luch's car screen; the manager keeps it current.
    pub playing: Arc<std::sync::Mutex<String>>,
}

/// The mode to ask for: H.264 baseline, within `max` (w, h, fps), whose visible area comes closest to the car's
/// touch screen (its display), the smaller picture among equals; without a touch screen the largest (linauto's
/// choice).
pub fn choose_mode(
    modes: &[VideoModeInfo],
    display: Option<(u32, u32)>,
    max: (u32, u32, u32),
) -> Option<VideoModeInfo> {
    let usable: Vec<&VideoModeInfo> = modes
        .iter()
        .filter(|m| m.codec == linauto_protocol::ids::codec::VIDEO_H264_BP)
        .filter(|m| {
            m.width.max(m.height) <= max.0.max(max.1) && m.width.min(m.height) <= max.0.min(max.1)
        })
        .collect();
    match display.filter(|d| d.0 > 0 && d.1 > 0) {
        Some((dw, dh)) => usable
            .iter()
            .min_by_key(|m| {
                let (vw, vh) = (
                    m.width.saturating_sub(m.width_margin),
                    m.height.saturating_sub(m.height_margin),
                );
                (
                    (dw as u64 * dh as u64).saturating_sub(vw as u64 * vh as u64),
                    m.width * m.height,
                )
            })
            .map(|m| (*m).clone()),
        None => usable
            .iter()
            .max_by_key(|m| (m.width * m.height, m.fps.min(max.2)))
            .map(|m| (*m).clone()),
    }
}

struct Video {
    mode: Mode,
    stream: VideoStream,
    source: Option<VideoSource>,
    showing: Source,
    /// This computer's screen is shown (not Luch's car screen).
    on_screen: bool,
    /// Keeps the portal's session while the screen is shown.
    keep: Option<Box<dyn std::any::Any + Send>>,
}

impl Video {
    fn send_all(&self, ms: Vec<ToCompositor>) {
        if let Some(s) = &self.source {
            for m in ms {
                s.send(m);
            }
        }
    }
}

fn start_video(
    phone: &mut PhoneSession,
    v: &mut Video,
    index: u32,
) -> Result<(), linauto_protocol::Error> {
    phone.media_start(v.stream.channel, index)?;
    let out = v.stream.on_started(phone)?;
    v.send_all(out);
    Ok(())
}

/// Runs the connection until the car or the manager ends it; the record says how far it got.
pub async fn run<R, W>(
    mut rd: R,
    mut wr: W,
    setup: Setup,
    rec: Arc<Record>,
    mut asks: mpsc::UnboundedReceiver<Ask>,
    tell: mpsc::UnboundedSender<Told>,
) -> Result<(), String>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut pc = PhoneConfig::new(setup.tls.clone());
    pc.device_name = setup.name.clone();
    pc.label = setup.name.clone();
    // Not where the car is: nothing here needs it, and it would be in the record.
    use linauto_protocol::ids::sensor_type;
    pc.sensors = vec![
        sensor_type::DRIVING_STATUS,
        sensor_type::NIGHT_MODE,
        sensor_type::SPEED,
        sensor_type::GEAR,
        sensor_type::PARKING_BRAKE,
    ];
    let mut phone = PhoneSession::new(pc).map_err(|e| e.to_string())?;
    phone.set_tap(Box::new(rec.tap()));
    rec.stage(Stage::Connected);
    let note: Arc<dyn Fn(String) + Send + Sync> = {
        let rec = rec.clone();
        Arc::new(move |s| rec.note(&s))
    };
    // The first bytes go out at once: the version request.
    flush(&mut phone, &mut wr).await?;

    let mut buf = vec![0u8; 256 * 1024];
    let mut last_rx = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut video: Option<Video> = None;
    let mut mode_index = 0u32;
    let mut touch: Option<(u32, u32)> = None;
    let mut pinger: Option<super::ping::Pinger> = None;
    // Moving until the car says otherwise: a car that tells nothing never gets the screen.
    let mut parked = false;
    let mut status_moving: Option<bool> = None;
    let mut speed_moving = false;
    let mut board = setup.board.clone();
    board.hint = super::words::hint(true);
    let _ = tell.send(Told::Driving(true));
    let mut want_screen = false;
    // The portal's dialog runs beside the connection (it may wait for the person for minutes); what it gave waits
    // in `opened` for the next turn.
    type Opened = (Source, Box<dyn std::any::Any + Send>);
    let mut opening: Option<tokio::task::JoinHandle<Result<Opened, String>>> = None;
    let mut opened: Option<Opened> = None;
    let mut last_board = Instant::now();
    loop {
        let mut events = Vec::new();
        tokio::select! {
            r = rd.read(&mut buf) => {
                let n = r.map_err(|e| format!("reading from the car: {e}"))?;
                if n == 0 {
                    return Err("the car closed the connection".into());
                }
                last_rx = Instant::now();
                rec.raw_in(&buf[..n]);
                events = phone.feed(&buf[..n]).map_err(|e| {
                    rec.note(&format!("protocol: {e}"));
                    e.to_string()
                })?;
            }
            m = async { video.as_mut().unwrap().source.as_mut().unwrap().output.recv().await },
                if video.as_ref().is_some_and(|v| v.source.is_some()) => {
                let v = video.as_mut().unwrap();
                match m {
                    Some(ToSession::CodecConfig(c)) => v.stream.on_config(&mut phone, c).map_err(|e| e.to_string())?,
                    Some(ToSession::Picture { timestamp_us, keyframe, data }) => {
                        let out = v.stream.on_picture(&mut phone, timestamp_us, keyframe, data).map_err(|e| e.to_string())?;
                        v.send_all(out);
                        rec.picture(keyframe);
                    }
                    None => {
                        rec.note("video: the picture source ended");
                        v.source = None;
                    }
                }
            }
            r = async { opening.as_mut().unwrap().await }, if opening.is_some() => {
                opening = None;
                match r {
                    Ok(Ok(o)) if want_screen && parked => opened = Some(o),
                    // No longer wanted (the car moved, Back): the portal's session closes with it.
                    Ok(Ok(_)) => rec.note("the screen came when it was no longer wanted"),
                    Ok(Err(why)) => {
                        rec.note(&format!("the screen could not be opened: {why}"));
                        want_screen = false;
                    }
                    Err(_) => want_screen = false,
                }
            }
            a = asks.recv() => match a {
                Some(Ask::Stop) | None => {
                    rec.note("ending the connection (asked here)");
                    let _ = phone.bye_bye(linauto_protocol::ids::byebye::USER_SELECTION);
                    let _ = flush(&mut phone, &mut wr).await;
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    return Ok(());
                }
                Some(Ask::Screen) if parked => want_screen = true,
                Some(Ask::Screen) => rec.note("the screen was asked for while the car moves: not shown"),
                Some(Ask::Dashboard) => want_screen = false,
            },
            _ = tick.tick() => {
                if last_rx.elapsed() > CAR_SILENCE {
                    return Err(format!("the car said nothing for {} s", CAR_SILENCE.as_secs()));
                }
                if let Some(p) = pinger.as_mut() {
                    p.tick(&mut phone).map_err(|e| e.to_string())?;
                }
                if let Some(v) = video.as_mut() {
                    if v.stream.start_wanted(Instant::now()) {
                        rec.note("video: no focus from the car after the setup, starting anyway");
                        start_video(&mut phone, v, mode_index).map_err(|e| e.to_string())?;
                    }
                    if v.stream.source_silent(&phone, Instant::now()) {
                        rec.note("video: the source made no picture with credit, starting it again");
                        v.source = None;
                    }
                }
                if last_board.elapsed() >= Duration::from_secs(5) {
                    last_board = Instant::now();
                    let playing = setup.playing.lock().map(|p| p.clone()).unwrap_or_default();
                    if playing != board.playing {
                        board.playing = playing;
                        if let Some(s) = video.as_ref().and_then(|v| v.source.as_ref()) {
                            s.board(board.clone());
                        }
                    }
                }
            }
        }

        for ev in events {
            match ev {
                Event::Secure(info) => {
                    rec.stage(Stage::Secure);
                    rec.tls(&info);
                }
                Event::Discovered {
                    car,
                    services,
                    ping,
                } => {
                    rec.stage(Stage::Discovered);
                    rec.car(&car, &services);
                    let name = if car.make.is_empty() {
                        format!("{} {}", car.unit_make, car.unit_model)
                    } else {
                        format!("{} {}", car.make, car.model)
                    };
                    let _ = tell.send(Told::Car(name.trim().to_string()));
                    board.status = super::words::status(name.trim());
                    if let Some((interval, timeout)) = ping {
                        pinger = Some(super::ping::Pinger::new(interval, timeout));
                    }
                    let Some(vs) = &services.video else {
                        rec.note("the car offers no video channel");
                        continue;
                    };
                    let display = services.input.as_ref().and_then(|i| i.touchscreen);
                    let Some(m) = choose_mode(&vs.modes, display, setup.max) else {
                        rec.fail(Stage::Discovered, "no H.264 baseline mode Luch can make");
                        return Err("the car offers no video mode Luch can make".into());
                    };
                    mode_index = m.index;
                    let mode = Mode {
                        width: m.width,
                        height: m.height,
                        margin_w: m.width_margin,
                        margin_h: m.height_margin,
                        fps: m.fps.clamp(1, setup.max.2),
                    };
                    let vis = mode.visible();
                    touch = Some(match display.filter(|d| d.0 > 0 && d.1 > 0) {
                        Some(d) if d != (m.width, m.height) => d,
                        _ => vis,
                    });
                    rec.note(&format!(
                        "video: chose mode {} {}x{}@{} margins {}x{}; touches within {:?}",
                        m.index,
                        m.width,
                        m.height,
                        mode.fps,
                        m.width_margin,
                        m.height_margin,
                        touch
                    ));
                    rec.chose(&mode);
                    phone.open_channel(vs.channel).map_err(|e| e.to_string())?;
                    let source = match tokio::task::block_in_place(|| {
                        video::start(Source::Dashboard, mode, board.clone(), note.clone())
                    }) {
                        Ok(s) => {
                            rec.encoder(&s.encoder);
                            Some(s)
                        }
                        Err(why) => {
                            rec.fail(Stage::Discovered, &why);
                            return Err(why);
                        }
                    };
                    video = Some(Video {
                        mode,
                        stream: VideoStream::new(vs.channel),
                        source,
                        showing: Source::Dashboard,
                        on_screen: false,
                        keep: None,
                    });
                    let _ = tell.send(Told::Showing("dashboard"));
                    if let Some(i) = &services.input {
                        phone.open_channel(i.channel).map_err(|e| e.to_string())?;
                    }
                    if let Some(s) = &services.sensors {
                        phone.open_channel(s.channel).map_err(|e| e.to_string())?;
                    }
                }
                Event::ChannelOpened { channel, status } => {
                    rec.note(&format!("channel {channel} opened, status {status}"));
                }
                Event::MediaReady {
                    channel,
                    max_unacked,
                    config_indices,
                } => {
                    rec.note(&format!(
                        "media channel {channel} ready, {max_unacked} unacknowledged at most, configurations {config_indices:?}"
                    ));
                    if let Some(v) = video.as_mut().filter(|v| v.stream.channel == channel) {
                        rec.stage(Stage::VideoReady);
                        if v.stream
                            .on_ready(&mut phone, Instant::now())
                            .map_err(|e| e.to_string())?
                        {
                            start_video(&mut phone, v, mode_index).map_err(|e| e.to_string())?;
                        }
                    }
                }
                Event::MediaAcked { channel } => {
                    if let Some(v) = video.as_mut().filter(|v| v.stream.channel == channel) {
                        let out = v.stream.on_ack(&mut phone).map_err(|e| e.to_string())?;
                        v.send_all(out);
                        rec.acked();
                    }
                }
                Event::VideoFocus {
                    mode, unsolicited, ..
                } => {
                    rec.note(&format!("video focus {mode} (unsolicited {unsolicited})"));
                    if let Some(v) = video.as_mut() {
                        let native =
                            mode == video_focus::NATIVE || mode == video_focus::NATIVE_TRANSIENT;
                        if !native {
                            rec.stage(Stage::Projected);
                        }
                        let out = v
                            .stream
                            .on_focus(&mut phone, native)
                            .map_err(|e| e.to_string())?;
                        v.send_all(out);
                        if mode == video_focus::NATIVE && v.stream.started() {
                            phone
                                .media_stop(v.stream.channel)
                                .map_err(|e| e.to_string())?;
                            let out = v.stream.on_stopped();
                            v.send_all(out);
                        } else if v.stream.start_wanted(Instant::now()) {
                            start_video(&mut phone, v, mode_index).map_err(|e| e.to_string())?;
                        }
                    }
                }
                Event::Input(InputEvent::Touch {
                    action, pointers, ..
                }) => {
                    rec.touch();
                    // A tap on Luch's car screen shows this computer's; a tap in the top left corner of the
                    // screen goes back.
                    if action == touch_action::UP {
                        if let (Some(p), Some((tw, th))) = (pointers.first(), touch) {
                            let corner = p.x < tw / 8 && p.y < th / 8;
                            match video.as_ref().map(|v| v.on_screen) {
                                Some(false) if parked => want_screen = true,
                                Some(true) if corner => want_screen = false,
                                _ => {}
                            }
                        }
                    }
                }
                Event::Input(InputEvent::Key { code, down, .. }) => {
                    rec.note(&format!("key {code} {}", if down { "down" } else { "up" }));
                    // Back (4) and Home (3): Luch's car screen.
                    if !down && (code == 4 || code == 3) {
                        want_screen = false;
                    }
                }
                Event::Input(InputEvent::Relative { code, delta }) => {
                    rec.note(&format!("rotary {code} {delta}"))
                }
                Event::Sensor(s) => {
                    // Each sensor kept apart: the car moves if its status forbids video or its speed is over
                    // 2 m/s, whichever came last.
                    match &s {
                        SensorEvent::DrivingStatus(d) => {
                            status_moving = Some(d & driving_status::NO_VIDEO != 0)
                        }
                        SensorEvent::Speed { speed_e3 } => speed_moving = speed_e3.abs() > 2_000,
                        _ => {}
                    }
                    rec.sensor(&s);
                    let m = status_moving.unwrap_or(true) || speed_moving;
                    {
                        if parked == m {
                            parked = !m;
                            rec.note(if m {
                                "the car moves: no video, Luch's car screen only"
                            } else {
                                "the car is parked: the screen may be shown"
                            });
                            let _ = tell.send(Told::Driving(m));
                            if m {
                                // Not shown by itself when the car stops again: a tap asks anew.
                                want_screen = false;
                            }
                            board.hint = super::words::hint(m);
                            if let Some(src) = video.as_ref().and_then(|v| v.source.as_ref()) {
                                src.board(board.clone());
                            }
                        }
                    }
                }
                Event::PingAnswered { timestamp } => {
                    if let Some(p) = pinger.as_mut() {
                        p.answered(timestamp);
                    }
                }
                Event::AudioFocus { state, unsolicited } => {
                    rec.note(&format!("audio focus {state} (unsolicited {unsolicited})"))
                }
                Event::NavFocus(f) => rec.note(&format!("navigation focus {f}")),
                Event::KeysBound { status } => rec.note(&format!("keys bound, status {status}")),
                Event::CarClosed { reason } => {
                    rec.note(&format!("the car ended the connection (reason {reason})"));
                    let _ = flush(&mut phone, &mut wr).await;
                    return Ok(());
                }
                Event::Closed => return Ok(()),
                other => rec.note(&format!("{other:?}")),
            }
        }

        // The screen shown, or Luch's car screen: only parked, and the picture source swapped.
        if let Some(v) = video.as_mut() {
            let want = want_screen && parked;
            if !want {
                // What the portal gave too late is let go.
                opened = None;
            }
            if want != v.on_screen {
                let next = if want {
                    match opened.take() {
                        Some((s, keep)) => {
                            v.keep = Some(keep);
                            Some(s)
                        }
                        None => {
                            if opening.is_none() {
                                opening = Some(tokio::spawn((setup.open_screen)()));
                            }
                            None
                        }
                    }
                } else {
                    v.keep = None;
                    Some(Source::Dashboard)
                };
                if let Some(next) = next {
                    board.hint = super::words::hint(!parked);
                    v.source = None;
                    match tokio::task::block_in_place(|| {
                        video::start(next.clone(), v.mode, board.clone(), note.clone())
                    }) {
                        Ok(s) => {
                            v.showing = next;
                            v.on_screen = want;
                            let out = v.stream.on_source_restarted(&phone);
                            v.source = Some(s);
                            v.send_all(out);
                            let _ =
                                tell.send(Told::Showing(if want { "screen" } else { "dashboard" }));
                        }
                        Err(why) => {
                            rec.note(&format!("video: {why}"));
                            want_screen = false;
                            // Never the screen again by itself: Luch's car screen is what is restarted.
                            v.keep = None;
                            v.showing = Source::Dashboard;
                            v.on_screen = false;
                            let _ = tell.send(Told::Showing("dashboard"));
                        }
                    }
                }
            }
            if v.source.is_none() {
                if let Ok(s) = tokio::task::block_in_place(|| {
                    video::start(v.showing.clone(), v.mode, board.clone(), note.clone())
                }) {
                    let out = v.stream.on_source_restarted(&phone);
                    v.source = Some(s);
                    v.send_all(out);
                }
            }
        }
        flush(&mut phone, &mut wr).await?;
    }
}

async fn flush<W: AsyncWrite + Unpin>(phone: &mut PhoneSession, wr: &mut W) -> Result<(), String> {
    if phone.has_output() {
        let out = phone.take_output();
        // A car gone from the network blocks the write forever: then the connection is over.
        tokio::time::timeout(CAR_SILENCE, async {
            wr.write_all(&out).await?;
            wr.flush().await
        })
        .await
        .map_err(|_| format!("the car took nothing for {} s", CAR_SILENCE.as_secs()))?
        .map_err(|e| format!("writing to the car: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
