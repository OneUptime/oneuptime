//! The files of the write-ahead log: how a batch of rows stands in one, and what they are named.
//!
//! A segment is a row of frames (little-endian):
//! `[frame_len: u32][crc32: u32][table_len: u16][table_utf8][payload]`, where `crc32` covers
//! `[table_len..end]` and `frame_len == 2 + table_len + payload_len`. Where the highest bit of
//! `table_len` is set, the payload is packed: `[rows_len: u32][the rows, deflated]`.
//!
//! Earlier versions packed nothing and named a segment `.seg`. This one reads those too, and names
//! its own `.segz`: an earlier version that runs beside it, or that somebody goes back to, leaves
//! alone what it could not read.

use crate::wal::WalRecord;
use crate::ClickHouseError;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const SEGMENT_SUFFIX: &str = ".segz";
const EARLIER_SEGMENT_SUFFIX: &str = ".seg";
const TEMP_SUFFIX: &str = ".tmp";

/// Set in `table_len` where the payload is packed.
const PACKED: u16 = 1 << 15;
/// Rows of fewer bytes are written as they are: a sync writes whole blocks of the disk anyway.
const MIN_PACKED_BYTES: usize = 1024;

/// A batch of rows as it is written.
pub(crate) struct Frame {
    pub(crate) bytes: Vec<u8>,
    /// What it would take without being packed, as it does in memory once it is read.
    pub(crate) unpacked_bytes: u64,
}

fn protocol_err<E: std::fmt::Display>(err: E) -> ClickHouseError {
    ClickHouseError::Protocol(err.to_string())
}

/// `rows` deflated at the fastest level, after their length; `None` where that saves nothing.
fn pack(rows: &[u8]) -> Result<Option<Vec<u8>>, ClickHouseError> {
    if rows.len() < MIN_PACKED_BYTES {
        return Ok(None);
    }
    let Ok(rows_len) = u32::try_from(rows.len()) else {
        return Ok(None);
    };
    let mut packing = DeflateEncoder::new(rows_len.to_le_bytes().to_vec(), Compression::fast());
    packing.write_all(rows)?;
    let packed = packing.finish()?;
    Ok((packed.len() < rows.len()).then_some(packed))
}

fn unpack(packed: &[u8]) -> Result<Vec<u8>, ClickHouseError> {
    let (rows_len, deflated) = packed
        .split_first_chunk::<4>()
        .ok_or_else(|| protocol_err("a packed batch of the write-ahead log has no length"))?;
    let rows_len = u32::from_le_bytes(*rows_len) as usize;
    let mut rows = Vec::with_capacity(rows_len);
    DeflateDecoder::new(deflated).read_to_end(&mut rows)?;
    if rows.len() != rows_len {
        return Err(protocol_err(format!(
            "a batch of the write-ahead log has {} bytes, not the {rows_len} it was written with",
            rows.len()
        )));
    }
    Ok(rows)
}

/// `record` as it is written. Packing a large one keeps the processor busy for a while.
pub(crate) fn encode_frame(record: &WalRecord) -> Result<Frame, ClickHouseError> {
    let table = record.table.as_bytes();
    let table_len = u16::try_from(table.len())
        .ok()
        .filter(|table_len| table_len & PACKED == 0)
        .ok_or_else(|| protocol_err("a table's name is too long for the write-ahead log"))?;
    let packed = pack(&record.payload)?;
    let (table_len, payload) = match &packed {
        Some(packed) => (table_len | PACKED, packed.as_slice()),
        None => (table_len, record.payload.as_slice()),
    };
    let body_len = 2usize
        .saturating_add(table.len())
        .saturating_add(payload.len());
    let frame_len = u32::try_from(body_len).map_err(protocol_err)?;

    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&table_len.to_le_bytes());
    hasher.update(table);
    hasher.update(payload);

    let mut bytes = Vec::with_capacity(8usize.saturating_add(body_len));
    bytes.extend_from_slice(&frame_len.to_le_bytes());
    bytes.extend_from_slice(&hasher.finalize().to_le_bytes());
    bytes.extend_from_slice(&table_len.to_le_bytes());
    bytes.extend_from_slice(table);
    bytes.extend_from_slice(payload);
    let saved = record.payload.len().saturating_sub(payload.len());
    let unpacked_bytes = bytes.len().saturating_add(saved) as u64;
    Ok(Frame {
        bytes,
        unpacked_bytes,
    })
}

pub(crate) fn encode_frames(records: &[WalRecord]) -> Result<Vec<Frame>, ClickHouseError> {
    records.iter().map(encode_frame).collect()
}

/// The frame `data` begins with, and what comes after it: its body, or `None` for one the disk
/// changed. `None` at the end, and where the last frame was not wholly written.
fn next_frame(data: &[u8]) -> Option<(Option<&[u8]>, &[u8])> {
    let (frame_len, rest) = data.split_first_chunk::<4>()?;
    let (crc, rest) = rest.split_first_chunk::<4>()?;
    let frame_len = u32::from_le_bytes(*frame_len) as usize;
    if frame_len < 2 {
        return None;
    }
    let (body, rest) = rest.split_at_checked(frame_len)?;
    let as_written = crc32fast::hash(body) == u32::from_le_bytes(*crc);
    Some((as_written.then_some(body), rest))
}

/// The table of a frame's body, its payload, and whether that is packed.
fn parts_of(body: &[u8]) -> Option<(&str, &[u8], bool)> {
    let (table_len, rest) = body.split_first_chunk::<2>()?;
    let table_len = u16::from_le_bytes(*table_len);
    let (table, payload) = rest.split_at_checked(usize::from(table_len & !PACKED))?;
    Some((
        std::str::from_utf8(table).ok()?,
        payload,
        table_len & PACKED != 0,
    ))
}

/// Repairs a WAL segment on startup: keeps every undamaged frame (even behind a
/// corrupted frame, `#21750`), removes damaged frames and any incomplete trailing
/// bytes, logs what was removed, and returns the segment's repaired byte length.
pub(crate) fn repair_segment_file(path: &Path) -> Result<u64, ClickHouseError> {
    let data = fs::read(path)?;
    let mut rest = data.as_slice();
    let mut valid_ranges: Vec<(usize, usize)> = Vec::new();
    let mut damaged_batches = 0usize;
    let mut offset = 0usize;
    while let Some((body, after)) = next_frame(rest) {
        let frame_len = rest.len() - after.len();
        let is_valid = body.is_some_and(|body| {
            parts_of(body).is_some_and(|(_, payload, packed)| !packed || unpack(payload).is_ok())
        });
        if is_valid {
            valid_ranges.push((offset, offset + frame_len));
        } else {
            damaged_batches = damaged_batches.saturating_add(1);
        }
        offset += frame_len;
        rest = after;
    }
    let trimmed_bytes = rest.len();
    if damaged_batches == 0 && trimmed_bytes == 0 {
        return Ok(data.len() as u64);
    }
    let final_len = if damaged_batches == 0 {
        let whole = data.len().saturating_sub(trimmed_bytes) as u64;
        let file = OpenOptions::new().write(true).open(path)?;
        file.set_len(whole)?;
        file.sync_data()?;
        whole
    } else if valid_ranges.is_empty() {
        let file = OpenOptions::new().write(true).open(path)?;
        file.set_len(0)?;
        file.sync_data()?;
        0
    } else {
        let total_valid: usize = valid_ranges.iter().map(|(s, e)| e - s).sum();
        let mut rebuilt = Vec::with_capacity(total_valid);
        for (start, end) in valid_ranges {
            rebuilt.extend_from_slice(&data[start..end]);
        }
        let mut tmp_name = path.as_os_str().to_os_string();
        tmp_name.push(TEMP_SUFFIX);
        let tmp_path = PathBuf::from(tmp_name);
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp_path)?;
        file.write_all(&rebuilt)?;
        file.sync_data()?;
        drop(file);
        fs::rename(&tmp_path, path)?;
        rebuilt.len() as u64
    };
    tracing::error!(
        segment = %path.display(),
        damaged_batches,
        trimmed_bytes,
        "repaired write-ahead log segment on startup: skipped damaged batches and trimmed incomplete tail"
    );
    Ok(final_len)
}

/// The records of a segment. One the disk has changed since is left out, and the log says so.
pub(crate) fn read_segment_records(path: &Path) -> Result<Vec<WalRecord>, ClickHouseError> {
    let data = fs::read(path)?;
    let mut rest = data.as_slice();
    let mut records = Vec::new();
    let mut changed = 0usize;
    while let Some((body, after)) = next_frame(rest) {
        rest = after;
        let Some(body) = body else {
            changed = changed.saturating_add(1);
            continue;
        };
        let Some((table, payload, packed)) = parts_of(body) else {
            changed = changed.saturating_add(1);
            continue;
        };
        let payload = if packed {
            match unpack(payload) {
                Ok(unpacked) => unpacked,
                Err(_) => {
                    changed = changed.saturating_add(1);
                    continue;
                }
            }
        } else {
            payload.to_vec()
        };
        records.push(WalRecord {
            table: table.to_string(),
            payload,
        });
    }
    if changed > 0 {
        tracing::error!(
            segment = %path.display(),
            batches = changed,
            "the disk changed batches of telemetry in the write-ahead log: they are left out"
        );
    }
    Ok(records)
}

pub(crate) fn segment_path(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("wal-{id:08}{SEGMENT_SUFFIX}"))
}

pub(crate) fn temp_segment_path(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("wal-{id:08}{SEGMENT_SUFFIX}{TEMP_SUFFIX}"))
}

/// The number of a segment's file, when its name ends in `suffix`.
fn segment_number(name: &str, suffix: &str) -> Option<u64> {
    let number = name.strip_prefix("wal-")?.strip_suffix(suffix)?;
    number.parse().ok()
}

fn segments_named(dir: &Path, suffix: &str) -> Result<Vec<(u64, PathBuf)>, ClickHouseError> {
    let mut segments = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if let Some(id) = name.to_str().and_then(|name| segment_number(name, suffix)) {
            segments.push((id, entry.path()));
        }
    }
    segments.sort_by_key(|(id, _)| *id);
    Ok(segments)
}

/// The segments of `dir`, in the order they were written.
pub(crate) fn list_segment_files(dir: &Path) -> Result<Vec<(u64, PathBuf)>, ClickHouseError> {
    segments_named(dir, SEGMENT_SUFFIX)
}

/// Names the segments an earlier version left in `dir` as this one does. They come last: an
/// earlier version finds none of this one's, and begins at 1 again.
pub(crate) fn rename_earlier_segments(dir: &Path) -> Result<(), ClickHouseError> {
    let earlier = segments_named(dir, EARLIER_SEGMENT_SUFFIX)?;
    if earlier.is_empty() {
        return Ok(());
    }
    let mut next = list_segment_files(dir)?
        .last()
        .map_or(1, |(id, _)| id.saturating_add(1));
    for (_, path) in earlier {
        fs::rename(&path, segment_path(dir, next))?;
        next = next.saturating_add(1);
    }
    Ok(())
}

/// Deletes the segments that were being written anew as a process stopped.
pub(crate) fn cleanup_temp_segments(dir: &Path) -> Result<(), ClickHouseError> {
    for suffix in [SEGMENT_SUFFIX, EARLIER_SEGMENT_SUFFIX] {
        for (_, path) in segments_named(dir, &format!("{suffix}{TEMP_SUFFIX}"))? {
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wal::{LocalDiskWal, WalConfig};
    use serde_json::{json, Value};
    use sha2::{Digest, Sha256};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn record(table: &str, rows: impl Into<Vec<u8>>) -> WalRecord {
        WalRecord {
            table: table.into(),
            payload: rows.into(),
        }
    }

    fn numbered(n: u64) -> WalRecord {
        record("LogItemV3", format!("{{\"n\":{n}}}\n"))
    }

    /// Bytes nobody can make fewer of.
    fn noise(len: usize) -> Vec<u8> {
        let blocks = (0u64..).flat_map(|n| Sha256::digest(n.to_le_bytes()).to_vec());
        blocks.take(len).collect()
    }

    /// `count` rows as the server stores a signal's. They have the same columns and the same
    /// resource, and ids, times and numbers of their own.
    fn rows(table: &str, count: u64) -> Result<Vec<u8>, serde_json::Error> {
        let mut rows = Vec::new();
        for n in 0..count {
            let ids = hex::encode(Sha256::digest(n.to_le_bytes()));
            let mut row = json!({
                "_id": &ids[..32],
                "createdAt": "2026-12-25 10:00:00",
                "projectId": "0b9f3c1e-7d52-4a86-9e47-2f6a1c8d5b30",
                "primaryEntityId": "4f1d7a90-28c3-4be5-8d16-93e0b7c52a64",
                "primaryEntityType": "OpenTelemetry",
                "timeUnixNano": 1_798_192_800_000_000_000_u64 + n * 7_654_321,
                "attributes": {
                    "resource.service.name": "checkout",
                    "resource.k8s.namespace.name": "shop",
                    "resource.k8s.pod.name": "checkout-7d9c5b8f6-x2k4q",
                    "resource.k8s.node.name": "node-4.example.com",
                    "resource.telemetry.sdk.language": "java",
                    "thread.id": (n % 200).to_string(),
                },
                "entityKeys": ["5d1c0fe2a7b94836", "c3e8712f60ad4b95"],
                "traceId": &ids[32..],
                "retentionDate": "2027-01-09 10:00:00",
            });
            let own = match table {
                "LogItemV3" => json!({
                    "severityText": "Information",
                    "severityNumber": 9,
                    "body": format!("order {} stored in {} ms", &ids[8..20], n * 37 % 911),
                }),
                "MetricItemV3" => json!({
                    "name": "http.server.request.duration",
                    "metricPointType": "Histogram",
                    "count": n * 91,
                    "bucketCounts": [n % 13, n * 7 % 101, n * 31 % 977, n % 5, 0, 0],
                }),
                _ => json!({
                    "name": "GET /api/orders/{id}",
                    "kind": "SPAN_KIND_SERVER",
                    "spanId": &ids[..16],
                    "durationUnixNano": n * 48_271 % 900_007,
                }),
            };
            if let (Some(row), Value::Object(own)) = (row.as_object_mut(), own) {
                row.extend(own);
            }
            serde_json::to_writer(&mut rows, &row)?;
            rows.push(b'\n');
        }
        Ok(rows)
    }

    fn held(log: &LocalDiskWal) -> Result<Vec<WalRecord>, ClickHouseError> {
        let records = log.read_all_sync()?;
        Ok(records.into_iter().map(|(_, record)| record).collect())
    }

    /// A frame as earlier versions wrote it.
    fn earlier_frame(record: &WalRecord) -> Result<Vec<u8>, std::num::TryFromIntError> {
        let mut body = u16::try_from(record.table.len())?.to_le_bytes().to_vec();
        body.extend_from_slice(record.table.as_bytes());
        body.extend_from_slice(&record.payload);
        let mut frame = u32::try_from(body.len())?.to_le_bytes().to_vec();
        frame.extend_from_slice(&crc32fast::hash(&body).to_le_bytes());
        frame.extend_from_slice(&body);
        Ok(frame)
    }

    #[test]
    fn rows_take_less_than_a_fifth_of_their_bytes_on_the_disk_and_are_read_as_they_were(
    ) -> TestResult {
        let dir = tempfile::tempdir()?;
        let mut config = WalConfig::new(dir.path());
        config.max_total_bytes = 512 * 1024;
        let log = LocalDiskWal::open(config.clone())?;
        let mut batches = Vec::new();
        for table in ["LogItemV3", "MetricItemV3", "SpanItemV3"] {
            let batch = record(table, rows(table, 500)?);
            let before = log.total_bytes();
            log.append_sync(&batch)?;
            let (rows, written) = (batch.payload.len() as u64, log.total_bytes() - before);
            assert!(written * 5 < rows, "{table}: {written} bytes for {rows}");
            batches.push(batch);
        }
        // The log's limit is of what it takes on the disk.
        let rows: usize = batches.iter().map(|batch| batch.payload.len()).sum();
        assert!(rows as u64 > config.max_total_bytes);
        assert!(held(&log)? == batches);

        let written = log.total_bytes();
        drop(log);
        let log = LocalDiskWal::open(config)?;
        assert!(held(&log)? == batches);
        assert_eq!(log.total_bytes(), written);
        Ok(())
    }

    #[test]
    fn rows_that_get_no_smaller_are_written_as_they_are() -> TestResult {
        for rows in [b"{\"n\":1}\n".to_vec(), noise(5_000)] {
            let frame = encode_frame(&record("LogItemV3", rows.clone()))?;
            assert_eq!(frame.bytes.len(), 10 + "LogItemV3".len() + rows.len());
            assert_eq!(frame.bytes.len() as u64, frame.unpacked_bytes);
            assert!(frame.bytes.ends_with(&rows));
        }
        Ok(())
    }

    /// The flusher reads a segment as a whole.
    #[test]
    fn a_segment_is_full_by_what_its_rows_take_in_memory() -> TestResult {
        let dir = tempfile::tempdir()?;
        let mut config = WalConfig::new(dir.path());
        config.max_segment_bytes = 64 * 1024;
        let log = LocalDiskWal::open(config)?;
        let batch = record("SpanItemV3", rows("SpanItemV3", 100)?);
        assert!(batch.payload.len() > 40 * 1024);
        for segment in 1..=3 {
            assert_eq!(log.append_sync(&batch)?, segment);
        }
        assert!(log.total_bytes() < 64 * 1024);
        Ok(())
    }

    #[test]
    fn what_an_earlier_version_left_is_read_after_what_is_there() -> TestResult {
        let dir = tempfile::tempdir()?;
        let large = record("SpanItemV3", rows("SpanItemV3", 100)?);
        let mut last = earlier_frame(&numbered(2))?;
        let torn = earlier_frame(&numbered(3))?;
        last.extend_from_slice(&torn[..torn.len() - 1]);
        fs::write(dir.path().join("wal-00000003.seg"), earlier_frame(&large)?)?;
        fs::write(dir.path().join("wal-00000004.seg"), last)?;
        fs::write(dir.path().join("wal-00000004.seg.tmp"), b"not finished")?;

        let log = LocalDiskWal::open(WalConfig::new(dir.path()))?;
        log.append_sync(&numbered(4))?;
        assert!(held(&log)? == [large.clone(), numbered(2), numbered(4)]);
        drop(log);

        // Somebody went back to that version, which finds nothing and begins at 1, and on again.
        let first = dir.path().join("wal-00000001.seg");
        fs::write(&first, earlier_frame(&numbered(5))?)?;
        let log = LocalDiskWal::open(WalConfig::new(dir.path()))?;
        assert!(held(&log)? == [large, numbered(2), numbered(4), numbered(5)]);
        assert!(!first.exists() && !dir.path().join("wal-00000004.seg.tmp").exists());
        Ok(())
    }

    /// It would cut a segment it cannot read off at the first batch, and delete it.
    #[test]
    fn an_earlier_version_takes_no_segment_for_one_of_its_own() {
        let dir = Path::new("wal");
        for path in [segment_path(dir, 7), temp_segment_path(dir, 7)] {
            let name = path.file_name().and_then(|name| name.to_str());
            assert!(name.is_some_and(|name| {
                name.starts_with("wal-00000007.")
                    && segment_number(name, ".seg").is_none()
                    && segment_number(name, ".seg.tmp").is_none()
            }));
        }
    }

    #[test]
    fn a_batch_the_disk_changed_is_left_out_and_the_others_are_read() -> TestResult {
        let dir = tempfile::tempdir()?;
        let path = segment_path(dir.path(), 1);
        let changed = record("SpanItemV3", rows("SpanItemV3", 100)?);
        let mut bytes = encode_frame(&numbered(1))?.bytes;
        bytes.extend(encode_frame(&changed)?.bytes);
        if let Some(last) = bytes.last_mut() {
            *last ^= 1;
        }
        bytes.extend(encode_frame(&numbered(3))?.bytes);
        fs::write(&path, bytes)?;
        assert!(read_segment_records(&path)? == [numbered(1), numbered(3)]);
        Ok(())
    }

    /// `#21750`: startup repair steps over a CRC-damaged batch in the middle of a segment
    /// instead of truncating every undamaged batch behind it, while still trimming an
    /// incomplete trailing frame.
    #[test]
    fn local_disk_wal_open_preserves_undamaged_batches_after_a_corrupted_frame_in_the_middle(
    ) -> TestResult {
        let dir = tempfile::tempdir()?;
        let path = segment_path(dir.path(), 1);
        let changed = record("SpanItemV3", rows("SpanItemV3", 100)?);
        let f1 = encode_frame(&numbered(1))?.bytes;
        let f3 = encode_frame(&numbered(3))?.bytes;
        let f4 = encode_frame(&numbered(4))?.bytes;
        let valid_len = (f1.len() + f3.len() + f4.len()) as u64;
        let mut bytes = f1;
        bytes.extend(encode_frame(&changed)?.bytes);
        if let Some(last) = bytes.last_mut() {
            *last ^= 0x80;
        }
        bytes.extend(f3);
        bytes.extend(f4);
        // Append an incomplete trailing frame that startup repair must trim.
        let torn = encode_frame(&numbered(5))?.bytes;
        bytes.extend_from_slice(&torn[..torn.len() / 2]);
        fs::write(&path, bytes)?;

        let log = LocalDiskWal::open(WalConfig::new(dir.path()))?;
        assert_eq!(fs::metadata(&path)?.len(), valid_len);
        assert!(held(&log)? == [numbered(1), numbered(3), numbered(4)]);
        Ok(())
    }
}
