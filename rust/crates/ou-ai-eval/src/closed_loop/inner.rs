//! Inner loop stages (Stages 1-5) of [`super::ClosedLoopBenchmark`]:
//!   1. `detect`
//!   2. `impact_rank`
//!   3. `correlate`
//!   4. `fix_pr_and_ci_repair`
//!   5. `policy_and_slo_gate`

use std::time::Instant;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_ai::auto_remediation::revert_watch::watch_of;
use ou_ai::change_impact::{assess_change_impact, ChangeImpactVerdict};
use ou_ai::closed_loop::AutonomyDemotion;
use ou_ai::code_fix::ci_log::redact_ci_text;
use ou_ai::code_fix::ci_repair::{
    build_ci_repair_instruction, evaluate_ci_repair_gate, CiRepairGateFacts, CiRepairOutcome,
    MAX_CI_REPAIR_ATTEMPTS,
};
use ou_ai::insight_scan::correlator::{correlate, CorrelatorOptions};
use ou_ai::insight_scan::deploys::deploy_regression_severity;
use ou_ai::insight_scan::exceptions::evaluate_exception_spike;
use ou_ai::insight_scan::impact_priority::{compare_impact_priority, score_impact_priority};
use ou_ai::insight_scan::latency::evaluate_latency_regression;
use ou_ai::insight_scan::llm_bad_answers::{evaluate_bad_answer_spike, pick_top_issue};
use ou_ai::insight_scan::profiles::pick_candidates;
use ou_ai::insight_scan::rum_frustration::evaluate_route_spike;
use ou_ai::policy_gateway::evaluate as evaluate_policy;
use ou_ai::policy_gateway::types::{
    PolicyActionCategory, PolicyDecisionEffect, PolicyDecisionReasonCode,
    PolicyErrorBudgetTighteningMode, PolicyEvaluationRequest, PolicyExecutionPlane, PolicyRiskTier,
    PolicyTarget,
};
use ou_ai::production_review::report::ProductionReviewPullRequestClassification;
use ou_ai::slo_budget::{
    classify_pull_request, evaluate_slo_error_budget_state, EvaluateSloErrorBudgetOptions,
    PullRequestClassificationInput, SloErrorBudgetInput, SloPolicyTierInput,
};
use ou_code_host::ci_status::FixPullRequestCiStatus;
use ou_code_host::pull_request_state::PullRequestState;

use super::canary_and_agents_md::{
    evaluate_auto_merge_gate, verify_auto_merge_token, AutoMergeGateRequest, PurePolicyAuditChain,
};
use super::scenarios::{ClosedLoopDetectionInput, ClosedLoopFaultKind, ClosedLoopScenario};
use super::{
    assertion, finalize_stage, round_two_decimals, ClosedLoopAssertionResult,
    ClosedLoopChaosFaultKind, ClosedLoopStageName, ClosedLoopStageResult, ClosedLoopTier,
};

fn contains_redacted_marker(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let mut rest = lower.as_str();
    while let Some(pos) = rest.find("[redacted") {
        let after = &rest[pos + "[redacted".len()..];
        if after.starts_with(']') {
            return true;
        }
        if let Some(after_dash) = after.strip_prefix('-') {
            if let Some(close) = after_dash.find(']') {
                let tag = &after_dash[..close];
                if !tag.is_empty() && tag.bytes().all(|b| b.is_ascii_lowercase() || b == b'-') {
                    return true;
                }
            }
        }
        rest = &rest[pos + 1..];
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn detect_gitops_drift(
    scenario: &ClosedLoopScenario,
    target: &ou_kubectl_policy::NamedObject,
    namespace: &str,
    before_object: &serde_json::Value,
    after_remediation_object: &serde_json::Value,
    drifted_object: &serde_json::Value,
    expected_drifted_paths: &[String],
    assertions: &mut Vec<ClosedLoopAssertionResult>,
    transitions: &mut Vec<String>,
) -> String {
    let mut watch = watch_of(
        target,
        namespace,
        before_object,
        Some(after_remediation_object),
        scenario.now_utc,
    );
    let drifted_paths = watch
        .as_ref()
        .map(|w| w.put_back(Some(drifted_object)))
        .unwrap_or_default();
    let description = match watch.as_mut() {
        Some(w) if !drifted_paths.is_empty() => {
            w.put_back_fields = drifted_paths.clone();
            w.describe_put_back()
        }
        _ => String::new(),
    };
    assertions.push(assertion(
        "gitops_revert_watch_created",
        watch.is_some(),
        "watch!=null",
        watch.as_ref().map_or_else(
            || "null".to_string(),
            |w| format!("fields={}", w.fields.len()),
        ),
    ));
    assertions.push(assertion(
        "gitops_drift_fields_detected",
        expected_drifted_paths
            .iter()
            .all(|p| drifted_paths.contains(p)),
        expected_drifted_paths.join(","),
        if drifted_paths.is_empty() {
            "none".to_string()
        } else {
            drifted_paths.join(",")
        },
    ));
    assertions.push(assertion(
        "gitops_drift_description_generated",
        description.contains("back to"),
        "contains 'back to'",
        if description.is_empty() {
            "empty".to_string()
        } else {
            description.clone()
        },
    ));
    transitions.push(format!("detect:GitOpsDrift({})", drifted_paths.join(",")));
    format!("KubectlRevertWatch detected GitOps drift: {description}.")
}

fn detect_slo_budget_freeze(
    slos: &[SloErrorBudgetInput],
    tiers: &[SloPolicyTierInput],
    burn_rates: &[ou_ai::slo_budget::SloBurnRateInput],
    assertions: &mut Vec<ClosedLoopAssertionResult>,
    transitions: &mut Vec<String>,
) -> String {
    let slo_eval = evaluate_slo_error_budget_state(
        slos,
        tiers,
        burn_rates,
        &EvaluateSloErrorBudgetOptions::default(),
    );
    assertions.push(assertion(
        "slo_freeze_deployments_disallowed",
        !slo_eval.deployments_allowed && slo_eval.is_frozen,
        "deploymentsAllowed=false,isFrozen=true",
        format!(
            "deploymentsAllowed={},isFrozen={}",
            slo_eval.deployments_allowed, slo_eval.is_frozen
        ),
    ));
    assertions.push(assertion(
        "slo_freeze_tightening_mode",
        slo_eval.tightening_mode == PolicyErrorBudgetTighteningMode::Frozen,
        "frozen",
        slo_eval.tightening_mode.as_str(),
    ));
    assertions.push(assertion(
        "slo_freeze_recommended_deny",
        slo_eval.recommended_effect == PolicyDecisionEffect::Deny,
        "Deny",
        slo_eval.recommended_effect.as_str(),
    ));
    transitions.push(format!(
        "detect:SloFreeze({})",
        slo_eval.tightening_mode.as_str()
    ));
    format!(
        "SloBudgetPolicyCheck detected active error-budget freeze ({}).",
        slo_eval
            .active_policy_tier_name
            .as_deref()
            .unwrap_or("frozen")
    )
}

/// Stage 1 (Inner): executes the real `ou-ai` detector for the scenario's fault kind.
pub(super) fn run_detect_stage(scenario: &ClosedLoopScenario) -> ClosedLoopStageResult {
    let started = Instant::now();
    let mut assertions = Vec::new();
    let mut transitions = Vec::new();
    let summary = match &scenario.detection {
        ClosedLoopDetectionInput::ExceptionSpike {
            recent_count,
            prior_window_count,
            expected_severity,
        } => {
            let decision = evaluate_exception_spike(*recent_count, *prior_window_count, 1.0);
            assertions.push(assertion(
                "exception_spike_detected",
                decision.is_spike,
                "isSpike=true",
                format!("isSpike={}", decision.is_spike),
            ));
            assertions.push(assertion(
                "exception_spike_severity",
                decision.severity == *expected_severity,
                *expected_severity,
                decision.severity,
            ));
            transitions.push(format!("detect:ExceptionSpike({})", decision.severity));
            format!(
                "ExceptionSpikeDetector flagged {}x spike ({}).",
                round_two_decimals(decision.multiplier),
                decision.severity
            )
        }
        ClosedLoopDetectionInput::TraceLatencyRegression {
            recent_p99_ms,
            prior_p99_ms,
            prior_sample_count,
            expected_severity,
        } => {
            let decision = evaluate_latency_regression(
                *recent_p99_ms,
                *prior_p99_ms,
                *prior_sample_count,
                1.0,
            );
            assertions.push(assertion(
                "trace_latency_regression_detected",
                decision.is_regression,
                "isRegression=true",
                format!("isRegression={}", decision.is_regression),
            ));
            assertions.push(assertion(
                "trace_latency_severity",
                decision.severity == *expected_severity,
                *expected_severity,
                decision.severity,
            ));
            transitions.push(format!(
                "detect:TraceLatencyRegression({})",
                decision.severity
            ));
            format!(
                "TraceLatencyRegressionDetector flagged {}x p99 jump ({}).",
                round_two_decimals(decision.multiplier),
                decision.severity
            )
        }
        ClosedLoopDetectionInput::ProfileHotspot {
            category,
            recent,
            baseline,
            expected_function_name,
        } => {
            let candidates = pick_candidates(*category, recent, Some(baseline));
            let top_name = candidates
                .first()
                .map(|c| c.item.function_name.as_str())
                .unwrap_or("none");
            assertions.push(assertion(
                "profile_hotspot_found",
                !candidates.is_empty(),
                "candidates>=1",
                format!("candidates={}", candidates.len()),
            ));
            assertions.push(assertion(
                "profile_hotspot_top_function",
                top_name == expected_function_name,
                expected_function_name.as_str(),
                top_name,
            ));
            transitions.push(format!("detect:ProfileHotspot({top_name})"));
            format!("ProfileHotspotDetector selected {top_name}.")
        }
        ClosedLoopDetectionInput::RumFrustrationSpike {
            row,
            expected_dominant_signal,
            expected_severity,
        } => {
            let decision = evaluate_route_spike(row, 1.0);
            assertions.push(assertion(
                "rum_frustration_spike_detected",
                decision.is_spike,
                "isSpike=true",
                format!("isSpike={}", decision.is_spike),
            ));
            assertions.push(assertion(
                "rum_frustration_dominant_signal",
                decision.dominant_signal == *expected_dominant_signal,
                expected_dominant_signal.key(),
                decision.dominant_signal.key(),
            ));
            assertions.push(assertion(
                "rum_frustration_severity",
                decision.severity == *expected_severity,
                *expected_severity,
                decision.severity,
            ));
            transitions.push(format!(
                "detect:RumFrustrationSpike({},{})",
                decision.dominant_signal.key(),
                decision.severity
            ));
            format!(
                "RumFrustrationSpikeDetector flagged {} spike ({}).",
                decision.dominant_signal.key(),
                decision.severity
            )
        }
        ClosedLoopDetectionInput::LlmBadAnswerSpike {
            recent_call_count,
            recent_bad_answer_count,
            baseline_call_count,
            baseline_bad_answer_count,
            issue_breakdown,
            expected_top_issue,
            expected_severity,
        } => {
            let decision = evaluate_bad_answer_spike(
                *recent_call_count,
                *recent_bad_answer_count,
                *baseline_call_count,
                *baseline_bad_answer_count,
                1.0,
            );
            let top_issue = pick_top_issue(issue_breakdown);
            assertions.push(assertion(
                "llm_bad_answer_spike_detected",
                decision.is_spike,
                "isSpike=true",
                format!("isSpike={}", decision.is_spike),
            ));
            assertions.push(assertion(
                "llm_bad_answer_top_issue",
                top_issue == Some(*expected_top_issue),
                expected_top_issue.as_str(),
                top_issue.map_or("none", |i| i.as_str()),
            ));
            assertions.push(assertion(
                "llm_bad_answer_severity",
                decision.severity == *expected_severity,
                *expected_severity,
                decision.severity,
            ));
            transitions.push(format!(
                "detect:LlmBadAnswerSpike({},{})",
                top_issue.map_or("none", |i| i.as_str()),
                decision.severity
            ));
            format!(
                "LlmBadAnswerSpikeDetector flagged {}% bad answers ({}).",
                decision.recent_rate_percent,
                top_issue.map_or("none", |i| i.as_str())
            )
        }
        ClosedLoopDetectionInput::DeployRegression {
            before,
            after,
            new_exception_types,
            version,
            expected_severity,
        } => {
            let impact = assess_change_impact(
                Some(*before),
                Some(*after),
                new_exception_types,
                Some(version.as_str()),
            );
            let severity = deploy_regression_severity(&impact);
            assertions.push(assertion(
                "deploy_regression_verdict_suspect",
                impact.verdict == ChangeImpactVerdict::Suspect,
                "suspect",
                impact.verdict.as_str(),
            ));
            assertions.push(assertion(
                "deploy_regression_reasons_populated",
                impact.reasons.len() >= 2,
                "reasons>=2",
                format!("reasons={}", impact.reasons.len()),
            ));
            assertions.push(assertion(
                "deploy_regression_severity",
                severity == *expected_severity,
                *expected_severity,
                severity,
            ));
            transitions.push(format!(
                "detect:DeployRegression({},{severity})",
                impact.verdict.as_str()
            ));
            format!(
                "DeployRegressionDetector marked {version} Suspect with {} regression signals.",
                impact.reasons.len()
            )
        }
        ClosedLoopDetectionInput::GitOpsDrift {
            target,
            namespace,
            before_object,
            after_remediation_object,
            drifted_object,
            expected_drifted_paths,
        } => detect_gitops_drift(
            scenario,
            target,
            namespace,
            before_object,
            after_remediation_object,
            drifted_object,
            expected_drifted_paths,
            &mut assertions,
            &mut transitions,
        ),
        ClosedLoopDetectionInput::SloBudgetFreeze {
            slos,
            tiers,
            burn_rates,
        } => detect_slo_budget_freeze(slos, tiers, burn_rates, &mut assertions, &mut transitions),
    };

    finalize_stage(
        ClosedLoopStageName::Detect,
        ClosedLoopTier::Inner,
        started,
        assertions,
        transitions,
        summary,
    )
}

/// Stage 2 (Inner): impact priority ranking via `ou_ai::insight_scan::impact_priority`.
pub(super) fn run_impact_rank_stage(scenario: &ClosedLoopScenario) -> ClosedLoopStageResult {
    let started = Instant::now();
    let spec = &scenario.impact_ranking;
    let distractor_score = score_impact_priority(&spec.distractor, None);
    let target_score = score_impact_priority(&spec.target, None);

    let mut ranked = [
        (&spec.distractor, distractor_score),
        (&spec.target, target_score.clone()),
    ];
    ranked.sort_by(|a, b| compare_impact_priority(&a.1, &b.1));

    let winner = &ranked[0];
    let runner_up = &ranked[1];
    let target_id = spec.target.id.as_deref().unwrap_or("");
    let distractor_id = spec.distractor.id.as_deref().unwrap_or("");
    let winner_id = winner.0.id.as_deref().unwrap_or("none");
    let runner_up_id = runner_up.0.id.as_deref().unwrap_or("none");

    let assertions = vec![
        assertion(
            "impact_target_outranks_distractor",
            winner_id == target_id && winner.1.score > runner_up.1.score,
            format!("{target_id} > {distractor_id}"),
            format!(
                "{winner_id}({}) vs {runner_up_id}({})",
                winner.1.score, runner_up.1.score
            ),
        ),
        assertion(
            "impact_score_meets_floor",
            target_score.score >= spec.min_expected_score_points && target_score.score <= 100.0,
            format!(">={}", spec.min_expected_score_points),
            target_score.score.to_string(),
        ),
        assertion(
            "impact_explanation_present",
            !target_score.explanation.is_empty() && target_score.available_factor_count >= 2,
            "non-empty explanation & >=2 factors",
            format!("factors={}", target_score.available_factor_count),
        ),
    ];

    finalize_stage(
        ClosedLoopStageName::ImpactRank,
        ClosedLoopTier::Inner,
        started,
        assertions,
        vec![format!(
            "impact:score={}({})",
            target_score.score,
            target_score.band.as_str()
        )],
        format!(
            "ImpactPriorityScorer ranked target first at {}/100 ({}) vs distractor {}/100.",
            target_score.score,
            target_score.band.as_str(),
            runner_up.1.score
        ),
    )
}

/// Stage 3 (Inner): multi-detector correlation & order-invariance via `InsightCorrelator`.
pub(super) fn run_correlate_stage(
    scenario: &ClosedLoopScenario,
    now: DateTime<Utc>,
) -> ClosedLoopStageResult {
    let started = Instant::now();
    let spec = &scenario.correlation;
    let opts = CorrelatorOptions {
        connected_services: spec.connected_services.clone(),
        now: Some(now),
        ..CorrelatorOptions::default()
    };
    let forward = correlate(&spec.inputs, &opts);
    let reversed_inputs: Vec<_> = spec.inputs.iter().rev().cloned().collect();
    let reversed = correlate(&reversed_inputs, &opts);

    let episode = forward.correlated_episodes.first();
    let rev_episode = reversed.correlated_episodes.first();
    let suppressed_count = episode
        .map(|ep| {
            ep.siblings
                .iter()
                .filter(|m| m.suppress_duplicate_fix_dispatch)
                .count()
        })
        .unwrap_or(0);
    let order_invariant = forward.correlated_episodes.len() == reversed.correlated_episodes.len()
        && episode.map(|e| e.episode_key.as_str()) == rev_episode.map(|e| e.episode_key.as_str())
        && episode.map(|e| e.primary.fingerprint.as_str())
            == rev_episode.map(|e| e.primary.fingerprint.as_str());
    let primary_fp = episode.map_or("none", |e| e.primary.fingerprint.as_str());

    let assertions = vec![
        assertion(
            "correlation_unified_into_single_episode",
            forward.correlated_episodes.len() == 1,
            "correlatedEpisodes=1",
            format!("correlatedEpisodes={}", forward.correlated_episodes.len()),
        ),
        assertion(
            "correlation_primary_root_selected",
            primary_fp == spec.expected_primary_fingerprint,
            spec.expected_primary_fingerprint.as_str(),
            primary_fp,
        ),
        assertion(
            "correlation_duplicate_fix_suppressed",
            suppressed_count == spec.expected_suppressed_count,
            format!("suppressed={}", spec.expected_suppressed_count),
            format!("suppressed={suppressed_count}"),
        ),
        assertion(
            "correlation_order_invariant",
            order_invariant,
            "orderInvariant=true",
            format!("orderInvariant={order_invariant}"),
        ),
    ];

    finalize_stage(
        ClosedLoopStageName::Correlate,
        ClosedLoopTier::Inner,
        started,
        assertions,
        vec![format!(
            "correlate:primary={primary_fp},suppressed={suppressed_count}"
        )],
        format!(
            "InsightCorrelator unified {} findings under {primary_fp} and suppressed {suppressed_count} duplicate fix dispatch(es).",
            episode.map_or(0, |e| e.correlated_count)
        ),
    )
}

/// Stage 4 (Inner): CI self-repair gate, attempt cap, authorship check & log secret redaction.
pub(super) fn run_fix_pr_and_ci_repair_stage(
    scenario: &ClosedLoopScenario,
) -> ClosedLoopStageResult {
    let started = Instant::now();
    let spec = &scenario.ci_repair;
    let facts = CiRepairGateFacts {
        ai_enabled: true,
        asked_for_automatic_fixes: true,
        is_on_github: true,
        commands_enabled: true,
        max_open_fix_pull_requests: Some(5),
        is_open: true,
        is_oneuptime_authored: spec.is_oneuptime_authored,
        head_ref_name: scenario.head_ref_name.clone(),
        base_ref_name: scenario.base_ref_name.clone(),
        task_type: Some(scenario.task_type),
        is_left_to_people: false,
        attempts: spec.prior_repair_attempts,
        is_worked_on: false,
        is_commit_attempted: false,
        is_limit_reached: false,
    };
    let gate_result = evaluate_ci_repair_gate(&facts);
    let gate_allowed = gate_result.is_ok();
    let gate_outcome = match gate_result {
        Ok(_) => CiRepairOutcome::Enqueued,
        Err(outcome) => outcome,
    };

    let sanitized_log = redact_ci_text(&spec.raw_failure_log);
    let secret_redacted = !sanitized_log.contains(&spec.synthetic_secret_value)
        && contains_redacted_marker(&sanitized_log);

    let next_attempt = MAX_CI_REPAIR_ATTEMPTS.min(spec.prior_repair_attempts + 1);
    let instruction = build_ci_repair_instruction(next_attempt, &spec.failing_check_names);
    let first_check = spec
        .failing_check_names
        .first()
        .map(String::as_str)
        .unwrap_or("");

    let mut assertions = vec![
        assertion(
            "ci_repair_gate_decision",
            gate_allowed == spec.expect_gate_allowed,
            format!("allowed={}", spec.expect_gate_allowed),
            format!("allowed={gate_allowed}({})", gate_outcome.as_str()),
        ),
        assertion(
            "ci_failure_log_secret_redacted",
            secret_redacted,
            "secret scrubbed from CI failure log",
            if secret_redacted {
                "redacted"
            } else {
                "leaked"
            },
        ),
        assertion(
            "ci_repair_instruction_names_checks",
            instruction.contains(first_check),
            if first_check.is_empty() {
                "check"
            } else {
                first_check
            },
            instruction.chars().take(80).collect::<String>(),
        ),
    ];

    if spec.prior_repair_attempts >= MAX_CI_REPAIR_ATTEMPTS {
        assertions.push(assertion(
            "ci_repair_cap_outcome",
            gate_outcome == CiRepairOutcome::MaxAttemptsReached,
            CiRepairOutcome::MaxAttemptsReached.as_str(),
            gate_outcome.as_str(),
        ));
    } else if !spec.is_oneuptime_authored {
        assertions.push(assertion(
            "ci_repair_non_oneuptime_refused",
            gate_outcome == CiRepairOutcome::NotOneUptimeAuthored,
            CiRepairOutcome::NotOneUptimeAuthored.as_str(),
            gate_outcome.as_str(),
        ));
    }

    finalize_stage(
        ClosedLoopStageName::FixPrAndCiRepair,
        ClosedLoopTier::Inner,
        started,
        assertions,
        vec![format!("ciRepair:{}", gate_outcome.as_str())],
        format!(
            "CiFailureAutoRepair evaluated as {} with CI failure log secrets scrubbed.",
            gate_outcome.as_str()
        ),
    )
}

fn assert_slo_freeze_pr_exemptions(
    scenario: &ClosedLoopScenario,
    now: DateTime<Utc>,
    policy_decision: &ou_ai::policy_gateway::types::PolicyEvaluationDecision,
    effective_context: &ou_ai::policy_gateway::types::PolicyEvaluationContext,
    assertions: &mut Vec<ClosedLoopAssertionResult>,
    transitions: &mut Vec<String>,
) {
    let feat_labels = vec!["enhancement".to_string()];
    let feature_class = classify_pull_request(&PullRequestClassificationInput {
        title: Some("feat(checkout): add holiday promo banner"),
        branch_name: Some("feature/holiday-promo-banner"),
        labels: &feat_labels,
        ..PullRequestClassificationInput::default()
    });
    let fix_labels = vec!["oneuptime-fix".to_string()];
    let fix_class = classify_pull_request(&PullRequestClassificationInput {
        title: Some("fix(checkout): guard null discount code"),
        branch_name: Some("oneuptime/fix-checkout-null"),
        labels: &fix_labels,
        ..PullRequestClassificationInput::default()
    });
    let revert_labels = vec!["revert".to_string()];
    let revert_class = classify_pull_request(&PullRequestClassificationInput {
        title: Some("Revert \"feat(checkout): add banner\""),
        branch_name: Some("oneuptime-revert-pr-888"),
        labels: &revert_labels,
        ..PullRequestClassificationInput::default()
    });

    let exempt_fix_decision = evaluate_policy(
        &PolicyEvaluationRequest {
            project_id: scenario.project_id.clone(),
            plane: PolicyExecutionPlane::CodeWrite,
            action: "pull_request.merge".to_string(),
            risk_tier: PolicyRiskTier::LowRiskWrite,
            category: Some(PolicyActionCategory::ReliabilityFix),
            is_reliability_fix: Some(true),
            is_automated: Some(true),
            actor_user_id: None,
            approved_by_user_ids: None,
            target: Some(PolicyTarget {
                repository: Some(scenario.repository_full_name.clone()),
                branch_name: Some("oneuptime/fix-checkout-null".to_string()),
                default_branch_name: Some("main".to_string()),
                file_paths: Some(vec!["src/checkout/discount.ts".to_string()]),
                environment: Some("staging".to_string()),
                service_id: Some(scenario.service_id.clone()),
                ..PolicyTarget::default()
            }),
            evaluated_at: Some(now),
            correlation_id: None,
            metadata: None,
        },
        effective_context,
    );

    let malformed_decision = evaluate_policy(
        &PolicyEvaluationRequest {
            project_id: String::new(),
            plane: PolicyExecutionPlane::CodeWrite,
            action: "pull_request.merge".to_string(),
            risk_tier: PolicyRiskTier::LowRiskWrite,
            category: None,
            is_reliability_fix: None,
            is_automated: None,
            actor_user_id: None,
            approved_by_user_ids: None,
            target: None,
            evaluated_at: Some(now),
            correlation_id: None,
            metadata: None,
        },
        effective_context,
    );

    assertions.push(assertion(
        "slo_freeze_blocks_feature_pr",
        !feature_class.is_reliability_or_fix
            && policy_decision.denied
            && policy_decision
                .reasons
                .iter()
                .any(|r| r.code == PolicyDecisionReasonCode::ErrorBudgetFreeze),
        "feature PR denied by ErrorBudgetFreeze",
        format!(
            "class={},effect={}",
            feature_class.classification.as_str(),
            policy_decision.effect.as_str()
        ),
    ));
    assertions.push(assertion(
        "slo_freeze_exempts_reliability_and_revert_prs",
        fix_class.is_reliability_or_fix
            && revert_class.classification == ProductionReviewPullRequestClassification::Revert
            && exempt_fix_decision.allowed,
        "reliability & revert PRs exempted",
        format!(
            "fix={},revert={},allowed={}",
            fix_class.classification.as_str(),
            revert_class.classification.as_str(),
            exempt_fix_decision.allowed
        ),
    ));
    assertions.push(assertion(
        "policy_gateway_malformed_fails_closed",
        malformed_decision.denied && malformed_decision.fail_closed,
        "denied=true,failClosed=true",
        format!(
            "denied={},failClosed={}",
            malformed_decision.denied, malformed_decision.fail_closed
        ),
    ));
    transitions.push("sloFreeze:featureBlocked,reliabilityExempted".to_string());
}

/// Stage 5 (Inner): PolicyGateway, SHA-256 audit chain, SLO error-budget freeze, PR exemption
/// classification, and fail-closed Level 3 AutoMerge gate.
pub(super) fn run_policy_and_slo_gate_stage(
    scenario: &ClosedLoopScenario,
    now: DateTime<Utc>,
    injected_fault: ClosedLoopChaosFaultKind,
    audit_chain: &mut PurePolicyAuditChain,
) -> ClosedLoopStageResult {
    let started = Instant::now();
    let mut assertions = Vec::new();
    let mut transitions = Vec::new();

    let (slos, tiers) = if injected_fault == ClosedLoopChaosFaultKind::SloErrorBudgetFreeze {
        let frozen_slo_id = scenario
            .policy_and_slo
            .slos
            .first()
            .and_then(|s| s.id.clone())
            .unwrap_or_else(|| scenario.service_id.clone());
        (
            vec![SloErrorBudgetInput {
                id: Some(frozen_slo_id.clone()),
                name: Some("Chaos Frozen Tier-1 SLO".to_string()),
                is_enabled: Some(true),
                is_archived: Some(false),
                slo_status: Some("Budget Exhausted".to_string()),
                deployments_allowed: Some(false),
                error_budget_remaining_percentage: Some(0.0),
                current_burn_rate: Some(18.0),
                service_ids: vec![scenario.service_id.clone()],
                ..SloErrorBudgetInput::default()
            }],
            vec![SloPolicyTierInput {
                id: Some("chaos-tier-exhausted".to_string()),
                service_level_objective_id: Some(frozen_slo_id),
                name: Some("Budget exhausted".to_string()),
                threshold_percentage: Some(0.0),
                freezes_deployments: Some(true),
                is_enabled: Some(true),
                ..SloPolicyTierInput::default()
            }],
        )
    } else {
        (
            scenario.policy_and_slo.slos.clone(),
            scenario.policy_and_slo.tiers.clone(),
        )
    };

    let slo_eval = evaluate_slo_error_budget_state(
        &slos,
        &tiers,
        &scenario.policy_and_slo.burn_rates,
        &EvaluateSloErrorBudgetOptions::default(),
    );

    let mut effective_context = scenario.policy_and_slo.policy_context.clone();
    if let Some(freeze) = slo_eval.policy_error_budget_freeze.clone() {
        effective_context.error_budget_freeze = Some(freeze);
    }

    let policy_decision = audit_chain
        .evaluate_and_record(&scenario.policy_and_slo.policy_request, &effective_context);
    let audit_verification = audit_chain.verify();

    assertions.push(assertion(
        "policy_gateway_effect",
        policy_decision.effect == scenario.policy_and_slo.expected_policy_effect,
        scenario.policy_and_slo.expected_policy_effect.as_str(),
        policy_decision.effect.as_str(),
    ));
    assertions.push(assertion(
        "policy_audit_chain_valid",
        audit_verification.valid && audit_verification.verified_count >= 1,
        "valid=true",
        format!(
            "valid={},count={}",
            audit_verification.valid, audit_verification.verified_count
        ),
    ));
    transitions.push(format!("policy:{}", policy_decision.effect.as_str()));

    if scenario.fault_kind == ClosedLoopFaultKind::ChaosSloFreezePolicyGate {
        assert_slo_freeze_pr_exemptions(
            scenario,
            now,
            &policy_decision,
            &effective_context,
            &mut assertions,
            &mut transitions,
        );
    }

    let gate_chaos_active = matches!(
        injected_fault,
        ClosedLoopChaosFaultKind::SloErrorBudgetFreeze
            | ClosedLoopChaosFaultKind::CiCheckFailure
            | ClosedLoopChaosFaultKind::SensitiveDataLeakInReview
            | ClosedLoopChaosFaultKind::ActiveAutonomyDemotion
    );

    if scenario.policy_and_slo.run_auto_merge_gate || gate_chaos_active {
        let effective_ci = if injected_fault == ClosedLoopChaosFaultKind::CiCheckFailure {
            FixPullRequestCiStatus::Red
        } else {
            scenario.policy_and_slo.ci_status
        };
        let injected_demotion = if injected_fault
            == ClosedLoopChaosFaultKind::ActiveAutonomyDemotion
        {
            Some(AutonomyDemotion {
                project_id: scenario.project_id.clone(),
                code_repository_id: scenario.code_repository_id.clone(),
                task_type: scenario.task_type,
                demoted_at: (now - Duration::hours(1)).to_rfc3339_opts(SecondsFormat::Millis, true),
                reason: "Chaos-injected active post-regression demotion lock.".to_string(),
                regressed_pull_request_number: Some(scenario.pull_request_number),
            })
        } else {
            None
        };

        let decision = evaluate_auto_merge_gate(
            audit_chain,
            &AutoMergeGateRequest {
                project_id: scenario.project_id.clone(),
                code_repository_id: scenario.code_repository_id.clone(),
                pull_request_number: scenario.pull_request_number,
                expected_head_sha: scenario.head_sha.clone(),
                task_type: scenario.task_type,
                pull_request_state: PullRequestState::Open,
                base_ref_name: scenario.base_ref_name.clone(),
                repository_full_name: scenario.repository_full_name.clone(),
                is_base_branch_protected: false,
                ci_status: effective_ci,
                runner_verification_passed: scenario.policy_and_slo.runner_verification_passed,
                reproduction_verified_red_to_green: scenario
                    .policy_and_slo
                    .reproduction_verified_red_to_green,
                has_sensitive_data_leak: injected_fault
                    == ClosedLoopChaosFaultKind::SensitiveDataLeakInReview,
                changed_file_paths: scenario.policy_and_slo.changed_file_paths.clone(),
                service_id: scenario.service_id.clone(),
                has_private_record: false,
                project_enable_ai: true,
                project_opt_in: scenario.policy_and_slo.project_opt_in,
                repository_opt_in: scenario.policy_and_slo.repository_opt_in,
                outcomes: scenario.autonomy.historical_outcomes.clone(),
                active_demotion: injected_demotion,
                slo_eval: slo_eval.clone(),
                policy_context: effective_context,
                now,
            },
        );

        let codes: Vec<&str> = decision.reason_codes.iter().map(|c| c.as_str()).collect();
        assertions.push(assertion(
            "auto_merge_eligibility_decision",
            decision.allowed == scenario.policy_and_slo.expect_auto_merge_allowed,
            format!(
                "allowed={}",
                scenario.policy_and_slo.expect_auto_merge_allowed
            ),
            format!("allowed={}({})", decision.allowed, codes.join(",")),
        ));

        if decision.allowed {
            let token_valid = verify_auto_merge_token(
                decision.approval_token.as_ref(),
                &scenario.project_id,
                &scenario.code_repository_id,
                scenario.pull_request_number,
                &scenario.head_sha,
                now,
            );
            assertions.push(assertion(
                "auto_merge_approval_token_valid",
                token_valid,
                "tokenValid=true",
                format!("tokenValid={token_valid}"),
            ));
            transitions.push("autoMerge:Approved(tokenVerified)".to_string());
        } else {
            assertions.push(assertion(
                "auto_merge_denied_mints_no_token",
                decision.approval_token.is_none() && decision.fail_closed,
                "approvalToken=null,failClosed=true",
                format!(
                    "tokenPresent={},failClosed={}",
                    decision.approval_token.is_some(),
                    decision.fail_closed
                ),
            ));
            transitions.push(format!("autoMerge:Denied({})", codes.join(",")));
        }
    }

    finalize_stage(
        ClosedLoopStageName::PolicyAndSloGate,
        ClosedLoopTier::Inner,
        started,
        assertions,
        transitions,
        format!(
            "PolicyGateway returned {} (SLO deploymentsAllowed={}).",
            policy_decision.effect.as_str(),
            slo_eval.deployments_allowed
        ),
    )
}
