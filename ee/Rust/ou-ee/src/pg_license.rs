//! PostgreSQL-backed Enterprise License store, HTTP routers, and worker helpers.
//!
//! Reads and writes Node's exact tables: `GlobalConfig`, `EnterpriseLicense`,
//! `EnterpriseLicenseInstance`, `EnterpriseLicenseActivity`,
//! `EnterpriseLicenseAccessLink`, and `User`.

use crate::caller::{thrown, with_callers, Caller, EeAuth};
use crate::license::{
    is_license_live, license_server_rate_refusal, no_store_json, parse_instance_id,
    sign_license_token, ClientPeer, LicenseEnvironment, LicenseInputs, LicenseInputsLoader,
    LicenseProvider, LicenseServerRateLimitBucket, LicenseServerRateLimiter, LicenseTokenClaims,
    LICENSE_TOKEN_AUDIENCE, LICENSE_TOKEN_ISSUER, MAX_INSTANCES_PER_LICENSE,
    MAX_SELF_SERVED_OFFLINE_INSTALLATIONS, OFFLINE_TOKEN_EXPIRED_ERROR,
    OFFLINE_TOKEN_UNAVAILABLE_ERROR, TOO_MANY_INSTANCES,
};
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
use ou_config::EnvSource;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// Activity type recorded when an offline token is issued.
pub const ACTIVITY_OFFLINE_TOKEN_ISSUED: &str = "OfflineTokenIssued";

/// Activity type recorded when a license email is sent.
pub const ACTIVITY_LICENSE_EMAIL_SENT: &str = "LicenseEmailSent";

/// Activity type recorded when an expiry reminder is sent.
pub const ACTIVITY_EXPIRY_REMINDER: &str = "ExpiryReminder";

/// Parses an Ed25519 PKCS#8 private key from PEM or raw base64 DER
/// (`ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY`).
pub fn parse_ed25519_signing_key_pem(raw: &str) -> Option<Ed25519KeyPair> {
    let b64: String = raw
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("-----"))
        .collect();
    let der = BASE64_STD.decode(b64.as_bytes()).ok()?;
    Ed25519KeyPair::from_pkcs8_maybe_unchecked(&der).ok()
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
    /// `"currentUserCount"`.
    pub current_user_count: Option<u64>,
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
    /// `"userCount"`.
    pub user_count: u64,
    /// `"userEmailHashes"`.
    pub user_email_hashes: BTreeSet<String>,
    /// `"lastReportedAt"`.
    pub last_reported_at: Option<DateTime<Utc>>,
    /// `"host"`.
    pub host: Option<String>,
    /// `"oneuptimeVersion"`.
    pub oneuptime_version: Option<String>,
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
    /// Evaluation flag.
    pub is_evaluation: Option<bool>,
    /// Aggregated user count across instances.
    pub current_user_count: Option<i32>,
    /// Timestamp when count was updated.
    pub user_count_updated_at: Option<DateTime<Utc>>,
}

#[derive(Default)]
struct PgLicenseEnvConfig {
    token_file_path: Option<String>,
    env_token: Option<String>,
    accept_unverified_legacy: bool,
    is_billing_enabled: bool,
}

/// PostgreSQL store for both self-hosted License Client (`GlobalConfig`)
/// and Cloud License Server (`EnterpriseLicense*`) tables.
#[derive(Clone)]
pub struct PgLicenseStore {
    pool: PgPool,
    env_cfg: Arc<RwLock<PgLicenseEnvConfig>>,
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
    Option<i32>,
);

type LicenseInstanceRow = (
    String,
    Option<i32>,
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
            false,
            true,
            &mut Vec::new(),
        );
        cfg.is_billing_enabled = env.parse_switch("BILLING_ENABLED", false, true, &mut Vec::new());
    }

    /// Returns whether billing/Cloud mode is currently configured on this store.
    pub fn is_billing_enabled(&self) -> bool {
        self.env_cfg.read().is_billing_enabled
    }

    /// Reads the singleton `"GlobalConfig"` license columns, stamping
    /// `"enterpriseEditionFirstSeenAt"` once when missing.
    pub async fn load_license_inputs_at(
        &self,
        now: DateTime<Utc>,
    ) -> Result<LicenseInputs, sqlx::Error> {
        let row: Option<GlobalConfigLicenseRow> = sqlx::query_as(
            r#"SELECT "instanceId", "enterpriseLicenseToken", "enterpriseLicenseExpiresAt",
                      "enterpriseCompanyName", "enterpriseLicenseUserLimit",
                      "enterpriseLicenseIsEvaluation", "enterpriseEditionFirstSeenAt",
                      "enterpriseLicenseKey"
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

        if let Some((
            instance_id,
            db_token,
            legacy_exp,
            company_name,
            user_limit,
            is_eval,
            first_seen,
            _license_key,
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
            inputs.db_token = db_token;
            inputs.db_legacy_expires_at = legacy_exp;
            inputs.db_legacy_company_name = company_name;
            inputs.db_legacy_user_limit = user_limit.and_then(|n| u64::try_from(n).ok());
            inputs.db_legacy_is_evaluation = is_eval.unwrap_or(false);
            inputs.enterprise_edition_first_seen_at = stamped_first_seen;
        }
        Ok(inputs)
    }

    /// Reads `(instanceId, enterpriseLicenseKey, enterpriseLicenseToken)` from `"GlobalConfig"`.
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
        Ok(row.unwrap_or((None, None, None)))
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

    /// Stores a self-hosted online license key on `"GlobalConfig"`, clearing any offline token.
    pub async fn set_client_license_key(&self, license_key: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "enterpriseLicenseKey" = $2,
                   "enterpriseLicenseToken" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(Uuid::nil())
        .bind(license_key.trim())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Stores a self-hosted offline license token on `"GlobalConfig"`, clearing any online key.
    pub async fn set_client_license_token(&self, license_token: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "enterpriseLicenseToken" = $2,
                   "enterpriseLicenseKey" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(Uuid::nil())
        .bind(license_token.trim())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Applies non-None synced license terms from a report-user-count response to `"GlobalConfig"`.
    pub async fn apply_client_sync(&self, update: &LicenseSyncUpdate) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "enterpriseLicenseToken" = COALESCE($2, "enterpriseLicenseToken"),
                   "enterpriseLicenseExpiresAt" = COALESCE($3, "enterpriseLicenseExpiresAt"),
                   "enterpriseCompanyName" = COALESCE($4, "enterpriseCompanyName"),
                   "enterpriseLicenseUserLimit" = COALESCE($5, "enterpriseLicenseUserLimit"),
                   "enterpriseLicenseIsEvaluation" = COALESCE($6, "enterpriseLicenseIsEvaluation"),
                   "enterpriseLicenseCurrentUserCount" = COALESCE($7, "enterpriseLicenseCurrentUserCount"),
                   "enterpriseLicenseUserCountUpdatedAt" = COALESCE($8, "enterpriseLicenseUserCountUpdatedAt"),
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(Uuid::nil())
        .bind(&update.license_token)
        .bind(update.expires_at)
        .bind(&update.company_name)
        .bind(update.user_limit)
        .bind(update.is_evaluation)
        .bind(update.current_user_count)
        .bind(update.user_count_updated_at)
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
                      "isEvaluationLicense", "canBeWhiteLabelled", email, "currentUserCount"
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
                      "isEvaluationLicense", "canBeWhiteLabelled", email, "currentUserCount"
               FROM "EnterpriseLicense"
               WHERE "licenseKey" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(license_key)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(row_to_license))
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
            r#"SELECT "instanceId", "userCount", "userEmailHashes", "lastReportedAt",
                      host, "oneuptimeVersion"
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
                |(instance_id, user_count, hashes_json, last_reported_at, host, version)| {
                    let hashes = hashes_json
                        .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
                        .unwrap_or_default()
                        .into_iter()
                        .collect();
                    PgLicenseInstance {
                        instance_id,
                        user_count: user_count.and_then(|n| u64::try_from(n).ok()).unwrap_or(0),
                        user_email_hashes: hashes,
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
        let hashes_json = input.user_email_hashes.map(|v| serde_json::json!(v));
        let admins_json = input.master_admin_emails.map(|v| serde_json::json!(v));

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

    /// Recomputes and updates `"EnterpriseLicense"."currentUserCount"` from its instances.
    pub async fn reconcile_license_usage(
        &self,
        license_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        let instances = self.list_instances(license_id).await?;
        let aggregated = compute_aggregated_users(&instances);
        let source = if instances.iter().any(|i| !i.user_email_hashes.is_empty()) {
            "email-hashes"
        } else {
            "user-count"
        };
        sqlx::query(
            r#"UPDATE "EnterpriseLicense"
               SET "currentUserCount" = $2,
                   "userCountUpdatedAt" = $3,
                   "userCountSource" = $4,
                   "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(license_id)
        .bind(i32::try_from(aggregated).unwrap_or(i32::MAX))
        .bind(now)
        .bind(source)
        .execute(&self.pool)
        .await?;
        Ok(aggregated)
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
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "EnterpriseLicenseActivity"
               (_id, version, "enterpriseLicenseId", "activityType",
                "instanceId", "deliveryStatus", "licenseExpiresAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
        )
        .bind(id)
        .bind(license_id)
        .bind(activity_type)
        .bind(instance_id)
        .bind(delivery_status)
        .bind(license_expires_at)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Lists distinct installation IDs that already received an offline token for `license_id`.
    pub async fn list_offline_token_installations(
        &self,
        license_id: Uuid,
    ) -> Result<BTreeSet<String>, sqlx::Error> {
        let rows: Vec<String> = sqlx::query_scalar(
            r#"SELECT DISTINCT "instanceId"
               FROM "EnterpriseLicenseActivity"
               WHERE "enterpriseLicenseId" = $1
                 AND "activityType" = $2
                 AND "instanceId" IS NOT NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(license_id)
        .bind(ACTIVITY_OFFLINE_TOKEN_ISSUED)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().collect())
    }

    /// Finds the active `"EnterpriseLicense"` matching an unrevoked, unexpired portal access link hash.
    pub async fn find_license_by_access_link_hash(
        &self,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<PgEnterpriseLicense>, sqlx::Error> {
        let row: Option<EnterpriseLicenseRow> = sqlx::query_as(
            r#"SELECT l._id, l."companyName", l."licenseKey", l."expiresAt", l."userLimit",
                      l."isEvaluationLicense", l."canBeWhiteLabelled", l.email, l."currentUserCount"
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
        Ok(row.map(row_to_license))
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

    /// Processes all `"EnterpriseLicense"` rows with `"isLicenseEmailPending" = true`.
    pub async fn process_pending_customer_emails(
        &self,
        now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        let rows: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
            r#"SELECT _id, "expiresAt" FROM "EnterpriseLicense"
               WHERE "isLicenseEmailPending" = true AND "deletedAt" IS NULL"#,
        )
        .fetch_all(&self.pool)
        .await?;

        let mut processed = 0u64;
        for (id, expires_at) in rows {
            self.record_activity(
                id,
                ACTIVITY_LICENSE_EMAIL_SENT,
                None,
                Some("sent"),
                Some(expires_at),
            )
            .await?;
            sqlx::query(
                r#"UPDATE "EnterpriseLicense"
                   SET "isLicenseEmailPending" = false,
                       "customerNotifiedExpiresAt" = $2,
                       "updatedAt" = NOW()
                   WHERE _id = $1"#,
            )
            .bind(id)
            .bind(now)
            .execute(&self.pool)
            .await?;
            processed += 1;
        }
        Ok(processed)
    }

    /// Records expiry reminders for licenses expiring within 30 days not yet notified.
    pub async fn process_expiry_reminders(&self, now: DateTime<Utc>) -> Result<u64, sqlx::Error> {
        let horizon = now + ChronoDuration::days(30);
        let rows: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
            r#"SELECT _id, "expiresAt" FROM "EnterpriseLicense"
               WHERE "deletedAt" IS NULL
                 AND "expiresAt" > $1
                 AND "expiresAt" <= $2
                 AND ("customerNotifiedExpiresAt" IS NULL OR "customerNotifiedExpiresAt" < "expiresAt")"#,
        )
        .bind(now)
        .bind(horizon)
        .fetch_all(&self.pool)
        .await?;

        let mut processed = 0u64;
        for (id, expires_at) in rows {
            self.record_activity(
                id,
                ACTIVITY_EXPIRY_REMINDER,
                None,
                Some("sent"),
                Some(expires_at),
            )
            .await?;
            sqlx::query(
                r#"UPDATE "EnterpriseLicense"
                   SET "customerNotifiedExpiresAt" = $2, "updatedAt" = NOW()
                   WHERE _id = $1"#,
            )
            .bind(id)
            .bind(expires_at)
            .execute(&self.pool)
            .await?;
            processed += 1;
        }
        Ok(processed)
    }
}

#[async_trait]
impl LicenseInputsLoader for PgLicenseStore {
    async fn load_inputs(&self) -> Result<LicenseInputs, String> {
        self.load_license_inputs_at(Utc::now())
            .await
            .map_err(|err| err.to_string())
    }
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
        current_user_count: row.8.and_then(|n| u64::try_from(n).ok()),
    }
}

fn compute_aggregated_users(instances: &[PgLicenseInstance]) -> u64 {
    let mut distinct = BTreeSet::new();
    for inst in instances {
        for hash in &inst.user_email_hashes {
            distinct.insert(hash.as_str());
        }
    }
    if distinct.is_empty() {
        instances.iter().map(|i| i.user_count).sum()
    } else {
        distinct.len() as u64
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

fn sign_pg_license_token(
    signing_key: Option<&Ed25519KeyPair>,
    rec: &PgEnterpriseLicense,
    instance_id: Option<String>,
    now: DateTime<Utc>,
) -> Option<String> {
    let kp = signing_key.filter(|_| is_license_live(rec.expires_at, now))?;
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
    let key = body
        .license_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let tok = body
        .license_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let write_res = match (key, tok) {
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
        (Some(k), None) => state.store.set_client_license_key(k).await,
        (None, Some(t)) => state.store.set_client_license_token(t).await,
    };
    if let Err(err) = write_res {
        return pg_error_response(err);
    }
    state.provider.invalidate();
    let snap = state.provider.get_snapshot(Utc::now()).await;
    (StatusCode::OK, Json(serde_json::json!({ "license": snap }))).into_response()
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
    state.provider.invalidate();
    let snap = state.provider.get_snapshot(Utc::now()).await;
    (StatusCode::OK, Json(serde_json::json!({ "license": snap }))).into_response()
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
    let aggregated = compute_aggregated_users(&instances);
    let instances_out: Vec<serde_json::Value> = instances
        .iter()
        .map(|inst| {
            serde_json::json!({
                "instanceId": inst.instance_id,
                "userCount": inst.user_count,
                "isCountedTowardsUsage": true,
                "lastSeenAt": inst.last_reported_at,
                "host": inst.host,
                "version": inst.oneuptime_version,
            })
        })
        .collect();
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "licenseId": rec.id.to_string(),
            "aggregatedUserCount": aggregated,
            "instances": instances_out,
        })),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ValidateBody {
    #[serde(default)]
    license_key: String,
    instance_id: String,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    version: Option<String>,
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
    let upsert = UpsertLicenseInstance {
        license_id: rec.id,
        instance_id: &body.instance_id,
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
    let token = sign_pg_license_token(
        state.signing_key.as_deref(),
        &rec,
        Some(body.instance_id),
        now,
    );
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "valid": true,
            "companyName": rec.company_name,
            "userLimit": rec.user_limit,
            "isEvaluation": rec.is_evaluation,
            "features": ["*"],
            "expiresAt": rec.expires_at,
            "licenseToken": token,
        })),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReportBody {
    #[serde(default)]
    license_key: String,
    instance_id: String,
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
    let upsert = UpsertLicenseInstance {
        license_id: rec.id,
        instance_id: &body.instance_id,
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
    let aggregated = state
        .store
        .reconcile_license_usage(rec.id, now)
        .await
        .map_err(pg_error_response)?;
    let token = sign_pg_license_token(
        state.signing_key.as_deref(),
        &rec,
        Some(body.instance_id),
        now,
    );
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "aggregatedUserCount": aggregated,
            "companyName": rec.company_name,
            "userLimit": rec.user_limit,
            "isEvaluation": rec.is_evaluation,
            "expiresAt": rec.expires_at,
            "licenseToken": token,
        })),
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
    let (_kid, token) = sign_license_token(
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
    Ok(no_store_json(
        StatusCode::OK,
        serde_json::json!({ "licenseToken": token }),
    ))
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
    if !state
        .store
        .mark_email_pending(license_id)
        .await
        .map_err(pg_error_response)?
    {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    state
        .store
        .record_activity(
            license_id,
            ACTIVITY_LICENSE_EMAIL_SENT,
            None,
            Some("queued"),
            None,
        )
        .await
        .map_err(pg_error_response)?;
    Ok((StatusCode::OK, Json(serde_json::json!({ "sent": true }))).into_response())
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
}

async fn pg_license_page_details(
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
    let hash = LicenseServerRateLimiter::hash_key(&body.token);
    let rec = match state
        .store
        .find_license_by_access_link_hash(&hash, Utc::now())
        .await
    {
        Ok(Some(rec)) => rec,
        Ok(None) => {
            return no_store_json(
                StatusCode::NOT_FOUND,
                serde_json::json!({"error": "Not found"}),
            );
        }
        Err(err) => return pg_error_response(err),
    };
    no_store_json(
        StatusCode::OK,
        serde_json::json!({
            "companyName": rec.company_name,
            "userLimit": rec.user_limit,
            "isEvaluation": rec.is_evaluation,
            "features": ["*"],
            "expiresAt": rec.expires_at,
        }),
    )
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
    let hash = LicenseServerRateLimiter::hash_key(&body.token);
    let rec = match state
        .store
        .find_license_by_access_link_hash(&hash, Utc::now())
        .await
    {
        Ok(Some(rec)) => rec,
        Ok(None) => {
            return no_store_json(
                StatusCode::NOT_FOUND,
                serde_json::json!({"error": "Not found"}),
            );
        }
        Err(err) => return pg_error_response(err),
    };
    no_store_json(
        StatusCode::OK,
        serde_json::json!({ "licenseKey": rec.license_key }),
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
    let hash = LicenseServerRateLimiter::hash_key(&body.token);
    let Some(rec) = state
        .store
        .find_license_by_access_link_hash(&hash, now)
        .await
        .map_err(pg_error_response)?
    else {
        return Ok(no_store_json(
            StatusCode::NOT_FOUND,
            serde_json::json!({"error": "Not found"}),
        ));
    };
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
        pg_license_claims(&rec, Some(inst_id.clone()), None, now),
    );
    state
        .store
        .record_activity(
            rec.id,
            ACTIVITY_OFFLINE_TOKEN_ISSUED,
            Some(&inst_id),
            None,
            Some(rec.expires_at),
        )
        .await
        .map_err(pg_error_response)?;
    Ok(no_store_json(
        StatusCode::OK,
        serde_json::json!({ "licenseToken": tok }),
    ))
}

#[derive(Deserialize)]
struct RequestLinkBody {
    #[allow(dead_code)]
    email: String,
}

async fn pg_license_page_request_link(
    State(state): State<Arc<PgLicenseApiState>>,
    headers: HeaderMap,
    ClientPeer(peer): ClientPeer,
    Json(_body): Json<RequestLinkBody>,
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

/// Executes the `EnterpriseLicense:ReportUserCount` job against PostgreSQL and
/// the configured license server URL (`ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL`).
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

    let Some(report_url) = env.get_non_empty("ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL") else {
        return Ok(ReportUserCountOutcome {
            reported: false,
            local_user_count,
            aggregated_user_count: None,
        });
    };

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(lic_err_str)?;
    let payload = serde_json::json!({
        "licenseKey": license_key,
        "userCount": local_user_count,
        "instanceId": instance_id.to_string(),
        "host": env.get_non_empty("HOST"),
        "version": env.get_non_empty("APP_VERSION"),
        "userEmailHashes": email_hashes,
        "masterAdminEmails": master_admin_emails,
    });
    let resp = client
        .post(&report_url)
        .header(header::CONTENT_TYPE, "application/json")
        .json(&payload)
        .send()
        .await
        .map_err(lic_err_str)?;
    if !resp.status().is_success() {
        return Err(format!("license server returned HTTP {}", resp.status()));
    }
    let body: serde_json::Value = resp.json().await.map_err(lic_err_str)?;
    let aggregated = body["aggregatedUserCount"].as_u64();
    let update = LicenseSyncUpdate {
        license_token: body["licenseToken"].as_str().map(ToString::to_string),
        expires_at: body["expiresAt"]
            .as_str()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc)),
        company_name: body["companyName"].as_str().map(ToString::to_string),
        user_limit: body["userLimit"]
            .as_i64()
            .and_then(|n| i32::try_from(n).ok()),
        is_evaluation: body["isEvaluation"].as_bool(),
        current_user_count: aggregated.and_then(|n| i32::try_from(n).ok()),
        user_count_updated_at: Some(now),
    };
    store
        .apply_client_sync(&update)
        .await
        .map_err(lic_err_str)?;
    provider.invalidate();
    let _ = provider.get_snapshot(now).await;
    Ok(ReportUserCountOutcome {
        reported: true,
        local_user_count,
        aggregated_user_count: aggregated,
    })
}
