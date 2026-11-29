//! Segment partitions: active/sealed segments, metadata, scans, and retention.

use crate::history::HistoryError;
use crate::history::format::{self, SegmentKind, encode_footer, encode_header, read_frame};
use crate::history::segment::{SegmentMeta, SegmentWriter, scan_segment, segment_number};
use hodeco_contract::domain::RunSummary;
use hodeco_contract::utils::FileMode;
use parking_lot::Mutex;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub struct Partition {
    dir: PathBuf,
    kind: SegmentKind,
    segment_size: u64,
    file_mode: Option<FileMode>,
    inner: Mutex<PartitionInner>,
}

struct PartitionInner {
    segments: Vec<SegmentMeta>,
    active: SegmentWriter,
    next_number: u64,
    rows: u64,
    bytes: u64,
    changed: bool,
}

impl Partition {
    pub fn open(
        dir: &Path,
        kind: SegmentKind,
        segment_size: u64,
        file_mode: Option<FileMode>,
        on_corrupt: hodeco_contract::config::CorruptPolicy,
    ) -> Result<Self, HistoryError> {
        fs::create_dir_all(dir)?;
        let mut files: Vec<(u64, PathBuf)> = fs::read_dir(dir)?
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("hseg") {
                    return None;
                }
                segment_number(&path).map(|number| (number, path))
            })
            .collect();
        files.sort_by_key(|(number, _)| *number);

        let max_number = files.last().map(|(number, _)| *number);
        let mut segments = Vec::new();
        let mut active = None;
        for (number, path) in files {
            match scan_segment(&path, kind) {
                Ok(meta) if meta.sealed => segments.push(meta),
                Ok(_meta) if Some(number) == max_number => {
                    active = Some((number, path));
                }
                Ok(_) => {
                    let mut writer = SegmentWriter::open(&path, kind, file_mode, on_corrupt)?;
                    segments.push(writer.seal()?);
                }
                Err(error) => match on_corrupt {
                    hodeco_contract::config::CorruptPolicy::Ignore => {
                        crate::logging::warn!(
                            path = %path.display(),
                            error = %error,
                            "ignoring corrupt history segment"
                        );
                    }
                    hodeco_contract::config::CorruptPolicy::Fail => return Err(error),
                },
            }
        }

        let next_number = files_max_number(dir).unwrap_or(0) + 1;
        let (active, next_number) = match active {
            Some((number, path)) => (
                SegmentWriter::open(&path, kind, file_mode, on_corrupt)?,
                next_number.max(number + 1),
            ),
            None => {
                let number = next_number.max(1);
                let path = segment_path(dir, number);
                (SegmentWriter::create(&path, kind, file_mode)?, number + 1)
            }
        };

        let mut inner = PartitionInner {
            segments,
            active,
            next_number,
            rows: 0,
            bytes: 0,
            changed: false,
        };
        inner.recount();

        Ok(Self {
            dir: dir.to_path_buf(),
            kind,
            segment_size: segment_size.max(1),
            file_mode,
            inner: Mutex::new(inner),
        })
    }

    pub fn append(&self, body: &[u8], time: i64) -> Result<(), HistoryError> {
        let mut inner = self.inner.lock();
        if inner.active.rows() > 0 && inner.active.bytes() >= self.segment_size {
            self.rotate_locked(&mut inner)?;
        }
        inner.active.append(body, time)?;
        inner.recount();
        inner.changed = true;
        Ok(())
    }

    pub fn seal_active(&self) -> Result<(), HistoryError> {
        let inner = &mut *self.inner.lock();
        if inner.active.rows() == 0 {
            return Ok(());
        }
        self.rotate_locked(inner)?;
        inner.changed = true;
        Ok(())
    }

    /// Removes whole sealed segments while the partition exceeds the limits.
    /// The active segment is never removed. Used by message history.
    pub fn prune_segments(
        &self,
        max_bytes: Option<u64>,
        max_rows: Option<u64>,
    ) -> Result<bool, HistoryError> {
        let mut inner = self.inner.lock();
        let mut removed = false;
        loop {
            let over = max_bytes.is_some_and(|max| inner.bytes > max)
                || max_rows.is_some_and(|max| inner.rows > max);
            if !over || inner.segments.is_empty() {
                break;
            }
            let oldest = inner.segments.remove(0);
            fs::remove_file(&oldest.path)?;
            inner.rows = inner.rows.saturating_sub(oldest.rows);
            inner.bytes = inner.bytes.saturating_sub(oldest.bytes);
            removed = true;
        }
        if removed {
            inner.changed = true;
        }
        Ok(removed)
    }

    /// Trims the oldest records until both limits fit. A boundary segment is
    /// rewritten; the active segment is rotated first when it must lose rows.
    /// Used by task history for exact `maxRows`/`maxSize` retention.
    pub fn prune_exact(
        &self,
        max_bytes: Option<u64>,
        max_rows: Option<u64>,
    ) -> Result<bool, HistoryError> {
        let mut inner = self.inner.lock();
        if !is_over(&inner, max_bytes, max_rows) {
            return Ok(false);
        }
        if inner.active.rows() > 0 {
            self.rotate_locked(&mut inner)?;
        }

        let mut removed_any = false;
        loop {
            if !is_over(&inner, max_bytes, max_rows) {
                break;
            }
            if inner.segments.is_empty() {
                break;
            }
            let rows_to_drop = max_rows.map_or(0, |max| inner.rows.saturating_sub(max));
            let bytes_to_drop = max_bytes.map_or(0, |max| inner.bytes.saturating_sub(max));
            let oldest = inner.segments[0].clone();
            if rows_to_drop >= oldest.rows && bytes_to_drop >= oldest.bytes {
                fs::remove_file(&oldest.path)?;
                inner.segments.remove(0);
                inner.rows = inner.rows.saturating_sub(oldest.rows);
                inner.bytes = inner.bytes.saturating_sub(oldest.bytes);
                removed_any = true;
                continue;
            }
            match rewrite_segment_suffix(
                &oldest,
                self.kind,
                rows_to_drop,
                bytes_to_drop,
                self.file_mode,
            )? {
                Some(meta) => {
                    inner.rows = inner.rows.saturating_sub(oldest.rows - meta.rows);
                    inner.bytes = inner.bytes.saturating_sub(oldest.bytes - meta.bytes);
                    inner.segments[0] = meta;
                }
                None => {
                    inner.segments.remove(0);
                    inner.rows = inner.rows.saturating_sub(oldest.rows);
                    inner.bytes = inner.bytes.saturating_sub(oldest.bytes);
                }
            }
            removed_any = true;
            break;
        }

        if removed_any {
            inner.changed = true;
        }
        Ok(removed_any)
    }

    pub fn flush(&self) -> Result<(), HistoryError> {
        self.inner.lock().active.flush()
    }

    pub fn shutdown(&self) -> Result<(), HistoryError> {
        self.flush()
    }

    pub fn rows(&self) -> u64 {
        self.inner.lock().rows
    }

    pub fn stats(&self) -> (u64, u64) {
        let inner = self.inner.lock();
        (inner.rows, inner.bytes)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn last_record(&self) -> Result<Option<Vec<u8>>, HistoryError> {
        let (meta, active_path, active_offset, active_rows) = {
            let inner = self.inner.lock();
            (
                inner.segments.last().cloned(),
                inner.active.path().to_path_buf(),
                inner.active.last_record_offset(),
                inner.active.rows(),
            )
        };
        if active_rows > 0 {
            return crate::history::segment::read_record_at(&active_path, active_offset, self.kind);
        }
        let Some(meta) = meta else {
            return Ok(None);
        };
        crate::history::segment::read_record_at(&meta.path, meta.last_record_offset, self.kind)
    }

    /// Returns sealed segments plus the active segment when it has rows.
    pub fn segment_metas(&self) -> Vec<SegmentMeta> {
        let inner = self.inner.lock();
        let mut metas = inner.segments.clone();
        if inner.active.rows() > 0 {
            metas.push(inner.active.meta());
        }
        metas
    }

    /// Streams matching records from one segment. Returning `false` from
    /// `visit` stops the scan. Records are read one frame at a time so a scan
    /// never holds a whole segment in memory.
    pub fn for_each_record_in(
        &self,
        meta: &SegmentMeta,
        from: Option<i64>,
        until: Option<i64>,
        mut visit: impl FnMut(i64, &[u8]) -> Result<bool, HistoryError>,
    ) -> Result<(), HistoryError> {
        if !meta.overlaps(from, until) {
            return Ok(());
        }
        let mut file = match fs::File::open(&meta.path) {
            Ok(file) => std::io::BufReader::new(file),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        file.seek(SeekFrom::Start(format::HEADER_LEN as u64))?;

        while let Ok(Some(body)) =
            crate::history::segment::read_frame_streaming(&mut file, self.kind.max_record_len())
        {
            // Torn tails stop the scan; corrupt framing ends the segment
            // here too, matching the on-disk truncation on reopen.
            if let Some(time) = crate::history::segment_time(self.kind, &body)
                && from.is_none_or(|from| time >= from)
                && until.is_none_or(|until| time < until)
                && !visit(time, &body)?
            {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Reads matching records in file order and returns `(time, body)` pairs.
    /// The caller sorts and filters the result for paging.
    pub fn read_records(
        &self,
        from: Option<i64>,
        until: Option<i64>,
    ) -> Result<Vec<(i64, Vec<u8>)>, HistoryError> {
        let mut records = Vec::new();
        for meta in self.segment_metas() {
            self.for_each_record_in(&meta, from, until, |time, body| {
                records.push((time, body.to_vec()));
                Ok(true)
            })?;
        }
        Ok(records)
    }

    /// Reads run summaries without loading action or trigger bodies. The
    /// caller filters and pages the summaries.
    pub fn read_run_summaries(
        &self,
        from: Option<i64>,
        until: Option<i64>,
    ) -> Result<Vec<(i64, RunSummary)>, HistoryError> {
        if self.kind != SegmentKind::Runs {
            return Err(HistoryError::Corrupt(
                "run summaries require a runs partition".to_string(),
            ));
        }
        let (segments, active_meta, active_path) = {
            let inner = self.inner.lock();
            (
                inner
                    .segments
                    .iter()
                    .filter(|segment| segment.overlaps(from, until))
                    .cloned()
                    .collect::<Vec<_>>(),
                inner.active.meta(),
                inner.active.path().to_path_buf(),
            )
        };
        let mut summaries = Vec::new();
        for meta in segments {
            read_summaries_file(&meta.path, from, until, &mut summaries)?;
        }
        if active_meta.rows > 0 && active_meta.overlaps(from, until) {
            read_summaries_file(&active_path, from, until, &mut summaries)?;
        }
        Ok(summaries)
    }

    fn rotate_locked(&self, inner: &mut PartitionInner) -> Result<(), HistoryError> {
        if inner.active.rows() == 0 {
            return Ok(());
        }
        let next_number = inner.next_number;
        inner.next_number += 1;
        let replacement = SegmentWriter::create(
            &segment_path(&self.dir, next_number),
            self.kind,
            self.file_mode,
        )?;
        let mut old = std::mem::replace(&mut inner.active, replacement);
        inner.segments.push(old.seal()?);
        inner.recount();
        Ok(())
    }

    /// Oldest record time still retained by this partition.
    pub fn oldest_retained_time(&self) -> Option<i64> {
        let inner = self.inner.lock();
        inner
            .segments
            .iter()
            .map(|segment| segment.min_time)
            .chain((inner.active.rows() > 0).then(|| inner.active.meta().min_time))
            .min()
    }

    /// Newest record time currently retained by this partition.
    pub fn latest_time(&self) -> Option<i64> {
        let inner = self.inner.lock();
        inner
            .segments
            .iter()
            .map(|segment| segment.max_time)
            .chain((inner.active.rows() > 0).then(|| inner.active.meta().max_time))
            .max()
    }
}

impl PartitionInner {
    fn recount(&mut self) {
        self.rows = self
            .segments
            .iter()
            .map(|segment| segment.rows)
            .sum::<u64>()
            + self.active.rows();
        self.bytes = self
            .segments
            .iter()
            .map(|segment| segment.bytes)
            .sum::<u64>()
            + self.active.bytes();
    }
}

fn read_summaries_file(
    path: &Path,
    from: Option<i64>,
    until: Option<i64>,
    summaries: &mut Vec<(i64, RunSummary)>,
) -> Result<(), HistoryError> {
    let mut file = match fs::File::open(path) {
        Ok(file) => std::io::BufReader::new(file),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    file.seek(SeekFrom::Start(format::HEADER_LEN as u64))?;
    while let Some((length, _)) = crate::history::segment::read_frame_header(&mut file)? {
        if length > SegmentKind::Runs.max_record_len() {
            break;
        }
        let body_start = file.stream_position()?;
        let summary = match read_summary_body(&mut file) {
            Ok(summary) => summary,
            Err(_) => break,
        };
        let next = body_start
            .checked_add(length as u64)
            .ok_or_else(|| HistoryError::Corrupt("history record length overflows".to_string()))?;
        file.seek(SeekFrom::Start(next))?;
        if let Some(summary) = summary
            && let Some(time) = summary.time.timestamp_nanos_opt()
            && from.is_none_or(|from| time >= from)
            && until.is_none_or(|until| time < until)
        {
            summaries.push((time, summary));
        }
    }
    Ok(())
}

fn read_summary_body(
    file: &mut (impl std::io::Read + Seek),
) -> Result<Option<RunSummary>, HistoryError> {
    let mut count = [0_u8; 2];
    file.read_exact(&mut count)?;
    let blocks = u16::from_le_bytes(count) as usize;
    for _ in 0..blocks {
        let mut header = [0_u8; 6];
        file.read_exact(&mut header)?;
        let kind = u16::from_le_bytes(header[..2].try_into().unwrap());
        let length = u32::from_le_bytes(header[2..].try_into().unwrap()) as usize;
        if kind == crate::history::codec::RUN_CORE {
            let mut body = vec![0_u8; length];
            file.read_exact(&mut body)?;
            return crate::history::codec::decode_core(&body).map(Some);
        }
        file.seek(SeekFrom::Current(length as i64))?;
    }
    Ok(None)
}

fn is_over(inner: &PartitionInner, max_bytes: Option<u64>, max_rows: Option<u64>) -> bool {
    max_bytes.is_some_and(|max| inner.bytes > max) || max_rows.is_some_and(|max| inner.rows > max)
}

/// Rewrites a sealed segment keeping its newest records. Drops at least
/// `drop_rows` rows and `drop_bytes` bytes from the front, then writes the
/// remaining raw frames to a temporary file and replaces the original.
fn rewrite_segment_suffix(
    meta: &SegmentMeta,
    kind: SegmentKind,
    drop_rows: u64,
    drop_bytes: u64,
    file_mode: Option<FileMode>,
) -> Result<Option<SegmentMeta>, HistoryError> {
    let mut data = Vec::new();
    fs::File::open(&meta.path)?.read_to_end(&mut data)?;
    let mut frames: Vec<(usize, usize)> = Vec::new();
    let mut offset = format::HEADER_LEN;
    while offset < data.len() {
        match read_frame(&data, offset, kind.max_record_len()) {
            Ok(Some(frame)) => {
                frames.push((offset, frame.next_offset));
                offset = frame.next_offset;
            }
            Ok(None) | Err(_) => break,
        }
    }

    let mut skip = 0_usize;
    let mut skipped_rows = 0_u64;
    let mut skipped_bytes = 0_u64;
    while skip < frames.len() && (skipped_rows < drop_rows || skipped_bytes < drop_bytes) {
        let (start, end) = frames[skip];
        skipped_rows += 1;
        skipped_bytes += (end - start) as u64;
        skip += 1;
    }
    if skip == 0 {
        return Ok(Some(meta.clone()));
    }
    if skip == frames.len() {
        fs::remove_file(&meta.path)?;
        return Ok(None);
    }

    let kept = &frames[skip..];
    let mut rows = 0_u64;
    let mut min_time = i64::MAX;
    let mut max_time = i64::MIN;
    let mut last_record_offset = 0_u64;
    for &(start, end) in kept {
        rows += 1;
        last_record_offset = start as u64;
        let body = data
            .get(start + format::FRAME_OVERHEAD..end)
            .ok_or_else(|| HistoryError::Corrupt("history frame is truncated".to_string()))?;
        if let Some(time) = crate::history::segment_time(kind, body) {
            min_time = min_time.min(time);
            max_time = max_time.max(time);
        }
    }
    if rows == 0 {
        fs::remove_file(&meta.path)?;
        return Ok(None);
    }

    let temporary = meta.path.with_extension("hseg.tmp");
    let header = encode_header(kind, chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0));
    let mut file = fs::File::create(&temporary)?;
    let mut bytes = header.len() as u64;
    file.write_all(&header)?;
    for &(start, end) in kept {
        let frame = &data[start..end];
        file.write_all(frame)?;
        bytes += frame.len() as u64;
    }
    let footer = encode_footer(format::SegmentFooter {
        rows,
        min_time,
        max_time,
        last_record_offset,
    });
    file.write_all(&footer)?;
    bytes += footer.len() as u64;
    file.sync_all()?;
    drop(file);
    if let Some(mode) = file_mode {
        crate::history::apply_file_mode(&temporary, mode)?;
    }
    // Windows cannot rename over an existing file. The old sealed segment has
    // already been read into memory and is no longer needed.
    let _ = fs::remove_file(&meta.path);
    fs::rename(&temporary, &meta.path).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })?;

    Ok(Some(SegmentMeta {
        path: meta.path.clone(),
        number: meta.number,
        rows,
        bytes,
        min_time: if rows == 0 { 0 } else { min_time },
        max_time: if rows == 0 { 0 } else { max_time },
        last_record_offset,
        sealed: true,
    }))
}

fn files_max_number(dir: &Path) -> Option<u64> {
    fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| segment_number(&entry.path()))
        .max()
}

pub fn segment_path(dir: &Path, number: u64) -> PathBuf {
    dir.join(format!("{number:08}.hseg"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::format::SegmentKind;

    fn partition(name: &str) -> (Partition, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("hodeco-partition-{name}-{}", uuid::Uuid::new_v4()));
        (
            Partition::open(
                &dir,
                SegmentKind::Messages,
                1024,
                None,
                hodeco_contract::config::CorruptPolicy::Ignore,
            )
            .unwrap(),
            dir,
        )
    }

    fn record(time: i64) -> Vec<u8> {
        let mut body = Vec::new();
        for value in ["zwave", "serial", "COM3"] {
            body.extend_from_slice(&(value.len() as u32).to_le_bytes());
            body.extend_from_slice(value.as_bytes());
        }
        body.extend_from_slice(&[0_u8; 16]);
        body.extend_from_slice(&time.to_le_bytes());
        body.push(0);
        body.extend_from_slice(&0_u32.to_le_bytes());
        body
    }

    #[test]
    fn exact_rows_keeps_newest_records() {
        let (partition, dir) = partition("rows");
        for time in 1..=5 {
            partition.append(&record(time), time).unwrap();
        }
        partition.prune_exact(None, Some(3)).unwrap();
        assert_eq!(partition.rows(), 3);
        let records = partition.read_records(None, None).unwrap();
        assert_eq!(
            records.iter().map(|(time, _)| *time).collect::<Vec<_>>(),
            vec![3, 4, 5]
        );
        drop(partition);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn prune_segments_never_touches_active() {
        let (partition, dir) = partition("segments");
        for time in 1..=5 {
            partition.append(&record(time), time).unwrap();
            partition.seal_active().unwrap();
        }
        partition.append(&record(6), 6).unwrap();
        let before = partition.rows();
        assert_eq!(before, 6);
        partition.prune_segments(Some(1), None).unwrap();
        assert_eq!(partition.rows(), 1);
        let records = partition.read_records(None, None).unwrap();
        assert_eq!(records.last().unwrap().0, 6);
        drop(partition);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn corrupt_tail_is_truncated_on_reopen() {
        let (partition, dir) = partition("torn");
        partition.append(&record(1), 1).unwrap();
        partition.seal_active().unwrap();
        let active = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("hseg"))
            .max()
            .unwrap();
        let mut data = std::fs::read(&active).unwrap();
        data.push(0xAA);
        std::fs::write(&active, &data).unwrap();
        drop(partition);

        let partition = Partition::open(
            &dir,
            SegmentKind::Messages,
            1024,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        assert_eq!(partition.rows(), 1);
        drop(partition);
        let _ = std::fs::remove_dir_all(dir);
    }
}
