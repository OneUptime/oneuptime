//! Store traits, PostgreSQL persistence, pool assignment, and top-level
//! `XcpNgPoolEventsIngest` / `XcpNgProbeEvents` orchestration
//! (`Common/Server/Utils/XcpNg/XcpNgPoolEventsIngest.ts`, `XcpNgProbeEvents.ts`,
//! `Common/Server/Services/XcpNgResourceService.ts`, and
//! `Common/Server/Services/XcpNgPoolService.ts` at `9d77202ce4e`).

use crate::xcp_ng_events::pool_assignment::{
    decide_pool_assignment, is_pool_kept, ReportedXcpNgPool, XcpNgPoolAssignmentDecision,
    XcpNgPoolReadBy,
};
use crate::xcp_ng_events::processing::{
    process_pool_events, ColumnPatch, XcpNgFeedLine, XcpNgPoolEventColumns, XcpNgPoolEventsInput,
    XcpNgStoredPool, XcpNgStoredResource, XcpNgVmBackupUpdate, XcpNgVmIntervalUpdate,
};
use crate::xcp_ng_events::records::{
    build_derived_resource_metrics, build_event_resource_logs, XcpNgEventResource,
};
use crate::xcp_ng_events::types::{
    default_pool_name, normalize_pool_identifier, read_pool_event_state, short_identifier,
    XcpNgBackupWatermark, XcpNgEventSource, XcpNgEventsJobState, XcpNgEventsReport,
    XcpNgHostPatches, XcpNgPoolBackupJob, XcpNgPoolEventsJobState, XcpNgPoolEventsReport,
    XcpNgPoolMessage, XcpNgPoolState, XCP_NG_MAX_PATCHES_PER_HOST, XCP_NG_PATCH_CHECK_INTERVAL_MS,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::{find_table, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Postgres, QueryBuilder, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

const EVENT_WRITE_BATCH_SIZE: usize = 200;
const SHORT_TEXT_MAX_CHARS: usize = 100;
const LONG_TEXT_MAX_CHARS: usize = 500;

/// Pool reference passed to [`get_job_state`] and [`prepare_pool_events`]
/// (`XcpNgPoolEventsIngestPool`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XcpNgPoolEventsIngestPool {
    pub xcp_ng_pool_id: Uuid,
    pub pool_identifier: String,
}

/// Outcome returned by [`ingest_probe_events`] (`XcpNgProbeEventsOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XcpNgProbeEventsOutcome {
    pub record_count: usize,
    pub derived_pool_count: usize,
}

/// Storage abstraction used by [`get_job_state`], [`prepare_pool_events`], and
/// [`XcpNgPoolEventsPreparation::commit`] (`XcpNgPoolEventsStore`).
#[async_trait]
pub trait XcpNgPoolEventsStore: Send + Sync {
    async fn read_pools(
        &self,
        project_id: Uuid,
        xcp_ng_pool_ids: &[Uuid],
    ) -> Result<Vec<XcpNgStoredPool>, String>;

    async fn read_inventory(
        &self,
        project_id: Uuid,
        xcp_ng_pool_id: Uuid,
    ) -> Result<Vec<XcpNgStoredResource>, String>;

    async fn write_pool(
        &self,
        xcp_ng_pool_id: Uuid,
        columns: &XcpNgPoolEventColumns,
    ) -> Result<(), String>;

    async fn write_vm_backups(
        &self,
        project_id: Uuid,
        xcp_ng_pool_id: Uuid,
        updates: &[XcpNgVmBackupUpdate],
    ) -> Result<(), String>;

    async fn write_vm_intervals(
        &self,
        project_id: Uuid,
        xcp_ng_pool_id: Uuid,
        updates: &[XcpNgVmIntervalUpdate],
    ) -> Result<(), String>;

    async fn write_host_patches(
        &self,
        project_id: Uuid,
        xcp_ng_pool_id: Uuid,
        hosts: &[XcpNgHostPatches],
    ) -> Result<(), String>;

    async fn write_feed(
        &self,
        project_id: Uuid,
        xcp_ng_pool_id: Uuid,
        lines: &[XcpNgFeedLine],
    ) -> Result<(), String>;
}

/// Pool lookup abstraction (`XcpNgProbeEventsPools`).
#[async_trait]
pub trait XcpNgProbeEventsPools: Send + Sync {
    async fn find_for_connection(
        &self,
        project_id: Uuid,
        xcp_ng_connection_id: Uuid,
    ) -> Result<Vec<XcpNgPoolEventsIngestPool>, String>;

    async fn find_by_identifiers(
        &self,
        project_id: Uuid,
        pool_identifiers: &[String],
    ) -> Result<Vec<XcpNgPoolEventsIngestPool>, String>;
}

/// OTLP logs and derived metrics delivery sink (`XcpNgProbeEventsQueue`).
#[async_trait]
pub trait XcpNgProbeEventsQueue: Send + Sync {
    async fn queue_logs(&self, project_id: Uuid, resource_logs: &[Value]) -> Result<(), String>;

    async fn queue_metrics(
        &self,
        project_id: Uuid,
        resource_metrics: &[Value],
    ) -> Result<(), String>;
}

/// Input to [`prepare_pool_events`] (`XcpNgPoolEventsIngestInput`).
#[derive(Debug)]
pub struct XcpNgPoolEventsIngestInput<'a> {
    pub project_id: Uuid,
    pub source: XcpNgEventSource,
    pub pools: &'a [XcpNgPoolEventsIngestPool],
    pub events: Option<&'a XcpNgEventsReport>,
    pub xapi_messages: Option<&'a [XcpNgPoolMessage]>,
    pub xapi_messages_read: bool,
    pub xapi_pool_states: Option<&'a [XcpNgPoolState]>,
    pub xapi_cleared_message_ids: Option<&'a [String]>,
    pub xen_orchestra_name: Option<&'a str>,
    pub now: DateTime<Utc>,
}

/// Input to [`ingest_probe_events`].
#[derive(Debug)]
pub struct XcpNgProbeEventsIngestInput<'a> {
    pub project_id: Uuid,
    pub connection_type: XcpNgEventSource,
    pub connection_name: Option<&'a str>,
    pub events: Option<&'a XcpNgEventsReport>,
    pub xapi_messages: Option<&'a [XcpNgPoolMessage]>,
    pub xapi_pool_states: Option<&'a [XcpNgPoolState]>,
    pub xapi_cleared_message_ids: Option<&'a [String]>,
    pub pool_ids_to_keep: &'a HashSet<String>,
    pub now: DateTime<Utc>,
}

#[derive(Debug)]
struct PendingPoolWrite {
    project_id: Uuid,
    xcp_ng_pool_id: Uuid,
    columns: XcpNgPoolEventColumns,
    vm_backup_updates: Vec<XcpNgVmBackupUpdate>,
    vm_interval_updates: Vec<XcpNgVmIntervalUpdate>,
    host_patch_updates: Vec<XcpNgHostPatches>,
    feed: Vec<XcpNgFeedLine>,
}

/// Prepared OTLP payloads and deferred database commits (`XcpNgPoolEventsPreparation`).
#[derive(Debug)]
pub struct XcpNgPoolEventsPreparation {
    pub resource_logs: Vec<Value>,
    pub resource_metrics: Vec<Value>,
    pending_writes: Vec<PendingPoolWrite>,
}

impl XcpNgPoolEventsPreparation {
    /// Commits every prepared pool write to `store`. One pool's failed write is logged and
    /// leaves its watermark untouched so its events are read again on the next collection.
    pub async fn commit(self, store: &dyn XcpNgPoolEventsStore) {
        for write in self.pending_writes {
            if let Err(err) = commit_one_pool(store, &write).await {
                tracing::error!(
                    xcp_ng_pool_id = %write.xcp_ng_pool_id,
                    error = %err,
                    "Writing the events of an XCP-ng pool failed"
                );
            }
        }
    }
}

async fn commit_one_pool(
    store: &dyn XcpNgPoolEventsStore,
    write: &PendingPoolWrite,
) -> Result<(), String> {
    store
        .write_pool(write.xcp_ng_pool_id, &write.columns)
        .await?;
    if !write.vm_backup_updates.is_empty() {
        store
            .write_vm_backups(
                write.project_id,
                write.xcp_ng_pool_id,
                &write.vm_backup_updates,
            )
            .await?;
    }
    if !write.vm_interval_updates.is_empty() {
        store
            .write_vm_intervals(
                write.project_id,
                write.xcp_ng_pool_id,
                &write.vm_interval_updates,
            )
            .await?;
    }
    if !write.host_patch_updates.is_empty() {
        store
            .write_host_patches(
                write.project_id,
                write.xcp_ng_pool_id,
                &write.host_patch_updates,
            )
            .await?;
    }
    if !write.feed.is_empty() {
        store
            .write_feed(write.project_id, write.xcp_ng_pool_id, &write.feed)
            .await?;
    }
    Ok(())
}

/// Builds the next collection's [`XcpNgEventsJobState`] from stored pool rows
/// (`XcpNgPoolEventsIngest.getJobState`).
pub async fn get_job_state(
    project_id: Uuid,
    pools: &[XcpNgPoolEventsIngestPool],
    now: DateTime<Utc>,
    store: &dyn XcpNgPoolEventsStore,
) -> Result<XcpNgEventsJobState, String> {
    let pool_ids: Vec<Uuid> = pools.iter().map(|p| p.xcp_ng_pool_id).collect();
    let stored = store.read_pools(project_id, &pool_ids).await?;

    let mut job_pools: Vec<XcpNgPoolEventsJobState> = Vec::with_capacity(stored.len());
    let mut backup_watermark: Option<XcpNgBackupWatermark> = None;
    let mut check_patches = stored.is_empty();

    for pool in &stored {
        let state = read_pool_event_state(pool.event_state.as_ref());
        let open_message_ids: Vec<String> = state
            .open_messages
            .iter()
            .map(|open| open.id.clone())
            .collect();
        job_pools.push(XcpNgPoolEventsJobState {
            pool_id: pool.pool_identifier.clone(),
            message_watermark: state.message_watermark,
            open_message_ids,
        });

        if let Some(wm) = state.backup_watermark {
            let take = match &backup_watermark {
                None => true,
                Some(current) => wm.read_since > current.read_since,
            };
            if take {
                backup_watermark = Some(wm);
            }
        }

        let due_for_patches = match pool.patches_checked_at {
            None => true,
            Some(checked_at) => {
                now.timestamp_millis()
                    .saturating_sub(checked_at.timestamp_millis())
                    >= XCP_NG_PATCH_CHECK_INTERVAL_MS
            }
        };
        if due_for_patches {
            check_patches = true;
        }
    }

    Ok(XcpNgEventsJobState {
        pools: job_pools,
        backup_watermark,
        check_patches,
    })
}

/// Attaches `events` (`XcpNgEventsJobState`) to each claimed XCP-ng collection job JSON
/// (`XcpNgProbeEvents.attachEventsJobs`).
///
/// - Xen Orchestra connections without an `apiToken` are skipped (they read OpenMetrics only).
/// - XAPI connections always receive `events` so open alerts can be checked for clearance.
/// - A failed lookup is logged and leaves the job without `events` so metrics still run.
pub async fn attach_events_jobs(
    jobs: &mut [Value],
    project_id_by_connection_id: &HashMap<String, Uuid>,
    now: DateTime<Utc>,
    pools: &dyn XcpNgProbeEventsPools,
    store: &dyn XcpNgPoolEventsStore,
) {
    for job in jobs.iter_mut() {
        let Some(job_obj) = job.as_object_mut() else {
            continue;
        };
        let Some(conn_id_str) = job_obj
            .get("xcpNgConnectionId")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            continue;
        };
        let Some(&project_id) = project_id_by_connection_id.get(&conn_id_str) else {
            continue;
        };
        let conn_type = job_obj
            .get("connectionType")
            .and_then(Value::as_str)
            .unwrap_or("");
        let has_api_token = job_obj
            .get("apiToken")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());

        if conn_type == "XenOrchestra" && !has_api_token {
            continue;
        }

        let Ok(connection_uuid) = Uuid::parse_str(&conn_id_str) else {
            continue;
        };

        let result = async {
            let conn_pools = pools
                .find_for_connection(project_id, connection_uuid)
                .await?;
            get_job_state(project_id, &conn_pools, now, store).await
        }
        .await;

        match result {
            Ok(events_state) => match serde_json::to_value(events_state) {
                Ok(val) => {
                    job_obj.insert("events".to_string(), val);
                }
                Err(err) => {
                    tracing::error!(
                        xcp_ng_connection_id = %conn_id_str,
                        error = %err,
                        "Serializing XCP-ng events job state failed"
                    );
                }
            },
            Err(err) => {
                tracing::error!(
                    xcp_ng_connection_id = %conn_id_str,
                    error = %err,
                    "Reading where an XCP-ng connection's events stand failed"
                );
            }
        }
    }
}

/// Convenience wrapper attaching `events` job state directly against PostgreSQL.
pub async fn attach_events_jobs_pg(
    pool: &PgPool,
    jobs: &mut [Value],
    project_id_by_connection_id: &HashMap<String, Uuid>,
    now: DateTime<Utc>,
) {
    let pg_pools = PgXcpNgProbeEventsPools::new(pool.clone());
    let pg_store = PgXcpNgPoolEventsStore::new(pool.clone());
    attach_events_jobs(jobs, project_id_by_connection_id, now, &pg_pools, &pg_store).await;
}

fn find_pool_report<'a>(
    events: Option<&'a XcpNgEventsReport>,
    pool_identifier: &str,
) -> Option<&'a XcpNgPoolEventsReport> {
    events?
        .pools
        .iter()
        .find(|report| normalize_pool_identifier(&report.pool_id) == pool_identifier)
}

/// Prepares OTLP logs, derived metrics, and deferred database writes for a collection's events
/// (`XcpNgPoolEventsIngest.prepare`).
pub async fn prepare_pool_events(
    input: XcpNgPoolEventsIngestInput<'_>,
    store: &dyn XcpNgPoolEventsStore,
) -> Result<XcpNgPoolEventsPreparation, String> {
    let is_xo = input.source == XcpNgEventSource::XenOrchestra;

    let mut allowed: HashMap<String, Uuid> = HashMap::new();
    let mut pool_ids: Vec<Uuid> = Vec::new();
    for pool in input.pools {
        let normalized = normalize_pool_identifier(&pool.pool_identifier);
        if normalized.is_empty() {
            continue;
        }
        if allowed.insert(normalized, pool.xcp_ng_pool_id).is_none() {
            pool_ids.push(pool.xcp_ng_pool_id);
        }
    }

    let stored_pools = store.read_pools(input.project_id, &pool_ids).await?;

    let mut resource_logs: Vec<Value> = Vec::new();
    let mut resource_metrics: Vec<Value> = Vec::new();
    let mut pending_writes: Vec<PendingPoolWrite> = Vec::new();

    for pool in &stored_pools {
        if !allowed.contains_key(&pool.pool_identifier) {
            continue;
        }

        let pool_report = find_pool_report(input.events, &pool.pool_identifier);
        if is_xo
            && pool_report.is_none()
            && input.events.and_then(|e| e.backup_runs.as_ref()).is_none()
        {
            continue;
        }

        let Ok(xcp_ng_pool_id) = Uuid::parse_str(&pool.xcp_ng_pool_id) else {
            continue;
        };

        let inventory = store
            .read_inventory(input.project_id, xcp_ng_pool_id)
            .await?;

        let pool_state: Option<&XcpNgPoolState> = if is_xo {
            pool_report.and_then(|r| r.pool_state.as_ref())
        } else {
            input.xapi_pool_states.and_then(|states| {
                states
                    .iter()
                    .find(|s| normalize_pool_identifier(&s.pool_id) == pool.pool_identifier)
            })
        };

        let xapi_filtered_messages: Vec<XcpNgPoolMessage> = if is_xo {
            Vec::new()
        } else {
            input
                .xapi_messages
                .unwrap_or(&[])
                .iter()
                .filter(|m| normalize_pool_identifier(&m.pool_id) == pool.pool_identifier)
                .cloned()
                .collect()
        };

        let messages_slice: &[XcpNgPoolMessage] = if is_xo {
            pool_report.map(|r| r.messages.as_slice()).unwrap_or(&[])
        } else {
            &xapi_filtered_messages
        };

        let cleared_slice: &[String] = if is_xo {
            pool_report
                .map(|r| r.cleared_message_ids.as_slice())
                .unwrap_or(&[])
        } else {
            input.xapi_cleared_message_ids.unwrap_or(&[])
        };

        let messages_read = if is_xo {
            pool_report.is_some()
                && input
                    .events
                    .is_none_or(|e| e.problems.messages.as_deref().is_none_or(str::is_empty))
        } else {
            input.xapi_messages_read
        };

        let patches_checked = is_xo
            && input.events.is_some_and(|e| {
                e.host_patches.is_some()
                    || e.problems.patches.as_deref().is_some_and(|s| !s.is_empty())
            });

        let output = process_pool_events(XcpNgPoolEventsInput {
            now: input.now,
            source: input.source,
            pool,
            inventory: &inventory,
            pool_state,
            messages_read,
            messages: messages_slice,
            message_watermark: pool_report.and_then(|r| r.message_watermark.as_ref()),
            cleared_message_ids: cleared_slice,
            backup_runs: if is_xo {
                input.events.and_then(|e| e.backup_runs.as_deref())
            } else {
                None
            },
            backup_jobs: if is_xo {
                input.events.and_then(|e| e.backup_jobs.as_deref())
            } else {
                None
            },
            backup_watermark: if is_xo {
                input.events.and_then(|e| e.backup_watermark.as_ref())
            } else {
                None
            },
            host_patches: if is_xo {
                input.events.and_then(|e| e.host_patches.as_deref())
            } else {
                None
            },
            patches_checked,
            problems: input.events.map(|e| e.problems.clone()).unwrap_or_default(),
        });

        let resource = XcpNgEventResource {
            pool_identifier: pool.pool_identifier.clone(),
            reported_name: pool.reported_name.clone(),
            xen_orchestra_name: input
                .xen_orchestra_name
                .map(str::to_string)
                .or_else(|| pool.xen_orchestra_name.clone()),
        };

        if !output.records.is_empty() {
            resource_logs.push(build_event_resource_logs(&resource, output.records));
        }
        if let Some(metrics) = build_derived_resource_metrics(&resource, &output.derived) {
            resource_metrics.push(metrics);
        }

        pending_writes.push(PendingPoolWrite {
            project_id: input.project_id,
            xcp_ng_pool_id,
            columns: output.columns,
            vm_backup_updates: output.vm_backup_updates,
            vm_interval_updates: output.vm_interval_updates,
            host_patch_updates: output.host_patch_updates,
            feed: output.feed,
        });
    }

    Ok(XcpNgPoolEventsPreparation {
        resource_logs,
        resource_metrics,
        pending_writes,
    })
}

/// Top-level `XcpNgProbeEvents.ingest`: prepares logs and derived metrics, queues them FIRST,
/// and commits pool columns/watermarks/inventory/feeds ONLY after queuing succeeds.
pub async fn ingest_probe_events(
    input: XcpNgProbeEventsIngestInput<'_>,
    queue: &dyn XcpNgProbeEventsQueue,
    pools_lookup: &dyn XcpNgProbeEventsPools,
    store: &dyn XcpNgPoolEventsStore,
) -> Result<XcpNgProbeEventsOutcome, String> {
    let mut outcome = XcpNgProbeEventsOutcome::default();
    let is_xo = input.connection_type == XcpNgEventSource::XenOrchestra;

    if is_xo && input.events.is_none() {
        return Ok(outcome);
    }

    let kept: Vec<String> = input.pool_ids_to_keep.iter().cloned().collect();
    let pools = pools_lookup
        .find_by_identifiers(input.project_id, &kept)
        .await?;
    if pools.is_empty() {
        return Ok(outcome);
    }

    let preparation = prepare_pool_events(
        XcpNgPoolEventsIngestInput {
            project_id: input.project_id,
            source: input.connection_type,
            pools: &pools,
            events: if is_xo { input.events } else { None },
            xapi_messages: if is_xo { None } else { input.xapi_messages },
            xapi_messages_read: !is_xo && input.xapi_messages.is_some(),
            xapi_pool_states: if is_xo { None } else { input.xapi_pool_states },
            xapi_cleared_message_ids: if is_xo {
                None
            } else {
                input.xapi_cleared_message_ids
            },
            xen_orchestra_name: if is_xo { input.connection_name } else { None },
            now: input.now,
        },
        store,
    )
    .await?;

    for resource_log in &preparation.resource_logs {
        if let Some(scopes) = resource_log.get("scopeLogs").and_then(Value::as_array) {
            for scope in scopes {
                if let Some(recs) = scope.get("logRecords").and_then(Value::as_array) {
                    outcome.record_count += recs.len();
                }
            }
        }
    }
    outcome.derived_pool_count = preparation.resource_metrics.len();

    if !preparation.resource_logs.is_empty() {
        queue
            .queue_logs(input.project_id, &preparation.resource_logs)
            .await?;
    }
    if !preparation.resource_metrics.is_empty() {
        queue
            .queue_metrics(input.project_id, &preparation.resource_metrics)
            .await?;
    }

    preparation.commit(store).await;
    Ok(outcome)
}

/// Collapses multiple VM backup updates in a single read to one row per VM: the newest run's
/// `lastBackup*` fields and the newest `lastSuccessfulBackupAt` across all runs
/// (`collapseXcpNgVmBackupUpdates`).
pub fn collapse_vm_backup_updates(updates: &[XcpNgVmBackupUpdate]) -> Vec<XcpNgVmBackupUpdate> {
    let mut by_vm: BTreeMap<String, XcpNgVmBackupUpdate> = BTreeMap::new();

    for update in updates {
        let vm_id = update.vm_id.to_ascii_lowercase();
        match by_vm.get_mut(&vm_id) {
            None => {
                let mut cloned = update.clone();
                cloned.vm_id = vm_id.clone();
                by_vm.insert(vm_id, cloned);
            }
            Some(known) => {
                let best_success = match (
                    known.last_successful_backup_at,
                    update.last_successful_backup_at,
                ) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
                if update.last_backup_at >= known.last_backup_at {
                    let mut next = update.clone();
                    next.vm_id = vm_id;
                    next.last_successful_backup_at = best_success;
                    *known = next;
                } else {
                    known.last_successful_backup_at = best_success;
                }
            }
        }
    }

    by_vm.into_values().collect()
}

fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// PostgreSQL implementation of [`XcpNgProbeEventsPools`].
#[derive(Debug, Clone)]
pub struct PgXcpNgProbeEventsPools {
    pool: PgPool,
}

impl PgXcpNgProbeEventsPools {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl XcpNgProbeEventsPools for PgXcpNgProbeEventsPools {
    async fn find_for_connection(
        &self,
        project_id: Uuid,
        xcp_ng_connection_id: Uuid,
    ) -> Result<Vec<XcpNgPoolEventsIngestPool>, String> {
        let rows = sqlx::query(
            r#"SELECT "_id", "poolIdentifier"
               FROM "XcpNgPool"
               WHERE "projectId" = $1
                 AND "xcpNgConnectionId" = $2
                 AND "collectionMethod" = 'Probe'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(xcp_ng_connection_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        let mut result = Vec::with_capacity(rows.len());
        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
            let ident: String = row.try_get("poolIdentifier").map_err(|e| e.to_string())?;
            let normalized = normalize_pool_identifier(&ident);
            if !normalized.is_empty() {
                result.push(XcpNgPoolEventsIngestPool {
                    xcp_ng_pool_id: id,
                    pool_identifier: normalized,
                });
            }
        }
        Ok(result)
    }

    async fn find_by_identifiers(
        &self,
        project_id: Uuid,
        pool_identifiers: &[String],
    ) -> Result<Vec<XcpNgPoolEventsIngestPool>, String> {
        let normalized: Vec<String> = pool_identifiers
            .iter()
            .map(|s| normalize_pool_identifier(s))
            .filter(|s| !s.is_empty())
            .collect();
        if normalized.is_empty() {
            return Ok(Vec::new());
        }

        let rows = sqlx::query(
            r#"SELECT "_id", "poolIdentifier"
               FROM "XcpNgPool"
               WHERE "projectId" = $1
                 AND LOWER("poolIdentifier") = ANY($2::text[])
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&normalized)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        let mut result = Vec::with_capacity(rows.len());
        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
            let ident: String = row.try_get("poolIdentifier").map_err(|e| e.to_string())?;
            let norm = normalize_pool_identifier(&ident);
            if !norm.is_empty() {
                result.push(XcpNgPoolEventsIngestPool {
                    xcp_ng_pool_id: id,
                    pool_identifier: norm,
                });
            }
        }
        Ok(result)
    }
}

/// PostgreSQL implementation of [`XcpNgPoolEventsStore`].
#[derive(Debug, Clone)]
pub struct PgXcpNgPoolEventsStore {
    pool: PgPool,
}

impl PgXcpNgPoolEventsStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl XcpNgPoolEventsStore for PgXcpNgPoolEventsStore {
    async fn read_pools(
        &self,
        project_id: Uuid,
        xcp_ng_pool_ids: &[Uuid],
    ) -> Result<Vec<XcpNgStoredPool>, String> {
        if xcp_ng_pool_ids.is_empty() {
            return Ok(Vec::new());
        }

        let rows = sqlx::query(
            r#"SELECT "_id", "poolIdentifier", "name", "reportedName", "xenOrchestraName",
                      "isHaEnabled", "haHostFailuresToTolerate", "haPlanExistsFor",
                      "isHaOvercommitted", "masterHostExternalId", "backupJobs",
                      "eventState", "patchesCheckedAt"
               FROM "XcpNgPool"
               WHERE "projectId" = $1
                 AND "_id" = ANY($2::uuid[])
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(xcp_ng_pool_ids)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        let mut pools = Vec::with_capacity(rows.len());
        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
            let raw_ident: String = row.try_get("poolIdentifier").map_err(|e| e.to_string())?;
            let pool_identifier = normalize_pool_identifier(&raw_ident);
            if pool_identifier.is_empty() {
                continue;
            }
            let name: Option<String> = row.try_get("name").map_err(|e| e.to_string())?;
            let backup_jobs_val: Option<Value> =
                row.try_get("backupJobs").map_err(|e| e.to_string())?;
            let backup_jobs = backup_jobs_val
                .and_then(|val| serde_json::from_value::<Vec<XcpNgPoolBackupJob>>(val).ok());
            let ftt: Option<i32> = row
                .try_get("haHostFailuresToTolerate")
                .map_err(|e| e.to_string())?;
            let plan: Option<i32> = row.try_get("haPlanExistsFor").map_err(|e| e.to_string())?;

            pools.push(XcpNgStoredPool {
                xcp_ng_pool_id: id.to_string(),
                name: name
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| raw_ident.clone()),
                pool_identifier,
                reported_name: row.try_get("reportedName").map_err(|e| e.to_string())?,
                xen_orchestra_name: row.try_get("xenOrchestraName").map_err(|e| e.to_string())?,
                is_ha_enabled: row.try_get("isHaEnabled").map_err(|e| e.to_string())?,
                ha_host_failures_to_tolerate: ftt.map(i64::from),
                ha_plan_exists_for: plan.map(i64::from),
                is_ha_overcommitted: row
                    .try_get("isHaOvercommitted")
                    .map_err(|e| e.to_string())?,
                master_host_external_id: row
                    .try_get("masterHostExternalId")
                    .map_err(|e| e.to_string())?,
                backup_jobs,
                event_state: row.try_get("eventState").map_err(|e| e.to_string())?,
                patches_checked_at: row.try_get("patchesCheckedAt").map_err(|e| e.to_string())?,
            });
        }
        Ok(pools)
    }

    async fn read_inventory(
        &self,
        project_id: Uuid,
        xcp_ng_pool_id: Uuid,
    ) -> Result<Vec<XcpNgStoredResource>, String> {
        let rows = sqlx::query(
            r#"SELECT "kind", "externalId", "name", "isUp", "isEnabled",
                      "isControlDomain", "lastSuccessfulBackupAt",
                      "backupIntervalSeconds", "missingPatchCount"
               FROM "XcpNgResource"
               WHERE "projectId" = $1
                 AND "xcpNgPoolId" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(xcp_ng_pool_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        let mut resources = Vec::with_capacity(rows.len());
        for row in rows {
            let kind: String = row.try_get("kind").map_err(|e| e.to_string())?;
            let external_id: String = row.try_get("externalId").map_err(|e| e.to_string())?;
            let interval: Option<i32> = row
                .try_get("backupIntervalSeconds")
                .map_err(|e| e.to_string())?;
            let patches: Option<i32> = row
                .try_get("missingPatchCount")
                .map_err(|e| e.to_string())?;
            resources.push(XcpNgStoredResource {
                kind,
                external_id: external_id.to_ascii_lowercase(),
                name: row.try_get("name").map_err(|e| e.to_string())?,
                is_up: row.try_get("isUp").map_err(|e| e.to_string())?,
                is_enabled: row.try_get("isEnabled").map_err(|e| e.to_string())?,
                is_control_domain: row.try_get("isControlDomain").map_err(|e| e.to_string())?,
                last_successful_backup_at: row
                    .try_get("lastSuccessfulBackupAt")
                    .map_err(|e| e.to_string())?,
                backup_interval_seconds: interval.map(i64::from),
                missing_patch_count: patches.map(i64::from),
            });
        }
        Ok(resources)
    }

    async fn write_pool(
        &self,
        xcp_ng_pool_id: Uuid,
        columns: &XcpNgPoolEventColumns,
    ) -> Result<(), String> {
        let status_json =
            serde_json::to_value(&columns.event_read_status).map_err(|e| e.to_string())?;
        let state_json = serde_json::to_value(&columns.event_state).map_err(|e| e.to_string())?;

        let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(r#"UPDATE "XcpNgPool" SET "#);
        let mut sep = qb.separated(", ");

        sep.push(r#""eventReadStatus" = "#)
            .push_bind_unseparated(status_json);
        sep.push(r#""eventState" = "#)
            .push_bind_unseparated(state_json);

        if let ColumnPatch::Set(val) = columns.is_ha_enabled {
            sep.push(r#""isHaEnabled" = "#).push_bind_unseparated(val);
        }
        if let ColumnPatch::Set(val) = columns.ha_host_failures_to_tolerate {
            let clamped =
                val.map(|v| i32::try_from(v.clamp(0, i64::from(i32::MAX))).unwrap_or(i32::MAX));
            sep.push(r#""haHostFailuresToTolerate" = "#)
                .push_bind_unseparated(clamped);
        }
        if let ColumnPatch::Set(val) = columns.ha_plan_exists_for {
            let clamped =
                val.map(|v| i32::try_from(v.clamp(0, i64::from(i32::MAX))).unwrap_or(i32::MAX));
            sep.push(r#""haPlanExistsFor" = "#)
                .push_bind_unseparated(clamped);
        }
        if let ColumnPatch::Set(val) = columns.is_ha_overcommitted {
            sep.push(r#""isHaOvercommitted" = "#)
                .push_bind_unseparated(val);
        }
        if let ColumnPatch::Set(ref val) = columns.master_host_external_id {
            let clipped = val
                .as_deref()
                .map(|s| truncate_chars(s, SHORT_TEXT_MAX_CHARS));
            sep.push(r#""masterHostExternalId" = "#)
                .push_bind_unseparated(clipped);
        }
        if let ColumnPatch::Set(val) = columns.events_read_at {
            sep.push(r#""eventsReadAt" = "#).push_bind_unseparated(val);
        }
        if let ColumnPatch::Set(val) = columns.backups_read_at {
            sep.push(r#""backupsReadAt" = "#).push_bind_unseparated(val);
        }
        if let ColumnPatch::Set(val) = columns.patches_checked_at {
            sep.push(r#""patchesCheckedAt" = "#)
                .push_bind_unseparated(val);
        }
        if let ColumnPatch::Set(ref val) = columns.backup_jobs {
            let jobs_json = serde_json::to_value(val).map_err(|e| e.to_string())?;
            sep.push(r#""backupJobs" = "#)
                .push_bind_unseparated(jobs_json);
        }

        // Hook-free and skipUpdateDateColumn: intentionally do NOT update "updatedAt".
        qb.push(r#" WHERE "_id" = "#).push_bind(xcp_ng_pool_id);
        qb.build()
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn write_vm_backups(
        &self,
        project_id: Uuid,
        xcp_ng_pool_id: Uuid,
        updates: &[XcpNgVmBackupUpdate],
    ) -> Result<(), String> {
        let collapsed = collapse_vm_backup_updates(updates);
        if collapsed.is_empty() {
            return Ok(());
        }

        // 1. Update lastBackup* where incoming timestamp >= existing.
        for batch in collapsed.chunks(EVENT_WRITE_BATCH_SIZE) {
            let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
                r#"UPDATE "XcpNgResource" AS r SET
                    "lastBackupAt" = v."lastBackupAt",
                    "lastBackupStatus" = v."lastBackupStatus",
                    "lastBackupJobName" = v."lastBackupJobName",
                    "lastBackupError" = v."lastBackupError",
                    "lastBackupBytes" = v."lastBackupBytes",
                    "updatedAt" = now()
                   FROM (VALUES "#,
            );
            let mut sep = qb.separated(", ");
            for update in batch {
                let status =
                    truncate_chars(update.last_backup_status.as_str(), SHORT_TEXT_MAX_CHARS);
                let job_name = truncate_chars(&update.last_backup_job_name, SHORT_TEXT_MAX_CHARS);
                let error = update
                    .last_backup_error
                    .as_deref()
                    .map(|s| truncate_chars(s, LONG_TEXT_MAX_CHARS));
                let bytes = update.last_backup_bytes.map(|b| b.max(0));
                sep.push("(")
                    .push_bind_unseparated(update.vm_id.to_ascii_lowercase())
                    .push_unseparated("::text, ")
                    .push_bind_unseparated(update.last_backup_at)
                    .push_unseparated("::timestamptz, ")
                    .push_bind_unseparated(status)
                    .push_unseparated("::text, ")
                    .push_bind_unseparated(job_name)
                    .push_unseparated("::text, ")
                    .push_bind_unseparated(error)
                    .push_unseparated("::text, ")
                    .push_bind_unseparated(bytes)
                    .push_unseparated("::bigint)");
            }
            qb.push(
                r#") AS v("externalId", "lastBackupAt", "lastBackupStatus", "lastBackupJobName", "lastBackupError", "lastBackupBytes")
                   WHERE r."projectId" = "#,
            )
            .push_bind(project_id)
            .push(r#" AND r."xcpNgPoolId" = "#)
            .push_bind(xcp_ng_pool_id)
            .push(
                r#" AND r."kind" = 'VM'
                    AND r."externalId" = v."externalId"
                    AND r."deletedAt" IS NULL
                    AND (r."lastBackupAt" IS NULL OR r."lastBackupAt" <= v."lastBackupAt")"#,
            );
            qb.build()
                .execute(&self.pool)
                .await
                .map_err(|e| e.to_string())?;
        }

        // 2. Advance lastSuccessfulBackupAt monotonically via GREATEST.
        let successes: Vec<&XcpNgVmBackupUpdate> = collapsed
            .iter()
            .filter(|u| u.last_successful_backup_at.is_some())
            .collect();
        for batch in successes.chunks(EVENT_WRITE_BATCH_SIZE) {
            let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
                r#"UPDATE "XcpNgResource" AS r SET
                    "lastSuccessfulBackupAt" = GREATEST(r."lastSuccessfulBackupAt", v."at"),
                    "updatedAt" = now()
                   FROM (VALUES "#,
            );
            let mut sep = qb.separated(", ");
            for update in batch {
                if let Some(success_at) = update.last_successful_backup_at {
                    sep.push("(")
                        .push_bind_unseparated(update.vm_id.to_ascii_lowercase())
                        .push_unseparated("::text, ")
                        .push_bind_unseparated(success_at)
                        .push_unseparated("::timestamptz)");
                }
            }
            qb.push(r#") AS v("externalId", "at") WHERE r."projectId" = "#)
                .push_bind(project_id)
                .push(r#" AND r."xcpNgPoolId" = "#)
                .push_bind(xcp_ng_pool_id)
                .push(
                    r#" AND r."kind" = 'VM'
                        AND r."externalId" = v."externalId"
                        AND r."deletedAt" IS NULL"#,
                );
            qb.build()
                .execute(&self.pool)
                .await
                .map_err(|e| e.to_string())?;
        }

        Ok(())
    }

    async fn write_vm_intervals(
        &self,
        project_id: Uuid,
        xcp_ng_pool_id: Uuid,
        updates: &[XcpNgVmIntervalUpdate],
    ) -> Result<(), String> {
        if updates.is_empty() {
            return Ok(());
        }

        for batch in updates.chunks(EVENT_WRITE_BATCH_SIZE) {
            let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
                r#"UPDATE "XcpNgResource" AS r SET
                    "backupIntervalSeconds" = v."intervalSeconds",
                    "updatedAt" = now()
                   FROM (VALUES "#,
            );
            let mut sep = qb.separated(", ");
            for update in batch {
                let interval = update
                    .interval_seconds
                    .map(|s| i32::try_from(s.clamp(0, i64::from(i32::MAX))).unwrap_or(i32::MAX));
                sep.push("(")
                    .push_bind_unseparated(update.vm_id.to_ascii_lowercase())
                    .push_unseparated("::text, ")
                    .push_bind_unseparated(interval)
                    .push_unseparated("::integer)");
            }
            qb.push(r#") AS v("externalId", "intervalSeconds") WHERE r."projectId" = "#)
                .push_bind(project_id)
                .push(r#" AND r."xcpNgPoolId" = "#)
                .push_bind(xcp_ng_pool_id)
                .push(
                    r#" AND r."kind" = 'VM'
                        AND r."externalId" = v."externalId"
                        AND r."deletedAt" IS NULL"#,
                );
            qb.build()
                .execute(&self.pool)
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    async fn write_host_patches(
        &self,
        project_id: Uuid,
        xcp_ng_pool_id: Uuid,
        hosts: &[XcpNgHostPatches],
    ) -> Result<(), String> {
        if hosts.is_empty() {
            return Ok(());
        }

        for batch in hosts.chunks(EVENT_WRITE_BATCH_SIZE) {
            let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
                r#"UPDATE "XcpNgResource" AS r SET
                    "missingPatchCount" = v."count",
                    "missingPatches" = v."patches",
                    "updatedAt" = now()
                   FROM (VALUES "#,
            );
            let mut sep = qb.separated(", ");
            for host in batch {
                let count = i32::try_from(host.patch_count.clamp(0, i64::from(i32::MAX)))
                    .unwrap_or(i32::MAX);
                let capped = &host.patches[..host.patches.len().min(XCP_NG_MAX_PATCHES_PER_HOST)];
                let patches_json = serde_json::to_value(capped).map_err(|e| e.to_string())?;
                sep.push("(")
                    .push_bind_unseparated(host.host_id.to_ascii_lowercase())
                    .push_unseparated("::text, ")
                    .push_bind_unseparated(count)
                    .push_unseparated("::integer, ")
                    .push_bind_unseparated(patches_json)
                    .push_unseparated("::jsonb)");
            }
            qb.push(r#") AS v("externalId", "count", "patches") WHERE r."projectId" = "#)
                .push_bind(project_id)
                .push(r#" AND r."xcpNgPoolId" = "#)
                .push_bind(xcp_ng_pool_id)
                .push(
                    r#" AND r."kind" = 'Host'
                        AND r."externalId" = v."externalId"
                        AND r."deletedAt" IS NULL"#,
                );
            qb.build()
                .execute(&self.pool)
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    async fn write_feed(
        &self,
        project_id: Uuid,
        xcp_ng_pool_id: Uuid,
        lines: &[XcpNgFeedLine],
    ) -> Result<(), String> {
        for line in lines {
            if let Err(err) = sqlx::query(
                r#"INSERT INTO "XcpNgPoolFeed"
                     ("projectId", "xcpNgPoolId", "xcpNgPoolFeedEventType",
                      "displayColor", "feedInfoInMarkdown", "postedAt",
                      "version", "createdByActorType")
                   VALUES ($1, $2, $3, $4, $5, $6, 1, 'System')"#,
            )
            .bind(project_id)
            .bind(xcp_ng_pool_id)
            .bind(line.event_type)
            .bind(line.color)
            .bind(&line.markdown)
            .bind(line.posted_at)
            .execute(&self.pool)
            .await
            {
                // Matches XcpNgPoolFeedService: a feed error never fails what it describes.
                tracing::error!(
                    project_id = %project_id,
                    xcp_ng_pool_id = %xcp_ng_pool_id,
                    error = %err,
                    "Error creating XCP-ng pool feed item"
                );
            }
        }
        Ok(())
    }
}

/// Result of [`assign_pools_to_connection_pg`] (`XcpNgPoolService.assignPoolsToConnection`).
#[derive(Debug, Default)]
pub struct PoolAssignmentResult {
    pub pool_ids_to_keep: HashSet<String>,
    pub warnings: Vec<String>,
}

async fn find_unused_pool_name(
    pool: &PgPool,
    project_id: Uuid,
    desired: &str,
    pool_identifier: &str,
) -> Result<String, String> {
    let taken: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "XcpNgPool"
               WHERE "projectId" = $1
                 AND LOWER("name") = LOWER($2)
                 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .bind(desired)
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;

    if !taken {
        Ok(desired.to_string())
    } else {
        Ok(format!("{desired} ({})", short_identifier(pool_identifier)))
    }
}

/// Assigns reported pools to an XCP-ng probe connection: creates unseen pools, takes over
/// agent-collected or unowned pools, keeps owned pools, and warns on pools owned by another
/// connection or explicitly switched back to the XCP-ng Agent
/// (`XcpNgPoolService.assignPoolsToConnection`).
pub async fn assign_pools_to_connection_pg(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    connection_id: Uuid,
    connection_name: &str,
    connection_type: XcpNgEventSource,
    reported_pools: &[ReportedXcpNgPool],
) -> Result<PoolAssignmentResult, String> {
    let mut result = PoolAssignmentResult::default();
    let mut reported: BTreeMap<String, Option<String>> = BTreeMap::new();
    for entry in reported_pools {
        let ident = normalize_pool_identifier(&entry.pool_identifier);
        if !ident.is_empty() && !reported.contains_key(&ident) {
            reported.insert(ident, entry.reported_name.clone());
        }
    }
    if reported.is_empty() {
        return Ok(result);
    }

    let idents: Vec<String> = reported.keys().cloned().collect();
    let existing_rows = sqlx::query(
        r#"SELECT p."_id", p."name", p."poolIdentifier", p."collectionMethod",
                  p."xcpNgConnectionId", c."name" AS "connectionName"
           FROM "XcpNgPool" p
           LEFT JOIN "XcpNgConnection" c ON c."_id" = p."xcpNgConnectionId"
           WHERE p."projectId" = $1
             AND LOWER(p."poolIdentifier") = ANY($2::text[])
             AND p."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&idents)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    struct ExistingPoolRow {
        id: Uuid,
        name: String,
        collection_method: Option<String>,
        xcp_ng_connection_id: Option<String>,
        other_connection_name: Option<String>,
    }

    let mut by_ident: HashMap<String, ExistingPoolRow> = HashMap::new();
    for row in existing_rows {
        let id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
        let name: String = row.try_get("name").map_err(|e| e.to_string())?;
        let pool_ident: String = row.try_get("poolIdentifier").map_err(|e| e.to_string())?;
        let collection_method: Option<String> =
            row.try_get("collectionMethod").map_err(|e| e.to_string())?;
        let conn_uuid: Option<Uuid> = row
            .try_get("xcpNgConnectionId")
            .map_err(|e| e.to_string())?;
        let other_connection_name: Option<String> =
            row.try_get("connectionName").map_err(|e| e.to_string())?;
        by_ident.insert(
            normalize_pool_identifier(&pool_ident),
            ExistingPoolRow {
                id,
                name,
                collection_method,
                xcp_ng_connection_id: conn_uuid.map(|u| u.to_string()),
                other_connection_name,
            },
        );
    }

    let Some(pool_table) = find_table("XcpNgPool") else {
        return Err("the schema has no table XcpNgPool".to_string());
    };
    let root_props = InteractionProps::root();
    let conn_id_str = connection_id.to_string();
    let is_xo = connection_type == XcpNgEventSource::XenOrchestra;

    for (pool_identifier, reported_name) in reported {
        let existing = by_ident.get(&pool_identifier);
        let decision = decide_pool_assignment(
            existing.map(|p| XcpNgPoolReadBy {
                collection_method: p.collection_method.as_deref(),
                xcp_ng_connection_id: p.xcp_ng_connection_id.as_deref(),
            }),
            &conn_id_str,
        );

        let write_result: Result<(), String> = match decision {
            XcpNgPoolAssignmentDecision::Create => {
                let desired = default_pool_name(reported_name.as_deref(), &pool_identifier);
                let unused_name =
                    find_unused_pool_name(pool, project_id, &desired, &pool_identifier).await?;
                let mut data = Map::new();
                data.insert("projectId".to_string(), json!(project_id.to_string()));
                data.insert("poolIdentifier".to_string(), json!(pool_identifier));
                data.insert(
                    "name".to_string(),
                    json!(truncate_chars(&unused_name, SHORT_TEXT_MAX_CHARS)),
                );
                data.insert("collectionMethod".to_string(), json!("Probe"));
                data.insert("xcpNgConnectionId".to_string(), json!(conn_id_str));
                if let Some(rname) = reported_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    data.insert(
                        "reportedName".to_string(),
                        json!(truncate_chars(rname, SHORT_TEXT_MAX_CHARS)),
                    );
                }
                if is_xo && !connection_name.trim().is_empty() {
                    data.insert(
                        "xenOrchestraName".to_string(),
                        json!(truncate_chars(connection_name.trim(), SHORT_TEXT_MAX_CHARS)),
                    );
                }
                match service.create(pool_table, data, &root_props, vec![]).await {
                    Ok(_) => Ok(()),
                    Err(err) => {
                        // Tolerate concurrent insert race on (projectId, poolIdentifier).
                        let raced: bool = sqlx::query_scalar(
                            r#"SELECT EXISTS(
                                   SELECT 1 FROM "XcpNgPool"
                                   WHERE "projectId" = $1
                                     AND LOWER("poolIdentifier") = $2
                                     AND "deletedAt" IS NULL
                               )"#,
                        )
                        .bind(project_id)
                        .bind(&pool_identifier)
                        .fetch_one(pool)
                        .await
                        .unwrap_or(false);
                        if raced {
                            Ok(())
                        } else {
                            Err(err.to_string())
                        }
                    }
                }
            }
            XcpNgPoolAssignmentDecision::TakeOver => {
                if let Some(existing_row) = existing {
                    let mut data = Map::new();
                    data.insert("collectionMethod".to_string(), json!("Probe"));
                    data.insert("xcpNgConnectionId".to_string(), json!(conn_id_str));
                    data.insert("agentVersion".to_string(), Value::Null);
                    if !is_xo {
                        data.insert("xenOrchestraName".to_string(), Value::Null);
                    }
                    service
                        .update_one_by_id(pool_table, existing_row.id, data, None, &root_props)
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                } else {
                    Ok(())
                }
            }
            XcpNgPoolAssignmentDecision::Keep => Ok(()),
            XcpNgPoolAssignmentDecision::LeaveToAgent => {
                let label = existing
                    .map(|p| p.name.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&pool_identifier);
                result.warnings.push(format!(
                    "{label} was switched back to the XCP-ng Agent on its Settings, so this connection leaves it to the agent."
                ));
                Ok(())
            }
            XcpNgPoolAssignmentDecision::LeaveToOtherConnection => {
                let label = existing
                    .map(|p| p.name.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&pool_identifier);
                let other = existing
                    .and_then(|p| p.other_connection_name.as_deref())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("another connection");
                result.warnings.push(format!(
                    "{label} is read through {other}, so this connection leaves it alone."
                ));
                Ok(())
            }
        };

        if let Err(err) = write_result {
            tracing::error!(
                pool_identifier = %pool_identifier,
                xcp_ng_connection_id = %connection_id,
                error = %err,
                "Could not assign XCP-ng pool to connection"
            );
            continue;
        }

        if is_pool_kept(decision) {
            result.pool_ids_to_keep.insert(pool_identifier);
        }
    }

    Ok(result)
}

/// Returns the subset of `pool_identifiers` currently read by `xcp_ng_connection_id`
/// (`decide_pool_assignment == Keep`), without creating or taking over any pool
/// (`XcpNgPoolService.findPoolIdentifiersReadByConnection`).
pub async fn find_pool_identifiers_read_by_connection_pg(
    pool: &PgPool,
    project_id: Uuid,
    xcp_ng_connection_id: Uuid,
    pool_identifiers: &[String],
) -> Result<HashSet<String>, String> {
    let named: Vec<String> = pool_identifiers
        .iter()
        .map(|s| normalize_pool_identifier(s))
        .filter(|s| !s.is_empty())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if named.is_empty() {
        return Ok(HashSet::new());
    }

    let rows = sqlx::query(
        r#"SELECT "poolIdentifier", "collectionMethod", "xcpNgConnectionId"
           FROM "XcpNgPool"
           WHERE "projectId" = $1
             AND LOWER("poolIdentifier") = ANY($2::text[])
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&named)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let conn_id_str = xcp_ng_connection_id.to_string();
    let mut kept = HashSet::new();
    for row in rows {
        let pool_ident: String = row.try_get("poolIdentifier").map_err(|e| e.to_string())?;
        let method: Option<String> = row.try_get("collectionMethod").map_err(|e| e.to_string())?;
        let conn_uuid: Option<Uuid> = row
            .try_get("xcpNgConnectionId")
            .map_err(|e| e.to_string())?;
        let conn_str = conn_uuid.map(|u| u.to_string());
        let decision = decide_pool_assignment(
            Some(XcpNgPoolReadBy {
                collection_method: method.as_deref(),
                xcp_ng_connection_id: conn_str.as_deref(),
            }),
            &conn_id_str,
        );
        if decision == XcpNgPoolAssignmentDecision::Keep {
            kept.insert(normalize_pool_identifier(&pool_ident));
        }
    }
    Ok(kept)
}
