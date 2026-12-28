//! Node's `PolicyGatewayEvaluator.test.ts` and the audit chain's checks
//! (`PolicyGatewayService.test.ts`), on the pure parts. The requests Node refused for a plane,
//! risk tier or effect outside its lists cannot be built here.

use std::time::Instant;

use chrono::{DateTime, Utc};

use super::evaluator::{evaluate, match_policy_glob, normalize_policy_file_path};
use super::service::{compute_decision_digest, is_critical_incident_severity, verify_audit_chain};
use super::types::{
    PolicyActionCategory, PolicyActiveIncident, PolicyAuditRecord, PolicyChangeFreezeWindow,
    PolicyDecisionEffect, PolicyDecisionReasonCode, PolicyErrorBudgetFreezeStatus,
    PolicyEvaluationContext, PolicyEvaluationDecision, PolicyEvaluationRequest,
    PolicyExecutionPlane, PolicyFreezeSource, PolicyRiskTier, PolicyRule, PolicyRuleScope,
    PolicySafetyConfig, PolicyTarget, GENESIS_POLICY_DIGEST,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT_ID: &str = "11111111-1111-4111-8111-111111111111";
const FIXED_TIME: &str = "2026-12-07T15:00:00.000Z";

fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_default()
}

fn base_request() -> PolicyEvaluationRequest {
    let mut request = PolicyEvaluationRequest::new(
        PROJECT_ID,
        PolicyExecutionPlane::CodeWrite,
        "commit_code_to_branch",
        PolicyRiskTier::StandardWrite,
    );
    request.evaluated_at = Some(at(FIXED_TIME));
    request
}

fn with(adjust: impl FnOnce(&mut PolicyEvaluationRequest)) -> PolicyEvaluationRequest {
    let mut request = base_request();
    adjust(&mut request);
    request
}

fn rule(id: &str, effect: PolicyDecisionEffect, planes: &[PolicyExecutionPlane]) -> PolicyRule {
    PolicyRule {
        id: id.to_string(),
        name: None,
        description: None,
        enabled: None,
        effect,
        reason: None,
        reason_code: None,
        priority: None,
        scope: Some(PolicyRuleScope {
            planes: Some(planes.to_vec()),
            ..PolicyRuleScope::default()
        }),
        exempt_reliability_fixes: None,
    }
}

fn rules(rules: Vec<PolicyRule>) -> PolicyEvaluationContext {
    PolicyEvaluationContext {
        rules: Some(rules),
        ..PolicyEvaluationContext::default()
    }
}

fn two_approvals(required: bool) -> PolicyEvaluationContext {
    PolicyEvaluationContext {
        require_two_approvals_for_riskier_fixes: Some(required),
        ..PolicyEvaluationContext::default()
    }
}

fn has(decision: &PolicyEvaluationDecision, code: PolicyDecisionReasonCode) -> bool {
    decision.reasons.iter().any(|reason| reason.code == code)
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(ToString::to_string).collect()
}

fn target(adjust: impl FnOnce(&mut PolicyTarget)) -> Option<PolicyTarget> {
    let mut target = PolicyTarget::default();
    adjust(&mut target);
    Some(target)
}

#[test]
fn globs_match_exact_names_wildcards_single_characters_and_directories() {
    assert!(match_policy_glob("main", "MAIN", true));
    assert!(match_policy_glob("release/*", "release/v1.2.3", true));
    assert!(match_policy_glob("release/*", "release/2026/q4", true));
    assert!(!match_policy_glob("release/*", "feature/release", true));
    assert!(match_policy_glob("prod-?", "prod-1", true));
    assert!(!match_policy_glob("prod-?", "prod-12", true));
    assert!(match_policy_glob("**/*.tf", "main.tf", true));
    assert!(match_policy_glob("**/*.tf", "infra/prod/main.tf", true));
    assert!(match_policy_glob("infra/**/main.tf", "infra/main.tf", true));
    assert!(match_policy_glob(
        "infra/**/main.tf",
        "infra/a/b/main.tf",
        true
    ));
    assert!(match_policy_glob(
        ".github/workflows/*",
        ".github/workflows/ci.yml",
        true
    ));
    assert!(match_policy_glob(
        "terraform/*",
        "terraform/prod/vpc.tf",
        true
    ));
    assert!(!match_policy_glob("MAIN", "main", false));
}

#[test]
fn a_glob_never_takes_long_whatever_its_pattern() {
    let evil_pattern = "*a*a*a*a*a*a*a*a*a*a*a*a*b";
    let evil_input = format!("{}c", "a".repeat(500));
    let started = Instant::now();
    assert!(!match_policy_glob(evil_pattern, &evil_input, true));
    assert!(
        started.elapsed().as_millis() < 1000,
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn file_paths_are_normalized_and_traversal_or_nul_refused() {
    assert_eq!(
        normalize_policy_file_path("./src//billing\\charge.ts"),
        Ok("src/billing/charge.ts".to_string())
    );
    assert_eq!(
        normalize_policy_file_path("/src/app.ts"),
        Ok("src/app.ts".to_string())
    );
    assert_eq!(
        normalize_policy_file_path("/./.github/workflows/deploy.yml"),
        Ok(".github/workflows/deploy.yml".to_string())
    );
    assert_eq!(
        normalize_policy_file_path(".github/./workflows/deploy.yml"),
        Ok(".github/workflows/deploy.yml".to_string())
    );
    assert_eq!(
        normalize_policy_file_path("/./.gitlab-ci.yml"),
        Ok(".gitlab-ci.yml".to_string())
    );
    assert_eq!(normalize_policy_file_path("a/./b/."), Ok("a/b".to_string()));
    assert_eq!(
        normalize_policy_file_path("\\./terraform\\.\\prod\\run.sh"),
        Ok("terraform/prod/run.sh".to_string())
    );
    assert!(normalize_policy_file_path(".").is_err());
    assert!(normalize_policy_file_path("./").is_err());
    assert!(normalize_policy_file_path("/./").is_err());
    assert!(normalize_policy_file_path("../../etc/passwd").is_err());
    assert!(normalize_policy_file_path("/./../etc/passwd").is_err());
    assert!(normalize_policy_file_path("src/../secrets.yaml").is_err());
    assert!(normalize_policy_file_path("src/app.ts\0.png").is_err());
    assert!(normalize_policy_file_path("").is_err());
}

#[test]
fn dot_segments_do_not_bypass_sensitive_path_invariants_or_file_path_rules() {
    for path in [
        "/./.github/workflows/deploy.yml",
        ".github/./workflows/deploy.yml",
        "/./.gitlab-ci.yml",
        "/./terraform/prod/apply.sh",
        "secrets/./prod.env",
    ] {
        let decision = evaluate(
            &with(|request| {
                request.plane = PolicyExecutionPlane::CodeWrite;
                request.action = "edit_file".to_string();
                request.risk_tier = PolicyRiskTier::StandardWrite;
                request.target = target(|target| {
                    target.repository = Some("acme/app".to_string());
                    target.branch_name = Some("feature/fix".to_string());
                    target.default_branch_name = Some("main".to_string());
                    target.file_paths = Some(strings(&[path]));
                });
            }),
            &PolicyEvaluationContext::default(),
        );
        assert_eq!(
            decision.effect,
            PolicyDecisionEffect::RequireTwoPersonApproval,
            "path {path} must trigger sensitive-path invariant"
        );
        assert_eq!(decision.required_approvals, 2, "path {path}");
        assert!(
            has(&decision, PolicyDecisionReasonCode::SensitivePath),
            "path {path}"
        );
    }

    let mut deny_auth = rule(
        "deny-auth",
        PolicyDecisionEffect::Deny,
        &[PolicyExecutionPlane::CodeWrite],
    );
    if let Some(scope) = deny_auth.scope.as_mut() {
        scope.file_paths = Some(strings(&["src/auth/*"]));
    }
    let denied = evaluate(
        &with(|request| {
            request.plane = PolicyExecutionPlane::CodeWrite;
            request.action = "edit_file".to_string();
            request.risk_tier = PolicyRiskTier::StandardWrite;
            request.target = target(|target| {
                target.file_paths = Some(strings(&["/./src/./auth/./login.ts"]));
            });
        }),
        &rules(vec![deny_auth]),
    );
    assert_eq!(denied.effect, PolicyDecisionEffect::Deny);
    assert!(denied.denied);

    let empty_dot = evaluate(
        &with(|request| {
            request.plane = PolicyExecutionPlane::CodeWrite;
            request.action = "edit_file".to_string();
            request.risk_tier = PolicyRiskTier::StandardWrite;
            request.target = target(|target| {
                target.file_paths = Some(strings(&["/./"]));
            });
        }),
        &PolicyEvaluationContext::default(),
    );
    assert!(empty_dot.fail_closed && empty_dot.denied);
}

#[test]
fn reads_and_ordinary_writes_on_unprotected_targets_are_allowed() {
    for risk_tier in [
        PolicyRiskTier::Read,
        PolicyRiskTier::LowRiskWrite,
        PolicyRiskTier::StandardWrite,
    ] {
        let decision = evaluate(
            &with(|request| {
                request.risk_tier = risk_tier;
                request.target = target(|target| {
                    target.repository = Some("acme/checkout".to_string());
                    target.branch_name = Some("feature/fix-tax".to_string());
                    target.default_branch_name = Some("main".to_string());
                    target.file_paths = Some(strings(&["src/billing/charge.ts"]));
                });
            }),
            &PolicyEvaluationContext::default(),
        );
        assert_eq!(decision.effect, PolicyDecisionEffect::Allow);
        assert!(decision.allowed && !decision.denied && !decision.requires_approval);
        assert_eq!(decision.required_approvals, 0);
        assert!(!decision.fail_closed);
        assert_eq!(decision.summary, "Allowed by policy gateway.");
        assert_eq!(decision.evaluated_at, FIXED_TIME);
    }
}

#[test]
fn the_denied_tier_is_denied_whatever_approves_or_allows_it() {
    let mut allow_all = rule(
        "allow-all",
        PolicyDecisionEffect::Allow,
        &[PolicyExecutionPlane::InfraAgent],
    );
    allow_all.priority = Some(1.0);
    let decision = evaluate(
        &with(|request| {
            request.plane = PolicyExecutionPlane::InfraAgent;
            request.action = "drop_cluster".to_string();
            request.risk_tier = PolicyRiskTier::Denied;
            request.approved_by_user_ids = Some(strings(&["alice", "bob"]));
        }),
        &rules(vec![allow_all]),
    );
    assert_eq!(decision.effect, PolicyDecisionEffect::Deny);
    assert!(!decision.allowed && decision.denied);
    assert_eq!(decision.required_approvals, 0);
    assert!(has(&decision, PolicyDecisionReasonCode::DeniedRiskTier));
}

#[test]
fn a_high_risk_write_needs_one_approval_or_two_when_the_project_says_so() {
    let request = with(|request| {
        request.plane = PolicyExecutionPlane::InfraAgent;
        request.action = "scale_deployment_to_zero".to_string();
        request.risk_tier = PolicyRiskTier::HighRiskWrite;
    });
    let single = evaluate(&request, &two_approvals(false));
    assert_eq!(single.effect, PolicyDecisionEffect::RequireApproval);
    assert!(!single.allowed && single.requires_approval);
    assert_eq!(single.required_approvals, 1);
    assert!(!single.separation_of_duties.require_distinct_approvers);
    assert_eq!(
        single.summary,
        "High-risk write requires human approval before execution."
    );

    let two = evaluate(&request, &two_approvals(true));
    assert_eq!(two.effect, PolicyDecisionEffect::RequireTwoPersonApproval);
    assert!(!two.allowed && two.requires_approval);
    assert_eq!(two.required_approvals, 2);
    assert!(two.separation_of_duties.require_distinct_approvers);
}

#[test]
fn a_deny_rule_overrides_every_other_whatever_its_priority() {
    let workflow = [PolicyExecutionPlane::Workflow];
    let mut allow = rule(
        "rule-allow-high-prio",
        PolicyDecisionEffect::Allow,
        &workflow,
    );
    allow.priority = Some(1.0);
    let mut approve = rule(
        "rule-approve-mid-prio",
        PolicyDecisionEffect::RequireApproval,
        &workflow,
    );
    approve.priority = Some(10.0);
    let mut two = rule(
        "rule-two-person",
        PolicyDecisionEffect::RequireTwoPersonApproval,
        &workflow,
    );
    two.priority = Some(20.0);
    let mut deny = rule("rule-deny-low-prio", PolicyDecisionEffect::Deny, &workflow);
    deny.priority = Some(9999.0);
    deny.reason = Some("External webhook mutations are prohibited.".to_string());
    let decision = evaluate(
        &with(|request| {
            request.plane = PolicyExecutionPlane::Workflow;
            request.action = "workflow_execute".to_string();
            request.approved_by_user_ids = Some(strings(&["alice", "bob"]));
        }),
        &rules(vec![deny, two, approve, allow]),
    );
    assert_eq!(decision.effect, PolicyDecisionEffect::Deny);
    assert!(!decision.allowed && decision.denied);
    assert_eq!(
        decision.summary,
        "External webhook mutations are prohibited."
    );
    assert_eq!(
        decision.matched_rule_ids,
        strings(&[
            "rule-allow-high-prio",
            "rule-approve-mid-prio",
            "rule-two-person",
            "rule-deny-low-prio"
        ])
    );
}

#[test]
fn two_person_approval_overrides_approval_and_a_disabled_rule_counts_for_nothing() {
    let runbook = [PolicyExecutionPlane::Runbook];
    let mut disabled = rule("disabled-deny", PolicyDecisionEffect::Deny, &runbook);
    disabled.enabled = Some(false);
    let mut allow = rule("allow-runbook", PolicyDecisionEffect::Allow, &runbook);
    allow.priority = Some(1.0);
    let mut one = rule(
        "one-person-runbook",
        PolicyDecisionEffect::RequireApproval,
        &runbook,
    );
    one.priority = Some(2.0);
    let mut two = rule(
        "two-person-runbook",
        PolicyDecisionEffect::RequireTwoPersonApproval,
        &runbook,
    );
    two.priority = Some(3.0);
    let decision = evaluate(
        &with(|request| {
            request.plane = PolicyExecutionPlane::Runbook;
            request.action = "execute_runbook".to_string();
        }),
        &rules(vec![disabled, allow, one, two]),
    );
    assert_eq!(
        decision.effect,
        PolicyDecisionEffect::RequireTwoPersonApproval
    );
    assert_eq!(decision.required_approvals, 2);
    assert_eq!(
        decision.matched_rule_ids,
        strings(&["allow-runbook", "one-person-runbook", "two-person-runbook"])
    );
    assert_eq!(
        decision.summary,
        "Action requires two-person approval under policy rule \"two-person-runbook\"."
    );
}

#[test]
fn a_deny_rule_applies_to_reads_too() {
    let mut deny = rule(
        "deny-secret-mcp-server",
        PolicyDecisionEffect::Deny,
        &[PolicyExecutionPlane::ExternalMcp],
    );
    deny.reason = Some("Vault MCP server is blocked for this project.".to_string());
    if let Some(scope) = deny.scope.as_mut() {
        scope.mcp_server_names = Some(strings(&["vault-*"]));
    }
    let decision = evaluate(
        &with(|request| {
            request.plane = PolicyExecutionPlane::ExternalMcp;
            request.action = "mcp_read_secret".to_string();
            request.risk_tier = PolicyRiskTier::Read;
            request.target = target(|target| {
                target.mcp_server_name = Some("vault-prod".to_string());
                target.mcp_tool_name = Some("read_kv".to_string());
            });
        }),
        &rules(vec![deny]),
    );
    assert_eq!(decision.effect, PolicyDecisionEffect::Deny);
    assert!(!decision.allowed);
    assert_eq!(
        decision.matched_rule_ids,
        strings(&["deny-secret-mcp-server"])
    );
}

#[test]
fn a_protected_or_default_branch_is_never_written_directly() {
    for (branch, default_branch, is_protected) in [
        ("main", None, false),
        ("MAIN", None, false),
        ("master", None, false),
        ("release", None, false),
        ("release/v2.4", None, false),
        ("release/2026/q4", None, false),
        ("production", None, false),
        ("trunk", Some("trunk"), false),
        ("custom-locked", Some("main"), true),
    ] {
        let decision = evaluate(
            &with(|request| {
                request.target = target(|target| {
                    target.repository = Some("acme/api".to_string());
                    target.branch_name = Some(branch.to_string());
                    target.default_branch_name = default_branch.map(ToString::to_string);
                    target.is_branch_protected = Some(is_protected);
                    target.file_paths = Some(strings(&["src/index.ts"]));
                });
                request.approved_by_user_ids = Some(strings(&["alice", "bob"]));
            }),
            &PolicyEvaluationContext::default(),
        );
        assert_eq!(decision.effect, PolicyDecisionEffect::Deny, "{branch}");
        assert!(!decision.allowed, "{branch}");
        assert_eq!(
            decision.effective_risk_tier,
            PolicyRiskTier::Denied,
            "{branch}"
        );
        assert!(
            has(&decision, PolicyDecisionReasonCode::ProtectedBranch),
            "{branch}"
        );
    }
}

#[test]
fn a_sensitive_path_needs_two_people() {
    for path in [
        ".github/workflows/deploy.yml",
        ".github/workflows/ci.yaml",
        ".gitlab-ci.yml",
        "terraform/main.tf",
        "terraform/modules/rds/cluster.tf",
        "infra/prod.tfvars",
        ".env",
        ".env.production",
        "services/api/.env.local",
        "secrets/db-credentials.yaml",
        "k8s/billing-secret.yaml",
        "certs/prod.pem",
        "keys/signing.key",
        "ops/kubeconfig",
    ] {
        let decision = evaluate(
            &with(|request| {
                request.target = target(|target| {
                    target.repository = Some("acme/api".to_string());
                    target.branch_name = Some("oneuptime-ai/fix-1".to_string());
                    target.default_branch_name = Some("main".to_string());
                    target.file_paths = Some(strings(&["src/normal.ts", path]));
                });
                request.actor_user_id = Some("alice".to_string());
                request.approved_by_user_ids = Some(strings(&["alice"]));
            }),
            &PolicyEvaluationContext::default(),
        );
        assert_eq!(
            decision.effect,
            PolicyDecisionEffect::RequireTwoPersonApproval,
            "{path}"
        );
        assert_eq!(decision.effective_risk_tier, PolicyRiskTier::HighRiskWrite);
        assert!(!decision.allowed && decision.requires_approval, "{path}");
        assert_eq!(decision.required_approvals, 2);
        assert!(
            has(&decision, PolicyDecisionReasonCode::SensitivePath),
            "{path}"
        );
    }
    let refused = evaluate(
        &with(|request| {
            request.target = target(|target| {
                target.file_paths = Some(strings(&[".github/workflows/ci.yml"]));
            });
        }),
        &PolicyEvaluationContext::default(),
    );
    assert_eq!(
        refused.summary,
        "Changes touching sensitive paths (.github/workflows/ci.yml) require elevated policy approval."
    );
}

#[test]
fn two_distinct_people_other_than_the_requester_let_a_sensitive_change_through() {
    let decision = evaluate(
        &with(|request| {
            request.target = target(|target| {
                target.repository = Some("acme/api".to_string());
                target.branch_name = Some("oneuptime-ai/fix-ci".to_string());
                target.default_branch_name = Some("main".to_string());
                target.file_paths = Some(strings(&[".github/workflows/ci.yml"]));
            });
            request.actor_user_id = Some("alice".to_string());
            request.approved_by_user_ids = Some(strings(&["bob", "carol"]));
        }),
        &PolicyEvaluationContext::default(),
    );
    assert_eq!(
        decision.effect,
        PolicyDecisionEffect::RequireTwoPersonApproval
    );
    assert!(decision.allowed && !decision.requires_approval);
    assert!(decision.separation_of_duties.is_satisfied);
    assert_eq!(decision.separation_of_duties.satisfied_approvals, 2);
    assert_eq!(
        decision.summary,
        "Action permitted after satisfying 2-person approval policy."
    );
}

#[test]
fn a_control_plane_namespace_needs_two_people() {
    for namespace in ["kube-system", "kube-public", "kube-node-lease"] {
        let decision = evaluate(
            &with(|request| {
                request.plane = PolicyExecutionPlane::InfraAgent;
                request.action = "kubectl_restart".to_string();
                request.risk_tier = PolicyRiskTier::LowRiskWrite;
                request.target = target(|target| target.namespace = Some(namespace.to_string()));
            }),
            &PolicyEvaluationContext::default(),
        );
        assert_eq!(
            decision.effect,
            PolicyDecisionEffect::RequireTwoPersonApproval
        );
        assert_eq!(decision.required_approvals, 2);
        assert!(!decision.allowed);
        assert!(has(&decision, PolicyDecisionReasonCode::ProtectedNamespace));
    }
}

#[test]
fn a_production_namespace_needs_one_person_or_two_for_a_high_risk_write() {
    let in_production = |risk_tier: PolicyRiskTier| {
        with(|request| {
            request.plane = PolicyExecutionPlane::InfraAgent;
            request.action = "kubectl_rollout_restart".to_string();
            request.risk_tier = risk_tier;
            request.target = target(|target| target.namespace = Some("production".to_string()));
        })
    };
    let standard = evaluate(
        &in_production(PolicyRiskTier::StandardWrite),
        &two_approvals(false),
    );
    assert_eq!(standard.effect, PolicyDecisionEffect::RequireApproval);
    assert_eq!(standard.required_approvals, 1);
    assert_eq!(
        standard.summary,
        "Mutating actions in protected namespace \"production\" require human approval."
    );
    let high = evaluate(
        &in_production(PolicyRiskTier::HighRiskWrite),
        &two_approvals(false),
    );
    assert_eq!(high.effect, PolicyDecisionEffect::RequireTwoPersonApproval);
    assert_eq!(high.required_approvals, 2);
    let staging = evaluate(
        &with(|request| {
            request.plane = PolicyExecutionPlane::InfraAgent;
            request.action = "kubectl_rollout_restart".to_string();
            request.target = target(|target| {
                target.namespace = Some("staging".to_string());
                target.environment = Some("staging".to_string());
            });
        }),
        &PolicyEvaluationContext::default(),
    );
    assert_eq!(staging.effect, PolicyDecisionEffect::Allow);
    assert!(staging.allowed);
}

#[test]
fn a_protected_environment_needs_approval() {
    let promote = |environment: &str| {
        with(|request| {
            request.plane = PolicyExecutionPlane::ProgressiveDelivery;
            request.action = "promote_canary".to_string();
            request.target = target(|target| target.environment = Some(environment.to_string()));
        })
    };
    let production = evaluate(&promote("production"), &PolicyEvaluationContext::default());
    assert_eq!(production.effect, PolicyDecisionEffect::RequireApproval);
    assert!(has(
        &production,
        PolicyDecisionReasonCode::ProtectedEnvironment
    ));
    let europe = evaluate(&promote("prod-eu"), &two_approvals(true));
    assert_eq!(
        europe.effect,
        PolicyDecisionEffect::RequireTwoPersonApproval
    );
    assert_eq!(europe.required_approvals, 2);
}

fn active_freeze() -> PolicyChangeFreezeWindow {
    PolicyChangeFreezeWindow {
        id: "freeze-black-friday".to_string(),
        name: "Peak Traffic Freeze".to_string(),
        starts_at: at("2026-12-07T12:00:00.000Z"),
        ends_at: at("2026-12-07T18:00:00.000Z"),
        source: Some(PolicyFreezeSource::CustomFreeze),
        planes: None,
        environments: None,
        namespaces: None,
        repositories: None,
        exempt_reliability_fixes: None,
        effect: None,
    }
}

fn freezes(windows: Vec<PolicyChangeFreezeWindow>) -> PolicyEvaluationContext {
    PolicyEvaluationContext {
        change_freeze_windows: Some(windows),
        ..PolicyEvaluationContext::default()
    }
}

#[test]
fn a_freeze_window_in_force_blocks_a_feature_change() -> TestResult {
    let decision = evaluate(
        &with(|request| request.category = Some(PolicyActionCategory::FeatureChange)),
        &freezes(vec![active_freeze()]),
    );
    assert_eq!(decision.effect, PolicyDecisionEffect::Deny);
    assert!(!decision.allowed);
    assert!(has(&decision, PolicyDecisionReasonCode::ChangeFreezeActive));
    assert_eq!(
        decision.summary,
        "Action blocked by active change-freeze window \"Peak Traffic Freeze\"."
    );
    let details = decision.reasons[0].details.clone().ok_or("no details")?;
    assert_eq!(
        serde_json::Value::Object(details),
        serde_json::json!({
            "windowId": "freeze-black-friday", "windowName": "Peak Traffic Freeze",
            "startsAt": "2026-12-07T12:00:00.000Z", "endsAt": "2026-12-07T18:00:00.000Z",
            "source": "CustomFreeze",
        })
    );
    Ok(())
}

#[test]
fn a_freeze_window_holds_only_between_its_bounds() {
    let before = evaluate(
        &with(|request| request.evaluated_at = Some(at("2026-12-07T11:59:59.000Z"))),
        &freezes(vec![active_freeze()]),
    );
    let after = evaluate(
        &with(|request| request.evaluated_at = Some(at("2026-12-07T18:00:01.000Z"))),
        &freezes(vec![active_freeze()]),
    );
    assert!(before.allowed);
    assert!(after.allowed);
}

#[test]
fn a_reliability_fix_is_exempt_from_a_freeze_unless_the_window_says_otherwise() {
    let exempted = evaluate(
        &with(|request| {
            request.plane = PolicyExecutionPlane::AutoRemediation;
            request.action = "auto_execute_runbook".to_string();
            request.category = Some(PolicyActionCategory::ReliabilityFix);
            request.is_reliability_fix = Some(true);
        }),
        &freezes(vec![active_freeze()]),
    );
    assert_eq!(exempted.effect, PolicyDecisionEffect::Allow);
    assert!(exempted.allowed);
    assert!(has(
        &exempted,
        PolicyDecisionReasonCode::ReliabilityFixExemptedFromFreeze
    ));
    assert_eq!(
        exempted.summary,
        "Reliability fix exempted from active change-freeze window \"Peak Traffic Freeze\"."
    );
    let mut strict = active_freeze();
    strict.exempt_reliability_fixes = Some(false);
    let blocked = evaluate(
        &with(|request| {
            request.plane = PolicyExecutionPlane::AutoRemediation;
            request.action = "auto_execute_runbook".to_string();
            request.is_reliability_fix = Some(true);
        }),
        &freezes(vec![strict]),
    );
    assert_eq!(blocked.effect, PolicyDecisionEffect::Deny);
    assert!(!blocked.allowed);
}

#[test]
fn a_scoped_freeze_window_holds_only_what_it_names() {
    let mut scoped = active_freeze();
    scoped.repositories = Some(strings(&["acme/billing"]));
    scoped.planes = Some(vec![PolicyExecutionPlane::CodeWrite]);
    let on = |repository: &str| {
        with(|request| {
            request.target = target(|target| {
                target.repository = Some(repository.to_string());
                target.branch_name = Some("feat/x".to_string());
            });
        })
    };
    assert!(!evaluate(&on("acme/billing"), &freezes(vec![scoped.clone()])).allowed);
    assert!(evaluate(&on("acme/docs"), &freezes(vec![scoped])).allowed);
}

#[test]
fn an_open_critical_incident_blocks_a_feature_change_on_its_service_and_not_a_fix() {
    let incidents = |incidents: Vec<PolicyActiveIncident>| PolicyEvaluationContext {
        active_incidents: Some(incidents),
        ..PolicyEvaluationContext::default()
    };
    let critical = PolicyActiveIncident {
        id: "inc-999".to_string(),
        title: Some("Checkout API 500 outage".to_string()),
        severity_name: Some("Critical".to_string()),
        is_critical: Some(true),
        service_ids: Some(strings(&["svc-checkout"])),
        monitor_ids: None,
    };
    let on = |service: &str, category: PolicyActionCategory| {
        with(|request| {
            request.category = Some(category);
            request.is_reliability_fix =
                (category == PolicyActionCategory::ReliabilityFix).then_some(true);
            request.target = target(|target| target.service_id = Some(service.to_string()));
        })
    };
    let blocked = evaluate(
        &on("svc-checkout", PolicyActionCategory::FeatureChange),
        &incidents(vec![critical.clone()]),
    );
    assert_eq!(blocked.effect, PolicyDecisionEffect::Deny);
    assert!(has(
        &blocked,
        PolicyDecisionReasonCode::ActiveIncidentFreeze
    ));
    assert_eq!(
        blocked.summary,
        "Action blocked during active critical incident freeze (Checkout API 500 outage)."
    );
    assert!(
        evaluate(
            &on("svc-marketing", PolicyActionCategory::FeatureChange),
            &incidents(vec![critical.clone()])
        )
        .allowed
    );
    let fix = evaluate(
        &on("svc-checkout", PolicyActionCategory::ReliabilityFix),
        &incidents(vec![critical]),
    );
    assert!(fix.allowed);
    assert!(has(
        &fix,
        PolicyDecisionReasonCode::ReliabilityFixExemptedFromFreeze
    ));
    let minor = PolicyActiveIncident {
        id: "inc-minor".to_string(),
        title: Some("Minor typo".to_string()),
        is_critical: Some(false),
        ..PolicyActiveIncident::default()
    };
    assert!(
        evaluate(
            &with(|request| request.category = Some(PolicyActionCategory::FeatureChange)),
            &incidents(vec![minor])
        )
        .allowed
    );
}

#[test]
fn an_exhausted_error_budget_blocks_a_deployment_and_not_a_fix() {
    let frozen = PolicyEvaluationContext {
        error_budget_freeze: Some(PolicyErrorBudgetFreezeStatus {
            is_frozen: true,
            slo_id: Some("slo-1".to_string()),
            slo_name: Some("Payments Availability 99.9%".to_string()),
            service_id: Some("svc-payments".to_string()),
            ..PolicyErrorBudgetFreezeStatus::default()
        }),
        ..PolicyEvaluationContext::default()
    };
    let deployment = evaluate(
        &with(|request| {
            request.plane = PolicyExecutionPlane::ProgressiveDelivery;
            request.action = "rollout_start".to_string();
            request.category = Some(PolicyActionCategory::Deployment);
            request.target = target(|target| target.service_id = Some("svc-payments".to_string()));
        }),
        &frozen,
    );
    assert_eq!(deployment.effect, PolicyDecisionEffect::Deny);
    assert!(has(
        &deployment,
        PolicyDecisionReasonCode::ErrorBudgetFreeze
    ));
    assert_eq!(
        deployment.summary,
        "Action blocked by exhausted SLO error budget (Payments Availability 99.9%)."
    );
    let rollback = evaluate(
        &with(|request| {
            request.plane = PolicyExecutionPlane::ProgressiveDelivery;
            request.action = "rollback_canary".to_string();
            request.category = Some(PolicyActionCategory::ReliabilityFix);
            request.is_reliability_fix = Some(true);
            request.target = target(|target| target.service_id = Some("svc-payments".to_string()));
        }),
        &frozen,
    );
    assert!(rollback.allowed);
}

#[test]
fn approvals_count_once_per_person_and_never_the_requesters_own_for_two() {
    let high_risk = |actor: Option<&str>, approvers: &[&str]| {
        with(|request| {
            request.risk_tier = PolicyRiskTier::HighRiskWrite;
            request.actor_user_id = actor.map(ToString::to_string);
            request.approved_by_user_ids = Some(strings(approvers));
        })
    };
    let duplicates = evaluate(
        &high_risk(None, &["alice", "ALICE", " alice "]),
        &two_approvals(true),
    );
    assert!(!duplicates.allowed);
    assert_eq!(duplicates.separation_of_duties.satisfied_approvals, 1);
    assert!(has(
        &duplicates,
        PolicyDecisionReasonCode::SeparationOfDutiesViolation
    ));
    assert_eq!(
        duplicates.summary,
        "Two-person approval requires two distinct people; duplicate approvals from the same user do not count."
    );

    let self_approved = evaluate(
        &high_risk(Some("alice"), &["alice", "bob"]),
        &two_approvals(true),
    );
    assert!(!self_approved.allowed);
    assert!(
        self_approved
            .separation_of_duties
            .disallow_requester_self_approval
    );
    assert_eq!(
        self_approved
            .separation_of_duties
            .eligible_approver_user_ids,
        strings(&["bob"])
    );
    assert_eq!(self_approved.separation_of_duties.satisfied_approvals, 1);
    assert!(has(
        &self_approved,
        PolicyDecisionReasonCode::SeparationOfDutiesViolation
    ));

    let independent = evaluate(
        &high_risk(Some("alice"), &["bob", "carol"]),
        &two_approvals(true),
    );
    assert!(independent.allowed && !independent.requires_approval);
    assert!(independent.separation_of_duties.is_satisfied);
    assert_eq!(independent.separation_of_duties.satisfied_approvals, 2);
}

#[test]
fn ones_own_approval_counts_for_one_unless_the_project_forbids_it() {
    let request = with(|request| {
        request.risk_tier = PolicyRiskTier::HighRiskWrite;
        request.actor_user_id = Some("alice".to_string());
        request.approved_by_user_ids = Some(strings(&["alice"]));
    });
    assert!(evaluate(&request, &two_approvals(false)).allowed);
    let forbidden = evaluate(
        &request,
        &PolicyEvaluationContext {
            require_two_approvals_for_riskier_fixes: Some(false),
            safety: Some(PolicySafetyConfig {
                disallow_requester_self_approval: Some(true),
                ..PolicySafetyConfig::default()
            }),
            ..PolicyEvaluationContext::default()
        },
    );
    assert!(!forbidden.allowed);
    assert!(has(
        &forbidden,
        PolicyDecisionReasonCode::SeparationOfDutiesViolation
    ));
    assert_eq!(
        forbidden.summary,
        "Separation of duties prohibits the requester from approving their own action."
    );
}

#[test]
fn a_malformed_request_is_refused() {
    for request in [
        with(|request| request.project_id = String::new()),
        with(|request| request.project_id = "x".repeat(129)),
        with(|request| request.action = "   ".to_string()),
        with(|request| request.action = "a".repeat(257)),
        with(|request| {
            request.target =
                target(|target| target.file_paths = Some(strings(&["../../etc/shadow"])));
        }),
        with(|request| {
            request.target =
                target(|target| target.file_paths = Some(strings(&["ok.ts", "bad\0file.ts"])));
        }),
    ] {
        let decision = evaluate(&request, &PolicyEvaluationContext::default());
        assert_eq!(decision.effect, PolicyDecisionEffect::Deny);
        assert!(!decision.allowed && decision.denied && decision.fail_closed);
        assert_eq!(
            decision.reasons.first().map(|reason| reason.code),
            Some(PolicyDecisionReasonCode::MalformedRequest)
        );
    }
}

#[test]
fn a_malformed_rule_or_freeze_window_is_refused() {
    let mut no_id = rule("  ", PolicyDecisionEffect::Allow, &[]);
    no_id.scope = Some(PolicyRuleScope::default());
    let mut blank_pattern = rule("broken-rule", PolicyDecisionEffect::Allow, &[]);
    if let Some(scope) = blank_pattern.scope.as_mut() {
        scope.actions = Some(strings(&[" "]));
    }
    let mut endless = rule("endless-priority", PolicyDecisionEffect::Allow, &[]);
    endless.priority = Some(f64::NAN);
    let mut no_scope = rule("missing-scope", PolicyDecisionEffect::Allow, &[]);
    no_scope.scope = None;
    for (broken, matched) in [
        (no_id, Vec::<String>::new()),
        (blank_pattern, strings(&["broken-rule"])),
        (endless, strings(&["endless-priority"])),
        (no_scope, strings(&["missing-scope"])),
    ] {
        let decision = evaluate(&base_request(), &rules(vec![broken]));
        assert_eq!(decision.effect, PolicyDecisionEffect::Deny);
        assert!(decision.fail_closed);
        assert_eq!(decision.matched_rule_ids, matched);
        assert_eq!(
            decision.reasons.first().map(|reason| reason.code),
            Some(PolicyDecisionReasonCode::MalformedRule)
        );
    }
    let mut reversed = active_freeze();
    reversed.id = "bad-window".to_string();
    reversed.name = "Reversed".to_string();
    reversed.starts_at = at("2026-12-08T00:00:00.000Z");
    reversed.ends_at = at("2026-12-07T00:00:00.000Z");
    let decision = evaluate(&base_request(), &freezes(vec![reversed]));
    assert_eq!(decision.effect, PolicyDecisionEffect::Deny);
    assert!(decision.fail_closed);
    assert_eq!(
        decision.summary,
        "Change-freeze window \"bad-window\" has an invalid time range."
    );
}

#[test]
fn a_critical_severity_is_the_first_or_one_named_critical() {
    assert!(is_critical_incident_severity(
        Some("Minor"),
        Some("minor"),
        Some(1)
    ));
    assert!(is_critical_incident_severity(
        Some("Critical"),
        None,
        Some(3)
    ));
    assert!(is_critical_incident_severity(
        Some("SEV-1 outage"),
        None,
        Some(2)
    ));
    assert!(is_critical_incident_severity(None, Some("p0-page"), None));
    assert!(!is_critical_incident_severity(
        Some("Minor"),
        Some("minor"),
        Some(2)
    ));
    assert!(!is_critical_incident_severity(None, None, None));
}

fn chained(previous: Option<&PolicyAuditRecord>, summary: &str) -> PolicyAuditRecord {
    let mut record = PolicyAuditRecord {
        record_id: format!("record-{summary}"),
        sequence: previous.map_or(1, |previous| previous.sequence + 1),
        project_id: PROJECT_ID.to_string(),
        evaluated_at: FIXED_TIME.to_string(),
        plane: PolicyExecutionPlane::CodeWrite,
        action: "code_fix_start".to_string(),
        risk_tier: PolicyRiskTier::StandardWrite,
        effective_risk_tier: PolicyRiskTier::StandardWrite,
        effect: PolicyDecisionEffect::Allow,
        allowed: true,
        required_approvals: 0,
        matched_rule_ids: Vec::new(),
        reason_codes: vec![PolicyDecisionReasonCode::AllowedByDefault],
        summary: summary.to_string(),
        fail_closed: false,
        actor_user_id: None,
        approved_by_user_ids: None,
        target_summary: None,
        correlation_id: None,
        previous_digest: previous.map_or(GENESIS_POLICY_DIGEST.to_string(), |previous| {
            previous.digest.clone()
        }),
        digest: String::new(),
    };
    record.digest = compute_decision_digest(&record);
    record
}

#[test]
fn the_audit_chain_shows_a_record_changed_taken_out_or_unlinked() {
    let first = chained(None, "first");
    let second = chained(Some(&first), "second");
    let third = chained(Some(&second), "third");
    assert_eq!(first.digest.len(), 64);
    assert_eq!(first.digest, compute_decision_digest(&first));
    let whole = verify_audit_chain(&[first.clone(), second.clone(), third.clone()]);
    assert!(whole.valid && whole.verified_count == 3, "{whole:?}");

    let mut changed = second.clone();
    changed.allowed = false;
    let verification = verify_audit_chain(&[first.clone(), changed, third.clone()]);
    assert_eq!(
        (verification.valid, verification.broken_at_index),
        (false, Some(1))
    );
    assert_eq!(
        verification.reason.as_deref(),
        Some("Digest mismatch at record index 1 (record-second).")
    );

    let verification = verify_audit_chain(&[first.clone(), third.clone()]);
    assert_eq!(verification.broken_at_index, Some(1));
    assert_eq!(
        verification.reason.as_deref(),
        Some("Previous digest link broken at record index 1 (record-third).")
    );

    let mut not_genesis = chained(None, "first");
    not_genesis.previous_digest = second.digest.clone();
    not_genesis.digest = compute_decision_digest(&not_genesis);
    let verification = verify_audit_chain(&[not_genesis]);
    assert_eq!(
        verification.reason.as_deref(),
        Some("Genesis record at index 0 must reference genesis digest.")
    );

    // A window of a longer chain verifies from wherever it starts.
    assert!(verify_audit_chain(&[second, third]).valid);
}
