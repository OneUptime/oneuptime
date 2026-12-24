//! A project's own call and SMS settings (`ProjectCallSMSConfigService`): the provider, what a
//! Twilio account is used for, its numbers and its voice are held to the rules of the server's
//! own settings. What the other providers need is checked by the hook that keeps their settings.

use super::validation::{
    check_project_provider, check_twilio_use, settle_call_voice, twilio_missing_number_error,
    twilio_update_error, validate_twilio_sms_numbers,
};
use async_trait::async_trait;
use ou_db_pg::{
    unwrap_typed_wire_scalar, CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate,
    PgRow, UpdateBy,
};
use serde_json::Value;

/// A project's columns of the use and the numbers, with the names the server's settings have.
const USE_AND_NUMBERS: [(&str, &str); 3] = [
    ("usedFor", "twilioUsedFor"),
    ("twilioPrimaryPhoneNumber", "twilioPrimaryPhoneNumber"),
    ("twilioSmsPhoneNumbers", "twilioSmsPhoneNumbers"),
];

/// The use and the numbers `config` holds or writes, as the server's rules read them.
fn use_and_numbers(config: &PgRow) -> Result<PgRow, DbError> {
    let mut named = PgRow::new();
    for (column, servers) in USE_AND_NUMBERS {
        if let Some(value) = config.get(column) {
            named.insert(servers.to_string(), unwrap_typed_wire_scalar(value)?);
        }
    }
    Ok(named)
}

/// Whether `config` sends through Twilio, as one that names no provider does.
fn is_twilio(config: &PgRow) -> bool {
    matches!(
        config.get("providerType").and_then(Value::as_str),
        None | Some("Twilio")
    )
}

pub(crate) struct ProjectCallSmsHooks;

#[async_trait]
impl ModelHooks for ProjectCallSmsHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let config = &mut create_by.data;
        check_project_provider(config.get("providerType"))?;
        check_twilio_use(config.get("usedFor"))?;
        if is_twilio(config) {
            validate_twilio_sms_numbers(config)?;
            settle_call_voice(config)?;
            if let Some(refusal) = twilio_missing_number_error(&use_and_numbers(config)?) {
                return Err(DbError::BadData(refusal));
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let written = &mut update_by.data;
        check_project_provider(written.get("providerType"))?;
        validate_twilio_sms_numbers(written)?;
        check_twilio_use(written.get("usedFor"))?;
        settle_call_voice(written)?;

        let changed = use_and_numbers(written)?;
        if changed.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }
        let select = USE_AND_NUMBERS
            .iter()
            .map(|(column, _)| *column)
            .chain(["_id", "providerType"])
            .map(|column| (column.to_string(), Value::Bool(true)))
            .collect();
        let configs = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        for mut config in configs {
            if let Some(provider) = update_by.data.get("providerType") {
                config.insert("providerType".to_string(), provider.clone());
            }
            if !is_twilio(&config) {
                continue;
            }
            if let Some(refusal) = twilio_update_error(&use_and_numbers(&config)?, &changed) {
                return Err(DbError::BadData(refusal));
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}
