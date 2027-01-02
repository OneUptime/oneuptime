//! Which statements stay prepared on a pooled connection, over a real PostgreSQL
//! (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): the short ones,
//! which are asked again and again, and none made of a long filter, which is asked once and would
//! hold PostgreSQL's memory for as long as the connection lives.

use ou_db_pg::hooks::{DeleteBy, UpdateBy};
use ou_db_pg::testing::{any_record, store_record};
use ou_db_pg::{
    InteractionProps, PgRow, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use ou_testkit::{PreparedStatements, TransactionPooler};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::sync::Arc;
use tokio::task::JoinSet;
use uuid::Uuid;

type TestError = Box<dyn std::error::Error + Send + Sync>;
type TestResult<T = ()> = Result<T, TestError>;

const PROJECT: Uuid = Uuid::from_u128(0x51000000_0000_4000_8000_000000000001);
const LABEL: Uuid = Uuid::from_u128(0x52000000_0000_4000_8000_000000000001);

/// A monitor. The slugs, which are unique, are made of how the IDs start.
fn monitor(at: u128) -> Uuid {
    Uuid::from_u128(0x53000000_0000_4000_8000_000000000001 + (at << 104))
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no {name}"))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// Stores three monitors, each with the label.
async fn store_monitors(pool: &PgPool) -> TestResult {
    for (kind, id) in [("Project", PROJECT), ("Label", LABEL)] {
        let record = any_record(table(kind)?, id, PROJECT, |column| !column.nullable);
        store_record(pool, kind, &record).await?;
    }
    for at in 1..=3 {
        let id = monitor(at);
        let record = any_record(table("Monitor")?, id, PROJECT, |column| !column.nullable);
        store_record(pool, "Monitor", &record).await?;
        let on = row(json!({ "monitorId": id, "labelId": LABEL }));
        store_record(pool, "MonitorLabel", &on).await?;
    }
    Ok(())
}

/// What a request asks of the monitors.
struct Monitors {
    service: PgService,
    props: InteractionProps,
}

impl Monitors {
    /// As OneUptime itself asks.
    fn over(pool: &PgPool) -> Self {
        Self::read_by(pool, InteractionProps::root())
    }

    fn read_by(pool: &PgPool, props: InteractionProps) -> Self {
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        Self {
            service: PgService::new(executor, PgServiceConfig::default()),
            props,
        }
    }

    async fn page(&self, filter: &Value) -> TestResult<u64> {
        let (monitors, filter) = (table("Monitor")?, row(filter.clone()));
        let (select, props) = (row(json!({ "name": true })), &self.props);
        let found = self
            .service
            .find_by(monitors, filter, Some(&select), None, 0, 100, props, false)
            .await?;
        Ok(found.rows.len() as u64)
    }

    async fn count(&self, filter: &Value) -> TestResult<u64> {
        let (monitors, filter) = (table("Monitor")?, row(filter.clone()));
        let counted = self
            .service
            .count_by(monitors, filter, None, &self.props, false)
            .await?;
        Ok(counted.count)
    }

    async fn groups(&self, filter: &Value) -> TestResult<u64> {
        let (monitors, filter) = (table("Monitor")?, row(filter.clone()));
        let by = ["monitorType".to_string()];
        let counted = self
            .service
            .count_by_group(monitors, filter, &by, &self.props, false)
            .await?;
        Ok(counted.groups.iter().map(|group| group.count).sum())
    }

    async fn change(&self, filter: &Value, data: Value) -> Result<u64, TestError> {
        let change = UpdateBy::new(row(filter.clone()), row(data), self.props.clone());
        Ok(self.service.update_by(table("Monitor")?, change).await?)
    }

    async fn delete(&self, filter: &Value) -> TestResult<u64> {
        let delete = DeleteBy::new(row(filter.clone()), self.props.clone());
        Ok(self.service.delete_by(table("Monitor")?, delete).await?)
    }
}

/// A filter that is asked again and again, and finds every monitor.
fn short() -> Value {
    json!({ "projectId": PROJECT, "labels": { "_type": "Includes", "value": [LABEL] } })
}

/// Filters that are asked once, and find every monitor: one of many patterns, and one of many
/// related records, whose text is short for what PostgreSQL keeps of it.
fn long() -> [Value; 2] {
    let teams: Vec<String> = (0..10).map(|at| format!("Team {at}*")).collect();
    let none = json!({ "_type": "NotWildcard", "value": teams });
    let fields: PgRow = (0..20)
        .map(|at| (format!("Field {at}"), none.clone()))
        .collect();
    let labels = vec![[LABEL]; 20];
    [
        json!({ "projectId": PROJECT, "customFields": fields }),
        json!({
            "projectId": PROJECT,
            "labels": { "_type": "IncludesAnyOfGroups", "value": labels },
        }),
    ]
}

/// How many statements stay prepared on the one connection of `pool`, and how many bytes
/// PostgreSQL holds them in: also the last one without a name, which it does not list.
async fn kept(pool: &PgPool) -> TestResult<(i64, i64)> {
    let statements = sqlx::query_scalar("SELECT count(*) FROM pg_prepared_statements")
        .fetch_one(pool)
        .await?;
    let bytes = sqlx::query_scalar(
        "SELECT COALESCE(sum(total_bytes), 0)::bigint FROM pg_backend_memory_contexts
          WHERE name LIKE 'CachedPlan%'",
    )
    .fetch_one(pool)
    .await?;
    Ok((statements, bytes))
}

/// A connection that prepares nothing but what is asked over it.
async fn one_connection(url: &str) -> TestResult<PgPool> {
    Ok(PgPoolOptions::new().max_connections(1).connect(url).await?)
}

#[tokio::test]
async fn a_statement_asked_once_does_not_stay_on_its_connection() -> TestResult {
    let (db, several) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    store_monitors(&several).await?;
    let pool = one_connection(db.url()).await?;
    let monitors = Monitors::over(&pool);
    kept(&pool).await?;

    // The short ones stay, each once.
    let before = kept(&pool).await?;
    for _ in 0..2 {
        assert_eq!(monitors.page(&short()).await?, 3);
        assert_eq!(monitors.count(&short()).await?, 3);
        assert_eq!(monitors.groups(&short()).await?, 3);
    }
    let after = kept(&pool).await?;
    assert_eq!(after.0, before.0 + 3);
    assert!(after.1 > before.1, "{before:?} {after:?}");

    // And what goes with any change of a monitor.
    let described = json!({ "description": "Checked" });
    let labelled = json!({ "labels": [LABEL] });
    assert_eq!(monitors.change(&short(), described.clone()).await?, 3);
    assert_eq!(monitors.change(&short(), labelled.clone()).await?, 3);
    for filter in long() {
        let before = kept(&pool).await?;
        for _ in 0..2 {
            assert_eq!(monitors.page(&filter).await?, 3, "{filter}");
            assert_eq!(monitors.count(&filter).await?, 3, "{filter}");
            assert_eq!(monitors.groups(&filter).await?, 3, "{filter}");
            assert_eq!(monitors.change(&filter, described.clone()).await?, 3);
            assert_eq!(monitors.change(&filter, labelled.clone()).await?, 3);
        }
        let after = kept(&pool).await?;
        assert_eq!(after.0, before.0, "{filter}");
        assert!(after.1 < before.1 + 64 * 1024, "{before:?} {after:?}");
    }
    // And of a delete, once the connection has seen what goes with the first.
    let [_, filter] = long();
    assert_eq!(monitors.delete(&json!({ "_id": monitor(1) })).await?, 1);
    let before = kept(&pool).await?;
    assert_eq!(monitors.delete(&filter).await?, 2);
    let after = kept(&pool).await?;
    assert_eq!(after.0, before.0);
    assert!(after.1 < before.1 + 64 * 1024, "{before:?} {after:?}");
    Ok(())
}

/// A plan for any values takes a project for an average one, and a list for ten values that it
/// compares one after the other. So two more kinds are planned for their values each time: what
/// looks up the labels or the owners of each row before it compares it, and what compares each row
/// with a long list.
#[tokio::test]
async fn a_statement_that_depends_on_its_values_is_planned_for_them() -> TestResult {
    let (db, several) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    store_monitors(&several).await?;
    let pool = one_connection(db.url()).await?;
    let access = UserTenantAccessPermission {
        permissions: vec![
            UserPermission::allow("ReadProjectMonitor").with_labels([LABEL.to_string()])
        ],
        is_sso_sign_in_awaited: false,
    };
    let (somebody, project) = (Uuid::new_v4().to_string(), PROJECT.to_string());
    let mut limited = InteractionProps::for_user(somebody, Some(project.clone()));
    limited
        .user_tenant_access_permission
        .insert(project, access);
    let root = Monitors::over(&pool);
    let limited = Monitors::read_by(&pool, limited);
    kept(&pool).await?;

    let search = json!({ "description": { "_type": "Search", "value": "nowhere" } });
    let one_of = |count: usize| {
        let texts: Vec<String> = (0..count).map(|at| format!("Text {at}")).collect();
        json!({
            "projectId": PROJECT,
            "description": { "_type": "Includes", "value": texts },
        })
    };
    for (monitors, filter, found, stays) in [
        (&limited, json!({}), 3, true),
        (&limited, search, 0, false),
        (&root, one_of(10), 0, true),
        (&root, one_of(100), 0, false),
    ] {
        let (before, _) = kept(&pool).await?;
        for _ in 0..2 {
            assert_eq!(monitors.page(&filter).await?, found, "{filter}");
            assert_eq!(monitors.count(&filter).await?, found, "{filter}");
        }
        let (after, _) = kept(&pool).await?;
        assert_eq!(after - before, if stays { 2 } else { 0 }, "{filter}");
    }
    Ok(())
}

/// A statement keeps the number and the types of the values that it first ran with. So two filters
/// that read the same to PostgreSQL have to bring the same: those that ask nothing among them, as
/// a custom field or a list with none of its values picked.
#[tokio::test]
async fn filters_that_read_the_same_bring_the_same_values() -> TestResult {
    let (db, several) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    store_monitors(&several).await?;
    let nothing_picked = |list: &str| json!({ "_type": list, "value": [] });
    let asks_nothing = [
        json!({ "customFields": { "Team": [] } }),
        json!({ "customFields": { "Team": nothing_picked("Includes") } }),
        json!({ "customFields": { "Team": [], "Region": nothing_picked("IncludesNone") } }),
        json!({ "customFields": { "": "Payments" } }),
        json!({ "monitorType": nothing_picked("IncludesNone") }),
        json!({ "labels": nothing_picked("IncludesAll") }),
    ];
    // Whichever of them a connection sees first.
    for first in &asks_nothing {
        let pool = one_connection(db.url()).await?;
        let monitors = Monitors::over(&pool);
        for filter in std::iter::once(first).chain(&asks_nothing) {
            let after = || format!("{filter} after {first}");
            let page = monitors.page(filter).await;
            assert_eq!(page.map_err(|e| format!("{}: {e}", after()))?, 3);
            let count = monitors.count(filter).await;
            assert_eq!(count.map_err(|e| format!("{}: {e}", after()))?, 3);
        }
    }
    Ok(())
}

/// One that PostgreSQL gives up on is forgotten as well, and its connection goes on.
#[tokio::test]
async fn a_long_statement_that_fails_leaves_its_connection_as_it_was() -> TestResult {
    let (db, several) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    store_monitors(&several).await?;
    let pool = one_connection(db.url()).await?;
    let monitors = Monitors::over(&pool);
    let [_, filter] = long();
    let change = json!({ "description": "Checked" });
    assert_eq!(monitors.change(&filter, change.clone()).await?, 3);
    kept(&pool).await?;
    let before = kept(&pool).await?;

    let mut held = several.begin().await?;
    sqlx::query(r#"SELECT 1 FROM "Monitor" FOR UPDATE"#)
        .execute(&mut *held)
        .await?;
    sqlx::query("SET lock_timeout = '100ms'")
        .execute(&pool)
        .await?;
    assert!(monitors.change(&filter, change.clone()).await.is_err());
    held.rollback().await?;

    let in_a_transaction: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
          WHERE datname = current_database() AND state LIKE 'idle in transaction%'",
    )
    .fetch_one(&several)
    .await?;
    assert_eq!(in_a_transaction, 0);
    let after = kept(&pool).await?;
    assert_eq!(after.0, before.0 + 1, "the one that sets the timeout");
    assert!(after.1 < before.1 + 64 * 1024, "{before:?} {after:?}");
    assert_eq!(monitors.change(&filter, change).await?, 3);
    Ok(())
}

/// A pooler that lends its connections by transaction may send each trip of a statement to
/// another connection, where one without a name is somebody else's or none.
#[tokio::test]
async fn long_statements_run_behind_a_pooler() -> TestResult {
    let (db, several) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    store_monitors(&several).await?;
    let pooler = TransactionPooler::start(db.url(), PreparedStatements::Kept).await?;
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect(pooler.url())
        .await?;
    let monitors = Arc::new(Monitors::over(&pool));
    let mut asked = JoinSet::new();
    for at in 0..60 {
        let monitors = Arc::clone(&monitors);
        asked.spawn(async move {
            let [by_field, by_label] = long();
            match at % 4 {
                0 => monitors.page(&by_field).await,
                1 => monitors.count(&by_label).await,
                2 => monitors.groups(&by_field).await,
                _ => {
                    let change = json!({ "description": format!("Checked {at}") });
                    monitors.change(&by_label, change).await
                }
            }
        });
    }
    while let Some(answer) = asked.join_next().await {
        assert_eq!(answer??, 3);
    }
    Ok(())
}
