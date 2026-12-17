//! `SecurityTelemetrySource` model hooks (`SecurityTelemetrySourceService.ts`): a project has one
//! source of each kind of telemetry the security scan reads, on unless said, and it reads from the
//! moment it is turned on - when it is made, and each time it is turned back on, with the last
//! error cleared - never the telemetry of before.

use super::common::{id_of, select, table};
use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use ou_db_pg::{CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, UpdateBy};
use serde_json::{json, Map, Value};

/// The kinds of telemetry a source reads (`SecurityTelemetrySourceKind`).
pub const SECURITY_TELEMETRY_SOURCE_KINDS: [&str; 5] = [
    "traces",
    "network-flows",
    "audit-log",
    "rum-sessions",
    "cloud-audit",
];

fn now_text() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Model hooks for `SecurityTelemetrySource` (`SecurityTelemetrySourceService`).
#[derive(Debug, Clone, Default)]
pub struct SecurityTelemetrySourceHooks;

#[async_trait]
impl ModelHooks for SecurityTelemetrySourceHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(project_id) = id_of(&create_by.data, "projectId") else {
            return Err(DbError::BadData("A project is required.".to_string()));
        };
        let kind = create_by
            .data
            .get("kind")
            .and_then(Value::as_str)
            .filter(|kind| SECURITY_TELEMETRY_SOURCE_KINDS.contains(kind))
            .map(str::to_string)
            .ok_or_else(|| {
                DbError::BadData(
                    "Say which telemetry to read: traces, network-flows, audit-log, rum-sessions or cloud-audit."
                        .to_string(),
                )
            })?;
        let existing = ctx
            .service
            .find_by(
                table("SecurityTelemetrySource")?,
                Map::from_iter([
                    ("projectId".to_string(), json!(project_id)),
                    ("kind".to_string(), json!(kind)),
                ]),
                Some(&select(&["_id"])),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?;
        if !existing.rows.is_empty() {
            return Err(DbError::BadData(
                "This telemetry is already a security source in this project. Turn the existing one on or off instead."
                    .to_string(),
            ));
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
        on_create
            .create_by
            .data
            .insert("cursor".to_string(), json!(now_text()));
        Ok(())
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.data.get("isEnabled") == Some(&Value::Bool(true)) {
            update_by
                .data
                .insert("cursor".to_string(), json!(now_text()));
            update_by.data.insert("lastError".to_string(), Value::Null);
        }
        Ok(())
    }
}
