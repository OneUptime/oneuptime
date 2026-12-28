//! Persistence and distributed per-project mutation locking for MCP closed-loop agent event
//! webhook subscriptions (`#16115`).

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ou_cache::{AtomicCacheBackend, CacheBackend};
use parking_lot::{Mutex, RwLock};
use uuid::Uuid;

use super::{
    webhook_dedupe_cache_key, webhook_store_cache_key, WebhookRegistrationError,
    AGENT_WEBHOOK_STORE_NAMESPACE, AGENT_WEBHOOK_STORE_TTL_SECONDS, MAX_IN_MEMORY_DEDUPE_KEYS,
    WEBHOOK_MUTATION_LOCK_ATTEMPTS, WEBHOOK_MUTATION_LOCK_RETRY_MS,
    WEBHOOK_MUTATION_LOCK_TTL_SECONDS,
};
use crate::closed_loop_events::AgentEventWebhookSubscription;

/// Persistence interface for agent event webhook subscriptions and 24h delivery dedup keys.
#[async_trait]
pub trait AgentEventWebhookStore: Send + Sync {
    /// Lists persisted subscriptions for `project_id`.
    async fn list_by_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<AgentEventWebhookSubscription>, String>;

    /// Replaces the full subscription list for `project_id` (deleting the key when empty).
    async fn save_for_project(
        &self,
        project_id: &str,
        subscriptions: &[AgentEventWebhookSubscription],
    ) -> Result<(), String>;

    /// Atomically claims `(subscriptionId:eventId)` for `ttl` (`SET NX`); returns `true` for
    /// the first caller and `false` for duplicates.
    async fn claim_delivery_dedupe_key(
        &self,
        dedupe_key: &str,
        ttl: Duration,
    ) -> Result<bool, String>;

    /// Atomically checks the per-project cap and appends `subscription` (`#16115`).
    async fn add_subscription(
        &self,
        project_id: &str,
        subscription: AgentEventWebhookSubscription,
        max_per_project: usize,
    ) -> Result<(), WebhookRegistrationError> {
        let mut existing = self
            .list_by_project(project_id)
            .await
            .map_err(WebhookRegistrationError::Store)?;
        if existing.len() >= max_per_project {
            return Err(WebhookRegistrationError::BadData(format!(
                "Maximum agent event webhook subscriptions ({max_per_project}) reached for this project."
            )));
        }
        existing.push(subscription);
        self.save_for_project(project_id, &existing)
            .await
            .map_err(WebhookRegistrationError::Store)
    }

    /// Atomically removes `subscription_id` from `project_id`, returning `true` if deleted (`#16115`).
    async fn remove_subscription(
        &self,
        project_id: &str,
        subscription_id: &str,
    ) -> Result<bool, String> {
        let existing = self.list_by_project(project_id).await?;
        let remaining: Vec<AgentEventWebhookSubscription> = existing
            .iter()
            .filter(|sub| sub.id != subscription_id)
            .cloned()
            .collect();
        if remaining.len() == existing.len() {
            return Ok(false);
        }
        self.save_for_project(project_id, &remaining).await?;
        Ok(true)
    }
}

/// Default [`AgentEventWebhookStore`] backed by `CacheBackend` / `AtomicCacheBackend`
/// (Valkey in multi-replica deployments) with a bounded in-memory fallback when no cache is set.
pub struct CacheAgentEventWebhookStore {
    cache: Option<Arc<dyn CacheBackend>>,
    atomic_cache: Option<Arc<dyn AtomicCacheBackend>>,
    project_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    memory_subscriptions: RwLock<HashMap<String, Vec<AgentEventWebhookSubscription>>>,
    memory_dedupe: Mutex<HashMap<String, Instant>>,
    memory_dedupe_order: Mutex<VecDeque<String>>,
}

impl std::fmt::Debug for CacheAgentEventWebhookStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CacheAgentEventWebhookStore")
            .field("has_cache", &self.cache.is_some())
            .field("has_atomic_cache", &self.atomic_cache.is_some())
            .finish()
    }
}

impl Default for CacheAgentEventWebhookStore {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl CacheAgentEventWebhookStore {
    /// Creates an in-memory-only store (for standalone single-process tests).
    pub fn in_memory() -> Self {
        Self {
            cache: None,
            atomic_cache: None,
            project_locks: Mutex::new(HashMap::new()),
            memory_subscriptions: RwLock::new(HashMap::new()),
            memory_dedupe: Mutex::new(HashMap::new()),
            memory_dedupe_order: Mutex::new(VecDeque::new()),
        }
    }

    /// Creates a store backed by `cache` (and optional `atomic_cache` for `SET NX` dedup).
    /// When `cache` is a `ValkeyCacheBackend`, its atomic `set_if_absent` is used automatically.
    pub fn with_cache(
        cache: Arc<dyn CacheBackend>,
        atomic_cache: Option<Arc<dyn AtomicCacheBackend>>,
    ) -> Self {
        Self {
            cache: Some(cache),
            atomic_cache,
            project_locks: Mutex::new(HashMap::new()),
            memory_subscriptions: RwLock::new(HashMap::new()),
            memory_dedupe: Mutex::new(HashMap::new()),
            memory_dedupe_order: Mutex::new(VecDeque::new()),
        }
    }

    fn local_project_lock(&self, project_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let key = project_id.trim().to_string();
        let mut locks = self.project_locks.lock();
        Arc::clone(
            locks
                .entry(key)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    async fn try_set_lock_if_absent(
        &self,
        lock_key: &str,
        token: &str,
        ttl: Duration,
    ) -> Result<Option<bool>, String> {
        if let Some(atomic) = &self.atomic_cache {
            return atomic
                .set_if_absent(lock_key, token.to_string(), ttl)
                .await
                .map(Some)
                .map_err(|err| format!("Failed to acquire webhook subscription lock: {err}"));
        }
        if let Some(valkey) = self.cache.as_ref().and_then(|c| c.as_valkey()) {
            return valkey
                .set_if_absent(lock_key, token.to_string(), ttl)
                .await
                .map(Some)
                .map_err(|err| {
                    format!("Failed to acquire webhook subscription lock in Valkey: {err}")
                });
        }
        Ok(None)
    }

    async fn acquire_distributed_lock(
        &self,
        project_id: &str,
    ) -> Result<Option<(String, String)>, String> {
        let lock_key = format!("{AGENT_WEBHOOK_STORE_NAMESPACE}-lock-{}", project_id.trim());
        let token = Uuid::new_v4().to_string();
        let ttl = Duration::from_secs(WEBHOOK_MUTATION_LOCK_TTL_SECONDS);
        for _ in 0..WEBHOOK_MUTATION_LOCK_ATTEMPTS {
            match self.try_set_lock_if_absent(&lock_key, &token, ttl).await? {
                None => return Ok(None),
                Some(true) => return Ok(Some((lock_key, token))),
                Some(false) => {
                    tokio::time::sleep(Duration::from_millis(WEBHOOK_MUTATION_LOCK_RETRY_MS)).await;
                }
            }
        }
        Err("Timed out acquiring webhook subscription lock; please retry.".to_string())
    }

    async fn release_distributed_lock(&self, lease: Option<(String, String)>) {
        let Some((lock_key, token)) = lease else {
            return;
        };
        let result = if let Some(atomic) = &self.atomic_cache {
            atomic.delete_if_value(&lock_key, &token).await
        } else if let Some(valkey) = self.cache.as_ref().and_then(|c| c.as_valkey()) {
            valkey.delete_if_value(&lock_key, &token).await
        } else {
            return;
        };
        if let Err(err) = result {
            tracing::warn!(
                lock_key = %lock_key,
                error = %err,
                "McpEventBroadcaster: failed to release distributed webhook lock"
            );
        }
    }

    fn claim_memory_dedupe(&self, dedupe_key: &str, ttl: Duration) -> bool {
        let now = Instant::now();
        let mut map = self.memory_dedupe.lock();
        let mut order = self.memory_dedupe_order.lock();
        if let Some(&expires_at) = map.get(dedupe_key) {
            if expires_at > now {
                return false;
            }
        }
        if map.len() >= MAX_IN_MEMORY_DEDUPE_KEYS {
            map.retain(|_, exp| *exp > now);
            order.retain(|k| map.contains_key(k));
            while map.len() >= MAX_IN_MEMORY_DEDUPE_KEYS {
                let Some(oldest) = order.pop_front() else {
                    break;
                };
                map.remove(&oldest);
            }
        }
        let effective_ttl = ttl.max(Duration::from_secs(1));
        map.insert(dedupe_key.to_string(), now + effective_ttl);
        order.push_back(dedupe_key.to_string());
        true
    }
}

#[async_trait]
impl AgentEventWebhookStore for CacheAgentEventWebhookStore {
    async fn list_by_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<AgentEventWebhookSubscription>, String> {
        let key = project_id.trim();
        if key.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(cache) = &self.cache {
            let cache_key = webhook_store_cache_key(key);
            let raw = match cache.get(&cache_key).await {
                Ok(raw) => raw,
                Err(err) if err.is_unreadable_sealed() => {
                    tracing::warn!(
                        project_id = %key,
                        cache_key = %cache_key,
                        error = %err,
                        "McpEventBroadcaster: stored webhook subscriptions cannot be decrypted with the current ENCRYPTION_SECRET; treating list as empty so it can be replaced"
                    );
                    return Ok(Vec::new());
                }
                Err(err) => {
                    return Err(format!(
                        "Failed to read webhook subscriptions from cache: {err}"
                    ));
                }
            };
            let Some(json_str) = raw else {
                return Ok(Vec::new());
            };
            let parsed = serde_json::from_str::<Vec<AgentEventWebhookSubscription>>(&json_str)
                .map_err(|err| {
                    tracing::error!(
                        project_id = %key,
                        cache_key = %cache_key,
                        error = %err,
                        "McpEventBroadcaster: corrupt webhook subscription JSON in cache"
                    );
                    format!(
                        "Corrupt webhook subscriptions stored in cache for project {key}: {err}"
                    )
                })?;
            return Ok(parsed);
        }
        Ok(self
            .memory_subscriptions
            .read()
            .get(key)
            .cloned()
            .unwrap_or_default())
    }

    async fn save_for_project(
        &self,
        project_id: &str,
        subscriptions: &[AgentEventWebhookSubscription],
    ) -> Result<(), String> {
        let key = project_id.trim();
        if key.is_empty() {
            return Ok(());
        }
        if let Some(cache) = &self.cache {
            let cache_key = webhook_store_cache_key(key);
            if subscriptions.is_empty() {
                cache
                    .delete(&cache_key)
                    .await
                    .map_err(|err| format!("Failed to delete empty webhook list: {err}"))?;
                return Ok(());
            }
            let payload = serde_json::to_string(subscriptions)
                .map_err(|err| format!("Failed to serialize webhook subscriptions: {err}"))?;
            cache
                .set(
                    &cache_key,
                    payload,
                    Duration::from_secs(AGENT_WEBHOOK_STORE_TTL_SECONDS),
                )
                .await
                .map_err(|err| format!("Failed to persist webhook subscriptions: {err}"))?;
            return Ok(());
        }
        let mut guard = self.memory_subscriptions.write();
        if subscriptions.is_empty() {
            guard.remove(key);
        } else {
            guard.insert(key.to_string(), subscriptions.to_vec());
        }
        Ok(())
    }

    async fn claim_delivery_dedupe_key(
        &self,
        dedupe_key: &str,
        ttl: Duration,
    ) -> Result<bool, String> {
        let effective_ttl = ttl.max(Duration::from_secs(1));
        let full_key = webhook_dedupe_cache_key(dedupe_key);
        if let Some(atomic) = &self.atomic_cache {
            return atomic
                .set_if_absent(&full_key, "1".to_string(), effective_ttl)
                .await
                .map_err(|err| format!("Failed to claim webhook dedupe key: {err}"));
        }
        if let Some(valkey) = self.cache.as_ref().and_then(|c| c.as_valkey()) {
            return valkey
                .set_if_absent(&full_key, "1".to_string(), effective_ttl)
                .await
                .map_err(|err| format!("Failed to claim webhook dedupe key in Valkey: {err}"));
        }
        Ok(self.claim_memory_dedupe(dedupe_key, effective_ttl))
    }

    async fn add_subscription(
        &self,
        project_id: &str,
        subscription: AgentEventWebhookSubscription,
        max_per_project: usize,
    ) -> Result<(), WebhookRegistrationError> {
        let local_lock = self.local_project_lock(project_id);
        let _local_guard = local_lock.lock().await;
        let lease = self
            .acquire_distributed_lock(project_id)
            .await
            .map_err(WebhookRegistrationError::Store)?;
        let res = async {
            let mut existing = self
                .list_by_project(project_id)
                .await
                .map_err(WebhookRegistrationError::Store)?;
            if existing.len() >= max_per_project {
                return Err(WebhookRegistrationError::BadData(format!(
                    "Maximum agent event webhook subscriptions ({max_per_project}) reached for this project."
                )));
            }
            existing.push(subscription);
            self.save_for_project(project_id, &existing)
                .await
                .map_err(WebhookRegistrationError::Store)
        }
        .await;
        self.release_distributed_lock(lease).await;
        res
    }

    async fn remove_subscription(
        &self,
        project_id: &str,
        subscription_id: &str,
    ) -> Result<bool, String> {
        let local_lock = self.local_project_lock(project_id);
        let _local_guard = local_lock.lock().await;
        let lease = self.acquire_distributed_lock(project_id).await?;
        let res = async {
            let existing = self.list_by_project(project_id).await?;
            let remaining: Vec<AgentEventWebhookSubscription> = existing
                .iter()
                .filter(|sub| sub.id != subscription_id)
                .cloned()
                .collect();
            if remaining.len() == existing.len() {
                return Ok(false);
            }
            self.save_for_project(project_id, &remaining).await?;
            Ok(true)
        }
        .await;
        self.release_distributed_lock(lease).await;
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::CacheError;

    struct SimpleMapStore {
        subs: RwLock<HashMap<String, Vec<AgentEventWebhookSubscription>>>,
    }

    #[async_trait]
    impl AgentEventWebhookStore for SimpleMapStore {
        async fn list_by_project(
            &self,
            project_id: &str,
        ) -> Result<Vec<AgentEventWebhookSubscription>, String> {
            Ok(self
                .subs
                .read()
                .get(project_id)
                .cloned()
                .unwrap_or_default())
        }
        async fn save_for_project(
            &self,
            project_id: &str,
            subscriptions: &[AgentEventWebhookSubscription],
        ) -> Result<(), String> {
            self.subs
                .write()
                .insert(project_id.to_string(), subscriptions.to_vec());
            Ok(())
        }
        async fn claim_delivery_dedupe_key(
            &self,
            _dedupe_key: &str,
            _ttl: Duration,
        ) -> Result<bool, String> {
            Ok(true)
        }
    }

    struct MockCache {
        fail_get: bool,
        fail_set: bool,
        fail_delete: bool,
        value: Mutex<Option<String>>,
    }

    #[async_trait]
    impl CacheBackend for MockCache {
        async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
            if self.fail_get {
                return Err(CacheError::Backend("get err".to_string()));
            }
            Ok(self.value.lock().clone())
        }
        async fn set(&self, _key: &str, value: String, _ttl: Duration) -> Result<(), CacheError> {
            if self.fail_set {
                return Err(CacheError::Backend("set err".to_string()));
            }
            *self.value.lock() = Some(value);
            Ok(())
        }
        async fn delete(&self, _key: &str) -> Result<(), CacheError> {
            if self.fail_delete {
                return Err(CacheError::Backend("del err".to_string()));
            }
            *self.value.lock() = None;
            Ok(())
        }
    }

    struct MockAtomic {
        always_contended: bool,
        fail_set_if_absent: bool,
        fail_delete_if_value: bool,
    }

    #[async_trait]
    impl AtomicCacheBackend for MockAtomic {
        async fn set_if_absent(
            &self,
            _key: &str,
            _value: String,
            _ttl: Duration,
        ) -> Result<bool, CacheError> {
            if self.fail_set_if_absent {
                return Err(CacheError::Backend("nx err".to_string()));
            }
            Ok(!self.always_contended)
        }
        async fn delete_if_value(&self, _key: &str, _expected: &str) -> Result<bool, CacheError> {
            if self.fail_delete_if_value {
                return Err(CacheError::Backend("unlock err".to_string()));
            }
            Ok(true)
        }
        async fn take(&self, _key: &str) -> Result<Option<String>, CacheError> {
            Ok(None)
        }
    }

    fn sub(id: &str) -> AgentEventWebhookSubscription {
        AgentEventWebhookSubscription {
            id: id.to_string(),
            project_id: "p1".to_string(),
            url: "https://example.com/hook".to_string(),
            secret: "s".repeat(20),
            event_types: Vec::new(),
            service_ids: None,
            code_repository_ids: None,
            enabled: true,
            created_at: "2026-12-21T00:00:00Z".to_string(),
        }
    }

    #[tokio::test]
    async fn webhook_store_trait_defaults_cache_errors_and_dedupe_eviction() {
        // Default trait add_subscription / remove_subscription
        let simple = SimpleMapStore {
            subs: RwLock::new(HashMap::new()),
        };
        assert!(simple.add_subscription("p1", sub("s1"), 1).await.is_ok());
        assert!(matches!(
            simple.add_subscription("p1", sub("s2"), 1).await,
            Err(WebhookRegistrationError::BadData(_))
        ));
        assert_eq!(simple.remove_subscription("p1", "missing").await, Ok(false));
        assert_eq!(simple.remove_subscription("p1", "s1").await, Ok(true));

        // CacheAgentEventWebhookStore Debug, Default, empty project_id, memory dedupe hit + eviction
        let mem = CacheAgentEventWebhookStore::default();
        assert!(format!("{mem:?}").contains("CacheAgentEventWebhookStore"));
        assert!(mem
            .list_by_project("  ")
            .await
            .unwrap_or_default()
            .is_empty());
        assert!(mem.save_for_project("  ", &[]).await.is_ok());
        assert!(mem
            .claim_delivery_dedupe_key("dup", Duration::from_secs(60))
            .await
            .unwrap_or(false));
        assert!(!mem
            .claim_delivery_dedupe_key("dup", Duration::from_secs(60))
            .await
            .unwrap_or(true));
        for i in 0..=MAX_IN_MEMORY_DEDUPE_KEYS {
            let _ = mem.claim_memory_dedupe(&format!("k-{i}"), Duration::from_secs(60));
        }
        assert!(mem.memory_dedupe.lock().len() <= MAX_IN_MEMORY_DEDUPE_KEYS);

        // Cache error branches: get error, corrupt JSON, delete error, set error, atomic lock error, unlock error
        let get_err = CacheAgentEventWebhookStore::with_cache(
            Arc::new(MockCache {
                fail_get: true,
                fail_set: false,
                fail_delete: false,
                value: Mutex::new(None),
            }),
            None,
        );
        assert!(get_err.list_by_project("p1").await.is_err());

        let corrupt = CacheAgentEventWebhookStore::with_cache(
            Arc::new(MockCache {
                fail_get: false,
                fail_set: false,
                fail_delete: false,
                value: Mutex::new(Some("{corrupt".to_string())),
            }),
            None,
        );
        assert!(corrupt.list_by_project("p1").await.is_err());

        let del_set_err = CacheAgentEventWebhookStore::with_cache(
            Arc::new(MockCache {
                fail_get: false,
                fail_set: true,
                fail_delete: true,
                value: Mutex::new(None),
            }),
            None,
        );
        assert!(del_set_err.save_for_project("p1", &[]).await.is_err());
        assert!(del_set_err
            .save_for_project("p1", &[sub("s1")])
            .await
            .is_err());

        let lock_err = CacheAgentEventWebhookStore::with_cache(
            Arc::new(MockCache {
                fail_get: false,
                fail_set: false,
                fail_delete: false,
                value: Mutex::new(None),
            }),
            Some(Arc::new(MockAtomic {
                always_contended: false,
                fail_set_if_absent: true,
                fail_delete_if_value: false,
            })),
        );
        assert!(lock_err.add_subscription("p1", sub("s1"), 5).await.is_err());
        assert!(lock_err
            .claim_delivery_dedupe_key("k1", Duration::from_secs(10))
            .await
            .is_err());

        let unlock_err = CacheAgentEventWebhookStore::with_cache(
            Arc::new(MockCache {
                fail_get: false,
                fail_set: false,
                fail_delete: false,
                value: Mutex::new(None),
            }),
            Some(Arc::new(MockAtomic {
                always_contended: false,
                fail_set_if_absent: false,
                fail_delete_if_value: true,
            })),
        );
        // Unlock failure logs warning but does not fail the save
        assert!(unlock_err
            .add_subscription("p1", sub("s1"), 5)
            .await
            .is_ok());

        let lock_timeout = CacheAgentEventWebhookStore::with_cache(
            Arc::new(MockCache {
                fail_get: false,
                fail_set: false,
                fail_delete: false,
                value: Mutex::new(None),
            }),
            Some(Arc::new(MockAtomic {
                always_contended: true,
                fail_set_if_absent: false,
                fail_delete_if_value: false,
            })),
        );
        assert!(matches!(
            lock_timeout.add_subscription("p1", sub("s1"), 5).await,
            Err(WebhookRegistrationError::Store(msg)) if msg.contains("Timed out")
        ));

        // Unreadable sealed value (encrypted with a rotated-out ENCRYPTION_SECRET) is treated
        // as empty with a warning so list/add/remove can recover and replace the entry.
        struct UnreadableSealedCache {
            value: Mutex<Option<String>>,
            unreadable: std::sync::atomic::AtomicBool,
        }
        #[async_trait]
        impl CacheBackend for UnreadableSealedCache {
            async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
                if self.unreadable.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(CacheError::Backend(format!(
                        "{key} {}",
                        ou_cache::UNREADABLE_SEALED_VALUE_REASON
                    )));
                }
                Ok(self.value.lock().clone())
            }
            async fn set(
                &self,
                _key: &str,
                value: String,
                _ttl: Duration,
            ) -> Result<(), CacheError> {
                self.unreadable
                    .store(false, std::sync::atomic::Ordering::SeqCst);
                *self.value.lock() = Some(value);
                Ok(())
            }
            async fn delete(&self, _key: &str) -> Result<(), CacheError> {
                self.unreadable
                    .store(false, std::sync::atomic::Ordering::SeqCst);
                *self.value.lock() = None;
                Ok(())
            }
        }
        let sealed_cache = Arc::new(UnreadableSealedCache {
            value: Mutex::new(None),
            unreadable: std::sync::atomic::AtomicBool::new(true),
        });
        let recoverable = CacheAgentEventWebhookStore::with_cache(sealed_cache, None);
        assert_eq!(recoverable.list_by_project("p1").await, Ok(Vec::new()));
        assert_eq!(
            recoverable.remove_subscription("p1", "old-id").await,
            Ok(false)
        );
        assert!(recoverable
            .add_subscription("p1", sub("s-new"), 5)
            .await
            .is_ok());
        assert_eq!(
            recoverable
                .list_by_project("p1")
                .await
                .unwrap_or_default()
                .len(),
            1
        );
    }
}
