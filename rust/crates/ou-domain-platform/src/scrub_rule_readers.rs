//! What a scrub rule being written, or turned on, would take away (#10433):
//! `POST /api/telemetry/scrub-rule-readers` (Node's `ScrubRuleReadersAPI`). The log and trace scrub
//! rule forms ask before a rule is saved, and a rule's Enable asks before it is turned on: the
//! saved records of the project that read what the rule would hide, and what Security Events would
//! lose (`TelemetryScrubImpact.findScrubRuleReaders`). It never refuses a rule: it says, and the
//! person decides.
//!
//! For whoever may write a log or trace scrub rule, and named as they may read each record: the
//! rest are counted. It reads; it changes nothing.
//!
//! Whether a rule takes away what a saved query reads ([`does_scrub_rule_take_from`]) is asked of the
//! very pattern ingest runs ([`does_scrub_rule_find`]): the rule reaches the same records (the
//! signal, services that meet) and the same part of them, and hides what the reference reads there.
//! Which attributes hold what it hides is known, not guessed: those Data Security found its data
//! type under in the records it reaches, one whose name says it holds it ("customer_email"), and
//! those the client's address is sent under, for an IP Address rule.
//!
//! Every kind Node's lookup walks is walked ([`crate::telemetry_field_readers`]): monitors,
//! dashboards, saved views, recording rules and request SLOs. A kind whose records could not be
//! read is answered as not checked, which the form says, so the answer never claims that nothing
//! reads what the rule hides.

use crate::caller_guard::{CallerGuard, Check, Permissions};
use crate::dashboards_integrations::dashboard_pg_service;
use crate::data_observability::personal_data_columns::hinted_data_types;
use crate::drop_filter_impact::{security_events_sources, Signal};
use crate::service_map_details::{ok, read_body, server_failure, thrown, PROJECT_NOT_FOUND};
use crate::state::PlatformDomainState;
use crate::telemetry_field_readers::{
    dashboard_readers, monitor_readers, recording_rule_readers, saved_view_readers, slo_readers,
    FieldPart, FieldReference, FieldUse, ReaderQuestion, ReadersOfKind,
};
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use ou_db_ch::attribute_keys;
use ou_db_pg::{InteractionProps, PgService};
use ou_security::log_parsers::client_address_trust::span_address_attributes;
use ou_telemetry::pipelines::{
    compile_scrub_rules, does_scrub_rule_find, does_scrub_rule_find_under_key,
    is_sensitive_attribute_key, trim_js, CompiledScrubRule, ScrubActionType, ScrubFieldsTarget,
    ScrubPatternType, ScrubRule, ScrubRuleKeyMatcher,
};
use ou_telemetry::scrub_rules::read_scrub_rule_keys;
use ou_wire::ExceptionCode;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Who may ask anything here: a person of the project (`assertAuthenticatedProjectMember`).
static CALLER: CallerGuard = CallerGuard::thrown(&[Check::SignedIn, Check::Member]);

/// Who may write a log or trace scrub rule (`SCRUB_RULE_READERS_PERMISSIONS`).
const SCRUB_RULE_READERS_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "CreateProjectLogScrubRule",
    "EditProjectLogScrubRule",
    "CreateProjectTraceScrubRule",
    "EditProjectTraceScrubRule",
];

static WRITES_SCRUB_RULES: CallerGuard = CallerGuard::thrown(&[Check::Permitted(
    Permissions::Listed(SCRUB_RULE_READERS_PERMISSIONS),
    "You do not have permission to create or edit scrub rules, so OneUptime does not say what one would change.",
)]);

/// The pattern types a log rule, and a trace rule, may have (`LOG_SCRUB_PATTERN_TYPES`,
/// `TRACE_SCRUB_PATTERN_TYPES`, which are the same).
const SCRUB_PATTERN_TYPES: [&str; 10] = [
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

/// The fields a log rule scrubs (`LOG_SCRUB_FIELDS`).
const LOG_SCRUB_FIELDS: [&str; 3] = ["body", "attributes", "both"];

/// The fields a trace rule scrubs (`TRACE_SCRUB_FIELDS`).
const TRACE_SCRUB_FIELDS: [&str; 4] = ["name", "attributes", "events", "all"];

/// What a rule does with what it finds (`LogScrubAction`), in Node's order.
const SCRUB_ACTIONS: [&str; 3] = ["mask", "hash", "redact"];

const SENSITIVE_KEYS: &str = "sensitiveKeys";
const NAMED_KEYS: &str = "namedKeys";
const IP_ADDRESS: &str = "ipAddress";
const HASH: &str = "hash";

const IP_ADDRESS_DATA_TYPE: &str = "ip-address";

/// The attributes an IP address is sent under by the conventions: the client's
/// (`CLIENT_ADDRESS_ATTRIBUTES_READ`) and a connection's two ends. Their names say "address",
/// which reads as a street's.
fn ip_address_keys() -> impl Iterator<Item = &'static str> {
    client_address_attributes_read().chain(["source.address", "destination.address"])
}

/// Where Security Events reads a request's client address (`CLIENT_ADDRESS_ATTRIBUTES_READ`).
fn client_address_attributes_read() -> impl Iterator<Item = &'static str> {
    span_address_attributes().all().into_iter()
}

/// The span attributes Security Events reads a user by (`TRACE_SCAN_ATTRIBUTE_KEYS.userId`).
const SECURITY_EVENTS_USER_KEYS: [&str; 2] = ["enduser.id", "user.id"];

/// The attributes a record's own id is read from (`CORRELATION_ID_ATTRIBUTE_KEYS`): its session
/// (`SESSION_ID_ATTRIBUTE_KEYS`) and an AI call's conversation (`LlmConversationIdAttributeKeys`).
/// A Sensitive Attribute Keys rule keeps the id the record already stores there.
pub(crate) const CORRELATION_ID_ATTRIBUTE_KEYS: [&str; 6] = [
    "session.id",
    "resource.session.id",
    "gen_ai.conversation.id",
    "langfuse.session.id",
    "traceloop.association.properties.session_id",
    "ai.telemetry.metadata.sessionId",
];

/// A value of each kind Security Events names an attack by, for asking any pattern - a custom one
/// too - whether it hides it: a public address of each family (documentation ranges, which an IP
/// Address rule hides too), and an email address, which a sign-in names its user by.
const ADDRESS_PROBES: [&str; 2] = ["203.0.113.7", "2001:db8::1"];
const USER_NAME_PROBES: [&str; 1] = ["alice@example.com"];

/// The most of a key a Sensitive Attribute Keys rule reads, in UTF-16 units.
const MAX_SENSITIVE_KEY_LENGTH: usize = 1_024;

/// The most findings read for where a data type is (`MAX_FINDINGS_READ`).
const MAX_FINDINGS_READ: i64 = 1_000;

// ============================================================================
// The rule asked about
// ============================================================================

/// A rule, saved or about to be, as the lookup reads it (`ScrubRuleReading`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrubRuleReading {
    /// A log rule's, or a trace rule's.
    pub signal: Signal,
    /// Its pattern type, as saved.
    pub pattern_type: String,
    /// A Custom rule's pattern, as written.
    pub custom_regex: Option<String>,
    /// What it does with what it finds; none for the default.
    pub scrub_action: Option<String>,
    /// The parts it scrubs, as saved; none for the signal's default.
    pub fields_to_scrub: Option<String>,
    /// The service it is for, in lower case; none for every service.
    pub service_id: Option<String>,
    /// The data type it hides, when it is known beyond its pattern type's own.
    pub data_type_id: Option<String>,
    /// The attributes it names (#10366): those a Named Attributes rule hides whole, or the only
    /// ones a pattern rule reads. None for every attribute.
    pub attribute_keys: Vec<String>,
}

/// A text the request holds, trimmed; none for an empty one or another type (`readOptionalText`).
fn read_optional_text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(trim_js)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn is_uuid(text: &str) -> bool {
    text.len() == 36 && Uuid::try_parse(text).is_ok()
}

/// The rule the request describes, held to what a saved rule may say
/// (`readScrubRuleReadersRequest`): a signal, one of its pattern types, its fields and an action
/// of the known words, and a service by its id. Anything else is refused with what to send.
pub fn read_scrub_rule_readers_request(body: &Value) -> Result<ScrubRuleReading, String> {
    let empty = serde_json::Map::new();
    let json = body.as_object().unwrap_or(&empty);
    let signal = match json.get("signal").and_then(Value::as_str) {
        Some("log") => Signal::Log,
        Some("trace") => Signal::Trace,
        _ => return Err(r#"Say which scrub rule this is: signal "log" or "trace"."#.to_string()),
    };
    let pattern_type = read_optional_text(json.get("patternType")).unwrap_or_default();
    if !SCRUB_PATTERN_TYPES.contains(&pattern_type.as_str()) {
        return Err(format!(
            "Choose one of the pattern types: {}.",
            SCRUB_PATTERN_TYPES.join(", ")
        ));
    }
    let fields_to_scrub = read_optional_text(json.get("fieldsToScrub"));
    let fields: &[&str] = match signal {
        Signal::Log => &LOG_SCRUB_FIELDS,
        Signal::Trace => &TRACE_SCRUB_FIELDS,
    };
    if fields_to_scrub
        .as_deref()
        .is_some_and(|asked| !fields.contains(&asked))
    {
        return Err(format!(
            "Choose the fields to scrub from: {}.",
            fields.join(", ")
        ));
    }
    let scrub_action = read_optional_text(json.get("scrubAction"));
    if scrub_action
        .as_deref()
        .is_some_and(|asked| !SCRUB_ACTIONS.contains(&asked))
    {
        return Err(format!(
            "Choose the scrub action from: {}.",
            SCRUB_ACTIONS.join(", ")
        ));
    }
    let service_id = read_optional_text(json.get("serviceId"));
    if let Some(id) = service_id.as_deref().filter(|id| !is_uuid(id)) {
        return Err(format!(r#""{id}" is not a service's id."#));
    }
    Ok(ScrubRuleReading {
        signal,
        pattern_type,
        custom_regex: json
            .get("customRegex")
            .and_then(Value::as_str)
            .map(str::to_string),
        scrub_action,
        fields_to_scrub,
        service_id: service_id.map(|id| id.to_lowercase()),
        data_type_id: None,
        attribute_keys: read_scrub_rule_keys(json.get("attributeKeys")),
    })
}

// ============================================================================
// What the rule hides
// ============================================================================

/// The data type each built-in pattern type finds (`DATA_TYPE_OF_SCRUB_PATTERN_TYPE`).
fn data_type_of_pattern_type(pattern_type: &str) -> Option<&'static str> {
    Some(match pattern_type {
        "email" => "email-address",
        "creditCard" => "credit-card-number",
        "ssn" => "us-ssn",
        "phoneNumber" => "phone-number",
        "ipAddress" => IP_ADDRESS_DATA_TYPE,
        "postalCode" => "postal-code",
        "coordinates" => "geolocation",
        _ => return None,
    })
}

/// The parts of a record a rule scrubs, as ingest runs it (`getScrubRuleParts`).
pub fn scrub_rule_parts(rule: &ScrubRuleReading) -> Vec<FieldPart> {
    let pattern_type = trim_js(&rule.pattern_type);
    let is_sensitive_keys = pattern_type == SENSITIVE_KEYS;
    let fields = rule.fields_to_scrub.as_deref();
    // A Named Attributes rule reads attributes only: a log's, and a span's and its events' as its
    // fields say - both when they name the span's name, which has no keys (#10366).
    if pattern_type == NAMED_KEYS {
        return match (rule.signal, fields) {
            (Signal::Log, _) | (Signal::Trace, Some("attributes")) => vec![FieldPart::Attributes],
            (Signal::Trace, Some("events")) => vec![FieldPart::Events],
            (Signal::Trace, _) => vec![FieldPart::Attributes, FieldPart::Events],
        };
    }
    match rule.signal {
        Signal::Log if is_sensitive_keys => vec![FieldPart::Attributes],
        Signal::Log => match fields {
            Some("body") => vec![FieldPart::Body],
            Some("attributes") => vec![FieldPart::Attributes],
            _ => vec![FieldPart::Body, FieldPart::Attributes],
        },
        Signal::Trace if is_sensitive_keys => vec![FieldPart::Attributes, FieldPart::Events],
        Signal::Trace => match fields {
            Some("name") => vec![FieldPart::SpanName],
            Some("attributes") => vec![FieldPart::Attributes],
            Some("events") => vec![FieldPart::Events],
            _ => vec![
                FieldPart::SpanName,
                FieldPart::StatusMessage,
                FieldPart::Attributes,
                FieldPart::Events,
            ],
        },
    }
}

/// A rule ready to be asked about many references, its pattern compiled once
/// (`CompiledScrubRuleReading`).
#[derive(Debug)]
pub struct CompiledScrubRuleReading {
    /// The rule.
    pub rule: ScrubRuleReading,
    /// What the rule finds in a value, compiled as ingest compiles it; none for a rule of keys, or
    /// a pattern ingest cannot run - such a rule hides nothing.
    pattern: Option<CompiledScrubRule>,
    /// A Sensitive Attribute Keys rule: it hides the whole value of every key its list names.
    pub is_sensitive_keys_rule: bool,
    /// A Named Attributes rule: it hides the whole value of the attributes it names (#10366).
    pub is_named_keys_rule: bool,
    /// The attributes it names; none for a rule that reads every attribute.
    keys: Option<ScrubRuleKeyMatcher>,
    /// The data type it hides, when it is known.
    pub data_type_id: Option<String>,
    /// The parts of a record it scrubs.
    pub parts: Vec<FieldPart>,
    /// The attribute keys known to hold what it hides, in lower case.
    pub keys_holding: HashSet<String>,
}

/// A rule's value pattern as ingest compiles it (`compileScrubRuleValuePattern`): a built-in one,
/// or the rule's own regex. None for a rule of keys and for a pattern ingest cannot run.
fn value_pattern(rule: &ScrubRuleReading, keys: &[String]) -> Option<CompiledScrubRule> {
    let pattern_type: ScrubPatternType =
        serde_json::from_value(json!(trim_js(&rule.pattern_type))).ok()?;
    if matches!(
        pattern_type,
        ScrubPatternType::SensitiveKeys | ScrubPatternType::NamedKeys
    ) {
        return None;
    }
    compile_scrub_rules(vec![ScrubRule {
        id: String::new(),
        name: String::new(),
        pattern_type,
        custom_regex: rule.custom_regex.clone(),
        scrub_action: ScrubActionType::Redact,
        fields_to_scrub: ScrubFieldsTarget::default(),
        service_id: None,
        service_name: None,
        attribute_keys: keys.to_vec(),
        sort_order: 0,
    }])
    .into_iter()
    .next()
}

/// A rule compiled to be asked about (`compileScrubRuleReading`). `keys_holding`: the attribute
/// keys known to hold its data type - those Data Security found it under.
pub fn compile_scrub_rule_reading(
    rule: ScrubRuleReading,
    keys_holding: &HashSet<String>,
) -> CompiledScrubRuleReading {
    let pattern_type = trim_js(&rule.pattern_type).to_string();
    let is_sensitive_keys_rule = pattern_type == SENSITIVE_KEYS;
    let is_named_keys_rule = pattern_type == NAMED_KEYS;
    let named_keys: Vec<String> = if is_sensitive_keys_rule {
        Vec::new()
    } else {
        rule.attribute_keys.clone()
    };
    let data_type_id = rule
        .data_type_id
        .as_deref()
        .map(trim_js)
        .filter(|id| !id.is_empty())
        .or_else(|| data_type_of_pattern_type(&pattern_type))
        .map(str::to_string);
    let mut keys_holding: HashSet<String> = keys_holding
        .iter()
        .map(|key| trim_js(key).to_lowercase())
        .collect();
    if data_type_id.as_deref() == Some(IP_ADDRESS_DATA_TYPE) {
        keys_holding.extend(ip_address_keys().map(str::to_lowercase));
    }
    CompiledScrubRuleReading {
        pattern: if is_sensitive_keys_rule || is_named_keys_rule {
            None
        } else {
            value_pattern(&rule, &named_keys)
        },
        is_sensitive_keys_rule,
        is_named_keys_rule,
        keys: (!named_keys.is_empty()).then(|| ScrubRuleKeyMatcher::new(&named_keys)),
        data_type_id,
        parts: scrub_rule_parts(&rule),
        keys_holding,
        rule,
    }
}

/// The first `max` UTF-16 units of `text`, as JavaScript's `slice` takes them (never half a
/// character).
fn utf16_prefix(text: &str, max: usize) -> &str {
    let mut units = 0;
    for (index, character) in text.char_indices() {
        units += character.len_utf16();
        if units > max {
            return &text[..index];
        }
    }
    text
}

/// Whether a Sensitive Attribute Keys rule hides an attribute's whole value
/// (`isKeyHiddenBySensitiveKeysRule`): its key is on the rule's list - but the session or
/// conversation id the rule keeps.
pub fn is_key_hidden_by_sensitive_keys_rule(key: &str) -> bool {
    let trimmed = trim_js(key);
    !trimmed.is_empty()
        && is_sensitive_attribute_key(utf16_prefix(trimmed, MAX_SENSITIVE_KEY_LENGTH))
        && !CORRELATION_ID_ATTRIBUTE_KEYS.contains(&trimmed)
}

/// Whether an attribute is known to hold what the rule hides (`doesKeyHoldIt`): one Data Security
/// found its type under, a client address key of an IP Address rule, or one whose name says so.
fn does_key_hold_it(compiled: &CompiledScrubRuleReading, key: &str) -> bool {
    let lower = trim_js(key).to_lowercase();
    if lower.is_empty() {
        return false;
    }
    if compiled.keys_holding.contains(&lower) {
        return true;
    }
    compiled.data_type_id.as_deref().is_some_and(|data_type| {
        hinted_data_types(key)
            .iter()
            .any(|hinted| hinted.id == data_type)
    })
}

/// Whether a rule's scope and a reader's share a service (`doScrubScopesMeet`): either names
/// none, or both name the same one.
fn do_scrub_scopes_meet(service_id: Option<&str>, service_ids: Option<&[String]>) -> bool {
    let one = service_id
        .map(|id| id.trim().to_lowercase())
        .unwrap_or_default();
    match service_ids {
        _ if one.is_empty() => true,
        None => true,
        Some(ids) => ids.iter().any(|id| id.trim().to_lowercase() == one),
    }
}

/// A filter text that matches part of a value: a glob.
fn is_partial_text(text: &str) -> bool {
    text.contains('*') || text.contains('?')
}

/// Whether the rule takes away what a reference reads (`doesScrubRuleTakeFrom`): the same records
/// and part, and what the rule hides is what the reference reads there.
///
/// - a filter or a search that looks for a value the rule's pattern finds never matches again: no
///   record holds the value any more;
/// - a group-by, an aggregated value, or a filter of an attribute that holds what the rule hides
///   reads what the rule left; a search, or a filter for part of such a value, misses the values
///   the rule hid;
/// - every reading of an attribute whose whole value a Sensitive Attribute Keys or Named
///   Attributes rule hides.
///
/// An exact filter of such an attribute whose value the pattern does not find is left out: the
/// rule keeps that value, so the filter still matches what it matched.
///
/// The attribute that a reading names is the record's own or, where it has none, its resource's: a
/// rule that hides either takes from it.
pub fn does_scrub_rule_take_from(
    compiled: &CompiledScrubRuleReading,
    reference: &FieldReference,
) -> bool {
    let takes = |key: Option<&str>| does_scrub_rule_take_under(compiled, reference, key);
    match reference.key.as_deref() {
        Some(key) if reference.part == FieldPart::Attributes => {
            attribute_keys(key).iter().any(|key| takes(Some(key)))
        }
        key => takes(key),
    }
}

/// [`does_scrub_rule_take_from`] of what stands under `key` in the part that is read.
fn does_scrub_rule_take_under(
    compiled: &CompiledScrubRuleReading,
    reference: &FieldReference,
    key: Option<&str>,
) -> bool {
    if reference.signal != compiled.rule.signal
        || !compiled.parts.contains(&reference.part)
        || !do_scrub_scopes_meet(
            compiled.rule.service_id.as_deref(),
            reference.service_ids.as_deref(),
        )
    {
        return false;
    }
    if compiled.is_sensitive_keys_rule {
        return key.is_some_and(is_key_hidden_by_sensitive_keys_rule);
    }
    // A Named Attributes rule hides the whole value of what it names: every reading of such an
    // attribute reads what the rule left (#10366).
    if compiled.is_named_keys_rule {
        return key.is_some_and(|key| compiled.keys.as_ref().is_some_and(|keys| keys.matches(key)));
    }
    let Some(pattern) = compiled.pattern.as_ref() else {
        return false;
    };
    // A pattern that names attributes reads only theirs: another attribute keeps its values.
    if let (Some(keys), Some(key)) = (compiled.keys.as_ref(), key) {
        if matches!(reference.part, FieldPart::Attributes | FieldPart::Events) && !keys.matches(key)
        {
            return false;
        }
    }
    let values = &reference.values;
    // It looks for a value the rule hides, read under its key as ingest reads it (#11383): no
    // record holds that value now.
    if values
        .iter()
        .any(|value| does_scrub_rule_find_under_key(pattern, key, value))
    {
        return true;
    }
    if !key.is_some_and(|key| does_key_hold_it(compiled, key)) {
        return false;
    }
    // An attribute that holds what the rule hides: a group-by, a value or a filter picked when it
    // is read reads what the rule left; a search, or a filter for part of a value, misses the
    // values the rule hid.
    values.is_empty()
        || reference.field_use == FieldUse::Search
        || values.iter().any(|value| is_partial_text(value))
}

// ============================================================================
// Security Events
// ============================================================================

/// What a scan of Security Events needs of a record (`SecurityEventsFieldNeed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecurityEventsNeed {
    /// The address a request or a sign-in came from.
    ClientAddresses,
    /// Who signed in or acted: brute force and the other per-user rules count by it.
    UserNames,
}

impl SecurityEventsNeed {
    /// As an answer names it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::ClientAddresses => "clientAddresses",
            Self::UserNames => "userNames",
        }
    }
}

/// What each scan needs of each kind of record (`NEEDS_OF_SOURCE`): "Your logs" reads a log
/// line's body and attributes for who signed in and from where, and follows a line into its
/// request's span for the client's address; the Traces source reads a span's attributes for both.
fn needs_of_source(source: &str, signal: Signal) -> &'static [SecurityEventsNeed] {
    use SecurityEventsNeed::{ClientAddresses, UserNames};
    match (source, signal) {
        ("logs", Signal::Log) | ("traces", Signal::Trace) => &[ClientAddresses, UserNames],
        ("logs", Signal::Trace) => &[ClientAddresses],
        _ => &[],
    }
}

/// Whether the rule hides one of the probe values in the part of the record Security Events reads
/// it from (`hidesFromSecurityEvents`): a log's body or attributes, or a span's attributes - by a
/// rule of keys only where it hides a key the value is sent under.
fn hides_from_security_events(
    compiled: &CompiledScrubRuleReading,
    probes: &[&str],
    keys: &[&str],
) -> bool {
    let parts = &compiled.parts;
    let is_log = compiled.rule.signal == Signal::Log;
    let reaches_parts = if is_log {
        parts.contains(&FieldPart::Body) || parts.contains(&FieldPart::Attributes)
    } else {
        parts.contains(&FieldPart::Attributes)
    };
    if !reaches_parts {
        return false;
    }
    if compiled.is_sensitive_keys_rule {
        return keys
            .iter()
            .any(|key| is_key_hidden_by_sensitive_keys_rule(key));
    }
    let names = |key: &&str| {
        compiled
            .keys
            .as_ref()
            .is_some_and(|named| named.matches(key))
    };
    // A Named Attributes rule: where it names the attributes Security Events reads (#10366).
    if compiled.is_named_keys_rule {
        return keys.iter().any(names);
    }
    let Some(pattern) = compiled.pattern.as_ref() else {
        return false;
    };
    // A pattern that names attributes reads a log's body as its fields say, and only the
    // attributes it names: Security Events loses a value from the attributes only where those
    // include one it reads.
    let reads_the_body = is_log && parts.contains(&FieldPart::Body);
    let reads_an_attribute_it_reads = compiled.keys.is_none() || keys.iter().any(names);
    if !reads_the_body && !reads_an_attribute_it_reads {
        return false;
    }
    probes
        .iter()
        .any(|probe| does_scrub_rule_find(pattern, probe))
}

/// What a rule takes from the Security Events scans that read its records
/// (`findSecurityEventsLosses`):
///
/// - the client's address, when it hides addresses where they are read - unless it is an IP
///   Address rule that hashes: Security Events' address vault names the address behind each such
///   token (#10395);
/// - who signed in or acted, when it hides email addresses and leaves no value one person keeps: a
///   redacted or masked user is everyone, so every per-user count reads one user (#10435). A hash
///   keeps each user apart.
pub fn find_security_events_losses(
    compiled: &CompiledScrubRuleReading,
    sources: &[&str],
) -> Vec<SecurityEventsNeed> {
    let needs: Vec<SecurityEventsNeed> = sources
        .iter()
        .flat_map(|source| needs_of_source(source, compiled.rule.signal))
        .copied()
        .collect();
    let action = compiled
        .rule
        .scrub_action
        .as_deref()
        .map(trim_js)
        .unwrap_or_default();
    let is_hash = action == HASH;
    let is_ip_address_rule = trim_js(&compiled.rule.pattern_type) == IP_ADDRESS;
    let mut losses = Vec::new();
    let client_address_keys: Vec<&str> = client_address_attributes_read().collect();
    if needs.contains(&SecurityEventsNeed::ClientAddresses)
        && !(is_ip_address_rule && is_hash)
        && hides_from_security_events(compiled, &ADDRESS_PROBES, &client_address_keys)
    {
        losses.push(SecurityEventsNeed::ClientAddresses);
    }
    if needs.contains(&SecurityEventsNeed::UserNames)
        && !is_hash
        && hides_from_security_events(compiled, &USER_NAME_PROBES, &SECURITY_EVENTS_USER_KEYS)
    {
        losses.push(SecurityEventsNeed::UserNames);
    }
    losses
}

// ============================================================================
// Where Data Security found the rule's data type (`readKeysHoldingDataType`)
// ============================================================================

/// The signal of the rules that reach a place of a telemetry store, with the key the place is
/// under (`getScrubTarget`); none for a place no log or trace rule reaches.
fn scrub_target(kind: &str, location: &str) -> Option<(Signal, Option<String>)> {
    let key_after = |prefix: &str| {
        location
            .strip_prefix(prefix)
            .filter(|key| !key.is_empty())
            .map(str::to_string)
    };
    // An event's attribute: the last part of the place, at least, is the key.
    let event_target = || {
        let rest = key_after("events.")?;
        let key = rest
            .rfind('.')
            .filter(|dot| *dot > 0 && *dot < rest.len() - 1)
            .map(|dot| rest[dot + 1..].to_string());
        Some((Signal::Trace, key))
    };
    let attribute = |prefix: &str, signal: Signal| key_after(prefix).map(|key| (signal, Some(key)));
    match kind {
        "Logs" if location == "body" => Some((Signal::Log, None)),
        "Logs" => attribute("attributes.", Signal::Log),
        "Traces" if location == "name" => Some((Signal::Trace, None)),
        "Traces" => attribute("attributes.", Signal::Trace).or_else(event_target),
        // An exception is its span's exception event: the events' rules scrub it.
        "Exceptions" if location == "message" || location == "stackTrace" => {
            Some((Signal::Trace, None))
        }
        "Exceptions" => attribute("attributes.", Signal::Trace),
        "AI Conversations" if location.starts_with("events.") => event_target(),
        // A prompt or answer, named for the span attribute it is in.
        "AI Conversations" => attribute("attributes.", Signal::Trace).or_else(|| {
            (!location.is_empty()).then(|| (Signal::Trace, Some(location.to_string())))
        }),
        // A session's tags: its log rules, as a log's attributes (#11458).
        "Session Replays" => attribute("logs.attributes.", Signal::Log)
            .or_else(|| attribute("spans.attributes.", Signal::Trace))
            .or_else(|| attribute("sessions.tags.", Signal::Log)),
        _ => None,
    }
}

/// The stores of each signal's records, whose findings say where a data type is
/// (`STORE_KINDS_OF_SIGNAL`).
const fn store_kinds_of(signal: Signal) -> &'static [&'static str] {
    match signal {
        Signal::Log => &["Logs", "Session Replays"],
        Signal::Trace => &[
            "Traces",
            "Exceptions",
            "AI Conversations",
            "Session Replays",
        ],
    }
}

/// Where a finding was seen: its store's kind, and its place in the store.
type FindingPlace = (Option<String>, Option<String>);

/// The attributes Data Security found a data type under, in the records a rule of this signal
/// reaches - of one service's stores, for a rule of one service - in lower case
/// (`readKeysHoldingDataType`). None when they could not be read: what is known otherwise still
/// answers.
pub async fn read_keys_holding_data_type(
    pool: &PgPool,
    project_id: Uuid,
    data_type_id: &str,
    signal: Signal,
    service_id: Option<&str>,
) -> HashSet<String> {
    let service = service_id.and_then(|id| Uuid::try_parse(id).ok());
    let read: Result<Vec<FindingPlace>, sqlx::Error> = sqlx::query_as(
        r#"SELECT s."kind", f."location"
           FROM "DataStoreFinding" f
           JOIN "DataStore" s ON s."_id" = f."dataStoreId"
           WHERE f."projectId" = $1 AND s."projectId" = $1
             AND s."kind" = ANY($2) AND ($3::uuid IS NULL OR s."serviceId" = $3)
             AND f."dataTypeId" = $4 AND f."isSuppressed" = FALSE
             AND f."deletedAt" IS NULL AND s."deletedAt" IS NULL
           LIMIT $5"#,
    )
    .bind(project_id)
    .bind(
        store_kinds_of(signal)
            .iter()
            .map(|kind| (*kind).to_string())
            .collect::<Vec<_>>(),
    )
    .bind(service)
    .bind(data_type_id)
    .bind(MAX_FINDINGS_READ)
    .fetch_all(pool)
    .await;
    match read {
        Ok(rows) => rows
            .into_iter()
            .filter_map(|(kind, location)| {
                let location = location.unwrap_or_default();
                match scrub_target(&kind.unwrap_or_default(), location.trim()) {
                    Some((found_in, Some(key))) if found_in == signal => Some(key.to_lowercase()),
                    _ => None,
                }
            })
            .collect(),
        Err(error) => {
            tracing::warn!(%project_id, data_type_id, %error, "scrub rule readers: where Data Security found the rule's data type could not be read");
            HashSet::new()
        }
    }
}

// ============================================================================
// The answer (`findScrubRuleReaders`)
// ============================================================================

/// The readers of each kind, in the order a page lists them.
fn kinds(readers: [ReadersOfKind; 5]) -> Value {
    let [monitors, dashboards, saved_views, recording_rules, slos] = readers;
    json!({
        "Monitor": monitors,
        "Dashboard": dashboards,
        "SavedView": saved_views,
        "RecordingRule": recording_rules,
        "ServiceLevelObjective": slos,
    })
}

/// Everything that reads what a scrub rule would hide, for the person asking
/// (`findScrubRuleReaders`): the project's records, named where the person may read them and
/// counted where they may not, and what Security Events would lose.
pub async fn find_scrub_rule_readers(
    state: &PlatformDomainState,
    pool: &PgPool,
    props: &InteractionProps,
    project_id: &str,
    rule: ScrubRuleReading,
) -> Value {
    find_scrub_rule_readers_with_known_keys(state, pool, props, project_id, rule, &[]).await
}

/// Like [`find_scrub_rule_readers`], also treating `known_keys` (for instance the finding's own
/// attribute key) as attributes known to hold the data type (`findScrubRuleReaders({ knownKeys })`).
pub async fn find_scrub_rule_readers_with_known_keys(
    state: &PlatformDomainState,
    pool: &PgPool,
    props: &InteractionProps,
    project_id: &str,
    rule: ScrubRuleReading,
    known_keys: &[String],
) -> Value {
    let service = dashboard_pg_service(pool, state);
    find_scrub_rule_readers_with_service(&service, pool, props, project_id, rule, known_keys).await
}

/// Like [`find_scrub_rule_readers_with_known_keys`], using a `PgService` directly (for background
/// workers such as `DataSecurity:AiEvaluateIssue` that do not hold a `PlatformDomainState`).
pub async fn find_scrub_rule_readers_with_service(
    service: &PgService,
    pool: &PgPool,
    props: &InteractionProps,
    project_id: &str,
    rule: ScrubRuleReading,
    known_keys: &[String],
) -> Value {
    let project = Uuid::try_parse(project_id).ok();
    let mut keys_holding: HashSet<String> = HashSet::new();
    let data_type_id = compile_scrub_rule_reading(rule.clone(), &keys_holding).data_type_id;
    if let (Some(project), Some(data_type_id)) = (project, data_type_id.as_deref()) {
        keys_holding = read_keys_holding_data_type(
            pool,
            project,
            data_type_id,
            rule.signal,
            rule.service_id.as_deref(),
        )
        .await;
    }
    for key in known_keys {
        let trimmed = trim_js(key);
        if !trimmed.is_empty() {
            keys_holding.insert(trimmed.to_lowercase());
        }
    }
    let signal = rule.signal;
    let compiled = compile_scrub_rule_reading(rule, &keys_holding);
    let reads = |reference: &FieldReference| does_scrub_rule_take_from(&compiled, reference);
    let question = ReaderQuestion::Field(&reads);
    let sources = async {
        match project {
            Some(project) => security_events_sources(pool, project, signal).await,
            None => None,
        }
    };
    let (monitors, dashboards, saved_views, recording_rules, slos, sources) = tokio::join!(
        monitor_readers(service, props, project_id, question),
        dashboard_readers(service, props, project_id, question),
        saved_view_readers(service, props, project_id, question),
        recording_rule_readers(service, props, project_id, question),
        slo_readers(pool, service, props, project_id, question),
        sources,
    );
    let is_checked = sources.is_some();
    let sources = sources.unwrap_or_default();
    let loses: Vec<&str> = find_security_events_losses(&compiled, &sources)
        .into_iter()
        .map(SecurityEventsNeed::name)
        .collect();
    json!({
        "kinds": kinds([monitors, dashboards, saved_views, recording_rules, slos]),
        "securityEvents": {
            "isChecked": is_checked,
            "sources": sources,
            "loses": loses,
        },
    })
}

/// Refused unless the caller passes `checks`.
async fn refuse(
    checks: &CallerGuard,
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    body: &Value,
) -> Result<(), Response> {
    let no_params = HashMap::new();
    let refused = checks.refuse_caller_with_state(state, headers, &no_params, body);
    refused.await.map_or(Ok(()), Err)
}

/// `POST /telemetry/scrub-rule-readers`.
pub async fn post_scrub_rule_readers(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body = match read_body(&body) {
        Ok(body) => body,
        Err(refused) => return refused,
    };
    for checks in [&CALLER, &WRITES_SCRUB_RULES] {
        if let Err(refused) = refuse(checks, &state, &headers, &body).await {
            return refused;
        }
    }
    let props = match headers.props() {
        Ok(props) => props.clone(),
        Err(refused) => return refused.into_response(),
    };
    let Some(project_id) = props.normalized_tenant_id() else {
        return thrown(ExceptionCode::BadDataException, PROJECT_NOT_FOUND);
    };
    let rule = match read_scrub_rule_readers_request(&body) {
        Ok(rule) => rule,
        Err(refusal) => return thrown(ExceptionCode::BadDataException, refusal),
    };
    let Some(pool) = state.store.pg_pool() else {
        return server_failure(
            "This server is not connected to a PostgreSQL database, so it cannot say what a scrub rule would take away.",
            &headers,
        );
    };
    ok(find_scrub_rule_readers(&state, pool, &props, &project_id, rule).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVICE: &str = "6f0f3b6e-7a52-4f3e-9d0e-2b8f3c1a9d10";

    fn rule(signal: Signal, pattern_type: &str) -> ScrubRuleReading {
        ScrubRuleReading {
            signal,
            pattern_type: pattern_type.to_string(),
            custom_regex: None,
            scrub_action: None,
            fields_to_scrub: None,
            service_id: None,
            data_type_id: None,
            attribute_keys: Vec::new(),
        }
    }

    fn reference(
        signal: Signal,
        part: FieldPart,
        key: Option<&str>,
        field_use: FieldUse,
        values: &[&str],
    ) -> FieldReference {
        FieldReference {
            signal,
            service_ids: None,
            part,
            key: key.map(str::to_string),
            field_use,
            values: values.iter().map(|value| (*value).to_string()).collect(),
        }
    }

    #[test]
    fn a_request_is_held_to_what_a_saved_rule_may_say() {
        let read = |body: Value| read_scrub_rule_readers_request(&body);
        assert_eq!(
            read(json!({})),
            Err(r#"Say which scrub rule this is: signal "log" or "trace"."#.to_string())
        );
        assert_eq!(
            read(json!({ "signal": "metric", "patternType": "email" })),
            Err(r#"Say which scrub rule this is: signal "log" or "trace"."#.to_string())
        );
        assert_eq!(
            read(json!({ "signal": "log", "patternType": "regex" })),
            Err("Choose one of the pattern types: email, creditCard, ssn, phoneNumber, ipAddress, postalCode, coordinates, sensitiveKeys, namedKeys, custom.".to_string())
        );
        assert_eq!(
            read(json!({ "signal": "log", "patternType": "email", "fieldsToScrub": "name" })),
            Err("Choose the fields to scrub from: body, attributes, both.".to_string())
        );
        assert_eq!(
            read(json!({ "signal": "trace", "patternType": "email", "fieldsToScrub": "body" })),
            Err("Choose the fields to scrub from: name, attributes, events, all.".to_string())
        );
        assert_eq!(
            read(json!({ "signal": "log", "patternType": "email", "scrubAction": "delete" })),
            Err("Choose the scrub action from: mask, hash, redact.".to_string())
        );
        assert_eq!(
            read(json!({ "signal": "log", "patternType": "email", "serviceId": "checkout" })),
            Err(r#""checkout" is not a service's id."#.to_string())
        );
        let upper = SERVICE.to_uppercase();
        assert_eq!(
            read(json!({
                "signal": "trace", "patternType": " custom ", "customRegex": " ord-[0-9]+",
                "fieldsToScrub": "  ", "scrubAction": "hash", "serviceId": upper,
                "attributeKeys": "user.email, user.EMAIL\nuser.phone",
            })),
            Ok(ScrubRuleReading {
                signal: Signal::Trace,
                pattern_type: "custom".to_string(),
                custom_regex: Some(" ord-[0-9]+".to_string()),
                scrub_action: Some("hash".to_string()),
                fields_to_scrub: None,
                service_id: Some(SERVICE.to_string()),
                data_type_id: None,
                attribute_keys: vec!["user.email".to_string(), "user.phone".to_string()],
            })
        );
    }

    #[test]
    fn a_rule_scrubs_the_parts_ingest_runs_it_over() {
        let mut log_body = rule(Signal::Log, "email");
        log_body.fields_to_scrub = Some("body".to_string());
        assert_eq!(scrub_rule_parts(&log_body), vec![FieldPart::Body]);
        assert_eq!(
            scrub_rule_parts(&rule(Signal::Log, "email")),
            vec![FieldPart::Body, FieldPart::Attributes]
        );
        assert_eq!(
            scrub_rule_parts(&rule(Signal::Log, "sensitiveKeys")),
            vec![FieldPart::Attributes]
        );
        assert_eq!(
            scrub_rule_parts(&rule(Signal::Trace, "sensitiveKeys")),
            vec![FieldPart::Attributes, FieldPart::Events]
        );
        let mut named_name = rule(Signal::Trace, "namedKeys");
        named_name.fields_to_scrub = Some("name".to_string());
        assert_eq!(
            scrub_rule_parts(&named_name),
            vec![FieldPart::Attributes, FieldPart::Events]
        );
        assert_eq!(
            scrub_rule_parts(&rule(Signal::Trace, "ipAddress")),
            vec![
                FieldPart::SpanName,
                FieldPart::StatusMessage,
                FieldPart::Attributes,
                FieldPart::Events
            ]
        );
    }

    #[test]
    fn a_pattern_rule_takes_the_values_it_finds_and_the_attributes_that_hold_them() {
        let none = HashSet::new();
        let email = compile_scrub_rule_reading(rule(Signal::Log, "email"), &none);
        let takes = |part, key, field_use, values: &[&str]| {
            does_scrub_rule_take_from(
                &email,
                &reference(Signal::Log, part, key, field_use, values),
            )
        };
        // A filter for an address the rule hides never matches again.
        assert!(takes(
            FieldPart::Attributes,
            Some("actor"),
            FieldUse::Filter,
            &["alice@example.com"]
        ));
        // An attribute whose name says it holds addresses: a group-by reads what the rule left,
        // a search misses what it hid...
        assert!(takes(
            FieldPart::Attributes,
            Some("customer_email"),
            FieldUse::GroupBy,
            &[]
        ));
        assert!(takes(
            FieldPart::Attributes,
            Some("user.email"),
            FieldUse::Search,
            &["alice"]
        ));
        assert!(takes(
            FieldPart::Attributes,
            Some("user.email"),
            FieldUse::Filter,
            &["*@corp.com"]
        ));
        // ...and an exact filter of a value the rule keeps still matches.
        assert!(!takes(
            FieldPart::Attributes,
            Some("user.email"),
            FieldUse::Filter,
            &["none"]
        ));
        // An attribute that holds no address, another part, another signal: kept.
        assert!(!takes(
            FieldPart::Attributes,
            Some("region"),
            FieldUse::GroupBy,
            &[]
        ));
        assert!(!does_scrub_rule_take_from(
            &email,
            &reference(
                Signal::Trace,
                FieldPart::Attributes,
                Some("user.email"),
                FieldUse::GroupBy,
                &[]
            )
        ));
        // Data Security's evidence: an attribute it found the type under holds it.
        let found: HashSet<String> = ["Actor.ID".to_string()].into_iter().collect();
        let with_evidence = compile_scrub_rule_reading(rule(Signal::Log, "email"), &found);
        assert!(does_scrub_rule_take_from(
            &with_evidence,
            &reference(
                Signal::Log,
                FieldPart::Attributes,
                Some("actor.id"),
                FieldUse::GroupBy,
                &[]
            )
        ));
        // A rule of one service reaches a reader of that service or of every service only.
        let mut scoped = rule(Signal::Log, "email");
        scoped.service_id = Some(SERVICE.to_string());
        let scoped = compile_scrub_rule_reading(scoped, &none);
        let mut other_service = reference(
            Signal::Log,
            FieldPart::Body,
            None,
            FieldUse::Search,
            &["a@b.co"],
        );
        other_service.service_ids = Some(vec!["6f0f3b6e-0000-4f3e-9d0e-2b8f3c1a9d10".to_string()]);
        assert!(!does_scrub_rule_take_from(&scoped, &other_service));
        other_service.service_ids = Some(vec![SERVICE.to_string()]);
        assert!(does_scrub_rule_take_from(&scoped, &other_service));
        // A pattern that names attributes reads only theirs.
        let mut only_actor = rule(Signal::Log, "email");
        only_actor.attribute_keys = vec!["actor".to_string()];
        let only_actor = compile_scrub_rule_reading(only_actor, &none);
        assert!(!does_scrub_rule_take_from(
            &only_actor,
            &reference(
                Signal::Log,
                FieldPart::Attributes,
                Some("user.email"),
                FieldUse::GroupBy,
                &[]
            )
        ));
        assert!(does_scrub_rule_take_from(
            &only_actor,
            &reference(
                Signal::Log,
                FieldPart::Attributes,
                Some("actor.email"),
                FieldUse::Filter,
                &["a@b.co"]
            )
        ));
        // An IP Address rule holds the client's address keys, by name or not.
        let ip = compile_scrub_rule_reading(rule(Signal::Trace, "ipAddress"), &none);
        assert!(does_scrub_rule_take_from(
            &ip,
            &reference(
                Signal::Trace,
                FieldPart::Attributes,
                Some("http.client_ip"),
                FieldUse::GroupBy,
                &[]
            )
        ));
        // A Custom rule whose pattern no matcher runs hides every value it reads whole at ingest,
        // so it takes what a filter of what it reads looks for.
        let mut broken = rule(Signal::Log, "custom");
        broken.custom_regex = Some("(".to_string());
        let broken = compile_scrub_rule_reading(broken, &none);
        assert!(does_scrub_rule_take_from(
            &broken,
            &reference(Signal::Log, FieldPart::Body, None, FieldUse::Search, &["("])
        ));
    }

    /// A filter for a number under a key that names it reads nothing once a Phone Number or SSN
    /// rule runs: ingest reads the value under its key (#11383). Under a key that names nothing,
    /// the value is kept and the filter still reads it.
    #[test]
    fn a_filter_for_a_number_under_the_key_that_names_it_reads_nothing_once_the_rule_runs() {
        let none = HashSet::new();
        for (pattern_type, key, value) in [
            ("phoneNumber", "user.phone", "02012345678"),
            ("ssn", "customer.ssn", "536221234"),
        ] {
            let compiled = compile_scrub_rule_reading(rule(Signal::Log, pattern_type), &none);
            let filter = |key: &str| {
                does_scrub_rule_take_from(
                    &compiled,
                    &reference(
                        Signal::Log,
                        FieldPart::Attributes,
                        Some(key),
                        FieldUse::Filter,
                        &[value],
                    ),
                )
            };
            assert!(filter(key), "{pattern_type} under {key}");
            assert!(!filter("order.id"), "{pattern_type} under order.id");
        }
    }

    #[test]
    fn a_rule_of_keys_takes_every_reading_of_the_keys_it_hides() {
        let none = HashSet::new();
        let sensitive = compile_scrub_rule_reading(rule(Signal::Log, "sensitiveKeys"), &none);
        let takes = |compiled: &CompiledScrubRuleReading, key: Option<&str>| {
            does_scrub_rule_take_from(
                compiled,
                &reference(
                    Signal::Log,
                    FieldPart::Attributes,
                    key,
                    FieldUse::Filter,
                    &["x"],
                ),
            )
        };
        assert!(takes(&sensitive, Some("http.request.header.authorization")));
        assert!(!takes(&sensitive, Some("region")));
        assert!(!takes(&sensitive, None));
        // The session id a record is filed under is kept.
        assert!(is_key_hidden_by_sensitive_keys_rule("session_id"));
        assert!(!is_key_hidden_by_sensitive_keys_rule("session.id"));
        assert!(!is_key_hidden_by_sensitive_keys_rule("  "));

        let mut named = rule(Signal::Log, "namedKeys");
        named.attribute_keys = vec!["customer".to_string()];
        let named = compile_scrub_rule_reading(named, &none);
        assert!(takes(&named, Some("customer.full_name")));
        assert!(takes(&named, Some("CUSTOMER")));
        assert!(!takes(&named, Some("customers")));
        assert!(!takes(&named, None));
        // The resource's too, which a filter of the same name reads where the record has none.
        assert!(takes(&named, Some("resource.customer.full_name")));
        let mut of_resource = rule(Signal::Log, "namedKeys");
        of_resource.attribute_keys = vec!["resource.customer".to_string()];
        let of_resource = compile_scrub_rule_reading(of_resource, &none);
        assert!(takes(&of_resource, Some("customer.full_name")));
        assert!(!takes(&of_resource, Some("customers")));
    }

    #[test]
    fn security_events_loses_what_a_rule_hides_where_it_reads_it() {
        let none = HashSet::new();
        let losses = |rule: ScrubRuleReading, sources: &[&str]| {
            find_security_events_losses(&compile_scrub_rule_reading(rule, &none), sources)
        };
        let ip = rule(Signal::Log, "ipAddress");
        assert_eq!(
            losses(ip.clone(), &["logs"]),
            vec![SecurityEventsNeed::ClientAddresses]
        );
        // Nothing reads the logs: nothing lost.
        assert_eq!(losses(ip.clone(), &[]), vec![]);
        // An IP Address rule that hashes keeps the address in the vault.
        let mut hashing = ip;
        hashing.scrub_action = Some("hash".to_string());
        assert_eq!(losses(hashing, &["logs"]), vec![]);
        // An email rule takes who signed in, unless it hashes.
        let email = rule(Signal::Log, "email");
        assert_eq!(
            losses(email.clone(), &["logs"]),
            vec![SecurityEventsNeed::UserNames]
        );
        let mut masking = email;
        masking.scrub_action = Some("mask".to_string());
        assert_eq!(
            losses(masking, &["logs"]),
            vec![SecurityEventsNeed::UserNames]
        );
        // "Your logs" reads a span for its client's address only.
        assert_eq!(losses(rule(Signal::Trace, "email"), &["logs"]), vec![]);
        assert_eq!(
            losses(rule(Signal::Trace, "email"), &["logs", "traces"]),
            vec![SecurityEventsNeed::UserNames]
        );
        // A trace rule of the span's name only never reaches the attributes Security Events reads.
        let mut names_only = rule(Signal::Trace, "ipAddress");
        names_only.fields_to_scrub = Some("name".to_string());
        assert_eq!(losses(names_only, &["traces"]), vec![]);
        // A rule of keys: where it hides a key the value is sent under.
        let mut named = rule(Signal::Trace, "namedKeys");
        named.attribute_keys = vec!["client.address".to_string()];
        assert_eq!(
            losses(named, &["traces"]),
            vec![SecurityEventsNeed::ClientAddresses]
        );
    }

    #[test]
    fn a_finding_names_the_key_of_the_rules_that_reach_it() {
        assert_eq!(scrub_target("Logs", "body"), Some((Signal::Log, None)));
        assert_eq!(
            scrub_target("Logs", "attributes.user.email"),
            Some((Signal::Log, Some("user.email".to_string())))
        );
        assert_eq!(scrub_target("Logs", "attributes."), None);
        assert_eq!(
            scrub_target("Traces", "events.login.token"),
            Some((Signal::Trace, Some("token".to_string())))
        );
        assert_eq!(
            scrub_target("Exceptions", "message"),
            Some((Signal::Trace, None))
        );
        assert_eq!(
            scrub_target("AI Conversations", "gen_ai.prompt[].content"),
            Some((Signal::Trace, Some("gen_ai.prompt[].content".to_string())))
        );
        assert_eq!(
            scrub_target("Session Replays", "sessions.tags.plan"),
            Some((Signal::Log, Some("plan".to_string())))
        );
        assert_eq!(scrub_target("Session Replays", "sessions.user.label"), None);
        assert_eq!(scrub_target("Metrics", "attributes.user.email"), None);
    }
}
