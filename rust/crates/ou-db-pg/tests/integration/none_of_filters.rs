//! "None of these" (`filterGroups` and `linkedTo` with `NoneOf`) keeps the records whose field is
//! empty, over a real PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`; skipped
//! without it unless `OU_TEST_REQUIRE_SERVICES=1`): in the list, the count, an update and a
//! delete.

use ou_db_pg::testing::{any_record, store_record};
use ou_db_pg::{
    DeleteBy, InteractionProps, PgRow, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: Uuid = Uuid::from_u128(0x11111111_1111_4111_8111_111111111111);
const PICKED: Uuid = Uuid::from_u128(0x44444444_4444_4444_8444_444444444444);
const ANOTHER: Uuid = Uuid::from_u128(0x55555555_5555_4555_8555_555555555555);
/// The three records of each test.
const FIRST: Uuid = Uuid::from_u128(0xa1111111_1111_4111_8111_111111111111);
const SECOND: Uuid = Uuid::from_u128(0xa2222222_2222_4222_8222_222222222222);
const THIRD: Uuid = Uuid::from_u128(0xa3333333_3333_4333_8333_333333333333);

struct Records {
    table: &'static PgTableDescriptor,
    service: PgService,
    pool: PgPool,
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

impl Records {
    /// Three records of `kind`, each with the fields named for it and what the database asks for.
    async fn stored(pool: PgPool, kind: &str, fields: [Value; 3]) -> TestResult<Self> {
        let table = find_pg_table(kind).ok_or_else(|| format!("no {kind}"))?;
        for (id, fields) in [FIRST, SECOND, THIRD].into_iter().zip(fields) {
            let mut record = any_record(table, id, PROJECT, |column| !column.nullable);
            record.extend(row(fields));
            store_record(&pool, kind, &record).await?;
        }
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        Ok(Self {
            table,
            service,
            pool,
        })
    }

    /// The records `filter` finds, which the count agrees with.
    async fn found(&self, filter: &Value) -> TestResult<Vec<Uuid>> {
        let root = InteractionProps::root();
        let mut query = row(filter.clone());
        query.insert("projectId".to_string(), json!(PROJECT));
        let found = self
            .service
            .find_by(self.table, query.clone(), None, None, 0, 10, &root, false)
            .await?;
        let mut ids = found
            .rows
            .iter()
            .filter_map(|row| row["_id"].as_str())
            .map(Uuid::parse_str)
            .collect::<Result<Vec<_>, _>>()?;
        ids.sort();
        let counted = self
            .service
            .count_by(self.table, query, None, &root, false)
            .await?;
        assert_eq!(counted.count, ids.len() as u64, "{filter}");
        Ok(ids)
    }

    /// The records the database holds that meet `condition`.
    async fn held(&self, condition: &str) -> TestResult<Vec<Uuid>> {
        let sql = format!(
            r#"SELECT _id FROM "{}" WHERE {condition} ORDER BY _id"#,
            self.table.table_name
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?)
    }

    /// Changes, then deletes, what `filter` finds, and answers what each of the two reached.
    async fn changed_and_deleted(&self, filter: &Value) -> TestResult<[Vec<Uuid>; 2]> {
        let root = InteractionProps::root();
        let changes = row(json!({ "description": "changed" }));
        let update = UpdateBy::new(row(filter.clone()), changes, root.clone());
        self.service.update_by(self.table, update).await?;
        let changed = self.held(r#""description" = 'changed'"#).await?;
        let mut deleted = self.held("true").await?;
        let delete = DeleteBy::new(row(filter.clone()), root);
        self.service.delete_by(self.table, delete).await?;
        let left = self.held("true").await?;
        deleted.retain(|id| !left.contains(id));
        Ok([changed, deleted])
    }
}

/// The Dashboard's "Engine metrics is not ..." on the list of databases.
#[tokio::test]
async fn a_database_that_never_connected_is_not_connected() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seen = "2026-12-17T10:11:12.345Z";
    let databases = Records::stored(
        pool,
        "DatabaseServer",
        [
            json!({ "otelCollectorStatus": "connected", "collectorLastSeenAt": seen }),
            json!({ "otelCollectorStatus": "disconnected", "collectorLastSeenAt": seen }),
            json!({ "otelCollectorStatus": null, "collectorLastSeenAt": null }),
        ],
    )
    .await?;
    let connected = json!({ "otelCollectorStatus": "connected" });
    let disconnected = json!({
        "otelCollectorStatus": { "_type": "NotEqualOrNull", "value": "connected" },
        "collectorLastSeenAt": { "_type": "NotNull" },
    });
    let filter = |how: &str, groups: Value| json!({ "filterGroups": { "_type": "FilterGroups", "match": how, "groups": groups } });
    let neither = filter("NoneOf", json!([connected, disconnected]));
    let not_connected = filter("NoneOf", json!([connected]));
    assert_eq!(
        databases
            .found(&filter("AnyOf", json!([connected, disconnected])))
            .await?,
        [FIRST, SECOND]
    );
    assert_eq!(databases.found(&not_connected).await?, [SECOND, THIRD]);
    assert_eq!(databases.found(&neither).await?, [THIRD]);
    assert_eq!(
        databases.changed_and_deleted(&not_connected).await?,
        [[SECOND, THIRD], [SECOND, THIRD]]
    );
    Ok(())
}

#[tokio::test]
async fn an_alert_without_a_monitor_is_linked_to_none() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let alerts = Records::stored(
        pool,
        "Alert",
        [
            json!({ "monitorId": PICKED }),
            json!({ "monitorId": ANOTHER }),
            json!({ "monitorId": null }),
        ],
    )
    .await?;
    // The second is linked to the picked host as well.
    let host = find_pg_table("Host").ok_or("no Host")?;
    let host = any_record(host, PICKED, PROJECT, |column| !column.nullable);
    store_record(&alerts.pool, "Host", &host).await?;
    let hosts = alerts.table.relations().iter();
    let hosts = hosts
        .filter(|relation| relation.property_name == "hosts")
        .find_map(|relation| relation.join_table)
        .ok_or("no list of hosts")?;
    let link = row(json!({ "alertId": SECOND, "hostId": PICKED }));
    store_record(&alerts.pool, hosts, &link).await?;

    let linked = |how: &str, to: Value| json!({ "linkedTo": { "_type": "LinkedTo", "match": how, "relations": to } });
    let monitor = json!({ "monitorId": [PICKED] });
    let monitor_or_host = json!({ "monitorId": [PICKED], "hosts": [PICKED] });
    let not_of_the_monitor = linked("NoneOf", monitor.clone());
    assert_eq!(alerts.found(&linked("AnyOf", monitor)).await?, [FIRST]);
    assert_eq!(alerts.found(&not_of_the_monitor).await?, [SECOND, THIRD]);
    assert_eq!(
        alerts
            .found(&linked("AnyOf", monitor_or_host.clone()))
            .await?,
        [FIRST, SECOND]
    );
    assert_eq!(
        alerts.found(&linked("NoneOf", monitor_or_host)).await?,
        [THIRD]
    );
    assert_eq!(
        alerts.changed_and_deleted(&not_of_the_monitor).await?,
        [[SECOND, THIRD], [SECOND, THIRD]]
    );
    Ok(())
}
