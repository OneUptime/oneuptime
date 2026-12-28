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
