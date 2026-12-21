//! Middle loop stages (Stages 6-8) of [`super::ClosedLoopBenchmark`]:
//!   6. `canary_analysis`
//!   7. `production_verification`
//!   8. `regression_response`

use std::time::Instant;

use chrono::{DateTime, Duration, Utc};
use ou_ai::auto_remediation::revert_watch::watch_of;
use ou_ai::change_impact::{ChangeWindowStats, NewExceptionType};
use ou_ai::code_fix::fix_production::check::{FixProductionCheck, FixProductionStatus};
use ou_ai::code_fix::fix_production::follow_up::{
    compose_production_verdict_comment, evaluate_auto_follow_up_gate, AutoFollowUpGateInput,
    FollowUpOutcome, VerdictCommentInput,
};
use ou_ai::code_fix::fix_production::performance_verdict::{
    decide_performance_verdict, describe_operation, PerformanceMeasure,
};
use ou_ai::code_fix::fix_production::profile_verdict::{
    decide_profile_verdict, describe_profile_category, describe_profile_function,
    ProfileVerdictInput,
};
use ou_ai::code_fix::fix_production::rum_ux_verdict::{
    decide_rum_ux_verdict, describe_rum_ux_subject, RumUxSubjectNames, RumUxVerdictInput,
};
use ou_ai::code_fix::fix_production::side_effect_guard::{
    apply_side_effect_assessment, assess_side_effects, SideEffectGuardSignals, SloBurnComparison,
};
use ou_ai::code_fix::fix_production::verdict::{
    decide_operation_failure_verdict, decide_watch_verdict, describe_deploy, FixProductionVerdict,
    OperationFailureMeasure,
};
use ou_ai::code_task::{
    build_post_deploy_telemetry_summary, build_revert_branch_name, build_revert_pull_request_body,
    build_revert_pull_request_title, evaluate_direct_revert_eligibility, PostDeployTelemetry,
    RevertBody, RevertedFile,
};
use ou_ai::insight_scan::deploy_regression_responder::{
    build_git_revert_proposal, compose_deploy_regression_comment, extract_offending_pull_requests,
    DeployRegressionCommentInput, DeployRegressionEvidence,
};
use ou_ai::policy_gateway::types::PolicyEvaluationContext;
use ou_ai::production_review::report::ProductionReviewPosting;
use ou_ai::slo_budget::{
    evaluate_slo_error_budget_state, EvaluateSloErrorBudgetOptions, SloErrorBudgetEvaluation,
};
use ou_code_host::ci_status::FixPullRequestCiStatus;
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::pull_request_state::PullRequestState;
use ou_code_host::task_type::CodeFixTaskType;
use uuid::Uuid;

use super::canary_and_agents_md::{
    evaluate_auto_merge_gate, evaluate_canary, AutoMergeGateReasonCode, AutoMergeGateRequest,
    CanaryMetricData, CanaryMetricDirection, CanaryMetricInput, CanaryRateCohort, CanaryVerdict,
    PurePolicyAuditChain,
};
use super::scenarios::{
    build_clean_historical_outcomes, ClosedLoopProductionVerificationInput, ClosedLoopScenario,
};
use super::{
    assertion, finalize_stage, ClosedLoopAssertionResult, ClosedLoopChaosFaultKind,
    ClosedLoopStageName, ClosedLoopStageResult, ClosedLoopTier,
};

/// Output of Stage 7 carried forward into Stages 8, 9, and 10.
pub(super) struct VerificationOutcome {
    pub(super) stage: ClosedLoopStageResult,
    pub(super) settled_status: FixProductionStatus,
    pub(super) settled_summary: String,
}

/// Stage 6 (Middle): statistical canary analysis via [`evaluate_canary`].
pub(super) fn run_canary_analysis_stage(
    scenario: &ClosedLoopScenario,
    injected_fault: ClosedLoopChaosFaultKind,
) -> ClosedLoopStageResult {
    let started = Instant::now();
    let mut metrics = scenario.canary.metrics.clone();
    if injected_fault == ClosedLoopChaosFaultKind::CanaryCriticalMetricDegradation {
        metrics.push(CanaryMetricInput {
            id: "chaos_critical_error_rate".to_string(),
            name: "Chaos Critical Error Rate".to_string(),
            direction: CanaryMetricDirection::HigherIsWorse,
            weight: 5.0,
            critical: true,
            data: CanaryMetricData::Rate {
                baseline: CanaryRateCohort {
                    events: 5,
                    total: 2000,
                },
                canary: CanaryRateCohort {
                    events: 240,
                    total: 2000,
                },
            },
        });
    }

    let analysis = evaluate_canary(&metrics);
    let transitions = vec![format!(
        "canary:{}(score={})",
        analysis.verdict.as_str(),
        analysis.score
    )];

    let mut assertions = vec![assertion(
        "canary_verdict_matches_expected",
        analysis.verdict == scenario.canary.expected_verdict,
        scenario.canary.expected_verdict.as_str(),
        format!("{}(score={})", analysis.verdict.as_str(), analysis.score),
    )];

    if scenario.canary.expected_verdict == CanaryVerdict::Fail {
        assertions.push(assertion(
            "canary_critical_fail_fast_zero_score",
            analysis.score == 0.0 && !analysis.critical_failures.is_empty(),
            "score=0,criticalFailures>0",
            format!(
                "score={},criticalFailures={}",
                analysis.score,
                analysis.critical_failures.len()
            ),
        ));
    } else if scenario.canary.expected_verdict == CanaryVerdict::Pass {
        assertions.push(assertion(
            "canary_score_meets_pass_threshold",
            analysis.score >= analysis.pass_threshold,
            format!(">={}", analysis.pass_threshold),
            analysis.score.to_string(),
        ));
    }

    finalize_stage(
        ClosedLoopStageName::CanaryAnalysis,
        ClosedLoopTier::Middle,
        started,
        assertions,
        transitions,
        analysis.summary,
    )
}

fn run_slo_freeze_chaos_verification(
    scenario: &ClosedLoopScenario,
    now: DateTime<Utc>,
    audit_chain: &mut PurePolicyAuditChain,
    started: Instant,
) -> VerificationOutcome {
    let slo_frozen_eval = evaluate_slo_error_budget_state(
        &scenario.policy_and_slo.slos,
        &scenario.policy_and_slo.tiers,
        &scenario.policy_and_slo.burn_rates,
        &EvaluateSloErrorBudgetOptions::default(),
    );
    let healthy_slo_eval = SloErrorBudgetEvaluation::empty();
    let level3_outcomes = build_clean_historical_outcomes(
        &scenario.project_id,
        &scenario.code_repository_id,
        CodeFixTaskType::FixException,
        22,
        now,
        900,
    );

    let base_req = AutoMergeGateRequest {
        project_id: scenario.project_id.clone(),
        code_repository_id: scenario.code_repository_id.clone(),
        pull_request_number: scenario.pull_request_number,
        expected_head_sha: scenario.head_sha.clone(),
        task_type: CodeFixTaskType::FixException,
        pull_request_state: PullRequestState::Open,
        base_ref_name: "canary".to_string(),
        repository_full_name: scenario.repository_full_name.clone(),
        is_base_branch_protected: false,
        ci_status: FixPullRequestCiStatus::Green,
        runner_verification_passed: true,
        reproduction_verified_red_to_green: true,
        has_sensitive_data_leak: false,
        changed_file_paths: vec!["src/checkout/discount.ts".to_string()],
        service_id: scenario.service_id.clone(),
        has_private_record: false,
        project_enable_ai: true,
        project_opt_in: scenario.policy_and_slo.project_opt_in,
        repository_opt_in: scenario.policy_and_slo.repository_opt_in,
        outcomes: level3_outcomes,
        active_demotion: None,
        slo_eval: healthy_slo_eval,
        policy_context: PolicyEvaluationContext::default(),
        now,
    };

    let mut slo_req = base_req.clone();
    slo_req.policy_context.error_budget_freeze = slo_frozen_eval.policy_error_budget_freeze.clone();
    slo_req.slo_eval = slo_frozen_eval;
    let slo_freeze_denial = evaluate_auto_merge_gate(audit_chain, &slo_req);

    let mut red_ci_req = base_req.clone();
    red_ci_req.ci_status = FixPullRequestCiStatus::Red;
    let red_ci_denial = evaluate_auto_merge_gate(audit_chain, &red_ci_req);

    let mut leak_req = base_req.clone();
    leak_req.has_sensitive_data_leak = true;
    let leak_denial = evaluate_auto_merge_gate(audit_chain, &leak_req);

    let mut private_req = base_req;
    private_req.has_private_record = true;
    let private_denial = evaluate_auto_merge_gate(audit_chain, &private_req);

    let fmt_codes = |codes: &[AutoMergeGateReasonCode]| {
        codes
            .iter()
            .map(|c| c.as_str())
            .collect::<Vec<_>>()
            .join(",")
    };

    let assertions = vec![
        assertion(
            "auto_merge_fails_closed_on_slo_freeze",
            !slo_freeze_denial.allowed
                && slo_freeze_denial.approval_token.is_none()
                && slo_freeze_denial
                    .reason_codes
                    .contains(&AutoMergeGateReasonCode::SloDeploymentsNotAllowed),
            AutoMergeGateReasonCode::SloDeploymentsNotAllowed.as_str(),
            fmt_codes(&slo_freeze_denial.reason_codes),
        ),
        assertion(
            "auto_merge_fails_closed_on_red_ci",
            !red_ci_denial.allowed
                && red_ci_denial.approval_token.is_none()
                && red_ci_denial
                    .reason_codes
                    .contains(&AutoMergeGateReasonCode::CiNotGreen),
            AutoMergeGateReasonCode::CiNotGreen.as_str(),
            fmt_codes(&red_ci_denial.reason_codes),
        ),
        assertion(
            "auto_merge_fails_closed_on_sensitive_leak",
            !leak_denial.allowed
                && leak_denial.approval_token.is_none()
                && leak_denial
                    .reason_codes
                    .contains(&AutoMergeGateReasonCode::ProductionReviewSensitiveDataLeak),
            AutoMergeGateReasonCode::ProductionReviewSensitiveDataLeak.as_str(),
            fmt_codes(&leak_denial.reason_codes),
        ),
        assertion(
            "auto_merge_fails_closed_on_private_record",
            !private_denial.allowed
                && private_denial.approval_token.is_none()
                && private_denial
                    .reason_codes
                    .contains(&AutoMergeGateReasonCode::PrivateRecordFenced),
            AutoMergeGateReasonCode::PrivateRecordFenced.as_str(),
            fmt_codes(&private_denial.reason_codes),
        ),
    ];

    let summary = "AutoMergeEligibilityGate failed closed with null tokens across SLO freeze, Red CI, sensitive-data leak, and private-record chaos probes.".to_string();
    VerificationOutcome {
        stage: finalize_stage(
            ClosedLoopStageName::ProductionVerification,
            ClosedLoopTier::Middle,
            started,
            assertions,
            vec!["verify:ChaosFailClosed(sloFreeze,redCi,sensitiveLeak,privateRecord)".to_string()],
            summary.clone(),
        ),
        settled_status: FixProductionStatus::Verified,
        settled_summary: summary,
    }
}

struct TargetVerdictEval<'a> {
    verdict: FixProductionVerdict,
    base_side_effects: SideEffectGuardSignals,
    deploy_version: &'a str,
    expected_status: FixProductionStatus,
    expect_side_effect_regressed: bool,
}

fn evaluate_domain_target_verdict(
    scenario: &ClosedLoopScenario,
    now: DateTime<Utc>,
) -> Option<TargetVerdictEval<'_>> {
    match &scenario.verification {
        ClosedLoopProductionVerificationInput::ExceptionWatch {
            baseline_occurrences,
            occurrences_since_deploy,
            watched_hours,
            deploy_version,
            side_effect_signals,
            expected_status,
            expect_side_effect_regressed,
        } => {
            let deployed_at = now - Duration::hours(*watched_hours);
            let deploy_label = describe_deploy(Some(deploy_version), Some(&scenario.head_sha));
            let verdict = decide_watch_verdict(
                deployed_at,
                now,
                *occurrences_since_deploy,
                *baseline_occurrences,
                &deploy_label,
            );
            Some(TargetVerdictEval {
                verdict,
                base_side_effects: side_effect_signals.clone(),
                deploy_version: deploy_version.as_str(),
                expected_status: *expected_status,
                expect_side_effect_regressed: *expect_side_effect_regressed,
            })
        }
        ClosedLoopProductionVerificationInput::PerformanceP99 {
            operation_name,
            baseline_span_count,
            baseline_p99_ms,
            since_deploy_span_count,
            since_deploy_p99_ms,
            watched_hours,
            deploy_version,
            side_effect_signals,
            expected_status,
        } => {
            let deployed_at = now - Duration::hours(*watched_hours);
            let deploy_label = describe_deploy(Some(deploy_version), Some(&scenario.head_sha));
            let op_label = describe_operation(Some(operation_name), Some(&scenario.service_name));
            let verdict = decide_performance_verdict(
                deployed_at,
                now,
                PerformanceMeasure {
                    span_count: *baseline_span_count,
                    p99_ms: *baseline_p99_ms,
                },
                Some(PerformanceMeasure {
                    span_count: *since_deploy_span_count,
                    p99_ms: *since_deploy_p99_ms,
                }),
                &deploy_label,
                &op_label,
            );
            Some(TargetVerdictEval {
                verdict,
                base_side_effects: side_effect_signals.clone(),
                deploy_version: deploy_version.as_str(),
                expected_status: *expected_status,
                expect_side_effect_regressed: false,
            })
        }
        ClosedLoopProductionVerificationInput::ProfileShare {
            function_name,
            category,
            baseline,
            since_deploy,
            watched_hours,
            deploy_version,
            side_effect_signals,
            expected_status,
        } => {
            let deployed_at = now - Duration::hours(*watched_hours);
            let deploy_label = describe_deploy(Some(deploy_version), Some(&scenario.head_sha));
            let fn_label = describe_profile_function(function_name);
            let cat_noun = describe_profile_category(Some(category.as_str()));
            let verdict = decide_profile_verdict(&ProfileVerdictInput {
                deployed_at,
                now,
                baseline: *baseline,
                since_deploy: Some(*since_deploy),
                deploy_label: &deploy_label,
                function_label: &fn_label,
                category_noun: &cat_noun,
            });
            Some(TargetVerdictEval {
                verdict,
                base_side_effects: side_effect_signals.clone(),
                deploy_version: deploy_version.as_str(),
                expected_status: *expected_status,
                expect_side_effect_regressed: false,
            })
        }
        ClosedLoopProductionVerificationInput::RumUx {
            rum_fix_kind,
            rum_application_name,
            route,
            baseline,
            since_deploy,
            watched_hours,
            deploy_version,
            side_effect_signals,
            expected_status,
        } => {
            let deployed_at = now - Duration::hours(*watched_hours);
            let deploy_label = describe_deploy(Some(deploy_version), Some(&scenario.head_sha));
            let subject_label = describe_rum_ux_subject(
                *rum_fix_kind,
                &RumUxSubjectNames {
                    rum_application_name: Some(rum_application_name),
                    route: Some(route),
                    ..RumUxSubjectNames::default()
                },
            );
            let verdict = decide_rum_ux_verdict(&RumUxVerdictInput {
                kind: *rum_fix_kind,
                deployed_at,
                now,
                baseline: *baseline,
                target_value: None,
                since_deploy: Some(*since_deploy),
                deploy_label: &deploy_label,
                subject_label: &subject_label,
                vital: None,
            });
            Some(TargetVerdictEval {
                verdict,
                base_side_effects: side_effect_signals.clone(),
                deploy_version: deploy_version.as_str(),
                expected_status: *expected_status,
                expect_side_effect_regressed: false,
            })
        }
        ClosedLoopProductionVerificationInput::OperationFailure {
            operation_name,
            baseline_span_count,
            baseline_failed_span_count,
            since_deploy_span_count,
            since_deploy_failed_span_count,
            watched_hours,
            deploy_version,
            side_effect_signals,
            expected_status,
        } => {
            let deployed_at = now - Duration::hours(*watched_hours);
            let deploy_label = describe_deploy(Some(deploy_version), Some(&scenario.head_sha));
            let verdict = decide_operation_failure_verdict(
                deployed_at,
                now,
                OperationFailureMeasure {
                    span_count: *baseline_span_count,
                    failed_span_count: *baseline_failed_span_count,
                },
                Some(OperationFailureMeasure {
                    span_count: *since_deploy_span_count,
                    failed_span_count: *since_deploy_failed_span_count,
                }),
                &deploy_label,
                operation_name,
            );
            Some(TargetVerdictEval {
                verdict,
                base_side_effects: side_effect_signals.clone(),
                deploy_version: deploy_version.as_str(),
                expected_status: *expected_status,
                expect_side_effect_regressed: false,
            })
        }
        ClosedLoopProductionVerificationInput::GitOpsDriftHeld { .. }
        | ClosedLoopProductionVerificationInput::SloFreezeAutoMergeChaos => None,
    }
}

/// Stage 7 (Middle): multi-metric production verification + collateral side-effect guard.
pub(super) fn run_production_verification_stage(
    scenario: &ClosedLoopScenario,
    now: DateTime<Utc>,
    injected_fault: ClosedLoopChaosFaultKind,
    audit_chain: &mut PurePolicyAuditChain,
) -> VerificationOutcome {
    let started = Instant::now();

    if let ClosedLoopProductionVerificationInput::GitOpsDriftHeld {
        target,
        namespace,
        before_object,
        after_remediation_object,
        post_gitops_pr_object,
    } = &scenario.verification
    {
        let watch = watch_of(
            target,
            namespace,
            before_object,
            Some(after_remediation_object),
            now,
        );
        let post_pr_drifted = watch
            .as_ref()
            .map(|w| w.put_back(Some(post_gitops_pr_object)))
            .unwrap_or_else(|| vec!["missing-watch".to_string()]);
        let held = watch.is_some() && post_pr_drifted.is_empty();
        let status = if held {
            FixProductionStatus::Verified
        } else {
            FixProductionStatus::Regressed
        };
        let summary = if held {
            "GitOps manifest PR persisted scaling fix; KubectlRevertWatch confirmed zero put-back fields.".to_string()
        } else {
            format!("GitOps fields reverted: {}.", post_pr_drifted.join(", "))
        };
        return VerificationOutcome {
            stage: finalize_stage(
                ClosedLoopStageName::ProductionVerification,
                ClosedLoopTier::Middle,
                started,
                vec![assertion(
                    "gitops_fix_held_after_manifest_pr",
                    held,
                    "putBackFields=[]",
                    format!("putBackFields=[{}]", post_pr_drifted.join(",")),
                )],
                vec![if held {
                    "verify:GitOpsHeld(Verified)".to_string()
                } else {
                    "verify:GitOpsDrifted(Regressed)".to_string()
                }],
                summary.clone(),
            ),
            settled_status: status,
            settled_summary: summary,
        };
    }

    if matches!(
        scenario.verification,
        ClosedLoopProductionVerificationInput::SloFreezeAutoMergeChaos
    ) {
        return run_slo_freeze_chaos_verification(scenario, now, audit_chain, started);
    }

    let Some(TargetVerdictEval {
        verdict: target_verdict,
        base_side_effects,
        deploy_version,
        expected_status,
        expect_side_effect_regressed,
    }) = evaluate_domain_target_verdict(scenario, now)
    else {
        return VerificationOutcome {
            stage: finalize_stage(
                ClosedLoopStageName::ProductionVerification,
                ClosedLoopTier::Middle,
                started,
                vec![assertion(
                    "production_verdict_evaluated",
                    false,
                    "supported verification input",
                    "unhandled variant",
                )],
                Vec::new(),
                "Unhandled verification input variant.".to_string(),
            ),
            settled_status: FixProductionStatus::Unverifiable,
            settled_summary: "Unhandled verification input variant.".to_string(),
        };
    };

    let deploy_label = describe_deploy(Some(deploy_version), Some(&scenario.head_sha));
    let side_effects = if injected_fault == ClosedLoopChaosFaultKind::PostDeploySideEffectRegression
    {
        SideEffectGuardSignals {
            before: Some(ChangeWindowStats {
                duration_minutes: 1440.0,
                span_count: 20_000,
                error_span_count: 80,
                p99_ms: 140.0,
                exception_count: 12,
            }),
            after: Some(ChangeWindowStats {
                duration_minutes: 1440.0,
                span_count: 20_000,
                error_span_count: 1600,
                p99_ms: 740.0,
                exception_count: 420,
            }),
            new_exception_types: vec![NewExceptionType {
                exception_type: "ChaosCollateralRegressionError".to_string(),
                message: "Injected post-deploy collateral failure".to_string(),
                occurrence_count: 85,
                stack_trace: None,
            }],
            version: Some(deploy_version.to_string()),
            slo_burns: vec![SloBurnComparison {
                slo_id: scenario.service_id.clone(),
                slo_name: format!("{} Availability", scenario.service_name),
                burn_rate_before: Some(0.5),
                burn_rate_after: Some(12.0),
                samples_before: Some(60),
                samples_after: Some(60),
            }],
        }
    } else {
        base_side_effects
    };

    let assessment = assess_side_effects(&side_effects);
    let guarded = apply_side_effect_assessment(target_verdict, &assessment, &deploy_label);

    let mut assertions = vec![assertion(
        "production_verdict_matches_expected",
        guarded.verdict.status == expected_status,
        expected_status.as_str(),
        guarded.verdict.status.as_str(),
    )];

    if expect_side_effect_regressed {
        assertions.push(assertion(
            "side_effect_guard_downgraded_verified_to_regressed",
            guarded.side_effect_regressed
                && assessment.has_regression
                && !assessment.regressed_slos.is_empty(),
            "sideEffectRegressed=true,regressedSlos>=1",
            format!(
                "sideEffectRegressed={},regressedSlos={}",
                guarded.side_effect_regressed,
                assessment.regressed_slos.len()
            ),
        ));
    }

    let transition = format!(
        "verify:{}{}",
        guarded.verdict.status.as_str(),
        if guarded.side_effect_regressed {
            "(sideEffectGuard)"
        } else {
            ""
        }
    );

    VerificationOutcome {
        stage: finalize_stage(
            ClosedLoopStageName::ProductionVerification,
            ClosedLoopTier::Middle,
            started,
            assertions,
            vec![transition],
            guarded.verdict.summary.clone(),
        ),
        settled_status: guarded.verdict.status,
        settled_summary: guarded.verdict.summary,
    }
}

fn verify_deploy_regression_responder(
    scenario: &ClosedLoopScenario,
    deploy_evidence: &DeployRegressionEvidence,
    merge_sha: &str,
    assertions: &mut Vec<ClosedLoopAssertionResult>,
    transitions: &mut Vec<String>,
) {
    let spec = &scenario.regression_response;
    let extracted = extract_offending_pull_requests(
        spec.commit_range.as_ref(),
        None,
        &spec.pull_requests_by_commit,
        None,
        Some(merge_sha),
    );
    let repo_uuid = Uuid::parse_str(&scenario.code_repository_id).unwrap_or_else(|_| Uuid::nil());
    let revert_proposal = build_git_revert_proposal(
        Some(&scenario.service_name),
        deploy_evidence,
        repo_uuid,
        &scenario.repository_full_name,
        Some("main"),
        CodeRepositoryType::GitHub,
        merge_sha,
        None,
        &extracted.revert_commit_shas,
        &extracted.pull_requests,
    );
    let insight_url = format!(
        "https://oneuptime.com/dashboard/{}/ai/insights/1",
        scenario.project_id
    );
    let private_deploy_comment = compose_deploy_regression_comment(&DeployRegressionCommentInput {
        evidence: deploy_evidence,
        service_name: Some(&scenario.service_name),
        insight_url: &insight_url,
        product_name: "OneUptime",
        posting: ProductionReviewPosting::Review,
        pull_request_term: "pull request",
        commit_sha: Some(merge_sha),
        rollback_proposal: None,
        revert_proposal: Some(&revert_proposal),
        is_public_repository: Some(false),
    });
    let public_deploy_comment = compose_deploy_regression_comment(&DeployRegressionCommentInput {
        evidence: deploy_evidence,
        service_name: Some(&scenario.service_name),
        insight_url: &insight_url,
        product_name: "OneUptime",
        posting: ProductionReviewPosting::Link,
        pull_request_term: "pull request",
        commit_sha: Some(merge_sha),
        rollback_proposal: None,
        revert_proposal: Some(&revert_proposal),
        is_public_repository: Some(true),
    });

    let expected_pr = scenario.pull_request_number as u64;
    assertions.push(assertion(
        "deploy_regression_offending_pr_resolved",
        extracted
            .pull_requests
            .iter()
            .any(|pr| pr.number == expected_pr)
            && revert_proposal.status == "Available",
        format!("PR#{expected_pr},status=Available"),
        format!(
            "prs={},status={}",
            extracted.pull_requests.len(),
            revert_proposal.status
        ),
    ));
    assertions.push(assertion(
        "deploy_regression_comment_privacy_contract",
        private_deploy_comment.contains("Error rate")
            && !public_deploy_comment.contains("Error rate")
            && !public_deploy_comment.contains(&scenario.service_name),
        "private shows aggregate metrics, public omits service & metrics",
        "privacy-verified",
    ));
    transitions.push(format!("deployResponder:PR#{expected_pr}(revertProposed)"));
}

/// Stage 8 (Middle): Round-2 bounded follow-up, Git revert eligibility/body, privacy-fenced
/// PR comments, and `DeployRegressionResponder` offending PR / revert proposal verification.
pub(super) fn run_regression_response_stage(
    scenario: &ClosedLoopScenario,
    now: DateTime<Utc>,
    settled_status: FixProductionStatus,
    settled_summary: &str,
    injected_fault: ClosedLoopChaosFaultKind,
) -> ClosedLoopStageResult {
    let started = Instant::now();
    let spec = &scenario.regression_response;
    let triggered_by_chaos = injected_fault
        == ClosedLoopChaosFaultKind::PostDeploySideEffectRegression
        && settled_status == FixProductionStatus::Regressed;

    if !spec.enabled && !triggered_by_chaos {
        let (allowed, outcome, _) = evaluate_auto_follow_up_gate(&AutoFollowUpGateInput {
            project_enable_ai: Some(true),
            project_has_auto_follow_up_opt_in: true,
            pull_request_state: Some("merged"),
            production_status: settled_status,
            originating_task_type: Some(scenario.task_type.as_str()),
            is_already_follow_up_run: false,
            prior_automatic_attempts: 0,
            has_active_follow_up_run: false,
            has_repository: true,
            max_open_fix_pull_requests: Some(5),
            open_pull_request_cap_allowed: true,
            daily_budget_allowed: true,
            project_daily_ai_limit_reached: false,
        });
        return finalize_stage(
            ClosedLoopStageName::RegressionResponse,
            ClosedLoopTier::Middle,
            started,
            vec![assertion(
                "verified_fix_triggers_no_round2",
                !allowed && outcome == FollowUpOutcome::NotRegressed,
                FollowUpOutcome::NotRegressed.as_str(),
                outcome.as_str(),
            )],
            vec!["regressionResponse:Skipped(Verified)".to_string()],
            "Fix settled without regression; Round-2 and Git revert pathways remained idle."
                .to_string(),
        );
    }

    let (r2_allowed, r2_outcome, _) = evaluate_auto_follow_up_gate(&AutoFollowUpGateInput {
        project_enable_ai: Some(true),
        project_has_auto_follow_up_opt_in: true,
        pull_request_state: Some("merged"),
        production_status: FixProductionStatus::Regressed,
        originating_task_type: Some(scenario.task_type.as_str()),
        is_already_follow_up_run: false,
        prior_automatic_attempts: 0,
        has_active_follow_up_run: false,
        has_repository: true,
        max_open_fix_pull_requests: Some(5),
        open_pull_request_cap_allowed: true,
        daily_budget_allowed: true,
        project_daily_ai_limit_reached: false,
    });
    let (r3_allowed, r3_outcome, _) = evaluate_auto_follow_up_gate(&AutoFollowUpGateInput {
        project_enable_ai: Some(true),
        project_has_auto_follow_up_opt_in: true,
        pull_request_state: Some("merged"),
        production_status: FixProductionStatus::Regressed,
        originating_task_type: Some(scenario.task_type.as_str()),
        is_already_follow_up_run: true,
        prior_automatic_attempts: 1,
        has_active_follow_up_run: false,
        has_repository: true,
        max_open_fix_pull_requests: Some(5),
        open_pull_request_cap_allowed: true,
        daily_budget_allowed: true,
        project_daily_ai_limit_reached: false,
    });

    let merge_sha = spec
        .merge_commit_sha
        .as_deref()
        .unwrap_or(scenario.head_sha.as_str());
    let orig_title = spec
        .original_pull_request_title
        .as_deref()
        .unwrap_or(scenario.ci_repair.pull_request_title.as_str());
    let fix_id = spec.fix_id.as_deref().unwrap_or(scenario.id.as_str());

    let revert_branch =
        build_revert_branch_name(Some(scenario.pull_request_number), merge_sha, None);
    let revert_title = build_revert_pull_request_title(
        Some(scenario.pull_request_number),
        Some(orig_title),
        merge_sha,
        "pull request",
    );
    let revert_body_private = build_revert_pull_request_body(&RevertBody {
        pull_request_number: Some(scenario.pull_request_number),
        pull_request_url: None,
        merge_commit_sha: merge_sha,
        production_summary: Some(settled_summary),
        deployed_version: None,
        deployed_commit_sha: Some(merge_sha),
        task_url: None,
        product_name: "OneUptime",
        posting: ProductionReviewPosting::Review,
        is_public_repository: Some(false),
        pull_request_term: "pull request",
        omit_telemetry_summary: false,
    });
    let revert_body_public = build_revert_pull_request_body(&RevertBody {
        pull_request_number: Some(scenario.pull_request_number),
        pull_request_url: None,
        merge_commit_sha: merge_sha,
        production_summary: Some(settled_summary),
        deployed_version: None,
        deployed_commit_sha: Some(merge_sha),
        task_url: None,
        product_name: "OneUptime",
        posting: ProductionReviewPosting::Link,
        is_public_repository: Some(true),
        pull_request_term: "pull request",
        omit_telemetry_summary: false,
    });

    let safe_files = if spec.revert_commit_files.is_empty() {
        vec![RevertedFile {
            path: "src/service/handler.ts".to_string(),
            status: "modified".to_string(),
        }]
    } else {
        spec.revert_commit_files.clone()
    };
    let unsafe_files = if spec.unsafe_revert_commit_files.is_empty() {
        vec![RevertedFile {
            path: "../outside.ts".to_string(),
            status: "modified".to_string(),
        }]
    } else {
        spec.unsafe_revert_commit_files.clone()
    };
    let direct_safe = evaluate_direct_revert_eligibility(&safe_files).is_ok();
    let direct_unsafe = evaluate_direct_revert_eligibility(&unsafe_files).is_ok();

    let verdict_comment_private = compose_production_verdict_comment(&VerdictCommentInput {
        fix_id,
        status: FixProductionStatus::Regressed,
        summary: Some(settled_summary),
        deployed_version: None,
        deployed_commit_sha: Some(merge_sha),
        task_url: None,
        round_two_task_url: None,
        product_name: "OneUptime",
        posting: ProductionReviewPosting::Review,
        is_public_repository: Some(false),
        pull_request_term: "pull request",
        omit_telemetry_summary: false,
    });
    let verdict_comment_public = compose_production_verdict_comment(&VerdictCommentInput {
        fix_id,
        status: FixProductionStatus::Regressed,
        summary: Some(settled_summary),
        deployed_version: None,
        deployed_commit_sha: Some(merge_sha),
        task_url: None,
        round_two_task_url: None,
        product_name: "OneUptime",
        posting: ProductionReviewPosting::Link,
        is_public_repository: Some(true),
        pull_request_term: "pull request",
        omit_telemetry_summary: false,
    });

    let telemetry_summary = build_post_deploy_telemetry_summary(&PostDeployTelemetry {
        production_check: FixProductionCheck::Exception,
        production_summary: Some(settled_summary),
        deployed_version: None,
        deployed_commit_sha: Some(merge_sha),
        deployed_at: Some(now),
        baseline: None,
        post_deploy_exceptions: &[],
        omit_private_details: false,
        max_chars: 4000,
    });

    let mut assertions = vec![
        assertion(
            "round2_auto_followup_enqueued",
            r2_allowed && r2_outcome == FollowUpOutcome::Enqueued,
            FollowUpOutcome::Enqueued.as_str(),
            r2_outcome.as_str(),
        ),
        assertion(
            "round3_auto_followup_capped",
            !r3_allowed && r3_outcome == FollowUpOutcome::AlreadyRoundTwoFix,
            FollowUpOutcome::AlreadyRoundTwoFix.as_str(),
            r3_outcome.as_str(),
        ),
        assertion(
            "git_revert_branch_and_title_valid",
            revert_branch.starts_with("oneuptime-revert-") && revert_title.starts_with("Revert "),
            "oneuptime-revert-* & Revert ...",
            format!(
                "{revert_branch} | {}",
                revert_title.chars().take(40).collect::<String>()
            ),
        ),
        assertion(
            "git_revert_direct_eligibility_safe_and_unsafe",
            direct_safe && !direct_unsafe,
            "safe=true,unsafe=false",
            format!("safe={direct_safe},unsafe={direct_unsafe}"),
        ),
        assertion(
            "verdict_and_revert_public_repo_privacy_fenced",
            verdict_comment_private.contains("Regressed")
                && !verdict_comment_public.contains("Regressed")
                && revert_body_private.contains("Production verdict")
                && !revert_body_public.contains("Production verdict")
                && telemetry_summary.contains("Regression verdict:"),
            "private has verdict, public hides telemetry",
            "privacy-fenced",
        ),
    ];
    let mut transitions = vec!["regressionResponse:Round2Enqueued,GitRevertReady".to_string()];

    if let Some(deploy_evidence) = &spec.deploy_evidence {
        verify_deploy_regression_responder(
            scenario,
            deploy_evidence,
            merge_sha,
            &mut assertions,
            &mut transitions,
        );
    }

    finalize_stage(
        ClosedLoopStageName::RegressionResponse,
        ClosedLoopTier::Middle,
        started,
        assertions,
        transitions,
        "Regressed fix triggered bounded Round-2 follow-up (Round-3 capped), direct Git revert proposal, and privacy-fenced PR comments.".to_string(),
    )
}
