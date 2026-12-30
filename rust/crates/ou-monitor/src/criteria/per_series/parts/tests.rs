//! Issue #17744: a criteria on every port, optic, disk or table row is judged on all of them,
//! however many a machine has. With "Any", each filter opens records for what it is about (#17822).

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

/// "A port is down while the device loses packets": the loss is the device's, and with "All" it
/// counts for every port that is down.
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
                why.contains("ICMP Packet Loss") && why.contains("interface(s) down"),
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

/// What met the criteria `bad`: each part by its name, and the machine itself as "itself", with
/// what its records say.
fn met_by(verdict: &StepVerdict) -> Vec<(String, String)> {
    verdict
        .series_matches
        .iter()
        .filter(|met| met.criteria_id == "bad")
        .map(|met| {
            let name = ["interfaceName", "snmpTableRow", "diskPath"]
                .iter()
                .find_map(|label| met.labels.get(*label))
                .and_then(Value::as_str);
            let is_whole = met.fingerprint == WHOLE_MONITOR_FINGERPRINT;
            let name = name.or(is_whole.then_some("itself")).unwrap_or_default();
            (name.to_string(), met.root_cause.clone())
        })
        .collect()
}

/// What the text of a record names as its reason: all of it of a part, and of the machine without
/// its reading below it.
fn reason(root_cause: &str) -> &str {
    let reason = root_cause
        .split_once("**Filter Conditions Met**")
        .map_or(root_cause, |(_, reason)| reason);
    reason.split("\n\n").next().unwrap_or_default()
}

/// The machines of these tests: a device whose port 2 is down and a server whose disk 2 is full,
/// when `is_part_bad`, of which the device loses `percent` of its packets, or the server uses as
/// much of its processor.
fn machine(monitor_type: &str, is_part_bad: bool, percent: u32) -> Value {
    if monitor_type == monitor_type::SERVER {
        let disk = |n: usize| {
            let used = if is_part_bad && n == 2 { 95 } else { 20 };
            json!({ "diskPath": format!("/data/{n}"), "percentUsed": used })
        };
        return json!({ "basicInfrastructureMetrics": {
            "cpuMetrics": { "percentUsed": percent },
            "diskMetrics": (1..=MANY).map(disk).collect::<Vec<Value>>()
        } });
    }
    let ports: Vec<Value> = (1..=MANY)
        .map(|n| port(n, !(is_part_bad && n == 2)))
        .collect();
    json!({
        "isOnline": true,
        "pingResponse": { "isReachable": true, "packetLossPercent": percent },
        "snmpResponse": { "isOnline": true, "interfaces": ports }
    })
}

fn disk_filter(filter_type: &str, value: u32) -> Value {
    json!({
        "checkOn": extra_check_on::DISK_USAGE_PERCENT,
        "filterType": filter_type,
        "value": value,
        "serverMonitorOptions": { "diskPath": "*" }
    })
}

fn processor(filter_type: &str, value: u32) -> Value {
    json!({
        "checkOn": extra_check_on::CPU_USAGE_PERCENT, "filterType": filter_type, "value": value
    })
}

/// A criteria on every part or the machine itself of each kind: its type, the filters, those of
/// the opposite that say when it is over, the name of the part that is bad, and what the records
/// say of a part and of the machine.
fn part_or_machine() -> [(&'static str, Value, Value, &'static str, [&'static str; 2]); 2] {
    let mut is_up = on_every_port(extra_check_on::SNMP_INTERFACE_IS_DOWN);
    is_up["filterType"] = json!("False");
    let mut loses_little = packet_loss_above(10);
    loses_little["filterType"] = json!("Less Than Or Equal To");
    let is_down = on_every_port(extra_check_on::SNMP_INTERFACE_IS_DOWN);
    [
        (
            monitor_type::NETWORK_DEVICE,
            json!([is_down, packet_loss_above(50)]),
            json!([is_up, loses_little]),
            "Gi1/2",
            ["interface(s) down", "Packet Loss"],
        ),
        (
            monitor_type::SERVER,
            json!([
                disk_filter("Greater Than", 90),
                processor("Greater Than", 50)
            ]),
            json!([
                disk_filter("Less Than Or Equal To", 80),
                processor("Less Than Or Equal To", 10)
            ]),
            "/data/2",
            ["Disk Usage", "CPU Usage"],
        ),
    ]
}

/// Issue #17822: "a port is down, or the device loses packets" opened one incident for each port
/// of a device that lost packets.
#[tokio::test]
async fn with_any_each_filter_opens_records_for_what_it_is_about() -> TestResult {
    for (monitor_type, filters, _, bad_part, [of_part, of_machine]) in part_or_machine() {
        let step = step_with(&[("bad", "offline", filters)]);
        for (is_part_bad, percent) in [(true, 80), (true, 5), (false, 80), (false, 5)] {
            let check = machine(monitor_type, is_part_bad, percent);
            let (verdict, summary) = judge(monitor_type, &step, &check).await?;
            let is_machine_bad = percent == 80;
            let expected = [(is_part_bad, bad_part), (is_machine_bad, "itself")];
            let expected = expected.iter().filter(|(is_bad, _)| *is_bad);
            let expected: Vec<&str> = expected.map(|(_, name)| *name).collect();
            let met = met_by(&verdict);
            let names: Vec<&str> = met.iter().map(|(name, _)| name.as_str()).collect();
            assert_eq!(names, expected, "{monitor_type}, {is_part_bad}, {percent}");
            // Each record says what is wrong with what it is about, and not with the other.
            for (name, why) in &met {
                let (says, leaves_out) = if name == "itself" {
                    (of_machine, of_part)
                } else {
                    (of_part, of_machine)
                };
                assert_eq!(why.contains("**Criteria Name**"), name == "itself", "{why}");
                let why = reason(why);
                assert!(why.contains(says) && !why.contains(leaves_out), "{why}");
            }
            // The log has both filters with what they came to, whatever each of them counts for.
            let in_log = &summary.criteria_results[0];
            assert_eq!(in_log.met, !expected.is_empty());
            let filters: Vec<bool> = in_log.filters.iter().map(|filter| filter.met).collect();
            assert_eq!(filters, [is_part_bad, is_machine_bad], "{in_log:?}");
            assert!(in_log
                .filters
                .iter()
                .all(|one| !one.message.is_empty() || !one.met));
            assert_eq!(summary.series_judged, Some(MANY));
        }
    }
    Ok(())
}

/// A filter on a kind of part says nothing of the parts of another kind.
#[tokio::test]
async fn with_any_a_part_is_judged_on_the_filters_of_its_kind() -> TestResult {
    let unhealthy = device_filter(
        extra_check_on::SNMP_TABLE_ROW_UNHEALTHY,
        json!({ "tableKey": "PSU", "tableRow": "*" }),
    );
    let filters = json!([
        on_every_port(extra_check_on::SNMP_INTERFACE_IS_DOWN),
        on_every_port(extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED),
        unhealthy,
        packet_loss_above(50)
    ]);
    let step = step_with(&[("bad", "offline", filters)]);
    let check = json!({
        "isOnline": true,
        "pingResponse": { "isReachable": true, "packetLossPercent": 80 },
        "snmpResponse": {
            "isOnline": true,
            "interfaces": [port(1, true), port(2, false), port(3, true)],
            "transceivers": [optic(1, true), optic(3, false)],
            "tables": [power_supplies([true, false, true])]
        }
    });
    let (verdict, summary) = judge(monitor_type::NETWORK_DEVICE, &step, &check).await?;
    let met = met_by(&verdict);
    let of: Vec<(&str, bool)> = met
        .iter()
        .map(|(name, why)| (name.as_str(), reason(why).contains("Transceiver")))
        .collect();
    assert_eq!(
        of,
        [
            ("Gi1/2", false),
            ("Gi1/3", true),
            ("PSU 2", false),
            ("itself", false)
        ]
    );
    // The log is of the first that met it, and has what the others came to beside it.
    let in_log = &summary.criteria_results[0];
    let filters: Vec<bool> = in_log.filters.iter().map(|filter| filter.met).collect();
    assert_eq!((in_log.met, filters.len()), (true, 4));
    assert!(filters[0] && filters[2] && filters[3], "{in_log:?}");
    Ok(())
}

/// Judges `check` on a monitor that is `offline` with records of the criteria `bad` open for the
/// series `open`, "" for the machine itself, and `behind` of them behind its status.
async fn judge_in_effect(
    monitor_type: &str,
    step: &Value,
    check: &Value,
    open: &[&str],
    behind: &[&str],
) -> Result<(StepVerdict, MonitorEvaluationSummary), Box<dyn Error>> {
    let steps = json!({ "value": {
        "defaultMonitorStatusId": "online",
        "monitorStepsInstanceArray": [{ "value": step }]
    } });
    let open = open.iter().map(|one| ("bad".to_string(), one.to_string()));
    let behind = behind.iter().map(ToString::to_string).collect();
    let in_effect = CriteriaInEffect::from_open_with_series(Some("offline".to_string()), [], open);
    let in_effect = in_effect.with_series_behind_status(behind);
    let ctx = AsyncJudgeContext {
        criteria_in_effect: Some(&in_effect),
        ..context(monitor_type, Utc::now(), &steps)
    };
    let step = step.as_object().ok_or("a step")?;
    Ok(judge_step_async(&ctx, step, check).await?)
}

/// The fingerprint of the part of `machine` that may be bad.
fn fingerprint_of(monitor_type: &str) -> String {
    let labels = match monitor_type {
        monitor_type::SERVER => json!({ "diskPath": "/data/2" }),
        _ => json!({ "interfaceName": "Gi1/2" }),
    };
    compute_series_fingerprint(labels.as_object().unwrap_or(&Map::new()))
}

/// `step` whose only criteria opens an incident, when `opens`, and recovers by `filters`.
fn that_recovers(mut step: Value, opens: bool, filters: &Value) -> Value {
    let criteria =
        &mut step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0]["value"];
    criteria["createIncidents"] = json!(opens);
    criteria["incidents"] = json!([{ "id": "incident" }]);
    criteria["recoveryFilters"] = filters.clone();
    criteria["recoveryFilterCondition"] = json!("All");
    step
}

/// The recovery condition the dashboard fills in is the opposite of every filter, all of them:
/// the port that is up again does not wait for the device to lose no more packets, nor the device
/// for the port. A filter that reads something else counts for both.
#[tokio::test]
async fn with_any_each_record_waits_for_the_recovery_of_what_it_is_about() -> TestResult {
    for (monitor_type, filters, over, bad_part, _) in part_or_machine() {
        let part = fingerprint_of(monitor_type);
        let whole = WHOLE_MONITOR_FINGERPRINT;
        let step = step_with(&[("bad", "offline", filters)]);
        let checks = [
            // Below what opens a record, and above what resolves one.
            (false, 30, vec!["itself"], vec![part.as_str()]),
            (true, 5, vec![bad_part], vec![whole]),
            (false, 5, vec![], vec![part.as_str(), whole]),
            (true, 30, vec![bad_part, "itself"], vec![]),
        ];
        for opens in [true, false] {
            let step = that_recovers(step.clone(), opens, &over);
            let (open, behind) = match opens {
                true => (vec![part.as_str(), ""], vec![]),
                false => (vec![], vec![part.as_str(), whole]),
            };
            for (is_part_bad, percent, holds, recovers) in &checks {
                let check = machine(monitor_type, *is_part_bad, *percent);
                let (verdict, _) =
                    judge_in_effect(monitor_type, &step, &check, &open, &behind).await?;
                let met = met_by(&verdict);
                let met: Vec<&str> = met.iter().map(|(name, _)| name.as_str()).collect();
                let of = format!("{monitor_type}, {opens}, {is_part_bad}, {percent}");
                assert_eq!(met, *holds, "{of}");
                let waits = verdict.series_behind_status.unwrap_or_default();
                for one in recovers {
                    assert!(!waits.iter().any(|behind| behind == one), "{of}: {waits:?}");
                }
            }
        }
        // One that reads something else counts for both: neither is over while it is not met.
        if monitor_type == monitor_type::NETWORK_DEVICE {
            let mut also = over.clone();
            let silent =
                json!({ "checkOn": extra_check_on::SNMP_IS_ONLINE, "filterType": "False" });
            also.as_array_mut().ok_or("filters")?.push(silent);
            let step = that_recovers(step.clone(), true, &also);
            let check = machine(monitor_type, false, 5);
            let open = [part.as_str(), ""];
            let (verdict, _) = judge_in_effect(monitor_type, &step, &check, &open, &[]).await?;
            let met = met_by(&verdict);
            let met: Vec<&str> = met.iter().map(|(name, _)| name.as_str()).collect();
            assert_eq!(met, [bad_part, "itself"]);
        }
    }
    Ok(())
}

/// What never met a criteria is not held by it, whatever set the status or has a record open.
#[tokio::test]
async fn with_any_a_criteria_holds_nothing_that_never_met_it() -> TestResult {
    for (monitor_type, filters, over, bad_part, _) in part_or_machine() {
        let part = fingerprint_of(monitor_type);
        let step = step_with(&[("bad", "offline", filters)]);
        // The machine is between the two lines, and was never above the upper one.
        let check = machine(monitor_type, true, 30);
        for opens in [true, false] {
            let step = that_recovers(step.clone(), opens, &over);
            let (open, behind) = match opens {
                true => (vec![part.as_str()], vec![part.as_str()]),
                false => (vec![], vec![part.as_str()]),
            };
            let (verdict, _) = judge_in_effect(monitor_type, &step, &check, &open, &behind).await?;
            let met = met_by(&verdict);
            let met: Vec<&str> = met.iter().map(|(name, _)| name.as_str()).collect();
            assert_eq!(met, [bad_part], "{monitor_type}, {opens}");
        }
    }
    Ok(())
}

/// A "*" that stands in the recovery condition alone makes no record for each part: the criteria
/// is on the machine, and so is its record.
#[tokio::test]
async fn a_criteria_with_every_part_in_its_recovery_condition_alone_is_judged_once() -> TestResult {
    for (monitor_type, filters, over, _, _) in part_or_machine() {
        let on_machine = json!([filters[1]]);
        // Another criteria has the monitor judged part by part.
        let step = step_with(&[
            ("bad", "offline", on_machine),
            ("other", "offline", filters),
        ]);
        let step = that_recovers(step, true, &over);
        let mut checks = vec![(true, 80, vec![], true), (false, 5, vec![""], false)];
        if monitor_type == monitor_type::NETWORK_DEVICE {
            // It asks of the device that no port is down.
            checks.push((true, 5, vec![""], true));
        }
        for (is_part_bad, percent, open, is_met) in checks {
            let check = machine(monitor_type, is_part_bad, percent);
            let (verdict, _) = judge_in_effect(monitor_type, &step, &check, &open, &[]).await?;
            let met = met_by(&verdict);
            let met: Vec<&str> = met.iter().map(|(name, _)| name.as_str()).collect();
            let expected = if is_met { vec!["itself"] } else { vec![] };
            assert_eq!(met, expected, "{monitor_type}, {is_part_bad}, {percent}");
        }
    }
    Ok(())
}

/// The margin between the criteria of a problem and the one that brings the monitor back holds
/// for the machine as for each of its parts, on a monitor that judges these one by one.
#[tokio::test]
async fn a_machine_that_is_between_two_criteria_keeps_the_status_it_caused() -> TestResult {
    let whole = WHOLE_MONITOR_FINGERPRINT;
    for (monitor_type, filters, over, _, _) in part_or_machine() {
        let part = fingerprint_of(monitor_type);
        // "Any port or the device", and one criteria for the machine beside one for its parts.
        let as_any = [
            ("bad", "offline", filters.clone()),
            ("back", "online", over.clone()),
        ];
        let apart = [
            ("part", "offline", json!([filters[0]])),
            ("bad", "offline", json!([filters[1]])),
            ("back", "online", over.clone()),
        ];
        let back_apart = [
            ("bad", "offline", filters.clone()),
            ("back", "online", json!([over[1]])),
        ];
        for criteria in [&as_any[..], &apart[..], &back_apart[..]] {
            let mut step = step_with(criteria);
            let last = criteria.len() - 1;
            step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][last]["value"]
                ["filterCondition"] = json!("All");
            let on = |percent| machine(monitor_type, false, percent);
            let judged_on = async |percent: u32, behind: &[&str]| {
                judge_in_effect(monitor_type, &step, &on(percent), &[], behind).await
            };

            let (met, _) = judged_on(80, &[]).await?;
            assert_eq!(met.series_behind_status, Some(vec![whole.to_string()]));
            // Between the two lines nothing sets the status, and the machine keeps it.
            let (kept, summary) = judged_on(30, &[whole]).await?;
            assert!(kept.status_met.is_none(), "{summary:?}");
            let keeping: Vec<&str> = kept
                .series_keeping_status
                .iter()
                .map(|one| one.fingerprint.as_str())
                .collect();
            assert_eq!(keeping, [whole], "{monitor_type}");
            assert_eq!(kept.series_behind_status, Some(vec![whole.to_string()]));
            // It is back, and nothing is behind the status any more.
            let (back, _) = judged_on(5, &[whole]).await?;
            let status = back.status_met.as_ref().map(|met| met.criteria_id.as_str());
            assert_eq!(status, Some("back"), "{monitor_type}");
            assert_eq!(back.series_behind_status, Some(vec![]));
            // One that never met the criteria of the problem keeps nothing.
            let (of_part, _) = judged_on(30, &[&part]).await?;
            let keeps = of_part.series_keeping_status.iter();
            assert!(!keeps.map(|one| &one.fingerprint).any(|one| one == whole));
        }
    }
    Ok(())
}

/// A criteria that brings the monitor back when any of its parts is well waits for the machine
/// that is not, when it asks something of that too.
#[tokio::test]
async fn a_criteria_that_brings_the_monitor_back_waits_for_the_machine_itself() -> TestResult {
    let whole = WHOLE_MONITOR_FINGERPRINT;
    for (monitor_type, filters, over, _, _) in part_or_machine() {
        let step = step_with(&[("bad", "offline", filters), ("back", "online", over)]);
        let check = machine(monitor_type, false, 30);
        let (verdict, summary) =
            judge_in_effect(monitor_type, &step, &check, &[], &[whole]).await?;
        assert!(verdict.status_met.is_none(), "{monitor_type}");
        let in_log = &summary.criteria_results[1];
        assert!(!in_log.met);
        assert!(
            in_log
                .message
                .contains("the server or device itself met a criteria"),
            "{}",
            in_log.message
        );
        // Nothing is behind the status, so the first part that is well brings it back.
        let (verdict, _) = judge_in_effect(monitor_type, &step, &check, &[], &[]).await?;
        let status = verdict.status_met.as_ref();
        assert_eq!(status.map(|met| met.criteria_id.as_str()), Some("back"));
    }
    Ok(())
}

/// "Any": one filter that is met says nothing of the parts whose table a poll could not read, so
/// the records of these stay open, whatever else the poll found.
#[tokio::test]
async fn with_any_parts_that_a_poll_did_not_read_keep_their_records() -> TestResult {
    let unhealthy = device_filter(
        extra_check_on::SNMP_TABLE_ROW_UNHEALTHY,
        json!({ "tableKey": "psu", "tableRow": "*" }),
    );
    let is_down = on_every_port(extra_check_on::SNMP_INTERFACE_IS_DOWN);
    let step = step_with(&[("bad", "offline", json!([is_down, unhealthy]))]);
    let table = |rows: Value, cause: Value| {
        json!([{
            "key": "psu", "name": "Power Supplies", "columns": [], "rows": rows,
            "failureCause": cause
        }])
    };
    let healthy = json!([{ "index": "1", "label": "PSU 1", "cells": {} }]);
    for (tables, is_undecided) in [
        (table(json!([]), json!("Request timed out")), true),
        (table(healthy, Value::Null), false),
    ] {
        let check = json!({ "snmpResponse": {
            "isOnline": true, "interfaces": [port(1, true), port(2, false)], "tables": tables
        } });
        let (verdict, _) = judge(monitor_type::NETWORK_DEVICE, &step, &check).await?;
        let met = met_by(&verdict);
        let met: Vec<&str> = met.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(met, ["Gi1/2"]);
        let undecided = !verdict.undecided_criteria_ids.is_empty();
        assert_eq!(undecided, is_undecided, "{check}");
    }
    Ok(())
}

#[tokio::test]
async fn the_most_ports_a_walk_reads_are_judged_in_the_time_of_one_pass() -> TestResult {
    let is_bad = |n: usize| n.is_multiple_of(4_096);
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
        let port = format!("Interface Gi1/{MANY} - ");
        let mut reasons = verdict.series_matches.iter().map(|one| &one.root_cause);
        let reason = reasons.next().ok_or("a reason")?;
        assert!(reason.starts_with(&port), "{asked}: {reason}");
    }
    Ok(())
}

/// Issue #18980: words on several checks, or on ports that are all up, do not say which part it
/// is, and the record of a part has nothing else.
#[tokio::test]
async fn the_record_of_a_part_says_which_one_it_is() -> TestResult {
    let looks_back = |mut filter: Value| {
        filter["evaluateOverTime"] = json!(true);
        filter["evaluateOverTimeOptions"] = json!({
            "timeValueInMinutes": 10, "evaluateOverTimeType": "Average", "onNoDataPolicy": "Trigger",
        });
        filter
    };
    let is_down = on_every_port(extra_check_on::SNMP_INTERFACE_IS_DOWN);
    let mut is_up = is_down.clone();
    is_up["filterType"] = json!("False");
    let mut busy = on_every_port(extra_check_on::SNMP_INTERFACE_UTILIZATION);
    busy["filterType"] = json!("Greater Than");
    busy["value"] = json!(90);
    // The port "10" has its name in "10 minutes" too.
    let ports = |is_up: bool| {
        let port = |name: &str| json!({ "name": name, "isAdministrativelyUp": true, "isOperationallyUp": is_up });
        json!({ "snmpResponse": { "isOnline": true, "interfaces": [port("Gi1/1"), port("10")] } })
    };
    let disk = |path: &str| json!({ "diskPath": path, "percentUsed": 95 });
    let disks = json!({ "basicInfrastructureMetrics": {
        "diskMetrics": [disk("/"), disk("/data")]
    } });
    let without_data = |part: &str, check_on: &str| {
        format!(
            "{part} - {check_on} has no data over the last 10 minutes. No data was recorded for \
             {check_on} in the last 10 minutes."
        )
    };
    let (used, full) = (
        extra_check_on::SNMP_INTERFACE_UTILIZATION,
        extra_check_on::DISK_USAGE_PERCENT,
    );
    let all_up = "All administratively enabled interfaces are up.";
    for (monitor_type, filter, check, expected) in [
        (
            monitor_type::NETWORK_DEVICE,
            is_down,
            ports(false),
            [
                "1 interface(s) down: Gi1/1.".to_string(),
                "Interface 10 - 1 interface(s) down: 10.".to_string(),
            ],
        ),
        (
            monitor_type::NETWORK_DEVICE,
            is_up,
            ports(true),
            ["Gi1/1", "10"].map(|name| format!("Interface {name} - {all_up}")),
        ),
        (
            monitor_type::NETWORK_DEVICE,
            looks_back(busy),
            ports(true),
            ["Interface Gi1/1", "Interface 10"].map(|port| without_data(port, used)),
        ),
        (
            monitor_type::SERVER,
            disk_filter("Greater Than", 90),
            disks.clone(),
            ["/", "/data"]
                .map(|path| format!("{full} on disk {path} was 95, above the 90 threshold.")),
        ),
        (
            monitor_type::SERVER,
            looks_back(disk_filter("Greater Than", 90)),
            disks,
            ["Disk /", "Disk /data"].map(|disk| without_data(disk, full)),
        ),
    ] {
        let step = step_with(&[("bad", "offline", json!([filter]))]);
        let (verdict, _) = judge(monitor_type, &step, &check).await?;
        let reasons = met_by(&verdict).into_iter().map(|(_, reason)| reason);
        assert_eq!(reasons.collect::<Vec<_>>(), expected);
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
