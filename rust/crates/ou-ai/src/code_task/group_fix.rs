//! Where the pull request a group of Data Security issues asked for stands, for one reader (Node's
//! `DataSecurityIssueGroupFix.readFixState`, #10370, at `9d77202ce4e`): its Code task, read with
//! Code's own rules - a task the reader may not read is hidden, with nothing of how it stands;
//! its newest reply says where it is; its repository is named only to who may read it, and its
//! pull request only with it.

use super::access::Access;
use super::present::state_of;
use super::reads::Runs;
use ou_code_host::declared_code::repository_full_name;
use ou_db_pg::{InteractionProps, PgService};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// What a requested code change is now (`DeclaredCodeChangeState`), as the API sends it.
pub mod state {
    /// The Code task is queued or running.
    pub const WRITING: &str = "writing";
    /// It opened a pull request.
    pub const OPENED: &str = "opened";
    /// It stopped to ask the person something before it opens one.
    pub const WAITING_FOR_YOU: &str = "waiting";
    /// It ended without one: it read the code and found nothing to change.
    pub const ENDED: &str = "ended";
    /// It failed or was stopped.
    pub const FAILED: &str = "failed";
    /// It is there, in a task the reader may not read.
    pub const HIDDEN: &str = "hidden";
}

/// `DeclaredCodeChangeState` from where the task is (`CodeTaskStateUtil.fromRun` of its newest
/// turn) and whether it opened a pull request.
fn change_state(task_state: &str, has_pull_request: bool) -> &'static str {
    if has_pull_request {
        return state::OPENED;
    }
    match task_state {
        "Working" => state::WRITING,
        "WaitingForYou" => state::WAITING_FOR_YOU,
        "Failed" | "Stopped" => state::FAILED,
        _ => state::ENDED,
    }
}

/// `readFixState`: the task `task_id` of `project_id`, as `props` may read it
/// (`DataSecurityIssueGroupFixStateJSON`): `{ taskId, state }`, with the repository's name and the
/// pull request's address and number where the reader may read the repository. `None` when the
/// task is gone or could not be read.
pub async fn group_fix_state(
    db: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    task_id: Uuid,
    props: &InteractionProps,
) -> Option<Value> {
    match read(db, pool, project_id, task_id, props).await {
        Ok(found) => found,
        Err(error) => {
            tracing::debug!("DataSecurity group fix: could not read task {task_id}: {error}");
            None
        }
    }
}

async fn read(
    db: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    task_id: Uuid,
    props: &InteractionProps,
) -> Result<Option<Value>, ou_db_pg::DbError> {
    // The task's id, status, whether it waits for the person, and its repository.
    type TaskRow = (Uuid, Option<String>, Option<bool>, Option<Uuid>);
    let task: Option<TaskRow> = sqlx::query_as(
        r#"SELECT "_id", "status", "needsUserInput", "codeRepositoryId" FROM "AIRun"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(task_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| ou_db_pg::DbError::Database(error.to_string()))?;
    let Some((id, status, needs_user_input, repository_id)) = task else {
        return Ok(None);
    };
    let runs = Runs { pool, project_id };
    // A task a reply carried a private incident or alert into: nothing of how it stands.
    if !props.is_root && !runs.readable_ids(&[id], props).await?.contains(&id) {
        return Ok(Some(json!({ "taskId": "", "state": state::HIDDEN })));
    }
    let replies = runs.replies_read(&[id]).await?;
    let pull_request = runs.shown_pull_requests(&[id]).await?.remove(&id);
    let (latest_status, latest_needs_user_input) =
        match replies.get(&id).and_then(|replies| replies.newest.as_ref()) {
            Some(newest) => (newest.status.clone(), newest.needs_user_input),
            None => (status, needs_user_input),
        };
    let task_state = state_of(latest_status.as_deref(), latest_needs_user_input);
    // Read by its id (#10764), never looked for among the first page of them.
    let readable_name = match repository_id.filter(|_| !props.is_root) {
        Some(repository_id) => Access {
            db,
            props,
            project_id,
        }
        .find_readable_repository(repository_id)
        .await
        .ok()
        .flatten()
        .map(|repository| {
            repository_full_name(
                repository.name.as_deref().unwrap_or_default(),
                repository.organization_name.as_deref().unwrap_or_default(),
                repository.repository_name.as_deref().unwrap_or_default(),
            )
        }),
        None => None,
    };
    let mut answer = json!({
        "taskId": id.to_string(),
        "state": change_state(task_state, pull_request.is_some()),
    });
    if let Some(name) = &readable_name {
        answer["repositoryName"] = json!(name);
    }
    if let (Some(pull_request), Some(_)) = (&pull_request, &readable_name) {
        if let Some(url) = pull_request.url.as_ref().filter(|url| !url.is_empty()) {
            answer["pullRequestUrl"] = json!(url);
            if let Some(number) = pull_request.number.filter(|number| *number != 0) {
                answer["pullRequestNumber"] = json!(number);
            }
        }
    }
    Ok(Some(answer))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_s_state_is_said_as_the_group_s_fix_says_it() {
        assert_eq!(change_state("Working", true), state::OPENED);
        assert_eq!(change_state("Working", false), state::WRITING);
        assert_eq!(change_state("WaitingForYou", false), state::WAITING_FOR_YOU);
        assert_eq!(change_state("Failed", false), state::FAILED);
        assert_eq!(change_state("Stopped", false), state::FAILED);
        assert_eq!(change_state("Done", false), state::ENDED);
    }
}
