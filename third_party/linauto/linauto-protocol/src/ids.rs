//! Message identifiers. Every message body starts with a big endian u16 id.

/// Control channel (channel 0) and the channel control messages that are
/// sent with [`crate::frame::FLAG_CONTROL`] on service channels.
pub mod control {
    pub const VERSION_REQUEST: u16 = 1;
    pub const VERSION_RESPONSE: u16 = 2;
    pub const TLS_HANDSHAKE: u16 = 3;
    pub const AUTH_COMPLETE: u16 = 4;
    pub const DISCOVERY_REQUEST: u16 = 5;
    pub const DISCOVERY_RESPONSE: u16 = 6;
    pub const CHANNEL_OPEN_REQUEST: u16 = 7;
    pub const CHANNEL_OPEN_RESPONSE: u16 = 8;
    pub const CHANNEL_CLOSE: u16 = 9;
    pub const PING_REQUEST: u16 = 11;
    pub const PING_RESPONSE: u16 = 12;
    pub const NAV_FOCUS_REQUEST: u16 = 13;
    pub const NAV_FOCUS_NOTIFICATION: u16 = 14;
    pub const BYEBYE_REQUEST: u16 = 15;
    pub const BYEBYE_RESPONSE: u16 = 16;
    pub const VOICE_SESSION: u16 = 17;
    pub const AUDIO_FOCUS_REQUEST: u16 = 18;
    pub const AUDIO_FOCUS_NOTIFICATION: u16 = 19;
    pub const BATTERY_STATUS: u16 = 23;
    pub const CALL_AVAILABILITY: u16 = 24;
}

/// Media channels (video and audio sinks of the car, microphone source).
pub mod media {
    pub const DATA: u16 = 0x0000;
    pub const CODEC_CONFIG: u16 = 0x0001;
    pub const SETUP: u16 = 0x8000;
    pub const START: u16 = 0x8001;
    pub const STOP: u16 = 0x8002;
    pub const CONFIG: u16 = 0x8003;
    pub const ACK: u16 = 0x8004;
    pub const MIC_REQUEST: u16 = 0x8005;
    pub const MIC_RESPONSE: u16 = 0x8006;
    pub const VIDEO_FOCUS_REQUEST: u16 = 0x8007;
    pub const VIDEO_FOCUS_NOTIFICATION: u16 = 0x8008;
    pub const UI_CONFIG_REQUEST: u16 = 0x8009;
    pub const UI_CONFIG_REPLY: u16 = 0x800a;
    pub const AUDIO_UNDERFLOW: u16 = 0x800b;
}

/// Input channel of the car.
pub mod input {
    pub const REPORT: u16 = 0x8001;
    pub const KEY_BINDING_REQUEST: u16 = 0x8002;
    pub const KEY_BINDING_RESPONSE: u16 = 0x8003;
    pub const FEEDBACK: u16 = 0x8004;
}

/// Sensor channel of the car.
pub mod sensor {
    pub const REQUEST: u16 = 0x8001;
    pub const RESPONSE: u16 = 0x8002;
    pub const BATCH: u16 = 0x8003;
    pub const ERROR: u16 = 0x8004;
}

/// Media codec identifiers.
pub mod bluetooth {
    pub const PAIRING_REQUEST: u16 = 0x8001;
    pub const PAIRING_RESPONSE: u16 = 0x8002;
    pub const AUTH_DATA: u16 = 0x8003;
}

pub mod pairing_method {
    pub const OUT_OF_BAND: i32 = 1;
    pub const NUMERIC_COMPARISON: i32 = 2;
    pub const PASSKEY_ENTRY: i32 = 3;
    pub const PIN: i32 = 4;
}

pub mod codec {
    pub const AUDIO_PCM: i32 = 1;
    pub const AUDIO_AAC_LC: i32 = 2;
    pub const VIDEO_H264_BP: i32 = 3;
    pub const AUDIO_AAC_LC_ADTS: i32 = 4;
    pub const VIDEO_VP9: i32 = 5;
    pub const VIDEO_AV1: i32 = 6;
    pub const VIDEO_H265: i32 = 7;
}

/// Status codes used in responses.
pub mod status {
    pub const SUCCESS: i32 = 0;
    pub const NO_COMPATIBLE_VERSION: i32 = -1;
    pub const INVALID_SERVICE: i32 = -4;
    pub const INVALID_CHANNEL: i32 = -5;
    pub const INTERNAL_ERROR: i32 = -7;
    pub const INVALID_SENSOR: i32 = -9;
    pub const KEYCODE_NOT_BOUND: i32 = -18;
}

/// Audio stream types of car audio sinks.
pub mod audio_stream {
    pub const GUIDANCE: i32 = 1;
    pub const SYSTEM: i32 = 2;
    pub const MEDIA: i32 = 3;
    pub const TELEPHONY: i32 = 4;
}

/// Audio focus requests (phone to car).
pub mod focus_request {
    pub const GAIN: i32 = 1;
    pub const GAIN_TRANSIENT: i32 = 2;
    pub const GAIN_TRANSIENT_MAY_DUCK: i32 = 3;
    pub const RELEASE: i32 = 4;
}

/// Audio focus states (car to phone).
pub mod focus_state {
    pub const GAIN: i32 = 1;
    pub const GAIN_TRANSIENT: i32 = 2;
    pub const LOSS: i32 = 3;
    pub const LOSS_TRANSIENT_CAN_DUCK: i32 = 4;
    pub const LOSS_TRANSIENT: i32 = 5;
    pub const GAIN_MEDIA_ONLY: i32 = 6;
    pub const GAIN_TRANSIENT_GUIDANCE_ONLY: i32 = 7;
}

/// Video focus modes.
pub mod video_focus {
    pub const PROJECTED: i32 = 1;
    pub const NATIVE: i32 = 2;
    pub const NATIVE_TRANSIENT: i32 = 3;
    pub const PROJECTED_NO_INPUT: i32 = 4;
}

/// Sensor types.
pub mod sensor_type {
    pub const LOCATION: i32 = 1;
    pub const COMPASS: i32 = 2;
    pub const SPEED: i32 = 3;
    pub const RPM: i32 = 4;
    pub const ODOMETER: i32 = 5;
    pub const FUEL: i32 = 6;
    pub const PARKING_BRAKE: i32 = 7;
    pub const GEAR: i32 = 8;
    pub const NIGHT_MODE: i32 = 10;
    pub const DRIVING_STATUS: i32 = 13;
}

/// Bits of the driving status sensor.
pub mod driving_status {
    pub const UNRESTRICTED: i32 = 0;
    pub const NO_VIDEO: i32 = 1;
    pub const NO_KEYBOARD_INPUT: i32 = 2;
    pub const NO_VOICE_INPUT: i32 = 4;
    pub const NO_CONFIG: i32 = 8;
    pub const LIMIT_MESSAGE_LEN: i32 = 16;
}

/// Touch actions (Android MotionEvent action values).
pub mod touch_action {
    pub const DOWN: i32 = 0;
    pub const UP: i32 = 1;
    pub const MOVED: i32 = 2;
    pub const POINTER_DOWN: i32 = 5;
    pub const POINTER_UP: i32 = 6;
}

/// Reasons sent with a bye-bye request.
pub mod byebye {
    pub const USER_SELECTION: i32 = 1;
    pub const DEVICE_SWITCH: i32 = 2;
    pub const NOT_SUPPORTED: i32 = 3;
    pub const NOT_CURRENTLY_SUPPORTED: i32 = 4;
    pub const PROBE_SUPPORTED: i32 = 5;
}

/// Video resolutions offered by the car.
pub mod resolution {
    /// Returns width and height for a resolution code.
    pub fn size(code: i32) -> Option<(u32, u32)> {
        Some(match code {
            1 => (800, 480),
            2 => (1280, 720),
            3 => (1920, 1080),
            4 => (2560, 1440),
            5 => (3840, 2160),
            6 => (720, 1280),
            7 => (1080, 1920),
            8 => (1440, 2560),
            9 => (2160, 3840),
            _ => return None,
        })
    }
}

/// Frame rate codes.
pub mod frame_rate {
    pub const FPS_60: i32 = 1;
    pub const FPS_30: i32 = 2;

    pub fn fps(code: i32) -> u32 {
        if code == FPS_60 { 60 } else { 30 }
    }
}

/// Android key codes the car reports through the input channel.
pub mod keycode {
    pub const HOME: u32 = 3;
    pub const BACK: u32 = 4;
    pub const CALL: u32 = 5;
    pub const ENDCALL: u32 = 6;
    pub const DPAD_UP: u32 = 19;
    pub const DPAD_DOWN: u32 = 20;
    pub const DPAD_LEFT: u32 = 21;
    pub const DPAD_RIGHT: u32 = 22;
    pub const DPAD_CENTER: u32 = 23;
    pub const ENTER: u32 = 66;
    pub const SEARCH: u32 = 84;
    pub const MEDIA_PLAY_PAUSE: u32 = 85;
    pub const MEDIA_STOP: u32 = 86;
    pub const MEDIA_NEXT: u32 = 87;
    pub const MEDIA_PREVIOUS: u32 = 88;
    pub const MEDIA_PLAY: u32 = 126;
    pub const MEDIA_PAUSE: u32 = 127;
    pub const CONTACTS: u32 = 207;
    pub const MUSIC: u32 = 209;
    pub const VOICE_ASSIST: u32 = 231;
    pub const ROTARY_CONTROLLER: u32 = 65536;
    pub const MEDIA: u32 = 65537;
    pub const NAVIGATION: u32 = 65538;
    pub const RADIO: u32 = 65539;
}
