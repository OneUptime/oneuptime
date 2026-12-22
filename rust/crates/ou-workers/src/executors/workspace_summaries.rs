//! `WorkspaceNotificationSummary:SendSummary` (Node's
//! `Workers/Jobs/WorkspaceNotificationSummary/SendSummary.ts`): every minute, the workspace
//! summaries that are due are built and posted in their channels
//! ([`SummarySender::send_due_summaries`]).

use std::sync::Arc;

use ou_config::EnvSource;
use ou_db_pg::PgService;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_notifications::workspace_user_groups::TeamsAppCredentials;
use sqlx::PgPool;

use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use crate::workspace_summary::SummarySender;

/// What posts as projects' bots for a server: the connections in `pool`, read through
/// `service`; Slack's Web API; Microsoft Teams in the cloud `MICROSOFT_TEAMS_CLOUD` names,
/// with the app the `MICROSOFT_TEAMS_APP_*` settings configure.
pub fn workspace_bot_posts_with(
    pool: PgPool,
    service: Arc<PgService>,
    env: &EnvSource,
) -> WorkspaceBotPosts {
    let cloud = MicrosoftTeamsCloud::parse(env.get_non_empty("MICROSOFT_TEAMS_CLOUD").as_deref())
        .unwrap_or(MicrosoftTeamsCloud::Commercial);
    WorkspaceBotPosts::new(pool, service)
        .with_teams_client(MicrosoftTeamsClient::new(cloud, true))
        .with_teams_app(TeamsAppCredentials::from_settings(|setting| {
            env.get_non_empty(setting)
        }))
}

/// [`workspace_bot_posts_with`] `deps`' stores.
pub fn workspace_bot_posts_of(deps: &ExecutorDeps) -> WorkspaceBotPosts {
    workspace_bot_posts_with(deps.pool.clone(), Arc::clone(&deps.service), &deps.env)
}

/// The job's round: the due summaries, until the run's deadline. Returns how many were sent.
pub async fn send_workspace_summaries(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let posts = match &deps.workspace_bot_posts {
        Some(posts) => posts.clone(),
        None => workspace_bot_posts_of(deps),
    };
    SummarySender::new(
        deps.pool.clone(),
        Arc::clone(&deps.service),
        posts,
        format!("{}/dashboard", deps.public_base_url()),
    )
    .send_due_summaries(|| !deadline.has_passed())
    .await
    .map_err(failed)
}
