//! The session replay erasure tombstones (Node's
//! `SessionReplayErasureTombstone`): the set `replay:erased:<projectId>` of
//! the sessions erasure took, in the shared Valkey, for seven days. Written
//! BEFORE anything is deleted: chunks wait in staging and are retried, and
//! one written after the delete would bring part of an erased recording
//! back. The finalizers refuse to write a header for a tombstoned session,
//! and a run of the erasure skips what an earlier run tombstoned.
//!
//! And the keys a user erasure found its subject under
//! (`replay:erasure-user-keys:<requestId>`), kept for the request's later
//! runs, which may find none of the sessions they were read from.
//!
//! Both fail closed: without Valkey an erasure could not tombstone anything,
//! so it is retried rather than run unguarded.

use fred::interfaces::ClientLike;
use fred::prelude::Client;
use fred::types::{ClusterHash, CustomCommand};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use std::collections::{BTreeSet, HashSet};
use std::time::Duration;

/// How long a tombstone, and a request's remembered keys, are kept
/// (`ERASURE_TOMBSTONE_TTL_SECONDS`): past every retry and every staged chunk.
pub const ERASURE_TOMBSTONE_TTL_SECONDS: i64 = 7 * 24 * 60 * 60;

/// The set of a project's erased sessions (`getErasedSessionsKey`).
pub fn erased_sessions_key(project_id: &str) -> String {
    format!("replay:erased:{project_id}")
}

/// Where a user erasure remembers the keys it found its subject under
/// (`getErasureUserKeysKey`).
pub fn erasure_user_keys_key(request_id: &str) -> String {
    format!("replay:erasure-user-keys:{request_id}")
}

/// Backing store for erasure tombstones: shared Valkey when configured (failing
/// closed if disconnected), or `CacheBackend` (`LocalCacheBackend`) on
/// zero-Valkey single-node installs (matching `CacheReplayValkey`).
enum TombstoneStore<'a> {
    Valkey(&'a Client),
    Cache(&'a dyn CacheBackend),
}

fn resolve_store<'a>(
    valkey: Option<&'a ValkeyCacheBackend>,
    cache: Option<&'a dyn CacheBackend>,
    purpose: &str,
) -> Result<TombstoneStore<'a>, String> {
    if let Some(vk) = valkey {
        let client = vk.client();
        return if client.is_connected() {
            Ok(TombstoneStore::Valkey(client))
        } else {
            Err(format!("Redis is not connected; cannot {purpose}"))
        };
    }
    if let Some(cache) = cache {
        if let Some(vk) = cache.as_valkey() {
            let client = vk.client();
            return if client.is_connected() {
                Ok(TombstoneStore::Valkey(client))
            } else {
                Err(format!("Redis is not connected; cannot {purpose}"))
            };
        }
        return Ok(TombstoneStore::Cache(cache));
    }
    Err(format!("Redis is not connected; cannot {purpose}"))
}

fn tombstone_ttl() -> Duration {
    Duration::from_secs(u64::try_from(ERASURE_TOMBSTONE_TTL_SECONDS).unwrap_or(7 * 24 * 60 * 60))
}

/// `SADD key members...` then `EXPIRE key ttl` (or `CacheBackend` per-member + JSON set fallback).
async fn add_to_set(
    store: TombstoneStore<'_>,
    key: &str,
    members: &[String],
) -> Result<(), String> {
    if members.is_empty() {
        return Ok(());
    }
    match store {
        TombstoneStore::Valkey(client) => {
            let mut arguments = Vec::with_capacity(members.len() + 1);
            arguments.push(key.to_string());
            arguments.extend(members.iter().cloned());
            let _: i64 = client
                .custom(
                    CustomCommand::new_static("SADD", ClusterHash::FirstKey, false),
                    arguments,
                )
                .await
                .map_err(|error| error.to_string())?;
            let _: i64 = client
                .custom(
                    CustomCommand::new_static("EXPIRE", ClusterHash::FirstKey, false),
                    vec![key.to_string(), ERASURE_TOMBSTONE_TTL_SECONDS.to_string()],
                )
                .await
                .map_err(|error| error.to_string())?;
            Ok(())
        }
        TombstoneStore::Cache(cache) => {
            let ttl = tombstone_ttl();
            let mut merged: BTreeSet<String> =
                match cache.get(key).await.map_err(|error| error.to_string())? {
                    Some(raw) => serde_json::from_str::<Vec<String>>(&raw)
                        .unwrap_or_default()
                        .into_iter()
                        .collect(),
                    None => BTreeSet::new(),
                };
            for member in members {
                // Keep per-member key `{key}:{member}` matching `CacheReplayValkey::add_members`.
                let member_key = format!("{key}:{member}");
                cache
                    .set(&member_key, "1".to_string(), ttl)
                    .await
                    .map_err(|error| error.to_string())?;
                merged.insert(member.clone());
            }
            let encoded = serde_json::to_string(&merged.into_iter().collect::<Vec<_>>())
                .map_err(|error| error.to_string())?;
            cache
                .set(key, encoded, ttl)
                .await
                .map_err(|error| error.to_string())?;
            Ok(())
        }
    }
}

/// `SMEMBERS key` (or JSON set fallback on `CacheBackend`).
async fn members_of(store: TombstoneStore<'_>, key: &str) -> Result<HashSet<String>, String> {
    match store {
        TombstoneStore::Valkey(client) => {
            let members: Vec<String> = client
                .custom(
                    CustomCommand::new_static("SMEMBERS", ClusterHash::FirstKey, false),
                    vec![key.to_string()],
                )
                .await
                .map_err(|error| error.to_string())?;
            Ok(members.into_iter().collect())
        }
        TombstoneStore::Cache(cache) => {
            let Some(raw) = cache.get(key).await.map_err(|error| error.to_string())? else {
                return Ok(HashSet::new());
            };
            let members: Vec<String> = serde_json::from_str(&raw).unwrap_or_default();
            Ok(members.into_iter().collect())
        }
    }
}

/// Tombstones `session_ids` of the project (`writeErasureTombstones`).
/// Refuses without Valkey: an erasure with no tombstone the ingest and the
/// finalizers can check would leave the sessions to come back.
pub async fn write_erasure_tombstones(
    valkey: Option<&ValkeyCacheBackend>,
    project_id: &str,
    session_ids: &[String],
) -> Result<(), String> {
    write_erasure_tombstones_with_cache(valkey, None, project_id, session_ids).await
}

/// Tombstones `session_ids` of the project using Valkey when configured or
/// `cache` (`LocalCacheBackend`) on zero-Valkey single-node installs (`A4-T4-07`).
pub async fn write_erasure_tombstones_with_cache(
    valkey: Option<&ValkeyCacheBackend>,
    cache: Option<&dyn CacheBackend>,
    project_id: &str,
    session_ids: &[String],
) -> Result<(), String> {
    if session_ids.is_empty() {
        return Ok(());
    }
    let store = resolve_store(
        valkey,
        cache,
        "erase sessions without a tombstone the ingest path can check",
    )?;
    add_to_set(store, &erased_sessions_key(project_id), session_ids).await
}

/// The project's tombstoned sessions (`readErasedSessionIds`). Fails closed.
pub async fn read_erased_session_ids(
    valkey: Option<&ValkeyCacheBackend>,
    project_id: &str,
) -> Result<HashSet<String>, String> {
    read_erased_session_ids_with_cache(valkey, None, project_id).await
}

/// The project's tombstoned sessions using Valkey when configured or `cache`
/// on zero-Valkey single-node installs (`A4-T4-07`).
pub async fn read_erased_session_ids_with_cache(
    valkey: Option<&ValkeyCacheBackend>,
    cache: Option<&dyn CacheBackend>,
    project_id: &str,
) -> Result<HashSet<String>, String> {
    let store = resolve_store(valkey, cache, "read the session replay erasure tombstones")?;
    members_of(store, &erased_sessions_key(project_id)).await
}

/// The keys a request remembered its subject under.
pub async fn read_erasure_user_keys(
    valkey: Option<&ValkeyCacheBackend>,
    request_id: &str,
) -> Result<HashSet<String>, String> {
    read_erasure_user_keys_with_cache(valkey, None, request_id).await
}

/// The keys a request remembered its subject under using Valkey or `cache` (`A4-T4-07`).
pub async fn read_erasure_user_keys_with_cache(
    valkey: Option<&ValkeyCacheBackend>,
    cache: Option<&dyn CacheBackend>,
    request_id: &str,
) -> Result<HashSet<String>, String> {
    let store = resolve_store(
        valkey,
        cache,
        "read the keys this erasure found its subject under",
    )?;
    members_of(store, &erasure_user_keys_key(request_id)).await
}

/// Remembers the keys a request found its subject under, for its later runs.
pub async fn remember_erasure_user_keys(
    valkey: Option<&ValkeyCacheBackend>,
    request_id: &str,
    keys: &[String],
) -> Result<(), String> {
    remember_erasure_user_keys_with_cache(valkey, None, request_id, keys).await
}

/// Remembers the keys a request found its subject under using Valkey or `cache` (`A4-T4-07`).
pub async fn remember_erasure_user_keys_with_cache(
    valkey: Option<&ValkeyCacheBackend>,
    cache: Option<&dyn CacheBackend>,
    request_id: &str,
    keys: &[String],
) -> Result<(), String> {
    let store = resolve_store(
        valkey,
        cache,
        "remember the keys this erasure found its subject under",
    )?;
    add_to_set(store, &erasure_user_keys_key(request_id), keys).await
}

/// Forgets a request's remembered keys once it has ended
/// (`forgetErasureUserKeys`). Best effort: they expire on their own.
pub async fn forget_erasure_user_keys(valkey: Option<&ValkeyCacheBackend>, request_id: &str) {
    forget_erasure_user_keys_with_cache(valkey, None, request_id).await;
}

/// Forgets a request's remembered keys using Valkey or `cache` (`A4-T4-07`).
pub async fn forget_erasure_user_keys_with_cache(
    valkey: Option<&ValkeyCacheBackend>,
    cache: Option<&dyn CacheBackend>,
    request_id: &str,
) {
    let Ok(store) = resolve_store(valkey, cache, "forget the keys") else {
        return;
    };
    let key = erasure_user_keys_key(request_id);
    match store {
        TombstoneStore::Valkey(client) => {
            let result: Result<i64, _> = client
                .custom(
                    CustomCommand::new_static("DEL", ClusterHash::FirstKey, false),
                    vec![key],
                )
                .await;
            if let Err(error) = result {
                tracing::warn!(
                    "Rum:ProcessSessionErasureRequests: could not forget the keys request {request_id} found its subject under; they expire on their own: {error}"
                );
            }
        }
        TombstoneStore::Cache(cache) => {
            if let Ok(Some(raw)) = cache.get(&key).await {
                if let Ok(members) = serde_json::from_str::<Vec<String>>(&raw) {
                    for member in members {
                        let _ = cache.delete(&format!("{key}:{member}")).await;
                    }
                }
            }
            if let Err(error) = cache.delete(&key).await {
                tracing::warn!(
                    "Rum:ProcessSessionErasureRequests: could not forget the keys request {request_id} found its subject under; they expire on their own: {error}"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_named_as_node_names_them() {
        assert_eq!(erased_sessions_key("p1"), "replay:erased:p1");
        assert_eq!(erasure_user_keys_key("r1"), "replay:erasure-user-keys:r1");
    }

    #[tokio::test]
    async fn without_valkey_nothing_is_erased_unguarded() {
        let refused = write_erasure_tombstones(None, "p1", &["s1".to_string()]).await;
        assert_eq!(
            refused,
            Err("Redis is not connected; cannot erase sessions without a tombstone the ingest path can check".to_string())
        );
        assert!(write_erasure_tombstones(None, "p1", &[]).await.is_ok());
        assert!(read_erased_session_ids(None, "p1").await.is_err());
        assert!(read_erasure_user_keys(None, "r1").await.is_err());
        assert!(remember_erasure_user_keys(None, "r1", &["k".to_string()])
            .await
            .is_err());
        forget_erasure_user_keys(None, "r1").await;
    }

    #[tokio::test]
    async fn a4_t4_07_local_cache_fallback_stores_reads_and_forgets_tombstones() {
        let local = ou_cache::LocalCacheBackend::new(64);
        let cache: &dyn CacheBackend = &local;

        write_erasure_tombstones_with_cache(
            None,
            Some(cache),
            "p1",
            &["s1".to_string(), "s2".to_string()],
        )
        .await
        .expect("local cache write");
        let erased = read_erased_session_ids_with_cache(None, Some(cache), "p1")
            .await
            .expect("local cache read");
        assert!(erased.contains("s1"));
        assert!(erased.contains("s2"));
        assert_eq!(
            local.get("replay:erased:p1:s1").await.expect("member key"),
            Some("1".to_string())
        );

        remember_erasure_user_keys_with_cache(
            None,
            Some(cache),
            "r1",
            &["u1".to_string(), "u2".to_string()],
        )
        .await
        .expect("remember user keys");
        let keys = read_erasure_user_keys_with_cache(None, Some(cache), "r1")
            .await
            .expect("read user keys");
        assert!(keys.contains("u1"));
        assert!(keys.contains("u2"));

        forget_erasure_user_keys_with_cache(None, Some(cache), "r1").await;
        let after = read_erasure_user_keys_with_cache(None, Some(cache), "r1")
            .await
            .expect("read after forget");
        assert!(after.is_empty());
    }
}
