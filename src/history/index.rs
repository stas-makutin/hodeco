//! Sparse row checkpoints for message history segments.
//!
//! Message segments get a small sidecar index that records the byte offset of
//! every `CHECKPOINT_ROWS`-th record. Task, state, and Thing history scan
//! records in order and do not need row checkpoints, so they never create
//! sidecars. The
//! index is never required for correctness: a missing or stale sidecar is
//! rebuilt from the segment data.

use super::HistoryError;
use super::format::{HEADER_LEN, SegmentKind};
use super::segment::read_frame_header;
use hodeco_contract::utils::FileMode;
use std::fs::{self, File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const INDEX_MAGIC: [u8; 4] = *b"HSIX";
const INDEX_VERSION: u8 = 1;
const INDEX_HEADER_LEN: usize = 16;
const INDEX_ENTRY_LEN: usize = 16;

/// Number of records between checkpoints. A window lookup scans at most
/// `CHECKPOINT_ROWS - 1` frames after seeking to a checkpoint.
pub(crate) const CHECKPOINT_ROWS: u64 = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Checkpoint {
    /// Zero-based record row within the segment.
    pub row: u64,
    /// Byte offset of the frame header.
    pub offset: u64,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct SegmentIndex {
    /// Shared so `Partition::snapshots` can hand a reader the checkpoint list
    /// without copying it on every query. Appends clone only the active list.
    checkpoints: Arc<Vec<Checkpoint>>,
}

impl SegmentIndex {
    pub fn checkpoints(&self) -> &[Checkpoint] {
        &self.checkpoints
    }

    pub fn shared(&self) -> Arc<Vec<Checkpoint>> {
        self.checkpoints.clone()
    }

    pub fn push(&mut self, checkpoint: Checkpoint) {
        Arc::make_mut(&mut self.checkpoints).push(checkpoint);
    }
}

pub(crate) fn index_path(segment: &Path) -> PathBuf {
    segment.with_extension("hidx")
}

/// Loads and validates a sidecar index. Returns `None` when the file is
/// missing, malformed, or does not cover the segment's record count.
pub(crate) fn load_index(
    segment: &Path,
    kind: SegmentKind,
    rows: u64,
) -> Result<Option<SegmentIndex>, HistoryError> {
    let path = index_path(segment);
    let segment_len = match fs::metadata(segment) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut data = match fs::read(&path) {
        Ok(data) => data,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if data.len() < INDEX_HEADER_LEN {
        return Ok(None);
    }
    if data[..4] != INDEX_MAGIC || data[4] != INDEX_VERSION || data[5] != kind.code() {
        return Ok(None);
    }
    let interval = u32::from_le_bytes(data[6..10].try_into().unwrap());
    if u64::from(interval) != CHECKPOINT_ROWS {
        return Ok(None);
    }
    let body = data.split_off(INDEX_HEADER_LEN);
    if body.len() % INDEX_ENTRY_LEN != 0 {
        return Ok(None);
    }
    let mut checkpoints = Vec::with_capacity(body.len() / INDEX_ENTRY_LEN);
    for entry in body.as_chunks::<INDEX_ENTRY_LEN>().0 {
        let row = u64::from_le_bytes(entry[..8].try_into().unwrap());
        let offset = u64::from_le_bytes(entry[8..].try_into().unwrap());
        if !row.is_multiple_of(CHECKPOINT_ROWS)
            || offset < HEADER_LEN as u64
            || offset >= segment_len
        {
            return Ok(None);
        }
        if checkpoints
            .last()
            .is_some_and(|previous: &Checkpoint| row <= previous.row || offset <= previous.offset)
        {
            return Ok(None);
        }
        checkpoints.push(Checkpoint { row, offset });
    }
    if rows == 0 {
        return Ok((checkpoints.is_empty()).then_some(SegmentIndex {
            checkpoints: Arc::new(checkpoints),
        }));
    }
    let Some(first) = checkpoints.first() else {
        return Ok(None);
    };
    if first.row != 0 || first.offset != HEADER_LEN as u64 {
        return Ok(None);
    }
    let Some(last) = checkpoints.last() else {
        return Ok(None);
    };
    if last.row >= rows {
        return Ok(None);
    }
    // A complete segment has a checkpoint for the final group. A partial
    // trailing group is fine as long as it does not span a whole interval.
    if rows > last.row.saturating_add(CHECKPOINT_ROWS) {
        return Ok(None);
    }
    if !checkpoints_are_frames(segment, &checkpoints, kind)? {
        return Ok(None);
    }
    Ok(Some(SegmentIndex {
        checkpoints: Arc::new(checkpoints),
    }))
}

/// Checks that every checkpoint offset still points at a frame header. This
/// catches a truncated or partially overwritten sidecar before a row lookup
/// uses a bogus seek offset.
fn checkpoints_are_frames(
    segment: &Path,
    checkpoints: &[Checkpoint],
    kind: SegmentKind,
) -> Result<bool, HistoryError> {
    let mut file = File::open(segment)?;
    for checkpoint in checkpoints {
        file.seek(SeekFrom::Start(checkpoint.offset))?;
        match read_frame_header(&mut file) {
            Ok(Some((length, _))) if length <= kind.max_record_len() => {}
            Ok(_) | Err(_) => return Ok(false),
        }
    }
    Ok(true)
}

/// Rebuilds the sparse index by scanning the segment frame headers. The record
/// bodies are skipped, not decoded.
pub(crate) fn rebuild_index(
    segment: &Path,
    kind: SegmentKind,
    rows: u64,
    file_mode: Option<FileMode>,
) -> Result<SegmentIndex, HistoryError> {
    let mut checkpoints = Vec::new();
    if rows > 0 {
        let mut file = File::open(segment)?;
        file.seek(SeekFrom::Start(HEADER_LEN as u64))?;
        let mut row = 0_u64;
        while row < rows {
            let offset = file.stream_position()?;
            let Some((length, _)) = read_frame_header(&mut file)? else {
                return Err(HistoryError::Corrupt(
                    "history segment ended before its indexed row count".to_string(),
                ));
            };
            if length > kind.max_record_len() {
                return Err(HistoryError::Corrupt(
                    "history record is larger than the configured limit".to_string(),
                ));
            }
            if row.is_multiple_of(CHECKPOINT_ROWS) {
                checkpoints.push(Checkpoint { row, offset });
            }
            file.seek(SeekFrom::Current(length as i64))?;
            row += 1;
        }
    }
    let index = SegmentIndex {
        checkpoints: Arc::new(checkpoints),
    };
    store_index(segment, kind, &index, file_mode)?;
    Ok(index)
}

/// Loads an index, rebuilding it when missing or incomplete.
pub(crate) fn ensure_index(
    segment: &Path,
    kind: SegmentKind,
    rows: u64,
    file_mode: Option<FileMode>,
) -> Result<SegmentIndex, HistoryError> {
    match load_index(segment, kind, rows)? {
        Some(index) => Ok(index),
        None => rebuild_index(segment, kind, rows, file_mode),
    }
}

/// Appends one checkpoint to the sidecar. The checkpoint is only written when
/// the caller reaches a checkpoint row.
pub(crate) fn append_checkpoint(
    segment: &Path,
    kind: SegmentKind,
    checkpoint: Checkpoint,
    file_mode: Option<FileMode>,
) -> Result<(), HistoryError> {
    let path = index_path(segment);
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .read(true)
        .open(&path)?;
    let length = file.metadata()?.len();
    if length < INDEX_HEADER_LEN as u64 {
        file.set_len(0)?;
        file.seek(SeekFrom::Start(0))?;
        write_header(&mut file, kind)?;
        if let Some(mode) = file_mode {
            crate::utils::set_file_mode(&path, mode)?;
        }
    }
    file.seek(SeekFrom::End(0))?;
    file.write_all(&checkpoint.row.to_le_bytes())?;
    file.write_all(&checkpoint.offset.to_le_bytes())?;
    Ok(())
}

pub(crate) fn remove_index(segment: &Path) {
    if let Err(error) = fs::remove_file(index_path(segment))
        && error.kind() != std::io::ErrorKind::NotFound
    {
        crate::logging::warn!(
            path = %index_path(segment).display(),
            error = %error,
            "unable to remove history index"
        );
    }
}

fn store_index(
    segment: &Path,
    kind: SegmentKind,
    index: &SegmentIndex,
    file_mode: Option<FileMode>,
) -> Result<(), HistoryError> {
    let path = index_path(segment);
    let mut file = File::create(&path)?;
    write_header(&mut file, kind)?;
    for checkpoint in index.checkpoints() {
        file.write_all(&checkpoint.row.to_le_bytes())?;
        file.write_all(&checkpoint.offset.to_le_bytes())?;
    }
    file.flush()?;
    if let Some(mode) = file_mode {
        crate::utils::set_file_mode(&path, mode)?;
    }
    Ok(())
}

fn write_header(file: &mut File, kind: SegmentKind) -> Result<(), HistoryError> {
    let mut header = [0_u8; INDEX_HEADER_LEN];
    header[..4].copy_from_slice(&INDEX_MAGIC);
    header[4] = INDEX_VERSION;
    header[5] = kind.code();
    header[6..10].copy_from_slice(&(CHECKPOINT_ROWS as u32).to_le_bytes());
    // The remaining bytes are reserved and stay zero.
    file.write_all(&header)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::format::{encode_frame, encode_header};
    use std::path::PathBuf;
    use uuid::Uuid;

    fn segment(name: &str, rows: usize) -> (PathBuf, Vec<u64>) {
        let dir = std::env::temp_dir().join(format!("hodeco-hidx-{name}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("00000001.hseg");
        let mut file = File::create(&path).unwrap();
        file.write_all(&encode_header(SegmentKind::Messages, 0))
            .unwrap();
        let mut offsets = Vec::new();
        for row in 0..rows {
            offsets.push(file.stream_position().unwrap());
            file.write_all(&encode_frame(&record(row as u64))).unwrap();
        }
        (path, offsets)
    }

    fn record(value: u64) -> Vec<u8> {
        // A minimal message record: three empty service strings, id, time,
        // state and payload length. The index only cares about frame offsets.
        let mut body = Vec::new();
        for _ in 0..3 {
            body.extend_from_slice(&0_u32.to_le_bytes());
        }
        body.extend_from_slice(Uuid::nil().as_bytes());
        body.extend_from_slice(&(value as i64).to_le_bytes());
        body.push(0);
        body.extend_from_slice(&0_u32.to_le_bytes());
        body
    }

    #[test]
    fn rebuilds_and_loads_a_missing_index() {
        let rows = CHECKPOINT_ROWS as usize * 2 + 3;
        let (path, offsets) = segment("rebuild", rows);
        let index = rebuild_index(&path, SegmentKind::Messages, rows as u64, None).unwrap();
        assert_eq!(index.checkpoints().len(), 3);
        assert_eq!(
            index.checkpoints()[1].offset,
            offsets[CHECKPOINT_ROWS as usize]
        );

        let loaded = load_index(&path, SegmentKind::Messages, rows as u64)
            .unwrap()
            .unwrap();
        assert_eq!(loaded.checkpoints(), index.checkpoints());
    }

    #[test]
    fn detects_a_stale_index() {
        let (path, _) = segment("stale", 2);
        let index = rebuild_index(&path, SegmentKind::Messages, 2, None).unwrap();
        let complete = load_index(&path, SegmentKind::Messages, 2).unwrap();
        assert!(complete.is_some());
        // Pretend the segment grew far beyond the last checkpoint.
        let stale = load_index(
            &path,
            SegmentKind::Messages,
            index.checkpoints()[0].row + CHECKPOINT_ROWS + 1,
        )
        .unwrap();
        assert!(stale.is_none());
    }
}
