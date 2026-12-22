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
use ou_cache::ValkeyCacheBackend;
use std::collections::HashSet;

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

/// The connected client, or why there is none.
fn connected<'a>(
    valkey: Option<&'a ValkeyCacheBackend>,
    purpose: &str,
) -> Result<&'a Client, String> {
    match valkey.map(ValkeyCacheBackend::client) {
        Some(client) if client.is_connected() => Ok(client),
        _ => Err(format!("Redis is not connected; cannot {purpose}")),
    }
}

/// `SADD key members...` then `EXPIRE key ttl`.
async fn add_to_set(client: &Client, key: &str, members: &[String]) -> Result<(), String> {
    if members.is_empty() {
        return Ok(());
    }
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

/// `SMEMBERS key`.
async fn members_of(client: &Client, key: &str) -> Result<HashSet<String>, String> {
    let members: Vec<String> = client
        .custom(
            CustomCommand::new_static("SMEMBERS", ClusterHash::FirstKey, false),
            vec![key.to_string()],
        )
        .await
        .map_err(|error| error.to_string())?;
    Ok(members.into_iter().collect())
}

/// Tombstones `session_ids` of the project (`writeErasureTombstones`).
/// Refuses without Valkey: an erasure with no tombstone the ingest and the
/// finalizers can check would leave the sessions to come back.
pub async fn write_erasure_tombstones(
    valkey: Option<&ValkeyCacheBackend>,
    project_id: &str,
    session_ids: &[String],
) -> Result<(), String> {
    if session_ids.is_empty() {
        return Ok(());
    }
    let client = connected(
        valkey,
        "erase sessions without a tombstone the ingest path can check",
    )?;
    add_to_set(client, &erased_sessions_key(project_id), session_ids).await
}

/// The project's tombstoned sessions (`readErasedSessionIds`). Fails closed.
pub async fn read_erased_session_ids(
    valkey: Option<&ValkeyCacheBackend>,
    project_id: &str,
) -> Result<HashSet<String>, String> {
    let client = connected(valkey, "read the session replay erasure tombstones")?;
    members_of(client, &erased_sessions_key(project_id)).await
}

/// The keys a request remembered its subject under.
pub async fn read_erasure_user_keys(
    valkey: Option<&ValkeyCacheBackend>,
    request_id: &str,
) -> Result<HashSet<String>, String> {
    let client = connected(valkey, "read the keys this erasure found its subject under")?;
    members_of(client, &erasure_user_keys_key(request_id)).await
}

/// Remembers the keys a request found its subject under, for its later runs.
pub async fn remember_erasure_user_keys(
    valkey: Option<&ValkeyCacheBackend>,
    request_id: &str,
    keys: &[String],
) -> Result<(), String> {
    let client = connected(
        valkey,
        "remember the keys this erasure found its subject under",
    )?;
    add_to_set(client, &erasure_user_keys_key(request_id), keys).await
}

/// Forgets a request's remembered keys once it has ended
/// (`forgetErasureUserKeys`). Best effort: they expire on their own.
pub async fn forget_erasure_user_keys(valkey: Option<&ValkeyCacheBackend>, request_id: &str) {
    let Ok(client) = connected(valkey, "forget the keys") else {
        return;
    };
    let result: Result<i64, _> = client
        .custom(
            CustomCommand::new_static("DEL", ClusterHash::FirstKey, false),
            vec![erasure_user_keys_key(request_id)],
        )
        .await;
    if let Err(error) = result {
        tracing::warn!(
            "Rum:ProcessSessionErasureRequests: could not forget the keys request {request_id} found its subject under; they expire on their own: {error}"
        );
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
}
