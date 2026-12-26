//! `SecurityLogSource` model hooks (`SecurityLogSourceService.ts`): "Your logs" is one source per
//! project, on unless said, and it reads from the moment it is turned on - when it is made, and
//! each time it is turned back on, with the last error cleared - never the logs of before. The
//! severity from which its threats open cases is one of four, or none.

use super::common::{id_of, select, settle_case_minimum_severity, table};
use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate, UpdateBy,
};
use serde_json::{json, Map, Value};

/// What a second source of a project is told.
pub const ONE_SOURCE_PER_PROJECT: &str =
    "Your logs are already a security source in this project. Turn the existing one on or off instead.";

fn now_text() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Model hooks for `SecurityLogSource` (`SecurityLogSourceService`).
#[derive(Debug, Clone, Default)]
pub struct SecurityLogSourceHooks;

#[async_trait]
impl ModelHooks for SecurityLogSourceHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(project_id) = id_of(&create_by.data, "projectId") else {
            return Err(DbError::BadData("A project is required.".to_string()));
        };
        settle_case_minimum_severity(&mut create_by.data)?;
        let existing = ctx
            .service
            .find_by(
                table("SecurityLogSource")?,
                Map::from_iter([("projectId".to_string(), json!(project_id))]),
                Some(&select(&["_id"])),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?;
        if !existing.rows.is_empty() {
            return Err(DbError::BadData(ONE_SOURCE_PER_PROJECT.to_string()));
        }
        create_by
            .data
            .entry("isEnabled".to_string())
            .or_insert(Value::Bool(true));
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        // The scan reads what arrives from now on, never the logs of before.
        on_create
            .create_by
            .data
            .insert("cursor".to_string(), json!(now_text()));
        Ok(())
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        settle_case_minimum_severity(&mut update_by.data)?;
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        // Turned (back) on: read from now, and the error of before is no longer what it says.
        if update_by.data.get("isEnabled") == Some(&Value::Bool(true)) {
            update_by
                .data
                .insert("cursor".to_string(), json!(now_text()));
            update_by.data.insert("lastError".to_string(), Value::Null);
        }
        Ok(())
    }
}
