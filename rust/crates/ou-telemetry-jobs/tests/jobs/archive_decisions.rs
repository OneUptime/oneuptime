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
use ou_model_hooks::resource_rules::testing;
use ou_telemetry::discovery::Batch;
use ou_telemetry::inventory::heartbeat;
use ou_telemetry::otlp_codec::{AnyValue, KeyValue};
use ou_telemetry::server_cache;
use ou_telemetry::service_resolution::{
    PgTelemetryServiceStore, RequestFiling, TelemetryPillar, TelemetryServiceResolver,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const MEMBER: &str = "22222222-2222-4222-8222-222222222222";
const LABEL: &str = "33333333-3333-4333-8333-333333333333";
/// What the telemetry of a resource says for the label to be put on it.
const SENDS_THE_LABEL: (&str, &str) = ("oneuptime.label.team", "payments");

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
        assert_eq!(self.decide_on(json!({}), data).await?, 2, "{}", self.table);
        Ok(())
    }

    /// A member of the project writes `data` to those that `which` matches: how many.
    async fn decide_on(&self, which: Value, data: Value) -> Result<u64, AnyError> {
        let mut member = InteractionProps::for_user(MEMBER, Some(PROJECT));
        let owner = UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        };
        member
            .user_tenant_access_permission
            .insert(PROJECT.to_string(), owner);
        let data = data.as_object().cloned().ok_or("the columns to write")?;
        let which = which.as_object().cloned().unwrap_or_default();
        let table = find_table(self.table).ok_or("there is no such table")?;
        let written = UpdateBy::new(which, data, member);
        Ok(service_with_hooks(self.pool)?
            .update_by(table, written)
            .await?)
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
           VALUES ('{LABEL}', 1, '{PROJECT}', 'team:payments', 'team-payments', '#000000')"#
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
    what_somebody_decides_stands(records, async || collectors_report(&pool, &[]).await).await
}

/// The collectors of two databases send a batch each, which says `more` as well, to a server of
/// its own each time, which remembers no database.
async fn collectors_report(pool: &PgPool, more: &[(&str, &str)]) -> TestResult {
    let server = TelemetryServiceResolver::new(
        Arc::new(PgTelemetryServiceStore::new(pool.clone())),
        Arc::new(LocalCacheBackend::new(64)),
    );
    for address in ["orders-db.example.com", "billing-db.example.com"] {
        let database = [
            ("db.system.name", "postgresql"),
            ("server.address", address),
        ];
        let says = database.iter().chain(more);
        let collector: Vec<KeyValue> = says
            .map(|(key, value)| KeyValue {
                key: key.to_string(),
                value: AnyValue::String(value.to_string()),
            })
            .collect();
        let batch = Batch::of(TelemetryPillar::Metrics);
        server
            .resolve_primary_entity(PROJECT, &collector, &RequestFiling::default(), batch)
            .await?;
    }
    Ok(())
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

/// No label that a record got by itself keeps it from the archive once it is silent: not one its
/// telemetry sends (#18709), and not one a rule of the project put on it. A database and a queue
/// stay when somebody saved the label, also while telemetry goes on sending it. A cloud resource is
/// archived with its labels, whoever put them there.
#[tokio::test]
async fn a_silent_record_is_archived_unless_somebody_saved_its_label() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let kind = |table, id_column, clean_up| Records {
        pool: &pool,
        table,
        id_column,
        clean_up,
    };
    let clouds = kind(
        "CloudResource",
        "cloudResourceId",
        "Cloud:CleanupStaleResources",
    );
    let databases = kind(
        "DatabaseServer",
        "databaseServerId",
        "DatabaseServer:CleanupStaleResources",
    );
    let queues = kind(
        "MessageQueue",
        "messageQueueId",
        "MessageQueue:CleanupStaleResources",
    );

    // Two of each, which got the label by themselves.
    let now = Utc::now();
    collectors_report(&pool, &[SENDS_THE_LABEL]).await?;
    for name in ["orders", "billing"] {
        let bucket = json!({
            "name": name, "resourceIdentifier": name, "cloudResourceKind": "resource",
            "lastSeenAt": now,
        });
        let bucket = testing::seed(&pool, PROJECT, clouds.table, bucket).await?;
        testing::link(&pool, (clouds.table, &bucket), "labels", LABEL).await?;
        let topic = json!({
            "name": name, "destinationName": name, "queueIdentifier": name,
            "messagingSystem": "kafka", "discoverySource": "traces", "lastSeenAt": now,
        });
        testing::seed(&pool, PROJECT, queues.table, topic).await?;
    }
    queues.label_by_rule().await?;

    let kinds = [(clouds, false), (databases, true), (queues, true)];
    // A kind that a job starts to archive belongs here as well. An item of the asset inventory does
    // not: nobody saves a label on one and no rule puts one there, its labels are only what its
    // telemetry says. What a person wrote on it keeps it (`ou_db_pg::inventory_items`).
    let archived_by_jobs: Vec<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.columns
         WHERE table_schema = 'public' AND column_name = 'autoArchivedAt'
           AND table_name <> 'InventoryItem' ORDER BY 1",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        archived_by_jobs,
        kinds.each_ref().map(|(kind, _)| kind.table)
    );

    for (records, stays_when_saved) in kinds {
        let table = records.table;
        let one = format!(r#"SELECT "_id" FROM "{table}" LIMIT 1"#);
        let saved: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(one))
            .fetch_one(&pool)
            .await?;
        let label = json!({ "labels": [{ "_id": LABEL }] });
        let changed = records.decide_on(json!({ "_id": saved }), label).await?;
        assert_eq!(changed, 1, "{table}");
        if table == "DatabaseServer" {
            collectors_report(&pool, &[SENDS_THE_LABEL]).await?;
        }

        let days_pass = format!(
            r#"UPDATE "{table}" SET "createdAt" = "createdAt" - interval '8 days',
                   "lastSeenAt" = "lastSeenAt" - interval '8 days'"#
        );
        sqlx::query(sqlx::AssertSqlSafe(days_pass))
            .execute(&pool)
            .await?;
        if table == "CloudResource" {
            // Their collector went on, with another one: they are gone, and not only it (#18849).
            let bucket = json!({
                "name": "invoices", "resourceIdentifier": "invoices",
                "cloudResourceKind": "resource", "lastSeenAt": now,
            });
            testing::seed(&pool, PROJECT, table, bucket).await?;
        }
        database_cleanup::run(&deps(&pool), records.clean_up).await?;
        let archived = format!(
            r#"SELECT "isArchived" FROM "{table}" WHERE "name" <> 'invoices' ORDER BY "_id" = $1"#
        );
        let archived: Vec<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(archived))
            .bind(saved)
            .fetch_all(&pool)
            .await?;
        assert_eq!(archived, [true, !stays_when_saved], "{table}");
    }
    Ok(())
}
