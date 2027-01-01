//! Auto-remediation, code-fix task/PR, and agent/runner queries for [`PgAiPipelinesStore`].

use super::*;

use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use ou_model_hooks::code_repository::does_runner_work_in_a_repository;
use ou_model_hooks::runner::is_kubernetes_agent_runner_row;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::code_fix::auto_retry::try_again_later;
use crate::pipelines::CodeFixTaskRecord;
use crate::store::pipelines::{
    truncate_chars, AiAgentRecord, AutoRemediationDecisionRecord, AutoRemediationSuggestionRecord,
    AutoRemediationSuggestionUpdate, CodeFixAgentSource, CodeFixClaimer, CodeFixExceptionDetails,
    CodeFixRepositoryRecord, CodeFixRunEnd, PullRequestRecord, RepositoryRunnerDecision,
};

impl PgAiPipelinesStore {
    pub(super) async fn pg_create_remediation_suggestion(
        &self,
        suggestion: AutoRemediationSuggestionRecord,
    ) -> Result<AutoRemediationSuggestionRecord, DbError> {
        let id = parse_uuid("suggestionId", &suggestion.id)?;
        let project_id = parse_uuid("projectId", &suggestion.project_id)?;
        let incident_id = parse_opt_uuid("incidentId", suggestion.incident_id.as_deref())?;
        let alert_id = parse_opt_uuid("alertId", suggestion.alert_id.as_deref())?;
        let runbook_id = parse_opt_uuid("runbookId", suggestion.runbook_id.as_deref())?;
        let runbook_execution_id = parse_opt_uuid(
            "runbookExecutionId",
            suggestion.runbook_execution_id.as_deref(),
        )?;
        let ai_run_id = parse_opt_uuid("aiRunId", suggestion.ai_run_id.as_deref())?;
        let approved_by = parse_opt_uuid(
            "approvedByUserId",
            suggestion.approved_by_user_id.as_deref(),
        )?;
        let dismissed_by = parse_opt_uuid(
            "dismissedByUserId",
            suggestion.dismissed_by_user_id.as_deref(),
        )?;
        let saved_runbook_id = parse_opt_uuid(
            "savedAsRunbookId",
            suggestion.saved_as_runbook_id.as_deref(),
        )?;

        let sql = format!(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "incidentId", "alertId",
                   "ruleNameSnapshot", "runbookId", "runbookNameSnapshot",
                   "status", "executionMode", "suggestionType", "rationaleMarkdown",
                   "aiRunId", "commandPlan", "mcpToolCallPlan",
                   "approvedByUserId", "approvedAt", "dismissedByUserId", "dismissedAt",
                   "savedAsRunbookId", "runbookExecutionId", "createdByActorType"
               )
               VALUES (
                   $1, 1, $2, $3, $4,
                   $5, $6, $7,
                   $8, $9, $10, $11,
                   $12, $13, $14,
                   $15, $16, $17, $18,
                   $19, $20, 'System'
               )
               RETURNING {SUGGESTION_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(project_id)
            .bind(incident_id)
            .bind(alert_id)
            .bind(
                suggestion
                    .rule_name_snapshot
                    .as_deref()
                    .map(|s| truncate_chars(s, 100)),
            )
            .bind(runbook_id)
            .bind(
                suggestion
                    .runbook_name_snapshot
                    .as_deref()
                    .map(|s| truncate_chars(s, 100)),
            )
            .bind(truncate_chars(&suggestion.status, 100))
            .bind(truncate_chars(&suggestion.execution_mode, 100))
            .bind(truncate_chars(&suggestion.suggestion_type, 100))
            .bind(suggestion.rationale_markdown)
            .bind(ai_run_id)
            .bind(suggestion.command_plan)
            .bind(suggestion.mcp_tool_call_plan)
            .bind(approved_by)
            .bind(suggestion.approved_at)
            .bind(dismissed_by)
            .bind(suggestion.dismissed_at)
            .bind(saved_runbook_id)
            .bind(runbook_execution_id)
            .fetch_one(&self.pool)
            .await
            .map_err(failed("AutoRemediationSuggestion"))?;

        map_suggestion_row(&row).map_err(failed("AutoRemediationSuggestion"))
    }

    pub(super) async fn pg_upsert_remediation_suggestion(
        &self,
        suggestion: AutoRemediationSuggestionRecord,
    ) -> Result<AutoRemediationSuggestionRecord, DbError> {
        let id = parse_uuid("suggestionId", &suggestion.id)?;
        let project_id = parse_uuid("projectId", &suggestion.project_id)?;
        let incident_id = parse_opt_uuid("incidentId", suggestion.incident_id.as_deref())?;
        let alert_id = parse_opt_uuid("alertId", suggestion.alert_id.as_deref())?;
        let runbook_id = parse_opt_uuid("runbookId", suggestion.runbook_id.as_deref())?;
        let runbook_execution_id = parse_opt_uuid(
            "runbookExecutionId",
            suggestion.runbook_execution_id.as_deref(),
        )?;
        let ai_run_id = parse_opt_uuid("aiRunId", suggestion.ai_run_id.as_deref())?;
        let approved_by = parse_opt_uuid(
            "approvedByUserId",
            suggestion.approved_by_user_id.as_deref(),
        )?;
        let dismissed_by = parse_opt_uuid(
            "dismissedByUserId",
            suggestion.dismissed_by_user_id.as_deref(),
        )?;
        let saved_runbook_id = parse_opt_uuid(
            "savedAsRunbookId",
            suggestion.saved_as_runbook_id.as_deref(),
        )?;

        let sql = format!(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "incidentId", "alertId",
                   "ruleNameSnapshot", "runbookId", "runbookNameSnapshot",
                   "status", "executionMode", "suggestionType", "rationaleMarkdown",
                   "aiRunId", "commandPlan", "mcpToolCallPlan",
                   "approvedByUserId", "approvedAt", "dismissedByUserId", "dismissedAt",
                   "savedAsRunbookId", "runbookExecutionId", "createdByActorType"
               )
               VALUES (
                   $1, 1, $2, $3, $4,
                   $5, $6, $7,
                   $8, $9, $10, $11,
                   $12, $13, $14,
                   $15, $16, $17, $18,
                   $19, $20, 'System'
               )
               ON CONFLICT ("_id") DO UPDATE SET
                   "status" = EXCLUDED."status",
                   "suggestionType" = EXCLUDED."suggestionType",
                   "rationaleMarkdown" = COALESCE(EXCLUDED."rationaleMarkdown", "AutoRemediationSuggestion"."rationaleMarkdown"),
                   "commandPlan" = COALESCE(EXCLUDED."commandPlan", "AutoRemediationSuggestion"."commandPlan"),
                   "mcpToolCallPlan" = COALESCE(EXCLUDED."mcpToolCallPlan", "AutoRemediationSuggestion"."mcpToolCallPlan"),
                   "approvedByUserId" = COALESCE(EXCLUDED."approvedByUserId", "AutoRemediationSuggestion"."approvedByUserId"),
                   "approvedAt" = COALESCE(EXCLUDED."approvedAt", "AutoRemediationSuggestion"."approvedAt"),
                   "dismissedByUserId" = COALESCE(EXCLUDED."dismissedByUserId", "AutoRemediationSuggestion"."dismissedByUserId"),
                   "dismissedAt" = COALESCE(EXCLUDED."dismissedAt", "AutoRemediationSuggestion"."dismissedAt"),
                   "savedAsRunbookId" = COALESCE(EXCLUDED."savedAsRunbookId", "AutoRemediationSuggestion"."savedAsRunbookId"),
                   "runbookExecutionId" = COALESCE(EXCLUDED."runbookExecutionId", "AutoRemediationSuggestion"."runbookExecutionId"),
                   "version" = "AutoRemediationSuggestion"."version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "AutoRemediationSuggestion"."deletedAt" IS NULL
               RETURNING {SUGGESTION_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(project_id)
            .bind(incident_id)
            .bind(alert_id)
            .bind(
                suggestion
                    .rule_name_snapshot
                    .as_deref()
                    .map(|s| truncate_chars(s, 100)),
            )
            .bind(runbook_id)
            .bind(
                suggestion
                    .runbook_name_snapshot
                    .as_deref()
                    .map(|s| truncate_chars(s, 100)),
            )
            .bind(truncate_chars(&suggestion.status, 100))
            .bind(truncate_chars(&suggestion.execution_mode, 100))
            .bind(truncate_chars(&suggestion.suggestion_type, 100))
            .bind(suggestion.rationale_markdown)
            .bind(ai_run_id)
            .bind(suggestion.command_plan)
            .bind(suggestion.mcp_tool_call_plan)
            .bind(approved_by)
            .bind(suggestion.approved_at)
            .bind(dismissed_by)
            .bind(suggestion.dismissed_at)
            .bind(saved_runbook_id)
            .bind(runbook_execution_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AutoRemediationSuggestion"))?;

        let Some(row) = row else {
            return Err(DbError::NotFound(format!(
                "AutoRemediationSuggestion '{id}' has been deleted."
            )));
        };
        map_suggestion_row(&row).map_err(failed("AutoRemediationSuggestion"))
    }

    pub(super) async fn pg_get_remediation_suggestion(
        &self,
        suggestion_id: &str,
    ) -> Result<Option<AutoRemediationSuggestionRecord>, DbError> {
        let Some(id) = parse_lookup_uuid(suggestion_id) else {
            return Ok(None);
        };
        let sql = format!(
            r#"SELECT {SUGGESTION_COLUMNS}
               FROM "AutoRemediationSuggestion"
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AutoRemediationSuggestion"))?;
        row.as_ref()
            .map(map_suggestion_row)
            .transpose()
            .map_err(failed("AutoRemediationSuggestion"))
    }

    pub(super) async fn pg_update_remediation_suggestion(
        &self,
        suggestion_id: &str,
        update: AutoRemediationSuggestionUpdate,
    ) -> Result<Option<AutoRemediationSuggestionRecord>, DbError> {
        let id = parse_uuid("suggestionId", suggestion_id)?;
        let approved_by =
            parse_opt_uuid("approvedByUserId", update.approved_by_user_id.as_deref())?;
        let dismissed_by =
            parse_opt_uuid("dismissedByUserId", update.dismissed_by_user_id.as_deref())?;
        let saved_runbook_id =
            parse_opt_uuid("savedAsRunbookId", update.saved_as_runbook_id.as_deref())?;
        let sql = format!(
            r#"UPDATE "AutoRemediationSuggestion"
               SET "status" = COALESCE($1, "status"),
                   "rationaleMarkdown" = COALESCE($2, "rationaleMarkdown"),
                   "commandPlan" = COALESCE($3, "commandPlan"),
                   "mcpToolCallPlan" = COALESCE($4, "mcpToolCallPlan"),
                   "approvedByUserId" = COALESCE($5, "approvedByUserId"),
                   "approvedAt" = COALESCE($6, "approvedAt"),
                   "dismissedByUserId" = COALESCE($7, "dismissedByUserId"),
                   "dismissedAt" = COALESCE($8, "dismissedAt"),
                   "savedAsRunbookId" = COALESCE($9, "savedAsRunbookId"),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $10
                 AND "deletedAt" IS NULL
               RETURNING {SUGGESTION_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(update.status.as_deref().map(|s| truncate_chars(s, 100)))
            .bind(update.rationale_markdown)
            .bind(update.command_plan)
            .bind(update.mcp_tool_call_plan)
            .bind(approved_by)
            .bind(update.approved_at)
            .bind(dismissed_by)
            .bind(update.dismissed_at)
            .bind(saved_runbook_id)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AutoRemediationSuggestion"))?;

        row.as_ref()
            .map(map_suggestion_row)
            .transpose()
            .map_err(failed("AutoRemediationSuggestion"))
    }

    pub(super) async fn pg_create_remediation_decision(
        &self,
        decision: AutoRemediationDecisionRecord,
    ) -> Result<AutoRemediationDecisionRecord, DbError> {
        let id = parse_uuid("decisionId", &decision.id)?;
        let project_id = parse_uuid("projectId", &decision.project_id)?;
        let incident_id = parse_opt_uuid("incidentId", decision.incident_id.as_deref())?;
        let alert_id = parse_opt_uuid("alertId", decision.alert_id.as_deref())?;
        let row = sqlx::query(
            r#"INSERT INTO "AutoRemediationDecision" (
                   "_id", "version", "projectId", "incidentId", "alertId", "stage", "entries",
                   "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'System')
               RETURNING "_id", "projectId", "incidentId", "alertId", "stage", "entries",
                         "createdAt", "updatedAt""#,
        )
        .bind(id)
        .bind(project_id)
        .bind(incident_id)
        .bind(alert_id)
        .bind(truncate_chars(&decision.stage, 100))
        .bind(decision.entries)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("AutoRemediationDecision"))?;

        map_decision_row(&row).map_err(failed("AutoRemediationDecision"))
    }

    pub(super) async fn pg_get_remediation_decision(
        &self,
        decision_id: &str,
    ) -> Result<Option<AutoRemediationDecisionRecord>, DbError> {
        let Some(id) = parse_lookup_uuid(decision_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "incidentId", "alertId", "stage", "entries",
                      "createdAt", "updatedAt"
               FROM "AutoRemediationDecision"
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AutoRemediationDecision"))?;
        row.as_ref()
            .map(map_decision_row)
            .transpose()
            .map_err(failed("AutoRemediationDecision"))
    }

    pub(super) async fn pg_find_latest_remediation_decision_for_subject(
        &self,
        subject_kind: &str,
        subject_id: &str,
    ) -> Result<Option<AutoRemediationDecisionRecord>, DbError> {
        let Some(subject_uuid) = parse_lookup_uuid(subject_id) else {
            return Ok(None);
        };
        let column = match subject_kind {
            "incident" => r#""incidentId""#,
            "alert" => r#""alertId""#,
            _ => return Ok(None),
        };
        let sql = format!(
            r#"SELECT "_id", "projectId", "incidentId", "alertId", "stage", "entries",
                      "createdAt", "updatedAt"
               FROM "AutoRemediationDecision"
               WHERE {column} = $1
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(subject_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AutoRemediationDecision"))?;
        row.as_ref()
            .map(map_decision_row)
            .transpose()
            .map_err(failed("AutoRemediationDecision"))
    }

    pub(super) async fn pg_update_remediation_decision(
        &self,
        decision_id: &str,
        stage: &str,
        entries: Option<Value>,
    ) -> Result<Option<AutoRemediationDecisionRecord>, DbError> {
        let id = parse_uuid("decisionId", decision_id)?;
        let row = sqlx::query(
            r#"UPDATE "AutoRemediationDecision"
               SET "stage" = $1,
                   "entries" = COALESCE($2, "entries"),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $3
                 AND "deletedAt" IS NULL
               RETURNING "_id", "projectId", "incidentId", "alertId", "stage", "entries",
                         "createdAt", "updatedAt""#,
        )
        .bind(truncate_chars(stage, 100))
        .bind(entries)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AutoRemediationDecision"))?;
        row.as_ref()
            .map(map_decision_row)
            .transpose()
            .map_err(failed("AutoRemediationDecision"))
    }

    pub(super) async fn pg_try_settle_remediation_decision(
        &self,
        decision_id: &str,
        project_id: &str,
        entries: Option<Value>,
    ) -> Result<bool, DbError> {
        let id = parse_uuid("decisionId", decision_id)?;
        let project_uuid = parse_uuid("projectId", project_id)?;
        let res = sqlx::query(
            r#"UPDATE "AutoRemediationDecision"
               SET "stage" = 'Evaluated',
                   "entries" = COALESCE($1, "entries"),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "projectId" = $3
                 AND "stage" = 'WaitingForInvestigation'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(entries)
        .bind(id)
        .bind(project_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("AutoRemediationDecision"))?;
        Ok(res.rows_affected() == 1)
    }

    pub(super) async fn pg_create_code_fix_task(
        &self,
        task: CodeFixTaskRecord,
    ) -> Result<CodeFixTaskRecord, DbError> {
        let id = parse_uuid("taskId", &task.id)?;
        let project_id = parse_uuid("projectId", &task.project_id)?;
        let source_uuid = match task.source_id.as_deref() {
            Some(s) if !s.trim().is_empty() => Some(parse_uuid("sourceId", s)?),
            _ => None,
        };
        let (exception_id, incident_id) = if task.task_type == "FixException" {
            (source_uuid, None)
        } else {
            (None, source_uuid)
        };
        let task_context = task.source_id.as_ref().map(|s| json!({ "sourceId": s }));
        let task_outcome = task
            .pull_request_url
            .as_ref()
            .map(|url| json!({ "pullRequestUrl": url }));

        let row = sqlx::query(
            r#"INSERT INTO "AIRun" (
                   "_id", "version", "projectId", "runType", "status",
                   "codeFixTaskType", "triggeredByTelemetryExceptionId",
                   "triggeredByIncidentId", "taskContext", "taskOutcome", "createdByActorType"
               )
               VALUES ($1, 1, $2, 'CodeFix', $3, $4, $5, $6, $7, $8, 'System')
               RETURNING "_id", "projectId", "codeFixTaskType", "status",
                         "triggeredByTelemetryExceptionId", "triggeredByIncidentId",
                         "taskContext", "taskOutcome""#,
        )
        .bind(id)
        .bind(project_id)
        .bind(truncate_chars(&task.status, 100))
        .bind(truncate_chars(&task.task_type, 100))
        .bind(exception_id)
        .bind(incident_id)
        .bind(task_context)
        .bind(task_outcome)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("AIRun"))?;

        code_fix_task_from_row(&row).map_err(failed("AIRun"))
    }

    pub(super) async fn pg_get_code_fix_task(
        &self,
        task_id: &str,
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        let Some(id) = parse_lookup_uuid(task_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "codeFixTaskType", "status",
                      "triggeredByTelemetryExceptionId", "triggeredByIncidentId",
                      "taskContext", "taskOutcome"
               FROM "AIRun"
               WHERE "_id" = $1
                 AND "runType" = 'CodeFix'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        row.as_ref()
            .map(code_fix_task_from_row)
            .transpose()
            .map_err(failed("AIRun"))
    }

    pub(super) async fn pg_find_code_fix_task_by_source_id(
        &self,
        source_id: &str,
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        let source_uuid = parse_lookup_uuid(source_id);
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "codeFixTaskType", "status",
                      "triggeredByTelemetryExceptionId", "triggeredByIncidentId",
                      "taskContext", "taskOutcome"
               FROM "AIRun"
               WHERE "runType" = 'CodeFix'
                 AND "deletedAt" IS NULL
                 AND (
                     ($1::uuid IS NOT NULL AND ("triggeredByTelemetryExceptionId" = $1 OR "triggeredByIncidentId" = $1))
                     OR "taskContext"->>'sourceId' = $2
                 )
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .bind(source_uuid)
        .bind(source_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        row.as_ref()
            .map(code_fix_task_from_row)
            .transpose()
            .map_err(failed("AIRun"))
    }

    pub(super) async fn pg_get_pending_code_fix_task(
        &self,
        project_id: Option<&str>,
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        let project_uuid = match project_id {
            Some(pid) => match parse_lookup_uuid(pid) {
                Some(u) => Some(u),
                None => return Ok(None),
            },
            None => None,
        };
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "codeFixTaskType", "status",
                      "triggeredByTelemetryExceptionId", "triggeredByIncidentId",
                      "taskContext", "taskOutcome"
               FROM "AIRun"
               WHERE "runType" = 'CodeFix'
                 AND "status" = 'Queued'
                 AND "deletedAt" IS NULL
                 AND ($1::uuid IS NULL OR "projectId" = $1)
               ORDER BY "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        row.as_ref()
            .map(code_fix_task_from_row)
            .transpose()
            .map_err(failed("AIRun"))
    }

    pub(super) async fn pg_count_claimable_code_fix_runs(
        &self,
        claimer: &CodeFixClaimer,
    ) -> Result<u64, DbError> {
        let Some(claim) = ClaimCondition::of(claimer) else {
            return Ok(0);
        };
        let sql = format!(
            r#"SELECT COUNT(*) FROM "AIRun" AS "run" {CLAIM_REPOSITORY_JOIN} WHERE {}"#,
            claim.condition
        );
        let row = claim
            .bind(sqlx::query(sqlx::AssertSqlSafe(sql.as_str())))
            .fetch_one(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
        let count: i64 = row.try_get(0).map_err(failed("AIRun"))?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    pub(super) async fn pg_repository_runner_decision(
        &self,
        repository_id: &str,
    ) -> Result<Option<RepositoryRunnerDecision>, DbError> {
        let Some(repository_id) = parse_lookup_uuid(repository_id) else {
            return Ok(None);
        };
        // Built from this file's constants and a placeholder; the values are bound.
        let sql = format!(
            r#"SELECT "repository"."runnerId",
                      "repository"."isGlobalRunnerPicked",
                      (SELECT "defaultRunner"."_id" FROM "Runner" AS "defaultRunner"
                       WHERE "defaultRunner"."projectId" = "repository"."projectId"
                         AND {}
                       ORDER BY "defaultRunner"."createdAt" ASC
                       LIMIT 1) AS "defaultRunnerId",
                      COALESCE("project"."useGlobalRunners", false) AS "useGlobalRunners"
               FROM "CodeRepository" AS "repository"
               LEFT JOIN "Project" AS "project"
                 ON "project"."_id" = "repository"."projectId" AND "project"."deletedAt" IS NULL
               WHERE "repository"."_id" = $1 AND "repository"."deletedAt" IS NULL"#,
            project_default_runner_is("$2")
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(repository_id)
            .bind(KUBERNETES_AGENT_RUNNER_NAME_PATTERN)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("CodeRepository"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let runner_id: Option<Uuid> = row.try_get("runnerId").map_err(failed("CodeRepository"))?;
        let is_global_runner_picked: Option<bool> = row
            .try_get("isGlobalRunnerPicked")
            .map_err(failed("CodeRepository"))?;
        let default_runner_id: Option<Uuid> = row
            .try_get("defaultRunnerId")
            .map_err(failed("CodeRepository"))?;
        let uses_global_runners: bool = row
            .try_get("useGlobalRunners")
            .map_err(failed("CodeRepository"))?;
        Ok(Some(RepositoryRunnerDecision::decide(
            runner_id.map(|id| id.to_string()),
            is_global_runner_picked,
            default_runner_id.map(|id| id.to_string()),
            uses_global_runners,
        )))
    }

    pub(super) async fn pg_claim_next_code_fix_run(
        &self,
        claimer: &CodeFixClaimer,
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        let Some(claim) = ClaimCondition::of(claimer) else {
            return Ok(None);
        };
        let worker = claimer.worker_id.as_deref().and_then(parse_lookup_uuid);
        // The oldest run the worker may take, locked so a worker asking at the same moment
        // passes over it: each run starts once.
        let worker_parameter = claim.parameters.len() + 1;
        let sql = format!(
            r#"WITH candidate AS (
                   SELECT "run"."_id"
                   FROM "AIRun" AS "run" {CLAIM_REPOSITORY_JOIN}
                   WHERE {}
                   ORDER BY "run"."createdAt" ASC
                   FOR UPDATE OF "run" SKIP LOCKED
                   LIMIT 1
               )
               UPDATE "AIRun" AS r
               SET "status" = 'Running',
                   "startedAt" = CURRENT_TIMESTAMP,
                   "lastHeartbeatAt" = CURRENT_TIMESTAMP,
                   "aiAgentId" = COALESCE(${}::uuid, r."aiAgentId"),
                   "attemptCount" = r."attemptCount" + 1,
                   "nextAttemptAt" = NULL,
                   "version" = r."version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               FROM candidate
               WHERE r."_id" = candidate."_id" AND r."status" = 'Queued'
               RETURNING r."_id", r."projectId", r."codeFixTaskType", r."status",
                         r."triggeredByTelemetryExceptionId", r."triggeredByIncidentId",
                         r."taskContext", r."taskOutcome""#,
            claim.condition, worker_parameter
        );
        let row = claim
            .bind(sqlx::query(sqlx::AssertSqlSafe(sql.as_str())))
            .bind(worker)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
        row.as_ref()
            .map(code_fix_task_from_row)
            .transpose()
            .map_err(failed("AIRun"))
    }

    pub(super) async fn pg_finish_code_fix_run(
        &self,
        run_id: &str,
        end: &CodeFixRunEnd,
    ) -> Result<bool, DbError> {
        let id = parse_uuid("taskId", run_id)?;
        let outcome = end.outcome.as_ref();
        let ended = sqlx::query(
            r#"UPDATE "AIRun"
               SET "status" = $2,
                   "completedAt" = CURRENT_TIMESTAMP,
                   "lastHeartbeatAt" = CURRENT_TIMESTAMP,
                   "errorMessage" = COALESCE($3, "errorMessage"),
                   "taskContext" = COALESCE($4::jsonb, "taskContext"),
                   "taskOutcome" = CASE
                       WHEN $5::jsonb IS NOT NULL THEN COALESCE("taskOutcome", '{}'::jsonb) || $5::jsonb
                       ELSE "taskOutcome"
                   END,
                   "codeChanges" = COALESCE($6::jsonb, "codeChanges"),
                   "needsUserInput" = COALESCE($7, "needsUserInput"),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $1
                 AND "runType" = 'CodeFix'
                 AND "status" = 'Running'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(ou_db_pg::StorableText::new(&end.status))
        .bind(
            end.error_message
                .as_deref()
                .map(|message| ou_db_pg::StorableText::new(truncate_chars(message, 500))),
        )
        .bind(end.task_context.as_ref().map(ou_db_pg::StorableJson::new))
        .bind(outcome.map(|read| ou_db_pg::StorableJson::new(&read.outcome)))
        .bind(
            outcome
                .and_then(|read| read.changes.as_ref())
                .map(ou_db_pg::StorableJson::new),
        )
        // Only a turn that finished can wait for an answer.
        .bind(outcome.map(|read| read.needs_input && end.status == "Completed"))
        .execute(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        Ok(ended.rows_affected() > 0)
    }

    pub(super) async fn pg_retry_code_fix_run(
        &self,
        run_id: &str,
        failure: &str,
    ) -> Result<Option<String>, DbError> {
        let id = parse_uuid("taskId", run_id)?;
        try_again_later(&self.pool, id, failure, Utc::now())
            .await
            .map_err(failed("AIRun"))
    }

    pub(super) async fn pg_touch_run_heartbeat(
        &self,
        run_id: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, DbError> {
        let id = parse_uuid("runId", run_id)?;
        let res = sqlx::query(
            r#"UPDATE "AIRun"
               SET "lastHeartbeatAt" = $1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "status" = 'Running'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(at)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        Ok(res.rows_affected() > 0)
    }

    pub(super) async fn pg_reserve_code_agent_tool_call(
        &self,
        run_id: &str,
        agent_id: Option<&str>,
        max_tool_calls: Option<u64>,
    ) -> Result<bool, DbError> {
        let run_uuid = parse_uuid("runId", run_id)?;
        let agent_uuid = match agent_id {
            Some(id) => match Uuid::parse_str(id.trim()) {
                Ok(uuid) => Some(uuid),
                Err(_) => return Ok(false),
            },
            None => None,
        };
        let max_calls = max_tool_calls.map(|max| i64::try_from(max).unwrap_or(i64::MAX));
        let res = sqlx::query(
            r#"UPDATE "AIRun"
               SET "toolCallCount" = COALESCE("toolCallCount", 0) + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $1
                 AND "runType" = 'CodeFix'
                 AND "status" = 'Running'
                 AND ($2::uuid IS NULL OR "aiAgentId" = $2)
                 AND ($3::bigint IS NULL OR COALESCE("toolCallCount", 0) < $3)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(run_uuid)
        .bind(agent_uuid)
        .bind(max_calls)
        .execute(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        Ok(res.rows_affected() > 0)
    }

    pub(super) async fn pg_link_run_to_repository(
        &self,
        run_id: &str,
        code_repository_id: &str,
    ) -> Result<bool, DbError> {
        let run_uuid = parse_uuid("runId", run_id)?;
        let repo_uuid = parse_uuid("codeRepositoryId", code_repository_id)?;
        let res = sqlx::query(
            r#"UPDATE "AIRun"
               SET "codeRepositoryId" = COALESCE("codeRepositoryId", $1),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(repo_uuid)
        .bind(run_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        Ok(res.rows_affected() > 0)
    }

    pub(super) async fn pg_get_telemetry_exception_details(
        &self,
        exception_id: &str,
    ) -> Result<Option<CodeFixExceptionDetails>, DbError> {
        let Some(id) = parse_lookup_uuid(exception_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT e."_id", e."projectId", e."message", e."stackTrace",
                      e."exceptionType", e."fingerprint", e."aiClassification",
                      e."primaryEntityId", e."firstSeenInRelease", e."lastSeenInRelease",
                      s."_id" AS "serviceId", s."name" AS "serviceName",
                      s."description" AS "serviceDescription",
                      s."serviceLanguage", s."repositoryUrl"
               FROM "TelemetryException" e
               LEFT JOIN "Service" s
                 ON s."_id" = e."primaryEntityId" AND s."deletedAt" IS NULL
               WHERE e."_id" = $1
                 AND e."deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("TelemetryException"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let exc_id: Uuid = row.try_get("_id").map_err(failed("TelemetryException"))?;
        let project_id: Uuid = row
            .try_get("projectId")
            .map_err(failed("TelemetryException"))?;
        Ok(Some(CodeFixExceptionDetails {
            id: exc_id.to_string(),
            project_id: project_id.to_string(),
            message: row
                .try_get::<Option<String>, _>("message")
                .map_err(failed("TelemetryException"))?
                .unwrap_or_default(),
            stack_trace: row
                .try_get::<Option<String>, _>("stackTrace")
                .map_err(failed("TelemetryException"))?
                .unwrap_or_default(),
            exception_type: row
                .try_get::<Option<String>, _>("exceptionType")
                .map_err(failed("TelemetryException"))?
                .unwrap_or_default(),
            fingerprint: row
                .try_get("fingerprint")
                .map_err(failed("TelemetryException"))?,
            ai_classification: row
                .try_get("aiClassification")
                .map_err(failed("TelemetryException"))?,
            service_id: opt_uuid_str(
                row.try_get("serviceId")
                    .map_err(failed("TelemetryException"))?,
            ),
            service_name: row
                .try_get("serviceName")
                .map_err(failed("TelemetryException"))?,
            service_description: row
                .try_get("serviceDescription")
                .map_err(failed("TelemetryException"))?,
            service_language: row
                .try_get("serviceLanguage")
                .map_err(failed("TelemetryException"))?,
            service_repository_url: row
                .try_get("repositoryUrl")
                .map_err(failed("TelemetryException"))?,
            primary_entity_id: opt_uuid_str(
                row.try_get("primaryEntityId")
                    .map_err(failed("TelemetryException"))?,
            ),
            first_seen_in_release: row
                .try_get("firstSeenInRelease")
                .map_err(failed("TelemetryException"))?,
            last_seen_in_release: row
                .try_get("lastSeenInRelease")
                .map_err(failed("TelemetryException"))?,
        }))
    }

    pub(super) async fn pg_list_project_code_repositories(
        &self,
        project_id: &str,
    ) -> Result<Vec<CodeFixRepositoryRecord>, DbError> {
        let Some(pid) = parse_lookup_uuid(project_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"SELECT r."_id", r."projectId", r."name", r."repositoryHostedAt",
                      r."organizationName", r."repositoryName", r."repositoryUrl",
                      r."mainBranchName", r."setupCommand", r."buildCommand",
                      r."testCommand", r."maxOpenFixPullRequests",
                      r."gitHubAppInstallationId", r."gitLabProjectId",
                      r."secretToken",
                      c."provider" AS "connProvider",
                      c."hostUrl" AS "connHostUrl",
                      c."credentials" AS "connCredentials"
               FROM "CodeRepository" r
               LEFT JOIN "CodeRepositoryConnection" c
                 ON c."_id" = r."codeRepositoryConnectionId" AND c."deletedAt" IS NULL
               WHERE r."projectId" = $1
                 AND r."deletedAt" IS NULL
               ORDER BY r."createdAt" ASC"#,
        )
        .bind(pid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed("CodeRepository"))?;
        rows.iter()
            .map(|row| self.map_code_repository_row(row))
            .collect()
    }

    pub(super) async fn pg_get_code_repository(
        &self,
        code_repository_id: &str,
    ) -> Result<Option<CodeFixRepositoryRecord>, DbError> {
        let Some(id) = parse_lookup_uuid(code_repository_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT r."_id", r."projectId", r."name", r."repositoryHostedAt",
                      r."organizationName", r."repositoryName", r."repositoryUrl",
                      r."mainBranchName", r."setupCommand", r."buildCommand",
                      r."testCommand", r."maxOpenFixPullRequests",
                      r."gitHubAppInstallationId", r."gitLabProjectId",
                      r."secretToken",
                      c."provider" AS "connProvider",
                      c."hostUrl" AS "connHostUrl",
                      c."credentials" AS "connCredentials"
               FROM "CodeRepository" r
               LEFT JOIN "CodeRepositoryConnection" c
                 ON c."_id" = r."codeRepositoryConnectionId" AND c."deletedAt" IS NULL
               WHERE r."_id" = $1
                 AND r."deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("CodeRepository"))?;
        row.as_ref()
            .map(|r| self.map_code_repository_row(r))
            .transpose()
    }

    pub(super) async fn pg_record_pull_request(
        &self,
        pr: PullRequestRecord,
    ) -> Result<PullRequestRecord, DbError> {
        let ids = PullRequestIds::of(&pr)?;
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(failed("AIAgentTaskPullRequest"))?;
        let saved = insert_pull_request_row(&mut tx, &pr, &ids).await?;
        note_pull_request_on_run(&mut tx, &saved, &ids).await?;
        tx.commit()
            .await
            .map_err(failed("AIAgentTaskPullRequest"))?;
        Ok(saved)
    }

    pub(super) async fn pg_record_opened_pull_request(
        &self,
        pr: PullRequestRecord,
    ) -> Result<(PullRequestRecord, bool), DbError> {
        let ids = PullRequestIds::of(&pr)?;
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(failed("AIAgentTaskPullRequest"))?;
        if let Some(run_id) = ids.ai_run_id {
            // One recording of a run's pull requests at a time (Node's run lock), so a pull
            // request asked for twice at once is recorded once.
            sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
                .bind(format!("ai-pr-record:{run_id}"))
                .execute(&mut *tx)
                .await
                .map_err(failed("AIAgentTaskPullRequest"))?;
            if let (Some(repository_id), Some(number)) =
                (ids.code_repository_id, pr.pull_request_number)
            {
                let sql = format!(
                    r#"SELECT {PR_COLUMNS}
                       FROM "AIAgentTaskPullRequest"
                       WHERE "aiRunId" = $1
                         AND "codeRepositoryId" = $2
                         AND "pullRequestNumber" = $3
                         AND "deletedAt" IS NULL
                       ORDER BY "createdAt" ASC
                       LIMIT 1"#
                );
                let recorded = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(run_id)
                    .bind(repository_id)
                    .bind(number)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(failed("AIAgentTaskPullRequest"))?;
                if let Some(row) = recorded {
                    let recorded = map_pr_row(&row).map_err(failed("AIAgentTaskPullRequest"))?;
                    tx.commit()
                        .await
                        .map_err(failed("AIAgentTaskPullRequest"))?;
                    return Ok((recorded, false));
                }
            }
        }
        let saved = insert_pull_request_row(&mut tx, &pr, &ids).await?;
        note_pull_request_on_run(&mut tx, &saved, &ids).await?;
        tx.commit()
            .await
            .map_err(failed("AIAgentTaskPullRequest"))?;
        Ok((saved, true))
    }

    pub(super) async fn pg_find_recorded_pull_request(
        &self,
        ai_run_id: &str,
        code_repository_id: &str,
        pull_request_number: Option<i32>,
    ) -> Result<Option<PullRequestRecord>, DbError> {
        let (Some(run_id), Some(repository_id)) = (
            parse_lookup_uuid(ai_run_id),
            parse_lookup_uuid(code_repository_id),
        ) else {
            return Ok(None);
        };
        let sql = format!(
            r#"SELECT {PR_COLUMNS}
               FROM "AIAgentTaskPullRequest"
               WHERE "aiRunId" = $1
                 AND "codeRepositoryId" = $2
                 AND ($3::integer IS NULL OR "pullRequestNumber" = $3)
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC
               LIMIT 1"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(run_id)
            .bind(repository_id)
            .bind(pull_request_number)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIAgentTaskPullRequest"))?;
        row.as_ref()
            .map(map_pr_row)
            .transpose()
            .map_err(failed("AIAgentTaskPullRequest"))
    }

    pub(super) async fn pg_project_github_installation_id(
        &self,
        project_id: &str,
    ) -> Result<Option<String>, DbError> {
        let Some(id) = parse_lookup_uuid(project_id) else {
            return Ok(None);
        };
        let installation: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "gitHubAppInstallationId"
               FROM "Project"
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("Project"))?;
        Ok(installation.flatten().filter(|id| !id.is_empty()))
    }

    pub(super) async fn pg_update_pull_request_state(
        &self,
        pull_request_record_id: &str,
        state: &str,
    ) -> Result<bool, DbError> {
        let id = parse_uuid("pullRequestRecordId", pull_request_record_id)?;
        let safe_state = truncate_chars(state, 100);
        let is_merged = safe_state.eq_ignore_ascii_case("merged");
        let res = sqlx::query(
            r#"UPDATE "AIAgentTaskPullRequest"
               SET "pullRequestState" = $1,
                   "mergedAt" = CASE WHEN $2 THEN COALESCE("mergedAt", CURRENT_TIMESTAMP) ELSE "mergedAt" END,
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $3
                 AND "deletedAt" IS NULL"#,
        )
        .bind(safe_state)
        .bind(is_merged)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(failed("AIAgentTaskPullRequest"))?;
        Ok(res.rows_affected() > 0)
    }

    pub(super) async fn pg_count_open_pull_requests_for_repo(
        &self,
        project_id: Option<&str>,
        repo_org: &str,
        repo_name: &str,
    ) -> Result<usize, DbError> {
        let project_uuid = match project_id {
            Some(pid) => match parse_lookup_uuid(pid) {
                Some(u) => Some(u),
                None => return Ok(0),
            },
            None => None,
        };
        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)
               FROM "AIAgentTaskPullRequest"
               WHERE "pullRequestState" = 'open'
                 AND "repoOrganizationName" = $1
                 AND "repoName" = $2
                 AND ($3::uuid IS NULL OR "projectId" = $3)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(repo_org)
        .bind(repo_name)
        .bind(project_uuid)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("AIAgentTaskPullRequest"))?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    pub(super) async fn pg_count_open_pull_requests_for_code_repository(
        &self,
        code_repository_id: &str,
    ) -> Result<usize, DbError> {
        let Some(repo_uuid) = parse_lookup_uuid(code_repository_id) else {
            return Ok(0);
        };
        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)
               FROM "AIAgentTaskPullRequest"
               WHERE "codeRepositoryId" = $1
                 AND "pullRequestState" = 'open'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(repo_uuid)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("AIAgentTaskPullRequest"))?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    pub(super) async fn pg_get_ai_agent(
        &self,
        ai_agent_id: &str,
    ) -> Result<Option<AiAgentRecord>, DbError> {
        let Ok(id) = Uuid::parse_str(ai_agent_id.trim()) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "isGlobalAIAgent", "key"
               FROM "AIAgent"
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIAgent"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let id: Uuid = row.try_get("_id").map_err(failed("AIAgent"))?;
        let project_id: Option<Uuid> = row.try_get("projectId").map_err(failed("AIAgent"))?;
        let is_global_ai_agent: bool = row.try_get("isGlobalAIAgent").map_err(failed("AIAgent"))?;
        let key: String = row.try_get("key").map_err(failed("AIAgent"))?;
        Ok(Some(AiAgentRecord {
            id: id.to_string(),
            project_id: project_id.map(|u| u.to_string()),
            is_global_ai_agent,
            source: CodeFixAgentSource::AIAgent,
            key: self.decrypt_if_encrypted(key),
        }))
    }

    pub(super) async fn pg_get_runner_for_code_fix(
        &self,
        runner_id: &str,
    ) -> Result<Option<AiAgentRecord>, DbError> {
        let Ok(id) = Uuid::parse_str(runner_id.trim()) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT r."_id", r."projectId", r."isGlobalRunner",
                      r."canRunCodeFixes", r."name", r."hostInfo", r."key"
               FROM "Runner" r
               WHERE r."_id" = $1
                 AND r."deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("Runner"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let name: String = row.try_get("name").map_err(failed("Runner"))?;
        let host_info: Option<Value> = row.try_get("hostInfo").map_err(failed("Runner"))?;
        if is_kubernetes_agent_runner_row(Some(&name), host_info.as_ref()) {
            return Ok(None);
        }
        let project_id: Option<Uuid> = row.try_get("projectId").map_err(failed("Runner"))?;
        let is_global_runner: bool = row.try_get("isGlobalRunner").map_err(failed("Runner"))?;
        let key: String = row.try_get("key").map_err(failed("Runner"))?;

        if is_global_runner && project_id.is_none() {
            // The switch a master admin has for a global Runner: a project's Runner has none.
            // What the Runner said of itself (`takesCodeFixes`) is not asked: one that takes no
            // code fixes asks for none.
            let can_run: bool = row.try_get("canRunCodeFixes").map_err(failed("Runner"))?;
            if !can_run {
                return Ok(None);
            }
            return Ok(Some(AiAgentRecord {
                id: id.to_string(),
                project_id: None,
                is_global_ai_agent: true,
                source: CodeFixAgentSource::Runner,
                key: self.decrypt_if_encrypted(key),
            }));
        }

        let Some(pid) = project_id else {
            return Ok(None);
        };

        if !does_runner_work_in_a_repository(&self.pool, pid, id)
            .await
            .map_err(failed("CodeRepository"))?
        {
            return Ok(None);
        }

        Ok(Some(AiAgentRecord {
            id: id.to_string(),
            project_id: Some(pid.to_string()),
            is_global_ai_agent: false,
            source: CodeFixAgentSource::Runner,
            key: self.decrypt_if_encrypted(key),
        }))
    }

    pub(super) async fn pg_heartbeat_ai_agent(
        &self,
        ai_agent_id: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, DbError> {
        let id = parse_uuid("aiAgentId", ai_agent_id)?;
        // `lastAlive` alone, as Node's `AIAgentService.updateLastAlive` wrote it: whether the
        // agent is connected is `AIAgent:UpdateConnectionStatus`'s to write, which tells its
        // owners when it changes.
        let res = sqlx::query(
            r#"UPDATE "AIAgent"
               SET "lastAlive" = $1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(at)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(failed("AIAgent"))?;
        Ok(res.rows_affected() > 0)
    }

    pub(super) async fn pg_active_code_fix_run_of_agent(
        &self,
        agent_id: &str,
        project_id: &str,
        (exception_id, code_repository_id): (Option<&str>, Option<&str>),
    ) -> Result<Option<String>, DbError> {
        let (Some(agent_uuid), Some(project_uuid)) =
            (parse_lookup_uuid(agent_id), parse_lookup_uuid(project_id))
        else {
            return Ok(None);
        };
        let exception_uuid = exception_id.and_then(parse_lookup_uuid);
        let repository_uuid = code_repository_id.and_then(parse_lookup_uuid);
        // No run is about something that has no ID.
        if exception_uuid.is_some() != exception_id.is_some()
            || repository_uuid.is_some() != code_repository_id.is_some()
        {
            return Ok(None);
        }
        let held: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id"
               FROM "AIRun"
               WHERE "projectId" = $1
                 AND "runType" = 'CodeFix'
                 AND "status" IN ('Running', 'InProgress')
                 AND "aiAgentId" = $2
                 AND ($3::uuid IS NULL OR "triggeredByTelemetryExceptionId" = $3)
                 AND ($4::uuid IS NULL OR "codeRepositoryId" IS NULL OR "codeRepositoryId" = $4)
                 AND "deletedAt" IS NULL
               ORDER BY "codeRepositoryId" IS NULL, "startedAt" DESC NULLS LAST
               LIMIT 1"#,
        )
        .bind(project_uuid)
        .bind(agent_uuid)
        .bind(exception_uuid)
        .bind(repository_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        Ok(held.map(|id| id.to_string()))
    }

    /// `markedOfflineAt` stays: only the job `Runner:UpdateLiveStatus` writes it.
    pub(super) async fn pg_heartbeat_runner(
        &self,
        runner_id: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, DbError> {
        let id = parse_uuid("runnerId", runner_id)?;
        let res = sqlx::query(
            r#"UPDATE "Runner"
               SET "lastAlive" = $1,
                   "connectionStatus" = 'connected',
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(at)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(failed("Runner"))?;
        Ok(res.rows_affected() > 0)
    }
}

#[cfg(test)]
#[path = "remediation_and_code_fix_tests.rs"]
mod coverage_tests;
