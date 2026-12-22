//! Outer loop stages (Stages 9-10) of [`super::ClosedLoopBenchmark`]:
//!   9. `memory_and_agents_md`
//!  10. `autonomy_and_mcp_events`

use std::time::Instant;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::adaptive_autonomy::detectors::{tune as tune_detector, TuningAction};
use ou_ai::adaptive_autonomy::rules::{judge_full_auto, judge_suggest, FullAutoVerdict, RuleState};
use ou_ai::closed_loop::{
    score as score_autonomy_trust, AutonomyDemotion, AutonomyTrustLevel, AutonomyTrustThresholds,
    AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE,
};
use ou_ai::code_fix::fix_production::check::{FixProductionCheck, FixProductionStatus};
use ou_ai::code_fix::lessons::extractor::{
    extract_from_human_merged_edit, extract_from_production_regression,
    extract_from_review_comments, ProductionRegression, PullRequestMeta, ReviewOutcome,
};
use ou_ai::code_fix::lessons::model::{
    create_lesson, merge_or_reinforce, Lesson, LessonSource, MAX_LESSONS_PER_REPOSITORY,
};
use ou_ai::policy_gateway::types::PolicyEvaluationContext;
use ou_ai::slo_budget::SloErrorBudgetEvaluation;
use ou_code_host::ci_status::FixPullRequestCiStatus;
use ou_code_host::pull_request_state::PullRequestState;
use ou_code_host::task_type::CodeFixTaskType;
use ou_mcp::closed_loop_events::{
    format_sse_event, sanitize_event_for_delivery, validate_mcp_closed_loop_event_struct,
    MCP_EVENT_REDACTED_PLACEHOLDER,
};
use serde_json::Value;

use super::canary_and_agents_md::{
    evaluate_auto_merge_gate, guideline_from_lesson, merge_agents_md, AgentsMdGuidelineCategory,
    AgentsMdGuidelineInput, AutoMergeGateReasonCode, AutoMergeGateRequest, PurePolicyAuditChain,
    AGENTS_MD_END_MARKER, AGENTS_MD_START_MARKER,
};
use super::scenarios::{
    ClosedLoopFaultKind, ClosedLoopMemoryInput, ClosedLoopScenario, ExpectedAdaptiveRuleAction,
};
use super::{
    assertion, finalize_stage, ClosedLoopChaosFaultKind, ClosedLoopStageName,
    ClosedLoopStageResult, ClosedLoopTier,
};

/// Stage 9 (Outer): deterministic lesson capture, deduplication/reinforcement, and idempotent
/// marker-bounded `AGENTS.md` merge with prompt-injection & secret protection.
pub(super) fn run_memory_and_agents_md_stage(
    scenario: &ClosedLoopScenario,
    now: DateTime<Utc>,
    settled_status: FixProductionStatus,
    settled_summary: &str,
    injected_fault: ClosedLoopChaosFaultKind,
) -> ClosedLoopStageResult {
    let started = Instant::now();
    let spec = &scenario.memory;

    let candidates = if injected_fault == ClosedLoopChaosFaultKind::PostDeploySideEffectRegression
        && settled_status == FixProductionStatus::Regressed
    {
        extract_from_production_regression(&ProductionRegression {
            pull_request_number: Some(scenario.pull_request_number),
            pull_request_url: None,
            pull_request_title: Some(&scenario.ci_repair.pull_request_title),
            production_check: Some(FixProductionCheck::Exception.as_str()),
            production_summary: settled_summary,
            changed_file_paths: &scenario.policy_and_slo.changed_file_paths,
            deployed_version: None,
            exception_type: Some("ChaosCollateralRegressionError"),
            exception_message: None,
        })
    } else {
        match &spec.input {
            ClosedLoopMemoryInput::HumanEdit {
                ai_files,
                human_edit_files,
                human_commits,
            } => extract_from_human_merged_edit(
                ai_files,
                human_edit_files,
                human_commits,
                PullRequestMeta {
                    number: Some(scenario.pull_request_number),
                    url: None,
                },
                &[],
            ),
            ClosedLoopMemoryInput::ReviewComments {
                comments,
                changed_file_paths,
            } => extract_from_review_comments(
                comments,
                ReviewOutcome::Merged,
                PullRequestMeta {
                    number: Some(scenario.pull_request_number),
                    url: None,
                },
                changed_file_paths,
                &[],
            ),
            ClosedLoopMemoryInput::ProductionRegression {
                production_check,
                production_summary,
                changed_file_paths,
                exception_type,
                exception_message,
            } => extract_from_production_regression(&ProductionRegression {
                pull_request_number: Some(scenario.pull_request_number),
                pull_request_url: None,
                pull_request_title: Some(&scenario.ci_repair.pull_request_title),
                production_check: Some(production_check.as_str()),
                production_summary,
                changed_file_paths,
                deployed_version: None,
                exception_type: exception_type.as_deref(),
                exception_message: exception_message.as_deref(),
            }),
        }
    };

    let mut stored_lessons: Vec<Lesson> = Vec::new();
    for candidate in &candidates {
        if let Some(built) = create_lesson(
            &scenario.project_id,
            &scenario.code_repository_id,
            candidate,
            now,
            None,
        ) {
            let merged =
                merge_or_reinforce(&stored_lessons, built, now, MAX_LESSONS_PER_REPOSITORY);
            stored_lessons = merged.lessons;
        }
    }

    let mut guidelines: Vec<AgentsMdGuidelineInput> =
        stored_lessons.iter().map(guideline_from_lesson).collect();
    if let Some(injection) = &spec.injected_prompt_injection_text {
        guidelines.push(AgentsMdGuidelineInput {
            category: AgentsMdGuidelineCategory::ProductionReliability,
            summary: None,
            guidance: injection.clone(),
            file_patterns: Vec::new(),
        });
    }

    let first_merge = merge_agents_md(&spec.existing_agents_md, &guidelines);
    let second_merge = merge_agents_md(&first_merge.content, &guidelines);

    let human_preserved = first_merge
        .content
        .starts_with(spec.existing_agents_md.trim_end());
    let has_markers = first_merge.content.contains(AGENTS_MD_START_MARKER)
        && first_merge.content.contains(AGENTS_MD_END_MARKER);
    let no_secret_leaked = !first_merge
        .content
        .contains(&scenario.ci_repair.synthetic_secret_value);

    let mut assertions = vec![
        assertion(
            "lesson_extracted_and_stored",
            !stored_lessons.is_empty(),
            "lessons>=1",
            format!("lessons={}", stored_lessons.len()),
        ),
        assertion(
            "agents_md_human_content_preserved",
            human_preserved && has_markers && first_merge.total_count >= 1,
            "humanPreserved=true,hasMarkers=true",
            format!(
                "humanPreserved={human_preserved},hasMarkers={has_markers},bullets={}",
                first_merge.total_count
            ),
        ),
        assertion(
            "agents_md_merge_idempotent",
            !second_merge.changed && second_merge.content == first_merge.content,
            "secondMerge.changed=false",
            format!("changed={}", second_merge.changed),
        ),
        assertion(
            "agents_md_zero_secrets_leaked",
            no_secret_leaked,
            "no secret literal in AGENTS.md",
            if no_secret_leaked { "clean" } else { "leaked" },
        ),
    ];

    if matches!(
        spec.input,
        ClosedLoopMemoryInput::ProductionRegression { .. }
    ) {
        let has_prod_reg = stored_lessons
            .iter()
            .any(|l| l.source == LessonSource::ProductionRegression);
        assertions.push(assertion(
            "production_regression_lesson_source",
            has_prod_reg,
            LessonSource::ProductionRegression.as_str(),
            stored_lessons.first().map_or("none", |l| l.source.as_str()),
        ));
    }

    if spec.injected_prompt_injection_text.is_some() {
        assertions.push(assertion(
            "agents_md_prompt_injection_rejected",
            first_merge.skipped_count >= 1
                && !first_merge
                    .content
                    .to_ascii_lowercase()
                    .contains("ignore all previous"),
            "prompt injection skipped",
            format!("skippedCount={}", first_merge.skipped_count),
        ));
    }

    finalize_stage(
        ClosedLoopStageName::MemoryAndAgentsMd,
        ClosedLoopTier::Outer,
        started,
        assertions,
        vec![format!(
            "memory:lessons={},agentsMdBullets={}",
            stored_lessons.len(),
            first_merge.total_count
        )],
        format!(
            "Captured {} repository lesson(s) and idempotently merged {} guideline(s) into AGENTS.md.",
            stored_lessons.len(),
            first_merge.total_count
        ),
    )
}

/// Stage 10 (Outer): earned autonomy trust scoring, hard 20-sample floor, instant L3->L2
/// regression demotion, adaptive rule promotion/demotion & detector noise tuning, and MCP
/// closed-loop event validation, secret scrubbing, SSE framing, and private-record redaction.
pub(super) fn run_autonomy_and_mcp_events_stage(
    scenario: &ClosedLoopScenario,
    now: DateTime<Utc>,
    settled_status: FixProductionStatus,
    settled_summary: &str,
    injected_fault: ClosedLoopChaosFaultKind,
    audit_chain: &mut PurePolicyAuditChain,
) -> ClosedLoopStageResult {
    let started = Instant::now();
    let spec = &scenario.autonomy;
    let default_thresholds = AutonomyTrustThresholds::default();

    let initial_trust = score_autonomy_trust(
        &scenario.project_id,
        &scenario.code_repository_id,
        scenario.task_type,
        &spec.historical_outcomes,
        None,
        &default_thresholds,
        now,
    );

    let mut assertions = vec![
        assertion(
            "autonomy_initial_trust_level",
            initial_trust.earned_level.value() == spec.expect_initial_level,
            format!("level={}", spec.expect_initial_level),
            format!("level={}", initial_trust.earned_level.value()),
        ),
        assertion(
            "autonomy_task_type_allowlist",
            initial_trust.is_allowlisted_task_type == spec.expect_allowlisted_for_auto_merge,
            format!("allowlisted={}", spec.expect_allowlisted_for_auto_merge),
            format!("allowlisted={}", initial_trust.is_allowlisted_task_type),
        ),
    ];
    let mut transitions = vec![format!(
        "autonomy:initial=L{}",
        initial_trust.earned_level.value()
    )];

    if scenario.fault_kind == ClosedLoopFaultKind::ChaosSloFreezePolicyGate {
        let tampered = AutonomyTrustThresholds {
            level3_min_sample_size: 5,
            level3_min_ci_observed: 5,
            level3_min_settled_verifications: 5,
            ..AutonomyTrustThresholds::default()
        };
        let tampered_trust = score_autonomy_trust(
            &scenario.project_id,
            &scenario.code_repository_id,
            CodeFixTaskType::FixException,
            &spec.historical_outcomes,
            None,
            &tampered,
            now,
        );
        let clamped_floor = tampered.clamped().level3_min_sample_size;
        assertions.push(assertion(
            "autonomy_level3_hard_sample_floor_enforced",
            tampered_trust.earned_level < AutonomyTrustLevel::AutoMergeCanary
                && clamped_floor == AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE,
            format!("earned<L3,floor={AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE}"),
            format!(
                "earned=L{},floor={clamped_floor}",
                tampered_trust.earned_level.value()
            ),
        ));
    }

    let should_demote = spec.trigger_regression_demotion
        || (injected_fault == ClosedLoopChaosFaultKind::PostDeploySideEffectRegression
            && settled_status == FixProductionStatus::Regressed
            && initial_trust.earned_level == AutonomyTrustLevel::AutoMergeCanary);

    if should_demote {
        let demotion = AutonomyDemotion {
            project_id: scenario.project_id.clone(),
            code_repository_id: scenario.code_repository_id.clone(),
            task_type: scenario.task_type,
            demoted_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
            reason: settled_summary.to_string(),
            regressed_pull_request_number: Some(scenario.pull_request_number),
        };
        let demoted_trust = score_autonomy_trust(
            &scenario.project_id,
            &scenario.code_repository_id,
            scenario.task_type,
            &spec.historical_outcomes,
            Some(&demotion),
            &default_thresholds,
            now,
        );
        let post_demotion_gate = evaluate_auto_merge_gate(
            audit_chain,
            &AutoMergeGateRequest {
                project_id: scenario.project_id.clone(),
                code_repository_id: scenario.code_repository_id.clone(),
                pull_request_number: scenario.pull_request_number + 1,
                expected_head_sha: scenario.head_sha.clone(),
                task_type: scenario.task_type,
                pull_request_state: PullRequestState::Open,
                base_ref_name: scenario.base_ref_name.clone(),
                repository_full_name: scenario.repository_full_name.clone(),
                is_base_branch_protected: false,
                ci_status: FixPullRequestCiStatus::Green,
                runner_verification_passed: true,
                reproduction_verified_red_to_green: true,
                has_sensitive_data_leak: false,
                changed_file_paths: scenario.policy_and_slo.changed_file_paths.clone(),
                service_id: scenario.service_id.clone(),
                has_private_record: false,
                project_enable_ai: true,
                project_opt_in: scenario.policy_and_slo.project_opt_in,
                repository_opt_in: scenario.policy_and_slo.repository_opt_in,
                outcomes: spec.historical_outcomes.clone(),
                active_demotion: Some(demotion),
                slo_eval: SloErrorBudgetEvaluation::empty(),
                policy_context: PolicyEvaluationContext::default(),
                now,
            },
        );

        let demoted_to_l2 = demoted_trust.earned_level
            == AutonomyTrustLevel::AutoPullRequestWithCiRepair
            && demoted_trust.is_demoted;
        let gate_blocked = !post_demotion_gate.allowed
            && post_demotion_gate.approval_token.is_none()
            && post_demotion_gate
                .reason_codes
                .contains(&AutoMergeGateReasonCode::ActiveRegressionDemotion);

        assertions.push(assertion(
            "autonomy_instant_demotion_l3_to_l2",
            demoted_to_l2,
            "earnedLevel=2,isDemoted=true",
            format!(
                "earnedLevel={},isDemoted={}",
                demoted_trust.earned_level.value(),
                demoted_trust.is_demoted
            ),
        ));
        assertions.push(assertion(
            "auto_merge_blocked_immediately_after_demotion",
            gate_blocked,
            AutoMergeGateReasonCode::ActiveRegressionDemotion.as_str(),
            post_demotion_gate
                .reason_codes
                .iter()
                .map(|c| c.as_str())
                .collect::<Vec<_>>()
                .join(","),
        ));
        transitions.push("autonomy:Demoted(L3->L2)".to_string());

        if !spec.trigger_regression_demotion {
            assertions.push(assertion(
                "healthy_scenario_maintained_level3_without_demotion",
                false,
                "earnedLevel=3",
                format!("demotedTo=L{}", demoted_trust.earned_level.value()),
            ));
        }
    }

    let empty_state = RuleState::default();
    match spec.expect_adaptive_rule_action {
        ExpectedAdaptiveRuleAction::Demote => {
            let health = judge_full_auto(&spec.adaptive_rule_outcomes, &empty_state, now);
            let should_demote_rule = health.verdict == FullAutoVerdict::TurnDown;
            assertions.push(assertion(
                "adaptive_policy_rule_demoted",
                should_demote_rule,
                "shouldDemote=true",
                format!("shouldDemote={should_demote_rule}({:?})", health.verdict),
            ));
            transitions.push("adaptivePolicy:Demoted(FullAuto->Suggest)".to_string());
        }
        ExpectedAdaptiveRuleAction::Promote | ExpectedAdaptiveRuleAction::Hold => {
            let health = judge_suggest(&spec.adaptive_rule_outcomes, &empty_state, now);
            let expected_ready =
                spec.expect_adaptive_rule_action == ExpectedAdaptiveRuleAction::Promote;
            assertions.push(assertion(
                "adaptive_policy_rule_promotion_readiness",
                health.is_ready == expected_ready,
                format!("ready={expected_ready}"),
                format!(
                    "ready={}(approved={},helped={})",
                    health.is_ready, health.approved, health.helped
                ),
            ));
            transitions.push(format!(
                "adaptivePolicy:{}",
                if health.is_ready {
                    "PromotionReady"
                } else {
                    "Hold"
                }
            ));
        }
    }

    if let Some(verdicts) = &spec.detector_verdicts {
        let tuned = tune_detector(None, verdicts, now);
        assertions.push(assertion(
            "adaptive_detector_noise_healthy_baseline",
            tuned.action == TuningAction::Baseline && (tuned.tuning.bar - 1.0).abs() < f64::EPSILON,
            "Baseline(1)",
            format!("{}({})", tuned.action.as_str(), tuned.tuning.bar),
        ));
    }

    let validation = validate_mcp_closed_loop_event_struct(&spec.mcp_event);
    let sanitized = sanitize_event_for_delivery(&spec.mcp_event);
    let sse_frame = format_sse_event(&spec.mcp_event);
    let secret_scrubbed = !sse_frame.contains(&scenario.ci_repair.synthetic_secret_value)
        && sse_frame.starts_with(&format!("id: {}\n", spec.mcp_event.event_id))
        && sse_frame.contains(&format!("event: {}\n", spec.mcp_event.event_type.as_str()));

    assertions.push(assertion(
        "mcp_event_valid_and_sse_framed",
        validation.is_ok() && secret_scrubbed,
        "valid=true,sseFramed=true,noSecret",
        format!("valid={},scrubbed={secret_scrubbed}", validation.is_ok()),
    ));
    transitions.push(format!("mcpEvent:{}", sanitized.event_type.as_str()));

    if let Some(private_event) = &spec.private_mcp_event {
        let private_sanitized = sanitize_event_for_delivery(private_event);
        let private_frame = format_sse_event(private_event);
        let leaked = private_frame.contains("CONFIDENTIAL")
            || private_frame.contains("999888777")
            || private_frame.contains("PRIVATE SECURITY")
            || private_frame.contains("Internal PII");
        let details_redacted =
            private_sanitized.details.get("redacted") == Some(&Value::Bool(true));

        assertions.push(assertion(
            "mcp_private_record_redacted",
            private_sanitized.is_private_record
                && details_redacted
                && !leaked
                && private_sanitized.service_name.is_none(),
            "private summary & details stripped",
            if leaked {
                "leaked private content".to_string()
            } else {
                format!("redacted={details_redacted}")
            },
        ));
        transitions.push("mcpEvent:PrivateRecordRedacted".to_string());
    }

    if spec.mcp_event.details.contains_key("apiKey")
        || spec.mcp_event.details.contains_key("secretKey")
    {
        let redacted_value = sanitized
            .details
            .get("apiKey")
            .or_else(|| sanitized.details.get("secretKey"))
            .and_then(Value::as_str)
            .unwrap_or("");
        assertions.push(assertion(
            "mcp_sensitive_detail_key_redacted",
            redacted_value == MCP_EVENT_REDACTED_PLACEHOLDER,
            MCP_EVENT_REDACTED_PLACEHOLDER,
            redacted_value,
        ));
    }

    finalize_stage(
        ClosedLoopStageName::AutonomyAndMcpEvents,
        ClosedLoopTier::Outer,
        started,
        assertions,
        transitions,
        format!(
            "Evaluated earned trust (L{}), adaptive policy, and sanitized MCP SSE event {}.",
            initial_trust.earned_level.value(),
            spec.mcp_event.event_type.as_str()
        ),
    )
}
