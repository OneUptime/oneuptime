//! Node's `ResourceHeartbeat` for what the inventory writers say of a parent row
//! (a Swarm cluster's counts, a Proxmox cluster's version): the row seen alive, and what
//! changed of it written at most once a window across every process.
//!
//! Three Valkey keys gate a write, shared with Node's servers: `<namespace>-<id>`
//! (the row's liveness, held a minute), `<namespace>-fingerprint-<id>` (what the
//! metadata last written was) and `<namespace>-write-window-<id>` (one metadata write
//! a window). The liveness gate fails open; the metadata gates fail closed, so
//! without Valkey only the liveness is written. A write this process made, or saw
//! another make, is not tried again here for a minute.

use crate::ttl_cache::TtlCache;
use chrono::{DateTime, SubsecRound, Utc};
use fred::prelude::{ClientLike, LuaInterface};
use ou_cache::{AtomicCacheBackend, CacheBackend, ValkeyCacheBackend};
use parking_lot::{Mutex, RwLock};
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::HashSet;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use super::js::{js_number_to_json, js_number_to_string};
use super::snapshot_throttle::with_jitter;
use sha1::{Digest, Sha1};

/// `SET_STRING_IF_CHANGED_SCRIPT`.
const SET_STRING_IF_CHANGED_SCRIPT: &str = "if redis.call('GET', KEYS[1]) == ARGV[1] then return 0 else redis.call('SET', KEYS[1], ARGV[1], 'EX', ARGV[2]) return 1 end";

const MEMO_MAX_ENTRIES: usize = 10_000;

static VALKEY: LazyLock<RwLock<Option<Arc<ValkeyCacheBackend>>>> =
    LazyLock::new(|| RwLock::new(None));
static MEMO: LazyLock<Mutex<TtlCache<bool>>> =
    LazyLock::new(|| Mutex::new(TtlCache::new(MEMO_MAX_ENTRIES)));
static IN_FLIGHT: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// Sets the Valkey this process's heartbeats are gated through (none: liveness only).
pub fn configure(valkey: Option<Arc<ValkeyCacheBackend>>) {
    *VALKEY.write() = valkey;
}

/// The Valkey the inventories' gates are kept in, when there is one.
pub(crate) fn valkey() -> Option<Arc<ValkeyCacheBackend>> {
    VALKEY.read().clone()
}

/// `GlobalCache.setStringIfNotExists` as a fence: whether this process claimed `key` for
/// `ttl`; `None` when Valkey is not there or does not answer, which every caller takes for
/// a claim.
pub(crate) async fn claim_once(key: &str, ttl: Duration) -> Option<bool> {
    valkey()?
        .set_if_absent(key, "1".to_string(), ttl)
        .await
        .ok()
}

/// Lets go of a claim, so the next batch makes it again. Best effort.
pub(crate) async fn release_claim(key: &str) {
    release(valkey().as_deref(), &[key]).await;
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

/// `IoTFleetService.updateLastSeen`'s row.
pub const IOT_FLEET: HeartbeatTarget = HeartbeatTarget {
    table: "IoTFleet",
    cache_namespace: "iot-fleet-last-seen",
    throttle_seconds: 60,
    gated_by_columns: false,
    describe: "iot fleet",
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
/// of the host and its readings.
pub const HOST: HeartbeatTarget = HeartbeatTarget {
    table: "Host",
    cache_namespace: "host-last-seen",
    throttle_seconds: 60,
    gated_by_columns: false,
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
    /// The namespace of the gates a write of `metadata` is held by.
    fn namespace(&self, metadata: &[(&'static str, MetadataValue)]) -> String {
        if !self.gated_by_columns || metadata.is_empty() {
            return self.cache_namespace.to_string();
        }
        let columns: Vec<&str> = metadata.iter().map(|(column, _)| *column).collect();
        let digest = hex::encode(Sha1::digest(columns.join(",").as_bytes()));
        format!("{}-{}", self.cache_namespace, &digest[..12])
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
/// this batch says when they changed. An empty text says nothing.
pub async fn write_extras(pool: &PgPool, target: &HeartbeatTarget, id: &str, extras: &Extras) {
    let metadata: Vec<(&'static str, MetadataValue)> = extras
        .iter()
        .filter_map(|(column, value)| match value {
            None => None,
            Some(MetadataValue::Text(text)) if text.is_empty() => None,
            Some(value) => Some((*column, value.clone())),
        })
        .collect();
    write_heartbeat(pool, target, id, &metadata, &extras_fingerprint(extras)).await;
}

/// `ResourceHeartbeat.write`: the row `id` seen alive now, with `metadata` when it
/// changed (by `fingerprint`) and the window allows. Never fails: a failure is logged.
pub async fn write_heartbeat(
    pool: &PgPool,
    target: &HeartbeatTarget,
    id: &str,
    metadata: &[(&'static str, MetadataValue)],
    fingerprint: &str,
) {
    let namespace = target.namespace(metadata);
    let memo_key = format!("{namespace}:{id}:{fingerprint}");
    if MEMO.lock().get(&memo_key, Instant::now()).is_some() {
        return;
    }
    // `SingleFlight`: one write at a time per row and metadata in this process.
    if !IN_FLIGHT.lock().insert(memo_key.clone()) {
        return;
    }
    let valkey = VALKEY.read().clone();
    write_once(
        pool,
        valkey.as_deref(),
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
}

/// `ResourceHeartbeat.write` of a row whose liveness is columns of its own rather than a
/// collector's status (a queue's `lastSeenAt`, and `brokerMetricsLastSeenAt` when its broker
/// reported it), gated through the caller's `valkey`: the liveness once a window, `metadata`
/// when it changed (by `fingerprint`) and the window allows. Never fails: a failure is logged.
pub async fn write_sighting(
    pool: &PgPool,
    valkey: Option<&ValkeyCacheBackend>,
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
        valkey,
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

#[allow(clippy::too_many_arguments)]
async fn write_once(
    pool: &PgPool,
    valkey: Option<&ValkeyCacheBackend>,
    target: &HeartbeatTarget,
    namespace: &str,
    id: &str,
    liveness: Liveness<'_>,
    metadata: &[(&'static str, MetadataValue)],
    fingerprint: &str,
    memo_key: &str,
) {
    let liveness_key = format!("{namespace}-{id}");
    let fingerprint_key = format!("{namespace}-fingerprint-{id}");
    let window_key = format!("{namespace}-write-window-{id}");
    let mut gates_answered = true;

    let write_liveness = match valkey {
        Some(valkey) => match valkey
            .set_if_absent(
                &liveness_key,
                "1".to_string(),
                Duration::from_secs(with_jitter(target.throttle_seconds)),
            )
            .await
        {
            Ok(set) => set,
            Err(_) => {
                gates_answered = false;
                true
            }
        },
        None => {
            gates_answered = false;
            true
        }
    };

    let mut write_metadata = false;
    if !metadata.is_empty() {
        let changed = match valkey {
            Some(valkey) => match set_string_if_changed(
                valkey,
                &fingerprint_key,
                fingerprint,
                with_jitter(target.throttle_seconds),
            )
            .await
            {
                Some(changed) => changed,
                None => {
                    gates_answered = false;
                    false
                }
            },
            None => {
                gates_answered = false;
                false
            }
        };
        if changed {
            if let Some(valkey) = valkey {
                match valkey
                    .set_if_absent(
                        &window_key,
                        "1".to_string(),
                        Duration::from_secs(with_jitter(target.throttle_seconds)),
                    )
                    .await
                {
                    Ok(set) => write_metadata = set,
                    Err(_) => gates_answered = false,
                }
            }
        }
    }

    if !write_liveness && !write_metadata {
        if gates_answered {
            remember(memo_key, target);
        }
        return;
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
            // The row is gone or another writer holds it: its gates are let go.
            if write_metadata {
                release(valkey, &[&fingerprint_key, &window_key]).await;
            }
        }
        Err(err) => {
            tracing::warn!(
                "ResourceHeartbeat: metadata write failed for {} {id}, falling back to a liveness-only update: {err}",
                target.describe
            );
            if write_metadata {
                release(valkey, &[&fingerprint_key, &window_key]).await;
            } else {
                release(valkey, &[&liveness_key]).await;
            }
            if let Err(err) = update_row(pool, target, id, liveness, &[]).await {
                tracing::warn!(
                    "ResourceHeartbeat: liveness write failed for {} {id}: {err}",
                    target.describe
                );
            }
        }
    }
}

// `GlobalCache.setStringIfChanged`: `None` when Valkey does not answer.
async fn set_string_if_changed(
    valkey: &ValkeyCacheBackend,
    key: &str,
    value: &str,
    ttl_seconds: u64,
) -> Option<bool> {
    let client = valkey.client();
    if !client.is_connected() {
        return None;
    }
    let set: i64 = client
        .eval(
            SET_STRING_IF_CHANGED_SCRIPT,
            vec![key.to_string()],
            vec![value.to_string(), ttl_seconds.to_string()],
        )
        .await
        .ok()?;
    Some(set == 1)
}

async fn release(valkey: Option<&ValkeyCacheBackend>, keys: &[&str]) {
    let Some(valkey) = valkey else {
        return;
    };
    for key in keys {
        // Best effort: the retry is what matters.
        let _ = valkey.delete(key).await;
    }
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
pub fn clear_memo() {
    MEMO.lock().clear();
}
