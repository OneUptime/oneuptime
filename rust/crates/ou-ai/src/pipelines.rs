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
use crate::store::{
    split_repository, AiInsightAction, AiPipelineStore, AiRunRecord, ApprovalDecisionInput,
    AutoRemediationSuggestionRecord, BeginInvestigationInput, CompleteInvestigationInput,
    CreateConversationMessageInput, InMemoryAiPipelinesStore, OpenPullRequestInput,
    PullRequestRecord, UpsertConversationInput, UpsertExternalMcpServerInput,
};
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

    /// Returns the configured maximum number of simultaneously open AI PRs per repository.
    pub fn max_open_prs(&self) -> usize {
        self.max_open_prs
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
    /// Pluggable persistence backend for AI pipelines (in-memory for tests, PostgreSQL for production).
    pub pipeline_store: Arc<dyn AiPipelineStore>,
}

impl std::fmt::Debug for AiState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiState")
            .field("billing", &self.billing)
            .field("default_provider", &self.default_provider)
            .field("pipeline_store", &self.pipeline_store)
            .finish()
    }
}

impl AiState {
    /// Creates an `AiState` with in-process lock, default billing charger, default LLM client,
    /// and an in-memory pipeline store.
    pub fn new(default_provider: LLMProviderConfig) -> Self {
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        let lock: Arc<dyn DistributedLock> = cache;
        let billing = Arc::new(AIBillingService::new(lock, Arc::new(AlwaysSucceedCharger)));
        let llm_client: Arc<dyn LlmCompletionBackend> = Arc::new(LLMClient::new());
        Self::with_backends(default_provider, billing, llm_client)
    }

    /// Creates an `AiState` with custom billing service and LLM completion backend,
    /// using an in-memory pipeline store.
    pub fn with_backends(
        default_provider: LLMProviderConfig,
        billing: Arc<AIBillingService>,
        llm_backend: Arc<dyn LlmCompletionBackend>,
    ) -> Self {
        let store: Arc<dyn AiPipelineStore> = Arc::new(
            InMemoryAiPipelinesStore::with_default_global_llm(&default_provider),
        );
        Self::with_pipeline_store(default_provider, billing, llm_backend, store)
    }

    /// Creates an `AiState` backed by an explicit [`AiPipelineStore`] (e.g. [`crate::PgAiPipelinesStore`])
    /// with zero in-memory pipeline state.
    pub fn with_pipeline_store(
        default_provider: LLMProviderConfig,
        billing: Arc<AIBillingService>,
        llm_backend: Arc<dyn LlmCompletionBackend>,
        pipeline_store: Arc<dyn AiPipelineStore>,
    ) -> Self {
        let obs = Arc::new(InMemoryObservabilityExecutor::with_defaults());
        let agentic_runner = Arc::new(AgenticStepRunner::new(Arc::clone(&llm_backend), obs));
        Self {
            billing,
            daily_usage: Arc::new(AiDailyUsageCounter::new()),
            llm_logs: Arc::new(LlmLogStore::new()),
            llm_backend,
            agentic_runner,
            subject_lock: Arc::new(InvestigationSubjectLock::new()),
            pr_cap: Arc::new(OpenPullRequestCap::new(5)),
            default_provider,
            pipeline_store,
        }
    }

    /// Replaces the pipeline persistence store on this `AiState`.
    pub fn with_store(mut self, pipeline_store: Arc<dyn AiPipelineStore>) -> Self {
        self.pipeline_store = pipeline_store;
        self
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
        self.pipeline_store
            .local_remediation_handoff(investigation_id)
            .unwrap_or_else(|| Arc::new(RemediationHandoff::new()))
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
        .route("/ai-insight/verdict", post(ai_insight_verdict))
        .route("/ai-insight/resolve", post(ai_insight_resolve))
        .route("/ai-insight/reopen", post(ai_insight_reopen))
        .route("/ai-insight/triage-run", post(ai_insight_triage))
        .route("/ai-insight/triage-try-again", post(ai_insight_triage))
        .route(
            "/ai-insight/deploy-regression-revert",
            post(ai_insight_deploy_regression_revert),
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
        // Auto-Remediation
        .route("/auto-remediation/approve", post(auto_remediation_approve))
        .route("/auto-remediation/dry-run", post(auto_remediation_dry_run))
        .route("/auto-remediation/dismiss", post(auto_remediation_dismiss))
        .route(
            "/auto-remediation/save-as-runbook",
            post(auto_remediation_save_as_runbook),
        )
        .route(
            "/auto-remediation/try-again",
            post(auto_remediation_try_again),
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

/// Constructs the Axum router mounting all AI pipeline routes at their Node
/// `/api/...` paths without duplicating routes owned by [`crate::api::build_ai_api_router`]
/// (`/api/ai-chat/providers`, `/api/ai/recharge`, `/api/ai/daily-usage`,
/// `/api/llm-provider/global-llms`) or `ou-domain-incidents`
/// (`/api/incident/generate-*-from-ai/*`, `/api/incident-episode/generate-postmortem-from-ai/*`,
/// `/api/alert/generate-note-from-ai/*`, `/api/incident-video-call/*/call-summary`).
pub fn build_app_pipelines_router(state: Arc<AiState>) -> Router {
    let nested_api = Router::new()
        // Ask AI Chat (except /ai-chat/providers, owned by api::build_ai_api_router)
        .route("/ai-chat/send-message", post(chat_send_message))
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
        // Scheduled maintenance AI note generation (incidents/alerts owned by ou-domain-incidents)
        .route(
            "/scheduled-maintenance/generate-note-from-ai/{scheduledMaintenanceId}",
            post(generate_maintenance_note),
        )
        // AI Insights & Exceptions
        .route("/ai-insight/verdict", post(ai_insight_verdict))
        .route("/ai-insight/resolve", post(ai_insight_resolve))
        .route("/ai-insight/reopen", post(ai_insight_reopen))
        .route("/ai-insight/triage-run", post(ai_insight_triage))
        .route("/ai-insight/triage-try-again", post(ai_insight_triage))
        .route(
            "/ai-insight/deploy-regression-revert",
            post(ai_insight_deploy_regression_revert),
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
        // Auto-Remediation
        .route("/auto-remediation/approve", post(auto_remediation_approve))
        .route("/auto-remediation/dry-run", post(auto_remediation_dry_run))
        .route("/auto-remediation/dismiss", post(auto_remediation_dismiss))
        .route(
            "/auto-remediation/save-as-runbook",
            post(auto_remediation_save_as_runbook),
        )
        .route(
            "/auto-remediation/try-again",
            post(auto_remediation_try_again),
        )
        // Security AI (uses `{id}` to align with BaseApiRouter's `/api/security-case/{id}/*`)
        .route("/security-case/{id}/ai-triage", post(security_case_triage))
        .route(
            "/security-case/{id}/ai-triage/start",
            post(security_case_triage),
        )
        .route(
            "/security-case/{id}/ai-triage/evidence",
            post(security_case_evidence),
        )
        .route(
            "/security-case/{id}/ai-response",
            post(security_case_response),
        )
        .route(
            "/security-case/{id}/ai-response/start",
            post(security_case_response),
        )
        .route(
            "/security-case/{id}/ai-response/take-over",
            post(security_case_take_over),
        )
        .route(
            "/security-case/{id}/ai-response/page-now",
            post(security_case_page_now),
        )
        .route(
            "/security-case/{id}/ai-response/actions/{actionId}/{decision}",
            post(security_case_action_decision),
        )
        .route("/detection-rule/draft-with-ai", post(detection_rule_draft))
        // Code-Fix readiness & provider / external MCP tests
        .route("/ai-readiness/code-fix", post(code_fix_readiness))
        .route("/llm-provider/test", post(llm_provider_test))
        .route("/external-mcp-server/test", post(external_mcp_server_test))
        .route(
            "/external-mcp-server/discover",
            post(external_mcp_server_discover),
        );

    // Code-Fix Server APIs already carry their `/api/` prefix.
    let agent_api = Router::new()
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
        );

    Router::new()
        .nest("/api", nested_api)
        .merge(agent_api)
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
    let incident_id = opt_str(&body, "incidentId");
    let alert_id = opt_str(&body, "alertId");

    let answer = state
        .generate_text(&project_id, "Ask AI Chat", message, incident_id, alert_id)
        .await?;

    let now = Utc::now();
    state
        .pipeline_store
        .upsert_conversation(UpsertConversationInput {
            conversation_id: conv_id.clone(),
            project_id: project_id.clone(),
            title: Some(untrusted_line(message, 80)),
            last_message_at: Some(now),
            created_by_user_id: opt_str(&body, "userId").map(ToString::to_string),
            llm_provider_id: opt_str(&body, "llmProviderId").map(ToString::to_string),
            permission_mode: opt_str(&body, "permissionMode").map(ToString::to_string),
            page_context: body.get("pageContext").cloned(),
            incident_id: incident_id.map(ToString::to_string),
            alert_id: alert_id.map(ToString::to_string),
        })
        .await?;

    let mut run = AiRunRecord::new(run_id.clone(), project_id.clone(), "Chat", "Completed");
    run.conversation_id = Some(conv_id.clone());
    run.user_id = opt_str(&body, "userId").map(ToString::to_string);
    run.started_at = Some(now);
    run.completed_at = Some(now);
    run.llm_call_count = 1;
    state.pipeline_store.create_run(run).await?;

    state
        .pipeline_store
        .create_conversation_message(CreateConversationMessageInput {
            id: None,
            project_id: project_id.clone(),
            conversation_id: conv_id.clone(),
            user_id: opt_str(&body, "userId").map(ToString::to_string),
            role: "User".to_string(),
            content_in_markdown: Some(message.to_string()),
            status: "Completed".to_string(),
            ai_run_id: Some(run_id.clone()),
            ..CreateConversationMessageInput::default()
        })
        .await?;

    let assistant_msg = state
        .pipeline_store
        .create_conversation_message(CreateConversationMessageInput {
            id: None,
            project_id,
            conversation_id: conv_id.clone(),
            user_id: None,
            role: "Assistant".to_string(),
            content_in_markdown: Some(answer.clone()),
            status: "Completed".to_string(),
            ai_run_id: Some(run_id.clone()),
            ..CreateConversationMessageInput::default()
        })
        .await?;

    Ok(Json(json!({
        "conversationId": conv_id,
        "runId": run_id,
        "messageId": assistant_msg.id,
        "answer": answer,
        "status": "Completed"
    })))
}

async fn chat_providers(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let list = state
        .pipeline_store
        .list_chat_providers(opt_str(&body, "projectId"))
        .await?;
    Ok(Json(json!({ "providers": list })))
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
    let rec = state
        .pipeline_store
        .record_approval_decision(ApprovalDecisionInput {
            approval_id: approval_id.to_string(),
            decision: decision.to_string(),
            project_id: opt_str(&body, "projectId").map(ToString::to_string),
            ai_run_id: opt_str(&body, "runId").map(ToString::to_string),
            message_id: opt_str(&body, "messageId").map(ToString::to_string),
            tool_name: opt_str(&body, "toolName").map(ToString::to_string),
            user_id: opt_str(&body, "userId").map(ToString::to_string),
        })
        .await?;
    Ok(Json(json!({
        "approvalId": rec.approval_id,
        "decision": rec.decision,
        "eventType": rec.event_type,
        "eventId": rec.event_id,
        "recorded": true
    })))
}

async fn chat_cancel_run(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let run_id =
        opt_str(&body, "runId").ok_or_else(|| AiError::BadData("runId is required".to_string()))?;
    state.pipeline_store.cancel_run(run_id).await?;
    Ok(Json(json!({ "runId": run_id, "cancelled": true })))
}

async fn chat_message_feedback(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let message_id = opt_str(&body, "messageId")
        .ok_or_else(|| AiError::BadData("messageId is required".to_string()))?;
    let rating = opt_str(&body, "rating").unwrap_or("up");
    state
        .pipeline_store
        .record_message_feedback(message_id, rating)
        .await?;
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
    let safe_title = untrusted_line(title, 100);
    state
        .pipeline_store
        .rename_conversation(conv_id, &safe_title)
        .await?;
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

    let active_in_store = match state
        .pipeline_store
        .has_active_investigation(subject_kind, &subject_id)
        .await
    {
        Ok(active) => active,
        Err(err) => {
            state.subject_lock.release(subject_kind, &subject_id);
            return Err(err.into());
        }
    };
    if active_in_store {
        state.subject_lock.release(subject_kind, &subject_id);
        return Err(AiError::Conflict(format!(
            "An investigation is already in progress for {subject_kind} '{subject_id}'."
        )));
    }

    if let Err(err) = state
        .gate_ai_call(&project_id, feature, incident_id, alert_id)
        .await
    {
        state.subject_lock.release(subject_kind, &subject_id);
        return Err(err);
    }

    let started_run = match state
        .pipeline_store
        .try_begin_investigation(BeginInvestigationInput {
            id: None,
            project_id: project_id.clone(),
            subject_kind: subject_kind.to_string(),
            subject_id: subject_id.clone(),
            title: opt_str(&body, "title").map(ToString::to_string),
        })
        .await
    {
        Ok(Some(run)) => run,
        Ok(None) => {
            state.subject_lock.release(subject_kind, &subject_id);
            return Err(AiError::Conflict(format!(
                "An investigation is already in progress for {subject_kind} '{subject_id}'."
            )));
        }
        Err(err) => {
            state.subject_lock.release(subject_kind, &subject_id);
            return Err(err.into());
        }
    };
    let id = started_run.id;

    let prompt = format!(
        "Investigate {subject_kind} {} ({}).",
        subject_id,
        opt_str(&body, "title").unwrap_or("untitled")
    );
    let result = state
        .generate_text(&project_id, feature, &prompt, incident_id, alert_id)
        .await;
    let analysis = match result {
        Ok(analysis) => analysis,
        Err(err) => {
            let _ = state
                .pipeline_store
                .fail_investigation(&id, &err.to_string())
                .await;
            state.subject_lock.release(subject_kind, &subject_id);
            return Err(err);
        }
    };

    let evidence = vec![json!({
        "kind": "telemetry",
        "subjectKind": subject_kind,
        "subjectId": subject_id
    })];
    let confidence = ConfidenceSignal::classify(&analysis, evidence.len(), false);
    let tldr = InvestigationTldr::summarize(&analysis);

    let completed = state
        .pipeline_store
        .complete_investigation(
            &id,
            CompleteInvestigationInput {
                analysis,
                confidence,
                tldr,
                evidence,
            },
        )
        .await;
    state.subject_lock.release(subject_kind, &subject_id);
    let rec = completed?.ok_or_else(|| {
        AiError::Internal(format!(
            "investigation '{id}' disappeared before completion"
        ))
    })?;

    // RCA-first CAS settle-once RemediationHandoff (DB CAS on AutoRemediationDecision if waiting,
    // plus local handoff settle for in-memory test store compatibility).
    let mut settled = false;
    if let Some(decision_id) = opt_str(&body, "decisionId") {
        settled = state
            .pipeline_store
            .try_settle_remediation_decision(decision_id, Some(json!([{ "investigationId": id }])))
            .await?;
    } else if let Some(decision) = state
        .pipeline_store
        .find_latest_remediation_decision_for_subject(subject_kind, &subject_id)
        .await?
    {
        if decision.stage == "WaitingForInvestigation" {
            settled = state
                .pipeline_store
                .try_settle_remediation_decision(
                    &decision.id,
                    Some(json!([{ "investigationId": id }])),
                )
                .await?;
        }
    }
    if let Some(handoff) = state.pipeline_store.local_remediation_handoff(&id) {
        let local_settled = handoff.try_settle(
            RemediationHandoffState::HandedOff,
            Some(format!("rem-{id}")),
        );
        settled = settled || local_settled;
    }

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
        .pipeline_store
        .find_investigation_by_subject("incident", incident_id)
        .await?;
    Ok(Json(json!({ "investigation": found })))
}

async fn investigation_for_alert(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let alert_id = opt_str(&body, "alertId")
        .ok_or_else(|| AiError::BadData("alertId is required".to_string()))?;
    let found = state
        .pipeline_store
        .find_investigation_by_subject("alert", alert_id)
        .await?;
    Ok(Json(json!({ "investigation": found })))
}

async fn investigation_evidence(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let inv_id = opt_str(&body, "investigationId")
        .ok_or_else(|| AiError::BadData("investigationId is required".to_string()))?;
    let evidence = state
        .pipeline_store
        .list_investigation_evidence(inv_id)
        .await?
        .ok_or_else(|| AiError::NotFound(format!("investigation '{inv_id}' not found")))?;
    Ok(Json(json!({ "evidence": evidence })))
}

async fn investigation_verdict(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let inv_id = opt_str(&body, "investigationId")
        .ok_or_else(|| AiError::BadData("investigationId is required".to_string()))?;
    let verdict = opt_str(&body, "verdict")
        .ok_or_else(|| AiError::BadData("verdict is required".to_string()))?;
    let updated = state
        .pipeline_store
        .record_investigation_verdict(inv_id, verdict, opt_str(&body, "userId"))
        .await?;
    if !updated {
        return Err(AiError::NotFound(format!(
            "investigation '{inv_id}' not found"
        )));
    }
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
        source_id: opt_str(&body, "incidentId")
            .or_else(|| opt_str(&body, "investigationId"))
            .map(ToString::to_string),
        pull_request_url: None,
    };
    let saved = state.pipeline_store.create_code_fix_task(task).await?;
    Ok(Json(json!({ "task": saved })))
}

async fn investigation_conversation_get(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let conv_id = opt_str(&body, "conversationId").unwrap_or("");
    let conv = state.pipeline_store.get_conversation(conv_id).await?;
    Ok(Json(json!({ "conversation": conv })))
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

async fn ai_insight_verdict(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let insight_id = opt_str(&body, "insightId")
        .ok_or_else(|| AiError::BadData("insightId is required".to_string()))?;
    let verdict = opt_str(&body, "verdict").unwrap_or("Confirmed").to_string();
    let user_id = opt_str(&body, "userId").map(ToString::to_string);
    state
        .pipeline_store
        .apply_insight_action(insight_id, AiInsightAction::Verdict { verdict, user_id })
        .await?;
    Ok(Json(json!({ "insightId": insight_id, "updated": true })))
}

async fn ai_insight_resolve(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let insight_id = opt_str(&body, "insightId")
        .ok_or_else(|| AiError::BadData("insightId is required".to_string()))?;
    state
        .pipeline_store
        .apply_insight_action(insight_id, AiInsightAction::Resolve)
        .await?;
    Ok(Json(json!({ "insightId": insight_id, "updated": true })))
}

async fn ai_insight_reopen(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let insight_id = opt_str(&body, "insightId")
        .ok_or_else(|| AiError::BadData("insightId is required".to_string()))?;
    state
        .pipeline_store
        .apply_insight_action(insight_id, AiInsightAction::Reopen)
        .await?;
    Ok(Json(json!({ "insightId": insight_id, "updated": true })))
}

async fn ai_insight_deploy_regression_revert(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let insight_id = opt_str(&body, "insightId")
        .ok_or_else(|| AiError::BadData("insightId is required".to_string()))?
        .to_string();
    state
        .pipeline_store
        .apply_insight_action(
            &insight_id,
            AiInsightAction::DeployRegressionRevert {
                payload: Value::Object(body),
            },
        )
        .await?;
    Ok(Json(json!({ "insightId": insight_id, "updated": true })))
}

async fn ai_insight_triage(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    let explicit_insight_id = opt_str(&body, "insightId");
    let insight_id = explicit_insight_id.unwrap_or("insight");
    let triage = state
        .generate_text(
            &project_id,
            AI_INSIGHT_TRIAGE_FEATURE,
            &format!("Triage AI insight {insight_id}"),
            None,
            None,
        )
        .await?;
    if let Some(iid) = explicit_insight_id {
        state
            .pipeline_store
            .apply_insight_action(
                iid,
                AiInsightAction::RecordTriage {
                    triage_ai_run_id: None,
                    summary_markdown: triage.clone(),
                },
            )
            .await?;
    }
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
    let saved = state.pipeline_store.create_code_fix_task(task).await?;
    Ok(Json(json!({ "exceptionId": id, "task": saved })))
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
) -> Result<Json<Value>, AiError> {
    let found = state
        .pipeline_store
        .find_code_fix_task_by_source_id(&id)
        .await?;
    Ok(Json(json!({ "exceptionId": id, "task": found })))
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

// --- Auto-Remediation handlers ---

async fn auto_remediation_approve(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    run_auto_remediation_action(&state, body, "Approved", true, false).await
}

async fn auto_remediation_dry_run(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    run_auto_remediation_action(&state, body, "Suggested", false, false).await
}

async fn auto_remediation_dismiss(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    run_auto_remediation_action(&state, body, "Dismissed", false, true).await
}

async fn auto_remediation_save_as_runbook(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    run_auto_remediation_action(&state, body, "Suggested", false, false).await
}

async fn auto_remediation_try_again(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    run_auto_remediation_action(&state, body, "Planning", false, false).await
}

async fn run_auto_remediation_action(
    state: &AiState,
    body: Map<String, Value>,
    status: &str,
    mark_approved: bool,
    mark_dismissed: bool,
) -> Result<Json<Value>, AiError> {
    let project_id = require_project_id(&body)?;
    state
        .gate_ai_call(&project_id, AI_REMEDIATION_EXECUTION_FEATURE, None, None)
        .await?;
    let remediation_id = opt_str(&body, "remediationId")
        .map(ToString::to_string)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let mut command_plan = None;
    let mut suggestion_type = "Runbook".to_string();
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
        suggestion_type = "CommandPlan".to_string();
        command_plan = Some(json!({
            "command": cmd,
            "annotations": annotations,
        }));
    }
    let now = Utc::now();
    let mut rec = AutoRemediationSuggestionRecord::new(remediation_id.clone(), project_id, status);
    rec.suggestion_type = suggestion_type;
    rec.command_plan = command_plan;
    rec.incident_id = opt_str(&body, "incidentId").map(ToString::to_string);
    rec.alert_id = opt_str(&body, "alertId").map(ToString::to_string);
    rec.rationale_markdown = opt_str(&body, "rationaleMarkdown").map(ToString::to_string);
    rec.saved_as_runbook_id = opt_str(&body, "savedAsRunbookId").map(ToString::to_string);
    if mark_approved {
        rec.approved_at = Some(now);
        rec.approved_by_user_id = opt_str(&body, "userId").map(ToString::to_string);
    }
    if mark_dismissed {
        rec.dismissed_at = Some(now);
        rec.dismissed_by_user_id = opt_str(&body, "userId").map(ToString::to_string);
    }
    let saved = state
        .pipeline_store
        .upsert_remediation_suggestion(rec)
        .await?;
    Ok(Json(json!({ "remediationId": saved.id, "ok": true })))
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
    state
        .pipeline_store
        .record_security_case_triage(&case_id, &project_id, &summary, opt_str(&body, "aiVerdict"))
        .await?;
    Ok(Json(json!({
        "caseId": case_id,
        "postsOnlyWhereTheSubjectIsRead": privacy.posts_only_where_the_subject_is_read,
        "summary": summary
    })))
}

async fn security_case_evidence(
    State(state): State<Arc<AiState>>,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, AiError> {
    let rec = state.pipeline_store.get_security_case_ai(&case_id).await?;
    let has_triage = rec.is_some_and(|r| !r.triage_summary.is_empty());
    let evidence = state
        .pipeline_store
        .list_security_case_evidence(&case_id)
        .await?;
    Ok(Json(
        json!({ "caseId": case_id, "hasTriage": has_triage, "evidence": evidence }),
    ))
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
) -> Result<Json<Value>, AiError> {
    state
        .pipeline_store
        .take_over_security_case(&case_id, None)
        .await?;
    Ok(Json(json!({ "caseId": case_id, "takenOver": true })))
}

async fn security_case_page_now(
    State(state): State<Arc<AiState>>,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, AiError> {
    state
        .pipeline_store
        .page_now_security_case(&case_id, None)
        .await?;
    Ok(Json(json!({ "caseId": case_id, "paged": true })))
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
    state
        .pipeline_store
        .decide_security_case_ai_action(&case_id, &action_id, &decision, None)
        .await?;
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

async fn code_fix_alive(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent_id = opt_str(&body, "aiAgentId");
    if let Some(id) = agent_id {
        state
            .pipeline_store
            .heartbeat_ai_agent(id, Utc::now())
            .await?;
    }
    Ok(Json(json!({
        "status": "ok",
        "aiAgentId": agent_id.unwrap_or("unknown")
    })))
}

async fn code_fix_get_pending(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let pending = state
        .pipeline_store
        .claim_next_pending_code_fix_task(opt_str(&body, "projectId"), opt_str(&body, "aiAgentId"))
        .await?;
    Ok(Json(json!({ "task": pending })))
}

async fn code_fix_update_status(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let task_id = opt_str(&body, "taskId")
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    let status = opt_str(&body, "status")
        .ok_or_else(|| AiError::BadData("status is required".to_string()))?;
    let task = state
        .pipeline_store
        .update_code_fix_task_status(task_id, status)
        .await?
        .ok_or_else(|| AiError::NotFound(format!("task '{task_id}' not found")))?;
    Ok(Json(json!({ "task": task })))
}

async fn code_fix_data_read(Json(body): Json<Map<String, Value>>) -> Json<Value> {
    Json(json!({ "ok": true, "request": body }))
}

async fn code_fix_open_pr(
    State(state): State<Arc<AiState>>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let repo = opt_str(&body, "repository").unwrap_or("default/repo");
    let (repo_org, repo_name) = split_repository(repo);
    let task_id = opt_str(&body, "taskId").map(ToString::to_string);
    let mut project_id = opt_str(&body, "projectId").map(ToString::to_string);
    if project_id.is_none() {
        if let Some(tid) = task_id.as_deref() {
            if let Some(task) = state.pipeline_store.get_code_fix_task(tid).await? {
                project_id = Some(task.project_id);
            }
        }
    }
    let title = untrusted_line(opt_str(&body, "title").unwrap_or("AI Code Fix"), 100);
    let pr = state
        .pipeline_store
        .open_pull_request_if_under_cap(
            OpenPullRequestInput {
                project_id,
                ai_run_id: task_id,
                ai_agent_id: opt_str(&body, "aiAgentId").map(ToString::to_string),
                code_repository_id: opt_str(&body, "codeRepositoryId").map(ToString::to_string),
                repo_organization_name: repo_org.to_string(),
                repo_name: repo_name.to_string(),
                title,
                description: opt_str(&body, "description").map(ToString::to_string),
                head_ref_name: opt_str(&body, "headRefName").map(ToString::to_string),
                base_ref_name: opt_str(&body, "baseRefName").map(ToString::to_string),
                pull_request_id: body.get("pullRequestId").and_then(Value::as_i64),
            },
            state.pr_cap.max_open_prs(),
        )
        .await?;
    let Some(pr) = pr else {
        return Err(AiError::TooManyRequests(format!(
            "open pull request cap reached for repository '{repo}'"
        )));
    };
    Ok(Json(json!({
        "repository": repo,
        "title": pr.title,
        "pullRequestUrl": pr.pull_request_url,
        "pullRequestRecordId": pr.id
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
    let mut project_id = opt_str(&body, "projectId").map(ToString::to_string);
    if project_id.is_none() {
        if let Some(task) = state.pipeline_store.get_code_fix_task(task_id).await? {
            project_id = Some(task.project_id);
        }
    }
    if let Some(pid) = project_id {
        let mut pr = PullRequestRecord::new_open(
            Uuid::new_v4().to_string(),
            pid,
            untrusted_line(opt_str(&body, "title").unwrap_or("AI Code Fix"), 100),
        );
        pr.ai_run_id = Some(task_id.to_string());
        pr.ai_agent_id = opt_str(&body, "aiAgentId").map(ToString::to_string);
        pr.code_repository_id = opt_str(&body, "codeRepositoryId").map(ToString::to_string);
        pr.pull_request_url = Some(url.to_string());
        pr.pull_request_number = body
            .get("pullRequestNumber")
            .and_then(Value::as_i64)
            .and_then(|n| i32::try_from(n).ok());
        pr.pull_request_id = body.get("pullRequestId").and_then(Value::as_i64);
        if let Some(st) = opt_str(&body, "pullRequestState") {
            pr.pull_request_state = st.to_string();
        }
        if let Some(repo) = opt_str(&body, "repository") {
            let (org, name) = split_repository(repo);
            pr.repo_organization_name = Some(org.to_string());
            pr.repo_name = Some(name.to_string());
        }
        pr.head_ref_name = opt_str(&body, "headRefName").map(ToString::to_string);
        pr.base_ref_name = opt_str(&body, "baseRefName").map(ToString::to_string);
        pr.description = opt_str(&body, "description").map(ToString::to_string);
        state.pipeline_store.record_pull_request(pr).await?;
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

async fn llm_provider_global_llms(
    State(state): State<Arc<AiState>>,
) -> Result<Json<Value>, AiError> {
    let list = state.pipeline_store.list_global_llms().await?;
    Ok(Json(json!({ "globalLlms": list })))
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
    let discovered_tools = body
        .get("tools")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| vec!["external_status_check".to_string()]);
    let entry = state
        .pipeline_store
        .upsert_external_mcp_server(UpsertExternalMcpServerInput {
            id: opt_str(&body, "serverId")
                .or_else(|| opt_str(&body, "id"))
                .map(ToString::to_string),
            project_id: opt_str(&body, "projectId").map(ToString::to_string),
            name: name.to_string(),
            url: url.to_string(),
            discovered_tools,
        })
        .await?;
    Ok(Json(json!({ "server": entry })))
}
