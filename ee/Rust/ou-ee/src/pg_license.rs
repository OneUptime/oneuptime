//! PostgreSQL-backed Enterprise License store, HTTP routers, and worker helpers.
//!
//! Reads and writes Node's exact tables: `GlobalConfig`, `EnterpriseLicense`,
//! `EnterpriseLicenseInstance`, `EnterpriseLicenseActivity`,
//! `EnterpriseLicenseAccessLink`, and `User`.

use crate::license::{
    compute_effective_user_count, is_license_live, sanitize_master_admin_emails,
    sanitize_user_email_hashes, sha256_hex, EffectiveLicenseUsageInput, LicenseInputs,
    LicenseUserCountSource, ReportedInstanceUsage, MAX_INSTANCES_PER_LICENSE,
    MAX_SELF_SERVED_OFFLINE_INSTALLATIONS, TOO_MANY_INSTANCES,
};
use crate::license_hooks::parse_license_contacts;
use crate::pg_billing::BillingMailer;
use aws_lc_rs::signature::Ed25519KeyPair;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_app::keys::{encryption_secret, DEFAULT_ENCRYPTION_SECRET};
use ou_app::licensing::{
    CloudMarketplace, EnterpriseMarketplaceBillingState, LicenseResponseConfig,
    LicenseResponseSettings,
};
use ou_auth::crypto_tokens::generate_opaque_token;
use ou_base_api::session_token::is_valid_email;
use ou_config::EnvSource;
use parking_lot::RwLock;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Row as _};
use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

mod emails;
mod routes;
pub use emails::*;
use emails::{instances_to_usage_records, parse_configured_marketplace, row_to_license};
pub use routes::*;

/// Activity type recorded when an offline token is issued (`EnterpriseLicenseActivityType.OfflineTokenIssued`).
pub const ACTIVITY_OFFLINE_TOKEN_ISSUED: &str = "OfflineTokenIssued";

/// Activity type recorded when a license email is sent (`EnterpriseLicenseActivityType.LicenseEmail`).
pub const ACTIVITY_LICENSE_EMAIL: &str = "LicenseEmail";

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

/// Maximum character length of `EnterpriseLicenseInstance` short-text columns
/// (`instanceId`, `host`, `oneuptimeVersion`, matching `ColumnLength.ShortText`).
const MAX_SHORT_TEXT_CHARS: usize = 100;

/// Trims and caps a short-text string to [`MAX_SHORT_TEXT_CHARS`] Unicode scalar values.
fn cap_short_text(value: &str) -> String {
    value.trim().chars().take(MAX_SHORT_TEXT_CHARS).collect()
}

/// Trims and caps an optional short-text value, returning `None` when absent or blank
/// (`EnterpriseLicenseAPI.parseShortText`).
pub(in crate::pg_license) fn parse_short_text(value: Option<&str>) -> Option<String> {
    let capped = cap_short_text(value?);
    (!capped.is_empty()).then_some(capped)
}

fn is_valid_semver_identifiers(value: &str) -> bool {
    !value.is_empty()
        && value
            .split('.')
            .all(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

fn parse_version_part(part: &str) -> Option<u64> {
    if part.is_empty() || part.len() > 10 || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse::<u64>().ok()
}

/// Canonicalizes a reported OneUptime version string (`VersionUtil.canonicalize`):
/// trims, caps to 100 chars, strips one optional leading `v`/`V`, validates
/// `major.minor.patch[-prerelease][+build]`, drops build metadata, and returns
/// `None` for non-semver values such as `"unknown"`.
pub(in crate::pg_license) fn canonicalize_version(raw: &str) -> Option<String> {
    let trimmed = cap_short_text(raw);
    let rest = trimmed.strip_prefix(['v', 'V']).unwrap_or(&trimmed);
    let (before_build, build) = match rest.split_once('+') {
        Some((head, tail)) => (head, Some(tail)),
        None => (rest, None),
    };
    if build.is_some_and(|b| !is_valid_semver_identifiers(b)) {
        return None;
    }
    let (core, prerelease) = match before_build.split_once('-') {
        Some((head, tail)) => (head, Some(tail)),
        None => (before_build, None),
    };
    if prerelease.is_some_and(|p| !is_valid_semver_identifiers(p)) {
        return None;
    }
    let mut parts = core.split('.');
    let major = parse_version_part(parts.next()?)?;
    let minor = parse_version_part(parts.next()?)?;
    let patch = parse_version_part(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some(match prerelease {
        Some(pre) => format!("{major}.{minor}.{patch}-{pre}"),
        None => format!("{major}.{minor}.{patch}"),
    })
}

/// Outcome of a serialized `/enterprise-license/validate` check and instance registration.
pub(in crate::pg_license) enum ValidateLicenseOutcome {
    InvalidKey,
    Expired,
    TooManyInstances(&'static str),
    Valid {
        license: Box<PgEnterpriseLicense>,
        instances: Vec<PgLicenseInstance>,
        calculated_at: DateTime<Utc>,
    },
}

/// Outcome of a serialized `/enterprise-license/report-user-count` update and reconciliation.
pub(in crate::pg_license) enum ReportLicenseUsageOutcome {
    InvalidKey,
    TooManyInstances(&'static str),
    Recorded {
        license: Box<PgEnterpriseLicense>,
        aggregated: u64,
        instances: Vec<PgLicenseInstance>,
        reported_at: DateTime<Utc>,
    },
}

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
    /// Row `_id`.
    pub id: Uuid,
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
    /// Timestamp when usage was reported (`None` on `/validate`, `Some(now)` on `/report-user-count`).
    pub last_reported_at: Option<DateTime<Utc>>,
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
    pub(in crate::pg_license) pool: PgPool,
    pub(in crate::pg_license) env_cfg: Arc<RwLock<PgLicenseEnvConfig>>,
    pub(in crate::pg_license) marketplace_state:
        Arc<RwLock<Option<EnterpriseMarketplaceBillingState>>>,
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
    Uuid,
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
            cfg.public_url = format!("{}://{host}", env.http_protocol());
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

    fn decrypt_column(&self, stored: &str) -> Option<String> {
        let (secret, prev) = {
            let cfg = self.env_cfg.read();
            (
                cfg.encryption_secret.clone(),
                cfg.previous_encryption_secret.clone(),
            )
        };
        ou_crypto::read_stored_value(stored.trim(), &secret, prev.as_deref())
            .filter(|plain| !plain.is_empty())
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
            inputs.db_token = db_token.and_then(|raw| self.decrypt_column(&raw));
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
                key.and_then(|raw| self.decrypt_column(&raw)),
                tok.and_then(|raw| self.decrypt_column(&raw)),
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
                license_key: key.and_then(|raw| self.decrypt_column(&raw)),
                license_token: tok.and_then(|raw| self.decrypt_column(&raw)),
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
    #[cfg(any(test, feature = "testkit"))]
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
    #[cfg(any(test, feature = "testkit"))]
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
        list_instances_with(&self.pool, license_id).await
    }

    /// Upserts an `"EnterpriseLicenseInstance"` row, serialized per `license_id` and
    /// enforcing `MAX_INSTANCES_PER_LICENSE`.
    pub async fn upsert_instance(
        &self,
        input: &UpsertLicenseInstance<'_>,
    ) -> Result<Result<(), &'static str>, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let _ = lock_license_by_id_in_tx(&mut tx, input.license_id).await?;
        let outcome = upsert_instance_in_tx(&mut tx, input).await?;
        tx.commit().await?;
        Ok(outcome)
    }

    /// Serializes `/enterprise-license/validate` per license row (`FOR UPDATE`),
    /// registering the validating installation and reading the consistent instance list.
    pub(in crate::pg_license) async fn validate_license_and_upsert_instance(
        &self,
        license_key: &str,
        instance_id: Option<&str>,
        host: Option<&str>,
        version: Option<&str>,
    ) -> Result<ValidateLicenseOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let Some(rec) = lock_license_by_key_in_tx(&mut tx, license_key).await? else {
            return Ok(ValidateLicenseOutcome::InvalidKey);
        };
        let now = Utc::now();
        if !is_license_live(rec.expires_at, now) {
            return Ok(ValidateLicenseOutcome::Expired);
        }
        if let Some(inst_id) = instance_id {
            let upsert = UpsertLicenseInstance {
                license_id: rec.id,
                instance_id: inst_id,
                host,
                version,
                user_count: None,
                user_email_hashes: None,
                master_admin_emails: None,
                last_reported_at: None,
            };
            if let Err(msg) = upsert_instance_in_tx(&mut tx, &upsert).await? {
                return Ok(ValidateLicenseOutcome::TooManyInstances(msg));
            }
        }
        let instances = list_instances_with(&mut *tx, rec.id).await?;
        tx.commit().await?;
        Ok(ValidateLicenseOutcome::Valid {
            license: Box::new(rec),
            instances,
            calculated_at: now,
        })
    }

    /// Serializes `/enterprise-license/report-user-count` per license row (`FOR UPDATE`),
    /// recording either an installation report or a legacy heartbeat and reconciling
    /// `"EnterpriseLicense"."currentUserCount"` in the same transaction.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::pg_license) async fn report_license_usage(
        &self,
        license_key: &str,
        instance_id: Option<&str>,
        host: Option<&str>,
        version: Option<&str>,
        user_count: u64,
        user_email_hashes: &[String],
        master_admin_emails: &[String],
    ) -> Result<ReportLicenseUsageOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let Some(mut rec) = lock_license_by_key_in_tx(&mut tx, license_key).await? else {
            return Ok(ReportLicenseUsageOutcome::InvalidKey);
        };
        let now = Utc::now();
        if let Some(inst_id) = instance_id {
            let upsert = UpsertLicenseInstance {
                license_id: rec.id,
                instance_id: inst_id,
                host,
                version,
                user_count: Some(user_count),
                user_email_hashes: Some(user_email_hashes),
                master_admin_emails: Some(master_admin_emails),
                last_reported_at: Some(now),
            };
            if let Err(msg) = upsert_instance_in_tx(&mut tx, &upsert).await? {
                return Ok(ReportLicenseUsageOutcome::TooManyInstances(msg));
            }
        } else {
            record_legacy_user_count_with(&mut *tx, rec.id, user_count, now).await?;
            rec.legacy_user_count = Some(user_count);
            rec.legacy_user_count_updated_at = Some(now);
        }
        let instances = list_instances_with(&mut *tx, rec.id).await?;
        let aggregated =
            reconcile_license_usage_in_tx(&mut tx, &rec, &instances, now, true).await?;
        tx.commit().await?;
        Ok(ReportLicenseUsageOutcome::Recorded {
            license: Box::new(rec),
            aggregated,
            instances,
            reported_at: now,
        })
    }

    /// Records a legacy (no `instanceId`) user count heartbeat on `"EnterpriseLicense"`.
    pub async fn record_legacy_user_count(
        &self,
        license_id: Uuid,
        user_count: u64,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        record_legacy_user_count_with(&self.pool, license_id, user_count, now).await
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
        let mut tx = self.pool.begin().await?;
        let Some(rec) = lock_license_by_id_in_tx(&mut tx, license_id).await? else {
            return Ok(0);
        };
        let instances = list_instances_with(&mut *tx, license_id).await?;
        let effective =
            reconcile_license_usage_in_tx(&mut tx, &rec, &instances, now, stamp_updated_at).await?;
        tx.commit().await?;
        Ok(effective)
    }

    /// Adds what was done with a license to its history (`"EnterpriseLicenseActivity"`): for which
    /// installation, and by whom, where these are known.
    pub async fn record_activity(
        &self,
        license_id: Uuid,
        activity_type: &str,
        instance_id: Option<&str>,
        license_expires_at: Option<DateTime<Utc>>,
        actor_email: Option<&str>,
    ) -> Result<Uuid, sqlx::Error> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "EnterpriseLicenseActivity"
               (_id, version, "enterpriseLicenseId", "activityType",
                "instanceId", "licenseExpiresAt", "actorEmail", "createdByActorType")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'System')"#,
        )
        .bind(id)
        .bind(license_id)
        .bind(activity_type)
        .bind(instance_id)
        .bind(license_expires_at)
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

    /// Atomically opens an access link while locking the parent `"EnterpriseLicense"` row
    /// (`FOR UPDATE OF l`), checks the self-served offline-installation cap
    /// (`MAX_SELF_SERVED_OFFLINE_INSTALLATIONS`), verifies signing availability and license expiry,
    /// and records `"EnterpriseLicenseActivity"` before committing so concurrent requests cannot
    /// race past the 10-installation cap.
    pub async fn reserve_offline_token_by_link_hash(
        &self,
        token_hash: &str,
        instance_id: &str,
        has_signing_key: bool,
        now: DateTime<Utc>,
    ) -> Result<ReserveOfflineTokenOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let Some(opened) = open_access_link_by_hash_with(&mut tx, token_hash, now, true).await?
        else {
            return Ok(ReserveOfflineTokenOutcome::NotFound);
        };
        let rec = opened.license;
        let installations: BTreeSet<String> = sqlx::query_scalar(
            r#"SELECT DISTINCT "instanceId"
               FROM "EnterpriseLicenseActivity"
               WHERE "enterpriseLicenseId" = $1
                 AND "activityType" = $2
                 AND "instanceId" IS NOT NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(rec.id)
        .bind(ACTIVITY_OFFLINE_TOKEN_ISSUED)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();
        if !installations.contains(instance_id)
            && installations.len() >= MAX_SELF_SERVED_OFFLINE_INSTALLATIONS
        {
            return Ok(ReserveOfflineTokenOutcome::LimitReached(
                installations.len(),
            ));
        }
        if !has_signing_key {
            return Ok(ReserveOfflineTokenOutcome::Unavailable);
        }
        if !is_license_live(rec.expires_at, now) {
            return Ok(ReserveOfflineTokenOutcome::Expired);
        }
        sqlx::query(
            r#"INSERT INTO "EnterpriseLicenseActivity"
               (_id, version, "enterpriseLicenseId", "activityType",
                "instanceId", "licenseExpiresAt", "actorEmail", "createdByActorType")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'System')"#,
        )
        .bind(Uuid::new_v4())
        .bind(rec.id)
        .bind(ACTIVITY_OFFLINE_TOKEN_ISSUED)
        .bind(instance_id)
        .bind(rec.expires_at)
        .bind(&opened.viewer_email)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(ReserveOfflineTokenOutcome::Reserved(Box::new(rec)))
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
               (_id, version, "enterpriseLicenseId", email, "tokenHash", "expiresAt",
                   "createdByActorType")
               VALUES ($1, 1, $2, $3, $4, $5, 'System')"#,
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
        let mut conn = self.pool.acquire().await?;
        open_access_link_by_hash_with(&mut conn, token_hash, now, false).await
    }

    /// Finds the active `"EnterpriseLicense"` matching an unrevoked, unexpired portal access link hash.
    #[cfg(any(test, feature = "testkit"))]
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
}

/// Outcome of atomically reserving an offline license token installation slot.
#[derive(Debug)]
pub enum ReserveOfflineTokenOutcome {
    /// Access link or parent license not found / no longer valid.
    NotFound,
    /// License already reached the self-served offline installation limit.
    LimitReached(usize),
    /// Server does not have an Ed25519 offline signing key configured.
    Unavailable,
    /// License has already expired.
    Expired,
    /// Reservation committed; caller may sign and return the offline token for this license.
    Reserved(Box<PgEnterpriseLicense>),
}

async fn open_access_link_by_hash_with(
    conn: &mut PgConnection,
    token_hash: &str,
    now: DateTime<Utc>,
    lock_license: bool,
) -> Result<Option<PgOpenedLicensePage>, sqlx::Error> {
    let lock_clause = if lock_license { " FOR UPDATE OF l" } else { "" };
    let sql = format!(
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
           LIMIT 1{lock_clause}"#,
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(token_hash)
        .bind(now)
        .fetch_optional(&mut *conn)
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
    if !contacts.iter().any(|c| c == &normalized_viewer) {
        return Ok(None);
    }
    sqlx::query(
        r#"UPDATE "EnterpriseLicenseAccessLink"
           SET "lastUsedAt" = $2, "updatedAt" = NOW()
           WHERE _id = $1"#,
    )
    .bind(link_id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(Some(PgOpenedLicensePage {
        link_id,
        viewer_email: normalized_viewer,
        link_expires_at,
        license,
    }))
}

async fn lock_license_by_id_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    license_id: Uuid,
) -> Result<Option<PgEnterpriseLicense>, sqlx::Error> {
    let row: Option<EnterpriseLicenseRow> = sqlx::query_as(
        r#"SELECT _id, "companyName", "licenseKey", "expiresAt", "userLimit",
                  "isEvaluationLicense", "canBeWhiteLabelled", email, "otherContactEmails",
                  "currentUserCount", "userCountUpdatedAt", "userCountSource",
                  "legacyUserCount", "legacyUserCountUpdatedAt", "customerNotifiedExpiresAt"
           FROM "EnterpriseLicense"
           WHERE _id = $1 AND "deletedAt" IS NULL
           FOR UPDATE"#,
    )
    .bind(license_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.map(row_to_license))
}

async fn lock_license_by_key_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    license_key: &str,
) -> Result<Option<PgEnterpriseLicense>, sqlx::Error> {
    let row: Option<EnterpriseLicenseRow> = sqlx::query_as(
        r#"SELECT _id, "companyName", "licenseKey", "expiresAt", "userLimit",
                  "isEvaluationLicense", "canBeWhiteLabelled", email, "otherContactEmails",
                  "currentUserCount", "userCountUpdatedAt", "userCountSource",
                  "legacyUserCount", "legacyUserCountUpdatedAt", "customerNotifiedExpiresAt"
           FROM "EnterpriseLicense"
           WHERE "licenseKey" = $1 AND "deletedAt" IS NULL
           LIMIT 1
           FOR UPDATE"#,
    )
    .bind(license_key)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.map(row_to_license))
}

async fn list_instances_with<'e, E>(
    executor: E,
    license_id: Uuid,
) -> Result<Vec<PgLicenseInstance>, sqlx::Error>
where
    E: sqlx::PgExecutor<'e>,
{
    let rows: Vec<LicenseInstanceRow> = sqlx::query_as(
        r#"SELECT _id, "instanceId", "createdAt", "userCount", "userEmailHashes",
                  "masterAdminEmails", "lastReportedAt", host, "oneuptimeVersion"
           FROM "EnterpriseLicenseInstance"
           WHERE "enterpriseLicenseId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC"#,
    )
    .bind(license_id)
    .fetch_all(executor)
    .await?;

    Ok(rows
        .into_iter()
        .map(
            |(
                id,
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
                    id,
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

async fn upsert_instance_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    input: &UpsertLicenseInstance<'_>,
) -> Result<Result<(), &'static str>, sqlx::Error> {
    let instance_id = cap_short_text(input.instance_id);
    let host = parse_short_text(input.host);
    let update_version = input.version.is_some();
    let version = input.version.and_then(canonicalize_version);

    let existing_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT _id FROM "EnterpriseLicenseInstance"
           WHERE "enterpriseLicenseId" = $1 AND "instanceId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(input.license_id)
    .bind(&instance_id)
    .fetch_optional(&mut **tx)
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
                   "oneuptimeVersion" = CASE WHEN $8 THEN $3 ELSE "oneuptimeVersion" END,
                   "userCount" = COALESCE($4, "userCount"),
                   "userEmailHashes" = COALESCE($5, "userEmailHashes"),
                   "masterAdminEmails" = COALESCE($6, "masterAdminEmails"),
                   "lastReportedAt" = COALESCE($7, "lastReportedAt"),
                   "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(row_id)
        .bind(&host)
        .bind(&version)
        .bind(user_count_i32)
        .bind(hashes_json)
        .bind(admins_json)
        .bind(input.last_reported_at)
        .bind(update_version)
        .execute(&mut **tx)
        .await?;
        return Ok(Ok(()));
    }

    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "EnterpriseLicenseInstance"
           WHERE "enterpriseLicenseId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(input.license_id)
    .fetch_one(&mut **tx)
    .await?;

    if usize::try_from(count).unwrap_or(usize::MAX) >= MAX_INSTANCES_PER_LICENSE {
        return Ok(Err(TOO_MANY_INSTANCES));
    }

    sqlx::query(
        r#"INSERT INTO "EnterpriseLicenseInstance"
           (_id, version, "enterpriseLicenseId", "instanceId", host,
            "userCount", "userEmailHashes", "lastReportedAt",
            "masterAdminEmails", "oneuptimeVersion", "createdByActorType")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, 'System')"#,
    )
    .bind(Uuid::new_v4())
    .bind(input.license_id)
    .bind(&instance_id)
    .bind(&host)
    .bind(user_count_i32)
    .bind(hashes_json)
    .bind(input.last_reported_at)
    .bind(admins_json)
    .bind(&version)
    .execute(&mut **tx)
    .await?;
    Ok(Ok(()))
}

async fn record_legacy_user_count_with<'e, E>(
    executor: E,
    license_id: Uuid,
    user_count: u64,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error>
where
    E: sqlx::PgExecutor<'e>,
{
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
    .execute(executor)
    .await?;
    Ok(())
}

async fn reconcile_license_usage_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    rec: &PgEnterpriseLicense,
    instances: &[PgLicenseInstance],
    now: DateTime<Utc>,
    stamp_updated_at: bool,
) -> Result<u64, sqlx::Error> {
    let usage_records = instances_to_usage_records(instances);
    let (effective_count, source) = compute_effective_user_count(&EffectiveLicenseUsageInput {
        instances: &usage_records,
        stored_user_count: rec.current_user_count,
        stored_user_count_updated_at: rec.user_count_updated_at,
        stored_user_count_source: LicenseUserCountSource::parse(rec.user_count_source.as_deref()),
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
        .bind(rec.id)
        .bind(count_i32)
        .bind(now)
        .bind(source_str)
        .execute(&mut **tx)
        .await?;
    } else {
        sqlx::query(
            r#"UPDATE "EnterpriseLicense"
               SET "currentUserCount" = $2,
                   "userCountSource" = $3,
                   "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(rec.id)
        .bind(count_i32)
        .bind(source_str)
        .execute(&mut **tx)
        .await?;
    }
    Ok(effective_count.unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::license::{classify_license, LicenseEnvironment};
    use aws_lc_rs::signature::Ed25519KeyPair;
    use ou_app::licensing::EnterpriseLicenseEnvironment;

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

    /// The links of license emails start with the address people reach the server at: `https`
    /// where `HTTP_PROTOCOL` says exactly that, else `http` (#17390).
    #[tokio::test]
    async fn a_license_email_links_to_where_people_reach_the_server() {
        for (protocol, link) in [
            (None, "http://oneuptime.example.com"),
            (Some(""), "http://oneuptime.example.com"),
            (Some("http"), "http://oneuptime.example.com"),
            (Some("https"), "https://oneuptime.example.com"),
            (Some("HTTPS"), "http://oneuptime.example.com"),
        ] {
            let mut env = EnvSource::from_pairs([("HOST", "oneuptime.example.com")]);
            if let Some(protocol) = protocol {
                env.set("HTTP_PROTOCOL", protocol);
            }
            let store = PgLicenseStore::new(
                sqlx::postgres::PgPoolOptions::new()
                    .connect_lazy_with(sqlx::postgres::PgConnectOptions::new()),
            );
            store.configure_from_env(&env);
            assert_eq!(store.configured_mailer_and_url().1, link, "{protocol:?}");
        }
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
            id: Uuid::new_v4(),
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
        assert_eq!(
            active["activeInstanceIds"],
            serde_json::json!([inst.id.to_string()])
        );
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

    #[test]
    fn short_text_and_version_parsers_match_node_contract() {
        assert_eq!(parse_short_text(None), None);
        assert_eq!(parse_short_text(Some("   \t\n  ")), None);
        assert_eq!(
            parse_short_text(Some("  acme.test  ")).as_deref(),
            Some("acme.test")
        );
        let wide = format!("  {}  ", "é".repeat(120));
        let capped = parse_short_text(Some(&wide)).unwrap_or_default();
        assert_eq!(capped.chars().count(), MAX_SHORT_TEXT_CHARS);
        assert!(capped.chars().all(|c| c == 'é'));

        assert_eq!(canonicalize_version("18.7.0").as_deref(), Some("18.7.0"));
        assert_eq!(
            canonicalize_version("  v18.7.0  ").as_deref(),
            Some("18.7.0")
        );
        assert_eq!(canonicalize_version("V01.02.03").as_deref(), Some("1.2.3"));
        assert_eq!(
            canonicalize_version("v18.8.0-rc.1+sha.deadbeef").as_deref(),
            Some("18.8.0-rc.1")
        );
        assert_eq!(
            canonicalize_version("18.8.0+build.42").as_deref(),
            Some("18.8.0")
        );
        for invalid in [
            "",
            "   ",
            "unknown",
            "vv1.2.3",
            "1.2",
            "1.2.3.4",
            "12345678901.0.0",
            "1.2.3-",
            "1.2.3-rc..1",
            "1.2.3+",
            "1.2.3+bad+meta",
            "1.2.3-bad_char",
        ] {
            assert_eq!(
                canonicalize_version(invalid),
                None,
                "expected None for {invalid:?}"
            );
        }
    }
}
