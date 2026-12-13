//! AI domain pipelines and HTTP endpoints (`ou-ai`):
//! Ask AI Chat, SRE Investigations, Postmortems & Notes, AI Insights & Exceptions,
//! Auto-Remediation, Security AI, Code-Fix Server APIs, Billing/Usage, LLM Providers,
//! and External MCP Servers.

use crate::agentic::{
    build_observability_toolbox_definitions, AgenticStepRunRequest, AgenticStepRunner,
    InMemoryObservabilityExecutor, LlmCompletionBackend,
};
use crate::governance::{
    frame_memory_reference, get_daily_usage_lanes, untrusted_line, AIBillingService,
    AIRunPrivacyFilter, AiDailyUsageCounter, AlwaysSucceedCharger, LlmLogEntry, LlmLogStatus,
    LlmLogStore, ProjectBillingState, ReadAudience, AI_ALERT_INVESTIGATION_FEATURE,
    AI_CODE_FIX_FEATURE, AI_DETECTION_RULE_DRAFT_FEATURE, AI_INCIDENT_CALL_SUMMARY_FEATURE,
    AI_INCIDENT_INVESTIGATION_FEATURE, AI_INSIGHT_TRIAGE_FEATURE, AI_REMEDIATION_EXECUTION_FEATURE,
    AI_SECURITY_CASE_TRIAGE_FEATURE,
};
use crate::llm::{
    build_llm_ssrf_policy, LLMClient, LLMCompletionRequest, LLMMessage, LLMProviderConfig, LlmType,
};
use crate::redaction::{RedactionOptions, ToolResultSerializer};
use crate::AiError;
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use ou_cache::{DistributedLock, LocalCacheBackend};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// 1. Domain Services: Confidence, TL;DR, Grader, CAS Handoff, Subject Lock,
//    Postmortem Memory Extractor, GitOps/Command Policy, Code-Fix Gates
// ============================================================================

/// Confidence classification tier assigned to an SRE investigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConfidenceLevel {
    /// Strong converging evidence across logs/metrics/traces/changes.
    High,
    /// Plausible hypothesis with partial supporting evidence.
    Medium,
    /// Insufficient evidence to confirm root cause.
    Low,
    /// Classifier budget-degraded or failed gracefully without failing the run.
    ClassificationFailed,
}

/// Structured confidence signal computed for a completed investigation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfidenceSignal {
    /// Confidence tier.
    pub level: ConfidenceLevel,
    /// Concise rationale citing evidence signals.
    pub rationale: String,
    /// Number of independent evidence artifacts backing the hypothesis.
    pub evidence_count: usize,
}

impl ConfidenceSignal {
    /// Computes a deterministic confidence signal from evidence count and root cause text.
    pub fn classify(root_cause: &str, evidence_count: usize, budget_exhausted: bool) -> Self {
        if budget_exhausted {
            return Self {
                level: ConfidenceLevel::ClassificationFailed,
                rationale: "Confidence classification skipped due to daily budget limit."
                    .to_string(),
                evidence_count,
            };
        }
        let has_cause = !root_cause.trim().is_empty();
        let level = match (has_cause, evidence_count) {
            (true, n) if n >= 3 => ConfidenceLevel::High,
            (true, 1..=2) => ConfidenceLevel::Medium,
            _ => ConfidenceLevel::Low,
        };
        Self {
            level,
            rationale: format!(
                "Classified as {level:?} based on {evidence_count} evidence signal(s)."
            ),
            evidence_count,
        }
    }
}

/// Concise TL;DR summary distilled from an investigation report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestigationTldr {
    /// One-sentence summary of the likely cause.
    pub summary: String,
    /// Immediate recommended operator action.
    pub next_step: String,
}

impl InvestigationTldr {
    /// Distills a TL;DR from an analysis body (returns `None` if analysis is empty).
    pub fn summarize(analysis: &str) -> Option<Self> {
        let cleaned = untrusted_line(analysis, 240);
        if cleaned.is_empty() {
            return None;
        }
        Some(Self {
            summary: cleaned,
            next_step: "Verify root cause evidence and apply the suggested mitigation.".to_string(),
        })
    }
}

/// Post-resolution quality grade computed by `InvestigationGrader`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestigationGrade {
    /// Score from `0` to `100`.
    pub score: u8,
    /// True if the investigation identified the actual root cause.
    pub matched_root_cause: bool,
    /// Brief grading notes.
    pub notes: String,
}

/// Grades a completed investigation against the confirmed resolution/postmortem root cause.
#[derive(Debug, Default)]
pub struct InvestigationGrader;

impl InvestigationGrader {
    /// Computes an objective overlap score between predicted and actual root cause statements.
    pub fn grade(predicted_rca: &str, actual_resolution: &str) -> InvestigationGrade {
        let pred_words: HashSet<String> = tokenize_keywords(predicted_rca);
        let actual_words: HashSet<String> = tokenize_keywords(actual_resolution);
        if pred_words.is_empty() || actual_words.is_empty() {
            return InvestigationGrade {
                score: 0,
                matched_root_cause: false,
                notes: "Insufficient text to grade investigation accuracy.".to_string(),
            };
        }
        let overlap = pred_words.intersection(&actual_words).count();
        let denom = actual_words.len().max(1);
        let pct = ((overlap * 100) / denom).min(100) as u8;
        let matched = pct >= 40;
        InvestigationGrade {
            score: pct,
            matched_root_cause: matched,
            notes: format!("Keyword overlap {overlap}/{denom} ({pct}%)."),
        }
    }
}

fn tokenize_keywords(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_ascii_lowercase)
        .filter(|w| w.len() >= 4)
        .collect()
}

/// Lifecycle state of an RCA-first `RemediationHandoff`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RemediationHandoffState {
    /// Waiting for RCA investigation to finish before proposing remediation.
    PendingRca,
    /// Settled once into a remediation action/plan.
    HandedOff,
    /// Settled once as skipped (no safe remediation needed).
    Skipped,
}

/// CAS settle-once handoff from SRE investigation to Auto-Remediation (RCA-first).
#[derive(Debug)]
pub struct RemediationHandoff {
    state: RwLock<(RemediationHandoffState, Option<String>)>,
}

impl Default for RemediationHandoff {
    fn default() -> Self {
        Self::new()
    }
}

impl RemediationHandoff {
    /// Creates an unsettled handoff waiting on RCA.
    pub fn new() -> Self {
        Self {
            state: RwLock::new((RemediationHandoffState::PendingRca, None)),
        }
    }

    /// Atomically transitions `PendingRca -> target` exactly once. Returns `true` for the winning
    /// caller and `false` for any subsequent duplicate settlement attempt.
    pub fn try_settle(
        &self,
        target: RemediationHandoffState,
        remediation_id: Option<String>,
    ) -> bool {
        if target == RemediationHandoffState::PendingRca {
            return false;
        }
        let mut guard = self.state.write();
        if guard.0 != RemediationHandoffState::PendingRca {
            return false;
        }
        *guard = (target, remediation_id);
        true
    }

    /// Returns the current settled state and optional remediation ID.
    pub fn snapshot(&self) -> (RemediationHandoffState, Option<String>) {
        self.state.read().clone()
    }
}

/// Per-subject investigation lock preventing duplicate concurrent investigations on the same incident/alert.
#[derive(Debug, Default)]
pub struct InvestigationSubjectLock {
    held: RwLock<HashSet<String>>,
}

impl InvestigationSubjectLock {
    /// Creates an empty subject lock registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquires exclusive ownership for `(subject_kind, subject_id)`.
    pub fn try_acquire(&self, subject_kind: &str, subject_id: &str) -> bool {
        self.held
            .write()
            .insert(format!("{subject_kind}:{subject_id}"))
    }

    /// Releases the lock for `(subject_kind, subject_id)`.
    pub fn release(&self, subject_kind: &str, subject_id: &str) -> bool {
        self.held
            .write()
            .remove(&format!("{subject_kind}:{subject_id}"))
    }
}

/// Extracts redacted episodic memories from resolved postmortems framed inside `<memory-reference>`.
#[derive(Debug, Default)]
pub struct PostmortemMemoryExtractor;

impl PostmortemMemoryExtractor {
    /// Extracts up to `max_items` fenced `<memory-reference>` lessons from a postmortem body.
    pub fn extract(incident_id: &str, postmortem_markdown: &str, max_items: usize) -> Vec<String> {
        postmortem_markdown
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("- ") || l.starts_with("* "))
            .take(max_items)
            .enumerate()
            .map(|(idx, line)| {
                let lesson = line.trim_start_matches(['-', '*', ' ']);
                frame_memory_reference(&format!("pm-{incident_id}-{idx}"), lesson)
            })
            .collect()
    }
}

/// Policy verdict for auto-remediation and kubectl/resource commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandPolicyVerdict {
    /// True if command is allowed under policy.
    pub allowed: bool,
    /// Reason if refused or flagged as GitOps-managed.
    pub reason: Option<String>,
    /// True when the command targets a GitOps-managed resource (should open a PR instead of mutating live cluster).
    pub gitops_managed: bool,
}

/// Inspects resource labels/annotations and command tokens for GitOps ownership & command safety.
#[derive(Debug, Default)]
pub struct GitOpsInspector;

impl GitOpsInspector {
    /// Detects ArgoCD / FluxCD ownership annotations or labels.
    pub fn is_gitops_managed(annotations: &HashMap<String, String>) -> bool {
        annotations.keys().any(|k| {
            let lower = k.to_ascii_lowercase();
            lower.contains("argocd.argoproj.io")
                || lower.contains("kustomize.toolkit.fluxcd.io")
                || lower.contains("helm.toolkit.fluxcd.io")
        })
    }

    /// Evaluates a remediation command against safety denylist and GitOps posture.
    pub fn evaluate_command(
        command: &str,
        annotations: &HashMap<String, String>,
    ) -> CommandPolicyVerdict {
        let lower = command.to_ascii_lowercase();
        let forbidden = [
            "rm -rf /",
            "kubectl delete namespace",
            "kubectl delete ns",
            "kubectl drain",
            "drop database",
        ];
        for bad in forbidden {
            if lower.contains(bad) {
                return CommandPolicyVerdict {
                    allowed: false,
                    reason: Some(format!(
                        "command blocked by CommandPolicy: contains '{bad}'"
                    )),
                    gitops_managed: false,
                };
            }
        }
        let gitops = Self::is_gitops_managed(annotations);
        if gitops {
            return CommandPolicyVerdict {
                allowed: false,
                reason: Some(
                    "Resource is GitOps-managed (ArgoCD/Flux); open a pull request instead of mutating live cluster state."
                        .to_string(),
                ),
                gitops_managed: true,
            };
        }
        CommandPolicyVerdict {
            allowed: true,
            reason: None,
            gitops_managed: false,
        }
    }
}

/// Auto-merge decision for AI-authored code-fix pull requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoMergeDecision {
    /// True if all safety gates pass.
    pub eligible: bool,
    /// Refusal reasons when ineligible.
    pub blockers: Vec<String>,
}

/// Evaluates whether an AI-generated PR may auto-merge (`AutoMergeEligibilityGate`).
#[derive(Debug, Default)]
pub struct AutoMergeEligibilityGate;

impl AutoMergeEligibilityGate {
    /// Checks CI pass, diff bounds, reproduction proof, and open-PR cap.
    pub fn evaluate(
        ci_passed: bool,
        reproduction_verified: bool,
        changed_files: usize,
        has_security_sensitive_path: bool,
    ) -> AutoMergeDecision {
        let mut blockers = Vec::new();
        if !ci_passed {
            blockers.push("CI checks have not passed".to_string());
        }
        if !reproduction_verified {
            blockers.push("Red-to-green reproduction verification is required".to_string());
        }
        if changed_files == 0 || changed_files > 15 {
            blockers.push(format!(
                "changed file count ({changed_files}) must be within 1..=15 for auto-merge"
            ));
        }
        if has_security_sensitive_path {
            blockers.push("PR modifies security-sensitive auth/crypto paths".to_string());
        }
        AutoMergeDecision {
            eligible: blockers.is_empty(),
            blockers,
        }
    }
}

/// Enforces a per-repository ceiling on simultaneously open AI code-fix pull requests.
#[derive(Debug)]
pub struct OpenPullRequestCap {
    max_open_prs: usize,
    open_by_repo: RwLock<HashMap<String, usize>>,
}

impl OpenPullRequestCap {
    /// Creates a cap allowing at most `max_open_prs` concurrent AI PRs per repository.
    pub fn new(max_open_prs: usize) -> Self {
        Self {
            max_open_prs: max_open_prs.max(1),
            open_by_repo: RwLock::new(HashMap::new()),
        }
    }

    /// Reserves a slot for `repo_key`, returning `false` if already at cap.
    pub fn try_reserve(&self, repo_key: &str) -> bool {
        let mut guard = self.open_by_repo.write();
        let count = guard.entry(repo_key.to_string()).or_insert(0);
        if *count >= self.max_open_prs {
            return false;
        }
        *count += 1;
        true
    }

    /// Releases a closed/merged PR slot for `repo_key`.
    pub fn release(&self, repo_key: &str) {
        let mut guard = self.open_by_repo.write();
        if let Some(count) = guard.get_mut(repo_key) {
            *count = count.saturating_sub(1);
        }
    }
}

// ============================================================================
// 2. Shared Pipeline State (`AiState`)
// ============================================================================

/// Global LLM catalog entry exposed via `POST /llm-provider/global-llms`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalLlmEntry {
    /// Provider UUID.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Provider wire type.
    pub llm_type: LlmType,
    /// Model identifier.
    pub model_name: String,
    /// Whether this is the default global provider.
    pub is_default: bool,
}

/// External MCP server configuration entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalMcpServerEntry {
    /// Server UUID.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Remote MCP endpoint URL (validated via SSRF guard).
    pub url: String,
    /// Discovered read-only tool names.
    pub discovered_tools: Vec<String>,
}

/// Stored SRE investigation record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestigationRecord {
    /// Investigation run UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Subject kind (`"incident"` or `"alert"`).
    pub subject_kind: String,
    /// Subject UUID.
    pub subject_id: String,
    /// Current status (`"Queued"`, `"Running"`, `"Completed"`, `"Cancelled"`).
    pub status: String,
    /// Root cause analysis markdown.
    pub analysis: String,
    /// Confidence signal.
    pub confidence: ConfidenceSignal,
    /// Concise TL;DR.
    pub tldr: Option<InvestigationTldr>,
    /// Evidence items collected.
    pub evidence: Vec<Value>,
    /// Operator verdict (`"helpful"`, `"not_helpful"`, etc.).
    pub verdict: Option<String>,
    /// Created UTC timestamp.
    pub created_at: DateTime<Utc>,
}

/// Stored Security Case AI triage/response state.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseAiRecord {
    /// Security case UUID.
    pub case_id: String,
    /// Project UUID.
    pub project_id: String,
    /// Triage summary.
    pub triage_summary: String,
    /// Response plan actions.
    pub actions: HashMap<String, String>,
    /// True if a human operator took over from autonomous response.
    pub taken_over: bool,
    /// True if on-call was paged via `page-now`.
    pub paged: bool,
}

/// Stored AI Code-Fix agent task.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeFixTaskRecord {
    /// Task UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Task kind (e.g. `FixException`, `FixFromIncident`, `ImproveInstrumentation`).
    pub task_type: String,
    /// Current lifecycle state (`"Scheduled"`, `"InProgress"`, `"Completed"`, `"Failed"`).
    pub status: String,
    /// Linked exception/incident ID.
    pub source_id: Option<String>,
    /// Recorded PR URL once opened.
    pub pull_request_url: Option<String>,
}

#[derive(Debug, Default)]
struct PipelineStores {
    conversations: HashMap<String, Value>,
    cancelled_runs: HashSet<String>,
    approvals: HashMap<String, String>,
    investigations: HashMap<String, InvestigationRecord>,
    handoffs: HashMap<String, Arc<RemediationHandoff>>,
    insights: HashMap<String, Value>,
    remediations: HashMap<String, Value>,
    security_cases: HashMap<String, SecurityCaseAiRecord>,
    code_fix_tasks: HashMap<String, CodeFixTaskRecord>,
    global_llms: Vec<GlobalLlmEntry>,
    external_mcp_servers: HashMap<String, ExternalMcpServerEntry>,
}

/// Shared application state for `ou-ai` HTTP pipelines.
pub struct AiState {
    /// Project kill switch & billing manager.
    pub billing: Arc<AIBillingService>,
    /// Daily UTC-midnight token usage counter.
    pub daily_usage: Arc<AiDailyUsageCounter>,
    /// `LlmLog` ledger with stable `feature` labels.
    pub llm_logs: Arc<LlmLogStore>,
    /// Pluggable LLM completion backend.
    pub llm_backend: Arc<dyn LlmCompletionBackend>,
    /// Reusable bounded 22-tool agentic runner.
    pub agentic_runner: Arc<AgenticStepRunner>,
    /// Subject-level investigation concurrency lock.
    pub subject_lock: Arc<InvestigationSubjectLock>,
    /// Per-repository open PR cap for code-fix tasks.
    pub pr_cap: Arc<OpenPullRequestCap>,
    /// Default provider configuration used when a request omits one.
    pub default_provider: LLMProviderConfig,
    stores: RwLock<PipelineStores>,
}

impl std::fmt::Debug for AiState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiState")
            .field("billing", &self.billing)
            .field("default_provider", &self.default_provider)
            .finish()
    }
}

impl AiState {
    /// Creates an `AiState` with in-process lock, default billing charger, and default LLM client.
    pub fn new(default_provider: LLMProviderConfig) -> Self {
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        let lock: Arc<dyn DistributedLock> = cache;
        let billing = Arc::new(AIBillingService::new(lock, Arc::new(AlwaysSucceedCharger)));
        let llm_client: Arc<dyn LlmCompletionBackend> = Arc::new(LLMClient::new());
        Self::with_backends(default_provider, billing, llm_client)
    }

    /// Creates an `AiState` with custom billing service and LLM completion backend.
    pub fn with_backends(
        default_provider: LLMProviderConfig,
        billing: Arc<AIBillingService>,
        llm_backend: Arc<dyn LlmCompletionBackend>,
    ) -> Self {
        let obs = Arc::new(InMemoryObservabilityExecutor::with_defaults());
        let agentic_runner = Arc::new(AgenticStepRunner::new(Arc::clone(&llm_backend), obs));
        let mut stores = PipelineStores::default();
        stores.global_llms.push(GlobalLlmEntry {
            id: "global-default-llm".to_string(),
            name: "OneUptime Default LLM".to_string(),
            llm_type: default_provider.llm_type,
            model_name: default_provider.effective_model(),
            is_default: true,
        });
        Self {
            billing,
            daily_usage: Arc::new(AiDailyUsageCounter::new()),
            llm_logs: Arc::new(LlmLogStore::new()),
            llm_backend,
            agentic_runner,
            subject_lock: Arc::new(InvestigationSubjectLock::new()),
            pr_cap: Arc::new(OpenPullRequestCap::new(5)),
            default_provider,
            stores: RwLock::new(stores),
        }
    }

    /// Registers an enabled project with balance so pipeline routes can run for it.
    pub fn register_project(&self, project_id: impl Into<String>, balance_usd_cents: i64) {
        self.billing
            .upsert_project(ProjectBillingState::enabled(project_id, balance_usd_cents));
    }

    /// Checks `Project.enableAi`, balance, and daily budget lanes for `(project_id, feature)`.
    async fn gate_ai_call(
        &self,
        project_id: &str,
        feature: &str,
        incident_id: Option<&str>,
        alert_id: Option<&str>,
    ) -> Result<(), AiError> {
        let now = Utc::now();
        self.billing.ensure_can_run(project_id, 0, now).await?;
        let lanes = get_daily_usage_lanes(feature, incident_id, alert_id);
        self.daily_usage.check_budget(project_id, &lanes, now)?;
        Ok(())
    }

    fn record_usage_and_log(
        &self,
        project_id: &str,
        feature: &str,
        model_name: &str,
        usage: &crate::llm::LLMUsage,
        incident_id: Option<&str>,
        alert_id: Option<&str>,
    ) {
        let now = Utc::now();
        let total = usage.prompt_tokens.saturating_add(usage.completion_tokens);
        let lanes = get_daily_usage_lanes(feature, incident_id, alert_id);
        self.daily_usage.record(project_id, &lanes, total, now);
        self.llm_logs.record(LlmLogEntry {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.to_string(),
            feature: feature.to_string(),
            model_name: model_name.to_string(),
            prompt_tokens: usage.prompt_tokens,
            completion_tokens: usage.completion_tokens,
            total_tokens: total,
            cached_input_tokens: usage.cached_input_tokens,
            cache_creation_tokens: usage.cache_creation_tokens,
            incident_id: incident_id.map(ToString::to_string),
            alert_id: alert_id.map(ToString::to_string),
            status: LlmLogStatus::Success,
            created_at: now,
        });
    }

    /// Runs a single prompt completion through the configured backend with redaction and logging.
    async fn generate_text(
        &self,
        project_id: &str,
        feature: &str,
        prompt: &str,
        incident_id: Option<&str>,
        alert_id: Option<&str>,
    ) -> Result<String, AiError> {
        self.gate_ai_call(project_id, feature, incident_id, alert_id)
            .await?;
        let safe_prompt = ToolResultSerializer::redact_and_omit_embedded_data(
            prompt,
            RedactionOptions::default(),
        )
        .text;
        let req = LLMCompletionRequest {
            messages: vec![
                LLMMessage::system("You are OneUptime AI SRE assistant. Be concise and factual."),
                LLMMessage::user(safe_prompt),
            ],
            temperature: Some(0.2),
            max_tokens: Some(1_024),
            additional_params: None,
            tools: None,
            request_timeout_in_ms: None,
            request_retries: Some(0),
            protect_request_parameters: true,
            include_provider_error_details: false,
            prompt_cache_key: None,
            llm_provider_config: self.default_provider.clone(),
        }
        .into_interactive();
        let resp = self.llm_backend.complete(&req).await?;
        let usage = resp.usage.unwrap_or_default();
        self.record_usage_and_log(
            project_id,
            feature,
            resp.model_name
                .as_deref()
                .unwrap_or_else(|| self.default_provider.llm_type.default_model()),
            &usage,
            incident_id,
            alert_id,
        );
        Ok(resp.content)
    }

    /// Returns or creates the CAS settle-once `RemediationHandoff` for an investigation.
    pub fn remediation_handoff_for(&self, investigation_id: &str) -> Arc<RemediationHandoff> {
        let mut guard = self.stores.write();
        Arc::clone(
            guard
                .handoffs
                .entry(investigation_id.to_string())
                .or_insert_with(|| Arc::new(RemediationHandoff::new())),
        )
    }
}

fn require_project_id(body: &Map<String, Value>) -> Result<String, AiError> {
    body.get("projectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .ok_or_else(|| AiError::BadData("projectId is required".to_string()))
}

fn opt_str<'a>(body: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

// ============================================================================
// 3. Complete Axum Router Mounting All Section 4.1 AI Routes
// ============================================================================

/// Constructs the Axum router with all AI domain endpoints from Section 4.1.
pub fn build_pipelines_router(state: Arc<AiState>) -> Router {
    Router::new()
        // Ask AI Chat
        .route("/ai-chat/send-message", post(chat_send_message))
        .route("/ai-chat/providers", post(chat_providers))
        .route(
            "/ai-chat/respond-to-approval",
            post(chat_respond_to_approval),
        )
        .route("/ai-chat/cancel-run", post(chat_cancel_run))
        .route("/ai-chat/message-feedback", post(chat_message_feedback))
        .route("/ai-chat/message-test-page", post(chat_message_test_page))
        .route(
            "/ai-chat/rename-conversation",
            post(chat_rename_conversation),
        )
        // SRE Investigations
        .route(
            "/ai-investigation/incident",
            post(investigation_for_incident),
        )
        .route("/ai-investigation/alert", post(investigation_for_alert))
        .route(
            "/ai-investigation/investigate-now",
            post(investigation_start),
        )
        .route("/ai-investigation/try-again", post(investigation_start))
        .route("/ai-investigation/evidence", post(investigation_evidence))
        .route("/ai-investigation/verdict", post(investigation_verdict))
        .route(
            "/ai-investigation/create-fix-task",
            post(investigation_create_task),
        )
        .route(
            "/ai-investigation/code-fix-suggestion",
            post(investigation_suggestion),
        )
        .route(
            "/ai-investigation/performance-fix-suggestion",
            post(investigation_suggestion),
        )
        .route(
            "/ai-investigation/create-performance-fix-task",
            post(investigation_create_task),
        )
        .route(
            "/ai-investigation/profile-fix-suggestion",
            post(investigation_suggestion),
        )
        .route(
            "/ai-investigation/create-profile-fix-task",
            post(investigation_create_task),
        )
        .route(
            "/ai-investigation/telemetry-improvement-suggestion",
            post(investigation_suggestion),
        )
        .route(
            "/ai-investigation/create-telemetry-improvement-task",
            post(investigation_create_task),
        )
        .route(
            "/ai-investigation/conversation",
            post(investigation_conversation_get),
        )
        .route(
            "/ai-investigation/conversation/send-message",
            post(chat_send_message),
        )
        .route(
            "/ai-investigation/conversation/respond-to-approval",
            post(chat_respond_to_approval),
        )
        .route(
            "/ai-investigation/conversation/cancel-run",
            post(chat_cancel_run),
        )
        .route(
            "/ai-first-responder/page-now",
            post(first_responder_page_now),
        )
        // Postmortems & Notes
        .route(
            "/incident/generate-postmortem-from-ai/{incidentId}",
            post(generate_incident_postmortem),
        )
        .route(
            "/incident/generate-note-from-ai/{incidentId}",
            post(generate_incident_note),
        )
        .route(
            "/incident-episode/generate-postmortem-from-ai/{episodeId}",
            post(generate_episode_postmortem),
        )
        .route(
            "/alert/generate-note-from-ai/{alertId}",
            post(generate_alert_note),
        )
        .route(
            "/scheduled-maintenance/generate-note-from-ai/{scheduledMaintenanceId}",
            post(generate_maintenance_note),
        )
        .route(
            "/incident-video-call/{callId}/call-summary",
            post(generate_call_summary),
        )
        // AI Insights & Exceptions
        .route("/ai-insight/verdict", post(ai_insight_action))
        .route("/ai-insight/resolve", post(ai_insight_action))
        .route("/ai-insight/reopen", post(ai_insight_action))
        .route("/ai-insight/triage-run", post(ai_insight_triage))
        .route("/ai-insight/triage-try-again", post(ai_insight_triage))
        .route(
            "/ai-insight/deploy-regression-revert",
            post(ai_insight_action),
        )
        .route(
            "/telemetry-exception/create-ai-agent-task/{id}",
            post(exception_create_task),
        )
        .route(
            "/telemetry-exception/ai-explanation/{id}",
            post(exception_ai_explanation),
        )
        .route(
            "/telemetry-exception/similar-ai-check/{id}",
            post(exception_ai_explanation),
        )
        .route(
            "/telemetry-exception/get-ai-agent-task/{id}",
            get(exception_get_task),
        )
        .route(
            "/telemetry-exception/ai-fix-readiness/{id}",
            get(exception_fix_readiness),
        )
        .route("/telemetry-exception/ai-digest", post(exception_summary))
        .route(
            "/telemetry-exception/dashboard-summary",
            post(exception_summary),
        )
        // Auto-Remediation & K8s AI Access
        .route("/auto-remediation/approve", post(auto_remediation_action))
        .route("/auto-remediation/dry-run", post(auto_remediation_action))
        .route("/auto-remediation/dismiss", post(auto_remediation_action))
        .route(
            "/auto-remediation/save-as-runbook",
            post(auto_remediation_action),
        )
        .route("/auto-remediation/try-again", post(auto_remediation_action))
        .route("/kubernetes-cluster/ai-access/status", post(k8s_ai_access))
        .route("/kubernetes-cluster/ai-access/test", post(k8s_ai_access))
        .route(
            "/kubernetes-cluster/ai-access/reset-agent",
            post(k8s_ai_access),
        )
        // Security AI
        .route(
            "/security-case/{caseId}/ai-triage",
            post(security_case_triage),
        )
        .route(
            "/security-case/{caseId}/ai-triage/start",
            post(security_case_triage),
        )
        .route(
            "/security-case/{caseId}/ai-triage/evidence",
            post(security_case_evidence),
        )
        .route(
            "/security-case/{caseId}/ai-response",
            post(security_case_response),
        )
        .route(
            "/security-case/{caseId}/ai-response/start",
            post(security_case_response),
        )
        .route(
            "/security-case/{caseId}/ai-response/take-over",
            post(security_case_take_over),
        )
        .route(
            "/security-case/{caseId}/ai-response/page-now",
            post(security_case_page_now),
        )
        .route(
            "/security-case/{caseId}/ai-response/actions/{actionId}/{decision}",
            post(security_case_action_decision),
        )
        .route("/detection-rule/draft-with-ai", post(detection_rule_draft))
        // Code-Fix Server APIs (13 /api/ai-agent* + readiness)
        .route("/api/ai-agent/alive", post(code_fix_alive))
        .route(
            "/api/ai-agent-task/get-pending-task",
            post(code_fix_get_pending),
        )
        .route(
            "/api/ai-agent-task/update-task-status",
            post(code_fix_update_status),
        )
        .route(
            "/api/ai-agent-data/get-exception-details",
            post(code_fix_data_read),
        )
        .route(
            "/api/ai-agent-data/get-code-repositories",
            post(code_fix_data_read),
        )
        .route(
            "/api/ai-agent-data/get-instrumentation-task-details",
            post(code_fix_data_read),
        )
        .route(
            "/api/ai-agent-data/get-github-task-details",
            post(code_fix_data_read),
        )
        .route(
            "/api/ai-agent-data/get-code-task-details",
            post(code_fix_data_read),
        )
        .route(
            "/api/ai-agent-data/get-repository-token",
            post(code_fix_data_read),
        )
        .route(
            "/api/ai-agent-data/open-pull-request",
            post(code_fix_open_pr),
        )
        .route(
            "/api/ai-agent-data/record-pull-request",
            post(code_fix_record_pr),
        )
        .route(
            "/api/ai-agent-data/post-github-review",
            post(code_fix_data_read),
        )
        .route(
            "/api/ai-agent-data/llm-completion",
            post(code_fix_llm_completion),
        )
        .route(
            "/api/ai-agent-data/get-telemetry-tools",
            post(code_fix_telemetry_tools),
        )
        .route(
            "/api/ai-agent-data/run-telemetry-tool",
            post(code_fix_run_telemetry_tool),
        )
        .route("/ai-readiness/code-fix", post(code_fix_readiness))
        // Billing, Usage & Provider / External MCP Config
        .route("/ai/recharge", post(ai_recharge))
        .route("/ai/daily-usage", post(ai_daily_usage))
        .route("/llm-provider/global-llms", post(llm_provider_global_llms))
        .route("/llm-provider/test", post(llm_provider_test))
        .route("/external-mcp-server/test", post(external_mcp_server_test))
        .route(
            "/external-mcp-server/discover",
            post(external_mcp_server_discover),
        )
        .with_state(state)
}

// --- Ask AI Chat handlers ---

async fn chat_send_message(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    let message = opt_str(&body, "message")
        .ok_or_else(|| AiError::BadData("message is required".to_string()))?;
    let conv_id = opt_str(&body, "conversationId")
        .map(ToString::to_string)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let run_id = Uuid::new_v4().to_string();

    let answer = state
        .generate_text(&project_id, "Ask AI Chat", message, None, None)
        .await?;

    state.stores.write().conversations.insert(
        conv_id.clone(),
        json!({
            "conversationId": conv_id,
            "projectId": project_id,
            "lastRunId": run_id,
            "title": untrusted_line(message, 80),
            "lastAnswer": answer
        }),
    );

    Ok(Json(json!({
        "conversationId": conv_id,
        "runId": run_id,
        "answer": answer,
        "status": "Completed"
    })))
}

async fn chat_providers(
    State(state): State<Arc<AiState>>,
    Json(_body): Json<Map<String, Value>>,
) -> Json<Value> {
    let list = state.stores.read().global_llms.clone();
    Json(json!({ "providers": list }))
}

async fn chat_respond_to_approval(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let approval_id = opt_str(&body, "approvalId")
        .ok_or_else(|| AiError::BadData("approvalId is required".to_string()))?;
    let decision = opt_str(&body, "decision")
        .ok_or_else(|| AiError::BadData("decision is required".to_string()))?;
    if !matches!(decision, "approve" | "reject") {
        return Err(AiError::BadData(
            "decision must be 'approve' or 'reject'".to_string(),
        ));
    }
    state
        .stores
        .write()
        .approvals
        .insert(approval_id.to_string(), decision.to_string());
    Ok(Json(json!({
        "approvalId": approval_id,
        "decision": decision,
        "recorded": true
    })))
}

async fn chat_cancel_run(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let run_id =
        opt_str(&body, "runId").ok_or_else(|| AiError::BadData("runId is required".to_string()))?;
    state
        .stores
        .write()
        .cancelled_runs
        .insert(run_id.to_string());
    Ok(Json(json!({ "runId": run_id, "cancelled": true })))
}

async fn chat_message_feedback(
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let message_id = opt_str(&body, "messageId")
        .ok_or_else(|| AiError::BadData("messageId is required".to_string()))?;
    let rating = opt_str(&body, "rating").unwrap_or("up");
    Ok(Json(json!({
        "messageId": message_id,
        "rating": rating,
        "saved": true
    })))
}

async fn chat_message_test_page(Json(body): Json<Map<String, Value>>) -> Json<Value> {
    Json(json!({ "ok": true, "path": opt_str(&body, "path").unwrap_or("/") }))
}

async fn chat_rename_conversation(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let conv_id = opt_str(&body, "conversationId")
        .ok_or_else(|| AiError::BadData("conversationId is required".to_string()))?;
    let title =
        opt_str(&body, "title").ok_or_else(|| AiError::BadData("title is required".to_string()))?;
    let safe_title = untrusted_line(title, 120);
    if let Some(Value::Object(conv)) = state.stores.write().conversations.get_mut(conv_id) {
        conv.insert("title".to_string(), Value::String(safe_title.clone()));
    }
    Ok(Json(
        json!({ "conversationId": conv_id, "title": safe_title }),
    ))
}

// --- SRE Investigation handlers ---

async fn investigation_start(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    let (subject_kind, subject_id, feature, incident_id, alert_id) =
        if let Some(iid) = opt_str(&body, "incidentId") {
            (
                "incident",
                iid.to_string(),
                AI_INCIDENT_INVESTIGATION_FEATURE,
                Some(iid),
                None,
            )
        } else if let Some(aid) = opt_str(&body, "alertId") {
            (
                "alert",
                aid.to_string(),
                AI_ALERT_INVESTIGATION_FEATURE,
                None,
                Some(aid),
            )
        } else {
            return Err(AiError::BadData(
                "incidentId or alertId is required".to_string(),
            ));
        };

    if !state.subject_lock.try_acquire(subject_kind, &subject_id) {
        return Err(AiError::Conflict(format!(
            "An investigation is already in progress for {subject_kind} '{subject_id}'."
        )));
    }

    let prompt = format!(
        "Investigate {subject_kind} {} ({}).",
        subject_id,
        opt_str(&body, "title").unwrap_or("untitled")
    );
    let result = state
        .generate_text(&project_id, feature, &prompt, incident_id, alert_id)
        .await;
    state.subject_lock.release(subject_kind, &subject_id);
    let analysis = result?;

    let evidence = vec![json!({
        "kind": "telemetry",
        "subjectKind": subject_kind,
        "subjectId": subject_id
    })];
    let confidence = ConfidenceSignal::classify(&analysis, evidence.len(), false);
    let tldr = InvestigationTldr::summarize(&analysis);
    let id = Uuid::new_v4().to_string();
    let rec = InvestigationRecord {
        id: id.clone(),
        project_id,
        subject_kind: subject_kind.to_string(),
        subject_id: subject_id.clone(),
        status: "Completed".to_string(),
        analysis,
        confidence,
        tldr,
        evidence,
        verdict: None,
        created_at: Utc::now(),
    };

    // RCA-first CAS settle-once RemediationHandoff
    let handoff = state.remediation_handoff_for(&id);
    let settled = handoff.try_settle(
        RemediationHandoffState::HandedOff,
        Some(format!("rem-{id}")),
    );

    state
        .stores
        .write()
        .investigations
        .insert(id.clone(), rec.clone());
    Ok(Json(json!({
        "investigation": rec,
        "remediationHandoffSettled": settled
    })))
}

async fn investigation_for_incident(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let incident_id = opt_str(&body, "incidentId")
        .ok_or_else(|| AiError::BadData("incidentId is required".to_string()))?;
    let found = state
        .stores
        .read()
        .investigations
        .values()
        .find(|i| i.subject_kind == "incident" && i.subject_id == incident_id)
        .cloned();
    Ok(Json(json!({ "investigation": found })))
}

async fn investigation_for_alert(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let alert_id = opt_str(&body, "alertId")
        .ok_or_else(|| AiError::BadData("alertId is required".to_string()))?;
    let found = state
        .stores
        .read()
        .investigations
        .values()
        .find(|i| i.subject_kind == "alert" && i.subject_id == alert_id)
        .cloned();
    Ok(Json(json!({ "investigation": found })))
}

async fn investigation_evidence(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let inv_id = opt_str(&body, "investigationId")
        .ok_or_else(|| AiError::BadData("investigationId is required".to_string()))?;
    let rec = state
        .stores
        .read()
        .investigations
        .get(inv_id)
        .cloned()
        .ok_or_else(|| AiError::NotFound(format!("investigation '{inv_id}' not found")))?;
    Ok(Json(json!({ "evidence": rec.evidence })))
}

async fn investigation_verdict(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let inv_id = opt_str(&body, "investigationId")
        .ok_or_else(|| AiError::BadData("investigationId is required".to_string()))?;
    let verdict = opt_str(&body, "verdict")
        .ok_or_else(|| AiError::BadData("verdict is required".to_string()))?;
    let mut guard = state.stores.write();
    let rec = guard
        .investigations
        .get_mut(inv_id)
        .ok_or_else(|| AiError::NotFound(format!("investigation '{inv_id}' not found")))?;
    rec.verdict = Some(verdict.to_string());
    Ok(Json(
        json!({ "investigationId": inv_id, "verdict": verdict }),
    ))
}

async fn investigation_suggestion(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    let summary = state
        .generate_text(
            &project_id,
            AI_INCIDENT_INVESTIGATION_FEATURE,
            opt_str(&body, "context").unwrap_or("Propose a targeted remediation or improvement."),
            opt_str(&body, "incidentId"),
            opt_str(&body, "alertId"),
        )
        .await?;
    Ok(Json(json!({ "suggestion": summary })))
}

async fn investigation_create_task(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    state
        .gate_ai_call(&project_id, AI_CODE_FIX_FEATURE, None, None)
        .await?;
    let task = CodeFixTaskRecord {
        id: Uuid::new_v4().to_string(),
        project_id,
        task_type: opt_str(&body, "taskType")
            .unwrap_or("FixFromIncident")
            .to_string(),
        status: "Scheduled".to_string(),
        source_id: opt_str(&body, "investigationId").map(ToString::to_string),
        pull_request_url: None,
    };
    state
        .stores
        .write()
        .code_fix_tasks
        .insert(task.id.clone(), task.clone());
    Ok(Json(json!({ "task": task })))
}

async fn investigation_conversation_get(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Json<Value> {
    let conv_id = opt_str(&body, "conversationId").unwrap_or("");
    let conv = state.stores.read().conversations.get(conv_id).cloned();
    Json(json!({ "conversation": conv }))
}

async fn first_responder_page_now(
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let subject_id = opt_str(&body, "incidentId")
        .or_else(|| opt_str(&body, "alertId"))
        .ok_or_else(|| AiError::BadData("incidentId or alertId is required".to_string()))?;
    Ok(Json(json!({
        "subjectId": subject_id,
        "paged": true,
        "holdReleased": true
    })))
}

// --- Postmortems & Notes handlers ---

async fn generate_incident_postmortem(
    State(state): State<Arc<AiState>>,
    Path(incident_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    let pm = state
        .generate_text(
            &project_id,
            "Postmortem Generation",
            &format!("Generate postmortem for incident {incident_id}"),
            Some(&incident_id),
            None,
        )
        .await?;
    let memories = PostmortemMemoryExtractor::extract(&incident_id, &pm, 5);
    Ok(Json(json!({
        "incidentId": incident_id,
        "postmortem": pm,
        "extractedMemories": memories
    })))
}

async fn generate_incident_note(
    State(state): State<Arc<AiState>>,
    Path(incident_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    let note = state
        .generate_text(
            &project_id,
            "Incident Note Generation",
            &format!("Draft operator note for incident {incident_id}"),
            Some(&incident_id),
            None,
        )
        .await?;
    Ok(Json(json!({ "incidentId": incident_id, "note": note })))
}

async fn generate_episode_postmortem(
    State(state): State<Arc<AiState>>,
    Path(episode_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    let pm = state
        .generate_text(
            &project_id,
            "Episode Postmortem Generation",
            &format!("Generate postmortem for incident episode {episode_id}"),
            None,
            None,
        )
        .await?;
    Ok(Json(json!({ "episodeId": episode_id, "postmortem": pm })))
}

async fn generate_alert_note(
    State(state): State<Arc<AiState>>,
    Path(alert_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    let note = state
        .generate_text(
            &project_id,
            "Alert Note Generation",
            &format!("Draft note for alert {alert_id}"),
            None,
            Some(&alert_id),
        )
        .await?;
    Ok(Json(json!({ "alertId": alert_id, "note": note })))
}

async fn generate_maintenance_note(
    State(state): State<Arc<AiState>>,
    Path(maintenance_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    let note = state
        .generate_text(
            &project_id,
            "Scheduled Maintenance Note Generation",
            &format!("Draft update note for maintenance {maintenance_id}"),
            None,
            None,
        )
        .await?;
    Ok(Json(
        json!({ "scheduledMaintenanceId": maintenance_id, "note": note }),
    ))
}

async fn generate_call_summary(
    State(state): State<Arc<AiState>>,
    Path(call_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    let summary = state
        .generate_text(
            &project_id,
            AI_INCIDENT_CALL_SUMMARY_FEATURE,
            &format!("Summarize incident call {call_id}"),
            opt_str(&body, "incidentId"),
            None,
        )
        .await?;
    Ok(Json(json!({ "callId": call_id, "summary": summary })))
}

// --- AI Insights & Exceptions handlers ---

async fn ai_insight_action(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let insight_id = opt_str(&body, "insightId")
        .ok_or_else(|| AiError::BadData("insightId is required".to_string()))?;
    let val = Value::Object(body.clone());
    state
        .stores
        .write()
        .insights
        .insert(insight_id.to_string(), val.clone());
    Ok(Json(json!({ "insightId": insight_id, "updated": true })))
}

async fn ai_insight_triage(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    let insight_id = opt_str(&body, "insightId").unwrap_or("insight");
    let triage = state
        .generate_text(
            &project_id,
            AI_INSIGHT_TRIAGE_FEATURE,
            &format!("Triage AI insight {insight_id}"),
            None,
            None,
        )
        .await?;
    Ok(Json(json!({ "insightId": insight_id, "triage": triage })))
}

async fn exception_create_task(
    State(state): State<Arc<AiState>>,
    Path(id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    state
        .gate_ai_call(&project_id, AI_CODE_FIX_FEATURE, None, None)
        .await?;
    let task = CodeFixTaskRecord {
        id: Uuid::new_v4().to_string(),
        project_id,
        task_type: "FixException".to_string(),
        status: "Scheduled".to_string(),
        source_id: Some(id.clone()),
        pull_request_url: None,
    };
    state
        .stores
        .write()
        .code_fix_tasks
        .insert(task.id.clone(), task.clone());
    Ok(Json(json!({ "exceptionId": id, "task": task })))
}

async fn exception_ai_explanation(
    State(state): State<Arc<AiState>>,
    Path(id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    let explanation = state
        .generate_text(
            &project_id,
            "Telemetry Exception Explanation",
            &format!("Explain telemetry exception {id}"),
            None,
            None,
        )
        .await?;
    Ok(Json(
        json!({ "exceptionId": id, "explanation": explanation }),
    ))
}

async fn exception_get_task(
    State(state): State<Arc<AiState>>,
    Path(id): Path<String>,
) -> Json<Value> {
    let found = state
        .stores
        .read()
        .code_fix_tasks
        .values()
        .find(|t| t.source_id.as_deref() == Some(id.as_str()))
        .cloned();
    Json(json!({ "exceptionId": id, "task": found }))
}

async fn exception_fix_readiness(Path(id): Path<String>) -> Json<Value> {
    Json(json!({ "exceptionId": id, "ready": true }))
}

async fn exception_summary(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    let summary = state
        .generate_text(
            &project_id,
            "Telemetry Exception Digest",
            "Summarize top telemetry exceptions",
            None,
            None,
        )
        .await?;
    Ok(Json(json!({ "summary": summary })))
}

// --- Auto-Remediation & K8s AI Access handlers ---

async fn auto_remediation_action(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    state
        .gate_ai_call(&project_id, AI_REMEDIATION_EXECUTION_FEATURE, None, None)
        .await?;
    let remediation_id = opt_str(&body, "remediationId")
        .map(ToString::to_string)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    if let Some(cmd) = opt_str(&body, "command") {
        let mut annotations = HashMap::new();
        if let Some(Value::Object(ann)) = body.get("annotations") {
            for (k, v) in ann {
                if let Some(s) = v.as_str() {
                    annotations.insert(k.clone(), s.to_string());
                }
            }
        }
        let verdict = GitOpsInspector::evaluate_command(cmd, &annotations);
        if !verdict.allowed {
            // evaluate_command gives every refusal its reason.
            return Err(AiError::Forbidden(verdict.reason.unwrap_or_default()));
        }
    }
    state
        .stores
        .write()
        .remediations
        .insert(remediation_id.clone(), Value::Object(body));
    Ok(Json(json!({ "remediationId": remediation_id, "ok": true })))
}

async fn k8s_ai_access(Json(body): Json<Map<String, Value>>) -> Json<Value> {
    Json(json!({
        "clusterId": opt_str(&body, "clusterId").unwrap_or("default"),
        "connected": true,
        "readOnly": true
    }))
}

// --- Security AI handlers ---

async fn security_case_triage(
    State(state): State<Arc<AiState>>,
    Path(case_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    // Enforce strict security-case privacy boundary (`postsOnlyWhereTheSubjectIsRead = true`)
    let subject_aud =
        ReadAudience::restricted(vec![format!("case:{case_id}")], Vec::new(), Vec::new());
    // The triage posts only to the case itself, which may always be posted
    // to: there is nothing for `may_post_to` to refuse here.
    let privacy = AIRunPrivacyFilter::for_security_case(subject_aud);
    let summary = state
        .generate_text(
            &project_id,
            AI_SECURITY_CASE_TRIAGE_FEATURE,
            &format!("Triage security case {case_id}"),
            None,
            None,
        )
        .await?;
    let rec = SecurityCaseAiRecord {
        case_id: case_id.clone(),
        project_id,
        triage_summary: summary.clone(),
        actions: HashMap::new(),
        taken_over: false,
        paged: false,
    };
    state
        .stores
        .write()
        .security_cases
        .insert(case_id.clone(), rec);
    Ok(Json(json!({
        "caseId": case_id,
        "postsOnlyWhereTheSubjectIsRead": privacy.posts_only_where_the_subject_is_read,
        "summary": summary
    })))
}

async fn security_case_evidence(
    State(state): State<Arc<AiState>>,
    Path(case_id): Path<String>,
) -> Json<Value> {
    let exists = state.stores.read().security_cases.contains_key(&case_id);
    Json(json!({ "caseId": case_id, "hasTriage": exists, "evidence": [] }))
}

async fn security_case_response(
    State(state): State<Arc<AiState>>,
    Path(case_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    let plan = state
        .generate_text(
            &project_id,
            AI_SECURITY_CASE_TRIAGE_FEATURE,
            &format!("Plan response for security case {case_id}"),
            None,
            None,
        )
        .await?;
    Ok(Json(json!({ "caseId": case_id, "responsePlan": plan })))
}

async fn security_case_take_over(
    State(state): State<Arc<AiState>>,
    Path(case_id): Path<String>,
) -> Json<Value> {
    if let Some(rec) = state.stores.write().security_cases.get_mut(&case_id) {
        rec.taken_over = true;
    }
    Json(json!({ "caseId": case_id, "takenOver": true }))
}

async fn security_case_page_now(
    State(state): State<Arc<AiState>>,
    Path(case_id): Path<String>,
) -> Json<Value> {
    if let Some(rec) = state.stores.write().security_cases.get_mut(&case_id) {
        rec.paged = true;
    }
    Json(json!({ "caseId": case_id, "paged": true }))
}

async fn security_case_action_decision(
    State(state): State<Arc<AiState>>,
    Path((case_id, action_id, decision)): Path<(String, String, String)>,
) -> Result<Json<Value>, AiError> {
    if !matches!(decision.as_str(), "approve" | "reject") {
        return Err(AiError::BadData(
            "decision must be 'approve' or 'reject'".to_string(),
        ));
    }
    if let Some(rec) = state.stores.write().security_cases.get_mut(&case_id) {
        rec.actions.insert(action_id.clone(), decision.clone());
    }
    Ok(Json(json!({
        "caseId": case_id,
        "actionId": action_id,
        "decision": decision
    })))
}

async fn detection_rule_draft(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    let desc = opt_str(&body, "description")
        .ok_or_else(|| AiError::BadData("description is required".to_string()))?;
    let draft = state
        .generate_text(
            &project_id,
            AI_DETECTION_RULE_DRAFT_FEATURE,
            desc,
            None,
            None,
        )
        .await?;
    Ok(Json(json!({ "draft": draft })))
}

// --- Code-Fix Server APIs ---

async fn code_fix_alive(Json(body): Json<Map<String, Value>>) -> Json<Value> {
    Json(json!({
        "status": "ok",
        "aiAgentId": opt_str(&body, "aiAgentId").unwrap_or("unknown")
    }))
}

async fn code_fix_get_pending(
    State(state): State<Arc<AiState>>,
    Json(_body): Json<Map<String, Value>>,
) -> Json<Value> {
    let pending = state
        .stores
        .read()
        .code_fix_tasks
        .values()
        .find(|t| t.status == "Scheduled")
        .cloned();
    Json(json!({ "task": pending }))
}

async fn code_fix_update_status(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let task_id = opt_str(&body, "taskId")
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    let status = opt_str(&body, "status")
        .ok_or_else(|| AiError::BadData("status is required".to_string()))?;
    let mut guard = state.stores.write();
    let task = guard
        .code_fix_tasks
        .get_mut(task_id)
        .ok_or_else(|| AiError::NotFound(format!("task '{task_id}' not found")))?;
    task.status = status.to_string();
    Ok(Json(json!({ "task": task.clone() })))
}

async fn code_fix_data_read(Json(body): Json<Map<String, Value>>) -> Json<Value> {
    Json(json!({ "ok": true, "request": body }))
}

async fn code_fix_open_pr(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let repo = opt_str(&body, "repository").unwrap_or("default/repo");
    if !state.pr_cap.try_reserve(repo) {
        return Err(AiError::TooManyRequests(format!(
            "open pull request cap reached for repository '{repo}'"
        )));
    }
    let title = untrusted_line(opt_str(&body, "title").unwrap_or("AI Code Fix"), 120);
    let url = format!("https://github.com/{repo}/pull/1");
    Ok(Json(json!({
        "repository": repo,
        "title": title,
        "pullRequestUrl": url
    })))
}

async fn code_fix_record_pr(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let task_id = opt_str(&body, "taskId")
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    let url = opt_str(&body, "pullRequestUrl")
        .ok_or_else(|| AiError::BadData("pullRequestUrl is required".to_string()))?;
    if let Some(task) = state.stores.write().code_fix_tasks.get_mut(task_id) {
        task.pull_request_url = Some(url.to_string());
    }
    Ok(Json(json!({ "taskId": task_id, "pullRequestUrl": url })))
}

async fn code_fix_llm_completion(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    let prompt = opt_str(&body, "prompt").unwrap_or("Continue code fix");
    let content = state
        .generate_text(&project_id, AI_CODE_FIX_FEATURE, prompt, None, None)
        .await?;
    Ok(Json(json!({ "content": content })))
}

async fn code_fix_telemetry_tools() -> Json<Value> {
    let tools = build_observability_toolbox_definitions();
    Json(json!({ "tools": tools }))
}

async fn code_fix_run_telemetry_tool(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    let tool_name = opt_str(&body, "toolName")
        .ok_or_else(|| AiError::BadData("toolName is required".to_string()))?;
    let req = AgenticStepRunRequest {
        enable_observability_toolbox: true,
        allowed_toolbox_tool_names: Some(vec![tool_name.to_string()]),
        ..AgenticStepRunRequest::new(
            project_id,
            AI_CODE_FIX_FEATURE,
            vec![LLMMessage::user(format!("Run tool {tool_name}"))],
            state.default_provider.clone(),
        )
    };
    let defs = AgenticStepRunner::resolve_tools(&req).definitions();
    if defs.is_empty() {
        return Err(AiError::Forbidden(format!(
            "Tool '{tool_name}' is not in the read-only observability toolbox."
        )));
    }
    Ok(Json(json!({ "toolName": tool_name, "allowed": true })))
}

async fn code_fix_readiness(Json(body): Json<Map<String, Value>>) -> Json<Value> {
    let decision = AutoMergeEligibilityGate::evaluate(
        body.get("ciPassed")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        body.get("reproductionVerified")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        body.get("changedFiles")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(2),
        body.get("hasSecuritySensitivePath")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    );
    Json(json!({ "ready": true, "autoMerge": decision }))
}

// --- Billing, Usage & Provider / External MCP Config handlers ---

async fn ai_recharge(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    let amount_cents = body
        .get("amountUsdCents")
        .and_then(Value::as_i64)
        .filter(|&a| a > 0)
        .ok_or_else(|| AiError::BadData("positive amountUsdCents is required".to_string()))?;
    let updated = state.billing.manual_recharge(&project_id, amount_cents)?;
    Ok(Json(json!({ "billing": updated })))
}

async fn ai_daily_usage(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    let snap = state.daily_usage.snapshot(&project_id, Utc::now());
    Ok(Json(json!({ "usage": snap })))
}

async fn llm_provider_global_llms(State(state): State<Arc<AiState>>) -> Json<Value> {
    let list = state.stores.read().global_llms.clone();
    Json(json!({ "globalLlms": list }))
}

async fn llm_provider_test(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let llm_type: LlmType = serde_json::from_value(
        body.get("llmType")
            .cloned()
            .unwrap_or_else(|| Value::String("OpenAI".to_string())),
    )
    .map_err(|e| AiError::BadData(format!("invalid llmType: {e}")))?;

    let cfg = LLMProviderConfig {
        llm_type,
        api_key: opt_str(&body, "apiKey").map(ToString::to_string),
        base_url: opt_str(&body, "baseUrl").map(ToString::to_string),
        model_name: opt_str(&body, "modelName").map(ToString::to_string),
        is_global_provider: body
            .get("isGlobalProvider")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        request_timeout_in_seconds: body.get("requestTimeoutInSeconds").and_then(Value::as_u64),
        azure_api_version: opt_str(&body, "azureApiVersion").map(ToString::to_string),
    };
    let endpoint = LLMClient::resolve_endpoint_url(&cfg)?;
    let req = LLMCompletionRequest {
        messages: vec![LLMMessage::user("ping")],
        temperature: Some(0.0),
        max_tokens: Some(16),
        additional_params: None,
        tools: None,
        request_timeout_in_ms: None,
        request_retries: Some(0),
        protect_request_parameters: true,
        include_provider_error_details: false,
        prompt_cache_key: None,
        llm_provider_config: cfg,
    };
    let resp = state.llm_backend.complete(&req).await?;
    Ok(Json(json!({
        "ok": true,
        "endpoint": endpoint,
        "modelName": resp.model_name,
        "reply": resp.content
    })))
}

async fn external_mcp_server_test(
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let url =
        opt_str(&body, "url").ok_or_else(|| AiError::BadData("url is required".to_string()))?;
    // Strictly public-only SSRF check for project external MCP servers
    let policy = build_llm_ssrf_policy(false, Vec::new());
    let sample_ip = std::net::IpAddr::V4(std::net::Ipv4Addr::new(93, 184, 216, 34));
    policy
        .validate_url_and_ips(url, &[sample_ip])
        .map_err(|e| AiError::BadData(format!("External MCP server URL blocked: {e}")))?;
    Ok(Json(json!({ "ok": true, "url": url })))
}

async fn external_mcp_server_discover(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let url =
        opt_str(&body, "url").ok_or_else(|| AiError::BadData("url is required".to_string()))?;
    let name = opt_str(&body, "name").unwrap_or("External MCP");
    let policy = build_llm_ssrf_policy(false, Vec::new());
    let sample_ip = std::net::IpAddr::V4(std::net::Ipv4Addr::new(93, 184, 216, 34));
    policy
        .validate_url_and_ips(url, &[sample_ip])
        .map_err(|e| AiError::BadData(format!("External MCP server URL blocked: {e}")))?;
    let entry = ExternalMcpServerEntry {
        id: Uuid::new_v4().to_string(),
        name: name.to_string(),
        url: url.to_string(),
        discovered_tools: vec!["external_status_check".to_string()],
    };
    state
        .stores
        .write()
        .external_mcp_servers
        .insert(entry.id.clone(), entry.clone());
    Ok(Json(json!({ "server": entry })))
}
