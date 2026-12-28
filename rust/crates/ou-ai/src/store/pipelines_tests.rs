use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use serde_json::{json, Value};

use super::{
    apply_tool_action_decision, split_repository, truncate_chars, AiAgentRecord, AiInsightAction,
    AiInsightHighlightRow, AiInsightRecord, AiPipelineStore, AiRunEventRecord, AiRunRecord,
    AiRunUpdate, AppendRunEventInput, ApprovalDecisionInput, ApprovalDecisionRecord,
    AutoRemediationDecisionRecord, AutoRemediationSuggestionRecord,
    AutoRemediationSuggestionUpdate, BeginInvestigationInput, CodeFixAgentSource, CodeFixClaimer,
    CodeFixRepositoryRecord, CodeFixRunEnd, CompleteInvestigationInput, ConversationMessageRecord,
    ConversationRecord, CreateConversationMessageInput, PullRequestRecord,
    SecurityCaseAiActionRecord, SecurityCaseEvidenceRecord, UpsertConversationInput,
};
use crate::pipelines::{
    CodeFixTaskRecord, GlobalLlmEntry, InvestigationRecord, SecurityCaseAiRecord,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Minimal stub implementing only required `AiPipelineStore` methods so every default trait
/// method on `AiPipelineStore` is exercised directly.
#[derive(Debug)]
struct MinimalPipelineStore;

#[async_trait]
impl AiPipelineStore for MinimalPipelineStore {
    async fn upsert_conversation(
        &self,
        _i: UpsertConversationInput,
    ) -> Result<ConversationRecord, DbError> {
        Err(DbError::Database("stub".to_string()))
    }
    async fn create_conversation_message(
        &self,
        _i: CreateConversationMessageInput,
    ) -> Result<ConversationMessageRecord, DbError> {
        Err(DbError::Database("stub".to_string()))
    }
    async fn get_conversation(&self, _id: &str) -> Result<Option<ConversationRecord>, DbError> {
        Ok(None)
    }
    async fn get_conversation_message(
        &self,
        _id: &str,
    ) -> Result<Option<ConversationMessageRecord>, DbError> {
        Ok(None)
    }
    async fn rename_conversation(&self, _id: &str, _t: &str) -> Result<bool, DbError> {
        Ok(false)
    }
    async fn record_message_feedback(&self, _id: &str, _f: &str) -> Result<bool, DbError> {
        Ok(false)
    }
    async fn create_run(&self, r: AiRunRecord) -> Result<AiRunRecord, DbError> {
        Ok(r)
    }
    async fn get_run(&self, _id: &str) -> Result<Option<AiRunRecord>, DbError> {
        Ok(None)
    }
    async fn update_run(&self, _id: &str, _u: AiRunUpdate) -> Result<Option<AiRunRecord>, DbError> {
        Ok(None)
    }
    async fn cancel_run(&self, _id: &str) -> Result<bool, DbError> {
        Ok(false)
    }
    async fn is_run_cancelled(&self, _id: &str) -> Result<bool, DbError> {
        Ok(false)
    }
    async fn append_run_event(&self, _e: AppendRunEventInput) -> Result<AiRunEventRecord, DbError> {
        Err(DbError::Database("stub".to_string()))
    }
    async fn list_run_events(&self, _id: &str) -> Result<Vec<AiRunEventRecord>, DbError> {
        Ok(Vec::new())
    }
    async fn record_approval_decision(
        &self,
        _i: ApprovalDecisionInput,
    ) -> Result<ApprovalDecisionRecord, DbError> {
        Err(DbError::Database("stub".to_string()))
    }
    async fn has_active_investigation(&self, _k: &str, _id: &str) -> Result<bool, DbError> {
        Ok(false)
    }
    async fn try_begin_investigation(
        &self,
        _i: BeginInvestigationInput,
    ) -> Result<Option<AiRunRecord>, DbError> {
        Ok(None)
    }
    async fn complete_investigation(
        &self,
        _id: &str,
        _i: CompleteInvestigationInput,
    ) -> Result<Option<InvestigationRecord>, DbError> {
        Ok(None)
    }
    async fn fail_investigation(&self, _id: &str, _e: &str) -> Result<bool, DbError> {
        Ok(false)
    }
    async fn create_investigation(
        &self,
        r: InvestigationRecord,
    ) -> Result<InvestigationRecord, DbError> {
        Ok(r)
    }
    async fn get_investigation(&self, _id: &str) -> Result<Option<InvestigationRecord>, DbError> {
        Ok(None)
    }
    async fn find_investigation_by_subject(
        &self,
        _k: &str,
        _id: &str,
    ) -> Result<Option<InvestigationRecord>, DbError> {
        Ok(None)
    }
    async fn append_investigation_evidence(
        &self,
        _id: &str,
        _p: &str,
        _e: Value,
    ) -> Result<AiRunEventRecord, DbError> {
        Err(DbError::Database("stub".to_string()))
    }
    async fn list_investigation_evidence(&self, _id: &str) -> Result<Option<Vec<Value>>, DbError> {
        Ok(None)
    }
    async fn record_investigation_verdict(
        &self,
        _id: &str,
        _v: &str,
        _u: Option<&str>,
    ) -> Result<bool, DbError> {
        Ok(false)
    }
    async fn create_remediation_suggestion(
        &self,
        s: AutoRemediationSuggestionRecord,
    ) -> Result<AutoRemediationSuggestionRecord, DbError> {
        Ok(s)
    }
    async fn upsert_remediation_suggestion(
        &self,
        s: AutoRemediationSuggestionRecord,
    ) -> Result<AutoRemediationSuggestionRecord, DbError> {
        Ok(s)
    }
    async fn get_remediation_suggestion(
        &self,
        _id: &str,
    ) -> Result<Option<AutoRemediationSuggestionRecord>, DbError> {
        Ok(None)
    }
    async fn update_remediation_suggestion(
        &self,
        _id: &str,
        _u: AutoRemediationSuggestionUpdate,
    ) -> Result<Option<AutoRemediationSuggestionRecord>, DbError> {
        Ok(None)
    }
    async fn create_remediation_decision(
        &self,
        d: AutoRemediationDecisionRecord,
    ) -> Result<AutoRemediationDecisionRecord, DbError> {
        Ok(d)
    }
    async fn get_remediation_decision(
        &self,
        _id: &str,
    ) -> Result<Option<AutoRemediationDecisionRecord>, DbError> {
        Ok(None)
    }
    async fn find_latest_remediation_decision_for_subject(
        &self,
        _k: &str,
        _id: &str,
    ) -> Result<Option<AutoRemediationDecisionRecord>, DbError> {
        Ok(None)
    }
    async fn update_remediation_decision(
        &self,
        _id: &str,
        _s: &str,
        _e: Option<Value>,
    ) -> Result<Option<AutoRemediationDecisionRecord>, DbError> {
        Ok(None)
    }
    async fn try_settle_remediation_decision(
        &self,
        _id: &str,
        _p: &str,
        _e: Option<Value>,
    ) -> Result<bool, DbError> {
        Ok(false)
    }
    async fn create_code_fix_task(
        &self,
        t: CodeFixTaskRecord,
    ) -> Result<CodeFixTaskRecord, DbError> {
        Ok(t)
    }
    async fn get_code_fix_task(&self, _id: &str) -> Result<Option<CodeFixTaskRecord>, DbError> {
        Ok(None)
    }
    async fn find_code_fix_task_by_source_id(
        &self,
        _id: &str,
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        Ok(None)
    }
    async fn get_pending_code_fix_task(
        &self,
        _p: Option<&str>,
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        Ok(None)
    }
    async fn count_claimable_code_fix_runs(&self, _c: &CodeFixClaimer) -> Result<u64, DbError> {
        Ok(0)
    }
    async fn claim_next_code_fix_run(
        &self,
        _c: &CodeFixClaimer,
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        Ok(None)
    }
    async fn finish_code_fix_run(&self, _id: &str, _e: &CodeFixRunEnd) -> Result<bool, DbError> {
        Ok(false)
    }
    async fn record_pull_request(
        &self,
        pr: PullRequestRecord,
    ) -> Result<PullRequestRecord, DbError> {
        Ok(pr)
    }
    async fn record_opened_pull_request(
        &self,
        pr: PullRequestRecord,
    ) -> Result<(PullRequestRecord, bool), DbError> {
        Ok((pr, true))
    }
    async fn update_pull_request_state(&self, _id: &str, _s: &str) -> Result<bool, DbError> {
        Ok(false)
    }
    async fn count_open_pull_requests_for_repo(
        &self,
        _p: Option<&str>,
        _o: &str,
        _r: &str,
    ) -> Result<usize, DbError> {
        Ok(0)
    }
    async fn count_open_pull_requests_for_code_repository(
        &self,
        _code_repository_id: &str,
    ) -> Result<usize, DbError> {
        Ok(0)
    }
    async fn get_ai_agent(&self, _id: &str) -> Result<Option<AiAgentRecord>, DbError> {
        Ok(None)
    }
    async fn heartbeat_ai_agent(&self, _id: &str, _at: DateTime<Utc>) -> Result<bool, DbError> {
        Ok(false)
    }
    async fn create_insight(&self, i: AiInsightRecord) -> Result<AiInsightRecord, DbError> {
        Ok(i)
    }
    async fn get_insight(&self, _id: &str) -> Result<Option<AiInsightRecord>, DbError> {
        Ok(None)
    }
    async fn apply_insight_action(
        &self,
        _id: &str,
        _a: AiInsightAction,
    ) -> Result<Option<AiInsightRecord>, DbError> {
        Ok(None)
    }
    async fn list_asking_insights(
        &self,
        _p: &str,
        _c: Option<&ou_db_pg::InteractionProps>,
        _l: u32,
    ) -> Result<Vec<AiInsightHighlightRow>, DbError> {
        Ok(Vec::new())
    }
    async fn record_security_case_triage(
        &self,
        _id: &str,
        _p: &str,
        _s: &str,
        _v: Option<&str>,
    ) -> Result<Option<SecurityCaseAiRecord>, DbError> {
        Ok(None)
    }
    async fn get_security_case_ai(
        &self,
        _id: &str,
    ) -> Result<Option<SecurityCaseAiRecord>, DbError> {
        Ok(None)
    }
    async fn add_security_case_evidence(
        &self,
        e: SecurityCaseEvidenceRecord,
    ) -> Result<SecurityCaseEvidenceRecord, DbError> {
        Ok(e)
    }
    async fn list_security_case_evidence(
        &self,
        _id: &str,
    ) -> Result<Vec<SecurityCaseEvidenceRecord>, DbError> {
        Ok(Vec::new())
    }
    async fn take_over_security_case(&self, _id: &str, _u: Option<&str>) -> Result<bool, DbError> {
        Ok(false)
    }
    async fn page_now_security_case(&self, _id: &str, _u: Option<&str>) -> Result<bool, DbError> {
        Ok(false)
    }
    async fn create_security_case_ai_action(
        &self,
        a: SecurityCaseAiActionRecord,
    ) -> Result<SecurityCaseAiActionRecord, DbError> {
        Ok(a)
    }
    async fn decide_security_case_ai_action(
        &self,
        _c: &str,
        _a: &str,
        _d: &str,
        _u: Option<&str>,
    ) -> Result<Option<SecurityCaseAiActionRecord>, DbError> {
        Ok(None)
    }
    async fn list_global_llms(&self) -> Result<Vec<GlobalLlmEntry>, DbError> {
        Ok(Vec::new())
    }
    async fn list_chat_providers(&self, _p: Option<&str>) -> Result<Vec<GlobalLlmEntry>, DbError> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn helpers_debug_redaction_and_default_trait_methods_are_covered() -> TestResult {
    assert_eq!(truncate_chars("hello", 10), "hello");
    assert_eq!(truncate_chars("héllo world", 4), "héll");
    assert_eq!(split_repository(" acme / web "), ("acme", "web"));
    assert_eq!(split_repository(" solo "), ("", "solo"));

    let agent = AiAgentRecord {
        id: "a1".to_string(),
        project_id: None,
        is_global_ai_agent: true,
        source: CodeFixAgentSource::Runner,
        key: "super-secret-key".to_string(),
    };
    assert!(agent.is_global_runner());
    assert_eq!(agent.ai_agent_table_id(), None);
    let dbg = format!("{agent:?}");
    assert!(dbg.contains("[REDACTED]"));
    assert!(!dbg.contains("super-secret-key"));

    let ai_agent = AiAgentRecord {
        source: CodeFixAgentSource::AIAgent,
        ..agent
    };
    assert!(!ai_agent.is_global_runner());
    assert_eq!(ai_agent.ai_agent_table_id(), Some("a1"));

    let repo = CodeFixRepositoryRecord {
        id: "r1".to_string(),
        secret_token: Some("tok-123".to_string()),
        connection_credentials: Some("cred-456".to_string()),
        ..CodeFixRepositoryRecord::default()
    };
    let repo_dbg = format!("{repo:?}");
    assert!(repo_dbg.contains("[REDACTED]"));
    assert!(!repo_dbg.contains("tok-123"));
    assert!(!repo_dbg.contains("cred-456"));

    // apply_tool_action_decision: existing match + append new
    let updated = apply_tool_action_decision(
        Some(json!([{ "approvalId": "ap-1", "status": "Pending" }])),
        "ap-1",
        "Approved",
        Some("restart"),
    );
    assert_eq!(updated[0]["status"], "Approved");
    let appended = apply_tool_action_decision(None, "ap-2", "Denied", Some("scale"));
    assert_eq!(appended[0]["id"], "ap-2");
    assert_eq!(appended[0]["status"], "Denied");

    // Exercise every default method on AiPipelineStore
    let store: Arc<dyn AiPipelineStore> = Arc::new(MinimalPipelineStore);
    assert!(store.local_remediation_handoff("inv").is_none());
    assert!(store.repository_runner_decision("r1").await?.is_none());
    assert!(store.retry_code_fix_run("run1", "timeout").await?.is_none());
    assert!(!store.touch_run_heartbeat("run1", Utc::now()).await?);
    assert!(
        !store
            .reserve_code_agent_tool_call("run1", None, Some(5))
            .await?
    );
    assert!(!store.link_run_to_repository("run1", "r1").await?);
    assert!(store
        .get_telemetry_exception_details("ex1")
        .await?
        .is_none());
    assert!(store
        .active_code_fix_run_of_agent("a1", "p1", None, None)
        .await?
        .is_none());
    assert!(store.list_project_code_repositories("p1").await?.is_empty());
    assert!(store.get_code_repository("r1").await?.is_none());
    assert!(store
        .find_recorded_pull_request("run1", "r1")
        .await?
        .is_none());
    assert!(store.project_github_installation_id("p1").await?.is_none());
    assert!(store.get_runner_for_code_fix("r1").await?.is_none());
    assert!(!store.heartbeat_runner("r1", Utc::now()).await?);
    assert!(store.pg_pool().is_none());
    assert!(store.pg_service().is_none());
    assert!(store.encryption_keys().is_none());
    Ok(())
}
