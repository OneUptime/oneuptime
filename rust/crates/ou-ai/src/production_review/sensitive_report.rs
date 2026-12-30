//! What a production review's Sensitive data section says (Node's
//! `Types/CodeRepository/ProductionReviewSensitiveData`): a leak of sensitive data caught in a
//! pull request before it merges - what its code writes to telemetry, does to a store, or adds a
//! column for - and the few rules the server, the comment and the Dashboard apply to it. The
//! keys are Node's, so a section Node stored reads the same.

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What a point is about (`SensitiveDataLeakKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SensitiveDataLeakKind {
    /// Code that writes data to telemetry.
    Telemetry,
    /// Infrastructure code that creates or changes a store.
    Infrastructure,
    /// A migration or a model that adds a column.
    Migration,
}

impl SensitiveDataLeakKind {
    /// The value a point keeps.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Telemetry => "Telemetry",
            Self::Infrastructure => "Infrastructure",
            Self::Migration => "Migration",
        }
    }
}

/// Where telemetry code writes a value (`SensitiveDataSink`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SensitiveDataSink {
    Log,
    /// A span's or an event's attribute, or a tag on a span.
    Span,
    /// A metric's label or attribute.
    Metric,
    /// A prompt sent to an AI provider.
    AiPrompt,
    /// The message an error is made with, and what an error tracker is handed with it.
    Exception,
    /// A recorded session's identity, and the tags OneUptime's RUM SDK is handed.
    Session,
}

impl SensitiveDataSink {
    /// The value a point keeps.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Log => "Log",
            Self::Span => "Span",
            Self::Metric => "Metric",
            Self::AiPrompt => "AiPrompt",
            Self::Exception => "Exception",
            Self::Session => "Session",
        }
    }
}

/// What a new column of a migration or a model is (`SensitiveDataColumn`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SensitiveDataColumn {
    /// Its name says it holds personal data, or a type of the project's own.
    PersonalData,
    /// A password, with nothing in its name or the change that says it is hashed.
    PlaintextPassword,
    CardNumber,
    /// A card's security code (CVV, CVC), which may never be stored.
    CardSecurityCode,
}

impl SensitiveDataColumn {
    /// The value a point keeps.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PersonalData => "PersonalData",
            Self::PlaintextPassword => "PlaintextPassword",
            Self::CardNumber => "CardNumber",
            Self::CardSecurityCode => "CardSecurityCode",
        }
    }
}

/// The Data Security checks a point is the early form of: ids of the check catalog, stored on
/// points and caught leaks, so never renamed.
pub const SENSITIVE_DATA_IN_TELEMETRY_CHECK_ID: &str = "sensitive-data-in-telemetry";
pub const SECRETS_IN_TELEMETRY_CHECK_ID: &str = "secrets-in-telemetry";
pub const SENSITIVE_DATA_TO_AI_CHECK_ID: &str = "sensitive-data-to-ai";
pub const NEW_PERSONAL_DATA_COLUMN_CHECK_ID: &str = "new-personal-data-column";
pub const PLAINTEXT_PASSWORDS_CHECK_ID: &str = "plaintext-passwords";
pub const CARD_NUMBERS_READABLE_CHECK_ID: &str = "card-numbers-readable";
pub const CARD_SECURITY_CODES_STORED_CHECK_ID: &str = "card-security-codes-stored";

/// The infrastructure checks a file can show, each a rule of its own
/// (`INFRASTRUCTURE_LEAK_CHECK_IDS`).
#[cfg(any(test, feature = "testkit"))]
pub const INFRASTRUCTURE_LEAK_CHECK_IDS: &[&str] = &[
    "public-read",
    "public-write",
    "public-access-not-blocked",
    "internet-reachable",
    "open-to-all-addresses",
    "snapshot-public",
    "snapshot-shared-externally",
    "not-encrypted-at-rest",
    "encryption-in-transit-not-enforced",
    "weak-tls",
    "no-backups",
    "no-point-in-time-recovery",
    "deletion-protection-off",
    "deleted-data-not-recoverable",
    "access-not-logged",
    "shared-key-access",
    "object-acls-enabled",
];

/// The checks that make a store readable by anyone (`PUBLIC_STORE_CHECK_IDS`).
pub const PUBLIC_STORE_CHECK_IDS: &[&str] = &["public-read", "public-write", "snapshot-public"];

/// The checks a store marked Public By Design passes (`PUBLIC_BY_DESIGN_CHECK_IDS`): never for
/// being written by anyone.
pub const PUBLIC_BY_DESIGN_CHECK_IDS: &[&str] = &["public-read", "public-access-not-blocked"];

/// Written on a line, or in a comment of its own on the line above it, it says the line is no
/// leak (`NOT_SENSITIVE_MARKER`). Matched in lower case.
pub const NOT_SENSITIVE_MARKER: &str = "oneuptime:not-sensitive";

/// The exposures a store's point names: those that let someone outside the project's own
/// accounts reach it (`EXPOSURES_A_COLUMN_INHERITS`, `DataStoreExposure`'s values).
pub const EXPOSURES_A_COLUMN_INHERITS: &[&str] =
    &["Public", "Other accounts", "Internet reachable"];

/// The limits of the Sensitive data section (`SENSITIVE_DATA_LIMITS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SensitiveDataLimits {
    /// The points a review keeps, the most important first.
    pub max_points: usize,
    /// The points the comment lists; the rest are in OneUptime.
    pub max_points_in_comment: usize,
    /// The candidates OneUptime AI reads at once.
    pub max_candidates_for_ai: usize,
    /// The points of one file.
    pub max_points_per_file: usize,
    /// The longest text of each kind a point holds.
    pub max_subject_length: usize,
    pub max_text_length: usize,
    pub max_fix_length: usize,
    pub max_suggestion_lines: usize,
    pub max_suggestion_line_length: usize,
    /// A line longer than this is read only this far.
    pub max_line_read: usize,
    /// How far back a location of production counts as having held the data.
    pub held_before_days: i64,
    /// The caught leaks one pull request's review remembers.
    pub max_caught_leaks_per_pull_request: usize,
}

/// `SENSITIVE_DATA_LIMITS`.
pub const SENSITIVE_DATA_LIMITS: SensitiveDataLimits = SensitiveDataLimits {
    max_points: 10,
    max_points_in_comment: 5,
    max_candidates_for_ai: 12,
    max_points_per_file: 4,
    max_subject_length: 120,
    max_text_length: 400,
    max_fix_length: 300,
    max_suggestion_lines: 6,
    max_suggestion_line_length: 300,
    max_line_read: 1000,
    held_before_days: 7,
    max_caught_leaks_per_pull_request: 50,
};

/// The change a point suggests to its lines (`ProductionReviewLeakSuggestionJSON`): the lines as
/// the pull request has them, and as they would be. An empty replacement removes the lines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewLeakSuggestionJson {
    #[serde(default)]
    pub start_line: u64,
    #[serde(default)]
    pub end_line: u64,
    #[serde(default)]
    pub original: Vec<String>,
    #[serde(default)]
    pub replacement: Vec<String>,
    #[serde(default)]
    pub is_by_ai: bool,
}

/// A place of production's telemetry that held the same data lately
/// (`ProductionReviewLeakHeldBeforeJSON`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewLeakHeldBeforeJson {
    #[serde(default)]
    pub service_id: String,
    #[serde(default)]
    pub service_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_kind: Option<String>,
    /// The telemetry store's kind: Logs, Traces, Metrics, AI Conversations.
    #[serde(default)]
    pub store_kind: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub data_type_name: String,
    #[serde(default)]
    pub last_seen_at: String,
}

/// The project's store a point's resource is, or a migration's table is in
/// (`ProductionReviewLeakStoreJSON`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewLeakStoreJson {
    #[serde(default)]
    pub data_store_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub sensitivity: String,
    #[serde(default)]
    pub data_type_names: Vec<String>,
    /// Who outside the project's own accounts can reach it (`DataStoreExposure`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exposure: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_not_encrypted_at_rest: Option<bool>,
}

/// A column of a migration's table found holding the same kind of data
/// (`ProductionReviewLeakTableColumnJSON`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewLeakTableColumnJson {
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub data_type_name: String,
    #[serde(default)]
    pub last_seen_at: String,
}

/// A migration's table, as Data Security knows it (`ProductionReviewLeakTableJSON`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewLeakTableJson {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub data_type_names: Vec<String>,
    #[serde(default)]
    pub same_data: Vec<ProductionReviewLeakTableColumnJson>,
    #[serde(default)]
    pub other_store_count: u64,
}

/// What production knows about a point (`ProductionReviewLeakProductionJSON`): never in a
/// public repository's comment, and read in OneUptime only by those who may read Data
/// Security's findings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewLeakProductionJson {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_before: Option<Vec<ProductionReviewLeakHeldBeforeJson>>,
    /// A scrub rule already masks it at ingest: its name, or empty when it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub masked_at_ingest_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store: Option<ProductionReviewLeakStoreJson>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table: Option<ProductionReviewLeakTableJson>,
}

/// One point of the Sensitive data section (`ProductionReviewLeakJSON`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewLeakJson {
    /// The point's own key: the same leak keeps it across pushes.
    #[serde(default)]
    pub key: String,
    /// `Telemetry`, `Infrastructure` or `Migration` (`SensitiveDataLeakKind`).
    #[serde(default)]
    pub kind: String,
    /// The Data Security check that would find it after it merged.
    #[serde(default)]
    pub check_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sink: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub line: u64,
    #[serde(default)]
    pub subject: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "where")]
    pub where_: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_whole_object: Option<bool>,
    #[serde(default)]
    pub data_type_ids: Vec<String>,
    #[serde(default)]
    pub data_type_names: Vec<String>,
    #[serde(default)]
    pub sensitivity: String,
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub is_blocking: bool,
    #[serde(default)]
    pub fails_check: bool,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub fix: String,
    #[serde(default)]
    pub is_ai_worded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<ProductionReviewLeakSuggestionJson>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub production: Option<ProductionReviewLeakProductionJson>,
}

/// Why the section has no AI read (`SensitiveDataAiNoteCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SensitiveDataAiNoteCode {
    AiOff,
    DailyLimit,
    Failed,
}

/// The Sensitive data section of a review (`ProductionReviewSensitiveDataJSON`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewSensitiveDataJson {
    #[serde(default)]
    pub points: Vec<ProductionReviewLeakJson>,
    /// Points the rules found past [`SensitiveDataLimits::max_points`].
    #[serde(default)]
    pub more_count: u64,
    /// Points OneUptime AI read as no leak, and left out.
    #[serde(default)]
    pub dropped_count: u64,
    /// The repository's check fails on a blocking point.
    #[serde(default)]
    pub is_fail_on: bool,
    /// OneUptime AI read the points.
    #[serde(default)]
    pub is_ai_read: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_note: Option<SensitiveDataAiNoteCode>,
}

/// The points of a section, or none (`getPoints`).
pub fn points(section: Option<&ProductionReviewSensitiveDataJson>) -> &[ProductionReviewLeakJson] {
    section.map_or(&[], |section| section.points.as_slice())
}

/// The points a review's check failed on (`getFailingPoints`).
pub fn failing_points(
    section: Option<&ProductionReviewSensitiveDataJson>,
) -> Vec<&ProductionReviewLeakJson> {
    points(section)
        .iter()
        .filter(|point| point.fails_check)
        .collect()
}

/// Whether the review's check fails: a point failed it (`failsCheck`).
pub fn fails_check(section: Option<&ProductionReviewSensitiveDataJson>) -> bool {
    points(section).iter().any(|point| point.fails_check)
}

/// `mergeCaughtLeaks`: the caught leaks a pull request's review remembers after a review that
/// posted `posted` at `now` - each leak once, when it was first posted; one no longer posted
/// marked fixed then, one posted again open again; the newest kept past the limit.
pub fn merge_caught_leaks(
    previous: Option<&Value>,
    posted: &[ProductionReviewLeakJson],
    now: DateTime<Utc>,
) -> Value {
    let at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let posted_keys: std::collections::HashSet<&str> =
        posted.iter().map(|point| point.key.as_str()).collect();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut merged: Vec<Value> = Vec::new();
    for leak in previous.and_then(Value::as_array).into_iter().flatten() {
        let Some(key) = leak
            .get("key")
            .and_then(Value::as_str)
            .filter(|key| !key.is_empty())
        else {
            continue;
        };
        if !leak.is_object() || !seen.insert(key.to_string()) {
            continue;
        }
        let mut kept = leak.clone();
        if let Some(fields) = kept.as_object_mut() {
            if posted_keys.contains(key) {
                // Posted again: open again, whenever it was fixed.
                fields.remove("fixedAt");
            } else if !fields
                .get("fixedAt")
                .and_then(Value::as_str)
                .is_some_and(|fixed| !fixed.is_empty())
            {
                fields.insert("fixedAt".to_string(), Value::String(at.clone()));
            }
        }
        merged.push(kept);
    }
    for point in posted {
        if !seen.insert(point.key.clone()) {
            continue;
        }
        merged.push(serde_json::json!({
            "key": point.key,
            "kind": point.kind,
            "checkId": point.check_id,
            "isBlocking": point.is_blocking,
            "at": at,
        }));
    }
    let skip = merged
        .len()
        .saturating_sub(SENSITIVE_DATA_LIMITS.max_caught_leaks_per_pull_request);
    Value::Array(merged.into_iter().skip(skip).collect())
}

/// The severity each infrastructure check gives a store of each sensitivity
/// (`getDataSecurityCheck(checkId).severityBySensitivity`), for the checks a pull request's
/// infrastructure points are of: on a Restricted, a Confidential, an Internal and a Public store.
/// Data Security's catalog is the source; a test of `ou-domain-platform` holds this to it.
pub const INFRASTRUCTURE_CHECK_SEVERITIES: [(&str, [Option<&str>; 4]); 17] = [
    (
        "public-read",
        [
            Some("Critical"),
            Some("Critical"),
            Some("High"),
            Some("Low"),
        ],
    ),
    (
        "public-write",
        [
            Some("Critical"),
            Some("Critical"),
            Some("Critical"),
            Some("High"),
        ],
    ),
    (
        "public-access-not-blocked",
        [Some("High"), Some("Medium"), Some("Low"), None],
    ),
    (
        "internet-reachable",
        [Some("High"), Some("High"), Some("Medium"), Some("Low")],
    ),
    (
        "open-to-all-addresses",
        [
            Some("Critical"),
            Some("Critical"),
            Some("High"),
            Some("Medium"),
        ],
    ),
    (
        "snapshot-public",
        [
            Some("Critical"),
            Some("Critical"),
            Some("Critical"),
            Some("High"),
        ],
    ),
    (
        "snapshot-shared-externally",
        [Some("High"), Some("High"), Some("Medium"), Some("Low")],
    ),
    (
        "not-encrypted-at-rest",
        [Some("High"), Some("Medium"), Some("Low"), None],
    ),
    (
        "encryption-in-transit-not-enforced",
        [Some("High"), Some("Medium"), Some("Low"), None],
    ),
    (
        "weak-tls",
        [Some("Medium"), Some("Medium"), Some("Low"), None],
    ),
    (
        "no-backups",
        [Some("High"), Some("Medium"), Some("Low"), None],
    ),
    (
        "no-point-in-time-recovery",
        [Some("Medium"), Some("Low"), None, None],
    ),
    (
        "deletion-protection-off",
        [Some("Medium"), Some("Low"), None, None],
    ),
    (
        "deleted-data-not-recoverable",
        [Some("Medium"), Some("Low"), None, None],
    ),
    (
        "access-not-logged",
        [Some("High"), Some("Medium"), Some("Low"), None],
    ),
    (
        "shared-key-access",
        [Some("Medium"), Some("Low"), None, None],
    ),
    (
        "object-acls-enabled",
        [Some("Low"), Some("Low"), None, None],
    ),
];

/// The severity an infrastructure check gives a store of `sensitivity`, when it raises one.
pub fn infrastructure_severity(check_id: &str, sensitivity: &str) -> Option<&'static str> {
    let index = match sensitivity {
        "Restricted" => 0,
        "Confidential" => 1,
        "Internal" => 2,
        "Public" => 3,
        _ => return None,
    };
    INFRASTRUCTURE_CHECK_SEVERITIES
        .iter()
        .find(|(id, _)| *id == check_id)
        .and_then(|(_, severities)| severities[index])
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use serde_json::json;

    use super::*;

    fn point(key: &str, fails_check: bool) -> ProductionReviewLeakJson {
        ProductionReviewLeakJson {
            key: key.to_string(),
            kind: "Telemetry".to_string(),
            check_id: "sensitive-data-in-telemetry".to_string(),
            fails_check,
            is_blocking: fails_check,
            ..ProductionReviewLeakJson::default()
        }
    }

    #[test]
    fn a_section_is_read_and_written_with_nodes_keys() {
        let stored = json!({
            "points": [{
                "key": "0123456789abcdef", "kind": "Telemetry", "checkId": "sensitive-data-in-telemetry",
                "sink": "Log", "path": "src/a.ts", "line": 12, "subject": "email", "where": "logger.info",
                "dataTypeIds": ["email"], "dataTypeNames": ["Email address"], "sensitivity": "Confidential",
                "severity": "Medium", "isBlocking": false, "failsCheck": false, "text": "It logs the email.",
                "fix": "Leave it out.", "isAiWorded": false,
                "suggestion": { "startLine": 12, "endLine": 12, "original": ["log(email)"], "replacement": ["log(id)"], "isByAi": false },
                "production": { "maskedAtIngestBy": "Emails" }
            }],
            "moreCount": 0, "droppedCount": 1, "isFailOn": true, "isAiRead": true, "aiNote": "DailyLimit"
        });
        let section: Result<ProductionReviewSensitiveDataJson, _> =
            serde_json::from_value(stored.clone());
        assert!(section.is_ok());
        let Ok(section) = section else { return };
        assert_eq!(section.points[0].where_.as_deref(), Some("logger.info"));
        assert_eq!(section.ai_note, Some(SensitiveDataAiNoteCode::DailyLimit));
        assert_eq!(serde_json::to_value(&section).ok(), Some(stored));
    }

    #[test]
    fn a_check_fails_only_on_a_point_that_failed_it() {
        let section = ProductionReviewSensitiveDataJson {
            points: vec![point("a", false), point("b", true)],
            ..ProductionReviewSensitiveDataJson::default()
        };
        assert_eq!(points(Some(&section)).len(), 2);
        assert_eq!(failing_points(Some(&section)).len(), 1);
        assert!(fails_check(Some(&section)));
        assert!(!fails_check(None));
        assert!(points(None).is_empty());
    }

    #[test]
    fn a_caught_leak_is_kept_once_fixed_when_gone_and_open_when_back() {
        let now = Utc
            .with_ymd_and_hms(2026, 12, 18, 10, 0, 0)
            .single()
            .unwrap_or_default();
        let previous = json!([
            { "key": "a", "kind": "Telemetry", "checkId": "c", "isBlocking": false, "at": "2026-12-17T10:00:00.000Z" },
            { "key": "b", "kind": "Telemetry", "checkId": "c", "isBlocking": true, "at": "2026-12-17T10:00:00.000Z", "fixedAt": "2026-12-17T12:00:00.000Z" },
            { "key": "a", "kind": "Telemetry", "checkId": "c", "isBlocking": false, "at": "again" },
            { "kind": "Telemetry" }
        ]);
        let merged =
            merge_caught_leaks(Some(&previous), &[point("b", true), point("c", false)], now);
        assert_eq!(
            merged,
            json!([
                { "key": "a", "kind": "Telemetry", "checkId": "c", "isBlocking": false, "at": "2026-12-17T10:00:00.000Z", "fixedAt": "2026-12-18T10:00:00.000Z" },
                { "key": "b", "kind": "Telemetry", "checkId": "c", "isBlocking": true, "at": "2026-12-17T10:00:00.000Z" },
                { "key": "c", "kind": "Telemetry", "checkId": "sensitive-data-in-telemetry", "isBlocking": false, "at": "2026-12-18T10:00:00.000Z" }
            ])
        );
        let many: Vec<ProductionReviewLeakJson> = (0..60)
            .map(|index| point(&format!("k{index}"), false))
            .collect();
        let kept = merge_caught_leaks(None, &many, now);
        assert_eq!(kept.as_array().map(Vec::len), Some(50));
        assert_eq!(kept[0]["key"], json!("k10"));
    }
}

#[cfg(test)]
#[path = "sensitive_report_tests.rs"]
mod coverage_tests;
