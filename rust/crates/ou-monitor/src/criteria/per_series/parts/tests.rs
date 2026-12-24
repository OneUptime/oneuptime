//! Issue #17744: a criteria on every port, optic, disk or table row is judged on all of them,
//! however many a machine has.

use super::super::tests::{device_filter, judge, parts_met, step_with};
use super::*;
use crate::history::SeriesSample;
use crate::monitor_metrics::names;
use chrono::Duration as ChronoDuration;
use std::error::Error;
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn Error>>;

/// More than the hundred that were judged once.
const MANY: usize = 250;

/// The most ports a walk reads.
const MOST_PORTS: usize = 16_384;

fn port(n: usize, is_up: bool) -> Value {
    json!({
        "interfaceIndex": n,
        "name": format!("Gi1/{n}"),
        "isAdministrativelyUp": true,
        "isOperationallyUp": is_up
    })
}

fn optic(n: usize, is_present: bool) -> Value {
    json!({
        "interfaceIndex": n,
        "interfaceName": format!("Gi1/{n}"),
        "isPresent": is_present,
        "missingPolls": if is_present { 0 } else { 5 }
    })
}

/// A table of power supplies.
fn power_supplies(rows: impl IntoIterator<Item = bool>) -> Value {
    let rows = rows.into_iter().enumerate().map(|(at, is_healthy)| {
        json!({
            "index": format!("{}", at + 1),
            "label": format!("PSU {}", at + 1),
            "cells": { "1.2.3": { "isHealthy": is_healthy } }
        })
    });
    json!({
        "key": "psu",
        "name": "Power Supplies",
        "columns": [{ "oid": "1.2.3", "name": "Status", "healthyValues": ["1"] }],
        "rows": rows.collect::<Vec<Value>>()
    })
}

fn on_every_port(check_on: &str) -> Value {
    device_filter(check_on, json!({ "interfaceName": "*" }))
}

fn packet_loss_above(percent: u32) -> Value {
    json!({
        "checkOn": extra_check_on::ICMP_PACKET_LOSS,
        "filterType": "Greater Than",
        "value": percent
    })
}

/// `step` with the condition of its only criteria.
fn with_condition(mut step: Value, condition: &str) -> Value {
    step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0]["value"]
        ["filterCondition"] = json!(condition);
    step
}

/// Only what is wrong with the last of them says that they are all looked at.
#[tokio::test]
async fn the_last_of_many_parts_is_judged() -> TestResult {
    let is_last = |n: usize| n == MANY;
    let ports: Vec<Value> = (1..=MANY).map(|n| port(n, !is_last(n))).collect();
    let optics: Vec<Value> = (1..=MANY).map(|n| optic(n, !is_last(n))).collect();
    let rows = power_supplies((1..=MANY).map(|n| !is_last(n)));
    let disks: Vec<Value> = (1..=MANY)
        .map(|n| {
            let used = if is_last(n) { 95 } else { 20 };
            json!({ "diskPath": format!("/data/{n}"), "percentUsed": used })
        })
        .collect();
    let full = json!({
        "checkOn": extra_check_on::DISK_USAGE_PERCENT,
        "filterType": "Greater Than",
        "value": 90,
        "serverMonitorOptions": { "diskPath": "*" }
    });
    let walk =
        |list: &str, parts: Value| json!({ "snmpResponse": { "isOnline": true, list: parts } });
    for (monitor_type, filter, check, label, name) in [
        (
            monitor_type::NETWORK_DEVICE,
            on_every_port(extra_check_on::SNMP_INTERFACE_IS_DOWN),
            walk("interfaces", json!(ports)),
            "interfaceName",
            format!("Gi1/{MANY}"),
        ),
        (
            monitor_type::NETWORK_DEVICE,
            on_every_port(extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED),
            walk("transceivers", json!(optics)),
            "interfaceName",
            format!("Gi1/{MANY}"),
        ),
        (
            monitor_type::NETWORK_DEVICE,
            device_filter(
                extra_check_on::SNMP_TABLE_ROW_UNHEALTHY,
                json!({ "tableKey": "psu", "tableRow": "*" }),
            ),
            walk("tables", json!([rows])),
            "snmpTableRow",
            format!("PSU {MANY}"),
        ),
        (
            monitor_type::SERVER,
            full,
            json!({ "basicInfrastructureMetrics": { "diskMetrics": disks } }),
            "diskPath",
            format!("/data/{MANY}"),
        ),
    ] {
        let step = step_with(&[("bad", "offline", json!([filter]))]);
        let (verdict, summary) = judge(monitor_type, &step, &check).await?;
        let named: Vec<Option<&Value>> = parts_met(&verdict, "bad")
            .into_iter()
            .map(|labels| labels.get(label))
            .collect();
        assert_eq!(named, [Some(&json!(name))]);
        let root_cause = &verdict.series_matches[0].root_cause;
        assert!(root_cause.contains(&name), "{root_cause}");
        // The card says how many there are, and has the one with the problem first.
        assert_eq!(summary.series_judged, Some(MANY), "{name}");
        let card = summary.series.ok_or("a Series card")?;
        assert_eq!(card.count, MANY);
        let first = card.rows.first().ok_or("a row")?;
        assert_eq!(first.labels.get(label), Some(&name));
    }
    Ok(())
}

/// "A port is down while the device loses packets": the loss is the device's, and counts for
/// every port that is down.
#[tokio::test]
async fn a_filter_about_no_part_counts_for_each_of_them() -> TestResult {
    let port_down = on_every_port(extra_check_on::SNMP_INTERFACE_IS_DOWN);
    let online = json!({ "checkOn": extra_check_on::SNMP_IS_ONLINE, "filterType": "True" });
    let filters = json!([packet_loss_above(50), port_down, online]);
    let step = with_condition(step_with(&[("bad", "offline", filters)]), "All");
    let ports: Vec<Value> = (1..=MANY).map(|n| port(n, n % 2 == 0)).collect();
    for (loss, down) in [(80, MANY / 2), (10, 0)] {
        let check = json!({
            "isOnline": true,
            "pingResponse": { "isReachable": true, "packetLossPercent": loss },
            "snmpResponse": { "isOnline": true, "interfaces": ports }
        });
        let (verdict, summary) = judge(monitor_type::NETWORK_DEVICE, &step, &check).await?;
        assert_eq!(verdict.series_matches.len(), down, "{loss}");
        for met in &verdict.series_matches {
            let why = &met.root_cause;
            assert!(
                why.contains("Packet Loss") && why.contains("Is Down"),
                "{why}"
            );
        }
        // The log has each of the three with what it came to.
        let filters = &summary.criteria_results[0].filters;
        let met: Vec<bool> = filters.iter().map(|filter| filter.met).collect();
        assert_eq!(met, [loss == 80, true, true]);
    }
    Ok(())
}

#[tokio::test]
async fn the_most_ports_a_walk_reads_are_judged_in_the_time_of_one_pass() -> TestResult {
    let is_bad = |n: usize| n % 4_096 == 0;
    let ports: Vec<Value> = (1..=MOST_PORTS)
        .map(|n| {
            let mut port = port(n, !is_bad(n));
            port["utilizationPercent"] = json!(if is_bad(n) { 95 } else { 10 });
            port
        })
        .collect();
    let optics: Vec<Value> = (1..=MOST_PORTS).map(|n| optic(n, !is_bad(n))).collect();
    let mut busy = on_every_port(extra_check_on::SNMP_INTERFACE_UTILIZATION);
    busy["filterType"] = json!("Greater Than");
    busy["value"] = json!(90);
    let step = step_with(&[
        (
            "down",
            "offline",
            json!([on_every_port(extra_check_on::SNMP_INTERFACE_IS_DOWN)]),
        ),
        (
            "gone",
            "degraded",
            json!([on_every_port(extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED)]),
        ),
        ("busy", "degraded", json!([busy])),
    ]);
    let check = json!({ "snmpResponse": {
        "isOnline": true, "interfaces": ports, "transceivers": optics
    } });
    let started = Instant::now();
    let (verdict, summary) = judge(monitor_type::NETWORK_DEVICE, &step, &check).await?;
    let took = started.elapsed();
    let bad: Vec<Value> = (1..=MOST_PORTS)
        .filter(|n| is_bad(*n))
        .map(|n| json!({ "interfaceName": format!("Gi1/{n}") }))
        .collect();
    for criteria in ["down", "gone", "busy"] {
        let met: Vec<Value> = parts_met(&verdict, criteria)
            .into_iter()
            .map(|labels| json!(labels))
            .collect();
        assert_eq!(met, bad, "{criteria}");
    }
    assert_eq!(summary.series_judged, Some(MOST_PORTS));
    // Judged on the whole check, each port would look for itself among all of them.
    assert!(took < Duration::from_secs(60), "{took:?}");
    Ok(())
}

/// A window over the checks of a port has its own ones alone, also of the last port.
#[tokio::test]
async fn a_criteria_that_looks_back_is_judged_on_the_checks_of_each_part() -> TestResult {
    let now = Utc::now();
    let history = InMemoryMonitorSeriesReader::new();
    let device = Uuid::from_u128(7);
    for n in 1..=MANY {
        for minutes_ago in 0..=5 {
            let value = if n == MANY { 95.0 } else { 20.0 };
            history.push(
                device,
                names::SNMP_INTERFACE_UTILIZATION,
                SeriesSample {
                    time: now - ChronoDuration::minutes(minutes_ago),
                    value,
                    probe_id: None,
                },
                [("interfaceName".to_string(), format!("Gi1/{n}"))].into(),
            );
        }
    }
    let mut busy = on_every_port(extra_check_on::SNMP_INTERFACE_UTILIZATION);
    busy["filterType"] = json!("Greater Than");
    busy["value"] = json!(90);
    busy["evaluateOverTime"] = json!(true);
    // What this check measured alone meets it for none.
    let ports: Vec<Value> = (1..=MANY)
        .map(|n| {
            let mut port = port(n, true);
            port["utilizationPercent"] = json!(1);
            port
        })
        .collect();
    let check = json!({ "snmpResponse": { "isOnline": true, "interfaces": ports } });
    for asked in ["All Values", "Any Value", "Average", "Percentile"] {
        busy["evaluateOverTimeOptions"] =
            json!({ "timeValueInMinutes": 5, "evaluateOverTimeType": asked });
        let step = step_with(&[("busy", "offline", json!([busy]))]);
        let steps = json!({ "value": {
            "defaultMonitorStatusId": "online",
            "monitorStepsInstanceArray": [{ "value": step }]
        } });
        let ctx = AsyncJudgeContext {
            monitor_id: device,
            series_reader: Some(&history),
            ..context(monitor_type::NETWORK_DEVICE, now, &steps)
        };
        let step = step.as_object().ok_or("a step")?;
        let (verdict, _) = judge_step_async(&ctx, step, &check).await?;
        let met: Vec<Value> = parts_met(&verdict, "busy")
            .into_iter()
            .map(|labels| json!(labels))
            .collect();
        assert_eq!(
            met,
            [json!({ "interfaceName": format!("Gi1/{MANY}") })],
            "{asked}"
        );
    }
    Ok(())
}

fn context<'a>(
    monitor_type: &'a str,
    now: DateTime<Utc>,
    steps: &'a Value,
) -> AsyncJudgeContext<'a> {
    AsyncJudgeContext {
        monitor: JudgedMonitor { monitor_type, now },
        project_id: Uuid::nil(),
        monitor_id: Uuid::nil(),
        probe_id: None,
        monitoring_interval: Some("* * * * *"),
        monitor_steps: steps,
        keep_response_content: false,
        series_reader: None,
        criteria_in_effect: None,
        receiving_coverage: None,
    }
}

/// Numbers that look random and are the same on every run.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % sides as u64) as usize
    }

    fn one_of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.roll(all.len())]
    }
}

/// A machine whose parts have names that are easy to take for each other: one port is called on
/// the device what another is named, capitals and blanks differ, rows have the name or the index
/// of another.
fn confusing_machine(dice: &mut Dice) -> Value {
    const PORTS: [&str; 8] = [
        "Gi1/1", "gi1/1", " Gi1/1 ", "Gi1/2", "Uplink", "uplink ", "Ä1", "",
    ];
    const PATHS: [&str; 9] = [
        "/", "/data", "/data/", " /data ", "C:", "c:\\", "C:/", "/Data", "",
    ];
    const ROWS: [&str; 8] = [
        "1", "2", "PSU 1", "psu 1", " PSU 1", "index:1", "INDEX:2", "",
    ];
    let named = |dice: &mut Dice, name: &str, alias: &str| {
        let mut port = json!({
            name: dice.one_of(&PORTS),
            "isAdministrativelyUp": dice.roll(4) > 0,
            "isOperationallyUp": dice.roll(2) == 0,
            "utilizationPercent": dice.roll(100),
            "errorsPerSecond": dice.roll(10),
            "isPresent": dice.roll(2) == 0,
            "missingPolls": dice.roll(6),
            "health": dice.one_of(&["ok", "warning", "alarm", ""]),
            "measurements": { "rxPower": { "readings": [{ "value": -(dice.roll(30) as i64) }] } }
        });
        if dice.roll(2) == 0 {
            port[alias] = json!(dice.one_of(&PORTS));
        }
        port
    };
    let ports: Vec<Value> = (0..dice.roll(9))
        .map(|_| named(dice, "name", "alias"))
        .collect();
    let optics: Vec<Value> = (0..dice.roll(9))
        .map(|_| named(dice, "interfaceName", "interfaceAlias"))
        .collect();
    let disks: Vec<Value> = (0..dice.roll(7))
        .map(|_| {
            json!({
                "diskPath": dice.one_of(&PATHS),
                "device": dice.one_of(&PATHS),
                "percentUsed": dice.roll(100)
            })
        })
        .collect();
    let table = |dice: &mut Dice, key: &str| {
        let rows: Vec<Value> = (0..dice.roll(7))
            .map(|_| {
                json!({
                    "index": dice.one_of(&ROWS),
                    "label": dice.one_of(&ROWS),
                    "cells": { "1.2.3": {
                        "isHealthy": dice.roll(2) == 0,
                        "value": dice.roll(100),
                        "displayValue": "shown"
                    } }
                })
            })
            .collect();
        json!({
            "key": key,
            "name": key,
            "columns": [{ "oid": "1.2.3", "name": "Status", "healthyValues": ["1"] }],
            "rows": rows
        })
    };
    let tables = [table(dice, "psu"), table(dice, "Fans"), table(dice, "psu")];
    json!({
        "basicInfrastructureMetrics": { "diskMetrics": disks },
        "snmpResponse": {
            "isOnline": true, "interfaces": ports, "transceivers": optics, "tables": tables
        }
    })
}

/// A part sees nothing of a check but itself, and a filter on it makes the same of that as it
/// makes of the whole check.
#[tokio::test]
async fn a_part_is_judged_on_what_it_sees_as_on_the_whole_check() -> TestResult {
    let on = |check_on: &str, filter_type: &str, options: Value| {
        let mut filter = device_filter(check_on, options);
        filter["filterType"] = json!(filter_type);
        filter["value"] = json!(50);
        filter
    };
    let every_port = json!({ "interfaceName": "*" });
    let of_readings = json!({ "interfaceName": "*", "transceiverReading": "rxPower" });
    let every_row =
        |key: &str| json!({ "tableKey": key, "tableRow": "*", "tableColumnOid": "1.2.3" });
    let of_devices = [
        on(
            extra_check_on::SNMP_INTERFACE_IS_DOWN,
            "True",
            every_port.clone(),
        ),
        on(
            extra_check_on::SNMP_INTERFACE_IS_DOWN,
            "False",
            every_port.clone(),
        ),
        on(
            extra_check_on::SNMP_INTERFACE_UTILIZATION,
            "Greater Than",
            every_port.clone(),
        ),
        on(
            extra_check_on::SNMP_INTERFACE_ERRORS,
            "Less Than",
            every_port.clone(),
        ),
        on(
            extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED,
            "True",
            every_port.clone(),
        ),
        on(
            extra_check_on::SNMP_TRANSCEIVER_ALARM,
            "True",
            every_port.clone(),
        ),
        on(
            extra_check_on::SNMP_TRANSCEIVER_WARNING,
            "False",
            every_port,
        ),
        on(
            extra_check_on::SNMP_TRANSCEIVER_READING,
            "Less Than",
            of_readings,
        ),
        on(
            extra_check_on::SNMP_TABLE_ROW_UNHEALTHY,
            "True",
            every_row("PSU"),
        ),
        on(
            extra_check_on::SNMP_TABLE_ROW_UNHEALTHY,
            "False",
            every_row("fans "),
        ),
        on(
            extra_check_on::SNMP_TABLE_VALUE,
            "Greater Than",
            every_row("psu"),
        ),
    ];
    let of_servers = [json!({
        "checkOn": extra_check_on::DISK_USAGE_PERCENT,
        "filterType": "Greater Than",
        "value": 50,
        "serverMonitorOptions": { "diskPath": "*" }
    })];
    let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
    let steps = json!({});
    let step_scope = MonitorStepSeriesScope::for_step("step", &steps);
    let mut compared = [0_usize; 2];
    for _ in 0..400 {
        let check = confusing_machine(&mut dice);
        for (monitor_type, filters) in [
            (monitor_type::NETWORK_DEVICE, &of_devices[..]),
            (monitor_type::SERVER, &of_servers[..]),
        ] {
            let ctx = context(monitor_type, Utc::now(), &steps);
            let made = StepCheck::read_back(&ctx, &check);
            let mut view = PartView::new(&check);
            for filter in filters {
                let criteria = json!({ "filterCondition": "Any", "filters": [filter] });
                let criteria = criteria.as_object().ok_or("a criteria")?;
                let asked = AskedOfParts::of(monitor_type, criteria);
                let parts = PartsOfCheck::read(&check, std::slice::from_ref(&asked));
                let filter = filter.as_object().ok_or("a filter")?;
                for part in parts.of(&asked).ok_or("parts")? {
                    let of_part = part.name.in_place_of_every_one(filter);
                    let mut judged = Vec::new();
                    for response in [&check, view.of(&part.name)] {
                        let input = AsyncCriteriaEvalInput {
                            step_id: "step",
                            step_scope: &step_scope,
                            check: &made,
                            response,
                            criteria,
                            criteria_already_in_effect: false,
                        };
                        judged.push(judge_filter_async(&ctx, &input, &of_part).await?);
                    }
                    assert_eq!(judged[0], judged[1], "{of_part:?} on {check}");
                    compared[usize::from(judged[0].is_met)] += 1;
                }
            }
        }
    }
    // Both answers came up often enough to mean something.
    assert!(compared.iter().all(|count| *count > 2_000), "{compared:?}");
    Ok(())
}
