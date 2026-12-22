//! Identity, public form, and MCP OAuth fixed-window rate limiters.

use crate::node_text::{is_hyphenated_uuid, js_trim};
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Response, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use ou_config::EnvSource;
use sha2::Sha256;
use std::collections::HashMap;
use std::sync::Arc;

use super::*;

// ============================================================================
// 1. IdentityRateLimit (`identity:rl:`, 15m, ALL 14 buckets, ALL fail-closed 503)
// ============================================================================

/// Buckets supported by `IdentityRateLimit` (all fail-closed `503`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdentityRateLimitBucket {
    /// `POST /login` (10 acct+IP / 150 IP).
    Login,
    /// `POST /status-page/login` (10 acct+IP / 150 IP).
    StatusPageLogin,
    /// `POST /public-dashboard-api/private-user/login/:dashboardId` (10 acct+IP / 150 IP).
    DashboardPrivateUserLogin,
    /// `POST /api/form/private-user/login/:formId` (10 acct+IP / 150 IP).
    FormPrivateUserLogin,
    /// `POST /verify-totp-auth`, `/verify-webauthn-auth`, `/verify-totp-enrolment` (10 acct+IP / 150 IP).
    TwoFactor,
    /// `POST /verify-backup-code` (10 acct+IP / 150 IP).
    BackupCode,
    /// `POST /signup` (10 acct+IP / 150 IP).
    SignUp,
    /// `POST /api/user/reauthentication` (10 acct+IP / 150 IP).
    Reauthentication,
    /// Discoverable passkey routes (300 IP).
    Passkey,
    /// `POST /identity/mobile-sso-exchange` (300 IP).
    MobileSsoExchange,
    /// `POST /identity/refresh-token` (300 IP).
    RefreshToken,
    /// `POST /login-with-magic-link` (150 IP).
    MagicLink,
    /// `POST /sign-up-invitation` (150 IP).
    SignUpInvitation,
    /// `POST /resend-verification-email` (20 IP).
    VerificationEmailResend,
}

impl IdentityRateLimitBucket {
    /// Exact wire/Redis bucket name matching `IdentityRateLimit.ts`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::StatusPageLogin => "status-page-login",
            Self::DashboardPrivateUserLogin => "dashboard-private-user-login",
            Self::FormPrivateUserLogin => "form-private-user-login",
            Self::TwoFactor => "two-factor",
            Self::BackupCode => "backup-code",
            Self::SignUp => "sign-up",
            Self::Reauthentication => "reauthentication",
            Self::Passkey => "passkey",
            Self::MobileSsoExchange => "mobile-sso-exchange",
            Self::RefreshToken => "refresh-token",
            Self::MagicLink => "magic-link",
            Self::SignUpInvitation => "sign-up-invitation",
            Self::VerificationEmailResend => "verification-email-resend",
        }
    }

    /// Returns `(rate_limited_429_message, unavailable_503_message)`.
    pub fn refusal_messages(self) -> (&'static str, &'static str) {
        match self {
            Self::VerificationEmailResend => (
                "Too many requests for a new verification email. Please try again later.",
                "Unable to send a verification email right now. Please try again shortly.",
            ),
            Self::SignUp => (
                "Too many sign-up attempts. Please try again later.",
                "Unable to sign you up right now. Please try again shortly.",
            ),
            // `REAUTHENTICATION_MESSAGES` (`Types/Accounts/Reauthentication.ts`), whose
            // text is also the key the UI translates by.
            Self::Reauthentication => (
                "Too many attempts to confirm it's you. Try again in a few minutes.",
                "We could not confirm it's you right now. Try again in a minute.",
            ),
            Self::RefreshToken => (
                "Too many session refresh requests. Please try again later.",
                "Unable to refresh your session right now. Please try again shortly.",
            ),
            _ => (
                "Too many sign-in attempts. Please try again later.",
                "Unable to sign you in right now. Please try again shortly.",
            ),
        }
    }
}

/// Counter scope for `IdentityRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityRateLimitScope {
    /// Per account + client IP.
    Account,
    /// Per client IP across all accounts.
    Ip,
}

rate_limit_scope_names!(IdentityRateLimitScope { Account => "account", Ip => "ip" });

/// Per-bucket window and threshold configuration for `IdentityRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentityBucketConfig {
    /// Fixed window duration in seconds (default `900`).
    pub window_seconds: u64,
    /// Maximum attempts per `(account, IP)` per window.
    pub per_account_limit: u64,
    /// Maximum attempts per IP per window.
    pub per_ip_limit: u64,
}

/// Configuration for all 14 `IdentityRateLimit` buckets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityRateLimitConfig {
    /// Bucket limits map.
    pub buckets: HashMap<IdentityRateLimitBucket, IdentityBucketConfig>,
}

impl Default for IdentityRateLimitConfig {
    fn default() -> Self {
        Self::from_env(&EnvSource::new())
    }
}

impl IdentityRateLimitConfig {
    /// Parses all 14 identity bucket settings from `env` with exact OneUptime defaults.
    pub fn from_env(env: &EnvSource) -> Self {
        let mut buckets = HashMap::new();
        let w = 15 * 60;

        let dual_specs = [
            (
                IdentityRateLimitBucket::Login,
                "IDENTITY_LOGIN_RATE_LIMIT",
                10,
                150,
            ),
            (
                IdentityRateLimitBucket::StatusPageLogin,
                "IDENTITY_STATUS_PAGE_LOGIN_RATE_LIMIT",
                10,
                150,
            ),
            (
                IdentityRateLimitBucket::DashboardPrivateUserLogin,
                "IDENTITY_DASHBOARD_PRIVATE_USER_LOGIN_RATE_LIMIT",
                10,
                150,
            ),
            (
                IdentityRateLimitBucket::FormPrivateUserLogin,
                "IDENTITY_FORM_PRIVATE_USER_LOGIN_RATE_LIMIT",
                10,
                150,
            ),
            (
                IdentityRateLimitBucket::TwoFactor,
                "IDENTITY_TWO_FACTOR_RATE_LIMIT",
                10,
                150,
            ),
            (
                IdentityRateLimitBucket::BackupCode,
                "IDENTITY_BACKUP_CODE_RATE_LIMIT",
                10,
                150,
            ),
            (
                IdentityRateLimitBucket::SignUp,
                "IDENTITY_SIGN_UP_RATE_LIMIT",
                10,
                150,
            ),
            (
                IdentityRateLimitBucket::Reauthentication,
                "IDENTITY_REAUTHENTICATION_RATE_LIMIT",
                10,
                150,
            ),
        ];

        for (bucket, prefix, def_acct, def_ip) in dual_specs {
            buckets.insert(
                bucket,
                IdentityBucketConfig {
                    window_seconds: parse_pos_u64(env, &format!("{prefix}_WINDOW_SECONDS"), w),
                    per_account_limit: parse_pos_u64(
                        env,
                        &format!("{prefix}_PER_ACCOUNT_PER_WINDOW"),
                        def_acct,
                    ),
                    per_ip_limit: parse_pos_u64(
                        env,
                        &format!("{prefix}_PER_IP_PER_WINDOW"),
                        def_ip,
                    ),
                },
            );
        }

        let ip_only_specs = [
            (
                IdentityRateLimitBucket::Passkey,
                "IDENTITY_PASSKEY_RATE_LIMIT",
                300,
            ),
            (
                IdentityRateLimitBucket::MobileSsoExchange,
                "IDENTITY_MOBILE_SSO_EXCHANGE_RATE_LIMIT",
                300,
            ),
            (
                IdentityRateLimitBucket::RefreshToken,
                "IDENTITY_REFRESH_TOKEN_RATE_LIMIT",
                300,
            ),
            (
                IdentityRateLimitBucket::MagicLink,
                "IDENTITY_MAGIC_LINK_RATE_LIMIT",
                150,
            ),
            (
                IdentityRateLimitBucket::SignUpInvitation,
                "IDENTITY_SIGN_UP_INVITATION_RATE_LIMIT",
                150,
            ),
            (
                IdentityRateLimitBucket::VerificationEmailResend,
                "IDENTITY_VERIFICATION_EMAIL_RESEND_RATE_LIMIT",
                20,
            ),
        ];

        for (bucket, prefix, def_ip) in ip_only_specs {
            let ip_lim = parse_pos_u64(env, &format!("{prefix}_PER_IP_PER_WINDOW"), def_ip);
            buckets.insert(
                bucket,
                IdentityBucketConfig {
                    window_seconds: parse_pos_u64(env, &format!("{prefix}_WINDOW_SECONDS"), w),
                    per_account_limit: ip_lim,
                    per_ip_limit: ip_lim,
                },
            );
        }

        Self { buckets }
    }

    /// Returns the active configuration for `bucket`.
    pub fn bucket(&self, bucket: IdentityRateLimitBucket) -> IdentityBucketConfig {
        self.buckets
            .get(&bucket)
            .copied()
            .unwrap_or(IdentityBucketConfig {
                window_seconds: 900,
                per_account_limit: 10,
                per_ip_limit: 150,
            })
    }
}

/// Fail-closed rate limiter for all 14 identity & authentication endpoints (`identity:rl:`).
#[derive(Debug, Clone)]
pub struct IdentityRateLimit {
    /// Redis/store key prefix (`"identity:rl:"`).
    pub key_prefix: &'static str,
    store: Arc<dyn RateLimitStore>,
    config: IdentityRateLimitConfig,
}

impl IdentityRateLimit {
    /// Exact key prefix matching `IdentityRateLimit.ts`.
    pub const KEY_PREFIX: &'static str = "identity:rl:";

    /// Creates a new `IdentityRateLimit`.
    pub fn new(store: Arc<dyn RateLimitStore>, config: IdentityRateLimitConfig) -> Self {
        Self {
            key_prefix: Self::KEY_PREFIX,
            store,
            config,
        }
    }

    /// Returns the bucket configuration for `bucket`.
    pub fn bucket_config(&self, bucket: IdentityRateLimitBucket) -> IdentityBucketConfig {
        self.config.bucket(bucket)
    }

    /// Extracts and normalizes an account email key from JSON request bodies (supporting
    /// both `data.email` and top-level `email`, as bare strings or `{ _type: "Email", value }`).
    pub fn resolve_account_key(body: &serde_json::Value) -> String {
        // `data?.["email"] ?? body?.["email"]`: a null address falls through too.
        let field = body
            .get("data")
            .and_then(|d| d.as_object())
            .and_then(|d| d.get("email"))
            .filter(|email| !email.is_null())
            .or_else(|| body.get("email"));

        let raw = match field {
            Some(serde_json::Value::String(s)) => Some(s.as_str()),
            Some(serde_json::Value::Object(obj)) => obj.get("value").and_then(|v| v.as_str()),
            _ => None,
        };

        match raw.map(js_trim).filter(|s| !s.is_empty()) {
            Some(email) => sanitize_key_segment(&email.to_lowercase(), true),
            None => "none".to_string(),
        }
    }

    /// Consumes one request attempt in `bucket` for `(account_key, client_ip)`.
    pub async fn consume(
        &self,
        bucket: IdentityRateLimitBucket,
        account_key: &str,
        client_ip: &str,
    ) -> RateLimitDecision<IdentityRateLimitScope> {
        let cfg = self.config.bucket(bucket);
        let now_ms = self.store.now_ms();
        let window_idx = window_index_for(now_ms, cfg.window_seconds);
        let ttl = cfg.window_seconds.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let b = bucket.as_str();
        let acct = sanitize_key_segment(account_key, true);

        let counters = [
            ClientCounterSpec {
                scope: IdentityRateLimitScope::Account,
                limit: cfg.per_account_limit,
                ipv6_network_limit: None,
                key_prefix: format!("{}{b}:a:{acct}:", self.key_prefix),
                window_index: window_idx,
            },
            ClientCounterSpec {
                scope: IdentityRateLimitScope::Ip,
                limit: cfg.per_ip_limit,
                ipv6_network_limit: None,
                key_prefix: format!("{}{b}:i:", self.key_prefix),
                window_index: window_idx,
            },
        ];

        match count_client_request(self.store.as_ref(), client_ip, ttl, &[], &counters).await {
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

    /// Evaluates a request and returns `None` when allowed or `Some(Response)` (`429`/`503`).
    /// Identity routes always fail closed (`503`) on store outage.
    pub async fn enforce(
        &self,
        bucket: IdentityRateLimitBucket,
        account_key: &str,
        client_ip: &str,
    ) -> Option<Response<Body>> {
        let (msg_429, msg_503) = bucket.refusal_messages();
        match self.consume(bucket, account_key, client_ip).await {
            RateLimitDecision::Allowed => None,
            RateLimitDecision::RateLimited {
                retry_after_seconds,
                ..
            } => Some(build_rate_limit_response(
                StatusCode::TOO_MANY_REQUESTS,
                msg_429,
                Some(retry_after_seconds),
            )),
            RateLimitDecision::CounterUnavailable => Some(build_rate_limit_response(
                StatusCode::SERVICE_UNAVAILABLE,
                msg_503,
                None,
            )),
        }
    }
}

// ============================================================================
// 2. FormRateLimit (`form:rl:`)
// ============================================================================

/// Buckets for `FormRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormRateLimitBucket {
    /// `GET /api/form/public/:shareKey` (60s, 120 form+IP / 600 IP, fail-open).
    Read,
    /// `POST /api/form/public/:shareKey/submit` (15m, 10 form+IP / 30 IP, fail-closed `503`).
    Submit,
}

impl FormRateLimitBucket {
    /// Wire/Redis bucket name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Submit => "submit",
        }
    }
}

/// Scopes for `FormRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormRateLimitScope {
    /// Per form + client IP.
    FormAndIp,
    /// Per client IP across all forms.
    Ip,
    /// Per form across all clients (post-validation submissions / hourly file allowance).
    Form,
}

rate_limit_scope_names!(FormRateLimitScope { FormAndIp => "form-and-ip", Ip => "ip", Form => "form" });

/// Configuration for `FormRateLimit` (with `FORM_*` -> `INCIDENT_FORM_*` env fallback).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormRateLimitConfig {
    /// Read window seconds (default `60`).
    pub read_window_seconds: u64,
    /// Read per form + IP limit (default `120`).
    pub read_per_form_and_ip: u64,
    /// Read per IP limit (default `600`).
    pub read_per_ip: u64,
    /// Submit window seconds (default `900`).
    pub submit_window_seconds: u64,
    /// Submit per form + IP limit (default `10`).
    pub submit_per_form_and_ip: u64,
    /// Submit per IP limit (default `30`).
    pub submit_per_ip: u64,
    /// Post-validation per-form submission window seconds (default `3600`).
    pub submit_per_form_window_seconds: u64,
    /// Post-validation per-form submission ceiling (default `60`).
    pub submit_per_form_limit: u64,
    /// File byte allowance window seconds (default `3600`).
    pub file_window_seconds: u64,
    /// File byte allowance ceiling per form per window (default `200 MiB`).
    pub file_limit_bytes: u64,
}

impl Default for FormRateLimitConfig {
    fn default() -> Self {
        Self::from_env(&EnvSource::new())
    }
}

impl FormRateLimitConfig {
    /// Loads form rate limit settings from `FORM_*` with `INCIDENT_FORM_*` fallback.
    pub fn from_env(env: &EnvSource) -> Self {
        let mb = parse_pos_u64_fallback(
            env,
            "FORM_SUBMIT_FILE_RATE_LIMIT_MEGABYTES_PER_FORM_PER_WINDOW",
            "INCIDENT_FORM_SUBMIT_FILE_RATE_LIMIT_MEGABYTES_PER_FORM_PER_WINDOW",
            200,
        );
        Self {
            read_window_seconds: parse_pos_u64_fallback(
                env,
                "FORM_RATE_LIMIT_WINDOW_SECONDS",
                "INCIDENT_FORM_RATE_LIMIT_WINDOW_SECONDS",
                60,
            ),
            read_per_form_and_ip: parse_pos_u64_fallback(
                env,
                "FORM_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW",
                "INCIDENT_FORM_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW",
                120,
            ),
            read_per_ip: parse_pos_u64_fallback(
                env,
                "FORM_RATE_LIMIT_PER_IP_PER_WINDOW",
                "INCIDENT_FORM_RATE_LIMIT_PER_IP_PER_WINDOW",
                600,
            ),
            submit_window_seconds: parse_pos_u64_fallback(
                env,
                "FORM_SUBMIT_RATE_LIMIT_WINDOW_SECONDS",
                "INCIDENT_FORM_SUBMIT_RATE_LIMIT_WINDOW_SECONDS",
                15 * 60,
            ),
            submit_per_form_and_ip: parse_pos_u64_fallback(
                env,
                "FORM_SUBMIT_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW",
                "INCIDENT_FORM_SUBMIT_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW",
                10,
            ),
            submit_per_ip: parse_pos_u64_fallback(
                env,
                "FORM_SUBMIT_RATE_LIMIT_PER_IP_PER_WINDOW",
                "INCIDENT_FORM_SUBMIT_RATE_LIMIT_PER_IP_PER_WINDOW",
                30,
            ),
            submit_per_form_window_seconds: parse_pos_u64_fallback(
                env,
                "FORM_SUBMIT_RATE_LIMIT_PER_FORM_WINDOW_SECONDS",
                "INCIDENT_FORM_SUBMIT_RATE_LIMIT_PER_FORM_WINDOW_SECONDS",
                60 * 60,
            ),
            submit_per_form_limit: parse_pos_u64_fallback(
                env,
                "FORM_SUBMIT_RATE_LIMIT_PER_FORM_PER_WINDOW",
                "INCIDENT_FORM_SUBMIT_RATE_LIMIT_PER_FORM_PER_WINDOW",
                60,
            ),
            file_window_seconds: parse_pos_u64_fallback(
                env,
                "FORM_SUBMIT_FILE_RATE_LIMIT_WINDOW_SECONDS",
                "INCIDENT_FORM_SUBMIT_FILE_RATE_LIMIT_WINDOW_SECONDS",
                60 * 60,
            ),
            file_limit_bytes: mb.saturating_mul(1024 * 1024),
        }
    }
}

/// Public form read/submit/post-validation/file-allowance rate limiter (`form:rl:`).
#[derive(Debug, Clone)]
pub struct FormRateLimit {
    /// Redis/store key prefix (`"form:rl:"`).
    pub key_prefix: &'static str,
    store: Arc<dyn RateLimitStore>,
    config: FormRateLimitConfig,
}

impl FormRateLimit {
    /// Exact key prefix matching `FormRateLimit.ts`.
    pub const KEY_PREFIX: &'static str = "form:rl:";

    /// Creates a new `FormRateLimit`.
    pub fn new(store: Arc<dyn RateLimitStore>, config: FormRateLimitConfig) -> Self {
        Self {
            key_prefix: Self::KEY_PREFIX,
            store,
            config,
        }
    }

    /// Returns the active configuration.
    pub fn config(&self) -> FormRateLimitConfig {
        self.config
    }

    /// Normalizes a form share key or form ID into `k:<uuid>`, `"none"`, or `"invalid"`.
    pub fn resolve_form_key(raw: Option<&str>) -> String {
        let Some(trimmed) = raw.map(js_trim).filter(|s| !s.is_empty()) else {
            return "none".to_string();
        };
        if is_hyphenated_uuid(trimmed) {
            format!("k:{}", trimmed.to_ascii_lowercase())
        } else {
            "invalid".to_string()
        }
    }

    /// Normalizes a custom-domain host into `d:<host>` or `"invalid"`.
    pub fn resolve_custom_domain_key(hostname: Option<&str>) -> String {
        let Some(trimmed) = hostname.map(js_trim).filter(|s| !s.is_empty()) else {
            return "invalid".to_string();
        };
        format!("d:{}", sanitize_key_segment(&trimmed.to_lowercase(), false))
    }

    /// Consumes one request against per-form+IP and per-IP counters.
    pub async fn consume(
        &self,
        bucket: FormRateLimitBucket,
        form_key: &str,
        client_ip: &str,
    ) -> RateLimitDecision<FormRateLimitScope> {
        let (window_seconds, per_form_ip, per_ip) = match bucket {
            FormRateLimitBucket::Read => (
                self.config.read_window_seconds,
                self.config.read_per_form_and_ip,
                self.config.read_per_ip,
            ),
            FormRateLimitBucket::Submit => (
                self.config.submit_window_seconds,
                self.config.submit_per_form_and_ip,
                self.config.submit_per_ip,
            ),
        };
        let now_ms = self.store.now_ms();
        let window_idx = window_index_for(now_ms, window_seconds);
        let ttl = window_seconds.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let b = bucket.as_str();

        let counters = [
            ClientCounterSpec {
                scope: FormRateLimitScope::FormAndIp,
                limit: per_form_ip,
                ipv6_network_limit: None,
                key_prefix: format!("{}{b}:fi:{form_key}:", self.key_prefix),
                window_index: window_idx,
            },
            ClientCounterSpec {
                scope: FormRateLimitScope::Ip,
                limit: per_ip,
                ipv6_network_limit: None,
                key_prefix: format!("{}{b}:i:", self.key_prefix),
                window_index: window_idx,
            },
        ];

        match count_client_request(self.store.as_ref(), client_ip, ttl, &[], &counters).await {
            Ok(None) => RateLimitDecision::Allowed,
            Ok(Some(refusal)) => RateLimitDecision::RateLimited {
                scope: refusal.scope,
                retry_after_seconds: seconds_until_window_end(now_ms, window_seconds),
                ipv6_network_64: refusal.ipv6_network_64,
                is_first_rejection_in_window: refusal.is_first_refusal_in_window,
            },
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }

    /// Enforces `Read` (fail-open) or `Submit` (fail-closed `503`).
    pub async fn enforce(
        &self,
        bucket: FormRateLimitBucket,
        form_key: &str,
        client_ip: &str,
    ) -> Option<Response<Body>> {
        match self.consume(bucket, form_key, client_ip).await {
            RateLimitDecision::Allowed => None,
            RateLimitDecision::RateLimited {
                retry_after_seconds,
                ..
            } => {
                let msg = match bucket {
                    FormRateLimitBucket::Read => "Too many requests. Please try again later.",
                    FormRateLimitBucket::Submit => {
                        "Too many submissions from your network. Please wait a few minutes and try again."
                    }
                };
                Some(build_rate_limit_response(
                    StatusCode::TOO_MANY_REQUESTS,
                    msg,
                    Some(retry_after_seconds),
                ))
            }
            RateLimitDecision::CounterUnavailable => match bucket {
                FormRateLimitBucket::Read => None, // fail-open
                FormRateLimitBucket::Submit => Some(build_rate_limit_response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Submissions cannot be accepted right now. Please try again in a few minutes.",
                    None,
                )),
            },
        }
    }

    /// Post-validation per-form hourly submission ceiling (`60/form/hr`, fail-closed `503`).
    pub async fn reserve_form_submission(
        &self,
        share_key: Option<&str>,
    ) -> RateLimitDecision<FormRateLimitScope> {
        let form_key = Self::resolve_form_key(share_key);
        let now_ms = self.store.now_ms();
        let win = self.config.submit_per_form_window_seconds;
        let idx = window_index_for(now_ms, win);
        let ttl = win.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let key = format!("{}submit:f:{form_key}:{idx}", self.key_prefix);

        match self.store.increment_by(&key, 1, ttl).await {
            Ok(count) if count > self.config.submit_per_form_limit => {
                RateLimitDecision::RateLimited {
                    scope: FormRateLimitScope::Form,
                    retry_after_seconds: seconds_until_window_end(now_ms, win),
                    ipv6_network_64: None,
                    is_first_rejection_in_window: count == self.config.submit_per_form_limit + 1,
                }
            }
            Ok(_) => RateLimitDecision::Allowed,
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }

    /// Hourly per-form file byte allowance (`200 MiB/form/hr`, fail-closed `503`).
    /// Rolls back the increment when `bytes` would exceed the remaining allowance.
    pub async fn reserve_form_file_bytes(
        &self,
        share_key: Option<&str>,
        bytes: u64,
    ) -> RateLimitDecision<FormRateLimitScope> {
        if bytes == 0 {
            return RateLimitDecision::Allowed;
        }
        let form_key = Self::resolve_form_key(share_key);
        let now_ms = self.store.now_ms();
        let win = self.config.file_window_seconds;
        let idx = window_index_for(now_ms, win);
        let ttl = win.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let key = format!("{}submit:fb:{form_key}:{idx}", self.key_prefix);

        match self.store.increment_by(&key, bytes, ttl).await {
            Ok(total) if total > self.config.file_limit_bytes => {
                let _ = self.store.decrement_by(&key, bytes, ttl).await;
                RateLimitDecision::RateLimited {
                    scope: FormRateLimitScope::Form,
                    retry_after_seconds: seconds_until_window_end(now_ms, win),
                    ipv6_network_64: None,
                    is_first_rejection_in_window: total.saturating_sub(bytes)
                        <= self.config.file_limit_bytes,
                }
            }
            Ok(_) => RateLimitDecision::Allowed,
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }
}

// ============================================================================
// 3. McpOAuthRateLimit (`mcpoauth:rl:`, 15m)
// ============================================================================

/// Buckets for `McpOAuthRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum McpOAuthRateLimitBucket {
    /// `authorize` (300/15m, fail-open).
    Authorize,
    /// `token` (1200/15m, fail-open).
    Token,
    /// `register` (60/15m, **fail-closed `503`**).
    Register,
    /// `revoke` (600/15m, fail-open).
    Revoke,
    /// `consent` (600/15m, fail-open).
    Consent,
    /// `mcp-request` (3000/IP + 1500/SHA-256 credential key, fail-open).
    McpRequest,
}

impl RateLimitScopeName for McpOAuthRateLimitBucket {
    fn scope_name(&self) -> &'static str {
        self.as_str()
    }
}

impl McpOAuthRateLimitBucket {
    /// Exact wire/Redis bucket name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Authorize => "authorize",
            Self::Token => "token",
            Self::Register => "register",
            Self::Revoke => "revoke",
            Self::Consent => "consent",
            Self::McpRequest => "mcp-request",
        }
    }

    /// Returns `true` for buckets that fail closed (`503`) on store outage (`Register`).
    pub fn fails_closed(self) -> bool {
        matches!(self, Self::Register)
    }
}

/// Configuration for `McpOAuthRateLimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpOAuthRateLimitConfig {
    /// Window for `McpRequest` (default `900s`).
    pub mcp_request_window_seconds: u64,
    /// Per-IP limit for `McpRequest` (default `3000`).
    pub mcp_request_per_ip: u64,
    /// Per-credential SHA-256 hash limit for `McpRequest` (default `1500`).
    pub mcp_request_per_key: u64,
}

impl Default for McpOAuthRateLimitConfig {
    fn default() -> Self {
        Self::from_env(&EnvSource::new())
    }
}

impl McpOAuthRateLimitConfig {
    /// Parses `MCP_REQUEST_RATE_LIMIT_*` overrides from `env`.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            mcp_request_window_seconds: parse_pos_u64(
                env,
                "MCP_REQUEST_RATE_LIMIT_WINDOW_SECONDS",
                15 * 60,
            ),
            mcp_request_per_ip: parse_pos_u64(
                env,
                "MCP_REQUEST_RATE_LIMIT_PER_IP_PER_WINDOW",
                3000,
            ),
            mcp_request_per_key: parse_pos_u64(
                env,
                "MCP_REQUEST_RATE_LIMIT_PER_KEY_PER_WINDOW",
                1500,
            ),
        }
    }
}

/// MCP OAuth & JSON-RPC rate limiter (`mcpoauth:rl:`).
#[derive(Debug, Clone)]
pub struct McpOAuthRateLimit {
    /// Redis/store key prefix (`"mcpoauth:rl:"`).
    pub key_prefix: &'static str,
    store: Arc<dyn RateLimitStore>,
    config: McpOAuthRateLimitConfig,
}

impl McpOAuthRateLimit {
    /// Exact key prefix matching `McpOAuthRateLimit.ts`.
    pub const KEY_PREFIX: &'static str = "mcpoauth:rl:";

    /// Creates a new `McpOAuthRateLimit`.
    pub fn new(store: Arc<dyn RateLimitStore>, config: McpOAuthRateLimitConfig) -> Self {
        Self {
            key_prefix: Self::KEY_PREFIX,
            store,
            config,
        }
    }

    /// Returns `(window_seconds, per_ip_limit, optional_per_key_limit)`.
    pub fn bucket_limits(&self, bucket: McpOAuthRateLimitBucket) -> (u64, u64, Option<u64>) {
        match bucket {
            McpOAuthRateLimitBucket::Authorize => (15 * 60, 300, None),
            McpOAuthRateLimitBucket::Token => (15 * 60, 1200, None),
            McpOAuthRateLimitBucket::Register => (15 * 60, 60, None),
            McpOAuthRateLimitBucket::Revoke => (15 * 60, 600, None),
            McpOAuthRateLimitBucket::Consent => (15 * 60, 600, None),
            McpOAuthRateLimitBucket::McpRequest => (
                self.config.mcp_request_window_seconds,
                self.config.mcp_request_per_ip,
                Some(self.config.mcp_request_per_key),
            ),
        }
    }

    /// Derives a 32-hex-char SHA-256 identifier from `x-api-key`, `apikey`, or
    /// `Authorization: Bearer <token>` so raw credentials are never written to Redis keys.
    pub fn resolve_credential_key(headers: &HeaderMap) -> Option<String> {
        let single = |name: &str| -> Option<String> {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        };

        let credential = match single("x-api-key").or_else(|| single("apikey")) {
            Some(key) => key,
            None => {
                let auth = single("authorization")?;
                bearer_token(&auth).unwrap_or(&auth).to_string()
            }
        };
        let digest = hex::encode(Sha256::digest(credential.as_bytes()));
        Some(digest[..32].to_string())
    }

    /// Consumes one request in `bucket` for `client_ip` and optional hashed `credential_key`.
    pub async fn consume(
        &self,
        bucket: McpOAuthRateLimitBucket,
        client_ip: &str,
        credential_key: Option<&str>,
    ) -> RateLimitDecision<McpOAuthRateLimitBucket> {
        let (window_seconds, ip_limit, per_key_limit) = self.bucket_limits(bucket);
        let now_ms = self.store.now_ms();
        let window_idx = window_index_for(now_ms, window_seconds);
        let ttl = window_seconds.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let b = bucket.as_str();

        let mut fixed = Vec::new();
        if let (Some(key_limit), Some(cred)) = (per_key_limit, credential_key) {
            fixed.push(FixedCounterSpec {
                scope: bucket,
                key: format!("{}{b}:key:{cred}:{window_idx}", self.key_prefix),
                limit: key_limit,
            });
        }

        let counters = [ClientCounterSpec {
            scope: bucket,
            limit: ip_limit,
            ipv6_network_limit: None,
            key_prefix: format!("{}{b}:", self.key_prefix),
            window_index: window_idx,
        }];

        match count_client_request(self.store.as_ref(), client_ip, ttl, &fixed, &counters).await {
            Ok(None) => RateLimitDecision::Allowed,
            Ok(Some(refusal)) => RateLimitDecision::RateLimited {
                scope: refusal.scope,
                retry_after_seconds: seconds_until_window_end(now_ms, window_seconds),
                ipv6_network_64: refusal.ipv6_network_64,
                is_first_rejection_in_window: refusal.is_first_refusal_in_window,
            },
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }

    /// Enforces the bucket (`Register` fails closed `503`; all others fail open),
    /// refusing as the route Node mounts the bucket on refuses
    /// (`McpOAuthRateLimit.getMiddleware`'s `onRejected`):
    ///
    /// - `Authorize`: the authorization page's plain text, never stored
    ///   (`rejectAuthorization` in `OAuthRoutes.ts`);
    /// - `Token`, `Register`, `Revoke`: the OAuth back-channel's
    ///   `{ error, error_description }`, never stored (`rejectAsOAuthError`);
    /// - `Consent`: the API's own `{ message }` (`rejectAsApiError`);
    /// - `McpRequest`: a JSON-RPC error (`RouteHandler.ts`).
    ///
    /// A `429` carries `Retry-After`, which Node's middleware sets before the
    /// route refuses. Only `Register` fails closed, and its route refuses as the
    /// OAuth back-channel does.
    pub async fn enforce(
        &self,
        bucket: McpOAuthRateLimitBucket,
        client_ip: &str,
        credential_key: Option<&str>,
    ) -> Option<Response<Body>> {
        match self.consume(bucket, client_ip, credential_key).await {
            RateLimitDecision::Allowed => None,
            RateLimitDecision::RateLimited {
                retry_after_seconds,
                ..
            } => {
                let mut refusal = mcp_oauth_too_many_requests(bucket);
                refusal.headers_mut().insert(
                    header::RETRY_AFTER,
                    HeaderValue::from(retry_after_seconds.max(1)),
                );
                Some(refusal)
            }
            RateLimitDecision::CounterUnavailable => bucket.fails_closed().then(|| {
                mcp_oauth_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "temporarily_unavailable",
                    "The authorization server is temporarily unavailable. Please try again later.",
                )
            }),
        }
    }
}

/// What every MCP OAuth route says when it refuses for too many requests
/// (`TOO_MANY_REQUESTS_DESCRIPTION` in `OAuthRoutes.ts`).
pub(super) const MCP_OAUTH_TOO_MANY_REQUESTS: &str = "Too many requests. Please try again later.";

/// The `429` the route `bucket` is mounted on answers in Node, without its
/// `Retry-After`.
pub(super) fn mcp_oauth_too_many_requests(bucket: McpOAuthRateLimitBucket) -> Response<Body> {
    match bucket {
        McpOAuthRateLimitBucket::Authorize => {
            let mut refusal = (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                MCP_OAUTH_TOO_MANY_REQUESTS,
            )
                .into_response();
            set_oauth_no_store(refusal.headers_mut());
            refusal
        }
        McpOAuthRateLimitBucket::Token
        | McpOAuthRateLimitBucket::Register
        | McpOAuthRateLimitBucket::Revoke => mcp_oauth_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_requests",
            MCP_OAUTH_TOO_MANY_REQUESTS,
        ),
        McpOAuthRateLimitBucket::Consent => build_rate_limit_response(
            StatusCode::TOO_MANY_REQUESTS,
            MCP_OAUTH_TOO_MANY_REQUESTS,
            None,
        ),
        McpOAuthRateLimitBucket::McpRequest => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(serde_json::json!({
                "jsonrpc": "2.0",
                "error": {
                    "code": -32000,
                    "message": "Too many MCP requests. Please try again later.",
                },
                "id": null,
            })),
        )
            .into_response(),
    }
}

/// An OAuth back-channel error as `OAuthHttp.sendError` answers it: its
/// `{ error, error_description }`, never stored.
pub(super) fn mcp_oauth_error(
    status: StatusCode,
    error: &str,
    description: &str,
) -> Response<Body> {
    let mut refusal = (
        status,
        Json(serde_json::json!({ "error": error, "error_description": description })),
    )
        .into_response();
    set_oauth_no_store(refusal.headers_mut());
    refusal
}

/// `OAuthHttp.setNoStore`.
pub(super) fn set_oauth_no_store(headers: &mut HeaderMap) {
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
}
