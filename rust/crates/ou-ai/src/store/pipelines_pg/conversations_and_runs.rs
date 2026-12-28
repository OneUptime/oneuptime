//! Conversation, run, approval, and investigation queries for [`PgAiPipelinesStore`].

use super::*;

use chrono::Utc;
use ou_db_pg::DbError;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::pipelines::InvestigationRecord;
use crate::store::pipelines::apply_tool_action_decision;
use crate::store::pipelines::{
    truncate_chars, AiPipelineStore, AiRunEventRecord, AiRunRecord, AiRunUpdate,
    AppendRunEventInput, ApprovalDecisionInput, ApprovalDecisionRecord, BeginInvestigationInput,
    CompleteInvestigationInput, ConversationMessageRecord, ConversationRecord,
    CreateConversationMessageInput, UpsertConversationInput,
};

impl PgAiPipelinesStore {
    pub(super) async fn pg_upsert_conversation(
        &self,
        input: UpsertConversationInput,
    ) -> Result<ConversationRecord, DbError> {
        let conv_id = parse_uuid("conversationId", &input.conversation_id)?;
        let project_id = parse_uuid("projectId", &input.project_id)?;
        let created_by_user_id =
            parse_opt_uuid("createdByUserId", input.created_by_user_id.as_deref())?;
        let llm_provider_id = parse_opt_uuid("llmProviderId", input.llm_provider_id.as_deref())?;
        let incident_id = parse_opt_uuid("incidentId", input.incident_id.as_deref())?;
        let alert_id = parse_opt_uuid("alertId", input.alert_id.as_deref())?;
        let title = input.title.as_deref().map(|t| truncate_chars(t, 100));
        let permission_mode = input
            .permission_mode
            .as_deref()
            .map(|p| truncate_chars(p, 100));
        let last_message_at = input.last_message_at.unwrap_or_else(Utc::now);

        let row = sqlx::query(
            r#"INSERT INTO "AIConversation" (
                   "_id", "version", "projectId", "title", "lastMessageAt",
                   "createdByUserId", "llmProviderId", "permissionMode",
                   "pageContext", "incidentId", "alertId"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
               ON CONFLICT ("_id") DO UPDATE SET
                   "title" = COALESCE("AIConversation"."title", EXCLUDED."title"),
                   "lastMessageAt" = COALESCE(EXCLUDED."lastMessageAt", CURRENT_TIMESTAMP),
                   "llmProviderId" = COALESCE(EXCLUDED."llmProviderId", "AIConversation"."llmProviderId"),
                   "permissionMode" = COALESCE(EXCLUDED."permissionMode", "AIConversation"."permissionMode"),
                   "pageContext" = COALESCE(EXCLUDED."pageContext", "AIConversation"."pageContext"),
                   "version" = "AIConversation"."version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "AIConversation"."deletedAt" IS NULL
               RETURNING "_id", "projectId", "title", "lastMessageAt", "createdByUserId",
                         "llmProviderId", "permissionMode", "pageContext", "incidentId",
                         "alertId", "createdAt", "updatedAt""#,
        )
        .bind(conv_id)
        .bind(project_id)
        .bind(title)
        .bind(last_message_at)
        .bind(created_by_user_id)
        .bind(llm_provider_id)
        .bind(permission_mode)
        .bind(input.page_context)
        .bind(incident_id)
        .bind(alert_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIConversation"))?;

        let Some(row) = row else {
            return Err(DbError::NotFound(format!(
                "Conversation '{conv_id}' has been deleted."
            )));
        };
        Ok(ConversationRecord {
            conversation_id: row
                .try_get::<Uuid, _>("_id")
                .map_err(failed("AIConversation"))?
                .to_string(),
            project_id: row
                .try_get::<Uuid, _>("projectId")
                .map_err(failed("AIConversation"))?
                .to_string(),
            title: row.try_get("title").map_err(failed("AIConversation"))?,
            last_message_at: row
                .try_get("lastMessageAt")
                .map_err(failed("AIConversation"))?,
            created_by_user_id: opt_uuid_str(
                row.try_get("createdByUserId")
                    .map_err(failed("AIConversation"))?,
            ),
            llm_provider_id: opt_uuid_str(
                row.try_get("llmProviderId")
                    .map_err(failed("AIConversation"))?,
            ),
            permission_mode: row
                .try_get("permissionMode")
                .map_err(failed("AIConversation"))?,
            page_context: row
                .try_get("pageContext")
                .map_err(failed("AIConversation"))?,
            incident_id: opt_uuid_str(
                row.try_get("incidentId")
                    .map_err(failed("AIConversation"))?,
            ),
            alert_id: opt_uuid_str(row.try_get("alertId").map_err(failed("AIConversation"))?),
            last_run_id: None,
            last_answer: None,
            messages: Vec::new(),
            created_at: row.try_get("createdAt").map_err(failed("AIConversation"))?,
            updated_at: row.try_get("updatedAt").map_err(failed("AIConversation"))?,
        })
    }

    pub(super) async fn pg_create_conversation_message(
        &self,
        input: CreateConversationMessageInput,
    ) -> Result<ConversationMessageRecord, DbError> {
        let id = parse_or_new_uuid("messageId", input.id.as_deref())?;
        let project_id = parse_uuid("projectId", &input.project_id)?;
        let conversation_id = parse_uuid("conversationId", &input.conversation_id)?;
        let user_id = parse_opt_uuid("userId", input.user_id.as_deref())?;
        let ai_run_id = parse_opt_uuid("aiRunId", input.ai_run_id.as_deref())?;
        let role = truncate_chars(&input.role, 100);
        let status = if input.status.is_empty() {
            "Completed".to_string()
        } else {
            truncate_chars(&input.status, 100)
        };
        let error_message = input
            .error_message
            .as_deref()
            .map(|e| truncate_chars(e, 500));
        let user_feedback = input
            .user_feedback
            .as_deref()
            .map(|f| truncate_chars(f, 100));

        let row = sqlx::query(
            r#"INSERT INTO "AIConversationMessage" (
                   "_id", "version", "projectId", "conversationId", "userId",
                   "role", "contentInMarkdown", "status", "aiRunId",
                   "citations", "errorMessage", "widgets", "toolActions", "userFeedback",
                   "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, 'System')
               RETURNING "_id", "projectId", "conversationId", "userId", "role",
                         "contentInMarkdown", "status", "aiRunId", "citations",
                         "errorMessage", "widgets", "toolActions", "userFeedback", "createdAt""#,
        )
        .bind(id)
        .bind(project_id)
        .bind(conversation_id)
        .bind(user_id)
        .bind(role)
        .bind(input.content_in_markdown)
        .bind(status)
        .bind(ai_run_id)
        .bind(input.citations)
        .bind(error_message)
        .bind(input.widgets)
        .bind(input.tool_actions)
        .bind(user_feedback)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("AIConversationMessage"))?;

        sqlx::query(
            r#"UPDATE "AIConversation"
               SET "lastMessageAt" = CURRENT_TIMESTAMP,
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(conversation_id)
        .execute(&self.pool)
        .await
        .map_err(failed("AIConversation"))?;

        map_message_row(&row).map_err(failed("AIConversationMessage"))
    }

    pub(super) async fn pg_get_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<Option<ConversationRecord>, DbError> {
        let Some(conv_uuid) = parse_lookup_uuid(conversation_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "title", "lastMessageAt", "createdByUserId",
                      "llmProviderId", "permissionMode", "pageContext", "incidentId",
                      "alertId", "createdAt", "updatedAt"
               FROM "AIConversation"
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(conv_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIConversation"))?;

        let Some(row) = row else {
            return Ok(None);
        };
        let msg_rows = sqlx::query(
            r#"SELECT "_id", "projectId", "conversationId", "userId", "role",
                      "contentInMarkdown", "status", "aiRunId", "citations",
                      "errorMessage", "widgets", "toolActions", "userFeedback", "createdAt"
               FROM "AIConversationMessage"
               WHERE "conversationId" = $1
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(conv_uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed("AIConversationMessage"))?;

        let mut messages = Vec::with_capacity(msg_rows.len());
        for mrow in &msg_rows {
            messages.push(map_message_row(mrow).map_err(failed("AIConversationMessage"))?);
        }

        let mut last_run_id = messages.iter().rev().find_map(|m| m.ai_run_id.clone());
        if last_run_id.is_none() {
            last_run_id = sqlx::query_scalar::<_, Uuid>(
                r#"SELECT "_id"
                   FROM "AIRun"
                   WHERE "conversationId" = $1
                     AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC
                   LIMIT 1"#,
            )
            .bind(conv_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIRun"))?
            .map(|u| u.to_string());
        }
        let last_answer = messages
            .iter()
            .rev()
            .find(|m| m.role.eq_ignore_ascii_case("assistant") && m.content_in_markdown.is_some())
            .and_then(|m| m.content_in_markdown.clone());

        Ok(Some(ConversationRecord {
            conversation_id: row
                .try_get::<Uuid, _>("_id")
                .map_err(failed("AIConversation"))?
                .to_string(),
            project_id: row
                .try_get::<Uuid, _>("projectId")
                .map_err(failed("AIConversation"))?
                .to_string(),
            title: row.try_get("title").map_err(failed("AIConversation"))?,
            last_message_at: row
                .try_get("lastMessageAt")
                .map_err(failed("AIConversation"))?,
            created_by_user_id: opt_uuid_str(
                row.try_get("createdByUserId")
                    .map_err(failed("AIConversation"))?,
            ),
            llm_provider_id: opt_uuid_str(
                row.try_get("llmProviderId")
                    .map_err(failed("AIConversation"))?,
            ),
            permission_mode: row
                .try_get("permissionMode")
                .map_err(failed("AIConversation"))?,
            page_context: row
                .try_get("pageContext")
                .map_err(failed("AIConversation"))?,
            incident_id: opt_uuid_str(
                row.try_get("incidentId")
                    .map_err(failed("AIConversation"))?,
            ),
            alert_id: opt_uuid_str(row.try_get("alertId").map_err(failed("AIConversation"))?),
            last_run_id,
            last_answer,
            messages,
            created_at: row.try_get("createdAt").map_err(failed("AIConversation"))?,
            updated_at: row.try_get("updatedAt").map_err(failed("AIConversation"))?,
        }))
    }

    pub(super) async fn pg_get_conversation_message(
        &self,
        message_id: &str,
    ) -> Result<Option<ConversationMessageRecord>, DbError> {
        let Some(msg_uuid) = parse_lookup_uuid(message_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "conversationId", "userId", "role",
                      "contentInMarkdown", "status", "aiRunId", "citations",
                      "errorMessage", "widgets", "toolActions", "userFeedback", "createdAt"
               FROM "AIConversationMessage"
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(msg_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIConversationMessage"))?;
        row.as_ref()
            .map(map_message_row)
            .transpose()
            .map_err(failed("AIConversationMessage"))
    }

    pub(super) async fn pg_rename_conversation(
        &self,
        conversation_id: &str,
        title: &str,
    ) -> Result<bool, DbError> {
        let conv_uuid = parse_uuid("conversationId", conversation_id)?;
        let safe_title = truncate_chars(title, 100);
        let res = sqlx::query(
            r#"UPDATE "AIConversation"
               SET "title" = $1,
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(safe_title)
        .bind(conv_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("AIConversation"))?;
        Ok(res.rows_affected() > 0)
    }

    pub(super) async fn pg_record_message_feedback(
        &self,
        message_id: &str,
        feedback: &str,
    ) -> Result<bool, DbError> {
        let msg_uuid = parse_uuid("messageId", message_id)?;
        let safe_feedback = truncate_chars(feedback, 100);
        let res = sqlx::query(
            r#"UPDATE "AIConversationMessage"
               SET "userFeedback" = $1,
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(safe_feedback)
        .bind(msg_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("AIConversationMessage"))?;
        Ok(res.rows_affected() > 0)
    }

    pub(super) async fn pg_create_run(&self, run: AiRunRecord) -> Result<AiRunRecord, DbError> {
        let id = parse_uuid("runId", &run.id)?;
        let project_id = parse_uuid("projectId", &run.project_id)?;
        let user_id = parse_opt_uuid("userId", run.user_id.as_deref())?;
        let conversation_id = parse_opt_uuid("conversationId", run.conversation_id.as_deref())?;
        let incident_id = parse_opt_uuid(
            "triggeredByIncidentId",
            run.triggered_by_incident_id.as_deref(),
        )?;
        let alert_id = parse_opt_uuid("triggeredByAlertId", run.triggered_by_alert_id.as_deref())?;
        let exception_id = parse_opt_uuid(
            "triggeredByTelemetryExceptionId",
            run.triggered_by_telemetry_exception_id.as_deref(),
        )?;
        let insight_id = parse_opt_uuid(
            "triggeredByAiInsightId",
            run.triggered_by_ai_insight_id.as_deref(),
        )?;
        let suggestion_id = parse_opt_uuid(
            "triggeredByAutoRemediationSuggestionId",
            run.triggered_by_auto_remediation_suggestion_id.as_deref(),
        )?;
        let security_case_id = parse_opt_uuid(
            "triggeredBySecurityCaseId",
            run.triggered_by_security_case_id.as_deref(),
        )?;
        let ai_agent_id = parse_opt_uuid("aiAgentId", run.ai_agent_id.as_deref())?;
        let verdict_user_id = parse_opt_uuid(
            "humanVerdictByUserId",
            run.human_verdict_by_user_id.as_deref(),
        )?;
        let code_repo_id = parse_opt_uuid("codeRepositoryId", run.code_repository_id.as_deref())?;
        let llm_provider_id = parse_opt_uuid("llmProviderId", run.llm_provider_id.as_deref())?;

        let sql = format!(
            r#"INSERT INTO "AIRun" (
                   "_id", "version", "projectId", "runType", "status", "userId", "conversationId",
                   "startedAt", "completedAt", "lastHeartbeatAt", "llmCallCount", "toolCallCount",
                   "totalTokens", "totalCostInUSDCents", "errorMessage", "pausedState",
                   "triggeredByIncidentId", "triggeredByAlertId", "triggeredByTelemetryExceptionId",
                   "triggeredByAiInsightId", "triggeredByAutoRemediationSuggestionId",
                   "triggeredBySecurityCaseId", "aiAgentId", "codeFixTaskType", "taskContext",
                   "humanVerdict", "humanVerdictAt", "humanVerdictByUserId", "autoGrade",
                   "autoGradeAt", "analysisTldr", "codeRepositoryId", "title", "needsUserInput",
                   "taskOutcome", "attemptCount", "llmProviderId", "modelName", "llmProviderType",
                   "createdByActorType"
               )
               VALUES (
                   $1, 1, $2, $3, $4, $5, $6,
                   $7, $8, $9, $10, $11,
                   $12, $13, $14, $15,
                   $16, $17, $18,
                   $19, $20,
                   $21, $22, $23, $24,
                   $25, $26, $27, $28,
                   $29, $30, $31, $32, $33,
                   $34, $35, $36, $37, $38, 'System'
               )
               RETURNING {AIRUN_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(project_id)
            .bind(truncate_chars(&run.run_type, 100))
            .bind(truncate_chars(&run.status, 100))
            .bind(user_id)
            .bind(conversation_id)
            .bind(run.started_at)
            .bind(run.completed_at)
            .bind(run.last_heartbeat_at)
            .bind(run.llm_call_count)
            .bind(run.tool_call_count)
            .bind(run.total_tokens)
            .bind(run.total_cost_in_usd_cents)
            .bind(run.error_message.as_deref().map(|e| truncate_chars(e, 500)))
            .bind(run.paused_state)
            .bind(incident_id)
            .bind(alert_id)
            .bind(exception_id)
            .bind(insight_id)
            .bind(suggestion_id)
            .bind(security_case_id)
            .bind(ai_agent_id)
            .bind(
                run.code_fix_task_type
                    .as_deref()
                    .map(|t| truncate_chars(t, 100)),
            )
            .bind(run.task_context)
            .bind(run.human_verdict.as_deref().map(|v| truncate_chars(v, 100)))
            .bind(run.human_verdict_at)
            .bind(verdict_user_id)
            .bind(run.auto_grade.as_deref().map(|g| truncate_chars(g, 100)))
            .bind(run.auto_grade_at)
            .bind(run.analysis_tldr.as_deref().map(|t| truncate_chars(t, 500)))
            .bind(code_repo_id)
            .bind(run.title.as_deref().map(|t| truncate_chars(t, 500)))
            .bind(run.needs_user_input)
            .bind(run.task_outcome)
            .bind(run.attempt_count)
            .bind(llm_provider_id)
            .bind(run.model_name.as_deref().map(|m| truncate_chars(m, 100)))
            .bind(
                run.llm_provider_type
                    .as_deref()
                    .map(|t| truncate_chars(t, 100)),
            )
            .fetch_one(&self.pool)
            .await
            .map_err(failed("AIRun"))?;

        map_run_row(&row).map_err(failed("AIRun"))
    }

    pub(super) async fn pg_get_run(&self, run_id: &str) -> Result<Option<AiRunRecord>, DbError> {
        let Some(run_uuid) = parse_lookup_uuid(run_id) else {
            return Ok(None);
        };
        let sql = format!(
            r#"SELECT {AIRUN_COLUMNS} FROM "AIRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(run_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
        row.as_ref()
            .map(map_run_row)
            .transpose()
            .map_err(failed("AIRun"))
    }

    pub(super) async fn pg_update_run(
        &self,
        run_id: &str,
        update: AiRunUpdate,
    ) -> Result<Option<AiRunRecord>, DbError> {
        let run_uuid = parse_uuid("runId", run_id)?;
        let ai_agent_id = parse_opt_uuid("aiAgentId", update.ai_agent_id.as_deref())?;
        let sql = format!(
            r#"UPDATE "AIRun"
               SET "status" = COALESCE($1, "status"),
                   "startedAt" = COALESCE($2, "startedAt"),
                   "completedAt" = COALESCE($3, "completedAt"),
                   "lastHeartbeatAt" = COALESCE($4, "lastHeartbeatAt"),
                   "llmCallCount" = COALESCE($5, "llmCallCount"),
                   "toolCallCount" = COALESCE($6, "toolCallCount"),
                   "totalTokens" = COALESCE($7, "totalTokens"),
                   "totalCostInUSDCents" = COALESCE($8, "totalCostInUSDCents"),
                   "errorMessage" = COALESCE($9, "errorMessage"),
                   "pausedState" = COALESCE($10, "pausedState"),
                   "analysisTldr" = COALESCE($11, "analysisTldr"),
                   "taskOutcome" = COALESCE($12, "taskOutcome"),
                   "autoGrade" = COALESCE($13, "autoGrade"),
                   "autoGradeAt" = COALESCE($14, "autoGradeAt"),
                   "needsUserInput" = COALESCE($15, "needsUserInput"),
                   "aiAgentId" = COALESCE($16, "aiAgentId"),
                   "attemptCount" = COALESCE($17, "attemptCount"),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $18
                 AND "deletedAt" IS NULL
               RETURNING {AIRUN_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(update.status.as_deref().map(|s| truncate_chars(s, 100)))
            .bind(update.started_at)
            .bind(update.completed_at)
            .bind(update.last_heartbeat_at)
            .bind(update.llm_call_count)
            .bind(update.tool_call_count)
            .bind(update.total_tokens)
            .bind(update.total_cost_in_usd_cents)
            .bind(
                update
                    .error_message
                    .as_deref()
                    .map(|e| truncate_chars(e, 500)),
            )
            .bind(update.paused_state)
            .bind(
                update
                    .analysis_tldr
                    .as_deref()
                    .map(|t| truncate_chars(t, 500)),
            )
            .bind(update.task_outcome)
            .bind(update.auto_grade.as_deref().map(|g| truncate_chars(g, 100)))
            .bind(update.auto_grade_at)
            .bind(update.needs_user_input)
            .bind(ai_agent_id)
            .bind(update.attempt_count)
            .bind(run_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIRun"))?;

        row.as_ref()
            .map(map_run_row)
            .transpose()
            .map_err(failed("AIRun"))
    }

    pub(super) async fn pg_cancel_run(&self, run_id: &str) -> Result<bool, DbError> {
        let run_uuid = parse_uuid("runId", run_id)?;
        let res = sqlx::query(
            r#"UPDATE "AIRun"
               SET "status" = 'Cancelled',
                   "completedAt" = COALESCE("completedAt", CURRENT_TIMESTAMP),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(run_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("AIRun"))?;

        sqlx::query(
            r#"UPDATE "AIConversationMessage"
               SET "status" = 'Cancelled',
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "aiRunId" = $1
                 AND "status" IN ('Pending', 'InProgress', 'WaitingForApproval')
                 AND "deletedAt" IS NULL"#,
        )
        .bind(run_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("AIConversationMessage"))?;

        Ok(res.rows_affected() > 0)
    }

    pub(super) async fn pg_is_run_cancelled(&self, run_id: &str) -> Result<bool, DbError> {
        let Some(run_uuid) = parse_lookup_uuid(run_id) else {
            return Ok(false);
        };
        let status: Option<String> = sqlx::query_scalar(
            r#"SELECT "status" FROM "AIRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(run_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        Ok(status.as_deref() == Some("Cancelled"))
    }

    pub(super) async fn pg_append_run_event(
        &self,
        event: AppendRunEventInput,
    ) -> Result<AiRunEventRecord, DbError> {
        let id = match event.id.as_deref() {
            Some(raw) if !raw.trim().is_empty() => parse_uuid("eventId", raw)?,
            _ => Uuid::now_v7(),
        };
        let project_id = parse_uuid("projectId", &event.project_id)?;
        let ai_run_id = parse_uuid("aiRunId", &event.ai_run_id)?;
        let user_id = parse_opt_uuid("userId", event.user_id.as_deref())?;
        let row = sqlx::query(
            r#"INSERT INTO "AIRunEvent" (
                   "_id", "version", "projectId", "aiRunId", "userId",
                   "sequence", "eventType", "toolName", "toolArguments",
                   "resultSummary", "citationId", "contentPayload", "createdByActorType"
               )
               VALUES (
                   $1, 1, $2, $3, $4,
                   COALESCE(
                       $5,
                       (SELECT COALESCE(MAX("sequence") + 1, 0)
                        FROM "AIRunEvent"
                        WHERE "aiRunId" = $3 AND "deletedAt" IS NULL)
                   ),
                   $6, $7, $8, $9, $10, $11, 'System'
               )
               RETURNING "_id", "projectId", "aiRunId", "userId", "sequence", "eventType",
                         "toolName", "toolArguments", "resultSummary", "citationId",
                         "contentPayload", "createdAt""#,
        )
        .bind(id)
        .bind(project_id)
        .bind(ai_run_id)
        .bind(user_id)
        .bind(event.sequence)
        .bind(ou_db_pg::StorableText::new(truncate_chars(
            &event.event_type,
            100,
        )))
        .bind(
            event
                .tool_name
                .as_deref()
                .map(|t| ou_db_pg::StorableText::new(truncate_chars(t, 100))),
        )
        .bind(event.tool_arguments.map(ou_db_pg::StorableJson::from_owned))
        .bind(event.result_summary.map(ou_db_pg::StorableJson::from_owned))
        .bind(
            event
                .citation_id
                .as_deref()
                .map(|c| ou_db_pg::StorableText::new(truncate_chars(c, 100))),
        )
        .bind(
            event
                .content_payload
                .map(ou_db_pg::StorableJson::from_owned),
        )
        .fetch_one(&self.pool)
        .await
        .map_err(failed("AIRunEvent"))?;
        // The run's open pages read the new step now, not on their next look.
        if let Some(live) = &self.live {
            live.announce(project_id, ai_run_id).await;
        }

        map_run_event_row(&row).map_err(failed("AIRunEvent"))
    }

    pub(super) async fn pg_list_run_events(
        &self,
        run_id: &str,
    ) -> Result<Vec<AiRunEventRecord>, DbError> {
        let Some(run_uuid) = parse_lookup_uuid(run_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "aiRunId", "userId", "sequence", "eventType",
                      "toolName", "toolArguments", "resultSummary", "citationId",
                      "contentPayload", "createdAt"
               FROM "AIRunEvent"
               WHERE "aiRunId" = $1
                 AND "deletedAt" IS NULL
               ORDER BY "sequence" ASC, "createdAt" ASC"#,
        )
        .bind(run_uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed("AIRunEvent"))?;

        let mut events = Vec::with_capacity(rows.len());
        for row in &rows {
            events.push(map_run_event_row(row).map_err(failed("AIRunEvent"))?);
        }
        Ok(events)
    }

    pub(super) async fn pg_record_approval_decision(
        &self,
        input: ApprovalDecisionInput,
    ) -> Result<ApprovalDecisionRecord, DbError> {
        if !matches!(input.decision.as_str(), "approve" | "reject") {
            return Err(DbError::BadData(
                "decision must be 'approve' or 'reject'".to_string(),
            ));
        }
        let event_type = if input.decision == "approve" {
            "ActionExecuted"
        } else {
            "ActionDenied"
        };
        let tool_status = if input.decision == "approve" {
            "approved"
        } else {
            "denied"
        };

        let scoped_project_id = parse_opt_uuid("projectId", input.project_id.as_deref())?;
        let mut resolved_project_id = scoped_project_id;
        let mut resolved_run_id = parse_opt_uuid("aiRunId", input.ai_run_id.as_deref())?;
        let requested_msg_id = parse_opt_uuid("messageId", input.message_id.as_deref())?;
        let user_id = parse_opt_uuid("userId", input.user_id.as_deref())?;

        // Verify explicit aiRunId ownership against scoped projectId if supplied.
        let mut explicit_run_project_id: Option<Uuid> = None;
        if let Some(rid) = resolved_run_id {
            explicit_run_project_id = sqlx::query_scalar::<_, Uuid>(
                r#"SELECT "projectId" FROM "AIRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(rid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
            if let (Some(pid), Some(rproj)) = (scoped_project_id, explicit_run_project_id) {
                if pid != rproj {
                    return Err(DbError::Forbidden(
                        "You are not authorized to access this project's data.".to_string(),
                    ));
                }
            }
            if resolved_project_id.is_none() {
                resolved_project_id = explicit_run_project_id;
            }
        }

        // Locate the message either by explicit messageId or via aiRunId, scoped by projectId when known.
        let msg_row = if let Some(mid) = requested_msg_id {
            if let Some(pid) = resolved_project_id {
                let scoped = sqlx::query(
                    r#"SELECT "_id", "projectId", "aiRunId", "toolActions"
                       FROM "AIConversationMessage"
                       WHERE "_id" = $1
                         AND "projectId" = $2
                         AND "deletedAt" IS NULL"#,
                )
                .bind(mid)
                .bind(pid)
                .fetch_optional(&self.pool)
                .await
                .map_err(failed("AIConversationMessage"))?;
                if scoped.is_none() {
                    let owner_pid = sqlx::query_scalar::<_, Uuid>(
                        r#"SELECT "projectId"
                           FROM "AIConversationMessage"
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(mid)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(failed("AIConversationMessage"))?;
                    if let Some(owner) = owner_pid {
                        if owner != pid {
                            return Err(DbError::Forbidden(
                                "You are not authorized to access this project's data.".to_string(),
                            ));
                        }
                    }
                }
                scoped
            } else {
                sqlx::query(
                    r#"SELECT "_id", "projectId", "aiRunId", "toolActions"
                       FROM "AIConversationMessage"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(mid)
                .fetch_optional(&self.pool)
                .await
                .map_err(failed("AIConversationMessage"))?
            }
        } else if let Some(rid) = resolved_run_id {
            if let Some(pid) = resolved_project_id {
                sqlx::query(
                    r#"SELECT "_id", "projectId", "aiRunId", "toolActions"
                       FROM "AIConversationMessage"
                       WHERE "aiRunId" = $1
                         AND "projectId" = $2
                         AND "deletedAt" IS NULL
                       ORDER BY "createdAt" DESC
                       LIMIT 1"#,
                )
                .bind(rid)
                .bind(pid)
                .fetch_optional(&self.pool)
                .await
                .map_err(failed("AIConversationMessage"))?
            } else {
                sqlx::query(
                    r#"SELECT "_id", "projectId", "aiRunId", "toolActions"
                       FROM "AIConversationMessage"
                       WHERE "aiRunId" = $1 AND "deletedAt" IS NULL
                       ORDER BY "createdAt" DESC
                       LIMIT 1"#,
                )
                .bind(rid)
                .fetch_optional(&self.pool)
                .await
                .map_err(failed("AIConversationMessage"))?
            }
        } else {
            None
        };

        let mut message_updated = false;
        if let Some(row) = msg_row {
            let mid: Uuid = row
                .try_get("_id")
                .map_err(failed("AIConversationMessage"))?;
            let mproj: Uuid = row
                .try_get("projectId")
                .map_err(failed("AIConversationMessage"))?;
            let mrun: Option<Uuid> = row
                .try_get("aiRunId")
                .map_err(failed("AIConversationMessage"))?;
            let existing_actions: Option<Value> = row
                .try_get("toolActions")
                .map_err(failed("AIConversationMessage"))?;

            if let Some(pid) = resolved_project_id {
                if pid != mproj {
                    return Err(DbError::Forbidden(
                        "You are not authorized to access this project's data.".to_string(),
                    ));
                }
            } else {
                resolved_project_id = Some(mproj);
            }
            if resolved_run_id.is_none() {
                resolved_run_id = mrun;
            }
            let effective_project_id = resolved_project_id.unwrap_or(mproj);

            let updated_actions = apply_tool_action_decision(
                existing_actions,
                &input.approval_id,
                tool_status,
                input.tool_name.as_deref(),
            );
            let res = sqlx::query(
                r#"UPDATE "AIConversationMessage"
                   SET "toolActions" = $1,
                       "version" = "version" + 1,
                       "updatedAt" = CURRENT_TIMESTAMP
                   WHERE "_id" = $2
                     AND "projectId" = $3
                     AND "deletedAt" IS NULL"#,
            )
            .bind(updated_actions)
            .bind(mid)
            .bind(effective_project_id)
            .execute(&self.pool)
            .await
            .map_err(failed("AIConversationMessage"))?;
            message_updated = res.rows_affected() > 0;
        }

        // Verify or resolve projectId from AIRun before appending an event.
        if let Some(rid) = resolved_run_id {
            let run_proj = match explicit_run_project_id {
                Some(rproj) if input.ai_run_id.is_some() => Some(rproj),
                _ => sqlx::query_scalar::<_, Uuid>(
                    r#"SELECT "projectId" FROM "AIRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(rid)
                .fetch_optional(&self.pool)
                .await
                .map_err(failed("AIRun"))?,
            };
            if let Some(rproj) = run_proj {
                if let Some(pid) = resolved_project_id {
                    if pid != rproj {
                        return Err(DbError::Forbidden(
                            "You are not authorized to access this project's data.".to_string(),
                        ));
                    }
                } else {
                    resolved_project_id = Some(rproj);
                }
            }
        }

        let event_id = match (resolved_run_id, resolved_project_id) {
            (Some(rid), Some(pid)) => {
                let ev = self
                    .append_run_event(AppendRunEventInput {
                        id: None,
                        project_id: pid.to_string(),
                        ai_run_id: rid.to_string(),
                        user_id: user_id.map(|u| u.to_string()),
                        sequence: None,
                        event_type: event_type.to_string(),
                        tool_name: input.tool_name,
                        tool_arguments: None,
                        result_summary: Some(json!({
                            "approvalId": input.approval_id,
                            "decision": input.decision,
                        })),
                        citation_id: None,
                        content_payload: None,
                    })
                    .await?;
                Some(ev.id)
            }
            _ => None,
        };

        Ok(ApprovalDecisionRecord {
            approval_id: input.approval_id,
            decision: input.decision,
            event_type: event_type.to_string(),
            event_id,
            message_updated,
        })
    }

    pub(super) async fn pg_has_active_investigation(
        &self,
        subject_kind: &str,
        subject_id: &str,
    ) -> Result<bool, DbError> {
        let Some(subject_uuid) = parse_lookup_uuid(subject_id) else {
            return Ok(false);
        };
        let column = match subject_kind {
            "incident" => r#""triggeredByIncidentId""#,
            "alert" => r#""triggeredByAlertId""#,
            _ => return Ok(false),
        };
        let sql = format!(
            r#"SELECT EXISTS (
                   SELECT 1
                   FROM "AIRun"
                   WHERE "runType" = 'Investigation'
                     AND "status" IN ('Queued', 'Running')
                     AND {column} = $1
                     AND "deletedAt" IS NULL
               )"#
        );
        let active: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(subject_uuid)
            .fetch_one(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
        Ok(active)
    }

    pub(super) async fn pg_try_begin_investigation(
        &self,
        input: BeginInvestigationInput,
    ) -> Result<Option<AiRunRecord>, DbError> {
        let id = parse_or_new_uuid("investigationId", input.id.as_deref())?;
        let project_id = parse_uuid("projectId", &input.project_id)?;
        let subject_uuid = parse_uuid("subjectId", &input.subject_id)?;
        let (column, incident_id, alert_id) = match input.subject_kind.as_str() {
            "incident" => (r#""triggeredByIncidentId""#, Some(subject_uuid), None),
            "alert" => (r#""triggeredByAlertId""#, None, Some(subject_uuid)),
            other => {
                return Err(DbError::BadData(format!(
                    "Unsupported investigation subject_kind: '{other}'"
                )));
            }
        };

        let mut tx = self.pool.begin().await.map_err(failed("AIRun"))?;
        let lock_key = format!("ai-investigation:{}:{}", input.subject_kind, subject_uuid);
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
            .bind(&lock_key)
            .execute(&mut *tx)
            .await
            .map_err(failed("AIRun"))?;

        let check_sql = format!(
            r#"SELECT EXISTS (
                   SELECT 1
                   FROM "AIRun"
                   WHERE "runType" = 'Investigation'
                     AND "status" IN ('Queued', 'Running')
                     AND {column} = $1
                     AND "deletedAt" IS NULL
               )"#
        );
        let active: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(check_sql.as_str()))
            .bind(subject_uuid)
            .fetch_one(&mut *tx)
            .await
            .map_err(failed("AIRun"))?;
        if active {
            tx.rollback().await.map_err(failed("AIRun"))?;
            return Ok(None);
        }

        let insert_sql = format!(
            r#"INSERT INTO "AIRun" (
                   "_id", "version", "projectId", "runType", "status",
                   "startedAt", "triggeredByIncidentId", "triggeredByAlertId", "title",
                   "createdByActorType"
               )
               VALUES ($1, 1, $2, 'Investigation', 'Running', CURRENT_TIMESTAMP, $3, $4, $5,
                       'System')
               RETURNING {AIRUN_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(insert_sql.as_str()))
            .bind(id)
            .bind(project_id)
            .bind(incident_id)
            .bind(alert_id)
            .bind(input.title.as_deref().map(|t| truncate_chars(t, 500)))
            .fetch_one(&mut *tx)
            .await
            .map_err(failed("AIRun"))?;

        tx.commit().await.map_err(failed("AIRun"))?;
        let run = map_run_row(&row).map_err(failed("AIRun"))?;
        Ok(Some(run))
    }

    pub(super) async fn pg_complete_investigation(
        &self,
        investigation_id: &str,
        input: CompleteInvestigationInput,
    ) -> Result<Option<InvestigationRecord>, DbError> {
        let run_uuid = parse_uuid("investigationId", investigation_id)?;
        let analysis_tldr = input.tldr.as_ref().map(|t| truncate_chars(&t.summary, 500));
        let task_outcome = json!({
            "analysis": input.analysis,
            "confidence": input.confidence,
            "tldr": input.tldr,
        });
        let sql = format!(
            r#"UPDATE "AIRun"
               SET "status" = 'Completed',
                   "completedAt" = CURRENT_TIMESTAMP,
                   "analysisTldr" = $1,
                   "taskOutcome" = $2,
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $3
                 AND "runType" = 'Investigation'
                 AND "deletedAt" IS NULL
               RETURNING {AIRUN_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(analysis_tldr)
            .bind(task_outcome)
            .bind(run_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIRun"))?;

        let Some(row) = row else {
            return Ok(None);
        };
        let run = map_run_row(&row).map_err(failed("AIRun"))?;
        for item in &input.evidence {
            self.append_investigation_evidence(&run.id, &run.project_id, item.clone())
                .await?;
        }
        let all_evidence = self.load_investigation_evidence(run_uuid).await?;
        Ok(Some(investigation_from_run(&run, all_evidence)))
    }

    pub(super) async fn pg_fail_investigation(
        &self,
        investigation_id: &str,
        error_message: &str,
    ) -> Result<bool, DbError> {
        let run_uuid = parse_uuid("investigationId", investigation_id)?;
        let res = sqlx::query(
            r#"UPDATE "AIRun"
               SET "status" = 'Error',
                   "completedAt" = CURRENT_TIMESTAMP,
                   "errorMessage" = $1,
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(truncate_chars(error_message, 500))
        .bind(run_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        Ok(res.rows_affected() > 0)
    }

    pub(super) async fn pg_create_investigation(
        &self,
        record: InvestigationRecord,
    ) -> Result<InvestigationRecord, DbError> {
        let mut run = AiRunRecord::new(
            record.id.clone(),
            record.project_id.clone(),
            "Investigation",
            record.status.clone(),
        );
        match record.subject_kind.as_str() {
            "incident" => run.triggered_by_incident_id = Some(record.subject_id.clone()),
            "alert" => run.triggered_by_alert_id = Some(record.subject_id.clone()),
            other => {
                return Err(DbError::BadData(format!(
                    "Unsupported investigation subject_kind: '{other}'"
                )));
            }
        }
        run.started_at = Some(record.created_at);
        if record.status == "Completed" {
            run.completed_at = Some(Utc::now());
        }
        run.human_verdict = record.verdict.clone();
        run.analysis_tldr = record
            .tldr
            .as_ref()
            .map(|t| truncate_chars(&t.summary, 500));
        run.task_outcome = Some(json!({
            "analysis": record.analysis,
            "confidence": record.confidence,
            "tldr": record.tldr,
        }));

        let saved_run = self.create_run(run).await?;
        for (idx, item) in record.evidence.iter().enumerate() {
            self.append_run_event(AppendRunEventInput {
                id: None,
                project_id: saved_run.project_id.clone(),
                ai_run_id: saved_run.id.clone(),
                user_id: None,
                sequence: Some(i32::try_from(idx).unwrap_or(i32::MAX)),
                event_type: "Evidence".to_string(),
                tool_name: None,
                tool_arguments: None,
                result_summary: Some(item.clone()),
                citation_id: None,
                content_payload: Some(item.clone()),
            })
            .await?;
        }
        let run_uuid = parse_uuid("investigationId", &saved_run.id)?;
        let evidence = self.load_investigation_evidence(run_uuid).await?;
        Ok(investigation_from_run(&saved_run, evidence))
    }

    pub(super) async fn pg_get_investigation(
        &self,
        investigation_id: &str,
    ) -> Result<Option<InvestigationRecord>, DbError> {
        let Some(run_uuid) = parse_lookup_uuid(investigation_id) else {
            return Ok(None);
        };
        let sql = format!(
            r#"SELECT {AIRUN_COLUMNS}
               FROM "AIRun"
               WHERE "_id" = $1
                 AND "runType" = 'Investigation'
                 AND "deletedAt" IS NULL"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(run_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let run = map_run_row(&row).map_err(failed("AIRun"))?;
        let evidence = self.load_investigation_evidence(run_uuid).await?;
        Ok(Some(investigation_from_run(&run, evidence)))
    }

    pub(super) async fn pg_find_investigation_by_subject(
        &self,
        subject_kind: &str,
        subject_id: &str,
    ) -> Result<Option<InvestigationRecord>, DbError> {
        let Some(subject_uuid) = parse_lookup_uuid(subject_id) else {
            return Ok(None);
        };
        let column = match subject_kind {
            "incident" => r#""triggeredByIncidentId""#,
            "alert" => r#""triggeredByAlertId""#,
            _ => return Ok(None),
        };
        let sql = format!(
            r#"SELECT {AIRUN_COLUMNS}
               FROM "AIRun"
               WHERE "runType" = 'Investigation'
                 AND {column} = $1
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(subject_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let run = map_run_row(&row).map_err(failed("AIRun"))?;
        let run_uuid = parse_uuid("investigationId", &run.id)?;
        let evidence = self.load_investigation_evidence(run_uuid).await?;
        Ok(Some(investigation_from_run(&run, evidence)))
    }

    pub(super) async fn pg_append_investigation_evidence(
        &self,
        investigation_id: &str,
        project_id: &str,
        evidence: Value,
    ) -> Result<AiRunEventRecord, DbError> {
        self.append_run_event(AppendRunEventInput {
            id: None,
            project_id: project_id.to_string(),
            ai_run_id: investigation_id.to_string(),
            user_id: None,
            sequence: None,
            event_type: "Evidence".to_string(),
            tool_name: None,
            tool_arguments: None,
            result_summary: Some(evidence.clone()),
            citation_id: None,
            content_payload: Some(evidence),
        })
        .await
    }

    pub(super) async fn pg_list_investigation_evidence(
        &self,
        investigation_id: &str,
    ) -> Result<Option<Vec<Value>>, DbError> {
        let Some(run_uuid) = parse_lookup_uuid(investigation_id) else {
            return Ok(None);
        };
        let exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "AIRun"
                   WHERE "_id" = $1
                     AND "runType" = 'Investigation'
                     AND "deletedAt" IS NULL
               )"#,
        )
        .bind(run_uuid)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        if !exists {
            return Ok(None);
        }
        let evidence = self.load_investigation_evidence(run_uuid).await?;
        Ok(Some(evidence))
    }

    pub(super) async fn pg_record_investigation_verdict(
        &self,
        investigation_id: &str,
        verdict: &str,
        user_id: Option<&str>,
    ) -> Result<bool, DbError> {
        let run_uuid = parse_uuid("investigationId", investigation_id)?;
        let user_uuid = parse_opt_uuid("humanVerdictByUserId", user_id)?;
        let res = sqlx::query(
            r#"UPDATE "AIRun"
               SET "humanVerdict" = $1,
                   "humanVerdictAt" = CURRENT_TIMESTAMP,
                   "humanVerdictByUserId" = COALESCE($2, "humanVerdictByUserId"),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $3
                 AND "runType" = 'Investigation'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(truncate_chars(verdict, 100))
        .bind(user_uuid)
        .bind(run_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        Ok(res.rows_affected() > 0)
    }
}

#[cfg(test)]
#[path = "conversations_and_runs_tests.rs"]
mod coverage_tests;
