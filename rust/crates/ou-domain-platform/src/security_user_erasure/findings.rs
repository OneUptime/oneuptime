//! Taking an erased person out of ClickHouse Detection Findings
//! (`SecurityUserErasureFindings.ts`, #11044, #11130, #11160, #11230, #11447).
//!
//! Reads OneUptime's own Detection Findings in `(time, _id)` order, matches observables against
//! erased names in the worker (never sending plaintext names to ClickHouse), and rewrites
//! observables, message, attributes, `ruleId`/`ruleName`/`severityName`/`severityId` (for threat
//! intel), and `eventUid` fingerprint in batched ClickHouse mutations.

use super::events::{push_on_cluster, SECURITY_EVENTS_LOCAL_TABLE, SECURITY_EVENTS_TABLE};
use super::progress::FindingsCursor;
use super::unnaming::{unname_group_value, ErasedName, GROUP_VALUE_PART_SEPARATOR};
use crate::security_signals::{
    detection_fingerprint, erased_indicator_id_of, get_finding_uid_places, ocsf_severity_id,
    DetectionFingerprintKind, DETECTION_FINDING_CLASS_NAME, DETECTION_FINGERPRINT_TEXT_SEPARATOR,
    DETECTION_GROUP_VALUE_ATTRIBUTE, DETECTION_SUMMARY_ATTRIBUTE, ERASED_THREAT_INTEL_SEVERITY,
    THREAT_CONFIDENCE_ATTRIBUTE, THREAT_FEED_NAME_ATTRIBUTE, THREAT_INDICATOR_ID_ATTRIBUTE,
    THREAT_INDICATOR_VALUE_ATTRIBUTE,
};
use ou_db_ch::{
    to_array_text, ChParamType, ClickHouseClient, ClickHouseError, QuerySettings, SettingValue,
    Statement,
};
use ou_security::log_parsers::scrubbed::{find_all_hash_tokens, USER_ERASED_ON_REQUEST};
use ou_workers::execution::JobDeadline;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::time::Instant;
use uuid::Uuid;

/// Findings per ClickHouse page (`ERASURE_FINDINGS_PAGE_SIZE`).
pub const ERASURE_FINDINGS_PAGE_SIZE: usize = 5000;
/// Findings per ClickHouse mutation (`MAX_FINDINGS_PER_MUTATION`).
pub const MAX_FINDINGS_PER_MUTATION: usize = 1000;
/// Cap on findings changed per run (`MAX_FINDINGS_UNNAMED_PER_RUN`).
pub const MAX_FINDINGS_UNNAMED_PER_RUN: usize = 50_000;
/// Flush interval for batched findings mutations (`FINDINGS_CHANGES_PER_FLUSH`).
pub const FINDINGS_CHANGES_PER_FLUSH: usize = 10 * MAX_FINDINGS_PER_MUTATION;
/// Time limit per run's findings scan (`ERASURE_FINDINGS_SCAN_TIME_LIMIT_MS`, 5 min).
pub const ERASURE_FINDINGS_SCAN_TIME_LIMIT_MS: u64 = 5 * 60 * 1000;
/// Vendor of OneUptime's own findings (`ERASURE_FINDINGS_VENDOR`).
pub const ERASURE_FINDINGS_VENDOR: &str = "OneUptime";
/// Attribute recording that an erasure updated a finding (`FINDING_USER_ERASED_ATTRIBUTE`).
pub const FINDING_USER_ERASED_ATTRIBUTE: &str = "oneuptime.finding_user_erased";

/// Attributes that repeat what a finding is about (`FINDING_NAMING_ATTRIBUTES`).
pub const FINDING_NAMING_ATTRIBUTES: [&str; 3] = [
    DETECTION_GROUP_VALUE_ATTRIBUTE,
    DETECTION_SUMMARY_ATTRIBUTE,
    THREAT_INDICATOR_VALUE_ATTRIBUTE,
];

/// RE2 boundary pattern before a value in a finding's message/attributes (`FINDING_VALUE_BEFORE`).
pub const FINDING_VALUE_BEFORE: &str = "(^| — | / |: |, )";
/// RE2 boundary pattern after a value in a finding's message/attributes (`FINDING_VALUE_AFTER`).
pub const FINDING_VALUE_AFTER: &str = "( \\(| / |, | and |\\)|$)";

const REGEXP_GROUP_BEFORE: &str = "\\1";
const REGEXP_GROUP_AFTER: &str = "\\2";
const BACKSLASH: &str = "\\";
const ESCAPED_BACKSLASH: &str = "\\\\";

/// Replacement for one observable in a finding (`FindingReplacement`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct FindingReplacement {
    /// 1-based position in `observables`.
    pub position: usize,
    /// Leading UTF-8 byte count kept from the observable.
    pub prefix_bytes: usize,
    /// Hash token (or space-joined tokens).
    pub token: String,
    /// Trailing UTF-8 byte count kept from the observable.
    pub suffix_bytes: usize,
}

/// New `eventUid` fingerprint and 1-based colon-part positions (`FindingUidChange`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct FindingUidChange {
    /// 1-based positions in `splitByChar(':', eventUid)`.
    pub positions: Vec<usize>,
    /// New 16-hex fingerprint.
    pub fingerprint: String,
}

/// Threat-intel indicator rewrite (`FindingIndicatorChange`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct FindingIndicatorChange {
    /// Erased indicator id (`[INDICATOR:<16hex>]`).
    pub id: String,
}

/// Planned rewrite for one Detection Finding (`FindingRewrite`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingRewrite {
    /// Finding `_id`.
    pub id: String,
    /// Finding timestamp in nanoseconds.
    pub time: String,
    /// Observable replacements.
    pub replacements: Vec<FindingReplacement>,
    /// `eventUid` fingerprint rewrite, if needed.
    pub uid: Option<FindingUidChange>,
    /// Threat-intel indicator rewrite, if needed.
    pub indicator: Option<FindingIndicatorChange>,
    /// Correlation group value rewritten, if any.
    pub group_value: Option<ErasedName>,
}

/// One Detection Finding row read from ClickHouse (`ErasureFindingRow`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ErasureFindingRow {
    /// `_id`.
    pub id: String,
    /// `toString(toUnixTimestamp64Nano(time))`.
    pub time: String,
    /// `observables`.
    pub observables: Vec<String>,
    /// `eventUid`.
    pub event_uid: String,
    /// `attributes['oneuptime.detection.group_value']`.
    pub group_value: String,
    /// `attributes['oneuptime.threat.indicator_value']`.
    pub indicator_value: String,
    /// `attributes['oneuptime.finding_user_erased'] != ''`.
    pub is_marked_erased: bool,
    /// `ruleId`.
    pub rule_id: String,
    /// `ruleName`.
    pub rule_name: String,
    /// `attributes['oneuptime.threat.indicator_id']`.
    pub indicator_id: String,
    /// `attributes['oneuptime.threat.feed_name']`.
    pub feed_name: String,
    /// `attributes['oneuptime.threat.confidence']`.
    pub confidence: String,
    /// `severityName`.
    pub severity_name: Option<String>,
}

/// Batched findings mutation (`FindingsMutation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingsMutation {
    /// Shared observable replacements.
    pub replacements: Vec<FindingReplacement>,
    /// Shared `eventUid` change.
    pub uid: Option<FindingUidChange>,
    /// Shared indicator change.
    pub indicator: Option<FindingIndicatorChange>,
    /// Finding `_id`s.
    pub ids: Vec<String>,
    /// Earliest finding time in nanoseconds.
    pub from_time: String,
    /// Latest finding time in nanoseconds.
    pub to_time: String,
}

/// Result of one findings scan turn (`FindingsScanStep`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingsScanStep {
    /// Last committed cursor.
    pub after: Option<FindingsCursor>,
    /// Whether the scan reached the last finding.
    pub is_at_end: bool,
    /// Total findings changed in this turn.
    pub changed: u64,
    /// Total findings un-named in this turn.
    pub unnamed: u64,
    /// Why the turn stopped early, if it did.
    pub stopped_by: Option<&'static str>,
}

/// Progress handed to `on_progress` after each flushed batch (`FindingsScanProgress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingsScanProgress {
    /// Committed cursor.
    pub after: Option<FindingsCursor>,
    /// Cumulative changed findings in this turn.
    pub changed: u64,
    /// Cumulative unnamed findings in this turn.
    pub unnamed: u64,
    /// Multi-valued correlation group values changed in this batch.
    pub correlation_values: Vec<ErasedName>,
}

/// `getFindingReplacement`: builds the ClickHouse prefix/token/suffix replacement for `name`.
pub fn get_finding_replacement(name: &ErasedName, position: usize) -> Option<FindingReplacement> {
    let tokens = find_all_hash_tokens(&name.hashed);
    if tokens.is_empty() {
        return None;
    }
    if tokens.len() == 1 {
        let token = &tokens[0];
        if let Some(at) = name.hashed.find(token.as_str()) {
            let prefix = &name.hashed[..at];
            let suffix = &name.hashed[at + token.len()..];
            if name.named.len() > prefix.len() + suffix.len()
                && name.named.starts_with(prefix)
                && name.named.ends_with(suffix)
            {
                return Some(FindingReplacement {
                    position,
                    prefix_bytes: prefix.len(),
                    token: token.clone(),
                    suffix_bytes: suffix.len(),
                });
            }
        }
    }
    let mut unique = Vec::new();
    let mut seen = HashSet::new();
    for tok in tokens {
        if seen.insert(tok.clone()) {
            unique.push(tok);
        }
    }
    Some(FindingReplacement {
        position,
        prefix_bytes: 0,
        token: unique.join(" "),
        suffix_bytes: 0,
    })
}

fn names_by_name(names: &[ErasedName]) -> HashMap<String, ErasedName> {
    let mut map = HashMap::new();
    for name in names {
        if !name.named.is_empty() && !name.hashed.is_empty() && name.named != name.hashed {
            map.insert(name.named.clone(), name.clone());
        }
    }
    map
}

fn holds_any_token(row: &ErasureFindingRow, value: &str, tokens: &[String]) -> bool {
    tokens.iter().any(|tok| {
        !tok.is_empty()
            && (value.contains(tok.as_str())
                || row.observables.iter().any(|obs| obs.contains(tok.as_str())))
    })
}

/// `getFindingIndicatorChange`.
pub fn get_finding_indicator_change(
    row: &ErasureFindingRow,
    erased_id: &str,
) -> Option<FindingIndicatorChange> {
    let needs_change = row.rule_id != erased_id
        || row.indicator_id != erased_id
        || row.rule_name != row.feed_name
        || !row.confidence.is_empty()
        || row
            .severity_name
            .as_deref()
            .is_some_and(|sev| sev != ERASED_THREAT_INTEL_SEVERITY);
    needs_change.then(|| FindingIndicatorChange {
        id: erased_id.to_string(),
    })
}

/// `planFindingRewrite`: plans observable, `eventUid`, and threat-intel rewrites for one finding.
pub fn plan_finding_rewrite(
    row: &ErasureFindingRow,
    names: &[ErasedName],
    encryption_secret: &str,
    project_id: Uuid,
    tokens: &[String],
) -> Option<FindingRewrite> {
    let by_name = names_by_name(names);
    let mut replacements = Vec::new();
    for (idx, observable) in row.observables.iter().enumerate() {
        if let Some(name) = by_name.get(observable) {
            if let Some(rep) = get_finding_replacement(name, idx + 1) {
                replacements.push(rep);
            }
        }
    }

    let places = get_finding_uid_places(Some(&row.event_uid));
    let is_threat_intel = match &places {
        Some(p) => p.source == DetectionFingerprintKind::ThreatIntel,
        None => !row.indicator_value.is_empty(),
    };
    let value = if is_threat_intel {
        row.indicator_value.as_str()
    } else {
        row.group_value.as_str()
    };
    let all_names: Vec<ErasedName> = by_name.values().cloned().collect();
    let unnamed_value = unname_group_value(value, &all_names);

    let is_naming = !replacements.is_empty();
    let is_stale = !is_naming && row.is_marked_erased && holds_any_token(row, value, tokens);
    let project_id_str = project_id.to_string();

    let mut uid = None;
    if let Some(places) = &places {
        if !unnamed_value.is_empty() && (is_naming || is_stale) {
            let fp = detection_fingerprint(
                encryption_secret,
                &project_id_str,
                places.source,
                &unnamed_value,
            );
            if fp != places.fingerprint {
                uid = Some(FindingUidChange {
                    positions: places.positions.clone(),
                    fingerprint: fp,
                });
            }
        }
    }

    let is_indicator_theirs = unnamed_value != value
        || (row.is_marked_erased
            && tokens
                .iter()
                .any(|tok| !tok.is_empty() && value.contains(tok.as_str())));
    let indicator = if is_threat_intel && !unnamed_value.is_empty() && is_indicator_theirs {
        let erased_id = erased_indicator_id_of(encryption_secret, &project_id_str, &unnamed_value);
        get_finding_indicator_change(row, &erased_id)
    } else {
        None
    };

    if !is_naming && uid.is_none() && indicator.is_none() {
        return None;
    }

    let group_value = if is_naming && !value.is_empty() && unnamed_value != value {
        Some(ErasedName {
            named: value.to_string(),
            hashed: unnamed_value,
        })
    } else {
        None
    };

    Some(FindingRewrite {
        id: row.id.clone(),
        time: row.time.clone(),
        replacements,
        uid,
        indicator,
        group_value,
    })
}

fn compare_nanos(a: &str, b: &str) -> std::cmp::Ordering {
    let left = a.parse::<i128>().unwrap_or(0);
    let right = b.parse::<i128>().unwrap_or(0);
    left.cmp(&right)
}

type ChangeKey = (
    Vec<FindingReplacement>,
    Option<FindingUidChange>,
    Option<FindingIndicatorChange>,
);

/// `batchFindingRewrites`: batches findings needing the same change into up to `max_per_mutation`.
pub fn batch_finding_rewrites(
    rewrites: &[FindingRewrite],
    max_per_mutation: usize,
) -> Vec<FindingsMutation> {
    let mut groups: BTreeMap<ChangeKey, BTreeMap<String, FindingRewrite>> = BTreeMap::new();
    for rewrite in rewrites {
        let key: ChangeKey = (
            rewrite.replacements.clone(),
            rewrite.uid.clone(),
            rewrite.indicator.clone(),
        );
        groups
            .entry(key)
            .or_default()
            .insert(rewrite.id.clone(), rewrite.clone());
    }

    let size = max_per_mutation.max(1);
    let mut mutations = Vec::new();
    for group in groups.into_values() {
        let mut ordered: Vec<FindingRewrite> = group.into_values().collect();
        ordered.sort_by(|a, b| compare_nanos(&a.time, &b.time).then_with(|| a.id.cmp(&b.id)));
        for chunk in ordered.chunks(size) {
            let Some(first) = chunk.first() else {
                continue;
            };
            let Some(last) = chunk.last() else {
                continue;
            };
            mutations.push(FindingsMutation {
                replacements: first.replacements.clone(),
                uid: first.uid.clone(),
                indicator: first.indicator.clone(),
                ids: chunk.iter().map(|r| r.id.clone()).collect(),
                from_time: first.time.clone(),
                to_time: last.time.clone(),
            });
        }
    }
    mutations
}

fn correlation_values_of(rewrites: &[FindingRewrite]) -> Vec<ErasedName> {
    let mut out = BTreeMap::new();
    for rewrite in rewrites {
        if let Some(gv) = &rewrite.group_value {
            if gv.named.contains(GROUP_VALUE_PART_SEPARATOR) {
                out.insert((gv.named.clone(), gv.hashed.clone()), gv.clone());
            }
        }
    }
    out.into_values().collect()
}

/// Builds one page query of OneUptime's own Detection Findings (`toFindingsPageStatement`).
pub fn to_findings_page_statement(
    database: &str,
    project_id: Uuid,
    after: Option<&FindingsCursor>,
    limit: usize,
) -> Statement {
    let mut stmt = Statement::from_sql(
        "SELECT _id AS findingId, toString(toUnixTimestamp64Nano(time)) AS findingTime, \
         observables, eventUid AS findingUid, attributes[",
    );
    stmt.push_param(
        ChParamType::String,
        DETECTION_GROUP_VALUE_ATTRIBUTE.to_string(),
    );
    stmt.push_sql("] AS findingGroupValue, attributes[");
    stmt.push_param(
        ChParamType::String,
        THREAT_INDICATOR_VALUE_ATTRIBUTE.to_string(),
    );
    stmt.push_sql("] AS findingIndicatorValue, attributes[");
    stmt.push_param(
        ChParamType::String,
        FINDING_USER_ERASED_ATTRIBUTE.to_string(),
    );
    stmt.push_sql(
        "] AS findingErased, ruleId AS findingRuleId, ruleName AS findingRuleName, attributes[",
    );
    stmt.push_param(
        ChParamType::String,
        THREAT_INDICATOR_ID_ATTRIBUTE.to_string(),
    );
    stmt.push_sql("] AS findingIndicatorId, attributes[");
    stmt.push_param(ChParamType::String, THREAT_FEED_NAME_ATTRIBUTE.to_string());
    stmt.push_sql("] AS findingFeedName, attributes[");
    stmt.push_param(ChParamType::String, THREAT_CONFIDENCE_ATTRIBUTE.to_string());
    stmt.push_sql("] AS findingConfidence, severityName AS findingSeverity FROM ");
    stmt.push_identifier(database);
    stmt.push_sql(".");
    stmt.push_identifier(SECURITY_EVENTS_TABLE);
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND className = ");
    stmt.push_param(
        ChParamType::String,
        DETECTION_FINDING_CLASS_NAME.to_string(),
    );
    stmt.push_sql(" AND vendorName = ");
    stmt.push_param(ChParamType::String, ERASURE_FINDINGS_VENDOR.to_string());

    if let Some(cursor) = after {
        stmt.push_sql(" AND time >= fromUnixTimestamp64Nano(");
        stmt.push_param(ChParamType::Int64, cursor.time.clone());
        stmt.push_sql(") AND (toUnixTimestamp64Nano(time), _id) > (");
        stmt.push_param(ChParamType::Int64, cursor.time.clone());
        stmt.push_sql(", ");
        stmt.push_param(ChParamType::String, cursor.id.clone());
        stmt.push_sql(")");
    }

    stmt.push_sql(" ORDER BY time, _id LIMIT ");
    stmt.push_param(ChParamType::UInt64, limit.max(1).to_string());
    stmt
}

fn text_of(row: &Value, key: &str) -> String {
    row.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// Reads one page of Detection Findings (`readFindingsPage`).
pub async fn read_findings_page(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    after: Option<&FindingsCursor>,
    limit: usize,
) -> Result<Vec<ErasureFindingRow>, ClickHouseError> {
    let stmt = to_findings_page_statement(clickhouse.database(), project_id, after, limit);
    let rows = clickhouse
        .query_statement_json_values(&stmt, &QuerySettings::default())
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        let observables = row
            .get("observables")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|v| v.as_str().unwrap_or("").to_string())
                    .collect()
            })
            .unwrap_or_default();
        out.push(ErasureFindingRow {
            id: text_of(row, "findingId"),
            time: text_of(row, "findingTime"),
            observables,
            event_uid: text_of(row, "findingUid"),
            group_value: text_of(row, "findingGroupValue"),
            indicator_value: text_of(row, "findingIndicatorValue"),
            is_marked_erased: !text_of(row, "findingErased").is_empty(),
            rule_id: text_of(row, "findingRuleId"),
            rule_name: text_of(row, "findingRuleName"),
            indicator_id: text_of(row, "findingIndicatorId"),
            feed_name: text_of(row, "findingFeedName"),
            confidence: text_of(row, "findingConfidence"),
            severity_name: row
                .get("findingSeverity")
                .and_then(Value::as_str)
                .map(ToString::to_string),
        });
    }
    Ok(out)
}

fn append_hashed(stmt: &mut Statement, observable: &str, replacement: &FindingReplacement) {
    stmt.push_sql("concat(left(");
    stmt.push_sql(observable);
    stmt.push_sql(", ");
    stmt.push_param(ChParamType::UInt64, replacement.prefix_bytes.to_string());
    stmt.push_sql("), ");
    stmt.push_param(ChParamType::String, replacement.token.clone());
    stmt.push_sql(", right(");
    stmt.push_sql(observable);
    stmt.push_sql(", ");
    stmt.push_param(ChParamType::UInt64, replacement.suffix_bytes.to_string());
    stmt.push_sql("))");
}

fn append_unnamed_text(
    stmt: &mut Statement,
    value_expr: &str,
    replacements: &[FindingReplacement],
) {
    let mut passes = Vec::with_capacity(replacements.len() * 2);
    for rep in replacements {
        passes.push(rep);
        passes.push(rep);
    }
    for _ in 0..passes.len() {
        stmt.push_sql("replaceRegexpAll(");
    }
    stmt.push_sql(value_expr);
    for rep in passes {
        let observable = format!("observables[{}]", rep.position);
        stmt.push_sql(", concat(");
        stmt.push_param(ChParamType::String, FINDING_VALUE_BEFORE.to_string());
        stmt.push_sql(&format!(", regexpQuoteMeta({observable}), "));
        stmt.push_param(ChParamType::String, FINDING_VALUE_AFTER.to_string());
        stmt.push_sql("), concat(");
        stmt.push_param(ChParamType::String, REGEXP_GROUP_BEFORE.to_string());
        stmt.push_sql(", replaceAll(");
        append_hashed(stmt, &observable, rep);
        stmt.push_sql(", ");
        stmt.push_param(ChParamType::String, BACKSLASH.to_string());
        stmt.push_sql(", ");
        stmt.push_param(ChParamType::String, ESCAPED_BACKSLASH.to_string());
        stmt.push_sql("), ");
        stmt.push_param(ChParamType::String, REGEXP_GROUP_AFTER.to_string());
        stmt.push_sql("))");
    }
}

fn append_unnamed_attributes(
    stmt: &mut Statement,
    replacements: &[FindingReplacement],
    indicator: Option<&FindingIndicatorChange>,
) {
    if indicator.is_some() {
        stmt.push_sql("mapFilter((keptKey, keptValue) -> keptKey != ");
        stmt.push_param(ChParamType::String, THREAT_CONFIDENCE_ATTRIBUTE.to_string());
        stmt.push_sql(", ");
    }
    stmt.push_sql("mapUpdate(");
    if !replacements.is_empty() {
        let naming_attrs: Vec<String> = FINDING_NAMING_ATTRIBUTES
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        stmt.push_sql("mapApply((attributeKey, attributeValue) -> (attributeKey, if(has(");
        stmt.push_param(ChParamType::ArrayString, to_array_text(&naming_attrs));
        stmt.push_sql(", attributeKey), ");
        append_unnamed_text(stmt, "attributeValue", replacements);
        stmt.push_sql(", attributeValue)), attributes)");
    } else {
        stmt.push_sql("attributes");
    }
    stmt.push_sql(", map(");
    stmt.push_param(
        ChParamType::String,
        FINDING_USER_ERASED_ATTRIBUTE.to_string(),
    );
    stmt.push_sql(", ");
    stmt.push_param(ChParamType::String, USER_ERASED_ON_REQUEST.to_string());
    if let Some(ind) = indicator {
        stmt.push_sql(", ");
        stmt.push_param(
            ChParamType::String,
            THREAT_INDICATOR_ID_ATTRIBUTE.to_string(),
        );
        stmt.push_sql(", ");
        stmt.push_param(ChParamType::String, ind.id.clone());
    }
    stmt.push_sql("))");
    if indicator.is_some() {
        stmt.push_sql(")");
    }
}

fn append_rewritten_uid(stmt: &mut Statement, uid: &FindingUidChange) {
    stmt.push_sql("arrayStringConcat(arrayMap((uidPart, uidPosition) -> if(uidPosition IN (");
    for (idx, pos) in uid.positions.iter().enumerate() {
        if idx > 0 {
            stmt.push_sql(", ");
        }
        stmt.push_param(ChParamType::UInt64, pos.to_string());
    }
    stmt.push_sql("), ");
    stmt.push_param(ChParamType::String, uid.fingerprint.clone());
    stmt.push_sql(", uidPart), splitByChar(");
    stmt.push_param(
        ChParamType::String,
        DETECTION_FINGERPRINT_TEXT_SEPARATOR.to_string(),
    );
    stmt.push_sql(", eventUid), arrayEnumerate(splitByChar(");
    stmt.push_param(
        ChParamType::String,
        DETECTION_FINGERPRINT_TEXT_SEPARATOR.to_string(),
    );
    stmt.push_sql(", eventUid))), ");
    stmt.push_param(
        ChParamType::String,
        DETECTION_FINGERPRINT_TEXT_SEPARATOR.to_string(),
    );
    stmt.push_sql(")");
}

/// Builds the ClickHouse `ALTER TABLE ... UPDATE` mutation for a batch of findings
/// (`toUnnameFindingsStatement`).
pub fn to_unname_findings_statement(
    database: &str,
    cluster: &str,
    project_id: Uuid,
    mutation: &FindingsMutation,
) -> Statement {
    let mut stmt = Statement::from_sql("ALTER TABLE ");
    stmt.push_identifier(database);
    stmt.push_sql(".");
    stmt.push_identifier(SECURITY_EVENTS_LOCAL_TABLE);
    push_on_cluster(&mut stmt, cluster);
    stmt.push_sql(" UPDATE ");

    let mut need_comma = false;
    if !mutation.replacements.is_empty() {
        stmt.push_sql("observables = arrayMap((observable, observablePosition) -> multiIf(");
        for rep in &mutation.replacements {
            stmt.push_sql("observablePosition = ");
            stmt.push_param(ChParamType::UInt64, rep.position.to_string());
            stmt.push_sql(", ");
            append_hashed(&mut stmt, "observable", rep);
            stmt.push_sql(", ");
        }
        stmt.push_sql("observable), observables, arrayEnumerate(observables)), message = ");
        append_unnamed_text(&mut stmt, "message", &mutation.replacements);
        need_comma = true;
    }

    if !mutation.replacements.is_empty() || mutation.indicator.is_some() {
        if need_comma {
            stmt.push_sql(", ");
        }
        stmt.push_sql("attributes = ");
        append_unnamed_attributes(
            &mut stmt,
            &mutation.replacements,
            mutation.indicator.as_ref(),
        );
        stmt.push_sql(", attributeKeys = mapKeys(");
        append_unnamed_attributes(
            &mut stmt,
            &mutation.replacements,
            mutation.indicator.as_ref(),
        );
        stmt.push_sql(")");
        need_comma = true;
    }

    if let Some(ind) = &mutation.indicator {
        if need_comma {
            stmt.push_sql(", ");
        }
        let sev_id = ocsf_severity_id(ERASED_THREAT_INTEL_SEVERITY).unwrap_or(3);
        stmt.push_sql("ruleId = ");
        stmt.push_param(ChParamType::String, ind.id.clone());
        stmt.push_sql(", ruleName = attributes[");
        stmt.push_param(ChParamType::String, THREAT_FEED_NAME_ATTRIBUTE.to_string());
        stmt.push_sql("], severityName = ");
        stmt.push_param(
            ChParamType::String,
            ERASED_THREAT_INTEL_SEVERITY.to_string(),
        );
        stmt.push_sql(", severityId = ");
        stmt.push_param(ChParamType::Int32, sev_id.to_string());
        need_comma = true;
    }

    if let Some(uid) = &mutation.uid {
        if need_comma {
            stmt.push_sql(", ");
        }
        stmt.push_sql("eventUid = ");
        append_rewritten_uid(&mut stmt, uid);
    }

    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND className = ");
    stmt.push_param(
        ChParamType::String,
        DETECTION_FINDING_CLASS_NAME.to_string(),
    );
    stmt.push_sql(" AND vendorName = ");
    stmt.push_param(ChParamType::String, ERASURE_FINDINGS_VENDOR.to_string());
    stmt.push_sql(" AND time >= fromUnixTimestamp64Nano(");
    stmt.push_param(ChParamType::Int64, mutation.from_time.clone());
    stmt.push_sql(") AND time <= fromUnixTimestamp64Nano(");
    stmt.push_param(ChParamType::Int64, mutation.to_time.clone());
    stmt.push_sql(") AND _id IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(&mutation.ids));
    stmt
}

/// Queues (or runs sync) mutations for `rewrites`, returning how many findings were updated.
pub async fn unname_findings(
    clickhouse: &ClickHouseClient,
    cluster: &str,
    project_id: Uuid,
    rewrites: &[FindingRewrite],
    sync_mutations: bool,
) -> Result<u64, ClickHouseError> {
    let mut settings = QuerySettings::default();
    if sync_mutations {
        settings
            .additional_settings
            .insert("mutations_sync".to_string(), SettingValue::Int(1));
    }

    let mut changed = 0u64;
    for mutation in batch_finding_rewrites(rewrites, MAX_FINDINGS_PER_MUTATION) {
        if mutation.replacements.is_empty()
            && mutation.uid.is_none()
            && mutation.indicator.is_none()
        {
            continue;
        }
        let stmt =
            to_unname_findings_statement(clickhouse.database(), cluster, project_id, &mutation);
        clickhouse.execute_statement(&stmt, &settings).await?;
        changed = changed.saturating_add(mutation.ids.len() as u64);
    }
    Ok(changed)
}

/// Resumable scan over all Detection Findings of `project_id` (`scanFindings`).
#[allow(clippy::too_many_arguments)]
pub async fn scan_findings<F1, Fut1, F2, Fut2>(
    clickhouse: &ClickHouseClient,
    cluster: &str,
    encryption_secret: &str,
    project_id: Uuid,
    names: &[ErasedName],
    tokens: &[String],
    after: Option<FindingsCursor>,
    deadline: &JobDeadline,
    sync_mutations: bool,
    mut on_changes_found: F1,
    mut on_progress: F2,
) -> Result<FindingsScanStep, String>
where
    F1: FnMut(Vec<ErasedName>) -> Fut1,
    Fut1: Future<Output = Result<(), String>>,
    F2: FnMut(FindingsScanProgress) -> Fut2,
    Fut2: Future<Output = Result<(), String>>,
{
    let names: Vec<ErasedName> = names_by_name(names).into_values().collect();
    if names.is_empty() {
        return Ok(FindingsScanStep {
            after,
            is_at_end: true,
            changed: 0,
            unnamed: 0,
            stopped_by: None,
        });
    }

    let started = Instant::now();
    let mut read = after;
    let mut pending: Vec<FindingRewrite> = Vec::new();
    let mut changed = 0u64;
    let mut unnamed = 0u64;

    let flush_batch = |batch: Vec<FindingRewrite>,
                       read_cursor: Option<FindingsCursor>,
                       changed: u64,
                       unnamed: u64| {
        let corr = correlation_values_of(&batch);
        (batch, corr, read_cursor, changed, unnamed)
    };

    loop {
        if deadline.has_passed() {
            let (batch, corr, cursor, ch, un) = flush_batch(pending, read, changed, unnamed);
            if !corr.is_empty() {
                on_changes_found(corr.clone()).await?;
            }
            if !batch.is_empty() {
                unname_findings(clickhouse, cluster, project_id, &batch, sync_mutations)
                    .await
                    .map_err(|e| format!("Failed to unname findings: {e}"))?;
            }
            let committed = cursor;
            on_progress(FindingsScanProgress {
                after: committed.clone(),
                changed: ch,
                unnamed: un,
                correlation_values: corr,
            })
            .await?;
            return Ok(FindingsScanStep {
                after: committed,
                is_at_end: false,
                changed: ch,
                unnamed: un,
                stopped_by: Some("deadline"),
            });
        }

        if started.elapsed().as_millis() > u128::from(ERASURE_FINDINGS_SCAN_TIME_LIMIT_MS) {
            let (batch, corr, cursor, ch, un) = flush_batch(pending, read, changed, unnamed);
            if !corr.is_empty() {
                on_changes_found(corr.clone()).await?;
            }
            if !batch.is_empty() {
                unname_findings(clickhouse, cluster, project_id, &batch, sync_mutations)
                    .await
                    .map_err(|e| format!("Failed to unname findings: {e}"))?;
            }
            let committed = cursor;
            on_progress(FindingsScanProgress {
                after: committed.clone(),
                changed: ch,
                unnamed: un,
                correlation_values: corr,
            })
            .await?;
            return Ok(FindingsScanStep {
                after: committed,
                is_at_end: false,
                changed: ch,
                unnamed: un,
                stopped_by: Some("time"),
            });
        }

        let rows = read_findings_page(
            clickhouse,
            project_id,
            read.as_ref(),
            ERASURE_FINDINGS_PAGE_SIZE,
        )
        .await
        .map_err(|e| format!("Failed to read findings page: {e}"))?;

        for row in &rows {
            let rewrite = if row.id.is_empty() {
                None
            } else {
                plan_finding_rewrite(row, &names, encryption_secret, project_id, tokens)
            };
            read = Some(FindingsCursor {
                time: row.time.clone(),
                id: row.id.clone(),
            });

            if let Some(rewrite) = rewrite {
                let is_unnamed = !rewrite.replacements.is_empty();
                pending.push(rewrite);
                changed = changed.saturating_add(1);
                if is_unnamed {
                    unnamed = unnamed.saturating_add(1);
                }
                if changed as usize >= MAX_FINDINGS_UNNAMED_PER_RUN {
                    let (batch, corr, cursor, ch, un) =
                        flush_batch(pending, read, changed, unnamed);
                    if !corr.is_empty() {
                        on_changes_found(corr.clone()).await?;
                    }
                    if !batch.is_empty() {
                        unname_findings(clickhouse, cluster, project_id, &batch, sync_mutations)
                            .await
                            .map_err(|e| format!("Failed to unname findings: {e}"))?;
                    }
                    let committed = cursor;
                    on_progress(FindingsScanProgress {
                        after: committed.clone(),
                        changed: ch,
                        unnamed: un,
                        correlation_values: corr,
                    })
                    .await?;
                    return Ok(FindingsScanStep {
                        after: committed,
                        is_at_end: false,
                        changed: ch,
                        unnamed: un,
                        stopped_by: Some("cap"),
                    });
                }
            }
        }

        if rows.len() < ERASURE_FINDINGS_PAGE_SIZE {
            let (batch, corr, cursor, ch, un) = flush_batch(pending, read, changed, unnamed);
            if !corr.is_empty() {
                on_changes_found(corr.clone()).await?;
            }
            if !batch.is_empty() {
                unname_findings(clickhouse, cluster, project_id, &batch, sync_mutations)
                    .await
                    .map_err(|e| format!("Failed to unname findings: {e}"))?;
            }
            let committed = cursor;
            on_progress(FindingsScanProgress {
                after: committed.clone(),
                changed: ch,
                unnamed: un,
                correlation_values: corr,
            })
            .await?;
            return Ok(FindingsScanStep {
                after: committed,
                is_at_end: true,
                changed: ch,
                unnamed: un,
                stopped_by: None,
            });
        }

        if pending.len() >= FINDINGS_CHANGES_PER_FLUSH {
            let batch = std::mem::take(&mut pending);
            let corr = correlation_values_of(&batch);
            if !corr.is_empty() {
                on_changes_found(corr.clone()).await?;
            }
            if !batch.is_empty() {
                unname_findings(clickhouse, cluster, project_id, &batch, sync_mutations)
                    .await
                    .map_err(|e| format!("Failed to unname findings: {e}"))?;
            }
            on_progress(FindingsScanProgress {
                after: read.clone(),
                changed,
                unnamed,
                correlation_values: corr,
            })
            .await?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finding_replacement_keeps_prefix_and_suffix_byte_lengths() {
        let name = ErasedName {
            named: "auth0|alice@example.com".to_string(),
            hashed: "auth0|[HASHED:0123456789abcdef]".to_string(),
        };
        let rep = get_finding_replacement(&name, 2);
        assert_eq!(
            rep,
            Some(FindingReplacement {
                position: 2,
                prefix_bytes: 6,
                token: "[HASHED:0123456789abcdef]".to_string(),
                suffix_bytes: 0,
            })
        );
    }

    #[test]
    fn plan_finding_rewrite_handles_threat_intel_indicator_and_uid() {
        let project_id = Uuid::nil();
        let secret = "test-secret";
        let name = ErasedName {
            named: "alice@example.com".to_string(),
            hashed: "[HASHED:0123456789abcdef]".to_string(),
        };
        let old_fp = detection_fingerprint(
            secret,
            &project_id.to_string(),
            DetectionFingerprintKind::ThreatIntel,
            &name.named,
        );
        let row = ErasureFindingRow {
            id: "finding-1".to_string(),
            time: "1700000000000000000".to_string(),
            observables: vec![name.named.clone()],
            event_uid: format!(
                "threat-intel:feed1:threat-intel:feed1:{old_fp}:1700000000000000000"
            ),
            indicator_value: name.named.clone(),
            rule_id: "indicator--1234".to_string(),
            rule_name: "Bad Email".to_string(),
            indicator_id: "indicator--1234".to_string(),
            feed_name: "Corp Feed".to_string(),
            confidence: "85".to_string(),
            severity_name: Some("High".to_string()),
            ..ErasureFindingRow::default()
        };
        let planned = plan_finding_rewrite(
            &row,
            std::slice::from_ref(&name),
            secret,
            project_id,
            std::slice::from_ref(&name.hashed),
        );
        assert!(planned.is_some());
        if let Some(planned) = planned {
            assert_eq!(planned.replacements.len(), 1);
            let new_fp = detection_fingerprint(
                secret,
                &project_id.to_string(),
                DetectionFingerprintKind::ThreatIntel,
                &name.hashed,
            );
            assert_eq!(
                planned.uid.as_ref().map(|u| u.fingerprint.as_str()),
                Some(new_fp.as_str())
            );
            assert_eq!(
                planned.indicator.as_ref().map(|i| i.id.as_str()),
                Some(format!("[INDICATOR:{new_fp}]").as_str())
            );
        }
    }

    #[test]
    fn finding_replacement_and_batching_handle_multi_token_no_token_and_stale_erased_rows() {
        assert!(get_finding_replacement(
            &ErasedName {
                named: "alice".to_string(),
                hashed: "no-token-here".to_string(),
            },
            1,
        )
        .is_none());

        let multi = get_finding_replacement(
            &ErasedName {
                named: "alice / bob".to_string(),
                hashed: "[HASHED:0123456789abcdef] / [HASHED:fedcba9876543210]".to_string(),
            },
            1,
        );
        assert_eq!(
            multi
                .as_ref()
                .map(|r| (r.prefix_bytes, r.suffix_bytes, r.token.as_str())),
            Some((0, 0, "[HASHED:0123456789abcdef] [HASHED:fedcba9876543210]"))
        );

        // Stale finding already marked erased but carrying old fingerprint + threat intel without eventUid
        let pid = Uuid::nil();
        let secret = "s";
        let tok = "[HASHED:0123456789abcdef]".to_string();
        let row = ErasureFindingRow {
            id: "f-stale".to_string(),
            time: "300".to_string(),
            observables: vec![tok.clone()],
            event_uid: String::new(),
            indicator_value: tok.clone(),
            is_marked_erased: true,
            rule_id: "old".to_string(),
            rule_name: "Old".to_string(),
            indicator_id: "old".to_string(),
            feed_name: "Feed".to_string(),
            confidence: "90".to_string(),
            severity_name: Some("High".to_string()),
            ..ErasureFindingRow::default()
        };
        let planned = plan_finding_rewrite(&row, &[], secret, pid, std::slice::from_ref(&tok));
        assert!(planned.is_some());
        if let Some(p1) = planned {
            let mut p2 = p1.clone();
            p2.id = "f-early".to_string();
            p2.time = "100".to_string();
            let batches = batch_finding_rewrites(&[p1, p2], 1);
            assert_eq!(batches.len(), 2);
            assert_eq!(batches[0].from_time, "100");
            assert_eq!(batches[1].from_time, "300");
        }
    }
}
