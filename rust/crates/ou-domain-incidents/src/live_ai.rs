//! Live `AiDraftProvider` backed by `ou-ai`'s [`ProjectLlm`] and PostgreSQL.
//!
//! Wires interactive incident AI draft generation (postmortems, public/internal notes,
//! call transcript summaries) through `ProjectLlm::execute_with_logging`, and queues
//! `CodeFix` `"AIRun"` rows linked to `"IncidentPostmortemActionItem"` rows in PostgreSQL.

use crate::state::{AiDraftProvider, DomainError};
use async_trait::async_trait;
use ou_ai::{
    AiLogRequest, AiService, LLMMessage, ProjectLlm, AI_INCIDENT_CALL_SUMMARY_FEATURE,
    INTERACTIVE_AI_GENERATION_TIMEOUT_MS,
};
use serde_json::json;
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

/// Feature label recorded on `"LlmLog"` for incident & episode postmortem drafts.
pub const AI_INCIDENT_POSTMORTEM_FEATURE: &str = "Incident Postmortem";
/// Feature label recorded on `"LlmLog"` for public incident note drafts.
pub const AI_INCIDENT_PUBLIC_NOTE_FEATURE: &str = "Incident Public Note";
/// Feature label recorded on `"LlmLog"` for internal incident/alert note drafts.
pub const AI_INCIDENT_INTERNAL_NOTE_FEATURE: &str = "Incident Internal Note";

/// Maximum completion tokens for postmortem drafts.
const POSTMORTEM_MAX_TOKENS: u32 = 8192;
/// Maximum completion tokens for incident/alert note drafts.
const NOTE_MAX_TOKENS: u32 = 4096;
/// Maximum completion tokens for video call transcript summaries.
const CALL_SUMMARY_MAX_TOKENS: u32 = 4096;
/// Sampling temperature for postmortem and note drafts.
const DRAFT_TEMPERATURE: f64 = 0.2;
/// Sampling temperature for call transcript summaries.
const CALL_SUMMARY_TEMPERATURE: f64 = 0.1;

/// Live [`AiDraftProvider`] backed by [`ProjectLlm`] (such as [`AiService`]) and PostgreSQL.
#[derive(Debug, Clone)]
pub struct LiveAiDraftProvider {
    llm: Arc<dyn ProjectLlm>,
    pool: PgPool,
}

impl LiveAiDraftProvider {
    /// Creates a live AI draft provider using the given `ProjectLlm` implementation and PG pool.
    pub fn new(llm: Arc<dyn ProjectLlm>, pool: PgPool) -> Self {
        Self { llm, pool }
    }

    /// Convenience constructor wrapping an [`AiService`] directly.
    pub fn from_ai_service(ai_service: Arc<AiService>, pool: PgPool) -> Self {
        Self {
            llm: ai_service,
            pool,
        }
    }

    /// Best-effort lookup of the incident owning a video call so the AI log carries `incidentId`.
    async fn lookup_call_incident_id(&self, project_id: Uuid, call_id: &str) -> Option<Uuid> {
        let call_uuid = Uuid::parse_str(call_id.trim()).ok()?;
        sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "incidentId"
               FROM "IncidentVideoCall"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(call_uuid)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
    }
}

fn parse_uuid_arg(raw: &str, label: &str) -> Result<Uuid, DomainError> {
    Uuid::parse_str(raw.trim()).map_err(|_| DomainError::BadData(format!("Invalid {label}.")))
}

fn pg_err(err: sqlx::Error) -> DomainError {
    DomainError::Internal(format!("Database error: {err}"))
}

fn fit_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

#[async_trait]
impl AiDraftProvider for LiveAiDraftProvider {
    async fn generate_postmortem(
        &self,
        project_id: &str,
        subject_title: &str,
        template: Option<&str>,
    ) -> Result<String, DomainError> {
        let project_uuid = parse_uuid_arg(project_id, "project ID")?;
        let template_section = template
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| format!("\n\nFollow this postmortem template:\n{t}"))
            .unwrap_or_default();

        let messages = vec![
            LLMMessage::system(
                "You are an experienced Site Reliability Engineer writing a clear, blameless, \
                 well-structured Markdown incident postmortem.",
            ),
            LLMMessage::user(format!(
                "Write an incident postmortem for: {subject_title}{template_section}"
            )),
        ];

        let mut request = AiLogRequest::new(project_uuid, AI_INCIDENT_POSTMORTEM_FEATURE, messages);
        request.max_tokens = Some(POSTMORTEM_MAX_TOKENS);
        request.temperature = Some(DRAFT_TEMPERATURE);
        request.request_timeout_in_ms = Some(INTERACTIVE_AI_GENERATION_TIMEOUT_MS);
        request.request_retries = Some(0);
        request.store_content_previews = false;

        let response = self
            .llm
            .execute_with_logging(request)
            .await
            .map_err(DomainError::from)?;
        Ok(response.content)
    }

    async fn generate_note(
        &self,
        project_id: &str,
        subject_title: &str,
        note_type: &str,
        template: Option<&str>,
    ) -> Result<String, DomainError> {
        let project_uuid = parse_uuid_arg(project_id, "project ID")?;
        let is_public = note_type.eq_ignore_ascii_case("public");
        let feature = if is_public {
            AI_INCIDENT_PUBLIC_NOTE_FEATURE
        } else {
            AI_INCIDENT_INTERNAL_NOTE_FEATURE
        };
        let audience_instruction = if is_public {
            "Write a concise, reassuring public status page update for external customers. \
             Do not expose internal infrastructure names or sensitive operational details."
        } else {
            "Write a clear, actionable internal engineering note summarizing current status \
             and next steps for responders."
        };
        let template_section = template
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| format!("\n\nFollow this note template:\n{t}"))
            .unwrap_or_default();

        let messages = vec![
            LLMMessage::system(audience_instruction),
            LLMMessage::user(format!(
                "Write a {note_type} note for: {subject_title}{template_section}"
            )),
        ];

        let mut request = AiLogRequest::new(project_uuid, feature, messages);
        request.max_tokens = Some(NOTE_MAX_TOKENS);
        request.temperature = Some(DRAFT_TEMPERATURE);
        request.request_timeout_in_ms = Some(INTERACTIVE_AI_GENERATION_TIMEOUT_MS);
        request.request_retries = Some(0);
        request.store_content_previews = false;

        let response = self
            .llm
            .execute_with_logging(request)
            .await
            .map_err(DomainError::from)?;
        Ok(response.content)
    }

    async fn summarize_call_transcript(
        &self,
        project_id: &str,
        call_id: &str,
        transcript: &str,
    ) -> Result<(String, Option<String>), DomainError> {
        let project_uuid = parse_uuid_arg(project_id, "project ID")?;
        let incident_id = self.lookup_call_incident_id(project_uuid, call_id).await;

        let messages = vec![
            LLMMessage::system(
                "You are an incident scribe summarizing an incident response call transcript. \
                 Capture key decisions, timeline events, findings, and open action items clearly.",
            ),
            LLMMessage::user(format!(
                "Summarize the following incident call transcript:\n\n{transcript}"
            )),
        ];

        let mut request =
            AiLogRequest::new(project_uuid, AI_INCIDENT_CALL_SUMMARY_FEATURE, messages);
        request.incident_id = incident_id;
        request.max_tokens = Some(CALL_SUMMARY_MAX_TOKENS);
        request.temperature = Some(CALL_SUMMARY_TEMPERATURE);
        request.request_timeout_in_ms = Some(INTERACTIVE_AI_GENERATION_TIMEOUT_MS);
        request.request_retries = Some(0);
        request.store_content_previews = false;

        let response = self
            .llm
            .execute_with_logging(request)
            .await
            .map_err(DomainError::from)?;
        let model = response.llm_log.model_name.and_then(|m| {
            let trimmed = m.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        });
        Ok((response.content, model))
    }

    async fn start_code_task(
        &self,
        project_id: &str,
        action_item_id: &str,
        kind: &str,
        repository_id: &str,
        instructions: Option<&str>,
    ) -> Result<String, DomainError> {
        let project_uuid = parse_uuid_arg(project_id, "project ID")?;
        let action_item_uuid = parse_uuid_arg(action_item_id, "action item ID")?;
        let repository_uuid = parse_uuid_arg(repository_id, "repository ID")?;
        let task_type = kind.trim();
        if task_type.is_empty() {
            return Err(DomainError::BadData(
                "Code task kind is required.".to_string(),
            ));
        }

        // Enforce the project's AI kill switch before touching action item / run tables.
        self.llm
            .assert_project_ai_enabled(project_uuid)
            .await
            .map_err(DomainError::from)?;

        let mut tx = self.pool.begin().await.map_err(pg_err)?;

        let action_item_row = sqlx::query(
            r#"SELECT "incidentId", "title", "description", "status", "codeTaskId"
               FROM "IncidentPostmortemActionItem"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               FOR UPDATE"#,
        )
        .bind(action_item_uuid)
        .bind(project_uuid)
        .fetch_optional(&mut *tx)
        .await
        .map_err(pg_err)?
        .ok_or_else(|| DomainError::NotFound("Postmortem action item not found.".to_string()))?;

        let incident_uuid: Uuid = action_item_row.try_get("incidentId").map_err(pg_err)?;
        let item_title: String = action_item_row.try_get("title").map_err(pg_err)?;
        let item_description: Option<String> =
            action_item_row.try_get("description").map_err(pg_err)?;
        let item_status: String = action_item_row.try_get("status").map_err(pg_err)?;
        let existing_task_id: Option<Uuid> =
            action_item_row.try_get("codeTaskId").map_err(pg_err)?;

        if item_status.eq_ignore_ascii_case("Done") || item_status.eq_ignore_ascii_case("Closed") {
            return Err(DomainError::BadData(
                "This action item is closed. Reopen it first, then ask OneUptime AI for its pull request."
                    .to_string(),
            ));
        }

        if let Some(prev_task_id) = existing_task_id {
            let active_exists: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "AIRun"
                       WHERE "_id" = $1
                         AND "projectId" = $2
                         AND "deletedAt" IS NULL
                         AND "status" IN ('Queued', 'Running', 'WaitingForApproval')
                   )"#,
            )
            .bind(prev_task_id)
            .bind(project_uuid)
            .fetch_one(&mut *tx)
            .await
            .map_err(pg_err)?;
            if active_exists {
                return Err(DomainError::Conflict(
                    "An AI code task is already running for this action item.".to_string(),
                ));
            }
        }

        let repo_exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "CodeRepository"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               )"#,
        )
        .bind(repository_uuid)
        .bind(project_uuid)
        .fetch_one(&mut *tx)
        .await
        .map_err(pg_err)?;
        if !repo_exists {
            return Err(DomainError::NotFound(
                "Code repository not found.".to_string(),
            ));
        }

        let run_id = Uuid::new_v4();
        let trimmed_instructions = instructions.map(str::trim).filter(|s| !s.is_empty());
        let task_context = json!({
            "actionItemId": action_item_uuid.to_string(),
            "actionItemTitle": item_title,
            "actionItemDescription": item_description,
            "incidentId": incident_uuid.to_string(),
            "codeFixTaskType": task_type,
            "codeRepositoryId": repository_uuid.to_string(),
            "instructions": trimmed_instructions,
        });

        sqlx::query(
            r#"INSERT INTO "AIRun" (
                   "_id", "projectId", "runType", "status", "codeFixTaskType",
                   "codeRepositoryId", "triggeredByIncidentId", "title", "taskContext",
                   "version", "createdAt", "updatedAt"
               ) VALUES ($1, $2, 'CodeFix', 'Queued', $3, $4, $5, $6, $7, 1, now(), now())"#,
        )
        .bind(run_id)
        .bind(project_uuid)
        .bind(fit_chars(task_type, 100))
        .bind(repository_uuid)
        .bind(incident_uuid)
        .bind(fit_chars(&item_title, 500))
        .bind(task_context)
        .execute(&mut *tx)
        .await
        .map_err(pg_err)?;

        sqlx::query(
            r#"UPDATE "IncidentPostmortemActionItem"
               SET "codeTaskId" = $1,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $2 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(action_item_uuid)
        .bind(project_uuid)
        .execute(&mut *tx)
        .await
        .map_err(pg_err)?;

        tx.commit().await.map_err(pg_err)?;

        Ok(run_id.to_string())
    }
}
