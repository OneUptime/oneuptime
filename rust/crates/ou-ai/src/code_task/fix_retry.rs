//! TRY AGAIN ON A FIX ONEUPTIME STARTED (Node's `CodeTaskFixRetry`).
//!
//! A fix OneUptime started - Fix with AI on an exception, a trace or a service's logs or
//! traces, an AI insight's fix, an investigation's fix pull request - has no words of its own:
//! it is asked again with the context it started with, as a new turn of the same task. The
//! conversation keeps the turn that failed, and the new one carries what the first carried.
//!
//! A fix is asked again only when nothing says it may already have written: no pull request
//! recorded by the turn or anywhere in its task, and no line in its trail a Runner logs just
//! before it pushes or opens one. A new turn works on a branch of its own, so a fix that may
//! have pushed would open a second pull request beside the first: it is refused, and the
//! person can reply in the task instead, which builds on the pull request.
//!
//! Everything that holds a new fix holds this one: the daily fix-task limits of its incident
//! or alert, one fix at a time of the same problem, an exception still open, and an
//! investigation's fix only from the latest investigation. They are read in the transaction
//! that writes the turn, under the locks a new fix and a new investigation take.

use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::DbError;
use serde_json::Value;
use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

use super::reads::Turn;
use super::writes::CODE_TASK_TRY_AGAIN_NOT_IN_CODE_MESSAGE;
use crate::code_fix::auto_retry::task_may_have_written;
use crate::code_fix::fix_budget::{budget_refusal, FixLane};
use crate::code_fix::on_its_way::{is_on_its_way, lock_project, RunFacts};

/// `CODE_TASK_TRY_AGAIN_MAY_HAVE_WRITTEN_MESSAGE`.
pub const CODE_TASK_TRY_AGAIN_MAY_HAVE_WRITTEN_MESSAGE: &str = "OneUptime AI may already have pushed a branch or opened a pull request for this task, so it does not start it again: that could open a second one. Reply with what you want AI to do instead.";

/// `CODE_TASK_TRY_AGAIN_FIX_ON_ITS_WAY_MESSAGE`.
pub const CODE_TASK_TRY_AGAIN_FIX_ON_ITS_WAY_MESSAGE: &str = "OneUptime AI is already working on another fix for the same problem. Wait for it to finish, then try again if you still need to.";

/// `CODE_TASK_TRY_AGAIN_EXCEPTION_RESOLVED_MESSAGE`.
pub const CODE_TASK_TRY_AGAIN_EXCEPTION_RESOLVED_MESSAGE: &str = "This exception is resolved, so OneUptime AI does not fix it again. Unresolve it first, then try again.";

/// `CODE_TASK_TRY_AGAIN_EXCEPTION_ARCHIVED_MESSAGE`.
pub const CODE_TASK_TRY_AGAIN_EXCEPTION_ARCHIVED_MESSAGE: &str = "This exception is archived, so OneUptime AI does not fix it again. Unarchive it first, then try again.";

/// `CODE_TASK_TRY_AGAIN_EXCEPTION_GONE_MESSAGE`.
pub const CODE_TASK_TRY_AGAIN_EXCEPTION_GONE_MESSAGE: &str =
    "The exception this fix was for is gone, so OneUptime AI cannot fix it again.";

/// `CODE_TASK_TRY_AGAIN_INVESTIGATION_MOVED_MESSAGE`.
pub const CODE_TASK_TRY_AGAIN_INVESTIGATION_MOVED_MESSAGE: &str = "This fix came from an investigation that is no longer the latest one. Start a fix from the latest investigation instead.";

fn refused(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!("a fix could not be asked again: {error}"))
}

/// Why a fix's failed or stopped turn is not asked again, for a person who could otherwise ask
/// it (`getRefusal`): it may already have written. What a task's page says in place of Try
/// again; none for a turn that is no fix.
pub(crate) async fn refusal(
    pool: &PgPool,
    task_id: Uuid,
    turn_id: Uuid,
    recipe: Option<&str>,
) -> Result<Option<&'static str>, DbError> {
    if !CodeFixTaskType::is_fix_asked_again(recipe) {
        return Ok(None);
    }
    let may_have_written = task_may_have_written(pool, turn_id, task_id)
        .await
        .map_err(failed)?;
    Ok(may_have_written.then_some(CODE_TASK_TRY_AGAIN_MAY_HAVE_WRITTEN_MESSAGE))
}

/// What a fix carries that it is asked again with, as far as it is decided on.
struct Fix {
    recipe: CodeFixTaskType,
    code_fix_task_type: Option<String>,
    code_repository_id: Option<Uuid>,
    telemetry_exception_id: Option<Uuid>,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    ai_insight_id: Option<Uuid>,
    task_context: Option<Value>,
}

impl Fix {
    async fn read(pool: &PgPool, project_id: Uuid, turn_id: Uuid) -> Result<Self, DbError> {
        let row = sqlx::query(
            r#"SELECT "codeFixTaskType", "codeRepositoryId", "triggeredByTelemetryExceptionId",
                      "triggeredByIncidentId", "triggeredByAlertId", "triggeredByAiInsightId",
                      "taskContext"
               FROM "AIRun"
               WHERE "_id" = $1 AND "projectId" = $2 AND "runType" = 'CodeFix'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(turn_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Err(refused(CODE_TASK_TRY_AGAIN_NOT_IN_CODE_MESSAGE));
        };
        let code_fix_task_type: Option<String> = row.try_get("codeFixTaskType").map_err(failed)?;
        if !CodeFixTaskType::is_fix_asked_again(code_fix_task_type.as_deref()) {
            return Err(refused(CODE_TASK_TRY_AGAIN_NOT_IN_CODE_MESSAGE));
        }
        let incident_id = row.try_get("triggeredByIncidentId").map_err(failed)?;
        let alert_id: Option<Uuid> = row.try_get("triggeredByAlertId").map_err(failed)?;
        Ok(Self {
            recipe: CodeFixTaskType::from_database_value(code_fix_task_type.as_deref()),
            code_fix_task_type,
            code_repository_id: row.try_get("codeRepositoryId").map_err(failed)?,
            telemetry_exception_id: row
                .try_get("triggeredByTelemetryExceptionId")
                .map_err(failed)?,
            incident_id,
            // One of the two: the incident's, when the turn names both.
            alert_id: alert_id.filter(|_| incident_id.is_none()),
            ai_insight_id: row.try_get("triggeredByAiInsightId").map_err(failed)?,
            task_context: row.try_get("taskContext").map_err(failed)?,
        })
    }

    /// The exception the fix is for is still there, and still open
    /// (`assertExceptionMayBeFixed`).
    async fn assert_exception_open(&self, pool: &PgPool, project_id: Uuid) -> Result<(), DbError> {
        let Some(exception_id) = self
            .telemetry_exception_id
            .filter(|_| self.recipe.requires_telemetry_exception())
        else {
            return Ok(());
        };
        let found: Option<(Option<bool>, Option<bool>)> = sqlx::query_as(
            r#"SELECT "isResolved", "isArchived" FROM "TelemetryException"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(exception_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(failed)?;
        match found {
            None => Err(refused(CODE_TASK_TRY_AGAIN_EXCEPTION_GONE_MESSAGE)),
            Some((Some(true), _)) => Err(refused(CODE_TASK_TRY_AGAIN_EXCEPTION_RESOLVED_MESSAGE)),
            Some((_, Some(true))) => Err(refused(CODE_TASK_TRY_AGAIN_EXCEPTION_ARCHIVED_MESSAGE)),
            Some(_) => Ok(()),
        }
    }

    /// No other fix of the same problem is on its way (`assertNoOtherFixOnItsWay`). The task's
    /// own turns are all done: its latest failed or was stopped.
    async fn assert_no_other(
        &self,
        connection: &mut PgConnection,
        project_id: Uuid,
    ) -> Result<(), DbError> {
        let problems = RunFacts {
            code_fix_task_type: self.code_fix_task_type.as_deref(),
            code_repository_id: self.code_repository_id,
            telemetry_exception_id: self.telemetry_exception_id,
            incident_id: self.incident_id,
            alert_id: self.alert_id,
            ai_insight_id: self.ai_insight_id,
            task_context: self.task_context.as_ref(),
        }
        .problems();
        for problem in &problems {
            if is_on_its_way(connection, project_id, problem)
                .await
                .map_err(failed)?
            {
                return Err(refused(CODE_TASK_TRY_AGAIN_FIX_ON_ITS_WAY_MESSAGE));
            }
        }
        Ok(())
    }

    /// The day's fix tasks of its incident's or alert's lane leave room for this one
    /// (`FixRunBudget.assertWithinBudget`).
    async fn assert_within_budget(
        &self,
        connection: &mut PgConnection,
        project_id: Uuid,
    ) -> Result<(), DbError> {
        let lane = FixLane::of(self.incident_id, self.alert_id);
        match budget_refusal(connection, project_id, lane)
            .await
            .map_err(failed)?
        {
            Some(reason) => Err(refused(reason)),
            None => Ok(()),
        }
    }

    /// An investigation's fix is worked out from the latest investigation of its incident or
    /// alert, and only while that recommends a change in the code
    /// (`assertLatestRecommendedInvestigationSource`). Read once no new investigation of the
    /// record can be started until the turn is written.
    async fn assert_latest_investigation(
        &self,
        connection: &mut PgConnection,
        project_id: Uuid,
    ) -> Result<(), DbError> {
        if self.recipe != CodeFixTaskType::FixFromIncident {
            return Ok(());
        }
        let (kind, subject_id) = match (self.incident_id, self.alert_id) {
            (Some(id), _) => ("incident", id),
            (None, Some(id)) => ("alert", id),
            (None, None) => return Err(refused(CODE_TASK_TRY_AGAIN_INVESTIGATION_MOVED_MESSAGE)),
        };
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
            .bind(format!("ai-investigation:{kind}:{subject_id}"))
            .execute(&mut *connection)
            .await
            .map_err(failed)?;
        let latest = sqlx::query(
            r#"SELECT "_id", "status", "codeFixRecommendation", "taskContext" FROM "AIRun"
               WHERE "projectId" = $1 AND "runType" = 'Investigation' AND "deletedAt" IS NULL
                 AND CASE WHEN $2 THEN "triggeredByIncidentId" ELSE "triggeredByAlertId" END = $3
               ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(project_id)
        .bind(kind == "incident")
        .bind(subject_id)
        .fetch_optional(connection)
        .await
        .map_err(failed)?;
        let is_latest = match latest {
            None => false,
            Some(latest) => {
                let id: Uuid = latest.try_get("_id").map_err(failed)?;
                let status: Option<String> = latest.try_get("status").map_err(failed)?;
                let recommendation: Option<String> =
                    latest.try_get("codeFixRecommendation").map_err(failed)?;
                let context: Option<Value> = latest.try_get("taskContext").map_err(failed)?;
                let asked = investigation_snapshot(self.task_context.as_ref());
                asked.is_some()
                    && asked.map(|(run_id, _)| run_id.to_lowercase()) == Some(id.to_string())
                    && status.as_deref() == Some("Completed")
                    && recommendation.as_deref() == Some("Recommended")
                    && investigation_snapshot(context.as_ref()) == asked
            }
        };
        if is_latest {
            return Ok(());
        }
        Err(refused(CODE_TASK_TRY_AGAIN_INVESTIGATION_MOVED_MESSAGE))
    }
}

/// The investigation a fix came from, and the analysis it was worked out from
/// (`getInvestigationCodeFixTaskSnapshot`).
fn investigation_snapshot(context: Option<&Value>) -> Option<(&str, &str)> {
    let text = |key: &str| {
        context
            .and_then(|context| context.get(key))
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
    };
    Some((
        text("sourceInvestigationRunId")?,
        text("sourceInvestigationAnalysisMarkdown")?,
    ))
}

/// Asks the fix's turn `turn_id` again (`createTurn`): a new turn of `task`, queued, that
/// carries what the turn carried, asked by `user_id`. Called with the task held, so it takes
/// one turn at a time; refused, saying why, when it cannot be asked again.
pub(crate) async fn create_turn(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Option<Uuid>,
    task: &Turn,
    turn_id: Uuid,
) -> Result<Uuid, DbError> {
    let fix = Fix::read(pool, project_id, turn_id).await?;
    if task_may_have_written(pool, turn_id, task.id)
        .await
        .map_err(failed)?
    {
        return Err(refused(CODE_TASK_TRY_AGAIN_MAY_HAVE_WRITTEN_MESSAGE));
    }
    fix.assert_exception_open(pool, project_id).await?;

    let mut transaction = pool.begin().await.map_err(failed)?;
    lock_project(&mut transaction, project_id)
        .await
        .map_err(failed)?;
    fix.assert_no_other(&mut transaction, project_id).await?;
    fix.assert_within_budget(&mut transaction, project_id)
        .await?;
    fix.assert_latest_investigation(&mut transaction, project_id)
        .await?;
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status", "codeFixTaskType",
               "codeTaskId", "userId", "codeRepositoryId", "triggeredByTelemetryExceptionId",
               "triggeredByIncidentId", "triggeredByAlertId", "triggeredByAiInsightId",
               "triggeredBySecurityCaseId", "triggeredByDataSecurityIssueId", "llmProviderId",
               "taskContext", "carriedIncidentIds", "carriedAlertIds", "createdAt", "updatedAt",
               "createdByActorType")
           SELECT $1, 1, "projectId", "runType", 'Queued', $3, $4, $5,
                  COALESCE("codeRepositoryId", $6), "triggeredByTelemetryExceptionId",
                  "triggeredByIncidentId",
                  CASE WHEN "triggeredByIncidentId" IS NULL THEN "triggeredByAlertId" END,
                  "triggeredByAiInsightId", "triggeredBySecurityCaseId",
                  "triggeredByDataSecurityIssueId", "llmProviderId", "taskContext",
                  "carriedIncidentIds", "carriedAlertIds", now(), now(), 'System'
           FROM "AIRun" WHERE "_id" = $2"#,
    )
    .bind(id)
    .bind(turn_id)
    .bind(fix.recipe.as_str())
    .bind(task.id)
    .bind(user_id)
    .bind(task.code_repository_id)
    .execute(&mut *transaction)
    .await
    .map_err(failed)?;
    transaction.commit().await.map_err(failed)?;
    Ok(id)
}
