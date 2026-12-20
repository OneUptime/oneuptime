//! An ingestion key's requests-per-minute ceiling, counted on Valkey as
//! Node's `TelemetryIngestionKeyRateLimiter` counts it: one counter per key
//! and minute, `telemetry:ingestkey:rate:<key id>:<minute>`, raised by
//! Node's own script, so every Node and Rust process counts a key's
//! requests together. And the step of the ingest's gate that holds a key to
//! it, as Node's `TelemetryIngest` takes it: a request over the ceiling is
//! refused with how long to wait, and a counter that cannot be reached
//! admits it.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use fred::prelude::{Client, ClientLike, LuaInterface};
use parking_lot::Mutex;
use rand::Rng;
use sha1::{Digest, Sha1};

use crate::auth::{RpmDecision, RpmRateLimiter};
use crate::wall_clock::{SystemWallClock, WallClock};

/// A key's counter's prefix: the key's id and the minute follow (`RATE_KEY_PREFIX`).
pub const KEY_RATE_PREFIX: &str = "telemetry:ingestkey:rate:";
/// How long a minute's counter is kept, in seconds (`RATE_TTL_SECONDS`).
pub const KEY_RATE_TTL_SECONDS: u64 = 120;
/// The window a ceiling is per, in milliseconds (`WINDOW_MS`).
pub const KEY_RATE_WINDOW_MS: u64 = 60_000;
/// The most seconds a refusal's wait is lengthened by, at random, so the
/// clients refused in one minute do not all come back in the same second
/// (`RETRY_AFTER_JITTER_MAX_SECONDS`).
pub const RETRY_AFTER_JITTER_MAX_SECONDS: u64 = 15;
/// Node's script: raises the counter by `ARGV[1]`, gives it its lifetime of
/// `ARGV[2]` seconds when this raise made it, and answers the total
/// (`ATOMIC_INCR_WITH_EXPIRE_SCRIPT`).
pub const KEY_RATE_SCRIPT: &str = "local total = redis.call('INCRBY', KEYS[1], ARGV[1]); if total == tonumber(ARGV[1]) then redis.call('EXPIRE', KEYS[1], ARGV[2]); end; return total";
/// How often each of a counter that failed and a counter that cannot be
/// reached is said, at most (`COUNTER_UNAVAILABLE_LOG_INTERVAL_MS`): every
/// request meets it while Valkey is away.
pub const COUNTER_UNAVAILABLE_LOG_INTERVAL: Duration = Duration::from_secs(60);

/// When something was last said, so that it is said once an interval at
/// most in the process, as Node's static `lastLoggedAt`s keep it.
struct LogThrottle {
    said_at: Mutex<Option<Instant>>,
}

impl LogThrottle {
    /// Whether it is to be said now: not said in the last interval.
    fn is_due(&self) -> bool {
        let now = Instant::now();
        let mut said_at = self.said_at.lock();
        if said_at
            .is_some_and(|at| now.saturating_duration_since(at) < COUNTER_UNAVAILABLE_LOG_INTERVAL)
        {
            return false;
        }
        *said_at = Some(now);
        true
    }
}

/// When the limiter last said its counter failed (`TelemetryIngestionKeyRateLimiter`'s).
static COUNTER_FAILED: LogThrottle = LogThrottle {
    said_at: parking_lot::const_mutex(None),
};
/// When the gate last said it admitted a request it could not count (`TelemetryIngest`'s).
static COUNTER_UNAVAILABLE: LogThrottle = LogThrottle {
    said_at: parking_lot::const_mutex(None),
};

/// The counter of the requests key `ingestion_key_id` sends in the minute
/// of `now_ms`.
pub fn key_rate_counter(ingestion_key_id: &str, now_ms: u64) -> String {
    format!(
        "{KEY_RATE_PREFIX}{ingestion_key_id}:{}",
        now_ms / KEY_RATE_WINDOW_MS
    )
}

/// How many seconds a request refused at `now_ms` is told to wait: to the
/// end of its minute, a second at least, and up to
/// [`RETRY_AFTER_JITTER_MAX_SECONDS`] more by `random`, a draw in `[0, 1)`
/// (`getSecondsUntilWindowEnd`).
pub fn key_rate_retry_after_seconds(now_ms: u64, random: f64) -> u64 {
    let until_window_end = KEY_RATE_WINDOW_MS - now_ms % KEY_RATE_WINDOW_MS;
    let jitter = (random * (RETRY_AFTER_JITTER_MAX_SECONDS + 1) as f64).floor() as u64;
    until_window_end.div_ceil(1000).max(1) + jitter
}

/// The per-key ceiling counted on the App's Valkey client, using Node's exact
/// atomic `INCRBY` + `EXPIRE` Lua script (`EVALSHA` with `NOSCRIPT` fallback).
/// Fails open (`RpmDecision::CounterUnavailable`) when Valkey is unreachable.
pub struct ValkeyRpmLimiter {
    client: Client,
    clock: Arc<dyn WallClock>,
    script_sha: String,
    jitter_max_seconds: u64,
}

impl fmt::Debug for ValkeyRpmLimiter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValkeyRpmLimiter").finish_non_exhaustive()
    }
}

impl ValkeyRpmLimiter {
    /// The ceiling counted on `client` (`ValkeyCacheBackend::client`), by
    /// the system's clock with Node's default jitter (`0..=15s`).
    pub fn new(client: Client) -> Self {
        Self::with_clock(client, Arc::new(SystemWallClock))
    }

    /// The ceiling counted on `client`, by `clock`, with Node's default jitter (`0..=15s`).
    pub fn with_clock(client: Client, clock: Arc<dyn WallClock>) -> Self {
        let script_sha = hex::encode(Sha1::digest(KEY_RATE_SCRIPT.as_bytes()));
        Self {
            client,
            clock,
            script_sha,
            jitter_max_seconds: RETRY_AFTER_JITTER_MAX_SECONDS,
        }
    }

    /// The ceiling counted on `client` with explicit max jitter seconds (`0` for
    /// deterministic tests).
    pub fn with_jitter(client: Client, jitter_max_seconds: u64) -> Self {
        let mut limiter = Self::new(client);
        limiter.jitter_max_seconds = jitter_max_seconds;
        limiter
    }

    fn retry_after_seconds(&self, now_ms: u64) -> u64 {
        let until_window_end = KEY_RATE_WINDOW_MS - now_ms % KEY_RATE_WINDOW_MS;
        let base = until_window_end.div_ceil(1000).max(1);
        let jitter = if self.jitter_max_seconds > 0 {
            rand::thread_rng().gen_range(0..=self.jitter_max_seconds)
        } else {
            0
        };
        base.saturating_add(jitter)
    }

    async fn consume_at_ms(
        &self,
        ingestion_key_id: &str,
        limit_per_minute: u64,
        now_ms: u64,
    ) -> RpmDecision {
        if limit_per_minute == 0 {
            return RpmDecision::Allowed;
        }
        if !self.client.is_connected() {
            return RpmDecision::CounterUnavailable;
        }
        let keys = vec![key_rate_counter(ingestion_key_id, now_ms)];
        let args = vec!["1".to_string(), KEY_RATE_TTL_SECONDS.to_string()];
        let raised: Result<i64, fred::error::Error> = match self
            .client
            .evalsha::<i64, _, _, _>(&self.script_sha, keys.clone(), args.clone())
            .await
        {
            Err(err) if err.details().contains("NOSCRIPT") => {
                self.client.eval(KEY_RATE_SCRIPT, keys, args).await
            }
            other => other,
        };
        let total = match raised {
            Ok(total) => total,
            Err(err) => {
                if COUNTER_FAILED.is_due() {
                    let message = format!("TelemetryIngestionKeyRateLimiter: counter failed for ingestion key {ingestion_key_id}, admitting request unthrottled");
                    tracing::warn!("{message}");
                    tracing::warn!("{err}");
                }
                return RpmDecision::CounterUnavailable;
            }
        };
        let limit = i64::try_from(limit_per_minute).unwrap_or(i64::MAX);
        if total > limit {
            RpmDecision::RateLimited {
                retry_after_seconds: self.retry_after_seconds(now_ms),
                first_in_window: total == limit.saturating_add(1),
            }
        } else {
            RpmDecision::Allowed
        }
    }

    /// Consumes 1 request at `now` (exposed for deterministic window testing).
    pub async fn consume_at(
        &self,
        ingestion_key_id: &str,
        limit_per_minute: u64,
        now: DateTime<Utc>,
    ) -> RpmDecision {
        let now_ms = u64::try_from(now.timestamp_millis().max(0)).unwrap_or(0);
        self.consume_at_ms(ingestion_key_id, limit_per_minute, now_ms)
            .await
    }
}

#[async_trait]
impl RpmRateLimiter for ValkeyRpmLimiter {
    /// Node's `consume`: no ceiling admits the request uncounted; a client
    /// not connected cannot count it, nor can a counter that fails, which
    /// is said once a minute.
    async fn consume(&self, ingestion_key_id: &str, limit_per_minute: u64) -> RpmDecision {
        let now_ms = self.clock.now_ms();
        self.consume_at_ms(ingestion_key_id, limit_per_minute, now_ms)
            .await
    }
}

/// The gate's per-key step, as Node's `TelemetryIngest` takes it: counts the
/// request of key `ingestion_key_id` against `limit_per_minute`, its
/// effective ceiling, and answers how many seconds to wait when it is over.
/// The request that crossed the line is said, not the ones after it; a
/// request that cannot be counted is admitted, and said once a minute.
pub async fn check_key_rate(
    limiter: &dyn RpmRateLimiter,
    ingestion_key_id: &str,
    limit_per_minute: u64,
) -> Option<u64> {
    match limiter.consume(ingestion_key_id, limit_per_minute).await {
        RpmDecision::Allowed => None,
        RpmDecision::RateLimited {
            retry_after_seconds,
            first_in_window,
        } => {
            if first_in_window {
                let message = format!("TelemetryIngest: ingestion key {ingestion_key_id} exceeded its limit of {limit_per_minute} requests per minute");
                tracing::warn!("{message}");
            }
            Some(retry_after_seconds)
        }
        RpmDecision::CounterUnavailable => {
            if COUNTER_UNAVAILABLE.is_due() {
                tracing::warn!("TelemetryIngest: ingestion key rate limit counter unavailable, admitting telemetry unthrottled");
            }
            None
        }
    }
}
