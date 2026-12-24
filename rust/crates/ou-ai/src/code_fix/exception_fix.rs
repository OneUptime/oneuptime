//! OneUptime AI put to work on an exception, from its page (Node's
//! `TelemetryExceptionService.createCodeFixRunForException`, and `TelemetryExceptionAPI`'s
//! `create-ai-agent-task` and `get-ai-agent-task`): fix it, write the test that reproduces it,
//! or improve how it is handled.
//!
//! A task is started only where it can be carried out - AI on, a provider, the repository the
//! exception's code is in, a Runner online - and only for someone who may edit that repository:
//! reading the exception is not enough. It is queued on the repository, so the Runner the
//! repository picks takes it.
//!
//! One at a time of the same work: not while a task of the exception and the recipe is on its
//! way, nor while one of an exception with the same type and the same message - its ids, paths
//! and numbers left out - is, or has an open pull request. One throw site sends as many
//! exceptions as there are values in its message, and each asked for its own pull request.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{DbError, InteractionProps, PgService};
use ou_telemetry::exception::normalize_exception_text;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

use super::on_its_way::{is_on_its_way, RunFacts};
use super::rule_notes::name_rules;
use crate::closed_loop::held_levels::held_at_manual;
use crate::code_task::access::{table, Access};
use crate::code_task::readiness::{CodeFixReadiness, ExceptionTrace};
use crate::code_task::reads::Runs;
use crate::daily_limits::to_iso_string;
use crate::service::ProjectLlm;

/// `EXCEPTION_FIX_NOT_ALLOWED_MESSAGE`.
pub const EXCEPTION_FIX_NOT_ALLOWED_MESSAGE: &str = "You can read this exception. Fixing it with AI works in its repository, and takes permission to edit that repository - ask a Project Admin for it.";

/// A fix of an exception that is marked as resolved.
pub const EXCEPTION_RESOLVED_MESSAGE: &str =
    "This exception is marked as resolved. Unresolve it before starting an AI agent task for it.";

/// A fix of an exception that is archived.
pub const EXCEPTION_ARCHIVED_MESSAGE: &str =
    "This exception is archived. Unarchive it before starting an AI agent task for it.";

/// A fix of an exception whose own pull request is still open.
pub const EXCEPTION_HAS_OPEN_PULL_REQUEST_MESSAGE: &str = "This exception already has an open AI pull request for this task type. Review that pull request instead of opening another one.";

/// The statuses a run ends in, as SQL (`AIRunStatusHelper.terminalStatuses`).
const TERMINAL_STATUSES_SQL: &str = "'Completed', 'NoFixFound', 'Error', 'Cancelled', 'Stale'";

/// The exception AI is put to work on, as its reader read it.
#[derive(Debug, Clone, Default)]
pub struct ExceptionToFix {
    /// Its row.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Its message.
    pub message: String,
    /// Its type.
    pub exception_type: String,
    /// Its stack trace.
    pub stack_trace: Option<String>,
    /// The service (or host, or cluster) it is of.
    pub service_id: Option<Uuid>,
    /// The releases it was first and last seen in, whose source maps a minified trace's frames
    /// resolve through.
    pub first_seen_in_release: Option<String>,
    pub last_seen_in_release: Option<String>,
    /// Whether it is marked as resolved.
    pub is_resolved: bool,
    /// Whether it is archived.
    pub is_archived: bool,
    /// Whether its last fix pull request was closed without merging, which stops its automatic
    /// fixes until a person asks for one.
    pub is_fix_declined: bool,
}

impl ExceptionToFix {
    /// Its stack trace, with the service and releases a minified one resolves through.
    pub fn trace(&self) -> ExceptionTrace<'_> {
        ExceptionTrace {
            stack_trace: self.stack_trace.as_deref(),
            service_id: self.service_id,
            last_seen_in_release: self.last_seen_in_release.as_deref(),
            first_seen_in_release: self.first_seen_in_release.as_deref(),
        }
    }
}

/// Where a task of an exception is asked from, beside the person who asks it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExceptionFixAsked<'a> {
    /// The AI insight it is the fix of: the finding links it, and one fix of the finding is on
    /// its way at a time.
    pub ai_insight_id: Option<Uuid>,
    /// The repository the person picked, when none was found for certain - or the one
    /// OneUptime resolved among those its AI rules allow: it is not resolved again.
    pub repository_id: Option<Uuid>,
    /// The LLM provider it is written with, when an AI rule picked one: none for the
    /// project's own.
    pub llm_provider_id: Option<Uuid>,
    /// The AI rules that have it fixed, whose notes its agent reads.
    pub ai_rule_ids: &'a [Uuid],
}

/// The recipe a request's `taskType` names: the fix when it names none.
pub fn read_task_type(raw: Option<&Value>) -> Result<CodeFixTaskType, DbError> {
    let Some(raw) = raw.filter(|raw| !raw.is_null()) else {
        return Ok(CodeFixTaskType::FixException);
    };
    let Some(named) = raw
        .as_str()
        .filter(|named| CodeFixTaskType::is_valid_task_type(named))
    else {
        return Err(bad("Invalid taskType."));
    };
    let task_type = CodeFixTaskType::from_database_value(Some(named));
    if !task_type.is_user_triggerable() {
        let supported: Vec<&str> = CodeFixTaskType::user_triggerable_task_types()
            .into_iter()
            .map(CodeFixTaskType::as_str)
            .collect();
        return Err(bad(format!(
            "Task type \"{named}\" is not user-triggerable yet. Supported task types: {}.",
            supported.join(", ")
        )));
    }
    Ok(task_type)
}

fn bad(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!(
        "a fix of an exception could not be started: {error}"
    ))
}

/// What a second task of the same exception and recipe is told (`CodeFixOnItsWay.getRefusal`),
/// here and by the hooks of `AIRun`.
pub(crate) fn on_its_way_message(task_type: CodeFixTaskType) -> &'static str {
    match task_type {
        CodeFixTaskType::WriteRegressionTest => "OneUptime AI is already writing a regression test for this exception. Follow it in Code.",
        CodeFixTaskType::ImproveExceptionHandling => "OneUptime AI is already improving how this exception is handled. Follow it in Code.",
        _ => "OneUptime AI is already fixing this exception. Follow it in Code.",
    }
}

/// What a run's status is called on the exception's page, and what it says of it
/// (`CODE_FIX_STATUS_TEXT`).
fn status_text(status: &str) -> Option<(&'static str, &'static str)> {
    Some(match status {
        "Queued" => (
            "Queued",
            "The fix task is queued and waiting to be picked up by an AI agent.",
        ),
        "Running" => (
            "In Progress",
            "An AI agent is working on a fix for this exception.",
        ),
        "WaitingForApproval" => (
            "Waiting for Approval",
            "The run is paused waiting for an approval.",
        ),
        "Completed" => (
            "Completed",
            "The AI agent finished. Review the pull request it opened for the proposed fix.",
        ),
        "NoFixFound" => ("No Fix Found", "The AI agent reviewed the code and did not find a fix to propose, so it opened no pull request."),
        "Error" => ("Error", "The AI agent could not complete the fix."),
        "Cancelled" => (
            "Cancelled",
            "The fix task was cancelled before an agent completed it.",
        ),
        "Stale" => ("Stale", "The AI agent stopped reporting progress and the run was marked as stale. You can retry the fix."),
        _ => return None,
    })
}

/// A turn, as the exception's page tells how its task stands.
#[derive(Debug, Clone)]
struct Turn {
    /// The task it is a turn of: its own id for a task's first turn.
    task_id: Uuid,
    task_type: CodeFixTaskType,
    status: String,
    error_message: Option<String>,
    created_at: DateTime<Utc>,
}

impl Turn {
    fn read(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        let id: Uuid = row.try_get("_id")?;
        let task_type: Option<String> = row.try_get("codeFixTaskType")?;
        Ok(Self {
            task_id: row.try_get::<Option<Uuid>, _>("codeTaskId")?.unwrap_or(id),
            task_type: CodeFixTaskType::from_database_value(task_type.as_deref()),
            status: row
                .try_get::<Option<String>, _>("status")?
                .filter(|status| !status.is_empty())
                .unwrap_or_else(|| "Queued".to_string()),
            error_message: row.try_get("errorMessage")?,
            created_at: row.try_get("createdAt")?,
        })
    }
}

const TURN_COLUMNS: &str =
    r#""_id", "codeTaskId", "codeFixTaskType", "status", "errorMessage", "createdAt""#;

/// What starts and follows the tasks of an exception.
#[derive(Clone)]
pub struct ExceptionFixes {
    db: Arc<PgService>,
    pool: PgPool,
    llm: Arc<dyn ProjectLlm>,
    readiness: Arc<CodeFixReadiness>,
}

/// Nothing of the stores is printed.
impl std::fmt::Debug for ExceptionFixes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExceptionFixes")
            .field("readiness", &self.readiness)
            .finish_non_exhaustive()
    }
}

impl ExceptionFixes {
    /// Tasks written with `db` (hooks and all) over `pool`, started while `llm` says the
    /// project has AI on, and `readiness` that one can be carried out.
    pub fn new(
        db: Arc<PgService>,
        pool: PgPool,
        llm: Arc<dyn ProjectLlm>,
        readiness: Arc<CodeFixReadiness>,
    ) -> Self {
        Self {
            db,
            pool,
            llm,
            readiness,
        }
    }

    /// Queues a task of `task_type` for `exception`, asked by the person `props` are of
    /// (`createCodeFixRunForException`): its id.
    pub async fn start(
        &self,
        props: &InteractionProps,
        exception: &ExceptionToFix,
        task_type: CodeFixTaskType,
    ) -> Result<Uuid, DbError> {
        self.start_asked(props, exception, task_type, ExceptionFixAsked::default())
            .await
    }

    /// [`Self::start`], asked from an AI insight, or in a repository the person picked
    /// (`createCodeFixRunForException`'s `triggeredByAiInsightId` and `codeRepositoryId`).
    pub async fn start_asked(
        &self,
        props: &InteractionProps,
        exception: &ExceptionToFix,
        task_type: CodeFixTaskType,
        asked: ExceptionFixAsked<'_>,
    ) -> Result<Uuid, DbError> {
        let project_id = exception.project_id;
        self.llm.assert_project_ai_enabled(project_id).await?;
        if exception.is_resolved {
            return Err(bad(EXCEPTION_RESOLVED_MESSAGE));
        }
        if exception.is_archived {
            return Err(bad(EXCEPTION_ARCHIVED_MESSAGE));
        }
        let (readiness, repository_id) = match asked.repository_id {
            Some(picked) => {
                self.readiness
                    .exception_readiness_in_repository(project_id, picked)
                    .await?
            }
            None => {
                self.readiness
                    .exception_readiness_and_repository(project_id, exception.trace())
                    .await?
            }
        };
        let missing = readiness.missing_titles();
        let Some(repository_id) = repository_id.filter(|_| missing.is_empty()) else {
            return Err(bad(format!(
                "Cannot start the AI fix — missing prerequisites: {}.",
                missing.join(", ")
            )));
        };
        let access = Access {
            db: &self.db,
            props,
            project_id,
        };
        if !access.can_ask(repository_id).await? {
            return Err(DbError::NotAuthorized(
                EXCEPTION_FIX_NOT_ALLOWED_MESSAGE.to_string(),
            ));
        }
        // OneUptime asks for no person: not while people hold this kind of fix at Level 0.
        if props.is_root && props.user_id.is_none() {
            let held =
                held_at_manual(&self.pool, project_id, task_type, Some(repository_id)).await?;
            if let Some(held) = held {
                return Err(bad(held));
            }
        }

        // The checks and the row are one step for the project: of two asked at the same
        // moment, the second sees the first. A lock of the exceptions' own: the run is written
        // through the model service, whose hooks take the project's fixes' lock themselves.
        let mut transaction = self.pool.begin().await.map_err(failed)?;
        lock_exception_fixes(&mut transaction, project_id)
            .await
            .map_err(failed)?;
        assert_not_on_its_way(&mut transaction, exception, task_type).await?;
        assert_no_similar_fix(&mut transaction, exception, task_type).await?;
        let mut data = Map::from_iter([
            ("projectId".to_string(), json!(project_id)),
            ("runType".to_string(), json!("CodeFix")),
            ("codeFixTaskType".to_string(), json!(task_type.as_str())),
            ("status".to_string(), json!("Queued")),
            (
                "triggeredByTelemetryExceptionId".to_string(),
                json!(exception.id),
            ),
            ("codeRepositoryId".to_string(), json!(repository_id)),
        ]);
        if let Some(user_id) = props.user_id.as_deref() {
            data.insert("userId".to_string(), json!(user_id));
        }
        // The finding it is for.
        if let Some(insight_id) = asked.ai_insight_id {
            data.insert("triggeredByAiInsightId".to_string(), json!(insight_id));
        }
        if let Some(llm_provider_id) = asked.llm_provider_id {
            data.insert("llmProviderId".to_string(), json!(llm_provider_id));
        }
        let mut context = Map::new();
        name_rules(&mut context, asked.ai_rule_ids);
        if !context.is_empty() {
            data.insert("taskContext".to_string(), Value::Object(context));
        }
        let created = self
            .db
            .create(table("AIRun")?, data, &InteractionProps::root(), Vec::new())
            .await?;
        transaction.commit().await.map_err(failed)?;
        let id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| DbError::Database("the AI fix run has no id".to_string()))?;
        // The person asked again for a fix that was closed unmerged: its automatic fixes may
        // go on, now that this one is really on its way.
        if exception.is_fix_declined && task_type == CodeFixTaskType::FixException {
            let cleared = self
                .db
                .update_one_by_id(
                    table("TelemetryException")?,
                    exception.id,
                    Map::from_iter([("aiFixDeclinedAt".to_string(), Value::Null)]),
                    None,
                    &InteractionProps::root(),
                )
                .await;
            if let Err(error) = cleared {
                tracing::error!(exception_id = %exception.id, "could not clear an exception's declined fix: {error}");
            }
        }
        Ok(id)
    }

    /// How the exception's tasks stand: the latest of each recipe, newest first, as its page
    /// reads them. A task the reader may not read says only that there is one of its recipe.
    pub async fn latest_tasks(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        exception_id: Uuid,
    ) -> Result<Value, DbError> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT DISTINCT ON (COALESCE("codeFixTaskType", 'FixException')) {TURN_COLUMNS}
               FROM "AIRun"
               WHERE "projectId" = $1 AND "triggeredByTelemetryExceptionId" = $2
                 AND "runType" = 'CodeFix' AND "deletedAt" IS NULL
               ORDER BY COALESCE("codeFixTaskType", 'FixException'), "createdAt" DESC, "_id" DESC"#
        )))
        .bind(project_id)
        .bind(exception_id)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut turns = rows
            .iter()
            .map(Turn::read)
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)?;
        turns.sort_by_key(|turn| Reverse(turn.created_at));
        let task_ids: Vec<Uuid> = turns.iter().map(|turn| turn.task_id).collect();
        let readable = Runs {
            pool: &self.pool,
            project_id,
        }
        .readable_ids(&task_ids, props)
        .await?;
        let newest = self.newest_turns(project_id, &task_ids).await?;
        let shown = |turn: &Turn| {
            if !readable.contains(&turn.task_id) {
                return json!({ "taskType": turn.task_type.as_str(), "isHidden": true });
            }
            // Its newest turn says how it stands: a fix asked again, or a reply in Code.
            let latest = newest.get(&turn.task_id).unwrap_or(turn);
            let text = status_text(&latest.status);
            json!({
                "_id": turn.task_id,
                "status": latest.status,
                "statusMessage": latest.error_message,
                "statusTitle": text.map(|(title, _)| title),
                "statusDescription": text.map(|(_, description)| description),
                "createdAt": to_iso_string(turn.created_at),
                "taskType": turn.task_type.as_str(),
            })
        };
        let Some(first) = turns.first() else {
            return Ok(json!({ "hasActiveTask": false, "aiAgentTask": null, "aiAgentTasks": [] }));
        };
        let standing = newest.get(&first.task_id).unwrap_or(first);
        let is_over = matches!(
            standing.status.as_str(),
            "Completed" | "NoFixFound" | "Error" | "Cancelled" | "Stale"
        );
        Ok(json!({
            "hasActiveTask": readable.contains(&first.task_id) && !is_over,
            "aiAgentTask": shown(first),
            "aiAgentTasks": turns.iter().map(shown).collect::<Vec<_>>(),
        }))
    }

    /// The newest turn of each task.
    async fn newest_turns(
        &self,
        project_id: Uuid,
        task_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Turn>, DbError> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT DISTINCT ON (COALESCE("codeTaskId", "_id")) {TURN_COLUMNS}
               FROM "AIRun"
               WHERE "projectId" = $1 AND "runType" = 'CodeFix' AND "deletedAt" IS NULL
                 AND ("_id" = ANY($2) OR "codeTaskId" = ANY($2))
               ORDER BY COALESCE("codeTaskId", "_id"), "createdAt" DESC, "_id" DESC"#
        )))
        .bind(project_id)
        .bind(task_ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        rows.iter()
            .map(|row| Turn::read(row).map(|turn| (turn.task_id, turn)))
            .collect::<Result<HashMap<_, _>, _>>()
            .map_err(failed)
    }
}

/// Holds the exception fixes of `project_id` still until `connection`'s transaction ends (the
/// per-project mutex of `createCodeFixRunForException`): of two similar exceptions asked at the
/// same moment, the second sees the first's run.
async fn lock_exception_fixes(
    connection: &mut PgConnection,
    project_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!(
            "TelemetryExceptionService.createCodeFixRunForException:{project_id}"
        ))
        .execute(connection)
        .await?;
    Ok(())
}

/// No task of the exception and the recipe is on its way (`validateNoActiveCodeFixRunExists`).
async fn assert_not_on_its_way(
    connection: &mut PgConnection,
    exception: &ExceptionToFix,
    task_type: CodeFixTaskType,
) -> Result<(), DbError> {
    let problems = RunFacts {
        code_fix_task_type: Some(task_type.as_str()),
        telemetry_exception_id: Some(exception.id),
        ..RunFacts::default()
    }
    .problems();
    for problem in &problems {
        if is_on_its_way(connection, exception.project_id, problem)
            .await
            .map_err(failed)?
        {
            return Err(bad(on_its_way_message(task_type)));
        }
    }
    Ok(())
}

/// No exception of the same type and message has a task of the recipe on its way, or an open
/// pull request of one (`validateNoOpenFixForSimilarException`): this one's own open pull
/// request too.
async fn assert_no_similar_fix(
    connection: &mut PgConnection,
    exception: &ExceptionToFix,
    task_type: CodeFixTaskType,
) -> Result<(), DbError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT DISTINCT ex."_id", ex."message"
           FROM "AIRun" fix
           INNER JOIN "TelemetryException" ex
             ON ex."_id" = fix."triggeredByTelemetryExceptionId" AND ex."projectId" = $1
                AND ex."deletedAt" IS NULL AND COALESCE(ex."exceptionType", '') = $3
           WHERE fix."projectId" = $1 AND fix."runType" = 'CodeFix' AND fix."deletedAt" IS NULL
             AND (fix."codeFixTaskType" = $2
                  OR ($2 = 'FixException' AND fix."codeFixTaskType" IS NULL))
             AND EXISTS (
               SELECT 1 FROM "AIRun" turn
               WHERE turn."projectId" = $1 AND turn."runType" = 'CodeFix' AND turn."deletedAt" IS NULL
                 AND (turn."_id" = fix."_id" OR turn."codeTaskId" = fix."_id")
                 AND (turn."status" NOT IN ({TERMINAL_STATUSES_SQL})
                      OR EXISTS (
                        SELECT 1 FROM "AIAgentTaskPullRequest" pr
                        WHERE pr."aiRunId" = turn."_id" AND pr."projectId" = $1
                          AND pr."pullRequestState" = 'open' AND pr."deletedAt" IS NULL)))"#
    )))
    .bind(exception.project_id)
    .bind(task_type.as_str())
    .bind(&exception.exception_type)
    .fetch_all(connection)
    .await
    .map_err(failed)?;
    let message = normalize_exception_text(&exception.message);
    for row in &rows {
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let other: Option<String> = row.try_get("message").map_err(failed)?;
        if normalize_exception_text(&other.unwrap_or_default()) != message {
            continue;
        }
        return Err(if id == exception.id {
            bad(EXCEPTION_HAS_OPEN_PULL_REQUEST_MESSAGE)
        } else {
            bad(format!("A similar exception (same type and normalized message, exception {id}) already has an AI agent task in progress or an open AI pull request. Review that pull request instead of opening another one for the same root cause."))
        });
    }
    Ok(())
}

#[cfg(test)]
#[path = "exception_fix_tests.rs"]
mod tests;
