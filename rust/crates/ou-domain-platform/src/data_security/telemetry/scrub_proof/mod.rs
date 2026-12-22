//! Telemetry scrub rule planner, ClickHouse verifier/prover, and rule merger (Node's
//! `TelemetryScrubPlanner.ts`, `TelemetryScrubProof.ts`, `TelemetryScrubPlan.ts`,
//! `TelemetryScrubMerge.ts`, and `ScrubRuleProof.ts` at `9d77202ce4e`).
//!
//! Before offering or creating a log/trace scrub rule for a telemetry finding, generates
//! candidates from narrowest to broadest and verifies each on copies of the finding's own kept
//! records plus recent records from ClickHouse through `ou_telemetry::pipelines` (the exact
//! engines ingest runs). Only counts leave this module; never raw telemetry values.

mod evaluator;
mod planner;
#[cfg(test)]
mod tests;

pub use evaluator::*;
pub use planner::*;

use crate::data_security::scrub_pattern_of_data_type::build_scrub_pattern_for_data_type;
use crate::data_security::telemetry_scrub_target::{ScrubRuleSignal, ScrubTarget, ScrubbedField};
use crate::drop_filter_impact::Signal;
use crate::scrub_rule_readers::{
    compile_scrub_rule_reading, find_security_events_losses, ScrubRuleReading, SecurityEventsNeed,
    CORRELATION_ID_ATTRIBUTE_KEYS,
};
use chrono::{DateTime, Utc};
use ou_data_classifier::content_fields::FindingSampleRecord;
use ou_data_classifier::custom_data_type_detector::is_custom_data_type_id;
use ou_data_classifier::data_type_catalog::built_in_data_type;
use ou_data_classifier::detectors::built_in_detectors_of;
use ou_database_agent::js::js_trim;
use ou_model_hooks::linear_pattern::check_scrub_rule_custom_regex;
use ou_telemetry::pipelines::{is_sensitive_attribute_key, SCRUB_REDACTED_TEXT};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

/// Current proof schema version (`SCRUB_RULE_PROOF_VERSION`).
pub const SCRUB_RULE_PROOF_VERSION: u32 = 1;
/// Maximum overreach share allowed to run automatically (`SCRUB_OVERREACH_TO_RUN_ALONE`).
pub const SCRUB_OVERREACH_TO_RUN_ALONE: f64 = 0.0;
/// Maximum overreach share allowed to offer a pattern candidate (`SCRUB_OVERREACH_TO_OFFER`).
pub const SCRUB_OVERREACH_TO_OFFER: f64 = 0.05;
/// Maximum custom regex pattern length (`MAX_SCRUB_PATTERN_LENGTH`).
pub const MAX_SCRUB_PATTERN_LENGTH: usize = 500;

pub(super) const PERSONAL_DATA_CATEGORIES: &[&str] = &[
    "Contact and identity",
    "Government ID",
    "Financial",
    "Health",
    "Special category",
];

pub(super) const HASH_TOKEN_PREFIX: &str = "[HASHED:";
pub(super) const HASH_TOKEN_SUFFIX: &str = "]";
pub(super) const HASH_TOKEN_HEX_LEN: usize = 16;
pub(super) const LEGACY_HASH_TOKEN_HEX_LEN: usize = 8;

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

pub(super) fn counted_word(count: u64, one: &str, many: &str) -> String {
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

pub(super) fn is_lower_hex_byte(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

pub(super) fn is_hash_token_at(text: &str, start: usize, hex_len: usize) -> bool {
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

pub(super) fn holds_scrub_hash_token(text: &str) -> bool {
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
