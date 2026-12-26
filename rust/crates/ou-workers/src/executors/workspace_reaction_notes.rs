//! `MicrosoftTeams:SyncReactionNotes` (Node's `Workers/Jobs/MicrosoftTeams/SyncReactionNotes.ts`):
//! every minute, the note reactions people put on messages in the Microsoft Teams channels of
//! open and recently changed records are saved as notes ([`MicrosoftTeamsReactionNotes`]). The
//! channels take turns: a run that has no time for all of them leaves the rest to the next.

use std::sync::Arc;

use ou_notifications::microsoft_teams_reaction_notes::MicrosoftTeamsReactionNotes;
use ou_notifications::public_note_approval::PublicNoteApprovalPresses;

use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use crate::executors::workspace_summaries::workspace_bot_posts_of;
use crate::rotation::{order_for_rotation, read_cursor, RotationRun};

/// The job's name, under which it keeps its place.
const JOB: &str = "MicrosoftTeams:SyncReactionNotes";

/// One run, until its deadline. Returns how many notes were saved.
pub async fn sync_reaction_notes(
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
    let product_name = deps
        .branding
        .product_name()
        .await
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "OneUptime".to_string());
    let approvals = deps
        .public_note_approvals
        .clone()
        .map(|approvals| approvals as Arc<dyn PublicNoteApprovalPresses>);
    let notes = MicrosoftTeamsReactionNotes::new(
        deps.pool.clone(),
        Arc::clone(&deps.service),
        deps.effective_claims(),
        posts,
        format!("{}/dashboard", deps.public_base_url()),
        product_name,
    )
    .with_public_note_approvals(approvals);
    let channels = notes.watched_channels().await.map_err(failed)?;
    let total = channels.len();
    let last = read_cursor(deps.cache.as_ref(), JOB).await;
    let mut run = RotationRun::new(deps.cache.as_ref(), JOB);
    let mut saved = 0;
    for (key, channel) in
        order_for_rotation(channels, |channel| Some(channel.key()), last.as_deref())
    {
        if !run.begin(&key, deadline).await {
            break;
        }
        saved += notes.save_notes_of(&channel).await;
    }
    run.finish(total);
    Ok(saved)
}
