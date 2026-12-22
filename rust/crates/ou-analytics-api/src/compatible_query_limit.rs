//! How many Prometheus- and Loki-compatible queries a project may send a minute
//! (`Middleware/CompatibleQueryRateLimit.ts`, #7700, #12690).
//!
//! Grafana reads OneUptime through these APIs: every panel of every open dashboard, on every
//! refresh, plus the label lookups of its query editors. Each query is held to its own limits
//! (the engines' rows, samples, series, steps and time), and this holds how many a project
//! sends: counters per project and API, in fixed windows of a minute, since many people and
//! many dashboards read one project's telemetry with its keys.
//!
//! Each project and API is counted twice a minute, as Node counts it:
//! - its queries, `COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE` (1,200 by default): the requests that
//!   are worked out. Node answered some `query` and `query_range` requests from answers it kept
//!   for a few seconds and did not count those; this server keeps no answers, so every request
//!   is worked out and counted as a query;
//! - its requests, every one, ten times as many (12,000 by default).
//!
//! Every request is counted, a refused one included, so a client that keeps asking keeps its
//! window pinned rather than being handed a fresh one. A refused request is answered 429 with
//! `Retry-After`, in the API's own shape. A request that names no project is not counted: its
//! route refuses it. A counter that cannot be reached lets queries through with a warning a
//! minute: each is still held to its engine's limits, and refusing every dashboard during a
//! blip would cost far more than the limit saves.

use ou_config::{parse_int_env_var, ConfigWarning, EnvSource};
use ou_security::{
    count_client_request, seconds_until_window_end, window_index_for, FixedCounterSpec,
    RateLimitScopeName, RateLimitStore, RATE_LIMIT_TTL_MULTIPLIER,
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// The window a project's queries are counted in (`COMPATIBLE_QUERY_WINDOW_SECONDS`).
pub const COMPATIBLE_QUERY_WINDOW_SECONDS: u64 = 60;

/// A project's queries a minute, per API, unless `COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE` says
/// otherwise (`COMPATIBLE_QUERY_DEFAULT_LIMIT_PER_MINUTE`).
pub const COMPATIBLE_QUERY_DEFAULT_LIMIT_PER_MINUTE: u64 = 1200;

/// A project's requests a minute, per API, for each query it may send
/// (`COMPATIBLE_QUERY_REQUESTS_PER_QUERY`).
pub const COMPATIBLE_QUERY_REQUESTS_PER_QUERY: u64 = 10;

/// The setting that sets a project's queries a minute.
pub const COMPATIBLE_QUERY_RATE_LIMIT_SETTING: &str = "COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE";

/// What a project over its rate is told (`COMPATIBLE_QUERY_TOO_MANY_MESSAGE`).
pub const COMPATIBLE_QUERY_TOO_MANY_MESSAGE: &str = "This project sent more queries this minute than OneUptime answers. Wait for the next minute, or refresh dashboards less often.";

/// Where the counters are kept (Node's key prefix, so Node's servers and these count together).
const KEY_PREFIX: &str = "compatquery:rl:";

/// How often a counter that cannot be reached is logged.
const COUNTER_UNAVAILABLE_LOG_INTERVAL_MS: u64 = 60 * 1000;

/// The compatible query API a request is counted for (`CompatibleQueryApi`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompatibleQueryApi {
    /// `/prometheus/api/v1/*`.
    Prometheus,
    /// `/loki/loki/api/v1/*`.
    Loki,
}

impl CompatibleQueryApi {
    /// Node's name for the API, in its keys and logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Prometheus => "prometheus",
            Self::Loki => "loki",
        }
    }
}

/// What a request was counted as when its project went over a limit, and for which API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Counted {
    Request(CompatibleQueryApi),
    Query(CompatibleQueryApi),
}

/// The scope a refusal is counted under, as Node named it: the API's queries, `<api>_requests`.
impl RateLimitScopeName for Counted {
    fn scope_name(&self) -> &'static str {
        match self {
            Self::Query(api) => api.as_str(),
            Self::Request(CompatibleQueryApi::Prometheus) => "prometheus_requests",
            Self::Request(CompatibleQueryApi::Loki) => "loki_requests",
        }
    }
}

/// A project over its rate: when it may ask again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompatibleQueryRefusal {
    /// Seconds until the minute ends (`>= 1`).
    pub retry_after_seconds: u64,
}

/// The per-project limits of the compatible query APIs, in a [`RateLimitStore`] (Valkey, which
/// every server shares, in production).
pub struct CompatibleQueryRateLimit {
    store: Arc<dyn RateLimitStore>,
    limit_per_minute: u64,
    unavailable_logged_at_ms: AtomicU64,
}

impl std::fmt::Debug for CompatibleQueryRateLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompatibleQueryRateLimit")
            .field("store", &self.store)
            .field("limit_per_minute", &self.limit_per_minute)
            .finish_non_exhaustive()
    }
}

impl CompatibleQueryRateLimit {
    /// The limits in `store`: `limit_per_minute` queries a minute per project and API, and ten
    /// times as many requests.
    pub fn new(store: Arc<dyn RateLimitStore>, limit_per_minute: u64) -> Self {
        Self {
            store,
            limit_per_minute: limit_per_minute.max(1),
            unavailable_logged_at_ms: AtomicU64::new(0),
        }
    }

    /// The limits in `store`, with `COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE` from `env`: a whole
    /// number from 1, else the default, with a warning in `warnings`.
    pub fn from_env(
        store: Arc<dyn RateLimitStore>,
        env: &EnvSource,
        warnings: &mut Vec<ConfigWarning>,
    ) -> Self {
        let limit = parse_int_env_var(
            env,
            COMPATIBLE_QUERY_RATE_LIMIT_SETTING,
            COMPATIBLE_QUERY_DEFAULT_LIMIT_PER_MINUTE,
            1,
            warnings,
        );
        Self::new(store, limit)
    }

    /// A minute's queries per project and API.
    pub fn limit_per_minute(&self) -> u64 {
        self.limit_per_minute
    }

    /// A minute's requests per project and API.
    pub fn request_limit_per_minute(&self) -> u64 {
        self.limit_per_minute
            .saturating_mul(COMPATIBLE_QUERY_REQUESTS_PER_QUERY)
    }

    /// Counts one request of `project_id` to `api` as a request and a query, in one round trip,
    /// and decides (`consume`): `Err` when the project went over a limit this minute. A project
    /// id that is not a UUID is not counted; a counter that cannot be reached lets it through.
    pub async fn consume(
        &self,
        api: CompatibleQueryApi,
        project_id: &str,
    ) -> Result<(), CompatibleQueryRefusal> {
        let project = project_id.trim().to_ascii_lowercase();
        if uuid::Uuid::try_parse(&project).map(|id| id.hyphenated().to_string())
            != Ok(project.clone())
        {
            return Ok(());
        }
        let now_ms = self.store.now_ms();
        let window_index = window_index_for(now_ms, COMPATIBLE_QUERY_WINDOW_SECONDS);
        let name = api.as_str();
        let counters = [
            FixedCounterSpec {
                scope: Counted::Request(api),
                key: format!("{KEY_PREFIX}{name}:requests:p:{project}:{window_index}"),
                limit: self.request_limit_per_minute(),
            },
            FixedCounterSpec {
                scope: Counted::Query(api),
                key: format!("{KEY_PREFIX}{name}:p:{project}:{window_index}"),
                limit: self.limit_per_minute,
            },
        ];
        let ttl = COMPATIBLE_QUERY_WINDOW_SECONDS.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        match count_client_request(self.store.as_ref(), "", ttl, &counters, &[]).await {
            Ok(None) => Ok(()),
            Ok(Some(refusal)) => {
                // The first refusal of a project's window, once.
                if refusal.is_first_refusal_in_window {
                    let over = match refusal.scope {
                        Counted::Request(_) => {
                            format!("{} requests", self.request_limit_per_minute())
                        }
                        Counted::Query(_) => {
                            format!("{} queries worked out", self.limit_per_minute)
                        }
                    };
                    tracing::warn!(
                        "CompatibleQueryRateLimit: refused {name} queries from project {project} for the rest of this minute: more than {over}"
                    );
                }
                Err(CompatibleQueryRefusal {
                    retry_after_seconds: seconds_until_window_end(
                        now_ms,
                        COMPATIBLE_QUERY_WINDOW_SECONDS,
                    ),
                })
            }
            Err(error) => {
                self.log_counter_unavailable(now_ms, &error.to_string());
                Ok(())
            }
        }
    }

    /// Logs a counter that cannot be reached, once a minute at most.
    fn log_counter_unavailable(&self, now_ms: u64, error: &str) {
        let last = self.unavailable_logged_at_ms.load(Ordering::Relaxed);
        if last != 0 && now_ms.saturating_sub(last) < COUNTER_UNAVAILABLE_LOG_INTERVAL_MS {
            return;
        }
        if self
            .unavailable_logged_at_ms
            .compare_exchange(last, now_ms.max(1), Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            tracing::warn!(
                "CompatibleQueryRateLimit: rate limit counter unavailable, allowing queries unthrottled ({error})"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ou_security::{DistinctRefusal, InMemoryRateLimitStore, RateLimitStoreError};
    use std::sync::atomic::AtomicU64;

    #[derive(Debug)]
    struct FailingStore {
        now: AtomicU64,
    }

    #[async_trait]
    impl RateLimitStore for FailingStore {
        fn now_ms(&self) -> u64 {
            self.now.load(Ordering::Relaxed)
        }
        async fn get_count(&self, _key: &str) -> Result<u64, RateLimitStoreError> {
            Err(RateLimitStoreError::Unavailable("down".into()))
        }
        async fn increment_by(
            &self,
            _key: &str,
            _delta: u64,
            _ttl_seconds: u64,
        ) -> Result<u64, RateLimitStoreError> {
            Err(RateLimitStoreError::Unavailable("down".into()))
        }
        async fn decrement_by(
            &self,
            _key: &str,
            _delta: u64,
            _ttl_seconds: u64,
        ) -> Result<u64, RateLimitStoreError> {
            Err(RateLimitStoreError::Unavailable("down".into()))
        }
        async fn check_and_add_distinct(
            &self,
            _address_key: &str,
            _network_key: Option<&str>,
            _value: Option<&str>,
            _address_limit: u64,
            _network_limit: u64,
            _ttl_seconds: u64,
        ) -> Result<DistinctRefusal, RateLimitStoreError> {
            Err(RateLimitStoreError::Unavailable("down".into()))
        }
        async fn claim_once(
            &self,
            _key: &str,
            _value: &str,
            _ttl_seconds: u64,
        ) -> Result<bool, RateLimitStoreError> {
            Err(RateLimitStoreError::Unavailable("down".into()))
        }
    }

    #[tokio::test]
    async fn compatible_query_rate_limit_covers_env_refusal_and_unavailable_paths() {
        let store = Arc::new(InMemoryRateLimitStore::new());
        let mut warnings = Vec::new();
        let env_valid = EnvSource::from_pairs([(COMPATIBLE_QUERY_RATE_LIMIT_SETTING, "2")]);
        let lim = CompatibleQueryRateLimit::from_env(store.clone(), &env_valid, &mut warnings);
        assert!(warnings.is_empty());
        assert_eq!(lim.limit_per_minute(), 2);
        assert_eq!(lim.request_limit_per_minute(), 20);
        assert!(format!("{lim:?}").contains("CompatibleQueryRateLimit"));
        assert_eq!(
            Counted::Request(CompatibleQueryApi::Prometheus).scope_name(),
            "prometheus_requests"
        );
        assert_eq!(
            Counted::Request(CompatibleQueryApi::Loki).scope_name(),
            "loki_requests"
        );
        assert_eq!(
            Counted::Query(CompatibleQueryApi::Loki).scope_name(),
            "loki"
        );

        let env_bad = EnvSource::from_pairs([(COMPATIBLE_QUERY_RATE_LIMIT_SETTING, "0")]);
        let lim_default = CompatibleQueryRateLimit::from_env(store, &env_bad, &mut warnings);
        assert_eq!(
            lim_default.limit_per_minute(),
            COMPATIBLE_QUERY_DEFAULT_LIMIT_PER_MINUTE
        );
        assert!(!warnings.is_empty());

        // Invalid UUID is not counted.
        assert!(lim
            .consume(CompatibleQueryApi::Prometheus, "not-a-uuid")
            .await
            .is_ok());

        // Within limit -> OK; over limit -> Err with retry_after >= 1; repeat refusal stays Err.
        let pid = "11111111-1111-1111-1111-111111111111";
        assert!(lim
            .consume(CompatibleQueryApi::Prometheus, pid)
            .await
            .is_ok());
        assert!(lim
            .consume(CompatibleQueryApi::Prometheus, pid)
            .await
            .is_ok());
        let refused = lim.consume(CompatibleQueryApi::Prometheus, pid).await;
        assert!(refused.is_err());
        let refused_again = lim.consume(CompatibleQueryApi::Prometheus, pid).await;
        assert!(refused_again.is_err());

        // Unavailable store allows through and throttles warning logs to once per minute.
        let failing = Arc::new(FailingStore {
            now: AtomicU64::new(100_000),
        });
        let lim_fail = CompatibleQueryRateLimit::new(failing.clone(), 1);
        assert!(lim_fail
            .consume(CompatibleQueryApi::Loki, pid)
            .await
            .is_ok());
        // Within 60s window -> early return in log_counter_unavailable.
        assert!(lim_fail
            .consume(CompatibleQueryApi::Loki, pid)
            .await
            .is_ok());
        // Past 60s window -> logs again.
        failing.now.store(200_000, Ordering::Relaxed);
        assert!(lim_fail
            .consume(CompatibleQueryApi::Loki, pid)
            .await
            .is_ok());
        // Exercise remaining FailingStore trait methods cleanly
        assert!(failing.get_count("k").await.is_err());
        assert!(failing.decrement_by("k", 1, 10).await.is_err());
        assert!(failing
            .check_and_add_distinct("k", None, None, 1, 1, 10)
            .await
            .is_err());
        assert!(failing.claim_once("k", "v", 10).await.is_err());
    }
}
