use super::*;

#[test]
fn policy_gateway_type_enums_and_overlay_cover_all_variants() {
    for (idx, tier) in [
        PolicyRiskTier::Read,
        PolicyRiskTier::LowRiskWrite,
        PolicyRiskTier::StandardWrite,
        PolicyRiskTier::HighRiskWrite,
        PolicyRiskTier::Denied,
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(usize::from(tier.rank()), idx);
        assert!(!tier.as_str().is_empty());
    }

    for plane in [
        PolicyExecutionPlane::CodeWrite,
        PolicyExecutionPlane::InfraAgent,
        PolicyExecutionPlane::Runbook,
        PolicyExecutionPlane::Workflow,
        PolicyExecutionPlane::ExternalMcp,
        PolicyExecutionPlane::AutoRemediation,
        PolicyExecutionPlane::ProgressiveDelivery,
    ] {
        assert!(!plane.as_str().is_empty());
    }

    for (idx, effect) in [
        PolicyDecisionEffect::Allow,
        PolicyDecisionEffect::RequireApproval,
        PolicyDecisionEffect::RequireTwoPersonApproval,
        PolicyDecisionEffect::Deny,
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(usize::from(effect.rank()), idx);
        assert!(!effect.as_str().is_empty());
    }

    for code in [
        PolicyDecisionReasonCode::AllowedByDefault,
        PolicyDecisionReasonCode::AllowedByRule,
        PolicyDecisionReasonCode::DeniedRiskTier,
        PolicyDecisionReasonCode::DeniedByRule,
        PolicyDecisionReasonCode::ProtectedBranch,
        PolicyDecisionReasonCode::SensitivePath,
        PolicyDecisionReasonCode::ProtectedNamespace,
        PolicyDecisionReasonCode::ProtectedEnvironment,
        PolicyDecisionReasonCode::ChangeFreezeActive,
        PolicyDecisionReasonCode::ActiveIncidentFreeze,
        PolicyDecisionReasonCode::ErrorBudgetFreeze,
        PolicyDecisionReasonCode::ReliabilityFixExemptedFromFreeze,
        PolicyDecisionReasonCode::RiskTierRequiresApproval,
        PolicyDecisionReasonCode::RiskTierRequiresTwoPersonApproval,
        PolicyDecisionReasonCode::RuleRequiresApproval,
        PolicyDecisionReasonCode::RuleRequiresTwoPersonApproval,
        PolicyDecisionReasonCode::SeparationOfDutiesViolation,
        PolicyDecisionReasonCode::MalformedRequest,
        PolicyDecisionReasonCode::MalformedRule,
        PolicyDecisionReasonCode::PolicyEvaluationError,
        PolicyDecisionReasonCode::PolicyContextUnavailable,
    ] {
        assert!(!code.as_str().is_empty());
    }

    for source in [
        PolicyFreezeSource::ScheduledMaintenance,
        PolicyFreezeSource::CustomFreeze,
        PolicyFreezeSource::SloErrorBudget,
    ] {
        assert!(!source.as_str().is_empty());
    }

    for mode in [
        PolicyErrorBudgetTighteningMode::Frozen,
        PolicyErrorBudgetTighteningMode::CriticalBurn,
        PolicyErrorBudgetTighteningMode::ElevatedBurn,
        PolicyErrorBudgetTighteningMode::CautionTier,
        PolicyErrorBudgetTighteningMode::None,
    ] {
        assert!(!mode.as_str().is_empty());
    }

    let base = PolicySafetyConfig {
        enforce_default_safety_invariants: Some(true),
        protected_branches: Some(vec!["main".to_string()]),
        sensitive_paths: Some(vec!["secrets/*".to_string()]),
        sensitive_path_effect: Some(PolicyDecisionEffect::RequireApproval),
        protected_namespaces: Some(vec!["kube-system".to_string()]),
        protected_namespace_effect: Some(PolicyDecisionEffect::Deny),
        protected_environments: Some(vec!["prod".to_string()]),
        protected_environment_effect: Some(PolicyDecisionEffect::RequireApproval),
        require_two_person_approval_for_high_risk: Some(false),
        enforce_active_incident_freeze: Some(true),
        active_incident_freeze_effect: Some(PolicyDecisionEffect::Deny),
        exempt_reliability_fixes_during_freeze: Some(true),
        disallow_requester_self_approval: Some(true),
    };
    let over = PolicySafetyConfig {
        require_two_person_approval_for_high_risk: Some(true),
        protected_branches: Some(vec!["release/*".to_string()]),
        ..PolicySafetyConfig::default()
    };
    let merged = base.overlaid_by(&over);
    assert_eq!(merged.require_two_person_approval_for_high_risk, Some(true));
    assert_eq!(
        merged.protected_branches,
        Some(vec!["release/*".to_string()])
    );
    assert_eq!(merged.protected_namespaces, base.protected_namespaces);
    assert_eq!(merged.disallow_requester_self_approval, Some(true));

    let req = PolicyEvaluationRequest::new(
        "proj-1",
        PolicyExecutionPlane::CodeWrite,
        "merge_pr",
        PolicyRiskTier::LowRiskWrite,
    );
    assert_eq!(req.project_id, "proj-1");
    assert_eq!(req.action, "merge_pr");
}
