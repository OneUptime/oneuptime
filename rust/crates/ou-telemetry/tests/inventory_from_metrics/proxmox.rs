//! `ProxmoxResource` and the cluster's counts, from the agent's exporter and from Proxmox
//! VE's own push.

use crate::harness::{
    harness, minutes_ago, on_each_server, resource_metrics, says, text, Harness, Reading,
    TestResult,
};
use chrono::Utc;
use ou_telemetry::inventory::proxmox_native::clear_roster_cache;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceStore};
use serde_json::{json, Value};

const CLUSTER: [(&str, &str); 2] = [
    ("proxmox.cluster.name", "pve-prod"),
    ("oneuptime.agent.version", "18.8.0"),
];

const RESOURCES: &str = r#"SELECT "kind", "externalId", "name", "vmid", "guestType", "parentNodeName",
      "isUp", "haState", "onboot", "uptimeSeconds", "latestCpuPercent"::float8, "latestMemoryBytes",
      "maxMemoryBytes", "latestMemoryPercent"::float8, "isBackedUp", "isTemplate", "tags",
      "lockState", "cpuCount", "storageType", "isShared", "isNativePush", "lastPowerTaskType",
      "lastPowerTaskUser"
    FROM "ProxmoxResource" WHERE "projectId" = $1 ORDER BY "externalId""#;

const COUNTS: &str = r#"SELECT "name", "otelCollectorStatus", "nodeCount", "onlineNodeCount",
      "guestCount", "storageCount", "guestsWithoutBackupCount", "pveVersion", "isQuorate",
      "lastSeenAt" IS NOT NULL AS "seen", "agentLastSeenAt" IS NOT NULL AS "agentSeen"
    FROM "ProxmoxCluster" WHERE "projectId" = $1"#;

async fn resource(h: &Harness, id: &str) -> Result<Value, Box<dyn std::error::Error>> {
    h.rows(RESOURCES)
        .await?
        .into_iter()
        .find(|row| text(row, "externalId") == id)
        .ok_or_else(|| format!("no {id}").into())
}

#[tokio::test]
async fn an_agent_s_scrape_lists_the_cluster_and_counts_it() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    // The agent is heard, and the cluster is not yet: nothing was read of it.
    h.log(&CLUSTER, "collector started").await?;
    says(
        &h.row(COUNTS).await?,
        &json!({"otelCollectorStatus": "disconnected", "seen": false, "agentSeen": true}),
    );

    let vm = [("id", "qemu/100")];
    let node = [("id", "node/pve1")];
    h.scrape(
        &CLUSTER,
        &[
            ("pve_version_info", 1.0, &[("version", "8.2.4")]),
            ("pve_up", 1.0, &[("id", "cluster/pve-prod")]),
            ("pve_up", 1.0, &node),
            (
                "pve_node_info",
                1.0,
                &[node[0], ("name", "pve1"), ("level", "c")],
            ),
            ("pve_up", 0.0, &[("id", "node/pve2")]),
            (
                "pve_guest_info",
                1.0,
                &[
                    vm[0],
                    ("name", "web"),
                    ("node", "pve1"),
                    ("template", "0"),
                    ("tags", "prod;web"),
                ],
            ),
            ("pve_up", 1.0, &vm),
            ("pve_cpu_usage_ratio", 0.25, &vm),
            ("pve_cpu_usage_limit", 4.0, &vm),
            ("pve_memory_usage_bytes", 256.0, &vm),
            ("pve_memory_size_bytes", 1024.0, &vm),
            ("pve_lock_state", 0.0, &[vm[0], ("state", "migrate")]),
            ("pve_lock_state", 1.0, &[vm[0], ("state", "backup")]),
            (
                "pve_guest_info",
                1.0,
                &[("id", "lxc/101"), ("name", "dns"), ("node", "pve1")],
            ),
            ("pve_not_backed_up_total", 1.0, &[]),
            ("pve_not_backed_up_info", 1.0, &[("id", "lxc/101")]),
            (
                "pve_storage_info",
                1.0,
                &[
                    ("id", "storage/pve1/local"),
                    ("node", "pve1"),
                    ("storage", "local"),
                    ("plugintype", "dir"),
                ],
            ),
            ("pve_storage_shared", 0.0, &[("id", "storage/pve1/local")]),
        ],
    )
    .await?;

    says(
        &h.row(COUNTS).await?,
        &json!({
            "name": "pve-prod", "otelCollectorStatus": "connected", "seen": true,
            "nodeCount": 2, "onlineNodeCount": 1, "guestCount": 2, "storageCount": 1,
            "guestsWithoutBackupCount": 1, "pveVersion": "8.2.4", "isQuorate": true,
        }),
    );
    says(
        &resource(&h, "qemu/100").await?,
        &json!({
            "kind": "Guest", "name": "web", "vmid": 100, "guestType": "qemu",
            "parentNodeName": "pve1", "isUp": true, "latestCpuPercent": 25, "cpuCount": 4,
            "latestMemoryBytes": 256, "maxMemoryBytes": 1024, "latestMemoryPercent": 25,
            "isBackedUp": true, "isTemplate": false, "tags": "prod;web", "lockState": "backup",
        }),
    );
    says(
        &resource(&h, "lxc/101").await?,
        &json!({"guestType": "lxc", "isBackedUp": false}),
    );
    says(
        &resource(&h, "storage/pve1/local").await?,
        &json!({"name": "local", "storageType": "dir", "isShared": false}),
    );
    says(&resource(&h, "node/pve2").await?, &json!({"isUp": false}));
    Ok(())
}

/// The parts in which the scrape of a large cluster comes.
const PARTS: [&[Reading<'static>]; 2] = [
    &[
        ("pve_up", 1.0, &[("id", "node/pve1")]),
        ("pve_up", 0.0, &[("id", "node/pve2")]),
        (
            "pve_guest_info",
            1.0,
            &[("id", "qemu/100"), ("name", "web")],
        ),
    ],
    &[
        ("pve_up", 1.0, &[("id", "node/pve3")]),
        ("pve_guest_info", 1.0, &[("id", "qemu/101"), ("name", "db")]),
        ("pve_guest_info", 1.0, &[("id", "lxc/102"), ("name", "dns")]),
        (
            "pve_storage_info",
            1.0,
            &[("id", "storage/pve1/local"), ("storage", "local")],
        ),
    ],
];

#[tokio::test]
async fn a_scrape_that_comes_in_several_requests_is_counted_whole_in_any_order() -> TestResult {
    for order in [[0, 1], [1, 0]] {
        let h = ou_testkit::or_skip!(harness().await?);
        for part in order {
            h.scrape(&CLUSTER, PARTS[part]).await?;
        }
        says(
            &h.row(COUNTS).await?,
            &json!({"nodeCount": 3, "onlineNodeCount": 2, "guestCount": 3, "storageCount": 1}),
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_guest_s_configuration_and_its_last_power_task_are_kept_on_its_row() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let vm = [("id", "qemu/100"), ("node", "pve1")];
    h.scrape(
        &CLUSTER,
        &[("pve_guest_info", 1.0, &[vm[0], vm[1], ("name", "web")])],
    )
    .await?;
    // Its configuration is read by a collector of its own; a guest only that names is no
    // guest of the cluster's.
    h.scrape(
        &CLUSTER,
        &[
            ("pve_onboot_status", 1.0, &vm),
            ("pve_onboot_status", 1.0, &[("id", "qemu/999")]),
        ],
    )
    .await?;
    says(&resource(&h, "qemu/100").await?, &json!({"onboot": true}));
    assert_eq!(h.count("ProxmoxResource").await?, 1);

    // What the AI agent read of the task log.
    let stopped_at = minutes_ago(3).timestamp() as f64;
    h.scrape(
        &[
            ("proxmox.cluster.name", "pve-prod"),
            ("proxmox.report.source", "task-log"),
        ],
        &[(
            "pve_guest_last_power_task",
            stopped_at,
            &[
                vm[0],
                ("pve.task.type", "qmstop"),
                ("pve.task.user", "ops@pam"),
                ("pve.task.status", "OK"),
            ],
        )],
    )
    .await?;
    says(
        &resource(&h, "qemu/100").await?,
        &json!({"lastPowerTaskType": "qmstop", "lastPowerTaskUser": "ops@pam"}),
    );
    Ok(())
}

/// A node's own push (Datacenter > Metric Server).
fn push(node: &str, guest: &str) -> Value {
    let vm = [
        ("vmid", guest),
        ("name", "app"),
        ("type", "qemu"),
        ("node", node),
    ];
    resource_metrics(
        &[
            ("service.name", "proxmox-ve"),
            ("service.version", "9.0.3/0123456789abcdef"),
            ("proxmox.cluster", "lab"),
            ("proxmox.node", node),
        ],
        &[
            ("proxmox_node_uptime", 3600.0, &[("node", node)]),
            ("proxmox_node_cpustat_cpu", 0.5, &[("node", node)]),
            ("proxmox_node_cpustat_cpus", 8.0, &[("node", node)]),
            ("proxmox_vm_uptime", 60.0, &vm),
            ("proxmox_vm_mem", 512.0, &vm),
        ],
        Utc::now(),
    )
}

#[tokio::test]
async fn proxmox_ve_s_own_push_fills_the_same_inventory() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    h.metrics(vec![push("pve1", "100")]).await?;
    h.metrics(vec![push("pve2", "200")]).await?;
    // The push is a cluster's: no service is made of it.
    assert_eq!(h.count("Service").await?, 0);
    let cluster = h.row(COUNTS).await?;
    // Each node says only what it holds itself.
    says(
        &cluster,
        &json!({
            "name": "lab", "otelCollectorStatus": "connected", "nodeCount": 2,
            "onlineNodeCount": 2, "guestCount": 2, "storageCount": 0,
        }),
    );
    says(
        &resource(&h, "node/pve1").await?,
        &json!({"kind": "Node", "isUp": true, "latestCpuPercent": 50, "cpuCount": 8}),
    );
    says(
        &resource(&h, "qemu/200").await?,
        &json!({"kind": "Guest", "name": "app", "parentNodeName": "pve2", "latestMemoryBytes": 512}),
    );
    Ok(())
}

#[tokio::test]
async fn a_node_that_stops_pushing_is_said_to_be_down_by_the_others() -> TestResult {
    on_each_server(a_node_stops_pushing).await
}

async fn a_node_stops_pushing(h: Harness) -> TestResult {
    let nodes = ["pve1", "pve2", "pve3"];
    for node in nodes {
        h.metrics(vec![push(node, "100")]).await?;
    }
    let cluster = h
        .row(r#"SELECT "_id"::text AS "id" FROM "ProxmoxCluster" WHERE "projectId" = $1"#)
        .await?;
    let live = |node: &str| {
        format!(
            "proxmox-native-node-live-{}:{}:{node}",
            h.project_id,
            text(&cluster, "id")
        )
    };

    // Two minutes on: pve1 and pve2 have pushed all the while, and pve3 has not since, so the
    // server's cache has let go of its last push.
    let now = Utc::now().timestamp_millis();
    for node in ["pve1", "pve2"] {
        let pushed = format!("{},{}", now - 150_000, now - 10_000);
        h.cache
            .set(&live(node), pushed, std::time::Duration::from_secs(120))
            .await?;
    }
    h.cache.delete(&live("pve3")).await?;
    sqlx::query(
        r#"UPDATE "ProxmoxResource" SET "lastSeenAt" = NOW() - INTERVAL '150 seconds'
           WHERE "projectId" = $1::uuid AND "externalId" = 'node/pve3'"#,
    )
    .bind(&h.project_id)
    .execute(&h.pool)
    .await?;
    clear_roster_cache();
    h.metrics(vec![push("pve1", "100")]).await?;

    // Its row is Offline, and the others' are not.
    let up: Vec<Value> = h
        .rows(RESOURCES)
        .await?
        .into_iter()
        .filter(|row| text(row, "kind") == "Node")
        .map(|row| row["isUp"].clone())
        .collect();
    assert_eq!(up, [json!(true), json!(true), json!(false)]);
    says(
        &h.row(COUNTS).await?,
        &json!({"nodeCount": 3, "onlineNodeCount": 2, "guestCount": 1}),
    );
    // What the Node Offline template asks for (`pve_up` below 1 of a node, by its id), said of
    // it alone.
    let down: Vec<Value> = h
        .stored("MetricItemV3")
        .await?
        .into_iter()
        .filter(|row| text(row, "name") == "pve_up" && row["value"].as_f64() < Some(1.0))
        .collect();
    assert!(!down.is_empty());
    for row in &down {
        says(
            &row["attributes"],
            &json!({
                "pve.scope": "node", "id": "node/pve3",
                "oneuptime.proxmox.inferred": "not-reporting",
            }),
        );
    }
    h.forget_keys(&nodes.map(live)).await;
    Ok(())
}

#[tokio::test]
async fn a_reading_is_filed_under_the_cluster_and_its_name_stored_in_lower_case() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    h.metrics(vec![resource_metrics(
        &CLUSTER,
        &[("PVE_Up", 1.0, &[("id", "node/pve1")])],
        Utc::now(),
    )])
    .await?;
    let metric = h
        .row(r#"SELECT "name" FROM "MetricType" WHERE "projectId" = $1"#)
        .await?;
    assert_eq!(text(&metric, "name"), "pve_up");
    Ok(())
}

/// A host's link to its Proxmox guest's cluster (`tryLinkHostToProxmoxGuest`).
const HOSTS: &str = r#"SELECT LOWER("hostIdentifier") AS "host", "proxmoxClusterId"::text AS "cluster"
    FROM "Host" WHERE "projectId" = $1 ORDER BY LOWER("hostIdentifier")"#;

const CPU: [Reading<'static>; 1] = [("system.cpu.utilization", 0.5, &[("state", "user")])];

#[tokio::test]
async fn a_host_called_what_a_guest_is_called_is_linked_to_its_cluster() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    h.scrape(
        &CLUSTER,
        &[
            ("pve_up", 1.0, &[("id", "cluster/pve-prod")]),
            (
                "pve_guest_info",
                1.0,
                &[("id", "qemu/100"), ("name", "web"), ("node", "pve1")],
            ),
        ],
    )
    .await?;
    let cluster = h
        .row(r#"SELECT "_id"::text AS "id" FROM "ProxmoxCluster" WHERE "projectId" = $1"#)
        .await?;

    // The agent inside the guest reports under the guest's name, whatever its case; a host
    // no guest is called is linked to nothing.
    h.scrape(&[("host.name", "WEB")], &CPU).await?;
    h.scrape(&[("host.name", "db-1")], &CPU).await?;
    assert_eq!(
        h.rows(HOSTS).await?,
        vec![
            json!({"host": "db-1", "cluster": null}),
            json!({"host": "web", "cluster": text(&cluster, "id")}),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_host_s_cluster_is_never_changed_and_a_miss_is_tried_again() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let store = PgTelemetryServiceStore::new(h.pool.clone());
    h.scrape(&[("host.name", "web")], &CPU).await?;
    let host = h
        .row(r#"SELECT "_id"::text AS "id" FROM "Host" WHERE "projectId" = $1"#)
        .await?;
    let host_id = text(&host, "id");

    // No guest is called so yet: not linked, and nothing is written.
    assert!(
        !store
            .link_host_to_proxmox_guest(&h.project_id, host_id, "web")
            .await?
    );
    assert_eq!(h.row(HOSTS).await?["cluster"], Value::Null);

    // Two clusters each hold a guest of that name: the host takes the newest guest's cluster,
    // and keeps it once the other's guest is the only one left.
    h.scrape(
        &CLUSTER,
        &[(
            "pve_guest_info",
            1.0,
            &[("id", "qemu/100"), ("name", "Web"), ("node", "pve1")],
        )],
    )
    .await?;
    h.scrape(
        &[("proxmox.cluster.name", "pve-dr"), CLUSTER[1]],
        &[(
            "pve_guest_info",
            1.0,
            &[("id", "qemu/200"), ("name", "web"), ("node", "dr1")],
        )],
    )
    .await?;
    sqlx::query(
        r#"UPDATE "ProxmoxResource" SET "createdAt" = NOW() - INTERVAL '1 hour' WHERE "externalId" = 'qemu/100'"#,
    )
    .execute(&h.pool)
    .await?;
    let dr = h
        .row(r#"SELECT "_id"::text AS "id" FROM "ProxmoxCluster" WHERE "projectId" = $1 AND "name" = 'pve-dr'"#)
        .await?;
    assert!(
        store
            .link_host_to_proxmox_guest(&h.project_id, host_id, "web")
            .await?
    );
    assert_eq!(h.row(HOSTS).await?["cluster"], json!(text(&dr, "id")));
    sqlx::query(
        r#"UPDATE "ProxmoxResource" SET "deletedAt" = NOW() WHERE "externalId" = 'qemu/200'"#,
    )
    .execute(&h.pool)
    .await?;
    assert!(
        store
            .link_host_to_proxmox_guest(&h.project_id, host_id, "web")
            .await?
    );
    assert_eq!(h.row(HOSTS).await?["cluster"], json!(text(&dr, "id")));

    // A host that is gone is linked to nothing.
    sqlx::query(r#"UPDATE "Host" SET "deletedAt" = NOW(), "proxmoxClusterId" = NULL"#)
        .execute(&h.pool)
        .await?;
    assert!(
        !store
            .link_host_to_proxmox_guest(&h.project_id, host_id, "web")
            .await?
    );
    Ok(())
}
