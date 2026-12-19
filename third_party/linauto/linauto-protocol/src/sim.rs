//! Head unit side of a connection, without I/O.
//!
//! A small but complete counterpart used for tests and as a development
//! peer: it offers a configurable set of services, answers the phone like a
//! car does and records what it receives.

use prost::Message as _;

use crate::Error;
use crate::ids::{
    self, audio_stream, bluetooth, codec, control, input, media, sensor, sensor_type,
};
use crate::link::{Link, LinkEvent, Message, Role};
use crate::messages::*;
use crate::tls::{TlsConfig, TlsInfo};

#[derive(Clone)]
pub struct HeadUnitConfig {
    pub tls: TlsConfig,
    pub make: String,
    pub model: String,
    /// Offered video modes, in the order of the offer.
    pub video_modes: Vec<SimVideoMode>,
    /// Unacknowledged video units the head unit accepts.
    pub video_max_unacked: u32,
    pub touchscreen: (i32, i32),
    pub keycodes: Vec<i32>,
    pub sensors: Vec<i32>,
    /// Microphone format (rate, channels).
    pub microphone: Option<(u32, u32)>,
    /// Protocol version of the version request (major, minor).
    pub version: (u16, u16),
    /// When the head unit grants projected video focus.
    pub video_focus: SimVideoFocus,
    /// Like head units that bind their decoder to the projection surface
    /// at the media start: a video stream started without projected focus
    /// is acknowledged but not shown ([`SimEvent::VideoHidden`]).
    pub decoder_bound_at_start: bool,
    /// Bluetooth service: address of the head unit and its pairing methods.
    pub bluetooth: Option<(String, Vec<i32>)>,
    /// What the head unit answers to a pairing request.
    pub bluetooth_paired: bool,
}

/// When a simulated head unit grants projected video focus. Video units
/// that arrive before are discarded without acknowledgement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimVideoFocus {
    /// Unsolicited, together with the reply to the media setup.
    AfterSetup,
    /// Unsolicited, after the media start; focus requests before the
    /// first start stay unanswered.
    AfterStart,
    /// Only as the answer to a video focus request of the phone.
    OnRequest,
}

impl HeadUnitConfig {
    pub fn new(tls: TlsConfig) -> Self {
        Self {
            tls,
            make: "Simulated".into(),
            model: "Head unit".into(),
            video_modes: vec![SimVideoMode {
                resolution: 1,
                frame_rate: ids::frame_rate::FPS_30,
                margins: (0, 0),
                density: 140,
            }],
            video_max_unacked: 1,
            touchscreen: (800, 480),
            keycodes: vec![3, 4, 19, 20, 21, 22, 23, 85, 87, 88, 65536],
            sensors: vec![
                sensor_type::DRIVING_STATUS,
                sensor_type::NIGHT_MODE,
                sensor_type::LOCATION,
            ],
            microphone: Some((16000, 1)),
            version: (1, 6),
            video_focus: SimVideoFocus::AfterSetup,
            decoder_bound_at_start: false,
            bluetooth: None,
            bluetooth_paired: false,
        }
    }

    /// Offer of a head unit with a wide display: 1920x720 visible, the
    /// video modes carry margins that crop them to that aspect ratio
    /// (as offered by a head unit of a 2021 car).
    pub fn wide(tls: TlsConfig) -> Self {
        let fps = ids::frame_rate::FPS_60;
        Self {
            video_modes: vec![
                SimVideoMode {
                    resolution: 3,
                    frame_rate: fps,
                    margins: (0, 360),
                    density: 240,
                },
                SimVideoMode {
                    resolution: 2,
                    frame_rate: fps,
                    margins: (0, 240),
                    density: 160,
                },
                SimVideoMode {
                    resolution: 1,
                    frame_rate: fps,
                    margins: (0, 0),
                    density: 160,
                },
            ],
            video_max_unacked: 4,
            touchscreen: (1920, 720),
            ..Self::new(tls)
        }
    }

    /// Offer of a head unit that shows the picture in a part of its
    /// display: one mode with margins on both sides (1024x552 visible),
    /// and the whole picture announced as touch screen although positions
    /// come within the visible part (as offered by an aftermarket radio).
    pub fn padded(tls: TlsConfig) -> Self {
        Self {
            video_modes: vec![SimVideoMode {
                resolution: 2,
                frame_rate: ids::frame_rate::FPS_30,
                margins: (256, 168),
                density: 160,
            }],
            video_max_unacked: 16,
            touchscreen: (1280, 720),
            ..Self::new(tls)
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SimVideoMode {
    /// Resolution code, see [`ids::resolution`].
    pub resolution: i32,
    /// Frame rate code, see [`ids::frame_rate`].
    pub frame_rate: i32,
    /// Width and height margins.
    pub margins: (u32, u32),
    pub density: u32,
}

pub const CH_SENSORS: u8 = 1;
pub const CH_VIDEO: u8 = 3;
pub const CH_MEDIA_AUDIO: u8 = 4;
pub const CH_GUIDANCE_AUDIO: u8 = 5;
pub const CH_SYSTEM_AUDIO: u8 = 6;
pub const CH_INPUT: u8 = 8;
pub const CH_MICROPHONE: u8 = 9;
pub const CH_BLUETOOTH: u8 = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SimEvent {
    Secure(TlsInfo),
    VersionAnswered {
        major: u16,
        minor: u16,
        status: i16,
    },
    DiscoveryRequested {
        device_name: String,
    },
    ChannelOpened(u8),
    MediaSetup {
        channel: u8,
        codec: i32,
    },
    MediaStarted {
        channel: u8,
        session: i32,
        config_index: u32,
    },
    MediaStopped {
        channel: u8,
    },
    CodecConfig {
        channel: u8,
        data: Vec<u8>,
    },
    MediaData {
        channel: u8,
        timestamp: u64,
        data: Vec<u8>,
    },
    /// Video data the decoder discarded (no codec configuration since the
    /// car showed its own screen); not acknowledged.
    VideoDiscarded {
        timestamp: u64,
    },
    /// A video unit (codec configuration or picture) that arrived without
    /// projected video focus; not acknowledged.
    VideoUnfocused,
    /// Video unit acknowledged but not shown: the stream was started
    /// without projected focus ([`HeadUnitConfig::decoder_bound_at_start`]).
    VideoHidden {
        timestamp: u64,
    },
    /// The phone asked for video focus.
    VideoFocusRequested(i32),
    KeysRequested(Vec<i32>),
    SensorRequested(i32),
    /// The phone asked for a Bluetooth pairing; already answered.
    BluetoothPairingRequested {
        address: String,
        method: i32,
    },
    AudioFocusRequested(i32),
    MicrophoneRequested(bool),
    MicAcked,
    ByeBye {
        reason: i32,
    },
    Closed,
}

pub struct HeadUnit {
    cfg: HeadUnitConfig,
    link: Link,
    sessions: [i32; 256],
    mic_open: bool,
    ack_media: bool,
    /// The video decoder was reset by the native screen and needs codec
    /// configuration before it decodes (and acknowledges) again.
    video_needs_config: bool,
    /// Projected video focus granted.
    video_projected: bool,
    /// The video stream was started with projected focus.
    video_start_projected: bool,
    /// A video stream was started.
    video_started: bool,
}

impl HeadUnit {
    pub fn new(cfg: HeadUnitConfig) -> Result<Self, Error> {
        let link = Link::new(Role::HeadUnit, &cfg.tls)?;
        Ok(Self {
            cfg,
            link,
            sessions: [0; 256],
            mic_open: false,
            ack_media: true,
            video_needs_config: false,
            video_projected: false,
            video_start_projected: false,
            video_started: false,
        })
    }

    /// Sends the version request that opens a session.
    pub fn start(&mut self) -> Result<(), Error> {
        let mut body = Vec::new();
        body.extend_from_slice(&self.cfg.version.0.to_be_bytes());
        body.extend_from_slice(&self.cfg.version.1.to_be_bytes());
        self.link
            .send_clear(0, false, control::VERSION_REQUEST, &body)
    }

    /// Shows the native screen (`native`) or the projection again. Like a
    /// head unit that resets its decoder, video is discarded after the
    /// return until codec configuration arrives.
    pub fn send_video_focus(&mut self, native: bool) -> Result<(), Error> {
        let mode = if native {
            ids::video_focus::NATIVE
        } else {
            ids::video_focus::PROJECTED
        };
        self.set_video_focus(mode, true)
    }

    fn set_video_focus(&mut self, mode: i32, unsolicited: bool) -> Result<(), Error> {
        let projected =
            mode == ids::video_focus::PROJECTED || mode == ids::video_focus::PROJECTED_NO_INPUT;
        if self.video_projected && !projected {
            self.video_needs_config = true;
        }
        self.video_projected = projected;
        let n = VideoFocusNotification {
            mode: Some(mode),
            unsolicited: Some(unsolicited),
        };
        self.send(CH_VIDEO, media::VIDEO_FOCUS_NOTIFICATION, &n)
    }

    /// Stops acknowledging media units (to test flow control).
    pub fn set_ack_media(&mut self, ack: bool) {
        self.ack_media = ack;
    }

    pub fn take_output(&mut self) -> Vec<u8> {
        self.link.take_output()
    }

    pub fn feed(&mut self, data: &[u8]) -> Result<Vec<SimEvent>, Error> {
        let mut ev = Vec::new();
        for e in self.link.feed(data)? {
            match e {
                LinkEvent::Secure(info) => {
                    ev.push(SimEvent::Secure(info));
                    self.send(0, control::AUTH_COMPLETE, &AuthComplete { status: 0 })?;
                }
                LinkEvent::Message(m) => self.handle(m, &mut ev)?,
            }
        }
        Ok(ev)
    }

    fn send<M: prost::Message>(&mut self, channel: u8, id: u16, msg: &M) -> Result<(), Error> {
        self.link.send(channel, false, id, &msg.encode_to_vec())
    }

    fn handle(&mut self, m: Message, ev: &mut Vec<SimEvent>) -> Result<(), Error> {
        if m.control && m.id == control::CHANNEL_OPEN_REQUEST {
            let r: ChannelOpenRequest = decode(&m.payload)?;
            let ok = r.service_id == m.channel as i32;
            let status = if ok {
                ids::status::SUCCESS
            } else {
                ids::status::INVALID_CHANNEL
            };
            self.link.send(
                m.channel,
                true,
                control::CHANNEL_OPEN_RESPONSE,
                &StatusReply { status }.encode_to_vec(),
            )?;
            if ok {
                ev.push(SimEvent::ChannelOpened(m.channel));
            }
            return Ok(());
        }
        match (m.channel, m.id) {
            (0, control::VERSION_RESPONSE) => {
                let p = &m.payload;
                if p.len() < 6 {
                    return Err(Error::Decode("short version response".into()));
                }
                let major = u16::from_be_bytes([p[0], p[1]]);
                let minor = u16::from_be_bytes([p[2], p[3]]);
                let status = i16::from_be_bytes([p[4], p[5]]);
                ev.push(SimEvent::VersionAnswered {
                    major,
                    minor,
                    status,
                });
                self.link.start_handshake()?;
            }
            (0, control::DISCOVERY_REQUEST) => {
                let r: DiscoveryRequest = decode(&m.payload)?;
                ev.push(SimEvent::DiscoveryRequested {
                    device_name: r.device_name.unwrap_or_default(),
                });
                let resp = self.discovery_response();
                self.send(0, control::DISCOVERY_RESPONSE, &resp)?;
            }
            (0, control::PING_REQUEST) => {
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
            (0, control::AUDIO_FOCUS_REQUEST) => {
                let r: AudioFocusRequest = decode(&m.payload)?;
                ev.push(SimEvent::AudioFocusRequested(r.request));
                let state = if r.request == ids::focus_request::RELEASE {
                    ids::focus_state::LOSS
                } else {
                    ids::focus_state::GAIN
                };
                self.send(
                    0,
                    control::AUDIO_FOCUS_NOTIFICATION,
                    &AudioFocusNotification {
                        state,
                        unsolicited: Some(false),
                    },
                )?;
            }
            (0, control::BYEBYE_REQUEST) => {
                let r: ByeByeRequest = decode(&m.payload)?;
                ev.push(SimEvent::ByeBye { reason: r.reason });
                self.send(0, control::BYEBYE_RESPONSE, &Empty {})?;
            }
            (0, control::BYEBYE_RESPONSE) => ev.push(SimEvent::Closed),
            (0, other) => log::debug!("sim: control message {other}"),
            (CH_MICROPHONE, media::MIC_REQUEST) => {
                let r: MicRequest = decode(&m.payload)?;
                self.mic_open = r.open;
                ev.push(SimEvent::MicrophoneRequested(r.open));
                self.send(
                    CH_MICROPHONE,
                    media::MIC_RESPONSE,
                    &MicResponse {
                        status: 0,
                        session_id: Some(1),
                    },
                )?;
            }
            (CH_MICROPHONE, media::ACK) => ev.push(SimEvent::MicAcked),
            (CH_INPUT, input::KEY_BINDING_REQUEST) => {
                let r: KeyBindingRequest = decode(&m.payload)?;
                let status = if r.keycodes.iter().all(|k| self.cfg.keycodes.contains(k)) {
                    ids::status::SUCCESS
                } else {
                    ids::status::KEYCODE_NOT_BOUND
                };
                ev.push(SimEvent::KeysRequested(r.keycodes));
                self.send(
                    CH_INPUT,
                    input::KEY_BINDING_RESPONSE,
                    &StatusReply { status },
                )?;
            }
            (CH_SENSORS, sensor::REQUEST) => {
                let r: SensorRequest = decode(&m.payload)?;
                ev.push(SimEvent::SensorRequested(r.sensor_type));
                self.send(CH_SENSORS, sensor::RESPONSE, &StatusReply { status: 0 })?;
                match r.sensor_type {
                    sensor_type::NIGHT_MODE => self.send_night_mode(false)?,
                    sensor_type::DRIVING_STATUS => {
                        self.send_driving_status(ids::driving_status::UNRESTRICTED)?
                    }
                    _ => {}
                }
            }
            (CH_BLUETOOTH, bluetooth::PAIRING_REQUEST) => {
                let r: BluetoothPairingRequest = decode(&m.payload)?;
                ev.push(SimEvent::BluetoothPairingRequested {
                    address: r.phone_address,
                    method: r.method,
                });
                let reply = BluetoothPairingResponse {
                    status: Some(0),
                    already_paired: Some(self.cfg.bluetooth_paired),
                };
                self.send(CH_BLUETOOTH, bluetooth::PAIRING_RESPONSE, &reply)?;
            }
            (ch, media::SETUP) => {
                let r: MediaSetup = decode(&m.payload)?;
                ev.push(SimEvent::MediaSetup {
                    channel: ch,
                    codec: r.codec,
                });
                let max = if ch == CH_VIDEO {
                    self.cfg.video_max_unacked
                } else {
                    1
                };
                let cfg = MediaConfig {
                    status: MEDIA_CONFIG_READY,
                    max_unacked: Some(max),
                    config_indices: vec![0],
                };
                self.send(ch, media::CONFIG, &cfg)?;
                if ch == CH_VIDEO && self.cfg.video_focus == SimVideoFocus::AfterSetup {
                    self.set_video_focus(ids::video_focus::PROJECTED, false)?;
                }
            }
            (ch, media::START) => {
                let r: MediaStart = decode(&m.payload)?;
                self.sessions[ch as usize] = r.session_id;
                if ch == CH_VIDEO {
                    self.video_started = true;
                    self.video_start_projected = self.video_projected;
                }
                ev.push(SimEvent::MediaStarted {
                    channel: ch,
                    session: r.session_id,
                    config_index: r.config_index,
                });
                if ch == CH_VIDEO && self.cfg.video_focus == SimVideoFocus::AfterStart {
                    self.set_video_focus(ids::video_focus::PROJECTED, true)?;
                }
            }
            (CH_VIDEO, media::VIDEO_FOCUS_REQUEST) => {
                let r: VideoFocusRequest = decode(&m.payload)?;
                let mode = r.mode.unwrap_or(ids::video_focus::PROJECTED);
                ev.push(SimEvent::VideoFocusRequested(mode));
                if self.cfg.video_focus != SimVideoFocus::AfterStart || self.video_started {
                    self.set_video_focus(mode, false)?;
                }
            }
            (ch, media::STOP) => ev.push(SimEvent::MediaStopped { channel: ch }),
            (CH_VIDEO, media::CODEC_CONFIG | media::DATA) if !self.video_projected => {
                ev.push(SimEvent::VideoUnfocused)
            }
            (ch, media::CODEC_CONFIG) if ch != CH_INPUT && ch != CH_SENSORS => {
                ev.push(SimEvent::CodecConfig {
                    channel: ch,
                    data: m.payload,
                });
                if ch == CH_VIDEO {
                    self.video_needs_config = false;
                }
                // Head units acknowledge codec configuration like media data.
                if self.ack_media {
                    let session_id = self.sessions[ch as usize];
                    self.send(
                        ch,
                        media::ACK,
                        &MediaAck {
                            session_id,
                            count: Some(1),
                        },
                    )?;
                }
            }
            (ch, media::DATA) if ch != CH_MICROPHONE => {
                if m.payload.len() < 8 {
                    return Err(Error::Decode("short media data".into()));
                }
                let timestamp = u64::from_be_bytes(m.payload[..8].try_into().unwrap());
                if ch == CH_VIDEO && self.video_needs_config {
                    ev.push(SimEvent::VideoDiscarded { timestamp });
                    return Ok(());
                }
                if ch == CH_VIDEO && self.cfg.decoder_bound_at_start && !self.video_start_projected
                {
                    ev.push(SimEvent::VideoHidden { timestamp });
                    if self.ack_media {
                        let session_id = self.sessions[ch as usize];
                        self.send(
                            ch,
                            media::ACK,
                            &MediaAck {
                                session_id,
                                count: Some(1),
                            },
                        )?;
                    }
                    return Ok(());
                }
                ev.push(SimEvent::MediaData {
                    channel: ch,
                    timestamp,
                    data: m.payload[8..].to_vec(),
                });
                if self.ack_media {
                    let session_id = self.sessions[ch as usize];
                    self.send(
                        ch,
                        media::ACK,
                        &MediaAck {
                            session_id,
                            count: Some(1),
                        },
                    )?;
                }
            }
            (ch, id) => log::debug!("sim: channel {ch} message {id:#06x}"),
        }
        Ok(())
    }

    fn discovery_response(&self) -> DiscoveryResponse {
        let c = &self.cfg;
        let mut services = vec![
            ServiceEntry {
                id: CH_SENSORS as i32,
                sensors: Some(SensorService {
                    sensors: c
                        .sensors
                        .iter()
                        .map(|&t| SensorEntry { sensor_type: t })
                        .collect(),
                }),
                ..Default::default()
            },
            ServiceEntry {
                id: CH_VIDEO as i32,
                media_sink: Some(MediaSinkService {
                    codec: Some(codec::VIDEO_H264_BP),
                    video_modes: c
                        .video_modes
                        .iter()
                        .map(|m| VideoMode {
                            resolution: Some(m.resolution),
                            frame_rate: Some(m.frame_rate),
                            width_margin: Some(m.margins.0),
                            height_margin: Some(m.margins.1),
                            density: Some(m.density),
                            ..Default::default()
                        })
                        .collect(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        ];
        for (ch, stream, rate, channels) in [
            (CH_MEDIA_AUDIO, audio_stream::MEDIA, 48000, 2),
            (CH_GUIDANCE_AUDIO, audio_stream::GUIDANCE, 16000, 1),
            (CH_SYSTEM_AUDIO, audio_stream::SYSTEM, 16000, 1),
        ] {
            services.push(ServiceEntry {
                id: ch as i32,
                media_sink: Some(MediaSinkService {
                    codec: Some(codec::AUDIO_PCM),
                    audio_stream: Some(stream),
                    audio_formats: vec![AudioFormat {
                        sample_rate: rate,
                        bits: 16,
                        channels,
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            });
        }
        services.push(ServiceEntry {
            id: CH_INPUT as i32,
            input: Some(InputService {
                keycodes: c.keycodes.clone(),
                touchscreens: vec![TouchSurface {
                    width: c.touchscreen.0,
                    height: c.touchscreen.1,
                }],
                ..Default::default()
            }),
            ..Default::default()
        });
        if let Some((rate, channels)) = c.microphone {
            services.push(ServiceEntry {
                id: CH_MICROPHONE as i32,
                media_source: Some(MediaSourceService {
                    codec: Some(codec::AUDIO_PCM),
                    audio_format: Some(AudioFormat {
                        sample_rate: rate,
                        bits: 16,
                        channels,
                    }),
                    available_in_call: Some(true),
                }),
                ..Default::default()
            });
        }
        if let Some((address, methods)) = &c.bluetooth {
            services.push(ServiceEntry {
                id: CH_BLUETOOTH as i32,
                bluetooth: Some(BluetoothService {
                    car_address: Some(address.clone()),
                    pairing_methods: methods.clone(),
                }),
                ..Default::default()
            });
        }
        DiscoveryResponse {
            services,
            vehicle: Some(VehicleInfo {
                make: Some(c.make.clone()),
                model: Some(c.model.clone()),
                unit_make: Some(c.make.clone()),
                unit_model: Some(c.model.clone()),
                ..Default::default()
            }),
            connection: Some(ConnectionSettings {
                ping: Some(PingSettings {
                    timeout_ms: Some(3000),
                    interval_ms: Some(1000),
                    ..Default::default()
                }),
            }),
            ..Default::default()
        }
    }

    pub fn send_touch(&mut self, action: i32, x: u32, y: u32) -> Result<(), Error> {
        let report = InputReport {
            timestamp: 0,
            touch: Some(TouchReport {
                pointers: vec![TouchPointer { x, y, id: 0 }],
                action_index: Some(0),
                action: Some(action),
            }),
            keys: None,
            relative: None,
            touchpad: None,
        };
        self.send(CH_INPUT, input::REPORT, &report)
    }

    pub fn send_key(&mut self, code: u32, down: bool) -> Result<(), Error> {
        let report = InputReport {
            timestamp: 0,
            touch: None,
            keys: Some(KeyReport {
                keys: vec![KeyState {
                    code,
                    down,
                    meta: 0,
                    long_press: Some(false),
                }],
            }),
            relative: None,
            touchpad: None,
        };
        self.send(CH_INPUT, input::REPORT, &report)
    }

    pub fn send_night_mode(&mut self, night: bool) -> Result<(), Error> {
        let b = SensorBatch {
            night_mode: vec![NightModeSample { night: Some(night) }],
            ..Default::default()
        };
        self.send(CH_SENSORS, sensor::BATCH, &b)
    }

    pub fn send_driving_status(&mut self, status: i32) -> Result<(), Error> {
        let b = SensorBatch {
            driving_status: vec![IntSample { value: status }],
            ..Default::default()
        };
        self.send(CH_SENSORS, sensor::BATCH, &b)
    }

    /// Sends an audio focus change that the phone did not ask for.
    pub fn send_audio_focus(&mut self, state: i32) -> Result<(), Error> {
        self.send(
            0,
            control::AUDIO_FOCUS_NOTIFICATION,
            &AudioFocusNotification {
                state,
                unsolicited: Some(true),
            },
        )
    }

    /// Sends microphone samples if the phone opened the microphone.
    pub fn send_microphone(&mut self, timestamp_us: u64, pcm: &[u8]) -> Result<bool, Error> {
        if !self.mic_open {
            return Ok(false);
        }
        let mut body = timestamp_us.to_be_bytes().to_vec();
        body.extend_from_slice(pcm);
        self.link.send(CH_MICROPHONE, false, media::DATA, &body)?;
        Ok(true)
    }

    /// Sends what the head unit shows for the Bluetooth pairing.
    pub fn send_bluetooth_auth(&mut self, data: &str) -> Result<(), Error> {
        self.send(
            CH_BLUETOOTH,
            bluetooth::AUTH_DATA,
            &BluetoothAuthData {
                auth_data: Some(data.into()),
            },
        )
    }

    pub fn bye_bye(&mut self, reason: i32) -> Result<(), Error> {
        self.send(0, control::BYEBYE_REQUEST, &ByeByeRequest { reason })
    }
}
