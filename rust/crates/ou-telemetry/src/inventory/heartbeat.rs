//! Node's `ResourceHeartbeat` for what the inventory writers say of a parent row
//! (a Proxmox cluster's version, a Ceph cluster's health): the row seen alive, and what
//! changed of it written at most once a window across every process.
//!
//! Three keys of the server's cache ([`crate::server_cache`]) gate a write, shared with
//! Node's servers in Valkey: `<namespace>-<id>` (the row's liveness, held a minute),
//! `<namespace>-fingerprint-<id>` (what the metadata last written was) and
//! `<namespace>-write-window-<id>` (one metadata write a window). The liveness gate fails
//! open; the metadata gates fail closed, so while Valkey is away only the liveness is
//! written. A write this process made, or saw another make, is not tried again here for a
//! minute.

use crate::server_cache::server_cache;
use crate::ttl_cache::TtlCache;
use chrono::{DateTime, SubsecRound, Utc};
use parking_lot::Mutex;
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use super::js::{js_number_to_json, js_number_to_string};
use super::snapshot_throttle::with_jitter;
use sha1::{Digest, Sha1};

const MEMO_MAX_ENTRIES: usize = 10_000;

static MEMO: LazyLock<Mutex<TtlCache<bool>>> =
    LazyLock::new(|| Mutex::new(TtlCache::new(MEMO_MAX_ENTRIES)));
static IN_FLIGHT: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// `GlobalCache.setStringIfNotExists` as a fence: whether this process claimed `key` for
/// `ttl`; `None` when the server's cache does not answer, which most callers take for a claim.
pub(crate) async fn claim_once(key: &str, ttl: Duration) -> Option<bool> {
    server_cache()
        .set_if_absent(key, "1".to_string(), ttl)
        .await
        .ok()
}

/// Lets go of claims, so the next batch makes them again. Best effort.
pub(crate) async fn release_claims(keys: &[&str]) {
    let cache = server_cache();
    for key in keys {
        // The retry is what matters.
        let _ = cache.delete(key).await;
    }
}

/// A parent table written by heartbeats.
#[derive(Debug, Clone, Copy)]
pub struct HeartbeatTarget {
    /// The table.
    pub table: &'static str,
    /// Its gates' namespace (`LAST_SEEN_CACHE_NAMESPACE`).
    pub cache_namespace: &'static str,
    /// How long a write holds its gates (`LAST_SEEN_THROTTLE_SECONDS`).
    pub throttle_seconds: u64,
    /// Whether each set of columns a write says has gates of its own: an array's endpoints
    /// are scraped one by one, and each says other columns.
    pub gated_by_columns: bool,
    /// What the row is, for what is logged.
    pub describe: &'static str,
}

/// `KubernetesClusterService.updateLastSeen`'s row.
pub const KUBERNETES_CLUSTER: HeartbeatTarget = HeartbeatTarget {
    table: "KubernetesCluster",
    cache_namespace: "k8s-cluster-last-seen",
    throttle_seconds: 60,
    gated_by_columns: false,
    describe: "kubernetes cluster",
};

/// `DockerSwarmClusterService.updateLastSeen`'s row.
pub const DOCKER_SWARM_CLUSTER: HeartbeatTarget = HeartbeatTarget {
    table: "DockerSwarmCluster",
    cache_namespace: "docker-swarm-cluster-last-seen",
    throttle_seconds: 60,
    gated_by_columns: false,
    describe: "docker swarm cluster",
};

/// `ProxmoxClusterService.updateLastSeen`'s row.
pub const PROXMOX_CLUSTER: HeartbeatTarget = HeartbeatTarget {
    table: "ProxmoxCluster",
    cache_namespace: "proxmox-cluster-last-seen",
    throttle_seconds: 60,
    gated_by_columns: false,
    describe: "proxmox cluster",
};

/// `CephClusterService.updateLastSeen`'s row.
pub const CEPH_CLUSTER: HeartbeatTarget = HeartbeatTarget {
    table: "CephCluster",
    cache_namespace: "ceph-cluster-last-seen",
    throttle_seconds: 60,
    gated_by_columns: false,
    describe: "ceph cluster",
};

/// `VMwareVCenterService.updateLastSeen`'s row.
pub const VMWARE_VCENTER: HeartbeatTarget = HeartbeatTarget {
    table: "VMwareVCenter",
    cache_namespace: "vmware-vcenter-last-seen",
    throttle_seconds: 60,
    gated_by_columns: false,
    describe: "vmware vcenter",
};

/// `XcpNgPoolService.updateLastSeen`'s row.
pub const XCP_NG_POOL: HeartbeatTarget = HeartbeatTarget {
    table: "XcpNgPool",
    cache_namespace: "xcp-ng-pool-last-seen",
    throttle_seconds: 60,
    gated_by_columns: false,
    describe: "xcp-ng pool",
};

/// `OpenStackCloudService.updateLastSeen`'s row.
pub const OPENSTACK_CLOUD: HeartbeatTarget = HeartbeatTarget {
    table: "OpenStackCloud",
    cache_namespace: "openstack-cloud-last-seen",
    throttle_seconds: 60,
    gated_by_columns: false,
    describe: "openstack cloud",
};

/// `StorageArrayService.updateLastSeen`'s row.
pub const STORAGE_ARRAY: HeartbeatTarget = HeartbeatTarget {
    table: "StorageArray",
    cache_namespace: "storage-array-last-seen",
    throttle_seconds: 60,
    gated_by_columns: true,
    describe: "storage array",
};

/// `HostService.updateLastSeen`'s row: a host's collector heard, with what its batch says
/// of the host and its readings. Collectors commonly split system metrics and systemd/service
/// metrics into separate batched requests, so each column set gets its own gate (`#21766`).
pub const HOST: HeartbeatTarget = HeartbeatTarget {
    table: "Host",
    cache_namespace: "host-last-seen",
    throttle_seconds: 60,
    gated_by_columns: true,
    describe: "host",
};

/// `CloudResourceService.recordMonitoredResourceSighting`'s row.
pub const CLOUD_MONITORED_RESOURCE: HeartbeatTarget = HeartbeatTarget {
    table: "CloudResource",
    cache_namespace: "cloud-monitored-resource-sighting",
    throttle_seconds: 60,
    gated_by_columns: false,
    describe: "cloud resource",
};

impl HeartbeatTarget {
    /// The namespace of the gates a write of `columns` is held by.
    pub fn namespace_for_columns(&self, columns: &[&str]) -> String {
        if !self.gated_by_columns || columns.is_empty() {
            return self.cache_namespace.to_string();
        }
        let digest = hex::encode(Sha1::digest(columns.join(",").as_bytes()));
        format!("{}-{}", self.cache_namespace, &digest[..12])
    }

    /// The namespace of the gates a write of `metadata` is held by.
    fn namespace(&self, metadata: &[(&'static str, MetadataValue)]) -> String {
        if !self.gated_by_columns || metadata.is_empty() {
            return self.cache_namespace.to_string();
        }
        let columns: Vec<&str> = metadata.iter().map(|(column, _)| *column).collect();
        self.namespace_for_columns(&columns)
    }
}

/// A metadata column's value.
#[derive(Debug, Clone, PartialEq)]
pub enum MetadataValue {
    /// Text.
    Text(String),
    /// A whole number.
    Integer(i32),
    /// A whole number of a `bigint` column: bytes.
    Bigint(i64),
    /// A number with a fraction (a `numeric` column).
    Number(f64),
    /// True or false.
    Flag(bool),
    /// What a `jsonb` column holds.
    Json(serde_json::Value),
    /// A time, to the millisecond (a `timestamp with time zone` column).
    Timestamp(DateTime<Utc>),
}

impl MetadataValue {
    /// The value as `JSON.stringify` wrote it.
    fn json(&self) -> String {
        match self {
            Self::Text(text) => serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string()),
            Self::Integer(number) => number.to_string(),
            Self::Bigint(number) => number.to_string(),
            Self::Number(number) => js_number_to_json(*number),
            Self::Flag(flag) => flag.to_string(),
            Self::Json(value) => value.to_string(),
            Self::Timestamp(at) => format!(
                "\"{}\"",
                at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            ),
        }
    }
}

/// A count of rows as its integer column holds it.
pub fn count_value(count: usize) -> MetadataValue {
    MetadataValue::Integer(i32::try_from(count).unwrap_or(i32::MAX))
}

/// What an inventory says of its parent, in the order Node's `updateLastSeen` fingerprints
/// it: every column it can say, `None` for one this batch does not.
pub type Extras = Vec<(&'static str, Option<MetadataValue>)>;

/// `updateLastSeen`'s `extrasFingerprint`: the SHA-1 of its extras as `JSON.stringify`
/// wrote them, `null` for one that is not said.
pub fn extras_fingerprint(extras: &Extras) -> String {
    let fields: Vec<String> = extras
        .iter()
        .map(|(column, value)| {
            format!(
                r#""{column}":{}"#,
                value
                    .as_ref()
                    .map_or_else(|| "null".to_string(), MetadataValue::json)
            )
        })
        .collect();
    hex::encode(Sha1::digest(format!("{{{}}}", fields.join(",")).as_bytes()))
}

/// `updateLastSeen(id, extras)` after a snapshot: the row seen alive now, with the extras
/// this batch says when they changed. An empty text says nothing. `false` as for
/// [`write_heartbeat`].
pub async fn write_extras(
    pool: &PgPool,
    target: &HeartbeatTarget,
    id: &str,
    extras: &Extras,
) -> bool {
    let metadata: Vec<(&'static str, MetadataValue)> = extras
        .iter()
        .filter_map(|(column, value)| match value {
            None => None,
            Some(MetadataValue::Text(text)) if text.is_empty() => None,
            Some(value) => Some((*column, value.clone())),
        })
        .collect();
    write_heartbeat(pool, target, id, &metadata, &extras_fingerprint(extras)).await
}

/// The row `id` seen alive now, by a request that says nothing else of it. `false` as for
/// [`write_heartbeat`].
pub async fn write_liveness(pool: &PgPool, target: &HeartbeatTarget, id: &str) -> bool {
    write_heartbeat(pool, target, id, &[], "").await
}

/// `ResourceHeartbeat.write`: the row `id` seen alive now, with `metadata` when it
/// changed (by `fingerprint`) and the window allows. Never fails: a failure is logged. `false`
/// when there was no such row to write, or another writer held it.
pub async fn write_heartbeat(
    pool: &PgPool,
    target: &HeartbeatTarget,
    id: &str,
    metadata: &[(&'static str, MetadataValue)],
    fingerprint: &str,
) -> bool {
    let namespace = target.namespace(metadata);
    let memo_key = format!("{namespace}:{id}:{fingerprint}");
    if MEMO.lock().get(&memo_key, Instant::now()).is_some() {
        return true;
    }
    // `SingleFlight`: one write at a time per row and metadata in this process.
    if !IN_FLIGHT.lock().insert(memo_key.clone()) {
        return true;
    }
    let had_a_row = write_once(
        pool,
        target,
        &namespace,
        id,
        Liveness::Collector,
        metadata,
        fingerprint,
        &memo_key,
    )
    .await;
    IN_FLIGHT.lock().remove(&memo_key);
    had_a_row
}

/// `ResourceHeartbeat.write` of a row whose liveness is columns of its own rather than a
/// collector's status (a queue's `lastSeenAt`, and `brokerMetricsLastSeenAt` when its broker
/// reported it): the liveness once a window, `metadata` when it changed (by `fingerprint`) and
/// the window allows. Never fails: a failure is logged.
pub async fn write_sighting(
    pool: &PgPool,
    target: &HeartbeatTarget,
    id: &str,
    liveness: &[(&'static str, DateTime<Utc>)],
    metadata: &[(&'static str, MetadataValue)],
    fingerprint: &str,
) {
    let namespace = target.namespace(metadata);
    let memo_key = format!("{namespace}:{id}:{fingerprint}");
    if MEMO.lock().get(&memo_key, Instant::now()).is_some() {
        return;
    }
    if !IN_FLIGHT.lock().insert(memo_key.clone()) {
        return;
    }
    write_once(
        pool,
        target,
        &namespace,
        id,
        Liveness::Columns(liveness),
        metadata,
        fingerprint,
        &memo_key,
    )
    .await;
    IN_FLIGHT.lock().remove(&memo_key);
}

/// What a heartbeat says of a row's liveness.
#[derive(Debug, Clone, Copy)]
enum Liveness<'a> {
    /// `lastSeenAt` now and the collector connected (the inventories' parents).
    Collector,
    /// These columns, at these times.
    Columns(&'a [(&'static str, DateTime<Utc>)]),
}

fn remember(memo_key: &str, target: &HeartbeatTarget) {
    let ttl = Duration::from_secs(target.throttle_seconds.min(60));
    MEMO.lock().set(memo_key, true, ttl, Instant::now());
}

/// `false` when there was no such row to write, or another writer held it.
#[allow(clippy::too_many_arguments)]
async fn write_once(
    pool: &PgPool,
    target: &HeartbeatTarget,
    namespace: &str,
    id: &str,
    liveness: Liveness<'_>,
    metadata: &[(&'static str, MetadataValue)],
    fingerprint: &str,
    memo_key: &str,
) -> bool {
    let liveness_key = format!("{namespace}-{id}");
    let fingerprint_key = format!("{namespace}-fingerprint-{id}");
    let window_key = format!("{namespace}-write-window-{id}");
    let window = || Duration::from_secs(with_jitter(target.throttle_seconds));

    let live = claim_once(&liveness_key, window()).await;
    let write_liveness = live.unwrap_or(true);
    let described = if metadata.is_empty() {
        Some(false)
    } else {
        claim_metadata(&fingerprint_key, fingerprint, &window_key, window).await
    };
    let write_metadata = described.unwrap_or(false);
    // What the cache did not answer is asked again with the next batch.
    let gates_answered = live.is_some() && described.is_some();

    if !write_liveness && !write_metadata {
        if gates_answered {
            remember(memo_key, target);
        }
        return true;
    }

    let written = update_row(
        pool,
        target,
        id,
        liveness,
        if write_metadata { metadata } else { &[] },
    )
    .await;
    match written {
        Ok(true) => {
            if gates_answered {
                remember(memo_key, target);
            }
        }
        Ok(false) => {
            // The row is gone, or another writer holds it, which need not say that it was seen
            // (the count of what it holds): the gates are let go, and the next batch says it.
            if write_liveness {
                release_claims(&[&liveness_key]).await;
            }
            if write_metadata {
                release_claims(&[&fingerprint_key, &window_key]).await;
            }
            return false;
        }
        Err(err) => {
            tracing::warn!(
                "ResourceHeartbeat: metadata write failed for {} {id}, falling back to a liveness-only update: {err}",
                target.describe
            );
            if write_metadata {
                release_claims(&[&fingerprint_key, &window_key]).await;
            } else {
                release_claims(&[&liveness_key]).await;
            }
            if let Err(err) = update_row(pool, target, id, liveness, &[]).await {
                tracing::warn!(
                    "ResourceHeartbeat: liveness write failed for {} {id}: {err}",
                    target.describe
                );
            }
        }
    }
    true
}

/// Whether what a batch says of a row is written now: it changed (by `fingerprint`), and nothing
/// was written in this window. `None` when the server's cache does not answer.
async fn claim_metadata(
    fingerprint_key: &str,
    fingerprint: &str,
    window_key: &str,
    window: impl Fn() -> Duration,
) -> Option<bool> {
    let changed = server_cache()
        .set_if_changed(fingerprint_key, fingerprint.to_string(), window())
        .await
        .ok()?;
    if !changed {
        return Some(false);
    }
    claim_once(window_key, window()).await
}

/// `updateColumnsByIdIfUnlockedWithoutHooks`: the row's liveness and `metadata`,
/// unless another writer holds the row. Whether it was written.
async fn update_row(
    pool: &PgPool,
    target: &HeartbeatTarget,
    id: &str,
    liveness: Liveness<'_>,
    metadata: &[(&'static str, MetadataValue)],
) -> Result<bool, sqlx::Error> {
    let table = target.table;
    let mut query =
        QueryBuilder::<Postgres>::new(format!(r#"WITH "updated" AS (UPDATE "{table}" SET "#));
    match liveness {
        Liveness::Collector => {
            query
                .push(r#""lastSeenAt" = "#)
                .push_bind(Utc::now().trunc_subsecs(3))
                .push(r#", "otelCollectorStatus" = 'connected', "#);
        }
        Liveness::Columns(columns) => {
            for (column, at) in columns {
                query
                    .push(format!(r#""{column}" = "#))
                    .push_bind(at.trunc_subsecs(3))
                    .push(", ");
            }
        }
    }
    query.push(r#""updatedAt" = CURRENT_TIMESTAMP"#);
    for (column, value) in metadata {
        query.push(format!(r#", "{column}" = "#));
        match value {
            MetadataValue::Text(text) => query.push_bind(text.clone()),
            MetadataValue::Integer(number) => query.push_bind(*number),
            MetadataValue::Bigint(number) => query.push_bind(*number),
            MetadataValue::Number(number) => query
                .push_bind(js_number_to_string(*number))
                .push("::numeric"),
            MetadataValue::Flag(flag) => query.push_bind(*flag),
            MetadataValue::Json(value) => query.push_bind(value.clone()),
            MetadataValue::Timestamp(at) => query.push_bind(at.trunc_subsecs(3)),
        };
    }
    query
        .push(format!(
            r#" WHERE "_id" IN (SELECT "_id" FROM "{table}" WHERE "_id" = "#
        ))
        .push_bind(id.to_string())
        .push(
            r#"::uuid FOR UPDATE SKIP LOCKED) RETURNING "_id") SELECT "_id"::text FROM "updated""#,
        );
    let updated: Vec<String> = query.build_query_scalar().fetch_all(pool).await?;
    Ok(!updated.is_empty())
}

/// Forgets what this process wrote, for tests.
#[cfg(any(test, feature = "testkit"))]
pub fn clear_memo() {
    MEMO.lock().clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_cache;
    use ou_cache::testing::{each_server_cache, ValkeyAway};
    use ou_cache::LocalCacheBackend;
    use ou_model_hooks::resource_rules::testing::seed;
    use serde_json::json;
    use std::sync::Arc;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What has a heartbeat, and one of the columns its batches fill.
    const KINDS: [(&HeartbeatTarget, &str); 7] = [
        (&PROXMOX_CLUSTER, "guestsWithoutBackupCount"),
        (&CEPH_CLUSTER, "healthStatus"),
        (&XCP_NG_POOL, "vmCount"),
        (&OPENSTACK_CLOUD, "instanceCount"),
        (&STORAGE_ARRAY, "volumeCount"),
        (&HOST, "cpuCores"),
        (&CLOUD_MONITORED_RESOURCE, "cloudRegion"),
    ];

    async fn project(pool: &PgPool) -> Result<String, sqlx::Error> {
        let id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1::uuid, 'Heartbeats', $1, 1)"#,
        )
        .bind(&id)
        .execute(pool)
        .await?;
        Ok(id)
    }

    /// A row of `target`'s nothing was heard of yet.
    async fn new_row(
        pool: &PgPool,
        project: &str,
        target: &HeartbeatTarget,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let mut row = json!({ "name": format!("lab {}", Uuid::new_v4()) });
        let identifier = match target.table {
            "KubernetesCluster" => Some("clusterIdentifier"),
            "XcpNgPool" => Some("poolIdentifier"),
            "Host" => Some("hostIdentifier"),
            "CloudResource" => Some("resourceIdentifier"),
            _ => None,
        };
        if let Some(column) = identifier {
            row[column] = json!(Uuid::new_v4().to_string());
        }
        Ok(seed(pool, project, target.table, row).await?)
    }

    /// What a batch says that counted `number` (or was read in a region of that number).
    fn said(column: &'static str, number: i32) -> Extras {
        let value = if column == "cloudRegion" {
            MetadataValue::Text(number.to_string())
        } else {
            MetadataValue::Integer(number)
        };
        vec![(column, Some(value))]
    }

    /// What the row holds in `column`, and when it was seen last.
    async fn held(
        pool: &PgPool,
        target: &HeartbeatTarget,
        id: &str,
        column: &str,
    ) -> Result<(Option<String>, Option<DateTime<Utc>>), sqlx::Error> {
        let sql = format!(
            r#"SELECT "{column}"::text, "lastSeenAt" FROM "{}" WHERE "_id" = $1::uuid"#,
            target.table
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_one(pool)
            .await
    }

    #[tokio::test]
    async fn what_a_batch_says_of_its_parent_is_written_once_a_minute_with_valkey_and_without(
    ) -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = project(&pool).await?;
        for cache in each_server_cache().await? {
            server_cache::configure(Arc::clone(&cache));
            for (target, column) in KINDS {
                let kind = format!("{} on {cache:?}", target.describe);
                let id = new_row(&pool, &project, target).await?;
                write_extras(&pool, target, &id, &said(column, 3)).await;
                let first = held(&pool, target, &id, column).await?;
                assert_eq!(first.0.as_deref(), Some("3"), "{kind}");
                assert!(first.1.is_some(), "{kind}");

                // The next batches of the minute write nothing, whatever they say.
                write_extras(&pool, target, &id, &said(column, 4)).await;
                assert_eq!(held(&pool, target, &id, column).await?, first, "{kind}");

                // The first one after it is written, with all it says.
                let columns = [(column, MetadataValue::Integer(0))];
                let namespace = target.namespace(&columns);
                for gate in ["", "-fingerprint", "-write-window"] {
                    cache.delete(&format!("{namespace}{gate}-{id}")).await?;
                }
                write_extras(&pool, target, &id, &said(column, 5)).await;
                let next = held(&pool, target, &id, column).await?;
                assert_eq!(next.0.as_deref(), Some("5"), "{kind}");
                assert!(next.1 > first.1, "{kind}: {first:?}, then {next:?}");
                for gate in ["", "-fingerprint", "-write-window"] {
                    cache.delete(&format!("{namespace}{gate}-{id}")).await?;
                }
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_row_of_which_a_batch_says_nothing_else_is_seen_alive_once_a_minute() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = project(&pool).await?;
        server_cache::configure(Arc::new(LocalCacheBackend::new(100)));
        for target in [&KUBERNETES_CLUSTER, &DOCKER_SWARM_CLUSTER, &VMWARE_VCENTER] {
            let id = new_row(&pool, &project, target).await?;
            assert!(write_liveness(&pool, target, &id).await);
            let first = held(&pool, target, &id, "otelCollectorStatus").await?;
            assert_eq!(first.0.as_deref(), Some("connected"), "{}", target.describe);
            assert!(first.1.is_some(), "{}", target.describe);

            assert!(write_liveness(&pool, target, &id).await);
            let next = held(&pool, target, &id, "otelCollectorStatus").await?;
            assert_eq!(next, first, "{}", target.describe);
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_row_that_another_writer_held_is_seen_alive_with_the_next_batch() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = project(&pool).await?;
        server_cache::configure(Arc::new(LocalCacheBackend::new(100)));
        let id = new_row(&pool, &project, &PROXMOX_CLUSTER).await?;
        let version = vec![("pveVersion", Some(MetadataValue::Text("9.1".to_string())))];

        let mut other = pool.begin().await?;
        sqlx::query(r#"SELECT 1 FROM "ProxmoxCluster" WHERE "_id" = $1::uuid FOR NO KEY UPDATE"#)
            .bind(&id)
            .execute(&mut *other)
            .await?;
        assert!(!write_liveness(&pool, &PROXMOX_CLUSTER, &id).await);
        assert!(!write_extras(&pool, &PROXMOX_CLUSTER, &id, &version).await);
        other.commit().await?;
        let before = held(&pool, &PROXMOX_CLUSTER, &id, "pveVersion").await?;
        assert_eq!(before, (None, None));

        assert!(write_extras(&pool, &PROXMOX_CLUSTER, &id, &version).await);
        let after = held(&pool, &PROXMOX_CLUSTER, &id, "pveVersion").await?;
        assert_eq!(after.0.as_deref(), Some("9.1"));
        assert!(after.1.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn a_row_is_seen_alive_while_valkey_does_not_answer_and_described_once_it_does(
    ) -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = project(&pool).await?;
        let id = new_row(&pool, &project, &HOST).await?;
        server_cache::configure(Arc::new(ValkeyAway));
        write_extras(&pool, &HOST, &id, &said("cpuCores", 8)).await;
        let away = held(&pool, &HOST, &id, "cpuCores").await?;
        assert_eq!(away.0, None);
        assert!(away.1.is_some());

        // What it did not answer is asked again with the next batch.
        server_cache::configure(Arc::new(LocalCacheBackend::new(100)));
        write_extras(&pool, &HOST, &id, &said("cpuCores", 8)).await;
        let back = held(&pool, &HOST, &id, "cpuCores").await?;
        assert_eq!(back.0.as_deref(), Some("8"));
        Ok(())
    }
}
