//! The policy gateway's decision (Node's `PolicyGatewayEvaluator`): a pure function of the
//! request and what it weighs, the same answer every time for the same input.
//!
//! In order: anything malformed is refused (fails closed); a Denied risk tier is refused; for a
//! mutating action the hard safety rules - a protected or default branch is never written,
//! sensitive paths (CI workflows, Terraform, secrets, keys) need two people's approval,
//! protected namespaces and environments need one or two; then the change freezes - a freeze
//! window in force, an open critical incident, an exhausted SLO error budget - which a
//! reliability fix is exempt from unless the freeze says otherwise; a high-risk write needs
//! approval (two people's when the project asks it); then the caller's rules. The most
//! restrictive effect wins (deny over two-person approval over approval over allow), and the
//! approvals given are counted: distinct people, never the requester's own when two are needed.

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};

use super::types::{
    PolicyActionCategory, PolicyActiveIncident, PolicyChangeFreezeWindow, PolicyDecisionEffect,
    PolicyDecisionReason, PolicyDecisionReasonCode, PolicyEvaluationContext,
    PolicyEvaluationDecision, PolicyEvaluationRequest, PolicyRiskTier, PolicyRule, PolicyRuleScope,
    PolicySafetyConfig, PolicySeparationOfDuties, PolicyTarget, DEFAULT_CONTROL_PLANE_NAMESPACES,
    DEFAULT_PROTECTED_BRANCH_PATTERNS, DEFAULT_PROTECTED_ENVIRONMENT_PATTERNS,
    DEFAULT_PROTECTED_NAMESPACE_PATTERNS, DEFAULT_SENSITIVE_PATH_PATTERNS,
};

/// The longest glob a rule may hold (`MAX_GLOB_PATTERN_LENGTH`).
pub const MAX_GLOB_PATTERN_LENGTH: usize = 512;
/// The longest value a glob is matched against (`MAX_GLOB_VALUE_LENGTH`).
pub const MAX_GLOB_VALUE_LENGTH: usize = 2048;
/// `MAX_PROJECT_ID_LENGTH`.
pub const MAX_PROJECT_ID_LENGTH: usize = 128;
/// `MAX_ACTION_LENGTH`.
pub const MAX_ACTION_LENGTH: usize = 256;
/// `MAX_RULES_PER_EVALUATION`.
pub const MAX_RULES_PER_EVALUATION: usize = 500;
/// `MAX_FREEZE_WINDOWS_PER_EVALUATION`.
pub const MAX_FREEZE_WINDOWS_PER_EVALUATION: usize = 200;

/// A length as JavaScript counts it (UTF-16 code units), as Node's limits do.
fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// An instant as Node's `toISOString` writes it.
pub(crate) fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn more_restrictive_effect(
    current: PolicyDecisionEffect,
    candidate: PolicyDecisionEffect,
) -> PolicyDecisionEffect {
    if candidate.rank() > current.rank() {
        candidate
    } else {
        current
    }
}

fn higher_risk_tier(current: PolicyRiskTier, candidate: PolicyRiskTier) -> PolicyRiskTier {
    if candidate.rank() > current.rank() {
        candidate
    } else {
        current
    }
}

/// `collapseWildcards`: a run of `*` is one `*`.
fn collapse_wildcards(pattern: &[char]) -> Vec<char> {
    let mut collapsed = Vec::with_capacity(pattern.len());
    let mut previous_was_star = false;
    for &ch in pattern {
        if ch == '*' {
            if !previous_was_star {
                collapsed.push(ch);
                previous_was_star = true;
            }
        } else {
            collapsed.push(ch);
            previous_was_star = false;
        }
    }
    collapsed
}

/// `twoPointerWildcardMatch`: `*` matches any run, `?` any one character, in linear time
/// (never a regex, so no pattern can make it take long).
fn two_pointer_wildcard_match(pattern: &[char], value: &[char]) -> bool {
    let collapsed = collapse_wildcards(pattern);
    let (mut p, mut v) = (0_usize, 0_usize);
    let mut last_star: Option<usize> = None;
    let mut match_after_star = 0_usize;
    while v < value.len() {
        if collapsed.get(p) == Some(&'*') {
            last_star = Some(p);
            match_after_star = v;
            p += 1;
            continue;
        }
        if let Some(&ch) = collapsed.get(p) {
            if ch == '?' || Some(&ch) == value.get(v) {
                p += 1;
                v += 1;
                continue;
            }
        }
        if let Some(star) = last_star {
            p = star + 1;
            match_after_star += 1;
            v = match_after_star;
            continue;
        }
        return false;
    }
    while collapsed.get(p) == Some(&'*') {
        p += 1;
    }
    p == collapsed.len()
}

/// `matchPolicyGlob`: whether `value` matches `pattern` (`*`, `**`, `?`), case-insensitive
/// unless asked otherwise; a leading `**/` and an inner `/**/` also match no directory at all.
pub fn match_policy_glob(raw_pattern: &str, raw_value: &str, case_insensitive: bool) -> bool {
    let (pattern, value) = (raw_pattern.trim(), raw_value.trim());
    if pattern.is_empty()
        || value.is_empty()
        || js_len(pattern) > MAX_GLOB_PATTERN_LENGTH
        || js_len(value) > MAX_GLOB_VALUE_LENGTH
    {
        return false;
    }
    let (pattern, value) = if case_insensitive {
        (pattern.to_lowercase(), value.to_lowercase())
    } else {
        (pattern.to_string(), value.to_string())
    };
    let value: Vec<char> = value.chars().collect();
    let matches = |pattern: &str| {
        let pattern: Vec<char> = pattern.chars().collect();
        two_pointer_wildcard_match(&pattern, &value)
    };
    if matches(&pattern) {
        return true;
    }
    if let Some(stripped) = pattern.strip_prefix("**/") {
        if !stripped.is_empty() && matches(stripped) {
            return true;
        }
    }
    if pattern.contains("/**/") {
        let collapsed = pattern.split("/**/").collect::<Vec<_>>().join("/");
        if matches(&collapsed) {
            return true;
        }
        if let Some(stripped) = collapsed.strip_prefix("**/") {
            if !stripped.is_empty() && matches(stripped) {
                return true;
            }
        }
    }
    false
}

/// `matchAnyPolicyGlob`: whether `value` matches any of `patterns`; no value matches none.
pub fn match_any_policy_glob<S: AsRef<str>>(patterns: &[S], value: Option<&str>) -> bool {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return false;
    };
    patterns
        .iter()
        .any(|pattern| match_policy_glob(pattern.as_ref(), value, true))
}

/// `normalizePolicyFilePath`: a repository path with `\` as `/`, no leading `./` or `/`, no
/// doubled `/` - or why it is refused: a NUL, too long, empty, or climbing out with `..`.
pub fn normalize_policy_file_path(raw: &str) -> Result<String, String> {
    if raw.contains('\0') {
        return Err("File path contains an illegal null byte.".to_string());
    }
    if js_len(raw) > MAX_GLOB_VALUE_LENGTH {
        return Err(format!(
            "File path exceeds the {MAX_GLOB_VALUE_LENGTH}-character limit."
        ));
    }
    let mut normalized = raw.trim().replace('\\', "/");
    while let Some(rest) = normalized.strip_prefix("./") {
        normalized = rest.to_string();
    }
    while let Some(rest) = normalized.strip_prefix('/') {
        normalized = rest.to_string();
    }
    while normalized.contains("//") {
        normalized = normalized.replace("//", "/");
    }
    if normalized.is_empty() {
        return Err("File path cannot be empty.".to_string());
    }
    if normalized.split('/').any(|segment| segment == "..") {
        return Err(format!(
            "File path \"{raw}\" contains disallowed directory traversal."
        ));
    }
    Ok(normalized)
}

/// `isNonEmptyStringArray`.
fn is_non_empty_string_array(values: &[String], max_item_length: usize) -> bool {
    values
        .iter()
        .all(|item| !item.trim().is_empty() && js_len(item) <= max_item_length)
}

/// `validateScope`.
fn validate_scope(scope: Option<&PolicyRuleScope>, rule_id: &str) -> Option<String> {
    let Some(scope) = scope else {
        return Some(format!(
            "Policy rule \"{rule_id}\" must define a scope object."
        ));
    };
    let pattern_fields: [(&str, &Option<Vec<String>>); 10] = [
        ("actions", &scope.actions),
        ("repositories", &scope.repositories),
        ("branches", &scope.branches),
        ("filePaths", &scope.file_paths),
        ("namespaces", &scope.namespaces),
        ("environments", &scope.environments),
        ("resourceTypes", &scope.resource_types),
        ("resourceIds", &scope.resource_ids),
        ("mcpServerNames", &scope.mcp_server_names),
        ("mcpToolNames", &scope.mcp_tool_names),
    ];
    pattern_fields.iter().find_map(|(field, values)| {
        values
            .as_ref()
            .filter(|values| !is_non_empty_string_array(values, MAX_GLOB_PATTERN_LENGTH))
            .map(|_| format!("Policy rule \"{rule_id}\" has an invalid {field} scope."))
    })
}

/// `validateRule`.
fn validate_rule(rule: &PolicyRule, index: usize) -> Option<String> {
    if rule.id.trim().is_empty() {
        return Some(format!(
            "Policy rule at index {index} is missing a non-empty id."
        ));
    }
    if rule.priority.is_some_and(|priority| !priority.is_finite()) {
        return Some(format!(
            "Policy rule \"{}\" has a non-finite priority.",
            rule.id
        ));
    }
    validate_scope(rule.scope.as_ref(), &rule.id)
}

/// `validateChangeFreezeWindow`.
fn validate_change_freeze_window(
    window: &PolicyChangeFreezeWindow,
    index: usize,
) -> Option<String> {
    if window.id.trim().is_empty() {
        return Some(format!(
            "Change-freeze window at index {index} is missing a non-empty id."
        ));
    }
    if window.name.trim().is_empty() {
        return Some(format!(
            "Change-freeze window \"{}\" is missing a non-empty name.",
            window.id
        ));
    }
    if window.ends_at < window.starts_at {
        return Some(format!(
            "Change-freeze window \"{}\" has an invalid time range.",
            window.id
        ));
    }
    None
}

/// `buildFailClosedDecision`: refused, because something was malformed.
fn fail_closed_decision(
    code: PolicyDecisionReasonCode,
    message: String,
    evaluated_at: &str,
    matched_rule_ids: Vec<String>,
) -> PolicyEvaluationDecision {
    PolicyEvaluationDecision {
        effect: PolicyDecisionEffect::Deny,
        allowed: false,
        denied: true,
        requires_approval: false,
        required_approvals: 0,
        effective_risk_tier: PolicyRiskTier::Denied,
        matched_rule_ids,
        reasons: vec![PolicyDecisionReason {
            code,
            effect: PolicyDecisionEffect::Deny,
            message: message.clone(),
            rule_id: None,
            details: None,
        }],
        summary: message,
        separation_of_duties: PolicySeparationOfDuties::default(),
        evaluated_at: evaluated_at.to_string(),
        fail_closed: true,
    }
}

/// A list a scope or window gives: none when it is not there or empty.
fn given(list: &Option<Vec<String>>) -> Option<&Vec<String>> {
    list.as_ref().filter(|list| !list.is_empty())
}

/// `matchesRuleScope`: every list the scope gives matches.
fn matches_rule_scope(
    request: &PolicyEvaluationRequest,
    target: &PolicyTarget,
    effective_risk_tier: PolicyRiskTier,
    normalized_file_paths: &[String],
    scope: &PolicyRuleScope,
) -> bool {
    if let Some(planes) = scope.planes.as_ref().filter(|planes| !planes.is_empty()) {
        if !planes.contains(&request.plane) {
            return false;
        }
    }
    if let Some(actions) = given(&scope.actions) {
        if !match_any_policy_glob(actions, Some(&request.action)) {
            return false;
        }
    }
    if let Some(min_risk_tier) = scope.min_risk_tier {
        if effective_risk_tier.rank() < min_risk_tier.rank() {
            return false;
        }
    }
    if let Some(categories) = scope.categories.as_ref().filter(|list| !list.is_empty()) {
        if !request
            .category
            .is_some_and(|category| categories.contains(&category))
        {
            return false;
        }
    }
    let globs: [(&Option<Vec<String>>, Option<&str>); 2] = [
        (&scope.repositories, target.repository.as_deref()),
        (&scope.branches, target.branch_name.as_deref()),
    ];
    for (patterns, value) in globs {
        if let Some(patterns) = given(patterns) {
            if !match_any_policy_glob(patterns, value) {
                return false;
            }
        }
    }
    if let Some(patterns) = given(&scope.file_paths) {
        if !normalized_file_paths
            .iter()
            .any(|path| match_any_policy_glob(patterns, Some(path)))
        {
            return false;
        }
    }
    let globs: [(&Option<Vec<String>>, Option<&str>); 6] = [
        (&scope.namespaces, target.namespace.as_deref()),
        (&scope.environments, target.environment.as_deref()),
        (&scope.resource_types, target.resource_type.as_deref()),
        (&scope.resource_ids, target.resource_id.as_deref()),
        (&scope.mcp_server_names, target.mcp_server_name.as_deref()),
        (&scope.mcp_tool_names, target.mcp_tool_name.as_deref()),
    ];
    for (patterns, value) in globs {
        if let Some(patterns) = given(patterns) {
            if !match_any_policy_glob(patterns, value) {
                return false;
            }
        }
    }
    true
}

/// `defaultReasonCodeForEffect`.
fn default_reason_code_for_effect(effect: PolicyDecisionEffect) -> PolicyDecisionReasonCode {
    match effect {
        PolicyDecisionEffect::Deny => PolicyDecisionReasonCode::DeniedByRule,
        PolicyDecisionEffect::RequireTwoPersonApproval => {
            PolicyDecisionReasonCode::RuleRequiresTwoPersonApproval
        }
        PolicyDecisionEffect::RequireApproval => PolicyDecisionReasonCode::RuleRequiresApproval,
        PolicyDecisionEffect::Allow => PolicyDecisionReasonCode::AllowedByRule,
    }
}

/// `defaultRuleMessage`.
fn default_rule_message(rule: &PolicyRule) -> String {
    let label = rule
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(&rule.id);
    match rule.effect {
        PolicyDecisionEffect::Deny => format!("Action denied by policy rule \"{label}\"."),
        PolicyDecisionEffect::RequireTwoPersonApproval => {
            format!("Action requires two-person approval under policy rule \"{label}\".")
        }
        PolicyDecisionEffect::RequireApproval => {
            format!("Action requires human approval under policy rule \"{label}\".")
        }
        PolicyDecisionEffect::Allow => {
            format!("Action explicitly allowed by policy rule \"{label}\".")
        }
    }
}

/// `windowAppliesToRequest`: in force when the request is decided, and on its plane,
/// environment, namespace and repository when the window names them.
fn window_applies_to_request(
    window: &PolicyChangeFreezeWindow,
    request: &PolicyEvaluationRequest,
    target: &PolicyTarget,
    evaluated_at: DateTime<Utc>,
) -> bool {
    if evaluated_at < window.starts_at || evaluated_at > window.ends_at {
        return false;
    }
    if let Some(planes) = window.planes.as_ref().filter(|planes| !planes.is_empty()) {
        if !planes.contains(&request.plane) {
            return false;
        }
    }
    let globs: [(&Option<Vec<String>>, Option<&str>); 3] = [
        (&window.environments, target.environment.as_deref()),
        (&window.namespaces, target.namespace.as_deref()),
        (&window.repositories, target.repository.as_deref()),
    ];
    globs.into_iter().all(|(patterns, value)| {
        patterns
            .as_ref()
            .filter(|patterns| !patterns.is_empty())
            .is_none_or(|patterns| match_any_policy_glob(patterns, value))
    })
}

/// The service `target` names, as an open incident's services are compared with it.
pub(super) fn target_service(target: &PolicyTarget) -> Option<String> {
    let named = target.service_id.as_deref().filter(|id| !id.is_empty())?;
    Some(named.trim().to_lowercase())
}

/// `normalizeUserIds`: each id once, trimmed and lower-cased, and whether one came twice.
fn normalize_user_ids(raw: Option<&[String]>) -> (Vec<String>, bool) {
    let mut unique: Vec<String> = Vec::new();
    let mut had_duplicates = false;
    for raw in raw.unwrap_or_default() {
        let normalized = raw.trim().to_lowercase();
        if normalized.is_empty() {
            continue;
        }
        if unique.contains(&normalized) {
            had_duplicates = true;
            continue;
        }
        unique.push(normalized);
    }
    (unique, had_duplicates)
}

/// `buildSummary`: the sentence a person is told.
fn build_summary(
    effect: PolicyDecisionEffect,
    allowed: bool,
    reasons: &[PolicyDecisionReason],
    separation_of_duties: &PolicySeparationOfDuties,
) -> String {
    match effect {
        PolicyDecisionEffect::Allow => {
            return reasons
                .iter()
                .find(|reason| reason.effect == PolicyDecisionEffect::Allow)
                .map(|reason| reason.message.clone())
                .unwrap_or_else(|| "Allowed by policy gateway.".to_string());
        }
        PolicyDecisionEffect::Deny => {
            return reasons
                .iter()
                .find(|reason| reason.effect == PolicyDecisionEffect::Deny)
                .map(|reason| reason.message.clone())
                .unwrap_or_else(|| "Action denied by the unified policy gateway.".to_string());
        }
        PolicyDecisionEffect::RequireApproval | PolicyDecisionEffect::RequireTwoPersonApproval => {}
    }
    if allowed {
        return format!(
            "Action permitted after satisfying {}-person approval policy.",
            separation_of_duties.required_approvals
        );
    }
    if let Some(violation) = reasons
        .iter()
        .find(|reason| reason.code == PolicyDecisionReasonCode::SeparationOfDutiesViolation)
    {
        return violation.message.clone();
    }
    if let Some(matching) = reasons.iter().find(|reason| reason.effect == effect) {
        return matching.message.clone();
    }
    if effect == PolicyDecisionEffect::RequireTwoPersonApproval {
        "Action requires approval from two distinct people before execution.".to_string()
    } else {
        "Action requires human approval before execution.".to_string()
    }
}

fn reason(
    code: PolicyDecisionReasonCode,
    effect: PolicyDecisionEffect,
    message: String,
    details: Option<Value>,
) -> PolicyDecisionReason {
    PolicyDecisionReason {
        code,
        effect,
        message,
        rule_id: None,
        details: details.and_then(|details| match details {
            Value::Object(details) => Some(details),
            _ => None,
        }),
    }
}

/// The keys of `entries` that have a value, in their order.
fn present(entries: Vec<(&str, Option<Value>)>) -> Value {
    Value::Object(
        entries
            .into_iter()
            .filter_map(|(key, value)| value.map(|value| (key.to_string(), value)))
            .collect::<Map<String, Value>>(),
    )
}

fn approval_words(effect: PolicyDecisionEffect) -> &'static str {
    if effect == PolicyDecisionEffect::RequireTwoPersonApproval {
        "two-person"
    } else {
        "human"
    }
}

/// The decision's state as it is weighed: the effect so far, its reasons, the risk tier.
struct Weighing {
    effect: PolicyDecisionEffect,
    reasons: Vec<PolicyDecisionReason>,
    matched_rule_ids: Vec<String>,
    effective_risk_tier: PolicyRiskTier,
}

impl Weighing {
    /// `applyOutcome`: a reason, and the effect made at least as restrictive as it.
    fn apply(&mut self, effect: PolicyDecisionEffect, reason: PolicyDecisionReason) {
        self.reasons.push(reason);
        self.effect = more_restrictive_effect(self.effect, effect);
    }

    /// A reason that changes nothing (an exemption).
    fn note(&mut self, reason: PolicyDecisionReason) {
        self.reasons.push(reason);
    }
}

/// `PolicyGatewayEvaluator.evaluate`: what `request` may do, weighed with `context`.
pub fn evaluate(
    request: &PolicyEvaluationRequest,
    context: &PolicyEvaluationContext,
) -> PolicyEvaluationDecision {
    let evaluated_at_time = request.evaluated_at.unwrap_or_else(Utc::now);
    let evaluated_at = iso(evaluated_at_time);
    let malformed = |message: String| {
        fail_closed_decision(
            PolicyDecisionReasonCode::MalformedRequest,
            message,
            &evaluated_at,
            Vec::new(),
        )
    };

    // Step 0: refuse anything malformed.
    if request.project_id.trim().is_empty() || js_len(&request.project_id) > MAX_PROJECT_ID_LENGTH {
        return malformed("Policy evaluation request is missing a valid projectId.".to_string());
    }
    if request.action.trim().is_empty() || js_len(&request.action) > MAX_ACTION_LENGTH {
        return malformed("Policy evaluation request is missing a valid action name.".to_string());
    }
    let target = request.target.clone().unwrap_or_default();
    let mut normalized_file_paths: Vec<String> = Vec::new();
    for raw in target.file_paths.iter().flatten() {
        match normalize_policy_file_path(raw) {
            Ok(normalized) => normalized_file_paths.push(normalized),
            Err(error) => return malformed(error),
        }
    }
    let malformed_rule = |message: String, matched_rule_ids: Vec<String>| {
        fail_closed_decision(
            PolicyDecisionReasonCode::MalformedRule,
            message,
            &evaluated_at,
            matched_rule_ids,
        )
    };
    let rules: &[PolicyRule] = context.rules.as_deref().unwrap_or_default();
    if rules.len() > MAX_RULES_PER_EVALUATION {
        return malformed_rule(
            format!("Policy rules list is invalid or exceeds {MAX_RULES_PER_EVALUATION} rules."),
            Vec::new(),
        );
    }
    for (index, rule) in rules.iter().enumerate() {
        if let Some(error) = validate_rule(rule, index) {
            let matched = if rule.id.trim().is_empty() {
                Vec::new()
            } else {
                vec![rule.id.clone()]
            };
            return malformed_rule(error, matched);
        }
    }
    let freeze_windows: &[PolicyChangeFreezeWindow] =
        context.change_freeze_windows.as_deref().unwrap_or_default();
    if freeze_windows.len() > MAX_FREEZE_WINDOWS_PER_EVALUATION {
        return malformed_rule(
            format!(
                "Change-freeze windows list is invalid or exceeds {MAX_FREEZE_WINDOWS_PER_EVALUATION} entries."
            ),
            Vec::new(),
        );
    }
    for (index, window) in freeze_windows.iter().enumerate() {
        if let Some(error) = validate_change_freeze_window(window, index) {
            return malformed_rule(error, Vec::new());
        }
    }

    // Step 1: what is weighed.
    let default_safety = PolicySafetyConfig::default();
    let safety = context.safety.as_ref().unwrap_or(&default_safety);
    let enforce_invariants = safety.enforce_default_safety_invariants != Some(false);
    let is_read_only = request.risk_tier == PolicyRiskTier::Read;
    let is_reliability_fix = request.is_reliability_fix == Some(true)
        || request.category == Some(PolicyActionCategory::ReliabilityFix);
    let two_person_for_high_risk = safety
        .require_two_person_approval_for_high_risk
        .or(context.require_two_approvals_for_riskier_fixes)
        .unwrap_or(false);
    let mut weighing = Weighing {
        effect: PolicyDecisionEffect::Allow,
        reasons: Vec::new(),
        matched_rule_ids: Vec::new(),
        effective_risk_tier: request.risk_tier,
    };
    if request.risk_tier == PolicyRiskTier::Denied {
        weighing.apply(
            PolicyDecisionEffect::Deny,
            reason(
                PolicyDecisionReasonCode::DeniedRiskTier,
                PolicyDecisionEffect::Deny,
                "Action is classified in the Denied risk tier and is never permitted.".to_string(),
                None,
            ),
        );
    }

    // Step 2: the hard safety rules of a mutating action.
    if enforce_invariants && !is_read_only {
        apply_safety_invariants(
            &mut weighing,
            safety,
            &target,
            &normalized_file_paths,
            two_person_for_high_risk,
        );
    }

    // Step 3: the change freezes.
    if !is_read_only {
        apply_freezes(
            &mut weighing,
            context,
            safety,
            request,
            &target,
            freeze_windows,
            evaluated_at_time,
            is_reliability_fix,
        );
    }

    // Step 4: a high-risk write needs approval.
    if !is_read_only && weighing.effective_risk_tier == PolicyRiskTier::HighRiskWrite {
        if two_person_for_high_risk {
            weighing.apply(
                PolicyDecisionEffect::RequireTwoPersonApproval,
                reason(
                    PolicyDecisionReasonCode::RiskTierRequiresTwoPersonApproval,
                    PolicyDecisionEffect::RequireTwoPersonApproval,
                    "High-risk write requires two-person approval under project policy."
                        .to_string(),
                    None,
                ),
            );
        } else {
            weighing.apply(
                PolicyDecisionEffect::RequireApproval,
                reason(
                    PolicyDecisionReasonCode::RiskTierRequiresApproval,
                    PolicyDecisionEffect::RequireApproval,
                    "High-risk write requires human approval before execution.".to_string(),
                    None,
                ),
            );
        }
    }

    // Step 5: the caller's rules, deny overriding whatever their order.
    let mut sorted_rules: Vec<&PolicyRule> = rules
        .iter()
        .filter(|rule| rule.enabled != Some(false))
        .collect();
    sorted_rules.sort_by(|a, b| {
        let (a_priority, b_priority) = (a.priority.unwrap_or(1000.0), b.priority.unwrap_or(1000.0));
        a_priority
            .total_cmp(&b_priority)
            .then_with(|| a.id.cmp(&b.id))
    });
    for rule in sorted_rules {
        let Some(scope) = rule.scope.as_ref() else {
            continue;
        };
        if !matches_rule_scope(
            request,
            &target,
            weighing.effective_risk_tier,
            &normalized_file_paths,
            scope,
        ) {
            continue;
        }
        if rule.exempt_reliability_fixes == Some(true)
            && is_reliability_fix
            && rule.effect != PolicyDecisionEffect::Allow
        {
            let label = rule
                .name
                .as_deref()
                .filter(|name| !name.is_empty())
                .unwrap_or(&rule.id);
            weighing.note(PolicyDecisionReason {
                code: PolicyDecisionReasonCode::ReliabilityFixExemptedFromFreeze,
                effect: PolicyDecisionEffect::Allow,
                message: format!("Reliability fix exempted from policy rule \"{label}\"."),
                rule_id: Some(rule.id.clone()),
                details: None,
            });
            continue;
        }
        weighing.matched_rule_ids.push(rule.id.clone());
        if rule.effect == PolicyDecisionEffect::Deny {
            weighing.effective_risk_tier = PolicyRiskTier::Denied;
        }
        weighing.apply(
            rule.effect,
            PolicyDecisionReason {
                code: rule
                    .reason_code
                    .unwrap_or_else(|| default_reason_code_for_effect(rule.effect)),
                effect: rule.effect,
                message: rule
                    .reason
                    .clone()
                    .filter(|reason| !reason.is_empty())
                    .unwrap_or_else(|| default_rule_message(rule)),
                rule_id: Some(rule.id.clone()),
                details: None,
            },
        );
    }

    // Step 6: the approvals given, counted.
    decide(request, safety, weighing, evaluated_at)
}

/// Step 2: protected branches, sensitive paths, protected namespaces and environments.
fn apply_safety_invariants(
    weighing: &mut Weighing,
    safety: &PolicySafetyConfig,
    target: &PolicyTarget,
    normalized_file_paths: &[String],
    two_person_for_high_risk: bool,
) {
    // 2a. A protected or default branch is never written directly.
    if let Some(branch_name) = target
        .branch_name
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        let is_default_branch = target
            .default_branch_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .is_some_and(|default| {
                branch_name.trim().to_lowercase() == default.trim().to_lowercase()
            });
        let matches_protected = match &safety.protected_branches {
            Some(patterns) => match_any_policy_glob(patterns, Some(branch_name)),
            None => match_any_policy_glob(DEFAULT_PROTECTED_BRANCH_PATTERNS, Some(branch_name)),
        };
        if target.is_branch_protected == Some(true) || is_default_branch || matches_protected {
            weighing.effective_risk_tier = PolicyRiskTier::Denied;
            let default_branch = target
                .default_branch_name
                .as_deref()
                .filter(|name| !name.is_empty());
            weighing.apply(
                PolicyDecisionEffect::Deny,
                reason(
                    PolicyDecisionReasonCode::ProtectedBranch,
                    PolicyDecisionEffect::Deny,
                    format!(
                        "Direct writes to protected branch \"{branch_name}\" are denied by policy."
                    ),
                    Some(present(vec![
                        ("branchName", Some(json!(branch_name))),
                        ("defaultBranchName", default_branch.map(|name| json!(name))),
                    ])),
                ),
            );
        }
    }

    // 2b. Sensitive paths: CI workflows, Terraform, secrets, keys.
    if !normalized_file_paths.is_empty() {
        let matched: Vec<&String> = normalized_file_paths
            .iter()
            .filter(|path| match &safety.sensitive_paths {
                Some(patterns) => match_any_policy_glob(patterns, Some(path)),
                None => match_any_policy_glob(DEFAULT_SENSITIVE_PATH_PATTERNS, Some(path)),
            })
            .collect();
        if !matched.is_empty() {
            weighing.effective_risk_tier =
                higher_risk_tier(weighing.effective_risk_tier, PolicyRiskTier::HighRiskWrite);
            let effect = safety
                .sensitive_path_effect
                .unwrap_or(PolicyDecisionEffect::RequireTwoPersonApproval);
            let shown: Vec<&str> = matched.iter().take(3).map(|path| path.as_str()).collect();
            weighing.apply(
                effect,
                reason(
                    PolicyDecisionReasonCode::SensitivePath,
                    effect,
                    format!(
                        "Changes touching sensitive paths ({}) require elevated policy approval.",
                        shown.join(", ")
                    ),
                    Some(json!({ "matchedPaths": matched })),
                ),
            );
        }
    }

    // 2c. Protected namespaces.
    if let Some(namespace) = target.namespace.as_deref().filter(|name| !name.is_empty()) {
        let is_protected = match &safety.protected_namespaces {
            Some(patterns) => match_any_policy_glob(patterns, Some(namespace)),
            None => match_any_policy_glob(DEFAULT_PROTECTED_NAMESPACE_PATTERNS, Some(namespace)),
        };
        if is_protected {
            let is_control_plane =
                match_any_policy_glob(DEFAULT_CONTROL_PLANE_NAMESPACES, Some(namespace));
            if is_control_plane {
                weighing.effective_risk_tier =
                    higher_risk_tier(weighing.effective_risk_tier, PolicyRiskTier::HighRiskWrite);
            }
            let effect = safety.protected_namespace_effect.unwrap_or(
                if is_control_plane
                    || weighing.effective_risk_tier == PolicyRiskTier::HighRiskWrite
                    || two_person_for_high_risk
                {
                    PolicyDecisionEffect::RequireTwoPersonApproval
                } else {
                    PolicyDecisionEffect::RequireApproval
                },
            );
            weighing.apply(
                effect,
                reason(
                    PolicyDecisionReasonCode::ProtectedNamespace,
                    effect,
                    format!(
                        "Mutating actions in protected namespace \"{namespace}\" require {} approval.",
                        approval_words(effect)
                    ),
                    Some(json!({ "namespace": namespace, "isControlPlane": is_control_plane })),
                ),
            );
        }
    }

    // 2d. Protected environments.
    if let Some(environment) = target
        .environment
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        let is_protected = match &safety.protected_environments {
            Some(patterns) => match_any_policy_glob(patterns, Some(environment)),
            None => {
                match_any_policy_glob(DEFAULT_PROTECTED_ENVIRONMENT_PATTERNS, Some(environment))
            }
        };
        if is_protected {
            let effect = safety.protected_environment_effect.unwrap_or(
                if weighing.effective_risk_tier == PolicyRiskTier::HighRiskWrite
                    || two_person_for_high_risk
                {
                    PolicyDecisionEffect::RequireTwoPersonApproval
                } else {
                    PolicyDecisionEffect::RequireApproval
                },
            );
            weighing.apply(
                effect,
                reason(
                    PolicyDecisionReasonCode::ProtectedEnvironment,
                    effect,
                    format!(
                        "Mutating actions targeting protected environment \"{environment}\" require {} approval.",
                        approval_words(effect)
                    ),
                    Some(json!({ "environment": environment })),
                ),
            );
        }
    }
}

/// Step 3: freeze windows, critical incidents and the SLO error budget.
#[allow(clippy::too_many_arguments)]
fn apply_freezes(
    weighing: &mut Weighing,
    context: &PolicyEvaluationContext,
    safety: &PolicySafetyConfig,
    request: &PolicyEvaluationRequest,
    target: &PolicyTarget,
    freeze_windows: &[PolicyChangeFreezeWindow],
    evaluated_at: DateTime<Utc>,
    is_reliability_fix: bool,
) {
    let default_exempt_reliability = safety.exempt_reliability_fixes_during_freeze != Some(false);

    // 3a. Freeze windows in force.
    for window in freeze_windows {
        if !window_applies_to_request(window, request, target, evaluated_at) {
            continue;
        }
        let window_exempts = window
            .exempt_reliability_fixes
            .unwrap_or(default_exempt_reliability);
        if is_reliability_fix && window_exempts {
            weighing.note(reason(
                PolicyDecisionReasonCode::ReliabilityFixExemptedFromFreeze,
                PolicyDecisionEffect::Allow,
                format!(
                    "Reliability fix exempted from active change-freeze window \"{}\".",
                    window.name
                ),
                Some(json!({ "windowId": window.id, "windowName": window.name })),
            ));
            continue;
        }
        let effect = window.effect.unwrap_or(PolicyDecisionEffect::Deny);
        weighing.apply(
            effect,
            reason(
                PolicyDecisionReasonCode::ChangeFreezeActive,
                effect,
                format!(
                    "Action blocked by active change-freeze window \"{}\".",
                    window.name
                ),
                Some(present(vec![
                    ("windowId", Some(json!(window.id))),
                    ("windowName", Some(json!(window.name))),
                    ("startsAt", Some(json!(iso(window.starts_at)))),
                    ("endsAt", Some(json!(iso(window.ends_at)))),
                    ("source", window.source.map(|source| json!(source.as_str()))),
                ])),
            ),
        );
    }

    // 3b. An open critical incident, on the target's service when both name one.
    let incidents: &[PolicyActiveIncident] =
        context.active_incidents.as_deref().unwrap_or_default();
    if safety.enforce_active_incident_freeze != Some(false) && !incidents.is_empty() {
        let target_service = target_service(target);
        let critical: Vec<&PolicyActiveIncident> = incidents
            .iter()
            .filter(|incident| incident.is_critical != Some(false))
            .filter(|incident| {
                match (
                    incident.service_ids.as_ref().filter(|ids| !ids.is_empty()),
                    target_service.as_ref(),
                ) {
                    (Some(service_ids), Some(target_service)) => service_ids
                        .iter()
                        .any(|id| id.trim().to_lowercase() == *target_service),
                    _ => true,
                }
            })
            .collect();
        if let Some(first) = critical.first() {
            let incident_ids: Vec<&str> = critical
                .iter()
                .map(|incident| incident.id.as_str())
                .collect();
            if is_reliability_fix && default_exempt_reliability {
                weighing.note(reason(
                    PolicyDecisionReasonCode::ReliabilityFixExemptedFromFreeze,
                    PolicyDecisionEffect::Allow,
                    "Reliability fix exempted from active critical incident freeze.".to_string(),
                    Some(json!({ "incidentIds": incident_ids })),
                ));
            } else {
                let effect = safety
                    .active_incident_freeze_effect
                    .unwrap_or(PolicyDecisionEffect::Deny);
                let name = first
                    .title
                    .as_deref()
                    .filter(|title| !title.is_empty())
                    .unwrap_or(&first.id);
                weighing.apply(
                    effect,
                    reason(
                        PolicyDecisionReasonCode::ActiveIncidentFreeze,
                        effect,
                        format!("Action blocked during active critical incident freeze ({name})."),
                        Some(json!({ "incidentIds": incident_ids })),
                    ),
                );
            }
        }
    }

    // 3c. The SLO error budget.
    let Some(budget) = context
        .error_budget_freeze
        .as_ref()
        .filter(|budget| budget.is_frozen)
    else {
        return;
    };
    let target_service_ids: Vec<String> = target
        .service_id
        .iter()
        .chain(target.service_ids.iter().flatten())
        .map(|id| id.trim().to_lowercase())
        .filter(|id| !id.is_empty())
        .collect();
    let budget_service = budget.service_id.as_deref().filter(|id| !id.is_empty());
    let matches_service = budget_service.is_none_or(|service| {
        target_service_ids.is_empty() || target_service_ids.contains(&service.trim().to_lowercase())
    });
    if !matches_service {
        return;
    }
    let budget_exempts = budget
        .exempt_reliability_fixes
        .unwrap_or(default_exempt_reliability);
    let exempted_reason = budget
        .request_exempted_reason
        .as_deref()
        .filter(|reason| !reason.is_empty());
    let is_exempt = is_reliability_fix
        || request.category == Some(PolicyActionCategory::SecurityFix)
        || exempted_reason.is_some();
    let text = |value: &Option<String>| {
        value
            .as_deref()
            .filter(|value| !value.is_empty())
            .map(|value| json!(value))
    };
    let tightening = budget.tightening_mode.map(|mode| json!(mode.as_str()));
    if is_exempt && budget_exempts {
        weighing.note(reason(
            PolicyDecisionReasonCode::ReliabilityFixExemptedFromFreeze,
            PolicyDecisionEffect::Allow,
            match exempted_reason {
                Some(why) => {
                    format!("Reliability/fix change exempted from SLO error-budget policy ({why}).")
                }
                None => "Reliability fix exempted from SLO error-budget freeze.".to_string(),
            },
            Some(present(vec![
                ("sloId", text(&budget.slo_id)),
                ("sloName", text(&budget.slo_name)),
                ("activeTierName", text(&budget.active_tier_name)),
                ("tighteningMode", tightening),
            ])),
        ));
        return;
    }
    let effect = budget.effect.unwrap_or(PolicyDecisionEffect::Deny);
    let message = budget
        .reason
        .clone()
        .filter(|reason| !reason.is_empty())
        .unwrap_or_else(
            || match budget.slo_name.as_deref().filter(|name| !name.is_empty()) {
                Some(name) => format!("Action blocked by exhausted SLO error budget ({name})."),
                None => "Action blocked by exhausted SLO error budget.".to_string(),
            },
        );
    weighing.apply(
        effect,
        reason(
            PolicyDecisionReasonCode::ErrorBudgetFreeze,
            effect,
            message,
            Some(present(vec![
                ("sloId", text(&budget.slo_id)),
                ("sloName", text(&budget.slo_name)),
                ("serviceId", text(&budget.service_id)),
                ("activeTierName", text(&budget.active_tier_name)),
                (
                    "highestBurnRate",
                    budget.highest_burn_rate.map(|rate| json!(rate)),
                ),
                (
                    "deploymentsAllowed",
                    budget.deployments_allowed.map(|allowed| json!(allowed)),
                ),
                ("tighteningMode", tightening),
            ])),
        ),
    );
}

/// Step 6: the approvals counted, and the decision.
fn decide(
    request: &PolicyEvaluationRequest,
    safety: &PolicySafetyConfig,
    mut weighing: Weighing,
    evaluated_at: String,
) -> PolicyEvaluationDecision {
    let effect = weighing.effect;
    let required_approvals: u32 = match effect {
        PolicyDecisionEffect::RequireTwoPersonApproval => 2,
        PolicyDecisionEffect::RequireApproval => 1,
        PolicyDecisionEffect::Allow | PolicyDecisionEffect::Deny => 0,
    };
    let requester_user_id = request
        .actor_user_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_lowercase);
    let (distinct_approvers, had_duplicates) =
        normalize_user_ids(request.approved_by_user_ids.as_deref());
    let require_distinct_approvers = required_approvals >= 2;
    let disallow_requester_self_approval = safety
        .disallow_requester_self_approval
        .unwrap_or(required_approvals >= 2);
    let is_requester = |approver: &String| {
        disallow_requester_self_approval && requester_user_id.as_ref() == Some(approver)
    };
    let eligible: Vec<String> = distinct_approvers
        .iter()
        .filter(|approver| !is_requester(approver))
        .cloned()
        .collect();
    let requester_self_approved = distinct_approvers.iter().any(is_requester);
    let is_approval_effect = matches!(
        effect,
        PolicyDecisionEffect::RequireApproval | PolicyDecisionEffect::RequireTwoPersonApproval
    );
    let enough = eligible.len() >= required_approvals as usize;
    if is_approval_effect && !enough {
        if requester_self_approved {
            weighing.note(reason(
                PolicyDecisionReasonCode::SeparationOfDutiesViolation,
                effect,
                if required_approvals >= 2 {
                    "Separation of duties requires two distinct approvers other than the requester."
                } else {
                    "Separation of duties prohibits the requester from approving their own action."
                }
                .to_string(),
                None,
            ));
        } else if require_distinct_approvers && had_duplicates {
            weighing.note(reason(
                PolicyDecisionReasonCode::SeparationOfDutiesViolation,
                effect,
                "Two-person approval requires two distinct people; duplicate approvals from the same user do not count.".to_string(),
                None,
            ));
        }
    }
    let denied = effect == PolicyDecisionEffect::Deny;
    let is_satisfied = match effect {
        PolicyDecisionEffect::Allow => true,
        PolicyDecisionEffect::Deny => false,
        PolicyDecisionEffect::RequireApproval | PolicyDecisionEffect::RequireTwoPersonApproval => {
            enough
        }
    };
    let allowed = !denied && is_satisfied;
    let requires_approval = is_approval_effect && !is_satisfied;
    let separation_of_duties = PolicySeparationOfDuties {
        required_approvals,
        require_distinct_approvers,
        disallow_requester_self_approval,
        requester_user_id,
        approved_by_user_ids: distinct_approvers,
        satisfied_approvals: eligible.len(),
        eligible_approver_user_ids: eligible,
        is_satisfied,
    };
    if weighing.reasons.is_empty() {
        weighing.note(reason(
            PolicyDecisionReasonCode::AllowedByDefault,
            PolicyDecisionEffect::Allow,
            "Allowed by policy gateway.".to_string(),
            None,
        ));
    }
    let summary = build_summary(effect, allowed, &weighing.reasons, &separation_of_duties);
    PolicyEvaluationDecision {
        effect,
        allowed,
        denied,
        requires_approval,
        required_approvals,
        effective_risk_tier: weighing.effective_risk_tier,
        matched_rule_ids: weighing.matched_rule_ids,
        reasons: weighing.reasons,
        summary,
        separation_of_duties,
        evaluated_at,
        fail_closed: false,
    }
}

#[cfg(test)]
#[path = "evaluator_coverage_tests.rs"]
mod coverage_tests;
