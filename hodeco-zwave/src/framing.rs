//! Z-Wave Serial API framing constants and structural wire builders.
//!
//! These constants and pure byte builders are shared by the gateway and the
//! UI with the default feature set. UI-only editor presets, broadcast/raw
//! helpers, and presentation metadata live behind the `ui` feature in
//! `builder` and the other UI modules so the gateway never compiles them.

use thiserror::Error;

/// Serial API SOF byte.
pub const FRAME_SOF: u8 = 0x01;
pub const FRAME_ACK: u8 = 0x06;
pub const FRAME_NAK: u8 = 0x15;
pub const FRAME_CAN: u8 = 0x18;

pub const FRAME_REQUEST: u8 = 0x00;
pub const FRAME_RESPONSE: u8 = 0x01;

pub const FRAME_MIN_LENGTH: usize = 3;
pub const FRAME_MAX_LENGTH: usize = 253;
pub const MAX_FRAME_BYTES: usize = FRAME_MAX_LENGTH + 2;

pub const SERIAL_APPLICATION_COMMAND_HANDLER: u8 = 0x04;
pub const SERIAL_SEND_DATA_EX: u8 = 0x0E;
pub const SERIAL_SEND_DATA_MULTI_EX: u8 = 0x0F;
pub const SERIAL_SEND_DATA: u8 = 0x13;
pub const SERIAL_SEND_DATA_MULTI: u8 = 0x14;
pub const SERIAL_GET_VERSION: u8 = 0x15;
pub const SERIAL_SEND_DATA_META: u8 = 0x18;
pub const SERIAL_SEND_DATA_BRIDGE: u8 = 0xA9;
pub const SERIAL_SEND_DATA_META_BRIDGE: u8 = 0xAA;
pub const SERIAL_SEND_DATA_MULTI_BRIDGE: u8 = 0xAB;

/// Z-Wave checksum: XOR of the supplied bytes, starting from `0xff`.
pub fn checksum(source: &[u8]) -> u8 {
    source.iter().fold(0xff, |result, byte| result ^ byte)
}

/// True when `payload` is at least `min_len` bytes and is a Serial API request
/// for `command`. Link-level bytes and responses fail this check.
pub(crate) fn serial_request(payload: &[u8], min_len: usize, command: u8) -> bool {
    payload.len() >= min_len
        && payload[0] == FRAME_SOF
        && payload[2] == FRAME_REQUEST
        && payload[3] == command
}

/// Builds a complete Serial API frame. `body` is the serial command followed by
/// its data bytes. The frame type and body are validated by the shared builder.
pub fn build_frame(frame_type: u8, body: &[u8]) -> Vec<u8> {
    build_data_frame(frame_type, body)
        .expect("z-wave frame body must fit into a single length byte")
}

pub fn request(body: &[u8]) -> Vec<u8> {
    build_frame(FRAME_REQUEST, body)
}

pub fn response(body: &[u8]) -> Vec<u8> {
    build_frame(FRAME_RESPONSE, body)
}

/// Serial API transmit option bits used by backend frames.
pub const TX_OPTION_ACK: u8 = 0x01;
pub const TX_OPTION_AUTO_ROUTE: u8 = 0x04;
/// Default transmit options for Thing writes: ACK with automatic routing.
pub const TX_OPTIONS: u8 = TX_OPTION_ACK | TX_OPTION_AUTO_ROUTE;

const MIN_NODE_ID: u8 = 1;
const MAX_NODE_ID: u8 = 232;
const MAX_NODES: usize = 232;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BuildError {
    #[error("a ZW_SEND_DATA frame needs exactly one node ID")]
    InvalidNode,
    #[error("node IDs must be between {MIN_NODE_ID} and {MAX_NODE_ID} (got {0})")]
    NodeOutOfRange(u8),
    #[error("a ZW_SEND_DATA_MULTI frame needs at least one node")]
    NoNodes,
    #[error("too many target nodes ({0}); the limit is {MAX_NODES}")]
    TooManyNodes(usize),
    #[error("target node {0} is listed more than once")]
    DuplicateNode(u8),
    #[error("command data is empty")]
    EmptyData,
    #[error("command data is too long ({0} bytes); the frame limit is {FRAME_MAX_LENGTH}")]
    DataTooLong(usize),
    #[error("raw frame must start with SOF (0x01)")]
    MissingSof,
    #[error("raw frame must contain a frame type and command")]
    RawTooShort,
    #[error("only request (0x00) and response (0x01) frames can be built")]
    InvalidFrameType(u8),
    #[error("frame is too long ({0} bytes); the limit is {MAX_FRAME_BYTES}")]
    FrameTooLong(usize),
}

/// Builds a complete data frame from a frame type and body. The length byte and
/// checksum are always recalculated.
pub fn build_data_frame(frame_type: u8, body: &[u8]) -> Result<Vec<u8>, BuildError> {
    if frame_type > 0x01 {
        return Err(BuildError::InvalidFrameType(frame_type));
    }
    let length = body.len() + 2; // frame type + body + checksum
    if length > FRAME_MAX_LENGTH {
        return Err(BuildError::FrameTooLong(length + 2));
    }
    let mut frame = Vec::with_capacity(length + 2);
    frame.push(FRAME_SOF);
    frame.push(length as u8);
    frame.push(frame_type);
    frame.extend_from_slice(body);
    frame.push(checksum(&frame[1..]));
    Ok(frame)
}

/// Builds a Serial API request frame for an arbitrary command ID.
pub fn build_request(command: u8, params: &[u8]) -> Result<Vec<u8>, BuildError> {
    let mut body = Vec::with_capacity(1 + params.len());
    body.push(command);
    body.extend_from_slice(params);
    build_data_frame(FRAME_REQUEST, &body)
}

/// Builds `ZW_GET_VERSION` (`0x15`) with no parameters.
pub fn build_get_version() -> Vec<u8> {
    build_request(SERIAL_GET_VERSION, &[]).expect("ZW_GET_VERSION always fits in a Z-Wave frame")
}

/// Builds a `ZW_SEND_DATA` (`0x13`) request to one node.
pub fn build_send_data(
    node_id: u8,
    command_class_data: &[u8],
    tx_options: u8,
    callback_id: u8,
) -> Result<Vec<u8>, BuildError> {
    validate_node(node_id)?;
    validate_data(command_class_data)?;
    let params = send_data_params(node_id, command_class_data, tx_options, callback_id)?;
    build_request(SERIAL_SEND_DATA, &params)
}

/// Builds a `ZW_SEND_DATA_MULTI` (`0x14`) request to one or more unique nodes.
pub fn build_send_data_multi(
    node_ids: &[u8],
    command_class_data: &[u8],
    tx_options: u8,
    callback_id: u8,
) -> Result<Vec<u8>, BuildError> {
    validate_nodes(node_ids)?;
    validate_data(command_class_data)?;

    let mut params = Vec::with_capacity(3 + node_ids.len() + command_class_data.len());
    params.push(node_ids.len() as u8);
    params.extend_from_slice(node_ids);
    params.push(command_class_data.len() as u8);
    params.extend_from_slice(command_class_data);
    params.push(tx_options);
    params.push(callback_id);
    build_request(SERIAL_SEND_DATA_MULTI, &params)
}

fn validate_node(node_id: u8) -> Result<(), BuildError> {
    if (MIN_NODE_ID..=MAX_NODE_ID).contains(&node_id) {
        Ok(())
    } else {
        Err(BuildError::NodeOutOfRange(node_id))
    }
}

fn validate_nodes(node_ids: &[u8]) -> Result<(), BuildError> {
    if node_ids.is_empty() {
        return Err(BuildError::NoNodes);
    }
    if node_ids.len() > MAX_NODES {
        return Err(BuildError::TooManyNodes(node_ids.len()));
    }
    for &node in node_ids {
        validate_node(node)?;
    }
    for (index, node) in node_ids.iter().enumerate() {
        if node_ids[..index].contains(node) {
            return Err(BuildError::DuplicateNode(*node));
        }
    }
    Ok(())
}

pub(crate) fn validate_data(data: &[u8]) -> Result<(), BuildError> {
    if data.is_empty() {
        return Err(BuildError::EmptyData);
    }
    // SendData metadata is 4 bytes plus the length byte; keep a full frame under
    // the Serial API limit.
    if data.len() > FRAME_MAX_LENGTH - 8 {
        return Err(BuildError::DataTooLong(data.len()));
    }
    Ok(())
}

fn send_data_params(
    node_id: u8,
    data: &[u8],
    tx_options: u8,
    callback_id: u8,
) -> Result<Vec<u8>, BuildError> {
    let mut params = Vec::with_capacity(4 + data.len());
    params.push(node_id);
    params.push(data.len() as u8);
    params.extend_from_slice(data);
    params.push(tx_options);
    params.push(callback_id);
    Ok(params)
}
