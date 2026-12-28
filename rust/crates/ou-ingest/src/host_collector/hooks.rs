//! Collector Configs: their YAML is checked on every save ([`policy`](super::policy)) and
//! every change to it becomes a version (Node's `HostCollectorConfigService`).
//!
//! - Create: an empty config starts as OneUptime's default for its system; it is version 1.
//! - Update: a changed YAML is version n + 1. Saving the YAML of an older version is how that
//!   version is put back, and the new version says so. The number and the hash are written
//!   once the caller has passed every check (`on_create_permitted`, `on_update_permitted`):
//!   no caller writes them.

use super::defaults::{default_host_collector_config, ALL_HOST_FEATURES};
use super::policy::{check_host_collector_config, describe_config_problems};
use super::{
    host_collector_config_hash, host_collector_config_restored_note, HostCollectorOsType,
    HOST_COLLECTOR_CONFIG_CHANGED_NOTE, HOST_COLLECTOR_CONFIG_CREATED_NOTE,
};
use crate::dsym_hooks::TelemetryDsymHooks;
use async_trait::async_trait;
use ou_db_pg::{
    CreateBy, DbError, HookContext, HookRegistryError, InteractionProps, ModelHooks, OnCreate,
    OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// The table whose hooks these are.
pub const HOST_COLLECTOR_CONFIG_TABLE: &str = "HostCollectorConfig";
/// The table every version of a config is kept in.
pub const HOST_COLLECTOR_CONFIG_VERSION_TABLE: &str = "HostCollectorConfigVersion";

/// Where `on_update_permitted` leaves the version for `on_update_success` to write.
const PENDING_VERSION_KEY: &str = "__hostCollectorConfigPendingVersion";

const OS_TYPE_MESSAGE: &str = "System must be linux, windows, darwin (macOS) or any.";
const NAME_MESSAGE: &str = "Name is required.";
const EMPTY_CONFIG_MESSAGE: &str =
    "A config cannot be empty. To go back to OneUptime's default, delete the config.";
const ONE_AT_A_TIME_MESSAGE: &str = "Change the config of one Collector Config at a time.";

/// Registers the hooks of what a host's collector and an app's build send: the Collector
/// Config's, and a dSYM's.
pub fn register_model_hooks(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    registry.register(
        HOST_COLLECTOR_CONFIG_TABLE,
        Arc::new(HostCollectorConfigHooks),
    )?;
    registry.register("TelemetryDsym", Arc::new(TelemetryDsymHooks))
}

/// The hooks of `HostCollectorConfig`.
#[derive(Debug, Clone, Copy, Default)]
pub struct HostCollectorConfigHooks;

/// The version an update writes, handed from `on_update_permitted` to `on_update_success`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PendingVersion {
    config_id: String,
    project_id: String,
    version_number: i64,
    config_yaml: String,
    config_hash: String,
    change_note: String,
    user_id: Option<String>,
}

/// The config's YAML, or a refusal that says what is wrong with it.
pub fn check_config_yaml(config_yaml: &str) -> Result<(), DbError> {
    let result = check_host_collector_config(config_yaml);
    if result.is_valid() {
        return Ok(());
    }
    Err(DbError::BadData(format!(
        "This config cannot be sent to hosts. {}",
        describe_config_problems(&result.problems, 5)
    )))
}

fn check_os_type(os_type: Option<&Value>) -> Result<(), DbError> {
    match os_type {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(value)) if HostCollectorOsType::from_config_value(value).is_some() => {
            Ok(())
        }
        Some(_) => Err(DbError::BadData(OS_TYPE_MESSAGE.to_string())),
    }
}

/// The name, trimmed, or the refusal of a missing or blank one.
fn trimmed_name(name: Option<&Value>) -> Result<String, DbError> {
    match name {
        Some(Value::String(name)) if !ou_config::js::trim(name).is_empty() => {
            Ok(ou_config::js::trim(name).to_string())
        }
        _ => Err(DbError::BadData(NAME_MESSAGE.to_string())),
    }
}

fn text_of<'a>(row: &'a PgRow, column: &str) -> Option<&'a str> {
    row.get(column).and_then(Value::as_str)
}

fn integer_of(row: &PgRow, column: &str) -> Option<i64> {
    match row.get(column)? {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn no_version_table() -> DbError {
    DbError::Database(format!("no table {HOST_COLLECTOR_CONFIG_VERSION_TABLE}"))
}

impl HostCollectorConfigHooks {
    /// "Put version 3 back" when the YAML is an older version's, else "Changed".
    async fn change_note(
        &self,
        ctx: &HookContext<'_>,
        config_id: &str,
        config_hash: &str,
    ) -> Result<String, DbError> {
        let query = Map::from_iter([
            ("hostCollectorConfigId".to_string(), json!(config_id)),
            ("configHash".to_string(), json!(config_hash)),
        ]);
        let select = Map::from_iter([("versionNumber".to_string(), json!(true))]);
        let sort = Map::from_iter([("versionNumber".to_string(), json!("DESC"))]);
        let found = ctx
            .service
            .find_by(
                ou_db_pg::find_table(HOST_COLLECTOR_CONFIG_VERSION_TABLE)
                    .ok_or_else(no_version_table)?,
                query,
                Some(&select),
                Some(&sort),
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?;
        Ok(found
            .rows
            .first()
            .and_then(|row| integer_of(row, "versionNumber"))
            .filter(|number| *number > 0)
            .map_or_else(
                || HOST_COLLECTOR_CONFIG_CHANGED_NOTE.to_string(),
                host_collector_config_restored_note,
            ))
    }

    /// Writes a version. The config itself is saved whatever happens here: only its history
    /// misses a line (two saves of one config at the same moment both claimed one number),
    /// and hosts still get the config by its hash.
    async fn write_version(&self, ctx: &HookContext<'_>, pending: &PendingVersion) {
        let mut row = Map::from_iter([
            ("projectId".to_string(), json!(pending.project_id)),
            (
                "hostCollectorConfigId".to_string(),
                json!(pending.config_id),
            ),
            ("versionNumber".to_string(), json!(pending.version_number)),
            ("configYaml".to_string(), json!(pending.config_yaml)),
            ("configHash".to_string(), json!(pending.config_hash)),
            ("changeNote".to_string(), json!(pending.change_note)),
        ]);
        if let Some(user_id) = &pending.user_id {
            row.insert("createdByUserId".to_string(), json!(user_id));
        }
        let written = match ou_db_pg::find_table(HOST_COLLECTOR_CONFIG_VERSION_TABLE) {
            Some(table) => ctx
                .service
                .create(table, row, &InteractionProps::root(), vec![])
                .await
                .map(|_| ()),
            None => Err(no_version_table()),
        };
        if let Err(error) = written {
            tracing::error!(
                "HostCollectorConfigService: could not record version {} of config {}: {error}",
                pending.version_number,
                pending.config_id
            );
        }
    }
}

#[async_trait]
impl ModelHooks for HostCollectorConfigHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        check_os_type(data.get("osType"))?;
        let name = trimmed_name(data.get("name"))?;
        data.insert("name".to_string(), Value::String(name));

        let yaml = match data.get("configYaml") {
            Some(Value::String(yaml)) if !ou_config::js::trim(yaml).is_empty() => yaml.clone(),
            _ => {
                let os = data
                    .get("osType")
                    .and_then(Value::as_str)
                    .and_then(HostCollectorOsType::from_config_value)
                    .unwrap_or(HostCollectorOsType::Linux);
                let yaml = default_host_collector_config(Some(os), ALL_HOST_FEATURES).to_string();
                data.insert("configYaml".to_string(), Value::String(yaml.clone()));
                yaml
            }
        };
        check_config_yaml(&yaml)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let data = &mut on_create.create_by.data;
        let hash = host_collector_config_hash(text_of(data, "configYaml").unwrap_or_default());
        data.insert("currentVersionNumber".to_string(), json!(1));
        data.insert("configHash".to_string(), Value::String(hash));
        Ok(())
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let yaml = text_of(&created, "configYaml")
            .filter(|y| !y.is_empty())
            .or_else(|| text_of(&on_create.create_by.data, "configYaml"))
            .unwrap_or_default()
            .to_string();
        let config_id = text_of(&created, "_id").map(str::to_string);
        let project_id = text_of(&created, "projectId")
            .or_else(|| text_of(&on_create.create_by.data, "projectId"))
            .map(str::to_string);
        if let (Some(config_id), Some(project_id)) = (config_id, project_id) {
            if !yaml.is_empty() {
                let pending = PendingVersion {
                    config_id,
                    project_id,
                    version_number: 1,
                    config_hash: host_collector_config_hash(&yaml),
                    config_yaml: yaml,
                    change_note: HOST_COLLECTOR_CONFIG_CREATED_NOTE.to_string(),
                    user_id: on_create.create_by.props.user_id.clone(),
                };
                self.write_version(&ctx, &pending).await;
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // Only this hook says which version the write makes, a stage later: never the request.
        update_by.misc_data_props.remove(PENDING_VERSION_KEY);
        let data = &mut update_by.data;
        check_os_type(data.get("osType"))?;
        if data.contains_key("name") {
            let name = trimmed_name(data.get("name"))?;
            data.insert("name".to_string(), Value::String(name));
        }
        if data.contains_key("configYaml") {
            match data.get("configYaml") {
                Some(Value::String(yaml)) if !ou_config::js::trim(yaml).is_empty() => {
                    check_config_yaml(yaml)?;
                }
                _ => return Err(DbError::BadData(EMPTY_CONFIG_MESSAGE.to_string())),
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    /// A changed YAML becomes the next version, one config at a time: each config's next
    /// number is its own, read from the config the update writes (held to it).
    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let Some(yaml) = text_of(&update_by.data, "configYaml").map(str::to_string) else {
            return Ok(());
        };
        let select = Map::from_iter([
            ("_id".to_string(), json!(true)),
            ("projectId".to_string(), json!(true)),
            ("currentVersionNumber".to_string(), json!(true)),
            ("configHash".to_string(), json!(true)),
        ]);
        let written = ctx
            .service
            .find_one_row_and_hold_update_to_it(ctx.table, update_by, &select)
            .await?;
        if written.writes_more {
            return Err(DbError::BadData(ONE_AT_A_TIME_MESSAGE.to_string()));
        }
        // No config: the update writes none, so there is no version to number.
        let Some(row) = written.row else {
            return Ok(());
        };
        let (Some(config_id), Some(project_id)) =
            (text_of(&row, "_id"), text_of(&row, "projectId"))
        else {
            return Ok(());
        };
        let config_hash = host_collector_config_hash(&yaml);
        if text_of(&row, "configHash") == Some(config_hash.as_str()) {
            return Ok(());
        }
        let current = integer_of(&row, "currentVersionNumber")
            .filter(|n| *n != 0)
            .unwrap_or(1);
        let version_number = current + 1;
        let change_note = self.change_note(&ctx, config_id, &config_hash).await?;
        let pending = PendingVersion {
            config_id: config_id.to_string(),
            project_id: project_id.to_string(),
            version_number,
            config_yaml: yaml,
            config_hash: config_hash.clone(),
            change_note,
            user_id: update_by.props.user_id.clone(),
        };
        update_by
            .data
            .insert("currentVersionNumber".to_string(), json!(version_number));
        update_by
            .data
            .insert("configHash".to_string(), Value::String(config_hash));
        let pending = serde_json::to_value(&pending)
            .map_err(|error| DbError::Database(format!("pending version: {error}")))?;
        update_by
            .misc_data_props
            .insert(PENDING_VERSION_KEY.to_string(), pending);
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let pending = on_update
            .update_by
            .misc_data_props
            .remove(PENDING_VERSION_KEY)
            .and_then(|value| serde_json::from_value::<PendingVersion>(value).ok());
        if let Some(pending) = pending {
            // Only when the update wrote the config the version is of.
            if updated_ids
                .iter()
                .any(|id| id.to_string() == pending.config_id)
            {
                self.write_version(&ctx, &pending).await;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_version_table_reports_expected_table_name() {
        let err = no_version_table();
        assert!(matches!(
            err,
            DbError::Database(ref msg) if msg.contains(HOST_COLLECTOR_CONFIG_VERSION_TABLE)
        ));
    }
}
