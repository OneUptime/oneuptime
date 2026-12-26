//! Session replay that is switched off stops at once (Node's `SessionReplayGateCacheStore`).
//! Every server keeps an application's settings for a minute. Switching the recording off, for
//! an application or for its whole project, and deleting an application do not wait for that:
//! they set the project's kill key, which every server asks for every few seconds. Any other
//! change of these settings takes the key away, so what is switched on again is recorded. The
//! servers that hear of a change, this one first, forget the settings they keep.

use crate::cache_generations::CACHE_GENERATIONS_PUBSUB_CHANNEL;
use crate::deps::{HookCache, ModelHookDeps};
use async_trait::async_trait;
use ou_cache::generations::dispatch_bump_message;
use ou_db_pg::{
    CarryForward, DbError, DeleteBy, FindBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnDelete, OnUpdate, PgHookRegistry, PgRow,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// What a change of a project's session replay settings is announced under.
pub const REPLAY_SETTINGS_NAMESPACE: &str = "session-replay-settings";
/// The kill key's prefix; the project's id follows (`KILL_KEY_PREFIX`).
const KILL_KEY_PREFIX: &str = "replay:gate:off:";
/// How long a kill key stays: longer than a server keeps the settings (`KILL_KEY_TTL_SECONDS`).
const KILL_KEY_TTL: Duration = Duration::from_secs(120);

/// Whether an application is recorded, and whether a project allows it.
const APPLICATION_SWITCH: &str = "isSessionReplayEnabled";
const PROJECT_SWITCH: &str = "isSessionReplayAllowed";

/// The kill key of a project.
pub fn kill_key(project_id: &str) -> String {
    format!("{KILL_KEY_PREFIX}{project_id}")
}

/// What tells the servers that a project's session replay settings changed.
#[derive(Clone)]
struct ReplayGate {
    cache: Arc<dyn HookCache>,
}

impl fmt::Debug for ReplayGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReplayGate").finish_non_exhaustive()
    }
}

impl ReplayGate {
    /// Has the servers go by what is stored for `project` now. A server that cannot be told goes
    /// by what it keeps for a minute at most, so the write itself does not fail.
    async fn settings_changed(&self, project: &str, is_off: bool) {
        let key = kill_key(project);
        let written = if is_off {
            self.cache.set(&key, "1".to_string(), KILL_KEY_TTL).await
        } else {
            self.cache.delete(&key).await
        };
        let change = Uuid::new_v4().to_string();
        let message = json!([REPLAY_SETTINGS_NAMESPACE, project, change]).to_string();
        dispatch_bump_message(&message);
        let channel = CACHE_GENERATIONS_PUBSUB_CHANNEL;
        let announced = self.cache.publish(channel, message).await;
        for failed in [written, announced] {
            if let Err(error) = failed {
                tracing::warn!(
                    project,
                    %error,
                    "The other servers could not be told that a project's session replay settings changed. They go by the old ones for up to a minute."
                );
            }
        }
    }

    /// The same for the projects of `applications`: the one the caller works in, or else the
    /// ones the rows name.
    async fn applications_changed(
        &self,
        ctx: HookContext<'_>,
        props: &InteractionProps,
        applications: &[Uuid],
        is_off: bool,
    ) {
        let projects = match props.normalized_tenant_id() {
            Some(project) => BTreeSet::from([project]),
            None => projects_of(ctx, applications)
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "The projects of changed RUM applications could not be read. Every server goes by their old session replay settings for up to a minute.");
                    BTreeSet::new()
                }),
        };
        for project in projects {
            self.settings_changed(&project, is_off).await;
        }
    }
}

/// The projects of `applications`.
async fn projects_of(
    ctx: HookContext<'_>,
    applications: &[Uuid],
) -> Result<BTreeSet<String>, DbError> {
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
struct ApplicationReplayHooks(ReplayGate);

#[async_trait]
impl ModelHooks for ApplicationReplayHooks {
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let written = &on_update.update_by.data;
        let is_of_replay =
            |column: &String| column.starts_with("sessionReplay") || column == APPLICATION_SWITCH;
        if !written.keys().any(is_of_replay) {
            return Ok(());
        }
        let is_off = written.get(APPLICATION_SWITCH) == Some(&Value::Bool(false));
        let props = &on_update.update_by.props;
        self.0
            .applications_changed(ctx, props, updated_ids, is_off)
            .await;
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

    /// What a deleted application records stops as if it had been switched off.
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
        for project in projects {
            self.0.settings_changed(&project, true).await;
        }
        Ok(())
    }
}

/// The hooks of a project's own switch.
#[derive(Debug, Clone)]
struct ProjectReplayHooks(ReplayGate);

#[async_trait]
impl ModelHooks for ProjectReplayHooks {
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(is_allowed) = on_update.update_by.data.get(PROJECT_SWITCH) else {
            return Ok(());
        };
        let is_off = is_allowed != &Value::Bool(true);
        for project in updated_ids {
            self.0.settings_changed(&project.to_string(), is_off).await;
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
    let gate = ReplayGate { cache };
    let applications = Arc::new(ApplicationReplayHooks(gate.clone()));
    registry.register_additional("RumApplication", applications)?;
    registry.register_additional("Project", Arc::new(ProjectReplayHooks(gate)))
}
