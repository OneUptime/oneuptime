//! The session replay erasure tombstones (Node's
//! `SessionReplayErasureTombstone`): the set `replay:erased:<projectId>` of
//! the sessions erasure took, in the server's cache, for seven days. Written
//! BEFORE anything is deleted: chunks wait in staging and are retried, and
//! one written after the delete would bring part of an erased recording
//! back. The finalizers refuse to write a header for a tombstoned session,
//! and a run of the erasure skips what an earlier run tombstoned.
//!
//! And the keys a user erasure found its subject under
//! (`replay:erasure-user-keys:<requestId>`), kept for the request's later
//! runs, which may find none of the sessions they were read from.
//!
//! Both fail closed: an erasure that cannot tombstone anything is retried
//! rather than run unguarded. A server without Valkey keeps both in
//! PostgreSQL, so that a restart brings no erased recording back (#17582).

use ou_cache::{CacheBackend, CacheStructures};
use std::collections::HashSet;
use std::time::Duration;

/// Where the sets of the projects' erased sessions are.
pub const ERASED_SESSIONS_NAMESPACE: &str = "replay:erased";
/// Where the user erasures remember the keys they found their subjects under.
pub const ERASURE_USER_KEYS_NAMESPACE: &str = "replay:erasure-user-keys";

/// How long a tombstone, and a request's remembered keys, are kept
/// (`ERASURE_TOMBSTONE_TTL_SECONDS`): past every retry and every staged chunk.
const ERASURE_TOMBSTONE_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// The set of a project's erased sessions (`getErasedSessionsKey`).
pub fn erased_sessions_key(project_id: &str) -> String {
    format!("{ERASED_SESSIONS_NAMESPACE}:{project_id}")
}

/// Where a user erasure remembers the keys it found its subject under
/// (`getErasureUserKeysKey`).
pub fn erasure_user_keys_key(request_id: &str) -> String {
    format!("{ERASURE_USER_KEYS_NAMESPACE}:{request_id}")
}

/// Tombstones `session_ids` of the project (`writeErasureTombstones`).
/// Refuses while the cache is away: an erasure with no tombstone the ingest
/// and the finalizers can check would leave the sessions to come back.
pub async fn write_erasure_tombstones(
    cache: &dyn CacheBackend,
    project_id: &str,
    session_ids: &[String],
) -> Result<(), String> {
    let key = erased_sessions_key(project_id);
    let written = cache.set_add_all_with_expiry(&key, session_ids, ERASURE_TOMBSTONE_TTL);
    written.await.map_err(|error| {
        format!("Cannot erase sessions without a tombstone the ingest path can check: {error}")
    })
}

/// The project's tombstoned sessions (`readErasedSessionIds`). Fails closed.
pub async fn read_erased_session_ids(
    cache: &dyn CacheBackend,
    project_id: &str,
) -> Result<HashSet<String>, String> {
    let erased = cache.set_members(&erased_sessions_key(project_id)).await;
    erased
        .map(|erased| erased.into_iter().collect())
        .map_err(|error| format!("Cannot read the session replay erasure tombstones: {error}"))
}

/// The keys a request remembered its subject under.
pub async fn read_erasure_user_keys(
    cache: &dyn CacheBackend,
    request_id: &str,
) -> Result<HashSet<String>, String> {
    let keys = cache.set_members(&erasure_user_keys_key(request_id)).await;
    keys.map(|keys| keys.into_iter().collect())
        .map_err(|error| {
            format!("Cannot read the keys this erasure found its subject under: {error}")
        })
}

/// Remembers the keys a request found its subject under, for its later runs.
pub async fn remember_erasure_user_keys(
    cache: &dyn CacheBackend,
    request_id: &str,
    keys: &[String],
) -> Result<(), String> {
    let key = erasure_user_keys_key(request_id);
    let remembered = cache.set_add_all_with_expiry(&key, keys, ERASURE_TOMBSTONE_TTL);
    remembered.await.map_err(|error| {
        format!("Cannot remember the keys this erasure found its subject under: {error}")
    })
}

/// Forgets a request's remembered keys once it has ended
/// (`forgetErasureUserKeys`). Best effort: they expire on their own.
pub async fn forget_erasure_user_keys(cache: &dyn CacheBackend, request_id: &str) {
    if let Err(error) = cache.delete(&erasure_user_keys_key(request_id)).await {
        tracing::warn!(
            "Rum:ProcessSessionErasureRequests: could not forget the keys request {request_id} found its subject under; they expire on their own: {error}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::testing::{each_server_cache, ValkeyAway};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn keys_are_named_as_node_names_them() {
        assert_eq!(erased_sessions_key("p1"), "replay:erased:p1");
        assert_eq!(erasure_user_keys_key("r1"), "replay:erasure-user-keys:r1");
    }

    #[tokio::test]
    async fn nothing_is_erased_unguarded_while_valkey_is_away() -> TestResult {
        let Err(refused) = write_erasure_tombstones(&ValkeyAway, "p1", &["s1".to_string()]).await
        else {
            return Err("sessions were erased without a tombstone".into());
        };
        assert!(
            refused.starts_with(
                "Cannot erase sessions without a tombstone the ingest path can check: "
            ),
            "{refused}"
        );
        assert!(write_erasure_tombstones(&ValkeyAway, "p1", &[])
            .await
            .is_ok());
        assert!(read_erased_session_ids(&ValkeyAway, "p1").await.is_err());
        assert!(read_erasure_user_keys(&ValkeyAway, "r1").await.is_err());
        let keys = ["k".to_string()];
        assert!(remember_erasure_user_keys(&ValkeyAway, "r1", &keys)
            .await
            .is_err());
        forget_erasure_user_keys(&ValkeyAway, "r1").await;
        Ok(())
    }

    #[tokio::test]
    async fn tombstones_and_a_requests_keys_are_kept_with_and_without_valkey() -> TestResult {
        for cache in each_server_cache().await? {
            let project = uuid::Uuid::new_v4().to_string();
            let texts = |texts: [&str; 2]| texts.map(ToString::to_string);
            write_erasure_tombstones(cache.as_ref(), &project, &texts(["s1", "s2"])).await?;
            write_erasure_tombstones(cache.as_ref(), &project, &texts(["s2", "s3"])).await?;
            let erased = read_erased_session_ids(cache.as_ref(), &project).await?;
            assert_eq!(erased, HashSet::from(["s1", "s2", "s3"].map(String::from)));
            cache.delete(&erased_sessions_key(&project)).await?;

            let request = uuid::Uuid::new_v4().to_string();
            remember_erasure_user_keys(cache.as_ref(), &request, &texts(["u1", "u2"])).await?;
            let keys = read_erasure_user_keys(cache.as_ref(), &request).await?;
            assert_eq!(keys, HashSet::from(texts(["u1", "u2"])));
            forget_erasure_user_keys(cache.as_ref(), &request).await;
            let after = read_erasure_user_keys(cache.as_ref(), &request).await?;
            assert!(after.is_empty());
        }
        Ok(())
    }
}
