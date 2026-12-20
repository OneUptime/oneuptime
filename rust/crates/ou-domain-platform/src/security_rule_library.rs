//! The Security Events Detection Rule Library and its bundled response steps
//! (Node's `Types/SecurityEvent/DetectionRuleLibrary.ts`,
//! `Types/SecurityEvent/DetectionRuleLibraryResponseSteps.ts`,
//! `Utils/SecurityEvent/SecurityTemplateRecords.ts`, and
//! `Utils/SecurityEvent/RecommendedDetectionRules.ts`).
//!
//! Loaded once from [`security_rule_library.json`], generated directly from the
//! canonical Node library so every Sigma YAML, threshold, interval, recommended
//! membership, and response step matches Node byte-for-byte.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_pg::PgRow;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::sync::LazyLock;
use uuid::Uuid;

/// The rule a setup test fires (`SETUP_TEST_DETECTION_RULE_ID`): many failed sign-ins from one IP.
pub const SETUP_TEST_DETECTION_RULE_ID: &str = "acf2a37e-301a-46de-87c7-d4343f3a8445";

/// How long the Overview says OneUptime added a recommended rule itself
/// (`RULES_ADDED_BY_ONEUPTIME_SHOWN_FOR_IN_DAYS`).
pub const RULES_ADDED_BY_ONEUPTIME_SHOWN_FOR_IN_DAYS: i64 = 30;

/// One response step bundled with a Rule Library entry (`DetectionRuleResponseStep`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryRuleResponseStep {
    /// Stable step identifier.
    pub id: String,
    /// `Confirm`, `Contain`, or `Fix`.
    pub phase: String,
    /// Step action text.
    pub text: String,
}

/// One entry of the Detection Rule Library (`DetectionRuleLibraryEntry` + response steps).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectionRuleLibraryEntry {
    /// Sigma rule UUID.
    pub id: String,
    /// Rule title.
    pub title: String,
    /// Rule description.
    pub description: String,
    /// Sigma rule YAML.
    pub sigma_rule_yaml: String,
    /// Scheduled evaluation interval in minutes.
    pub evaluation_interval_in_minutes: i64,
    /// Optional `groupByField`.
    pub group_by_field: Option<String>,
    /// Optional `distinctCountField`.
    pub distinct_count_field: Option<String>,
    /// Match count threshold.
    pub match_count_threshold: i64,
    /// Whether this rule is part of the recommended starter pack.
    pub recommended: bool,
    /// Bundled response steps for this rule.
    pub response_steps: Vec<LibraryRuleResponseStep>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRuleLibrary {
    rules: Vec<DetectionRuleLibraryEntry>,
}

static RULE_LIBRARY: LazyLock<Vec<DetectionRuleLibraryEntry>> = LazyLock::new(|| {
    const RAW: &str = include_str!("security_rule_library.json");
    serde_json::from_str::<RawRuleLibrary>(RAW)
        .map(|lib| lib.rules)
        .unwrap_or_default()
});

/// Every entry of the Detection Rule Library, in library order.
pub fn all_library_rules() -> &'static [DetectionRuleLibraryEntry] {
    &RULE_LIBRARY
}

/// Every recommended entry of the Detection Rule Library, in library order
/// (`getRecommendedDetectionRules`).
pub fn recommended_library_rules() -> Vec<&'static DetectionRuleLibraryEntry> {
    RULE_LIBRARY
        .iter()
        .filter(|entry| entry.recommended)
        .collect()
}

/// Looks up one Rule Library entry by its Sigma `id` (`getDetectionRuleLibraryEntry`).
pub fn library_rule_by_id(id: &str) -> Option<&'static DetectionRuleLibraryEntry> {
    RULE_LIBRARY.iter().find(|entry| entry.id == id)
}

/// Normalizes a rule or playbook name for case/spacing-insensitive template matching.
pub fn normalize_template_name(name: Option<&str>) -> String {
    name.unwrap_or("").trim().to_lowercase()
}

/// Whether a project's `DetectionRule` corresponds to `entry` (`isRuleFromLibraryEntry`):
/// its Sigma YAML carries `id: <entry.id>`, or its name matches `entry.title` ignoring case and
/// surrounding whitespace.
pub fn is_rule_from_library_entry(
    rule_name: Option<&str>,
    sigma_rule_yaml: Option<&str>,
    entry: &DetectionRuleLibraryEntry,
) -> bool {
    if let Some(yaml) = sigma_rule_yaml {
        let needle = format!("id: {}", entry.id);
        if yaml.contains(&needle) {
            return true;
        }
    }
    normalize_template_name(rule_name) == normalize_template_name(Some(&entry.title))
}

/// Looks up the library's bundled response steps for a rule's Sigma YAML
/// (`getDetectionRuleLibraryResponseStepsForYaml`).
pub fn library_response_steps_for_yaml(sigma_rule_yaml: &str) -> Vec<LibraryRuleResponseStep> {
    for entry in all_library_rules() {
        let needle = format!("id: {}", entry.id);
        if sigma_rule_yaml.contains(&needle) {
            return entry.response_steps.clone();
        }
    }
    Vec::new()
}

/// Minimal projection of a project's saved `DetectionRule` used by setup status and
/// recommended-rule helpers.
#[derive(Debug, Clone)]
pub struct ProjectDetectionRuleState {
    /// Rule UUID.
    pub id: String,
    /// Rule name.
    pub name: String,
    /// Sigma YAML.
    pub sigma_rule_yaml: String,
    /// Whether the rule is enabled.
    pub is_enabled: bool,
    /// When OneUptime added the rule itself, if applicable.
    pub added_by_oneuptime_at: Option<DateTime<Utc>>,
}

/// A recommended rule OneUptime added itself, as `SecuritySetup.getStatus` returns it
/// (`SecurityRuleAddedByOneUptime`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityRuleAddedByOneUptime {
    /// Project rule ID.
    pub rule_id: String,
    /// Library rule ID.
    pub library_rule_id: String,
    /// Rule display name.
    pub name: String,
    /// ISO timestamp when OneUptime added it.
    pub added_at: String,
}

/// Finds the project's rule matching `entry` (`findRuleOfLibraryEntry`).
pub fn find_rule_of_library_entry<'a>(
    rules: &'a [ProjectDetectionRuleState],
    entry: &DetectionRuleLibraryEntry,
) -> Option<&'a ProjectDetectionRuleState> {
    rules.iter().find(|rule| {
        is_rule_from_library_entry(Some(&rule.name), Some(&rule.sigma_rule_yaml), entry)
    })
}

/// Recommended rules the project has not added yet, in library order
/// (`getRecommendedRulesNotAdded`).
pub fn get_recommended_rules_not_added(
    rules: &[ProjectDetectionRuleState],
) -> Vec<&'static DetectionRuleLibraryEntry> {
    recommended_library_rules()
        .into_iter()
        .filter(|entry| find_rule_of_library_entry(rules, entry).is_none())
        .collect()
}

/// Recommended rules OneUptime added itself in the last
/// [`RULES_ADDED_BY_ONEUPTIME_SHOWN_FOR_IN_DAYS`] days that are still enabled, latest first
/// (`getRulesAddedByOneUptime`).
pub fn get_rules_added_by_oneuptime(
    rules: &[ProjectDetectionRuleState],
    now: DateTime<Utc>,
) -> Vec<SecurityRuleAddedByOneUptime> {
    let since = now - Duration::days(RULES_ADDED_BY_ONEUPTIME_SHOWN_FOR_IN_DAYS);
    let recommended = recommended_library_rules();
    let mut added: Vec<SecurityRuleAddedByOneUptime> = Vec::new();

    for rule in rules {
        let Some(added_at) = rule.added_by_oneuptime_at else {
            continue;
        };
        if added_at < since || !rule.is_enabled || rule.id.is_empty() {
            continue;
        }
        let Some(entry) = recommended.iter().copied().find(|candidate| {
            is_rule_from_library_entry(Some(&rule.name), Some(&rule.sigma_rule_yaml), candidate)
        }) else {
            continue;
        };
        added.push(SecurityRuleAddedByOneUptime {
            rule_id: rule.id.clone(),
            library_rule_id: entry.id.clone(),
            name: if rule.name.is_empty() {
                entry.title.clone()
            } else {
                rule.name.clone()
            },
            added_at: added_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        });
    }

    added.sort_by(|a, b| b.added_at.cmp(&a.added_at));
    added
}

/// Builds a `DetectionRule` create payload from a Rule Library entry
/// (`buildDetectionRuleFromLibrary`): enabled, opening cases, writing detection findings,
/// with the library's bundled response steps.
pub fn build_detection_rule_from_library(
    project_id: Uuid,
    entry: &DetectionRuleLibraryEntry,
) -> PgRow {
    let steps: Vec<Value> = entry
        .response_steps
        .iter()
        .map(|step| {
            json!({
                "id": step.id,
                "phase": step.phase,
                "text": step.text,
            })
        })
        .collect();
    let mut data: PgRow = Map::new();
    data.insert("projectId".to_string(), json!(project_id.to_string()));
    data.insert("name".to_string(), json!(entry.title));
    data.insert("description".to_string(), json!(entry.description));
    data.insert("sigmaRuleYaml".to_string(), json!(entry.sigma_rule_yaml));
    data.insert("isEnabled".to_string(), json!(true));
    data.insert(
        "evaluationIntervalInMinutes".to_string(),
        json!(entry.evaluation_interval_in_minutes),
    );
    data.insert(
        "matchCountThreshold".to_string(),
        json!(entry.match_count_threshold),
    );
    data.insert("shouldCreateCase".to_string(), json!(true));
    data.insert("shouldCreateAlert".to_string(), json!(false));
    data.insert("shouldCreateIncident".to_string(), json!(false));
    data.insert("shouldWriteDetectionFinding".to_string(), json!(true));
    data.insert("responseSteps".to_string(), Value::Array(steps));
    if let Some(group_by) = &entry.group_by_field {
        data.insert("groupByField".to_string(), json!(group_by));
    }
    if let Some(distinct) = &entry.distinct_count_field {
        data.insert("distinctCountField".to_string(), json!(distinct));
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_loads_all_97_rules_and_27_recommended_with_setup_test() {
        assert_eq!(all_library_rules().len(), 97);
        assert_eq!(recommended_library_rules().len(), 27);
        let setup_rule = library_rule_by_id(SETUP_TEST_DETECTION_RULE_ID);
        assert!(setup_rule.is_some());
        if let Some(rule) = setup_rule {
            assert_eq!(rule.title, "Brute force from one IP address");
            assert!(rule.recommended);
            assert!(!rule.response_steps.is_empty());
        }
        assert!(all_library_rules()
            .iter()
            .all(|rule| !rule.response_steps.is_empty()));
    }

    #[test]
    fn library_matching_checks_yaml_id_and_normalized_title() {
        let Some(entry) = library_rule_by_id(SETUP_TEST_DETECTION_RULE_ID) else {
            return;
        };
        assert!(is_rule_from_library_entry(
            Some("Renamed rule"),
            Some("id: acf2a37e-301a-46de-87c7-d4343f3a8445\n"),
            entry,
        ));
        assert!(is_rule_from_library_entry(
            Some("  BRUTE FORCE FROM ONE IP ADDRESS "),
            Some("id: other\n"),
            entry,
        ));
        assert!(!is_rule_from_library_entry(
            Some("Unrelated"),
            Some("id: other\n"),
            entry,
        ));
    }
}
