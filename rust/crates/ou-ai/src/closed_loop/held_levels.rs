//! What the level people chose for a kind of fix on AI Insights > Autonomy holds back.
//!
//! They hold a kind for the whole project or for one repository, and the lower of the two
//! counts. At Level 0 people ask for each pull request. At Level 1 OneUptime AI opens them on
//! its own, and people repair their failing CI. Whatever does either without being asked asks
//! here first, and does nothing while there is no answer.
//!
//! What a person asks for is never held. Neither is a kind that only did not earn a level yet:
//! the project's switches and its AI rules decide about that one.

use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::kept_values::PgKeptValues;
use ou_db_pg::DbError;
use sqlx::PgPool;
use uuid::Uuid;

use super::autonomy_cache::lane_cap;
use super::{lane_label, AutonomyTrustLevel};

/// The level `task_type` is held at, read where every server keeps it.
async fn held_level(
    pool: &PgPool,
    project_id: Uuid,
    task_type: CodeFixTaskType,
    repository_id: Option<Uuid>,
) -> Result<Option<AutonomyTrustLevel>, DbError> {
    lane_cap(
        &PgKeptValues::new(pool.clone()),
        &project_id.to_string(),
        task_type,
        repository_id.map(|id| id.to_string()).as_deref(),
    )
    .await
    .map_err(|error| {
        DbError::Database(format!(
            "the level that people hold a kind of fix at could not be read: {error}"
        ))
    })
}

/// Why OneUptime AI opens no pull request of `task_type` on its own, in `repository_id` when
/// that is known: people hold the kind at Level 0. None when they do not.
pub async fn held_at_manual(
    pool: &PgPool,
    project_id: Uuid,
    task_type: CodeFixTaskType,
    repository_id: Option<Uuid>,
) -> Result<Option<String>, DbError> {
    let level = held_level(pool, project_id, task_type, repository_id).await?;
    Ok((level == Some(AutonomyTrustLevel::Manual)).then(|| {
        format!(
            "\"{}\" is held at \"{}\" under AI Insights > Autonomy, so OneUptime AI opens no pull request for it on its own.",
            lane_label(task_type),
            AutonomyTrustLevel::Manual.label()
        )
    }))
}

/// Whether people repair the failing CI of the pull requests of `task_type` in `repository_id`
/// themselves: they hold the kind below Level 2.
pub(crate) async fn leaves_ci_to_people(
    pool: &PgPool,
    project_id: Uuid,
    task_type: CodeFixTaskType,
    repository_id: Uuid,
) -> Result<bool, DbError> {
    let level = held_level(pool, project_id, task_type, Some(repository_id)).await?;
    Ok(level.is_some_and(|level| level < AutonomyTrustLevel::AutoPullRequestWithCiRepair))
}
