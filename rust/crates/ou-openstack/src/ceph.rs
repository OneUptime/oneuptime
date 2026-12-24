//! A CINDER POOL AND THE CEPH CLUSTER BEHIND IT (pure part of Node's
//! `Types/OpenStack/OpenStackLinks.ts`).
//!
//! The agent's exporter does not say that a pool is on Ceph. A probe reads it from the driver,
//! which names the cluster's fsid and the Ceph pool. So an fsid links on its own, and anything
//! less is a suggestion that somebody confirms once: that answer is kept on the pool's row.

use crate::links::only_match;
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use serde_json::Value;

/// The fact that holds what somebody answered (`OPENSTACK_STORAGE_POOL_CEPH_LINK_FACT`).
pub const CEPH_LINK_FACT: &str = "cephLink";
/// The fact that says how the cluster behind a pool is, on the rows a page is answered
/// (`OPENSTACK_CEPH_STATUS_FACT`).
pub const CEPH_STATUS_FACT: &str = "cephStatus";
/// How long a Ceph cluster's own word counts for. Its agent reports every 30 seconds, so one that
/// stopped says nothing of now (`OPENSTACK_CEPH_HEALTH_FRESH_MINUTES`).
const CEPH_HEALTH_FRESH_MINUTES: i64 = 15;

/// A Ceph cluster that a pool can be on (`OpenStackCephClusterCandidate`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CephCluster {
    /// Its own page.
    pub id: String,
    /// Its name.
    pub name: String,
    /// What Ceph knows it by.
    pub fsid: Option<String>,
    /// The names of its pools.
    pub pool_names: Vec<String>,
}

/// A Cinder pool, as its row has it (`OpenStackStoragePoolOfProject`).
#[derive(Debug, Clone, Copy, Default)]
pub struct StoragePool<'a> {
    /// `host@backend#pool`.
    pub name: Option<&'a str>,
    /// Its facts.
    pub facts: Option<&'a Value>,
}

/// What can be said of a pool and Ceph (`OpenStackStoragePoolCephLinkState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CephLinkState {
    /// Somebody chose the cluster.
    Confirmed,
    /// Cinder named the cluster's fsid, and that cluster is here.
    FromFsid,
    /// A name points at one cluster, and somebody has to say so before it counts.
    Suggested,
    /// Somebody said that this pool is not on Ceph.
    NotCeph,
    /// Nothing says, and there are clusters to choose from.
    Unknown,
    /// There is no cluster to choose.
    NoClusters,
}

/// The Ceph cluster that a pool is on, as far as that is known (`OpenStackStoragePoolCephLink`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CephLink {
    /// How that is known.
    pub state: CephLinkState,
    /// The cluster.
    pub cluster_id: Option<String>,
    /// Its name.
    pub cluster_name: Option<String>,
    /// The Ceph pool, when something says which one it is.
    pub ceph_pool_name: Option<String>,
}

impl CephLink {
    /// One that names no cluster.
    pub fn to_none(state: CephLinkState) -> Self {
        Self {
            state,
            cluster_id: None,
            cluster_name: None,
            ceph_pool_name: None,
        }
    }

    fn to(state: CephLinkState, cluster: &CephCluster, ceph_pool_name: Option<String>) -> Self {
        Self {
            state,
            cluster_id: Some(cluster.id.clone()),
            cluster_name: Some(cluster.name.clone()),
            ceph_pool_name,
        }
    }

    /// Whether it counts, and is not only a suggestion (`isOpenStackStoragePoolCephLinked`).
    pub fn is_linked(&self) -> bool {
        matches!(
            self.state,
            CephLinkState::Confirmed | CephLinkState::FromFsid
        )
    }
}

impl<'a> StoragePool<'a> {
    fn fact(&self, name: &str) -> Option<&'a str> {
        self.facts?.get(name)?.as_str()
    }

    /// What its Ceph pool may be called, by what it is called itself
    /// (`getOpenStackPoolNameCandidates`).
    fn ceph_pool_names(&self) -> Vec<&'a str> {
        let after_backend = self.name.and_then(|name| name.split_once('#'));
        let mut names = Vec::new();
        for name in [
            self.fact("cephPool"),
            after_backend.map(|(_, pool)| pool),
            self.fact("backend"),
        ] {
            let name = name.unwrap_or_default().trim();
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }
}

/// What can be said of a pool and Ceph (`getOpenStackStoragePoolCephLink`). Somebody's answer
/// wins, then what the driver says. A name is only ever a suggestion, and only where it points one
/// way from both ends: most clusters have a pool called `volumes`, and so do most clouds.
pub fn ceph_link(
    pool: StoragePool<'_>,
    clusters: &[CephCluster],
    other_pools: &[StoragePool<'_>],
) -> CephLink {
    let answered = pool.facts.and_then(|facts| facts.get(CEPH_LINK_FACT));
    if answered.and_then(|answer| answer.get("isNotCeph")) == Some(&Value::Bool(true)) {
        return CephLink::to_none(CephLinkState::NotCeph);
    }
    let ceph_pool = pool.fact("cephPool").filter(|name| !name.is_empty());
    let chosen = answered.and_then(|answer| answer.get("cephClusterId")?.as_str());
    // A cluster that was deleted since is no answer: the pool asks again.
    let chosen = clusters
        .iter()
        .find(|cluster| Some(cluster.id.as_str()) == chosen);
    if let Some(cluster) = chosen {
        let named = || {
            only_match(
                pool.ceph_pool_names()
                    .into_iter()
                    .filter(|name| cluster.pool_names.iter().any(|one| one == name))
                    .collect(),
            )
        };
        let ceph_pool_name = ceph_pool.or_else(named).map(str::to_string);
        return CephLink::to(CephLinkState::Confirmed, cluster, ceph_pool_name);
    }

    let as_fsid = |text: Option<&str>| text.unwrap_or_default().trim().to_lowercase();
    let fsid = as_fsid(pool.fact("cephFsid"));
    let of_fsid = clusters
        .iter()
        .filter(|cluster| !fsid.is_empty() && as_fsid(cluster.fsid.as_deref()) == fsid)
        .collect();
    if let Some(cluster) = only_match(of_fsid) {
        let ceph_pool_name = ceph_pool.map(str::to_string);
        return CephLink::to(CephLinkState::FromFsid, cluster, ceph_pool_name);
    }
    if clusters.is_empty() {
        return CephLink::to_none(CephLinkState::NoClusters);
    }

    let names = pool.ceph_pool_names();
    let named: Vec<(&CephCluster, &str)> = clusters
        .iter()
        .filter_map(|cluster| {
            let has = |name: &&&str| cluster.pool_names.iter().any(|one| one == **name);
            Some((cluster, *names.iter().find(has)?))
        })
        .collect();
    match only_match(named) {
        Some((cluster, name))
            if !other_pools
                .iter()
                .any(|other| other.ceph_pool_names().contains(&name)) =>
        {
            CephLink::to(CephLinkState::Suggested, cluster, Some(name.to_string()))
        }
        _ => CephLink::to_none(CephLinkState::Unknown),
    }
}

/// Ceph's own word of a cluster's health (0 is HEALTH_OK, 1 HEALTH_WARN, 2 HEALTH_ERR), as long as
/// it was heard from lately (`getOpenStackCephHealthNow`).
pub fn ceph_health_now(
    health_status: Option<i32>,
    last_seen_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<i32> {
    let is_of_now = now - last_seen_at? <= Duration::minutes(CEPH_HEALTH_FRESH_MINUTES);
    health_status.filter(|_| is_of_now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const FSID: &str = "0b7e4f2a-3c1d-4e5f-8a9b-1c2d3e4f5a6b";

    fn cluster(id: &str, fsid: Option<&str>, pool_names: &[&str]) -> CephCluster {
        CephCluster {
            id: id.to_string(),
            name: format!("ceph-{id}"),
            fsid: fsid.map(str::to_string),
            pool_names: pool_names.iter().map(|name| (*name).to_string()).collect(),
        }
    }

    /// The state, the cluster and the Ceph pool of a pool of this name with these facts.
    fn link_of(name: &str, facts: Value, clusters: &[CephCluster], others: &[&str]) -> Value {
        let others: Vec<StoragePool<'_>> = others
            .iter()
            .map(|name| StoragePool {
                name: Some(name),
                facts: None,
            })
            .collect();
        let pool = StoragePool {
            name: Some(name),
            facts: Some(&facts),
        };
        let link = ceph_link(pool, clusters, &others);
        json!([link.state, link.cluster_id, link.ceph_pool_name])
    }

    #[test]
    fn a_pool_s_ceph_cluster_is_what_was_answered_then_what_its_driver_says_then_a_name() {
        let clusters = [
            cluster("a", Some(FSID), &["volumes", "images"]),
            cluster("b", None, &["ssd", "images"]),
        ];
        let none = json!({});
        let cases = [
            // Nothing says, or two clusters could be meant.
            ("host@lvm#lvm", none.clone(), json!(["unknown", null, null])),
            (
                "host@rbd#images",
                none.clone(),
                json!(["unknown", null, null]),
            ),
            // A name points at one of them.
            (
                "host@rbd#ssd",
                none.clone(),
                json!(["suggested", "b", "ssd"]),
            ),
            (
                "host@x",
                json!({ "backend": " volumes " }),
                json!(["suggested", "a", "volumes"]),
            ),
            // Its driver says which, however it writes it.
            (
                "host@rbd#ssd",
                json!({ "cephFsid": format!(" {} ", FSID.to_uppercase()), "cephPool": "volumes" }),
                json!(["from-fsid", "a", "volumes"]),
            ),
            (
                "host@rbd#ssd",
                json!({ "cephFsid": "11111111-2222-4333-8444-555555555555" }),
                json!(["suggested", "b", "ssd"]),
            ),
            // Somebody's answer wins, and one that is gone asks again.
            (
                "host@rbd#ssd",
                json!({ "cephFsid": FSID, "cephLink": { "cephClusterId": "b", "isNotCeph": false } }),
                json!(["confirmed", "b", "ssd"]),
            ),
            (
                "host@rbd#other",
                json!({ "cephPool": "fast", "cephLink": { "cephClusterId": "b" } }),
                json!(["confirmed", "b", "fast"]),
            ),
            (
                "host@rbd#other",
                json!({ "cephLink": { "cephClusterId": "b" } }),
                json!(["confirmed", "b", null]),
            ),
            (
                "host@rbd#ssd",
                json!({ "cephLink": { "cephClusterId": "gone" } }),
                json!(["suggested", "b", "ssd"]),
            ),
            (
                "host@rbd#ssd",
                json!({ "cephFsid": FSID, "cephLink": { "isNotCeph": true } }),
                json!(["not-ceph", null, null]),
            ),
        ];
        for (name, facts, expected) in cases {
            assert_eq!(
                link_of(name, facts.clone(), &clusters, &[]),
                expected,
                "{name} {facts}"
            );
        }

        // Another pool of the project could be the one that is meant.
        assert_eq!(
            link_of("host@rbd#ssd", none.clone(), &clusters, &["other@rbd#ssd"]),
            json!(["unknown", null, null])
        );
        // Two clusters of one fsid: a copy, and which cannot be told.
        let copies = [cluster("a", Some(FSID), &[]), cluster("b", Some(FSID), &[])];
        assert_eq!(
            link_of("host@rbd#x", json!({ "cephFsid": FSID }), &copies, &[]),
            json!(["unknown", null, null])
        );
        assert_eq!(
            link_of("host@rbd#ssd", none, &[], &[]),
            json!(["no-clusters", null, null])
        );
        assert_eq!(
            ceph_link(StoragePool::default(), &clusters, &[]),
            CephLink::to_none(CephLinkState::Unknown)
        );
    }

    #[test]
    fn a_ceph_cluster_s_health_counts_as_long_as_it_is_heard_from() {
        let now = DateTime::from_timestamp(1_796_126_400, 0).unwrap_or_default();
        let ago = |minutes| Some(now - Duration::minutes(minutes));
        assert_eq!(ceph_health_now(Some(2), ago(15), now), Some(2));
        assert_eq!(ceph_health_now(Some(2), ago(16), now), None);
        assert_eq!(ceph_health_now(Some(2), None, now), None);
        assert_eq!(ceph_health_now(None, ago(0), now), None);
    }

    #[test]
    fn only_an_answer_or_an_fsid_counts() {
        let link = |state| CephLink::to_none(state).is_linked();
        assert!(link(CephLinkState::Confirmed) && link(CephLinkState::FromFsid));
        assert!(!link(CephLinkState::Suggested) && !link(CephLinkState::Unknown));
        assert!(!link(CephLinkState::NotCeph) && !link(CephLinkState::NoClusters));
    }
}
