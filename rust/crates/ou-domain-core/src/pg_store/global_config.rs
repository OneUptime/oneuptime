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

use super::{at, failed, flag, ms_of, uuid_text, PgCoreStore};
use crate::state::{GlobalConfigState, GlobalConfigStore};
use crate::DomainError;
use async_trait::async_trait;
use sqlx::Row;
use uuid::Uuid;

#[async_trait]
impl GlobalConfigStore for PgCoreStore {
    async fn get_global_config(&self) -> Result<GlobalConfigState, DomainError> {
        let row = sqlx::query(
            r#"SELECT "masterApiKey", "masterApiKeyHint", "isMasterApiKeyEnabled",
               "masterApiKeyCreatedAt", "masterApiKeyCreatedByUserId",
               "disableUserProjectCreation", "disablePushNotifications",
               "letProjectsChooseCallVoice", "requireSsoForLogin", "disableMagicLinkLogin",
               "requireTwoFactorAuthForMasterAdmins"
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
            Ok(config)
        };
        read().map_err(failed)
    }

    async fn set_global_config(&self, cfg: GlobalConfigState) -> Result<(), DomainError> {
        let creator = cfg
            .master_api_key_created_by_user_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id.trim()).ok());
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" AS g ("_id", "masterApiKey", "masterApiKeyHint",
               "isMasterApiKeyEnabled", "masterApiKeyCreatedAt", "masterApiKeyCreatedByUserId",
               "disableUserProjectCreation", "disablePushNotifications",
               "letProjectsChooseCallVoice", "requireSsoForLogin", "disableMagicLinkLogin",
               "requireTwoFactorAuthForMasterAdmins", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 1, now(), now())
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
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }
}
