//! THE SLO ERROR BUDGET A CHANGE IS HELD TO (Node's `SloBudgetPolicyCheck`).
//!
//! What the SLOs of a change's services say about shipping it now - their deploy gate
//! (`ServiceLevelObjective.deploymentsAllowed`), the error budget policy tier each is in, and
//! the burn rate rules firing on them - read for:
//!
//! - the policy gateway ([`crate::policy_gateway`]), as its error budget freeze: a frozen SLO
//!   denies a change that is not a fix; a critical burn (14.4x or more, or a firing burn rate rule
//!   that declares incidents or is set at 14.4x or more) asks two people to approve it; an
//!   elevated burn (6x or more, any firing burn rate rule, 2x or more on an SLO at risk or in a
//!   policy tier) or a policy tier at 25% or less asks one. A reliability fix, a security fix,
//!   a revert, a hotfix and OneUptime AI's own fix branches are let through, so a team can always
//!   ship what restores the SLO ([`classify_pull_request`]);
//! - a production review of a pull request ([`crate::production_review::findings`]): a feature
//!   pull request against a frozen SLO is flagged, and a repository or pull request that opts in
//!   ([`resolve_slo_freeze_check_enforcement`]) has the review's check fail or ask for action.
//!
//! The classification and the evaluation are pure; the reads ([`check_for_services`],
//! [`SloBudgetPolicyCheck`]) are held to the project, read as OneUptime itself, and fail safe:
//! a read that fails, or a project with no SLOs on those services, freezes nothing.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::code_task::utf16_prefix;
use crate::policy_gateway::types::{
    PolicyActionCategory, PolicyDecisionEffect, PolicyErrorBudgetFreezeStatus,
    PolicyErrorBudgetTighteningMode, PolicyEvaluationRequest,
};
use crate::production_review::report::{
    ProductionReviewPullRequestClassification, ProductionReviewSloFreezeCheckEnforcement,
};
use crate::production_review::scope::ProductionReviewScope;

/// The burn rate at which an SLO at risk, or in a policy tier, burns at an elevated rate (Google
/// SRE's multi-window thresholds, `SLO_ELEVATED_BURN_RATE_THRESHOLD`).
pub const SLO_ELEVATED_BURN_RATE_THRESHOLD: f64 = 2.0;
/// The burn rate at which any SLO burns at an elevated rate (`SLO_HIGH_BURN_RATE_THRESHOLD`).
pub const SLO_HIGH_BURN_RATE_THRESHOLD: f64 = 6.0;
/// The burn rate at which an SLO burns at a critical rate (`SLO_CRITICAL_BURN_RATE_THRESHOLD`).
pub const SLO_CRITICAL_BURN_RATE_THRESHOLD: f64 = 14.4;
/// A policy tier at this share of the error budget or less tightens what may change
/// (`SLO_CAUTION_TIER_TIGHTENING_THRESHOLD_PERCENTAGE`).
pub const SLO_CAUTION_TIER_TIGHTENING_THRESHOLD_PERCENTAGE: f64 = 25.0;

/// How much a check reads and scans (`SLO_BUDGET_CHECK_LIMITS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SloBudgetCheckLimits {
    /// The services one check reads the SLOs of.
    pub max_services: usize,
    /// The monitors of those services whose SLOs are read.
    pub max_monitors: i64,
    /// The SLOs read.
    pub max_slos: usize,
    /// Their policy tiers, and their burn rate rules.
    pub max_tiers: i64,
    pub max_burn_rate_rules: i64,
    /// The longest title and branch name read.
    pub max_title_length: usize,
    /// The part of a pull request's body scanned.
    pub max_body_scan_length: usize,
    /// The labels read.
    pub max_label_count: usize,
}

/// Node's limits.
pub const SLO_BUDGET_CHECK_LIMITS: SloBudgetCheckLimits = SloBudgetCheckLimits {
    max_services: 50,
    max_monitors: 200,
    max_slos: 100,
    max_tiers: 500,
    max_burn_rate_rules: 500,
    max_title_length: 500,
    max_body_scan_length: 10_000,
    max_label_count: 100,
};

/// An SLO's status, as its row keeps it (`SloStatus`).
const SLO_STATUS_AT_RISK: &str = "At Risk";
const SLO_STATUS_BUDGET_EXHAUSTED: &str = "Budget Exhausted";
/// The statuses of an SLO nothing measured (`SLO_UNMEASURED_STATUSES`): no burn rate rule of
/// one fires.
const SLO_UNMEASURED_STATUSES: [&str; 3] = ["Waiting", "Misconfigured", "Paused"];

const REVERT_LABELS: [&str; 2] = ["revert", "rollback"];

const SECURITY_LABELS: [&str; 5] = ["security", "security-fix", "secfix", "cve", "vulnerability"];

const RELIABILITY_FIX_LABELS: [&str; 27] = [
    "fix",
    "bug",
    "bugfix",
    "bug-fix",
    "hotfix",
    "hot-fix",
    "reliability",
    "reliability-fix",
    "slo",
    "slo-fix",
    "error-budget",
    "incident",
    "incident-fix",
    "exception",
    "exception-fix",
    "outage",
    "sev0",
    "sev1",
    "sev-0",
    "sev-1",
    "p0",
    "p1",
    "emergency",
    "urgent-fix",
    "oneuptime-fix",
    "deploy-freeze-exempt",
    "freeze-exempt",
];

const REVERT_BRANCH_PREFIXES: [&str; 12] = [
    "revert/",
    "revert-",
    "revert_",
    "rollback/",
    "rollback-",
    "rollback_",
    "oneuptime-revert-",
    "oneuptime-revert/",
    "oneuptime/revert-",
    "oneuptime/revert/",
    "oneuptime-ai/revert-",
    "oneuptime-ai/revert/",
];

const SECURITY_BRANCH_PREFIXES: [&str; 8] = [
    "security/",
    "security-",
    "secfix/",
    "secfix-",
    "oneuptime-security-",
    "oneuptime-security/",
    "oneuptime-ai/security-",
    "oneuptime-ai/security/",
];

const RELIABILITY_BRANCH_PREFIXES: [&str; 45] = [
    "oneuptime/",
    "oneuptime-fix-",
    "oneuptime-fix/",
    "oneuptime-hotfix-",
    "oneuptime-hotfix/",
    "oneuptime-incident-",
    "oneuptime-incident/",
    "oneuptime-exception-",
    "oneuptime-exception/",
    "oneuptime-reliability-",
    "oneuptime-reliability/",
    "oneuptime-remediation-",
    "oneuptime-remediation/",
    "oneuptime-slo-",
    "oneuptime-slo/",
    "oneuptime-ai/fix-",
    "oneuptime-ai/fix/",
    "oneuptime-ai/hotfix-",
    "oneuptime-ai/hotfix/",
    "oneuptime-ai/incident-",
    "oneuptime-ai/incident/",
    "oneuptime-ai/exception-",
    "oneuptime-ai/exception/",
    "oneuptime-ai/reliability-",
    "oneuptime-ai/reliability/",
    "fix/",
    "fix-",
    "fix_",
    "bugfix/",
    "bugfix-",
    "bugfix_",
    "hotfix/",
    "hotfix-",
    "hotfix_",
    "reliability/",
    "reliability-",
    "incident/",
    "incident-",
    "exception/",
    "exception-",
    "outage/",
    "outage-",
    "slo-fix/",
    "slo-fix-",
    "slo/",
];

const REVERT_TITLE_PREFIXES: [&str; 10] = [
    "revert \"",
    "revert '",
    "revert:",
    "revert(",
    "revert ",
    "[revert]",
    "rollback:",
    "rollback(",
    "rollback ",
    "[rollback]",
];

const SECURITY_TITLE_PREFIXES: [&str; 6] = [
    "security:",
    "security(",
    "security!:",
    "sec:",
    "sec(",
    "[security]",
];

const RELIABILITY_TITLE_PREFIXES: [&str; 31] = [
    "fix:",
    "fix(",
    "fix!:",
    "fix ",
    "hotfix:",
    "hotfix(",
    "hotfix!:",
    "hotfix ",
    "bugfix:",
    "bugfix(",
    "bugfix ",
    "reliability:",
    "reliability(",
    "reliability ",
    "incident:",
    "incident(",
    "exception:",
    "exception(",
    "slo:",
    "slo(",
    "[fix]",
    "[hotfix]",
    "[bugfix]",
    "[reliability]",
    "[incident]",
    "[exception]",
    "[outage]",
    "[sev0]",
    "[sev1]",
    "[p0]",
    "[p1]",
];

const RELIABILITY_TITLE_PHRASES: [&str; 11] = [
    "incident fix",
    "fix incident",
    "exception fix",
    "fix exception",
    "crash fix",
    "outage fix",
    "reliability fix",
    "reliability improvement",
    "error budget",
    "slo fix",
    "security fix",
];

const ENFORCE_FREEZE_FAILURE_LABELS: [&str; 6] = [
    "enforce-slo-freeze:failure",
    "oneuptime:enforce-slo-freeze:failure",
    "slo-deploy-freeze:failure",
    "slo-freeze-enforce:failure",
    "enforce-slo-freeze-failure",
    "slo-deploy-freeze-failure",
];

const ENFORCE_FREEZE_ACTION_REQUIRED_LABELS: [&str; 8] = [
    "enforce-slo-freeze",
    "enforce-slo-freeze:action_required",
    "oneuptime:enforce-slo-freeze",
    "oneuptime:enforce-slo-freeze:action_required",
    "slo-deploy-freeze",
    "slo-deploy-freeze:action_required",
    "slo-freeze-enforce",
    "require-slo-budget",
];

/// JavaScript's `String.prototype.trim`.
fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// An id as ids are compared: trimmed and lower-cased; none when empty (`normalizeId`).
fn normalize_id(value: Option<&str>) -> Option<String> {
    let trimmed = js_trim(value?).to_lowercase();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// A finite number, else none (`readFiniteNumber`).
fn finite(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite())
}

/// `ObjectID.isValidUUID`: an 8-4-4-4-12 UUID in either case.
fn is_valid_uuid(text: &str) -> bool {
    text.len() == 36 && Uuid::parse_str(text).is_ok()
}

/// JavaScript's `Math.round`: half up.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// `Math.round(value * 100) / 100`.
pub fn round_to_hundredths(value: f64) -> f64 {
    js_round(value * 100.0) / 100.0
}

/// Whether `character` ends a word: anything but an ASCII letter, a digit or `_`
/// (`isWordBoundaryChar`); the start and the end of the text too.
fn is_word_boundary(character: Option<char>) -> bool {
    !character.is_some_and(|character| character.is_ascii_alphanumeric() || character == '_')
}

/// Whether `haystack` holds `word` as a whole word (`containsWholeWord`).
fn contains_whole_word(haystack: &str, word: &str) -> bool {
    if haystack.is_empty() || word.is_empty() {
        return false;
    }
    let mut from = 0;
    while let Some(found) = haystack.get(from..).and_then(|rest| rest.find(word)) {
        let index = from + found;
        let before = haystack
            .get(..index)
            .and_then(|text| text.chars().next_back());
        let after = haystack
            .get(index + word.len()..)
            .and_then(|text| text.chars().next());
        if is_word_boundary(before) && is_word_boundary(after) {
            return true;
        }
        from = index
            + haystack
                .get(index..)
                .and_then(|text| text.chars().next())
                .map_or(1, char::len_utf8);
    }
    false
}

/// A label's words: split at `:`, `/`, spaces and tabs (`splitLabelTokens`).
fn split_label_tokens(normalized_label: &str) -> impl Iterator<Item = &str> {
    normalized_label
        .split([':', '/', ' ', '\t'])
        .filter(|token| !token.is_empty())
}

/// Whether a lower-cased title starts as a feature's conventional commit does
/// (`hasFeatureConventionalPrefix`).
fn has_feature_conventional_prefix(normalized_title: &str) -> bool {
    ["feat:", "feat(", "feat!:", "feature:", "feature("]
        .iter()
        .any(|prefix| normalized_title.starts_with(prefix))
}

/// What a pull request says of itself (`PullRequestClassificationInput`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PullRequestClassificationInput<'a> {
    pub title: Option<&'a str>,
    pub branch_name: Option<&'a str>,
    pub labels: &'a [String],
    pub body: Option<&'a str>,
    /// The policy gateway's category of the change.
    pub category: Option<PolicyActionCategory>,
    /// The change says it is a reliability fix.
    pub is_reliability_fix: Option<bool>,
}

/// Whether a pull request is a fix a deploy freeze lets through, and why
/// (`PullRequestClassificationResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestClassificationResult {
    pub is_reliability_or_fix: bool,
    pub classification: ProductionReviewPullRequestClassification,
    /// Why, in words; none for a feature or standard change.
    pub reason: Option<String>,
    /// What said so (`label:hotfix`, `branch:fix/`, `title:fix:`).
    pub matched_signal: Option<String>,
}

/// A fix a freeze lets through, for `reason`, as `signal` says.
fn exempt(
    classification: ProductionReviewPullRequestClassification,
    reason: impl Into<String>,
    signal: impl Into<String>,
) -> PullRequestClassificationResult {
    PullRequestClassificationResult {
        is_reliability_or_fix: true,
        classification,
        reason: Some(reason.into()),
        matched_signal: Some(signal.into()),
    }
}

/// What kind of fix a label (or a label's word) names, when it names one.
fn label_classification(label: &str) -> Option<ProductionReviewPullRequestClassification> {
    if REVERT_LABELS.contains(&label) {
        Some(ProductionReviewPullRequestClassification::Revert)
    } else if SECURITY_LABELS.contains(&label) {
        Some(ProductionReviewPullRequestClassification::SecurityFix)
    } else if RELIABILITY_FIX_LABELS.contains(&label) {
        Some(ProductionReviewPullRequestClassification::ReliabilityFix)
    } else {
        None
    }
}

/// Whether a pull request is a reliability fix, a hotfix, a security fix, a revert or one of
/// OneUptime AI's fix branches - which a deploy freeze lets through - or a feature or standard
/// change, which it holds (`classifyPullRequest`). Read from, in order: the change's own flag
/// and category, its labels, its branch, its title, and a `oneuptime:deploy-freeze-exempt`
/// directive in its body. A `feat:` title is never taken for a fix by the words in it.
pub fn classify_pull_request(
    input: &PullRequestClassificationInput<'_>,
) -> PullRequestClassificationResult {
    use ProductionReviewPullRequestClassification::{
        FeatureOrStandard, ReliabilityFix, Revert, SecurityFix,
    };
    if input.is_reliability_fix == Some(true) {
        return exempt(
            ReliabilityFix,
            "explicitly marked as a reliability fix",
            "isReliabilityFix",
        );
    }
    if input.category == Some(PolicyActionCategory::ReliabilityFix) {
        return exempt(
            ReliabilityFix,
            "categorized as a reliability fix",
            "category:ReliabilityFix",
        );
    }
    if input.category == Some(PolicyActionCategory::SecurityFix) {
        return exempt(
            SecurityFix,
            "categorized as a security fix",
            "category:SecurityFix",
        );
    }

    // 1. Labels, the strongest signal after the change's own flags.
    for raw_label in input
        .labels
        .iter()
        .take(SLO_BUDGET_CHECK_LIMITS.max_label_count)
    {
        let label = js_trim(raw_label);
        let normalized = label.to_lowercase();
        if normalized.is_empty() {
            continue;
        }
        let classification = label_classification(&normalized)
            .or_else(|| split_label_tokens(&normalized).find_map(label_classification));
        if let Some(classification) = classification {
            return exempt(
                classification,
                format!("labeled \"{label}\""),
                format!("label:{normalized}"),
            );
        }
    }

    // 2. The branch: OneUptime AI's fix and revert branches, and the conventional prefixes.
    let raw_branch = input.branch_name.map_or("", |branch| {
        utf16_prefix(js_trim(branch), SLO_BUDGET_CHECK_LIMITS.max_title_length)
    });
    let branch = raw_branch.to_lowercase();
    if !branch.is_empty() {
        let is_bare_revert = matches!(branch.as_str(), "revert" | "rollback" | "oneuptime-revert");
        if let Some(prefix) = REVERT_BRANCH_PREFIXES
            .iter()
            .find(|prefix| branch.starts_with(*prefix) || is_bare_revert)
        {
            return exempt(
                Revert,
                format!("branch \"{raw_branch}\" is a revert/rollback branch"),
                format!("branch:{prefix}"),
            );
        }
        if let Some(prefix) = SECURITY_BRANCH_PREFIXES
            .iter()
            .find(|prefix| branch.starts_with(*prefix))
        {
            return exempt(
                SecurityFix,
                format!("branch \"{raw_branch}\" is a security fix branch"),
                format!("branch:{prefix}"),
            );
        }
        let is_bare_fix = matches!(branch.as_str(), "fix" | "hotfix" | "bugfix");
        if let Some(prefix) = RELIABILITY_BRANCH_PREFIXES
            .iter()
            .find(|prefix| branch.starts_with(*prefix) || is_bare_fix)
        {
            let reason = if *prefix == "oneuptime/" {
                format!("branch \"{raw_branch}\" is a OneUptime AI fix branch")
            } else {
                format!("branch \"{raw_branch}\" is a reliability/fix branch")
            };
            return exempt(ReliabilityFix, reason, format!("branch:{prefix}"));
        }
    }

    // 3. The title.
    let raw_title = input.title.map_or("", |title| {
        utf16_prefix(js_trim(title), SLO_BUDGET_CHECK_LIMITS.max_title_length)
    });
    let title = raw_title.to_lowercase();
    if !title.is_empty() {
        if let Some(prefix) = REVERT_TITLE_PREFIXES
            .iter()
            .find(|prefix| title.starts_with(*prefix))
        {
            return exempt(
                Revert,
                "pull request title indicates a revert/rollback",
                format!("title:{}", prefix.trim()),
            );
        }
        if let Some(prefix) = SECURITY_TITLE_PREFIXES
            .iter()
            .find(|prefix| title.starts_with(*prefix))
        {
            return exempt(
                SecurityFix,
                "pull request title indicates a security fix",
                format!("title:{}", prefix.trim()),
            );
        }
        if let Some(prefix) = RELIABILITY_TITLE_PREFIXES
            .iter()
            .find(|prefix| title.starts_with(*prefix))
        {
            return exempt(
                ReliabilityFix,
                "pull request title indicates a reliability or bug fix",
                format!("title:{}", prefix.trim()),
            );
        }
        if !has_feature_conventional_prefix(&title) {
            let matched_word = if contains_whole_word(&title, "hotfix") {
                Some("hotfix")
            } else if contains_whole_word(&title, "rollback") {
                Some("rollback")
            } else if contains_whole_word(&title, "reliability") {
                Some("reliability")
            } else {
                None
            };
            if let Some(word) = matched_word {
                return exempt(
                    if word == "rollback" {
                        Revert
                    } else {
                        ReliabilityFix
                    },
                    format!("pull request title indicates {word} work"),
                    format!("title:{word}"),
                );
            }
            if title.contains("cve-") {
                return exempt(
                    SecurityFix,
                    "pull request title references a CVE security fix",
                    "title:cve",
                );
            }
            if let Some(phrase) = RELIABILITY_TITLE_PHRASES
                .iter()
                .find(|phrase| title.contains(*phrase))
            {
                return exempt(
                    if *phrase == "security fix" {
                        SecurityFix
                    } else {
                        ReliabilityFix
                    },
                    format!("pull request title indicates \"{phrase}\""),
                    format!("title:{phrase}"),
                );
            }
        }
    }

    // 4. The body's explicit directive.
    let body = input.body.map_or_else(String::new, |body| {
        utf16_prefix(body, SLO_BUDGET_CHECK_LIMITS.max_body_scan_length).to_lowercase()
    });
    if body.contains("oneuptime:deploy-freeze-exempt") {
        return exempt(
            ReliabilityFix,
            "explicitly marked exempt via oneuptime:deploy-freeze-exempt",
            "body:oneuptime:deploy-freeze-exempt",
        );
    }

    PullRequestClassificationResult {
        is_reliability_or_fix: false,
        classification: FeatureOrStandard,
        reason: None,
        matched_signal: None,
    }
}

/// Whether a pull request is a fix a deploy freeze lets through (`isReliabilityOrFixPullRequest`).
pub fn is_reliability_or_fix_pull_request(input: &PullRequestClassificationInput<'_>) -> bool {
    classify_pull_request(input).is_reliability_or_fix
}

/// Where a repository or a pull request opts its review's check into failing on a deploy
/// freeze (`SloFreezeCheckEnforcementInput`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SloFreezeCheckEnforcementInput<'a> {
    pub repository_labels: &'a [String],
    pub pull_request_labels: &'a [String],
    pub pull_request_body: Option<&'a str>,
    /// What the review's task asks: Node's `true` is [`ProductionReviewSloFreezeCheckEnforcement::ActionRequired`].
    pub task_context_enforcement: Option<ProductionReviewSloFreezeCheckEnforcement>,
}

/// How a production review's check treats a feature pull request against a frozen SLO
/// (`resolveSloFreezeCheckEnforcement`): `none` - a neutral check and a callout - unless the
/// repository or the pull request opts in, by a label, a `oneuptime:enforce-slo-freeze`
/// directive in the body or the review's task, to `action_required` or `failure`. The strictest
/// that is asked wins.
pub fn resolve_slo_freeze_check_enforcement(
    input: &SloFreezeCheckEnforcementInput<'_>,
) -> ProductionReviewSloFreezeCheckEnforcement {
    use ProductionReviewSloFreezeCheckEnforcement::{
        ActionRequired, Failure, None as NoEnforcement,
    };
    let mut mode = NoEnforcement;
    let mut upgrade = |candidate: ProductionReviewSloFreezeCheckEnforcement| {
        if candidate == Failure {
            mode = Failure;
        } else if candidate == ActionRequired && mode == NoEnforcement {
            mode = ActionRequired;
        }
    };
    match input.task_context_enforcement {
        Some(Failure) => upgrade(Failure),
        Some(ActionRequired) => upgrade(ActionRequired),
        _ => {}
    }
    for labels in [input.repository_labels, input.pull_request_labels] {
        for raw_label in labels.iter().take(SLO_BUDGET_CHECK_LIMITS.max_label_count) {
            let normalized = js_trim(raw_label).to_lowercase();
            if normalized.is_empty() {
                continue;
            }
            if ENFORCE_FREEZE_FAILURE_LABELS.contains(&normalized.as_str()) {
                upgrade(Failure);
            } else if ENFORCE_FREEZE_ACTION_REQUIRED_LABELS.contains(&normalized.as_str()) {
                upgrade(ActionRequired);
            }
        }
    }
    if let Some(body) = input.pull_request_body.filter(|body| !body.is_empty()) {
        let body = utf16_prefix(body, SLO_BUDGET_CHECK_LIMITS.max_body_scan_length).to_lowercase();
        if body.contains("oneuptime:enforce-slo-freeze=failure")
            || body.contains("oneuptime:enforce-slo-freeze:failure")
        {
            upgrade(Failure);
        } else if body.contains("oneuptime:enforce-slo-freeze") {
            // Also `=action_required` and `:action_required`.
            upgrade(ActionRequired);
        }
    }
    mode
}

/// An SLO as the evaluation reads it (`SloErrorBudgetInput`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SloErrorBudgetInput {
    pub id: Option<String>,
    pub name: Option<String>,
    pub is_enabled: Option<bool>,
    pub is_archived: Option<bool>,
    /// As its row keeps it ("At Risk").
    pub slo_status: Option<String>,
    /// Its deploy gate; unread, the policy tier it is in decides.
    pub deployments_allowed: Option<bool>,
    pub deployments_frozen_at: Option<DateTime<Utc>>,
    pub current_error_budget_policy_tier_id: Option<String>,
    pub current_error_budget_policy_tier_name: Option<String>,
    pub error_budget_remaining_percentage: Option<f64>,
    pub current_burn_rate: Option<f64>,
    /// The services it is on.
    pub service_ids: Vec<String>,
}

/// An SLO's error budget policy tier (`SloPolicyTierInput`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SloPolicyTierInput {
    pub id: Option<String>,
    pub service_level_objective_id: Option<String>,
    pub name: Option<String>,
    pub threshold_percentage: Option<f64>,
    pub what_we_do: Option<String>,
    pub freezes_deployments: Option<bool>,
    pub is_enabled: Option<bool>,
}

/// An SLO's burn rate rule (`SloBurnRateInput`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SloBurnRateInput {
    pub id: Option<String>,
    pub service_level_objective_id: Option<String>,
    pub name: Option<String>,
    pub is_enabled: Option<bool>,
    pub burn_rate_threshold: Option<f64>,
    pub current_burn_rate: Option<f64>,
    pub should_create_incident: Option<bool>,
    /// Said firing by whoever built the input; else read from when it last fired and resolved.
    pub is_firing: Option<bool>,
    pub last_alert_created_at: Option<DateTime<Utc>>,
    pub last_alert_resolved_at: Option<DateTime<Utc>>,
    pub last_incident_created_at: Option<DateTime<Utc>>,
    pub last_incident_resolved_at: Option<DateTime<Utc>>,
}

/// The thresholds an evaluation uses instead of Node's (`EvaluateSloErrorBudgetOptions`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct EvaluateSloErrorBudgetOptions {
    pub elevated_burn_rate_threshold: Option<f64>,
    pub high_burn_rate_threshold: Option<f64>,
    pub critical_burn_rate_threshold: Option<f64>,
    pub caution_tier_threshold_percentage: Option<f64>,
}

/// One SLO, as it was found (`EvaluatedSloSummary`).
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedSloSummary {
    pub slo_id: String,
    pub slo_name: String,
    pub service_ids: Vec<String>,
    pub deployments_allowed: bool,
    pub is_frozen: bool,
    pub is_burn_rate_elevated: bool,
    pub is_burn_rate_critical: bool,
    pub has_firing_burn_rate_rule: bool,
    pub policy_tier_id: Option<String>,
    pub policy_tier_name: Option<String>,
    pub policy_tier_threshold_percentage: Option<f64>,
    pub policy_tier_what_we_do: Option<String>,
    pub error_budget_remaining_percentage: Option<f64>,
    pub current_burn_rate: Option<f64>,
    pub slo_status: Option<String>,
    /// Since when it is frozen (ISO 8601), while it is.
    pub frozen_at: Option<String>,
}

/// What the SLOs say, together (`SloErrorBudgetEvaluation`).
#[derive(Debug, Clone, PartialEq)]
pub struct SloErrorBudgetEvaluation {
    pub has_configured_slos: bool,
    pub evaluated_slo_count: usize,
    pub deployments_allowed: bool,
    pub is_frozen: bool,
    pub is_burn_rate_elevated: bool,
    pub is_burn_rate_critical: bool,
    pub active_policy_tier_name: Option<String>,
    pub active_policy_tier_what_we_do: Option<String>,
    pub highest_burn_rate: Option<f64>,
    pub tightening_mode: PolicyErrorBudgetTighteningMode,
    pub recommended_effect: PolicyDecisionEffect,
    /// The frozen SLOs, the burning ones, and every one, the most severe first.
    pub frozen_slos: Vec<EvaluatedSloSummary>,
    pub burning_slos: Vec<EvaluatedSloSummary>,
    pub evaluated_slos: Vec<EvaluatedSloSummary>,
    /// The freeze the policy gateway weighs, when anything tightens.
    pub policy_error_budget_freeze: Option<PolicyErrorBudgetFreezeStatus>,
}

impl SloErrorBudgetEvaluation {
    /// No SLO: everything allowed (`buildEmptyEvaluation`).
    pub fn empty() -> Self {
        Self {
            has_configured_slos: false,
            evaluated_slo_count: 0,
            deployments_allowed: true,
            is_frozen: false,
            is_burn_rate_elevated: false,
            is_burn_rate_critical: false,
            active_policy_tier_name: None,
            active_policy_tier_what_we_do: None,
            highest_burn_rate: None,
            tightening_mode: PolicyErrorBudgetTighteningMode::None,
            recommended_effect: PolicyDecisionEffect::Allow,
            frozen_slos: Vec::new(),
            burning_slos: Vec::new(),
            evaluated_slos: Vec::new(),
            policy_error_budget_freeze: None,
        }
    }
}

impl Default for SloErrorBudgetEvaluation {
    fn default() -> Self {
        Self::empty()
    }
}

/// What a check of some services found (`SloErrorBudgetCheckResult`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SloErrorBudgetCheckResult {
    pub evaluation: SloErrorBudgetEvaluation,
    /// The services checked: the valid ids asked, each once, at most
    /// [`SloBudgetCheckLimits::max_services`].
    pub checked_service_ids: Vec<String>,
    /// Why the SLOs could not be read, when they could not: nothing is frozen then.
    pub check_error: Option<String>,
}

impl SloErrorBudgetCheckResult {
    /// Nothing found for `checked_service_ids`.
    fn empty(checked_service_ids: Vec<String>, check_error: Option<String>) -> Self {
        Self {
            evaluation: SloErrorBudgetEvaluation::empty(),
            checked_service_ids,
            check_error,
        }
    }
}

/// How a check evaluates (`SloBudgetCheckQueryOptions`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SloBudgetCheckQueryOptions {
    pub evaluation_options: EvaluateSloErrorBudgetOptions,
}

/// Whether a burn rate rule has something open: an alert, or an incident, it raised and that
/// was not resolved since (`isBurnRateRuleFiring`). A resolve at the very instant of the fire
/// counts as resolved.
fn is_burn_rate_rule_firing(rule: &SloBurnRateInput) -> bool {
    let is_open =
        |created: Option<DateTime<Utc>>, resolved: Option<DateTime<Utc>>| match (created, resolved)
        {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(created), Some(resolved)) => resolved < created,
        };
    is_open(rule.last_alert_created_at, rule.last_alert_resolved_at)
        || is_open(
            rule.last_incident_created_at,
            rule.last_incident_resolved_at,
        )
}

/// Whether a burn rate rule of `slo` fires now (`isRuleActivelyFiring`): an SLO turned off or
/// that nothing measures fires none (`canSloFireBurnRateRules`).
fn is_rule_actively_firing(slo: &SloErrorBudgetInput, rule: &SloBurnRateInput) -> bool {
    if rule.is_enabled == Some(false) || slo.is_enabled == Some(false) {
        return false;
    }
    if slo
        .slo_status
        .as_deref()
        .is_some_and(|status| SLO_UNMEASURED_STATUSES.contains(&status))
    {
        return false;
    }
    rule.is_firing == Some(true) || is_burn_rate_rule_firing(rule)
}

/// "8.2x" (`formatBurnRate`).
fn format_burn_rate(value: f64) -> String {
    format!("{}x", round_to_hundredths(value))
}

/// A policy tier's threshold when it is one a tier can have: 0 to 100
/// (`readSloPolicyTierThreshold`).
fn tier_threshold(value: Option<f64>) -> Option<f64> {
    finite(value).filter(|threshold| (0.0..=100.0).contains(threshold))
}

/// Whether two tier ids name the same tier, case aside (`isSameSloPolicyTier`).
fn is_same_tier(a: Option<&str>, b: Option<&str>) -> bool {
    match (normalize_id(a), normalize_id(b)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// The exit percentage of a tier at `threshold` (`getSloPolicyTierExitPercentage`): 2% past an
/// exhausted budget, else 5 points past its threshold.
fn tier_exit_percentage(threshold: f64) -> f64 {
    if threshold <= 0.0 {
        2.0
    } else {
        threshold + 5.0
    }
}

/// The tier an SLO is in, with Node's hysteresis (`computeSloPolicyTier`): a tier the budget is
/// at or below that is as severe as the current one, or more, at once; otherwise the current
/// tier until the budget clears its exit percentage.
fn compute_policy_tier<'a>(
    budget_remaining_percentage: f64,
    tiers: &[&'a SloPolicyTierInput],
    current_tier_id: Option<&str>,
) -> Option<&'a SloPolicyTierInput> {
    let mut sorted: Vec<(&SloPolicyTierInput, f64)> = tiers
        .iter()
        .filter_map(|tier| tier_threshold(tier.threshold_percentage).map(|at| (*tier, at)))
        .collect();
    sorted.sort_by(|(a, a_at), (b, b_at)| {
        a_at.total_cmp(b_at).then_with(|| {
            normalize_id(a.id.as_deref())
                .unwrap_or_default()
                .cmp(&normalize_id(b.id.as_deref()).unwrap_or_default())
        })
    });
    let current = sorted
        .iter()
        .find(|(tier, _)| is_same_tier(tier.id.as_deref(), current_tier_id))
        .copied();
    if !budget_remaining_percentage.is_finite() {
        return current.map(|(tier, _)| tier);
    }
    let for_budget = sorted
        .iter()
        .find(|(_, at)| budget_remaining_percentage <= *at)
        .copied();
    let Some((current, current_at)) = current else {
        return for_budget.map(|(tier, _)| tier);
    };
    if let Some((target, target_at)) = for_budget {
        if target_at <= current_at {
            return Some(target);
        }
    }
    if budget_remaining_percentage < tier_exit_percentage(current_at) {
        return Some(current);
    }
    for_budget.map(|(tier, _)| tier)
}

/// `a.localeCompare(b)` as near as an SLO's name needs: letters case aside, then a lower case
/// letter before its capital, then the code points.
fn locale_compare(a: &str, b: &str) -> Ordering {
    let folded = |text: &str| text.to_lowercase();
    folded(a)
        .cmp(&folded(b))
        .then_with(|| {
            let case = |text: &str| text.chars().map(char::is_uppercase).collect::<Vec<_>>();
            case(a).cmp(&case(b))
        })
        .then_with(|| a.cmp(b))
}

/// The more severe first: frozen, critical, the least budget left, the fastest burn, then by
/// name (`compareSloSeverity`).
fn compare_slo_severity(a: &EvaluatedSloSummary, b: &EvaluatedSloSummary) -> Ordering {
    b.is_frozen
        .cmp(&a.is_frozen)
        .then_with(|| b.is_burn_rate_critical.cmp(&a.is_burn_rate_critical))
        .then_with(|| {
            let budget = |summary: &EvaluatedSloSummary| {
                summary
                    .error_budget_remaining_percentage
                    .unwrap_or(f64::INFINITY)
            };
            budget(a).partial_cmp(&budget(b)).unwrap_or(Ordering::Equal)
        })
        .then_with(|| {
            let burn = |summary: &EvaluatedSloSummary| summary.current_burn_rate.unwrap_or(-1.0);
            burn(b).partial_cmp(&burn(a)).unwrap_or(Ordering::Equal)
        })
        .then_with(|| locale_compare(&a.slo_name, &b.slo_name))
}

/// The ids of the services `slo` is on, each once, lower-cased (`extractSloServiceIds`).
fn slo_service_ids(slo: &SloErrorBudgetInput) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for id in slo
        .service_ids
        .iter()
        .filter_map(|id| normalize_id(Some(id)))
    {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

struct SloBudgetThresholds {
    elevated_burn_rate: f64,
    high_burn_rate: f64,
    critical_burn_rate: f64,
    caution_tier: f64,
}

fn evaluate_single_slo(
    slo_id: String,
    slo: &SloErrorBudgetInput,
    slo_tiers: &[&SloPolicyTierInput],
    slo_rules: &[&SloBurnRateInput],
    thresholds: &SloBudgetThresholds,
) -> (EvaluatedSloSummary, bool) {
    let slo_name = {
        let name = js_trim(slo.name.as_deref().unwrap_or_default());
        if name.is_empty() {
            slo_id.clone()
        } else {
            name.to_string()
        }
    };
    let remaining_budget = finite(slo.error_budget_remaining_percentage);
    let current_tier_id = slo
        .current_error_budget_policy_tier_id
        .as_deref()
        .filter(|id| !id.is_empty());

    // The tier it is in: the one its row names, else the one its budget is in.
    let mut active_tier: Option<&SloPolicyTierInput> = None;
    if current_tier_id.is_some() && !slo_tiers.is_empty() {
        active_tier = slo_tiers
            .iter()
            .find(|tier| is_same_tier(tier.id.as_deref(), current_tier_id))
            .copied();
    }
    if active_tier.is_none() && !slo_tiers.is_empty() {
        if let Some(remaining) = remaining_budget {
            active_tier = compute_policy_tier(remaining, slo_tiers, current_tier_id);
        }
    }

    let stored_allowed = slo.deployments_allowed != Some(false);
    let tier_allowed = match slo.deployments_allowed {
        None => !active_tier.is_some_and(|tier| tier.freezes_deployments == Some(true)),
        Some(_) => true,
    };
    let deployments_allowed = stored_allowed && tier_allowed;
    let is_frozen = !deployments_allowed;

    let mut slo_burn_rate = finite(slo.current_burn_rate);
    let (mut has_firing_rule, mut has_critical_firing_rule) = (false, false);
    for rule in slo_rules {
        if let Some(rule_burn) = finite(rule.current_burn_rate) {
            if slo_burn_rate.is_none_or(|burn| rule_burn > burn) {
                slo_burn_rate = Some(rule_burn);
            }
        }
        if is_rule_actively_firing(slo, rule) {
            has_firing_rule = true;
            let rule_threshold = finite(rule.burn_rate_threshold);
            if rule.should_create_incident == Some(true)
                || rule_threshold
                    .is_some_and(|threshold| threshold >= thresholds.critical_burn_rate)
            {
                has_critical_firing_rule = true;
            }
        }
    }

    let active_tier_threshold =
        active_tier.and_then(|tier| tier_threshold(tier.threshold_percentage));
    let active_tier_name = active_tier
        .and_then(|tier| tier.name.as_deref())
        .filter(|name| !name.is_empty())
        .or(slo
            .current_error_budget_policy_tier_name
            .as_deref()
            .filter(|name| !name.is_empty()))
        .map(js_trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string);
    let active_tier_what_we_do = active_tier
        .and_then(|tier| tier.what_we_do.as_deref())
        .map(js_trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string);

    let status = slo.slo_status.as_deref();
    let is_exhausted = status == Some(SLO_STATUS_BUDGET_EXHAUSTED);
    let is_at_risk_or_exhausted = is_exhausted || status == Some(SLO_STATUS_AT_RISK);
    let is_burn_rate_critical = has_critical_firing_rule
        || slo_burn_rate.is_some_and(|burn| burn >= thresholds.critical_burn_rate)
        || (is_exhausted && slo_burn_rate.is_some_and(|burn| burn >= thresholds.high_burn_rate));
    let is_burn_rate_elevated = is_burn_rate_critical
        || has_firing_rule
        || slo_burn_rate.is_some_and(|burn| burn >= thresholds.high_burn_rate)
        || (slo_burn_rate.is_some_and(|burn| burn >= thresholds.elevated_burn_rate)
            && (is_at_risk_or_exhausted || active_tier_name.is_some()));
    let is_tight_tier = !is_frozen
        && (active_tier_threshold.is_some_and(|threshold| threshold <= thresholds.caution_tier)
            || is_exhausted);

    let summary = EvaluatedSloSummary {
        service_ids: slo_service_ids(slo),
        deployments_allowed,
        is_frozen,
        is_burn_rate_elevated,
        is_burn_rate_critical,
        has_firing_burn_rate_rule: has_firing_rule,
        policy_tier_id: normalize_id(
            active_tier
                .and_then(|tier| tier.id.as_deref())
                .filter(|id| !id.is_empty())
                .or(current_tier_id),
        ),
        policy_tier_name: active_tier_name,
        policy_tier_threshold_percentage: active_tier_threshold,
        policy_tier_what_we_do: active_tier_what_we_do,
        error_budget_remaining_percentage: remaining_budget,
        current_burn_rate: slo_burn_rate,
        slo_status: status
            .filter(|status| !status.is_empty())
            .map(str::to_string),
        frozen_at: slo
            .deployments_frozen_at
            .filter(|_| is_frozen)
            .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true)),
        slo_id,
        slo_name,
    };
    (summary, is_tight_tier)
}

fn build_policy_error_budget_freeze(
    primary: &EvaluatedSloSummary,
    frozen_count: usize,
    tightening_mode: PolicyErrorBudgetTighteningMode,
    recommended_effect: PolicyDecisionEffect,
    active_policy_tier_name: Option<String>,
    highest_burn_rate: Option<f64>,
    deployments_allowed: bool,
) -> PolicyErrorBudgetFreezeStatus {
    let reason = match tightening_mode {
        PolicyErrorBudgetTighteningMode::Frozen => {
            let tier = primary
                .policy_tier_name
                .as_ref()
                .map(|name| format!(" (tier \"{name}\")"))
                .unwrap_or_default();
            let extra = frozen_count - 1;
            let more = if extra > 0 {
                format!(
                    " and {extra} other frozen {}",
                    if extra == 1 { "SLO" } else { "SLOs" }
                )
            } else {
                String::new()
            };
            format!(
                "Deployments are frozen by SLO error budget policy for \"{}\"{tier}{more}.",
                primary.slo_name
            )
        }
        PolicyErrorBudgetTighteningMode::CriticalBurn => format!(
            "SLO \"{}\" is experiencing a critical error-budget burn-rate spike{}; two-person approval is required for non-fix changes.",
            primary.slo_name,
            highest_burn_rate
                .map(|burn| format!(" at {}", format_burn_rate(burn)))
                .unwrap_or_default()
        ),
        PolicyErrorBudgetTighteningMode::ElevatedBurn => format!(
            "SLO \"{}\" has an elevated error-budget burn rate{}; human approval is required for non-fix changes.",
            primary.slo_name,
            highest_burn_rate
                .map(|burn| format!(" ({} burn rate)", format_burn_rate(burn)))
                .unwrap_or_default()
        ),
        _ => format!(
            "SLO \"{}\" is in the {} error-budget policy tier; human approval is required for non-fix changes.",
            primary.slo_name,
            primary
                .policy_tier_name
                .as_ref()
                .map_or_else(|| "restricted".to_string(), |name| format!("\"{name}\""))
        ),
    };
    PolicyErrorBudgetFreezeStatus {
        is_frozen: true,
        reason: Some(reason),
        service_id: match primary.service_ids.as_slice() {
            [only] => Some(only.clone()),
            _ => None,
        },
        slo_id: Some(primary.slo_id.clone()),
        slo_name: Some(primary.slo_name.clone()),
        exempt_reliability_fixes: Some(true),
        effect: Some(recommended_effect),
        active_tier_name: active_policy_tier_name,
        highest_burn_rate,
        deployments_allowed: Some(deployments_allowed),
        tightening_mode: Some(tightening_mode),
        request_exempted_reason: None,
    }
}

/// What the SLOs, their policy tiers and their burn rate rules say about changing their
/// services now (`evaluateSloErrorBudgetState`), and the freeze the policy gateway weighs: a
/// frozen SLO denies, a critical burn asks two people, an elevated burn or a policy tier at 25%
/// or less asks one - a fix exempt from each.
pub fn evaluate_slo_error_budget_state(
    slos: &[SloErrorBudgetInput],
    tiers: &[SloPolicyTierInput],
    burn_rates: &[SloBurnRateInput],
    options: &EvaluateSloErrorBudgetOptions,
) -> SloErrorBudgetEvaluation {
    let thresholds = SloBudgetThresholds {
        elevated_burn_rate: options
            .elevated_burn_rate_threshold
            .unwrap_or(SLO_ELEVATED_BURN_RATE_THRESHOLD),
        high_burn_rate: options
            .high_burn_rate_threshold
            .unwrap_or(SLO_HIGH_BURN_RATE_THRESHOLD),
        critical_burn_rate: options
            .critical_burn_rate_threshold
            .unwrap_or(SLO_CRITICAL_BURN_RATE_THRESHOLD),
        caution_tier: options
            .caution_tier_threshold_percentage
            .unwrap_or(SLO_CAUTION_TIER_TIGHTENING_THRESHOLD_PERCENTAGE),
    };

    let mut active: Vec<(String, &SloErrorBudgetInput)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for slo in slos {
        if slo.is_enabled == Some(false) || slo.is_archived == Some(true) {
            continue;
        }
        let Some(id) = normalize_id(slo.id.as_deref()) else {
            continue;
        };
        if seen.insert(id.clone()) {
            active.push((id, slo));
        }
    }
    if active.is_empty() {
        return SloErrorBudgetEvaluation::empty();
    }

    let mut tiers_by_slo: HashMap<String, Vec<&SloPolicyTierInput>> = HashMap::new();
    for tier in tiers.iter().filter(|tier| tier.is_enabled != Some(false)) {
        if let Some(slo_id) = normalize_id(tier.service_level_objective_id.as_deref()) {
            tiers_by_slo.entry(slo_id).or_default().push(tier);
        }
    }
    let mut rules_by_slo: HashMap<String, Vec<&SloBurnRateInput>> = HashMap::new();
    for rule in burn_rates
        .iter()
        .filter(|rule| rule.is_enabled != Some(false))
    {
        if let Some(slo_id) = normalize_id(rule.service_level_objective_id.as_deref()) {
            rules_by_slo.entry(slo_id).or_default().push(rule);
        }
    }

    let mut evaluated: Vec<EvaluatedSloSummary> = Vec::new();
    let mut highest_burn_rate: Option<f64> = None;
    let (mut any_critical, mut any_elevated, mut any_tight_tier) = (false, false, false);
    for (slo_id, slo) in active {
        let slo_tiers: &[&SloPolicyTierInput] =
            tiers_by_slo.get(&slo_id).map_or(&[], Vec::as_slice);
        let slo_rules: &[&SloBurnRateInput] = rules_by_slo.get(&slo_id).map_or(&[], Vec::as_slice);
        let (summary, is_tight_tier) =
            evaluate_single_slo(slo_id, slo, slo_tiers, slo_rules, &thresholds);
        if let Some(burn) = summary.current_burn_rate {
            if highest_burn_rate.is_none_or(|highest| burn > highest) {
                highest_burn_rate = Some(burn);
            }
        }
        any_critical |= summary.is_burn_rate_critical;
        any_elevated |= summary.is_burn_rate_elevated;
        any_tight_tier |= is_tight_tier;
        evaluated.push(summary);
    }
    evaluated.sort_by(compare_slo_severity);

    let frozen_slos: Vec<EvaluatedSloSummary> = evaluated
        .iter()
        .filter(|summary| summary.is_frozen)
        .cloned()
        .collect();
    let burning_slos: Vec<EvaluatedSloSummary> = evaluated
        .iter()
        .filter(|summary| summary.is_burn_rate_elevated)
        .cloned()
        .collect();
    let deployments_allowed = frozen_slos.is_empty();
    let is_frozen = !deployments_allowed;

    let (tightening_mode, recommended_effect) = if is_frozen {
        (
            PolicyErrorBudgetTighteningMode::Frozen,
            PolicyDecisionEffect::Deny,
        )
    } else if any_critical {
        (
            PolicyErrorBudgetTighteningMode::CriticalBurn,
            PolicyDecisionEffect::RequireTwoPersonApproval,
        )
    } else if any_elevated {
        (
            PolicyErrorBudgetTighteningMode::ElevatedBurn,
            PolicyDecisionEffect::RequireApproval,
        )
    } else if any_tight_tier {
        (
            PolicyErrorBudgetTighteningMode::CautionTier,
            PolicyDecisionEffect::RequireApproval,
        )
    } else {
        (
            PolicyErrorBudgetTighteningMode::None,
            PolicyDecisionEffect::Allow,
        )
    };

    let primary = frozen_slos
        .first()
        .or(burning_slos.first())
        .or_else(|| {
            evaluated
                .iter()
                .find(|summary| summary.policy_tier_name.is_some())
        })
        .or(evaluated.first());
    let active_policy_tier_name = primary.and_then(|summary| summary.policy_tier_name.clone());
    let active_policy_tier_what_we_do =
        primary.and_then(|summary| summary.policy_tier_what_we_do.clone());

    let policy_error_budget_freeze = primary
        .filter(|_| tightening_mode != PolicyErrorBudgetTighteningMode::None)
        .map(|primary| {
            build_policy_error_budget_freeze(
                primary,
                frozen_slos.len(),
                tightening_mode,
                recommended_effect,
                active_policy_tier_name.clone(),
                highest_burn_rate,
                deployments_allowed,
            )
        });

    SloErrorBudgetEvaluation {
        has_configured_slos: true,
        evaluated_slo_count: evaluated.len(),
        deployments_allowed,
        is_frozen,
        is_burn_rate_elevated: any_elevated,
        is_burn_rate_critical: any_critical,
        active_policy_tier_name,
        active_policy_tier_what_we_do,
        highest_burn_rate,
        tightening_mode,
        recommended_effect,
        frozen_slos,
        burning_slos,
        evaluated_slos: evaluated,
        policy_error_budget_freeze,
    }
}

/// The SLOs read for a check: those on the services, and those on the services' monitors.
enum SloLink<'a> {
    Services(&'a [Uuid]),
    Monitors(&'a [Uuid]),
}

/// Reads an SLO row: its services are the ones the query names.
fn slo_of_row(row: &PgRow) -> Result<SloErrorBudgetInput, sqlx::Error> {
    let id: Uuid = row.try_get("_id")?;
    let tier_id: Option<Uuid> = row.try_get("currentErrorBudgetPolicyTierId")?;
    let service_ids: Vec<Uuid> = row.try_get("serviceIds")?;
    Ok(SloErrorBudgetInput {
        id: Some(id.to_string()),
        name: row.try_get("name")?,
        is_enabled: row.try_get("isEnabled")?,
        is_archived: row.try_get("isArchived")?,
        slo_status: row.try_get("sloStatus")?,
        deployments_allowed: row.try_get("deploymentsAllowed")?,
        deployments_frozen_at: row.try_get("deploymentsFrozenAt")?,
        current_error_budget_policy_tier_id: tier_id.map(|id| id.to_string()),
        current_error_budget_policy_tier_name: row.try_get("currentErrorBudgetPolicyTierName")?,
        error_budget_remaining_percentage: row.try_get("errorBudgetRemainingPercentage")?,
        current_burn_rate: row.try_get("currentBurnRate")?,
        service_ids: service_ids.iter().map(Uuid::to_string).collect(),
    })
}

/// The enabled, unarchived SLOs of `project_id` on any of the services or monitors, by name - at
/// most [`SloBudgetCheckLimits::max_slos`] - each with its services: the ones asked, for those
/// read by service (Node read them through the same join), and every one for those read by
/// monitor.
async fn read_slos(
    pool: &PgPool,
    project_id: Uuid,
    link: SloLink<'_>,
) -> Result<Vec<SloErrorBudgetInput>, sqlx::Error> {
    let (sql, ids) = match link {
        SloLink::Services(ids) => (
            r#"SELECT s."_id", s."name", s."isEnabled", s."isArchived", s."sloStatus",
                      s."deploymentsAllowed", s."deploymentsFrozenAt",
                      s."currentErrorBudgetPolicyTierId", s."currentErrorBudgetPolicyTierName",
                      s."errorBudgetRemainingPercentage"::float8 AS "errorBudgetRemainingPercentage",
                      s."currentBurnRate"::float8 AS "currentBurnRate",
                      ARRAY(SELECT j."serviceId" FROM "ServiceLevelObjectiveService" j
                            JOIN "Service" sv ON sv."_id" = j."serviceId" AND sv."deletedAt" IS NULL
                            WHERE j."serviceLevelObjectiveId" = s."_id" AND j."serviceId" = ANY($2)
                            ORDER BY sv."name", sv."_id") AS "serviceIds"
               FROM "ServiceLevelObjective" s
               WHERE s."projectId" = $1 AND s."isEnabled" = true AND s."isArchived" = false
                 AND s."deletedAt" IS NULL
                 AND EXISTS (SELECT 1 FROM "ServiceLevelObjectiveService" j
                             JOIN "Service" sv ON sv."_id" = j."serviceId" AND sv."deletedAt" IS NULL
                             WHERE j."serviceLevelObjectiveId" = s."_id" AND j."serviceId" = ANY($2))
               ORDER BY s."name" ASC, s."_id" ASC
               LIMIT $3"#,
            ids,
        ),
        SloLink::Monitors(ids) => (
            r#"SELECT s."_id", s."name", s."isEnabled", s."isArchived", s."sloStatus",
                      s."deploymentsAllowed", s."deploymentsFrozenAt",
                      s."currentErrorBudgetPolicyTierId", s."currentErrorBudgetPolicyTierName",
                      s."errorBudgetRemainingPercentage"::float8 AS "errorBudgetRemainingPercentage",
                      s."currentBurnRate"::float8 AS "currentBurnRate",
                      ARRAY(SELECT j."serviceId" FROM "ServiceLevelObjectiveService" j
                            JOIN "Service" sv ON sv."_id" = j."serviceId" AND sv."deletedAt" IS NULL
                            WHERE j."serviceLevelObjectiveId" = s."_id"
                            ORDER BY sv."name", sv."_id") AS "serviceIds"
               FROM "ServiceLevelObjective" s
               WHERE s."projectId" = $1 AND s."isEnabled" = true AND s."isArchived" = false
                 AND s."deletedAt" IS NULL
                 AND EXISTS (SELECT 1 FROM "ServiceLevelObjectiveMonitor" j
                             JOIN "Monitor" m ON m."_id" = j."monitorId" AND m."deletedAt" IS NULL
                             WHERE j."serviceLevelObjectiveId" = s."_id" AND j."monitorId" = ANY($2))
               ORDER BY s."name" ASC, s."_id" ASC
               LIMIT $3"#,
            ids,
        ),
    };
    let max_slos = i64::try_from(SLO_BUDGET_CHECK_LIMITS.max_slos).unwrap_or(i64::MAX);
    let rows = sqlx::query(sql)
        .bind(project_id)
        .bind(ids)
        .bind(max_slos)
        .fetch_all(pool)
        .await?;
    rows.iter().map(slo_of_row).collect()
}

/// The monitors of `project_id` on any of the services, newest first, at most
/// [`SloBudgetCheckLimits::max_monitors`].
async fn read_monitors(
    pool: &PgPool,
    project_id: Uuid,
    service_ids: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT m."_id" FROM "Monitor" m
           WHERE m."projectId" = $1 AND m."deletedAt" IS NULL
             AND EXISTS (SELECT 1 FROM "MonitorService" j
                         JOIN "Service" sv ON sv."_id" = j."serviceId" AND sv."deletedAt" IS NULL
                         WHERE j."monitorId" = m."_id" AND j."serviceId" = ANY($2))
           ORDER BY m."createdAt" DESC, m."_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(service_ids)
    .bind(SLO_BUDGET_CHECK_LIMITS.max_monitors)
    .fetch_all(pool)
    .await
}

/// The enabled policy tiers of the SLOs, newest first.
async fn read_tiers(
    pool: &PgPool,
    project_id: Uuid,
    slo_ids: &[Uuid],
) -> Result<Vec<SloPolicyTierInput>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "serviceLevelObjectiveId", "name",
                  "thresholdPercentage"::float8 AS "thresholdPercentage", "whatWeDo",
                  "freezesDeployments", "isEnabled"
           FROM "ServiceLevelObjectiveErrorBudgetPolicyTier"
           WHERE "projectId" = $1 AND "serviceLevelObjectiveId" = ANY($2) AND "isEnabled" = true
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(slo_ids)
    .bind(SLO_BUDGET_CHECK_LIMITS.max_tiers)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let id: Uuid = row.try_get("_id")?;
            let slo_id: Uuid = row.try_get("serviceLevelObjectiveId")?;
            Ok(SloPolicyTierInput {
                id: Some(id.to_string()),
                service_level_objective_id: Some(slo_id.to_string()),
                name: row.try_get("name")?,
                threshold_percentage: row.try_get("thresholdPercentage")?,
                what_we_do: row.try_get("whatWeDo")?,
                freezes_deployments: row.try_get("freezesDeployments")?,
                is_enabled: row.try_get("isEnabled")?,
            })
        })
        .collect()
}

/// The enabled burn rate rules of the SLOs, newest first.
async fn read_burn_rate_rules(
    pool: &PgPool,
    project_id: Uuid,
    slo_ids: &[Uuid],
) -> Result<Vec<SloBurnRateInput>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "serviceLevelObjectiveId", "name", "isEnabled",
                  "burnRateThreshold"::float8 AS "burnRateThreshold", "shouldCreateIncident",
                  "lastAlertCreatedAt", "lastAlertResolvedAt", "lastIncidentCreatedAt",
                  "lastIncidentResolvedAt"
           FROM "ServiceLevelObjectiveBurnRateRule"
           WHERE "projectId" = $1 AND "serviceLevelObjectiveId" = ANY($2) AND "isEnabled" = true
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(slo_ids)
    .bind(SLO_BUDGET_CHECK_LIMITS.max_burn_rate_rules)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let id: Uuid = row.try_get("_id")?;
            let slo_id: Uuid = row.try_get("serviceLevelObjectiveId")?;
            Ok(SloBurnRateInput {
                id: Some(id.to_string()),
                service_level_objective_id: Some(slo_id.to_string()),
                name: row.try_get("name")?,
                is_enabled: row.try_get("isEnabled")?,
                burn_rate_threshold: row.try_get("burnRateThreshold")?,
                current_burn_rate: None,
                should_create_incident: row.try_get("shouldCreateIncident")?,
                is_firing: None,
                last_alert_created_at: row.try_get("lastAlertCreatedAt")?,
                last_alert_resolved_at: row.try_get("lastAlertResolvedAt")?,
                last_incident_created_at: row.try_get("lastIncidentCreatedAt")?,
                last_incident_resolved_at: row.try_get("lastIncidentResolvedAt")?,
            })
        })
        .collect()
}

/// The ids asked that are ids, trimmed, each once, at most
/// [`SloBudgetCheckLimits::max_services`].
fn valid_service_ids<'a>(raw: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for id in raw.into_iter().map(js_trim) {
        if !id.is_empty()
            && is_valid_uuid(id)
            && ids.len() < SLO_BUDGET_CHECK_LIMITS.max_services
            && seen.insert(id.to_lowercase())
        {
            ids.push(id.to_string());
        }
    }
    ids
}

/// The live error budget state of the SLOs on `service_ids` of `project_id`
/// (`checkForServices`): those on the services themselves, and those on the services'
/// monitors, with their enabled policy tiers and burn rate rules - all held to the project.
/// Fails safe: nothing is frozen when the project or every service id is no id, when no SLO is
/// on them, or when they cannot be read (said in [`SloErrorBudgetCheckResult::check_error`]).
pub async fn check_for_services(
    pool: &PgPool,
    project_id: &str,
    service_ids: &[String],
    options: &SloBudgetCheckQueryOptions,
) -> SloErrorBudgetCheckResult {
    let checked = valid_service_ids(service_ids.iter().map(String::as_str));
    let project = js_trim(project_id);
    let project_id = match Uuid::parse_str(project) {
        Ok(id) if is_valid_uuid(project) && !checked.is_empty() => id,
        _ => return SloErrorBudgetCheckResult::empty(checked, None),
    };
    let services: Vec<Uuid> = checked
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    match read_evaluation(pool, project_id, &services, options).await {
        Ok(evaluation) => SloErrorBudgetCheckResult {
            evaluation,
            checked_service_ids: checked,
            check_error: None,
        },
        Err(error) => {
            let message = error.to_string();
            tracing::warn!(
                %project_id,
                "SloBudgetPolicyCheck: could not read SLO error-budget state for project {project_id}; failing safe: {message}"
            );
            SloErrorBudgetCheckResult::empty(checked, Some(message))
        }
    }
}

/// The reads of [`check_for_services`]: only the SLOs on the services themselves must be read;
/// the monitors' SLOs, the tiers and the burn rate rules are each left out when they cannot be.
async fn read_evaluation(
    pool: &PgPool,
    project_id: Uuid,
    service_ids: &[Uuid],
    options: &SloBudgetCheckQueryOptions,
) -> Result<SloErrorBudgetEvaluation, sqlx::Error> {
    let (direct, monitors) = futures::join!(
        read_slos(pool, project_id, SloLink::Services(service_ids)),
        read_monitors(pool, project_id, service_ids)
    );
    let direct = direct?;
    let monitors = monitors.unwrap_or_default();
    let by_monitor = if monitors.is_empty() {
        Vec::new()
    } else {
        read_slos(pool, project_id, SloLink::Monitors(&monitors))
            .await
            .unwrap_or_default()
    };
    let mut slos: Vec<SloErrorBudgetInput> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for slo in direct.into_iter().chain(by_monitor) {
        let Some(id) = normalize_id(slo.id.as_deref()) else {
            continue;
        };
        if !seen.insert(id) {
            continue;
        }
        slos.push(slo);
        if slos.len() >= SLO_BUDGET_CHECK_LIMITS.max_slos {
            break;
        }
    }
    if slos.is_empty() {
        return Ok(SloErrorBudgetEvaluation::empty());
    }
    let slo_ids: Vec<Uuid> = slos
        .iter()
        .filter_map(|slo| slo.id.as_deref().and_then(|id| Uuid::parse_str(id).ok()))
        .collect();
    let (tiers, burn_rates) = futures::join!(
        read_tiers(pool, project_id, &slo_ids),
        read_burn_rate_rules(pool, project_id, &slo_ids)
    );
    Ok(evaluate_slo_error_budget_state(
        &slos,
        &tiers.unwrap_or_default(),
        &burn_rates.unwrap_or_default(),
        &options.evaluation_options,
    ))
}

/// The services and the repository a policy request names (`PolicyRequestSloTargets`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolicyRequestSloTargets {
    pub service_ids: Vec<String>,
    pub code_repository_id: Option<String>,
}

/// A non-empty string of `metadata`, trimmed (`readStringFromMetadata`).
fn metadata_string<'a>(metadata: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a str> {
    metadata?
        .get(key)?
        .as_str()
        .map(js_trim)
        .filter(|text| !text.is_empty())
}

/// The non-empty strings of an array of `metadata`, trimmed (`readStringArrayFromMetadata`).
fn metadata_strings<'a>(metadata: Option<&'a Map<String, Value>>, key: &str) -> Vec<&'a str> {
    metadata
        .and_then(|metadata| metadata.get(key))
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_str)
                .map(js_trim)
                .filter(|text| !text.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Why a repository's SLOs were not read by a check that has no way to work out which services
/// the repository serves.
pub const NO_REPOSITORY_SCOPE_MESSAGE: &str =
    "The services a repository serves are not worked out by this check.";

/// The SLO error budget of the services and repositories changes are made to, read live
/// (Node's `SloBudgetPolicyCheck` class): of services ([`check_for_services`]), of the services
/// a repository serves, and for a policy gateway request.
pub struct SloBudgetPolicyCheck {
    pool: PgPool,
    scope: Option<Arc<ProductionReviewScope>>,
}

/// Nothing of the stores is printed.
impl std::fmt::Debug for SloBudgetPolicyCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SloBudgetPolicyCheck")
            .finish_non_exhaustive()
    }
}

impl SloBudgetPolicyCheck {
    /// Reads on `pool`. A repository's services are worked out only once a scope is given
    /// ([`Self::with_scope`]).
    pub fn new(pool: PgPool) -> Self {
        Self { pool, scope: None }
    }

    /// Works out the services a repository serves through `scope`.
    #[must_use]
    pub fn with_scope(mut self, scope: Arc<ProductionReviewScope>) -> Self {
        self.scope = Some(scope);
        self
    }

    /// The services and the repository `request` names (`extractPolicyRequestTargets`): its
    /// target's service and services, and its metadata's `serviceId` and `serviceIds` - the
    /// ids among them, each once, at most [`SloBudgetCheckLimits::max_services`] - and its
    /// target's `codeRepositoryId`, else `repositoryId`, else its metadata's
    /// `codeRepositoryId`, when that is an id.
    pub fn extract_policy_request_targets(
        request: Option<&PolicyEvaluationRequest>,
    ) -> PolicyRequestSloTargets {
        let target = request.and_then(|request| request.target.as_ref());
        let metadata = request.and_then(|request| request.metadata.as_ref());
        let raw = target
            .and_then(|target| target.service_id.as_deref())
            .into_iter()
            .chain(
                target
                    .and_then(|target| target.service_ids.as_deref())
                    .unwrap_or_default()
                    .iter()
                    .map(String::as_str),
            )
            .chain(metadata_string(metadata, "serviceId"))
            .chain(metadata_strings(metadata, "serviceIds"));
        let service_ids = valid_service_ids(raw);
        let raw_repository = target
            .and_then(|target| target.code_repository_id.as_deref())
            .filter(|id| !id.is_empty())
            .or(target
                .and_then(|target| target.repository_id.as_deref())
                .filter(|id| !id.is_empty()))
            .or(metadata_string(metadata, "codeRepositoryId"));
        let code_repository_id = raw_repository
            .map(js_trim)
            .filter(|id| is_valid_uuid(id))
            .map(str::to_string);
        PolicyRequestSloTargets {
            service_ids,
            code_repository_id,
        }
    }

    /// Whether `request` names a service or a repository (`hasPolicyRequestTarget`).
    pub fn has_policy_request_target(request: Option<&PolicyEvaluationRequest>) -> bool {
        let targets = Self::extract_policy_request_targets(request);
        !targets.service_ids.is_empty() || targets.code_repository_id.is_some()
    }

    /// [`check_for_services`] on this check's store.
    pub async fn check_for_services(
        &self,
        project_id: &str,
        service_ids: &[String],
        options: &SloBudgetCheckQueryOptions,
    ) -> SloErrorBudgetCheckResult {
        check_for_services(&self.pool, project_id, service_ids, options).await
    }

    /// The live error budget state of the SLOs on the services `code_repository_id` serves
    /// ([`ProductionReviewScope`], `checkForRepository`). Fails safe as [`check_for_services`]
    /// does, and when the repository's services cannot be worked out - with no scope, too
    /// ([`NO_REPOSITORY_SCOPE_MESSAGE`]).
    pub async fn check_for_repository(
        &self,
        project_id: &str,
        code_repository_id: &str,
        options: &SloBudgetCheckQueryOptions,
    ) -> SloErrorBudgetCheckResult {
        let (project, repository) = (js_trim(project_id), js_trim(code_repository_id));
        let ids = (is_valid_uuid(project) && is_valid_uuid(repository))
            .then(|| {
                Uuid::parse_str(project)
                    .ok()
                    .zip(Uuid::parse_str(repository).ok())
            })
            .flatten();
        let Some((project_uuid, repository_uuid)) = ids else {
            return SloErrorBudgetCheckResult::empty(Vec::new(), None);
        };
        let Some(scope) = &self.scope else {
            return SloErrorBudgetCheckResult::empty(
                Vec::new(),
                Some(NO_REPOSITORY_SCOPE_MESSAGE.to_string()),
            );
        };
        match scope.get(project_uuid, repository_uuid).await {
            Ok(scope) => {
                let service_ids: Vec<String> = scope
                    .services
                    .iter()
                    .map(|service| service.id.to_string())
                    .collect();
                if service_ids.is_empty() {
                    return SloErrorBudgetCheckResult::empty(Vec::new(), None);
                }
                self.check_for_services(project, &service_ids, options)
                    .await
            }
            Err(error) => {
                let message = error.to_string();
                tracing::warn!(
                    code_repository_id = %repository_uuid,
                    "SloBudgetPolicyCheck: could not resolve services for repository {repository_uuid}; failing safe: {message}"
                );
                SloErrorBudgetCheckResult::empty(Vec::new(), Some(message))
            }
        }
    }

    /// The error budget freeze the policy gateway weighs for `request` (the default
    /// `PolicyErrorBudgetFreezeProvider`, `checkForPolicyRequest`): of the services it names,
    /// else of the repository it names; none when it names neither or nothing tightens. The
    /// freeze names the service only when it is one the request targets, and says when the
    /// request is a fix that is exempt from it.
    pub async fn check_for_policy_request(
        &self,
        project_id: &str,
        request: &PolicyEvaluationRequest,
        options: &SloBudgetCheckQueryOptions,
    ) -> Option<PolicyErrorBudgetFreezeStatus> {
        let targets = Self::extract_policy_request_targets(Some(request));
        let result = if !targets.service_ids.is_empty() {
            self.check_for_services(project_id, &targets.service_ids, options)
                .await
        } else {
            let repository = targets.code_repository_id.as_deref()?;
            self.check_for_repository(project_id, repository, options)
                .await
        };
        let freeze = result.evaluation.policy_error_budget_freeze?;
        let metadata = request.metadata.as_ref();
        let labels: Vec<String> = metadata_strings(metadata, "pullRequestLabels")
            .into_iter()
            .chain(metadata_strings(metadata, "labels"))
            .map(str::to_string)
            .collect();
        let classification = classify_pull_request(&PullRequestClassificationInput {
            is_reliability_fix: request.is_reliability_fix,
            category: request.category,
            branch_name: request
                .target
                .as_ref()
                .and_then(|target| target.branch_name.as_deref()),
            title: metadata_string(metadata, "pullRequestTitle")
                .or(metadata_string(metadata, "title")),
            labels: &labels,
            body: metadata_string(metadata, "pullRequestBody"),
        });
        let targeted: HashSet<String> = targets
            .service_ids
            .iter()
            .map(|id| id.to_lowercase())
            .collect();
        let service_id = freeze
            .service_id
            .clone()
            .filter(|id| targeted.is_empty() || targeted.contains(&id.to_lowercase()));
        Some(PolicyErrorBudgetFreezeStatus {
            service_id,
            request_exempted_reason: classification.is_reliability_or_fix.then(|| {
                classification
                    .reason
                    .clone()
                    .unwrap_or_else(|| classification.classification.as_str().to_string())
            }),
            ..freeze
        })
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "slo_budget_coverage_tests.rs"]
mod coverage_tests;
