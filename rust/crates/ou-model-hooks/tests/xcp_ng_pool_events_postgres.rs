//! Live PostgreSQL parity tests for `ou_model_hooks::xcp_ng_events::PgXcpNgPoolEventsStore`
//! (mirroring Node's `XcpNgPoolEventWritesPostgres.test.ts`):
//! - VM backup updates enforce the `lastBackupAt` dominance guard, advance
//!   `lastSuccessfulBackupAt` monotonically via `GREATEST`, and chunk cleanly past 200 VMs.
//! - VM backup intervals set and clear `backupExpectedIntervalInSeconds`.
//! - Host missing patches persist `missingPatchCount` and cap `missingPatches` at 200 items.
//! - Hook-free `write_pool` preserves absent columns and does NOT advance `updatedAt`.
//! - `write_feed` persists `XcpNgPoolFeed` rows with exact markdown, event type, and color.

use chrono::{DateTime, Duration, Utc};
use ou_model_hooks::xcp_ng_events::processing::{FEED_EVENT_HA_CHANGED, GREEN_500};
use ou_model_hooks::xcp_ng_events::{
    ColumnPatch, PgXcpNgPoolEventsStore, XcpNgBackupStatus, XcpNgEventReadProblems,
    XcpNgEventSource, XcpNgFeedLine, XcpNgHostPatches, XcpNgMissingPatch, XcpNgPoolEventColumns,
    XcpNgPoolEventReadStatus, XcpNgPoolEventState, XcpNgPoolEventsStore, XcpNgVmBackupUpdate,
    XcpNgVmIntervalUpdate,
};
use ou_testkit::TestPgDatabase;
use serde_json::Value;
use sqlx::{PgPool, Row};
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
        r#"SELECT "feedInfoInMarkdown", "xcpNgPoolFeedEventType", "displayColor"
           FROM "XcpNgPoolFeed"
           WHERE "projectId" = $1 AND "xcpNgPoolId" = $2"#,
    )
    .bind(project_id)
    .bind(pool_id)
    .fetch_one(&pg)
    .await?;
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
