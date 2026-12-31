//! Appends to the write-ahead log that wait at the same time are written with one sync, and
//! nobody else waits for the disk with them.

use ou_db_ch::testing::wal_synced_with;
use ou_db_ch::{ClickHouseError, IngestBuffer, LocalDiskWal, WalConfig, WalRecord};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::fs::File;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::task::JoinSet;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn record(number: u32) -> WalRecord {
    WalRecord {
        table: "LogItemV3".into(),
        payload: format!("{{\"n\":{number}}}\n").into_bytes(),
    }
}

fn numbers(log: &LocalDiskWal) -> Result<Vec<u32>, Box<dyn std::error::Error>> {
    let mut numbers = Vec::new();
    for (_, record) in log.read_all_sync()? {
        let row: serde_json::Value = serde_json::from_slice(&record.payload)?;
        numbers.push(u32::try_from(row["n"].as_u64().ok_or("no number")?)?);
    }
    Ok(numbers)
}

/// A disk that takes its time, and that after a crash holds only what was synced.
#[derive(Default)]
struct Disk {
    syncs: AtomicU32,
    /// How much of each file is safe, by the file's number.
    safe: Mutex<HashMap<u64, u64>>,
}

impl Disk {
    fn sync(&self, file: &File) -> std::io::Result<()> {
        let written = file.metadata()?;
        std::thread::sleep(Duration::from_millis(20));
        self.safe.lock().insert(written.ino(), written.len());
        self.syncs.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    /// The log of `dir` as a crash now would leave it.
    fn after_a_crash(&self, dir: &Path) -> Result<Vec<u32>, Box<dyn std::error::Error>> {
        let left = tempfile::tempdir()?;
        let safe = self.safe.lock().clone();
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let length = safe.get(&entry.metadata()?.ino()).copied().unwrap_or(0);
            let mut bytes = std::fs::read(entry.path())?;
            bytes.truncate(usize::try_from(length)?);
            std::fs::write(left.path().join(entry.file_name()), bytes)?;
        }
        numbers(&LocalDiskWal::open(WalConfig::new(left.path()))?)
    }
}

#[tokio::test]
async fn appends_that_wait_share_a_sync_and_a_crash_loses_none_that_was_answered() -> TestResult {
    let dir = tempfile::tempdir()?;
    let disk = Arc::new(Disk::default());
    let slow = Arc::clone(&disk);
    let mut config = WalConfig::new(dir.path());
    config.max_segment_bytes = 1_000; // so that a write goes to more than one file
    let log = Arc::new(wal_synced_with(config, move |file| slow.sync(file))?);

    let mut appends = JoinSet::new();
    for number in 0..200 {
        let log = Arc::clone(&log);
        appends.spawn(async move { log.append_batch(&[record(number)]).await.map(|_| number) });
    }
    let mut answered = Vec::new();
    while let Some(done) = appends.join_next().await {
        answered.push(done??);
        if answered.len() % 20 == 1 {
            let left = disk.after_a_crash(dir.path())?;
            assert!(answered.iter().all(|number| left.contains(number)));
        }
    }

    assert_eq!(answered.len(), 200);
    assert_eq!(numbers(&log)?, (0..200).collect::<Vec<_>>());
    let syncs = disk.syncs.load(Ordering::SeqCst);
    assert!(syncs < 40, "{syncs} syncs for 200 appends");
    Ok(())
}

/// The log's disk is often that of the whole machine.
#[tokio::test]
async fn the_log_leaves_the_disk_to_others_between_two_writes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let log = wal_synced_with(WalConfig::new(dir.path()), |_| {
        std::thread::sleep(Duration::from_millis(10));
        Ok(())
    })?;
    let begun = Instant::now();
    for number in 0..10 {
        log.append(&record(number)).await?;
    }
    // Ten writes of 10 ms, and nine times 40 ms between them.
    let took = begun.elapsed();
    assert!(took >= Duration::from_millis(460), "{took:?}");
    assert_eq!(numbers(&log)?, (0..10).collect::<Vec<_>>());
    Ok(())
}

#[tokio::test]
async fn rows_count_as_waiting_with_all_their_bytes_until_the_disk_has_them() -> TestResult {
    let dir = tempfile::tempdir()?;
    let log = Arc::new(wal_synced_with(WalConfig::new(dir.path()), |_| {
        std::thread::sleep(Duration::from_millis(200));
        Ok(())
    })?);
    let rows = WalRecord {
        table: "LogItemV3".into(),
        payload: b"{\"n\":1}\n".repeat(100_000),
    };
    let bytes = rows.payload.len() as u64;
    let appending = Arc::clone(&log);
    let append = tokio::spawn(async move { appending.append(&rows).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(log.waiting_bytes(), bytes);
    append.await??;
    assert_eq!(log.waiting_bytes(), 0);
    assert!(log.total_bytes() * 5 < bytes);
    Ok(())
}

#[tokio::test]
async fn an_append_the_log_has_no_room_for_is_refused_and_the_others_with_it_are_not() -> TestResult
{
    let dir = tempfile::tempdir()?;
    let mut config = WalConfig::new(dir.path());
    config.max_total_bytes = 200;
    let log = wal_synced_with(config, |_| Ok(()))?;
    let too_much = WalRecord {
        table: "LogItemV3".into(),
        payload: vec![b'x'; 200],
    };
    let first = [record(1)];
    let pair = [record(2), too_much];
    let last = [record(3)];
    let (first, pair, last) = tokio::join!(
        log.append_batch(&first),
        log.append_batch(&pair),
        log.append_batch(&last),
    );
    first?;
    last?;
    assert!(matches!(pair, Err(ClickHouseError::Backpressure { .. })));
    assert_eq!(numbers(&log)?, [1, 3]);
    assert_eq!(log.waiting_bytes(), 0);
    Ok(())
}

#[tokio::test]
async fn a_failed_sync_is_told_to_everyone_it_was_for_and_leaves_nothing_of_them() -> TestResult {
    let dir = tempfile::tempdir()?;
    let failing = Arc::new(AtomicBool::new(false));
    let fails = Arc::clone(&failing);
    let log = wal_synced_with(WalConfig::new(dir.path()), move |_| {
        if fails.load(Ordering::SeqCst) {
            return Err(std::io::Error::other("the disk is gone"));
        }
        Ok(())
    })?;
    log.append(&record(1)).await?;
    let before = log.total_bytes();

    failing.store(true, Ordering::SeqCst);
    let (second, third) = ([record(2)], [record(3)]);
    let (second, third) = tokio::join!(log.append_batch(&second), log.append_batch(&third));
    for refused in [second, third] {
        assert!(refused.is_err_and(|error| error.to_string().contains("the disk is gone")));
    }
    assert_eq!((numbers(&log)?, log.total_bytes()), (vec![1], before));

    failing.store(false, Ordering::SeqCst);
    log.append(&record(4)).await?;
    assert_eq!(numbers(&log)?, [1, 4]);
    Ok(())
}

/// Many times over: the next append comes in the moment in which the writer that panicked ends.
#[tokio::test]
async fn whoever_waits_for_a_writer_that_panics_hears_of_it_and_the_next_append_has_another(
) -> TestResult {
    let dir = tempfile::tempdir()?;
    let panics = Arc::new(AtomicBool::new(false));
    let panicking = Arc::clone(&panics);
    let log = wal_synced_with(WalConfig::new(dir.path()), move |_| {
        if panicking.swap(false, Ordering::SeqCst) {
            std::panic::resume_unwind(Box::new("a fault of ours"));
        }
        Ok(())
    })?;
    let written = 1_000..2_000;
    for number in written.clone() {
        panics.store(true, Ordering::SeqCst);
        let answer = tokio::time::timeout(Duration::from_secs(10), log.append(&record(1))).await?;
        assert!(matches!(answer, Err(ClickHouseError::Io(_))));
        log.append(&record(number)).await?;
    }
    let mut kept = numbers(&log)?;
    kept.retain(|number| written.contains(number));
    assert!(kept.into_iter().eq(written));
    Ok(())
}

/// Every function of the log that a server uses, on a disk that takes 200 ms for a sync and a
/// runtime with a single thread: another task goes on meanwhile.
#[tokio::test]
async fn nothing_the_log_does_holds_up_the_other_tasks() -> TestResult {
    let dir = tempfile::tempdir()?;
    let log = wal_synced_with(WalConfig::new(dir.path()), |_| {
        std::thread::sleep(Duration::from_millis(200));
        Ok(())
    })?;
    let ticks = Arc::new(AtomicU32::new(0));
    let ticking = Arc::clone(&ticks);
    let other_task = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(1)).await;
            ticking.fetch_add(1, Ordering::SeqCst);
        }
    });
    let went_on = |what: &str| {
        let ticks = ticks.swap(0, Ordering::SeqCst);
        assert!(ticks > 10, "{what}: the other task ran {ticks} times");
    };

    log.append_batch(&[record(1), record(2)]).await?;
    went_on("a batch");
    log.append(&record(3)).await?;
    went_on("a record");
    // Sealing waits for the write that runs.
    let written = [record(4)];
    let (written, sealed) = tokio::join!(log.append_batch(&written), async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        log.sealed_segments().await
    });
    written?;
    went_on("sealing");
    let segment = sealed?.first().copied().ok_or("none sealed")?;
    log.rewrite_sealed_segment(segment, vec![record(3)]).await?;
    went_on("rewriting a segment");
    log.dead_letter(record(1), "refused".into()).await?;
    went_on("a dead letter");
    let written = [record(5)];
    let (written, deleted) = tokio::join!(log.append_batch(&written), async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        log.compact_sealed_segment(segment).await
    });
    written?;
    assert!(deleted?);
    went_on("deleting a segment");
    let written = [record(6)];
    let (written, pending) = tokio::join!(log.append_batch(&written), async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        log.read_pending().await
    });
    written?;
    assert!(!pending?.is_empty());
    went_on("reading");
    other_task.abort();
    Ok(())
}
