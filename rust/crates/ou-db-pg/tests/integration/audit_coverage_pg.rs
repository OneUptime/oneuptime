//! Live PostgreSQL coverage tests for `ou-db-pg` (#16213):
//! - `milestones.rs`: `ProjectMilestones` persistence, coalescing, `ProjectUsageChanged`, analytics
//!   sink, FK handling, `note_second_member_joined`, `note_clickhouse_insert`, `ProjectMilestonesRelay`.
//! - `data_check_health.rs`: `read_check_health_rows`, `monitors_with_open_public_alerts`,
//!   `monitors_with_open_private_alerts`, `refresh_checks`, and `write_health_of`.
//! - `release.rs` & `baseline.rs`: `applied_rust_migrations`, `apply_pending_bridge_migrations`,
//!   `apply_bridge_migrations`, and `run_release_migrations`.
//! - `query_timeout.rs`: `CancelOnTimeoutPool` & `TimedTransaction` edge paths (reaper/close,
//!   disabled timeout, commit/rollback/poisoned/drop).
//! - `service/uniqueness.rs`: live PG SQL paths for `@UniqueColumnBy`, `@UniqueColumnsTogether`,
//!   `@UniqueNameWhenRequired`, archived conflicts, `taken_by` visibility, and `row_write_sql` diff.
//! - `read_replica.rs`: `MarkingRealtimeEmitter` wrapper and `ReplicaReads` lifecycle.

use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::baseline::BRIDGE_TYPEORM_MIGRATIONS;
use ou_db_pg::data_check_health::{
    monitors_with_open_private_alerts, monitors_with_open_public_alerts, read_check_health_rows,
    refresh_checks, write_health_of, DataCheckHealth,
};
use ou_db_pg::milestones::{
    ActivationMilestone, MilestoneAnalyticsEvent, MilestoneAnalyticsSink, ProjectMilestones,
    ProjectMilestonesRelay,
};
use ou_db_pg::read_replica::{MarkingRealtimeEmitter, ReadReplicaRouter, ReadReplicaStats};
use ou_db_pg::release::{
    applied_rust_migrations, apply_pending_bridge_migrations, first_rust_migration_at,
    run_release_migrations, rust_schema_migrations,
};
use ou_db_pg::{
    AccessChange, AccessChangeAnnouncer, AccessChangeRelay, Baseline, CancelOnTimeoutPool, DbError,
    InteractionProps, MigrationOptions, PgService, PgServiceConfig, RealtimeEvent,
    RecordingRealtimeEmitter, SendFuture, SqlxPgExecutor, UpdateBy, UserPermission,
    UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgPoolOptions;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("missing table {name}"))
}

fn obj(value: Value) -> Result<Map<String, Value>, String> {
    match value {
        Value::Object(m) => Ok(m),
        other => Err(format!("expected object, got {other}")),
    }
}

#[derive(Debug, Default)]
struct RecordingAnnouncer {
    changes: Mutex<Vec<AccessChange>>,
}

#[async_trait]
impl AccessChangeAnnouncer for RecordingAnnouncer {
    async fn announce(&self, change: AccessChange) {
        self.changes.lock().push(change);
    }
}

#[derive(Debug, Default)]
struct RecordingAnalytics {
    events: Mutex<Vec<MilestoneAnalyticsEvent>>,
}

#[async_trait]
impl MilestoneAnalyticsSink for RecordingAnalytics {
    async fn capture(&self, event: MilestoneAnalyticsEvent) {
        self.events.lock().push(event);
    }
}

#[tokio::test]
async fn milestones_persist_coalesce_announce_usage_and_record_second_member() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let no_email_project = Uuid::new_v4();
    let user_1 = Uuid::new_v4();
    let user_2 = Uuid::new_v4();
    let team_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "planName", "createdOwnerEmail", "version")
           VALUES ($1, 'Acme', 'acme', 'Growth', 'founder@acme.test', 1),
                  ($2, 'NoEmail', 'no-email', 'Free', '   ', 1)"#,
    )
    .bind(project_id)
    .bind(no_email_project)
    .execute(&pool)
    .await?;

    let announcer = Arc::new(RecordingAnnouncer::default());
    let access_relay = AccessChangeRelay::new();
    assert!(access_relay.relay_to(announcer.clone()));
    let analytics = Arc::new(RecordingAnalytics::default());

    let milestones = Arc::new(ProjectMilestones::new(
        pool.clone(),
        access_relay.clone(),
        Some(analytics.clone()),
    ));
    assert!(format!("{milestones:?}").contains("has_analytics: true"));

    // Invalid project UUID is silently ignored.
    assert!(
        !milestones
            .reach("not-a-uuid", ActivationMilestone::FirstMonitorCreated, None)
            .await
    );

    // Concurrent calls coalesce so exactly one inserts and emits analytics.
    let pid_str = project_id.to_string();
    let (r1, r2) = tokio::join!(
        milestones.reach(&pid_str, ActivationMilestone::FirstLogsReceived, None),
        milestones.reach(&pid_str, ActivationMilestone::FirstLogsReceived, None),
    );
    assert_ne!(r1, r2, "exactly one coalesced caller must insert");
    assert!(milestones.is_known_reached(&pid_str, ActivationMilestone::FirstLogsReceived));
    // Memo hit returns false immediately.
    assert!(
        !milestones
            .reach(&pid_str, ActivationMilestone::FirstLogsReceived, None)
            .await
    );
    // Telemetry milestone announces ProjectUsageChanged and captures analytics.
    assert!(announcer.changes.lock().iter().any(|c| matches!(
        c,
        AccessChange::ProjectUsageChanged { project_id: p } if p == &pid_str
    )));
    {
        let events = analytics.events.lock();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].distinct_id, "founder@acme.test");
        assert_eq!(events[0].plan, "Growth");
        assert_eq!(events[0].event_name, "activation/first_logs_received");
    }

    // Fresh instance hitting existing DB row takes ON CONFLICT DO NOTHING branch.
    let fresh = ProjectMilestones::new(pool.clone(), access_relay.clone(), Some(analytics.clone()));
    assert!(
        !fresh
            .reach(&pid_str, ActivationMilestone::FirstLogsReceived, None)
            .await
    );
    assert!(fresh.is_known_reached(&pid_str, ActivationMilestone::FirstLogsReceived));

    // Missing project triggers FK 23503 and memoizes silently.
    let ghost = Uuid::new_v4().to_string();
    assert!(
        !milestones
            .reach(&ghost, ActivationMilestone::FirstMonitorCreated, None)
            .await
    );
    assert!(milestones.is_known_reached(&ghost, ActivationMilestone::FirstMonitorCreated));

    // Project with blank createdOwnerEmail inserts row without capturing analytics.
    let no_email_str = no_email_project.to_string();
    assert!(
        milestones
            .reach(
                &no_email_str,
                ActivationMilestone::FirstMonitorCreated,
                None
            )
            .await
    );
    assert_eq!(analytics.events.lock().len(), 1);

    // Second member joined: 0/1 members -> false, 2 distinct accepted members -> true.
    assert!(!milestones.note_second_member_joined("not-a-uuid").await);
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "slug", "version")
           VALUES ($1, 'u1@acme.test', 'u1', 1), ($2, 'u2@acme.test', 'u2', 1)"#,
    )
    .bind(user_1)
    .bind(user_2)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'Core', 'core', 1)"#)
        .bind(team_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
           VALUES ($1, $2, $3, true, 1)"#,
    )
    .bind(project_id)
    .bind(team_id)
    .bind(user_1)
    .execute(&pool)
    .await?;
    assert!(!milestones.note_second_member_joined(&pid_str).await);
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
           VALUES ($1, $2, $3, true, 1)"#,
    )
    .bind(project_id)
    .bind(team_id)
    .bind(user_2)
    .execute(&pool)
    .await?;
    assert!(milestones.note_second_member_joined(&pid_str).await);
    // Already known reached -> false.
    assert!(!milestones.note_second_member_joined(&pid_str).await);

    // ProjectMilestonesRelay::filled + background methods + note_clickhouse_insert.
    let relay = ProjectMilestonesRelay::filled(milestones.clone());
    assert!(relay.get().is_some());
    assert!(format!("{relay:?}").contains("filled: true"));
    relay.reach_in_background(
        &pid_str,
        ActivationMilestone::FirstCheckResultReceived,
        None,
    );
    relay.note_second_member_joined_in_background(&pid_str);

    // Unknown table skipped; SpanItemV3 batch triggers FirstTracesReceived + FirstLlmCallsReceived.
    milestones.note_clickhouse_insert("MonitorLogV4", b"{}");
    let ndjson = format!(
        "\nnot-json\n{{\"projectId\":\"\"}}\n{{\"projectId\":\"{pid_str}\",\"isLlmSpan\":true}}\n{{\"projectId\":\"{pid_str}\",\"isLlmSpan\":1}}\n"
    );
    milestones.note_clickhouse_insert("oneuptime.SpanItemV3Local", ndjson.as_bytes());
    // They are written down behind the calls.
    for milestone in [
        ActivationMilestone::FirstTracesReceived,
        ActivationMilestone::FirstLlmCallsReceived,
        ActivationMilestone::FirstCheckResultReceived,
    ] {
        let is_reached = async {
            while !milestones.is_known_reached(&pid_str, milestone) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), is_reached)
            .await
            .map_err(|_| format!("{milestone:?} is not reached"))?;
    }

    Ok(())
}

#[tokio::test]
async fn data_check_health_refreshes_rows_and_respects_public_vs_private_and_resolved_alerts(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let store_id = Uuid::new_v4();
    let asset_id = Uuid::new_v4();
    let status_id = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    let state_open = Uuid::new_v4();
    let state_resolved = Uuid::new_v4();
    let mon_open = Uuid::new_v4();
    let mon_private_only = Uuid::new_v4();
    let mon_resolved_only = Uuid::new_v4();
    let mon_of_no_check = Uuid::new_v4();
    let chk_failing = Uuid::new_v4();
    let chk_passing = Uuid::new_v4();
    let chk_already_kept = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'DO', 'do', 1)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "projectId", "name", "kind", "storeKey", "version")
           VALUES ($1, $2, 'Warehouse', 'Postgres', 'wh-1', 1)"#,
    )
    .bind(store_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataAsset" ("_id", "projectId", "dataStoreId", "name", "assetKey", "version")
           VALUES ($1, $2, $3, 'orders', 'public.orders', 1)"#,
    )
    .bind(asset_id)
    .bind(project_id)
    .bind(store_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "version")
           VALUES ($1, $2, 'Operational', 'operational', '#00ff00', 1, 1)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    for (mid, slug) in [
        (mon_open, "m-open"),
        (mon_private_only, "m-priv"),
        (mon_resolved_only, "m-res"),
        (mon_of_no_check, "m-none"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "version")
               VALUES ($1, $2, $3, $3, 'Manual', $4, 1)"#,
        )
        .bind(mid)
        .bind(project_id)
        .bind(slug)
        .bind(status_id)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version")
           VALUES ($1, $2, 'Critical', 'critical', '#ff0000', 1, 1)"#,
    )
    .bind(sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isResolvedState", "version")
           VALUES ($1, $3, 'Triggered', '#ff0000', 1, false, 1),
                  ($2, $3, 'Resolved', '#00ff00', 2, true, 1)"#,
    )
    .bind(state_open)
    .bind(state_resolved)
    .bind(project_id)
    .execute(&pool)
    .await?;
    // Open public alert on mon_open; open PRIVATE alerts on mon_private_only and mon_of_no_check;
    // resolved alerts, a private one among them, on mon_resolved_only.
    sqlx::query(
        r#"INSERT INTO "Alert" ("projectId", "title", "alertSeverityId", "currentAlertStateId", "monitorId", "isPrivate", "version")
           VALUES ($1, 'Open Public', $2, $3, $5, false, 1),
                  ($1, 'Open Private', $2, $3, $6, true, 1),
                  ($1, 'Open Private of No Check', $2, $3, $8, true, 1),
                  ($1, 'Resolved', $2, $4, $7, false, 1),
                  ($1, 'Resolved Private', $2, $4, $7, true, 1)"#,
    )
    .bind(project_id)
    .bind(sev_id)
    .bind(state_open)
    .bind(state_resolved)
    .bind(mon_open)
    .bind(mon_private_only)
    .bind(mon_resolved_only)
    .bind(mon_of_no_check)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "DataCheck" ("_id", "projectId", "dataAssetId", "name", "checkType", "isEnabled", "lastRunAt", "lastRunStatus", "monitorId", "health", "healthRank", "version")
           VALUES ($1, $4, $5, 'Check Failing', 'RowCount', true, $9, 'Ran', $6, NULL, NULL, 1),
                  ($2, $4, $5, 'Check Passing', 'RowCount', true, $9, 'Ran', $7, NULL, NULL, 1),
                  ($3, $4, $5, 'Check Kept', 'RowCount', false, NULL, NULL, $8, 'Off', 5, 1)"#,
    )
    .bind(chk_failing)
    .bind(chk_passing)
    .bind(chk_already_kept)
    .bind(project_id)
    .bind(asset_id)
    .bind(mon_open)
    .bind(mon_private_only)
    .bind(mon_resolved_only)
    .bind(now)
    .execute(&pool)
    .await?;

    assert!(monitors_with_open_public_alerts(&pool, project_id, &[])
        .await?
        .is_empty());
    let open = monitors_with_open_public_alerts(
        &pool,
        project_id,
        &[mon_open, mon_private_only, mon_resolved_only],
    )
    .await?;
    assert_eq!(open, HashSet::from([mon_open]));
    assert_eq!(
        monitors_with_open_private_alerts(&pool, project_id).await?,
        HashSet::from([mon_private_only])
    );

    assert_eq!(refresh_checks(&pool, &[], Some(project_id)).await, 0);
    // Duplicate IDs are deduped; chk_already_kept is skipped; 2 checks updated.
    let updated = refresh_checks(
        &pool,
        &[chk_failing, chk_failing, chk_passing, chk_already_kept],
        Some(project_id),
    )
    .await;
    assert_eq!(updated, 2);

    let rows = read_check_health_rows(
        &pool,
        &[chk_failing, chk_passing, chk_already_kept],
        Some(project_id),
    )
    .await?;
    assert_eq!(rows.len(), 3);
    let by_id: BTreeMap<Uuid, _> = rows.iter().map(|r| (r.id, r)).collect();
    assert_eq!(
        by_id.get(&chk_failing).and_then(|r| r.health.as_deref()),
        Some(DataCheckHealth::Failing.as_str())
    );
    assert_eq!(
        by_id.get(&chk_passing).and_then(|r| r.health.as_deref()),
        Some(DataCheckHealth::Passing.as_str())
    );
    // Re-writing unchanged rows writes 0.
    assert_eq!(write_health_of(&pool, &rows).await, 0);

    // The alert is resolved while its check is written as failing: it ends as passing.
    sqlx::query(
        r#"UPDATE "DataCheck" SET "health" = 'Passing', "healthRank" = 2 WHERE "_id" = $1"#,
    )
    .bind(chk_failing)
    .execute(&pool)
    .await?;
    sqlx::raw_sql(
        r#"CREATE FUNCTION resolve_meanwhile() RETURNS trigger LANGUAGE plpgsql AS
               $$ BEGIN
                   UPDATE "Alert" SET "currentAlertStateId" =
                       (SELECT "_id" FROM "AlertState" WHERE "isResolvedState");
                   RETURN NEW;
               END $$;
           CREATE TRIGGER resolve_meanwhile BEFORE UPDATE ON "DataCheck"
               FOR EACH ROW EXECUTE FUNCTION resolve_meanwhile()"#,
    )
    .execute(&pool)
    .await?;
    let written = refresh_checks(&pool, &[chk_failing], Some(project_id)).await;
    assert_eq!(written, 2, "as failing, and as passing again");
    let rows = read_check_health_rows(&pool, &[chk_failing], None).await?;
    let health = rows[0].health.as_deref();
    assert_eq!(health, Some(DataCheckHealth::Passing.as_str()));
    Ok(())
}

/// A run of dbt brings 2,500 results, more than twice as many as are read at once: each test has
/// its health afterwards, the last one's too.
#[tokio::test]
async fn data_check_health_is_refreshed_for_every_check_of_a_long_run() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let asset_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'DO', 'do', 1)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"WITH store AS (
               INSERT INTO "DataStore" ("projectId", "name", "storeKey", "kind", "version")
               VALUES ($2, 'Warehouse', 'manual:wh', 'PostgreSQL', 1) RETURNING "_id"
           )
           INSERT INTO "DataAsset" ("_id", "projectId", "dataStoreId", "name", "assetKey", "version")
           SELECT $1, $2, "_id", 'orders', 'public.orders', 1 FROM store"#,
    )
    .bind(asset_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let ids: Vec<Uuid> = (0..2_500).map(|_| Uuid::new_v4()).collect();
    sqlx::query(
        r#"INSERT INTO "DataCheck" ("_id", "projectId", "dataAssetId", "name", "checkType", "lastRunAt",
                                    "lastRunStatus", "version")
           SELECT test."id", $2, $3, 'test_' || test."n", 'dbt Test', now(),
                  CASE test."n" WHEN 2500 THEN 'Failed' ELSE 'Passed' END, 1
           FROM unnest($1::uuid[]) WITH ORDINALITY AS test("id", "n")"#,
    )
    .bind(&ids)
    .bind(project_id)
    .bind(asset_id)
    .execute(&pool)
    .await?;

    assert_eq!(refresh_checks(&pool, &ids, Some(project_id)).await, 2_500);
    let by_health: Vec<(Option<String>, i64)> = sqlx::query_as(
        r#"SELECT "health", COUNT(*) FROM "DataCheck" GROUP BY "health" ORDER BY "health""#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        by_health,
        [
            (Some("Failing".to_string()), 1),
            (Some("Passing".to_string()), 2_499)
        ]
    );
    Ok(())
}

#[tokio::test]
async fn release_and_bridge_migrations_apply_idempotently_and_run_before_applying() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let baseline = Baseline::embedded()?;
    let migrations = rust_schema_migrations();

    // On a freshly migrated pool, run_release_migrations is idempotent; check applied_rust_migrations.
    let _ran = run_release_migrations(&pool).await?;
    let mut conn = pool.acquire().await?;
    let applied_after = applied_rust_migrations(&mut conn).await?;
    assert_eq!(applied_after.len(), migrations.len());
    drop(conn);
    // This server has written to the database since its first migration.
    sqlx::query(
        r#"UPDATE public.ou_schema_migrations SET "appliedAt" = '2026-12-01T08:00:00Z'
           WHERE "timestamp" = (SELECT max("timestamp") FROM public.ou_schema_migrations)"#,
    )
    .execute(&pool)
    .await?;
    let since = first_rust_migration_at(&pool).await?;
    assert_eq!(
        since.map(|at| at.to_rfc3339()).as_deref(),
        Some("2026-12-01T08:00:00+00:00")
    );

    // Also cover the "table absent" branch of applied_rust_migrations on a fresh empty DB.
    let empty_db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
    let empty_pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(empty_db.url())
        .await?;
    let mut empty_conn = empty_pool.acquire().await?;
    assert!(applied_rust_migrations(&mut empty_conn).await?.is_empty());
    drop(empty_conn);
    assert_eq!(first_rust_migration_at(&empty_pool).await?, None);
    empty_pool.close().await;

    // Simulate a database missing the last bridge migration row so apply_pending_bridge_migrations
    // acquires the advisory lock, invokes before_applying, and applies the idempotent bridge SQL.
    if let Some(last_bridge) = BRIDGE_TYPEORM_MIGRATIONS.last() {
        sqlx::query("DELETE FROM public.migrations WHERE name = $1")
            .bind(last_bridge.name)
            .execute(&pool)
            .await?;

        let seen_pending = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_clone = seen_pending.clone();
        let before = move |names: Vec<String>| -> SendFuture<'static, Result<(), String>> {
            let sink = seen_clone.clone();
            Box::pin(async move {
                *sink.lock() = names;
                Ok(())
            })
        };
        let (applied, callback_ran) = apply_pending_bridge_migrations(
            &pool,
            baseline,
            &migrations,
            MigrationOptions::default(),
            &before,
        )
        .await?;
        assert!(callback_ran);
        assert!(applied.contains(&last_bridge.name.to_string()));
        assert!(seen_pending.lock().contains(&last_bridge.name.to_string()));
    }
    Ok(())
}

#[tokio::test]
async fn query_timeout_pool_and_timed_transaction_edge_paths() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let small_pool = PgPoolOptions::new()
        .max_connections(3)
        .connect(
            std::env::var("OU_TEST_PG_URL")
                .unwrap_or_else(|_| "postgres://postgres:postgres@127.0.0.1:55433/postgres".into())
                .as_str(),
        )
        .await?;

    let disabled = CancelOnTimeoutPool::from_process_default(pool.clone()).with_query_timeout(None);
    assert!(format!("{disabled:?}").contains("CancelOnTimeoutPool"));
    assert_eq!(disabled.pool().size(), pool.size());
    let one: i32 = disabled
        .execute_with(|conn| {
            Box::pin(async move { sqlx::query_scalar("SELECT 1").fetch_one(conn).await })
        })
        .await?;
    assert_eq!(one, 1);

    // TimedTransaction: Debug, run, commit, rollback, drop-without-finish.
    let timed = CancelOnTimeoutPool::new(small_pool.clone(), Some(Duration::from_secs(20)));
    let mut tx = timed.begin().await?;
    assert!(format!("{tx:?}").contains("TimedTransaction"));
    let v: i32 = tx
        .run(|conn| Box::pin(async move { sqlx::query_scalar("SELECT 3").fetch_one(conn).await }))
        .await?;
    assert_eq!(v, 3);
    tx.commit().await?;

    let tx_rb = timed.begin().await?;
    tx_rb.rollback().await?;

    // Dropping an uncommitted transaction closes the connection cleanly.
    let tx_drop = timed.begin().await?;
    drop(tx_drop);

    // Poisoned transaction after statement timeout refuses subsequent run & commit, allows rollback.
    let short_tx_pool = CancelOnTimeoutPool::new(small_pool.clone(), Some(Duration::from_secs(1)));
    let mut poisoned_tx = short_tx_pool.begin().await?;
    let slow_err = poisoned_tx
        .run(|conn| {
            Box::pin(async move {
                sqlx::query("SELECT pg_sleep(5)").execute(conn).await?;
                Ok(())
            })
        })
        .await;
    assert!(slow_err.is_err());
    let not_sent = poisoned_tx
        .run(|conn| {
            Box::pin(async move {
                sqlx::query_scalar::<_, i32>("SELECT 1")
                    .fetch_one(conn)
                    .await
            })
        })
        .await;
    assert!(not_sent
        .err()
        .is_some_and(|e| e.to_string().contains("was not sent")));
    poisoned_tx.rollback().await?;

    // Commit on a poisoned transaction also refuses without sending.
    let mut poisoned_tx2 = short_tx_pool.begin().await?;
    let _ = poisoned_tx2
        .run(|conn| {
            Box::pin(async move {
                sqlx::query("SELECT pg_sleep(5)").execute(conn).await?;
                Ok(())
            })
        })
        .await;
    let commit_err = poisoned_tx2.commit().await;
    assert!(commit_err
        .err()
        .is_some_and(|e| e.to_string().contains("was not sent")));

    // Closing the underlying pool causes the background reaper to wake and exit cleanly.
    timed.begin().await?.commit().await?;
    small_pool.close().await;
    Ok(())
}

#[tokio::test]
async fn live_pg_uniqueness_constraints_taken_by_redaction_and_row_write_sql_diff() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let status_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "requireUniqueNames", "version")
           VALUES ($1, 'Uniq', 'uniq', true, 1)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "version")
           VALUES ($1, $2, 'Up', 'up', '#00ff00', 1, 1)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let realtime = Arc::new(RecordingRealtimeEmitter::default());
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            realtime_emitter: Some(realtime.clone()),
            ..PgServiceConfig::default()
        },
    );
    let root = InteractionProps::root();
    let pid = project_id.to_string();
    let mut owner = InteractionProps::for_user(user_id.to_string(), Some(pid.clone()));
    owner.user_tenant_access_permission.insert(
        pid.clone(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
    );

    // 1. Live PG @UniqueColumnBy (AlertSeverity.name): active conflict + multi-row clash.
    let sev_tbl = table("AlertSeverity")?;
    let l1 = service
        .create(
            sev_tbl,
            obj(json!({ "projectId": pid, "name": "Backend", "color": "#112233", "order": 1 }))?,
            &owner,
            Vec::new(),
        )
        .await?;
    let l1_id = l1
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("l1 id")?
        .to_string();
    let l2 = service
        .create(
            sev_tbl,
            obj(json!({ "projectId": pid, "name": "Frontend", "color": "#445566", "order": 2 }))?,
            &owner,
            Vec::new(),
        )
        .await?;
    let l2_id = l2
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("l2 id")?
        .to_string();

    let dup_label = service
        .create(
            sev_tbl,
            obj(json!({ "projectId": pid, "name": "backend", "color": "#112233", "order": 3 }))?,
            &owner,
            Vec::new(),
        )
        .await;
    assert!(
        matches!(dup_label, Err(DbError::NameTaken { ref taken_by, .. }) if taken_by.is_some()),
        "{dup_label:?}"
    );
    // Multi-row update clash on PG.
    let clash_update = service
        .update_by(
            sev_tbl,
            UpdateBy::new(
                obj(json!({ "_id": { "_type": "Includes", "value": [l1_id, l2_id] } }))?,
                obj(json!({ "name": "SameSeverity" }))?,
                owner.clone(),
            ),
        )
        .await;
    assert!(
        matches!(clash_update, Err(DbError::BadData(ref m)) if m.contains("Rename one at a time")),
        "{clash_update:?}"
    );
    // Single-row rename onto another row's name triggers exclude_id SQL conflict on PG.
    let rename_conflict = service
        .update_by(
            sev_tbl,
            UpdateBy::new(
                obj(json!({ "_id": l2_id }))?,
                obj(json!({ "name": "BACKEND" }))?,
                owner.clone(),
            ),
        )
        .await;
    assert!(
        matches!(rename_conflict, Err(DbError::NameTaken { .. })),
        "{rename_conflict:?}"
    );
    // update_columns_by_id_without_hooks updates existing row (true) and misses absent row (false).
    assert!(
        service
            .update_columns_by_id_without_hooks(
                sev_tbl,
                Uuid::parse_str(&l2_id)?,
                obj(json!({ "description": "no-hook-write" }))?,
            )
            .await?
    );
    assert!(
        !service
            .update_columns_by_id_without_hooks(
                sev_tbl,
                Uuid::new_v4(),
                obj(json!({ "description": "ghost" }))?,
            )
            .await?
    );

    // 2. Live PG @UniqueColumnsTogether (ApiKeyCustomRole: apiKeyId + customRoleId)
    //    and non-name @UniqueColumnBy (ApiKeyPermission.permission).
    let ak_id = Uuid::new_v4();
    let cr_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ApiKey" ("_id", "projectId", "name", "slug", "apiKey", "expiresAt", "version")
           VALUES ($1, $2, 'K1', 'k1', $3, now() + interval '1 year', 1)"#,
    )
    .bind(ak_id)
    .bind(project_id)
    .bind(Uuid::new_v4().to_string())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CustomRole" ("_id", "projectId", "name", "slug", "version")
           VALUES ($1, $2, 'R1', 'r1', 1)"#,
    )
    .bind(cr_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let akp_tbl = table("ApiKeyPermission")?;
    let _ = service
        .create(
            akp_tbl,
            obj(json!({ "projectId": pid, "apiKeyId": ak_id.to_string(), "permission": "ReadIncident" }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let dup_perm = service
        .create(
            akp_tbl,
            obj(json!({ "projectId": pid, "apiKeyId": ak_id.to_string(), "permission": "ReadIncident" }))?,
            &root,
            Vec::new(),
        )
        .await;
    assert!(
        matches!(dup_perm, Err(DbError::ValueTaken { .. })),
        "{dup_perm:?}"
    );
    let akcr_tbl = table("ApiKeyCustomRole")?;
    let _ = service
        .create(
            akcr_tbl,
            obj(json!({ "projectId": pid, "apiKeyId": ak_id.to_string(), "customRoleId": cr_id.to_string() }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let dup_together = service
        .create(
            akcr_tbl,
            obj(json!({ "projectId": pid, "apiKeyId": ak_id.to_string(), "customRoleId": cr_id.to_string() }))?,
            &root,
            Vec::new(),
        )
        .await;
    assert!(
        matches!(&dup_together, Err(DbError::ValueTaken { message, .. }) if message == "This API key already has this role."),
        "{dup_together:?}"
    );

    // 3. Live PG @UniqueNameWhenRequired (Monitor.name) + archived conflict + row_write_sql diff.
    let mon_tbl = table("Monitor")?;
    let m1 = service
        .create(
            mon_tbl,
            obj(json!({
                "projectId": pid,
                "name": "Payments API",
                "monitorType": "Manual",
                "currentMonitorStatusId": status_id.to_string()
            }))?,
            &owner,
            Vec::new(),
        )
        .await?;
    let m1_id = m1
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("m1 id")?
        .to_string();
    let dup_mon = service
        .create(
            mon_tbl,
            obj(json!({
                "projectId": pid,
                "name": "  payments   api ",
                "monitorType": "Manual",
                "currentMonitorStatusId": status_id.to_string()
            }))?,
            &owner,
            Vec::new(),
        )
        .await;
    assert!(matches!(dup_mon, Err(DbError::NameTaken { .. })));

    // Archive m1 directly and verify archived wording on live PG.
    sqlx::query(r#"UPDATE "Monitor" SET "isArchived" = true WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(&m1_id)?)
        .execute(&pool)
        .await?;
    let arch_mon = service
        .create(
            mon_tbl,
            obj(json!({
                "projectId": pid,
                "name": "Payments API",
                "monitorType": "Manual",
                "currentMonitorStatusId": status_id.to_string()
            }))?,
            &owner,
            Vec::new(),
        )
        .await;
    assert!(
        matches!(arch_mon, Err(DbError::NameTaken { ref message, .. }) if message.contains("archived")),
        "{arch_mon:?}"
    );

    // Live PG row_write_sql diff: changing a column via SQL expression emits a realtime update,
    // while an idempotent SQL expression producing the same value emits none.
    let mut ub = UpdateBy::new(obj(json!({ "_id": m1_id }))?, Map::new(), root.clone());
    ub.row_write_sql
        .insert("description".to_string(), "'computed-on-pg'".to_string());
    let rt_before = realtime.events().len();
    service.update_by(mon_tbl, ub).await?;
    assert_eq!(realtime.events().len(), rt_before + 1);

    // Repeating the exact same SQL result produces no change -> no realtime event.
    let mut ub_same = UpdateBy::new(obj(json!({ "_id": m1_id }))?, Map::new(), root.clone());
    ub_same
        .row_write_sql
        .insert("description".to_string(), "'computed-on-pg'".to_string());
    let rt_before2 = realtime.events().len();
    service.update_by(mon_tbl, ub_same).await?;
    assert_eq!(realtime.events().len(), rt_before2);

    // 4. MarkingRealtimeEmitter without replica returns inner; with replica marks & forwards all methods.
    let no_replica = Arc::new(ReadReplicaRouter::new(false));
    let wrapped_noop = MarkingRealtimeEmitter::wrap(realtime.clone(), no_replica);
    wrapped_noop
        .emit_realtime(RealtimeEvent {
            table_name: "Monitor".to_string(),
            event_type: "update".to_string(),
            record_id: m1_id.clone(),
            tenant_id: Some(pid.clone()),
        })
        .await;
    let valkey = Arc::new(ou_cache::LocalCacheBackend::new(1024));
    let with_replica = Arc::new(
        ReadReplicaRouter::new(true)
            .with_marks(valkey)
            .with_window(Duration::from_secs(5))
            .with_stats(Arc::new(ReadReplicaStats::default())),
    );
    let wrapped = MarkingRealtimeEmitter::wrap(realtime.clone(), with_replica);
    let ev = RealtimeEvent {
        table_name: "Monitor".to_string(),
        event_type: "update".to_string(),
        record_id: m1_id.clone(),
        tenant_id: Some(pid.clone()),
    };
    wrapped.emit_realtime(ev.clone()).await;
    let _ = wrapped
        .decide_before_update(
            mon_tbl,
            &[(pid.clone(), vec![m1_id.clone()])],
            &["name".to_string()],
        )
        .await;
    wrapped.emit_realtime_update(ev.clone(), None).await;
    let _ = wrapped.decide_before_delete(mon_tbl, &[], &root).await;
    wrapped.emit_realtime_delete(ev, None).await;

    // 5. PgService accessors (milestones lazy init, reach_milestone_in_background, encryption_secret, etc.)
    let svc_with_access = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )
    .with_access_changes(AccessChangeRelay::new());
    assert!(svc_with_access.primary_pool().is_some());
    assert!(svc_with_access.audit_emitter().is_none());
    let _ = svc_with_access.encryption_secret();
    let _ = svc_with_access.replica_router();
    assert!(svc_with_access.milestones().is_some());
    svc_with_access.reach_milestone_in_background(
        pid.clone(),
        ActivationMilestone::FirstMonitorCreated,
        None,
    );
    let explicit_m = Arc::new(ProjectMilestones::new(
        pool.clone(),
        AccessChangeRelay::new(),
        None,
    ));
    let svc_explicit = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )
    .with_milestones(explicit_m);
    assert!(svc_explicit.milestones().is_some());

    // 6. ReplicaReads: healthy pool returns Some(1) and counts served_by_replica; closed pool falls back.
    let rep_stats = Arc::new(ReadReplicaStats::default());
    let rep_reads = ou_db_pg::read_replica::ReplicaReads::new(pool.clone(), rep_stats.clone())
        .with_query_timeout(Some(Duration::from_secs(2)));
    assert_eq!(rep_reads.pool().size(), pool.size());
    let _snap = rep_reads.pool_snapshot();
    assert_eq!(rep_reads.stats().routing().served_by_replica, 0);
    let res: Option<i32> = rep_reads
        .run_read(|conn| {
            Box::pin(async move { sqlx::query_scalar("SELECT 1").fetch_one(conn).await })
        })
        .await?;
    assert_eq!(res, Some(1));
    assert!(rep_reads.stats().routing().served_by_replica >= 1);

    let closed_pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(
            std::env::var("OU_TEST_PG_URL")
                .unwrap_or_else(|_| "postgres://postgres:postgres@127.0.0.1:55433/postgres".into())
                .as_str(),
        )
        .await?;
    closed_pool.close().await;
    let closed_rep = ou_db_pg::read_replica::ReplicaReads::new(
        closed_pool,
        Arc::new(ReadReplicaStats::default()),
    );
    // First call hits PoolClosed -> is_replica_failure? Either Err or Ok(None); if Ok(None) second hits left_alone.
    let _ = closed_rep
        .run_read(|conn| {
            Box::pin(async move {
                sqlx::query_scalar::<_, i32>("SELECT 1")
                    .fetch_one(conn)
                    .await
            })
        })
        .await;
    let _ = closed_rep
        .run_read(|conn| {
            Box::pin(async move {
                sqlx::query_scalar::<_, i32>("SELECT 1")
                    .fetch_one(conn)
                    .await
            })
        })
        .await;

    // 7. read_audience_reader edge branches: empty narrowing rows, non-case subject, everybody-holds reading perms.
    let case_subj = ou_db_pg::ReadAudienceSubject {
        project_id,
        security_case_id: Some(Uuid::new_v4()),
        ..ou_db_pg::ReadAudienceSubject::default()
    };
    let inc_subj = ou_db_pg::ReadAudienceSubject {
        project_id,
        incident_id: Some(Uuid::new_v4()),
        ..ou_db_pg::ReadAudienceSubject::default()
    };
    assert!(ou_db_pg::read_audience_reader::subject_reading_permissions(&case_subj).is_some());
    assert!(ou_db_pg::read_audience_reader::subject_reading_permissions(&inc_subj).is_none());
    let empty_narrow =
        ou_db_pg::read_audience_reader::read_narrowing_permissions_of_readers(&pool, &case_subj)
            .await?;
    assert!(empty_narrow.owned_only_permissions.is_empty());
    let inc_narrow =
        ou_db_pg::read_audience_reader::read_narrowing_permissions_of_readers(&pool, &inc_subj)
            .await?;
    assert!(inc_narrow.labelled_permissions.is_empty());
    let dummy_row = ou_db_pg::read_audience_reader::ReadNarrowingRow {
        permission: "ReadProjectMonitor".to_string(),
        is_owned_only: false,
        team_id: None,
        api_key_id: None,
    };
    assert_eq!(
        ou_db_pg::read_audience_reader::read_rows_reaching_readers(
            &pool,
            project_id,
            vec![dummy_row.clone()],
            &[],
        )
        .await?
        .len(),
        1
    );
    assert_eq!(
        ou_db_pg::read_audience_reader::read_rows_reaching_readers(
            &pool,
            project_id,
            vec![dummy_row.clone()],
            &["Public".to_string()],
        )
        .await?
        .len(),
        1
    );
    assert_eq!(
        ou_db_pg::read_audience_reader::read_rows_reaching_readers(
            &pool,
            project_id,
            vec![dummy_row],
            &["ReadSecurityCase".to_string()],
        )
        .await?
        .len(),
        1
    );

    Ok(())
}
