//! The installation's own name and logo (white label), and where it sends its people for help,
//! as [`PgGovernanceStore`] reads and saves them.

use super::PgGovernanceStore;
use crate::governance::{
    validate_branding_image_data_url, BrandingSettings, SniffedImageKind, ValidatedBrandingImage,
};
use crate::help_and_support::{
    build_help_and_support_answer, read_help_and_support_seed, to_seeded_help_and_support_json,
    unapplied_seed_variables, validate_product_name, validate_website_url, BrandingImageKind,
    HelpAndSupportAnswerJson, HelpAndSupportSeed,
};
use chrono::{DateTime, Utc};
use ou_auth::server_sending::{can_send_email_publicly, ServerEmailConfig};
use ou_config::EnvSource;
use ou_frontend_host::spa::{ProductBranding, DEFAULT_PRODUCT_NAME};
use serde_json::Value;
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

type BrandingRow = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<DateTime<Utc>>,
);

/// The branding as it is shown: what is stored, without the values today's rules refuse
/// (`readWhiteLabelSettings`).
#[derive(Debug, Clone, Default)]
pub struct ShownBranding {
    /// What the installation calls the product.
    pub product_name: Option<String>,
    /// Where a "Powered by" line links to.
    pub website_url: Option<String>,
    /// The logo for light backgrounds.
    pub logo: Option<ValidatedBrandingImage>,
    /// The logo for dark backgrounds.
    pub dark_logo: Option<ValidatedBrandingImage>,
    /// The browser tab's icon.
    pub favicon: Option<ValidatedBrandingImage>,
    /// When any of it last changed: part of every image's address.
    pub updated_at: Option<DateTime<Utc>>,
}

impl ShownBranding {
    /// What of `stored` is shown.
    pub fn of(stored: &BrandingSettings) -> Self {
        let text = |value: &Option<String>, check: fn(&str) -> Result<(), String>| {
            let value = value.as_deref()?.trim();
            (!value.is_empty() && check(value).is_ok()).then(|| value.to_string())
        };
        let image = |value: &Option<String>, kind: BrandingImageKind| {
            validate_branding_image_data_url(value.as_deref()?, kind).ok()
        };
        Self {
            product_name: text(&stored.product_name, validate_product_name),
            website_url: text(&stored.website_url, validate_website_url),
            logo: image(&stored.logo_data_url, BrandingImageKind::Logo),
            dark_logo: image(&stored.dark_logo_data_url, BrandingImageKind::DarkLogo),
            favicon: image(&stored.favicon_data_url, BrandingImageKind::Favicon),
            updated_at: stored.updated_at,
        }
    }

    /// What pages and emails are told of it (`toProductBranding`): each part only where it is
    /// set, so nothing set is OneUptime's own everywhere.
    pub fn product_branding(&self) -> ProductBranding {
        let address = |image: &Option<ValidatedBrandingImage>, kind: BrandingImageKind| {
            image.as_ref().map(|_| kind.public_path(self.updated_at))
        };
        ProductBranding {
            product_name: self.product_name.clone(),
            website_url: self.website_url.clone(),
            logo_url: address(&self.logo, BrandingImageKind::Logo),
            is_logo_email_safe: self.logo.as_ref().is_some_and(|logo| {
                matches!(
                    logo.kind,
                    SniffedImageKind::Png | SniffedImageKind::Jpeg | SniffedImageKind::Gif
                )
            }),
            dark_logo_url: address(&self.dark_logo, BrandingImageKind::DarkLogo),
            favicon_url: address(&self.favicon, BrandingImageKind::Favicon),
        }
    }
}

impl PgGovernanceStore {
    /// What this installation calls the product: OneUptime, or the name a white label gives it
    /// while the license allows one (`ProductBrandingText.getProductName`).
    pub(crate) async fn product_name(&self) -> String {
        let license = self.license.read().clone();
        let is_allowed = match license {
            Some(license) => {
                license
                    .is_white_label_allowed(license.is_billing_enabled(), Utc::now())
                    .await
            }
            None => false,
        };
        let branding = if is_allowed {
            self.branding().await
        } else {
            None
        };
        branding
            .and_then(|branding| branding.product_name.clone())
            .unwrap_or_else(|| DEFAULT_PRODUCT_NAME.to_string())
    }

    /// The branding as it is stored, read now (`WhiteLabelStore.readSettings`). What of it is
    /// shown is kept for the pages and emails that follow.
    pub async fn load_branding(&self) -> Result<BrandingSettings, sqlx::Error> {
        self.load_branding_at(Utc::now()).await
    }

    async fn load_branding_at(&self, now: DateTime<Utc>) -> Result<BrandingSettings, sqlx::Error> {
        let now_ms = now.timestamp_millis();
        let read = self.branding_cache.write().start_read();
        let stored = self.read_branding().await;
        let mut cache = self.branding_cache.write();
        match &stored {
            Ok(stored) => cache.finish_read(read, Arc::new(ShownBranding::of(stored)), now_ms),
            Err(error) => {
                cache.fail_read(now_ms);
                tracing::warn!(%error, "Could not read the branding settings; the ones read before stay, or OneUptime's own until they can be read.");
            }
        }
        stored
    }

    async fn read_branding(&self) -> Result<BrandingSettings, sqlx::Error> {
        let row: Option<BrandingRow> = sqlx::query_as(
            r#"SELECT "brandingProductName", "brandingWebsiteUrl", "brandingLogo",
                      "brandingDarkLogo", "brandingFavicon", "brandingUpdatedAt"
               FROM "GlobalConfig"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await?;
        Ok(match row {
            Some((name, website_url, logo, dark_logo, favicon, updated_at)) => BrandingSettings {
                product_name: name,
                website_url,
                logo_data_url: logo,
                dark_logo_data_url: dark_logo,
                favicon_data_url: favicon,
                updated_at,
            },
            None => BrandingSettings::default(),
        })
    }

    /// The branding to show, read again first once it is old (`getSettings`): the branding read
    /// before when that fails, and none when it was never read.
    pub async fn branding(&self) -> Option<Arc<ShownBranding>> {
        self.branding_at(Utc::now()).await
    }

    /// [`Self::branding`] at `now`.
    pub async fn branding_at(&self, now: DateTime<Utc>) -> Option<Arc<ShownBranding>> {
        let now_ms = now.timestamp_millis();
        let held = {
            let cache = self.branding_cache.read();
            cache
                .fresh(now_ms)
                .or_else(|| cache.last().filter(|_| cache.is_backing_off(now_ms)))
        };
        if held.is_none() {
            self.load_branding_at(now).await.ok();
            return self.branding_cache.read().last();
        }
        held
    }

    /// The branding held right now, for a page or an email that waits for no database
    /// (`getCachedSettings`): none until it is first read. Once it is old, it is read again in
    /// the background.
    pub fn held_branding(self: &Arc<Self>) -> Option<Arc<ShownBranding>> {
        self.held_branding_at(Utc::now())
    }

    /// [`Self::held_branding`] at `now`.
    pub fn held_branding_at(self: &Arc<Self>, now: DateTime<Utc>) -> Option<Arc<ShownBranding>> {
        let now_ms = now.timestamp_millis();
        let (is_due, held) = {
            let cache = self.branding_cache.read();
            (
                cache.fresh(now_ms).is_none() && !cache.is_backing_off(now_ms),
                cache.last(),
            )
        };
        if is_due {
            let store = Arc::clone(self);
            self.branding_read.start(async move {
                store.load_branding_at(now).await.ok();
            });
        }
        held
    }

    /// Writes validated white-label branding columns to zero `"GlobalConfig"` row, which show on
    /// this server at once. A server that is still being set up has no such row yet:
    /// [`sqlx::Error::RowNotFound`], and nothing new is shown.
    pub async fn save_branding(&self, settings: &BrandingSettings) -> Result<(), sqlx::Error> {
        let updated_at = settings.updated_at.unwrap_or_else(Utc::now);
        let saved = sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "brandingProductName" = $2,
                   "brandingWebsiteUrl" = $3,
                   "brandingLogo" = $4,
                   "brandingDarkLogo" = $5,
                   "brandingFavicon" = $6,
                   "brandingUpdatedAt" = $7,
                   "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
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
        if saved.rows_affected() == 0 {
            return Err(sqlx::Error::RowNotFound);
        }
        let mut shown = ShownBranding::of(settings);
        shown.updated_at = Some(updated_at);
        self.branding_cache
            .write()
            .keep_saved(Arc::new(shown), Utc::now().timestamp_millis());
        Ok(())
    }

    /// Where an admin sends the installation's people for help, read again once it is old
    /// (`HelpAndSupportProvider.getSettings`). When it cannot be read, what was read before; none
    /// is OneUptime's own.
    pub async fn load_help_and_support(&self) -> Option<Value> {
        self.load_help_and_support_at(Utc::now()).await
    }

    /// [`Self::load_help_and_support`] at `now`.
    pub async fn load_help_and_support_at(&self, now: DateTime<Utc>) -> Option<Value> {
        let now_ms = now.timestamp_millis();
        let read = {
            let mut cache = self.help_cache.write();
            if let Some(fresh) = cache.fresh(now_ms) {
                return fresh;
            }
            cache.start_read()
        };
        match self.load_help_and_support_fresh().await {
            Ok(stored) => {
                self.help_cache
                    .write()
                    .finish_read(read, stored.clone(), now_ms);
                stored
            }
            Err(error) => {
                tracing::warn!(%error, "Could not read where this server sends people for help; the settings read before stay, or OneUptime's own until they can be read.");
                self.help_cache.read().last().flatten()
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

    /// Saves `"GlobalConfig"."helpAndSupport"` jsonb, which shows on this server at once, or
    /// answers [`sqlx::Error::RowNotFound`] as [`Self::save_branding`] does.
    pub async fn save_help_and_support(
        &self,
        settings: &serde_json::Value,
    ) -> Result<(), sqlx::Error> {
        let saved = sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "helpAndSupport" = $2, "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(Uuid::nil())
        .bind(settings)
        .execute(&self.pool)
        .await?;
        if saved.rows_affected() == 0 {
            return Err(sqlx::Error::RowNotFound);
        }
        self.help_cache
            .write()
            .keep_saved(Some(settings.clone()), Utc::now().timestamp_millis());
        Ok(())
    }

    /// Takes the `HELP_AND_SUPPORT_*` variables over while nothing is saved, and says in the log
    /// which of them are not used and why (`HelpAndSupportSeeding.seed`). Returns whether it took
    /// them over. What fails is said in the log too: the server starts all the same.
    pub async fn seed_help_and_support_from_env(&self, env: &EnvSource) -> bool {
        let seed = read_help_and_support_seed(env);
        for refused in &seed.problems {
            tracing::warn!(
                "{} in this server's configuration was not used for Admin Dashboard > Settings > Help and Support: {}",
                refused.variable,
                refused.problem
            );
        }
        if seed.changes.is_empty() {
            return false;
        }
        match self.take_over_help_and_support(&seed).await {
            Ok(taken_over) => taken_over,
            Err(error) => {
                tracing::error!(%error, "Could not set Admin Dashboard > Settings > Help and Support from this server's configuration; it is tried again when the server next starts.");
                false
            }
        }
    }

    /// Writes what `seed` asks for while nothing is saved, or else says what of it differs from
    /// what is saved.
    async fn take_over_help_and_support(
        &self,
        seed: &HelpAndSupportSeed,
    ) -> Result<bool, sqlx::Error> {
        if let Some(settings) = to_seeded_help_and_support_json(seed) {
            let written = sqlx::query(
                r#"UPDATE "GlobalConfig"
                   SET "helpAndSupport" = $2, "updatedAt" = NOW()
                   WHERE _id = $1 AND "helpAndSupport" IS NULL"#,
            )
            .bind(Uuid::nil())
            .bind(&settings)
            .execute(&self.pool)
            .await?;
            if written.rows_affected() > 0 {
                self.help_cache
                    .write()
                    .keep_saved(Some(settings), Utc::now().timestamp_millis());
                tracing::info!("Admin Dashboard > Settings > Help and Support was set from this server's configuration. Changes made on that page are kept from now on.");
                return Ok(true);
            }
        }
        let Some(saved) = self.load_help_and_support_fresh().await? else {
            return Ok(false);
        };
        let unapplied = unapplied_seed_variables(seed, &saved);
        if !unapplied.is_empty() {
            tracing::info!(
                "Not applied from this server's configuration: {}. Admin Dashboard > Settings > Help and Support holds other values since it was first saved. Change them on that page.",
                unapplied.join(", ")
            );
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
                      "smtpClientId", "smtpClientSecret", "smtpTokenUrl", "smtpScope",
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
                    smtp_scope: row.try_get("smtpScope")?,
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

    /// The help-and-support settings may have changed: they are read again at the next ask.
    pub fn forget_help_and_support(&self) {
        self.help_cache.write().forget();
    }
}
