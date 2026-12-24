//! A criteria on every disk, port, table row, optic, series or group of a monitor opens a record
//! for each that meets it, all from one template (issue #17009): the title of each says which one
//! it is about, and so does the reason it resolves with.

use super::records::{now, Node};
use super::series_records::{opened_and_resolved, Fleet, KINDS};
use ou_db_pg::testing::fresh_pool;
use ou_monitor::criteria_types::{extra_check_on, monitor_type};
use ou_monitor::evaluator::Evaluation;
use ou_monitor::records::RecordKind;
use serde_json::{json, Value};
use std::error::Error;

/// What a monitor watches two of.
struct Watched {
    monitor_type: &'static str,
    /// Met by each of the two that is down.
    filter: Value,
    /// A check of the two, each down or not.
    check: fn([bool; 2]) -> Value,
    /// The end of the titles of their records.
    named: [&'static str; 2],
    /// The end of the description of the first.
    described: &'static str,
}

fn device_filter(check_on: &str, options: Value) -> Value {
    json!({ "checkOn": check_on, "filterType": "True", "snmpMonitorOptions": options })
}

/// The words are those that Node's `SeriesContextEnricher` gives.
fn watched_by_twos() -> Vec<Watched> {
    vec![
        Watched {
            monitor_type: monitor_type::SERVER,
            filter: json!({
                "checkOn": "Disk Usage (in %)",
                "filterType": "Greater Than",
                "value": 90,
                "serverMonitorOptions": { "diskPath": "*" }
            }),
            check: |is_down| {
                let used = is_down.map(|is_down| if is_down { 97 } else { 40 });
                json!({ "basicInfrastructureMetrics": { "diskMetrics": [
                    { "diskPath": "/data", "percentUsed": used[0] },
                    { "diskPath": "/var/lib/docker", "percentUsed": used[1] }
                ] } })
            },
            named: ["Disk: /data", "Disk: /var/lib/docker"],
            described: "**Affected resource**
- **Disk:** `/data`

**Start here**
- Free space and inode use on the affected mount:
  ```
  df -h /data && df -i /data
  ```
- Largest directories on the mount:
  ```
  du -xh --max-depth=1 /data 2>/dev/null | sort -h | tail -20
  ```
- Processes still holding deleted files open on the mount:
  ```
  lsof +L1 /data 2>/dev/null | head -20
  ```",
        },
        Watched {
            monitor_type: monitor_type::NETWORK_DEVICE,
            filter: device_filter(
                extra_check_on::SNMP_INTERFACE_IS_DOWN,
                json!({ "interfaceName": "*" }),
            ),
            check: |is_down| {
                json!({ "snmpResponse": { "isOnline": true, "interfaces": [
                    {
                        "name": "Gi1/0/1",
                        "alias": "Uplink",
                        "isAdministrativelyUp": true,
                        "isOperationallyUp": !is_down[0]
                    },
                    {
                        "name": "Gi1/0/2",
                        "isAdministrativelyUp": true,
                        "isOperationallyUp": !is_down[1]
                    }
                ] } })
            },
            named: [
                "Interface: Gi1/0/1 | Interface Alias: Uplink",
                "Interface: Gi1/0/2",
            ],
            described: "**Affected resource**
- **Interface:** `Gi1/0/1`
- **Interface Alias:** `Uplink`",
        },
        Watched {
            monitor_type: monitor_type::NETWORK_DEVICE,
            filter: device_filter(
                extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED,
                json!({ "interfaceName": "*" }),
            ),
            check: |is_down| {
                let gone = is_down.map(|is_down| if is_down { 5 } else { 0 });
                json!({ "snmpResponse": { "isOnline": true, "transceivers": [
                    {
                        "interfaceIndex": 1,
                        "interfaceName": "Te1/1/1",
                        "isPresent": !is_down[0],
                        "missingPolls": gone[0]
                    },
                    {
                        "interfaceIndex": 2,
                        "interfaceName": "Te1/1/2",
                        "isPresent": !is_down[1],
                        "missingPolls": gone[1]
                    }
                ] } })
            },
            named: ["Interface: Te1/1/1", "Interface: Te1/1/2"],
            described: "**Affected resource**\n- **Interface:** `Te1/1/1`",
        },
        Watched {
            monitor_type: monitor_type::NETWORK_DEVICE,
            filter: device_filter(
                extra_check_on::SNMP_TABLE_ROW_UNHEALTHY,
                json!({ "tableKey": "psu", "tableRow": "*" }),
            ),
            check: |is_down| {
                json!({ "snmpResponse": { "isOnline": true, "tables": [{
                    "key": "psu",
                    "name": "Power Supplies",
                    "columns": [{ "oid": "1.2.3", "name": "Status", "healthyValues": ["1"] }],
                    "rows": [
                        {
                            "index": "1",
                            "label": "PSU 1",
                            "cells": { "1.2.3": { "isHealthy": !is_down[0] } }
                        },
                        {
                            "index": "2",
                            "label": "PSU 2",
                            "cells": { "1.2.3": { "isHealthy": !is_down[1] } }
                        }
                    ]
                }] } })
            },
            named: [
                "Row: PSU 1 | SNMP Table: Power Supplies | Row Index: 1",
                "Row: PSU 2 | SNMP Table: Power Supplies | Row Index: 2",
            ],
            described: "**Affected resource**
- **Row:** `PSU 1`
- **SNMP Table:** `Power Supplies`
- **Row Index:** `1`",
        },
        Watched {
            monitor_type: monitor_type::METRICS,
            filter: json!({
                "checkOn": "Metric Value",
                "filterType": "Greater Than",
                "value": 90
            }),
            check: |is_down| {
                let used = is_down.map(|is_down| if is_down { 97 } else { 40 });
                json!({
                    "metricViewConfig": {
                        "queryConfigs": [{
                            "metricAliasData": { "metricVariable": "a" },
                            "metricQueryData": { "filterData": { "metricName": "host.cpu" } }
                        }],
                        "formulaConfigs": []
                    },
                    "metricResult": [{ "data": [] }],
                    "seriesBreakdown": [
                        {
                            "labels": { "host": "web-1" },
                            "aggregatedResults": [{ "data": [{ "value": used[0] }] }]
                        },
                        {
                            "labels": { "host": "web-2" },
                            "aggregatedResults": [{ "data": [{ "value": used[1] }] }]
                        }
                    ]
                })
            },
            named: ["Host: web-1", "Host: web-2"],
            described: "**Affected resource**\n- **Host:** `web-1`",
        },
        Watched {
            monitor_type: monitor_type::LOGS,
            filter: json!({
                "checkOn": "Log Count",
                "filterType": "Greater Than",
                "value": 5
            }),
            check: |is_down| {
                let logs = is_down.map(|is_down| if is_down { 9 } else { 0 });
                json!({ "logCount": logs[0] + logs[1], "groupBreakdown": [
                    { "labels": { "port": "eth1" }, "count": logs[0] },
                    { "labels": { "port": "eth2" }, "count": logs[1] }
                ] })
            },
            named: ["Port: eth1", "Port: eth2"],
            described: "**Affected resource**\n- **Port:** `eth1`",
        },
        Watched {
            monitor_type: monitor_type::TRACES,
            filter: json!({
                "checkOn": "Span Count",
                "filterType": "Less Than",
                "value": 1
            }),
            check: |is_down| {
                let spans = is_down.map(|is_down| if is_down { 0 } else { 20 });
                json!({ "spanCount": 40, "groupBreakdown": [
                    {
                        "labels": { "resource.app.installation.id": "install-42" },
                        "context": { "device.name": "Store 42" },
                        "count": spans[0]
                    },
                    {
                        "labels": { "resource.app.installation.id": "install-43" },
                        "context": { "device.name": "Store 43" },
                        "count": spans[1]
                    }
                ] })
            },
            named: [
                "Device: Store 42 | Install: install-42",
                "Device: Store 43 | Install: install-43",
            ],
            described: r#"**Affected resource**
- **Device:** `Store 42`
- **Install:** `install-42`

**Start here**
- The install's last spans: when it went quiet, on which screen, and its device:
  ```
  oneuptime span list --query '{"attributes":{"resource.app.installation.id":"install-42"}}' --sort '{"startTime":"DESC"}' --limit 5 --fields startTime,name,attributes
  ```"#,
        },
    ]
}

/// A criteria that is met by each of the two that is down. The template of its incident says
/// nothing of what it is about; that of its alert places the block itself.
fn part_down(node: &Node, filter: &Value) -> Result<Value, Box<dyn Error>> {
    Ok(json!({
        "id": "down",
        "name": "Part down",
        "filterCondition": "All",
        "filters": [filter],
        "createIncidents": true,
        "incidents": [{
            "id": "down-incident",
            "title": "Down on {{monitorName}}",
            "description": "Look at it.",
            "incidentSeverityId": node.id("sevHigh")?,
            "autoResolveIncident": true
        }],
        "createAlerts": true,
        "alerts": [{
            "id": "down-alert",
            "title": "Down on {{monitorName}}",
            "description": "Look at it.\n\n{{seriesResourceBlock}}",
            "alertSeverityId": node.id("aSevHigh")?,
            "autoResolveAlert": true
        }]
    }))
}

/// Judges a check of what the fleet's monitor watches.
async fn judge(
    fleet: &Fleet,
    monitor_type: &str,
    mut check: Value,
) -> Result<Evaluation, Box<dyn Error>> {
    let now = now()?;
    check["monitorId"] = json!(fleet.monitor_id);
    check["requestReceivedAt"] = json!(now.to_rfc3339());
    let evaluator = &fleet.evaluator;
    let evaluation = match monitor_type {
        monitor_type::SERVER => evaluator.evaluate_server_monitor(&check, None, now).await?,
        monitor_type::NETWORK_DEVICE => evaluator.evaluate_network_device(&check, now).await?,
        _ => {
            let monitor = fleet.monitor_id;
            evaluator
                .evaluate_telemetry_response(monitor, None, &check, now)
                .await?
        }
    };
    Ok(evaluation)
}

#[tokio::test]
async fn each_record_says_which_one_it_is_about() -> Result<(), Box<dyn Error>> {
    let node = Node::load()?;
    for watched in watched_by_twos() {
        let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
        let Watched {
            monitor_type,
            named: [first, second],
            ..
        } = watched;
        let criteria = part_down(&node, &watched.filter)?;
        let fleet = Fleet::watched_by(pool, &node, monitor_type, &[criteria]).await?;

        let evaluation = judge(&fleet, monitor_type, (watched.check)([true, true])).await?;
        assert_eq!(
            opened_and_resolved(&evaluation),
            [(2, 0), (2, 0)],
            "{first}"
        );
        for kind in KINDS {
            assert_eq!(
                fleet.open(kind).await?,
                [first, second].map(|named| format!("Down on Fleet - {named}"))
            );
            let opened = fleet.stand_ins.handed(kind.table());
            let description = opened[0].data["description"].as_str().unwrap_or_default();
            assert_eq!(description, format!("Look at it.\n\n{}", watched.described));
        }

        // The second one recovers, and says so. The other stays open.
        let evaluation = judge(&fleet, monitor_type, (watched.check)([true, false])).await?;
        assert_eq!(
            opened_and_resolved(&evaluation),
            [(0, 1), (0, 1)],
            "{first}"
        );
        // A record keeps the labels of its series, not what else the check knew of it.
        let recovered = second.strip_prefix("Device: Store 43 | ").unwrap_or(second);
        for kind in KINDS {
            assert_eq!(
                fleet.open(kind).await?,
                [format!("Down on Fleet - {first}")]
            );
            assert_eq!(
                fleet.last_resolved_because(kind),
                Some(format!(
                    "{}autoresolved because autoresolve is set to true in monitor criteria. \
                     Series \"{recovered}\" no longer satisfies criteria \"Part down\".",
                    match kind {
                        RecordKind::Incident => "Incident ",
                        RecordKind::Alert => "Alert ",
                    }
                ))
            );
        }
    }
    Ok(())
}

/// A title has 500 characters in the database: a long one names its series in what is left of
/// them, and the record opens.
#[tokio::test]
async fn a_long_title_is_cut_and_its_record_opens() -> Result<(), Box<dyn Error>> {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let node = Node::load()?;
    let disks = watched_by_twos().swap_remove(0);
    let mut criteria = part_down(&node, &disks.filter)?;
    criteria["incidents"][0]["title"] = json!("i".repeat(480));
    criteria["alerts"][0]["title"] = json!("a".repeat(501));
    let fleet = Fleet::watched_by(pool, &node, disks.monitor_type, &[criteria]).await?;

    judge(&fleet, disks.monitor_type, (disks.check)([true, true])).await?;

    let named = [" - Disk: /data", " - Disk: /var/lib/do"];
    assert_eq!(
        fleet.open(RecordKind::Incident).await?,
        named.map(|named| format!("{}{named}", "i".repeat(480)))
    );
    let cut = format!("{}...", "a".repeat(497));
    assert_eq!(fleet.open(RecordKind::Alert).await?, [cut.clone(), cut]);
    Ok(())
}
