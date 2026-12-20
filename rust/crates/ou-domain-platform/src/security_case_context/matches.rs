//! Why a security case was opened, and what its detections matched
//! (`POST /api/security-case-context/matches`).
//!
//! 1:1 port of Node's `Utils/SecurityCase/SecurityCaseMatchRules.ts`,
//! `Server/Utils/SecurityCase/Context/SecurityCaseMatches.ts`, and
//! `SecurityCaseContextAPI.withUnvouchedAddresses`.

use super::{
    bool_of, col_str, cut_text, date_of, id_of, int_of_val, iso, object,
    read_security_case_context_scope, select, table, SourceTracker, CONTEXT_READ_TIMEOUT_SECS,
    SECURITY_FINDING_CLASS_UIDS,
};
use crate::security_case_connections::match_rules::{
    get_observable_search_values, SECURITY_CONNECTION_MAX_ENTITIES,
};
use crate::security_case_event_evidence::build_event_snapshot;
use crate::security_case_matches::{
    get_detection_match_window, SECURITY_CASE_MATCHES_MAX_DETECTIONS,
    SECURITY_CASE_MATCHES_MAX_EVENTS, SECURITY_CASE_MATCHES_MAX_WINDOW_IN_HOURS,
};
use crate::security_data_hooks::network_address_block::{
    parse as parse_address_block, AddressFamily, NetworkAddressBlock,
};
use crate::security_event_scope::push_event_filter;
use crate::security_rule_library::library_response_steps_for_yaml;
use crate::security_signals::entities::read_security_entities;
use crate::security_signals::matched_events::{
    read_matched_events, MatchedEvents, SNAPSHOT_COLUMNS,
};
use crate::security_signals::SECURITY_DETECTION_TEXT_LIMIT;
use crate::security_trusted_proxies::read_sources as read_trusted_proxy_sources;
use crate::sigma_clickhouse::{compile as compile_sigma, field_expression};
use crate::sigma_correlations::Correlation;
use crate::telemetry_reads::service_filter_of;
use crate::threat_intel::range_sql::{
    address_family_sql, range_network_sql, RANGE_OBSERVABLE_PARAMETER,
};
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_analytics_api::AnalyticsApiError;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, TimeoutOverflowMode,
};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use ou_http_kit::SsrfPolicy;
use ou_security::log_parsers::client_address_trust::{
    canonical_address, get_security_address_scope, is_untrusted_proxy_address,
    read_unvouched_forwarding, SecurityAddressScope, TrustedProxies, UnvouchedForwarding,
};
use ou_security::sigma::{
    DetectionRuleDefinition, SigmaConditionNode, SigmaFieldRequirement, SigmaRule, SigmaValue,
};
use ou_security_rules::reader::RuleReader;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;
use yaml_rust2::{Yaml, YamlLoader};

/// Maximum `lookFor` values across a rule (`SECURITY_CASE_MATCHES_MAX_LOOK_FOR`).
pub const SECURITY_CASE_MATCHES_MAX_LOOK_FOR: usize = 20;
/// Maximum length of each `lookFor` value (`SECURITY_CASE_MATCHES_LOOK_FOR_MAX_LENGTH`).
pub const SECURITY_CASE_MATCHES_LOOK_FOR_MAX_LENGTH: usize = 100;
/// Maximum guidance lines per list (`SECURITY_CASE_MATCHES_MAX_GUIDANCE_LINES`).
pub const SECURITY_CASE_MATCHES_MAX_GUIDANCE_LINES: usize = 10;
/// Maximum length of each guidance line (`SECURITY_CASE_MATCHES_GUIDANCE_MAX_LENGTH`).
pub const SECURITY_CASE_MATCHES_GUIDANCE_MAX_LENGTH: usize = 300;
/// Maximum unvouched addresses returned (`SECURITY_CASE_MATCHES_MAX_UNVOUCHED_ADDRESSES`).
pub const SECURITY_CASE_MATCHES_MAX_UNVOUCHED_ADDRESSES: usize = 50;
/// Maximum response steps on a detection rule (`DETECTION_RULE_RESPONSE_STEPS_MAX`).
const DETECTION_RULE_RESPONSE_STEPS_MAX: usize = 10;
/// Maximum text length of a response step (`DETECTION_RULE_RESPONSE_STEP_TEXT_MAX_LENGTH`).
const DETECTION_RULE_RESPONSE_STEP_TEXT_MAX_LENGTH: usize = 300;
/// Maximum ID length of a response step (`DETECTION_RULE_RESPONSE_STEP_ID_MAX_LENGTH`).
const DETECTION_RULE_RESPONSE_STEP_ID_MAX_LENGTH: usize = 40;
/// Maximum ClickHouse statement size for detection reads (`DETECTION_READ_MAX_BYTES`, 1 MB).
const DETECTION_READ_MAX_BYTES: usize = 1024 * 1024;
/// First-match window for Threat Intel feeds (`THREAT_INTEL_FIRST_MATCH_WINDOW_IN_MINUTES`).
const THREAT_INTEL_FIRST_MATCH_WINDOW_IN_MINUTES: i64 = 15;
/// Field name for Sigma keyword selections (`KEYWORD_FIELD`).
pub const KEYWORD_FIELD: &str = "message";
/// Minimum literal fragment length (`MIN_FRAGMENT_LENGTH`).
const MIN_FRAGMENT_LENGTH: usize = 2;

const TEXT_MODIFIERS: &[&str] = &[
    "contains",
    "startswith",
    "endswith",
    "all",
    "cased",
    "windash",
];
const CATEGORY_FIELDS: &[&str] = &[
    "classname",
    "classuid",
    "categoryname",
    "categoryuid",
    "activityname",
    "severityname",
    "severityid",
    "statusname",
    "vendorname",
    "productname",
    "requestoutcome",
];
const NO_FALSE_POSITIVE_WORDS: &[&str] = &["unknown", "none", "n/a", "na", "-"];

/// How a detection's events were found (`SecurityCaseMatchBasis`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecurityCaseMatchBasis {
    /// The rule's own condition for the detection's group.
    RuleCondition,
    /// A correlation's steps for the detection's group.
    CorrelationSteps,
    /// Events carrying a threat-intel indicator.
    Indicator,
    /// The recorded event of a connected product's alert.
    RecordedEvent,
    /// Events naming what the detection is about.
    NamedEntities,
}

/// Source tracked in a matches response (`SecurityCaseMatchesSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SecurityCaseMatchesSource {
    /// `SecurityDetection` rows.
    Detections,
    /// `DetectionRule` rows.
    Rules,
    /// ClickHouse `SecurityEventItemV1` reads.
    Events,
}

impl SecurityCaseMatchesSource {
    /// Wire string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Detections => "Detections",
            Self::Rules => "Rules",
            Self::Events => "Events",
        }
    }
}

/// One field's literal patterns a rule looks for (`SecurityCaseMatchLookForJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityCaseMatchLookForJson {
    /// Field name as written in the rule.
    pub field: String,
    /// Literal text fragments looked for in the field.
    pub values: Vec<String>,
}

/// One author-written or library response step (`DetectionRuleResponseStep`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectionRuleResponseStepJson {
    /// Stable step identifier.
    pub id: String,
    /// `"Confirm"`, `"Contain"`, or `"Fix"`.
    pub phase: String,
    /// Action text.
    pub text: String,
}

/// Rule details included in a matched detection (`SecurityCaseMatchRuleJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseMatchRuleJson {
    /// Rule UUID.
    pub id: String,
    /// Rule name.
    pub name: String,
    /// Rule description.
    pub description: String,
    /// Whether enabled.
    pub is_enabled: bool,
    /// Whether real-time.
    pub is_real_time: bool,
    /// Whether this rule is a correlation.
    pub is_correlation: bool,
    /// Match count threshold.
    pub threshold: i64,
    /// Group-by field.
    pub group_by_field: String,
    /// Distinct-count field.
    pub distinct_count_field: String,
    /// Evaluation interval in minutes.
    pub window_in_minutes: i64,
    /// Raw Sigma YAML.
    pub sigma_rule_yaml: String,
    /// False positives from YAML.
    pub false_positives: Vec<String>,
    /// HTTP/HTTPS references from YAML.
    pub references: Vec<String>,
    /// Literal values the rule looks for.
    pub look_for: Vec<SecurityCaseMatchLookForJson>,
    /// Rule's own or library response steps.
    pub response_steps: Vec<DetectionRuleResponseStepJson>,
}

/// Why a proxy is not vouched for (`UnvouchedProxyReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnvouchedProxyReason {
    /// Event cannot name every proxy it came through.
    #[serde(rename = "unnamed")]
    Unnamed,
    /// Load balancer passes on client-written headers.
    #[serde(rename = "passes-on")]
    PassesOn,
    /// Private unlisted proxy address.
    #[serde(rename = "private-unlisted")]
    PrivateUnlisted,
    /// Public address not in project's trusted proxies.
    #[serde(rename = "not-trusted")]
    NotTrusted,
}

/// One unvouched address reported on the matches response (`SecurityCaseUnvouchedAddressJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityCaseUnvouchedAddressJson {
    /// Canonical address.
    pub address: String,
    /// First unvouched proxy from the server out, or `""`.
    pub proxy: String,
    /// Reason the proxy is not vouched for.
    pub reason: UnvouchedProxyReason,
}

/// One explained detection in `SecurityCaseMatchesJson`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseMatchedDetectionJson {
    /// Detection UUID.
    pub id: String,
    /// Detection source.
    pub source: String,
    /// Detection title.
    pub title: String,
    /// Detection severity.
    pub severity: String,
    /// Group value.
    pub group_value: String,
    /// Rule name.
    pub rule_name: String,
    /// Stored event count.
    pub event_count: i64,
    /// Stored fire count.
    pub fire_count: i64,
    /// Earliest firing ISO timestamp.
    pub first_seen_at: Option<String>,
    /// Latest firing ISO timestamp.
    pub last_seen_at: Option<String>,
    /// Sample message.
    pub sample_message: String,
    /// Whether this detection opened the case.
    pub is_opening: bool,
    /// Rule metadata when readable.
    pub rule: Option<SecurityCaseMatchRuleJson>,
    /// Threat intel feed UUID or `""`.
    pub threat_intel_feed_id: String,
    /// Connected product UUID or `""`.
    pub security_event_connection_id: String,
    /// How matched events were looked up.
    pub basis: SecurityCaseMatchBasis,
    /// Start of lookup window.
    pub window_start: Option<String>,
    /// End of lookup window.
    pub window_end: Option<String>,
    /// Matched event snapshots, oldest first.
    pub events: Vec<Value>,
    /// Whether events came from `matchedEvents` kept at fire time.
    pub is_kept: bool,
    /// Count of listed kept events past ClickHouse retention.
    pub kept_past_retention_count: usize,
    /// Count of kept events hidden by caller's source scope.
    pub hidden_event_count: usize,
    /// Total matched events over window (or `None` when unreadable/failed).
    pub matched_event_count: Option<u64>,
    /// Outcome counts (`""` -> no outcome).
    pub outcomes: BTreeMap<String, u64>,
}

/// Full response of `POST /api/security-case-context/matches` (`SecurityCaseMatchesJson`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseMatchesJson {
    /// Explained detections (opening first, then latest).
    pub detections: Vec<SecurityCaseMatchedDetectionJson>,
    /// Total detection count on the case.
    pub detection_count: i64,
    /// Sources caller's role cannot read.
    pub unreadable_sources: Vec<SecurityCaseMatchesSource>,
    /// Sources that failed to read.
    pub failed_sources: Vec<SecurityCaseMatchesSource>,
    /// Addresses that arrived through an unvouched proxy (`#11498`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unvouched_addresses: Option<Vec<SecurityCaseUnvouchedAddressJson>>,
}

/// Guidance extracted from Sigma YAML (`SigmaRuleGuidance`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SigmaRuleGuidance {
    /// Known harmless triggers.
    pub false_positives: Vec<String>,
    /// HTTP/HTTPS reference links.
    pub references: Vec<String>,
}

/// Selections required to match (under an even number of `not`s) (`getPositiveSelectionNames`).
pub fn get_positive_selection_names(rule: &SigmaRule) -> HashSet<String> {
    let mut names = HashSet::new();
    let all_names: Vec<&str> = rule.selections.iter().map(|s| s.name.as_str()).collect();

    fn walk(
        node: &SigmaConditionNode,
        is_negated: bool,
        all_names: &[&str],
        out: &mut HashSet<String>,
    ) {
        match node {
            SigmaConditionNode::Selection(name) => {
                if !is_negated {
                    out.insert(name.clone());
                }
            }
            SigmaConditionNode::Not(child) => walk(child, !is_negated, all_names, out),
            SigmaConditionNode::And(children) | SigmaConditionNode::Or(children) => {
                for child in children {
                    walk(child, is_negated, all_names, out);
                }
            }
            SigmaConditionNode::Of { pattern, .. } => {
                if !is_negated {
                    if pattern == "them" {
                        for name in all_names {
                            out.insert((*name).to_string());
                        }
                    } else if let Some(prefix) = pattern.strip_suffix('*') {
                        for name in all_names {
                            if name.starts_with(prefix) {
                                out.insert((*name).to_string());
                            }
                        }
                    } else {
                        for name in all_names {
                            if *name == pattern.as_str() {
                                out.insert((*name).to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    walk(&rule.condition, false, &all_names, &mut names);
    names
}

/// Literal text fragments between Sigma wildcards (`*`, `?`), preserving escaped chars
/// (`getSigmaLiteralFragments`).
pub fn get_sigma_literal_fragments(value: &str) -> Vec<String> {
    let mut fragments = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = value.chars().collect();
    let mut i = 0;

    let flush = |current: &mut String, fragments: &mut Vec<String>| {
        if current.trim().encode_utf16().count() >= MIN_FRAGMENT_LENGTH {
            fragments.push(std::mem::take(current));
        } else {
            current.clear();
        }
    };

    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' && i + 1 < chars.len() {
            current.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if ch == '*' || ch == '?' {
            flush(&mut current, &mut fragments);
        } else {
            current.push(ch);
        }
        i += 1;
    }
    flush(&mut current, &mut fragments);
    fragments
}

fn read_requirement_values(req: &SigmaFieldRequirement) -> Vec<String> {
    let is_text = req
        .modifiers
        .iter()
        .all(|m| TEXT_MODIFIERS.contains(&m.as_str()));
    if !is_text || CATEGORY_FIELDS.contains(&req.field.to_lowercase().as_str()) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for v in &req.values {
        if let SigmaValue::Text(s) = v {
            out.extend(get_sigma_literal_fragments(s));
        }
    }
    out
}

/// Literal values a detection's Sigma rules look for (`getSigmaRuleLookFor`).
pub fn get_sigma_rule_look_for(rules: &[&SigmaRule]) -> Vec<SecurityCaseMatchLookForJson> {
    let mut field_order: Vec<String> = Vec::new();
    let mut by_field: HashMap<String, Vec<String>> = HashMap::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut total: usize = 0;

    let mut add = |field: &str, value: &str| {
        if total >= SECURITY_CASE_MATCHES_MAX_LOOK_FOR {
            return;
        }
        let units: Vec<u16> = value.encode_utf16().collect();
        let text = if units.len() > SECURITY_CASE_MATCHES_LOOK_FOR_MAX_LENGTH {
            String::from_utf16_lossy(&units[..SECURITY_CASE_MATCHES_LOOK_FOR_MAX_LENGTH])
        } else {
            value.to_string()
        };
        let key = text.to_lowercase();
        if !seen.insert(key) {
            return;
        }
        total += 1;
        if !by_field.contains_key(field) {
            field_order.push(field.to_string());
        }
        by_field.entry(field.to_string()).or_default().push(text);
    };

    for rule in rules {
        let positive = get_positive_selection_names(rule);
        for sel in &rule.selections {
            if !positive.contains(&sel.name) {
                continue;
            }
            for kw in &sel.keywords {
                for frag in get_sigma_literal_fragments(kw) {
                    add(KEYWORD_FIELD, &frag);
                }
            }
            for fmap in &sel.field_maps {
                for req in fmap {
                    for val in read_requirement_values(req) {
                        add(&req.field, &val);
                    }
                }
            }
        }
    }

    field_order
        .into_iter()
        .filter_map(|field| {
            let values = by_field.remove(&field)?;
            Some(SecurityCaseMatchLookForJson { field, values })
        })
        .collect()
}

/// Reads `falsepositives` and web `references` from multi-document Sigma YAML
/// (`readSigmaRuleGuidance`).
pub fn read_sigma_rule_guidance(rule_yaml: &str) -> SigmaRuleGuidance {
    let mut guidance = SigmaRuleGuidance::default();
    if rule_yaml.trim().is_empty() {
        return guidance;
    }
    let Ok(docs) = YamlLoader::load_from_str(rule_yaml) else {
        return guidance;
    };

    let read_lines = |val: Option<&Yaml>| -> Vec<String> {
        let Some(val) = val else {
            return Vec::new();
        };
        let items: Vec<&Yaml> = match val {
            Yaml::Array(arr) => arr.iter().collect(),
            other => vec![other],
        };
        let mut lines = Vec::new();
        for item in items {
            if let Some(s) = item.as_str() {
                let text = s.trim();
                if !text.is_empty() {
                    lines.push(cut_text(text, SECURITY_CASE_MATCHES_GUIDANCE_MAX_LENGTH));
                }
            }
        }
        lines
    };

    let add_once = |list: &mut Vec<String>, value: String| {
        if list.len() < SECURITY_CASE_MATCHES_MAX_GUIDANCE_LINES
            && !list
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&value))
        {
            list.push(value);
        }
    };

    for doc in &docs {
        let Some(hash) = doc.as_hash() else {
            continue;
        };
        for line in read_lines(hash.get(&Yaml::String("falsepositives".to_string()))) {
            if !NO_FALSE_POSITIVE_WORDS.contains(&line.to_lowercase().as_str()) {
                add_once(&mut guidance.false_positives, line);
            }
        }
        for line in read_lines(hash.get(&Yaml::String("references".to_string()))) {
            if url::Url::parse(&line).is_ok_and(|u| matches!(u.scheme(), "http" | "https")) {
                add_once(&mut guidance.references, line);
            }
        }
    }

    guidance
}

fn is_valid_step_id(id: &str) -> bool {
    if id.is_empty() || id.len() > DETECTION_RULE_RESPONSE_STEP_ID_MAX_LENGTH {
        return false;
    }
    let mut bytes = id.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn normalize_step_text(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let units: Vec<u16> = collapsed.encode_utf16().collect();
    if units.len() > DETECTION_RULE_RESPONSE_STEP_TEXT_MAX_LENGTH {
        String::from_utf16_lossy(&units[..DETECTION_RULE_RESPONSE_STEP_TEXT_MAX_LENGTH])
    } else {
        collapsed
    }
}

/// Parses stored `DetectionRule.responseSteps` (`readDetectionRuleResponseSteps`).
pub fn read_detection_rule_response_steps(value: &Value) -> Vec<DetectionRuleResponseStepJson> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut steps = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for item in items {
        if steps.len() >= DETECTION_RULE_RESPONSE_STEPS_MAX {
            break;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(phase) = obj.get("phase").and_then(Value::as_str) else {
            continue;
        };
        let Some(raw_text) = obj.get("text").and_then(Value::as_str) else {
            continue;
        };
        let text = normalize_step_text(raw_text);
        if !is_valid_step_id(id)
            || !matches!(phase, "Confirm" | "Contain" | "Fix")
            || text.is_empty()
            || !seen.insert(id.to_string())
        {
            continue;
        }
        steps.push(DetectionRuleResponseStepJson {
            id: id.to_string(),
            phase: phase.to_string(),
            text,
        });
    }
    steps
}

/// Rule's response steps: own array if present (even empty), else Rule Library entry's
/// (`getRuleResponseSteps`).
pub fn get_rule_response_steps(
    response_steps: Option<&Value>,
    sigma_rule_yaml: &str,
) -> Vec<DetectionRuleResponseStepJson> {
    if let Some(arr) = response_steps.filter(|v| v.is_array()) {
        return read_detection_rule_response_steps(arr);
    }
    library_response_steps_for_yaml(sigma_rule_yaml)
        .into_iter()
        .map(|s| DetectionRuleResponseStepJson {
            id: s.id,
            phase: s.phase,
            text: s.text,
        })
        .collect()
}

fn definition_rules(def: &DetectionRuleDefinition) -> Vec<&SigmaRule> {
    match def {
        DetectionRuleDefinition::Single { rule, .. } => vec![rule],
        DetectionRuleDefinition::Correlation { steps, .. } => {
            steps.iter().filter_map(|s| s.rule.as_ref()).collect()
        }
    }
}

fn to_match_rule(
    rule_row: &PgRow,
    definition: Option<&DetectionRuleDefinition>,
) -> SecurityCaseMatchRuleJson {
    let rules = definition.map(definition_rules).unwrap_or_default();
    let yaml = col_str(rule_row, "sigmaRuleYaml");
    let guidance = read_sigma_rule_guidance(&yaml);
    let stored_desc = col_str(rule_row, "description");
    let description = if !stored_desc.is_empty() {
        stored_desc
    } else if let Some(DetectionRuleDefinition::Single { rule, .. }) = definition {
        rule.description.clone()
    } else {
        String::new()
    };
    let window_in_minutes = int_of_val(rule_row.get("evaluationIntervalInMinutes"))
        .unwrap_or(1)
        .max(1);
    let threshold = int_of_val(rule_row.get("matchCountThreshold"))
        .unwrap_or(1)
        .max(1);

    SecurityCaseMatchRuleJson {
        id: id_of(rule_row, "_id").unwrap_or_default(),
        name: col_str(rule_row, "name"),
        description,
        is_enabled: bool_of(rule_row, "isEnabled") != Some(false),
        is_real_time: bool_of(rule_row, "isRealTime") == Some(true),
        is_correlation: matches!(
            definition,
            Some(DetectionRuleDefinition::Correlation { .. })
        ),
        threshold,
        group_by_field: col_str(rule_row, "groupByField").trim().to_string(),
        distinct_count_field: col_str(rule_row, "distinctCountField").trim().to_string(),
        window_in_minutes,
        sigma_rule_yaml: yaml.clone(),
        false_positives: guidance.false_positives,
        references: guidance.references,
        look_for: get_sigma_rule_look_for(&rules),
        response_steps: get_rule_response_steps(rule_row.get("responseSteps"), &yaml),
    }
}

/// Checks if a kept event's `sourceId` is readable under caller's `TelemetryServiceFilter`
/// (`isKeptEventReadable`).
pub fn is_kept_event_readable(source_id: &str, filter: &TelemetryServiceFilter) -> bool {
    let source = source_id.trim().to_lowercase();
    if let Some(excluded) = &filter.excluded_service_ids {
        if !source.is_empty()
            && excluded
                .iter()
                .any(|id| id.trim().eq_ignore_ascii_case(&source))
        {
            return false;
        }
    }
    if let Some(allowed) = &filter.service_ids {
        if !allowed.is_empty() {
            return !source.is_empty()
                && allowed
                    .iter()
                    .any(|id| id.trim().eq_ignore_ascii_case(&source));
        }
    }
    true
}

fn is_kept_event_past_retention(event: &Map<String, Value>, now: DateTime<Utc>) -> bool {
    let Some(raw) = event.get("retentionDate").and_then(Value::as_str) else {
        return false;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    DateTime::parse_from_rfc3339(trimmed)
        .map(|dt| dt.with_timezone(&Utc) <= now)
        .unwrap_or(false)
}

fn cut_short_detection_text_start(value: &str) -> Option<&str> {
    if value.encode_utf16().count() == SECURITY_DETECTION_TEXT_LIMIT && value.ends_with('…') {
        value.strip_suffix('…')
    } else {
        None
    }
}

fn split_group_values(group_value: &str) -> Vec<String> {
    group_value
        .split(" / ")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(String::from)
        .collect()
}

fn observables_condition(values: &[String]) -> Statement {
    let mut stmt = Statement::from_sql("hasAny(observables, ");
    stmt.push_text_array_param(
        &get_observable_search_values(values, SECURITY_CONNECTION_MAX_ENTITIES),
        ParamOptions::read_by_index(),
    );
    stmt.push_sql(")");
    stmt
}

fn array_holds_address_in_range_sql(column: &str, block: &NetworkAddressBlock) -> Statement {
    let network = block
        .text
        .split_once('/')
        .map_or(block.text.as_str(), |(addr, _)| addr);
    let family = match block.family {
        AddressFamily::V4 => 4,
        AddressFamily::V6 => 6,
    };
    let mut stmt = Statement::from_sql(format!(
        "arrayExists({RANGE_OBSERVABLE_PARAMETER} -> {} = {family} AND {} = ",
        address_family_sql(RANGE_OBSERVABLE_PARAMETER),
        range_network_sql(
            RANGE_OBSERVABLE_PARAMETER,
            &family.to_string(),
            &block.prefix_length.to_string(),
        )
    ));
    stmt.push_sql("IPv6CIDRToRange(toIPv6OrDefault(");
    stmt.push_text_param(network, ParamOptions::keep_out_of_plan());
    stmt.push_sql(&format!(
        "), toUInt8({})).1, {column})",
        if family == 4 {
            96 + block.prefix_length
        } else {
            block.prefix_length
        }
    ));
    stmt
}

fn indicator_condition(group_value: &str) -> Statement {
    let parsed = parse_address_block(group_value);
    let is_range = parsed.as_ref().is_some_and(|block| {
        let max = match block.family {
            AddressFamily::V4 => 32,
            AddressFamily::V6 => 128,
        };
        block.prefix_length < max
    });
    let Some(block) = parsed.filter(|_| is_range) else {
        return observables_condition(&[group_value.to_string()]);
    };
    let mut stmt = Statement::from_sql("(");
    stmt.append(&observables_condition(&[group_value.to_string()]));
    stmt.push_sql(" OR ");
    stmt.append(&array_holds_address_in_range_sql("observables", &block));
    stmt.push_sql(")");
    stmt
}

struct MatchLookup {
    basis: SecurityCaseMatchBasis,
    condition: Statement,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    exclude_findings: bool,
}

fn statement_fits_detection_budget(stmt: &Statement) -> bool {
    let param_bytes: usize = stmt.params.values().map(String::len).sum();
    stmt.sql.len().saturating_add(param_bytes) <= DETECTION_READ_MAX_BYTES
}

fn try_build_rule_lookup(
    rule_row: &PgRow,
    definition: &DetectionRuleDefinition,
    detection: &PgRow,
    now: DateTime<Utc>,
) -> Option<MatchLookup> {
    let group_value = col_str(detection, "groupValue").trim().to_string();
    let cut_short = cut_short_detection_text_start(&group_value);
    let interval = int_of_val(rule_row.get("evaluationIntervalInMinutes"))
        .unwrap_or(1)
        .max(1);
    let first_seen = date_of(detection, "firstSeenAt");
    let last_seen = date_of(detection, "lastSeenAt");

    let append_starts_with = |cond: &mut Statement, expr: &Statement, prefix: &str| {
        cond.push_sql(" AND startsWith(");
        cond.append(expr);
        cond.push_sql(", ");
        cond.push_text_param(prefix, ParamOptions::plain());
        cond.push_sql(")");
    };

    let (basis, condition, start, end) = match definition {
        DetectionRuleDefinition::Single { rule, .. } => {
            let compiled = compile_sigma(rule).ok()?;
            let mut cond = Statement::from_sql("(");
            cond.append(&compiled);
            cond.push_sql(")");
            let group_by = col_str(rule_row, "groupByField").trim().to_string();
            if !group_by.is_empty() {
                if let Some(prefix) = cut_short {
                    append_starts_with(&mut cond, &field_expression(&group_by), prefix);
                } else if !group_value.is_empty() {
                    cond.push_sql(" AND ");
                    cond.append(&field_expression(&group_by));
                    cond.push_sql(" = ");
                    cond.push_text_param(&group_value, ParamOptions::plain());
                }
            }
            let (start, end) =
                get_detection_match_window(first_seen, last_seen, Some(interval), now)?;
            (SecurityCaseMatchBasis::RuleCondition, cond, start, end)
        }
        DetectionRuleDefinition::Correlation {
            correlation, steps, ..
        } => {
            if steps.is_empty() {
                return None;
            }
            let corr = Correlation { correlation, steps };
            let (base_cond, group_expr) = corr.events_read().ok()?;
            let mut cond = Statement::from_sql("(");
            cond.append(&base_cond);
            cond.push_sql(")");
            if let Some(expr) = group_expr {
                if let Some(prefix) = cut_short {
                    append_starts_with(&mut cond, &expr, prefix);
                } else if !group_value.is_empty() {
                    cond.push_sql(" AND has(");
                    cond.push_text_array_param(&[group_value], ParamOptions::plain());
                    cond.push_sql(", ");
                    cond.append(&expr);
                    cond.push_sql(")");
                }
            }
            let first = first_seen?;
            let last = last_seen.unwrap_or(first);
            let minute = Duration::minutes(1);
            let first_firing = first.min(last);
            let last_firing = first.max(last);
            let run_start = first_firing - Duration::minutes(interval);
            let start = corr.reads_from(run_start) - minute;
            let max_end = (start + Duration::hours(SECURITY_CASE_MATCHES_MAX_WINDOW_IN_HOURS))
                .max(first_firing + minute);
            let end = (last_firing + minute).min(max_end).min(now);
            (
                SecurityCaseMatchBasis::CorrelationSteps,
                cond,
                start,
                end.max(start),
            )
        }
    };

    if !statement_fits_detection_budget(&condition) {
        return None;
    }

    Some(MatchLookup {
        basis,
        condition,
        start,
        end,
        exclude_findings: false,
    })
}

fn build_fallback_lookup(detection: &PgRow, now: DateTime<Utc>) -> Option<MatchLookup> {
    let source = col_str(detection, "source");
    let group_value = col_str(detection, "groupValue").trim().to_string();
    let first_seen = date_of(detection, "firstSeenAt");
    let last_seen = date_of(detection, "lastSeenAt");

    if source == "Threat Intel" && !group_value.is_empty() {
        let (start, end) = get_detection_match_window(
            first_seen,
            last_seen,
            Some(THREAT_INTEL_FIRST_MATCH_WINDOW_IN_MINUTES),
            now,
        )?;
        return Some(MatchLookup {
            basis: SecurityCaseMatchBasis::Indicator,
            condition: indicator_condition(&group_value),
            start,
            end,
            exclude_findings: true,
        });
    }

    let event_uid = col_str(detection, "eventUid").trim().to_string();
    if source == "Connected Product" && !event_uid.is_empty() {
        let (start, end) =
            get_detection_match_window(first_seen, last_seen, Some(24 * 60 - 1), now)?;
        let mut condition = Statement::from_sql("eventUid = ");
        condition.push_text_param(&event_uid, ParamOptions::plain());
        return Some(MatchLookup {
            basis: SecurityCaseMatchBasis::RecordedEvent,
            condition,
            start,
            end,
            exclude_findings: false,
        });
    }

    let values: Vec<String> = if !group_value.is_empty() {
        split_group_values(&group_value)
    } else {
        read_security_entities(detection.get("entities"))
            .into_iter()
            .map(|e| e.value)
            .collect()
    };
    if values.is_empty() {
        return None;
    }
    let (start, end) = get_detection_match_window(first_seen, last_seen, None, now)?;
    Some(MatchLookup {
        basis: SecurityCaseMatchBasis::NamedEntities,
        condition: observables_condition(&values),
        start,
        end,
        exclude_findings: true,
    })
}

fn build_match_where(
    project_id: Uuid,
    lookup: &MatchLookup,
    filter: &TelemetryServiceFilter,
) -> Statement {
    let mut stmt = Statement::from_sql("projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND time >= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(lookup.start),
        )
        .push_sql(" AND time <= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(lookup.end),
        )
        .push_sql(" AND (")
        .append(&lookup.condition)
        .push_sql(")");
    if lookup.exclude_findings {
        let excluded: Vec<String> = SECURITY_FINDING_CLASS_UIDS
            .iter()
            .map(i64::to_string)
            .collect();
        stmt.push_sql(&format!(" AND classUid NOT IN ({})", excluded.join(", ")));
    }
    push_event_filter(&mut stmt, filter);
    stmt
}

async fn read_events_from_clickhouse(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    lookup: &MatchLookup,
    filter: &TelemetryServiceFilter,
) -> Result<(Vec<Value>, u64, BTreeMap<String, u64>), AnalyticsApiError> {
    let where_events = build_match_where(project_id, lookup, filter);
    let where_outcomes = build_match_where(project_id, lookup, filter);

    let mut events_stmt = Statement::from_sql(format!(
        "SELECT {} FROM {}.SecurityEventItemV1 WHERE ",
        SNAPSHOT_COLUMNS.join(", "),
        clickhouse.database()
    ));
    events_stmt
        .append(&where_events)
        .push_sql(" ORDER BY time ASC LIMIT ")
        .push_param(
            ChParamType::Int64,
            SECURITY_CASE_MATCHES_MAX_EVENTS.to_string(),
        );

    let mut outcomes_stmt = Statement::from_sql(format!(
        "SELECT requestOutcome, count() AS matched FROM {}.SecurityEventItemV1 WHERE ",
        clickhouse.database()
    ));
    outcomes_stmt
        .append(&where_outcomes)
        .push_sql(" GROUP BY requestOutcome");

    let settings = QuerySettings {
        max_execution_time_secs: Some(CONTEXT_READ_TIMEOUT_SECS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };

    let (event_rows, outcome_rows) = tokio::join!(
        clickhouse.query_readonly_statement_json_values(&events_stmt, &settings),
        clickhouse.query_readonly_statement_json_values(&outcomes_stmt, &settings),
    );
    let event_rows = event_rows
        .map_err(|e| AnalyticsApiError::Internal(format!("ClickHouse read failed: {e}")))?;
    let outcome_rows = outcome_rows
        .map_err(|e| AnalyticsApiError::Internal(format!("ClickHouse read failed: {e}")))?;

    let mut outcomes: BTreeMap<String, u64> = BTreeMap::new();
    let mut matched_event_count: u64 = 0;
    for row in &outcome_rows {
        let count = crate::security_case_connections::parse_clickhouse_u64(row.get("matched"));
        let outcome = row
            .get("requestOutcome")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if count > 0 {
            *outcomes.entry(outcome).or_insert(0) += count;
            matched_event_count = matched_event_count.saturating_add(count);
        }
    }

    let events: Vec<Value> = event_rows
        .iter()
        .filter_map(Value::as_object)
        .take(SECURITY_CASE_MATCHES_MAX_EVENTS)
        .map(|row| build_event_snapshot(row, None, None))
        .filter(|snap| {
            snap.get("eventUid")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
                || snap
                    .get("time")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
        })
        .map(Value::Object)
        .collect();

    let total = matched_event_count.max(u64::try_from(events.len()).unwrap_or(0));
    Ok((events, total, outcomes))
}

async fn read_kept_events_as_root(pool: &PgPool, ids: &[Uuid]) -> HashMap<String, MatchedEvents> {
    let mut kept = HashMap::new();
    if ids.is_empty() {
        return kept;
    }
    let rows = match sqlx::query(
        r#"SELECT "_id", "matchedEvents" FROM "SecurityDetection" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind(ids)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(%error, "Security case matches: what the detections kept could not be read");
            return kept;
        }
    };
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let raw: Option<Value> = row.try_get("matchedEvents").ok().flatten();
        if let Some(parsed) = read_matched_events(raw.as_ref()) {
            kept.insert(id.to_string(), parsed);
        }
    }
    kept
}

/// Builds `SecurityCaseMatchesJson` for a case as the caller (`SecurityCaseMatches.build`).
///
/// # Errors
///
/// Propagates `DbError` if reading the case itself fails or is refused.
pub async fn build_case_matches(
    pool: &PgPool,
    service: &PgService,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    security_case_id: Uuid,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<Option<SecurityCaseMatchesJson>, DbError> {
    let Some(scope) =
        read_security_case_context_scope(service, project_id, security_case_id, props, now).await?
    else {
        return Ok(None);
    };

    let mut tracker = SourceTracker::<SecurityCaseMatchesSource>::new("Security case matches");

    let detections = tracker.record_db(
        SecurityCaseMatchesSource::Detections,
        read_detections(service, project_id, security_case_id, props).await,
    );

    let stored_count = int_of_val(scope.security_case.get("detectionCount"))
        .unwrap_or(0)
        .max(0);
    let picked_len = i64::try_from(detections.as_ref().map_or(0, Vec::len)).unwrap_or(0);
    let detection_count = stored_count.max(picked_len);

    let Some(detections) = detections.filter(|d| !d.is_empty()) else {
        return Ok(Some(SecurityCaseMatchesJson {
            detections: Vec::new(),
            detection_count,
            unreadable_sources: tracker.unreadable_sorted(SecurityCaseMatchesSource::as_str),
            failed_sources: tracker.failed_sorted(SecurityCaseMatchesSource::as_str),
            unvouched_addresses: None,
        }));
    };

    let mut rule_ids: Vec<String> = Vec::new();
    for d in &detections {
        if let Some(rid) = id_of(d, "detectionRuleId") {
            if !rule_ids.contains(&rid) {
                rule_ids.push(rid);
            }
        }
    }

    let det_uuids: Vec<Uuid> = detections
        .iter()
        .filter_map(|d| id_of(d, "_id").and_then(|s| Uuid::parse_str(&s).ok()))
        .collect();

    let (rules_res, filter_res, kept_by_id) = tokio::join!(
        read_rules(service, project_id, &rule_ids, props),
        service_filter_of(Some(pool), props, "SecurityEventItemV1", None),
        read_kept_events_as_root(pool, &det_uuids),
    );

    let rules = if rule_ids.is_empty() {
        Some(Vec::new())
    } else {
        tracker.record_db(SecurityCaseMatchesSource::Rules, rules_res)
    };
    let service_filter = tracker.record_analytics(SecurityCaseMatchesSource::Events, filter_res);

    let mut rules_by_id: HashMap<String, PgRow> = HashMap::new();
    for r in rules.unwrap_or_default() {
        if let Some(id) = id_of(&r, "_id") {
            rules_by_id.insert(id, r);
        }
    }

    let opening_id = detections
        .first()
        .and_then(|d| id_of(d, "_id"))
        .unwrap_or_default();
    let mut explained = Vec::with_capacity(detections.len());

    for detection in &detections {
        let det_id = id_of(detection, "_id").unwrap_or_default();
        let is_opening = !det_id.is_empty() && det_id == opening_id;
        let rule_row = id_of(detection, "detectionRuleId").and_then(|rid| rules_by_id.get(&rid));

        let mut match_rule = None;
        let mut lookup = None;
        if let Some(rule_row) = rule_row {
            let rule_uuid = id_of(rule_row, "_id").and_then(|s| Uuid::parse_str(&s).ok());
            let yaml = col_str(rule_row, "sigmaRuleYaml");
            let mut reader = RuleReader::new(pool, project_id);
            let definition = match reader.parse(rule_uuid, &yaml).await {
                Ok(parsed) => reader.bind(parsed).await.ok(),
                Err(_) => None,
            };
            match_rule = Some(to_match_rule(rule_row, definition.as_ref()));
            if let Some(def) = definition.as_ref() {
                lookup = try_build_rule_lookup(rule_row, def, detection, now);
            }
        }
        if lookup.is_none() {
            lookup = build_fallback_lookup(detection, now);
        }

        let mut answer = SecurityCaseMatchedDetectionJson {
            id: det_id.clone(),
            source: col_str(detection, "source"),
            title: col_str(detection, "title"),
            severity: col_str(detection, "severity"),
            group_value: col_str(detection, "groupValue").trim().to_string(),
            rule_name: col_str(detection, "ruleName"),
            event_count: int_of_val(detection.get("eventCount")).unwrap_or(0).max(0),
            fire_count: int_of_val(detection.get("fireCount")).unwrap_or(1).max(1),
            first_seen_at: date_of(detection, "firstSeenAt").map(iso),
            last_seen_at: date_of(detection, "lastSeenAt").map(iso),
            sample_message: col_str(detection, "sampleMessage"),
            is_opening,
            rule: match_rule,
            threat_intel_feed_id: id_of(detection, "threatIntelFeedId").unwrap_or_default(),
            security_event_connection_id: id_of(detection, "securityEventConnectionId")
                .unwrap_or_default(),
            basis: lookup
                .as_ref()
                .map_or(SecurityCaseMatchBasis::NamedEntities, |l| l.basis),
            window_start: None,
            window_end: None,
            events: Vec::new(),
            is_kept: false,
            kept_past_retention_count: 0,
            hidden_event_count: 0,
            matched_event_count: None,
            outcomes: BTreeMap::new(),
        };

        if let Some(kept) = kept_by_id.get(&det_id).filter(|k| !k.events.is_empty()) {
            answer.is_kept = true;
            if let Some(l) = &lookup {
                answer.window_start = Some(iso(l.start));
                answer.window_end = Some(iso(l.end));
            }
            answer.outcomes = kept.outcomes.clone();
            answer.matched_event_count = Some(
                u64::try_from(answer.event_count)
                    .unwrap_or(0)
                    .max(u64::try_from(kept.events.len()).unwrap_or(0)),
            );
            if let Some(filter) = &service_filter {
                let readable: Vec<Map<String, Value>> = kept
                    .events
                    .iter()
                    .filter(|ev| {
                        let sid = ev
                            .get("sourceId")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        is_kept_event_readable(sid, filter)
                    })
                    .cloned()
                    .collect();
                answer.hidden_event_count = kept.events.len().saturating_sub(readable.len());
                answer.kept_past_retention_count = readable
                    .iter()
                    .filter(|ev| is_kept_event_past_retention(ev, now))
                    .count();
                answer.events = readable.into_iter().map(Value::Object).collect();
            } else {
                answer.hidden_event_count = kept.events.len();
            }
            explained.push(answer);
            continue;
        }

        let (Some(lookup), Some(filter)) = (lookup, &service_filter) else {
            explained.push(answer);
            continue;
        };

        answer.window_start = Some(iso(lookup.start));
        answer.window_end = Some(iso(lookup.end));

        let read_res = match clickhouse {
            Some(ch) => read_events_from_clickhouse(ch, project_id, &lookup, filter).await,
            None => Err(AnalyticsApiError::Internal(
                "Security event storage is not reachable from this server.".to_string(),
            )),
        };
        if let Some((events, matched_count, outcomes)) =
            tracker.record_analytics(SecurityCaseMatchesSource::Events, read_res)
        {
            answer.events = events;
            answer.matched_event_count = Some(matched_count);
            answer.outcomes = outcomes;
        }
        explained.push(answer);
    }

    Ok(Some(SecurityCaseMatchesJson {
        detections: explained,
        detection_count,
        unreadable_sources: tracker.unreadable_sorted(SecurityCaseMatchesSource::as_str),
        failed_sources: tracker.failed_sorted(SecurityCaseMatchesSource::as_str),
        unvouched_addresses: None,
    }))
}

async fn read_detections(
    service: &PgService,
    project_id: Uuid,
    security_case_id: Uuid,
    props: &InteractionProps,
) -> Result<Vec<PgRow>, DbError> {
    let tbl = table("SecurityDetection")?;
    let sel = select(&[
        "_id",
        "title",
        "severity",
        "source",
        "ruleName",
        "groupValue",
        "entities",
        "eventCount",
        "fireCount",
        "firstSeenAt",
        "lastSeenAt",
        "sampleMessage",
        "eventUid",
        "detectionRuleId",
        "threatIntelFeedId",
        "securityEventConnectionId",
        "createdAt",
    ]);
    let q1 = object([
        ("projectId", json!(project_id.to_string())),
        ("securityCaseId", json!(security_case_id.to_string())),
    ]);
    let q2 = q1.clone();
    let s1 = object([("firstSeenAt", json!("ASC"))]);
    let s2 = object([("lastSeenAt", json!("DESC"))]);
    let limit = u32::try_from(SECURITY_CASE_MATCHES_MAX_DETECTIONS).unwrap_or(5);

    let (opening_res, latest_res) = tokio::join!(
        service.find_by(tbl, q1, Some(&sel), Some(&s1), 0, 1, props, false),
        service.find_by(tbl, q2, Some(&sel), Some(&s2), 0, limit, props, false),
    );
    let opening = opening_res?.rows;
    let latest = latest_res?.rows;

    let mut picked = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for row in opening.into_iter().chain(latest.into_iter()) {
        if picked.len() >= SECURITY_CASE_MATCHES_MAX_DETECTIONS {
            break;
        }
        let Some(id) = id_of(&row, "_id") else {
            continue;
        };
        if seen.insert(id) {
            picked.push(row);
        }
    }
    Ok(picked)
}

async fn read_rules(
    service: &PgService,
    project_id: Uuid,
    rule_ids: &[String],
    props: &InteractionProps,
) -> Result<Vec<PgRow>, DbError> {
    if rule_ids.is_empty() {
        return Ok(Vec::new());
    }
    let tbl = table("DetectionRule")?;
    let query = object([
        ("projectId", json!(project_id.to_string())),
        ("_id", json!({ "_type": "Includes", "value": rule_ids })),
    ]);
    let sel = select(&[
        "_id",
        "name",
        "description",
        "sigmaRuleYaml",
        "isEnabled",
        "isRealTime",
        "groupByField",
        "distinctCountField",
        "matchCountThreshold",
        "evaluationIntervalInMinutes",
        "responseSteps",
    ]);
    let limit = u32::try_from(rule_ids.len()).unwrap_or(5);
    service
        .find_by(tbl, query, Some(&sel), None, 0, limit, props, false)
        .await
        .map(|f| f.rows)
}

/// Reason a proxy is not vouched for (`readUnvouchedProxyReason`).
pub fn read_unvouched_proxy_reason(
    forwarding: &UnvouchedForwarding,
    proxies: Option<&TrustedProxies>,
) -> UnvouchedProxyReason {
    let hop = forwarding.hop.trim();
    if hop.is_empty() {
        return UnvouchedProxyReason::Unnamed;
    }
    if is_untrusted_proxy_address(hop, proxies) {
        return UnvouchedProxyReason::PassesOn;
    }
    if get_security_address_scope(hop) == Some(SecurityAddressScope::Public) {
        UnvouchedProxyReason::NotTrusted
    } else {
        UnvouchedProxyReason::PrivateUnlisted
    }
}

/// Computes `unvouchedAddresses` from matched events (`readCaseUnvouchedAddresses`).
pub fn read_case_unvouched_addresses(
    matches: &SecurityCaseMatchesJson,
    proxies: Option<&TrustedProxies>,
) -> Vec<SecurityCaseUnvouchedAddressJson> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();

    for detection in &matches.detections {
        for ev in &detection.events {
            if out.len() >= SECURITY_CASE_MATCHES_MAX_UNVOUCHED_ADDRESSES {
                return out;
            }
            let Some(obj) = ev.as_object() else {
                continue;
            };
            let principal_ip = obj
                .get("principalIp")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let Some(address) = canonical_address(principal_ip) else {
                continue;
            };
            if seen.contains(&address) {
                continue;
            }
            let Some(attrs) = obj.get("attributes").and_then(Value::as_object) else {
                continue;
            };
            if let Some(forwarding) = read_unvouched_forwarding(attrs, proxies) {
                seen.insert(address.clone());
                let reason = read_unvouched_proxy_reason(&forwarding, proxies);
                out.push(SecurityCaseUnvouchedAddressJson {
                    address,
                    proxy: forwarding.hop,
                    reason,
                });
            }
        }
    }

    out
}

/// Enriches `matches` with `unvouchedAddresses` using the project's current trusted proxies
/// (`SecurityCaseContextAPI.withUnvouchedAddresses`, `#11498`).
pub async fn with_unvouched_addresses(
    pool: &PgPool,
    policy: &SsrfPolicy,
    project_id: Uuid,
    mut matches: SecurityCaseMatchesJson,
) -> SecurityCaseMatchesJson {
    let (sources, is_complete) = read_trusted_proxy_sources(pool, policy, project_id).await;
    if !is_complete {
        tracing::warn!(
            %project_id,
            "SecurityCaseContextAPI: could not read all trusted proxies of project to classify unvouched addresses"
        );
        return matches;
    }
    let proxies = sources.proxies();
    matches.unvouched_addresses = Some(read_case_unvouched_addresses(&matches, Some(&proxies)));
    matches
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security::sigma::rule::parse_rule;

    #[test]
    fn sigma_look_for_and_guidance_match_node_rules() {
        let yaml = r#"
title: Path traversal probe
status: stable
description: Detects directory traversal attempts
references:
  - https://owasp.org/www-community/attacks/Path_Traversal
  - ftp://ignored.example/ref
  - https://owasp.org/www-community/attacks/Path_Traversal
falsepositives:
  - Unknown
  - Security scanners
  - security scanners
logsource:
  category: webserver
detection:
  selection:
    className: HTTP Activity
    targetResource|contains:
      - '../'
      - '/etc/passwd'
    url.original: 'cmd*.exe /c'
  filter:
    targetResource|contains:
      - '/health'
  condition: selection and not filter
"#;
        let guidance = read_sigma_rule_guidance(yaml);
        assert_eq!(guidance.false_positives, vec!["Security scanners"]);
        assert_eq!(
            guidance.references,
            vec!["https://owasp.org/www-community/attacks/Path_Traversal"]
        );

        let parsed = parse_rule(yaml);
        assert!(parsed.is_ok(), "parse failed: {parsed:?}");
        if let Ok(rule) = parsed {
            let look_for = get_sigma_rule_look_for(&[&rule]);
            // className is a category field (excluded); filter is negated (excluded).
            assert!(!look_for.iter().any(|l| l.field == "className"));
            assert!(!look_for
                .iter()
                .flat_map(|l| l.values.iter())
                .any(|v| v == "/health"));
            let target = look_for.iter().find(|l| l.field == "targetResource");
            assert!(target.is_some());
            if let Some(target) = target {
                assert_eq!(target.values, vec!["../", "/etc/passwd"]);
            }
            let url_field = look_for.iter().find(|l| l.field == "url.original");
            assert!(url_field.is_some());
            if let Some(url_field) = url_field {
                assert_eq!(url_field.values, vec!["cmd", ".exe /c"]);
            }
        }
    }

    #[test]
    fn kept_event_readability_respects_service_and_excluded_lists() {
        let all = TelemetryServiceFilter::default();
        assert!(is_kept_event_readable("svc-1", &all));
        assert!(is_kept_event_readable("", &all));

        let scoped = TelemetryServiceFilter {
            service_ids: Some(vec!["svc-1".to_string()]),
            excluded_service_ids: None,
        };
        assert!(is_kept_event_readable("SVC-1", &scoped));
        assert!(!is_kept_event_readable("svc-2", &scoped));
        assert!(!is_kept_event_readable("", &scoped));

        let excluded = TelemetryServiceFilter {
            service_ids: None,
            excluded_service_ids: Some(vec!["svc-bad".to_string()]),
        };
        assert!(!is_kept_event_readable("svc-bad", &excluded));
        assert!(is_kept_event_readable("svc-good", &excluded));
    }
}
