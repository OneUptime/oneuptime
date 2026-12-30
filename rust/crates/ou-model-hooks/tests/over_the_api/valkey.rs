//! The cache the hooks and the resolver share, as servers share Valkey: there, or away.

use async_trait::async_trait;
use ou_cache::{
    AtomicCacheBackend, CacheBackend, CacheError, DistributedLock, LocalCacheBackend, LockLease,
    PubSubBackend,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::mpsc::Receiver;

pub struct Valkey {
    kept: LocalCacheBackend,
    is_away: AtomicBool,
}

impl Valkey {
    pub fn new() -> Self {
        Self {
            kept: LocalCacheBackend::new(10_000),
            is_away: AtomicBool::new(false),
        }
    }

    /// From now on it answers nobody, or everybody again.
    pub fn set_away(&self, is_away: bool) {
        self.is_away.store(is_away, Ordering::SeqCst);
    }

    fn reached(&self) -> Result<&LocalCacheBackend, CacheError> {
        if self.is_away.load(Ordering::SeqCst) {
            return Err(CacheError::Away("it is not connected".to_string()));
        }
        Ok(&self.kept)
    }
}

#[async_trait]
impl CacheBackend for Valkey {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        self.reached()?.get(key).await
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        self.reached()?.set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.reached()?.delete(key).await
    }
}

#[async_trait]
impl AtomicCacheBackend for Valkey {
    async fn set_if_absent(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<bool, CacheError> {
        self.reached()?.set_if_absent(key, value, ttl).await
    }

    async fn take(&self, key: &str) -> Result<Option<String>, CacheError> {
        self.reached()?.take(key).await
    }

    async fn delete_if_value(&self, key: &str, expected: &str) -> Result<bool, CacheError> {
        self.reached()?.delete_if_value(key, expected).await
    }

    async fn increment_if_below(
        &self,
        key: &str,
        by: u64,
        limit: u64,
        ttl: Duration,
    ) -> Result<Option<u64>, CacheError> {
        self.reached()?
            .increment_if_below(key, by, limit, ttl)
            .await
    }
}

#[async_trait]
impl DistributedLock for Valkey {
    async fn acquire(&self, key: &str, ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        self.reached()?.acquire(key, ttl).await
    }

    async fn release(&self, lease: &LockLease) -> Result<bool, CacheError> {
        self.reached()?.release(lease).await
    }
}

#[async_trait]
impl PubSubBackend for Valkey {
    async fn publish(&self, channel: &str, payload: String) -> Result<(), CacheError> {
        self.reached()?.publish(channel, payload).await
    }

    async fn subscribe(&self, channel: &str) -> Result<Receiver<String>, CacheError> {
        self.reached()?.subscribe(channel).await
    }
}
