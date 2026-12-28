//! `ModelHooks` implementation for `GlobalConfigHooks`.

use super::channel_providers::{settle, settle_update};
use super::validation::{check_no_root_only_writes, validate_config_write};
use super::*;
use crate::cache_generations::{bump_cache_generation, DEFAULT_GENERATION_TTL};
use crate::js;
use crate::settings_changes::{record_settings_saved, remember_settings_before, SettingsBefore};
use async_trait::async_trait;
use ou_db_pg::{
    AccessChange, CarryForward, CreateBy, DbError, DeleteBy, FindBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnFind, OnUpdate, PgRow, UpdateBy,
};
use serde_json::{Map, Value};
use uuid::Uuid;

/// Whether a write turns the master API key on (`turnsMasterApiKeyOn`): anything but off or
/// unset counts, so a value the database would read as true is never let through unasked.
pub(super) fn turns_master_api_key_on(data: &PgRow) -> bool {
    data.get("isMasterApiKeyEnabled")
        .is_some_and(|value| !matches!(value, Value::Null | Value::Bool(false)))
}

/// Whether a write stops requiring two-factor authentication of master admins
/// (`turnsMasterAdminTwoFactorRequirementOff`): anything but true counts as off.
pub(super) fn turns_master_admin_two_factor_off(data: &PgRow) -> bool {
    data.get("requireTwoFactorAuthForMasterAdmins")
        .is_some_and(|value| value != &Value::Bool(true))
}

pub(super) fn saved_sending_health_channels(data: &PgRow) -> Vec<&'static str> {
    [
        ("email", EMAIL_SETTINGS_COLUMNS),
        ("sms", SMS_SETTINGS_COLUMNS),
        ("call", CALL_SETTINGS_COLUMNS),
        ("push", PUSH_SETTINGS_COLUMNS),
        ("whatsapp", WHATSAPP_SETTINGS_COLUMNS),
        ("telegram", TELEGRAM_SETTINGS_COLUMNS),
    ]
    .into_iter()
    .filter(|(_, columns)| touches_any(data, columns))
    .map(|(channel, _)| channel)
    .collect()
}

pub(super) fn touches_any(data: &PgRow, columns: &[&str]) -> bool {
    columns.iter().any(|col| data.contains_key(*col))
}

#[async_trait]
impl ModelHooks for GlobalConfigHooks {
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        if !find_by.props.is_root {
            if let Some(select) = find_by.select.as_mut() {
                for col in ROOT_ONLY_READ_COLUMNS {
                    select.remove(*col);
                }
            }
            for col in ROOT_ONLY_READ_COLUMNS {
                find_by.query.remove(*col);
            }
        }
        Ok(OnFind::new(find_by))
    }

    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        on_find: &mut OnFind,
        mut rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        if !on_find.find_by.props.is_root {
            for row in &mut rows {
                for col in ROOT_ONLY_READ_COLUMNS {
                    row.remove(*col);
                }
            }
        }
        Ok(rows)
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.is_root {
            return Err(DbError::NotAuthorized(
                "GlobalConfig cannot be created through the API.".to_string(),
            ));
        }
        check_no_root_only_writes(&create_by.data, &create_by.props)?;
        let props = create_by.props.clone();
        validate_config_write(ctx, &mut create_by.data, &props, None).await?;
        settle(&PgRow::new(), &mut create_by.data, &self.webhook_addresses).await?;
        self.confirmed_when(
            ctx,
            touches_any(&create_by.data, EMAIL_SETTINGS_COLUMNS)
                || turns_master_api_key_on(&create_by.data)
                || turns_master_admin_two_factor_off(&create_by.data),
            &props,
        )
        .await?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if !delete_by.props.is_root {
            return Err(DbError::NotAuthorized(
                "GlobalConfig cannot be deleted.".to_string(),
            ));
        }
        Ok(OnDelete::new(delete_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_no_root_only_writes(&update_by.data, &update_by.props)?;
        let query = update_by.query.clone();
        let props = update_by.props.clone();
        validate_config_write(ctx, &mut update_by.data, &props, Some(&query)).await?;
        settle_update(ctx, &mut update_by, &self.webhook_addresses).await?;
        // After what refuses the write whoever asks, so nobody confirms for a change that
        // cannot happen.
        self.confirmed_when(
            ctx,
            touches_any(&update_by.data, EMAIL_SETTINGS_COLUMNS)
                || turns_master_api_key_on(&update_by.data)
                || turns_master_admin_two_factor_off(&update_by.data),
            &props,
        )
        .await?;
        // The settings a master admin saves, as they are before the save, so
        // OneUptime Health records the names of those it changes and who
        // changed them, never their values.
        match remember_settings_before(ctx, &update_by).await {
            Some(before) => Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(before),
            )),
            None => Ok(OnUpdate::new(update_by)),
        }
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let data = &on_update.update_by.data;

        if touches_any(data, MASTER_API_KEY_CHANGE_COLUMNS) {
            self.access_changes
                .announce(AccessChange::MasterApiKeyChanged)
                .await;
        }
        if touches_any(data, SIGN_IN_RULE_CHANGE_COLUMNS) {
            self.access_changes
                .announce(AccessChange::SignInRulesChanged { project_id: None })
                .await;
        }
        if touches_any(data, SESSION_LENGTH_COLUMNS) {
            self.access_changes
                .announce(AccessChange::SessionLengthsChanged)
                .await;
        }
        if data.contains_key("requireTwoFactorAuthForMasterAdmins") {
            apply_master_admin_two_factor_requirement(ctx, &on_update.update_by.props).await;
        }
        if data.contains_key("allowUnverifiedAdminPhoneNotifications")
            || data.contains_key("disablePushNotifications")
        {
            self.readiness_cache.clear(None);
        }
        if let Some(allowed) = data.get("allowUnverifiedAdminPhoneNotifications") {
            let by = on_update
                .update_by
                .props
                .user_id
                .as_deref()
                .unwrap_or("system");
            let is_allowed = !js::is_falsy(Some(allowed));
            tracing::info!(
                "GlobalConfig.allowUnverifiedAdminPhoneNotifications set to {is_allowed} by {by}."
            );
        }

        if let Some(cache) = self.cache.as_deref() {
            if data.contains_key("telegramWebhookSecretToken") {
                bump_cache_generation(
                    cache,
                    TELEGRAM_WEBHOOK_SECRET_GENERATION_NAMESPACE,
                    TELEGRAM_WEBHOOK_SECRET_GENERATION_KEY,
                    DEFAULT_GENERATION_TTL,
                )
                .await;
            }
            if touches_any(data, NOTIFICATION_CONFIG_COLUMNS) {
                bump_cache_generation(
                    cache,
                    NOTIFICATION_GLOBAL_CONFIG_GENERATION_NAMESPACE,
                    NOTIFICATION_GLOBAL_CONFIG_GENERATION_KEY,
                    DEFAULT_GENERATION_TTL,
                )
                .await;
            }
        }

        // Reset saved channel entries in `serverSendingHealth` back to untested
        // (`GlobalConfigService.forgetServerSendingHealthOf`). Best-effort.
        let reset_channels = saved_sending_health_channels(data);
        if !reset_channels.is_empty() && !data.contains_key("serverSendingHealth") {
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("serverSendingHealth".to_string(), Value::Bool(true)),
            ]);
            for &id in updated_ids {
                if let Ok(Some(row)) = ctx
                    .service
                    .find_one_by_id(
                        ctx.table,
                        id,
                        Some(&select),
                        &InteractionProps::root_no_hooks(),
                    )
                    .await
                {
                    if let Some(mut health_obj) = row
                        .get("serverSendingHealth")
                        .and_then(Value::as_object)
                        .cloned()
                    {
                        let mut changed = false;
                        for ch in &reset_channels {
                            if health_obj.remove(*ch).is_some() {
                                changed = true;
                            }
                        }
                        if changed {
                            let mut patch = Map::new();
                            patch.insert(
                                "serverSendingHealth".to_string(),
                                Value::Object(health_obj),
                            );
                            let mut upd =
                                UpdateBy::by_id(id, patch, InteractionProps::root_no_hooks());
                            upd.limit = 1;
                            if let Err(err) = ctx.service.update_by(ctx.table, upd).await {
                                warn!(
                                    error = %err,
                                    "failed to reset serverSendingHealth after channel settings update"
                                );
                            }
                        }
                    }
                }
            }
        }

        // The settings a master admin changed, by name, for OneUptime Health.
        let remembered = on_update.carry_forward.take::<SettingsBefore>();
        record_settings_saved(
            ctx,
            self.change_log.as_ref(),
            &on_update.update_by.props,
            remembered,
            updated_ids,
            self.app_version
                .as_deref()
                .unwrap_or(ou_config::BUILD_VERSION),
        )
        .await;

        Ok(())
    }
}
