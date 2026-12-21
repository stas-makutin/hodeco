//! ZigBee EZSP/ASH structural framing constants and byte helpers.
//!
//! No display metadata or descriptor tables are compiled into this core
//! module; the UI feature adds definitions and decoding in
//! `hodeco_zigbee::zigbee`.

pub const ASH_FLAG: u8 = 0x7e;
pub const ASH_ESCAPE: u8 = 0x7d;
pub const ASH_XON: u8 = 0x11;
pub const ASH_XOFF: u8 = 0x13;
pub const ASH_SUBSTITUTE: u8 = 0x18;
pub const ASH_CANCEL: u8 = 0x1a;

pub const ASH_CONTROL_RESPONSE: u8 = 0x80;
pub const ASH_CONTROL_ASYNC_CALLBACK: u8 = 0x10;
pub const ASH_CONTROL_SYNC_CALLBACK: u8 = 0x08;

pub const EZSP_FRAME_FORMAT_1: u8 = 0x01;
pub const EZSP_HEADER_LEN: usize = 5;

pub const EZSP_VERSION: u16 = 0x0000;
pub const EZSP_NETWORK_STATE: u16 = 0x0018;
pub const EZSP_PERMIT_JOINING: u16 = 0x0022;
pub const EZSP_GET_EUI64: u16 = 0x0026;
pub const EZSP_SEND_UNICAST: u16 = 0x0034;
pub const EZSP_SEND_BROADCAST: u16 = 0x0036;
pub const EZSP_SEND_MULTICAST: u16 = 0x0038;
pub const EZSP_MESSAGE_SENT_HANDLER: u16 = 0x003f;
pub const EZSP_INCOMING_MESSAGE_HANDLER: u16 = 0x0045;

/// CRC-16/CCITT (XMODEM): polynomial 0x1021, initial value 0xffff.
pub fn crc16(bytes: &[u8]) -> u16 {
    let mut crc = 0xffffu16;
    for byte in bytes {
        crc ^= u16::from(*byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

pub fn stuff(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 4);
    for byte in bytes {
        if matches!(
            *byte,
            ASH_FLAG | ASH_ESCAPE | ASH_XON | ASH_XOFF | ASH_SUBSTITUTE | ASH_CANCEL
        ) {
            out.push(ASH_ESCAPE);
            out.push(*byte ^ 0x20);
        } else {
            out.push(*byte);
        }
    }
    out
}

pub fn unstuff(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut escaped = false;
    for byte in bytes {
        if escaped {
            let value = *byte ^ 0x20;
            if !matches!(
                value,
                ASH_FLAG | ASH_ESCAPE | ASH_XON | ASH_XOFF | ASH_SUBSTITUTE | ASH_CANCEL
            ) {
                return None;
            }
            out.push(value);
            escaped = false;
        } else if *byte == ASH_ESCAPE {
            escaped = true;
        } else {
            out.push(*byte);
        }
    }
    if escaped { None } else { Some(out) }
}

/// Applies the ASH data-frame XOR sequence to `data` in place.
pub fn randomize_data(data: &mut [u8]) {
    let mut rand = 0x42u8;
    for byte in data {
        *byte ^= rand;
        rand = if rand & 1 == 0 {
            rand >> 1
        } else {
            (rand >> 1) ^ 0xb8
        };
    }
}

/// Builds an ASH DATA frame with randomized payload, CRC, stuffing, and flag.
pub fn encode_data_frame(control: u8, payload: &[u8]) -> Vec<u8> {
    let mut body = payload.to_vec();
    randomize_data(&mut body);
    let mut frame = Vec::with_capacity(body.len() + 4);
    frame.push(control);
    frame.extend_from_slice(&body);
    let crc = crc16(&frame);
    frame.extend_from_slice(&crc.to_be_bytes());
    let mut out = stuff(&frame);
    out.push(ASH_FLAG);
    out
}

/// Builds a control-only ASH frame (ACK, NAK, RST, RSTACK, ERROR).
pub fn encode_control_frame(control: u8, data: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(data.len() + 3);
    body.push(control);
    body.extend_from_slice(data);
    let crc = crc16(&body);
    body.extend_from_slice(&crc.to_be_bytes());
    let mut out = stuff(&body);
    out.push(ASH_FLAG);
    out
}

/// Builds a canonical EZSP request frame.
pub fn build_request(seq: u8, command: u16, params: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(EZSP_HEADER_LEN + params.len());
    frame.push(seq);
    frame.push(0x00);
    frame.push(EZSP_FRAME_FORMAT_1);
    frame.extend_from_slice(&command.to_le_bytes());
    frame.extend_from_slice(params);
    frame
}
