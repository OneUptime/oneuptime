//! Hooks for `WorkspaceProjectAuthToken` (Node's `WorkspaceProjectAuthTokenService`).
//!
//! - On delete: holds the delete to matched rows (`projectId`, `workspaceType`) and cascades a
//!   root delete on `WorkspaceUserAuthToken` matching each `(projectId, workspaceType)`.
//! - On read: strips legacy server-only keys (`appAccessToken`, `appAccessTokenExpiresAt`,
//!   `lastAppTokenIssuedAt`) from `miscData` for EVERY caller, including `is_root`.

use async_trait::async_trait;
use ou_db_pg::{
    DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnDelete, OnFind, PgRow,
};
use ou_schema_ir::find_pg_table;
use serde_json::{Map, Value};
use std::collections::BTreeSet;

/// Legacy server-only `miscData` keys stripped on every read (`LegacyServerOnlyMiscDataKeys`).
pub const LEGACY_SERVER_ONLY_MISC_DATA_KEYS: &[&str] = &[
    "appAccessToken",
    "appAccessTokenExpiresAt",
    "lastAppTokenIssuedAt",
];

/// Model hooks for `WorkspaceProjectAuthToken`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WorkspaceProjectAuthTokenHooks;

#[async_trait]
impl ModelHooks for WorkspaceProjectAuthTokenHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
            ("workspaceType".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;

        let mut pairs: BTreeSet<(String, String)> = BTreeSet::new();
        for row in &rows {
            if let (Some(project_id), Some(workspace_type)) = (
                row.get("projectId").and_then(Value::as_str),
                row.get("workspaceType").and_then(Value::as_str),
            ) {
                if !project_id.is_empty() && !workspace_type.is_empty() {
                    pairs.insert((project_id.to_string(), workspace_type.to_string()));
                }
            }
        }

        if let Some(user_token_table) = find_pg_table("WorkspaceUserAuthToken") {
            for (project_id, workspace_type) in pairs {
                let mut query = Map::new();
                query.insert("projectId".to_string(), Value::String(project_id));
                query.insert("workspaceType".to_string(), Value::String(workspace_type));
                ctx.service
                    .delete_by(
                        user_token_table,
                        DeleteBy::new(query, InteractionProps::root()),
                    )
                    .await?;
            }
        }

        Ok(OnDelete::new(delete_by))
    }

    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        _on_find: &mut OnFind,
        mut rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        for row in &mut rows {
            if let Some(Value::Object(misc_data)) = row.get_mut("miscData") {
                for key in LEGACY_SERVER_ONLY_MISC_DATA_KEYS {
                    misc_data.remove(*key);
                }
            }
        }
        Ok(rows)
    }
}
