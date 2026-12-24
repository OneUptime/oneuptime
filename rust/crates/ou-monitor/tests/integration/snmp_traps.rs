//! What the monitors of a network device make of the traps it sends, each in the form a probe
//! sends it on.

use crate::complete_monitoring::{
    build_evaluator_and_store, seed_monitor, seed_project_fixture, single_criteria_steps,
    SeededProject,
};
use chrono::Utc;
use ou_cache::{DistributedLock, LocalCacheBackend};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::InMemoryCoreStore;
use ou_monitor::criteria::JudgedMonitor;
use ou_monitor::criteria_types::{judge_extended_filter, monitor_type};
use ou_monitor::evaluator::{EvaluationError, PgMonitorEvaluator};
use ou_monitor::snmp_trap_routing::{
    file_snmp_trap, judge_snmp_trap, lookup_device_tiers_by_probe_and_source, trap_of_device,
    FiledSnmpTrap, SnmpTrapHistory,
};
use ou_telemetry::named_logs::NamedLogFiler;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

pub(super) type TestError = Box<dyn Error + Send + Sync>;
pub(super) type TestResult = Result<(), TestError>;

/// Datagrams that net-snmp sent, and what the receiver of a probe makes of each: its own tests
/// read the same file.
const NET_SNMP_TRAPS: &str = include_str!("../../../ou-probe/tests/fixtures/net_snmp_traps.json");
/// The varbind each of them carries.
const TEMPERATURE: &str = "1.3.6.1.4.1.318.2.3.3.0";

/// The history of traps in `clickhouse`, as a server knows it that was started just now.
pub(super) fn history_in(pool: &PgPool, clickhouse: &ClickHouseClient) -> SnmpTrapHistory {
    let filer = NamedLogFiler::new(
        pool.clone(),
        None,
        clickhouse.clone(),
        "a secret of the tests".to_string(),
        Default::default(),
    );
    SnmpTrapHistory::new(clickhouse.clone(), filer)
}

/// Files a trap that a probe received and has every monitor of its sender judge it, once.
pub(super) async fn process_snmp_trap(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    evaluator: &PgMonitorEvaluator,
    probe_id: Uuid,
    trap: Value,
) -> Result<FiledSnmpTrap, EvaluationError> {
    let address = trap["sourceIpAddress"].as_str().unwrap_or_default();
    let senders = lookup_device_tiers_by_probe_and_source(pool, probe_id, address).await?;
    let history = clickhouse.map(|clickhouse| history_in(pool, clickhouse));
    let filed = file_snmp_trap(pool, history.as_ref(), probe_id, &senders, &trap).await?;
    for evaluation in &filed.evaluations {
        let trap = trap_of_device(pool, evaluation.network_device_id, &trap).await;
        judge_snmp_trap(evaluator, probe_id, &trap, Utc::now(), evaluation).await?;
    }
    Ok(filed)
}

/// A project with a probe that takes the traps of its devices.
pub(super) struct Network {
    _database: TestPgDatabase,
    pub(super) pool: PgPool,
    pub(super) seeded: SeededProject,
    pub(super) evaluator: PgMonitorEvaluator,
    pub(super) store: Arc<InMemoryCoreStore>,
    pub(super) probe: Uuid,
}

impl Network {
    async fn open() -> Result<Option<Self>, TestError> {
        Self::open_with(Arc::new(LocalCacheBackend::new(100))).await
    }

    /// A network on which `lock` keeps two evaluations of a monitor apart.
    pub(super) async fn open_with(
        lock: Arc<dyn DistributedLock>,
    ) -> Result<Option<Self>, TestError> {
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let seeded = seed_project_fixture(&pool).await?;
        let (evaluator, store) = build_evaluator_and_store(&pool, lock)?;
        let probe = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key",
                                    "probeVersion")
               VALUES ($1, 1, $2, 'Plant room', 'plant-room', 'plant-room-key', '18.8.0')"#,
        )
        .bind(probe)
        .bind(seeded.project_id)
        .execute(&pool)
        .await?;
        Ok(Some(Self {
            _database: database,
            pool,
            seeded,
            evaluator,
            store,
            probe,
        }))
    }

    pub(super) async fn device(&self, address: &str) -> Result<Uuid, TestError> {
        let device = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug",
                                            "hostname", "probeId", "isPollingEnabled")
               VALUES ($1, 1, $2, $3, $4, $3, $5, true)"#,
        )
        .bind(device)
        .bind(self.seeded.project_id)
        .bind(address)
        .bind(device.to_string())
        .bind(self.probe)
        .execute(&self.pool)
        .await?;
        Ok(device)
    }

    /// A monitor of the device that opens an incident when all `filters` are met.
    pub(super) async fn monitor(&self, device: Uuid, filters: Value) -> Result<Uuid, TestError> {
        let of_device = ("networkDeviceMonitor", json!({ "networkDeviceId": device }));
        let steps = single_criteria_steps("step", "met", &self.seeded, filters, Some(of_device));
        seed_monitor(
            &self.pool,
            &self.store,
            &self.seeded,
            monitor_type::NETWORK_DEVICE,
            steps,
            None,
            true,
        )
        .await
    }

    async fn send(&self, trap: Value) -> TestResult {
        process_snmp_trap(&self.pool, None, &self.evaluator, self.probe, trap).await?;
        Ok(())
    }

    /// Why each incident of the monitor was opened.
    pub(super) async fn incidents(&self, monitor: Uuid) -> Result<Vec<String>, TestError> {
        Ok(sqlx::query_scalar(
            r#"SELECT i."rootCause" FROM "Incident" i
               JOIN "IncidentMonitor" m ON m."incidentId" = i."_id" WHERE m."monitorId" = $1"#,
        )
        .bind(monitor)
        .fetch_all(&self.pool)
        .await?)
    }
}

/// One of net-snmp's traps from `address`, as a probe sends it on.
fn net_snmp_trap(name: &str, address: &str) -> Result<Value, TestError> {
    let traps: Vec<Value> = serde_json::from_str(NET_SNMP_TRAPS)?;
    let trap = traps.iter().find(|trap| trap["name"] == name);
    let trap = trap.ok_or("no trap has this name")?;
    Ok(json!({
        "sourceIpAddress": address,
        "trapOid": trap["trapOid"],
        "snmpVersion": trap["version"],
        "community": "public",
        "receivedAt": Utc::now().to_rfc3339(),
        "varbinds": [
            { "oid": "1.3.6.1.2.1.1.3.0", "value": "4242" },
            { "oid": "1.3.6.1.6.3.1.1.4.1.0", "value": trap["trapOid"] },
            { "oid": TEMPERATURE, "value": trap["value"] },
        ],
    }))
}

/// Issues #17353 and #17354: a trap said that a room is too hot or that a UPS runs on battery, and
/// no monitor that waited for it opened an incident.
#[tokio::test]
async fn a_trap_opens_the_incident_of_what_its_varbind_says() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    for (number, (trap, filter_type, value, finding)) in [
        (
            "a gauge above the threshold",
            "Greater Than",
            "40",
            Some("\"42\" is above 40"),
        ),
        ("a gauge below the threshold", "Greater Than", "40", None),
        (
            "text that ends in a null",
            "Contains",
            "On battery",
            Some("\"On battery power\" contains On battery"),
        ),
        (
            "text filled up with nulls",
            "Equal To",
            "Fan 1 failed",
            Some("\"Fan 1 failed\" is equal to Fan 1 failed"),
        ),
        (
            "an umlaut",
            "Contains",
            "Gerät",
            Some("\"Stromausfall am Gerät\" contains Gerät"),
        ),
        (
            "a MAC address",
            "Equal To",
            "00 11 22 AA BB CC",
            Some("\"00 11 22 AA BB CC\" is equal to 00 11 22 AA BB CC"),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let address = format!("10.9.0.{}", number + 1);
        let device = network.device(&address).await?;
        let filter = json!([{
            "checkOn": "SNMP Trap Varbind Value",
            "filterType": filter_type,
            "value": value,
            "snmpMonitorOptions": { "oid": TEMPERATURE },
        }]);
        let monitor = network.monitor(device, filter).await?;
        network.send(net_snmp_trap(trap, &address)?).await?;

        let incidents = network.incidents(monitor).await?;
        let expected = finding.map(|finding| {
            format!(
                "SNMP trap 1.3.6.1.4.1.318.0.5 from {address}: varbind {TEMPERATURE} = {finding}."
            )
        });
        assert_eq!(incidents.len(), usize::from(expected.is_some()), "{trap}");
        for (incident, expected) in incidents.iter().zip(&expected) {
            assert!(incident.contains(expected), "{trap}: {incident}");
        }
    }
    Ok(())
}

/// Issue #18182: archiving a device takes it off the list, and it goes on collecting. Its traps are
/// its own, on a project's probe and on one that all projects share.
#[tokio::test]
async fn the_traps_of_an_archived_device_are_judged_by_its_monitors() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    for (address, is_shared) in [("10.9.1.1", false), ("10.9.1.2", true)] {
        sqlx::query(
            r#"UPDATE "Probe" SET "isGlobalProbe" = $2,
                   "projectId" = CASE WHEN $2 THEN NULL ELSE "projectId" END
               WHERE "_id" = $1"#,
        )
        .bind(network.probe)
        .bind(is_shared)
        .execute(&network.pool)
        .await?;
        let device = network.device(address).await?;
        sqlx::query(r#"UPDATE "NetworkDevice" SET "isArchived" = TRUE WHERE "_id" = $1"#)
            .bind(device)
            .execute(&network.pool)
            .await?;
        let on_battery = json!([{
            "checkOn": "SNMP Trap Varbind Value", "filterType": "Contains",
            "value": "On battery", "snmpMonitorOptions": { "oid": TEMPERATURE },
        }]);
        let monitor = network.monitor(device, on_battery).await?;
        let trap = net_snmp_trap("text that ends in a null", address)?;
        let (pool, evaluator) = (&network.pool, &network.evaluator);
        let filed = process_snmp_trap(pool, None, evaluator, network.probe, trap).await?;
        assert_eq!(filed.matched_device_ids, [device], "{address}");
        assert_eq!(network.incidents(monitor).await?.len(), 1, "{address}");
    }
    Ok(())
}

/// "Not" is said of all the varbinds in scope at once, so also of a trap that carries none: a trap
/// of another kind is not about a test, whatever it carries.
#[test]
fn a_negative_filter_is_met_when_no_varbind_is_what_it_excludes() -> TestResult {
    let judge = |varbinds: Value, filter_type: &str, value: Value, oid: &str| {
        let monitor = JudgedMonitor {
            monitor_type: monitor_type::NETWORK_DEVICE,
            now: Utc::now(),
        };
        let trap = json!({ "snmpTrapResponse": {
            "trapOid": "1.3.6.1.4.1.318.0.5",
            "sourceIpAddress": "192.0.2.10",
            "varbinds": varbinds,
        }});
        let filter = json!({
            "checkOn": "SNMP Trap Varbind Value",
            "filterType": filter_type,
            "value": value,
            "snmpMonitorOptions": { "oid": oid },
        });
        let filter = filter.as_object().cloned().unwrap_or_else(Map::new);
        let found = judge_extended_filter(monitor, &trap, &filter);
        found.map(|found| found.map(|found| found.to_string()))
    };
    let status = "1.3.6.1.4.1.318.7.1";
    let two = json!([
        { "oid": format!("{status}.0"), "value": "IPSec tunnel up" },
        { "oid": format!("{status}.1"), "value": "42" },
    ]);
    let other = json!([{ "oid": "1.3.6.1.4.1.318.70.1", "value": "42" }]);
    for (varbinds, filter_type, value, met) in [
        (&other, "Not Equal To", json!("42"), true),
        (&other, "Not Contains", json!("IPSec"), true),
        (&other, "Is Empty", json!(null), true),
        (&other, "Equal To", json!("42"), false),
        (&other, "Greater Than", json!("9"), false),
        (&other, "Is Not Empty", json!(null), false),
        (&two, "Not Equal To", json!("42.0"), false),
        (&two, "Not Equal To", json!("41"), true),
        (&two, "Not Contains", json!("IPSec"), false),
        (&two, "Not Contains", json!("ipsec"), true),
        (&two, "Is Empty", json!(null), false),
        (&two, "Equal To", json!("42"), true),
        (&two, "Not Contains", json!(""), false),
        (&other, "Not Contains", json!(""), false),
    ] {
        // Devices and people write an OID with and without the dot in front.
        for oid in [status.to_string(), format!(".{status}")] {
            let finding = judge(varbinds.clone(), filter_type, value.clone(), &oid)?;
            assert_eq!(finding.is_some(), met, "{filter_type} {value}: {finding:?}");
        }
    }
    assert_eq!(
        judge(other, "Not Contains", json!("IPSec"), status)?.as_deref(),
        Some(
            "SNMP trap 1.3.6.1.4.1.318.0.5 from 192.0.2.10: \
             no varbind under 1.3.6.1.4.1.318.7.1 contains IPSec."
        )
    );
    Ok(())
}

/// Issue #17687: whoever was paged by the port-monitor policy of a switch read the OID of a trap,
/// and neither the counter that crossed its threshold nor the port.
#[tokio::test]
async fn the_alarm_of_a_switch_says_which_counter_crossed_its_threshold_on_which_port() -> TestResult
{
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    const CREDIT_LOSS_ROSE: &str = "1.3.6.1.2.1.16.29.2.0.1";
    let credit_loss = json!([
        { "oid": "1.3.6.1.2.1.16.29.1.1.1.1.3.4", "value": "1.3.6.1.4.1.9.9.289.1.2.1.1.37.16793600" },
        { "oid": "1.3.6.1.2.1.16.29.1.1.1.1.5.4", "value": "3" },
        { "oid": "1.3.6.1.2.1.16.29.1.1.1.1.8.4", "value": "1" },
        { "oid": "1.3.6.1.2.1.16.29.1.1.1.1.9.4", "value": "0" },
    ]);
    let link_down = json!([{ "oid": "1.3.6.1.2.1.2.2.1.1.16793600", "value": "16793600" }]);
    for (address, walked_as, trap_oid, varbinds, reason, interface) in [
        (
            "10.9.7.1",
            Some("esx13-hba0"),
            CREDIT_LOSS_ROSE,
            &credit_loss,
            "Alarm: Credit loss on esx13-hba0 rose past its threshold (value 3, threshold 1). SNMP trap 1.3.6.1.2.1.16.29.2.0.1 received from 10.9.7.1.",
            "esx13-hba0",
        ),
        (
            "10.9.7.2",
            None,
            CREDIT_LOSS_ROSE,
            &credit_loss,
            "Alarm: Credit loss on fc1/5 rose past its threshold (value 3, threshold 1). SNMP trap 1.3.6.1.2.1.16.29.2.0.1 received from 10.9.7.2.",
            "fc1/5",
        ),
        (
            "10.9.7.3",
            None,
            "1.3.6.1.6.3.1.1.5.3",
            &link_down,
            "SNMP trap 1.3.6.1.6.3.1.1.5.3 received from 10.9.7.3.",
            "ifIndex 16793600",
        ),
    ] {
        let device = network.device(address).await?;
        if let Some(name) = walked_as {
            sqlx::query(
                r#"INSERT INTO "NetworkInterface" ("_id", "version", "projectId",
                                                  "networkDeviceId", "interfaceIndex", "name")
                   VALUES ($1, 1, $2, $3, 16793600, $4)"#,
            )
            .bind(Uuid::new_v4())
            .bind(network.seeded.project_id)
            .bind(device)
            .bind(name)
            .execute(&network.pool)
            .await?;
        }
        let filter = json!([{
            "checkOn": "SNMP Trap Received (Trap OID)",
            "filterType": "Equal To",
            "value": trap_oid,
        }]);
        let monitor = network.monitor(device, filter).await?;
        network
            .send(json!({
                "sourceIpAddress": address,
                "trapOid": trap_oid,
                "receivedAt": Utc::now().to_rfc3339(),
                "varbinds": varbinds,
            }))
            .await?;
        let incidents = network.incidents(monitor).await?;
        assert_eq!(incidents.len(), 1, "{address}");
        // The cause is Markdown: what is not a letter or a digit may have a backslash before it.
        let cause = incidents[0].replace('\\', "");
        assert!(cause.contains(reason), "{cause}");
        assert!(cause.contains(&format!("Trap Interface: {interface}")), "{cause}");
    }
    Ok(())
}
