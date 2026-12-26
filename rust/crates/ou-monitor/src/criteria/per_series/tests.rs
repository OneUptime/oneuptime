//! Every part of what a monitor watches is judged, however many it has, and every one that meets
//! a criteria is among the matches its records are opened from.

use super::grouped::SeriesView;
use super::*;
use std::error::Error;
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn Error>>;

/// The step of a monitor with these criteria, each its id, its status and its filters.
pub(super) fn step_with(criteria: &[(&str, &str, Value)]) -> Value {
    let instances: Vec<Value> = criteria
        .iter()
        .map(|(id, status, filters)| {
            json!({ "value": {
                "id": id,
                "name": id,
                "filterCondition": "Any",
                "changeMonitorStatus": true,
                "monitorStatusId": status,
                "filters": filters
            } })
        })
        .collect();
    json!({
        "id": "step",
        "monitorCriteria": { "value": { "monitorCriteriaInstanceArray": instances } }
    })
}

/// Judges the step of a monitor whose default status is `online` on `response`.
pub(super) async fn judge(
    monitor_type: &str,
    step: &Value,
    response: &Value,
) -> Result<(StepVerdict, MonitorEvaluationSummary), Box<dyn Error>> {
    let steps = json!({ "value": {
        "defaultMonitorStatusId": "online",
        "monitorStepsInstanceArray": [{ "value": step }]
    } });
    let ctx = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type,
            now: Utc::now(),
        },
        project_id: Uuid::nil(),
        monitor_id: Uuid::nil(),
        probe_id: None,
        monitoring_interval: Some("* * * * *"),
        monitor_steps: &steps,
        keep_response_content: false,
        series_reader: None,
        criteria_in_effect: None,
        receiving_coverage: None,
    };
    let step = step.as_object().ok_or("a step")?;
    Ok(judge_step_async(&ctx, step, response).await?)
}

/// A filter on a metric's value being above `limit`.
fn above(limit: u32) -> Value {
    json!([{ "checkOn": "Metric Value", "filterType": "Greater Than", "value": limit }])
}

/// What a metric query by host found: each host's points.
fn metric_of_hosts(hosts: impl IntoIterator<Item = (String, Vec<f64>)>) -> Value {
    let series: Vec<Value> = hosts
        .into_iter()
        .map(|(host, values)| {
            let points: Vec<Value> = values
                .into_iter()
                .map(|value| json!({ "value": value }))
                .collect();
            json!({
                "labels": { "host": host },
                "aggregatedResults": [{ "data": points }]
            })
        })
        .collect();
    json!({
        "metricViewConfig": { "queryConfigs": [{
            "metricAliasData": { "metricVariable": "a" },
            "metricQueryData": { "filterData": { "metricName": "host.cpu" } }
        }] },
        "metricResult": [{ "data": [{ "value": 1 }] }],
        "seriesBreakdown": series
    })
}

/// The hosts of the matches, each with the criteria it met, in the order of the matches.
fn hosts_met(verdict: &StepVerdict) -> Vec<(&str, &str)> {
    verdict
        .series_matches
        .iter()
        .map(|one| {
            let host = one.labels.get("host").and_then(Value::as_str);
            (one.criteria_id.as_str(), host.unwrap_or_default())
        })
        .collect()
}

/// Issue #16965: of 160 hosts, the last ones were never judged, so nobody was told of them.
#[tokio::test]
async fn every_series_of_a_metric_query_is_judged() -> TestResult {
    let step = step_with(&[
        ("critical", "offline", above(90)),
        ("warning", "degraded", above(70)),
        ("fine", "online", above(0)),
    ]);
    let hosts = (1..=160).map(|n| {
        let value = match n {
            159 => 80.0,
            160 => 95.0,
            _ => 10.0,
        };
        (format!("host-{n}"), vec![value])
    });
    let (verdict, summary) = judge("Metrics", &step, &metric_of_hosts(hosts)).await?;

    // By criteria in their order, and by series in the check's.
    let met = hosts_met(&verdict);
    assert_eq!(
        met[..3],
        [
            ("critical", "host-160"),
            ("warning", "host-159"),
            ("warning", "host-160")
        ]
    );
    assert_eq!(met.len(), 3 + 160);
    assert_eq!(met.last(), Some(&("fine", "host-160")));
    let deciding = verdict.status_met.as_ref().ok_or("a criteria")?;
    assert_eq!(deciding.criteria_id, "critical");
    assert!(deciding.root_cause.contains("host=host-160"));
    assert_eq!(
        verdict.evaluated_criteria_ids,
        ["critical", "warning", "fine"]
    );

    // The Series card has the hosts a problem was found on first, and says how many there are.
    assert_eq!(summary.series_judged, Some(160));
    let card = summary.series.as_ref().ok_or("a Series card")?;
    assert_eq!((card.count, card.rows.len()), (160, 50));
    let listed: Vec<(&str, usize, Option<f64>)> = card
        .rows
        .iter()
        .take(3)
        .map(|row| {
            let host = row.labels.get("host").map_or("", String::as_str);
            (host, row.met_criteria_ids.len(), row.value)
        })
        .collect();
    assert_eq!(
        listed,
        [
            ("host-159", 2, Some(80.0)),
            ("host-160", 3, Some(95.0)),
            ("host-1", 1, Some(10.0))
        ]
    );
    // The log says of a criteria what it made of the first host that met it.
    let of_critical = &summary.criteria_results[0];
    assert!(of_critical.met, "{of_critical:?}");
    assert_eq!(of_critical.filters.len(), 1);
    assert!(of_critical.filters[0].met, "{of_critical:?}");
    Ok(())
}

/// Issue #18345: of the hosts that do not meet a criteria, the log is about the first that it can
/// say more of than its value.
#[tokio::test]
async fn the_log_names_a_series_that_was_left_out_at_some_minute() -> TestResult {
    let hosts = [("fine", 10.0), ("flapping", 95.0), ("late", 20.0)];
    let mut check = metric_of_hosts(hosts.map(|(host, value)| (host.to_string(), vec![value; 5])));
    check["seriesBreakdown"][1]["aggregatedResults"][0]["notReturned"] =
        json!({ "lastAt": "2026-12-25T10:01:07Z", "times": 1 });
    let mut filters = above(90);
    filters[0]["metricMonitorOptions"] = json!({ "metricAggregationType": "All Values" });
    let step = step_with(&[("critical", "offline", filters)]);
    let (verdict, summary) = judge("Metrics", &step, &check).await?;

    assert!(hosts_met(&verdict).is_empty());
    let [of_critical] = &summary.criteria_results[..] else {
        return Err("the log of one criteria".into());
    };
    let message = &of_critical.filters[0].message;
    let named = "The expression did not return the series host=flapping at 2026-12-25 10:01:07 UTC";
    assert!(message.starts_with(named), "{message}");
    Ok(())
}

/// The groups a log search says are resolved each close a record: none is left out.
#[tokio::test]
async fn every_group_of_a_log_search_is_judged_and_every_resolved_one_is_kept() -> TestResult {
    let many = json!([{ "checkOn": "Log Count", "filterType": "Greater Than", "value": 5 }]);
    let step = step_with(&[("noisy", "offline", many)]);
    let group =
        |n: u32, count: u32| json!({ "labels": { "port": format!("eth{n}") }, "count": count });
    let groups: Vec<Value> = (1..=130).map(|n| group(n, n / 13)).collect();
    let resolved: Vec<Value> = (1001..=1400).map(|n| group(n, 0)).collect();
    let response = json!({
        "logCount": 700,
        "groupBreakdown": groups,
        "hasResolvedByAttributes": true,
        "resolvedGroups": resolved
    });
    let (verdict, summary) = judge("Logs", &step, &response).await?;
    // The 78th has six logs, and each after it as many or more.
    assert_eq!(verdict.series_matches.len(), 130 - 77);
    assert_eq!(summary.series_judged, Some(130));
    let resolved = verdict
        .explicit_resolved_fingerprints
        .ok_or("resolved groups")?;
    assert_eq!(resolved.len(), 400);
    let last = Map::from_iter([("port".to_string(), json!("eth1400"))]);
    assert_eq!(resolved.last(), Some(&compute_series_fingerprint(&last)));
    Ok(())
}

/// A filter of a Network Device criteria, with what it is about.
pub(super) fn device_filter(check_on: &str, options: Value) -> Value {
    json!({ "checkOn": check_on, "filterType": "True", "snmpMonitorOptions": options })
}

/// A switch with 120 ports, of which 119 are down, an optic that is gone from port 110 and a
/// power supply that failed.
fn large_switch() -> Value {
    let ports: Vec<Value> = (1..=120)
        .map(|n| {
            json!({
                "name": format!("Gi1/{n}"),
                "isAdministrativelyUp": true,
                "isOperationallyUp": n == 1
            })
        })
        .collect();
    let optics: Vec<Value> = (101..=112)
        .map(|n| {
            json!({
                "interfaceIndex": n,
                "interfaceName": format!("Gi1/{n}"),
                "isPresent": n != 110,
                "missingPolls": if n == 110 { 5 } else { 0 }
            })
        })
        .collect();
    json!({ "snmpResponse": {
        "isOnline": true,
        "interfaces": ports,
        "transceivers": optics,
        "tables": [{
            "key": "psu",
            "name": "Power Supplies",
            "columns": [{ "oid": "1.2.3", "name": "Status", "healthyValues": ["1"] }],
            "rows": [
                { "index": "1", "label": "PSU 1", "cells": { "1.2.3": { "isHealthy": true } } },
                { "index": "2", "label": "PSU 2", "cells": { "1.2.3": { "isHealthy": false } } }
            ]
        }]
    } })
}

/// The parts of the matches of one criteria, each by the labels its records carry.
pub(super) fn parts_met<'a>(
    verdict: &'a StepVerdict,
    criteria_id: &str,
) -> Vec<&'a Map<String, Value>> {
    let matches = verdict.series_matches.iter();
    matches
        .filter(|one| one.criteria_id == criteria_id)
        .map(|one| &one.labels)
        .collect()
}

/// Issue #16965: the ports of a large switch took the places of its optics and power supplies,
/// whichever criteria named them.
#[tokio::test]
async fn each_criteria_of_a_device_is_judged_on_the_parts_it_names() -> TestResult {
    let every_port = json!({ "interfaceName": "*" });
    let down = device_filter(extra_check_on::SNMP_INTERFACE_IS_DOWN, every_port.clone());
    let gone = device_filter(extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED, every_port);
    let failed = device_filter(
        extra_check_on::SNMP_TABLE_ROW_UNHEALTHY,
        json!({ "tableKey": "PSU", "tableRow": "*" }),
    );
    let step = step_with(&[
        ("port-down", "offline", json!([down.clone()])),
        ("optic-gone", "degraded", json!([gone])),
        ("power", "degraded", json!([failed.clone()])),
        ("port-or-power", "degraded", json!([down, failed])),
    ]);
    let (verdict, summary) = judge("Network Device", &step, &large_switch()).await?;

    // One of the 120 ports is up.
    assert_eq!(parts_met(&verdict, "port-down").len(), 119);
    assert_eq!(
        parts_met(&verdict, "optic-gone"),
        [json!({ "interfaceName": "Gi1/110" })
            .as_object()
            .ok_or("labels")?]
    );
    let power_supply = json!({
        "snmpTable": "Power Supplies",
        "snmpTableRow": "PSU 2",
        "snmpTableRowIndex": "2"
    });
    let power_supply = power_supply.as_object().ok_or("labels")?;
    assert_eq!(parts_met(&verdict, "power"), [power_supply]);
    // A criteria on both kinds is judged on both, and with "Any" each part on the filters of its
    // own kind alone: a port that is up does not meet "a port is down or a power supply failed"
    // by the power supply.
    let of_both = parts_met(&verdict, "port-or-power");
    assert_eq!(of_both.len(), 119 + 1);
    assert_eq!(of_both.last(), Some(&power_supply));

    // A port and the optic in it are one series: 120 ports, 2 rows.
    assert_eq!(summary.series_judged, Some(120 + 2));
    Ok(())
}

/// The records of a port are found by the fingerprint of its labels, and Node, which opened those
/// that are open at the upgrade to this server, counts what the port is called on the device among
/// them. Without it, each of them would resolve, and page once more for the same port.
#[tokio::test]
async fn a_port_is_known_by_its_name_and_its_alias() -> TestResult {
    let every_port = json!({ "interfaceName": "*" });
    let down = device_filter(extra_check_on::SNMP_INTERFACE_IS_DOWN, every_port.clone());
    let gone = device_filter(extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED, every_port);
    let step = step_with(&[
        ("port-down", "offline", json!([down])),
        ("optic-gone", "degraded", json!([gone])),
    ]);
    let is_down = |name: &str, alias: &str| {
        json!({
            "name": name,
            "alias": alias,
            "isAdministrativelyUp": true,
            "isOperationallyUp": false
        })
    };
    let switch = json!({ "snmpResponse": {
        "isOnline": true,
        "interfaces": [is_down("Gi1/1", "Uplink "), is_down("Gi1/2", "")],
        "transceivers": [{
            "interfaceIndex": 3,
            "interfaceName": "Gi1/3",
            "interfaceAlias": "Core",
            "isPresent": false,
            "missingPolls": 5
        }]
    } });
    let (verdict, _) = judge("Network Device", &step, &switch).await?;
    let known_by: Vec<(Value, &str)> = verdict
        .series_matches
        .iter()
        .map(|one| (json!(one.labels), one.fingerprint.as_str()))
        .collect();
    // The fingerprints are those that Node's `PerEntityCriteriaFanOut` gives.
    assert_eq!(
        known_by,
        [
            (
                json!({ "interfaceName": "Gi1/1", "interfaceAlias": "Uplink " }),
                "028ba729cbece862"
            ),
            (json!({ "interfaceName": "Gi1/2" }), "d80fda4a8ba2b25c"),
            (
                json!({ "interfaceName": "Gi1/3", "interfaceAlias": "Core" }),
                "2a09bdb70fc5c7b0"
            ),
        ]
    );
    Ok(())
}

/// A criteria that names no "*" is about the device as a whole, beside one that does.
#[tokio::test]
async fn a_criteria_without_a_wildcard_is_judged_once_for_the_device() -> TestResult {
    let step = step_with(&[
        (
            "one-port",
            "offline",
            json!([device_filter(
                extra_check_on::SNMP_INTERFACE_IS_DOWN,
                json!({ "interfaceName": "Gi1/7" })
            )]),
        ),
        (
            "every-port",
            "degraded",
            json!([device_filter(
                extra_check_on::SNMP_INTERFACE_IS_DOWN,
                json!({ "interfaceName": "*" })
            )]),
        ),
    ]);
    let (verdict, _) = judge("Network Device", &step, &large_switch()).await?;
    let of_one: Vec<&PerSeriesMatch> = verdict
        .series_matches
        .iter()
        .filter(|one| one.criteria_id == "one-port")
        .collect();
    assert_eq!(of_one.len(), 1);
    assert_eq!(of_one[0].fingerprint, WHOLE_MONITOR_FINGERPRINT);
    assert!(of_one[0].labels.is_empty());
    assert_eq!(parts_met(&verdict, "every-port").len(), 119);
    Ok(())
}

/// The ports of a device that does not answer cannot be read. Only the first criteria it met was
/// acted on then: the incident of the second was resolved, and opened again by the next walk.
#[tokio::test]
async fn a_device_without_a_port_to_judge_is_judged_on_every_criteria() -> TestResult {
    let every_port = device_filter(
        extra_check_on::SNMP_INTERFACE_IS_DOWN,
        json!({ "interfaceName": "*" }),
    );
    let offline = json!({ "checkOn": extra_check_on::SNMP_IS_ONLINE, "filterType": "False" });
    let losing = json!({
        "checkOn": extra_check_on::ICMP_PACKET_LOSS,
        "filterType": "Greater Than",
        "value": 50
    });
    let step = step_with(&[
        ("port-down", "degraded", json!([every_port])),
        ("unreachable", "offline", json!([offline])),
        ("losing-packets", "degraded", json!([losing])),
    ]);
    let ping = json!({ "isReachable": false, "packetLossPercent": 100 });
    let failed_walk = json!({
        "isOnline": false,
        "pingResponse": ping,
        "snmpResponse": { "isOnline": false }
    });
    let not_polled = json!({ "isOnline": false, "isStalePoll": true, "pingResponse": ping });
    for response in [failed_walk, not_polled] {
        let (verdict, summary) = judge("Network Device", &step, &response).await?;
        assert!(verdict.per_series_mode, "{response}");
        let met: Vec<(&str, &str)> = verdict
            .series_matches
            .iter()
            .map(|one| (one.criteria_id.as_str(), one.fingerprint.as_str()))
            .collect();
        assert_eq!(
            met,
            [
                ("unreachable", WHOLE_MONITOR_FINGERPRINT),
                ("losing-packets", WHOLE_MONITOR_FINGERPRINT)
            ],
            "{response}"
        );
        let deciding = verdict.status_met.as_ref().ok_or("a criteria")?;
        assert_eq!(deciding.criteria_id, "unreachable");
        // The log has a line for each, and a check without a port has no Series card.
        let in_log: Vec<bool> = summary.criteria_results.iter().map(|one| one.met).collect();
        assert_eq!(in_log, [false, true, true]);
        assert!(summary.series.is_none() && summary.series_judged.is_none());
    }
    Ok(())
}

/// Issue #17813: a criteria on every port or row is neither met nor over while a poll read none
/// of them. Once it read some, the criteria is judged on those.
#[tokio::test]
async fn a_criteria_on_parts_that_a_poll_did_not_read_is_undecided() -> TestResult {
    let port_down = device_filter(
        extra_check_on::SNMP_INTERFACE_IS_DOWN,
        json!({ "interfaceName": "*" }),
    );
    let row_unhealthy = device_filter(
        extra_check_on::SNMP_TABLE_ROW_UNHEALTHY,
        json!({ "tableKey": "vpn", "tableRow": "*" }),
    );
    let offline = json!({ "checkOn": extra_check_on::SNMP_IS_ONLINE, "filterType": "False" });
    let mut step = step_with(&[
        ("port", "degraded", json!([port_down])),
        ("row", "degraded", json!([row_unhealthy])),
        ("port-or-offline", "offline", json!([port_down, offline])),
        ("port-and-offline", "offline", json!([port_down, offline])),
        ("offline", "offline", json!([offline])),
    ]);
    step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][3]["value"]
        ["filterCondition"] = json!("All");
    let ports = json!([{ "interfaceIndex": 1, "name": "Gi1/0/1", "isAdministrativelyUp": true,
                         "isOperationallyUp": true }]);
    let table = |cause: Value| {
        json!([{ "key": "vpn", "name": "VPN Tunnels", "columns": [], "rows": [],
                 "failureCause": cause }])
    };
    let failed = "Request timed out";
    for (walk, undecided) in [
        (
            json!({ "isOnline": false }),
            vec!["port", "row", "port-or-offline", "port-and-offline"],
        ),
        (
            json!({ "isOnline": true, "interfaceWalkFailure": failed, "tables": table(Value::Null) }),
            vec!["port", "port-or-offline"],
        ),
        (
            json!({ "isOnline": true, "interfaces": ports, "tables": table(json!(failed)) }),
            vec!["row"],
        ),
        (
            json!({ "isOnline": true, "interfaces": ports, "interfaceWalkFailure": failed,
                    "tables": table(Value::Null) }),
            vec![],
        ),
        // Nobody asks the device for its ports any more, nor for the table.
        (json!({ "isOnline": true }), vec![]),
    ] {
        let check = json!({ "isOnline": walk["isOnline"], "snmpResponse": walk });
        let (verdict, summary) = judge("Network Device", &step, &check).await?;
        assert_eq!(verdict.undecided_criteria_ids, undecided, "{check}");
        let evaluated = verdict.evaluated_criteria_ids;
        let all = [
            "port",
            "row",
            "port-or-offline",
            "port-and-offline",
            "offline",
        ];
        assert_eq!(evaluated, all);
        // The monitor's log says what could not be read, and why.
        for id in undecided {
            let mut results = summary.criteria_results.iter();
            let result = results.find(|result| result.criteria_id.as_deref() == Some(id));
            let filters = &result.ok_or("no result")?.filters;
            assert!(
                filters
                    .iter()
                    .any(|filter| filter.message.ends_with(" was not judged.")),
                "{id}: {filters:?}"
            );
        }
        let met: Vec<&str> = verdict
            .met
            .iter()
            .map(|met| met.criteria_id.as_str())
            .collect();
        // That the device is offline is met without a port, and once for the device.
        let is_offline = walk["isOnline"] == false;
        let expected = if is_offline {
            vec!["port-or-offline", "offline"]
        } else {
            vec![]
        };
        assert_eq!(met, expected, "{check}");
        let fingerprints = verdict.series_matches.iter().map(|one| &one.fingerprint);
        assert!(fingerprints
            .clone()
            .all(|fingerprint| fingerprint == WHOLE_MONITOR_FINGERPRINT));
        assert_eq!(fingerprints.count(), expected.len(), "{check}");
    }
    Ok(())
}

/// Issue #17821: a server that is silent reports no disk, and one of its criteria asks for a full
/// disk or for that silence. What a full disk opened stays open until it reports again (#18653).
#[tokio::test]
async fn a_criteria_on_every_disk_or_a_silent_server_is_met_without_a_disk() -> TestResult {
    let full = json!({
        "checkOn": "Disk Usage (in %)", "filterType": "Greater Than", "value": 90,
        "serverMonitorOptions": { "diskPath": "*" }
    });
    let silent = json!({ "checkOn": "Is Online", "filterType": "False" });
    let step = step_with(&[("full-or-silent", "offline", json!([full, silent]))]);
    let last_seen = Utc::now() - chrono::Duration::hours(1);
    let check = json!({
        "onlyCheckRequestReceivedAt": true,
        "requestReceivedAt": last_seen.to_rfc3339(),
        "timeNow": Utc::now().to_rfc3339()
    });
    let (verdict, _) = judge("Server", &step, &check).await?;
    let [met] = verdict.series_matches.as_slice() else {
        return Err(format!("{:?}", verdict.series_matches).into());
    };
    assert_eq!(met.criteria_id, "full-or-silent");
    assert_eq!(met.fingerprint, WHOLE_MONITOR_FINGERPRINT);
    assert_eq!(verdict.undecided_criteria_ids, ["full-or-silent"]);
    Ok(())
}

#[tokio::test]
async fn a_server_is_judged_on_each_of_its_disks_once() -> TestResult {
    let full = json!([{
        "checkOn": "Disk Usage (in %)",
        "filterType": "Greater Than",
        "value": 90,
        "serverMonitorOptions": { "diskPath": "*" }
    }]);
    let step = step_with(&[("full", "offline", full)]);
    let disk = |path: &str, used: f64| json!({ "diskPath": path, "percentUsed": used });
    let response = json!({ "basicInfrastructureMetrics": { "diskMetrics": [
        disk("/", 20.0),
        disk("/data", 95.0),
        disk(" /data ", 95.0),
        disk("/backup", 99.0)
    ] } });
    let (verdict, summary) = judge("Server", &step, &response).await?;
    let paths: Vec<Option<&Value>> = parts_met(&verdict, "full")
        .into_iter()
        .map(|labels| labels.get("diskPath"))
        .collect();
    assert_eq!(paths, [Some(&json!("/data")), Some(&json!("/backup"))]);
    assert_eq!(summary.series_judged, Some(3));
    Ok(())
}

/// The log's row of a criteria that no single part of a server or device met speaks of all of
/// them, not of the first one that was judged.
#[tokio::test]
async fn the_log_tells_of_every_disk_when_none_met_the_criteria() -> TestResult {
    let every_disk = |limit: u32| {
        json!({
            "checkOn": "Disk Usage (in %)", "filterType": "Greater Than", "value": limit,
            "serverMonitorOptions": { "diskPath": "*" }
        })
    };
    let memory = json!({
        "checkOn": "Memory Usage (in %)", "filterType": "Greater Than", "value": 90
    });
    let mut step = step_with(&[
        ("nearly full", "offline", json!([every_disk(97), memory])),
        ("two at once", "offline", json!([every_disk(90), memory])),
        (
            "each on another disk",
            "offline",
            json!([every_disk(90), {
                "checkOn": "Disk Usage (in %)", "filterType": "Less Than", "value": 30,
                "serverMonitorOptions": { "diskPath": "*" }
            }]),
        ),
        ("full", "offline", json!([every_disk(90)])),
    ]);
    for criteria in step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"]
        .as_array_mut()
        .ok_or("the criteria")?
    {
        criteria["value"]["filterCondition"] = json!("All");
    }
    let disk = |path: &str, used: f64| json!({ "diskPath": path, "percentUsed": used });
    let response = json!({ "basicInfrastructureMetrics": {
        "memoryMetrics": { "percentUsed": 50, "used": 4_294_967_296_u64, "total": 8_589_934_592_u64 },
        "diskMetrics": [disk("/", 20.0), disk("/data", 95.0), disk("/backup", 91.0)]
    } });
    let (verdict, summary) = judge("Server", &step, &response).await?;
    let told: Vec<(&str, Vec<(bool, &str)>)> = summary
        .criteria_results
        .iter()
        .map(|criteria| {
            let filters = criteria.filters.iter();
            let filters = filters.map(|filter| (filter.met, filter.message.as_str()));
            (criteria.message.as_str(), filters.collect())
        })
        .collect();
    let not_enough = "One or more filters did not meet the configured conditions.";
    let memory = (
        false,
        "Memory Usage (in %) was 50.0% (4.00 GB used of 8.00 GB). (expected to be greater than \
         90).",
    );
    let data_is_full = (
        true,
        "Disk Usage (in %) on disk /data was 95, above the 90 threshold.",
    );
    let fullest = "Disk Usage (in %) of the fullest of the 3 disk(s) the agent reported, /data, \
                   was 95.0%. (expected to be greater than 97).";
    let root_is_empty = (
        true,
        "Disk Usage (in %) on disk / was 20, below the 30 threshold.",
    );
    assert_eq!(told[0], (not_enough, vec![(false, fullest), memory]));
    assert_eq!(told[1], (not_enough, vec![data_is_full, memory]));
    assert_eq!(
        told[2],
        (NO_SERIES_MET_IT, vec![data_is_full, root_is_empty])
    );
    assert_eq!(told[3].1, [data_is_full]);
    assert_eq!(parts_met(&verdict, "full").len(), 2);
    Ok(())
}

/// The criteria of a case of `node_series_gone.json`, as a step stores them.
fn step_of_case(case: &Value) -> Value {
    let criteria = case["criteria"].as_array().into_iter().flatten();
    let instances: Vec<Value> = criteria
        .map(|criteria| {
            let templates = |kind: &str| match criteria["opens"] == kind {
                true => json!([{ "title": "It is red" }]),
                false => json!([]),
            };
            json!({ "value": {
                "id": criteria["name"],
                "name": criteria["name"],
                "filterCondition": criteria["condition"].as_str().unwrap_or("All"),
                "filters": criteria["filters"],
                "recoveryFilters": criteria["recoveryFilters"],
                "createAlerts": criteria["opens"] == "alert",
                "alerts": templates("alert"),
                "createIncidents": criteria["opens"] == "incident",
                "incidents": templates("incident"),
                "changeMonitorStatus": criteria["status"].is_string(),
                "monitorStatusId": criteria["status"],
                "isEnabled": criteria["isEnabled"] != false
            } })
        })
        .collect();
    json!({
        "id": "step",
        "monitorCriteria": { "value": { "monitorCriteriaInstanceArray": instances } }
    })
}

/// A check of a grouped monitor that found no series: an agent that stopped used to bring its
/// monitor back, because the criteria that does so counts what is missing as 0, and what fires on
/// missing data opened a record that no series could close. `node_series_gone.json` holds what
/// Node's `MonitorCriteriaEvaluator` answers.
#[tokio::test]
async fn a_check_without_a_series_is_judged_as_node_judges_it() -> TestResult {
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "../../../tests/fixtures/node_series_gone.json"
    ))?;
    assert_eq!(cases.len(), 27);
    for case in &cases {
        let name = case["case"].as_str().ok_or("a name")?;
        let is_grouped = case["grouped"] == true;
        // What is read of machines that are not judged is of no series.
        let points: Vec<Value> = case
            .get("value")
            .map(|value| json!({ "timestamp": "2026-03-03T12:14:00Z", "value": value }))
            .into_iter()
            .collect();
        let mut response = json!({
            "metricViewConfig": { "queryConfigs": [{
                "metricAliasData": { "metricVariable": "a" },
                "metricQueryData": { "filterData": { "metricName": "health.checks" } }
            }] },
            "metricResult": [{ "data": points }]
        });
        if is_grouped {
            response["seriesBreakdown"] = json!([]);
        }
        if let Some(still_reports) = case.get("stillReports") {
            response[RESOURCE_STILL_REPORTS] = still_reports.clone();
        }
        let monitor_type = case["monitorType"].as_str().ok_or("a type")?;
        let (verdict, summary) = judge(monitor_type, &step_of_case(case), &response).await?;

        let met: Vec<&str> = verdict
            .met
            .iter()
            .map(|met| met.criteria_id.as_str())
            .collect();
        assert_eq!(json!(met), case["met"], "{name}");
        let sets_status = verdict.status_met.as_ref().map(|met| &met.criteria_id);
        assert_eq!(json!(sets_status), case["status"], "{name}");
        assert!(verdict.series_matches.is_empty(), "{name}");
        assert_eq!(verdict.per_series_mode, is_grouped, "{name}");
        if is_grouped {
            assert_eq!(
                json!(verdict.evaluated_criteria_ids),
                case["evaluated"],
                "{name}"
            );
        }
        let says_why = verdict
            .first_met
            .as_ref()
            .is_some_and(|met| met.root_cause.contains("**Series**: No series has data"));
        assert_eq!(json!(says_why), case["saysSeriesAreGone"], "{name}");

        // What the log says of each criteria that no series could meet.
        for of_node in case["messages"].as_array().into_iter().flatten() {
            // A criteria that is off is not in the log here.
            if of_node["message"] == "This criterion is disabled, so it was not evaluated." {
                continue;
            }
            let of_criteria = summary
                .criteria_results
                .iter()
                .find(|one| json!(one.criteria_name) == of_node["name"])
                .ok_or(name)?;
            assert_eq!(json!(of_criteria.met), of_node["met"], "{name}");
            let expected = of_node["message"].as_str().unwrap_or_default();
            let note = "each missing series counts as 0.";
            assert_eq!(
                of_criteria.message.ends_with(note),
                expected.ends_with(note),
                "{name}: {}",
                of_criteria.message
            );
            if expected.starts_with("Criteria was not met") {
                assert_eq!(of_criteria.message, expected, "{name}");
            }
        }
    }
    Ok(())
}

/// The Series card shows what the criteria compare: the error rate that is too high, and not the
/// number of errors it is computed from.
#[tokio::test]
async fn the_series_card_shows_the_value_that_is_compared() -> TestResult {
    let compares = |alias: &str| {
        json!([{
            "checkOn": "Metric Value",
            "filterType": "Greater Than",
            "value": 0,
            "metricMonitorOptions": { "metricAlias": alias }
        }])
    };
    let query = |alias: &str, metric: &str, unit: &str| {
        json!({
            "metricAliasData": { "metricVariable": alias, "legendUnit": unit },
            "metricQueryData": { "filterData": { "metricName": metric } }
        })
    };
    let points = |values: [f64; 2]| {
        let points = values.map(|value| json!({ "value": value }));
        json!({ "data": points })
    };
    let response = json!({
        "metricViewConfig": {
            "queryConfigs": [query("a", "http.errors", ""), query("b", "http.requests", "req")],
            "formulaConfigs": [{ "metricAliasData": { "metricVariable": "c", "legendUnit": "%" } }]
        },
        "metricResult": [],
        "seriesBreakdown": [{
            "labels": { "host": "web" },
            "aggregatedResults": [points([3.0, 4.0]), points([100.0, 200.0]), points([3.0, 2.0])]
        }]
    });
    let of_errors = above(1_000);
    for (criteria, value, unit, metric_name) in [
        // The criteria that finds a problem, though another one is before it.
        (
            vec![
                ("fine", "online", compares("b")),
                ("failing", "offline", compares("c")),
            ],
            2.0,
            Some("%"),
            None,
        ),
        (
            vec![("fine", "online", compares("$B"))],
            200.0,
            Some("req"),
            Some("http.requests"),
        ),
        (
            vec![("fine", "online", compares("a"))],
            4.0,
            None,
            Some("http.errors"),
        ),
        // One that names none of them, and one that is not there, are judged by the first.
        (
            vec![("failing", "offline", of_errors)],
            4.0,
            None,
            Some("http.errors"),
        ),
        (
            vec![("failing", "offline", compares("d"))],
            4.0,
            None,
            Some("http.errors"),
        ),
    ] {
        let (_, summary) = judge("Metrics", &step_with(&criteria), &response).await?;
        let card = summary.series.ok_or("a Series card")?;
        let row = card.rows.first().ok_or("a series")?;
        assert_eq!(
            (row.value, row.unit.as_deref(), row.metric_name.as_deref()),
            (Some(value), unit, metric_name),
            "{criteria:?}"
        );
    }
    Ok(())
}

/// What the series share is in the view of each, and nothing of one is left in the next one's.
#[test]
fn a_series_sees_what_is_shared_and_what_is_its_own() -> TestResult {
    let shared = json!({ "projectId": "project", "metricBaselines": [1] });
    let shared = shared.as_object().ok_or("an object")?.clone();
    let mut view = SeriesView::new(shared, &["metricResult", "metricBaselines"]);
    let own = json!({ "metricResult": [7], "metricBaselines": [9] });
    assert_eq!(
        *view.of(|key| own.get(key).cloned()),
        json!({ "projectId": "project", "metricResult": [7], "metricBaselines": [9] })
    );
    assert_eq!(
        *view.of(|_| None),
        json!({ "projectId": "project", "metricBaselines": [1] })
    );
    Ok(())
}

/// A check of thousands of series used to be copied whole for each of them: judging this one
/// took minutes, in which the server judged nothing else.
#[tokio::test]
async fn thousands_of_series_are_judged_in_the_time_of_one_pass() -> TestResult {
    let step = step_with(&[("critical", "offline", above(90))]);
    let hosts = (1..=4_000).map(|n| {
        let value = if n % 1_000 == 0 { 95.0 } else { 10.0 };
        (format!("host-{n}"), vec![value; 60])
    });
    let response = metric_of_hosts(hosts);
    let started = Instant::now();
    let (verdict, _) = judge("Metrics", &step, &response).await?;
    assert_eq!(verdict.series_matches.len(), 4);
    let took = started.elapsed();
    assert!(took < Duration::from_secs(30), "{took:?}");
    Ok(())
}
