//! Phone side of a connection, without I/O.
//!
//! Feed transport bytes with [`PhoneSession::feed`], write the bytes from
//! [`PhoneSession::take_output`] to the transport and react to the returned
//! [`Event`]s. Channel control, media setup, key binding and sensor
//! subscription are handled here; what to render, play or record is up to
//! the caller.

use prost::Message as _;

use crate::Error;
use crate::ids::{self, bluetooth, codec, control, input, media, sensor, sensor_type};
use crate::link::{Link, LinkEvent, Message, Role, Tap};
use crate::messages::*;
use crate::tls::{TlsConfig, TlsInfo};

#[derive(Clone)]
pub struct PhoneConfig {
    pub tls: TlsConfig,
    pub device_name: String,
    pub label: String,
    /// Protocol version reported to the car.
    pub version: (u16, u16),
    /// Sensors requested when the sensor channel is open.
    pub sensors: Vec<i32>,
}

impl PhoneConfig {
    pub fn new(tls: TlsConfig) -> Self {
        Self {
            tls,
            device_name: "Linux phone".into(),
            label: "Linux phone".into(),
            version: (1, 7),
            sensors: vec![
                sensor_type::DRIVING_STATUS,
                sensor_type::NIGHT_MODE,
                sensor_type::LOCATION,
                sensor_type::SPEED,
                sensor_type::GEAR,
                sensor_type::PARKING_BRAKE,
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    WaitVersion,
    Handshake,
    WaitAuth,
    WaitDiscovery,
    Running,
    Closing,
    Closed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CarInfo {
    pub make: String,
    pub model: String,
    pub year: String,
    pub unit_make: String,
    pub unit_model: String,
    pub unit_version: String,
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoModeInfo {
    /// Index used in the media start message.
    pub index: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub width_margin: u32,
    pub height_margin: u32,
    pub density: u32,
    pub codec: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoService {
    pub channel: u8,
    pub modes: Vec<VideoModeInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcmFormat {
    pub rate: u32,
    pub bits: u32,
    pub channels: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioService {
    pub channel: u8,
    /// See [`ids::audio_stream`].
    pub stream: i32,
    pub format: PcmFormat,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MicService {
    pub channel: u8,
    pub format: PcmFormat,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputInfo {
    pub channel: u8,
    pub keycodes: Vec<i32>,
    pub touchscreen: Option<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensorInfo {
    pub channel: u8,
    pub types: Vec<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BluetoothInfo {
    pub channel: u8,
    pub address: String,
    pub pairing_methods: Vec<i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CarServices {
    pub video: Option<VideoService>,
    pub audio: Vec<AudioService>,
    pub microphone: Option<MicService>,
    pub input: Option<InputInfo>,
    pub sensors: Option<SensorInfo>,
    pub bluetooth: Option<BluetoothInfo>,
    /// Services that are not used, by channel and name.
    pub other: Vec<(u8, &'static str)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pointer {
    pub id: u32,
    pub x: u32,
    pub y: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    /// `action` see [`ids::touch_action`]; `index` selects the pointer the
    /// action applies to for pointer down/up.
    Touch {
        action: i32,
        index: u32,
        pointers: Vec<Pointer>,
    },
    Key {
        code: u32,
        down: bool,
        long_press: bool,
    },
    Relative {
        code: u32,
        delta: i32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SensorEvent {
    NightMode(bool),
    DrivingStatus(i32),
    Location {
        latitude_e7: i32,
        longitude_e7: i32,
        accuracy_e3: Option<u32>,
        altitude_e2: Option<i32>,
        speed_e3: Option<i32>,
        bearing_e6: Option<i32>,
    },
    Speed {
        speed_e3: i32,
    },
    Gear(i32),
    ParkingBrake(bool),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Secure(TlsInfo),
    Discovered {
        car: CarInfo,
        services: CarServices,
        ping: Option<(u32, u32)>,
    },
    ChannelOpened {
        channel: u8,
        status: i32,
    },
    /// A media channel (video or audio sink) accepted the setup.
    MediaReady {
        channel: u8,
        max_unacked: u32,
        config_indices: Vec<u32>,
    },
    MediaAcked {
        channel: u8,
    },
    VideoFocus {
        channel: u8,
        mode: i32,
        unsolicited: bool,
    },
    AudioFocus {
        state: i32,
        unsolicited: bool,
    },
    /// The car answered a ping of the phone (time stamp of the request).
    PingAnswered {
        timestamp: i64,
    },
    NavFocus(i32),
    KeysBound {
        status: i32,
    },
    MicResponse {
        status: i32,
    },
    MicData {
        timestamp: u64,
        data: Vec<u8>,
    },
    Input(InputEvent),
    Sensor(SensorEvent),
    /// Answer of the car to [`PhoneSession::bluetooth_pair`].
    BluetoothPairing {
        status: i32,
        already_paired: bool,
    },
    /// Number, passkey or PIN the car shows for the pairing.
    BluetoothAuthData(String),
    /// The car ended the session; the response has been queued.
    CarClosed {
        reason: i32,
    },
    /// Our bye-bye request was answered.
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Video,
    Audio,
    Microphone,
    Input,
    Sensors,
    Bluetooth,
    Other,
}

#[derive(Debug, Clone)]
struct MediaOut {
    codec: i32,
    ready: bool,
    max_unacked: u32,
    unacked: u32,
    session: i32,
    started: bool,
}

#[derive(Debug, Clone)]
struct Channel {
    kind: Kind,
    open: bool,
    media: Option<MediaOut>,
}

pub struct PhoneSession {
    cfg: PhoneConfig,
    link: Link,
    state: State,
    channels: Vec<Option<Channel>>,
    services: CarServices,
    next_session: i32,
    mic_session: i32,
}

impl PhoneSession {
    pub fn new(cfg: PhoneConfig) -> Result<Self, Error> {
        let link = Link::new(Role::Phone, &cfg.tls)?;
        Ok(Self {
            cfg,
            link,
            state: State::WaitVersion,
            channels: vec![None; 256],
            services: CarServices::default(),
            next_session: 1,
            mic_session: 0,
        })
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn services(&self) -> &CarServices {
        &self.services
    }

    pub fn take_output(&mut self) -> Vec<u8> {
        self.link.take_output()
    }

    /// Reports every message of the connection to `tap`, see [`Tap`].
    pub fn set_tap(&mut self, tap: Box<dyn Tap>) {
        self.link.set_tap(tap);
    }

    pub fn has_output(&self) -> bool {
        self.link.has_output()
    }

    pub fn feed(&mut self, data: &[u8]) -> Result<Vec<Event>, Error> {
        let mut events = Vec::new();
        for ev in self.link.feed(data)? {
            match ev {
                LinkEvent::Secure(info) => {
                    if self.state == State::Handshake {
                        self.state = State::WaitAuth;
                    }
                    events.push(Event::Secure(info));
                }
                LinkEvent::Message(m) => {
                    let (channel, id) = (m.channel, m.id);
                    match self.handle(m, &mut events) {
                        Ok(()) => {}
                        // A message that does not decode is dropped once the
                        // session runs; before that the session cannot go on.
                        Err(Error::Decode(e)) if self.state == State::Running => {
                            log::warn!("channel {channel}: message {id:#06x} dropped: {e}");
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
        }
        Ok(events)
    }

    fn send<M: prost::Message>(&mut self, channel: u8, id: u16, msg: &M) -> Result<(), Error> {
        self.link.send(channel, false, id, &msg.encode_to_vec())
    }

    fn handle(&mut self, m: Message, ev: &mut Vec<Event>) -> Result<(), Error> {
        if m.channel == 0 {
            return self.handle_control(m, ev);
        }
        if m.control {
            if m.id == control::CHANNEL_OPEN_RESPONSE {
                let r: StatusReply = decode(&m.payload)?;
                self.on_channel_opened(m.channel, r.status, ev)?;
            } else if m.id == control::CHANNEL_CLOSE {
                if let Some(c) = self.channels[m.channel as usize].as_mut() {
                    c.open = false;
                }
            } else {
                log::debug!(
                    "channel {}: unhandled control message {:#06x}",
                    m.channel,
                    m.id
                );
            }
            return Ok(());
        }
        let Some(kind) = self.channels[m.channel as usize].as_ref().map(|c| c.kind) else {
            log::debug!("message {:#06x} on unknown channel {}", m.id, m.channel);
            return Ok(());
        };
        match kind {
            Kind::Video | Kind::Audio => self.handle_media_sink(m, ev),
            Kind::Microphone => self.handle_microphone(m, ev),
            Kind::Input => self.handle_input(m, ev),
            Kind::Sensors => self.handle_sensor(m, ev),
            Kind::Bluetooth => self.handle_bluetooth(m, ev),
            Kind::Other => {
                log::debug!(
                    "channel {}: unhandled message {:#06x} ({} bytes)",
                    m.channel,
                    m.id,
                    m.payload.len()
                );
                Ok(())
            }
        }
    }

    fn handle_control(&mut self, m: Message, ev: &mut Vec<Event>) -> Result<(), Error> {
        match m.id {
            control::VERSION_REQUEST => {
                if m.payload.len() < 4 {
                    return Err(Error::Decode("short version request".into()));
                }
                let major = u16::from_be_bytes([m.payload[0], m.payload[1]]);
                let minor = u16::from_be_bytes([m.payload[2], m.payload[3]]);
                // Phones answer a newer request with a version of the requested generation (a request for
                // 5.1 is answered with 6.1, for 1.6 with 1.7); the messages used here are the same in all of
                // them. Only an older major version than ours is refused.
                let (our_major, our_minor) = match self.cfg.version {
                    (ours, _) if major > ours => (major, minor),
                    v => v,
                };
                let status: i16 = if major == our_major {
                    0
                } else {
                    ids::status::NO_COMPATIBLE_VERSION as i16
                };
                log::info!(
                    "car protocol version {major}.{minor}, answering {our_major}.{our_minor} status {status}"
                );
                let mut body = Vec::with_capacity(6);
                body.extend_from_slice(&our_major.to_be_bytes());
                body.extend_from_slice(&our_minor.to_be_bytes());
                body.extend_from_slice(&status.to_be_bytes());
                self.link
                    .send_clear(0, false, control::VERSION_RESPONSE, &body)?;
                if status != 0 {
                    return Err(Error::Protocol(format!(
                        "incompatible protocol version {major}.{minor}"
                    )));
                }
                self.state = State::Handshake;
            }
            control::AUTH_COMPLETE => {
                let r: AuthComplete = decode(&m.payload)?;
                if r.status != ids::status::SUCCESS {
                    return Err(Error::Protocol(format!(
                        "car reported authentication status {}",
                        r.status
                    )));
                }
                if !self.link.secure() {
                    return Err(Error::Protocol("auth complete before TLS".into()));
                }
                let req = DiscoveryRequest {
                    label: Some(self.cfg.label.clone()),
                    device_name: Some(self.cfg.device_name.clone()),
                    ..Default::default()
                };
                self.send(0, control::DISCOVERY_REQUEST, &req)?;
                self.state = State::WaitDiscovery;
            }
            control::DISCOVERY_RESPONSE => {
                let r: DiscoveryResponse = decode(&m.payload)?;
                let (car, services, ping) = self.parse_discovery(r);
                self.services = services.clone();
                self.state = State::Running;
                ev.push(Event::Discovered {
                    car,
                    services,
                    ping,
                });
            }
            control::PING_REQUEST => {
                let r: PingRequest = decode(&m.payload)?;
                self.send(
                    0,
                    control::PING_RESPONSE,
                    &PingResponse {
                        timestamp: r.timestamp,
                        data: None,
                    },
                )?;
            }
            control::PING_RESPONSE => {
                let r: PingResponse = decode(&m.payload)?;
                ev.push(Event::PingAnswered {
                    timestamp: r.timestamp,
                });
            }
            control::AUDIO_FOCUS_NOTIFICATION => {
                let r: AudioFocusNotification = decode(&m.payload)?;
                ev.push(Event::AudioFocus {
                    state: r.state,
                    unsolicited: r.unsolicited.unwrap_or(false),
                });
            }
            control::NAV_FOCUS_NOTIFICATION => {
                let r: NavFocus = decode(&m.payload)?;
                ev.push(Event::NavFocus(r.focus.unwrap_or(0)));
            }
            control::BYEBYE_REQUEST => {
                let r: ByeByeRequest = decode(&m.payload)?;
                self.send(0, control::BYEBYE_RESPONSE, &Empty {})?;
                self.state = State::Closed;
                ev.push(Event::CarClosed { reason: r.reason });
            }
            control::BYEBYE_RESPONSE => {
                self.state = State::Closed;
                ev.push(Event::Closed);
            }
            other => log::debug!(
                "control: unhandled message {other} ({} bytes)",
                m.payload.len()
            ),
        }
        Ok(())
    }

    fn parse_discovery(
        &mut self,
        r: DiscoveryResponse,
    ) -> (CarInfo, CarServices, Option<(u32, u32)>) {
        let v = r.vehicle.clone().unwrap_or_default();
        let pick = |a: Option<String>, b: Option<String>| a.or(b).unwrap_or_default();
        let car = CarInfo {
            make: pick(v.make, r.make),
            model: pick(v.model, r.model),
            year: pick(v.year, r.year),
            unit_make: pick(v.unit_make, r.unit_make),
            unit_model: pick(v.unit_model, r.unit_model),
            unit_version: pick(v.unit_version, r.unit_version),
            display_name: r.display_name.unwrap_or_default(),
        };
        let ping = r
            .connection
            .and_then(|c| c.ping)
            .map(|p| (p.interval_ms.unwrap_or(1000), p.timeout_ms.unwrap_or(3000)));
        let mut s = CarServices::default();
        for e in r.services {
            let Ok(channel) = u8::try_from(e.id) else {
                log::warn!("service id {} out of range", e.id);
                continue;
            };
            if channel == 0 {
                continue;
            }
            let kind = if let Some(sink) = e.media_sink {
                if !sink.video_modes.is_empty() {
                    let modes = sink
                        .video_modes
                        .iter()
                        .enumerate()
                        .filter_map(|(i, vm)| {
                            let (w, h) = ids::resolution::size(vm.resolution?)?;
                            Some(VideoModeInfo {
                                index: i as u32,
                                width: w,
                                height: h,
                                fps: ids::frame_rate::fps(
                                    vm.frame_rate.unwrap_or(ids::frame_rate::FPS_30),
                                ),
                                width_margin: vm.width_margin.unwrap_or(0),
                                height_margin: vm.height_margin.unwrap_or(0),
                                density: vm.density.unwrap_or(160),
                                codec: vm.codec.or(sink.codec).unwrap_or(codec::VIDEO_H264_BP),
                            })
                        })
                        .collect();
                    if s.video.is_none() {
                        s.video = Some(VideoService { channel, modes });
                        Kind::Video
                    } else {
                        s.other.push((channel, "secondary video"));
                        Kind::Other
                    }
                } else if let Some(f) = sink.audio_formats.first() {
                    s.audio.push(AudioService {
                        channel,
                        stream: sink.audio_stream.unwrap_or(0),
                        format: PcmFormat {
                            rate: f.sample_rate,
                            bits: f.bits,
                            channels: f.channels,
                        },
                    });
                    Kind::Audio
                } else {
                    s.other.push((channel, "media sink without configuration"));
                    Kind::Other
                }
            } else if let Some(src) = e.media_source {
                let f = src.audio_format.unwrap_or(AudioFormat {
                    sample_rate: 16000,
                    bits: 16,
                    channels: 1,
                });
                s.microphone = Some(MicService {
                    channel,
                    format: PcmFormat {
                        rate: f.sample_rate,
                        bits: f.bits,
                        channels: f.channels,
                    },
                });
                Kind::Microphone
            } else if let Some(inp) = e.input {
                let touchscreen = inp
                    .touchscreens
                    .first()
                    .map(|t| (t.width.max(0) as u32, t.height.max(0) as u32));
                s.input = Some(InputInfo {
                    channel,
                    keycodes: inp.keycodes,
                    touchscreen,
                });
                Kind::Input
            } else if let Some(sen) = e.sensors {
                s.sensors = Some(SensorInfo {
                    channel,
                    types: sen.sensors.iter().map(|x| x.sensor_type).collect(),
                });
                Kind::Sensors
            } else if let Some(bt) = e.bluetooth {
                s.bluetooth = Some(BluetoothInfo {
                    channel,
                    address: bt.car_address.unwrap_or_default(),
                    pairing_methods: bt.pairing_methods,
                });
                Kind::Bluetooth
            } else {
                let name = if e.navigation_status.is_some() {
                    "navigation status"
                } else if e.playback_status.is_some() {
                    "playback status"
                } else if e.phone_status.is_some() {
                    "phone status"
                } else if e.media_browser.is_some() {
                    "media browser"
                } else if e.notification.is_some() {
                    "notification"
                } else if e.radio.is_some() {
                    "radio"
                } else if e.vendor_extension.is_some() {
                    "vendor extension"
                } else if e.wifi_projection.is_some() {
                    "wifi projection"
                } else {
                    "unknown"
                };
                s.other.push((channel, name));
                Kind::Other
            };
            let media = match kind {
                Kind::Video => Some(codec::VIDEO_H264_BP),
                Kind::Audio => Some(codec::AUDIO_PCM),
                _ => None,
            }
            .map(|codec| MediaOut {
                codec,
                ready: false,
                max_unacked: 1,
                unacked: 0,
                session: 0,
                started: false,
            });
            self.channels[channel as usize] = Some(Channel {
                kind,
                open: false,
                media,
            });
        }
        (car, s, ping)
    }

    /// Asks the car to open a service channel.
    pub fn open_channel(&mut self, channel: u8) -> Result<(), Error> {
        if self.channels[channel as usize].is_none() {
            return Err(Error::Protocol(format!("channel {channel} not offered")));
        }
        let req = ChannelOpenRequest {
            priority: 0,
            service_id: channel as i32,
        };
        self.link.send(
            channel,
            true,
            control::CHANNEL_OPEN_REQUEST,
            &req.encode_to_vec(),
        )
    }

    fn on_channel_opened(
        &mut self,
        channel: u8,
        status: i32,
        ev: &mut Vec<Event>,
    ) -> Result<(), Error> {
        ev.push(Event::ChannelOpened { channel, status });
        let Some(c) = self.channels[channel as usize].as_mut() else {
            return Ok(());
        };
        if status != ids::status::SUCCESS {
            log::warn!("channel {channel}: open refused with status {status}");
            return Ok(());
        }
        c.open = true;
        match c.kind {
            Kind::Video | Kind::Audio => {
                let codec = c
                    .media
                    .as_ref()
                    .map(|m| m.codec)
                    .unwrap_or(codec::AUDIO_PCM);
                self.send(channel, media::SETUP, &MediaSetup { codec })?;
            }
            Kind::Input => {
                let keycodes = self
                    .services
                    .input
                    .as_ref()
                    .map(|i| i.keycodes.clone())
                    .unwrap_or_default();
                self.send(
                    channel,
                    input::KEY_BINDING_REQUEST,
                    &KeyBindingRequest { keycodes },
                )?;
            }
            Kind::Sensors => {
                let offered = self
                    .services
                    .sensors
                    .as_ref()
                    .map(|s| s.types.clone())
                    .unwrap_or_default();
                let wanted: Vec<i32> = self
                    .cfg
                    .sensors
                    .iter()
                    .copied()
                    .filter(|t| offered.contains(t))
                    .collect();
                for t in wanted {
                    self.send(
                        channel,
                        sensor::REQUEST,
                        &SensorRequest {
                            sensor_type: t,
                            min_period: 0,
                        },
                    )?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn media(&mut self, channel: u8) -> Result<&mut MediaOut, Error> {
        self.channels[channel as usize]
            .as_mut()
            .and_then(|c| c.media.as_mut())
            .ok_or_else(|| Error::Protocol(format!("channel {channel} is not a media channel")))
    }

    fn handle_media_sink(&mut self, m: Message, ev: &mut Vec<Event>) -> Result<(), Error> {
        match m.id {
            media::CONFIG => {
                let r: MediaConfig = decode(&m.payload)?;
                let st = self.media(m.channel)?;
                st.ready = r.status == MEDIA_CONFIG_READY;
                st.max_unacked = r.max_unacked.unwrap_or(1).max(1);
                if st.ready {
                    ev.push(Event::MediaReady {
                        channel: m.channel,
                        max_unacked: st.max_unacked,
                        config_indices: r.config_indices,
                    });
                } else {
                    log::info!("channel {}: media config status {}", m.channel, r.status);
                }
            }
            media::ACK => {
                let r: MediaAck = decode(&m.payload)?;
                let st = self.media(m.channel)?;
                st.unacked = st.unacked.saturating_sub(r.count.unwrap_or(1).max(1));
                ev.push(Event::MediaAcked { channel: m.channel });
            }
            media::VIDEO_FOCUS_NOTIFICATION => {
                let r: VideoFocusNotification = decode(&m.payload)?;
                ev.push(Event::VideoFocus {
                    channel: m.channel,
                    mode: r.mode.unwrap_or(ids::video_focus::PROJECTED),
                    unsolicited: r.unsolicited.unwrap_or(false),
                });
            }
            media::VIDEO_FOCUS_REQUEST => {
                let r: VideoFocusRequest = decode(&m.payload)?;
                let mode = r.mode.unwrap_or(ids::video_focus::PROJECTED);
                // The car asks for focus; confirm it.
                let n = VideoFocusNotification {
                    mode: Some(mode),
                    unsolicited: Some(false),
                };
                self.send(m.channel, media::VIDEO_FOCUS_NOTIFICATION, &n)?;
                ev.push(Event::VideoFocus {
                    channel: m.channel,
                    mode,
                    unsolicited: false,
                });
            }
            media::AUDIO_UNDERFLOW => {
                log::debug!("channel {}: audio underflow reported", m.channel)
            }
            other => log::debug!(
                "channel {}: unhandled media message {other:#06x}",
                m.channel
            ),
        }
        Ok(())
    }

    /// Starts a media stream on a ready channel.
    pub fn media_start(&mut self, channel: u8, config_index: u32) -> Result<(), Error> {
        let session = self.next_session;
        self.next_session += 1;
        let st = self.media(channel)?;
        if !st.ready {
            return Err(Error::Protocol(format!("channel {channel} not ready")));
        }
        st.session = session;
        st.started = true;
        st.unacked = 0;
        self.send(
            channel,
            media::START,
            &MediaStart {
                session_id: session,
                config_index,
            },
        )
    }

    pub fn media_stop(&mut self, channel: u8) -> Result<(), Error> {
        let st = self.media(channel)?;
        if !st.started {
            return Ok(());
        }
        st.started = false;
        self.send(channel, media::STOP, &Empty {})
    }

    pub fn media_started(&self, channel: u8) -> bool {
        self.channels[channel as usize]
            .as_ref()
            .and_then(|c| c.media.as_ref())
            .is_some_and(|m| m.started)
    }

    /// Sends codec configuration data (e.g. H.264 SPS/PPS) without timestamp.
    /// Head units acknowledge it like a media unit, so it takes a credit.
    pub fn media_codec_config(&mut self, channel: u8, data: &[u8]) -> Result<(), Error> {
        let st = self.media(channel)?;
        if !st.started || st.unacked >= st.max_unacked {
            return Err(Error::NoCredit);
        }
        st.unacked += 1;
        self.link.send(channel, false, media::CODEC_CONFIG, data)
    }

    /// Media units sent on `channel` and not acknowledged yet.
    pub fn media_unacked(&self, channel: u8) -> u32 {
        self.channels[channel as usize]
            .as_ref()
            .and_then(|c| c.media.as_ref())
            .map_or(0, |m| m.unacked)
    }

    /// Largest number of unacknowledged units the car accepts on `channel`.
    pub fn media_max_unacked(&self, channel: u8) -> u32 {
        self.channels[channel as usize]
            .as_ref()
            .and_then(|c| c.media.as_ref())
            .map_or(0, |m| m.max_unacked)
    }

    /// Forgets the units in flight: a head unit does not acknowledge what
    /// it received before it showed its own screen.
    pub fn media_reset_credit(&mut self, channel: u8) -> Result<(), Error> {
        self.media(channel)?.unacked = 0;
        Ok(())
    }

    /// Sets the channel up again; [`Event::MediaReady`] follows when the
    /// car accepts, then the stream has to be started anew.
    pub fn media_setup(&mut self, channel: u8) -> Result<(), Error> {
        let st = self.media(channel)?;
        let codec = st.codec;
        st.ready = false;
        st.started = false;
        st.unacked = 0;
        self.send(channel, media::SETUP, &MediaSetup { codec })
    }

    /// True if the car accepts another unacknowledged media unit.
    pub fn media_can_send(&self, channel: u8) -> bool {
        self.channels[channel as usize]
            .as_ref()
            .and_then(|c| c.media.as_ref())
            .is_some_and(|m| m.started && m.unacked < m.max_unacked)
    }

    /// Sends one media unit with a timestamp in microseconds.
    pub fn media_send(&mut self, channel: u8, timestamp_us: u64, data: &[u8]) -> Result<(), Error> {
        let st = self.media(channel)?;
        if !st.started || st.unacked >= st.max_unacked {
            return Err(Error::NoCredit);
        }
        st.unacked += 1;
        let mut body = Vec::with_capacity(8 + data.len());
        body.extend_from_slice(&timestamp_us.to_be_bytes());
        body.extend_from_slice(data);
        self.link.send(channel, false, media::DATA, &body)
    }

    pub fn request_audio_focus(&mut self, request: i32) -> Result<(), Error> {
        self.send(
            0,
            control::AUDIO_FOCUS_REQUEST,
            &AudioFocusRequest { request },
        )
    }

    pub fn request_nav_focus(&mut self, focus: i32) -> Result<(), Error> {
        self.send(
            0,
            control::NAV_FOCUS_REQUEST,
            &NavFocus { focus: Some(focus) },
        )
    }

    /// Asks the car for video focus (e.g. after the user returned to the
    /// projection).
    pub fn request_video_focus(&mut self, channel: u8, mode: i32) -> Result<(), Error> {
        self.send(
            channel,
            media::VIDEO_FOCUS_REQUEST,
            &VideoFocusRequest {
                mode: Some(mode),
                reason: None,
            },
        )
    }

    fn handle_microphone(&mut self, m: Message, ev: &mut Vec<Event>) -> Result<(), Error> {
        match m.id {
            // Some head units answer with the id of the request.
            media::MIC_RESPONSE | media::MIC_REQUEST => {
                let r: MicResponse = decode(&m.payload)?;
                if let Some(s) = r.session_id {
                    self.mic_session = s;
                }
                ev.push(Event::MicResponse { status: r.status });
            }
            media::DATA => {
                if m.payload.len() < 8 {
                    return Err(Error::Decode("short microphone data".into()));
                }
                let ts = u64::from_be_bytes(m.payload[..8].try_into().unwrap());
                self.send(
                    m.channel,
                    media::ACK,
                    &MediaAck {
                        session_id: self.mic_session,
                        count: Some(1),
                    },
                )?;
                ev.push(Event::MicData {
                    timestamp: ts,
                    data: m.payload[8..].to_vec(),
                });
            }
            media::CONFIG => {
                // Reply to a setup on the source channel; nothing to configure.
            }
            other => log::debug!("microphone: unhandled message {other:#06x}"),
        }
        Ok(())
    }

    /// Opens or closes the car microphone.
    pub fn microphone(&mut self, open: bool) -> Result<(), Error> {
        let ch = self
            .services
            .microphone
            .as_ref()
            .map(|m| m.channel)
            .ok_or(Error::Protocol("no microphone".into()))?;
        let req = MicRequest {
            open,
            noise_cancel: Some(false),
            echo_cancel: Some(false),
            max_unacked: Some(1),
        };
        self.send(ch, media::MIC_REQUEST, &req)
    }

    fn handle_input(&mut self, m: Message, ev: &mut Vec<Event>) -> Result<(), Error> {
        match m.id {
            input::REPORT => {
                let r: InputReport = decode(&m.payload)?;
                if let Some(t) = r.touch {
                    ev.push(Event::Input(InputEvent::Touch {
                        action: t.action.unwrap_or(ids::touch_action::MOVED),
                        index: t.action_index.unwrap_or(0),
                        pointers: t
                            .pointers
                            .iter()
                            .map(|p| Pointer {
                                id: p.id,
                                x: p.x,
                                y: p.y,
                            })
                            .collect(),
                    }));
                }
                if let Some(k) = r.keys {
                    for key in k.keys {
                        ev.push(Event::Input(InputEvent::Key {
                            code: key.code,
                            down: key.down,
                            long_press: key.long_press.unwrap_or(false),
                        }));
                    }
                }
                if let Some(rel) = r.relative {
                    for d in rel.deltas {
                        ev.push(Event::Input(InputEvent::Relative {
                            code: d.code,
                            delta: d.delta,
                        }));
                    }
                }
            }
            input::KEY_BINDING_RESPONSE => {
                let r: StatusReply = decode(&m.payload)?;
                ev.push(Event::KeysBound { status: r.status });
            }
            other => log::debug!("input: unhandled message {other:#06x}"),
        }
        Ok(())
    }

    /// Asks the car to pair with the Bluetooth adapter of the phone
    /// (`address` as `AA:BB:CC:DD:EE:FF`); the channel must be open.
    pub fn bluetooth_pair(&mut self, address: &str, method: i32) -> Result<(), Error> {
        let Some(channel) = self.services.bluetooth.as_ref().map(|b| b.channel) else {
            return Err(Error::Protocol("no Bluetooth service".into()));
        };
        self.send(
            channel,
            bluetooth::PAIRING_REQUEST,
            &BluetoothPairingRequest {
                phone_address: address.into(),
                method,
            },
        )
    }

    fn handle_bluetooth(&mut self, m: Message, ev: &mut Vec<Event>) -> Result<(), Error> {
        match m.id {
            bluetooth::PAIRING_RESPONSE => {
                let r: BluetoothPairingResponse = decode(&m.payload)?;
                ev.push(Event::BluetoothPairing {
                    status: r.status.unwrap_or(0),
                    already_paired: r.already_paired.unwrap_or(false),
                });
            }
            bluetooth::AUTH_DATA => {
                let r: BluetoothAuthData = decode(&m.payload)?;
                ev.push(Event::BluetoothAuthData(r.auth_data.unwrap_or_default()));
            }
            id => log::debug!(
                "bluetooth: unhandled message {id:#06x} ({} bytes)",
                m.payload.len()
            ),
        }
        Ok(())
    }

    fn handle_sensor(&mut self, m: Message, ev: &mut Vec<Event>) -> Result<(), Error> {
        match m.id {
            sensor::RESPONSE => {
                let r: StatusReply = decode(&m.payload)?;
                if r.status != ids::status::SUCCESS {
                    log::info!("sensor request refused with status {}", r.status);
                }
            }
            sensor::BATCH => {
                let b: SensorBatch = decode(&m.payload)?;
                for n in b.night_mode {
                    ev.push(Event::Sensor(SensorEvent::NightMode(
                        n.night.unwrap_or(false),
                    )));
                }
                for d in b.driving_status {
                    ev.push(Event::Sensor(SensorEvent::DrivingStatus(d.value)));
                }
                for l in b.location {
                    ev.push(Event::Sensor(SensorEvent::Location {
                        latitude_e7: l.latitude_e7,
                        longitude_e7: l.longitude_e7,
                        accuracy_e3: l.accuracy_e3,
                        altitude_e2: l.altitude_e2,
                        speed_e3: l.speed_e3,
                        bearing_e6: l.bearing_e6,
                    }));
                }
                for s in b.speed {
                    ev.push(Event::Sensor(SensorEvent::Speed {
                        speed_e3: s.speed_e3,
                    }));
                }
                for g in b.gear {
                    ev.push(Event::Sensor(SensorEvent::Gear(g.value)));
                }
                for p in b.parking_brake {
                    ev.push(Event::Sensor(SensorEvent::ParkingBrake(p.value)));
                }
            }
            sensor::ERROR => log::info!("sensor error reported ({} bytes)", m.payload.len()),
            other => log::debug!("sensor: unhandled message {other:#06x}"),
        }
        Ok(())
    }

    /// Sends a ping; the car answers with a ping response.
    pub fn ping(&mut self, timestamp_us: i64) -> Result<(), Error> {
        self.send(
            0,
            control::PING_REQUEST,
            &PingRequest {
                timestamp: timestamp_us,
                bug_report: None,
                data: None,
            },
        )
    }

    /// Ends the session; [`Event::Closed`] follows when the car confirms.
    pub fn bye_bye(&mut self, reason: i32) -> Result<(), Error> {
        if matches!(self.state, State::Closing | State::Closed) {
            return Ok(());
        }
        self.state = State::Closing;
        self.send(0, control::BYEBYE_REQUEST, &ByeByeRequest { reason })
    }
}
