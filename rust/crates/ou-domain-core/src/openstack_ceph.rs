//! WHICH CEPH CLUSTER A CINDER POOL IS ON, as its page asks it and as somebody answers it, and
//! that cluster's trouble on the pools of "Needs attention" (Node's `OpenStackAcrossProducts`).
//! The rules are in [`ou_openstack::ceph`].

use crate::openstack_across_products::read_active_cloud_ids;
use crate::openstack_inventory::{Cloud, PartRow};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_openstack::ceph::{
    ceph_health_now, ceph_link, CephCluster, CephLink, CephLinkState, StoragePool, CEPH_LINK_FACT,
    CEPH_STATUS_FACT,
};
use ou_telemetry::inventory::openstack::kind;
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

/// The most Ceph clusters of a project that can be chosen from.
const CEPH_CLUSTERS_READ: i64 = 100;
/// The most pools of those clusters that a name is looked for in.
const CEPH_POOLS_READ: i64 = 2_000;
/// The most Cinder pools that could be meant by a name (`STORAGE_POOLS_READ`).
const STORAGE_POOLS_READ: i64 = 1_000;

/// A Ceph cluster of the project, and how it says it is.
struct ClusterNow {
    id: Uuid,
    cluster: CephCluster,
    health: Option<i32>,
    capacity_used_percent: Option<f64>,
}

/// The project's Ceph clusters, without the names of their pools.
async fn read_ceph_clusters(
    pool: &PgPool,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Vec<ClusterNow>, sqlx::Error> {
    type Row = (
        Uuid,
        Option<String>,
        Option<String>,
        Option<i32>,
        Option<f64>,
        Option<DateTime<Utc>>,
    );
    let rows: Vec<Row> = sqlx::query_as(
        r#"SELECT "_id", "name", "fsid", "healthStatus",
                  "capacityUsedPercent"::double precision, "lastSeenAt"
           FROM "CephCluster"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "name", "_id"
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(CEPH_CLUSTERS_READ)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, name, fsid, health_status, capacity_used_percent, last_seen_at)| ClusterNow {
                id,
                cluster: CephCluster {
                    id: id.to_string(),
                    name: name.unwrap_or_default(),
                    fsid,
                    pool_names: Vec::new(),
                },
                health: ceph_health_now(health_status, last_seen_at, now),
                capacity_used_percent,
            },
        )
        .collect())
}

/// Fills in the names of the clusters' own pools, which is what a Cinder pool's name can mean.
async fn read_ceph_pool_names(
    pool: &PgPool,
    project_id: Uuid,
    clusters: &mut [ClusterNow],
) -> Result<(), sqlx::Error> {
    let ids: Vec<Uuid> = clusters.iter().map(|cluster| cluster.id).collect();
    let pools: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "cephClusterId", "name" FROM "CephResource"
           WHERE "projectId" = $1 AND "cephClusterId" = ANY($2) AND "kind" = 'Pool'
             AND "name" <> '' AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&ids)
    .bind(CEPH_POOLS_READ)
    .fetch_all(pool)
    .await?;
    for (cluster_id, name) in pools {
        if let Some(of) = clusters.iter_mut().find(|one| one.id == cluster_id) {
            of.cluster.pool_names.push(name);
        }
    }
    Ok(())
}

/// A Cinder pool's name and facts.
type PoolRow = (Option<String>, Option<Value>);

fn as_pool((name, facts): &PoolRow) -> StoragePool<'_> {
    StoragePool {
        name: name.as_deref(),
        facts: facts.as_ref(),
    }
}

/// Every Cinder pool of the project but this one, in any of its clouds
/// (`readOtherStoragePools`).
async fn read_other_storage_pools(
    pool: &PgPool,
    project_id: Uuid,
    this_one: Uuid,
) -> Result<Vec<PoolRow>, sqlx::Error> {
    let cloud_ids = read_active_cloud_ids(pool, project_id).await?;
    sqlx::query_as(
        r#"SELECT "name", "facts" FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = ANY($2) AND "kind" = $3
             AND "deletedAt" IS NULL AND "_id" <> $4
           LIMIT $5"#,
    )
    .bind(project_id)
    .bind(&cloud_ids)
    .bind(kind::STORAGE_POOL)
    .bind(this_one)
    .bind(STORAGE_POOLS_READ)
    .fetch_all(pool)
    .await
}

/// A Ceph cluster that can be chosen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ClusterToChoose {
    pub(crate) id: Uuid,
    name: String,
}

/// What a Cinder pool's page is told of Ceph.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PoolOnCeph {
    link: CephLink,
    pub(crate) clusters: Vec<ClusterToChoose>,
    health: Option<i32>,
    capacity_used_percent: Option<f64>,
}

impl PoolOnCeph {
    /// What of it somebody may know who can read these clusters. What a Ceph cluster is called
    /// and how it is are Ceph's to show, or not to.
    pub(crate) fn seen_by(mut self, visible: &HashSet<Uuid>) -> Self {
        self.clusters
            .retain(|cluster| visible.contains(&cluster.id));
        let is_visible = |id: &str| {
            self.clusters
                .iter()
                .any(|cluster| cluster.id.to_string() == id)
        };
        let is_hidden = match self.link.cluster_id.as_deref() {
            Some(id) => !is_visible(id),
            // There is nothing to choose for who sees none.
            None => self.link.state == CephLinkState::Unknown && self.clusters.is_empty(),
        };
        if is_hidden {
            self.link = CephLink::to_none(if self.clusters.is_empty() {
                CephLinkState::NoClusters
            } else {
                CephLinkState::Unknown
            });
            self.health = None;
            self.capacity_used_percent = None;
        }
        self
    }
}

/// `OpenStackAcrossProducts.getStoragePoolCephLink`. None where the cloud has no such pool.
pub(crate) async fn storage_pool_on_ceph(
    cloud: Cloud<'_>,
    external_id: &str,
    now: DateTime<Utc>,
) -> Result<Option<PoolOnCeph>, sqlx::Error> {
    let row: Option<(Uuid, Option<String>, Option<Value>)> = sqlx::query_as(
        r#"SELECT "_id", "name", "facts" FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "kind" = $3
             AND "externalId" = $4 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(kind::STORAGE_POOL)
    .bind(external_id)
    .fetch_optional(cloud.pool)
    .await?;
    let Some((id, name, facts)) = row else {
        return Ok(None);
    };
    let mut clusters = read_ceph_clusters(cloud.pool, cloud.project_id, now).await?;
    // Without a cluster to name, no name says anything.
    let others = if clusters.is_empty() {
        Vec::new()
    } else {
        read_ceph_pool_names(cloud.pool, cloud.project_id, &mut clusters).await?;
        read_other_storage_pools(cloud.pool, cloud.project_id, id).await?
    };
    let candidates: Vec<CephCluster> = clusters.iter().map(|one| one.cluster.clone()).collect();
    let other_pools: Vec<StoragePool<'_>> = others.iter().map(as_pool).collect();
    let link = ceph_link(as_pool(&(name, facts)), &candidates, &other_pools);
    let linked = clusters
        .iter()
        .find(|one| Some(&one.cluster.id) == link.cluster_id.as_ref());
    Ok(Some(PoolOnCeph {
        health: linked.and_then(|one| one.health),
        capacity_used_percent: linked.and_then(|one| one.capacity_used_percent),
        clusters: clusters
            .iter()
            .map(|one| ClusterToChoose {
                id: one.id,
                name: one.cluster.name.clone(),
            })
            .collect(),
        link,
    }))
}

/// What somebody says of a pool and Ceph.
#[derive(Debug, Clone, Copy)]
pub(crate) enum CephAnswer {
    /// It is on this cluster.
    On(Uuid),
    /// It is not on Ceph.
    NotOnCeph,
    /// Nothing any more: the pool asks again, and what its driver says counts again.
    Forget,
}

/// Keeps what somebody answered on the pool's row, where a collection leaves it: the facts it
/// brings are merged in one by one. False where the cloud has no such pool, or the project no such
/// cluster (`confirmStoragePoolCephLink`, `forgetStoragePoolCephLink`).
pub(crate) async fn keep_ceph_answer(
    cloud: Cloud<'_>,
    external_id: &str,
    answer: CephAnswer,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let cluster_id = match answer {
        CephAnswer::On(cluster_id) => Some(cluster_id),
        CephAnswer::NotOnCeph | CephAnswer::Forget => None,
    };
    let kept = match answer {
        CephAnswer::Forget => None,
        CephAnswer::On(_) | CephAnswer::NotOnCeph => Some(json!({
            CEPH_LINK_FACT: {
                "cephClusterId": cluster_id,
                "isNotCeph": cluster_id.is_none(),
                "confirmedAt": now.to_rfc3339_opts(SecondsFormat::Millis, true),
            }
        })),
    };
    let changed = sqlx::query(
        r#"UPDATE "OpenStackResource"
           SET "facts" = (COALESCE("facts", '{}'::jsonb) - $5::text) || COALESCE($6::jsonb, '{}'::jsonb)
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "kind" = $3
             AND "externalId" = $4 AND "deletedAt" IS NULL
             AND ($7::uuid IS NULL OR EXISTS (
                 SELECT 1 FROM "CephCluster"
                 WHERE "_id" = $7 AND "projectId" = $1 AND "deletedAt" IS NULL))"#,
    )
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(kind::STORAGE_POOL)
    .bind(external_id)
    .bind(CEPH_LINK_FACT)
    .bind(kept)
    .bind(cluster_id)
    .execute(cloud.pool)
    .await?;
    Ok(changed.rows_affected() > 0)
}

/// Whether something but a name says which Ceph cluster a part is on.
fn says_its_ceph_cluster(row: &PartRow) -> bool {
    row.kind == kind::STORAGE_POOL
        && row.facts.as_ref().is_some_and(|facts| {
            facts.get(CEPH_LINK_FACT).is_some() || facts.get("cephFsid").is_some()
        })
}

/// How the Ceph clusters are that these pools are on, by the pools' places among the rows: that
/// is the cluster's to know, and it changes without the pool being read again
/// (`addCephStatusToPools`). A pool that is on none, or may be, has none.
pub(crate) async fn ceph_status_of_pools(
    cloud: Cloud<'_>,
    rows: &[PartRow],
    now: DateTime<Utc>,
) -> Result<Vec<(usize, Uuid, Value)>, sqlx::Error> {
    if !rows.iter().any(says_its_ceph_cluster) {
        return Ok(Vec::new());
    }
    let clusters = read_ceph_clusters(cloud.pool, cloud.project_id, now).await?;
    let candidates: Vec<CephCluster> = clusters.iter().map(|one| one.cluster.clone()).collect();
    let on = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| says_its_ceph_cluster(row));
    Ok(on
        .filter_map(|(place, row)| {
            let pool = StoragePool {
                name: row.name.as_deref(),
                facts: row.facts.as_ref(),
            };
            let link = ceph_link(pool, &candidates, &[]);
            let cluster = clusters.iter().find(|one| {
                link.is_linked() && Some(&one.cluster.id) == link.cluster_id.as_ref()
            })?;
            let status = json!({
                "clusterId": cluster.id,
                "clusterName": cluster.cluster.name,
                "healthStatus": cluster.health,
            });
            Some((place, cluster.id, status))
        })
        .collect())
}

/// Puts how its Ceph cluster is on a pool's row.
pub(crate) fn put_ceph_status(row: &mut PartRow, status: Value) {
    if let Some(Value::Object(facts)) = row.facts.as_mut() {
        facts.insert(CEPH_STATUS_FACT.to_string(), status);
    }
}
