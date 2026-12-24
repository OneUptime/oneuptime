//! How much each cluster, vCenter, host and fleet holds, as its own row says it (`nodeCount`,
//! `vmCount`, `containersRunning`): the numbers that the lists, the API and the MCP tools show.
//!
//! They are counted from the rows of the inventory, as the pages count them
//! (`inventory-summary`): each time rows were written, and after a sweep took the rows of what is
//! gone. What one request carries says nothing of them: a large snapshot comes in several, and none
//! names a kind of which nothing is left.

use super::container_host::{parse_id, InventoryWriteError};
use super::docker_swarm;
use sqlx::PgPool;
use uuid::Uuid;

/// What the rows of one table say of their inventories.
#[derive(Debug)]
pub struct InventoryCounts {
    /// The table of the clusters, vCenters, hosts or fleets.
    owner: &'static str,
    /// What is counted: the table of what they hold, or the part of it that their pages list.
    inventory: &'static str,
    /// Its column with the owner's id.
    owner_column: &'static str,
    /// Which rows `r` of the inventory are counted at all.
    counted: &'static str,
    /// Each column of the owner's row, and what it says of those rows.
    columns: &'static [(&'static str, Held)],
}

/// What a column says of the rows `r` that an owner holds.
#[derive(Debug, Clone, Copy)]
enum Held {
    /// How many there are of which this is true.
    Count(&'static str),
    /// The sum of a column over those of which the condition is true; null when none of them has
    /// a value there.
    Sum(&'static str, &'static str),
}

/// `KubernetesCluster`.
pub const KUBERNETES_CLUSTER_COUNTS: InventoryCounts = InventoryCounts {
    owner: "KubernetesCluster",
    inventory: r#""KubernetesResource""#,
    owner_column: "kubernetesClusterId",
    counted: r#"r."kind" IN ('Node', 'Pod', 'Namespace')"#,
    columns: &[
        ("nodeCount", Held::Count(r#"r."kind" = 'Node'"#)),
        ("podCount", Held::Count(r#"r."kind" = 'Pod'"#)),
        ("namespaceCount", Held::Count(r#"r."kind" = 'Namespace'"#)),
    ],
};

/// `DockerSwarmCluster`.
pub const DOCKER_SWARM_CLUSTER_COUNTS: InventoryCounts = InventoryCounts {
    owner: "DockerSwarmCluster",
    inventory: docker_swarm::LISTED_RESOURCES,
    owner_column: "dockerSwarmClusterId",
    counted: r#"r."kind" IN ('Node', 'Service', 'Task', 'Stack', 'Network')"#,
    columns: &[
        ("nodeCount", Held::Count(r#"r."kind" = 'Node'"#)),
        (
            "readyNodeCount",
            Held::Count(r#"r."kind" = 'Node' AND r."isReady" IS TRUE"#),
        ),
        (
            "managerNodeCount",
            Held::Count(r#"r."kind" = 'Node' AND r."role" = 'manager'"#),
        ),
        ("serviceCount", Held::Count(r#"r."kind" = 'Service'"#)),
        ("taskCount", Held::Count(r#"r."kind" = 'Task'"#)),
        (
            "runningTaskCount",
            Held::Count(r#"r."kind" = 'Task' AND r."isReady" IS TRUE"#),
        ),
        ("stackCount", Held::Count(r#"r."kind" = 'Stack'"#)),
        ("networkCount", Held::Count(r#"r."kind" = 'Network'"#)),
    ],
};

/// `ProxmoxCluster`.
pub const PROXMOX_CLUSTER_COUNTS: InventoryCounts = InventoryCounts {
    owner: "ProxmoxCluster",
    inventory: r#""ProxmoxResource""#,
    owner_column: "proxmoxClusterId",
    counted: r#"r."kind" IN ('Node', 'Guest', 'Storage')"#,
    columns: &[
        ("nodeCount", Held::Count(r#"r."kind" = 'Node'"#)),
        (
            "onlineNodeCount",
            Held::Count(r#"r."kind" = 'Node' AND r."isUp" IS TRUE"#),
        ),
        ("guestCount", Held::Count(r#"r."kind" = 'Guest'"#)),
        ("storageCount", Held::Count(r#"r."kind" = 'Storage'"#)),
    ],
};

/// `VMwareVCenter`. A template is a row of the machines, and no machine.
pub const VMWARE_VCENTER_COUNTS: InventoryCounts = InventoryCounts {
    owner: "VMwareVCenter",
    inventory: r#""VMwareResource""#,
    owner_column: "vmwareVCenterId",
    counted: r#"(r."kind" <> 'VirtualMachine' OR r."isTemplate" IS NOT TRUE)"#,
    columns: &[
        ("datacenterCount", Held::Count(r#"r."kind" = 'Datacenter'"#)),
        ("clusterCount", Held::Count(r#"r."kind" = 'Cluster'"#)),
        ("hostCount", Held::Count(r#"r."kind" = 'Host'"#)),
        ("vmCount", Held::Count(r#"r."kind" = 'VirtualMachine'"#)),
        (
            "poweredOnVmCount",
            Held::Count(r#"r."kind" = 'VirtualMachine' AND r."isPoweredOn" IS TRUE"#),
        ),
        ("datastoreCount", Held::Count(r#"r."kind" = 'Datastore'"#)),
        (
            "resourcePoolCount",
            Held::Count(r#"r."kind" = 'ResourcePool'"#),
        ),
        (
            "datastoreCapacityBytes",
            Held::Sum("maxDiskBytes", r#"r."kind" = 'Datastore'"#),
        ),
        (
            "datastoreUsedBytes",
            Held::Sum("latestDiskBytes", r#"r."kind" = 'Datastore'"#),
        ),
    ],
};

/// `CephCluster`.
pub const CEPH_CLUSTER_COUNTS: InventoryCounts = InventoryCounts {
    owner: "CephCluster",
    inventory: r#""CephResource""#,
    owner_column: "cephClusterId",
    counted: r#"r."kind" IN ('Mon', 'Osd', 'Pool')"#,
    columns: &[
        ("monCount", Held::Count(r#"r."kind" = 'Mon'"#)),
        ("osdCount", Held::Count(r#"r."kind" = 'Osd'"#)),
        (
            "osdUpCount",
            Held::Count(r#"r."kind" = 'Osd' AND r."isUp" IS TRUE"#),
        ),
        (
            "osdInCount",
            Held::Count(r#"r."kind" = 'Osd' AND r."isIn" IS TRUE"#),
        ),
        ("poolCount", Held::Count(r#"r."kind" = 'Pool'"#)),
    ],
};

/// `IoTFleet`: a device is one whatever it is called.
pub const IOT_FLEET_COUNTS: InventoryCounts = InventoryCounts {
    owner: "IoTFleet",
    inventory: r#""IoTDevice""#,
    owner_column: "iotFleetId",
    counted: "TRUE",
    columns: &[
        ("deviceCount", Held::Count("TRUE")),
        ("onlineDeviceCount", Held::Count(r#"r."isUp" IS TRUE"#)),
    ],
};

/// `DockerHost`.
pub const DOCKER_HOST_COUNTS: InventoryCounts = InventoryCounts {
    owner: "DockerHost",
    inventory: r#""DockerResource""#,
    owner_column: "dockerHostId",
    counted: CONTAINERS,
    columns: CONTAINERS_BY_STATE,
};

/// `PodmanHost`.
pub const PODMAN_HOST_COUNTS: InventoryCounts = InventoryCounts {
    owner: "PodmanHost",
    inventory: r#""PodmanResource""#,
    owner_column: "podmanHostId",
    counted: CONTAINERS,
    columns: CONTAINERS_BY_STATE,
};

const CONTAINERS: &str = r#"r."kind" = 'Container'"#;

const CONTAINERS_BY_STATE: &[(&str, Held)] = &[
    (
        "containersRunning",
        Held::Count(r#"LOWER(r."state") = 'running'"#),
    ),
    (
        "containersStopped",
        Held::Count(r#"LOWER(r."state") IN ('exited', 'dead', 'created')"#),
    ),
    (
        "containersPaused",
        Held::Count(r#"LOWER(r."state") = 'paused'"#),
    ),
];

impl Held {
    fn sql(self) -> String {
        match self {
            Self::Count(which) => format!(r#"COUNT(r."_id") FILTER (WHERE {which})::int"#),
            // A sum that the column cannot hold is cut: it never keeps the counts from being
            // written.
            Self::Sum(column, which) => {
                let sum = format!(r#"SUM(r."{column}") FILTER (WHERE {which})"#);
                format!(
                    "CASE WHEN {sum} IS NOT NULL THEN LEAST({sum}, {})::bigint END",
                    i64::MAX
                )
            }
        }
    }
}

impl InventoryCounts {
    /// What is held by each of the owners `$1`: a row each, with its id and the columns.
    fn held_sql(&self) -> String {
        let Self {
            owner,
            inventory,
            owner_column,
            counted,
            columns,
        } = self;
        let said: String = columns
            .iter()
            .map(|(column, held)| format!(r#", {} AS "{column}""#, held.sql()))
            .collect();
        format!(
            r#"SELECT owner."_id"{said}
                 FROM "{owner}" AS owner
                 LEFT JOIN {inventory} AS r
                   ON r."projectId" = owner."projectId"
                  AND r."{owner_column}" = owner."_id"
                  AND r."{owner_column}" = ANY($1)
                  AND r."deletedAt" IS NULL
                  AND {counted}
                WHERE owner."_id" = ANY($1)
                GROUP BY owner."_id""#
        )
    }

    /// Whether the row `o` of an owner says something else than what is `held`.
    fn differs_sql(&self) -> String {
        let columns_of = |row: &str| -> String {
            let columns: Vec<String> = self
                .columns
                .iter()
                .map(|(column, _)| format!(r#"{row}."{column}""#))
                .collect();
            columns.join(", ")
        };
        format!(
            "({}) IS DISTINCT FROM ({})",
            columns_of("o"),
            columns_of("held")
        )
    }
}

/// Has the rows of these owners say what they hold now, where they say something else.
pub async fn refresh_counts(
    pool: &PgPool,
    counts: &InventoryCounts,
    owners: &[Uuid],
) -> Result<(), sqlx::Error> {
    if owners.is_empty() {
        return Ok(());
    }
    let owner = counts.owner;
    let hold = format!(
        r#"SELECT 1 FROM "{owner}" WHERE "_id" = ANY($1) ORDER BY "_id" FOR NO KEY UPDATE"#
    );
    let columns: String = counts
        .columns
        .iter()
        .map(|(column, _)| format!(r#""{column}" = held."{column}", "#))
        .collect();
    let write = format!(
        r#"UPDATE "{owner}" AS o SET {columns}"updatedAt" = now()
             FROM ({held}) AS held
            WHERE o."_id" = held."_id" AND {differs}"#,
        held = counts.held_sql(),
        differs = counts.differs_sql(),
    );
    let mut transaction = pool.begin().await?;
    // The rows are held before anything is counted: of two requests written at once, the one that
    // counts last has what both wrote.
    for sql in [hold, write] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(owners)
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await
}

/// [`refresh_counts`] for a sweep, which goes over many owners and finds most of them right: only
/// the rows that say something else are held.
pub async fn correct_counts(
    pool: &PgPool,
    counts: &InventoryCounts,
    owners: &[Uuid],
) -> Result<(), sqlx::Error> {
    let find = format!(
        r#"SELECT o."_id" FROM "{owner}" AS o JOIN ({held}) AS held ON held."_id" = o."_id"
            WHERE {differs}"#,
        owner = counts.owner,
        held = counts.held_sql(),
        differs = counts.differs_sql(),
    );
    let counted_otherwise: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(find))
        .bind(owners)
        .fetch_all(pool)
        .await?;
    refresh_counts(pool, counts, &counted_otherwise).await
}

/// [`refresh_counts`] of the owner whose rows a request wrote. Never fails: a failure is logged,
/// and the next request counts again.
pub async fn count_again(pool: &PgPool, counts: &InventoryCounts, owner_id: &str) {
    let counted = async {
        refresh_counts(pool, counts, &[parse_id(owner_id)?]).await?;
        Ok::<(), InventoryWriteError>(())
    }
    .await;
    if let Err(err) = counted {
        tracing::error!(
            owner_id,
            error = %err,
            "What a {} holds could not be counted",
            counts.owner
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeDelta, Utc};
    use ou_db_pg::{find_column, find_table};
    use ou_model_hooks::resource_rules::testing::seed;
    use serde_json::{json, Map, Value};
    use std::time::Duration;

    type AnyError = Box<dyn std::error::Error>;
    type TestResult = Result<(), AnyError>;

    /// What an owner holds, and what its row says of it.
    struct Inventory {
        counts: &'static InventoryCounts,
        table: &'static str,
        rows: Vec<Value>,
        says: Value,
    }

    fn containers(counts: &'static InventoryCounts, table: &'static str) -> Inventory {
        Inventory {
            counts,
            table,
            rows: vec![
                json!({"kind": "Container", "state": "running"}),
                json!({"kind": "Container", "state": "Running"}),
                json!({"kind": "Container", "state": "exited"}),
                json!({"kind": "Container", "state": "dead"}),
                json!({"kind": "Container", "state": "created"}),
                json!({"kind": "Container", "state": "paused"}),
                json!({"kind": "Container", "state": "restarting"}),
                json!({"kind": "Container"}),
                json!({"kind": "Image", "state": "running"}),
            ],
            says: json!({"containersRunning": 2, "containersStopped": 3, "containersPaused": 1}),
        }
    }

    fn inventories() -> Vec<Inventory> {
        vec![
            Inventory {
                counts: &KUBERNETES_CLUSTER_COUNTS,
                table: "KubernetesResource",
                rows: vec![
                    json!({"kind": "Node"}),
                    json!({"kind": "Pod"}),
                    json!({"kind": "Pod"}),
                    json!({"kind": "Namespace"}),
                    json!({"kind": "Deployment"}),
                ],
                says: json!({"nodeCount": 1, "podCount": 2, "namespaceCount": 1}),
            },
            Inventory {
                counts: &DOCKER_SWARM_CLUSTER_COUNTS,
                table: "DockerSwarmResource",
                rows: vec![
                    json!({"kind": "Node", "role": "manager", "isReady": true}),
                    json!({"kind": "Node", "role": "worker", "isReady": false}),
                    json!({"kind": "Node", "role": "worker"}),
                    json!({"kind": "Service", "isReady": true}),
                    json!({"kind": "Task", "isReady": true}),
                    json!({"kind": "Task", "isReady": false}),
                    json!({"kind": "Stack"}),
                    json!({"kind": "Network"}),
                    json!({"kind": "Network"}),
                    json!({"kind": "Volume"}),
                ],
                says: json!({
                    "nodeCount": 3, "readyNodeCount": 1, "managerNodeCount": 1, "serviceCount": 1,
                    "taskCount": 2, "runningTaskCount": 1, "stackCount": 1, "networkCount": 2,
                }),
            },
            Inventory {
                counts: &PROXMOX_CLUSTER_COUNTS,
                table: "ProxmoxResource",
                rows: vec![
                    json!({"kind": "Node", "isUp": true}),
                    json!({"kind": "Node", "isUp": false}),
                    json!({"kind": "Node"}),
                    json!({"kind": "Guest", "isUp": true}),
                    json!({"kind": "Guest"}),
                    json!({"kind": "Storage"}),
                    json!({"kind": "Cluster", "isUp": true}),
                ],
                says: json!({
                    "nodeCount": 3, "onlineNodeCount": 1, "guestCount": 2, "storageCount": 1,
                }),
            },
            Inventory {
                counts: &VMWARE_VCENTER_COUNTS,
                table: "VMwareResource",
                rows: vec![
                    json!({"kind": "Datacenter"}),
                    json!({"kind": "Cluster"}),
                    json!({"kind": "Host"}),
                    json!({"kind": "Host"}),
                    json!({"kind": "VirtualMachine", "isPoweredOn": true}),
                    json!({"kind": "VirtualMachine", "isPoweredOn": false, "isTemplate": false}),
                    json!({"kind": "VirtualMachine", "isPoweredOn": true, "isTemplate": true}),
                    json!({"kind": "ResourcePool"}),
                    json!({"kind": "Datastore", "maxDiskBytes": 1000, "latestDiskBytes": 300}),
                    json!({"kind": "Datastore", "maxDiskBytes": 500, "latestDiskBytes": 0}),
                    json!({"kind": "Datastore"}),
                ],
                says: json!({
                    "datacenterCount": 1, "clusterCount": 1, "hostCount": 2, "vmCount": 2,
                    "poweredOnVmCount": 1, "datastoreCount": 3, "resourcePoolCount": 1,
                    "datastoreCapacityBytes": 1500, "datastoreUsedBytes": 300,
                }),
            },
            Inventory {
                counts: &CEPH_CLUSTER_COUNTS,
                table: "CephResource",
                rows: vec![
                    json!({"kind": "Mon"}),
                    json!({"kind": "Osd", "isUp": true, "isIn": true}),
                    json!({"kind": "Osd", "isUp": false, "isIn": true}),
                    json!({"kind": "Osd"}),
                    json!({"kind": "Pool"}),
                    json!({"kind": "Pool"}),
                    json!({"kind": "Mds", "isUp": true}),
                ],
                says: json!({
                    "monCount": 1, "osdCount": 3, "osdUpCount": 1, "osdInCount": 2, "poolCount": 2,
                }),
            },
            Inventory {
                counts: &IOT_FLEET_COUNTS,
                table: "IoTDevice",
                rows: vec![
                    json!({"kind": "Device", "isUp": true}),
                    json!({"kind": "Gateway", "isUp": false}),
                    json!({"kind": "Sensor"}),
                ],
                says: json!({"deviceCount": 3, "onlineDeviceCount": 1}),
            },
            containers(&DOCKER_HOST_COUNTS, "DockerResource"),
            containers(&PODMAN_HOST_COUNTS, "PodmanResource"),
        ]
    }

    /// `row` with a text of its own in those of the columns that `table` has.
    fn named(table: &str, columns: &[&str], mut row: Value) -> Result<Value, AnyError> {
        let descriptor = find_table(table).ok_or("no such table")?;
        for column in columns {
            if find_column(descriptor, column).is_some() {
                row[*column] = json!(Uuid::new_v4().to_string());
            }
        }
        Ok(row)
    }

    async fn new_project(pool: &PgPool) -> Result<String, AnyError> {
        Ok(seed(pool, "", "Project", json!({"name": "Counts"})).await?)
    }

    /// A new owner, whose row says `row`.
    async fn new_owner(
        pool: &PgPool,
        project: &str,
        counts: &InventoryCounts,
        row: Value,
    ) -> Result<Uuid, AnyError> {
        let columns = ["name", "clusterIdentifier", "hostIdentifier"];
        let row = named(counts.owner, &columns, row)?;
        Ok(Uuid::parse_str(
            &seed(pool, project, counts.owner, row).await?,
        )?)
    }

    /// Writes `row` to what the owner holds: seen now, when it does not say when.
    async fn hold(
        pool: &PgPool,
        project: &str,
        (counts, table): (&InventoryCounts, &str),
        owner: Uuid,
        row: Value,
    ) -> TestResult {
        let mut row = named(table, &["name", "externalId"], row)?;
        row[counts.owner_column] = json!(owner);
        if row.get("lastSeenAt").is_none() {
            row["lastSeenAt"] = json!(Utc::now());
        }
        seed(pool, project, table, row).await?;
        Ok(())
    }

    /// What the owner's row says in the columns that are counted, and which write of it that is.
    async fn said(
        pool: &PgPool,
        counts: &InventoryCounts,
        owner: Uuid,
    ) -> Result<(Value, String), AnyError> {
        let sql = format!(
            r#"SELECT to_jsonb(o), xmin::text FROM "{}" AS o WHERE "_id" = $1"#,
            counts.owner
        );
        let (row, written): (Value, String) = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(owner)
            .fetch_one(pool)
            .await?;
        let columns: Map<String, Value> = counts
            .columns
            .iter()
            .map(|(column, _)| (column.to_string(), row[*column].clone()))
            .collect();
        Ok((Value::Object(columns), written))
    }

    /// What the row of an owner says that holds nothing: a sum of nothing is not known.
    fn nothing(counts: &InventoryCounts) -> Value {
        let columns = counts.columns.iter().map(|(column, held)| match held {
            Held::Count(_) => (column.to_string(), json!(0)),
            Held::Sum(..) => (column.to_string(), Value::Null),
        });
        Value::Object(columns.collect())
    }

    #[tokio::test]
    async fn a_row_says_how_much_its_owner_holds() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = new_project(&pool).await?;
        let other_project = new_project(&pool).await?;
        for inventory in inventories() {
            let (counts, what) = (inventory.counts, inventory.counts.owner);
            let of = (counts, inventory.table);
            let owner = new_owner(&pool, &project, counts, json!({})).await?;
            let neighbour = new_owner(&pool, &project, counts, json!({})).await?;
            for row in &inventory.rows {
                hold(&pool, &project, of, owner, row.clone()).await?;
                hold(&pool, &project, of, neighbour, row.clone()).await?;
                hold(&pool, &other_project, of, owner, row.clone()).await?;
                let mut deleted = row.clone();
                deleted["deletedAt"] = json!(Utc::now());
                hold(&pool, &project, of, owner, deleted).await?;
            }

            refresh_counts(&pool, counts, &[owner]).await?;
            let (says, written) = said(&pool, counts, owner).await?;
            assert_eq!(says, inventory.says, "{what}");
            // Nobody asked for the neighbour's.
            let (says, _) = said(&pool, counts, neighbour).await?;
            assert_eq!(says, nothing(counts), "{what}");

            // What is right is not written again.
            refresh_counts(&pool, counts, &[owner]).await?;
            assert_eq!(said(&pool, counts, owner).await?.1, written, "{what}");

            // The last ones are gone.
            let empty = format!(r#"DELETE FROM "{}""#, inventory.table);
            sqlx::query(sqlx::AssertSqlSafe(empty))
                .execute(&pool)
                .await?;
            refresh_counts(&pool, counts, &[owner]).await?;
            let (says, _) = said(&pool, counts, owner).await?;
            assert_eq!(says, nothing(counts), "{what}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_sweep_writes_only_the_rows_that_say_something_else() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = new_project(&pool).await?;
        for inventory in inventories() {
            let (counts, what) = (inventory.counts, inventory.counts.owner);
            let right = new_owner(&pool, &project, counts, inventory.says.clone()).await?;
            let untold = new_owner(&pool, &project, counts, json!({})).await?;
            let emptied = new_owner(&pool, &project, counts, inventory.says.clone()).await?;
            for owner in [right, untold] {
                for row in &inventory.rows {
                    let of = (counts, inventory.table);
                    hold(&pool, &project, of, owner, row.clone()).await?;
                }
            }
            let before = said(&pool, counts, right).await?;

            correct_counts(&pool, counts, &[right, untold, emptied]).await?;
            assert_eq!(said(&pool, counts, right).await?, before, "{what}");
            let (says, _) = said(&pool, counts, untold).await?;
            assert_eq!(says, inventory.says, "{what}");
            let (says, _) = said(&pool, counts, emptied).await?;
            assert_eq!(says, nothing(counts), "{what}");
        }
        Ok(())
    }

    /// The agent sends a swarm's snapshot in requests that follow one another.
    #[tokio::test]
    async fn a_swarm_is_counted_as_its_newest_snapshot_lists_it() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = new_project(&pool).await?;
        let counts = &DOCKER_SWARM_CLUSTER_COUNTS;
        let owner = new_owner(&pool, &project, counts, json!({})).await?;
        let newest = Utc::now();
        for (kind, seconds_before) in [
            ("Task", 0),
            ("Task", 90),
            ("Task", 180),
            ("Service", 180),
            ("Service", 240),
            ("Service", 600),
        ] {
            let seen_at = newest - TimeDelta::seconds(seconds_before);
            let row = json!({"kind": kind, "lastSeenAt": seen_at});
            let of = (counts, "DockerSwarmResource");
            hold(&pool, &project, of, owner, row).await?;
        }
        refresh_counts(&pool, counts, &[owner]).await?;
        let (says, _) = said(&pool, counts, owner).await?;
        assert_eq!(
            [&says["taskCount"], &says["serviceCount"]],
            [&json!(2), &json!(2)]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_sum_that_its_column_cannot_hold_is_cut() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = new_project(&pool).await?;
        let counts = &VMWARE_VCENTER_COUNTS;
        let owner = new_owner(&pool, &project, counts, json!({})).await?;
        for _ in 0..2 {
            let row = json!({"kind": "Datastore", "maxDiskBytes": i64::MAX, "latestDiskBytes": 1});
            hold(&pool, &project, (counts, "VMwareResource"), owner, row).await?;
        }
        refresh_counts(&pool, counts, &[owner]).await?;
        let (says, _) = said(&pool, counts, owner).await?;
        assert_eq!(says["datastoreCapacityBytes"], json!(i64::MAX));
        assert_eq!(says["datastoreUsedBytes"], json!(2));
        assert_eq!(says["datastoreCount"], json!(2));
        Ok(())
    }

    /// Of two requests that write at once, the one that counts last has what both wrote.
    #[tokio::test]
    async fn a_count_that_waits_for_another_has_what_was_written_meanwhile() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = new_project(&pool).await?;
        let counts = &CEPH_CLUSTER_COUNTS;
        let of = (counts, "CephResource");
        let owner = new_owner(&pool, &project, counts, json!({})).await?;
        hold(&pool, &project, of, owner, json!({"kind": "Pool"})).await?;

        let mut other = pool.begin().await?;
        sqlx::query(r#"SELECT 1 FROM "CephCluster" WHERE "_id" = $1 FOR NO KEY UPDATE"#)
            .bind(owner)
            .execute(&mut *other)
            .await?;
        let waiting = pool.clone();
        let counting = tokio::spawn(async move {
            count_again(&waiting, &CEPH_CLUSTER_COUNTS, &owner.to_string()).await;
        });
        wait_for_a_blocked_statement(&pool).await?;
        hold(&pool, &project, of, owner, json!({"kind": "Pool"})).await?;
        other.commit().await?;
        counting.await?;

        let (says, _) = said(&pool, counts, owner).await?;
        assert_eq!(says["poolCount"], json!(2));
        Ok(())
    }

    async fn wait_for_a_blocked_statement(pool: &PgPool) -> TestResult {
        for _ in 0..500 {
            let is_one_blocked: bool = sqlx::query_scalar(
                r#"SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                     WHERE datname = current_database() AND wait_event_type = 'Lock')"#,
            )
            .fetch_one(pool)
            .await?;
            if is_one_blocked {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Err("no statement waits for the row".into())
    }

    #[tokio::test]
    async fn an_owner_without_a_row_or_an_id_counts_nothing() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let counts = &IOT_FLEET_COUNTS;
        count_again(&pool, counts, "not an id").await;
        refresh_counts(&pool, counts, &[Uuid::new_v4()]).await?;
        refresh_counts(&pool, counts, &[]).await?;
        correct_counts(&pool, counts, &[]).await?;
        let fleets: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "IoTFleet""#)
            .fetch_one(&pool)
            .await?;
        assert_eq!(fleets, 0);
        Ok(())
    }
}
