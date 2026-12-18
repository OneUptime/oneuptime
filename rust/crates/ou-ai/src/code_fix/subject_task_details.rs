//! What a Runner is told when it starts a fix of an incident or an alert (Node's
//! `AIAgentDataAPI` `get-instrumentation-task-details`, its incident and alert branch): the
//! record's title, the investigation's analysis the fix is made from, and the repository it
//! works in.
//!
//! - A fix of an investigation (`FixFromIncident`) is made from the analysis kept when the
//!   investigation recommended it, never from the record's newest report: a later
//!   investigation may have posted another while the fix waited. Without that copy it is not
//!   carried out at all.
//! - An instrumentation fix (`ImproveInstrumentation`) reads the record's newest report.
//! - The analysis is redacted again before it reaches the Runner's prompt and the pull
//!   request.
//! - A private incident's or alert's fix is handed only to a Runner that keeps the record out
//!   of what it writes on the code host: an older one would write its title and the analysis
//!   into a pull request everyone with access to the repository reads.
//! - The repository is resolved as when the fix was queued: among the one decided for the
//!   person who asked for it, or those the AI rules that opened it allow, by the record's
//!   monitor's name, else the only one.

use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{DbError, PgService};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::runner_token::{runner_update_target, CODE_FIX_CAPABILITIES_FIELD};
use super::start_gate::keep_allowed;
use super::subject_run::{investigation_snapshot, run_repository_allowance, subject_service_name};
use crate::code_task::readiness::{
    resolvable_repositories, resolve_by_name_with_evidence, NamedResolution,
};
use crate::investigation_card::{latest_posted_report, SubjectKind};
use crate::redaction::ToolResultSerializer;

/// What a Runner says when it keeps a private record out of what it writes on the code host
/// (`RunnerCodeFixCapability.KeepsPrivateRecordsOutOfPullRequests`).
pub const KEEPS_PRIVATE_RECORDS_OUT_CAPABILITY: &str = "keepsPrivateRecordsOutOfPullRequests";

/// A fix of an investigation without the analysis it is made from.
pub const NO_SNAPSHOT_MESSAGE: &str = "This fix-from-incident task has no complete pinned investigation analysis snapshot — it cannot be executed safely.";

/// What a Runner is told when no repository resolves.
pub const NO_REPOSITORY_RESOLVED_MESSAGE: &str = "Could not resolve a repository for this task: no connected repository name matches the affected monitor/service and the project has more than one repository. Connect the right repository via the GitHub App, or rename one to match the service.";

/// Whether the recipe is one of an incident or an alert this module tells a Runner of.
pub fn is_incident_or_alert_recipe(task_type: CodeFixTaskType) -> bool {
    matches!(
        task_type,
        CodeFixTaskType::FixFromIncident | CodeFixTaskType::ImproveInstrumentation
    )
}

/// Whether a Runner's request says it keeps a private record out of its pull requests.
pub fn keeps_private_records_out(body: &serde_json::Map<String, Value>) -> bool {
    body.get(CODE_FIX_CAPABILITIES_FIELD)
        .and_then(Value::as_array)
        .is_some_and(|capabilities| {
            capabilities
                .iter()
                .any(|capability| capability.as_str() == Some(KEEPS_PRIVATE_RECORDS_OUT_CAPABILITY))
        })
}

/// What an older Runner is told of a private record's fix
/// (`getPrivateSubjectNeedsNewerRunnerMessage`).
pub fn private_subject_needs_newer_runner_message(
    subject_type: &str,
    server_version: Option<&str>,
) -> String {
    format!(
        "This {subject_type} is private, and this Runner would write its title and the investigation's analysis into the pull request, which everyone with access to the repository can read. Update the Runner to {}, then ask for the fix again.",
        runner_update_target(server_version)
    )
}

/// The fix as it was claimed.
#[derive(Debug, Clone, Copy)]
pub struct SubjectTask<'a> {
    /// Its project.
    pub project_id: Uuid,
    /// Its recipe.
    pub task_type: CodeFixTaskType,
    /// The incident it is of.
    pub incident_id: Option<Uuid>,
    /// The alert it is of.
    pub alert_id: Option<Uuid>,
    /// What it was queued with.
    pub task_context: Option<&'a Value>,
    /// The Runner keeps a private record out of its pull requests.
    pub keeps_private_records_out: bool,
    /// The release this server runs, which an older Runner is told to update to.
    pub server_version: Option<&'a str>,
}

/// What the Runner is told of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubjectBrief {
    /// `incident` or `alert`.
    pub subject_type: &'static str,
    /// The record's title.
    pub subject_title: String,
    /// The analysis the fix is made from, redacted.
    pub analysis_markdown: String,
    /// What names the repository: the record's monitor.
    pub service_name: Option<String>,
    /// Whether the record is private.
    pub subject_is_private: bool,
    /// The repository it works in, when one resolved.
    pub resolution: Option<(Uuid, &'static str, String)>,
}

fn refused(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!("the fix's details could not be read: {error}"))
}

/// The record's title and whether it is private, as OneUptime reads it; none when it is gone.
async fn record(
    pool: &PgPool,
    project_id: Uuid,
    kind: SubjectKind,
    id: Uuid,
) -> Result<Option<(String, bool)>, sqlx::Error> {
    let sql = match kind {
        SubjectKind::Incident => {
            r#"SELECT "title", "isPrivate" FROM "Incident"
                WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
        }
        SubjectKind::Alert => {
            r#"SELECT "title", "isPrivate" FROM "Alert"
                WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
        }
    };
    let row = sqlx::query(sql)
        .bind(id)
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
    row.map(|row| {
        let title: Option<String> = row.try_get("title")?;
        let is_private: Option<bool> = row.try_get("isPrivate")?;
        Ok((
            title
                .filter(|title| !title.is_empty())
                .unwrap_or_else(|| format!("Untitled {}", kind.name())),
            is_private == Some(true),
        ))
    })
    .transpose()
}

/// What the Runner is told of an incident's or alert's fix, or why it is not carried out.
pub async fn brief(
    db: &PgService,
    pool: &PgPool,
    task: SubjectTask<'_>,
) -> Result<SubjectBrief, DbError> {
    let snapshot = (task.task_type == CodeFixTaskType::FixFromIncident)
        .then(|| investigation_snapshot(task.task_context))
        .flatten();
    if task.task_type == CodeFixTaskType::FixFromIncident && snapshot.is_none() {
        return Err(refused(NO_SNAPSHOT_MESSAGE));
    }
    let (kind, subject_id) = match (task.incident_id, task.alert_id) {
        (Some(id), _) => (SubjectKind::Incident, id),
        (None, Some(id)) => (SubjectKind::Alert, id),
        (None, None) => return Err(refused("This task has no incident or alert subject")),
    };
    let subject_type = kind.name();
    let Some((subject_title, subject_is_private)) = record(pool, task.project_id, kind, subject_id)
        .await
        .map_err(failed)?
    else {
        return Err(refused(format!(
            "The {subject_type} this task was created for no longer exists"
        )));
    };
    let service_name =
        subject_service_name(pool, task.project_id, task.incident_id, task.alert_id).await?;
    let analysis = match snapshot {
        Some((_, analysis)) => Some(analysis),
        None => latest_posted_report(pool, kind, subject_id)
            .await
            .map_err(failed)?,
    };
    let Some(analysis) = analysis else {
        return Err(refused(format!(
            "No posted investigation analysis found for this {subject_type} — the task has nothing to work from (the analysis feed item may have been deleted)."
        )));
    };
    if subject_is_private && !task.keeps_private_records_out {
        return Err(refused(private_subject_needs_newer_runner_message(
            subject_type,
            task.server_version,
        )));
    }
    let allowance = run_repository_allowance(task.task_context);
    let resolvable = keep_allowed(
        &allowance,
        resolvable_repositories(db, pool, task.project_id).await?,
    );
    let resolution = resolve_by_name_with_evidence(service_name.as_deref(), &resolvable).map(
        |NamedResolution {
             id,
             method,
             evidence,
         }| (id, method, evidence),
    );
    Ok(SubjectBrief {
        subject_type,
        subject_title,
        analysis_markdown: ToolResultSerializer::redact(&analysis).text,
        service_name,
        subject_is_private,
        resolution,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_runner_that_keeps_private_records_out_says_so() {
        let says = json!({ "codeFixCapabilities": ["serverOpensPullRequests", KEEPS_PRIVATE_RECORDS_OUT_CAPABILITY] });
        assert!(keeps_private_records_out(
            says.as_object().unwrap_or(&serde_json::Map::new())
        ));
        let older = json!({ "codeFixCapabilities": "keepsPrivateRecordsOutOfPullRequests" });
        assert!(!keeps_private_records_out(
            older.as_object().unwrap_or(&serde_json::Map::new())
        ));
        assert!(
            private_subject_needs_newer_runner_message("alert", Some("18.8.0"))
                .starts_with("This alert is private, and this Runner would write its title")
        );
    }

    #[test]
    fn only_the_fixes_of_an_incident_or_alert_are_told_here() {
        assert!(is_incident_or_alert_recipe(
            CodeFixTaskType::FixFromIncident
        ));
        assert!(is_incident_or_alert_recipe(
            CodeFixTaskType::ImproveInstrumentation
        ));
        assert!(!is_incident_or_alert_recipe(
            CodeFixTaskType::FixPerformance
        ));
    }
}
