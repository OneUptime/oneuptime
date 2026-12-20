//! Unified `Cache`, `DistributedLock`, and `PubSub` traits with two backends:
//! - Single-node default: in-process `moka` cache + in-process lease lock +
//!   Tokio broadcast channels (**zero Valkey required**).
//! - Multi-replica HA mode: Valkey/Redis via `fred` (auto-enabled when
//!   `VALKEY_HOST` or `REDIS_HOST` is configured).
//!
//! [`redis_semaphore`] holds Node's `Semaphore` locks and permit pools (redis-semaphore's
//! `Mutex` and `Semaphore`), on Valkey as Node keeps them, or in the process.

mod failed_sign_ins;
mod paced_attempts;

pub use failed_sign_ins::{FailedSignInBound, FailedSignInCount};
pub use paced_attempts::{AttemptPace, PacedAttempt};

use async_trait::async_trait;
use failed_sign_ins::{FailedSignInsCounted, COUNT_FAILED_SIGN_IN_LUA};
use fred::clients::SubscriberClient;
use fred::prelude::*;
use fred::types::config::{Server, TlsConnector};
use moka::future::Cache;
use moka::notification::RemovalCause;
use moka::ops::compute::{CompResult, Op};
use ou_config::{ConfigError, ConfigWarning, EnvSource};
use ou_http_kit::TrustRoots;
use ou_runtime::app_metrics::cache::{
    count_cache_eviction, count_cache_lookups, count_shared_cache_lookups, count_valkey_reconnect,
    observe_valkey_connection, CacheOutcome, CacheTier, EvictionReason,
};
use ou_runtime::app_metrics::database::{self as db_metrics, DbPoolRole, DbSystem};
use paced_attempts::{millis, read_answer, AttemptsInARow, START_PACED_ATTEMPT_LUA};
use parking_lot::Mutex;
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::broadcast;
use uuid::Uuid;

pub mod generations;
pub mod redis_semaphore;
pub mod renewable_lock;

pub use renewable_lock::{
    default_lock_refresh_interval, LockLostHandler, RenewableLockGuard, RenewableLockOptions,
};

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
        /// What a `rediss://` connection trusts and presents.
        tls: ValkeyTls,
    },
}

/// The PEM a TLS connection to Valkey uses, as `Redis.ts` hands it to ioredis
/// (`tls: { ca, cert, key }`); each `None` when unset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ValkeyTls {
    /// The certificates to trust in place of the web PKI roots (`*_TLS_CA`), as Node's
    /// `ca` replaces its bundled roots rather than adding to them.
    pub ca: Option<String>,
    /// The client certificate chain (`*_TLS_CERT`), presented with `key`.
    pub cert: Option<String>,
    /// The client certificate's private key (`*_TLS_KEY`).
    pub key: Option<String>,
}

/// How long a connection to Valkey may take, and a command on it
/// (`VALKEY_CONNECT_TIMEOUT_MS` and `VALKEY_COMMAND_TIMEOUT_MS`, or Node's
/// `REDIS_*` names, the `VALKEY_` one winning, #14400).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValkeyTimeouts {
    /// The TCP connection and its TLS handshake (default 10 s, as ioredis's
    /// `connectTimeout` and fred's own).
    pub connect: Duration,
    /// A command on the command client, never on the subscriber: none when
    /// unset or 0, as before (Node's default was 10 s).
    pub command: Option<Duration>,
}

impl Default for ValkeyTimeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_millis(DEFAULT_VALKEY_CONNECT_TIMEOUT_MS),
            command: None,
        }
    }
}

/// How long a connection to Valkey may take when nothing says (ms).
pub const DEFAULT_VALKEY_CONNECT_TIMEOUT_MS: u64 = 10_000;

impl ValkeyTimeouts {
    /// The timeouts `env` sets: the connect timeout a whole number of 1 or
    /// more, the command timeout of 0 or more; else the default, with a
    /// warning.
    pub fn from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Self {
        let connect = env.parse_int(
            &cache_setting_name(env, "CONNECT_TIMEOUT_MS"),
            i64::try_from(DEFAULT_VALKEY_CONNECT_TIMEOUT_MS).unwrap_or(i64::MAX),
            Some(1),
            None,
            warnings,
        );
        let command = env.parse_int(
            &cache_setting_name(env, "COMMAND_TIMEOUT_MS"),
            0,
            Some(0),
            None,
            warnings,
        );
        Self {
            connect: Duration::from_millis(
                u64::try_from(connect).unwrap_or(DEFAULT_VALKEY_CONNECT_TIMEOUT_MS),
            ),
            command: u64::try_from(command)
                .ok()
                .filter(|ms| *ms > 0)
                .map(Duration::from_millis),
        }
    }
}

/// Default Valkey/Redis Sentinel TCP port (`DEFAULT_REDIS_SENTINEL_PORT`).
pub const DEFAULT_SENTINEL_PORT: u16 = 26379;

/// A single Sentinel endpoint parsed from `VALKEY_SENTINELS` / `REDIS_SENTINELS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentinelEndpoint {
    /// Hostname or IP literal (without surrounding IPv6 brackets).
    pub host: String,
    /// Sentinel TCP port (defaults to [`DEFAULT_SENTINEL_PORT`]).
    pub port: u16,
}

/// Parses a comma-separated Sentinel list (e.g.
/// `"sentinel-0.valkey:26379,sentinel-1.valkey:26379"` or `"[::1]:26379"`) into
/// [`SentinelEndpoint`] entries, matching Node's `parseRedisSentinels`.
///
/// Blank or malformed entries (such as a trailing comma or unclosed `[`) are
/// skipped; entries omitting a valid port default to [`DEFAULT_SENTINEL_PORT`].
pub fn parse_valkey_sentinels(raw: &str) -> Vec<SentinelEndpoint> {
    let mut endpoints = Vec::new();
    for part in raw.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(after_open) = trimmed.strip_prefix('[') {
            let Some(closing) = after_open.find(']') else {
                continue;
            };
            let host = after_open[..closing].trim();
            let rest = after_open[closing + 1..].trim();
            let port = rest
                .strip_prefix(':')
                .and_then(|raw_port| raw_port.trim().parse::<u16>().ok())
                .filter(|&port| port > 0)
                .unwrap_or(DEFAULT_SENTINEL_PORT);
            if !host.is_empty() {
                endpoints.push(SentinelEndpoint {
                    host: host.to_string(),
                    port,
                });
            }
            continue;
        }
        let first_colon = trimmed.find(':');
        let last_colon = trimmed.rfind(':');
        let (host, port) = match (first_colon, last_colon) {
            (Some(0), Some(0)) => continue,
            (Some(first), Some(last)) if first == last => {
                let host = trimmed[..last].trim();
                let port = trimmed[last + 1..]
                    .trim()
                    .parse::<u16>()
                    .ok()
                    .filter(|&port| port > 0)
                    .unwrap_or(DEFAULT_SENTINEL_PORT);
                (host, port)
            }
            _ => (trimmed, DEFAULT_SENTINEL_PORT),
        };
        if !host.is_empty() {
            endpoints.push(SentinelEndpoint {
                host: host.to_string(),
                port,
            });
        }
    }
    endpoints
}

impl CacheMode {
    /// Auto-selects `Valkey` when Sentinel (`VALKEY_SENTINELS` + `VALKEY_SENTINEL_NAME`,
    /// or their deprecated `REDIS_*` aliases) or `VALKEY_HOST`/`REDIS_HOST` is set,
    /// otherwise `InProcess`.
    ///
    /// The settings are read as `EnvironmentConfig.ts` and `Redis.ts` read them: each
    /// `VALKEY_<NAME>`, else the deprecated `REDIS_<NAME>` while only it is set
    /// (`getCacheEnvVar`); Sentinel endpoints and primary name take precedence when both
    /// are configured (`VALKEY_SENTINELS` + `VALKEY_SENTINEL_NAME`, with optional
    /// `*_SENTINEL_USERNAME`, `*_SENTINEL_PASSWORD`, and `*_TLS_SENTINEL_MODE`);
    /// otherwise the standalone host and port from the first of `VALKEY_PORT` and
    /// `REDIS_PORT` that holds one (`parseCachePortEnvVar`); TLS when `*_TLS_ENABLED` is
    /// true or a CA, or a client certificate and its key, is configured
    /// (`ShouldRedisTlsEnable`), plus `*_TLS_SENTINEL_MODE` in Sentinel mode;
    /// `*_USERNAME` and `*_PASSWORD` as credentials, percent-encoded so any character
    /// survives the URL; and `*_DB` as the database.
    ///
    /// # Errors
    ///
    /// A database index above 255, which `fred` cannot select (it takes the index as a
    /// byte), is refused here, naming its setting, rather than failing later to parse.
    pub fn from_env(env: &EnvSource) -> Result<Self, ConfigError> {
        let mut warnings = Vec::new();
        let sentinels = cache_setting(env, "SENTINELS")
            .as_deref()
            .map(parse_valkey_sentinels)
            .unwrap_or_default();
        let sentinel_name = cache_setting(env, "SENTINEL_NAME");

        if let (Some((first, rest)), Some(service_name)) = (sentinels.split_first(), sentinel_name)
        {
            let tls = cache_tls(env);
            let tls_enabled = cache_tls_enabled(env, &tls, &mut warnings);
            let tls_sentinel_mode = cache_tls_sentinel_mode(env, &mut warnings);
            let scheme = if tls_enabled || tls_sentinel_mode {
                "rediss-sentinel"
            } else {
                "redis-sentinel"
            };
            let credentials = format_credentials(env);
            let database = format_database(cache_database(env, &mut warnings)?);
            let first_host = bracket_ipv6(&first.host);
            let mut query = format!("sentinelServiceName={}", encode_userinfo(&service_name));
            for node in rest {
                let host = bracket_ipv6(&node.host);
                query.push_str(&format!("&node={host}:{}", node.port));
            }
            if let Some(sentinel_password) = cache_credential(env, "SENTINEL_PASSWORD") {
                if let Some(sentinel_username) = cache_credential(env, "SENTINEL_USERNAME") {
                    query.push_str(&format!(
                        "&sentinelUsername={}",
                        encode_userinfo(&sentinel_username)
                    ));
                }
                query.push_str(&format!(
                    "&sentinelPassword={}",
                    encode_userinfo(&sentinel_password)
                ));
            }
            return Ok(Self::Valkey {
                url: format!(
                    "{scheme}://{credentials}{first_host}:{}{database}?{query}",
                    first.port
                ),
                tls,
            });
        }

        let Some(host) = cache_setting(env, "HOST") else {
            return Ok(Self::InProcess {
                max_capacity: 100_000,
            });
        };
        let tls = cache_tls(env);
        let scheme = if cache_tls_enabled(env, &tls, &mut warnings) {
            "rediss"
        } else {
            "redis"
        };
        let credentials = format_credentials(env);
        let host = bracket_ipv6(&host);
        let port = cache_port(env, &mut warnings);
        let database = format_database(cache_database(env, &mut warnings)?);
        Ok(Self::Valkey {
            url: format!("{scheme}://{credentials}{host}:{port}{database}"),
            tls,
        })
    }
}

fn cache_tls(env: &EnvSource) -> ValkeyTls {
    ValkeyTls {
        ca: cache_setting(env, "TLS_CA"),
        cert: cache_setting(env, "TLS_CERT"),
        key: cache_setting(env, "TLS_KEY"),
    }
}

fn format_credentials(env: &EnvSource) -> String {
    match cache_credential(env, "PASSWORD") {
        Some(password) => format!(
            "{}:{}@",
            cache_credential(env, "USERNAME")
                .as_deref()
                .map(encode_userinfo)
                .unwrap_or_default(),
            encode_userinfo(&password)
        ),
        None => String::new(),
    }
}

fn format_database(database: u8) -> String {
    match database {
        0 => String::new(),
        db => format!("/{db}"),
    }
}

fn bracket_ipv6(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

/// The variable a cache setting is read from (`getCacheEnvVarName`): `VALKEY_<suffix>`,
/// or the deprecated `REDIS_<suffix>` while only it is set.
fn cache_setting_name(env: &EnvSource, suffix: &str) -> String {
    let valkey = format!("VALKEY_{suffix}");
    let redis = format!("REDIS_{suffix}");
    if env.get_non_empty(&valkey).is_none() && env.get_non_empty(&redis).is_some() {
        redis
    } else {
        valkey
    }
}

/// A cache setting's trimmed value, `None` when unset or empty (`getCacheEnvVar`).
fn cache_setting(env: &EnvSource, suffix: &str) -> Option<String> {
    env.get_non_empty(&cache_setting_name(env, suffix))
}

/// A username or password exactly as configured (never trimmed), `None` when empty.
fn cache_credential(env: &EnvSource, suffix: &str) -> Option<String> {
    env.get(&cache_setting_name(env, suffix))
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
}

/// The first of `VALKEY_PORT` and `REDIS_PORT` that holds a port, else 6379: a
/// Kubernetes service link such as `VALKEY_PORT=tcp://10.96.12.7:6379` (written for a
/// Service called valkey) does not hide `REDIS_PORT` (`parseCachePortEnvVar`).
fn cache_port(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> u16 {
    const NO_PORT: u16 = 0;
    ["VALKEY_PORT", "REDIS_PORT"]
        .into_iter()
        .map(|key| env.parse_port(key, NO_PORT, warnings))
        .find(|&port| port != NO_PORT)
        .unwrap_or(6379)
}

/// The database index (`RedisDb`): a whole number from 0, else 0; one above 255 is an
/// error, as `fred` selects a database by a byte where Node hands `SELECT` any index.
fn cache_database(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Result<u8, ConfigError> {
    let key = cache_setting_name(env, "DB");
    let database = env.parse_int(&key, 0, Some(0), None, warnings);
    u8::try_from(database).map_err(|_| ConfigError::InvalidValue {
        reason: format!("database {database} is above 255, the highest this client can select"),
        key,
    })
}

/// `ShouldRedisTlsEnable`: `*_TLS_ENABLED`, or a CA, or a client certificate with its key.
fn cache_tls_enabled(env: &EnvSource, tls: &ValkeyTls, warnings: &mut Vec<ConfigWarning>) -> bool {
    env.parse_bool(
        &cache_setting_name(env, "TLS_ENABLED"),
        false,
        false,
        warnings,
    ) || tls.ca.is_some()
        || (tls.cert.is_some() && tls.key.is_some())
}

/// `RedisTlsSentinelMode`: `VALKEY_TLS_SENTINEL_MODE`, else deprecated
/// `REDIS_TLS_SENTINEL_MODE`.
fn cache_tls_sentinel_mode(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> bool {
    env.parse_bool(
        &cache_setting_name(env, "TLS_SENTINEL_MODE"),
        false,
        false,
        warnings,
    )
}

/// What a URL's user name and password keep as they are: RFC 3986's unreserved characters.
const USERINFO_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Percent-encodes a URL user name or password (`fred` decodes it back).
fn encode_userinfo(raw: &str) -> String {
    utf8_percent_encode(raw, USERINFO_ENCODE_SET).to_string()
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
    /// The Valkey this backend is, for a caller that keeps a value there in a type of
    /// Valkey's own (an integer, a set) as Node does: `None` for any other backend.
    fn as_valkey(&self) -> Option<&ValkeyCacheBackend> {
        None
    }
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
    /// Atomically extends `lease` to last another `ttl` from now only if the
    /// stored owner token still matches (compare-and-set `GET == token -> PEXPIRE`).
    ///
    /// Returns `Ok(true)` if extended, `Ok(false)` if the lease expired, was
    /// released, or is now owned by another holder.
    async fn extend(&self, lease: &LockLease, ttl: Duration) -> Result<bool, CacheError> {
        let _ = (lease, ttl);
        Ok(false)
    }
    /// Whether this backend implements [`Self::extend`].
    fn supports_extend(&self) -> bool {
        false
    }
}

/// Changes to one key that each happen in one step on the backend, so that no
/// other replica - of this server, or a Node server sharing the Valkey - acts
/// between what they read and what they write, as Node's single commands and
/// Lua scripts do.
#[async_trait]
pub trait AtomicCacheBackend: Send + Sync {
    /// Stores `value` under `key` with a TTL unless `key` holds a value
    /// (`SET NX PX`): whether it stored it.
    async fn set_if_absent(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<bool, CacheError>;
    /// Fetches `key` and deletes it in the same step (Node's `GET`+`DEL`
    /// script): of replicas taking one key at once, one gets its value and
    /// every other `None`.
    async fn take(&self, key: &str) -> Result<Option<String>, CacheError>;
    /// Deletes `key` if it holds exactly `expected`
    /// (`GlobalCache.deleteKeyIfValue`): whether it did.
    async fn delete_if_value(&self, key: &str, expected: &str) -> Result<bool, CacheError>;
    /// Atomically adds `delta` to the integer counter at `key` (`INCRBY`),
    /// setting its expiry to `ttl` only when `key` is newly created (or has no
    /// expiry), so subsequent increments never extend the window.
    async fn increment_by_with_expiry(
        &self,
        key: &str,
        delta: u64,
        ttl: Duration,
    ) -> Result<u64, CacheError> {
        let _ = (key, delta, ttl);
        Err(CacheError::Backend(
            "atomic increment_by_with_expiry is not supported by this backend".to_string(),
        ))
    }
    /// Atomically increments the integer counter at `key` by 1, setting its
    /// expiry to `ttl` only on the first increment.
    async fn increment_with_expiry(&self, key: &str, ttl: Duration) -> Result<u64, CacheError> {
        self.increment_by_with_expiry(key, 1, ttl).await
    }
    /// Atomically increments the integer counter at `key` by 1 while it is below
    /// `limit` (Node's `GlobalCache.incrementIfBelow`): the count it holds now, or
    /// `None` when it was at `limit` already, which adds nothing. Its expiry is
    /// set to `ttl` on the first increment only, so the window never moves.
    async fn increment_if_below(
        &self,
        key: &str,
        limit: u64,
        ttl: Duration,
    ) -> Result<Option<u64>, CacheError> {
        let _ = (key, limit, ttl);
        Err(CacheError::Backend(
            "atomic increment_if_below is not supported by this backend".to_string(),
        ))
    }

    /// Atomically increments the integer counter at `key` by 1 ONLY if `key`
    /// already exists (Node's `QueueWorkflow.INCREMENT_IF_EXISTS_LUA`): returns
    /// `Some(new_value)` when incremented, or `None` when the key does not exist
    /// (preserving its existing TTL unchanged).
    async fn increment_if_exists(&self, key: &str) -> Result<Option<u64>, CacheError> {
        let _ = key;
        Err(CacheError::Backend(
            "atomic increment_if_exists is not supported by this backend".to_string(),
        ))
    }

    /// Atomically compares `key` to `value` and stores `value` with `ttl` ONLY
    /// when absent or different (Node's `GlobalCache.setStringIfChanged`):
    /// returns `true` when written, `false` when `key` already held `value`.
    async fn set_if_changed(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<bool, CacheError> {
        let _ = (key, value, ttl);
        Err(CacheError::Backend(
            "atomic set_if_changed is not supported by this backend".to_string(),
        ))
    }

    /// Counts one more attempt under `key` at `now_ms` (milliseconds since the epoch), unless
    /// the wait the attempts before it began is still running: whether it may go on
    /// ([`PacedAttempt`]). [`CacheBackend::delete`] forgets them all.
    async fn start_paced_attempt(
        &self,
        key: &str,
        now_ms: i64,
        pace: &AttemptPace,
    ) -> Result<PacedAttempt, CacheError> {
        let _ = (key, now_ms, pace);
        Err(CacheError::Backend(
            "paced attempts are not supported by this backend".to_string(),
        ))
    }

    /// Counts one failed sign-in of an account under `key` at `now_ms` (milliseconds since the
    /// epoch), bounded by `bound`: whether it is recorded now, and how many attempts its entry
    /// stands for ([`FailedSignInCount`]).
    async fn count_failed_sign_in(
        &self,
        key: &str,
        now_ms: i64,
        bound: &FailedSignInBound,
    ) -> Result<FailedSignInCount, CacheError> {
        let _ = (key, now_ms, bound);
        Err(CacheError::Backend(
            "failed sign-ins are not counted by this backend".to_string(),
        ))
    }
}

/// Asynchronous publish/subscribe messaging interface.
#[async_trait]
pub trait PubSubBackend: Send + Sync {
    /// Publishes `payload` to `channel`.
    async fn publish(&self, channel: &str, payload: String) -> Result<(), CacheError>;
    /// Publishes `payload` to `channel`, and says how many subscribers it reached where the
    /// backend can tell (Valkey's `PUBLISH` answers it, as a process's own channels do): `None`
    /// where it cannot. One that waits for an answer from each subscriber knows how many to
    /// wait for.
    async fn publish_counted(
        &self,
        channel: &str,
        payload: String,
    ) -> Result<Option<u64>, CacheError> {
        self.publish(channel, payload).await.map(|()| None)
    }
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

/// Records a `moka` cache eviction in `oneuptime.cache.eviction.count` when `cause` is a
/// real eviction (`Size` -> `capacity`, `Expired` -> `ttl`), ignoring explicit invalidations
/// and replacements (matching Node's `InMemoryTTLCache` and `InMemoryLruCache`).
pub fn record_moka_eviction(tier: CacheTier, cause: RemovalCause) {
    match cause {
        RemovalCause::Size => count_cache_eviction(tier, EvictionReason::Capacity, 1),
        RemovalCause::Expired => count_cache_eviction(tier, EvictionReason::Ttl, 1),
        RemovalCause::Explicit | RemovalCause::Replaced => {}
    }
}

/// Extracts a Redis error prefix like `WRONGTYPE`, `ERR`, or `LOADING` (matching Node's
/// `DatabaseClientSpan.redisErrorPrefix`), falling back to the `fred` error kind name.
fn describe_redis_error(err: &fred::error::Error) -> String {
    let details = err.details();
    let prefix_len = details
        .bytes()
        .take(33)
        .take_while(|b| b.is_ascii_uppercase())
        .count();
    if (2..=32).contains(&prefix_len)
        && (prefix_len == details.len() || details.as_bytes().get(prefix_len) == Some(&b' '))
    {
        return details[..prefix_len].to_string();
    }
    format!("{:?}", err.kind())
}

fn record_redis_op<T>(operation: &str, duration: Duration, result: &Result<T, fred::error::Error>) {
    db_metrics::record_operation(
        DbSystem::Redis,
        operation,
        DbPoolRole::Default,
        result.is_ok(),
        duration,
    );
    if let Err(err) = result {
        let err_type = describe_redis_error(err);
        db_metrics::record_error(DbSystem::Redis, operation, DbPoolRole::Default, &err_type);
        if matches!(err.kind(), ErrorKind::Timeout) {
            db_metrics::record_timeout(DbSystem::Redis, "command_timeout");
        }
    }
}

impl LocalCacheBackend {
    /// Creates a new in-process backend with `max_capacity` entries.
    pub fn new(max_capacity: u64) -> Self {
        Self {
            cache: Cache::builder()
                .max_capacity(max_capacity)
                .eviction_listener(|_key, _value, cause| {
                    record_moka_eviction(CacheTier::MemoryTtl, cause);
                })
                .build(),
            locks: Arc::new(Mutex::new(HashMap::new())),
            channels: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Runs pending `moka` maintenance tasks (such as capacity eviction callbacks) immediately.
    pub async fn run_pending_tasks(&self) {
        self.cache.run_pending_tasks().await;
    }
}

#[async_trait]
impl CacheBackend for LocalCacheBackend {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        let Some(entry) = self.cache.get(key).await else {
            count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Miss, 1);
            return Ok(None);
        };
        if Instant::now() >= entry.expires_at {
            self.cache.invalidate(key).await;
            count_cache_eviction(CacheTier::MemoryTtl, EvictionReason::Ttl, 1);
            count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Miss, 1);
            return Ok(None);
        }
        count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Hit, 1);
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

/// Each runs under moka's lock on its key, so the ones on one key run one at a
/// time.
#[async_trait]
impl AtomicCacheBackend for LocalCacheBackend {
    async fn set_if_absent(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<bool, CacheError> {
        let now = Instant::now();
        let stored = self
            .cache
            .entry_by_ref(key)
            .and_compute_with(|held| {
                let is_held = held.is_some_and(|held| now < held.value().expires_at);
                let entry = TimedEntry {
                    value,
                    expires_at: now + ttl,
                };
                std::future::ready(if is_held { Op::Nop } else { Op::Put(entry) })
            })
            .await;
        Ok(matches!(
            stored,
            CompResult::Inserted(_) | CompResult::ReplacedWith(_)
        ))
    }

    async fn take(&self, key: &str) -> Result<Option<String>, CacheError> {
        let taken = self
            .cache
            .entry_by_ref(key)
            .and_compute_with(|_| std::future::ready(Op::Remove))
            .await;
        let CompResult::Removed(taken) = taken else {
            return Ok(None);
        };
        let taken = taken.into_value();
        Ok((Instant::now() < taken.expires_at).then_some(taken.value))
    }

    async fn delete_if_value(&self, key: &str, expected: &str) -> Result<bool, CacheError> {
        let now = Instant::now();
        let deleted = self
            .cache
            .entry_by_ref(key)
            .and_compute_with(|held| {
                let is_held = held.is_some_and(|held| {
                    let held = held.value();
                    now < held.expires_at && held.value == expected
                });
                std::future::ready(if is_held { Op::Remove } else { Op::Nop })
            })
            .await;
        Ok(matches!(deleted, CompResult::Removed(_)))
    }

    async fn increment_by_with_expiry(
        &self,
        key: &str,
        delta: u64,
        ttl: Duration,
    ) -> Result<u64, CacheError> {
        let delta_i64 = i64::try_from(delta).map_err(|_| {
            CacheError::Backend("ERR value is not an integer or out of range".to_string())
        })?;
        let now = Instant::now();
        let updated = self
            .cache
            .entry_by_ref(key)
            .and_try_compute_with(|held| async move {
                match held {
                    Some(held) if now < held.value().expires_at => {
                        let current = held.value().value.trim().parse::<i64>().map_err(|_| {
                            CacheError::Backend(
                                "ERR value is not an integer or out of range".to_string(),
                            )
                        })?;
                        let next = current.checked_add(delta_i64).ok_or_else(|| {
                            CacheError::Backend(
                                "ERR value is not an integer or out of range".to_string(),
                            )
                        })?;
                        // Fixed window: keep the first increment's expiry unchanged.
                        Ok::<_, CacheError>(Op::Put(TimedEntry {
                            value: next.to_string(),
                            expires_at: held.value().expires_at,
                        }))
                    }
                    _ => Ok(Op::Put(TimedEntry {
                        value: delta_i64.to_string(),
                        expires_at: now + ttl,
                    })),
                }
            })
            .await?;
        let value = match updated {
            CompResult::Inserted(entry) | CompResult::ReplacedWith(entry) => {
                entry.into_value().value
            }
            _ => {
                return Err(CacheError::Backend(
                    "counter entry was not updated".to_string(),
                ));
            }
        };
        let parsed = value.parse::<i64>().map_err(|_| {
            CacheError::Backend("ERR value is not an integer or out of range".to_string())
        })?;
        Ok(u64::try_from(parsed).unwrap_or(0))
    }

    async fn increment_if_below(
        &self,
        key: &str,
        limit: u64,
        ttl: Duration,
    ) -> Result<Option<u64>, CacheError> {
        let not_an_integer =
            || CacheError::Backend("ERR value is not an integer or out of range".to_string());
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let now = Instant::now();
        let updated = self
            .cache
            .entry_by_ref(key)
            .and_try_compute_with(|held| async move {
                let live = held.filter(|held| now < held.value().expires_at);
                let current = match &live {
                    Some(held) => held
                        .value()
                        .value
                        .trim()
                        .parse::<i64>()
                        .map_err(|_| not_an_integer())?,
                    None => 0,
                };
                if current >= limit {
                    return Ok::<_, CacheError>(Op::Nop);
                }
                let count = current.checked_add(1).ok_or_else(not_an_integer)?;
                // The window starts with the first increment and never moves after it.
                let expires_at = match &live {
                    Some(held) if count != 1 => held.value().expires_at,
                    _ => now + ttl,
                };
                Ok(Op::Put(TimedEntry {
                    value: count.to_string(),
                    expires_at,
                }))
            })
            .await?;
        match updated {
            CompResult::Inserted(entry) | CompResult::ReplacedWith(entry) => {
                let count = entry
                    .into_value()
                    .value
                    .parse::<i64>()
                    .map_err(|_| not_an_integer())?;
                Ok(Some(u64::try_from(count).unwrap_or(0)))
            }
            _ => Ok(None),
        }
    }

    async fn increment_if_exists(&self, key: &str) -> Result<Option<u64>, CacheError> {
        let not_an_integer =
            || CacheError::Backend("ERR value is not an integer or out of range".to_string());
        let now = Instant::now();
        let updated = self
            .cache
            .entry_by_ref(key)
            .and_try_compute_with(|held| async move {
                let Some(live) = held.filter(|held| now < held.value().expires_at) else {
                    return Ok::<_, CacheError>(Op::Nop);
                };
                let current = live
                    .value()
                    .value
                    .trim()
                    .parse::<i64>()
                    .map_err(|_| not_an_integer())?;
                let next = current.checked_add(1).ok_or_else(not_an_integer)?;
                Ok(Op::Put(TimedEntry {
                    value: next.to_string(),
                    expires_at: live.value().expires_at,
                }))
            })
            .await?;
        match updated {
            CompResult::ReplacedWith(entry) => {
                let count = entry
                    .into_value()
                    .value
                    .parse::<i64>()
                    .map_err(|_| not_an_integer())?;
                Ok(Some(u64::try_from(count).unwrap_or(0)))
            }
            _ => Ok(None),
        }
    }

    async fn set_if_changed(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<bool, CacheError> {
        let now = Instant::now();
        let updated = self
            .cache
            .entry_by_ref(key)
            .and_compute_with(|held| async move {
                if let Some(live) = held.filter(|held| now < held.value().expires_at) {
                    if live.value().value == value {
                        return Op::Nop;
                    }
                }
                Op::Put(TimedEntry {
                    value,
                    expires_at: now + ttl,
                })
            })
            .await;
        Ok(matches!(
            updated,
            CompResult::Inserted(_) | CompResult::ReplacedWith(_)
        ))
    }

    async fn start_paced_attempt(
        &self,
        key: &str,
        now_ms: i64,
        pace: &AttemptPace,
    ) -> Result<PacedAttempt, CacheError> {
        let now = Instant::now();
        let mut decided = None;
        self.cache
            .entry_by_ref(key)
            .and_try_compute_with(|held| {
                let held = held.filter(|held| now < held.value().expires_at);
                let counted = match &held {
                    None => Ok(AttemptsInARow::default()),
                    Some(held) => {
                        AttemptsInARow::from_value(&held.value().value).ok_or_else(|| {
                            CacheError::Backend("the attempts in a row cannot be read".to_string())
                        })
                    }
                };
                std::future::ready(counted.map(|counted| {
                    let (after, attempt) = counted.attempt(now_ms, pace);
                    decided = Some(attempt);
                    match attempt {
                        PacedAttempt::Waiting { .. } => Op::Nop,
                        PacedAttempt::Allowed { .. } => Op::Put(TimedEntry {
                            value: after.to_value(),
                            expires_at: now + pace.forgotten_after,
                        }),
                    }
                }))
            })
            .await?;
        decided.ok_or_else(|| CacheError::Backend("the attempt was not counted".to_string()))
    }

    async fn count_failed_sign_in(
        &self,
        key: &str,
        now_ms: i64,
        bound: &FailedSignInBound,
    ) -> Result<FailedSignInCount, CacheError> {
        let now = Instant::now();
        let mut decided = None;
        self.cache
            .entry_by_ref(key)
            .and_try_compute_with(|held| {
                let held = held.filter(|held| now < held.value().expires_at);
                let counted = match &held {
                    None => Ok(FailedSignInsCounted::default()),
                    Some(held) => {
                        FailedSignInsCounted::from_value(&held.value().value).ok_or_else(|| {
                            CacheError::Backend("the failed sign-ins cannot be read".to_string())
                        })
                    }
                };
                std::future::ready(counted.map(|counted| {
                    let (after, count) = counted.attempt(now_ms, bound);
                    decided = Some(count);
                    Op::Put(TimedEntry {
                        value: after.to_value(),
                        expires_at: now + bound.kept_for,
                    })
                }))
            })
            .await?;
        decided.ok_or_else(|| CacheError::Backend("the failed sign-in was not counted".to_string()))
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
        let now = Instant::now();
        if let Some(existing) = guard.get(&lease.key) {
            if now >= existing.expires_at {
                guard.remove(&lease.key);
                return Ok(false);
            }
            if existing.token == lease.token {
                guard.remove(&lease.key);
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn extend(&self, lease: &LockLease, ttl: Duration) -> Result<bool, CacheError> {
        let mut guard = self.locks.lock();
        let now = Instant::now();
        if let Some(existing) = guard.get_mut(&lease.key) {
            if now >= existing.expires_at {
                guard.remove(&lease.key);
                return Ok(false);
            }
            if existing.token == lease.token {
                existing.expires_at = now + ttl;
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn supports_extend(&self) -> bool {
        true
    }
}

#[async_trait]
impl PubSubBackend for LocalCacheBackend {
    async fn publish(&self, channel: &str, payload: String) -> Result<(), CacheError> {
        self.publish_counted(channel, payload).await.map(|_| ())
    }

    async fn publish_counted(
        &self,
        channel: &str,
        payload: String,
    ) -> Result<Option<u64>, CacheError> {
        let sender = {
            let mut guard = self.channels.lock();
            guard
                .entry(channel.to_string())
                .or_insert_with(|| broadcast::channel(256).0)
                .clone()
        };
        // Sent to nobody when nobody subscribes.
        let reached = sender.send(payload).unwrap_or(0);
        Ok(Some(u64::try_from(reached).unwrap_or(u64::MAX)))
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

/// Compare-and-set lease extension on Valkey (`GET == token -> PEXPIRE`):
/// extends `KEYS[1]` by `ARGV[2]` milliseconds only if it still holds owner
/// token `ARGV[1]`, returning `1` when extended and `0` when lost or expired.
pub const EXTEND_LOCK_LUA: &str =
    "if redis.call('get', KEYS[1]) == ARGV[1] then return redis.call('pexpire', KEYS[1], ARGV[2]) else return 0 end";

/// Node's take of a single-use value (`GlobalCache.getAndDeleteString`): `GET`
/// then `DEL` in one script, which works on servers older than `GETDEL` too.
const TAKE_LUA: &str =
    "local value = redis.call('GET', KEYS[1]); if value then redis.call('DEL', KEYS[1]); end; return value";

/// Atomically adds `ARGV[1]` to `KEYS[1]` (`INCRBY`) and sets its millisecond
/// expiry (`PEXPIRE`) only when the key has no expiry yet (`PTTL < 0`, i.e.,
/// just created or missing a TTL), so subsequent increments never extend the
/// window.
pub const INCREMENT_WITH_EXPIRY_LUA: &str =
    "local count = redis.call('INCRBY', KEYS[1], ARGV[1]); if redis.call('PTTL', KEYS[1]) < 0 then redis.call('PEXPIRE', KEYS[1], ARGV[2]); end; return count";

/// Node's `GlobalCache.incrementIfBelow` script, byte for byte: `-1` when
/// `KEYS[1]` holds `ARGV[1]` or more already, otherwise the count after an
/// `INCR`, the key's expiry set to `ARGV[2]` seconds on the first one.
pub const INCREMENT_IF_BELOW_LUA: &str = "local current = tonumber(redis.call('GET', KEYS[1]) or '0') if current >= tonumber(ARGV[1]) then return -1 end local count = redis.call('INCR', KEYS[1]) if count == 1 then redis.call('EXPIRE', KEYS[1], ARGV[2]) end return count";

/// Node's `QueueWorkflow.INCREMENT_IF_EXISTS_LUA`: increments `KEYS[1]` by 1
/// only if it already exists, returning `-1` otherwise.
pub const INCREMENT_IF_EXISTS_LUA: &str =
    "if redis.call('EXISTS', KEYS[1]) == 1 then return redis.call('INCR', KEYS[1]) end return -1";

/// Node's `GlobalCache.setStringIfChanged` atomic compare-and-set with millisecond TTL:
/// returns `0` when `KEYS[1]` already equals `ARGV[1]`, otherwise sets `ARGV[1]` with
/// `PX ARGV[2]` and returns `1`.
pub const SET_STRING_IF_CHANGED_LUA: &str = "if redis.call('GET', KEYS[1]) == ARGV[1] then return 0 else redis.call('SET', KEYS[1], ARGV[1], 'PX', ARGV[2]) return 1 end";

/// Multi-replica Valkey/Redis implementation using `fred`.
#[derive(Clone)]
pub struct ValkeyCacheBackend {
    client: Client,
    /// Subscribes its channels again after each reconnection (`ValkeySubscriptions`).
    subscriber: SubscriberClient,
}

impl std::fmt::Debug for ValkeyCacheBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ValkeyCacheBackend")
            .field("id", &self.client.id())
            .finish()
    }
}

impl ValkeyCacheBackend {
    /// Connects to Valkey/Redis at `url` (e.g. `redis://127.0.0.1:6379`, or
    /// `rediss://...` for TLS, trusting the web PKI roots).
    pub async fn connect(url: &str) -> Result<Self, CacheError> {
        Self::connect_with_tls(url, &ValkeyTls::default()).await
    }

    /// Connects as [`connect`](Self::connect) does, a TLS `url` using `tls` as Node's
    /// `tls.connect` uses the options `Redis.ts` passes it: trusting the CA alone when one
    /// is set, else the web PKI roots (Mozilla's, as Node's bundled roots are), and
    /// presenting the client certificate when its key is set too, with or without a CA.
    /// A plaintext `url` leaves `tls` unused.
    ///
    /// # Errors
    ///
    /// Besides a URL `fred` does not read or a server it cannot reach, a TLS `url` fails
    /// when a CA or client certificate holds no PEM certificate, or a key no PEM private
    /// key.
    pub async fn connect_with_tls(url: &str, tls: &ValkeyTls) -> Result<Self, CacheError> {
        Self::connect_with(url, tls, ValkeyTimeouts::default()).await
    }

    /// Connects as [`connect_with_tls`](Self::connect_with_tls) does, each
    /// connection taking at most `timeouts.connect`, and each command of the
    /// command client `timeouts.command`; the subscriber's wait for messages
    /// is never cut short.
    ///
    /// # Errors
    ///
    /// As [`connect_with_tls`](Self::connect_with_tls).
    pub async fn connect_with(
        url: &str,
        tls: &ValkeyTls,
        timeouts: ValkeyTimeouts,
    ) -> Result<Self, CacheError> {
        let config = valkey_config(url, tls)?;
        let client = client_builder(config.clone(), timeouts.connect, timeouts.command).build()?;
        client.init().await?;
        let subscriber =
            client_builder(config, timeouts.connect, None).build_subscriber_client()?;
        subscriber.init().await?;
        let _resubscribing = subscriber.manage_subscriptions();
        Ok(Self { client, subscriber })
    }

    /// Records the connection of the client the cache's commands go through as the Valkey
    /// client `client` (`redis.client`, Node's `primary`): each reconnection it makes from now
    /// on, and whether it is connected each time the metrics are sent (`recordReconnect`,
    /// `registerRedisConnectionGauge`). The server calls it for the one connection it keeps;
    /// its subscriber's, as Node's `ValkeySubscriptions`', is not counted.
    pub fn record_connection_metrics(&self, client: &'static str) {
        let _reconnects = self.client.on_reconnect(move |_server| async move {
            count_valkey_reconnect(client);
            Ok(())
        });
        let connection = self.client.clone();
        observe_valkey_connection(client, move || connection.is_connected());
    }

    /// The client the cache's commands go through, connected as it was:
    /// for what keeps keys of its own on the same Valkey (the workers' run
    /// history, say) without a connection, or TLS settings, of its own.
    /// Clones of it share its connection.
    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Every field of the hash at `key`, with its value (`HGETALL`); none
    /// when no hash is there. Read with a script, which answers a flat list
    /// whatever protocol the connection speaks.
    pub async fn hash_entries(&self, key: &str) -> Result<HashMap<String, String>, CacheError> {
        let flat: Vec<String> = self
            .client
            .eval(HGETALL_LUA, vec![key.to_string()], Vec::<String>::new())
            .await?;
        let mut entries = HashMap::with_capacity(flat.len() / 2);
        let mut flat = flat.into_iter();
        while let (Some(field), Some(value)) = (flat.next(), flat.next()) {
            entries.insert(field, value);
        }
        Ok(entries)
    }

    /// Sets `field` of the hash at `key` to `value`, and the hash to expire
    /// `ttl` after (`HSET` then `EXPIRE`, at once).
    pub async fn hash_set_with_expiry(
        &self,
        key: &str,
        field: &str,
        value: &str,
        ttl: Duration,
    ) -> Result<(), CacheError> {
        let _: i64 = self
            .client
            .eval(
                HSET_EXPIRE_LUA,
                vec![key.to_string()],
                vec![
                    field.to_string(),
                    value.to_string(),
                    ttl.as_secs().max(1).to_string(),
                ],
            )
            .await?;
        Ok(())
    }

    /// Takes `fields` out of the hash at `key` (`HDEL`): how many were there.
    pub async fn hash_delete(&self, key: &str, fields: &[String]) -> Result<u64, CacheError> {
        if fields.is_empty() {
            return Ok(0);
        }
        let removed: i64 = self
            .client
            .eval(HDEL_LUA, vec![key.to_string()], fields.to_vec())
            .await?;
        Ok(u64::try_from(removed).unwrap_or(0))
    }

    /// Adds `by` to `field` of the hash at `key`, and the hash to expire
    /// `ttl` after (`HINCRBY` then `EXPIRE`, at once): the field's count now.
    pub async fn hash_increment_with_expiry(
        &self,
        key: &str,
        field: &str,
        by: i64,
        ttl: Duration,
    ) -> Result<i64, CacheError> {
        Ok(self
            .client
            .eval(
                HINCRBY_EXPIRE_LUA,
                vec![key.to_string()],
                vec![
                    field.to_string(),
                    by.to_string(),
                    ttl.as_secs().max(1).to_string(),
                ],
            )
            .await?)
    }

    /// Pushes `value` to the front of the list at `key`, keeps its first
    /// `keep` items, and the list to expire `ttl` after (`LPUSH`, `LTRIM`
    /// and `EXPIRE`, at once).
    pub async fn list_push_front_kept(
        &self,
        key: &str,
        value: &str,
        keep: usize,
        ttl: Duration,
    ) -> Result<(), CacheError> {
        let _: i64 = self
            .client
            .eval(
                LPUSH_TRIM_EXPIRE_LUA,
                vec![key.to_string()],
                vec![
                    value.to_string(),
                    keep.saturating_sub(1).to_string(),
                    ttl.as_secs().max(1).to_string(),
                ],
            )
            .await?;
        Ok(())
    }

    /// The items of the list at `key` from `start` to `stop`, both kept, as
    /// `LRANGE` counts them; none when no list is there.
    pub async fn list_range(
        &self,
        key: &str,
        start: i64,
        stop: i64,
    ) -> Result<Vec<String>, CacheError> {
        Ok(self
            .client
            .eval(
                LRANGE_LUA,
                vec![key.to_string()],
                vec![start.to_string(), stop.to_string()],
            )
            .await?)
    }

    /// Adds `member` to the set at `key`, and the set to expire `ttl` after
    /// (`SADD` then `EXPIRE`, at once).
    pub async fn set_add_with_expiry(
        &self,
        key: &str,
        member: &str,
        ttl: Duration,
    ) -> Result<(), CacheError> {
        let _: i64 = self
            .client
            .eval(
                SADD_EXPIRE_LUA,
                vec![key.to_string()],
                vec![member.to_string(), ttl.as_secs().max(1).to_string()],
            )
            .await?;
        Ok(())
    }

    /// Sets `key` to `value` unless it holds one, and its expiry to `ttl`
    /// either way (`SET NX EX`, then `EXPIRE`, at once): when something
    /// began, kept while it goes on.
    pub async fn keep_first_with_expiry(
        &self,
        key: &str,
        value: &str,
        ttl: Duration,
    ) -> Result<(), CacheError> {
        let _: i64 = self
            .client
            .eval(
                SET_NX_EXPIRE_LUA,
                vec![key.to_string()],
                vec![value.to_string(), ttl.as_secs().max(1).to_string()],
            )
            .await?;
        Ok(())
    }

    /// Takes `members` out of the set at `key` (`SREM`); nothing to take is
    /// no command.
    pub async fn set_remove(&self, key: &str, members: &[String]) -> Result<(), CacheError> {
        if members.is_empty() {
            return Ok(());
        }
        let _: i64 = self
            .client
            .eval(SREM_LUA, vec![key.to_string()], members.to_vec())
            .await?;
        Ok(())
    }

    /// Every member of the set at `key` (`SMEMBERS`); none when no set is
    /// there. Read with a script, which answers a flat list whatever
    /// protocol the connection speaks.
    pub async fn set_members(&self, key: &str) -> Result<Vec<String>, CacheError> {
        Ok(self
            .client
            .eval(SMEMBERS_LUA, vec![key.to_string()], Vec::<String>::new())
            .await?)
    }

    /// The value at each of `keys`, in their order (`MGET`): none where no
    /// value is.
    pub async fn get_many(&self, keys: &[String]) -> Result<Vec<Option<String>>, CacheError> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let started = Instant::now();
        let res: Result<Vec<Option<String>>, fred::error::Error> =
            self.client.mget(keys.to_vec()).await;
        record_redis_op("MGET", started.elapsed(), &res);
        Ok(res?)
    }

    /// The `server` section of the server's `INFO`, as it answers it: which
    /// server it is, and its release.
    pub async fn server_info(&self) -> Result<String, CacheError> {
        self.info_section("server").await
    }

    /// One named section of the server's `INFO` (`stats`, `errorstats`, `server`, ...).
    pub async fn info_section(&self, section: &str) -> Result<String, CacheError> {
        self.info_of(vec![section.to_string()]).await
    }

    /// The server's `INFO`, its default sections, as it answers it.
    pub async fn info(&self) -> Result<String, CacheError> {
        self.info_of(Vec::new()).await
    }

    /// Reads one parameter via `CONFIG GET <param>`, returning `None` if absent.
    pub async fn config_get(&self, param: &str) -> Result<Option<String>, CacheError> {
        let reply: fred::types::Value = self
            .client
            .custom(
                fred::types::CustomCommand::new_static(
                    "CONFIG",
                    fred::types::ClusterHash::Random,
                    false,
                ),
                vec!["GET", param],
            )
            .await?;
        let values = reply.into_array();
        Ok(values.get(1).and_then(valkey_reply_to_string))
    }

    /// Reads up to `count` recent slow commands via `SLOWLOG GET <count>`.
    pub async fn slowlog_get(&self, count: usize) -> Result<Vec<ValkeySlowlogEntry>, CacheError> {
        let reply: fred::types::Value = self
            .client
            .custom(
                fred::types::CustomCommand::new_static(
                    "SLOWLOG",
                    fred::types::ClusterHash::Random,
                    false,
                ),
                vec!["GET".to_string(), count.to_string()],
            )
            .await?;
        let entries = reply
            .into_array()
            .into_iter()
            .filter_map(parse_slowlog_entry)
            .collect();
        Ok(entries)
    }

    /// Reads up to `count` entries in reverse order from a stream (`XREVRANGE key end start COUNT count`).
    pub async fn xrevrange(
        &self,
        key: &str,
        end: &str,
        start: &str,
        count: usize,
    ) -> Result<Vec<(String, Vec<(String, String)>)>, CacheError> {
        let reply: fred::types::Value = self
            .client
            .custom(
                fred::types::CustomCommand::new_static(
                    "XREVRANGE",
                    fred::types::ClusterHash::FirstKey,
                    false,
                ),
                vec![
                    key.to_string(),
                    end.to_string(),
                    start.to_string(),
                    "COUNT".to_string(),
                    count.to_string(),
                ],
            )
            .await?;
        let mut out = Vec::new();
        for item in reply.into_array() {
            let mut parts = item.into_array().into_iter();
            let Some(id) = parts.next().as_ref().and_then(valkey_reply_to_string) else {
                continue;
            };
            let Some(fields_val) = parts.next() else {
                continue;
            };
            let raw_fields = fields_val.into_array();
            let mut pairs = Vec::with_capacity(raw_fields.len() / 2);
            let mut iter = raw_fields.into_iter();
            while let (Some(k), Some(v)) = (iter.next(), iter.next()) {
                if let (Some(k), Some(v)) = (valkey_reply_to_string(&k), valkey_reply_to_string(&v))
                {
                    pairs.push((k, v));
                }
            }
            out.push((id, pairs));
        }
        Ok(out)
    }

    async fn info_of(&self, sections: Vec<String>) -> Result<String, CacheError> {
        Ok(self
            .client
            .custom(
                fred::types::CustomCommand::new_static(
                    "INFO",
                    fred::types::ClusterHash::Random,
                    false,
                ),
                sections,
            )
            .await?)
    }

    /// The server's clock, in milliseconds since the epoch (`TIME`).
    pub async fn server_time_ms(&self) -> Result<i64, CacheError> {
        let (seconds, microseconds): (i64, i64) = self
            .client
            .custom(
                fred::types::CustomCommand::new_static(
                    "TIME",
                    fred::types::ClusterHash::Random,
                    false,
                ),
                Vec::<String>::new(),
            )
            .await?;
        Ok(seconds * 1000 + microseconds / 1000)
    }
}

/// One entry returned by Valkey's `SLOWLOG GET`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValkeySlowlogEntry {
    /// Entry identifier.
    pub id: i64,
    /// Unix timestamp in seconds when the command was processed.
    pub timestamp_secs: i64,
    /// Execution time in microseconds.
    pub duration_us: i64,
    /// Command and arguments as strings.
    pub args: Vec<String>,
    /// Client address (`host:port`), if reported by the server.
    pub client: Option<String>,
}

fn valkey_reply_to_string(value: &fred::types::Value) -> Option<String> {
    match value {
        fred::types::Value::String(text) => Some(text.to_string()),
        fred::types::Value::Bytes(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        fred::types::Value::Integer(n) => Some(n.to_string()),
        fred::types::Value::Double(f) => Some(f.to_string()),
        fred::types::Value::Boolean(b) => Some(b.to_string()),
        _ => None,
    }
}

fn valkey_reply_to_i64(value: &fred::types::Value) -> Option<i64> {
    match value {
        fred::types::Value::Integer(n) => Some(*n),
        fred::types::Value::String(text) => text.trim().parse().ok(),
        fred::types::Value::Bytes(bytes) => std::str::from_utf8(bytes).ok()?.trim().parse().ok(),
        _ => None,
    }
}

fn parse_slowlog_entry(entry: fred::types::Value) -> Option<ValkeySlowlogEntry> {
    let fields = entry.into_array();
    let id = fields.first().and_then(valkey_reply_to_i64)?;
    let timestamp_secs = fields.get(1).and_then(valkey_reply_to_i64)?;
    let duration_us = fields.get(2).and_then(valkey_reply_to_i64)?;
    let args = fields
        .get(3)
        .map(|val| {
            val.clone()
                .into_array()
                .into_iter()
                .filter_map(|arg| valkey_reply_to_string(&arg))
                .collect()
        })
        .unwrap_or_default();
    let client = fields
        .get(4)
        .and_then(valkey_reply_to_string)
        .filter(|c| !c.is_empty());
    Some(ValkeySlowlogEntry {
        id,
        timestamp_secs,
        duration_us,
        args,
        client,
    })
}

/// `HGETALL KEYS[1]`, as a flat list of fields and values.
const HGETALL_LUA: &str = "return redis.call('HGETALL', KEYS[1])";

/// `HSET KEYS[1] ARGV[1] ARGV[2]`, then `EXPIRE KEYS[1] ARGV[3]`.
const HSET_EXPIRE_LUA: &str = "redis.call('HSET', KEYS[1], ARGV[1], ARGV[2])
redis.call('EXPIRE', KEYS[1], ARGV[3])
return 1";

/// `HINCRBY KEYS[1] ARGV[1] ARGV[2]`, then `EXPIRE KEYS[1] ARGV[3]`.
const HINCRBY_EXPIRE_LUA: &str = "local count = redis.call('HINCRBY', KEYS[1], ARGV[1], ARGV[2])
redis.call('EXPIRE', KEYS[1], ARGV[3])
return count";

/// `LPUSH KEYS[1] ARGV[1]`, `LTRIM KEYS[1] 0 ARGV[2]`, then `EXPIRE KEYS[1] ARGV[3]`.
const LPUSH_TRIM_EXPIRE_LUA: &str = "redis.call('LPUSH', KEYS[1], ARGV[1])
redis.call('LTRIM', KEYS[1], 0, ARGV[2])
redis.call('EXPIRE', KEYS[1], ARGV[3])
return 1";

/// `LRANGE KEYS[1] ARGV[1] ARGV[2]`.
const LRANGE_LUA: &str = "return redis.call('LRANGE', KEYS[1], ARGV[1], ARGV[2])";

/// `HDEL KEYS[1]` of every field in `ARGV`.
const HDEL_LUA: &str = "return redis.call('HDEL', KEYS[1], unpack(ARGV))";

/// `SADD KEYS[1] ARGV[1]`, then `EXPIRE KEYS[1] ARGV[2]`.
const SADD_EXPIRE_LUA: &str = "redis.call('SADD', KEYS[1], ARGV[1])
redis.call('EXPIRE', KEYS[1], ARGV[2])
return 1";

/// `SREM KEYS[1]` of every member in `ARGV`.
const SREM_LUA: &str = "return redis.call('SREM', KEYS[1], unpack(ARGV))";

/// `SMEMBERS KEYS[1]`.
const SMEMBERS_LUA: &str = "return redis.call('SMEMBERS', KEYS[1])";

/// `SET KEYS[1] ARGV[1] EX ARGV[2] NX`, then `EXPIRE KEYS[1] ARGV[2]`.
const SET_NX_EXPIRE_LUA: &str = "redis.call('SET', KEYS[1], ARGV[1], 'EX', ARGV[2], 'NX')
redis.call('EXPIRE', KEYS[1], ARGV[2])
return 1";

/// A builder of a client of `config` whose connections take at most
/// `connect`, and its commands `command` (none: no limit).
/// How a client reconnects after its connection drops (`Redis.computeRetryDelay`'s
/// `retryStrategy`): for as long as it takes, the wait doubling from 50 ms up to 5 s, with
/// fred's jitter. Without a policy fred never reconnects, and every command after a dropped
/// connection fails until the process restarts (#15571).
fn reconnect_policy() -> ReconnectPolicy {
    ReconnectPolicy::new_exponential(0, 50, 5_000, 2)
}

fn client_builder(config: Config, connect: Duration, command: Option<Duration>) -> Builder {
    let mut builder = Builder::from_config(config);
    builder
        .with_connection_config(|connection| connection.connection_timeout = connect)
        .with_performance_config(|performance| {
            performance.default_command_timeout = command.unwrap_or(Duration::ZERO);
        })
        .set_policy(reconnect_policy());
    builder
}

/// The client configuration for `url`. fred gives a TLS URL a connector made with
/// `ClientConfig::builder()`, which panics in a binary holding both of rustls' crypto
/// providers (ring comes with reqwest) when none was installed: a TLS URL is read with
/// its plaintext scheme instead, and connects through a client on aws-lc-rs named
/// outright, made from `tls`.
fn valkey_config(url: &str, tls: &ValkeyTls) -> Result<Config, CacheError> {
    let Some(plaintext_url) = without_tls_scheme(url) else {
        return parse_plaintext_valkey_config(url);
    };
    let mut config = parse_plaintext_valkey_config(&plaintext_url)?;
    name_ipv6_servers_by_address(&mut config.server);
    config.tls = Some(TlsConnector::from(tls_client_config(tls)?).into());
    Ok(config)
}

/// Parses a plaintext Valkey/Redis URL into `fred::Config`, handling Sentinel
/// `node=` query parameters including IPv6 literals (`node=[fd00::2]:26379`)
/// and preserving configured Sentinel node order.
fn parse_plaintext_valkey_config(url: &str) -> Result<Config, CacheError> {
    let is_sentinel = url
        .split_once("://")
        .map(|(scheme, _)| scheme.to_ascii_lowercase())
        .is_some_and(|scheme| scheme == "redis-sentinel" || scheme == "valkey-sentinel");
    if !is_sentinel {
        return Ok(Config::from_url(url)?);
    }

    let url_no_fragment = url.split('#').next().unwrap_or(url);
    let Some((base, query)) = url_no_fragment.split_once('?') else {
        return Ok(Config::from_url(url_no_fragment)?);
    };

    let mut extra_nodes = Vec::new();
    let mut kept_params = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if key == "node" {
            let decoded = percent_decode_str(value)
                .decode_utf8()
                .map_err(|err| CacheError::Backend(format!("invalid sentinel node: {err}")))?;
            extra_nodes.push(parse_sentinel_node_param(&decoded)?);
        } else {
            kept_params.push(pair);
        }
    }

    let rebuilt = if kept_params.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", kept_params.join("&"))
    };
    let mut config = Config::from_url(&rebuilt)?;
    if let ServerConfig::Sentinel { ref mut hosts, .. } = config.server {
        hosts.extend(extra_nodes);
    }
    Ok(config)
}

/// Parses a `node=<host>:<port>` Sentinel query parameter, accepting both
/// `host:port` and bracketed IPv6 `[fd00::2]:26379`.
fn parse_sentinel_node_param(value: &str) -> Result<Server, CacheError> {
    let trimmed = value.trim();
    if let Some(after_open) = trimmed.strip_prefix('[') {
        let Some(closing) = after_open.find(']') else {
            return Err(CacheError::Backend(format!(
                "Invalid host:port for sentinel node: {value}"
            )));
        };
        let host = &after_open[..closing];
        let rest = &after_open[closing + 1..];
        let port_str = rest.strip_prefix(':').ok_or_else(|| {
            CacheError::Backend(format!("Invalid host:port for sentinel node: {value}"))
        })?;
        let port = port_str.parse::<u16>().map_err(|_| {
            CacheError::Backend(format!("Invalid host:port for sentinel node: {value}"))
        })?;
        if host.is_empty() || port == 0 {
            return Err(CacheError::Backend(format!(
                "Invalid host:port for sentinel node: {value}"
            )));
        }
        return Ok(Server::new(format!("[{host}]"), port));
    }
    let Some((host, port_str)) = trimmed.rsplit_once(':') else {
        return Err(CacheError::Backend(format!(
            "Invalid host:port for sentinel node: {value}"
        )));
    };
    if host.is_empty() || host.contains(':') {
        return Err(CacheError::Backend(format!(
            "Invalid host:port for sentinel node: {value}"
        )));
    }
    let port = port_str.parse::<u16>().map_err(|_| {
        CacheError::Backend(format!("Invalid host:port for sentinel node: {value}"))
    })?;
    if port == 0 {
        return Err(CacheError::Backend(format!(
            "Invalid host:port for sentinel node: {value}"
        )));
    }
    Ok(Server::new(host.to_string(), port))
}

/// fred names a TLS server by its host, which keeps an IPv6 literal's brackets
/// (`[fd00::5]`) and so is neither a DNS name nor an address to rustls: such a server is
/// named by its address alone (`fd00::5`), the name Node checks its certificate against.
fn name_ipv6_servers_by_address(servers: &mut ServerConfig) {
    let servers = match servers {
        ServerConfig::Centralized { server } => std::slice::from_mut(server),
        ServerConfig::Clustered { hosts, .. } | ServerConfig::Sentinel { hosts, .. } => {
            hosts.as_mut_slice()
        }
    };
    for server in servers {
        if let Some(address) = server
            .host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
        {
            server.tls_server_name = Some(address.to_string().into());
        }
    }
}

/// `url` with its TLS scheme (`rediss`, `valkeys`, or their `-cluster` and `-sentinel`
/// forms, in any case) swapped for the plaintext one; `None` when it asks for no TLS.
fn without_tls_scheme(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let plaintext = match scheme.strip_prefix("rediss") {
        Some(form) => format!("redis{form}"),
        None => format!("valkey{}", scheme.strip_prefix("valkeys")?),
    };
    Some(format!("{plaintext}://{rest}"))
}

/// A TLS client on aws-lc-rs, the workspace's provider, trusting and presenting what
/// `tls` holds. OpenSSL, under Node, presents a client certificate only with its key.
fn tls_client_config(tls: &ValkeyTls) -> Result<rustls::ClientConfig, fred::error::Error> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(trusted_roots(tls.ca.as_deref())?);
    match (tls.cert.as_deref(), tls.key.as_deref()) {
        (Some(cert), Some(key)) => {
            Ok(config.with_client_auth_cert(client_certificates(cert)?, client_key(key)?)?)
        }
        _ => Ok(config.with_no_client_auth()),
    }
}

/// The certificates `ca` holds when it is set, else this process's roots (the web
/// PKI's and those of the file `NODE_EXTRA_CA_CERTS` names), as Node's `tls.connect`
/// trusts them without a `ca`.
fn trusted_roots(ca: Option<&str>) -> Result<Arc<rustls::RootCertStore>, fred::error::Error> {
    let Some(pem) = ca else {
        return Ok(TrustRoots::of_process().store());
    };
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(pem_certificates(pem));
    if roots.is_empty() {
        return Err(tls_setting_error("VALKEY_TLS_CA holds no PEM certificate"));
    }
    Ok(Arc::new(roots))
}

/// The client certificate chain in `pem`, leaf first.
fn client_certificates(pem: &str) -> Result<Vec<CertificateDer<'static>>, fred::error::Error> {
    let chain = pem_certificates(pem);
    if chain.is_empty() {
        return Err(tls_setting_error(
            "VALKEY_TLS_CERT holds no PEM certificate",
        ));
    }
    Ok(chain)
}

/// The first private key in `pem` (PKCS #8, PKCS #1 or SEC 1, as OpenSSL reads them).
fn client_key(pem: &str) -> Result<PrivateKeyDer<'static>, fred::error::Error> {
    PrivateKeyDer::from_pem_slice(pem.as_bytes())
        .map_err(|_| tls_setting_error("VALKEY_TLS_KEY holds no PEM private key"))
}

/// The certificates in `pem`: sections of other kinds are skipped, as OpenSSL skips them
/// for Node, and reading stops at a section that does not decode.
fn pem_certificates(pem: &str) -> Vec<CertificateDer<'static>> {
    CertificateDer::pem_slice_iter(pem.as_bytes())
        .map_while(Result::ok)
        .collect()
}

/// An error naming a TLS setting that cannot be used, by its VALKEY_ name (which stands
/// for its deprecated REDIS_ one too).
fn tls_setting_error(details: &'static str) -> fred::error::Error {
    fred::error::Error::new(ErrorKind::Tls, details)
}

#[async_trait]
impl CacheBackend for ValkeyCacheBackend {
    /// Each lookup counted as a hit, a miss or an error (`GlobalCache.getString`).
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        let started = Instant::now();
        let found: Result<Option<String>, fred::error::Error> = self.client.get(key).await;
        record_redis_op("GET", started.elapsed(), &found);
        let outcome = match &found {
            Ok(Some(_)) => CacheOutcome::Hit,
            Ok(None) => CacheOutcome::Miss,
            Err(_) => CacheOutcome::Error,
        };
        count_shared_cache_lookups(outcome, 1);
        Ok(found?)
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        let px = i64::try_from(ttl.as_millis().max(1)).unwrap_or(i64::MAX);
        let started = Instant::now();
        let res: Result<(), fred::error::Error> = self
            .client
            .set(key, value, Some(Expiration::PX(px)), None, false)
            .await;
        record_redis_op("SET", started.elapsed(), &res);
        res?;
        Ok(())
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        let started = Instant::now();
        let res: Result<i64, fred::error::Error> = self.client.del(key).await;
        record_redis_op("DEL", started.elapsed(), &res);
        let _ = res?;
        Ok(())
    }

    fn as_valkey(&self) -> Option<&ValkeyCacheBackend> {
        Some(self)
    }
}

#[async_trait]
impl AtomicCacheBackend for ValkeyCacheBackend {
    async fn set_if_absent(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<bool, CacheError> {
        let px = i64::try_from(ttl.as_millis().max(1)).unwrap_or(i64::MAX);
        let started = Instant::now();
        let stored: Result<Option<String>, fred::error::Error> = self
            .client
            .set(
                key,
                value,
                Some(Expiration::PX(px)),
                Some(SetOptions::NX),
                false,
            )
            .await;
        record_redis_op("SET", started.elapsed(), &stored);
        Ok(stored?.is_some())
    }

    async fn take(&self, key: &str) -> Result<Option<String>, CacheError> {
        let no_args: Vec<&str> = Vec::new();
        let started = Instant::now();
        let res: Result<Option<String>, fred::error::Error> =
            self.client.eval(TAKE_LUA, vec![key], no_args).await;
        record_redis_op("EVAL", started.elapsed(), &res);
        Ok(res?)
    }

    async fn delete_if_value(&self, key: &str, expected: &str) -> Result<bool, CacheError> {
        let started = Instant::now();
        let deleted: Result<i64, fred::error::Error> = self
            .client
            .eval(RELEASE_LOCK_LUA, vec![key], vec![expected])
            .await;
        record_redis_op("EVAL", started.elapsed(), &deleted);
        Ok(deleted? == 1)
    }

    async fn increment_by_with_expiry(
        &self,
        key: &str,
        delta: u64,
        ttl: Duration,
    ) -> Result<u64, CacheError> {
        let delta_i64 = i64::try_from(delta).map_err(|_| {
            CacheError::Backend("ERR value is not an integer or out of range".to_string())
        })?;
        let px = i64::try_from(ttl.as_millis().max(1)).unwrap_or(i64::MAX);
        let started = Instant::now();
        let count: Result<i64, fred::error::Error> = self
            .client
            .eval(INCREMENT_WITH_EXPIRY_LUA, vec![key], vec![delta_i64, px])
            .await;
        record_redis_op("EVAL", started.elapsed(), &count);
        Ok(u64::try_from(count?).unwrap_or(0))
    }

    async fn increment_if_below(
        &self,
        key: &str,
        limit: u64,
        ttl: Duration,
    ) -> Result<Option<u64>, CacheError> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        // `EXPIRE` takes whole seconds, as Node's `expiresInSeconds` gives them.
        let seconds = i64::try_from(ttl.as_secs().max(1)).unwrap_or(i64::MAX);
        let started = Instant::now();
        let count: Result<i64, fred::error::Error> = self
            .client
            .eval(INCREMENT_IF_BELOW_LUA, vec![key], vec![limit, seconds])
            .await;
        record_redis_op("EVAL", started.elapsed(), &count);
        Ok(u64::try_from(count?).ok())
    }

    async fn increment_if_exists(&self, key: &str) -> Result<Option<u64>, CacheError> {
        let no_args: Vec<&str> = Vec::new();
        let count: i64 = self
            .client
            .eval(INCREMENT_IF_EXISTS_LUA, vec![key], no_args)
            .await?;
        Ok(u64::try_from(count).ok())
    }

    async fn set_if_changed(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<bool, CacheError> {
        let px = i64::try_from(ttl.as_millis().max(1)).unwrap_or(i64::MAX);
        let changed: i64 = self
            .client
            .eval(
                SET_STRING_IF_CHANGED_LUA,
                vec![key],
                vec![value, px.to_string()],
            )
            .await?;
        Ok(changed == 1)
    }

    async fn start_paced_attempt(
        &self,
        key: &str,
        now_ms: i64,
        pace: &AttemptPace,
    ) -> Result<PacedAttempt, CacheError> {
        let seconds = pace.forgotten_after.as_secs().max(1);
        let args = vec![
            now_ms,
            i64::from(pace.before_waiting),
            millis(pace.first_wait),
            millis(pace.longest_wait),
            i64::try_from(seconds).unwrap_or(i64::MAX),
        ];
        let started = Instant::now();
        let answer: Result<Vec<i64>, fred::error::Error> = self
            .client
            .eval(START_PACED_ATTEMPT_LUA, vec![key], args)
            .await;
        record_redis_op("EVAL", started.elapsed(), &answer);
        read_answer(&answer?)
            .ok_or_else(|| CacheError::Backend("the attempts in a row cannot be read".to_string()))
    }

    async fn count_failed_sign_in(
        &self,
        key: &str,
        now_ms: i64,
        bound: &FailedSignInBound,
    ) -> Result<FailedSignInCount, CacheError> {
        let seconds = bound.kept_for.as_secs().max(1);
        let args = vec![
            now_ms,
            millis(bound.window),
            i64::try_from(bound.recorded_per_window).unwrap_or(i64::MAX),
            i64::try_from(seconds).unwrap_or(i64::MAX),
        ];
        let started = Instant::now();
        let answer: Result<Vec<i64>, fred::error::Error> = self
            .client
            .eval(COUNT_FAILED_SIGN_IN_LUA, vec![key], args)
            .await;
        record_redis_op("EVAL", started.elapsed(), &answer);
        failed_sign_ins::read_answer(&answer?)
            .ok_or_else(|| CacheError::Backend("the failed sign-ins cannot be read".to_string()))
    }
}

#[async_trait]
impl DistributedLock for ValkeyCacheBackend {
    async fn acquire(&self, key: &str, ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        let token = Uuid::new_v4().to_string();
        let px = i64::try_from(ttl.as_millis().max(1)).unwrap_or(i64::MAX);
        let started = Instant::now();
        let acquired: Result<Option<String>, fred::error::Error> = self
            .client
            .set(
                key,
                token.as_str(),
                Some(Expiration::PX(px)),
                Some(SetOptions::NX),
                false,
            )
            .await;
        record_redis_op("SET", started.elapsed(), &acquired);
        Ok(acquired?.map(|_| LockLease {
            key: key.to_string(),
            token,
        }))
    }

    async fn release(&self, lease: &LockLease) -> Result<bool, CacheError> {
        let started = Instant::now();
        let deleted: Result<i64, fred::error::Error> = self
            .client
            .eval(
                RELEASE_LOCK_LUA,
                vec![lease.key.as_str()],
                vec![lease.token.as_str()],
            )
            .await;
        record_redis_op("EVAL", started.elapsed(), &deleted);
        Ok(deleted? == 1)
    }

    async fn extend(&self, lease: &LockLease, ttl: Duration) -> Result<bool, CacheError> {
        let px = i64::try_from(ttl.as_millis().max(1))
            .unwrap_or(i64::MAX)
            .to_string();
        let started = Instant::now();
        let extended: Result<i64, fred::error::Error> = self
            .client
            .eval(
                EXTEND_LOCK_LUA,
                vec![lease.key.as_str()],
                vec![lease.token.as_str(), px.as_str()],
            )
            .await;
        record_redis_op("EVAL", started.elapsed(), &extended);
        Ok(extended? == 1)
    }

    fn supports_extend(&self) -> bool {
        true
    }
}

#[async_trait]
impl PubSubBackend for ValkeyCacheBackend {
    async fn publish(&self, channel: &str, payload: String) -> Result<(), CacheError> {
        let _: i64 = self.client.publish(channel, payload).await?;
        Ok(())
    }

    async fn publish_counted(
        &self,
        channel: &str,
        payload: String,
    ) -> Result<Option<u64>, CacheError> {
        // The clients subscribed to the channel that it reached.
        let reached: i64 = self.client.publish(channel, payload).await?;
        Ok(Some(u64::try_from(reached).unwrap_or(0)))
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

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A certificate made for one test, and its key, as PEM.
    fn certificate(name: &str) -> Result<(String, String), rcgen::Error> {
        let made = rcgen::generate_simple_self_signed(vec![name.to_string()])?;
        Ok((made.cert.pem(), made.signing_key.serialize_pem()))
    }

    #[test]
    fn a_ca_replaces_the_web_pki_roots_rather_than_adding_to_them() -> TestResult {
        assert_eq!(
            trusted_roots(None)?.len(),
            webpki_roots::TLS_SERVER_ROOTS.len()
        );
        let (first, _) = certificate("first.ca.test")?;
        let (second, _) = certificate("second.ca.test")?;
        assert_eq!(trusted_roots(Some(&format!("{first}{second}")))?.len(), 2);
        Ok(())
    }

    #[test]
    fn a_client_certificate_is_presented_with_its_key_whether_or_not_a_ca_is_set() -> TestResult {
        let (ca, _) = certificate("ca.test")?;
        let (cert, key) = certificate("client.test")?;
        let presents = |tls: ValkeyTls| -> Result<bool, fred::error::Error> {
            Ok(tls_client_config(&tls)?
                .client_auth_cert_resolver
                .has_certs())
        };
        assert!(presents(ValkeyTls {
            ca: None,
            cert: Some(cert.clone()),
            key: Some(key.clone()),
        })?);
        assert!(presents(ValkeyTls {
            ca: Some(ca),
            cert: Some(cert.clone()),
            key: Some(key.clone()),
        })?);
        // Half a pair presents nothing: OpenSSL presents no certificate without its key.
        assert!(!presents(ValkeyTls {
            cert: Some(cert),
            ..ValkeyTls::default()
        })?);
        assert!(!presents(ValkeyTls {
            key: Some(key),
            ..ValkeyTls::default()
        })?);
        Ok(())
    }

    #[test]
    fn tls_servers_given_as_ipv6_literals_are_named_by_their_address() -> TestResult {
        let names = |url: &str| -> Result<Vec<Option<String>>, CacheError> {
            Ok(valkey_config(url, &ValkeyTls::default())?
                .server
                .hosts()
                .iter()
                .map(|server| server.tls_server_name.as_deref().map(str::to_string))
                .collect())
        };
        for url in [
            "rediss://[fd00::5]:6380",
            "rediss-cluster://[fd00::5]:6380",
            "valkeys-sentinel://[fd00::5]:26379?sentinelServiceName=primary",
        ] {
            assert_eq!(names(url)?, [Some("fd00::5".to_string())], "{url}");
        }
        // A DNS name or an IPv4 address already is a TLS server name, and a connection
        // without TLS needs none.
        assert_eq!(names("rediss://cache.example.com:6380")?, [None]);
        assert_eq!(names("rediss://10.0.0.5:6380")?, [None]);
        assert_eq!(names("redis://[fd00::5]:6380")?, [None]);
        // Multi-node IPv6 Sentinel URLs strip brackets for every Sentinel host's TLS server name.
        assert_eq!(
            names(
                "rediss-sentinel://[fd00::1]:26379?sentinelServiceName=mymaster&node=[fd00::2]:26380&node=[fd00::3]:26381"
            )?,
            [
                Some("fd00::1".to_string()),
                Some("fd00::2".to_string()),
                Some("fd00::3".to_string()),
            ]
        );
        Ok(())
    }

    #[test]
    fn parse_valkey_sentinels_matches_node_rules() {
        assert_eq!(
            parse_valkey_sentinels("sentinel-0.valkey:26379, sentinel-1.valkey:26380, sentinel-2"),
            vec![
                SentinelEndpoint {
                    host: "sentinel-0.valkey".to_string(),
                    port: 26379,
                },
                SentinelEndpoint {
                    host: "sentinel-1.valkey".to_string(),
                    port: 26380,
                },
                SentinelEndpoint {
                    host: "sentinel-2".to_string(),
                    port: DEFAULT_SENTINEL_PORT,
                },
            ]
        );
        // IPv6 literals, blank/trailing commas, invalid ports, and unclosed brackets.
        assert_eq!(
            parse_valkey_sentinels(
                " , [::1]:26380, [fd00::5], [fd00::6]:bad, [unclosed:26379, :26379, fd00::7, host:0, host:70000, "
            ),
            vec![
                SentinelEndpoint {
                    host: "::1".to_string(),
                    port: 26380,
                },
                SentinelEndpoint {
                    host: "fd00::5".to_string(),
                    port: DEFAULT_SENTINEL_PORT,
                },
                SentinelEndpoint {
                    host: "fd00::6".to_string(),
                    port: DEFAULT_SENTINEL_PORT,
                },
                SentinelEndpoint {
                    host: "fd00::7".to_string(),
                    port: DEFAULT_SENTINEL_PORT,
                },
                SentinelEndpoint {
                    host: "host".to_string(),
                    port: DEFAULT_SENTINEL_PORT,
                },
                SentinelEndpoint {
                    host: "host".to_string(),
                    port: DEFAULT_SENTINEL_PORT,
                },
            ]
        );
    }

    #[test]
    fn sentinel_config_preserves_order_ipv6_nodes_and_separate_auth() -> TestResult {
        let config = valkey_config(
            "redis-sentinel://appuser:app%40pass@[fd00::1]:26379/4?sentinelServiceName=my%20master&node=[fd00::2]:26380&node=sentinel-3.local:26381&sentinelUsername=suser&sentinelPassword=s%3Apass",
            &ValkeyTls::default(),
        )?;
        assert_eq!(config.username.as_deref(), Some("appuser"));
        assert_eq!(config.password.as_deref(), Some("app@pass"));
        assert_eq!(config.database, Some(4));
        match config.server {
            ServerConfig::Sentinel {
                hosts,
                service_name,
                username,
                password,
            } => {
                let pairs: Vec<(&str, u16)> = hosts.iter().map(|s| (&*s.host, s.port)).collect();
                assert_eq!(
                    pairs,
                    vec![
                        ("[fd00::1]", 26379),
                        ("[fd00::2]", 26380),
                        ("sentinel-3.local", 26381),
                    ]
                );
                assert_eq!(service_name, "my master");
                assert_eq!(username.as_deref(), Some("suser"));
                assert_eq!(password.as_deref(), Some("s:pass"));
            }
            other => return Err(format!("expected Sentinel server config, got {other:?}").into()),
        }
        // Malformed node query parameter fails cleanly.
        for bad in [
            "redis-sentinel://s0:26379?sentinelServiceName=m&node=no-port",
            "redis-sentinel://s0:26379?sentinelServiceName=m&node=s1:0",
            "redis-sentinel://s0:26379?sentinelServiceName=m&node=[::1",
            "redis-sentinel://s0:26379?sentinelServiceName=m&node=[::1]",
            "redis-sentinel://s0:26379?sentinelServiceName=m&node=:26379",
        ] {
            assert!(
                matches!(
                    valkey_config(bad, &ValkeyTls::default()),
                    Err(CacheError::Backend(_))
                ),
                "expected error for {bad}"
            );
        }
        Ok(())
    }

    /// The id Valkey knows `client`'s connection by (`CLIENT ID`).
    async fn connection_id(client: &impl ClientLike) -> Result<i64, fred::error::Error> {
        client
            .custom(
                fred::types::CustomCommand::new_static(
                    "CLIENT",
                    fred::types::ClusterHash::Random,
                    false,
                ),
                vec!["ID".to_string()],
            )
            .await
    }

    /// Closes the connection Valkey knows by `id` (`CLIENT KILL ID`), from `other`: no other
    /// client of a shared Valkey is touched.
    async fn close_connection(other: &Client, id: i64) -> Result<(), fred::error::Error> {
        let _: i64 = other
            .custom(
                fred::types::CustomCommand::new_static(
                    "CLIENT",
                    fred::types::ClusterHash::Random,
                    false,
                ),
                vec!["KILL".to_string(), "ID".to_string(), id.to_string()],
            )
            .await?;
        Ok(())
    }

    /// Both clients reconnect after their connection is closed, and the subscriber subscribes
    /// its channels again (#15571): commands go through, and what is published still arrives.
    #[tokio::test]
    async fn both_clients_reconnect_and_the_subscriber_subscribes_again() -> TestResult {
        let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") else {
            return Ok(());
        };
        let valkey = ValkeyCacheBackend::connect(&url).await?;
        let other = ValkeyCacheBackend::connect(&url).await?;
        let channel = format!("test-resubscribe-{}", Uuid::new_v4().simple());
        // Asked before it subscribes: a subscribed connection answers nothing else.
        let subscriber_id = connection_id(&valkey.subscriber).await?;
        let mut messages = valkey.subscribe(&channel).await?;

        close_connection(other.client(), connection_id(&valkey.client).await?).await?;
        close_connection(other.client(), subscriber_id).await?;

        // The command client answers again.
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut answered = false;
        while !answered && Instant::now() < deadline {
            answered = valkey.get(&channel).await.is_ok();
            if !answered {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        assert!(answered, "the command client did not reconnect");

        // And the subscriber hears the channel again.
        let mut heard = None;
        while heard.is_none() && Instant::now() < deadline {
            valkey.publish(&channel, "after".to_string()).await?;
            heard = tokio::time::timeout(Duration::from_millis(200), messages.recv())
                .await
                .ok()
                .flatten();
        }
        assert_eq!(heard.as_deref(), Some("after"));
        Ok(())
    }

    #[tokio::test]
    async fn increment_if_exists_and_set_if_changed_work_on_local_and_live_valkey() -> TestResult {
        async fn exercise<C: CacheBackend + AtomicCacheBackend>(
            cache: &C,
            prefix: &str,
        ) -> TestResult {
            let counter = format!("{prefix}:counter");
            assert_eq!(cache.increment_if_exists(&counter).await?, None);
            assert!(
                cache
                    .set_if_absent(&counter, "5".to_string(), Duration::from_secs(30))
                    .await?
            );
            assert_eq!(cache.increment_if_exists(&counter).await?, Some(6));
            assert_eq!(cache.increment_if_exists(&counter).await?, Some(7));
            // Subsequent NX seed must not clobber incremented counter.
            assert!(
                !cache
                    .set_if_absent(&counter, "5".to_string(), Duration::from_secs(30))
                    .await?
            );
            assert_eq!(cache.get(&counter).await?.as_deref(), Some("7"));

            let fence = format!("{prefix}:fence");
            assert!(
                cache
                    .set_if_changed(&fence, "fp-a".to_string(), Duration::from_millis(80))
                    .await?
            );
            assert!(
                !cache
                    .set_if_changed(&fence, "fp-a".to_string(), Duration::from_millis(80))
                    .await?
            );
            assert!(
                cache
                    .set_if_changed(&fence, "fp-b".to_string(), Duration::from_millis(80))
                    .await?
            );
            tokio::time::sleep(Duration::from_millis(120)).await;
            assert!(
                cache
                    .set_if_changed(&fence, "fp-b".to_string(), Duration::from_millis(80))
                    .await?
            );
            cache.delete(&counter).await?;
            cache.delete(&fence).await?;
            Ok(())
        }

        let local = LocalCacheBackend::new(64);
        exercise(&local, &format!("local-{}", Uuid::new_v4().simple())).await?;

        if let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") {
            let valkey = ValkeyCacheBackend::connect(&url).await?;
            exercise(&valkey, &format!("valkey-{}", Uuid::new_v4().simple())).await?;
        }
        Ok(())
    }
}
