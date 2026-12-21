//! Cloud object store content sampler (Node's `Content/ObjectStoreSampler.ts`,
//! `DataSecurityRunner.sampleStorageAccount`, and the S3, Azure Blob, and GCS readers).

use super::model_files::classify_content_with_model_async;
use super::sampler::ContentScanResult;
use super::setup::{ScanLimits, ScanSetup};
use crate::data_security::response::aws::{is_aws_region, is_s3_bucket_name};
use crate::data_security::response::gcp::assert_gcs_bucket_name;
use async_trait::async_trait;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_data_classifier::content_fields::{DataStoreLocationKind, LocationFindings};
use ou_data_classifier::finding_tally::{MAX_COUNTED_DISTINCT_VALUES, MAX_MASKED_SAMPLES};
use ou_data_classifier::fingerprint::FingerprintAccumulator;
use ou_data_classifier::ner_model::{
    get_model_warnings, read_model_resume_at, rotate_for_model, with_model_resume_at,
    ModelTurnTracker, CONTENT_STORE_KEY,
};
use ou_data_classifier::path_pattern::{object_extension, to_path_pattern};
use ou_data_classifier::shadow_count::{merge_shadow_counts, ShadowCounts};
use ou_data_classifier::unplaced_fields::{
    UnplacedField, MAX_UNPLACED_FIELDS_PER_SCAN, MAX_UNPLACED_LOCATION_LENGTH,
};
use ou_data_classifier::FieldClassification;
use ou_database_agent::rows::js_date_parse;
use ou_domain_core::cloud_savings::aws::{error_code, send_aws_rest, sign_in};
use ou_domain_core::cloud_savings::azure::{is_guid, is_tenant, send_azure_http, sign_in_for};
use ou_domain_core::cloud_savings::cloud::{ConnectionSettings, Endpoints, URI_COMPONENT};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::cloud_savings::gcp::{
    read_key, send_gcp_http, send_gcp_json, sign_in_with_scope,
};
use ou_domain_core::cloud_savings::xml::{read_child, read_tag, read_tags};
use percent_encoding::{percent_decode_str, utf8_percent_encode};
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// Objects listed per sampled object (`LISTING_FACTOR`).
pub const LISTING_FACTOR: usize = 10;
/// Absolute upper bound on listed objects (`MAX_LISTED_OBJECTS`).
pub const MAX_LISTED_OBJECTS: usize = 200_000;
const LIST_PAGE_SIZE: usize = 1_000;
/// Maximum objects sampled per path pattern (`SAMPLES_PER_PATTERN`).
pub const SAMPLES_PER_PATTERN: usize = 5;
/// Days after which an unchanged etag is reread (`REREAD_AFTER_DAYS`).
pub const REREAD_AFTER_DAYS: i64 = 7;
/// Maximum etag entries remembered in `contentScanState` (`MAX_STATE_ENTRIES`).
pub const MAX_STATE_ENTRIES: usize = 2_000;
const MAX_STATE_KEY_LENGTH: usize = 512;
const MAX_WARNINGS: usize = 50;
const MAX_PLAINTEXT_PASSWORD_FIELDS: usize = 50;
const MAX_READ_LOG_ENTRIES: usize = 200;
const MAX_ERROR_LENGTH: usize = 200;
/// Separator between object pattern and field location (`LOCATION_SEPARATOR`).
pub const LOCATION_SEPARATOR: &str = " › ";
const MAX_CONTAINERS_PER_ACCOUNT: usize = 10;
const CONTAINER_STATES_KEY: &str = "containers";
const OBJECT_READ_MAX_BYTES: usize = 10 * 1024 * 1024;
const AZURE_STORAGE_SERVICE_VERSION: &str = "2023-11-03";
const BLOB_LIST_MAX_RESULTS: usize = 5_000;
const CONTAINER_LIST_MAX_PAGES: usize = 10;
const GCS_LIST_MAX_RESULTS: usize = 1_000;
const GCS_MAX_OBJECT_NAME_BYTES: usize = 1_024;
const GCS_READ_SCOPE: &str = "https://www.googleapis.com/auth/devstorage.read_only";
const GCS_STORAGE_SERVICE: &str = "storage.googleapis.com";
const UNREADABLE_S3_STORAGE_CLASSES: [&str; 2] = ["GLACIER", "DEEP_ARCHIVE"];

/// Known binary/archive extensions skipped before fetching (`UNREAD_EXTENSIONS`).
fn unread_extension_format(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "png" => "PNG image",
        "jpg" | "jpeg" => "JPEG image",
        "gif" => "GIF image",
        "webp" => "WebP image",
        "bmp" => "BMP image",
        "ico" => "icon",
        "tif" | "tiff" => "TIFF image",
        "heic" => "HEIC image",
        "mp4" => "MP4 video",
        "mov" => "QuickTime video",
        "avi" => "AVI video",
        "mkv" => "Matroska video",
        "webm" => "WebM video",
        "mp3" => "MP3 audio",
        "wav" => "WAV audio",
        "flac" => "FLAC audio",
        "ogg" => "Ogg media",
        "m4a" => "M4A audio",
        "parquet" => "Parquet",
        "avro" => "Avro",
        "orc" => "ORC",
        "arrow" => "Arrow",
        "feather" => "Feather",
        "pdf" => "PDF",
        "tar" | "tgz" => "tar archive",
        "7z" => "7z archive",
        "rar" => "RAR archive",
        "bz2" => "bzip2",
        "xz" => "xz",
        "zst" => "Zstandard",
        "exe" => "executable",
        "dll" | "so" | "dylib" => "library",
        "class" => "Java class file",
        "jar" | "war" => "Java archive",
        "pyc" => "Python bytecode",
        "wasm" => "WebAssembly",
        "iso" | "dmg" => "disk image",
        "woff" | "woff2" | "ttf" | "otf" => "font",
        _ => return None,
    })
}

/// One listed object in a bucket or container (`ObjectStoreObject`).
#[derive(Debug, Clone)]
pub struct ObjectStoreObject {
    /// Object key/path.
    pub key: String,
    /// Object size in bytes.
    pub size_in_bytes: u64,
    /// Last modification timestamp, if reported.
    pub last_modified: Option<DateTime<Utc>>,
    /// ETag / generation tag for incremental scans.
    pub etag: Option<String>,
}

/// One page of listed objects (`ObjectStoreListPage`).
#[derive(Debug, Clone, Default)]
pub struct ObjectStoreListPage {
    /// Objects in this page.
    pub objects: Vec<ObjectStoreObject>,
    /// Continuation token / marker for the next page.
    pub next_token: Option<String>,
}

/// Abstract read-only cloud object store reader (`ObjectStoreReader`).
#[async_trait]
pub trait ObjectStoreReader: Send + Sync {
    /// Display name for warnings (`s3://bucket`, `gs://bucket`, `https://acct.blob.../container`).
    fn description(&self) -> &str;

    /// Lists up to `max_keys` objects starting from `next_token`.
    async fn list_objects(
        &self,
        next_token: Option<&str>,
        max_keys: usize,
    ) -> Result<ObjectStoreListPage, String>;

    /// Reads at most `max_bytes` starting from byte 0 of `key`.
    async fn read_object_start(&self, key: &str, max_bytes: usize) -> Result<Vec<u8>, String>;
}

#[derive(Debug, Clone)]
struct StateEntry {
    etag: String,
    read_at_ms: i64,
    model_pending: bool,
}

fn read_previous_etags(state: Option<&Map<String, Value>>) -> HashMap<String, StateEntry> {
    let mut out = HashMap::new();
    let Some(etags) = state
        .and_then(|s| s.get("etags"))
        .and_then(Value::as_object)
    else {
        return out;
    };
    for (key, value) in etags {
        match value {
            Value::String(etag) => {
                out.insert(
                    key.clone(),
                    StateEntry {
                        etag: etag.clone(),
                        read_at_ms: 0,
                        model_pending: false,
                    },
                );
            }
            Value::Object(obj) => {
                if let Some(etag) = obj.get("etag").and_then(Value::as_str) {
                    let read_at_ms = obj
                        .get("readAt")
                        .and_then(Value::as_str)
                        .and_then(js_date_parse)
                        .unwrap_or(0);
                    let model_pending = obj
                        .get("modelPending")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    out.insert(
                        key.clone(),
                        StateEntry {
                            etag: etag.to_string(),
                            read_at_ms,
                            model_pending,
                        },
                    );
                }
            }
            _ => {}
        }
    }
    out
}

fn describe_error(error: &str) -> String {
    error
        .lines()
        .next()
        .unwrap_or("unknown error")
        .chars()
        .take(MAX_ERROR_LENGTH)
        .collect()
}

fn merge_classifications(a: &FieldClassification, b: &FieldClassification) -> FieldClassification {
    let mut samples = a.found.masked_samples.clone();
    for sample in &b.found.masked_samples {
        if samples.len() >= MAX_MASKED_SAMPLES {
            break;
        }
        if !samples.contains(sample) {
            samples.push(sample.clone());
        }
    }
    let value_count = a.value_count.saturating_add(b.value_count);
    let values_with_match = a.values_with_match.saturating_add(b.values_with_match);
    let distinct = a.found.distinct_values.max(b.found.distinct_values);
    let confidence = if a.found.match_count == 0 {
        b.found.confidence
    } else if b.found.match_count == 0 {
        a.found.confidence
    } else {
        a.found.confidence.higher(b.found.confidence)
    };
    let max_distinct = MAX_COUNTED_DISTINCT_VALUES as u64;
    FieldClassification {
        found: ou_data_classifier::finding_tally::DataTypeTallyJson {
            data_type_id: a.found.data_type_id.clone(),
            match_count: a.found.match_count.saturating_add(b.found.match_count),
            test_value_count: a
                .found
                .test_value_count
                .saturating_add(b.found.test_value_count),
            confidence,
            masked_samples: samples,
            distinct_values: distinct.min(max_distinct),
            distinct_values_capped: a.found.distinct_values_capped
                || b.found.distinct_values_capped
                || distinct > max_distinct,
        },
        match_ratio: if value_count > 0 {
            (values_with_match as f64) / (value_count as f64)
        } else {
            0.0
        },
        value_count,
        values_with_match,
        is_free_text: a.is_free_text || b.is_free_text,
        name_hinted: a.name_hinted || b.name_hinted,
        found_by_name: a.found_by_name && b.found_by_name,
        found_by_context: a.found_by_context || b.found_by_context,
        found_by_model: a.found_by_model || b.found_by_model,
        matched_value_indexes: None,
    }
}

fn pattern_location(pattern: &str, location: &LocationFindings) -> (String, DataStoreLocationKind) {
    if location.location.is_empty() {
        (pattern.to_string(), DataStoreLocationKind::Object)
    } else {
        let kind = if location.location_kind == DataStoreLocationKind::Text {
            DataStoreLocationKind::Object
        } else {
            location.location_kind
        };
        (
            format!("{pattern}{LOCATION_SEPARATOR}{}", location.location),
            kind,
        )
    }
}

type PatternEntry = (
    DataStoreLocationKind,
    Vec<String>,
    HashMap<String, FieldClassification>,
);

struct FindingsAcc {
    order: Vec<String>,
    entries: HashMap<String, PatternEntry>,
}

impl FindingsAcc {
    fn new() -> Self {
        Self {
            order: Vec::new(),
            entries: HashMap::new(),
        }
    }

    fn add(&mut self, pattern: &str, found: &LocationFindings) {
        let (place, kind) = pattern_location(pattern, found);
        if !self.entries.contains_key(&place) {
            self.order.push(place.clone());
            self.entries
                .insert(place.clone(), (kind, Vec::new(), HashMap::new()));
        }
        let Some((_, type_order, by_type)) = self.entries.get_mut(&place) else {
            return;
        };
        for classification in &found.classifications {
            let dt = &classification.found.data_type_id;
            if let Some(existing) = by_type.get(dt) {
                let merged = merge_classifications(existing, classification);
                by_type.insert(dt.clone(), merged);
            } else {
                type_order.push(dt.clone());
                by_type.insert(dt.clone(), classification.clone());
            }
        }
    }

    fn into_locations(mut self) -> Vec<LocationFindings> {
        self.order
            .into_iter()
            .filter_map(|place| {
                let (kind, type_order, mut by_type) = self.entries.remove(&place)?;
                let classifications = type_order
                    .into_iter()
                    .filter_map(|dt| by_type.remove(&dt))
                    .collect();
                Some(LocationFindings {
                    location: place,
                    location_kind: kind,
                    classifications,
                    sample_records: None,
                })
            })
            .collect()
    }
}

fn by_recency(a: &ObjectStoreObject, b: &ObjectStoreObject) -> std::cmp::Ordering {
    let first = a.last_modified.map_or(-1, |dt| dt.timestamp_millis());
    let second = b.last_modified.map_or(-1, |dt| dt.timestamp_millis());
    second.cmp(&first).then_with(|| b.key.cmp(&a.key))
}

struct PatternGroup {
    pattern: String,
    objects: Vec<ObjectStoreObject>,
    cursor: usize,
    picked: usize,
    unread_formats: Vec<String>,
}

struct ListedObjectGroups {
    ordered: Vec<PatternGroup>,
    listed_keys: HashSet<String>,
    listing_finished: bool,
    is_complete: bool,
}

async fn list_and_group_objects(
    reader: &dyn ObjectStoreReader,
    normalized_exclusions: &[String],
    limits: ScanLimits,
    warn: &mut (dyn FnMut(String) + Send),
) -> ListedObjectGroups {
    let deadline = limits.deadline;
    let max_listed =
        MAX_LISTED_OBJECTS.min(limits.max_objects.max(1).saturating_mul(LISTING_FACTOR));
    let mut group_order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, PatternGroup> = HashMap::new();
    let mut listed_keys: HashSet<String> = HashSet::new();
    let mut listed: usize = 0;
    let mut next_token: Option<String> = None;
    let mut listing_finished = false;
    let mut is_complete = true;
    let max_pages = max_listed.div_ceil(LIST_PAGE_SIZE) + 10;

    for _ in 0..max_pages {
        if Utc::now() >= deadline {
            is_complete = false;
            warn(format!(
                "The scan reached its time limit while listing {}, after {listed} objects.",
                reader.description()
            ));
            break;
        }
        let ask = LIST_PAGE_SIZE.min(max_listed.saturating_sub(listed)).max(1);
        let remaining = (deadline - Utc::now()).to_std().unwrap_or_default();
        let page =
            match tokio::time::timeout(remaining, reader.list_objects(next_token.as_deref(), ask))
                .await
            {
                Ok(Ok(page)) => page,
                Ok(Err(err)) => {
                    is_complete = false;
                    warn(format!(
                        "Could not list the objects of {}: {}",
                        reader.description(),
                        describe_error(&err)
                    ));
                    break;
                }
                Err(_) => {
                    is_complete = false;
                    warn(format!(
                        "The scan reached its time limit while listing {}, after {listed} objects.",
                        reader.description()
                    ));
                    break;
                }
            };

        for object in page.objects {
            if listed >= max_listed {
                break;
            }
            listed += 1;
            if object.key.is_empty() || object.key.ends_with('/') || object.size_in_bytes == 0 {
                continue;
            }
            listed_keys.insert(object.key.clone());
            if normalized_exclusions
                .iter()
                .any(|prefix| object.key.starts_with(prefix))
            {
                continue;
            }
            let pattern = to_path_pattern(&object.key);
            if !groups.contains_key(&pattern) {
                group_order.push(pattern.clone());
                groups.insert(
                    pattern.clone(),
                    PatternGroup {
                        pattern: pattern.clone(),
                        objects: Vec::new(),
                        cursor: 0,
                        picked: 0,
                        unread_formats: Vec::new(),
                    },
                );
            }
            let Some(group) = groups.get_mut(&pattern) else {
                continue;
            };
            let ext = object_extension(&object.key);
            if let Some(format) = unread_extension_format(&ext) {
                if !group.unread_formats.iter().any(|f| f == format) {
                    group.unread_formats.push(format.to_string());
                }
                continue;
            }
            group.objects.push(object);
        }

        next_token = page.next_token;
        if next_token.is_none() {
            listing_finished = true;
            break;
        }
        if listed >= max_listed {
            warn(format!(
                "Listed the first {listed} objects of {}; the patterns of the objects after them were not sampled.",
                reader.description()
            ));
            break;
        }
    }

    let mut ordered: Vec<PatternGroup> = Vec::new();
    for pattern in group_order {
        if let Some(mut group) = groups.remove(&pattern) {
            group.objects.sort_by(by_recency);
            for format in &group.unread_formats {
                warn(format!(
                    "{}: not scanned: {format} is not supported yet",
                    group.pattern
                ));
            }
            if !group.objects.is_empty() {
                ordered.push(group);
            }
        }
    }
    ordered.sort_by(|a, b| {
        by_recency(&a.objects[0], &b.objects[0]).then_with(|| a.pattern.cmp(&b.pattern))
    });

    ListedObjectGroups {
        ordered,
        listed_keys,
        listing_finished,
        is_complete,
    }
}

fn pick_round_robin_samples(
    ordered: &mut [PatternGroup],
    previous: &HashMap<String, StateEntry>,
    max_objects: usize,
    now_ms: i64,
    reread_ms: i64,
    has_model: bool,
) -> (Vec<(usize, ObjectStoreObject)>, HashSet<String>) {
    let mut picks: Vec<(usize, ObjectStoreObject)> = Vec::new();
    let mut picked_keys: HashSet<String> = HashSet::new();
    let mut unchanged_keys: HashSet<String> = HashSet::new();

    if has_model {
        for (group_idx, group) in ordered.iter_mut().enumerate() {
            for object in &group.objects {
                if picks.len() >= max_objects {
                    break;
                }
                if previous.get(&object.key).is_some_and(|e| e.model_pending) {
                    picks.push((group_idx, object.clone()));
                    picked_keys.insert(object.key.clone());
                    group.picked += 1;
                }
            }
        }
    }

    for _ in 0..SAMPLES_PER_PATTERN {
        let mut picked_this_round = false;
        for (group_idx, group) in ordered.iter_mut().enumerate() {
            if picks.len() >= max_objects {
                break;
            }
            while group.cursor < group.objects.len() {
                let object = group.objects[group.cursor].clone();
                group.cursor += 1;
                if picked_keys.contains(&object.key) {
                    continue;
                }
                let is_unchanged = object.etag.as_deref().is_some_and(|etag| {
                    previous.get(&object.key).is_some_and(|last| {
                        !last.model_pending
                            && last.etag == etag
                            && now_ms.saturating_sub(last.read_at_ms) < reread_ms
                    })
                });
                if is_unchanged {
                    unchanged_keys.insert(object.key);
                    continue;
                }
                picks.push((group_idx, object));
                group.picked += 1;
                picked_this_round = true;
                break;
            }
        }
        if !picked_this_round || picks.len() >= max_objects {
            break;
        }
    }
    (picks, unchanged_keys)
}

/// Samples an object store bucket or container by path pattern (`sampleObjectStore`).
pub async fn sample_object_store(
    reader: &dyn ObjectStoreReader,
    exclusions: &[String],
    previous_state: Option<&Map<String, Value>>,
    setup: &ScanSetup,
) -> ContentScanResult {
    sample_object_store_inner(reader, exclusions, previous_state, setup, true).await
}

async fn sample_object_store_inner(
    reader: &dyn ObjectStoreReader,
    exclusions: &[String],
    previous_state: Option<&Map<String, Value>>,
    setup: &ScanSetup,
    emit_model_warnings: bool,
) -> ContentScanResult {
    let mut result = ContentScanResult {
        is_complete: true,
        ..ContentScanResult::default()
    };
    let limits = setup.limits;
    let deadline = limits.deadline;
    let mut warnings: Vec<String> = Vec::new();
    let mut warned: HashSet<String> = HashSet::new();
    let mut warn = |msg: String| {
        if warnings.len() < MAX_WARNINGS && warned.insert(msg.clone()) {
            warnings.push(msg);
        }
    };

    let normalized_exclusions: Vec<String> = exclusions
        .iter()
        .map(|e| e.trim().trim_start_matches('/').to_string())
        .filter(|e| !e.is_empty())
        .collect();
    let previous = read_previous_etags(previous_state);
    let now_ms = Utc::now().timestamp_millis();
    let reread_ms = Duration::days(REREAD_AFTER_DAYS).num_milliseconds();

    let ListedObjectGroups {
        mut ordered,
        listed_keys,
        listing_finished,
        is_complete: listing_complete,
    } = list_and_group_objects(reader, &normalized_exclusions, limits, &mut warn).await;
    if !listing_complete {
        result.is_complete = false;
    }

    // 2. Round-robin picks across patterns (SAMPLES_PER_PATTERN rounds).
    let max_objects = limits.max_objects;
    let (picks, unchanged_keys) = pick_round_robin_samples(
        &mut ordered,
        &previous,
        max_objects,
        now_ms,
        reread_ms,
        setup.model.is_some(),
    );

    let unsampled = ordered
        .iter()
        .filter(|g| g.picked == 0 && g.cursor < g.objects.len())
        .count();
    if unsampled > 0 {
        result.is_complete = false;
        warn(format!(
            "{unsampled} patterns were not sampled: the scan reads at most {max_objects} objects."
        ));
    }

    // 3. Read and classify each picked object.
    let mut fingerprints = FingerprintAccumulator::new(&setup.fingerprint_key);
    let mut findings = FindingsAcc::new();
    let mut pattern_stats: HashMap<usize, (usize, f64)> = HashMap::new();
    let mut plaintext_password_fields: Vec<String> = Vec::new();
    let mut unplaced_fields: Vec<UnplacedField> = Vec::new();
    let mut shadow_counts = ShadowCounts::new();
    let mut read_now: HashMap<String, StateEntry> = HashMap::new();
    let total_picks = picks.len();
    let model_budget = setup
        .model
        .as_ref()
        .map(|m| m.budget.for_store(CONTENT_STORE_KEY));
    let mut has_model_started = false;

    for (group_idx, object) in picks {
        if Utc::now() >= deadline {
            result.is_complete = false;
            warn(format!(
                "The scan reached its time limit after reading {} of {total_picks} objects.",
                result.objects_read
            ));
            break;
        }
        let budget_left = limits.max_bytes_total.saturating_sub(result.bytes_read);
        if budget_left == 0 {
            result.is_complete = false;
            warn(format!(
                "The scan read its {} bytes after {} of {total_picks} objects.",
                limits.max_bytes_total, result.objects_read
            ));
            break;
        }
        let max_bytes = (limits.max_bytes_per_object as u64)
            .min(budget_left)
            .min(object.size_in_bytes)
            .max(1) as usize;
        let remaining = (deadline - Utc::now()).to_std().unwrap_or_default();
        let mut bytes =
            match tokio::time::timeout(remaining, reader.read_object_start(&object.key, max_bytes))
                .await
            {
                Ok(Ok(bytes)) => bytes,
                Ok(Err(err)) => {
                    result.is_complete = false;
                    warn(format!(
                        "Could not read {}: {}",
                        object.key,
                        describe_error(&err)
                    ));
                    continue;
                }
                Err(_) => {
                    result.is_complete = false;
                    warn(format!(
                    "The scan reached its time limit after reading {} of {total_picks} objects.",
                    result.objects_read
                ));
                    break;
                }
            };
        if bytes.len() > max_bytes {
            bytes.truncate(max_bytes);
        }
        result.objects_read += 1;
        result.bytes_read += bytes.len() as u64;
        if result.read_log.len() < MAX_READ_LOG_ENTRIES {
            result.read_log.push(object.key.clone());
        }
        if let Some(ref etag) = object.etag {
            if object.key.len() <= MAX_STATE_KEY_LENGTH {
                read_now.insert(
                    object.key.clone(),
                    StateEntry {
                        etag: etag.clone(),
                        read_at_ms: Utc::now().timestamp_millis(),
                        model_pending: false,
                    },
                );
            }
        }

        let is_truncated = object.size_in_bytes > bytes.len() as u64;
        let model_before = model_budget
            .as_ref()
            .map(|b| (b.values_read(), b.values_to_read()));
        let classification = classify_content_with_model_async(
            &object.key,
            &bytes,
            is_truncated,
            &setup.scanner,
            &setup.shadow_detectors,
            setup.model.as_ref(),
            &mut fingerprints,
        )
        .await;
        if let (Some(budget), Some((read_before, to_read_before))) = (&model_budget, model_before) {
            if budget.unavailable_reason().is_none() {
                let handed = budget.values_to_read().saturating_sub(to_read_before);
                let read = budget.values_read().saturating_sub(read_before);
                if handed > 0 {
                    if read < handed && has_model_started {
                        if let Some(entry) = read_now.get_mut(&object.key) {
                            entry.model_pending = true;
                        }
                    }
                    has_model_started = true;
                }
            }
        }
        let pattern = &ordered[group_idx].pattern;
        for w in classification.warnings {
            warn(format!("{pattern}: {w}"));
        }
        for loc in &classification.locations {
            findings.add(pattern, loc);
        }
        let prefix = format!("{pattern}{LOCATION_SEPARATOR}");
        for unplaced in classification.unplaced_fields.unwrap_or_default() {
            let path = format!("{prefix}{}", unplaced.location);
            if unplaced_fields.len() < MAX_UNPLACED_FIELDS_PER_SCAN
                && path.encode_utf16().count() <= MAX_UNPLACED_LOCATION_LENGTH
                && !unplaced_fields.iter().any(|known| known.location == path)
            {
                unplaced_fields.push(UnplacedField {
                    location: path,
                    ..unplaced
                });
            }
        }
        if let Some(ref sc) = classification.shadow_counts {
            merge_shadow_counts(&mut shadow_counts, sc, &prefix);
        }
        for field in classification.plaintext_password_fields {
            let path = format!("{pattern}{LOCATION_SEPARATOR}{field}");
            if plaintext_password_fields.len() < MAX_PLAINTEXT_PASSWORD_FIELDS
                && !plaintext_password_fields.contains(&path)
            {
                plaintext_password_fields.push(path);
            }
        }
        result.rows_read += classification.record_count as u64;
        let scale = if is_truncated && classification.record_count > 1 && !bytes.is_empty() {
            (object.size_in_bytes as f64) / (bytes.len() as f64)
        } else {
            1.0
        };
        let stats = pattern_stats.entry(group_idx).or_insert((0, 0.0));
        stats.0 += 1;
        stats.1 += (classification.records_with_sensitive as f64) * scale;
    }

    let mut estimated_records = 0.0f64;
    for (group_idx, (read_count, sensitive_records)) in pattern_stats {
        if read_count > 0 {
            let group_total = ordered[group_idx].objects.len().max(1) as f64;
            estimated_records += sensitive_records * (group_total / (read_count as f64));
        }
    }

    if emit_model_warnings {
        for warning in get_model_warnings(setup.model.as_ref(), CONTENT_STORE_KEY) {
            warn(warning);
        }
    }

    result.locations = findings.into_locations();
    result.unplaced_fields = unplaced_fields;
    if !setup.shadow_detectors.is_empty() {
        result.shadow_counts = shadow_counts;
    }
    result.fingerprints = fingerprints.fingerprints();
    result.plaintext_password_fields = plaintext_password_fields;
    result.warnings = warnings;
    result.estimated_records = (result.objects_read > 0).then(|| estimated_records.round() as i64);
    result.next_state = Some(build_next_state(
        &previous,
        &read_now,
        &unchanged_keys,
        &listed_keys,
        listing_finished,
    ));
    result
}

fn build_next_state(
    previous: &HashMap<String, StateEntry>,
    read_now: &HashMap<String, StateEntry>,
    unchanged_keys: &HashSet<String>,
    listed_keys: &HashSet<String>,
    listing_finished: bool,
) -> Map<String, Value> {
    let mut entries: Vec<(String, StateEntry)> = read_now
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (key, entry) in previous {
        if read_now.contains_key(key) {
            continue;
        }
        if listing_finished && !listed_keys.contains(key) {
            continue;
        }
        entries.push((key.clone(), entry.clone()));
    }
    entries.sort_by(|a, b| {
        b.1.read_at_ms.cmp(&a.1.read_at_ms).then_with(|| {
            usize::from(unchanged_keys.contains(&b.0))
                .cmp(&usize::from(unchanged_keys.contains(&a.0)))
        })
    });
    entries.truncate(MAX_STATE_ENTRIES);
    let mut etags = Map::new();
    for (key, entry) in entries {
        let iso = DateTime::from_timestamp_millis(entry.read_at_ms)
            .unwrap_or_else(Utc::now)
            .to_rfc3339_opts(SecondsFormat::Millis, true);
        let mut obj = Map::new();
        obj.insert("etag".to_string(), json!(entry.etag));
        obj.insert("readAt".to_string(), json!(iso));
        if entry.model_pending {
            obj.insert("modelPending".to_string(), json!(true));
        }
        etags.insert(key, Value::Object(obj));
    }
    let mut out = Map::new();
    out.insert("etags".to_string(), Value::Object(etags));
    out
}

fn cap_object_store_state(state: Option<Map<String, Value>>, max_entries: usize) -> Option<Value> {
    let mut state = state?;
    if let Some(Value::Object(etags)) = state.get("etags") {
        let mut kept = Map::new();
        for (k, v) in etags.iter().take(max_entries) {
            kept.insert(k.clone(), v.clone());
        }
        state.insert("etags".to_string(), Value::Object(kept));
    }
    Some(Value::Object(state))
}

/// Samples up to 10 containers of an Azure Storage Account and merges them into one store result
/// (`DataSecurityRunner.sampleStorageAccount`).
pub async fn sample_storage_account(
    containers: &[String],
    exclusions: &[String],
    previous_state: Option<&Map<String, Value>>,
    setup: &ScanSetup,
    make_reader: impl Fn(&str) -> Result<Box<dyn ObjectStoreReader>, String>,
) -> Result<ContentScanResult, String> {
    let mut merged = ContentScanResult {
        is_complete: true,
        ..ContentScanResult::default()
    };
    let prev_containers = previous_state
        .and_then(|s| s.get(CONTAINER_STATES_KEY))
        .and_then(Value::as_object);
    let prev_val = previous_state.cloned().map(Value::Object);
    let resume_at = read_model_resume_at(prev_val.as_ref());
    let mut turn = ModelTurnTracker::new(setup.model.as_ref(), resume_at.clone());
    let mut sampled: Vec<String> = containers
        .iter()
        .take(MAX_CONTAINERS_PER_ACCOUNT)
        .cloned()
        .collect();
    if turn.is_turning() {
        sampled = rotate_for_model(&sampled, |name| name.as_str(), resume_at.as_deref());
    }
    let entries_per_container = (MAX_STATE_ENTRIES / sampled.len().max(1)).max(1);
    let mut next_containers = Map::new();

    for (idx, container) in sampled.iter().enumerate() {
        let reader = make_reader(container)?;
        let container_prev = prev_containers
            .and_then(|m| m.get(container.as_str()))
            .and_then(Value::as_object);
        turn.begin();
        let part =
            sample_object_store_inner(reader.as_ref(), exclusions, container_prev, setup, false)
                .await;
        let next_container = if sampled.len() > 1 {
            sampled.get((idx + 1) % sampled.len()).map(String::as_str)
        } else {
            None
        };
        turn.end(container, next_container);
        let prefix = format!("{container}/");
        merge_into(&mut merged, &part, &prefix);
        if let Some(capped) = cap_object_store_state(part.next_state, entries_per_container) {
            next_containers.insert(container.clone(), capped);
        }
    }

    for warning in get_model_warnings(setup.model.as_ref(), CONTENT_STORE_KEY) {
        if merged.warnings.len() < MAX_WARNINGS && !merged.warnings.contains(&warning) {
            merged.warnings.push(warning);
        }
    }

    merged.is_complete = merged.is_complete && containers.len() <= MAX_CONTAINERS_PER_ACCOUNT;
    if !sampled.is_empty() {
        let mut state = Map::new();
        state.insert(
            CONTAINER_STATES_KEY.to_string(),
            Value::Object(next_containers),
        );
        let state_val = with_model_resume_at(
            Some(&Value::Object(state)),
            turn.next_resume_at().as_deref(),
        );
        if let Value::Object(map) = state_val {
            merged.next_state = Some(map);
        }
    }
    Ok(merged)
}

fn merge_into(target: &mut ContentScanResult, part: &ContentScanResult, prefix: &str) {
    for loc in &part.locations {
        let mut cloned = loc.clone();
        cloned.location = format!("{prefix}{}", loc.location);
        target.locations.push(cloned);
    }
    for unplaced in &part.unplaced_fields {
        if target.unplaced_fields.len() >= MAX_UNPLACED_FIELDS_PER_SCAN {
            break;
        }
        let location = format!("{prefix}{}", unplaced.location);
        if location.encode_utf16().count() <= MAX_UNPLACED_LOCATION_LENGTH {
            let mut cloned = unplaced.clone();
            cloned.location = location;
            target.unplaced_fields.push(cloned);
        }
    }
    if !part.shadow_counts.is_empty() {
        merge_shadow_counts(&mut target.shadow_counts, &part.shadow_counts, prefix);
    }
    for entry in &part.read_log {
        if target.read_log.len() < MAX_READ_LOG_ENTRIES {
            target.read_log.push(format!("{prefix}{entry}"));
        }
    }
    target.objects_read += part.objects_read;
    target.rows_read += part.rows_read;
    target.bytes_read += part.bytes_read;
    for warning in &part.warnings {
        if target.warnings.len() < MAX_WARNINGS {
            target.warnings.push(warning.clone());
        }
    }
    for field in &part.plaintext_password_fields {
        if target.plaintext_password_fields.len() < MAX_PLAINTEXT_PASSWORD_FIELDS {
            target.plaintext_password_fields.push(field.clone());
        }
    }
    target.is_complete = target.is_complete && part.is_complete;
    for (dt, sketch) in &part.fingerprints {
        target
            .fingerprints
            .entry(dt.clone())
            .or_insert_with(|| sketch.clone());
    }
    if let Some(est) = part.estimated_records {
        target.estimated_records = Some(target.estimated_records.unwrap_or(0).saturating_add(est));
    }
}

// ============================================================================
// AWS S3 ObjectStoreReader
// ============================================================================

/// Read-only AWS S3 bucket reader (`createAwsObjectStoreReader`).
#[derive(Debug)]
pub struct AwsS3ObjectStoreReader {
    clouds: Clouds,
    settings: ConnectionSettings,
    bucket: String,
    region: String,
    account_number: String,
    description: String,
}

impl AwsS3ObjectStoreReader {
    /// Creates an S3 bucket reader after validating bucket name and AWS region.
    pub fn new(
        clouds: Clouds,
        settings: ConnectionSettings,
        bucket: &str,
        region: &str,
        account_number: &str,
    ) -> Result<Self, String> {
        let bucket = bucket.trim().to_string();
        let region = if region.trim().is_empty() {
            "us-east-1".to_string()
        } else {
            region.trim().to_lowercase()
        };
        if !is_s3_bucket_name(&bucket) {
            let prefix: String = bucket.chars().take(70).collect();
            return Err(format!("\"{prefix}\" is not an S3 bucket name."));
        }
        if !is_aws_region(&region) {
            let prefix: String = region.chars().take(40).collect();
            return Err(format!("\"{prefix}\" is not an AWS Region."));
        }
        let description = format!("s3://{bucket}");
        Ok(Self {
            clouds,
            settings,
            bucket,
            region,
            account_number: account_number.trim().to_string(),
            description,
        })
    }
}

fn decode_s3_url_key(raw: &str) -> String {
    let plus_as_space = raw.replace('+', " ");
    percent_decode_str(&plus_as_space)
        .decode_utf8_lossy()
        .into_owned()
}

fn unquote(raw: &str) -> String {
    raw.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(raw)
        .to_string()
}

#[async_trait]
impl ObjectStoreReader for AwsS3ObjectStoreReader {
    fn description(&self) -> &str {
        &self.description
    }

    async fn list_objects(
        &self,
        next_token: Option<&str>,
        max_keys: usize,
    ) -> Result<ObjectStoreListPage, String> {
        let call = sign_in(
            &self.clouds,
            &self.settings,
            &self.region,
            &self.account_number,
        )
        .await
        .map_err(|e| e.message)?;
        let capped = max_keys.clamp(1, LIST_PAGE_SIZE).to_string();
        let mut query: Vec<(&str, &str)> = vec![
            ("list-type", "2"),
            ("max-keys", capped.as_str()),
            ("encoding-type", "url"),
        ];
        if let Some(token) = next_token.filter(|t| !t.is_empty()) {
            query.push(("continuation-token", token));
        }
        let path = format!("/{}", self.bucket);
        let answer = send_aws_rest(
            &self.clouds,
            call.keys(),
            "s3",
            &self.region,
            None,
            Method::GET,
            &path,
            &query,
            &[],
            b"",
            "object list request",
            None,
            true,
        )
        .await
        .map_err(|e| e.message)?;
        let xml = answer.text();
        let encoded = read_tag(&xml, "EncodingType") == "url";
        let mut objects = Vec::new();
        for item in read_tags(&xml, "Contents") {
            let written = read_child(&item, "Key");
            let key = if encoded {
                decode_s3_url_key(&written)
            } else {
                written
            };
            let storage_class = read_child(&item, "StorageClass").to_uppercase();
            if key.is_empty() || UNREADABLE_S3_STORAGE_CLASSES.contains(&storage_class.as_str()) {
                continue;
            }
            let size = read_child(&item, "Size").parse::<u64>().unwrap_or(0);
            let last_modified = js_date_parse(&read_child(&item, "LastModified"))
                .and_then(DateTime::from_timestamp_millis);
            let etag = unquote(&read_child(&item, "ETag"));
            objects.push(ObjectStoreObject {
                key,
                size_in_bytes: size,
                last_modified,
                etag: (!etag.is_empty()).then_some(etag),
            });
        }
        let is_truncated = read_tag(&xml, "IsTruncated").eq_ignore_ascii_case("true");
        let next = read_tag(&xml, "NextContinuationToken");
        Ok(ObjectStoreListPage {
            objects,
            next_token: (is_truncated && !next.is_empty()).then_some(next),
        })
    }

    async fn read_object_start(&self, key: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        let limit = max_bytes.min(OBJECT_READ_MAX_BYTES);
        if limit == 0 {
            return Ok(Vec::new());
        }
        if key.is_empty() || key.split('/').any(|seg| seg == "." || seg == "..") {
            let prefix: String = key.chars().take(100).collect();
            return Err(format!(
                "The object \"{prefix}\" has a \".\" or \"..\" in its key and is not read."
            ));
        }
        let call = sign_in(
            &self.clouds,
            &self.settings,
            &self.region,
            &self.account_number,
        )
        .await
        .map_err(|e| e.message)?;
        let range = format!("bytes=0-{}", limit - 1);
        let path = format!("/{}/{}", self.bucket, key);
        match send_aws_rest(
            &self.clouds,
            call.keys(),
            "s3",
            &self.region,
            None,
            Method::GET,
            &path,
            &[],
            &[("range", range.as_str())],
            b"",
            "object read request",
            Some(limit),
            true,
        )
        .await
        {
            Ok(mut answer) => {
                answer.bytes.truncate(limit);
                Ok(answer.bytes)
            }
            Err(err) if err.status == Some(416) || error_code(&err.body) == "InvalidRange" => {
                Ok(Vec::new())
            }
            Err(err) => Err(err.message),
        }
    }
}

// ============================================================================
// Azure Blob Storage Container Listing & ObjectStoreReader
// ============================================================================

fn validate_azure_account_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim().to_lowercase();
    if !(3..=24).contains(&trimmed.len())
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return Err("Storage account names are 3 to 24 lowercase letters and digits.".to_string());
    }
    Ok(trimmed)
}

fn validate_azure_container_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim().to_lowercase();
    if trimmed == "$root" || trimmed == "$web" || trimmed == "$logs" {
        return Ok(trimmed);
    }
    let bytes = trimmed.as_bytes();
    let valid = (3..=63).contains(&bytes.len())
        && bytes
            .first()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes
            .last()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        && !trimmed.contains("--");
    if !valid {
        return Err("Invalid Azure Blob container name.".to_string());
    }
    Ok(trimmed)
}

fn validate_azure_settings(settings: &ConnectionSettings) -> Result<(bool, String), String> {
    if !is_tenant(&settings.config_text("tenantId")) {
        return Err(
            "Directory (tenant) ID must be a GUID or a verified domain such as contoso.onmicrosoft.com."
                .to_string(),
        );
    }
    if !is_guid(&settings.config_text("clientId")) {
        return Err("Application (client) ID must be a GUID.".to_string());
    }
    let secret = settings.secret_text("clientSecret");
    if secret.is_empty() {
        return Err("Client secret is required.".to_string());
    }
    let us_gov = settings.config_text("cloud").eq_ignore_ascii_case("usgov");
    Ok((us_gov, secret))
}

fn encode_blob_path(key: &str) -> String {
    key.split('/')
        .map(|seg| utf8_percent_encode(seg, URI_COMPONENT).to_string())
        .collect::<Vec<_>>()
        .join("/")
}

/// Lists all Blob containers of an Azure Storage Account (`listAzureBlobContainers`).
pub async fn list_azure_blob_containers(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    account_name: &str,
) -> Result<Vec<String>, String> {
    let account = validate_azure_account_name(account_name)?;
    let (us_gov, secret) = validate_azure_settings(settings)?;
    let token = sign_in_for(clouds, settings, us_gov, Endpoints::azure_storage_scope())
        .await
        .map_err(|e| e.message)?;
    let base = clouds.endpoints.azure_blob(&account, us_gov);
    let mut names = Vec::new();
    let mut marker = String::new();

    for _ in 0..CONTAINER_LIST_MAX_PAGES {
        let mut url = format!("{base}/?comp=list&maxresults={BLOB_LIST_MAX_RESULTS}");
        if !marker.is_empty() {
            url.push_str(&format!(
                "&marker={}",
                utf8_percent_encode(&marker, URI_COMPONENT)
            ));
        }
        let bytes = send_azure_http(
            clouds,
            &token,
            &secret,
            Method::GET,
            &url,
            &[("x-ms-version", AZURE_STORAGE_SERVICE_VERSION)],
            None,
            "list containers request",
            None,
            true,
        )
        .await
        .map_err(|e| e.message)?;
        let xml = String::from_utf8_lossy(&bytes);
        for container in read_tags(&xml, "Container") {
            let name = read_child(&container, "Name");
            if !name.is_empty() {
                names.push(name);
            }
        }
        let next = read_tag(&xml, "NextMarker");
        if next.is_empty() || next == marker {
            break;
        }
        marker = next;
    }
    Ok(names)
}

/// Read-only Azure Blob container reader (`createAzureBlobObjectStoreReader`).
#[derive(Debug)]
pub struct AzureBlobObjectStoreReader {
    clouds: Clouds,
    settings: ConnectionSettings,
    us_gov: bool,
    secret: String,
    container_url: String,
    description: String,
}

impl AzureBlobObjectStoreReader {
    /// Creates an Azure Blob container reader.
    pub fn new(
        clouds: Clouds,
        settings: ConnectionSettings,
        account_name: &str,
        container_name: &str,
    ) -> Result<Self, String> {
        let account = validate_azure_account_name(account_name)?;
        let container = validate_azure_container_name(container_name)?;
        let (us_gov, secret) = validate_azure_settings(&settings)?;
        let base = clouds.endpoints.azure_blob(&account, us_gov);
        let container_url = format!("{base}/{}", utf8_percent_encode(&container, URI_COMPONENT));
        let description = format!("{base}/{container}");
        Ok(Self {
            clouds,
            settings,
            us_gov,
            secret,
            container_url,
            description,
        })
    }
}

#[async_trait]
impl ObjectStoreReader for AzureBlobObjectStoreReader {
    fn description(&self) -> &str {
        &self.description
    }

    async fn list_objects(
        &self,
        next_token: Option<&str>,
        max_keys: usize,
    ) -> Result<ObjectStoreListPage, String> {
        let token = sign_in_for(
            &self.clouds,
            &self.settings,
            self.us_gov,
            Endpoints::azure_storage_scope(),
        )
        .await
        .map_err(|e| e.message)?;
        let max_results = max_keys.clamp(1, BLOB_LIST_MAX_RESULTS);
        let mut url = format!(
            "{}?restype=container&comp=list&maxresults={max_results}",
            self.container_url
        );
        if let Some(marker) = next_token.filter(|m| !m.is_empty()) {
            url.push_str(&format!(
                "&marker={}",
                utf8_percent_encode(marker, URI_COMPONENT)
            ));
        }
        let bytes = send_azure_http(
            &self.clouds,
            &token,
            &self.secret,
            Method::GET,
            &url,
            &[("x-ms-version", AZURE_STORAGE_SERVICE_VERSION)],
            None,
            "list blobs request",
            None,
            true,
        )
        .await
        .map_err(|e| e.message)?;
        let xml = String::from_utf8_lossy(&bytes);
        let mut objects = Vec::new();
        for blob in read_tags(&xml, "Blob") {
            let key = read_child(&blob, "Name");
            let props = read_child(&blob, "Properties");
            if key.is_empty()
                || read_child(&props, "ResourceType").eq_ignore_ascii_case("directory")
            {
                continue;
            }
            let size = read_child(&props, "Content-Length")
                .parse::<u64>()
                .unwrap_or(0);
            let last_modified = js_date_parse(&read_child(&props, "Last-Modified"))
                .and_then(DateTime::from_timestamp_millis);
            let etag = read_child(&props, "Etag");
            objects.push(ObjectStoreObject {
                key,
                size_in_bytes: size,
                last_modified,
                etag: (!etag.is_empty()).then_some(etag),
            });
        }
        let next = read_tag(&xml, "NextMarker");
        Ok(ObjectStoreListPage {
            objects,
            next_token: (!next.is_empty()).then_some(next),
        })
    }

    async fn read_object_start(&self, key: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        let limit = max_bytes.min(OBJECT_READ_MAX_BYTES);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let token = sign_in_for(
            &self.clouds,
            &self.settings,
            self.us_gov,
            Endpoints::azure_storage_scope(),
        )
        .await
        .map_err(|e| e.message)?;
        let url = format!("{}/{}", self.container_url, encode_blob_path(key));
        let range = format!("bytes=0-{}", limit - 1);
        match send_azure_http(
            &self.clouds,
            &token,
            &self.secret,
            Method::GET,
            &url,
            &[
                ("x-ms-version", AZURE_STORAGE_SERVICE_VERSION),
                ("x-ms-range", range.as_str()),
            ],
            None,
            "read blob request",
            Some(limit),
            true,
        )
        .await
        {
            Ok(mut bytes) => {
                bytes.truncate(limit);
                Ok(bytes)
            }
            Err(err) if err.status == Some(416) => Ok(Vec::new()),
            Err(err) => Err(err.message),
        }
    }
}

// ============================================================================
// Google Cloud Storage ObjectStoreReader
// ============================================================================

/// Read-only Google Cloud Storage bucket reader (`createGcsObjectStoreReader`).
#[derive(Debug)]
pub struct GcsObjectStoreReader {
    clouds: Clouds,
    settings: ConnectionSettings,
    bucket_url: String,
    description: String,
}

impl GcsObjectStoreReader {
    /// Creates a GCS bucket reader.
    pub fn new(clouds: Clouds, settings: ConnectionSettings, bucket: &str) -> Result<Self, String> {
        let bucket = assert_gcs_bucket_name(bucket).map_err(|e| e.to_string())?;
        let bucket_url = format!(
            "{}/b/{}",
            clouds.endpoints.gcp_storage(),
            utf8_percent_encode(&bucket, URI_COMPONENT)
        );
        let description = format!("gs://{bucket}");
        Ok(Self {
            clouds,
            settings,
            bucket_url,
            description,
        })
    }
}

#[async_trait]
impl ObjectStoreReader for GcsObjectStoreReader {
    fn description(&self) -> &str {
        &self.description
    }

    async fn list_objects(
        &self,
        next_token: Option<&str>,
        max_keys: usize,
    ) -> Result<ObjectStoreListPage, String> {
        let key = read_key(&self.settings).map_err(|e| e.message)?;
        let token = sign_in_with_scope(&self.clouds, &self.settings, &key, GCS_READ_SCOPE)
            .await
            .map_err(|e| e.message)?;
        let max_results = max_keys.clamp(1, GCS_LIST_MAX_RESULTS);
        let mut url = format!(
            "{}/o?maxResults={max_results}&fields={}",
            self.bucket_url,
            utf8_percent_encode("items(name,size,updated,etag),nextPageToken", URI_COMPONENT)
        );
        if let Some(page_token) = next_token.filter(|t| !t.is_empty()) {
            url.push_str(&format!(
                "&pageToken={}",
                utf8_percent_encode(page_token, URI_COMPONENT)
            ));
        }
        let response = send_gcp_json(
            &self.clouds,
            &token,
            Method::GET,
            &url,
            None,
            "objects list request",
            GCS_STORAGE_SERVICE,
            true,
        )
        .await
        .map_err(|e| e.message)?;

        let mut objects = Vec::new();
        for item in response
            .get("items")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
        {
            let Some(name) = item
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let size = match item.get("size") {
                Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
                Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
                _ => 0,
            };
            let last_modified = item
                .get("updated")
                .and_then(Value::as_str)
                .and_then(js_date_parse)
                .and_then(DateTime::from_timestamp_millis);
            let etag = item
                .get("etag")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            objects.push(ObjectStoreObject {
                key: name.to_string(),
                size_in_bytes: size,
                last_modified,
                etag,
            });
        }
        let next = response
            .get("nextPageToken")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        Ok(ObjectStoreListPage {
            objects,
            next_token: next,
        })
    }

    async fn read_object_start(&self, key: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        if key.is_empty() || key == "." || key == ".." || key.len() > GCS_MAX_OBJECT_NAME_BYTES {
            return Err(format!(
                "An object's name is 1 to {GCS_MAX_OBJECT_NAME_BYTES} bytes, and not \".\" or \"..\"."
            ));
        }
        let limit = max_bytes.min(OBJECT_READ_MAX_BYTES);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let gcp_key = read_key(&self.settings).map_err(|e| e.message)?;
        let token = sign_in_with_scope(&self.clouds, &self.settings, &gcp_key, GCS_READ_SCOPE)
            .await
            .map_err(|e| e.message)?;
        let url = format!(
            "{}/o/{}?alt=media",
            self.bucket_url,
            utf8_percent_encode(key, URI_COMPONENT)
        );
        let range = format!("bytes=0-{}", limit - 1);
        match send_gcp_http(
            &self.clouds,
            &token,
            Method::GET,
            &url,
            &[("range", range.as_str())],
            None,
            "object read request",
            GCS_STORAGE_SERVICE,
            Some(limit),
            true,
        )
        .await
        {
            Ok(mut bytes) => {
                bytes.truncate(limit);
                Ok(bytes)
            }
            Err(err) if err.status == Some(416) => Ok(Vec::new()),
            Err(err) => Err(err.message),
        }
    }
}
