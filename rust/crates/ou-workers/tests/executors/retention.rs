//! `HardDelete:HardDeleteItemsInDatabase` and `HardDelete:HardDeleteOlderItemsInDatabase`, run as
//! the worker runs them on a database with the schema a new installation has: the rows Node's
//! purges (`SoftDeletedRowsPurge`, `OlderRowsPurge`, `TablePurgeWalk`) deleted for good go, and
//! every other row stays.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::rows_kept::ROWS_KEPT;
use ou_db_pg::{
    find_column, find_table, DbError, DeleteBy, HookContext, ModelHooks, OnDelete, PgHookRegistry,
    PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_workers::execution::{CronRunReport, JobDeadline};
use ou_workers::executors::retention::{
    purge_soft_deleted_rows, window_of, ServerLogRetentionLengths, Window, WindowSettings,
    LOG_TABLES, OWN_WINDOWS, PURGE_TIME_BUDGET, SERVICE_TABLES,
};
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::fixtures::{deps, run_job, TestResult};

const SOFT_DELETED_JOB: &str = "HardDelete:HardDeleteItemsInDatabase";
const OLDER_ROWS_JOB: &str = "HardDelete:HardDeleteOlderItemsInDatabase";

/// A label's hooks: what a delete's hook read of the rows it takes, the rows it was told went,
/// and whether it refuses the delete.
#[derive(Default)]
struct LabelDeletes {
    read: Mutex<Vec<Uuid>>,
    deleted: Mutex<Vec<Uuid>>,
    refuses: bool,
}

#[async_trait]
impl ModelHooks for LabelDeletes {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if self.refuses {
            return Err(DbError::BadData("this label stays".to_string()));
        }
        let mut select = Map::new();
        select.insert("name".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        self.read.lock().extend(
            rows.iter()
                .filter_map(|row| row.get("_id").and_then(Value::as_str))
                .filter_map(|id| Uuid::parse_str(id).ok()),
        );
        Ok(OnDelete::new(delete_by))
    }

    async fn on_hard_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.deleted.lock().extend_from_slice(deleted_ids);
        Ok(())
    }
}

/// A worker's stores whose service runs `hooks` for labels, on a server that bills or not.
fn deps_with_label_hooks(
    pool: &PgPool,
    hooks: Arc<LabelDeletes>,
    is_billing_enabled: bool,
) -> Result<ExecutorDeps, Box<dyn std::error::Error>> {
    let mut registry = PgHookRegistry::new();
    registry.register("Label", hooks)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );
    Ok(ExecutorDeps::new(
        pool.clone(),
        Arc::new(service),
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_billing_enabled(is_billing_enabled))
}

async fn create_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Retention', $1) RETURNING _id"#,
    )
    .bind(format!("retention-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

/// A label of `project`, deleted `deleted_days_ago` (never, for `None`).
async fn label(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    deleted_days_ago: Option<i64>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Label" (version, "projectId", name, slug, color, "deletedAt")
           VALUES (1, $1, $2, $2, '#000000', $3) RETURNING _id"#,
    )
    .bind(project)
    .bind(name)
    .bind(deleted_days_ago.map(|days| Utc::now() - ChronoDuration::days(days)))
    .fetch_one(pool)
    .await
}

/// A network device of `project`, and a device discovered on it, deleted `deleted_days_ago` -
/// as the hourly age-out of the devices nothing sees any more deletes them.
async fn discovered_device(
    pool: &PgPool,
    project: Uuid,
    deleted_days_ago: i64,
) -> Result<Uuid, sqlx::Error> {
    let suffix = Uuid::new_v4().simple().to_string();
    let switch: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkDevice" (version, "projectId", name, slug, hostname)
           VALUES (1, $1, $2, $2, '10.0.0.1') RETURNING _id"#,
    )
    .bind(project)
    .bind(format!("switch-{suffix}"))
    .fetch_one(pool)
    .await?;
    sqlx::query_scalar(
        r#"INSERT INTO "NetworkEndpoint" (version, "projectId", "macAddress", "attachedNetworkDeviceId", "deletedAt")
           VALUES (1, $1, $2, $3, $4) RETURNING _id"#,
    )
    .bind(project)
    .bind(format!("aa:bb:cc:{}:{}:{}", &suffix[..2], &suffix[2..4], &suffix[4..6]))
    .bind(switch)
    .bind(Utc::now() - ChronoDuration::days(deleted_days_ago))
    .fetch_one(pool)
    .await
}

/// Whether the row `id` of `table` is still there, deleted before or not.
async fn exists(pool: &PgPool, table: &str, id: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT EXISTS (SELECT 1 FROM "{table}" WHERE "_id" = $1)"#
    )))
    .bind(id)
    .fetch_one(pool)
    .await
}

async fn count(pool: &PgPool, table: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT COUNT(*) FROM "{table}""#
    )))
    .fetch_one(pool)
    .await
}

/// Where billing is off, only the discovered devices deleted over 30 days ago go; where it is on,
/// every table's rows deleted over 30 days ago go - through the records' service, so the table's
/// hooks read them and are told they went - except an invoice, which is never deleted, and a
/// table Node's service list does not hold. Rows deleted lately, and rows never deleted, stay.
#[tokio::test]
async fn rows_deleted_over_30_days_ago_go_for_good_where_nodes_purge_took_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = create_project(&pool).await?;
    let long_deleted = label(&pool, project, "long-deleted", Some(40)).await?;
    let lately_deleted = label(&pool, project, "lately-deleted", Some(2)).await?;
    let live = label(&pool, project, "live", None).await?;
    let device_long_deleted = discovered_device(&pool, project, 45).await?;
    let device_lately_deleted = discovered_device(&pool, project, 3).await?;
    let invoice: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "BillingInvoice" (version, "projectId", amount, "currencyCode", "downloadableLink", status,
               "paymentProviderCustomerId", "paymentProviderInvoiceId", "deletedAt")
           VALUES (1, $1, 10, 'USD', 'https://example.com/invoice', 'paid', 'cus_1', 'in_1', $2) RETURNING _id"#,
    )
    .bind(project)
    .bind(Utc::now() - ChronoDuration::days(40))
    .fetch_one(&pool)
    .await?;
    // Saved metric views have no service in Node's list: the purge never read their table.
    let saved_view: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MetricSavedView" (version, "projectId", name, query, "deletedAt")
           VALUES (1, $1, 'Old view', '{}'::jsonb, $2) RETURNING _id"#,
    )
    .bind(project)
    .bind(Utc::now() - ChronoDuration::days(40))
    .fetch_one(&pool)
    .await?;

    let hooks = Arc::new(LabelDeletes::default());
    let self_hosted = deps_with_label_hooks(&pool, hooks.clone(), false)?;
    run_job(&self_hosted, SOFT_DELETED_JOB, JobDeadline::none()).await?;
    assert!(!exists(&pool, "NetworkEndpoint", device_long_deleted).await?);
    assert!(exists(&pool, "NetworkEndpoint", device_lately_deleted).await?);
    for id in [long_deleted, lately_deleted, live] {
        assert!(
            exists(&pool, "Label", id).await?,
            "a self-hosted server keeps {id}"
        );
    }
    assert!(hooks.read.lock().is_empty());
    assert!(exists(&pool, "BillingInvoice", invoice).await?);
    assert!(exists(&pool, "MetricSavedView", saved_view).await?);

    let cloud = deps_with_label_hooks(&pool, hooks.clone(), true)?;
    run_job(&cloud, SOFT_DELETED_JOB, JobDeadline::none()).await?;
    assert!(!exists(&pool, "Label", long_deleted).await?);
    assert!(exists(&pool, "Label", lately_deleted).await?);
    assert!(exists(&pool, "Label", live).await?);
    assert_eq!(hooks.read.lock().clone(), vec![long_deleted]);
    assert_eq!(hooks.deleted.lock().clone(), vec![long_deleted]);
    assert!(exists(&pool, "NetworkEndpoint", device_lately_deleted).await?);
    assert!(exists(&pool, "BillingInvoice", invoice).await?);
    assert!(exists(&pool, "MetricSavedView", saved_view).await?);
    Ok(())
}

/// A run spends its time budget draining backlogs, and each table left still gets a batch: with
/// no time at all, 1,000 of the 1,500 labels go and so does the discovered device, and the next
/// run takes the rest. A table whose delete fails is tried again next run, the others go on, and
/// the run ends as partly failed.
#[tokio::test]
async fn each_table_gets_a_batch_and_a_table_that_fails_leaves_the_others_to_go_on() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = create_project(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "Label" (version, "projectId", name, slug, color, "deletedAt")
           SELECT 1, $1, 'label-' || n, 'label-' || n, '#000000', now() - interval '40 days'
           FROM generate_series(1, 1500) AS n"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let device = discovered_device(&pool, project, 40).await?;

    let (cloud, _cache) = deps(&pool, Vec::new());
    let cloud = cloud.with_billing_enabled(true);
    let report = CronRunReport::new();
    purge_soft_deleted_rows(&cloud, &JobDeadline::none(), &report, Duration::ZERO).await?;
    assert_eq!(count(&pool, "Label").await?, 500);
    assert!(!exists(&pool, "NetworkEndpoint", device).await?);
    assert!(report.into_failure().is_none());
    purge_soft_deleted_rows(&cloud, &JobDeadline::none(), &report, PURGE_TIME_BUDGET).await?;
    assert_eq!(count(&pool, "Label").await?, 0);

    // A table whose delete fails stays for the next run, and the others go on.
    let refusing = Arc::new(LabelDeletes {
        refuses: true,
        ..LabelDeletes::default()
    });
    let kept = label(&pool, project, "refused", Some(40)).await?;
    let other_device = discovered_device(&pool, project, 40).await?;
    let failing = deps_with_label_hooks(&pool, refusing, true)?;
    let report = CronRunReport::new();
    purge_soft_deleted_rows(&failing, &JobDeadline::none(), &report, PURGE_TIME_BUDGET).await?;
    assert!(exists(&pool, "Label", kept).await?);
    assert!(!exists(&pool, "NetworkEndpoint", other_device).await?);
    let failure = report
        .into_failure()
        .ok_or("the run did not end as partly failed")?;
    assert!(
        failure.to_string().contains("this label stays"),
        "{failure}"
    );

    // Past the deadline, the tables left wait for the next run.
    let ended = JobDeadline::none();
    ended.end(ou_workers::execution::DeadlineReason::Timeout(
        "time is up".to_string(),
    ));
    let late_device = discovered_device(&pool, project, 40).await?;
    purge_soft_deleted_rows(&cloud, &ended, &CronRunReport::new(), PURGE_TIME_BUDGET).await?;
    assert!(exists(&pool, "NetworkEndpoint", late_device).await?);
    Ok(())
}

/// Each table keeps its rows as long as Node's service said: a rule for three years and a short
/// link for three days only where billing is on, feedback for a year on every installation, and a
/// self-hosted server's notification logs as long as its master admin set, where OneUptime Cloud
/// keeps its own three days. A state timeline's current row stays however old it is; the rows
/// before it go.
#[tokio::test]
async fn rows_older_than_their_table_keeps_them_go_by_nodes_windows() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = create_project(&pool).await?;
    let now = Utc::now();
    let days_ago = |days: i64| now - ChronoDuration::days(days);

    let rule = |name: &'static str, age: i64| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                r#"INSERT INTO "AlertLabelRule" (version, "projectId", name, "createdAt")
                   VALUES (1, $1, $2, $3) RETURNING _id"#,
            )
            .bind(project)
            .bind(name)
            .bind(now - ChronoDuration::days(age))
            .fetch_one(&pool)
            .await
        }
    };
    let rule_of_four_years = rule("four years", 4 * 365).await?;
    let rule_of_two_years = rule("two years", 2 * 365).await?;
    let link: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ShortLink" (version, "shortId", link, "createdAt")
           VALUES (1, 'abc123', 'https://example.com', $1) RETURNING _id"#,
    )
    .bind(days_ago(5))
    .fetch_one(&pool)
    .await?;
    let feedback = |age: i64| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                r#"INSERT INTO "ProductFeedback" (version, kind, "createdAt")
                   VALUES (1, 'Idea', $1) RETURNING _id"#,
            )
            .bind(now - ChronoDuration::days(age))
            .fetch_one(&pool)
            .await
        }
    };
    let old_feedback = feedback(400).await?;
    let new_feedback = feedback(10).await?;
    let email = |age: i64| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                r#"INSERT INTO "EmailLog" (version, "projectId", subject, status, "createdAt")
                   VALUES (1, $1, 'Incident created', 'Success', $2) RETURNING _id"#,
            )
            .bind(project)
            .bind(now - ChronoDuration::days(age))
            .fetch_one(&pool)
            .await
        }
    };
    let email_of_20_days = email(20).await?;
    let email_of_5_days = email(5).await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (_id, version, "notificationLogRetentionInDays")
           VALUES ($1, 1, 10)
           ON CONFLICT (_id) DO UPDATE SET "notificationLogRetentionInDays" = 10"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;

    // An alert of today whose states were written four years ago: created, then acknowledged,
    // which is its current state.
    let state: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertState" (version, "projectId", name, color, "order")
           VALUES (1, $1, 'Acknowledged', '#ffaa00', 2) RETURNING _id"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    let severity: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'High', 'high', '#ff0000', 1) RETURNING _id"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    let alert: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Alert" (version, "projectId", title, "currentAlertStateId", "alertSeverityId")
           VALUES (1, $1, 'Disk full', $2, $3) RETURNING _id"#,
    )
    .bind(project)
    .bind(state)
    .bind(severity)
    .fetch_one(&pool)
    .await?;
    let alert_state = |starts: i64, ends: Option<i64>| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                r#"INSERT INTO "AlertStateTimeline" (version, "projectId", "alertId", "alertStateId", "startsAt", "endsAt", "createdAt")
                   VALUES (1, $1, $2, $3, $4, $5, $4) RETURNING _id"#,
            )
            .bind(project)
            .bind(alert)
            .bind(state)
            .bind(now - ChronoDuration::days(starts))
            .bind(ends.map(|ends| now - ChronoDuration::days(ends)))
            .fetch_one(&pool)
            .await
        }
    };
    let created_state = alert_state(4 * 365 + 2, Some(4 * 365 + 1)).await?;
    let current_state = alert_state(4 * 365 + 1, None).await?;

    let (self_hosted, _cache) = deps(&pool, Vec::new());
    let self_hosted = self_hosted.with_billing_enabled(false);
    run_job(&self_hosted, OLDER_ROWS_JOB, JobDeadline::none()).await?;
    for (table, id) in [
        ("AlertLabelRule", rule_of_four_years),
        ("AlertLabelRule", rule_of_two_years),
        ("ShortLink", link),
        ("ProductFeedback", new_feedback),
        ("EmailLog", email_of_5_days),
        ("AlertStateTimeline", created_state),
        ("AlertStateTimeline", current_state),
    ] {
        assert!(
            exists(&pool, table, id).await?,
            "a self-hosted server keeps {table} {id}"
        );
    }
    assert!(!exists(&pool, "ProductFeedback", old_feedback).await?);
    assert!(!exists(&pool, "EmailLog", email_of_20_days).await?);

    let (cloud, _cache) = deps(&pool, Vec::new());
    let cloud = cloud.with_billing_enabled(true);
    run_job(&cloud, OLDER_ROWS_JOB, JobDeadline::none()).await?;
    assert!(!exists(&pool, "AlertLabelRule", rule_of_four_years).await?);
    assert!(exists(&pool, "AlertLabelRule", rule_of_two_years).await?);
    assert!(!exists(&pool, "ShortLink", link).await?);
    assert!(exists(&pool, "ProductFeedback", new_feedback).await?);
    assert!(!exists(&pool, "EmailLog", email_of_5_days).await?);
    assert!(!exists(&pool, "AlertStateTimeline", created_state).await?);
    assert!(
        exists(&pool, "AlertStateTimeline", current_state).await?,
        "an alert's current state stays however old it is"
    );
    assert!(exists(&pool, "Alert", alert).await?);
    Ok(())
}

/// What limited a deleted resource is kept as long as its telemetry can be (#18735), on every
/// server.
#[tokio::test]
async fn what_limited_a_deleted_resource_goes_once_its_telemetry_is_gone() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = create_project(&pool).await?;
    let [long_ago, lately] = [1, 2].map(Uuid::from_u128);
    for (resource, days) in [(long_ago, 3_700), (lately, 3_600)] {
        sqlx::query(
            r#"INSERT INTO "ou_deleted_resources" ("resource_id", "project_id", "kind", "was_owned", "deleted_at")
               VALUES ($1, $2, 'Service', true, now() - make_interval(days => $3))"#,
        )
        .bind(resource)
        .bind(project)
        .bind(days)
        .execute(&pool)
        .await?;
    }
    let (self_hosted, _cache) = deps(&pool, Vec::new());
    let self_hosted = self_hosted.with_billing_enabled(false);
    run_job(&self_hosted, OLDER_ROWS_JOB, JobDeadline::none()).await?;
    let left: Vec<Uuid> = sqlx::query_scalar(r#"SELECT "resource_id" FROM "ou_deleted_resources""#)
        .fetch_all(&pool)
        .await?;
    assert_eq!(left, [lately]);
    Ok(())
}

/// A project that keeps its resolved incidents for more days than there are keeps them, and the
/// projects after it lose the ones they chose to, in the same run.
#[tokio::test]
async fn more_days_than_there_are_keep_everything_and_hold_up_no_other_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut incidents = Vec::new();
    // Projects are gone through by ID.
    for (project, days) in [(1, i32::MAX), (2, 30)] {
        let incident: Uuid = sqlx::query_scalar(
            r#"WITH project AS (
                   INSERT INTO "Project" (_id, version, name, slug, "incidentRetentionInDays")
                   VALUES ($1, 1, 'Retention', 'retention-' || $1, $2) RETURNING _id
               ), state AS (
                   INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order",
                       "isResolvedState")
                   SELECT 1, _id, 'Resolved', 'resolved', '#00ff00', 3, true FROM project
                   RETURNING _id
               ), severity AS (
                   INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
                   SELECT 1, _id, 'Critical', 'critical', '#ff0000', 1 FROM project RETURNING _id
               )
               INSERT INTO "Incident" (version, "projectId", title, slug,
                   "currentIncidentStateId", "incidentSeverityId", "createdAt")
               SELECT 1, project._id, 'An old one', 'old-' || $1, state._id, severity._id,
                   now() - interval '40 days'
               FROM project, state, severity RETURNING _id"#,
        )
        .bind(Uuid::from_u128(project))
        .bind(days)
        .fetch_one(&pool)
        .await?;
        incidents.push(incident);
    }
    let (deps, _cache) = deps(&pool, Vec::new());
    let job = "Incident:DeleteResolvedIncidents";
    let run = run_job(&deps, job, JobDeadline::none()).await?;
    assert_eq!(run.records_processed, 1);
    let mut left = Vec::new();
    for incident in incidents {
        left.push(exists(&pool, "Incident", incident).await?);
    }
    assert_eq!(left, [true, false]);
    Ok(())
}

/// Node's windows: where billing is off, only the windows every installation keeps and the
/// server's own lengths apply; the monitors' status history length shortens OneUptime Cloud's
/// three years of a monitor's feed, while the other kinds never shorten a table's own window.
#[test]
fn the_windows_are_nodes() {
    let lengths = ServerLogRetentionLengths {
        notification_logs_days: 10,
        run_logs_days: 90,
        ai_history_days: 30,
        monitor_status_history_days: 400,
    };
    let self_hosted = WindowSettings {
        is_billing_enabled: false,
        lengths: Some(lengths),
        source_map_days: 90,
    };
    let cloud = WindowSettings {
        is_billing_enabled: true,
        ..self_hosted
    };
    let window = |column, days| Some(Window { column, days });
    assert_eq!(window_of("AlertLabelRule", &self_hosted), None);
    assert_eq!(
        window_of("AlertLabelRule", &cloud),
        window("createdAt", 3 * 365)
    );
    assert_eq!(window_of("EmailLog", &self_hosted), window("createdAt", 10));
    assert_eq!(window_of("EmailLog", &cloud), window("createdAt", 3));
    assert_eq!(window_of("MonitorFeed", &cloud), window("createdAt", 400));
    assert_eq!(
        window_of("MonitorStatusTimeline", &cloud),
        window("endsAt", 400)
    );
    assert_eq!(
        window_of("ServerEmailLog", &self_hosted),
        window("createdAt", 30)
    );
    assert_eq!(window_of("ServerEmailLog", &cloud), window("createdAt", 3));
    assert_eq!(
        window_of("TelemetrySourceMapContent", &self_hosted),
        window("updatedAt", 91)
    );
    // The server's lengths unread: only the tables' own windows.
    let unread = WindowSettings {
        lengths: None,
        ..self_hosted
    };
    assert_eq!(window_of("EmailLog", &unread), None);
    // A table with no window and no kind of log keeps its rows.
    assert_eq!(window_of("Project", &cloud), None);
    // Every window is of a table the purges take.
    for own in OWN_WINDOWS {
        assert!(SERVICE_TABLES.contains(&own.table), "{}", own.table);
    }
}

/// Every table the purges take is one the schema describes, by the columns its window and its
/// kind of log name, and every state timeline names its record and its span.
#[test]
fn every_table_the_purges_take_is_described_by_the_schema() {
    for table in SERVICE_TABLES {
        let descriptor = find_table(table);
        assert!(descriptor.is_some(), "{table} is not in the schema");
        assert!(
            descriptor
                .and_then(|descriptor| find_column(descriptor, "deletedAt"))
                .is_some(),
            "{table}"
        );
    }
    let columns = OWN_WINDOWS
        .iter()
        .map(|own| (own.table, own.column))
        .chain(LOG_TABLES.iter().map(|&(table, _, column)| (table, column)));
    for (table, column) in columns {
        let descriptor = find_table(table);
        assert!(
            descriptor
                .and_then(|table| find_column(table, column))
                .is_some(),
            "{table}.{column}"
        );
    }
    for kept in ROWS_KEPT {
        assert!(SERVICE_TABLES.contains(&kept.table), "{}", kept.table);
        let descriptor = find_table(kept.table);
        for column in [kept.parent_column, "startsAt", "endsAt"] {
            assert!(
                descriptor
                    .and_then(|table| find_column(table, column))
                    .is_some(),
                "{}.{column}",
                kept.table
            );
        }
    }
}

/// Walks every PostgreSQL table in the Schema IR with a `deletedAt` column so a newly added
/// model cannot silently be omitted from soft-delete retention purges (`#21821`).
#[test]
fn every_soft_deletable_schema_table_is_in_service_tables_or_explicitly_exempt() {
    const NOT_PURGED_BY_RETENTION_TABLES: &[&str] = &[
        "AIConversationMessage",
        "AIPostmortemRule",
        "AIRunEvent",
        "AcmeChallenge",
        "AutoRemediationDecision",
        "AutoRemediationRule",
        "AutoRemediationSuggestion",
        "CloudApp",
        "CloudAppRevision",
        "CloudResource",
        "CloudResourceInstance",
        "CustomNotificationChannel",
        "DashboardOIDC",
        "DashboardSSO",
        "DockerResource",
        "EncryptionSecretPendingRehash",
        "ExceptionSavedView",
        "FormOIDC",
        "FormSSO",
        "GlobalConfig",
        "Host",
        "IncidentPostmortemDocumentEdit",
        "IncomingCallLogItem",
        "IoTDevice",
        "IoTDeviceCredential",
        "IoTFleet",
        "KubernetesAiAgent",
        "KubernetesContainer",
        "KubernetesResource",
        "LogDropFilter",
        "LogPipelineProcessor",
        "LogRecordingRule",
        "LogSavedView",
        "LogScrubRule",
        "MetricPipelineRule",
        "MetricRecordingRule",
        "MetricSavedView",
        "MetricType",
        "MonitorTemplateChange",
        "NetworkDeviceDiscoveryImport",
        "PodmanResource",
        "ProjectMilestone",
        "ProjectSCIM",
        "ProjectUserPreference",
        "ResourceAiAgent",
        "RumApplication",
        "RumApplicationClient",
        "RumProductAnalyticsSavedView",
        "Runbook",
        "RunbookExecution",
        "RunbookRule",
        "Runner",
        "RunnerJob",
        "SecurityAutomaticResponseAction",
        "SecurityBlockCloudWaf",
        "SecurityBlockDestinationConfirmation",
        "ServerlessFunction",
        "ServerlessFunctionInstance",
        "StatusPageSCIM",
        "TeamCustomField",
        "TelemetryExceptionActivity",
        "TelemetryIngestionKeyRefusal",
        "TelemetryIngestionTeamLabelBudget",
        "ToolImportRecord",
        "ToolImportRun",
        "TraceDropFilter",
        "TracePipelineProcessor",
        "TraceRecordingRule",
        "TraceSavedView",
        "TraceScrubRule",
        "UserPush",
        "UserWebhook",
    ];

    let listed: BTreeSet<&str> = SERVICE_TABLES.iter().copied().collect();
    let exempt: BTreeSet<&str> = NOT_PURGED_BY_RETENTION_TABLES.iter().copied().collect();
    assert_eq!(
        listed.len(),
        SERVICE_TABLES.len(),
        "duplicate in SERVICE_TABLES"
    );
    assert!(
        listed.is_disjoint(&exempt),
        "table appears in both SERVICE_TABLES and NOT_PURGED_BY_RETENTION_TABLES"
    );

    let schema_tables: BTreeSet<&str> = ou_schema_ir::pg_tables()
        .iter()
        .filter(|t| t.find_column("deletedAt").is_some())
        .map(|t| t.table_name)
        .collect();
    let covered: BTreeSet<&str> = listed.union(&exempt).copied().collect();
    assert_eq!(
        covered, schema_tables,
        "SERVICE_TABLES is out of step with soft-deletable tables in schema IR"
    );
}
