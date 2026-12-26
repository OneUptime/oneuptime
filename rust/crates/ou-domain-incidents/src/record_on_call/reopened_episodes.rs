//! An episode that its grouping rule opens again runs its on-call policies again, as the new
//! episode would that the rule opens without a reopen window (#17785).

use super::{schedule_on_call_policies_with_clock, Occasion, ScheduledRecordPolicies};
use crate::escalation::TriggeredRecordKind;
use crate::grouping::read_episode_reopened_for;
use crate::state::{DomainError, EpisodeKind, SystemClock};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// An episode that a grouping rule opened again, and what came of its on-call policies.
#[derive(Debug)]
pub(crate) struct ReopenedEpisode {
    pub(crate) kind: TriggeredRecordKind,
    pub(crate) id: Uuid,
    pub(crate) scheduled: ScheduledRecordPolicies,
}

/// Writes a run for each on-call policy of the episode that a grouping rule opened again for
/// `record`, an incident or alert of `kind`. A policy that ran since then has its run. `None` when
/// no episode was opened again for the record.
pub(crate) async fn schedule_on_call_policies_of_reopened_episode(
    pool: &PgPool,
    kind: TriggeredRecordKind,
    record: (Uuid, Uuid),
) -> Result<Option<ReopenedEpisode>, DomainError> {
    let (grouped, kind) = match kind {
        TriggeredRecordKind::Incident => {
            (EpisodeKind::Incident, TriggeredRecordKind::IncidentEpisode)
        }
        TriggeredRecordKind::Alert => (EpisodeKind::Alert, TriggeredRecordKind::AlertEpisode),
        TriggeredRecordKind::IncidentEpisode
        | TriggeredRecordKind::AlertEpisode
        | TriggeredRecordKind::TestPage => return Ok(None),
    };
    let Some((id, reopened_at)) = read_episode_reopened_for(pool, grouped, record).await? else {
        return Ok(None);
    };
    let (project_id, _) = record;
    let scheduled = schedule_on_call_policies_with_clock(
        pool,
        kind,
        (project_id, id),
        None,
        Arc::new(SystemClock),
        Occasion::Reopened(reopened_at),
    )
    .await?;
    Ok(Some(ReopenedEpisode {
        kind,
        id,
        scheduled,
    }))
}
