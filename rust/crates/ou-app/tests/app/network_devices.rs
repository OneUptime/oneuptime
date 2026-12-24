//! Network devices from end to end: what a probe posts to its own routes, and what the background
//! jobs make of it.

use axum::Router;
use ou_app::features::Composition;
use ou_app::probes;
use ou_app::workers::{self, BackgroundJobs};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{relation_id, InteractionProps};
use ou_testkit::TestClickHouseDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

use crate::support::{composition, on_a_stack_of_its_own, post_json, Services, TestResult, LIMIT};

/// `polls`: what the probe of release 18.8.0 reports of a device, recorded from its own code.
const NODE_PROBE: &str =
    include_str!("../../../ou-monitor/tests/fixtures/node_probe_device_polls.json");

fn with(mut value: Value, more: Value) -> Value {
    if let (Some(value), Value::Object(more)) = (value.as_object_mut(), more) {
        value.extend(more);
    }
    value
}

/// A server at work, and a project on it with a probe in its network.
struct Network {
    composition: Composition,
    routes: Router,
    owner: InteractionProps,
    project: Uuid,
    /// The id and the key that each request of the probe carries.
    probe: Value,
    polls: Value,
    _jobs: BackgroundJobs,
    _clickhouse: TestClickHouseDatabase,
    _services: Services,
}

impl Network {
    async fn open() -> TestResult<Option<Self>> {
        let Some(services) = Services::start().await? else {
            return Ok(None);
        };
        let tables = ["MetricItemV3", "MonitorLogV4"];
        let Some((clickhouse, _)) = fresh_clickhouse_tables(&tables).await? else {
            return Ok(None);
        };
        let database = [("CLICKHOUSE_DATABASE", clickhouse.database())];
        let composition = composition(&services, &database).await?;
        let pool = &composition.datastores.postgres;
        workers::ensure_queue(pool).await?;
        let jobs = workers::start(&composition).await?;
        let routes = probes::router(
            &composition.env,
            &composition.datastores,
            &composition.database,
            "probe-test-signing-key",
            None,
        );

        let user = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified")
               VALUES ($1, 1, 'network@example.com', $1::text, TRUE)"#,
        )
        .bind(user)
        .execute(pool)
        .await?;
        let mut network = Self {
            routes,
            owner: InteractionProps {
                user_id: Some(user.to_string()),
                ..InteractionProps::root()
            },
            project: Uuid::nil(),
            probe: Value::Null,
            polls: serde_json::from_str::<Value>(NODE_PROBE)?["polls"].take(),
            composition,
            _jobs: jobs,
            _clickhouse: clickhouse,
            _services: services,
        };
        let project = json!({ "name": "Network", "createdByUserId": user });
        network.project = network.create("Project", project).await?;
        network.owner.tenant_id = Some(network.project.to_string());

        let (probe, key) = (
            Uuid::new_v4(),
            concat!("probe-own-", "5c6d7e8f9a0b1c2d3e4f"),
        );
        sqlx::query(
            r#"INSERT INTO "Probe"
                 ("_id", "version", "projectId", "key", "name", "slug", "probeVersion", "isGlobalProbe")
               VALUES ($1, 1, $2, $3, 'Office', $1::text, '18.8.0', FALSE)"#,
        )
        .bind(probe)
        .bind(network.project)
        .bind(key)
        .execute(&network.composition.datastores.postgres)
        .await?;
        network.probe = json!({ "probeId": probe, "probeKey": key });
        Ok(Some(network))
    }

    fn pool(&self) -> &PgPool {
        &self.composition.datastores.postgres
    }

    /// Creates a record of the project as its owner does, with every hook of a create.
    async fn create(&self, table: &str, mut record: Value) -> TestResult<Uuid> {
        if table != "Project" {
            record["projectId"] = json!(self.project);
        }
        let data = record.as_object().cloned().ok_or("no record")?;
        let service = self.composition.database.service();
        let table = find_table(table).ok_or_else(|| format!("no table {table}"))?;
        let created = service.create(table, data, &self.owner, Vec::new()).await?;
        let id = created.record.get("_id").and_then(relation_id::read);
        Ok(Uuid::parse_str(&id.ok_or("the record has no id")?)?)
    }

    /// The first of the project's records of `table` for which `condition` holds.
    async fn first(&self, table: &str, condition: &str) -> TestResult<Uuid> {
        let sql = format!(
            r#"SELECT "_id" FROM "{table}" WHERE "projectId" = $1 AND {condition}
               ORDER BY "createdAt", "_id" LIMIT 1"#
        );
        let id = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(self.project)
            .fetch_one(self.pool())
            .await?;
        Ok(id)
    }

    /// The device at `address`, which the probe polls, with `more` said of it.
    async fn device(&self, address: &str, more: Value) -> TestResult<Uuid> {
        let probe = &self.probe["probeId"];
        let device = json!({ "name": address, "hostname": address, "probeId": probe });
        self.create("NetworkDevice", with(device, more)).await
    }

    /// A monitor with one step of its `kind` and one criterion, which does `then` once `filter`
    /// is met.
    async fn monitor(
        &self,
        kind: &str,
        name: &str,
        step: Value,
        filter: Value,
        then: Value,
    ) -> TestResult<Uuid> {
        let status = self.first("MonitorStatus", r#""isOperationalState""#);
        let criteria = json!({
            "id": Uuid::new_v4(),
            "name": name,
            "description": name,
            "filterCondition": "All",
            "filters": [filter],
            "changeMonitorStatus": false,
            "createIncidents": false,
            "incidents": [],
            "createAlerts": false,
            "alerts": [],
        });
        let criteria = json!({
            "_type": "MonitorCriteria",
            "value": { "monitorCriteriaInstanceArray": [
                { "_type": "MonitorCriteriaInstance", "value": with(criteria, then) },
            ] },
        });
        let step = with(
            step,
            json!({ "id": Uuid::new_v4(), "monitorCriteria": criteria }),
        );
        let steps = json!({
            "_type": "MonitorSteps",
            "value": {
                "defaultMonitorStatusId": status.await?,
                "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": step }],
            },
        });
        let monitor = json!({ "name": name, "monitorType": kind, "monitorSteps": steps });
        self.create("Monitor", monitor).await
    }

    /// A monitor of `device` that opens an incident of its own name once `filter` is met.
    async fn incident_monitor(&self, device: Uuid, name: &str, filter: Value) -> TestResult<Uuid> {
        let severity = self.first("IncidentSeverity", "TRUE").await?;
        let step = json!({ "networkDeviceMonitor": { "networkDeviceId": device, "oids": [] } });
        let incident = json!({
            "id": Uuid::new_v4(), "title": name, "description": name,
            "incidentSeverityId": severity, "autoResolveIncident": true, "onCallPolicyIds": [],
        });
        let then = json!({ "createIncidents": true, "incidents": [incident] });
        self.monitor("Network Device", name, step, filter, then)
            .await
    }

    /// The probe posts `body`, and the background jobs have done what follows from it.
    async fn post(&self, path: &str, mut body: Value) -> TestResult {
        for name in ["probeId", "probeKey"] {
            body[name] = self.probe[name].clone();
        }
        let answer = post_json(&self.routes, path, &body, &[]).await?;
        assert_eq!(answer.status, 200, "{path}: {}", answer.body);
        self.settled().await
    }

    /// Waits until every job that is due has run.
    async fn settled(&self) -> TestResult {
        let deadline = tokio::time::Instant::now() + LIMIT;
        loop {
            let left: Vec<(String, Option<String>)> = sqlx::query_as(
                r#"SELECT COALESCE("payload"->>'jobName', "queue"), "last_error" FROM "ou_jobs"
                   WHERE "status" = 'running' OR "status" = 'queued' AND "available_at" <= now()"#,
            )
            .fetch_all(self.pool())
            .await?;
            if left.is_empty() {
                return Ok(());
            }
            if tokio::time::Instant::now() > deadline {
                return Err(format!("these jobs did not end: {left:?}").into());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The titles of the incidents that `monitor` opened.
    async fn incidents_of(&self, monitor: Uuid) -> TestResult<Vec<String>> {
        let titles = sqlx::query_scalar(
            r#"SELECT i."title" FROM "Incident" i
               JOIN "IncidentMonitor" im ON im."incidentId" = i."_id" AND im."monitorId" = $1"#,
        )
        .bind(monitor)
        .fetch_all(self.pool())
        .await?;
        Ok(titles)
    }
}

/// Issue #16922: how long a device takes to answer its pings is judged as its probe measured it,
/// posted alone as probes from before the batches do, or in a batch.
#[test]
fn a_ping_that_a_probe_posts_is_judged_by_how_long_it_took() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(network) = Network::open().await? else {
            return Ok(());
        };
        for (address, in_a_batch) in [("10.20.0.1", false), ("10.20.0.2", true)] {
            let device = network.device(address, json!({})).await?;
            let slower_than = |milliseconds: u32| {
                json!({ "checkOn": "ICMP Response Time (in ms)", "filterType": "Greater Than",
                        "value": milliseconds })
            };
            let slow = network.incident_monitor(device, "Slow", slower_than(1));
            let slow = slow.await?;
            let slower = network.incident_monitor(device, "Slower", slower_than(50));
            let slower = slower.await?;

            let mut report = network.polls["a device that is only pinged answers"].clone();
            report["networkDeviceId"] = json!(device);
            report["pingResponse"]["avgRttMs"] = json!(12.5);
            if in_a_batch {
                let path = "/probe-ingest/probe/network-device/response/ingest-batch";
                network.post(path, json!({ "responses": [report] })).await?;
            } else {
                let path = "/probe-ingest/probe/network-device/response/ingest";
                network.post(path, report).await?;
            }
            assert_eq!(network.incidents_of(slow).await?, ["Slow"]);
            assert_eq!(network.incidents_of(slower).await?, Vec::<String>::new());
        }
        Ok(())
    })
}
