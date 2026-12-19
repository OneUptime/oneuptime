//! What a global probe behind on its network devices needs to keep up, for
//! OneUptime Health (#14998; the Node release's
//! `GlobalProbesBehind.withDevicePollCapacity`, #11880): read as the probe's
//! own page reads it (`GET /probe/:id/device-poll-capacity`), from how many
//! polls its devices ask for a minute, how many it claimed a minute while
//! behind, and how many each of its copies may poll at once. A global probe
//! has no page in a project, so OneUptime Health's finding says it instead.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_admin::global_probes_behind::{DevicePollCapacity, DevicePollCapacitySource};
use ou_cache::CacheBackend;
use sqlx::PgPool;
use uuid::Uuid;

use crate::pg_store::PgCoreStore;
use crate::probe_valkey::compute_probe_device_poll_capacity;
use crate::state::MonitorStore;

/// The probe's page's reading, for OneUptime Health.
pub struct HealthDevicePollCapacity {
    store: PgCoreStore,
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for HealthDevicePollCapacity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HealthDevicePollCapacity")
            .field("has_cache", &self.cache.is_some())
            .finish_non_exhaustive()
    }
}

impl HealthDevicePollCapacity {
    /// Reads the probes and their devices from `pool`, and what they claimed
    /// a minute and their copies' reports from `cache`.
    pub fn new(pool: PgPool, cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self {
            store: PgCoreStore::new(pool),
            cache,
        }
    }
}

#[async_trait]
impl DevicePollCapacitySource for HealthDevicePollCapacity {
    async fn capacity(&self, probe_id: Uuid) -> Option<DevicePollCapacity> {
        let id = probe_id.to_string();
        let probe = match self.store.get_probe(&id).await {
            Ok(probe) => probe?,
            Err(err) => {
                tracing::debug!(error = %err, probe = %id, "OneUptime Health could not read the probe whose device polls are behind.");
                return None;
            }
        };
        let (device_count, polls_due_per_minute) = match self
            .store
            .get_probe_device_poll_demand(&probe.id)
            .await
        {
            Ok(demand) => demand,
            Err(err) => {
                tracing::debug!(error = %err, probe = %id, "OneUptime Health could not read the devices of a probe behind on them.");
                return None;
            }
        };
        let answer = compute_probe_device_poll_capacity(
            self.cache.as_ref(),
            &probe,
            device_count,
            polls_due_per_minute,
            Utc::now().timestamp_millis(),
        )
        .await;
        DevicePollCapacity::read(&answer)
    }
}
