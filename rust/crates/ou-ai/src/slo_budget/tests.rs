use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use ou_db_pg::DbError;
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::code_fix::telemetry_scope::{RepositoryServices, ScopedService};
use crate::code_task::readiness::ResolvableRepository;
use crate::policy_gateway::types::{PolicyExecutionPlane, PolicyRiskTier, PolicyTarget};
use crate::production_review::findings::{build_slo_error_budget_json, PullRequestMetadata};
use crate::production_review::scope::{RumApplicationFacts, ScopeReads};

/// Whether a pull request is a fix a deploy freeze lets through (`isReliabilityOrFixPullRequest`).
fn is_reliability_or_fix_pull_request(input: &PullRequestClassificationInput<'_>) -> bool {
    classify_pull_request(input).is_reliability_or_fix
}

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
const CHECKOUT: &str = "33333333-3333-4333-8333-333333333333";
const BILLING: &str = "44444444-4444-4444-8444-444444444444";
const REPOSITORY: &str = "55555555-5555-4555-8555-555555555555";
const AVAILABILITY: &str = "66666666-6666-4666-8666-666666666666";
const LATENCY: &str = "77777777-7777-4777-8777-777777777777";
const TIER_EXHAUSTED: &str = "88888888-8888-4888-8888-888888888888";
const TIER_RELIABILITY_FIRST: &str = "99999999-9999-4999-8999-999999999999";
const MONITOR: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

fn at(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

fn classify(
    title: &str,
    branch: Option<&str>,
    labels: &[String],
) -> PullRequestClassificationResult {
    classify_pull_request(&PullRequestClassificationInput {
        title: Some(title),
        branch_name: branch,
        labels,
        ..PullRequestClassificationInput::default()
    })
}

fn labels(list: &[&str]) -> Vec<String> {
    list.iter().map(|label| (*label).to_string()).collect()
}

#[test]
fn a_fix_a_revert_or_a_security_fix_is_told_by_its_title() {
    use ProductionReviewPullRequestClassification::{ReliabilityFix, Revert, SecurityFix};
    for (title, expected) in [
        ("fix: guard null card", ReliabilityFix),
        ("fix(checkout): prevent 500 on empty cart", ReliabilityFix),
        ("fix!: stop retry storm in billing", ReliabilityFix),
        ("Fix crash when payment token is expired", ReliabilityFix),
        ("hotfix: pin checkout connection pool limit", ReliabilityFix),
        ("HOTFIX(payments): stop double charge", ReliabilityFix),
        ("bugfix: prevent deadlock in queue worker", ReliabilityFix),
        (
            "reliability: add circuit breaker for stripe client",
            ReliabilityFix,
        ),
        (
            "Improve checkout reliability under burst traffic",
            ReliabilityFix,
        ),
        (
            "[incident] mitigate checkout API latency spike",
            ReliabilityFix,
        ),
        ("[exception] handle TypeError in chargeCard", ReliabilityFix),
        ("Incident fix for checkout timeout", ReliabilityFix),
        ("Exception fix in billing webhook", ReliabilityFix),
        ("Revert \"feat: launch loyalty points banner\"", Revert),
        ("revert(checkout): roll back promo pricing", Revert),
        ("Rollback v2.3.1 payment pipeline", Revert),
        ("security: patch JWT signature verification", SecurityFix),
        ("Patch CVE-2026-4412 in cookie parser", SecurityFix),
    ] {
        let result = classify(title, None, &[]);
        assert!(result.is_reliability_or_fix, "{title}");
        assert_eq!(result.classification, expected, "{title}");
        assert!(is_reliability_or_fix_pull_request(
            &PullRequestClassificationInput {
                title: Some(title),
                ..PullRequestClassificationInput::default()
            }
        ));
    }
    let hotfix = classify("Ship the hotfix for checkout", None, &[]);
    assert_eq!(
        (hotfix.reason.as_deref(), hotfix.matched_signal.as_deref()),
        (
            Some("pull request title indicates hotfix work"),
            Some("title:hotfix")
        )
    );
    let revert = classify("Revert \"feat: x\"", None, &[]);
    assert_eq!(revert.matched_signal.as_deref(), Some("title:revert \""));
    let word_inside = classify("Update hotfixes page copy", None, &[]);
    assert!(
        !word_inside.is_reliability_or_fix,
        "a word inside another is no word"
    );
}

#[test]
fn a_fix_a_revert_or_oneuptime_ais_own_branch_is_told_by_its_branch() {
    use ProductionReviewPullRequestClassification::{ReliabilityFix, Revert, SecurityFix};
    for (branch, expected) in [
        ("oneuptime/fix-null-check", ReliabilityFix),
        ("oneuptime/incident-42", ReliabilityFix),
        ("oneuptime-fix-timeout", ReliabilityFix),
        ("oneuptime-ai/fix-checkout-500", ReliabilityFix),
        ("oneuptime-revert-pr-42-a1b2c3d", Revert),
        ("oneuptime-ai/revert-pr-99", Revert),
        ("fix/card-null", ReliabilityFix),
        ("hotfix/payments-outage", ReliabilityFix),
        ("bugfix/queue-leak", ReliabilityFix),
        ("reliability/circuit-breaker", ReliabilityFix),
        ("incident/inc-45-mitigation", ReliabilityFix),
        ("revert/loyalty-banner", Revert),
        ("rollback/v2-deploy", Revert),
        ("security/patch-jwt", SecurityFix),
    ] {
        let result = classify("Update checkout handler", Some(branch), &[]);
        assert!(result.is_reliability_or_fix, "{branch}");
        assert_eq!(result.classification, expected, "{branch}");
    }
    let ai = classify(
        "Update checkout handler",
        Some("oneuptime/fix-null-check"),
        &[],
    );
    assert_eq!(
        (ai.reason.as_deref(), ai.matched_signal.as_deref()),
        (
            Some("branch \"oneuptime/fix-null-check\" is a OneUptime AI fix branch"),
            Some("branch:oneuptime/")
        )
    );
    // A bare name is matched as Node matched it: through the list's first prefix.
    let bare_revert = classify("Update", Some("Revert"), &[]);
    assert_eq!(
        bare_revert.matched_signal.as_deref(),
        Some("branch:revert/")
    );
    let bare_fix = classify("Update", Some("fix"), &[]);
    assert_eq!(
        (
            bare_fix.reason.as_deref(),
            bare_fix.matched_signal.as_deref()
        ),
        (
            Some("branch \"fix\" is a OneUptime AI fix branch"),
            Some("branch:oneuptime/")
        )
    );
}

#[test]
fn a_fix_a_revert_or_a_security_fix_is_told_by_its_labels() {
    use ProductionReviewPullRequestClassification::{ReliabilityFix, Revert, SecurityFix};
    for (label, expected) in [
        ("fix", ReliabilityFix),
        ("bug", ReliabilityFix),
        ("hotfix", ReliabilityFix),
        ("reliability", ReliabilityFix),
        ("incident-fix", ReliabilityFix),
        ("exception-fix", ReliabilityFix),
        ("sev1", ReliabilityFix),
        ("p0", ReliabilityFix),
        ("type: bugfix", ReliabilityFix),
        ("kind/reliability", ReliabilityFix),
        ("deploy-freeze-exempt", ReliabilityFix),
        ("revert", Revert),
        ("rollback", Revert),
        ("security", SecurityFix),
    ] {
        let result = classify(
            "Update checkout service",
            Some("user/change-123"),
            &labels(&[label]),
        );
        assert!(result.is_reliability_or_fix, "{label}");
        assert_eq!(result.classification, expected, "{label}");
    }
    let labeled = classify("Update", None, &labels(&["  Type: BugFix "]));
    assert_eq!(
        (labeled.reason.as_deref(), labeled.matched_signal.as_deref()),
        (Some("labeled \"Type: BugFix\""), Some("label:type: bugfix"))
    );
    // Only the first hundred labels are read.
    let mut many = vec!["ui".to_string(); 100];
    many.push("hotfix".to_string());
    assert!(!classify("Update", None, &many).is_reliability_or_fix);
}

#[test]
fn the_changes_own_flag_category_and_body_directive_exempt_it() {
    assert!(is_reliability_or_fix_pull_request(
        &PullRequestClassificationInput {
            title: Some("Update billing"),
            is_reliability_fix: Some(true),
            ..PullRequestClassificationInput::default()
        }
    ));
    assert!(is_reliability_or_fix_pull_request(
        &PullRequestClassificationInput {
            title: Some("Update billing"),
            category: Some(PolicyActionCategory::ReliabilityFix),
            ..PullRequestClassificationInput::default()
        }
    ));
    assert_eq!(
        classify_pull_request(&PullRequestClassificationInput {
            title: Some("Update billing"),
            category: Some(PolicyActionCategory::SecurityFix),
            ..PullRequestClassificationInput::default()
        })
        .classification,
        ProductionReviewPullRequestClassification::SecurityFix
    );
    assert!(is_reliability_or_fix_pull_request(
        &PullRequestClassificationInput {
            title: Some("Update billing"),
            body: Some("Emergency mitigation.\n\noneuptime:deploy-freeze-exempt"),
            ..PullRequestClassificationInput::default()
        }
    ));
    // A directive past the part of the body scanned is not read.
    let long_body = format!("{}oneuptime:deploy-freeze-exempt", "a".repeat(10_000));
    assert!(!is_reliability_or_fix_pull_request(
        &PullRequestClassificationInput {
            title: Some("Update billing"),
            body: Some(&long_body),
            ..PullRequestClassificationInput::default()
        }
    ));
}

#[test]
fn a_feature_or_standard_change_is_never_taken_for_a_fix() {
    for (title, branch, list) in [
        (
            "feat: add loyalty points checkout banner",
            "feat/loyalty-banner",
            vec!["feature", "frontend"],
        ),
        (
            "feat(checkout): add fixture loader for discount codes",
            "feature/add-fixture",
            vec!["enhancement"],
        ),
        (
            "feat: prefix user ids with tenant slug",
            "feat/prefix-ids",
            vec![],
        ),
        (
            "feat(dashboard): add reliability marketing showcase card",
            "feat/reliability-card",
            vec!["ui"],
        ),
        (
            "Refactor checkout controller layout",
            "oneuptime-ai/feat",
            vec!["refactor"],
        ),
        (
            "chore: bump eslint to v9",
            "chore/bump-eslint",
            vec!["dependencies"],
        ),
        (
            "docs: update API getting started guide",
            "docs/getting-started",
            vec!["documentation"],
        ),
    ] {
        let result = classify(title, Some(branch), &labels(&list));
        assert!(!result.is_reliability_or_fix, "{title}");
        assert_eq!(
            result.classification,
            ProductionReviewPullRequestClassification::FeatureOrStandard
        );
        assert_eq!((result.reason, result.matched_signal), (None, None));
    }
}

#[test]
fn a_check_fails_on_a_freeze_only_where_a_repository_or_pull_request_opts_in() {
    use ProductionReviewSloFreezeCheckEnforcement::{ActionRequired, Failure, None as Off};
    let resolve =
        |input: SloFreezeCheckEnforcementInput<'_>| resolve_slo_freeze_check_enforcement(&input);
    assert_eq!(resolve(SloFreezeCheckEnforcementInput::default()), Off);
    let (backend, feature) = (labels(&["backend", "tier-1"]), labels(&["feature"]));
    assert_eq!(
        resolve(SloFreezeCheckEnforcementInput {
            repository_labels: &backend,
            pull_request_labels: &feature,
            pull_request_body: Some("Standard feature PR."),
            ..SloFreezeCheckEnforcementInput::default()
        }),
        Off
    );
    for (repository, pull_request, body, task, expected) in [
        (
            vec!["enforce-slo-freeze"],
            vec![],
            None,
            None,
            ActionRequired,
        ),
        (
            vec!["slo-deploy-freeze:failure"],
            vec![],
            None,
            None,
            Failure,
        ),
        (
            vec![],
            vec!["oneuptime:enforce-slo-freeze"],
            None,
            None,
            ActionRequired,
        ),
        (
            vec![],
            vec!["enforce-slo-freeze:failure"],
            None,
            None,
            Failure,
        ),
        (
            vec![],
            vec![],
            Some("Checks enabled.\noneuptime:enforce-slo-freeze"),
            None,
            ActionRequired,
        ),
        (
            vec![],
            vec![],
            Some("oneuptime:enforce-slo-freeze=failure"),
            None,
            Failure,
        ),
        (vec![], vec![], None, Some(ActionRequired), ActionRequired),
        (vec![], vec![], None, Some(Failure), Failure),
        (
            vec!["enforce-slo-freeze"],
            vec!["enforce-slo-freeze:failure"],
            None,
            None,
            Failure,
        ),
        (
            vec!["enforce-slo-freeze:failure"],
            vec!["enforce-slo-freeze"],
            None,
            Some(ActionRequired),
            Failure,
        ),
    ] {
        let (repository, pull_request) = (labels(&repository), labels(&pull_request));
        assert_eq!(
            resolve(SloFreezeCheckEnforcementInput {
                repository_labels: &repository,
                pull_request_labels: &pull_request,
                pull_request_body: body,
                task_context_enforcement: task,
            }),
            expected,
            "{repository:?} {pull_request:?} {body:?} {task:?}"
        );
    }
}

fn slo(id: &str, name: &str) -> SloErrorBudgetInput {
    SloErrorBudgetInput {
        id: Some(id.to_string()),
        name: Some(name.to_string()),
        service_ids: vec![CHECKOUT.to_string()],
        ..SloErrorBudgetInput::default()
    }
}

fn exhausted_tier() -> SloPolicyTierInput {
    SloPolicyTierInput {
        id: Some(TIER_EXHAUSTED.to_string()),
        service_level_objective_id: Some(AVAILABILITY.to_string()),
        name: Some("Budget exhausted".to_string()),
        threshold_percentage: Some(0.0),
        what_we_do: Some("Freeze non-critical releases until budget recovers.".to_string()),
        freezes_deployments: Some(true),
        is_enabled: Some(true),
    }
}

fn burn_rule(threshold: f64) -> SloBurnRateInput {
    SloBurnRateInput {
        id: Some(Uuid::new_v4().to_string()),
        service_level_objective_id: Some(AVAILABILITY.to_string()),
        name: Some("Fast burn".to_string()),
        is_enabled: Some(true),
        burn_rate_threshold: Some(threshold),
        should_create_incident: Some(false),
        ..SloBurnRateInput::default()
    }
}

fn evaluate(
    slos: &[SloErrorBudgetInput],
    tiers: &[SloPolicyTierInput],
    rules: &[SloBurnRateInput],
) -> SloErrorBudgetEvaluation {
    evaluate_slo_error_budget_state(
        slos,
        tiers,
        rules,
        &EvaluateSloErrorBudgetOptions::default(),
    )
}

#[test]
fn no_enabled_slo_freezes_nothing() {
    let empty = evaluate(&[], &[], &[]);
    assert_eq!(empty, SloErrorBudgetEvaluation::empty());
    assert!(empty.deployments_allowed && !empty.has_configured_slos);
    assert_eq!(empty.recommended_effect, PolicyDecisionEffect::Allow);
    let inactive = evaluate(
        &[
            SloErrorBudgetInput {
                is_archived: Some(true),
                deployments_allowed: Some(false),
                ..slo(AVAILABILITY, "Archived Frozen SLO")
            },
            SloErrorBudgetInput {
                is_enabled: Some(false),
                deployments_allowed: Some(false),
                ..slo(LATENCY, "Disabled Frozen SLO")
            },
        ],
        &[],
        &[],
    );
    assert!(!inactive.has_configured_slos && inactive.deployments_allowed);
    assert_eq!(inactive.policy_error_budget_freeze, None);
}

#[test]
fn healthy_slos_allow_and_freeze_nothing() {
    let evaluation = evaluate(
        &[SloErrorBudgetInput {
            deployments_allowed: Some(true),
            slo_status: Some("Healthy".to_string()),
            error_budget_remaining_percentage: Some(92.5),
            current_burn_rate: Some(0.4),
            ..slo(AVAILABILITY, "Checkout Availability")
        }],
        &[],
        &[],
    );
    assert!(evaluation.has_configured_slos);
    assert_eq!(evaluation.evaluated_slo_count, 1);
    assert!(evaluation.deployments_allowed && !evaluation.is_frozen);
    assert!(!evaluation.is_burn_rate_elevated && !evaluation.is_burn_rate_critical);
    assert_eq!(
        evaluation.tightening_mode,
        PolicyErrorBudgetTighteningMode::None
    );
    assert_eq!(evaluation.recommended_effect, PolicyDecisionEffect::Allow);
    assert_eq!(evaluation.policy_error_budget_freeze, None);
}

#[test]
fn a_frozen_slo_denies_and_exempts_fixes() {
    let evaluation = evaluate(
        &[SloErrorBudgetInput {
            deployments_allowed: Some(false),
            deployments_frozen_at: at("2026-12-07T14:30:00Z"),
            current_error_budget_policy_tier_id: Some(TIER_EXHAUSTED.to_uppercase()),
            current_error_budget_policy_tier_name: Some("Budget exhausted".to_string()),
            error_budget_remaining_percentage: Some(-1.5),
            current_burn_rate: Some(8.2),
            slo_status: Some("Budget Exhausted".to_string()),
            ..slo(AVAILABILITY, "Checkout Availability 99.9%")
        }],
        &[exhausted_tier()],
        &[],
    );
    assert!(evaluation.is_frozen && !evaluation.deployments_allowed);
    assert_eq!(
        evaluation.active_policy_tier_name.as_deref(),
        Some("Budget exhausted")
    );
    assert_eq!(
        evaluation.active_policy_tier_what_we_do.as_deref(),
        Some("Freeze non-critical releases until budget recovers.")
    );
    assert_eq!(evaluation.highest_burn_rate, Some(8.2));
    assert_eq!(
        evaluation.tightening_mode,
        PolicyErrorBudgetTighteningMode::Frozen
    );
    assert_eq!(evaluation.recommended_effect, PolicyDecisionEffect::Deny);
    assert_eq!(evaluation.frozen_slos.len(), 1);
    assert_eq!(
        evaluation.frozen_slos[0].frozen_at.as_deref(),
        Some("2026-12-07T14:30:00.000Z")
    );
    assert_eq!(
        evaluation.frozen_slos[0].policy_tier_id.as_deref(),
        Some(TIER_EXHAUSTED)
    );
    assert_eq!(
        evaluation.policy_error_budget_freeze,
        Some(PolicyErrorBudgetFreezeStatus {
            is_frozen: true,
            reason: Some(
                "Deployments are frozen by SLO error budget policy for \"Checkout Availability 99.9%\" (tier \"Budget exhausted\").".to_string()
            ),
            service_id: Some(CHECKOUT.to_string()),
            slo_id: Some(AVAILABILITY.to_string()),
            slo_name: Some("Checkout Availability 99.9%".to_string()),
            exempt_reliability_fixes: Some(true),
            effect: Some(PolicyDecisionEffect::Deny),
            active_tier_name: Some("Budget exhausted".to_string()),
            highest_burn_rate: Some(8.2),
            deployments_allowed: Some(false),
            tightening_mode: Some(PolicyErrorBudgetTighteningMode::Frozen),
            request_exempted_reason: None,
        })
    );
    // Two frozen SLOs: the reason counts the other.
    let two = evaluate(
        &[
            SloErrorBudgetInput {
                deployments_allowed: Some(false),
                ..slo(AVAILABILITY, "A")
            },
            SloErrorBudgetInput {
                deployments_allowed: Some(false),
                service_ids: vec![CHECKOUT.to_string(), BILLING.to_string()],
                ..slo(LATENCY, "B")
            },
        ],
        &[],
        &[],
    );
    let freeze = two.policy_error_budget_freeze.unwrap_or_default();
    assert_eq!(
        freeze.reason.as_deref(),
        Some("Deployments are frozen by SLO error budget policy for \"A\" and 1 other frozen SLO.")
    );
}

#[test]
fn an_unread_gate_is_read_from_the_policy_tier_the_budget_is_in() {
    let evaluation = evaluate(
        &[SloErrorBudgetInput {
            error_budget_remaining_percentage: Some(0.0),
            ..slo(AVAILABILITY, "Checkout Availability")
        }],
        &[SloPolicyTierInput {
            name: Some("Freeze Window".to_string()),
            ..exhausted_tier()
        }],
        &[],
    );
    assert!(evaluation.is_frozen && !evaluation.deployments_allowed);
    assert_eq!(
        evaluation.active_policy_tier_name.as_deref(),
        Some("Freeze Window")
    );
    assert_eq!(evaluation.recommended_effect, PolicyDecisionEffect::Deny);
    // A stored gate that allows deployments is believed over the tier.
    let stored = evaluate(
        &[SloErrorBudgetInput {
            error_budget_remaining_percentage: Some(0.0),
            deployments_allowed: Some(true),
            ..slo(AVAILABILITY, "Checkout Availability")
        }],
        &[exhausted_tier()],
        &[],
    );
    assert!(!stored.is_frozen);
    assert_eq!(
        stored.tightening_mode,
        PolicyErrorBudgetTighteningMode::CautionTier
    );
}

#[test]
fn an_elevated_burn_or_a_firing_rule_asks_one_person() {
    let elevated = evaluate(
        &[SloErrorBudgetInput {
            deployments_allowed: Some(true),
            slo_status: Some("At Risk".to_string()),
            error_budget_remaining_percentage: Some(40.0),
            current_burn_rate: Some(SLO_HIGH_BURN_RATE_THRESHOLD + 0.5),
            ..slo(AVAILABILITY, "Checkout Availability")
        }],
        &[],
        &[],
    );
    assert!(
        !elevated.is_frozen && elevated.is_burn_rate_elevated && !elevated.is_burn_rate_critical
    );
    assert_eq!(
        elevated.tightening_mode,
        PolicyErrorBudgetTighteningMode::ElevatedBurn
    );
    assert_eq!(
        elevated.recommended_effect,
        PolicyDecisionEffect::RequireApproval
    );
    let freeze = elevated.policy_error_budget_freeze.unwrap_or_default();
    assert_eq!(freeze.effect, Some(PolicyDecisionEffect::RequireApproval));
    assert_eq!(freeze.exempt_reliability_fixes, Some(true));
    assert_eq!(
        freeze.reason.as_deref(),
        Some("SLO \"Checkout Availability\" has an elevated error-budget burn rate (6.5x burn rate); human approval is required for non-fix changes.")
    );

    let firing = evaluate(
        &[SloErrorBudgetInput {
            deployments_allowed: Some(true),
            slo_status: Some("Healthy".to_string()),
            error_budget_remaining_percentage: Some(70.0),
            current_burn_rate: Some(3.1),
            ..slo(AVAILABILITY, "Checkout Availability")
        }],
        &[],
        &[SloBurnRateInput {
            last_alert_created_at: at("2026-12-07T14:50:00Z"),
            ..burn_rule(6.0)
        }],
    );
    assert!(firing.is_burn_rate_elevated);
    assert_eq!(
        firing.tightening_mode,
        PolicyErrorBudgetTighteningMode::ElevatedBurn
    );
    assert!(firing.evaluated_slos[0].has_firing_burn_rate_rule);

    let resolved = evaluate(
        &[SloErrorBudgetInput {
            deployments_allowed: Some(true),
            slo_status: Some("Healthy".to_string()),
            error_budget_remaining_percentage: Some(70.0),
            current_burn_rate: Some(1.0),
            ..slo(AVAILABILITY, "Checkout Availability")
        }],
        &[],
        &[SloBurnRateInput {
            last_alert_created_at: at("2026-12-07T14:00:00Z"),
            last_alert_resolved_at: at("2026-12-07T14:30:00Z"),
            ..burn_rule(6.0)
        }],
    );
    assert_eq!(
        resolved.tightening_mode,
        PolicyErrorBudgetTighteningMode::None
    );
    assert_eq!(resolved.policy_error_budget_freeze, None);

    // An SLO nothing measures fires no rule, whatever the rule's columns say.
    let paused = evaluate(
        &[SloErrorBudgetInput {
            slo_status: Some("Paused".to_string()),
            ..slo(AVAILABILITY, "Checkout Availability")
        }],
        &[],
        &[SloBurnRateInput {
            last_incident_created_at: at("2026-12-07T14:00:00Z"),
            ..burn_rule(20.0)
        }],
    );
    assert_eq!(
        paused.tightening_mode,
        PolicyErrorBudgetTighteningMode::None
    );
}

#[test]
fn a_critical_burn_asks_two_people() {
    let critical = evaluate(
        &[SloErrorBudgetInput {
            deployments_allowed: Some(true),
            slo_status: Some("At Risk".to_string()),
            error_budget_remaining_percentage: Some(30.0),
            current_burn_rate: Some(SLO_CRITICAL_BURN_RATE_THRESHOLD + 1.6),
            ..slo(AVAILABILITY, "Checkout Availability")
        }],
        &[],
        &[],
    );
    assert!(
        critical.is_burn_rate_critical && critical.is_burn_rate_elevated && !critical.is_frozen
    );
    assert_eq!(
        critical.tightening_mode,
        PolicyErrorBudgetTighteningMode::CriticalBurn
    );
    assert_eq!(
        critical.recommended_effect,
        PolicyDecisionEffect::RequireTwoPersonApproval
    );
    let freeze = critical.policy_error_budget_freeze.unwrap_or_default();
    assert_eq!(
        (
            freeze.is_frozen,
            freeze.deployments_allowed,
            freeze.highest_burn_rate
        ),
        (true, Some(true), Some(16.0))
    );
    assert_eq!(
        freeze.reason.as_deref(),
        Some("SLO \"Checkout Availability\" is experiencing a critical error-budget burn-rate spike at 16x; two-person approval is required for non-fix changes.")
    );
    // A firing rule that declares incidents is critical whatever its threshold.
    let incident_rule = evaluate(
        &[slo(AVAILABILITY, "Checkout Availability")],
        &[],
        &[SloBurnRateInput {
            should_create_incident: Some(true),
            is_firing: Some(true),
            ..burn_rule(2.0)
        }],
    );
    assert_eq!(
        incident_rule.tightening_mode,
        PolicyErrorBudgetTighteningMode::CriticalBurn
    );
}

#[test]
fn a_policy_tier_at_a_quarter_of_the_budget_or_less_asks_one_person() {
    let evaluation = evaluate(
        &[SloErrorBudgetInput {
            deployments_allowed: Some(true),
            current_error_budget_policy_tier_id: Some(TIER_RELIABILITY_FIRST.to_string()),
            current_error_budget_policy_tier_name: Some("Reliability first".to_string()),
            error_budget_remaining_percentage: Some(18.0),
            current_burn_rate: Some(0.8),
            slo_status: Some("At Risk".to_string()),
            ..slo(AVAILABILITY, "Checkout Availability")
        }],
        &[SloPolicyTierInput {
            id: Some(TIER_RELIABILITY_FIRST.to_string()),
            name: Some("Reliability first".to_string()),
            threshold_percentage: Some(25.0),
            freezes_deployments: Some(false),
            ..exhausted_tier()
        }],
        &[],
    );
    assert!(evaluation.deployments_allowed);
    assert_eq!(
        evaluation.tightening_mode,
        PolicyErrorBudgetTighteningMode::CautionTier
    );
    assert_eq!(
        evaluation.recommended_effect,
        PolicyDecisionEffect::RequireApproval
    );
    assert_eq!(
        evaluation.active_policy_tier_name.as_deref(),
        Some("Reliability first")
    );
    assert_eq!(
        evaluation
            .policy_error_budget_freeze
            .and_then(|freeze| freeze.reason),
        Some("SLO \"Checkout Availability\" is in the \"Reliability first\" error-budget policy tier; human approval is required for non-fix changes.".to_string())
    );
}

#[test]
fn the_most_severe_slo_comes_first() {
    let evaluation = evaluate(
        &[
            SloErrorBudgetInput {
                error_budget_remaining_percentage: Some(50.0),
                current_burn_rate: Some(7.0),
                ..slo(Uuid::new_v4().to_string().as_str(), "b healthy-ish")
            },
            SloErrorBudgetInput {
                error_budget_remaining_percentage: Some(10.0),
                current_burn_rate: Some(7.0),
                ..slo(Uuid::new_v4().to_string().as_str(), "c low budget")
            },
            SloErrorBudgetInput {
                deployments_allowed: Some(false),
                ..slo(Uuid::new_v4().to_string().as_str(), "z frozen")
            },
            SloErrorBudgetInput {
                current_burn_rate: Some(20.0),
                ..slo(Uuid::new_v4().to_string().as_str(), "y critical")
            },
            SloErrorBudgetInput {
                error_budget_remaining_percentage: Some(50.0),
                current_burn_rate: Some(7.0),
                ..slo(Uuid::new_v4().to_string().as_str(), "A healthy-ish")
            },
        ],
        &[],
        &[],
    );
    assert_eq!(
        evaluation
            .evaluated_slos
            .iter()
            .map(|summary| summary.slo_name.as_str())
            .collect::<Vec<_>>(),
        [
            "z frozen",
            "y critical",
            "c low budget",
            "A healthy-ish",
            "b healthy-ish"
        ]
    );
}

#[test]
fn a_requests_services_and_repository_are_read_from_its_target_and_metadata() {
    let mut request = PolicyEvaluationRequest::new(
        PROJECT,
        PolicyExecutionPlane::CodeWrite,
        "code.open_pull_request",
        PolicyRiskTier::StandardWrite,
    );
    request.target = Some(PolicyTarget {
        service_id: Some(format!(" {CHECKOUT} ")),
        service_ids: Some(vec![
            CHECKOUT.to_uppercase(),
            "not-an-id".to_string(),
            BILLING.to_string(),
        ]),
        repository_id: Some(REPOSITORY.to_string()),
        ..PolicyTarget::default()
    });
    request.metadata = json!({ "serviceIds": [LATENCY, 7, "  "], "codeRepositoryId": "x" })
        .as_object()
        .cloned();
    assert_eq!(
        SloBudgetPolicyCheck::extract_policy_request_targets(Some(&request)),
        PolicyRequestSloTargets {
            service_ids: vec![
                CHECKOUT.to_string(),
                BILLING.to_string(),
                LATENCY.to_string()
            ],
            code_repository_id: Some(REPOSITORY.to_string()),
        }
    );
    assert!(SloBudgetPolicyCheck::has_policy_request_target(Some(
        &request
    )));
    assert!(!SloBudgetPolicyCheck::has_policy_request_target(None));
    request.target = None;
    request.metadata = json!({ "codeRepositoryId": format!(" {REPOSITORY} ") })
        .as_object()
        .cloned();
    assert_eq!(
        SloBudgetPolicyCheck::extract_policy_request_targets(Some(&request)),
        PolicyRequestSloTargets {
            service_ids: Vec::new(),
            code_repository_id: Some(REPOSITORY.to_string()),
        }
    );
}

fn scoped(id: &str, name: &str) -> Option<ScopedService> {
    Some(ScopedService {
        id: Uuid::parse_str(id).ok()?,
        name: name.to_string(),
        method: "stack-trace",
        evidence: String::new(),
        path_in_repository: None,
    })
}

#[test]
fn a_reviews_slo_budget_names_the_repositorys_service_and_flags_a_feature() {
    let Some(checkout) = scoped(CHECKOUT, "checkout-api") else {
        return;
    };
    let services_by_id: HashMap<Uuid, &ScopedService> = HashMap::from([(checkout.id, &checkout)]);
    let evaluation = evaluate(
        &[
            SloErrorBudgetInput {
                deployments_allowed: Some(false),
                current_error_budget_policy_tier_name: Some("Budget exhausted".to_string()),
                error_budget_remaining_percentage: Some(-1.456),
                current_burn_rate: Some(8.236),
                deployments_frozen_at: Utc.with_ymd_and_hms(2026, 12, 7, 14, 30, 0).single(),
                service_ids: vec![BILLING.to_string(), CHECKOUT.to_string()],
                ..slo(AVAILABILITY, "Checkout Availability")
            },
            SloErrorBudgetInput {
                current_burn_rate: Some(7.0),
                service_ids: vec![BILLING.to_string()],
                ..slo(LATENCY, "Billing Latency")
            },
        ],
        &[],
        &[],
    );
    let feature = PullRequestMetadata {
        title: Some("feat: loyalty banner".to_string()),
        branch_name: Some("feat/loyalty".to_string()),
        labels: Vec::new(),
        body: None,
    };
    let budget = build_slo_error_budget_json(
        &evaluation,
        &services_by_id,
        Some(&feature),
        Some(ProductionReviewSloFreezeCheckEnforcement::Failure),
    );
    assert_eq!(
        serde_json::to_value(&budget).ok(),
        Some(json!({
            "evaluatedSloCount": 2,
            "deploymentsAllowed": false,
            "isFrozen": true,
            "isBurnRateElevated": true,
            "isBurnRateCritical": false,
            "activePolicyTierName": "Budget exhausted",
            "highestBurnRate": 8.24,
            "frozenSlos": [{
                "sloId": AVAILABILITY,
                "sloName": "Checkout Availability",
                "serviceId": CHECKOUT,
                "serviceName": "checkout-api",
                "deploymentsAllowed": false,
                "policyTierName": "Budget exhausted",
                "errorBudgetRemainingPercentage": -1.46,
                "currentBurnRate": 8.24,
                "frozenAt": "2026-12-07T14:30:00.000Z"
            }],
            "burningSlos": [{
                "sloId": LATENCY,
                "sloName": "Billing Latency",
                "deploymentsAllowed": true,
                "currentBurnRate": 7.0
            }],
            "isExemptPullRequest": false,
            "exemptionClassification": "feature_or_standard",
            "flaggedAsFeatureDuringFreeze": true,
            "checkEnforcement": "failure",
            "escalatesCheck": true
        }))
    );
    let fix = PullRequestMetadata {
        title: Some("fix: null card".to_string()),
        ..feature
    };
    let exempt = build_slo_error_budget_json(&evaluation, &services_by_id, Some(&fix), None);
    assert!(exempt.is_exempt_pull_request && !exempt.flagged_as_feature_during_freeze);
    assert_eq!(
        (exempt.check_enforcement, exempt.escalates_check),
        (
            Some(ProductionReviewSloFreezeCheckEnforcement::None),
            Some(false)
        )
    );
    assert_eq!(
        exempt.exemption_reason.as_deref(),
        Some("pull request title indicates a reliability or bug fix")
    );
}

/// The scope of a test of its own: the repository serves checkout, or fails.
struct Scope {
    fails: bool,
}

#[async_trait]
impl ScopeReads for Scope {
    async fn repository_services(
        &self,
        _project_id: Uuid,
        _code_repository_id: Uuid,
    ) -> Result<RepositoryServices, DbError> {
        if self.fails {
            return Err(DbError::Database("the scope is away".to_string()));
        }
        Ok(RepositoryServices {
            repository: None,
            services: scoped(CHECKOUT, "checkout-api").into_iter().collect(),
            gap: None,
        })
    }

    async fn resolvable_repositories(
        &self,
        _project_id: Uuid,
    ) -> Result<Vec<ResolvableRepository>, DbError> {
        Ok(Vec::new())
    }

    async fn rum_applications(
        &self,
        _project_id: Uuid,
    ) -> Result<Vec<RumApplicationFacts>, DbError> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn the_slos_of_the_services_and_their_monitors_are_read_held_to_the_project(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let other_slo = Uuid::new_v4();
    let deleted_slo = Uuid::new_v4();
    let status = Uuid::new_v4();
    let sql = format!(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ('{PROJECT}', 'Budget Co', 'budget-co', 1, now(), now()),
                  ('{OTHER_PROJECT}', 'Other Co', 'other-co', 1, now(), now());
           INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{CHECKOUT}', 1, '{PROJECT}', 'checkout-api', 'checkout-api'),
                  ('{BILLING}', 1, '{PROJECT}', 'billing-worker', 'billing-worker');
           INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ('{status}', 1, '{PROJECT}', 'Operational', 'operational', '#22c55e', 1);
           INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ('{MONITOR}', 1, '{PROJECT}', 'Checkout', 'checkout', 'Manual', '{status}');
           INSERT INTO "MonitorService" ("monitorId", "serviceId") VALUES ('{MONITOR}', '{CHECKOUT}');
           INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug", "targetPercentage", "deploymentsAllowed", "currentBurnRate", "errorBudgetRemainingPercentage", "sloStatus")
           VALUES ('{AVAILABILITY}', 1, '{PROJECT}', 'Checkout Request Success', 'checkout-request-success', 99.9, true, 1.2, 80, 'Healthy'),
                  ('{LATENCY}', 1, '{PROJECT}', 'Checkout Uptime Monitor SLO', 'checkout-uptime', 99.9, false, 10.5, 0, 'Budget Exhausted'),
                  ('{other_slo}', 1, '{OTHER_PROJECT}', 'Someone else''s frozen SLO', 'elsewhere', 99.9, false, 50, 0, 'Budget Exhausted');
           INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug", "targetPercentage", "deploymentsAllowed", "deletedAt")
           VALUES ('{deleted_slo}', 1, '{PROJECT}', 'Deleted frozen SLO', 'deleted', 99.9, false, now());
           INSERT INTO "ServiceLevelObjectiveService" ("serviceLevelObjectiveId", "serviceId")
           VALUES ('{AVAILABILITY}', '{CHECKOUT}'), ('{AVAILABILITY}', '{BILLING}'),
                  ('{LATENCY}', '{BILLING}'),
                  ('{other_slo}', '{CHECKOUT}'), ('{deleted_slo}', '{CHECKOUT}');
           INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId")
           VALUES ('{LATENCY}', '{MONITOR}');
           INSERT INTO "ServiceLevelObjectiveErrorBudgetPolicyTier" ("_id", "version", "projectId", "serviceLevelObjectiveId", "name", "thresholdPercentage", "whatWeDo", "freezesDeployments")
           VALUES ('{TIER_EXHAUSTED}', 1, '{PROJECT}', '{LATENCY}', 'Budget exhausted', 0, 'Freeze releases.', true);"#
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&pool)
        .await?;

    let options = SloBudgetCheckQueryOptions::default();
    let result = check_for_services(&pool, PROJECT, &[CHECKOUT.to_string()], &options).await;
    assert_eq!(result.check_error, None);
    assert_eq!(result.checked_service_ids, [CHECKOUT.to_string()]);
    let evaluation = &result.evaluation;
    assert!(evaluation.has_configured_slos);
    assert_eq!(
        evaluation.evaluated_slo_count, 2,
        "{:?}",
        evaluation.evaluated_slos
    );
    assert!(evaluation.is_frozen && !evaluation.deployments_allowed);
    assert_eq!(
        evaluation
            .frozen_slos
            .iter()
            .map(|summary| (
                summary.slo_name.as_str(),
                summary.policy_tier_name.as_deref()
            ))
            .collect::<Vec<_>>(),
        [("Checkout Uptime Monitor SLO", Some("Budget exhausted"))]
    );
    // Read by service, an SLO names the services asked; by monitor, every service it is on.
    let services_of = |name: &str| {
        evaluation
            .evaluated_slos
            .iter()
            .find(|summary| summary.slo_name == name)
            .map(|summary| summary.service_ids.clone())
    };
    assert_eq!(
        services_of("Checkout Request Success"),
        Some(vec![CHECKOUT.to_string()])
    );
    assert_eq!(
        services_of("Checkout Uptime Monitor SLO"),
        Some(vec![BILLING.to_string()])
    );

    // Another project's id reads nothing of this one's.
    let elsewhere =
        check_for_services(&pool, OTHER_PROJECT, &[BILLING.to_string()], &options).await;
    assert!(!elsewhere.evaluation.has_configured_slos);
    // No id, no read.
    let no_ids = check_for_services(&pool, PROJECT, &["nope".to_string()], &options).await;
    assert!(no_ids.checked_service_ids.is_empty() && !no_ids.evaluation.has_configured_slos);

    // The repository's services come from its scope.
    let checks = SloBudgetPolicyCheck::new(pool.clone()).with_scope(Arc::new(
        ProductionReviewScope::new(Arc::new(Scope { fails: false })),
    ));
    let by_repository = checks
        .check_for_repository(PROJECT, REPOSITORY, &options)
        .await;
    assert_eq!(by_repository.checked_service_ids, [CHECKOUT.to_string()]);
    assert!(by_repository.evaluation.is_frozen);
    let failing = SloBudgetPolicyCheck::new(pool.clone()).with_scope(Arc::new(
        ProductionReviewScope::new(Arc::new(Scope { fails: true })),
    ));
    let unresolved = failing
        .check_for_repository(PROJECT, REPOSITORY, &options)
        .await;
    assert!(!unresolved.evaluation.is_frozen && unresolved.check_error.is_some());
    // Without a scope a repository's services are not worked out, and it says so.
    let unscoped = SloBudgetPolicyCheck::new(pool.clone())
        .check_for_repository(PROJECT, REPOSITORY, &options)
        .await;
    assert_eq!(
        (
            unscoped.evaluation.is_frozen,
            unscoped.check_error.as_deref()
        ),
        (false, Some(NO_REPOSITORY_SCOPE_MESSAGE))
    );

    // A policy request: a feature is held, a fix is told it is exempt, and the freeze names
    // the service only when the request targets it.
    let mut request = PolicyEvaluationRequest::new(
        PROJECT,
        PolicyExecutionPlane::CodeWrite,
        "code.open_pull_request",
        PolicyRiskTier::StandardWrite,
    );
    request.target = Some(PolicyTarget {
        service_id: Some(CHECKOUT.to_string()),
        branch_name: Some("feat/loyalty".to_string()),
        ..PolicyTarget::default()
    });
    let held = checks
        .check_for_policy_request(PROJECT, &request, &options)
        .await
        .unwrap_or_default();
    assert_eq!(
        (
            held.is_frozen,
            held.effect,
            held.service_id.as_deref(),
            held.request_exempted_reason.as_deref()
        ),
        (true, Some(PolicyDecisionEffect::Deny), None, None)
    );
    request.target = Some(PolicyTarget {
        service_ids: Some(vec![BILLING.to_string()]),
        branch_name: Some("oneuptime/fix-null-card".to_string()),
        ..PolicyTarget::default()
    });
    let exempt = checks
        .check_for_policy_request(PROJECT, &request, &options)
        .await
        .unwrap_or_default();
    assert_eq!(exempt.service_id.as_deref(), Some(BILLING));
    assert_eq!(
        exempt.request_exempted_reason.as_deref(),
        Some("branch \"oneuptime/fix-null-card\" is a OneUptime AI fix branch")
    );
    // Nothing named, nothing checked.
    request.target = None;
    assert_eq!(
        checks
            .check_for_policy_request(PROJECT, &request, &options)
            .await,
        None
    );

    // A read that fails freezes nothing, and says why.
    pool.close().await;
    let failed = check_for_services(&pool, PROJECT, &[CHECKOUT.to_string()], &options).await;
    assert!(failed.evaluation.deployments_allowed && !failed.evaluation.is_frozen);
    assert!(failed.check_error.is_some());
    assert_eq!(failed.evaluation.policy_error_budget_freeze, None);
    Ok(())
}
