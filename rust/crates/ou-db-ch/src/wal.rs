//! Bounded CRC32-framed fsync local-disk WAL ring buffer (`IngestBuffer`,
//! `LocalDiskWal`, ADR-002).

use crate::wal_claim::{claim_wal_dir, log_name, name_log, WalDirClaim};
use crate::wal_line::{self, Line, WaitingAppend, WaitingRows, Written};
use crate::wal_segment::{
    cleanup_temp_segments, encode_frame, encode_frames, list_segment_files, read_segment_records,
    rename_earlier_segments, repair_segment_file, segment_path, temp_segment_path, Frame,
};
use crate::ClickHouseError;
use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use ou_config::EnvSource;
use ou_runtime::turns::out_of_the_way;
use parking_lot::{Mutex, MutexGuard};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

/// Default maximum total bytes buffered across all WAL segments (512 MiB).
pub const DEFAULT_WAL_MAX_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
/// Default segment rotation threshold in bytes (32 MiB, matching `TELEMETRY_FANIN_MAX_BATCH_BYTES`).
pub const DEFAULT_WAL_MAX_SEGMENT_BYTES: u64 = 32 * 1024 * 1024;
/// Default maximum size of the dead-letter log before rotation (32 MiB).
pub const DEFAULT_WAL_MAX_DEAD_LETTER_BYTES: u64 = 32 * 1024 * 1024;

const DEFAULT_WAL_PENDING_BYTES_BASE: u64 = 128 * 1024 * 1024;
const WAL_DISK_TO_PENDING_MULTIPLIER: u64 = 4;
const DEAD_LETTER_FILE_NAME: &str = "dead-letter.jsonl";
const DEAD_LETTER_ROTATED_NAME: &str = "dead-letter.jsonl.1";

/// A single telemetry batch record persisted in an `IngestBuffer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalRecord {
    /// Target ClickHouse table name (e.g. `LogItemV3`, `MetricItemV3`, `SpanItemV3`).
    pub table: String,
    /// Its rows, a line of JSON each (`JSONEachRow`, ADR-007).
    pub payload: Vec<u8>,
}

/// Pluggable telemetry ingest buffering trait (default: `LocalDiskWal`,
/// optional future Cloud adapters: NATS JetStream / Kafka per ADR-002).
#[async_trait]
pub trait IngestBuffer: Send + Sync {
    /// Appends a batch record durably (or returns `ClickHouseError::Backpressure`).
    async fn append(&self, record: &WalRecord) -> Result<(), ClickHouseError>;
    /// [`Self::append`] of what OneUptime worked out itself: nobody sent it, so it is not taken
    /// for the first telemetry of its project.
    async fn append_own(&self, record: &WalRecord) -> Result<(), ClickHouseError> {
        self.append(record).await
    }
    /// [`Self::append`] of rows of a history, which ClickHouse is to write apart from others'
    /// rows: these would wait for it, and fail with it.
    async fn append_history(&self, record: &WalRecord) -> Result<(), ClickHouseError> {
        self.append(record).await
    }
    /// Reads all currently pending committed records in FIFO order.
    async fn read_pending(&self) -> Result<Vec<WalRecord>, ClickHouseError>;
    /// Returns current buffered disk/queue usage in bytes.
    fn buffered_bytes(&self) -> u64;
}

/// Configuration for `LocalDiskWal`.
#[derive(Debug, Clone)]
pub struct WalConfig {
    /// Directory storing WAL segment files (`wal-00000001.segz`, ...).
    pub dir: PathBuf,
    /// Maximum total bytes across all segments before backpressure (`429`/`503`), as they are on
    /// the disk: packed.
    pub max_total_bytes: u64,
    /// Segment rotation threshold in bytes, as they are in memory: a segment is read as a whole.
    pub max_segment_bytes: u64,
    /// Whether to `sync_data()` after every append for crash safety.
    pub fsync_on_write: bool,
    /// HTTP status code surfaced on backpressure (`429` or `503`).
    pub backpressure_status: u16,
    /// Maximum bytes for `dead-letter.jsonl` before rotating to `dead-letter.jsonl.1`.
    pub max_dead_letter_bytes: u64,
    /// Whether `dir` is a root other processes keep their logs in too, such as a volume every
    /// container of the app mounts (#14872): the log is then kept in a directory of it of this
    /// process's own, and takes over those no running process holds
    /// ([`crate::wal_claim::claim_wal_dir`]). `false`: the log is `dir` itself.
    pub shared_root: bool,
}

impl WalConfig {
    /// Creates a `WalConfig` with safe bounded defaults (512 MiB total, 32 MiB segments, fsync on).
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            max_total_bytes: DEFAULT_WAL_MAX_TOTAL_BYTES,
            max_segment_bytes: DEFAULT_WAL_MAX_SEGMENT_BYTES,
            fsync_on_write: true,
            backpressure_status: 503,
            max_dead_letter_bytes: DEFAULT_WAL_MAX_DEAD_LETTER_BYTES,
            shared_root: false,
        }
    }

    /// Reads WAL size limits from `env` using an explicit WAL directory `dir`.
    pub fn from_env_with_dir(dir: impl Into<PathBuf>, env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
        let max_segment_bytes = u64::try_from(env.parse_int(
            "TELEMETRY_FANIN_MAX_BATCH_BYTES",
            i64::try_from(DEFAULT_WAL_MAX_SEGMENT_BYTES).unwrap_or(i64::MAX),
            Some(1),
            None,
            &mut warnings,
        ))
        .unwrap_or(DEFAULT_WAL_MAX_SEGMENT_BYTES);
        let pending_bytes = u64::try_from(env.parse_int(
            "TELEMETRY_FANIN_MAX_PENDING_BYTES",
            i64::try_from(DEFAULT_WAL_PENDING_BYTES_BASE).unwrap_or(i64::MAX),
            Some(1),
            None,
            &mut warnings,
        ))
        .unwrap_or(DEFAULT_WAL_PENDING_BYTES_BASE);
        for warning in &warnings {
            tracing::warn!(key = %warning.key, "{}", warning.message);
        }
        let max_total_bytes = pending_bytes
            .saturating_mul(WAL_DISK_TO_PENDING_MULTIPLIER)
            .max(max_segment_bytes);
        Self {
            dir: dir.into(),
            max_total_bytes,
            max_segment_bytes,
            fsync_on_write: true,
            backpressure_status: 503,
            max_dead_letter_bytes: DEFAULT_WAL_MAX_DEAD_LETTER_BYTES,
            shared_root: false,
        }
    }
}

struct WalState {
    active_segment_id: u64,
    /// The length of the active segment's file.
    active_segment_bytes: u64,
    /// What the active segment takes in memory once it is read.
    active_unpacked_bytes: u64,
    /// When the first of each segment's rows was received, by the segment's number.
    begun: BTreeMap<u64, SystemTime>,
}

/// When the first row of the segment at `path` was received, as its file says: when it was made,
/// or the time it was given since ([`LogFiles::date_back`]).
fn begun_by_its_file(path: &Path) -> std::io::Result<SystemTime> {
    let metadata = fs::metadata(path)?;
    let written = metadata.modified()?;
    Ok(metadata.created().map_or(written, |made| made.min(written)))
}

/// Makes what was written to a file survive a crash.
pub(crate) type SyncFile = dyn Fn(&File) -> std::io::Result<()> + Send + Sync;

/// Crash-safe, CRC32-framed, bounded local-disk WAL ring buffer, its rows compressed.
///
/// Its async functions wait for the disk on a thread for that, so the server uses these; the
/// others wait where they are called.
pub struct LocalDiskWal {
    files: Arc<LogFiles>,
    flush_lock: tokio::sync::Mutex<()>,
    /// The directory of a shared root this log holds while it is open (`shared_root`).
    claim: Option<WalDirClaim>,
}

/// The files of a log. Everything here waits for the disk.
pub(crate) struct LogFiles {
    config: WalConfig,
    sync: Box<SyncFile>,
    /// Held while a file is written, synced or deleted: never locked on a thread of the async
    /// runtime.
    state: Mutex<WalState>,
    /// The number of the active segment, for who must not wait for `state`.
    active_segment: AtomicU64,
    total_bytes: AtomicU64,
    /// The bytes of the rows that wait to be on the disk ([`WaitingRows`]).
    pub(crate) waiting_bytes: AtomicU64,
    dead_letter_lock: Mutex<()>,
    dead_letter_count: AtomicU64,
    /// The appends that wait for the next write.
    pub(crate) line: Mutex<Line>,
}

impl std::fmt::Debug for LocalDiskWal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalDiskWal")
            .field("dir", &self.config().dir)
            .field("total_bytes", &self.total_bytes())
            .field("max_total_bytes", &self.max_total_bytes())
            .field("dead_letter_count", &self.dead_letter_count())
            .finish_non_exhaustive()
    }
}

fn protocol_err<E: std::fmt::Display>(err: E) -> ClickHouseError {
    ClickHouseError::Protocol(err.to_string())
}

impl LocalDiskWal {
    /// Opens or creates a `LocalDiskWal` directory, recovering and truncating any
    /// partial torn frames from a previous crash. With `shared_root`, the directory is this
    /// process's own of `config.dir`, holding what it took over ([`claim_wal_dir`]), and
    /// [`Self::config`] names it.
    pub fn open(config: WalConfig) -> Result<Self, ClickHouseError> {
        Self::open_with_sync(config, Box::new(File::sync_data))
    }

    /// [`Self::open`], where `sync` makes what was written survive a crash.
    pub(crate) fn open_with_sync(
        mut config: WalConfig,
        sync: Box<SyncFile>,
    ) -> Result<Self, ClickHouseError> {
        let claim = if config.shared_root {
            let claim = claim_wal_dir(&config.dir)?;
            config.dir = claim.dir().to_path_buf();
            config.shared_root = false;
            Some(claim)
        } else {
            None
        };
        fs::create_dir_all(&config.dir)?;
        cleanup_temp_segments(&config.dir)?;
        rename_earlier_segments(&config.dir)?;
        let mut total_bytes = 0u64;
        let mut next_id = 1u64;
        let mut begun = BTreeMap::new();
        for (id, path) in list_segment_files(&config.dir)? {
            let since = begun_by_its_file(&path)?;
            let bytes = repair_segment_file(&path)?;
            if bytes > 0 {
                begun.insert(id, since);
            }
            total_bytes = total_bytes.saturating_add(bytes);
            next_id = id.saturating_add(1);
        }

        Ok(Self {
            files: Arc::new(LogFiles {
                config,
                sync,
                state: Mutex::new(WalState {
                    active_segment_id: next_id,
                    active_segment_bytes: 0,
                    active_unpacked_bytes: 0,
                    begun,
                }),
                active_segment: AtomicU64::new(next_id),
                total_bytes: AtomicU64::new(total_bytes),
                waiting_bytes: AtomicU64::new(0),
                dead_letter_lock: Mutex::new(()),
                dead_letter_count: AtomicU64::new(0),
                line: Mutex::new(Line::default()),
            }),
            flush_lock: tokio::sync::Mutex::new(()),
            claim,
        })
    }

    /// Returns the WAL configuration.
    pub fn config(&self) -> &WalConfig {
        &self.files.config
    }

    /// The name that other servers know this log by: the one it has, or `new` from now on.
    pub fn named(&self, new: &str) -> std::io::Result<String> {
        let dir = &self.files.config.dir;
        if let Some(name) = log_name(dir)? {
            return Ok(name);
        }
        name_log(dir, new)?;
        Ok(new.to_string())
    }

    /// What other servers knew the logs by whose segments this one took over as it was opened.
    pub fn taken_over_logs(&self) -> &[String] {
        self.claim
            .as_ref()
            .map_or(&[][..], WalDirClaim::taken_over_logs)
    }

    /// Returns the configured maximum total bytes across all WAL segments.
    pub fn max_total_bytes(&self) -> u64 {
        self.files.config.max_total_bytes
    }

    /// Returns the path of the WAL dead-letter JSONL file.
    pub fn dead_letter_path(&self) -> PathBuf {
        self.files.config.dir.join(DEAD_LETTER_FILE_NAME)
    }

    /// Returns the number of permanently rejected records moved to the dead-letter log
    /// during this process's lifetime.
    pub fn dead_letter_count(&self) -> u64 {
        self.files.dead_letter_count.load(Ordering::Relaxed)
    }

    /// Current buffered bytes across all WAL segments.
    pub fn total_bytes(&self) -> u64 {
        self.files.total_bytes.load(Ordering::Relaxed)
    }

    /// The bytes of the rows that are not on the disk yet: they wait in memory.
    pub fn waiting_bytes(&self) -> u64 {
        self.files.waiting_bytes.load(Ordering::Relaxed)
    }

    /// The number of the segment that rows are appended to now. Those of a segment are written to
    /// ClickHouse together.
    pub fn active_segment(&self) -> u64 {
        self.files.active_segment.load(Ordering::Relaxed)
    }

    /// Serializes concurrent flushes on this WAL without blocking appends.
    pub(crate) async fn lock_flush(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.flush_lock.lock().await
    }

    /// Does `work` on a thread that may wait for the disk.
    async fn on_disk<T: Send + 'static>(
        &self,
        work: impl FnOnce(&LogFiles) -> Result<T, ClickHouseError> + Send + 'static,
    ) -> Result<T, ClickHouseError> {
        let files = Arc::clone(&self.files);
        tokio::task::spawn_blocking(move || work(&files))
            .await
            .map_err(std::io::Error::other)?
    }

    /// Appends `records` under a single capacity check: either every record fits and is
    /// persisted to disk, or zero records are written and `Backpressure` / `Io` is returned.
    /// Appends that wait at the same time share one sync. The bytes they take on the disk.
    pub async fn append_batch(&self, records: &[WalRecord]) -> Result<u64, ClickHouseError> {
        if records.is_empty() {
            return Ok(0);
        }
        let rows = WaitingRows::count(&self.files, records);
        let bytes = usize::try_from(rows.bytes()).unwrap_or(usize::MAX);
        let frames = out_of_the_way(bytes, || encode_frames(records)).await?;
        let written = frames.iter().map(|frame| frame.bytes.len() as u64).sum();
        wal_line::append(&self.files, frames, rows).await?;
        Ok(written)
    }

    /// Atomically seals any non-empty active segment under the WAL lock, and names all sealed
    /// segments (`seg_id < active_segment_id`) in chronological order, for
    /// [`Self::read_sealed_segment`] to read them one at a time: a log can be larger than the
    /// memory there is.
    ///
    /// Records concurrently appended after rotation land in `active_segment_id` or
    /// higher and are never included in this snapshot or deleted when these sealed
    /// segments are compacted.
    pub async fn sealed_segments(&self) -> Result<Vec<u64>, ClickHouseError> {
        self.on_disk(LogFiles::sealed_segments).await
    }

    /// The records of a segment [`Self::sealed_segments`] named.
    pub async fn read_sealed_segment(
        &self,
        segment_id: u64,
    ) -> Result<Vec<WalRecord>, ClickHouseError> {
        self.on_disk(move |files| {
            read_segment_records(&segment_path(&files.config.dir, segment_id))
        })
        .await
    }

    /// When segment `segment_id` was begun: about when the first of its records was received.
    /// `None` when it is gone.
    pub async fn segment_begun_at(&self, segment_id: u64) -> Option<SystemTime> {
        let begun =
            self.on_disk(move |files| Ok(files.state.lock().begun.get(&segment_id).copied()));
        begun.await.ok().flatten()
    }

    /// About when the oldest record the log holds was received; `None` when it holds none.
    pub async fn holds_since(&self) -> Result<Option<SystemTime>, ClickHouseError> {
        self.on_disk(|files| Ok(files.state.lock().begun.values().min().copied()))
            .await
    }

    /// Notes that what was appended last was received at `since`, by another server.
    pub async fn received_since(&self, since: SystemTime) -> Result<(), ClickHouseError> {
        self.on_disk(move |files| {
            files.received_since(since);
            Ok(())
        })
        .await
    }

    /// Deletes a single sealed segment (`segment_id < active_segment_id`) after
    /// all of its records have been flushed or dead-lettered.
    ///
    /// Refuses to delete the active segment or any newer segment.
    pub async fn compact_sealed_segment(&self, segment_id: u64) -> Result<bool, ClickHouseError> {
        self.on_disk(move |files| files.compact_sealed_segment(segment_id))
            .await
    }

    /// Atomically rewrites a sealed segment (`segment_id < active_segment_id`) to
    /// hold only `remaining` unsent records, preserving FIFO order and preventing
    /// already-delivered records in the same segment from being re-sent on retry.
    pub async fn rewrite_sealed_segment(
        &self,
        segment_id: u64,
        remaining: Vec<WalRecord>,
    ) -> Result<(), ClickHouseError> {
        self.on_disk(move |files| files.rewrite_sealed_segment(segment_id, &remaining))
            .await
    }

    /// Appends a permanently rejected record (e.g. ClickHouse 4xx schema/parse error)
    /// to a bounded `dead-letter.jsonl` file inside the WAL directory so it can be
    /// inspected by operators without blocking subsequent WAL segments.
    pub async fn dead_letter(
        &self,
        record: WalRecord,
        reason: String,
    ) -> Result<(), ClickHouseError> {
        self.on_disk(move |files| files.dead_letter(&record, &reason))
            .await
    }

    /// Rotates any non-empty active segment into an immutable sealed segment.
    ///
    /// Returns the new `active_segment_id`: every segment with `seg_id < returned_id`
    /// is sealed and will never receive further appends.
    #[cfg(any(test, feature = "testing"))]
    pub fn seal_active_segment(&self) -> u64 {
        self.files.seal(&mut self.files.state.lock())
    }

    /// Synchronously appends a CRC32-framed record with optional `fsync`.
    pub fn append_sync(&self, record: &WalRecord) -> Result<u64, ClickHouseError> {
        let frame = encode_frame(record)?;
        let files = &self.files;
        let mut state = files.state.lock();
        files.check_room(0, frame.bytes.len() as u64)?;
        files.write_frames(&mut state, vec![frame])?;
        Ok(state.active_segment_id)
    }

    /// Reads all valid records across all WAL segments in chronological order.
    pub fn read_all_sync(&self) -> Result<Vec<(u64, WalRecord)>, ClickHouseError> {
        self.files.read_all()
    }

    /// Deletes all committed segments up to and including `max_segment_id` after successful flush.
    pub fn compact_through(&self, max_segment_id: u64) -> Result<usize, ClickHouseError> {
        self.files.compact_through(max_segment_id)
    }
}

impl LogFiles {
    /// The size at which a segment is full.
    pub(crate) fn max_segment_bytes(&self) -> u64 {
        self.config.max_segment_bytes
    }

    /// `Backpressure` when `bytes` do not fit in the log with the `planned` ones.
    fn check_room(&self, planned: u64, bytes: u64) -> Result<(), ClickHouseError> {
        let used_bytes = self
            .total_bytes
            .load(Ordering::Relaxed)
            .saturating_add(planned);
        if used_bytes.saturating_add(bytes) > self.config.max_total_bytes {
            return Err(ClickHouseError::Backpressure {
                status_code: self.config.backpressure_status,
                used_bytes,
                incoming_bytes: bytes,
                max_bytes: self.config.max_total_bytes,
            });
        }
        Ok(())
    }

    fn freed(&self, bytes: u64) {
        let _ = self
            .total_bytes
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |total| {
                Some(total.saturating_sub(bytes))
            });
    }

    fn sync_file(&self, file: &File) -> std::io::Result<()> {
        if self.config.fsync_on_write {
            (self.sync)(file)
        } else {
            Ok(())
        }
    }

    /// Cuts a segment back to the length it had, for what was not wholly written.
    fn cut_back(&self, path: &Path, len: u64) {
        if len == 0 {
            let _ = fs::remove_file(path);
        } else if let Ok(file) = OpenOptions::new().write(true).open(path) {
            let _ = file.set_len(len);
            let _ = self.sync_file(&file);
        }
    }

    fn append_to_segment(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        file.write_all(bytes)?;
        self.sync_file(&file)
    }

    /// Writes `frames`, in order: all of them, or none when it fails.
    fn write_frames(&self, state: &mut WalState, frames: Vec<Frame>) -> std::io::Result<()> {
        // Plan which segment each frame lands in so we perform at most one write+fsync
        // per touched segment and can roll back cleanly on I/O failure.
        let mut seg_id = state.active_segment_id;
        let mut seg_bytes = state.active_segment_bytes;
        let mut seg_unpacked = state.active_unpacked_bytes;
        let mut written = 0u64;
        let mut writes: Vec<(u64, u64, Vec<u8>)> = Vec::new();

        for frame in frames {
            if seg_unpacked > 0
                && seg_unpacked.saturating_add(frame.unpacked_bytes) > self.config.max_segment_bytes
            {
                seg_id = seg_id.saturating_add(1);
                seg_bytes = 0;
                seg_unpacked = 0;
            }
            let frame_len = frame.bytes.len() as u64;
            match writes.last_mut() {
                Some((last_id, _, buf)) if *last_id == seg_id => {
                    buf.extend_from_slice(&frame.bytes);
                }
                _ => {
                    writes.push((seg_id, seg_bytes, frame.bytes));
                }
            }
            seg_bytes = seg_bytes.saturating_add(frame_len);
            seg_unpacked = seg_unpacked.saturating_add(frame.unpacked_bytes);
            written = written.saturating_add(frame_len);
        }

        let segments: Vec<u64> = writes.iter().map(|(segment, ..)| *segment).collect();
        let mut touched: Vec<(PathBuf, u64)> = Vec::with_capacity(writes.len());
        for (target_seg_id, prev_len, buf) in writes {
            let path = segment_path(&self.config.dir, target_seg_id);
            let appended = self.append_to_segment(&path, &buf);
            touched.push((path, prev_len));
            if let Err(err) = appended {
                for (path, prev_len) in &touched {
                    self.cut_back(path, *prev_len);
                }
                return Err(err);
            }
        }

        let begun = SystemTime::now();
        for segment in segments {
            state.begun.entry(segment).or_insert(begun);
        }
        self.activate(state, seg_id);
        state.active_segment_bytes = seg_bytes;
        state.active_unpacked_bytes = seg_unpacked;
        self.total_bytes.fetch_add(written, Ordering::Relaxed);
        Ok(())
    }

    fn received_since(&self, since: SystemTime) {
        let mut state = self.state.lock();
        // The segment the records are in is this one or an earlier one, which goes first.
        let Some(mut last) = state.begun.last_entry() else {
            return;
        };
        let begun = last.get_mut();
        *begun = since.min(*begun);
        let segment = *last.key();
        if segment < state.active_segment_id {
            self.date_back(&state, segment);
        }
    }

    /// Has the file of a segment that no longer grows say when the first of its records was
    /// received, when that was before the file was made: the process that opens the log next
    /// goes by it.
    fn date_back(&self, state: &WalState, segment_id: u64) {
        let path = segment_path(&self.config.dir, segment_id);
        let Some(begun) = state.begun.get(&segment_id).copied() else {
            return;
        };
        let dated = begun_by_its_file(&path).and_then(|by_its_file| {
            if by_its_file <= begun {
                return Ok(());
            }
            let file = OpenOptions::new().write(true).open(&path)?;
            file.set_modified(begun)
        });
        if let Err(error) = dated {
            tracing::warn!(
                segment = %path.display(),
                %error,
                "a segment of the telemetry log could not be given the time its rows were received: once this server is restarted, they count as received later"
            );
        }
    }

    /// Writes the appends of `group` together, but for those the log has no room for, and
    /// returns how each of them went, in their order.
    pub(crate) fn write_group(&self, group: &mut [WaitingAppend]) -> Vec<Written> {
        let mut state = self.state.lock();
        let mut fits = Vec::with_capacity(group.len());
        let mut frames = Vec::new();
        let mut bytes = 0u64;
        for append in group {
            let mut of_append = std::mem::take(&mut append.frames);
            let append_bytes: u64 = of_append.iter().map(|frame| frame.bytes.len() as u64).sum();
            fits.push(self.check_room(bytes, append_bytes).map(|()| {
                bytes = bytes.saturating_add(append_bytes);
                frames.append(&mut of_append);
            }));
        }
        let written = self.write_frames(&mut state, frames);
        // Whoever seals or deletes a segment waits for the same lock: it is their turn.
        MutexGuard::unlock_fair(state);
        let went = |()| match &written {
            Ok(()) => Ok(()),
            Err(err) => Err(std::io::Error::new(err.kind(), err.to_string()).into()),
        };
        fits.into_iter().map(|fits| fits.and_then(went)).collect()
    }

    /// Makes the segment `segment_id` the one that rows are appended to.
    fn activate(&self, state: &mut WalState, segment_id: u64) {
        state.active_segment_id = segment_id;
        self.active_segment.store(segment_id, Ordering::Relaxed);
    }

    /// Begins a new segment unless the active one is empty; the number of the active one.
    fn seal(&self, state: &mut WalState) -> u64 {
        if state.active_segment_bytes > 0 {
            self.date_back(state, state.active_segment_id);
            self.activate(state, state.active_segment_id.saturating_add(1));
            state.active_segment_bytes = 0;
            state.active_unpacked_bytes = 0;
        }
        state.active_segment_id
    }

    fn sealed_segments(&self) -> Result<Vec<u64>, ClickHouseError> {
        let mut state = self.state.lock();
        let active_id = self.seal(&mut state);
        let segments = list_segment_files(&self.config.dir)?.into_iter();
        let segments = segments.map(|(seg_id, _)| seg_id);
        Ok(segments.filter(|seg_id| *seg_id < active_id).collect())
    }

    fn compact_sealed_segment(&self, segment_id: u64) -> Result<bool, ClickHouseError> {
        let mut guard = self.state.lock();
        if segment_id >= guard.active_segment_id {
            return Ok(false);
        }
        let path = segment_path(&self.config.dir, segment_id);
        let was_there = match fs::metadata(&path) {
            Ok(meta) => {
                fs::remove_file(&path)?;
                self.freed(meta.len());
                true
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
            Err(err) => return Err(err.into()),
        };
        guard.begun.remove(&segment_id);
        Ok(was_there)
    }

    fn rewrite_sealed_segment(
        &self,
        segment_id: u64,
        remaining: &[WalRecord],
    ) -> Result<(), ClickHouseError> {
        if remaining.is_empty() {
            let _ = self.compact_sealed_segment(segment_id)?;
            return Ok(());
        }

        let mut encoded = Vec::new();
        for rec in remaining {
            encoded.extend(encode_frame(rec)?.bytes);
        }

        let seg_path = segment_path(&self.config.dir, segment_id);
        let tmp_path = temp_segment_path(&self.config.dir, segment_id);
        {
            let mut file = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&tmp_path)?;
            file.write_all(&encoded)?;
            self.sync_file(&file)?;
        }

        let guard = self.state.lock();
        if segment_id >= guard.active_segment_id {
            let _ = fs::remove_file(&tmp_path);
            return Err(ClickHouseError::Protocol(format!(
                "refusing to rewrite non-sealed WAL segment {segment_id} (active={})",
                guard.active_segment_id
            )));
        }
        let old_len = fs::metadata(&seg_path).map_or(0, |m| m.len());
        if let Err(err) = fs::rename(&tmp_path, &seg_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        self.date_back(&guard, segment_id);
        self.total_bytes
            .fetch_add(encoded.len() as u64, Ordering::Relaxed);
        self.freed(old_len);
        Ok(())
    }

    fn dead_letter(&self, record: &WalRecord, reason: &str) -> Result<(), ClickHouseError> {
        let dlq_path = self.config.dir.join(DEAD_LETTER_FILE_NAME);
        let rotated_path = self.config.dir.join(DEAD_LETTER_ROTATED_NAME);
        let entry = serde_json::json!({
            "timestamp": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            "table": record.table,
            "reason": reason,
            "payloadBytes": record.payload.len(),
            "payload": String::from_utf8_lossy(&record.payload),
        });
        let mut line = serde_json::to_vec(&entry).map_err(protocol_err)?;
        line.push(b'\n');

        {
            let _guard = self.dead_letter_lock.lock();
            if self.config.max_dead_letter_bytes > 0 {
                let current_len = fs::metadata(&dlq_path).map_or(0, |m| m.len());
                if current_len > 0
                    && current_len.saturating_add(line.len() as u64)
                        > self.config.max_dead_letter_bytes
                {
                    let _ = fs::remove_file(&rotated_path);
                    let _ = fs::rename(&dlq_path, &rotated_path);
                }
            }
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&dlq_path)?;
            file.write_all(&line)?;
            self.sync_file(&file)?;
        }

        self.dead_letter_count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn read_all(&self) -> Result<Vec<(u64, WalRecord)>, ClickHouseError> {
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

    fn compact_through(&self, max_segment_id: u64) -> Result<usize, ClickHouseError> {
        let mut guard = self.state.lock();
        let segments = list_segment_files(&self.config.dir)?;
        let mut removed = 0usize;
        for (seg_id, path) in segments {
            if seg_id <= max_segment_id {
                let len = fs::metadata(&path).map_or(0, |m| m.len());
                fs::remove_file(&path)?;
                self.freed(len);
                guard.begun.remove(&seg_id);
                if seg_id == guard.active_segment_id {
                    self.activate(&mut guard, seg_id.saturating_add(1));
                    guard.active_segment_bytes = 0;
                    guard.active_unpacked_bytes = 0;
                }
                removed += 1;
            }
        }
        Ok(removed)
    }
}

#[async_trait]
impl IngestBuffer for LocalDiskWal {
    async fn append(&self, record: &WalRecord) -> Result<(), ClickHouseError> {
        self.append_batch(std::slice::from_ref(record)).await?;
        Ok(())
    }

    async fn read_pending(&self) -> Result<Vec<WalRecord>, ClickHouseError> {
        Ok(self
            .on_disk(LogFiles::read_all)
            .await?
            .into_iter()
            .map(|(_, rec)| rec)
            .collect())
    }

    fn buffered_bytes(&self) -> u64 {
        self.total_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::ffi::OsStrExt;
    use tempfile::tempdir;

    impl WalConfig {
        /// Reads WAL directory and size limits from `env`, scaling disk capacity from
        /// registered `TELEMETRY_FANIN_MAX_PENDING_BYTES` and segment rotation from
        /// `TELEMETRY_FANIN_MAX_BATCH_BYTES`.
        fn from_env(env: &EnvSource) -> Self {
            let dir = env
                .get_non_empty("TELEMETRY_WAL_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::temp_dir().join("oneuptime-telemetry-wal"));
            Self::from_env_with_dir(dir, env)
        }
    }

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
            max_dead_letter_bytes: DEFAULT_WAL_MAX_DEAD_LETTER_BYTES,
            shared_root: false,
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

        // Other files are ignored, and corrupt CRC / bad UTF-8 table frames are repaired cleanly
        fs::write(dir.path().join("wal").join("notes.txt"), b"ignore me")?;
        let bad_crc_seg = dir.path().join("wal").join("wal-00000010.segz");
        let mut raw = Vec::new();
        let body = b"\x00\x01x";
        raw.extend_from_slice(&(body.len() as u32).to_le_bytes());
        raw.extend_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        raw.extend_from_slice(body);
        fs::write(&bad_crc_seg, &raw)?;
        assert_eq!(repair_segment_file(&bad_crc_seg)?, 0);

        let bad_utf8_seg = dir.path().join("wal").join("wal-00000011.segz");
        let bad_body = [2u8, 0u8, 0xFF, 0xFE];
        let mut h = crc32fast::Hasher::new();
        h.update(&bad_body);
        let mut raw2 = Vec::new();
        raw2.extend_from_slice(&(bad_body.len() as u32).to_le_bytes());
        raw2.extend_from_slice(&h.finalize().to_le_bytes());
        raw2.extend_from_slice(&bad_body);
        fs::write(&bad_utf8_seg, &raw2)?;
        // Corrupted/non-UTF-8 frames are skipped rather than discarding sibling frames (#21750).
        assert!(read_segment_records(&bad_utf8_seg)?.is_empty());
        assert_eq!(repair_segment_file(&bad_utf8_seg)?, 0);

        // Non-numeric wal-*.segz and non-UTF8 filename are ignored by list_segment_files
        fs::write(dir.path().join("wal").join("wal-notanumber.segz"), b"x")?;
        #[cfg(unix)]
        {
            let non_utf8 = std::ffi::OsStr::from_bytes(b"wal-\xff.segz");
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
        let trunc_seg = dir.path().join("wal").join("wal-00000012.segz");
        fs::write(&trunc_seg, [100u8, 0, 0, 0, 0, 0, 0, 0, 1, 2])?;
        assert!(read_segment_records(&trunc_seg)?.is_empty());

        Ok(())
    }

    /// #18654: how far the log is behind goes by when its oldest row was received, whatever
    /// became of its files since.
    #[tokio::test]
    async fn the_log_says_since_when_it_holds_rows() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let config = WalConfig::new(dir.path().join("wal"));
        let record = |number: u8| WalRecord {
            table: "LogItemV3".into(),
            payload: format!("{{\"n\":{number}}}\n").into_bytes(),
        };
        let ago = |minutes: u64| {
            let ago = std::time::Duration::from_secs(minutes * 60);
            SystemTime::now().checked_sub(ago).ok_or("no such time")
        };

        let log = LocalDiskWal::open(config.clone())?;
        assert_eq!(log.holds_since().await?, None);
        let first = log.append_sync(&record(1))?;
        assert!(log.holds_since().await?.ok_or("holds nothing")? > ago(1)?);
        // Another server gave it rows that it received half an hour ago.
        let received = ago(30)?;
        log.received_since(received).await?;
        log.received_since(ago(5)?).await?;
        assert_eq!(log.holds_since().await?, Some(received));

        // A part of them is stored, and what is left is in a new file.
        log.seal_active_segment();
        let second = log.append_sync(&record(2))?;
        log.rewrite_sealed_segment(first, vec![record(1)]).await?;
        assert_eq!(log.holds_since().await?, Some(received));

        // The server is started again.
        drop(log);
        let log = LocalDiskWal::open(config)?;
        let since = log.holds_since().await?.ok_or("holds nothing")?;
        // A disk may keep times in whole seconds.
        assert!(since > ago(31)? && since < ago(29)?, "{since:?}");
        log.compact_sealed_segment(first).await?;
        assert!(log.holds_since().await?.ok_or("holds nothing")? > ago(1)?);
        log.compact_through(second)?;
        assert_eq!(log.holds_since().await?, None);
        Ok(())
    }

    #[tokio::test]
    async fn sealed_rotation_protects_concurrent_appends_and_supports_partial_rewrite(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let wal = LocalDiskWal::open(WalConfig::new(dir.path().join("wal")))?;

        let r1 = WalRecord {
            table: "LogItemV3".into(),
            payload: b"{\"n\":1}\n".to_vec(),
        };
        let r2 = WalRecord {
            table: "LogItemV3".into(),
            payload: b"{\"n\":2}\n".to_vec(),
        };
        let r3 = WalRecord {
            table: "LogItemV3".into(),
            payload: b"{\"n\":3}\n".to_vec(),
        };

        let seg1 = wal.append_sync(&r1)?;
        assert_eq!(wal.append_sync(&r2)?, seg1);
        assert_eq!(wal.active_segment(), seg1);

        // Sealing rotates active_segment_id past seg1 so subsequent appends land in seg2.
        assert_eq!(wal.sealed_segments().await?, [seg1]);
        assert!(wal.active_segment() > seg1);
        assert_eq!(
            wal.read_sealed_segment(seg1).await?,
            [r1.clone(), r2.clone()]
        );

        let seg2 = wal.append_sync(&r3)?;
        assert!(seg2 > seg1);
        assert_eq!(wal.active_segment(), seg2);

        // compact_sealed_segment refuses to delete the active segment (seg2).
        assert!(!wal.compact_sealed_segment(seg2).await?);
        assert!(wal.compact_sealed_segment(seg1).await?);
        assert_eq!(wal.read_all_sync()?, vec![(seg2, r3.clone())]);

        // Rewriting a sealed segment drops delivered records while keeping remaining ones in order.
        let r4 = WalRecord {
            table: "SpanItemV3".into(),
            payload: b"{\"n\":4}\n".to_vec(),
        };
        assert_eq!(wal.append_sync(&r4)?, seg2);
        assert_eq!(wal.sealed_segments().await?, [seg2]);
        let bytes_before = wal.total_bytes();
        wal.rewrite_sealed_segment(seg2, vec![r4.clone()]).await?;
        assert!(wal.total_bytes() < bytes_before);
        assert_eq!(wal.read_all_sync()?, vec![(seg2, r4.clone())]);

        // Compacting seg2 clears the WAL completely.
        assert!(wal.compact_sealed_segment(seg2).await?);
        assert_eq!(wal.total_bytes(), 0);
        assert!(wal.read_all_sync()?.is_empty());

        Ok(())
    }

    #[tokio::test]
    async fn append_batch_is_all_or_nothing_and_dead_letter_rotates(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let mut cfg = WalConfig::new(dir.path().join("wal"));
        cfg.max_total_bytes = 120;
        cfg.max_dead_letter_bytes = 180;
        let wal = LocalDiskWal::open(cfg.clone())?;

        let log_rec = WalRecord {
            table: "LogItemV3".into(),
            payload: b"{\"msg\":\"hello\"}\n".to_vec(),
        };
        let exc_rec = WalRecord {
            table: "ExceptionItemV3".into(),
            payload: b"{\"err\":\"boom\"}\n".to_vec(),
        };
        let huge_rec = WalRecord {
            table: "ExceptionItemV3".into(),
            payload: vec![b'z'; 150],
        };

        // Combined batch exceeds max_total_bytes -> neither record is written!
        assert!(matches!(
            wal.append_batch(&[log_rec.clone(), huge_rec]).await,
            Err(ClickHouseError::Backpressure { .. })
        ));
        assert_eq!(wal.total_bytes(), 0);
        assert!(wal.read_all_sync()?.is_empty());

        // Combined batch that fits writes both records atomically.
        wal.append_batch(&[log_rec.clone(), exc_rec.clone()])
            .await?;
        let pending: Vec<WalRecord> = wal.read_all_sync()?.into_iter().map(|(_, r)| r).collect();
        assert_eq!(pending, vec![log_rec.clone(), exc_rec]);

        // Dead-letter writes are isolated from segments and bounded by rotation.
        wal.dead_letter(log_rec.clone(), "HTTP 400: bad json".into())
            .await?;
        assert!(wal.dead_letter_path().exists());
        assert_eq!(wal.dead_letter_count(), 1);
        wal.dead_letter(log_rec.clone(), "HTTP 400: second bad record".into())
            .await?;
        assert_eq!(wal.dead_letter_count(), 2);
        assert!(cfg.dir.join(DEAD_LETTER_ROTATED_NAME).exists());

        // Stale temp segment files are cleaned up on open.
        let stale_tmp = temp_segment_path(&cfg.dir, 99);
        fs::write(&stale_tmp, b"partial")?;
        let _reopened = LocalDiskWal::open(cfg)?;
        assert!(!stale_tmp.exists());

        Ok(())
    }

    #[test]
    fn wal_config_from_env_scales_disk_and_segment_limits() {
        let env = EnvSource::from_pairs([
            ("TELEMETRY_WAL_DIR", "/var/lib/oneuptime/wal"),
            ("TELEMETRY_FANIN_MAX_BATCH_BYTES", "16777216"),
            ("TELEMETRY_FANIN_MAX_PENDING_BYTES", "67108864"),
        ]);
        let cfg = WalConfig::from_env(&env);
        assert_eq!(cfg.dir, PathBuf::from("/var/lib/oneuptime/wal"));
        assert_eq!(cfg.max_segment_bytes, 16 * 1024 * 1024);
        assert_eq!(cfg.max_total_bytes, 256 * 1024 * 1024);
        assert!(cfg.fsync_on_write);
        assert_eq!(cfg.backpressure_status, 503);

        // Default directory when TELEMETRY_WAL_DIR is unset + invalid batch bytes warning path.
        let default_env = EnvSource::from_pairs([("TELEMETRY_FANIN_MAX_BATCH_BYTES", "0")]);
        let default_cfg = WalConfig::from_env(&default_env);
        assert!(default_cfg.dir.ends_with("oneuptime-telemetry-wal"));
        assert_eq!(default_cfg.max_segment_bytes, DEFAULT_WAL_MAX_SEGMENT_BYTES);
    }

    #[tokio::test]
    async fn wal_edge_cases_cover_empty_batch_rotation_rewrite_guards_and_max_total_bytes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let mut cfg = WalConfig::new(dir.path().join("wal"));
        cfg.max_segment_bytes = 30;
        cfg.max_total_bytes = 1024;
        let wal = LocalDiskWal::open(cfg)?;
        assert_eq!(wal.max_total_bytes(), 1024);

        // Empty batch is a no-op.
        wal.append_batch(&[]).await?;
        assert_eq!(wal.total_bytes(), 0);

        // Batch spanning multiple segments rotates cleanly inside append_batch.
        let r1 = WalRecord {
            table: "LogItemV3".into(),
            payload: b"{\"a\":1234567890}\n".to_vec(),
        };
        let r2 = WalRecord {
            table: "LogItemV3".into(),
            payload: b"{\"b\":1234567890}\n".to_vec(),
        };
        wal.append_batch(&[r1.clone(), r2]).await?;
        let segments: Vec<u64> = wal.read_all_sync()?.iter().map(|(id, _)| *id).collect();
        assert_eq!(segments, vec![1, 2]);
        let seg_after = 2;

        // Rewriting an active (non-sealed) segment is refused.
        assert!(matches!(
            wal.rewrite_sealed_segment(seg_after, vec![r1]).await,
            Err(ClickHouseError::Protocol(_))
        ));

        // Seal active segment, rewrite with empty remaining -> compacts it; compacting again returns false (NotFound).
        let sealed_active = wal.seal_active_segment();
        assert!(sealed_active > seg_after);
        wal.rewrite_sealed_segment(seg_after, Vec::new()).await?;
        assert!(!wal.compact_sealed_segment(seg_after).await?);
        assert!(matches!(
            protocol_err("corrupt frame"),
            ClickHouseError::Protocol(ref msg) if msg == "corrupt frame"
        ));
        Ok(())
    }
}
