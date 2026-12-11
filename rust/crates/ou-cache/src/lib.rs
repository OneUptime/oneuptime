//! Unified `Cache`, `DistributedLock`, and `PubSub` traits with two backends:
//! - Single-node default: in-process `moka` cache + in-process lease lock +
//!   Tokio broadcast channels (**zero Valkey required**).
//! - Multi-replica HA mode: Valkey/Redis via `fred` (auto-enabled when
//!   `VALKEY_HOST` or `REDIS_HOST` is configured).

use async_trait::async_trait;
use fred::prelude::*;
use moka::future::Cache;
use ou_config::EnvSource;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::broadcast;
use uuid::Uuid;

/// Cache, lock, and pub/sub errors.
#[derive(Debug, Error)]
pub enum CacheError {
    /// Connection or command execution error on the cache backend.
    #[error("cache backend error: {0}")]
    Backend(String),
}

/// Active cache backend mode resolved from environment configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheMode {
    /// Single-node in-process `moka` + Tokio broadcast (zero Valkey required).
    InProcess {
        /// Maximum number of cached entries.
        max_capacity: u64,
    },
    /// Multi-replica HA Valkey/Redis endpoint (`redis://...` or `rediss://...`).
    Valkey {
        /// Connection URL.
        url: String,
    },
}

impl CacheMode {
    /// Auto-selects `Valkey` when `VALKEY_HOST` or `REDIS_HOST` is set, otherwise `InProcess`.
    pub fn from_env(env: &EnvSource) -> Self {
        let host = env
            .get_non_empty("VALKEY_HOST")
            .or_else(|| env.get_non_empty("REDIS_HOST"));
        if let Some(h) = host {
            let mut warnings = Vec::new();
            let port = if env.get_non_empty("VALKEY_PORT").is_some() {
                env.parse_port("VALKEY_PORT", 6379, &mut warnings)
            } else {
                env.parse_port("REDIS_PORT", 6379, &mut warnings)
            };
            let password = env
                .get_non_empty("VALKEY_PASSWORD")
                .or_else(|| env.get_non_empty("REDIS_PASSWORD"));
            let tls = env.parse_bool("VALKEY_TLS", false, false, &mut warnings)
                || env.parse_bool("REDIS_TLS", false, false, &mut warnings);
            let scheme = if tls { "rediss" } else { "redis" };
            let url = match password {
                Some(pw) => format!("{scheme}://:{pw}@{h}:{port}"),
                None => format!("{scheme}://{h}:{port}"),
            };
            Self::Valkey { url }
        } else {
            Self::InProcess {
                max_capacity: 100_000,
            }
        }
    }
}

/// Asynchronous key-value cache interface.
#[async_trait]
pub trait CacheBackend: Send + Sync {
    /// Fetches a UTF-8 value by `key`.
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError>;
    /// Stores `value` under `key` with a TTL.
    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError>;
    /// Deletes `key`.
    async fn delete(&self, key: &str) -> Result<(), CacheError>;
}

/// Lease token returned by `DistributedLock::acquire`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockLease {
    /// Locked resource key.
    pub key: String,
    /// Unique owner token required to safely release the lock.
    pub token: String,
}

/// Asynchronous distributed lock interface.
#[async_trait]
pub trait DistributedLock: Send + Sync {
    /// Attempts to acquire an exclusive lease on `key` for `ttl`.
    async fn acquire(&self, key: &str, ttl: Duration) -> Result<Option<LockLease>, CacheError>;
    /// Releases `lease` only if the stored token still matches.
    async fn release(&self, lease: &LockLease) -> Result<bool, CacheError>;
}

/// Asynchronous publish/subscribe messaging interface.
#[async_trait]
pub trait PubSubBackend: Send + Sync {
    /// Publishes `payload` to `channel`.
    async fn publish(&self, channel: &str, payload: String) -> Result<(), CacheError>;
    /// Subscribes to `channel`, returning a Tokio mpsc receiver of messages.
    async fn subscribe(
        &self,
        channel: &str,
    ) -> Result<tokio::sync::mpsc::Receiver<String>, CacheError>;
}

// ============================================================================
// Single-Node Default: In-Process `moka` + Tokio Broadcast (Zero Valkey)
// ============================================================================

#[derive(Debug, Clone)]
struct TimedEntry {
    value: String,
    expires_at: Instant,
}

#[derive(Debug, Clone)]
struct LocalLockEntry {
    token: String,
    expires_at: Instant,
}

/// Single-node in-process cache, lock manager, and broadcast pub/sub backend.
#[derive(Clone)]
pub struct LocalCacheBackend {
    cache: Cache<String, TimedEntry>,
    locks: Arc<Mutex<HashMap<String, LocalLockEntry>>>,
    channels: Arc<Mutex<HashMap<String, broadcast::Sender<String>>>>,
}

impl std::fmt::Debug for LocalCacheBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalCacheBackend")
            .field("entry_count", &self.cache.entry_count())
            .finish()
    }
}

impl LocalCacheBackend {
    /// Creates a new in-process backend with `max_capacity` entries.
    pub fn new(max_capacity: u64) -> Self {
        Self {
            cache: Cache::builder().max_capacity(max_capacity).build(),
            locks: Arc::new(Mutex::new(HashMap::new())),
            channels: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

#[async_trait]
impl CacheBackend for LocalCacheBackend {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        let Some(entry) = self.cache.get(key).await else {
            return Ok(None);
        };
        if Instant::now() >= entry.expires_at {
            self.cache.invalidate(key).await;
            return Ok(None);
        }
        Ok(Some(entry.value))
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        let entry = TimedEntry {
            value,
            expires_at: Instant::now() + ttl,
        };
        self.cache.insert(key.to_string(), entry).await;
        Ok(())
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.cache.invalidate(key).await;
        Ok(())
    }
}

#[async_trait]
impl DistributedLock for LocalCacheBackend {
    async fn acquire(&self, key: &str, ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        let mut guard = self.locks.lock();
        let now = Instant::now();
        if let Some(existing) = guard.get(key) {
            if now < existing.expires_at {
                return Ok(None);
            }
        }
        let token = Uuid::new_v4().to_string();
        guard.insert(
            key.to_string(),
            LocalLockEntry {
                token: token.clone(),
                expires_at: now + ttl,
            },
        );
        Ok(Some(LockLease {
            key: key.to_string(),
            token,
        }))
    }

    async fn release(&self, lease: &LockLease) -> Result<bool, CacheError> {
        let mut guard = self.locks.lock();
        if let Some(existing) = guard.get(&lease.key) {
            if existing.token == lease.token {
                guard.remove(&lease.key);
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[async_trait]
impl PubSubBackend for LocalCacheBackend {
    async fn publish(&self, channel: &str, payload: String) -> Result<(), CacheError> {
        let sender = {
            let mut guard = self.channels.lock();
            guard
                .entry(channel.to_string())
                .or_insert_with(|| broadcast::channel(256).0)
                .clone()
        };
        let _ = sender.send(payload);
        Ok(())
    }

    async fn subscribe(
        &self,
        channel: &str,
    ) -> Result<tokio::sync::mpsc::Receiver<String>, CacheError> {
        let mut rx = {
            let mut guard = self.channels.lock();
            guard
                .entry(channel.to_string())
                .or_insert_with(|| broadcast::channel(256).0)
                .subscribe()
        };
        let (tx, mpsc_rx) = tokio::sync::mpsc::channel(256);
        tokio::spawn(async move {
            while let Ok(msg) = rx.recv().await {
                if tx.send(msg).await.is_err() {
                    break;
                }
            }
        });
        Ok(mpsc_rx)
    }
}

// ============================================================================
// Multi-Replica HA Backend: Valkey / Redis via `fred`
// ============================================================================

const RELEASE_LOCK_LUA: &str =
    "if redis.call('get', KEYS[1]) == ARGV[1] then return redis.call('del', KEYS[1]) else return 0 end";

/// Multi-replica Valkey/Redis implementation using `fred`.
#[derive(Clone)]
pub struct ValkeyCacheBackend {
    client: Client,
    subscriber: Client,
}

impl std::fmt::Debug for ValkeyCacheBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ValkeyCacheBackend")
            .field("id", &self.client.id())
            .finish()
    }
}

impl ValkeyCacheBackend {
    /// Connects to Valkey/Redis at `url` (e.g. `redis://127.0.0.1:6379`).
    pub async fn connect(url: &str) -> Result<Self, CacheError> {
        let config = Config::from_url(url).map_err(|e| CacheError::Backend(e.to_string()))?;
        let client = Builder::from_config(config.clone())
            .build()
            .map_err(|e| CacheError::Backend(e.to_string()))?;
        client
            .init()
            .await
            .map_err(|e| CacheError::Backend(e.to_string()))?;

        let subscriber = Builder::from_config(config)
            .build()
            .map_err(|e| CacheError::Backend(e.to_string()))?;
        subscriber
            .init()
            .await
            .map_err(|e| CacheError::Backend(e.to_string()))?;

        Ok(Self { client, subscriber })
    }
}

#[async_trait]
impl CacheBackend for ValkeyCacheBackend {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        self.client
            .get(key)
            .await
            .map_err(|e| CacheError::Backend(e.to_string()))
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        let px = i64::try_from(ttl.as_millis().max(1)).unwrap_or(i64::MAX);
        let _: () = self
            .client
            .set(key, value, Some(Expiration::PX(px)), None, false)
            .await
            .map_err(|e| CacheError::Backend(e.to_string()))?;
        Ok(())
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        let _: i64 = self
            .client
            .del(key)
            .await
            .map_err(|e| CacheError::Backend(e.to_string()))?;
        Ok(())
    }
}

#[async_trait]
impl DistributedLock for ValkeyCacheBackend {
    async fn acquire(&self, key: &str, ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        let token = Uuid::new_v4().to_string();
        let px = i64::try_from(ttl.as_millis().max(1)).unwrap_or(i64::MAX);
        let acquired: Option<String> = self
            .client
            .set(
                key,
                token.as_str(),
                Some(Expiration::PX(px)),
                Some(SetOptions::NX),
                false,
            )
            .await
            .map_err(|e| CacheError::Backend(e.to_string()))?;
        if acquired.is_some() {
            Ok(Some(LockLease {
                key: key.to_string(),
                token,
            }))
        } else {
            Ok(None)
        }
    }

    async fn release(&self, lease: &LockLease) -> Result<bool, CacheError> {
        let deleted: i64 = self
            .client
            .eval(
                RELEASE_LOCK_LUA,
                vec![lease.key.as_str()],
                vec![lease.token.as_str()],
            )
            .await
            .map_err(|e| CacheError::Backend(e.to_string()))?;
        Ok(deleted == 1)
    }
}

#[async_trait]
impl PubSubBackend for ValkeyCacheBackend {
    async fn publish(&self, channel: &str, payload: String) -> Result<(), CacheError> {
        let _: i64 = self
            .client
            .publish(channel, payload)
            .await
            .map_err(|e| CacheError::Backend(e.to_string()))?;
        Ok(())
    }

    async fn subscribe(
        &self,
        channel: &str,
    ) -> Result<tokio::sync::mpsc::Receiver<String>, CacheError> {
        let mut msg_rx = self.subscriber.message_rx();
        let target = channel.to_string();
        self.subscriber
            .subscribe(channel)
            .await
            .map_err(|e| CacheError::Backend(e.to_string()))?;
        let (tx, mpsc_rx) = tokio::sync::mpsc::channel(256);
        tokio::spawn(async move {
            while let Ok(message) = msg_rx.recv().await {
                if message.channel == target.as_str() {
                    if let Some(text) = message.value.as_string() {
                        if tx.send(text).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Ok(mpsc_rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_mode_auto_detects_in_process_vs_valkey() {
        assert_eq!(
            CacheMode::from_env(&EnvSource::new()),
            CacheMode::InProcess {
                max_capacity: 100_000
            }
        );
        assert_eq!(
            CacheMode::from_env(&EnvSource::from_pairs([
                ("REDIS_HOST", "valkey.local"),
                ("REDIS_PORT", "6380"),
            ])),
            CacheMode::Valkey {
                url: "redis://valkey.local:6380".to_string()
            }
        );
        assert_eq!(
            CacheMode::from_env(&EnvSource::from_pairs([
                ("VALKEY_HOST", "valkey.prod"),
                ("VALKEY_PORT", "6379"),
                ("VALKEY_PASSWORD", "pw"),
                ("VALKEY_TLS", "true"),
            ])),
            CacheMode::Valkey {
                url: "rediss://:pw@valkey.prod:6379".to_string()
            }
        );
    }

    #[tokio::test]
    async fn local_cache_lock_and_pubsub_work_with_zero_valkey(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let backend = LocalCacheBackend::new(100);
        let _ = format!("{backend:?}");

        // Cache set / get / ttl expiry / delete
        assert_eq!(backend.get("missing").await?, None);
        backend
            .set("k1", "v1".to_string(), Duration::from_secs(10))
            .await?;
        assert_eq!(backend.get("k1").await?, Some("v1".to_string()));
        backend.delete("k1").await?;
        assert_eq!(backend.get("k1").await?, None);

        backend
            .set("short", "bye".to_string(), Duration::from_millis(15))
            .await?;
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert_eq!(backend.get("short").await?, None);

        // Distributed lock acquire / contention / wrong-token / expiry / release
        let lease = backend
            .acquire("job-1", Duration::from_millis(40))
            .await?
            .ok_or("expected lock")?;
        assert!(backend
            .acquire("job-1", Duration::from_secs(1))
            .await?
            .is_none());
        assert!(
            !backend
                .release(&LockLease {
                    key: "job-1".to_string(),
                    token: "wrong-token".to_string()
                })
                .await?
        );
        assert!(backend.release(&lease).await?);
        assert!(!backend.release(&lease).await?);

        // Expired lease can be re-acquired
        let _exp = backend.acquire("job-2", Duration::from_millis(15)).await?;
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert!(backend
            .acquire("job-2", Duration::from_secs(1))
            .await?
            .is_some());

        // PubSub publish & subscribe
        let mut rx = backend.subscribe("events").await?;
        backend.publish("events", "incident:1".to_string()).await?;
        let received = tokio::time::timeout(Duration::from_secs(1), rx.recv()).await?;
        assert_eq!(received.as_deref(), Some("incident:1"));
        drop(rx);
        backend.publish("events", "after-drop".to_string()).await?;

        // Invalid Valkey URL fails cleanly
        assert!(ValkeyCacheBackend::connect("not-a-redis-url")
            .await
            .is_err());

        Ok(())
    }

    #[tokio::test]
    async fn valkey_integration_when_env_configured() -> Result<(), Box<dyn std::error::Error>> {
        let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") else {
            return Ok(());
        };
        let prefix = format!("ou-cache-test-{}", Uuid::new_v4());
        let valkey = ValkeyCacheBackend::connect(&url).await?;
        let _ = format!("{valkey:?}");

        let k = format!("{prefix}:key");
        valkey
            .set(&k, "hello".to_string(), Duration::from_secs(30))
            .await?;
        assert_eq!(valkey.get(&k).await?, Some("hello".to_string()));
        valkey.delete(&k).await?;
        assert_eq!(valkey.get(&k).await?, None);

        let lock_key = format!("{prefix}:lock");
        let lease = valkey
            .acquire(&lock_key, Duration::from_secs(10))
            .await?
            .ok_or("expected valkey lock")?;
        assert!(valkey
            .acquire(&lock_key, Duration::from_secs(10))
            .await?
            .is_none());
        assert!(valkey.release(&lease).await?);

        let chan = format!("{prefix}:chan");
        let mut rx = valkey.subscribe(&chan).await?;
        tokio::time::sleep(Duration::from_millis(50)).await;
        valkey.publish(&chan, "msg-1".to_string()).await?;
        let got = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await?;
        assert_eq!(got.as_deref(), Some("msg-1"));
        Ok(())
    }
}
