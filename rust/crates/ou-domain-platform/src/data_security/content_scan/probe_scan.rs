//! A store's content scan as a customer's probe made it (the server's half of Node's
//! `DataSecurityProbeScan.ts`, and the probe's result route of `ProbeIngest/DataSecurity.ts`, at
//! `9d77202ce4e`).
//!
//! The probe samples a database OneUptime cannot reach, and sends what it found: names, counts and
//! masked samples, never a value. That is read here without trusting it - each list and number
//! bounded, only data types the project knows, of a cluster's exposure only what a probe can tell -
//! and recorded by the functions that record a scan of OneUptime's own. Nothing is kept of a scan
//! that comes in after its store's scanning was turned off.

use super::super::data_type_proving::get_shadow_drafts_for_store;
use super::super::jobs::queue_evaluation;
use super::super::kinds::{exposure_check_of, ExposureCheck};
use super::claim::is_scannable_by_probe;
use super::findings::{record_content_scan, record_failed_scan, ScanOf, FAILED};
use super::runner::ScanOutcome;
use super::sampler::ContentScanResult;
use super::setup::scan_setup;
use crate::data_observability::database_agents::store_of_report;
use crate::data_observability::js::date_parse;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_data_classifier::content_fields::{DataStoreLocationKind, LocationFindings};
use ou_data_classifier::data_confidence::DataConfidence;
use ou_data_classifier::data_type_catalog::built_in_data_type;
use ou_data_classifier::finding_tally::{DataTypeTallyJson, MAX_MASKED_SAMPLES};
use ou_data_classifier::fingerprint::{FINGERPRINT_SLOTS, MAX_FINGERPRINTED_DATA_TYPES};
use ou_data_classifier::masking::MAX_MASKED_SAMPLE_LENGTH;
use ou_data_classifier::ner_model::ScanPlaces;
use ou_data_classifier::shadow_count::read_shadow_counts;
use ou_data_classifier::unplaced_fields::read_unplaced_fields;
use ou_data_classifier::FieldClassification;
use ou_database_agent::js::{js_trim, utf16_len, utf16_prefix};
use ou_db_pg::PgService;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

/// The longest a scan that could not run waits for its next try.
const FAILED_SCAN_RETRY_IN_HOURS: i64 = 6;
/// How long ago a scan may say it started; one that says longer is taken to start now.
const MAX_SCAN_AGE_IN_HOURS: i64 = 24;
/// The most places one report names.
const MAX_LOCATIONS: usize = 5_000;
const MAX_LOCATION_LENGTH: usize = 500;
const MAX_CLASSIFICATIONS_PER_LOCATION: usize = 50;
const MAX_DATA_TYPE_ID_LENGTH: usize = 100;
/// The most tables a report names as read, and the longest name.
const MAX_READ_LOG_ENTRIES: usize = 200;
const MAX_READ_LOG_ENTRY_LENGTH: usize = 300;
/// The most warnings, and password fields, a report holds, and the longest of them.
const MAX_NOTES: usize = 50;
const MAX_NOTE_LENGTH: usize = 500;
/// The longest reason a scan that could not run gives.
const MAX_ERROR_LENGTH: usize = 500;
/// The largest number of anything a report counts.
const MAX_COUNT: f64 = 1_000_000_000.0;
/// `Number.MAX_SAFE_INTEGER`: the largest estimate of a store's records.
const MAX_RECORDS: f64 = 9_007_199_254_740_991.0;

/// What a probe tells of how exposed a search cluster is: each true, false or not known.
const PROBE_POSTURE_FACTS: [&str; 3] = [
    "anonymousRead",
    "anonymousWrite",
    "encryptionInTransitEnforced",
];
/// What no probe can know, as it sees the cluster from inside its network.
const NEVER_KNOWN_TO_A_PROBE: [&str; 2] = ["publicNetworkAccess", "openToAllAddresses"];
/// What a probe may say it could not find out.
const MAYBE_NOT_KNOWN_TO_A_PROBE: [&str; 4] = [
    "anonymousWrite",
    "publicRead",
    "publicWrite",
    "minimumTlsVersion",
];

/// Records what the probe reports of its scan of a store: what it found, as a scan of OneUptime's
/// own is recorded, or why it could not run. [`ScanOutcome::NotScanned`] where nothing is kept:
/// the report names no store of this probe, or one nothing may scan now, or holds no scan.
pub async fn record_probe_scan(
    pool: &PgPool,
    service: &PgService,
    probe_id: Uuid,
    report: &Value,
) -> Result<ScanOutcome, String> {
    let failed = |error: sqlx::Error| error.to_string();
    let Some(data_store_id) = store_of_report(report) else {
        return Ok(ScanOutcome::NotScanned);
    };
    let store: Option<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "projectId", "kind" FROM "DataStore"
           WHERE "_id" = $1 AND "scanProbeId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .bind(probe_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let Some((project_id, kind)) = store else {
        tracing::debug!("Data Security: probe {probe_id} scanned store {data_store_id}, which is not one of its stores.");
        return Ok(ScanOutcome::NotScanned);
    };
    // The probe read for minutes after its claim, and in that time someone may have turned the
    // scanning off. Its next scan is due as the claim left it: turning it on makes it due at once.
    if !is_scannable_by_probe(pool, probe_id, data_store_id)
        .await
        .map_err(failed)?
    {
        tracing::debug!("Data Security: the scan of store {data_store_id} by probe {probe_id} is not kept, as nothing may scan the store now.");
        return Ok(ScanOutcome::NotScanned);
    }

    let now = Utc::now();
    let scan = ScanOf {
        project_id,
        data_store_id,
        started_at: read_started_at(report.get("startedAt"), now),
        probe_id: Some(probe_id),
    };
    let setup = scan_setup(pool, project_id, service.encryption_secret(), now)
        .await
        .map_err(failed)?;
    let error = report.get("error").and_then(Value::as_str).map(js_trim);
    if let Some(error) = error.filter(|error| !error.is_empty()) {
        let why = utf16_prefix(error, MAX_ERROR_LENGTH);
        let hours = setup.interval_in_hours.min(FAILED_SCAN_RETRY_IN_HOURS);
        let next = now + Duration::hours(hours);
        record_failed_scan(service, pool, scan, FAILED, why, Some(next), now).await;
        return Ok(ScanOutcome::NotRead(why.to_string()));
    }

    let drafts = get_shadow_drafts_for_store(pool, project_id, data_store_id).await;
    let reader = ReportReader {
        is_known_data_type: &|id| {
            built_in_data_type(id).is_some() || setup.custom_types.contains_key(id)
        },
        is_proven_draft: &|key| drafts.iter().any(|draft| draft.key == key),
        // Only a cluster says how exposed it is with its scan.
        reads_posture: exposure_check_of(&kind) == ExposureCheck::Endpoint,
        now,
    };
    let Some(result) = report.get("result").and_then(|result| reader.read(result)) else {
        tracing::warn!("Data Security: what probe {probe_id} sent of store {data_store_id} is not a content scan's result.");
        return Ok(ScanOutcome::NotScanned);
    };
    let findings = record_content_scan(service, pool, scan, &setup, &result, now).await?;
    queue_evaluation(pool, project_id).await;
    Ok(ScanOutcome::Read {
        tables: result.objects_read,
        findings,
    })
}

/// When the probe says its scan started: within the last day, or now.
fn read_started_at(value: Option<&Value>, now: DateTime<Utc>) -> DateTime<Utc> {
    value
        .and_then(Value::as_str)
        .and_then(date_parse)
        .and_then(DateTime::from_timestamp_millis)
        .filter(|at| *at <= now && *at >= now - Duration::hours(MAX_SCAN_AGE_IN_HOURS))
        .unwrap_or(now)
}

/// Reads a scan's result as a probe sends it (`readProbeScanResult`).
struct ReportReader<'a> {
    is_known_data_type: &'a (dyn Fn(&str) -> bool + Sync),
    /// Whether a draft of this key was given to the scan.
    is_proven_draft: &'a (dyn Fn(&str) -> bool + Sync),
    reads_posture: bool,
    now: DateTime<Utc>,
}

impl ReportReader<'_> {
    /// The result, none when it is not one.
    fn read(&self, value: &Value) -> Option<ContentScanResult> {
        let raw = value.as_object()?;
        Some(ContentScanResult {
            locations: list(raw, "locations")
                .iter()
                .take(MAX_LOCATIONS)
                .filter_map(|location| self.location(location))
                .collect(),
            read_log: texts(
                raw,
                "readLog",
                MAX_READ_LOG_ENTRIES,
                MAX_READ_LOG_ENTRY_LENGTH,
            ),
            objects_read: count(raw, "objectsRead"),
            rows_read: count(raw, "rowsRead"),
            bytes_read: count(raw, "bytesRead"),
            warnings: texts(raw, "warnings", MAX_NOTES, MAX_NOTE_LENGTH),
            fingerprints: self.fingerprints(raw),
            plaintext_password_fields: texts(
                raw,
                "plaintextPasswordFields",
                MAX_NOTES,
                MAX_NOTE_LENGTH,
            ),
            sensitive_records: raw
                .get("sensitiveRecords")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .take(MAX_LOCATIONS)
                .filter_map(|(place, records)| {
                    let place = utf16_prefix(place, MAX_LOCATION_LENGTH).to_string();
                    Some((place, read_records(records)?))
                })
                .collect(),
            estimated_records: raw.get("estimatedRecords").and_then(read_records),
            has_unread: false,
            is_complete: is_true(raw, "isComplete"),
            next_state: read_next_state(raw.get("nextState")),
            posture: raw
                .get("posture")
                .filter(|_| self.reads_posture)
                .and_then(|posture| read_posture(posture, self.now)),
            unplaced_fields: raw
                .get("unplacedFields")
                .map(read_unplaced_fields)
                .unwrap_or_default(),
            shadow_counts: raw
                .get("shadowCounts")
                .map(|counts| read_shadow_counts(counts, self.is_proven_draft))
                .unwrap_or_default(),
        })
    }

    /// One place and what was found there; none where nothing the project knows was.
    fn location(&self, value: &Value) -> Option<LocationFindings> {
        let raw = value.as_object()?;
        let name = raw.get("location")?.as_str().filter(|it| !it.is_empty())?;
        let classifications: Vec<FieldClassification> = list(raw, "classifications")
            .iter()
            .take(MAX_CLASSIFICATIONS_PER_LOCATION)
            .filter_map(|classification| self.classification(classification))
            .collect();
        (!classifications.is_empty()).then_some(LocationFindings {
            location: utf16_prefix(name, MAX_LOCATION_LENGTH).to_string(),
            location_kind: DataStoreLocationKind::named(raw.get("locationKind")?.as_str()?)?,
            classifications,
            sample_records: None,
        })
    }

    fn classification(&self, value: &Value) -> Option<FieldClassification> {
        let raw = value.as_object()?;
        let data_type_id = raw.get("dataTypeId")?.as_str().filter(|id| {
            utf16_len(id) <= MAX_DATA_TYPE_ID_LENGTH && (self.is_known_data_type)(id)
        })?;
        let confidence = DataConfidence::deserialize(raw.get("confidence")?).ok()?;
        let value_count = count(raw, "valueCount") as usize;
        let values_with_match = value_count.min(count(raw, "valuesWithMatch") as usize);
        Some(FieldClassification {
            found: DataTypeTallyJson {
                data_type_id: data_type_id.to_string(),
                match_count: count(raw, "matchCount"),
                test_value_count: count(raw, "testValueCount"),
                confidence,
                masked_samples: texts(
                    raw,
                    "maskedSamples",
                    MAX_MASKED_SAMPLES,
                    MAX_MASKED_SAMPLE_LENGTH,
                ),
                distinct_values: count(raw, "distinctValues"),
                distinct_values_capped: is_true(raw, "distinctValuesCapped"),
            },
            match_ratio: if value_count > 0 {
                values_with_match as f64 / value_count as f64
            } else {
                0.0
            },
            value_count,
            values_with_match,
            is_free_text: is_true(raw, "isFreeText"),
            name_hinted: is_true(raw, "nameHinted"),
            found_by_name: is_true(raw, "foundByName"),
            found_by_model: is_true(raw, "foundByModel"),
            found_by_context: is_true(raw, "foundByContext"),
            matched_value_indexes: None,
        })
    }

    fn fingerprints(&self, raw: &Map<String, Value>) -> BTreeMap<String, Vec<u16>> {
        raw.get("fingerprints")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter(|(id, _)| (self.is_known_data_type)(id))
            .filter_map(|(id, slots)| Some((id.clone(), read_fingerprint(slots)?)))
            .take(MAX_FINGERPRINTED_DATA_TYPES)
            .collect()
    }
}

/// An estimate of records; none where it is not a number of them.
fn read_records(value: &Value) -> Option<i64> {
    let records = value.as_f64().filter(|records| *records >= 0.0)?;
    Some(records.round().min(MAX_RECORDS) as i64)
}

/// The 16 bits of every slot; none where that is not what it is (`isFingerprint`).
fn read_fingerprint(value: &Value) -> Option<Vec<u16>> {
    value
        .as_array()
        .filter(|slots| slots.len() == FINGERPRINT_SLOTS)?
        .iter()
        .map(|slot| u16::try_from(slot.as_u64()?).ok())
        .collect()
}

/// Where the next scan goes on, and its search for names and addresses: the names of tables, and
/// nothing else a probe could put in a store's state (`readProbeModelTurn`).
fn read_next_state(value: Option<&Value>) -> Option<Map<String, Value>> {
    let mut state = Map::new();
    ScanPlaces::read(value?.as_object()).write_to(&mut state);
    Some(state).filter(|state| !state.is_empty())
}

/// How exposed a search cluster is, as a probe found it (`readProbePosture`). A probe sees it from
/// inside the customer's network, so it never says that the internet reaches the cluster: only
/// whether whoever reaches it needs credentials, and that where nobody reads it without them,
/// nobody on the internet does either.
fn read_posture(value: &Value, now: DateTime<Utc>) -> Option<Map<String, Value>> {
    let raw = value.as_object()?;
    let mut facts = Map::from_iter([
        (
            "readAt".to_string(),
            json!(now.to_rfc3339_opts(SecondsFormat::Millis, true)),
        ),
        ("readFrom".to_string(), json!("Network")),
    ]);
    for fact in PROBE_POSTURE_FACTS {
        if let Some(said) = raw.get(fact).filter(|it| it.is_boolean() || it.is_null()) {
            facts.insert(fact.to_string(), said.clone());
        }
    }
    for (anonymous, public) in [
        ("anonymousRead", "publicRead"),
        ("anonymousWrite", "publicWrite"),
    ] {
        let is_refused = facts.get(anonymous) == Some(&Value::Bool(false));
        facts.insert(public.to_string(), json!(is_refused.then_some(false)));
    }
    for fact in NEVER_KNOWN_TO_A_PROBE {
        facts.insert(fact.to_string(), Value::Null);
    }
    if raw.get("minimumTlsVersion") == Some(&Value::Null) {
        facts.insert("minimumTlsVersion".to_string(), Value::Null);
    }
    let mut unknowable = NEVER_KNOWN_TO_A_PROBE.to_vec();
    for said in list(raw, "unknowableFacts") {
        let known = MAYBE_NOT_KNOWN_TO_A_PROBE
            .into_iter()
            .find(|fact| said == *fact && facts.get(*fact) == Some(&Value::Null));
        unknowable.extend(known.filter(|fact| !unknowable.contains(fact)));
    }
    facts.insert("unknowableFacts".to_string(), json!(unknowable));
    Some(facts)
}

fn list<'a>(raw: &'a Map<String, Value>, key: &str) -> &'a [Value] {
    raw.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The first texts of a list that are none empty, each held to a length (`readStrings`).
fn texts(raw: &Map<String, Value>, key: &str, most: usize, longest: usize) -> Vec<String> {
    list(raw, key)
        .iter()
        .filter_map(Value::as_str)
        .filter(|text| !text.is_empty())
        .take(most)
        .map(|text| utf16_prefix(text, longest).to_string())
        .collect()
}

/// How many of something: a whole number, held to [`MAX_COUNT`] (`readCount`).
fn count(raw: &Map<String, Value>, key: &str) -> u64 {
    raw.get(key)
        .and_then(Value::as_f64)
        .filter(|count| *count > 0.0)
        .map_or(0, |count| count.floor().min(MAX_COUNT) as u64)
}

fn is_true(raw: &Map<String, Value>, key: &str) -> bool {
    raw.get(key) == Some(&Value::Bool(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(value: &Value, reads_posture: bool) -> Option<ContentScanResult> {
        ReportReader {
            is_known_data_type: &|id| id == "email-address",
            is_proven_draft: &|key| key == "draft-1",
            reads_posture,
            now: DateTime::UNIX_EPOCH,
        }
        .read(value)
    }

    fn found(result: &ContentScanResult) -> &FieldClassification {
        &result.locations[0].classifications[0]
    }

    #[test]
    fn what_is_no_result_is_read_as_none() {
        for value in [json!(null), json!([]), json!("a scan"), json!(3)] {
            assert!(read(&value, false).is_none(), "{value}");
        }
        assert!(read(&json!({}), false).is_some_and(|result| result.locations.is_empty()));
    }

    #[test]
    fn only_what_the_project_knows_is_kept_and_every_number_is_held() -> Result<(), String> {
        let classification = |id: &str, confidence: &str| {
            json!({
                "dataTypeId": id, "confidence": confidence, "matchCount": 7.9,
                "testValueCount": -1, "valueCount": 10, "valuesWithMatch": 40,
                "distinctValues": 1e12, "distinctValuesCapped": "yes", "nameHinted": true,
                "maskedSamples": ["", "k***@example.com", 3, "a".repeat(200), "b", "c"],
                "foundByModel": true, "foundByContext": 1, "matchRatio": 400,
            })
        };
        let result = read(
            &json!({
                "locations": [
                    { "location": "shop.people.email", "locationKind": "Column", "classifications": [
                        classification("made-up-type", "High"),
                        classification("email-address", "Certain"),
                        classification("email-address", "High"),
                    ] },
                    { "location": "shop.people.note", "locationKind": "Column",
                      "classifications": [classification("made-up-type", "High")] },
                    { "location": "shop.people.shelf", "locationKind": "Shelf",
                      "classifications": [classification("email-address", "High")] },
                    { "location": "", "locationKind": "Column",
                      "classifications": [classification("email-address", "High")] },
                    "shop.people.name",
                ],
                "readLog": ["shop.people", "", 5],
                "estimatedRecords": 12.6,
                "isComplete": "true",
                "shadowCounts": {
                    "draft-1": { "fields": 2, "values": 9, "matched": 4 },
                    "draft-2": { "fields": 2, "values": 9, "matched": 4 },
                },
            }),
            false,
        )
        .ok_or("no result")?;
        assert_eq!(result.locations.len(), 1);
        assert_eq!(result.locations[0].location, "shop.people.email");
        assert_eq!(result.locations[0].classifications.len(), 1);
        let found = found(&result);
        assert_eq!(found.found.match_count, 7);
        assert_eq!(found.found.test_value_count, 0);
        assert_eq!(found.found.distinct_values, 1_000_000_000);
        assert!(!found.found.distinct_values_capped);
        assert_eq!((found.value_count, found.values_with_match), (10, 10));
        assert!((found.match_ratio - 1.0).abs() < f64::EPSILON);
        assert_eq!(found.found.masked_samples.len(), 3);
        assert_eq!(found.found.masked_samples[0], "k***@example.com");
        assert_eq!(found.found.masked_samples[1].len(), 96);
        assert!(found.name_hinted && found.found_by_model && !found.found_by_context);
        assert_eq!(result.read_log, ["shop.people"]);
        assert_eq!(result.estimated_records, Some(13));
        assert!(!result.is_complete);
        assert_eq!(result.shadow_counts.keys().collect::<Vec<_>>(), ["draft-1"]);
        Ok(())
    }

    #[test]
    fn a_fingerprint_is_every_slot_of_a_data_type_the_project_knows() -> Result<(), String> {
        let slots = |bits: u32| Value::from(vec![bits; FINGERPRINT_SLOTS]);
        let kept = |fingerprints: Value| {
            read(&json!({ "fingerprints": fingerprints }), false)
                .map(|result| result.fingerprints)
                .ok_or("no result")
        };
        let read = kept(json!({ "email-address": slots(65_535), "made-up-type": slots(1) }))?;
        assert_eq!(read.keys().collect::<Vec<_>>(), ["email-address"]);
        assert_eq!(read["email-address"], vec![65_535; FINGERPRINT_SLOTS]);
        for refused in [json!([1, 2, 3]), slots(65_536), json!("1,2,3")] {
            assert!(kept(json!({ "email-address": refused }))?.is_empty());
        }
        Ok(())
    }

    #[test]
    fn of_a_stores_state_a_probe_says_only_where_the_next_scan_goes_on() -> Result<(), String> {
        let state = |value: Value| {
            read(&json!({ "nextState": value }), false)
                .map(|result| result.next_state.map(Value::Object))
                .ok_or("no result")
        };
        let resumed = json!({ "model": { "resumeAt": "shop.people" } });
        assert_eq!(
            state(
                json!({ "model": { "resumeAt": "shop.people", "more": 1 }, "plaintextPasswordFields": [] })
            )?,
            Some(resumed)
        );
        let resumed = json!({ "resumeAt": "shop.orders", "model": { "resumeAt": "shop.people" } });
        assert_eq!(state(resumed.clone())?, Some(resumed));
        let resumed = json!({ "resumeAt": "shop.orders" });
        assert_eq!(
            state(json!({ "resumeAt": "shop.orders", "containers": {} }))?,
            Some(resumed)
        );
        let resumed = json!({ "resumeAt": "shop.orders", "part": { "passed": 3, "all": 40 } });
        assert_eq!(state(resumed.clone())?, Some(resumed));
        assert_eq!(state(json!({ "model": {}, "resumeAt": 4 }))?, None);
        assert_eq!(state(json!("shop.people"))?, None);
        Ok(())
    }

    #[test]
    fn a_probe_never_says_that_the_internet_reaches_a_cluster() -> Result<(), String> {
        let sent = json!({ "posture": {
            "readAt": "2026-01-01T00:00:00.000Z",
            "readFrom": "Internet",
            "anonymousRead": true,
            "anonymousWrite": null,
            "encryptionInTransitEnforced": false,
            "publicRead": true,
            "publicNetworkAccess": true,
            "minimumTlsVersion": null,
            "unknowableFacts": ["anonymousWrite", "minimumTlsVersion", "anonymousRead", 4],
        } });
        let posture = read(&sent, true).and_then(|result| result.posture);
        assert_eq!(
            posture.map(Value::Object).ok_or("no posture")?,
            json!({
                "readAt": "1970-01-01T00:00:00.000Z",
                "readFrom": "Network",
                "anonymousRead": true,
                "anonymousWrite": null,
                "encryptionInTransitEnforced": false,
                "publicRead": null,
                "publicWrite": null,
                "publicNetworkAccess": null,
                "openToAllAddresses": null,
                "minimumTlsVersion": null,
                "unknowableFacts": [
                    "publicNetworkAccess", "openToAllAddresses", "anonymousWrite", "minimumTlsVersion",
                ],
            })
        );
        // Nobody without credentials means nobody on the internet either.
        let refused = json!({ "posture": { "anonymousRead": false, "anonymousWrite": false } });
        let posture = read(&refused, true).and_then(|result| result.posture);
        let posture = posture.ok_or("no posture")?;
        assert_eq!(posture["publicRead"], json!(false));
        assert_eq!(posture["publicWrite"], json!(false));
        // A database's scan says nothing of it.
        assert!(read(&sent, false).is_some_and(|result| result.posture.is_none()));
        Ok(())
    }

    #[test]
    fn a_scan_started_within_the_last_day_or_now() {
        let now = DateTime::UNIX_EPOCH + Duration::days(20_000);
        let iso = |at: DateTime<Utc>| json!(at.to_rfc3339_opts(SecondsFormat::Millis, true));
        let earlier = now - Duration::minutes(4);
        assert_eq!(read_started_at(Some(&iso(earlier)), now), earlier);
        for other in [
            iso(now + Duration::minutes(1)),
            iso(now - Duration::hours(25)),
            json!("yesterday"),
            json!(5),
        ] {
            assert_eq!(read_started_at(Some(&other), now), now, "{other}");
        }
        assert_eq!(read_started_at(None, now), now);
    }
}
