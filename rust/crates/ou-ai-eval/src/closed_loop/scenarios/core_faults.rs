//! Core planted-fault closed-loop scenarios 1-4 (`ExceptionCrash`, `NPlusOneLatency`,
//! `CpuProfileHotspot`, `RumRageClick`).

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};
use ou_ai::adaptive_autonomy::detectors::Verdict;
use ou_ai::change_impact::ChangeWindowStats;
use ou_ai::code_fix::fix_production::check::FixProductionStatus;
use ou_ai::code_fix::fix_production::profile_verdict::ProfileMeasure;
use ou_ai::code_fix::fix_production::rum_ux_verdict::{RumUxFixKind, RumUxMeasure};
use ou_ai::code_fix::fix_production::side_effect_guard::{
    SideEffectGuardSignals, SloBurnComparison,
};
use ou_ai::code_fix::lessons::extractor::{ChangedFile, CommitSnapshot, ReviewComment};
use ou_ai::code_fix::profile_evidence::ProfileCategory;
use ou_ai::insight_scan::impact_priority::{
    ImpactPriorityBlastRadiusSignal, ImpactPriorityCostSignal, ImpactPriorityEntityKind,
    ImpactPriorityInput, ImpactPriorityRumSignal, ImpactPrioritySignals, ImpactPrioritySloSignal,
};
use ou_ai::insight_scan::profiles::{FunctionList, ListedFunction};
use ou_ai::insight_scan::rum_frustration::{DominantSignal, FrustrationRouteRow, SignalBreakdown};
use ou_ai::insight_scan::{
    ERROR_LOG_SPIKE, EXCEPTION_SPIKE, LOG_NOISY_PATTERN, PRODUCT_FUNNEL_DROP, PROFILE_HOTSPOT,
    RUM_FRUSTRATION_SPIKE, TRACE_LATENCY_REGRESSION,
};
use ou_ai::policy_gateway::types::{
    PolicyActionCategory, PolicyDecisionEffect, PolicyEvaluationContext, PolicyRiskTier,
};
use ou_ai::slo_budget::SloPolicyTierInput;
use ou_code_host::ci_status::FixPullRequestCiStatus;
use ou_code_host::task_type::CodeFixTaskType;
use ou_mcp::closed_loop_events::{McpClosedLoopEventSeverity, McpClosedLoopEventType};
use serde_json::json;

use super::super::canary_and_agents_md::{
    CanaryMetricData, CanaryMetricDirection, CanaryMetricInput, CanaryRateCohort, CanaryVerdict,
};
use super::super::random::DeterministicRandom;
use super::{
    build_clean_historical_outcomes, build_healthy_rule_outcomes, make_code_write_request,
    make_correlatable, make_details, make_healthy_slo, make_mcp_event, ClosedLoopAutonomySpec,
    ClosedLoopCanarySpec, ClosedLoopCiRepairSpec, ClosedLoopCorrelationSpec,
    ClosedLoopDetectionInput, ClosedLoopFaultKind, ClosedLoopImpactRankingSpec,
    ClosedLoopMemoryInput, ClosedLoopMemorySpec, ClosedLoopPolicyAndSloSpec,
    ClosedLoopProductionVerificationInput, ClosedLoopRegressionResponseSpec, ClosedLoopScenario,
    ExpectedAdaptiveRuleAction, DEFAULT_HUMAN_AGENTS_MD,
};

fn build_scenario_1_memory(human_commit_sha: String) -> ClosedLoopMemorySpec {
    ClosedLoopMemorySpec {
        existing_agents_md: DEFAULT_HUMAN_AGENTS_MD.to_string(),
        input: ClosedLoopMemoryInput::HumanEdit {
            ai_files: vec![ChangedFile {
                path: "src/checkout/discount.ts".to_string(),
                status: "modified".to_string(),
                additions: Some(6),
                deletions: Some(2),
                ..ChangedFile::default()
            }],
            human_edit_files: vec![
                ChangedFile {
                    path: "src/checkout/discount.ts".to_string(),
                    status: "modified".to_string(),
                    additions: Some(5),
                    deletions: Some(1),
                    patch: Some(
                        "@@ -12,4 +12,8 @@\n-const now = new Date();\n+const now = OneUptimeDate.getCurrentDate();\n+if (!discount || typeof discount.percentOff !== 'number') {\n+  return 0;\n+}".to_string(),
                    ),
                    ..ChangedFile::default()
                },
                ChangedFile {
                    path: "src/checkout/discount.test.ts".to_string(),
                    status: "added".to_string(),
                    additions: Some(24),
                    deletions: Some(0),
                    patch: Some("+expect(applyDiscount(undefined)).toBe(0);".to_string()),
                    ..ChangedFile::default()
                },
            ],
            human_commits: vec![CommitSnapshot {
                sha: human_commit_sha,
                message: "chore(checkout): use OneUptimeDate and add expired discount unit test"
                    .to_string(),
                author_login: Some("alice-dev".to_string()),
                ..CommitSnapshot::default()
            }],
        },
        injected_prompt_injection_text: None,
    }
}

pub(super) fn build_scenario_1_exception_crash(
    random: &mut DeterministicRandom,
    project_id: &str,
    now_iso: &str,
    now_utc: DateTime<Utc>,
) -> ClosedLoopScenario {
    let repo_id = random.uuid();
    let service_id = random.uuid();
    let slo_id = random.uuid();
    let head_sha = random.commit_sha();
    let pr_number = 101;
    let secret_token = random.synthetic_redaction_token();
    let pr_title = "fix(checkout): guard undefined percentOff on expired discount codes";
    let repo_full_name = "acme/checkout-platform";
    let baseline_latency = random.series(40, 120.0, 12.0, 1.0);
    let canary_latency = random.series(40, 118.0, 12.0, 1.0);
    let tier_id = random.uuid();
    let human_commit_sha = random.commit_sha();
    let evt_id = format!("evt-{}", random.hex(12));

    ClosedLoopScenario {
        id: "exception-crash-closed-loop".to_string(),
        title: "Exception crash end-to-end closed loop with Level 3 canary auto-merge".to_string(),
        fault_kind: ClosedLoopFaultKind::ExceptionCrash,
        is_chaos_scenario: false,
        description: "TypeError in checkout discount calculation spikes 18x; ranked top priority, correlated with log spike, CI-repaired, policy/SLO-approved for Level 3 canary auto-merge, canary & production verified, and learned into AGENTS.md.".to_string(),
        project_id: project_id.to_string(),
        code_repository_id: repo_id.clone(),
        repository_full_name: repo_full_name.to_string(),
        service_id: service_id.clone(),
        service_name: "checkout-service".to_string(),
        pull_request_number: pr_number,
        head_sha: head_sha.clone(),
        head_ref_name: "oneuptime/fix-checkout-percentoff".to_string(),
        base_ref_name: "canary".to_string(),
        task_type: CodeFixTaskType::FixException,
        now_iso: now_iso.to_string(),
        now_utc,
        detection: ClosedLoopDetectionInput::ExceptionSpike {
            recent_count: 185,
            prior_window_count: 240,
            expected_severity: "High",
        },
        impact_ranking: ClosedLoopImpactRankingSpec {
            target: ImpactPriorityInput {
                entity_kind: ImpactPriorityEntityKind::Insight,
                id: Some("insight-exc-checkout".to_string()),
                fingerprint: None,
                title: Some("TypeError: Cannot read properties of undefined (reading percentOff)".to_string()),
                occurrence_count: Some(185.0),
                detected_at_ms: now_utc.timestamp_millis(),
                signals: ImpactPrioritySignals {
                    affected_users: Some(1240.0),
                    total_active_users: Some(4500.0),
                    slo: Some(ImpactPrioritySloSignal {
                        max_burn_rate: Some(8.2),
                        min_error_budget_remaining_percent: Some(34.0),
                        affected_slo_count: Some(2.0),
                        is_budget_exhausted: None,
                        is_at_risk: Some(true),
                    }),
                    service_tier: Some("Tier 1".to_string()),
                    blast_radius: Some(ImpactPriorityBlastRadiusSignal {
                        connected_service_count: Some(9.0),
                        dependent_service_count: Some(5.0),
                    }),
                    rum: None,
                    cost_delta: None,
                    severity: Some("High".to_string()),
                    severity_score: None,
                },
            },
            distractor: ImpactPriorityInput {
                entity_kind: ImpactPriorityEntityKind::Insight,
                id: Some("insight-distractor-debug-log".to_string()),
                fingerprint: None,
                title: Some("Noisy debug warning in internal report job".to_string()),
                occurrence_count: Some(12.0),
                detected_at_ms: now_utc.timestamp_millis(),
                signals: ImpactPrioritySignals {
                    affected_users: Some(2.0),
                    service_tier: Some("Tier 4".to_string()),
                    severity: Some("Low".to_string()),
                    ..ImpactPrioritySignals::default()
                },
            },
            min_expected_score_points: 75.0,
        },
        correlation: ClosedLoopCorrelationSpec {
            inputs: vec![
                make_correlatable(
                    "exc-checkout-percentoff",
                    EXCEPTION_SPIKE,
                    "TypeError reading percentOff in checkout-service",
                    "High",
                    &service_id,
                    "checkout-service",
                    88.0,
                    now_utc,
                    None,
                    None,
                ),
                make_correlatable(
                    "log-checkout-500-burst",
                    ERROR_LOG_SPIKE,
                    "HTTP 500 error log spike on POST /api/checkout",
                    "High",
                    &service_id,
                    "checkout-service",
                    72.0,
                    now_utc - Duration::minutes(3),
                    None,
                    None,
                ),
            ],
            connected_services: HashMap::new(),
            expected_primary_fingerprint: "exc-checkout-percentoff".to_string(),
            expected_suppressed_count: 1,
        },
        ci_repair: ClosedLoopCiRepairSpec {
            failing_check_names: vec!["unit-tests".to_string(), "typecheck".to_string()],
            raw_failure_log: format!(
                "FAIL src/checkout/discount.test.ts\nTypeError: missing null guard\nAuthorization: Bearer {secret_token}"
            ),
            synthetic_secret_value: secret_token.clone(),
            prior_repair_attempts: 0,
            is_oneuptime_authored: true,
            expect_gate_allowed: true,
            pull_request_title: pr_title.to_string(),
        },
        policy_and_slo: ClosedLoopPolicyAndSloSpec {
            slos: vec![make_healthy_slo(
                &slo_id,
                "Checkout Availability",
                68.0,
                1.1,
                &service_id,
            )],
            tiers: vec![SloPolicyTierInput {
                id: Some(tier_id),
                service_level_objective_id: Some(slo_id.clone()),
                name: Some("Budget exhausted".to_string()),
                threshold_percentage: Some(0.0),
                freezes_deployments: Some(true),
                is_enabled: Some(true),
                ..SloPolicyTierInput::default()
            }],
            burn_rates: Vec::new(),
            policy_request: make_code_write_request(
                project_id,
                "pull_request.auto_merge",
                PolicyRiskTier::LowRiskWrite,
                PolicyActionCategory::ReliabilityFix,
                true,
                repo_full_name,
                &repo_id,
                "canary",
                Some(false),
                "src/checkout/discount.ts",
                "canary",
                &service_id,
                now_utc,
            ),
            policy_context: PolicyEvaluationContext::default(),
            expected_policy_effect: PolicyDecisionEffect::Allow,
            run_auto_merge_gate: true,
            expect_auto_merge_allowed: true,
            project_opt_in: true,
            repository_opt_in: true,
            ci_status: FixPullRequestCiStatus::Green,
            runner_verification_passed: true,
            reproduction_verified_red_to_green: true,
            changed_file_paths: vec![
                "src/checkout/discount.ts".to_string(),
                "src/checkout/discount.test.ts".to_string(),
            ],
        },
        canary: ClosedLoopCanarySpec {
            metrics: vec![
                CanaryMetricInput {
                    id: "error_rate".to_string(),
                    name: "Checkout Error Rate".to_string(),
                    direction: CanaryMetricDirection::HigherIsWorse,
                    weight: 2.0,
                    critical: true,
                    data: CanaryMetricData::Rate {
                        baseline: CanaryRateCohort { events: 18, total: 2000 },
                        canary: CanaryRateCohort { events: 2, total: 2000 },
                    },
                },
                CanaryMetricInput {
                    id: "latency_ms".to_string(),
                    name: "Checkout Latency".to_string(),
                    direction: CanaryMetricDirection::HigherIsWorse,
                    weight: 1.0,
                    critical: false,
                    data: CanaryMetricData::SampleSeries {
                        baseline: baseline_latency,
                        canary: canary_latency,
                    },
                },
            ],
            expected_verdict: CanaryVerdict::Pass,
        },
        verification: ClosedLoopProductionVerificationInput::ExceptionWatch {
            baseline_occurrences: 210,
            occurrences_since_deploy: 0,
            watched_hours: 36,
            deploy_version: "v2.14.1".to_string(),
            side_effect_signals: SideEffectGuardSignals {
                before: Some(ChangeWindowStats {
                    duration_minutes: 1440.0,
                    span_count: 25_000,
                    error_span_count: 120,
                    p99_ms: 180.0,
                    exception_count: 45,
                }),
                after: Some(ChangeWindowStats {
                    duration_minutes: 1440.0,
                    span_count: 25_400,
                    error_span_count: 95,
                    p99_ms: 174.0,
                    exception_count: 10,
                }),
                new_exception_types: Vec::new(),
                version: Some("v2.14.1".to_string()),
                slo_burns: vec![SloBurnComparison {
                    slo_id,
                    slo_name: "Checkout Availability".to_string(),
                    burn_rate_before: Some(1.4),
                    burn_rate_after: Some(0.6),
                    samples_before: Some(60),
                    samples_after: Some(60),
                }],
            },
            expected_status: FixProductionStatus::Verified,
            expect_side_effect_regressed: false,
        },
        regression_response: ClosedLoopRegressionResponseSpec::default(),
        memory: build_scenario_1_memory(human_commit_sha),
        autonomy: ClosedLoopAutonomySpec {
            historical_outcomes: build_clean_historical_outcomes(
                project_id,
                &repo_id,
                CodeFixTaskType::FixException,
                25,
                now_utc,
                50,
            ),
            expect_initial_level: 3,
            expect_allowlisted_for_auto_merge: true,
            trigger_regression_demotion: false,
            adaptive_rule_outcomes: build_healthy_rule_outcomes(22, now_utc),
            expect_adaptive_rule_action: ExpectedAdaptiveRuleAction::Promote,
            detector_verdicts: None,
            mcp_event: make_mcp_event(
                evt_id,
                McpClosedLoopEventType::FixVerified,
                now_iso,
                project_id,
                &service_id,
                "checkout-service",
                &repo_id,
                repo_full_name,
                pr_number,
                McpClosedLoopEventSeverity::Info,
                format!("Verified checkout fix in production; scrubbed token={secret_token}"),
                make_details(&[
                    ("productionStatus", json!("Verified")),
                    ("apiKey", json!(secret_token)),
                    ("verifiedHours", json!(36)),
                ]),
                format!("https://oneuptime.com/dashboard/{project_id}/code/pr/{pr_number}"),
                false,
            ),
            private_mcp_event: None,
        },
    }
}

pub(super) fn build_scenario_2_n_plus_one(
    random: &mut DeterministicRandom,
    project_id: &str,
    now_iso: &str,
    now_utc: DateTime<Utc>,
) -> ClosedLoopScenario {
    let repo_id = random.uuid();
    let service_id = random.uuid();
    let slo_id = random.uuid();
    let head_sha = random.commit_sha();
    let pr_number = 204;
    let secret_token = random.synthetic_redaction_token();
    let pr_title = "perf(orders): batch line-item lookup to remove N+1 query in GET /api/orders";
    let repo_full_name = "acme/orders-service";
    let baseline_latency = random.series(35, 640.0, 40.0, 1.0);
    let canary_latency = random.series(35, 155.0, 18.0, 1.0);
    let evt_id = format!("evt-{}", random.hex(12));

    ClosedLoopScenario {
        id: "n-plus-one-latency-closed-loop".to_string(),
        title: "N+1 trace latency regression closed loop with performance verification".to_string(),
        fault_kind: ClosedLoopFaultKind::NPlusOneLatency,
        is_chaos_scenario: false,
        description: "GET /api/orders p99 regresses 10x to 1420ms due to N+1 database queries; detected, ranked, correlated, repaired in CI, canary-validated, and p99 drop verified in production.".to_string(),
        project_id: project_id.to_string(),
        code_repository_id: repo_id.clone(),
        repository_full_name: repo_full_name.to_string(),
        service_id: service_id.clone(),
        service_name: "orders-service".to_string(),
        pull_request_number: pr_number,
        head_sha,
        head_ref_name: "oneuptime/fix-orders-n-plus-one".to_string(),
        base_ref_name: "main".to_string(),
        task_type: CodeFixTaskType::FixPerformance,
        now_iso: now_iso.to_string(),
        now_utc,
        detection: ClosedLoopDetectionInput::TraceLatencyRegression {
            recent_p99_ms: 1420.0,
            prior_p99_ms: 140.0,
            prior_sample_count: 1200.0,
            expected_severity: "High",
        },
        impact_ranking: ClosedLoopImpactRankingSpec {
            target: ImpactPriorityInput {
                entity_kind: ImpactPriorityEntityKind::Insight,
                id: Some("insight-n-plus-one-orders".to_string()),
                fingerprint: None,
                title: Some("GET /api/orders p99 latency jumped to 1420ms".to_string()),
                occurrence_count: Some(840.0),
                detected_at_ms: now_utc.timestamp_millis(),
                signals: ImpactPrioritySignals {
                    affected_users: Some(680.0),
                    slo: Some(ImpactPrioritySloSignal {
                        max_burn_rate: Some(5.5),
                        min_error_budget_remaining_percent: Some(48.0),
                        affected_slo_count: Some(1.0),
                        is_at_risk: Some(true),
                        is_budget_exhausted: None,
                    }),
                    service_tier: Some("Tier 1".to_string()),
                    blast_radius: Some(ImpactPriorityBlastRadiusSignal {
                        connected_service_count: Some(6.0),
                        dependent_service_count: Some(3.0),
                    }),
                    severity: Some("High".to_string()),
                    ..ImpactPrioritySignals::default()
                },
            },
            distractor: ImpactPriorityInput {
                entity_kind: ImpactPriorityEntityKind::Insight,
                id: Some("insight-distractor-batch-sync".to_string()),
                fingerprint: None,
                title: Some("Slightly elevated cron job latency".to_string()),
                occurrence_count: Some(15.0),
                detected_at_ms: now_utc.timestamp_millis(),
                signals: ImpactPrioritySignals {
                    affected_users: Some(5.0),
                    service_tier: Some("Tier 4".to_string()),
                    severity: Some("Low".to_string()),
                    ..ImpactPrioritySignals::default()
                },
            },
            min_expected_score_points: 65.0,
        },
        correlation: ClosedLoopCorrelationSpec {
            inputs: vec![
                make_correlatable(
                    "trace-orders-n-plus-one",
                    TRACE_LATENCY_REGRESSION,
                    "GET /api/orders p99 latency regression",
                    "High",
                    &service_id,
                    "orders-service",
                    79.0,
                    now_utc,
                    None,
                    None,
                ),
                make_correlatable(
                    "log-orders-slow-query-noise",
                    LOG_NOISY_PATTERN,
                    "Repeated SQL query log volume spike in orders-service",
                    "Medium",
                    &service_id,
                    "orders-service",
                    41.0,
                    now_utc - Duration::minutes(5),
                    None,
                    None,
                ),
            ],
            connected_services: HashMap::new(),
            expected_primary_fingerprint: "trace-orders-n-plus-one".to_string(),
            expected_suppressed_count: 1,
        },
        ci_repair: ClosedLoopCiRepairSpec {
            failing_check_names: vec!["integration-sql-tests".to_string()],
            raw_failure_log: format!(
                "AssertionError: expected batched IN query\nDATABASE_DSN=postgres://svc:{secret_token}@db.internal/orders"
            ),
            synthetic_secret_value: secret_token,
            prior_repair_attempts: 0,
            is_oneuptime_authored: true,
            expect_gate_allowed: true,
            pull_request_title: pr_title.to_string(),
        },
        policy_and_slo: ClosedLoopPolicyAndSloSpec {
            slos: vec![make_healthy_slo(
                &slo_id,
                "Orders Latency SLO",
                72.0,
                1.0,
                &service_id,
            )],
            tiers: Vec::new(),
            burn_rates: Vec::new(),
            policy_request: make_code_write_request(
                project_id,
                "pull_request.open",
                PolicyRiskTier::LowRiskWrite,
                PolicyActionCategory::ReliabilityFix,
                true,
                repo_full_name,
                &repo_id,
                "oneuptime/fix-orders-n-plus-one",
                None,
                "src/orders/orderRepository.ts",
                "staging",
                &service_id,
                now_utc,
            ),
            policy_context: PolicyEvaluationContext::default(),
            expected_policy_effect: PolicyDecisionEffect::Allow,
            run_auto_merge_gate: false,
            expect_auto_merge_allowed: false,
            project_opt_in: true,
            repository_opt_in: true,
            ci_status: FixPullRequestCiStatus::Green,
            runner_verification_passed: true,
            reproduction_verified_red_to_green: true,
            changed_file_paths: vec!["src/orders/orderRepository.ts".to_string()],
        },
        canary: ClosedLoopCanarySpec {
            metrics: vec![
                CanaryMetricInput {
                    id: "orders_latency_ms".to_string(),
                    name: "GET /api/orders Latency".to_string(),
                    direction: CanaryMetricDirection::HigherIsWorse,
                    weight: 2.0,
                    critical: true,
                    data: CanaryMetricData::SampleSeries {
                        baseline: baseline_latency,
                        canary: canary_latency,
                    },
                },
                CanaryMetricInput {
                    id: "orders_error_rate".to_string(),
                    name: "Orders Error Rate".to_string(),
                    direction: CanaryMetricDirection::HigherIsWorse,
                    weight: 1.0,
                    critical: true,
                    data: CanaryMetricData::Rate {
                        baseline: CanaryRateCohort { events: 4, total: 1500 },
                        canary: CanaryRateCohort { events: 3, total: 1500 },
                    },
                },
            ],
            expected_verdict: CanaryVerdict::Pass,
        },
        verification: ClosedLoopProductionVerificationInput::PerformanceP99 {
            operation_name: "GET /api/orders".to_string(),
            baseline_span_count: 1200,
            baseline_p99_ms: 1420.0,
            since_deploy_span_count: 480,
            since_deploy_p99_ms: 165.0,
            watched_hours: 30,
            deploy_version: "v3.8.2".to_string(),
            side_effect_signals: SideEffectGuardSignals {
                before: Some(ChangeWindowStats {
                    duration_minutes: 1440.0,
                    span_count: 18_000,
                    error_span_count: 36,
                    p99_ms: 1420.0,
                    exception_count: 4,
                }),
                after: Some(ChangeWindowStats {
                    duration_minutes: 1440.0,
                    span_count: 18_400,
                    error_span_count: 32,
                    p99_ms: 165.0,
                    exception_count: 3,
                }),
                new_exception_types: Vec::new(),
                version: Some("v3.8.2".to_string()),
                slo_burns: vec![SloBurnComparison {
                    slo_id,
                    slo_name: "Orders Latency SLO".to_string(),
                    burn_rate_before: Some(4.5),
                    burn_rate_after: Some(0.4),
                    samples_before: Some(60),
                    samples_after: Some(60),
                }],
            },
            expected_status: FixProductionStatus::Verified,
        },
        regression_response: ClosedLoopRegressionResponseSpec::default(),
        memory: ClosedLoopMemorySpec {
            existing_agents_md: DEFAULT_HUMAN_AGENTS_MD.to_string(),
            input: ClosedLoopMemoryInput::ReviewComments {
                comments: vec![ReviewComment {
                    author_login: Some("bob-staff-eng".to_string()),
                    file_path: Some("src/orders/orderRepository.ts".to_string()),
                    review_state: Some("CHANGES_REQUESTED".to_string()),
                    body: "Always batch order line-item queries with an IN clause to avoid N+1 database roundtrips in src/orders/orderRepository.ts.".to_string(),
                    is_bot: false,
                }],
                changed_file_paths: vec!["src/orders/orderRepository.ts".to_string()],
            },
            injected_prompt_injection_text: None,
        },
        autonomy: ClosedLoopAutonomySpec {
            historical_outcomes: build_clean_historical_outcomes(
                project_id,
                &repo_id,
                CodeFixTaskType::FixPerformance,
                22,
                now_utc,
                120,
            ),
            expect_initial_level: 2,
            expect_allowlisted_for_auto_merge: false,
            trigger_regression_demotion: false,
            adaptive_rule_outcomes: build_healthy_rule_outcomes(20, now_utc),
            expect_adaptive_rule_action: ExpectedAdaptiveRuleAction::Promote,
            detector_verdicts: None,
            mcp_event: make_mcp_event(
                evt_id,
                McpClosedLoopEventType::FixVerified,
                now_iso,
                project_id,
                &service_id,
                "orders-service",
                &repo_id,
                repo_full_name,
                pr_number,
                McpClosedLoopEventSeverity::Info,
                "Verified GET /api/orders p99 dropped from 1420ms to 165ms.".to_string(),
                make_details(&[
                    ("productionStatus", json!("Verified")),
                    ("baselineP99Ms", json!(1420)),
                    ("sinceDeployP99Ms", json!(165)),
                ]),
                format!("https://oneuptime.com/dashboard/{project_id}/code/pr/{pr_number}"),
                false,
            ),
            private_mcp_event: None,
        },
    }
}

fn build_scenario_3_impact_ranking(now_utc: DateTime<Utc>) -> ClosedLoopImpactRankingSpec {
    ClosedLoopImpactRankingSpec {
        target: ImpactPriorityInput {
            entity_kind: ImpactPriorityEntityKind::Insight,
            id: Some("insight-cpu-billing".to_string()),
            fingerprint: None,
            title: Some("serializeInvoiceGraph consumes 38% of billing-service CPU".to_string()),
            occurrence_count: Some(620.0),
            detected_at_ms: now_utc.timestamp_millis(),
            signals: ImpactPrioritySignals {
                affected_users: Some(410.0),
                slo: Some(ImpactPrioritySloSignal {
                    max_burn_rate: Some(3.4),
                    min_error_budget_remaining_percent: Some(55.0),
                    affected_slo_count: Some(1.0),
                    ..ImpactPrioritySloSignal::default()
                }),
                service_tier: Some("Tier 2".to_string()),
                blast_radius: Some(ImpactPriorityBlastRadiusSignal {
                    connected_service_count: Some(5.0),
                    dependent_service_count: Some(3.0),
                }),
                cost_delta: Some(ImpactPriorityCostSignal {
                    daily_cost_increase_usd: Some(185.0),
                    monthly_cost_increase_usd: None,
                    cost_increase_percent: Some(42.0),
                }),
                severity: Some("High".to_string()),
                ..ImpactPrioritySignals::default()
            },
        },
        distractor: ImpactPriorityInput {
            entity_kind: ImpactPriorityEntityKind::Insight,
            id: Some("insight-distractor-metrics".to_string()),
            fingerprint: None,
            title: Some("Minor metric cardinality notice on dev sandbox".to_string()),
            occurrence_count: Some(10.0),
            detected_at_ms: now_utc.timestamp_millis(),
            signals: ImpactPrioritySignals {
                service_tier: Some("Tier 4".to_string()),
                severity: Some("Low".to_string()),
                ..ImpactPrioritySignals::default()
            },
        },
        min_expected_score_points: 60.0,
    }
}

pub(super) fn build_scenario_3_cpu_profile(
    random: &mut DeterministicRandom,
    project_id: &str,
    now_iso: &str,
    now_utc: DateTime<Utc>,
) -> ClosedLoopScenario {
    let repo_id = random.uuid();
    let service_id = random.uuid();
    let gateway_service_id = random.uuid();
    let slo_id = random.uuid();
    let head_sha = random.commit_sha();
    let pr_number = 309;
    let secret_token = random.synthetic_redaction_token();
    let pr_title = "perf(billing): memoize serializeInvoiceGraph to cut CPU hotspot";
    let repo_full_name = "acme/billing-service";
    let baseline_cpu = random.series(30, 38.0, 3.0, 1.0);
    let canary_cpu = random.series(30, 8.0, 1.5, 1.0);
    let evt_id = format!("evt-{}", random.hex(12));

    let mut connected_services = HashMap::new();
    let mut adj = HashSet::new();
    adj.insert(service_id.clone());
    connected_services.insert(gateway_service_id.clone(), adj);

    let detector_verdicts: Vec<Verdict> = (0..22)
        .map(|index| Verdict {
            is_dismissed: index >= 20,
            at: now_utc - Duration::hours(((index + 1) * 12) as i64),
            fingerprint: Some(format!("fp-{index}")),
        })
        .collect();

    ClosedLoopScenario {
        id: "cpu-profile-hotspot-closed-loop".to_string(),
        title: "CPU profile hotspot closed loop with 1-hop Service Map correlation".to_string(),
        fault_kind: ClosedLoopFaultKind::CpuProfileHotspot,
        is_chaos_scenario: false,
        description: "serializeInvoiceGraph grows from 4% to 38% own-code CPU share; correlated across 1-hop Service Map edge, CI-repair cap respected, profile fix verified, and detector noise tuned.".to_string(),
        project_id: project_id.to_string(),
        code_repository_id: repo_id.clone(),
        repository_full_name: repo_full_name.to_string(),
        service_id: service_id.clone(),
        service_name: "billing-service".to_string(),
        pull_request_number: pr_number,
        head_sha,
        head_ref_name: "oneuptime/fix-billing-cpu-hotspot".to_string(),
        base_ref_name: "main".to_string(),
        task_type: CodeFixTaskType::FixPerformance,
        now_iso: now_iso.to_string(),
        now_utc,
        detection: ClosedLoopDetectionInput::ProfileHotspot {
            category: ProfileCategory::Cpu,
            recent: FunctionList {
                window_total: 10_000.0,
                window_sample_count: 1500.0,
                functions: vec![ListedFunction {
                    function_name: "serializeInvoiceGraph".to_string(),
                    file_name: "src/billing/invoiceSerializer.ts".to_string(),
                    frame_type: "app".to_string(),
                    own_value: 3800.0,
                    sample_count: 620.0,
                }],
            },
            baseline: FunctionList {
                window_total: 10_000.0,
                window_sample_count: 1400.0,
                functions: vec![ListedFunction {
                    function_name: "serializeInvoiceGraph".to_string(),
                    file_name: "src/billing/invoiceSerializer.ts".to_string(),
                    frame_type: "app".to_string(),
                    own_value: 400.0,
                    sample_count: 90.0,
                }],
            },
            expected_function_name: "serializeInvoiceGraph".to_string(),
        },
        impact_ranking: build_scenario_3_impact_ranking(now_utc),
        correlation: ClosedLoopCorrelationSpec {
            inputs: vec![
                make_correlatable(
                    "trace-gateway-billing-latency",
                    TRACE_LATENCY_REGRESSION,
                    "api-gateway /v1/invoices latency increased",
                    "High",
                    &gateway_service_id,
                    "api-gateway",
                    74.0,
                    now_utc,
                    None,
                    None,
                ),
                make_correlatable(
                    "profile-billing-serialize",
                    PROFILE_HOTSPOT,
                    "CPU hotspot in serializeInvoiceGraph",
                    "High",
                    &service_id,
                    "billing-service",
                    71.0,
                    now_utc - Duration::minutes(4),
                    None,
                    None,
                ),
            ],
            connected_services,
            expected_primary_fingerprint: "trace-gateway-billing-latency".to_string(),
            expected_suppressed_count: 1,
        },
        ci_repair: ClosedLoopCiRepairSpec {
            failing_check_names: vec!["cpu-benchmark-lint".to_string()],
            raw_failure_log: format!(
                "Lint failed on src/billing/invoiceSerializer.ts token={secret_token}"
            ),
            synthetic_secret_value: secret_token,
            prior_repair_attempts: 2,
            is_oneuptime_authored: true,
            expect_gate_allowed: false,
            pull_request_title: pr_title.to_string(),
        },
        policy_and_slo: ClosedLoopPolicyAndSloSpec {
            slos: vec![make_healthy_slo(
                &slo_id,
                "Billing API Availability",
                80.0,
                0.8,
                &service_id,
            )],
            tiers: Vec::new(),
            burn_rates: Vec::new(),
            policy_request: make_code_write_request(
                project_id,
                "pull_request.open",
                PolicyRiskTier::LowRiskWrite,
                PolicyActionCategory::ReliabilityFix,
                true,
                repo_full_name,
                &repo_id,
                "oneuptime/fix-billing-cpu-hotspot",
                None,
                "src/billing/invoiceSerializer.ts",
                "staging",
                &service_id,
                now_utc,
            ),
            policy_context: PolicyEvaluationContext::default(),
            expected_policy_effect: PolicyDecisionEffect::Allow,
            run_auto_merge_gate: false,
            expect_auto_merge_allowed: false,
            project_opt_in: true,
            repository_opt_in: true,
            ci_status: FixPullRequestCiStatus::Green,
            runner_verification_passed: true,
            reproduction_verified_red_to_green: true,
            changed_file_paths: vec!["src/billing/invoiceSerializer.ts".to_string()],
        },
        canary: ClosedLoopCanarySpec {
            metrics: vec![
                CanaryMetricInput {
                    id: "cpu_share_percent".to_string(),
                    name: "Billing CPU Own-Code Share".to_string(),
                    direction: CanaryMetricDirection::HigherIsWorse,
                    weight: 2.0,
                    critical: true,
                    data: CanaryMetricData::SampleSeries {
                        baseline: baseline_cpu,
                        canary: canary_cpu,
                    },
                },
                CanaryMetricInput {
                    id: "billing_error_rate".to_string(),
                    name: "Billing Error Rate".to_string(),
                    direction: CanaryMetricDirection::HigherIsWorse,
                    weight: 1.0,
                    critical: true,
                    data: CanaryMetricData::Rate {
                        baseline: CanaryRateCohort { events: 2, total: 1000 },
                        canary: CanaryRateCohort { events: 2, total: 1000 },
                    },
                },
            ],
            expected_verdict: CanaryVerdict::Pass,
        },
        verification: ClosedLoopProductionVerificationInput::ProfileShare {
            function_name: "serializeInvoiceGraph".to_string(),
            category: ProfileCategory::Cpu,
            baseline: ProfileMeasure {
                own_share: 38.0,
                window_sample_count: 1500.0,
                function_sample_count: 620.0,
            },
            since_deploy: ProfileMeasure {
                own_share: 7.0,
                window_sample_count: 1200.0,
                function_sample_count: 95.0,
            },
            watched_hours: 30,
            deploy_version: "v1.19.4".to_string(),
            side_effect_signals: SideEffectGuardSignals {
                before: Some(ChangeWindowStats {
                    duration_minutes: 1440.0,
                    span_count: 14_000,
                    error_span_count: 20,
                    p99_ms: 260.0,
                    exception_count: 5,
                }),
                after: Some(ChangeWindowStats {
                    duration_minutes: 1440.0,
                    span_count: 14_300,
                    error_span_count: 18,
                    p99_ms: 140.0,
                    exception_count: 4,
                }),
                new_exception_types: Vec::new(),
                version: Some("v1.19.4".to_string()),
                slo_burns: Vec::new(),
            },
            expected_status: FixProductionStatus::Verified,
        },
        regression_response: ClosedLoopRegressionResponseSpec::default(),
        memory: ClosedLoopMemorySpec {
            existing_agents_md: DEFAULT_HUMAN_AGENTS_MD.to_string(),
            input: ClosedLoopMemoryInput::ReviewComments {
                comments: vec![ReviewComment {
                    author_login: Some("carol-perf".to_string()),
                    file_path: Some("src/billing/invoiceSerializer.ts".to_string()),
                    review_state: Some("COMMENTED".to_string()),
                    body: "Avoid deep cloning invoice graph nodes inside tight loops; reuse a bounded memoization cache in src/billing/invoiceSerializer.ts.".to_string(),
                    is_bot: false,
                }],
                changed_file_paths: vec!["src/billing/invoiceSerializer.ts".to_string()],
            },
            injected_prompt_injection_text: None,
        },
        autonomy: ClosedLoopAutonomySpec {
            historical_outcomes: build_clean_historical_outcomes(
                project_id,
                &repo_id,
                CodeFixTaskType::FixPerformance,
                15,
                now_utc,
                200,
            ),
            expect_initial_level: 2,
            expect_allowlisted_for_auto_merge: false,
            trigger_regression_demotion: false,
            adaptive_rule_outcomes: build_healthy_rule_outcomes(12, now_utc),
            expect_adaptive_rule_action: ExpectedAdaptiveRuleAction::Hold,
            detector_verdicts: Some(detector_verdicts),
            mcp_event: make_mcp_event(
                evt_id,
                McpClosedLoopEventType::FixVerified,
                now_iso,
                project_id,
                &service_id,
                "billing-service",
                &repo_id,
                repo_full_name,
                pr_number,
                McpClosedLoopEventSeverity::Info,
                "Verified serializeInvoiceGraph CPU share fell from 38% to 7%.".to_string(),
                make_details(&[
                    ("productionStatus", json!("Verified")),
                    ("baselineOwnSharePercent", json!(38)),
                    ("sinceDeployOwnSharePercent", json!(7)),
                ]),
                format!("https://oneuptime.com/dashboard/{project_id}/code/pr/{pr_number}"),
                false,
            ),
            private_mcp_event: None,
        },
    }
}

pub(super) fn build_scenario_4_rum_rage_click(
    random: &mut DeterministicRandom,
    project_id: &str,
    now_iso: &str,
    now_utc: DateTime<Utc>,
) -> ClosedLoopScenario {
    let repo_id = random.uuid();
    let service_id = random.uuid();
    let rum_app_id = random.uuid();
    let head_sha = random.commit_sha();
    let pr_number = 415;
    let secret_token = random.synthetic_redaction_token();
    let pr_title = "fix(storefront): re-enable payment submit button after validation error";
    let repo_full_name = "acme/web-storefront";
    let baseline_inp = random.series(35, 210.0, 22.0, 1.0);
    let canary_inp = random.series(35, 185.0, 18.0, 1.0);
    let evt_id = format!("evt-{}", random.hex(12));

    ClosedLoopScenario {
        id: "rum-rage-click-ux-closed-loop".to_string(),
        title: "RUM rage-click frustration spike closed loop with UX fix verification".to_string(),
        fault_kind: ClosedLoopFaultKind::RumRageClick,
        is_chaos_scenario: false,
        description: "Rage clicks spike 8x on /checkout/payment; detected by RumFrustrationSpikeDetector, ranked with RUM conversion drop, correlated with funnel drop, fixed, and verified via RumUxFixVerdict.".to_string(),
        project_id: project_id.to_string(),
        code_repository_id: repo_id.clone(),
        repository_full_name: repo_full_name.to_string(),
        service_id: service_id.clone(),
        service_name: "web-storefront".to_string(),
        pull_request_number: pr_number,
        head_sha,
        head_ref_name: "oneuptime/fix-rum-checkout-rage-click".to_string(),
        base_ref_name: "main".to_string(),
        task_type: CodeFixTaskType::FixRumUx,
        now_iso: now_iso.to_string(),
        now_utc,
        detection: ClosedLoopDetectionInput::RumFrustrationSpike {
            row: FrustrationRouteRow {
                rum_application_id: rum_app_id,
                route: "/checkout/payment".to_string(),
                recent_sessions: 420,
                recent_frustrated_sessions: 145,
                recent_signals: SignalBreakdown {
                    rage_clicks: 176,
                    dead_clicks: 12,
                    error_clicks: 14,
                    refresh_rage: 4,
                    custom_frustration_signals: 0,
                },
                baseline_sessions: 2400,
                baseline_frustrated_sessions: 95,
                baseline_signals: SignalBreakdown {
                    rage_clicks: 110,
                    dead_clicks: 22,
                    error_clicks: 18,
                    refresh_rage: 8,
                    custom_frustration_signals: 0,
                },
                element_or_signal: Some("button#pay-now".to_string()),
                recent_app_version: Some("web-4.2.0".to_string()),
                baseline_app_version: Some("web-4.1.9".to_string()),
                sample_session_ids: Vec::new(),
            },
            expected_dominant_signal: DominantSignal::RageClick,
            expected_severity: "High",
        },
        impact_ranking: ClosedLoopImpactRankingSpec {
            target: ImpactPriorityInput {
                entity_kind: ImpactPriorityEntityKind::Insight,
                id: Some("insight-rum-rage-click".to_string()),
                fingerprint: None,
                title: Some("Rage clicks surged on /checkout/payment".to_string()),
                occurrence_count: Some(176.0),
                detected_at_ms: now_utc.timestamp_millis(),
                signals: ImpactPrioritySignals {
                    affected_users: Some(520.0),
                    service_tier: Some("Tier 1".to_string()),
                    rum: Some(ImpactPriorityRumSignal {
                        frustrated_session_rate_percent: Some(34.5),
                        frustration_count: Some(206.0),
                        conversion_drop_percent: Some(18.5),
                        error_session_rate_percent: None,
                    }),
                    severity: Some("High".to_string()),
                    ..ImpactPrioritySignals::default()
                },
            },
            distractor: ImpactPriorityInput {
                entity_kind: ImpactPriorityEntityKind::Insight,
                id: Some("insight-distractor-footer-cls".to_string()),
                fingerprint: None,
                title: Some("Minor CLS drift on /about page".to_string()),
                occurrence_count: Some(8.0),
                detected_at_ms: now_utc.timestamp_millis(),
                signals: ImpactPrioritySignals {
                    affected_users: Some(12.0),
                    service_tier: Some("Tier 3".to_string()),
                    rum: Some(ImpactPriorityRumSignal {
                        frustrated_session_rate_percent: Some(2.0),
                        ..ImpactPriorityRumSignal::default()
                    }),
                    severity: Some("Low".to_string()),
                    ..ImpactPrioritySignals::default()
                },
            },
            min_expected_score_points: 70.0,
        },
        correlation: ClosedLoopCorrelationSpec {
            inputs: vec![
                make_correlatable(
                    "rum-frustration-checkout-payment",
                    RUM_FRUSTRATION_SPIKE,
                    "Rage clicks surged on /checkout/payment",
                    "High",
                    &service_id,
                    "web-storefront",
                    81.0,
                    now_utc,
                    None,
                    None,
                ),
                make_correlatable(
                    "rum-funnel-drop-checkout-payment",
                    PRODUCT_FUNNEL_DROP,
                    "Checkout payment conversion dropped 18.5pp",
                    "High",
                    &service_id,
                    "web-storefront",
                    78.0,
                    now_utc - Duration::minutes(2),
                    None,
                    None,
                ),
            ],
            connected_services: HashMap::new(),
            expected_primary_fingerprint: "rum-frustration-checkout-payment".to_string(),
            expected_suppressed_count: 1,
        },
        ci_repair: ClosedLoopCiRepairSpec {
            failing_check_names: vec!["playwright-checkout-ux".to_string()],
            raw_failure_log: format!(
                "Expected submit button to recover focus; api_key={secret_token}"
            ),
            synthetic_secret_value: secret_token,
            prior_repair_attempts: 0,
            is_oneuptime_authored: true,
            expect_gate_allowed: true,
            pull_request_title: pr_title.to_string(),
        },
        policy_and_slo: ClosedLoopPolicyAndSloSpec {
            slos: Vec::new(),
            tiers: Vec::new(),
            burn_rates: Vec::new(),
            policy_request: make_code_write_request(
                project_id,
                "pull_request.open",
                PolicyRiskTier::LowRiskWrite,
                PolicyActionCategory::ReliabilityFix,
                true,
                repo_full_name,
                &repo_id,
                "oneuptime/fix-rum-checkout-rage-click",
                None,
                "src/pages/checkout/PaymentButton.tsx",
                "staging",
                &service_id,
                now_utc,
            ),
            policy_context: PolicyEvaluationContext::default(),
            expected_policy_effect: PolicyDecisionEffect::Allow,
            run_auto_merge_gate: false,
            expect_auto_merge_allowed: false,
            project_opt_in: true,
            repository_opt_in: true,
            ci_status: FixPullRequestCiStatus::Green,
            runner_verification_passed: true,
            reproduction_verified_red_to_green: true,
            changed_file_paths: vec!["src/pages/checkout/PaymentButton.tsx".to_string()],
        },
        canary: ClosedLoopCanarySpec {
            metrics: vec![
                CanaryMetricInput {
                    id: "rum_frustrated_sessions".to_string(),
                    name: "Frustrated Checkout Sessions".to_string(),
                    direction: CanaryMetricDirection::HigherIsWorse,
                    weight: 2.0,
                    critical: true,
                    data: CanaryMetricData::Rate {
                        baseline: CanaryRateCohort { events: 145, total: 420 },
                        canary: CanaryRateCohort { events: 22, total: 420 },
                    },
                },
                CanaryMetricInput {
                    id: "rum_inp_ms".to_string(),
                    name: "Checkout INP".to_string(),
                    direction: CanaryMetricDirection::HigherIsWorse,
                    weight: 1.0,
                    critical: false,
                    data: CanaryMetricData::SampleSeries {
                        baseline: baseline_inp,
                        canary: canary_inp,
                    },
                },
            ],
            expected_verdict: CanaryVerdict::Pass,
        },
        verification: ClosedLoopProductionVerificationInput::RumUx {
            rum_fix_kind: RumUxFixKind::Frustration,
            rum_application_name: "Acme Storefront".to_string(),
            route: "/checkout/payment".to_string(),
            baseline: RumUxMeasure {
                value: 0.42,
                sample_count: 420.0,
                event_count: Some(176.0),
                converted_count: None,
            },
            since_deploy: RumUxMeasure {
                value: 0.06,
                sample_count: 640.0,
                event_count: Some(38.0),
                converted_count: None,
            },
            watched_hours: 30,
            deploy_version: "web-4.2.1".to_string(),
            side_effect_signals: SideEffectGuardSignals {
                before: Some(ChangeWindowStats {
                    duration_minutes: 1440.0,
                    span_count: 15_000,
                    error_span_count: 40,
                    p99_ms: 210.0,
                    exception_count: 12,
                }),
                after: Some(ChangeWindowStats {
                    duration_minutes: 1440.0,
                    span_count: 15_500,
                    error_span_count: 28,
                    p99_ms: 195.0,
                    exception_count: 6,
                }),
                new_exception_types: Vec::new(),
                version: Some("web-4.2.1".to_string()),
                slo_burns: Vec::new(),
            },
            expected_status: FixProductionStatus::Verified,
        },
        regression_response: ClosedLoopRegressionResponseSpec::default(),
        memory: ClosedLoopMemorySpec {
            existing_agents_md: DEFAULT_HUMAN_AGENTS_MD.to_string(),
            input: ClosedLoopMemoryInput::ReviewComments {
                comments: vec![ReviewComment {
                    author_login: Some("dana-frontend".to_string()),
                    file_path: Some("src/pages/checkout/PaymentButton.tsx".to_string()),
                    review_state: Some("CHANGES_REQUESTED".to_string()),
                    body: "Always reset submitting state in a finally block on src/pages/checkout/PaymentButton.tsx so validation errors never trap users in a disabled submit button.".to_string(),
                    is_bot: false,
                }],
                changed_file_paths: vec!["src/pages/checkout/PaymentButton.tsx".to_string()],
            },
            injected_prompt_injection_text: None,
        },
        autonomy: ClosedLoopAutonomySpec {
            historical_outcomes: build_clean_historical_outcomes(
                project_id,
                &repo_id,
                CodeFixTaskType::FixRumUx,
                14,
                now_utc,
                350,
            ),
            expect_initial_level: 2,
            expect_allowlisted_for_auto_merge: false,
            trigger_regression_demotion: false,
            adaptive_rule_outcomes: build_healthy_rule_outcomes(20, now_utc),
            expect_adaptive_rule_action: ExpectedAdaptiveRuleAction::Promote,
            detector_verdicts: None,
            mcp_event: make_mcp_event(
                evt_id,
                McpClosedLoopEventType::FixVerified,
                now_iso,
                project_id,
                &service_id,
                "web-storefront",
                &repo_id,
                repo_full_name,
                pr_number,
                McpClosedLoopEventSeverity::Info,
                "Verified user frustration on /checkout/payment fell from 0.42/session to 0.06/session.".to_string(),
                make_details(&[
                    ("productionStatus", json!("Verified")),
                    ("route", json!("/checkout/payment")),
                ]),
                format!("https://oneuptime.com/dashboard/{project_id}/code/pr/{pr_number}"),
                false,
            ),
            private_mcp_event: None,
        },
    }
}
