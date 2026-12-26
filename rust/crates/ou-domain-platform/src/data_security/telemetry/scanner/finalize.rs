//! Unplaced attribute selection, scan finalization, and background job entrypoints.

use super::sampling::*;
use super::*;
use crate::data_security::content_scan::findings::{record_telemetry_scan, ScanOf};
use crate::data_security::content_scan::model_files::{
    create_server_model_context, recognize_fields_async,
};
use crate::data_security::content_scan::sampler::ContentScanResult;
use crate::data_security::content_scan::setup::{scan_setup, ScanSetup};
use crate::data_security::data_type_proving::get_telemetry_shadow_detectors;
use crate::data_security::discovery::{ensure_telemetry_store, TelemetryOwner};
use crate::data_security::integrations::on_new_telemetry_findings;
use crate::data_security::jobs::queue_evaluation;
use crate::data_security::rum_session_places::RUM_SESSION_TAGS_PREFIX;
use crate::data_security::telemetry::sample_record::{
    finding_sample_record_key, MAX_FINDING_SAMPLE_RECORDS,
};
use crate::data_security::telemetry_scrub_coverage::{
    is_finding_scrubbed, scrub_coverage, ScrubCoverage, TelemetryFindingReference,
};
use crate::data_security::telemetry_scrub_target::METRIC_NAME_LOCATION;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_data_classifier::content_fields::{
    DataStoreLocationKind, FindingSampleRecord, LocationFindings,
};
use ou_data_classifier::field_classifier::{classify_field_with, FieldOptions, ModelRecognitions};
use ou_data_classifier::ner_model::{get_model_warnings, BudgetScope, RecognitionMap};
use ou_data_classifier::shadow_count::{
    count_shadow_field, shadow_store_key, ShadowCounts, ShadowDetector,
};
use ou_data_classifier::unplaced_fields::{
    describe_unplaced_field, UnplacedField, MAX_UNPLACED_FIELDS_PER_SCAN,
};
use ou_data_classifier::FieldValue;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::ai_tool_services::restricted_ai_services;
use ou_workers::cron::hash_cron_job_name;
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Map};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

pub(super) fn sample_records_by_data_type(
    classifications: &[ou_data_classifier::FieldClassification],
    records: Option<&[Option<FindingSampleRecord>]>,
    value_count: usize,
) -> BTreeMap<String, Vec<FindingSampleRecord>> {
    let mut by_type = BTreeMap::new();
    let Some(records) = records.filter(|r| r.len() == value_count) else {
        return by_type;
    };
    for classification in classifications {
        let mut kept = Vec::new();
        let mut seen = HashSet::new();
        for &idx in classification
            .matched_value_indexes
            .as_deref()
            .unwrap_or(&[])
        {
            if kept.len() >= MAX_FINDING_SAMPLE_RECORDS {
                break;
            }
            let Some(Some(rec)) = records.get(idx) else {
                continue;
            };
            if seen.insert(finding_sample_record_key(rec)) {
                kept.push(rec.clone());
            }
        }
        by_type.insert(classification.found.data_type_id.clone(), kept);
    }
    by_type
}

pub(super) const MAX_UNPLACED_ATTRIBUTES_PER_SERVICE: usize = 50;

pub(super) const TELEMETRY_ATTRIBUTE_BASES: &[&str] = &[
    "attributes.",
    "logs.attributes.",
    "spans.attributes.",
    "sessions.attributes.",
    RUM_SESSION_TAGS_PREFIX,
    "sessions.identifiedUserTraits.",
];

pub(super) const CONVENTION_ATTRIBUTE_NAMESPACES: &[&str] = &[
    "oneuptime",
    "otel",
    "telemetry",
    "service",
    "deployment",
    "host",
    "os",
    "process",
    "container",
    "k8s",
    "cloud",
    "faas",
    "aws",
    "azure",
    "gcp",
    "heroku",
    "device",
    "browser",
    "webengine",
    "code",
    "thread",
    "log",
    "http",
    "url",
    "net",
    "network",
    "server",
    "client",
    "user_agent",
    "rpc",
    "db",
    "messaging",
    "exception",
    "error",
    "event",
    "gen_ai",
    "feature_flag",
    "tls",
    "dns",
    "system",
    "process_runtime",
    "jvm",
    "nodejs",
    "v8js",
    "go",
    "dotnet",
];

pub(super) fn get_telemetry_attribute_key(location: &str) -> Option<&str> {
    let mut key: Option<&str> = None;
    for base in TELEMETRY_ATTRIBUTE_BASES {
        if let Some(rest) = location.strip_prefix(base) {
            key = Some(rest);
            break;
        }
    }
    if key.is_none() {
        if let Some(after_events) = location.strip_prefix("events.") {
            if let Some(dot) = after_events.find('.') {
                key = Some(&after_events[dot + 1..]);
            }
        }
    }
    if let Some(k) = key {
        let stripped = k.strip_prefix("resource.").unwrap_or(k);
        if !stripped.is_empty() {
            return Some(stripped);
        }
    }
    None
}

pub(super) fn is_convention_attribute_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    let namespace = lower.split('.').next().unwrap_or("");
    CONVENTION_ATTRIBUTE_NAMESPACES.contains(&namespace)
}

pub(super) fn describe_unplaced_attribute(
    location: &str,
    location_kind: DataStoreLocationKind,
    values: &[FieldValue],
    neighbours: &[&str],
) -> Option<UnplacedField> {
    let is_attribute = location_kind == DataStoreLocationKind::Attribute
        || (location_kind == DataStoreLocationKind::Field && location != METRIC_NAME_LOCATION);
    if !is_attribute {
        return None;
    }
    if let Some(key) = get_telemetry_attribute_key(location) {
        if is_convention_attribute_key(key) {
            return None;
        }
    }
    describe_unplaced_field(location, values, neighbours, location_kind.as_str())
}

pub(super) fn share_unplaced_attributes(
    stores: &[Vec<UnplacedField>],
    max: usize,
) -> Vec<Vec<UnplacedField>> {
    let mut queues: Vec<std::collections::VecDeque<UnplacedField>> = stores
        .iter()
        .map(|fields| {
            let mut sorted = fields.clone();
            sorted.sort_by(|a, b| {
                b.value_count
                    .cmp(&a.value_count)
                    .then_with(|| a.location.cmp(&b.location))
            });
            std::collections::VecDeque::from(sorted)
        })
        .collect();
    let mut shared: Vec<Vec<UnplacedField>> = vec![Vec::new(); stores.len()];
    let mut given = 0usize;
    let mut any_left = true;
    while any_left && given < max {
        any_left = false;
        for index in 0..queues.len() {
            if given >= max {
                break;
            }
            let Some(next) = queues[index].pop_front() else {
                continue;
            };
            any_left = true;
            if shared[index].len() < MAX_UNPLACED_FIELDS_PER_SCAN {
                shared[index].push(next);
                given += 1;
            }
        }
    }
    shared
}

pub(super) fn share_unplaced_attributes_by_owner(scans: &mut [TelemetryStoreScan]) {
    let mut by_owner: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, scan) in scans.iter().enumerate() {
        by_owner
            .entry(scan.service_id.to_lowercase())
            .or_default()
            .push(index);
    }
    for indices in by_owner.values() {
        let inputs: Vec<Vec<UnplacedField>> = indices
            .iter()
            .map(|&idx| scans[idx].result.unplaced_fields.clone())
            .collect();
        let shared = share_unplaced_attributes(&inputs, MAX_UNPLACED_ATTRIBUTES_PER_SERVICE);
        for (&idx, chosen) in indices.iter().zip(shared) {
            scans[idx].result.unplaced_fields = chosen;
        }
    }
}

/// The order in which the names-and-addresses model reads the stores called `names`
/// (`orderStoresForModel`), as their places in it. Its minute is enough for some of the stores of
/// a busy project: each hour has an order of its own, so that every store's turn comes.
pub(super) fn order_for_model(names: &[String], until: DateTime<Utc>) -> Vec<usize> {
    let hour = until.timestamp().div_euclid(3_600);
    let mut order: Vec<(u32, usize)> = names
        .iter()
        .enumerate()
        .map(|(place, name)| (hash_cron_job_name(&format!("{hour}:{name}")), place))
        .collect();
    order.sort_unstable();
    order.into_iter().map(|(_, place)| place).collect()
}

/// What the names-and-addresses model finds in the free text of each of `samples`: nothing of any
/// without the model (`recognizeSample`).
pub(super) async fn recognize_samples(
    samples: &[StoreSample],
    setup: &ScanSetup,
    until: DateTime<Utc>,
) -> Vec<Option<RecognitionMap>> {
    let mut found: Vec<Option<RecognitionMap>> = samples.iter().map(|_| None).collect();
    if setup.model.is_none() {
        return found;
    }
    let names: Vec<String> = samples.iter().map(StoreSample::name).collect();
    for place in order_for_model(&names, until) {
        let sample = &samples[place];
        let fields: Vec<(String, Vec<FieldValue>, bool)> = sample
            .collector
            .fields()
            .iter()
            .map(|field| {
                let path = field.path.to_string();
                let is_body =
                    sample.location_kinds.get(&path) == Some(&DataStoreLocationKind::Body);
                (path, field.values.clone(), is_body)
            })
            .collect();
        found[place] = recognize_fields_async(setup.model.as_ref(), &names[place], fields).await;
    }
    found
}

/// What was read of a store, by the name of the service or the application it belongs to.
fn read_log(
    sample: &StoreSample,
    owner_name: Option<&str>,
    window: TelemetryReadWindow,
) -> Vec<String> {
    let noun = if sample.is_rum_application {
        "RUM application"
    } else {
        "service"
    };
    let owner = match owner_name {
        Some(name) => format!("{noun} \"{name}\" ({})", sample.owner_id),
        None => format!("{noun} {}", sample.owner_id),
    };
    let iso = |at: DateTime<Utc>| at.to_rfc3339_opts(SecondsFormat::Millis, true);
    let written = format!(
        "written between {} and {}",
        iso(window.since),
        iso(window.until)
    );
    let line = |read: &SourceRead| {
        let (label, in_window) = (read.label, read.records_in_window);
        let Some(metrics) = read.metrics_read else {
            return format!(
                "{owner}: read the {} newest {label} of the {in_window} {written}.",
                read.records_read
            );
        };
        let new_ones = match sample.new_metrics_read {
            0 => String::new(),
            count => format!("{count} new, "),
        };
        let extra = match sample.extra_metric_reads {
            0 => String::new(),
            count => format!(", {count} with reads that other services left"),
        };
        format!(
            "{owner}: read {} {label}, one of each series, of {metrics} of its metrics (its busiest, {new_ones}others in turn{extra}), of the {in_window} {written}.",
            read.records_read
        )
    };
    sample
        .reads
        .iter()
        .take(MAX_READ_LOG_ENTRIES)
        .map(line)
        .collect()
}

/// What a scan found in the sample of a store, in which the names-and-addresses model found
/// `recognitions` (`toResult`).
///
/// The result keeps no fingerprints of the values: a service's logs, traces and metrics hold the
/// same ones, and would each be called a copy of the others. Nor does it say how many records the
/// store holds, as only those of the last hour are counted.
pub(super) fn finalize_sample(
    sample: StoreSample,
    owner_name: Option<&str>,
    window: TelemetryReadWindow,
    setup: &ScanSetup,
    recognitions: Option<RecognitionMap>,
    shadow_detectors: &[ShadowDetector],
) -> ContentScanResult {
    let read_log = read_log(&sample, owner_name, window);
    let mut locations: Vec<LocationFindings> = Vec::new();
    let mut shadow_counts = ShadowCounts::new();
    let mut unplaced_fields: Vec<UnplacedField> = Vec::new();
    let fields = sample.collector.fields();
    // In the order in which the scan met them: OneUptime AI is told of the first ones.
    let neighbours: Vec<String> = fields.iter().map(|field| field.path.to_string()).collect();
    let neighbours: Vec<&str> = neighbours.iter().map(String::as_str).collect();

    for field in fields {
        let path = field.path.to_string();
        let location_kind = sample
            .location_kinds
            .get(&path)
            .copied()
            .unwrap_or(DataStoreLocationKind::Attribute);
        let field_options = FieldOptions {
            max_matched_value_indexes: MAX_FINDING_SAMPLE_RECORDS,
            recognitions: recognitions.as_ref().map(|r| r as &dyn ModelRecognitions),
            read_with_model: location_kind == DataStoreLocationKind::Body,
        };
        count_shadow_field(&mut shadow_counts, shadow_detectors, &path, &field.values);
        let classifications =
            classify_field_with(&path, &field.values, &setup.scanner, &field_options);
        if !classifications.is_empty() {
            let sample_records = sample_records_by_data_type(
                &classifications,
                sample.records_by_location.get(&path).map(Vec::as_slice),
                field.values.len(),
            );
            locations.push(LocationFindings {
                location: path,
                location_kind,
                classifications,
                sample_records: Some(sample_records),
            });
            continue;
        }

        if let Some(unplaced) =
            describe_unplaced_attribute(&path, location_kind, &field.values, &neighbours)
        {
            unplaced_fields.push(unplaced);
        }
    }

    let model_warnings = get_model_warnings(setup.model.as_ref(), &sample.name());
    let mut warnings = sample.warnings;
    let mut is_complete = sample.is_complete;
    if sample.too_many_locations {
        is_complete = false;
        warnings.push(warnings::too_many_attributes());
    }
    if sample.out_of_budget {
        is_complete = false;
        warnings.push(warnings::SAMPLE_OUT_OF_BUDGET.to_string());
    }
    warnings.extend(model_warnings);

    let next_state = sample.metric_cursor.map(|cursor| {
        let mut state = Map::new();
        state.insert(METRIC_ROTATION_CURSOR_STATE_KEY.to_string(), json!(cursor));
        state
    });

    ContentScanResult {
        locations,
        read_log,
        objects_read: sample.reads.len() as u64,
        rows_read: sample.rows_read,
        bytes_read: sample.bytes_read,
        warnings,
        is_complete,
        next_state,
        unplaced_fields,
        shadow_counts: if shadow_detectors.is_empty() {
            BTreeMap::new()
        } else {
            shadow_counts
        },
        ..ContentScanResult::default()
    }
}

/// Takes out of `result` what was found at a place that `exclusions` name: one excluded while the
/// scan was running.
pub(super) fn leave_out(result: &mut ContentScanResult, exclusions: &[String]) {
    let is_kept = |location: &str| !is_excluded_location(location, exclusions);
    result.locations.retain(|found| is_kept(&found.location));
    result
        .unplaced_fields
        .retain(|field| is_kept(&field.location));
}

/// Scans one project's ClickHouse telemetry over `[since, until]` (`scanProjectTelemetry`).
#[allow(clippy::too_many_arguments)]
pub async fn scan_project_telemetry(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    sample_size: usize,
    since: DateTime<Utc>,
    until: DateTime<Utc>,
    setup: &ScanSetup,
    left_out: &TelemetryLeftOut,
    metric_cursors: &HashMap<String, u64>,
) -> Vec<TelemetryStoreScan> {
    let earliest = until - Duration::hours(TELEMETRY_SCAN_MAX_WINDOW_IN_HOURS);
    let effective_since = since.max(earliest);
    if effective_since >= until {
        return Vec::new();
    }

    let per_owner_limit = sample_size
        .max(1)
        .min(if setup.limits.max_rows_per_table > 0 {
            setup.limits.max_rows_per_table
        } else {
            TELEMETRY_SCAN_MAX_SAMPLE_PER_OWNER
        })
        .min(TELEMETRY_SCAN_MAX_SAMPLE_PER_OWNER);
    let max_owners = TELEMETRY_SCAN_MAX_OWNERS_PER_SIGNAL.min(if setup.limits.max_tables > 0 {
        setup.limits.max_tables
    } else {
        TELEMETRY_SCAN_MAX_OWNERS_PER_SIGNAL
    });
    let bytes_left = if setup.limits.max_bytes_total > 0 {
        setup.limits.max_bytes_total
    } else {
        DEFAULT_BYTES_PER_SCAN
    };

    let restricted_services: Option<HashSet<String>> = match restricted_ai_services(
        pool, project_id,
    )
    .await
    {
        Ok(services) => Some(services.iter().map(Uuid::to_string).collect()),
        Err(error) => {
            tracing::warn!(
                %project_id,
                %error,
                "DataSecurity: could not read which AI conversations of project are restricted; its spans are not sampled this time"
            );
            None
        }
    };

    let has_restricted_lookup = restricted_services.is_some();
    let restricted_set = restricted_services.unwrap_or_default();
    let reads_rum = has_rum_applications(pool, project_id).await;
    let is_read = |source: TelemetrySampleSource| -> bool {
        if !reads_rum && source.definition().owner != SampleOwner::Service {
            return false;
        }
        !(!has_restricted_lookup && source.is_service_spans())
    };

    let mut listed_with: HashMap<TelemetrySampleSource, Vec<TelemetrySampleSource>> =
        HashMap::new();
    for group in SOURCES_LISTED_TOGETHER {
        let active: Vec<TelemetrySampleSource> =
            group.iter().copied().filter(|&s| is_read(s)).collect();
        if let Some((&first, later)) = active.split_first() {
            if !later.is_empty() {
                listed_with.insert(first, later.to_vec());
            }
        }
    }

    let mut state = ScanState {
        window: TelemetryReadWindow {
            project_id,
            since: effective_since,
            until,
        },
        setup,
        per_owner_limit,
        max_owners,
        bytes_left,
        stores: Vec::new(),
        store_index: HashMap::new(),
        left_out,
        metric_names_as_keys: HashMap::new(),
        metric_cursors,
        listed_with,
        owners_listed: HashMap::new(),
    };

    for source_kind in TelemetrySampleSource::ALL {
        if !is_read(source_kind) {
            continue;
        }
        if Utc::now() >= setup.limits.deadline || state.bytes_left == 0 {
            tracing::warn!(
                %project_id,
                source = source_kind.as_str(),
                "DataSecurity: telemetry scan stopped before reading remaining sources (out of time or bytes)"
            );
            break;
        }
        let def = source_kind.definition();
        if source_kind == TelemetrySampleSource::Metrics {
            sample_metrics(clickhouse, def, &mut state).await;
        } else {
            sample_source(clickhouse, def, &mut state, &restricted_set).await;
        }
    }

    let owners = read_owners(pool, project_id, &state.stores).await;
    let shadow_detectors_by_store =
        get_telemetry_shadow_detectors(pool, project_id, &setup.allowed_values).await;
    let window = state.window;
    let samples: Vec<StoreSample> = state.stores.into_iter().map(|(_, sample)| sample).collect();
    let recognized = recognize_samples(&samples, setup, window.until).await;
    let mut scans: Vec<TelemetryStoreScan> = Vec::with_capacity(samples.len());
    for (mut sample, recognitions) in samples.into_iter().zip(recognized) {
        if owners.is_gone(&sample) {
            sample.warn(warnings::owner_gone(sample.is_rum_application));
        }
        let service_id = sample.owner_id.clone();
        let store_kind = sample.kind;
        let service_name = owners.name_of(&sample);
        let store_key = shadow_store_key(store_kind, &service_id);
        let detectors = shadow_detectors_by_store
            .get(&store_key)
            .map_or(&[][..], Vec::as_slice);
        let result = finalize_sample(
            sample,
            service_name.as_deref(),
            window,
            setup,
            recognitions,
            detectors,
        );
        scans.push(TelemetryStoreScan {
            service_id,
            service_name,
            kind: store_kind,
            result,
        });
    }
    share_unplaced_attributes_by_owner(&mut scans);
    scans
}

// ============================================================================
// Job Entrypoint (`DataSecurityRunner.scanTelemetry`)
// ============================================================================

/// Summary returned by [`scan_project_telemetry_job`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TelemetryScanOutcome {
    pub stores_scanned: usize,
    pub findings_written: u64,
    pub findings_created: u64,
}

pub(super) async fn mark_scrubbed(
    pool: &PgPool,
    data_store_id: Uuid,
    store_kind: &str,
    coverage: &ScrubCoverage,
    service_id: &str,
) {
    let rows = match sqlx::query(
        r#"SELECT "_id", "dataTypeId", "location", "isScrubbed", "isFoundByContext", "isFoundByModel"
           FROM "DataStoreFinding"
           WHERE "dataStoreId" = $1 AND "deletedAt" IS NULL
           LIMIT 2000"#,
    )
    .bind(data_store_id)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                %data_store_id,
                %error,
                "DataSecurity: could not read telemetry findings to update scrub status"
            );
            return;
        }
    };

    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let data_type_id = row
            .try_get::<Option<String>, _>("dataTypeId")
            .ok()
            .flatten()
            .unwrap_or_default();
        let location = row
            .try_get::<Option<String>, _>("location")
            .ok()
            .flatten()
            .unwrap_or_default();
        if data_type_id.is_empty() || location.is_empty() {
            continue;
        }
        let was_scrubbed = row
            .try_get::<Option<bool>, _>("isScrubbed")
            .ok()
            .flatten()
            .unwrap_or(false);
        let is_found_by_context = row
            .try_get::<Option<bool>, _>("isFoundByContext")
            .ok()
            .flatten();
        let is_found_by_model = row
            .try_get::<Option<bool>, _>("isFoundByModel")
            .ok()
            .flatten();
        let scrubbed = is_finding_scrubbed(
            coverage,
            &TelemetryFindingReference {
                kind: store_kind,
                data_type_id: &data_type_id,
                location: &location,
                service_id: Some(service_id),
                is_found_by_context,
                is_found_by_model,
            },
        );
        if scrubbed != was_scrubbed {
            if let Err(error) =
                sqlx::query(r#"UPDATE "DataStoreFinding" SET "isScrubbed" = $2 WHERE "_id" = $1"#)
                    .bind(id)
                    .bind(scrubbed)
                    .execute(pool)
                    .await
            {
                tracing::error!(
                    %id,
                    %error,
                    "DataSecurity: could not update isScrubbed on finding"
                );
            }
        }
    }
}

/// Runs `DataSecurity:ScanProjectTelemetry` for one project (`DataSecurityRunner.scanTelemetry`).
pub async fn scan_project_telemetry_job(
    deps: &ExecutorDeps,
    project_id: Uuid,
    started_at: DateTime<Utc>,
) -> Result<TelemetryScanOutcome, String> {
    let Some(clickhouse) = deps.clickhouse.as_ref() else {
        return Ok(TelemetryScanOutcome::default());
    };
    if !is_project_telemetry_scannable(&deps.pool, project_id)
        .await
        .map_err(|e| e.to_string())?
    {
        return Ok(TelemetryScanOutcome::default());
    }

    let mut setup = scan_setup(
        &deps.pool,
        project_id,
        deps.service.encryption_secret(),
        started_at,
    )
    .await
    .map_err(|e| e.to_string())?;
    if !setup.is_telemetry_scan_enabled {
        return Ok(TelemetryScanOutcome::default());
    }
    setup.model =
        create_server_model_context(setup.wants_telemetry_model, BudgetScope::Telemetry, None)
            .await;

    let left_out = match telemetry_left_out(&deps.pool, project_id).await {
        Ok(left_out) => left_out,
        Err(error) => {
            tracing::error!(
                %project_id,
                %error,
                "DataSecurity: could not read what the project's telemetry stores leave out of scans; skipping scan"
            );
            return Ok(TelemetryScanOutcome::default());
        }
    };

    let metric_cursors = read_metric_cursors(&deps.pool, project_id).await;
    let results = scan_project_telemetry(
        &deps.pool,
        clickhouse,
        project_id,
        setup.telemetry_sample_size,
        started_at - Duration::hours(1),
        started_at,
        &setup,
        &left_out,
        &metric_cursors,
    )
    .await;

    if results.is_empty() {
        return Ok(TelemetryScanOutcome::default());
    }

    // Re-check switches before writing so anything turned off during the scan wins.
    if !is_project_telemetry_scannable(&deps.pool, project_id)
        .await
        .map_err(|e| e.to_string())?
    {
        return Ok(TelemetryScanOutcome::default());
    }
    let left_out_now = match telemetry_left_out(&deps.pool, project_id).await {
        Ok(left_out) => left_out,
        Err(error) => {
            tracing::error!(
                %project_id,
                %error,
                "DataSecurity: could not re-read what telemetry stores leave out of scans before writing; skipping write"
            );
            return Ok(TelemetryScanOutcome::default());
        }
    };

    let coverage = match scrub_coverage(&deps.pool, project_id).await {
        Ok(cov) => Some(cov),
        Err(error) => {
            tracing::error!(
                %project_id,
                %error,
                "DataSecurity: could not read scrub rules for project; leaving existing isScrubbed marks as they are"
            );
            None
        }
    };

    let mut outcome = TelemetryScanOutcome::default();
    let finished_at = Utc::now();
    let mut should_evaluate = false;

    for mut item in results {
        let Ok(owner_uuid) = Uuid::parse_str(&item.service_id) else {
            continue;
        };
        if is_owner_not_scanned(&left_out_now.not_scanned, item.kind, &item.service_id) {
            continue;
        }
        leave_out(
            &mut item.result,
            left_out_now.exclusions_of(item.kind, &item.service_id),
        );
        let owner_name = item.service_name.as_deref().unwrap_or("Service");
        let Some(data_store_id) = ensure_telemetry_store(
            &deps.service,
            &deps.pool,
            project_id,
            &TelemetryOwner {
                id: owner_uuid,
                name: owner_name,
            },
            item.kind,
            finished_at,
        )
        .await?
        else {
            continue;
        };

        let (written, created) = record_telemetry_scan(
            &deps.service,
            &deps.pool,
            ScanOf {
                project_id,
                data_store_id,
                started_at,
                probe_id: None,
            },
            &setup,
            &item.result,
            finished_at,
        )
        .await?;

        outcome.stores_scanned += 1;
        outcome.findings_written += written;
        outcome.findings_created += created;
        should_evaluate = true;

        if let Some(cov) = coverage.as_ref() {
            mark_scrubbed(&deps.pool, data_store_id, item.kind, cov, &item.service_id).await;
        }
        if created > 0 {
            on_new_telemetry_findings(&deps.pool, project_id, data_store_id).await;
        }
    }

    if should_evaluate {
        queue_evaluation(&deps.pool, project_id).await;
    }

    Ok(outcome)
}
