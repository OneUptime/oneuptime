//! PostgreSQL-backed [`AiPipelineStore`] (`PgAiPipelinesStore`) over Node's
//! exact PostgreSQL tables in `rust/crates/ou-db-pg/baseline/schema.sql`:
//! `"AIConversation"`, `"AIConversationMessage"`, `"AIRun"`, `"AIRunEvent"`,
//! `"AutoRemediationSuggestion"`, `"AutoRemediationDecision"`,
//! `"AIAgentTaskPullRequest"`, `"AIInsight"`, `"SecurityCase"`,
//! `"SecurityCaseAiAction"`, `"SecurityCaseEvidence"`, `"LlmProvider"`, and
//! `"AIAgent"`.

mod conversations_and_runs;
mod insights_and_security;
mod mapping;
mod remediation_and_code_fix;

use mapping::*;

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_crypto::{read_stored_value, ENCRYPTED_VALUE_PREFIX};
use ou_db_pg::{DbError, PgService};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::code_fix::live::CodeTaskLive;
use crate::pipelines::{
    CodeFixTaskRecord, GlobalLlmEntry, InvestigationRecord, SecurityCaseAiRecord,
};
use crate::store::pipelines::{
    AiAgentRecord, AiInsightAction, AiInsightHighlightRow, AiInsightRecord, AiPipelineStore,
    AiRunEventRecord, AiRunRecord, AiRunUpdate, AppendRunEventInput, ApprovalDecisionInput,
    ApprovalDecisionRecord, AutoRemediationDecisionRecord, AutoRemediationSuggestionRecord,
    AutoRemediationSuggestionUpdate, BeginInvestigationInput, CodeFixClaimer,
    CodeFixExceptionDetails, CodeFixRepositoryRecord, CodeFixRunEnd, CompleteInvestigationInput,
    ConversationMessageRecord, ConversationRecord, CreateConversationMessageInput,
    PullRequestRecord, RepositoryRunnerDecision, SecurityCaseAiActionRecord,
    SecurityCaseEvidenceRecord, UpsertConversationInput,
};

/// PostgreSQL persistence store for all `ou_ai::pipelines` operations.
#[derive(Clone)]
pub struct PgAiPipelinesStore {
    pub(super) pool: PgPool,
    pub(super) service: Option<Arc<PgService>>,
    pub(super) encryption_secret: String,
    pub(super) previous_encryption_secret: Option<String>,
    pub(super) live: Option<CodeTaskLive>,
}

impl std::fmt::Debug for PgAiPipelinesStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgAiPipelinesStore")
            .field("has_service", &self.service.is_some())
            .field("encryption_secret", &"[REDACTED]")
            .field(
                "has_previous_encryption_secret",
                &self.previous_encryption_secret.is_some(),
            )
            .finish()
    }
}

impl PgAiPipelinesStore {
    /// Creates a `PgAiPipelinesStore` directly over a PostgreSQL connection pool.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            service: None,
            encryption_secret: "secret".to_string(),
            previous_encryption_secret: None,
            live: None,
        }
    }

    /// Creates a `PgAiPipelinesStore` over `pool` alongside a shared `PgService`.
    pub fn with_service(pool: PgPool, service: Arc<PgService>) -> Self {
        Self {
            pool,
            service: Some(service),
            encryption_secret: "secret".to_string(),
            previous_encryption_secret: None,
            live: None,
        }
    }

    /// Announces each event a run gets to the run's open pages, with `live`.
    pub fn with_live(mut self, live: CodeTaskLive) -> Self {
        self.live = Some(live);
        self
    }

    /// Configures `ENCRYPTION_SECRET` (and optional `ENCRYPTION_SECRET_PREVIOUS`)
    /// so encrypted `"AIAgent"."key"`, `"Runner"."key"`, and `"CodeRepository"`
    /// secret columns decrypt cleanly with key rotation.
    pub fn with_encryption_keys(
        mut self,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        self.encryption_secret = encryption_secret.into();
        self.previous_encryption_secret = previous_encryption_secret;
        self
    }

    pub(super) fn decrypt_if_encrypted(&self, raw: String) -> String {
        decrypt_pipeline_secret(
            raw,
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        )
    }

    /// Returns a reference to the underlying PostgreSQL pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Returns the optional attached `PgService`, if constructed via [`Self::with_service`].
    pub fn service(&self) -> Option<&Arc<PgService>> {
        self.service.as_ref()
    }

    pub(super) fn map_code_repository_row(
        &self,
        row: &sqlx::postgres::PgRow,
    ) -> Result<CodeFixRepositoryRecord, DbError> {
        let id: Uuid = row.try_get("_id").map_err(failed("CodeRepository"))?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed("CodeRepository"))?;
        let secret_token: Option<String> = row
            .try_get("secretToken")
            .map_err(failed("CodeRepository"))?;
        let conn_credentials: Option<String> = row
            .try_get("connCredentials")
            .map_err(failed("CodeRepositoryConnection"))?;
        Ok(CodeFixRepositoryRecord {
            id: id.to_string(),
            project_id: project_id.to_string(),
            name: row.try_get("name").map_err(failed("CodeRepository"))?,
            repository_hosted_at: row
                .try_get("repositoryHostedAt")
                .map_err(failed("CodeRepository"))?,
            organization_name: row
                .try_get("organizationName")
                .map_err(failed("CodeRepository"))?,
            repository_name: row
                .try_get("repositoryName")
                .map_err(failed("CodeRepository"))?,
            repository_url: row
                .try_get("repositoryUrl")
                .map_err(failed("CodeRepository"))?,
            main_branch_name: row
                .try_get::<Option<String>, _>("mainBranchName")
                .map_err(failed("CodeRepository"))?
                .unwrap_or_else(|| "main".to_string()),
            setup_command: row
                .try_get("setupCommand")
                .map_err(failed("CodeRepository"))?,
            build_command: row
                .try_get("buildCommand")
                .map_err(failed("CodeRepository"))?,
            test_command: row
                .try_get("testCommand")
                .map_err(failed("CodeRepository"))?,
            max_open_fix_pull_requests: row
                .try_get("maxOpenFixPullRequests")
                .map_err(failed("CodeRepository"))?,
            github_app_installation_id: row
                .try_get("gitHubAppInstallationId")
                .map_err(failed("CodeRepository"))?,
            gitlab_project_id: row
                .try_get("gitLabProjectId")
                .map_err(failed("CodeRepository"))?,
            secret_token: secret_token
                .map(|v| self.decrypt_if_encrypted(v))
                .filter(|v| !v.is_empty()),
            connection_provider: row
                .try_get("connProvider")
                .map_err(failed("CodeRepositoryConnection"))?,
            connection_host_url: row
                .try_get("connHostUrl")
                .map_err(failed("CodeRepositoryConnection"))?,
            connection_credentials: conn_credentials
                .map(|v| self.decrypt_if_encrypted(v))
                .filter(|v| !v.is_empty()),
        })
    }
}

#[async_trait]
impl AiPipelineStore for PgAiPipelinesStore {
    async fn upsert_conversation(
        &self,
        input: UpsertConversationInput,
    ) -> Result<ConversationRecord, DbError> {
        self.pg_upsert_conversation(input).await
    }
    async fn create_conversation_message(
        &self,
        input: CreateConversationMessageInput,
    ) -> Result<ConversationMessageRecord, DbError> {
        self.pg_create_conversation_message(input).await
    }
    async fn get_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<Option<ConversationRecord>, DbError> {
        self.pg_get_conversation(conversation_id).await
    }
    async fn get_conversation_message(
        &self,
        message_id: &str,
    ) -> Result<Option<ConversationMessageRecord>, DbError> {
        self.pg_get_conversation_message(message_id).await
    }
    async fn rename_conversation(
        &self,
        conversation_id: &str,
        title: &str,
    ) -> Result<bool, DbError> {
        self.pg_rename_conversation(conversation_id, title).await
    }
    async fn record_message_feedback(
        &self,
        message_id: &str,
        feedback: &str,
    ) -> Result<bool, DbError> {
        self.pg_record_message_feedback(message_id, feedback).await
    }
    async fn create_run(&self, run: AiRunRecord) -> Result<AiRunRecord, DbError> {
        self.pg_create_run(run).await
    }
    async fn get_run(&self, run_id: &str) -> Result<Option<AiRunRecord>, DbError> {
        self.pg_get_run(run_id).await
    }
    async fn update_run(
        &self,
        run_id: &str,
        update: AiRunUpdate,
    ) -> Result<Option<AiRunRecord>, DbError> {
        self.pg_update_run(run_id, update).await
    }
    async fn cancel_run(&self, run_id: &str) -> Result<bool, DbError> {
        self.pg_cancel_run(run_id).await
    }
    async fn is_run_cancelled(&self, run_id: &str) -> Result<bool, DbError> {
        self.pg_is_run_cancelled(run_id).await
    }
    async fn append_run_event(
        &self,
        event: AppendRunEventInput,
    ) -> Result<AiRunEventRecord, DbError> {
        self.pg_append_run_event(event).await
    }
    async fn list_run_events(&self, run_id: &str) -> Result<Vec<AiRunEventRecord>, DbError> {
        self.pg_list_run_events(run_id).await
    }
    async fn record_approval_decision(
        &self,
        input: ApprovalDecisionInput,
    ) -> Result<ApprovalDecisionRecord, DbError> {
        self.pg_record_approval_decision(input).await
    }
    async fn has_active_investigation(
        &self,
        subject_kind: &str,
        subject_id: &str,
    ) -> Result<bool, DbError> {
        self.pg_has_active_investigation(subject_kind, subject_id)
            .await
    }
    async fn try_begin_investigation(
        &self,
        input: BeginInvestigationInput,
    ) -> Result<Option<AiRunRecord>, DbError> {
        self.pg_try_begin_investigation(input).await
    }
    async fn complete_investigation(
        &self,
        investigation_id: &str,
        input: CompleteInvestigationInput,
    ) -> Result<Option<InvestigationRecord>, DbError> {
        self.pg_complete_investigation(investigation_id, input)
            .await
    }
    async fn fail_investigation(
        &self,
        investigation_id: &str,
        error_message: &str,
    ) -> Result<bool, DbError> {
        self.pg_fail_investigation(investigation_id, error_message)
            .await
    }
    async fn create_investigation(
        &self,
        record: InvestigationRecord,
    ) -> Result<InvestigationRecord, DbError> {
        self.pg_create_investigation(record).await
    }
    async fn get_investigation(
        &self,
        investigation_id: &str,
    ) -> Result<Option<InvestigationRecord>, DbError> {
        self.pg_get_investigation(investigation_id).await
    }
    async fn find_investigation_by_subject(
        &self,
        subject_kind: &str,
        subject_id: &str,
    ) -> Result<Option<InvestigationRecord>, DbError> {
        self.pg_find_investigation_by_subject(subject_kind, subject_id)
            .await
    }
    async fn append_investigation_evidence(
        &self,
        investigation_id: &str,
        project_id: &str,
        evidence: Value,
    ) -> Result<AiRunEventRecord, DbError> {
        self.pg_append_investigation_evidence(investigation_id, project_id, evidence)
            .await
    }
    async fn list_investigation_evidence(
        &self,
        investigation_id: &str,
    ) -> Result<Option<Vec<Value>>, DbError> {
        self.pg_list_investigation_evidence(investigation_id).await
    }
    async fn record_investigation_verdict(
        &self,
        investigation_id: &str,
        verdict: &str,
        user_id: Option<&str>,
    ) -> Result<bool, DbError> {
        self.pg_record_investigation_verdict(investigation_id, verdict, user_id)
            .await
    }
    async fn create_remediation_suggestion(
        &self,
        suggestion: AutoRemediationSuggestionRecord,
    ) -> Result<AutoRemediationSuggestionRecord, DbError> {
        self.pg_create_remediation_suggestion(suggestion).await
    }
    async fn upsert_remediation_suggestion(
        &self,
        suggestion: AutoRemediationSuggestionRecord,
    ) -> Result<AutoRemediationSuggestionRecord, DbError> {
        self.pg_upsert_remediation_suggestion(suggestion).await
    }
    async fn get_remediation_suggestion(
        &self,
        suggestion_id: &str,
    ) -> Result<Option<AutoRemediationSuggestionRecord>, DbError> {
        self.pg_get_remediation_suggestion(suggestion_id).await
    }
    async fn update_remediation_suggestion(
        &self,
        suggestion_id: &str,
        update: AutoRemediationSuggestionUpdate,
    ) -> Result<Option<AutoRemediationSuggestionRecord>, DbError> {
        self.pg_update_remediation_suggestion(suggestion_id, update)
            .await
    }
    async fn create_remediation_decision(
        &self,
        decision: AutoRemediationDecisionRecord,
    ) -> Result<AutoRemediationDecisionRecord, DbError> {
        self.pg_create_remediation_decision(decision).await
    }
    async fn get_remediation_decision(
        &self,
        decision_id: &str,
    ) -> Result<Option<AutoRemediationDecisionRecord>, DbError> {
        self.pg_get_remediation_decision(decision_id).await
    }
    async fn find_latest_remediation_decision_for_subject(
        &self,
        subject_kind: &str,
        subject_id: &str,
    ) -> Result<Option<AutoRemediationDecisionRecord>, DbError> {
        self.pg_find_latest_remediation_decision_for_subject(subject_kind, subject_id)
            .await
    }
    async fn update_remediation_decision(
        &self,
        decision_id: &str,
        stage: &str,
        entries: Option<Value>,
    ) -> Result<Option<AutoRemediationDecisionRecord>, DbError> {
        self.pg_update_remediation_decision(decision_id, stage, entries)
            .await
    }
    async fn try_settle_remediation_decision(
        &self,
        decision_id: &str,
        project_id: &str,
        entries: Option<Value>,
    ) -> Result<bool, DbError> {
        self.pg_try_settle_remediation_decision(decision_id, project_id, entries)
            .await
    }
    async fn create_code_fix_task(
        &self,
        task: CodeFixTaskRecord,
    ) -> Result<CodeFixTaskRecord, DbError> {
        self.pg_create_code_fix_task(task).await
    }
    async fn get_code_fix_task(&self, task_id: &str) -> Result<Option<CodeFixTaskRecord>, DbError> {
        self.pg_get_code_fix_task(task_id).await
    }
    async fn find_code_fix_task_by_source_id(
        &self,
        source_id: &str,
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        self.pg_find_code_fix_task_by_source_id(source_id).await
    }
    async fn get_pending_code_fix_task(
        &self,
        project_id: Option<&str>,
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        self.pg_get_pending_code_fix_task(project_id).await
    }
    async fn count_claimable_code_fix_runs(
        &self,
        claimer: &CodeFixClaimer,
    ) -> Result<u64, DbError> {
        self.pg_count_claimable_code_fix_runs(claimer).await
    }
    async fn repository_runner_decision(
        &self,
        repository_id: &str,
    ) -> Result<Option<RepositoryRunnerDecision>, DbError> {
        self.pg_repository_runner_decision(repository_id).await
    }
    async fn claim_next_code_fix_run(
        &self,
        claimer: &CodeFixClaimer,
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        self.pg_claim_next_code_fix_run(claimer).await
    }
    async fn finish_code_fix_run(
        &self,
        run_id: &str,
        end: &CodeFixRunEnd,
    ) -> Result<bool, DbError> {
        self.pg_finish_code_fix_run(run_id, end).await
    }
    async fn retry_code_fix_run(
        &self,
        run_id: &str,
        failure: &str,
    ) -> Result<Option<String>, DbError> {
        self.pg_retry_code_fix_run(run_id, failure).await
    }
    async fn touch_run_heartbeat(&self, run_id: &str, at: DateTime<Utc>) -> Result<bool, DbError> {
        self.pg_touch_run_heartbeat(run_id, at).await
    }
    async fn reserve_code_agent_tool_call(
        &self,
        run_id: &str,
        agent_id: Option<&str>,
        max_tool_calls: Option<u64>,
    ) -> Result<bool, DbError> {
        self.pg_reserve_code_agent_tool_call(run_id, agent_id, max_tool_calls)
            .await
    }
    async fn link_run_to_repository(
        &self,
        run_id: &str,
        code_repository_id: &str,
    ) -> Result<bool, DbError> {
        self.pg_link_run_to_repository(run_id, code_repository_id)
            .await
    }
    async fn get_telemetry_exception_details(
        &self,
        exception_id: &str,
    ) -> Result<Option<CodeFixExceptionDetails>, DbError> {
        self.pg_get_telemetry_exception_details(exception_id).await
    }
    async fn active_code_fix_run_of_agent(
        &self,
        agent_id: &str,
        project_id: &str,
        exception_id: Option<&str>,
        code_repository_id: Option<&str>,
    ) -> Result<Option<String>, DbError> {
        let within = (exception_id, code_repository_id);
        self.pg_active_code_fix_run_of_agent(agent_id, project_id, within)
            .await
    }
    async fn list_project_code_repositories(
        &self,
        project_id: &str,
    ) -> Result<Vec<CodeFixRepositoryRecord>, DbError> {
        self.pg_list_project_code_repositories(project_id).await
    }
    async fn get_code_repository(
        &self,
        code_repository_id: &str,
    ) -> Result<Option<CodeFixRepositoryRecord>, DbError> {
        self.pg_get_code_repository(code_repository_id).await
    }
    async fn record_pull_request(
        &self,
        pr: PullRequestRecord,
    ) -> Result<PullRequestRecord, DbError> {
        self.pg_record_pull_request(pr).await
    }
    async fn record_opened_pull_request(
        &self,
        pr: PullRequestRecord,
    ) -> Result<(PullRequestRecord, bool), DbError> {
        self.pg_record_opened_pull_request(pr).await
    }
    async fn find_recorded_pull_request(
        &self,
        ai_run_id: &str,
        code_repository_id: &str,
    ) -> Result<Option<PullRequestRecord>, DbError> {
        self.pg_find_recorded_pull_request(ai_run_id, code_repository_id)
            .await
    }
    async fn project_github_installation_id(
        &self,
        project_id: &str,
    ) -> Result<Option<String>, DbError> {
        self.pg_project_github_installation_id(project_id).await
    }
    async fn update_pull_request_state(
        &self,
        pull_request_record_id: &str,
        state: &str,
    ) -> Result<bool, DbError> {
        self.pg_update_pull_request_state(pull_request_record_id, state)
            .await
    }
    async fn count_open_pull_requests_for_repo(
        &self,
        project_id: Option<&str>,
        repo_org: &str,
        repo_name: &str,
    ) -> Result<usize, DbError> {
        self.pg_count_open_pull_requests_for_repo(project_id, repo_org, repo_name)
            .await
    }
    async fn count_open_pull_requests_for_code_repository(
        &self,
        code_repository_id: &str,
    ) -> Result<usize, DbError> {
        self.pg_count_open_pull_requests_for_code_repository(code_repository_id)
            .await
    }
    async fn get_ai_agent(&self, ai_agent_id: &str) -> Result<Option<AiAgentRecord>, DbError> {
        self.pg_get_ai_agent(ai_agent_id).await
    }
    async fn get_runner_for_code_fix(
        &self,
        runner_id: &str,
    ) -> Result<Option<AiAgentRecord>, DbError> {
        self.pg_get_runner_for_code_fix(runner_id).await
    }
    async fn heartbeat_ai_agent(
        &self,
        ai_agent_id: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, DbError> {
        self.pg_heartbeat_ai_agent(ai_agent_id, at).await
    }
    async fn heartbeat_runner(&self, runner_id: &str, at: DateTime<Utc>) -> Result<bool, DbError> {
        self.pg_heartbeat_runner(runner_id, at).await
    }
    async fn create_insight(&self, insight: AiInsightRecord) -> Result<AiInsightRecord, DbError> {
        self.pg_create_insight(insight).await
    }
    async fn get_insight(&self, insight_id: &str) -> Result<Option<AiInsightRecord>, DbError> {
        self.pg_get_insight(insight_id).await
    }
    async fn apply_insight_action(
        &self,
        insight_id: &str,
        action: AiInsightAction,
    ) -> Result<Option<AiInsightRecord>, DbError> {
        self.pg_apply_insight_action(insight_id, action).await
    }
    async fn list_asking_insights(
        &self,
        project_id: &str,
        caller: Option<&ou_db_pg::InteractionProps>,
        limit: u32,
    ) -> Result<Vec<AiInsightHighlightRow>, DbError> {
        self.pg_list_asking_insights(project_id, caller, limit)
            .await
    }
    async fn record_security_case_triage(
        &self,
        case_id: &str,
        project_id: &str,
        triage_summary: &str,
        ai_verdict: Option<&str>,
    ) -> Result<Option<SecurityCaseAiRecord>, DbError> {
        self.pg_record_security_case_triage(case_id, project_id, triage_summary, ai_verdict)
            .await
    }
    async fn get_security_case_ai(
        &self,
        case_id: &str,
    ) -> Result<Option<SecurityCaseAiRecord>, DbError> {
        self.pg_get_security_case_ai(case_id).await
    }
    async fn add_security_case_evidence(
        &self,
        evidence: SecurityCaseEvidenceRecord,
    ) -> Result<SecurityCaseEvidenceRecord, DbError> {
        self.pg_add_security_case_evidence(evidence).await
    }
    async fn list_security_case_evidence(
        &self,
        case_id: &str,
    ) -> Result<Vec<SecurityCaseEvidenceRecord>, DbError> {
        self.pg_list_security_case_evidence(case_id).await
    }
    async fn take_over_security_case(
        &self,
        case_id: &str,
        user_id: Option<&str>,
    ) -> Result<bool, DbError> {
        self.pg_take_over_security_case(case_id, user_id).await
    }
    async fn page_now_security_case(
        &self,
        case_id: &str,
        user_id: Option<&str>,
    ) -> Result<bool, DbError> {
        self.pg_page_now_security_case(case_id, user_id).await
    }
    async fn create_security_case_ai_action(
        &self,
        action: SecurityCaseAiActionRecord,
    ) -> Result<SecurityCaseAiActionRecord, DbError> {
        self.pg_create_security_case_ai_action(action).await
    }
    async fn decide_security_case_ai_action(
        &self,
        case_id: &str,
        action_id: &str,
        decision: &str,
        user_id: Option<&str>,
    ) -> Result<Option<SecurityCaseAiActionRecord>, DbError> {
        self.pg_decide_security_case_ai_action(case_id, action_id, decision, user_id)
            .await
    }
    async fn list_global_llms(&self) -> Result<Vec<GlobalLlmEntry>, DbError> {
        self.pg_list_global_llms().await
    }
    async fn list_chat_providers(
        &self,
        project_id: Option<&str>,
    ) -> Result<Vec<GlobalLlmEntry>, DbError> {
        self.pg_list_chat_providers(project_id).await
    }
    fn pg_pool(&self) -> Option<&sqlx::PgPool> {
        self.pg_pg_pool()
    }
    fn pg_service(&self) -> Option<Arc<PgService>> {
        self.pg_pg_service()
    }
    fn encryption_keys(&self) -> Option<(&str, Option<&str>)> {
        self.pg_encryption_keys()
    }
}

/// Decrypts a stored pipeline credential (`AIAgent.key`, `Runner.key`, `CodeRepository.secretToken`,
/// `CodeRepositoryConnection.credentials`). Legacy plaintext passes through untouched; unreadable
/// `enc:v1:` ciphertext returns an empty string rather than leaking raw ciphertext (`#21464`).
fn decrypt_pipeline_secret(
    raw: String,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) {
        read_stored_value(trimmed, encryption_secret, previous_encryption_secret)
            .unwrap_or_default()
    } else {
        raw
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_crypto::encrypt_with_salt;

    #[test]
    fn decrypt_pipeline_secret_never_returns_undecryptable_ciphertext() {
        let current = "pipeline-current-secret";
        let previous = "pipeline-previous-secret";
        let wrong = "pipeline-unrelated-secret";

        let with_current = encrypt_with_salt("ghp_current_token", current, b"pipe-k-1");
        let with_previous = encrypt_with_salt("ghp_previous_token", previous, b"pipe-k-2");
        // Deterministic salt so lenient wrong-key AES unpadding cannot randomly yield valid UTF-8.
        let with_wrong = encrypt_with_salt("ghp_unreachable_token", wrong, b"pipe-k-3");

        assert_eq!(
            decrypt_pipeline_secret(with_current, current, Some(previous)),
            "ghp_current_token"
        );
        assert_eq!(
            decrypt_pipeline_secret(with_previous, current, Some(previous)),
            "ghp_previous_token"
        );
        // Undecryptable ciphertext returns empty string instead of raw `enc:v1:...` (#21464).
        assert_eq!(
            decrypt_pipeline_secret(with_wrong.clone(), current, Some(previous)),
            ""
        );
        assert_eq!(decrypt_pipeline_secret(with_wrong, "", None), "");
        // Legacy plaintext passes through untouched.
        assert_eq!(
            decrypt_pipeline_secret("ghp_plain_token".to_string(), current, None),
            "ghp_plain_token"
        );
    }
}
