//! Z-Wave Serial API builder UI support.
//!
//! Structural wire builders live in the core [`crate::framing`] module so both
//! gateway and UI can build frames. This UI-gated module re-exports them and
//! adds editor-only helpers, command presets, and the presentation-only
//! [`SpecialOperation`] picker entries.

pub use crate::framing::*;

/// Editor-only Serial API transmit option bits.
pub const TX_OPTION_LOW_POWER: u8 = 0x02;
pub const TX_OPTION_NO_ROUTE: u8 = 0x10;
pub const TX_OPTION_EXPLORE: u8 = 0x20;
/// Recommended options for a broadcast: no ACK, no route discovery.
pub const BROADCAST_TX_OPTIONS: u8 = TX_OPTION_NO_ROUTE;
pub const BROADCAST_NODE_ID: u8 = 0xFF;

/// Completes an operator-supplied partial frame.
///
/// Accepts bytes starting with SOF followed by a frame type, command, and
/// parameters. The caller-supplied length byte and checksum are ignored and
/// recalculated, which is what the builder preview promises.
pub fn complete_raw_frame(partial: &[u8]) -> Result<Vec<u8>, BuildError> {
    if partial.first() != Some(&FRAME_SOF) {
        return Err(BuildError::MissingSof);
    }
    if partial.len() < 3 {
        return Err(BuildError::RawTooShort);
    }
    let frame_type = partial[1];
    build_data_frame(frame_type, &partial[2..])
}

/// Builds a Serial API response frame for an arbitrary command ID.
pub fn build_response(command: u8, params: &[u8]) -> Result<Vec<u8>, BuildError> {
    let mut body = Vec::with_capacity(1 + params.len());
    body.push(command);
    body.extend_from_slice(params);
    build_data_frame(FRAME_RESPONSE, &body)
}

/// Builds a broadcast: `ZW_SEND_DATA` to node `0xFF` with ACK off and NO_ROUTE on.
pub fn build_broadcast(command_class_data: &[u8], callback_id: u8) -> Result<Vec<u8>, BuildError> {
    crate::framing::validate_data(command_class_data)?;
    let mut params = Vec::with_capacity(4 + command_class_data.len());
    params.push(BROADCAST_NODE_ID);
    params.push(command_class_data.len() as u8);
    params.extend_from_slice(command_class_data);
    params.push(BROADCAST_TX_OPTIONS);
    params.push(callback_id);
    build_request(SERIAL_SEND_DATA, &params)
}

// Editor command presets and their command-class IDs.

pub const CC_BASIC: u8 = 0x20;
pub const CC_SWITCH_BINARY: u8 = 0x25;
pub const CC_SWITCH_MULTILEVEL: u8 = 0x26;
pub const CC_SCENE_ACTIVATION: u8 = 0x2B;
pub const CC_METER: u8 = 0x32;

pub const BASIC_SET: u8 = 0x01;
pub const BASIC_GET: u8 = 0x02;
pub const BASIC_REPORT: u8 = 0x03;
pub const SWITCH_BINARY_SET: u8 = 0x01;
pub const SWITCH_BINARY_GET: u8 = 0x02;
pub const SWITCH_BINARY_REPORT: u8 = 0x03;
pub const SWITCH_MULTILEVEL_SET: u8 = 0x01;
pub const SWITCH_MULTILEVEL_GET: u8 = 0x02;
pub const SWITCH_MULTILEVEL_REPORT: u8 = 0x03;
pub const SCENE_ACTIVATION_SET: u8 = 0x01;
pub const METER_GET: u8 = 0x01;
pub const METER_REPORT: u8 = 0x02;

pub fn basic_set(value: u8) -> Vec<u8> {
    vec![CC_BASIC, BASIC_SET, value]
}

pub fn basic_get() -> Vec<u8> {
    vec![CC_BASIC, BASIC_GET]
}

pub fn basic_report(value: u8) -> Vec<u8> {
    vec![CC_BASIC, BASIC_REPORT, value]
}

pub fn switch_binary_set(on: bool) -> Vec<u8> {
    vec![CC_SWITCH_BINARY, SWITCH_BINARY_SET, u8::from(on)]
}

pub fn switch_binary_get() -> Vec<u8> {
    vec![CC_SWITCH_BINARY, SWITCH_BINARY_GET]
}

pub fn switch_binary_report(on: bool) -> Vec<u8> {
    vec![CC_SWITCH_BINARY, SWITCH_BINARY_REPORT, u8::from(on)]
}

pub fn switch_multilevel_set(level: u8) -> Vec<u8> {
    vec![CC_SWITCH_MULTILEVEL, SWITCH_MULTILEVEL_SET, level]
}

pub fn switch_multilevel_get() -> Vec<u8> {
    vec![CC_SWITCH_MULTILEVEL, SWITCH_MULTILEVEL_GET]
}

pub fn switch_multilevel_report(level: u8) -> Vec<u8> {
    vec![CC_SWITCH_MULTILEVEL, SWITCH_MULTILEVEL_REPORT, level]
}

pub fn scene_activation_set(scene_id: u8, dimming_duration: u8) -> Vec<u8> {
    vec![
        CC_SCENE_ACTIVATION,
        SCENE_ACTIVATION_SET,
        scene_id,
        dimming_duration,
    ]
}

pub fn meter_get() -> Vec<u8> {
    vec![CC_METER, METER_GET, 0x00]
}

pub fn meter_report(meter_type: u8, value: &[u8]) -> Vec<u8> {
    let mut data = vec![CC_METER, METER_REPORT, meter_type];
    data.extend_from_slice(value);
    data
}

/// Host-side Z-Wave builder operations that are not Serial API commands.
///
/// The universal raw-message operation lives in the UI because it applies to
/// every protocol. These two only make sense for Z-Wave.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpecialOperation {
    RawFrame,
    Broadcast,
}

impl SpecialOperation {
    pub const ZWAVE: [Self; 2] = [Self::RawFrame, Self::Broadcast];

    pub fn label(self) -> &'static str {
        match self {
            Self::RawFrame => "Raw Serial API frame",
            Self::Broadcast => "ZW_SEND_DATA (broadcast)",
        }
    }

    /// Lower values appear first in the Operation picker.
    pub fn priority(self) -> i32 {
        match self {
            Self::RawFrame => 5,
            Self::Broadcast => 30,
        }
    }

    pub fn applies_to(self, protocol: &str) -> bool {
        protocol == "zwave"
    }

    pub fn emphasized(self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zwave;

    #[test]
    fn get_version_matches_the_reference_frame() {
        assert_eq!(build_get_version(), vec![0x01, 0x03, 0x00, 0x15, 0xe9]);
    }

    #[test]
    fn send_data_decodes_round_trip() {
        let frame = build_send_data(5, &switch_binary_set(true), TX_OPTION_ACK, 0x21).unwrap();
        assert_eq!(frame[0], 0x01);
        assert_eq!(frame[1] as usize, frame.len() - 2);

        let decoded = zwave::decode(&frame);
        assert_eq!(decoded.frames.len(), 1);
        assert_eq!(decoded.frames[0].checksum_ok, Some(true));
        assert!(decoded.summary.contains("ZW_SEND_DATA"));
        assert!(decoded.summary.contains("node 5"));
    }

    #[test]
    fn send_data_multi_includes_count_and_nodes() {
        let frame = build_send_data_multi(&[2, 7, 9], &basic_set(0xFF), 0, 1).unwrap();
        let expected_params = &[3, 2, 7, 9, 3, CC_BASIC, BASIC_SET, 0xFF, 0, 1];
        assert_eq!(&frame[4..frame.len() - 1], expected_params);
        assert_eq!(frame[3], SERIAL_SEND_DATA_MULTI);
        assert_eq!(frame[frame.len() - 1], checksum(&frame[1..frame.len() - 1]));
    }

    #[test]
    fn broadcast_is_send_data_to_ff() {
        let frame = build_broadcast(&basic_set(0), 0x33).unwrap();
        assert_eq!(frame[3], SERIAL_SEND_DATA);
        assert_eq!(frame[4], 0xFF);
        assert_eq!(
            &frame[frame.len() - 3..],
            &[
                BROADCAST_TX_OPTIONS,
                0x33,
                checksum(&frame[1..frame.len() - 1])
            ]
        );
    }

    #[test]
    fn node_validation_rejects_invalid_and_duplicate_ids() {
        assert_eq!(
            build_send_data(0, &basic_get(), 0, 1),
            Err(BuildError::NodeOutOfRange(0))
        );
        assert_eq!(
            build_send_data(233, &basic_get(), 0, 1),
            Err(BuildError::NodeOutOfRange(233))
        );
        assert_eq!(
            build_send_data_multi(&[], &basic_get(), 0, 1),
            Err(BuildError::NoNodes)
        );
        assert_eq!(
            build_send_data_multi(&[4, 4], &basic_get(), 0, 1),
            Err(BuildError::DuplicateNode(4))
        );
    }

    #[test]
    fn raw_frames_recompute_length_and_checksum() {
        // Operator pastes a stale length and no checksum.
        let frame = complete_raw_frame(&[0x01, 0x00, 0x15]).unwrap();
        assert_eq!(frame, build_get_version());
        assert_eq!(
            complete_raw_frame(&[0x00, 0x15]),
            Err(BuildError::MissingSof)
        );
        assert_eq!(
            complete_raw_frame(&[0x01, 0x05, 0x15]),
            Err(BuildError::InvalidFrameType(0x05))
        );
    }

    #[test]
    fn command_helpers_use_documented_ids() {
        assert_eq!(basic_set(0x63), [0x20, 0x01, 0x63]);
        assert_eq!(switch_binary_set(false), [0x25, 0x01, 0x00]);
        assert_eq!(switch_multilevel_report(0x32), [0x26, 0x03, 0x32]);
        assert_eq!(scene_activation_set(1, 0), [0x2B, 0x01, 0x01, 0x00]);
        assert_eq!(meter_get(), [0x32, 0x01, 0x00]);
        assert_eq!(
            meter_report(0x01, &[0x21, 0x01]),
            [0x32, 0x02, 0x01, 0x21, 0x01]
        );
    }

    #[test]
    fn oversized_payloads_are_rejected() {
        let too_long = vec![0u8; FRAME_MAX_LENGTH];
        assert!(matches!(
            build_send_data(1, &too_long, 0, 1),
            Err(BuildError::DataTooLong(_))
        ));
    }
}
