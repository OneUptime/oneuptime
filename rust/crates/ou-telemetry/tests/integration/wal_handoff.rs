//! #14872: what a stopping writer hands to another replica, record by record, in order: each
//! taken out of its log once that replica holds it, and the first one refused kept, with those
//! after it, for nothing is lost that the log still holds.

use ou_db_ch::{ClickHouseError, IngestBuffer, WalConfig, WalRecord};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig, WalHandoff};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A replica that takes `takes` records, then refuses the rest.
struct Replica {
    takes: usize,
    taken: Mutex<Vec<(String, String)>>,
    /// How long ago each was received.
    waited: Mutex<Vec<Duration>>,
}

impl Replica {
    fn taking(takes: usize) -> Arc<Self> {
        Arc::new(Self {
            takes,
            taken: Mutex::new(Vec::new()),
            waited: Mutex::new(Vec::new()),
        })
    }

    fn bodies(&self) -> Vec<String> {
        self.taken
            .lock()
            .iter()
            .map(|(body, _)| body.clone())
            .collect()
    }
}

#[async_trait::async_trait]
impl WalHandoff for Replica {
    async fn hand_off(
        &self,
        record: &WalRecord,
        from: &str,
        waited: Duration,
    ) -> Result<(), ClickHouseError> {
        let mut taken = self.taken.lock();
        if taken.len() >= self.takes {
            return Err(ClickHouseError::Http(
                "the telemetry writer answered 503: its log is full".to_string(),
            ));
        }
        taken.push((
            String::from_utf8_lossy(&record.payload).trim().to_string(),
            from.to_string(),
        ));
        self.waited.lock().push(waited);
        Ok(())
    }
}

async fn writer_holding(
    dir: &std::path::Path,
    bodies: &[&str],
) -> Result<WalBatchWriter, Box<dyn std::error::Error>> {
    let writer = WalBatchWriter::open(WalBatcherConfig::new(WalConfig::new(dir)))?;
    for body in bodies {
        writer
            .commit_request_batches(vec![(
                "LogItemV3".to_string(),
                format!("{{\"body\":\"{body}\"}}\n").into_bytes(),
                1,
            )])
            .await?;
    }
    Ok(writer)
}

async fn held(writer: &WalBatchWriter) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    Ok(writer
        .wal()
        .read_pending()
        .await?
        .into_iter()
        .map(|record| String::from_utf8_lossy(&record.payload).trim().to_string())
        .collect())
}

#[tokio::test]
async fn a_handoff_stops_at_the_first_record_refused_and_keeps_it_and_those_after() -> TestResult {
    let dir = tempfile::tempdir()?;
    let writer = writer_holding(dir.path(), &["first", "second", "third"]).await?;

    let refusing = Replica::taking(1);
    writer.set_handoff(Arc::clone(&refusing) as Arc<dyn WalHandoff>);
    assert!(writer.hand_off_wal().await.is_err());
    assert_eq!(refusing.bodies(), vec![r#"{"body":"first"}"#]);
    assert_eq!(
        held(&writer).await?,
        vec![r#"{"body":"second"}"#, r#"{"body":"third"}"#]
    );
    // Each names the writer it comes from, so a replica refuses its own.
    assert_eq!(refusing.taken.lock()[0].1, writer.handoff_id());

    let taking = Replica::taking(usize::MAX);
    writer.set_handoff(Arc::clone(&taking) as Arc<dyn WalHandoff>);
    assert_eq!(writer.hand_off_wal().await?, 2);
    assert_eq!(
        taking.bodies(),
        vec![r#"{"body":"second"}"#, r#"{"body":"third"}"#]
    );
    assert!(held(&writer).await?.is_empty());
    assert_eq!(writer.wal().total_bytes(), 0);
    Ok(())
}

/// #18654: rows that waited in the log of one replica go on waiting in another's.
#[tokio::test]
async fn a_handoff_says_how_long_ago_its_rows_were_received() -> TestResult {
    let dir = tempfile::tempdir()?;
    let writer = writer_holding(dir.path(), &["first"]).await?;
    let taking = Replica::taking(usize::MAX);
    writer.set_handoff(Arc::clone(&taking) as Arc<dyn WalHandoff>);
    let waits = writer.oldest_waits().await?.ok_or("nothing waits")?;
    assert!(waits < Duration::from_secs(60), "{waits:?}");

    let half_an_hour = Duration::from_secs(30 * 60);
    let received = SystemTime::now().checked_sub(half_an_hour);
    let received = received.ok_or("no such time")?;
    writer.wal().received_since(received).await?;
    let waits = writer.oldest_waits().await?.ok_or("nothing waits")?;
    assert!(waits >= half_an_hour, "{waits:?}");

    assert_eq!(writer.hand_off_wal().await?, 1);
    let waited = taking.waited.lock().clone();
    assert!(waited.iter().all(|waited| *waited >= half_an_hour));
    assert_eq!(waited.len(), 1);
    assert_eq!(writer.oldest_waits().await?, None);

    // Rows that are in memory only wait as well.
    writer.enqueue_raw_lines("LogItemV3", b"{}\n", 1).await?;
    assert!(writer.oldest_waits().await?.is_some());
    Ok(())
}

#[tokio::test]
async fn a_writer_with_no_replica_to_hand_to_keeps_its_log() -> TestResult {
    let dir = tempfile::tempdir()?;
    let writer = writer_holding(dir.path(), &["kept"]).await?;
    assert_eq!(writer.hand_off_wal().await?, 0);
    assert_eq!(held(&writer).await?, vec![r#"{"body":"kept"}"#]);
    // Each writer is named apart from every other.
    let other = tempfile::tempdir()?;
    let another = writer_holding(other.path(), &[]).await?;
    assert_ne!(writer.handoff_id(), another.handoff_id());
    Ok(())
}
