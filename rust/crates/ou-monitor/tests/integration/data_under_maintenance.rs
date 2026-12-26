//! What a maintenance event on a database keeps quiet besides the alerts on its tables (#18809):
//! the monitor of a reconciliation of two tables, and that of a data product made of them.

use crate::complete_monitoring::{
    build_evaluator_and_store, seed_monitor, seed_project_fixture, single_criteria_steps,
    SeededProject,
};
use crate::wave3_monitor_turn2::RecordingLogWriter;
use chrono::{Duration, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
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

/// The databases whose maintenance keeps a monitor quiet, and whether it is over.
type Quiet = Option<(&'static [usize], bool)>;

/// What a maintenance event names.
#[derive(Debug, Clone, Copy)]
enum Named {
    Databases(&'static [usize]),
    ServerOfOrders,
}

struct Project {
    pool: PgPool,
    seeded: SeededProject,
    server: Uuid,
    databases: [Uuid; 3],
    /// A table in each database.
    tables: [Uuid; 3],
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
        let databases = [(); 3].map(|()| Uuid::new_v4());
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
            Named::ServerOfOrders => &[],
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
        Ok(())
    }

    /// Why the monitor of `metric` opened no incident for a value above zero, as its log says it.
    /// None when it opened one.
    async fn kept_quiet_for(
        &self,
        metric: &str,
        (attribute, id): (&str, Uuid),
        window: &str,
    ) -> TestResult<Option<String>> {
        let view = json!({ "queryConfigs": [{
            "metricAliasData": { "metricVariable": "bad" },
            "metricQueryData": { "filterData": {
                "metricName": metric, "attributes": { attribute: id }, "aggegationType": "Max",
            } },
        }] });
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
        let check = json!({
            "monitorId": monitor,
            "metricViewConfig": view,
            "metricResult": [{ "data": [{ "timestamp": before(4), "value": 1 }] }],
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
            .map(|(why, _)| why.to_string());
        let opened = usize::from(why.is_none());
        assert_eq!(judged.incidents_opened.len(), opened, "{logged}");
        Ok(why)
    }

    fn says(&self, quiet: Quiet) -> Option<String> {
        let (databases, is_over) = quiet?;
        let databases = databases.iter().map(|at| self.databases[*at].to_string());
        let mut databases: Vec<String> = databases.collect();
        databases.sort();
        Some(match (&databases[..], is_over) {
            ([one], false) => format!("the database {one} this monitor watches is"),
            ([one], true) => format!("what it found was measured while the database {one} was"),
            (_, false) => {
                let all = databases.join(", ");
                format!("the databases {all} this monitor watches are")
            }
            (_, true) => {
                let all = databases.join(", ");
                format!("what it found was measured while the databases {all} were")
            }
        })
    }
}

/// Two tables drift apart while either is worked on, and a comparison from that time stays in the
/// monitor's window after the event.
#[tokio::test]
async fn a_reconciliation_is_quiet_while_either_of_its_databases_is_under_maintenance() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let cases: [(&str, Named, Option<i64>, Quiet); 10] = [
        (
            "Drifted",
            Named::Databases(&[ORDERS]),
            None,
            Some((&[ORDERS], false)),
        ),
        (
            "Drifted",
            Named::ServerOfOrders,
            None,
            Some((&[ORDERS], false)),
        ),
        (
            "Drifted",
            Named::Databases(&[WAREHOUSE]),
            None,
            Some((&[WAREHOUSE], false)),
        ),
        (
            "Drifted",
            Named::Databases(&[ORDERS, WAREHOUSE, ARCHIVE]),
            None,
            Some((&[ORDERS, WAREHOUSE], false)),
        ),
        ("Drifted", Named::Databases(&[ARCHIVE]), None, None),
        // The event is over, and they still differ.
        ("Drifted", Named::Databases(&[ORDERS]), Some(10), None),
        // They agree again: what is left of the event opens nothing.
        (
            "In Step",
            Named::Databases(&[ORDERS]),
            Some(10),
            Some((&[ORDERS], true)),
        ),
        (
            "In Step",
            Named::ServerOfOrders,
            Some(10),
            Some((&[ORDERS], true)),
        ),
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
        let watched = ("oneuptime.data.reconciliation.id", id);
        let metric = "oneuptime.data.reconciliation.drifted";
        let said = project.kept_quiet_for(metric, watched, "Past 30 Minutes");
        let case = format!("{status}, {named:?}, {ended_before:?}");
        assert_eq!(said.await?, project.says(quiet), "{case}");
    }
    Ok(())
}

/// A data product is late for its late tables alone, so one that is late in a database that
/// nobody works on still tells people.
#[tokio::test]
async fn a_data_product_is_quiet_while_each_of_its_late_tables_is_under_maintenance() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let cases: [(&[usize], Named, Option<i64>, Quiet); 7] = [
        (
            &[ORDERS],
            Named::Databases(&[ORDERS]),
            None,
            Some((&[ORDERS], false)),
        ),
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
            Some((&[ORDERS, WAREHOUSE], false)),
        ),
        // The event is over, and the table is still late, or on time again.
        (&[ORDERS], Named::Databases(&[ORDERS]), Some(5), None),
        (
            &[],
            Named::Databases(&[ORDERS]),
            Some(5),
            Some((&[ORDERS], true)),
        ),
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
        let watched = ("oneuptime.data.product.id", id);
        let metric = "oneuptime.data.product.late_tables";
        let said = project.kept_quiet_for(metric, watched, "Past 10 Minutes");
        let case = format!("{late:?}, {named:?}, {ended_before:?}");
        assert_eq!(said.await?, project.says(quiet), "{case}");
    }
    Ok(())
}
