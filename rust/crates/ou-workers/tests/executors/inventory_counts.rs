//! The sweeps of the inventories have the row of each cluster and vCenter say how much it still
//! holds: of a kind of which nothing is reported any more, nothing.

use crate::fixtures::{deps, run_job, TestResult};
use chrono::{TimeDelta, Utc};
use ou_model_hooks::resource_rules::testing::seed;
use ou_workers::execution::JobDeadline;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error>;

/// What a sweep goes over.
struct Swept {
    job: &'static str,
    owners: &'static str,
    inventory: &'static str,
    owner_column: &'static str,
    /// What an agent still reports, and what it does not any more.
    left: Vec<Value>,
    gone: Vec<Value>,
    /// What the owner's row says before the sweep, and what it says after it.
    before: Value,
    after: Value,
}

fn sweeps() -> Vec<Swept> {
    vec![
        Swept {
            job: "DockerSwarm:CleanupStaleResources",
            owners: "DockerSwarmCluster",
            inventory: "DockerSwarmResource",
            owner_column: "dockerSwarmClusterId",
            left: vec![
                json!({"kind": "Node", "role": "manager", "isReady": true}),
                json!({"kind": "Node", "role": "worker", "isReady": true}),
                json!({"kind": "Volume"}),
            ],
            gone: vec![
                json!({"kind": "Stack"}),
                json!({"kind": "Service", "isReady": true}),
                json!({"kind": "Task", "isReady": true}),
                json!({"kind": "Network"}),
            ],
            // Its nodes were counted wrong.
            before: json!({
                "nodeCount": 1, "readyNodeCount": 1, "managerNodeCount": 1, "serviceCount": 1,
                "taskCount": 1, "runningTaskCount": 1, "stackCount": 1, "networkCount": 1,
            }),
            after: json!({
                "nodeCount": 2, "readyNodeCount": 2, "managerNodeCount": 1, "serviceCount": 0,
                "taskCount": 0, "runningTaskCount": 0, "stackCount": 0, "networkCount": 0,
            }),
        },
        Swept {
            job: "Proxmox:CleanupStaleResources",
            owners: "ProxmoxCluster",
            inventory: "ProxmoxResource",
            owner_column: "proxmoxClusterId",
            left: vec![
                json!({"kind": "Node", "isUp": true}),
                json!({"kind": "Node", "isUp": false}),
            ],
            gone: vec![
                json!({"kind": "Guest", "isUp": true}),
                json!({"kind": "Storage"}),
            ],
            before: json!({
                "nodeCount": 2, "onlineNodeCount": 2, "guestCount": 1, "storageCount": 1,
            }),
            after: json!({
                "nodeCount": 2, "onlineNodeCount": 1, "guestCount": 0, "storageCount": 0,
            }),
        },
        Swept {
            job: "VMware:CleanupStaleResources",
            owners: "VMwareVCenter",
            inventory: "VMwareResource",
            owner_column: "vmwareVCenterId",
            left: vec![json!({"kind": "Datacenter"}), json!({"kind": "Host"})],
            gone: vec![
                json!({"kind": "VirtualMachine", "isPoweredOn": true}),
                json!({"kind": "ResourcePool"}),
                json!({"kind": "Datastore", "maxDiskBytes": 1000, "latestDiskBytes": 300}),
            ],
            before: json!({
                "datacenterCount": 1, "hostCount": 2, "vmCount": 1, "poweredOnVmCount": 1,
                "resourcePoolCount": 1, "datastoreCount": 1, "datastoreCapacityBytes": 1000,
                "datastoreUsedBytes": 300,
            }),
            after: json!({
                "datacenterCount": 1, "hostCount": 1, "vmCount": 0, "poweredOnVmCount": 0,
                "resourcePoolCount": 0, "datastoreCount": 0, "datastoreCapacityBytes": null,
                "datastoreUsedBytes": null,
            }),
        },
        Swept {
            job: "Ceph:CleanupStaleResources",
            owners: "CephCluster",
            inventory: "CephResource",
            owner_column: "cephClusterId",
            left: vec![
                json!({"kind": "Mon"}),
                json!({"kind": "Osd", "isUp": true, "isIn": true}),
            ],
            gone: vec![
                json!({"kind": "Osd", "isUp": false, "isIn": true}),
                json!({"kind": "Pool"}),
            ],
            before: json!({
                "monCount": 3, "osdCount": 2, "osdUpCount": 1, "osdInCount": 2, "poolCount": 1,
            }),
            after: json!({
                "monCount": 1, "osdCount": 1, "osdUpCount": 1, "osdInCount": 1, "poolCount": 0,
            }),
        },
    ]
}

/// A cluster or vCenter that was last heard `silent_for` ago, with all it held.
async fn new_owner(
    pool: &PgPool,
    project: &str,
    swept: &Swept,
    status: &str,
    silent_for: TimeDelta,
) -> Result<String, AnyError> {
    let heard_at = Utc::now() - silent_for;
    let mut owner = swept.before.clone();
    owner["name"] = json!(Uuid::new_v4().to_string());
    owner["otelCollectorStatus"] = json!(status);
    owner["lastSeenAt"] = json!(heard_at);
    let owner = seed(pool, project, swept.owners, owner).await?;
    for (rows, minutes_before) in [(&swept.left, 1), (&swept.gone, 120)] {
        for row in rows {
            let mut row = row.clone();
            row[swept.owner_column] = json!(owner);
            row["externalId"] = json!(Uuid::new_v4().to_string());
            row["lastSeenAt"] = json!(heard_at - TimeDelta::minutes(minutes_before));
            seed(pool, project, swept.inventory, row).await?;
        }
    }
    Ok(owner)
}

/// What the owner's row says of how much it holds, and which write of it that is.
async fn said(pool: &PgPool, swept: &Swept, owner: &str) -> Result<(Value, String), AnyError> {
    let sql = format!(
        r#"SELECT to_jsonb(o), xmin::text FROM "{}" AS o WHERE "_id" = $1::uuid"#,
        swept.owners
    );
    let (row, written): (Value, String) = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(owner)
        .fetch_one(pool)
        .await?;
    let columns = swept.after.as_object().ok_or("the numbers are an object")?;
    let says = columns
        .keys()
        .map(|column| (column.clone(), row[column].clone()))
        .collect();
    Ok((Value::Object(says), written))
}

#[tokio::test]
async fn a_sweep_has_each_row_say_how_much_is_left() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project = seed(&pool, "", "Project", json!({"name": "Inventories"})).await?;
    for swept in sweeps() {
        let job = swept.job;
        let heard = new_owner(&pool, &project, &swept, "connected", TimeDelta::zero()).await?;
        let silent = new_owner(&pool, &project, &swept, "disconnected", TimeDelta::days(2)).await?;

        run_job(&deps, job, JobDeadline::none()).await?;
        let (says, written) = said(&pool, &swept, &heard).await?;
        assert_eq!(says, swept.after, "{job}");
        // Of one that nothing is heard of, what was known last stays.
        let (says, _) = said(&pool, &swept, &silent).await?;
        assert_eq!(says, swept.before, "{job}");

        // What is right is not written again.
        run_job(&deps, job, JobDeadline::none()).await?;
        assert_eq!(said(&pool, &swept, &heard).await?.1, written, "{job}");
    }
    Ok(())
}
