//! PostgreSQL-backed Enterprise License store, HTTP routers, and worker helpers.
//!
//! Reads and writes Node's exact tables: `GlobalConfig`, `EnterpriseLicense`,
//! `EnterpriseLicenseInstance`, `EnterpriseLicenseActivity`,
//! `EnterpriseLicenseAccessLink`, and `User`.

use crate::caller::{thrown, with_callers, Caller, EeAuth};
use crate::license::{
    classify_license, compute_effective_user_count, evaluate_seat_limit,
    format_seat_limit_reached_message, get_due_reminder, instance_last_communicated_at,
    is_instance_counted_towards_usage, is_license_live, is_timestamp_within_usage_window,
    license_may_replace, license_reason_message, license_server_rate_refusal, no_store_json,
    parse_instance_id, reminder_dedup_key, sanitize_master_admin_emails,
    sanitize_user_email_hashes, sha256_hex, sign_license_token, verify_license_token, ClientPeer,
    EffectiveLicenseUsageInput, EnterpriseFeature, LicenseEnvironment, LicenseError, LicenseInputs,
    LicenseInputsLoader, LicenseInstanceUsageRecord, LicenseProvider, LicenseServerRateLimitBucket,
    LicenseServerRateLimiter, LicenseSnapshot, LicenseStatus, LicenseTokenClaims,
    LicenseTokenSource, LicenseUserCountSource, LicenseVerification, ReportedInstanceUsage,
    DEFAULT_EXPIRY_REMINDER_DAYS, GRACE_PERIOD_DAYS, INSTANCE_USAGE_FRESHNESS_DAYS,
    LICENSE_TOKEN_AUDIENCE, LICENSE_TOKEN_ISSUER, MAX_INSTANCES_PER_LICENSE,
    MAX_SELF_SERVED_OFFLINE_INSTALLATIONS, OFFLINE_TOKEN_EXPIRED_ERROR,
    OFFLINE_TOKEN_UNAVAILABLE_ERROR, TOO_MANY_INSTANCES,
};
use crate::license_hooks::{mask_license_key, parse_license_contacts};
use crate::marketplace::{classify_marketplace_license, SelfHostedUsageState};
use crate::pg_billing::BillingMailer;
use async_trait::async_trait;
use aws_lc_rs::signature::Ed25519KeyPair;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_app::keys::{encryption_secret, DEFAULT_ENCRYPTION_SECRET};
use ou_app::licensing::{
    build_license_response, CloudMarketplace, EnterpriseLicenseEnvironment,
    EnterpriseLicenseFeatures, EnterpriseLicenseGraceReason, EnterpriseLicenseSnapshot,
    EnterpriseLicenseStatus, EnterpriseLicenseTokenSource, EnterpriseLicenseVerification,
    EnterpriseLicensing, EnterpriseMarketplaceBillingState, LicenseResponseAudience,
    LicenseResponseConfig, LicenseResponseData, LicenseResponseSettings, SeatUsage,
};
use ou_auth::crypto_tokens::generate_opaque_token;
use ou_auth::server_sending::SeatLimitChecker;
use ou_auth::AuthError;
use ou_base_api::session_token::is_valid_email;
use ou_config::EnvSource;
use ou_db_pg::DbError;
use ou_runtime::app_metrics::access::{count_license_sync, LicenseSyncOutcome};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row as _};
use std::collections::{BTreeSet, HashSet};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// Activity type recorded when an offline token is issued (`EnterpriseLicenseActivityType.OfflineTokenIssued`).
pub const ACTIVITY_OFFLINE_TOKEN_ISSUED: &str = "OfflineTokenIssued";

/// Activity type recorded when a license email is sent (`EnterpriseLicenseActivityType.LicenseEmail`).
pub const ACTIVITY_LICENSE_EMAIL: &str = "LicenseEmail";

/// Backwards-compatible alias for [`ACTIVITY_LICENSE_EMAIL`].
pub const ACTIVITY_LICENSE_EMAIL_SENT: &str = ACTIVITY_LICENSE_EMAIL;

/// Activity type recorded when a renewal email is sent (`EnterpriseLicenseActivityType.RenewalEmail`).
pub const ACTIVITY_RENEWAL_EMAIL: &str = "RenewalEmail";

/// Activity type recorded when an expiry reminder is sent (`EnterpriseLicenseActivityType.ExpiryReminder`).
pub const ACTIVITY_EXPIRY_REMINDER: &str = "ExpiryReminder";

/// Activity type recorded when a license page link email is sent (`EnterpriseLicenseActivityType.PageLinkEmail`).
pub const ACTIVITY_PAGE_LINK_EMAIL: &str = "PageLinkEmail";

/// Activity type recorded when the license key is revealed on the customer page (`EnterpriseLicenseActivityType.LicenseKeyShown`).
pub const ACTIVITY_LICENSE_KEY_SHOWN: &str = "LicenseKeyShown";

/// Delivery status values (`EnterpriseLicenseEmailDelivery`).
pub const DELIVERY_SENT: &str = "Sent";
/// Some recipients succeeded and some failed (`EnterpriseLicenseEmailDelivery.PartlySent`).
pub const DELIVERY_PARTLY_SENT: &str = "PartlySent";
/// No recipient succeeded (`EnterpriseLicenseEmailDelivery.Failed`).
pub const DELIVERY_FAILED: &str = "Failed";
/// No valid recipient addresses existed (`EnterpriseLicenseEmailDelivery.NoRecipients`).
pub const DELIVERY_NO_RECIPIENTS: &str = "NoRecipients";

/// Lifetime of a customer license page access link in days (`ENTERPRISE_LICENSE_PAGE_LINK_VALID_FOR_DAYS`).
pub const LICENSE_PAGE_LINK_VALID_FOR_DAYS: i64 = 14;

/// Parses an Ed25519 PKCS#8 private key from multi-line PEM, single-line PEM with
/// literal `\n` escapes, base64-encoded PEM, or raw base64 DER
/// (`ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY`, as documented in `ee/README.md`).
pub fn parse_ed25519_signing_key_pem(raw: &str) -> Option<Ed25519KeyPair> {
    let normalized = raw.trim().replace("\\r", "").replace("\\n", "\n");
    let der = if normalized.contains("-----BEGIN") {
        decode_pem_body(&normalized)?
    } else {
        let compact: String = normalized.chars().filter(|c| !c.is_whitespace()).collect();
        let decoded = BASE64_STD.decode(compact.as_bytes()).ok()?;
        if let Ok(as_utf8) = std::str::from_utf8(&decoded) {
            let inner = as_utf8.trim().replace("\\r", "").replace("\\n", "\n");
            if inner.contains("-----BEGIN") {
                decode_pem_body(&inner)?
            } else {
                decoded
            }
        } else {
            decoded
        }
    };
    Ed25519KeyPair::from_pkcs8_maybe_unchecked(&der).ok()
}

fn decode_pem_body(pem: &str) -> Option<Vec<u8>> {
    let b64: String = pem
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("-----"))
        .collect();
    BASE64_STD.decode(b64.as_bytes()).ok()
}

/// One row from `"EnterpriseLicense"`.
#[derive(Clone)]
pub struct PgEnterpriseLicense {
    /// `_id`.
    pub id: Uuid,
    /// `"companyName"`.
    pub company_name: String,
    /// `"licenseKey"`.
    pub license_key: String,
    /// `"expiresAt"`.
    pub expires_at: DateTime<Utc>,
    /// `"userLimit"`.
    pub user_limit: Option<u64>,
    /// `"isEvaluationLicense"`.
    pub is_evaluation: bool,
    /// `"canBeWhiteLabelled"`.
    pub can_be_white_labelled: bool,
    /// `"email"`.
    pub email: Option<String>,
    /// `"otherContactEmails"`.
    pub other_contact_emails: Option<String>,
    /// `"currentUserCount"`.
    pub current_user_count: Option<u64>,
    /// `"userCountUpdatedAt"`.
    pub user_count_updated_at: Option<DateTime<Utc>>,
    /// `"userCountSource"`.
    pub user_count_source: Option<String>,
    /// `"legacyUserCount"`.
    pub legacy_user_count: Option<u64>,
    /// `"legacyUserCountUpdatedAt"`.
    pub legacy_user_count_updated_at: Option<DateTime<Utc>>,
    /// `"customerNotifiedExpiresAt"`.
    pub customer_notified_expires_at: Option<DateTime<Utc>>,
}

impl PgEnterpriseLicense {
    /// Returns every valid contact email for this license (primary first, then others),
    /// matching `EnterpriseLicenseContacts.getContacts`.
    pub fn contacts(&self) -> Vec<String> {
        let mut contacts = Vec::new();
        if let Some(primary) = self
            .email
            .as_deref()
            .map(|e| e.trim().to_ascii_lowercase())
            .filter(|e| !e.is_empty() && is_valid_email(e))
        {
            contacts.push(primary);
        }
        if let Some(other) = self.other_contact_emails.as_deref() {
            let (emails, _) = parse_license_contacts(other);
            for email in emails {
                if !contacts.contains(&email) {
                    contacts.push(email);
                }
            }
        }
        contacts
    }
}

/// Never prints the license key.
impl fmt::Debug for PgEnterpriseLicense {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgEnterpriseLicense")
            .field("id", &self.id)
            .field("company_name", &self.company_name)
            .field("expires_at", &self.expires_at)
            .field("user_limit", &self.user_limit)
            .field("is_evaluation", &self.is_evaluation)
            .field("can_be_white_labelled", &self.can_be_white_labelled)
            .finish_non_exhaustive()
    }
}

/// One row from `"EnterpriseLicenseInstance"`.
#[derive(Debug, Clone)]
pub struct PgLicenseInstance {
    /// `"instanceId"`.
    pub instance_id: String,
    /// `"createdAt"`.
    pub created_at: Option<DateTime<Utc>>,
    /// `"userCount"`.
    pub user_count: u64,
    /// `"userEmailHashes"`.
    pub user_email_hashes: BTreeSet<String>,
    /// `"masterAdminEmails"`.
    pub master_admin_emails: Vec<String>,
    /// `"lastReportedAt"`.
    pub last_reported_at: Option<DateTime<Utc>>,
    /// `"host"`.
    pub host: Option<String>,
    /// `"oneuptimeVersion"`.
    pub oneuptime_version: Option<String>,
}

/// An opened customer license page access link (`OpenedLicensePage`).
#[derive(Debug, Clone)]
pub struct PgOpenedLicensePage {
    /// Access link row `_id`.
    pub link_id: Uuid,
    /// Contact email the link was created for.
    pub viewer_email: String,
    /// When the link stops working.
    pub link_expires_at: DateTime<Utc>,
    /// Owning license record.
    pub license: PgEnterpriseLicense,
}

/// Inputs for upserting an `"EnterpriseLicenseInstance"` row.
#[derive(Debug, Clone)]
pub struct UpsertLicenseInstance<'a> {
    /// Owning license `_id`.
    pub license_id: Uuid,
    /// Reporting installation's `instanceId`.
    pub instance_id: &'a str,
    /// Optional host string.
    pub host: Option<&'a str>,
    /// Optional OneUptime version string.
    pub version: Option<&'a str>,
    /// Optional reported user count (None on validate).
    pub user_count: Option<u64>,
    /// Optional hashed user emails (None on validate).
    pub user_email_hashes: Option<&'a [String]>,
    /// Optional master admin emails (None on validate).
    pub master_admin_emails: Option<&'a [String]>,
    /// Timestamp of this report/validation.
    pub now: DateTime<Utc>,
}

/// Sync fields written to self-hosted `"GlobalConfig"` after reporting usage.
#[derive(Debug, Clone, Default)]
pub struct LicenseSyncUpdate {
    /// Signed Ed25519 token returned by license server.
    pub license_token: Option<String>,
    /// License expiration timestamp.
    pub expires_at: Option<DateTime<Utc>>,
    /// Licensed company name.
    pub company_name: Option<String>,
    /// Seat limit.
    pub user_limit: Option<i32>,
    /// When `true`, writes `user_limit` verbatim (clearing the column when `None`).
    pub update_user_limit: bool,
    /// Evaluation flag.
    pub is_evaluation: Option<bool>,
    /// Aggregated user count across instances.
    pub current_user_count: Option<i32>,
    /// Timestamp when count was updated.
    pub user_count_updated_at: Option<DateTime<Utc>>,
    /// Reported installation summaries (`GlobalConfig.enterpriseLicenseInstances`).
    pub instances: Option<serde_json::Value>,
}

/// Default OneUptime Enterprise license server origin.
pub const DEFAULT_ENTERPRISE_LICENSE_SERVER_URL: &str = "https://oneuptime.com";

/// Whether plain http may carry the license key (`IsDevelopment || IsTest`): only where
/// `ENVIRONMENT` says this is a development or a test installation.
fn allows_insecure_license_server(env: &EnvSource) -> bool {
    matches!(env.get("ENVIRONMENT"), Some("development" | "test"))
}

/// Whether `value` is an address the license key may be sent to (`resolveEnterpriseLicenseServerUrl`):
/// an https URL, or an http one where `allow_insecure`, that parses as a URL.
fn is_usable_license_server_address(value: &str, allow_insecure: bool) -> bool {
    let lower = value.to_ascii_lowercase();
    let is_https = lower.starts_with("https://");
    let is_http = lower.starts_with("http://");
    (is_https || (is_http && allow_insecure)) && url::Url::parse(value).is_ok()
}

/// The license server a self-hosted Enterprise install activates against and reports its seats to
/// (`resolveEnterpriseLicenseServerUrl`): `ENTERPRISE_LICENSE_SERVER_URL`, trimmed and without its
/// trailing slashes. The license key travels in these requests, so plain http is taken only in a
/// development or test environment; anything else unusable - empty, unparseable, another scheme,
/// or http in production - is the default, rather than the key sent in the clear.
pub fn resolve_enterprise_license_server_url(env: &EnvSource) -> String {
    let value = env
        .get("ENTERPRISE_LICENSE_SERVER_URL")
        .unwrap_or_default()
        .trim()
        .trim_end_matches('/');
    if value.is_empty()
        || !is_usable_license_server_address(value, allows_insecure_license_server(env))
    {
        return DEFAULT_ENTERPRISE_LICENSE_SERVER_URL.to_string();
    }
    value.to_string()
}

/// An address `name` gives in place of one made from the license server's, held to what the
/// license server's address is held to: one plain http would carry the key to outside a
/// development or test environment, or one that does not parse, is not taken.
fn license_endpoint_override(env: &EnvSource, name: &str) -> Option<String> {
    env.get_non_empty(name).filter(|value| {
        is_usable_license_server_address(value, allows_insecure_license_server(env))
    })
}

struct PgLicenseEnvConfig {
    token_file_path: Option<String>,
    env_token: Option<String>,
    accept_unverified_legacy: bool,
    is_billing_enabled: bool,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    configured_marketplace: Option<CloudMarketplace>,
    license_server_url: Option<String>,
    validation_url: Option<String>,
    host: Option<String>,
    app_version: Option<String>,
    public_url: String,
    mailer: Option<Arc<dyn BillingMailer>>,
    response_settings: LicenseResponseSettings,
}

impl Default for PgLicenseEnvConfig {
    fn default() -> Self {
        Self {
            token_file_path: None,
            env_token: None,
            accept_unverified_legacy: true,
            is_billing_enabled: false,
            encryption_secret: DEFAULT_ENCRYPTION_SECRET.to_string(),
            previous_encryption_secret: None,
            configured_marketplace: None,
            license_server_url: None,
            validation_url: None,
            host: None,
            app_version: None,
            public_url: DEFAULT_ENTERPRISE_LICENSE_SERVER_URL.to_string(),
            mailer: None,
            response_settings: LicenseResponseSettings::from_env(&EnvSource::new()),
        }
    }
}

/// PostgreSQL store for both self-hosted License Client (`GlobalConfig`)
/// and Cloud License Server (`EnterpriseLicense*`) tables.
#[derive(Clone)]
pub struct PgLicenseStore {
    pool: PgPool,
    env_cfg: Arc<RwLock<PgLicenseEnvConfig>>,
    marketplace_state: Arc<RwLock<Option<EnterpriseMarketplaceBillingState>>>,
}

impl fmt::Debug for PgLicenseStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let cfg = self.env_cfg.read();
        f.debug_struct("PgLicenseStore")
            .field("has_token_file", &cfg.token_file_path.is_some())
            .field("has_env_token", &cfg.env_token.is_some())
            .field("accept_unverified_legacy", &cfg.accept_unverified_legacy)
            .field("is_billing_enabled", &cfg.is_billing_enabled)
            .finish_non_exhaustive()
    }
}

type GlobalConfigLicenseRow = (
    Option<Uuid>,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<String>,
    Option<i32>,
    Option<bool>,
    Option<DateTime<Utc>>,
    Option<String>,
    Option<serde_json::Value>,
);

type LicenseResponseConfigRow = (
    Option<String>,
    Option<String>,
    Option<i32>,
    Option<DateTime<Utc>>,
    Option<serde_json::Value>,
    Option<serde_json::Value>,
    Option<Uuid>,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<String>,
);

type EnterpriseLicenseRow = (
    Uuid,
    String,
    String,
    DateTime<Utc>,
    Option<i32>,
    bool,
    bool,
    Option<String>,
    Option<String>,
    Option<i32>,
    Option<DateTime<Utc>>,
    Option<String>,
    Option<i32>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
);

type LicenseInstanceRow = (
    String,
    Option<DateTime<Utc>>,
    Option<i32>,
    Option<serde_json::Value>,
    Option<serde_json::Value>,
    Option<DateTime<Utc>>,
    Option<String>,
    Option<String>,
);

impl PgLicenseStore {
    /// Creates a store over `pool` with default self-hosted settings.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            env_cfg: Arc::new(RwLock::new(PgLicenseEnvConfig::default())),
            marketplace_state: Arc::new(RwLock::new(None)),
        }
    }

    /// Creates a store configured from `env`.
    pub fn from_env(pool: PgPool, env: &EnvSource) -> Self {
        let store = Self::new(pool);
        store.configure_from_env(env);
        store
    }

    /// Updates environment-derived license settings in-place across all clones.
    pub fn configure_from_env(&self, env: &EnvSource) {
        let mut cfg = self.env_cfg.write();
        cfg.token_file_path = env.get_non_empty("ENTERPRISE_LICENSE_TOKEN_FILE");
        cfg.env_token = env.get_non_empty("ENTERPRISE_LICENSE_TOKEN");
        cfg.accept_unverified_legacy = env.parse_switch(
            "ACCEPT_UNVERIFIED_LEGACY_LICENSES",
            true,
            true,
            &mut Vec::new(),
        );
        cfg.is_billing_enabled = env.parse_switch("BILLING_ENABLED", false, true, &mut Vec::new());
        cfg.encryption_secret = encryption_secret(env);
        cfg.previous_encryption_secret = env.previous_encryption_secret();
        cfg.configured_marketplace = env
            .get_non_empty("ENTERPRISE_MARKETPLACE")
            .and_then(|v| parse_configured_marketplace(&v));
        cfg.license_server_url = Some(resolve_enterprise_license_server_url(env));
        cfg.validation_url = license_endpoint_override(env, "ENTERPRISE_LICENSE_VALIDATION_URL");
        cfg.host = env.get_non_empty("HOST");
        cfg.app_version = env.get_non_empty("APP_VERSION");
        if let Some(ref host) = cfg.host {
            let proto = env
                .get_non_empty("HTTP_PROTOCOL")
                .unwrap_or_else(|| "https".to_string());
            cfg.public_url = format!("{}://{}", proto.trim_end_matches("://"), host);
        }
        cfg.response_settings = LicenseResponseSettings::from_env(env);
    }

    /// Attaches a transactional mailer and base public URL for license-server emails.
    pub fn set_mailer(&self, mailer: Option<Arc<dyn BillingMailer>>, public_url: &str) {
        let mut cfg = self.env_cfg.write();
        cfg.mailer = mailer;
        let url = public_url.trim();
        if !url.is_empty() {
            cfg.public_url = url.to_string();
        }
    }

    fn configured_mailer_and_url(&self) -> (Option<Arc<dyn BillingMailer>>, String) {
        let cfg = self.env_cfg.read();
        (cfg.mailer.clone(), cfg.public_url.clone())
    }

    /// Returns whether billing/Cloud mode is currently configured on this store.
    pub fn is_billing_enabled(&self) -> bool {
        self.env_cfg.read().is_billing_enabled
    }

    /// Returns whether the installation's license is managed declaratively via env or file.
    pub fn is_declarative_configured(&self) -> bool {
        let cfg = self.env_cfg.read();
        cfg.token_file_path.is_some() || cfg.env_token.is_some()
    }

    /// Returns the configured cloud marketplace matching the loaded `GlobalConfig`
    /// marketplace billing state, if any.
    pub fn active_marketplace(&self) -> Option<CloudMarketplace> {
        let configured = self.env_cfg.read().configured_marketplace?;
        let state = self.marketplace_state.read();
        state
            .as_ref()
            .filter(|s| s.marketplace() == configured)
            .map(EnterpriseMarketplaceBillingState::marketplace)
    }

    /// Returns the current license response settings derived from environment.
    pub fn response_settings(&self) -> LicenseResponseSettings {
        self.env_cfg.read().response_settings.clone()
    }

    /// Resolves the online license validation endpoint URL.
    pub fn validation_url(&self) -> String {
        let cfg = self.env_cfg.read();
        if let Some(ref explicit) = cfg.validation_url {
            return explicit.clone();
        }
        let base = cfg
            .license_server_url
            .as_deref()
            .unwrap_or(DEFAULT_ENTERPRISE_LICENSE_SERVER_URL);
        format!("{base}/api/enterprise-license/validate")
    }

    fn encrypt_column(&self, plaintext: &str) -> String {
        let secret = self.env_cfg.read().encryption_secret.clone();
        ou_crypto::encrypt(plaintext, &secret)
    }

    fn decrypt_column(&self, stored: &str) -> String {
        let (secret, prev) = {
            let cfg = self.env_cfg.read();
            (
                cfg.encryption_secret.clone(),
                cfg.previous_encryption_secret.clone(),
            )
        };
        ou_crypto::decrypt_strict(stored, &secret)
            .or_else(|| {
                prev.as_deref()
                    .and_then(|prev_secret| ou_crypto::decrypt_strict(stored, prev_secret))
            })
            .unwrap_or_else(|| stored.to_string())
    }

    /// Reads the singleton `"GlobalConfig"` license columns (decrypting
    /// `"enterpriseLicenseKey"` and `"enterpriseLicenseToken"` with `ou-crypto`
    /// and loading `"enterpriseMarketplaceBilling"`), stamping
    /// `"enterpriseEditionFirstSeenAt"` once when missing.
    pub async fn load_license_inputs_at(
        &self,
        now: DateTime<Utc>,
    ) -> Result<LicenseInputs, sqlx::Error> {
        let row: Option<GlobalConfigLicenseRow> = sqlx::query_as(
            r#"SELECT "instanceId", "enterpriseLicenseToken", "enterpriseLicenseExpiresAt",
                      "enterpriseCompanyName", "enterpriseLicenseUserLimit",
                      "enterpriseLicenseIsEvaluation", "enterpriseEditionFirstSeenAt",
                      "enterpriseLicenseKey", "enterpriseMarketplaceBilling"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await?;

        let mut inputs = {
            let cfg = self.env_cfg.read();
            LicenseInputs {
                token_file_path: cfg.token_file_path.clone(),
                env_token: cfg.env_token.clone(),
                accept_unverified_legacy: cfg.accept_unverified_legacy,
                is_billing_enabled: cfg.is_billing_enabled,
                ..LicenseInputs::default()
            }
        };

        let mut parsed_marketplace = None;
        if let Some((
            instance_id,
            db_token,
            legacy_exp,
            company_name,
            user_limit,
            is_eval,
            first_seen,
            _license_key,
            marketplace_json,
        )) = row
        {
            let stamped_first_seen = match first_seen {
                Some(ts) => Some(ts),
                None => {
                    sqlx::query(
                        r#"UPDATE "GlobalConfig"
                           SET "enterpriseEditionFirstSeenAt" = $2, "updatedAt" = NOW()
                           WHERE "_id" = $1 AND "enterpriseEditionFirstSeenAt" IS NULL"#,
                    )
                    .bind(Uuid::nil())
                    .bind(now)
                    .execute(&self.pool)
                    .await?;
                    Some(now)
                }
            };
            inputs.instance_id = instance_id.map(|u| u.to_string());
            inputs.db_token = db_token.map(|raw| self.decrypt_column(&raw));
            inputs.db_legacy_expires_at = legacy_exp;
            inputs.db_legacy_company_name = company_name;
            inputs.db_legacy_user_limit = user_limit.and_then(|n| u64::try_from(n).ok());
            inputs.db_legacy_is_evaluation = is_eval.unwrap_or(false);
            inputs.enterprise_edition_first_seen_at = stamped_first_seen;
            parsed_marketplace = marketplace_json
                .as_ref()
                .and_then(EnterpriseMarketplaceBillingState::from_json);
        }
        *self.marketplace_state.write() = parsed_marketplace;
        Ok(inputs)
    }

    /// Reads `(instanceId, enterpriseLicenseKey, enterpriseLicenseToken)` from `"GlobalConfig"`,
    /// decrypting the key and token via `ou-crypto`.
    pub async fn read_client_license(
        &self,
    ) -> Result<(Option<Uuid>, Option<String>, Option<String>), sqlx::Error> {
        let row: Option<(Option<Uuid>, Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "instanceId", "enterpriseLicenseKey", "enterpriseLicenseToken"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await?;
        Ok(match row {
            Some((id, key, tok)) => (
                id,
                key.map(|raw| self.decrypt_column(&raw)),
                tok.map(|raw| self.decrypt_column(&raw)),
            ),
            None => (None, None, None),
        })
    }

    /// Reads all 11 `LICENSE_RESPONSE_CONFIG_SELECT` columns from `"GlobalConfig"`,
    /// decrypting `enterpriseLicenseKey` and `enterpriseLicenseToken`.
    pub async fn read_license_response_config(
        &self,
    ) -> Result<Option<LicenseResponseConfig>, sqlx::Error> {
        let row: Option<LicenseResponseConfigRow> = sqlx::query_as(
            r#"SELECT "enterpriseLicenseKey", "enterpriseLicenseToken",
                      "enterpriseLicenseCurrentUserCount", "enterpriseLicenseUserCountUpdatedAt",
                      "enterpriseLicenseInstances", "enterpriseMarketplaceBilling",
                      "instanceId", "latestReleaseVersion", "latestReleasePublishedAt",
                      "latestReleaseCheckedAt", "latestReleaseChannel"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(
            |(
                key,
                tok,
                user_count,
                user_count_at,
                instances,
                marketplace_billing,
                instance_id,
                rel_ver,
                rel_pub,
                rel_checked,
                rel_channel,
            )| LicenseResponseConfig {
                license_key: key.map(|raw| self.decrypt_column(&raw)),
                license_token: tok.map(|raw| self.decrypt_column(&raw)),
                current_user_count: user_count.map(i64::from),
                user_count_updated_at: user_count_at,
                instances,
                marketplace_billing,
                instance_id: instance_id.map(|u| u.to_string()),
                latest_release_version: rel_ver,
                latest_release_published_at: rel_pub,
                latest_release_checked_at: rel_checked,
                latest_release_channel: rel_channel,
            },
        ))
    }

    /// Reads `(instanceId, aggregatedUserCount, reportedInstances)` from `"GlobalConfig"`.
    pub async fn read_seat_inputs(
        &self,
    ) -> Result<(Option<String>, Option<u64>, Vec<ReportedInstanceUsage>), sqlx::Error> {
        let row: Option<(Option<Uuid>, Option<i32>, Option<serde_json::Value>)> = sqlx::query_as(
            r#"SELECT "instanceId", "enterpriseLicenseCurrentUserCount", "enterpriseLicenseInstances"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await?;
        Ok(match row {
            Some((inst, agg, instances_val)) => {
                let instances = instances_val
                    .and_then(|v| serde_json::from_value::<Vec<ReportedInstanceUsage>>(v).ok())
                    .unwrap_or_default();
                (
                    inst.map(|u| u.to_string()),
                    agg.and_then(|n| u64::try_from(n).ok()),
                    instances,
                )
            }
            None => (None, None, Vec::new()),
        })
    }

    /// Counts live non-deleted users on this installation for seat-limit enforcement.
    pub async fn count_local_users(&self) -> Result<u64, sqlx::Error> {
        let count: i64 =
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "User" WHERE "deletedAt" IS NULL"#)
                .fetch_one(&self.pool)
                .await?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    /// Returns `"GlobalConfig"."instanceId"`, generating and storing one when absent.
    pub async fn ensure_instance_id(&self) -> Result<Uuid, sqlx::Error> {
        let (existing, _, _) = self.read_client_license().await?;
        if let Some(id) = existing {
            return Ok(id);
        }
        let generated = Uuid::new_v4();
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "instanceId" = $2, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(Uuid::nil())
        .bind(generated)
        .execute(&self.pool)
        .await?;
        Ok(generated)
    }

    /// Stores an encrypted self-hosted online license key on `"GlobalConfig"`, clearing any offline token.
    pub async fn set_client_license_key(&self, license_key: &str) -> Result<(), sqlx::Error> {
        let encrypted = self.encrypt_column(license_key.trim());
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "enterpriseLicenseKey" = $2,
                   "enterpriseLicenseToken" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(Uuid::nil())
        .bind(encrypted)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Stores an encrypted self-hosted offline license token on `"GlobalConfig"`, clearing any online key.
    pub async fn set_client_license_token(&self, license_token: &str) -> Result<(), sqlx::Error> {
        let encrypted = self.encrypt_column(license_token.trim());
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "enterpriseLicenseToken" = $2,
                   "enterpriseLicenseKey" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(Uuid::nil())
        .bind(encrypted)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Writes full validated online or offline activation terms onto `"GlobalConfig"`
    /// (encrypting `enterpriseLicenseKey` and `enterpriseLicenseToken`).
    #[allow(clippy::too_many_arguments)]
    pub async fn save_activated_license(
        &self,
        instance_id: Uuid,
        license_key: Option<&str>,
        license_token: Option<&str>,
        company_name: Option<&str>,
        expires_at: Option<DateTime<Utc>>,
        user_limit: Option<i32>,
        is_evaluation: bool,
        current_user_count: Option<i32>,
        user_count_updated_at: Option<DateTime<Utc>>,
        instances: &serde_json::Value,
    ) -> Result<(), sqlx::Error> {
        let enc_key = license_key.map(|k| self.encrypt_column(k));
        let enc_tok = license_token.map(|t| self.encrypt_column(t));
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "instanceId" = COALESCE("instanceId", $2),
                   "enterpriseLicenseKey" = $3,
                   "enterpriseLicenseToken" = $4,
                   "enterpriseCompanyName" = $5,
                   "enterpriseLicenseExpiresAt" = $6,
                   "enterpriseLicenseUserLimit" = $7,
                   "enterpriseLicenseIsEvaluation" = $8,
                   "enterpriseLicenseCurrentUserCount" = $9,
                   "enterpriseLicenseUserCountUpdatedAt" = $10,
                   "enterpriseLicenseInstances" = $11,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(Uuid::nil())
        .bind(instance_id)
        .bind(enc_key)
        .bind(enc_tok)
        .bind(company_name)
        .bind(expires_at)
        .bind(user_limit)
        .bind(is_evaluation)
        .bind(current_user_count)
        .bind(user_count_updated_at)
        .bind(instances)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Applies synced license terms from a report-user-count or refresh response to `"GlobalConfig"`
    /// (encrypting `enterpriseLicenseToken`, clearing `userLimit` when `update_user_limit` is true
    /// and `user_limit` is `None`, and storing `instances` when present).
    pub async fn apply_client_sync(&self, update: &LicenseSyncUpdate) -> Result<(), sqlx::Error> {
        let enc_tok = update
            .license_token
            .as_deref()
            .map(|t| self.encrypt_column(t));
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "enterpriseLicenseToken" = COALESCE($2, "enterpriseLicenseToken"),
                   "enterpriseLicenseExpiresAt" = COALESCE($3, "enterpriseLicenseExpiresAt"),
                   "enterpriseCompanyName" = COALESCE($4, "enterpriseCompanyName"),
                   "enterpriseLicenseUserLimit" = CASE WHEN $9 THEN $5 ELSE COALESCE($5, "enterpriseLicenseUserLimit") END,
                   "enterpriseLicenseIsEvaluation" = COALESCE($6, "enterpriseLicenseIsEvaluation"),
                   "enterpriseLicenseCurrentUserCount" = COALESCE($7, "enterpriseLicenseCurrentUserCount"),
                   "enterpriseLicenseUserCountUpdatedAt" = COALESCE($8, "enterpriseLicenseUserCountUpdatedAt"),
                   "enterpriseLicenseInstances" = COALESCE($10, "enterpriseLicenseInstances"),
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(Uuid::nil())
        .bind(enc_tok)
        .bind(update.expires_at)
        .bind(&update.company_name)
        .bind(update.user_limit)
        .bind(update.is_evaluation)
        .bind(update.current_user_count)
        .bind(update.user_count_updated_at)
        .bind(update.update_user_limit)
        .bind(&update.instances)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Collects distinct SHA-256 hex user email hashes and raw master-admin emails from `"User"`.
    pub async fn collect_user_report_data(
        &self,
    ) -> Result<(Vec<String>, Vec<String>), sqlx::Error> {
        let rows: Vec<(String, bool)> = sqlx::query_as(
            r#"SELECT email, "isMasterAdmin"
               FROM "User"
               WHERE "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .fetch_all(&self.pool)
        .await?;

        let mut email_hashes = BTreeSet::new();
        let mut admin_emails = BTreeSet::new();
        for (raw_email, is_master_admin) in rows {
            let normalized = raw_email.trim().to_ascii_lowercase();
            if normalized.is_empty() {
                continue;
            }
            email_hashes.insert(hex::encode(Sha256::digest(normalized.as_bytes())));
            if is_master_admin {
                admin_emails.insert(normalized);
            }
        }
        Ok((
            email_hashes.into_iter().collect(),
            admin_emails.into_iter().collect(),
        ))
    }

    /// Looks up one `"EnterpriseLicense"` row by `_id`.
    pub async fn find_license_by_id(
        &self,
        id: Uuid,
    ) -> Result<Option<PgEnterpriseLicense>, sqlx::Error> {
        let row: Option<EnterpriseLicenseRow> = sqlx::query_as(
            r#"SELECT _id, "companyName", "licenseKey", "expiresAt", "userLimit",
                      "isEvaluationLicense", "canBeWhiteLabelled", email, "otherContactEmails",
                      "currentUserCount", "userCountUpdatedAt", "userCountSource",
                      "legacyUserCount", "legacyUserCountUpdatedAt", "customerNotifiedExpiresAt"
               FROM "EnterpriseLicense"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(row_to_license))
    }

    /// Looks up one `"EnterpriseLicense"` row by `"licenseKey"`.
    pub async fn find_license_by_key(
        &self,
        license_key: &str,
    ) -> Result<Option<PgEnterpriseLicense>, sqlx::Error> {
        let row: Option<EnterpriseLicenseRow> = sqlx::query_as(
            r#"SELECT _id, "companyName", "licenseKey", "expiresAt", "userLimit",
                      "isEvaluationLicense", "canBeWhiteLabelled", email, "otherContactEmails",
                      "currentUserCount", "userCountUpdatedAt", "userCountSource",
                      "legacyUserCount", "legacyUserCountUpdatedAt", "customerNotifiedExpiresAt"
               FROM "EnterpriseLicense"
               WHERE "licenseKey" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(license_key)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(row_to_license))
    }

    /// Finds all active `"EnterpriseLicense"` rows where `email` is a listed contact.
    pub async fn find_licenses_for_contact_email(
        &self,
        email: &str,
    ) -> Result<Vec<PgEnterpriseLicense>, sqlx::Error> {
        let target = email.trim().to_ascii_lowercase();
        let rows: Vec<EnterpriseLicenseRow> = sqlx::query_as(
            r#"SELECT _id, "companyName", "licenseKey", "expiresAt", "userLimit",
                      "isEvaluationLicense", "canBeWhiteLabelled", email, "otherContactEmails",
                      "currentUserCount", "userCountUpdatedAt", "userCountSource",
                      "legacyUserCount", "legacyUserCountUpdatedAt", "customerNotifiedExpiresAt"
               FROM "EnterpriseLicense"
               WHERE "deletedAt" IS NULL
                 AND (LOWER(email) = $1 OR LOWER(COALESCE("otherContactEmails", '')) LIKE '%' || $1 || '%')
               ORDER BY "createdAt" DESC"#,
        )
        .bind(&target)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(row_to_license)
            .filter(|lic| lic.contacts().iter().any(|c| c == &target))
            .collect())
    }

    /// Lists all active `"EnterpriseLicense"` IDs.
    pub async fn list_license_ids(&self) -> Result<Vec<Uuid>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT _id FROM "EnterpriseLicense"
               WHERE "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, _id ASC"#,
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Lists all `"EnterpriseLicenseInstance"` rows for `license_id`.
    pub async fn list_instances(
        &self,
        license_id: Uuid,
    ) -> Result<Vec<PgLicenseInstance>, sqlx::Error> {
        let rows: Vec<LicenseInstanceRow> = sqlx::query_as(
            r#"SELECT "instanceId", "createdAt", "userCount", "userEmailHashes",
                      "masterAdminEmails", "lastReportedAt", host, "oneuptimeVersion"
               FROM "EnterpriseLicenseInstance"
               WHERE "enterpriseLicenseId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .bind(license_id)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(
                |(
                    instance_id,
                    created_at,
                    user_count,
                    hashes_json,
                    admins_json,
                    last_reported_at,
                    host,
                    version,
                )| {
                    let hashes = hashes_json
                        .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
                        .unwrap_or_default()
                        .into_iter()
                        .collect();
                    let master_admin_emails = admins_json
                        .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
                        .unwrap_or_default();
                    PgLicenseInstance {
                        instance_id,
                        created_at,
                        user_count: user_count.and_then(|n| u64::try_from(n).ok()).unwrap_or(0),
                        user_email_hashes: hashes,
                        master_admin_emails,
                        last_reported_at,
                        host,
                        oneuptime_version: version,
                    }
                },
            )
            .collect())
    }

    /// Upserts an `"EnterpriseLicenseInstance"` row, enforcing `MAX_INSTANCES_PER_LICENSE`.
    pub async fn upsert_instance(
        &self,
        input: &UpsertLicenseInstance<'_>,
    ) -> Result<Result<(), &'static str>, sqlx::Error> {
        let existing_id: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "EnterpriseLicenseInstance"
               WHERE "enterpriseLicenseId" = $1 AND "instanceId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(input.license_id)
        .bind(input.instance_id)
        .fetch_optional(&self.pool)
        .await?;

        let user_count_i32 = input
            .user_count
            .map(|c| i32::try_from(c).unwrap_or(i32::MAX));
        let hashes_json = input
            .user_email_hashes
            .map(|v| serde_json::json!(sanitize_user_email_hashes(v)));
        let admins_json = input
            .master_admin_emails
            .map(|v| serde_json::json!(sanitize_master_admin_emails(v)));

        if let Some(row_id) = existing_id {
            sqlx::query(
                r#"UPDATE "EnterpriseLicenseInstance"
                   SET host = COALESCE($2, host),
                       "oneuptimeVersion" = COALESCE($3, "oneuptimeVersion"),
                       "userCount" = COALESCE($4, "userCount"),
                       "userEmailHashes" = COALESCE($5, "userEmailHashes"),
                       "masterAdminEmails" = COALESCE($6, "masterAdminEmails"),
                       "lastReportedAt" = $7,
                       "updatedAt" = NOW()
                   WHERE _id = $1"#,
            )
            .bind(row_id)
            .bind(input.host)
            .bind(input.version)
            .bind(user_count_i32)
            .bind(hashes_json)
            .bind(admins_json)
            .bind(input.now)
            .execute(&self.pool)
            .await?;
            return Ok(Ok(()));
        }

        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "EnterpriseLicenseInstance"
               WHERE "enterpriseLicenseId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(input.license_id)
        .fetch_one(&self.pool)
        .await?;

        if usize::try_from(count).unwrap_or(usize::MAX) >= MAX_INSTANCES_PER_LICENSE {
            return Ok(Err(TOO_MANY_INSTANCES));
        }

        sqlx::query(
            r#"INSERT INTO "EnterpriseLicenseInstance"
               (_id, version, "enterpriseLicenseId", "instanceId", host,
                "userCount", "userEmailHashes", "lastReportedAt",
                "masterAdminEmails", "oneuptimeVersion")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9)"#,
        )
        .bind(Uuid::new_v4())
        .bind(input.license_id)
        .bind(input.instance_id)
        .bind(input.host)
        .bind(user_count_i32)
        .bind(hashes_json)
        .bind(input.now)
        .bind(admins_json)
        .bind(input.version)
        .execute(&self.pool)
        .await?;
        Ok(Ok(()))
    }

    /// Records a legacy (no `instanceId`) user count heartbeat on `"EnterpriseLicense"`.
    pub async fn record_legacy_user_count(
        &self,
        license_id: Uuid,
        user_count: u64,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "EnterpriseLicense"
               SET "legacyUserCount" = $2,
                   "legacyUserCountUpdatedAt" = $3,
                   "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(license_id)
        .bind(i32::try_from(user_count).unwrap_or(i32::MAX))
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Recomputes and updates `"EnterpriseLicense"."currentUserCount"` using Node's
    /// `EnterpriseLicenseUsageUtil` (7-day freshness cutoff, hash dedup + overflow + unhashed
    /// instances, legacy count preservation). Does NOT move `"userCountUpdatedAt"` on hourly
    /// reconciliation (`stamp_updated_at = false`).
    pub async fn reconcile_license_usage(
        &self,
        license_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        self.reconcile_license_usage_with_mode(license_id, now, false)
            .await
    }

    /// Recomputes and updates `"EnterpriseLicense"."currentUserCount"`; when
    /// `stamp_updated_at` is `true` (an incoming report), also updates `"userCountUpdatedAt"`.
    pub async fn reconcile_license_usage_with_mode(
        &self,
        license_id: Uuid,
        now: DateTime<Utc>,
        stamp_updated_at: bool,
    ) -> Result<u64, sqlx::Error> {
        let Some(rec) = self.find_license_by_id(license_id).await? else {
            return Ok(0);
        };
        let instances = self.list_instances(license_id).await?;
        let usage_records = instances_to_usage_records(&instances);
        let (effective_count, source) = compute_effective_user_count(&EffectiveLicenseUsageInput {
            instances: &usage_records,
            stored_user_count: rec.current_user_count,
            stored_user_count_updated_at: rec.user_count_updated_at,
            stored_user_count_source: LicenseUserCountSource::parse(
                rec.user_count_source.as_deref(),
            ),
            legacy_user_count: rec.legacy_user_count,
            legacy_user_count_updated_at: rec.legacy_user_count_updated_at,
            now,
        });
        let count_i32 = effective_count.map(|c| i32::try_from(c).unwrap_or(i32::MAX));
        let source_str = source.map(LicenseUserCountSource::as_str);
        if stamp_updated_at {
            sqlx::query(
                r#"UPDATE "EnterpriseLicense"
                   SET "currentUserCount" = $2,
                       "userCountUpdatedAt" = $3,
                       "userCountSource" = $4,
                       "updatedAt" = NOW()
                   WHERE _id = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(license_id)
            .bind(count_i32)
            .bind(now)
            .bind(source_str)
            .execute(&self.pool)
            .await?;
        } else {
            sqlx::query(
                r#"UPDATE "EnterpriseLicense"
                   SET "currentUserCount" = $2,
                       "userCountSource" = $3,
                       "updatedAt" = NOW()
                   WHERE _id = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(license_id)
            .bind(count_i32)
            .bind(source_str)
            .execute(&self.pool)
            .await?;
        }
        Ok(effective_count.unwrap_or(0))
    }

    /// Inserts an `"EnterpriseLicenseActivity"` audit row.
    pub async fn record_activity(
        &self,
        license_id: Uuid,
        activity_type: &str,
        instance_id: Option<&str>,
        delivery_status: Option<&str>,
        license_expires_at: Option<DateTime<Utc>>,
    ) -> Result<Uuid, sqlx::Error> {
        self.record_activity_detailed(
            license_id,
            activity_type,
            instance_id,
            delivery_status,
            license_expires_at,
            None,
            None,
            None,
            None,
        )
        .await
    }

    /// Inserts an `"EnterpriseLicenseActivity"` audit row with optional reminder stage,
    /// dedup key, recipient list, and actor email.
    #[allow(clippy::too_many_arguments)]
    pub async fn record_activity_detailed(
        &self,
        license_id: Uuid,
        activity_type: &str,
        instance_id: Option<&str>,
        delivery_status: Option<&str>,
        license_expires_at: Option<DateTime<Utc>>,
        reminder_stage: Option<&str>,
        dedup_key: Option<&str>,
        recipients: Option<&[String]>,
        actor_email: Option<&str>,
    ) -> Result<Uuid, sqlx::Error> {
        let id = Uuid::new_v4();
        let recipients_json = recipients.map(|r| serde_json::json!(r));
        sqlx::query(
            r#"INSERT INTO "EnterpriseLicenseActivity"
               (_id, version, "enterpriseLicenseId", "activityType",
                "instanceId", "deliveryStatus", "licenseExpiresAt",
                "reminderStage", "dedupKey", recipients, "actorEmail")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10)"#,
        )
        .bind(id)
        .bind(license_id)
        .bind(activity_type)
        .bind(instance_id)
        .bind(delivery_status)
        .bind(license_expires_at)
        .bind(reminder_stage)
        .bind(dedup_key)
        .bind(recipients_json)
        .bind(actor_email)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Lists distinct installation IDs that already received an offline token for `license_id`,
    /// along with the latest issuance timestamp for each.
    pub async fn list_offline_token_installation_history(
        &self,
        license_id: Uuid,
    ) -> Result<Vec<(String, DateTime<Utc>)>, sqlx::Error> {
        let rows: Vec<(String, DateTime<Utc>)> = sqlx::query_as(
            r#"SELECT "instanceId", MAX("createdAt") AS "lastIssuedAt"
               FROM "EnterpriseLicenseActivity"
               WHERE "enterpriseLicenseId" = $1
                 AND "activityType" = $2
                 AND "instanceId" IS NOT NULL
                 AND "deletedAt" IS NULL
               GROUP BY "instanceId"
               ORDER BY "lastIssuedAt" DESC"#,
        )
        .bind(license_id)
        .bind(ACTIVITY_OFFLINE_TOKEN_ISSUED)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Lists distinct installation IDs that already received an offline token for `license_id`.
    pub async fn list_offline_token_installations(
        &self,
        license_id: Uuid,
    ) -> Result<BTreeSet<String>, sqlx::Error> {
        let history = self
            .list_offline_token_installation_history(license_id)
            .await?;
        Ok(history.into_iter().map(|(id, _)| id).collect())
    }

    /// Creates a new `"EnterpriseLicenseAccessLink"` row storing full 64-hex-char SHA-256 of
    /// the generated 32-byte random token, returning `(raw_token, expires_at)`.
    pub async fn create_access_link(
        &self,
        license_id: Uuid,
        email: &str,
        now: DateTime<Utc>,
    ) -> Result<(String, DateTime<Utc>), sqlx::Error> {
        let token = generate_opaque_token();
        let token_hash = sha256_hex(&token);
        let expires_at = now + ChronoDuration::days(LICENSE_PAGE_LINK_VALID_FOR_DAYS);
        let normalized_email = email.trim().to_ascii_lowercase();
        sqlx::query(
            r#"INSERT INTO "EnterpriseLicenseAccessLink"
               (_id, version, "enterpriseLicenseId", email, "tokenHash", "expiresAt")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(license_id)
        .bind(&normalized_email)
        .bind(&token_hash)
        .bind(expires_at)
        .execute(&self.pool)
        .await?;
        Ok((token, expires_at))
    }

    /// Opens an active `"EnterpriseLicenseAccessLink"` by its full 64-hex-char SHA-256 hash,
    /// verifying it is not revoked, not expired, and its viewer is still a contact on the license.
    pub async fn open_access_link_by_hash(
        &self,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<PgOpenedLicensePage>, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT a._id AS link_id, a.email AS viewer_email, a."expiresAt" AS link_expires_at,
                      l._id AS id, l."companyName" AS company_name, l."licenseKey" AS license_key,
                      l."expiresAt" AS expires_at, l."userLimit" AS user_limit,
                      l."isEvaluationLicense" AS is_eval, l."canBeWhiteLabelled" AS white_label,
                      l.email AS email, l."otherContactEmails" AS other_contacts,
                      l."currentUserCount" AS current_user_count,
                      l."userCountUpdatedAt" AS user_count_updated_at,
                      l."userCountSource" AS user_count_source,
                      l."legacyUserCount" AS legacy_user_count,
                      l."legacyUserCountUpdatedAt" AS legacy_user_count_updated_at,
                      l."customerNotifiedExpiresAt" AS customer_notified_expires_at
               FROM "EnterpriseLicenseAccessLink" a
               JOIN "EnterpriseLicense" l ON l._id = a."enterpriseLicenseId"
               WHERE a."tokenHash" = $1
                 AND a."revokedAt" IS NULL
                 AND a."expiresAt" > $2
                 AND a."deletedAt" IS NULL
                 AND l."deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(token_hash)
        .bind(now)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let link_id: Uuid = row.try_get("link_id")?;
        let viewer_email: String = row.try_get("viewer_email")?;
        let link_expires_at: DateTime<Utc> = row.try_get("link_expires_at")?;
        let id: Uuid = row.try_get("id")?;
        let company_name: String = row.try_get("company_name")?;
        let license_key: String = row.try_get("license_key")?;
        let expires_at: DateTime<Utc> = row.try_get("expires_at")?;
        let user_limit: Option<i32> = row.try_get("user_limit")?;
        let is_eval: bool = row.try_get("is_eval")?;
        let white_label: bool = row.try_get("white_label")?;
        let email: Option<String> = row.try_get("email")?;
        let other_contacts: Option<String> = row.try_get("other_contacts")?;
        let current_user_count: Option<i32> = row.try_get("current_user_count")?;
        let user_count_updated_at: Option<DateTime<Utc>> = row.try_get("user_count_updated_at")?;
        let user_count_source: Option<String> = row.try_get("user_count_source")?;
        let legacy_user_count: Option<i32> = row.try_get("legacy_user_count")?;
        let legacy_user_count_updated_at: Option<DateTime<Utc>> =
            row.try_get("legacy_user_count_updated_at")?;
        let customer_notified_expires_at: Option<DateTime<Utc>> =
            row.try_get("customer_notified_expires_at")?;
        let license = row_to_license((
            id,
            company_name,
            license_key,
            expires_at,
            user_limit,
            is_eval,
            white_label,
            email,
            other_contacts,
            current_user_count,
            user_count_updated_at,
            user_count_source,
            legacy_user_count,
            legacy_user_count_updated_at,
            customer_notified_expires_at,
        ));
        let normalized_viewer = viewer_email.trim().to_ascii_lowercase();
        let contacts = license.contacts();
        if !contacts.is_empty() && !contacts.iter().any(|c| c == &normalized_viewer) {
            return Ok(None);
        }
        sqlx::query(
            r#"UPDATE "EnterpriseLicenseAccessLink"
               SET "lastUsedAt" = $2, "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(link_id)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(Some(PgOpenedLicensePage {
            link_id,
            viewer_email: normalized_viewer,
            link_expires_at,
            license,
        }))
    }

    /// Finds the active `"EnterpriseLicense"` matching an unrevoked, unexpired portal access link hash.
    pub async fn find_license_by_access_link_hash(
        &self,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<PgEnterpriseLicense>, sqlx::Error> {
        Ok(self
            .open_access_link_by_hash(token_hash, now)
            .await?
            .map(|opened| opened.license))
    }

    /// Revokes all active `"EnterpriseLicenseAccessLink"` rows for `license_id`.
    pub async fn revoke_access_links(
        &self,
        license_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "EnterpriseLicenseAccessLink"
               SET "revokedAt" = $2, "updatedAt" = NOW()
               WHERE "enterpriseLicenseId" = $1
                 AND "revokedAt" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(license_id)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Marks `"isLicenseEmailPending" = true` for `license_id`, returning `true` if found.
    pub async fn mark_email_pending(&self, license_id: Uuid) -> Result<bool, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "EnterpriseLicense"
               SET "isLicenseEmailPending" = true, "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(license_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// The license email (a new license, or one a master admin sends again from the Admin
    /// Dashboard) or its renewal (Node's `LicenseCustomerEmails.sendLicenseEmail`): to the
    /// license's contacts, each with a link of their own to the license page, and for a renewal
    /// to the master admins of its installations too. A `dedup_key` makes it an automatic email,
    /// claimed once; whoever claimed it first sends it.
    pub async fn send_license_email_now(
        &self,
        license: &PgEnterpriseLicense,
        is_renewal: bool,
        dedup_key: Option<&str>,
        mailer: Option<&dyn BillingMailer>,
        public_url: &str,
        now: DateTime<Utc>,
    ) -> Result<LicenseEmailOutcome, sqlx::Error> {
        let master_admins = if is_renewal {
            master_admin_emails_of(&self.list_instances(license.id).await?)
        } else {
            Vec::new()
        };
        let recipients = license_email_recipients(&license.contacts(), &master_admins, None);
        let vars = license_email_vars(license);
        let (activity_type, subject, template) = if is_renewal {
            (
                ACTIVITY_RENEWAL_EMAIL,
                format!(
                    "Your OneUptime Enterprise license for {} is renewed until {}",
                    license_company_name(license),
                    format_license_email_date(license.expires_at)
                ),
                "EnterpriseLicenseRenewed.hbs",
            )
        } else {
            (
                ACTIVITY_LICENSE_EMAIL,
                format!(
                    "Your OneUptime Enterprise license for {} is ready",
                    license_company_name(license)
                ),
                "EnterpriseLicenseReady.hbs",
            )
        };
        Box::pin(self.send_claimed_license_email(
            license,
            &PreparedLicenseEmail {
                activity_type,
                reminder_stage: None,
                dedup_key: dedup_key.map(str::to_string),
                subject,
                template,
                vars,
            },
            &recipients,
            mailer,
            public_url,
            now,
        ))
        .await
    }

    /// Claims an email (an `"EnterpriseLicenseActivity"` row; with a dedup key, once), sends each
    /// recipient theirs - a contact with a fresh link to the license page - and records how
    /// many the mail service took (Node's `LicenseCustomerEmails.sendClaimed`).
    async fn send_claimed_license_email(
        &self,
        license: &PgEnterpriseLicense,
        email: &PreparedLicenseEmail,
        recipients: &[LicenseRecipient],
        mailer: Option<&dyn BillingMailer>,
        public_url: &str,
        now: DateTime<Utc>,
    ) -> Result<LicenseEmailOutcome, sqlx::Error> {
        let addresses: Vec<String> = recipients.iter().map(|r| r.email.clone()).collect();
        let claimed: Option<Uuid> = sqlx::query_scalar(
            r#"INSERT INTO "EnterpriseLicenseActivity"
               (_id, version, "enterpriseLicenseId", "activityType", "reminderStage",
                "dedupKey", recipients, "licenseExpiresAt", "deliveryStatus")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8)
               ON CONFLICT ("enterpriseLicenseId", "dedupKey") DO NOTHING
               RETURNING _id"#,
        )
        .bind(Uuid::new_v4())
        .bind(license.id)
        .bind(email.activity_type)
        .bind(email.reminder_stage.as_deref())
        .bind(email.dedup_key.as_deref())
        .bind(serde_json::json!(addresses))
        .bind(license.expires_at)
        .bind(if addresses.is_empty() {
            DELIVERY_NO_RECIPIENTS
        } else {
            DELIVERY_SENDING
        })
        .fetch_optional(&self.pool)
        .await?;
        let Some(activity_id) = claimed else {
            return Ok(LicenseEmailOutcome {
                claimed: false,
                delivery: DELIVERY_SENT,
                recipients: addresses,
            });
        };

        let base = public_url.trim_end_matches('/');
        let request_link_url = format!("{base}/accounts/enterprise-license");
        let mut sent = 0usize;
        for recipient in recipients {
            let mut vars = email.vars.clone();
            vars.insert(
                "requestLinkUrl".to_string(),
                serde_json::json!(request_link_url),
            );
            if recipient.role == LicenseRecipientRole::Contact {
                let (token, _) = self
                    .create_access_link(license.id, &recipient.email, now)
                    .await?;
                vars.insert(
                    "licensePageUrl".to_string(),
                    serde_json::json!(format!("{request_link_url}/{token}")),
                );
            }
            vars.insert(
                "recipientReason".to_string(),
                serde_json::json!(recipient.role.reason()),
            );
            let Some(mailer) = mailer else {
                continue;
            };
            match mailer
                .send_template(&recipient.email, &email.subject, email.template, vars, None)
                .await
            {
                Ok(()) => sent += 1,
                Err(err) => {
                    let message = format!("Enterprise license server: the mail service did not take the {} email for license {}: {err}", email.activity_type, license.id);
                    tracing::error!("{message}");
                }
            }
        }
        let delivery = classify_delivery_status(sent, recipients.len());
        // How it went; a status that cannot be written stays Sending, and what was sent was sent.
        let _ = sqlx::query(
            r#"UPDATE "EnterpriseLicenseActivity" SET "deliveryStatus" = $2, "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(activity_id)
        .bind(delivery)
        .execute(&self.pool)
        .await;
        Ok(LicenseEmailOutcome {
            claimed: true,
            delivery,
            recipients: addresses,
        })
    }

    /// `EnterpriseLicense:SendCustomerLicenseEmails` with the configured mailer (Node's
    /// `CustomerLicenseEmailRun.run`): only on OneUptime Cloud, where licenses are issued.
    pub async fn process_pending_customer_emails(
        &self,
        now: DateTime<Utc>,
    ) -> Result<CustomerLicenseEmailRun, sqlx::Error> {
        if !self.is_billing_enabled() {
            return Ok(CustomerLicenseEmailRun::default());
        }
        let (mailer, public_url) = self.configured_mailer_and_url();
        self.process_pending_customer_emails_with_mailer(mailer.as_deref(), &public_url, now)
            .await
    }

    /// Tells each license's customer about it as soon as there is news (Node's
    /// `CustomerLicenseEmailRun`): a license waiting for its license email is sent it once it
    /// has a contact; a license whose expiry moved on by more than a day is a renewal, and its
    /// contacts and its installations' master admins are told; a license the job has not seen
    /// starts from the expiry it has. An email the mail service took for nobody is tried again
    /// a quarter of an hour later, up to four times, then the job stops waiting for it.
    pub async fn process_pending_customer_emails_with_mailer(
        &self,
        mailer: Option<&dyn BillingMailer>,
        public_url: &str,
        now: DateTime<Utc>,
    ) -> Result<CustomerLicenseEmailRun, sqlx::Error> {
        let rows: Vec<EnterpriseLicenseRow> = sqlx::query_as(
            r#"SELECT _id, "companyName", "licenseKey", "expiresAt", "userLimit",
                      "isEvaluationLicense", "canBeWhiteLabelled", email, "otherContactEmails",
                      "currentUserCount", "userCountUpdatedAt", "userCountSource",
                      "legacyUserCount", "legacyUserCountUpdatedAt", "customerNotifiedExpiresAt"
               FROM "EnterpriseLicense"
               WHERE "deletedAt" IS NULL
                 AND ("isLicenseEmailPending" = true
                      OR "customerNotifiedExpiresAt" IS NULL
                      OR "expiresAt" > $1)
               ORDER BY "createdAt" ASC, _id ASC"#,
        )
        .bind(now - ChronoDuration::days(2))
        .fetch_all(&self.pool)
        .await?;
        let pending: HashSet<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "EnterpriseLicense"
               WHERE "deletedAt" IS NULL AND "isLicenseEmailPending" = true"#,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .collect();

        let mut run = CustomerLicenseEmailRun::default();
        for row in rows {
            let license = row_to_license(row);
            match Box::pin(self.customer_license_email_for(
                &license,
                pending.contains(&license.id),
                mailer,
                public_url,
                now,
            ))
            .await
            {
                Ok((_, Some(delivery))) if is_delivered(delivery) => run.sent += 1,
                Ok((_, Some(_))) => run.undelivered += 1,
                Ok((CustomerLicenseEmailAction::WaitForContacts, None)) => run.waiting += 1,
                Ok((CustomerLicenseEmailAction::StartFromExpiry, None))
                | Ok((CustomerLicenseEmailAction::MoveToExpiry, None)) => run.started += 1,
                Ok(_) => {}
                Err(err) => {
                    let message = format!("Enterprise license server: could not email the customer of license {}: {err}", license.id);
                    tracing::error!("{message}");
                    run.failed += 1;
                }
            }
        }
        Ok(run)
    }

    async fn customer_license_email_for(
        &self,
        license: &PgEnterpriseLicense,
        is_pending: bool,
        mailer: Option<&dyn BillingMailer>,
        public_url: &str,
        now: DateTime<Utc>,
    ) -> Result<(CustomerLicenseEmailAction, Option<&'static str>), sqlx::Error> {
        let action = decide_customer_license_email(
            is_pending,
            license.customer_notified_expires_at,
            license.expires_at,
            license.contacts().len(),
        );
        match action {
            CustomerLicenseEmailAction::SendLicenseEmail
            | CustomerLicenseEmailAction::SendRenewalEmail => {
                let is_renewal = action == CustomerLicenseEmailAction::SendRenewalEmail;
                let dedup_key =
                    customer_license_email_dedup_key(is_renewal, license.expires_at, now);
                let outcome = Box::pin(self.send_license_email_now(
                    license,
                    is_renewal,
                    Some(&dedup_key),
                    mailer,
                    public_url,
                    now,
                ))
                .await?;
                // Another worker has it this quarter hour.
                if !outcome.claimed {
                    return Ok((action, None));
                }
                if outcome.delivery == DELIVERY_FAILED {
                    let activity_type = if is_renewal {
                        ACTIVITY_RENEWAL_EMAIL
                    } else {
                        ACTIVITY_LICENSE_EMAIL
                    };
                    let failed: i64 = sqlx::query_scalar(
                        r#"SELECT COUNT(*) FROM "EnterpriseLicenseActivity"
                           WHERE "enterpriseLicenseId" = $1 AND "activityType" = $2
                             AND "licenseExpiresAt" = $3 AND "deliveryStatus" = $4
                             AND "deletedAt" IS NULL"#,
                    )
                    .bind(license.id)
                    .bind(activity_type)
                    .bind(license.expires_at)
                    .bind(DELIVERY_FAILED)
                    .fetch_one(&self.pool)
                    .await?;
                    // Tried again next quarter hour, a few times.
                    if failed < MAX_LICENSE_EMAIL_ATTEMPTS {
                        return Ok((action, Some(outcome.delivery)));
                    }
                    let message = format!("Enterprise license server: the {activity_type} email of license {} failed {failed} times; it is not tried again until a master admin sends it.", license.id);
                    tracing::warn!("{message}");
                }
                self.mark_customer_told(license).await?;
                Ok((action, Some(outcome.delivery)))
            }
            CustomerLicenseEmailAction::StartFromExpiry
            | CustomerLicenseEmailAction::MoveToExpiry => {
                self.mark_customer_told(license).await?;
                Ok((action, None))
            }
            CustomerLicenseEmailAction::WaitForContacts | CustomerLicenseEmailAction::Nothing => {
                Ok((action, None))
            }
        }
    }

    /// The customer knows the license's expiry, and its email is not waited for.
    async fn mark_customer_told(&self, license: &PgEnterpriseLicense) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "EnterpriseLicense"
               SET "isLicenseEmailPending" = false, "customerNotifiedExpiresAt" = $2
               WHERE _id = $1"#,
        )
        .bind(license.id)
        .bind(license.expires_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// `EnterpriseLicense:SendLicenseNotificationEmails` with the configured mailer: only on
    /// OneUptime Cloud, where licenses are issued.
    pub async fn process_expiry_reminders(
        &self,
        now: DateTime<Utc>,
    ) -> Result<LicenseNotificationRun, sqlx::Error> {
        if !self.is_billing_enabled() {
            return Ok(LicenseNotificationRun::default());
        }
        let (mailer, public_url) = self.configured_mailer_and_url();
        self.process_expiry_reminders_with_mailer(mailer.as_deref(), &public_url, now)
            .await
    }

    /// The reminders each license's customer gets, once a day (Node's
    /// `SendLicenseNotificationEmails`): while its installations together have more users than
    /// it allows, at most once a week; and its expiry reminders, each once for each expiry date.
    /// To its contacts, the master admins its installations report, and OneUptime's own copy.
    pub async fn process_expiry_reminders_with_mailer(
        &self,
        mailer: Option<&dyn BillingMailer>,
        public_url: &str,
        now: DateTime<Utc>,
    ) -> Result<LicenseNotificationRun, sqlx::Error> {
        let cfg_row: Option<(Option<i32>, Option<String>)> = sqlx::query_as(
            r#"SELECT "enterpriseLicenseExpiryReminderDays", "enterpriseLicenseNotificationEmail"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await?;
        let reminder_days = cfg_row
            .as_ref()
            .and_then(|(days, _)| *days)
            .filter(|days| *days > 0)
            .map(i64::from)
            .unwrap_or(DEFAULT_EXPIRY_REMINDER_DAYS);
        let one_uptime_copy = cfg_row.and_then(|(_, copy)| copy);

        let rows: Vec<EnterpriseLicenseRow> = sqlx::query_as(
            r#"SELECT _id, "companyName", "licenseKey", "expiresAt", "userLimit",
                      "isEvaluationLicense", "canBeWhiteLabelled", email, "otherContactEmails",
                      "currentUserCount", "userCountUpdatedAt", "userCountSource",
                      "legacyUserCount", "legacyUserCountUpdatedAt", "customerNotifiedExpiresAt"
               FROM "EnterpriseLicense"
               WHERE "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, _id ASC"#,
        )
        .fetch_all(&self.pool)
        .await?;

        let mut run = LicenseNotificationRun::default();
        for row in rows {
            let license = row_to_license(row);
            if let Err(err) = Box::pin(self.license_notifications_for(
                &license,
                reminder_days,
                one_uptime_copy.as_deref(),
                mailer,
                public_url,
                now,
                &mut run,
            ))
            .await
            {
                let message = format!("EnterpriseLicense:SendLicenseNotificationEmails: Error while processing license of {}: {err}", license.company_name);
                tracing::error!("{message}");
                run.failed += 1;
            }
        }
        Ok(run)
    }

    #[allow(clippy::too_many_arguments)]
    async fn license_notifications_for(
        &self,
        license: &PgEnterpriseLicense,
        reminder_days: i64,
        one_uptime_copy: Option<&str>,
        mailer: Option<&dyn BillingMailer>,
        public_url: &str,
        now: DateTime<Utc>,
        run: &mut LicenseNotificationRun,
    ) -> Result<(), sqlx::Error> {
        let instances = self.list_instances(license.id).await?;
        let master_admins = master_admin_emails_of(&instances);
        let recipients =
            license_email_recipients(&license.contacts(), &master_admins, one_uptime_copy);

        // The user limit, at most once a week while the license is over it.
        let usage_records = instances_to_usage_records(&instances);
        let (effective, _) = compute_effective_user_count(&EffectiveLicenseUsageInput {
            instances: &usage_records,
            stored_user_count: license.current_user_count,
            stored_user_count_updated_at: license.user_count_updated_at,
            stored_user_count_source: LicenseUserCountSource::parse(
                license.user_count_source.as_deref(),
            ),
            legacy_user_count: license.legacy_user_count,
            legacy_user_count_updated_at: license.legacy_user_count_updated_at,
            now,
        });
        let user_count = effective.unwrap_or(0);
        if let Some(limit) = license.user_limit.filter(|limit| *limit > 0) {
            if user_count > limit {
                let last_sent: Option<DateTime<Utc>> = sqlx::query_scalar(
                    r#"SELECT MAX("createdAt") FROM "EnterpriseLicenseActivity"
                       WHERE "enterpriseLicenseId" = $1 AND "activityType" = $2
                         AND "deletedAt" IS NULL"#,
                )
                .bind(license.id)
                .bind(ACTIVITY_USER_LIMIT_EMAIL)
                .fetch_one(&self.pool)
                .await?;
                let is_due = last_sent.is_none_or(|at| {
                    now.signed_duration_since(at).num_milliseconds() >= USER_LIMIT_EMAIL_INTERVAL_MS
                });
                if is_due {
                    let mut vars = license_email_vars(license);
                    vars.insert(
                        "userLimit".to_string(),
                        serde_json::json!(limit.to_string()),
                    );
                    vars.insert(
                        "currentUserCount".to_string(),
                        serde_json::json!(user_count.to_string()),
                    );
                    vars.insert(
                        "usersOverLimit".to_string(),
                        serde_json::json!(user_count.saturating_sub(limit).to_string()),
                    );
                    vars.insert(
                        "instanceCount".to_string(),
                        serde_json::json!(instances.len().to_string()),
                    );
                    let outcome = Box::pin(self.send_claimed_license_email(
                            license,
                            &PreparedLicenseEmail {
                                activity_type: ACTIVITY_USER_LIMIT_EMAIL,
                                reminder_stage: None,
                                dedup_key: Some(user_limit_dedup_key(now)),
                                subject: format!(
                                    "[Action Required] OneUptime Enterprise license for {} is over its user limit",
                                    license_company_name(license)
                                ),
                                template: "EnterpriseLicenseUserLimitBreach.hbs",
                                vars,
                            },
                            &recipients,
                            mailer,
                            public_url,
                            now,
                        ))
                        .await?;
                    if outcome.claimed && is_delivered(outcome.delivery) {
                        run.user_limit_emails += 1;
                    }
                }
            }
        }

        // The expiry: each reminder once for its stage and the license's expiry.
        let Some((stage, _)) = get_due_reminder(license.expires_at, reminder_days, now) else {
            return Ok(());
        };
        let copy = license_expiry_reminder_copy(
            &license_company_name(license),
            license.expires_at,
            now,
            license.is_evaluation,
        );
        let mut vars = license_email_vars(license);
        vars.insert(
            "emailTitle".to_string(),
            serde_json::json!(copy.email_title),
        );
        vars.insert(
            "expiryStatus".to_string(),
            serde_json::json!(copy.expiry_status),
        );
        vars.insert(
            "expiryStatusMessage".to_string(),
            serde_json::json!(copy.expiry_status_message),
        );
        let outcome = Box::pin(self.send_claimed_license_email(
            license,
            &PreparedLicenseEmail {
                activity_type: ACTIVITY_EXPIRY_REMINDER,
                reminder_stage: Some(stage.as_str().to_string()),
                dedup_key: Some(reminder_dedup_key(stage, license.expires_at)),
                subject: copy.subject,
                template: "EnterpriseLicenseExpiryReminder.hbs",
                vars,
            },
            &recipients,
            mailer,
            public_url,
            now,
        ))
        .await?;
        if outcome.claimed && is_delivered(outcome.delivery) {
            run.expiry_reminders += 1;
        }
        Ok(())
    }
}

// ============================================================================
// The emails a license's customer gets (Node's `LicenseServer/CustomerAccess/
// LicenseCustomerEmails.ts`, `CustomerLicenseEmailRun.ts` and
// `LicenseExpiryReminderCopy.ts`, #14512)
// ============================================================================

/// An email claimed whose recipients are being sent it.
pub const DELIVERY_SENDING: &str = "Sending";

/// Whether the mail service took an email for at least one of its recipients.
fn is_delivered(delivery: &str) -> bool {
    matches!(delivery, DELIVERY_SENT | DELIVERY_PARTLY_SENT)
}

/// `"EnterpriseLicenseActivity"."activityType"` of the email sent while a license is over its
/// user limit.
pub const ACTIVITY_USER_LIMIT_EMAIL: &str = "UserLimitEmail";

/// How many times an email nobody got is tried, a quarter hour apart, before the job stops
/// waiting for it (Node's `MAX_LICENSE_EMAIL_ATTEMPTS`).
pub const MAX_LICENSE_EMAIL_ATTEMPTS: i64 = 4;

/// How long before an email nobody got is tried again: the claim's bucket (Node's
/// `RETRY_BUCKET_IN_MS`).
pub const LICENSE_EMAIL_RETRY_BUCKET_MS: i64 = 15 * 60 * 1000;

/// A renewal moves the expiry by more than this; less is a correction (Node's
/// `RENEWAL_THRESHOLD_IN_MS`).
pub const LICENSE_RENEWAL_THRESHOLD_MS: i64 = 24 * 60 * 60 * 1000;

/// How long after a user limit email the next one may go: a week, less half a day, so the
/// daily job's next email falls on the same weekday (Node's `USER_LIMIT_EMAIL_INTERVAL_IN_MS`).
pub const USER_LIMIT_EMAIL_INTERVAL_MS: i64 = 6 * 24 * 60 * 60 * 1000 + 12 * 60 * 60 * 1000;

/// How a claimed license email went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenseEmailOutcome {
    /// False when the email had been claimed before, and nothing was sent.
    pub claimed: bool,
    /// `Sent`, `PartlySent`, `Failed` or `NoRecipients`.
    pub delivery: &'static str,
    /// Who it is for.
    pub recipients: Vec<String>,
}

/// What a run of `EnterpriseLicense:SendCustomerLicenseEmails` did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CustomerLicenseEmailRun {
    /// License and renewal emails the mail service took for at least one recipient.
    pub sent: u64,
    /// License and renewal emails the mail service took for nobody: tried again a quarter hour
    /// later, up to four times.
    pub undelivered: u64,
    /// New licenses waiting for a contact to send their email to.
    pub waiting: u64,
    /// Licenses whose expiry the job took as their customer's, with no email.
    pub started: u64,
    /// Licenses an error stopped: logged, and tried again by the next run.
    pub failed: u64,
}

/// What a run of `EnterpriseLicense:SendLicenseNotificationEmails` did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LicenseNotificationRun {
    /// User limit emails the mail service took for at least one recipient.
    pub user_limit_emails: u64,
    /// Expiry reminders the mail service took for at least one recipient.
    pub expiry_reminders: u64,
    /// Licenses an error stopped: logged, and tried again by the next run.
    pub failed: u64,
}

struct PreparedLicenseEmail {
    activity_type: &'static str,
    reminder_stage: Option<String>,
    dedup_key: Option<String>,
    subject: String,
    template: &'static str,
    vars: serde_json::Map<String, serde_json::Value>,
}

/// Why a person is sent a license's email: the last line of each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LicenseRecipientRole {
    /// One of the license's contacts: they get the license page.
    Contact,
    /// A master admin of an installation that uses the license.
    MasterAdmin,
    /// The address OneUptime keeps its own copy at.
    OneUptimeCopy,
}

impl LicenseRecipientRole {
    /// The email's last line for this recipient (Node's `RECIPIENT_REASONS`).
    pub fn reason(self) -> &'static str {
        match self {
            Self::Contact => "You are receiving this email because you are a contact for this OneUptime Enterprise license.",
            Self::MasterAdmin => "You are receiving this email because you are a master admin of a OneUptime installation that uses this license.",
            Self::OneUptimeCopy => "You are receiving a copy of this email because this address gets OneUptime's Enterprise license notifications.",
        }
    }
}

/// One person a license's email goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenseRecipient {
    /// Their address, lowercase.
    pub email: String,
    /// Why they get it.
    pub role: LicenseRecipientRole,
}

/// Everyone an email goes to, each once, in the role that gives them the most: a contact who
/// is also a master admin is a contact (Node's `getRecipients`).
pub fn license_email_recipients(
    contacts: &[String],
    master_admins: &[String],
    one_uptime_copy: Option<&str>,
) -> Vec<LicenseRecipient> {
    let mut recipients: Vec<LicenseRecipient> = Vec::new();
    let mut add = |email: &str, role: LicenseRecipientRole| {
        let address = email.trim().to_ascii_lowercase();
        if address.is_empty()
            || !is_valid_email(&address)
            || recipients.iter().any(|r| r.email == address)
        {
            return;
        }
        recipients.push(LicenseRecipient {
            email: address,
            role,
        });
    };
    for email in contacts {
        add(email, LicenseRecipientRole::Contact);
    }
    for email in master_admins {
        add(email, LicenseRecipientRole::MasterAdmin);
    }
    if let Some(copy) = one_uptime_copy {
        add(copy, LicenseRecipientRole::OneUptimeCopy);
    }
    recipients
}

/// The master admins of a license's installations, as they last reported (Node's
/// `getMasterAdminEmailsOf`).
pub fn master_admin_emails_of(instances: &[PgLicenseInstance]) -> Vec<String> {
    let mut emails: Vec<String> = Vec::new();
    for instance in instances {
        for email in &instance.master_admin_emails {
            let address = email.trim().to_ascii_lowercase();
            if !address.is_empty() && is_valid_email(&address) && !emails.contains(&address) {
                emails.push(address);
            }
        }
    }
    emails
}

fn license_company_name(license: &PgEnterpriseLicense) -> String {
    let name = license.company_name.trim();
    if name.is_empty() {
        "your company".to_string()
    } else {
        license.company_name.clone()
    }
}

/// A date as a license email writes it: `Nov 5, 2025` (Node's `getDateAsFormattedString` with
/// `onlyShowDate`, on a server in UTC).
pub fn format_license_email_date(at: DateTime<Utc>) -> String {
    at.format("%b %-d, %Y").to_string()
}

/// What every license email says about the license (Node's `getLicenseVars`): never the key,
/// only its masked form.
pub fn license_email_vars(
    license: &PgEnterpriseLicense,
) -> serde_json::Map<String, serde_json::Value> {
    let mut vars = serde_json::Map::new();
    vars.insert(
        "companyName".to_string(),
        serde_json::json!(license_company_name(license)),
    );
    vars.insert(
        "licenseKey".to_string(),
        serde_json::json!(mask_license_key(&license.license_key)),
    );
    vars.insert(
        "expiresAt".to_string(),
        serde_json::json!(format_license_email_date(license.expires_at)),
    );
    vars.insert(
        "licenseType".to_string(),
        serde_json::json!(if license.is_evaluation {
            "Evaluation"
        } else {
            "Production"
        }),
    );
    vars.insert(
        "userLimit".to_string(),
        serde_json::json!(match license.user_limit.filter(|limit| *limit > 0) {
            Some(limit) => format!("{limit} users"),
            None => "No limit".to_string(),
        }),
    );
    vars.insert(
        "linkValidDays".to_string(),
        serde_json::json!(LICENSE_PAGE_LINK_VALID_FOR_DAYS.to_string()),
    );
    vars
}

/// What a license needs now (Node's `CustomerLicenseEmailAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomerLicenseEmailAction {
    /// A new license, with a contact: its license email.
    SendLicenseEmail,
    /// A new license with no contact yet: it waits.
    WaitForContacts,
    /// Its expiry moved on by more than a day: a renewal.
    SendRenewalEmail,
    /// A license the job has not seen: it starts from the expiry it has, telling nobody.
    StartFromExpiry,
    /// Its expiry moved earlier, or by less than a day: taken as it is, without an email.
    MoveToExpiry,
    /// Nothing.
    Nothing,
}

/// Node's `decideCustomerLicenseEmail`.
pub fn decide_customer_license_email(
    is_license_email_pending: bool,
    customer_notified_expires_at: Option<DateTime<Utc>>,
    expires_at: DateTime<Utc>,
    contact_count: usize,
) -> CustomerLicenseEmailAction {
    if is_license_email_pending {
        return if contact_count > 0 {
            CustomerLicenseEmailAction::SendLicenseEmail
        } else {
            CustomerLicenseEmailAction::WaitForContacts
        };
    }
    let Some(told) = customer_notified_expires_at else {
        return CustomerLicenseEmailAction::StartFromExpiry;
    };
    let moved = expires_at.timestamp_millis() - told.timestamp_millis();
    if moved > LICENSE_RENEWAL_THRESHOLD_MS {
        CustomerLicenseEmailAction::SendRenewalEmail
    } else if moved != 0 {
        CustomerLicenseEmailAction::MoveToExpiry
    } else {
        CustomerLicenseEmailAction::Nothing
    }
}

/// The key a license or renewal email is claimed with: what it is, for which expiry, and the
/// quarter hour it is sent in (Node's `getCustomerLicenseEmailDedupKey`).
pub fn customer_license_email_dedup_key(
    is_renewal: bool,
    expires_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> String {
    let bucket = now
        .timestamp_millis()
        .div_euclid(LICENSE_EMAIL_RETRY_BUCKET_MS);
    format!(
        "{}:{}:{bucket}",
        if is_renewal {
            "RenewalEmail"
        } else {
            "LicenseEmail"
        },
        expires_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    )
}

/// One key per day since the epoch: the user limit email, once a day at most (Node's
/// `getUserLimitDedupKey`).
pub fn user_limit_dedup_key(now: DateTime<Utc>) -> String {
    format!(
        "UserLimit:{}",
        now.timestamp_millis().div_euclid(24 * 60 * 60 * 1000)
    )
}

/// What the expiry reminder says about where a license stands (Node's
/// `LicenseExpiryReminderCopy`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenseExpiryReminderCopy {
    /// The email's subject.
    pub subject: String,
    /// Its title.
    pub email_title: String,
    /// The status line.
    pub expiry_status: String,
    /// What happens, and when.
    pub expiry_status_message: String,
}

/// The last OneUptime release where single sign-on stops with the license (Node's
/// `LAST_RELEASE_WHERE_SSO_STOPS_WITH_THE_LICENSE`).
pub const LAST_RELEASE_WHERE_SSO_STOPS_WITH_THE_LICENSE: &str = "14.0.10";

/// Node's `getLicenseExpiryReminderCopy`: it says what actually happens - the instances keep
/// running; at the end of the grace period SCIM and audit logging stop and enterprise
/// configuration becomes read-only.
pub fn license_expiry_reminder_copy(
    company_name: &str,
    expires_at: DateTime<Utc>,
    now: DateTime<Utc>,
    is_evaluation: bool,
) -> LicenseExpiryReminderCopy {
    const DAY_MS: i64 = 24 * 60 * 60 * 1000;
    let days_until_expiry = (expires_at.timestamp_millis() - now.timestamp_millis()) / DAY_MS;
    let is_expired = expires_at <= now;
    let grace_ends_at = expires_at + ChronoDuration::days(GRACE_PERIOD_DAYS);
    let grace_ends_on = format_license_email_date(grace_ends_at);
    let grace_period = format!("{GRACE_PERIOD_DAYS}-day grace period");
    let older_releases =
        format!("On OneUptime {LAST_RELEASE_WHERE_SSO_STOPS_WITH_THE_LICENSE} and earlier");
    let days = |n: i64| format!("{n} day{}", if n == 1 { "" } else { "s" });

    if is_expired {
        let days_ago = days_until_expiry.abs();
        let days_ago_text = if days_ago == 0 {
            "today".to_string()
        } else {
            format!("{} ago", days(days_ago))
        };
        let in_grace = now <= grace_ends_at;
        return LicenseExpiryReminderCopy {
            subject: format!(
                "[Action Required] OneUptime Enterprise license for {company_name} has expired"
            ),
            email_title: "Your OneUptime Enterprise license has expired".to_string(),
            expiry_status: format!("Expired {days_ago_text}"),
            expiry_status_message: if in_grace {
                format!("Your OneUptime Enterprise license expired {days_ago_text}. Your self-hosted OneUptime instances keep running, and every enterprise feature stays on until its {grace_period} ends on {grace_ends_on}. Please renew it before then: when the grace period ends, SCIM provisioning and audit logging stop and enterprise configuration becomes read-only until a renewed license is activated. {older_releases}, single sign-on (SSO) stops then too. Here are the details:")
            } else {
                format!("Your OneUptime Enterprise license expired {days_ago_text}, and its {grace_period} ended on {grace_ends_on}. Your self-hosted OneUptime instances keep running, but SCIM provisioning and audit logging have stopped and enterprise configuration is read-only. {older_releases}, single sign-on (SSO) has stopped too. Please renew the license: everything resumes as soon as the renewed license is activated. Here are the details:")
            },
        };
    }

    let days_left_text = if days_until_expiry == 0 {
        "today".to_string()
    } else {
        format!("in {}", days(days_until_expiry))
    };
    if is_evaluation {
        return LicenseExpiryReminderCopy {
            subject: format!(
                "[Reminder] OneUptime Enterprise evaluation for {company_name} ends {days_left_text}"
            ),
            email_title: format!("Your OneUptime Enterprise evaluation ends {days_left_text}"),
            expiry_status: format!("Evaluation ends {days_left_text}"),
            expiry_status_message: format!("Your OneUptime Enterprise evaluation license expires {days_left_text}. To keep using the Enterprise features, talk to us about a license before then: reply to this email or write to sales@oneuptime.com. Your self-hosted OneUptime instances keep running either way, but without a license, SCIM provisioning and audit logging stop and enterprise configuration becomes read-only when the {grace_period} after the expiry ends, on {grace_ends_on}. Here are the details:"),
        };
    }
    LicenseExpiryReminderCopy {
        subject: format!(
            "[Reminder] OneUptime Enterprise license for {company_name} expires {days_left_text}"
        ),
        email_title: format!("Your OneUptime Enterprise license expires {days_left_text}"),
        expiry_status: format!("Expires {days_left_text}"),
        expiry_status_message: format!("Your OneUptime Enterprise license expires {days_left_text}. Please renew it before then. Your self-hosted OneUptime instances keep running either way, but without a renewal, SCIM provisioning and audit logging stop and enterprise configuration becomes read-only when the {grace_period} after the expiry ends, on {grace_ends_on}. {older_releases}, single sign-on (SSO) stops then too. Here are the details:"),
    }
}

#[async_trait]
impl LicenseInputsLoader for PgLicenseStore {
    async fn load_inputs(&self) -> Result<LicenseInputs, String> {
        self.load_license_inputs_at(Utc::now())
            .await
            .map_err(|err| err.to_string())
    }

    fn marketplace_snapshot(&self, now: DateTime<Utc>) -> Option<LicenseSnapshot> {
        let configured = self.env_cfg.read().configured_marketplace?;
        let state = self.marketplace_state.read();
        let billing = state.as_ref().filter(|s| s.marketplace() == configured)?;
        let usage = SelfHostedUsageState {
            verified_at: billing.verified_at(),
            refused_at: billing.refused_at(),
            ..SelfHostedUsageState::default()
        };
        Some(classify_marketplace_license(&usage, now))
    }
}

fn parse_configured_marketplace(raw: &str) -> Option<CloudMarketplace> {
    CloudMarketplace::parse(raw.trim()).or_else(|| match raw.trim().to_ascii_lowercase().as_str() {
        "aws" => Some(CloudMarketplace::Aws),
        "azure" => Some(CloudMarketplace::Azure),
        "google-cloud" | "gcp" | "googlecloud" => Some(CloudMarketplace::GoogleCloud),
        _ => None,
    })
}

/// Converts an internal `ou-ee` [`LicenseSnapshot`] into `ou-app`'s Community-typed
/// [`EnterpriseLicenseSnapshot`] served by `GET /api/global-config/license`.
pub fn to_app_license_snapshot(
    snapshot: &LicenseSnapshot,
    marketplace: Option<CloudMarketplace>,
) -> EnterpriseLicenseSnapshot {
    let (status, grace_reason) = match snapshot.status {
        LicenseStatus::Valid => (EnterpriseLicenseStatus::Valid, None),
        LicenseStatus::Grace => (
            EnterpriseLicenseStatus::Grace,
            Some(EnterpriseLicenseGraceReason::Expired),
        ),
        LicenseStatus::Trial => (
            EnterpriseLicenseStatus::Grace,
            Some(EnterpriseLicenseGraceReason::Unlicensed),
        ),
        LicenseStatus::Expired => (EnterpriseLicenseStatus::Expired, None),
        LicenseStatus::Invalid => (EnterpriseLicenseStatus::Invalid, None),
        LicenseStatus::Missing => (EnterpriseLicenseStatus::Missing, None),
    };
    let verification = match snapshot.verification {
        LicenseVerification::Verified => EnterpriseLicenseVerification::Verified,
        LicenseVerification::UnverifiedLegacy => EnterpriseLicenseVerification::Unverified,
        LicenseVerification::None => EnterpriseLicenseVerification::None,
    };
    let token_source = match snapshot.source {
        LicenseTokenSource::Database => Some(EnterpriseLicenseTokenSource::Database),
        LicenseTokenSource::Env => Some(EnterpriseLicenseTokenSource::Env),
        LicenseTokenSource::File => Some(EnterpriseLicenseTokenSource::File),
        LicenseTokenSource::None => None,
    };
    let features = if snapshot.features.contains(&EnterpriseFeature::All) {
        EnterpriseLicenseFeatures::All
    } else {
        EnterpriseLicenseFeatures::Listed(
            snapshot
                .features
                .iter()
                .map(|f| f.as_str().to_string())
                .collect(),
        )
    };
    let is_marketplace = matches!(
        snapshot.reason.as_deref(),
        Some("marketplace" | "marketplace-refused")
    );
    let environment = snapshot.environment.map(|e| match e {
        LicenseEnvironment::Production => EnterpriseLicenseEnvironment::Production,
        LicenseEnvironment::NonProduction => EnterpriseLicenseEnvironment::NonProduction,
    });
    EnterpriseLicenseSnapshot {
        status,
        verification,
        grace_reason,
        company_name: snapshot.company_name.clone(),
        expires_at: snapshot.expires_at,
        grace_ends_at: snapshot.grace_ends_at,
        user_limit: snapshot.user_limit,
        is_evaluation: snapshot.is_evaluation,
        features,
        environment,
        token_source,
        message: license_reason_message(snapshot.reason.as_deref(), snapshot.status),
        marketplace: is_marketplace.then_some(marketplace).flatten(),
    }
}

/// Production [`EnterpriseLicensing`] and [`SeatLimitChecker`] adapter wired into
/// [`crate::server::OneUptimeEnterprise::licensing`] (`#14242`, `#13938`).
#[derive(Clone, Debug)]
pub struct PgEnterpriseLicensing {
    store: Arc<PgLicenseStore>,
    provider: Arc<LicenseProvider>,
}

impl PgEnterpriseLicensing {
    /// Wraps `store` and `provider` to expose `EnterpriseLicensing` and `SeatLimitChecker`.
    pub fn new(store: Arc<PgLicenseStore>, provider: Arc<LicenseProvider>) -> Self {
        Self { store, provider }
    }
}

#[async_trait]
impl EnterpriseLicensing for PgEnterpriseLicensing {
    async fn snapshot(&self) -> Result<EnterpriseLicenseSnapshot, DbError> {
        let snap = self.provider.get_snapshot(Utc::now()).await;
        if snap.reason.as_deref() == Some("inputs-unavailable") {
            return Err(DbError::Database(
                "Enterprise license inputs are unavailable".to_string(),
            ));
        }
        Ok(to_app_license_snapshot(
            &snap,
            self.store.active_marketplace(),
        ))
    }

    fn cached_snapshot(&self) -> Option<EnterpriseLicenseSnapshot> {
        self.provider
            .cached_snapshot()
            .map(|snap| to_app_license_snapshot(&snap, self.store.active_marketplace()))
    }

    async fn seat_usage(&self) -> Result<Option<SeatUsage>, DbError> {
        if self.store.is_billing_enabled() {
            return Ok(None);
        }
        let snap = self.provider.get_snapshot(Utc::now()).await;
        if !snap.status.is_usable() {
            return Ok(None);
        }
        let (instance_id, aggregated, instances) = self
            .store
            .read_seat_inputs()
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
        let local_users = if snap.user_limit.is_some_and(|l| l > 0) {
            self.store
                .count_local_users()
                .await
                .map_err(|e| DbError::Database(e.to_string()))?
        } else {
            0
        };
        let check = evaluate_seat_limit(
            false,
            &snap,
            instance_id.as_deref().unwrap_or(""),
            local_users,
            aggregated,
            &instances,
        );
        Ok(Some(SeatUsage {
            is_enforced: check.enforced,
            user_limit: check.user_limit,
            seats_in_use: check.seats_in_use,
            seats_remaining: check
                .user_limit
                .map(|l| l.saturating_sub(check.seats_in_use)),
            has_seat_for_new_user: check.has_seat_for_new_user,
            seats_used_by_other_instances: check.other_instance_seats.unwrap_or(0),
        }))
    }

    async fn assert_seat_available_for_new_user(&self) -> Result<(), DbError> {
        if let Some(usage) = self.seat_usage().await? {
            if usage.is_enforced && !usage.has_seat_for_new_user {
                if let Some(limit) = usage.user_limit {
                    return Err(DbError::BadData(format_seat_limit_reached_message(
                        usage.seats_in_use,
                        limit,
                    )));
                }
            }
        }
        Ok(())
    }
}

#[async_trait]
impl SeatLimitChecker for PgEnterpriseLicensing {
    async fn assert_seat_available_for_new_user(&self) -> Result<(), AuthError> {
        EnterpriseLicensing::assert_seat_available_for_new_user(self)
            .await
            .map_err(|err| AuthError::BadData(err.to_string()))
    }
}

fn classify_delivery_status(succeeded: usize, total: usize) -> &'static str {
    if total == 0 {
        DELIVERY_NO_RECIPIENTS
    } else if succeeded == total {
        DELIVERY_SENT
    } else if succeeded > 0 {
        DELIVERY_PARTLY_SENT
    } else {
        DELIVERY_FAILED
    }
}

fn instances_to_usage_records(instances: &[PgLicenseInstance]) -> Vec<LicenseInstanceUsageRecord> {
    instances
        .iter()
        .map(|inst| LicenseInstanceUsageRecord {
            created_at: inst.created_at,
            user_count: Some(inst.user_count),
            user_email_hashes: inst.user_email_hashes.iter().cloned().collect(),
            last_reported_at: inst.last_reported_at,
        })
        .collect()
}

fn build_instance_summaries(
    instances: &[PgLicenseInstance],
    now: DateTime<Utc>,
) -> Vec<serde_json::Value> {
    let usage_records = instances_to_usage_records(instances);
    instances
        .iter()
        .zip(usage_records.iter())
        .map(|(inst, rec)| {
            let active = is_instance_counted_towards_usage(rec, now);
            serde_json::json!({
                "instanceId": inst.instance_id,
                "userCount": inst.user_count,
                "isActive": active,
                "isCountedTowardsUsage": active,
                "lastReportedAt": inst.last_reported_at,
                "lastSeenAt": inst.last_reported_at.or(inst.created_at),
                "host": inst.host,
                "version": inst.oneuptime_version,
            })
        })
        .collect()
}

fn row_to_license(row: EnterpriseLicenseRow) -> PgEnterpriseLicense {
    PgEnterpriseLicense {
        id: row.0,
        company_name: row.1,
        license_key: row.2,
        expires_at: row.3,
        user_limit: row.4.and_then(|n| u64::try_from(n).ok()),
        is_evaluation: row.5,
        can_be_white_labelled: row.6,
        email: row.7,
        other_contact_emails: row.8,
        current_user_count: row.9.and_then(|n| u64::try_from(n).ok()),
        user_count_updated_at: row.10,
        user_count_source: row.11,
        legacy_user_count: row.12.and_then(|n| u64::try_from(n).ok()),
        legacy_user_count_updated_at: row.13,
        customer_notified_expires_at: row.14,
    }
}

fn pg_license_claims(
    rec: &PgEnterpriseLicense,
    instance_id: Option<String>,
    environment: Option<LicenseEnvironment>,
    now: DateTime<Utc>,
) -> LicenseTokenClaims {
    LicenseTokenClaims {
        iss: LICENSE_TOKEN_ISSUER.to_string(),
        aud: LICENSE_TOKEN_AUDIENCE.to_string(),
        sub: rec.id.to_string(),
        license_key: rec.license_key.clone(),
        company_name: rec.company_name.clone(),
        user_limit: rec.user_limit,
        is_evaluation: rec.is_evaluation,
        features: vec!["*".to_string()],
        exp: rec.expires_at.timestamp(),
        iat: Some(now.timestamp()),
        instance_id,
        environment,
        can_be_white_labelled: rec.can_be_white_labelled.then_some(true),
    }
}

const UNSIGNED_LICENSE_RESPONSE_MSG: &str = "ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY is missing or unreadable; returning unsigned license response without token";

fn sign_pg_license_token(
    signing_key: Option<&Ed25519KeyPair>,
    rec: &PgEnterpriseLicense,
    instance_id: Option<String>,
    now: DateTime<Utc>,
) -> Option<String> {
    if !is_license_live(rec.expires_at, now) {
        return None;
    }
    let Some(kp) = signing_key else {
        tracing::error!(license_id = %rec.id, "{UNSIGNED_LICENSE_RESPONSE_MSG}");
        return None;
    };
    Some(sign_license_token(kp, pg_license_claims(rec, instance_id, None, now)).1)
}

fn pg_error_response(err: sqlx::Error) -> Response {
    tracing::error!(%err, "license store query failed");
    thrown(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Database error while accessing license state",
    )
}

/// Shared PostgreSQL-backed state for the License Client and Cloud License Server routers.
pub struct PgLicenseApiState {
    /// Whether this server runs in billing/Cloud mode (`BILLING_ENABLED`).
    pub is_billing_enabled: bool,
    /// PostgreSQL store for `GlobalConfig` and `EnterpriseLicense*`.
    pub store: Arc<PgLicenseStore>,
    /// Cached self-hosted license provider.
    pub provider: Arc<LicenseProvider>,
    /// Optional Ed25519 signing key pair for issuing tokens.
    pub signing_key: Option<Arc<Ed25519KeyPair>>,
    /// Rate limiter for anonymous license-server routes.
    pub rate_limiter: Arc<LicenseServerRateLimiter>,
}

impl fmt::Debug for PgLicenseApiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgLicenseApiState")
            .field("is_billing_enabled", &self.is_billing_enabled)
            .field("has_signing_key", &self.signing_key.is_some())
            .finish()
    }
}

/// Builds the PostgreSQL-backed self-hosted License Client router (mounted under `/api`).
pub fn build_pg_license_client_router(state: Arc<PgLicenseApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route("/global-config/license", post(pg_set_global_config_license))
        .route(
            "/global-config/license/refresh",
            post(pg_refresh_global_config_license),
        )
        .with_state(state);
    with_callers(router, auth)
}

/// Builds the PostgreSQL-backed Cloud License Server & Portal router (mounted under `/api`).
pub fn build_pg_license_server_router(state: Arc<PgLicenseApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route(
            "/enterprise-license/{id}/active-usage",
            get(pg_get_license_active_usage),
        )
        .route(
            "/enterprise-license/validate",
            post(pg_validate_license_key),
        )
        .route(
            "/enterprise-license/report-user-count",
            post(pg_report_license_user_count),
        )
        .route(
            "/enterprise-license/{id}/offline-token",
            post(pg_issue_offline_token),
        )
        .route(
            "/enterprise-license/{id}/send-license-email",
            post(pg_send_license_email),
        )
        .route(
            "/enterprise-license/{id}/revoke-page-links",
            post(pg_revoke_page_links),
        )
        .route(
            "/enterprise-license-page/details",
            post(pg_license_page_details),
        )
        .route(
            "/enterprise-license-page/license-key",
            post(pg_license_page_key),
        )
        .route(
            "/enterprise-license-page/offline-token",
            post(pg_license_page_offline_token),
        )
        .route(
            "/enterprise-license-page/request-link",
            post(pg_license_page_request_link),
        )
        .with_state(state);
    with_callers(router, auth)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetLicenseBody {
    license_key: Option<String>,
    license_token: Option<String>,
}

const DECLARATIVE_LICENSE_REFUSAL: &str = "This installation's Enterprise license is managed declaratively via ENTERPRISE_LICENSE_TOKEN_FILE or ENTERPRISE_LICENSE_TOKEN. Update the mounted Secret or environment variable to change or renew it.";

fn strip_whitespace(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_whitespace()).collect()
}

async fn build_client_license_write_response(state: &PgLicenseApiState) -> Response {
    state.provider.invalidate();
    let licensing =
        PgEnterpriseLicensing::new(Arc::clone(&state.store), Arc::clone(&state.provider));
    let snapshot = licensing.snapshot().await.ok();
    let seat_usage = licensing.seat_usage().await.ok().flatten();
    let config = state
        .store
        .read_license_response_config()
        .await
        .ok()
        .flatten();
    let settings = state.store.response_settings();
    let body = build_license_response(&LicenseResponseData {
        audience: LicenseResponseAudience::MasterAdmin,
        is_enterprise: true,
        snapshot: snapshot.as_ref(),
        config: config.as_ref(),
        seat_usage: seat_usage.as_ref(),
        settings: &settings,
    });
    (StatusCode::OK, Json(serde_json::Value::Object(body))).into_response()
}

fn parse_optional_rfc3339(raw: Option<&str>) -> Result<Option<DateTime<Utc>>, Response> {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    DateTime::parse_from_rfc3339(text)
        .map(|dt| Some(dt.with_timezone(&Utc)))
        .map_err(|_| {
            thrown(
                StatusCode::BAD_REQUEST,
                "License expiration returned from server is invalid.",
            )
        })
}

async fn validate_online_license_key(
    state: &PgLicenseApiState,
    license_key: &str,
    is_refresh: bool,
) -> Result<(), Response> {
    let now = Utc::now();
    let inputs = state
        .store
        .load_license_inputs_at(now)
        .await
        .map_err(pg_error_response)?;
    let instance_id = state
        .store
        .ensure_instance_id()
        .await
        .map_err(pg_error_response)?;
    let url = state.store.validation_url();
    let (host, version) = {
        let cfg = state.store.env_cfg.read();
        (cfg.host.clone(), cfg.app_version.clone())
    };
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_default();
    let resp = client
        .post(&url)
        .header(header::CONTENT_TYPE, "application/json")
        .json(&serde_json::json!({
            "licenseKey": license_key,
            "instanceId": instance_id.to_string(),
            "host": host,
            "version": version,
        }))
        .send()
        .await
        .map_err(|e| {
            thrown(
                StatusCode::BAD_REQUEST,
                &format!("Failed to validate license key: {e}"),
            )
        })?;
    let status = resp.status();
    let payload: serde_json::Value = resp.json().await.unwrap_or_default();
    if !status.is_success() {
        let msg = payload["error"]
            .as_str()
            .or_else(|| payload["message"].as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Failed to validate license key.");
        return Err(thrown(StatusCode::BAD_REQUEST, msg));
    }
    let company_name = payload["companyName"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let expires_at = parse_optional_rfc3339(payload["expiresAt"].as_str())?;
    let token = payload["token"]
        .as_str()
        .or_else(|| payload["licenseToken"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let user_limit = payload["userLimit"]
        .as_i64()
        .and_then(|n| i32::try_from(n).ok());
    let is_eval = payload["isEvaluationLicense"]
        .as_bool()
        .or_else(|| payload["isEvaluation"].as_bool())
        .unwrap_or(false);
    let current_user_count = payload["currentUserCount"]
        .as_i64()
        .or_else(|| payload["aggregatedUserCount"].as_i64())
        .and_then(|n| i32::try_from(n).ok());
    let user_count_updated_at = payload["userCountUpdatedAt"]
        .as_str()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc));
    let instances = payload
        .get("instances")
        .filter(|v| v.is_array())
        .cloned()
        .unwrap_or_else(|| serde_json::json!([]));

    let mut candidate_inputs = inputs.clone();
    candidate_inputs.instance_id = Some(instance_id.to_string());
    candidate_inputs.db_token = token.clone();
    candidate_inputs.db_legacy_expires_at = expires_at;
    candidate_inputs.db_legacy_company_name = company_name.clone();
    candidate_inputs.db_legacy_user_limit = user_limit.and_then(|n| u64::try_from(n).ok());
    candidate_inputs.db_legacy_is_evaluation = is_eval;

    let current = classify_license(&inputs, state.provider.key_ring(), now);
    let candidate = classify_license(&candidate_inputs, state.provider.key_ring(), now);
    if !is_refresh && candidate.status == LicenseStatus::Invalid {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            &format!(
                "OneUptime returned a license this installation cannot use: {}. Nothing was changed.",
                candidate.reason.as_deref().unwrap_or("it is not valid")
            ),
        ));
    }
    if !license_may_replace(
        &current,
        &candidate,
        inputs.db_token == candidate_inputs.db_token,
    ) {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            "OneUptime returned a license that would downgrade the license this installation already holds. Nothing was changed and the installed license was kept.",
        ));
    }
    let stored_key = if is_refresh {
        license_key.to_string()
    } else {
        payload["licenseKey"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(license_key)
            .to_string()
    };
    state
        .store
        .save_activated_license(
            instance_id,
            Some(&stored_key),
            token.as_deref(),
            company_name.as_deref(),
            expires_at,
            user_limit,
            is_eval,
            current_user_count,
            user_count_updated_at,
            &instances,
        )
        .await
        .map_err(pg_error_response)?;
    Ok(())
}

async fn activate_offline_license_token(
    state: &PgLicenseApiState,
    raw_token: &str,
) -> Result<(), Response> {
    let token = strip_whitespace(raw_token);
    let now = Utc::now();
    let instance_id = state
        .store
        .ensure_instance_id()
        .await
        .map_err(pg_error_response)?;
    let inst_str = instance_id.to_string();
    let claims = match verify_license_token(&token, state.provider.key_ring(), Some(&inst_str)) {
        Ok((_kid, claims)) => claims,
        Err(LicenseError::InstanceMismatch) => {
            return Err(thrown(
                StatusCode::BAD_REQUEST,
                &format!(
                    "This license token is bound to a different OneUptime instance. This installation's instance id is {inst_str}: ask OneUptime for a token issued for it."
                ),
            ));
        }
        Err(LicenseError::UnknownKeyId(_)) => {
            return Err(thrown(
                StatusCode::BAD_REQUEST,
                "This build does not trust the key that signed this token, so it cannot be activated offline. Activate online with your license key instead, or upgrade OneUptime to a release that trusts the key.",
            ));
        }
        Err(err) => {
            return Err(thrown(
                StatusCode::BAD_REQUEST,
                &format!("This license token is not valid: {err}."),
            ));
        }
    };
    if claims.instance_id.is_none() {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            &format!(
                "This license token is not bound to a OneUptime instance, so it cannot be activated offline: it is the token an installation that activates online receives. This installation's instance id is {inst_str}: ask OneUptime for an offline license token issued for it, or activate online with your license key."
            ),
        ));
    }
    let expires_at = DateTime::from_timestamp(claims.exp, 0);
    let mut candidate_inputs = LicenseInputs {
        instance_id: Some(inst_str),
        db_token: Some(token.clone()),
        ..LicenseInputs::default()
    };
    candidate_inputs.is_billing_enabled = false;
    let candidate = classify_license(&candidate_inputs, state.provider.key_ring(), now);
    if candidate.status == LicenseStatus::Expired {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            "This license token expired and its grace period is over. Ask OneUptime for a renewed token.",
        ));
    }
    let user_limit = claims.user_limit.and_then(|l| i32::try_from(l).ok());
    state
        .store
        .save_activated_license(
            instance_id,
            None,
            Some(&token),
            Some(&claims.company_name),
            expires_at,
            user_limit,
            claims.is_evaluation,
            None,
            None,
            &serde_json::json!([]),
        )
        .await
        .map_err(pg_error_response)?;
    Ok(())
}

async fn pg_set_global_config_license(
    State(state): State<Arc<PgLicenseApiState>>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<SetLicenseBody>,
) -> Response {
    if state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Err(refused) = caller.master_admin().await {
        return refused;
    }
    if state.store.is_declarative_configured() {
        return thrown(StatusCode::BAD_REQUEST, DECLARATIVE_LICENSE_REFUSAL);
    }
    let key = body
        .license_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let tok = body
        .license_token
        .as_deref()
        .map(strip_whitespace)
        .filter(|s| !s.is_empty());
    match (key, tok.as_deref()) {
        (Some(_), Some(_)) => {
            return thrown(
                StatusCode::BAD_REQUEST,
                "Send either a license key (online activation) or a license token (offline activation), not both.",
            );
        }
        (None, None) => {
            return thrown(
                StatusCode::BAD_REQUEST,
                "License key is required. To activate an installation that cannot reach oneuptime.com, paste a signed license token instead.",
            );
        }
        (Some(k), None) => {
            if let Err(resp) = validate_online_license_key(&state, k, false).await {
                return resp;
            }
        }
        (None, Some(t)) => {
            if let Err(resp) = activate_offline_license_token(&state, t).await {
                return resp;
            }
        }
    }
    build_client_license_write_response(&state).await
}

async fn pg_refresh_global_config_license(
    State(state): State<Arc<PgLicenseApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Err(refused) = caller.master_admin().await {
        return refused;
    }
    if state.store.is_declarative_configured() {
        return thrown(StatusCode::BAD_REQUEST, DECLARATIVE_LICENSE_REFUSAL);
    }
    let (_, stored_key, stored_tok) = match state.store.read_client_license().await {
        Ok(tuple) => tuple,
        Err(err) => return pg_error_response(err),
    };
    let Some(license_key) = stored_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
    else {
        let is_offline = stored_tok
            .as_deref()
            .map(str::trim)
            .is_some_and(|t| !t.is_empty());
        let msg = if is_offline {
            "This installation was activated offline with a license token, so there is no license key to refresh from OneUptime. Paste a new license token to replace it."
        } else {
            "This installation does not have an enterprise license key yet. Enter a license key to activate it first."
        };
        return thrown(StatusCode::BAD_REQUEST, msg);
    };
    if let Err(resp) = validate_online_license_key(&state, license_key, true).await {
        return resp;
    }
    build_client_license_write_response(&state).await
}

fn build_active_usage_payload(
    rec: &PgEnterpriseLicense,
    instances: &[PgLicenseInstance],
    now: DateTime<Utc>,
) -> serde_json::Value {
    let usage_records = instances_to_usage_records(instances);
    let (current_user_count, _) = compute_effective_user_count(&EffectiveLicenseUsageInput {
        instances: &usage_records,
        stored_user_count: rec.current_user_count,
        stored_user_count_updated_at: rec.user_count_updated_at,
        stored_user_count_source: LicenseUserCountSource::parse(rec.user_count_source.as_deref()),
        legacy_user_count: rec.legacy_user_count,
        legacy_user_count_updated_at: rec.legacy_user_count_updated_at,
        now,
    });
    let active_instance_ids: Vec<String> = instances
        .iter()
        .zip(usage_records.iter())
        .filter(|(_, u)| is_instance_counted_towards_usage(u, now))
        .map(|(inst, _)| inst.instance_id.clone())
        .collect();
    let mut admin_set = BTreeSet::new();
    for inst in instances {
        for email in &inst.master_admin_emails {
            let norm = email.trim().to_ascii_lowercase();
            if !norm.is_empty() {
                admin_set.insert(norm);
            }
        }
    }
    let master_admin_emails: Vec<String> = admin_set.into_iter().collect();
    let freshness = ChronoDuration::days(INSTANCE_USAGE_FRESHNESS_DAYS);
    let mut next_change: Option<DateTime<Utc>> = usage_records
        .iter()
        .filter(|u| is_instance_counted_towards_usage(u, now))
        .filter_map(instance_last_communicated_at)
        .map(|ts| ts + freshness)
        .min();
    if active_instance_ids.is_empty() {
        if let Some(ts) = rec
            .legacy_user_count_updated_at
            .filter(|ts| is_timestamp_within_usage_window(Some(*ts), now))
        {
            let legacy_end = ts + freshness;
            next_change = Some(legacy_end);
        }
    }
    let last_usage_reported_at = instances
        .iter()
        .filter_map(|i| i.last_reported_at)
        .max()
        .or(rec.user_count_updated_at)
        .or(rec.legacy_user_count_updated_at);
    let instances_out = build_instance_summaries(instances, now);
    serde_json::json!({
        "currentUserCount": current_user_count,
        "activeInstanceIds": active_instance_ids,
        "masterAdminEmails": master_admin_emails,
        "calculatedAt": now,
        "lastUsageReportedAt": last_usage_reported_at,
        "nextInstanceStatusChangeAt": next_change,
        "licenseId": rec.id.to_string(),
        "aggregatedUserCount": current_user_count.unwrap_or(0),
        "instances": instances_out,
    })
}

async fn pg_get_license_active_usage(
    State(state): State<Arc<PgLicenseApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    caller.master_admin().await?;
    let Ok(license_id) = Uuid::parse_str(&id) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let Some(rec) = state
        .store
        .find_license_by_id(license_id)
        .await
        .map_err(pg_error_response)?
    else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let instances = state
        .store
        .list_instances(rec.id)
        .await
        .map_err(pg_error_response)?;
    let now = Utc::now();
    Ok((
        StatusCode::OK,
        Json(build_active_usage_payload(&rec, &instances, now)),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ValidateBody {
    #[serde(default)]
    license_key: String,
    #[serde(default)]
    instance_id: Option<String>,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    version: Option<String>,
}

fn build_validate_response_payload(
    rec: &PgEnterpriseLicense,
    current_user_count: Option<u64>,
    user_count_updated_at: Option<DateTime<Utc>>,
    instances: &[PgLicenseInstance],
    token: Option<&str>,
    now: DateTime<Utc>,
) -> serde_json::Value {
    serde_json::json!({
        "companyName": rec.company_name,
        "expiresAt": rec.expires_at,
        "licenseKey": rec.license_key,
        "userLimit": rec.user_limit,
        "currentUserCount": current_user_count,
        "userCountUpdatedAt": user_count_updated_at,
        "isEvaluationLicense": rec.is_evaluation,
        "instances": build_instance_summaries(instances, now),
        "token": token,
        "valid": true,
        "isEvaluation": rec.is_evaluation,
        "features": ["*"],
        "licenseToken": token,
    })
}

async fn pg_validate_license_key(
    State(state): State<Arc<PgLicenseApiState>>,
    headers: HeaderMap,
    ClientPeer(peer): ClientPeer,
    Json(body): Json<ValidateBody>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let now = Utc::now();
    if let Some(refusal) = license_server_rate_refusal(
        &state.rate_limiter,
        LicenseServerRateLimitBucket::Validate,
        Some(&body.license_key),
        &headers,
        peer,
    )
    .await
    {
        return Ok(refusal);
    }
    if body.license_key.trim().is_empty() {
        return Ok(thrown(StatusCode::BAD_REQUEST, "License key is required"));
    }
    let Some(rec) = state
        .store
        .find_license_by_key(body.license_key.trim())
        .await
        .map_err(pg_error_response)?
    else {
        return Ok(thrown(StatusCode::BAD_REQUEST, "License key is invalid"));
    };
    if !is_license_live(rec.expires_at, now) {
        return Ok(thrown(StatusCode::BAD_REQUEST, "License key has expired"));
    }
    let cleaned_instance_id = body
        .instance_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    if let Some(ref inst_id) = cleaned_instance_id {
        let upsert = UpsertLicenseInstance {
            license_id: rec.id,
            instance_id: inst_id,
            host: body.host.as_deref(),
            version: body.version.as_deref(),
            user_count: None,
            user_email_hashes: None,
            master_admin_emails: None,
            now,
        };
        if let Err(msg) = state
            .store
            .upsert_instance(&upsert)
            .await
            .map_err(pg_error_response)?
        {
            return Ok(thrown(StatusCode::BAD_REQUEST, msg));
        }
    }
    let instances = state
        .store
        .list_instances(rec.id)
        .await
        .map_err(pg_error_response)?;
    let usage_records = instances_to_usage_records(&instances);
    let (current_user_count, _) = compute_effective_user_count(&EffectiveLicenseUsageInput {
        instances: &usage_records,
        stored_user_count: rec.current_user_count,
        stored_user_count_updated_at: rec.user_count_updated_at,
        stored_user_count_source: LicenseUserCountSource::parse(rec.user_count_source.as_deref()),
        legacy_user_count: rec.legacy_user_count,
        legacy_user_count_updated_at: rec.legacy_user_count_updated_at,
        now,
    });
    let token = sign_pg_license_token(state.signing_key.as_deref(), &rec, cleaned_instance_id, now);
    Ok((
        StatusCode::OK,
        Json(build_validate_response_payload(
            &rec,
            current_user_count,
            rec.user_count_updated_at,
            &instances,
            token.as_deref(),
            now,
        )),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReportBody {
    #[serde(default)]
    license_key: String,
    #[serde(default)]
    instance_id: Option<String>,
    user_count: u64,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    user_email_hashes: Vec<String>,
    #[serde(default)]
    master_admin_emails: Vec<String>,
}

fn build_report_response_payload(
    rec: &PgEnterpriseLicense,
    aggregated: u64,
    instances: &[PgLicenseInstance],
    token: Option<&str>,
    now: DateTime<Utc>,
) -> serde_json::Value {
    serde_json::json!({
        "companyName": rec.company_name,
        "expiresAt": rec.expires_at,
        "licenseKey": rec.license_key,
        "userLimit": rec.user_limit,
        "currentUserCount": aggregated,
        "userCountUpdatedAt": now,
        "isEvaluationLicense": rec.is_evaluation,
        "instances": build_instance_summaries(instances, now),
        "token": token,
        "aggregatedUserCount": aggregated,
        "isEvaluation": rec.is_evaluation,
        "licenseToken": token,
    })
}

async fn pg_report_license_user_count(
    State(state): State<Arc<PgLicenseApiState>>,
    headers: HeaderMap,
    ClientPeer(peer): ClientPeer,
    Json(body): Json<ReportBody>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let now = Utc::now();
    if let Some(refusal) = license_server_rate_refusal(
        &state.rate_limiter,
        LicenseServerRateLimitBucket::ReportUserCount,
        Some(&body.license_key),
        &headers,
        peer,
    )
    .await
    {
        return Ok(refusal);
    }
    let key = body.license_key.trim();
    if key.is_empty() {
        return Ok(thrown(StatusCode::BAD_REQUEST, "License key is required"));
    }
    let Some(rec) = state
        .store
        .find_license_by_key(key)
        .await
        .map_err(pg_error_response)?
    else {
        return Ok(thrown(StatusCode::BAD_REQUEST, "License key is invalid"));
    };
    let cleaned_instance_id = body
        .instance_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    if let Some(ref inst_id) = cleaned_instance_id {
        let upsert = UpsertLicenseInstance {
            license_id: rec.id,
            instance_id: inst_id,
            host: body.host.as_deref(),
            version: body.version.as_deref(),
            user_count: Some(body.user_count),
            user_email_hashes: Some(&body.user_email_hashes),
            master_admin_emails: Some(&body.master_admin_emails),
            now,
        };
        if let Err(msg) = state
            .store
            .upsert_instance(&upsert)
            .await
            .map_err(pg_error_response)?
        {
            return Ok(thrown(StatusCode::BAD_REQUEST, msg));
        }
    } else {
        state
            .store
            .record_legacy_user_count(rec.id, body.user_count, now)
            .await
            .map_err(pg_error_response)?;
    }
    let aggregated = state
        .store
        .reconcile_license_usage_with_mode(rec.id, now, true)
        .await
        .map_err(pg_error_response)?;
    let instances = state
        .store
        .list_instances(rec.id)
        .await
        .map_err(pg_error_response)?;
    let token = sign_pg_license_token(state.signing_key.as_deref(), &rec, cleaned_instance_id, now);
    Ok((
        StatusCode::OK,
        Json(build_report_response_payload(
            &rec,
            aggregated,
            &instances,
            token.as_deref(),
            now,
        )),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OfflineTokenBody {
    instance_id: String,
    #[serde(default)]
    environment: Option<LicenseEnvironment>,
}

async fn pg_issue_offline_token(
    State(state): State<Arc<PgLicenseApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<OfflineTokenBody>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    caller.master_admin().await?;
    let Some(instance_id) = parse_instance_id(&body.instance_id) else {
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            "instanceId must be a valid UUID",
        ));
    };
    let Some(kp) = state.signing_key.as_deref() else {
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            OFFLINE_TOKEN_UNAVAILABLE_ERROR,
        ));
    };
    let Ok(license_id) = Uuid::parse_str(&id) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let Some(rec) = state
        .store
        .find_license_by_id(license_id)
        .await
        .map_err(pg_error_response)?
    else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let now = Utc::now();
    if !is_license_live(rec.expires_at, now) {
        return Ok(thrown(StatusCode::BAD_REQUEST, OFFLINE_TOKEN_EXPIRED_ERROR));
    }
    let (kid, token) = sign_license_token(
        kp,
        pg_license_claims(&rec, Some(instance_id.clone()), body.environment, now),
    );
    state
        .store
        .record_activity(
            rec.id,
            ACTIVITY_OFFLINE_TOKEN_ISSUED,
            Some(&instance_id),
            None,
            Some(rec.expires_at),
        )
        .await
        .map_err(pg_error_response)?;
    let mut resp = serde_json::json!({
        "token": token,
        "kid": kid,
        "licenseId": rec.id.to_string(),
        "instanceId": instance_id,
        "expiresAt": rec.expires_at,
        "licenseToken": token,
    });
    if let Some(env) = body.environment {
        resp["environment"] = serde_json::json!(env);
    }
    Ok(no_store_json(StatusCode::OK, resp))
}

async fn pg_send_license_email(
    State(state): State<Arc<PgLicenseApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    caller.master_admin().await?;
    let Ok(license_id) = Uuid::parse_str(&id) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let Some(rec) = state
        .store
        .find_license_by_id(license_id)
        .await
        .map_err(pg_error_response)?
    else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let now = Utc::now();
    let (mailer, public_url) = state.store.configured_mailer_and_url();
    // Sent again by a master admin: no key, so it goes whatever was sent before.
    let outcome = state
        .store
        .send_license_email_now(&rec, false, None, mailer.as_deref(), &public_url, now)
        .await
        .map_err(pg_error_response)?;
    let (delivery_status, recipients) = (outcome.delivery, outcome.recipients);
    if delivery_status != DELIVERY_FAILED {
        sqlx::query(
            r#"UPDATE "EnterpriseLicense"
               SET "isLicenseEmailPending" = false,
                   "customerNotifiedExpiresAt" = $2,
                   "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(rec.id)
        .bind(rec.expires_at)
        .execute(&state.store.pool)
        .await
        .map_err(pg_error_response)?;
    }
    let sent = matches!(delivery_status, DELIVERY_SENT | DELIVERY_PARTLY_SENT);
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "deliveryStatus": delivery_status,
            "recipients": recipients,
            "sent": sent,
        })),
    )
        .into_response())
}

async fn pg_revoke_page_links(
    State(state): State<Arc<PgLicenseApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    caller.master_admin().await?;
    let Ok(license_id) = Uuid::parse_str(&id) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    if state
        .store
        .find_license_by_id(license_id)
        .await
        .map_err(pg_error_response)?
        .is_none()
    {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let revoked = state
        .store
        .revoke_access_links(license_id, Utc::now())
        .await
        .map_err(pg_error_response)?;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({ "revokedCount": revoked })),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PortalTokenBody {
    token: String,
    #[serde(default)]
    instance_id: Option<String>,
    #[serde(default)]
    environment: Option<LicenseEnvironment>,
}

fn build_license_page_details_payload(
    opened: &PgOpenedLicensePage,
    instances: &[PgLicenseInstance],
    offline_history: &[(String, DateTime<Utc>)],
    can_issue_offline_tokens: bool,
    now: DateTime<Utc>,
) -> serde_json::Value {
    let rec = &opened.license;
    let usage_records = instances_to_usage_records(instances);
    let (user_count, _) = compute_effective_user_count(&EffectiveLicenseUsageInput {
        instances: &usage_records,
        stored_user_count: rec.current_user_count,
        stored_user_count_updated_at: rec.user_count_updated_at,
        stored_user_count_source: LicenseUserCountSource::parse(rec.user_count_source.as_deref()),
        legacy_user_count: rec.legacy_user_count,
        legacy_user_count_updated_at: rec.legacy_user_count_updated_at,
        now,
    });
    let grace_ends_at = rec.expires_at + ChronoDuration::days(GRACE_PERIOD_DAYS);
    let installations: Vec<serde_json::Value> = instances
        .iter()
        .map(|inst| {
            serde_json::json!({
                "host": inst.host,
                "version": inst.oneuptime_version,
                "userCount": inst.user_count,
                "lastReportedAt": inst.last_reported_at,
            })
        })
        .collect();
    let offline_installations: Vec<serde_json::Value> = offline_history
        .iter()
        .map(|(instance_id, last_issued_at)| {
            serde_json::json!({
                "instanceId": instance_id,
                "lastIssuedAt": last_issued_at,
            })
        })
        .collect();
    let offline_left = MAX_SELF_SERVED_OFFLINE_INSTALLATIONS.saturating_sub(offline_history.len());
    serde_json::json!({
        "companyName": rec.company_name,
        "maskedLicenseKey": mask_license_key(&rec.license_key),
        "expiresAt": rec.expires_at,
        "graceEndsAt": grace_ends_at,
        "isEvaluation": rec.is_evaluation,
        "userLimit": rec.user_limit,
        "userCount": user_count,
        "installations": installations,
        "canIssueOfflineTokens": can_issue_offline_tokens,
        "offlineInstallations": offline_installations,
        "offlineInstallationsLeft": offline_left,
        "viewerEmail": opened.viewer_email,
        "linkExpiresAt": opened.link_expires_at,
        "features": ["*"],
    })
}

async fn pg_license_page_details(
    State(state): State<Arc<PgLicenseApiState>>,
    headers: HeaderMap,
    ClientPeer(peer): ClientPeer,
    Json(body): Json<PortalTokenBody>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    if let Some(refusal) = license_server_rate_refusal(
        &state.rate_limiter,
        LicenseServerRateLimitBucket::LicensePage,
        Some(&body.token),
        &headers,
        peer,
    )
    .await
    {
        return Ok(refusal);
    }
    let now = Utc::now();
    let hash = sha256_hex(body.token.trim());
    let Some(opened) = state
        .store
        .open_access_link_by_hash(&hash, now)
        .await
        .map_err(pg_error_response)?
    else {
        return Ok(no_store_json(
            StatusCode::NOT_FOUND,
            serde_json::json!({"error": "Not found"}),
        ));
    };
    let instances = state
        .store
        .list_instances(opened.license.id)
        .await
        .map_err(pg_error_response)?;
    let offline_history = state
        .store
        .list_offline_token_installation_history(opened.license.id)
        .await
        .map_err(pg_error_response)?;
    let payload = build_license_page_details_payload(
        &opened,
        &instances,
        &offline_history,
        state.signing_key.is_some() && is_license_live(opened.license.expires_at, now),
        now,
    );
    Ok(no_store_json(StatusCode::OK, payload))
}

async fn pg_license_page_key(
    State(state): State<Arc<PgLicenseApiState>>,
    headers: HeaderMap,
    ClientPeer(peer): ClientPeer,
    Json(body): Json<PortalTokenBody>,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(refusal) = license_server_rate_refusal(
        &state.rate_limiter,
        LicenseServerRateLimitBucket::LicensePage,
        Some(&body.token),
        &headers,
        peer,
    )
    .await
    {
        return refusal;
    }
    let now = Utc::now();
    let hash = sha256_hex(body.token.trim());
    let opened = match state.store.open_access_link_by_hash(&hash, now).await {
        Ok(Some(opened)) => opened,
        Ok(None) => {
            return no_store_json(
                StatusCode::NOT_FOUND,
                serde_json::json!({"error": "Not found"}),
            );
        }
        Err(err) => return pg_error_response(err),
    };
    let _ = state
        .store
        .record_activity_detailed(
            opened.license.id,
            ACTIVITY_LICENSE_KEY_SHOWN,
            None,
            None,
            Some(opened.license.expires_at),
            None,
            None,
            None,
            Some(&opened.viewer_email),
        )
        .await;
    no_store_json(
        StatusCode::OK,
        serde_json::json!({ "licenseKey": opened.license.license_key }),
    )
}

async fn pg_license_page_offline_token(
    State(state): State<Arc<PgLicenseApiState>>,
    headers: HeaderMap,
    ClientPeer(peer): ClientPeer,
    Json(body): Json<PortalTokenBody>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let now = Utc::now();
    if let Some(refusal) = license_server_rate_refusal(
        &state.rate_limiter,
        LicenseServerRateLimitBucket::LicensePage,
        Some(&body.token),
        &headers,
        peer,
    )
    .await
    {
        return Ok(refusal);
    }
    let Some(ref raw_instance_id) = body.instance_id else {
        return Ok(no_store_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({"error": "instanceId is required"}),
        ));
    };
    let Some(inst_id) = parse_instance_id(raw_instance_id) else {
        return Ok(no_store_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({"error": "instanceId must be a valid UUID"}),
        ));
    };
    let hash = sha256_hex(body.token.trim());
    let Some(opened) = state
        .store
        .open_access_link_by_hash(&hash, now)
        .await
        .map_err(pg_error_response)?
    else {
        return Ok(no_store_json(
            StatusCode::NOT_FOUND,
            serde_json::json!({"error": "Not found"}),
        ));
    };
    let rec = &opened.license;
    let installations = state
        .store
        .list_offline_token_installations(rec.id)
        .await
        .map_err(pg_error_response)?;
    if !installations.contains(&inst_id)
        && installations.len() >= MAX_SELF_SERVED_OFFLINE_INSTALLATIONS
    {
        return Ok(no_store_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({
                "error": format!(
                    "This license has offline license tokens for {} installations already. To add another installation, write to sales@oneuptime.com.",
                    installations.len()
                )
            }),
        ));
    }
    let Some(kp) = state.signing_key.as_deref() else {
        return Ok(no_store_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({ "error": OFFLINE_TOKEN_UNAVAILABLE_ERROR }),
        ));
    };
    if !is_license_live(rec.expires_at, now) {
        return Ok(no_store_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({ "error": OFFLINE_TOKEN_EXPIRED_ERROR }),
        ));
    }
    let (_kid, tok) = sign_license_token(
        kp,
        pg_license_claims(rec, Some(inst_id.clone()), body.environment, now),
    );
    state
        .store
        .record_activity_detailed(
            rec.id,
            ACTIVITY_OFFLINE_TOKEN_ISSUED,
            Some(&inst_id),
            None,
            Some(rec.expires_at),
            None,
            None,
            None,
            Some(&opened.viewer_email),
        )
        .await
        .map_err(pg_error_response)?;
    let mut resp = serde_json::json!({
        "token": tok,
        "instanceId": inst_id,
        "expiresAt": rec.expires_at,
        "licenseToken": tok,
    });
    if let Some(env) = body.environment {
        resp["environment"] = serde_json::json!(env);
    }
    Ok(no_store_json(StatusCode::OK, resp))
}

#[derive(Deserialize)]
struct RequestLinkBody {
    email: String,
}

async fn send_request_link_emails(
    store: &PgLicenseStore,
    email: &str,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let (mailer, public_url) = store.configured_mailer_and_url();
    let base = public_url.trim_end_matches('/');
    let licenses = store.find_licenses_for_contact_email(email).await?;
    for license in licenses {
        let (token, _) = store.create_access_link(license.id, email, now).await?;
        let delivery = if let Some(ref mailer) = mailer {
            let page_url = format!("{base}/accounts/enterprise-license/{token}");
            let mut vars = serde_json::Map::new();
            vars.insert(
                "companyName".to_string(),
                serde_json::json!(license.company_name),
            );
            vars.insert("licensePageUrl".to_string(), serde_json::json!(page_url));
            vars.insert("homeUrl".to_string(), serde_json::json!(base));
            if mailer
                .send_template(
                    email,
                    &format!(
                        "Your OneUptime Enterprise license link for {}",
                        license.company_name
                    ),
                    "EnterpriseLicensePageLink.hbs",
                    vars,
                    None,
                )
                .await
                .is_ok()
            {
                DELIVERY_SENT
            } else {
                DELIVERY_FAILED
            }
        } else {
            DELIVERY_FAILED
        };
        let recipients = [email.to_string()];
        let _ = store
            .record_activity_detailed(
                license.id,
                ACTIVITY_PAGE_LINK_EMAIL,
                None,
                Some(delivery),
                Some(license.expires_at),
                None,
                None,
                Some(&recipients),
                Some(email),
            )
            .await;
    }
    Ok(())
}

async fn pg_license_page_request_link(
    State(state): State<Arc<PgLicenseApiState>>,
    headers: HeaderMap,
    ClientPeer(peer): ClientPeer,
    Json(body): Json<RequestLinkBody>,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(refusal) = license_server_rate_refusal(
        &state.rate_limiter,
        LicenseServerRateLimitBucket::LicensePage,
        None,
        &headers,
        peer,
    )
    .await
    {
        return refusal;
    }
    let email = body.email.trim().to_ascii_lowercase();
    if is_valid_email(&email) {
        if let Some(refusal) = state
            .rate_limiter
            .license_page_link_email_refusal(&headers, peer, &email)
            .await
        {
            return refusal;
        }
        let _ = send_request_link_emails(&state.store, &email, Utc::now()).await;
    }
    no_store_json(
        StatusCode::OK,
        serde_json::json!({
            "message": "If an enterprise license is associated with this email, a fresh access link has been sent."
        }),
    )
}

/// Outcome of executing `EnterpriseLicense:ReportUserCount`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportUserCountOutcome {
    /// Whether a report was sent to the license server.
    pub reported: bool,
    /// Number of distinct hashed users found on this installation.
    pub local_user_count: u64,
    /// Aggregated user count returned by the server, if any.
    pub aggregated_user_count: Option<u64>,
}

fn lic_err_str(err: impl fmt::Display) -> String {
    err.to_string()
}

/// Resolves the daily `report-user-count` endpoint URL from `env`, defaulting to
/// [`DEFAULT_ENTERPRISE_LICENSE_SERVER_URL`] unless explicitly disabled via
/// `ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL=none|off|disabled`.
pub fn resolve_report_user_count_url(env: &EnvSource) -> Option<String> {
    if let Some(explicit) = env.get_non_empty("ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL") {
        let lower = explicit.trim().to_ascii_lowercase();
        if matches!(lower.as_str(), "none" | "off" | "disabled") {
            return None;
        }
    }
    if let Some(explicit) =
        license_endpoint_override(env, "ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL")
    {
        return Some(explicit);
    }
    Some(format!(
        "{}/api/enterprise-license/report-user-count",
        resolve_enterprise_license_server_url(env)
    ))
}

async fn fetch_license_report_response(
    client: &reqwest::Client,
    report_url: &str,
    payload: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let resp = client
        .post(report_url)
        .header(header::CONTENT_TYPE, "application/json")
        .json(payload)
        .send()
        .await
        .map_err(lic_err_str)?;
    if !resp.status().is_success() {
        return Err(format!("license server returned HTTP {}", resp.status()));
    }
    resp.json().await.map_err(lic_err_str)
}

/// Executes the `EnterpriseLicense:ReportUserCount` job against PostgreSQL and
/// the configured license server URL (defaulting to [`DEFAULT_ENTERPRISE_LICENSE_SERVER_URL`]).
pub async fn run_report_user_count(
    store: &PgLicenseStore,
    provider: &LicenseProvider,
    env: &EnvSource,
    now: DateTime<Utc>,
) -> Result<ReportUserCountOutcome, String> {
    if store.is_billing_enabled() {
        return Ok(ReportUserCountOutcome {
            reported: false,
            local_user_count: 0,
            aggregated_user_count: None,
        });
    }
    let (_, license_key, _license_token) =
        store.read_client_license().await.map_err(lic_err_str)?;
    let Some(license_key) = license_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
    else {
        return Ok(ReportUserCountOutcome {
            reported: false,
            local_user_count: 0,
            aggregated_user_count: None,
        });
    };

    let instance_id = store.ensure_instance_id().await.map_err(lic_err_str)?;
    let (email_hashes, master_admin_emails) = store
        .collect_user_report_data()
        .await
        .map_err(lic_err_str)?;
    let local_user_count = email_hashes.len() as u64;

    let Some(report_url) = resolve_report_user_count_url(env) else {
        return Ok(ReportUserCountOutcome {
            reported: false,
            local_user_count,
            aggregated_user_count: None,
        });
    };

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_default();
    let payload = serde_json::json!({
        "licenseKey": license_key,
        "userCount": local_user_count,
        "instanceId": instance_id.to_string(),
        "host": env.get_non_empty("HOST"),
        "version": env.get_non_empty("APP_VERSION"),
        "userEmailHashes": email_hashes,
        "masterAdminEmails": master_admin_emails,
    });
    let body = fetch_license_report_response(&client, &report_url, &payload)
        .await
        .inspect_err(|_| count_license_sync(LicenseSyncOutcome::Error))?;
    let aggregated = body["currentUserCount"]
        .as_u64()
        .or_else(|| body["aggregatedUserCount"].as_u64());
    let returned_token = body["token"]
        .as_str()
        .or_else(|| body["licenseToken"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let returned_expires_at = body["expiresAt"]
        .as_str()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc));
    let returned_company = body["companyName"].as_str().map(ToString::to_string);
    let has_user_limit = body.get("userLimit").is_some();
    let returned_user_limit = body["userLimit"]
        .as_i64()
        .and_then(|n| i32::try_from(n).ok());
    let returned_is_eval = body["isEvaluationLicense"]
        .as_bool()
        .or_else(|| body["isEvaluation"].as_bool());
    let returned_instances = body.get("instances").filter(|v| v.is_array()).cloned();

    let mut update = LicenseSyncUpdate {
        license_token: returned_token.clone(),
        expires_at: returned_expires_at,
        company_name: returned_company.clone(),
        user_limit: returned_user_limit,
        update_user_limit: has_user_limit,
        is_evaluation: returned_is_eval,
        current_user_count: aggregated.and_then(|n| i32::try_from(n).ok()),
        user_count_updated_at: Some(now),
        instances: returned_instances,
    };

    // Never-downgrade guard: if the returned license terms downgrade the installed license,
    // keep the installed license terms AND still persist usage figures (count, timestamp, instances).
    let current_inputs = store
        .load_license_inputs_at(now)
        .await
        .map_err(lic_err_str)?;
    let mut candidate_inputs = current_inputs.clone();
    if let Some(tok) = returned_token {
        candidate_inputs.db_token = Some(tok);
    }
    if let Some(exp) = returned_expires_at {
        candidate_inputs.db_legacy_expires_at = Some(exp);
    }
    if let Some(comp) = returned_company {
        candidate_inputs.db_legacy_company_name = Some(comp);
    }
    if has_user_limit {
        candidate_inputs.db_legacy_user_limit =
            returned_user_limit.and_then(|n| u64::try_from(n).ok());
    }
    if let Some(eval) = returned_is_eval {
        candidate_inputs.db_legacy_is_evaluation = eval;
    }
    let current_snap = classify_license(&current_inputs, provider.key_ring(), now);
    let candidate_snap = classify_license(&candidate_inputs, provider.key_ring(), now);
    let downgrade_refused = !license_may_replace(
        &current_snap,
        &candidate_snap,
        current_inputs.db_token == candidate_inputs.db_token,
    );
    if downgrade_refused {
        const DOWNGRADE_REFUSED: &str = "EnterpriseLicense:ReportUserCount refused license term downgrade; preserving installed license while saving usage figures.";
        tracing::warn!("{DOWNGRADE_REFUSED}");
        update.license_token = None;
        update.expires_at = None;
        update.company_name = None;
        update.user_limit = None;
        update.update_user_limit = false;
        update.is_evaluation = None;
    }

    let has_any_update = update.license_token.is_some()
        || update.expires_at.is_some()
        || update.company_name.is_some()
        || update.update_user_limit
        || update.is_evaluation.is_some()
        || update.current_user_count.is_some()
        || update.instances.is_some();

    store
        .apply_client_sync(&update)
        .await
        .map_err(lic_err_str)?;
    provider.invalidate();
    let _ = provider.get_snapshot(now).await;
    count_license_sync(if downgrade_refused {
        LicenseSyncOutcome::DowngradeRefused
    } else if !has_any_update {
        LicenseSyncOutcome::Empty
    } else {
        LicenseSyncOutcome::Success
    });
    Ok(ReportUserCountOutcome {
        reported: true,
        local_user_count,
        aggregated_user_count: aggregated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::signature::Ed25519KeyPair;

    #[test]
    fn signing_key_parser_accepts_all_three_documented_forms() {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new())
            .ok()
            .map(|d| d.as_ref().to_vec())
            .unwrap_or_default();
        let b64_der = BASE64_STD.encode(&pkcs8);
        let multiline_pem =
            format!("-----BEGIN PRIVATE KEY-----\n{b64_der}\n-----END PRIVATE KEY-----\n");
        let escaped_pem = multiline_pem.replace('\n', "\\n");
        let base64_of_pem = BASE64_STD.encode(multiline_pem.as_bytes());

        assert!(parse_ed25519_signing_key_pem(&multiline_pem).is_some());
        assert!(parse_ed25519_signing_key_pem(&escaped_pem).is_some());
        assert!(parse_ed25519_signing_key_pem(&base64_of_pem).is_some());
        assert!(parse_ed25519_signing_key_pem(&b64_der).is_some());
        assert!(parse_ed25519_signing_key_pem("not-base64!!!").is_none());
        assert!(parse_ed25519_signing_key_pem(&BASE64_STD.encode(b"plain text")).is_none());
    }

    #[test]
    fn report_user_count_url_defaults_and_can_be_disabled() {
        assert_eq!(
            resolve_report_user_count_url(&EnvSource::new()).as_deref(),
            Some("https://oneuptime.com/api/enterprise-license/report-user-count")
        );
        assert_eq!(
            resolve_report_user_count_url(&EnvSource::from_pairs([(
                "ENTERPRISE_LICENSE_SERVER_URL",
                "https://lic.example.com/"
            )]))
            .as_deref(),
            Some("https://lic.example.com/api/enterprise-license/report-user-count")
        );
        assert_eq!(
            resolve_report_user_count_url(&EnvSource::from_pairs([(
                "ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL",
                "https://custom.example.com/report"
            )]))
            .as_deref(),
            Some("https://custom.example.com/report")
        );
        assert_eq!(
            resolve_report_user_count_url(&EnvSource::from_pairs([(
                "ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL",
                "disabled"
            )])),
            None
        );
        assert_eq!(
            resolve_report_user_count_url(&EnvSource::from_pairs([(
                "ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL",
                "off"
            )])),
            None
        );
    }

    /// The license key travels to the license server, so plain http is taken for its address only
    /// in a development or test environment, as Node's `resolveEnterpriseLicenseServerUrl` took
    /// it: in production an http address - or another scheme, or one that does not parse - is
    /// set aside for the default, and so is an http address given for the validation or the
    /// seat report alone.
    #[tokio::test]
    async fn the_license_key_goes_to_an_https_server_outside_development_and_test() {
        const SERVER: &str = "ENTERPRISE_LICENSE_SERVER_URL";
        let server = |pairs: &[(&str, &str)]| {
            resolve_enterprise_license_server_url(&EnvSource::from_pairs(pairs.iter().copied()))
        };
        assert_eq!(server(&[]), DEFAULT_ENTERPRISE_LICENSE_SERVER_URL);
        assert_eq!(
            server(&[(SERVER, " / ")]),
            DEFAULT_ENTERPRISE_LICENSE_SERVER_URL
        );
        assert_eq!(
            server(&[(SERVER, " https://lic.example.com// ")]),
            "https://lic.example.com"
        );
        assert_eq!(
            server(&[(SERVER, "http://lic.example.com")]),
            DEFAULT_ENTERPRISE_LICENSE_SERVER_URL
        );
        assert_eq!(
            server(&[
                (SERVER, "HTTP://lic.example.com"),
                ("ENVIRONMENT", "production")
            ]),
            DEFAULT_ENTERPRISE_LICENSE_SERVER_URL
        );
        for environment in ["development", "test"] {
            assert_eq!(
                server(&[
                    (SERVER, "http://lic.example.com/"),
                    ("ENVIRONMENT", environment)
                ]),
                "http://lic.example.com"
            );
        }
        assert_eq!(
            server(&[(SERVER, "ftp://lic.example.com")]),
            DEFAULT_ENTERPRISE_LICENSE_SERVER_URL
        );
        assert_eq!(
            server(&[(SERVER, "https://lic example.com")]),
            DEFAULT_ENTERPRISE_LICENSE_SERVER_URL
        );

        // The seat report goes where the server is, unless an https address is given for it.
        let report = |pairs: &[(&str, &str)]| {
            resolve_report_user_count_url(&EnvSource::from_pairs(pairs.iter().copied()))
        };
        assert_eq!(
            report(&[(SERVER, "http://lic.example.com")]).as_deref(),
            Some("https://oneuptime.com/api/enterprise-license/report-user-count")
        );
        assert_eq!(
            report(&[(
                "ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL",
                "http://seats.example.com/report"
            )])
            .as_deref(),
            Some("https://oneuptime.com/api/enterprise-license/report-user-count")
        );
        assert_eq!(
            report(&[
                (
                    "ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL",
                    "http://seats.example.com/report"
                ),
                ("ENVIRONMENT", "test"),
            ])
            .as_deref(),
            Some("http://seats.example.com/report")
        );

        // So does the validation.
        let validation = |pairs: &[(&str, &str)]| {
            let store = PgLicenseStore::new(
                sqlx::postgres::PgPoolOptions::new()
                    .connect_lazy_with(sqlx::postgres::PgConnectOptions::new()),
            );
            store.configure_from_env(&EnvSource::from_pairs(pairs.iter().copied()));
            store.validation_url()
        };
        assert_eq!(
            validation(&[(SERVER, "http://lic.example.com")]),
            "https://oneuptime.com/api/enterprise-license/validate"
        );
        assert_eq!(
            validation(&[(
                "ENTERPRISE_LICENSE_VALIDATION_URL",
                "http://lic.example.com/validate"
            )]),
            "https://oneuptime.com/api/enterprise-license/validate"
        );
        assert_eq!(
            validation(&[(SERVER, "https://lic.example.com/")]),
            "https://lic.example.com/api/enterprise-license/validate"
        );
    }

    #[test]
    fn delivery_classification_and_node_contract_payloads() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(classify_delivery_status(0, 0), DELIVERY_NO_RECIPIENTS);
        assert_eq!(classify_delivery_status(2, 2), DELIVERY_SENT);
        assert_eq!(classify_delivery_status(1, 2), DELIVERY_PARTLY_SENT);
        assert_eq!(classify_delivery_status(0, 2), DELIVERY_FAILED);

        let now = Utc::now();
        let rec = PgEnterpriseLicense {
            id: Uuid::new_v4(),
            company_name: "Acme".to_string(),
            license_key: "abcd1234efgh5678".to_string(),
            expires_at: now + ChronoDuration::days(60),
            user_limit: Some(50),
            is_evaluation: false,
            can_be_white_labelled: true,
            email: Some("owner@acme.com".to_string()),
            other_contact_emails: Some("ops@acme.com, owner@acme.com".to_string()),
            current_user_count: Some(12),
            user_count_updated_at: Some(now - ChronoDuration::hours(1)),
            user_count_source: Some("Instance".to_string()),
            legacy_user_count: None,
            legacy_user_count_updated_at: None,
            customer_notified_expires_at: None,
        };
        assert_eq!(
            rec.contacts(),
            vec!["owner@acme.com".to_string(), "ops@acme.com".to_string()]
        );

        let inst = PgLicenseInstance {
            instance_id: "inst-1".to_string(),
            created_at: Some(now - ChronoDuration::days(1)),
            user_count: 5,
            user_email_hashes: BTreeSet::from([sha256_hex("a@acme.com")]),
            master_admin_emails: vec!["admin@acme.com".to_string()],
            last_reported_at: Some(now - ChronoDuration::minutes(30)),
            host: Some("oneuptime.acme.com".to_string()),
            oneuptime_version: Some("18.7.0".to_string()),
        };

        // Contract check: Node's LicenseClient.mapValidationResponse fields.
        let val_resp = build_validate_response_payload(
            &rec,
            Some(5),
            Some(now),
            std::slice::from_ref(&inst),
            Some("signed.jwt.tok"),
            now,
        );
        for required_key in [
            "companyName",
            "expiresAt",
            "licenseKey",
            "userLimit",
            "currentUserCount",
            "userCountUpdatedAt",
            "isEvaluationLicense",
            "instances",
            "token",
        ] {
            assert!(
                val_resp.get(required_key).is_some(),
                "validate response missing Node key {required_key}"
            );
        }

        let rep_resp = build_report_response_payload(
            &rec,
            5,
            std::slice::from_ref(&inst),
            Some("signed.jwt.tok"),
            now,
        );
        for required_key in [
            "companyName",
            "expiresAt",
            "licenseKey",
            "userLimit",
            "currentUserCount",
            "userCountUpdatedAt",
            "isEvaluationLicense",
            "instances",
            "token",
        ] {
            assert!(
                rep_resp.get(required_key).is_some(),
                "report-user-count response missing Node key {required_key}"
            );
        }

        // Contract check: Admin Dashboard active-usage (EnterpriseLicenseUsageSnapshot).
        let active = build_active_usage_payload(&rec, std::slice::from_ref(&inst), now);
        assert_eq!(active["activeInstanceIds"], serde_json::json!(["inst-1"]));
        assert_eq!(
            active["masterAdminEmails"],
            serde_json::json!(["admin@acme.com"])
        );
        assert_eq!(active["currentUserCount"], 5);

        // Contract check: parseLicensePageDetails required fields.
        let opened = PgOpenedLicensePage {
            link_id: Uuid::new_v4(),
            viewer_email: "owner@acme.com".to_string(),
            link_expires_at: now + ChronoDuration::days(14),
            license: rec.clone(),
        };
        let details = build_license_page_details_payload(
            &opened,
            std::slice::from_ref(&inst),
            &[("inst-offline-1".to_string(), now)],
            true,
            now,
        );
        for required_key in [
            "companyName",
            "maskedLicenseKey",
            "expiresAt",
            "graceEndsAt",
            "isEvaluation",
            "userLimit",
            "userCount",
            "installations",
            "canIssueOfflineTokens",
            "offlineInstallations",
            "offlineInstallationsLeft",
            "viewerEmail",
            "linkExpiresAt",
        ] {
            assert!(
                details.get(required_key).is_some(),
                "license page details missing required key {required_key}"
            );
        }
        assert_eq!(details["maskedLicenseKey"], "abcd••••5678");
        assert_eq!(details["offlineInstallationsLeft"], 9);

        // Unused-legacy coverage for active usage next_change branch + empty/duplicate contacts + blank admin emails.
        let mut blank_inst = inst.clone();
        blank_inst.master_admin_emails.push("   ".to_string());
        let active_with_blank = build_active_usage_payload(&rec, &[blank_inst], now);
        assert_eq!(
            active_with_blank["masterAdminEmails"],
            serde_json::json!(["admin@acme.com"])
        );

        let mut no_contacts = rec.clone();
        no_contacts.email = None;
        no_contacts.other_contact_emails = None;
        assert!(no_contacts.contacts().is_empty());
        let empty_active = build_active_usage_payload(&no_contacts, &[], now);
        assert!(empty_active["nextInstanceStatusChangeAt"].is_null());

        let mut expired_rec = rec.clone();
        expired_rec.expires_at = now - ChronoDuration::days(1);
        assert!(sign_pg_license_token(None, &expired_rec, None, now).is_none());
        assert!(sign_pg_license_token(None, &rec, None, now).is_none());
        let rng = aws_lc_rs::rand::SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)?;
        let kp = Ed25519KeyPair::from_pkcs8_maybe_unchecked(pkcs8.as_ref())?;
        assert!(sign_pg_license_token(Some(&kp), &rec, None, now).is_some());

        for (env_in, env_out) in [
            (
                LicenseEnvironment::Production,
                EnterpriseLicenseEnvironment::Production,
            ),
            (
                LicenseEnvironment::NonProduction,
                EnterpriseLicenseEnvironment::NonProduction,
            ),
        ] {
            let mut snap = classify_license(
                &LicenseInputs::default(),
                &crate::license::TrustedLicenseKeyRing::empty(),
                now,
            );
            snap.environment = Some(env_in);
            let mapped = to_app_license_snapshot(&snap, None);
            assert_eq!(mapped.environment, Some(env_out));
        }

        let mut legacy_rec = rec;
        legacy_rec.legacy_user_count = Some(3);
        legacy_rec.legacy_user_count_updated_at = Some(now - ChronoDuration::hours(2));
        let legacy_active = build_active_usage_payload(&legacy_rec, &[], now);
        assert_eq!(legacy_active["currentUserCount"], 3);
        assert!(legacy_active["nextInstanceStatusChangeAt"].is_string());
        Ok(())
    }
}
