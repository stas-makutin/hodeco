//! Segment file creation, metadata scanning, reading, and sealing.

use crate::history::HistoryError;
use crate::history::format::{
    self, HEADER_LEN, SegmentFooter, SegmentKind, decode_footer, decode_header, encode_footer,
    encode_frame, encode_header, read_frame,
};
use hodeco_contract::utils::FileMode;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct SegmentMeta {
    pub path: PathBuf,
    pub rows: u64,
    pub bytes: u64,
    pub min_time: i64,
    pub max_time: i64,
    pub last_record_offset: u64,
    pub sealed: bool,
}

impl SegmentMeta {
    pub fn overlaps(&self, from: Option<i64>, until: Option<i64>) -> bool {
        from.is_none_or(|from| self.max_time >= from)
            && until.is_none_or(|until| self.min_time < until)
    }
}

pub struct SegmentWriter {
    file: Option<File>,
    path: PathBuf,
    kind: SegmentKind,
    rows: u64,
    min_time: i64,
    max_time: i64,
    bytes: u64,
    last_record_offset: u64,
    sealed: bool,
}

impl SegmentWriter {
    pub fn create(
        path: &Path,
        kind: SegmentKind,
        file_mode: Option<FileMode>,
    ) -> Result<Self, HistoryError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(path)?;
        let header = encode_header(kind, chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0));
        file.write_all(&header)?;
        if let Some(mode) = file_mode {
            crate::utils::set_file_mode(path, mode)?;
        }
        Ok(Self {
            file: Some(file),
            path: path.to_path_buf(),
            kind,
            rows: 0,
            min_time: i64::MAX,
            max_time: i64::MIN,
            bytes: header.len() as u64,
            last_record_offset: 0,
            sealed: false,
        })
    }

    /// Opens an existing active segment, truncating a torn trailing record.
    pub fn open(
        path: &Path,
        kind: SegmentKind,
        file_mode: Option<FileMode>,
        on_corrupt: hodeco_contract::config::CorruptPolicy,
    ) -> Result<Self, HistoryError> {
        let mut data = Vec::new();
        File::open(path)?.read_to_end(&mut data)?;
        if data.len() < HEADER_LEN {
            return Err(HistoryError::Corrupt(
                "history segment header is incomplete".to_string(),
            ));
        }
        let (found_kind, _) = decode_header(&data)?;
        if found_kind != kind {
            return Err(HistoryError::Corrupt(
                "history segment kind does not match its directory".to_string(),
            ));
        }

        let mut offset = HEADER_LEN;
        let mut rows = 0_u64;
        let mut min_time = i64::MAX;
        let mut max_time = i64::MIN;
        let mut last_record_offset = 0_u64;
        let mut valid_end = HEADER_LEN;
        loop {
            match read_frame(&data, offset, kind.max_record_len()) {
                Ok(Some(frame)) => {
                    last_record_offset = offset as u64;
                    offset = frame.next_offset;
                    valid_end = offset;
                    rows += 1;
                    if let Some(time) = segment_time(kind, frame.body) {
                        min_time = min_time.min(time);
                        max_time = max_time.max(time);
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    if matches!(on_corrupt, hodeco_contract::config::CorruptPolicy::Fail) {
                        return Err(error);
                    }
                    break;
                }
            }
        }
        if valid_end < data.len() {
            let file = OpenOptions::new().write(true).open(path)?;
            file.set_len(valid_end as u64)?;
        }
        let mut file = OpenOptions::new().append(true).read(true).open(path)?;
        file.seek(SeekFrom::End(0))?;
        if let Some(mode) = file_mode {
            crate::utils::set_file_mode(path, mode)?;
        }
        Ok(Self {
            file: Some(file),
            path: path.to_path_buf(),
            kind,
            rows,
            min_time,
            max_time,
            bytes: valid_end as u64,
            last_record_offset,
            sealed: false,
        })
    }

    pub fn append(&mut self, body: &[u8], time: i64) -> Result<u64, HistoryError> {
        if self.sealed {
            return Err(HistoryError::Corrupt(
                "cannot append to a sealed history segment".to_string(),
            ));
        }
        if body.len() > self.kind.max_record_len() {
            return Err(HistoryError::Corrupt(
                "history record is too large".to_string(),
            ));
        }
        let offset = self.bytes;
        let frame = encode_frame(body);
        let file = self.file.as_mut().ok_or(HistoryError::Closed)?;
        if let Err(error) = file.write_all(&frame) {
            // Roll back a partial frame so a later append cannot write after a
            // torn record and make the whole segment unreadable. If the rollback
            // itself fails, stop this writer instead of risking corruption.
            let rolled_back =
                file.set_len(offset).is_ok() && file.seek(SeekFrom::Start(offset)).is_ok();
            if !rolled_back {
                self.file = None;
            }
            return Err(error.into());
        }
        self.bytes += frame.len() as u64;
        self.rows += 1;
        self.min_time = if self.rows == 1 {
            time
        } else {
            self.min_time.min(time)
        };
        self.max_time = if self.rows == 1 {
            time
        } else {
            self.max_time.max(time)
        };
        self.last_record_offset = offset;
        Ok(offset)
    }

    /// Clones the active file handle so a caller can sync it without holding
    /// the partition lock across the disk wait.
    pub fn file_handle(&self) -> Result<Option<File>, HistoryError> {
        match &self.file {
            Some(file) => Ok(Some(file.try_clone()?)),
            None => Ok(None),
        }
    }

    /// Releases the file handle before the segment directory is deleted.
    pub fn close(&mut self) -> Result<(), HistoryError> {
        if let Some(file) = self.file.take() {
            file.sync_data()?;
        }
        Ok(())
    }

    pub fn seal(&mut self) -> Result<SegmentMeta, HistoryError> {
        if !self.sealed {
            let footer = SegmentFooter {
                rows: self.rows,
                min_time: self.min_time,
                max_time: self.max_time,
                last_record_offset: self.last_record_offset,
            };
            let bytes = encode_footer(footer);
            if let Some(file) = self.file.as_mut() {
                file.write_all(&bytes)?;
                file.flush()?;
                file.sync_data()?;
                self.bytes += bytes.len() as u64;
            }
            self.sealed = true;
        }
        Ok(self.meta())
    }

    pub fn meta(&self) -> SegmentMeta {
        SegmentMeta {
            path: self.path.clone(),
            rows: self.rows,
            bytes: self.bytes,
            min_time: if self.rows == 0 { 0 } else { self.min_time },
            max_time: if self.rows == 0 { 0 } else { self.max_time },
            last_record_offset: self.last_record_offset,
            sealed: self.sealed,
        }
    }

    pub fn rows(&self) -> u64 {
        self.rows
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub fn last_record_offset(&self) -> u64 {
        self.last_record_offset
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Scans a segment without modifying it. Sealed segments are read through
/// their footer; unsealed segments are scanned frame by frame.
pub fn scan_segment(path: &Path, kind: SegmentKind) -> Result<SegmentMeta, HistoryError> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let mut header = [0_u8; HEADER_LEN];
    file.read_exact(&mut header)?;
    let (found_kind, _) = decode_header(&header)?;
    if found_kind != kind {
        return Err(HistoryError::Corrupt(
            "history segment kind does not match its directory".to_string(),
        ));
    }

    if len >= format::FOOTER_LEN as u64 {
        file.seek(SeekFrom::Start(len - format::FOOTER_LEN as u64))?;
        let mut footer = [0_u8; format::FOOTER_LEN];
        if file.read_exact(&mut footer).is_ok()
            && let Some(footer) = decode_footer(&footer)
            && footer.rows > 0
            && footer.last_record_offset >= HEADER_LEN as u64
            && footer.last_record_offset < len
        {
            return Ok(SegmentMeta {
                path: path.to_path_buf(),
                rows: footer.rows,
                bytes: len,
                min_time: footer.min_time,
                max_time: footer.max_time,
                last_record_offset: footer.last_record_offset,
                sealed: true,
            });
        }
    }

    file.seek(SeekFrom::Start(HEADER_LEN as u64))?;
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    let mut offset = 0_usize;
    let mut rows = 0_u64;
    let mut min_time = i64::MAX;
    let mut max_time = i64::MIN;
    let mut last_record_offset = 0_u64;
    while let Ok(Some(frame)) = read_frame(&data, offset, kind.max_record_len()) {
        last_record_offset = offset as u64;
        offset = frame.next_offset;
        rows += 1;
        if let Some(time) = segment_time(kind, frame.body) {
            min_time = min_time.min(time);
            max_time = max_time.max(time);
        }
    }
    Ok(SegmentMeta {
        path: path.to_path_buf(),
        rows,
        bytes: len,
        min_time: if rows == 0 { 0 } else { min_time },
        max_time: if rows == 0 { 0 } else { max_time },
        last_record_offset,
        sealed: false,
    })
}

/// Reads one frame header (`length`, body CRC) without the body. `Ok(None)`
/// means the header is incomplete (a torn tail).
pub fn read_frame_header(reader: &mut impl Read) -> Result<Option<(usize, u32)>, HistoryError> {
    let mut header = [0_u8; format::FRAME_OVERHEAD];
    match reader.read_exact(&mut header) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let length = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
    let crc = u32::from_le_bytes(header[4..].try_into().unwrap());
    Ok(Some((length, crc)))
}

/// Appends one complete record body from a frame stream. `Ok(None)` means the
/// record is incomplete (a torn tail); corrupt checksums stop the scan.
pub fn read_frame_streaming(
    reader: &mut impl Read,
    max_body: usize,
) -> Result<Option<Vec<u8>>, HistoryError> {
    let Some((length, crc)) = read_frame_header(reader)? else {
        return Ok(None);
    };
    if length > max_body {
        return Err(HistoryError::Corrupt(
            "history record is larger than the configured limit".to_string(),
        ));
    }
    let mut body = vec![0_u8; length];
    match reader.read_exact(&mut body) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    if crc32fast::hash(&body) != crc {
        return Err(HistoryError::Corrupt(
            "history record checksum does not match".to_string(),
        ));
    }
    Ok(Some(body))
}

pub fn read_record_at(
    path: &Path,
    offset: u64,
    kind: SegmentKind,
) -> Result<Option<Vec<u8>>, HistoryError> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    file.seek(SeekFrom::Start(offset))?;
    read_frame_streaming(&mut file, kind.max_record_len())
}

pub fn segment_time(kind: SegmentKind, body: &[u8]) -> Option<i64> {
    match kind {
        SegmentKind::Messages => crate::history::messages::message_time(body),
        SegmentKind::Runs => run_time(body),
        SegmentKind::States => state_time(body),
    }
}

fn state_time(body: &[u8]) -> Option<i64> {
    Some(i64::from_le_bytes(body.get(..8)?.try_into().ok()?))
}

fn run_time(body: &[u8]) -> Option<i64> {
    crate::history::codec::decode_summary("", body)
        .ok()
        .and_then(|summary| summary.time.timestamp_nanos_opt())
}

pub fn segment_number(path: &Path) -> Option<u64> {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .and_then(|stem| stem.parse().ok())
}
