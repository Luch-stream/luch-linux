//! Protobuf message bodies (proto2 wire format).
//!
//! Only the fields this implementation reads or writes are declared; unknown
//! fields are skipped on decoding. Enumerations are carried as plain `i32`,
//! see [`crate::ids`] for the values.

use prost::Message;

/// A message without fields, also used to detect the presence of a
/// sub-message whose content is not interpreted.
#[derive(Clone, PartialEq, Message)]
pub struct Empty {}

// ---------------------------------------------------------------- control

#[derive(Clone, PartialEq, Message)]
pub struct AuthComplete {
    #[prost(int32, required, tag = "1")]
    pub status: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct DiscoveryRequest {
    #[prost(bytes = "vec", optional, tag = "1")]
    pub icon_small: Option<Vec<u8>>,
    #[prost(bytes = "vec", optional, tag = "2")]
    pub icon_medium: Option<Vec<u8>>,
    #[prost(bytes = "vec", optional, tag = "3")]
    pub icon_large: Option<Vec<u8>>,
    #[prost(string, optional, tag = "4")]
    pub label: Option<String>,
    #[prost(string, optional, tag = "5")]
    pub device_name: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct DiscoveryResponse {
    #[prost(message, repeated, tag = "1")]
    pub services: Vec<ServiceEntry>,
    #[prost(string, optional, tag = "2")]
    pub make: Option<String>,
    #[prost(string, optional, tag = "3")]
    pub model: Option<String>,
    #[prost(string, optional, tag = "4")]
    pub year: Option<String>,
    #[prost(string, optional, tag = "5")]
    pub vehicle_id: Option<String>,
    #[prost(int32, optional, tag = "6")]
    pub driver_position: Option<i32>,
    #[prost(string, optional, tag = "7")]
    pub unit_make: Option<String>,
    #[prost(string, optional, tag = "8")]
    pub unit_model: Option<String>,
    #[prost(string, optional, tag = "9")]
    pub unit_build: Option<String>,
    #[prost(string, optional, tag = "10")]
    pub unit_version: Option<String>,
    #[prost(int32, optional, tag = "13")]
    pub session_configuration: Option<i32>,
    #[prost(string, optional, tag = "14")]
    pub display_name: Option<String>,
    #[prost(message, optional, tag = "16")]
    pub connection: Option<ConnectionSettings>,
    #[prost(message, optional, tag = "17")]
    pub vehicle: Option<VehicleInfo>,
}

#[derive(Clone, PartialEq, Message)]
pub struct VehicleInfo {
    #[prost(string, optional, tag = "1")]
    pub make: Option<String>,
    #[prost(string, optional, tag = "2")]
    pub model: Option<String>,
    #[prost(string, optional, tag = "3")]
    pub year: Option<String>,
    #[prost(string, optional, tag = "4")]
    pub vehicle_id: Option<String>,
    #[prost(string, optional, tag = "5")]
    pub unit_make: Option<String>,
    #[prost(string, optional, tag = "6")]
    pub unit_model: Option<String>,
    #[prost(string, optional, tag = "7")]
    pub unit_build: Option<String>,
    #[prost(string, optional, tag = "8")]
    pub unit_version: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ConnectionSettings {
    #[prost(message, optional, tag = "1")]
    pub ping: Option<PingSettings>,
}

#[derive(Clone, PartialEq, Message)]
pub struct PingSettings {
    #[prost(uint32, optional, tag = "1")]
    pub timeout_ms: Option<u32>,
    #[prost(uint32, optional, tag = "2")]
    pub interval_ms: Option<u32>,
    #[prost(uint32, optional, tag = "3")]
    pub high_latency_ms: Option<u32>,
    #[prost(uint32, optional, tag = "4")]
    pub tracked_count: Option<u32>,
}

/// One service of the car. The channel used for the service is its id.
#[derive(Clone, PartialEq, Message)]
pub struct ServiceEntry {
    #[prost(int32, required, tag = "1")]
    pub id: i32,
    #[prost(message, optional, tag = "2")]
    pub sensors: Option<SensorService>,
    #[prost(message, optional, tag = "3")]
    pub media_sink: Option<MediaSinkService>,
    #[prost(message, optional, tag = "4")]
    pub input: Option<InputService>,
    #[prost(message, optional, tag = "5")]
    pub media_source: Option<MediaSourceService>,
    #[prost(message, optional, tag = "6")]
    pub bluetooth: Option<BluetoothService>,
    #[prost(message, optional, tag = "7")]
    pub radio: Option<Empty>,
    #[prost(message, optional, tag = "8")]
    pub navigation_status: Option<Empty>,
    #[prost(message, optional, tag = "9")]
    pub playback_status: Option<Empty>,
    #[prost(message, optional, tag = "10")]
    pub phone_status: Option<Empty>,
    #[prost(message, optional, tag = "11")]
    pub media_browser: Option<Empty>,
    #[prost(message, optional, tag = "12")]
    pub vendor_extension: Option<Empty>,
    #[prost(message, optional, tag = "13")]
    pub notification: Option<Empty>,
    #[prost(message, optional, tag = "14")]
    pub wifi_projection: Option<Empty>,
}

#[derive(Clone, PartialEq, Message)]
pub struct SensorService {
    #[prost(message, repeated, tag = "1")]
    pub sensors: Vec<SensorEntry>,
}

#[derive(Clone, PartialEq, Message)]
pub struct SensorEntry {
    #[prost(int32, required, tag = "1")]
    pub sensor_type: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct MediaSinkService {
    #[prost(int32, optional, tag = "1")]
    pub codec: Option<i32>,
    #[prost(int32, optional, tag = "2")]
    pub audio_stream: Option<i32>,
    #[prost(message, repeated, tag = "3")]
    pub audio_formats: Vec<AudioFormat>,
    #[prost(message, repeated, tag = "4")]
    pub video_modes: Vec<VideoMode>,
    #[prost(bool, optional, tag = "5")]
    pub available_in_call: Option<bool>,
    #[prost(uint32, optional, tag = "6")]
    pub display_id: Option<u32>,
    #[prost(int32, optional, tag = "7")]
    pub display_type: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct AudioFormat {
    #[prost(uint32, required, tag = "1")]
    pub sample_rate: u32,
    #[prost(uint32, required, tag = "2")]
    pub bits: u32,
    #[prost(uint32, required, tag = "3")]
    pub channels: u32,
}

#[derive(Clone, PartialEq, Message)]
pub struct VideoMode {
    #[prost(int32, optional, tag = "1")]
    pub resolution: Option<i32>,
    #[prost(int32, optional, tag = "2")]
    pub frame_rate: Option<i32>,
    #[prost(uint32, optional, tag = "3")]
    pub width_margin: Option<u32>,
    #[prost(uint32, optional, tag = "4")]
    pub height_margin: Option<u32>,
    #[prost(uint32, optional, tag = "5")]
    pub density: Option<u32>,
    #[prost(uint32, optional, tag = "6")]
    pub decoder_depth: Option<u32>,
    #[prost(uint32, optional, tag = "7")]
    pub viewing_distance: Option<u32>,
    #[prost(uint32, optional, tag = "8")]
    pub pixel_aspect_e4: Option<u32>,
    #[prost(uint32, optional, tag = "9")]
    pub real_density: Option<u32>,
    #[prost(int32, optional, tag = "10")]
    pub codec: Option<i32>,
    #[prost(message, optional, tag = "11")]
    pub ui: Option<UiSettings>,
}

#[derive(Clone, PartialEq, Message)]
pub struct UiSettings {
    #[prost(message, optional, tag = "1")]
    pub margins: Option<Insets>,
    #[prost(message, optional, tag = "2")]
    pub content_insets: Option<Insets>,
    #[prost(message, optional, tag = "3")]
    pub stable_insets: Option<Insets>,
    #[prost(int32, optional, tag = "4")]
    pub theme: Option<i32>,
}

#[derive(Clone, Copy, PartialEq, Message)]
pub struct Insets {
    #[prost(uint32, optional, tag = "1")]
    pub top: Option<u32>,
    #[prost(uint32, optional, tag = "2")]
    pub bottom: Option<u32>,
    #[prost(uint32, optional, tag = "3")]
    pub left: Option<u32>,
    #[prost(uint32, optional, tag = "4")]
    pub right: Option<u32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct InputService {
    #[prost(int32, repeated, packed = "true", tag = "1")]
    pub keycodes: Vec<i32>,
    #[prost(message, repeated, tag = "2")]
    pub touchscreens: Vec<TouchSurface>,
    #[prost(message, repeated, tag = "3")]
    pub touchpads: Vec<TouchSurface>,
    #[prost(uint32, optional, tag = "5")]
    pub display_id: Option<u32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct TouchSurface {
    #[prost(int32, required, tag = "1")]
    pub width: i32,
    #[prost(int32, required, tag = "2")]
    pub height: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct MediaSourceService {
    #[prost(int32, optional, tag = "1")]
    pub codec: Option<i32>,
    #[prost(message, optional, tag = "2")]
    pub audio_format: Option<AudioFormat>,
    #[prost(bool, optional, tag = "3")]
    pub available_in_call: Option<bool>,
}

#[derive(Clone, PartialEq, Message)]
pub struct BluetoothService {
    #[prost(string, optional, tag = "1")]
    pub car_address: Option<String>,
    #[prost(int32, repeated, packed = "true", tag = "2")]
    pub pairing_methods: Vec<i32>,
}

/// The phone asks the car to pair over Bluetooth.
#[derive(Clone, PartialEq, Message)]
pub struct BluetoothPairingRequest {
    #[prost(string, required, tag = "1")]
    pub phone_address: String,
    #[prost(int32, required, tag = "2")]
    pub method: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct BluetoothPairingResponse {
    #[prost(int32, optional, tag = "1")]
    pub status: Option<i32>,
    #[prost(bool, optional, tag = "2")]
    pub already_paired: Option<bool>,
}

/// What the car shows for the pairing: the number to compare, the passkey
/// or the PIN.
#[derive(Clone, PartialEq, Message)]
pub struct BluetoothAuthData {
    #[prost(string, optional, tag = "1")]
    pub auth_data: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ChannelOpenRequest {
    #[prost(sint32, required, tag = "1")]
    pub priority: i32,
    #[prost(int32, required, tag = "2")]
    pub service_id: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct StatusReply {
    #[prost(int32, required, tag = "1")]
    pub status: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct PingRequest {
    #[prost(int64, required, tag = "1")]
    pub timestamp: i64,
    #[prost(bool, optional, tag = "2")]
    pub bug_report: Option<bool>,
    #[prost(bytes = "vec", optional, tag = "3")]
    pub data: Option<Vec<u8>>,
}

#[derive(Clone, PartialEq, Message)]
pub struct PingResponse {
    #[prost(int64, required, tag = "1")]
    pub timestamp: i64,
    #[prost(bytes = "vec", optional, tag = "2")]
    pub data: Option<Vec<u8>>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ByeByeRequest {
    #[prost(int32, required, tag = "1")]
    pub reason: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct AudioFocusRequest {
    #[prost(int32, required, tag = "1")]
    pub request: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct AudioFocusNotification {
    #[prost(int32, required, tag = "1")]
    pub state: i32,
    #[prost(bool, optional, tag = "2")]
    pub unsolicited: Option<bool>,
}

#[derive(Clone, PartialEq, Message)]
pub struct NavFocus {
    #[prost(int32, optional, tag = "1")]
    pub focus: Option<i32>,
}

// ------------------------------------------------------------------ media

#[derive(Clone, PartialEq, Message)]
pub struct MediaSetup {
    #[prost(int32, required, tag = "1")]
    pub codec: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct MediaStart {
    #[prost(int32, required, tag = "1")]
    pub session_id: i32,
    #[prost(uint32, required, tag = "2")]
    pub config_index: u32,
}

#[derive(Clone, PartialEq, Message)]
pub struct MediaConfig {
    /// 1 = wait, 2 = ready.
    #[prost(int32, required, tag = "1")]
    pub status: i32,
    #[prost(uint32, optional, tag = "2")]
    pub max_unacked: Option<u32>,
    #[prost(uint32, repeated, packed = "false", tag = "3")]
    pub config_indices: Vec<u32>,
}

pub const MEDIA_CONFIG_WAIT: i32 = 1;
pub const MEDIA_CONFIG_READY: i32 = 2;

#[derive(Clone, PartialEq, Message)]
pub struct MediaAck {
    #[prost(int32, required, tag = "1")]
    pub session_id: i32,
    #[prost(uint32, optional, tag = "2")]
    pub count: Option<u32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct MicRequest {
    #[prost(bool, required, tag = "1")]
    pub open: bool,
    #[prost(bool, optional, tag = "2")]
    pub noise_cancel: Option<bool>,
    #[prost(bool, optional, tag = "3")]
    pub echo_cancel: Option<bool>,
    #[prost(int32, optional, tag = "4")]
    pub max_unacked: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct MicResponse {
    #[prost(int32, required, tag = "1")]
    pub status: i32,
    #[prost(int32, optional, tag = "2")]
    pub session_id: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct VideoFocusRequest {
    #[prost(int32, optional, tag = "2")]
    pub mode: Option<i32>,
    #[prost(int32, optional, tag = "3")]
    pub reason: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct VideoFocusNotification {
    #[prost(int32, optional, tag = "1")]
    pub mode: Option<i32>,
    #[prost(bool, optional, tag = "2")]
    pub unsolicited: Option<bool>,
}

// ------------------------------------------------------------------ input

#[derive(Clone, PartialEq, Message)]
pub struct InputReport {
    #[prost(uint64, required, tag = "1")]
    pub timestamp: u64,
    #[prost(message, optional, tag = "3")]
    pub touch: Option<TouchReport>,
    #[prost(message, optional, tag = "4")]
    pub keys: Option<KeyReport>,
    #[prost(message, optional, tag = "6")]
    pub relative: Option<RelativeReport>,
    #[prost(message, optional, tag = "7")]
    pub touchpad: Option<TouchReport>,
}

#[derive(Clone, PartialEq, Message)]
pub struct TouchReport {
    #[prost(message, repeated, tag = "1")]
    pub pointers: Vec<TouchPointer>,
    #[prost(uint32, optional, tag = "2")]
    pub action_index: Option<u32>,
    #[prost(int32, optional, tag = "3")]
    pub action: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct TouchPointer {
    #[prost(uint32, required, tag = "1")]
    pub x: u32,
    #[prost(uint32, required, tag = "2")]
    pub y: u32,
    #[prost(uint32, required, tag = "3")]
    pub id: u32,
}

#[derive(Clone, PartialEq, Message)]
pub struct KeyReport {
    #[prost(message, repeated, tag = "1")]
    pub keys: Vec<KeyState>,
}

#[derive(Clone, PartialEq, Message)]
pub struct KeyState {
    #[prost(uint32, required, tag = "1")]
    pub code: u32,
    #[prost(bool, required, tag = "2")]
    pub down: bool,
    #[prost(uint32, required, tag = "3")]
    pub meta: u32,
    #[prost(bool, optional, tag = "4")]
    pub long_press: Option<bool>,
}

#[derive(Clone, PartialEq, Message)]
pub struct RelativeReport {
    #[prost(message, repeated, tag = "1")]
    pub deltas: Vec<RelativeDelta>,
}

#[derive(Clone, PartialEq, Message)]
pub struct RelativeDelta {
    #[prost(uint32, required, tag = "1")]
    pub code: u32,
    #[prost(int32, required, tag = "2")]
    pub delta: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct KeyBindingRequest {
    #[prost(int32, repeated, packed = "true", tag = "1")]
    pub keycodes: Vec<i32>,
}

// ----------------------------------------------------------------- sensor

#[derive(Clone, PartialEq, Message)]
pub struct SensorRequest {
    #[prost(int32, required, tag = "1")]
    pub sensor_type: i32,
    #[prost(int64, required, tag = "2")]
    pub min_period: i64,
}

#[derive(Clone, PartialEq, Message)]
pub struct SensorBatch {
    #[prost(message, repeated, tag = "1")]
    pub location: Vec<LocationSample>,
    #[prost(message, repeated, tag = "3")]
    pub speed: Vec<SpeedSample>,
    #[prost(message, repeated, tag = "7")]
    pub parking_brake: Vec<BoolSample>,
    #[prost(message, repeated, tag = "8")]
    pub gear: Vec<IntSample>,
    #[prost(message, repeated, tag = "10")]
    pub night_mode: Vec<NightModeSample>,
    #[prost(message, repeated, tag = "13")]
    pub driving_status: Vec<IntSample>,
}

#[derive(Clone, PartialEq, Message)]
pub struct LocationSample {
    #[prost(int32, required, tag = "2")]
    pub latitude_e7: i32,
    #[prost(int32, required, tag = "3")]
    pub longitude_e7: i32,
    #[prost(uint32, optional, tag = "4")]
    pub accuracy_e3: Option<u32>,
    #[prost(int32, optional, tag = "5")]
    pub altitude_e2: Option<i32>,
    #[prost(int32, optional, tag = "6")]
    pub speed_e3: Option<i32>,
    #[prost(int32, optional, tag = "7")]
    pub bearing_e6: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct SpeedSample {
    #[prost(int32, required, tag = "1")]
    pub speed_e3: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct BoolSample {
    #[prost(bool, required, tag = "1")]
    pub value: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct IntSample {
    #[prost(int32, required, tag = "1")]
    pub value: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct NightModeSample {
    #[prost(bool, optional, tag = "1")]
    pub night: Option<bool>,
}

/// Decodes a message body, mapping errors to [`crate::Error`].
pub fn decode<M: Message + Default>(body: &[u8]) -> Result<M, crate::Error> {
    M::decode(body).map_err(|e| crate::Error::Decode(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_fields_are_encoded() {
        assert_eq!(
            ServiceEntry {
                id: 0,
                ..Default::default()
            }
            .encode_to_vec(),
            vec![0x08, 0x00]
        );
        // sint32 uses zigzag encoding
        let open = ChannelOpenRequest {
            priority: -1,
            service_id: 3,
        };
        assert_eq!(open.encode_to_vec(), vec![0x08, 0x01, 0x10, 0x03]);
    }

    #[test]
    fn negative_status_roundtrip() {
        let r = StatusReply { status: -18 };
        assert_eq!(
            decode::<StatusReply>(&r.encode_to_vec()).unwrap().status,
            -18
        );
    }

    #[test]
    fn keycodes_packed() {
        let k = KeyBindingRequest {
            keycodes: vec![3, 4],
        };
        assert_eq!(k.encode_to_vec(), vec![0x0a, 0x02, 0x03, 0x04]);
    }
}
