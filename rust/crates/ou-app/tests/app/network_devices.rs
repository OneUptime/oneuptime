//! Network devices from end to end: what a probe posts to its own routes, and what the background
//! jobs make of it.

use axum::Router;
use ou_app::features::Composition;
use ou_app::probes;
use ou_app::workers::{self, BackgroundJobs};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{relation_id, DeleteBy, InteractionProps, UpdateBy};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_testkit::TestClickHouseDatabase;
use ou_workers::catalog::find_job_spec;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::time::Duration;
use uuid::Uuid;

use crate::support::{
    composition, on_a_stack_of_its_own, post_json, queue_without_a_clock, Services, TestResult,
    LIMIT,
};

mod device_values;
mod poll_times;
mod polling_off;
mod probe_behind;
mod probe_work;
mod site_defaults;
mod sites;
mod templates;

/// `polls`: what the probe of release 18.8.0 reports of a device, recorded from its own code.
const NODE_PROBE: &str =
    include_str!("../../../ou-monitor/tests/fixtures/node_probe_device_polls.json");
/// `effective`: the SNMP tables of every vendor's template, among others.
const NODE_TABLES: &str = include_str!("../../../ou-monitor/tests/fixtures/node_snmp_tables.json");

/// What a device and its site show: the device's status, whether it is reachable, the site's
/// status, and the title of the site's open alert.
type Shown = (Option<String>, Option<bool>, Option<String>, Option<String>);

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
        queue_without_a_clock(pool).await?;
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

    /// Writes `data` to these records as the project's owner does.
    async fn update(&self, table: &str, ids: &[Uuid], data: Value) -> TestResult {
        let query = json!({ "_id": { "_type": "Includes", "value": ids } });
        let (Value::Object(query), Value::Object(data)) = (query, data) else {
            return Err("no columns".into());
        };
        let service = self.composition.database.service();
        let table = find_table(table).ok_or_else(|| format!("no table {table}"))?;
        let written = service
            .update_by(table, UpdateBy::new(query, data, self.owner.clone()))
            .await?;
        assert_eq!(written, ids.len() as u64);
        Ok(())
    }

    async fn delete(&self, table: &str, id: Uuid) -> TestResult {
        let service = self.composition.database.service();
        let table = find_table(table).ok_or_else(|| format!("no table {table}"))?;
        let delete = DeleteBy::by_id(id, self.owner.clone());
        assert_eq!(service.delete_by(table, delete).await?, 1);
        Ok(())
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

    /// A discovery scan of the probe that is done and found these hosts.
    async fn found(&self, addresses: &[&str]) -> TestResult {
        let host = |address: &&str| json!({ "ipAddress": address, "snmpReachable": true });
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceDiscoveryScan"
                 ("version", "projectId", "probeId", "cidr", "status", "completedAt", "discoveredDevices")
               VALUES (1, $1, $2::uuid, '10.60.0.0/24', 'Completed', NOW(), $3)"#,
        )
        .bind(self.project)
        .bind(self.probe["probeId"].as_str())
        .bind(Value::from_iter(addresses.iter().map(host)))
        .execute(self.pool())
        .await?;
        Ok(())
    }

    async fn site(&self, name: &str, more: Value) -> TestResult<Uuid> {
        self.create("NetworkSite", with(json!({ "name": name }), more))
            .await
    }

    /// One of the site types that a project starts with.
    async fn site_type(&self, name: &str) -> TestResult<Uuid> {
        let of_that_name = format!(r#""name" = '{name}'"#);
        self.first("NetworkSiteType", &of_that_name).await
    }

    /// A site of one of the types that a project starts with.
    async fn site_of_type(&self, site_type: &str, name: &str, more: Value) -> TestResult<Uuid> {
        let site_type = self.site_type(site_type).await?;
        let site = with(json!({ "networkSiteTypeId": site_type }), more);
        self.site(name, site).await
    }

    /// A site whose alerts are on, and at it a device, both named as the monitor that the device
    /// takes its status from.
    async fn backed_by(&self, name: &str, monitor: Uuid) -> TestResult<Uuid> {
        let severity = self.first("AlertSeverity", "TRUE").await?;
        let alerts = json!({ "shouldAlertWhenUnhealthy": true, "alertSeverityId": severity });
        let site = self.site(name, alerts).await?;
        let device = json!({
            "name": name, "hostname": "10.40.0.1", "siteId": site,
            "monitoringMethod": "Monitor", "monitorId": monitor,
        });
        self.create("NetworkDevice", device).await
    }

    /// The steps of a monitor that has one, `step`, with one criterion of this name, which does
    /// `then` once `filter` is met.
    async fn steps(
        &self,
        name: &str,
        step: Value,
        filter: Value,
        then: Value,
    ) -> TestResult<Value> {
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
        Ok(json!({
            "_type": "MonitorSteps",
            "value": {
                "defaultMonitorStatusId": status.await?,
                "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": step }],
            },
        }))
    }

    /// The steps of a monitor of `device`, or of a template for such monitors, that open an
    /// incident of their name once `filter` is met.
    async fn device_steps(
        &self,
        device: Option<Uuid>,
        name: &str,
        filter: Value,
    ) -> TestResult<Value> {
        let severity = self.first("IncidentSeverity", "TRUE").await?;
        let mut step = json!({ "networkDeviceMonitor": { "oids": [] } });
        if let Some(device) = device {
            step["networkDeviceMonitor"]["networkDeviceId"] = json!(device);
        }
        let incident = json!({
            "id": Uuid::new_v4(), "title": name, "description": name,
            "incidentSeverityId": severity, "autoResolveIncident": true, "onCallPolicyIds": [],
        });
        let then = json!({ "createIncidents": true, "incidents": [incident] });
        self.steps(name, step, filter, then).await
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
        let steps = self.steps(name, step, filter, then).await?;
        let monitor = json!({ "name": name, "monitorType": kind, "monitorSteps": steps });
        self.create("Monitor", monitor).await
    }

    /// A monitor of `device` that opens an incident of its own name once `filter` is met.
    async fn incident_monitor(&self, device: Uuid, name: &str, filter: Value) -> TestResult<Uuid> {
        let steps = self.device_steps(Some(device), name, filter).await?;
        let kind = "Network Device";
        let monitor = json!({ "name": name, "monitorType": kind, "monitorSteps": steps });
        self.create("Monitor", monitor).await
    }

    /// The probe posts `body`, and the background jobs have done what follows from it. Returns
    /// what the server answered.
    async fn post(&self, path: &str, mut body: Value) -> TestResult<Value> {
        for name in ["probeId", "probeKey"] {
            body[name] = self.probe[name].clone();
        }
        let answer = post_json(&self.routes, path, &body, &[]).await?;
        assert_eq!(answer.status, 200, "{path}: {}", answer.body);
        self.settled().await?;
        Ok(serde_json::from_str(&answer.body)?)
    }

    /// The probe reports the same poll of each of `devices`.
    async fn poll(&self, devices: &[Uuid], poll: &str) -> TestResult {
        let report = &self.polls[poll];
        let reports: Vec<Value> = devices
            .iter()
            .map(|device| with(report.clone(), json!({ "networkDeviceId": device })))
            .collect();
        let path = "/probe-ingest/probe/network-device/response/ingest-batch";
        self.post(path, json!({ "responses": reports })).await?;
        Ok(())
    }

    /// The devices that are due, as the probe is handed them when it asks.
    async fn handed_out(&self) -> TestResult<Vec<Value>> {
        let can = json!({ "probeCapabilities": ["networkDevicePing", "snmpTables"] });
        let path = "/probe-ingest/probe/network-device/list";
        let mut answer = self.post(path, can).await?;
        Ok(serde_json::from_value(answer["devices"].take())?)
    }

    /// Runs a job as its schedule does.
    async fn run(&self, job: &str) -> TestResult {
        let spec = find_job_spec(job, false).ok_or_else(|| format!("no job {job}"))?;
        let payload = json!({ "jobName": job, "isScheduledRun": true, "data": {} });
        PgJobQueue::new(self.pool().clone())
            .enqueue(&EnqueueJob::new(spec.queue.as_str(), payload))
            .await?;
        self.settled().await
    }

    /// Waits until every job that is due has run, and the rollups that were asked for: they do
    /// not wait for the rest of a burst here.
    async fn settled(&self) -> TestResult {
        let deadline = tokio::time::Instant::now() + LIMIT;
        loop {
            sqlx::query(
                r#"UPDATE "ou_jobs" SET "available_at" = now()
                   WHERE "status" = 'queued' AND "available_at" > now()
                     AND "payload"->>'jobName' = 'NetworkSite:RecomputeDueRollups'"#,
            )
            .execute(self.pool())
            .await?;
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

    async fn shown(&self, device: Uuid) -> TestResult<Shown> {
        self.settled().await?;
        let shown = sqlx::query_as(
            r#"SELECT ds."name", d."isReachable", ss."name", a."title" FROM "NetworkDevice" d
               JOIN "NetworkSite" s ON s."_id" = d."siteId"
               LEFT JOIN "MonitorStatus" ds ON ds."_id" = d."currentMonitorStatusId"
               LEFT JOIN "MonitorStatus" ss ON ss."_id" = s."currentMonitorStatusId"
               LEFT JOIN "Alert" a ON a."_id" = s."currentActiveAlertId"
               WHERE d."_id" = $1"#,
        )
        .bind(device)
        .fetch_one(self.pool())
        .await?;
        Ok(shown)
    }

    /// What a site's status was, one after the other.
    async fn history(&self, site: Uuid) -> TestResult<Vec<String>> {
        let names = sqlx::query_scalar(
            r#"SELECT s."name" FROM "NetworkSiteStatusTimeline" t
               JOIN "MonitorStatus" s ON s."_id" = t."monitorStatusId"
               WHERE t."siteId" = $1 ORDER BY t."startsAt""#,
        )
        .bind(site)
        .fetch_all(self.pool())
        .await?;
        Ok(names)
    }

    /// The titles of the incidents that `monitor` opened, one after the other.
    async fn incidents_of(&self, monitor: Uuid) -> TestResult<Vec<String>> {
        let titles = sqlx::query_scalar(
            r#"SELECT i."title" FROM "Incident" i
               JOIN "IncidentMonitor" im ON im."incidentId" = i."_id" AND im."monitorId" = $1
               ORDER BY i."createdAt""#,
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

/// What a device that holds `tree` (the values of each column by their index) sends for a table
/// that its probe is handed.
fn walked(tree: &Value, table: &Value) -> Value {
    let columns = |oids: &str| -> Vec<(String, Map<String, Value>)> {
        let oids = table[oids].as_array().into_iter().flatten();
        oids.filter_map(Value::as_str)
            .map(|oid| (oid, tree[oid].as_object()))
            .map(|(oid, values)| (oid.to_string(), values.cloned().unwrap_or_default()))
            .collect()
    };
    let mut rows: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for (oid, values) in columns("columnOids") {
        for (index, value) in values {
            rows.entry(index).or_default().insert(oid.clone(), value);
        }
    }
    // Asked for by the indexes that were found.
    for (oid, names) in columns("labelOids") {
        for (index, row) in &mut rows {
            if let Some(name) = names.get(index) {
                row.insert(oid.clone(), name.clone());
            }
        }
    }
    let rows: Vec<Value> = rows
        .iter()
        .map(|(index, values)| json!({ "index": index, "values": values }))
        .collect();
    json!({ "key": table["key"], "rows": rows })
}

/// Issue #16967: a probe is asked for the names of the rows of a table too, so an alert on one
/// tunnel or one power supply fires, and says which it is.
#[test]
fn a_tunnel_and_a_power_supply_are_watched_by_their_names() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(network) = Network::open().await? else {
            return Ok(());
        };
        let recorded: Value = serde_json::from_str(NODE_TABLES)?;
        let templates = recorded["effective"].as_array().ok_or("templates")?;
        let cisco = templates
            .iter()
            .find(|template| template["name"] == "the tables of cisco-mds")
            .ok_or("no template of Cisco's MDS switches")?;
        let cisco = json!({ "name": "Cisco MDS", "tables": cisco["template"] });
        let template = network.create("NetworkDeviceOidTemplate", cisco).await?;
        let status = "1.3.6.1.4.1.99999.1.1.3";
        let tunnels = json!({
            "key": "vpn", "name": "VPN Tunnels",
            "rowLabelColumnOids": ["1.3.6.1.4.1.99999.1.1.2"],
            "columns": [{ "oid": status, "name": "Status", "healthyValues": ["up"] }],
        });
        let read = json!({
            "snmpVersion": "V2c", "snmpCommunityString": "public",
            "oidTemplateId": template, "snmpTables": [tunnels],
        });
        let device = network.device("10.50.0.1", read).await?;

        let of_row = |table: &str, row: &str| json!({ "tableKey": table, "tableColumnOid": status, "tableRow": row });
        let is_not_up = |tunnel: &str| {
            json!({ "checkOn": "SNMP Table Value", "filterType": "Not Equal To", "value": "up",
                    "snmpMonitorOptions": of_row("vpn", tunnel) })
        };
        let is_unhealthy = |supply: &str| {
            json!({ "checkOn": "SNMP Table Row Is Unhealthy", "filterType": "True",
                    "snmpMonitorOptions": of_row("power_supplies", supply) })
        };
        let down = "Tunnel {{tables.vpn.unhealthyRows.0.name}} is \
                    {{tables.vpn.unhealthyRows.0.values.status}}";
        for (title, filter) in [
            (down, is_not_up("Berlin")),
            ("Paris", is_not_up("Paris")),
            ("Supply 1", is_unhealthy("PowerSupply-1")),
            ("Supply 2", is_unhealthy("PowerSupply-2")),
        ] {
            network.incident_monitor(device, title, filter).await?;
        }

        let can_walk = json!({ "probeCapabilities": ["networkDevicePing", "snmpTables"] });
        let path = "/probe-ingest/probe/network-device/list";
        let handed_out = network.post(path, can_walk.clone()).await?;
        let tables = &handed_out["devices"][0]["snmpMonitor"]["tables"];
        let tables = tables.as_array().ok_or("no tables were handed out")?;
        let tree = json!({
            "1.3.6.1.4.1.99999.1.1.2": { "1": "Berlin", "2": "Paris" },
            status: { "1": "down", "2": "up" },
            "1.3.6.1.4.1.9.9.117.1.1.2.1.2": { "470": 2, "471": 8 },
            "1.3.6.1.2.1.47.1.1.1.1.7": {
                "1": "Chassis", "470": "PowerSupply-1", "471": "PowerSupply-2",
            },
        });
        let walked: Vec<Value> = tables.iter().map(|table| walked(&tree, table)).collect();
        let mut report = network.polls["SNMP and ping answer"].clone();
        report["networkDeviceId"] = json!(device);
        report["snmpResponse"]["tableResults"] = json!(walked);
        let path = "/probe-ingest/probe/network-device/response/ingest-batch";
        let report = with(can_walk, json!({ "responses": [report] }));
        network.post(path, report).await?;

        let opened: Vec<(String, String)> =
            sqlx::query_as(r#"SELECT "title", "rootCause" FROM "Incident" ORDER BY "title""#)
                .fetch_all(network.pool())
                .await?;
        let titles: Vec<&str> = opened.iter().map(|(title, _)| title.as_str()).collect();
        assert_eq!(titles, ["Supply 2", "Tunnel Berlin is down"], "{walked:?}");
        for ((_, cause), row) in opened
            .iter()
            .zip(["PowerSupply-2 (", "Berlin (Status: down)"])
        {
            assert!(cause.contains(row), "{cause}");
        }
        Ok(())
    })
}

/// Issue #17026: a site and the site above it follow their devices down and back up as the probe
/// reports them, with the site's alert, which its owner and an on-call policy are told of.
#[test]
fn a_site_follows_its_devices_down_and_back() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(network) = Network::open().await? else {
            return Ok(());
        };
        let severity = network.first("AlertSeverity", "TRUE").await?;
        let region = network.site_of_type("Region", "Germany", json!({}));
        let region = region.await?;
        let berlin = json!({
            "parentSiteId": region, "shouldAlertWhenUnhealthy": true, "alertSeverityId": severity,
        });
        let berlin = network.site_of_type("Unit", "Berlin", berlin).await?;
        let owner = json!({ "networkSiteId": berlin, "userId": network.owner.user_id });
        network.create("NetworkSiteOwnerUser", owner).await?;
        let policy = json!({ "name": "Network team" });
        let policy = network.create("OnCallDutyPolicy", policy).await?;
        let rule =
            json!({ "name": "Every alert", "isEnabled": true, "onCallDutyPolicies": [policy] });
        network.create("AlertOnCallRule", rule).await?;
        let at_berlin = json!({ "siteId": berlin });
        let router = network.device("10.30.0.1", at_berlin.clone()).await?;
        let switch = network.device("10.30.0.2", at_berlin).await?;
        let devices = [router, switch];
        let text = |text: &str| Some(text.to_string());

        network
            .poll(&devices, "a device that is only pinged answers")
            .await?;
        let up: Shown = (None, Some(true), text("Operational"), None);
        assert_eq!(network.shown(router).await?, up);

        network
            .poll(&devices, "a device that is only pinged does not answer")
            .await?;
        let title = "Network site Berlin is Offline";
        let down: Shown = (None, Some(false), text("Offline"), text(title));
        assert_eq!(network.shown(switch).await?, down);
        let alert = network.first("Alert", "TRUE").await?;
        let told: (Vec<Uuid>, Vec<Uuid>) = sqlx::query_as(
            r#"SELECT ARRAY(SELECT "userId" FROM "AlertOwnerUser" WHERE "alertId" = $1),
                      ARRAY(SELECT "onCallDutyPolicyId" FROM "OnCallDutyPolicyExecutionLog"
                            WHERE "triggeredByAlertId" = $1)"#,
        )
        .bind(alert)
        .fetch_one(network.pool())
        .await?;
        let owner = Uuid::parse_str(network.owner.user_id.as_deref().unwrap_or_default())?;
        assert_eq!(told, (vec![owner], vec![policy]));

        // A poll that finds what the one before did asks for no rollup.
        let rollups = r#"SELECT count(*) FROM "ou_jobs"
                         WHERE "payload"->>'jobName' = 'NetworkSite:RecomputeDueRollups'"#;
        let asked: i64 = sqlx::query_scalar(rollups)
            .fetch_one(network.pool())
            .await?;
        network
            .poll(&devices, "a device that is only pinged does not answer")
            .await?;
        let asked_since: i64 = sqlx::query_scalar(rollups)
            .fetch_one(network.pool())
            .await?;
        assert_eq!(asked_since, asked);

        network
            .poll(&devices, "a device that is only pinged answers")
            .await?;
        assert_eq!(network.shown(router).await?, up);
        let is_resolved: bool = sqlx::query_scalar(
            r#"SELECT s."isResolvedState" FROM "Alert" a
               JOIN "AlertState" s ON s."_id" = a."currentAlertStateId" WHERE a."_id" = $1"#,
        )
        .bind(alert)
        .fetch_one(network.pool())
        .await?;
        assert!(is_resolved);
        for site in [berlin, region] {
            assert_eq!(
                network.history(site).await?,
                ["Operational", "Offline", "Operational"]
            );
        }
        Ok(())
    })
}

/// Issue #17026: a device that takes its status from a monitor shows, with its site, what that
/// monitor shows, whoever changes it; and nothing while no checked monitor speaks for it.
#[test]
fn a_device_and_its_site_show_what_their_monitor_shows() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(network) = Network::open().await? else {
            return Ok(());
        };
        let offline = network
            .first("MonitorStatus", r#""isOfflineState""#)
            .await?;
        let shows = |name: &str, status: Option<&str>| -> Shown {
            let status = status.map(str::to_string);
            let is_up = status.as_deref().map(|status| status != "Offline");
            let alert = (is_up == Some(false)).then(|| format!("Network site {name} is Offline"));
            (status.clone(), is_up, status, alert)
        };
        let manual = |name: &str| json!({ "name": name, "monitorType": "Manual" });

        // A status given by hand, and taken away again.
        let monitor = network.create("Monitor", manual("Printer")).await?;
        let device = network.backed_by("Printer", monitor).await?;
        let up = shows("Printer", Some("Operational"));
        let down = shows("Printer", Some("Offline"));
        let nothing = shows("Printer", None);
        assert_eq!(network.shown(device).await?, up, "created");
        let event = json!({ "monitorId": monitor, "monitorStatusId": offline });
        let event = network
            .create("MonitorStatusTimeline", event.clone())
            .await?;
        assert_eq!(network.shown(device).await?, down, "by hand");
        network.delete("MonitorStatusTimeline", event).await?;
        assert_eq!(network.shown(device).await?, up, "the event deleted");

        // A monitor that is not checked says nothing.
        let status = json!({ "currentMonitorStatusId": offline });
        network.update("Monitor", &[monitor], status).await?;
        assert_eq!(network.shown(device).await?, down, "written");
        for switch in ["disableActiveMonitoring", "isArchived"] {
            for (is_on, expected) in [(true, &nothing), (false, &down)] {
                let mut data = Map::new();
                data.insert(switch.to_string(), json!(is_on));
                network
                    .update("Monitor", &[monitor], Value::Object(data))
                    .await?;
                assert_eq!(&network.shown(device).await?, expected, "{switch} {is_on}");
            }
        }

        // Between its monitor and its probe, which has not polled it yet.
        let polled = json!({ "monitoringMethod": "Probe", "probeId": network.probe["probeId"] });
        network.update("NetworkDevice", &[device], polled).await?;
        assert_eq!(network.shown(device).await?, nothing, "polled");
        network
            .poll(&[device], "a device that is only pinged answers")
            .await?;
        let answers = (None, Some(true), Some("Operational".to_string()), None);
        assert_eq!(network.shown(device).await?, answers);
        let backed = json!({ "monitoringMethod": "Monitor" });
        network.update("NetworkDevice", &[device], backed).await?;
        assert_eq!(network.shown(device).await?, down, "backed again");
        network.delete("Monitor", monitor).await?;
        assert_eq!(network.shown(device).await?, nothing, "deleted");

        // Two monitors in one write.
        let mut monitors = Vec::new();
        let mut devices = Vec::new();
        for name in ["Camera", "Door"] {
            let monitor = network.create("Monitor", manual(name)).await?;
            devices.push((name, network.backed_by(name, monitor).await?));
            monitors.push(monitor);
        }
        let status = json!({ "currentMonitorStatusId": offline });
        network.update("Monitor", &monitors, status).await?;
        for (name, device) in devices {
            let down = shows(name, Some("Offline"));
            assert_eq!(network.shown(device).await?, down, "together");
        }

        // A check of the probe.
        let step = json!({ "monitorDestination": { "_type": "IP", "value": "10.40.0.9" } });
        let is_down = json!({ "checkOn": "Is Online", "filterType": "False" });
        let goes_offline = json!({ "changeMonitorStatus": true, "monitorStatusId": offline });
        let monitor = network
            .monitor("IP", "Scale", step, is_down, goes_offline)
            .await?;
        let probe = &network.probe["probeId"];
        sqlx::query(
            r#"INSERT INTO "MonitorProbe" ("projectId", "monitorId", "probeId", "isEnabled", "version")
               SELECT $1, $2, $3, TRUE, 1
               WHERE NOT EXISTS (SELECT 1 FROM "MonitorProbe" WHERE "monitorId" = $2 AND "probeId" = $3)"#,
        )
        .bind(network.project)
        .bind(monitor)
        .bind(Uuid::parse_str(probe.as_str().unwrap_or_default())?)
        .execute(network.pool())
        .await?;
        let device = network.backed_by("Scale", monitor).await?;
        let step: String = sqlx::query_scalar(
            r#"SELECT "monitorSteps" #>> '{value,monitorStepsInstanceArray,0,value,id}'
               FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .fetch_one(network.pool())
        .await?;
        let check = json!({
            "projectId": network.project, "monitorId": monitor, "monitorStepId": step,
            "probeId": probe, "isOnline": false, "failureCause": "It does not answer.",
            "monitoredAt": "2026-01-01T00:00:00.000Z",
        });
        let check = json!({ "probeMonitorResponse": check });
        network
            .post("/probe-ingest/probe/response/ingest", check)
            .await?;
        let down = shows("Scale", Some("Offline"));
        assert_eq!(network.shown(device).await?, down, "checked");

        // A status event that was left open: the daily sweep finds the monitor's real status.
        let monitor = network.create("Monitor", manual("Kiosk")).await?;
        let device = network.backed_by("Kiosk", monitor).await?;
        let up = shows("Kiosk", Some("Operational"));
        assert_eq!(network.shown(device).await?, up);
        sqlx::query(
            r#"INSERT INTO "MonitorStatusTimeline"
                 ("projectId", "monitorId", "monitorStatusId", "startsAt", "version")
               VALUES ($1, $2, $3, now(), 1)"#,
        )
        .bind(network.project)
        .bind(monitor)
        .bind(offline)
        .execute(network.pool())
        .await?;
        network.run("Monitor:KeepCurrentStateConsistent").await?;
        let down = shows("Kiosk", Some("Offline"));
        assert_eq!(network.shown(device).await?, down, "swept");
        Ok(())
    })
}
