//! `WorkspaceUserGroup:SyncUserGroups` (Node's
//! `Workers/Jobs/WorkspaceUserGroup/SyncUserGroups.ts`): every minute, the
//! on-call user groups - Slack user groups and Microsoft Teams tags - whose
//! next look is due are kept in step with who is on call
//! ([`WorkspaceUserGroupSync::sync_due_groups`]): the ones a roster change
//! made due, and each group again every 15 minutes, to undo a change made to
//! it by hand and to add somebody who has since connected their account.

use std::sync::Arc;

use async_trait::async_trait;
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::ValkeyCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::PgService;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::workspace_user_groups::engine::ProductNameSource;
use ou_notifications::workspace_user_groups::{
    TeamsAppCredentials, WorkspaceUserGroupSync, WORKSPACE_USER_GROUP_SYNC_BATCH_SIZE,
};

use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::{failed, BrandingSource, ExecutorDeps};
use sqlx::PgPool;

/// The product's name as the installation's branding gives it.
#[derive(Debug)]
struct BrandingName(Arc<dyn BrandingSource>);

#[async_trait]
impl ProductNameSource for BrandingName {
    async fn product_name(&self) -> Option<String> {
        self.0.product_name().await
    }
}

/// The groups' engine for a server: its groups in `pool`, read and written
/// through `service`; Slack's Web API; Microsoft Teams in the cloud
/// `MICROSOFT_TEAMS_CLOUD` names, with the app the `MICROSOFT_TEAMS_APP_*`
/// settings configure; the groups' locks in `valkey` (in the process without
/// one); and the product named as `branding` names it.
pub fn workspace_user_groups_with(
    pool: PgPool,
    service: Arc<PgService>,
    env: &EnvSource,
    valkey: Option<&ValkeyCacheBackend>,
    branding: Arc<dyn BrandingSource>,
) -> WorkspaceUserGroupSync {
    let cloud = MicrosoftTeamsCloud::parse(env.get_non_empty("MICROSOFT_TEAMS_CLOUD").as_deref())
        .unwrap_or(MicrosoftTeamsCloud::Commercial);
    WorkspaceUserGroupSync::new(pool, service)
        .with_teams(
            MicrosoftTeamsClient::new(cloud, true),
            TeamsAppCredentials::from_settings(|setting| env.get_non_empty(setting)),
        )
        .with_locks(Semaphore::from_backend(valkey))
        .with_product_name(Arc::new(BrandingName(branding)))
}

/// [`workspace_user_groups_with`] `deps`' stores.
pub fn workspace_user_groups_of(deps: &ExecutorDeps) -> WorkspaceUserGroupSync {
    workspace_user_groups_with(
        deps.pool.clone(),
        Arc::clone(&deps.service),
        &deps.env,
        deps.valkey.as_deref(),
        Arc::clone(&deps.branding),
    )
}

/// The job's round: the due groups, at most
/// [`WORKSPACE_USER_GROUP_SYNC_BATCH_SIZE`], until the run's deadline.
/// Returns how many were looked at.
pub async fn sync_workspace_user_groups(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let engine = match &deps.workspace_user_groups {
        Some(engine) => Arc::clone(engine),
        None => Arc::new(workspace_user_groups_of(deps)),
    };
    engine
        .sync_due_groups(WORKSPACE_USER_GROUP_SYNC_BATCH_SIZE, &|| {
            deadline.has_passed()
        })
        .await
        .map_err(failed)
}
