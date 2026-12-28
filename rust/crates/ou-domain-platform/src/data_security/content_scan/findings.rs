//! Turning a scan's result into rows (Node's `DataSecurityFindingWriter.ts`, at `9d77202ce4e`):
//! one `DataSecurityScan` saying what was read, one `DataStoreFinding` per data type and location -
//! created the first time it is seen, updated after - and the store's own summary.
//!
//! A finding a scan no longer sees is kept: a sample can miss what is still there. The evaluator
//! counts only findings seen lately, and older ones are pruned here. A finding a person confirmed
//! keeps its High confidence whatever a later scan is sure of.

use super::records::{SensitiveRecords, RECORDS_KEY};
use super::rounds::{ScanRounds, ROUNDS_KEY};
use super::sampler::ContentScanResult;
use super::setup::{CustomDataType, ScanSetup};
use crate::data_observability::data_type_catalog::DATA_TYPE_CATALOG;
use crate::data_security::ai::jobs::{
    queue_data_type_discovery, queue_field_suggestions, queue_finding_verdicts,
};
use crate::data_security::data_type_proving::record_store_scan as record_proving_store_scan;
use crate::data_security::field_suggestion_state::with_pending_fields;
use crate::data_security::fingerprints::{counted, kept, Fingerprint};
use crate::data_security::store_row::StoreRow;
use crate::kept_by_choice::SamplesWhileKept;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_data_classifier::content_fields::LocationFindings;
use ou_data_classifier::ner_model::ScanPart;
use ou_data_classifier::password_hashes::MAX_PLAINTEXT_PASSWORD_FIELDS;
use ou_data_classifier::FieldClassification;
use ou_database_agent::js::utf16_prefix;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{find_table, CreateBy, DbError, InteractionProps, PgRow, PgService};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

/// How long an unseen finding is kept, for its history, before it goes.
const FINDING_RETENTION_IN_DAYS: i64 = 90;
/// The most findings one store keeps.
const MAX_FINDINGS_PER_STORE: usize = 2_000;
/// Where a store's `contentScanState` keeps the fields that hold passwords as they were typed.
pub(super) const PASSWORD_FIELDS_KEY: &str = "plaintextPasswordFields";

/// The kind of a content scan (`DataSecurityScanKind`).
pub const CONTENT: &str = "Content";
/// The kind of a telemetry scan (`DataSecurityScanKind`).
pub const TELEMETRY: &str = "Telemetry";
/// How a scan ended (`DataSecurityScanStatus`).
pub const SUCCEEDED: &str = "Succeeded";
/// It read some of what it should have.
pub const PARTLY_SUCCEEDED: &str = "Partly succeeded";
/// It could not run.
pub const FAILED: &str = "Failed";
/// It had no way to read the store.
pub const SKIPPED: &str = "Skipped";

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("Unknown table {name}")))
}

fn bounded(text: &str, max: usize) -> String {
    utf16_prefix(text, max).to_string()
}

/// `getFindingKey`.
pub fn finding_key(data_type_id: &str, location: &str) -> String {
    bounded(&format!("{data_type_id}|{location}"), 500)
}

/// What a scan is of.
#[derive(Debug, Clone, Copy)]
pub struct ScanOf {
    /// The project.
    pub project_id: Uuid,
    /// The store.
    pub data_store_id: Uuid,
    /// When it started.
    pub started_at: DateTime<Utc>,
    /// The probe that made it; none for one of OneUptime's own.
    pub probe_id: Option<Uuid>,
}

/// What a data type is called, what it is about and how sensitive it is.
fn describe<'a>(
    data_type_id: &'a str,
    custom_types: &'a HashMap<String, CustomDataType>,
) -> (&'a str, Option<&'a str>, Option<&'a str>) {
    if let Some(known) = DATA_TYPE_CATALOG
        .iter()
        .find(|known| known.id == data_type_id)
    {
        return (known.name, Some(known.category), Some(known.sensitivity));
    }
    match custom_types.get(data_type_id) {
        Some(custom) => (
            &custom.name,
            Some(&custom.category),
            Some(&custom.sensitivity),
        ),
        None => (data_type_id, None, None),
    }
}

/// The columns a classification writes of its finding.
fn finding_columns(
    location: &LocationFindings,
    classification: &FieldClassification,
    setup: &ScanSetup,
    now: DateTime<Utc>,
) -> PgRow {
    let found = &classification.found;
    let (name, category, sensitivity) = describe(&found.data_type_id, &setup.custom_types);
    let samples = if setup.keeps_masked_samples {
        json!(found.masked_samples)
    } else {
        json!([])
    };
    let mut columns = Map::from_iter(
        [
            ("dataTypeName", json!(bounded(name, 100))),
            ("confidence", json!(found.confidence.as_str())),
            ("matchCount", json!(found.match_count)),
            ("valueCount", json!(classification.value_count)),
            (
                "matchPercent",
                json!((classification.match_ratio * 100.0).round() as i64),
            ),
            ("distinctValues", json!(found.distinct_values)),
            ("testValueCount", json!(found.test_value_count)),
            ("maskedSamples", samples),
            ("isFreeText", json!(classification.is_free_text)),
            ("isNameHinted", json!(classification.name_hinted)),
            ("isFoundByName", json!(classification.found_by_name)),
            ("isFoundByModel", json!(classification.found_by_model)),
            ("locationKind", json!(location.location_kind)),
            ("lastSeenAt", json!(iso(now))),
            // A detector's finding takes the place of OneUptime AI's suggestion.
            ("isAiSuggested", json!(false)),
            ("aiReason", Value::Null),
        ]
        .map(|(column, value)| (column.to_string(), value)),
    );
    if let Some(sample_records) = location.sample_records.as_ref() {
        let records = sample_records
            .get(&found.data_type_id)
            .cloned()
            .unwrap_or_default();
        columns.insert("sampleRecords".to_string(), json!(records));
    }
    if let Some(category) = category {
        columns.insert("dataCategory".to_string(), json!(category));
    }
    if let Some(sensitivity) = sensitivity {
        columns.insert("sensitivity".to_string(), json!(sensitivity));
    }
    columns
}

/// What is known of a finding the store has.
struct Existing {
    id: Uuid,
    is_confirmed: bool,
    is_ai_suggested: bool,
    is_found_by_context: bool,
}

async fn existing_findings(
    pool: &PgPool,
    data_store_id: Uuid,
    keys: &[String],
) -> Result<HashMap<String, Existing>, sqlx::Error> {
    sqlx::query(
        r#"SELECT "_id", "findingKey", "isConfirmed", "isAiSuggested", "isFoundByContext" FROM "DataStoreFinding"
           WHERE "dataStoreId" = $1 AND "findingKey" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .bind(keys)
    .fetch_all(pool)
    .await?
    .iter()
    .map(|row| {
        Ok((
            row.try_get("findingKey")?,
            Existing {
                id: row.try_get("_id")?,
                is_confirmed: row.try_get("isConfirmed")?,
                is_ai_suggested: row.try_get::<Option<bool>, _>("isAiSuggested")? == Some(true),
                is_found_by_context: row.try_get::<Option<bool>, _>("isFoundByContext")?
                    == Some(true),
            },
        ))
    })
    .collect()
}

/// What became of a scan's findings.
#[derive(Debug, Default, Clone, Copy)]
struct Saved {
    /// How many were written.
    written: u64,
    /// How many of those are new.
    created: u64,
    /// How many could not be written just now. One that is refused is not among them: it would be
    /// refused again.
    missed: u64,
}

/// `writeFindings`: one that cannot be written is logged, and the rest are written.
async fn write_findings(
    service: &PgService,
    pool: &PgPool,
    scan: ScanOf,
    setup: &ScanSetup,
    locations: &[LocationFindings],
    now: DateTime<Utc>,
) -> Result<Saved, String> {
    let mut wanted: Vec<(String, &LocationFindings, &FieldClassification)> = Vec::new();
    for location in locations {
        for classification in &location.classifications {
            let key = finding_key(&classification.found.data_type_id, &location.location);
            if wanted.len() < MAX_FINDINGS_PER_STORE
                && !wanted.iter().any(|(kept, ..)| *kept == key)
            {
                wanted.push((key, location, classification));
            }
        }
    }
    let keys: Vec<String> = wanted.iter().map(|(key, ..)| key.clone()).collect();
    let existing = existing_findings(pool, scan.data_store_id, &keys)
        .await
        .map_err(|error| error.to_string())?;
    let findings = table("DataStoreFinding").map_err(|error| error.to_string())?;
    let mut counts = Saved::default();
    for (key, location, classification) in wanted {
        let mut columns = finding_columns(location, classification, setup, now);
        let known = existing.get(&key);
        // A person confirmed it: it stays High, whatever this scan is sure of.
        if known.is_some_and(|known| known.is_confirmed) {
            columns.remove("confidence");
        }
        // Found only beside its words or under its location's name, by this scan or one before:
        // kept once seen, since a later scan's sample may hold none of those values while the
        // place still sends them.
        columns.insert(
            "isFoundByContext".to_string(),
            json!(
                classification.found_by_context
                    || known.is_some_and(|known| known.is_found_by_context)
            ),
        );
        // Samples may have been turned off since the scan read its setup.
        let has_samples = columns.get("maskedSamples") != Some(&json!([]));
        let writes: Vec<Arc<dyn WritesWithRecord>> = if has_samples {
            vec![Arc::new(SamplesWhileKept)]
        } else {
            Vec::new()
        };
        let is_new = known.is_none();
        let saved = match known {
            Some(known) => service
                .update_columns_by_id_without_hooks_with(findings, known.id, columns, writes)
                .await
                .map(|_| ()),
            None => {
                columns.extend(
                    [
                        ("projectId", json!(scan.project_id.to_string())),
                        ("dataStoreId", json!(scan.data_store_id.to_string())),
                        ("findingKey", json!(key)),
                        (
                            "dataTypeId",
                            json!(bounded(&classification.found.data_type_id, 100)),
                        ),
                        ("location", json!(bounded(&location.location, 500))),
                        ("firstSeenAt", json!(iso(now))),
                    ]
                    .map(|(column, value)| (column.to_string(), value)),
                );
                let mut create_by = CreateBy::new(columns, InteractionProps::root());
                create_by.writes = writes;
                service.create_with(findings, create_by).await.map(|_| ())
            }
        };
        match saved {
            Ok(()) => {
                counts.written += 1;
                if is_new {
                    counts.created += 1;
                }
            }
            Err(error) => {
                tracing::error!(
                    "DataSecurity: could not write finding {key} of store {}: {error}",
                    scan.data_store_id
                );
                if !error.is_refusal() {
                    counts.missed += 1;
                }
            }
        }
    }
    Ok(counts)
}

/// One AI-suggested field finding (`recordFieldSuggestions`).
#[derive(Debug, Clone)]
pub struct SuggestedFinding {
    pub location: String,
    pub location_kind: String,
    pub data_type_id: String,
    pub value_count: usize,
    pub ai_reason: Option<String>,
}

/// `DataSecurityFindingWriter.recordFieldSuggestions`: writes Low-confidence AI-suggested findings
/// without ever overwriting a detector's finding.
pub async fn record_field_suggestions(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
    suggestions: &[SuggestedFinding],
    custom_types: &HashMap<String, CustomDataType>,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    if suggestions.is_empty() {
        return Ok(0);
    }
    let mut wanted: Vec<(String, &SuggestedFinding)> = Vec::new();
    for suggestion in suggestions {
        let key = finding_key(&suggestion.data_type_id, &suggestion.location);
        if wanted.len() < MAX_FINDINGS_PER_STORE && !wanted.iter().any(|(kept, _)| *kept == key) {
            wanted.push((key, suggestion));
        }
    }
    let keys: Vec<String> = wanted.iter().map(|(k, _)| k.clone()).collect();
    let existing = existing_findings(pool, data_store_id, &keys)
        .await
        .map_err(|e| e.to_string())?;
    let findings = table("DataStoreFinding").map_err(|e| e.to_string())?;
    let mut written = 0u64;

    for (key, suggestion) in wanted {
        let known = existing.get(&key);
        // A detector's finding is never replaced by a suggestion.
        if known.is_some_and(|row| !row.is_ai_suggested) {
            continue;
        }
        let (name, category, sensitivity) = describe(&suggestion.data_type_id, custom_types);
        let mut columns = Map::from_iter(
            [
                ("dataTypeName", json!(bounded(name, 100))),
                ("confidence", json!("Low")),
                ("matchCount", json!(0)),
                ("valueCount", json!(suggestion.value_count)),
                ("matchPercent", json!(0)),
                ("distinctValues", json!(0)),
                ("testValueCount", json!(0)),
                ("maskedSamples", json!([])),
                ("isFreeText", json!(false)),
                ("isNameHinted", json!(false)),
                ("isFoundByName", json!(false)),
                ("isFoundByModel", json!(false)),
                (
                    "isFoundByContext",
                    json!(known.is_some_and(|r| r.is_found_by_context)),
                ),
                ("locationKind", json!(suggestion.location_kind)),
                ("lastSeenAt", json!(iso(now))),
                ("isAiSuggested", json!(true)),
            ]
            .map(|(column, value)| (column.to_string(), value)),
        );
        if let Some(reason) = suggestion.ai_reason.as_deref() {
            columns.insert("aiReason".to_string(), json!(bounded(reason, 500)));
        }
        if let Some(category) = category {
            columns.insert("dataCategory".to_string(), json!(category));
        }
        if let Some(sensitivity) = sensitivity {
            columns.insert("sensitivity".to_string(), json!(sensitivity));
        }
        // A person confirmed it: it stays High.
        if known.is_some_and(|row| row.is_confirmed) {
            columns.remove("confidence");
        }

        let saved = match known {
            Some(known) => service
                .update_columns_by_id_without_hooks(findings, known.id, columns)
                .await
                .map(|_| ()),
            None => {
                columns.extend(
                    [
                        ("projectId", json!(project_id.to_string())),
                        ("dataStoreId", json!(data_store_id.to_string())),
                        ("findingKey", json!(key)),
                        ("dataTypeId", json!(bounded(&suggestion.data_type_id, 100))),
                        ("location", json!(bounded(&suggestion.location, 500))),
                        ("firstSeenAt", json!(iso(now))),
                    ]
                    .map(|(column, value)| (column.to_string(), value)),
                );
                service
                    .create(findings, columns, &InteractionProps::root(), Vec::new())
                    .await
                    .map(|_| ())
            }
        };
        match saved {
            Ok(()) => written += 1,
            Err(error) => tracing::error!(
                "DataSecurity: could not write suggested finding {key} of store {data_store_id}: {error}"
            ),
        }
    }
    Ok(written)
}

/// `recordContentScan`: a scan that read the store, written down.
pub async fn record_content_scan(
    service: &PgService,
    pool: &PgPool,
    scan: ScanOf,
    setup: &ScanSetup,
    result: &ContentScanResult,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let (written, _) = record_scan_with_kind(
        service,
        pool,
        scan,
        CONTENT,
        setup.interval_in_hours,
        setup,
        result,
        now,
    )
    .await?;
    Ok(written)
}

/// Records a telemetry scan (`kind = "Telemetry"`, 1-hour next scan interval) and returns
/// `(findings_written, findings_created)`.
pub async fn record_telemetry_scan(
    service: &PgService,
    pool: &PgPool,
    scan: ScanOf,
    setup: &ScanSetup,
    result: &ContentScanResult,
    now: DateTime<Utc>,
) -> Result<(u64, u64), String> {
    record_scan_with_kind(service, pool, scan, TELEMETRY, 1, setup, result, now).await
}

#[allow(clippy::too_many_arguments)]
async fn record_scan_with_kind(
    service: &PgService,
    pool: &PgPool,
    scan: ScanOf,
    kind: &str,
    interval_in_hours: i64,
    setup: &ScanSetup,
    result: &ContentScanResult,
    now: DateTime<Utc>,
) -> Result<(u64, u64), String> {
    let Saved {
        written,
        created,
        missed,
    } = write_findings(service, pool, scan, setup, &result.locations, now).await?;
    let status = if result.is_complete && missed == 0 {
        SUCCEEDED
    } else {
        PARTLY_SUCCEEDED
    };
    let mut warnings: Vec<String> = result
        .warnings
        .iter()
        .take(50)
        .map(|warning| bounded(warning, 500))
        .collect();
    if missed > 0 {
        warnings.push(format!(
            "Could not save {missed} of this scan's findings; the next scan looks for them again."
        ));
    }
    let read_log: Vec<String> = result
        .read_log
        .iter()
        .map(|entry| bounded(entry, 300))
        .collect();
    let whole = |value: u64| i64::try_from(value).unwrap_or(i64::MAX);
    let row = scan_row_with_kind(
        scan,
        kind,
        status,
        now,
        [
            ("objectsRead", json!(whole(result.objects_read))),
            ("rowsRead", json!(whole(result.rows_read))),
            ("bytesRead", json!(whole(result.bytes_read))),
            ("findingsFound", json!(written)),
            ("readLog", json!(read_log)),
            ("warnings", json!(warnings)),
        ],
    );
    write_scan(service, row).await;
    let (fingerprints, scanned_at, rounds, records) =
        known_before(pool, scan.data_store_id).await?;
    let mut rounds = ScanRounds::read(rounds.as_ref(), scanned_at);
    let mut next = result.next_state.clone().unwrap_or_default();
    let part = ScanPart::take_from(&mut next);
    let is_whole = part.is_none() && result.is_complete && !result.has_unread;
    // What this scan read counts as read once what was found in it is saved: the next one starts
    // where this one did.
    let mut state = if missed == 0 {
        rounds.add(part, now);
        next.insert(ROUNDS_KEY.to_string(), json!(rounds));
        next
    } else {
        kept_state(pool, scan.data_store_id).await?
    };
    // By name: a scan may begin in the middle of a store, and an issue names the first of them.
    let mut password_fields = result.plaintext_password_fields.clone();
    password_fields.sort_unstable();
    password_fields.dedup();
    password_fields.truncate(MAX_PLAINTEXT_PASSWORD_FIELDS);
    state.insert(PASSWORD_FIELDS_KEY.to_string(), json!(password_fields));
    let since = rounds.counted_since(now, Duration::hours(interval_in_hours));
    let mut records = SensitiveRecords::read(records.as_ref());
    let estimated_records = match result.estimated_records {
        // An older probe says how many it came across, and not where.
        Some(records) if result.sensitive_records.is_empty() => Some(records),
        _ if records.is_empty() && result.sensitive_records.is_empty() => None,
        _ => {
            // A scan that read all of the store says all that it holds.
            let since = if is_whole { now } else { since };
            records.add(&result.sensitive_records, now, since);
            Some(records.total())
        }
    };
    if records.is_empty() {
        state.remove(RECORDS_KEY);
    } else {
        state.insert(RECORDS_KEY.to_string(), json!(records));
    }
    let is_ai_enabled = if written > 0 || !result.unplaced_fields.is_empty() {
        let enabled: Option<Option<bool>> = sqlx::query_scalar(
            r#"SELECT "enableAi" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(scan.project_id)
        .fetch_optional(pool)
        .await
        .ok();
        matches!(enabled, Some(Some(true)) | Some(None))
    } else {
        false
    };
    let has_unplaced_fields = !result.unplaced_fields.is_empty() && is_ai_enabled;

    let mut columns = Map::from_iter(
        [
            ("contentScannedAt", json!(iso(now))),
            ("contentScanStatus", json!(status)),
            (
                "nextContentScanAt",
                json!(iso(now + Duration::hours(interval_in_hours))),
            ),
            ("contentScanState", Value::Object(state)),
            (
                "fingerprints",
                merged_fingerprints(
                    counted(fingerprints.as_ref(), scanned_at.unwrap_or(now), since),
                    result,
                    now,
                ),
            ),
        ]
        .map(|(column, value)| (column.to_string(), value)),
    );
    if let Some(records) = estimated_records {
        columns.insert("estimatedRecords".to_string(), json!(records));
    }
    if let Some(ref posture) = result.posture {
        columns.insert("posture".to_string(), Value::Object(posture.clone()));
        columns.insert("configurationReadAt".to_string(), json!(iso(now)));
    }
    if has_unplaced_fields {
        let prev_state: Option<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "fieldSuggestionState" FROM "DataStore" WHERE "_id" = $1"#,
        )
        .bind(scan.data_store_id)
        .fetch_optional(pool)
        .await
        .map_err(|error| error.to_string())?;
        columns.insert(
            "fieldSuggestionState".to_string(),
            with_pending_fields(prev_state.flatten().as_ref(), &result.unplaced_fields, now),
        );
    }
    store_row(service, pool, scan)
        .write(Value::Object(columns))
        .await
        .map_err(|error| error.to_string())?;
    prune_old_findings(pool, scan.data_store_id, now, since).await;

    if !result.shadow_counts.is_empty() {
        record_proving_store_scan(pool, scan.project_id, scan.data_store_id, result, now).await;
    }
    if has_unplaced_fields {
        queue_field_suggestions(pool, scan.project_id, scan.data_store_id).await;
        queue_data_type_discovery(pool, scan.project_id).await;
    }
    if written > 0 && is_ai_enabled {
        queue_finding_verdicts(pool, scan.project_id, scan.data_store_id).await;
    }
    Ok((written, created))
}

/// The fields of a store that hold passwords as they were typed, as its `contentScanState` keeps
/// them.
pub(crate) fn password_fields_of(state: Option<&Map<String, Value>>) -> Vec<String> {
    state
        .and_then(|state| state.get(PASSWORD_FIELDS_KEY))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

/// What the scans before this one kept of the store for the next.
async fn kept_state(pool: &PgPool, data_store_id: Uuid) -> Result<Map<String, Value>, String> {
    let kept: Option<Option<Value>> =
        sqlx::query_scalar(r#"SELECT "contentScanState" FROM "DataStore" WHERE "_id" = $1"#)
            .bind(data_store_id)
            .fetch_optional(pool)
            .await
            .map_err(|error| error.to_string())?;
    Ok(match kept.flatten() {
        Some(Value::Object(kept)) => kept,
        _ => Map::new(),
    })
}

/// What the scans before this one left of a store: its fingerprints, when the last of them was, how
/// they got around it ([`ScanRounds`]), and its [`SensitiveRecords`].
type KnownBefore = (
    Option<Value>,
    Option<DateTime<Utc>>,
    Option<Value>,
    Option<Value>,
);

async fn known_before(pool: &PgPool, data_store_id: Uuid) -> Result<KnownBefore, String> {
    let row: Option<KnownBefore> = sqlx::query_as(
        r#"SELECT "fingerprints", "contentScannedAt", "contentScanState" -> $2,
                  "contentScanState" -> $3
           FROM "DataStore" WHERE "_id" = $1"#,
    )
    .bind(data_store_id)
    .bind(ROUNDS_KEY)
    .bind(RECORDS_KEY)
    .fetch_optional(pool)
    .await
    .map_err(|error| error.to_string())?;
    Ok(row.unwrap_or_default())
}

/// The fingerprints a store keeps: of the data types this scan found, and of the others those of
/// `known`, which still count.
fn merged_fingerprints(
    known: BTreeMap<&str, Fingerprint<'_>>,
    result: &ContentScanResult,
    now: DateTime<Utc>,
) -> Value {
    let mut fingerprints: Map<String, Value> = known
        .into_iter()
        .map(|(id, known)| (id.to_string(), kept(&json!(known.slots), known.found_at)))
        .collect();
    for (data_type_id, fingerprint) in &result.fingerprints {
        fingerprints.insert(data_type_id.clone(), kept(&json!(fingerprint), now));
    }
    Value::Object(fingerprints)
}

/// `recordFailedScan`: a scan that could not run at all, recorded so the store says why.
/// `next_scan_at` puts the next one off, for a store nothing here will read any sooner.
pub async fn record_failed_scan(
    service: &PgService,
    pool: &PgPool,
    scan: ScanOf,
    status: &str,
    why: &str,
    next_scan_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) {
    let row = scan_row(
        scan,
        status,
        now,
        [("errorMessage", json!(bounded(why, 500)))],
    );
    write_scan(service, row).await;
    let mut columns = Map::from_iter([("contentScanStatus".to_string(), json!(status))]);
    if let Some(at) = next_scan_at {
        columns.insert("nextContentScanAt".to_string(), json!(iso(at)));
    }
    let store = store_row(service, pool, scan);
    if let Err(error) = store.write(Value::Object(columns)).await {
        tracing::error!("DataSecurity: could not record a failed scan: {error}");
    }
}

fn store_row<'a>(service: &'a PgService, pool: &'a PgPool, scan: ScanOf) -> StoreRow<'a> {
    StoreRow {
        service: Some(service),
        pool,
        id: scan.data_store_id,
        project_id: Some(scan.project_id),
    }
}

fn scan_row<const N: usize>(
    scan: ScanOf,
    status: &str,
    now: DateTime<Utc>,
    read: [(&str, Value); N],
) -> PgRow {
    scan_row_with_kind(scan, CONTENT, status, now, read)
}

fn scan_row_with_kind<const N: usize>(
    scan: ScanOf,
    kind: &str,
    status: &str,
    now: DateTime<Utc>,
    read: [(&str, Value); N],
) -> PgRow {
    let took = (now - scan.started_at).num_milliseconds().max(0);
    let mut row = Map::from_iter(
        [
            ("projectId", json!(scan.project_id.to_string())),
            ("dataStoreId", json!(scan.data_store_id.to_string())),
            ("kind", json!(kind)),
            ("status", json!(status)),
            ("startedAt", json!(iso(scan.started_at))),
            ("finishedAt", json!(iso(now))),
            ("durationInMs", json!(took)),
        ]
        .map(|(column, value)| (column.to_string(), value)),
    );
    if let Some(probe_id) = scan.probe_id {
        row.insert("probeId".to_string(), json!(probe_id.to_string()));
    }
    row.extend(read.map(|(column, value)| (column.to_string(), value)));
    row
}

async fn write_scan(service: &PgService, row: PgRow) {
    let written = match table("DataSecurityScan") {
        Ok(scans) => service
            .create(scans, row, &InteractionProps::root(), Vec::new())
            .await
            .map(|_| ()),
        Err(error) => Err(error),
    };
    if let Err(error) = written {
        tracing::error!("DataSecurity: could not record a scan: {error}");
    }
}

/// `pruneOldFindings`: what no scan has seen for ninety days goes, unless it still counts, as what
/// one saw at `counted_since` or later does.
async fn prune_old_findings(
    pool: &PgPool,
    data_store_id: Uuid,
    now: DateTime<Utc>,
    counted_since: DateTime<Utc>,
) {
    let pruned = sqlx::query(
        r#"DELETE FROM "DataStoreFinding" WHERE "dataStoreId" = $1 AND "lastSeenAt" < $2"#,
    )
    .bind(data_store_id)
    .bind(counted_since.min(now - Duration::days(FINDING_RETENTION_IN_DAYS)))
    .execute(pool)
    .await;
    if let Err(error) = pruned {
        tracing::error!(
            "DataSecurity: could not prune the old findings of store {data_store_id}: {error}"
        );
    }
}
