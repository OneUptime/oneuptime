//! `XcpNgResource`, the pool's counts and its names, and the series the pages chart, from
//! Xen Orchestra's OpenMetrics plugin.

use crate::harness::{harness, says, text, TestResult};
use serde_json::json;

const POOL: [(&str, &str); 3] = [
    ("xcp_ng.pool.id", "0A1B2C3D-0000-4000-8000-000000000001"),
    ("xcp_ng.pool.name", "lab-pool"),
    ("oneuptime.agent.version", "18.8.0"),
];

#[tokio::test]
async fn a_pool_s_hosts_machines_and_storage_are_listed_and_counted() -> TestResult {
    let mut h = ou_testkit::or_skip!(harness().await?);
    let vm = [
        ("uuid", "VM-1"),
        ("vm_name", "web"),
        ("host_id", "HOST-1"),
        ("host_name", "xcp1"),
    ];
    let sr = [
        ("sr_uuid", "sr-1"),
        ("sr_name", "nfs"),
        ("sr_type", "nfs"),
        ("content_type", "user"),
    ];
    let readings: &[crate::harness::Reading<'_>] = &[
        (
            "xcp_host_status",
            1.0,
            &[
                ("uuid", "HOST-1"),
                ("host_name", "xcp1"),
                ("power_state", "Running"),
                ("enabled", "true"),
            ],
        ),
        (
            "xcp_vm_status",
            1.0,
            &[vm[0], vm[1], ("power_state", "Running"), ("tags", "prod")],
        ),
        ("xcp_vm_cpu_usage", 0.125, &vm),
        (
            "xcp_vm_status",
            1.0,
            &[
                ("uuid", "vm-2"),
                ("vm_name", "old"),
                ("power_state", "Halted"),
            ],
        ),
        (
            "xcp_vm_memory_bytes",
            64.0,
            &[
                ("uuid", "dom0"),
                ("vm_name", "Control domain on host: xcp1"),
                ("is_control_domain", "true"),
            ],
        ),
        ("xcp_sr_physical_size_bytes", 1000.0, &sr),
        ("xcp_sr_physical_usage_bytes", 250.0, &sr),
        (
            "xcp_vdi_virtual_size_bytes",
            50.0,
            &[
                ("vdi_uuid", "vdi-1"),
                sr[0],
                ("vm_uuid", "VM-1"),
                ("vm_name", "web"),
            ],
        ),
    ];
    h.scrape(&POOL, readings).await?;
    let pool_sql = r#"SELECT "_id", "name", "poolIdentifier", "reportedName", "otelCollectorStatus",
          "hostCount", "runningHostCount", "vmCount", "runningVmCount", "storageRepositoryCount",
          "vdiCount", "storageCapacityBytes", "storageUsedBytes"
        FROM "XcpNgPool" WHERE "projectId" = $1"#;
    let pool = h.row(pool_sql).await?;
    says(
        &pool,
        &json!({
            "name": "lab-pool", "poolIdentifier": "0a1b2c3d-0000-4000-8000-000000000001",
            "reportedName": "lab-pool", "otelCollectorStatus": "connected", "hostCount": 1,
            "runningHostCount": 1, "vmCount": 2, "runningVmCount": 1,
            "storageRepositoryCount": 1, "vdiCount": 1, "storageCapacityBytes": 1000,
            "storageUsedBytes": 250,
        }),
    );
    let rows = h
        .rows(
            r#"SELECT "kind", "externalId", "name", "powerState", "isUp", "isControlDomain",
                      "parentHostExternalId", "latestCpuPercent"::float8, "tags", "vmExternalId"
               FROM "XcpNgResource" WHERE "projectId" = $1 ORDER BY "externalId""#,
        )
        .await?;
    let find = |id: &str| {
        rows.iter()
            .find(|row| text(row, "externalId") == id)
            .ok_or_else(|| format!("no {id} in {rows:?}"))
    };
    says(
        find("vm-1")?,
        &json!({
            "kind": "VM", "name": "web", "powerState": "Running", "isUp": true, "tags": "prod",
            "isControlDomain": false, "parentHostExternalId": "host-1", "latestCpuPercent": 12.5,
        }),
    );
    says(
        find("vm-2")?,
        &json!({"powerState": "Halted", "isUp": false}),
    );
    says(
        find("dom0")?,
        &json!({"isControlDomain": true, "isUp": true}),
    );
    says(
        find("vdi-1")?,
        &json!({"kind": "VDI", "vmExternalId": "vm-1"}),
    );

    // The states are charted as series of numbers, which the plugin has none of.
    let names: Vec<String> = h
        .rows(
            r#"SELECT "name" FROM "MetricType"
               WHERE "projectId" = $1 AND "name" LIKE 'xcp\_ng.%' ORDER BY "name""#,
        )
        .await?
        .iter()
        .map(|row| text(row, "name").to_string())
        .collect();
    assert!(
        names.contains(&"xcp_ng.vm.running".to_string())
            && names.contains(&"xcp_ng.host.enabled".to_string()),
        "{names:?}"
    );

    // The pool is renamed in Xen Orchestra: OneUptime follows, as nobody named it here.
    h.restart()?;
    h.open_gates("xcp-ng-pool-last-seen", text(&pool, "_id"))
        .await;
    let renamed = [POOL[0], ("xcp_ng.pool.name", "lab-renamed"), POOL[2]];
    h.scrape(&renamed, readings).await?;
    says(
        &h.row(pool_sql).await?,
        &json!({"name": "lab-renamed", "reportedName": "lab-renamed"}),
    );
    // Its Feed says so, and nothing of the readings before.
    let line = r#"SELECT "feedInfoInMarkdown" AS "says", "moreInformationInMarkdown" AS "beside"
        FROM "XcpNgPoolFeed"
        WHERE "projectId" = $1 AND "xcpNgPoolFeedEventType" = 'XcpNgPoolUpdated'"#;
    let line = h.row(line).await?;
    let told = text(&line, "says");
    assert!(
        told.starts_with("📝 [XCP-ng Pool lab-renamed](") && told.ends_with(") was updated."),
        "{told}"
    );
    assert_eq!(text(&line, "beside"), "**Updated fields**: `name`");
    Ok(())
}
