//! Segment file format primitives shared by message, task, state, and Thing history.

use crate::history::HistoryError;

pub const SEGMENT_MAGIC: [u8; 4] = *b"HSEG";
pub const SEGMENT_VERSION: u8 = 4;
pub const HEADER_LEN: usize = 14;
pub const FOOTER_MAGIC: [u8; 4] = *b"HSFT";
pub const FOOTER_LEN: usize = 4 + 8 + 8 + 8 + 8 + 4;
pub const FRAME_OVERHEAD: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentKind {
    Messages,
    Runs,
    States,
}

impl SegmentKind {
    pub const fn code(self) -> u8 {
        match self {
            Self::Messages => 0,
            Self::Runs => 1,
            Self::States => 2,
        }
    }

    pub fn from_code(code: u8) -> Result<Self, HistoryError> {
        match code {
            0 => Ok(Self::Messages),
            1 => Ok(Self::Runs),
            2 => Ok(Self::States),
            other => Err(HistoryError::Corrupt(format!(
                "unknown history segment kind {other}"
            ))),
        }
    }

    pub const fn max_record_len(self) -> usize {
        match self {
            Self::Messages => 1024 * 1024,
            Self::Runs => 64 * 1024 * 1024,
            Self::States => 1024 * 1024,
        }
    }
}

pub fn encode_header(kind: SegmentKind, created_at_nanos: i64) -> Vec<u8> {
    let mut data = Vec::with_capacity(HEADER_LEN);
    data.extend_from_slice(&SEGMENT_MAGIC);
    data.push(SEGMENT_VERSION);
    data.push(kind.code());
    data.extend_from_slice(&created_at_nanos.to_le_bytes());
    data
}

pub fn decode_header(data: &[u8]) -> Result<(SegmentKind, i64), HistoryError> {
    if data.len() < HEADER_LEN {
        return Err(HistoryError::Corrupt(
            "history segment header is incomplete".to_string(),
        ));
    }
    if data[..4] != SEGMENT_MAGIC {
        return Err(HistoryError::Corrupt(
            "history segment magic does not match".to_string(),
        ));
    }
    if data[4] != SEGMENT_VERSION {
        return Err(HistoryError::Corrupt(format!(
            "unsupported history segment version {}",
            data[4]
        )));
    }
    let kind = SegmentKind::from_code(data[5])?;
    let created_at = i64::from_le_bytes(data[6..14].try_into().unwrap());
    Ok((kind, created_at))
}

pub fn encode_frame(body: &[u8]) -> Vec<u8> {
    let mut data = Vec::with_capacity(FRAME_OVERHEAD + body.len());
    data.extend_from_slice(&(body.len() as u32).to_le_bytes());
    data.extend_from_slice(&crc32fast::hash(body).to_le_bytes());
    data.extend_from_slice(body);
    data
}

#[derive(Debug, Clone, Copy)]
pub struct Frame<'a> {
    pub body: &'a [u8],
    pub next_offset: usize,
}

/// Reads one frame. `Ok(None)` means the frame is incomplete (a torn tail).
pub fn read_frame<'a>(
    data: &'a [u8],
    offset: usize,
    max_body: usize,
) -> Result<Option<Frame<'a>>, HistoryError> {
    let Some(header) = data.get(offset..offset + FRAME_OVERHEAD) else {
        return Ok(None);
    };
    let length = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
    if length > max_body {
        return Err(HistoryError::Corrupt(format!(
            "history record is larger than the {max_body}-byte limit"
        )));
    }
    let crc = u32::from_le_bytes(header[4..8].try_into().unwrap());
    let start = offset + FRAME_OVERHEAD;
    let end = start + length;
    let Some(body) = data.get(start..end) else {
        return Ok(None);
    };
    if crc32fast::hash(body) != crc {
        return Err(HistoryError::Corrupt(
            "history record checksum does not match".to_string(),
        ));
    }
    Ok(Some(Frame {
        body,
        next_offset: end,
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentFooter {
    pub rows: u64,
    pub min_time: i64,
    pub max_time: i64,
    pub last_record_offset: u64,
}

pub fn encode_footer(footer: SegmentFooter) -> Vec<u8> {
    let mut data = Vec::with_capacity(FOOTER_LEN);
    data.extend_from_slice(&FOOTER_MAGIC);
    data.extend_from_slice(&footer.rows.to_le_bytes());
    data.extend_from_slice(&footer.min_time.to_le_bytes());
    data.extend_from_slice(&footer.max_time.to_le_bytes());
    data.extend_from_slice(&footer.last_record_offset.to_le_bytes());
    let crc = crc32fast::hash(&data);
    data.extend_from_slice(&crc.to_le_bytes());
    data
}

pub fn decode_footer(data: &[u8]) -> Option<SegmentFooter> {
    if data.len() != FOOTER_LEN || data[..4] != FOOTER_MAGIC {
        return None;
    }
    let expected = u32::from_le_bytes(data[FOOTER_LEN - 4..].try_into().ok()?);
    if crc32fast::hash(&data[..FOOTER_LEN - 4]) != expected {
        return None;
    }
    Some(SegmentFooter {
        rows: u64::from_le_bytes(data[4..12].try_into().ok()?),
        min_time: i64::from_le_bytes(data[12..20].try_into().ok()?),
        max_time: i64::from_le_bytes(data[20..28].try_into().ok()?),
        last_record_offset: u64::from_le_bytes(data[28..36].try_into().ok()?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_round_trip_and_validate_kind() {
        let header = encode_header(SegmentKind::Messages, 1234);
        assert_eq!(header.len(), HEADER_LEN);
        assert_eq!(
            decode_header(&header).unwrap(),
            (SegmentKind::Messages, 1234)
        );
        let mut wrong_kind = header.clone();
        wrong_kind[5] = SegmentKind::Runs.code();
        assert_eq!(
            decode_header(&wrong_kind).unwrap(),
            (SegmentKind::Runs, 1234)
        );
        wrong_kind[5] = 9;
        assert!(decode_header(&wrong_kind).is_err());
        assert!(decode_header(&header[..10]).is_err());
    }

    #[test]
    fn frames_round_trip_and_reject_corruption() {
        let frame = encode_frame(b"payload");
        let parsed = read_frame(&frame, 0, 1024).unwrap().unwrap();
        assert_eq!(parsed.body, b"payload");
        assert_eq!(parsed.next_offset, frame.len());

        let mut corrupted = frame.clone();
        corrupted[8] ^= 0xFF;
        assert!(read_frame(&corrupted, 0, 1024).is_err());

        for length in 0..frame.len() {
            assert!(
                read_frame(&frame[..length], 0, 1024).unwrap().is_none(),
                "prefix {length}"
            );
        }
        assert!(read_frame(&frame, 0, 3).is_err());
    }

    #[test]
    fn footers_round_trip_and_reject_corruption() {
        let footer = SegmentFooter {
            rows: 7,
            min_time: 10,
            max_time: 20,
            last_record_offset: 123,
        };
        let encoded = encode_footer(footer);
        assert_eq!(encoded.len(), FOOTER_LEN);
        assert_eq!(decode_footer(&encoded), Some(footer));
        let mut corrupted = encoded.clone();
        corrupted[5] ^= 0xFF;
        assert_eq!(decode_footer(&corrupted), None);
    }
}
