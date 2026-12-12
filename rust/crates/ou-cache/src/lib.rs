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

impl From<fred::error::Error> for CacheError {
    fn from(err: fred::error::Error) -> Self {
        Self::Backend(err.to_string())
    }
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

/// The next message `source` holds, skipping past any a slow subscriber fell behind on:
/// a burst larger than the buffers loses its oldest messages, never the subscription.
/// `None` once no publisher is left.
async fn next_message<T: Clone>(source: &mut broadcast::Receiver<T>) -> Option<T> {
    loop {
        match source.recv().await {
            Ok(message) => return Some(message),
            Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => return None,
        }
    }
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
            while let Some(msg) = next_message(&mut rx).await {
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
        let config = Config::from_url(url)?;
        let client = Builder::from_config(config.clone()).build()?;
        client.init().await?;
        let subscriber = Builder::from_config(config).build()?;
        subscriber.init().await?;
        Ok(Self { client, subscriber })
    }
}

#[async_trait]
impl CacheBackend for ValkeyCacheBackend {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        Ok(self.client.get(key).await?)
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        let px = i64::try_from(ttl.as_millis().max(1)).unwrap_or(i64::MAX);
        let _: () = self
            .client
            .set(key, value, Some(Expiration::PX(px)), None, false)
            .await?;
        Ok(())
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        let _: i64 = self.client.del(key).await?;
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
            .await?;
        Ok(acquired.map(|_| LockLease {
            key: key.to_string(),
            token,
        }))
    }

    async fn release(&self, lease: &LockLease) -> Result<bool, CacheError> {
        let deleted: i64 = self
            .client
            .eval(
                RELEASE_LOCK_LUA,
                vec![lease.key.as_str()],
                vec![lease.token.as_str()],
            )
            .await?;
        Ok(deleted == 1)
    }
}

#[async_trait]
impl PubSubBackend for ValkeyCacheBackend {
    async fn publish(&self, channel: &str, payload: String) -> Result<(), CacheError> {
        let _: i64 = self.client.publish(channel, payload).await?;
        Ok(())
    }

    async fn subscribe(
        &self,
        channel: &str,
    ) -> Result<tokio::sync::mpsc::Receiver<String>, CacheError> {
        let mut msg_rx = self.subscriber.message_rx();
        let target = channel.to_string();
        self.subscriber.subscribe(channel).await?;
        let (tx, mpsc_rx) = tokio::sync::mpsc::channel(256);
        tokio::spawn(async move {
            while let Some(message) = next_message(&mut msg_rx).await {
                if message.channel != target.as_str() {
                    continue;
                }
                // Another client may publish bytes that are not text: skip them.
                let Some(text) = message.value.as_string() else {
                    continue;
                };
                if tx.send(text).await.is_err() {
                    break;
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
}
