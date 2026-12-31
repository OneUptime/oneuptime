//! THE WORKERS' BACKLOG FOR THE AUTOSCALER, as Node's
//! `AppQueueService.getQueueBacklogSize` counts it for `/metrics/queue-size`:
//! the jobs waiting or delayed on the queues this process works, never one a
//! worker holds, and none on the queues that insert into ClickHouse in bulk
//! (Telemetry, SessionReplay and AuditLogWrite) while ClickHouse pushes back.
//! More workers cannot store those faster then, and each would add inserts to
//! the ClickHouse refusing them.
//!
//! Whether ClickHouse pushes back is a key in Valkey, as Node's
//! `TelemetryInsertBackpressure` keeps it: whoever inserts telemetry sets it
//! for two minutes when ClickHouse refuses an insert for overload, or is out
//! of reach, twice in a row, and every process that scales on those queues
//! reads it.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ou_cache::CacheBackend;
use parking_lot::Mutex;

use crate::queues::QueueName;
use crate::{QueueBacklogProvider, WorkerError, WorkerQueueBackend};

pub use ou_telemetry::{is_clickhouse_pushing_back, TELEMETRY_INSERT_BACKPRESSURE_KEY};

/// The backlog of `queues` in `backend`, leaving out the queues that insert
/// into ClickHouse while `cache` says ClickHouse pushes back. The key is read
/// only when one of `queues` inserts into ClickHouse, and not at all without
/// a cache.
pub async fn backlog_of(
    backend: &dyn WorkerQueueBackend,
    queues: &[QueueName],
    cache: Option<&dyn CacheBackend>,
) -> Result<u64, WorkerError> {
    let inserts_into_clickhouse = queues
        .iter()
        .any(|queue| queue.is_clickhouse_insert_queue());
    let pushing_back = match cache {
        Some(cache) if inserts_into_clickhouse => is_clickhouse_pushing_back(cache).await,
        _ => false,
    };
    let mut total = 0_u64;
    for &queue in queues {
        if pushing_back && queue.is_clickhouse_insert_queue() {
            continue;
        }
        total = total.saturating_add(backend.backlog_size(queue).await?);
    }
    Ok(total)
}

/// Short-TTL in-memory cache window for [`WorkerQueueBacklog::backlog_size`] so rapid scrapes
/// of `/metrics/queue-size` or `/worker/metrics/queue-size` cannot amplify PostgreSQL load.
const BACKLOG_CACHE_TTL: Duration = Duration::from_secs(5);

/// The backlog `/worker/metrics/queue-size` and `/metrics/queue-size`
/// answer with: that of the queues this process works, on `backend`, as
/// [`backlog_of`] counts it.
pub struct WorkerQueueBacklog {
    backend: Arc<dyn WorkerQueueBackend>,
    queues: Vec<QueueName>,
    cache: Option<Arc<dyn CacheBackend>>,
    cached: Arc<Mutex<Option<(Instant, u64)>>>,
}

impl WorkerQueueBacklog {
    /// The backlog of `queues` on `backend`; `cache` is Valkey, where the
    /// key is, or `None` when there is none.
    pub fn new(
        backend: Arc<dyn WorkerQueueBackend>,
        queues: Vec<QueueName>,
        cache: Option<Arc<dyn CacheBackend>>,
    ) -> Self {
        Self {
            backend,
            queues,
            cache,
            cached: Arc::new(Mutex::new(None)),
        }
    }
}

impl fmt::Debug for WorkerQueueBacklog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerQueueBacklog")
            .field("queues", &self.queues)
            .field("has_cache", &self.cache.is_some())
            .finish()
    }
}

#[async_trait]
impl QueueBacklogProvider for WorkerQueueBacklog {
    async fn backlog_size(&self) -> Result<u64, WorkerError> {
        let now = Instant::now();
        if let Some((at, value)) = *self.cached.lock() {
            if now.saturating_duration_since(at) < BACKLOG_CACHE_TTL {
                return Ok(value);
            }
        }
        let value = backlog_of(self.backend.as_ref(), &self.queues, self.cache.as_deref()).await?;
        *self.cached.lock() = Some((Instant::now(), value));
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::InMemoryQueueBackend;
    use ou_cache::{CacheError, LocalCacheBackend};
    use ou_jobs::EnqueueJob;
    use parking_lot::Mutex;
    use serde_json::json;
    use std::time::Duration;

    /// A local cache that counts its reads, or one that does not answer.
    struct CountedCache {
        inner: LocalCacheBackend,
        reads: Mutex<usize>,
        fails: bool,
    }

    impl CountedCache {
        fn new(fails: bool) -> Self {
            Self {
                inner: LocalCacheBackend::new(10),
                reads: Mutex::new(0),
                fails,
            }
        }

        fn reads(&self) -> usize {
            *self.reads.lock()
        }
    }

    #[async_trait]
    impl CacheBackend for CountedCache {
        async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
            *self.reads.lock() += 1;
            if self.fails {
                return Err(CacheError::Backend("no answer".to_string()));
            }
            self.inner.get(key).await
        }

        async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
            self.inner.set(key, value, ttl).await
        }

        async fn delete(&self, key: &str) -> Result<(), CacheError> {
            self.inner.delete(key).await
        }
    }

    /// Says ClickHouse pushes back, as an inserting process does.
    async fn push_back(cache: &dyn CacheBackend) -> Result<(), CacheError> {
        cache
            .set(
                TELEMETRY_INSERT_BACKPRESSURE_KEY,
                "1765584000000".to_string(),
                Duration::from_secs(120),
            )
            .await
    }

    #[tokio::test]
    async fn the_queues_that_insert_into_clickhouse_wait_while_it_pushes_back(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let backend = Arc::new(InMemoryQueueBackend::new());
        for queue in ["Telemetry", "SessionReplay", "AuditLogWrite", "Worker"] {
            let _ = backend.enqueue(&EnqueueJob::new(queue, json!({}))).await?;
        }
        let every = [
            QueueName::Telemetry,
            QueueName::SessionReplay,
            QueueName::AuditLogWrite,
            QueueName::Worker,
        ];
        let cache = CountedCache::new(false);
        assert_eq!(backlog_of(backend.as_ref(), &every, Some(&cache)).await?, 4);
        push_back(&cache).await?;
        assert!(is_clickhouse_pushing_back(&cache).await);
        assert_eq!(backlog_of(backend.as_ref(), &every, Some(&cache)).await?, 1);
        assert_eq!(backlog_of(backend.as_ref(), &every, None).await?, 4);

        // Read only by a process that works a queue inserting into ClickHouse.
        let reads = cache.reads();
        assert_eq!(
            backlog_of(backend.as_ref(), &[QueueName::Worker], Some(&cache)).await?,
            1
        );
        assert_eq!(cache.reads(), reads);
        assert_eq!(backlog_of(backend.as_ref(), &every, Some(&cache)).await?, 1);
        assert_eq!(cache.reads(), reads + 1);

        // Once the key is gone, the queues that insert into ClickHouse count again.
        cache.delete(TELEMETRY_INSERT_BACKPRESSURE_KEY).await?;
        assert!(!is_clickhouse_pushing_back(&cache).await);
        assert_eq!(backlog_of(backend.as_ref(), &every, Some(&cache)).await?, 4);

        // A cache that does not answer: ClickHouse is not known to push back.
        let silent = CountedCache::new(true);
        assert!(!is_clickhouse_pushing_back(&silent).await);
        assert_eq!(
            backlog_of(backend.as_ref(), &every, Some(&silent)).await?,
            4
        );

        push_back(&cache).await?;
        let served = WorkerQueueBacklog::new(
            Arc::clone(&backend) as Arc<dyn WorkerQueueBackend>,
            every.to_vec(),
            Some(Arc::new(cache) as Arc<dyn CacheBackend>),
        );
        assert!(format!("{served:?}").contains("has_cache: true"));
        assert_eq!(served.backlog_size().await?, 1);
        Ok(())
    }
}
