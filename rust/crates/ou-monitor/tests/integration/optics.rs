//! The optics in the ports of a switch (#17644, #17610): what is kept of them from poll to poll,
//! what the checks say of them, and what is charted. The fixtures hold what Node's own code kept
//! and said.

use super::complete_monitoring::{
    attach_probe, build_evaluator_and_store, seed_monitor, seed_probe_row, seed_project_fixture,
    single_criteria_steps,
};
use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::testing::fresh_pool;
use ou_monitor::criteria::JudgedMonitor;
use ou_monitor::criteria_types::{judge_extended_filter, monitor_type};
use ou_monitor::evaluator::PgMonitorEvaluator;
use ou_monitor::network_device_walk::process_network_device_poll;
use ou_monitor::snmp_transceivers::merge_transceiver_snapshot;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

/// Switches polled one time after the other: what Node's `NetworkDeviceWalkUtil` stored of their
/// optics after each poll (nothing: it left what was stored alone), and what it let the criteria
/// judge where that was something else.
const NODE_OPTICS: &str = include_str!("../fixtures/node_optics.json");
/// What Node's `SnmpTransceiverCriteria` said of sets of optics for each of the filters.
const NODE_CRITERIA: &str = include_str!("../fixtures/node_optic_criteria.json");

/// The value with every number as a decimal: Node writes -5 where Rust writes -5.0.
fn in_decimals(value: &Value) -> Value {
    match value {
        Value::Number(number) => json!(number.as_f64()),
        Value::Array(items) => items.iter().map(in_decimals).collect(),
        Value::Object(fields) => fields
            .iter()
            .map(|(name, value)| (name.clone(), in_decimals(value)))
            .collect(),
        other => other.clone(),
    }
}

fn list(value: &Value) -> TestResult<&[Value]> {
    Ok(value.as_array().ok_or("a list")?)
}

#[test]
fn optics_are_kept_as_node_keeps_them() -> TestResult {
    let cases: Value = serde_json::from_str(NODE_OPTICS)?;
    for case in list(&cases)? {
        let mut stored = case["stored"].clone();
        for poll in list(&case["polls"])? {
            let at: DateTime<Utc> = poll["at"].as_str().ok_or("a time")?.parse()?;
            let mut response = poll["snmpResponse"].clone();
            let kept = json!(merge_transceiver_snapshot(&mut response, Some(&stored), at));
            let when = format!("{} at {at}", case["name"]);
            assert_eq!(in_decimals(&kept), in_decimals(&poll["stored"]), "{when}");
            let judged = in_decimals(&response["transceivers"]);
            let by_node = poll.get("judged").unwrap_or(&poll["stored"]);
            assert_eq!(judged, in_decimals(by_node), "judged of {when}");
            if !kept.is_null() {
                stored = kept;
            }
        }
    }
    Ok(())
}

/// A switch that numbers its ports anew when it starts: each optic stays with the port it is in,
/// its light is compared with its own, and none counts as pulled out of the port that has its
/// number now. A port that was only renamed keeps its optic too, and so does one whose name a probe
/// wrote in hex and reads as text now (#17787).
#[test]
fn an_optic_stays_with_its_port_when_the_ports_get_other_numbers() -> TestResult {
    let poll = |stored: Option<&Value>, day: u32, ports: Value, light: &[(i64, f64)]| {
        let ports = ports.as_object().into_iter().flatten().map(|(name, index)| {
            json!({ "interfaceIndex": index, "name": name, "isAdministrativelyUp": true })
        });
        let optics = light.iter().map(|(index, dbm)| {
            json!({
                "interfaceIndex": index,
                "measurements": { "rxPower": { "readings": [{ "value": dbm }] } },
            })
        });
        let mut response = json!({
            "isOnline": true, "transceiverSource": "JUNIPER-DOM-MIB",
            "interfaces": ports.collect::<Vec<Value>>(),
            "transceiverResults": optics.collect::<Vec<Value>>(),
        });
        let at = Utc.with_ymd_and_hms(2026, 3, day, 12, 0, 0).single()?;
        merge_transceiver_snapshot(&mut response, stored, at)
    };
    let told = |optics: &Value| -> Vec<Value> {
        let optics = optics.as_array().into_iter().flatten().map(|optic| {
            let days = &optic["rxPowerHistory"]["dailyAverageDbm"];
            json!([
                optic["interfaceIndex"],
                optic["interfaceName"],
                optic["isPresent"],
                days
            ])
        });
        optics.collect()
    };

    let ports = json!({ "Te1/1": 1, "Te1/2": 2 });
    let stored = poll(None, 1, ports, &[(1, -4.0), (2, -9.0)]).ok_or("optics")?;
    let ports = json!({ "Te1/2": 1, "Gi0/1": 2, "Te1/1": 7 });
    let stored = poll(Some(&stored), 2, ports, &[(1, -9.5), (7, -4.5)]).ok_or("optics")?;
    assert_eq!(
        told(&stored),
        [
            json!([1, "Te1/2", true, [-9.0, -9.5]]),
            json!([7, "Te1/1", true, [-4.0, -4.5]]),
        ]
    );
    let ports = json!({ "Uplink": 1, "Gi0/1": 2, "Te1/1": 7 });
    let stored = poll(Some(&stored), 3, ports, &[(1, -9.75), (7, -4.75)]).ok_or("optics")?;
    assert_eq!(
        told(&stored),
        [
            json!([1, "Uplink", true, [-9.0, -9.5, -9.75]]),
            json!([7, "Te1/1", true, [-4.0, -4.5, -4.75]]),
        ]
    );
    let ports = json!({ "42:c3:bc:72:6f": 1 });
    let stored = poll(None, 1, ports, &[(1, -4.0)]).ok_or("optics")?;
    let ports = json!({ "Te1/2": 1, "Büro": 7 });
    let stored = poll(Some(&stored), 2, ports, &[(7, -4.5)]).ok_or("optics")?;
    assert_eq!(told(&stored), [json!([7, "Büro", true, [-4.0, -4.5]])]);
    Ok(())
}

#[test]
fn the_checks_of_optics_say_what_node_says() -> TestResult {
    let node: Value = serde_json::from_str(NODE_CRITERIA)?;
    let filters = list(&node["filters"])?;
    for set in list(&node["sets"])? {
        let check = json!({
            "snmpResponse": { "isOnline": true, "transceivers": set["transceivers"] },
        });
        for (filter, by_node) in filters.iter().zip(list(&set["says"])?) {
            let monitor = JudgedMonitor {
                monitor_type: monitor_type::NETWORK_DEVICE,
                now: Utc::now(),
            };
            let fields = filter.as_object().ok_or("a filter")?;
            let said = judge_extended_filter(monitor, &check, fields)?;
            let said = said.map(|said| said.to_string());
            assert_eq!(&json!(said), by_node, "{} for {filter}", set["name"]);
        }
    }
    Ok(())
}

/// A switch with an optic in each of two ports, polled once a minute, and a monitor that opens an
/// incident for each optic that meets a condition.
struct Switch {
    pool: PgPool,
    project: Uuid,
    device: Uuid,
    probe: Uuid,
    evaluator: PgMonitorEvaluator,
    started: DateTime<Utc>,
}

/// What a poll finds of the switch.
enum Found<'a> {
    NoAnswer,
    OpticsUnread,
    /// The ports that were walked, and those with an optic that was read.
    Optics(&'a [i64], &'a [i64]),
}

impl Switch {
    async fn with_condition(pool: &PgPool, condition: Value) -> TestResult<Self> {
        let seeded = seed_project_fixture(pool).await?;
        let project = seeded.project_id;
        let probe = seed_probe_row(pool, project, "Probe", "connected", false).await?;
        let device = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "NetworkDevice"
                 ("_id", "version", "projectId", "name", "slug", "hostname", "probeId")
               VALUES ($1, 1, $2, 'Core switch', $1::text, '10.20.0.1', $3)"#,
        )
        .bind(device)
        .bind(project)
        .bind(probe)
        .execute(pool)
        .await?;
        let lock = Arc::new(LocalCacheBackend::new(100));
        let (evaluator, store) = build_evaluator_and_store(pool, lock)?;
        let watched = json!({ "networkDeviceId": device });
        let watched = Some(("networkDeviceMonitor", watched));
        let steps = single_criteria_steps("step", "optics", &seeded, json!([condition]), watched);
        let kind = monitor_type::NETWORK_DEVICE;
        let monitor = seed_monitor(pool, &store, &seeded, kind, steps, None, true).await?;
        attach_probe(pool, project, monitor, probe, true).await?;
        Ok(Self {
            pool: pool.clone(),
            project,
            device,
            probe,
            evaluator,
            started: Utc::now(),
        })
    }

    async fn poll(
        &self,
        clickhouse: Option<&ClickHouseClient>,
        minute: i64,
        found: Found<'_>,
    ) -> TestResult {
        let walked = |ports: &[i64]| -> Value {
            let ports = ports.iter().map(|port| {
                json!({
                    "interfaceIndex": port, "name": format!("Te1/{port}"),
                    "alias": format!("Uplink {port}"),
                    "isAdministrativelyUp": true, "isOperationallyUp": true,
                })
            });
            json!({ "isOnline": true, "interfaces": ports.collect::<Vec<Value>>() })
        };
        let snmp = match found {
            Found::NoAnswer => json!({ "isOnline": false, "failureCause": "timeout" }),
            Found::OpticsUnread => {
                let mut snmp = walked(&[1, 2]);
                snmp["transceiverWalkFailure"] = json!("Transceiver walk timed out");
                snmp
            }
            Found::Optics(ports, read) => {
                let optics = read.iter().map(|port| {
                    json!({
                        "interfaceIndex": port, "vendor": "FS", "partNumber": "SFP-10GLR-31",
                        "serialNumber": format!("S{port}"),
                        "measurements": { "rxPower": { "readings": [{ "value": -4 - port }] } },
                    })
                });
                let mut snmp = walked(ports);
                snmp["transceiverResults"] = optics.collect();
                snmp["transceiverSource"] = json!("CISCO-ENTITY-SENSOR-MIB");
                snmp
            }
        };
        let report = json!({
            "networkDeviceId": self.device, "pollMode": "snmp",
            "isOnline": snmp["isOnline"], "snmpResponse": snmp,
        });
        let polled = process_network_device_poll(
            &self.pool,
            clickhouse,
            &self.evaluator,
            self.probe,
            report,
            self.at(minute),
        );
        assert_eq!(polled.await?.monitors_evaluated, 1);
        Ok(())
    }

    fn at(&self, minute: i64) -> DateTime<Utc> {
        self.started + Duration::minutes(minute)
    }

    async fn stored_optics(&self) -> Result<Value, sqlx::Error> {
        let stored = r#"SELECT "transceiverSnapshot" FROM "NetworkDevice" WHERE "_id" = $1"#;
        sqlx::query_scalar(stored)
            .bind(self.device)
            .fetch_one(&self.pool)
            .await
    }

    /// Why the incidents that are open now were opened.
    async fn open_incidents(&self) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT incident."rootCause" FROM "Incident" incident
               JOIN "IncidentState" state ON state."_id" = incident."currentIncidentStateId"
               WHERE incident."projectId" = $1 AND NOT state."isResolvedState"
               ORDER BY incident."seriesLabels"::text"#,
        )
        .bind(self.project)
        .fetch_all(&self.pool)
        .await
    }
}

/// A switch that is offline says nothing of its optics: none of them was pulled. One that is
/// pulled is told of when the next poll misses it too, and a poll that cannot read them changes
/// nothing of that.
#[tokio::test]
async fn only_an_optic_that_was_pulled_opens_an_incident() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let gone = json!({
        "checkOn": "SNMP Transceiver Not Detected", "filterType": "True",
        "snmpMonitorOptions": { "interfaceName": "*" },
    });
    let switch = Switch::with_condition(&pool, gone).await?;
    let (both, first) = (
        || Found::Optics(&[1, 2], &[1, 2]),
        || Found::Optics(&[1, 2], &[1]),
    );
    switch.poll(None, 0, both()).await?;
    let stored = switch.stored_optics().await?;
    assert_eq!(stored.as_array().map(Vec::len), Some(2));
    for minute in 1..=4 {
        switch.poll(None, minute, Found::NoAnswer).await?;
        assert_eq!(switch.open_incidents().await?, [""; 0], "minute {minute}");
        assert_eq!(switch.stored_optics().await?, stored);
    }
    switch.poll(None, 5, both()).await?;
    switch.poll(None, 6, first()).await?;
    assert_eq!(switch.open_incidents().await?, [""; 0]);

    switch.poll(None, 7, first()).await?;
    switch.poll(None, 8, Found::OpticsUnread).await?;
    let reasons = switch.open_incidents().await?;
    let [reason] = reasons.as_slice() else {
        return Err(format!("one incident, and not {reasons:?}").into());
    };
    let when = |minute: i64| switch.at(minute).format("%Y-%m-%dT%H:%M:%S%.3fZ");
    let expected = format!(
        "Transceiver no longer detected in Te1/2 (Uplink 2): it was FS SFP-10GLR-31, serial S2. \
         Missing for 2 polls (since {}), last seen {}. The port is enabled and the device still \
         answers SNMP.",
        when(6),
        when(5),
    );
    assert!(reason.contains(&expected), "{reason}");

    switch.poll(None, 9, both()).await?;
    assert_eq!(switch.open_incidents().await?, [""; 0]);
    Ok(())
}

/// The criteria judge the optics a poll could not read by what is stored of them, so that an open
/// incident stays open. The chart gets none of that again: it would show old readings as new ones.
#[tokio::test]
async fn only_the_optics_a_poll_read_are_charted() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let tables = fresh_clickhouse_tables(&["MetricItemV3"]).await?;
    let (_tables, clickhouse) = ou_testkit::or_skip!(tables);
    let dim = json!({
        "checkOn": "SNMP Transceiver Reading", "filterType": "Less Than", "value": "-5.5",
        "snmpMonitorOptions": { "interfaceName": "*", "transceiverReading": "rxPower" },
    });
    let switch = Switch::with_condition(&pool, dim).await?;
    for (minute, found) in [
        Found::Optics(&[1, 2], &[1, 2]),
        Found::Optics(&[1], &[1]),
        Found::OpticsUnread,
        Found::Optics(&[1, 2], &[1, 2]),
    ]
    .into_iter()
    .enumerate()
    {
        let minute = i64::try_from(minute)?;
        switch.poll(Some(&clickhouse), minute, found).await?;
        let reasons = switch.open_incidents().await?;
        let [reason] = reasons.as_slice() else {
            return Err(format!("one incident at minute {minute}, and not {reasons:?}").into());
        };
        let dim =
            "Te1/2 (Uplink 2) transceiver RX Power is -6.00\u{a0}dBm, which is less than -5.5.";
        assert!(reason.contains(dim), "{reason}");
    }
    let charted = format!(
        "SELECT attributes['interfaceName'] AS port, value,
                toInt64(round((toUnixTimestamp64Milli(time) - {}) / 60000)) AS minute
         FROM MetricItemV3 WHERE name = 'oneuptime.monitor.snmp.transceiver.rx.power'
         ORDER BY minute, port",
        switch.started.timestamp_millis()
    );
    let charted: Vec<Value> = clickhouse.query_json_rows(&charted).await?;
    let charted: Vec<(i64, &str, f64)> = charted
        .iter()
        .filter_map(|point| {
            let minute = &point["minute"];
            let minute = minute.as_i64().or_else(|| minute.as_str()?.parse().ok())?;
            Some((minute, point["port"].as_str()?, point["value"].as_f64()?))
        })
        .collect();
    assert_eq!(
        charted,
        [
            (0, "Te1/1", -5.0),
            (0, "Te1/2", -6.0),
            (1, "Te1/1", -5.0),
            (3, "Te1/1", -5.0),
            (3, "Te1/2", -6.0),
        ]
    );
    Ok(())
}
