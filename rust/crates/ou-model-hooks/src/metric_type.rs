//! Hooks for `MetricType` (Node's `MetricTypeService`).
//!
//! Bumps the Valkey `metric-type-catalog-generation` generation token for each affected project
//! on create, update, and delete so metric catalog readers across replicas refresh immediately.

use crate::cache_generations::{bump_cache_generations, DEFAULT_GENERATION_TTL};
use crate::deps::HookCache;
use async_trait::async_trait;
use ou_db_pg::{
    CarryForward, DbError, DeleteBy, HookContext, ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow,
    UpdateBy,
};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

/// Valkey cache generation namespace matching `MetricTypeService.ts`.
pub const METRIC_TYPE_CATALOG_GENERATION_NAMESPACE: &str = "metric-type-catalog-generation";

/// Model hooks for `MetricType`.
#[derive(Clone, Default)]
pub struct MetricTypeHooks {
    cache: Option<Arc<dyn HookCache>>,
}

impl std::fmt::Debug for MetricTypeHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MetricTypeHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl MetricTypeHooks {
    /// Creates `MetricTypeHooks` with an optional Valkey `cache`.
    pub fn new(cache: Option<Arc<dyn HookCache>>) -> Self {
        Self { cache }
    }

    async fn bump_projects(&self, project_ids: impl IntoIterator<Item = String>) {
        let Some(cache) = self.cache.as_deref() else {
            return;
        };
        let normalized: Vec<String> = project_ids
            .into_iter()
            .map(|id| id.trim().to_ascii_lowercase())
            .filter(|id| !id.is_empty())
            .collect();
        bump_cache_generations(
            cache,
            METRIC_TYPE_CATALOG_GENERATION_NAMESPACE,
            normalized,
            DEFAULT_GENERATION_TTL,
        )
        .await;
    }
}

fn project_ids_from_rows(rows: &[PgRow]) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for row in rows {
        if let Some(pid) = row.get("projectId").and_then(Value::as_str) {
            let norm = pid.trim().to_ascii_lowercase();
            if !norm.is_empty() {
                ids.insert(norm);
            }
        }
    }
    ids.into_iter().collect()
}

#[async_trait]
impl ModelHooks for MetricTypeHooks {
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let pid = created
            .get("projectId")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .or_else(|| {
                on_create
                    .create_by
                    .data
                    .get("projectId")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
            })
            .or_else(|| on_create.create_by.props.normalized_tenant_id());

        if let Some(project_id) = pid {
            self.bump_projects([project_id]).await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let mut pids = project_ids_from_rows(&rows);
        if pids.is_empty() {
            if let Some(pid) = update_by
                .query
                .get("projectId")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .or_else(|| update_by.props.normalized_tenant_id())
            {
                pids.push(pid);
            }
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(pids),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(pids) = on_update.carry_forward.get::<Vec<String>>() {
            self.bump_projects(pids.iter().cloned()).await;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let mut pids = project_ids_from_rows(&rows);
        if pids.is_empty() {
            if let Some(pid) = delete_by
                .query
                .get("projectId")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .or_else(|| delete_by.props.normalized_tenant_id())
            {
                pids.push(pid);
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(pids),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(pids) = on_delete.carry_forward.get::<Vec<String>>() {
            self.bump_projects(pids.iter().cloned()).await;
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(pids) = on_delete.carry_forward.get::<Vec<String>>() {
            self.bump_projects(pids.iter().cloned()).await;
        }
        Ok(())
    }
}
