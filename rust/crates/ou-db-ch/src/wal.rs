//! Bounded CRC32-framed fsync local-disk WAL ring buffer (`IngestBuffer`,
//! `LocalDiskWal`, ADR-002).

use crate::ClickHouseError;
use async_trait::async_trait;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// A single telemetry batch record persisted in an `IngestBuffer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalRecord {
    /// Target ClickHouse table name (e.g. `LogItemV3`, `MetricItemV3`, `SpanItemV3`).
    pub table: String,
    /// Serialized RowBinary or JSONEachRow payload bytes.
    pub payload: Vec<u8>,
}

/// Pluggable telemetry ingest buffering trait (default: `LocalDiskWal`,
/// optional future Cloud adapters: NATS JetStream / Kafka per ADR-002).
#[async_trait]
pub trait IngestBuffer: Send + Sync {
    /// Appends a batch record durably (or returns `ClickHouseError::Backpressure`).
    async fn append(&self, record: &WalRecord) -> Result<(), ClickHouseError>;
    /// Reads all currently pending committed records in FIFO order.
    async fn read_pending(&self) -> Result<Vec<WalRecord>, ClickHouseError>;
    /// Returns current buffered disk/queue usage in bytes.
    fn buffered_bytes(&self) -> u64;
}

/// Configuration for `LocalDiskWal`.
#[derive(Debug, Clone)]
pub struct WalConfig {
    /// Directory storing WAL segment files (`wal-00000001.seg`, ...).
    pub dir: PathBuf,
    /// Maximum total bytes across all segments before backpressure (`429`/`503`).
    pub max_total_bytes: u64,
    /// Segment rotation threshold in bytes.
    pub max_segment_bytes: u64,
    /// Whether to `sync_data()` after every append for crash safety.
    pub fsync_on_write: bool,
    /// HTTP status code surfaced on backpressure (`429` or `503`).
    pub backpressure_status: u16,
}

impl WalConfig {
    /// Creates a `WalConfig` with safe bounded defaults (64 MiB total, 8 MiB segments, fsync on).
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            max_total_bytes: 64 * 1024 * 1024,
            max_segment_bytes: 8 * 1024 * 1024,
            fsync_on_write: true,
            backpressure_status: 503,
        }
    }
}

struct WalState {
    active_segment_id: u64,
    active_segment_bytes: u64,
    total_bytes: u64,
}

/// Crash-safe, CRC32-framed, bounded local-disk WAL ring buffer.
///
/// Frame wire format (little-endian):
/// `[frame_len: u32][crc32: u32][table_len: u16][table_utf8][payload_bytes]`
/// where `crc32` covers `[table_len..end]` and `frame_len == 2 + table_len + payload_len`.
pub struct LocalDiskWal {
    config: WalConfig,
    state: Mutex<WalState>,
}

impl std::fmt::Debug for LocalDiskWal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = self.state.lock();
        f.debug_struct("LocalDiskWal")
            .field("dir", &self.config.dir)
            .field("total_bytes", &s.total_bytes)
            .field("active_segment_id", &s.active_segment_id)
            .finish()
    }
}

fn protocol_err<E: std::fmt::Display>(err: E) -> ClickHouseError {
    ClickHouseError::Protocol(err.to_string())
}

impl LocalDiskWal {
    /// Opens or creates a `LocalDiskWal` directory, recovering and truncating any
    /// partial torn frames from a previous crash.
    pub fn open(config: WalConfig) -> Result<Self, ClickHouseError> {
        fs::create_dir_all(&config.dir)?;
        let segments = list_segment_files(&config.dir)?;
        let mut total_bytes = 0u64;
        let mut last_id = 1u64;
        let mut last_size = 0u64;

        for (id, path) in &segments {
            let valid_len = repair_segment_file(path)?;
            total_bytes = total_bytes.saturating_add(valid_len);
            last_id = *id;
            last_size = valid_len;
        }

        Ok(Self {
            config,
            state: Mutex::new(WalState {
                active_segment_id: last_id,
                active_segment_bytes: last_size,
                total_bytes,
            }),
        })
    }

    /// Synchronously appends a CRC32-framed record with optional `fsync`.
    pub fn append_sync(&self, record: &WalRecord) -> Result<u64, ClickHouseError> {
        let table_bytes = record.table.as_bytes();
        let table_len = u16::try_from(table_bytes.len()).map_err(protocol_err)?;
        let body_len = 2usize
            .saturating_add(table_bytes.len())
            .saturating_add(record.payload.len());
        let frame_len = u32::try_from(body_len).map_err(protocol_err)?;
        let total_frame_bytes = 8u64 + u64::from(frame_len);

        let mut hasher = crc32fast::Hasher::new();
        hasher.update(&table_len.to_le_bytes());
        hasher.update(table_bytes);
        hasher.update(&record.payload);
        let crc = hasher.finalize();

        let mut guard = self.state.lock();
        if guard.total_bytes.saturating_add(total_frame_bytes) > self.config.max_total_bytes {
            return Err(ClickHouseError::Backpressure {
                status_code: self.config.backpressure_status,
                used_bytes: guard.total_bytes,
                incoming_bytes: total_frame_bytes,
                max_bytes: self.config.max_total_bytes,
            });
        }

        if guard.active_segment_bytes > 0
            && guard.active_segment_bytes.saturating_add(total_frame_bytes)
                > self.config.max_segment_bytes
        {
            guard.active_segment_id += 1;
            guard.active_segment_bytes = 0;
        }

        let seg_path = segment_path(&self.config.dir, guard.active_segment_id);
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&seg_path)?;
        file.write_all(&frame_len.to_le_bytes())?;
        file.write_all(&crc.to_le_bytes())?;
        file.write_all(&table_len.to_le_bytes())?;
        file.write_all(table_bytes)?;
        file.write_all(&record.payload)?;
        if self.config.fsync_on_write {
            file.sync_data()?;
        }

        guard.active_segment_bytes = guard.active_segment_bytes.saturating_add(total_frame_bytes);
        guard.total_bytes = guard.total_bytes.saturating_add(total_frame_bytes);
        Ok(guard.active_segment_id)
    }

    /// Reads all valid records across all WAL segments in chronological order.
    pub fn read_all_sync(&self) -> Result<Vec<(u64, WalRecord)>, ClickHouseError> {
        let _guard = self.state.lock();
        let segments = list_segment_files(&self.config.dir)?;
        let mut records = Vec::new();
        for (seg_id, path) in segments {
            for rec in read_segment_records(&path)? {
                records.push((seg_id, rec));
            }
        }
        Ok(records)
    }

    /// Deletes all committed segments up to and including `max_segment_id` after successful flush.
    pub fn compact_through(&self, max_segment_id: u64) -> Result<usize, ClickHouseError> {
        let mut guard = self.state.lock();
        let segments = list_segment_files(&self.config.dir)?;
        let mut removed = 0usize;
        for (seg_id, path) in segments {
            if seg_id <= max_segment_id {
                let len = fs::metadata(&path).map_or(0, |m| m.len());
                fs::remove_file(&path)?;
                guard.total_bytes = guard.total_bytes.saturating_sub(len);
                if seg_id == guard.active_segment_id {
                    guard.active_segment_id += 1;
                    guard.active_segment_bytes = 0;
                }
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Current buffered bytes across all WAL segments.
    pub fn total_bytes(&self) -> u64 {
        self.state.lock().total_bytes
    }
}

#[async_trait]
impl IngestBuffer for LocalDiskWal {
    async fn append(&self, record: &WalRecord) -> Result<(), ClickHouseError> {
        self.append_sync(record).map(|_| ())
    }

    async fn read_pending(&self) -> Result<Vec<WalRecord>, ClickHouseError> {
        Ok(self
            .read_all_sync()?
            .into_iter()
            .map(|(_, rec)| rec)
            .collect())
    }

    fn buffered_bytes(&self) -> u64 {
        self.total_bytes()
    }
}

pub(crate) fn segment_path(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("wal-{id:08}.seg"))
}

pub(crate) fn list_segment_files(dir: &Path) -> Result<Vec<(u64, PathBuf)>, ClickHouseError> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if let Some(num_str) = name_str
            .strip_prefix("wal-")
            .and_then(|s| s.strip_suffix(".seg"))
        {
            if let Ok(id) = num_str.parse::<u64>() {
                out.push((id, entry.path()));
            }
        }
    }
    out.sort_by_key(|(id, _)| *id);
    Ok(out)
}

pub(crate) fn repair_segment_file(path: &Path) -> Result<u64, ClickHouseError> {
    let mut data = Vec::new();
    File::open(path)?.read_to_end(&mut data)?;
    let mut offset = 0usize;
    while offset + 8 <= data.len() {
        let frame_len = u32::from_le_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ]) as usize;
        let expected_crc = u32::from_le_bytes([
            data[offset + 4],
            data[offset + 5],
            data[offset + 6],
            data[offset + 7],
        ]);
        let frame_end = offset.saturating_add(8).saturating_add(frame_len);
        if frame_len < 2 || frame_end > data.len() {
            break;
        }
        let body = &data[offset + 8..frame_end];
        let mut hasher = crc32fast::Hasher::new();
        hasher.update(body);
        if hasher.finalize() != expected_crc {
            break;
        }
        let table_len = u16::from_le_bytes([body[0], body[1]]) as usize;
        if 2 + table_len > body.len() || std::str::from_utf8(&body[2..2 + table_len]).is_err() {
            break;
        }
        offset = frame_end;
    }
    if offset < data.len() {
        let file = OpenOptions::new().write(true).open(path)?;
        file.set_len(offset as u64)?;
        file.sync_data()?;
    }
    Ok(offset as u64)
}

pub(crate) fn read_segment_records(path: &Path) -> Result<Vec<WalRecord>, ClickHouseError> {
    let mut data = Vec::new();
    File::open(path)?.read_to_end(&mut data)?;
    let mut records = Vec::new();
    let mut offset = 0usize;
    while offset + 8 <= data.len() {
        let frame_len = u32::from_le_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ]) as usize;
        let frame_end = offset + 8 + frame_len;
        if frame_len < 2 || frame_end > data.len() {
            break;
        }
        let body = &data[offset + 8..frame_end];
        let table_len = u16::from_le_bytes([body[0], body[1]]) as usize;
        let table = std::str::from_utf8(&body[2..2 + table_len])
            .map_err(protocol_err)?
            .to_string();
        let payload = body[2 + table_len..].to_vec();
        records.push(WalRecord { table, payload });
        offset = frame_end;
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn local_disk_wal_durability_rotation_backpressure_and_crash_recovery(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let cfg = WalConfig {
            dir: dir.path().join("wal"),
            max_total_bytes: 200,
            max_segment_bytes: 90,
            fsync_on_write: true,
            backpressure_status: 429,
        };
        let wal = LocalDiskWal::open(cfg.clone())?;
        let _ = format!("{wal:?}");

        let rec1 = WalRecord {
            table: "LogItemV3".to_string(),
            payload: b"{\"body\":\"first\"}\n".to_vec(),
        };
        let rec2 = WalRecord {
            table: "MetricItemV3".to_string(),
            payload: b"{\"value\":42.5}\n".to_vec(),
        };

        wal.append(&rec1).await?;
        let seg1 = wal.append_sync(&rec1)?;
        let seg2 = wal.append_sync(&rec2)?;
        assert!(
            seg2 > seg1,
            "should rotate segment once max_segment_bytes exceeded"
        );
        assert!(wal.buffered_bytes() > 0);

        // Exceeding max_total_bytes triggers Backpressure (429)
        let huge = WalRecord {
            table: "LogItemV3".to_string(),
            payload: vec![b'x'; 250],
        };
        assert!(matches!(
            wal.append(&huge).await,
            Err(ClickHouseError::Backpressure {
                status_code: 429,
                ..
            })
        ));

        // Oversized table name (> u16::MAX) is rejected
        assert!(wal
            .append(&WalRecord {
                table: "t".repeat(70_000),
                payload: vec![],
            })
            .await
            .is_err());

        // Simulate torn crash bytes appended to last segment + unrelated non-wal file
        std::fs::write(cfg.dir.join("notes.tmp"), b"ignored")?;
        let mut broken_seg = OpenOptions::new()
            .append(true)
            .open(segment_path(&cfg.dir, seg2))?;
        broken_seg.write_all(&[99, 0, 0, 0, 1, 2, 3, 4, 5])?;
        broken_seg.sync_data()?;

        // Re-opening recovers all 3 committed frames and truncates the torn tail
        let recovered = LocalDiskWal::open(cfg)?;
        let pending = recovered.read_pending().await?;
        assert_eq!(pending.len(), 3);
        assert_eq!(pending[0], rec1);
        assert_eq!(pending[2], rec2);

        // Compaction frees disk space cleanly
        let removed = recovered.compact_through(seg2)?;
        assert!(removed >= 2);
        assert_eq!(recovered.total_bytes(), 0);
        assert!(recovered.read_pending().await?.is_empty());

        // Non-.seg files are ignored, and corrupt CRC / bad UTF-8 table frames are repaired cleanly
        fs::write(dir.path().join("wal").join("notes.txt"), b"ignore me")?;
        let bad_crc_seg = dir.path().join("wal").join("wal-00000010.seg");
        let mut raw = Vec::new();
        let body = b"\x00\x01x";
        raw.extend_from_slice(&(body.len() as u32).to_le_bytes());
        raw.extend_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        raw.extend_from_slice(body);
        fs::write(&bad_crc_seg, &raw)?;
        assert_eq!(repair_segment_file(&bad_crc_seg)?, 0);

        let bad_utf8_seg = dir.path().join("wal").join("wal-00000011.seg");
        let bad_body = [2u8, 0u8, 0xFF, 0xFE];
        let mut h = crc32fast::Hasher::new();
        h.update(&bad_body);
        let mut raw2 = Vec::new();
        raw2.extend_from_slice(&(bad_body.len() as u32).to_le_bytes());
        raw2.extend_from_slice(&h.finalize().to_le_bytes());
        raw2.extend_from_slice(&bad_body);
        fs::write(&bad_utf8_seg, &raw2)?;
        assert!(read_segment_records(&bad_utf8_seg).is_err());
        assert_eq!(repair_segment_file(&bad_utf8_seg)?, 0);

        // Non-numeric wal-*.seg and non-UTF8 filename are ignored by list_segment_files
        fs::write(dir.path().join("wal").join("wal-notanumber.seg"), b"x")?;
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let non_utf8 = std::ffi::OsStr::from_bytes(b"wal-\xff.seg");
            fs::write(dir.path().join("wal").join(non_utf8), b"x")?;
        }
        assert!(!list_segment_files(&dir.path().join("wal"))?.is_empty());

        // Partial compact_through leaves segments above max_segment_id intact
        let part_dir = tempdir()?;
        let mut part_cfg = WalConfig::new(part_dir.path().join("wal"));
        part_cfg.max_segment_bytes = 25;
        part_cfg.fsync_on_write = false;
        let part_wal = LocalDiskWal::open(part_cfg)?;
        let s1 = part_wal.append_sync(&WalRecord {
            table: "T".into(),
            payload: b"12345678901234567890".to_vec(),
        })?;
        let s2 = part_wal.append_sync(&WalRecord {
            table: "T".into(),
            payload: b"12345678901234567890".to_vec(),
        })?;
        assert!(s2 > s1);
        assert_eq!(part_wal.compact_through(s1)?, 1);

        // Truncated segment stops cleanly in read_segment_records
        let trunc_seg = dir.path().join("wal").join("wal-00000012.seg");
        fs::write(&trunc_seg, [100u8, 0, 0, 0, 0, 0, 0, 0, 1, 2])?;
        assert!(read_segment_records(&trunc_seg)?.is_empty());

        Ok(())
    }
}
