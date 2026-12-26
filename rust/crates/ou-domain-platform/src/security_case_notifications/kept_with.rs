//! The notices of a write to a case or to one of its tasks, queued in the transaction of that
//! write: whatever happens to the server next, whom it is news to hears of it, and nobody hears
//! of a write that was taken back.

use super::{
    case_assigned_job, case_reached_priority_job, is_setup_test_grouping_key, task_assigned_job,
};
use crate::security_data_hooks::common::{enqueue_with, id_of, text_of};
use async_trait::async_trait;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{DbError, PgRow};
use ou_jobs::EnqueueJob;
use sqlx::PgConnection;
use std::collections::HashSet;
use uuid::Uuid;

/// The user or team `column` names now, when it is another than before.
fn newly(column: &str, before: &PgRow, after: &PgRow) -> Option<String> {
    id_of(after, column).filter(|id| id_of(before, column).as_ref() != Some(id))
}

async fn enqueue_all(
    connection: &mut PgConnection,
    jobs: impl IntoIterator<Item = EnqueueJob> + Send,
) -> Result<(), DbError> {
    let jobs: Vec<EnqueueJob> = jobs.into_iter().collect();
    for job in &jobs {
        enqueue_with(connection, job)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
    }
    Ok(())
}

/// Queues these jobs with the one record that is written.
#[derive(Debug)]
pub(crate) struct QueuedWith(pub(crate) Vec<EnqueueJob>);

#[async_trait]
impl WritesWithRecord for QueuedWith {
    fn columns(&self) -> &'static [&'static str] {
        &["_id"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        _before: &PgRow,
        _after: &PgRow,
    ) -> Result<(), DbError> {
        enqueue_all(connection, self.0.iter().cloned()).await
    }
}

/// Tells the people whose chosen priority a case reaches as it opens or rises, and whoever it is
/// assigned to.
#[derive(Debug, Default)]
pub(crate) struct CaseNotices {
    /// Who writes it, who is not told.
    pub(crate) actor: Option<String>,
    /// The playbook that writes it, if one does.
    pub(crate) playbook_name: Option<String>,
    /// The cases it gives a more urgent priority.
    pub(crate) risen: HashSet<Uuid>,
}

#[async_trait]
impl WritesWithRecord for CaseNotices {
    fn columns(&self) -> &'static [&'static str] {
        &[
            "_id",
            "projectId",
            "groupingKey",
            "assignedToUserId",
            "assignedToTeamId",
        ]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let (Some(case), Some(project)) = (id_of(after, "_id"), id_of(after, "projectId")) else {
            return Ok(());
        };
        if text_of(after, "groupingKey").is_some_and(is_setup_test_grouping_key) {
            return Ok(());
        }
        let actor = self.actor.as_deref();
        let has_risen = Uuid::parse_str(&case).is_ok_and(|case| self.risen.contains(&case));
        let is_news = before.is_empty() || has_risen;
        let reached = is_news.then(|| case_reached_priority_job(&project, &case, actor));
        let assigned = case_assigned_job(
            &project,
            &case,
            newly("assignedToUserId", before, after).as_deref(),
            newly("assignedToTeamId", before, after).as_deref(),
            actor,
            self.playbook_name.as_deref(),
        );
        enqueue_all(connection, reached.into_iter().chain(assigned)).await
    }
}

/// Tells whoever a task is handed to, unless they took it themselves.
#[derive(Debug)]
pub(crate) struct TaskNotices {
    /// Who hands it over.
    pub(crate) actor: Option<String>,
}

#[async_trait]
impl WritesWithRecord for TaskNotices {
    fn columns(&self) -> &'static [&'static str] {
        &["_id", "projectId", "securityCaseId", "assignedToUserId"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let (Some(task), Some(project), Some(case), Some(assignee)) = (
            id_of(after, "_id"),
            id_of(after, "projectId"),
            id_of(after, "securityCaseId"),
            newly("assignedToUserId", before, after),
        ) else {
            return Ok(());
        };
        let job = task_assigned_job(&project, &case, &task, &assignee, self.actor.as_deref());
        enqueue_all(connection, job).await
    }
}
