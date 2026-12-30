//! Hooks for `MetricType` (Node's `MetricTypeService`).
//!
//! Bumps the Valkey `metric-type-catalog-generation` generation token for each affected project
//! on create, update, and delete so metric catalog readers across replicas refresh immediately.

use crate::cache_generations::{bump_cache_generations, DEFAULT_GENERATION_TTL};
use crate::deps::HookCache;
use crate::service_references::{distinct_projects, project_column};
use async_trait::async_trait;
use ou_db_pg::{
    CarryForward, DbError, DeleteBy, HookContext, ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow,
    UpdateBy,
};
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

    /// Has every server read the metrics of `projects` again.
    async fn bump_projects(&self, projects: &[String]) {
        let Some(cache) = self.cache.as_deref() else {
            return;
        };
        bump_cache_generations(
            cache,
            METRIC_TYPE_CATALOG_GENERATION_NAMESPACE,
            projects,
            DEFAULT_GENERATION_TTL,
        )
        .await;
    }
}

#[async_trait]
impl ModelHooks for MetricTypeHooks {
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let projects = distinct_projects(std::slice::from_ref(&created));
        self.bump_projects(&projects).await;
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &project_column())
            .await?;
        let projects = CarryForward::new(distinct_projects(&rows));
        Ok(OnUpdate::with_carry_forward(update_by, projects))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(projects) = on_update.carry_forward.get::<Vec<String>>() {
            self.bump_projects(projects).await;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &project_column())
            .await?;
        let projects = CarryForward::new(distinct_projects(&rows));
        Ok(OnDelete::with_carry_forward(delete_by, projects))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(projects) = on_delete.carry_forward.get::<Vec<String>>() {
            self.bump_projects(projects).await;
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}
