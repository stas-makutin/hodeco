//! Segment partitions: active/sealed segments, metadata, scans, and retention.

use crate::history::HistoryError;
use crate::history::format::{self, SegmentKind, encode_footer, encode_header, read_frame};
use crate::history::index::{self, CHECKPOINT_ROWS, Checkpoint, SegmentIndex};
use crate::history::segment::{
    SegmentMeta, SegmentWriter, read_frame_header, read_frame_streaming, scan_segment,
    segment_number,
};
use hodeco_contract::domain::RunSummary;
use hodeco_contract::utils::FileMode;
use parking_lot::{Mutex, RwLock};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct Partition {
    dir: PathBuf,
    kind: SegmentKind,
    segment_size: u64,
    file_mode: Option<FileMode>,
    inner: Mutex<PartitionInner>,
    /// Serializes file readers against deletion and segment rewrite.
    io_gate: RwLock<()>,
}

struct PartitionInner {
    segments: Vec<SegmentMeta>,
    indexes: Vec<SegmentIndex>,
    active: SegmentWriter,
    active_index: SegmentIndex,
    next_number: u64,
    rows: u64,
    bytes: u64,
    closed: bool,
}

#[derive(Clone)]
struct SegmentSnapshot {
    path: PathBuf,
    first_row: u64,
    rows: u64,
    checkpoints: Arc<Vec<Checkpoint>>,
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
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.filter_map(Result::ok) {
                let path = entry.path();
                if path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.ends_with(".hseg.tmp"))
                {
                    let _ = fs::remove_file(&path);
                }
            }
        }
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
        let mut indexes = Vec::new();
        let mut active = None;
        for (number, path) in files {
            match scan_segment(&path, kind) {
                Ok(meta) if meta.sealed => {
                    indexes.push(load_index_or_default(
                        &meta.path, kind, meta.rows, file_mode,
                    ));
                    segments.push(meta);
                }
                Ok(_meta) if Some(number) == max_number => {
                    active = Some((number, path));
                }
                Ok(_) => {
                    let mut writer = SegmentWriter::open(&path, kind, file_mode, on_corrupt)?;
                    let meta = writer.seal()?;
                    indexes.push(load_index_or_default(
                        &meta.path, kind, meta.rows, file_mode,
                    ));
                    segments.push(meta);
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

        let next_number = max_number.map_or(0, |number| number.saturating_add(1));
        let (active, active_index, next_number) = match active {
            Some((number, path)) => {
                let writer = SegmentWriter::open(&path, kind, file_mode, on_corrupt)?;
                let index = load_index_or_default(&path, kind, writer.rows(), file_mode);
                (writer, index, next_number.max(number + 1))
            }
            None => {
                let number = next_number.max(1);
                let path = segment_path(dir, number);
                (
                    SegmentWriter::create(&path, kind, file_mode)?,
                    SegmentIndex::default(),
                    number + 1,
                )
            }
        };

        let mut inner = PartitionInner {
            segments,
            indexes,
            active,
            active_index,
            next_number,
            rows: 0,
            bytes: 0,
            closed: false,
        };
        inner.recount();

        Ok(Self {
            dir: dir.to_path_buf(),
            kind,
            segment_size: segment_size.max(1),
            file_mode,
            inner: Mutex::new(inner),
            io_gate: RwLock::new(()),
        })
    }

    pub fn append(&self, body: &[u8], time: i64) -> Result<(), HistoryError> {
        let mut inner = self.inner.lock();
        if inner.closed {
            return Err(HistoryError::Closed);
        }
        if inner.active.rows() > 0 && inner.active.bytes() >= self.segment_size {
            self.rotate_locked(&mut inner)?;
        }
        let row = inner.active.rows();
        let offset = inner.active.append(body, time)?;
        inner.rows = inner.rows.saturating_add(1);
        inner.bytes = inner
            .bytes
            .saturating_add((format::FRAME_OVERHEAD + body.len()) as u64);
        if self.kind == SegmentKind::Messages && row.is_multiple_of(CHECKPOINT_ROWS) {
            let checkpoint = Checkpoint { row, offset };
            inner.active_index.push(checkpoint);
            let path = inner.active.path().to_path_buf();
            if let Err(error) =
                index::append_checkpoint(&path, self.kind, checkpoint, self.file_mode)
            {
                crate::logging::warn!(
                    path = %path.display(),
                    error = %error,
                    "unable to append history index checkpoint"
                );
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn seal_active(&self) -> Result<(), HistoryError> {
        let inner = &mut *self.inner.lock();
        if inner.closed || inner.active.rows() == 0 {
            return Ok(());
        }
        self.rotate_locked(inner)?;
        Ok(())
    }

    /// Cheap retention check used before taking the write gate. The prune
    /// itself re-checks under both locks, so a false positive is harmless.
    pub fn needs_prune(&self, max_bytes: Option<u64>, max_rows: Option<u64>) -> bool {
        let inner = self.inner.lock();
        !inner.closed && over_limits(&inner, max_bytes, max_rows)
    }

    /// Same as [`needs_prune`](Self::needs_prune), but only when a sealed
    /// segment can be removed. Message retention never rewrites the active
    /// segment, so this avoids taking the write gate for it.
    pub fn needs_segment_prune(&self, max_bytes: Option<u64>, max_rows: Option<u64>) -> bool {
        let inner = self.inner.lock();
        !inner.closed && !inner.segments.is_empty() && over_limits(&inner, max_bytes, max_rows)
    }

    /// Removes whole sealed segments while the partition exceeds the limits.
    /// The active segment is never removed. Used by message history.
    pub fn prune_segments(
        &self,
        max_bytes: Option<u64>,
        max_rows: Option<u64>,
    ) -> Result<u64, HistoryError> {
        let _gate = self.io_gate.write();
        let mut inner = self.inner.lock();
        if inner.closed {
            return Ok(0);
        }
        let mut removed_rows = 0_u64;
        loop {
            if !over_limits(&inner, max_bytes, max_rows) {
                break;
            }
            let Some(rows) = inner.drop_oldest_segment()? else {
                break;
            };
            removed_rows = removed_rows.saturating_add(rows);
        }
        Ok(removed_rows)
    }

    /// Trims the oldest records until both limits fit. A boundary segment is
    /// rewritten; the active segment is rotated first when it must lose rows.
    /// Used by task history for exact `maxRows`/`maxSize` retention.
    pub fn prune_exact(
        &self,
        max_bytes: Option<u64>,
        max_rows: Option<u64>,
    ) -> Result<bool, HistoryError> {
        let _gate = self.io_gate.write();
        let mut inner = self.inner.lock();
        if inner.closed {
            return Ok(false);
        }
        if !over_limits(&inner, max_bytes, max_rows) {
            return Ok(false);
        }
        if inner.active.rows() > 0 {
            self.rotate_locked(&mut inner)?;
        }

        let mut removed_any = false;
        loop {
            if !over_limits(&inner, max_bytes, max_rows) {
                break;
            }
            if inner.segments.is_empty() {
                break;
            }
            let rows_to_drop = max_rows.map_or(0, |max| inner.rows.saturating_sub(max));
            let bytes_to_drop = max_bytes.map_or(0, |max| inner.bytes.saturating_sub(max));
            let oldest = inner.segments[0].clone();
            if rows_to_drop >= oldest.rows && bytes_to_drop >= oldest.bytes {
                inner.drop_oldest_segment()?;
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
                    // The rewrite shifted every frame offset, so an old sidecar
                    // cannot be reused even if it happens to point at bytes that
                    // look like a frame header.
                    index::remove_index(&meta.path);
                    let index =
                        load_index_or_default(&meta.path, self.kind, meta.rows, self.file_mode);
                    inner.rows = inner.rows.saturating_sub(oldest.rows - meta.rows);
                    inner.bytes = inner.bytes.saturating_sub(oldest.bytes - meta.bytes);
                    inner.segments[0] = meta;
                    inner.indexes[0] = index;
                }
                None => {
                    index::remove_index(&oldest.path);
                    inner.indexes.remove(0);
                    inner.segments.remove(0);
                    inner.rows = inner.rows.saturating_sub(oldest.rows);
                    inner.bytes = inner.bytes.saturating_sub(oldest.bytes);
                }
            }
            removed_any = true;
            break;
        }

        Ok(removed_any)
    }

    /// Closes the active writer and deletes this partition's directory. The
    /// partition mutex serializes the delete with any in-flight append, so the
    /// store can remove it from its map without holding a global lock.
    pub fn delete(&self) -> Result<(), HistoryError> {
        let _gate = self.io_gate.write();
        let mut inner = self.inner.lock();
        if inner.closed {
            return Ok(());
        }
        inner.closed = true;
        inner.active.close()?;
        inner.segments.clear();
        inner.indexes.clear();
        inner.rows = 0;
        inner.bytes = 0;
        match fs::remove_dir_all(&self.dir) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// Closes the active writer and removes the partition's log segments and
    /// index files while leaving other files in the collector directory (such
    /// as `latest.bin`) intact.
    pub fn delete_segment_files(&self) -> Result<(), HistoryError> {
        let _gate = self.io_gate.write();
        let close_result = {
            let mut inner = self.inner.lock();
            if inner.closed {
                None
            } else {
                inner.closed = true;
                let close_result = inner.active.close();
                inner.segments.clear();
                inner.indexes.clear();
                inner.rows = 0;
                inner.bytes = 0;
                Some(close_result)
            }
        };
        let remove_result = remove_segment_files(&self.dir);
        if let Some(close_result) = close_result {
            close_result?;
        }
        remove_result
    }

    pub fn flush(&self) -> Result<(), HistoryError> {
        let file = {
            let inner = self.inner.lock();
            if inner.closed {
                return Ok(());
            }
            inner.active.file_handle()?
        };
        if let Some(file) = file {
            file.sync_data()?;
        }
        Ok(())
    }

    pub fn rows(&self) -> u64 {
        let inner = self.inner.lock();
        if inner.closed { 0 } else { inner.rows }
    }

    pub fn stats(&self) -> (u64, u64) {
        let inner = self.inner.lock();
        if inner.closed {
            (0, 0)
        } else {
            (inner.rows, inner.bytes)
        }
    }

    pub fn last_record(&self) -> Result<Option<Vec<u8>>, HistoryError> {
        let _gate = self.io_gate.read();
        let (meta, active_path, active_offset, active_rows) = {
            let inner = self.inner.lock();
            if inner.closed {
                return Ok(None);
            }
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
        if inner.closed {
            return Vec::new();
        }
        let mut metas = inner.segments.clone();
        if inner.active.rows() > 0 {
            metas.push(inner.active.meta());
        }
        metas
    }

    /// Reads a contiguous row window in oldest-first order.
    pub fn read_window_rows(
        &self,
        offset: u64,
        limit: usize,
    ) -> Result<Vec<(u64, Vec<u8>)>, HistoryError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let _gate = self.io_gate.read();
        let mut records = Vec::with_capacity(limit);
        let mut row = offset;
        for segment in self.snapshots() {
            if records.len() >= limit {
                break;
            }
            let segment_end = segment.first_row.saturating_add(segment.rows);
            if row >= segment_end {
                continue;
            }
            if row < segment.first_row {
                row = segment.first_row;
            }
            let local = row - segment.first_row;
            let take = limit
                .saturating_sub(records.len())
                .min(usize::try_from(segment.rows - local).unwrap_or(usize::MAX));
            if take == 0 {
                continue;
            }
            let mut chunk = read_segment_rows(&segment, local, take, self.kind)?;
            if chunk.is_empty() {
                break;
            }
            row = row.saturating_add(chunk.len() as u64);
            records.append(&mut chunk);
        }
        Ok(records)
    }

    /// Reads the requested oldest-first rows. `rows` must be sorted and free of
    /// duplicates. Used to materialize sparse filtered windows.
    pub fn read_selected_rows(&self, rows: &[u64]) -> Result<Vec<(u64, Vec<u8>)>, HistoryError> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let _gate = self.io_gate.read();
        let mut records = Vec::with_capacity(rows.len());
        let mut requested = 0_usize;
        for segment in self.snapshots() {
            if requested >= rows.len() {
                break;
            }
            let segment_end = segment.first_row.saturating_add(segment.rows);
            while requested < rows.len() && rows[requested] < segment.first_row {
                requested += 1;
            }
            if requested >= rows.len() || rows[requested] >= segment_end {
                continue;
            }
            let segment_rows: Vec<u64> = rows[requested..]
                .iter()
                .copied()
                .take_while(|row| *row < segment_end)
                .collect();
            requested += segment_rows.len();
            let mut chunk = read_selected_segment_rows(&segment, &segment_rows, self.kind)?;
            records.append(&mut chunk);
        }
        Ok(records)
    }

    fn snapshots(&self) -> Vec<SegmentSnapshot> {
        let inner = self.inner.lock();
        if inner.closed {
            return Vec::new();
        }
        let mut snapshots = Vec::with_capacity(inner.segments.len() + 1);
        let mut first_row = 0_u64;
        for (meta, index) in inner.segments.iter().zip(&inner.indexes) {
            snapshots.push(SegmentSnapshot {
                path: meta.path.clone(),
                first_row,
                rows: meta.rows,
                checkpoints: index.shared(),
            });
            first_row = first_row.saturating_add(meta.rows);
        }
        if inner.active.rows() > 0 {
            snapshots.push(SegmentSnapshot {
                path: inner.active.path().to_path_buf(),
                first_row,
                rows: inner.active.rows(),
                checkpoints: inner.active_index.shared(),
            });
        }
        snapshots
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
        let _gate = self.io_gate.read();
        if self.inner.lock().closed {
            return Ok(());
        }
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
    /// Test helper; production queries decode one record at a time.
    #[cfg(test)]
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
        let _gate = self.io_gate.read();
        let (segments, active_meta, active_path) = {
            let inner = self.inner.lock();
            if inner.closed {
                return Ok(Vec::new());
            }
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
        if inner.closed || inner.active.rows() == 0 {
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
        inner.indexes.push(std::mem::take(&mut inner.active_index));
        inner.recount();
        Ok(())
    }

    /// Oldest record time still retained by this partition.
    pub fn oldest_retained_time(&self) -> Option<i64> {
        let inner = self.inner.lock();
        if inner.closed {
            return None;
        }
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
        if inner.closed {
            return None;
        }
        inner
            .segments
            .iter()
            .map(|segment| segment.max_time)
            .chain((inner.active.rows() > 0).then(|| inner.active.meta().max_time))
            .max()
    }
}

impl PartitionInner {
    /// Drops the oldest sealed segment and returns its row count.
    ///
    /// The caller holds the partition lock and the I/O gate.
    fn drop_oldest_segment(&mut self) -> Result<Option<u64>, HistoryError> {
        let Some(oldest) = self.segments.first().cloned() else {
            return Ok(None);
        };
        fs::remove_file(&oldest.path)?;
        self.segments.remove(0);
        self.indexes.remove(0);
        index::remove_index(&oldest.path);
        self.rows = self.rows.saturating_sub(oldest.rows);
        self.bytes = self.bytes.saturating_sub(oldest.bytes);
        Ok(Some(oldest.rows))
    }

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

/// Reads only the `RUN_CORE` block from each run record. Action and trigger
/// bodies are skipped without reading, which is intentional: list pages must not
/// pay for command output, and a corrupt action block does not hide an otherwise
/// readable summary. The whole-record CRC is checked when the full run is
/// decoded by `tasks.getRun`.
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
        let summary = match read_summary_body(&mut file, length) {
            Ok(summary) => summary,
            Err(_) => break,
        };
        let next = body_start
            .checked_add(length as u64)
            .ok_or_else(|| HistoryError::Corrupt("history record length overflows".to_string()))?;
        file.seek(SeekFrom::Start(next))?;
        if let Some(mut summary) = summary {
            if let Some(task_id) = path
                .parent()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
            {
                summary.task_id = task_id.to_string();
            }
            if let Some(time) = summary.time.timestamp_nanos_opt()
                && from.is_none_or(|from| time >= from)
                && until.is_none_or(|until| time < until)
            {
                summaries.push((time, summary));
            }
        }
    }
    Ok(())
}

fn read_summary_body(
    file: &mut (impl Read + Seek),
    length: usize,
) -> Result<Option<RunSummary>, HistoryError> {
    // Summary pages need the core, trigger kind, and action/next counts. Read
    // block headers incrementally and skip payload bodies instead of loading
    // the whole record, which can contain large command output and payloads.
    use crate::history::codec;
    let mut remaining = length;
    if remaining < 2 {
        return Ok(None);
    }
    let mut count = [0_u8; 2];
    file.read_exact(&mut count)?;
    remaining -= 2;
    let block_count = u16::from_le_bytes(count) as usize;
    let mut core = None;
    let mut trigger_kind = None;
    let mut action_count = 0_u32;
    let mut next_count = 0_u32;
    for _ in 0..block_count {
        if remaining < 5 {
            // Tolerate a corrupt trailing block once the summary is readable.
            if core.is_some() && trigger_kind.is_some() {
                break;
            }
            return Ok(None);
        }
        let mut header = [0_u8; 5];
        file.read_exact(&mut header)?;
        remaining -= 5;
        let kind = header[0];
        let block_length = u32::from_le_bytes(header[1..5].try_into().unwrap()) as usize;
        if block_length > remaining {
            if core.is_some() && trigger_kind.is_some() {
                break;
            }
            return Ok(None);
        }
        if kind == codec::RUN_CORE && core.is_none() {
            let mut block = vec![0_u8; block_length];
            file.read_exact(&mut block)?;
            core = Some(block);
        } else if kind == codec::NEXT_TASKS && block_length >= 2 {
            let mut length = [0_u8; 2];
            file.read_exact(&mut length)?;
            file.seek_relative((block_length - 2) as i64)?;
            next_count = u32::from(u16::from_le_bytes(length));
        } else {
            file.seek_relative(block_length as i64)?;
        }
        if codec::is_action_block(kind) {
            action_count = action_count.saturating_add(1);
        }
        if codec::is_trigger_block(kind) {
            trigger_kind.get_or_insert(kind);
        }
        remaining -= block_length;
    }
    let (Some(core), Some(trigger_kind)) = (core, trigger_kind) else {
        return Ok(None);
    };
    let Ok(mut summary) = codec::decode_summary_core("", &core, trigger_kind) else {
        return Ok(None);
    };
    summary.action_count = action_count;
    summary.next_count = next_count;
    Ok(Some(summary))
}

fn read_segment_rows(
    segment: &SegmentSnapshot,
    local_start: u64,
    take: usize,
    kind: SegmentKind,
) -> Result<Vec<(u64, Vec<u8>)>, HistoryError> {
    let (mut file, mut row) = open_segment_at(segment, local_start)?;
    let mut records = Vec::with_capacity(take);
    while records.len() < take && row < segment.rows {
        let Some(body) = read_frame_streaming(&mut file, kind.max_record_len())? else {
            break;
        };
        let global_row = segment.first_row.saturating_add(row);
        records.push((global_row, body));
        row += 1;
    }
    Ok(records)
}

fn read_selected_segment_rows(
    segment: &SegmentSnapshot,
    rows: &[u64],
    kind: SegmentKind,
) -> Result<Vec<(u64, Vec<u8>)>, HistoryError> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let first_local = rows[0].saturating_sub(segment.first_row);
    let (mut file, mut row) = open_segment_at(segment, first_local)?;
    let mut records = Vec::with_capacity(rows.len());
    let mut wanted = 0_usize;
    while wanted < rows.len() && row < segment.rows {
        let wanted_local = rows[wanted].saturating_sub(segment.first_row);
        if row == wanted_local {
            let Some(body) = read_frame_streaming(&mut file, kind.max_record_len())? else {
                break;
            };
            records.push((rows[wanted], body));
            wanted += 1;
            row += 1;
        } else {
            let Some((length, _)) = read_frame_header(&mut file)? else {
                break;
            };
            file.seek(SeekFrom::Current(length as i64))?;
            row += 1;
        }
    }
    Ok(records)
}

fn open_segment_at(
    segment: &SegmentSnapshot,
    local_row: u64,
) -> Result<(fs::File, u64), HistoryError> {
    let position = segment
        .checkpoints
        .partition_point(|checkpoint| checkpoint.row <= local_row);
    let checkpoint = position
        .checked_sub(1)
        .map(|index| segment.checkpoints[index])
        .unwrap_or(Checkpoint {
            row: 0,
            offset: format::HEADER_LEN as u64,
        });
    let mut file = fs::File::open(&segment.path)?;
    file.seek(SeekFrom::Start(checkpoint.offset))?;
    let mut row = checkpoint.row;
    while row < local_row {
        let Some((length, _)) = read_frame_header(&mut file)? else {
            break;
        };
        file.seek(SeekFrom::Current(length as i64))?;
        row += 1;
    }
    Ok((file, row))
}

fn load_index_or_default(
    segment: &Path,
    kind: SegmentKind,
    rows: u64,
    file_mode: Option<FileMode>,
) -> SegmentIndex {
    if kind != SegmentKind::Messages {
        // Task and state history never reads row windows; drop sidecars left by
        // an earlier build instead of paying to scan and rewrite them.
        index::remove_index(segment);
        return SegmentIndex::default();
    }
    match index::ensure_index(segment, kind, rows, file_mode) {
        Ok(index) => index,
        Err(error) => {
            crate::logging::warn!(
                path = %segment.display(),
                error = %error,
                "unable to load or rebuild history index; using a full scan fallback"
            );
            SegmentIndex::default()
        }
    }
}

fn over_limits(inner: &PartitionInner, max_bytes: Option<u64>, max_rows: Option<u64>) -> bool {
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
    for &(start, end) in kept {
        rows += 1;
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
    let mut last_record_offset = 0_u64;
    file.write_all(&header)?;
    for &(start, end) in kept {
        last_record_offset = bytes;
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
        crate::utils::set_file_mode(&temporary, mode)?;
    }
    // Replace the segment atomically. `std::fs::rename` replaces an existing
    // file on both Unix and Windows, so a failed rename leaves the original
    // segment intact instead of deleting it first.
    fs::rename(&temporary, &meta.path).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })?;

    Ok(Some(SegmentMeta {
        path: meta.path.clone(),
        rows,
        bytes,
        min_time: if rows == 0 { 0 } else { min_time },
        max_time: if rows == 0 { 0 } else { max_time },
        last_record_offset,
        sealed: true,
    }))
}

/// Removes history segment and index files from a collector directory without
/// touching unrelated files such as `latest.bin`.
pub(crate) fn remove_segment_files(dir: &Path) -> Result<(), HistoryError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let file = entry?.path();
        if !matches!(
            file.extension().and_then(|ext| ext.to_str()),
            Some("hseg") | Some("hidx")
        ) {
            continue;
        }
        match fs::remove_file(&file) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    if fs::read_dir(dir)
        .ok()
        .is_some_and(|mut entries| entries.next().is_none())
    {
        let _ = fs::remove_dir(dir);
    }
    Ok(())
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
        body.extend_from_slice(&hodeco_contract::catalog::PROTOCOL_ZWAVE.to_le_bytes());
        body.extend_from_slice(&hodeco_contract::catalog::TRANSPORT_SERIAL.to_le_bytes());
        let value = "COM3";
        body.extend_from_slice(&(value.len() as u32).to_le_bytes());
        body.extend_from_slice(value.as_bytes());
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
        let last = partition.last_record().unwrap().expect("last record");
        assert_eq!(
            crate::history::messages::message_time(&last),
            Some(5),
            "a rewritten segment must report its new last-record offset"
        );
        drop(partition);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn row_windows_and_selected_rows_use_checkpoints_across_segments() {
        let dir = std::env::temp_dir().join(format!(
            "hodeco-partition-row-window-{}",
            uuid::Uuid::new_v4()
        ));
        let partition = Partition::open(
            &dir,
            SegmentKind::Messages,
            16 * 1024,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        for time in 0..600 {
            partition.append(&record(time), time).unwrap();
        }
        let window = partition.read_window_rows(120, 5).unwrap();
        assert_eq!(
            window
                .iter()
                .map(|(row, body)| (*row, crate::history::messages::message_time(body)))
                .collect::<Vec<_>>(),
            vec![
                (120, Some(120)),
                (121, Some(121)),
                (122, Some(122)),
                (123, Some(123)),
                (124, Some(124)),
            ]
        );
        let selected = partition.read_selected_rows(&[0, 255, 256, 599]).unwrap();
        assert_eq!(
            selected
                .iter()
                .map(|(row, body)| (*row, crate::history::messages::message_time(body)))
                .collect::<Vec<_>>(),
            vec![
                (0, Some(0)),
                (255, Some(255)),
                (256, Some(256)),
                (599, Some(599))
            ]
        );
        drop(partition);

        let reopened = Partition::open(
            &dir,
            SegmentKind::Messages,
            1024,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        let window = reopened.read_window_rows(256, 2).unwrap();
        assert_eq!(
            window
                .iter()
                .map(|(row, body)| (*row, crate::history::messages::message_time(body)))
                .collect::<Vec<_>>(),
            vec![(256, Some(256)), (257, Some(257))]
        );
        drop(reopened);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_old_segment_version_is_skipped_and_a_new_segment_is_created() {
        let dir = std::env::temp_dir().join(format!(
            "hodeco-partition-old-version-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let old_path = segment_path(&dir, 1);
        let mut header = encode_header(SegmentKind::Messages, 0);
        header[4] = 2;
        std::fs::write(&old_path, header).unwrap();

        let partition = Partition::open(
            &dir,
            SegmentKind::Messages,
            16 * 1024,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        assert_eq!(partition.rows(), 0);
        partition.append(&record(1), 1).unwrap();
        assert_eq!(partition.rows(), 1);
        assert!(old_path.is_file());
        drop(partition);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_sidecar_is_rebuilt_without_losing_rows() {
        let (partition, dir) = partition("missing-hidx");
        for time in 0..300 {
            partition.append(&record(time), time).unwrap();
        }
        drop(partition);
        let mut segments: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("hseg"))
            .collect();
        segments.sort();
        let segment = segments.into_iter().next().expect("segment");
        std::fs::remove_file(segment.with_extension("hidx")).unwrap();

        let reopened = Partition::open(
            &dir,
            SegmentKind::Messages,
            1024,
            None,
            hodeco_contract::config::CorruptPolicy::Ignore,
        )
        .unwrap();
        assert_eq!(reopened.rows(), 300);
        let window = reopened.read_window_rows(1, 1).unwrap();
        assert_eq!(
            crate::history::messages::message_time(&window[0].1),
            Some(1)
        );
        assert!(segment.with_extension("hidx").is_file());
        drop(reopened);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn delete_closes_and_removes_the_partition() {
        let (partition, dir) = partition("delete");
        partition.append(&record(1), 1).unwrap();
        partition.delete().unwrap();
        assert!(!dir.exists());
        assert_eq!(partition.rows(), 0);
        assert!(matches!(
            partition.append(&record(2), 2),
            Err(HistoryError::Closed)
        ));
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
