//! The polls of network devices: a device that a save made due is polled within seconds, not at
//! its probe's next fallback poll, up to five minutes later (Node's `NetworkDeviceService`: its
//! `onCreateSuccess` and `makeDueNow`, #12300, #12511).

use crate::probe_pending_work::{self, feature};
use async_trait::async_trait;
use ou_cache::CacheBackend;
use ou_db_pg::{relation_id, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow};
use std::sync::Arc;
use uuid::Uuid;

/// The probes that poll some of these devices.
const PROBES_OF_POLLED_DEVICES_SQL: &str = r#"
    SELECT DISTINCT "probeId"::text
    FROM "NetworkDevice"
    WHERE "_id" = ANY($1) AND "deletedAt" IS NULL AND "probeId" IS NOT NULL
      AND "isPollingEnabled" = true
      AND ("monitoringMethod" IS NULL OR "monitoringMethod" <> 'Monitor')"#;

/// Tells probes of the devices that wait for them. Runs after the table's own hooks, which say
/// when a device is due.
#[derive(Clone, Default)]
pub struct NetworkDevicePollHooks {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for NetworkDevicePollHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkDevicePollHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl NetworkDevicePollHooks {
    /// The hooks, telling probes through `cache` (the server's Valkey) when there is one.
    pub fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self { cache }
    }

    /// Tells the probes that poll `devices`. Never fails: the devices are saved, and their probes
    /// ask by themselves later.
    async fn tell_probes_of(&self, ctx: HookContext<'_>, devices: &[Uuid]) {
        let (Some(cache), Some(pool)) = (&self.cache, ctx.service.primary_pool()) else {
            return;
        };
        let probes: Result<Vec<String>, sqlx::Error> =
            sqlx::query_scalar(PROBES_OF_POLLED_DEVICES_SQL)
                .bind(devices)
                .fetch_all(pool)
                .await;
        match probes {
            Ok(probes) => {
                for probe in probes {
                    probe_pending_work::mark_pending(
                        cache.as_ref(),
                        &probe,
                        feature::NETWORK_DEVICES,
                    )
                    .await;
                }
            }
            Err(error) => tracing::error!(
                "The probes of network devices {devices:?} were not told that they are due: {error}"
            ),
        }
    }
}

#[async_trait]
impl ModelHooks for NetworkDevicePollHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let device = created.get("_id").and_then(relation_id::read);
        if let Some(device) = device.and_then(|id| Uuid::parse_str(&id).ok()) {
            self.tell_probes_of(ctx, &[device]).await;
        }
        Ok(created)
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let update_by = &on_update.update_by;
        // A device that no longer follows a monitor is made due once the write is saved.
        let is_due = update_by.server_set_columns.contains_key("nextPollAt")
            || update_by.data.contains_key("monitoringMethod");
        if is_due && !updated_ids.is_empty() {
            self.tell_probes_of(ctx, updated_ids).await;
        }
        Ok(())
    }
}
