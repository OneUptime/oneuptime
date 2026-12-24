//! An AI connection is saved with what it can be read with (`LlmObservabilityConnectionService`):
//! a provider OneUptime knows, every setting and credential the provider needs and none it does
//! not have. Saved without, it brings in nothing, and only its next read would say so.

use super::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy};
use crate::llm_connections::{merge_secrets, validate_settings, TestedProvider};
use async_trait::async_trait;
use ou_model_hooks::js;
use ou_security_connectors::settings::parse_json_object;
use serde_json::{Map, Value};

const PROVIDER_REFUSAL: &str =
    "Provider must be one of the AI providers and AI tools OneUptime can connect to.";
const READERS_REFUSAL: &str = "Who can read conversations must be 'admins' or 'everyone'.";

/// The hooks of `LlmObservabilityConnection`. What becomes of a changed connection's readings
/// is `ou-domain-core`'s, whose hooks run after these.
#[derive(Debug, Clone, Copy, Default)]
pub struct LlmConnectionHooks;

#[async_trait]
impl ModelHooks for LlmConnectionHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        settle_new(&mut create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_readers(update_by.data.get("conversationReaders"))?;
        let is_written = |column: &str| update_by.data.contains_key(column);
        if !is_written("config") && !is_written("secrets") {
            return Ok(OnUpdate::new(update_by));
        }
        let columns = ["provider", "config", "secrets"];
        let select = Map::from_iter(columns.map(|column| (column.to_string(), Value::Bool(true))));
        let stored = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        for connection in &stored {
            settle_changed(connection, &mut update_by.data)?;
        }
        Ok(OnUpdate::new(update_by))
    }
}

fn check_readers(readers: Option<&Value>) -> Result<(), DbError> {
    let is_known = |readers: &Value| matches!(readers.as_str(), Some("admins" | "everyone"));
    if readers.is_none_or(is_known) {
        return Ok(());
    }
    Err(DbError::BadData(READERS_REFUSAL.to_string()))
}

fn provider_of(connection: &PgRow) -> Result<TestedProvider, DbError> {
    connection
        .get("provider")
        .and_then(Value::as_str)
        .and_then(TestedProvider::of)
        .ok_or_else(|| DbError::BadData(PROVIDER_REFUSAL.to_string()))
}

/// The object `connection` holds under `column`; none is an empty one.
fn object_in(connection: &PgRow, column: &str, label: &str) -> Result<Map<String, Value>, DbError> {
    parse_json_object(connection.get(column), label).map_err(DbError::BadData)
}

fn settle_new(connection: &mut PgRow) -> Result<(), DbError> {
    let provider = provider_of(connection)?;
    let config = object_in(connection, "config", "Settings")?;
    let secrets = object_in(connection, "secrets", "Credentials")?;
    check_readers(connection.get("conversationReaders"))?;
    let settings = validate_settings(provider, config, secrets, true).map_err(DbError::BadData)?;
    let name = connection.get("name").and_then(Value::as_str).unwrap_or("");
    if js::trim(name).is_empty() {
        let title = Value::String(provider.title().to_string());
        connection.insert("name".to_string(), title);
    }
    connection.insert("config".to_string(), Value::Object(settings.config));
    let secrets = Value::Object(settings.secrets).to_string();
    connection.insert("secrets".to_string(), Value::String(secrets));
    Ok(())
}

/// Checks what `stored` becomes with what is `written` over it.
fn settle_changed(stored: &PgRow, written: &mut PgRow) -> Result<(), DbError> {
    let provider = provider_of(stored)?;
    let mut config = object_in(stored, "config", "Settings")?;
    config.extend(object_in(written, "config", "Settings")?);
    let secrets = merge_secrets(
        provider,
        &object_in(stored, "secrets", "Credentials")?,
        &object_in(written, "secrets", "Credentials")?,
    )
    .map_err(DbError::BadData)?;
    let settings = validate_settings(provider, config, secrets, true).map_err(DbError::BadData)?;
    if written.contains_key("config") {
        written.insert("config".to_string(), Value::Object(settings.config));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    fn refusal(settled: Result<(), DbError>) -> String {
        settled
            .err()
            .map_or_else(String::new, |error| error.to_string())
    }

    #[test]
    fn a_new_connection_has_what_it_reads_with() -> Result<(), DbError> {
        for (connection, refused) in [
            (json!({ "provider": "acme" }), PROVIDER_REFUSAL),
            (json!({}), PROVIDER_REFUSAL),
            (
                json!({ "provider": "openai", "secrets": "" }),
                "Admin key is required for OpenAI.",
            ),
            (
                json!({ "provider": "openai", "secrets": { "a": 1 } }),
                "Credentials contains an unknown setting \"a\" for OpenAI.",
            ),
            (
                json!({ "provider": "openai", "config": "[]" }),
                "Settings must be a JSON object.",
            ),
            (
                json!({ "provider": "openai", "conversationReaders": "" }),
                READERS_REFUSAL,
            ),
        ] {
            assert_eq!(refusal(settle_new(&mut row(connection))), refused);
        }
        let mut bedrock = row(json!({
            "provider": "aws-bedrock",
            "name": "  ",
            "config": { "accessKeyId": "AKIAEXAMPLEEXAMPLE01" },
            "secrets": { "secretAccessKey": "0123456789012345678901234567890123456789" },
            "conversationReaders": "admins",
        }));
        settle_new(&mut bedrock)?;
        assert_eq!(bedrock["name"], "Amazon Bedrock");
        // The Region the form starts with, for a client that sends none.
        assert_eq!(bedrock["config"]["regions"], "us-east-1");
        Ok(())
    }

    #[test]
    fn a_changed_connection_is_checked_with_what_it_keeps() -> Result<(), DbError> {
        let stored = row(json!({
            "provider": "aws-bedrock",
            "config": { "accessKeyId": "AKIAEXAMPLEEXAMPLE01", "regions": "eu-west-1" },
            "secrets": "{\"secretAccessKey\":\"0123456789012345678901234567890123456789\"}",
        }));
        let mut regions = row(json!({ "config": { "regions": "us-west-2" } }));
        settle_changed(&stored, &mut regions)?;
        assert_eq!(
            regions["config"],
            json!({ "accessKeyId": "AKIAEXAMPLEEXAMPLE01", "regions": "us-west-2" })
        );
        let mut without_key = row(json!({ "secrets": { "secretAccessKey": null } }));
        assert_eq!(
            refusal(settle_changed(&stored, &mut without_key)),
            "Secret access key is required for Amazon Bedrock."
        );
        Ok(())
    }
}
