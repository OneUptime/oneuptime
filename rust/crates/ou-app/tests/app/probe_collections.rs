//! What a probe reads of the hosts, vCenters, storage arrays and OpenStack clouds that it
//! collects: from the probe's own client over the server's route and its workers to the charts,
//! the inventory and the monitors.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use ou_app::features::Composition;
use ou_app::AppServer;
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{InteractionProps, UpdateBy};
use ou_domain_core::infra_jobs::openstack_usage::read_usage_projects;
use ou_probe::agentless::AgentlessCoordinator;
use ou_probe::client::ProbeApiClient;
use ou_probe::config::ProbeConfig;
use ou_probe::host::otlp::{build_host_otlp_metrics, HostLoadAverageSnapshot, HostMetricsSnapshot};
use ou_probe::host::{HostCollectionProtocol, HostCollectionReport, HostCollectionSummary};
use ou_probe::openstack::inventory::{
    build_openstack_instance_action_logs, to_instance_action_notification, to_nova_instance_action,
    to_nova_server, OpenStackComputeInventory,
};
use ou_probe::openstack::keystone::OpenStackCollectorMemory;
use ou_probe::openstack::otlp::{
    build_openstack_otlp_metrics, OpenStackServiceInventory, OpenStackServiceReading,
};
use ou_probe::openstack::transport::{
    OpenStackHttpRequest, OpenStackHttpResponse, OpenStackTransport, OpenStackTransportError,
};
use ou_probe::openstack::types::{
    OpenStackApiCheckResult, OpenStackApiServiceResult, OpenStackApiTokenResult,
    OpenStackCheckFault, OpenStackCheckReport, OpenStackCollectionJob, OpenStackCollectionOptions,
    OpenStackCollectionReport, OpenStackConnectionTestReport, OpenStackConnectionTestSummary,
    OpenStackCredential, OpenStackLifecycleRun, OpenStackLifecycleStepResult, OpenStackServiceType,
};
use ou_probe::openstack::{collect_openstack, OpenStackCollectorDeps};
use ou_probe::pending_work::ProbePendingWorkGate;
use ou_probe::server_busy::ServerBusyTracker;
use ou_probe::storage_array::otlp::StorageArrayOtlpResource;
use ou_probe::storage_array::types::StorageArrayCollectionReport;
use ou_probe::trusted_ca::TrustedCas;
use ou_probe::vmware::inventory::{
    VMwareDatacenter, VMwareDatastore, VMwareInventorySnapshot, VMwareVsanResults,
};
use ou_probe::vmware::otlp::build_vmware_otlp;
use ou_probe::vmware::problems::{VMwareProblem, VMwareProblemSeverity, VMwareProblemType};
use ou_probe::vmware::soap::{MoRef, VSphereAbout};
use ou_probe::vmware::VMwareCollectionReport;
use ou_testkit::TestClickHouseDatabase;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tempfile::TempDir;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::alerting_monitors::AlertingMonitors;
use crate::data_observability_agent::serve;
use crate::support::{
    compose, composition, image, mounted, on_a_stack_of_its_own, rows_once, Services, TestResult,
    LIMIT,
};

const ENCRYPTION_SECRET: &str = concat!("probe-collections-", "encryption-0123456789");
const CLUSTER_KEY: &str = concat!("probe-collections-", "cluster-0123456789");
/// The version of the settings that everything here is collected with.
const SETTINGS: i64 = 2;

/// What a project keeps its telemetry for, where nothing says otherwise.
const RETENTION_DAYS: i32 = 40;

/// The alerts of an OpenStack cloud that a status page stands on, as Recommendations makes them.
const RECOMMENDED: &str =
    include_str!("../../../ou-domain-core/src/network_inventory/openstack_status_pages.json");

/// Whole servers over databases of the test's own, and a project with a probe in its network.
struct Site {
    clickhouse: ClickHouseClient,
    pool: PgPool,
    project: Uuid,
    probe_id: Uuid,
    probe: ProbeApiClient,
    of_the_probe: ProbeConfig,
    monitors: AlertingMonitors,
    worker: Composition,
    _serving: JoinHandle<()>,
    _servers: Vec<AppServer>,
    _files: TempDir,
    _database: TestClickHouseDatabase,
    _services: Services,
}

impl Site {
    /// One server that does everything. `None` to skip.
    async fn open() -> TestResult<Option<Self>> {
        Self::of(&["all"]).await
    }

    /// A server of each of these roles. The probe talks to the first.
    async fn of(roles: &[&str]) -> TestResult<Option<Self>> {
        let Some(services) = Services::start().await? else {
            return Ok(None);
        };
        let tables = ["MetricItemV3", "LogItemV3", "ChangeEventV1", "MonitorLogV4"];
        let Some((database, clickhouse)) = fresh_clickhouse_tables(&tables).await? else {
            return Ok(None);
        };
        let pool = services.db.connect().await?;
        let (project, probe_id) = (Uuid::new_v4(), Uuid::new_v4());
        let key = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "Project"
                 ("_id", "version", "name", "slug", "defaultTelemetryRetentionInDays")
               VALUES ($1, 1, 'Office', $1::text, $2)"#,
        )
        .bind(project)
        .bind(RETENTION_DAYS)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Probe"
                 ("_id", "version", "projectId", "key", "name", "slug", "probeVersion", "isGlobalProbe")
               VALUES ($1, 1, $2, $3, 'Office', $1::text, '18.8.0', FALSE)"#,
        )
        .bind(probe_id)
        .bind(project)
        .bind(&key)
        .execute(&pool)
        .await?;

        let settings = [
            ("CLICKHOUSE_DATABASE", database.database()),
            ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
            ("ONEUPTIME_SECRET", CLUSTER_KEY),
        ];
        let files = image()?;
        let mut servers = Vec::new();
        for &role in roles {
            let env = services.env(&[&settings[..], &[("APP_ROLE", role)]].concat());
            let server = compose(&env, files.path(), Vec::new()).await?;
            mounted(&server).await?;
            servers.push(server);
        }
        let first = servers.first().ok_or("a server")?;
        let (url, serving) = serve(first.router.clone()).await?;
        let of_the_probe = EnvSource::from_pairs([
            ("ONEUPTIME_URL", url),
            ("PROBE_ID", probe_id.to_string()),
            ("PROBE_KEY", key),
        ]);
        let of_the_probe = ProbeConfig::from_env(&of_the_probe, None)?;
        Ok(Some(Self {
            clickhouse,
            project,
            probe_id,
            probe: ProbeApiClient::new(&of_the_probe)?,
            of_the_probe,
            monitors: AlertingMonitors::of(&pool, project).await?,
            worker: composition(&services, &settings).await?,
            pool,
            _serving: serving,
            _servers: servers,
            _files: files,
            _database: database,
            _services: services,
        }))
    }

    /// A record of the project's that its probe collects.
    async fn collected(&self, table: &str, columns: Value) -> TestResult<Uuid> {
        let collected = json!({
            "collectionProbeId": self.probe_id,
            "collectionSettingsVersion": SETTINGS,
        });
        self.insert(table, with(columns, collected)).await
    }

    /// A record of the project's.
    async fn insert(&self, table: &str, columns: Value) -> TestResult<Uuid> {
        let names = columns.as_object().into_iter().flat_map(Map::keys);
        let names: Vec<String> = names.map(|name| format!(r#""{name}""#)).collect();
        let names = names.join(", ");
        let sql = format!(
            r#"INSERT INTO "{table}" ("version", "projectId", {names})
               SELECT 1, $1, {names} FROM jsonb_populate_record(NULL::"{table}", $2)
               RETURNING "_id""#
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(self.project)
            .bind(columns)
            .fetch_one(&self.pool)
            .await?)
    }

    /// Waits until `sql`, which names the project `$1`, reads these rows from PostgreSQL.
    async fn holds(&self, sql: &str, expected: Value) -> TestResult {
        let sql = format!(r#"SELECT COALESCE(jsonb_agg(found), '[]') FROM ({sql}) AS found"#);
        let started = Instant::now();
        loop {
            let found: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(self.project)
                .fetch_one(&self.pool)
                .await?;
            if found == expected || started.elapsed() > LIMIT {
                assert_eq!(found, expected, "{sql}");
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// The recommended alert `template` of the cloud Berlin, and what its incidents need.
    async fn recommended(&self, template: &str) -> TestResult<Uuid> {
        let (online, alert_severity): (Uuid, Uuid) = sqlx::query_as(
            r#"SELECT status."_id", severity."_id" FROM "MonitorStatus" AS status
               JOIN "AlertSeverity" AS severity USING ("projectId") WHERE "projectId" = $1"#,
        )
        .bind(self.project)
        .fetch_one(&self.pool)
        .await?;
        let named = |name: &str, more: Value| {
            let slug = name.to_lowercase();
            with(
                json!({ "name": name, "slug": slug, "color": "#ef4444" }),
                more,
            )
        };
        let offline = named("Offline", json!({ "priority": 2, "isOfflineState": true }));
        let offline = self.insert("MonitorStatus", offline).await?;
        let severity = named("Critical", json!({ "order": 1 }));
        let severity = self.insert("IncidentSeverity", severity).await?;
        for (name, state) in [
            ("Identified", json!({ "order": 1, "isCreatedState": true })),
            ("Resolved", json!({ "order": 2, "isResolvedState": true })),
        ] {
            self.insert("IncidentState", named(name, state)).await?;
        }

        let catalog: Value = serde_json::from_str(RECOMMENDED)?;
        let templates = catalog["templates"].as_array().into_iter().flatten();
        let mut templates = templates.filter(|one| one["templateId"] == template);
        let template = templates.next().ok_or("no such template")?;
        let mut steps = template["monitorSteps"].to_string();
        for (placeholder, value) in [
            ("{{online}}", online.to_string()),
            ("{{offline}}", offline.to_string()),
            ("{{incidentSeverity}}", severity.to_string()),
            ("{{alertSeverity}}", alert_severity.to_string()),
            ("{{cloud}}", "Berlin".to_string()),
        ] {
            steps = steps.replace(placeholder, &value);
        }
        while steps.contains("{{id}}") {
            steps = steps.replacen("{{id}}", &Uuid::new_v4().to_string(), 1);
        }
        let steps: Value = serde_json::from_str(&steps)?;
        let monitor = json!({
            "name": template["name"], "slug": "recommended", "monitorType": "OpenStack",
            "currentMonitorStatusId": online, "monitorSteps": steps,
        });
        self.insert("Monitor", monitor).await
    }

    /// Waits for as many `readings` of `metric` since `since`, and has what was read since then
    /// hold for the last five minutes, as if nothing else had been read in them.
    async fn hold_for_five_minutes(
        &self,
        metric: &str,
        readings: usize,
        since: DateTime<Utc>,
    ) -> TestResult {
        let is_new = format!(
            "time >= fromUnixTimestamp64Milli({})",
            since.timestamp_millis()
        );
        let found = format!("SELECT value FROM MetricItemV3 WHERE name = '{metric}' AND {is_new}");
        rows_once(&self.clickhouse, &found, readings).await?;
        let forget = format!(
            "ALTER TABLE MetricItemV3Local DELETE WHERE NOT ({is_new}) SETTINGS mutations_sync = 1"
        );
        self.clickhouse.execute(&forget).await?;
        for minutes in 1..=5 {
            let earlier = format!(
                "INSERT INTO MetricItemV3Local SELECT * REPLACE ( \
                     time - toIntervalMinute({minutes}) AS time, \
                     createdAt - toIntervalMinute({minutes}) AS createdAt) \
                 FROM (SELECT * FROM MetricItemV3Local WHERE {is_new})"
            );
            self.clickhouse.execute(&earlier).await?;
        }
        Ok(())
    }

    /// The titles of the alerts that are open once `monitor` was judged.
    async fn alerts_of(&self, monitor: Uuid) -> TestResult<Vec<String>> {
        self.monitors.judge(monitor, &self.worker).await
    }
}

/// Runs `test` with a server of each of these roles.
fn with_servers<F, Fut>(roles: &'static [&'static str], test: F) -> TestResult
where
    F: FnOnce(Site) -> Fut + Send + 'static,
    Fut: Future<Output = TestResult>,
{
    on_a_stack_of_its_own(move || async move {
        match Site::of(roles).await? {
            Some(site) => test(site).await,
            None => Ok(()),
        }
    })
}

fn with(mut value: Value, more: Value) -> Value {
    if let (Some(value), Value::Object(more)) = (value.as_object_mut(), more) {
        value.extend(more);
    }
    value
}

/// What a monitor's step reads that asks for the highest value of `metric` in the last quarter of
/// an hour, of what `of` says.
fn highest(metric: &str, of: Value) -> Value {
    let query = json!({
        "metricAliasData": { "metricVariable": "a" },
        "metricQueryData": { "filterData": {
            "metricName": metric, "attributes": {}, "aggegationType": "Max",
        } },
    });
    let read = json!({
        "rollingTime": "Past 15 Minutes",
        "metricViewConfig": { "queryConfigs": [query], "formulaConfigs": [] },
    });
    with(of, read)
}

fn at_least(value: f64) -> Value {
    json!({
        "checkOn": "Metric Value",
        "filterType": "Greater Than Or Equal To",
        "value": value,
        "metricMonitorOptions": { "metricAlias": "a", "metricAggregationType": "Maximum Value" },
    })
}

fn less_than(value: f64) -> Value {
    with(at_least(value), json!({ "filterType": "Less Than" }))
}

fn now() -> String {
    seconds_ago(0)
}

fn seconds_ago(seconds: i64) -> String {
    let at = Utc::now() - TimeDelta::seconds(seconds);
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// What a probe reads of a host without an agent is in the charts, on the host's page and with
/// its monitors, under the name that the host has in OneUptime (#17882). The project's rules and
/// retention hold for it, and its metrics are among the project's (#18216).
#[test]
fn a_hosts_readings_are_in_its_charts_on_its_page_and_with_its_monitors() -> TestResult {
    with_servers(&["all"], a_hosts_readings)
}

/// The same where one process takes the report and another works the queues (#18216).
#[test]
fn a_hosts_readings_are_stored_alike_by_a_critical_worker_of_its_own() -> TestResult {
    with_servers(&["ingest", "critical-worker"], a_hosts_readings)
}

async fn a_hosts_readings(site: Site) -> TestResult {
    let host = json!({
        "name": "web-1", "slug": "web-1", "hostIdentifier": "web-1", "collectionMethod": "Probe",
    });
    let host = site.collected("Host", host).await?;
    let load = "system.cpu.load_average.15m";
    let step = highest(load, json!({ "hostIdentifier": "web-1" }));
    let monitors = &site.monitors;
    let monitor = monitors.add("High load", "Host", ("hostMonitor", step), at_least(8.0));
    let monitor = monitor.await?;
    assert!(site.alerts_of(monitor).await?.is_empty());
    let rule = json!({
        "name": "No load of a minute", "ruleType": "Drop", "filters": [{
            "checkOn": "Metric Name", "conditionType": "Equal To",
            "value": "system.cpu.load_average.1m",
        }],
    });
    site.insert("MetricPipelineRule", rule).await?;

    let read = HostMetricsSnapshot {
        host_identifier: "192.0.2.10".to_string(),
        collected_at_ms: Utc::now().timestamp_millis(),
        protocol: HostCollectionProtocol::Ssh,
        os_type: Some("linux".to_string()),
        os_description: None,
        os_version: None,
        arch: None,
        ip_addresses: Vec::new(),
        cpu_cores: Some(4.0),
        cpu_utilization: None,
        memory: None,
        swap: None,
        load_average: Some(HostLoadAverageSnapshot {
            m1: 9.0,
            m5: None,
            m15: Some(8.5),
        }),
        uptime_seconds: None,
        filesystems: Vec::new(),
        network_interfaces: Vec::new(),
        disks: Vec::new(),
        process_counts_by_status: BTreeMap::from([("running".to_string(), 3)]),
        processes: Vec::new(),
        systemd_units: Vec::new(),
        windows_services: Vec::new(),
        hardware_metrics: Vec::new(),
        extra_resource_attributes: BTreeMap::new(),
    };
    let report = HostCollectionReport {
        host_id: host.to_string(),
        settings_version: SETTINGS,
        succeeded: true,
        collected_at: now(),
        duration_ms: 40,
        resource_metrics: Some(build_host_otlp_metrics(&read).resource_metrics),
        summary: Some(HostCollectionSummary {
            os_type: Some("linux".to_string()),
            ip_addresses: Some(vec!["192.0.2.10".to_string()]),
            ..HostCollectionSummary::default()
        }),
        error_code: None,
        error_message: None,
        presented_identity: None,
    };
    let report = serde_json::to_value(report)?;
    site.probe.ingest_host_collection(report).await?;

    let points = "SELECT name, value, attributes['resource.host.name'] AS host, \
                         toInt32(dateDiff('day', createdAt, retentionDate)) AS days \
                  FROM MetricItemV3 WHERE name LIKE 'system.cpu.load_average%'";
    assert_eq!(
        rows_once(&site.clickhouse, points, 1).await?,
        [json!({ "name": load, "value": 8.5, "host": "web-1", "days": RETENTION_DAYS })]
    );
    let page = r#"SELECT "hostIdentifier" AS "host", "collectionStatus" AS "collection",
                         "osType" AS "os", "hostIpAddresses" AS "addresses", "cpuCores" AS "cores",
                         "processCount" AS "processes", "latestLoadAverage15m" AS "load"
                  FROM "Host" WHERE "projectId" = $1"#;
    let expected = json!([{
        "host": "web-1", "collection": "Succeeded", "os": "linux", "addresses": "192.0.2.10",
        "cores": 4, "processes": 3, "load": 8.5,
    }]);
    site.holds(page, expected).await?;
    let known = r#"SELECT "name" FROM "MetricType"
                   WHERE "projectId" = $1 AND "name" LIKE 'system.cpu.load_average%'"#;
    site.holds(known, json!([{ "name": load }])).await?;
    assert_eq!(site.alerts_of(monitor).await?, ["High load"]);
    Ok(())
}

/// What a probe reads of a vCenter is in the charts, in the vCenter's inventory and with its
/// monitors (#17882).
#[test]
fn a_vcenters_readings_are_in_its_charts_its_inventory_and_with_its_monitors() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(site) = Site::open().await? else {
            return Ok(());
        };
        let vcenter = json!({
            "name": "Frankfurt", "slug": "frankfurt", "collectionMethod": "Probe",
            "vcenterUrl": "https://vcenter.example.com",
        });
        let vcenter = site.collected("VMwareVCenter", vcenter).await?;
        let full = "vcenter.datastore.disk.utilization";
        let of = json!({
            "vcenterIdentifier": "Frankfurt", "resourceFilters": { "datastoreName": "ssd-1" },
        });
        let step = ("vmwareMonitor", highest(full, of));
        let monitors = &site.monitors;
        let monitor = monitors.add("Datastore is full", "VMware", step, at_least(75.0));
        let monitor = monitor.await?;
        assert!(site.alerts_of(monitor).await?.is_empty());

        let mo_ref = |kind: &str, value: &str| MoRef {
            kind: kind.to_string(),
            value: value.to_string(),
        };
        let read = VMwareInventorySnapshot {
            about: VSphereAbout::default(),
            datacenters: vec![VMwareDatacenter {
                mo_ref: mo_ref("Datacenter", "datacenter-2"),
                name: "FRA".to_string(),
                datastores: vec![VMwareDatastore {
                    mo_ref: mo_ref("Datastore", "datastore-11"),
                    name: "ssd-1".to_string(),
                    capacity: Some(1000.0),
                    free_space: Some(250.0),
                    overall_status: Some("yellow".to_string()),
                }],
                computes: BTreeMap::new(),
                hosts: BTreeMap::new(),
                resource_pools: BTreeMap::new(),
                vms: BTreeMap::new(),
                host_perf: BTreeMap::new(),
                vm_perf: BTreeMap::new(),
                host_swap_rates: BTreeMap::new(),
                vm_swap_rates: BTreeMap::new(),
                vsan: VMwareVsanResults::default(),
                problems: Some(BTreeMap::from([(
                    "datastore-11".to_string(),
                    vec![VMwareProblem {
                        problem_type: VMwareProblemType::Alarm,
                        severity: VMwareProblemSeverity::Warning,
                        name: "Datastore usage on disk".to_string(),
                        system_name: Some("alarm.DatastoreDiskUsageAlarm".to_string()),
                        started_at: DateTime::from_timestamp(1_800_000_000, 0),
                        is_acknowledged: true,
                    }],
                )])),
            }],
            counter_names: HashMap::new(),
            collected_at: Utc::now(),
            warnings: Vec::new(),
        };
        let report = VMwareCollectionReport {
            vmware_vcenter_id: vcenter.to_string(),
            settings_version: SETTINGS,
            collected_at: now(),
            status: "Succeeded".to_string(),
            error_code: None,
            error_message: None,
            presented_certificate: None,
            summary: None,
            duration_in_ms: 900,
            resource_metrics: Some(build_vmware_otlp(&read, "18.8.0").resource_metrics),
        };
        let report = serde_json::to_value(report)?;
        site.probe.ingest_vmware_collection(report).await?;

        let points = format!(
            "SELECT value, attributes['resource.vmware.vcenter.name'] AS vcenter FROM MetricItemV3 WHERE name = '{full}'"
        );
        assert_eq!(
            rows_once(&site.clickhouse, &points, 1).await?,
            [json!({ "value": 75, "vcenter": "Frankfurt" })]
        );
        let inventory = r#"SELECT "kind", "name", "latestDiskPercent" AS "full"
                           FROM "VMwareResource" WHERE "projectId" = $1 ORDER BY "kind""#;
        let expected = json!([
            { "kind": "Datacenter", "name": "FRA", "full": 75 },
            { "kind": "Datastore", "name": "ssd-1", "full": 75 },
        ]);
        site.holds(inventory, expected).await?;
        // What vCenter itself reports as wrong on it (#21623).
        let problems = r#"SELECT "criticalProblemCount" AS "critical",
                                 "warningProblemCount" AS "warnings", "problems"
                          FROM "VMwareResource" WHERE "projectId" = $1 AND "kind" = 'Datastore'"#;
        let expected = json!([{ "critical": 0, "warnings": 1, "problems": [{
            "type": "alarm", "severity": "warning", "name": "Datastore usage on disk",
            "startedAt": "2027-01-15T08:00:00.000Z", "isAcknowledged": true,
            "systemName": "alarm.DatastoreDiskUsageAlarm",
        }] }]);
        site.holds(problems, expected).await?;
        let collection =
            r#"SELECT "name", "collectionStatus" FROM "VMwareVCenter" WHERE "projectId" = $1"#;
        let expected = json!([{ "name": "Frankfurt", "collectionStatus": "Succeeded" }]);
        site.holds(collection, expected).await?;
        assert_eq!(site.alerts_of(monitor).await?, ["Datastore is full"]);
        Ok(())
    })
}

/// What a probe reads of the storage arrays at an address makes them known, with what they hold,
/// and is in the charts and with the monitors (#17882).
#[test]
fn a_storage_arrays_readings_are_in_its_charts_its_inventory_and_with_its_monitors() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(site) = Site::open().await? else {
            return Ok(());
        };
        let connection = json!({
            "name": "Unisphere", "storageSystem": "dell.powermax",
            "address": "https://unisphere.example.com", "username": "monitoring",
        });
        let connection = site.collected("StorageArrayConnection", connection).await?;

        let array = "000197900123";
        let full = "powermax_array_capacity_used_percent";
        let mut read = StorageArrayOtlpResource::new(
            &[("dell.powermax.symmetrix_id", array)],
            Utc::now().timestamp_millis(),
        );
        let info = [("symmetrix_id", array), ("microcode", "6079.175.0")];
        read.gauge("powermax_array_info", Some(1.0), &info, None);
        read.gauge(full, Some(97.0), &[], None);
        let volume = [("volume", "000A1"), ("volume_name", "orders")];
        read.gauge("powermax_volume_info", Some(1.0), &volume, None);
        let report = StorageArrayCollectionReport {
            storage_array_connection_id: connection.to_string(),
            settings_version: SETTINGS,
            collected_at: now(),
            status: "Succeeded".to_string(),
            error_code: None,
            error_message: None,
            presented_certificate: None,
            summary: None,
            resource_metrics: Some(vec![read.build("18.8.0")]),
            duration_in_ms: 900,
        };
        let report = serde_json::to_value(report)?;
        site.probe.ingest_storage_array_collection(report).await?;

        let points = format!(
            "SELECT value, attributes['resource.storage.array.name'] AS array, attributes['resource.storage.system'] AS system \
             FROM MetricItemV3 WHERE name = '{full}'"
        );
        assert_eq!(
            rows_once(&site.clickhouse, &points, 1).await?,
            [json!({ "value": 97, "array": array, "system": "dell.powermax" })]
        );
        let arrays = r#"SELECT "name", "storageSystem" AS "system", "systemId" AS "id",
                               "capacityUsedPercent" AS "full"
                        FROM "StorageArray" WHERE "projectId" = $1"#;
        let expected =
            json!([{ "name": array, "system": "dell.powermax", "id": array, "full": 97 }]);
        site.holds(arrays, expected).await?;
        let volumes = r#"SELECT "kind", "name" FROM "StorageArrayResource" WHERE "projectId" = $1"#;
        let expected = json!([{ "kind": "Volume", "name": "orders (000A1)" }]);
        site.holds(volumes, expected).await?;

        let of = json!({
            "arrayIdentifier": array, "storageSystem": "dell.powermax", "resourceFilters": {},
        });
        let step = ("storageArrayMonitor", highest(full, of));
        let monitors = &site.monitors;
        let monitor = monitors.add("Array is full", "Storage Array", step, at_least(95.0));
        assert_eq!(site.alerts_of(monitor.await?).await?, ["Array is full"]);
        Ok(())
    })
}

/// What a probe reads of an OpenStack cloud is in the charts, in the cloud's inventory and with its
/// monitors, and what happened to its instances is in its logs, on its feed, among the changes and
/// with its monitors too (#17882).
#[test]
fn a_clouds_readings_and_events_are_on_its_pages_and_with_its_monitors() -> TestResult {
    with_servers(&["all"], a_clouds_readings_and_events)
}

/// The same where one process takes the report and another works the queues (#18216).
#[test]
fn a_clouds_readings_and_events_are_stored_alike_by_a_worker_of_its_own() -> TestResult {
    with_servers(&["ingest", "worker"], a_clouds_readings_and_events)
}

async fn a_clouds_readings_and_events(site: Site) -> TestResult {
    let cloud = json!({
        "name": "Berlin", "slug": "berlin", "collectionMethod": "Probe",
    });
    let cloud = site.collected("OpenStackCloud", cloud).await?;
    let status = "openstack_nova_server_status";
    let of = json!({ "cloudIdentifier": "Berlin", "resourceFilters": {} });
    let step = ("openstackMonitor", highest(status, of));
    let monitors = &site.monitors;
    // Nova's code of an instance that failed.
    let failed = monitors.add("Instance failed", "OpenStack", step, at_least(4.0));
    let failed = failed.await?;
    let step = json!({
        "attributes": { "openstack.event.failure": "scheduling" },
        "body": "", "severityTexts": [], "telemetryServiceIds": [], "lastXSecondsOfLogs": 900,
    });
    let any = json!({ "checkOn": "Log Count", "filterType": "Greater Than", "value": 0 });
    let no_room = monitors.add("No room", "Logs", ("logMonitor", step), any);
    let no_room = no_room.await?;
    for monitor in [failed, no_room] {
        assert!(site.alerts_of(monitor).await?.is_empty());
    }

    let instance = "11111111-2222-4333-8444-555555555555";
    let at = Utc::now().format("%Y-%m-%dT%H:%M:%S.000000").to_string();
    let server = to_nova_server(&json!({
        "id": instance, "name": "web-1", "status": "ERROR", "updated": at,
        "tenant_id": "0123456789abcdef0123456789abcdef",
    }));
    let server = server.ok_or("a server")?;
    let action = to_nova_instance_action(&json!({
        "action": "create", "request_id": "req-1", "message": "Error", "updated_at": at,
    }));
    let event = to_instance_action_notification(
        &server,
        &action.ok_or("an action")?,
        None,
        Some("No valid host was found."),
        true,
    );
    let now_ms = Utc::now().timestamp_millis();
    let read = OpenStackServiceReading {
        service: OpenStackServiceType::Compute,
        region_name: "RegionOne".to_string(),
        inventory: Some(OpenStackServiceInventory::Compute(
            OpenStackComputeInventory {
                servers: Some(vec![server]),
                ..OpenStackComputeInventory::default()
            },
        )),
        api_up: Some(true),
        answered: true,
        observed_at_ms: now_ms,
        duration_in_ms: 12,
        refresh_cycle_in_minutes: None,
        does_not_vouch_for_rows: false,
    };
    let events = [("RegionOne".to_string(), vec![event])];
    let events = build_openstack_instance_action_logs(&events, "18.8.0", now_ms);
    let read = build_openstack_otlp_metrics(&[read], "18.8.0", None);
    let report = OpenStackCollectionReport {
        open_stack_cloud_id: cloud.to_string(),
        settings_version: SETTINGS,
        collected_at: now(),
        status: "Succeeded".to_string(),
        error_code: None,
        error_message: None,
        presented_certificate: None,
        summary: None,
        resource_metrics: Some(read.resource_metrics),
        resource_logs: Some(events),
        duration_in_ms: 900,
    };
    site.probe.ingest_openstack_collection(report).await?;

    let points = format!(
        "SELECT value, attributes['resource.openstack.cloud.name'] AS cloud, attributes['openstack.region.name'] AS region \
         FROM MetricItemV3 WHERE name = '{status}'"
    );
    assert_eq!(
        rows_once(&site.clickhouse, &points, 1).await?,
        [json!({ "value": 4, "cloud": "Berlin", "region": "RegionOne" })]
    );
    let logs =
        "SELECT severityText AS severity, attributes['resource.openstack.cloud.name'] AS cloud, \
                attributes['openstack.event.type'] AS event, \
                toInt32(dateDiff('day', createdAt, retentionDate)) AS days FROM LogItemV3";
    assert_eq!(
        rows_once(&site.clickhouse, logs, 1).await?,
        [json!({
            "severity": "Error", "cloud": "Berlin", "event": "instance.create.error",
            "days": RETENTION_DAYS,
        })]
    );
    let changes =
        "SELECT attributes['oneuptime.cloud.resource_name'] AS instance FROM ChangeEventV1";
    assert_eq!(
        rows_once(&site.clickhouse, changes, 1).await?,
        [json!({ "instance": "web-1" })]
    );
    let instances = r#"SELECT "externalId" AS "id", "name", "regionName" AS "region", "status"
                       FROM "OpenStackResource" WHERE "projectId" = $1 AND "kind" = 'Instance'"#;
    let expected = json!([
        { "id": instance, "name": "web-1", "region": "RegionOne", "status": "ERROR" },
    ]);
    site.holds(instances, expected).await?;
    let feed = r#"SELECT "openStackCloudFeedEventType" AS "event"
                  FROM "OpenStackCloudFeed"
                  WHERE "projectId" = $1 AND "feedInfoInMarkdown" LIKE '%web-1%'"#;
    site.holds(feed, json!([{ "event": "LifecycleEvent" }]))
        .await?;
    assert_eq!(site.alerts_of(failed).await?, ["Instance failed"]);
    assert_eq!(site.alerts_of(no_room).await?, ["No room"]);
    Ok(())
}

/// A cloud's regions as its catalog lists them, each with the address of its CloudKitty and what
/// that rated the project "Shop" in every month.
#[derive(Debug, Clone)]
struct RatedCloud(Vec<(&'static str, &'static str, f64)>);

#[async_trait::async_trait]
impl OpenStackTransport for RatedCloud {
    async fn send(
        &self,
        request: OpenStackHttpRequest,
    ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
        let Self(regions) = self;
        let asked = |(_, address, _): &&(&str, &str, f64)| request.url.starts_with(address);
        let body = if request.url.ends_with("/auth/tokens") {
            let endpoints = regions.iter().map(|(region, address, _)| {
                json!({ "interface": "public", "region_id": region, "url": address })
            });
            let endpoints: Vec<Value> = endpoints.collect();
            json!({ "token": {
                "expires_at": "2099-01-01T00:00:00.000000Z",
                "catalog": [{ "type": "rating", "name": "cloudkitty", "endpoints": endpoints }],
            } })
        } else if let Some((_, _, rate)) = regions.iter().find(asked) {
            json!({ "total": 1, "columns": ["project_id", "rate"], "results": [["shop", rate]] })
        } else {
            json!({ "projects": [{ "id": "shop", "name": "Shop", "enabled": true }] })
        };
        let header = |name: &str, value: &str| (name.to_string(), vec![value.to_string()]);
        Ok(OpenStackHttpResponse {
            status: 200,
            headers: BTreeMap::from([
                header("content-type", "application/json"),
                header("x-subject-token", "a-token"),
            ]),
            body: body.to_string(),
        })
    }
}

/// What a probe that was just started reports of `cloud`, whose regions it reads in the order the
/// catalog lists them.
async fn collected_of(cloud: Uuid, rated: &RatedCloud) -> OpenStackCollectionReport {
    let transport = Arc::new(rated.clone());
    let memory = Arc::new(OpenStackCollectorMemory::new());
    let deps = OpenStackCollectorDeps {
        resolve: Arc::new(|_| Box::pin(async { Ok(vec![IpAddr::from([10, 0, 0, 1])]) })),
        create_transport: Arc::new(move |_, _| transport.clone()),
        ..OpenStackCollectorDeps::live(memory, TrustedCas::default(), "18.8.0".to_string())
    };
    let RatedCloud(regions) = rated;
    let job = OpenStackCollectionJob {
        open_stack_cloud_id: cloud.to_string(),
        cloud_name: "Berlin".to_string(),
        auth_url: "https://keystone.cloud.test:5000/v3".to_string(),
        credential: OpenStackCredential::ApplicationCredential {
            id: "probe".to_string(),
            secret: "a-secret".to_string(),
        },
        regions: regions
            .iter()
            .map(|(name, _, _)| (*name).to_string())
            .collect(),
        endpoint_interface: "public".to_string(),
        trusted_certificate_fingerprints: Vec::new(),
        collection_interval_in_minutes: 1,
        settings_version: SETTINGS,
        options: OpenStackCollectionOptions::default(),
    };
    collect_openstack(&job, &deps).await
}

/// A project is counted what its cloud's CloudKittys rated it. One that the catalog lists for
/// several regions counts once, whichever region answers first and whatever an earlier probe
/// reported it for; those of two regions add up (#18757).
#[test]
fn a_cloudkitty_of_several_regions_counts_once_for_a_project() -> TestResult {
    with_servers(&["all"], |site| async move {
        let cloud = json!({ "name": "Berlin", "slug": "berlin", "collectionMethod": "Probe" });
        let cloud = site.collected("OpenStackCloud", cloud).await?;
        let (shared, own) = (
            "https://rating.cloud.test:8889",
            "https://rating-two.cloud.test:8889",
        );
        for (regions, expected) in [
            // What an earlier probe reported said nothing of the other region: it was kept for
            // each of the two that ever answered first.
            (vec![("RegionOne", shared, 100.0)], 100.0),
            (vec![("RegionTwo", shared, 100.0)], 200.0),
            (
                vec![("RegionOne", shared, 110.0), ("RegionTwo", shared, 110.0)],
                110.0,
            ),
            (
                vec![("RegionTwo", shared, 120.0), ("RegionOne", shared, 120.0)],
                120.0,
            ),
            (
                vec![("RegionOne", shared, 130.0), ("RegionTwo", own, 40.0)],
                170.0,
            ),
        ] {
            let rated = RatedCloud(regions);
            let report = collected_of(cloud, &rated).await;
            site.probe.ingest_openstack_collection(report).await?;
            let started = Instant::now();
            loop {
                let (projects, _) = read_usage_projects(&site.pool, site.project, cloud).await?;
                let months = projects.iter().flat_map(|project| project.rated.entries());
                let totals: Vec<f64> = months.map(|(_, month)| month.total).collect();
                // This month and last.
                if totals == [expected; 2] || started.elapsed() > LIMIT {
                    assert_eq!(totals, [expected; 2], "{rated:?}");
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        Ok(())
    })
}

/// What a probe's checks of an OpenStack cloud find is on the cloud's Checks page, in its charts
/// and with its monitors. The last run of the lifecycle check is said again with each report, as
/// it runs every half hour (#17883).
#[test]
fn what_a_clouds_checks_find_is_on_its_page_in_its_charts_and_with_its_monitors() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(site) = Site::open().await? else {
            return Ok(());
        };
        let cloud = json!({
            "name": "Berlin", "slug": "berlin", "collectionMethod": "Probe",
        });
        let cloud = site.collected("OpenStackCloud", cloud).await?;
        let check: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "OpenStackCloudCheck" ("version", "projectId", "openStackCloudId",
                   "settingsVersion", "isApiCheckEnabled", "isLifecycleCheckEnabled")
               VALUES (1, $1, $2, $3, TRUE, TRUE) RETURNING "_id""#,
        )
        .bind(site.project)
        .bind(cloud)
        .bind(i32::try_from(SETTINGS)?)
        .fetch_one(&site.pool)
        .await?;
        let mut monitors = Vec::new();
        for (name, metric) in [
            ("No instance starts", "openstack_check_lifecycle_success"),
            ("Nova does not answer", "openstack_check_api_success"),
        ] {
            let of = json!({ "cloudIdentifier": "Berlin", "resourceFilters": {} });
            let step = ("openstackMonitor", highest(metric, of));
            let monitor = site.monitors.add(name, "OpenStack", step, less_than(1.0));
            let monitor = monitor.await?;
            assert!(site.alerts_of(monitor).await?.is_empty());
            monitors.push((name, monitor));
        }

        let fault = OpenStackCheckFault {
            source: "nova".to_string(),
            code: Some(500),
            message: "No valid host was found.".to_string(),
        };
        let run = OpenStackLifecycleRun {
            run_id: "20261225t093000-1a2b3c".to_string(),
            region_name: "RegionOne".to_string(),
            started_at: seconds_ago(120),
            finished_at: seconds_ago(60),
            status: "Failed".to_string(),
            failed_step: Some("server_active".to_string()),
            fault: Some(fault.clone()),
            message: None,
            steps: vec![OpenStackLifecycleStepResult {
                step: "server_active".to_string(),
                status: "Failed".to_string(),
                duration_in_ms: 41_000,
                fault: Some(fault),
                trace_id: None,
            }],
            phases: BTreeMap::from([("boot".to_string(), "Failed".to_string())]),
            janitor: None,
            leftover_count: 0,
            verified_project_id: Some("p-1".to_string()),
            verified_project_name: Some("oneuptime".to_string()),
            trace_id: None,
            request_count: 12,
            write_count: 2,
            warnings: Vec::new(),
        };
        let started = OpenStackCheckReport {
            open_stack_cloud_check_id: check.to_string(),
            settings_version: SETTINGS,
            kind: "lifecycle".to_string(),
            api: None,
            lifecycle: Some(vec![run]),
        };
        let asked = OpenStackCheckReport {
            open_stack_cloud_check_id: check.to_string(),
            settings_version: SETTINGS,
            kind: "api".to_string(),
            api: Some(OpenStackApiCheckResult {
                started_at: now(),
                duration_in_ms: 1_400,
                region_names: vec!["RegionOne".to_string()],
                token: OpenStackApiTokenResult {
                    status: "Passed".to_string(),
                    duration_in_ms: 300,
                    error_code: None,
                    message: None,
                },
                services: vec![OpenStackApiServiceResult {
                    region_name: "RegionOne".to_string(),
                    service_type: "compute".to_string(),
                    service_name: "nova".to_string(),
                    read: "GET /servers?limit=1".to_string(),
                    outcome: "Failing".to_string(),
                    status: Some(503),
                    duration_in_ms: 1_000,
                    message: None,
                }],
                certificates: Vec::new(),
                warnings: Vec::new(),
            }),
            lifecycle: None,
        };
        let page = r#"SELECT "lifecycleRecords" #>> '{RegionOne,lastVerdict,fault,message}' AS "met",
                             "pinnedLifecycleProjectId" AS "project",
                             "apiCheckResult" #>> '{services,0,outcome}' AS "nova"
                      FROM "OpenStackCloudCheck" WHERE "projectId" = $1"#;
        for (report, nova) in [(started, Value::Null), (asked, json!("Failing"))] {
            let report = serde_json::to_value(report)?;
            site.probe.ingest_openstack_checks_report(report).await?;
            let expected = json!([
                { "met": "No valid host was found.", "project": "p-1", "nova": nova },
            ]);
            site.holds(page, expected).await?;
        }

        let points = "SELECT value, attributes['resource.openstack.cloud.name'] AS cloud, \
                      attributes['openstack.region.name'] AS region FROM MetricItemV3 WHERE name = ";
        let reading = json!({ "value": 0, "cloud": "Berlin", "region": "RegionOne" });
        for (metric, times) in [
            ("openstack_check_api_success", 1),
            ("openstack_check_lifecycle_success", 2),
        ] {
            let points = format!("{points}'{metric}'");
            let found = rows_once(&site.clickhouse, &points, times).await?;
            assert_eq!(found, vec![reading.clone(); times], "{metric}");
        }
        // Its checks go on when nothing collects the cloud any more: they do not say that it is
        // heard from.
        let seen = r#"SELECT "lastSeenAt" AS "at" FROM "OpenStackCloud" WHERE "projectId" = $1"#;
        site.holds(seen, json!([{ "at": null }])).await?;
        for (name, monitor) in monitors {
            assert_eq!(site.alerts_of(monitor).await?, [name]);
        }
        Ok(())
    })
}

/// While Keystone issues a cloud's probe no token, "Token Issue Failing" has an incident for each
/// region that says why, and closes it with the next token. The checks are of every region, as
/// they are when nobody names some, and a probe knows those only by the catalog that comes with a
/// token: a report without one names none (#18685).
#[test]
fn a_cloud_that_issues_no_token_has_an_incident_for_each_region() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(site) = Site::open().await? else {
            return Ok(());
        };
        let cloud = json!({
            "name": "Berlin", "slug": "berlin", "collectionMethod": "Probe",
        });
        let cloud = site.collected("OpenStackCloud", cloud).await?;
        let check = json!({
            "openStackCloudId": cloud, "settingsVersion": SETTINGS, "isApiCheckEnabled": true,
        });
        let check = site.insert("OpenStackCloudCheck", check).await?;
        let monitor = site.recommended("openstack-token-issue-failing").await?;
        let incidents = r#"SELECT incident."seriesLabels" ->> 'openstack.region.name' AS "region",
                                  state."name" AS "state",
                                  incident."description" LIKE '%Keystone said: The database is gone%' AS "saysWhy"
                           FROM "Incident" AS incident
                           JOIN "IncidentState" AS state
                             ON state."_id" = incident."currentIncidentStateId"
                           WHERE incident."projectId" = $1 ORDER BY 1"#;
        let every_region = ["RegionOne", "RegionTwo"];
        let phases = [
            // Nobody knows a region yet: the incident is the cloud's.
            (false, 1, vec![("", "Identified")]),
            (true, 2, vec![("", "Resolved")]),
            (
                false,
                2,
                vec![
                    ("", "Resolved"),
                    ("RegionOne", "Identified"),
                    ("RegionTwo", "Identified"),
                ],
            ),
            (
                true,
                2,
                vec![
                    ("", "Resolved"),
                    ("RegionOne", "Resolved"),
                    ("RegionTwo", "Resolved"),
                ],
            ),
        ];
        for (is_issued, readings, expected) in phases {
            let since = Utc::now();
            let token = OpenStackApiTokenResult {
                status: if is_issued { "Passed" } else { "Failed" }.to_string(),
                duration_in_ms: 300,
                error_code: None,
                message: (!is_issued).then(|| "The database is gone".to_string()),
            };
            let regions = every_region.iter().filter(|_| is_issued);
            let report = OpenStackCheckReport {
                open_stack_cloud_check_id: check.to_string(),
                settings_version: SETTINGS,
                kind: "api".to_string(),
                api: Some(OpenStackApiCheckResult {
                    started_at: now(),
                    duration_in_ms: 300,
                    region_names: regions.map(ToString::to_string).collect(),
                    token,
                    services: Vec::new(),
                    certificates: Vec::new(),
                    warnings: Vec::new(),
                }),
                lifecycle: None,
            };
            let report = serde_json::to_value(report)?;
            site.probe.ingest_openstack_checks_report(report).await?;
            site.hold_for_five_minutes("openstack_check_token_success", readings, since)
                .await?;
            site.alerts_of(monitor).await?;
            let expected = expected.into_iter().map(
                |(region, state)| json!({ "region": region, "state": state, "saysWhy": true }),
            );
            site.holds(incidents, expected.collect()).await?;
        }
        Ok(())
    })
}

/// The API checks log in with the lifecycle check's credential while that check needs it. Once it is
/// off and has cleared up, they go on with the credential that the cloud is collected with, and the
/// project that the check had to itself can be deleted (#18754).
#[test]
fn the_api_checks_go_on_once_the_lifecycle_check_is_off() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(site) = Site::open().await? else {
            return Ok(());
        };
        let logs_in_as = |id: &str| {
            json!({
                "credentialKind": "applicationCredential", "applicationCredentialId": id,
                "credentialSecret": ou_crypto::encrypt("a-secret", ENCRYPTION_SECRET),
                "isCredentialSet": true,
            })
        };
        let cloud = json!({
            "name": "Berlin", "slug": "berlin", "collectionMethod": "Probe",
            "authUrl": "https://keystone.example.com:5000",
        });
        let cloud = with(cloud, logs_in_as("of-the-cloud"));
        let cloud = site.collected("OpenStackCloud", cloud).await?;
        let check = json!({
            "openStackCloudId": cloud, "settingsVersion": SETTINGS, "isApiCheckEnabled": true,
            "isLifecycleCheckEnabled": true, "lifecycleProjectName": "oneuptime-checks",
            "credentialBinding": {
                "endpointKey": "keystone.example.com:5000", "probeId": site.probe_id,
                "trustedCertificateFingerprints": [],
            },
            "osProfilerKey": ou_crypto::encrypt("a-key", ENCRYPTION_SECRET),
            "isOsProfilerKeySet": true,
        });
        let check = with(check, logs_in_as("of-the-check"));
        let check = site.insert("OpenStackCloudCheck", check).await?;
        // What the probe is handed of each kind once it is due: which credential goes with it,
        // and whether it is only to clear up.
        let handed_out = || async {
            sqlx::query(r#"UPDATE "OpenStackCloudCheck" SET "nextApiCheckAt" = NULL"#)
                .execute(&site.pool)
                .await?;
            let work = site.probe.fetch_openstack_checks_work(&[], &[]).await?;
            let of = |kind: &str| {
                let jobs = work[kind].as_array().into_iter().flatten();
                let jobs = jobs.map(|job| json!([job["credential"]["id"], job["isSweepOnly"]]));
                Value::from_iter(jobs)
            };
            let version = work["lifecycleChecks"][0]["settingsVersion"].clone();
            TestResult::Ok((of("apiChecks"), of("lifecycleChecks"), version))
        };
        let (api, lifecycle, _) = handed_out().await?;
        assert_eq!(api, json!([["of-the-check", null]]));
        assert_eq!(lifecycle, json!([["of-the-check", null]]));

        let table = find_table("OpenStackCloudCheck").ok_or("no such table")?;
        let off = json!({ "isLifecycleCheckEnabled": false });
        let off = off.as_object().cloned().unwrap_or_default();
        let off = UpdateBy::by_id(check, off, InteractionProps::root());
        site.worker.database.service().update_by(table, off).await?;
        let (api, lifecycle, version) = handed_out().await?;
        assert_eq!(api, json!([["of-the-check", null]]));
        assert_eq!(lifecycle, json!([["of-the-check", true]]));

        let clean = json!({
            "runId": "20261225t093000-1a2b3c", "regionName": "RegionOne", "status": "Swept",
            "startedAt": seconds_ago(3), "finishedAt": now(), "steps": [], "phases": {},
            "janitor": { "removed": [], "remainingCount": 0, "errors": [] },
            "leftoverCount": 0, "requestCount": 9, "writeCount": 0, "warnings": [],
        });
        let report = json!({
            "openStackCloudCheckId": check, "settingsVersion": version, "kind": "lifecycle",
            "lifecycle": [clean],
        });
        site.probe.ingest_openstack_checks_report(report).await?;
        let kept = r#"SELECT "credentialSecret" AS "credential", "osProfilerKey" AS "key",
                             "isSweepPending" AS "isClearingUp", "isApiCheckEnabled" AS "isApiOn"
                      FROM "OpenStackCloudCheck" WHERE "projectId" = $1"#;
        let expected = json!([
            { "credential": null, "key": null, "isClearingUp": false, "isApiOn": true },
        ]);
        site.holds(kept, expected).await?;
        let (api, lifecycle, _) = handed_out().await?;
        assert_eq!(api, json!([["of-the-cloud", null]]));
        assert_eq!(lifecycle, json!([]));
        Ok(())
    })
}

/// A test of a connection ends with what the probe found, whatever kind of record it is for
/// (#18021).
#[test]
fn a_connection_test_ends_with_what_the_probe_found() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(site) = Site::open().await? else {
            return Ok(());
        };
        // The probe never connects to its own machine, and says so of each of them.
        let its_own = "https://127.0.0.1:1";
        let secret = ou_crypto::encrypt("a-secret", ENCRYPTION_SECRET);
        let cloud = json!({
            "authUrl": its_own,
            "credentialKind": "applicationCredential",
            "applicationCredentialId": "reader",
            "credentialSecret": secret,
            "probeId": site.probe_id,
        });
        let tests = [
            (
                "HostConnectionTest",
                "ProtocolError",
                json!({
                    "protocol": "SSH", "address": "127.0.0.1", "port": 1,
                    "authMethod": "Password", "username": "reader", "password": secret,
                }),
            ),
            (
                "VMwareVCenterConnectionTest",
                "InvalidAddress",
                json!({
                    "vcenterUrl": its_own, "vcenterUsername": "reader", "vcenterPassword": secret,
                }),
            ),
            (
                "XcpNgConnectionTest",
                "InvalidAddress",
                json!({
                    "connectionType": "XenOrchestra", "address": its_own, "openMetricsSecret": secret,
                }),
            ),
            (
                "StorageArrayConnectionTest",
                "InvalidAddress",
                json!({ "address": its_own, "username": "reader", "password": secret }),
            ),
            (
                "OpenStackCloudConnectionTest",
                "InvalidAddress",
                cloud.clone(),
            ),
        ];
        for (table, _, columns) in &tests {
            let of_the_probe = json!({ "probeId": site.probe_id });
            site.insert(table, with(columns.clone(), of_the_probe))
                .await?;
        }

        let probe = AgentlessCoordinator::new(
            site.of_the_probe.clone(),
            site.probe.clone(),
            ProbePendingWorkGate::new(),
            ServerBusyTracker::new(),
        );
        let now = u64::try_from(Utc::now().timestamp_millis())?;
        assert_eq!(probe.poll_host_work_once(now).await?, 1);
        assert_eq!(probe.poll_vmware_work_once(now).await?, 1);
        assert_eq!(probe.poll_xcp_ng_work_once(now).await?, 1);
        assert_eq!(probe.poll_storage_array_work_once(now).await?, 1);
        assert_eq!(probe.poll_openstack_work_once(now).await?, 1);
        for (table, code, _) in tests {
            let ended = format!(
                r#"SELECT '{table}' AS "test", "status", "errorCode",
                          "completedAt" IS NOT NULL AS "hasEnded"
                   FROM "{table}" WHERE "projectId" = $1"#
            );
            let failed =
                json!([{ "test": table, "status": "Failed", "errorCode": code, "hasEnded": true }]);
            site.holds(&ended, failed).await?;
        }

        let test = site.insert("OpenStackCloudConnectionTest", cloud).await?;
        let handed_out = site.probe.fetch_openstack_work(&[]).await?;
        assert_eq!(
            handed_out["tests"][0]["openStackCloudConnectionTestId"],
            test.to_string(),
            "{handed_out}"
        );
        let found = OpenStackConnectionTestSummary {
            credential_kind: "applicationCredential".to_string(),
            project_name: Some("operations".to_string()),
            role_names: vec!["reader".to_string()],
            has_access_rules: false,
            is_unrestricted: false,
            can_probably_write: false,
            regions_in_catalog: vec!["RegionOne".to_string()],
            services_by_region: BTreeMap::new(),
            access_level: "Project".to_string(),
            reads: Vec::new(),
            warnings: Vec::new(),
        };
        let report = OpenStackConnectionTestReport {
            open_stack_cloud_connection_test_id: test.to_string(),
            status: "Succeeded".to_string(),
            error_code: None,
            error_message: None,
            presented_certificate: None,
            summary: Some(found),
            duration_in_ms: 900,
        };
        let report = serde_json::to_value(report)?;
        site.probe.ingest_openstack_test(report).await?;
        let succeeded = r#"SELECT "summary" -> 'regionsInCatalog' AS "regions", "errorCode"
            FROM "OpenStackCloudConnectionTest"
            WHERE "projectId" = $1 AND "status" = 'Succeeded'"#;
        let regions = json!([{ "regions": ["RegionOne"], "errorCode": null }]);
        site.holds(succeeded, regions).await
    })
}
