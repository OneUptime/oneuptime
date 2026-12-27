//! What a maintenance event on a database, a database server or a cloud resource keeps quiet: a
//! monitor of nothing else, and that of a reconciliation of two tables or of a data product made of
//! them (#18809).

use crate::complete_monitoring::{
    build_evaluator_and_store, seed_monitor, seed_project_fixture, single_criteria_steps,
    SeededProject,
};
use crate::wave3_monitor_turn2::RecordingLogWriter;
use chrono::{Duration, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

/// The databases of a project. The first is on a database server; the archive has no table that
/// anything compares.
const ORDERS: usize = 0;
const WAREHOUSE: usize = 1;
const ARCHIVE: usize = 2;

/// What a maintenance event names.
#[derive(Debug, Clone, Copy)]
enum Named {
    Databases(&'static [usize]),
    ServerOfOrders,
    Clouds(&'static [usize]),
}

/// What a metric query of a monitor is about.
#[derive(Debug, Clone, Copy)]
enum About {
    /// All of a metric.
    Everything,
    /// A service that no event names.
    Service,
    Database(usize),
    /// A check on the table in a database.
    CheckIn(usize),
    /// A check that was there.
    DeletedCheckIn(usize),
    /// The server of the first database, by its id.
    Server,
    ServerAtItsAddress,
    /// What the service does on that server.
    ServiceOnServer,
    Cloud(usize),
}

/// A metric query: what it is filtered by, and the cloud resource whose events it reads.
#[derive(Debug, Clone, Default)]
struct Query {
    filter: Map<String, Value>,
    cloud_resource: Option<Uuid>,
}

impl Query {
    fn filtered_by(filter: &[(&str, String)]) -> Self {
        let filter = filter
            .iter()
            .map(|(attribute, text)| (attribute.to_string(), Value::String(text.clone())));
        Self {
            filter: filter.collect(),
            cloud_resource: None,
        }
    }
}

struct Project {
    pool: PgPool,
    seeded: SeededProject,
    server: Uuid,
    /// In the order of their ids, as the log names them.
    databases: [Uuid; 3],
    /// A table in each database.
    tables: [Uuid; 3],
    clouds: [Uuid; 2],
}

impl Project {
    async fn new(pool: &PgPool) -> TestResult<Self> {
        let seeded = seed_project_fixture(pool).await?;
        let server = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DatabaseServer" ("_id", "version", "projectId", "name", "slug",
                   "databaseIdentifier", "dbSystem")
               VALUES ($1, 1, $2, 'orders', $3, 'orders.example.com:5432', 'postgresql')"#,
        )
        .bind(server)
        .bind(seeded.project_id)
        .bind(format!("orders-{server}"))
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "DatabaseServerEndpoint" ("_id", "version", "projectId",
                   "databaseServerId", "endpoint", "isPrimary", "source")
               VALUES ($1, 1, $2, $3, 'orders.example.com:5432', true, 'user')"#,
        )
        .bind(Uuid::new_v4())
        .bind(seeded.project_id)
        .bind(server)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES (gen_random_uuid(), 1, $1, 'checkout', 'checkout')"#,
        )
        .bind(seeded.project_id)
        .execute(pool)
        .await?;
        let clouds = [(); 2].map(|()| Uuid::new_v4());
        for cloud in clouds {
            sqlx::query(
                r#"INSERT INTO "CloudResource" ("_id", "version", "projectId", "name", "slug",
                       "resourceIdentifier", "cloudResourceKind")
                   VALUES ($1, 1, $2, 'queue', $3, $3, 'resource')"#,
            )
            .bind(cloud)
            .bind(seeded.project_id)
            .bind(cloud.to_string())
            .execute(pool)
            .await?;
        }
        let mut databases = [(); 3].map(|()| Uuid::new_v4());
        databases.sort_unstable();
        let tables = [(); 3].map(|()| Uuid::new_v4());
        for (at, (database, table)) in databases.iter().zip(&tables).enumerate() {
            sqlx::query(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey",
                       "kind", "databaseServerId")
                   VALUES ($1, 1, $2, $3, $3, 'PostgreSQL', $4)"#,
            )
            .bind(database)
            .bind(seeded.project_id)
            .bind(format!("database-{at}"))
            .bind((at == ORDERS).then_some(server))
            .execute(pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId",
                       "assetKey", "name")
                   VALUES ($1, 1, $2, $3, 'public.orders', 'orders')"#,
            )
            .bind(table)
            .bind(seeded.project_id)
            .bind(database)
            .execute(pool)
            .await?;
        }
        Ok(Self {
            pool: pool.clone(),
            seeded,
            server,
            databases,
            tables,
            clouds,
        })
    }

    async fn query(&self, about: About) -> TestResult<Query> {
        let server = ("oneuptime.database.server.id", self.server.to_string());
        let service = ("service.name", "checkout".to_string());
        Ok(match about {
            About::Everything => Query::default(),
            About::Service => Query::filtered_by(&[service]),
            About::Database(at) => {
                Query::filtered_by(&[("oneuptime.data.store.id", self.databases[at].to_string())])
            }
            About::CheckIn(at) | About::DeletedCheckIn(at) => {
                let is_deleted = matches!(about, About::DeletedCheckIn(_));
                let check: Uuid = sqlx::query_scalar(
                    r#"INSERT INTO "DataCheck" ("version", "projectId", "dataAssetId",
                           "dataStoreId", "name", "checkType", "deletedAt")
                       VALUES (1, $1, $2, $3, concat('Rows, deleted: ', $4::boolean), 'Row Count',
                           CASE WHEN $4 THEN now() END)
                       RETURNING "_id""#,
                )
                .bind(self.seeded.project_id)
                .bind(self.tables[at])
                .bind(self.databases[at])
                .bind(is_deleted)
                .fetch_one(&self.pool)
                .await?;
                Query::filtered_by(&[("oneuptime.data.check.id", check.to_string())])
            }
            About::Server => Query::filtered_by(&[server]),
            About::ServerAtItsAddress => Query::filtered_by(&[
                ("server.address", "orders.example.com".to_string()),
                ("server.port", "5432".to_string()),
            ]),
            About::ServiceOnServer => Query::filtered_by(&[server, service]),
            About::Cloud(at) => Query {
                cloud_resource: Some(self.clouds[at]),
                ..Query::default()
            },
        })
    }

    /// An event that is in progress, or was until so many minutes ago.
    async fn has_event(&self, named: Named, ended_before: Option<i64>) -> TestResult {
        let project = self.seeded.project_id;
        let [ongoing, over, event] = [(); 3].map(|()| Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name",
                   "slug", "color", "order", "isOngoingState", "isEndedState")
               VALUES ($1, 1, $3, 'Ongoing', 'ongoing', '#0000ff', 2, true, false),
                      ($2, 1, $3, 'Ended', 'ended', '#00ff00', 3, false, true)"#,
        )
        .bind(ongoing)
        .bind(over)
        .bind(project)
        .execute(&self.pool)
        .await?;
        let now = Utc::now();
        let began_at = now - Duration::hours(3);
        let ended_at = ended_before.map(|minutes| now - Duration::minutes(minutes));
        let databases = match named {
            Named::Databases(named) => named,
            Named::ServerOfOrders | Named::Clouds(_) => &[],
        };
        let databases: Vec<Uuid> = databases.iter().map(|at| self.databases[*at]).collect();
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title", "slug",
                   "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "dataStoreIds")
               VALUES ($1, 1, $2, 'Backfill', concat('backfill-', gen_random_uuid()), $3, $4, $5,
                   $6)"#,
        )
        .bind(event)
        .bind(project)
        .bind(if ended_at.is_some() { over } else { ongoing })
        .bind(began_at)
        .bind(ended_at.unwrap_or(now + Duration::hours(1)))
        .bind(json!(databases))
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceStateTimeline" ("version", "projectId",
                   "scheduledMaintenanceId", "scheduledMaintenanceStateId", "startsAt", "endsAt")
               VALUES (1, $1, $2, $3, $4, $5)"#,
        )
        .bind(project)
        .bind(event)
        .bind(ongoing)
        .bind(began_at)
        .bind(ended_at)
        .execute(&self.pool)
        .await?;
        if matches!(named, Named::ServerOfOrders) {
            sqlx::query(
                r#"INSERT INTO "ScheduledMaintenanceDatabaseServer"
                       ("scheduledMaintenanceId", "databaseServerId")
                   VALUES ($1, $2)"#,
            )
            .bind(event)
            .bind(self.server)
            .execute(&self.pool)
            .await?;
        }
        if let Named::Clouds(named) = named {
            for at in named {
                sqlx::query(
                    r#"INSERT INTO "ScheduledMaintenanceCloudResource"
                           ("scheduledMaintenanceId", "cloudResourceId")
                       VALUES ($1, $2)"#,
                )
                .bind(event)
                .bind(self.clouds[*at])
                .execute(&self.pool)
                .await?;
            }
        }
        Ok(())
    }

    /// Why the monitor of `metric` opened no incident for a value above zero in the first of its
    /// queries, as its log says it. None when it opened one.
    async fn kept_quiet_for(
        &self,
        metric: &str,
        queries: &[Query],
        window: &str,
    ) -> TestResult<Option<String>> {
        let configs = queries.iter().enumerate().map(|(at, query)| {
            let alias = if at == 0 { "bad" } else { "other" };
            json!({
                "metricAliasData": { "metricVariable": alias },
                "metricQueryData": { "filterData": {
                    "metricName": metric, "attributes": query.filter, "aggegationType": "Max",
                } },
                "eventScope": query.cloud_resource.map(|id| json!({ "cloudResourceId": id })),
            })
        });
        let view = json!({ "queryConfigs": configs.collect::<Vec<Value>>() });
        let settings = json!({ "rollingTime": window, "metricViewConfig": view });
        let settings = Some(("metricMonitor", settings));
        let conditions = json!([{
            "checkOn": "Metric Value", "filterType": "Greater Than", "value": 0,
            "metricMonitorOptions": { "metricAlias": "bad", "metricAggregationType": "Any Value" },
        }]);
        let steps = single_criteria_steps("step", "bad", &self.seeded, conditions, settings);

        let log = RecordingLogWriter::default();
        let lock = Arc::new(LocalCacheBackend::new(100));
        let (evaluator, store) = build_evaluator_and_store(&self.pool, lock)?;
        let evaluator = evaluator.with_monitor_log_writer(Arc::new(log.clone()));
        let kind = monitor_type::METRICS;
        let monitor = seed_monitor(&self.pool, &store, &self.seeded, kind, steps, None, false);
        let monitor = monitor.await?;

        let now = Utc::now();
        let before = |minutes| {
            let at = now - Duration::minutes(minutes);
            at.to_rfc3339_opts(SecondsFormat::Millis, true)
        };
        let result =
            |at| json!({ "data": [{ "timestamp": before(4), "value": i32::from(at == 0) }] });
        let results: Vec<Value> = (0..queries.len()).map(result).collect();
        let check = json!({
            "monitorId": monitor,
            "metricViewConfig": view,
            "metricResult": results,
            "startAndEndDate": { "startValue": before(10), "endValue": before(0) },
        });
        let judged = evaluator.evaluate_telemetry_response(monitor, Some("step"), &check, now);
        let judged = judged.await?;
        // Its status changes, as that of every monitor of something under maintenance.
        assert!(judged.status_changed_to.is_some());

        let logged = log.rows.lock().pop().ok_or("an entry in the log")?;
        let logged: Value = serde_json::from_str(logged["logBody"].as_str().ok_or("its text")?)?;
        let logged = logged["evaluationSummary"].to_string();
        let why = logged
            .split_once("Skipped creating incidents because ")
            .and_then(|(_, why)| why.split_once(" under an active scheduled maintenance window."))
            .map(|(why, _)| self.with_names(why));
        let opened = usize::from(why.is_none());
        assert_eq!(judged.incidents_opened.len(), opened, "{logged}");
        Ok(why)
    }

    /// The text with a name in the place of each id.
    fn with_names(&self, text: &str) -> String {
        let [orders, warehouse, archive] = self.databases;
        let [queue, bucket] = self.clouds;
        let names = [
            (orders, "orders"),
            (warehouse, "warehouse"),
            (archive, "archive"),
            (self.server, "server"),
            (queue, "queue"),
            (bucket, "bucket"),
        ];
        names.iter().fold(text.to_string(), |text, (id, name)| {
            text.replace(&id.to_string(), name)
        })
    }
}

/// The texts of a log that says which databases keep the monitor quiet, or did.
const ORDERS_IS: Option<&str> = Some("the database orders this monitor watches is");
const BOTH_ARE: Option<&str> = Some("the databases orders, warehouse this monitor watches are");
const ORDERS_WAS: Option<&str> = Some("what it found was measured while the database orders was");

/// A monitor is judged as a whole, so it is quiet only while all that it watches is under
/// maintenance: what is wrong may be the other thing.
#[tokio::test]
async fn a_monitor_is_quiet_while_each_of_its_queries_is_about_something_under_maintenance(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    const METRIC: &str = "postgresql.backends";
    let on_orders: &[Named] = &[Named::Databases(&[ORDERS])];
    let on_server: &[Named] = &[Named::ServerOfOrders];
    let server_is = Some("the database server this monitor watches is");
    let cases: [(&[About], &[Named], Option<&str>); 24] = [
        (&[About::Database(ORDERS)], on_orders, ORDERS_IS),
        (&[About::Database(ORDERS)], on_server, ORDERS_IS),
        (&[About::CheckIn(ORDERS)], on_orders, ORDERS_IS),
        (
            &[About::Database(ORDERS), About::CheckIn(ORDERS)],
            on_orders,
            ORDERS_IS,
        ),
        (
            &[About::Database(WAREHOUSE), About::Database(ORDERS)],
            &[Named::Databases(&[ORDERS, WAREHOUSE, ARCHIVE])],
            BOTH_ARE,
        ),
        // Nobody works on the other, or can say so.
        (
            &[About::Database(ORDERS), About::Database(WAREHOUSE)],
            on_orders,
            None,
        ),
        (
            &[About::CheckIn(ORDERS), About::CheckIn(WAREHOUSE)],
            on_orders,
            None,
        ),
        (
            &[About::Database(ORDERS), About::CheckIn(WAREHOUSE)],
            on_orders,
            None,
        ),
        (
            &[About::CheckIn(ORDERS), About::DeletedCheckIn(ORDERS)],
            on_orders,
            None,
        ),
        (&[About::Database(ORDERS), About::Service], on_orders, None),
        (
            &[About::Database(ORDERS), About::Everything],
            on_orders,
            None,
        ),
        (
            &[About::Everything, About::Database(ORDERS)],
            on_orders,
            None,
        ),
        (&[About::Database(ARCHIVE)], on_orders, None),
        // A database server.
        (&[About::Server], on_server, server_is),
        (&[About::ServerAtItsAddress], on_server, server_is),
        (
            &[About::Server, About::Database(ORDERS)],
            on_server,
            Some("the databases server, orders this monitor watches are"),
        ),
        (&[About::Server], on_orders, None),
        (&[About::Server, About::Everything], on_server, None),
        (
            &[About::Server, About::Database(WAREHOUSE)],
            on_server,
            None,
        ),
        (&[About::ServiceOnServer], on_server, None),
        // A resource of a cloud.
        (
            &[About::Cloud(0), About::Cloud(1)],
            &[Named::Clouds(&[0, 1])],
            Some("the cloud resources queue, bucket this monitor watches are"),
        ),
        (
            &[About::Cloud(0), About::Server],
            &[Named::Clouds(&[0]), Named::ServerOfOrders],
            Some("the cloud resource queue and the database server this monitor watches are"),
        ),
        (
            &[About::Cloud(0), About::Cloud(1)],
            &[Named::Clouds(&[0])],
            None,
        ),
        (
            &[About::Cloud(0), About::Everything],
            &[Named::Clouds(&[0])],
            None,
        ),
    ];
    for (abouts, events, quiet) in cases {
        let project = Project::new(&pool).await?;
        for named in events {
            project.has_event(*named, None).await?;
        }
        let mut queries = Vec::new();
        for about in abouts {
            queries.push(project.query(*about).await?);
        }
        let said = project.kept_quiet_for(METRIC, &queries, "Past 10 Minutes");
        assert_eq!(said.await?.as_deref(), quiet, "{abouts:?}, {events:?}");
    }

    // The event is over.
    let project = Project::new(&pool).await?;
    let queries = [project.query(About::Database(ORDERS)).await?];
    let event = Named::Databases(&[ORDERS]);
    project.has_event(event, Some(5)).await?;
    let said = project.kept_quiet_for(METRIC, &queries, "Past 10 Minutes");
    assert_eq!(said.await?, None);

    // While it cannot be read what a monitor watches, nothing is opened, which might be in the
    // middle of the maintenance. The next check asks again.
    for (table, about, named, quiet) in [
        ("DataCheck", About::CheckIn(ORDERS), event, ORDERS_IS),
        (
            "DatabaseServerEndpoint",
            About::ServerAtItsAddress,
            Named::ServerOfOrders,
            server_is,
        ),
    ] {
        let project = Project::new(&pool).await?;
        project.has_event(named, None).await?;
        let queries = [project.query(about).await?];
        let rename = |from: &str, to: &str| {
            let rename = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
            sqlx::query(sqlx::AssertSqlSafe(rename)).execute(&pool)
        };
        rename(table, "Away").await?;
        let unread = project.kept_quiet_for(METRIC, &queries, "Past 10 Minutes");
        let why = unread.await.err().ok_or("nothing went wrong")?.to_string();
        assert!(why.contains(table), "{why}");
        let opened: i64 =
            sqlx::query_scalar(r#"SELECT count(*) FROM "Incident" WHERE "projectId" = $1"#)
                .bind(project.seeded.project_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(opened, 0, "{table}");
        rename("Away", table).await?;
        let said = project.kept_quiet_for(METRIC, &queries, "Past 10 Minutes");
        assert_eq!(said.await?.as_deref(), quiet, "{table}");
    }
    Ok(())
}

/// Two tables drift apart while either is worked on, and a comparison from that time stays in the
/// monitor's window after the event.
#[tokio::test]
async fn a_reconciliation_is_quiet_while_either_of_its_databases_is_under_maintenance() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let cases: [(&str, Named, Option<i64>, Option<&str>); 10] = [
        ("Drifted", Named::Databases(&[ORDERS]), None, ORDERS_IS),
        ("Drifted", Named::ServerOfOrders, None, ORDERS_IS),
        (
            "Drifted",
            Named::Databases(&[WAREHOUSE]),
            None,
            Some("the database warehouse this monitor watches is"),
        ),
        (
            "Drifted",
            Named::Databases(&[ORDERS, WAREHOUSE, ARCHIVE]),
            None,
            BOTH_ARE,
        ),
        ("Drifted", Named::Databases(&[ARCHIVE]), None, None),
        // The event is over, and they still differ.
        ("Drifted", Named::Databases(&[ORDERS]), Some(10), None),
        // They agree again: what is left of the event opens nothing.
        ("In Step", Named::Databases(&[ORDERS]), Some(10), ORDERS_WAS),
        ("In Step", Named::ServerOfOrders, Some(10), ORDERS_WAS),
        // Nothing of the window was measured during the event, or the event was on another.
        ("In Step", Named::Databases(&[ORDERS]), Some(40), None),
        ("In Step", Named::Databases(&[ARCHIVE]), Some(10), None),
    ];
    for (status, named, ended_before, quiet) in cases {
        let project = Project::new(&pool).await?;
        project.has_event(named, ended_before).await?;
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DataReconciliation" ("_id", "version", "projectId", "name",
                   "toleranceType", "tolerance", "sourceMeasure", "targetMeasure",
                   "sourceDataAssetId", "targetDataAssetId", "status")
               VALUES ($1, 1, $2, 'Orders', 'Absolute', 0, 'Row Count', 'Row Count', $3, $4, $5)"#,
        )
        .bind(id)
        .bind(project.seeded.project_id)
        .bind(project.tables[ORDERS])
        .bind(project.tables[WAREHOUSE])
        .bind(status)
        .execute(&pool)
        .await?;
        let watched = ("oneuptime.data.reconciliation.id", id.to_string());
        let metric = "oneuptime.data.reconciliation.drifted";
        let watched = [Query::filtered_by(&[watched])];
        let said = project.kept_quiet_for(metric, &watched, "Past 30 Minutes");
        let case = format!("{status}, {named:?}, {ended_before:?}");
        assert_eq!(said.await?.as_deref(), quiet, "{case}");
    }
    Ok(())
}

/// The tables a product is late for, what a planned maintenance names, how many minutes ago it
/// ended if it is over, and what keeps the product's monitor quiet.
type LateProduct = (&'static [usize], Named, Option<i64>, Option<&'static str>);

/// A data product is late for its late tables alone, so one that is late in a database that
/// nobody works on still tells people.
#[tokio::test]
async fn a_data_product_is_quiet_while_each_of_its_late_tables_is_under_maintenance() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let cases: [LateProduct; 7] = [
        (&[ORDERS], Named::Databases(&[ORDERS]), None, ORDERS_IS),
        (
            &[ORDERS, WAREHOUSE],
            Named::Databases(&[ORDERS]),
            None,
            None,
        ),
        (&[ORDERS, WAREHOUSE], Named::ServerOfOrders, None, None),
        (
            &[ORDERS, WAREHOUSE],
            Named::Databases(&[WAREHOUSE, ORDERS]),
            None,
            BOTH_ARE,
        ),
        // The event is over, and the table is still late, or on time again.
        (&[ORDERS], Named::Databases(&[ORDERS]), Some(5), None),
        (&[], Named::Databases(&[ORDERS]), Some(5), ORDERS_WAS),
        (&[], Named::Databases(&[ORDERS]), Some(20), None),
    ];
    for (late, named, ended_before, quiet) in cases {
        let project = Project::new(&pool).await?;
        project.has_event(named, ended_before).await?;
        let id = Uuid::new_v4();
        let late_tables: Vec<Uuid> = late.iter().map(|at| project.tables[*at]).collect();
        sqlx::query(
            r#"INSERT INTO "DataProduct" ("_id", "version", "projectId", "name", "status",
                   "lateDataAssetIds")
               VALUES ($1, 1, $2, 'Orders', $3, $4)"#,
        )
        .bind(id)
        .bind(project.seeded.project_id)
        .bind(if late.is_empty() { "On Time" } else { "Late" })
        .bind(json!(late_tables))
        .execute(&pool)
        .await?;
        for table in [ORDERS, WAREHOUSE] {
            sqlx::query(
                r#"INSERT INTO "DataProductDataAsset" ("dataProductId", "dataAssetId")
                   VALUES ($1, $2)"#,
            )
            .bind(id)
            .bind(project.tables[table])
            .execute(&pool)
            .await?;
        }
        let watched = ("oneuptime.data.product.id", id.to_string());
        let metric = "oneuptime.data.product.late_tables";
        let watched = [Query::filtered_by(&[watched])];
        let said = project.kept_quiet_for(metric, &watched, "Past 10 Minutes");
        let case = format!("{late:?}, {named:?}, {ended_before:?}");
        assert_eq!(said.await?.as_deref(), quiet, "{case}");
    }
    Ok(())
}
