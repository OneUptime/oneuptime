//! What was changed about session replay holds at once. Every server keeps the policy of an
//! application for a minute (`ou_ingest::replay_policy`), and only for as long as the generation
//! of its project's settings is the one it was read under. A new generation starts when a setting
//! of one of the project's applications changes, when one is deleted, and when the project's own
//! switch is turned: the next request of any recorder of the project then reads its policy again.

use crate::cache_generations::{bump_cache_generations, DEFAULT_GENERATION_TTL};
use crate::deps::{HookCache, ModelHookDeps};
use async_trait::async_trait;
use ou_db_pg::{
    CarryForward, DbError, DeleteBy, FindBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnDelete, OnUpdate, PgHookRegistry, PgRow,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// The generations of the projects' session replay settings, each under its project's id.
pub const REPLAY_SETTINGS_NAMESPACE: &str = "session-replay-settings";

/// How the columns that a policy is made of start.
const POLICY_COLUMNS: [&str; 4] = [
    "isProductAnalytics",
    "isSessionReplay",
    "productAnalytics",
    "sessionReplay",
];

/// What starts a new generation of a project's settings.
#[derive(Clone)]
struct ReplaySettings {
    cache: Arc<dyn HookCache>,
}

impl fmt::Debug for ReplaySettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReplaySettings").finish_non_exhaustive()
    }
}

impl ReplaySettings {
    /// Has every server read the policies of `projects` again.
    async fn changed_in(&self, projects: BTreeSet<String>) {
        let (cache, namespace) = (self.cache.as_ref(), REPLAY_SETTINGS_NAMESPACE);
        bump_cache_generations(cache, namespace, projects, DEFAULT_GENERATION_TTL).await;
    }
}

/// The projects of `applications`: the one the caller works in, or else the ones the rows name.
async fn projects_of(
    ctx: HookContext<'_>,
    props: &InteractionProps,
    applications: &[Uuid],
) -> Result<BTreeSet<String>, DbError> {
    if let Some(project) = props.normalized_tenant_id() {
        return Ok(BTreeSet::from([project]));
    }
    let ids = json!({"_type": "Includes", "value": applications});
    let query = Map::from_iter([("_id".to_string(), ids)]);
    let mut find_by = FindBy::new(query, InteractionProps::root_no_hooks());
    find_by.select = Some(Map::from_iter([(
        "projectId".to_string(),
        Value::Bool(true),
    )]));
    let found = ctx.service.find_with(ctx.table, find_by).await?;
    Ok(found.rows.iter().filter_map(project_of).collect())
}

/// The project of an application.
fn project_of(application: &PgRow) -> Option<String> {
    let project = application.get("projectId")?.as_str()?;
    Some(project.to_string())
}

/// The projects of the applications a delete removes, for a caller who works in none.
struct DeletedIn(BTreeSet<String>);

/// The hooks of a RUM application's session replay settings (`invalidateSessionReplayPolicy`).
#[derive(Debug, Clone)]
struct ApplicationReplayHooks(ReplaySettings);

#[async_trait]
impl ModelHooks for ApplicationReplayHooks {
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let of_policy =
            |column: &String| POLICY_COLUMNS.iter().any(|start| column.starts_with(start));
        if !on_update.update_by.data.keys().any(of_policy) {
            return Ok(());
        }
        match projects_of(ctx, &on_update.update_by.props, updated_ids).await {
            Ok(projects) => self.0.changed_in(projects).await,
            // The settings are saved: that does not fail for it.
            Err(error) => {
                tracing::warn!(%error, "The projects of changed RUM applications could not be read. Every server goes by their old session replay settings for up to a minute.");
            }
        }
        Ok(())
    }

    /// Once an application is gone, nothing says which project it was in.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if delete_by.props.normalized_tenant_id().is_some() {
            return Ok(OnDelete::new(delete_by));
        }
        let columns = ["_id", "projectId"].map(|name| (name.to_string(), Value::Bool(true)));
        let columns = Map::from_iter(columns);
        let applications = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &columns)
            .await?;
        let deleted_in = DeletedIn(applications.iter().filter_map(project_of).collect());
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(deleted_in),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if deleted_ids.is_empty() {
            return Ok(());
        }
        let projects = match on_delete.delete_by.props.normalized_tenant_id() {
            Some(project) => BTreeSet::from([project]),
            None => {
                let deleted_in = on_delete.carry_forward.take::<DeletedIn>();
                deleted_in
                    .map(|DeletedIn(projects)| projects)
                    .unwrap_or_default()
            }
        };
        self.0.changed_in(projects).await;
        Ok(())
    }
}

/// The hooks of a project's own switch.
#[derive(Debug, Clone)]
struct ProjectReplayHooks(ReplaySettings);

#[async_trait]
impl ModelHooks for ProjectReplayHooks {
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let written = &on_update.update_by.data;
        if written.contains_key("isSessionReplayAllowed") {
            let projects = updated_ids.iter().map(Uuid::to_string).collect();
            self.0.changed_in(projects).await;
        }
        Ok(())
    }
}

/// Registers both. A server without a cache has nobody to tell.
pub(crate) fn register_replay_gate_hooks(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
) -> Result<(), HookRegistryError> {
    let Some(cache) = deps.cache.clone() else {
        return Ok(());
    };
    let settings = ReplaySettings { cache };
    let applications = Arc::new(ApplicationReplayHooks(settings.clone()));
    registry.register_additional("RumApplication", applications)?;
    registry.register_additional("Project", Arc::new(ProjectReplayHooks(settings)))
}
