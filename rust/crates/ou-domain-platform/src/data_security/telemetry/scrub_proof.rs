//! Telemetry scrub rule planner, ClickHouse verifier/prover, and rule merger (Node's
//! `TelemetryScrubPlanner.ts`, `TelemetryScrubProof.ts`, `TelemetryScrubPlan.ts`,
//! `TelemetryScrubMerge.ts`, and `ScrubRuleProof.ts` at `9d77202ce4e`).
//!
//! Before offering or creating a log/trace scrub rule for a telemetry finding, generates
//! candidates from narrowest to broadest and verifies each on copies of the finding's own kept
//! records plus recent records from ClickHouse through `ou_telemetry::pipelines` (the exact
//! engines ingest runs). Only counts leave this module; never raw telemetry values.

use super::occurrences::{
    build_occurrence_matcher, build_telemetry_occurrence_statement, get_occurrence_read_limit,
    get_occurrence_window, plan_occurrence_read, OccurrencePairsColumn, OccurrencePlan,
    OccurrenceRead, OccurrenceStatementInput,
};
use super::sample_record::read_finding_sample_records;
use super::scanner::{
    from_raw_json_value, read_events, read_pairs, read_telemetry_record_values, read_text,
    TelemetryReadWindow, TelemetrySampleCaps, TelemetrySampleSource,
};
use crate::data_security::content_scan::setup::ScanSetup;
use crate::data_security::scrub_pattern_of_data_type::build_scrub_pattern_for_data_type;
use crate::data_security::telemetry_scrub_coverage::{
    scrub_rule_fingerprint, ScrubRuleFingerprintInput,
};
use crate::data_security::telemetry_scrub_target::{ScrubRuleSignal, ScrubTarget, ScrubbedField};
use crate::drop_filter_impact::{security_events_sources, Signal};
use crate::scrub_rule_readers::{
    compile_scrub_rule_reading, find_security_events_losses, ScrubRuleReading, SecurityEventsNeed,
    CORRELATION_ID_ATTRIBUTE_KEYS,
};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_data_classifier::content_fields::FindingSampleRecord;
use ou_data_classifier::custom_data_type_detector::{
    is_custom_data_type_id, CUSTOM_DATA_TYPE_ID_PREFIX,
};
use ou_data_classifier::data_confidence::DataConfidence;
use ou_data_classifier::data_type_catalog::built_in_data_type;
use ou_data_classifier::detectors::built_in_detectors_of;
use ou_data_classifier::field_classifier::{classify_field_with, FieldOptions};
use ou_data_classifier::field_name_hints::hinted_data_type_ids;
use ou_data_classifier::js::JsString;
use ou_data_classifier::FieldValue;
use ou_database_agent::js::{is_js_uuid, js_trim};
use ou_database_agent::rows::js_date_parse;
use ou_db_ch::{ClickHouseClient, QuerySettings, SettingValue, Statement, TimeoutOverflowMode};
use ou_model_hooks::linear_pattern::check_scrub_rule_custom_regex;
use ou_telemetry::otlp_codec::{LogItemV3, MetricItemV3, ScalarEntityKeys, SpanItemV3};
use ou_telemetry::pipelines::{
    compared_scrub_rule_key, compile_scrub_rules, is_sensitive_attribute_key, scrub_replay_tags,
    CompiledScrubRule, LogScrubRuleService, MetricFilterCheckOn, MetricFilterCombinator,
    MetricFilterConditionType, MetricPipelineRule, MetricPipelineRuleService,
    MetricPipelineRuleType, MetricRuleFilter, ScrubActionType, ScrubFieldsTarget, ScrubPatternType,
    ScrubRule, ScrubRuleKeyMatcher, ScrubSidecars, TraceScrubRuleService, SCRUB_REDACTED_TEXT,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// Current proof schema version (`SCRUB_RULE_PROOF_VERSION`).
pub const SCRUB_RULE_PROOF_VERSION: u32 = 1;
/// Maximum overreach share allowed to run automatically (`SCRUB_OVERREACH_TO_RUN_ALONE`).
pub const SCRUB_OVERREACH_TO_RUN_ALONE: f64 = 0.0;
/// Maximum overreach share allowed to offer a pattern candidate (`SCRUB_OVERREACH_TO_OFFER`).
pub const SCRUB_OVERREACH_TO_OFFER: f64 = 0.05;
/// Maximum custom regex pattern length (`MAX_SCRUB_PATTERN_LENGTH`).
pub const MAX_SCRUB_PATTERN_LENGTH: usize = 500;

const PERSONAL_DATA_CATEGORIES: &[&str] = &[
    "Contact and identity",
    "Government ID",
    "Financial",
    "Health",
    "Special category",
];

const HASH_TOKEN_PREFIX: &str = "[HASHED:";
const HASH_TOKEN_SUFFIX: &str = "]";
const HASH_TOKEN_HEX_LEN: usize = 16;
const LEGACY_HASH_TOKEN_HEX_LEN: usize = 8;

/// Categories of scrub rule candidate (`ScrubRuleSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScrubRuleSource {
    TypePattern,
    ProjectTypePattern,
    ContextPattern,
    NamedKeys,
    SensitiveKeys,
    OneUptimeAi,
}

/// Overreach bucket (`ScrubOverreach`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScrubOverreach {
    None,
    Some,
    TooMuch,
}

/// Evaluates an overreach ratio against the Node thresholds (`getScrubOverreach`).
pub fn get_scrub_overreach(share: f64) -> ScrubOverreach {
    if share <= SCRUB_OVERREACH_TO_RUN_ALONE {
        ScrubOverreach::None
    } else if share <= SCRUB_OVERREACH_TO_OFFER {
        ScrubOverreach::Some
    } else {
        ScrubOverreach::TooMuch
    }
}

/// Share of other values at the place changed by the rule (`getScrubOverreachShare`).
#[allow(clippy::cast_precision_loss)]
pub fn scrub_overreach_share(proof: &StoredScrubRuleProof) -> f64 {
    if proof.other_values > 0 {
        proof.other_values_changed as f64 / proof.other_values as f64
    } else {
        0.0
    }
}

fn counted_word(count: u64, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {many}")
    }
}

/// A proof in one sentence (`describeScrubRuleProof`): counts only, never a value.
pub fn describe_scrub_rule_proof(proof: &StoredScrubRuleProof) -> String {
    let read = format!(
        "{}{}",
        counted_word(proof.records_read, "record", "records"),
        if proof.finding_records_read > 0 {
            format!(", {} of them the finding's own", proof.finding_records_read)
        } else {
            String::new()
        }
    );
    let hid = if proof.values_still_with_data == 0 {
        if proof.values_with_data == 1 {
            "it hid the data in the 1 value that held it".to_string()
        } else {
            format!(
                "it hid the data in all {} values that held it",
                proof.values_with_data
            )
        }
    } else {
        format!(
            "it left the data in {} of the {} that held it",
            proof.values_still_with_data,
            counted_word(proof.values_with_data, "value", "values")
        )
    };
    let others = if proof.other_values > 0 {
        if proof.other_values_changed == 0 {
            format!(
                "changed none of the {} at its place",
                counted_word(proof.other_values, "other value", "other values")
            )
        } else {
            format!(
                "also changed {} of the {} at its place",
                proof.other_values_changed,
                counted_word(proof.other_values, "other value", "other values")
            )
        }
    } else {
        "there were no other values at its place to change".to_string()
    };
    format!("Proven on {read}: {hid}, and {others}.")
}

/// One place proven by a scrub rule (`ScrubRuleProofPlace`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredScrubRuleProofPlace {
    pub data_type_id: String,
    pub location: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finding_id: Option<String>,
}

/// Full proof JSON persisted on `LogScrubRule.proof` / `TraceScrubRule.proof` (`ScrubRuleProof`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredScrubRuleProof {
    pub version: u32,
    pub proven_at: String,
    pub fingerprint: String,
    pub places: Vec<StoredScrubRuleProofPlace>,
    pub finding_records_read: u64,
    pub records_read: u64,
    pub values_with_data: u64,
    pub values_still_with_data: u64,
    pub other_values: u64,
    pub other_values_changed: u64,
}

/// Compact counts returned in `scrub-impact` (`DataSecurityScrubProofSummary`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrubProofSummary {
    pub records_read: u64,
    pub finding_records_read: u64,
    pub values_with_data: u64,
    pub values_still_with_data: u64,
    pub other_values: u64,
    pub other_values_changed: u64,
}

impl From<&StoredScrubRuleProof> for ScrubProofSummary {
    fn from(proof: &StoredScrubRuleProof) -> Self {
        Self {
            records_read: proof.records_read,
            finding_records_read: proof.finding_records_read,
            values_with_data: proof.values_with_data,
            values_still_with_data: proof.values_still_with_data,
            other_values: proof.other_values,
            other_values_changed: proof.other_values_changed,
        }
    }
}

/// Project custom data type metadata needed by the scrub rule planner (`ProjectDataTypePattern`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectDataTypePattern {
    pub category: Option<String>,
    pub pattern: Option<String>,
    pub ignore_case: bool,
}

/// Candidate rule generated before verification (`ScrubRuleCandidate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrubRuleCandidate {
    pub source: ScrubRuleSource,
    pub signal: ScrubRuleSignal,
    pub pattern_type: String,
    pub custom_regex: Option<String>,
    pub attribute_keys: Vec<String>,
    pub scrub_action: String,
    pub fields_to_scrub: String,
    pub hashes_for_security_events: bool,
}

/// Finding fields needed by the planner (`ScrubPlanFinding`).
#[derive(Debug, Clone)]
pub struct ScrubPlanFinding<'a> {
    pub data_type_id: &'a str,
    pub data_category: Option<&'a str>,
    pub location: &'a str,
    pub target: &'a ScrubTarget,
    pub project_type: Option<&'a ProjectDataTypePattern>,
}

/// Finding record loaded for proof verification (`ScrubPlanFindingRecord`).
#[derive(Debug, Clone)]
pub struct ScrubPlanFindingRecord {
    pub finding_id: String,
    pub kind: String,
    pub data_type_id: String,
    pub data_category: Option<String>,
    pub location: String,
    pub target: ScrubTarget,
    pub sample_records: Vec<FindingSampleRecord>,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub project_type: Option<ProjectDataTypePattern>,
    pub is_found_by_model: bool,
    pub is_found_by_context: Option<bool>,
    pub ai_scrub_rule_input_hash: Option<String>,
    pub ai_scrub_rules: Option<Value>,
}

/// Finding inputs to [`prove_scrub_rule`] (`ScrubProofFinding`).
#[derive(Debug, Clone)]
pub struct ScrubProofFinding<'a> {
    pub finding_id: Option<&'a str>,
    pub kind: &'a str,
    pub data_type_id: &'a str,
    pub location: &'a str,
    pub sample_records: &'a [FindingSampleRecord],
    pub last_seen_at: Option<DateTime<Utc>>,
    pub is_found_by_model: bool,
}

/// Rule inputs to [`prove_scrub_rule`] (`ScrubProofRule`).
#[derive(Debug, Clone)]
pub struct ScrubProofRule<'a> {
    pub signal: ScrubRuleSignal,
    pub pattern_type: &'a str,
    pub custom_regex: Option<&'a str>,
    pub attribute_keys: &'a [String],
    pub scrub_action: &'a str,
    pub fields_to_scrub: &'a str,
    pub service_id: &'a str,
}

/// Reason a proof could not run (`ScrubProofFailure`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrubProofFailure {
    NotProvable,
    CouldNotRead,
    NothingToProveOn,
    RuleScrubsNothing,
    ModelUnavailable,
}

impl ScrubProofFailure {
    pub const fn is_unprovable(self) -> bool {
        matches!(
            self,
            Self::NotProvable
                | Self::CouldNotRead
                | Self::NothingToProveOn
                | Self::ModelUnavailable
        )
    }
}

/// Outcome of verifying one rule candidate (`ScrubProofOutcome`).
#[derive(Debug, Clone)]
pub struct ScrubProofOutcome {
    pub proof: StoredScrubRuleProof,
    pub covers: bool,
    pub overreach: f64,
    pub failure: Option<ScrubProofFailure>,
}

/// Candidate paired with its verification outcome (`ProvenScrubCandidate`).
#[derive(Debug, Clone)]
pub struct ProvenScrubCandidate {
    pub candidate: ScrubRuleCandidate,
    pub outcome: ScrubProofOutcome,
    pub overreach: ScrubOverreach,
}

/// Final planner + verifier result (`ScrubRulePlanOfFinding`).
#[derive(Debug, Clone)]
pub struct ScrubRulePlanOfFinding {
    pub chosen: Option<ProvenScrubCandidate>,
    pub is_proven: bool,
    pub tried: Vec<ProvenScrubCandidate>,
}

/// Whether `value` contains a scrub placeholder (`isScrubPlaceholder`).
pub fn is_scrub_placeholder(value: &str) -> bool {
    if value.is_empty() {
        return false;
    }
    if value.contains(SCRUB_REDACTED_TEXT) || value.contains("***") {
        return true;
    }
    holds_scrub_hash_token(value)
}

fn is_lower_hex_byte(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

fn is_hash_token_at(text: &str, start: usize, hex_len: usize) -> bool {
    let hex_start = start + HASH_TOKEN_PREFIX.len();
    let hex_end = hex_start + hex_len;
    if !text.is_char_boundary(hex_start) || !text.is_char_boundary(hex_end) {
        return false;
    }
    if !text[hex_end..].starts_with(HASH_TOKEN_SUFFIX) {
        return false;
    }
    text.as_bytes()[hex_start..hex_end]
        .iter()
        .all(|&b| is_lower_hex_byte(b))
}

fn holds_scrub_hash_token(text: &str) -> bool {
    let mut from = 0usize;
    while let Some(offset) = text[from..].find(HASH_TOKEN_PREFIX) {
        let start = from + offset;
        if is_hash_token_at(text, start, HASH_TOKEN_HEX_LEN)
            || is_hash_token_at(text, start, LEGACY_HASH_TOKEN_HEX_LEN)
        {
            return true;
        }
        from = start + 1;
        while from < text.len() && !text.is_char_boundary(from) {
            from += 1;
        }
    }
    false
}

/// Category of a finding (`getScrubFindingCategory`).
pub fn scrub_finding_category<'a>(finding: &ScrubPlanFinding<'a>) -> &'a str {
    if let Some(cat) = finding.data_category.filter(|c| !c.is_empty()) {
        return cat;
    }
    if let Some(cat) = finding
        .project_type
        .and_then(|pt| pt.category.as_deref())
        .filter(|c| !c.is_empty())
    {
        return cat;
    }
    built_in_data_type(finding.data_type_id)
        .map(|info| info.category)
        .unwrap_or("")
}

/// Whether a finding belongs to `Secrets and credentials` (`isSecretFinding`).
pub fn is_secret_finding(finding: &ScrubPlanFinding<'_>) -> bool {
    scrub_finding_category(finding) == "Secrets and credentials"
}

/// Scrub action chosen from a finding's data category (`getScrubActionOfCategory`).
pub fn scrub_action_of_category(category: &str) -> &'static str {
    if PERSONAL_DATA_CATEGORIES.contains(&category) {
        "mask"
    } else {
        "redact"
    }
}

/// Target record parts for a scrub target (`getFieldsToScrubOfTarget`).
pub const fn fields_to_scrub_of_target(target: &ScrubTarget) -> &'static str {
    match target.signal {
        ScrubRuleSignal::Log => match target.field {
            ScrubbedField::Body => "body",
            _ => "attributes",
        },
        ScrubRuleSignal::Trace => match target.field {
            ScrubbedField::Events => "events",
            ScrubbedField::Name => "name",
            _ => "attributes",
        },
        ScrubRuleSignal::Metric => "attributes",
    }
}

/// Attribute key targeted by a finding, excluding correlation IDs (`getAttributeKeyOfTarget`).
pub fn attribute_key_of_target(target: &ScrubTarget) -> Option<&str> {
    let key = target.key.as_deref()?;
    if !matches!(
        target.field,
        ScrubbedField::Attributes | ScrubbedField::Events
    ) {
        return None;
    }
    if target.field == ScrubbedField::Attributes && CORRELATION_ID_ATTRIBUTE_KEYS.contains(&key) {
        return None;
    }
    Some(key)
}

/// Built-in log/trace scrub pattern type for a data type (`PATTERN_TYPE_OF_DATA_TYPE`).
pub fn built_in_pattern_type_of_data_type(data_type_id: &str) -> Option<&'static str> {
    Some(match data_type_id {
        "email-address" => "email",
        "credit-card-number" => "creditCard",
        "us-ssn" => "ssn",
        "phone-number" => "phoneNumber",
        "ip-address" => "ipAddress",
        "postal-code" => "postalCode",
        "geolocation" => "coordinates",
        _ => return None,
    })
}

/// Checks whether an IP Address Redact rule would take client addresses away from Security Events
/// (`isAddressLostToSecurityEvents`).
pub fn is_address_lost_to_security_events(
    signal: ScrubRuleSignal,
    fields_to_scrub: &str,
    service_id: Option<&str>,
    sources: &[&str],
) -> bool {
    if sources.is_empty() {
        return false;
    }
    let reader_signal = match signal {
        ScrubRuleSignal::Log => Signal::Log,
        ScrubRuleSignal::Trace => Signal::Trace,
        ScrubRuleSignal::Metric => return false,
    };
    let compiled = compile_scrub_rule_reading(
        ScrubRuleReading {
            signal: reader_signal,
            pattern_type: "ipAddress".to_string(),
            custom_regex: None,
            scrub_action: Some("redact".to_string()),
            fields_to_scrub: Some(fields_to_scrub.to_string()),
            service_id: service_id
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty()),
            data_type_id: None,
            attribute_keys: Vec::new(),
        },
        &HashSet::new(),
    );
    find_security_events_losses(&compiled, sources).contains(&SecurityEventsNeed::ClientAddresses)
}

/// Converts a custom data type's regex to a scrub rule pattern (`toScrubPatternOfProjectType`).
pub fn to_scrub_pattern_of_project_type(
    project_type: Option<&ProjectDataTypePattern>,
) -> Option<String> {
    let pt = project_type?;
    let pattern = js_trim(pt.pattern.as_deref().unwrap_or_default());
    if pattern.is_empty() {
        return None;
    }
    let piece = if pt.ignore_case {
        format!("(?i:{pattern})")
    } else {
        pattern.to_string()
    };
    if piece.encode_utf16().count() <= MAX_SCRUB_PATTERN_LENGTH
        && check_scrub_rule_custom_regex(Some(&piece)).is_none()
    {
        Some(piece)
    } else {
        None
    }
}

/// Builds the context-shape regex for data types told apart only by context, restricted to the
/// single attribute (`buildContextShapePattern`).
pub fn build_context_shape_pattern(data_type_id: &str) -> Option<String> {
    let mut pieces: Vec<String> = Vec::new();
    for detector in built_in_detectors_of(data_type_id) {
        if !detector.requires_context() {
            continue;
        }
        let (source, flags) = detector.pattern();
        let mut modifiers = String::new();
        let mut ok = true;
        for flag in flags.chars() {
            match flag {
                'g' | 'd' => {}
                'i' | 'm' | 's' => modifiers.push(flag),
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        let piece = if modifiers.is_empty() {
            source.to_string()
        } else {
            format!("(?{modifiers}:{source})")
        };
        if check_scrub_rule_custom_regex(Some(&piece)).is_none() && !pieces.contains(&piece) {
            pieces.push(piece);
        }
    }
    if pieces.is_empty() {
        return None;
    }
    let pattern = if pieces.len() == 1 {
        pieces.into_iter().next().unwrap_or_default()
    } else {
        pieces
            .into_iter()
            .map(|p| format!("(?:{p})"))
            .collect::<Vec<_>>()
            .join("|")
    };
    if pattern.encode_utf16().count() <= MAX_SCRUB_PATTERN_LENGTH
        && check_scrub_rule_custom_regex(Some(&pattern)).is_none()
    {
        Some(pattern)
    } else {
        None
    }
}

/// Generates scrub rule candidates from narrowest to broadest (`planScrubRuleCandidates`).
pub fn plan_scrub_rule_candidates(
    finding: &ScrubPlanFinding<'_>,
    se_sources: &[&str],
    service_id: Option<&str>,
) -> Vec<ScrubRuleCandidate> {
    let signal = finding.target.signal;
    if signal == ScrubRuleSignal::Metric {
        return Vec::new();
    }
    let category = scrub_finding_category(finding);
    if category == "Business confidential" {
        return Vec::new();
    }

    let info = built_in_data_type(finding.data_type_id);
    let fields_to_scrub = fields_to_scrub_of_target(finding.target);
    let attr_key = attribute_key_of_target(finding.target);
    let action = scrub_action_of_category(category);
    let mut candidates = Vec::new();

    // 1. Built-in pattern type.
    if let Some(built_in) = built_in_pattern_type_of_data_type(finding.data_type_id) {
        let hashes = built_in == "ipAddress"
            && is_address_lost_to_security_events(signal, fields_to_scrub, service_id, se_sources);
        let scrub_action = if hashes {
            "hash"
        } else if built_in == "ipAddress" {
            "redact"
        } else {
            action
        };
        candidates.push(ScrubRuleCandidate {
            source: ScrubRuleSource::TypePattern,
            signal,
            pattern_type: built_in.to_string(),
            custom_regex: None,
            attribute_keys: Vec::new(),
            scrub_action: scrub_action.to_string(),
            fields_to_scrub: fields_to_scrub.to_string(),
            hashes_for_security_events: hashes,
        });
    } else if is_custom_data_type_id(finding.data_type_id) {
        // 2. Project custom data type pattern.
        if let Some(pattern) = to_scrub_pattern_of_project_type(finding.project_type) {
            candidates.push(ScrubRuleCandidate {
                source: ScrubRuleSource::ProjectTypePattern,
                signal,
                pattern_type: "custom".to_string(),
                custom_regex: Some(pattern),
                attribute_keys: attr_key.map(|k| vec![k.to_string()]).unwrap_or_default(),
                scrub_action: action.to_string(),
                fields_to_scrub: fields_to_scrub.to_string(),
                hashes_for_security_events: false,
            });
        }
    } else if info.is_some_and(|d| !d.is_found_by_name) {
        if let Some(pattern) = build_scrub_pattern_for_data_type(finding.data_type_id) {
            candidates.push(ScrubRuleCandidate {
                source: ScrubRuleSource::TypePattern,
                signal,
                pattern_type: "custom".to_string(),
                custom_regex: Some(pattern),
                attribute_keys: Vec::new(),
                scrub_action: action.to_string(),
                fields_to_scrub: fields_to_scrub.to_string(),
                hashes_for_security_events: false,
            });
        } else if let Some(key) = attr_key {
            // 3. Context-shape pattern restricted to the attribute.
            if let Some(shape) = build_context_shape_pattern(finding.data_type_id) {
                candidates.push(ScrubRuleCandidate {
                    source: ScrubRuleSource::ContextPattern,
                    signal,
                    pattern_type: "custom".to_string(),
                    custom_regex: Some(shape),
                    attribute_keys: vec![key.to_string()],
                    scrub_action: action.to_string(),
                    fields_to_scrub: fields_to_scrub.to_string(),
                    hashes_for_security_events: false,
                });
            }
        }
    }

    // 4. Named Attributes (whole attribute).
    if let Some(key) = attr_key {
        let named_fields = match signal {
            ScrubRuleSignal::Log => "attributes",
            ScrubRuleSignal::Trace if finding.target.field == ScrubbedField::Events => "events",
            _ => "attributes",
        };
        candidates.push(ScrubRuleCandidate {
            source: ScrubRuleSource::NamedKeys,
            signal,
            pattern_type: "namedKeys".to_string(),
            custom_regex: None,
            attribute_keys: vec![key.to_string()],
            scrub_action: action.to_string(),
            fields_to_scrub: named_fields.to_string(),
            hashes_for_security_events: false,
        });

        // 5. Sensitive Attribute Keys denylist.
        if is_sensitive_attribute_key(key)
            && matches!(
                finding.target.field,
                ScrubbedField::Attributes | ScrubbedField::Events
            )
        {
            candidates.push(ScrubRuleCandidate {
                source: ScrubRuleSource::SensitiveKeys,
                signal,
                pattern_type: "sensitiveKeys".to_string(),
                custom_regex: None,
                attribute_keys: Vec::new(),
                scrub_action: "redact".to_string(),
                fields_to_scrub: if signal == ScrubRuleSignal::Log {
                    "attributes".to_string()
                } else {
                    "all".to_string()
                },
                hashes_for_security_events: false,
            });
        }
    }

    candidates
}

/// Picks the best unproven fallback candidate (`pickUnprovenScrubRuleCandidate`).
pub fn pick_unproven_scrub_rule_candidate(
    candidates: &[ScrubRuleCandidate],
    finding: &ScrubPlanFinding<'_>,
) -> Option<ScrubRuleCandidate> {
    if is_secret_finding(finding) {
        if let Some(named) = candidates
            .iter()
            .find(|c| c.source == ScrubRuleSource::NamedKeys)
        {
            return Some(named.clone());
        }
    }
    candidates.first().cloned()
}

/// Checks if a plan can be proven on ClickHouse records (`isProvablePlan`).
fn is_provable_plan(plan: &OccurrencePlan) -> bool {
    match plan.source {
        TelemetrySampleSource::Logs
        | TelemetrySampleSource::Traces
        | TelemetrySampleSource::AiConversations
        | TelemetrySampleSource::Exceptions
        | TelemetrySampleSource::RumLogs
        | TelemetrySampleSource::RumSpans => true,
        TelemetrySampleSource::RumSessions => matches!(
            plan.read,
            OccurrenceRead::Pairs {
                column: OccurrencePairsColumn::Tags,
                ..
            }
        ),
        TelemetrySampleSource::Metrics => false,
    }
}

fn empty_proof(
    fingerprint: String,
    places: Vec<StoredScrubRuleProofPlace>,
    now: DateTime<Utc>,
) -> StoredScrubRuleProof {
    StoredScrubRuleProof {
        version: SCRUB_RULE_PROOF_VERSION,
        proven_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
        fingerprint,
        places,
        finding_records_read: 0,
        records_read: 0,
        values_with_data: 0,
        values_still_with_data: 0,
        other_values: 0,
        other_values_changed: 0,
    }
}

fn failed_outcome(proof: StoredScrubRuleProof, failure: ScrubProofFailure) -> ScrubProofOutcome {
    ScrubProofOutcome {
        proof,
        covers: false,
        overreach: 0.0,
        failure: Some(failure),
    }
}

fn place_of(finding: &ScrubProofFinding<'_>) -> StoredScrubRuleProofPlace {
    StoredScrubRuleProofPlace {
        data_type_id: finding.data_type_id.to_string(),
        location: finding.location.to_string(),
        kind: finding.kind.to_string(),
        finding_id: finding.finding_id.map(str::to_string),
    }
}

fn proof_query_settings() -> QuerySettings {
    let mut additional = BTreeMap::new();
    additional.insert(
        "max_result_bytes".to_string(),
        SettingValue::Int(64 * 1024 * 1024),
    );
    QuerySettings {
        max_execution_time_secs: Some(20),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        bound_scan_memory: true,
        additional_settings: additional,
        ..QuerySettings::default()
    }
}

/// Cache of ClickHouse statements executed during one finding's proof loop
/// (`readEachStatementOnce`).
#[derive(Debug, Default)]
pub struct ProofRowCache {
    cached: HashMap<String, Result<Vec<Map<String, Value>>, String>>,
}

impl ProofRowCache {
    async fn query(
        &mut self,
        clickhouse: &ClickHouseClient,
        source: TelemetrySampleSource,
        statement: &Statement,
    ) -> Result<Vec<Map<String, Value>>, String> {
        let key = format!(
            "{}|{}|{:?}",
            source.as_str(),
            statement.sql,
            statement.params
        );
        if let Some(existing) = self.cached.get(&key) {
            return existing.clone();
        }
        let settings = proof_query_settings();
        let res = clickhouse
            .query_statement_json_values(statement, &settings)
            .await
            .map(|rows| {
                rows.into_iter()
                    .filter_map(|v| match v {
                        Value::Object(map) => Some(map),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
            .map_err(|e| e.to_string());
        self.cached.insert(key, res.clone());
        res
    }
}

fn row_identity_key(row: &Map<String, Value>) -> String {
    json!([
        row.get("recordTime").cloned().unwrap_or(Value::Null),
        read_text(row.get("readLogId")),
        read_text(row.get("readTraceId")),
        read_text(row.get("readSpanId")),
        read_text(row.get("readSessionId")),
    ])
    .to_string()
}

struct LoadedProofRows {
    rows: Vec<Map<String, Value>>,
    finding_records_read: u64,
}

#[allow(clippy::too_many_arguments)]
async fn load_proof_rows(
    clickhouse: &ClickHouseClient,
    cache: &mut ProofRowCache,
    project_id: Uuid,
    plan: &OccurrencePlan,
    owner_id: &str,
    finding: &ScrubProofFinding<'_>,
    caps: TelemetrySampleCaps,
    now: DateTime<Utc>,
) -> Option<LoadedProofRows> {
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    let mut finding_records_read = 0u64;

    if !finding.sample_records.is_empty() {
        let times: Vec<i64> = finding
            .sample_records
            .iter()
            .filter_map(|r| js_date_parse(&r.time))
            .collect();
        if let (Some(&min_ms), Some(&max_ms)) = (times.iter().min(), times.iter().max()) {
            if let (Some(since), Some(until)) = (
                DateTime::<Utc>::from_timestamp_millis(min_ms),
                DateTime::<Utc>::from_timestamp_millis(max_ms.saturating_add(1)),
            ) {
                let stmt = build_telemetry_occurrence_statement(&OccurrenceStatementInput {
                    window: TelemetryReadWindow {
                        project_id,
                        since,
                        until,
                    },
                    plan,
                    owner_id,
                    limit: get_occurrence_read_limit(plan, finding.sample_records),
                    caps,
                    records: finding.sample_records,
                    prefilter: None,
                    service_version: None,
                    reads_service_version: false,
                });
                let kept_rows = match cache.query(clickhouse, plan.source, &stmt).await {
                    Ok(r) => r,
                    Err(error) => {
                        tracing::warn!(%project_id, owner_id, location = finding.location, %error, "DataSecurity: could not read kept records for scrub proof");
                        return None;
                    }
                };
                for row in kept_rows {
                    let key = row_identity_key(&row);
                    if seen.insert(key) {
                        rows.push(row);
                        finding_records_read += 1;
                    }
                }
            }
        }
    }

    let (since, until) = get_occurrence_window(now);
    let stmt = build_telemetry_occurrence_statement(&OccurrenceStatementInput {
        window: TelemetryReadWindow {
            project_id,
            since,
            until,
        },
        plan,
        owner_id,
        limit: get_occurrence_read_limit(plan, &[]),
        caps,
        records: &[],
        prefilter: None,
        service_version: None,
        reads_service_version: false,
    });
    let recent_rows = match cache.query(clickhouse, plan.source, &stmt).await {
        Ok(r) => r,
        Err(error) => {
            tracing::warn!(%project_id, owner_id, location = finding.location, %error, "DataSecurity: could not read recent records for scrub proof");
            return None;
        }
    };
    for row in recent_rows {
        let key = row_identity_key(&row);
        if seen.insert(key) {
            rows.push(row);
        }
    }

    Some(LoadedProofRows {
        rows,
        finding_records_read,
    })
}

fn compile_proof_rule(rule: &ScrubProofRule<'_>) -> Option<CompiledScrubRule> {
    let pattern_type: ScrubPatternType =
        serde_json::from_value(json!(js_trim(rule.pattern_type))).ok()?;
    let scrub_action: ScrubActionType =
        serde_json::from_value(json!(js_trim(rule.scrub_action))).ok()?;
    let fields_to_scrub: ScrubFieldsTarget = if js_trim(rule.fields_to_scrub).is_empty() {
        ScrubFieldsTarget::default()
    } else {
        serde_json::from_value(json!(js_trim(rule.fields_to_scrub))).ok()?
    };
    compile_scrub_rules(vec![ScrubRule {
        id: "00000000-0000-4000-8000-000000000000".to_string(),
        name: String::new(),
        pattern_type,
        custom_regex: rule.custom_regex.map(str::to_string),
        scrub_action,
        fields_to_scrub,
        service_id: (!rule.service_id.is_empty()).then(|| rule.service_id.to_string()),
        attribute_keys: rule.attribute_keys.to_vec(),
        sort_order: 0,
    }])
    .into_iter()
    .next()
}

/// Checks whether `value` could have been sent as a finite JSON number (`readAsSentNumber`).
pub fn read_as_sent_number(value: &str) -> Option<serde_json::Number> {
    if value.is_empty() || value.len() > 90 {
        return None;
    }
    let bytes = value.as_bytes();
    let mut i = 0usize;
    if bytes.first() == Some(&b'-') {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    if bytes[i] == b'0' {
        i += 1;
    } else if bytes[i].is_ascii_digit() {
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i - start > 41 {
            return None;
        }
    } else {
        return None;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start || i - start > 40 {
            return None;
        }
    }
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        i += 1;
        if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start || i - start > 3 {
            return None;
        }
    }
    if i != bytes.len() {
        return None;
    }
    let parsed: f64 = value.parse().ok()?;
    if !parsed.is_finite() {
        return None;
    }
    // Check JS round-trip string equivalence for integers and floats.
    if let Ok(int_val) = value.parse::<i64>() {
        if int_val.to_string() == value {
            return Some(serde_json::Number::from(int_val));
        }
    }
    if parsed.to_string() == value {
        return serde_json::Number::from_f64(parsed);
    }
    None
}

fn empty_span(project_id: &str, owner_id: &str) -> SpanItemV3 {
    SpanItemV3 {
        id: String::new(),
        created_at: String::new(),
        project_id: project_id.to_string(),
        primary_entity_id: owner_id.to_string(),
        primary_entity_type: None,
        start_time: String::new(),
        end_time: String::new(),
        start_time_unix_nano: 0,
        duration_unix_nano: 0,
        end_time_unix_nano: 0,
        trace_id: String::new(),
        span_id: String::new(),
        session_id: String::new(),
        parent_span_id: None,
        trace_state: None,
        attributes: BTreeMap::new(),
        attribute_keys: Vec::new(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        events: Vec::new(),
        links: Vec::new(),
        status_code: None,
        status_message: None,
        name: None,
        kind: None,
        has_exception: false,
        is_root_span: false,
        is_entry_span: false,
        is_llm_span: false,
        llm_system: None,
        llm_operation: None,
        llm_request_model: None,
        llm_response_model: None,
        llm_agent_name: None,
        llm_tool_name: None,
        llm_input_tokens: 0,
        llm_output_tokens: 0,
        llm_total_tokens: 0,
        llm_cost: 0.0,
        llm_conversation_id: String::new(),
        llm_user_id: None,
        llm_user_email: None,
        llm_team: None,
        llm_call_kind: String::new(),
        llm_issues: Vec::new(),
        llm_user_message_preview: String::new(),
        retention_date: String::new(),
    }
}

fn empty_log(project_id: &str, owner_id: &str) -> LogItemV3 {
    LogItemV3 {
        id: String::new(),
        created_at: String::new(),
        project_id: project_id.to_string(),
        primary_entity_id: owner_id.to_string(),
        primary_entity_type: None,
        time: String::new(),
        time_unix_nano: 0,
        severity_text: String::new(),
        severity_number: 0,
        attributes: BTreeMap::new(),
        attribute_keys: Vec::new(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        trace_id: None,
        span_id: None,
        session_id: String::new(),
        body: None,
        observed_time_unix_nano: None,
        dropped_attributes_count: None,
        flags: None,
        retention_date: String::new(),
    }
}

/// Checks whether a rule hides a numeric attribute value sent as a JSON number (`#11565`).
fn rule_keeps_number_at_key(
    project_id: &str,
    owner_id: &str,
    compiled: &CompiledScrubRule,
    place_key: &str,
    number: &serde_json::Number,
    encryption_secret: &str,
) -> bool {
    let mut check_rule = compiled.rule.clone();
    check_rule.fields_to_scrub = ScrubFieldsTarget::Attributes;
    let Some(recompiled) = compile_scrub_rules(vec![check_rule]).into_iter().next() else {
        return true;
    };
    let mut span = empty_span(project_id, owner_id);
    let mut attrs = Map::new();
    attrs.insert(place_key.to_string(), Value::Number(number.clone()));
    span.links.push(json!({ "attributes": attrs }));
    let mut sidecars = ScrubSidecars::default();
    TraceScrubRuleService::scrub_span(
        &mut span,
        &[recompiled],
        encryption_secret,
        Utc::now(),
        &mut sidecars,
    );
    span.links
        .first()
        .and_then(|l| l.get("attributes"))
        .and_then(|a| a.get(place_key))
        .is_some_and(|v| v == &Value::Number(number.clone()))
}

fn pairs_to_json(map: &BTreeMap<String, String>) -> Value {
    Value::Array(
        map.iter()
            .map(|(k, v)| Value::Array(vec![Value::String(k.clone()), Value::String(v.clone())]))
            .collect(),
    )
}

#[allow(clippy::too_many_arguments)]
fn scrub_row_for_proof(
    project_id: &str,
    owner_id: &str,
    source: TelemetrySampleSource,
    signal: ScrubRuleSignal,
    compiled: &CompiledScrubRule,
    place_key: Option<&str>,
    row: &Map<String, Value>,
    encryption_secret: &str,
) -> Map<String, Value> {
    let mut out = row.clone();
    let pairs_key = if source == TelemetrySampleSource::RumSessions {
        "readTags"
    } else {
        "readAttributes"
    };
    let orig_attrs: BTreeMap<String, String> = read_pairs(row.get(pairs_key)).into_iter().collect();

    if source == TelemetrySampleSource::RumSessions {
        let mut scrubbed = scrub_replay_tags(
            &orig_attrs,
            std::slice::from_ref(compiled),
            project_id,
            owner_id,
            encryption_secret,
        );
        if let Some(key) = place_key {
            if let Some(orig) = orig_attrs.get(key) {
                if let Some(num) = read_as_sent_number(orig) {
                    if rule_keeps_number_at_key(
                        project_id,
                        owner_id,
                        compiled,
                        key,
                        &num,
                        encryption_secret,
                    ) {
                        scrubbed.insert(key.to_string(), orig.clone());
                    }
                }
            }
        }
        out.insert("readTags".to_string(), pairs_to_json(&scrubbed));
        return out;
    }

    if signal == ScrubRuleSignal::Log {
        let mut log = empty_log(project_id, owner_id);
        log.attributes = orig_attrs.clone();
        if let Some(body) = row.get("readBody").and_then(Value::as_str) {
            log.body = Some(body.to_string());
        }
        let mut sidecars = ScrubSidecars::default();
        LogScrubRuleService::scrub_log(
            &mut log,
            std::slice::from_ref(compiled),
            encryption_secret,
            Utc::now(),
            &mut sidecars,
        );
        if let Some(key) = place_key {
            if let Some(orig) = orig_attrs.get(key) {
                if let Some(num) = read_as_sent_number(orig) {
                    if rule_keeps_number_at_key(
                        project_id,
                        owner_id,
                        compiled,
                        key,
                        &num,
                        encryption_secret,
                    ) {
                        log.attributes.insert(key.to_string(), orig.clone());
                    }
                }
            }
        }
        out.insert("readAttributes".to_string(), pairs_to_json(&log.attributes));
        if let Some(body) = log.body {
            out.insert("readBody".to_string(), Value::String(body));
        }
        return out;
    }

    if source == TelemetrySampleSource::Exceptions {
        // An exception is a copy of its span's exception event: only rules reaching events
        // (or SensitiveKeys) apply, as in `TraceScrubEngine.scrubExceptionContent`.
        let applies = compiled.rule.pattern_type == ScrubPatternType::SensitiveKeys
            || matches!(
                compiled.rule.fields_to_scrub,
                ScrubFieldsTarget::All | ScrubFieldsTarget::Events
            );
        if !applies {
            return out;
        }
        let mut exc_rule = compiled.rule.clone();
        exc_rule.fields_to_scrub = ScrubFieldsTarget::All;
        let Some(recompiled) = compile_scrub_rules(vec![exc_rule]).into_iter().next() else {
            return out;
        };

        let mut attrs_obj = Map::new();
        for (k, v) in &orig_attrs {
            attrs_obj.insert(k.clone(), Value::String(v.clone()));
        }
        let mut texts_obj = Map::new();
        texts_obj.insert(
            "exception.message".to_string(),
            Value::String(read_text(row.get("readMessage"))),
        );
        texts_obj.insert(
            "exception.stacktrace".to_string(),
            Value::String(read_text(row.get("readStackTrace"))),
        );

        let mut span = empty_span(project_id, owner_id);
        span.links.push(json!({ "attributes": attrs_obj }));
        span.links.push(json!({ "attributes": texts_obj }));
        let mut sidecars = ScrubSidecars::default();
        TraceScrubRuleService::scrub_span(
            &mut span,
            &[recompiled],
            encryption_secret,
            Utc::now(),
            &mut sidecars,
        );

        let mut scrubbed_attrs = BTreeMap::new();
        if let Some(map) = span
            .links
            .first()
            .and_then(|l| l.get("attributes"))
            .and_then(Value::as_object)
        {
            for (k, v) in map {
                let s = match v {
                    Value::String(t) => t.clone(),
                    other => other.to_string(),
                };
                scrubbed_attrs.insert(k.clone(), s);
            }
        }
        if let Some(key) = place_key {
            if let Some(orig) = orig_attrs.get(key) {
                if let Some(num) = read_as_sent_number(orig) {
                    if rule_keeps_number_at_key(
                        project_id,
                        owner_id,
                        compiled,
                        key,
                        &num,
                        encryption_secret,
                    ) {
                        scrubbed_attrs.insert(key.to_string(), orig.clone());
                    }
                }
            }
        }
        out.insert("readAttributes".to_string(), pairs_to_json(&scrubbed_attrs));
        if let Some(texts) = span
            .links
            .get(1)
            .and_then(|l| l.get("attributes"))
            .and_then(Value::as_object)
        {
            if row.get("readMessage").is_some_and(Value::is_string) {
                out.insert(
                    "readMessage".to_string(),
                    Value::String(read_text(texts.get("exception.message"))),
                );
            }
            if row.get("readStackTrace").is_some_and(Value::is_string) {
                out.insert(
                    "readStackTrace".to_string(),
                    Value::String(read_text(texts.get("exception.stacktrace"))),
                );
            }
        }
        return out;
    }

    // Traces / AI Conversations / RUM Spans
    let mut span = empty_span(project_id, owner_id);
    span.attributes = orig_attrs.clone();
    span.events = read_events(row.get("readEvents"))
        .into_iter()
        .map(|ev| {
            let mut ev_attrs = Map::new();
            for (k, raw) in ev.attributes {
                ev_attrs.insert(k, Value::String(from_raw_json_value(&raw)));
            }
            json!({ "name": ev.name, "attributes": ev_attrs })
        })
        .collect();
    let mut sidecars = ScrubSidecars::default();
    TraceScrubRuleService::scrub_span(
        &mut span,
        std::slice::from_ref(compiled),
        encryption_secret,
        Utc::now(),
        &mut sidecars,
    );
    if let Some(key) = place_key {
        if let Some(orig) = orig_attrs.get(key) {
            if let Some(num) = read_as_sent_number(orig) {
                if rule_keeps_number_at_key(
                    project_id,
                    owner_id,
                    compiled,
                    key,
                    &num,
                    encryption_secret,
                ) {
                    span.attributes.insert(key.to_string(), orig.clone());
                }
            }
        }
    }
    out.insert(
        "readAttributes".to_string(),
        pairs_to_json(&span.attributes),
    );
    let left_events: Vec<Value> = span
        .events
        .into_iter()
        .map(|ev| {
            let name = ev
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let ev_pairs: Vec<Value> = ev
                .get("attributes")
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .map(|(k, v)| {
                            Value::Array(vec![
                                Value::String(k.clone()),
                                Value::String(v.to_string()),
                            ])
                        })
                        .collect()
                })
                .unwrap_or_default();
            Value::Array(vec![Value::String(name), Value::Array(ev_pairs)])
        })
        .collect();
    out.insert("readEvents".to_string(), Value::Array(left_events));
    out
}

fn values_at(
    row: &Map<String, Value>,
    source: TelemetrySampleSource,
    caps: TelemetrySampleCaps,
    location: &str,
) -> Vec<String> {
    read_telemetry_record_values(source, row, caps)
        .into_iter()
        .filter(|v| v.location == location)
        .map(|v| v.value)
        .collect()
}

fn is_clean_value(location: &str, value: &str, setup: &ScanSetup) -> bool {
    let sample = [FieldValue::from(value)];
    !classify_field_with(location, &sample, &setup.scanner, &FieldOptions::default())
        .into_iter()
        .any(|c| c.values_with_match > 0 && c.found.confidence != DataConfidence::Low)
}

#[allow(clippy::too_many_arguments)]
async fn count_at_place<F>(
    clickhouse: &ClickHouseClient,
    cache: &mut ProofRowCache,
    project_id: Uuid,
    finding: &ScrubProofFinding<'_>,
    setup: &ScanSetup,
    plan: &OccurrencePlan,
    owner_id: &str,
    mut proof: StoredScrubRuleProof,
    now: DateTime<Utc>,
    scrub_row: F,
) -> ScrubProofOutcome
where
    F: Fn(&Map<String, Value>) -> Map<String, Value>,
{
    if finding.is_found_by_model {
        return failed_outcome(proof, ScrubProofFailure::ModelUnavailable);
    }

    let caps = TelemetrySampleCaps::for_source(plan.source, None);
    let Some(loaded) = load_proof_rows(
        clickhouse, cache, project_id, plan, owner_id, finding, caps, now,
    )
    .await
    else {
        return failed_outcome(proof, ScrubProofFailure::CouldNotRead);
    };

    let holds_the_data = build_occurrence_matcher(finding.data_type_id, finding.location, setup);
    let is_found_by_name = built_in_data_type(finding.data_type_id)
        .is_some_and(|dt| dt.is_found_by_name)
        && hinted_data_type_ids(JsString::from(finding.location).as_js(), &setup.extra_hints)
            .iter()
            .any(|id| id == finding.data_type_id);

    proof.finding_records_read = loaded.finding_records_read;
    proof.records_read = loaded.rows.len() as u64;

    for row in &loaded.rows {
        let before = values_at(row, plan.source, caps, finding.location);
        if before.is_empty() {
            continue;
        }
        let scrubbed_row = scrub_row(row);
        let after = values_at(&scrubbed_row, plan.source, caps, finding.location);

        for (idx, value) in before.iter().enumerate() {
            let left = after.get(idx);
            if holds_the_data(value).is_some() {
                proof.values_with_data += 1;
                let still_holds = left.is_some_and(|l| {
                    holds_the_data(l).is_some()
                        && !(is_found_by_name && l != value && is_scrub_placeholder(l))
                });
                if still_holds {
                    proof.values_still_with_data += 1;
                }
            } else if is_clean_value(finding.location, value, setup) {
                proof.other_values += 1;
                if left.map(String::as_str) != Some(value.as_str()) {
                    proof.other_values_changed += 1;
                }
            }
        }
    }

    if proof.values_with_data == 0 {
        return failed_outcome(proof, ScrubProofFailure::NothingToProveOn);
    }

    let overreach = if proof.other_values > 0 {
        proof.other_values_changed as f64 / proof.other_values as f64
    } else {
        0.0
    };
    ScrubProofOutcome {
        covers: proof.values_still_with_data == 0,
        overreach,
        proof,
        failure: None,
    }
}

/// Proves a log or trace scrub rule candidate on the finding's real ClickHouse records
/// (`proveScrubRule`).
#[allow(clippy::too_many_arguments)]
pub async fn prove_scrub_rule(
    clickhouse: &ClickHouseClient,
    cache: &mut ProofRowCache,
    project_id: Uuid,
    rule: &ScrubProofRule<'_>,
    finding: &ScrubProofFinding<'_>,
    setup: &ScanSetup,
    owner_id: Option<&str>,
    encryption_secret: &str,
    now: DateTime<Utc>,
) -> ScrubProofOutcome {
    let keys_value = Value::Array(
        rule.attribute_keys
            .iter()
            .map(|k| Value::String(k.clone()))
            .collect(),
    );
    let fingerprint = scrub_rule_fingerprint(&ScrubRuleFingerprintInput {
        signal: rule.signal,
        pattern_type: rule.pattern_type,
        custom_regex: rule.custom_regex,
        attribute_keys: (!rule.attribute_keys.is_empty()).then_some(&keys_value),
        scrub_action: Some(rule.scrub_action),
        fields_to_scrub: Some(rule.fields_to_scrub),
        service_id: rule.service_id,
    });
    let proof = empty_proof(fingerprint, vec![place_of(finding)], now);
    let effective_owner = owner_id
        .filter(|o| !o.is_empty())
        .unwrap_or(rule.service_id);
    let Some(plan) =
        plan_occurrence_read(Some(finding.kind), Some(finding.location)).filter(is_provable_plan)
    else {
        return failed_outcome(proof, ScrubProofFailure::NotProvable);
    };
    if effective_owner.is_empty() {
        return failed_outcome(proof, ScrubProofFailure::NotProvable);
    }
    let Some(compiled) = compile_proof_rule(rule) else {
        return failed_outcome(proof, ScrubProofFailure::RuleScrubsNothing);
    };
    let target = crate::data_security::telemetry_scrub_target::scrub_target(
        Some(finding.kind),
        finding.location,
    );
    let place_key = target
        .as_ref()
        .filter(|t| t.field == ScrubbedField::Attributes)
        .and_then(|t| t.key.as_deref());
    let project_str = project_id.to_string();

    count_at_place(
        clickhouse,
        cache,
        project_id,
        finding,
        setup,
        &plan,
        effective_owner,
        proof,
        now,
        |row| {
            scrub_row_for_proof(
                &project_str,
                effective_owner,
                plan.source,
                rule.signal,
                &compiled,
                place_key,
                row,
                encryption_secret,
            )
        },
    )
    .await
}

/// Computes the 16-hex-digit fingerprint of a metric Redact Attribute rule
/// (`getMetricScrubRuleFingerprint`).
pub fn metric_scrub_rule_fingerprint(
    service_id: &str,
    attribute_key: &str,
    filters: &[Value],
    filter_condition: &str,
    redact_replacement: &str,
) -> String {
    let mut filter_rows: Vec<[String; 4]> = filters
        .iter()
        .map(|f| {
            let text = |k: &str| {
                f.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            [
                text("checkOn"),
                text("attributeKey"),
                text("conditionType"),
                text("value"),
            ]
        })
        .collect();
    filter_rows.sort_by_key(|a| json!(a).to_string());
    let payload = json!([
        "metric",
        service_id.trim().to_lowercase(),
        js_trim(attribute_key),
        filter_rows,
        js_trim(filter_condition),
        redact_replacement,
    ])
    .to_string();
    hex::encode(Sha256::digest(payload.as_bytes()))[..16].to_string()
}

/// Proves a metric Redact Attribute rule on ClickHouse metric points (`proveMetricScrubRule`).
#[allow(clippy::too_many_arguments)]
pub async fn prove_metric_scrub_rule(
    clickhouse: &ClickHouseClient,
    cache: &mut ProofRowCache,
    project_id: Uuid,
    service_id: &str,
    attribute_key: &str,
    filters: &[MetricRuleFilter],
    filter_condition: MetricFilterCombinator,
    redact_replacement: &str,
    finding: &ScrubProofFinding<'_>,
    setup: &ScanSetup,
    now: DateTime<Utc>,
) -> ScrubProofOutcome {
    let filter_vals: Vec<Value> = filters
        .iter()
        .filter_map(|f| serde_json::to_value(f).ok())
        .collect();
    let cond_str = match filter_condition {
        MetricFilterCombinator::All => "All",
        MetricFilterCombinator::Any => "Any",
    };
    let fingerprint = metric_scrub_rule_fingerprint(
        service_id,
        attribute_key,
        &filter_vals,
        cond_str,
        redact_replacement,
    );
    let proof = empty_proof(fingerprint, vec![place_of(finding)], now);
    let Some(plan) = plan_occurrence_read(Some(finding.kind), Some(finding.location)).filter(|p| {
        p.source == TelemetrySampleSource::Metrics && matches!(p.read, OccurrenceRead::Pairs { .. })
    }) else {
        return failed_outcome(proof, ScrubProofFailure::NotProvable);
    };
    if attribute_key.is_empty() || !is_js_uuid(service_id) {
        return failed_outcome(proof, ScrubProofFailure::RuleScrubsNothing);
    }
    let rule = MetricPipelineRule {
        id: "00000000-0000-4000-8000-000000000000".to_string(),
        service_id: Some(service_id.to_string()),
        rule_type: MetricPipelineRuleType::RedactAttribute,
        filter_condition,
        filters: filters.to_vec(),
        rename_from_key: None,
        rename_to_key: None,
        add_attribute_key: Some(attribute_key.to_string()),
        add_attribute_value: None,
        redact_replacement: Some(redact_replacement.to_string()),
        sample_percentage: None,
        sort_order: 0,
    };
    let project_str = project_id.to_string();

    count_at_place(
        clickhouse,
        cache,
        project_id,
        finding,
        setup,
        &plan,
        service_id,
        proof,
        now,
        |row| {
            let attributes: BTreeMap<String, String> =
                read_pairs(row.get("readAttributes")).into_iter().collect();
            let metric_row = MetricItemV3 {
                id: String::new(),
                created_at: String::new(),
                project_id: project_str.clone(),
                primary_entity_id: service_id.to_string(),
                primary_entity_type: None,
                name: read_text(row.get("readMetricName")),
                aggregation_temporality: None,
                metric_point_type: None,
                time: String::new(),
                start_time: None,
                time_unix_nano: 0,
                start_time_unix_nano: None,
                attribute_keys: attributes.keys().cloned().collect(),
                attributes,
                monitor_step_id: String::new(),
                entity_keys: Vec::new(),
                scalar_entity_keys: ScalarEntityKeys::default(),
                is_monotonic: None,
                count: None,
                sum: None,
                value: None,
                min: None,
                max: None,
                bucket_counts: Vec::new(),
                explicit_bounds: Vec::new(),
                scale: None,
                zero_count: None,
                positive_offset: None,
                positive_bucket_counts: Vec::new(),
                negative_offset: None,
                negative_bucket_counts: Vec::new(),
                summary_quantiles: Vec::new(),
                summary_values: Vec::new(),
                trace_id: None,
                span_id: None,
                retention_date: String::new(),
            };
            let left = MetricPipelineRuleService::apply_rules(
                metric_row,
                std::slice::from_ref(&rule),
                || 0.0,
            );
            let mut out = row.clone();
            let left_attrs = left.map(|m| m.attributes).unwrap_or_default();
            out.insert("readAttributes".to_string(), pairs_to_json(&left_attrs));
            out
        },
    )
    .await
}

/// Reads custom data type pattern metadata from Postgres (`readProjectDataTypePattern`).
pub async fn read_project_data_type_pattern(
    pool: &PgPool,
    project_id: Uuid,
    data_type_id: &str,
) -> Option<ProjectDataTypePattern> {
    let row_id = data_type_id.strip_prefix(CUSTOM_DATA_TYPE_ID_PREFIX)?;
    let uuid = Uuid::parse_str(row_id).ok()?;
    match sqlx::query(
        r#"SELECT "category", "pattern", "ignoreCase"
           FROM "DataSecurityCustomDataType"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(uuid)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(row)) => Some(ProjectDataTypePattern {
            category: row.try_get("category").ok().flatten(),
            pattern: row.try_get("pattern").ok().flatten(),
            ignore_case: row
                .try_get::<Option<bool>, _>("ignoreCase")
                .ok()
                .flatten()
                .unwrap_or(false),
        }),
        Ok(None) => None,
        Err(error) => {
            tracing::warn!(%project_id, data_type_id, %error, "DataSecurity: could not read custom data type pattern");
            None
        }
    }
}

/// Reads raw values at a finding's place split into `(holding, others)` for shaping
/// (`readScrubPlaceValues`, never leaves the server).
#[allow(clippy::too_many_arguments)]
pub async fn read_scrub_place_values(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    finding: &ScrubProofFinding<'_>,
    owner_id: &str,
    setup: &ScanSetup,
    now: DateTime<Utc>,
) -> Option<(Vec<String>, Vec<String>)> {
    if finding.is_found_by_model {
        return None;
    }
    let plan = plan_occurrence_read(Some(finding.kind), Some(finding.location))?;
    let caps = TelemetrySampleCaps::for_source(plan.source, None);
    let mut cache = ProofRowCache::default();
    let loaded = load_proof_rows(
        clickhouse, &mut cache, project_id, &plan, owner_id, finding, caps, now,
    )
    .await?;
    let holds_the_data = build_occurrence_matcher(finding.data_type_id, finding.location, setup);
    let mut holding = Vec::new();
    let mut others = Vec::new();
    for row in &loaded.rows {
        for value in values_at(row, plan.source, caps, finding.location) {
            if holds_the_data(&value).is_some() {
                holding.push(value);
            } else {
                others.push(value);
            }
        }
    }
    if holding.is_empty() && others.is_empty() {
        return None;
    }
    Some((holding, others))
}

/// Loads a finding's kept records and metadata for scrub rule planning (`readScrubPlanFindingRecord`).
pub async fn read_scrub_plan_finding_record(
    pool: &PgPool,
    project_id: Uuid,
    finding_id: Uuid,
    kind: &str,
    target: ScrubTarget,
) -> Option<ScrubPlanFindingRecord> {
    let row = sqlx::query(
        r#"SELECT "_id", "dataTypeId", "dataCategory", "location", "sampleRecords",
                  "lastSeenAt", "isFoundByModel", "isFoundByContext",
                  "aiScrubRuleInputHash", "aiScrubRules"
           FROM "DataStoreFinding"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(finding_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()??;

    let data_type_id: String = row.try_get::<Option<String>, _>("dataTypeId").ok()??;
    let location: String = row.try_get::<Option<String>, _>("location").ok()??;
    if data_type_id.is_empty() || location.is_empty() {
        return None;
    }
    let sample_val: Option<Value> = row.try_get("sampleRecords").ok().flatten();
    let project_type = read_project_data_type_pattern(pool, project_id, &data_type_id).await;

    Some(ScrubPlanFindingRecord {
        finding_id: finding_id.to_string(),
        kind: kind.to_string(),
        data_type_id,
        data_category: row.try_get("dataCategory").ok().flatten(),
        location,
        target,
        sample_records: read_finding_sample_records(sample_val.as_ref()),
        last_seen_at: row.try_get("lastSeenAt").ok().flatten(),
        project_type,
        is_found_by_model: row
            .try_get::<Option<bool>, _>("isFoundByModel")
            .ok()
            .flatten()
            .unwrap_or(false),
        is_found_by_context: row.try_get("isFoundByContext").ok().flatten(),
        ai_scrub_rule_input_hash: row.try_get("aiScrubRuleInputHash").ok().flatten(),
        ai_scrub_rules: row.try_get("aiScrubRules").ok().flatten(),
    })
}

/// Proves each planned candidate in turn on real ClickHouse records and selects the narrowest
/// passing rule (`planProvenScrubRule`).
#[allow(clippy::too_many_arguments)]
pub async fn plan_proven_scrub_rule(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    finding: &ScrubPlanFindingRecord,
    service_id: &str,
    owner_id: Option<&str>,
    setup: &ScanSetup,
    encryption_secret: &str,
    now: DateTime<Utc>,
) -> ScrubRulePlanOfFinding {
    plan_proven_scrub_rule_with_candidates(
        pool,
        clickhouse,
        project_id,
        finding,
        service_id,
        owner_id,
        None,
        setup,
        encryption_secret,
        now,
    )
    .await
}

/// Proves explicit `only_candidates` (or planned candidates when `None`) on real ClickHouse records.
#[allow(clippy::too_many_arguments)]
pub async fn plan_proven_scrub_rule_with_candidates(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    finding: &ScrubPlanFindingRecord,
    service_id: &str,
    owner_id: Option<&str>,
    only_candidates: Option<Vec<ScrubRuleCandidate>>,
    setup: &ScanSetup,
    encryption_secret: &str,
    now: DateTime<Utc>,
) -> ScrubRulePlanOfFinding {
    let plan_finding = ScrubPlanFinding {
        data_type_id: &finding.data_type_id,
        data_category: finding.data_category.as_deref(),
        location: &finding.location,
        target: &finding.target,
        project_type: finding.project_type.as_ref(),
    };
    let candidates = match only_candidates {
        Some(candidates) => candidates,
        None => {
            let se_signal = match finding.target.signal {
                ScrubRuleSignal::Log => Signal::Log,
                _ => Signal::Trace,
            };
            let se_sources = if finding.data_type_id == "ip-address" {
                security_events_sources(pool, project_id, se_signal)
                    .await
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            plan_scrub_rule_candidates(
                &plan_finding,
                &se_sources,
                (!service_id.is_empty()).then_some(service_id),
            )
        }
    };
    let Some(ch) = clickhouse else {
        // Without ClickHouse, nothing can be proven: let the caller fall back to unproven choice.
        return ScrubRulePlanOfFinding {
            chosen: None,
            is_proven: false,
            tried: Vec::new(),
        };
    };

    let mut tried = Vec::new();
    let mut cannot_prove = true;
    let mut cache = ProofRowCache::default();
    let proof_finding = ScrubProofFinding {
        finding_id: Some(&finding.finding_id),
        kind: &finding.kind,
        data_type_id: &finding.data_type_id,
        location: &finding.location,
        sample_records: &finding.sample_records,
        last_seen_at: finding.last_seen_at,
        is_found_by_model: finding.is_found_by_model,
    };

    for candidate in candidates {
        let outcome = prove_scrub_rule(
            ch,
            &mut cache,
            project_id,
            &ScrubProofRule {
                signal: candidate.signal,
                pattern_type: &candidate.pattern_type,
                custom_regex: candidate.custom_regex.as_deref(),
                attribute_keys: &candidate.attribute_keys,
                scrub_action: &candidate.scrub_action,
                fields_to_scrub: &candidate.fields_to_scrub,
                service_id,
            },
            &proof_finding,
            setup,
            owner_id,
            encryption_secret,
            now,
        )
        .await;
        let overreach = get_scrub_overreach(outcome.overreach);
        let unprovable = outcome
            .failure
            .is_some_and(ScrubProofFailure::is_unprovable);
        if !unprovable {
            cannot_prove = false;
        }
        let covers = outcome.covers;
        let proven = ProvenScrubCandidate {
            candidate,
            outcome,
            overreach,
        };
        let accepted = covers
            && (proven.overreach != ScrubOverreach::TooMuch
                || proven.candidate.source == ScrubRuleSource::NamedKeys);
        tried.push(proven);
        if accepted {
            let chosen = tried.last().cloned();
            return ScrubRulePlanOfFinding {
                chosen,
                is_proven: true,
                tried,
            };
        }
    }

    if cannot_prove && !tried.is_empty() {
        let all_candidates: Vec<ScrubRuleCandidate> =
            tried.iter().map(|t| t.candidate.clone()).collect();
        let unproven = pick_unproven_scrub_rule_candidate(&all_candidates, &plan_finding);
        let chosen = unproven
            .and_then(|u| tried.iter().find(|t| t.candidate == u).cloned())
            .or_else(|| tried.first().cloned());
        return ScrubRulePlanOfFinding {
            chosen,
            is_proven: false,
            tried,
        };
    }

    ScrubRulePlanOfFinding {
        chosen: None,
        is_proven: false,
        tried,
    }
}

/// Combines proofs of multiple places into a single rule proof (`combineScrubRuleProofs`).
pub fn combine_scrub_rule_proofs(
    proofs: &[StoredScrubRuleProof],
    fingerprint: String,
    now: DateTime<Utc>,
) -> StoredScrubRuleProof {
    let mut combined = empty_proof(fingerprint, Vec::new(), now);
    for proof in proofs {
        combined.places.extend(proof.places.iter().cloned());
        combined.finding_records_read += proof.finding_records_read;
        combined.records_read += proof.records_read;
        combined.values_with_data += proof.values_with_data;
        combined.values_still_with_data += proof.values_still_with_data;
        combined.other_values += proof.other_values;
        combined.other_values_changed += proof.other_values_changed;
    }
    combined
}

/// Whether two planned scrub rules can be merged into one (`canMergeScrubRules`).
pub fn can_merge_scrub_rules(
    a: &ScrubRuleCandidate,
    b: &ScrubRuleCandidate,
    a_svc: Option<&str>,
    b_svc: Option<&str>,
) -> bool {
    if a.signal != b.signal
        || a.pattern_type != b.pattern_type
        || a.custom_regex.as_deref().unwrap_or("") != b.custom_regex.as_deref().unwrap_or("")
        || a.scrub_action != b.scrub_action
        || a.fields_to_scrub != b.fields_to_scrub
        || a_svc.unwrap_or("").to_lowercase() != b_svc.unwrap_or("").to_lowercase()
    {
        return false;
    }
    if a.attribute_keys.is_empty() || b.attribute_keys.is_empty() {
        return a.attribute_keys.is_empty() && b.attribute_keys.is_empty();
    }
    !do_keys_overlap(&a.attribute_keys, &b.attribute_keys)
}

fn do_keys_overlap(a: &[String], b: &[String]) -> bool {
    let matcher_a = ScrubRuleKeyMatcher::new(a);
    let matcher_b = ScrubRuleKeyMatcher::new(b);
    for key in a {
        let compared_a = compared_scrub_rule_key(key);
        for other in b {
            let compared_b = compared_scrub_rule_key(other);
            if compared_a == compared_b {
                continue;
            }
            if matcher_a.matches(other) || matcher_b.matches(key) {
                return true;
            }
        }
    }
    false
}

/// Deduplicates and merges two attribute-key lists (`mergeScrubRuleKeys`).
pub fn merge_scrub_rule_keys(a: &[String], b: &[String]) -> Vec<String> {
    let mut merged = Vec::new();
    let mut seen = HashSet::new();
    for key in a.iter().chain(b.iter()) {
        let compared = compared_scrub_rule_key(key);
        if compared.is_empty() || !seen.insert(compared) {
            continue;
        }
        merged.push(key.clone());
    }
    merged
}

/// Helper converting our `MetricFilter` metadata into `ou_telemetry::pipelines::MetricRuleFilter`.
pub fn to_pipeline_metric_filter(
    check_on: &str,
    attribute_key: Option<&str>,
    condition_type: &str,
    value: Option<&str>,
) -> Option<MetricRuleFilter> {
    let check_on = match check_on {
        "Metric Name" => MetricFilterCheckOn::MetricName,
        "Attribute" => MetricFilterCheckOn::Attribute,
        _ => return None,
    };
    let condition_type = match condition_type {
        "Matches Pattern Type" => MetricFilterConditionType::MatchesPatternType,
        "Matches Regex" => MetricFilterConditionType::MatchesRegex,
        "Equals" => MetricFilterConditionType::Equals,
        "Not Equals" => MetricFilterConditionType::NotEquals,
        "Contains" => MetricFilterConditionType::Contains,
        "Not Contains" => MetricFilterConditionType::NotContains,
        "Starts With" => MetricFilterConditionType::StartsWith,
        "Ends With" => MetricFilterConditionType::EndsWith,
        "Does Not Match Regex" => MetricFilterConditionType::DoesNotMatchRegex,
        "Is Present" => MetricFilterConditionType::IsPresent,
        "Is Not Present" => MetricFilterConditionType::IsNotPresent,
        "Is Empty" => MetricFilterConditionType::IsEmpty,
        "Is Not Empty" => MetricFilterConditionType::IsNotEmpty,
        _ => return None,
    };
    Some(MetricRuleFilter {
        check_on,
        attribute_key: attribute_key.filter(|k| !k.is_empty()).map(str::to_string),
        condition_type,
        value: value.map(str::to_string),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_detection_matches_redacted_masked_and_hashed() {
        assert!(is_scrub_placeholder("[REDACTED]"));
        assert!(is_scrub_placeholder("prefix [REDACTED] suffix"));
        assert!(is_scrub_placeholder("a***@example.com"));
        assert!(is_scrub_placeholder("[HASHED:0123456789abcdef]"));
        assert!(is_scrub_placeholder("[HASHED:deadbeef]"));
        assert!(!is_scrub_placeholder("[HASHED:not-hex!]"));
        assert!(!is_scrub_placeholder("plain value"));
        assert!(!is_scrub_placeholder(""));
    }

    #[test]
    fn planner_orders_candidates_narrowest_first() {
        let target = ScrubTarget {
            signal: ScrubRuleSignal::Log,
            field: ScrubbedField::Attributes,
            key: Some("user.email".to_string()),
        };
        let finding = ScrubPlanFinding {
            data_type_id: "email-address",
            data_category: None,
            location: "attributes.user.email",
            target: &target,
            project_type: None,
        };
        let candidates = plan_scrub_rule_candidates(&finding, &[], None);
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].source, ScrubRuleSource::TypePattern);
        assert_eq!(candidates[0].pattern_type, "email");
        assert_eq!(candidates[0].scrub_action, "mask");
        assert_eq!(candidates[1].source, ScrubRuleSource::NamedKeys);
        assert_eq!(candidates[1].attribute_keys, vec!["user.email"]);
    }

    #[test]
    fn planner_hashes_ip_address_when_security_events_reads_logs() {
        let target = ScrubTarget {
            signal: ScrubRuleSignal::Log,
            field: ScrubbedField::Attributes,
            key: Some("client.address".to_string()),
        };
        let finding = ScrubPlanFinding {
            data_type_id: "ip-address",
            data_category: None,
            location: "attributes.client.address",
            target: &target,
            project_type: None,
        };
        let without_se = plan_scrub_rule_candidates(&finding, &[], None);
        assert_eq!(without_se[0].scrub_action, "redact");
        assert!(!without_se[0].hashes_for_security_events);

        let with_se = plan_scrub_rule_candidates(&finding, &["logs"], None);
        assert_eq!(with_se[0].scrub_action, "hash");
        assert!(with_se[0].hashes_for_security_events);
    }

    #[test]
    fn planner_adds_context_shape_before_named_keys() {
        let target = ScrubTarget {
            signal: ScrubRuleSignal::Trace,
            field: ScrubbedField::Attributes,
            key: Some("bank.routing".to_string()),
        };
        let finding = ScrubPlanFinding {
            data_type_id: "us-bank-routing-number",
            data_category: None,
            location: "attributes.bank.routing",
            target: &target,
            project_type: None,
        };
        let candidates = plan_scrub_rule_candidates(&finding, &[], None);
        assert!(candidates
            .iter()
            .any(|c| c.source == ScrubRuleSource::ContextPattern));
        assert!(candidates
            .iter()
            .any(|c| c.source == ScrubRuleSource::NamedKeys));
    }

    #[test]
    fn unproven_fallback_prefers_named_keys_for_secrets() {
        let target = ScrubTarget {
            signal: ScrubRuleSignal::Log,
            field: ScrubbedField::Attributes,
            key: Some("api.secret".to_string()),
        };
        let finding = ScrubPlanFinding {
            data_type_id: "aws-access-key",
            data_category: None,
            location: "attributes.api.secret",
            target: &target,
            project_type: None,
        };
        let candidates = plan_scrub_rule_candidates(&finding, &[], None);
        let picked = pick_unproven_scrub_rule_candidate(&candidates, &finding);
        assert_eq!(
            picked.as_ref().map(|c| c.source),
            Some(ScrubRuleSource::NamedKeys)
        );
    }

    #[test]
    fn read_as_sent_number_matches_json_roundtrip_only() {
        assert!(read_as_sent_number("4539148803436467").is_some());
        assert!(read_as_sent_number("0").is_some());
        assert!(read_as_sent_number("-42").is_some());
        assert!(read_as_sent_number("02012345678").is_none());
        assert!(read_as_sent_number("abc").is_none());
    }

    #[test]
    fn merge_rules_rejects_overlapping_parent_child_keys() {
        let a = ScrubRuleCandidate {
            source: ScrubRuleSource::NamedKeys,
            signal: ScrubRuleSignal::Log,
            pattern_type: "namedKeys".to_string(),
            custom_regex: None,
            attribute_keys: vec!["db".to_string()],
            scrub_action: "redact".to_string(),
            fields_to_scrub: "attributes".to_string(),
            hashes_for_security_events: false,
        };
        let b = ScrubRuleCandidate {
            attribute_keys: vec!["db.password".to_string()],
            ..a.clone()
        };
        assert!(!can_merge_scrub_rules(&a, &b, None, None));

        let c = ScrubRuleCandidate {
            attribute_keys: vec!["api_key".to_string()],
            ..a.clone()
        };
        assert!(can_merge_scrub_rules(&b, &c, None, None));
        assert_eq!(
            merge_scrub_rule_keys(&b.attribute_keys, &c.attribute_keys),
            vec!["db.password".to_string(), "api_key".to_string()]
        );
    }
}
