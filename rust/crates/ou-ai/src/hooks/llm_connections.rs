//! What is saved of a connection to an AI provider or to a company's AI tool
//! (`LlmObservabilityConnectionService`): the settings and credentials its service takes, with
//! the default of what its form leaves out. What an edit sends replaces the stored settings, so
//! what was emptied is gone; a credential left empty is kept.

use super::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy};
use crate::insights_api::LLM_CONNECTION_PROVIDER_REFUSED_MESSAGE;
use crate::llm_connections::{
    merge_secrets, validate_settings, with_defaults, Settings, TestedProvider,
};
use async_trait::async_trait;
use ou_model_hooks::connections::{find_caller_owned_connection_for_update, name_connection};
use ou_security_connectors::settings::parse_json_object;
use serde_json::{Map, Value};

/// The hooks of `LlmObservabilityConnection`.
#[derive(Debug, Clone, Copy, Default)]
pub struct LlmConnectionHooks;

/// What the reads of an account found: none of it is another account's.
const FOUND_BY_READS: [&str; 4] = [
    "pullState",
    "lastPullResult",
    "lastPulledAt",
    "lastSuccessfulPullAt",
];

fn provider_of(row: &PgRow) -> Result<TestedProvider, DbError> {
    row.get("provider")
        .and_then(Value::as_str)
        .and_then(TestedProvider::of)
        .ok_or_else(|| DbError::BadData(LLM_CONNECTION_PROVIDER_REFUSED_MESSAGE.to_string()))
}

fn read(row: &PgRow, column: &str, label: &str) -> Result<Map<String, Value>, DbError> {
    parse_json_object(row.get(column), label).map_err(DbError::BadData)
}

fn assert_conversation_readers(row: &PgRow) -> Result<(), DbError> {
    match row.get("conversationReaders") {
        None => Ok(()),
        Some(readers) if readers == "admins" || readers == "everyone" => Ok(()),
        Some(_) => Err(DbError::BadData(
            "Who can read conversations must be 'admins' or 'everyone'.".to_string(),
        )),
    }
}

/// What is stored of a connection somebody makes.
fn new_connection(sent: &PgRow) -> Result<Settings, DbError> {
    let provider = provider_of(sent)?;
    let config = read(sent, "config", "Settings")?;
    let secrets = read(sent, "secrets", "Credentials")?;
    assert_conversation_readers(sent)?;
    validate_settings(provider, config, secrets, true).map_err(DbError::BadData)
}

/// What is stored of a connection once `sent` is saved, and whether that may be another account
/// than the stored one: a form sends its settings with every save, a new name alone included.
fn changed_connection(stored: &PgRow, sent: &PgRow) -> Result<(Settings, bool), DbError> {
    let provider = provider_of(stored)?;
    let stored_config = read(stored, "config", "Settings")?;
    let stored_secrets = read(stored, "secrets", "Credentials")?;
    let config = match sent.get("config") {
        Some(_) => read(sent, "config", "Settings")?,
        None => stored_config.clone(),
    };
    let secrets = merge_secrets(
        provider,
        &stored_secrets,
        &read(sent, "secrets", "Credentials")?,
    )
    .map_err(DbError::BadData)?;
    let settings = validate_settings(provider, config, secrets, true).map_err(DbError::BadData)?;
    let is_another = with_defaults(provider, stored_config) != settings.config
        || stored_secrets != settings.secrets;
    Ok((settings, is_another))
}

fn columns_of(settings: Settings) -> [(String, Value); 2] {
    let secrets = Value::Object(settings.secrets).to_string();
    [
        ("config".to_string(), Value::Object(settings.config)),
        ("secrets".to_string(), Value::String(secrets)),
    ]
}

#[async_trait]
impl ModelHooks for LlmConnectionHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let settings = new_connection(&create_by.data)?;
        name_connection(&mut create_by, settings.provider.title().to_string());
        create_by.data.extend(columns_of(settings));
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        assert_conversation_readers(&update_by.data)?;
        let has_settings =
            update_by.data.contains_key("config") || update_by.data.contains_key("secrets");
        if has_settings || update_by.data.contains_key("provider") {
            let held = find_caller_owned_connection_for_update(ctx, &mut update_by, "connection");
            let Some((_, stored)) = held.await? else {
                return Ok(OnUpdate::new(update_by));
            };
            let provider = update_by.data.get("provider");
            if provider.is_some_and(|provider| Some(provider) != stored.get("provider")) {
                return Err(DbError::BadData(
                    "The provider of a connection cannot be changed. Create a new connection instead."
                        .to_string(),
                ));
            }
            if has_settings {
                let (settings, is_another) = changed_connection(&stored, &update_by.data)?;
                update_by.data.extend(columns_of(settings));
                if is_another {
                    // Its first read brings in the days before, as a new connection's does.
                    let nothing = FOUND_BY_READS.map(|column| (column.to_string(), Value::Null));
                    update_by.server_set_columns.extend(nothing);
                }
            }
        }
        if has_settings || update_by.data.get("isEnabled") == Some(&Value::Bool(true)) {
            // It is read again at once, and its last error was about the old settings.
            let now = ["nextPullAt", "lastError"].map(|column| (column.to_string(), Value::Null));
            update_by.server_set_columns.extend(now);
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
#[path = "llm_connections_tests.rs"]
mod tests;
