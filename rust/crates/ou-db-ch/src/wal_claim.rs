//! Each process's own directory of the telemetry write-ahead log's root (#14872).
//!
//! The root (`TELEMETRY_WAL_DIR`) can be a volume that more than one process mounts: on Docker
//! Compose every container of the app's image mounts the `telemetry-wal` volume there, so the
//! rows a container accepted and could not write to ClickHouse are still on it once the
//! container is replaced. Two processes cannot share one log, so each keeps its log in a
//! directory of the root of its own, `replica-<n>`, which it holds locked for as long as its log
//! is open: an exclusive `flock`, which the kernel releases however the process ends.
//!
//! As a process opens its log, it takes the first directory no running process holds, or a new
//! one when every directory is held, and it takes over every other directory no running process
//! holds: their segments become the last of its own, which its flusher writes to ClickHouse with
//! the rest. Node kept these rows in Valkey, where any replica finished the work; this is that,
//! for a log on disk.

use crate::wal_segment::{list_segment_files, rename_earlier_segments, segment_path};
use crate::ClickHouseError;
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

/// The file of the root that one process at a time holds while it picks its directory.
const CLAIMS_LOCK_FILE: &str = ".claims.lock";
/// The file of a directory that its process holds for as long as its log is open.
const OWNER_LOCK_FILE: &str = ".owner.lock";
/// The file of a directory with the name that other servers know its log by.
const NAME_FILE: &str = ".log-name";
/// What each process's directory of the root is named, before its number.
pub const WAL_REPLICA_DIR_PREFIX: &str = "replica-";

/// A directory of the log's root that this process holds: no other process takes it, or what
/// it holds, until this is dropped or the process ends.
#[derive(Debug)]
pub struct WalDirClaim {
    dir: PathBuf,
    taken_over_segments: usize,
    taken_over_logs: Vec<String>,
    _lock: File,
}

impl WalDirClaim {
    /// The directory this process keeps its log in.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// How many segments it took over, as it opened, from directories no running process held.
    pub fn taken_over_segments(&self) -> usize {
        self.taken_over_segments
    }

    /// What other servers knew the logs by that it took over ([`log_name`]).
    pub fn taken_over_logs(&self) -> &[String] {
        &self.taken_over_logs
    }
}

/// The name that other servers know the log in `dir` by, when it was given one. It stays with the
/// directory: whichever process opens the log next goes by it too.
pub(crate) fn log_name(dir: &Path) -> std::io::Result<Option<String>> {
    match fs::read_to_string(dir.join(NAME_FILE)) {
        Ok(name) => Ok(Some(name.trim().to_string()).filter(|name| !name.is_empty())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) fn name_log(dir: &Path, name: &str) -> std::io::Result<()> {
    fs::write(dir.join(NAME_FILE), name)
}

/// Takes its name from a log that is empty now, and answers it.
fn unname_log(dir: &Path) -> std::io::Result<Option<String>> {
    let name = log_name(dir)?;
    if name.is_some() {
        fs::remove_file(dir.join(NAME_FILE))?;
    }
    Ok(name)
}

fn lock_file(path: &Path) -> Result<File, ClickHouseError> {
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?)
}

/// `file`, locked when no other process holds it; `None` when one does.
fn try_hold(file: File) -> Result<Option<File>, ClickHouseError> {
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(ClickHouseError::Protocol(format!(
            "the telemetry write-ahead log cannot lock its directory (its volume must support \
             file locks): {error}"
        ))),
    }
}

/// The number of a `replica-<n>` entry of the root.
fn replica_number(name: &str) -> Option<u32> {
    name.strip_prefix(WAL_REPLICA_DIR_PREFIX)?.parse().ok()
}

/// Moves the segments of `from`, in their order, after the last of `into`, from number `next`
/// on; returns the number after the last moved.
fn take_over_segments(from: &Path, into: &Path, mut next: u64) -> Result<u64, ClickHouseError> {
    for (_, path) in list_segment_files(from)? {
        fs::rename(&path, segment_path(into, next))?;
        next = next.saturating_add(1);
    }
    Ok(next)
}

/// Claims this process's directory of `root`, taking over the segments of every other
/// directory of it that no running process holds (and of a log an earlier release kept in
/// `root` itself).
pub fn claim_wal_dir(root: &Path) -> Result<WalDirClaim, ClickHouseError> {
    fs::create_dir_all(root)?;
    // One process at a time picks: two that start together never take the same directory.
    let claims = lock_file(&root.join(CLAIMS_LOCK_FILE))?;
    claims.lock()?;

    let mut numbers = BTreeSet::new();
    let mut free: Vec<(u32, PathBuf, File)> = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let Some(number) = entry.file_name().to_str().and_then(replica_number) else {
            continue;
        };
        if !entry.file_type()?.is_dir() {
            continue;
        }
        numbers.insert(number);
        let dir = entry.path();
        if let Some(lock) = try_hold(lock_file(&dir.join(OWNER_LOCK_FILE))?)? {
            free.push((number, dir, lock));
        }
    }
    free.sort_by_key(|(number, ..)| *number);
    let mut free = free.into_iter();

    let (dir, lock) = match free.next() {
        Some((_, dir, lock)) => (dir, lock),
        None => {
            let number = (1..=u32::MAX)
                .find(|number| !numbers.contains(number))
                .ok_or_else(|| {
                    ClickHouseError::Protocol(
                        "the telemetry write-ahead log's root has no directory number left".into(),
                    )
                })?;
            let dir = root.join(format!("{WAL_REPLICA_DIR_PREFIX}{number}"));
            fs::create_dir_all(&dir)?;
            let lock = try_hold(lock_file(&dir.join(OWNER_LOCK_FILE))?)?.ok_or_else(|| {
                ClickHouseError::Protocol(format!(
                    "the telemetry write-ahead log's new directory {} is held by another process",
                    dir.display()
                ))
            })?;
            (dir, lock)
        }
    };

    rename_earlier_segments(&dir)?;
    let first_free = list_segment_files(&dir)?
        .last()
        .map_or(1, |(id, _)| id.saturating_add(1));
    let mut next = first_free;
    let mut sources: Vec<(PathBuf, Option<File>)> = free
        .map(|(_, orphan, orphan_lock)| (orphan, Some(orphan_lock)))
        .collect();
    // A log an earlier release kept in the root itself.
    sources.push((root.to_path_buf(), None));
    let mut taken_over_logs = Vec::new();
    for (source, _) in &sources {
        rename_earlier_segments(source)?;
        let before = next;
        next = take_over_segments(source, &dir, next)?;
        taken_over_logs.extend(unname_log(source)?);
        if next > before {
            tracing::info!(
                from = %source.display(),
                into = %dir.display(),
                segments = next - before,
                "took over the telemetry write-ahead log no running process held: its rows are written to ClickHouse from here"
            );
        }
    }
    let taken_over_segments = usize::try_from(next - first_free).unwrap_or(usize::MAX);
    // The orphans' locks go with the claims lock: their directories, emptied of segments, are
    // free for the next process that starts.
    drop(sources);
    drop(claims);
    Ok(WalDirClaim {
        dir,
        taken_over_segments,
        taken_over_logs,
        _lock: lock,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wal::{LocalDiskWal, WalConfig, WalRecord};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn record(text: &str) -> WalRecord {
        WalRecord {
            table: "LogItemV3".to_string(),
            payload: format!("{{\"body\":\"{text}\"}}\n").into_bytes(),
        }
    }

    fn shared(root: &Path) -> WalConfig {
        let mut config = WalConfig::new(root);
        config.shared_root = true;
        config
    }

    fn bodies(wal: &LocalDiskWal) -> Result<Vec<String>, ClickHouseError> {
        Ok(wal
            .read_all_sync()?
            .into_iter()
            .map(|(_, record)| String::from_utf8_lossy(&record.payload).trim().to_string())
            .collect())
    }

    #[test]
    fn two_running_processes_never_share_a_directory() -> TestResult {
        let root = tempfile::tempdir()?;
        let first = claim_wal_dir(root.path())?;
        let second = claim_wal_dir(root.path())?;
        assert_eq!(first.dir(), root.path().join("replica-1"));
        assert_eq!(second.dir(), root.path().join("replica-2"));
        drop(first);
        // The first's directory is free again, and the next process takes it.
        let third = claim_wal_dir(root.path())?;
        assert_eq!(third.dir(), root.path().join("replica-1"));
        Ok(())
    }

    #[test]
    fn the_rows_a_stopped_process_left_are_in_the_log_of_the_next_that_starts() -> TestResult {
        let root = tempfile::tempdir()?;
        let stopped = LocalDiskWal::open(shared(root.path()))?;
        assert_eq!(stopped.config().dir, root.path().join("replica-1"));
        stopped.append_sync(&record("accepted while ClickHouse was away"))?;
        drop(stopped);

        let started = LocalDiskWal::open(shared(root.path()))?;
        assert_eq!(started.config().dir, root.path().join("replica-1"));
        assert_eq!(
            bodies(&started)?,
            vec![r#"{"body":"accepted while ClickHouse was away"}"#]
        );
        Ok(())
    }

    #[test]
    fn a_process_that_starts_takes_over_every_directory_no_running_process_holds() -> TestResult {
        let root = tempfile::tempdir()?;
        let first = LocalDiskWal::open(shared(root.path()))?;
        let second = LocalDiskWal::open(shared(root.path()))?;
        let running = LocalDiskWal::open(shared(root.path()))?;
        first.append_sync(&record("first's"))?;
        first.seal_active_segment();
        first.append_sync(&record("first's second segment"))?;
        second.append_sync(&record("second's"))?;
        running.append_sync(&record("the running one's"))?;
        drop(first);
        drop(second);

        let started = claim_wal_dir(root.path())?;
        assert_eq!(started.dir(), root.path().join("replica-1"));
        assert_eq!(started.taken_over_segments(), 1);
        drop(started);
        let started = LocalDiskWal::open(shared(root.path()))?;
        assert_eq!(
            bodies(&started)?,
            vec![
                r#"{"body":"first's"}"#,
                r#"{"body":"first's second segment"}"#,
                r#"{"body":"second's"}"#,
            ]
        );
        // The running process's rows stay its own.
        assert_eq!(bodies(&running)?, vec![r#"{"body":"the running one's"}"#]);
        // The emptied directory is free for the next process.
        let next = claim_wal_dir(root.path())?;
        assert_eq!(next.dir(), root.path().join("replica-2"));
        assert!(list_segment_files(next.dir())?.is_empty());
        Ok(())
    }

    /// Other servers know a log by its name. It stays with the directory, and is gone from one whose
    /// rows another log has.
    #[test]
    fn a_log_keeps_its_name_until_another_takes_it_over() -> TestResult {
        let root = tempfile::tempdir()?;
        let first = LocalDiskWal::open(shared(root.path()))?;
        let second = LocalDiskWal::open(shared(root.path()))?;
        assert_eq!(first.named("a")?, "a");
        assert_eq!(first.named("another")?, "a");
        assert_eq!(second.named("b")?, "b");
        assert!(first.taken_over_logs().is_empty());
        drop((first, second));

        let started = LocalDiskWal::open(shared(root.path()))?;
        assert_eq!(started.named("c")?, "a");
        assert_eq!(started.taken_over_logs(), ["b"]);
        let next = LocalDiskWal::open(shared(root.path()))?;
        assert_eq!(next.named("d")?, "d");
        assert!(next.taken_over_logs().is_empty());
        Ok(())
    }

    /// Rows as few as these stand in a segment as an earlier release wrote them.
    fn named_as_an_earlier_release_did(dir: &Path) -> std::io::Result<()> {
        fs::rename(segment_path(dir, 1), dir.join("wal-00000001.seg"))
    }

    /// As an update replaces one container after the other.
    #[test]
    fn what_the_stopped_processes_of_an_earlier_release_left_is_taken_over() -> TestResult {
        let root = tempfile::tempdir()?;
        let first = LocalDiskWal::open(shared(root.path()))?;
        let second = LocalDiskWal::open(shared(root.path()))?;
        first.append_sync(&record("first's"))?;
        second.append_sync(&record("second's"))?;
        drop((first, second));
        for replica in ["replica-1", "replica-2"] {
            named_as_an_earlier_release_did(&root.path().join(replica))?;
        }

        let started = LocalDiskWal::open(shared(root.path()))?;
        assert_eq!(
            bodies(&started)?,
            vec![r#"{"body":"first's"}"#, r#"{"body":"second's"}"#]
        );
        Ok(())
    }

    #[test]
    fn a_log_an_earlier_release_kept_in_the_root_is_taken_over() -> TestResult {
        let root = tempfile::tempdir()?;
        let earlier = LocalDiskWal::open(WalConfig::new(root.path()))?;
        earlier.append_sync(&record("an earlier release's"))?;
        drop(earlier);
        named_as_an_earlier_release_did(root.path())?;

        let started = LocalDiskWal::open(shared(root.path()))?;
        assert_eq!(
            bodies(&started)?,
            vec![r#"{"body":"an earlier release's"}"#]
        );
        assert!(list_segment_files(root.path())?.is_empty());
        Ok(())
    }

    #[test]
    fn entries_that_are_not_a_replica_directory_are_left_alone() -> TestResult {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join("replica-7"), b"a file")?;
        fs::create_dir_all(root.path().join("replica-x"))?;
        fs::create_dir_all(root.path().join("llm-conversations"))?;
        let claim = claim_wal_dir(root.path())?;
        assert_eq!(claim.dir(), root.path().join("replica-1"));
        assert_eq!(claim.taken_over_segments(), 0);
        assert!(root.path().join("replica-7").is_file());
        Ok(())
    }
}
