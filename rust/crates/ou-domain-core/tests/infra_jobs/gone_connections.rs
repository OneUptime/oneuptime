//! What becomes of what a connection brought once it is turned off or deleted, on PostgreSQL and
//! ClickHouse, with the hooks the server has: a device manager's devices, their hosts in
//! Inventory and the monitors that read it (Node's `DeviceManagementConnectionService` and
//! `DeviceManagementConnectionAlerts`), and what a network controller said of the project's
//! network devices (`NetworkDeviceService.forgetControllerReadings`).

use crate::support::{keyless, run_waiting, signed_in, AnyError, TestResult};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::testing::{Outage, UnreadableRows};
use ou_db_pg::{
    find_table, DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_domain_core::device_management::{queue_what_was_left_open, CLOSE_WHAT_IS_LEFT_JOB};
use ou_domain_core::hooks::{register_model_hooks_with_deps, CoreHookDeps};
use ou_domain_core::monitor_lifecycle::MonitorLifecycleHooks;
use ou_domain_incidents::hooks::IncidentsHookDeps;
use ou_model_hooks::ModelHookDeps;
use ou_testkit::{or_skip, TestClickHouseDatabase, TestPgDatabase};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;
use uuid::Uuid;

pub(super) const READ_AGE: &str = "oneuptime.managed_device.connection.read.age";
const BATTERY: &str = "oneuptime.managed_device.battery.level";

/// The records' service with the hooks the server has for them, in its order.
fn service(pool: &PgPool) -> Result<PgService, AnyError> {
    let mut hooks = PgHookRegistry::new();
    let postgres = ModelHookDeps::new().with_postgres(pool.clone());
    ou_model_hooks::register_model_hooks(&mut hooks, &postgres)?;
    let incidents = IncidentsHookDeps::new(false).with_postgres(pool.clone());
    ou_domain_incidents::hooks::register_model_hooks(&mut hooks, &incidents)?;
    register_model_hooks_with_deps(&mut hooks, CoreHookDeps::default())?;
    hooks.register_additional("Monitor", Arc::new(MonitorLifecycleHooks::default()))?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// Has the server keep its telemetry in `store`, as its environment says where that is.
fn keep_telemetry_in(store: &TestClickHouseDatabase) -> TestResult {
    let server = store.server();
    let url = reqwest::Url::parse(&server.base_url)?;
    let port = url.port_or_known_default().ok_or("a port")?.to_string();
    for (name, value) in [
        ("CLICKHOUSE_HOST", url.host_str().ok_or("a host")?),
        ("CLICKHOUSE_PORT", port.as_str()),
        ("CLICKHOUSE_USER", server.username.as_str()),
        ("CLICKHOUSE_PASSWORD", server.password.as_str()),
        ("CLICKHOUSE_DATABASE", store.database()),
    ] {
        std::env::set_var(name, value);
    }
    Ok(())
}

/// A monitor of Retail's, and what it has open.
#[derive(Clone, Copy)]
pub(super) struct Watching {
    pub(super) monitor: Uuid,
    /// An alert and an incident it resolves itself once what it reads is well again.
    pub(super) alert: Uuid,
    pub(super) incident: Uuid,
    /// An alert that waits for a person.
    pub(super) kept_alert: Uuid,
}

/// Retail's project, with Olive, who owns it, two device managers and what they brought:
/// "Stores", which last read its devices two hours ago, and "Kiosks".
pub(super) struct Retail {
    pub(super) pool: PgPool,
    pub(super) service: PgService,
    pub(super) project: Uuid,
    pub(super) olive: Uuid,
    stores: Uuid,
    pub(super) kiosks: Uuid,
    /// A device of Stores' whose host in Inventory was made for it.
    till: Uuid,
    till_host: Uuid,
    /// One whose host telemetry reports too.
    laptop: Uuid,
    laptop_host: Uuid,
    /// Tells that Stores is not read.
    stopped: Watching,
    /// Tells of the batteries of Stores' devices.
    batteries: Watching,
    /// Tells that Stores is not read, and is off already.
    paused: Watching,
    /// Tells that Stores or Kiosks is not read.
    either: Watching,
    /// Tells that Kiosks is not read.
    others: Watching,
}

/// The one id `sql` returns.
async fn id(conn: &mut PgConnection, sql: &'static str, binds: &[Uuid]) -> Result<Uuid, AnyError> {
    let mut query = sqlx::query_scalar(sql);
    for bind in binds {
        query = query.bind(*bind);
    }
    Ok(query.fetch_one(conn).await?)
}

impl Retail {
    pub(super) async fn on(db: &TestPgDatabase, pool: PgPool) -> Result<Self, AnyError> {
        let service = service(&pool)?;
        let mut conn = keyless(db).await?;
        let conn = &mut conn;
        let project = id(
            conn,
            r#"INSERT INTO "Project" ("name", "slug", "version")
               VALUES ('Retail', 'retail-' || gen_random_uuid(), 1) RETURNING "_id""#,
            &[],
        )
        .await?;
        let olive = id(
            conn,
            r#"INSERT INTO "User" ("name", "email", "slug", "version")
               VALUES ('Olive', 'olive@example.com', 'olive', 1) RETURNING "_id""#,
            &[],
        )
        .await?;
        id(
            conn,
            r#"INSERT INTO "TeamMember" ("projectId", "userId", "hasAcceptedInvitation", "version")
               VALUES ($1, $2, true, 1) RETURNING "_id""#,
            &[project, olive],
        )
        .await?;
        for table in ["Alert", "Incident"] {
            let slug = if table == "Alert" { "" } else { r#""slug", "# };
            let named = |name: &str| match table {
                "Alert" => format!("'{name}'"),
                _ => format!("'{name}', '{name}'"),
            };
            let sql = format!(
                r#"WITH "states" AS (
                     INSERT INTO "{table}State" ("projectId", "name", {slug}"color", "order",
                       "isCreatedState", "isResolvedState", "version")
                     VALUES ($1, {}, '#000000', 1, true, false, 1),
                            ($1, {}, '#000000', 2, false, true, 1))
                   INSERT INTO "{table}Severity" ("projectId", "name", "slug", "color", "order",
                     "version")
                   VALUES ($1, 'Major', 'major', '#000000', 1, 1)"#,
                named("Open"),
                named("Resolved"),
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(project)
                .execute(&mut *conn)
                .await?;
        }
        id(
            conn,
            r#"INSERT INTO "MonitorStatus" ("projectId", "name", "slug", "color", "priority",
                 "isOperationalState", "version")
               VALUES ($1, 'Operational', 'operational', '#000000', 1, true, 1)
               RETURNING "_id""#,
            &[project],
        )
        .await?;
        let stores = id(
            conn,
            r#"INSERT INTO "DeviceManagementConnection" ("projectId", "name", "provider", "config",
                 "secrets", "isEnabled", "createdAt", "lastSuccessfulPullAt", "version")
               VALUES ($1, 'Stores', 'esper', '{"tenant":"acme","readIntervalInMinutes":30}', '',
                 true, now() - interval '3 days', '2026-12-01T08:00:00Z', 1) RETURNING "_id""#,
            &[project],
        )
        .await?;
        let kiosks = id(
            conn,
            r#"INSERT INTO "DeviceManagementConnection" ("projectId", "name", "provider", "config",
                 "secrets", "isEnabled", "version")
               VALUES ($1, 'Kiosks', 'soti', '{"tenant":"acme"}', '', true, 1) RETURNING "_id""#,
            &[project],
        )
        .await?;
        let (till, till_host) = device(
            conn,
            (project, stores),
            "created",
            json!({ "os.name": "Android", "esper.device.id": "till-1" }),
        )
        .await?;
        let (laptop, laptop_host) = device(
            conn,
            (project, stores),
            "name",
            json!({ "host.arch": "arm64", "esper.device.id": "laptop-1" }),
        )
        .await?;
        let stopped = monitor(conn, project, READ_AGE, &[stores]).await?;
        let batteries = monitor(conn, project, BATTERY, &[stores]).await?;
        let paused = monitor(conn, project, READ_AGE, &[stores]).await?;
        let either = monitor(conn, project, READ_AGE, &[stores, kiosks]).await?;
        let others = monitor(conn, project, READ_AGE, &[kiosks]).await?;
        id(
            conn,
            r#"UPDATE "Monitor" SET "disableActiveMonitoring" = true WHERE "_id" = $1
               RETURNING "_id""#,
            &[paused.monitor],
        )
        .await?;
        Ok(Self {
            pool,
            service,
            project,
            olive,
            stores,
            kiosks,
            till,
            till_host,
            laptop,
            laptop_host,
            stopped,
            batteries,
            paused,
            either,
            others,
        })
    }

    pub(super) fn olive(&self) -> InteractionProps {
        signed_in(self.olive, self.project, "ProjectOwner")
    }

    /// `who` turns Stores off.
    async fn turn_off(&self, who: InteractionProps) -> Result<u64, DbError> {
        let off = Map::from_iter([("isEnabled".to_string(), json!(false))]);
        let connections = connections("DeviceManagementConnection")?;
        self.service
            .update_by(connections, UpdateBy::by_id(self.stores, off, who))
            .await
    }

    /// `who` deletes Stores.
    async fn delete(&self, who: InteractionProps) -> Result<u64, DbError> {
        let connections = connections("DeviceManagementConnection")?;
        self.service
            .delete_by(connections, DeleteBy::by_id(self.stores, who))
            .await
    }

    /// `who` turns Stores on again.
    async fn turn_on(&self, who: InteractionProps) -> Result<u64, DbError> {
        let on = Map::from_iter([("isEnabled".to_string(), json!(true))]);
        let connections = connections("DeviceManagementConnection")?;
        self.service
            .update_by(connections, UpdateBy::by_id(self.stores, on, who))
            .await
    }

    /// Runs the jobs named `name` that the changes so far left, as the worker does, and answers
    /// how many there were.
    pub(super) async fn run_waiting(&self, name: &str) -> Result<usize, AnyError> {
        let deps = ExecutorDeps::new(
            self.pool.clone(),
            Arc::new(service(&self.pool)?),
            Arc::new(LocalCacheBackend::new(64)),
        );
        Ok(run_waiting(&deps, name).await?.len())
    }

    /// Olive resolves what a monitor has open.
    pub(super) async fn olive_handles(&self, of: Watching) -> TestResult {
        for (table, record) in [("Alert", of.alert), ("Incident", of.incident)] {
            let states = format!(r#"SELECT "_id" FROM "{table}State" WHERE "isResolvedState""#);
            let state: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(states))
                .fetch_one(&self.pool)
                .await?;
            let its_id = table.to_lowercase();
            let line = Map::from_iter([
                ("projectId".to_string(), json!(self.project)),
                (format!("{its_id}Id"), json!(record)),
                (format!("{its_id}StateId"), json!(state)),
            ]);
            let timeline = connections(&format!("{table}StateTimeline"))?;
            self.service
                .create(timeline, line, &self.olive(), Vec::new())
                .await?;
        }
        Ok(())
    }

    /// Why each record a monitor has open is resolved, once for each time it was.
    pub(super) async fn resolved(
        &self,
        table: &str,
        record: Uuid,
    ) -> Result<Vec<String>, AnyError> {
        let its_id = table.to_lowercase();
        let sql = format!(
            r#"SELECT COALESCE(t."rootCause", '') FROM "{table}" r
               JOIN "{table}State" s ON s."_id" = r."current{table}StateId" AND s."isResolvedState"
               JOIN "{table}StateTimeline" t
                 ON t."{its_id}Id" = r."_id" AND t."{its_id}StateId" = s."_id"
               WHERE r."_id" = $1"#
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(record)
            .fetch_all(&self.pool)
            .await?)
    }

    /// What a monitor would resolve itself is resolved, once, for what Olive did, which is `why`;
    /// what waits for a person still does.
    async fn assert_resolved(&self, of: Watching, why: &str) -> TestResult {
        let olive = format!(
            "[Olive](http://localhost/dashboard/{}/users/{}) ",
            self.project, self.olive
        );
        self.assert_resolved_as(of, &format!("{olive}{why}")).await
    }

    /// The same, for a reason that begins with `why`.
    async fn assert_resolved_as(&self, of: Watching, why: &str) -> TestResult {
        for (table, record) in [("Alert", of.alert), ("Incident", of.incident)] {
            let causes = self.resolved(table, record).await?;
            let [cause] = causes.as_slice() else {
                return Err(format!("{table}: resolved {} times", causes.len()).into());
            };
            assert!(cause.starts_with(why), "{table}: {cause}");
        }
        assert!(self.resolved("Alert", of.kept_alert).await?.is_empty());
        Ok(())
    }

    /// Everything the monitor has open is as it was.
    pub(super) async fn assert_open(&self, of: Watching) -> TestResult {
        for (table, record) in [
            ("Alert", of.alert),
            ("Incident", of.incident),
            ("Alert", of.kept_alert),
        ] {
            assert_eq!(self.resolved(table, record).await?, [""; 0], "{table}");
        }
        Ok(())
    }

    /// What Olive resolved was resolved by nobody else.
    pub(super) async fn assert_left_to_olive(&self, of: Watching) -> TestResult {
        for (table, record) in [("Alert", of.alert), ("Incident", of.incident)] {
            let causes = self.resolved(table, record).await?;
            assert_eq!(causes.len(), 1, "{causes:?}");
            assert!(!causes[0].contains("this was resolved"), "{causes:?}");
            assert!(!causes[0].contains("so it was resolved now"), "{causes:?}");
        }
        Ok(())
    }

    /// Whether a monitor is off, and what its feed says of that.
    async fn is_off(&self, of: Watching) -> Result<(bool, Vec<String>), AnyError> {
        let is_off = sqlx::query_scalar(
            r#"SELECT COALESCE("disableActiveMonitoring", false) FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(of.monitor)
        .fetch_one(&self.pool)
        .await?;
        let said = sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "MonitorFeed"
               WHERE "monitorId" = $1 AND "feedInfoInMarkdown" LIKE '%nothing is read%'"#,
        )
        .bind(of.monitor)
        .fetch_all(&self.pool)
        .await?;
        Ok((is_off, said))
    }

    /// Nothing the connection brought has changed: its devices, their hosts, and every monitor.
    async fn assert_as_it_was(&self) -> TestResult {
        let devices: i64 = sqlx::query_scalar(
            r#"SELECT count(*) FROM "ManagedDevice" d
               JOIN "InventoryItem" i ON i."_id" = d."inventoryItemId"
                 AND i."resourceId" = d."_id" AND i."source" = 'inventory'
               WHERE d."_id" = ANY($1) AND i."_id" = ANY($2)"#,
        )
        .bind(vec![self.till, self.laptop])
        .bind(vec![self.till_host, self.laptop_host])
        .fetch_one(&self.pool)
        .await?;
        assert_eq!(devices, 2);
        for watching in [self.stopped, self.batteries, self.either, self.others] {
            assert_eq!(self.is_off(watching).await?, (false, Vec::new()));
        }
        Ok(())
    }

    /// The readings of how long since each connection was read, by its id.
    async fn readings(&self, clickhouse: &ClickHouseClient) -> Result<Vec<Value>, AnyError> {
        Ok(clickhouse
            .query_json_rows(&format!(
                "SELECT toFloat64(value) AS minutes, attributes FROM {}.MetricItemV3 \
                 WHERE projectId = '{}' AND name = '{READ_AGE}'",
                clickhouse.database(),
                self.project
            ))
            .await?)
    }
}

pub(super) fn connections(
    table: &str,
) -> Result<&'static ou_schema_ir::PgTableDescriptor, DbError> {
    find_table(table).ok_or_else(|| DbError::Database(format!("there is no {table}")))
}

/// A device of a connection, its host in Inventory holding `attributes`, and how the host was
/// found.
async fn device(
    conn: &mut PgConnection,
    (project, connection): (Uuid, Uuid),
    found_by: &str,
    attributes: Value,
) -> Result<(Uuid, Uuid), AnyError> {
    let (device, host) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "InventoryItem" ("_id", "projectId", "entityType", "entityKey", "source",
             "resourceType", "resourceId", "displayName", "descriptiveAttributes", "version")
           VALUES ($1, $2, 'host', $3, 'inventory', 'ManagedDevice', $4, 'A host', $5, 1)"#,
    )
    .bind(host)
    .bind(project)
    .bind(host.simple().to_string())
    .bind(device)
    .bind(&attributes)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ManagedDevice" ("_id", "projectId", "connectionId", "providerDeviceId",
             "inventoryItemId", "inventoryMatch", "inventoryAttributes", "version")
           VALUES ($1, $2, $3, $4, $5, $6, $7, 1)"#,
    )
    .bind(device)
    .bind(project)
    .bind(connection)
    .bind(device.to_string())
    .bind(host)
    .bind(found_by)
    .bind(json!({ "attributes": attributes, "displayName": "A host" }))
    .execute(conn)
    .await?;
    Ok((device, host))
}

/// A monitor that reads `metric` of `connections`, with what it has open.
pub(super) async fn monitor(
    conn: &mut PgConnection,
    project: Uuid,
    metric: &str,
    connections: &[Uuid],
) -> Result<Watching, AnyError> {
    let connections = match connections {
        [one] => json!(one),
        several => json!({ "_type": "Includes", "value": several }),
    };
    let query = json!({ "metricQueryData": { "filterData": {
        "metricName": metric,
        "attributes": { "oneuptime.managed_device.connection.id": connections },
    } } });
    let criteria = |id: &str, resolves_itself: bool| {
        json!({ "_type": "MonitorCriteriaInstance", "value": {
            "id": id,
            "filterCondition": "All",
            "filters": [],
            "alerts": [{ "id": format!("{id}-alert"), "autoResolveAlert": resolves_itself }],
            "incidents": [{ "id": format!("{id}-incident"), "autoResolveIncident": resolves_itself }],
        } })
    };
    let steps = json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [
        { "_type": "MonitorStep", "value": {
            "id": "step",
            "metricMonitor": { "metricViewConfig": { "queryConfigs": [query] } },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": [criteria("itself", true), criteria("person", false)],
            } },
        } },
    ] } });
    let monitor: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor" ("projectId", "name", "slug", "monitorType", "monitorSteps",
             "currentMonitorStatusId", "version")
           SELECT $1, 'A monitor', gen_random_uuid(), 'Metrics', $2, "_id", 1
           FROM "MonitorStatus" WHERE "projectId" = $1 RETURNING "_id""#,
    )
    .bind(project)
    .bind(steps)
    .fetch_one(&mut *conn)
    .await?;
    let mut alerts = Vec::new();
    for criteria in ["itself", "person"] {
        let alert: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Alert" ("projectId", "title", "monitorId", "createdCriteriaId",
                 "currentAlertStateId", "alertSeverityId", "version")
               SELECT $1, 'An alert', $2, $3, s."_id", v."_id", 1
               FROM "AlertState" s JOIN "AlertSeverity" v ON v."projectId" = s."projectId"
               WHERE s."projectId" = $1 AND s."isCreatedState" RETURNING "_id""#,
        )
        .bind(project)
        .bind(monitor)
        .bind(criteria)
        .fetch_one(&mut *conn)
        .await?;
        alerts.push(alert);
    }
    let incident: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident" ("projectId", "title", "slug", "createdCriteriaId",
             "createdIncidentTemplateId", "currentIncidentStateId", "incidentSeverityId", "version")
           SELECT $1, 'An incident', gen_random_uuid(), 'itself', 'itself-incident', s."_id",
             v."_id", 1
           FROM "IncidentState" s JOIN "IncidentSeverity" v ON v."projectId" = s."projectId"
           WHERE s."projectId" = $1 AND s."isCreatedState" RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(incident)
        .bind(monitor)
        .execute(conn)
        .await?;
    let [alert, kept_alert] = alerts.as_slice() else {
        return Err("two alerts".into());
    };
    Ok(Watching {
        monitor,
        alert: *alert,
        incident,
        kept_alert: *kept_alert,
    })
}

/// Nothing is due of a connection that is off. Its last reading says so, for its monitor to
/// open nothing again, and what the monitor had opened because it was not read is resolved,
/// saying who turned it off. How its devices were at the last read stays as it was, with what
/// tells of them, and so does what another connection's monitors tell. Saving the switch as it
/// is turns nothing off.
#[tokio::test]
async fn a_connection_turned_off_is_no_longer_overdue() -> TestResult {
    let (db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (store, clickhouse) = or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    keep_telemetry_in(&store)?;
    let retail = Retail::on(&db, pool).await?;

    for _ in 0..2 {
        assert_eq!(retail.turn_off(retail.olive()).await?, 1);

        let why = "turned off the device management connection **Stores**. Nothing reads a connection while it is off, ";
        retail.assert_resolved(retail.stopped, why).await?;
        for watching in [retail.batteries, retail.either, retail.others] {
            retail.assert_open(watching).await?;
        }
        retail.assert_as_it_was().await?;
        let readings = retail.readings(&clickhouse).await?;
        let [reading] = readings.as_slice() else {
            return Err(format!("{} readings", readings.len()).into());
        };
        assert_eq!(reading["minutes"], 0.0);
        assert_eq!(
            reading["attributes"],
            json!({
                "oneuptime.managed_device.connection.id": retail.stores.to_string(),
                "oneuptime.managed_device.connection.name": "Stores",
                "oneuptime.managed_device.connection.read.outcome": "off",
                "oneuptime.managed_device.connection.read_interval": "30",
                "oneuptime.managed_device.connection.last_successful_read_at": "2026-12-01T08:00:00.000Z",
                "oneuptime.managed_device.provider": "esper",
            })
        );
    }
    // All of it was done at once.
    assert_eq!(retail.run_waiting(CLOSE_WHAT_IS_LEFT_JOB).await?, 0);
    Ok(())
}

/// A deleted connection's devices go with it. A host made for one of them goes too; one that
/// telemetry reports as well is Inventory's again, without what the device manager said of it.
/// A monitor that read that connection alone has nothing left to read: what it had open is
/// resolved, saying who deleted the connection, and it is turned off, which its feed says once.
/// One that reads another connection too goes on.
#[tokio::test]
async fn a_deleted_connection_leaves_nothing_waiting_for_its_readings() -> TestResult {
    let (db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let retail = Retail::on(&db, pool).await?;

    assert_eq!(retail.delete(retail.olive()).await?, 1);

    let devices: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "ManagedDevice""#)
        .fetch_one(&retail.pool)
        .await?;
    assert_eq!(devices, 0);
    let hosts: Vec<(Uuid, String, Option<Uuid>, Value)> = sqlx::query_as(
        r#"SELECT "_id", "source", "resourceId", "descriptiveAttributes" FROM "InventoryItem""#,
    )
    .fetch_all(&retail.pool)
    .await?;
    let as_discovered = json!({ "host.arch": "arm64" });
    assert_eq!(
        hosts,
        [(
            retail.laptop_host,
            "discovered".to_string(),
            None,
            as_discovered
        )]
    );

    let why = "deleted the device management connection **Stores**, and its devices with it. Nothing is read for the monitor that opened this any more, ";
    for watching in [retail.stopped, retail.batteries, retail.paused] {
        retail.assert_resolved(watching, why).await?;
    }
    for watching in [retail.stopped, retail.batteries] {
        let (is_off, said) = retail.is_off(watching).await?;
        assert!(is_off);
        assert_eq!(said.len(), 1, "{said:?}");
    }
    assert_eq!(retail.is_off(retail.paused).await?, (true, Vec::new()));
    for watching in [retail.either, retail.others] {
        retail.assert_open(watching).await?;
        assert_eq!(retail.is_off(watching).await?, (false, Vec::new()));
    }
    Ok(())
}

/// What of the database does not answer right after a connection was turned off or deleted.
#[derive(Debug, Clone, Copy)]
enum Unanswered {
    /// The monitors that read it.
    Monitors,
    /// What a resolved alert or incident is.
    States,
    /// Nothing can be resolved.
    Writes,
}

impl Unanswered {
    const ALL: [Self; 3] = [Self::Monitors, Self::States, Self::Writes];

    async fn begin(self, pool: &PgPool) -> Result<Outage, sqlx::Error> {
        let connections = "DeviceManagementConnection";
        match self {
            Self::Monitors => Outage::of_reads(pool, connections, &["Monitor"]).await,
            Self::States => {
                Outage::of_reads(pool, connections, &["AlertState", "IncidentState"]).await
            }
            Self::Writes => {
                Outage::of_writes(pool, &["AlertStateTimeline", "IncidentStateTimeline"]).await
            }
        }
    }
}

/// Whoever turned a connection off while the database failed sees that it worked, and what its
/// monitor had opened is resolved once the database answers again, with the words it has when it
/// is resolved at once.
#[tokio::test]
async fn what_a_connection_that_is_off_left_open_is_closed_later() -> TestResult {
    for unanswered in Unanswered::ALL {
        let (db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let (store, _clickhouse) = or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
        keep_telemetry_in(&store)?;
        let retail = Retail::on(&db, pool).await?;

        let outage = unanswered.begin(&retail.pool).await?;
        assert_eq!(retail.turn_off(retail.olive()).await?, 1);
        outage.end(&retail.pool).await?;
        retail.assert_open(retail.stopped).await?;

        let left = retail.run_waiting(CLOSE_WHAT_IS_LEFT_JOB).await?;
        assert_eq!(left, 1, "{unanswered:?}");
        let why = "turned off the device management connection **Stores**. Nothing reads a connection while it is off, ";
        retail.assert_resolved(retail.stopped, why).await?;
        for watching in [retail.batteries, retail.either, retail.others] {
            retail.assert_open(watching).await?;
        }
        retail.assert_as_it_was().await?;
        assert_eq!(retail.run_waiting(CLOSE_WHAT_IS_LEFT_JOB).await?, 0);
    }
    Ok(())
}

/// A connection deleted while the database failed: once it answers again, what its monitors had
/// open is resolved and they are turned off, which each feed says once, as when it is done at
/// once.
#[tokio::test]
async fn what_a_deleted_connection_left_open_is_closed_later() -> TestResult {
    for unanswered in Unanswered::ALL {
        let (db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let retail = Retail::on(&db, pool).await?;

        let outage = unanswered.begin(&retail.pool).await?;
        assert_eq!(retail.delete(retail.olive()).await?, 1);
        outage.end(&retail.pool).await?;
        for watching in [retail.stopped, retail.batteries] {
            retail.assert_open(watching).await?;
            assert_eq!(retail.is_off(watching).await?, (false, Vec::new()));
        }

        let left = retail.run_waiting(CLOSE_WHAT_IS_LEFT_JOB).await?;
        assert_eq!(left, 1, "{unanswered:?}");
        let why = "deleted the device management connection **Stores**, and its devices with it. Nothing is read for the monitor that opened this any more, ";
        for watching in [retail.stopped, retail.batteries, retail.paused] {
            retail.assert_resolved(watching, why).await?;
        }
        for watching in [retail.stopped, retail.batteries] {
            let (is_off, said) = retail.is_off(watching).await?;
            assert!(is_off);
            assert_eq!(said.len(), 1, "{said:?}");
        }
        for watching in [retail.either, retail.others] {
            retail.assert_open(watching).await?;
            assert_eq!(retail.is_off(watching).await?, (false, Vec::new()));
        }
        assert_eq!(retail.run_waiting(CLOSE_WHAT_IS_LEFT_JOB).await?, 0);
    }
    Ok(())
}

/// What the job finds changed since is left as it is: an alert and an incident that somebody
/// resolved, and everything of a connection that is on again.
#[tokio::test]
async fn what_became_of_a_connection_s_alerts_meanwhile_stays() -> TestResult {
    let (db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (store, _clickhouse) = or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    keep_telemetry_in(&store)?;
    let retail = Retail::on(&db, pool).await?;

    let outage = Unanswered::Writes.begin(&retail.pool).await?;
    assert_eq!(retail.turn_off(retail.olive()).await?, 1);
    assert_eq!(retail.turn_on(retail.olive()).await?, 1);
    outage.end(&retail.pool).await?;
    assert_eq!(retail.run_waiting(CLOSE_WHAT_IS_LEFT_JOB).await?, 1);
    retail.assert_open(retail.stopped).await?;

    let outage = Unanswered::Writes.begin(&retail.pool).await?;
    assert_eq!(retail.turn_off(retail.olive()).await?, 1);
    outage.end(&retail.pool).await?;
    retail.olive_handles(retail.stopped).await?;
    assert_eq!(retail.run_waiting(CLOSE_WHAT_IS_LEFT_JOB).await?, 1);

    retail.assert_left_to_olive(retail.stopped).await
}

/// Servers before left open what the monitors of a connection had opened when the database failed
/// right after the connection was turned off or deleted. Once after an upgrade that is closed, and
/// a monitor of a deleted connection, whose name nobody knows any more, is turned off. What is
/// about a connection that is read stays.
#[tokio::test]
async fn what_servers_before_left_open_of_connections_is_closed_after_an_upgrade() -> TestResult {
    let (db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (store, _clickhouse) = or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    keep_telemetry_in(&store)?;
    let retail = Retail::on(&db, pool).await?;
    assert_eq!(queue_what_was_left_open(&retail.pool).await?, 0);

    let _ = UnreadableRows::that_nobody_reads(&retail.pool).await?;
    let copies_off = r#"UPDATE "DeviceManagementConnection" SET "isEnabled" = false WHERE "_id"::text LIKE '0000000%'"#;
    let copies_off = sqlx::query(copies_off).execute(&retail.pool).await?;
    assert!(copies_off.rows_affected() > 0);
    // Written round the hooks, as a change leaves it whose monitors could not be read.
    let off = r#"UPDATE "DeviceManagementConnection" SET "isEnabled" = false WHERE "_id" = $1"#;
    let deleted = r#"DELETE FROM "DeviceManagementConnection" WHERE "_id" = $1"#;
    let why_off = "The device management connection **Stores** was turned off. Nothing reads a connection while it is off, ";
    let why_deleted = "The device management connection its monitor read was deleted, and its devices with it. Nothing is read for the monitor that opened this any more, ";
    let (stopped, batteries, paused) = (retail.stopped, retail.batteries, retail.paused);
    for (change, resolved, why) in [
        (off, vec![stopped, paused], why_off),
        (deleted, vec![batteries], why_deleted),
    ] {
        sqlx::query(change)
            .bind(retail.stores)
            .execute(&retail.pool)
            .await?;
        // A second time, as after an upgrade that was interrupted, changes nothing more.
        for _ in 0..2 {
            assert_eq!(queue_what_was_left_open(&retail.pool).await?, 1);
            assert_eq!(retail.run_waiting(CLOSE_WHAT_IS_LEFT_JOB).await?, 1);
            for watching in &resolved {
                retail.assert_resolved_as(*watching, why).await?;
            }
        }
        for watching in [retail.either, retail.others] {
            retail.assert_open(watching).await?;
            assert_eq!(retail.is_off(watching).await?, (false, Vec::new()));
        }
    }
    for watching in [stopped, batteries] {
        let (is_off, said) = retail.is_off(watching).await?;
        assert!(is_off);
        assert!(
            matches!(said.as_slice(), [one] if one.contains("The device management connection this monitor reads was deleted, and its devices with it.")),
            "{said:?}"
        );
    }
    Ok(())
}

/// Once its devices are gone, nothing says which hosts in Inventory were theirs. So a connection
/// whose hosts cannot be let go is not deleted, and is once they can.
#[tokio::test]
async fn a_connection_stays_until_its_hosts_can_be_let_go() -> TestResult {
    let (db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let retail = Retail::on(&db, pool).await?;

    let outage = Outage::of_writes(&retail.pool, &["InventoryItem"]).await?;
    assert!(retail.delete(retail.olive()).await.is_err());
    outage.end(&retail.pool).await?;
    retail.assert_as_it_was().await?;
    for watching in [retail.stopped, retail.batteries, retail.paused] {
        retail.assert_open(watching).await?;
    }

    assert_eq!(retail.delete(retail.olive()).await?, 1);
    let hosts: Vec<Uuid> = sqlx::query_scalar(r#"SELECT "_id" FROM "InventoryItem""#)
        .fetch_all(&retail.pool)
        .await?;
    assert_eq!(hosts, [retail.laptop_host]);
    Ok(())
}

/// Nothing is let go of, resolved or turned off for a delete or a save that its caller may not
/// make: a member of the project, who sees the connection but may not change it, or an owner of
/// another project.
#[tokio::test]
async fn a_connection_somebody_may_not_change_keeps_everything() -> TestResult {
    let (db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let retail = Retail::on(&db, pool).await?;
    let member = || signed_in(retail.olive, retail.project, "ProjectMember");
    let stranger = || signed_in(retail.olive, Uuid::new_v4(), "ProjectOwner");

    assert!(retail.turn_off(member()).await.is_err());
    assert!(retail.delete(member()).await.is_err());
    assert_eq!(retail.turn_off(stranger()).await?, 0);
    assert_eq!(retail.delete(stranger()).await?, 0);

    retail.assert_as_it_was().await?;
    for watching in [
        retail.stopped,
        retail.batteries,
        retail.paused,
        retail.either,
        retail.others,
    ] {
        retail.assert_open(watching).await?;
    }
    let are_on: bool = sqlx::query_scalar(
        r#"SELECT bool_and("isEnabled") FROM "DeviceManagementConnection" WHERE "_id" = ANY($1)"#,
    )
    .bind(vec![retail.stores, retail.kiosks])
    .fetch_one(&retail.pool)
    .await?;
    assert!(are_on);
    Ok(())
}

/// What a deleted network controller said of the project's devices goes with it: nothing would
/// ever bring it up to date. The device's maker is worked out again without it. What another
/// controller or another way of asking said of a device stays.
#[tokio::test]
async fn a_deleted_controllers_readings_go_with_it() -> TestResult {
    let (db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let retail = Retail::on(&db, pool).await?;
    let mut conn = keyless(&db).await?;
    let connection = r#"INSERT INTO "NetworkControllerConnection" ("projectId", "name", "provider",
           "config", "secrets", "isEnabled", "version")
         VALUES ($1, 'Meraki', 'meraki', '{}', '', true, 1) RETURNING "_id""#;
    let gone = id(&mut conn, connection, &[retail.project]).await?;
    let stays = id(&mut conn, connection, &[retail.project]).await?;
    let said_by = |controller: Uuid| {
        json!({
            "provider": "meraki",
            "readBy": { "type": "networkController", "id": controller }
        })
    };
    let polled = json!({ "value": "ap-1" });
    let before = [
        json!({ "controller": said_by(gone), "controllerLinks": said_by(gone), "sysName": polled }),
        json!({ "controller": said_by(stays), "controllerLinks": said_by(gone) }),
    ];
    let mut devices = Vec::new();
    for details in &before {
        let device: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "NetworkDevice" ("projectId", "name", "slug", "hostname",
                 "discoveredDetails", "manufacturer", "version")
               VALUES ($1, 'A device', gen_random_uuid(), '10.0.0.9', $2, 'Cisco Meraki', 1)
               RETURNING "_id""#,
        )
        .bind(retail.project)
        .bind(details)
        .fetch_one(&mut conn)
        .await?;
        devices.push(device);
    }

    let deleted = retail
        .service
        .delete_by(
            connections("NetworkControllerConnection")?,
            DeleteBy::by_id(gone, retail.olive()),
        )
        .await?;

    assert_eq!(deleted, 1);
    let after: Vec<(Value, Option<String>)> = sqlx::query_as(
        r#"SELECT "discoveredDetails", "manufacturer" FROM "NetworkDevice"
           WHERE "_id" = ANY($1) ORDER BY array_position($1, "_id")"#,
    )
    .bind(&devices)
    .fetch_all(&retail.pool)
    .await?;
    assert_eq!(
        after,
        [
            (json!({ "sysName": polled }), None),
            (
                json!({ "controller": said_by(stays) }),
                Some("Cisco Meraki".to_string())
            ),
        ]
    );
    Ok(())
}
