//! What the policy gateway is asked and what it answers (Node's `Types/Policy/PolicyGateway`).
//!
//! A plane, risk tier, category or effect outside Node's lists cannot be built here, so the
//! requests Node refused for one never reach the evaluator.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// How risky an action is, least first (`PolicyRiskTier`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PolicyRiskTier {
    /// Reads nothing changes.
    Read,
    /// A small, easily undone change.
    LowRiskWrite,
    /// An ordinary change.
    StandardWrite,
    /// A change that needs a person's approval.
    HighRiskWrite,
    /// Never permitted.
    Denied,
}

impl PolicyRiskTier {
    /// `POLICY_RISK_TIER_RANK`.
    pub fn rank(self) -> u8 {
        match self {
            Self::Read => 0,
            Self::LowRiskWrite => 1,
            Self::StandardWrite => 2,
            Self::HighRiskWrite => 3,
            Self::Denied => 4,
        }
    }

    /// As Node names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "Read",
            Self::LowRiskWrite => "LowRiskWrite",
            Self::StandardWrite => "StandardWrite",
            Self::HighRiskWrite => "HighRiskWrite",
            Self::Denied => "Denied",
        }
    }
}

/// What carries the action out (`PolicyExecutionPlane`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PolicyExecutionPlane {
    /// A change to a repository's code.
    CodeWrite,
    /// The infrastructure agent.
    InfraAgent,
    /// A runbook.
    Runbook,
    /// A workflow.
    Workflow,
    /// An external MCP server's tool.
    ExternalMcp,
    /// Auto-remediation.
    AutoRemediation,
    /// A progressive delivery (canary, feature flag).
    ProgressiveDelivery,
}

impl PolicyExecutionPlane {
    /// As Node names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CodeWrite => "CodeWrite",
            Self::InfraAgent => "InfraAgent",
            Self::Runbook => "Runbook",
            Self::Workflow => "Workflow",
            Self::ExternalMcp => "ExternalMcp",
            Self::AutoRemediation => "AutoRemediation",
            Self::ProgressiveDelivery => "ProgressiveDelivery",
        }
    }
}

/// What the gateway decides, least restrictive first (`PolicyDecisionEffect`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PolicyDecisionEffect {
    /// Go ahead.
    Allow,
    /// One person's approval first.
    RequireApproval,
    /// Two distinct people's approval first.
    RequireTwoPersonApproval,
    /// Never.
    Deny,
}

impl PolicyDecisionEffect {
    /// `POLICY_DECISION_EFFECT_RANK`: deny overrides everything.
    pub fn rank(self) -> u8 {
        match self {
            Self::Allow => 0,
            Self::RequireApproval => 1,
            Self::RequireTwoPersonApproval => 2,
            Self::Deny => 3,
        }
    }

    /// As Node names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "Allow",
            Self::RequireApproval => "RequireApproval",
            Self::RequireTwoPersonApproval => "RequireTwoPersonApproval",
            Self::Deny => "Deny",
        }
    }
}

/// What kind of change the action is (`PolicyActionCategory`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PolicyActionCategory {
    /// New behavior.
    FeatureChange,
    /// A fix that restores reliability.
    ReliabilityFix,
    /// A security fix.
    SecurityFix,
    /// A configuration change.
    ConfigurationChange,
    /// An infrastructure change.
    InfrastructureChange,
    /// A deployment.
    Deployment,
    /// A read for a diagnosis.
    DiagnosticRead,
}

/// Why the gateway decided as it did (`PolicyDecisionReasonCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[allow(missing_docs)]
pub enum PolicyDecisionReasonCode {
    AllowedByDefault,
    AllowedByRule,
    DeniedRiskTier,
    DeniedByRule,
    ProtectedBranch,
    SensitivePath,
    ProtectedNamespace,
    ProtectedEnvironment,
    ChangeFreezeActive,
    ActiveIncidentFreeze,
    ErrorBudgetFreeze,
    ReliabilityFixExemptedFromFreeze,
    RiskTierRequiresApproval,
    RiskTierRequiresTwoPersonApproval,
    RuleRequiresApproval,
    RuleRequiresTwoPersonApproval,
    SeparationOfDutiesViolation,
    MalformedRequest,
    MalformedRule,
    PolicyEvaluationError,
    PolicyContextUnavailable,
}

impl PolicyDecisionReasonCode {
    /// As Node names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AllowedByDefault => "AllowedByDefault",
            Self::AllowedByRule => "AllowedByRule",
            Self::DeniedRiskTier => "DeniedRiskTier",
            Self::DeniedByRule => "DeniedByRule",
            Self::ProtectedBranch => "ProtectedBranch",
            Self::SensitivePath => "SensitivePath",
            Self::ProtectedNamespace => "ProtectedNamespace",
            Self::ProtectedEnvironment => "ProtectedEnvironment",
            Self::ChangeFreezeActive => "ChangeFreezeActive",
            Self::ActiveIncidentFreeze => "ActiveIncidentFreeze",
            Self::ErrorBudgetFreeze => "ErrorBudgetFreeze",
            Self::ReliabilityFixExemptedFromFreeze => "ReliabilityFixExemptedFromFreeze",
            Self::RiskTierRequiresApproval => "RiskTierRequiresApproval",
            Self::RiskTierRequiresTwoPersonApproval => "RiskTierRequiresTwoPersonApproval",
            Self::RuleRequiresApproval => "RuleRequiresApproval",
            Self::RuleRequiresTwoPersonApproval => "RuleRequiresTwoPersonApproval",
            Self::SeparationOfDutiesViolation => "SeparationOfDutiesViolation",
            Self::MalformedRequest => "MalformedRequest",
            Self::MalformedRule => "MalformedRule",
            Self::PolicyEvaluationError => "PolicyEvaluationError",
            Self::PolicyContextUnavailable => "PolicyContextUnavailable",
        }
    }
}

/// What a rule applies to: every list given must match (`PolicyRuleScope`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PolicyRuleScope {
    /// The planes, any of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub planes: Option<Vec<PolicyExecutionPlane>>,
    /// Globs of the action's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actions: Option<Vec<String>>,
    /// The least risk tier, after the safety rules raised it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_risk_tier: Option<PolicyRiskTier>,
    /// The categories, any of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub categories: Option<Vec<PolicyActionCategory>>,
    /// Globs of the repository (`org/name`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repositories: Option<Vec<String>>,
    /// Globs of the branch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branches: Option<Vec<String>>,
    /// Globs of the files, any file matching.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_paths: Option<Vec<String>>,
    /// Globs of the namespace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespaces: Option<Vec<String>>,
    /// Globs of the environment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environments: Option<Vec<String>>,
    /// Globs of the resource type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_types: Option<Vec<String>>,
    /// Globs of the resource id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_ids: Option<Vec<String>>,
    /// Globs of the MCP server's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_server_names: Option<Vec<String>>,
    /// Globs of the MCP tool's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_tool_names: Option<Vec<String>>,
}

/// A rule a caller brings (`PolicyRule`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyRule {
    /// Its id, which a decision names.
    pub id: String,
    /// Its name, which its default message names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// What it is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Off when false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// What it decides when it applies.
    pub effect: PolicyDecisionEffect,
    /// Its message, instead of the default one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Its reason code, instead of its effect's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<PolicyDecisionReasonCode>,
    /// Orders the matched rules only (deny overrides whatever the order).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<f64>,
    /// What it applies to; a rule without one is malformed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<PolicyRuleScope>,
    /// A reliability fix is exempt from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exempt_reliability_fixes: Option<bool>,
}

/// Where a change freeze comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PolicyFreezeSource {
    /// An ongoing scheduled maintenance event.
    ScheduledMaintenance,
    /// One a caller declared.
    CustomFreeze,
    /// An exhausted SLO error budget.
    SloErrorBudget,
}

impl PolicyFreezeSource {
    /// As Node names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ScheduledMaintenance => "ScheduledMaintenance",
            Self::CustomFreeze => "CustomFreeze",
            Self::SloErrorBudget => "SloErrorBudget",
        }
    }
}

/// A window no change is made in (`PolicyChangeFreezeWindow`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyChangeFreezeWindow {
    /// Its id.
    pub id: String,
    /// Its name, which the refusal names.
    pub name: String,
    /// When it starts.
    pub starts_at: DateTime<Utc>,
    /// When it ends; before its start it is malformed.
    pub ends_at: DateTime<Utc>,
    /// Where it comes from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<PolicyFreezeSource>,
    /// The planes it freezes; every one when none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planes: Option<Vec<PolicyExecutionPlane>>,
    /// Globs of the environments it freezes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environments: Option<Vec<String>>,
    /// Globs of the namespaces it freezes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespaces: Option<Vec<String>>,
    /// Globs of the repositories it freezes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repositories: Option<Vec<String>>,
    /// A reliability fix is exempt, unless false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exempt_reliability_fixes: Option<bool>,
    /// What it decides; Deny when none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<PolicyDecisionEffect>,
}

/// An open incident (`PolicyActiveIncident`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PolicyActiveIncident {
    /// Its id.
    pub id: String,
    /// Its title, which the refusal names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Its severity's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub severity_name: Option<String>,
    /// Critical unless false: an open incident fails safe.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_critical: Option<bool>,
    /// The services it is on; the freeze holds only them when a target names one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_ids: Option<Vec<String>>,
    /// Its monitors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monitor_ids: Option<Vec<String>>,
}

/// How an SLO's error budget tightens what may change (`PolicyErrorBudgetTighteningMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyErrorBudgetTighteningMode {
    /// Deployments are frozen.
    Frozen,
    /// It burns at a critical rate.
    CriticalBurn,
    /// It burns at an elevated rate.
    ElevatedBurn,
    /// It is in a cautious policy tier.
    CautionTier,
    /// Nothing tightens.
    None,
}

impl PolicyErrorBudgetTighteningMode {
    /// As Node names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Frozen => "frozen",
            Self::CriticalBurn => "critical_burn",
            Self::ElevatedBurn => "elevated_burn",
            Self::CautionTier => "caution_tier",
            Self::None => "none",
        }
    }
}

/// Whether an SLO's error budget freezes changes (`PolicyErrorBudgetFreezeStatus`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PolicyErrorBudgetFreezeStatus {
    /// It freezes.
    pub is_frozen: bool,
    /// The refusal's words, instead of the default ones.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The service it freezes; every target when none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    /// The SLO.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slo_id: Option<String>,
    /// The SLO's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slo_name: Option<String>,
    /// A reliability fix is exempt, unless false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exempt_reliability_fixes: Option<bool>,
    /// What it decides; Deny when none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effect: Option<PolicyDecisionEffect>,
    /// The SLO's policy tier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_tier_name: Option<String>,
    /// The highest burn rate seen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highest_burn_rate: Option<f64>,
    /// Whether the SLO allows deployments.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deployments_allowed: Option<bool>,
    /// How it tightens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tightening_mode: Option<PolicyErrorBudgetTighteningMode>,
    /// Why this request is exempt (a fix, a revert, a hotfix).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_exempted_reason: Option<String>,
}

/// The safety rules' settings (`PolicySafetyConfig`); each unset one is Node's default.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[allow(missing_docs)]
pub struct PolicySafetyConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enforce_default_safety_invariants: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protected_branches: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensitive_paths: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensitive_path_effect: Option<PolicyDecisionEffect>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protected_namespaces: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protected_namespace_effect: Option<PolicyDecisionEffect>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protected_environments: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protected_environment_effect: Option<PolicyDecisionEffect>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub require_two_person_approval_for_high_risk: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enforce_active_incident_freeze: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_incident_freeze_effect: Option<PolicyDecisionEffect>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exempt_reliability_fixes_during_freeze: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disallow_requester_self_approval: Option<bool>,
}

impl PolicySafetyConfig {
    /// `{ ...self, ...over }`: each setting `over` makes, else this one's.
    pub fn overlaid_by(&self, over: &Self) -> Self {
        Self {
            enforce_default_safety_invariants: over
                .enforce_default_safety_invariants
                .or(self.enforce_default_safety_invariants),
            protected_branches: over
                .protected_branches
                .clone()
                .or_else(|| self.protected_branches.clone()),
            sensitive_paths: over
                .sensitive_paths
                .clone()
                .or_else(|| self.sensitive_paths.clone()),
            sensitive_path_effect: over.sensitive_path_effect.or(self.sensitive_path_effect),
            protected_namespaces: over
                .protected_namespaces
                .clone()
                .or_else(|| self.protected_namespaces.clone()),
            protected_namespace_effect: over
                .protected_namespace_effect
                .or(self.protected_namespace_effect),
            protected_environments: over
                .protected_environments
                .clone()
                .or_else(|| self.protected_environments.clone()),
            protected_environment_effect: over
                .protected_environment_effect
                .or(self.protected_environment_effect),
            require_two_person_approval_for_high_risk: over
                .require_two_person_approval_for_high_risk
                .or(self.require_two_person_approval_for_high_risk),
            enforce_active_incident_freeze: over
                .enforce_active_incident_freeze
                .or(self.enforce_active_incident_freeze),
            active_incident_freeze_effect: over
                .active_incident_freeze_effect
                .or(self.active_incident_freeze_effect),
            exempt_reliability_fixes_during_freeze: over
                .exempt_reliability_fixes_during_freeze
                .or(self.exempt_reliability_fixes_during_freeze),
            disallow_requester_self_approval: over
                .disallow_requester_self_approval
                .or(self.disallow_requester_self_approval),
        }
    }
}

/// What the action changes (`PolicyTarget`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[allow(missing_docs)]
pub struct PolicyTarget {
    /// `org/name`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_branch_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_branch_protected: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_paths: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_server_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_server_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runbook_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_repository_id: Option<String>,
}

/// What the gateway is asked (`PolicyEvaluationRequest`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyEvaluationRequest {
    /// The project.
    pub project_id: String,
    /// What carries it out.
    pub plane: PolicyExecutionPlane,
    /// The action's name.
    pub action: String,
    /// How risky it is.
    pub risk_tier: PolicyRiskTier,
    /// What kind of change it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<PolicyActionCategory>,
    /// A fix that restores reliability.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_reliability_fix: Option<bool>,
    /// Nobody asked for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_automated: Option<bool>,
    /// Who asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_user_id: Option<String>,
    /// Who approved it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by_user_ids: Option<Vec<String>>,
    /// What it changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<PolicyTarget>,
    /// When it is decided; now when none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evaluated_at: Option<DateTime<Utc>>,
    /// What it is about (an incident, an alert).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    /// Anything else the caller knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Map<String, Value>>,
}

impl PolicyEvaluationRequest {
    /// A request of `plane` to do `action` in `project_id`, `risk_tier` risky.
    pub fn new(
        project_id: impl Into<String>,
        plane: PolicyExecutionPlane,
        action: impl Into<String>,
        risk_tier: PolicyRiskTier,
    ) -> Self {
        Self {
            project_id: project_id.into(),
            plane,
            action: action.into(),
            risk_tier,
            category: None,
            is_reliability_fix: None,
            is_automated: None,
            actor_user_id: None,
            approved_by_user_ids: None,
            target: None,
            evaluated_at: None,
            correlation_id: None,
            metadata: None,
        }
    }
}

/// What the decision weighs besides the request (`PolicyEvaluationContext`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PolicyEvaluationContext {
    /// The rules.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rules: Option<Vec<PolicyRule>>,
    /// The change freezes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change_freeze_windows: Option<Vec<PolicyChangeFreezeWindow>>,
    /// The open critical incidents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_incidents: Option<Vec<PolicyActiveIncident>>,
    /// The SLO error budget's freeze.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_budget_freeze: Option<PolicyErrorBudgetFreezeStatus>,
    /// The project's "Require two approvals for riskier fixes".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub require_two_approvals_for_riskier_fixes: Option<bool>,
    /// The safety rules' settings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub safety: Option<PolicySafetyConfig>,
}

/// One reason of a decision (`PolicyDecisionReason`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyDecisionReason {
    /// Its code.
    pub code: PolicyDecisionReasonCode,
    /// What it decides.
    pub effect: PolicyDecisionEffect,
    /// In words.
    pub message: String,
    /// The rule it comes from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    /// What it is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Map<String, Value>>,
}

/// The approvals a decision needs, and those that count (`PolicySeparationOfDuties`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicySeparationOfDuties {
    /// How many people must approve.
    pub required_approvals: u32,
    /// They must be distinct people.
    pub require_distinct_approvers: bool,
    /// The requester's own approval does not count.
    pub disallow_requester_self_approval: bool,
    /// Who asked, lower-cased.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requester_user_id: Option<String>,
    /// Who approved, each once, lower-cased.
    pub approved_by_user_ids: Vec<String>,
    /// Those whose approval counts.
    pub eligible_approver_user_ids: Vec<String>,
    /// How many count.
    pub satisfied_approvals: usize,
    /// Enough count.
    pub is_satisfied: bool,
}

/// What the gateway decides (`PolicyEvaluationDecision`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyEvaluationDecision {
    /// The most restrictive effect that applies.
    pub effect: PolicyDecisionEffect,
    /// It may go ahead now.
    pub allowed: bool,
    /// It may never.
    pub denied: bool,
    /// It may once enough people approve.
    pub requires_approval: bool,
    /// How many.
    pub required_approvals: u32,
    /// The risk tier after the safety rules and rules raised it.
    pub effective_risk_tier: PolicyRiskTier,
    /// The rules that applied, in their order.
    pub matched_rule_ids: Vec<String>,
    /// Why.
    pub reasons: Vec<PolicyDecisionReason>,
    /// The sentence a person is told.
    pub summary: String,
    /// The approvals.
    pub separation_of_duties: PolicySeparationOfDuties,
    /// When it was decided (ISO 8601).
    pub evaluated_at: String,
    /// Refused because something was malformed or could not be read.
    pub fail_closed: bool,
}

/// The digest the first record of a chain names as the one before it.
pub const GENESIS_POLICY_DIGEST: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

/// A decision as the audit chain keeps it (`PolicyAuditRecord`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyAuditRecord {
    /// Its id.
    pub record_id: String,
    /// Its place in its project's chain, from 1.
    pub sequence: u64,
    /// The project.
    pub project_id: String,
    /// When it was decided.
    pub evaluated_at: String,
    /// What carries it out.
    pub plane: PolicyExecutionPlane,
    /// The action.
    pub action: String,
    /// The risk tier asked.
    pub risk_tier: PolicyRiskTier,
    /// The risk tier decided.
    pub effective_risk_tier: PolicyRiskTier,
    /// The effect.
    pub effect: PolicyDecisionEffect,
    /// It may go ahead now.
    pub allowed: bool,
    /// How many approvals it needs.
    pub required_approvals: u32,
    /// The rules that applied.
    pub matched_rule_ids: Vec<String>,
    /// The reasons' codes.
    pub reason_codes: Vec<PolicyDecisionReasonCode>,
    /// The summary.
    pub summary: String,
    /// It failed closed.
    pub fail_closed: bool,
    /// Who asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_user_id: Option<String>,
    /// Who approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by_user_ids: Option<Vec<String>>,
    /// What it changes, in brief.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_summary: Option<Map<String, Value>>,
    /// What it is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    /// The digest of the record before it.
    pub previous_digest: String,
    /// SHA-256 of this record's canonical JSON, without this field.
    pub digest: String,
}

/// A decision and the record kept of it (`PolicyGatewayEvaluationResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct PolicyGatewayEvaluationResult {
    /// The decision.
    pub decision: PolicyEvaluationDecision,
    /// Its record.
    pub audit_record: PolicyAuditRecord,
}

/// `DEFAULT_PROTECTED_BRANCH_PATTERNS`.
pub const DEFAULT_PROTECTED_BRANCH_PATTERNS: &[&str] = &[
    "main",
    "master",
    "release",
    "release/*",
    "production",
    "prod",
];

/// `DEFAULT_SENSITIVE_PATH_PATTERNS`.
pub const DEFAULT_SENSITIVE_PATH_PATTERNS: &[&str] = &[
    ".github/workflows/*",
    ".gitlab-ci.yml",
    ".gitlab-ci.yaml",
    "terraform/*",
    "**/*.tf",
    "**/*.tfvars",
    "**/.env",
    "**/.env.*",
    "**/secrets/*",
    "secrets/*",
    "**/*secret*.yaml",
    "**/*secret*.yml",
    "**/*secret*.json",
    "**/*secret*.env",
    "**/*.pem",
    "**/*.key",
    "**/id_rsa*",
    "**/kubeconfig",
    "**/*.kubeconfig",
];

/// `DEFAULT_CONTROL_PLANE_NAMESPACES`.
pub const DEFAULT_CONTROL_PLANE_NAMESPACES: &[&str] =
    &["kube-system", "kube-public", "kube-node-lease"];

/// `DEFAULT_PROTECTED_NAMESPACE_PATTERNS`.
pub const DEFAULT_PROTECTED_NAMESPACE_PATTERNS: &[&str] = &[
    "kube-system",
    "kube-public",
    "kube-node-lease",
    "production",
    "prod",
    "prod-*",
];

/// `DEFAULT_PROTECTED_ENVIRONMENT_PATTERNS`.
pub const DEFAULT_PROTECTED_ENVIRONMENT_PATTERNS: &[&str] = &["production", "prod", "prod-*"];

#[cfg(test)]
#[path = "types_tests.rs"]
mod coverage_tests;
