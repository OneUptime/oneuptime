//! What a cache reads and writes in another store than its own, by the namespace of the key: what
//! may not be lost when the cache is.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use crate::{
    is_in_namespace, AtomicCacheBackend, CacheBackend, CacheError, CacheStructures, KeptSets,
    ValkeyCacheBackend,
};

/// Where a server keeps what the next one needs when this one is killed, or its Valkey is emptied.
pub trait KeptStore: CacheBackend + AtomicCacheBackend + KeptSets + std::fmt::Debug {}

impl<T: CacheBackend + AtomicCacheBackend + KeptSets + std::fmt::Debug> KeptStore for T {}

/// The keys of `namespaces` are in `store`, and never in the cache itself.
#[derive(Debug, Clone)]
pub(crate) struct KeptOutside {
    namespaces: &'static [&'static str],
    store: Arc<dyn KeptStore>,
}

impl KeptOutside {
    pub(crate) fn new(store: Arc<dyn KeptStore>, namespaces: &'static [&'static str]) -> Self {
        Self { namespaces, store }
    }

    /// The store, when the value of `key` is there.
    pub(crate) fn of(&self, key: &str) -> Option<&dyn KeptStore> {
        let is_kept = self
            .namespaces
            .iter()
            .any(|namespace| is_in_namespace(key, namespace));
        is_kept.then(|| self.store.as_ref())
    }

    /// An error when one of `keys` is there: no script runs on it.
    pub(crate) fn refuse_script(&self, keys: &[String]) -> Result<(), CacheError> {
        match keys.iter().find(|key| self.of(key).is_some()) {
            Some(key) => Err(CacheError::Backend(format!(
                "{key} is kept outside the cache, where no script runs"
            ))),
            None => Ok(()),
        }
    }
}

/// A Valkey keeps a whole set until the time of the member that was added last is over.
#[async_trait]
impl KeptSets for ValkeyCacheBackend {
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
