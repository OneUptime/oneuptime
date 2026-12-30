//! Whether a scrub rule already hides what a telemetry finding found (the coverage half of
//! Node's `Server/Utils/DataSecurity/Telemetry/TelemetryScrubCoverage.ts`, with
//! `Types/Telemetry/ScrubRuleProof.ts`, at `9d77202ce4e`).
//!
//! A finding in telemetry names a data type and a location. Ingest's scrub rules hide data before
//! it is stored, so a finding a rule already covers is old data waiting for its retention, not a
//! leak still flowing. A rule covers a finding only when ingest would run it there:
//!
//! - on the right records: log rules for logs (and a RUM application's logs and sessions' tags),
//!   trace rules for spans, exceptions and AI calls, metric pipeline rules for metrics;
//! - on the right field, as a rule's fields to scrub say, or every field when left empty;
//! - with a pattern that finds this type: a built-in pattern finds its own type; a Custom Regex
//!   rule of exactly the pattern "Scrub it" makes for the type
//!   ([`super::scrub_pattern_of_data_type`]) finds what the type's shapes find; a sensitive-keys
//!   rule hides the whole value of every attribute whose key looks sensitive; a Named Attributes
//!   rule hides the whole value of an attribute it names;
//! - or a rule that carries a proof for the finding's place: it was run, through the code ingest
//!   runs, on the very records the finding was seen in, and the data type was found in none of
//!   them afterwards - while it is still the rule that was proven;
//! - for its own service's records alone, a rule of one service.
//!
//! A metric pipeline rule that redacts or removes the finding's attribute covers it - on every row,
//! or on the rows "Scrub it" picks: those whose value holds the type's built-in pattern type, or
//! its own pattern - as does a Drop rule with no filter, which stores none of the service's
//! metrics, or one of the filter "Drop this metric" makes, for a type in a metric's name.
//!
//! A type's own pattern finds only what the type's shapes find: a finding some of whose values
//! were found only by the words around them or the key they are under - nine digits beside "ITIN",
//! a "123" under `cvv` - or by the names-and-addresses model, is not hidden by it
//! ([`is_finding_hidden_by_type_pattern`]); one that does not say how they were found is taken as
//! found so, where its type can be.

use ou_data_classifier::custom_data_type_detector::is_custom_data_type_id;
use ou_db_ch::attribute_keys;
use ou_sandbox::js::regexp::JsRegExp;
use ou_telemetry::pipelines::{
    compared_scrub_rule_key, is_sensitive_attribute_key, ScrubRuleKeyMatcher,
};
use ou_telemetry::scrub_rules::read_scrub_rule_keys;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::kinds::kind;
use super::scrub_pattern_of_data_type::{
    build_scrub_pattern_for_data_type, can_be_found_by_context, scrub_pattern_of_data_type,
};
use super::telemetry_scrub_target::{
    is_metric_name_finding, scrub_target, ScrubRuleSignal, ScrubTarget, ScrubbedField,
};
use crate::scrub_rule_readers::CORRELATION_ID_ATTRIBUTE_KEYS;

/// The pattern types of log and trace scrub rules (`LogScrubPatternType`, `TraceScrubPatternType`).
const SCRUB_PATTERN_TYPES: &[&str] = &[
    "email",
    "creditCard",
    "ssn",
    "phoneNumber",
    "ipAddress",
    "postalCode",
    "coordinates",
    "sensitiveKeys",
    "namedKeys",
    "custom",
];
const CUSTOM_PATTERN_TYPE: &str = "custom";
/// `SCRUB_RULE_REGEX_FLAGS`.
const SCRUB_RULE_REGEX_FLAGS: &str = "g";
const SENSITIVE_KEYS_PATTERN_TYPE: &str = "sensitiveKeys";
const NAMED_KEYS_PATTERN_TYPE: &str = "namedKeys";

/// `LogScrubField`, and a log rule's default.
const LOG_SCRUB_FIELDS: &[&str] = &["body", "attributes", "both"];
const LOG_DEFAULT_FIELDS: &str = "both";
/// `TraceScrubField`, and a trace rule's default.
const TRACE_SCRUB_FIELDS: &[&str] = &["name", "attributes", "events", "all"];
const TRACE_DEFAULT_FIELDS: &str = "all";

/// `MetricPipelineRuleType`'s that hide an attribute's value, and the one that drops points.
const METRIC_REDACT_ATTRIBUTE: &str = "RedactAttribute";
const METRIC_REMOVE_ATTRIBUTE: &str = "RemoveAttribute";
const METRIC_DROP: &str = "Drop";
/// `MetricPipelineRuleFilterCheckOn`'s and `MetricPipelineRuleFilterConditionType`'s.
const METRIC_FILTER_ON_ATTRIBUTE: &str = "Attribute";
const METRIC_FILTER_ON_METRIC_NAME: &str = "Metric Name";
const METRIC_FILTER_MATCHES_PATTERN_TYPE: &str = "Matches Pattern Type";
const METRIC_FILTER_MATCHES_REGEX: &str = "Matches Regex";

/// `DATA_TYPE_OF_SCRUB_PATTERN_TYPE`: the data type each built-in pattern type finds.
fn data_type_of_pattern_type(pattern_type: &str) -> Option<&'static str> {
    Some(match pattern_type {
        "email" => "email-address",
        "creditCard" => "credit-card-number",
        "ssn" => "us-ssn",
        "phoneNumber" => "phone-number",
        "ipAddress" => "ip-address",
        "postalCode" => "postal-code",
        "coordinates" => "geolocation",
        _ => return None,
    })
}

/// `METRIC_PATTERN_TYPE_OF_DATA_TYPE`: the types whose metric rule matches a built-in pattern.
fn metric_pattern_type_of_data_type(data_type_id: &str) -> Option<&'static str> {
    Some(match data_type_id {
        "ip-address" => "ipAddress",
        "email-address" => "email",
        "credit-card-number" => "creditCard",
        "phone-number" => "phoneNumber",
        "us-ssn" => "ssn",
        "postal-code" => "postalCode",
        "geolocation" => "coordinates",
        _ => return None,
    })
}

/// One place a rule was proven for (`ScrubRuleProofPlace`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrubRuleProofPlace {
    pub data_type_id: String,
    pub location: String,
    /// The store's kind: the same location means another place in another kind.
    pub kind: String,
}

/// A rule's proof, as its row keeps it (`ScrubRuleProof`), read strictly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrubRuleProof {
    pub fingerprint: String,
    pub places: Vec<ScrubRuleProofPlace>,
    pub values_with_data: u64,
    pub values_still_with_data: u64,
}

/// `SCRUB_RULE_PROOF_VERSION`.
const SCRUB_RULE_PROOF_VERSION: f64 = 1.0;

/// `readScrubRuleProof`: a proof as stored - anything that is not one is no proof.
pub fn read_scrub_rule_proof(value: Option<&Value>) -> Option<ScrubRuleProof> {
    let raw = value?.as_object()?;
    let text = |key: &str| raw.get(key).and_then(Value::as_str).unwrap_or_default();
    let fingerprint = text("fingerprint");
    let is_fingerprint = fingerprint.len() == 16
        && fingerprint
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if raw.get("version").and_then(Value::as_f64) != Some(SCRUB_RULE_PROOF_VERSION)
        || !is_fingerprint
    {
        return None;
    }
    // A count: a whole number, none below 0.
    let count = |key: &str| -> Option<u64> {
        let value = raw.get(key)?;
        value.as_u64().or_else(|| {
            value
                .as_f64()
                .filter(|n| n.fract() == 0.0 && *n >= 0.0)
                .map(|n| n as u64)
        })
    };
    let counts = [
        count("findingRecordsRead"),
        count("recordsRead"),
        count("valuesWithData"),
        count("valuesStillWithData"),
        count("otherValues"),
        count("otherValuesChanged"),
    ];
    if counts.iter().any(Option::is_none) {
        return None;
    }
    let mut places = Vec::new();
    for place in raw
        .get("places")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let field = |key: &str| {
            ou_database_agent::js::js_trim(
                place.get(key).and_then(Value::as_str).unwrap_or_default(),
            )
            .to_string()
        };
        let (data_type_id, location, kind) =
            (field("dataTypeId"), field("location"), field("kind"));
        if !data_type_id.is_empty() && !location.is_empty() && !kind.is_empty() {
            places.push(ScrubRuleProofPlace {
                data_type_id,
                location,
                kind,
            });
        }
    }
    Some(ScrubRuleProof {
        fingerprint: fingerprint.to_string(),
        places,
        values_with_data: counts[2].unwrap_or(0),
        values_still_with_data: counts[3].unwrap_or(0),
    })
}

/// What a rule's fingerprint reads (`ScrubRuleFingerprintInput`).
#[derive(Debug, Clone, Copy)]
pub struct ScrubRuleFingerprintInput<'a> {
    pub signal: ScrubRuleSignal,
    pub pattern_type: &'a str,
    pub custom_regex: Option<&'a str>,
    pub attribute_keys: Option<&'a Value>,
    pub scrub_action: Option<&'a str>,
    pub fields_to_scrub: Option<&'a str>,
    /// The service it is for, in lower case; "" for every service (`readScopeId`).
    pub service_id: &'a str,
}

/// `getScrubRuleFingerprint`: what decides what a rule hides, and where, as 16 hex digits.
pub fn scrub_rule_fingerprint(rule: &ScrubRuleFingerprintInput<'_>) -> String {
    let mut keys: Vec<String> = read_scrub_rule_keys(rule.attribute_keys)
        .iter()
        .map(|key| compared_scrub_rule_key(key))
        .collect();
    keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    let trimmed =
        |text: Option<&str>| ou_database_agent::js::js_trim(text.unwrap_or_default()).to_string();
    let text = json!([
        rule.signal.as_str(),
        trimmed(Some(rule.pattern_type)),
        if rule.pattern_type == CUSTOM_PATTERN_TYPE {
            rule.custom_regex.unwrap_or_default()
        } else {
            ""
        },
        keys,
        trimmed(rule.scrub_action),
        trimmed(rule.fields_to_scrub),
        rule.service_id,
    ])
    .to_string();
    hex::encode(Sha256::digest(text.as_bytes()))[..16].to_string()
}

/// `isScrubRuleProven`: whether a rule carries a proof of itself as it is now.
pub fn is_scrub_rule_proven(rule: &ScrubRuleFingerprintInput<'_>, proof: &ScrubRuleProof) -> bool {
    proof.fingerprint == scrub_rule_fingerprint(rule)
        && proof.values_with_data > 0
        && proof.values_still_with_data == 0
}

/// A metric pipeline rule's filter (`MetricPipelineRuleFilterCondition`), as `filterText` reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetricFilter {
    pub check_on: String,
    pub attribute_key: String,
    pub condition_type: String,
    pub value: String,
}

impl MetricFilter {
    fn read(value: &Value) -> Self {
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        Self {
            check_on: text("checkOn"),
            attribute_key: ou_database_agent::js::js_trim(&text("attributeKey")).to_string(),
            condition_type: text("conditionType"),
            value: text("value"),
        }
    }
}

/// An enabled rule as the coverage reads it (`CoveringScrubRule`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoveringScrubRule {
    pub id: String,
    pub name: String,
    pub signal: ScrubRuleSignal,
    pub pattern_type: String,
    pub custom_regex: Option<String>,
    /// As ingest reads it: the default when the rule left it empty.
    pub fields_to_scrub: String,
    /// A metric pipeline rule's: the attribute it redacts or removes.
    pub attribute_key: Option<String>,
    /// The service it is for, in lower case; none for every service.
    pub service_id: Option<String>,
    /// A metric pipeline rule's: the rows it applies to.
    pub filters: Vec<MetricFilter>,
    /// A log or trace rule's attributes, when it names them.
    pub attribute_keys: Vec<String>,
    /// The places its proof covers, when it carries one of itself as it is now.
    pub proven_places: Vec<ScrubRuleProofPlace>,
}

/// A project's enabled rules (`ScrubCoverage`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScrubCoverage {
    pub rules: Vec<CoveringScrubRule>,
}

/// A finding as the coverage reads it (`TelemetryFindingReference`).
#[derive(Debug, Clone, Copy)]
pub struct TelemetryFindingReference<'a> {
    pub kind: &'a str,
    pub data_type_id: &'a str,
    pub location: &'a str,
    /// The service the store is the telemetry of.
    pub service_id: Option<&'a str>,
    /// Whether some of its values were found only beside the words that name their type or
    /// under its location's name (`DataStoreFinding.isFoundByContext`); none when not known,
    /// which is taken as found so, where the type can be.
    pub is_found_by_context: Option<bool>,
    /// Whether some of its values were found by the names-and-addresses model
    /// (`DataStoreFinding.isFoundByModel`).
    pub is_found_by_model: Option<bool>,
}

/// `isFoundByShapeAlone`: whether every value of a finding was found by its type's shape alone -
/// none by the names-and-addresses model, and none only by the words around it or the key it is
/// under: known not to have been, or of a type that never is.
pub fn is_found_by_shape_alone(finding: &TelemetryFindingReference<'_>) -> bool {
    if finding.is_found_by_model == Some(true) {
        return false;
    }
    !can_be_found_by_context(finding.data_type_id) || finding.is_found_by_context == Some(false)
}

/// `isFindingHiddenByTypePattern`: whether the pattern "Scrub it" makes for the finding's type
/// hides what it found - the pattern holds every detector of the type that needs no context, and
/// every value was found by the type's shape alone.
pub fn is_finding_hidden_by_type_pattern(finding: &TelemetryFindingReference<'_>) -> bool {
    scrub_pattern_of_data_type(finding.data_type_id).is_whole && is_found_by_shape_alone(finding)
}

/// `doesScrubRuleScrubNothing`.
fn does_scrub_rule_scrub_nothing(
    pattern_type: &str,
    custom_regex: Option<&str>,
    fields_to_scrub: Option<&str>,
    attribute_keys: Option<&Value>,
    known_fields: &[&str],
) -> bool {
    if !SCRUB_PATTERN_TYPES.contains(&pattern_type) {
        return true;
    }
    if pattern_type == NAMED_KEYS_PATTERN_TYPE && read_scrub_rule_keys(attribute_keys).is_empty() {
        return true;
    }
    // Left empty, ingest scrubs every field; a value it does not know, none of them.
    if pattern_type != SENSITIVE_KEYS_PATTERN_TYPE
        && pattern_type != NAMED_KEYS_PATTERN_TYPE
        && fields_to_scrub
            .is_some_and(|fields| !fields.is_empty() && !known_fields.contains(&fields))
    {
        return true;
    }
    if pattern_type != CUSTOM_PATTERN_TYPE {
        return false;
    }
    // Compiled as stored (`compileScrubRuleCustomRegex`): only an empty pattern is none.
    let pattern = custom_regex.unwrap_or_default();
    pattern.is_empty() || JsRegExp::compile(pattern, SCRUB_RULE_REGEX_FLAGS).is_err()
}

/// A log or trace scrub rule as its row holds it.
#[derive(Debug, Clone, Default)]
pub struct ScrubRuleRow {
    pub id: String,
    pub name: Option<String>,
    pub pattern_type: Option<String>,
    pub custom_regex: Option<String>,
    pub fields_to_scrub: Option<String>,
    pub service_id: Option<String>,
    pub attribute_keys: Option<Value>,
    pub scrub_action: Option<String>,
    pub proof: Option<Value>,
}

/// A metric pipeline rule as its row holds it.
#[derive(Debug, Clone, Default)]
pub struct MetricRuleRow {
    pub id: String,
    pub name: Option<String>,
    pub rule_type: Option<String>,
    pub add_attribute_key: Option<String>,
    pub service_id: Option<String>,
    pub filters: Option<Value>,
}

/// `toCoveringRule`: a log or trace rule as a covering rule, or none for one that scrubs nothing.
pub fn to_covering_rule(rule: &ScrubRuleRow, signal: ScrubRuleSignal) -> Option<CoveringScrubRule> {
    let pattern_type = rule.pattern_type.as_deref()?;
    if rule.id.is_empty() {
        return None;
    }
    let (known_fields, default_fields) = match signal {
        ScrubRuleSignal::Log => (LOG_SCRUB_FIELDS, LOG_DEFAULT_FIELDS),
        _ => (TRACE_SCRUB_FIELDS, TRACE_DEFAULT_FIELDS),
    };
    if does_scrub_rule_scrub_nothing(
        pattern_type,
        rule.custom_regex.as_deref(),
        rule.fields_to_scrub.as_deref(),
        rule.attribute_keys.as_ref(),
        known_fields,
    ) {
        return None;
    }
    // `getScrubRuleServiceId`: in lower case, none for every service.
    let service_id = rule
        .service_id
        .as_deref()
        .map(|id| ou_database_agent::js::js_trim(id).to_lowercase())
        .filter(|id| !id.is_empty());
    let attribute_keys = if pattern_type == SENSITIVE_KEYS_PATTERN_TYPE {
        Vec::new()
    } else {
        read_scrub_rule_keys(rule.attribute_keys.as_ref())
    };
    // A proof of the rule as it is now: the rule as saved - its fields as written, not as ingest
    // defaults them - is what was proven.
    let proven_places = read_scrub_rule_proof(rule.proof.as_ref())
        .filter(|proof| {
            is_scrub_rule_proven(
                &ScrubRuleFingerprintInput {
                    signal,
                    pattern_type,
                    custom_regex: rule.custom_regex.as_deref(),
                    attribute_keys: rule.attribute_keys.as_ref(),
                    scrub_action: rule.scrub_action.as_deref(),
                    fields_to_scrub: rule.fields_to_scrub.as_deref(),
                    service_id: service_id.as_deref().unwrap_or_default(),
                },
                proof,
            )
        })
        .map(|proof| proof.places)
        .unwrap_or_default();
    Some(CoveringScrubRule {
        id: rule.id.clone(),
        name: rule.name.clone().unwrap_or_default(),
        signal,
        pattern_type: pattern_type.to_string(),
        custom_regex: rule.custom_regex.clone().filter(|regex| !regex.is_empty()),
        fields_to_scrub: rule
            .fields_to_scrub
            .clone()
            .filter(|fields| !fields.is_empty())
            .unwrap_or_else(|| default_fields.to_string()),
        attribute_key: None,
        service_id,
        filters: Vec::new(),
        attribute_keys,
        proven_places,
    })
}

/// `toCoveringMetricRule`: an enabled metric pipeline rule that hides an attribute's value
/// (Redact or Remove Attribute), or drops points (Drop), as a covering rule - none for any other
/// rule.
pub fn to_covering_metric_rule(rule: &MetricRuleRow) -> Option<CoveringScrubRule> {
    let rule_type = rule.rule_type.as_deref()?;
    if rule.id.is_empty() {
        return None;
    }
    let attribute_key =
        ou_database_agent::js::js_trim(rule.add_attribute_key.as_deref().unwrap_or_default())
            .to_string();
    let is_drop = rule_type == METRIC_DROP;
    if !is_drop
        && (attribute_key.is_empty()
            || (rule_type != METRIC_REDACT_ATTRIBUTE && rule_type != METRIC_REMOVE_ATTRIBUTE))
    {
        return None;
    }
    let filters = match &rule.filters {
        Some(Value::Array(filters)) => filters.iter().map(MetricFilter::read).collect(),
        _ => Vec::new(),
    };
    Some(CoveringScrubRule {
        id: rule.id.clone(),
        name: rule.name.clone().unwrap_or_default(),
        signal: ScrubRuleSignal::Metric,
        pattern_type: rule_type.to_string(),
        custom_regex: None,
        // A Drop rule's filters name the metric: no attribute is its part.
        fields_to_scrub: if is_drop { "name" } else { "attributes" }.to_string(),
        attribute_key: (!is_drop).then_some(attribute_key),
        service_id: rule.service_id.clone().filter(|id| !id.is_empty()),
        filters,
        attribute_keys: Vec::new(),
        proven_places: Vec::new(),
    })
}

fn text_of(row: &sqlx::postgres::PgRow, column: &str) -> Option<String> {
    row.try_get::<Option<String>, _>(column).ok().flatten()
}

fn id_of(row: &sqlx::postgres::PgRow, column: &str) -> Option<String> {
    row.try_get::<Option<Uuid>, _>(column)
        .ok()
        .flatten()
        .map(|id| id.to_string())
}

fn json_of(row: &sqlx::postgres::PgRow, column: &str) -> Option<Value> {
    row.try_get::<Option<Value>, _>(column).ok().flatten()
}

/// The most rules of each kind read (`LIMIT_MAX`).
const MAX_RULES: i64 = 10_000;

/// `getScrubCoverage`: a project's enabled log and trace scrub rules, and the metric pipeline
/// rules that hide an attribute or drop points, read as OneUptime itself - each list in its own
/// order.
pub async fn scrub_coverage(pool: &PgPool, project_id: Uuid) -> Result<ScrubCoverage, sqlx::Error> {
    let mut rules = Vec::new();
    for (table, signal) in [
        ("LogScrubRule", ScrubRuleSignal::Log),
        ("TraceScrubRule", ScrubRuleSignal::Trace),
    ] {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", "name", "patternType", "customRegex", "fieldsToScrub", "serviceId",
                      "attributeKeys", "scrubAction", "proof"
               FROM "{table}"
               WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL
               ORDER BY "sortOrder" ASC, "createdAt" ASC
               LIMIT $2"#
        )))
        .bind(project_id)
        .bind(MAX_RULES)
        .fetch_all(pool)
        .await?;
        rules.extend(rows.iter().filter_map(|row| {
            to_covering_rule(
                &ScrubRuleRow {
                    id: id_of(row, "_id").unwrap_or_default(),
                    name: text_of(row, "name"),
                    pattern_type: text_of(row, "patternType"),
                    custom_regex: text_of(row, "customRegex"),
                    fields_to_scrub: text_of(row, "fieldsToScrub"),
                    service_id: id_of(row, "serviceId"),
                    attribute_keys: json_of(row, "attributeKeys"),
                    scrub_action: text_of(row, "scrubAction"),
                    proof: json_of(row, "proof"),
                },
                signal,
            )
        }));
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "ruleType", "addAttributeKey", "serviceId", "filters"
           FROM "MetricPipelineRule"
           WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL
           ORDER BY "sortOrder" ASC, "createdAt" ASC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_RULES)
    .fetch_all(pool)
    .await?;
    rules.extend(rows.iter().filter_map(|row| {
        to_covering_metric_rule(&MetricRuleRow {
            id: id_of(row, "_id").unwrap_or_default(),
            name: text_of(row, "name"),
            rule_type: text_of(row, "ruleType"),
            add_attribute_key: text_of(row, "addAttributeKey"),
            service_id: id_of(row, "serviceId"),
            filters: json_of(row, "filters"),
        })
    }));
    Ok(ScrubCoverage { rules })
}

/// `ruleScrubsField`: whether ingest runs a rule over a part of the record.
fn rule_scrubs_field(rule: &CoveringScrubRule, field: ScrubbedField) -> bool {
    match rule.signal {
        ScrubRuleSignal::Log => match rule.fields_to_scrub.as_str() {
            "both" => matches!(field, ScrubbedField::Body | ScrubbedField::Attributes),
            "body" => field == ScrubbedField::Body,
            "attributes" => field == ScrubbedField::Attributes,
            _ => false,
        },
        _ => match rule.fields_to_scrub.as_str() {
            "all" => field != ScrubbedField::Body,
            "attributes" => field == ScrubbedField::Attributes,
            "events" => field == ScrubbedField::Events,
            "name" => field == ScrubbedField::Name,
            _ => false,
        },
    }
}

/// `sensitiveKeysRuleHides`: a value under a key that looks secret - but for a record's own
/// attribute that can hold its session or conversation id, which the rule keeps.
fn sensitive_keys_rule_hides(target: &ScrubTarget) -> bool {
    let Some(key) = target.key.as_deref().filter(|_| {
        matches!(
            target.field,
            ScrubbedField::Attributes | ScrubbedField::Events
        )
    }) else {
        return false;
    };
    let read = ou_database_agent::js::utf16_prefix(key, 1_024);
    is_sensitive_attribute_key(read)
        && !(target.field == ScrubbedField::Attributes
            && CORRELATION_ID_ATTRIBUTE_KEYS.contains(&key))
}

/// `isAttributeNamedByRule`.
fn is_attribute_named_by_rule(rule: &CoveringScrubRule, target: &ScrubTarget) -> bool {
    match target.key.as_deref().filter(|_| {
        matches!(
            target.field,
            ScrubbedField::Attributes | ScrubbedField::Events
        )
    }) {
        Some(key) => ScrubRuleKeyMatcher::new(&rule.attribute_keys).matches(key),
        None => false,
    }
}

/// `namedKeysRuleHides`: the attribute's own key is one the rule names, in a part of the record
/// it reads - but for a record's own session or conversation id.
fn named_keys_rule_hides(rule: &CoveringScrubRule, target: &ScrubTarget) -> bool {
    if target.field == ScrubbedField::Attributes
        && target
            .key
            .as_deref()
            .is_some_and(|key| CORRELATION_ID_ATTRIBUTE_KEYS.contains(&key))
    {
        return false;
    }
    if !is_attribute_named_by_rule(rule, target) {
        return false;
    }
    if rule.signal == ScrubRuleSignal::Log {
        return target.field == ScrubbedField::Attributes;
    }
    match rule.fields_to_scrub.as_str() {
        "attributes" => target.field == ScrubbedField::Attributes,
        "events" => target.field == ScrubbedField::Events,
        _ => true,
    }
}

/// `isRuleOfService`.
fn is_rule_of_service(rule: &CoveringScrubRule, finding: &TelemetryFindingReference<'_>) -> bool {
    let finding_service = finding.service_id.unwrap_or_default().to_lowercase();
    rule.service_id
        .as_deref()
        .is_none_or(|service| service.is_empty() || service.to_lowercase() == finding_service)
}

/// `getMetricScrubFiltersOfType`: the filters a metric rule for a data type under a key has when
/// it finds the type by its pattern - its built-in Pattern Type, or a Matches Regex filter of the
/// type's own pattern - or none, where no pattern can find the type.
fn metric_scrub_filters_of_type(data_type_id: &str, attribute_key: &str) -> Vec<MetricFilter> {
    let attribute_key = ou_database_agent::js::js_trim(attribute_key).to_string();
    if let Some(pattern_type) = metric_pattern_type_of_data_type(data_type_id) {
        return vec![MetricFilter {
            check_on: METRIC_FILTER_ON_ATTRIBUTE.to_string(),
            attribute_key,
            condition_type: METRIC_FILTER_MATCHES_PATTERN_TYPE.to_string(),
            value: pattern_type.to_string(),
        }];
    }
    own_pattern_of(data_type_id)
        .map(|pattern| {
            vec![MetricFilter {
                check_on: METRIC_FILTER_ON_ATTRIBUTE.to_string(),
                attribute_key,
                condition_type: METRIC_FILTER_MATCHES_REGEX.to_string(),
                value: pattern,
            }]
        })
        .unwrap_or_default()
}

/// The pattern "Scrub it" makes for a built-in type; none for one of the project's own.
fn own_pattern_of(data_type_id: &str) -> Option<String> {
    if is_custom_data_type_id(data_type_id) {
        return None;
    }
    build_scrub_pattern_for_data_type(data_type_id)
}

/// `hidesWhatTheFindingFound`: whether the filters "Scrub it" gives a metric rule let it hide what
/// a finding found - a Matches Pattern Type filter's built-in pattern finds what the detectors
/// find, a Matches Regex filter of the type's own pattern only what its shapes find.
fn hides_what_the_finding_found(
    filters: &[MetricFilter],
    finding: &TelemetryFindingReference<'_>,
) -> bool {
    filters.iter().all(|filter| {
        filter.condition_type != METRIC_FILTER_MATCHES_REGEX
            || is_finding_hidden_by_type_pattern(finding)
    })
}

/// `buildMetricDropFilters`: the filters a Drop rule for a metric's name holding a data type has -
/// the name has the type's shape - or none when no pattern can find the type.
fn metric_drop_filters(data_type_id: &str) -> Option<Vec<MetricFilter>> {
    own_pattern_of(data_type_id).map(|pattern| {
        vec![MetricFilter {
            check_on: METRIC_FILTER_ON_METRIC_NAME.to_string(),
            attribute_key: String::new(),
            condition_type: METRIC_FILTER_MATCHES_REGEX.to_string(),
            value: pattern,
        }]
    })
}

/// `metricRuleCovers`: it redacts or removes the finding's key, for its service or every
/// service, on every row - or only on the rows "Scrub it" would pick, which are found by that very
/// key. A filter a person wrote never counts.
fn metric_rule_covers(
    rule: &CoveringScrubRule,
    target: &ScrubTarget,
    finding: &TelemetryFindingReference<'_>,
) -> bool {
    let Some(key) = target.key.as_deref().filter(|key| !key.is_empty()) else {
        return false;
    };
    let is_named = |named: &str| attribute_keys(named).iter().any(|hidden| hidden == key);
    if !rule.attribute_key.as_deref().is_some_and(is_named) || !is_rule_of_service(rule, finding) {
        return false;
    }
    if rule.filters.is_empty() {
        return true;
    }
    let scrub_it = metric_scrub_filters_of_type(finding.data_type_id, key);
    !scrub_it.is_empty()
        && rule.filters == scrub_it
        && hides_what_the_finding_found(&scrub_it, finding)
}

/// `dropRuleCovers`: an enabled metric pipeline Drop rule keeps a metrics finding's data from
/// being stored - one with no filter, for its service or the project, drops every point of the
/// service's metrics; one with exactly the filter "Drop this metric" makes drops those whose name
/// holds the finding's type, which covers a finding in the name its type's shapes found.
fn drop_rule_covers(rule: &CoveringScrubRule, finding: &TelemetryFindingReference<'_>) -> bool {
    if rule.signal != ScrubRuleSignal::Metric
        || rule.pattern_type != METRIC_DROP
        || finding.kind != kind::TELEMETRY_METRICS
        || !is_rule_of_service(rule, finding)
    {
        return false;
    }
    if rule.filters.is_empty() {
        return true;
    }
    let drop_filters = is_metric_name_finding(Some(finding.kind), Some(finding.location))
        .then(|| metric_drop_filters(finding.data_type_id))
        .flatten();
    // A name's pattern finds what the type's shapes find there: a ZIP code beside "zip" is no
    // shape at all.
    drop_filters.is_some_and(|filters| rule.filters == filters) && is_found_by_shape_alone(finding)
}

/// `ruleCovers`.
fn rule_covers(
    rule: &CoveringScrubRule,
    target: &ScrubTarget,
    finding: &TelemetryFindingReference<'_>,
) -> bool {
    if rule.signal != target.signal {
        return false;
    }
    if rule.signal == ScrubRuleSignal::Metric {
        return metric_rule_covers(rule, target, finding);
    }
    // A rule for one service hides nothing in another's records.
    if !is_rule_of_service(rule, finding) {
        return false;
    }
    // Proven on the very records of this place, through ingest's own code.
    if rule.proven_places.iter().any(|place| {
        place.data_type_id == finding.data_type_id
            && place.location == finding.location
            && place.kind == finding.kind
    }) {
        return true;
    }
    if rule.pattern_type == SENSITIVE_KEYS_PATTERN_TYPE {
        // A key's whole value, whatever the rule's fields say - as ingest runs it.
        return sensitive_keys_rule_hides(target);
    }
    if rule.pattern_type == NAMED_KEYS_PATTERN_TYPE {
        // The whole value of the attribute it names, whatever it holds.
        return named_keys_rule_hides(rule, target);
    }
    if !rule_scrubs_field(rule, target.field) {
        return false;
    }
    // A pattern that names attributes reads only theirs.
    if !rule.attribute_keys.is_empty() && !is_attribute_named_by_rule(rule, target) {
        return false;
    }
    // The type's own pattern, as "Scrub it" made it - for a finding it finds whole: none of
    // whose values were found only by their words, their key or the model, which the pattern
    // does not read.
    if rule.pattern_type == CUSTOM_PATTERN_TYPE {
        return build_scrub_pattern_for_data_type(finding.data_type_id)
            .is_some_and(|pattern| rule.custom_regex.as_deref() == Some(pattern.as_str()))
            && is_finding_hidden_by_type_pattern(finding);
    }
    data_type_of_pattern_type(&rule.pattern_type) == Some(finding.data_type_id)
}

/// `doesScrubRuleCover`: whether `rule` covers `finding` at ingest.
pub fn does_scrub_rule_cover(
    rule: &CoveringScrubRule,
    finding: &TelemetryFindingReference<'_>,
) -> bool {
    scrub_target(Some(finding.kind), finding.location)
        .is_some_and(|target| rule_covers(rule, &target, finding))
        || drop_rule_covers(rule, finding)
}

/// `findCoveringScrubRule`: the first enabled rule that hides a finding at ingest - or drops it.
pub fn find_covering_scrub_rule<'a>(
    coverage: &'a ScrubCoverage,
    finding: &TelemetryFindingReference<'_>,
) -> Option<&'a CoveringScrubRule> {
    let target = scrub_target(Some(finding.kind), finding.location);
    coverage.rules.iter().find(|rule| {
        target
            .as_ref()
            .is_some_and(|target| rule_covers(rule, target, finding))
            || drop_rule_covers(rule, finding)
    })
}

/// `isFindingScrubbed`.
pub fn is_finding_scrubbed(
    coverage: &ScrubCoverage,
    finding: &TelemetryFindingReference<'_>,
) -> bool {
    find_covering_scrub_rule(coverage, finding).is_some()
}

#[cfg(test)]
mod tests;
