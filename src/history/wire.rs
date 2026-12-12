//! Little-endian primitives shared by the history record codecs.

use crate::history::HistoryError;
use chrono::{DateTime, TimeZone, Utc};
use hodeco_contract::domain::ServiceKey;
use std::io::{Cursor, Read};

pub(crate) fn timestamp(nanos: i64) -> Option<DateTime<Utc>> {
    let seconds = nanos.div_euclid(1_000_000_000);
    let sub = nanos.rem_euclid(1_000_000_000) as u32;
    Utc.timestamp_opt(seconds, sub).single()
}

pub(crate) fn write_string(data: &mut Vec<u8>, value: &str) -> Result<(), HistoryError> {
    let length = u32::try_from(value.len())
        .map_err(|_| HistoryError::Corrupt("history string is too large".to_string()))?;
    data.extend_from_slice(&length.to_le_bytes());
    data.extend_from_slice(value.as_bytes());
    Ok(())
}

pub(crate) fn read_string(cursor: &mut Cursor<&[u8]>) -> Result<String, HistoryError> {
    let length = read_u32(cursor)? as usize;
    let remaining = cursor
        .get_ref()
        .len()
        .saturating_sub(cursor.position() as usize);
    if length > remaining {
        return Err(HistoryError::Corrupt(
            "history string is truncated".to_string(),
        ));
    }
    let mut value = vec![0_u8; length];
    cursor.read_exact(&mut value)?;
    String::from_utf8(value)
        .map_err(|_| HistoryError::Corrupt("history string is not valid UTF-8".to_string()))
}

/// Writes the shared numeric service-key layout used by message and state
/// history records.
pub(crate) fn write_service_key(
    data: &mut Vec<u8>,
    protocol: u16,
    transport: u16,
    entry: &str,
) -> Result<(), HistoryError> {
    data.extend_from_slice(&protocol.to_le_bytes());
    data.extend_from_slice(&transport.to_le_bytes());
    write_string(data, entry)
}

pub(crate) fn read_service_key(cursor: &mut Cursor<&[u8]>) -> Result<ServiceKey, HistoryError> {
    Ok(ServiceKey {
        protocol: read_u16(cursor)?,
        transport: read_u16(cursor)?,
        entry: read_string(cursor)?,
    })
}

pub(crate) fn read_u8(cursor: &mut Cursor<&[u8]>) -> Result<u8, HistoryError> {
    let mut value = [0_u8; 1];
    cursor.read_exact(&mut value)?;
    Ok(value[0])
}

pub(crate) fn read_u16(cursor: &mut Cursor<&[u8]>) -> Result<u16, HistoryError> {
    let mut value = [0_u8; 2];
    cursor.read_exact(&mut value)?;
    Ok(u16::from_le_bytes(value))
}

pub(crate) fn read_u32(cursor: &mut Cursor<&[u8]>) -> Result<u32, HistoryError> {
    let mut value = [0_u8; 4];
    cursor.read_exact(&mut value)?;
    Ok(u32::from_le_bytes(value))
}

pub(crate) fn read_i64(cursor: &mut Cursor<&[u8]>) -> Result<i64, HistoryError> {
    let mut value = [0_u8; 8];
    cursor.read_exact(&mut value)?;
    Ok(i64::from_le_bytes(value))
}
