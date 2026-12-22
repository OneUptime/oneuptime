//! Calendar feed, blocklist feed, public dashboard, subscriber notification, verification code, and wrong-cluster-key rate limiters.

use crate::client_ip::ClientIpResolver;
use crate::node_env::{parse_whole_number, Least};
use crate::node_text::{is_hyphenated_uuid, js_trim};
use crate::wrong_key_limit::{
    count_different_wrong_keys, WrongKeyLimitSpec, WrongKeyRefusal, WRONG_KEY_COUNT_TIMEOUT,
};
use axum::body::Body;
use axum::http::{Request, Response, StatusCode};
use axum::middleware::Next;
use ou_config::EnvSource;
use sha2::Sha256;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Duration;

use super::*;

// ============================================================================
// 4. OnCallCalendarFeedRateLimit (`oncal:rl:`, 60s, fail-open)
// ============================================================================

/// Scopes for `OnCallCalendarFeedRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnCallCalendarFeedRateLimitScope {
    /// Per `hash16(token)` + client IP (default `60/min`).
    Token,
    /// Per client IP (default `3000/min`).
    Ip,
}

rate_limit_scope_names!(OnCallCalendarFeedRateLimitScope { Token => "token", Ip => "ip" });

/// Configuration for `OnCallCalendarFeedRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnCallCalendarFeedRateLimitConfig {
    /// Fixed window seconds (default `60`).
    pub window_seconds: u64,
    /// Requests per `(hash16(token), IP)` per window (default `60`).
    pub per_token_limit: u64,
    /// Requests per IP per window (default `3000`).
    pub per_ip_limit: u64,
}

impl Default for OnCallCalendarFeedRateLimitConfig {
    fn default() -> Self {
        Self::from_env(&EnvSource::new())
    }
}

impl OnCallCalendarFeedRateLimitConfig {
    /// Parses `ON_CALL_CALENDAR_FEED_RATE_LIMIT_*` overrides from `env`, as
    /// `EnvironmentConfig` reads them with `parsePositiveIntegerFromEnv`: a whole
    /// number above 0, as `Number()` reads it, so `1e2` is 100.
    pub fn from_env(env: &EnvSource) -> Self {
        let read =
            |key: &str, default: u64| parse_whole_number(env, key, default, Least::MoreThanZero);
        Self {
            window_seconds: read("ON_CALL_CALENDAR_FEED_RATE_LIMIT_WINDOW_SECONDS", 60),
            per_token_limit: read("ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW", 60),
            per_ip_limit: read("ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_IP_PER_WINDOW", 3000),
        }
    }
}

/// Fail-open rate limiter for public on-call calendar `.ics` feed routes (`oncal:rl:`).
#[derive(Debug, Clone)]
pub struct OnCallCalendarFeedRateLimit {
    /// Redis/store key prefix (`"oncal:rl:"`).
    pub key_prefix: &'static str,
    store: Arc<dyn RateLimitStore>,
    config: OnCallCalendarFeedRateLimitConfig,
}

impl OnCallCalendarFeedRateLimit {
    /// Exact key prefix matching `OnCallCalendarFeedRateLimit.ts`.
    pub const KEY_PREFIX: &'static str = "oncal:rl:";

    /// Creates a new `OnCallCalendarFeedRateLimit`.
    pub fn new(store: Arc<dyn RateLimitStore>, config: OnCallCalendarFeedRateLimitConfig) -> Self {
        Self {
            key_prefix: Self::KEY_PREFIX,
            store,
            config,
        }
    }

    /// Validates token shape `^[A-Za-z0-9_-]{43}$` and returns `t:<sha256_hex[..16]>`,
    /// `"none"` when missing/blank, or `"invalid"` for malformed tokens.
    pub fn resolve_token_key(raw_token: Option<&str>) -> String {
        let Some(trimmed) = raw_token.map(js_trim).filter(|s| !s.is_empty()) else {
            return "none".to_string();
        };
        if Self::is_valid_feed_token(trimmed) {
            Self::hash_token(trimmed)
        } else {
            "invalid".to_string()
        }
    }

    /// Returns `true` iff `token` matches `^[A-Za-z0-9_-]{43}$`.
    pub fn is_valid_feed_token(token: &str) -> bool {
        token.len() == 43
            && token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    }

    /// Hashes a validated token into `t:<16 hex chars of SHA-256>`.
    pub fn hash_token(token: &str) -> String {
        let digest = hex::encode(Sha256::digest(token.as_bytes()));
        format!("t:{}", &digest[..16])
    }

    /// Consumes one calendar feed request against token+IP and IP counters.
    pub async fn consume(
        &self,
        token_key: &str,
        client_ip: &str,
    ) -> RateLimitDecision<OnCallCalendarFeedRateLimitScope> {
        let now_ms = self.store.now_ms();
        let win = self.config.window_seconds;
        let idx = window_index_for(now_ms, win);
        let ttl = win.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);

        let counters = [
            ClientCounterSpec {
                scope: OnCallCalendarFeedRateLimitScope::Token,
                limit: self.config.per_token_limit,
                ipv6_network_limit: None,
                key_prefix: format!("{}t:{token_key}:", self.key_prefix),
                window_index: idx,
            },
            ClientCounterSpec {
                scope: OnCallCalendarFeedRateLimitScope::Ip,
                limit: self.config.per_ip_limit,
                ipv6_network_limit: None,
                key_prefix: format!("{}i:", self.key_prefix),
                window_index: idx,
            },
        ];

        match count_client_request(self.store.as_ref(), client_ip, ttl, &[], &counters).await {
            Ok(None) => RateLimitDecision::Allowed,
            Ok(Some(refusal)) => RateLimitDecision::RateLimited {
                scope: refusal.scope,
                retry_after_seconds: seconds_until_window_end(now_ms, win),
                ipv6_network_64: refusal.ipv6_network_64,
                is_first_rejection_in_window: refusal.is_first_refusal_in_window,
            },
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }

    /// Enforces the calendar feed limiter (fail-open on store outage).
    pub async fn enforce(&self, token_key: &str, client_ip: &str) -> Option<Response<Body>> {
        match self.consume(token_key, client_ip).await {
            RateLimitDecision::Allowed | RateLimitDecision::CounterUnavailable => None,
            RateLimitDecision::RateLimited {
                retry_after_seconds,
                ..
            } => Some(build_rate_limit_response(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many requests. Please try again later.",
                Some(retry_after_seconds),
            )),
        }
    }
}

// ============================================================================
// 4b. SecurityBlocklistFeedRateLimit (`blfeed:rl:`, 60s, fail-open)
// ============================================================================

/// Scopes for `SecurityBlocklistFeedRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecurityBlocklistFeedRateLimitScope {
    /// The feed's counter, per address: what one firewall gets.
    Feed,
    /// The address's own counter, across feeds.
    Ip,
}

rate_limit_scope_names!(SecurityBlocklistFeedRateLimitScope { Feed => "feed", Ip => "ip" });

/// What a firewall that fetches a feed too often is told
/// (`SecurityBlocklistFeedRateLimit.RATE_LIMITED_MESSAGE`).
pub const SECURITY_BLOCKLIST_FEED_RATE_LIMITED_MESSAGE: &str = "This feed was fetched too often from your address. Fetch it at most once a minute; the firewall keeps the list it has until then.";

/// Fail-open limiter of the blocklist feed routes, which a firewall reads with no session and
/// no API key (`SecurityBlocklistFeedRateLimit.ts`): 60 fetches a minute per feed and address,
/// and 600 a minute per address across feeds, so stepping through feed ids buys no fresh
/// allowance. Keyed by the feed's id, which is in every feed URL, never by a secret. When the
/// counters cannot be reached every fetch goes on: the secret still guards the feed.
#[derive(Debug, Clone)]
pub struct SecurityBlocklistFeedRateLimit {
    store: Arc<dyn RateLimitStore>,
}

impl SecurityBlocklistFeedRateLimit {
    /// Key prefix (`blfeed:rl:`).
    pub const KEY_PREFIX: &'static str = "blfeed:rl:";
    /// The fixed window (`SECURITY_BLOCKLIST_FEED_RATE_LIMIT_WINDOW_SECONDS`).
    pub const WINDOW_SECONDS: u64 = 60;
    /// Fetches of one feed from one address per window
    /// (`SECURITY_BLOCKLIST_FEED_RATE_LIMIT_PER_FEED`).
    pub const PER_FEED: u64 = 60;
    /// Fetches from one address per window, across feeds
    /// (`SECURITY_BLOCKLIST_FEED_RATE_LIMIT_PER_IP`).
    pub const PER_IP: u64 = 600;

    /// Counts in `store`.
    pub fn new(store: Arc<dyn RateLimitStore>) -> Self {
        Self { store }
    }

    /// The feed a request names, as a key segment (`resolveFeedKey`): its id in lower case,
    /// or one shared bucket, `invalid`, for a path whose feed id is no UUID.
    pub fn resolve_feed_key(raw_feed_id: &str) -> String {
        let trimmed = raw_feed_id.trim();
        // `ObjectID.isValidUUID`: eight, four, four, four and twelve hex digits, joined by `-`.
        let is_uuid = trimmed.len() == 36
            && trimmed.char_indices().all(|(at, c)| match at {
                8 | 13 | 18 | 23 => c == '-',
                _ => c.is_ascii_hexdigit(),
            });
        if is_uuid {
            trimmed.to_ascii_lowercase()
        } else {
            "invalid".to_string()
        }
    }

    /// Counts one fetch on both counters (`consume`), either of which refuses it.
    pub async fn consume(
        &self,
        feed_key: &str,
        client_ip: &str,
    ) -> RateLimitDecision<SecurityBlocklistFeedRateLimitScope> {
        let now_ms = self.store.now_ms();
        let win = Self::WINDOW_SECONDS;
        let idx = window_index_for(now_ms, win);
        let ttl = win.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let counters = [
            ClientCounterSpec {
                scope: SecurityBlocklistFeedRateLimitScope::Feed,
                limit: Self::PER_FEED,
                ipv6_network_limit: None,
                key_prefix: format!("{}f:{feed_key}:", Self::KEY_PREFIX),
                window_index: idx,
            },
            ClientCounterSpec {
                scope: SecurityBlocklistFeedRateLimitScope::Ip,
                limit: Self::PER_IP,
                ipv6_network_limit: None,
                key_prefix: format!("{}i:", Self::KEY_PREFIX),
                window_index: idx,
            },
        ];
        match count_client_request(self.store.as_ref(), client_ip, ttl, &[], &counters).await {
            Ok(None) => RateLimitDecision::Allowed,
            Ok(Some(refusal)) => RateLimitDecision::RateLimited {
                scope: refusal.scope,
                retry_after_seconds: seconds_until_window_end(now_ms, win),
                ipv6_network_64: refusal.ipv6_network_64,
                is_first_rejection_in_window: refusal.is_first_refusal_in_window,
            },
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }
}

// ============================================================================
// 5. PublicDashboardRateLimit (`pdash:rl:` / `pspage:rl:`)
// ============================================================================

/// Buckets for `PublicDashboardRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicDashboardRateLimitBucket {
    /// Public dashboard reads (`pdash:rl:`, 60s, 600/1800, fail-open).
    Read,
    /// Public dashboard PromQL queries (`pdash:rl:`, 60s, 240/480, fail-open).
    PromQl,
    /// Public dashboard master password (`pdash:rl:`, 15m, 15/45, **fail-closed `503`**).
    MasterPassword,
    /// Status page master password (`pspage:rl:`, 15m, 15/45, **fail-closed `503`**).
    StatusPageMasterPassword,
}

impl PublicDashboardRateLimitBucket {
    /// Exact wire/Redis bucket name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::PromQl => "promql",
            Self::MasterPassword => "master-password",
            Self::StatusPageMasterPassword => "status-page-master-password",
        }
    }

    /// Exact surface Redis prefix (`pdash:rl:` vs `pspage:rl:`).
    pub fn key_prefix(self) -> &'static str {
        match self {
            Self::StatusPageMasterPassword => "pspage:rl:",
            Self::Read | Self::PromQl | Self::MasterPassword => "pdash:rl:",
        }
    }

    /// Resource tag (`"d"` for dashboard, `"s"` for status page).
    pub fn resource_tag(self) -> &'static str {
        match self {
            Self::StatusPageMasterPassword => "s",
            Self::Read | Self::PromQl | Self::MasterPassword => "d",
        }
    }

    /// Returns `true` for password-attempt buckets that fail closed (`503`).
    pub fn fails_closed(self) -> bool {
        matches!(self, Self::MasterPassword | Self::StatusPageMasterPassword)
    }
}

/// Scopes for `PublicDashboardRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicDashboardRateLimitScope {
    /// Per dashboard or status page + client IP.
    Dashboard,
    /// Per client IP across all dashboards / status pages.
    Ip,
}

rate_limit_scope_names!(PublicDashboardRateLimitScope { Dashboard => "dashboard", Ip => "ip" });

/// Configuration for all 4 `PublicDashboardRateLimit` buckets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicDashboardRateLimitConfig {
    /// Read window seconds (default `60`).
    pub read_window_seconds: u64,
    /// Read per-dashboard limit (default `600`).
    pub read_per_resource: u64,
    /// Read per-IP limit (default `1800`).
    pub read_per_ip: u64,
    /// PromQL window seconds (default `60`).
    pub promql_window_seconds: u64,
    /// PromQL per-dashboard limit (default `240`).
    pub promql_per_resource: u64,
    /// PromQL per-IP limit (default `480`).
    pub promql_per_ip: u64,
    /// Dashboard master-password window seconds (default `900`).
    pub master_password_window_seconds: u64,
    /// Dashboard master-password per-dashboard limit (default `15`).
    pub master_password_per_resource: u64,
    /// Dashboard master-password per-IP limit (default `45`).
    pub master_password_per_ip: u64,
    /// Status page master-password window seconds (default `900`).
    pub status_page_master_password_window_seconds: u64,
    /// Status page master-password per-status-page limit (default `15`).
    pub status_page_master_password_per_resource: u64,
    /// Status page master-password per-IP limit (default `45`).
    pub status_page_master_password_per_ip: u64,
}

impl Default for PublicDashboardRateLimitConfig {
    fn default() -> Self {
        Self::from_env(&EnvSource::new())
    }
}

impl PublicDashboardRateLimitConfig {
    /// Parses all public dashboard and status-page master-password env vars.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            read_window_seconds: parse_pos_u64(
                env,
                "PUBLIC_DASHBOARD_RATE_LIMIT_WINDOW_SECONDS",
                60,
            ),
            read_per_resource: parse_pos_u64(
                env,
                "PUBLIC_DASHBOARD_RATE_LIMIT_PER_DASHBOARD_PER_WINDOW",
                600,
            ),
            read_per_ip: parse_pos_u64(env, "PUBLIC_DASHBOARD_RATE_LIMIT_PER_IP_PER_WINDOW", 1800),
            promql_window_seconds: parse_pos_u64(
                env,
                "PUBLIC_DASHBOARD_PROMQL_RATE_LIMIT_WINDOW_SECONDS",
                60,
            ),
            promql_per_resource: parse_pos_u64(
                env,
                "PUBLIC_DASHBOARD_PROMQL_RATE_LIMIT_PER_DASHBOARD_PER_WINDOW",
                240,
            ),
            promql_per_ip: parse_pos_u64(
                env,
                "PUBLIC_DASHBOARD_PROMQL_RATE_LIMIT_PER_IP_PER_WINDOW",
                480,
            ),
            master_password_window_seconds: parse_pos_u64(
                env,
                "PUBLIC_DASHBOARD_MASTER_PASSWORD_RATE_LIMIT_WINDOW_SECONDS",
                15 * 60,
            ),
            master_password_per_resource: parse_pos_u64(
                env,
                "PUBLIC_DASHBOARD_MASTER_PASSWORD_RATE_LIMIT_PER_DASHBOARD_PER_WINDOW",
                15,
            ),
            master_password_per_ip: parse_pos_u64(
                env,
                "PUBLIC_DASHBOARD_MASTER_PASSWORD_RATE_LIMIT_PER_IP_PER_WINDOW",
                45,
            ),
            status_page_master_password_window_seconds: parse_pos_u64(
                env,
                "STATUS_PAGE_MASTER_PASSWORD_RATE_LIMIT_WINDOW_SECONDS",
                15 * 60,
            ),
            status_page_master_password_per_resource: parse_pos_u64(
                env,
                "STATUS_PAGE_MASTER_PASSWORD_RATE_LIMIT_PER_STATUS_PAGE_PER_WINDOW",
                15,
            ),
            status_page_master_password_per_ip: parse_pos_u64(
                env,
                "STATUS_PAGE_MASTER_PASSWORD_RATE_LIMIT_PER_IP_PER_WINDOW",
                45,
            ),
        }
    }
}

/// Public dashboard & status page master-password rate limiter (`pdash:rl:` / `pspage:rl:`).
#[derive(Debug, Clone)]
pub struct PublicDashboardRateLimit {
    store: Arc<dyn RateLimitStore>,
    config: PublicDashboardRateLimitConfig,
}

impl PublicDashboardRateLimit {
    /// Creates a new `PublicDashboardRateLimit`.
    pub fn new(store: Arc<dyn RateLimitStore>, config: PublicDashboardRateLimitConfig) -> Self {
        Self { store, config }
    }

    /// Normalizes a dashboard id or domain into `id:<uuid>`, `dom:<domain>`, `"none"`, or `"invalid"`.
    pub fn resolve_dashboard_key(raw: Option<&str>) -> String {
        let Some(trimmed) = raw.map(js_trim).filter(|s| !s.is_empty()) else {
            return "none".to_string();
        };
        if is_hyphenated_uuid(trimmed) {
            return format!("id:{}", trimmed.to_ascii_lowercase());
        }
        if is_valid_domain_name(trimmed) {
            return format!("dom:{}", trimmed.to_ascii_lowercase());
        }
        "invalid".to_string()
    }

    /// Normalizes a status page id into `id:<uuid>`, `"none"`, or `"invalid"`.
    pub fn resolve_status_page_key(raw: Option<&str>) -> String {
        let Some(trimmed) = raw.map(js_trim).filter(|s| !s.is_empty()) else {
            return "none".to_string();
        };
        if is_hyphenated_uuid(trimmed) {
            format!("id:{}", trimmed.to_ascii_lowercase())
        } else {
            "invalid".to_string()
        }
    }

    /// Consumes one request in `bucket` for `(resource_key, client_ip)`.
    pub async fn consume(
        &self,
        bucket: PublicDashboardRateLimitBucket,
        resource_key: &str,
        client_ip: &str,
    ) -> RateLimitDecision<PublicDashboardRateLimitScope> {
        let (win, per_res, per_ip) = match bucket {
            PublicDashboardRateLimitBucket::Read => (
                self.config.read_window_seconds,
                self.config.read_per_resource,
                self.config.read_per_ip,
            ),
            PublicDashboardRateLimitBucket::PromQl => (
                self.config.promql_window_seconds,
                self.config.promql_per_resource,
                self.config.promql_per_ip,
            ),
            PublicDashboardRateLimitBucket::MasterPassword => (
                self.config.master_password_window_seconds,
                self.config.master_password_per_resource,
                self.config.master_password_per_ip,
            ),
            PublicDashboardRateLimitBucket::StatusPageMasterPassword => (
                self.config.status_page_master_password_window_seconds,
                self.config.status_page_master_password_per_resource,
                self.config.status_page_master_password_per_ip,
            ),
        };
        let now_ms = self.store.now_ms();
        let idx = window_index_for(now_ms, win);
        let ttl = win.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let prefix = bucket.key_prefix();
        let b = bucket.as_str();
        let tag = bucket.resource_tag();

        let counters = [
            ClientCounterSpec {
                scope: PublicDashboardRateLimitScope::Dashboard,
                limit: per_res,
                ipv6_network_limit: None,
                key_prefix: format!("{prefix}{b}:{tag}:{resource_key}:"),
                window_index: idx,
            },
            ClientCounterSpec {
                scope: PublicDashboardRateLimitScope::Ip,
                limit: per_ip,
                ipv6_network_limit: None,
                key_prefix: format!("{prefix}{b}:i:"),
                window_index: idx,
            },
        ];

        match count_client_request(self.store.as_ref(), client_ip, ttl, &[], &counters).await {
            Ok(None) => RateLimitDecision::Allowed,
            Ok(Some(refusal)) => RateLimitDecision::RateLimited {
                scope: refusal.scope,
                retry_after_seconds: seconds_until_window_end(now_ms, win),
                ipv6_network_64: refusal.ipv6_network_64,
                is_first_rejection_in_window: refusal.is_first_refusal_in_window,
            },
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }

    /// Enforces the bucket (`Read`/`PromQl` fail-open; master-password buckets fail-closed `503`).
    pub async fn enforce(
        &self,
        bucket: PublicDashboardRateLimitBucket,
        resource_key: &str,
        client_ip: &str,
    ) -> Option<Response<Body>> {
        match self.consume(bucket, resource_key, client_ip).await {
            RateLimitDecision::Allowed => None,
            RateLimitDecision::RateLimited {
                retry_after_seconds,
                ..
            } => {
                let msg = if bucket.fails_closed() {
                    "Too many password attempts. Please try again later."
                } else {
                    "Too many requests. Please try again later."
                };
                Some(build_rate_limit_response(
                    StatusCode::TOO_MANY_REQUESTS,
                    msg,
                    Some(retry_after_seconds),
                ))
            }
            RateLimitDecision::CounterUnavailable => {
                if bucket.fails_closed() {
                    Some(build_rate_limit_response(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Unable to verify the password right now. Please try again shortly.",
                        None,
                    ))
                } else {
                    None
                }
            }
        }
    }
}

fn is_valid_domain_name(value: &str) -> bool {
    if value.is_empty() || value.len() > 253 || !value.contains('.') {
        return false;
    }
    value.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

// ============================================================================
// 6. SubscriberNotificationPreviewRateLimit (`subnotifpreview:rl:`, 10m, 60/user, fail-open)
// 7. SubscriberNotificationTestSendRateLimit (`subnotiftest:rl:`, 15m, 10/user, fail-closed 503)
// ============================================================================

/// Scope for per-user subscriber notification rate limiters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriberNotificationRateLimitScope {
    /// Per signed-in user ID.
    User,
}

rate_limit_scope_names!(SubscriberNotificationRateLimitScope { User => "user" });

/// Resolves a user ID key identically for preview and test-send limiters, as
/// `SubscriberNotificationTestSendRateLimit.resolveUserKey` does: `"anonymous"` with no
/// user, and otherwise the id in lower case when that is a UUID, `"invalid"` when not. The
/// id is not trimmed.
pub fn resolve_subscriber_notification_user_key(user_id: Option<&str>) -> String {
    let Some(user_id) = user_id else {
        return "anonymous".to_string();
    };
    let key = user_id.to_lowercase();
    if is_hyphenated_uuid(&key) {
        key
    } else {
        "invalid".to_string()
    }
}

/// Fail-open rate limiter for subscriber notification previews (`subnotifpreview:rl:`, 10m, 60/user).
#[derive(Debug, Clone)]
pub struct SubscriberNotificationPreviewRateLimit {
    /// Redis/store key prefix (`"subnotifpreview:rl:"`).
    pub key_prefix: &'static str,
    /// Fixed window seconds (`600`).
    pub window_seconds: u64,
    /// Maximum previews per user per window (`60`).
    pub per_user_limit: u64,
    store: Arc<dyn RateLimitStore>,
}

impl SubscriberNotificationPreviewRateLimit {
    /// Exact key prefix matching `SubscriberNotificationPreviewRateLimit.ts`.
    pub const KEY_PREFIX: &'static str = "subnotifpreview:rl:";
    /// Default window seconds (10 minutes).
    pub const DEFAULT_WINDOW_SECONDS: u64 = 10 * 60;
    /// Default per-user limit.
    pub const DEFAULT_PER_USER_LIMIT: u64 = 60;

    /// Creates a new preview limiter with OneUptime defaults.
    pub fn new(store: Arc<dyn RateLimitStore>) -> Self {
        Self {
            key_prefix: Self::KEY_PREFIX,
            window_seconds: Self::DEFAULT_WINDOW_SECONDS,
            per_user_limit: Self::DEFAULT_PER_USER_LIMIT,
            store,
        }
    }

    /// Consumes one preview request for `user_id`.
    pub async fn consume(
        &self,
        user_id: Option<&str>,
    ) -> RateLimitDecision<SubscriberNotificationRateLimitScope> {
        let user_key = resolve_subscriber_notification_user_key(user_id);
        let now_ms = self.store.now_ms();
        let idx = window_index_for(now_ms, self.window_seconds);
        let ttl = self
            .window_seconds
            .saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let key = format!("{}u:{user_key}:{idx}", self.key_prefix);

        match self.store.increment_by(&key, 1, ttl).await {
            Ok(count) if count > self.per_user_limit => RateLimitDecision::RateLimited {
                scope: SubscriberNotificationRateLimitScope::User,
                retry_after_seconds: seconds_until_window_end(now_ms, self.window_seconds),
                ipv6_network_64: None,
                is_first_rejection_in_window: count == self.per_user_limit + 1,
            },
            Ok(_) => RateLimitDecision::Allowed,
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }

    /// Enforces preview rate limit (fails open on store outage).
    pub async fn enforce(&self, user_id: Option<&str>) -> Option<Response<Body>> {
        match self.consume(user_id).await {
            RateLimitDecision::Allowed | RateLimitDecision::CounterUnavailable => None,
            RateLimitDecision::RateLimited {
                retry_after_seconds,
                ..
            } => Some(build_rate_limit_response(
                StatusCode::TOO_MANY_REQUESTS,
                "You have previewed notifications too many times in a short while. Please try again in a few minutes.",
                Some(retry_after_seconds),
            )),
        }
    }
}

/// Fail-closed (`503`) rate limiter for subscriber notification test emails
/// (`subnotiftest:rl:`, 15m, 10/user).
#[derive(Debug, Clone)]
pub struct SubscriberNotificationTestSendRateLimit {
    /// Redis/store key prefix (`"subnotiftest:rl:"`).
    pub key_prefix: &'static str,
    /// Fixed window seconds (`900`).
    pub window_seconds: u64,
    /// Maximum test emails per user per window (`10`).
    pub per_user_limit: u64,
    store: Arc<dyn RateLimitStore>,
}

impl SubscriberNotificationTestSendRateLimit {
    /// Exact key prefix matching `SubscriberNotificationTestSendRateLimit.ts`.
    pub const KEY_PREFIX: &'static str = "subnotiftest:rl:";
    /// Default window seconds (15 minutes).
    pub const DEFAULT_WINDOW_SECONDS: u64 = 15 * 60;
    /// Default per-user limit.
    pub const DEFAULT_PER_USER_LIMIT: u64 = 10;

    /// Creates a new test-send limiter with OneUptime defaults.
    pub fn new(store: Arc<dyn RateLimitStore>) -> Self {
        Self {
            key_prefix: Self::KEY_PREFIX,
            window_seconds: Self::DEFAULT_WINDOW_SECONDS,
            per_user_limit: Self::DEFAULT_PER_USER_LIMIT,
            store,
        }
    }

    /// Consumes one test-send request for `user_id`.
    pub async fn consume(
        &self,
        user_id: Option<&str>,
    ) -> RateLimitDecision<SubscriberNotificationRateLimitScope> {
        let user_key = resolve_subscriber_notification_user_key(user_id);
        let now_ms = self.store.now_ms();
        let idx = window_index_for(now_ms, self.window_seconds);
        let ttl = self
            .window_seconds
            .saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let key = format!("{}u:{user_key}:{idx}", self.key_prefix);

        match self.store.increment_by(&key, 1, ttl).await {
            Ok(count) if count > self.per_user_limit => RateLimitDecision::RateLimited {
                scope: SubscriberNotificationRateLimitScope::User,
                retry_after_seconds: seconds_until_window_end(now_ms, self.window_seconds),
                ipv6_network_64: None,
                is_first_rejection_in_window: count == self.per_user_limit + 1,
            },
            Ok(_) => RateLimitDecision::Allowed,
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }

    /// Enforces test-send rate limit (fails closed with `503` on store outage).
    pub async fn enforce(&self, user_id: Option<&str>) -> Option<Response<Body>> {
        match self.consume(user_id).await {
            RateLimitDecision::Allowed => None,
            RateLimitDecision::RateLimited {
                retry_after_seconds,
                ..
            } => Some(build_rate_limit_response(
                StatusCode::TOO_MANY_REQUESTS,
                "You have sent yourself too many test emails. Please try again later.",
                Some(retry_after_seconds),
            )),
            RateLimitDecision::CounterUnavailable => Some(build_rate_limit_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "Test emails cannot be sent right now. Please try again in a few minutes.",
                None,
            )),
        }
    }
}

// ============================================================================
// 8. VerificationCodeRateLimit (`notifverify:rl:`, 15m, fail-open)
// ============================================================================

/// Buckets for `VerificationCodeRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationCodeRateLimitBucket {
    /// Submitting a verification code (10 item / 50 user / 150 IP).
    Verify,
    /// Resending a verification code (5 item / 15 user / 45 IP).
    Resend,
    /// Adding a new notification method (5 channel+project / 20 user / 150 IP).
    Add,
}

impl VerificationCodeRateLimitBucket {
    /// Wire/Redis bucket name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verify => "verify",
            Self::Resend => "resend",
            Self::Add => "add",
        }
    }

    /// Refusal message for `429 Too Many Requests`.
    pub fn refusal_message(self) -> &'static str {
        match self {
            Self::Verify => "Too many verification attempts. Please try again later.",
            Self::Resend => "Too many verification codes requested. Please try again later.",
            Self::Add => "Too many notification methods added. Please try again later.",
        }
    }
}

/// Counter scopes for `VerificationCodeRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationCodeRateLimitScope {
    /// Per channel item (or channel + project for `Add`) and user.
    Item,
    /// Per signed-in user.
    User,
    /// Per client IP (and IPv6 `/64`).
    Ip,
}

rate_limit_scope_names!(VerificationCodeRateLimitScope { Item => "item", User => "user", Ip => "ip" });

/// Thresholds for a single `VerificationCodeRateLimit` bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerificationBucketConfig {
    /// Window seconds (default `900`).
    pub window_seconds: u64,
    /// Per-item or per-channel+project limit.
    pub per_item_limit: u64,
    /// Per-user limit.
    pub per_user_limit: u64,
    /// Per-IP limit.
    pub per_ip_limit: u64,
}

/// Configuration for all 3 `VerificationCodeRateLimit` buckets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerificationCodeRateLimitConfig {
    /// `Verify` bucket config (10 / 50 / 150).
    pub verify: VerificationBucketConfig,
    /// `Resend` bucket config (5 / 15 / 45).
    pub resend: VerificationBucketConfig,
    /// `Add` bucket config (5 / 20 / 150).
    pub add: VerificationBucketConfig,
}

impl Default for VerificationCodeRateLimitConfig {
    fn default() -> Self {
        Self::from_env(&EnvSource::new())
    }
}

impl VerificationCodeRateLimitConfig {
    /// Parses `NOTIFICATION_VERIFICATION_*` overrides from `env`.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            verify: VerificationBucketConfig {
                window_seconds: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_RATE_LIMIT_WINDOW_SECONDS",
                    15 * 60,
                ),
                per_item_limit: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_RATE_LIMIT_PER_ITEM_PER_WINDOW",
                    10,
                ),
                per_user_limit: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_RATE_LIMIT_PER_USER_PER_WINDOW",
                    50,
                ),
                per_ip_limit: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_RATE_LIMIT_PER_IP_PER_WINDOW",
                    150,
                ),
            },
            resend: VerificationBucketConfig {
                window_seconds: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_RESEND_RATE_LIMIT_WINDOW_SECONDS",
                    15 * 60,
                ),
                per_item_limit: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_RESEND_RATE_LIMIT_PER_ITEM_PER_WINDOW",
                    5,
                ),
                per_user_limit: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_RESEND_RATE_LIMIT_PER_USER_PER_WINDOW",
                    15,
                ),
                per_ip_limit: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_RESEND_RATE_LIMIT_PER_IP_PER_WINDOW",
                    45,
                ),
            },
            add: VerificationBucketConfig {
                window_seconds: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_ADD_RATE_LIMIT_WINDOW_SECONDS",
                    15 * 60,
                ),
                per_item_limit: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_ADD_RATE_LIMIT_PER_CHANNEL_PER_WINDOW",
                    5,
                ),
                per_user_limit: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_ADD_RATE_LIMIT_PER_USER_PER_WINDOW",
                    20,
                ),
                per_ip_limit: parse_pos_u64(
                    env,
                    "NOTIFICATION_VERIFICATION_ADD_RATE_LIMIT_PER_IP_PER_WINDOW",
                    150,
                ),
            },
        }
    }
}

/// Fail-open rate limiter for notification-channel verification routes (`notifverify:rl:`).
#[derive(Debug, Clone)]
pub struct VerificationCodeRateLimit {
    /// Redis/store key prefix (`"notifverify:rl:"`).
    pub key_prefix: &'static str,
    store: Arc<dyn RateLimitStore>,
    config: VerificationCodeRateLimitConfig,
}

impl VerificationCodeRateLimit {
    /// Exact key prefix matching `VerificationCodeRateLimit.ts`.
    pub const KEY_PREFIX: &'static str = "notifverify:rl:";

    /// Creates a new `VerificationCodeRateLimit`.
    pub fn new(store: Arc<dyn RateLimitStore>, config: VerificationCodeRateLimitConfig) -> Self {
        Self {
            key_prefix: Self::KEY_PREFIX,
            store,
            config,
        }
    }

    /// Normalizes a user ID key as `VerificationCodeRateLimit.resolveUserKey` does:
    /// `"anonymous"` with no user, and otherwise the id as a key segment, not trimmed.
    pub fn resolve_user_key(user_id: Option<&str>) -> String {
        match user_id {
            Some(id) => sanitize_key_segment(id, false),
            None => "anonymous".to_string(),
        }
    }

    /// Normalizes a channel row `itemId` (`<uuid>` lowercase, `"none"`, or `"invalid"`).
    pub fn resolve_item_key(item_id: Option<&str>) -> String {
        let Some(trimmed) = item_id.map(js_trim).filter(|s| !s.is_empty()) else {
            return "none".to_string();
        };
        if is_hyphenated_uuid(trimmed) {
            trimmed.to_ascii_lowercase()
        } else {
            "invalid".to_string()
        }
    }

    /// Formats the channel+project key for `Add` (`add{channel}:{project_or_none}`).
    pub fn resolve_channel_key(channel: &str, project_id: Option<&str>) -> String {
        let chan = sanitize_key_segment(&format!("add{}", js_trim(channel).to_lowercase()), false);
        let proj = match project_id.map(js_trim).filter(|s| !s.is_empty()) {
            Some(id) => sanitize_key_segment(&id.to_lowercase(), false),
            None => "none".to_string(),
        };
        format!("{chan}:{proj}")
    }

    /// Consumes one verification-code request across item, user, and IP/IPv6-`/64` counters.
    pub async fn consume(
        &self,
        bucket: VerificationCodeRateLimitBucket,
        item_key: &str,
        user_key: &str,
        client_ip: &str,
    ) -> RateLimitDecision<VerificationCodeRateLimitScope> {
        let cfg = match bucket {
            VerificationCodeRateLimitBucket::Verify => self.config.verify,
            VerificationCodeRateLimitBucket::Resend => self.config.resend,
            VerificationCodeRateLimitBucket::Add => self.config.add,
        };
        let now_ms = self.store.now_ms();
        let idx = window_index_for(now_ms, cfg.window_seconds);
        let ttl = cfg.window_seconds.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let b = bucket.as_str();

        let fixed = [
            FixedCounterSpec {
                scope: VerificationCodeRateLimitScope::Item,
                key: format!("{}{b}:t:{user_key}:{item_key}:{idx}", self.key_prefix),
                limit: cfg.per_item_limit,
            },
            FixedCounterSpec {
                scope: VerificationCodeRateLimitScope::User,
                key: format!("{}{b}:u:{user_key}:{idx}", self.key_prefix),
                limit: cfg.per_user_limit,
            },
        ];

        let counters = [ClientCounterSpec {
            scope: VerificationCodeRateLimitScope::Ip,
            limit: cfg.per_ip_limit,
            ipv6_network_limit: None,
            key_prefix: format!("{}{b}:i:", self.key_prefix),
            window_index: idx,
        }];

        match count_client_request(self.store.as_ref(), client_ip, ttl, &fixed, &counters).await {
            Ok(None) => RateLimitDecision::Allowed,
            Ok(Some(refusal)) => RateLimitDecision::RateLimited {
                scope: refusal.scope,
                retry_after_seconds: seconds_until_window_end(now_ms, cfg.window_seconds),
                ipv6_network_64: refusal.ipv6_network_64,
                is_first_rejection_in_window: refusal.is_first_refusal_in_window,
            },
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }

    /// Enforces the verification code limiter (fails open on store outage).
    pub async fn enforce(
        &self,
        bucket: VerificationCodeRateLimitBucket,
        item_key: &str,
        user_key: &str,
        client_ip: &str,
    ) -> Option<Response<Body>> {
        match self.consume(bucket, item_key, user_key, client_ip).await {
            RateLimitDecision::Allowed | RateLimitDecision::CounterUnavailable => None,
            RateLimitDecision::RateLimited {
                retry_after_seconds,
                ..
            } => Some(build_rate_limit_response(
                StatusCode::TOO_MANY_REQUESTS,
                bucket.refusal_message(),
                Some(retry_after_seconds),
            )),
        }
    }
}

// ============================================================================
// 9. WrongClusterKeyLimit (`cluster-key:wrong-keys:`, 15m, 10/IP, 100/IPv6 /64,
//    private IPs exempt, fail-open)
// ============================================================================

/// Refusal returned when a client has presented too many distinct wrong cluster keys.
pub type WrongClusterKeyRefusal = WrongKeyRefusal;

/// Counts distinct wrong cluster keys presented by non-private client addresses
/// (`cluster-key:wrong-keys:`, 15m window, 10/IP, 100/IPv6 `/64`, private IPs exempt, fail-open):
/// the cluster key's [`crate::wrong_key_limit::WrongKeyLimit`] (`WrongClusterKeyLimit.ts`).
#[derive(Debug, Clone)]
pub struct WrongClusterKeyLimit {
    /// Redis/store key prefix (`"cluster-key:wrong-keys:"`).
    pub key_prefix: &'static str,
    /// Fixed window seconds (`900`).
    pub window_seconds: u64,
    /// Distinct wrong keys permitted per client IP per window (`10`).
    pub per_address_limit: u64,
    /// How long the count may take before the key is compared without it, failing open
    /// (`WRONG_KEY_COUNT_TIMEOUT_MS`, 2 s).
    pub count_timeout: Duration,
    store: Arc<dyn RateLimitStore>,
    count_failed_logged_at_ms: Arc<AtomicU64>,
}

impl WrongClusterKeyLimit {
    /// Exact key prefix matching `WrongClusterKeyLimit.ts`.
    pub const KEY_PREFIX: &'static str = "cluster-key:wrong-keys:";
    /// Default window seconds (15 minutes).
    pub const DEFAULT_WINDOW_SECONDS: u64 = 15 * 60;
    /// Default distinct wrong keys per IP per window (`10`; IPv6 `/64` = `100`).
    pub const DEFAULT_PER_ADDRESS_LIMIT: u64 = 10;
    /// How long a count may take (`WRONG_KEY_COUNT_TIMEOUT_MS`).
    pub const DEFAULT_COUNT_TIMEOUT: Duration = WRONG_KEY_COUNT_TIMEOUT;
    /// Exact refusal message matching `WRONG_CLUSTER_KEYS_MESSAGE`.
    pub const REFUSAL_MESSAGE: &'static str = "This address has sent too many different wrong cluster keys, so its requests are refused for now. Wait for the time in the Retry-After header, then send the ONEUPTIME_SECRET the OneUptime app is set to.";

    /// Creates a new `WrongClusterKeyLimit` with OneUptime defaults.
    pub fn new(store: Arc<dyn RateLimitStore>) -> Self {
        Self {
            key_prefix: Self::KEY_PREFIX,
            window_seconds: Self::DEFAULT_WINDOW_SECONDS,
            per_address_limit: Self::DEFAULT_PER_ADDRESS_LIMIT,
            count_timeout: Self::DEFAULT_COUNT_TIMEOUT,
            store,
            count_failed_logged_at_ms: Arc::new(AtomicU64::new(0)),
        }
    }

    /// The limit's words and sets (`WrongClusterKeyLimit.ts`'s `LIMIT`).
    pub fn spec(&self) -> WrongKeyLimitSpec {
        WrongKeyLimitSpec {
            scope: "wrong cluster key",
            log_source: "ClusterKeyAuthorization",
            counted_keys: "different wrong cluster keys",
            key_prefix: self.key_prefix,
            per_address: self.per_address_limit,
            window_seconds: self.window_seconds,
            count_failed_message: "WrongClusterKeyLimit: the wrong cluster key count failed, so cluster keys are compared without it",
        }
    }

    /// Checks whether `client_ip` is over the distinct wrong-key limit, recording
    /// `wrong_key_digest` when `Some(...)` (never recorded for the right key `None`).
    ///
    /// - Private network addresses are exempt and always return `None`.
    /// - Store failures, and a count that takes longer than `count_timeout`, fail open
    ///   and return `None`, as `WrongKeyLimit.check` does.
    pub async fn check(
        &self,
        client_ip: &str,
        wrong_key_digest: Option<&str>,
    ) -> Option<WrongClusterKeyRefusal> {
        count_different_wrong_keys(
            self.store.as_ref(),
            &self.spec(),
            self.count_timeout,
            &self.count_failed_logged_at_ms,
            client_ip,
            wrong_key_digest,
            None,
        )
        .await
        .refusal()
    }
}

/// Composable Axum middleware helper applying `McpOAuthRateLimit` to an Axum route.
pub async fn mcp_oauth_rate_limit_middleware(
    limiter: Arc<McpOAuthRateLimit>,
    bucket: McpOAuthRateLimitBucket,
    ip_resolver: ClientIpResolver,
    req: Request<Body>,
    next: Next,
) -> Response<Body> {
    let client_ip = ip_resolver
        .resolve_from_request(&req)
        .unwrap_or_else(|| "unknown".to_string());
    let cred = if matches!(bucket, McpOAuthRateLimitBucket::McpRequest) {
        McpOAuthRateLimit::resolve_credential_key(req.headers())
    } else {
        None
    };

    if let Some(rejection) = limiter.enforce(bucket, &client_ip, cred.as_deref()).await {
        return rejection;
    }

    next.run(req).await
}
