//! `SecurityEventDestination` model hooks (`SecurityEventDestinationService.ts`): a destination
//! that saves is one the forwarder can send to. Its settings are held to the SIEM's entry in the
//! destination catalog and to the SIEM's own rules, and the addresses typed in it to what the
//! server may reach, when it is saved, so a wrong key or address is said on the form rather than
//! on the destination an hour later. Its credentials are written, never read back, and an edit's
//! are merged over the stored ones (a value replaces the stored one, `""` or none keeps it,
//! `null` takes it away). What it sends is the detections or every event, its SIEM is fixed once
//! it is made, and it sends what arrives from the moment it is saved, never the project's
//! history. What arrives while it is turned off is not sent once it is on again.

use super::common::select;
use super::egress::Egress;
use crate::security_event_forward::catalog::{
    changed_settings, destination_definition, validate_settings_of, DestinationDefinition,
};
use crate::security_event_forward::turned_off::noted_sql;
use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate, UpdateBy,
};
use ou_security::log_parsers::js::js_trim;
use ou_security_connectors::catalog::FieldKind;
use ou_security_connectors::settings::parse_json_object;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// What a destination sends when its form says nothing (`DEFAULT_SECURITY_EVENT_DESTINATION_SCOPE`).
pub const DEFAULT_SEND_SCOPE: &str = "detections";
/// What a destination may send (`SecurityEventDestinationScope`): the detections, or every event.
const SEND_SCOPES: [&str; 2] = ["detections", "all-events"];

/// What a destination asked to send something else is told.
pub const SEND_SCOPE_REFUSED: &str = "What to send must be 'detections' or 'all-events'.";
/// What an update naming a destination's SIEM is told.
pub const PROVIDER_FIXED: &str =
    "The provider of a destination cannot be changed. Create a new destination instead.";
/// What an update of the settings of more than one destination is told.
pub const ONE_DESTINATION_AT_A_TIME: &str =
    "Configuration and credentials can only be updated one destination at a time.";
/// What an update of a destination that is gone is told.
pub const DESTINATION_GONE: &str = "The destination no longer exists.";

fn bad_data(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// Now, as Node's `toISOString` writes it.
fn now_text() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `validateScope`: what to send, when the write says it, is one of the two.
fn validate_scope(value: Option<&Value>) -> Result<(), DbError> {
    match value {
        None => Ok(()),
        Some(Value::String(scope)) if SEND_SCOPES.contains(&scope.as_str()) => Ok(()),
        Some(_) => Err(bad_data(SEND_SCOPE_REFUSED)),
    }
}

/// The id of the one row a write names by its id (`getOneRowIdNamedBy`, then `isValidUUID`).
fn one_row_id(query: &Map<String, Value>) -> Option<Uuid> {
    query
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|id| Uuid::parse_str(js_trim(&id)).ok())
}

/// Model hooks for `SecurityEventDestination` (`SecurityEventDestinationService`).
#[derive(Debug, Clone, Default)]
pub struct SecurityEventDestinationHooks {
    /// What the addresses a destination names are held to.
    egress: Egress,
}

impl SecurityEventDestinationHooks {
    /// The hooks, holding the addresses a destination names to `egress`: a test's.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_egress(egress: Egress) -> Self {
        Self { egress }
    }

    /// `assertUrlsAllowed`: each address the configuration names goes through the egress policy
    /// every outbound connector uses, named as its field is, so an address the server may not
    /// reach is said on the form rather than on every send.
    async fn assert_urls_allowed(
        &self,
        definition: &DestinationDefinition,
        config: &Map<String, Value>,
    ) -> Result<(), DbError> {
        for field in definition.config_fields {
            if field.kind != FieldKind::Url {
                continue;
            }
            let Some(url) = config
                .get(field.key)
                .and_then(Value::as_str)
                .map(js_trim)
                .filter(|url| !url.is_empty())
            else {
                continue;
            };
            self.egress
                .assert_url_allowed(url, field.title)
                .await
                .map_err(bad_data)?;
        }
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for SecurityEventDestinationHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let definition = destination_definition(data.get("provider")).map_err(bad_data)?;
        let config = parse_json_object(data.get("config"), "Configuration").map_err(bad_data)?;
        let secrets = parse_json_object(data.get("secrets"), "Credentials").map_err(bad_data)?;
        validate_scope(data.get("sendScope"))?;
        validate_settings_of(&definition, config.clone(), secrets.clone(), true)
            .map_err(bad_data)?;
        self.assert_urls_allowed(&definition, &config).await?;
        data.insert("config".to_string(), Value::Object(config));
        data.insert(
            "secrets".to_string(),
            Value::String(Value::Object(secrets).to_string()),
        );
        data.entry("sendScope".to_string())
            .or_insert_with(|| json!(DEFAULT_SEND_SCOPE));
        // A destination saved without saying is on: that is why it was saved.
        data.entry("isEnabled".to_string())
            .or_insert(Value::Bool(true));
        Ok(OnCreate::new(create_by))
    }

    /// Sends what arrives from now on, never the project's history: the cursor is OneUptime's to
    /// write, once the caller's columns have let the create through.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        on_create
            .create_by
            .data
            .insert("cursor".to_string(), json!(now_text()));
        Ok(())
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("provider") {
            return Err(bad_data(PROVIDER_FIXED));
        }
        validate_scope(update_by.data.get("sendScope"))?;
        let config_written = update_by.data.contains_key("config");
        if !config_written && !update_by.data.contains_key("secrets") {
            return Ok(OnUpdate::new(update_by));
        }
        let id = one_row_id(&update_by.query).ok_or_else(|| bad_data(ONE_DESTINATION_AT_A_TIME))?;
        let current = ctx
            .service
            .find_one_by_id(
                ctx.table,
                id,
                Some(&select(&["_id", "provider", "config", "secrets"])),
                &InteractionProps::root(),
            )
            .await?
            .filter(|row| {
                row.get("provider")
                    .and_then(Value::as_str)
                    .is_some_and(|provider| !provider.is_empty())
            })
            .ok_or_else(|| bad_data(DESTINATION_GONE))?;
        let definition = destination_definition(current.get("provider")).map_err(bad_data)?;
        let config = parse_json_object(
            if config_written {
                update_by.data.get("config")
            } else {
                current.get("config")
            },
            "Configuration",
        )
        .map_err(bad_data)?;
        let read = |row: &Map<String, Value>, column: &str, label: &str| {
            parse_json_object(row.get(column), label).map_err(bad_data)
        };
        let stored = (
            &read(&current, "config", "Configuration")?,
            &read(&current, "secrets", "Credentials")?,
        );
        let provided = read(&update_by.data, "secrets", "Credentials")?;
        let changed =
            changed_settings(&definition, stored, (config, &provided)).map_err(bad_data)?;
        if config_written {
            self.assert_urls_allowed(&definition, &changed.config)
                .await?;
        }
        update_by
            .data
            .insert("config".to_string(), Value::Object(changed.config));
        update_by.data.insert(
            "secrets".to_string(),
            Value::String(Value::Object(changed.secrets).to_string()),
        );
        Ok(OnUpdate::new(update_by))
    }

    /// Notes on each destination the update turns off, or on again, that and when it did: a run
    /// sends what arrived until then, and nothing of what arrived while it was off.
    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if let Some(is_on) = update_by.data.get("isEnabled").and_then(Value::as_bool) {
            let noted = noted_sql(is_on, Utc::now());
            update_by
                .row_write_sql
                .insert("lastSendResult".to_string(), noted);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_to_send_is_the_detections_or_every_event() {
        assert!(validate_scope(None).is_ok());
        assert!(validate_scope(Some(&json!("detections"))).is_ok());
        assert!(validate_scope(Some(&json!("all-events"))).is_ok());
        for refused in [json!("everything"), json!(""), Value::Null, json!(1)] {
            assert!(
                matches!(validate_scope(Some(&refused)), Err(DbError::BadData(message)) if message == SEND_SCOPE_REFUSED),
                "{refused}"
            );
        }
    }

    #[test]
    fn an_update_names_one_destination_by_its_id() {
        let id = Uuid::new_v4();
        let query = |value: Value| Map::from_iter([("_id".to_string(), value)]);
        assert_eq!(one_row_id(&query(json!(id.to_string()))), Some(id));
        assert_eq!(
            one_row_id(&query(
                json!({ "_type": "ObjectID", "value": id.to_string() })
            )),
            Some(id)
        );
        assert_eq!(one_row_id(&query(json!("not-an-id"))), None);
        assert_eq!(one_row_id(&query(json!(["a", "b"]))), None);
        assert_eq!(one_row_id(&Map::new()), None);
    }
}
