use chrono::{Duration, Utc};

use super::*;
use crate::policy_gateway::types::PolicyExecutionPlane;

fn base_request() -> PolicyEvaluationRequest {
    PolicyEvaluationRequest {
        project_id: "proj-1".to_string(),
        plane: PolicyExecutionPlane::CodeWrite,
        action: "pull_request.merge".to_string(),
        risk_tier: PolicyRiskTier::HighRiskWrite,
        category: Some(PolicyActionCategory::FeatureChange),
        is_reliability_fix: Some(false),
        is_automated: Some(true),
        actor_user_id: Some("user-1".to_string()),
        approved_by_user_ids: None,
        target: Some(PolicyTarget {
            repository: Some("acme/api".to_string()),
            branch_name: Some("feature/x".to_string()),
            file_paths: Some(vec!["src/billing/charge.ts".to_string()]),
            namespace: Some("prod".to_string()),
            environment: Some("production".to_string()),
            resource_type: Some("Deployment".to_string()),
            resource_id: Some("deploy-api".to_string()),
            mcp_server_name: Some("pagerduty".to_string()),
            mcp_tool_name: Some("ack_incident".to_string()),
            ..PolicyTarget::default()
        }),
        evaluated_at: Some(Utc::now()),
        correlation_id: None,
        metadata: None,
    }
}

fn rule(id: &str, priority: Option<f64>, scope: Option<PolicyRuleScope>) -> PolicyRule {
    PolicyRule {
        id: id.to_string(),
        name: None,
        description: None,
        enabled: Some(true),
        effect: PolicyDecisionEffect::Deny,
        reason: None,
        reason_code: None,
        priority,
        scope,
        exempt_reliability_fixes: None,
    }
}

fn freeze(
    id: &str,
    name: &str,
    starts_at: chrono::DateTime<Utc>,
    ends_at: chrono::DateTime<Utc>,
) -> PolicyChangeFreezeWindow {
    PolicyChangeFreezeWindow {
        id: id.to_string(),
        name: name.to_string(),
        starts_at,
        ends_at,
        source: None,
        planes: None,
        environments: None,
        namespaces: None,
        repositories: None,
        exempt_reliability_fixes: None,
        effect: None,
    }
}

#[test]
fn policy_evaluator_covers_glob_path_validation_malformed_rules_freezes_and_exemptions() {
    // match_policy_glob & normalize_policy_file_path edge cases
    assert!(match_policy_glob("src/**/charge.ts", "src/charge.ts", true));
    assert!(match_policy_glob(
        "**/src/**/charge.ts",
        "src/charge.ts",
        true
    ));
    assert!(!match_any_policy_glob(&["src/*"], None));
    assert!(!match_any_policy_glob(&["src/*"], Some("")));

    assert!(normalize_policy_file_path("src/\0bad").is_err());
    assert!(normalize_policy_file_path(&"a".repeat(2100)).is_err());
    assert!(normalize_policy_file_path("///").is_err());
    assert!(normalize_policy_file_path("./src/../secret").is_err());
    assert_eq!(
        normalize_policy_file_path("./src\\\\a//b.rs")
            .ok()
            .as_deref(),
        Some("src/a/b.rs")
    );

    let req = base_request();
    let now = Utc::now();

    // Malformed rules: empty id, non-finite priority, missing scope, blank scope item
    for bad in [
        rule("   ", None, Some(PolicyRuleScope::default())),
        rule("r-nan", Some(f64::NAN), Some(PolicyRuleScope::default())),
        rule("r-noscope", Some(1.0), None),
        rule(
            "r-blank",
            Some(1.0),
            Some(PolicyRuleScope {
                actions: Some(vec!["  ".to_string()]),
                ..PolicyRuleScope::default()
            }),
        ),
    ] {
        let d = evaluate(
            &req,
            &PolicyEvaluationContext {
                rules: Some(vec![bad]),
                ..PolicyEvaluationContext::default()
            },
        );
        assert!(d.fail_closed && d.denied);
    }

    // Malformed change-freeze windows: empty id, empty name, ends_at < starts_at
    for bad_window in [
        freeze(
            "",
            "Holiday",
            now - Duration::hours(1),
            now + Duration::hours(1),
        ),
        freeze("w1", "", now - Duration::hours(1), now + Duration::hours(1)),
        freeze(
            "w2",
            "Bad range",
            now + Duration::hours(2),
            now - Duration::hours(1),
        ),
    ] {
        assert!(
            evaluate(
                &req,
                &PolicyEvaluationContext {
                    change_freeze_windows: Some(vec![bad_window]),
                    ..PolicyEvaluationContext::default()
                },
            )
            .fail_closed
        );
    }

    // Rule scope matching across all fields + reliability fix exemption + two-person high-risk
    let mut reliability_req = req.clone();
    reliability_req.is_reliability_fix = Some(true);
    reliability_req.category = Some(PolicyActionCategory::ReliabilityFix);

    let mut full_scope_rule = rule(
        "r-prod-deny",
        Some(10.0),
        Some(PolicyRuleScope {
            planes: Some(vec![PolicyExecutionPlane::CodeWrite]),
            actions: Some(vec!["pull_request.*".to_string()]),
            min_risk_tier: Some(PolicyRiskTier::LowRiskWrite),
            categories: Some(vec![PolicyActionCategory::ReliabilityFix]),
            repositories: Some(vec!["acme/*".to_string()]),
            branches: Some(vec!["feature/*".to_string()]),
            file_paths: Some(vec!["src/billing/*.ts".to_string()]),
            namespaces: Some(vec!["prod".to_string()]),
            environments: Some(vec!["production".to_string()]),
            resource_types: Some(vec!["Deployment".to_string()]),
            resource_ids: Some(vec!["deploy-*".to_string()]),
            mcp_server_names: Some(vec!["pagerduty".to_string()]),
            mcp_tool_names: Some(vec!["ack_*".to_string()]),
        }),
    );
    full_scope_rule.name = Some("Prod Guard".to_string());
    full_scope_rule.reason = Some("Blocked in prod".to_string());
    full_scope_rule.exempt_reliability_fixes = Some(true);

    let exempted = evaluate(
        &reliability_req,
        &PolicyEvaluationContext {
            rules: Some(vec![full_scope_rule.clone()]),
            require_two_approvals_for_riskier_fixes: Some(true),
            ..PolicyEvaluationContext::default()
        },
    );
    assert!(!exempted.denied);
    assert_eq!(exempted.required_approvals, 2);

    // Non-matching category skips the rule
    let mut non_matching = full_scope_rule;
    non_matching.exempt_reliability_fixes = Some(false);
    let skipped = evaluate(
        &req,
        &PolicyEvaluationContext {
            rules: Some(vec![non_matching]),
            ..PolicyEvaluationContext::default()
        },
    );
    assert!(!skipped.denied);
    assert!(skipped.requires_approval);

    // Denied risk tier fails closed immediately
    let mut denied_req = req;
    denied_req.risk_tier = PolicyRiskTier::Denied;
    let denied_res = evaluate(&denied_req, &PolicyEvaluationContext::default());
    assert!(denied_res.denied);
}
