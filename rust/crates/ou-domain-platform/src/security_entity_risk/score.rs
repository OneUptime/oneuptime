//! How an entity's risk is worked out (Node's `Utils/SecurityCase/SecurityEntityRiskScore.ts` and
//! `Types/SecurityCase/SecurityEntityRisk.ts`), as pure functions of the entity's sources and the
//! clock, so the server that writes a score and the page that explains it agree.
//!
//! Each source - a rule, a feed, a connected product - counts once within the window
//! ([`ENTITY_RISK_WINDOW_IN_DAYS`] days from what it last said), at the most it ever added; the
//! score is their sum, weighed by how much the project says the entity matters. The history keeps
//! the moments the score changed.

use crate::security_protected_entities::matches_pattern;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_security::log_parsers::js::{js_date_parse, js_len, js_lower, js_trim};
use ou_wire::storable_text;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

/// How long a source counts after it last named the entity (`ENTITY_RISK_WINDOW_IN_DAYS`).
pub const ENTITY_RISK_WINDOW_IN_DAYS: i64 = 7;
/// How long an entity's history is kept, and a quiet entity remembered (`ENTITY_RISK_HISTORY_IN_DAYS`).
pub const ENTITY_RISK_HISTORY_IN_DAYS: i64 = 30;
/// The most sources an entity keeps (`ENTITY_RISK_CONTRIBUTION_LIMIT`).
pub const ENTITY_RISK_CONTRIBUTION_LIMIT: usize = 50;
/// The most and least points one finding adds (`ENTITY_RISK_POINTS_MIN`, `_MAX`).
const ENTITY_RISK_POINTS_MIN: i64 = 0;
const ENTITY_RISK_POINTS_MAX: i64 = 100;
/// The project's threshold when it sets none, and its bounds (`DEFAULT_ENTITY_RISK_CASE_THRESHOLD`).
pub const DEFAULT_ENTITY_RISK_CASE_THRESHOLD: i64 = 100;
const ENTITY_RISK_CASE_THRESHOLD_MIN: i64 = 10;
const ENTITY_RISK_CASE_THRESHOLD_MAX: i64 = 10_000;
/// The most points a history keeps (`ENTITY_RISK_HISTORY_POINT_LIMIT`).
pub const ENTITY_RISK_HISTORY_POINT_LIMIT: usize = 1000;
/// The longest entity value a risk key holds as it is (`ENTITY_RISK_KEY_VALUE_LIMIT`).
pub const ENTITY_RISK_KEY_VALUE_LIMIT: usize = 200;
/// The most ATT&CK ids one source, and one entity, keeps.
const MITRE_ID_LIMIT: usize = 25;
/// The longest source name kept.
const SOURCE_NAME_LIMIT: usize = 200;
/// The firing keys a source keeps (`SECURITY_FIRING_KEYS_KEPT`), and their longest
/// (`SECURITY_FIRING_KEY_MAX_LENGTH`).
const FIRING_KEYS_KEPT: usize = 32;
const FIRING_KEY_MAX_LENGTH: usize = 200;

const DAY_IN_MS: i64 = 24 * 60 * 60 * 1000;
const WINDOW_IN_MS: i64 = ENTITY_RISK_WINDOW_IN_DAYS * DAY_IN_MS;
const QUARTER_HOUR_IN_MS: i64 = 15 * 60 * 1000;
const HOUR_IN_MS: i64 = 60 * 60 * 1000;

/// The kinds of entity that carry risk (`RISK_ENTITY_TYPES`).
pub const RISK_ENTITY_TYPES: [&str; 4] = ["User", "Host", "IP Address", "Data Store"];

/// The detection sources (`SecurityDetectionSource`).
pub(crate) const DETECTION_SOURCES: [&str; 6] = [
    "Detection Rule",
    "Threat Intel",
    "Connected Product",
    "Manual",
    "Entity Risk",
    "Data Security",
];

/// The OCSF severities, with their points (`ENTITY_RISK_POINTS_BY_SEVERITY`) and ids
/// (`OcsfSeverityId`).
const SEVERITIES: [(&str, i64, i64); 8] = [
    ("Unknown", 25, 0),
    ("Informational", 0, 1),
    ("Low", 10, 2),
    ("Medium", 25, 3),
    ("High", 50, 4),
    ("Critical", 75, 5),
    ("Fatal", 100, 6),
    ("Other", 25, 99),
];

/// How much an entity of each criticality counts (`SECURITY_ENTITY_CRITICALITY_WEIGHTS`).
const CRITICALITY_WEIGHTS: [(&str, f64); 3] = [("Low", 0.5), ("High", 1.5), ("Extreme", 2.0)];

/// One source's part of an entity's risk (`SecurityEntityRiskContribution`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Contribution {
    /// The source (`rule:<id>`, `intel:<feed>`, ...).
    pub source_key: String,
    /// What kind of source (`SecurityDetectionSource`).
    pub source: String,
    /// Its name.
    pub source_name: String,
    /// Its worst severity.
    pub severity: String,
    /// The most it added.
    pub points: i64,
    /// How often it named the entity.
    pub hits: i64,
    /// When it started counting.
    pub first_seen_at: String,
    /// When it last named the entity.
    pub last_seen_at: String,
    /// ATT&CK tactics.
    pub mitre_tactics: Vec<String>,
    /// ATT&CK techniques.
    pub mitre_techniques: Vec<String>,
    /// The detection rule, when it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detection_rule_id: Option<String>,
    /// The threat intel feed, when it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threat_intel_feed_id: Option<String>,
    /// The connection, when it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security_event_connection_id: Option<String>,
    /// The firings it counted, the latest last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firing_keys: Option<Vec<String>>,
}

/// One finding about an entity, from one source, at one moment (`SecurityEntityRiskObservation`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Observation {
    /// The source.
    pub source_key: String,
    /// What kind of source.
    pub source: String,
    /// Its name.
    pub source_name: String,
    /// The finding's severity.
    pub severity: String,
    /// Its points.
    pub points: i64,
    /// When it was seen.
    pub seen_at: DateTime<Utc>,
    /// ATT&CK tactics.
    pub mitre_tactics: Vec<String>,
    /// ATT&CK techniques.
    pub mitre_techniques: Vec<String>,
    /// The detection rule, when it is one.
    pub detection_rule_id: Option<String>,
    /// The threat intel feed, when it is one.
    pub threat_intel_feed_id: Option<String>,
    /// The connection, when it is one.
    pub security_event_connection_id: Option<String>,
    /// The name of the firing it is, from a rule's scheduled run: counted once.
    pub firing_key: Option<String>,
    /// The names the same firing had before.
    pub former_firing_keys: Vec<String>,
}

/// An entity's risk now (`SecurityEntityRiskSummary`).
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    /// What the sources add up to.
    pub base_score: i64,
    /// The score: weighed by the entity's criticality, rounded.
    pub score: i64,
    /// The sources that count.
    pub contributors: Vec<Contribution>,
    /// ATT&CK tactics.
    pub mitre_tactics: Vec<String>,
    /// ATT&CK techniques.
    pub mitre_techniques: Vec<String>,
    /// When the earliest source started counting.
    pub first_risk_at: Option<DateTime<Utc>>,
    /// When a source last named it.
    pub last_risk_at: Option<DateTime<Utc>>,
    /// When the next source stops counting.
    pub expires_at: Option<DateTime<Utc>>,
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn from_ms(ms: i64) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp_millis(ms)
}

/// `getEntityRiskKey`: the value trimmed and case folded, hashed when too long to index whole.
pub fn entity_risk_key(value: &str) -> String {
    let clean = storable_text(value);
    let folded = js_lower(js_trim(&clean));
    if js_len(&folded) > ENTITY_RISK_KEY_VALUE_LIMIT {
        return format!("sha256:{}", hex::encode(Sha256::digest(folded.as_bytes())));
    }
    folded
}

/// `isRiskEntityType`.
pub fn is_risk_entity_type(entity_type: &str) -> bool {
    RISK_ENTITY_TYPES.contains(&entity_type)
}

/// `getRiskEntities`: the entities of a finding that carry risk, each once, trimmed.
pub fn risk_entities(entities: &[(String, String)]) -> Vec<(String, String)> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut found = Vec::new();
    for (entity_type, value) in entities {
        if !is_risk_entity_type(entity_type) {
            continue;
        }
        let value = js_trim(value);
        if value.is_empty() || !seen.insert(entity_risk_key(value)) {
            continue;
        }
        found.push((entity_type.clone(), value.to_string()));
    }
    found
}

fn severity_of(severity: &str) -> Option<&'static (&'static str, i64, i64)> {
    SEVERITIES.iter().find(|(name, _, _)| *name == severity)
}

/// `getRiskPointsForSeverity`: what a finding of this severity adds; an unknown one counts as Medium.
pub fn risk_points_for_severity(severity: &str) -> i64 {
    severity_of(severity).map_or(25, |(_, points, _)| *points)
}

/// `readRiskPointsSetting`: a whole number from 0 to 100, or nothing.
pub fn read_risk_points(value: Option<&Value>) -> Option<i64> {
    let number = match value? {
        Value::Null => return None,
        Value::String(text) if text.is_empty() => return None,
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => ou_security::log_parsers::js::js_string_to_number(text),
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        _ => return None,
    };
    if !number.is_finite() {
        return None;
    }
    Some((js_round(number) as i64).clamp(ENTITY_RISK_POINTS_MIN, ENTITY_RISK_POINTS_MAX))
}

/// `Math.round`: halves up, toward positive infinity.
fn js_round(number: f64) -> f64 {
    (number + 0.5).floor()
}

fn severity_rank(severity: &str) -> i64 {
    match severity_of(severity) {
        Some(("Other", _, _)) | None => 0,
        Some((_, _, id)) => *id,
    }
}

fn worse<'a>(a: &'a str, b: &'a str) -> &'a str {
    if severity_rank(b) > severity_rank(a) {
        b
    } else {
        a
    }
}

/// `readTime`: a moment as `new Date` reads text.
fn read_time(value: &str) -> Option<i64> {
    js_date_parse(value).map(|at| at.timestamp_millis())
}

fn read_ids(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .filter(|item| !js_trim(item).is_empty())
                .take(MITRE_ID_LIMIT)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn read_optional_id(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|id| !js_trim(id).is_empty())
        .map(str::to_string)
}

/// `readFiringKeys`.
fn read_firing_keys(value: Option<&Value>) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for item in value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        if let Some(key) = item.as_str() {
            if !key.is_empty()
                && js_len(key) <= FIRING_KEY_MAX_LENGTH
                && !keys.iter().any(|k| k == key)
            {
                keys.push(key.to_string());
            }
        }
    }
    let skip = keys.len().saturating_sub(FIRING_KEYS_KEPT);
    keys.split_off(skip)
}

/// `takeFiring`: the firing counted, among the latest the source keeps.
fn take_firing(kept: &[String], firing_key: &str) -> Vec<String> {
    let kept: Vec<Value> = kept.iter().map(|key| json!(key)).collect();
    let mut keys: Vec<String> = read_firing_keys(Some(&Value::Array(kept)))
        .into_iter()
        .filter(|key| key != firing_key)
        .collect();
    if !firing_key.is_empty() && js_len(firing_key) <= FIRING_KEY_MAX_LENGTH {
        keys.push(firing_key.to_string());
    }
    let skip = keys.len().saturating_sub(FIRING_KEYS_KEPT);
    keys.split_off(skip)
}

/// `readRiskContributions`: an entity's sources as its row stores them, read defensively.
pub fn read_contributions(value: Option<&Value>) -> Vec<Contribution> {
    let mut contributions = Vec::new();
    for item in value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let Some(record) = item.as_object() else {
            continue;
        };
        let source_key = record
            .get("sourceKey")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let first = record
            .get("firstSeenAt")
            .and_then(Value::as_str)
            .and_then(read_time);
        let last = record
            .get("lastSeenAt")
            .and_then(Value::as_str)
            .and_then(read_time);
        let source = record
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let (Some(first), Some(last)) = (first, last) else {
            continue;
        };
        if source_key.is_empty() || !DETECTION_SOURCES.contains(&source) {
            continue;
        }
        let hits = match record.get("hits") {
            Some(Value::Number(number)) => number.as_f64(),
            Some(Value::String(text)) => {
                Some(ou_security::log_parsers::js::js_string_to_number(text))
            }
            _ => None,
        }
        .filter(|hits| hits.is_finite() && *hits > 0.0)
        .map_or(1, |hits| hits.trunc() as i64);
        let severity = record
            .get("severity")
            .and_then(Value::as_str)
            .unwrap_or_default();
        contributions.push(Contribution {
            source_key: source_key.to_string(),
            source: source.to_string(),
            source_name: record
                .get("sourceName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            severity: if severity_of(severity).is_some() {
                severity.to_string()
            } else {
                "Unknown".to_string()
            },
            points: read_risk_points(record.get("points")).unwrap_or(0),
            hits,
            first_seen_at: from_ms(first).map(iso).unwrap_or_default(),
            last_seen_at: from_ms(last).map(iso).unwrap_or_default(),
            mitre_tactics: read_ids(record.get("mitreTactics")),
            mitre_techniques: read_ids(record.get("mitreTechniques")),
            detection_rule_id: read_optional_id(record.get("detectionRuleId")),
            threat_intel_feed_id: read_optional_id(record.get("threatIntelFeedId")),
            security_event_connection_id: read_optional_id(record.get("securityEventConnectionId")),
            firing_keys: record
                .get("firingKeys")
                .filter(|keys| keys.is_array())
                .map(|keys| read_firing_keys(Some(keys))),
        });
    }
    contributions
}

/// `isRiskContributionInWindow`: whether a source still counts.
pub fn is_in_window(contribution: &Contribution, now: DateTime<Utc>) -> bool {
    read_time(&contribution.last_seen_at)
        .is_some_and(|last| last >= now.timestamp_millis() - WINDOW_IN_MS)
}

/// `pruneRiskContributions`: the sources that still count, past the limit the ones that add
/// most, the latest first among equals.
pub fn prune(contributions: &[Contribution], now: DateTime<Utc>) -> Vec<Contribution> {
    let mut kept: Vec<Contribution> = contributions
        .iter()
        .filter(|contribution| is_in_window(contribution, now))
        .cloned()
        .collect();
    // A stable sort, as Array.prototype.sort is.
    kept.sort_by(|a, b| {
        b.points.cmp(&a.points).then_with(|| {
            read_time(&b.last_seen_at)
                .unwrap_or(0)
                .cmp(&read_time(&a.last_seen_at).unwrap_or(0))
        })
    });
    kept.truncate(ENTITY_RISK_CONTRIBUTION_LIMIT);
    kept
}

fn union(a: &[String], b: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in a.iter().chain(b) {
        if !out.contains(item) {
            out.push(item.clone());
        }
    }
    out.truncate(MITRE_ID_LIMIT);
    out
}

/// `clampName`: a source name at most [`SOURCE_NAME_LIMIT`] long.
fn clamp_name(name: &str) -> String {
    let text = js_trim(name);
    if js_len(text) > SOURCE_NAME_LIMIT {
        format!(
            "{}…",
            ou_security::log_parsers::js::js_prefix(text, SOURCE_NAME_LIMIT - 1)
        )
    } else {
        text.to_string()
    }
}

/// `addRiskObservation`: an entity's sources once a finding about it is taken in. `None` when the
/// finding is a firing its source counted already: the risk is as it was.
pub fn add_observation(
    contributions: &[Contribution],
    observation: &Observation,
    now: DateTime<Utc>,
) -> Option<Vec<Contribution>> {
    let seen_at = iso(observation.seen_at);
    let points = read_risk_points(Some(&json!(observation.points))).unwrap_or(0);
    let existing = contributions
        .iter()
        .find(|contribution| contribution.source_key == observation.source_key);
    let counting = existing.filter(|existing| is_in_window(existing, now));
    if let (Some(existing), Some(firing_key)) = (counting, observation.firing_key.as_deref()) {
        let kept = existing.firing_keys.clone().unwrap_or_default();
        let taken = std::iter::once(firing_key)
            .chain(observation.former_firing_keys.iter().map(String::as_str))
            .any(|key| !key.is_empty() && kept.iter().any(|k| k == key));
        if taken {
            return None;
        }
    }
    let mut next = match counting {
        Some(existing) => {
            let is_later = observation.seen_at.timestamp_millis()
                >= read_time(&existing.last_seen_at).unwrap_or(0);
            let named = clamp_name(&observation.source_name);
            Contribution {
                source_name: if is_later && !named.is_empty() {
                    named
                } else {
                    existing.source_name.clone()
                },
                severity: worse(&existing.severity, &observation.severity).to_string(),
                points: existing.points.max(points),
                hits: existing.hits + 1,
                last_seen_at: if is_later {
                    seen_at.clone()
                } else {
                    existing.last_seen_at.clone()
                },
                mitre_tactics: union(&existing.mitre_tactics, &observation.mitre_tactics),
                mitre_techniques: union(&existing.mitre_techniques, &observation.mitre_techniques),
                ..existing.clone()
            }
        }
        None => Contribution {
            source_key: observation.source_key.clone(),
            source: observation.source.clone(),
            source_name: clamp_name(&observation.source_name),
            severity: observation.severity.clone(),
            points,
            hits: 1,
            first_seen_at: seen_at.clone(),
            last_seen_at: seen_at,
            mitre_tactics: observation
                .mitre_tactics
                .iter()
                .take(MITRE_ID_LIMIT)
                .cloned()
                .collect(),
            mitre_techniques: observation
                .mitre_techniques
                .iter()
                .take(MITRE_ID_LIMIT)
                .cloned()
                .collect(),
            detection_rule_id: None,
            threat_intel_feed_id: None,
            security_event_connection_id: None,
            firing_keys: None,
        },
    };
    if let Some(id) = &observation.detection_rule_id {
        next.detection_rule_id = Some(id.clone());
    }
    if let Some(id) = &observation.threat_intel_feed_id {
        next.threat_intel_feed_id = Some(id.clone());
    }
    if let Some(id) = &observation.security_event_connection_id {
        next.security_event_connection_id = Some(id.clone());
    }
    // The firing counted, among the latest the source keeps; a new count starts its own.
    if let Some(firing_key) = &observation.firing_key {
        let kept = counting
            .and_then(|existing| existing.firing_keys.clone())
            .unwrap_or_default();
        next.firing_keys = Some(take_firing(&kept, firing_key));
    }
    let mut all: Vec<Contribution> = contributions
        .iter()
        .filter(|contribution| contribution.source_key != observation.source_key)
        .cloned()
        .collect();
    all.push(next);
    Some(prune(&all, now))
}

/// `getCriticalityWeight`: x1 when the project said nothing.
pub fn criticality_weight(criticality: Option<&str>) -> f64 {
    criticality
        .and_then(|name| CRITICALITY_WEIGHTS.iter().find(|(known, _)| *known == name))
        .map_or(1.0, |(_, weight)| *weight)
}

/// `isSecurityEntityCriticality`.
pub fn is_criticality(value: &str) -> bool {
    CRITICALITY_WEIGHTS.iter().any(|(name, _)| *name == value)
}

/// `weightRiskScore`.
pub fn weight_score(base_score: i64, criticality: Option<&str>) -> i64 {
    js_round(base_score as f64 * criticality_weight(criticality)) as i64
}

/// `computeEntityRisk`: an entity's risk now, from its sources and how much it matters.
pub fn compute(
    contributions: &[Contribution],
    criticality: Option<&str>,
    now: DateTime<Utc>,
) -> Summary {
    let contributors = prune(contributions, now);
    let mut base_score = 0;
    let mut first: Option<i64> = None;
    let mut last: Option<i64> = None;
    let mut expires: Option<i64> = None;
    let mut tactics: Vec<String> = Vec::new();
    let mut techniques: Vec<String> = Vec::new();
    for contribution in &contributors {
        base_score += contribution.points;
        let seen_first = read_time(&contribution.first_seen_at).unwrap_or(0);
        let seen_last = read_time(&contribution.last_seen_at).unwrap_or(0);
        first = Some(first.map_or(seen_first, |at| at.min(seen_first)));
        last = Some(last.map_or(seen_last, |at| at.max(seen_last)));
        // A source that adds nothing never makes the score fall when it goes.
        if contribution.points > 0 {
            let leaves = seen_last + WINDOW_IN_MS;
            expires = Some(expires.map_or(leaves, |at| at.min(leaves)));
        }
        tactics = union(&tactics, &contribution.mitre_tactics);
        techniques = union(&techniques, &contribution.mitre_techniques);
    }
    Summary {
        base_score,
        score: weight_score(base_score, criticality),
        contributors,
        mitre_tactics: tactics,
        mitre_techniques: techniques,
        first_risk_at: first.and_then(from_ms),
        last_risk_at: last.and_then(from_ms),
        expires_at: expires.and_then(from_ms),
    }
}

/// `readRiskCaseThreshold`: a whole number in range, or the default.
pub fn read_risk_case_threshold(value: Option<&Value>) -> i64 {
    let number = match value {
        None | Some(Value::Null) => return DEFAULT_ENTITY_RISK_CASE_THRESHOLD,
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => ou_security::log_parsers::js::js_string_to_number(text),
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        Some(_) => f64::NAN,
    };
    if !number.is_finite() {
        return DEFAULT_ENTITY_RISK_CASE_THRESHOLD;
    }
    (js_round(number) as i64).clamp(
        ENTITY_RISK_CASE_THRESHOLD_MIN,
        ENTITY_RISK_CASE_THRESHOLD_MAX,
    )
}

/// `getEntityRiskLevel`: how risky a score is against the project's threshold.
pub fn risk_level(score: i64, threshold: i64) -> &'static str {
    let limit = read_risk_case_threshold(Some(&json!(threshold))) as f64;
    let score = score as f64;
    if score <= 0.0 {
        "None"
    } else if score >= limit * 2.0 {
        "Critical"
    } else if score >= limit {
        "High"
    } else if score >= limit / 2.0 {
        "Medium"
    } else {
        "Low"
    }
}

/// `getRiskDetectionSeverity`: High where a case opens, Critical from twice the threshold.
pub fn risk_detection_severity(score: i64, threshold: i64) -> &'static str {
    if risk_level(score, threshold) == "Critical" {
        "Critical"
    } else {
        "High"
    }
}

/// `getRiskSinceLastCase`: what the risk adds up to from the sources that began counting since the
/// entity's last risk case.
pub fn risk_since_last_case(
    contributions: &[Contribution],
    risk_case_at: Option<DateTime<Utc>>,
    criticality: Option<&str>,
    now: DateTime<Utc>,
) -> i64 {
    let since = risk_case_at.map(|at| at.timestamp_millis());
    let base: i64 = prune(contributions, now)
        .iter()
        .filter(|contribution| {
            let first = read_time(&contribution.first_seen_at).unwrap_or(0);
            since.is_none_or(|since| first > since)
        })
        .map(|contribution| contribution.points)
        .sum();
    weight_score(base, criticality)
}

/// `shouldRaiseRiskCase`.
pub fn should_raise_risk_case(is_enabled: bool, threshold: i64, risk_since_last_case: i64) -> bool {
    is_enabled && risk_since_last_case >= read_risk_case_threshold(Some(&json!(threshold)))
}

/// One moment of a history: when the score became `score`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Moment {
    ms: i64,
    score: i64,
}

/// `readMomentOf`: when a stored point's score began - its instant, or the end of its UTC day.
fn moment_of(record: &serde_json::Map<String, Value>) -> Option<i64> {
    if let Some(at) = record.get("at") {
        let at = at.as_str()?;
        return is_history_instant(at).then(|| read_time(at)).flatten();
    }
    let day = record.get("day")?.as_str()?;
    let bytes = day.as_bytes();
    let is_day = bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && [0..4, 5..7, 8..10]
            .into_iter()
            .all(|range| bytes[range].iter().all(u8::is_ascii_digit));
    if !is_day {
        return None;
    }
    read_time(&format!("{day}T00:00:00.000Z")).map(|ms| ms + DAY_IN_MS - 1)
}

/// `INSTANT_REGEX`: `2026-11-04T20:05:00.000Z`, seconds and up to three digits of fraction
/// optional, `Z` or an offset with a colon.
fn is_history_instant(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 17 || !text.is_ascii() {
        return false;
    }
    let digits = |range: std::ops::Range<usize>| bytes[range].iter().all(u8::is_ascii_digit);
    if !(digits(0..4)
        && bytes[4] == b'-'
        && digits(5..7)
        && bytes[7] == b'-'
        && digits(8..10)
        && bytes[10] == b'T'
        && digits(11..13)
        && bytes[13] == b':'
        && digits(14..16))
    {
        return false;
    }
    let mut rest = &text[16..];
    if let Some(after) = rest.strip_prefix(':') {
        if after.len() < 2 || !after.as_bytes()[..2].iter().all(u8::is_ascii_digit) {
            return false;
        }
        rest = &after[2..];
        if let Some(after) = rest.strip_prefix('.') {
            let count = after.bytes().take_while(u8::is_ascii_digit).count();
            if !(1..=3).contains(&count) {
                return false;
            }
            rest = &after[count..];
        }
    }
    if rest == "Z" {
        return true;
    }
    let zone = rest.as_bytes();
    zone.len() == 6
        && matches!(zone[0], b'+' | b'-')
        && zone[1..3].iter().all(u8::is_ascii_digit)
        && zone[3] == b':'
        && zone[4..6].iter().all(u8::is_ascii_digit)
}

/// `keepLastOfEach`: the last change of each slot of moments in time order, without a change that
/// changes nothing.
fn keep_last_of_each(moments: Vec<Moment>, slot: i64) -> Vec<Moment> {
    let mut kept: Vec<Moment> = Vec::new();
    for moment in moments {
        match kept.last_mut() {
            Some(last) if last.ms.div_euclid(slot) == moment.ms.div_euclid(slot) => *last = moment,
            _ => kept.push(moment),
        }
    }
    let mut changes: Vec<Moment> = Vec::new();
    for moment in kept {
        if changes.last().is_none_or(|last| last.score != moment.score) {
            changes.push(moment);
        }
    }
    changes
}

/// `compactMoments`.
fn compact(mut moments: Vec<Moment>) -> Vec<Moment> {
    moments.sort_by_key(|moment| moment.ms);
    let mut kept = moments;
    for slot in [QUARTER_HOUR_IN_MS, HOUR_IN_MS] {
        kept = keep_last_of_each(kept, slot);
        if kept.len() <= ENTITY_RISK_HISTORY_POINT_LIMIT {
            break;
        }
    }
    kept
}

/// `readMoments`.
fn read_moments(value: Option<&Value>) -> Vec<Moment> {
    let mut moments = Vec::new();
    for item in value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let Some(record) = item.as_object() else {
            continue;
        };
        let Some(ms) = moment_of(record) else {
            continue;
        };
        let score = match record.get("score") {
            Some(Value::Number(number)) => number.as_f64(),
            Some(Value::String(text)) => {
                Some(ou_security::log_parsers::js::js_string_to_number(text))
            }
            Some(Value::Bool(flag)) => Some(f64::from(u8::from(*flag))),
            Some(Value::Null) => Some(0.0),
            _ => None,
        };
        let Some(score) = score.filter(|score| score.is_finite() && *score >= 0.0) else {
            continue;
        };
        moments.push(Moment {
            ms,
            score: js_round(score) as i64,
        });
    }
    compact(moments)
}

fn to_points(moments: &[Moment]) -> Value {
    Value::Array(
        moments
            .iter()
            .filter_map(|moment| {
                Some(json!({ "at": iso(from_ms(moment.ms)?), "score": moment.score }))
            })
            .collect(),
    )
}

/// `updateRiskHistory`: the history once the score of now is taken in - a change kept from now
/// on, the same score again adding nothing, and what is older than the month gone but the last
/// change before it.
pub fn update_history(history: Option<&Value>, score: i64, now: DateTime<Utc>) -> Value {
    let now_ms = now.timestamp_millis();
    let mut moments: Vec<Moment> = read_moments(history)
        .into_iter()
        .map(|moment| Moment {
            ms: moment.ms.min(now_ms),
            score: moment.score,
        })
        .collect();
    moments.push(Moment {
        ms: now_ms,
        score: score.max(0),
    });
    let moments = compact(moments);
    let cutoff = now_ms - (ENTITY_RISK_HISTORY_IN_DAYS + 1) * DAY_IN_MS;
    let from = match moments.iter().position(|moment| moment.ms >= cutoff) {
        None => moments.len().saturating_sub(1),
        Some(first) => first.saturating_sub(1),
    };
    to_points(&moments[from..])
}

/// One entry of the project's Entity Criticality list (`SecurityEntityCriticalityRule`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CriticalityRule {
    /// The value or a `*` pattern.
    pub value: String,
    /// The kind it is for; none is any kind.
    pub entity_type: Option<String>,
    /// How much it matters.
    pub criticality: String,
}

/// `findEntityCriticalityRule`: the entry that says how much an entity matters, when several name
/// it - the most specific (a value written out before a pattern, a pattern with more written out
/// before one with less) and, between two as specific, the one that weighs more.
pub fn find_criticality_rule<'a>(
    (entity_type, value): (&str, &str),
    rules: &'a [CriticalityRule],
) -> Option<&'a CriticalityRule> {
    let mut best: Option<(&CriticalityRule, (i64, usize, f64))> = None;
    for rule in rules {
        if !is_criticality(&rule.criticality) {
            continue;
        }
        if rule
            .entity_type
            .as_deref()
            .is_some_and(|kind| !kind.is_empty() && kind != entity_type)
        {
            continue;
        }
        if !matches_pattern(&rule.value, value) {
            continue;
        }
        let pattern = js_trim(&rule.value);
        let rank = (
            i64::from(!pattern.contains('*')),
            js_len(&pattern.replace('*', "")),
            criticality_weight(Some(&rule.criticality)),
        );
        let is_better = best.is_none_or(|(_, known)| {
            rank.0 > known.0
                || (rank.0 == known.0
                    && (rank.1 > known.1 || (rank.1 == known.1 && rank.2 > known.2)))
        });
        if is_better {
            best = Some((rule, rank));
        }
    }
    best.map(|(rule, _)| rule)
}

#[cfg(test)]
mod tests {
    //! Node's `SecurityEntityRiskScore.test.ts`, case by case.

    use super::*;
    use chrono::Duration;

    fn now() -> DateTime<Utc> {
        "2026-10-14T12:00:00Z"
            .parse::<DateTime<Utc>>()
            .unwrap_or_default()
    }

    fn ago(ms: i64) -> DateTime<Utc> {
        now() - Duration::milliseconds(ms)
    }

    fn observation() -> Observation {
        Observation {
            source_key: "rule:brute-force".to_string(),
            source: "Detection Rule".to_string(),
            source_name: "Brute force".to_string(),
            severity: "High".to_string(),
            points: 50,
            seen_at: ago(HOUR_IN_MS),
            mitre_tactics: vec!["TA0006".to_string()],
            mitre_techniques: vec!["T1110".to_string()],
            ..Observation::default()
        }
    }

    fn contribution(
        source_key: &str,
        points: i64,
        first: DateTime<Utc>,
        last: DateTime<Utc>,
    ) -> Contribution {
        Contribution {
            source_key: source_key.to_string(),
            source: "Detection Rule".to_string(),
            source_name: "Brute force".to_string(),
            severity: "High".to_string(),
            points,
            hits: 1,
            first_seen_at: iso(first),
            last_seen_at: iso(last),
            mitre_tactics: Vec::new(),
            mitre_techniques: Vec::new(),
            detection_rule_id: None,
            threat_intel_feed_id: None,
            security_event_connection_id: None,
            firing_keys: None,
        }
    }

    fn rule(value: &str, entity_type: Option<&str>, criticality: &str) -> CriticalityRule {
        CriticalityRule {
            value: value.to_string(),
            entity_type: entity_type.map(str::to_string),
            criticality: criticality.to_string(),
        }
    }

    #[test]
    fn a_key_is_the_value_trimmed_and_case_folded_and_hashed_when_too_long() {
        assert_eq!(
            entity_risk_key("  Alice@Corp.Example "),
            "alice@corp.example"
        );
        assert_eq!(entity_risk_key("WEB-01"), "web-01");
        assert_eq!(entity_risk_key(""), "");
        let long = format!("{}b", "A".repeat(ENTITY_RISK_KEY_VALUE_LIMIT));
        assert_eq!(
            entity_risk_key(&long),
            format!(
                "sha256:{}",
                hex::encode(Sha256::digest(long.to_lowercase().as_bytes()))
            )
        );
        let at_limit = "x".repeat(ENTITY_RISK_KEY_VALUE_LIMIT);
        assert_eq!(entity_risk_key(&at_limit), at_limit);
    }

    #[test]
    fn users_hosts_addresses_and_data_stores_carry_risk_once_each_trimmed() {
        let entities = risk_entities(&[
            ("User".to_string(), " Alice ".to_string()),
            ("User".to_string(), "alice".to_string()),
            ("Host".to_string(), "web-01".to_string()),
            (
                "File Hash".to_string(),
                "d41d8cd98f00b204e9800998ecf8427e".to_string(),
            ),
            ("Domain".to_string(), "evil.example".to_string()),
            ("IP Address".to_string(), "   ".to_string()),
            ("IP Address".to_string(), "203.0.113.7".to_string()),
        ]);
        assert_eq!(
            entities,
            vec![
                ("User".to_string(), "Alice".to_string()),
                ("Host".to_string(), "web-01".to_string()),
                ("IP Address".to_string(), "203.0.113.7".to_string()),
            ]
        );
        assert!(is_risk_entity_type("Data Store"));
        assert!(!is_risk_entity_type("user"));
    }

    #[test]
    fn a_finding_adds_by_its_severity_or_the_rules_own_points() {
        assert_eq!(risk_points_for_severity("Critical"), 75);
        assert_eq!(risk_points_for_severity("Informational"), 0);
        assert_eq!(risk_points_for_severity("Fatal"), 100);
        assert_eq!(risk_points_for_severity("Severe-ish"), 25);
        assert_eq!(risk_points_for_severity("constructor"), 25);
        assert_eq!(read_risk_points(None), None);
        assert_eq!(read_risk_points(Some(&Value::Null)), None);
        assert_eq!(read_risk_points(Some(&json!(""))), None);
        assert_eq!(read_risk_points(Some(&json!("not a number"))), None);
        assert_eq!(read_risk_points(Some(&json!("40"))), Some(40));
        assert_eq!(read_risk_points(Some(&json!(33.6))), Some(34));
        assert_eq!(read_risk_points(Some(&json!(-5))), Some(0));
        assert_eq!(read_risk_points(Some(&json!(250))), Some(100));
    }

    #[test]
    fn a_source_counts_until_it_has_said_nothing_for_a_week() {
        let last_seen = |at: DateTime<Utc>| contribution("rule:a", 50, at, at);
        assert!(is_in_window(&last_seen(ago(7 * DAY_IN_MS)), now()));
        assert!(!is_in_window(&last_seen(ago(7 * DAY_IN_MS + 1)), now()));
        let mut unreadable = last_seen(ago(HOUR_IN_MS));
        unreadable.last_seen_at = "not a date".to_string();
        assert!(!is_in_window(&unreadable, now()));
    }

    #[test]
    fn a_firing_handed_again_counts_once() -> Result<(), &'static str> {
        let firing = "run:1760432400000:each:0f3a5c7e9b1d2468";
        let named = |key: &str| Observation {
            firing_key: Some(key.to_string()),
            ..observation()
        };
        let once = add_observation(&[], &named(firing), now()).ok_or("the first firing counts")?;
        assert_eq!(once.first().map(|source| source.hits), Some(1));
        assert_eq!(
            once.first().and_then(|source| source.firing_keys.clone()),
            Some(vec![firing.to_string()])
        );
        // The very firing again, worth more this time: nothing changes.
        let again = Observation {
            points: 80,
            ..named(firing)
        };
        assert!(add_observation(&once, &again, now()).is_none());
        // Under a new name that names the old one: counted already.
        let renamed = Observation {
            former_firing_keys: vec![firing.to_string()],
            ..named("run:1:each:2222222222222222")
        };
        assert!(add_observation(&once, &renamed, now()).is_none());
        // A former name alone is no firing of its own: it counts.
        let unnamed = Observation {
            former_firing_keys: vec![firing.to_string()],
            ..observation()
        };
        let counted =
            add_observation(&once, &unnamed, now()).ok_or("a finding with no firing counts")?;
        assert_eq!(counted.first().map(|source| source.hits), Some(2));
        // A new firing counts, its name kept after the one before.
        let second =
            add_observation(&once, &named("run:2:each:a"), now()).ok_or("a new firing counts")?;
        assert_eq!(second.first().map(|source| source.hits), Some(2));
        assert_eq!(
            second.first().and_then(|source| source.firing_keys.clone()),
            Some(vec![firing.to_string(), "run:2:each:a".to_string()])
        );
        Ok(())
    }

    #[test]
    fn the_same_source_counts_once_at_the_most_it_added() -> Result<(), &'static str> {
        let first = add_observation(
            &[],
            &Observation {
                points: 25,
                severity: "Medium".to_string(),
                seen_at: ago(3 * DAY_IN_MS),
                mitre_techniques: vec!["T1110.001".to_string()],
                ..observation()
            },
            now(),
        )
        .ok_or("counted")?;
        let second = add_observation(
            &first,
            &Observation {
                points: 50,
                severity: "High".to_string(),
                seen_at: ago(HOUR_IN_MS),
                source_name: "Brute force (renamed)".to_string(),
                ..observation()
            },
            now(),
        )
        .ok_or("counted")?;
        let third = add_observation(
            &second,
            &Observation {
                points: 10,
                severity: "Low".to_string(),
                seen_at: ago(2 * DAY_IN_MS),
                ..observation()
            },
            now(),
        )
        .ok_or("counted")?;
        assert_eq!(third.len(), 1);
        let source = third.first().ok_or("kept")?;
        assert_eq!(source.source_name, "Brute force (renamed)");
        assert_eq!(
            (source.points, source.severity.as_str(), source.hits),
            (50, "High", 3)
        );
        assert_eq!(source.first_seen_at, iso(ago(3 * DAY_IN_MS)));
        // An earlier finding taken in late does not move it back.
        assert_eq!(source.last_seen_at, iso(ago(HOUR_IN_MS)));
        assert_eq!(source.mitre_tactics, vec!["TA0006".to_string()]);
        assert_eq!(
            source.mitre_techniques,
            vec!["T1110.001".to_string(), "T1110".to_string()]
        );

        // A source quiet for the whole week starts afresh, at what it adds now.
        let mut quiet = contribution(
            "rule:brute-force",
            75,
            ago(20 * DAY_IN_MS),
            ago(8 * DAY_IN_MS),
        );
        quiet.severity = "Critical".to_string();
        quiet.hits = 9;
        let fresh = add_observation(
            &[quiet],
            &Observation {
                points: 10,
                severity: "Low".to_string(),
                ..observation()
            },
            now(),
        )
        .ok_or("counted")?;
        let source = fresh.first().ok_or("kept")?;
        assert_eq!(fresh.len(), 1);
        assert_eq!(
            (source.points, source.severity.as_str(), source.hits),
            (10, "Low", 1)
        );
        assert_eq!(source.first_seen_at, iso(ago(HOUR_IN_MS)));
        Ok(())
    }

    #[test]
    fn a_score_adds_up_the_sources_that_count_weighed_by_how_much_the_entity_matters() {
        let mut a = contribution("rule:a", 50, ago(3 * DAY_IN_MS), ago(2 * DAY_IN_MS));
        a.mitre_tactics = vec!["TA0006".to_string()];
        let mut b = contribution("rule:b", 25, ago(5 * HOUR_IN_MS), ago(HOUR_IN_MS));
        b.mitre_tactics = vec!["TA0004".to_string(), "TA0006".to_string()];
        let quiet = contribution("rule:quiet", 75, ago(9 * DAY_IN_MS), ago(8 * DAY_IN_MS));
        let summary = compute(&[a, b, quiet], None, now());
        assert_eq!((summary.base_score, summary.score), (75, 75));
        assert_eq!(summary.contributors.len(), 2);
        assert_eq!(
            summary.mitre_tactics,
            vec!["TA0006".to_string(), "TA0004".to_string()]
        );
        assert_eq!(summary.first_risk_at, Some(ago(3 * DAY_IN_MS)));
        assert_eq!(summary.last_risk_at, Some(ago(HOUR_IN_MS)));
        // The score next falls when the first of them has been quiet a week.
        assert_eq!(
            summary.expires_at,
            Some(ago(2 * DAY_IN_MS) + Duration::days(ENTITY_RISK_WINDOW_IN_DAYS))
        );

        let both = [
            contribution("rule:a", 50, ago(2 * HOUR_IN_MS), ago(HOUR_IN_MS)),
            contribution("rule:b", 25, ago(2 * HOUR_IN_MS), ago(HOUR_IN_MS)),
        ];
        let score_for = |criticality: Option<&str>| compute(&both, criticality, now()).score;
        assert_eq!(score_for(None), 75);
        assert_eq!(score_for(Some("Low")), 38);
        assert_eq!(score_for(Some("High")), 113);
        assert_eq!(score_for(Some("Extreme")), 150);
        assert_eq!(weight_score(75, Some("Unheard of")), 75);
        assert!(is_criticality("High"));
        assert!(!is_criticality("Medium"));

        let gone = [contribution(
            "rule:a",
            50,
            ago(10 * DAY_IN_MS),
            ago(10 * DAY_IN_MS),
        )];
        let none = compute(&gone, None, now());
        assert_eq!((none.base_score, none.score), (0, 0));
        assert!(none.contributors.is_empty());
        assert_eq!(
            (none.first_risk_at, none.last_risk_at, none.expires_at),
            (None, None, None)
        );
    }

    #[test]
    fn levels_move_with_the_projects_threshold() {
        for (score, level) in [
            (0, "None"),
            (-3, "None"),
            (1, "Low"),
            (49, "Low"),
            (50, "Medium"),
            (99, "Medium"),
            (100, "High"),
            (199, "High"),
            (200, "Critical"),
            (5000, "Critical"),
        ] {
            assert_eq!(risk_level(score, 100), level, "{score}");
        }
        assert_eq!(risk_level(124, 250), "Low");
        assert_eq!(risk_level(125, 250), "Medium");
        assert_eq!(risk_level(250, 250), "High");
        assert_eq!(risk_level(500, 250), "Critical");
        assert_eq!(read_risk_case_threshold(None), 100);
        assert_eq!(read_risk_case_threshold(Some(&Value::Null)), 100);
        assert_eq!(read_risk_case_threshold(Some(&json!("abc"))), 100);
        assert_eq!(read_risk_case_threshold(Some(&json!("150"))), 150);
        assert_eq!(read_risk_case_threshold(Some(&json!(149.5))), 150);
        assert_eq!(read_risk_case_threshold(Some(&json!(1))), 10);
        assert_eq!(
            read_risk_case_threshold(Some(&json!(1_000_000_000))),
            10_000
        );
        assert_eq!(risk_detection_severity(100, 100), "High");
        assert_eq!(risk_detection_severity(199, 100), "High");
        assert_eq!(risk_detection_severity(200, 100), "Critical");
    }

    #[test]
    fn after_a_risk_case_only_the_sources_that_began_since_count() -> Result<(), &'static str> {
        let sources = [
            contribution("rule:a", 50, ago(4 * DAY_IN_MS), ago(HOUR_IN_MS)),
            contribution("rule:b", 50, ago(2 * DAY_IN_MS), ago(HOUR_IN_MS)),
            contribution("rule:c", 25, ago(2 * HOUR_IN_MS), ago(HOUR_IN_MS)),
        ];
        assert_eq!(risk_since_last_case(&sources, None, None, now()), 125);
        assert_eq!(
            risk_since_last_case(&sources, Some(ago(3 * DAY_IN_MS)), None, now()),
            75
        );
        assert_eq!(
            risk_since_last_case(&sources, Some(ago(HOUR_IN_MS)), None, now()),
            0
        );
        assert_eq!(
            risk_since_last_case(&sources, Some(ago(3 * DAY_IN_MS)), Some("Extreme"), now()),
            150
        );
        // A source that went quiet and came back counts afresh.
        let restarted = add_observation(
            &[contribution(
                "rule:a",
                100,
                ago(20 * DAY_IN_MS),
                ago(9 * DAY_IN_MS),
            )],
            &Observation {
                source_key: "rule:a".to_string(),
                points: 100,
                ..observation()
            },
            now(),
        )
        .ok_or("counted")?;
        assert_eq!(
            risk_since_last_case(&restarted, Some(ago(10 * DAY_IN_MS)), None, now()),
            100
        );
        assert!(!should_raise_risk_case(false, 100, 500));
        assert!(!should_raise_risk_case(true, 100, 99));
        assert!(should_raise_risk_case(true, 100, 100));
        assert!(!should_raise_risk_case(true, 250, 200));
        Ok(())
    }

    #[test]
    fn a_history_keeps_each_change_and_the_month_with_the_change_before_it() {
        let mut history = json!([]);
        for (score, at) in [
            (10, ago(50 * DAY_IN_MS)),
            (40, ago(40 * DAY_IN_MS)),
            (60, ago(29 * DAY_IN_MS)),
            (75, ago(2 * DAY_IN_MS)),
            (90, ago(3 * HOUR_IN_MS)),
            (125, now()),
        ] {
            history = update_history(Some(&history), score, at);
        }
        assert_eq!(
            history,
            json!([
                { "at": iso(ago(40 * DAY_IN_MS)), "score": 40 },
                { "at": iso(ago(29 * DAY_IN_MS)), "score": 60 },
                { "at": iso(ago(2 * DAY_IN_MS)), "score": 75 },
                { "at": iso(ago(3 * HOUR_IN_MS)), "score": 90 },
                { "at": iso(now()), "score": 125 },
            ])
        );

        // The same score again adds nothing; two changes in one quarter hour keep the last.
        let mut history = update_history(None, 50, ago(HOUR_IN_MS));
        history = update_history(Some(&history), 50, ago(30 * 60 * 1000));
        assert_eq!(
            history,
            json!([{ "at": iso(ago(HOUR_IN_MS)), "score": 50 }])
        );
        for (score, at) in [(80, "2026-10-14T11:45:00Z"), (95, "2026-10-14T11:59:59Z")] {
            let at = at.parse::<DateTime<Utc>>().unwrap_or_default();
            history = update_history(Some(&history), score, at);
        }
        history = update_history(Some(&history), 20, now());
        assert_eq!(
            history,
            json!([
                { "at": iso(ago(HOUR_IN_MS)), "score": 50 },
                { "at": "2026-10-14T11:59:59.000Z", "score": 95 },
                { "at": iso(now()), "score": 20 },
            ])
        );
    }

    #[test]
    fn the_most_specific_criticality_entry_names_an_entity() {
        let alice = ("User", "Alice@Corp.Example");
        let dc = ("Host", "DC-01.corp.example");
        let criticality_of = |entity: (&str, &str), rules: &[CriticalityRule]| {
            find_criticality_rule(entity, rules).map(|found| found.criticality.clone())
        };
        let written_out = [
            rule("alice@corp.example", None, "Extreme"),
            rule("dc-01.corp.example", Some("User"), "Low"),
        ];
        assert_eq!(
            criticality_of(alice, &written_out).as_deref(),
            Some("Extreme")
        );
        // The entry is for users; DC-01 is a host.
        assert_eq!(criticality_of(dc, &written_out), None);

        let mut patterns = vec![
            rule("*", None, "Low"),
            rule("dc-*", None, "High"),
            rule("dc-*.corp.example", None, "Extreme"),
            rule("*.corp.example", None, "Low"),
        ];
        assert_eq!(
            find_criticality_rule(dc, &patterns).map(|found| found.value.as_str()),
            Some("dc-*.corp.example")
        );
        patterns.push(rule("DC-01.CORP.EXAMPLE", None, "Low"));
        assert_eq!(criticality_of(dc, &patterns).as_deref(), Some("Low"));
        let web = ("Host", "web-01");
        // As much written out in each: the heavier one wins.
        assert_eq!(
            criticality_of(
                web,
                &[rule("web*", None, "Low"), rule("*-01", None, "High")]
            )
            .as_deref(),
            Some("High")
        );
        // More written out wins, however light.
        assert_eq!(
            criticality_of(
                web,
                &[rule("web-*", None, "Low"), rule("*-01", None, "Extreme")]
            )
            .as_deref(),
            Some("Low")
        );
        assert_eq!(
            criticality_of(
                alice,
                &[
                    rule("alice@corp.example", None, "Medium"),
                    rule("bob@*", None, "High")
                ]
            ),
            None
        );
        assert_eq!(criticality_of(alice, &[]), None);
    }
}
