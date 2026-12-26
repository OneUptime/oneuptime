//! Node's `CacheGenerations` (`Common/Server/Infrastructure/CacheGenerations.ts`, #14065):
//! how every process learns that something it remembers has changed.
//!
//! A key's generation has two parts, joined by a dot. The shared part is kept
//! in Valkey under Node's `GlobalCache` key (`<namespace>-<key>`), so a change
//! made by any process starts a new one that every process reads. The own part
//! is this process's: a change Valkey did not take counts here until Valkey
//! answers again, when it is written there. Whatever a process remembers under
//! a generation, it serves only while the generation it reads now is the same.
//!
//! While subscribed to [`CACHE_GENERATIONS_CHANNEL`] (`oneuptime:cache-generations:bump`),
//! cross-pod bumps arrive immediately and remembered shared parts stay fresh for
//! `CACHE_GENERATIONS_PUBSUB_SHARED_READ_TTL_MS` (default **30 s**); otherwise
//! (or on disconnect) the TTL immediately drops back to [`SHARED_READ_TTL`] (**1 s**).
//! Explicit `CACHE_GENERATIONS_SHARED_READ_TTL_MS` overrides both.

use crate::ttl_cache::{CacheClock, TtlCache};
use ou_cache::generations::{
    effective_shared_read_ttl, is_pubsub_subscribed, parse_bump_message, register_listener,
    GenerationBumpListener,
};
use ou_cache::{CacheBackend, CacheError, PubSubBackend};
use ou_runtime::faults::caught;
use parking_lot::Mutex;
use rand::RngCore;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::task::JoinHandle;

/// What a part of a generation reads as before any change started one.
pub const DEFAULT_GENERATION: &str = "0";
/// What a key's shared part reads as while Valkey cannot be read.
pub const UNREACHABLE_GENERATION: &str = "unreachable";
/// How long a process goes by a shared part it read when Pub/Sub is inactive
/// and `CACHE_GENERATIONS_SHARED_READ_TTL_MS` is unset (`SHARED_READ_TTL_MS`),
/// and how long it goes by the outage marker, whatever is set.
pub const SHARED_READ_TTL: Duration = Duration::from_millis(1_000);
/// How long a process goes by a shared part it read while subscribed to
/// [`CACHE_GENERATIONS_CHANNEL`] (`PUBSUB_SHARED_READ_TTL_MS`).
pub const PUBSUB_SHARED_READ_TTL: Duration = Duration::from_millis(30_000);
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

struct CacheGenerationsInner {
    namespace: String,
    ttl: Duration,
    explicit_shared_read_ttl: Option<Duration>,
    description: &'static str,
    clock: Arc<dyn CacheClock>,
    parts: Mutex<Parts>,
    // Moves on with every change this process makes or remote bump it hears:
    // a read of a shared part that started before a change does not decide after it.
    changes: AtomicU64,
    // Set when an isolated per-instance `listen_for_bumps` subscription is active.
    local_subscribed: AtomicBool,
}

impl CacheGenerationsInner {
    fn is_subscribed(&self) -> bool {
        self.local_subscribed.load(Ordering::Acquire) || is_pubsub_subscribed()
    }

    fn effective_read_ttl(&self) -> Duration {
        self.explicit_shared_read_ttl
            .unwrap_or_else(|| effective_shared_read_ttl(self.is_subscribed()))
    }

    fn remember(&self, key: &str, shared: &str) {
        let now = self.clock.now();
        let read_ttl = self.effective_read_ttl();
        let mut parts = self.parts.lock();
        parts.shared.set(key, shared.to_string(), read_ttl, now);
        parts.last_seen.set(key, shared.to_string(), self.ttl, now);
    }

    /// Node's `CacheGenerations.applyRemoteBump`: only updates keys this process
    /// tracks (avoiding cache pollution), supersedes in-flight reads, and never
    /// removes `own` so any unsent local bump continues counting locally.
    fn apply_remote_bump(&self, key: &str, token: &str) {
        let now = self.clock.now();
        let read_ttl = self.effective_read_ttl();
        let mut parts = self.parts.lock();
        let is_tracked =
            parts.shared.get(key, now).is_some() || parts.last_seen.get(key, now).is_some();
        if !is_tracked {
            return;
        }
        self.changes.fetch_add(1, Ordering::SeqCst);
        parts.shared.set(key, token.to_string(), read_ttl, now);
        parts.last_seen.set(key, token.to_string(), self.ttl, now);
    }

    fn clear_shared(&self) {
        self.changes.fetch_add(1, Ordering::SeqCst);
        let mut parts = self.parts.lock();
        parts.shared = TtlCache::new(MAX_GENERATION_KEYS);
    }
}

impl GenerationBumpListener for CacheGenerationsInner {
    fn namespace(&self) -> &str {
        &self.namespace
    }

    fn apply_remote_bump(&self, key: &str, token: &str) {
        CacheGenerationsInner::apply_remote_bump(self, key, token);
    }

    fn clear_shared(&self) {
        CacheGenerationsInner::clear_shared(self);
    }
}

/// The generations of one namespace's keys.
pub struct CacheGenerations {
    inner: Arc<CacheGenerationsInner>,
    cache: Option<Arc<dyn CacheBackend>>,
    pubsub: Option<Arc<dyn PubSubBackend>>,
}

impl fmt::Debug for CacheGenerations {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CacheGenerations")
            .field("namespace", &self.inner.namespace)
            .field("description", &self.inner.description)
            .field("has_cache", &self.cache.is_some())
            .field("pubsub_subscribed", &self.inner.is_subscribed())
            .finish_non_exhaustive()
    }
}

impl CacheGenerations {
    /// The generations of `namespace`'s keys, their shared parts kept in
    /// `cache` for `ttl` and announced on `pubsub`. Automatically registers
    /// with the process-wide `ou_cache::generations` Pub/Sub subscriber so
    /// shared generations are kept for 30 s while subscribed (1 s otherwise).
    pub fn new(
        namespace: impl Into<String>,
        description: &'static str,
        ttl: Duration,
        cache: Option<Arc<dyn CacheBackend>>,
        pubsub: Option<Arc<dyn PubSubBackend>>,
        clock: Arc<dyn CacheClock>,
    ) -> Self {
        let inner = Arc::new(CacheGenerationsInner {
            namespace: namespace.into(),
            ttl,
            explicit_shared_read_ttl: None,
            description,
            clock,
            parts: Mutex::new(Parts {
                shared: TtlCache::new(MAX_GENERATION_KEYS),
                last_seen: TtlCache::new(MAX_GENERATION_KEYS),
                own: TtlCache::new(MAX_GENERATION_KEYS),
            }),
            changes: AtomicU64::new(0),
            local_subscribed: AtomicBool::new(false),
        });
        register_listener(Arc::downgrade(&inner) as Weak<dyn GenerationBumpListener>);
        Self {
            inner,
            cache,
            pubsub,
        }
    }

    /// The same, going by a shared part it read for `ttl` rather than what
    /// the server set (`CACHE_GENERATIONS_SHARED_READ_TTL_MS`).
    pub fn with_shared_read_ttl(mut self, ttl: Duration) -> Self {
        let inner = Arc::new(CacheGenerationsInner {
            namespace: self.inner.namespace.clone(),
            ttl: self.inner.ttl,
            explicit_shared_read_ttl: Some(ttl),
            description: self.inner.description,
            clock: Arc::clone(&self.inner.clock),
            parts: Mutex::new(Parts {
                shared: TtlCache::new(MAX_GENERATION_KEYS),
                last_seen: TtlCache::new(MAX_GENERATION_KEYS),
                own: TtlCache::new(MAX_GENERATION_KEYS),
            }),
            changes: AtomicU64::new(0),
            local_subscribed: AtomicBool::new(false),
        });
        register_listener(Arc::downgrade(&inner) as Weak<dyn GenerationBumpListener>);
        self.inner = inner;
        self
    }

    /// Whether this instance is currently hearing Pub/Sub bumps (via either
    /// its own [`Self::listen_for_bumps`] subscription or the process-wide subscriber).
    pub fn is_pubsub_subscribed(&self) -> bool {
        self.inner.is_subscribed()
    }

    /// The effective TTL for remembered shared generations right now.
    pub fn effective_shared_read_ttl(&self) -> Duration {
        self.inner.effective_read_ttl()
    }

    /// Subscribes this instance directly to [`CACHE_GENERATIONS_CHANNEL`] on `pubsub`,
    /// stretching its shared read TTL to `CACHE_GENERATIONS_PUBSUB_SHARED_READ_TTL_MS`
    /// (default 30 s) while connected and falling back to 1 s if the stream ends.
    pub async fn listen_for_bumps(
        &self,
        pubsub: &dyn PubSubBackend,
    ) -> Result<JoinHandle<()>, CacheError> {
        let mut rx = pubsub.subscribe(CACHE_GENERATIONS_CHANNEL).await?;
        self.inner.clear_shared();
        self.inner.local_subscribed.store(true, Ordering::Release);
        let weak = Arc::downgrade(&self.inner);
        Ok(tokio::spawn(async move {
            while let Some(payload) = rx.recv().await {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                if let Some((ns, key, token)) = parse_bump_message(&payload) {
                    if ns == inner.namespace {
                        let _ = caught(async { inner.apply_remote_bump(&key, &token) }).await;
                    }
                }
            }
            if let Some(inner) = weak.upgrade() {
                inner.local_subscribed.store(false, Ordering::Release);
                inner.clear_shared();
            }
        }))
    }

    /// The Valkey key a key's shared part is kept under (`GlobalCache.formatKey`).
    pub fn shared_key(&self, key: &str) -> String {
        format!("{}-{key}", self.inner.namespace)
    }

    /// `key`'s generation now: its shared part and its own part, joined by a
    /// dot. Never fails.
    pub async fn get(&self, key: &str) -> String {
        let mut shared = self.shared_after_changes(key).await;
        let now = self.inner.clock.now();
        let unsent = self.inner.parts.lock().own.get(key, now).filter(|own| {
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
            .inner
            .parts
            .lock()
            .own
            .get(key, self.inner.clock.now())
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
            self.inner.parts.lock().own.set(
                key,
                own.clone(),
                self.inner.ttl,
                self.inner.clock.now(),
            );
            self.inner.changes.fetch_add(1, Ordering::SeqCst);
            started.push((key.clone(), own));
        }
        for (key, own) in started {
            let token = own.token.clone();
            self.publish(&key, &own, token).await;
        }
    }

    /// Whether a change to `key` made here is still waiting for Valkey.
    pub fn has_unsent_change(&self, key: &str) -> bool {
        self.inner
            .parts
            .lock()
            .own
            .get(key, self.inner.clock.now())
            .is_some_and(|own| own.is_unsent)
    }

    async fn shared_after_changes(&self, key: &str) -> String {
        let (answer, is_superseded) = self.shared(key).await;
        if !is_superseded {
            return answer;
        }
        let now = self.inner.clock.now();
        {
            let mut parts = self.inner.parts.lock();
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
        if let Some(remembered) = self
            .inner
            .parts
            .lock()
            .shared
            .get(key, self.inner.clock.now())
        {
            return (remembered, false);
        }
        let changes_before = self.inner.changes.load(Ordering::SeqCst);
        let read = match &self.cache {
            Some(cache) => cache
                .get(&self.shared_key(key))
                .await
                .map_err(|err| err.to_string()),
            None => Err("Cache is not connected".to_string()),
        };
        let is_superseded = self.inner.changes.load(Ordering::SeqCst) != changes_before;
        match read {
            Ok(value) => {
                let shared = value
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| DEFAULT_GENERATION.to_string());
                if !is_superseded {
                    self.inner.remember(key, &shared);
                }
                (shared, is_superseded)
            }
            Err(err) => {
                let now = self.inner.clock.now();
                let mut parts = self.inner.parts.lock();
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
                    self.inner.description
                );
                tracing::debug!("{message}");
                (unreachable, is_superseded)
            }
        }
    }

    async fn publish(&self, key: &str, own: &OwnGeneration, token: String) {
        let written = match &self.cache {
            Some(cache) => cache
                .set(&self.shared_key(key), token.clone(), self.inner.ttl)
                .await
                .map_err(|err| err.to_string()),
            None => Err("Cache is not connected".to_string()),
        };
        let now = self.inner.clock.now();
        if let Err(err) = written {
            // Only this change: a newer one of this process keeps its own retry.
            let mut parts = self.inner.parts.lock();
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
                self.inner.description
            );
            tracing::warn!("{message}");
            return;
        }
        // A read from before Valkey held it does not decide after it.
        self.inner.changes.fetch_add(1, Ordering::SeqCst);
        self.inner.remember(key, &token);
        {
            let mut parts = self.inner.parts.lock();
            if parts
                .own
                .get(key, now)
                .is_some_and(|kept| kept.token == own.token)
            {
                parts.own.delete(key);
            }
        }
        if let Some(pubsub) = &self.pubsub {
            if ou_cache::generations::pubsub_enabled() {
                let payload = serde_json::json!([self.inner.namespace, key, token]).to_string();
                if let Err(err) = pubsub.publish(CACHE_GENERATIONS_CHANNEL, payload).await {
                    let message = format!(
                        "CacheGenerations: Pub/Sub publish failed (polling fallback still applies): {err}"
                    );
                    tracing::debug!("{message}");
                }
            }
        }
    }
}

/// Whether a generation's shared part was read from Valkey, rather than
/// standing for a read that failed.
pub fn is_shared_generation(generation: &str) -> bool {
    let shared = generation.split('.').next().unwrap_or("");
    !is_unreachable(shared)
}

/// `generation` as it was when Valkey last said its shared part. For what stays good while Valkey
/// does not answer.
pub(crate) fn last_said(generation: &str) -> &str {
    let last_seen = generation
        .strip_prefix(UNREACHABLE_GENERATION)
        .and_then(|rest| rest.strip_prefix(':'));
    last_seen.unwrap_or(generation)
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
