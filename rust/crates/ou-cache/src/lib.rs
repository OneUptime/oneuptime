//! Unified `Cache`, `DistributedLock`, and `PubSub` traits with two backends:
//! - Single-node default: in-process `moka` cache + in-process lease lock +
//!   Tokio broadcast channels (**zero Valkey required**).
//! - Multi-replica HA mode: Valkey/Redis via `fred` (auto-enabled when
//!   `VALKEY_HOST` or `REDIS_HOST` is configured).
//!
//! [`redis_semaphore`] holds Node's `Semaphore` locks and permit pools (redis-semaphore's
//! `Mutex` and `Semaphore`), on Valkey as Node keeps them, or in the process.

mod copies;
mod kept_outside;
mod local_backend;
mod outage;
mod own_keys;
mod scripts;
#[cfg(feature = "testing")]
pub mod testing;
#[cfg(test)]
mod tests;
mod valkey_backend;

pub use copies::{CopiedKey, CopiedValue, WholeValue, FOR_GOOD};
/// What a script answers, as Valkey gives it.
pub use fred::types::Value as ScriptAnswer;
pub use kept_outside::KeptStore;
pub use local_backend::*;
pub use outage::LockWhileAwayToo;
pub use own_keys::{OwnKeys, StreamEntry};
pub use scripts::{CacheScript, CacheStructures, ScriptInput};
pub use valkey_backend::*;

mod failed_sign_ins;
mod paced_attempts;
mod sent_lines;

pub use failed_sign_ins::{FailedSignInBound, FailedSignInCount};
pub use paced_attempts::{AttemptPace, PacedAttempt};
pub use sent_lines::keep_sent_lines;

use async_trait::async_trait;
use ou_config::{ConfigError, ConfigWarning, EnvSource};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;

pub mod generations;
pub mod redis_semaphore;
pub mod renewable_lock;

pub use renewable_lock::{
    default_lock_refresh_interval, LockLostHandler, RenewableLockGuard, RenewableLockOptions,
};

/// Marker included in [`CacheError::Backend`] when a sealed value in PostgreSQL
/// (`ou_kept_values`) cannot be decrypted with the configured `ENCRYPTION_SECRET` /
/// `ENCRYPTION_SECRET_PREVIOUS`.
pub const UNREADABLE_SEALED_VALUE_REASON: &str = "was encrypted with another ENCRYPTION_SECRET";

/// Cache, lock, and pub/sub errors.
#[derive(Debug, Error)]
pub enum CacheError {
    /// Valkey is away: nothing was asked of it, or no answer came. Whoever only saves work
    /// with the cache goes on without it.
    #[error("Valkey is away: {0}")]
    Away(String),
    /// Command execution error on the cache backend.
    #[error("cache backend error: {0}")]
    Backend(String),
}

impl CacheError {
    /// Whether it says that Valkey is away, and nothing about what was asked.
    pub fn is_away(&self) -> bool {
        matches!(self, Self::Away(_))
    }

    /// Whether the stored entry could not be decrypted with the active encryption keys
    /// (`ENCRYPTION_SECRET` / `ENCRYPTION_SECRET_PREVIOUS`).
    pub fn is_unreadable_sealed(&self) -> bool {
        matches!(self, Self::Backend(msg) if msg.contains(UNREADABLE_SEALED_VALUE_REASON))
    }
}

impl From<fred::error::Error> for CacheError {
    fn from(err: fred::error::Error) -> Self {
        if outage::is_away(&err) {
            Self::Away(err.to_string())
        } else {
            Self::Backend(err.to_string())
        }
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
    /// The TCP connection and its TLS handshake, and then Valkey's first answers on it
    /// (default 10 s each, as ioredis's `connectTimeout` and fred's own).
    pub connect: Duration,
    /// A command on the command client, never on the subscriber (default 5 s; Node's was
    /// 10 s): none when set to 0. A connection that leaves a command unanswered for as long
    /// is given up, and made again.
    pub command: Option<Duration>,
}

impl Default for ValkeyTimeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_millis(DEFAULT_VALKEY_CONNECT_TIMEOUT_MS),
            command: Some(Duration::from_millis(DEFAULT_VALKEY_COMMAND_TIMEOUT_MS)),
        }
    }
}

/// How long a connection to Valkey may take when nothing says (ms).
pub const DEFAULT_VALKEY_CONNECT_TIMEOUT_MS: u64 = 10_000;

/// How long a command to Valkey may take when nothing says (ms).
pub const DEFAULT_VALKEY_COMMAND_TIMEOUT_MS: u64 = 5_000;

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
            i64::try_from(DEFAULT_VALKEY_COMMAND_TIMEOUT_MS).unwrap_or(i64::MAX),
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

pub(crate) fn cache_tls(env: &EnvSource) -> ValkeyTls {
    ValkeyTls {
        ca: cache_setting(env, "TLS_CA"),
        cert: cache_setting(env, "TLS_CERT"),
        key: cache_setting(env, "TLS_KEY"),
    }
}

pub(crate) fn format_credentials(env: &EnvSource) -> String {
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

pub(crate) fn format_database(database: u8) -> String {
    match database {
        0 => String::new(),
        db => format!("/{db}"),
    }
}

pub(crate) fn bracket_ipv6(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

/// The variable a cache setting is read from (`getCacheEnvVarName`): `VALKEY_<suffix>`,
/// or the deprecated `REDIS_<suffix>` while only it is set.
pub(crate) fn cache_setting_name(env: &EnvSource, suffix: &str) -> String {
    let valkey = format!("VALKEY_{suffix}");
    let redis = format!("REDIS_{suffix}");
    if env.get_non_empty(&valkey).is_none() && env.get_non_empty(&redis).is_some() {
        redis
    } else {
        valkey
    }
}

/// A cache setting's trimmed value, `None` when unset or empty (`getCacheEnvVar`).
pub(crate) fn cache_setting(env: &EnvSource, suffix: &str) -> Option<String> {
    env.get_non_empty(&cache_setting_name(env, suffix))
}

/// A username or password exactly as configured (never trimmed), `None` when empty.
pub(crate) fn cache_credential(env: &EnvSource, suffix: &str) -> Option<String> {
    env.get(&cache_setting_name(env, suffix))
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
}

/// The first of `VALKEY_PORT` and `REDIS_PORT` that holds a port, else 6379: a
/// Kubernetes service link such as `VALKEY_PORT=tcp://10.96.12.7:6379` (written for a
/// Service called valkey) does not hide `REDIS_PORT` (`parseCachePortEnvVar`).
pub(crate) fn cache_port(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> u16 {
    const NO_PORT: u16 = 0;
    ["VALKEY_PORT", "REDIS_PORT"]
        .into_iter()
        .map(|key| env.parse_port(key, NO_PORT, warnings))
        .find(|&port| port != NO_PORT)
        .unwrap_or(6379)
}

/// The database index (`RedisDb`): a whole number from 0, else 0; one above 255 is an
/// error, as `fred` selects a database by a byte where Node hands `SELECT` any index.
pub(crate) fn cache_database(
    env: &EnvSource,
    warnings: &mut Vec<ConfigWarning>,
) -> Result<u8, ConfigError> {
    let key = cache_setting_name(env, "DB");
    let database = env.parse_int(&key, 0, Some(0), None, warnings);
    u8::try_from(database).map_err(|_| ConfigError::InvalidValue {
        reason: format!("database {database} is above 255, the highest this client can select"),
        key,
    })
}

/// `ShouldRedisTlsEnable`: `*_TLS_ENABLED`, or a CA, or a client certificate with its key.
pub(crate) fn cache_tls_enabled(
    env: &EnvSource,
    tls: &ValkeyTls,
    warnings: &mut Vec<ConfigWarning>,
) -> bool {
    env.parse_switch(
        &cache_setting_name(env, "TLS_ENABLED"),
        false,
        false,
        warnings,
    ) || tls.ca.is_some()
        || (tls.cert.is_some() && tls.key.is_some())
}

/// `RedisTlsSentinelMode`: `VALKEY_TLS_SENTINEL_MODE`, else deprecated
/// `REDIS_TLS_SENTINEL_MODE`.
pub(crate) fn cache_tls_sentinel_mode(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> bool {
    env.parse_switch(
        &cache_setting_name(env, "TLS_SENTINEL_MODE"),
        false,
        false,
        warnings,
    )
}

/// What a URL's user name and password keep as they are: RFC 3986's unreserved characters.
pub(crate) const USERINFO_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Percent-encodes a URL user name or password (`fred` decodes it back).
pub(crate) fn encode_userinfo(raw: &str) -> String {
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
    /// The value at each of `keys`, in their order; none where no value is.
    async fn get_many(&self, keys: &[String]) -> Result<Vec<Option<String>>, CacheError> {
        let mut values = Vec::with_capacity(keys.len());
        for key in keys {
            values.push(self.get(key).await?);
        }
        Ok(values)
    }
    /// Runs `script` on `keys` with `args`: several reads and changes in one step. Every cache
    /// a server has runs scripts; a test's own need not.
    async fn run_script(
        &self,
        _script: &CacheScript,
        _keys: Vec<String>,
        _args: Vec<String>,
    ) -> Result<ScriptAnswer, CacheError> {
        Err(CacheError::Backend(
            "this cache runs no scripts".to_string(),
        ))
    }
    /// The keys that start with `prefix`, for who clears a kind of value and does not know whose
    /// there are. Every cache a server has answers; a test's own need not.
    async fn keys_starting_with(&self, _prefix: &str) -> Result<Vec<String>, CacheError> {
        let why = "this cache does not say which keys it holds";
        Err(CacheError::Backend(why.to_string()))
    }
    /// The Valkey this backend is, for a caller that keeps a value there in a type of
    /// Valkey's own (an integer, a set) as Node does: `None` for any other backend.
    fn as_valkey(&self) -> Option<&ValkeyCacheBackend> {
        None
    }
    /// Where the set at `key` is, when it must outlive the process of a server without Valkey.
    fn kept_set(&self, _key: &str) -> Option<&dyn KeptSets> {
        None
    }
}

/// Whether `key` is one of `namespace`: the namespace, `-` or `:`, and a name.
pub fn is_in_namespace(key: &str, namespace: &str) -> bool {
    key.strip_prefix(namespace)
        .is_some_and(|name| name.starts_with(['-', ':']))
}

/// The sets a server without Valkey keeps outside its process, of which each member has a time of
/// its own.
#[async_trait]
pub trait KeptSets: Send + Sync {
    /// Adds `members` to the set at `key`, each for `ttl` from now on.
    async fn add_members(
        &self,
        key: &str,
        members: &[String],
        ttl: Duration,
    ) -> Result<(), CacheError>;
    async fn has_member(&self, key: &str, member: &str) -> Result<bool, CacheError>;
    /// Takes `members` out of the set at `key`.
    async fn remove_members(&self, key: &str, members: &[String]) -> Result<(), CacheError>;
    async fn members(&self, key: &str) -> Result<Vec<String>, CacheError>;
}

/// A shared cache is one too, so what takes a cache takes it as a server hands it around.
#[deny(clippy::missing_trait_methods)]
#[async_trait]
impl<T: CacheBackend + ?Sized> CacheBackend for Arc<T> {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        (**self).get(key).await
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        (**self).set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        (**self).delete(key).await
    }

    async fn get_many(&self, keys: &[String]) -> Result<Vec<Option<String>>, CacheError> {
        (**self).get_many(keys).await
    }

    async fn run_script(
        &self,
        script: &CacheScript,
        keys: Vec<String>,
        args: Vec<String>,
    ) -> Result<ScriptAnswer, CacheError> {
        (**self).run_script(script, keys, args).await
    }

    async fn keys_starting_with(&self, prefix: &str) -> Result<Vec<String>, CacheError> {
        (**self).keys_starting_with(prefix).await
    }

    fn as_valkey(&self) -> Option<&ValkeyCacheBackend> {
        (**self).as_valkey()
    }

    fn kept_set(&self, key: &str) -> Option<&dyn KeptSets> {
        (**self).kept_set(key)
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
    /// Atomically adds `by` to the integer counter at `key` where that does not
    /// take it past `limit` (Node's `GlobalCache.incrementIfBelow`): the count it
    /// holds now, or `None` where it would, which adds nothing. Its expiry is set
    /// to `ttl` by the first add only, so the window never moves.
    async fn increment_if_below(
        &self,
        key: &str,
        by: u64,
        limit: u64,
        ttl: Duration,
    ) -> Result<Option<u64>, CacheError> {
        let _ = (key, by, limit, ttl);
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

/// Event delivered on a Pub/Sub subscription stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PubSubEvent {
    /// Normal text message received on the subscribed channel.
    Message(String),
    /// The underlying subscription reconnected or fell behind a burst
    /// (`RecvError::Lagged`), so messages may have been missed and local
    /// cached state must be flushed / resynchronized.
    ResyncRequired,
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

    /// Subscribes to `channel`, returning a stream of [`PubSubEvent`]s that
    /// also surfaces [`PubSubEvent::ResyncRequired`] when the transport
    /// reconnects or falls behind a burst so listeners can flush stale caches.
    async fn subscribe_events(
        &self,
        channel: &str,
    ) -> Result<tokio::sync::mpsc::Receiver<PubSubEvent>, CacheError> {
        let mut rx = self.subscribe(channel).await?;
        let (tx, out) = tokio::sync::mpsc::channel(256);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    () = tx.closed() => break,
                    received = rx.recv() => {
                        let Some(payload) = received else {
                            break;
                        };
                        if tx.send(PubSubEvent::Message(payload)).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Ok(out)
    }
}

/// What a server keeps things in for a while, counts and locks with, and tells its other parts
/// through: the four interfaces in one. It is Valkey where one is set up, and the server's own
/// process ([`LocalCacheBackend`]) where none is; who uses it need not know which.
pub trait ServerCache:
    CacheBackend + AtomicCacheBackend + DistributedLock + PubSubBackend + std::fmt::Debug
{
}

impl<T> ServerCache for T where
    T: CacheBackend + AtomicCacheBackend + DistributedLock + PubSubBackend + std::fmt::Debug
{
}
