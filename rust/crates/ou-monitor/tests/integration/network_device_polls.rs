//! What a poll of a network device makes of the device and of the monitors that watch it. The
//! polls are those that a probe of release 18.8.0 reports, recorded from its own code.

use crate::complete_monitoring::{
    build_evaluator_and_store, seed_monitor, seed_probe_row, seed_project_fixture,
    single_criteria_steps, steps_of_template, SeededProject,
};
use crate::metric_list::list_of_metrics;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_core::network_import::details::iso;
use ou_domain_core::network_naming::plan_existing;
use ou_domain_core::network_sites::register_network_hooks;
use ou_domain_core::InMemoryCoreStore;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluator::PgMonitorEvaluator;
use ou_monitor::network_device_stale::{run_stale_poll_sweep, StalePollSweepSummary};
use ou_monitor::network_device_walk::process_network_device_poll;
use ou_monitor::receiving_coverage::ReceivingCoverage;
use ou_monitor::snmp_oid_list::oids_to_poll;
use ou_testkit::{TestClickHouseDatabase, TestPgDatabase};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

mod many_ports;
mod not_read;
mod ports;
mod readable_names;
mod sites;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

mod without_ping;

/// `polls`: what the probe of release 18.8.0 reports in each case, and `monitor`: the criteria
/// the dashboard gives a new Network Device monitor.
const NODE_PROBE: &str = include_str!("../fixtures/node_probe_device_polls.json");

/// Devices, with what the probe of release 18.8.0 reports of each and reads of it in a scan.
const NODE_DEVICES: &str = include_str!("../fixtures/node_device_identity.json");

/// Devices by what they answer that they are, each with the health template of its maker that
/// Node gives it, or none.
const NODE_HEALTH_DEVICES: &str =
    include_str!("../../../ou-network-events/tests/fixtures/node_vendor_health_devices.json");

/// The templates, as the server keeps them.
const HEALTH_TEMPLATES: &str =
    include_str!("../../../ou-network-events/src/vendor_health_templates.json");

/// A project with a probe that polls its network devices.
struct Network {
    _databases: (TestPgDatabase, TestClickHouseDatabase),
    pool: PgPool,
    clickhouse: ClickHouseClient,
    evaluator: PgMonitorEvaluator,
    store: Arc<InMemoryCoreStore>,
    seeded: SeededProject,
    probe: Uuid,
    node: Value,
}

/// A port as a walk lists it, with what else it says of it.
fn port(index: u32, name: &str, is_up: bool, more: Value) -> Value {
    let mut port = json!({
        "interfaceIndex": index, "name": name, "interfaceType": 6,
        "isAdministrativelyUp": true, "isOperationallyUp": is_up,
        "speedInBitsPerSecond": 1_000_000_000,
    });
    if let (Some(port), Value::Object(more)) = (port.as_object_mut(), more) {
        port.extend(more);
    }
    port
}

/// A poll of a device that lists these ports.
fn listing(network: &Network, ports: &[Value]) -> Value {
    let mut report = network.node["polls"]["SNMP and ping answer"].clone();
    report["snmpResponse"]["interfaces"] = json!(ports);
    report
}

fn port_is_down(port: &str) -> Value {
    json!({
        "checkOn": "SNMP Interface Is Down", "filterType": "True",
        "snmpMonitorOptions": { "interfaceName": port },
    })
}

impl Network {
    async fn open() -> Result<Option<Self>, TestError> {
        let Some((pg_database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let tables = ["MetricItemV3", "MonitorLogV4"];
        let Some((ch_database, clickhouse)) = fresh_clickhouse_tables(&tables).await? else {
            return Ok(None);
        };
        let seeded = seed_project_fixture(&pool).await?;
        let lock = Arc::new(LocalCacheBackend::new(100));
        let (evaluator, store) = build_evaluator_and_store(&pool, lock)?;
        let probe = seed_probe_row(&pool, seeded.project_id, "Office", "connected", false).await?;
        Ok(Some(Self {
            _databases: (pg_database, ch_database),
            evaluator: evaluator.with_clickhouse(clickhouse.clone()),
            pool,
            clickhouse,
            store,
            seeded,
            probe,
            node: serde_json::from_str(NODE_PROBE)?,
        }))
    }

    async fn device(&self) -> Result<Uuid, sqlx::Error> {
        let device = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "NetworkDevice"
                 ("_id", "version", "projectId", "probeId", "name", "slug", "hostname")
               VALUES ($1, 1, $2, $3, 'Edge 1', $1::text, '10.20.0.1')"#,
        )
        .bind(device)
        .bind(self.seeded.project_id)
        .bind(self.probe)
        .execute(&self.pool)
        .await?;
        Ok(device)
    }

    /// A monitor of `device` with the criteria the dashboard gives a new one.
    async fn watched(&self, device: Uuid) -> Result<Uuid, TestError> {
        let mut template = self.node["monitor"].clone();
        template["config"] = json!({ "networkDeviceId": device, "oids": [] });
        let steps = steps_of_template(&self.seeded, "networkDeviceMonitor", &template)?;
        self.monitor(steps).await
    }

    /// A monitor of `device` that opens an incident once `filter` is met.
    async fn watched_for(&self, device: Uuid, filter: Value) -> Result<Uuid, TestError> {
        let config = json!({ "networkDeviceId": device, "oids": [] });
        let config = Some(("networkDeviceMonitor", config));
        let steps = single_criteria_steps("step", "met", &self.seeded, json!([filter]), config);
        self.monitor(steps).await
    }

    /// A monitor with a step for each of these: a device, and the filter that opens the incident
    /// of this title, which is the id of the step too.
    async fn watching(&self, steps: &[(Uuid, &str, Value)]) -> Result<Uuid, TestError> {
        let mut all = Vec::new();
        for (device, title, filter) in steps {
            let config = json!({ "networkDeviceId": device, "oids": [] });
            let config = Some(("networkDeviceMonitor", config));
            let filters = json!([filter]);
            let mut one = single_criteria_steps(title, title, &self.seeded, filters, config);
            let step = "/value/monitorStepsInstanceArray/0";
            let mut step = one.pointer_mut(step).ok_or("no step")?.take();
            let titled = "/value/monitorCriteria/value/monitorCriteriaInstanceArray/0/value/\
                          incidents/0/title";
            *step.pointer_mut(titled).ok_or("no incident")? = json!(title);
            all.push(step);
        }
        let online = self.seeded.online_status_id;
        let steps = json!({ "defaultMonitorStatusId": online, "monitorStepsInstanceArray": all });
        self.monitor(json!({ "_type": "MonitorSteps", "value": steps }))
            .await
    }

    /// The titles of the open incidents.
    async fn open_incidents(&self) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT i."title" FROM "Incident" i
               JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
               WHERE NOT s."isResolvedState" ORDER BY i."title""#,
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Runs the job that looks for devices no poll of has come, and for those that are gone.
    /// `told` is what it told before.
    async fn swept(&self, told: &LocalCacheBackend) -> Result<StalePollSweepSummary, TestError> {
        let coverage = ReceivingCoverage::new(self.pool.clone());
        let now = Utc::now();
        let swept =
            run_stale_poll_sweep(&self.pool, &self.evaluator, &coverage, Some(told), now, 60);
        Ok(swept.await?)
    }

    async fn monitor(&self, steps: Value) -> Result<Uuid, TestError> {
        let (pool, store, seeded) = (&self.pool, &self.store, &self.seeded);
        let kind = monitor_type::NETWORK_DEVICE;
        seed_monitor(pool, store, seeded, kind, steps, None, true).await
    }

    /// The probe reports the recorded poll `poll` of `device`.
    async fn polled(&self, device: Uuid, poll: &str) -> TestResult {
        let report = self.node["polls"][poll].clone();
        assert!(report.is_object(), "no such poll: {poll}");
        self.reported(device, report, Utc::now()).await
    }

    async fn reported(&self, device: Uuid, mut report: Value, at: DateTime<Utc>) -> TestResult {
        report["networkDeviceId"] = json!(device);
        let judged = process_network_device_poll(
            &self.pool,
            Some(&self.clickhouse),
            &self.evaluator,
            self.probe,
            report.clone(),
            at,
        )
        .await?;
        assert!(judged.inventory_updated, "{report}");
        Ok(())
    }

    /// A poll that `device` answers with this system group of its own.
    async fn answered(&self, device: Uuid, system_info: Value) -> TestResult {
        let mut report = self.node["polls"]["SNMP and ping answer"].clone();
        report["snmpResponse"]["systemInfo"] = system_info;
        self.reported(device, report, Utc::now()).await
    }

    /// The OIDs and the tables of its own that `device` is polled for.
    async fn own_lists(&self, device: Uuid) -> Result<Value, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT jsonb_build_object('oids', "snmpOids", 'tables', "snmpTables")
               FROM "NetworkDevice" WHERE "_id" = $1"#,
        )
        .bind(device)
        .fetch_one(&self.pool)
        .await
    }

    /// Gives `device` these SNMP tables of its own.
    async fn has_tables(&self, device: Uuid, tables: &Value) -> TestResult {
        sqlx::query(r#"UPDATE "NetworkDevice" SET "snmpTables" = $2 WHERE "_id" = $1"#)
            .bind(device)
            .bind(tables)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The titles and the root causes of what `monitor` opened.
    async fn opened(&self, monitor: Uuid) -> Result<Vec<(String, String)>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT i."title", COALESCE(i."rootCause", '') FROM "Incident" i
               JOIN "IncidentMonitor" im ON im."incidentId" = i."_id" AND im."monitorId" = $1
               UNION ALL
               SELECT a."title", COALESCE(a."rootCause", '') FROM "Alert" a
               WHERE a."monitorId" = $1"#,
        )
        .bind(monitor)
        .fetch_all(&self.pool)
        .await
    }

    /// The ping's metrics that were written for `entity`, a device or a monitor.
    async fn ping_metrics(&self, entity: Uuid) -> Result<Vec<(String, f64)>, TestError> {
        let sql = format!(
            "SELECT name, value FROM MetricItemV3 WHERE primaryEntityId = '{entity}' \
             AND name LIKE 'oneuptime.monitor.ping.%' ORDER BY name"
        );
        let rows: Vec<Value> = self.clickhouse.query_json_rows(&sql).await?;
        Ok(rows
            .iter()
            .map(|row| {
                let name = row["name"].as_str().unwrap_or_default();
                let name = name.trim_start_matches("oneuptime.monitor.ping.");
                (name.to_string(), row["value"].as_f64().unwrap_or(f64::NAN))
            })
            .collect())
    }

    /// Why the only check of `monitor` failed, as its log says it. The log is written beside the
    /// check, so it may be a moment behind.
    async fn logged_cause(&self, monitor: Uuid) -> Result<String, TestError> {
        let sql = format!("SELECT logBody FROM MonitorLogV4 WHERE monitorId = '{monitor}'");
        for _ in 0..100 {
            let rows: Vec<Value> = self.clickhouse.query_json_rows(&sql).await?;
            if let Some(log) = rows.first().and_then(|row| row["logBody"].as_str()) {
                let check: Value = serde_json::from_str(log)?;
                let cause = check["failureCause"].as_str();
                return Ok(cause.ok_or("the log says no cause")?.to_string());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err("the check is not in the log".into())
    }
}

/// A poll that ran no walk, as probes report it.
fn pinged(ping: &Value) -> Value {
    json!({ "pollMode": "ping", "isOnline": ping["isOnline"], "pingResponse": ping })
}

/// Issue #17345: a probe of release 18 that is handed no OID of a device whose interfaces are not
/// read says that its SNMP failed. So it is asked for the description of the device.
#[tokio::test]
async fn a_device_with_nothing_to_read_stays_up_for_a_probe_of_release_18() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let handed_out = oids_to_poll(&[], &[], false).oids;
    for (answers_ping, handed_out, reachable, opened) in [
        (true, &handed_out, true, vec![]),
        (false, &handed_out, true, vec![]),
        // What it said while it was handed nothing to ask for.
        (true, &vec![], true, vec!["SNMP is failing on Edge 1"]),
        (false, &vec![], false, vec!["Edge 1 is offline"]),
    ] {
        let poll = match (handed_out.is_empty(), answers_ping) {
            (false, true) => "SNMP and ping answer",
            (false, false) => "SNMP answers, ping does not",
            (true, true) => "no OIDs to read, ping answers",
            (true, false) => "no OIDs to read, ping does not answer",
        };
        let device = network.device().await?;
        let monitor = network.watched(device).await?;
        network.polled(device, poll).await?;
        let is_reachable: Option<bool> =
            sqlx::query_scalar(r#"SELECT "isReachable" FROM "NetworkDevice" WHERE "_id" = $1"#)
                .bind(device)
                .fetch_one(&network.pool)
                .await?;
        assert_eq!(is_reachable, Some(reachable), "{poll}");
        let titles: Vec<String> = network
            .opened(monitor)
            .await?
            .into_iter()
            .map(|(title, _)| title)
            .collect();
        assert_eq!(titles, opened, "{poll}");
    }
    Ok(())
}

/// Issue #16922: criteria and charts read what the probe measured.
#[tokio::test]
async fn the_ping_of_a_device_is_judged_and_charted_as_its_probe_measured_it() -> TestResult {
    const REACHABLE: &str = "Device Is Reachable (ICMP)";
    const TIME: &str = "ICMP Response Time (in ms)";
    const LOSS: &str = "ICMP Packet Loss (in %)";
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    for (ping, filters, of_the_device, of_the_monitor) in [
        (
            json!({ "isOnline": true, "avgRttMs": 12.5, "packetLossPercent": 0, "packetsSent": 5,
                    "packetsReceived": 5 }),
            vec![
                (TIME, "Greater Than", json!(1), true),
                (TIME, "Greater Than", json!(50), false),
                (TIME, "Less Than", json!(50), true),
                (REACHABLE, "True", Value::Null, true),
            ],
            vec![("packet.loss.percent", 0.0), ("round.trip.time", 12.5)],
            vec![
                ("packet.loss.percent", 0.0),
                ("reachable", 1.0),
                ("round.trip.time", 12.5),
            ],
        ),
        // The probe could not start a ping at all.
        (
            json!({ "isOnline": false, "avgRttMs": null, "packetLossPercent": null,
                    "failureCause": "spawn ping ENOENT" }),
            vec![
                (REACHABLE, "False", Value::Null, true),
                (LOSS, "Greater Than", json!(50), true),
                (TIME, "Less Than", json!(50), false),
            ],
            vec![("packet.loss.percent", 100.0)],
            vec![("packet.loss.percent", 100.0), ("reachable", 0.0)],
        ),
        // One that says no loss.
        (
            json!({ "isOnline": true, "avgRttMs": 3 }),
            vec![
                (REACHABLE, "True", Value::Null, true),
                (LOSS, "Less Than", json!(1), true),
            ],
            vec![("packet.loss.percent", 0.0), ("round.trip.time", 3.0)],
            vec![
                ("packet.loss.percent", 0.0),
                ("reachable", 1.0),
                ("round.trip.time", 3.0),
            ],
        ),
    ] {
        let device = network.device().await?;
        let mut judged = Vec::new();
        for (check_on, filter_type, value, is_met) in filters {
            let filter = json!({ "checkOn": check_on, "filterType": filter_type, "value": value });
            let monitor = network.watched_for(device, filter.clone()).await?;
            judged.push((monitor, filter, is_met));
        }
        network.reported(device, pinged(&ping), Utc::now()).await?;
        for (monitor, filter, is_met) in &judged {
            let opened = network.opened(*monitor).await?;
            assert_eq!(opened.len(), usize::from(*is_met), "{ping} {filter}");
        }
        let named = |metrics: Vec<(&str, f64)>| -> Vec<(String, f64)> {
            let named = metrics.into_iter();
            named
                .map(|(name, value)| (name.to_string(), value))
                .collect()
        };
        assert_eq!(network.ping_metrics(device).await?, named(of_the_device));
        let monitor = judged.first().ok_or("no monitor")?.0;
        assert_eq!(network.ping_metrics(monitor).await?, named(of_the_monitor));
    }
    Ok(())
}

/// Issue #16922: a criteria over the last minutes reads the pings before this one.
#[tokio::test]
async fn criteria_over_time_read_the_pings_of_a_device() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let device = network.device().await?;
    let over_time = |threshold: u32| {
        json!({
            "checkOn": "ICMP Response Time (in ms)", "filterType": "Greater Than",
            "value": threshold, "evaluateOverTime": true,
            "evaluateOverTimeOptions": { "timeValueInMinutes": 5, "evaluateOverTimeType": "Average" },
        })
    };
    let slow = network.watched_for(device, over_time(10)).await?;
    let slower = network.watched_for(device, over_time(30)).await?;
    let now = Utc::now();
    for minutes_ago in (0..=6).rev() {
        let ping = json!({ "isOnline": true, "avgRttMs": 12.5, "packetLossPercent": 0 });
        let at = now - ChronoDuration::minutes(minutes_ago);
        network.reported(device, pinged(&ping), at).await?;
    }
    assert_eq!(network.opened(slow).await?.len(), 1);
    assert_eq!(network.opened(slower).await?.len(), 0);
    Ok(())
}

/// Issue #17363: whoever is paged for a device reads why.
#[tokio::test]
async fn an_incident_of_a_device_says_why_it_was_opened() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    for (poll, title, snapshot, cause) in [
        (
            "neither SNMP nor ping answers",
            "Edge 1 is offline",
            "**Response Snapshot**\n\
             - SNMP Response Time: 1002 ms\n\
             - ICMP Reachability: Unreachable\n\
             - Packet Loss: 100%\n\
             - Ping Error: No ICMP echo reply from 192.0.2.1 (2 sent)\n\
             - Timed Out: Yes\n",
            "Request was tried 3 times and it timed out.",
        ),
        (
            "SNMP does not answer, ping does",
            "SNMP is failing on Edge 1",
            "**Response Snapshot**\n\
             - SNMP Response Time: 1002 ms\n\
             - ICMP Reachability: Reachable\n\
             - ICMP Response Time: 0.03 ms\n\
             - Packet Loss: 0%\n\
             - Timed Out: Yes\n",
            "Request was tried 3 times and it timed out.",
        ),
    ] {
        let device = network.device().await?;
        let monitor = network.watched(device).await?;
        network.polled(device, poll).await?;
        let opened = network.opened(monitor).await?;
        let [(opened_as, root_cause)] = opened.as_slice() else {
            return Err(format!("{poll}: {opened:?}").into());
        };
        assert_eq!(opened_as, title);
        assert!(root_cause.contains(snapshot), "{poll}: {root_cause}");
        let said = format!("\n**Cause**: {cause}\n");
        assert!(root_cause.contains(&said), "{poll}: {root_cause}");
        assert_eq!(network.logged_cause(monitor).await?, cause, "{poll}");
    }

    // Nothing is wrong with a device that drops pings and answers SNMP.
    let device = network.device().await?;
    let filter = json!({ "checkOn": "Device Is Reachable (ICMP)", "filterType": "False" });
    let monitor = network.watched_for(device, filter).await?;
    network
        .polled(device, "SNMP answers, ping does not")
        .await?;
    let opened = network.opened(monitor).await?;
    let [(_, root_cause)] = opened.as_slice() else {
        return Err(format!("{opened:?}").into());
    };
    let ping_error = "- Ping Error: No ICMP echo reply from 192.0.2.1 (2 sent)\n";
    assert!(root_cause.contains(ping_error), "{root_cause}");
    assert!(!root_cause.contains("**Cause**"), "{root_cause}");
    assert_eq!(network.logged_cause(monitor).await?, "");
    Ok(())
}

/// Two tunnels, which their second column names.
fn vpn_tunnels() -> Value {
    json!({
        "key": "vpn", "name": "VPN Tunnels", "rowLabelColumnOids": ["1.3.6.1.4.1.99999.1.1.2"],
        "columns": [
            { "oid": "1.3.6.1.4.1.99999.1.1.3", "name": "Status", "healthyValues": ["up"] },
            { "oid": "1.3.6.1.4.1.99999.1.1.4", "name": "Load", "unit": "%" },
        ],
    })
}

/// A poll of a device that answers, with `tables` as its probe walked them.
fn walked(network: &Network, tables: Value) -> Value {
    let mut report = network.node["polls"]["SNMP and ping answer"].clone();
    report["probeCapabilities"] = json!(["snmpTables"]);
    report["snmpResponse"]["tableResults"] = tables;
    report
}

fn tunnels_walked(berlin: &str) -> Value {
    let tunnel = |index: &str, name: &str, status: &str, load: u32| {
        json!({ "index": index, "values": {
            "1.3.6.1.4.1.99999.1.1.2": name,
            "1.3.6.1.4.1.99999.1.1.3": status,
            "1.3.6.1.4.1.99999.1.1.4": load,
        } })
    };
    let rows = [
        tunnel("10", "Berlin", berlin, 90),
        tunnel("2", "Paris", "up", 12),
    ];
    json!([{ "key": "vpn", "rows": rows }])
}

/// Issue #16967: a criteria finds a row of a table by its name or its index, and an incident names
/// the row. It is judged on what this poll read, also where a filter came with a window.
#[tokio::test]
async fn a_row_of_a_table_is_judged_by_its_name() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let device = network.device().await?;
    network.has_tables(device, &json!([vpn_tunnels()])).await?;
    let over_time = json!({
        "evaluateOverTime": true,
        "evaluateOverTimeOptions": { "timeValueInMinutes": 5, "evaluateOverTimeType": "Average" },
    });
    let mut judged = Vec::new();
    for (check_on, column, row, filter_type, value, more, reason) in [
        (
            "SNMP Table Value", "Status", "Berlin", "Not Equal To", json!("up"), None,
            Some("1 row(s) of SNMP table VPN Tunnels where Status not equal to up: Berlin (Status: down)"),
        ),
        ("SNMP Table Value", "Status", "Paris", "Not Equal To", json!("up"), None, None),
        (
            "SNMP Table Row Is Unhealthy", "", "index:10", "True", Value::Null, None,
            Some("1 unhealthy row(s) in SNMP table VPN Tunnels: Berlin (Status: down)"),
        ),
        ("SNMP Table Row Is Unhealthy", "", "Paris", "True", Value::Null, None, None),
        (
            "SNMP Table Row Count", "", "2", "Greater Than", json!(0), None,
            Some("SNMP table VPN Tunnels has 1 row(s), which is greater than 0"),
        ),
        (
            "SNMP Table Value", "Load", "Berlin", "Greater Than", json!(80), Some(&over_time),
            Some("1 row(s) of SNMP table VPN Tunnels where Load greater than 80: Berlin (Load: 90 %)"),
        ),
        ("SNMP Table Value", "Load", "Berlin", "Greater Than", json!(95), Some(&over_time), None),
        ("SNMP Table Value", "Load", "index:2", "Greater Than", json!(80), Some(&over_time), None),
    ] {
        let mut filter = json!({
            "checkOn": check_on, "filterType": filter_type, "value": value,
            "snmpMonitorOptions": { "tableKey": "vpn", "tableColumnOid": column, "tableRow": row },
        });
        if let (Some(filter), Some(Value::Object(more))) = (filter.as_object_mut(), more) {
            filter.extend(more.clone());
        }
        let monitor = network.watched_for(device, filter.clone()).await?;
        judged.push((monitor, filter, reason));
    }
    let report = walked(&network, tunnels_walked("down"));
    network.reported(device, report, Utc::now()).await?;
    for (monitor, filter, reason) in &judged {
        let opened = network.opened(*monitor).await?;
        assert_eq!(opened.len(), usize::from(reason.is_some()), "{filter}");
        if let (Some((_, cause)), Some(reason)) = (opened.first(), reason) {
            assert!(cause.contains(reason), "{filter}: {cause}");
        }
    }
    Ok(())
}

/// Issue #16967: a table that a poll could not read keeps the rows it had and says why, no
/// criteria judges those, and a table the device has no more goes.
#[tokio::test]
async fn a_table_that_a_poll_did_not_read_is_kept_and_not_judged() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let device = network.device().await?;
    let vpn = json!([vpn_tunnels()]);
    let answers = walked(&network, tunnels_walked("up"));
    let failed = json!([{ "key": "vpn", "rows": [], "failureCause": "Request timed out" }]);
    let failed = walked(&network, failed);
    let mut no_answer = network.node["polls"]["SNMP does not answer, ping does"].clone();
    no_answer["probeCapabilities"] = json!(["snmpTables"]);
    let before_the_table = network.node["polls"]["SNMP and ping answer"].clone();
    let mut asked_before = before_the_table.clone();
    asked_before["probeCapabilities"] = json!(["snmpTables"]);
    let too_old = "The probe that polls this device answered its last poll without walking its \
                   SNMP tables. Probes released before version 14.0.18 do not walk them: update \
                   the probe to the latest version.";
    let (none, both) = (vec![], vec!["Paris", "Berlin"]);

    let mut at = Utc::now() - ChronoDuration::hours(1);
    for (tables, report, rows, cause, is_judged) in [
        (&vpn, &before_the_table, Some(&none), Some(too_old), false),
        (&vpn, &answers, Some(&both), None, true),
        (&vpn, &failed, Some(&both), Some("Request timed out"), false),
        (
            &vpn,
            &no_answer,
            Some(&both),
            Some("Request timed out"),
            false,
        ),
        (
            &vpn,
            &asked_before,
            Some(&both),
            Some("Request timed out"),
            false,
        ),
        (&vpn, &before_the_table, Some(&both), Some(too_old), false),
        (&json!([]), &asked_before, None, None, false),
        (&vpn, &asked_before, None, None, false),
    ] {
        network.has_tables(device, tables).await?;
        let filter = json!({
            "checkOn": "SNMP Table Row Count", "filterType": "Less Than", "value": 100,
            "snmpMonitorOptions": { "tableKey": "vpn" },
        });
        let monitor = network.watched_for(device, filter).await?;
        at += ChronoDuration::minutes(5);
        network.reported(device, report.clone(), at).await?;
        let kept: Option<Value> = sqlx::query_scalar(
            r#"SELECT "snmpTableSnapshot" FROM "NetworkDevice" WHERE "_id" = $1"#,
        )
        .bind(device)
        .fetch_one(&network.pool)
        .await?;
        let kept = kept.unwrap_or_default();
        let case = format!("{report} {kept}");
        let named = kept[0]["rows"].as_array();
        let named = named.map(|rows| rows.iter().map(|row| row["label"].as_str()).collect());
        let rows = rows.map(|rows| rows.iter().map(|row| Some(*row)).collect::<Vec<_>>());
        assert_eq!(named, rows, "{case}");
        assert_eq!(kept[0]["failureCause"].as_str(), cause, "{case}");
        let opened = network.opened(monitor).await?.len();
        assert_eq!(opened, usize::from(is_judged), "{case}");
    }
    Ok(())
}

/// Issue #17762: a device counts how long it has been up in 32 bits, which begin again at nothing
/// after 497 days. It has not restarted then.
#[tokio::test]
async fn a_device_that_runs_for_497_days_has_not_restarted() -> TestResult {
    const ROUND_SECS: i64 = 42_949_673;
    const DAY_SECS: i64 = 86_400;
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let polled_at = DateTime::from_timestamp(Utc::now().timestamp(), 0).ok_or("no such time")?;
    // For how long it runs as far as is known, for how long it says so now, and what is kept.
    for (known, uptime, kept) in [
        (None, 100 * DAY_SECS, 100 * DAY_SECS),
        (Some(ROUND_SECS - 600), ROUND_SECS - 600, ROUND_SECS - 600),
        (Some(ROUND_SECS + 1_200), 1_200, ROUND_SECS + 1_200),
        (Some(2 * ROUND_SECS + 1_200), 1_200, 2 * ROUND_SECS + 1_200),
        (Some(30 * DAY_SECS), 60, 60),
        (Some(ROUND_SECS + 30 * DAY_SECS), 60, 60),
    ] {
        let device = network.device().await?;
        sqlx::query(r#"UPDATE "NetworkDevice" SET "lastRebootedAt" = $2 WHERE "_id" = $1"#)
            .bind(device)
            .bind(known.map(|secs| polled_at - ChronoDuration::seconds(secs)))
            .execute(&network.pool)
            .await?;
        let mut report = network.node["polls"]["SNMP and ping answer"].clone();
        report["snmpResponse"]["systemInfo"]["sysUpTimeSeconds"] = json!(uptime);
        network.reported(device, report, polled_at).await?;
        let restarted_at: DateTime<Utc> =
            sqlx::query_scalar(r#"SELECT "lastRebootedAt" FROM "NetworkDevice" WHERE "_id" = $1"#)
                .bind(device)
                .fetch_one(&network.pool)
                .await?;
        let off_by = (polled_at - restarted_at).num_seconds() - kept;
        assert!(off_by.abs() <= 2, "{known:?}, {uptime}: {restarted_at}");
    }
    Ok(())
}

/// Issue #17346: the Metrics page and every metric picker offer what a poll stored.
#[tokio::test]
async fn the_metrics_of_a_poll_are_in_the_projects_list() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let device = network.device().await?;
    network.polled(device, "SNMP and ping answer").await?;
    let sql = format!(
        "SELECT DISTINCT name FROM MetricItemV3 WHERE primaryEntityId = '{device}' ORDER BY name"
    );
    let stored: Vec<Value> = network.clickhouse.query_json_rows(&sql).await?;
    let list = list_of_metrics(&network.pool, network.seeded.project_id).await?;
    let listed: Vec<Value> = list
        .iter()
        .map(|metric| json!({ "name": metric.0 }))
        .collect();
    assert_eq!(listed, stored);
    let round_trip = (
        "oneuptime.monitor.ping.round.trip.time".to_string(),
        "Ping round-trip time to this network device".to_string(),
        "ms".to_string(),
    );
    assert!(list.contains(&round_trip), "{list:?}");
    Ok(())
}

/// Issue #17423: what a device says of its hardware is in its record, and so are the address its
/// name leads to and the MAC address of its first port, with who read them and when.
#[tokio::test]
async fn a_poll_records_the_hardware_and_the_addresses_of_its_device() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let recorded: serde_json::Map<String, Value> = serde_json::from_str(NODE_DEVICES)?;
    let first = Utc::now() - ChronoDuration::hours(3);
    let mut stack = None;
    for (name, recorded) in recorded.iter().filter(|(_, it)| it.is_object()) {
        let device = network.device().await?;
        stack = stack.or((name == "a stack of two switches").then_some(device));
        sqlx::query(r#"UPDATE "NetworkDevice" SET "hostname" = 'localhost' WHERE "_id" = $1"#)
            .bind(device)
            .execute(&network.pool)
            .await?;
        // Each poll of an hour finds the same address, and only the last dates it again.
        for (minute, dated) in [(0, 0), (30, 0), (59, 0), (61, 61)] {
            let at = |minute| iso(first + ChronoDuration::minutes(minute));
            let received = first + ChronoDuration::minutes(minute);
            network
                .reported(device, recorded["report"].clone(), received)
                .await?;
            let kept: Value = sqlx::query_scalar(
                r#"SELECT to_jsonb(d) FROM (
                     SELECT "vendor" AS "manufacturer", "deviceModel" AS "model", "serialNumber",
                            "firmwareVersion", "softwareVersion", "discoveredDetails"
                     FROM "NetworkDevice" WHERE "_id" = $1) d"#,
            )
            .bind(device)
            .fetch_one(&network.pool)
            .await?;
            let said = &recorded["report"]["snmpResponse"]["entityInfo"];
            for field in [
                "manufacturer",
                "model",
                "serialNumber",
                "firmwareVersion",
                "softwareVersion",
            ] {
                // A maker that the device does not name is known by its system object ID.
                if field != "manufacturer" || !said[field].is_null() {
                    assert_eq!(kept[field], said[field], "{name}: {field}");
                }
            }
            assert_eq!(
                kept["discoveredDetails"],
                json!({
                    "ownMacAddress": {
                        "value": recorded["scan"]["scannedMacAddress"], "method": "snmp",
                        "readBy": { "type": "probe", "id": network.probe }, "readAt": at(0),
                    },
                    "ipAddress": {
                        "value": "127.0.0.1", "method": "dns",
                        "readBy": { "type": "probe", "id": network.probe, "name": "Office" },
                        "readAt": at(dated),
                    },
                }),
                "{name} after {minute} minutes"
            );
        }
    }

    // A rule that names devices by their MAC address has a name for it now.
    let project = network.seeded.project_id;
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceNamingRule"
             ("_id", "version", "projectId", "name", "namePattern", "isEnabled")
           VALUES (gen_random_uuid(), 1, $1, 'By MAC address', 'sw-{mac}', TRUE)"#,
    )
    .bind(project)
    .execute(&network.pool)
    .await?;
    let stack = stack.ok_or("the stack")?;
    let plan = plan_existing(&network.pool, project, Some(&[stack])).await?;
    assert_eq!(plan["items"][0]["name"], "sw-001B54C27A01", "{plan}");
    Ok(())
}

/// Issue #17424: a device that takes the health template of its maker by itself has it after its
/// first poll, or after the first one since the switch was turned on.
#[tokio::test]
async fn a_poll_gives_a_device_the_health_template_of_its_maker() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let devices: Vec<Value> = serde_json::from_str(NODE_HEALTH_DEVICES)?;
    let catalog: Value = serde_json::from_str(HEALTH_TEMPLATES)?;
    let templates = catalog["templates"].as_array().ok_or("no templates")?;
    for said in &devices {
        let device = network.device().await?;
        network.answered(device, said.clone()).await?;
        let nothing = json!({ "oids": null, "tables": null });
        assert_eq!(network.own_lists(device).await?, nothing, "{said}");
        sqlx::query(
            r#"UPDATE "NetworkDevice"
               SET "autoApplyVendorHealthTemplate" = TRUE, "nextPollAt" = '2100-01-01'
               WHERE "_id" = $1"#,
        )
        .bind(device)
        .execute(&network.pool)
        .await?;
        network.answered(device, said.clone()).await?;

        let template = templates
            .iter()
            .find(|template| template["id"] == said["templateId"]);
        let given = template.map_or(nothing, |template| {
            let list = |name: &str| match template[name].as_array().map(Vec::is_empty) {
                Some(false) => template[name].clone(),
                _ => Value::Null,
            };
            json!({ "oids": list("oids"), "tables": list("tables") })
        });
        assert_eq!(network.own_lists(device).await?, given, "{said}");
        // It is asked for them at once, and not only when its next poll was due.
        let is_due: bool = sqlx::query_scalar(
            r#"SELECT "nextPollAt" <= now() FROM "NetworkDevice" WHERE "_id" = $1"#,
        )
        .bind(device)
        .fetch_one(&network.pool)
        .await?;
        assert_eq!(is_due, template.is_some(), "{said}");
    }
    Ok(())
}

/// Issue #17424: a poll never edits a list that somebody made, and leaves a device to the OID
/// Collection Template that it uses.
#[tokio::test]
async fn a_poll_leaves_the_lists_of_a_device_that_has_its_own() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let collection: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkDeviceOidTemplate" ("projectId", "name", "slug", "version")
           VALUES ($1, 'Firewalls', 'firewalls', 1) RETURNING "_id""#,
    )
    .bind(network.seeded.project_id)
    .fetch_one(&network.pool)
    .await?;
    let sophos = json!({ "sysObjectId": "1.3.6.1.4.1.2604.5", "sysDescr": "Sophos Firewall" });
    let oids = json!([{ "oid": "1.3.6.1.4.1.99999.1.0", "name": "Sessions" }]);
    let tables = json!([{ "key": "own", "name": "Own", "kind": "Generic",
                          "columns": [{ "oid": "1.3.6.1.4.1.99999.2.1", "name": "State" }] }]);
    let (none, empty) = (Value::Null, json!([]));
    // Its switch, its template, its lists, and whether a poll fills each of them.
    for (is_on, collection, own_oids, own_tables, fills_oids, fills_tables) in [
        (true, None, &none, &none, true, true),
        (true, None, &empty, &empty, true, true),
        (true, None, &oids, &tables, false, false),
        // What was given the OIDs of its maker before its tables were known.
        (true, None, &oids, &none, false, true),
        (true, None, &none, &tables, true, false),
        (false, None, &none, &none, false, false),
        (true, Some(collection), &none, &none, false, false),
    ] {
        let device = network.device().await?;
        sqlx::query(
            r#"UPDATE "NetworkDevice"
               SET "autoApplyVendorHealthTemplate" = $2, "oidTemplateId" = $3,
                   "snmpOids" = $4, "snmpTables" = $5
               WHERE "_id" = $1"#,
        )
        .bind(device)
        .bind(is_on)
        .bind(collection)
        .bind(own_oids)
        .bind(own_tables)
        .execute(&network.pool)
        .await?;
        let before = network.own_lists(device).await?;
        network.answered(device, sophos.clone()).await?;
        let after = network.own_lists(device).await?;
        let case = format!("{is_on} {collection:?} {before}");
        for (list, is_filled, given) in [("oids", fills_oids, 7), ("tables", fills_tables, 2)] {
            if is_filled {
                let len = after[list].as_array().map(Vec::len);
                assert_eq!(len, Some(given), "{list}: {case}");
            } else {
                assert_eq!(after[list], before[list], "{list}: {case}");
            }
        }
    }
    Ok(())
}

/// Issue #17424: the name that a poll reads of a device puts it in its site, and the alert
/// policy of that site watches it. A person's choice holds until the device is renamed.
#[tokio::test]
async fn a_device_is_put_in_its_site_by_the_name_its_poll_reads() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let (pool, seeded) = (&network.pool, &network.seeded);
    let mut sites = Vec::new();
    for (site, pattern) in [
        ("Berlin", Some("ber-*")),
        ("Hamburg", Some("ham-*")),
        ("Lab", None),
    ] {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "NetworkSite" ("projectId", "name", "slug", "version")
               VALUES ($1, $2, $2, 1) RETURNING "_id""#,
        )
        .bind(seeded.project_id)
        .bind(site)
        .fetch_one(pool)
        .await?;
        sites.push(id);
        if let Some(pattern) = pattern {
            sqlx::query(
                r#"INSERT INTO "NetworkSiteAssignmentRule"
                     ("projectId", "siteId", "hostnamePattern", "version")
                   VALUES ($1, $2, $3, 1)"#,
            )
            .bind(seeded.project_id)
            .bind(id)
            .bind(pattern)
            .execute(pool)
            .await?;
        }
    }
    let [berlin, hamburg, lab] = sites[..] else {
        return Err("three sites".into());
    };
    let mut health = network.node["monitor"].clone();
    health["config"] = json!({ "oids": [] });
    let steps = steps_of_template(seeded, "networkDeviceMonitor", &health)?;
    let template: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorTemplate"
             ("projectId", "templateName", "slug", "monitorType", "monitorName", "monitorSteps", "version")
           VALUES ($1, 'Health', 'health', 'Network Device', 'Health', $2, 1) RETURNING "_id""#,
    )
    .bind(seeded.project_id)
    .bind(steps)
    .fetch_one(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkAlertPolicy"
             ("projectId", "name", "isEnabled", "monitorTemplateId", "scope", "version")
           VALUES ($1, 'Berlin', TRUE, $2, $3, 1)"#,
    )
    .bind(seeded.project_id)
    .bind(template)
    .bind(json!({ "siteIds": [berlin] }))
    .execute(pool)
    .await?;

    let device = network.device().await?;
    let mut hooks = PgHookRegistry::new();
    register_network_hooks(&mut hooks)?;
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let by_hand = PgService::new(executor, config);
    let devices = find_table("NetworkDevice").ok_or("no such table")?;
    // The name its poll reads, where a person moved the device just before, and where it is then.
    for (name, moved_to, site) in [
        ("core-sw-01", None, None),
        ("ber-sw-01", None, Some(berlin)),
        ("ber-sw-01", Some(lab), Some(lab)),
        ("BER-SW-01", None, Some(lab)),
        ("ham-sw-01", None, Some(hamburg)),
        ("ber-sw-01", None, Some(berlin)),
    ] {
        if let Some(site) = moved_to {
            let data = PgRow::from_iter([("siteId".to_string(), json!(site))]);
            let root = InteractionProps::root();
            by_hand
                .update_one_by_id(devices, device, data, None, &root)
                .await?;
        }
        network.answered(device, json!({ "sysName": name })).await?;
        let kept: (Option<Uuid>, Option<String>) =
            sqlx::query_as(r#"SELECT "siteId", "sysName" FROM "NetworkDevice" WHERE "_id" = $1"#)
                .bind(device)
                .fetch_one(pool)
                .await?;
        assert_eq!(kept, (site, Some(name.to_string())), "{name} {moved_to:?}");
        let watched: i64 = sqlx::query_scalar(
            r#"SELECT count(*) FROM "Monitor"
               WHERE "autoProvisionedNetworkDeviceId" = $1 AND "deletedAt" IS NULL
                 AND "disableActiveMonitoring" IS NOT TRUE"#,
        )
        .bind(device)
        .fetch_one(pool)
        .await?;
        assert_eq!(
            watched,
            i64::from(site == Some(berlin)),
            "{name} at {site:?}"
        );
    }
    Ok(())
}

/// Issue #17589: a monitor can watch several devices, each in a step of its own. The poll of a
/// device is judged by its own step, under whose id the monitor keeps what was read.
#[tokio::test]
async fn each_step_of_a_monitor_judges_the_polls_of_its_own_device() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let slower_than = |limit: u32| {
        json!({ "checkOn": "ICMP Response Time (in ms)", "filterType": "Greater Than",
                "value": limit })
    };
    let (berlin, paris) = (network.device().await?, network.device().await?);
    let monitor = network
        .watching(&[
            (berlin, "Berlin is slow", slower_than(10)),
            (paris, "Paris is slow", slower_than(100)),
        ])
        .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("version", "projectId", "monitorId", "probeId", "isEnabled")
           VALUES (1, $1, $2, $3, TRUE)"#,
    )
    .bind(network.seeded.project_id)
    .bind(monitor)
    .bind(network.probe)
    .execute(&network.pool)
    .await?;

    for (device, milliseconds, open) in [
        (berlin, 50, vec!["Berlin is slow"]),
        (paris, 5, vec!["Berlin is slow"]),
        (paris, 50, vec!["Berlin is slow"]),
        (paris, 150, vec!["Berlin is slow", "Paris is slow"]),
        (berlin, 5, vec!["Paris is slow"]),
    ] {
        let ping = json!({ "isOnline": true, "avgRttMs": milliseconds, "packetLossPercent": 0 });
        network.reported(device, pinged(&ping), Utc::now()).await?;
        let titles = network.open_incidents().await?;
        assert_eq!(titles, open, "{milliseconds} ms");
    }
    let last_results: Vec<String> = sqlx::query_scalar(
        r#"SELECT jsonb_object_keys("lastMonitoringLog") FROM "MonitorProbe" WHERE "monitorId" = $1
           ORDER BY 1"#,
    )
    .bind(monitor)
    .fetch_all(&network.pool)
    .await?;
    assert_eq!(last_results, ["Berlin is slow", "Paris is slow"]);

    // A step from before steps had ids.
    let old = [(paris, "Old is slow", slower_than(100))];
    let old = network.watching(&old).await?;
    sqlx::query(
        r#"UPDATE "Monitor"
           SET "monitorSteps" = "monitorSteps" #- '{value,monitorStepsInstanceArray,0,value,id}'
           WHERE "_id" = $1"#,
    )
    .bind(old)
    .execute(&network.pool)
    .await?;
    let ping = json!({ "isOnline": true, "avgRttMs": 150, "packetLossPercent": 0 });
    network.reported(paris, pinged(&ping), Utc::now()).await?;
    let opened = network.opened(old).await?;
    let titles: Vec<&str> = opened.iter().map(|(title, _)| title.as_str()).collect();
    assert_eq!(titles, ["Old is slow"]);
    Ok(())
}

/// The filter of a device that is down.
fn is_down() -> Value {
    json!({ "checkOn": "SNMP Device Is Online", "filterType": "False" })
}

impl Network {
    /// Deletes `device`, as the dashboard does.
    async fn deleted(&self, device: Uuid) -> TestResult {
        sqlx::query(r#"UPDATE "NetworkDevice" SET "deletedAt" = now() WHERE "_id" = $1"#)
            .bind(device)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The last poll of `device` came an hour ago.
    async fn silent(&self, device: Uuid) -> TestResult {
        self.last_polled(device, 60).await
    }

    async fn last_polled(&self, device: Uuid, minutes_ago: i32) -> TestResult {
        sqlx::query(
            r#"UPDATE "NetworkDevice" SET "lastPolledAt" = now() - $2 * interval '1 minute'
               WHERE "_id" = $1"#,
        )
        .bind(device)
        .bind(minutes_ago)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// Issue #17550: a monitor goes on naming a device that was deleted, so all those monitors are met
/// in every run. The monitor of the next deleted device is judged however many there are.
#[tokio::test]
async fn the_monitor_of_a_deleted_device_is_judged_after_600_others() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let first = network.watched_for(Uuid::new_v4(), is_down()).await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "monitorSteps", "monitoringInterval")
           SELECT 1, m."projectId", m."name", m."slug" || n, m."monitorType",
               m."currentMonitorStatusId", jsonb_set(m."monitorSteps",
                 '{value,monitorStepsInstanceArray,0,value,networkDeviceMonitor,networkDeviceId}',
                 to_jsonb(gen_random_uuid()::text)), m."monitoringInterval"
           FROM "Monitor" m, generate_series(1, 600) n WHERE m."_id" = $1"#,
    )
    .bind(first)
    .execute(&network.pool)
    .await?;
    let watched: Vec<(Uuid, Uuid)> =
        sqlx::query_as(r#"SELECT "monitorId", "networkDeviceId" FROM "MonitorNetworkDevice""#)
            .fetch_all(&network.pool)
            .await?;
    assert_eq!(watched.len(), 601);
    let told = LocalCacheBackend::new(2_000);
    for (monitor, device) in watched {
        let key = format!("network-device-stale-poll-reported:{monitor}:{device}");
        told.set(&key, "gone".to_string(), Duration::from_secs(600))
            .await?;
    }

    let device = network.device().await?;
    let monitor = network.watched_for(device, is_down()).await?;
    network.deleted(device).await?;
    let swept = network.swept(&told).await?;
    assert_eq!((swept.monitors_evaluated, swept.deduplicated), (1, 601));
    assert_eq!(network.opened(monitor).await?.len(), 1);
    let swept = network.swept(&told).await?;
    assert_eq!((swept.monitors_evaluated, swept.deduplicated), (0, 602));

    // A list that cannot be read is not an empty one.
    sqlx::query(r#"ALTER TABLE "MonitorNetworkDevice" RENAME TO "Elsewhere""#)
        .execute(&network.pool)
        .await?;
    assert!(network.swept(&told).await.is_err());
    Ok(())
}

/// Issue #17550: what is silent or gone is judged by the steps of a monitor that watch it.
#[tokio::test]
async fn a_silent_device_is_judged_by_the_steps_that_watch_it() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let (berlin, paris) = (network.device().await?, network.device().await?);
    let rome = network.device().await?;
    let steps = [
        (berlin, "Berlin is down", is_down()),
        (paris, "Paris is down", is_down()),
        (rome, "Rome is down", is_down()),
    ];
    network.watching(&steps).await?;
    network
        .polled(berlin, "a device that is only pinged answers")
        .await?;
    network.silent(paris).await?;
    network.deleted(rome).await?;
    let told = LocalCacheBackend::new(100);
    assert_eq!(network.swept(&told).await?.monitors_evaluated, 2);
    let open = network.open_incidents().await?;
    assert_eq!(open, ["Paris is down", "Rome is down"]);
    Ok(())
}

/// Issue #18182: an archived device is off the list and polled like any other, so its monitors
/// hear that its polls stopped.
#[tokio::test]
async fn a_silent_device_that_is_archived_is_judged() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let device = network.device().await?;
    let monitor = network.watched_for(device, is_down()).await?;
    network.silent(device).await?;
    sqlx::query(r#"UPDATE "NetworkDevice" SET "isArchived" = TRUE WHERE "_id" = $1"#)
        .bind(device)
        .execute(&network.pool)
        .await?;
    let swept = network.swept(&LocalCacheBackend::new(100)).await?;
    assert_eq!(swept.monitors_evaluated, 1);
    assert_eq!(network.opened(monitor).await?.len(), 1);
    Ok(())
}

/// Issue #17640: the devices of a project that does not pay are not polled, so nothing is said of
/// their silence.
#[tokio::test]
async fn the_silence_of_devices_that_nobody_polls_is_not_told() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let (silent, deleted) = (network.device().await?, network.device().await?);
    for device in [silent, deleted] {
        network.watched_for(device, is_down()).await?;
    }
    network.silent(silent).await?;
    network.deleted(deleted).await?;
    for (subscription, metered, judged) in [
        ("unpaid", "active", 0),
        ("active", "canceled", 0),
        ("past_due", "active", 2),
    ] {
        sqlx::query(
            r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = $2,
                   "paymentProviderMeteredSubscriptionStatus" = $3 WHERE "_id" = $1"#,
        )
        .bind(network.seeded.project_id)
        .bind(subscription)
        .bind(metered)
        .execute(&network.pool)
        .await?;
        let swept = network.swept(&LocalCacheBackend::new(100)).await?;
        assert_eq!(
            swept.monitors_evaluated, judged,
            "{subscription}, {metered}"
        );
    }
    Ok(())
}

/// Issue #17641: the devices of a probe that is behind wait for it. It is named, with how many
/// they are, so that its owners hear of it.
#[tokio::test]
async fn a_probe_is_named_while_devices_wait_for_it() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    for (minutes, monitors) in [(20, 2), (25, 1), (3, 1), (20, 0)] {
        let device = network.device().await?;
        for _ in 0..monitors {
            network.watched_for(device, is_down()).await?;
        }
        network.last_polled(device, minutes).await?;
    }
    sqlx::query(
        r#"UPDATE "Probe" SET "devicePollsLateSince" = now() - interval '12 minutes',
               "devicePollsLastLateAt" = now(),
               "devicePollsLastLateDueAt" = now() - interval '9 minutes'
           WHERE "_id" = $1"#,
    )
    .bind(network.probe)
    .execute(&network.pool)
    .await?;
    let swept = network.swept(&LocalCacheBackend::new(100)).await?;
    assert_eq!((swept.waiting_for_probe, swept.monitors_evaluated), (2, 0));
    let named: Vec<_> = swept
        .probes_behind
        .iter()
        .map(|probe| {
            (
                probe.probe_id,
                probe.waiting_devices,
                probe.behind_by.as_deref(),
            )
        })
        .collect();
    assert_eq!(named, [(network.probe, 2, Some("9 minutes"))]);
    Ok(())
}

/// Issue #17641: what the last Node release told of a silence is not told again after the upgrade.
#[tokio::test]
async fn a_silence_that_node_told_of_is_not_told_again() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let device = network.device().await?;
    let monitor = network.watched_for(device, is_down()).await?;
    sqlx::query(
        r#"UPDATE "NetworkDevice" SET "lastPolledAt" = '2026-12-01 09:00:00.123456+00'
           WHERE "_id" = $1"#,
    )
    .bind(device)
    .execute(&network.pool)
    .await?;
    let told = LocalCacheBackend::new(100);
    let key = format!("network-device-stale-poll-reported:{monitor}:{device}");
    let by_node = "2026-12-01T09:00:00.123Z".to_string();
    told.set(&key, by_node, Duration::from_secs(600)).await?;
    let swept = network.swept(&told).await?;
    assert_eq!((swept.deduplicated, swept.monitors_evaluated), (1, 0));
    Ok(())
}

/// A pre-existing device with a huge `pollingIntervalInMinutes` (`i32::MAX`) cannot fail the
/// stale-poll sweep with PostgreSQL `timestamp out of range` or skip devices ordered after it.
#[tokio::test]
async fn a_device_with_a_huge_polling_interval_does_not_stall_other_devices() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let d1 = network.device().await?;
    let d2 = network.device().await?;
    let (first_id, second_id) = if d1 < d2 { (d1, d2) } else { (d2, d1) };
    sqlx::query(r#"UPDATE "NetworkDevice" SET "pollingIntervalInMinutes" = $2 WHERE "_id" = $1"#)
        .bind(first_id)
        .bind(i32::MAX)
        .execute(&network.pool)
        .await?;
    network.last_polled(first_id, 20).await?;
    network.watched_for(second_id, is_down()).await?;
    network.last_polled(second_id, 20).await?;

    let swept = network.swept(&LocalCacheBackend::new(100)).await?;
    assert_eq!(swept.devices_checked, 2);
    assert_eq!(swept.monitors_evaluated, 1);
    Ok(())
}
