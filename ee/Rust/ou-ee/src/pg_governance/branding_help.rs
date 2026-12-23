//! White-label branding and Help & Support TTL-cached PostgreSQL readers/writers for
//! [`PgGovernanceStore`].

use super::PgGovernanceStore;
use crate::governance::BrandingSettings;
use crate::help_and_support::{
    build_help_and_support_answer, read_help_and_support_seed, to_seeded_help_and_support_json,
    HelpAndSupportAnswerJson,
};
use chrono::{DateTime, Utc};
use ou_auth::server_sending::{can_send_email_publicly, ServerEmailConfig};
use ou_config::EnvSource;
use serde_json::Value;
use sqlx::Row;
use uuid::Uuid;

/// In-process TTL for white-label branding and help-and-support settings (30 seconds,
/// matching `WHITE_LABEL_SETTINGS_CACHE_TTL_IN_MS` and `HELP_AND_SUPPORT_CACHE_TTL_MS`).
pub const GOVERNANCE_SETTINGS_CACHE_TTL_MS: i64 = 30_000;

/// Failure backoff before retrying a failed branding/help DB read (5 seconds, matching
/// `WHITE_LABEL_SETTINGS_RETRY_AFTER_FAILURE_IN_MS`).
pub const GOVERNANCE_SETTINGS_FAILURE_BACKOFF_MS: i64 = 5_000;

type BrandingRow = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<DateTime<Utc>>,
);

#[derive(Debug, Clone)]
pub(super) struct TimedCache<T> {
    value: Option<T>,
    loaded_at_ms: Option<i64>,
    retry_after_ms: Option<i64>,
}

impl<T> Default for TimedCache<T> {
    fn default() -> Self {
        Self {
            value: None,
            loaded_at_ms: None,
            retry_after_ms: None,
        }
    }
}

impl<T: Clone> TimedCache<T> {
    pub(super) fn is_loaded(&self) -> bool {
        self.value.is_some()
    }

    pub(super) fn fresh(&self, now_ms: i64) -> Option<T> {
        let value = self.value.as_ref()?;
        let is_fresh = self
            .loaded_at_ms
            .is_some_and(|at| now_ms - at < GOVERNANCE_SETTINGS_CACHE_TTL_MS);
        let in_backoff = self.retry_after_ms.is_some_and(|until| now_ms < until);
        (is_fresh || in_backoff).then(|| value.clone())
    }

    pub(super) fn last(&self) -> Option<T> {
        self.value.clone()
    }

    pub(super) fn store(&mut self, value: T, now_ms: i64) {
        self.value = Some(value);
        self.loaded_at_ms = Some(now_ms);
        self.retry_after_ms = None;
    }

    pub(super) fn record_failure(&mut self, now_ms: i64) {
        self.retry_after_ms = Some(now_ms + GOVERNANCE_SETTINGS_FAILURE_BACKOFF_MS);
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
}

impl PgGovernanceStore {
    /// What this installation calls the product: OneUptime, or the name a white label gives it
    /// while the license permits white-labelling (`ProductBrandingText.getProductName`).
    pub(crate) async fn product_name(&self) -> String {
        let Some(license) = self.license.read().clone() else {
            return "OneUptime".to_string();
        };
        if !license
            .is_white_label_allowed(license.is_billing_enabled(), Utc::now())
            .await
        {
            return "OneUptime".to_string();
        }
        self.get_branding()
            .await
            .ok()
            .and_then(|branding| branding.product_name)
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "OneUptime".to_string())
    }

    /// Reads white-label branding columns fresh from zero `"GlobalConfig"` row and refreshes cache.
    pub async fn load_branding(&self) -> Result<BrandingSettings, sqlx::Error> {
        self.load_branding_fresh_at(Utc::now()).await
    }

    async fn load_branding_fresh_at(
        &self,
        now: DateTime<Utc>,
    ) -> Result<BrandingSettings, sqlx::Error> {
        let now_ms = now.timestamp_millis();
        let row: Option<BrandingRow> = match sqlx::query_as(
            r#"SELECT "brandingProductName", "brandingWebsiteUrl", "brandingLogo",
                      "brandingDarkLogo", "brandingFavicon", "brandingUpdatedAt"
               FROM "GlobalConfig"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await
        {
            Ok(row) => row,
            Err(err) => {
                self.branding_cache.write().record_failure(now_ms);
                return Err(err);
            }
        };
        let settings = match row {
            Some((name, website_url, logo, dark_logo, favicon, updated_at)) => BrandingSettings {
                product_name: name,
                website_url,
                logo_data_url: logo,
                dark_logo_data_url: dark_logo,
                favicon_data_url: favicon,
                updated_at,
            },
            None => BrandingSettings::default(),
        };
        self.branding_cache.write().store(settings.clone(), now_ms);
        Ok(settings)
    }

    /// Returns white-label branding settings using the 30-second TTL cache (with 5-second
    /// failure backoff retaining the last loaded settings during transient DB errors).
    pub async fn get_branding(&self) -> Result<BrandingSettings, sqlx::Error> {
        self.get_branding_at(Utc::now()).await
    }

    /// Like [`Self::get_branding`], evaluated at `now` for deterministic TTL testing.
    pub async fn get_branding_at(
        &self,
        now: DateTime<Utc>,
    ) -> Result<BrandingSettings, sqlx::Error> {
        if let Some(cached) = self.branding_cache.read().fresh(now.timestamp_millis()) {
            return Ok(cached);
        }
        match self.load_branding_fresh_at(now).await {
            Ok(settings) => Ok(settings),
            Err(err) => match self.branding_cache.read().last() {
                Some(last) => Ok(last),
                None => Err(err),
            },
        }
    }

    /// Writes validated white-label branding columns to zero `"GlobalConfig"` row and updates cache.
    pub async fn save_branding(&self, settings: &BrandingSettings) -> Result<(), sqlx::Error> {
        let updated_at = settings.updated_at.unwrap_or_else(Utc::now);
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "brandingProductName" = $2,
                   "brandingWebsiteUrl" = $3,
                   "brandingLogo" = $4,
                   "brandingDarkLogo" = $5,
                   "brandingFavicon" = $6,
                   "brandingUpdatedAt" = $7,
                   "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(Uuid::nil())
        .bind(&settings.product_name)
        .bind(&settings.website_url)
        .bind(&settings.logo_data_url)
        .bind(&settings.dark_logo_data_url)
        .bind(&settings.favicon_data_url)
        .bind(updated_at)
        .execute(&self.pool)
        .await?;
        let mut stored = settings.clone();
        stored.updated_at = Some(updated_at);
        self.branding_cache
            .write()
            .store(stored, Utc::now().timestamp_millis());
        Ok(())
    }

    /// Returns the last loaded branding settings from cache.
    pub fn cached_branding(&self) -> Option<BrandingSettings> {
        self.branding_cache.read().last()
    }

    /// Clears the cached white-label branding settings.
    pub fn forget_branding(&self) {
        self.branding_cache.write().clear();
    }

    /// Reads `"GlobalConfig"."helpAndSupport"` jsonb using the 30-second TTL cache (with
    /// 5-second failure backoff retaining the last loaded settings during transient DB errors).
    pub async fn load_help_and_support(&self) -> Result<Option<serde_json::Value>, sqlx::Error> {
        self.load_help_and_support_at(Utc::now()).await
    }

    /// Like [`Self::load_help_and_support`], evaluated at `now` for deterministic TTL testing.
    pub async fn load_help_and_support_at(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Option<serde_json::Value>, sqlx::Error> {
        let now_ms = now.timestamp_millis();
        if let Some(cached) = self.help_cache.read().fresh(now_ms) {
            return Ok(cached);
        }
        match self.load_help_and_support_fresh().await {
            Ok(val) => {
                self.help_cache.write().store(val.clone(), now_ms);
                Ok(val)
            }
            Err(err) => {
                let mut guard = self.help_cache.write();
                guard.record_failure(now_ms);
                match guard.last() {
                    Some(last) => Ok(last),
                    None => Err(err),
                }
            }
        }
    }

    /// Reads `"GlobalConfig"."helpAndSupport"` directly from PostgreSQL (bypassing cache).
    pub async fn load_help_and_support_fresh(
        &self,
    ) -> Result<Option<serde_json::Value>, sqlx::Error> {
        sqlx::query_scalar::<_, Option<serde_json::Value>>(
            r#"SELECT "helpAndSupport"
               FROM "GlobalConfig"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await
        .map(Option::flatten)
    }

    /// Saves `"GlobalConfig"."helpAndSupport"` jsonb and refreshes cache.
    pub async fn save_help_and_support(
        &self,
        settings: &serde_json::Value,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "helpAndSupport" = $2, "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(Uuid::nil())
        .bind(settings)
        .execute(&self.pool)
        .await?;
        self.help_cache
            .write()
            .store(Some(settings.clone()), Utc::now().timestamp_millis());
        Ok(())
    }

    /// Seeds `"GlobalConfig"."helpAndSupport"` from `HELP_AND_SUPPORT_*` environment variables
    /// on first boot when the column is still `NULL`, returning `true` if a row was seeded.
    pub async fn seed_help_and_support_from_env(
        &self,
        env: &EnvSource,
    ) -> Result<bool, sqlx::Error> {
        let seed = read_help_and_support_seed(env);
        let Some(seeded_json) = to_seeded_help_and_support_json(&seed) else {
            return Ok(false);
        };
        let res = sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "helpAndSupport" = $2, "updatedAt" = NOW()
               WHERE _id = $1 AND "helpAndSupport" IS NULL"#,
        )
        .bind(Uuid::nil())
        .bind(&seeded_json)
        .execute(&self.pool)
        .await?;
        if res.rows_affected() > 0 {
            self.help_cache
                .write()
                .store(Some(seeded_json), Utc::now().timestamp_millis());
            return Ok(true);
        }
        Ok(false)
    }

    /// Loads fresh `"GlobalConfig"` fields and builds Node's `HelpAndSupportAnswerJSON`,
    /// evaluating `canSendEmail` across all configured email providers (`ServerSendingStatus`).
    pub async fn build_help_and_support_answer(
        &self,
        is_one_uptime_cloud: bool,
        is_product_renamed: bool,
    ) -> Result<HelpAndSupportAnswerJson, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT "helpAndSupport", "adminNotificationEmail",
                      "emailServerType", "smtpTransportType", "smtpAuthType",
                      "smtpHost", "smtpPort", "smtpUsername", "smtpPassword",
                      "smtpFromEmail", "smtpFromName",
                      "smtpClientId", "smtpClientSecret", "smtpTokenUrl",
                      "sendgridApiKey", "sendgridFromEmail", "sendgridFromName",
                      "amazonSesAuthenticationType", "amazonSesAccessKeyId",
                      "amazonSesSecretAccessKey", "amazonSesRegion", "amazonSesFromEmail",
                      "mailgunApiKey", "mailgunDomain", "mailgunFromEmail",
                      "postmarkServerToken", "postmarkFromEmail",
                      "resendApiKey", "resendFromEmail",
                      "serverSendingHealth"
               FROM "GlobalConfig"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await?;
        let (stored, admin_email, email_cfg) = match row {
            Some(row) => (
                row.try_get::<Option<Value>, _>("helpAndSupport")?,
                row.try_get::<Option<String>, _>("adminNotificationEmail")?,
                Some(ServerEmailConfig {
                    email_server_type: row.try_get("emailServerType")?,
                    smtp_transport_type: row.try_get("smtpTransportType")?,
                    smtp_auth_type: row.try_get("smtpAuthType")?,
                    smtp_host: row.try_get("smtpHost")?,
                    smtp_port: row.try_get("smtpPort")?,
                    smtp_username: row.try_get("smtpUsername")?,
                    smtp_password: row.try_get("smtpPassword")?,
                    smtp_from_email: row.try_get("smtpFromEmail")?,
                    smtp_from_name: row.try_get("smtpFromName")?,
                    smtp_client_id: row.try_get("smtpClientId")?,
                    smtp_client_secret: row.try_get("smtpClientSecret")?,
                    smtp_token_url: row.try_get("smtpTokenUrl")?,
                    sendgrid_api_key: row.try_get("sendgridApiKey")?,
                    sendgrid_from_email: row.try_get("sendgridFromEmail")?,
                    sendgrid_from_name: row.try_get("sendgridFromName")?,
                    amazon_ses_authentication_type: row.try_get("amazonSesAuthenticationType")?,
                    amazon_ses_access_key_id: row.try_get("amazonSesAccessKeyId")?,
                    amazon_ses_secret_access_key: row.try_get("amazonSesSecretAccessKey")?,
                    amazon_ses_region: row.try_get("amazonSesRegion")?,
                    amazon_ses_from_email: row.try_get("amazonSesFromEmail")?,
                    mailgun_api_key: row.try_get("mailgunApiKey")?,
                    mailgun_domain: row.try_get("mailgunDomain")?,
                    mailgun_from_email: row.try_get("mailgunFromEmail")?,
                    postmark_server_token: row.try_get("postmarkServerToken")?,
                    postmark_from_email: row.try_get("postmarkFromEmail")?,
                    resend_api_key: row.try_get("resendApiKey")?,
                    resend_from_email: row.try_get("resendFromEmail")?,
                    server_sending_health: row.try_get("serverSendingHealth")?,
                }),
            ),
            None => (None, None, None),
        };
        let env = self.backup_env();
        let can_send_email = can_send_email_publicly(email_cfg.as_ref(), &env);
        Ok(build_help_and_support_answer(
            stored.as_ref(),
            is_one_uptime_cloud,
            admin_email,
            can_send_email,
            is_product_renamed,
            &env,
        ))
    }

    /// Clears the cached help-and-support settings.
    pub fn forget_help_and_support(&self) {
        self.help_cache.write().clear();
    }
}
