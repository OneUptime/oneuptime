//! In-memory [`AiPipelineStore`] implementation for unit tests and local
//! backwards-compatible [`crate::pipelines::AiState`] construction.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use parking_lot::RwLock;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::llm::LLMProviderConfig;
use crate::pipelines::{
    CodeFixTaskRecord, ExternalMcpServerEntry, GlobalLlmEntry, InvestigationRecord,
    RemediationHandoff, SecurityCaseAiRecord,
};
use crate::store::pipelines::{
    truncate_chars, AiAgentRecord, AiInsightAction, AiInsightHighlightRow, AiInsightRecord,
    AiPipelineStore, AiRunEventRecord, AiRunRecord, AiRunUpdate, AppendRunEventInput,
    ApprovalDecisionInput, ApprovalDecisionRecord, AutoRemediationDecisionRecord,
    AutoRemediationSuggestionRecord, AutoRemediationSuggestionUpdate, BeginInvestigationInput,
    CodeFixAgentSource, CodeFixExceptionDetails, CodeFixRepositoryRecord,
    CompleteInvestigationInput, ConversationMessageRecord, ConversationRecord,
    CreateConversationMessageInput, PullRequestRecord, SecurityCaseAiActionRecord,
    SecurityCaseEvidenceRecord, UpsertConversationInput, UpsertExternalMcpServerInput,
};

#[derive(Debug, Default)]
struct MemoryPipelineTables {
    conversations: HashMap<String, ConversationRecord>,
    messages: HashMap<String, ConversationMessageRecord>,
    runs: HashMap<String, AiRunRecord>,
    cancelled_runs: HashSet<String>,
    run_events: HashMap<String, Vec<AiRunEventRecord>>,
    approvals: HashMap<String, String>,
    investigations: HashMap<String, InvestigationRecord>,
    handoffs: HashMap<String, Arc<RemediationHandoff>>,
    remediation_suggestions: HashMap<String, AutoRemediationSuggestionRecord>,
    remediation_decisions: HashMap<String, AutoRemediationDecisionRecord>,
    code_fix_tasks: HashMap<String, CodeFixTaskRecord>,
    code_fix_order: Vec<String>,
    pull_requests: HashMap<String, PullRequestRecord>,
    /// Each project's GitHub App installation (`Project.gitHubAppInstallationId`).
    project_github_installations: HashMap<String, String>,
    ai_agents: HashMap<String, AiAgentRecord>,
    runners: HashMap<String, AiAgentRecord>,
    agent_heartbeats: HashMap<String, DateTime<Utc>>,
    exceptions: HashMap<String, CodeFixExceptionDetails>,
    code_repositories: HashMap<String, CodeFixRepositoryRecord>,
    insights: HashMap<String, AiInsightRecord>,
    security_cases: HashMap<String, SecurityCaseAiRecord>,
    security_case_evidence: HashMap<String, Vec<SecurityCaseEvidenceRecord>>,
    security_case_actions: HashMap<String, SecurityCaseAiActionRecord>,
    global_llms: Vec<GlobalLlmEntry>,
    external_mcp_servers: HashMap<String, (Option<String>, ExternalMcpServerEntry)>,
}

/// In-memory persistence backend for `ou_ai::pipelines` (default for tests).
#[derive(Debug, Default)]
pub struct InMemoryAiPipelinesStore {
    tables: RwLock<MemoryPipelineTables>,
}

impl InMemoryAiPipelinesStore {
    /// Creates an empty in-memory pipeline store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an in-memory pipeline store pre-seeded with a default global LLM entry.
    pub fn with_default_global_llm(default_provider: &LLMProviderConfig) -> Self {
        let store = Self::new();
        store.tables.write().global_llms.push(GlobalLlmEntry {
            id: "global-default-llm".to_string(),
            name: "OneUptime Default LLM".to_string(),
            llm_type: default_provider.llm_type,
            model_name: default_provider.effective_model(),
            is_default: true,
        });
        store
    }

    /// Adds a global LLM entry to the in-memory catalog.
    pub fn add_global_llm(&self, entry: GlobalLlmEntry) {
        self.tables.write().global_llms.push(entry);
    }

    /// Registers an AI agent credential record for constant-time key verification.
    pub fn register_ai_agent(&self, agent: AiAgentRecord) {
        self.tables
            .write()
            .ai_agents
            .insert(agent.id.clone(), agent);
    }

    /// Registers a code-fix-eligible Runner credential record for tests.
    pub fn register_runner(&self, mut runner: AiAgentRecord) {
        runner.source = CodeFixAgentSource::Runner;
        self.tables
            .write()
            .runners
            .insert(runner.id.clone(), runner);
    }

    /// Seeds a telemetry exception record for `/api/ai-agent-data/get-exception-details`.
    pub fn seed_exception(&self, exception: CodeFixExceptionDetails) {
        self.tables
            .write()
            .exceptions
            .insert(exception.id.clone(), exception);
    }

    /// Seeds a connected code repository record for `/api/ai-agent-data/*`.
    pub fn seed_code_repository(&self, repo: CodeFixRepositoryRecord) {
        self.tables
            .write()
            .code_repositories
            .insert(repo.id.clone(), repo);
    }

    /// Binds the project to a GitHub App installation (`Project.gitHubAppInstallationId`).
    pub fn bind_project_github_installation(&self, project_id: &str, installation_id: &str) {
        self.tables
            .write()
            .project_github_installations
            .insert(project_id.to_string(), installation_id.to_string());
    }

    /// Every pull request recorded (`"AIAgentTaskPullRequest"`), oldest first.
    pub fn recorded_pull_requests(&self) -> Vec<PullRequestRecord> {
        let mut recorded: Vec<PullRequestRecord> =
            self.tables.read().pull_requests.values().cloned().collect();
        recorded.sort_by_key(|pr| pr.created_at);
        recorded
    }

    /// Returns the last recorded approval decision for `approval_id`, if any.
    pub fn approval_decision(&self, approval_id: &str) -> Option<String> {
        self.tables.read().approvals.get(approval_id).cloned()
    }

    /// Returns the last heartbeat timestamp recorded for `ai_agent_id`, if any.
    pub fn agent_last_alive(&self, ai_agent_id: &str) -> Option<DateTime<Utc>> {
        self.tables
            .read()
            .agent_heartbeats
            .get(ai_agent_id)
            .copied()
    }
}

fn is_active_investigation_status(status: &str) -> bool {
    matches!(status, "Queued" | "Running")
}

fn is_pending_code_fix_status(status: &str) -> bool {
    matches!(status, "Scheduled" | "Queued")
}

#[async_trait]
impl AiPipelineStore for InMemoryAiPipelinesStore {
    async fn upsert_conversation(
        &self,
        input: UpsertConversationInput,
    ) -> Result<ConversationRecord, DbError> {
        let now = Utc::now();
        let mut tables = self.tables.write();
        let entry = tables
            .conversations
            .entry(input.conversation_id.clone())
            .and_modify(|existing| {
                if existing.title.is_none() {
                    existing.title = input.title.as_deref().map(|t| truncate_chars(t, 100));
                }
                existing.last_message_at = input.last_message_at.or(Some(now));
                if input.llm_provider_id.is_some() {
                    existing.llm_provider_id = input.llm_provider_id.clone();
                }
                if input.permission_mode.is_some() {
                    existing.permission_mode = input.permission_mode.clone();
                }
                if input.page_context.is_some() {
                    existing.page_context = input.page_context.clone();
                }
                existing.updated_at = now;
            })
            .or_insert_with(|| ConversationRecord {
                conversation_id: input.conversation_id,
                project_id: input.project_id,
                title: input.title.as_deref().map(|t| truncate_chars(t, 100)),
                last_message_at: input.last_message_at.or(Some(now)),
                created_by_user_id: input.created_by_user_id,
                llm_provider_id: input.llm_provider_id,
                permission_mode: input.permission_mode,
                page_context: input.page_context,
                incident_id: input.incident_id,
                alert_id: input.alert_id,
                last_run_id: None,
                last_answer: None,
                messages: Vec::new(),
                created_at: now,
                updated_at: now,
            });
        Ok(entry.clone())
    }

    async fn create_conversation_message(
        &self,
        input: CreateConversationMessageInput,
    ) -> Result<ConversationMessageRecord, DbError> {
        let now = Utc::now();
        let id = input.id.unwrap_or_else(|| Uuid::new_v4().to_string());
        let status = if input.status.is_empty() {
            "Completed".to_string()
        } else {
            input.status
        };
        let msg = ConversationMessageRecord {
            id: id.clone(),
            project_id: input.project_id,
            conversation_id: input.conversation_id.clone(),
            user_id: input.user_id,
            role: input.role,
            content_in_markdown: input.content_in_markdown,
            status,
            ai_run_id: input.ai_run_id,
            citations: input.citations,
            error_message: input
                .error_message
                .as_deref()
                .map(|e| truncate_chars(e, 500)),
            widgets: input.widgets,
            tool_actions: input.tool_actions,
            user_feedback: input
                .user_feedback
                .as_deref()
                .map(|f| truncate_chars(f, 100)),
            created_at: now,
        };
        let mut tables = self.tables.write();
        tables.messages.insert(id, msg.clone());
        if let Some(conv) = tables.conversations.get_mut(&input.conversation_id) {
            conv.last_message_at = Some(now);
            conv.updated_at = now;
            if msg.ai_run_id.is_some() {
                conv.last_run_id = msg.ai_run_id.clone();
            }
            if msg.role.eq_ignore_ascii_case("assistant") && msg.content_in_markdown.is_some() {
                conv.last_answer = msg.content_in_markdown.clone();
            }
            conv.messages.push(msg.clone());
        }
        Ok(msg)
    }

    async fn get_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<Option<ConversationRecord>, DbError> {
        let tables = self.tables.read();
        let Some(mut conv) = tables.conversations.get(conversation_id).cloned() else {
            return Ok(None);
        };
        let mut msgs: Vec<ConversationMessageRecord> = tables
            .messages
            .values()
            .filter(|m| m.conversation_id == conversation_id)
            .cloned()
            .collect();
        msgs.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        conv.messages = msgs;
        Ok(Some(conv))
    }

    async fn get_conversation_message(
        &self,
        message_id: &str,
    ) -> Result<Option<ConversationMessageRecord>, DbError> {
        Ok(self.tables.read().messages.get(message_id).cloned())
    }

    async fn rename_conversation(
        &self,
        conversation_id: &str,
        title: &str,
    ) -> Result<bool, DbError> {
        let mut tables = self.tables.write();
        let Some(conv) = tables.conversations.get_mut(conversation_id) else {
            return Ok(false);
        };
        conv.title = Some(truncate_chars(title, 100));
        conv.updated_at = Utc::now();
        Ok(true)
    }

    async fn record_message_feedback(
        &self,
        message_id: &str,
        feedback: &str,
    ) -> Result<bool, DbError> {
        let mut tables = self.tables.write();
        let Some(msg) = tables.messages.get_mut(message_id) else {
            return Ok(false);
        };
        let truncated = truncate_chars(feedback, 100);
        msg.user_feedback = Some(truncated.clone());
        let conv_id = msg.conversation_id.clone();
        if let Some(conv) = tables.conversations.get_mut(&conv_id) {
            if let Some(cm) = conv.messages.iter_mut().find(|m| m.id == message_id) {
                cm.user_feedback = Some(truncated);
            }
        }
        Ok(true)
    }

    async fn create_run(&self, run: AiRunRecord) -> Result<AiRunRecord, DbError> {
        self.tables.write().runs.insert(run.id.clone(), run.clone());
        Ok(run)
    }

    async fn get_run(&self, run_id: &str) -> Result<Option<AiRunRecord>, DbError> {
        Ok(self.tables.read().runs.get(run_id).cloned())
    }

    async fn update_run(
        &self,
        run_id: &str,
        update: AiRunUpdate,
    ) -> Result<Option<AiRunRecord>, DbError> {
        let mut tables = self.tables.write();
        let Some(run) = tables.runs.get_mut(run_id) else {
            return Ok(None);
        };
        if let Some(status) = update.status {
            run.status = status;
        }
        if let Some(started_at) = update.started_at {
            run.started_at = Some(started_at);
        }
        if let Some(completed_at) = update.completed_at {
            run.completed_at = Some(completed_at);
        }
        if let Some(last_heartbeat_at) = update.last_heartbeat_at {
            run.last_heartbeat_at = Some(last_heartbeat_at);
        }
        if let Some(n) = update.llm_call_count {
            run.llm_call_count = n;
        }
        if let Some(n) = update.tool_call_count {
            run.tool_call_count = n;
        }
        if let Some(n) = update.total_tokens {
            run.total_tokens = n;
        }
        if let Some(n) = update.total_cost_in_usd_cents {
            run.total_cost_in_usd_cents = n;
        }
        if let Some(err) = update.error_message {
            run.error_message = Some(truncate_chars(&err, 500));
        }
        if let Some(paused) = update.paused_state {
            run.paused_state = Some(paused);
        }
        if let Some(tldr) = update.analysis_tldr {
            run.analysis_tldr = Some(truncate_chars(&tldr, 500));
        }
        if let Some(outcome) = update.task_outcome {
            run.task_outcome = Some(outcome);
        }
        if let Some(grade) = update.auto_grade {
            run.auto_grade = Some(truncate_chars(&grade, 100));
        }
        if let Some(grade_at) = update.auto_grade_at {
            run.auto_grade_at = Some(grade_at);
        }
        if let Some(needs) = update.needs_user_input {
            run.needs_user_input = needs;
        }
        if let Some(agent_id) = update.ai_agent_id {
            run.ai_agent_id = Some(agent_id);
        }
        if let Some(attempts) = update.attempt_count {
            run.attempt_count = attempts;
        }
        run.updated_at = Utc::now();
        Ok(Some(run.clone()))
    }

    async fn cancel_run(&self, run_id: &str) -> Result<bool, DbError> {
        let now = Utc::now();
        let mut tables = self.tables.write();
        tables.cancelled_runs.insert(run_id.to_string());
        let existed = if let Some(run) = tables.runs.get_mut(run_id) {
            run.status = "Cancelled".to_string();
            run.completed_at = Some(now);
            run.updated_at = now;
            true
        } else {
            false
        };
        if let Some(inv) = tables.investigations.get_mut(run_id) {
            inv.status = "Cancelled".to_string();
        }
        for msg in tables.messages.values_mut() {
            if msg.ai_run_id.as_deref() == Some(run_id)
                && matches!(
                    msg.status.as_str(),
                    "Pending" | "InProgress" | "WaitingForApproval"
                )
            {
                msg.status = "Cancelled".to_string();
            }
        }
        Ok(existed)
    }

    async fn is_run_cancelled(&self, run_id: &str) -> Result<bool, DbError> {
        let tables = self.tables.read();
        Ok(tables.cancelled_runs.contains(run_id)
            || tables
                .runs
                .get(run_id)
                .is_some_and(|r| r.status == "Cancelled"))
    }

    async fn append_run_event(
        &self,
        event: AppendRunEventInput,
    ) -> Result<AiRunEventRecord, DbError> {
        let mut tables = self.tables.write();
        let list = tables
            .run_events
            .entry(event.ai_run_id.clone())
            .or_default();
        let seq = event.sequence.unwrap_or_else(|| {
            list.iter()
                .map(|e| e.sequence)
                .max()
                .map_or(0, |m| m.saturating_add(1))
        });
        let record = AiRunEventRecord {
            id: event.id.unwrap_or_else(|| Uuid::new_v4().to_string()),
            project_id: event.project_id,
            ai_run_id: event.ai_run_id,
            user_id: event.user_id,
            sequence: seq,
            event_type: event.event_type,
            tool_name: event.tool_name,
            tool_arguments: event.tool_arguments,
            result_summary: event.result_summary,
            citation_id: event.citation_id,
            content_payload: event.content_payload,
            created_at: Utc::now(),
        };
        list.push(record.clone());
        Ok(record)
    }

    async fn list_run_events(&self, run_id: &str) -> Result<Vec<AiRunEventRecord>, DbError> {
        let tables = self.tables.read();
        let mut events = tables.run_events.get(run_id).cloned().unwrap_or_default();
        events.sort_by(|a, b| {
            a.sequence
                .cmp(&b.sequence)
                .then_with(|| a.created_at.cmp(&b.created_at))
        });
        Ok(events)
    }

    async fn record_approval_decision(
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
        let mut tables = self.tables.write();
        let scoped_project_id = input
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let mut resolved_run_id = input.ai_run_id.clone();
        let mut resolved_project_id = scoped_project_id;

        if let Some(ref run_id) = resolved_run_id {
            if let Some(run) = tables.runs.get(run_id) {
                if let Some(ref pid) = resolved_project_id {
                    if !run.project_id.eq_ignore_ascii_case(pid) {
                        return Err(DbError::Forbidden(
                            "You are not authorized to access this project's data.".to_string(),
                        ));
                    }
                } else {
                    resolved_project_id = Some(run.project_id.clone());
                }
            }
        }

        let target_msg_id = if let Some(ref msg_id) = input.message_id {
            if let Some(msg) = tables.messages.get(msg_id) {
                if let Some(ref pid) = resolved_project_id {
                    if !msg.project_id.eq_ignore_ascii_case(pid) {
                        return Err(DbError::Forbidden(
                            "You are not authorized to access this project's data.".to_string(),
                        ));
                    }
                } else {
                    resolved_project_id = Some(msg.project_id.clone());
                }
                if resolved_run_id.is_none() {
                    if let Some(ref mrun_id) = msg.ai_run_id {
                        if let Some(run) = tables.runs.get(mrun_id) {
                            if let Some(ref pid) = resolved_project_id {
                                if !run.project_id.eq_ignore_ascii_case(pid) {
                                    return Err(DbError::Forbidden(
                                        "You are not authorized to access this project's data."
                                            .to_string(),
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            Some(msg_id.clone())
        } else {
            resolved_run_id.as_ref().and_then(|run_id| {
                tables
                    .messages
                    .values()
                    .find(|m| {
                        m.ai_run_id.as_deref() == Some(run_id.as_str())
                            && resolved_project_id
                                .as_deref()
                                .is_none_or(|pid| m.project_id.eq_ignore_ascii_case(pid))
                    })
                    .map(|m| m.id.clone())
            })
        };

        tables
            .approvals
            .insert(input.approval_id.clone(), input.decision.clone());

        let mut message_updated = false;
        if let Some(msg_id) = target_msg_id {
            if let Some(msg) = tables.messages.get_mut(&msg_id) {
                if resolved_project_id
                    .as_deref()
                    .is_none_or(|pid| msg.project_id.eq_ignore_ascii_case(pid))
                {
                    if resolved_run_id.is_none() {
                        resolved_run_id = msg.ai_run_id.clone();
                    }
                    if resolved_project_id.is_none() {
                        resolved_project_id = Some(msg.project_id.clone());
                    }
                    let updated = apply_tool_action_decision(
                        msg.tool_actions.take(),
                        &input.approval_id,
                        tool_status,
                        input.tool_name.as_deref(),
                    );
                    msg.tool_actions = Some(updated);
                    message_updated = true;
                }
            }
        }

        let event_id = if let Some(run_id) = resolved_run_id {
            let proj_id = resolved_project_id
                .or_else(|| tables.runs.get(&run_id).map(|r| r.project_id.clone()))
                .unwrap_or_default();
            let list = tables.run_events.entry(run_id.clone()).or_default();
            let seq = list
                .iter()
                .map(|e| e.sequence)
                .max()
                .map_or(0, |m| m.saturating_add(1));
            let eid = Uuid::new_v4().to_string();
            list.push(AiRunEventRecord {
                id: eid.clone(),
                project_id: proj_id,
                ai_run_id: run_id,
                user_id: input.user_id,
                sequence: seq,
                event_type: event_type.to_string(),
                tool_name: input.tool_name,
                tool_arguments: None,
                result_summary: Some(json!({
                    "approvalId": input.approval_id,
                    "decision": input.decision,
                })),
                citation_id: None,
                content_payload: None,
                created_at: Utc::now(),
            });
            Some(eid)
        } else {
            None
        };

        Ok(ApprovalDecisionRecord {
            approval_id: input.approval_id,
            decision: input.decision,
            event_type: event_type.to_string(),
            event_id,
            message_updated,
        })
    }

    async fn has_active_investigation(
        &self,
        subject_kind: &str,
        subject_id: &str,
    ) -> Result<bool, DbError> {
        let tables = self.tables.read();
        let active_run = tables.runs.values().any(|r| {
            r.run_type == "Investigation"
                && is_active_investigation_status(&r.status)
                && match subject_kind {
                    "incident" => r.triggered_by_incident_id.as_deref() == Some(subject_id),
                    "alert" => r.triggered_by_alert_id.as_deref() == Some(subject_id),
                    _ => false,
                }
        });
        let active_inv = tables.investigations.values().any(|i| {
            i.subject_kind == subject_kind
                && i.subject_id == subject_id
                && is_active_investigation_status(&i.status)
        });
        Ok(active_run || active_inv)
    }

    async fn try_begin_investigation(
        &self,
        input: BeginInvestigationInput,
    ) -> Result<Option<AiRunRecord>, DbError> {
        let mut tables = self.tables.write();
        let already_active = tables.runs.values().any(|r| {
            r.run_type == "Investigation"
                && is_active_investigation_status(&r.status)
                && match input.subject_kind.as_str() {
                    "incident" => r.triggered_by_incident_id.as_deref() == Some(&input.subject_id),
                    "alert" => r.triggered_by_alert_id.as_deref() == Some(&input.subject_id),
                    _ => false,
                }
        }) || tables.investigations.values().any(|i| {
            i.subject_kind == input.subject_kind
                && i.subject_id == input.subject_id
                && is_active_investigation_status(&i.status)
        });
        if already_active {
            return Ok(None);
        }
        let id = input.id.unwrap_or_else(|| Uuid::new_v4().to_string());
        let now = Utc::now();
        let mut run = AiRunRecord::new(id.clone(), input.project_id, "Investigation", "Running");
        run.started_at = Some(now);
        run.title = input.title;
        if input.subject_kind == "incident" {
            run.triggered_by_incident_id = Some(input.subject_id);
        } else if input.subject_kind == "alert" {
            run.triggered_by_alert_id = Some(input.subject_id);
        }
        tables.runs.insert(id, run.clone());
        Ok(Some(run))
    }

    async fn complete_investigation(
        &self,
        investigation_id: &str,
        input: CompleteInvestigationInput,
    ) -> Result<Option<InvestigationRecord>, DbError> {
        let now = Utc::now();
        let mut tables = self.tables.write();
        let Some(run) = tables.runs.get_mut(investigation_id) else {
            return Ok(None);
        };
        run.status = "Completed".to_string();
        run.completed_at = Some(now);
        run.updated_at = now;
        run.analysis_tldr = input.tldr.as_ref().map(|t| truncate_chars(&t.summary, 500));
        run.task_outcome = Some(json!({
            "analysis": input.analysis,
            "confidence": input.confidence,
            "tldr": input.tldr,
        }));
        let (subject_kind, subject_id) = if let Some(iid) = &run.triggered_by_incident_id {
            ("incident".to_string(), iid.clone())
        } else if let Some(aid) = &run.triggered_by_alert_id {
            ("alert".to_string(), aid.clone())
        } else {
            ("unknown".to_string(), String::new())
        };
        let project_id = run.project_id.clone();
        let created_at = run.created_at;

        let events = tables
            .run_events
            .entry(investigation_id.to_string())
            .or_default();
        let mut seq = events
            .iter()
            .map(|e| e.sequence)
            .max()
            .map_or(0, |m| m.saturating_add(1));
        for item in &input.evidence {
            events.push(AiRunEventRecord {
                id: Uuid::new_v4().to_string(),
                project_id: project_id.clone(),
                ai_run_id: investigation_id.to_string(),
                user_id: None,
                sequence: seq,
                event_type: "Evidence".to_string(),
                tool_name: None,
                tool_arguments: None,
                result_summary: Some(item.clone()),
                citation_id: None,
                content_payload: Some(item.clone()),
                created_at: now,
            });
            seq = seq.saturating_add(1);
        }

        let rec = InvestigationRecord {
            id: investigation_id.to_string(),
            project_id,
            subject_kind,
            subject_id,
            status: "Completed".to_string(),
            analysis: input.analysis,
            confidence: input.confidence,
            tldr: input.tldr,
            evidence: input.evidence,
            verdict: None,
            created_at,
        };
        tables
            .investigations
            .insert(investigation_id.to_string(), rec.clone());
        Ok(Some(rec))
    }

    async fn fail_investigation(
        &self,
        investigation_id: &str,
        error_message: &str,
    ) -> Result<bool, DbError> {
        let now = Utc::now();
        let mut tables = self.tables.write();
        let Some(run) = tables.runs.get_mut(investigation_id) else {
            return Ok(false);
        };
        run.status = "Error".to_string();
        run.completed_at = Some(now);
        run.error_message = Some(truncate_chars(error_message, 500));
        run.updated_at = now;
        if let Some(inv) = tables.investigations.get_mut(investigation_id) {
            inv.status = "Error".to_string();
        }
        Ok(true)
    }

    async fn create_investigation(
        &self,
        record: InvestigationRecord,
    ) -> Result<InvestigationRecord, DbError> {
        let mut tables = self.tables.write();
        let mut run = AiRunRecord::new(
            record.id.clone(),
            record.project_id.clone(),
            "Investigation",
            record.status.clone(),
        );
        run.created_at = record.created_at;
        if record.subject_kind == "incident" {
            run.triggered_by_incident_id = Some(record.subject_id.clone());
        } else if record.subject_kind == "alert" {
            run.triggered_by_alert_id = Some(record.subject_id.clone());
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
        tables.runs.insert(record.id.clone(), run);
        let events = tables.run_events.entry(record.id.clone()).or_default();
        for (idx, item) in record.evidence.iter().enumerate() {
            events.push(AiRunEventRecord {
                id: Uuid::new_v4().to_string(),
                project_id: record.project_id.clone(),
                ai_run_id: record.id.clone(),
                user_id: None,
                sequence: i32::try_from(idx).unwrap_or(i32::MAX),
                event_type: "Evidence".to_string(),
                tool_name: None,
                tool_arguments: None,
                result_summary: Some(item.clone()),
                citation_id: None,
                content_payload: Some(item.clone()),
                created_at: record.created_at,
            });
        }
        tables
            .investigations
            .insert(record.id.clone(), record.clone());
        Ok(record)
    }

    async fn get_investigation(
        &self,
        investigation_id: &str,
    ) -> Result<Option<InvestigationRecord>, DbError> {
        Ok(self
            .tables
            .read()
            .investigations
            .get(investigation_id)
            .cloned())
    }

    async fn find_investigation_by_subject(
        &self,
        subject_kind: &str,
        subject_id: &str,
    ) -> Result<Option<InvestigationRecord>, DbError> {
        let tables = self.tables.read();
        let found = tables
            .investigations
            .values()
            .filter(|i| i.subject_kind == subject_kind && i.subject_id == subject_id)
            .max_by_key(|i| i.created_at)
            .cloned();
        Ok(found)
    }

    async fn append_investigation_evidence(
        &self,
        investigation_id: &str,
        project_id: &str,
        evidence: Value,
    ) -> Result<AiRunEventRecord, DbError> {
        let mut tables = self.tables.write();
        if let Some(inv) = tables.investigations.get_mut(investigation_id) {
            inv.evidence.push(evidence.clone());
        }
        let events = tables
            .run_events
            .entry(investigation_id.to_string())
            .or_default();
        let seq = events
            .iter()
            .map(|e| e.sequence)
            .max()
            .map_or(0, |m| m.saturating_add(1));
        let rec = AiRunEventRecord {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.to_string(),
            ai_run_id: investigation_id.to_string(),
            user_id: None,
            sequence: seq,
            event_type: "Evidence".to_string(),
            tool_name: None,
            tool_arguments: None,
            result_summary: Some(evidence.clone()),
            citation_id: None,
            content_payload: Some(evidence),
            created_at: Utc::now(),
        };
        events.push(rec.clone());
        Ok(rec)
    }

    async fn list_investigation_evidence(
        &self,
        investigation_id: &str,
    ) -> Result<Option<Vec<Value>>, DbError> {
        let tables = self.tables.read();
        Ok(tables
            .investigations
            .get(investigation_id)
            .map(|inv| inv.evidence.clone()))
    }

    async fn record_investigation_verdict(
        &self,
        investigation_id: &str,
        verdict: &str,
        user_id: Option<&str>,
    ) -> Result<bool, DbError> {
        let now = Utc::now();
        let mut tables = self.tables.write();
        let Some(inv) = tables.investigations.get_mut(investigation_id) else {
            return Ok(false);
        };
        inv.verdict = Some(verdict.to_string());
        if let Some(run) = tables.runs.get_mut(investigation_id) {
            run.human_verdict = Some(verdict.to_string());
            run.human_verdict_at = Some(now);
            run.human_verdict_by_user_id = user_id.map(ToString::to_string);
            run.updated_at = now;
        }
        Ok(true)
    }

    async fn create_remediation_suggestion(
        &self,
        suggestion: AutoRemediationSuggestionRecord,
    ) -> Result<AutoRemediationSuggestionRecord, DbError> {
        self.tables
            .write()
            .remediation_suggestions
            .insert(suggestion.id.clone(), suggestion.clone());
        Ok(suggestion)
    }

    async fn upsert_remediation_suggestion(
        &self,
        suggestion: AutoRemediationSuggestionRecord,
    ) -> Result<AutoRemediationSuggestionRecord, DbError> {
        self.tables
            .write()
            .remediation_suggestions
            .insert(suggestion.id.clone(), suggestion.clone());
        Ok(suggestion)
    }

    async fn get_remediation_suggestion(
        &self,
        suggestion_id: &str,
    ) -> Result<Option<AutoRemediationSuggestionRecord>, DbError> {
        Ok(self
            .tables
            .read()
            .remediation_suggestions
            .get(suggestion_id)
            .cloned())
    }

    async fn update_remediation_suggestion(
        &self,
        suggestion_id: &str,
        update: AutoRemediationSuggestionUpdate,
    ) -> Result<Option<AutoRemediationSuggestionRecord>, DbError> {
        let mut tables = self.tables.write();
        let Some(rec) = tables.remediation_suggestions.get_mut(suggestion_id) else {
            return Ok(None);
        };
        if let Some(status) = update.status {
            rec.status = status;
        }
        if let Some(rationale) = update.rationale_markdown {
            rec.rationale_markdown = Some(rationale);
        }
        if let Some(cmd) = update.command_plan {
            rec.command_plan = Some(cmd);
        }
        if let Some(mcp) = update.mcp_tool_call_plan {
            rec.mcp_tool_call_plan = Some(mcp);
        }
        if let Some(u) = update.approved_by_user_id {
            rec.approved_by_user_id = Some(u);
        }
        if let Some(at) = update.approved_at {
            rec.approved_at = Some(at);
        }
        if let Some(u) = update.dismissed_by_user_id {
            rec.dismissed_by_user_id = Some(u);
        }
        if let Some(at) = update.dismissed_at {
            rec.dismissed_at = Some(at);
        }
        if let Some(rb) = update.saved_as_runbook_id {
            rec.saved_as_runbook_id = Some(rb);
        }
        rec.updated_at = Utc::now();
        Ok(Some(rec.clone()))
    }

    async fn create_remediation_decision(
        &self,
        decision: AutoRemediationDecisionRecord,
    ) -> Result<AutoRemediationDecisionRecord, DbError> {
        self.tables
            .write()
            .remediation_decisions
            .insert(decision.id.clone(), decision.clone());
        Ok(decision)
    }

    async fn get_remediation_decision(
        &self,
        decision_id: &str,
    ) -> Result<Option<AutoRemediationDecisionRecord>, DbError> {
        Ok(self
            .tables
            .read()
            .remediation_decisions
            .get(decision_id)
            .cloned())
    }

    async fn find_latest_remediation_decision_for_subject(
        &self,
        subject_kind: &str,
        subject_id: &str,
    ) -> Result<Option<AutoRemediationDecisionRecord>, DbError> {
        let tables = self.tables.read();
        let found = tables
            .remediation_decisions
            .values()
            .filter(|d| match subject_kind {
                "incident" => d.incident_id.as_deref() == Some(subject_id),
                "alert" => d.alert_id.as_deref() == Some(subject_id),
                _ => false,
            })
            .max_by_key(|d| d.created_at)
            .cloned();
        Ok(found)
    }

    async fn update_remediation_decision(
        &self,
        decision_id: &str,
        stage: &str,
        entries: Option<Value>,
    ) -> Result<Option<AutoRemediationDecisionRecord>, DbError> {
        let mut tables = self.tables.write();
        let Some(rec) = tables.remediation_decisions.get_mut(decision_id) else {
            return Ok(None);
        };
        rec.stage = stage.to_string();
        if let Some(e) = entries {
            rec.entries = Some(e);
        }
        rec.updated_at = Utc::now();
        Ok(Some(rec.clone()))
    }

    async fn try_settle_remediation_decision(
        &self,
        decision_id: &str,
        project_id: &str,
        entries: Option<Value>,
    ) -> Result<bool, DbError> {
        let mut tables = self.tables.write();
        let Some(rec) = tables.remediation_decisions.get_mut(decision_id) else {
            return Ok(false);
        };
        if !rec.project_id.eq_ignore_ascii_case(project_id) {
            return Ok(false);
        }
        if rec.stage != "WaitingForInvestigation" {
            return Ok(false);
        }
        rec.stage = "Evaluated".to_string();
        if let Some(e) = entries {
            rec.entries = Some(e);
        }
        rec.updated_at = Utc::now();
        Ok(true)
    }

    fn local_remediation_handoff(&self, investigation_id: &str) -> Option<Arc<RemediationHandoff>> {
        let mut tables = self.tables.write();
        Some(Arc::clone(
            tables
                .handoffs
                .entry(investigation_id.to_string())
                .or_insert_with(|| Arc::new(RemediationHandoff::new())),
        ))
    }

    async fn create_code_fix_task(
        &self,
        task: CodeFixTaskRecord,
    ) -> Result<CodeFixTaskRecord, DbError> {
        let mut tables = self.tables.write();
        if !tables.code_fix_tasks.contains_key(&task.id) {
            tables.code_fix_order.push(task.id.clone());
        }
        tables.code_fix_tasks.insert(task.id.clone(), task.clone());
        let mut run = AiRunRecord::new(
            task.id.clone(),
            task.project_id.clone(),
            "CodeFix",
            task.status.clone(),
        );
        run.code_fix_task_type = Some(task.task_type.clone());
        if let Some(src) = &task.source_id {
            if task.task_type == "FixException" {
                run.triggered_by_telemetry_exception_id = Some(src.clone());
            } else {
                run.triggered_by_incident_id = Some(src.clone());
            }
            run.task_context = Some(json!({ "sourceId": src }));
        }
        tables.runs.insert(task.id.clone(), run);
        Ok(task)
    }

    async fn get_code_fix_task(&self, task_id: &str) -> Result<Option<CodeFixTaskRecord>, DbError> {
        Ok(self.tables.read().code_fix_tasks.get(task_id).cloned())
    }

    async fn find_code_fix_task_by_source_id(
        &self,
        source_id: &str,
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        let tables = self.tables.read();
        let found = tables
            .code_fix_order
            .iter()
            .rev()
            .filter_map(|id| tables.code_fix_tasks.get(id))
            .find(|t| t.source_id.as_deref() == Some(source_id))
            .cloned();
        Ok(found)
    }

    async fn get_pending_code_fix_task(
        &self,
        project_id: Option<&str>,
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        let tables = self.tables.read();
        let found = tables
            .code_fix_order
            .iter()
            .filter_map(|id| tables.code_fix_tasks.get(id))
            .find(|t| {
                is_pending_code_fix_status(&t.status)
                    && project_id.is_none_or(|pid| t.project_id == pid)
            })
            .cloned();
        Ok(found)
    }

    async fn count_pending_code_fix_tasks(
        &self,
        project_id: Option<&str>,
        supported_task_types: Option<&[String]>,
    ) -> Result<u64, DbError> {
        let tables = self.tables.read();
        let count = tables
            .code_fix_order
            .iter()
            .filter_map(|id| tables.code_fix_tasks.get(id))
            .filter(|t| {
                is_pending_code_fix_status(&t.status)
                    && project_id.is_none_or(|pid| t.project_id == pid)
                    && supported_task_types
                        .filter(|types| !types.is_empty())
                        .is_none_or(|types| {
                            types
                                .iter()
                                .any(|allowed| allowed.eq_ignore_ascii_case(&t.task_type))
                        })
            })
            .count();
        Ok(u64::try_from(count).unwrap_or(u64::MAX))
    }

    async fn claim_next_pending_code_fix_task(
        &self,
        project_id: Option<&str>,
        ai_agent_id: Option<&str>,
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        self.claim_next_pending_code_fix_task_filtered(project_id, ai_agent_id, None)
            .await
    }

    async fn claim_next_pending_code_fix_task_filtered(
        &self,
        project_id: Option<&str>,
        ai_agent_id: Option<&str>,
        supported_task_types: Option<&[String]>,
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        let mut tables = self.tables.write();
        let next_id = tables
            .code_fix_order
            .iter()
            .find(|id| {
                tables.code_fix_tasks.get(*id).is_some_and(|t| {
                    is_pending_code_fix_status(&t.status)
                        && project_id.is_none_or(|pid| t.project_id == pid)
                        && supported_task_types
                            .filter(|types| !types.is_empty())
                            .is_none_or(|types| {
                                types
                                    .iter()
                                    .any(|allowed| allowed.eq_ignore_ascii_case(&t.task_type))
                            })
                })
            })
            .cloned();
        let Some(task_id) = next_id else {
            return Ok(None);
        };
        let claimed = if let Some(task) = tables.code_fix_tasks.get_mut(&task_id) {
            task.status = "Running".to_string();
            Some(task.clone())
        } else {
            None
        };
        if let Some(run) = tables.runs.get_mut(&task_id) {
            run.status = "Running".to_string();
            run.started_at = Some(Utc::now());
            run.last_heartbeat_at = Some(Utc::now());
            run.attempt_count = run.attempt_count.saturating_add(1);
            if let Some(agent_id) = ai_agent_id {
                run.ai_agent_id = Some(agent_id.to_string());
            }
            run.updated_at = Utc::now();
        }
        Ok(claimed)
    }

    async fn update_code_fix_task_status(
        &self,
        task_id: &str,
        status: &str,
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        self.update_code_fix_task_outcome(task_id, status, None, &[])
            .await
    }

    async fn update_code_fix_task_outcome(
        &self,
        task_id: &str,
        status: &str,
        status_message: Option<&str>,
        pull_request_urls: &[String],
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        let mut tables = self.tables.write();
        let Some(task) = tables.code_fix_tasks.get_mut(task_id) else {
            return Ok(None);
        };
        let effective_run_status = if status.eq_ignore_ascii_case("InProgress") {
            "Running"
        } else {
            status
        };
        task.status = status.to_string();
        if let Some(first_url) = pull_request_urls.first() {
            task.pull_request_url = Some(first_url.clone());
        }
        let cloned = task.clone();
        if let Some(run) = tables.runs.get_mut(task_id) {
            run.status = effective_run_status.to_string();
            let now = Utc::now();
            run.last_heartbeat_at = Some(now);
            if matches!(
                effective_run_status,
                "Completed" | "NoFixFound" | "Error" | "Failed" | "Cancelled"
            ) {
                run.completed_at = Some(now);
            }
            if let Some(msg) = status_message.filter(|m| !m.trim().is_empty()) {
                if matches!(effective_run_status, "Error" | "Failed") {
                    run.error_message = Some(truncate_chars(msg, 500));
                }
                let mut outcome = run
                    .task_outcome
                    .clone()
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default();
                outcome.insert("statusMessage".to_string(), json!(msg));
                if !pull_request_urls.is_empty() {
                    outcome.insert("pullRequestUrls".to_string(), json!(pull_request_urls));
                }
                run.task_outcome = Some(Value::Object(outcome));
            } else if !pull_request_urls.is_empty() {
                let mut outcome = run
                    .task_outcome
                    .clone()
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default();
                outcome.insert("pullRequestUrls".to_string(), json!(pull_request_urls));
                run.task_outcome = Some(Value::Object(outcome));
            }
            run.updated_at = now;
        }
        Ok(Some(cloned))
    }

    async fn touch_run_heartbeat(&self, run_id: &str, at: DateTime<Utc>) -> Result<bool, DbError> {
        let mut tables = self.tables.write();
        if let Some(run) = tables.runs.get_mut(run_id) {
            run.last_heartbeat_at = Some(at);
            run.updated_at = at;
            return Ok(true);
        }
        Ok(false)
    }

    async fn link_run_to_repository(
        &self,
        run_id: &str,
        code_repository_id: &str,
    ) -> Result<bool, DbError> {
        let mut tables = self.tables.write();
        if let Some(run) = tables.runs.get_mut(run_id) {
            if run.code_repository_id.is_none() {
                run.code_repository_id = Some(code_repository_id.to_string());
                run.updated_at = Utc::now();
            }
            return Ok(true);
        }
        Ok(false)
    }

    async fn get_telemetry_exception_details(
        &self,
        exception_id: &str,
    ) -> Result<Option<CodeFixExceptionDetails>, DbError> {
        Ok(self.tables.read().exceptions.get(exception_id).cloned())
    }

    async fn list_project_code_repositories(
        &self,
        project_id: &str,
    ) -> Result<Vec<CodeFixRepositoryRecord>, DbError> {
        Ok(self
            .tables
            .read()
            .code_repositories
            .values()
            .filter(|r| r.project_id.eq_ignore_ascii_case(project_id))
            .cloned()
            .collect())
    }

    async fn get_code_repository(
        &self,
        code_repository_id: &str,
    ) -> Result<Option<CodeFixRepositoryRecord>, DbError> {
        Ok(self
            .tables
            .read()
            .code_repositories
            .get(code_repository_id)
            .cloned())
    }

    async fn record_pull_request(
        &self,
        mut pr: PullRequestRecord,
    ) -> Result<PullRequestRecord, DbError> {
        pr.title = truncate_chars(&pr.title, 100);
        if pr.pull_request_state.is_empty() {
            pr.pull_request_state = "open".to_string();
        }
        let mut tables = self.tables.write();
        if let Some(run_id) = &pr.ai_run_id {
            if let Some(task) = tables.code_fix_tasks.get_mut(run_id) {
                task.pull_request_url = pr.pull_request_url.clone();
            }
            if let Some(run) = tables.runs.get_mut(run_id) {
                run.task_outcome = Some(json!({
                    "pullRequestUrl": pr.pull_request_url,
                    "pullRequestId": pr.pull_request_id,
                    "pullRequestNumber": pr.pull_request_number,
                    "pullRequestRecordId": pr.id,
                }));
                run.updated_at = Utc::now();
            }
        }
        tables.pull_requests.insert(pr.id.clone(), pr.clone());
        Ok(pr)
    }

    async fn record_opened_pull_request(
        &self,
        mut pr: PullRequestRecord,
    ) -> Result<(PullRequestRecord, bool), DbError> {
        let mut tables = self.tables.write();
        if let Some(recorded) = tables.pull_requests.values().find(|recorded| {
            pr.ai_run_id.is_some()
                && pr.code_repository_id.is_some()
                && pr.pull_request_number.is_some()
                && recorded.ai_run_id == pr.ai_run_id
                && recorded.code_repository_id == pr.code_repository_id
                && recorded.pull_request_number == pr.pull_request_number
        }) {
            return Ok((recorded.clone(), false));
        }
        pr.title = truncate_chars(&pr.title, 100);
        if pr.pull_request_state.is_empty() {
            pr.pull_request_state = "open".to_string();
        }
        if let Some(run_id) = pr.ai_run_id.clone() {
            if let Some(task) = tables.code_fix_tasks.get_mut(&run_id) {
                task.pull_request_url = pr.pull_request_url.clone();
            }
            if let Some(run) = tables.runs.get_mut(&run_id) {
                let mut outcome = run
                    .task_outcome
                    .as_ref()
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                for (key, value) in [
                    ("pullRequestUrl", json!(pr.pull_request_url)),
                    ("pullRequestId", json!(pr.pull_request_id)),
                    ("pullRequestNumber", json!(pr.pull_request_number)),
                    ("pullRequestRecordId", json!(pr.id)),
                ] {
                    outcome.insert(key.to_string(), value);
                }
                run.task_outcome = Some(Value::Object(outcome));
                if run.code_repository_id.is_none() {
                    run.code_repository_id = pr.code_repository_id.clone();
                }
                run.updated_at = Utc::now();
            }
        }
        tables.pull_requests.insert(pr.id.clone(), pr.clone());
        Ok((pr, true))
    }

    async fn find_recorded_pull_request(
        &self,
        ai_run_id: &str,
        code_repository_id: &str,
    ) -> Result<Option<PullRequestRecord>, DbError> {
        Ok(self
            .tables
            .read()
            .pull_requests
            .values()
            .filter(|pr| {
                pr.ai_run_id
                    .as_deref()
                    .is_some_and(|run| run.eq_ignore_ascii_case(ai_run_id))
                    && pr
                        .code_repository_id
                        .as_deref()
                        .is_some_and(|repo| repo.eq_ignore_ascii_case(code_repository_id))
            })
            .min_by_key(|pr| pr.created_at)
            .cloned())
    }

    async fn project_github_installation_id(
        &self,
        project_id: &str,
    ) -> Result<Option<String>, DbError> {
        Ok(self
            .tables
            .read()
            .project_github_installations
            .get(project_id)
            .cloned())
    }

    async fn update_pull_request_state(
        &self,
        pull_request_record_id: &str,
        state: &str,
    ) -> Result<bool, DbError> {
        let mut tables = self.tables.write();
        let Some(pr) = tables.pull_requests.get_mut(pull_request_record_id) else {
            return Ok(false);
        };
        pr.pull_request_state = state.to_string();
        Ok(true)
    }

    async fn count_open_pull_requests_for_repo(
        &self,
        project_id: Option<&str>,
        repo_org: &str,
        repo_name: &str,
    ) -> Result<usize, DbError> {
        let tables = self.tables.read();
        Ok(tables
            .pull_requests
            .values()
            .filter(|pr| {
                pr.pull_request_state == "open"
                    && pr.repo_organization_name.as_deref() == Some(repo_org)
                    && pr.repo_name.as_deref() == Some(repo_name)
                    && project_id.is_none_or(|pid| pr.project_id == pid)
            })
            .count())
    }

    async fn get_ai_agent(&self, ai_agent_id: &str) -> Result<Option<AiAgentRecord>, DbError> {
        Ok(self.tables.read().ai_agents.get(ai_agent_id).cloned())
    }

    async fn get_runner_for_code_fix(
        &self,
        runner_id: &str,
    ) -> Result<Option<AiAgentRecord>, DbError> {
        Ok(self.tables.read().runners.get(runner_id).cloned())
    }

    async fn heartbeat_ai_agent(
        &self,
        ai_agent_id: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, DbError> {
        self.tables
            .write()
            .agent_heartbeats
            .insert(ai_agent_id.to_string(), at);
        Ok(true)
    }

    async fn heartbeat_runner(&self, runner_id: &str, at: DateTime<Utc>) -> Result<bool, DbError> {
        self.tables
            .write()
            .agent_heartbeats
            .insert(runner_id.to_string(), at);
        Ok(true)
    }

    async fn create_insight(&self, insight: AiInsightRecord) -> Result<AiInsightRecord, DbError> {
        self.tables
            .write()
            .insights
            .insert(insight.id.clone(), insight.clone());
        Ok(insight)
    }

    async fn get_insight(&self, insight_id: &str) -> Result<Option<AiInsightRecord>, DbError> {
        Ok(self.tables.read().insights.get(insight_id).cloned())
    }

    async fn apply_insight_action(
        &self,
        insight_id: &str,
        action: AiInsightAction,
    ) -> Result<Option<AiInsightRecord>, DbError> {
        let now = Utc::now();
        let mut tables = self.tables.write();
        let rec = tables
            .insights
            .entry(insight_id.to_string())
            .or_insert_with(|| AiInsightRecord {
                id: insight_id.to_string(),
                project_id: String::new(),
                insight_type: "General".to_string(),
                status: "ActionRequired".to_string(),
                severity: "Medium".to_string(),
                fingerprint: insight_id.to_string(),
                title: insight_id.to_string(),
                detail_markdown: String::new(),
                service_name: None,
                evidence: None,
                first_seen_at: now,
                last_seen_at: now,
                occurrence_count: 1,
                triage_ai_run_id: None,
                fix_ai_run_id: None,
                triage_summary_markdown: None,
                triage_completed_at: None,
                human_verdict: None,
                human_verdict_at: None,
                human_verdict_by_user_id: None,
                classification: None,
            });
        let is_closed = rec.status == "Resolved" || rec.status == "Dismissed";
        let reopen_status = if rec.fix_ai_run_id.is_some() {
            "FixOpened"
        } else {
            "ActionRequired"
        };
        match action {
            AiInsightAction::Verdict { verdict, user_id } => {
                if verdict == "Dismissed" {
                    rec.status = "Dismissed".to_string();
                } else if rec.status == "Dismissed" {
                    rec.status = reopen_status.to_string();
                }
                rec.human_verdict = Some(verdict);
                rec.human_verdict_at = Some(now);
                if user_id.is_some() {
                    rec.human_verdict_by_user_id = user_id;
                }
            }
            AiInsightAction::Resolve { user_id } => {
                if !is_closed {
                    rec.status = "Resolved".to_string();
                    if rec.human_verdict.is_none() {
                        rec.human_verdict = Some("Confirmed".to_string());
                        rec.human_verdict_at = Some(now);
                        rec.human_verdict_by_user_id = user_id;
                    }
                }
            }
            AiInsightAction::Reopen => {
                if is_closed {
                    rec.status = reopen_status.to_string();
                    rec.human_verdict = None;
                    rec.human_verdict_at = None;
                    rec.human_verdict_by_user_id = None;
                }
            }
            AiInsightAction::RecordTriage {
                triage_ai_run_id,
                summary_markdown,
            } => {
                if triage_ai_run_id.is_some() {
                    rec.triage_ai_run_id = triage_ai_run_id;
                }
                rec.triage_summary_markdown = Some(summary_markdown);
                rec.triage_completed_at = Some(now);
            }
        }
        Ok(Some(rec.clone()))
    }

    async fn list_open_insights(
        &self,
        project_id: &str,
        _caller: Option<&ou_db_pg::InteractionProps>,
        limit: u32,
    ) -> Result<Vec<AiInsightHighlightRow>, DbError> {
        let tables = self.tables.read();
        let mut open: Vec<&AiInsightRecord> = tables
            .insights
            .values()
            .filter(|rec| {
                rec.project_id.eq_ignore_ascii_case(project_id)
                    && matches!(
                        rec.status.as_str(),
                        "Detected" | "ActionRequired" | "FixOpened"
                    )
            })
            .collect();
        open.sort_by(|a, b| {
            b.last_seen_at
                .cmp(&a.last_seen_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(open
            .into_iter()
            .take(limit as usize)
            .map(|rec| AiInsightHighlightRow {
                id: rec.id.clone(),
                title: rec.title.clone(),
                insight_type: rec.insight_type.clone(),
                severity: rec.severity.clone(),
                service_name: rec.service_name.clone(),
                telemetry_service_id: None,
                occurrence_count: Some(i64::from(rec.occurrence_count)),
                first_seen_at: Some(rec.first_seen_at),
                last_seen_at: Some(rec.last_seen_at),
                triage_summary_markdown: rec.triage_summary_markdown.clone(),
            })
            .collect())
    }

    async fn record_security_case_triage(
        &self,
        case_id: &str,
        project_id: &str,
        triage_summary: &str,
        _ai_verdict: Option<&str>,
    ) -> Result<Option<SecurityCaseAiRecord>, DbError> {
        let mut tables = self.tables.write();
        if let Some(existing) = tables.security_cases.get_mut(case_id) {
            if !existing.project_id.eq_ignore_ascii_case(project_id) {
                return Ok(None);
            }
            existing.triage_summary = triage_summary.to_string();
            return Ok(Some(existing.clone()));
        }
        let rec = SecurityCaseAiRecord {
            case_id: case_id.to_string(),
            project_id: project_id.to_string(),
            triage_summary: triage_summary.to_string(),
            actions: HashMap::new(),
            taken_over: false,
            paged: false,
        };
        tables
            .security_cases
            .insert(case_id.to_string(), rec.clone());
        Ok(Some(rec))
    }

    async fn get_security_case_ai(
        &self,
        case_id: &str,
    ) -> Result<Option<SecurityCaseAiRecord>, DbError> {
        Ok(self.tables.read().security_cases.get(case_id).cloned())
    }

    async fn add_security_case_evidence(
        &self,
        evidence: SecurityCaseEvidenceRecord,
    ) -> Result<SecurityCaseEvidenceRecord, DbError> {
        self.tables
            .write()
            .security_case_evidence
            .entry(evidence.security_case_id.clone())
            .or_default()
            .push(evidence.clone());
        Ok(evidence)
    }

    async fn list_security_case_evidence(
        &self,
        case_id: &str,
    ) -> Result<Vec<SecurityCaseEvidenceRecord>, DbError> {
        Ok(self
            .tables
            .read()
            .security_case_evidence
            .get(case_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn take_over_security_case(
        &self,
        case_id: &str,
        _user_id: Option<&str>,
    ) -> Result<bool, DbError> {
        let mut tables = self.tables.write();
        let Some(rec) = tables.security_cases.get_mut(case_id) else {
            return Ok(false);
        };
        rec.taken_over = true;
        Ok(true)
    }

    async fn page_now_security_case(
        &self,
        case_id: &str,
        _user_id: Option<&str>,
    ) -> Result<bool, DbError> {
        let mut tables = self.tables.write();
        let Some(rec) = tables.security_cases.get_mut(case_id) else {
            return Ok(false);
        };
        rec.paged = true;
        Ok(true)
    }

    async fn create_security_case_ai_action(
        &self,
        action: SecurityCaseAiActionRecord,
    ) -> Result<SecurityCaseAiActionRecord, DbError> {
        let mut tables = self.tables.write();
        if let Some(case) = tables.security_cases.get_mut(&action.security_case_id) {
            case.actions
                .insert(action.id.clone(), action.status.clone());
        }
        tables
            .security_case_actions
            .insert(action.id.clone(), action.clone());
        Ok(action)
    }

    async fn decide_security_case_ai_action(
        &self,
        case_id: &str,
        action_id: &str,
        decision: &str,
        user_id: Option<&str>,
    ) -> Result<Option<SecurityCaseAiActionRecord>, DbError> {
        let now = Utc::now();
        let (status, reason) = if decision == "approve" {
            ("Done", "Approved")
        } else {
            ("Declined", "DeclinedByPerson")
        };
        let mut tables = self.tables.write();
        if let Some(case) = tables.security_cases.get_mut(case_id) {
            case.actions
                .insert(action_id.to_string(), decision.to_string());
        }
        let Some(action) = tables.security_case_actions.get_mut(action_id) else {
            return Ok(None);
        };
        if action.security_case_id != case_id {
            return Ok(None);
        }
        action.status = status.to_string();
        action.reason = reason.to_string();
        action.decided_at = Some(now);
        action.decided_by_user_id = user_id.map(ToString::to_string);
        if decision == "approve" {
            action.done_at = Some(now);
        }
        Ok(Some(action.clone()))
    }

    async fn list_global_llms(&self) -> Result<Vec<GlobalLlmEntry>, DbError> {
        Ok(self.tables.read().global_llms.clone())
    }

    async fn list_chat_providers(
        &self,
        _project_id: Option<&str>,
    ) -> Result<Vec<GlobalLlmEntry>, DbError> {
        Ok(self.tables.read().global_llms.clone())
    }

    async fn upsert_external_mcp_server(
        &self,
        input: UpsertExternalMcpServerInput,
    ) -> Result<ExternalMcpServerEntry, DbError> {
        let project_id = input
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                DbError::BadData("projectId is required to upsert an ExternalMcpServer".to_string())
            })?
            .to_string();
        let mut tables = self.tables.write();
        let id = if let Some(existing_id) = input.id {
            if let Some((owner_pid, _)) = tables.external_mcp_servers.get(&existing_id) {
                let owns = owner_pid
                    .as_deref()
                    .is_some_and(|pid| pid.eq_ignore_ascii_case(&project_id));
                if !owns {
                    return Err(DbError::Forbidden(
                        "You are not authorized to modify this ExternalMcpServer.".to_string(),
                    ));
                }
            }
            existing_id
        } else {
            Uuid::new_v4().to_string()
        };
        let entry = ExternalMcpServerEntry {
            id: id.clone(),
            name: truncate_chars(&input.name, 100),
            url: input.url,
            discovered_tools: input.discovered_tools,
        };
        tables
            .external_mcp_servers
            .insert(id, (Some(project_id), entry.clone()));
        Ok(entry)
    }

    async fn get_external_mcp_server(
        &self,
        server_id: &str,
    ) -> Result<Option<ExternalMcpServerEntry>, DbError> {
        Ok(self
            .tables
            .read()
            .external_mcp_servers
            .get(server_id)
            .map(|(_, entry)| entry.clone()))
    }

    async fn list_external_mcp_servers(
        &self,
        project_id: &str,
    ) -> Result<Vec<ExternalMcpServerEntry>, DbError> {
        Ok(self
            .tables
            .read()
            .external_mcp_servers
            .values()
            .filter(|(pid, _)| pid.as_deref() == Some(project_id))
            .map(|(_, entry)| entry.clone())
            .collect())
    }
}

/// Applies an approval/denial status update to a message's `toolActions` JSONB array.
pub(crate) fn apply_tool_action_decision(
    existing: Option<Value>,
    approval_id: &str,
    status: &str,
    tool_name: Option<&str>,
) -> Value {
    let mut actions = match existing {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    };
    let mut updated = false;
    for item in &mut actions {
        if let Some(obj) = item.as_object_mut() {
            let matches_id = obj
                .get("id")
                .or_else(|| obj.get("approvalId"))
                .and_then(Value::as_str)
                == Some(approval_id);
            if matches_id {
                obj.insert("status".to_string(), Value::String(status.to_string()));
                updated = true;
            }
        }
    }
    if !updated {
        actions.push(json!({
            "id": approval_id,
            "toolName": tool_name,
            "status": status,
        }));
    }
    Value::Array(actions)
}
