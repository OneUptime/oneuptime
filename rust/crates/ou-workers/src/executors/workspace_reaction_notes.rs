//! `MicrosoftTeams:SyncReactionNotes` (Node's `Workers/Jobs/MicrosoftTeams/SyncReactionNotes.ts`):
//! every minute, the note reactions people put on messages in the Microsoft Teams channels of
//! open and recently changed records are saved as notes
//! ([`MicrosoftTeamsReactionNotes::sync_all_projects`]).

use std::sync::{Arc, LazyLock};

use ou_cache::{AtomicCacheBackend, LocalCacheBackend};
use ou_notifications::microsoft_teams_reaction_notes::MicrosoftTeamsReactionNotes;

use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use crate::executors::workspace_summaries::workspace_bot_posts_of;

/// How many reactions a process remembers as handled where no shared cache is set.
const LOCAL_CLAIMS: usize = 100_000;

/// Where reactions are claimed when no cache is shared: in this process, the only one.
static PROCESS_CLAIMS: LazyLock<Arc<LocalCacheBackend>> =
    LazyLock::new(|| Arc::new(LocalCacheBackend::new(LOCAL_CLAIMS)));

/// The job's round, until the run's deadline. Returns how many notes were saved.
pub async fn sync_reaction_notes(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let claims = deps.claims.clone().unwrap_or_else(|| {
        let claims: Arc<dyn AtomicCacheBackend> = PROCESS_CLAIMS.clone();
        claims
    });
    let posts = match &deps.workspace_bot_posts {
        Some(posts) => posts.clone(),
        None => workspace_bot_posts_of(deps),
    };
    let product_name = deps
        .branding
        .product_name()
        .await
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "OneUptime".to_string());
    MicrosoftTeamsReactionNotes::new(
        deps.pool.clone(),
        Arc::clone(&deps.service),
        claims,
        posts,
        format!("{}/dashboard", deps.public_base_url()),
        product_name,
    )
    .sync_all_projects(|| !deadline.has_passed())
    .await
    .map_err(failed)
}
