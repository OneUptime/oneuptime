//! Containment plan types, lane routing, wait-reason analysis, and Markdown rendering for
//! `ScrubTelemetry` AI proposals (Node's `ScrubTelemetryPlan.ts` at `9d77202ce4e`).

use super::facts::sha256_hex;
use crate::data_security::telemetry::scrub_proof::{
    describe_scrub_rule_proof, scrub_overreach_share, StoredScrubRuleProof,
};
use crate::data_security::telemetry_scrub_target::ScrubRuleSignal;
use ou_database_agent::js::is_js_uuid;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// Current stored scrub plan version (`SCRUB_PLAN_VERSION`).
pub const SCRUB_PLAN_VERSION: u32 = 2;
/// Most places scrubbed by one issue's containment (`MAX_SCRUB_PLACES_PER_PROPOSAL`).
pub const MAX_SCRUB_PLACES_PER_PROPOSAL: usize = 20;

/// Known telemetry field reader kinds in display order (`TELEMETRY_FIELD_READER_KINDS`).
pub const READER_KINDS: [&str; 5] = [
    "Monitor",
    "Dashboard",
    "SavedView",
    "RecordingRule",
    "ServiceLevelObjective",
];

/// Autonomy lane of a scrub proposal (`ScrubLane`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ScrubLane {
    Alone,
    Widen,
    Ask,
}

impl ScrubLane {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Alone => "scrub-alone",
            Self::Widen => "scrub-widen",
            Self::Ask => "scrub",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "scrub-alone" => Some(Self::Alone),
            "scrub-widen" => Some(Self::Widen),
            "scrub" => Some(Self::Ask),
            _ => None,
        }
    }
}

/// Why a rule waits for a person (`ScrubWaitReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrubWaitReason {
    NotProven,
    ChangesOtherValues,
    IsRead,
    ReadersUnknown,
    EveryService,
    MetricRule,
    TakenBack,
}

impl ScrubWaitReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotProven => "NotProven",
            Self::ChangesOtherValues => "ChangesOtherValues",
            Self::IsRead => "IsRead",
            Self::ReadersUnknown => "ReadersUnknown",
            Self::EveryService => "EveryService",
            Self::MetricRule => "MetricRule",
            Self::TakenBack => "TakenBack",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "NotProven" => Some(Self::NotProven),
            "ChangesOtherValues" => Some(Self::ChangesOtherValues),
            "IsRead" => Some(Self::IsRead),
            "ReadersUnknown" => Some(Self::ReadersUnknown),
            "EveryService" => Some(Self::EveryService),
            "MetricRule" => Some(Self::MetricRule),
            "TakenBack" => Some(Self::TakenBack),
            _ => None,
        }
    }

    pub const fn describe(self) -> &'static str {
        match self {
            Self::NotProven => {
                "it could not be run on any record the data was seen in - they are gone, or of a kind no rule is proven on"
            }
            Self::ChangesOtherValues => "it also changes some of the other values at its place",
            Self::IsRead => "something in the project reads what it hides",
            Self::ReadersUnknown => "what reads what it hides could not be read just now",
            Self::EveryService => {
                "it would apply to every service, not only the one the data was seen in"
            }
            Self::MetricRule => "it is a metric's pipeline rule, which is never proven on records",
            Self::TakenBack => "a person took back or dismissed a rule for this place before",
        }
    }
}

/// One place the plan scrubs (`ScrubPlace`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrubPlace {
    pub finding_id: String,
    pub data_type_id: String,
    pub data_type_name: Option<String>,
    pub location: String,
    pub signal: ScrubRuleSignal,
    pub is_secret: bool,
    pub last_seen_at: Option<String>,
    pub match_count: Option<i64>,
    pub is_found_by_context: Option<bool>,
    pub is_found_by_model: bool,
}

impl ScrubPlace {
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("findingId".to_string(), json!(self.finding_id));
        out.insert("dataTypeId".to_string(), json!(self.data_type_id));
        if let Some(name) = &self.data_type_name {
            out.insert("dataTypeName".to_string(), json!(name));
        }
        out.insert("location".to_string(), json!(self.location));
        out.insert("signal".to_string(), json!(signal_str(self.signal)));
        if self.is_secret {
            out.insert("isSecret".to_string(), Value::Bool(true));
        }
        if let Some(seen) = &self.last_seen_at {
            out.insert("lastSeenAt".to_string(), json!(seen));
        }
        if let Some(count) = self.match_count {
            out.insert("matchCount".to_string(), json!(count));
        }
        if let Some(ctx) = self.is_found_by_context {
            out.insert("isFoundByContext".to_string(), Value::Bool(ctx));
        }
        if self.is_found_by_model {
            out.insert("isFoundByModel".to_string(), Value::Bool(true));
        }
        Value::Object(out)
    }
}

/// One rule the plan makes (`ScrubPlanRule`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrubPlanRule {
    pub signal: ScrubRuleSignal,
    pub name: String,
    pub description: String,
    pub finding_ids: Vec<String>,
    pub pattern_type: Option<String>,
    pub custom_regex: Option<String>,
    pub attribute_keys: Vec<String>,
    pub scrub_action: Option<String>,
    pub fields_to_scrub: Option<String>,
    pub source: Option<String>,
    pub proof: Option<StoredScrubRuleProof>,
    pub readers: Option<BTreeMap<String, usize>>,
    pub security_events_loses: bool,
    pub wait_reasons: Vec<ScrubWaitReason>,
}

impl ScrubPlanRule {
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("signal".to_string(), json!(signal_str(self.signal)));
        out.insert("name".to_string(), json!(self.name));
        out.insert("description".to_string(), json!(self.description));
        out.insert("findingIds".to_string(), json!(self.finding_ids));
        if let Some(pt) = &self.pattern_type {
            out.insert("patternType".to_string(), json!(pt));
        }
        if let Some(rx) = &self.custom_regex {
            out.insert("customRegex".to_string(), json!(rx));
        }
        if !self.attribute_keys.is_empty() {
            out.insert("attributeKeys".to_string(), json!(self.attribute_keys));
        }
        if let Some(action) = &self.scrub_action {
            out.insert("scrubAction".to_string(), json!(action));
        }
        if let Some(fields) = &self.fields_to_scrub {
            out.insert("fieldsToScrub".to_string(), json!(fields));
        }
        if let Some(src) = &self.source {
            out.insert("source".to_string(), json!(src));
        }
        if let Some(proof) = &self.proof {
            if let Ok(val) = serde_json::to_value(proof) {
                out.insert("proof".to_string(), val);
            }
        }
        if let Some(readers) = &self.readers {
            let mut rmap = Map::new();
            for (k, v) in readers {
                rmap.insert(k.clone(), json!(v));
            }
            out.insert("readers".to_string(), Value::Object(rmap));
        }
        if self.security_events_loses {
            out.insert("securityEventsLoses".to_string(), Value::Bool(true));
        }
        out.insert(
            "waitReasons".to_string(),
            Value::Array(
                self.wait_reasons
                    .iter()
                    .map(|r| Value::String(r.as_str().to_string()))
                    .collect(),
            ),
        );
        Value::Object(out)
    }
}

/// Full plan stored on a `ScrubTelemetry` proposal (`ScrubPlan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrubPlan {
    pub version: Option<u32>,
    pub kind: String,
    pub service_id: Option<String>,
    pub service_name: Option<String>,
    pub lane: Option<ScrubLane>,
    pub places: Vec<ScrubPlace>,
    pub rules: Option<Vec<ScrubPlanRule>>,
}

impl ScrubPlan {
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        if let Some(v) = self.version {
            out.insert("version".to_string(), json!(v));
        }
        out.insert("kind".to_string(), json!(self.kind));
        if let Some(sid) = &self.service_id {
            out.insert("serviceId".to_string(), json!(sid));
        }
        if let Some(sname) = &self.service_name {
            out.insert("serviceName".to_string(), json!(sname));
        }
        if let Some(lane) = self.lane {
            out.insert("lane".to_string(), json!(lane.as_str()));
        }
        out.insert(
            "places".to_string(),
            Value::Array(self.places.iter().map(ScrubPlace::to_json).collect()),
        );
        if let Some(rules) = &self.rules {
            out.insert(
                "rules".to_string(),
                Value::Array(rules.iter().map(ScrubPlanRule::to_json).collect()),
            );
        }
        Value::Object(out)
    }
}

/// One rule created or reused by a `ScrubTelemetry` change (`ScrubRuleUsed`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrubRuleUsed {
    pub finding_id: String,
    pub signal: String,
    pub scrub_rule_id: String,
    pub scrub_rule_name: String,
    pub created: bool,
}

impl ScrubRuleUsed {
    pub fn signal_enum(&self) -> Option<ScrubRuleSignal> {
        parse_signal(&self.signal)
    }
}

pub const fn signal_str(signal: ScrubRuleSignal) -> &'static str {
    match signal {
        ScrubRuleSignal::Log => "log",
        ScrubRuleSignal::Trace => "trace",
        ScrubRuleSignal::Metric => "metric",
    }
}

pub fn parse_signal(value: &str) -> Option<ScrubRuleSignal> {
    match value {
        "log" => Some(ScrubRuleSignal::Log),
        "trace" => Some(ScrubRuleSignal::Trace),
        "metric" => Some(ScrubRuleSignal::Metric),
        _ => None,
    }
}

fn read_text(obj: &Map<String, Value>, key: &str) -> String {
    obj.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn read_place(item: &Value) -> Option<ScrubPlace> {
    let obj = item.as_object()?;
    let finding_id = read_text(obj, "findingId");
    let data_type_id = read_text(obj, "dataTypeId");
    let location = read_text(obj, "location");
    let signal = parse_signal(obj.get("signal").and_then(Value::as_str)?)?;
    if !is_js_uuid(&finding_id) || data_type_id.is_empty() || location.is_empty() {
        return None;
    }
    let data_type_name = Some(read_text(obj, "dataTypeName")).filter(|s| !s.is_empty());
    let last_seen_at = Some(read_text(obj, "lastSeenAt")).filter(|s| !s.is_empty());
    let match_count = obj
        .get("matchCount")
        .and_then(Value::as_i64)
        .filter(|n| *n >= 0);
    let is_found_by_context = obj.get("isFoundByContext").and_then(Value::as_bool);
    let is_found_by_model = obj.get("isFoundByModel") == Some(&Value::Bool(true));
    let is_secret = obj.get("isSecret") == Some(&Value::Bool(true));

    Some(ScrubPlace {
        finding_id,
        data_type_id,
        data_type_name,
        location,
        signal,
        is_secret,
        last_seen_at,
        match_count,
        is_found_by_context,
        is_found_by_model,
    })
}

fn read_readers(value: Option<&Value>) -> Option<BTreeMap<String, usize>> {
    let obj = value?.as_object()?;
    let mut counts = BTreeMap::new();
    for kind in READER_KINDS {
        if let Some(count) = obj.get(kind).and_then(Value::as_u64) {
            if let Ok(n) = usize::try_from(count) {
                counts.insert(kind.to_string(), n);
            }
        }
    }
    Some(counts)
}

fn read_plan_rule(item: &Value) -> Option<ScrubPlanRule> {
    let obj = item.as_object()?;
    let signal = parse_signal(obj.get("signal").and_then(Value::as_str)?)?;
    let name = read_text(obj, "name");
    let description = read_text(obj, "description");
    let finding_ids: Vec<String> = obj
        .get("findingIds")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(Value::as_str)
        .filter(|id| is_js_uuid(id))
        .map(str::to_string)
        .collect();
    if name.is_empty() || finding_ids.is_empty() {
        return None;
    }
    let pattern_type = Some(read_text(obj, "patternType")).filter(|s| !s.is_empty());
    let custom_regex = Some(read_text(obj, "customRegex")).filter(|s| !s.is_empty());
    let attribute_keys: Vec<String> = obj
        .get("attributeKeys")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let scrub_action = Some(read_text(obj, "scrubAction")).filter(|s| !s.is_empty());
    let fields_to_scrub = Some(read_text(obj, "fieldsToScrub")).filter(|s| !s.is_empty());
    let source = Some(read_text(obj, "source")).filter(|s| !s.is_empty());
    let proof = obj
        .get("proof")
        .and_then(|v| serde_json::from_value::<StoredScrubRuleProof>(v.clone()).ok());
    let readers = read_readers(obj.get("readers"));
    let security_events_loses = obj.get("securityEventsLoses") == Some(&Value::Bool(true));
    let wait_reasons: Vec<ScrubWaitReason> = obj
        .get("waitReasons")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter_map(ScrubWaitReason::parse)
                .collect()
        })
        .unwrap_or_default();

    Some(ScrubPlanRule {
        signal,
        name,
        description,
        finding_ids,
        pattern_type,
        custom_regex,
        attribute_keys,
        scrub_action,
        fields_to_scrub,
        source,
        proof,
        readers,
        security_events_loses,
        wait_reasons,
    })
}

/// Parses a stored `ScrubTelemetry` plan (`readScrubPlan`).
pub fn read_scrub_plan(value: Option<&Value>) -> Option<ScrubPlan> {
    let obj = value?.as_object()?;
    let kind = read_text(obj, "kind");
    if kind.is_empty() {
        return None;
    }
    let places: Vec<ScrubPlace> = obj
        .get("places")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(read_place)
        .collect();
    if places.is_empty() {
        return None;
    }
    let service_id = Some(read_text(obj, "serviceId")).filter(|s| is_js_uuid(s));
    let service_name = Some(read_text(obj, "serviceName")).filter(|s| !s.is_empty());
    let lane = obj
        .get("lane")
        .and_then(Value::as_str)
        .and_then(ScrubLane::parse);
    let version = obj
        .get("version")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    let rules = obj
        .get("rules")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(read_plan_rule).collect());
    Some(ScrubPlan {
        version,
        kind,
        service_id,
        service_name,
        lane,
        places,
        rules,
    })
}

/// Parses a stored `ScrubTelemetry` proposal result (`readScrubResult`).
pub fn read_scrub_result(value: Option<&Value>) -> Vec<ScrubRuleUsed> {
    let Some(arr) = value
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("rules"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut used = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let scrub_rule_id = read_text(obj, "scrubRuleId");
        let signal = read_text(obj, "signal");
        if !is_js_uuid(&scrub_rule_id) || parse_signal(&signal).is_none() {
            continue;
        }
        used.push(ScrubRuleUsed {
            finding_id: read_text(obj, "findingId"),
            signal,
            scrub_rule_id,
            scrub_rule_name: read_text(obj, "scrubRuleName"),
            created: obj.get("created") == Some(&Value::Bool(true)),
        });
    }
    used
}

/// Stable identifier of one place (`placeKey`).
pub fn place_key(data_type_id: &str, location: &str) -> String {
    format!("{data_type_id}@{location}")
}

/// Stable plan key of a scrub proposal (`getScrubPlanKey`).
pub fn scrub_plan_key(places: &[ScrubPlace], lane: ScrubLane) -> String {
    let mut keys: Vec<String> = places
        .iter()
        .map(|p| place_key(&p.data_type_id, &p.location))
        .collect();
    keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    format!("{}:{}", lane.as_str(), &sha256_hex(&keys.join("\n"))[..16])
}

/// Total count of readers across all kinds (`countScrubReaders`).
pub fn count_scrub_readers(readers: Option<&BTreeMap<String, usize>>) -> usize {
    let Some(readers) = readers else {
        return 0;
    };
    READER_KINDS
        .iter()
        .map(|kind| readers.get(*kind).copied().unwrap_or(0))
        .sum()
}

/// Reasons a planned rule must wait for a person (`getScrubWaitReasons`).
pub fn scrub_wait_reasons(
    rule: &ScrubPlanRule,
    service_id: Option<&str>,
    is_taken_back: bool,
    is_every_service_the_narrowest: bool,
) -> Vec<ScrubWaitReason> {
    let mut reasons = Vec::new();
    match &rule.proof {
        None => reasons.push(ScrubWaitReason::NotProven),
        Some(proof) if scrub_overreach_share(proof) > 0.0 => {
            reasons.push(ScrubWaitReason::ChangesOtherValues);
        }
        Some(_) => {}
    }
    match &rule.readers {
        None => reasons.push(ScrubWaitReason::ReadersUnknown),
        Some(readers) if count_scrub_readers(Some(readers)) > 0 || rule.security_events_loses => {
            reasons.push(ScrubWaitReason::IsRead);
        }
        Some(_) => {}
    }
    if service_id.is_none_or(str::is_empty) && !is_every_service_the_narrowest {
        reasons.push(ScrubWaitReason::EveryService);
    }
    if is_taken_back {
        reasons.push(ScrubWaitReason::TakenBack);
    }
    reasons
}

/// Selects the autonomy lane for a planned rule (`getScrubLane`).
pub fn scrub_lane(rule: &ScrubPlanRule, places: &[ScrubPlace]) -> ScrubLane {
    if !rule.wait_reasons.is_empty() {
        return ScrubLane::Ask;
    }
    let is_every_secret = rule.finding_ids.iter().all(|id| {
        places
            .iter()
            .any(|place| &place.finding_id == id && place.is_secret)
    });
    if is_every_secret {
        ScrubLane::Alone
    } else {
        ScrubLane::Widen
    }
}

fn reader_noun(kind: &str, count: usize) -> &'static str {
    match (kind, count == 1) {
        ("Monitor", true) => "monitor",
        ("Monitor", false) => "monitors",
        ("Dashboard", true) => "dashboard",
        ("Dashboard", false) => "dashboards",
        ("SavedView", true) => "saved view",
        ("SavedView", false) => "saved views",
        ("RecordingRule", true) => "recording rule",
        ("RecordingRule", false) => "recording rules",
        ("ServiceLevelObjective", true) => "SLO",
        ("ServiceLevelObjective", false) => "SLOs",
        _ => "readers",
    }
}

/// `"2 monitors and 1 dashboard"` (`describeScrubReaders`).
pub fn describe_scrub_readers(readers: Option<&BTreeMap<String, usize>>) -> String {
    let Some(readers) = readers else {
        return String::new();
    };
    let mut parts = Vec::new();
    for kind in READER_KINDS {
        let count = readers.get(kind).copied().unwrap_or(0);
        if count > 0 {
            parts.push(format!("{count} {}", reader_noun(kind, count)));
        }
    }
    if parts.len() <= 1 {
        return parts.join("");
    }
    let last = parts.pop().unwrap_or_default();
    format!("{} and {last}", parts.join(", "))
}

/// Renders one rule's lines for proposal Markdown (`describeScrubPlanRule`).
pub fn describe_scrub_plan_rule(rule: &ScrubPlanRule) -> Vec<MarkdownText> {
    let mut lines = vec![FeedMarkdown::template(
        &["**", "** (", "): ", ""],
        &[
            MarkdownArg::Text(&rule.name),
            MarkdownArg::Text(signal_str(rule.signal)),
            MarkdownArg::Text(&rule.description),
        ],
    )];
    match &rule.proof {
        Some(proof) => {
            let desc = describe_scrub_rule_proof(proof);
            lines.push(FeedMarkdown::template(
                &["", ""],
                &[MarkdownArg::Text(&desc)],
            ));
        }
        None => lines.push(FeedMarkdown::template(
            &["Not proven: there was no record it could be run on."],
            &[],
        )),
    }
    let readers = describe_scrub_readers(rule.readers.as_ref());
    if rule.readers.is_none() {
        lines.push(FeedMarkdown::template(
            &["What reads what it hides could not be read just now."],
            &[],
        ));
    } else if !readers.is_empty() && rule.security_events_loses {
        lines.push(FeedMarkdown::template(
            &[
                "Read by ",
                ", and by Security Events: they would read what the rule leaves instead.",
            ],
            &[MarkdownArg::Text(&readers)],
        ));
    } else if !readers.is_empty() {
        lines.push(FeedMarkdown::template(
            &[
                "Read by ",
                ": they would read what the rule leaves instead.",
            ],
            &[MarkdownArg::Text(&readers)],
        ));
    } else if rule.security_events_loses {
        lines.push(FeedMarkdown::template(
            &["Security Events reads what it hides, and would no longer see it."],
            &[],
        ));
    } else {
        lines.push(FeedMarkdown::template(
            &["Nothing in the project reads what it hides."],
            &[],
        ));
    }
    if !rule.wait_reasons.is_empty() {
        let reasons: Vec<MarkdownArg<'_>> = rule
            .wait_reasons
            .iter()
            .map(|r| MarkdownArg::Text(r.describe()))
            .collect();
        let joined = FeedMarkdown::join(&reasons, "; ");
        lines.push(FeedMarkdown::template(
            &["It waits for you because ", "."],
            &[MarkdownArg::Markdown(&joined)],
        ));
    }
    lines
}

fn format_seen_at(value: Option<&str>) -> String {
    let Some(raw) = value else {
        return String::new();
    };
    match chrono::DateTime::parse_from_rfc3339(raw) {
        Ok(dt) => format!(" (last seen {})", dt.format("%Y-%m-%d")),
        Err(_) => String::new(),
    }
}

/// Reminder lines for secrets that must still be rotated (`getScrubRotateLines`).
pub fn scrub_rotate_lines(places: &[ScrubPlace], store_name: &str) -> Vec<MarkdownText> {
    places
        .iter()
        .filter(|place| place.is_secret)
        .map(|place| {
            let loc = FeedMarkdown::code(&place.location);
            let seen = format_seen_at(place.last_seen_at.as_deref());
            FeedMarkdown::template(
                &[
                    "**Rotate this secret.** Hiding it stops new copies only: it still works, and records stored before the rule keep it until they age out. It was seen in ",
                    " of ",
                    "",
                    ".",
                ],
                &[
                    MarkdownArg::Markdown(&loc),
                    MarkdownArg::Text(store_name),
                    MarkdownArg::Text(&seen),
                ],
            )
        })
        .collect()
}

/// Joins a rule's sub-lines inside a bullet item (`joinRuleLines`).
pub fn join_rule_lines(lines: &[MarkdownText]) -> MarkdownText {
    let args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&args, "  \n  ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_proof(other_changed: u64) -> StoredScrubRuleProof {
        StoredScrubRuleProof {
            version: 1,
            proven_at: "2026-01-01T00:00:00.000Z".to_string(),
            fingerprint: "0123456789abcdef".to_string(),
            places: Vec::new(),
            finding_records_read: 2,
            records_read: 10,
            values_with_data: 3,
            values_still_with_data: 0,
            other_values: 5,
            other_values_changed: other_changed,
        }
    }

    #[test]
    fn lanes_route_proven_secret_to_alone_and_non_secret_to_widen_and_unproven_to_ask() {
        let mut readers = BTreeMap::new();
        for kind in READER_KINDS {
            readers.insert(kind.to_string(), 0);
        }
        let rule = ScrubPlanRule {
            signal: ScrubRuleSignal::Log,
            name: "Data Security: scrub AWS key".to_string(),
            description: "desc".to_string(),
            finding_ids: vec!["aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".to_string()],
            pattern_type: Some("custom".to_string()),
            custom_regex: Some("AKIA[0-9A-Z]{16}".to_string()),
            attribute_keys: Vec::new(),
            scrub_action: Some("redact".to_string()),
            fields_to_scrub: Some("body".to_string()),
            source: Some("TypePattern".to_string()),
            proof: Some(sample_proof(0)),
            readers: Some(readers),
            security_events_loses: false,
            wait_reasons: Vec::new(),
        };
        let secret_place = ScrubPlace {
            finding_id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".to_string(),
            data_type_id: "aws-access-key".to_string(),
            data_type_name: None,
            location: "body".to_string(),
            signal: ScrubRuleSignal::Log,
            is_secret: true,
            last_seen_at: None,
            match_count: Some(3),
            is_found_by_context: None,
            is_found_by_model: false,
        };
        assert!(scrub_wait_reasons(&rule, Some("svc-1"), false, false).is_empty());
        assert_eq!(
            scrub_lane(&rule, std::slice::from_ref(&secret_place)),
            ScrubLane::Alone
        );

        let mut pii_place = secret_place;
        pii_place.is_secret = false;
        assert_eq!(scrub_lane(&rule, &[pii_place]), ScrubLane::Widen);

        let mut overreach_rule = rule.clone();
        overreach_rule.proof = Some(sample_proof(1));
        assert_eq!(
            scrub_wait_reasons(&overreach_rule, Some("svc-1"), false, false),
            vec![ScrubWaitReason::ChangesOtherValues]
        );
    }
}
