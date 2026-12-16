//! Unit and live-PostgreSQL regression tests covering all confirmed data-loss,
//! broken SQL, status-literal, key-protection, ClickHouse disk-full pruning,
//! and stuck runbook timeout fixes in `ou-workers` (`#14397`, `#14406`,
//! `#14407`, `#14424`, `#14401`, `#14460`).

use crate::fixtures::{deps, run_job, TestResult};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use ou_crypto::{decrypt_with_rotation, encrypt, legacy_hash_bare, ENCRYPTED_VALUE_PREFIX};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::platform_jobs::{
    build_clickhouse_pruning_plan, build_drop_partition_sql, is_daily_partition_id,
    is_prunable_local_table, select_prunable_candidates, ClickhouseDiskSnapshot, ClickhousePartRow,
};
use ou_workers::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService, EVENT_INCIDENT_CREATED_OWNER,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

type MockResponder = Arc<dyn Fn(&str) -> (StatusCode, String) + Send + Sync>;

#[derive(Clone)]
struct MockClickHouseState {
    recorded_queries: Arc<Mutex<Vec<String>>>,
    responder: MockResponder,
}

async fn mock_clickhouse_handler(
    State(state): State<MockClickHouseState>,
    body: String,
) -> (StatusCode, String) {
    state.recorded_queries.lock().push(body.clone());
    (state.responder)(&body)
}

async fn spawn_mock_clickhouse(
    responder: MockResponder,
) -> Result<(ClickHouseClient, Arc<Mutex<Vec<String>>>), Box<dyn std::error::Error>> {
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let state = MockClickHouseState {
        recorded_queries: Arc::clone(&recorded),
        responder,
    };
    let app = Router::new()
        .route("/", post(mock_clickhouse_handler))
        .fallback(post(mock_clickhouse_handler))
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let client = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr}")))?;
    Ok((client, recorded))
}

async fn create_project(pool: &PgPool, name: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, $1, $2) RETURNING _id"#,
    )
    .bind(name)
    .bind(format!("proj-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

async fn create_user(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    let suffix = Uuid::new_v4().simple().to_string();
    sqlx::query_scalar(
        r#"INSERT INTO "User" (version, email, slug) VALUES (1, $1, $2) RETURNING _id"#,
    )
    .bind(format!("audit-{suffix}@example.com"))
    .bind(format!("audit-{suffix}"))
    .fetch_one(pool)
    .await
}

fn plain_sha256_hex(input: &str) -> String {
    let mut h = Sha256::new();
    h.update(input.as_bytes());
    hex::encode(h.finalize())
}

// ============================================================================
// 1. Unit Tests — ClickHouse Pruning Planner & DDL Builder (#14401)
// ============================================================================

#[test]
fn clickhouse_pruning_unit_protects_newest_stops_at_target_and_formats_ddl() -> TestResult {
    assert!(is_prunable_local_table("LogItemV3Local"));
    assert!(is_prunable_local_table("SpanItemV3Local"));
    assert!(is_prunable_local_table("MonitorLogV4Local"));
    assert!(is_prunable_local_table("ProfileSampleItemV3Local"));
    assert!(!is_prunable_local_table("LogItemV3"));
    assert!(!is_prunable_local_table("AuditLogLocal"));

    assert!(is_daily_partition_id("20260401"));
    assert!(!is_daily_partition_id("202604"));
    assert!(!is_daily_partition_id("20260401; DROP"));

    let rows = vec![
        // Disallowed distributed table name must be ignored
        ClickhousePartRow {
            shard_num: 1,
            host: "ch-1".to_string(),
            disk_name: "default".to_string(),
            table: "LogItemV3".to_string(),
            partition: "20260301".to_string(),
            partition_id: "20260301".to_string(),
            bytes: 20_000,
        },
        // Invalid partition ID must be ignored
        ClickhousePartRow {
            shard_num: 1,
            host: "ch-1".to_string(),
            disk_name: "default".to_string(),
            table: "LogItemV3Local".to_string(),
            partition: "202603".to_string(),
            partition_id: "202603".to_string(),
            bytes: 20_000,
        },
        // Three daily partitions on LogItemV3Local; 20260403 is newest and MUST be protected!
        ClickhousePartRow {
            shard_num: 1,
            host: "ch-1".to_string(),
            disk_name: "default".to_string(),
            table: "LogItemV3Local".to_string(),
            partition: "20260401".to_string(),
            partition_id: "20260401".to_string(),
            bytes: 10_000,
        },
        ClickhousePartRow {
            shard_num: 1,
            host: "ch-1".to_string(),
            disk_name: "default".to_string(),
            table: "LogItemV3Local".to_string(),
            partition: "20260402".to_string(),
            partition_id: "20260402".to_string(),
            bytes: 10_000,
        },
        ClickhousePartRow {
            shard_num: 1,
            host: "ch-1".to_string(),
            disk_name: "default".to_string(),
            table: "LogItemV3Local".to_string(),
            partition: "20260403".to_string(),
            partition_id: "20260403".to_string(),
            bytes: 10_000,
        },
        // SpanItemV3Local only has ONE partition -> newest, MUST be protected!
        ClickhousePartRow {
            shard_num: 1,
            host: "ch-1".to_string(),
            disk_name: "default".to_string(),
            table: "SpanItemV3Local".to_string(),
            partition: "20260401".to_string(),
            partition_id: "20260401".to_string(),
            bytes: 15_000,
        },
    ];

    let candidates = select_prunable_candidates(&rows);
    let ids: Vec<(&str, &str)> = candidates
        .iter()
        .map(|c| (c.table_name.as_str(), c.partition_id.as_str()))
        .collect();
    assert_eq!(
        ids,
        vec![
            ("LogItemV3Local", "20260401"),
            ("LogItemV3Local", "20260402"),
        ]
    );

    // Disk at 92% (92_000 / 100_000), target 85%: dropping ONE 10_000 partition brings it to 82% <= 85%,
    // so planner MUST stop after 1 partition and leave 20260402 untouched!
    let disks = vec![ClickhouseDiskSnapshot {
        shard_num: 1,
        host: "ch-1".to_string(),
        disk_name: "default".to_string(),
        path: "/var/lib/clickhouse".to_string(),
        free_in_bytes: 8_000,
        unreserved_in_bytes: 8_000,
        total_in_bytes: 100_000,
        used_in_bytes: 92_000,
        utilization_percent: 92.0,
    }];
    let plan = build_clickhouse_pruning_plan(&disks, &candidates, 85.0, 25);
    assert!(plan.target_reachable);
    assert_eq!(plan.partitions.len(), 1);
    assert_eq!(plan.partitions[0].table_name, "LogItemV3Local");
    assert_eq!(plan.partitions[0].partition_id, "20260401");
    assert!((plan.projected_max_utilization_percent - 82.0).abs() < 0.01);

    let clustered_sql =
        build_drop_partition_sql("oneuptime", "LogItemV3Local", "20260401", Some("prod"))?;
    assert_eq!(
        clustered_sql,
        "ALTER TABLE `oneuptime`.`LogItemV3Local` ON CLUSTER 'prod' DROP PARTITION ID '20260401' SETTINGS max_partition_size_to_drop = 0"
    );
    let local_sql = build_drop_partition_sql("oneuptime", "LogItemV3Local", "20260401", None)?;
    assert_eq!(
        local_sql,
        "ALTER TABLE `oneuptime`.`LogItemV3Local` DROP PARTITION ID '20260401' SETTINGS max_partition_size_to_drop = 0"
    );
    assert!(build_drop_partition_sql("oneuptime", "LogItemV3", "20260401", Some("prod")).is_err());
    assert!(build_drop_partition_sql("oneuptime", "LogItemV3Local", "bad", Some("prod")).is_err());
    Ok(())
}

// ============================================================================
// 2. #14397 Finding 1 — MonitorStatusTimeline retention spares open status rows
// ============================================================================

#[tokio::test]
async fn monitor_status_timeline_retention_spares_open_current_status_row() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());

    let project_id = create_project(&pool, "MonTimelineRetention").await?;
    let op_status: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus"
           (version, "projectId", name, slug, color, priority, "isOperationalState")
           VALUES (1, $1, 'Operational', 'operational', '#00ff00', 1, TRUE) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let monitor_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor"
           (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES (1, $1, 'Stable API', 'stable-api', 'Website', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(op_status)
    .fetch_one(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (_id, version, "monitorStatusHistoryRetentionInDays")
           VALUES ($1, 1, 400)
           ON CONFLICT (_id) DO UPDATE SET "monitorStatusHistoryRetentionInDays" = 400"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;

    let now = Utc::now();
    // Open current status row created 500 days ago (endsAt IS NULL) -> MUST SURVIVE!
    let open_row_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatusTimeline"
           (version, "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt", "createdAt", "updatedAt")
           VALUES (1, $1, $2, $3, $4, NULL, $4, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(monitor_id)
    .bind(op_status)
    .bind(now - ChronoDuration::days(500))
    .fetch_one(&pool)
    .await?;

    // Closed historical status row ended 450 days ago -> MUST BE PURGED!
    let ended_old_row_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatusTimeline"
           (version, "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt", "createdAt", "updatedAt")
           VALUES (1, $1, $2, $3, $4, $5, $4, $5) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(monitor_id)
    .bind(op_status)
    .bind(now - ChronoDuration::days(550))
    .bind(now - ChronoDuration::days(450))
    .fetch_one(&pool)
    .await?;

    // Closed historical status row ended 100 days ago (created 500d ago) -> MUST SURVIVE!
    let ended_recent_row_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatusTimeline"
           (version, "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt", "createdAt", "updatedAt")
           VALUES (1, $1, $2, $3, $4, $5, $4, $5) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(monitor_id)
    .bind(op_status)
    .bind(now - ChronoDuration::days(500))
    .bind(now - ChronoDuration::days(100))
    .fetch_one(&pool)
    .await?;

    // Old MonitorFeed row -> purged by createdAt
    let old_feed_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorFeed"
           (version, "projectId", "monitorId", "feedInfoInMarkdown", "monitorFeedEventType", "displayColor", "createdAt", "updatedAt")
           VALUES (1, $1, $2, 'Old status change', 'MonitorStatusUpdated', '#00ff00', $3, $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(monitor_id)
    .bind(now - ChronoDuration::days(450))
    .fetch_one(&pool)
    .await?;

    run_job(
        &deps,
        "HardDelete:HardDeleteOlderItemsInDatabase",
        JobDeadline::none(),
    )
    .await?;

    let remaining_timeline: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "_id" FROM "MonitorStatusTimeline" WHERE "monitorId" = $1"#)
            .bind(monitor_id)
            .fetch_all(&pool)
            .await?;
    assert!(
        remaining_timeline.contains(&open_row_id),
        "open current status row (endsAt IS NULL) must NEVER be deleted"
    );
    assert!(
        remaining_timeline.contains(&ended_recent_row_id),
        "row ended within retention window must survive even if createdAt is older"
    );
    assert!(
        !remaining_timeline.contains(&ended_old_row_id),
        "row ended before retention cutoff must be purged"
    );

    let feed_exists: bool =
        sqlx::query_scalar(r#"SELECT EXISTS(SELECT 1 FROM "MonitorFeed" WHERE "_id" = $1)"#)
            .bind(old_feed_id)
            .fetch_one(&pool)
            .await?;
    assert!(!feed_exists);
    Ok(())
}

// ============================================================================
// 3. #14397 Finding 2 — Inventory & RUM cleanup spares disconnected parents
// ============================================================================

#[tokio::test]
async fn inventory_cleanup_spares_disconnected_parents_and_honors_anchors() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());

    let project_id = create_project(&pool, "InventoryParity").await?;
    let now = Utc::now();

    // 1. Kubernetes: disconnected cluster keeps its resources; connected cluster prunes only stale ones
    let disconn_cluster: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesCluster"
           (version, "projectId", name, slug, "clusterIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'Offline K8s', 'offline-k8s', 'k8s-offline', 'disconnected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::days(10))
    .fetch_one(&pool)
    .await?;
    let disconn_res: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesResource"
           (version, "projectId", "kubernetesClusterId", kind, name, "lastSeenAt")
           VALUES (1, $1, $2, 'Pod', 'offline-pod', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(disconn_cluster)
    .bind(now - ChronoDuration::days(10))
    .fetch_one(&pool)
    .await?;

    let conn_cluster: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesCluster"
           (version, "projectId", name, slug, "clusterIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'Live K8s', 'live-k8s', 'k8s-live', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    let stale_k8s_res: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesResource"
           (version, "projectId", "kubernetesClusterId", kind, name, "lastSeenAt")
           VALUES (1, $1, $2, 'Pod', 'stale-pod', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(conn_cluster)
    .bind(now - ChronoDuration::minutes(60))
    .fetch_one(&pool)
    .await?;
    let slow_sync_k8s_res: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesResource"
           (version, "projectId", "kubernetesClusterId", kind, name, "lastSeenAt", "refreshIntervalMinutes")
           VALUES (1, $1, $2, 'Deployment', 'slow-deploy', $3, 30) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(conn_cluster)
    .bind(now - ChronoDuration::minutes(45))
    .fetch_one(&pool)
    .await?;
    let fresh_k8s_res: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesResource"
           (version, "projectId", "kubernetesClusterId", kind, name, "lastSeenAt")
           VALUES (1, $1, $2, 'Pod', 'fresh-pod', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(conn_cluster)
    .bind(now - ChronoDuration::minutes(2))
    .fetch_one(&pool)
    .await?;

    run_job(
        &deps,
        "Kubernetes:CleanupStaleResources",
        JobDeadline::none(),
    )
    .await?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "KubernetesResource" WHERE "_id" = $1)"#
        )
        .bind(disconn_res)
        .fetch_one(&pool)
        .await?,
        "disconnected KubernetesCluster must keep its resources"
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "KubernetesResource" WHERE "_id" = $1)"#
        )
        .bind(stale_k8s_res)
        .fetch_one(&pool)
        .await?,
        "stale resource on connected KubernetesCluster should be pruned"
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "KubernetesResource" WHERE "_id" = $1)"#
        )
        .bind(slow_sync_k8s_res)
        .fetch_one(&pool)
        .await?,
        "slow-synced resource within 3 * refreshIntervalMinutes must stay"
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "KubernetesResource" WHERE "_id" = $1)"#
        )
        .bind(fresh_k8s_res)
        .fetch_one(&pool)
        .await?,
        "fresh resource on connected KubernetesCluster must stay"
    );

    // 2. IoT: registered device marked isUp = FALSE instead of deleted; unregistered stale device deleted
    let fleet_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IoTFleet" (version, "projectId", name, slug, "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'Sensors', 'sensors', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IoTDeviceCredential" (version, "projectId", "iotFleetId", "externalId", "secretKey")
           VALUES (1, $1, $2, 'dev-registered', 'secret-iot')"#,
    )
    .bind(project_id)
    .bind(fleet_id)
    .execute(&pool)
    .await?;
    let reg_dev: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IoTDevice"
           (version, "projectId", "iotFleetId", kind, "externalId", "isUp", "lastSeenAt")
           VALUES (1, $1, $2, 'Sensor', 'dev-registered', TRUE, $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(fleet_id)
    .bind(now - ChronoDuration::hours(2))
    .fetch_one(&pool)
    .await?;
    let unreg_dev: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IoTDevice"
           (version, "projectId", "iotFleetId", kind, "externalId", "isUp", "lastSeenAt")
           VALUES (1, $1, $2, 'Sensor', 'dev-unregistered', TRUE, $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(fleet_id)
    .bind(now - ChronoDuration::hours(2))
    .fetch_one(&pool)
    .await?;
    // The fleet still reports a device: the others went quiet on their own.
    let reporting_dev: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IoTDevice"
           (version, "projectId", "iotFleetId", kind, "externalId", "isUp", "lastSeenAt")
           VALUES (1, $1, $2, 'Sensor', 'dev-reporting', TRUE, $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(fleet_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;

    // A connected fleet none of whose devices reports any more keeps them all,
    // as they were (Node's "never the whole inventory at once", #7439).
    let quiet_fleet: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IoTFleet" (version, "projectId", name, slug, "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'Quiet', 'quiet', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    let mut quiet_devices = Vec::new();
    for external_id in ["quiet-registered", "quiet-unregistered"] {
        quiet_devices.push(
            sqlx::query_scalar::<_, Uuid>(
                r#"INSERT INTO "IoTDevice"
                   (version, "projectId", "iotFleetId", kind, "externalId", "isUp", "lastSeenAt")
                   VALUES (1, $1, $2, 'Sensor', $3, TRUE, $4) RETURNING _id"#,
            )
            .bind(project_id)
            .bind(quiet_fleet)
            .bind(external_id)
            .bind(now - ChronoDuration::hours(2))
            .fetch_one(&pool)
            .await?,
        );
    }
    sqlx::query(
        r#"INSERT INTO "IoTDeviceCredential" (version, "projectId", "iotFleetId", "externalId", "secretKey")
           VALUES (1, $1, $2, 'quiet-registered', 'secret-quiet')"#,
    )
    .bind(project_id)
    .bind(quiet_fleet)
    .execute(&pool)
    .await?;

    run_job(&deps, "IoT:CleanupStaleResources", JobDeadline::none()).await?;
    for device in &quiet_devices {
        let is_up: Option<bool> =
            sqlx::query_scalar(r#"SELECT "isUp" FROM "IoTDevice" WHERE "_id" = $1"#)
                .bind(device)
                .fetch_optional(&pool)
                .await?;
        assert_eq!(
            is_up,
            Some(true),
            "a fleet none of whose devices reports keeps them as they were"
        );
    }
    let reporting_is_up: Option<bool> =
        sqlx::query_scalar(r#"SELECT "isUp" FROM "IoTDevice" WHERE "_id" = $1"#)
            .bind(reporting_dev)
            .fetch_optional(&pool)
            .await?;
    assert_eq!(reporting_is_up, Some(true));
    let reg_is_up: Option<bool> =
        sqlx::query_scalar(r#"SELECT "isUp" FROM "IoTDevice" WHERE "_id" = $1"#)
            .bind(reg_dev)
            .fetch_optional(&pool)
            .await?;
    assert_eq!(
        reg_is_up,
        Some(false),
        "registered IoTDevice must stay with isUp = FALSE instead of being deleted"
    );
    let unreg_exists: bool =
        sqlx::query_scalar(r#"SELECT EXISTS(SELECT 1 FROM "IoTDevice" WHERE "_id" = $1)"#)
            .bind(unreg_dev)
            .fetch_one(&pool)
            .await?;
    assert!(!unreg_exists);

    // 3. RUM: never deletes RumApplicationClient; flips silent RumApplication to disconnected
    let rum_app: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "RumApplication"
           (version, "projectId", name, slug, "appIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'Web App', 'web-app', 'rum-web-1', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::minutes(30))
    .fetch_one(&pool)
    .await?;
    let rum_client: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "RumApplicationClient"
           (version, "projectId", "rumApplicationId", "clientName", "lastSeenAt")
           VALUES (1, $1, $2, 'iOS Safari', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(rum_app)
    .bind(now - ChronoDuration::days(60))
    .fetch_one(&pool)
    .await?;

    run_job(&deps, "Rum:CleanupStaleResources", JobDeadline::none()).await?;
    let rum_status: Option<String> = sqlx::query_scalar(
        r#"SELECT "otelCollectorStatus" FROM "RumApplication" WHERE "_id" = $1"#,
    )
    .bind(rum_app)
    .fetch_one(&pool)
    .await?;
    assert_eq!(rum_status.as_deref(), Some("disconnected"));
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "RumApplicationClient" WHERE "_id" = $1)"#
        )
        .bind(rum_client)
        .fetch_one(&pool)
        .await?,
        "RumApplicationClient must NEVER be deleted"
    );

    // 4. CloudResource & ServerlessFunction parents are NEVER deleted by CleanupStaleResources
    let cloud_parent: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudResource"
           (version, "projectId", name, slug, "resourceIdentifier", "lastSeenAt")
           VALUES (1, $1, 'Prod RDS', 'prod-rds', 'arn:aws:rds:us-east-1:1:db:prod', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::days(60))
    .fetch_one(&pool)
    .await?;
    let fn_parent: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ServerlessFunction"
           (version, "projectId", name, slug, "functionIdentifier", "lastSeenAt")
           VALUES (1, $1, 'Billing Lambda', 'billing-lambda', 'fn-billing', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::days(60))
    .fetch_one(&pool)
    .await?;

    run_job(&deps, "Cloud:CleanupStaleResources", JobDeadline::none()).await?;
    run_job(
        &deps,
        "Serverless:CleanupStaleResources",
        JobDeadline::none(),
    )
    .await?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "CloudResource" WHERE "_id" = $1)"#
        )
        .bind(cloud_parent)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "ServerlessFunction" WHERE "_id" = $1)"#
        )
        .bind(fn_parent)
        .fetch_one(&pool)
        .await?
    );

    // 5. Proxmox whole-inventory guard: if NO resource is fresh, preserve all resources
    let pve_cluster: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ProxmoxCluster"
           (version, "projectId", name, slug, "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'PVE', 'pve', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    let pve_vm: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ProxmoxResource"
           (version, "projectId", "proxmoxClusterId", kind, "externalId", "lastSeenAt")
           VALUES (1, $1, $2, 'VirtualMachine', 'vm-100', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(pve_cluster)
    .bind(now - ChronoDuration::hours(2))
    .fetch_one(&pool)
    .await?;

    run_job(&deps, "Proxmox:CleanupStaleResources", JobDeadline::none()).await?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "ProxmoxResource" WHERE "_id" = $1)"#
        )
        .bind(pve_vm)
        .fetch_one(&pool)
        .await?,
        "Proxmox whole-inventory guard must preserve resources when no fresh snapshot exists"
    );

    Ok(())
}

/// Every inventory prune keeps a connected parent's inventory whole while none
/// of its rows is fresh (Node's "never the whole inventory at once", #7439):
/// this server does not write the inventories from telemetry yet (#14502), and
/// what was there before the upgrade must not go 15 minutes after it (#14440).
/// A stale row still goes while another row of the same parent is fresh.
#[tokio::test]
async fn an_inventory_none_of_whose_rows_is_fresh_is_never_pruned_whole() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project_id = create_project(&pool, "WholeInventory").await?;
    let now = Utc::now();
    let an_hour_ago = now - ChronoDuration::minutes(60);
    let exists = |table: &'static str, id: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(format!(
                r#"SELECT EXISTS(SELECT 1 FROM "{table}" WHERE "_id" = $1)"#
            )))
            .bind(id)
            .fetch_one(&pool)
            .await
        }
    };

    // Kubernetes: a connected cluster whose objects and containers all went
    // quiet keeps them; one with a fresh pod loses only its stale ones.
    let mut clusters = Vec::new();
    for (slug, identifier) in [("quiet-k8s", "k8s-quiet"), ("busy-k8s", "k8s-busy")] {
        clusters.push(
            sqlx::query_scalar::<_, Uuid>(
                r#"INSERT INTO "KubernetesCluster"
                   (version, "projectId", name, slug, "clusterIdentifier", "otelCollectorStatus", "lastSeenAt")
                   VALUES (1, $1, $2, $2, $3, 'connected', $4) RETURNING _id"#,
            )
            .bind(project_id)
            .bind(slug)
            .bind(identifier)
            .bind(now)
            .fetch_one(&pool)
            .await?,
        );
    }
    let (quiet_cluster, busy_cluster) = (clusters[0], clusters[1]);
    let add_pod = |cluster: Uuid, name: &'static str, seen: chrono::DateTime<Utc>| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                r#"INSERT INTO "KubernetesResource"
                   (version, "projectId", "kubernetesClusterId", kind, name, "lastSeenAt")
                   VALUES (1, $1, $2, 'Pod', $3, $4) RETURNING _id"#,
            )
            .bind(project_id)
            .bind(cluster)
            .bind(name)
            .bind(seen)
            .fetch_one(&pool)
            .await
        }
    };
    let add_container = |cluster: Uuid, pod: &'static str, seen: chrono::DateTime<Utc>| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                r#"INSERT INTO "KubernetesContainer"
                   (version, "projectId", "kubernetesClusterId", "podName", name, "lastSeenAt")
                   VALUES (1, $1, $2, $3, 'app', $4) RETURNING _id"#,
            )
            .bind(project_id)
            .bind(cluster)
            .bind(pod)
            .bind(seen)
            .fetch_one(&pool)
            .await
        }
    };
    let quiet_pod = add_pod(quiet_cluster, "quiet-pod", an_hour_ago).await?;
    let quiet_container = add_container(quiet_cluster, "quiet-pod", an_hour_ago).await?;
    let gone_pod = add_pod(busy_cluster, "gone-pod", an_hour_ago).await?;
    let gone_container = add_container(busy_cluster, "gone-pod", an_hour_ago).await?;
    let live_pod = add_pod(busy_cluster, "live-pod", now).await?;
    let live_container = add_container(busy_cluster, "live-pod", now).await?;

    run_job(
        &deps,
        "Kubernetes:CleanupStaleResources",
        JobDeadline::none(),
    )
    .await?;
    assert!(exists("KubernetesResource", quiet_pod).await?);
    assert!(exists("KubernetesContainer", quiet_container).await?);
    assert!(!exists("KubernetesResource", gone_pod).await?);
    assert!(!exists("KubernetesContainer", gone_container).await?);
    assert!(exists("KubernetesResource", live_pod).await?);
    assert!(exists("KubernetesContainer", live_container).await?);

    // Docker (as Podman, Docker Swarm, Ceph, VMware and Serverless): a
    // connected host whose containers all went quiet keeps them.
    let docker_host: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DockerHost"
           (version, "projectId", name, slug, "hostIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'Quiet Docker', 'quiet-docker', 'dh-quiet', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    let quiet_ctr: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DockerResource" (version, "projectId", "dockerHostId", kind, name, "lastSeenAt")
           VALUES (1, $1, $2, 'Container', 'quiet-ctr', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(docker_host)
    .bind(an_hour_ago)
    .fetch_one(&pool)
    .await?;
    run_job(&deps, "Docker:CleanupStaleResources", JobDeadline::none()).await?;
    assert!(exists("DockerResource", quiet_ctr).await?);

    // Storage arrays: a connected array whose volumes all went quiet keeps them.
    let array_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "StorageArray"
           (version, "projectId", name, slug, "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'Quiet Array', 'quiet-array', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    let quiet_volume: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "StorageArrayResource"
           (version, "projectId", "storageArrayId", kind, "externalId", "lastSeenAt")
           VALUES (1, $1, $2, 'Volume', 'vol-quiet', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(array_id)
    .bind(an_hour_ago)
    .fetch_one(&pool)
    .await?;
    run_job(
        &deps,
        "StorageArray:CleanupStaleResources",
        JobDeadline::none(),
    )
    .await?;
    assert!(exists("StorageArrayResource", quiet_volume).await?);
    Ok(())
}

/// `Kubernetes:RefreshComplianceSummaries` does not claim a refresh it did
/// not do: no cluster is scored yet (#14503), so none is stamped refreshed,
/// and the run says why.
#[tokio::test]
async fn compliance_summaries_are_not_stamped_refreshed_without_scoring() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project_id = create_project(&pool, "ComplianceSummary").await?;
    let due = Utc::now() - ChronoDuration::hours(1);
    let cluster: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesCluster"
           (version, "projectId", name, slug, "clusterIdentifier", "otelCollectorStatus",
            "lastSeenAt", "complianceSummaryDueAt")
           VALUES (1, $1, 'Due', 'due', 'k8s-due', 'connected', NOW(), $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(due)
    .fetch_one(&pool)
    .await?;

    let ran = run_job(
        &deps,
        "Kubernetes:RefreshComplianceSummaries",
        JobDeadline::none(),
    )
    .await?;
    assert_eq!(ran.records_processed, 0);
    assert!(ran.summary.contains("not ported"), "{}", ran.summary);
    let row = sqlx::query(
        r#"SELECT "complianceSummaryRefreshedAt", "complianceSummaryDueAt"
           FROM "KubernetesCluster" WHERE "_id" = $1"#,
    )
    .bind(cluster)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        row.try_get::<Option<chrono::DateTime<Utc>>, _>("complianceSummaryRefreshedAt")?,
        None
    );
    let still_due: chrono::DateTime<Utc> = row.try_get("complianceSummaryDueAt")?;
    assert!((still_due - due).num_seconds().abs() < 1);
    Ok(())
}

// ============================================================================
// 4. #14397 Finding 3 — Resolved incident & alert retention parity
// ============================================================================

#[tokio::test]
async fn resolved_incident_and_alert_retention_matches_node_rules() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());

    let project_id = create_project(&pool, "ResolvedRetention").await?;
    sqlx::query(
        r#"UPDATE "Project" SET "incidentRetentionInDays" = 30, "alertRetentionInDays" = 30 WHERE _id = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let inc_resolved: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentState"
           (version, "projectId", name, slug, color, "order", "isResolvedState")
           VALUES (1, $1, 'Resolved', 'resolved', '#00ff00', 2, TRUE) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let inc_closed: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentState"
           (version, "projectId", name, slug, color, "order", "isResolvedState")
           VALUES (1, $1, 'Closed', 'closed', '#888888', 3, FALSE) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let inc_sev: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSeverity"
           (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Critical', 'critical', '#ff0000', 1) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let pm_completed: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentPostmortemStatus"
           (version, "projectId", name, slug, color, "order", "isCompletedStatus")
           VALUES (1, $1, 'Published', 'published', '#00ff00', 2, TRUE) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    let now = Utc::now();
    // Incident A: created 50d ago, resolved only 5d ago on timeline -> MUST SURVIVE!
    let inc_late_resolved: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident"
           (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "createdAt", "updatedAt")
           VALUES (1, $1, 'Late Resolved', 'late-resolved', $2, $3, $4, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(inc_resolved)
    .bind(inc_sev)
    .bind(now - ChronoDuration::days(50))
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentStateTimeline"
           (version, "projectId", "incidentId", "incidentStateId", "startsAt", "createdAt")
           VALUES (1, $1, $2, $3, $4, $4)"#,
    )
    .bind(project_id)
    .bind(inc_late_resolved)
    .bind(inc_resolved)
    .bind(now - ChronoDuration::days(5))
    .execute(&pool)
    .await?;

    // Incident B: resolved 40d ago, completed postmortemStatusId (postmortemPostedAt IS NULL) -> MUST SURVIVE!
    let inc_with_pm: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident"
           (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId",
            "postmortemStatusId", "createdAt", "updatedAt")
           VALUES (1, $1, 'Kept Postmortem', 'kept-pm', $2, $3, $4, $5, $5) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(inc_resolved)
    .bind(inc_sev)
    .bind(pm_completed)
    .bind(now - ChronoDuration::days(40))
    .fetch_one(&pool)
    .await?;

    // Incident C: in Closed state (order 3 > resolved order 2), 40d old, no completed postmortem -> HARD-DELETED!
    let inc_closed_old: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident"
           (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "createdAt", "updatedAt")
           VALUES (1, $1, 'Old Closed', 'old-closed', $2, $3, $4, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(inc_closed)
    .bind(inc_sev)
    .bind(now - ChronoDuration::days(40))
    .fetch_one(&pool)
    .await?;

    let al_resolved: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertState"
           (version, "projectId", name, color, "order", "isResolvedState")
           VALUES (1, $1, 'Resolved', '#00ff00', 2, TRUE) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let al_sev: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertSeverity"
           (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Critical', 'al-crit', '#ff0000', 1) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    // Alert linked to live incident via IncidentAlert -> MUST SURVIVE!
    let linked_alert: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Alert"
           (version, "projectId", title, "currentAlertStateId", "alertSeverityId", "createdAt", "updatedAt")
           VALUES (1, $1, 'Linked Alert', $2, $3, $4, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(al_resolved)
    .bind(al_sev)
    .bind(now - ChronoDuration::days(40))
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentAlert" (version, "projectId", "incidentId", "alertId")
           VALUES (1, $1, $2, $3)"#,
    )
    .bind(project_id)
    .bind(inc_late_resolved)
    .bind(linked_alert)
    .execute(&pool)
    .await?;

    // Unlinked old resolved alert -> HARD-DELETED!
    let unlinked_alert: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Alert"
           (version, "projectId", title, "currentAlertStateId", "alertSeverityId", "createdAt", "updatedAt")
           VALUES (1, $1, 'Unlinked Alert', $2, $3, $4, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(al_resolved)
    .bind(al_sev)
    .bind(now - ChronoDuration::days(40))
    .fetch_one(&pool)
    .await?;

    run_job(
        &deps,
        "Incident:DeleteResolvedIncidents",
        JobDeadline::none(),
    )
    .await?;
    run_job(&deps, "Alert:DeleteResolvedAlerts", JobDeadline::none()).await?;

    assert!(
        sqlx::query_scalar::<_, bool>(r#"SELECT EXISTS(SELECT 1 FROM "Incident" WHERE _id = $1)"#)
            .bind(inc_late_resolved)
            .fetch_one(&pool)
            .await?,
        "incident resolved recently on timeline must survive"
    );
    assert!(
        sqlx::query_scalar::<_, bool>(r#"SELECT EXISTS(SELECT 1 FROM "Incident" WHERE _id = $1)"#)
            .bind(inc_with_pm)
            .fetch_one(&pool)
            .await?,
        "incident with completed postmortemStatusId must survive"
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(r#"SELECT EXISTS(SELECT 1 FROM "Incident" WHERE _id = $1)"#)
            .bind(inc_closed_old)
            .fetch_one(&pool)
            .await?,
        "old incident in Closed state (order > resolved) must be hard-deleted"
    );
    assert!(
        sqlx::query_scalar::<_, bool>(r#"SELECT EXISTS(SELECT 1 FROM "Alert" WHERE _id = $1)"#)
            .bind(linked_alert)
            .fetch_one(&pool)
            .await?,
        "alert linked to live incident must survive"
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(r#"SELECT EXISTS(SELECT 1 FROM "Alert" WHERE _id = $1)"#)
            .bind(unlinked_alert)
            .fetch_one(&pool)
            .await?,
        "unlinked old resolved alert must be hard-deleted"
    );
    Ok(())
}

// ============================================================================
// 5. #14397 Findings 5 & 6 — TelemetryException merge-back & retire
// ============================================================================

#[tokio::test]
async fn telemetry_exception_merge_back_is_non_destructive_and_retire_deletes_uncarried(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    let (ch, _recorded) = spawn_mock_clickhouse(Arc::new(|sql: &str| {
        if sql.contains("ExceptionItemV3") {
            (
                StatusCode::OK,
                "{\"fingerprint\":\"fp-still-carried\"}\n".to_string(),
            )
        } else {
            (StatusCode::OK, String::new())
        }
    }))
    .await?;

    let (base_deps, _cache) = deps(&pool, Vec::new());
    let deps = base_deps.with_clickhouse(ch);
    let project_id = create_project(&pool, "ExceptionParity").await?;
    let entity_id = Uuid::new_v4();
    let now = Utc::now();

    let target_exc: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "TelemetryException"
           (version, "projectId", "primaryEntityId", fingerprint, "exceptionType", message, "isArchived")
           VALUES (1, $1, $2, 'fp-target', 'TypeError', 'boom', FALSE) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(entity_id)
    .fetch_one(&pool)
    .await?;

    // Exception intentionally split by user -> MergeBackExceptionsSplitByFailedLookups must NOT archive it!
    let split_exc: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "TelemetryException"
           (version, "projectId", "primaryEntityId", fingerprint, "exceptionType", message,
            "splitFromTelemetryExceptionId", "isArchived")
           VALUES (1, $1, $2, 'fp-split', 'TypeError', 'split child', $3, FALSE) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(entity_id)
    .bind(target_exc)
    .fetch_one(&pool)
    .await?;

    run_job(
        &deps,
        "TelemetryException:MergeBackExceptionsSplitByFailedLookups",
        JobDeadline::none(),
    )
    .await?;

    let split_archived: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("isArchived", FALSE) FROM "TelemetryException" WHERE _id = $1"#,
    )
    .bind(split_exc)
    .fetch_one(&pool)
    .await?;
    assert!(
        !split_archived,
        "MergeBackExceptionsSplitByFailedLookups must NOT blindly archive split exceptions"
    );
    let marker_written: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "DataMigrations"
               WHERE name = 'MergeBackExceptionsSplitByFailedLookups' AND executed = TRUE
           )"#,
    )
    .fetch_one(&pool)
    .await?;
    assert!(marker_written);

    // Former-fingerprint rows: carried fingerprint stays; uncarried fingerprint is DELETED (not unlinked)!
    let carried_former: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "TelemetryException"
           (version, "projectId", "primaryEntityId", fingerprint, "exceptionType",
            "formerFingerprintOfTelemetryExceptionId", "mergedAt")
           VALUES (1, $1, $2, 'fp-still-carried', 'TypeError', $3, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(entity_id)
    .bind(target_exc)
    .bind(now - ChronoDuration::hours(48))
    .fetch_one(&pool)
    .await?;
    let expired_former: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "TelemetryException"
           (version, "projectId", "primaryEntityId", fingerprint, "exceptionType",
            "formerFingerprintOfTelemetryExceptionId", "mergedAt")
           VALUES (1, $1, $2, 'fp-expired', 'TypeError', $3, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(entity_id)
    .bind(target_exc)
    .bind(now - ChronoDuration::hours(48))
    .fetch_one(&pool)
    .await?;

    run_job(
        &deps,
        "TelemetryException:RetireFormerFingerprints",
        JobDeadline::none(),
    )
    .await?;

    let carried_ptr: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "formerFingerprintOfTelemetryExceptionId" FROM "TelemetryException" WHERE _id = $1"#,
    )
    .bind(carried_former)
    .fetch_one(&pool)
    .await?;
    assert_eq!(carried_ptr, Some(target_exc));
    let expired_exists: bool =
        sqlx::query_scalar(r#"SELECT EXISTS(SELECT 1 FROM "TelemetryException" WHERE _id = $1)"#)
            .bind(expired_former)
            .fetch_one(&pool)
            .await?;
    assert!(
        !expired_exists,
        "uncarried former-fingerprint row must be DELETED, never unlinked"
    );
    Ok(())
}

// ============================================================================
// 6. #14406 — HardDelete spares live WorkflowLog/AIRun & purges expired tables
// ============================================================================

#[tokio::test]
async fn hard_delete_spares_waiting_workflow_live_ai_runs_and_purges_expired_tables() -> TestResult
{
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (base_deps, _cache) = deps(&pool, Vec::new());
    let cloud_deps = base_deps.clone().with_billing_enabled(true);
    let self_hosted_deps = base_deps.with_billing_enabled(false);

    let project_id = create_project(&pool, "HardDeleteParity").await?;
    let user_id = create_user(&pool).await?;
    let now = Utc::now();

    // WorkflowLog: spare 'Waiting', 'Scheduled', 'Running'; delete 'Success'
    let wf_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Workflow" (version, "projectId", name, slug)
           VALUES (1, $1, 'WF', 'wf-hd') RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let wf_waiting: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "WorkflowLog" (version, "projectId", "workflowId", logs, "workflowStatus", "createdAt")
           VALUES (1, $1, $2, 'wait', 'Waiting', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(wf_id)
    .bind(now - ChronoDuration::days(120))
    .fetch_one(&pool)
    .await?;
    let wf_done: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "WorkflowLog" (version, "projectId", "workflowId", logs, "workflowStatus", "createdAt")
           VALUES (1, $1, $2, 'ok', 'Success', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(wf_id)
    .bind(now - ChronoDuration::days(120))
    .fetch_one(&pool)
    .await?;

    // AIRun: spare Queued, Running, WaitingForApproval, and Completed with an open PR; delete plain Completed
    let ai_queued: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "createdAt", "updatedAt")
           VALUES (1, $1, 'Investigation', 'Queued', $2, $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::days(120))
    .fetch_one(&pool)
    .await?;
    let ai_approval: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "createdAt", "updatedAt")
           VALUES (1, $1, 'Investigation', 'WaitingForApproval', $2, $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::days(120))
    .fetch_one(&pool)
    .await?;
    let ai_open_pr: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "createdAt", "updatedAt")
           VALUES (1, $1, 'CodeFix', 'Completed', $2, $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::days(120))
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest"
           (version, "projectId", title, "aiRunId", "pullRequestState")
           VALUES (1, $1, 'Fix bug', $2, 'open')"#,
    )
    .bind(project_id)
    .bind(ai_open_pr)
    .execute(&pool)
    .await?;
    let ai_completed: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "createdAt", "updatedAt")
           VALUES (1, $1, 'Investigation', 'Completed', $2, $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::days(120))
    .fetch_one(&pool)
    .await?;

    // Expired vs fresh rows on #14406 tables
    let expired_session: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "UserSession" (version, "userId", "refreshToken", "refreshTokenExpiresAt")
           VALUES (1, $1, 'tok-exp', $2) RETURNING _id"#,
    )
    .bind(user_id)
    .bind(now - ChronoDuration::days(40))
    .fetch_one(&pool)
    .await?;
    let fresh_session: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "UserSession" (version, "userId", "refreshToken", "refreshTokenExpiresAt")
           VALUES (1, $1, 'tok-fresh', $2) RETURNING _id"#,
    )
    .bind(user_id)
    .bind(now + ChronoDuration::days(10))
    .fetch_one(&pool)
    .await?;

    let grant_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "McpOAuthGrant"
           (version, "projectId", "userId", name, "clientId", scope, resource, "expiresAt")
           VALUES (1, $1, $2, 'Grant', 'cli-1', 'read', 'mcp', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(now + ChronoDuration::days(5))
    .fetch_one(&pool)
    .await?;
    let expired_mcp_tok: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "McpOAuthToken"
           (version, "mcpOAuthGrantId", "tokenType", "tokenHash", "expiresAt")
           VALUES (1, $1, 'access', 'hash-exp', $2) RETURNING _id"#,
    )
    .bind(grant_id)
    .bind(now - ChronoDuration::days(3))
    .fetch_one(&pool)
    .await?;

    // ServerEmailLog: 10d old survives self-hosted (30d), purged on Cloud (3d)
    let ten_day_server_email: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ServerEmailLog" (version, "toEmail", status, "createdAt")
           VALUES (1, 'admin@example.com', 'Success', $1) RETURNING _id"#,
    )
    .bind(now - ChronoDuration::days(10))
    .fetch_one(&pool)
    .await?;

    // SecurityEventConnectionRun: spare 'running', delete old 'success'
    let sec_conn: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "SecurityEventConnection" (version, "projectId", name, provider, secrets)
           VALUES (1, $1, 'Conn', 'Custom', '{}') RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let sec_run_active: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "SecurityEventConnectionRun"
           (version, "projectId", "securityEventConnectionId", type, status, "createdAt")
           VALUES (1, $1, $2, 'poll', 'running', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(sec_conn)
    .bind(now - ChronoDuration::days(45))
    .fetch_one(&pool)
    .await?;
    let sec_run_done: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "SecurityEventConnectionRun"
           (version, "projectId", "securityEventConnectionId", type, status, "createdAt")
           VALUES (1, $1, $2, 'poll', 'success', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(sec_conn)
    .bind(now - ChronoDuration::days(45))
    .fetch_one(&pool)
    .await?;

    // InstanceHealthFindingPeriod: spare open (closedAt IS NULL), purge closed > 90d
    let open_finding: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "InstanceHealthFindingPeriod"
           (version, "findingKey", "findingId", level, "lastLevel", "openedAt", "lastSeenAt",
            "closedAt", "worstFinding", "lastFinding")
           VALUES (1, 'disk:open', 'disk-low', 'fix', 'fix', $1, $1, NULL, '{}'::jsonb, '{}'::jsonb) RETURNING _id"#,
    )
    .bind(now - ChronoDuration::days(120))
    .fetch_one(&pool)
    .await?;
    let closed_finding: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "InstanceHealthFindingPeriod"
           (version, "findingKey", "findingId", level, "lastLevel", "openedAt", "lastSeenAt",
            "closedAt", "worstFinding", "lastFinding")
           VALUES (1, 'disk:closed', 'disk-low', 'fix', 'fix', $1, $1, $2, '{}'::jsonb, '{}'::jsonb) RETURNING _id"#,
    )
    .bind(now - ChronoDuration::days(130))
    .bind(now - ChronoDuration::days(100))
    .fetch_one(&pool)
    .await?;

    // Soft-deleted NetworkEndpoint (>30d) -> hard-deleted by HardDeleteItemsInDatabase
    let net_dev: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkDevice" (version, "projectId", name, slug, hostname)
           VALUES (1, $1, 'Core Switch', 'core-sw', '10.0.0.1') RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let soft_deleted_endpoint: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkEndpoint"
           (version, "projectId", "macAddress", "attachedNetworkDeviceId", "deletedAt")
           VALUES (1, $1, 'aa:bb:cc:dd:ee:ff', $2, $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(net_dev)
    .bind(now - ChronoDuration::days(45))
    .fetch_one(&pool)
    .await?;

    // Self-hosted run first -> keeps 10d ServerEmailLog, purges expired sessions/tokens/findings/sec runs
    run_job(
        &self_hosted_deps,
        "HardDelete:HardDeleteOlderItemsInDatabase",
        JobDeadline::none(),
    )
    .await?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "ServerEmailLog" WHERE _id = $1)"#
        )
        .bind(ten_day_server_email)
        .fetch_one(&pool)
        .await?,
        "self-hosted keeps 10d ServerEmailLog (30d window)"
    );

    // Cloud run -> purges 10d ServerEmailLog (3d), WorkflowLog 'Success', plain Completed AIRun
    run_job(
        &cloud_deps,
        "HardDelete:HardDeleteOlderItemsInDatabase",
        JobDeadline::none(),
    )
    .await?;
    run_job(
        &cloud_deps,
        "HardDelete:HardDeleteItemsInDatabase",
        JobDeadline::none(),
    )
    .await?;

    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "WorkflowLog" WHERE _id = $1)"#
        )
        .bind(wf_waiting)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "WorkflowLog" WHERE _id = $1)"#
        )
        .bind(wf_done)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(r#"SELECT EXISTS(SELECT 1 FROM "AIRun" WHERE _id = $1)"#)
            .bind(ai_queued)
            .fetch_one(&pool)
            .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(r#"SELECT EXISTS(SELECT 1 FROM "AIRun" WHERE _id = $1)"#)
            .bind(ai_approval)
            .fetch_one(&pool)
            .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(r#"SELECT EXISTS(SELECT 1 FROM "AIRun" WHERE _id = $1)"#)
            .bind(ai_open_pr)
            .fetch_one(&pool)
            .await?
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(r#"SELECT EXISTS(SELECT 1 FROM "AIRun" WHERE _id = $1)"#)
            .bind(ai_completed)
            .fetch_one(&pool)
            .await?
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "UserSession" WHERE _id = $1)"#
        )
        .bind(expired_session)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "UserSession" WHERE _id = $1)"#
        )
        .bind(fresh_session)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "McpOAuthToken" WHERE _id = $1)"#
        )
        .bind(expired_mcp_tok)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "ServerEmailLog" WHERE _id = $1)"#
        )
        .bind(ten_day_server_email)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "SecurityEventConnectionRun" WHERE _id = $1)"#
        )
        .bind(sec_run_active)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "SecurityEventConnectionRun" WHERE _id = $1)"#
        )
        .bind(sec_run_done)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "InstanceHealthFindingPeriod" WHERE _id = $1)"#
        )
        .bind(open_finding)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "InstanceHealthFindingPeriod" WHERE _id = $1)"#
        )
        .bind(closed_finding)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "NetworkEndpoint" WHERE _id = $1)"#
        )
        .bind(soft_deleted_endpoint)
        .fetch_one(&pool)
        .await?
    );

    Ok(())
}

// ============================================================================
// 7. #14407 — Broken SQL & status literal fixes on live PostgreSQL
// ============================================================================

#[tokio::test]
async fn broken_sql_and_status_literal_fixes_work_on_live_postgres() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = create_project(&pool, "BrokenSqlFixes").await?;
    let user_id = create_user(&pool).await?;
    let now = Utc::now();

    let project_id_for_ch = project_id;
    let (ch, _recorded) = spawn_mock_clickhouse(Arc::new(move |sql: &str| {
        if sql.contains("FROM LogItemV3") {
            let line = json!({
                "projectId": project_id_for_ch.to_string(),
                "primaryEntityId": "",
                "primaryEntityType": "Unknown",
                "bytes": 1_073_741_824.0
            })
            .to_string();
            (StatusCode::OK, format!("{line}\n"))
        } else if sql.contains("FROM SecurityEventItemV1") {
            (
                StatusCode::OK,
                "{\"cnt\":3,\"sample_msg\":\"brute force detected\"}\n".to_string(),
            )
        } else {
            (StatusCode::OK, String::new())
        }
    }))
    .await?;

    let (base_deps, _cache) = deps(&pool, Vec::new());
    let deps = base_deps
        .with_clickhouse(ch)
        .with_env(EnvSource::from_pairs([(
            "ENCRYPTION_SECRET",
            "broken-sql-test-secret",
        )]));

    // 1. AnnouncementStatusPage & AnnouncementMonitor ("announcementId")
    let sp_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "StatusPage" (version, "projectId", name, slug)
           VALUES (1, $1, 'Status', 'sp-sql') RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let op_status: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus"
           (version, "projectId", name, slug, color, priority, "isOperationalState")
           VALUES (1, $1, 'Up', 'up-sql', '#00ff00', 1, TRUE) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let mon_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor"
           (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES (1, $1, 'Web', 'web-sql', 'Website', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(op_status)
    .fetch_one(&pool)
    .await?;
    let ann_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "StatusPageAnnouncement"
           (version, "projectId", title, "showAnnouncementAt", description,
            "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus")
           VALUES (1, $1, 'Maintenance Notice', $2, 'Body', TRUE, 'Pending') RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::minutes(5))
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AnnouncementStatusPage" ("announcementId", "statusPageId") VALUES ($1, $2)"#,
    )
    .bind(ann_id)
    .bind(sp_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AnnouncementMonitor" ("announcementId", "monitorId") VALUES ($1, $2)"#,
    )
    .bind(ann_id)
    .bind(mon_id)
    .execute(&pool)
    .await?;
    run_job(
        &deps,
        "Announcement:SendNotificationToSubscribers",
        JobDeadline::none(),
    )
    .await?;
    let (ann_status, ann_msg): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "subscriberNotificationStatus", "subscriberNotificationStatusMessage"
           FROM "StatusPageAnnouncement" WHERE _id = $1"#,
    )
    .bind(ann_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ann_status, "Skipped");
    assert_eq!(
        ann_msg.as_deref(),
        Some("No matching confirmed subscribers to notify.")
    );

    // 2. CustomNotificationChannel (no "projectId") queried cleanly via UserNotificationService
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel" (version, name, secret, "isEnabled", "webhookUrl")
           VALUES (1, 'Ops Hook', 'hook-sec', TRUE, NULL)"#,
    )
    .execute(&pool)
    .await?;
    let team_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Team" (version, "projectId", name, slug)
           VALUES (1, $1, 'Core', 'core-team') RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (1, $1, $2, $3, TRUE)"#,
    )
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting"
           (version, "projectId", "userId", "eventType", "alertByCustomChannel")
           VALUES (1, $1, $2, $3, TRUE)"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(EVENT_INCIDENT_CREATED_OWNER)
    .execute(&pool)
    .await?;
    let notif_svc = UserNotificationService::from_executor_deps(&deps);
    let _summary = notif_svc
        .send_user_notification(&SendUserNotificationRequest {
            project_id,
            user_id,
            event_type: EVENT_INCIDENT_CREATED_OWNER.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject: "Subj".to_string(),
                is_subject_literal: true,
                template_type: None,
                vars: Map::new(),
                body: Some("Body".to_string()),
                language: None,
            },
            sms_message: "SMS".to_string(),
            call_message: "Call".to_string(),
            push_title: "Push".to_string(),
            push_body: "Body".to_string(),
            push_url: None,
            whatsapp: None,
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout {
                project_id: Some(project_id),
                user_id: Some(user_id),
                ..NotificationAbout::default()
            },
        })
        .await?;

    // 3. TelemetryUsageBilling includes NOT NULL primaryEntityId
    let metered = run_job(
        &deps,
        "TelemetryUsage:MeterTelemetryUsage",
        JobDeadline::none(),
    )
    .await?;
    assert_eq!(metered.records_processed, 1);
    let usage_entity: Uuid = sqlx::query_scalar(
        r#"SELECT "primaryEntityId" FROM "TelemetryUsageBilling" WHERE "projectId" = $1 LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(usage_entity, project_id);

    // 4. AIInsight:ScanForInsights writes NOT NULL detailMarkdown + valid Detected / Medium
    sqlx::query(r#"UPDATE "Project" SET "enableExceptionInsights" = TRUE WHERE _id = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryException"
           (version, "projectId", "primaryEntityId", fingerprint, "exceptionType", "occuranceCount", "lastSeenAt")
           VALUES (1, $1, $2, 'fp-spike', 'NullPointerException', 80, $3)"#,
    )
    .bind(project_id)
    .bind(Uuid::new_v4())
    .bind(now)
    .execute(&pool)
    .await?;
    let insights = run_job(&deps, "AIInsight:ScanForInsights", JobDeadline::none()).await?;
    assert_eq!(insights.records_processed, 1);
    let insight_row = sqlx::query(
        r#"SELECT status, severity, "detailMarkdown" FROM "AIInsight" WHERE "projectId" = $1 LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(insight_row.try_get::<String, _>("status")?, "Detected");
    assert_eq!(insight_row.try_get::<String, _>("severity")?, "Medium");
    assert!(!insight_row
        .try_get::<String, _>("detailMarkdown")?
        .is_empty());

    // 5. SecurityDetection insert creates SecurityCase & satisfies NOT NULL securityCaseId
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus"
           (version, "projectId", name, slug, color, "order", "isNewStatus")
           VALUES (1, $1, 'New', 'sec-new', '#ff0000', 1, TRUE)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority"
           (version, "projectId", name, slug, color, "order", "isMediumPriority")
           VALUES (1, $1, 'Medium', 'sec-med', '#ffaa00', 2, TRUE)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DetectionRule"
           (version, "projectId", name, "sigmaRuleYaml", "isEnabled", "matchCountThreshold")
           VALUES (1, $1, 'SSH Brute Force', 'title: SSH', TRUE, 1)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    run_job(
        &deps,
        "DetectionRules:EvaluateDetectionRules",
        JobDeadline::none(),
    )
    .await?;
    let det_case_id: Uuid = sqlx::query_scalar(
        r#"SELECT "securityCaseId" FROM "SecurityDetection" WHERE "projectId" = $1 LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let case_count: i32 =
        sqlx::query_scalar(r#"SELECT "detectionCount" FROM "SecurityCase" WHERE _id = $1"#)
            .bind(det_case_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(case_count, 1);

    // 6. DataMigrations markers (NOT "DataMigration")
    run_job(
        &deps,
        "CredentialsAtRest:EncryptInPlace",
        JobDeadline::none(),
    )
    .await?;
    run_job(
        &deps,
        "ShownImages:RecordMissedDuringUpgrade",
        JobDeadline::none(),
    )
    .await?;
    let migration_markers: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DataMigrations"
           WHERE name IN (
               'CredentialsAtRest:EncryptGlobalConfigCredentials',
               'ShownImages:RecordMissedDuringUpgrade'
           ) AND executed = TRUE"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(migration_markers, 2);

    // 7. Status literal fixes: AIAgent, Runner, AutoRemediationSuggestion, ToolImportRun, IncidentVideoCall, MessageQueue
    let agent_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIAgent"
           (version, "projectId", key, name, slug, "aiAgentVersion", "connectionStatus", "lastAlive")
           VALUES (1, $1, 'ak', 'Agent', 'agent-lit', '1.0.0', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::minutes(15))
    .fetch_one(&pool)
    .await?;
    let runner_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Runner"
           (version, "projectId", key, name, slug, "connectionStatus", "lastAlive")
           VALUES (1, $1, 'rk', 'Runner', 'runner-lit', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::minutes(15))
    .fetch_one(&pool)
    .await?;
    let rem_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion"
           (version, "projectId", status, "executionMode", "createdAt", "updatedAt")
           VALUES (1, $1, 'Planning', 'Suggest', $2, $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::minutes(45))
    .fetch_one(&pool)
    .await?;
    let import_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ToolImportRun"
           (version, "projectId", source, status, "updatedAt")
           VALUES (1, $1, 'Datadog', 'Importing', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::minutes(45))
    .fetch_one(&pool)
    .await?;
    let inc_state_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Open', 'open-lit', '#ff0000', 1) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let inc_sev_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Sev1', 'sev1-lit', '#ff0000', 1) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let inc_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId")
           VALUES (1, $1, 'Call Inc', 'call-inc', $2, $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .fetch_one(&pool)
    .await?;
    let call_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentVideoCall"
           (version, "projectId", "incidentId", provider, "joinUrl", "transcriptFetchStatus")
           VALUES (1, $1, $2, 'Zoom', 'https://zoom.us/j/123', 'Waiting') RETURNING _id"#,
    )
    .bind(project_id)
    .bind(inc_id)
    .fetch_one(&pool)
    .await?;
    let mq_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MessageQueue"
           (version, "projectId", name, slug, "queueIdentifier", "messagingSystem", "destinationName",
            "discoverySource", "lastSeenAt")
           VALUES (1, $1, 'orders', 'orders-q', 'kafka:orders', 'kafka', 'orders', 'traces', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::days(60))
    .fetch_one(&pool)
    .await?;

    run_job(&deps, "AIAgent:UpdateConnectionStatus", JobDeadline::none()).await?;
    run_job(&deps, "Runner:UpdateLiveStatus", JobDeadline::none()).await?;
    run_job(
        &deps,
        "AutoRemediation:SettleStrandedSuggestions",
        JobDeadline::none(),
    )
    .await?;
    run_job(
        &deps,
        "ToolImport:SweepStaleToolImports",
        JobDeadline::none(),
    )
    .await?;
    run_job(
        &deps,
        "VideoCall:GetIncidentCallTranscripts",
        JobDeadline::none(),
    )
    .await?;
    run_job(
        &deps,
        "MessageQueue:CleanupStaleResources",
        JobDeadline::none(),
    )
    .await?;

    assert_eq!(
        sqlx::query_scalar::<_, String>(
            r#"SELECT "connectionStatus" FROM "AIAgent" WHERE _id = $1"#
        )
        .bind(agent_id)
        .fetch_one(&pool)
        .await?,
        "disconnected"
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            r#"SELECT "connectionStatus" FROM "Runner" WHERE _id = $1"#
        )
        .bind(runner_id)
        .fetch_one(&pool)
        .await?,
        "disconnected"
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            r#"SELECT status FROM "AutoRemediationSuggestion" WHERE _id = $1"#
        )
        .bind(rem_id)
        .fetch_one(&pool)
        .await?,
        "NoneApplicable"
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(r#"SELECT status FROM "ToolImportRun" WHERE _id = $1"#)
            .bind(import_id)
            .fetch_one(&pool)
            .await?,
        "Failed"
    );
    assert!(sqlx::query_scalar::<_, Option<chrono::DateTime<Utc>>>(
        r#"SELECT "transcriptFetchCheckedAt" FROM "IncidentVideoCall" WHERE _id = $1"#
    )
    .bind(call_id)
    .fetch_one(&pool)
    .await?
    .is_some());
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT COALESCE("isArchived", FALSE) AND "autoArchivedAt" IS NOT NULL FROM "MessageQueue" WHERE _id = $1"#
        )
        .bind(mq_id)
        .fetch_one(&pool)
        .await?
    );

    Ok(())
}

// ============================================================================
// 8. #14424 — PresentedKeys:ProtectAtRest encrypts, hashes & repairs poisoned hashes
// ============================================================================

#[tokio::test]
async fn presented_keys_protect_at_rest_encrypts_hashes_and_repairs_poisoned_hashes() -> TestResult
{
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let secret = "super-secret-encryption-key-14424";
    let (base_deps, _cache) = deps(&pool, Vec::new());
    let deps = base_deps.with_env(EnvSource::from_pairs([("ENCRYPTION_SECRET", secret)]));

    let project_id = create_project(&pool, "PresentedKeysTest").await?;
    let op_status: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus"
           (version, "projectId", name, slug, color, priority, "isOperationalState")
           VALUES (1, $1, 'Up', 'up-pk', '#00ff00', 1, TRUE) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    // Plaintext keys across multiple target tables
    let probe_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Probe" (version, "projectId", key, name, slug, "probeVersion")
           VALUES (1, $1, 'probe-plain-key', 'P1', 'p1-pk', '1.0.0') RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    let ingest_plain = "ABCD-1234-INGEST-KEY";
    let ingest_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "TelemetryIngestionKey" (version, "projectId", name, "secretKey")
           VALUES (1, $1, 'Ingest', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(ingest_plain)
    .fetch_one(&pool)
    .await?;

    let wf_plain = "MixedCase-Workflow-Webhook-Key";
    let wf_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Workflow" (version, "projectId", name, slug, "webhookSecretKey")
           VALUES (1, $1, 'WF', 'wf-pk', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(wf_plain)
    .fetch_one(&pool)
    .await?;

    let scim_plain = "scim-bearer-token-plaintext";
    let scim_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ProjectSCIM" (version, "projectId", name, "bearerToken")
           VALUES (1, $1, 'Okta', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(scim_plain)
    .fetch_one(&pool)
    .await?;

    // Already-encrypted Monitor key whose lookup hash was POISONED with unkeyed sha256(ciphertext)
    let srv_plain = "AABB-SERVER-MONITOR-KEY";
    let srv_cipher = encrypt(srv_plain, secret);
    let poisoned_hash = plain_sha256_hex(&srv_cipher);
    let mon_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor"
           (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId",
            "serverMonitorSecretKey", "serverMonitorSecretKeyHash")
           VALUES (1, $1, 'Server Mon', 'srv-pk', 'Server', $2, $3, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(op_status)
    .bind(&srv_cipher)
    .bind(&poisoned_hash)
    .fetch_one(&pool)
    .await?;

    let res1 = run_job(&deps, "PresentedKeys:ProtectAtRest", JobDeadline::none()).await?;
    assert!(res1.records_processed >= 5);

    // Probe encrypted and decrypts back
    let probe_key: String = sqlx::query_scalar(r#"SELECT key FROM "Probe" WHERE _id = $1"#)
        .bind(probe_id)
        .fetch_one(&pool)
        .await?;
    assert!(probe_key.starts_with(ENCRYPTED_VALUE_PREFIX));
    assert_eq!(
        decrypt_with_rotation(&probe_key, secret, None)?,
        "probe-plain-key"
    );

    // TelemetryIngestionKey encrypted + ObjectId-lowercased keyed hash
    let (ing_ct, ing_hash): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "secretKey", "secretKeyHash" FROM "TelemetryIngestionKey" WHERE _id = $1"#,
    )
    .bind(ingest_id)
    .fetch_one(&pool)
    .await?;
    assert!(ing_ct.starts_with(ENCRYPTED_VALUE_PREFIX));
    assert_eq!(decrypt_with_rotation(&ing_ct, secret, None)?, ingest_plain);
    assert_eq!(
        ing_hash.as_deref(),
        Some(legacy_hash_bare(&ingest_plain.to_lowercase(), secret).as_str())
    );

    // Workflow.webhookSecretKey encrypted + Plain (case-preserving!) keyed hash
    let (wf_ct, wf_hash): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "webhookSecretKey", "webhookSecretKeyHash" FROM "Workflow" WHERE _id = $1"#,
    )
    .bind(wf_id)
    .fetch_one(&pool)
    .await?;
    assert!(wf_ct.starts_with(ENCRYPTED_VALUE_PREFIX));
    assert_eq!(decrypt_with_rotation(&wf_ct, secret, None)?, wf_plain);
    assert_eq!(
        wf_hash.as_deref(),
        Some(legacy_hash_bare(wf_plain, secret).as_str())
    );

    // ProjectSCIM.bearerToken stored as sha256$<keyed_hash>
    let scim_stored: String =
        sqlx::query_scalar(r#"SELECT "bearerToken" FROM "ProjectSCIM" WHERE _id = $1"#)
            .bind(scim_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        scim_stored,
        format!("sha256${}", legacy_hash_bare(scim_plain, secret))
    );

    // Poisoned Monitor.serverMonitorSecretKeyHash was REPAIRED to keyed hash of normalized plaintext!
    let repaired_hash: Option<String> =
        sqlx::query_scalar(r#"SELECT "serverMonitorSecretKeyHash" FROM "Monitor" WHERE _id = $1"#)
            .bind(mon_id)
            .fetch_one(&pool)
            .await?;
    assert_ne!(repaired_hash.as_deref(), Some(poisoned_hash.as_str()));
    assert_eq!(
        repaired_hash.as_deref(),
        Some(legacy_hash_bare(&srv_plain.to_lowercase(), secret).as_str())
    );

    // Markers recorded in DataMigrations; second run is an instant no-op
    let marker_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DataMigrations"
           WHERE name IN ('ProtectPresentedKeysAtRest', 'RepairPresentedKeyLookupHashes')
             AND executed = TRUE"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(marker_count, 2);

    let res2 = run_job(&deps, "PresentedKeys:ProtectAtRest", JobDeadline::none()).await?;
    assert_eq!(res2.records_processed, 0);
    Ok(())
}

// ============================================================================
// 9. #14401 — ClickHouse disk-full pruning live PG + mock ClickHouse test
// ============================================================================

#[tokio::test]
async fn clickhouse_pruning_protects_newest_stops_at_target_and_uses_valid_statuses() -> TestResult
{
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    sqlx::query(
        r#"INSERT INTO "GlobalConfig"
           (_id, version, "clickhouseDataPruningEnabled",
            "clickhouseDataPruningThresholdPercent", "clickhouseDataPruningTargetPercent")
           VALUES ($1, 1, TRUE, 90, 80)
           ON CONFLICT (_id) DO UPDATE SET
               "clickhouseDataPruningEnabled" = TRUE,
               "clickhouseDataPruningThresholdPercent" = 90,
               "clickhouseDataPruningTargetPercent" = 80"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;

    // Case 1: Only the newest partition exists -> TargetUnreachable, ZERO drops!
    let (ch_only_newest, recorded_1) = spawn_mock_clickhouse(Arc::new(|sql: &str| {
        if sql.contains("system.disks") {
            let row = json!({
                "shard_num": "1",
                "host": "ch-0",
                "disk_name": "default",
                "path": "/var/lib/clickhouse",
                "free_space": "5000000000",
                "unreserved_space": "5000000000",
                "total_space": "100000000000"
            });
            (StatusCode::OK, format!("{row}\n"))
        } else if sql.contains("system.parts") {
            let row = json!({
                "shard_num": "1",
                "host": "ch-0",
                "disk_name": "default",
                "table": "LogItemV3Local",
                "partition": "20260410",
                "partition_id": "20260410",
                "bytes": "50000000000"
            });
            (StatusCode::OK, format!("{row}\n"))
        } else {
            (StatusCode::OK, String::new())
        }
    }))
    .await?;

    let (base_deps, _cache) = deps(&pool, Vec::new());
    let deps_1 = base_deps.clone().with_clickhouse(ch_only_newest);
    let dropped_1 = run_job(
        &deps_1,
        "InstanceHealth:EvaluateClickhouseCapacity",
        JobDeadline::none(),
    )
    .await?;
    assert_eq!(dropped_1.records_processed, 0);
    assert!(
        !recorded_1
            .lock()
            .iter()
            .any(|q| q.contains("DROP PARTITION")),
        "newest partition must NEVER be dropped"
    );
    let status_1: String = sqlx::query_scalar(
        r#"SELECT status FROM "InstanceHealthLog"
           WHERE "eventType" = 'ClickHouseDataPruning'
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(status_1, "TargetUnreachable");

    // Clear cooldown log to test Case 2: 4 daily partitions on LogItemV3Local at 95% disk, target 80%.
    sqlx::query(r#"DELETE FROM "InstanceHealthLog" WHERE "eventType" = 'ClickHouseDataPruning'"#)
        .execute(&pool)
        .await?;

    let (ch_multi, recorded_2) = spawn_mock_clickhouse(Arc::new(|sql: &str| {
        if sql.contains("system.disks") {
            let row = json!({
                "shard_num": "1",
                "host": "ch-0",
                "disk_name": "default",
                "path": "/var/lib/clickhouse",
                "free_space": "5000000000",
                "unreserved_space": "5000000000",
                "total_space": "100000000000"
            });
            (StatusCode::OK, format!("{row}\n"))
        } else if sql.contains("system.parts") && sql.contains("active AND") {
            let lines = ["20260401", "20260402", "20260403", "20260404"]
                .iter()
                .map(|pid| {
                    json!({
                        "shard_num": "1",
                        "host": "ch-0",
                        "disk_name": "default",
                        "table": "LogItemV3Local",
                        "partition": pid,
                        "partition_id": pid,
                        "bytes": "10000000000"
                    })
                    .to_string()
                })
                .collect::<Vec<_>>()
                .join("\n");
            (StatusCode::OK, format!("{lines}\n"))
        } else {
            (StatusCode::OK, String::new())
        }
    }))
    .await?;

    let deps_2 = base_deps.with_clickhouse(ch_multi);
    let dropped_2 = run_job(
        &deps_2,
        "InstanceHealth:EvaluateClickhouseCapacity",
        JobDeadline::none(),
    )
    .await?;
    // 95% -> drop 2 x 10GB = 75% <= 80% target -> stops after exactly 2 drops!
    assert_eq!(dropped_2.records_processed, 2);

    let drop_queries: Vec<String> = recorded_2
        .lock()
        .iter()
        .filter(|q| q.contains("DROP PARTITION"))
        .cloned()
        .collect();
    assert_eq!(drop_queries.len(), 2);
    assert_eq!(
        drop_queries[0],
        "ALTER TABLE `oneuptime`.`LogItemV3Local` ON CLUSTER 'oneuptime' DROP PARTITION ID '20260401' SETTINGS max_partition_size_to_drop = 0"
    );
    assert_eq!(
        drop_queries[1],
        "ALTER TABLE `oneuptime`.`LogItemV3Local` ON CLUSTER 'oneuptime' DROP PARTITION ID '20260402' SETTINGS max_partition_size_to_drop = 0"
    );

    let status_2: String = sqlx::query_scalar(
        r#"SELECT status FROM "InstanceHealthLog"
           WHERE "eventType" = 'ClickHouseDataPruning'
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(status_2, "WaitingForReclaim");

    // Re-running while WaitingForReclaim cooldown is active must NOT issue a second batch!
    let dropped_3 = run_job(
        &deps_2,
        "InstanceHealth:EvaluateClickhouseCapacity",
        JobDeadline::none(),
    )
    .await?;
    assert_eq!(dropped_3.records_processed, 0);
    Ok(())
}

// ============================================================================
// 10. #14460 — Runbook:TimeoutStuckExecutions covers WaitingOnRunner, steps & jobs
// ============================================================================

#[tokio::test]
async fn runbook_timeout_stuck_executions_handles_waiting_on_runner_steps_and_jobs() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());

    let project_id = create_project(&pool, "RunbookTimeout").await?;
    let runbook_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Runbook" (version, "projectId", name, slug)
           VALUES (1, $1, 'Restart Service', 'restart-svc') RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let now = Utc::now();

    let steps_json = json!([
        {
            "step": { "id": "s1", "title": "Check pod" },
            "status": "Succeeded",
            "completedAt": (now - ChronoDuration::minutes(20)).to_rfc3339()
        },
        {
            "step": { "id": "s2", "title": "Restart pod" },
            "status": "Running",
            "completedAt": null,
            "errorMessage": null
        }
    ]);

    // Stuck execution in WaitingOnRunner
    let waiting_exec_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "RunbookExecution"
           (version, "projectId", "runbookId", "runbookNameSnapshot", status, "stepExecutions", "stuckAfter")
           VALUES (1, $1, $2, 'Restart Service', 'WaitingOnRunner', $3, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(runbook_id)
    .bind(&steps_json)
    .bind(now - ChronoDuration::minutes(5))
    .fetch_one(&pool)
    .await?;

    // Linked Pending and Claimed RunnerJobs for waiting_exec_id -> must be Cancelled
    let linked_pending_job: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "RunnerJob"
           (version, "projectId", "runbookExecutionId", "stepId", "stepType", status,
            script, "timeoutInMs", "claimDeadlineAt")
           VALUES (1, $1, $2, 's2', 'Bash', 'Pending', 'echo hi', 60000, $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(waiting_exec_id)
    .bind(now + ChronoDuration::minutes(30))
    .fetch_one(&pool)
    .await?;
    let linked_claimed_job: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "RunnerJob"
           (version, "projectId", "runbookExecutionId", "stepId", "stepType", status,
            script, "timeoutInMs", "claimDeadlineAt", "leaseExpiresAt")
           VALUES (1, $1, $2, 's2', 'Bash', 'Claimed', 'echo hi', 60000, $3, $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(waiting_exec_id)
    .bind(now + ChronoDuration::minutes(30))
    .fetch_one(&pool)
    .await?;

    // Scheduled execution with old stuckAfter -> MUST NOT be failed by TimeoutStuckExecutions!
    let scheduled_exec_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "RunbookExecution"
           (version, "projectId", "runbookId", "runbookNameSnapshot", status, "stuckAfter")
           VALUES (1, $1, $2, 'Restart Service', 'Scheduled', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(runbook_id)
    .bind(now - ChronoDuration::minutes(20))
    .fetch_one(&pool)
    .await?;

    // Standalone expired Pending (claimDeadlineAt < now) and Claimed (leaseExpiresAt < now) RunnerJobs -> TimedOut
    let expired_pending_job: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "RunnerJob"
           (version, "projectId", "stepId", "stepType", status, script, "timeoutInMs", "claimDeadlineAt")
           VALUES (1, $1, 's-pend', 'Bash', 'Pending', 'echo 1', 60000, $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::minutes(5))
    .fetch_one(&pool)
    .await?;
    let expired_claimed_job: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "RunnerJob"
           (version, "projectId", "stepId", "stepType", status, script, "timeoutInMs", "claimDeadlineAt", "leaseExpiresAt")
           VALUES (1, $1, 's-claim', 'Bash', 'Claimed', 'echo 2', 60000, $2, $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now + ChronoDuration::minutes(10))
    .bind(now - ChronoDuration::minutes(5))
    .fetch_one(&pool)
    .await?;

    run_job(&deps, "Runbook:TimeoutStuckExecutions", JobDeadline::none()).await?;

    let exec_row = sqlx::query(
        r#"SELECT status, "failureReason", "stepExecutions" FROM "RunbookExecution" WHERE _id = $1"#,
    )
    .bind(waiting_exec_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(exec_row.try_get::<String, _>("status")?, "Failed");
    let reason: String = exec_row.try_get("failureReason")?;
    assert!(
        reason.contains("Restart pod"),
        "failureReason should name the interrupted step, got: {reason}"
    );
    let updated_steps: Value = exec_row.try_get("stepExecutions")?;
    assert_eq!(updated_steps[0]["status"], "Succeeded");
    assert_eq!(updated_steps[1]["status"], "Failed");
    assert!(updated_steps[1]["completedAt"].is_string());
    assert!(updated_steps[1]["errorMessage"].is_string());

    assert_eq!(
        sqlx::query_scalar::<_, String>(r#"SELECT status FROM "RunbookExecution" WHERE _id = $1"#)
            .bind(scheduled_exec_id)
            .fetch_one(&pool)
            .await?,
        "Scheduled",
        "Scheduled runbook executions must not be killed by TimeoutStuckExecutions"
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(r#"SELECT status FROM "RunnerJob" WHERE _id = $1"#)
            .bind(linked_pending_job)
            .fetch_one(&pool)
            .await?,
        "Cancelled"
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(r#"SELECT status FROM "RunnerJob" WHERE _id = $1"#)
            .bind(linked_claimed_job)
            .fetch_one(&pool)
            .await?,
        "Cancelled"
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(r#"SELECT status FROM "RunnerJob" WHERE _id = $1"#)
            .bind(expired_pending_job)
            .fetch_one(&pool)
            .await?,
        "TimedOut"
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(r#"SELECT status FROM "RunnerJob" WHERE _id = $1"#)
            .bind(expired_claimed_job)
            .fetch_one(&pool)
            .await?,
        "TimedOut"
    );

    Ok(())
}

// ============================================================================
// 9. #14397 Finding 2 & #14409 Finding 3 — Full 14-table inventory retention
//    parity, batched UNNEST deletes, and ReceivingCoverage outage protection
// ============================================================================

#[tokio::test]
async fn all_inventory_domains_honor_connected_anchors_special_rules_and_receiving_coverage(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project_id = create_project(&pool, "AllInventoryCoverage").await?;
    let now = Utc::now();

    // -----------------------------------------------------------------------
    // A. ReceivingCoverage outage protection: OneUptime was down from
    //    (now - 30m) to (now - 5m). A DockerHost and RumApplication last seen
    //    at (now - 32m) only experienced ~7 minutes of receiving silence
    //    (2m before outage + 5m after outage), NOT 15m -> MUST STAY connected!
    // -----------------------------------------------------------------------
    sqlx::query(
        r#"INSERT INTO "InstanceReceivingPeriod" (version, "startedAt", "lastReceivingAt")
           VALUES (1, $1, $2), (1, $3, $4)"#,
    )
    .bind(now - ChronoDuration::minutes(90))
    .bind(now - ChronoDuration::minutes(30))
    .bind(now - ChronoDuration::minutes(5))
    .bind(now)
    .execute(&pool)
    .await?;

    let docker_outage_host: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DockerHost"
           (version, "projectId", name, slug, "hostIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'Outage Docker', 'outage-docker', 'host-outage', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::minutes(32))
    .fetch_one(&pool)
    .await?;

    let rum_outage_app: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "RumApplication"
           (version, "projectId", name, slug, "appIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'Outage RUM', 'outage-rum', 'rum-outage', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::minutes(32))
    .fetch_one(&pool)
    .await?;

    run_job(&deps, "Docker:CleanupStaleResources", JobDeadline::none()).await?;
    run_job(&deps, "Rum:CleanupStaleResources", JobDeadline::none()).await?;

    let docker_outage_status: String =
        sqlx::query_scalar(r#"SELECT "otelCollectorStatus" FROM "DockerHost" WHERE _id = $1"#)
            .bind(docker_outage_host)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        docker_outage_status, "connected",
        "ReceivingCoverage must prevent false disconnect during OneUptime downtime"
    );
    let rum_outage_status: String =
        sqlx::query_scalar(r#"SELECT "otelCollectorStatus" FROM "RumApplication" WHERE _id = $1"#)
            .bind(rum_outage_app)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        rum_outage_status, "connected",
        "ReceivingCoverage must prevent false RUM disconnect during OneUptime downtime"
    );

    // Clear receiving periods so remaining tests evaluate steady-state receiving time.
    sqlx::query(r#"DELETE FROM "InstanceReceivingPeriod""#)
        .execute(&pool)
        .await?;

    // -----------------------------------------------------------------------
    // B. Docker, Podman, DockerSwarm, Ceph, VMware: connected prunes stale &
    //    spares fresh; disconnected preserves last-known inventory.
    // -----------------------------------------------------------------------
    let docker_conn: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DockerHost"
           (version, "projectId", name, slug, "hostIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'Docker Conn', 'docker-conn', 'dh-conn', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    let docker_disc: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DockerHost"
           (version, "projectId", name, slug, "hostIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'Docker Disc', 'docker-disc', 'dh-disc', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::hours(2))
    .fetch_one(&pool)
    .await?;
    let docker_stale: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DockerResource" (version, "projectId", "dockerHostId", kind, name, "lastSeenAt")
           VALUES (1, $1, $2, 'Container', 'old-ctr', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(docker_conn)
    .bind(now - ChronoDuration::minutes(30))
    .fetch_one(&pool)
    .await?;
    let docker_fresh: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DockerResource" (version, "projectId", "dockerHostId", kind, name, "lastSeenAt")
           VALUES (1, $1, $2, 'Container', 'live-ctr', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(docker_conn)
    .bind(now - ChronoDuration::minutes(2))
    .fetch_one(&pool)
    .await?;
    let docker_disc_kept: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DockerResource" (version, "projectId", "dockerHostId", kind, name, "lastSeenAt")
           VALUES (1, $1, $2, 'Container', 'kept-ctr', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(docker_disc)
    .bind(now - ChronoDuration::hours(3))
    .fetch_one(&pool)
    .await?;
    run_job(&deps, "Docker:CleanupStaleResources", JobDeadline::none()).await?;
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "DockerResource" WHERE _id = $1)"#
        )
        .bind(docker_stale)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "DockerResource" WHERE _id = $1)"#
        )
        .bind(docker_fresh)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "DockerResource" WHERE _id = $1)"#
        )
        .bind(docker_disc_kept)
        .fetch_one(&pool)
        .await?
    );

    // Podman
    let podman_conn: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "PodmanHost"
           (version, "projectId", name, slug, "hostIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'Podman Conn', 'podman-conn', 'ph-conn', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    let podman_stale: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "PodmanResource" (version, "projectId", "podmanHostId", kind, name, "lastSeenAt")
           VALUES (1, $1, $2, 'Container', 'old-podman', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(podman_conn)
    .bind(now - ChronoDuration::minutes(30))
    .fetch_one(&pool)
    .await?;
    let podman_fresh: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "PodmanResource" (version, "projectId", "podmanHostId", kind, name, "lastSeenAt")
           VALUES (1, $1, $2, 'Container', 'fresh-podman', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(podman_conn)
    .bind(now - ChronoDuration::minutes(2))
    .fetch_one(&pool)
    .await?;
    run_job(&deps, "Podman:CleanupStaleResources", JobDeadline::none()).await?;
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "PodmanResource" WHERE _id = $1)"#
        )
        .bind(podman_stale)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "PodmanResource" WHERE _id = $1)"#
        )
        .bind(podman_fresh)
        .fetch_one(&pool)
        .await?
    );

    // DockerSwarm
    let swarm_conn: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DockerSwarmCluster"
           (version, "projectId", name, slug, "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'Swarm', 'swarm', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    let swarm_stale: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DockerSwarmResource"
           (version, "projectId", "dockerSwarmClusterId", kind, "externalId", "lastSeenAt")
           VALUES (1, $1, $2, 'Service', 'svc-old', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(swarm_conn)
    .bind(now - ChronoDuration::minutes(30))
    .fetch_one(&pool)
    .await?;
    let swarm_fresh: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DockerSwarmResource"
           (version, "projectId", "dockerSwarmClusterId", kind, "externalId", "lastSeenAt")
           VALUES (1, $1, $2, 'Service', 'svc-fresh', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(swarm_conn)
    .bind(now - ChronoDuration::minutes(2))
    .fetch_one(&pool)
    .await?;
    run_job(
        &deps,
        "DockerSwarm:CleanupStaleResources",
        JobDeadline::none(),
    )
    .await?;
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "DockerSwarmResource" WHERE _id = $1)"#
        )
        .bind(swarm_stale)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "DockerSwarmResource" WHERE _id = $1)"#
        )
        .bind(swarm_fresh)
        .fetch_one(&pool)
        .await?
    );

    // Ceph
    let ceph_conn: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CephCluster"
           (version, "projectId", name, slug, "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'Ceph', 'ceph', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    let ceph_stale: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CephResource"
           (version, "projectId", "cephClusterId", kind, "externalId", "lastSeenAt")
           VALUES (1, $1, $2, 'Osd', 'osd.0', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(ceph_conn)
    .bind(now - ChronoDuration::minutes(30))
    .fetch_one(&pool)
    .await?;
    let ceph_fresh: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CephResource"
           (version, "projectId", "cephClusterId", kind, "externalId", "lastSeenAt")
           VALUES (1, $1, $2, 'Osd', 'osd.1', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(ceph_conn)
    .bind(now - ChronoDuration::minutes(2))
    .fetch_one(&pool)
    .await?;
    run_job(&deps, "Ceph:CleanupStaleResources", JobDeadline::none()).await?;
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "CephResource" WHERE _id = $1)"#
        )
        .bind(ceph_stale)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "CephResource" WHERE _id = $1)"#
        )
        .bind(ceph_fresh)
        .fetch_one(&pool)
        .await?
    );

    // VMware
    let vmware_conn: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "VMwareVCenter"
           (version, "projectId", name, slug, "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'vCenter', 'vcenter', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    let vmware_stale: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "VMwareResource"
           (version, "projectId", "vmwareVCenterId", kind, "externalId", "lastSeenAt")
           VALUES (1, $1, $2, 'VirtualMachine', 'vm-old', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(vmware_conn)
    .bind(now - ChronoDuration::minutes(30))
    .fetch_one(&pool)
    .await?;
    let vmware_fresh: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "VMwareResource"
           (version, "projectId", "vmwareVCenterId", kind, "externalId", "lastSeenAt")
           VALUES (1, $1, $2, 'VirtualMachine', 'vm-live', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(vmware_conn)
    .bind(now - ChronoDuration::minutes(2))
    .fetch_one(&pool)
    .await?;
    run_job(&deps, "VMware:CleanupStaleResources", JobDeadline::none()).await?;
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "VMwareResource" WHERE _id = $1)"#
        )
        .bind(vmware_stale)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "VMwareResource" WHERE _id = $1)"#
        )
        .bind(vmware_fresh)
        .fetch_one(&pool)
        .await?
    );

    // -----------------------------------------------------------------------
    // C. XcpNg: never wipes whole inventory; prunes stale ONLY when fresh exists
    // -----------------------------------------------------------------------
    let xcp_all_stale_pool: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "XcpNgPool"
           (version, "projectId", name, slug, "poolIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'XCP Guard', 'xcp-guard', 'pool-guard', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    let xcp_guarded_vm: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "XcpNgResource"
           (version, "projectId", "xcpNgPoolId", kind, "externalId", "lastSeenAt")
           VALUES (1, $1, $2, 'Vm', 'vm-only', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(xcp_all_stale_pool)
    .bind(now - ChronoDuration::hours(1))
    .fetch_one(&pool)
    .await?;
    let xcp_healthy_pool: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "XcpNgPool"
           (version, "projectId", name, slug, "poolIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'XCP Live', 'xcp-live', 'pool-live', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    let xcp_stale_vm: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "XcpNgResource"
           (version, "projectId", "xcpNgPoolId", kind, "externalId", "lastSeenAt")
           VALUES (1, $1, $2, 'Vm', 'vm-stale', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(xcp_healthy_pool)
    .bind(now - ChronoDuration::hours(1))
    .fetch_one(&pool)
    .await?;
    let xcp_fresh_host: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "XcpNgResource"
           (version, "projectId", "xcpNgPoolId", kind, "externalId", "lastSeenAt")
           VALUES (1, $1, $2, 'Host', 'host-live', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(xcp_healthy_pool)
    .bind(now - ChronoDuration::minutes(2))
    .fetch_one(&pool)
    .await?;
    run_job(&deps, "XcpNg:CleanupStaleResources", JobDeadline::none()).await?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "XcpNgResource" WHERE _id = $1)"#
        )
        .bind(xcp_guarded_vm)
        .fetch_one(&pool)
        .await?,
        "XcpNg whole-inventory guard must spare pool when no fresh row exists"
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "XcpNgResource" WHERE _id = $1)"#
        )
        .bind(xcp_stale_vm)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "XcpNgResource" WHERE _id = $1)"#
        )
        .bind(xcp_fresh_host)
        .fetch_one(&pool)
        .await?
    );

    // -----------------------------------------------------------------------
    // D. StorageArray: normal kinds pruned at 15m, Directory spared until 90m
    // -----------------------------------------------------------------------
    let array_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "StorageArray"
           (version, "projectId", name, slug, "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'FlashArray', 'flasharray', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    let stale_vol: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "StorageArrayResource"
           (version, "projectId", "storageArrayId", kind, "externalId", "lastSeenAt")
           VALUES (1, $1, $2, 'Volume', 'vol-old', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(array_id)
    .bind(now - ChronoDuration::minutes(45))
    .fetch_one(&pool)
    .await?;
    let kept_dir: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "StorageArrayResource"
           (version, "projectId", "storageArrayId", kind, "externalId", "lastSeenAt")
           VALUES (1, $1, $2, 'Directory', 'dir-45m', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(array_id)
    .bind(now - ChronoDuration::minutes(45))
    .fetch_one(&pool)
    .await?;
    let stale_dir: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "StorageArrayResource"
           (version, "projectId", "storageArrayId", kind, "externalId", "lastSeenAt")
           VALUES (1, $1, $2, 'Directory', 'dir-120m', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(array_id)
    .bind(now - ChronoDuration::minutes(120))
    .fetch_one(&pool)
    .await?;
    // The array still reports a volume: the others went on their own.
    sqlx::query(
        r#"INSERT INTO "StorageArrayResource"
           (version, "projectId", "storageArrayId", kind, "externalId", "lastSeenAt")
           VALUES (1, $1, $2, 'Volume', 'vol-live', $3)"#,
    )
    .bind(project_id)
    .bind(array_id)
    .bind(now)
    .execute(&pool)
    .await?;
    run_job(
        &deps,
        "StorageArray:CleanupStaleResources",
        JobDeadline::none(),
    )
    .await?;
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "StorageArrayResource" WHERE _id = $1)"#
        )
        .bind(stale_vol)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "StorageArrayResource" WHERE _id = $1)"#
        )
        .bind(kept_dir)
        .fetch_one(&pool)
        .await?,
        "StorageArray Directory must be spared for 90 minutes"
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "StorageArrayResource" WHERE _id = $1)"#
        )
        .bind(stale_dir)
        .fetch_one(&pool)
        .await?
    );

    // -----------------------------------------------------------------------
    // E. OpenStack: failing API preserves its service's resources; healthy
    //    vouched API prunes stale parts of its own service/region only
    // -----------------------------------------------------------------------
    let os_cloud: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OpenStackCloud"
           (version, "projectId", name, slug, "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'OS Prod', 'os-prod', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    // Compute API is UP and vouched -> stale compute Instance goes, fresh stays
    sqlx::query(
        r#"INSERT INTO "OpenStackResource"
           (version, "projectId", "openStackCloudId", kind, "externalId", name, "regionName", status, facts, "lastSeenAt")
           VALUES (1, $1, $2, 'Api', 'api:compute:RegionOne', 'compute', 'RegionOne', 'up', $3, $4)"#,
    )
    .bind(project_id)
    .bind(os_cloud)
    .bind(json!({ "previousVouchedAt": now.to_rfc3339(), "previousRefreshCycleMinutes": "2" }))
    .bind(now)
    .execute(&pool)
    .await?;
    // Volume API is DOWN -> stale Volume MUST BE KEPT
    sqlx::query(
        r#"INSERT INTO "OpenStackResource"
           (version, "projectId", "openStackCloudId", kind, "externalId", name, "regionName", status, facts, "lastSeenAt")
           VALUES (1, $1, $2, 'Api', 'api:volume:RegionOne', 'volume', 'RegionOne', 'down', $3, $4)"#,
    )
    .bind(project_id)
    .bind(os_cloud)
    .bind(json!({ "previousVouchedAt": now.to_rfc3339() }))
    .bind(now)
    .execute(&pool)
    .await?;
    let os_stale_inst: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OpenStackResource"
           (version, "projectId", "openStackCloudId", kind, "externalId", "regionName", "lastSeenAt")
           VALUES (1, $1, $2, 'Instance', 'inst-old', 'RegionOne', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(os_cloud)
    .bind(now - ChronoDuration::minutes(40))
    .fetch_one(&pool)
    .await?;
    let os_fresh_inst: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OpenStackResource"
           (version, "projectId", "openStackCloudId", kind, "externalId", "regionName", "lastSeenAt")
           VALUES (1, $1, $2, 'Instance', 'inst-live', 'RegionOne', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(os_cloud)
    .bind(now - ChronoDuration::minutes(5))
    .fetch_one(&pool)
    .await?;
    let os_kept_vol: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OpenStackResource"
           (version, "projectId", "openStackCloudId", kind, "externalId", "regionName", "lastSeenAt")
           VALUES (1, $1, $2, 'Volume', 'vol-down-api', 'RegionOne', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(os_cloud)
    .bind(now - ChronoDuration::hours(2))
    .fetch_one(&pool)
    .await?;
    run_job(
        &deps,
        "OpenStack:CleanupStaleResources",
        JobDeadline::none(),
    )
    .await?;
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "OpenStackResource" WHERE _id = $1)"#
        )
        .bind(os_stale_inst)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "OpenStackResource" WHERE _id = $1)"#
        )
        .bind(os_fresh_inst)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "OpenStackResource" WHERE _id = $1)"#
        )
        .bind(os_kept_vol)
        .fetch_one(&pool)
        .await?,
        "OpenStack resources whose API is down must be preserved"
    );

    // -----------------------------------------------------------------------
    // F. Proxmox native-push Node kept for 7 days even while fresh guest exists
    // -----------------------------------------------------------------------
    let pve_cluster: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ProxmoxCluster"
           (version, "projectId", name, slug, "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'PVE Native', 'pve-native', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    let pve_native_node: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ProxmoxResource"
           (version, "projectId", "proxmoxClusterId", kind, "externalId", "isNativePush", "lastSeenAt")
           VALUES (1, $1, $2, 'Node', 'node/pve-silent', TRUE, $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(pve_cluster)
    .bind(now - ChronoDuration::hours(48))
    .fetch_one(&pool)
    .await?;
    let pve_stale_guest: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ProxmoxResource"
           (version, "projectId", "proxmoxClusterId", kind, "externalId", "lastSeenAt")
           VALUES (1, $1, $2, 'Guest', 'qemu/200', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(pve_cluster)
    .bind(now - ChronoDuration::minutes(30))
    .fetch_one(&pool)
    .await?;
    let pve_fresh_node: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ProxmoxResource"
           (version, "projectId", "proxmoxClusterId", kind, "externalId", "isNativePush", "lastSeenAt")
           VALUES (1, $1, $2, 'Node', 'node/pve-live', TRUE, $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(pve_cluster)
    .bind(now - ChronoDuration::minutes(1))
    .fetch_one(&pool)
    .await?;
    run_job(&deps, "Proxmox:CleanupStaleResources", JobDeadline::none()).await?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "ProxmoxResource" WHERE _id = $1)"#
        )
        .bind(pve_native_node)
        .fetch_one(&pool)
        .await?,
        "Proxmox native-push Node must be kept for 7 days"
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "ProxmoxResource" WHERE _id = $1)"#
        )
        .bind(pve_stale_guest)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "ProxmoxResource" WHERE _id = $1)"#
        )
        .bind(pve_fresh_node)
        .fetch_one(&pool)
        .await?
    );

    // -----------------------------------------------------------------------
    // G. Cloud (`environment` 15m + instances vs `resource` 60m) & Serverless
    // -----------------------------------------------------------------------
    let cloud_env_conn: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudResource"
           (version, "projectId", name, slug, "resourceIdentifier", "cloudResourceKind", "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'ECS Env', 'ecs-env', 'ecs:1', 'environment', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    let cloud_res_30m: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudResource"
           (version, "projectId", name, slug, "resourceIdentifier", "cloudResourceKind", "otelCollectorStatus", "healthSeverity", "lastSeenAt")
           VALUES (1, $1, 'RDS 30m', 'rds-30m', 'rds:30m', 'resource', 'connected', 'warning', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::minutes(30))
    .fetch_one(&pool)
    .await?;
    let cloud_res_75m: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudResource"
           (version, "projectId", name, slug, "resourceIdentifier", "cloudResourceKind", "otelCollectorStatus", "healthSeverity", "lastSeenAt")
           VALUES (1, $1, 'RDS 75m', 'rds-75m', 'rds:75m', 'resource', 'connected', 'critical', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::minutes(75))
    .fetch_one(&pool)
    .await?;
    let cloud_inst_stale: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudResourceInstance"
           (version, "projectId", "cloudResourceId", "instanceName", "lastSeenAt")
           VALUES (1, $1, $2, 'task-old', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(cloud_env_conn)
    .bind(now - ChronoDuration::minutes(30))
    .fetch_one(&pool)
    .await?;
    let cloud_inst_fresh: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudResourceInstance"
           (version, "projectId", "cloudResourceId", "instanceName", "lastSeenAt")
           VALUES (1, $1, $2, 'task-live', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(cloud_env_conn)
    .bind(now - ChronoDuration::minutes(3))
    .fetch_one(&pool)
    .await?;
    run_job(&deps, "Cloud:CleanupStaleResources", JobDeadline::none()).await?;
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "CloudResourceInstance" WHERE _id = $1)"#
        )
        .bind(cloud_inst_stale)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "CloudResourceInstance" WHERE _id = $1)"#
        )
        .bind(cloud_inst_fresh)
        .fetch_one(&pool)
        .await?
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            r#"SELECT "otelCollectorStatus" FROM "CloudResource" WHERE _id = $1"#
        )
        .bind(cloud_res_30m)
        .fetch_one(&pool)
        .await?,
        "connected",
        "Cloud Resource (cloudResourceKind = 'resource') has a 60m disconnect window, not 15m"
    );
    let res75_row = sqlx::query(
        r#"SELECT "otelCollectorStatus", "healthSeverity" FROM "CloudResource" WHERE _id = $1"#,
    )
    .bind(cloud_res_75m)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        res75_row.try_get::<String, _>("otelCollectorStatus")?,
        "disconnected"
    );
    assert_eq!(
        res75_row.try_get::<Option<String>, _>("healthSeverity")?,
        None
    );

    // Serverless: idle/disconnected function keeps its instance; connected function prunes stale
    let fn_conn: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ServerlessFunction"
           (version, "projectId", name, slug, "functionIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'Fn Active', 'fn-active', 'fn:active', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    let fn_idle: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ServerlessFunction"
           (version, "projectId", name, slug, "functionIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'Fn Idle', 'fn-idle', 'fn:idle', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::hours(2))
    .fetch_one(&pool)
    .await?;
    let fn_inst_stale: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ServerlessFunctionInstance"
           (version, "projectId", "serverlessFunctionId", "instanceName", "lastSeenAt")
           VALUES (1, $1, $2, 'env-old', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(fn_conn)
    .bind(now - ChronoDuration::minutes(30))
    .fetch_one(&pool)
    .await?;
    let fn_inst_idle_kept: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ServerlessFunctionInstance"
           (version, "projectId", "serverlessFunctionId", "instanceName", "lastSeenAt")
           VALUES (1, $1, $2, 'env-idle-kept', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(fn_idle)
    .bind(now - ChronoDuration::hours(3))
    .fetch_one(&pool)
    .await?;
    // The active function still reports an instance: its old one went on its own.
    sqlx::query(
        r#"INSERT INTO "ServerlessFunctionInstance"
           (version, "projectId", "serverlessFunctionId", "instanceName", "lastSeenAt")
           VALUES (1, $1, $2, 'env-new', $3)"#,
    )
    .bind(project_id)
    .bind(fn_conn)
    .bind(now)
    .execute(&pool)
    .await?;
    // A connected function none of whose instances is fresh keeps them all.
    let fn_quiet: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ServerlessFunction"
           (version, "projectId", name, slug, "functionIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'Fn Quiet', 'fn-quiet', 'fn:quiet', 'connected', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    let fn_inst_quiet_kept: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ServerlessFunctionInstance"
           (version, "projectId", "serverlessFunctionId", "instanceName", "lastSeenAt")
           VALUES (1, $1, $2, 'env-quiet', $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(fn_quiet)
    .bind(now - ChronoDuration::minutes(30))
    .fetch_one(&pool)
    .await?;
    run_job(
        &deps,
        "Serverless:CleanupStaleResources",
        JobDeadline::none(),
    )
    .await?;
    assert!(
        !sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "ServerlessFunctionInstance" WHERE _id = $1)"#
        )
        .bind(fn_inst_stale)
        .fetch_one(&pool)
        .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "ServerlessFunctionInstance" WHERE _id = $1)"#
        )
        .bind(fn_inst_idle_kept)
        .fetch_one(&pool)
        .await?,
        "Idle ServerlessFunction must preserve its last-known instances"
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM "ServerlessFunctionInstance" WHERE _id = $1)"#
        )
        .bind(fn_inst_quiet_kept)
        .fetch_one(&pool)
        .await?,
        "a function none of whose instances is fresh keeps them all"
    );

    Ok(())
}

// ============================================================================
// 10. #14407 & #14409 — Never swallow ClickHouse failures in GDPR erasure or
//     CloudBudget evaluation; scope MoveOffRetiredCloudMetrics to Metrics
// ============================================================================

#[tokio::test]
async fn clickhouse_failure_never_marks_gdpr_erasure_completed_or_zeroes_cloud_budgets_and_metrics_migration_is_scoped(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch, _queries) = spawn_mock_clickhouse(Arc::new(|_body| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "simulated ClickHouse outage".to_string(),
        )
    }))
    .await?;
    let (base_deps, _cache) = deps(&pool, Vec::new());
    let failing_ch_deps = base_deps.clone().with_clickhouse(ch);

    let project_id = create_project(&pool, "ChFailureSafety").await?;
    let now = Utc::now();

    // 1. SecurityEvents:EraseUsers MUST mark Failed (NEVER Completed) on ClickHouse error!
    let erasure_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "SecurityUserErasureRequest"
           (version, "projectId", "userToErase", tokens, status, "requestedAt")
           VALUES (1, $1, 'alice@example.com', '[]'::jsonb, 'Pending', $2) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    run_job(
        &failing_ch_deps,
        "SecurityEvents:EraseUsers",
        JobDeadline::none(),
    )
    .await?;
    let erasure_row = sqlx::query(
        r#"SELECT status, "failureReason", "completedAt" FROM "SecurityUserErasureRequest" WHERE _id = $1"#,
    )
    .bind(erasure_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(erasure_row.try_get::<String, _>("status")?, "Failed");
    assert!(erasure_row
        .try_get::<Option<String>, _>("failureReason")?
        .is_some());
    assert!(erasure_row
        .try_get::<Option<chrono::DateTime<Utc>>, _>("completedAt")?
        .is_none());

    // 2. Cloud:EvaluateCloudBudgets MUST NOT overwrite spentThisMonth with 0 on ClickHouse error!
    let budget_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudBudget"
           (version, "projectId", name, "monthlyAmount", "spentThisMonth", "isEnabled")
           VALUES (1, $1, 'Prod Spend', 1000, 420.50, TRUE) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let budget_res = run_job(
        &failing_ch_deps,
        "Cloud:EvaluateCloudBudgets",
        JobDeadline::none(),
    )
    .await;
    assert!(
        budget_res.is_err(),
        "Cloud:EvaluateCloudBudgets must surface ClickHouse failure"
    );
    let preserved_spend: f64 =
        sqlx::query_scalar(r#"SELECT "spentThisMonth"::float8 FROM "CloudBudget" WHERE _id = $1"#)
            .bind(budget_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        (preserved_spend - 420.50).abs() < 0.01,
        "ClickHouse failure must not overwrite spentThisMonth with 0, got {preserved_spend}"
    );

    // 3. Cloud:MoveOffRetiredCloudMetrics migrates Metrics monitors only and leaves others alone.
    let mon_status_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority, "isOperationalState")
           VALUES (1, $1, 'Operational', 'operational', '#10b981', 1, TRUE) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let metrics_mon: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor"
           (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId", "monitorSteps")
           VALUES (1, $1, 'Cosmos Latency', 'cosmos-lat', 'Metrics', $2, $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(mon_status_id)
    .bind(json!({"metric": "ServerSideLatency"}))
    .fetch_one(&pool)
    .await?;
    let web_mon: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor"
           (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId", "monitorSteps")
           VALUES (1, $1, 'Web Check', 'web-check', 'Website', $2, $3) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(mon_status_id)
    .bind(json!({"note": "ServerSideLatency"}))
    .fetch_one(&pool)
    .await?;

    let moved = run_job(
        &base_deps,
        "Cloud:MoveOffRetiredCloudMetrics",
        JobDeadline::none(),
    )
    .await?;
    assert_eq!(moved.records_processed, 1);
    let updated_steps: Value =
        sqlx::query_scalar(r#"SELECT "monitorSteps" FROM "Monitor" WHERE _id = $1"#)
            .bind(metrics_mon)
            .fetch_one(&pool)
            .await?;
    assert_eq!(updated_steps["metric"], "ServerSideLatencyGateway");
    let untouched_steps: Value =
        sqlx::query_scalar(r#"SELECT "monitorSteps" FROM "Monitor" WHERE _id = $1"#)
            .bind(web_mon)
            .fetch_one(&pool)
            .await?;
    assert_eq!(untouched_steps["note"], "ServerSideLatency");

    Ok(())
}

// ============================================================================
// 11. #14397 Finding 3 — Resolved retention refreshes surviving episode count
//     and saves wrap-around project cursor
// ============================================================================

#[tokio::test]
async fn resolved_retention_refreshes_surviving_episode_count_and_persists_cursor() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, cache) = deps(&pool, Vec::new());
    let project_id = create_project(&pool, "RetentionEpCount").await?;
    let now = Utc::now();
    let old = now - ChronoDuration::days(120);

    sqlx::query(
        r#"UPDATE "Project"
           SET "incidentRetentionInDays" = 30,
               "keepIncidentsWithCompletedPostmortem" = TRUE
           WHERE _id = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let resolved_state: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isResolvedState")
           VALUES (1, $1, 'Resolved', 'resolved', '#10b981', 3, TRUE) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let severity: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Sev1', 'sev1', '#ef4444', 1) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let pm_done: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentPostmortemStatus" (version, "projectId", name, slug, color, "order", "isCompletedStatus")
           VALUES (1, $1, 'Published', 'published', '#10b981', 2, TRUE) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    let episode_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentEpisode"
           (version, "projectId", title, "currentIncidentStateId", "incidentSeverityId",
            "incidentCount", "resolvedAt", "createdAt")
           VALUES (1, $1, 'Outage Episode', $2, $3, 2, $4, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(resolved_state)
    .bind(severity)
    .bind(old)
    .fetch_one(&pool)
    .await?;

    let deletable_inc: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident"
           (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "createdAt")
           VALUES (1, $1, 'Old No PM', 'old-no-pm', $2, $3, $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(resolved_state)
    .bind(severity)
    .bind(old)
    .fetch_one(&pool)
    .await?;
    let kept_pm_inc: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident"
           (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId",
            "postmortemStatusId", "createdAt")
           VALUES (1, $1, 'Old Completed PM', 'old-completed-pm', $2, $3, $4, $5) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(resolved_state)
    .bind(severity)
    .bind(pm_done)
    .bind(old)
    .fetch_one(&pool)
    .await?;

    for inc_id in [deletable_inc, kept_pm_inc] {
        sqlx::query(
            r#"INSERT INTO "IncidentEpisodeMember"
               (version, "projectId", "incidentEpisodeId", "incidentId")
               VALUES (1, $1, $2, $3)"#,
        )
        .bind(project_id)
        .bind(episode_id)
        .bind(inc_id)
        .execute(&pool)
        .await?;
    }

    run_job(
        &deps,
        "Incident:DeleteResolvedIncidents",
        JobDeadline::none(),
    )
    .await?;

    assert!(
        !sqlx::query_scalar::<_, bool>(r#"SELECT EXISTS(SELECT 1 FROM "Incident" WHERE _id = $1)"#)
            .bind(deletable_inc)
            .fetch_one(&pool)
            .await?
    );
    assert!(
        sqlx::query_scalar::<_, bool>(r#"SELECT EXISTS(SELECT 1 FROM "Incident" WHERE _id = $1)"#)
            .bind(kept_pm_inc)
            .fetch_one(&pool)
            .await?
    );
    let refreshed_count: i32 =
        sqlx::query_scalar(r#"SELECT "incidentCount" FROM "IncidentEpisode" WHERE _id = $1"#)
            .bind(episode_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        refreshed_count, 1,
        "surviving IncidentEpisode must refresh incidentCount after losing deleted members"
    );
    let saved_cursor =
        ou_cache::CacheBackend::get(cache.as_ref(), "resolved-record-retention-cursor:incident")
            .await?;
    assert_eq!(
        saved_cursor.as_deref(),
        Some(project_id.to_string().as_str())
    );

    Ok(())
}
