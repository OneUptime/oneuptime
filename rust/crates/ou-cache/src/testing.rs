//! The caches a server can have, for the tests of this crate and of those above it (enable the
//! `testing` feature in `[dev-dependencies]`). A test of what uses the server's cache runs on
//! [each of them](each_server_cache): a server without Valkey does what one with it does.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use fred::types::Value;
use ou_testkit::{service_url, TestkitError, VALKEY_URL_VAR};
use tokio::sync::mpsc::Receiver;

use crate::{
    AtomicCacheBackend, AttemptPace, CacheBackend, CacheError, CacheScript, CacheStructures,
    DistributedLock, FailedSignInBound, FailedSignInCount, KeptSets, LocalCacheBackend, LockLease,
    PacedAttempt, PubSubBackend, ServerCache, ValkeyCacheBackend,
};

/// Why a cache could not be set up.
#[derive(Debug, thiserror::Error)]
pub enum TestingError {
    /// The test server could not be found.
    #[error("test server: {0}")]
    Testkit(#[from] TestkitError),
    /// Valkey refused the connection.
    #[error("Valkey: {0}")]
    Cache(#[from] CacheError),
}

/// The server's own process, and Valkey where `OU_TEST_VALKEY_URL` names one.
///
/// # Errors
///
/// `OU_TEST_REQUIRE_SERVICES=1` asks for a Valkey and none is named, or it does not answer.
pub async fn each_server_cache() -> Result<Vec<Arc<dyn ServerCache>>, TestingError> {
    let mut caches: Vec<Arc<dyn ServerCache>> = vec![Arc::new(LocalCacheBackend::new(10_000))];
    if let Some(url) = service_url(VALKEY_URL_VAR)? {
        caches.push(Arc::new(ValkeyCacheBackend::connect(&url).await?));
    }
    Ok(caches)
}

/// A second cache can stand for the database in which a server without Valkey keeps some of its
/// values ([`LocalCacheBackend::keeping_in`]).
#[async_trait]
impl KeptSets for LocalCacheBackend {
    async fn add_members(
        &self,
        key: &str,
        members: &[String],
        ttl: Duration,
    ) -> Result<(), CacheError> {
        self.set_add_all_with_expiry(key, members, ttl).await
    }

    async fn has_member(&self, key: &str, member: &str) -> Result<bool, CacheError> {
        self.set_contains(key, member).await
    }

    async fn remove_members(&self, key: &str, members: &[String]) -> Result<(), CacheError> {
        self.set_remove(key, members).await
    }

    async fn members(&self, key: &str) -> Result<Vec<String>, CacheError> {
        self.set_members(key).await
    }
}

/// A Valkey that is set up and does not answer.
#[derive(Debug, Clone, Copy, Default)]
pub struct ValkeyAway;

fn away<T>() -> Result<T, CacheError> {
    Err(CacheError::Away("it does not answer".to_string()))
}

#[async_trait]
impl CacheBackend for ValkeyAway {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        away()
    }

    async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
        away()
    }

    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        away()
    }

    async fn run_script(
        &self,
        _script: &CacheScript,
        _keys: Vec<String>,
        _args: Vec<String>,
    ) -> Result<Value, CacheError> {
        away()
    }
}

#[async_trait]
impl AtomicCacheBackend for ValkeyAway {
    async fn set_if_absent(
        &self,
        _key: &str,
        _value: String,
        _ttl: Duration,
    ) -> Result<bool, CacheError> {
        away()
    }

    async fn take(&self, _key: &str) -> Result<Option<String>, CacheError> {
        away()
    }

    async fn delete_if_value(&self, _key: &str, _expected: &str) -> Result<bool, CacheError> {
        away()
    }

    async fn increment_by_with_expiry(
        &self,
        _key: &str,
        _delta: u64,
        _ttl: Duration,
    ) -> Result<u64, CacheError> {
        away()
    }

    async fn increment_if_below(
        &self,
        _key: &str,
        _by: u64,
        _limit: u64,
        _ttl: Duration,
    ) -> Result<Option<u64>, CacheError> {
        away()
    }

    async fn increment_if_exists(&self, _key: &str) -> Result<Option<u64>, CacheError> {
        away()
    }

    async fn set_if_changed(
        &self,
        _key: &str,
        _value: String,
        _ttl: Duration,
    ) -> Result<bool, CacheError> {
        away()
    }

    async fn start_paced_attempt(
        &self,
        _key: &str,
        _now_ms: i64,
        _pace: &AttemptPace,
    ) -> Result<PacedAttempt, CacheError> {
        away()
    }

    async fn count_failed_sign_in(
        &self,
        _key: &str,
        _now_ms: i64,
        _bound: &FailedSignInBound,
    ) -> Result<FailedSignInCount, CacheError> {
        away()
    }
}

#[async_trait]
impl DistributedLock for ValkeyAway {
    async fn acquire(&self, _key: &str, _ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        away()
    }

    async fn release(&self, _lease: &LockLease) -> Result<bool, CacheError> {
        away()
    }

    async fn extend(&self, _lease: &LockLease, _ttl: Duration) -> Result<bool, CacheError> {
        away()
    }

    fn supports_extend(&self) -> bool {
        true
    }
}

#[async_trait]
impl PubSubBackend for ValkeyAway {
    async fn publish(&self, _channel: &str, _payload: String) -> Result<(), CacheError> {
        away()
    }

    async fn subscribe(&self, _channel: &str) -> Result<Receiver<String>, CacheError> {
        away()
    }
}
