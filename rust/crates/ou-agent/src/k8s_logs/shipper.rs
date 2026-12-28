//! Sends the log records to OneUptime in batches, and keeps the books of `/healthz`.

use super::lines::{build_k8s_otlp_logs_payload, K8sLogEntry};
use super::{assess_logs_health, K8sLogsConfig, Pace};
use crate::health::HealthState;
use crate::otlp::OtlpExporter;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout_at};
use tracing::warn;

/// How much of the logs the tailer holds at a time. While OneUptime cannot be reached the logs
/// are read no further: their nodes keep the lines.
const HELD_BYTES: usize = 8 * 1024 * 1024;

/// A batch goes out at this size, however few records it has.
const BATCH_MAX_BYTES: usize = HELD_BYTES / 2;

/// What a record takes besides its text.
const RECORD_BYTES: usize = 256;

/// Batches sent at the same time.
const SENT_AT_ONCE: usize = 4;

/// What works and what does not, for `/healthz`.
#[derive(Debug)]
pub(super) struct Standing {
    health: Arc<HealthState>,
    fail_after: Duration,
    failing: Mutex<Failing>,
}

#[derive(Debug, Default)]
struct Failing {
    exports: Option<(Instant, String)>,
    pods: Option<(Instant, String)>,
    followed: usize,
}

impl Standing {
    pub(super) fn new(health: Arc<HealthState>, fail_after: Duration) -> Self {
        Self {
            health,
            fail_after,
            failing: Mutex::default(),
        }
    }

    /// Says how the exports go: `None` when one got through.
    pub(super) fn exports(&self, error: Option<String>) {
        let mut failing = self.failing.lock();
        let failing = &mut *failing;
        note(&mut failing.exports, error);
        self.publish(failing);
    }

    /// Says how the watch of the cluster's pods goes: `None` when it works.
    pub(super) fn pods(&self, error: Option<String>) {
        let mut failing = self.failing.lock();
        let failing = &mut *failing;
        note(&mut failing.pods, error);
        self.publish(failing);
    }

    fn publish(&self, failing: &Failing) {
        let last_error = failing.exports.as_ref().or(failing.pods.as_ref());
        self.health
            .set_last_export_error(last_error.map(|(_, error)| error.clone()));
        let reasons: Vec<String> = [
            ("log export has been failing", &failing.exports),
            ("reading the cluster's pods has been failing", &failing.pods),
        ]
        .into_iter()
        .filter_map(|(what, failing)| {
            let (since, error) = failing.as_ref()?;
            assess_logs_health(what, *since, self.fail_after, error)
        })
        .collect();
        self.health.set_health(reasons.is_empty(), reasons);
    }

    /// Counts a log that is followed, until what is returned is dropped.
    pub(super) fn followed(self: &Arc<Self>) -> Followed {
        self.count(1);
        Followed(self.clone())
    }

    fn count(&self, by: isize) {
        let mut failing = self.failing.lock();
        failing.followed = failing.followed.saturating_add_signed(by);
        self.health.set_active_streams(failing.followed);
    }
}

fn note(failing: &mut Option<(Instant, String)>, error: Option<String>) {
    *failing = error.map(|error| {
        let since = failing
            .as_ref()
            .map_or_else(Instant::now, |(since, _)| *since);
        (since, error)
    });
}

/// A log that is followed.
#[derive(Debug)]
pub(super) struct Followed(Arc<Standing>);

impl Drop for Followed {
    fn drop(&mut self) {
        self.0.count(-1);
    }
}

#[derive(Debug)]
struct Queued {
    entry: K8sLogEntry,
    bytes: usize,
    /// Its share of [`HELD_BYTES`], given back once it was sent.
    room: OwnedSemaphorePermit,
}

/// Where the readers of the logs put their records.
#[derive(Debug, Clone)]
pub(super) struct Queue {
    entries: mpsc::UnboundedSender<Queued>,
    room: Arc<Semaphore>,
}

/// The shipper has ended.
#[derive(Debug)]
pub(super) struct ShipperEnded;

impl Queue {
    /// Hands a record over, as soon as there is room for it.
    pub(super) async fn push(&self, entry: K8sLogEntry) -> Result<(), ShipperEnded> {
        let bytes = (entry.body.len() + RECORD_BYTES).min(HELD_BYTES);
        let permits = u32::try_from(bytes).unwrap_or(u32::MAX);
        let room = self
            .room
            .clone()
            .acquire_many_owned(permits)
            .await
            .map_err(|_| ShipperEnded)?;
        self.entries
            .send(Queued { entry, bytes, room })
            .map_err(|_| ShipperEnded)
    }
}

/// Sends what the [`Queue`] is given.
#[derive(Debug)]
pub(super) struct Shipper {
    entries: mpsc::UnboundedReceiver<Queued>,
    sender: Arc<Sender>,
}

#[derive(Debug)]
struct Sender {
    cfg: Arc<K8sLogsConfig>,
    otlp: Arc<OtlpExporter>,
    standing: Arc<Standing>,
    pace: Pace,
}

/// The queue and the shipper that empties it.
pub(super) fn shipper(
    cfg: Arc<K8sLogsConfig>,
    otlp: Arc<OtlpExporter>,
    standing: Arc<Standing>,
    pace: Pace,
) -> (Queue, Shipper) {
    let (entries, received) = mpsc::unbounded_channel();
    let queue = Queue {
        entries,
        room: Arc::new(Semaphore::new(HELD_BYTES)),
    };
    let sender = Arc::new(Sender {
        cfg,
        otlp,
        standing,
        pace,
    });
    let shipper = Shipper {
        entries: received,
        sender,
    };
    (queue, shipper)
}

impl Shipper {
    /// Sends batch after batch, until all queues are dropped and everything in them was sent.
    pub(super) async fn run(mut self) {
        let mut sending = JoinSet::new();
        while let Some(batch) = self.next_batch().await {
            while sending.len() >= SENT_AT_ONCE {
                sending.join_next().await;
            }
            let sender = self.sender.clone();
            sending.spawn(async move { sender.send(batch).await });
        }
        while sending.join_next().await.is_some() {}
    }

    /// The next records: as many as a batch holds, or those of `BATCH_MAX_MS`.
    async fn next_batch(&mut self) -> Option<Vec<Queued>> {
        let first = self.entries.recv().await?;
        let cfg = &self.sender.cfg;
        let until = tokio::time::Instant::now() + Duration::from_millis(cfg.batch_max_ms);
        let mut bytes = first.bytes;
        let mut batch = vec![first];
        while batch.len() < cfg.batch_max_records && bytes < BATCH_MAX_BYTES {
            let Ok(Some(next)) = timeout_at(until, self.entries.recv()).await else {
                break;
            };
            bytes += next.bytes;
            batch.push(next);
        }
        Some(batch)
    }
}

impl Sender {
    /// Sends a batch until OneUptime took it or refused it for good, or the retry WAL keeps it.
    async fn send(&self, batch: Vec<Queued>) {
        let (entries, room): (Vec<_>, Vec<_>) = batch
            .into_iter()
            .map(|queued| (queued.entry, queued.room))
            .unzip();
        let count = entries.len();
        let payload = build_k8s_otlp_logs_payload(
            &self.cfg.cluster_name,
            &self.cfg.oneuptime_labels,
            entries,
        );
        while let Err(failure) = self.otlp.export_logs_or_spill(&payload, count as u64).await {
            let error = failure.error.to_string();
            warn!(error, count, "sending pod logs to OneUptime failed");
            self.standing.exports(Some(error));
            if failure.spilled {
                return;
            }
            sleep(self.pace.export_pause).await;
        }
        // A batch that was refused for good, for example for a key that is not valid any more,
        // is gone, but not without a word.
        self.standing.exports(self.otlp.last_error());
        drop(room);
    }
}
