//! Minimal Z-Wave frame adapter for state polling.
//!
//! This module intentionally does not depend on `hodeco-codec` or a protocol
//! catalog. It only knows the Serial API and command-class byte layout needed
//! to build a Get and match a Report. Frame assembly and checksums come from
//! [`crate::services::zwave`], the gateway's Z-Wave serial layer.

use crate::services::zwave::{
    FRAME_REQUEST, FRAME_SOF, SERIAL_SEND_DATA, SERIAL_SEND_DATA_MULTI, data_request,
};
use hodeco_contract::domain::{StateRequest, StateResponse};
use std::sync::atomic::{AtomicU32, Ordering};

/// Callback ID range used by engine-managed state polls.
pub const POLL_CALLBACK_MIN: u8 = 0xE0;
pub const POLL_CALLBACK_MAX: u8 = 0xEF;
const POLL_CALLBACK_COUNT: u16 = (POLL_CALLBACK_MAX - POLL_CALLBACK_MIN + 1) as u16;
static POLL_CALLBACK_SEQUENCE: AtomicU32 = AtomicU32::new(0);

/// Generates a random callback ID in the state-poll range.
pub fn random_callback_id() -> u8 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let sequence = u64::from(POLL_CALLBACK_SEQUENCE.fetch_add(1, Ordering::Relaxed));
    let mut mixed = nanos ^ sequence.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    mixed ^= mixed >> 33;
    mixed = mixed.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    mixed ^= mixed >> 33;
    POLL_CALLBACK_MIN + (mixed % u64::from(POLL_CALLBACK_COUNT)) as u8
}

pub const SERIAL_APPLICATION_COMMAND_HANDLER: u8 = 0x04;
pub const CC_MULTI_CHANNEL: u8 = 0x60;
pub const MULTI_CHANNEL_ENCAPSULATION: u8 = 0x0D;
pub const TX_OPTION_ACK: u8 = 0x01;
pub const TX_OPTION_AUTO_ROUTE: u8 = 0x04;
/// ACK with automatic routing. Explorer fallback is deliberately omitted:
/// explore frames are broadcast-like and can overload a busy controller.
pub const TX_OPTIONS: u8 = TX_OPTION_ACK | TX_OPTION_AUTO_ROUTE;

const MAX_DATA_LEN: usize = 255;

/// Builds an unsecured `SendData` request with automatic routing and the given
/// callback ID. Invalid node IDs or oversized data return `None`.
pub fn build_send_data(
    node: u8,
    command_class: u8,
    command: u8,
    params: &[u8],
    endpoint: Option<u8>,
    callback_id: u8,
) -> Option<Vec<u8>> {
    if !(1..=232).contains(&node) {
        return None;
    }
    let data = command_data(command_class, command, params, endpoint)?;
    if data.len() > MAX_DATA_LEN - 8 {
        return None;
    }
    let mut body = Vec::with_capacity(5 + data.len());
    body.push(node);
    body.push(data.len() as u8);
    body.extend_from_slice(&data);
    body.push(TX_OPTIONS);
    body.push(callback_id);
    build_request(SERIAL_SEND_DATA, &body)
}

fn command_data(
    command_class: u8,
    command: u8,
    params: &[u8],
    endpoint: Option<u8>,
) -> Option<Vec<u8>> {
    let mut data = Vec::with_capacity(2 + params.len() + 4);
    if let Some(endpoint) = endpoint {
        if endpoint > 127 {
            return None;
        }
        data.extend_from_slice(&[CC_MULTI_CHANNEL, MULTI_CHANNEL_ENCAPSULATION, 0, endpoint]);
    }
    data.push(command_class);
    data.push(command);
    data.extend_from_slice(params);
    Some(data)
}

fn build_request(command: u8, params: &[u8]) -> Option<Vec<u8>> {
    let mut body = Vec::with_capacity(params.len() + 1);
    body.push(command);
    body.extend_from_slice(params);
    // `data_request` requires the length byte to fit; `build_send_data` and the
    // tests below keep well under that bound.
    if body.len() + 2 > 255 {
        return None;
    }
    Some(data_request(&body))
}

fn params_match(data: &[u8], expected: &[u8], mask: Option<&[u8]>) -> bool {
    match mask {
        None => data.get(..expected.len()) == Some(expected),
        Some(mask) => {
            let Some(data) = data.get(..mask.len()) else {
                return false;
            };
            let Some(expected) = expected.get(..mask.len()) else {
                return false;
            };
            data.iter()
                .zip(expected)
                .zip(mask)
                .all(|((actual, expected), mask)| (actual & mask) == (expected & mask))
        }
    }
}

/// True when `payload` is at least `min_len` bytes and is a Serial API request
/// for `command`. Link-level bytes and responses fail this check.
fn serial_request(payload: &[u8], min_len: usize, command: u8) -> bool {
    payload.len() >= min_len
        && payload[0] == FRAME_SOF
        && payload[2] == FRAME_REQUEST
        && payload[3] == command
}

/// Node addressed by an incoming `ApplicationCommandHandler` frame. Returns
/// `None` for link frames and other Serial API commands that cannot carry a
/// state response. This is the shared precondition for `matches_incoming` and
/// the collector's fast path.
pub fn incoming_node(payload: &[u8]) -> Option<u8> {
    serial_request(payload, 10, SERIAL_APPLICATION_COMMAND_HANDLER).then(|| payload[5])
}

/// Node addressed by an outgoing single-node `SendData` request. This is the
/// shared precondition for `matches_outgoing` and the collector's fast path.
pub fn send_data_node(payload: &[u8]) -> Option<u8> {
    serial_request(payload, 8, SERIAL_SEND_DATA).then(|| payload[4])
}

/// True when an incoming `ApplicationCommandHandler` matches the probe.
pub fn matches_incoming(
    payload: &[u8],
    node: u8,
    command_class: u8,
    command: u8,
    params: Option<&[u8]>,
    endpoint: Option<u8>,
) -> bool {
    if incoming_node(payload) != Some(node) {
        return false;
    }
    match endpoint {
        None => {
            if payload[7] != command_class || payload[8] != command {
                return false;
            }
            params.is_none_or(|expected| params_match(&payload[9..], expected, None))
        }
        Some(source_endpoint) => {
            if payload.len() < 13
                || payload[7] != CC_MULTI_CHANNEL
                || payload[8] != MULTI_CHANNEL_ENCAPSULATION
                || payload[9] != source_endpoint
                || payload[11] != command_class
                || payload[12] != command
            {
                return false;
            }
            params.is_none_or(|expected| params_match(&payload[13..], expected, None))
        }
    }
}

/// True when an outgoing single-node `SendData` matches an update rule.
pub fn matches_outgoing(
    payload: &[u8],
    node: u8,
    command_class: u8,
    command: u8,
    params: Option<&[u8]>,
    mask: Option<&[u8]>,
    endpoint: Option<u8>,
) -> bool {
    if send_data_node(payload) != Some(node) {
        return false;
    }
    match endpoint {
        None => {
            if payload[6] != command_class || payload[7] != command {
                return false;
            }
            params.is_none_or(|expected| params_match(&payload[8..], expected, mask))
        }
        Some(destination_endpoint) => {
            if payload.len() < 12
                || payload[6] != CC_MULTI_CHANNEL
                || payload[7] != MULTI_CHANNEL_ENCAPSULATION
                || payload[8] != 0
                || payload[9] != destination_endpoint
                || payload[10] != command_class
                || payload[11] != command
            {
                return false;
            }
            params.is_none_or(|expected| params_match(&payload[12..], expected, mask))
        }
    }
}

/// Parsed `SendDataMulti` payload. The command data starts at the first
/// command-class byte and runs up to the TX options/callback footer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SendDataMulti<'a> {
    pub nodes: &'a [u8],
    pub command_data: &'a [u8],
}

pub fn parse_send_data_multi(payload: &[u8]) -> Option<SendDataMulti<'_>> {
    if !serial_request(payload, 8, SERIAL_SEND_DATA_MULTI) {
        return None;
    }
    let count = payload[4] as usize;
    if count == 0 || count > 232 {
        return None;
    }
    let nodes_end = 5usize.checked_add(count)?;
    let nodes = payload.get(5..nodes_end)?;
    let data_len = *payload.get(nodes_end)? as usize;
    let data_start = nodes_end.checked_add(1)?;
    let data_end = data_start.checked_add(data_len)?;
    let command_data = payload.get(data_start..data_end)?;
    if command_data.len() < 2 {
        return None;
    }
    Some(SendDataMulti {
        nodes,
        command_data,
    })
}

/// Match a `SendDataMulti` command data against an update rule for one node.
pub fn matches_multi_update(
    command_data: &[u8],
    command_class: u8,
    command: u8,
    params: Option<&[u8]>,
    mask: Option<&[u8]>,
    endpoint: Option<u8>,
) -> bool {
    match endpoint {
        None => {
            if command_data.len() < 2
                || command_data[0] != command_class
                || command_data[1] != command
            {
                return false;
            }
            params.is_none_or(|expected| params_match(&command_data[2..], expected, mask))
        }
        Some(destination_endpoint) => {
            if command_data.len() < 6
                || command_data[0] != CC_MULTI_CHANNEL
                || command_data[1] != MULTI_CHANNEL_ENCAPSULATION
                || command_data[2] != 0
                || command_data[3] != destination_endpoint
                || command_data[4] != command_class
                || command_data[5] != command
            {
                return false;
            }
            params.is_none_or(|expected| params_match(&command_data[6..], expected, mask))
        }
    }
}

pub fn request_parts(request: &StateRequest) -> Option<(u8, u8, &[u8], Option<u8>)> {
    match request {
        StateRequest::ZWave(command) => Some((
            command.command_class,
            command.command,
            command.params.as_slice(),
            command.endpoint,
        )),
    }
}

pub fn response_parts(response: &StateResponse) -> (u8, u8, Option<&[u8]>, Option<u8>) {
    match response {
        StateResponse::ZWave(command) => (
            command.command_class,
            command.command,
            command.params.as_ref().map(|params| params.as_slice()),
            command.endpoint,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::zwave::checksum;

    #[test]
    fn builds_direct_send_data() {
        let frame = build_send_data(5, 0x25, 0x02, &[], None, 1).unwrap();
        assert_eq!(frame[0], FRAME_SOF);
        assert_eq!(frame[2], FRAME_REQUEST);
        assert_eq!(frame[3], SERIAL_SEND_DATA);
        assert_eq!(frame[4], 5);
        assert_eq!(frame[5], 2);
        assert_eq!(&frame[6..8], &[0x25, 0x02]);
        assert_eq!(TX_OPTIONS, 0x05);
        assert_eq!(frame[frame.len() - 3], TX_OPTIONS);
        assert_eq!(frame[frame.len() - 2], 1);
        assert_eq!(frame[frame.len() - 1], checksum(&frame[1..frame.len() - 1]));
    }

    #[test]
    fn random_callback_ids_stay_in_the_poll_range() {
        for _ in 0..64 {
            let id = random_callback_id();
            assert!(
                (POLL_CALLBACK_MIN..=POLL_CALLBACK_MAX).contains(&id),
                "{id:#04x}"
            );
        }
    }

    #[test]
    fn builds_multi_channel_request() {
        let frame = build_send_data(9, 0x25, 0x02, &[], Some(2), 1).unwrap();
        assert_eq!(&frame[6..10], &[0x60, 0x0D, 0x00, 0x02]);
        assert_eq!(&frame[10..12], &[0x25, 0x02]);
    }

    fn ach(node: u8, data: &[u8]) -> Vec<u8> {
        let mut params = vec![0, node, data.len() as u8];
        params.extend_from_slice(data);
        build_request(SERIAL_APPLICATION_COMMAND_HANDLER, &params).unwrap()
    }

    #[test]
    fn identifies_nodes_for_state_matching() {
        let direct = ach(5, &[0x25, 0x03, 0xff]);
        assert_eq!(incoming_node(&direct), Some(5));
        assert_eq!(incoming_node(&[FRAME_SOF, 0x03, FRAME_REQUEST, 0]), None);

        let set = build_send_data(7, 0x25, 0x01, &[0xff], None, 1).unwrap();
        assert_eq!(send_data_node(&set), Some(7));
        assert_eq!(send_data_node(&direct), None);
    }

    #[test]
    fn matches_direct_and_encapsulated_reports() {
        let direct = ach(5, &[0x25, 0x03, 0xff]);
        assert!(matches_incoming(
            &direct,
            5,
            0x25,
            0x03,
            Some(&[0xff]),
            None
        ));
        assert!(!matches_incoming(&direct, 6, 0x25, 0x03, None, None));

        let encapsulated = ach(9, &[0x60, 0x0D, 2, 0, 0x25, 0x03, 0x00]);
        assert!(matches_incoming(
            &encapsulated,
            9,
            0x25,
            0x03,
            Some(&[0x00]),
            Some(2)
        ));
        assert!(!matches_incoming(
            &encapsulated,
            9,
            0x25,
            0x03,
            None,
            Some(3)
        ));
    }

    #[test]
    fn matches_outgoing_updates_and_multi() {
        let direct = build_send_data(5, 0x20, 0x01, &[0xff], None, 1).unwrap();
        assert!(matches_outgoing(
            &direct,
            5,
            0x20,
            0x01,
            Some(&[0xff]),
            None,
            None
        ));
        assert!(matches_outgoing(
            &direct,
            5,
            0x20,
            0x01,
            Some(&[]),
            None,
            None
        ));
        assert!(!matches_outgoing(
            &direct,
            5,
            0x20,
            0x01,
            Some(&[0x00]),
            None,
            None
        ));
        assert!(matches_outgoing(
            &direct,
            5,
            0x20,
            0x01,
            Some(&[0xf0]),
            Some(&[0xf0]),
            None
        ));
        assert!(!matches_outgoing(
            &direct,
            5,
            0x20,
            0x01,
            Some(&[0x00]),
            Some(&[0xf0]),
            None
        ));

        let multi = build_multi(&[5, 6], &[0x20, 0x01, 0xff]);
        let parsed = parse_send_data_multi(&multi).unwrap();
        assert_eq!(parsed.nodes, &[5, 6]);
        assert!(matches_multi_update(
            parsed.command_data,
            0x20,
            0x01,
            Some(&[0xff]),
            None,
            None
        ));
        assert!(matches_multi_update(
            parsed.command_data,
            0x20,
            0x01,
            Some(&[]),
            None,
            None
        ));
    }

    fn build_multi(nodes: &[u8], data: &[u8]) -> Vec<u8> {
        let mut body = vec![nodes.len() as u8];
        body.extend_from_slice(nodes);
        body.push(data.len() as u8);
        body.extend_from_slice(data);
        body.push(TX_OPTIONS);
        body.push(1);
        build_request(SERIAL_SEND_DATA_MULTI, &body).unwrap()
    }
}
