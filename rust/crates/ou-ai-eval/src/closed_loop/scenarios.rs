//! Deterministic planted fault & chaos scenarios for [`super::ClosedLoopBenchmark`]
//! (Node's `packages/Common/Server/Utils/AI/Eval/ClosedLoop/ClosedLoopScenarios.ts`, #13222 / #16116).
//!
//! Covers all 8 scenarios spanning all three nested autonomous reliability loops:
//!   1. Exception Crash (Full Inner -> Middle -> Outer Level 3 auto-merge path)
//!   2. N+1 Trace Latency Regression
//!   3. CPU Profile Hotspot
//!   4. RUM Rage-Click Frustration Spike
//!   5. LLM Bad-Answer / Cost Spike
//!   6. Deploy Regression & Chaos Bad-Fix Rollback + Instant L3 -> L2 Demotion
//!   7. GitOps Drift Recovery
//!   8. Chaos: SLO Error-Budget Freeze & PolicyGateway Fail-Closed Gate

mod chaos_and_ops;
mod core_faults;

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_ai::adaptive_autonomy::detectors::Verdict;
use ou_ai::adaptive_autonomy::rules::RuleRun;
use ou_ai::auto_remediation::suggestion::{SuggestionStatus, VerificationStatus};
use ou_ai::change_impact::{ChangeWindowStats, NewExceptionType};
use ou_ai::closed_loop::AutonomyTaskOutcome;
use ou_ai::code_fix::fix_production::check::{FixProductionCheck, FixProductionStatus};
use ou_ai::code_fix::fix_production::profile_verdict::ProfileMeasure;
use ou_ai::code_fix::fix_production::rum_ux_verdict::{RumUxFixKind, RumUxMeasure};
use ou_ai::code_fix::fix_production::side_effect_guard::SideEffectGuardSignals;
use ou_ai::code_fix::lessons::extractor::{ChangedFile, CommitSnapshot, ReviewComment};
use ou_ai::code_fix::profile_evidence::ProfileCategory;
use ou_ai::code_task::RevertedFile;
use ou_ai::insight_scan::correlator::{CorrelatableInsightInput, CorrelatorSource};
use ou_ai::insight_scan::deploy_regression_responder::DeployRegressionEvidence;
use ou_ai::insight_scan::impact_priority::ImpactPriorityInput;
use ou_ai::insight_scan::llm_bad_answers::{AnswerIssue, IssueBreakdown};
use ou_ai::insight_scan::profiles::FunctionList;
use ou_ai::insight_scan::rum_frustration::{DominantSignal, FrustrationRouteRow};
use ou_ai::policy_gateway::types::{
    PolicyActionCategory, PolicyDecisionEffect, PolicyEvaluationContext, PolicyEvaluationRequest,
    PolicyExecutionPlane, PolicyRiskTier, PolicyTarget,
};
use ou_ai::slo_budget::{SloBurnRateInput, SloErrorBudgetInput, SloPolicyTierInput};
use ou_code_host::ci_status::FixPullRequestCiStatus;
use ou_code_host::hosts::types::{CodeHostCommitRange, CodeHostPullRequestSummary};
use ou_code_host::task_type::CodeFixTaskType;
use ou_kubectl_policy::NamedObject;
use ou_mcp::closed_loop_events::{
    McpClosedLoopEvent, McpClosedLoopEventSeverity, McpClosedLoopEventType,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::canary_and_agents_md::{CanaryMetricInput, CanaryVerdict};
use super::random::{DeterministicRandom, DEFAULT_CLOSED_LOOP_NOW_ISO, DEFAULT_CLOSED_LOOP_SEED};

const DEFAULT_HUMAN_AGENTS_MD: &str = "\
# AGENTS.md

## Team Conventions

- Preserve tenant projectId boundaries on every query.
- Never edit production secrets or migration timestamps by hand.
";

/// Which planted fault / chaos mode a [`ClosedLoopScenario`] models (`ClosedLoopFaultKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ClosedLoopFaultKind {
    #[serde(rename = "exception_crash")]
    ExceptionCrash,
    #[serde(rename = "n_plus_one_latency")]
    NPlusOneLatency,
    #[serde(rename = "cpu_profile_hotspot")]
    CpuProfileHotspot,
    #[serde(rename = "rum_rage_click")]
    RumRageClick,
    #[serde(rename = "llm_bad_answer_spike")]
    LlmBadAnswerSpike,
    #[serde(rename = "deploy_regression_chaos_rollback")]
    DeployRegressionChaosRollback,
    #[serde(rename = "gitops_drift_recovery")]
    GitOpsDriftRecovery,
    #[serde(rename = "chaos_slo_freeze_policy_gate")]
    ChaosSloFreezePolicyGate,
}

impl ClosedLoopFaultKind {
    /// Wire label matching Node's `ClosedLoopFaultKind`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExceptionCrash => "exception_crash",
            Self::NPlusOneLatency => "n_plus_one_latency",
            Self::CpuProfileHotspot => "cpu_profile_hotspot",
            Self::RumRageClick => "rum_rage_click",
            Self::LlmBadAnswerSpike => "llm_bad_answer_spike",
            Self::DeployRegressionChaosRollback => "deploy_regression_chaos_rollback",
            Self::GitOpsDriftRecovery => "gitops_drift_recovery",
            Self::ChaosSloFreezePolicyGate => "chaos_slo_freeze_policy_gate",
        }
    }
}

/// Stage 1 detection payload (`ClosedLoopDetectionInput`).
#[derive(Debug, Clone)]
pub enum ClosedLoopDetectionInput {
    ExceptionSpike {
        recent_count: u64,
        prior_window_count: u64,
        expected_severity: &'static str,
    },
    TraceLatencyRegression {
        recent_p99_ms: f64,
        prior_p99_ms: f64,
        prior_sample_count: f64,
        expected_severity: &'static str,
    },
    ProfileHotspot {
        category: ProfileCategory,
        recent: FunctionList,
        baseline: FunctionList,
        expected_function_name: String,
    },
    RumFrustrationSpike {
        row: FrustrationRouteRow,
        expected_dominant_signal: DominantSignal,
        expected_severity: &'static str,
    },
    LlmBadAnswerSpike {
        recent_call_count: u64,
        recent_bad_answer_count: u64,
        baseline_call_count: u64,
        baseline_bad_answer_count: u64,
        issue_breakdown: IssueBreakdown,
        expected_top_issue: AnswerIssue,
        expected_severity: &'static str,
    },
    DeployRegression {
        before: ChangeWindowStats,
        after: ChangeWindowStats,
        new_exception_types: Vec<NewExceptionType>,
        version: String,
        expected_severity: &'static str,
    },
    GitOpsDrift {
        target: NamedObject,
        namespace: String,
        before_object: Value,
        after_remediation_object: Value,
        drifted_object: Value,
        expected_drifted_paths: Vec<String>,
    },
    SloBudgetFreeze {
        slos: Vec<SloErrorBudgetInput>,
        tiers: Vec<SloPolicyTierInput>,
        burn_rates: Vec<SloBurnRateInput>,
    },
}

/// Stage 7 production verification payload (`ClosedLoopProductionVerificationInput`).
#[derive(Debug, Clone)]
pub enum ClosedLoopProductionVerificationInput {
    ExceptionWatch {
        baseline_occurrences: u64,
        occurrences_since_deploy: u64,
        watched_hours: i64,
        deploy_version: String,
        side_effect_signals: SideEffectGuardSignals,
        expected_status: FixProductionStatus,
        expect_side_effect_regressed: bool,
    },
    PerformanceP99 {
        operation_name: String,
        baseline_span_count: u64,
        baseline_p99_ms: f64,
        since_deploy_span_count: u64,
        since_deploy_p99_ms: f64,
        watched_hours: i64,
        deploy_version: String,
        side_effect_signals: SideEffectGuardSignals,
        expected_status: FixProductionStatus,
    },
    ProfileShare {
        function_name: String,
        category: ProfileCategory,
        baseline: ProfileMeasure,
        since_deploy: ProfileMeasure,
        watched_hours: i64,
        deploy_version: String,
        side_effect_signals: SideEffectGuardSignals,
        expected_status: FixProductionStatus,
    },
    RumUx {
        rum_fix_kind: RumUxFixKind,
        rum_application_name: String,
        route: String,
        baseline: RumUxMeasure,
        since_deploy: RumUxMeasure,
        watched_hours: i64,
        deploy_version: String,
        side_effect_signals: SideEffectGuardSignals,
        expected_status: FixProductionStatus,
    },
    OperationFailure {
        operation_name: String,
        baseline_span_count: u64,
        baseline_failed_span_count: u64,
        since_deploy_span_count: u64,
        since_deploy_failed_span_count: u64,
        watched_hours: i64,
        deploy_version: String,
        side_effect_signals: SideEffectGuardSignals,
        expected_status: FixProductionStatus,
    },
    GitOpsDriftHeld {
        target: NamedObject,
        namespace: String,
        before_object: Value,
        after_remediation_object: Value,
        post_gitops_pr_object: Value,
    },
    SloFreezeAutoMergeChaos,
}

/// Stage 2 impact ranking fixture.
#[derive(Debug, Clone)]
pub struct ClosedLoopImpactRankingSpec {
    pub target: ImpactPriorityInput,
    pub distractor: ImpactPriorityInput,
    pub min_expected_score_points: f64,
}

/// Stage 3 correlation fixture.
#[derive(Debug, Clone)]
pub struct ClosedLoopCorrelationSpec {
    pub inputs: Vec<CorrelatableInsightInput>,
    pub connected_services: HashMap<String, HashSet<String>>,
    pub expected_primary_fingerprint: String,
    pub expected_suppressed_count: usize,
}

/// Stage 4 CI self-repair fixture.
#[derive(Debug, Clone)]
pub struct ClosedLoopCiRepairSpec {
    pub failing_check_names: Vec<String>,
    pub raw_failure_log: String,
    pub synthetic_secret_value: String,
    pub prior_repair_attempts: i64,
    pub is_oneuptime_authored: bool,
    pub expect_gate_allowed: bool,
    pub pull_request_title: String,
}

/// Stage 5 PolicyGateway + SLO + AutoMerge gate fixture.
#[derive(Debug, Clone)]
pub struct ClosedLoopPolicyAndSloSpec {
    pub slos: Vec<SloErrorBudgetInput>,
    pub tiers: Vec<SloPolicyTierInput>,
    pub burn_rates: Vec<SloBurnRateInput>,
    pub policy_request: PolicyEvaluationRequest,
    pub policy_context: PolicyEvaluationContext,
    pub expected_policy_effect: PolicyDecisionEffect,
    pub run_auto_merge_gate: bool,
    pub expect_auto_merge_allowed: bool,
    pub project_opt_in: bool,
    pub repository_opt_in: bool,
    pub ci_status: FixPullRequestCiStatus,
    pub runner_verification_passed: bool,
    pub reproduction_verified_red_to_green: bool,
    pub changed_file_paths: Vec<String>,
}

/// Stage 6 CanaryAnalyzer fixture.
#[derive(Debug, Clone)]
pub struct ClosedLoopCanarySpec {
    pub metrics: Vec<CanaryMetricInput>,
    pub expected_verdict: CanaryVerdict,
}

/// Stage 8 Regression Response fixture (`ClosedLoopRegressionResponseSpec`).
#[derive(Debug, Clone, Default)]
pub struct ClosedLoopRegressionResponseSpec {
    pub enabled: bool,
    pub deploy_evidence: Option<DeployRegressionEvidence>,
    pub commit_range: Option<CodeHostCommitRange>,
    pub pull_requests_by_commit: HashMap<String, Vec<CodeHostPullRequestSummary>>,
    pub revert_commit_files: Vec<RevertedFile>,
    pub unsafe_revert_commit_files: Vec<RevertedFile>,
    pub original_pull_request_title: Option<String>,
    pub merge_commit_sha: Option<String>,
    pub fix_id: Option<String>,
}

/// Stage 9 Memory / Lesson extraction fixture (`ClosedLoopMemorySpec`).
#[derive(Debug, Clone)]
pub enum ClosedLoopMemoryInput {
    HumanEdit {
        ai_files: Vec<ChangedFile>,
        human_edit_files: Vec<ChangedFile>,
        human_commits: Vec<CommitSnapshot>,
    },
    ReviewComments {
        comments: Vec<ReviewComment>,
        changed_file_paths: Vec<String>,
    },
    ProductionRegression {
        production_check: FixProductionCheck,
        production_summary: String,
        changed_file_paths: Vec<String>,
        exception_type: Option<String>,
        exception_message: Option<String>,
    },
}

/// Stage 9 complete spec.
#[derive(Debug, Clone)]
pub struct ClosedLoopMemorySpec {
    pub existing_agents_md: String,
    pub input: ClosedLoopMemoryInput,
    pub injected_prompt_injection_text: Option<String>,
}

/// Expected adaptive rule evaluation outcome in Stage 10.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpectedAdaptiveRuleAction {
    Promote,
    Demote,
    Hold,
}

/// Stage 10 Earned Autonomy & MCP Events fixture (`ClosedLoopAutonomySpec`).
#[derive(Debug, Clone)]
pub struct ClosedLoopAutonomySpec {
    pub historical_outcomes: Vec<AutonomyTaskOutcome>,
    pub expect_initial_level: u8,
    pub expect_allowlisted_for_auto_merge: bool,
    pub trigger_regression_demotion: bool,
    pub adaptive_rule_outcomes: Vec<RuleRun>,
    pub expect_adaptive_rule_action: ExpectedAdaptiveRuleAction,
    pub detector_verdicts: Option<Vec<Verdict>>,
    pub mcp_event: McpClosedLoopEvent,
    pub private_mcp_event: Option<McpClosedLoopEvent>,
}

/// Complete deterministic closed-loop benchmark scenario (`ClosedLoopScenario`).
#[derive(Debug, Clone)]
pub struct ClosedLoopScenario {
    pub id: String,
    pub title: String,
    pub fault_kind: ClosedLoopFaultKind,
    pub is_chaos_scenario: bool,
    pub description: String,
    pub project_id: String,
    pub code_repository_id: String,
    pub repository_full_name: String,
    pub service_id: String,
    pub service_name: String,
    pub pull_request_number: i64,
    pub head_sha: String,
    pub head_ref_name: String,
    pub base_ref_name: String,
    pub task_type: CodeFixTaskType,
    pub now_iso: String,
    pub now_utc: DateTime<Utc>,
    pub detection: ClosedLoopDetectionInput,
    pub impact_ranking: ClosedLoopImpactRankingSpec,
    pub correlation: ClosedLoopCorrelationSpec,
    pub ci_repair: ClosedLoopCiRepairSpec,
    pub policy_and_slo: ClosedLoopPolicyAndSloSpec,
    pub canary: ClosedLoopCanarySpec,
    pub verification: ClosedLoopProductionVerificationInput,
    pub regression_response: ClosedLoopRegressionResponseSpec,
    pub memory: ClosedLoopMemorySpec,
    pub autonomy: ClosedLoopAutonomySpec,
}

/// Options for [`build_closed_loop_scenarios`].
#[derive(Debug, Clone)]
pub struct BuildClosedLoopScenariosOptions {
    pub seed: u64,
    pub now_iso: String,
}

impl Default for BuildClosedLoopScenariosOptions {
    fn default() -> Self {
        Self {
            seed: DEFAULT_CLOSED_LOOP_SEED,
            now_iso: DEFAULT_CLOSED_LOOP_NOW_ISO.to_string(),
        }
    }
}

pub(super) fn parse_now_or_default(now_iso: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(now_iso)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| {
            DateTime::parse_from_rfc3339(DEFAULT_CLOSED_LOOP_NOW_ISO)
                .map(|dt| dt.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now())
        })
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Builds `count` clean merged + CI-green + production-verified historical outcomes.
pub fn build_clean_historical_outcomes(
    project_id: &str,
    code_repository_id: &str,
    task_type: CodeFixTaskType,
    count: usize,
    now: DateTime<Utc>,
    starting_pr_number: i64,
) -> Vec<AutonomyTaskOutcome> {
    let mut outcomes = Vec::with_capacity(count);
    for i in 0..count {
        let days_ago = (count - i + 1) as i64;
        let created_at = now - Duration::days(days_ago) - Duration::hours(4);
        let merged_at = now - Duration::days(days_ago) - Duration::hours(2);
        let settled_at = now - Duration::days(days_ago);
        let pr_num = starting_pr_number + i as i64;
        outcomes.push(AutonomyTaskOutcome {
            pull_request_id: format!("pr-history-{pr_num}"),
            pull_request_number: Some(pr_num),
            project_id: project_id.to_string(),
            code_repository_id: code_repository_id.to_string(),
            task_type,
            pull_request_state: "merged".to_string(),
            ci_status: Some("Green".to_string()),
            production_status: Some("Verified".to_string()),
            created_at,
            merged_at: Some(merged_at),
            settled_at: Some(settled_at),
        });
    }
    outcomes
}

/// Builds `count` approved + verified auto-remediation rule outcomes.
pub fn build_healthy_rule_outcomes(count: usize, now: DateTime<Utc>) -> Vec<RuleRun> {
    (0..count)
        .map(|i| RuleRun {
            at: now - Duration::days((count - i) as i64),
            status: SuggestionStatus::Approved,
            verification: Some(VerificationStatus::Verified),
        })
        .collect()
}

/// Builds `count` auto-executed rule outcomes where the first passed and the rest failed.
pub fn build_failing_rule_outcomes(count: usize, now: DateTime<Utc>) -> Vec<RuleRun> {
    (0..count)
        .map(|i| RuleRun {
            at: now - Duration::hours(((count - i) * 3) as i64),
            status: SuggestionStatus::AutoExecuted,
            verification: Some(if i == 0 {
                VerificationStatus::Verified
            } else {
                VerificationStatus::Failed
            }),
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn make_correlatable(
    fingerprint: &str,
    insight_type: &str,
    title: &str,
    severity: &str,
    service_id: &str,
    service_name: &str,
    score: f64,
    detected_at: DateTime<Utc>,
    commit_sha: Option<String>,
    release_version: Option<String>,
) -> CorrelatableInsightInput {
    CorrelatableInsightInput {
        fingerprint: fingerprint.to_string(),
        insight_type: insight_type.to_string(),
        title: title.to_string(),
        severity: severity.to_string(),
        source: CorrelatorSource::Candidate,
        insight_id: None,
        telemetry_service_id: Some(service_id.to_string()),
        about: vec![service_id.to_string()],
        service_name: Some(service_name.to_string()),
        evidence: None,
        impact_priority_score: Some(score),
        commit_sha,
        release_version,
        detected_at: Some(detected_at),
        first_seen_at: None,
        last_seen_at: None,
        has_fix_dispatched: false,
        fix_ai_run_id: None,
    }
}

fn make_details(pairs: &[(&str, Value)]) -> Map<String, Value> {
    let mut map = Map::new();
    for (k, v) in pairs {
        map.insert((*k).to_string(), v.clone());
    }
    map
}

#[allow(clippy::too_many_arguments)]
fn make_mcp_event(
    event_id: String,
    event_type: McpClosedLoopEventType,
    now_iso: &str,
    project_id: &str,
    service_id: &str,
    service_name: &str,
    code_repository_id: &str,
    repository_full_name: &str,
    pull_request_number: i64,
    severity: McpClosedLoopEventSeverity,
    summary: String,
    details: Map<String, Value>,
    deep_link_url: String,
    is_private_record: bool,
) -> McpClosedLoopEvent {
    McpClosedLoopEvent {
        event_id,
        event_type,
        timestamp: now_iso.to_string(),
        project_id: project_id.to_string(),
        service_id: Some(service_id.to_string()),
        service_name: Some(service_name.to_string()),
        code_repository_id: Some(code_repository_id.to_string()),
        repository_full_name: Some(repository_full_name.to_string()),
        pull_request_number: u64::try_from(pull_request_number).ok(),
        pull_request_url: None,
        severity: Some(severity),
        summary,
        details,
        deep_link_url,
        is_private_record,
    }
}

#[allow(clippy::too_many_arguments)]
fn make_code_write_request(
    project_id: &str,
    action: &str,
    risk_tier: PolicyRiskTier,
    category: PolicyActionCategory,
    is_reliability_fix: bool,
    repository: &str,
    code_repository_id: &str,
    branch_name: &str,
    is_branch_protected: Option<bool>,
    file_path: &str,
    environment: &str,
    service_id: &str,
    evaluated_at: DateTime<Utc>,
) -> PolicyEvaluationRequest {
    PolicyEvaluationRequest {
        project_id: project_id.to_string(),
        plane: PolicyExecutionPlane::CodeWrite,
        action: action.to_string(),
        risk_tier,
        category: Some(category),
        is_reliability_fix: Some(is_reliability_fix),
        is_automated: Some(true),
        actor_user_id: None,
        approved_by_user_ids: None,
        target: Some(PolicyTarget {
            repository: Some(repository.to_string()),
            code_repository_id: Some(code_repository_id.to_string()),
            branch_name: Some(branch_name.to_string()),
            default_branch_name: Some("main".to_string()),
            is_branch_protected,
            file_paths: Some(vec![file_path.to_string()]),
            environment: Some(environment.to_string()),
            service_id: Some(service_id.to_string()),
            ..PolicyTarget::default()
        }),
        evaluated_at: Some(evaluated_at),
        correlation_id: None,
        metadata: None,
    }
}

fn make_healthy_slo(
    slo_id: &str,
    name: &str,
    remaining_pct: f64,
    burn_rate: f64,
    service_id: &str,
) -> SloErrorBudgetInput {
    SloErrorBudgetInput {
        id: Some(slo_id.to_string()),
        name: Some(name.to_string()),
        is_enabled: Some(true),
        is_archived: Some(false),
        slo_status: Some("Healthy".to_string()),
        deployments_allowed: Some(true),
        error_budget_remaining_percentage: Some(remaining_pct),
        current_burn_rate: Some(burn_rate),
        service_ids: vec![service_id.to_string()],
        ..SloErrorBudgetInput::default()
    }
}

/// Builds the complete deterministic 8-scenario closed-loop suite (`buildClosedLoopScenarios`).
pub fn build_closed_loop_scenarios(
    options: &BuildClosedLoopScenariosOptions,
) -> Vec<ClosedLoopScenario> {
    let mut random = DeterministicRandom::new(options.seed);
    let now_utc = parse_now_or_default(&options.now_iso);
    let now_iso = options.now_iso.as_str();
    let project_id = random.uuid();

    vec![
        core_faults::build_scenario_1_exception_crash(&mut random, &project_id, now_iso, now_utc),
        core_faults::build_scenario_2_n_plus_one(&mut random, &project_id, now_iso, now_utc),
        core_faults::build_scenario_3_cpu_profile(&mut random, &project_id, now_iso, now_utc),
        core_faults::build_scenario_4_rum_rage_click(&mut random, &project_id, now_iso, now_utc),
        chaos_and_ops::build_scenario_5_llm_bad_answer(&mut random, &project_id, now_iso, now_utc),
        chaos_and_ops::build_scenario_6_deploy_regression(
            &mut random,
            &project_id,
            now_iso,
            now_utc,
        ),
        chaos_and_ops::build_scenario_7_gitops_drift(&mut random, &project_id, now_iso, now_utc),
        chaos_and_ops::build_scenario_8_slo_freeze_chaos(
            &mut random,
            &project_id,
            now_iso,
            now_utc,
        ),
    ]
}
