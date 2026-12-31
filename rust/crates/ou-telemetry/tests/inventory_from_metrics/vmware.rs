//! `VMwareResource` and the vCenter's counts, from the vCenter receiver's metrics.

use crate::harness::{harness, resource_metrics, says, text, Reading, TestResult};
use chrono::Utc;
use serde_json::{json, Value};

const VCENTER: (&str, &str) = ("vmware.vcenter.name", "vc-prod");
const DATACENTER: (&str, &str) = ("vcenter.datacenter.name", "DC1");

/// The receiver sends each object as a resource of its own.
fn object(identity: &[(&str, &str)], readings: &[Reading<'_>]) -> Value {
    let resource: Vec<(&str, &str)> = [VCENTER, DATACENTER]
        .into_iter()
        .chain(identity.iter().copied())
        .collect();
    resource_metrics(&resource, readings, Utc::now())
}

const COUNTS: &str = r#"SELECT "name", "otelCollectorStatus", "datacenterCount", "clusterCount",
      "hostCount", "vmCount", "poweredOnVmCount", "datastoreCount", "resourcePoolCount",
      "datastoreCapacityBytes", "datastoreUsedBytes"
    FROM "VMwareVCenter" WHERE "projectId" = $1"#;

#[tokio::test]
async fn a_vcenter_s_objects_are_listed_and_counted() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let host = [
        ("vcenter.cluster.name", "C1"),
        ("vcenter.host.name", "esx1"),
    ];
    let machine = |id: &'static str, name: &'static str| {
        [
            host[0],
            host[1],
            ("vcenter.vm.id", id),
            ("vcenter.vm.name", name),
        ]
    };
    h.metrics(vec![
        object(
            &host,
            &[
                ("vcenter.host.cpu.utilization", 12.5, &[]),
                ("vcenter.host.memory.capacity", 2048.0, &[]),
                ("vcenter.host.memory.usage", 1024.0, &[]),
            ],
        ),
        object(
            &machine("vm-uuid-1", "web"),
            &[
                ("vcenter.vm.cpu.usage", 500.0, &[]),
                ("vcenter.vm.memory.usage", 256.0, &[]),
                ("vcenter.vm.cpu.readiness", 1.5, &[]),
            ],
        ),
        object(
            &[
                host[0],
                host[1],
                ("vcenter.vm_template.id", "tpl-1"),
                ("vcenter.vm_template.name", "golden"),
            ],
            &[("vcenter.vm.disk.usage", 10.0, &[("disk_state", "used")])],
        ),
        object(
            &[("vcenter.datastore.name", "ds1")],
            &[
                (
                    "vcenter.datastore.disk.usage",
                    300.0,
                    &[("disk_state", "used")],
                ),
                (
                    "vcenter.datastore.disk.usage",
                    700.0,
                    &[("disk_state", "available")],
                ),
            ],
        ),
        object(
            &[("vcenter.cluster.name", "C1")],
            &[
                ("vcenter.cluster.vm.count", 3.0, &[("power_state", "on")]),
                ("vcenter.cluster.host.count", 1.0, &[("effective", "true")]),
            ],
        ),
    ])
    .await?;

    says(
        &h.row(COUNTS).await?,
        &json!({
            "name": "vc-prod", "otelCollectorStatus": "connected", "hostCount": 1, "vmCount": 1,
            "poweredOnVmCount": 1, "clusterCount": 1, "datastoreCount": 1,
            "datastoreCapacityBytes": 1000, "datastoreUsedBytes": 300,
        }),
    );
    let rows = h
        .rows(
            r#"SELECT "kind", "externalId", "name", "datacenterName", "clusterName", "hostName",
                      "isTemplate", "latestCpuPercent"::float8, "latestCpuMhz",
                      "cpuReadinessPercent"::float8, "latestMemoryBytes", "maxMemoryBytes",
                      "latestDiskBytes", "maxDiskBytes", "latestDiskPercent"::float8,
                      "poweredOnVmCount"
               FROM "VMwareResource" WHERE "projectId" = $1 ORDER BY "externalId""#,
        )
        .await?;
    let find = |id: &str| {
        rows.iter()
            .find(|row| text(row, "externalId") == id)
            .ok_or_else(|| format!("no {id} in {rows:?}"))
    };
    says(
        find("host/DC1/esx1")?,
        &json!({
            "kind": "Host", "name": "esx1", "clusterName": "C1", "latestCpuPercent": 12.5,
            "maxMemoryBytes": 2_147_483_648_i64, "latestMemoryBytes": 1_073_741_824_i64,
        }),
    );
    says(
        find("vm/vm-uuid-1")?,
        &json!({
            "kind": "VirtualMachine", "name": "web", "hostName": "esx1", "isTemplate": false,
            "latestCpuMhz": 500, "cpuReadinessPercent": 1.5, "latestMemoryBytes": 268_435_456,
        }),
    );
    says(find("vm/tpl-1")?, &json!({"isTemplate": true}));
    says(
        find("datastore/DC1/ds1")?,
        &json!({"latestDiskBytes": 300, "maxDiskBytes": 1000}),
    );
    says(
        find("cluster/DC1/C1")?,
        &json!({"kind": "Cluster", "poweredOnVmCount": 3}),
    );
    Ok(())
}

/// The receiver sends a large vCenter's objects in several requests.
#[tokio::test]
async fn a_vcenter_whose_objects_come_in_several_requests_is_counted_whole_in_any_order(
) -> TestResult {
    let host = |name: &'static str| {
        object(
            &[("vcenter.host.name", name)],
            &[("vcenter.host.cpu.utilization", 12.5, &[])],
        )
    };
    let machine = |id: &'static str| {
        object(
            &[("vcenter.vm.id", id), ("vcenter.vm.name", id)],
            &[("vcenter.vm.cpu.usage", 500.0, &[])],
        )
    };
    let datastore = |name: &'static str, used: f64, available: f64| {
        object(
            &[("vcenter.datastore.name", name)],
            &[
                (
                    "vcenter.datastore.disk.usage",
                    used,
                    &[("disk_state", "used")],
                ),
                (
                    "vcenter.datastore.disk.usage",
                    available,
                    &[("disk_state", "available")],
                ),
            ],
        )
    };
    let parts = [
        vec![host("esx1"), machine("web"), datastore("ds1", 300.0, 700.0)],
        vec![
            host("esx2"),
            machine("db"),
            machine("dns"),
            datastore("ds2", 100.0, 100.0),
        ],
    ];
    for order in [[0, 1], [1, 0]] {
        let h = ou_testkit::or_skip!(harness().await?);
        for part in order {
            h.metrics(parts[part].clone()).await?;
        }
        says(
            &h.row(COUNTS).await?,
            &json!({
                "hostCount": 2, "vmCount": 3, "poweredOnVmCount": 3, "datastoreCount": 2,
                "resourcePoolCount": 0, "datastoreCapacityBytes": 1200, "datastoreUsedBytes": 400,
            }),
        );
    }
    Ok(())
}

const HOST_ALARMS: &str = "vcenter.host.alarm.count";
const DATASTORE_ALARMS: &str = "vcenter.datastore.alarm.count";
const RED: &[(&str, &str)] = &[("vcenter.alarm.state", "red")];
const YELLOW: &[(&str, &str)] = &[("vcenter.alarm.state", "yellow")];

const PROBLEMS: &str = r#"SELECT "externalId", "criticalProblemCount", "warningProblemCount", "problems"
    FROM "VMwareResource" WHERE "projectId" = $1 ORDER BY "externalId""#;

/// The VMware agent (0.167.2) is told how many alarms a host and a datastore have, none of them
/// too, and never which (#21623).
#[tokio::test]
async fn an_agent_tells_how_many_alarms_a_host_and_a_datastore_have() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    h.metrics(vec![
        object(
            &[("vcenter.host.name", "esx1")],
            &[
                ("vcenter.host.cpu.utilization", 12.5, &[]),
                (HOST_ALARMS, 1.0, RED),
                (HOST_ALARMS, 2.0, YELLOW),
            ],
        ),
        object(
            &[("vcenter.host.name", "esx2")],
            &[(HOST_ALARMS, 0.0, RED), (HOST_ALARMS, 0.0, YELLOW)],
        ),
        object(
            &[("vcenter.datastore.name", "ds1")],
            &[
                (DATASTORE_ALARMS, 0.0, RED),
                (DATASTORE_ALARMS, 1.0, YELLOW),
            ],
        ),
    ])
    .await?;
    assert_eq!(
        json!(h.rows(PROBLEMS).await?),
        json!([
            { "externalId": "datastore/DC1/ds1",
              "criticalProblemCount": 0, "warningProblemCount": 1, "problems": null },
            { "externalId": "host/DC1/esx1",
              "criticalProblemCount": 1, "warningProblemCount": 2, "problems": null },
            { "externalId": "host/DC1/esx2",
              "criticalProblemCount": 0, "warningProblemCount": 0, "problems": null },
        ])
    );
    Ok(())
}

/// A probe tells each problem by its name. One that is over is gone with the next report, and so
/// is all of it when an agent or a probe from before takes the vCenter over: what is no longer
/// told is not what is so (#21623).
#[tokio::test]
async fn a_probe_names_what_is_wrong_until_it_is_over() -> TestResult {
    let mut h = ou_testkit::or_skip!(harness().await?);
    let host = [("vcenter.host.name", "esx1")];
    let machine = [("vcenter.vm.id", "vm-uuid-1"), ("vcenter.vm.name", "web")];
    let cpu: Reading<'_> = ("vcenter.vm.cpu.usage", 500.0, &[]);
    let power = [
        ("vcenter.problem.type", "alarm"),
        ("vcenter.problem.severity", "critical"),
        ("vcenter.problem.name", "Host connection and power state"),
        (
            "vcenter.problem.system_name",
            "alarm.HostConnectionStateAlarm",
        ),
        ("vcenter.problem.started_at", "2026-12-29T08:15:00Z"),
        ("vcenter.problem.acknowledged", "true"),
    ];
    let ssh = [
        ("vcenter.problem.type", "configuration-issue"),
        ("vcenter.problem.severity", "warning"),
        ("vcenter.problem.name", "SSH for the host has been enabled"),
    ];
    let consolidation = [
        ("vcenter.problem.type", "alarm"),
        ("vcenter.problem.severity", "critical"),
        (
            "vcenter.problem.name",
            "Virtual machine Consolidation Needed status",
        ),
        ("vcenter.problem.started_at", "2026-12-29T06:00:00.5Z"),
        ("vcenter.problem.acknowledged", "false"),
    ];
    // What is no severity, no kind or no name says nothing, and neither does a 0.
    let unknown = [
        ("vcenter.problem.type", "alarm"),
        ("vcenter.problem.severity", "purple"),
        ("vcenter.problem.name", "Paint"),
    ];
    h.metrics(vec![
        object(
            &host,
            &[
                ("vcenter.host.problem", 1.0, &ssh),
                (HOST_ALARMS, 1.0, RED),
                (HOST_ALARMS, 0.0, YELLOW),
                ("vcenter.host.problem", 1.0, &power),
                ("vcenter.host.problem", 1.0, &unknown),
                ("vcenter.host.problem", 0.0, &consolidation),
            ],
        ),
        object(
            &machine,
            &[cpu, ("vcenter.vm.problem", 1.0, &consolidation)],
        ),
    ])
    .await?;
    let told = h.rows(PROBLEMS).await?;
    assert_eq!(
        json!(told),
        json!([
            { "externalId": "host/DC1/esx1",
              "criticalProblemCount": 1, "warningProblemCount": 1, "problems": [
                { "type": "alarm", "severity": "critical",
                  "name": "Host connection and power state",
                  "startedAt": "2026-12-29T08:15:00.000Z", "isAcknowledged": true,
                  "systemName": "alarm.HostConnectionStateAlarm" },
                { "type": "configuration-issue", "severity": "warning",
                  "name": "SSH for the host has been enabled",
                  "startedAt": null, "isAcknowledged": false, "systemName": null },
              ] },
            { "externalId": "vm/vm-uuid-1",
              "criticalProblemCount": 1, "warningProblemCount": 0, "problems": [
                { "type": "alarm", "severity": "critical",
                  "name": "Virtual machine Consolidation Needed status",
                  "startedAt": "2026-12-29T06:00:00.500Z", "isAcknowledged": false,
                  "systemName": null },
              ] },
        ])
    );

    // The next report: the host has none, and of a machine without one the probe says nothing.
    h.restart()?;
    h.metrics(vec![
        object(
            &host,
            &[(HOST_ALARMS, 0.0, RED), (HOST_ALARMS, 0.0, YELLOW)],
        ),
        object(&machine, &[cpu]),
    ])
    .await?;
    assert_eq!(
        json!(h.rows(PROBLEMS).await?),
        json!([
            { "externalId": "host/DC1/esx1",
              "criticalProblemCount": 0, "warningProblemCount": 0, "problems": null },
            { "externalId": "vm/vm-uuid-1",
              "criticalProblemCount": null, "warningProblemCount": null, "problems": null },
        ])
    );

    // An agent from before collects the vCenter now: it knows nothing of alarms.
    h.restart()?;
    h.metrics(vec![object(
        &host,
        &[("vcenter.host.cpu.utilization", 12.5, &[])],
    )])
    .await?;
    let told = h.rows(PROBLEMS).await?;
    says(
        &told[0],
        &json!({ "criticalProblemCount": null, "warningProblemCount": null, "problems": null }),
    );
    Ok(())
}

/// The parts of one report that come in two requests are one report: the second keeps what the
/// first said (#21623).
#[tokio::test]
async fn the_second_part_of_a_report_keeps_the_problems_of_the_first() -> TestResult {
    let mut h = ou_testkit::or_skip!(harness().await?);
    let at = Utc::now();
    let part = |readings: &[Reading<'_>]| {
        resource_metrics(
            &[VCENTER, DATACENTER, ("vcenter.host.name", "esx1")],
            readings,
            at,
        )
    };
    h.metrics(vec![part(&[
        (HOST_ALARMS, 1.0, RED),
        (HOST_ALARMS, 0.0, YELLOW),
    ])])
    .await?;
    h.restart()?;
    h.metrics(vec![part(&[("vcenter.host.cpu.utilization", 12.5, &[])])])
        .await?;
    says(
        &h.row(PROBLEMS).await?,
        &json!({ "criticalProblemCount": 1, "warningProblemCount": 0 }),
    );
    Ok(())
}
