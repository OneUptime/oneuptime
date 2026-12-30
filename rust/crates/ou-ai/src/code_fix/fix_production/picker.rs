//! Which check a merged fix pull request is watched with, when it merges (Node's
//! `FixProductionCheckPicker`; [`super::super::fix_pull_request_read`] writes it).
//!
//! Its recipe picks most ([`FixProductionCheck::for_task_type`]): an exception's fix, a slow
//! operation's, an incident's root cause, a telemetry improvement, an LLM quality fix. A task
//! that names a Data Security issue ([`super::data_security_target`]) is watched with the
//! telemetry leak or the store configuration check by its issue's store, however the task was
//! asked. A request in Code is told apart by what its task names: a Data Security issue, an AI
//! insight (`AIRun.triggeredByAiInsightId`, the check matching the insight's type), a fix of a
//! fix that regressed (its follow-up's check), or an exception. A reply turn reads its task's
//! first turn. A task's read that fails falls back to its recipe's check: the fix is still
//! followed when its recipe has one, never lost.

use ou_code_host::task_type::CodeFixTaskType;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::check::FixProductionCheck;
use super::data_security_target::read_data_security_fix_target;

/// What picks a merged fix's check: the database its runs and insights are read from.
#[derive(Debug, Clone)]
pub struct FixProductionCheckPicker {
    pool: PgPool,
}

/// What a run says of what its fix is for.
#[derive(Debug, Default)]
struct RunSubject {
    project_id: Option<Uuid>,
    code_task_id: Option<Uuid>,
    insight_id: Option<Uuid>,
    exception_id: Option<Uuid>,
    follow_up_check: Option<FixProductionCheck>,
}

impl RunSubject {
    fn names_nothing(&self) -> bool {
        self.insight_id.is_none() && self.follow_up_check.is_none() && self.exception_id.is_none()
    }
}

/// The check a fix of a fix that regressed is watched with (`getFixRegressionFollowUpTaskContext`
/// and its `productionCheck`): the follow-up's own, an exception's when it names none - or none
/// when the task's context holds no follow-up, or one that names a check this server does not
/// know.
pub fn follow_up_check(task_context: Option<&Value>) -> Option<FixProductionCheck> {
    let follow_up = task_context?.get("regressionFollowUp")?.as_object()?;
    let names_original = follow_up
        .get("originalPullRequestId")
        .and_then(Value::as_str)
        .is_some_and(|id| !id.trim().is_empty());
    let round = follow_up.get("roundNumber").and_then(Value::as_f64);
    let is_round = round.is_some_and(|round| {
        round.fract() == 0.0 && round.abs() <= 9_007_199_254_740_991.0 && round >= 2.0
    });
    let is_trigger = matches!(
        follow_up.get("trigger").and_then(Value::as_str),
        Some("automatic" | "manual")
    );
    if !names_original || !is_round || !is_trigger {
        return None;
    }
    let stored = match follow_up.get("productionCheck") {
        None | Some(Value::Null) => None,
        Some(Value::String(check)) => Some(check.as_str()),
        // Not a string: not a check this server knows.
        Some(_) => return None,
    };
    FixProductionCheck::from_database_value(stored)
}

impl FixProductionCheckPicker {
    /// Reads runs and insights on `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The check a merged fix of run `ai_run_id`, of recipe `task_type`, is watched with, or
    /// none (`forRun`).
    pub async fn for_run(
        &self,
        ai_run_id: Uuid,
        task_type: CodeFixTaskType,
    ) -> Option<FixProductionCheck> {
        match read_data_security_fix_target(&self.pool, ai_run_id).await {
            Ok(Some(target)) => return Some(target.check),
            Ok(None) => {}
            Err(error) => {
                tracing::error!(
                    "Fix verification: could not read which Data Security issues run {ai_run_id} fixes; it is watched by its recipe: {error}"
                );
            }
        }
        if let Some(check) = FixProductionCheck::for_task_type(task_type) {
            return Some(check);
        }
        if task_type != CodeFixTaskType::CodeRequest {
            return None;
        }
        match self.for_insight_run(ai_run_id).await {
            Ok(check) => check,
            Err(error) => {
                tracing::error!(
                    "Fix verification: could not read which AI insight run {ai_run_id} fixes; it is not watched: {error}"
                );
                None
            }
        }
    }

    /// What run `id` says of what its fix is for, held to `project_id` when given.
    async fn read_subject(
        &self,
        id: Uuid,
        project_id: Option<Uuid>,
    ) -> Result<Option<RunSubject>, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT "projectId", "codeTaskId", "triggeredByAiInsightId",
                      "triggeredByTelemetryExceptionId", "taskContext"
               FROM "AIRun"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR "projectId" = $2)"#,
        )
        .bind(id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let task_context: Option<Value> = row.try_get("taskContext")?;
        Ok(Some(RunSubject {
            project_id: row.try_get("projectId")?,
            code_task_id: row.try_get("codeTaskId")?,
            insight_id: row.try_get("triggeredByAiInsightId")?,
            exception_id: row.try_get("triggeredByTelemetryExceptionId")?,
            follow_up_check: follow_up_check(task_context.as_ref()),
        }))
    }

    /// The check of a request in Code that names an AI insight, a regressed fix, or an
    /// exception - on itself or its task's first turn (`forInsightRun`). Every read is held to
    /// the run's project.
    async fn for_insight_run(
        &self,
        ai_run_id: Uuid,
    ) -> Result<Option<FixProductionCheck>, sqlx::Error> {
        let Some(run) = self.read_subject(ai_run_id, None).await? else {
            return Ok(None);
        };
        let Some(project_id) = run.project_id else {
            return Ok(None);
        };
        let mut subject = run;
        if subject.names_nothing() {
            if let Some(first_turn_id) = subject.code_task_id.filter(|id| *id != ai_run_id) {
                subject = self
                    .read_subject(first_turn_id, Some(project_id))
                    .await?
                    .unwrap_or_default();
            }
        }
        if let Some(insight_id) = subject.insight_id {
            let insight_type: Option<String> = sqlx::query_scalar(
                r#"SELECT "insightType" FROM "AIInsight"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(insight_id)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?;
            if let Some(check) = insight_type
                .as_deref()
                .and_then(FixProductionCheck::for_insight_type)
            {
                return Ok(Some(check));
            }
        }
        if let Some(check) = subject.follow_up_check {
            return Ok(Some(check));
        }
        Ok(subject.exception_id.map(|_| FixProductionCheck::Exception))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_fix_of_a_regressed_fix_is_watched_with_its_follow_ups_check() {
        let follow_up = |extra: Value| {
            let mut context = json!({
                "regressionFollowUp": {
                    "originalPullRequestId": "9b5c4e7e-0000-4000-8000-000000000001",
                    "roundNumber": 2,
                    "trigger": "automatic",
                    "regressionSummary": "It happened again.",
                }
            });
            if let (Some(target), Some(extra)) = (
                context
                    .get_mut("regressionFollowUp")
                    .and_then(Value::as_object_mut),
                extra.as_object(),
            ) {
                target.extend(extra.clone());
            }
            context
        };
        assert_eq!(
            follow_up_check(Some(&follow_up(
                json!({ "productionCheck": "Performance" })
            ))),
            Some(FixProductionCheck::Performance)
        );
        // None named is an exception's, as Node reads a stored check.
        assert_eq!(
            follow_up_check(Some(&follow_up(json!({})))),
            Some(FixProductionCheck::Exception)
        );
        assert_eq!(
            follow_up_check(Some(&follow_up(json!({ "productionCheck": "Newer" })))),
            None
        );
        // Not a follow-up: no original, a first round, or another trigger.
        for broken in [
            json!({ "originalPullRequestId": " " }),
            json!({ "roundNumber": 1 }),
            json!({ "roundNumber": 2.5 }),
            json!({ "trigger": "later" }),
        ] {
            assert_eq!(
                follow_up_check(Some(&follow_up(broken.clone()))),
                None,
                "{broken}"
            );
        }
        assert_eq!(follow_up_check(Some(&json!({}))), None);
        assert_eq!(follow_up_check(None), None);
    }
}
