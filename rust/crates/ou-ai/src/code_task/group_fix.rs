//! Where the pull request a group of Data Security issues asked for stands, for one reader (Node's
//! `DataSecurityIssueGroupFix.readFixState`, #10370, at `9d77202ce4e`): its Code task, read with
//! Code's own rules - a task the reader may not read is hidden, with nothing of how it stands;
//! its newest reply says where it is; its repository is named only to who may read it, and its
//! pull request only with it.

use super::access::Access;
use super::present::{production_report, state_of};
use super::reads::{Runs, CODE_FIX};
use ou_code_host::declared_code::repository_full_name;
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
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

/// Counts distinct issue IDs carried by a `telemetryLeakFix` task context
/// (`getTelemetryLeakFixIssueIds`).
fn telemetry_leak_fix_issue_count(telemetry_leak_fix: &Value) -> usize {
    let mut seen: HashSet<String> = HashSet::new();
    for array_key in ["leaks", "issues"] {
        if let Some(items) = telemetry_leak_fix.get(array_key).and_then(Value::as_array) {
            for item in items {
                if let Some(id) = item
                    .get("issueId")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty())
                {
                    seen.insert(id);
                }
            }
        }
    }
    seen.len()
}

/// Strips repository-scoped revert/follow-up fields from a production report when the caller
/// cannot read the pull request's repository (`DataSecurityIssueCodeFix.readTask`).
fn strip_repository_scoped_production_links(report: Value) -> Value {
    let Value::Object(map) = report else {
        return report;
    };
    let mut kept = Map::new();
    for key in [
        "status",
        "check",
        "summary",
        "statusAt",
        "deployedAt",
        "deployedVersion",
        "deployedCommitSha",
    ] {
        if let Some(value) = map.get(key) {
            kept.insert(key.to_string(), value.clone());
        }
    }
    Value::Object(kept)
}

/// Where a Data Security issue's Code task stands, for one reader
/// (Node's `DataSecurityIssueCodeFix.readTask`, #10367): returns
/// `DataSecurityIssueCodeFixJSON` (`{ taskId, recipe, state, issueCount, repositoryName?,
/// serviceName?, pullRequest? }`), or `None` when the task does not exist or cannot be read.
#[allow(clippy::too_many_arguments)]
pub async fn read_issue_code_fix_task(
    db: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    task_id: Uuid,
    props: &InteractionProps,
    known_issue_count: Option<usize>,
    known_service_name: Option<&str>,
) -> Option<Value> {
    match read_issue_task(
        db,
        pool,
        project_id,
        task_id,
        props,
        known_issue_count,
        known_service_name,
    )
    .await
    {
        Ok(found) => found,
        Err(error) => {
            tracing::debug!("DataSecurity code fix: could not read task {task_id}: {error}");
            None
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn read_issue_task(
    db: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    task_id: Uuid,
    props: &InteractionProps,
    known_issue_count: Option<usize>,
    known_service_name: Option<&str>,
) -> Result<Option<Value>, ou_db_pg::DbError> {
    type IssueTaskRow = (
        Uuid,
        Option<String>,
        Option<bool>,
        Option<Uuid>,
        Option<String>,
        Option<Value>,
    );
    let task: Option<IssueTaskRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "status", "needsUserInput", "codeRepositoryId",
                  "codeFixTaskType", "taskContext"
           FROM "AIRun"
           WHERE "_id" = $1 AND "projectId" = $2 AND "runType" = '{CODE_FIX}'
             AND "deletedAt" IS NULL"#
    )))
    .bind(task_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| ou_db_pg::DbError::Database(error.to_string()))?;

    let Some((id, status, needs_user_input, repository_id, code_fix_task_type, task_context)) =
        task
    else {
        return Ok(None);
    };

    let recipe = CodeFixTaskType::from_database_value(code_fix_task_type.as_deref());
    let runs = Runs { pool, project_id };
    if !props.is_root && !runs.readable_ids(&[id], props).await?.contains(&id) {
        return Ok(Some(json!({
            "taskId": "",
            "recipe": recipe.as_str(),
            "state": state::HIDDEN,
            "issueCount": known_issue_count.filter(|n| *n > 0).unwrap_or(1),
        })));
    }

    let replies = runs.replies_read(&[id]).await?;
    let pull_request = runs.shown_pull_requests(&[id]).await?.remove(&id);
    let (latest_status, latest_needs_user_input) =
        match replies.get(&id).and_then(|replies| replies.newest.as_ref()) {
            Some(newest) => (newest.status.clone(), newest.needs_user_input),
            None => (status, needs_user_input),
        };
    let task_state = state_of(latest_status.as_deref(), latest_needs_user_input);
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

    let telemetry_leak_fix = (recipe == CodeFixTaskType::FixSensitiveDataInTelemetry)
        .then(|| {
            task_context
                .as_ref()
                .and_then(|ctx| ctx.get("telemetryLeakFix"))
        })
        .flatten();
    let infrastructure_fix = (recipe == CodeFixTaskType::FixInfrastructureCode)
        .then(|| {
            task_context
                .as_ref()
                .and_then(|ctx| ctx.get("infrastructureFix"))
        })
        .flatten();

    let issue_count = known_issue_count
        .filter(|n| *n > 0)
        .or_else(|| {
            telemetry_leak_fix
                .map(telemetry_leak_fix_issue_count)
                .filter(|n| *n > 0)
        })
        .or_else(|| {
            infrastructure_fix
                .and_then(|inf| inf.get("storeCount"))
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n > 0)
        })
        .unwrap_or(1)
        .max(1);

    let service_name = known_service_name
        .filter(|s| !s.is_empty())
        .or_else(|| {
            telemetry_leak_fix
                .and_then(|tl| tl.get("serviceName"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .map(ToString::to_string);

    let mut fix = Map::new();
    fix.insert("taskId".to_string(), json!(id.to_string()));
    fix.insert("recipe".to_string(), json!(recipe.as_str()));
    fix.insert(
        "state".to_string(),
        json!(change_state(task_state, pull_request.is_some())),
    );
    fix.insert("issueCount".to_string(), json!(issue_count));
    if let Some(name) = &readable_name {
        fix.insert("repositoryName".to_string(), json!(name));
    }
    if let Some(name) = service_name {
        fix.insert("serviceName".to_string(), json!(name));
    }
    if let Some(pr) = &pull_request {
        let mut shown = Map::new();
        let pr_state = pr
            .state
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("open");
        shown.insert("state".to_string(), json!(pr_state));
        if let Some(title) = pr.title.as_deref().filter(|s| !s.is_empty()) {
            shown.insert("title".to_string(), json!(title));
        }
        if let Some(number) = pr.number.filter(|n| *n != 0) {
            shown.insert("number".to_string(), json!(number));
        }
        if readable_name.is_some() {
            if let Some(url) = pr.url.as_deref().filter(|s| !s.is_empty()) {
                shown.insert("url".to_string(), json!(url));
            }
        }
        if let Some(raw_production) = production_report(pr) {
            let production = if readable_name.is_some() {
                raw_production
            } else {
                strip_repository_scoped_production_links(raw_production)
            };
            shown.insert("production".to_string(), production);
        }
        fix.insert("pullRequest".to_string(), Value::Object(shown));
    }

    Ok(Some(Value::Object(fix)))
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
