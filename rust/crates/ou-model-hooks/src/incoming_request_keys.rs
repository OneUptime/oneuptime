//! What the cache keeps of the keys of Incoming Request monitors for the ingest endpoint, under
//! Node's names, so that either server reads what the other kept: the monitor of a key, for a
//! minute, and a mark for each key that is a real monitor's.
//!
//! The endpoint looks up the monitor of every key, and asks for no mark. Until 19.1 it did, and
//! such a server may still run beside this one: there a request with a key that is not marked is
//! taken, and the worker decides on it.
//!
//! A key is marked as its monitor is saved (`tell_of_saved_keys`), with each request that the
//! worker finds its monitor for, and in every round of the heartbeat check
//! (`ou_monitor::incoming_jobs`).

use crate::js;
use ou_cache::CacheBackend;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

/// Where a key's monitor is kept (`MonitorSecretKeyCache.NAMESPACE`).
pub const MONITOR_SECRET_KEY_NAMESPACE: &str = "monitor-secret-key";
/// For how long (`MonitorSecretKeyCache.EXPIRES_IN_SECONDS`).
pub const MONITOR_SECRET_KEY_TTL: Duration = Duration::from_secs(60);
/// Where a real monitor's key is marked
/// (`IncomingRequestKnownKeyStore.NAMESPACE`).
pub const KNOWN_KEY_NAMESPACE: &str = "incoming-request-known-key";
/// For how long: a day (`IncomingRequestKnownKeyStore.EXPIRES_IN_SECONDS`).
pub const KNOWN_KEY_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a save waits for the cache to take what it says of the monitors' keys.
const TOLD_WITHIN: Duration = Duration::from_secs(2);

/// A key as Node names it in Valkey (`getKey`): the hex SHA-256 of it
/// trimmed and in lower case, so the key itself is never written there;
/// `None` for an empty key.
pub fn key_digest(key: &str) -> Option<String> {
    let normalized = js::trim(key).to_lowercase();
    (!normalized.is_empty()).then(|| format!("{:x}", Sha256::digest(normalized.as_bytes())))
}

/// The Valkey key an Incoming Request monitor's key keeps its monitor under
/// (`MonitorSecretKeyCache`, kind `incoming-request`).
pub fn kept_monitor_key(digest: &str) -> String {
    format!("{MONITOR_SECRET_KEY_NAMESPACE}-incoming-request-{digest}")
}

/// The Valkey key that marks a real Incoming Request monitor's key
/// (`IncomingRequestKnownKeyStore`).
pub fn known_key(digest: &str) -> String {
    format!("{KNOWN_KEY_NAMESPACE}-{digest}")
}

/// Which keys are real Incoming Request monitors' keys, as the save of a
/// monitor, the worker and the heartbeat sweep tell the endpoint of a server
/// of an earlier release (`IncomingRequestKnownKeyStore`), which looks up no
/// others. What is said of a key that is gone is for every endpoint.
#[derive(Clone)]
pub struct KnownKeys {
    cache: Arc<dyn CacheBackend>,
}

/// Nothing it holds is printed.
impl fmt::Debug for KnownKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KnownKeys").finish_non_exhaustive()
    }
}

impl KnownKeys {
    /// Marks keys in `cache`, where the endpoint reads them.
    pub fn new(cache: Arc<dyn CacheBackend>) -> Self {
        Self { cache }
    }

    /// Marks each of `secret_keys` as a real monitor's for a day
    /// (`remember`, `rememberBatch`): each once, an empty one not at all.
    pub async fn remember(&self, secret_keys: &[&str]) {
        let mut marked = HashSet::new();
        for digest in secret_keys.iter().copied().filter_map(key_digest) {
            if !marked.insert(digest.clone()) {
                continue;
            }
            let set = self
                .cache
                .set(&known_key(&digest), "1".to_string(), KNOWN_KEY_TTL)
                .await;
            if let Err(error) = set {
                tracing::debug!(%error, "Could not remember an incoming request monitor's key in the cache.");
            }
        }
    }

    /// Forgets a key that finds no monitor any more - rotated, or its
    /// monitor deleted - and the monitor kept for it
    /// (`IncomingRequestKnownKeyStore.forget`, `MonitorSecretKeyCache.forget`),
    /// so the endpoint looks it up again.
    pub async fn forget(&self, secret_key: &str) {
        let Some(digest) = key_digest(secret_key) else {
            return;
        };
        for key in [known_key(&digest), kept_monitor_key(&digest)] {
            if let Err(error) = self.cache.delete(&key).await {
                tracing::debug!(%error, "Could not forget an incoming request monitor's key in the cache.");
            }
        }
    }
}

/// Tells the endpoint, through `cache`, that a save made `given` a monitor's key and took back
/// `taken_back`, so that it decides on the very next request itself. Best effort, and never for
/// longer than [`TOLD_WITHIN`]: a cache that does not answer keeps no monitor from being saved.
/// The endpoint then hears of the new key with the next heartbeat check, and forgets an earlier
/// one as it finds no monitor for it.
pub(crate) async fn tell_of_saved_keys(
    cache: Arc<dyn CacheBackend>,
    given: Option<&str>,
    taken_back: &[String],
) {
    let keys = KnownKeys::new(cache);
    let telling = async {
        if let Some(given) = given {
            keys.remember(&[given]).await;
        }
        // The same key saved again, in capitals or not, is still a monitor's.
        let given = given.and_then(key_digest);
        for key in taken_back {
            if key_digest(key) != given {
                keys.forget(key).await;
            }
        }
    };
    if tokio::time::timeout(TOLD_WITHIN, telling).await.is_err() {
        tracing::warn!(
            "The cache did not answer in time, so the ingest endpoint was not told which keys of Incoming Request monitors are new or gone. It finds out by itself within a minute."
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ou_cache::testing::{each_server_cache, ValkeyAway};
    use ou_cache::CacheError;
    use std::future::pending;
    use tokio::time::Instant;
    use uuid::Uuid;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    fn a_key() -> String {
        Uuid::new_v4().to_string()
    }

    /// Whether the endpoint knows `key`, and whether it keeps a monitor for it.
    async fn at_the_endpoint(cache: &dyn CacheBackend, key: &str) -> TestResult<(bool, bool)> {
        let digest = key_digest(key).ok_or("an empty key")?;
        let known = cache.get(&known_key(&digest)).await?;
        let monitor = cache.get(&kept_monitor_key(&digest)).await?;
        Ok((known.is_some(), monitor.is_some()))
    }

    #[tokio::test]
    async fn the_endpoint_knows_a_saved_key_until_it_is_taken_back() -> TestResult {
        for cache in each_server_cache().await? {
            let cache: Arc<dyn CacheBackend> = cache;
            let (first, second) = (a_key(), a_key());
            let taken_back = [first.clone()];
            tell_of_saved_keys(cache.clone(), Some(&first), &[]).await;
            assert_eq!(
                at_the_endpoint(cache.as_ref(), &first).await?,
                (true, false)
            );

            // The endpoint keeps the monitor it finds. The same key saved again leaves it there.
            let digest = key_digest(&first).ok_or("an empty key")?;
            let monitor = format!("{}:{}", Uuid::new_v4(), Uuid::new_v4());
            cache
                .set(&kept_monitor_key(&digest), monitor, MONITOR_SECRET_KEY_TTL)
                .await?;
            let in_capitals = first.to_uppercase();
            tell_of_saved_keys(cache.clone(), Some(&in_capitals), &taken_back).await;
            assert_eq!(at_the_endpoint(cache.as_ref(), &first).await?, (true, true));

            tell_of_saved_keys(cache.clone(), Some(&second), &taken_back).await;
            assert_eq!(
                at_the_endpoint(cache.as_ref(), &first).await?,
                (false, false)
            );
            assert_eq!(
                at_the_endpoint(cache.as_ref(), &second).await?,
                (true, false)
            );

            let taken_back = [second.clone()];
            tell_of_saved_keys(cache.clone(), None, &taken_back).await;
            assert_eq!(
                at_the_endpoint(cache.as_ref(), &second).await?,
                (false, false)
            );
        }
        Ok(())
    }

    /// A cache whose answers never come.
    struct Silent;

    #[async_trait]
    impl CacheBackend for Silent {
        async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
            pending().await
        }

        async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
            pending().await
        }

        async fn delete(&self, _key: &str) -> Result<(), CacheError> {
            pending().await
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_save_waits_two_seconds_at_most_for_a_cache_that_does_not_answer() {
        let (given, taken_back) = (a_key(), [a_key(), a_key(), a_key()]);
        let caches: [(Arc<dyn CacheBackend>, Duration); 2] = [
            (Arc::new(ValkeyAway), Duration::ZERO),
            (Arc::new(Silent), Duration::from_secs(2)),
        ];
        for (cache, waits) in caches {
            let started = Instant::now();
            tell_of_saved_keys(cache, Some(&given), &taken_back).await;
            assert_eq!(started.elapsed(), waits);
        }
    }
}
