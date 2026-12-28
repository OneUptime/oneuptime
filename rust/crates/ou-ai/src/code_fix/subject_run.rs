//! What the fixes OneUptime AI makes of something other than an exception share (Node's
//! `SubjectCodeFixRun` and `CodeFixRunRepository`): an investigation's fix pull request
//! (`FixFromIncident`), a trace's performance fix (`FixPerformance`) and a service's logging
//! or tracing (`ImproveLogging`, `ImproveTracing`).
//!
//! Each is a code-fix run queued on the repository its facts resolve to - the incident's
//! first monitor, the alert's monitor, the service, the trace's code - among the repositories
//! it may be made in: the one decided for the person who asked for it, else the ones the AI
//! rules that opened it allow, else every connected one ([`run_repository_allowance`]). The
//! Runner that repository picks takes it.
//!
//! Within the day's limits of its incident or alert, and one at a time of the same problem:
//! the run is written through the model service, whose hooks of `AIRun` refuse it under the
//! project's lock while another fix of its problem is on its way. A fix of an investigation is
//! written only while that investigation is still the latest of its record, recommends a change
//! in the code and holds the analysis the fix is made from - read, with the run written, under
//! the lock every start of the record's investigation takes.

use ou_code_host::allowance::{
    allows_any_code_repository, from_stored_code_repository_ids, CodeRepositoryAllowance,
};
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

use super::fix_budget::{budget_refusal, FixLane};
use super::on_its_way::{find_turn_on_its_way, Problem};
use crate::code_task::access::{connection_summaries, table, ConnectionState};

/// How many of a project's repositories on other hosts are asked whether they are connected:
/// one that is answers yes (`MAX_CONNECTION_REPOSITORIES_CHECKED`).
const CONNECTION_REPOSITORIES_CHECKED: i64 = 200;

/// A fix of an investigation whose source moved on before it was written.
pub const SOURCE_INVESTIGATION_MOVED_MESSAGE: &str = "The source investigation is no longer the latest durably Recommended analysis. Refresh and try again.";

/// A fix of an investigation asked without the analysis it is made from.
const SNAPSHOT_REQUIRED_MESSAGE: &str =
    "A complete Recommended investigation snapshot is required to create a fix task.";

/// A fix asked of both an incident and an alert.
const BOTH_SUBJECTS_MESSAGE: &str = "A fix task cannot belong to both an incident and an alert.";

fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!("a code fix could not be queued: {error}"))
}

fn refused(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// The repositories a run may be made in (`getRunRepositoryAllowance`): the one decided for
/// the person who asked for it (`pickedCodeRepositoryId`), else the ones the AI rules that
/// opened it allow (`allowedCodeRepositoryIds`), else every connected one. Read when the run is
/// queued and again when it starts, so both resolve the same repository.
pub fn run_repository_allowance(task_context: Option<&Value>) -> CodeRepositoryAllowance {
    let picked = task_context
        .and_then(|context| context.get("pickedCodeRepositoryId"))
        .and_then(Value::as_str)
        .filter(|id| Uuid::parse_str(id).is_ok() && id.len() == 36);
    if let Some(picked) = picked {
        return CodeRepositoryAllowance {
            is_every_repository: false,
            repository_ids: vec![picked.to_lowercase()],
        };
    }
    from_stored_code_repository_ids(
        task_context.and_then(|context| context.get("allowedCodeRepositoryIds")),
    )
}

/// A rule's pick of an LLM provider as a run records it (`toRunLlmProviderId`): none for none.
pub fn run_llm_provider_id(picked: &str) -> Option<Uuid> {
    Uuid::parse_str(picked.trim()).ok()
}

/// Whether the project has AI on (`AIService.isProjectAIEnabled`): a project that is gone does
/// not.
pub async fn is_ai_enabled(pool: &PgPool, project_id: Uuid) -> Result<bool, DbError> {
    let on: Option<bool> = sqlx::query_scalar(
        r#"SELECT COALESCE("enableAi", TRUE) FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    Ok(on == Some(true))
}

/// Whether the project has a repository the agent can clone and push to
/// (`hasConnectedRepository`): one connected through the GitHub App, or one whose connection to
/// its Git server is the project's and was not refused. For a run the AI rules opened, only one
/// they allow counts; with no allowance, every connected repository does.
pub async fn has_connected_repository(
    db: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    allowance: Option<&CodeRepositoryAllowance>,
) -> Result<bool, DbError> {
    if !allows_any_code_repository(allowance) {
        return Ok(false);
    }
    let allowed: Option<Vec<Uuid>> = allowance
        .filter(|allowance| !allowance.is_every_repository)
        .map(|allowance| {
            allowance
                .repository_ids
                .iter()
                .filter_map(|id| Uuid::parse_str(id).ok())
                .collect()
        });
    let on_github: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "CodeRepository"
               WHERE "projectId" = $1 AND "repositoryHostedAt" = 'GitHub'
                 AND "gitHubAppInstallationId" IS NOT NULL AND "deletedAt" IS NULL
                 AND ($2::uuid[] IS NULL OR "_id" = ANY($2))
           )"#,
    )
    .bind(project_id)
    .bind(allowed.as_deref())
    .fetch_one(pool)
    .await
    .map_err(failed)?;
    if on_github {
        return Ok(true);
    }
    let others: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "CodeRepository"
           WHERE "projectId" = $1 AND "codeRepositoryConnectionId" IS NOT NULL
             AND "deletedAt" IS NULL AND ($2::uuid[] IS NULL OR "_id" = ANY($2))
           ORDER BY "_id"
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(allowed.as_deref())
    .bind(CONNECTION_REPOSITORIES_CHECKED)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    if others.is_empty() {
        return Ok(false);
    }
    let summaries = connection_summaries(db, project_id, &others).await?;
    Ok(summaries
        .values()
        .any(|summary| summary.state == ConnectionState::Connected))
}

/// What names the repository of an incident's or alert's fix (`getResolutionFacts`): the name
/// of the incident's first monitor, or of the alert's monitor.
pub async fn subject_service_name(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
) -> Result<Option<String>, DbError> {
    let name: Option<Option<String>> = match (incident_id, alert_id) {
        (Some(incident_id), _) => sqlx::query_scalar(
            r#"SELECT m."name" FROM "IncidentMonitor" im
               JOIN "Monitor" m ON m."_id" = im."monitorId" AND m."deletedAt" IS NULL
               JOIN "Incident" i ON i."_id" = im."incidentId" AND i."projectId" = $2
               WHERE im."incidentId" = $1 AND COALESCE(m."name", '') <> ''
               ORDER BY m."createdAt" ASC, m."_id" ASC
               LIMIT 1"#,
        )
        .bind(incident_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(failed)?,
        (None, Some(alert_id)) => sqlx::query_scalar(
            r#"SELECT m."name" FROM "Alert" a
               JOIN "Monitor" m ON m."_id" = a."monitorId" AND m."deletedAt" IS NULL
               WHERE a."_id" = $1 AND a."projectId" = $2
               LIMIT 1"#,
        )
        .bind(alert_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(failed)?,
        (None, None) => None,
    };
    Ok(name.flatten().filter(|name| !name.trim().is_empty()))
}

/// The investigation a fix is made from, and the analysis it holds
/// (`getInvestigationCodeFixTaskSnapshot`).
pub fn investigation_snapshot(context: Option<&Value>) -> Option<(String, String)> {
    let text = |key: &str| {
        context
            .and_then(|context| context.get(key))
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .map(ToString::to_string)
    };
    Some((
        text("sourceInvestigationRunId")?.to_lowercase(),
        text("sourceInvestigationAnalysisMarkdown")?,
    ))
}

/// The latest investigation of an incident or an alert, as a fix of it is decided on.
#[derive(Debug, Clone, PartialEq)]
pub struct LatestInvestigation {
    /// Its run.
    pub id: Uuid,
    /// How it stands.
    pub status: String,
    /// Whether it recommends a change in the code (`AIRunCodeFixRecommendation`).
    pub code_fix_recommendation: Option<String>,
    /// When it completed.
    pub completed_at: Option<chrono::DateTime<chrono::Utc>>,
    /// The analysis it recommends one from, when it does.
    pub task_context: Option<Value>,
}

impl LatestInvestigation {
    /// Complete, and recommending a change in the code.
    pub fn recommends_code_fix(&self) -> bool {
        self.status == "Completed" && self.code_fix_recommendation.as_deref() == Some("Recommended")
    }
}

/// The newest investigation of the incident or the alert (`AIRunService.findOneBy`, newest
/// first), on `connection`.
pub async fn latest_investigation(
    connection: &mut PgConnection,
    project_id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
) -> Result<Option<LatestInvestigation>, DbError> {
    let (is_incident, subject_id) = match (incident_id, alert_id) {
        (Some(id), _) => (true, id),
        (None, Some(id)) => (false, id),
        (None, None) => return Ok(None),
    };
    let row = sqlx::query(
        r#"SELECT "_id", "status", "codeFixRecommendation", "completedAt", "taskContext"
           FROM "AIRun"
           WHERE "projectId" = $1 AND "runType" = 'Investigation' AND "deletedAt" IS NULL
             AND CASE WHEN $2 THEN "triggeredByIncidentId" ELSE "triggeredByAlertId" END = $3
           ORDER BY "createdAt" DESC, "_id" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(is_incident)
    .bind(subject_id)
    .fetch_optional(connection)
    .await
    .map_err(failed)?;
    row.map(|row| {
        Ok(LatestInvestigation {
            id: row.try_get("_id")?,
            status: row
                .try_get::<Option<String>, _>("status")?
                .unwrap_or_default(),
            code_fix_recommendation: row.try_get("codeFixRecommendation")?,
            completed_at: row.try_get("completedAt")?,
            task_context: row.try_get("taskContext")?,
        })
    })
    .transpose()
    .map_err(failed)
}

/// Takes the lock every start of the record's investigation takes, until `connection`'s
/// transaction ends (`InvestigationSubjectLock`).
pub async fn lock_investigation(
    connection: &mut PgConnection,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
) -> Result<(), DbError> {
    let key = match (incident_id, alert_id) {
        (Some(id), _) => format!("ai-investigation:incident:{id}"),
        (None, Some(id)) => format!("ai-investigation:alert:{id}"),
        (None, None) => return Ok(()),
    };
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(key)
        .execute(connection)
        .await
        .map_err(failed)?;
    Ok(())
}

/// A fix of something other than an exception, as it is queued (`SubjectCodeFixRunInput`).
#[derive(Debug, Clone, Default)]
pub struct SubjectRun {
    /// Its project.
    pub project_id: Uuid,
    /// Its recipe.
    pub task_type: Option<CodeFixTaskType>,
    /// The incident it is of.
    pub incident_id: Option<Uuid>,
    /// The alert it is of.
    pub alert_id: Option<Uuid>,
    /// The security case it is of, when a playbook started it (`triggeredBySecurityCaseId`).
    pub security_case_id: Option<Uuid>,
    /// Who asked for it: none when OneUptime AI did on its own.
    pub user_id: Option<Uuid>,
    /// What it is made from.
    pub task_context: Map<String, Value>,
    /// The LLM provider the rules that opened it pick: none for the project's.
    pub llm_provider_id: Option<Uuid>,
    /// The repository it is queued on, when one resolved: the Runner that repository picks
    /// takes it. None queues it without one, and it says so when it starts.
    pub code_repository_id: Option<Uuid>,
}

/// Queues the run (`enqueueSubjectCodeFixRun`): its id. Refused, saying why, past the day's
/// limits of its incident or alert, and while a fix of the same problem is on its way: the run
/// is written through the model service, whose hooks of `AIRun` ask that under the project's
/// lock. A fix of an investigation is refused too once that investigation is no longer the
/// latest recommendation of its record: read, with the run written, under the lock every start
/// of the record's investigation takes.
pub async fn enqueue(db: &PgService, pool: &PgPool, run: SubjectRun) -> Result<Uuid, DbError> {
    if run.incident_id.is_some() && run.alert_id.is_some() {
        return Err(refused(BOTH_SUBJECTS_MESSAGE));
    }
    let task_type = run.task_type.unwrap_or(CodeFixTaskType::FixFromIncident);
    let context = Value::Object(run.task_context.clone());
    let mut data = Map::from_iter([
        ("projectId".to_string(), json!(run.project_id)),
        ("runType".to_string(), json!("CodeFix")),
        ("codeFixTaskType".to_string(), json!(task_type.as_str())),
        ("status".to_string(), json!("Queued")),
        ("taskContext".to_string(), context.clone()),
    ]);
    let optional = [
        ("triggeredByIncidentId", run.incident_id),
        ("triggeredByAlertId", run.alert_id),
        ("triggeredBySecurityCaseId", run.security_case_id),
        ("userId", run.user_id),
        ("codeRepositoryId", run.code_repository_id),
        ("llmProviderId", run.llm_provider_id),
    ];
    for (column, id) in optional {
        if let Some(id) = id {
            data.insert(column.to_string(), json!(id));
        }
    }
    if task_type != CodeFixTaskType::FixFromIncident {
        let mut connection = pool.acquire().await.map_err(failed)?;
        assert_within_budget(&mut connection, &run).await?;
        drop(connection);
        return create(db, data).await;
    }
    // Human and automatic writers both make these, and which investigation authorizes one
    // depends on which is the latest: the check and the row are one step for the record.
    let mut transaction = pool.begin().await.map_err(failed)?;
    lock_investigation(&mut transaction, run.incident_id, run.alert_id).await?;
    if let Some(problem) = Problem::of_subject(task_type, run.incident_id, run.alert_id) {
        if find_turn_on_its_way(&mut transaction, run.project_id, &problem)
            .await
            .map_err(failed)?
            .is_some()
        {
            return Err(refused(problem.refusal()));
        }
    }
    assert_within_budget(&mut transaction, &run).await?;
    assert_latest_recommended_source(&mut transaction, &run, &context).await?;
    let created = create(db, data).await?;
    transaction.commit().await.map_err(failed)?;
    Ok(created)
}

/// The day's limits of the run's incident or alert let it start (`FixRunBudget.assertWithinBudget`).
async fn assert_within_budget(
    connection: &mut PgConnection,
    run: &SubjectRun,
) -> Result<(), DbError> {
    match budget_refusal(
        connection,
        run.project_id,
        FixLane::of(run.incident_id, run.alert_id),
    )
    .await
    .map_err(failed)?
    {
        Some(reason) => Err(refused(reason)),
        None => Ok(()),
    }
}

/// Writes the run as OneUptime itself, through the model service: it takes the project's next
/// task number, and is refused while another fix of its problem is on its way.
async fn create(db: &PgService, data: Map<String, Value>) -> Result<Uuid, DbError> {
    let created = db
        .create(table("AIRun")?, data, &InteractionProps::root(), Vec::new())
        .await?;
    created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| DbError::Database("the code fix run has no id".to_string()))
}

/// The investigation the run's snapshot names is still the latest of its record, complete and
/// recommending a change in the code, with the analysis the snapshot holds
/// (`assertLatestRecommendedInvestigationSource`).
async fn assert_latest_recommended_source(
    connection: &mut PgConnection,
    run: &SubjectRun,
    context: &Value,
) -> Result<(), DbError> {
    let Some(asked) = investigation_snapshot(Some(context)) else {
        return Err(refused(SNAPSHOT_REQUIRED_MESSAGE));
    };
    let latest =
        latest_investigation(connection, run.project_id, run.incident_id, run.alert_id).await?;
    let is_latest = latest.is_some_and(|latest| {
        latest.id.to_string() == asked.0
            && latest.recommends_code_fix()
            && investigation_snapshot(latest.task_context.as_ref()).as_ref() == Some(&asked)
    });
    if is_latest {
        Ok(())
    } else {
        Err(refused(SOURCE_INVESTIGATION_MOVED_MESSAGE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_is_made_in_the_repository_decided_for_its_person_else_in_those_its_rules_allow() {
        let picked = json!({
            "pickedCodeRepositoryId": "AAAAAAAA-0000-4000-8000-000000000001",
            "allowedCodeRepositoryIds": ["bbbbbbbb-0000-4000-8000-000000000002"],
        });
        assert_eq!(
            run_repository_allowance(Some(&picked)),
            CodeRepositoryAllowance {
                is_every_repository: false,
                repository_ids: vec!["aaaaaaaa-0000-4000-8000-000000000001".to_string()],
            }
        );
        let ruled = json!({ "allowedCodeRepositoryIds": ["BBBBBBBB-0000-4000-8000-000000000002"] });
        assert_eq!(
            run_repository_allowance(Some(&ruled)),
            CodeRepositoryAllowance {
                is_every_repository: false,
                repository_ids: vec!["bbbbbbbb-0000-4000-8000-000000000002".to_string()],
            }
        );
        // A pick that is no id is no pick; nothing stored is every repository.
        let neither = json!({ "pickedCodeRepositoryId": "not-an-id" });
        assert!(run_repository_allowance(Some(&neither)).is_every_repository);
        assert!(run_repository_allowance(None).is_every_repository);
    }

    #[test]
    fn a_snapshot_names_its_investigation_and_holds_its_analysis() {
        let complete = json!({
            "sourceInvestigationRunId": "AAAAAAAA-0000-4000-8000-000000000001",
            "sourceInvestigationAnalysisMarkdown": "## Root cause",
        });
        assert_eq!(
            investigation_snapshot(Some(&complete)),
            Some((
                "aaaaaaaa-0000-4000-8000-000000000001".to_string(),
                "## Root cause".to_string()
            ))
        );
        let blank = json!({
            "sourceInvestigationRunId": "aaaaaaaa-0000-4000-8000-000000000001",
            "sourceInvestigationAnalysisMarkdown": "  ",
        });
        assert_eq!(investigation_snapshot(Some(&blank)), None);
        assert_eq!(investigation_snapshot(None), None);
        assert_eq!(run_llm_provider_id(""), None);
    }
}

#[cfg(test)]
#[path = "subject_run_tests.rs"]
mod coverage_tests;
