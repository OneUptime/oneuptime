//! Live PostgreSQL parity tests for `ou_model_hooks::xcp_ng_events::PgXcpNgPoolEventsStore`
//! (mirroring Node's `XcpNgPoolEventWritesPostgres.test.ts`):
//! - VM backup updates enforce the `lastBackupAt` dominance guard, advance
//!   `lastSuccessfulBackupAt` monotonically via `GREATEST`, and chunk cleanly past 200 VMs.
//! - VM backup intervals set and clear `backupExpectedIntervalInSeconds`.
//! - Host missing patches persist `missingPatchCount` and cap `missingPatches` at 200 items.
//! - Hook-free `write_pool` preserves absent columns and does NOT advance `updatedAt`.
//! - `write_feed` persists `XcpNgPoolFeed` rows with exact markdown, event type, and color.

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::xcp_ng_events::processing::{FEED_EVENT_HA_CHANGED, GREEN_500};
use ou_model_hooks::xcp_ng_events::{
    assign_pools_to_connection_pg, attach_events_jobs, attach_events_jobs_pg,
    build_backup_log_record, build_backup_resolved_log_record, build_derived_resource_metrics,
    build_event_resource_logs, collapse_vm_backup_updates, describe_alarm, describe_backup_run,
    find_pool_identifiers_read_by_connection_pg, get_event_record_time, get_job_state,
    ingest_probe_events, list_failed_vm_names, prepare_pool_events, ColumnPatch,
    PgXcpNgPoolEventsStore, PgXcpNgProbeEventsPools, ReportedXcpNgPool, XcpNgAlarmReading,
    XcpNgBackupJobInfo, XcpNgBackupRun, XcpNgBackupSchedule, XcpNgBackupStatus,
    XcpNgBackupVmResult, XcpNgBackupWatermark, XcpNgDerivedHa, XcpNgDerivedHostPatches,
    XcpNgDerivedReadings, XcpNgDerivedVmBackup, XcpNgEventReadProblems, XcpNgEventResource,
    XcpNgEventSource, XcpNgEventsReport, XcpNgFeedLine, XcpNgHostPatches, XcpNgMissingPatch,
    XcpNgOpenBackupFailure, XcpNgPoolBackupJob, XcpNgPoolBackupProblemVm,
    XcpNgPoolBackupRunSummary, XcpNgPoolEventColumns, XcpNgPoolEventReadStatus,
    XcpNgPoolEventState, XcpNgPoolEventsIngestInput, XcpNgPoolEventsIngestPool,
    XcpNgPoolEventsReport, XcpNgPoolEventsStore, XcpNgPoolMessage, XcpNgPoolState,
    XcpNgProbeEventsIngestInput, XcpNgProbeEventsPools, XcpNgProbeEventsQueue, XcpNgStoredPool,
    XcpNgStoredResource, XcpNgVmBackupUpdate, XcpNgVmIntervalUpdate,
};
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn seed_project_and_pool(
    pool: &PgPool,
    pool_identifier: &str,
) -> Result<(Uuid, Uuid), sqlx::Error> {
    let project_id = Uuid::new_v4();
    let xcp_ng_pool_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'XCP-ng Events PG Test', $2)"#,
    )
    .bind(project_id)
    .bind(format!("xcpng-ev-{}", project_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "XcpNgPool"
             ("_id", "version", "projectId", "name", "slug", "poolIdentifier", "collectionMethod")
           VALUES ($1, 1, $2, 'prod-pool', $3, $4, 'Probe')"#,
    )
    .bind(xcp_ng_pool_id)
    .bind(project_id)
    .bind(format!("prod-pool-{}", xcp_ng_pool_id.simple()))
    .bind(pool_identifier)
    .execute(pool)
    .await?;

    Ok((project_id, xcp_ng_pool_id))
}

async fn insert_resource(
    pool: &PgPool,
    project_id: Uuid,
    xcp_ng_pool_id: Uuid,
    kind: &str,
    external_id: &str,
    name: &str,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "XcpNgResource"
             ("_id", "version", "projectId", "xcpNgPoolId", "kind", "externalId", "name", "lastSeenAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(xcp_ng_pool_id)
    .bind(kind)
    .bind(external_id)
    .bind(name)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

async fn fresh_db() -> Result<Option<(TestPgDatabase, PgPool)>, Box<dyn std::error::Error>> {
    Ok(ou_db_pg::testing::fresh_pool().await?)
}

#[tokio::test]
async fn vm_backup_writes_enforce_dominance_guard_greatest_success_and_batch_over_200() -> TestResult
{
    let Some((_db, pg)) = fresh_db().await? else {
        return Ok(());
    };
    let (project_id, pool_id) =
        seed_project_and_pool(&pg, "11111111-1111-4111-8111-111111111111").await?;
    let store = PgXcpNgPoolEventsStore::new(pg.clone());

    let t1 = DateTime::parse_from_rfc3339("2026-04-17T08:00:00Z")?.with_timezone(&Utc);
    let t2 = DateTime::parse_from_rfc3339("2026-04-17T09:00:00Z")?.with_timezone(&Utc);
    let t3 = DateTime::parse_from_rfc3339("2026-04-17T10:00:00Z")?.with_timezone(&Utc);

    // Seed 215 VMs so we exercise the 200-row batch boundary (`PG_BATCH_SIZE = 200`).
    let mut vm_ids = Vec::with_capacity(215);
    for i in 0..215usize {
        let ext_id = format!("vm-{i:03}");
        insert_resource(
            &pg,
            project_id,
            pool_id,
            "VM",
            &ext_id,
            &format!("app-{i:03}"),
            t1,
        )
        .await?;
        vm_ids.push(ext_id);
    }

    // 1. All 215 VMs succeed at t2.
    let batch_success: Vec<XcpNgVmBackupUpdate> = vm_ids
        .iter()
        .map(|vm_id| XcpNgVmBackupUpdate {
            vm_id: vm_id.clone(),
            last_backup_at: t2,
            last_backup_status: XcpNgBackupStatus::Success,
            last_backup_job_name: "Nightly".to_string(),
            last_backup_error: None,
            last_backup_bytes: Some(4096),
            last_successful_backup_at: Some(t2),
        })
        .collect();
    store
        .write_vm_backups(project_id, pool_id, &batch_success)
        .await
        .map_err(std::io::Error::other)?;

    let updated_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "XcpNgResource"
           WHERE "projectId" = $1 AND "xcpNgPoolId" = $2 AND "kind" = 'VM'
             AND "lastBackupStatus" = 'success' AND "lastSuccessfulBackupAt" = $3"#,
    )
    .bind(project_id)
    .bind(pool_id)
    .bind(t2)
    .fetch_one(&pg)
    .await?;
    assert_eq!(updated_count, 215);

    // 2. Older failure at t1 for vm-000 must NOT overwrite newer t2 status/time (dominance guard).
    store
        .write_vm_backups(
            project_id,
            pool_id,
            &[XcpNgVmBackupUpdate {
                vm_id: "vm-000".to_string(),
                last_backup_at: t1,
                last_backup_status: XcpNgBackupStatus::Failure,
                last_backup_job_name: "Stale Run".to_string(),
                last_backup_error: Some("old failure".to_string()),
                last_backup_bytes: None,
                last_successful_backup_at: None,
            }],
        )
        .await
        .map_err(std::io::Error::other)?;

    let row0 = sqlx::query(
        r#"SELECT "lastBackupAt", "lastBackupStatus", "lastBackupJobName", "lastBackupError", "lastSuccessfulBackupAt"
           FROM "XcpNgResource"
           WHERE "projectId" = $1 AND "xcpNgPoolId" = $2 AND "externalId" = 'vm-000'"#,
    )
    .bind(project_id)
    .bind(pool_id)
    .fetch_one(&pg)
    .await?;
    assert_eq!(
        row0.try_get::<Option<DateTime<Utc>>, _>("lastBackupAt")?,
        Some(t2)
    );
    assert_eq!(
        row0.try_get::<Option<String>, _>("lastBackupStatus")?
            .as_deref(),
        Some("success")
    );
    assert_eq!(
        row0.try_get::<Option<String>, _>("lastBackupJobName")?
            .as_deref(),
        Some("Nightly")
    );
    assert_eq!(row0.try_get::<Option<String>, _>("lastBackupError")?, None);
    assert_eq!(
        row0.try_get::<Option<DateTime<Utc>>, _>("lastSuccessfulBackupAt")?,
        Some(t2)
    );

    // 3. Newer failure at t3 updates status/error/time while preserving `lastSuccessfulBackupAt = t2` via GREATEST.
    store
        .write_vm_backups(
            project_id,
            pool_id,
            &[XcpNgVmBackupUpdate {
                vm_id: "vm-000".to_string(),
                last_backup_at: t3,
                last_backup_status: XcpNgBackupStatus::Failure,
                last_backup_job_name: "Nightly".to_string(),
                last_backup_error: Some("SR full".to_string()),
                last_backup_bytes: None,
                last_successful_backup_at: None,
            }],
        )
        .await
        .map_err(std::io::Error::other)?;

    let row0_after = sqlx::query(
        r#"SELECT "lastBackupAt", "lastBackupStatus", "lastBackupError", "lastSuccessfulBackupAt"
           FROM "XcpNgResource"
           WHERE "projectId" = $1 AND "xcpNgPoolId" = $2 AND "externalId" = 'vm-000'"#,
    )
    .bind(project_id)
    .bind(pool_id)
    .fetch_one(&pg)
    .await?;
    assert_eq!(
        row0_after.try_get::<Option<DateTime<Utc>>, _>("lastBackupAt")?,
        Some(t3)
    );
    assert_eq!(
        row0_after
            .try_get::<Option<String>, _>("lastBackupStatus")?
            .as_deref(),
        Some("failure")
    );
    assert_eq!(
        row0_after
            .try_get::<Option<String>, _>("lastBackupError")?
            .as_deref(),
        Some("SR full")
    );
    assert_eq!(
        row0_after.try_get::<Option<DateTime<Utc>>, _>("lastSuccessfulBackupAt")?,
        Some(t2)
    );

    Ok(())
}

#[tokio::test]
async fn vm_intervals_and_host_patches_cap_at_200_and_clear_intervals() -> TestResult {
    let Some((_db, pg)) = fresh_db().await? else {
        return Ok(());
    };
    let (project_id, pool_id) =
        seed_project_and_pool(&pg, "22222222-2222-4222-8222-222222222222").await?;
    let store = PgXcpNgPoolEventsStore::new(pg.clone());
    let now = Utc::now();

    insert_resource(&pg, project_id, pool_id, "VM", "vm-a", "app-a", now).await?;
    insert_resource(&pg, project_id, pool_id, "VM", "vm-b", "app-b", now).await?;
    insert_resource(
        &pg,
        project_id,
        pool_id,
        "Host",
        "host-1",
        "xcp-node-1",
        now,
    )
    .await?;

    // Set intervals on both VMs, then clear vm-b back to NULL.
    store
        .write_vm_intervals(
            project_id,
            pool_id,
            &[
                XcpNgVmIntervalUpdate {
                    vm_id: "vm-a".to_string(),
                    interval_seconds: Some(86_400),
                },
                XcpNgVmIntervalUpdate {
                    vm_id: "vm-b".to_string(),
                    interval_seconds: Some(3_600),
                },
            ],
        )
        .await
        .map_err(std::io::Error::other)?;
    store
        .write_vm_intervals(
            project_id,
            pool_id,
            &[XcpNgVmIntervalUpdate {
                vm_id: "vm-b".to_string(),
                interval_seconds: None,
            }],
        )
        .await
        .map_err(std::io::Error::other)?;

    let interval_a: Option<i32> = sqlx::query_scalar(
        r#"SELECT "backupIntervalSeconds" FROM "XcpNgResource"
           WHERE "projectId" = $1 AND "externalId" = 'vm-a'"#,
    )
    .bind(project_id)
    .fetch_one(&pg)
    .await?;
    let interval_b: Option<i32> = sqlx::query_scalar(
        r#"SELECT "backupIntervalSeconds" FROM "XcpNgResource"
           WHERE "projectId" = $1 AND "externalId" = 'vm-b'"#,
    )
    .bind(project_id)
    .fetch_one(&pg)
    .await?;
    assert_eq!(interval_a, Some(86_400));
    assert_eq!(interval_b, None);

    // Host patches: supply 230 patches, verify count stays 230 and JSON array is capped at 200.
    let patches: Vec<XcpNgMissingPatch> = (0..230usize)
        .map(|i| XcpNgMissingPatch {
            name: format!("xen-pkg-{i:03}"),
            version: Some("4.17".to_string()),
            release: Some("1.xcpng8.3".to_string()),
            description: Some("security fix".to_string()),
            size: Some(1024),
        })
        .collect();
    store
        .write_host_patches(
            project_id,
            pool_id,
            &[XcpNgHostPatches {
                host_id: "host-1".to_string(),
                patch_count: 230,
                patches,
            }],
        )
        .await
        .map_err(std::io::Error::other)?;

    let host_row = sqlx::query(
        r#"SELECT "missingPatchCount", "missingPatches" FROM "XcpNgResource"
           WHERE "projectId" = $1 AND "externalId" = 'host-1'"#,
    )
    .bind(project_id)
    .fetch_one(&pg)
    .await?;
    assert_eq!(
        host_row.try_get::<Option<i32>, _>("missingPatchCount")?,
        Some(230)
    );
    let stored_patches: Value = host_row
        .try_get::<Option<Value>, _>("missingPatches")?
        .ok_or("missing missingPatches")?;
    assert_eq!(stored_patches.as_array().map(Vec::len), Some(200));

    Ok(())
}

#[tokio::test]
async fn write_pool_without_hooks_preserves_absent_columns_and_updated_at() -> TestResult {
    let Some((_db, pg)) = fresh_db().await? else {
        return Ok(());
    };
    let (project_id, pool_id) =
        seed_project_and_pool(&pg, "33333333-3333-4333-8333-333333333333").await?;
    let store = PgXcpNgPoolEventsStore::new(pg.clone());

    let pinned_updated_at =
        DateTime::parse_from_rfc3339("2025-01-02T03:04:05Z")?.with_timezone(&Utc);
    sqlx::query(
        r#"UPDATE "XcpNgPool"
           SET "isHaEnabled" = true,
               "masterHostExternalId" = 'host-master-orig',
               "updatedAt" = $2
           WHERE "_id" = $1"#,
    )
    .bind(pool_id)
    .bind(pinned_updated_at)
    .execute(&pg)
    .await?;

    let checked_at = Utc::now() - Duration::minutes(1);
    store
        .write_pool(
            pool_id,
            &XcpNgPoolEventColumns {
                is_ha_enabled: ColumnPatch::Unchanged,
                ha_host_failures_to_tolerate: ColumnPatch::Unchanged,
                ha_plan_exists_for: ColumnPatch::Unchanged,
                is_ha_overcommitted: ColumnPatch::Unchanged,
                master_host_external_id: ColumnPatch::Unchanged,
                events_read_at: ColumnPatch::Set(checked_at),
                backups_read_at: ColumnPatch::Unchanged,
                patches_checked_at: ColumnPatch::Set(checked_at),
                event_read_status: XcpNgPoolEventReadStatus {
                    source: XcpNgEventSource::XenOrchestra,
                    problems: XcpNgEventReadProblems::default(),
                    backups_watched_since: None,
                },
                backup_jobs: ColumnPatch::Unchanged,
                event_state: XcpNgPoolEventState {
                    message_watermark: None,
                    open_messages: Vec::new(),
                    backup_watermark: None,
                    backups_watched_since: None,
                    job_vm_ids: None,
                    open_backup_failures: Some(Vec::new()),
                    ha_could_tolerate_host_failure: Some(true),
                },
            },
        )
        .await
        .map_err(std::io::Error::other)?;

    let row = sqlx::query(
        r#"SELECT "isHaEnabled", "masterHostExternalId", "updatedAt", "eventReadStatus", "patchesCheckedAt"
           FROM "XcpNgPool"
           WHERE "_id" = $1"#,
    )
    .bind(pool_id)
    .fetch_one(&pg)
    .await?;
    assert_eq!(row.try_get::<Option<bool>, _>("isHaEnabled")?, Some(true));
    assert_eq!(
        row.try_get::<Option<String>, _>("masterHostExternalId")?
            .as_deref(),
        Some("host-master-orig")
    );
    assert_eq!(
        row.try_get::<DateTime<Utc>, _>("updatedAt")?,
        pinned_updated_at
    );
    assert!(row
        .try_get::<Option<Value>, _>("eventReadStatus")?
        .is_some());
    assert!(row
        .try_get::<Option<DateTime<Utc>>, _>("patchesCheckedAt")?
        .is_some());

    // Also verify `write_feed` persists into `XcpNgPoolFeed`.
    let posted_at = Utc::now();
    store
        .write_feed(
            project_id,
            pool_id,
            &[XcpNgFeedLine {
                event_type: FEED_EVENT_HA_CHANGED,
                markdown: "High availability turned on for this pool.".to_string(),
                color: GREEN_500,
                posted_at,
            }],
        )
        .await
        .map_err(std::io::Error::other)?;

    let feed_row = sqlx::query(
        r#"SELECT "_id", "feedInfoInMarkdown", "xcpNgPoolFeedEventType", "displayColor"
           FROM "XcpNgPoolFeed"
           WHERE "projectId" = $1 AND "xcpNgPoolId" = $2"#,
    )
    .bind(project_id)
    .bind(pool_id)
    .fetch_one(&pg)
    .await?;
    assert_eq!(feed_row.try_get::<Uuid, _>("_id")?.get_version_num(), 7);
    assert_eq!(
        feed_row.try_get::<String, _>("feedInfoInMarkdown")?,
        "High availability turned on for this pool."
    );
    assert_eq!(
        feed_row.try_get::<String, _>("xcpNgPoolFeedEventType")?,
        FEED_EVENT_HA_CHANGED
    );
    assert_eq!(feed_row.try_get::<String, _>("displayColor")?, GREEN_500);

    Ok(())
}

#[derive(Default)]
struct RecordingQueue {
    logs: Mutex<Vec<Value>>,
    metrics: Mutex<Vec<Value>>,
}

#[async_trait]
impl XcpNgProbeEventsQueue for RecordingQueue {
    async fn queue_logs(&self, _project_id: Uuid, resource_logs: &[Value]) -> Result<(), String> {
        self.logs.lock().extend_from_slice(resource_logs);
        Ok(())
    }

    async fn queue_metrics(
        &self,
        _project_id: Uuid,
        resource_metrics: &[Value],
    ) -> Result<(), String> {
        self.metrics.lock().extend_from_slice(resource_metrics);
        Ok(())
    }
}

struct FailingPoolsAndStore;

#[async_trait]
impl XcpNgProbeEventsPools for FailingPoolsAndStore {
    async fn find_for_connection(
        &self,
        _project_id: Uuid,
        _xcp_ng_connection_id: Uuid,
    ) -> Result<Vec<XcpNgPoolEventsIngestPool>, String> {
        Err("simulated pool lookup error".to_string())
    }

    async fn find_by_identifiers(
        &self,
        _project_id: Uuid,
        _pool_identifiers: &[String],
    ) -> Result<Vec<XcpNgPoolEventsIngestPool>, String> {
        Err("simulated identifier lookup error".to_string())
    }
}

#[async_trait]
impl XcpNgPoolEventsStore for FailingPoolsAndStore {
    async fn read_pools(
        &self,
        _project_id: Uuid,
        _xcp_ng_pool_ids: &[Uuid],
    ) -> Result<Vec<XcpNgStoredPool>, String> {
        Err("simulated read_pools error".to_string())
    }

    async fn read_inventory(
        &self,
        _project_id: Uuid,
        _xcp_ng_pool_id: Uuid,
    ) -> Result<Vec<XcpNgStoredResource>, String> {
        Ok(Vec::new())
    }

    async fn write_pool(
        &self,
        _xcp_ng_pool_id: Uuid,
        _columns: &XcpNgPoolEventColumns,
    ) -> Result<(), String> {
        Err("simulated write_pool error".to_string())
    }

    async fn write_vm_backups(
        &self,
        _project_id: Uuid,
        _xcp_ng_pool_id: Uuid,
        _updates: &[XcpNgVmBackupUpdate],
    ) -> Result<(), String> {
        Ok(())
    }

    async fn write_vm_intervals(
        &self,
        _project_id: Uuid,
        _xcp_ng_pool_id: Uuid,
        _updates: &[XcpNgVmIntervalUpdate],
    ) -> Result<(), String> {
        Ok(())
    }

    async fn write_host_patches(
        &self,
        _project_id: Uuid,
        _xcp_ng_pool_id: Uuid,
        _hosts: &[XcpNgHostPatches],
    ) -> Result<(), String> {
        Ok(())
    }

    async fn write_feed(
        &self,
        _project_id: Uuid,
        _xcp_ng_pool_id: Uuid,
        _lines: &[XcpNgFeedLine],
    ) -> Result<(), String> {
        Ok(())
    }
}

#[tokio::test]
async fn xcp_ng_pg_pools_store_assignment_attach_ingest_and_record_builders_cover_full_lifecycle(
) -> TestResult {
    let Some((_db, pg)) = fresh_db().await? else {
        return Ok(());
    };
    let pool_ident_a = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1";
    let pool_ident_b = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb2";
    let (project_id, pool_a_id) = seed_project_and_pool(&pg, pool_ident_a).await?;
    let now = DateTime::parse_from_rfc3339("2026-04-20T12:00:00Z")?.with_timezone(&Utc);
    let t_older = now - Duration::hours(2);
    let t_newer = now - Duration::hours(1);

    // Seed two connections (XenOrchestra & Xapi) and bind pool_a to conn_xo.
    let conn_xo = Uuid::new_v4();
    let conn_xapi = Uuid::new_v4();
    for (cid, name, ctype) in [
        (conn_xo, "XO Primary", "XenOrchestra"),
        (conn_xapi, "XAPI Backup", "Xapi"),
    ] {
        sqlx::query(
            r#"INSERT INTO "XcpNgConnection" ("_id", "version", "projectId", "name", "connectionType", "address")
               VALUES ($1, 1, $2, $3, $4, 'https://xo.example.test')"#,
        )
        .bind(cid)
        .bind(project_id)
        .bind(name)
        .bind(ctype)
        .execute(&pg)
        .await?;
    }
    sqlx::query(
        r#"UPDATE "XcpNgPool"
           SET "xcpNgConnectionId" = $2, "reportedName" = 'Prod Cluster', "xenOrchestraName" = 'XO Primary',
               "eventState" = $3
           WHERE "_id" = $1"#,
    )
    .bind(pool_a_id)
    .bind(conn_xo)
    .bind(json!({
        "backupWatermark": { "readSince": t_older.timestamp_millis(), "deliveredRunIds": ["r-old"], "trackedRuns": [] }
    }))
    .execute(&pg)
    .await?;

    // Seed host + VM inventory rows so read_inventory exercises all columns.
    insert_resource(
        &pg, project_id, pool_a_id, "Host", "host-1", "Host One", now,
    )
    .await?;
    insert_resource(&pg, project_id, pool_a_id, "VM", "vm-1", "Web One", now).await?;
    sqlx::query(
        r#"UPDATE "XcpNgResource"
           SET "isUp" = true, "isEnabled" = true, "isControlDomain" = false,
               "lastSuccessfulBackupAt" = $2, "backupIntervalSeconds" = 3600,
               "missingPatchCount" = 2
           WHERE "projectId" = $1 AND "externalId" = 'vm-1'"#,
    )
    .bind(project_id)
    .bind(t_older)
    .execute(&pg)
    .await?;

    let pg_pools = PgXcpNgProbeEventsPools::new(pg.clone());
    let pg_store = PgXcpNgPoolEventsStore::new(pg.clone());

    // 1. PgXcpNgProbeEventsPools: find_for_connection + find_by_identifiers (including blank/uppercase).
    let conn_pools = pg_pools
        .find_for_connection(project_id, conn_xo)
        .await
        .map_err(std::io::Error::other)?;
    assert_eq!(conn_pools.len(), 1);
    assert_eq!(conn_pools[0].xcp_ng_pool_id, pool_a_id);
    assert!(pg_pools
        .find_by_identifiers(project_id, &["   ".to_string()])
        .await
        .map_err(std::io::Error::other)?
        .is_empty());
    let by_ident = pg_pools
        .find_by_identifiers(project_id, &[pool_ident_a.to_ascii_uppercase()])
        .await
        .map_err(std::io::Error::other)?;
    assert_eq!(by_ident.len(), 1);

    // 2. PgXcpNgPoolEventsStore: write_pool with ALL ColumnPatch::Set fields + read_pools + read_inventory.
    assert!(pg_store
        .read_pools(project_id, &[])
        .await
        .map_err(std::io::Error::other)?
        .is_empty());
    pg_store
        .write_pool(
            pool_a_id,
            &XcpNgPoolEventColumns {
                is_ha_enabled: ColumnPatch::Set(Some(true)),
                ha_host_failures_to_tolerate: ColumnPatch::Set(Some(1)),
                ha_plan_exists_for: ColumnPatch::Set(Some(1)),
                is_ha_overcommitted: ColumnPatch::Set(Some(false)),
                master_host_external_id: ColumnPatch::Set(Some("host-1".to_string())),
                events_read_at: ColumnPatch::Set(now),
                backups_read_at: ColumnPatch::Set(now),
                patches_checked_at: ColumnPatch::Set(now),
                event_read_status: XcpNgPoolEventReadStatus {
                    source: XcpNgEventSource::XenOrchestra,
                    problems: XcpNgEventReadProblems::default(),
                    backups_watched_since: Some(t_older.to_rfc3339()),
                },
                backup_jobs: ColumnPatch::Set(vec![XcpNgPoolBackupJob {
                    job_id: "job-1".to_string(),
                    name: "Nightly".to_string(),
                    mode: Some("delta".to_string()),
                    job_type: Some("backup".to_string()),
                    interval_seconds: Some(86_400),
                    is_scheduled: true,
                    runs: Vec::new(),
                    vm_count: 1,
                    last_success_at: Some(t_newer.to_rfc3339()),
                }]),
                event_state: XcpNgPoolEventState {
                    message_watermark: None,
                    open_messages: Vec::new(),
                    backup_watermark: Some(XcpNgBackupWatermark {
                        read_since: t_newer.timestamp_millis(),
                        delivered_run_ids: vec!["r-new".to_string()],
                        tracked_runs: Vec::new(),
                    }),
                    backups_watched_since: Some(t_older.to_rfc3339()),
                    job_vm_ids: None,
                    open_backup_failures: Some(Vec::new()),
                    ha_could_tolerate_host_failure: Some(true),
                },
            },
        )
        .await
        .map_err(std::io::Error::other)?;
    let stored_pools = pg_store
        .read_pools(project_id, &[pool_a_id])
        .await
        .map_err(std::io::Error::other)?;
    assert_eq!(stored_pools.len(), 1);
    assert_eq!(stored_pools[0].ha_host_failures_to_tolerate, Some(1));
    assert_eq!(stored_pools[0].backup_jobs.as_ref().map(Vec::len), Some(1));
    let inv = pg_store
        .read_inventory(project_id, pool_a_id)
        .await
        .map_err(std::io::Error::other)?;
    assert_eq!(inv.len(), 2);

    // 3. assign_pools_to_connection_pg + find_pool_identifiers_read_by_connection_pg
    let pg_svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pg.clone(), None)),
        PgServiceConfig::default(),
    );
    let empty_assign = assign_pools_to_connection_pg(
        &pg,
        &pg_svc,
        project_id,
        conn_xo,
        "XO Primary",
        XcpNgEventSource::XenOrchestra,
        &[],
    )
    .await
    .map_err(std::io::Error::other)?;
    assert!(empty_assign.pool_ids_to_keep.is_empty());

    // Create pool_b with the same desired name ("prod-pool") to exercise name collision disambiguation!
    let assign_res = assign_pools_to_connection_pg(
        &pg,
        &pg_svc,
        project_id,
        conn_xapi,
        "XAPI Backup",
        XcpNgEventSource::Xapi,
        &[
            ReportedXcpNgPool {
                pool_identifier: pool_ident_b.to_string(),
                reported_name: Some("prod-pool".to_string()),
            },
            ReportedXcpNgPool {
                pool_identifier: pool_ident_a.to_string(),
                reported_name: Some("prod-pool".to_string()),
            },
        ],
    )
    .await
    .map_err(std::io::Error::other)?;
    assert!(assign_res.pool_ids_to_keep.contains(pool_ident_b));
    assert!(!assign_res.pool_ids_to_keep.contains(pool_ident_a));

    assert!(
        find_pool_identifiers_read_by_connection_pg(&pg, project_id, conn_xapi, &[])
            .await
            .map_err(std::io::Error::other)?
            .is_empty()
    );
    let read_by_xapi = find_pool_identifiers_read_by_connection_pg(
        &pg,
        project_id,
        conn_xapi,
        &[pool_ident_a.to_string(), pool_ident_b.to_ascii_uppercase()],
    )
    .await
    .map_err(std::io::Error::other)?;
    assert!(read_by_xapi.contains(pool_ident_b));
    assert!(!read_by_xapi.contains(pool_ident_a));

    // Seed a second pool's backup watermark so `get_job_state` exercises comparing two watermarks.
    let pool_b_vec = pg_pools
        .find_by_identifiers(project_id, &[pool_ident_b.to_string()])
        .await
        .map_err(std::io::Error::other)?;
    let pool_b_id = pool_b_vec.first().ok_or("pool_b created")?.xcp_ng_pool_id;
    sqlx::query(r#"UPDATE "XcpNgPool" SET "eventState" = $2 WHERE "_id" = $1"#)
        .bind(pool_b_id)
        .bind(json!({
            "backupWatermark": { "readSince": now.timestamp_millis(), "deliveredRunIds": ["r-latest"], "trackedRuns": [] }
        }))
        .execute(&pg)
        .await?;
    let state_both = get_job_state(
        project_id,
        &[
            XcpNgPoolEventsIngestPool {
                xcp_ng_pool_id: pool_a_id,
                pool_identifier: pool_ident_a.to_string(),
            },
            XcpNgPoolEventsIngestPool {
                xcp_ng_pool_id: pool_b_id,
                pool_identifier: pool_ident_b.to_string(),
            },
        ],
        now,
        &pg_store,
    )
    .await
    .map_err(std::io::Error::other)?;
    assert_eq!(state_both.pools.len(), 2);
    assert_eq!(
        state_both.backup_watermark.as_ref().map(|w| w.read_since),
        Some(now.timestamp_millis())
    );

    // 4. attach_events_jobs_pg + attach_events_jobs edge cases & error logging.
    let mut jobs = vec![
        json!("not-an-object"),
        json!({ "connectionType": "Xapi" }),
        json!({ "xcpNgConnectionId": Uuid::new_v4().to_string(), "connectionType": "Xapi" }),
        json!({ "xcpNgConnectionId": "not-a-uuid", "connectionType": "Xapi" }),
        json!({ "xcpNgConnectionId": conn_xo.to_string(), "connectionType": "XenOrchestra" }),
        json!({
            "xcpNgConnectionId": conn_xo.to_string(),
            "connectionType": "XenOrchestra",
            "apiToken": "xo-secret"
        }),
        json!({ "xcpNgConnectionId": conn_xapi.to_string(), "connectionType": "Xapi" }),
    ];
    let mut map = HashMap::new();
    map.insert(conn_xo.to_string(), project_id);
    map.insert(conn_xapi.to_string(), project_id);
    map.insert("not-a-uuid".to_string(), project_id);
    attach_events_jobs_pg(&pg, &mut jobs, &map, now).await;
    assert!(jobs[4].get("events").is_none());
    assert!(jobs[5].get("events").is_some());
    assert!(jobs[6].get("events").is_some());

    // Failing store/pools logs error without panicking.
    let mut fail_jobs = vec![json!({
        "xcpNgConnectionId": conn_xapi.to_string(),
        "connectionType": "Xapi"
    })];
    attach_events_jobs(
        &mut fail_jobs,
        &map,
        now,
        &FailingPoolsAndStore,
        &FailingPoolsAndStore,
    )
    .await;
    assert!(fail_jobs[0].get("events").is_none());

    // 5. collapse_vm_backup_updates merge branches (older, newer, Some/None last_successful_backup_at).
    let collapsed = collapse_vm_backup_updates(&[
        XcpNgVmBackupUpdate {
            vm_id: "VM-1".to_string(),
            last_backup_at: t_newer,
            last_backup_status: XcpNgBackupStatus::Failure,
            last_backup_job_name: "J1".to_string(),
            last_backup_error: Some("err".to_string()),
            last_backup_bytes: None,
            last_successful_backup_at: None,
        },
        XcpNgVmBackupUpdate {
            vm_id: "vm-1".to_string(),
            last_backup_at: t_older,
            last_backup_status: XcpNgBackupStatus::Success,
            last_backup_job_name: "J1".to_string(),
            last_backup_error: None,
            last_backup_bytes: Some(100),
            last_successful_backup_at: Some(t_older),
        },
        XcpNgVmBackupUpdate {
            vm_id: "vm-1".to_string(),
            last_backup_at: now,
            last_backup_status: XcpNgBackupStatus::Success,
            last_backup_job_name: "J2".to_string(),
            last_backup_error: None,
            last_backup_bytes: Some(200),
            last_successful_backup_at: Some(now),
        },
        XcpNgVmBackupUpdate {
            vm_id: "vm-1".to_string(),
            last_backup_at: t_newer,
            last_backup_status: XcpNgBackupStatus::Failure,
            last_backup_job_name: "J3".to_string(),
            last_backup_error: None,
            last_backup_bytes: None,
            last_successful_backup_at: None,
        },
    ]);
    assert_eq!(collapsed.len(), 1);
    assert_eq!(collapsed[0].last_backup_at, now);
    assert_eq!(collapsed[0].last_successful_backup_at, Some(now));

    // 6. ingest_probe_events (XO no events, empty keep set, full XO backup run + XAPI messages + commit).
    let queue = RecordingQueue::default();
    let keep_empty = HashSet::new();
    let noop_xo = ingest_probe_events(
        XcpNgProbeEventsIngestInput {
            project_id,
            connection_type: XcpNgEventSource::XenOrchestra,
            connection_name: Some("XO Primary"),
            events: None,
            xapi_messages: None,
            xapi_pool_states: None,
            xapi_cleared_message_ids: None,
            pool_ids_to_keep: &keep_empty,
            now,
        },
        &queue,
        &pg_pools,
        &pg_store,
    )
    .await
    .map_err(std::io::Error::other)?;
    assert_eq!(noop_xo.record_count, 0);

    let keep_a: HashSet<String> = [pool_ident_a.to_string()].into_iter().collect();
    let xo_report = XcpNgEventsReport {
        pools: vec![XcpNgPoolEventsReport {
            pool_id: pool_ident_a.to_string(),
            pool_state: Some(XcpNgPoolState {
                pool_id: pool_ident_a.to_string(),
                ha_enabled: true,
                ha_host_failures_to_tolerate: Some(1),
                ha_plan_exists_for: Some(1),
                ha_overcommitted: Some(false),
                master_host_uuid: Some("host-1".to_string()),
            }),
            messages: Vec::new(),
            message_watermark: None,
            cleared_message_ids: Vec::new(),
        }],
        host_patches: Some(vec![XcpNgHostPatches {
            host_id: "host-1".to_string(),
            patch_count: 1,
            patches: vec![XcpNgMissingPatch {
                name: "XS82E001".to_string(),
                version: Some("1.0".to_string()),
                release: Some("1".to_string()),
                description: Some("Kernel fix".to_string()),
                size: Some(1024),
            }],
        }]),
        backup_jobs: Some(vec![XcpNgBackupJobInfo {
            job_id: "job-1".to_string(),
            name: "Nightly".to_string(),
            mode: Some("delta".to_string()),
            job_type: Some("backup".to_string()),
            schedules: vec![XcpNgBackupSchedule {
                schedule_id: "sched-1".to_string(),
                cron: "0 2 * * *".to_string(),
                timezone: Some("UTC".to_string()),
                enabled: true,
            }],
            pool_ids: Some(vec![pool_ident_a.to_string()]),
        }]),
        backup_runs: Some(vec![XcpNgBackupRun {
            run_id: "run-1".to_string(),
            job_id: "job-1".to_string(),
            job_name: "Nightly".to_string(),
            schedule_id: Some("sched-1".to_string()),
            mode: Some("delta".to_string()),
            status: XcpNgBackupStatus::Failure,
            started_at: t_newer.to_rfc3339(),
            ended_at: Some(now.to_rfc3339()),
            vms: vec![XcpNgBackupVmResult {
                vm_id: "vm-1".to_string(),
                vm_name: Some("Web One".to_string()),
                status: XcpNgBackupStatus::Failure,
                error: Some("disk full".to_string()),
                started_at: Some(t_newer.to_rfc3339()),
                ended_at: Some(now.to_rfc3339()),
                bytes: Some(0.0),
            }],
            included_vm_ids: vec!["vm-1".to_string()],
            included_pool_ids: vec![pool_ident_a.to_string()],
            omitted_vm_count: None,
            error: Some("backup failed".to_string()),
        }]),
        backup_watermark: Some(XcpNgBackupWatermark {
            read_since: now.timestamp_millis(),
            delivered_run_ids: vec!["run-1".to_string()],
            tracked_runs: Vec::new(),
        }),
        problems: XcpNgEventReadProblems {
            patches: Some("partial".to_string()),
            ..XcpNgEventReadProblems::default()
        },
        warnings: Vec::new(),
    };
    let xo_outcome = ingest_probe_events(
        XcpNgProbeEventsIngestInput {
            project_id,
            connection_type: XcpNgEventSource::XenOrchestra,
            connection_name: Some("XO Primary"),
            events: Some(&xo_report),
            xapi_messages: None,
            xapi_pool_states: None,
            xapi_cleared_message_ids: None,
            pool_ids_to_keep: &keep_a,
            now,
        },
        &queue,
        &pg_pools,
        &pg_store,
    )
    .await
    .map_err(std::io::Error::other)?;
    assert!(xo_outcome.record_count >= 1);
    assert!(!queue.logs.lock().is_empty());
    assert!(!queue.metrics.lock().is_empty());

    // Prepare with XAPI states/messages + blank pool id + failing commit (logs error gracefully).
    let xapi_msgs = vec![XcpNgPoolMessage {
        uuid: "msg-1".to_string(),
        pool_id: pool_ident_a.to_string(),
        name: "HOST_SYNC_DATA_FAILED".to_string(),
        priority: Some(3),
        object_class: "Host".to_string(),
        object_uuid: "host-1".to_string(),
        timestamp: now.to_rfc3339(),
        body: "sync failed".to_string(),
    }];
    let xapi_states = vec![XcpNgPoolState {
        pool_id: pool_ident_a.to_string(),
        ha_enabled: true,
        ha_host_failures_to_tolerate: Some(1),
        ha_plan_exists_for: Some(0),
        ha_overcommitted: Some(true),
        master_host_uuid: Some("host-1".to_string()),
    }];
    let prep = prepare_pool_events(
        XcpNgPoolEventsIngestInput {
            project_id,
            source: XcpNgEventSource::Xapi,
            pools: &[
                XcpNgPoolEventsIngestPool {
                    xcp_ng_pool_id: Uuid::new_v4(),
                    pool_identifier: "   ".to_string(),
                },
                XcpNgPoolEventsIngestPool {
                    xcp_ng_pool_id: pool_a_id,
                    pool_identifier: pool_ident_a.to_string(),
                },
            ],
            events: None,
            xapi_messages: Some(&xapi_msgs),
            xapi_messages_read: true,
            xapi_pool_states: Some(&xapi_states),
            xapi_cleared_message_ids: None,
            xen_orchestra_name: None,
            now,
        },
        &pg_store,
    )
    .await
    .map_err(std::io::Error::other)?;
    prep.commit(&FailingPoolsAndStore).await;

    // 7. records.rs builders: alarms, skipped/interrupted backups, resolved backups, derived metrics.
    assert_eq!(get_event_record_time(None, now), now);
    assert_eq!(
        get_event_record_time(Some(now - Duration::days(365)), now),
        now
    );
    assert!(describe_alarm(&XcpNgAlarmReading {
        variable: "cpu".to_string(),
        value: None,
    })
    .contains("crossed its threshold"));
    assert!(describe_alarm(&XcpNgAlarmReading {
        variable: "latency".to_string(),
        value: Some(12.345),
    })
    .contains("12.35"));

    let skipped_summary = XcpNgPoolBackupRunSummary {
        run_id: "r-skip".to_string(),
        status: XcpNgBackupStatus::Skipped,
        started_at: t_newer.to_rfc3339(),
        ended_at: Some(now.to_rfc3339()),
        vm_count: 5,
        failed_vm_count: 0,
        skipped_vm_count: 0,
        problem_vms: (0..6)
            .map(|i| XcpNgPoolBackupProblemVm {
                vm_id: format!("vm-{i}"),
                vm_name: format!("app-{i}"),
                status: XcpNgBackupStatus::Skipped,
                error: Some("snapshot locked".to_string()),
            })
            .collect(),
        error: Some("pool busy".to_string()),
    };
    let failed_many = XcpNgPoolBackupRunSummary {
        status: XcpNgBackupStatus::Failure,
        failed_vm_count: 6,
        problem_vms: (0..6)
            .map(|i| XcpNgPoolBackupProblemVm {
                vm_id: format!("vm-{i}"),
                vm_name: format!("app-{i}"),
                status: XcpNgBackupStatus::Failure,
                error: Some("io error".to_string()),
            })
            .collect(),
        ..skipped_summary.clone()
    };
    assert!(list_failed_vm_names(&failed_many, 2).contains("(+4 more)"));
    assert!(describe_backup_run("Nightly", &skipped_summary).contains("skipped 5 VMs"));
    let skipped_one = XcpNgPoolBackupRunSummary {
        skipped_vm_count: 1,
        problem_vms: Vec::new(),
        error: None,
        ..skipped_summary.clone()
    };
    assert!(describe_backup_run("Nightly", &skipped_one).contains("skipped 1 VM."));
    let interrupted = XcpNgPoolBackupRunSummary {
        status: XcpNgBackupStatus::Interrupted,
        problem_vms: Vec::new(),
        error: None,
        ..skipped_summary.clone()
    };
    assert!(describe_backup_run("Nightly", &interrupted).contains("was interrupted."));
    let skip_log = build_backup_log_record("j1", "Nightly", Some("delta"), &skipped_one, now);
    assert_eq!(skip_log["severityNumber"], 13);

    let resolved_no_vms = build_backup_resolved_log_record(
        &XcpNgOpenBackupFailure {
            job_id: "j1".to_string(),
            job_name: "Nightly".to_string(),
            failed_vms: String::new(),
            failed_at: t_older.to_rfc3339(),
        },
        &XcpNgPoolBackupRunSummary {
            status: XcpNgBackupStatus::Success,
            ..skipped_one
        },
        now,
    );
    assert_eq!(
        resolved_no_vms["body"]["stringValue"],
        "Backup job Nightly succeeded again."
    );
    let resolved_with_vms = build_backup_resolved_log_record(
        &XcpNgOpenBackupFailure {
            job_id: "j1".to_string(),
            job_name: "Nightly".to_string(),
            failed_vms: "app-0, app-1".to_string(),
            failed_at: t_older.to_rfc3339(),
        },
        &XcpNgPoolBackupRunSummary {
            status: XcpNgBackupStatus::Success,
            ended_at: None,
            ..interrupted
        },
        now,
    );
    assert!(resolved_with_vms["body"]["stringValue"]
        .as_str()
        .is_some_and(|s| s.contains("app-0, app-1 backed up")));

    let resource = XcpNgEventResource {
        pool_identifier: pool_ident_a.to_string(),
        reported_name: Some("Prod Cluster".to_string()),
        xen_orchestra_name: Some("XO Primary".to_string()),
    };
    let _logs = build_event_resource_logs(&resource, vec![skip_log, resolved_with_vms]);
    assert!(build_derived_resource_metrics(
        &resource,
        &XcpNgDerivedReadings {
            at: now,
            ha: None,
            vm_backups: Vec::new(),
            host_patches: Vec::new(),
        }
    )
    .is_none());
    let derived = build_derived_resource_metrics(
        &resource,
        &XcpNgDerivedReadings {
            at: now,
            ha: Some(XcpNgDerivedHa {
                enabled: true,
                can_tolerate_host_failure: Some(true),
                host_failures_to_tolerate: Some(2),
                plan_exists_for: Some(1),
            }),
            vm_backups: vec![
                XcpNgDerivedVmBackup {
                    vm_id: "vm-1".to_string(),
                    vm_name: "Web One".to_string(),
                    overdue: true,
                },
                XcpNgDerivedVmBackup {
                    vm_id: "vm-2".to_string(),
                    vm_name: "Web Two".to_string(),
                    overdue: false,
                },
            ],
            host_patches: vec![XcpNgDerivedHostPatches {
                host_id: "host-1".to_string(),
                host_name: "Host One".to_string(),
                count: 3,
            }],
        },
    );
    assert!(derived.is_some());

    Ok(())
}

/// A pool that is reported twice at the same moment for the first time is created once, and the
/// other report finds it as if it had been there before.
#[tokio::test]
async fn a_pool_reported_twice_at_once_is_read_by_whoever_created_it() -> TestResult {
    let (_db, pg) = ou_testkit::or_skip!(fresh_db().await?);
    let (project, _) = seed_project_and_pool(&pg, "an-older-one").await?;
    let [this_one, another, deleted] = [(); 3].map(|()| Uuid::new_v4());
    for (id, name) in [(this_one, "Berlin"), (another, "Orchestra")] {
        sqlx::query(
            r#"INSERT INTO "XcpNgConnection"
                 ("_id", "version", "projectId", "name", "connectionType", "address")
               VALUES ($1, 1, $2, $3, 'Xapi', 'https://xcp.example.com')"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .execute(&pg)
        .await?;
    }
    let executor = Arc::new(SqlxPgExecutor::new(pg.clone(), None));
    let service = PgService::new(executor, PgServiceConfig::default());
    let report = async |connection: Uuid, identifier: &str, pool_name: &str| {
        let reported = [ReportedXcpNgPool {
            pool_identifier: identifier.to_ascii_uppercase(),
            reported_name: Some(pool_name.to_string()),
        }];
        let kind = XcpNgEventSource::Xapi;
        assign_pools_to_connection_pg(
            &pg, &service, project, connection, "Berlin", kind, &reported,
        )
        .await
        .map_err(std::io::Error::other)
    };

    for (identifier, pool_name, method, created_by, is_kept, warned) in [
        ("by-itself", "Rack 1", "Probe", Some(this_one), true, ""),
        ("by-an-agent", "Rack 2", "Agent", None, true, ""),
        (
            "by-another",
            "Rack 3",
            "Probe",
            Some(another),
            false,
            "Rack 3 is read through Orchestra, so this connection leaves it alone.",
        ),
    ] {
        let mut other_report = pg.begin().await?;
        sqlx::query(
            r#"INSERT INTO "XcpNgPool" ("_id", "version", "projectId", "name", "slug",
                   "poolIdentifier", "collectionMethod", "xcpNgConnectionId")
               VALUES (gen_random_uuid(), 1, $1, $2, $3, $3, $4, $5)"#,
        )
        .bind(project)
        .bind(pool_name)
        .bind(identifier)
        .bind(method)
        .bind(created_by)
        .execute(&mut *other_report)
        .await?;
        let land = async {
            ou_testkit::until_a_statement_waits(&pg).await?;
            other_report.commit().await?;
            TestResult::Ok(())
        };
        let (assigned, landed) = tokio::join!(report(this_one, identifier, pool_name), land);
        landed?;
        let assigned = assigned?;
        assert_eq!(assigned.pool_ids_to_keep.contains(identifier), is_kept);
        assert_eq!(assigned.warnings.concat(), warned, "{identifier}");
        let read_by: Vec<(String, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "collectionMethod", "xcpNgConnectionId" FROM "XcpNgPool"
               WHERE "poolIdentifier" = $1"#,
        )
        .bind(identifier)
        .fetch_all(&pg)
        .await?;
        let reader = if is_kept { this_one } else { another };
        assert_eq!(
            read_by,
            [("Probe".to_string(), Some(reader))],
            "{identifier}"
        );
    }

    // One that cannot be created, as its connection is deleted, is left out.
    let assigned = report(deleted, "of-nobody", "Rack 4").await?;
    assert!(assigned.pool_ids_to_keep.is_empty() && assigned.warnings.is_empty());
    Ok(())
}
