//! What somebody decides about a database or a message queue goes before the clean-up, which
//! archives those nobody has seen for a while, and the discovery, which brings them back (#17952).
//! The jobs run as the worker runs them, and what is decided goes over the hooks of a server.

use crate::common::{
    clickhouse_with, deps, service_with_hooks, write_unchecked, AnyError, TestResult,
};
use crate::{database_cleanup, message_queue_discovery as queues};
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{
    find_table, InteractionProps, UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_telemetry::discovery::Batch;
use ou_telemetry::inventory::heartbeat;
use ou_telemetry::otlp_codec::{AnyValue, KeyValue};
use ou_telemetry::server_cache;
use ou_telemetry::service_resolution::{
    PgTelemetryServiceStore, RequestFiling, TelemetryPillar, TelemetryServiceResolver,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const MEMBER: &str = "22222222-2222-4222-8222-222222222222";
const LABEL: &str = "33333333-3333-4333-8333-333333333333";

/// What a record says of itself: whether it is archived, whether a job archived it, and whether
/// somebody restored it.
type Standing = (bool, bool, bool);

const ARCHIVED_BY_A_JOB: Standing = (true, true, false);
const ARCHIVED_BY_SOMEBODY: Standing = (true, false, false);
const RESTORED_BY_SOMEBODY: Standing = (false, false, true);
const ARCHIVED_BY_A_JOB_LATER: Standing = (true, true, true);

/// The two records of a kind in the project.
struct Records<'a> {
    pool: &'a PgPool,
    table: &'static str,
    /// Its column in the table of its labels.
    id_column: &'static str,
    clean_up: &'static str,
}

impl Records<'_> {
    /// A member of the project writes `data` to both at once.
    async fn decide(&self, data: Value) -> TestResult {
        let mut member = InteractionProps::for_user(MEMBER, Some(PROJECT));
        let owner = UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        };
        member
            .user_tenant_access_permission
            .insert(PROJECT.to_string(), owner);
        let data = data.as_object().cloned().ok_or("the columns to write")?;
        let table = find_table(self.table).ok_or("there is no such table")?;
        let both = UpdateBy::new(Map::new(), data, member);
        let changed = service_with_hooks(self.pool)?
            .update_by(table, both)
            .await?;
        assert_eq!(changed, 2, "{}", self.table);
        Ok(())
    }

    async fn days_pass(&self, days: i32) -> TestResult {
        let sql = format!(
            r#"UPDATE "{}" SET "createdAt" = "createdAt" - make_interval(days => $1),
                   "lastSeenAt" = "lastSeenAt" - make_interval(days => $1),
                   "manuallyRestoredAt" = "manuallyRestoredAt" - make_interval(days => $1)"#,
            self.table
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(days)
            .execute(self.pool)
            .await?;
        Ok(())
    }

    /// Where both stand once the clean-up ran.
    async fn cleaned_up(&self) -> Result<Vec<Standing>, AnyError> {
        database_cleanup::run(&deps(self.pool), self.clean_up).await?;
        self.standing().await
    }

    async fn standing(&self) -> Result<Vec<Standing>, AnyError> {
        let sql = format!(
            r#"SELECT "isArchived", "autoArchivedAt" IS NOT NULL, "manuallyRestoredAt" IS NOT NULL
               FROM "{}""#,
            self.table
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .fetch_all(self.pool)
            .await?)
    }

    /// Attaches the label to both, the way a rule of the project does.
    async fn label_by_rule(&self) -> TestResult {
        let (table, id_column) = (self.table, self.id_column);
        let sql = format!(
            r#"WITH labelled AS (
                   UPDATE "{table}"
                   SET "automaticAssignments" = '{{"labelIds": ["{LABEL}"]}}' RETURNING "_id"
               )
               INSERT INTO "{table}Label" ("{id_column}", "labelId")
               SELECT "_id", '{LABEL}' FROM labelled"#
        );
        Ok(write_unchecked(self.pool, &sql).await?)
    }
}

async fn seed(pool: &PgPool) -> TestResult {
    let sql = format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{PROJECT}', 1, 'Acme', 'acme');
           INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ('{MEMBER}', 1, 'Ann', 'ann@example.com', 'ann');
           INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ('{LABEL}', 1, '{PROJECT}', 'Payments', 'payments', '#000000')"#
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(pool)
        .await?;
    Ok(())
}

/// Two records that `seen` lets the discovery see: found, archived, restored and archived again.
async fn what_somebody_decides_stands(
    records: Records<'_>,
    seen: impl AsyncFn() -> TestResult,
) -> TestResult {
    seen().await?;
    records.days_pass(10).await?;
    assert_eq!(records.cleaned_up().await?, [ARCHIVED_BY_A_JOB; 2]);

    // Restored, both stay for thirty days though nothing sees them.
    records.decide(json!({ "isArchived": false })).await?;
    assert_eq!(records.cleaned_up().await?, [RESTORED_BY_SOMEBODY; 2]);
    records.days_pass(29).await?;
    assert_eq!(records.cleaned_up().await?, [RESTORED_BY_SOMEBODY; 2]);
    records.days_pass(2).await?;
    assert_eq!(records.cleaned_up().await?, [ARCHIVED_BY_A_JOB_LATER; 2]);

    // Archived, both stay where they are though they are seen again.
    records.decide(json!({ "isArchived": true })).await?;
    seen().await?;
    assert_eq!(records.standing().await?, [ARCHIVED_BY_SOMEBODY; 2]);

    // Restored and seen again, they are like any other: archived once they are silent, and back
    // by themselves.
    records.decide(json!({ "isArchived": false })).await?;
    seen().await?;
    records.days_pass(10).await?;
    assert_eq!(records.cleaned_up().await?, [ARCHIVED_BY_A_JOB_LATER; 2]);
    seen().await?;
    assert_eq!(records.standing().await?, [RESTORED_BY_SOMEBODY; 2]);

    // A label a rule attached keeps neither from the archive. Once somebody saves it, it does.
    records.label_by_rule().await?;
    records.days_pass(10).await?;
    assert_eq!(records.cleaned_up().await?, [ARCHIVED_BY_A_JOB_LATER; 2]);
    seen().await?;
    records
        .decide(json!({ "labels": [{ "_id": LABEL }] }))
        .await?;
    records.days_pass(10).await?;
    assert_eq!(records.cleaned_up().await?, [RESTORED_BY_SOMEBODY; 2]);
    Ok(())
}

#[tokio::test]
async fn what_somebody_decides_about_a_database_stands() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let records = Records {
        pool: &pool,
        table: "DatabaseServer",
        id_column: "databaseServerId",
        clean_up: "DatabaseServer:CleanupStaleResources",
    };
    what_somebody_decides_stands(records, async || {
        // A server of its own each time, which remembers no database.
        let server = TelemetryServiceResolver::new(
            Arc::new(PgTelemetryServiceStore::new(pool.clone())),
            Arc::new(LocalCacheBackend::new(64)),
        );
        for address in ["orders-db.example.com", "billing-db.example.com"] {
            let collector = [
                ("db.system.name", "postgresql"),
                ("server.address", address),
            ]
            .map(|(key, value)| KeyValue {
                key: key.to_string(),
                value: AnyValue::String(value.to_string()),
            });
            let batch = Batch::of(TelemetryPillar::Metrics);
            server
                .resolve_primary_entity(PROJECT, &collector, &RequestFiling::default(), batch)
                .await?;
        }
        Ok(())
    })
    .await
}

#[tokio::test]
async fn what_somebody_decides_about_a_message_queue_stands() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(&["SpanItemV3", "MetricItemV3"]).await?);
    seed(&pool).await?;
    let project = Uuid::parse_str(PROJECT)?;
    let now = Utc::now();
    let mut sent = Vec::new();
    for topic in ["orders", "billing"] {
        let topic = queues::kafka(topic);
        let at = now - Duration::minutes(1);
        sent.extend(queues::spans(project, at, 3, "SPAN_KIND_PRODUCER", &topic));
    }
    queues::insert(&ch, "SpanItemV3", &sent).await?;
    let records = Records {
        pool: &pool,
        table: "MessageQueue",
        id_column: "messageQueueId",
        clean_up: "MessageQueue:CleanupStaleResources",
    };
    let deps = deps(&pool).with_clickhouse(ch.clone());
    what_somebody_decides_stands(records, async || {
        // That a queue is seen is written once a minute at most. More than that has passed here:
        // the server's cache and this process have forgotten the last time.
        server_cache::configure(Arc::new(LocalCacheBackend::new(64)));
        heartbeat::clear_memo();
        queues::run(&deps, &ch, project, now, &queues::SETTINGS).await;
        Ok(())
    })
    .await
}
