//! The server's settings, over Node's one `GlobalConfig` row (its ID is the
//! nil UUID, `ObjectID.getZeroObjectID()`).
//!
//! Kept in Node's columns: the master API key (its hash in `masterApiKey`,
//! its hint, whether it is on, when and by whom it was made) and the
//! switches for project creation, push notifications, the call voice, SSO,
//! sign-in links and master admins' two-factor authentication. Not kept as Node keeps them, so answered as
//! `GlobalConfigState::default` holds them and never written: whether email
//! and SMS can be sent (Node reads its SMTP and Twilio settings for that),
//! the setup checklist (`serverSetupChoices` holds another shape), the
//! server alert destinations, the server's products (`serverProducts` keeps
//! the products switched off, of every product) and the email log
//! (`EmailLog`'s rows).
//!
//! A write that changes the master API key, whether it is on, or Require SSO
//! to Sign In is announced to every server, as Node's
//! `GlobalConfigService.onUpdateSuccess` announces it.

use super::{at, failed, flag, ms_of, uuid_text, PgCoreStore};
use crate::state::{GlobalConfigState, GlobalConfigStore};
use crate::DomainError;
use async_trait::async_trait;
use ou_db_pg::AccessChange;
use sqlx::postgres::PgRow;
use sqlx::Row;
use uuid::Uuid;

/// The settings every server keeps a copy of, and is told of when they
/// change: the master API key, whether it is on, and Require SSO to Sign In.
#[derive(Debug, Default, PartialEq, Eq)]
struct KeptEverywhere {
    master_api_key: Option<String>,
    is_master_api_key_enabled: bool,
    require_sso_for_login: bool,
}

impl KeptEverywhere {
    fn of_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            master_api_key: row.try_get("masterApiKey")?,
            is_master_api_key_enabled: flag(row, "isMasterApiKeyEnabled")?,
            require_sso_for_login: flag(row, "requireSsoForLogin")?,
        })
    }

    fn of_config(config: &GlobalConfigState) -> Self {
        Self {
            master_api_key: config.master_api_key_hash.clone(),
            is_master_api_key_enabled: config.is_master_api_key_enabled,
            require_sso_for_login: config.require_sso_for_login,
        }
    }
}

impl PgCoreStore {
    /// Announces what a write changed of the settings every server keeps,
    /// in the order Node's `GlobalConfigService.onUpdateSuccess` does: the
    /// master API key (made, or turned on or off), then Require SSO to Sign
    /// In (turned on or off). Nothing when it changed neither.
    async fn announce_settings_changed(&self, before: &KeptEverywhere, after: &KeptEverywhere) {
        let Some(announcer) = self.access_changes.as_ref() else {
            return;
        };
        if before.master_api_key != after.master_api_key
            || before.is_master_api_key_enabled != after.is_master_api_key_enabled
        {
            announcer.announce(AccessChange::MasterApiKeyChanged).await;
        }
        if before.require_sso_for_login != after.require_sso_for_login {
            let change = AccessChange::SignInRulesChanged { project_id: None };
            announcer.announce(change).await;
        }
    }
}

#[async_trait]
impl GlobalConfigStore for PgCoreStore {
    async fn get_global_config(&self) -> Result<GlobalConfigState, DomainError> {
        let row = sqlx::query(
            r#"SELECT "masterApiKey", "masterApiKeyHint", "isMasterApiKeyEnabled",
               "masterApiKeyCreatedAt", "masterApiKeyCreatedByUserId",
               "disableUserProjectCreation", "disablePushNotifications",
               "letProjectsChooseCallVoice", "requireSsoForLogin", "disableMagicLinkLogin",
               "requireTwoFactorAuthForMasterAdmins",
               "maxIncidentRetentionInDays", "maxAlertRetentionInDays",
               "maxTelemetryRetentionInDays", "suggestServerAccountsWhenInviting"
               FROM "GlobalConfig" WHERE "_id" = $1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let mut config = GlobalConfigState::default();
        let Some(row) = row else {
            return Ok(config);
        };
        let read = || -> Result<GlobalConfigState, sqlx::Error> {
            config.master_api_key_hash = row.try_get("masterApiKey")?;
            config.master_api_key_hint = row.try_get("masterApiKeyHint")?;
            config.is_master_api_key_enabled = flag(&row, "isMasterApiKeyEnabled")?;
            config.master_api_key_created_at_ms = ms_of(&row, "masterApiKeyCreatedAt")?;
            config.master_api_key_created_by_user_id =
                uuid_text(&row, "masterApiKeyCreatedByUserId")?;
            config.disable_user_project_creation = flag(&row, "disableUserProjectCreation")?;
            config.disable_push_notifications = flag(&row, "disablePushNotifications")?;
            config.let_projects_choose_call_voice = flag(&row, "letProjectsChooseCallVoice")?;
            config.require_sso_for_login = flag(&row, "requireSsoForLogin")?;
            config.disable_magic_link_login = flag(&row, "disableMagicLinkLogin")?;
            config.require_two_factor_auth_for_master_admins =
                flag(&row, "requireTwoFactorAuthForMasterAdmins")?;
            config.max_incident_retention_in_days = row.try_get("maxIncidentRetentionInDays")?;
            config.max_alert_retention_in_days = row.try_get("maxAlertRetentionInDays")?;
            config.max_telemetry_retention_in_days = row.try_get("maxTelemetryRetentionInDays")?;
            config.suggest_server_accounts_when_inviting =
                flag(&row, "suggestServerAccountsWhenInviting")?;
            Ok(config)
        };
        read().map_err(failed)
    }

    async fn set_global_config(&self, cfg: GlobalConfigState) -> Result<(), DomainError> {
        let creator = cfg
            .master_api_key_created_by_user_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id.trim()).ok());
        let mut tx = self.pool.begin().await.map_err(failed)?;
        // The row as it stands, held until this write is done: what the
        // write changes of it is what is announced.
        let before = sqlx::query(
            r#"SELECT "masterApiKey", "isMasterApiKeyEnabled", "requireSsoForLogin"
               FROM "GlobalConfig" WHERE "_id" = $1 FOR UPDATE"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&mut *tx)
        .await
        .map_err(failed)?;
        let before = before
            .as_ref()
            .map(KeptEverywhere::of_row)
            .transpose()
            .map_err(failed)?
            .unwrap_or_default();
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" AS g ("_id", "masterApiKey", "masterApiKeyHint",
               "isMasterApiKeyEnabled", "masterApiKeyCreatedAt", "masterApiKeyCreatedByUserId",
               "disableUserProjectCreation", "disablePushNotifications",
               "letProjectsChooseCallVoice", "requireSsoForLogin", "disableMagicLinkLogin",
               "requireTwoFactorAuthForMasterAdmins",
               "maxIncidentRetentionInDays", "maxAlertRetentionInDays",
               "maxTelemetryRetentionInDays", "suggestServerAccountsWhenInviting",
               "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, 1, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "masterApiKey" = EXCLUDED."masterApiKey",
               "masterApiKeyHint" = EXCLUDED."masterApiKeyHint",
               "isMasterApiKeyEnabled" = EXCLUDED."isMasterApiKeyEnabled",
               "masterApiKeyCreatedAt" = EXCLUDED."masterApiKeyCreatedAt",
               "masterApiKeyCreatedByUserId" = EXCLUDED."masterApiKeyCreatedByUserId",
               "disableUserProjectCreation" = EXCLUDED."disableUserProjectCreation",
               "disablePushNotifications" = EXCLUDED."disablePushNotifications",
               "letProjectsChooseCallVoice" = EXCLUDED."letProjectsChooseCallVoice",
               "requireSsoForLogin" = EXCLUDED."requireSsoForLogin",
               "disableMagicLinkLogin" = EXCLUDED."disableMagicLinkLogin",
               "requireTwoFactorAuthForMasterAdmins" =
               EXCLUDED."requireTwoFactorAuthForMasterAdmins",
               "maxIncidentRetentionInDays" = EXCLUDED."maxIncidentRetentionInDays",
               "maxAlertRetentionInDays" = EXCLUDED."maxAlertRetentionInDays",
               "maxTelemetryRetentionInDays" = EXCLUDED."maxTelemetryRetentionInDays",
               "suggestServerAccountsWhenInviting" = EXCLUDED."suggestServerAccountsWhenInviting",
               "version" = g."version" + 1, "updatedAt" = now()"#,
        )
        .bind(Uuid::nil())
        .bind(&cfg.master_api_key_hash)
        .bind(&cfg.master_api_key_hint)
        .bind(cfg.is_master_api_key_enabled)
        .bind(cfg.master_api_key_created_at_ms.and_then(at))
        .bind(creator)
        .bind(cfg.disable_user_project_creation)
        .bind(cfg.disable_push_notifications)
        .bind(cfg.let_projects_choose_call_voice)
        .bind(cfg.require_sso_for_login)
        .bind(cfg.disable_magic_link_login)
        .bind(cfg.require_two_factor_auth_for_master_admins)
        .bind(cfg.max_incident_retention_in_days)
        .bind(cfg.max_alert_retention_in_days)
        .bind(cfg.max_telemetry_retention_in_days)
        .bind(cfg.suggest_server_accounts_when_inviting)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        tx.commit().await.map_err(failed)?;
        let after = KeptEverywhere::of_config(&cfg);
        self.announce_settings_changed(&before, &after).await;
        Ok(())
    }
}
