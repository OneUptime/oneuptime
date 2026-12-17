//! Node's `ResourceHeartbeat` for what the inventory writers say of a parent row
//! (a Swarm cluster's counts): the row seen alive, and what changed of it written at
//! most once a window across every process.
//!
//! Three Valkey keys gate a write, shared with Node's servers: `<namespace>-<id>`
//! (the row's liveness, held a minute), `<namespace>-fingerprint-<id>` (what the
//! metadata last written was) and `<namespace>-write-window-<id>` (one metadata write
//! a window). The liveness gate fails open; the metadata gates fail closed, so
//! without Valkey only the liveness is written. A write this process made, or saw
//! another make, is not tried again here for a minute.

use crate::ttl_cache::TtlCache;
use chrono::{SubsecRound, Utc};
use fred::prelude::{ClientLike, LuaInterface};
use ou_cache::{AtomicCacheBackend, CacheBackend, ValkeyCacheBackend};
use parking_lot::{Mutex, RwLock};
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::HashSet;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use super::snapshot_throttle::with_jitter;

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

/// A parent table written by heartbeats.
#[derive(Debug, Clone, Copy)]
pub struct HeartbeatTarget {
    /// The table.
    pub table: &'static str,
    /// Its gates' namespace (`LAST_SEEN_CACHE_NAMESPACE`).
    pub cache_namespace: &'static str,
    /// How long a write holds its gates (`LAST_SEEN_THROTTLE_SECONDS`).
    pub throttle_seconds: u64,
    /// What the row is, for what is logged.
    pub describe: &'static str,
}

/// `DockerSwarmClusterService.updateLastSeen`'s row.
pub const DOCKER_SWARM_CLUSTER: HeartbeatTarget = HeartbeatTarget {
    table: "DockerSwarmCluster",
    cache_namespace: "docker-swarm-cluster-last-seen",
    throttle_seconds: 60,
    describe: "docker swarm cluster",
};

/// A metadata column's value.
#[derive(Debug, Clone, PartialEq)]
pub enum MetadataValue {
    /// Text.
    Text(String),
    /// A whole number.
    Integer(i32),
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
    let memo_key = format!("{}:{id}:{fingerprint}", target.cache_namespace);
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
        id,
        metadata,
        fingerprint,
        &memo_key,
    )
    .await;
    IN_FLIGHT.lock().remove(&memo_key);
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
    id: &str,
    metadata: &[(&'static str, MetadataValue)],
    fingerprint: &str,
    memo_key: &str,
) {
    let namespace = target.cache_namespace;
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
            if let Err(err) = update_row(pool, target, id, &[]).await {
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
    metadata: &[(&'static str, MetadataValue)],
) -> Result<bool, sqlx::Error> {
    let table = target.table;
    let mut query = QueryBuilder::<Postgres>::new(format!(
        r#"WITH "updated" AS (UPDATE "{table}" SET "lastSeenAt" = "#
    ));
    query
        .push_bind(Utc::now().trunc_subsecs(3))
        .push(r#", "otelCollectorStatus" = 'connected', "updatedAt" = CURRENT_TIMESTAMP"#);
    for (column, value) in metadata {
        query.push(format!(r#", "{column}" = "#));
        match value {
            MetadataValue::Text(text) => query.push_bind(text.clone()),
            MetadataValue::Integer(number) => query.push_bind(*number),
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
