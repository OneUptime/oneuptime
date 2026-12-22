//! A custom data type OneUptime AI proposes, and the proof it is shown with (Node's
//! `Utils/DataSecurity/DataTypeProposal.ts`, #10371, at `9d77202ce4e`). Pure.

use super::content_scan::setup::finder_of;
use super::data_type_candidates::is_significant_word;
use chrono::{DateTime, Utc};
use ou_data_classifier::custom_data_type_detector::{
    compile_custom_data_type, CustomDataTypeDefinition, CustomDataTypeValidator,
};
use ou_data_classifier::js::JsString;
use ou_data_classifier::shadow_count::{ShadowDraftCount, ShadowFieldCount};
use ou_data_classifier::unplaced_fields::{
    is_value_shape, UnplacedValueShape, MAX_FIELD_SHAPES, MAX_UNPLACED_LOCATION_LENGTH,
};
use ou_database_agent::js::{js_trim, utf16_prefix};
use ou_model_hooks::linear_pattern::linear_regexp;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// How long a draft is proven for at most (`PROVING_HOURS`).
pub const PROVING_HOURS: i64 = 48;
/// Share of its own fields' values a draft must find (`MIN_GROUP_MATCH_SHARE`).
pub const MIN_GROUP_MATCH_SHARE: f64 = 0.8;
/// Share of other values in the same stores it may find (`MAX_SCATTERED_MATCH_SHARE`).
pub const MAX_SCATTERED_MATCH_SHARE: f64 = 0.01;
/// Field elsewhere matching this share holds the same data (`WHOLE_FIELD_MATCH_SHARE`).
pub const WHOLE_FIELD_MATCH_SHARE: f64 = 0.8;
/// Fewest values a count must rest on (`MIN_PROOF_VALUES`).
pub const MIN_PROOF_VALUES: u64 = 5;
/// Cooldown days after a dropped draft (`DROPPED_DATA_TYPE_COOLDOWN_DAYS`).
pub const DROPPED_DATA_TYPE_COOLDOWN_DAYS: i64 = 30;
/// Max lengths & limits matching `DataSecurityCustomDataType`.
pub const MAX_DRAFT_NAME_LENGTH: usize = 100;
/// Max description length.
pub const MAX_DRAFT_DESCRIPTION_LENGTH: usize = 500;
/// Max pattern length.
pub const MAX_DRAFT_PATTERN_LENGTH: usize = 500;
/// Max words in keywords / nameHints.
pub const MAX_DRAFT_WORDS: usize = 20;
/// Max reason length.
pub const MAX_DRAFT_REASON_LENGTH: usize = 300;
/// Max fields kept in plan.
pub const MAX_PLAN_FIELDS: usize = 50;
/// Max "also in" fields kept in proof.
pub const MAX_PROOF_ALSO_IN: usize = 10;

/// All valid `DataCategory` values in Node's `ALL_DATA_CATEGORIES` order.
pub const ALL_DATA_CATEGORIES: [&str; 7] = [
    "Secrets and credentials",
    "Financial",
    "Health",
    "Government ID",
    "Special category",
    "Contact and identity",
    "Business confidential",
];

/// All valid `DataSensitivity` values in Node's `ALL_DATA_SENSITIVITIES` order.
pub const ALL_DATA_SENSITIVITIES: [&str; 4] = ["Restricted", "Confidential", "Internal", "Public"];

/// Plain words, numbers and dates no custom data type should match (`PLAIN_TEXT`).
const PLAIN_TEXT: &str = "the quick brown fox jumps over the lazy dog while Kim and Lee ship orders on Monday, status active pending done, price 12.50 EUR, 2026-11-23 10:30";

/// Draft variant (`DataTypeDraftVariant`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum DataTypeDraftVariant {
    /// As first drafted.
    AsDrafted,
    /// Narrowed to require one of its keywords outside matching field names.
    Narrowed,
}

impl DataTypeDraftVariant {
    /// Wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AsDrafted => "AsDrafted",
            Self::Narrowed => "Narrowed",
        }
    }
}

/// Both variants in evaluation order (`DATA_TYPE_DRAFT_VARIANTS`).
pub const DATA_TYPE_DRAFT_VARIANTS: [DataTypeDraftVariant; 2] = [
    DataTypeDraftVariant::AsDrafted,
    DataTypeDraftVariant::Narrowed,
];

/// Why a draft was dropped (`DataTypeDropReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DataTypeDropReason {
    /// AI said the group is not a company-specific data type.
    NotADataType,
    /// Draft pattern or metadata failed validation.
    DraftUnusable,
    /// No store of the group was scanned during proving.
    NotScanned,
    /// Matched too few values in its own fields.
    MissesItsFields,
    /// Matched too much elsewhere even when narrowed.
    ReachesTooFar,
}

impl DataTypeDropReason {
    /// Wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotADataType => "NotADataType",
            Self::DraftUnusable => "DraftUnusable",
            Self::NotScanned => "NotScanned",
            Self::MissesItsFields => "MissesItsFields",
            Self::ReachesTooFar => "ReachesTooFar",
        }
    }
}

/// What stopped a draft from being usable (`DataTypeDraftProblem`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataTypeDraftProblem {
    /// Invalid / non-linear / empty-matching pattern.
    PatternUnusable,
    /// Matches plain words in [`PLAIN_TEXT`].
    FindsPlainWords,
    /// Matches none of its group's value shapes whole.
    MissesItsShapes,
}

/// Drafted custom data type (`DataTypeDraft`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataTypeDraft {
    /// Display name.
    pub name: String,
    /// One-sentence description.
    pub description: String,
    /// Data category.
    pub category: String,
    /// Sensitivity level.
    pub sensitivity: String,
    /// Regex pattern (without slashes/flags).
    pub pattern: String,
    /// Case-insensitive flag.
    pub ignore_case: bool,
    /// Context keywords.
    pub keywords: Vec<String>,
    /// Whether keyword proximity is required.
    pub requires_keyword: bool,
    /// Field name hints.
    pub name_hints: Vec<String>,
    /// Checksum validator name (`"None"`, `"Luhn"`, `"Mod97"`, `"Verhoeff"`).
    pub validator: String,
}

/// One field of the group in a proposal plan (`DataTypeGroupField`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataTypeGroupField {
    /// Store id.
    pub data_store_id: String,
    /// Store name.
    pub store_name: String,
    /// Store kind.
    pub store_kind: String,
    /// Service id (for telemetry stores).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    /// Field location.
    pub location: String,
    /// Location kind.
    pub location_kind: String,
    /// Value shapes.
    pub shapes: Vec<UnplacedValueShape>,
    /// Sampled value count.
    pub value_count: usize,
}

/// One scan's shadow count for one variant (`DataTypeStoreVariantCount`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataTypeStoreVariantCount {
    /// Group fields read by the scan, by location.
    pub fields: BTreeMap<String, ShadowFieldCount>,
    /// Every other value read by the scan.
    pub elsewhere: ShadowFieldCount,
    /// Fields elsewhere where the draft matched nearly every value.
    pub whole_fields: BTreeMap<String, ShadowFieldCount>,
}

/// Stored shadow counts for one store (`DataTypeStoreCount`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataTypeStoreCount {
    /// ISO scan finish timestamp.
    pub scanned_at: String,
    /// Counts by variant.
    pub variants: BTreeMap<DataTypeDraftVariant, DataTypeStoreVariantCount>,
}

/// Proof count for one field (`DataTypeProofField`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataTypeProofField {
    /// Store id.
    pub data_store_id: String,
    /// Store name.
    pub store_name: String,
    /// Field location.
    pub location: String,
    /// Total values read.
    pub values: u64,
    /// Values matched.
    pub matched: u64,
}

/// Aggregated proof across all stores of the group (`DataTypeProof`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataTypeProof {
    /// Variant proven.
    pub variant: DataTypeDraftVariant,
    /// Stores in the group.
    pub stores_in_group: u64,
    /// Stores counted so far.
    pub stores_counted: u64,
    /// Fields in the group.
    pub fields_in_group: u64,
    /// Fields counted so far.
    pub fields_counted: u64,
    /// Group values counted.
    pub group_values: u64,
    /// Group values matched.
    pub group_matched: u64,
    /// Values elsewhere in the same stores.
    pub elsewhere_values: u64,
    /// Matches elsewhere.
    pub elsewhere_matched: u64,
    /// Values elsewhere excluding whole-field matches.
    pub scattered_values: u64,
    /// Matches elsewhere excluding whole-field matches.
    pub scattered_matched: u64,
    /// Per-field counts within the group.
    pub fields: Vec<DataTypeProofField>,
    /// Whole-field matches elsewhere.
    pub also_in: Vec<DataTypeProofField>,
}

/// Full plan stored on an `AddDataType` proposal (`DataTypeProposalPlan`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataTypeProposalPlan {
    /// Candidate group key.
    pub group_key: String,
    /// Skeleton.
    pub skeleton: String,
    /// Shared words.
    pub words: Vec<String>,
    /// Group fields.
    pub fields: Vec<DataTypeGroupField>,
    /// Total field count.
    pub field_count: usize,
    /// Total store count.
    pub store_count: usize,
    /// Merged shapes.
    pub shapes: Vec<UnplacedValueShape>,
    /// As-drafted definition.
    pub draft: DataTypeDraft,
    /// Narrowed definition.
    pub narrowed: DataTypeDraft,
    /// AI reason.
    pub reason: String,
    /// Proving window start ISO timestamp.
    pub proving_since: String,
    /// Proving window end ISO timestamp.
    pub proving_until: String,
    /// Proof once decided.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof: Option<DataTypeProof>,
}

/// Proof decision (`DataTypeProofDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataTypeProofDecision {
    /// Waiting for more stores or proving timeout.
    Waiting,
    /// Proven — ready to offer to people.
    Propose(DataTypeProof),
    /// Failed proof — drop with reason and optional proof.
    Drop {
        /// Drop reason.
        reason: DataTypeDropReason,
        /// Proof counts if available.
        proof: Option<DataTypeProof>,
    },
}

fn read_text(value: Option<&Value>, max_length: usize) -> String {
    value
        .and_then(Value::as_str)
        .map(|s| utf16_prefix(js_trim(s), max_length).to_string())
        .unwrap_or_default()
}

/// `readDraftWords`: trimmed, lower-case, deduplicated words up to [`MAX_DRAFT_WORDS`].
pub fn read_draft_words(value: Option<&Value>) -> Vec<String> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut words = Vec::new();
    for item in items {
        let Some(text) = item.as_str() else {
            continue;
        };
        let word = utf16_prefix(js_trim(text), 100).to_lowercase();
        if !word.is_empty() && !words.contains(&word) {
            words.push(word);
        }
        if words.len() >= MAX_DRAFT_WORDS {
            break;
        }
    }
    words
}

/// `readDataTypeDraft`: validates and normalizes a draft from JSON.
pub fn read_data_type_draft(value: &Value) -> Option<DataTypeDraft> {
    let raw = value.as_object()?;
    let name = read_text(raw.get("name"), MAX_DRAFT_NAME_LENGTH);
    let pattern = read_text(raw.get("pattern"), MAX_DRAFT_PATTERN_LENGTH + 1);
    let category = raw.get("category").and_then(Value::as_str)?;
    let sensitivity = raw.get("sensitivity").and_then(Value::as_str)?;
    let validator = match raw.get("validator") {
        None | Some(Value::Null) => "None",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return None,
    };
    let valid_validator = CustomDataTypeValidator::ALL
        .iter()
        .any(|v| v.as_str() == validator);
    if name.is_empty()
        || pattern.is_empty()
        || pattern.encode_utf16().count() > MAX_DRAFT_PATTERN_LENGTH
        || !ALL_DATA_CATEGORIES.contains(&category)
        || !ALL_DATA_SENSITIVITIES.contains(&sensitivity)
        || !valid_validator
    {
        return None;
    }
    let keywords = read_draft_words(raw.get("keywords"));
    let requires_keyword =
        raw.get("requiresKeyword").and_then(Value::as_bool) == Some(true) && !keywords.is_empty();
    Some(DataTypeDraft {
        name,
        description: read_text(raw.get("description"), MAX_DRAFT_DESCRIPTION_LENGTH),
        category: category.to_string(),
        sensitivity: sensitivity.to_string(),
        pattern,
        ignore_case: raw.get("ignoreCase").and_then(Value::as_bool) == Some(true),
        keywords,
        requires_keyword,
        name_hints: read_draft_words(raw.get("nameHints")),
        validator: validator.to_string(),
    })
}

/// `toCustomDataTypeDefinition`.
pub fn to_custom_data_type_definition(
    draft: &DataTypeDraft,
    data_type_id: &str,
) -> CustomDataTypeDefinition {
    CustomDataTypeDefinition {
        data_type_id: data_type_id.to_string(),
        pattern: Some(draft.pattern.clone()),
        ignore_case: draft.ignore_case,
        keywords: draft.keywords.clone(),
        requires_keyword: draft.requires_keyword,
        name_hints: draft.name_hints.clone(),
        validator: CustomDataTypeValidator::read(&draft.validator),
    }
}

fn is_letters_and_spaces(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_alphabetic() || c.is_whitespace())
}

/// `checkDataTypeDraft`: validates linear-time regex safety, non-empty match, no plain words, and
/// matching at least one shape whole (when `shapes` is non-empty).
pub fn check_data_type_draft(
    draft: &DataTypeDraft,
    shapes: Option<&[UnplacedValueShape]>,
) -> Option<DataTypeDraftProblem> {
    let flags = if draft.ignore_case { "gi" } else { "g" };
    let Ok(re) = linear_regexp(&draft.pattern, flags) else {
        return Some(DataTypeDraftProblem::PatternUnusable);
    };
    // Pattern must never match empty text.
    if !re.find_all("").is_empty() {
        return Some(DataTypeDraftProblem::PatternUnusable);
    }
    let definition = to_custom_data_type_definition(draft, "custom:draft");
    let Some(detector) = compile_custom_data_type(&definition, finder_of) else {
        return Some(DataTypeDraftProblem::PatternUnusable);
    };

    let plain_js = JsString::from(PLAIN_TEXT);
    let plain_candidates = detector.candidates_in(plain_js.as_js());
    if plain_candidates.iter().any(|&(start, end)| {
        plain_js
            .units()
            .get(start..end)
            .map(String::from_utf16_lossy)
            .is_some_and(|value| is_letters_and_spaces(&value))
    }) {
        return Some(DataTypeDraftProblem::FindsPlainWords);
    }

    if let Some(shapes) = shapes.filter(|s| !s.is_empty()) {
        let matches_any = shapes.iter().any(|shape| {
            let js = JsString::from(shape.shape.as_str());
            let len = js.as_js().len();
            detector
                .candidates_in(js.as_js())
                .iter()
                .any(|&(start, end)| start == 0 && end == len)
        });
        if !matches_any {
            return Some(DataTypeDraftProblem::MissesItsShapes);
        }
    }

    None
}

/// `narrowDataTypeDraft`: requires keyword proximity using the draft's keywords plus significant
/// shared words from the group.
pub fn narrow_data_type_draft(draft: &DataTypeDraft, words: &[String]) -> DataTypeDraft {
    let mut keywords = draft.keywords.clone();
    for word in words {
        let keyword = js_trim(word).to_lowercase();
        if !keyword.is_empty()
            && is_significant_word(&keyword)
            && !keywords.contains(&keyword)
            && keywords.len() < MAX_DRAFT_WORDS
        {
            keywords.push(keyword);
        }
    }
    let requires_keyword = !keywords.is_empty();
    DataTypeDraft {
        keywords,
        requires_keyword,
        ..draft.clone()
    }
}

/// `toCustomDataTypeFormValues`.
pub fn to_custom_data_type_form_values(draft: &DataTypeDraft) -> Value {
    json!({
        "name": draft.name,
        "description": draft.description,
        "category": draft.category,
        "sensitivity": draft.sensitivity,
        "pattern": draft.pattern,
        "ignoreCase": draft.ignore_case,
        "keywords": draft.keywords,
        "requiresKeyword": draft.requires_keyword,
        "nameHints": draft.name_hints,
        "validator": draft.validator,
        "isEnabled": true,
    })
}

fn share(matched: u64, values: u64) -> f64 {
    if values == 0 {
        0.0
    } else {
        #[allow(clippy::cast_precision_loss)]
        {
            matched as f64 / values as f64
        }
    }
}

/// `toStoreVariantCount`.
pub fn to_store_variant_count<F>(
    counted: Option<&ShadowDraftCount>,
    group_locations: &[String],
    read_field_values: F,
) -> Option<DataTypeStoreVariantCount>
where
    F: Fn(&str) -> u64,
{
    let counted = counted?;
    let mut count = DataTypeStoreVariantCount::default();
    let group: HashSet<&str> = group_locations.iter().map(String::as_str).collect();
    let mut group_values = 0u64;
    let mut group_matched = 0u64;

    for &location in &group {
        let field = match counted.matched_fields.get(location) {
            Some(found) => ShadowFieldCount {
                values: found.values,
                matched: found.matched.min(found.values),
            },
            None => ShadowFieldCount {
                values: read_field_values(location),
                matched: 0,
            },
        };
        if field.values == 0 {
            continue;
        }
        count.fields.insert(location.to_string(), field);
        group_values += field.values;
        group_matched += field.matched;
    }

    let elsewhere_values = counted.values.saturating_sub(group_values);
    let elsewhere_matched = counted
        .matched
        .saturating_sub(group_matched)
        .min(elsewhere_values);
    count.elsewhere = ShadowFieldCount {
        values: elsewhere_values,
        matched: elsewhere_matched,
    };

    let mut whole: Vec<(&String, &ShadowFieldCount)> = counted
        .matched_fields
        .iter()
        .filter(|(location, field)| {
            !group.contains(location.as_str())
                && field.values >= MIN_PROOF_VALUES
                && share(field.matched, field.values) >= WHOLE_FIELD_MATCH_SHARE
        })
        .collect();
    whole.sort_by_key(|a| std::cmp::Reverse(a.1.matched));
    for (location, field) in whole.into_iter().take(MAX_PROOF_ALSO_IN) {
        count.whole_fields.insert(
            location.clone(),
            ShadowFieldCount {
                values: field.values,
                matched: field.matched.min(field.values),
            },
        );
    }

    Some(count)
}

/// `getDataTypeProof`.
pub fn get_data_type_proof(
    plan: &DataTypeProposalPlan,
    stores: &BTreeMap<String, DataTypeStoreCount>,
    variant: DataTypeDraftVariant,
) -> DataTypeProof {
    let mut group_locations: HashMap<&str, HashSet<&str>> = HashMap::new();
    let mut store_names: HashMap<&str, &str> = HashMap::new();
    for field in &plan.fields {
        group_locations
            .entry(field.data_store_id.as_str())
            .or_default()
            .insert(field.location.as_str());
        store_names.insert(field.data_store_id.as_str(), field.store_name.as_str());
    }

    let mut proof = DataTypeProof {
        variant,
        stores_in_group: u64::try_from(plan.store_count.max(group_locations.len())).unwrap_or(0),
        stores_counted: 0,
        fields_in_group: u64::try_from(plan.field_count.max(plan.fields.len())).unwrap_or(0),
        fields_counted: 0,
        group_values: 0,
        group_matched: 0,
        elsewhere_values: 0,
        elsewhere_matched: 0,
        scattered_values: 0,
        scattered_matched: 0,
        fields: Vec::new(),
        also_in: Vec::new(),
    };

    for (store_id, locations) in &group_locations {
        let Some(count) = stores
            .get(*store_id)
            .and_then(|entry| entry.variants.get(&variant))
        else {
            continue;
        };
        proof.stores_counted += 1;
        let store_name = store_names.get(store_id).copied().unwrap_or_default();

        for (location, field) in &count.fields {
            if !locations.contains(location.as_str()) || field.values == 0 {
                continue;
            }
            let matched = field.matched.min(field.values);
            proof.fields_counted += 1;
            proof.group_values += field.values;
            proof.group_matched += matched;
            proof.fields.push(DataTypeProofField {
                data_store_id: (*store_id).to_string(),
                store_name: store_name.to_string(),
                location: location.clone(),
                values: field.values,
                matched,
            });
        }

        let ew_matched = count.elsewhere.matched.min(count.elsewhere.values);
        proof.elsewhere_values += count.elsewhere.values;
        proof.elsewhere_matched += ew_matched;

        let mut whole_values = 0u64;
        let mut whole_matched = 0u64;
        for (location, field) in &count.whole_fields {
            let matched = field.matched.min(field.values);
            whole_values += field.values;
            whole_matched += matched;
            proof.also_in.push(DataTypeProofField {
                data_store_id: (*store_id).to_string(),
                store_name: store_name.to_string(),
                location: location.clone(),
                values: field.values,
                matched,
            });
        }

        proof.scattered_values += count.elsewhere.values.saturating_sub(whole_values);
        proof.scattered_matched += ew_matched.saturating_sub(whole_matched);
    }

    proof.scattered_matched = proof.scattered_matched.min(proof.scattered_values);
    proof.also_in.sort_by_key(|a| std::cmp::Reverse(a.matched));
    proof.also_in.truncate(MAX_PROOF_ALSO_IN);
    proof
}

/// `describeShare`: `"98%"`, `"0.1%"`, `"less than 0.1%"`, `"0%"`, `"100%"`.
pub fn describe_share(value: f64) -> String {
    let percent = value.clamp(0.0, 1.0) * 100.0;
    if percent == 0.0 {
        return "0%".to_string();
    }
    if percent == 100.0 {
        return "100%".to_string();
    }
    if percent < 0.1 {
        return "less than 0.1%".to_string();
    }
    if percent < 10.0 {
        let rounded = (percent * 10.0).round() / 10.0;
        return format!("{}%", ou_sandbox::js::value::number_to_js_string(rounded));
    }
    let whole = percent.round();
    if whole < 100.0 {
        format!("{}%", whole as i64)
    } else {
        let floored = (percent * 10.0).floor() / 10.0;
        format!("{}%", ou_sandbox::js::value::number_to_js_string(floored))
    }
}

/// `isEveryStoreCounted`.
pub fn is_every_store_counted(
    plan: &DataTypeProposalPlan,
    stores: &BTreeMap<String, DataTypeStoreCount>,
) -> bool {
    let since = DateTime::parse_from_rfc3339(&plan.proving_since).ok();
    let store_ids: HashSet<&str> = plan
        .fields
        .iter()
        .map(|f| f.data_store_id.as_str())
        .collect();
    if store_ids.is_empty() {
        return false;
    }
    for store_id in store_ids {
        let Some(counted) = stores.get(store_id) else {
            return false;
        };
        let Ok(at) = DateTime::parse_from_rfc3339(&counted.scanned_at) else {
            return false;
        };
        if let Some(since) = since {
            if at < since {
                return false;
            }
        }
    }
    true
}

/// `decideDataTypeProof`.
pub fn decide_data_type_proof(
    plan: &DataTypeProposalPlan,
    stores: &BTreeMap<String, DataTypeStoreCount>,
    now: DateTime<Utc>,
) -> DataTypeProofDecision {
    let is_over = match DateTime::parse_from_rfc3339(&plan.proving_until) {
        Ok(until) => now >= until.with_timezone(&Utc),
        Err(_) => true,
    };
    if !is_over && !is_every_store_counted(plan, stores) {
        return DataTypeProofDecision::Waiting;
    }

    let drafted = get_data_type_proof(plan, stores, DataTypeDraftVariant::AsDrafted);
    if drafted.group_values < MIN_PROOF_VALUES {
        return DataTypeProofDecision::Drop {
            reason: DataTypeDropReason::NotScanned,
            proof: Some(drafted),
        };
    }
    if share(drafted.group_matched, drafted.group_values) < MIN_GROUP_MATCH_SHARE {
        return DataTypeProofDecision::Drop {
            reason: DataTypeDropReason::MissesItsFields,
            proof: Some(drafted),
        };
    }
    if share(drafted.scattered_matched, drafted.scattered_values) <= MAX_SCATTERED_MATCH_SHARE {
        return DataTypeProofDecision::Propose(drafted);
    }

    let narrowed = get_data_type_proof(plan, stores, DataTypeDraftVariant::Narrowed);
    if narrowed.group_values >= MIN_PROOF_VALUES
        && share(narrowed.group_matched, narrowed.group_values) >= MIN_GROUP_MATCH_SHARE
        && share(narrowed.scattered_matched, narrowed.scattered_values) <= MAX_SCATTERED_MATCH_SHARE
    {
        return DataTypeProofDecision::Propose(narrowed);
    }

    DataTypeProofDecision::Drop {
        reason: DataTypeDropReason::ReachesTooFar,
        proof: Some(drafted),
    }
}

/// `getOfferedDraft`.
pub fn get_offered_draft(plan: &DataTypeProposalPlan) -> &DataTypeDraft {
    if plan
        .proof
        .as_ref()
        .is_some_and(|p| p.variant == DataTypeDraftVariant::Narrowed)
    {
        &plan.narrowed
    } else {
        &plan.draft
    }
}

fn read_count(value: Option<&Value>) -> u64 {
    value
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n > 0.0)
        .map_or(0, |n| n.floor() as u64)
}

fn read_shapes(value: Option<&Value>) -> Vec<UnplacedValueShape> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            let shape = obj.get("shape")?.as_str()?;
            let share = obj.get("share")?.as_f64()?;
            (is_value_shape(shape) && (0.0..=1.0).contains(&share)).then(|| UnplacedValueShape {
                shape: shape.to_string(),
                share,
            })
        })
        .take(MAX_FIELD_SHAPES)
        .collect()
}

fn read_proof_fields(value: Option<&Value>) -> Vec<DataTypeProofField> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            let data_store_id = obj.get("dataStoreId")?.as_str()?.to_string();
            let location = read_text(obj.get("location"), MAX_UNPLACED_LOCATION_LENGTH);
            let values = read_count(obj.get("values"));
            Some(DataTypeProofField {
                data_store_id,
                store_name: read_text(obj.get("storeName"), 200),
                location,
                values,
                matched: read_count(obj.get("matched")).min(values),
            })
        })
        .take(MAX_PLAN_FIELDS)
        .collect()
}

fn read_proof(value: Option<&Value>) -> Option<DataTypeProof> {
    let raw = value?.as_object()?;
    let variant = match raw.get("variant").and_then(Value::as_str)? {
        "AsDrafted" => DataTypeDraftVariant::AsDrafted,
        "Narrowed" => DataTypeDraftVariant::Narrowed,
        _ => return None,
    };
    let group_values = read_count(raw.get("groupValues"));
    let elsewhere_values = read_count(raw.get("elsewhereValues"));
    let scattered_values = read_count(raw.get("scatteredValues"));
    Some(DataTypeProof {
        variant,
        stores_in_group: read_count(raw.get("storesInGroup")),
        stores_counted: read_count(raw.get("storesCounted")),
        fields_in_group: read_count(raw.get("fieldsInGroup")),
        fields_counted: read_count(raw.get("fieldsCounted")),
        group_values,
        group_matched: read_count(raw.get("groupMatched")).min(group_values),
        elsewhere_values,
        elsewhere_matched: read_count(raw.get("elsewhereMatched")).min(elsewhere_values),
        scattered_values,
        scattered_matched: read_count(raw.get("scatteredMatched")).min(scattered_values),
        fields: read_proof_fields(raw.get("fields")),
        also_in: read_proof_fields(raw.get("alsoIn"))
            .into_iter()
            .take(MAX_PROOF_ALSO_IN)
            .collect(),
    })
}

/// `readDataTypeProposalPlan`: defensive reader for a stored `AddDataType` plan.
pub fn read_data_type_proposal_plan(value: Option<&Value>) -> Option<DataTypeProposalPlan> {
    let raw = value?.as_object()?;
    let draft = read_data_type_draft(raw.get("draft")?)?;
    let narrowed = raw
        .get("narrowed")
        .and_then(read_data_type_draft)
        .unwrap_or_else(|| draft.clone());
    let group_key = read_text(raw.get("groupKey"), 100);
    if group_key.is_empty() {
        return None;
    }
    let fields: Vec<DataTypeGroupField> = raw
        .get("fields")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let entry = item.as_object()?;
                    let data_store_id = entry.get("dataStoreId")?.as_str()?.to_string();
                    let location = read_text(entry.get("location"), MAX_UNPLACED_LOCATION_LENGTH);
                    if location.is_empty() {
                        return None;
                    }
                    let service_id = read_text(entry.get("serviceId"), 100);
                    Some(DataTypeGroupField {
                        data_store_id,
                        store_name: read_text(entry.get("storeName"), 200),
                        store_kind: read_text(entry.get("storeKind"), 100),
                        service_id: (!service_id.is_empty()).then_some(service_id),
                        location,
                        location_kind: read_text(entry.get("locationKind"), 100),
                        shapes: read_shapes(entry.get("shapes")),
                        value_count: usize::try_from(read_count(entry.get("valueCount")))
                            .unwrap_or(0),
                    })
                })
                .take(MAX_PLAN_FIELDS)
                .collect()
        })
        .unwrap_or_default();
    let distinct_stores: HashSet<&str> = fields.iter().map(|f| f.data_store_id.as_str()).collect();
    let field_count = usize::try_from(read_count(raw.get("fieldCount")))
        .unwrap_or(0)
        .max(fields.len());
    let store_count = usize::try_from(read_count(raw.get("storeCount")))
        .unwrap_or(0)
        .max(distinct_stores.len());
    Some(DataTypeProposalPlan {
        group_key,
        skeleton: read_text(raw.get("skeleton"), 100),
        words: read_draft_words(raw.get("words")),
        fields,
        field_count,
        store_count,
        shapes: read_shapes(raw.get("shapes")),
        draft,
        narrowed,
        reason: read_text(raw.get("reason"), MAX_DRAFT_REASON_LENGTH),
        proving_since: read_text(raw.get("provingSince"), 40),
        proving_until: read_text(raw.get("provingUntil"), 40),
        proof: read_proof(raw.get("proof")),
    })
}

fn read_field_counts(
    value: Option<&Value>,
    max_fields: usize,
) -> BTreeMap<String, ShadowFieldCount> {
    let mut counts = BTreeMap::new();
    let Some(obj) = value.and_then(Value::as_object) else {
        return counts;
    };
    for (location, field) in obj {
        if counts.len() >= max_fields
            || location.is_empty()
            || location.encode_utf16().count() > MAX_UNPLACED_LOCATION_LENGTH
        {
            continue;
        }
        let Some(field_obj) = field.as_object() else {
            continue;
        };
        let values = read_count(field_obj.get("values"));
        counts.insert(
            location.clone(),
            ShadowFieldCount {
                values,
                matched: read_count(field_obj.get("matched")).min(values),
            },
        );
    }
    counts
}

/// `readDataTypeStoreCounts`: reads per-store shadow counts from a proposal's `result.stores`.
pub fn read_data_type_store_counts(value: Option<&Value>) -> BTreeMap<String, DataTypeStoreCount> {
    let mut stores = BTreeMap::new();
    let Some(obj) = value.and_then(Value::as_object) else {
        return stores;
    };
    for (store_id, raw) in obj {
        if stores.len() >= MAX_PLAN_FIELDS {
            break;
        }
        let Some(entry) = raw.as_object() else {
            continue;
        };
        let scanned_at = read_text(entry.get("scannedAt"), 40);
        if scanned_at.is_empty() || DateTime::parse_from_rfc3339(&scanned_at).is_err() {
            continue;
        }
        let mut variants = BTreeMap::new();
        if let Some(raw_variants) = entry.get("variants").and_then(Value::as_object) {
            for variant in DATA_TYPE_DRAFT_VARIANTS {
                let Some(counted) = raw_variants
                    .get(variant.as_str())
                    .and_then(Value::as_object)
                else {
                    continue;
                };
                let ew_obj = counted.get("elsewhere").and_then(Value::as_object);
                let ew_values = read_count(ew_obj.and_then(|o| o.get("values")));
                let ew_matched = read_count(ew_obj.and_then(|o| o.get("matched"))).min(ew_values);
                variants.insert(
                    variant,
                    DataTypeStoreVariantCount {
                        fields: read_field_counts(counted.get("fields"), MAX_PLAN_FIELDS),
                        elsewhere: ShadowFieldCount {
                            values: ew_values,
                            matched: ew_matched,
                        },
                        whole_fields: read_field_counts(
                            counted.get("wholeFields"),
                            MAX_PROOF_ALSO_IN,
                        ),
                    },
                );
            }
        }
        stores.insert(
            store_id.clone(),
            DataTypeStoreCount {
                scanned_at,
                variants,
            },
        );
    }
    stores
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_pattern_and_formats_shares() {
        assert_eq!(describe_share(0.0), "0%");
        assert_eq!(describe_share(1.0), "100%");
        assert_eq!(describe_share(0.0005), "less than 0.1%");
        assert_eq!(describe_share(0.001), "0.1%");
        assert_eq!(describe_share(0.98), "98%");
        assert_eq!(describe_share(0.9999), "99.9%");

        let draft = DataTypeDraft {
            name: "Policy number".to_string(),
            description: "Format AA-9999999".to_string(),
            category: "Confidential".to_string(),
            sensitivity: "Confidential".to_string(),
            pattern: r"\b[A-Z]{2}-?\d{7}\b".to_string(),
            ignore_case: false,
            keywords: vec!["policy".to_string()],
            requires_keyword: false,
            name_hints: vec!["policy no".to_string()],
            validator: "None".to_string(),
        };
        // Wait: category must be valid DataCategory:
        let valid = DataTypeDraft {
            category: "Contact and identity".to_string(),
            ..draft
        };
        assert_eq!(
            check_data_type_draft(
                &valid,
                Some(&[UnplacedValueShape {
                    shape: "AA-9999999".to_string(),
                    share: 1.0,
                }])
            ),
            None
        );
        let plain_word = DataTypeDraft {
            pattern: r"\b[a-z]{4}\b".to_string(),
            ..valid
        };
        assert_eq!(
            check_data_type_draft(&plain_word, None),
            Some(DataTypeDraftProblem::FindsPlainWords)
        );
    }
}
