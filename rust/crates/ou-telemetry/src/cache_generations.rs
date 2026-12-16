//! Node's `CacheGenerations` (`Common/Server/Infrastructure/CacheGenerations.ts`):
//! how every process learns that something it remembers has changed.
//!
//! A key's generation has two parts, joined by a dot. The shared part is kept
//! in Valkey under Node's `GlobalCache` key (`<namespace>-<key>`), so a change
//! made by any process, Node's or Rust's, starts a new one that every process
//! reads. The own part is this process's: a change Valkey did not take counts
//! here until Valkey answers again, when it is written there. Whatever a
//! process remembers under a generation, it serves only while the generation
//! it reads now is the same.
//!
//! A process reads a key's shared part at most once a second (Node's
//! `SHARED_READ_TTL_MS`, what Node goes by when it hears no announcements),
//! or as often as `CACHE_GENERATIONS_SHARED_READ_TTL_MS` says;
//! while Valkey cannot be read, the part reads as `unreachable`, or
//! `unreachable:<what it last saw>`, so what was remembered under the
//! generation before is not served as current. A change is announced on
//! [`CACHE_GENERATIONS_CHANNEL`] as Node announces it, for Node's processes
//! that listen.

use crate::ttl_cache::{CacheClock, TtlCache};
use ou_cache::{CacheBackend, PubSubBackend};
use parking_lot::Mutex;
use rand::RngCore;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// What a part of a generation reads as before any change started one.
pub const DEFAULT_GENERATION: &str = "0";
/// What a key's shared part reads as while Valkey cannot be read.
pub const UNREACHABLE_GENERATION: &str = "unreachable";
/// How long a process goes by a shared part it read when
/// `CACHE_GENERATIONS_SHARED_READ_TTL_MS` does not say (`SHARED_READ_TTL_MS`),
/// and how long it goes by the outage marker, whatever it says.
pub const SHARED_READ_TTL: Duration = Duration::from_millis(1_000);
/// The channel a change is announced on (`CacheGenerations.PUBSUB_CHANNEL`).
pub const CACHE_GENERATIONS_CHANNEL: &str = "oneuptime:cache-generations:bump";
/// At most how many keys a process remembers parts of (Node's `maxKeys`).
pub const MAX_GENERATION_KEYS: usize = 10_000;

/// This process's own part of a key's generation, while it is needed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OwnGeneration {
    token: String,
    // Valkey did not take it: it is written again once Valkey answers.
    is_unsent: bool,
    // When it may be written again, after an attempt that failed.
    retry_after: Option<std::time::Instant>,
}

#[derive(Debug)]
struct Parts {
    // Each key's shared part as last read from Valkey, or written to it.
    shared: TtlCache<String>,
    // The last shared part this process saw of each key, for the outage marker.
    last_seen: TtlCache<String>,
    // This process's own part of each key, while it is needed.
    own: TtlCache<OwnGeneration>,
}

/// The generations of one namespace's keys.
pub struct CacheGenerations {
    namespace: String,
    ttl: Duration,
    // How long a shared part read from Valkey is gone by
    // (`getSharedReadTtlMs`: `CACHE_GENERATIONS_SHARED_READ_TTL_MS`).
    shared_read_ttl: Duration,
    description: &'static str,
    cache: Option<Arc<dyn CacheBackend>>,
    pubsub: Option<Arc<dyn PubSubBackend>>,
    clock: Arc<dyn CacheClock>,
    parts: Mutex<Parts>,
    // Moves on with every change this process makes: a read of a shared part
    // that started before a change does not decide after it.
    changes: AtomicU64,
}

impl fmt::Debug for CacheGenerations {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CacheGenerations")
            .field("namespace", &self.namespace)
            .field("description", &self.description)
            .field("has_cache", &self.cache.is_some())
            .finish_non_exhaustive()
    }
}

impl CacheGenerations {
    /// The generations of `namespace`'s keys, their shared parts kept in
    /// `cache` for `ttl` and announced on `pubsub`. Without a cache, every
    /// shared part reads as unreachable, as Node's do without Valkey.
    pub fn new(
        namespace: impl Into<String>,
        description: &'static str,
        ttl: Duration,
        cache: Option<Arc<dyn CacheBackend>>,
        pubsub: Option<Arc<dyn PubSubBackend>>,
        clock: Arc<dyn CacheClock>,
    ) -> Self {
        Self {
            namespace: namespace.into(),
            ttl,
            shared_read_ttl: ou_cache::generations::shared_read_ttl(),
            description,
            cache,
            pubsub,
            clock,
            parts: Mutex::new(Parts {
                shared: TtlCache::new(MAX_GENERATION_KEYS),
                last_seen: TtlCache::new(MAX_GENERATION_KEYS),
                own: TtlCache::new(MAX_GENERATION_KEYS),
            }),
            changes: AtomicU64::new(0),
        }
    }

    /// The same, going by a shared part it read for `ttl` rather than what
    /// the server set (`CACHE_GENERATIONS_SHARED_READ_TTL_MS`).
    pub fn with_shared_read_ttl(mut self, ttl: Duration) -> Self {
        self.shared_read_ttl = ttl;
        self
    }

    /// The Valkey key a key's shared part is kept under (`GlobalCache.formatKey`).
    pub fn shared_key(&self, key: &str) -> String {
        format!("{}-{key}", self.namespace)
    }

    /// `key`'s generation now: its shared part and its own part, joined by a
    /// dot. Never fails.
    pub async fn get(&self, key: &str) -> String {
        let mut shared = self.shared_after_changes(key).await;
        let now = self.clock.now();
        let unsent = self.parts.lock().own.get(key, now).filter(|own| {
            own.is_unsent
                && !is_unreachable(&shared)
                && own.retry_after.is_none_or(|retry_after| now >= retry_after)
        });
        if let Some(unsent) = unsent {
            // Valkey answers again: the change it did not take is written now.
            self.publish(key, &unsent, new_generation_token()).await;
            shared = self.shared_after_changes(key).await;
        }
        let own = self
            .parts
            .lock()
            .own
            .get(key, self.clock.now())
            .map_or_else(|| DEFAULT_GENERATION.to_string(), |own| own.token);
        format!("{shared}.{own}")
    }

    /// Starts a new generation of each of `keys` (each once), as
    /// `CacheGenerations.bump` does.
    pub async fn bump(&self, keys: &[String]) {
        let mut started: Vec<(String, OwnGeneration)> = Vec::new();
        for key in keys {
            if started.iter().any(|(seen, _)| seen == key) {
                continue;
            }
            let own = OwnGeneration {
                token: new_generation_token(),
                is_unsent: false,
                retry_after: None,
            };
            self.parts
                .lock()
                .own
                .set(key, own.clone(), self.ttl, self.clock.now());
            self.changes.fetch_add(1, Ordering::SeqCst);
            started.push((key.clone(), own));
        }
        for (key, own) in started {
            let token = own.token.clone();
            self.publish(&key, &own, token).await;
        }
    }

    /// Whether a change to `key` made here is still waiting for Valkey.
    pub fn has_unsent_change(&self, key: &str) -> bool {
        self.parts
            .lock()
            .own
            .get(key, self.clock.now())
            .is_some_and(|own| own.is_unsent)
    }

    async fn shared_after_changes(&self, key: &str) -> String {
        let (answer, is_superseded) = self.shared(key).await;
        if !is_superseded {
            return answer;
        }
        let now = self.clock.now();
        {
            let mut parts = self.parts.lock();
            if let Some(remembered) = parts.shared.get(key, now) {
                return remembered;
            }
            if parts.own.get(key, now).is_some() {
                return answer;
            }
        }
        self.shared(key).await.0
    }

    async fn shared(&self, key: &str) -> (String, bool) {
        if let Some(remembered) = self.parts.lock().shared.get(key, self.clock.now()) {
            return (remembered, false);
        }
        let changes_before = self.changes.load(Ordering::SeqCst);
        let read = match &self.cache {
            Some(cache) => cache
                .get(&self.shared_key(key))
                .await
                .map_err(|err| err.to_string()),
            None => Err("Cache is not connected".to_string()),
        };
        let is_superseded = self.changes.load(Ordering::SeqCst) != changes_before;
        match read {
            Ok(value) => {
                let shared = value
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| DEFAULT_GENERATION.to_string());
                if !is_superseded {
                    self.remember(key, &shared);
                }
                (shared, is_superseded)
            }
            Err(err) => {
                let now = self.clock.now();
                let mut parts = self.parts.lock();
                let unreachable = match parts.last_seen.get(key, now) {
                    Some(last_seen) => format!("{UNREACHABLE_GENERATION}:{last_seen}"),
                    None => UNREACHABLE_GENERATION.to_string(),
                };
                if !is_superseded {
                    parts
                        .shared
                        .set(key, unreachable.clone(), SHARED_READ_TTL, now);
                }
                drop(parts);
                let message = format!(
                    "Generations of {}: Redis read failed; changes made in this process still count here: {err}",
                    self.description
                );
                tracing::debug!("{message}");
                (unreachable, is_superseded)
            }
        }
    }

    async fn publish(&self, key: &str, own: &OwnGeneration, token: String) {
        let written = match &self.cache {
            Some(cache) => cache
                .set(&self.shared_key(key), token.clone(), self.ttl)
                .await
                .map_err(|err| err.to_string()),
            None => Err("Cache is not connected".to_string()),
        };
        let now = self.clock.now();
        if let Err(err) = written {
            // Only this change: a newer one of this process keeps its own retry.
            let mut parts = self.parts.lock();
            if let Some(kept) = parts
                .own
                .get_mut(key, now)
                .filter(|kept| kept.token == own.token)
            {
                kept.is_unsent = true;
                kept.retry_after = Some(now + SHARED_READ_TTL);
            }
            drop(parts);
            let message = format!(
                "Generations of {}: Redis did not take a change, so it counts in this process only until Redis answers again: {err}",
                self.description
            );
            tracing::warn!("{message}");
            return;
        }
        // A read from before Valkey held it does not decide after it.
        self.changes.fetch_add(1, Ordering::SeqCst);
        self.remember(key, &token);
        {
            let mut parts = self.parts.lock();
            if parts
                .own
                .get(key, now)
                .is_some_and(|kept| kept.token == own.token)
            {
                parts.own.delete(key);
            }
        }
        if let Some(pubsub) = &self.pubsub {
            let payload = serde_json::json!([self.namespace, key, token]).to_string();
            if let Err(err) = pubsub.publish(CACHE_GENERATIONS_CHANNEL, payload).await {
                let message = format!(
                    "CacheGenerations: Pub/Sub publish failed (polling fallback still applies): {err}"
                );
                tracing::debug!("{message}");
            }
        }
    }

    fn remember(&self, key: &str, shared: &str) {
        let now = self.clock.now();
        let mut parts = self.parts.lock();
        parts
            .shared
            .set(key, shared.to_string(), self.shared_read_ttl, now);
        parts.last_seen.set(key, shared.to_string(), self.ttl, now);
    }
}

/// Whether a generation's shared part was read from Valkey, rather than
/// standing for a read that failed.
pub fn is_shared_generation(generation: &str) -> bool {
    let shared = generation.split('.').next().unwrap_or("");
    !is_unreachable(shared)
}

fn is_unreachable(shared: &str) -> bool {
    shared == UNREACHABLE_GENERATION || shared.starts_with("unreachable:")
}

/// A new token, as `CacheGenerations.newToken` makes one: the time in
/// milliseconds in base 36, a dash, and six random bytes in hex.
pub fn new_generation_token() -> String {
    let mut random = [0_u8; 6];
    rand::thread_rng().fill_bytes(&mut random);
    let now_ms = u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or(0);
    format!("{}-{}", to_base36(now_ms), hex::encode(random))
}

/// `n.toString(36)`.
fn to_base36(mut n: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8_lossy(&out).into_owned()
}
