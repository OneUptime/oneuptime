//! Cloud object store content sampler (Node's `Content/ObjectStoreSampler.ts`,
//! `DataSecurityRunner.sampleStorageAccount`, and the S3, Azure Blob, and GCS readers).

use super::findings::{password_fields_of, PASSWORD_FIELDS_KEY};
use super::model_files::classify_content_with_model_async;
use super::object_names::{
    is_object_excluded, list_and_group_objects, ListTurns, ListedObjectGroups, PatternGroup,
};
use super::records::{SensitiveRecords, RECORDS_KEY};
use super::sampler::ContentScanResult;
use super::setup::{ScanLimits, ScanSetup};
use crate::data_security::response::aws::{is_aws_region, is_s3_bucket_name};
use crate::data_security::response::gcp::assert_gcs_bucket_name;
use async_trait::async_trait;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_data_classifier::content_fields::{DataStoreLocationKind, LocationFindings};
use ou_data_classifier::finding_tally::{MAX_COUNTED_DISTINCT_VALUES, MAX_MASKED_SAMPLES};
use ou_data_classifier::fingerprint::FingerprintAccumulator;
use ou_data_classifier::ner_model::{get_model_warnings, ScanPart, ScanPlaces, CONTENT_STORE_KEY};
use ou_data_classifier::password_hashes::MAX_PLAINTEXT_PASSWORD_FIELDS;
use ou_data_classifier::path_pattern::to_path_pattern;
use ou_data_classifier::shadow_count::{merge_shadow_counts, ShadowCounts};
use ou_data_classifier::unplaced_fields::{
    UnplacedField, MAX_UNPLACED_FIELDS_PER_SCAN, MAX_UNPLACED_LOCATION_LENGTH,
};
use ou_data_classifier::FieldClassification;
use ou_database_agent::js::utf16_prefix;
use ou_database_agent::rows::js_date_parse;
use ou_domain_core::cloud_savings::aws::{error_code, send_aws_rest, sign_in, AwsCall};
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
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};

/// Objects listed per sampled object (`LISTING_FACTOR`).
pub const LISTING_FACTOR: usize = 10;
/// Absolute upper bound on listed objects (`MAX_LISTED_OBJECTS`).
pub const MAX_LISTED_OBJECTS: usize = 200_000;
pub(super) const LIST_PAGE_SIZE: usize = 1_000;
/// Maximum objects sampled per path pattern (`SAMPLES_PER_PATTERN`).
pub const SAMPLES_PER_PATTERN: usize = 5;
/// Days after which an unchanged etag is reread (`REREAD_AFTER_DAYS`).
pub const REREAD_AFTER_DAYS: i64 = 7;
/// Maximum etag entries remembered in `contentScanState` (`MAX_STATE_ENTRIES`), of all the
/// containers of a storage account together.
pub const MAX_STATE_ENTRIES: usize = 2_000;
const MAX_STATE_KEY_LENGTH: usize = 512;
/// The password fields kept of one object, and the longest name one is kept by.
const MAX_PASSWORD_FIELDS_PER_OBJECT: usize = 5;
const MAX_PASSWORD_FIELD_LENGTH: usize = 200;
const MAX_WARNINGS: usize = 50;
const MAX_READ_LOG_ENTRIES: usize = 200;
const MAX_ERROR_LENGTH: usize = 200;
/// Separator between object pattern and field location (`LOCATION_SEPARATOR`).
pub const LOCATION_SEPARATOR: &str = " › ";
const MAX_CONTAINERS_PER_ACCOUNT: usize = 10;
const CONTAINER_STATES_KEY: &str = "containers";
const OBJECT_READ_MAX_BYTES: usize = 10 * 1024 * 1024;
const AZURE_STORAGE_SERVICE_VERSION: &str = "2023-11-03";
const AZURE_MAX_BLOB_NAME_CHARS: usize = 1_024;
const BLOB_LIST_MAX_RESULTS: usize = 5_000;
const CONTAINER_LIST_MAX_PAGES: usize = 10;
const GCS_LIST_MAX_RESULTS: usize = 1_000;
const GCS_MAX_OBJECT_NAME_BYTES: usize = 1_024;
const GCS_READ_SCOPE: &str = "https://www.googleapis.com/auth/devstorage.read_only";
const GCS_STORAGE_SERVICE: &str = "storage.googleapis.com";
const UNREADABLE_S3_STORAGE_CLASSES: [&str; 2] = ["GLACIER", "DEEP_ARCHIVE"];

/// Known binary/archive extensions skipped before fetching (`UNREAD_EXTENSIONS`).
pub(super) fn unread_extension_format(ext: &str) -> Option<&'static str> {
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
    /// The folders in this page, each with the `/` it ends in, when one folder is listed.
    pub folders: Vec<String>,
    /// Continuation token / marker for the next page.
    pub next_token: Option<String>,
    /// Keys of the objects that are there but cannot be read, as they are archived.
    pub archived: Vec<String>,
}

/// Which of a store's objects a list holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listed<'a> {
    /// Those whose names begin with this, in all folders: "" is every object of the store.
    Under(&'a str),
    /// What stands in this folder itself: "" is the store, above all of its folders.
    In(&'a str),
}

/// Abstract read-only cloud object store reader (`ObjectStoreReader`).
#[async_trait]
pub trait ObjectStoreReader: Send + Sync {
    /// Display name for warnings (`s3://bucket`, `gs://bucket`, `https://acct.blob.../container`).
    fn description(&self) -> &str;

    /// Signs in to the cloud, which each request does by itself too: what is wrong with the
    /// connection, before the first of many.
    async fn sign_in(&self) -> Result<(), String>;

    /// Lists by name, up to `max_keys` from `next_token` on, the objects `listed` names. A token
    /// for the objects under a name is good for a later scan too.
    async fn list_objects(
        &self,
        listed: Listed<'_>,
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
    /// Its fields that hold passwords as they were typed.
    password_fields: Vec<String>,
    /// How many of its records hold sensitive data; none where the scan that read it did not say.
    records: Option<u64>,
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
                        password_fields: Vec::new(),
                        records: None,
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
                            password_fields: password_fields_of(Some(obj)),
                            records: obj.get("records").and_then(Value::as_u64),
                        },
                    );
                }
            }
            _ => {}
        }
    }
    out
}

pub(super) fn describe_error(error: &str) -> String {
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

/// A bucket, or one container of a storage account, and what the scans know of its objects.
struct Container<'r> {
    /// What stands before the names of its objects: nothing in a bucket.
    prefix: String,
    /// How it is read; none when this scan leaves it to the next.
    reader: Option<&'r dyn ObjectStoreReader>,
    previous: HashMap<String, StateEntry>,
    read_now: HashMap<String, StateEntry>,
    unchanged_keys: HashSet<String>,
    listed: ListedObjectGroups,
    /// Whether the scan ended before it came to it.
    is_left: bool,
    /// Where its scans go on in the order of its patterns.
    places: ScanPlaces,
    /// Where they go on with its names; none when one of them lists all.
    list: Option<ListTurns>,
}

impl<'r> Container<'r> {
    fn new(
        prefix: String,
        reader: Option<&'r dyn ObjectStoreReader>,
        previous_state: Option<&Map<String, Value>>,
    ) -> Self {
        Self {
            prefix,
            reader,
            previous: read_previous_etags(previous_state),
            read_now: HashMap::new(),
            unchanged_keys: HashSet::new(),
            listed: ListedObjectGroups::default(),
            is_left: true,
            places: ScanPlaces::read(previous_state),
            list: ListTurns::read(previous_state),
        }
    }

    /// Whether the scan read nothing of it, and it may hold something to read.
    fn is_unread(&self) -> bool {
        let is_unlisted = !self.listed.is_complete && self.listed.listed_keys.is_empty();
        self.is_left || is_unlisted
    }

    /// How many scans get around it, as far as they know: around its names, or its patterns.
    fn turns(&self) -> Option<usize> {
        let part = self.places.part.filter(|part| part.passed > 0);
        let of_patterns = part.map(|part| part.all.div_ceil(part.passed));
        self.list.as_ref().map(ListTurns::needed).or(of_patterns)
    }

    fn write_places(&self, places: &ScanPlaces, state: &mut Map<String, Value>) {
        places.write_to(state);
        if let Some(list) = &self.list {
            list.write_to(state);
        }
    }
}

/// Lists the objects of the containers that a scan reads, each from where its last scan stopped.
/// Their patterns take turns, the first of each container before the second of any, so that each
/// has its share of what the scan reads. The first of a container is the one where its last scan
/// stopped.
async fn list_containers(
    containers: &mut [Container<'_>],
    normalized_exclusions: &[String],
    limits: ScanLimits,
    warn: &mut (dyn FnMut(String) + Send),
) -> Vec<PatternGroup> {
    let deadline = limits.deadline;
    let read = containers.iter().filter(|it| it.reader.is_some()).count();
    let max_listed = (MAX_LISTED_OBJECTS / read.max(1))
        .min(limits.max_objects.max(1).saturating_mul(LISTING_FACTOR));
    let mut ranked: Vec<(usize, PatternGroup)> = Vec::new();
    for (number, container) in containers.iter_mut().enumerate() {
        let Some(reader) = container.reader else {
            continue;
        };
        if number > 0 && Utc::now() >= deadline {
            break;
        }
        let mut listed = list_and_group_objects(
            reader,
            (number, container.prefix.as_str()),
            container.list.as_ref(),
            normalized_exclusions,
            deadline,
            max_listed,
            warn,
        )
        .await;
        let place = container.places.scan.as_deref().unwrap_or_default();
        let first = listed
            .ordered
            .partition_point(|group| group.pattern.as_str() < place);
        listed.ordered.rotate_left(first);
        ranked.extend(std::mem::take(&mut listed.ordered).into_iter().enumerate());
        container.is_left = !listed.is_complete && Utc::now() >= deadline;
        container.listed = listed;
    }
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, group)| group).collect()
}

/// The objects that a scan reads, each with the number of its pattern: first those whose free text
/// the model had no time for, then one of each pattern in turn.
fn pick_round_robin_samples(
    ordered: &mut [PatternGroup],
    containers: &mut [Container<'_>],
    max_objects: usize,
    has_model: bool,
) -> Vec<(usize, ObjectStoreObject)> {
    let now_ms = Utc::now().timestamp_millis();
    let reread_ms = Duration::days(REREAD_AFTER_DAYS).num_milliseconds();
    let mut picks: Vec<(usize, ObjectStoreObject)> = Vec::new();

    if has_model {
        for (group_idx, group) in ordered.iter_mut().enumerate() {
            let previous = &containers[group.container].previous;
            for object in &group.objects {
                if picks.len() >= max_objects {
                    break;
                }
                if previous.get(&object.key).is_some_and(|e| e.model_pending) {
                    picks.push((group_idx, object.clone()));
                    group.picked += 1;
                }
            }
        }
    }

    for _ in 0..SAMPLES_PER_PATTERN {
        let mut picked_this_round = false;
        for (group_idx, group) in ordered.iter_mut().enumerate() {
            let container = &mut containers[group.container];
            while let Some(object) = group.objects.get(group.cursor) {
                if let Some(last) = container.previous.get(&object.key) {
                    if last.model_pending {
                        if has_model {
                            // It is among the first ones.
                            group.cursor += 1;
                            continue;
                        }
                    } else if object.etag.as_deref() == Some(last.etag.as_str())
                        && now_ms.saturating_sub(last.read_at_ms) < reread_ms
                    {
                        container.unchanged_keys.insert(object.key.clone());
                        group.cursor += 1;
                        continue;
                    }
                }
                if picks.len() < max_objects {
                    picks.push((group_idx, object.clone()));
                    group.cursor += 1;
                    group.picked += 1;
                    picked_this_round = true;
                }
                break;
            }
        }
        if !picked_this_round || picks.len() >= max_objects {
            break;
        }
    }
    picks
}

/// Samples an object store bucket or container by path pattern (`sampleObjectStore`).
pub async fn sample_object_store(
    reader: &dyn ObjectStoreReader,
    exclusions: &[String],
    previous_state: Option<&Map<String, Value>>,
    setup: &ScanSetup,
) -> ContentScanResult {
    let mut bucket = [Container::new(String::new(), Some(reader), previous_state)];
    let (mut result, mut etags) =
        sample_containers(&mut bucket, exclusions, previous_state, setup).await;
    let [bucket] = bucket;
    let mut state = state_of(etags.pop().unwrap_or_default());
    let places = if bucket.is_unread() {
        bucket.places.clone().unmoved()
    } else {
        bucket.places.clone()
    };
    bucket.write_places(&places, &mut state);
    result.next_state = Some(state);
    result
}

/// Samples the containers that have a reader, all of them within the limits of one scan. Gives what
/// it found, and for each container what the next scan knows of its objects.
async fn sample_containers(
    containers: &mut [Container<'_>],
    exclusions: &[String],
    previous_state: Option<&Map<String, Value>>,
    setup: &ScanSetup,
) -> (ContentScanResult, Vec<Map<String, Value>>) {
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
    let mut ordered = list_containers(containers, &normalized_exclusions, limits, &mut warn).await;
    result.is_complete = containers
        .iter()
        .all(|container| container.reader.is_none() || container.listed.is_complete);

    // 2. Round-robin picks across patterns (SAMPLES_PER_PATTERN rounds).
    let max_objects = limits.max_objects;
    let has_model = setup.model.is_some();
    let picks = pick_round_robin_samples(&mut ordered, containers, max_objects, has_model);
    for group in ordered.iter().filter(|group| group.is_left()) {
        containers[group.container].is_left = true;
    }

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
    let mut password_fields: BTreeSet<String> = BTreeSet::new();
    let mut unplaced_fields: Vec<UnplacedField> = Vec::new();
    let mut shadow_counts = ShadowCounts::new();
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
        ordered[group_idx].is_read = true;
        let PatternGroup {
            container, pattern, ..
        } = &ordered[group_idx];
        let container = &mut containers[*container];
        let Some(reader) = container.reader else {
            continue;
        };
        container.is_left = false;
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
                        "Could not read {}{}: {}",
                        container.prefix,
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
            let entry = format!("{}{}", container.prefix, object.key);
            result.read_log.push(entry);
        }
        if let Some(ref etag) = object.etag {
            if object.key.len() <= MAX_STATE_KEY_LENGTH {
                container.read_now.insert(
                    object.key.clone(),
                    StateEntry {
                        etag: etag.clone(),
                        read_at_ms: Utc::now().timestamp_millis(),
                        model_pending: false,
                        password_fields: Vec::new(),
                        records: None,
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
                        if let Some(entry) = container.read_now.get_mut(&object.key) {
                            entry.model_pending = true;
                        }
                    }
                    has_model_started = true;
                }
            }
        }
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
        let its_password_fields: Vec<String> = classification
            .plaintext_password_fields
            .iter()
            .take(MAX_PASSWORD_FIELDS_PER_OBJECT)
            .map(|field| utf16_prefix(field, MAX_PASSWORD_FIELD_LENGTH).to_string())
            .collect();
        password_fields.extend(
            its_password_fields
                .iter()
                .map(|field| format!("{prefix}{field}")),
        );
        result.rows_read += classification.record_count as u64;
        let scale = if is_truncated && classification.record_count > 1 && !bytes.is_empty() {
            (object.size_in_bytes as f64) / (bytes.len() as f64)
        } else {
            1.0
        };
        let records = (classification.records_with_sensitive as f64) * scale;
        if let Some(entry) = container.read_now.get_mut(&object.key) {
            entry.password_fields = its_password_fields;
            entry.records = Some(records.round() as u64);
        }
        let stats = pattern_stats.entry(group_idx).or_insert((0, 0.0));
        stats.0 += 1;
        stats.1 += records;
    }

    let known = SensitiveRecords::read(previous_state.and_then(|state| state.get(RECORDS_KEY)));
    note_sensitive_records(&mut result, &ordered, pattern_stats, containers, &known);
    note_places(&ordered, containers);
    let entries = next_entries(containers);
    for (number, key, entry) in &entries {
        let prefix = &containers[*number].prefix;
        if !entry.password_fields.is_empty()
            && !is_object_excluded(prefix, key, &normalized_exclusions)
        {
            let pattern = format!("{prefix}{}", to_path_pattern(key));
            password_fields.extend(
                entry
                    .password_fields
                    .iter()
                    .map(|field| format!("{pattern}{LOCATION_SEPARATOR}{field}")),
            );
        }
    }
    for warning in get_model_warnings(setup.model.as_ref(), CONTENT_STORE_KEY) {
        warn(warning);
    }

    result.locations = findings.into_locations();
    result.unplaced_fields = unplaced_fields;
    if !setup.shadow_detectors.is_empty() {
        result.shadow_counts = shadow_counts;
    }
    result.fingerprints = fingerprints.fingerprints();
    result.plaintext_password_fields = password_fields
        .into_iter()
        .take(MAX_PLAINTEXT_PASSWORD_FIELDS)
        .collect();
    result.warnings = warnings;
    (result, etags_of(entries, containers.len()))
}

/// Notes how many records hold sensitive data in each pattern, scaled to all its objects from those
/// that are known: the ones `read` now, with how many they are and how many such records they hold,
/// and the ones an earlier scan read that are still there. A pattern whose objects are all gone
/// holds none. A scan that lists a part of the names sees a part of a pattern's objects, so what it
/// counts stands only where no more are `known`.
fn note_sensitive_records(
    result: &mut ContentScanResult,
    ordered: &[PatternGroup],
    mut read: HashMap<usize, (usize, f64)>,
    containers: &[Container<'_>],
    known: &SensitiveRecords,
) {
    let numbers: HashMap<&str, usize> = ordered
        .iter()
        .enumerate()
        .map(|(number, group)| (group.pattern.as_str(), number))
        .collect();
    for container in containers {
        let is_gone = container.listed.is_gone();
        for (key, entry) in &container.previous {
            let pattern = format!("{}{}", container.prefix, to_path_pattern(key));
            match (numbers.get(pattern.as_str()), entry.records) {
                (None, _) if container.listed.is_whole && is_gone(key) => {
                    result.sensitive_records.insert(pattern, 0);
                }
                (Some(number), Some(records))
                    if !is_gone(key) && !container.read_now.contains_key(key) =>
                {
                    let known = read.entry(*number).or_default();
                    known.0 += 1;
                    known.1 += records as f64;
                }
                _ => {}
            }
        }
        let is_all_listed = container.reader.is_none() || container.listed.is_whole;
        result.has_unread |= !container.unchanged_keys.is_empty() || !is_all_listed;
    }
    for (number, (objects, records)) in read {
        let group = &ordered[number];
        let scale = group.objects.len() as f64 / objects.max(1) as f64;
        let records = (records * scale).round() as i64;
        if containers[group.container].listed.is_whole || records >= known.of(&group.pattern) {
            result
                .sensitive_records
                .insert(group.pattern.clone(), records);
        }
    }
}

/// Notes where the next scan goes on in each container that this one read: at the first pattern
/// that it left. Where a scan lists a part of the names, the next one lists the same until each of
/// their patterns had its turn, and then those after them.
fn note_places(ordered: &[PatternGroup], containers: &mut [Container<'_>]) {
    for (number, container) in containers.iter_mut().enumerate() {
        if container.is_unread() {
            continue;
        }
        let own: Vec<&PatternGroup> = ordered
            .iter()
            .filter(|group| group.container == number)
            .collect();
        let left = own.iter().position(|group| group.is_left());
        // Those before the place of the last scan are the last ones now, and had their turn then.
        let place = container.places.scan.take().unwrap_or_default();
        let first = own.iter().position(|group| group.pattern < place);
        let had_turns = left.is_none_or(|left| first.is_some_and(|first| left >= first));
        container.list = container
            .listed
            .next_turns(container.list.take(), had_turns);
        let part = |passed| ScanPart {
            passed,
            all: own.len().max(1),
        };
        let (left, part) = match &container.list {
            None => (left, left.map(part)),
            // How many names there are, only the end of the list says.
            Some(list) => (
                left.filter(|_| !had_turns),
                list.is_under_way().then(|| part(0)),
            ),
        };
        container.places = ScanPlaces {
            scan: left.map(|left| own[left].pattern.clone()),
            model: None,
            part,
        };
    }
}

/// What the next scan knows of the objects, each with the number of its container: those read now,
/// and those read earlier that are still there. The ones with passwords stay first, as these count
/// until they are read again.
fn next_entries(containers: &mut [Container<'_>]) -> Vec<(usize, String, StateEntry)> {
    let mut entries: Vec<(usize, String, StateEntry)> = Vec::new();
    for (number, container) in containers.iter_mut().enumerate() {
        let read_now = std::mem::take(&mut container.read_now);
        let is_gone = container.listed.is_gone();
        let kept: Vec<(String, StateEntry)> = std::mem::take(&mut container.previous)
            .into_iter()
            .filter(|(key, _)| !read_now.contains_key(key) && !is_gone(key))
            .collect();
        entries.extend(
            read_now
                .into_iter()
                .chain(kept)
                .map(|(key, entry)| (number, key, entry)),
        );
    }
    entries.sort_by_key(|(number, key, entry)| {
        (
            entry.password_fields.is_empty(),
            Reverse(entry.read_at_ms),
            !containers[*number].unchanged_keys.contains(key),
        )
    });
    entries.truncate(MAX_STATE_ENTRIES);
    entries
}

/// The objects of each of `count` containers, as a store's state keeps them.
fn etags_of(entries: Vec<(usize, String, StateEntry)>, count: usize) -> Vec<Map<String, Value>> {
    let mut etags = vec![Map::new(); count];
    for (number, key, entry) in entries {
        let iso = DateTime::from_timestamp_millis(entry.read_at_ms)
            .unwrap_or_else(Utc::now)
            .to_rfc3339_opts(SecondsFormat::Millis, true);
        let mut obj = Map::new();
        obj.insert("etag".to_string(), json!(entry.etag));
        obj.insert("readAt".to_string(), json!(iso));
        if entry.model_pending {
            obj.insert("modelPending".to_string(), json!(true));
        }
        if let Some(records) = entry.records {
            obj.insert("records".to_string(), json!(records));
        }
        if !entry.password_fields.is_empty() {
            obj.insert(
                PASSWORD_FIELDS_KEY.to_string(),
                json!(entry.password_fields),
            );
        }
        etags[number].insert(key, Value::Object(obj));
    }
    etags
}

fn state_of(etags: Map<String, Value>) -> Map<String, Value> {
    Map::from_iter([("etags".to_string(), Value::Object(etags))])
}

/// Samples an Azure Storage Account, at most 10 of its containers in one scan
/// (`DataSecurityRunner.sampleStorageAccount`). The next scan starts with those that this one did
/// not come to.
pub async fn sample_storage_account(
    containers: &[String],
    exclusions: &[String],
    previous_state: Option<&Map<String, Value>>,
    setup: &ScanSetup,
    make_reader: impl Fn(&str) -> Result<Box<dyn ObjectStoreReader>, String>,
) -> Result<ContentScanResult, String> {
    let known = previous_state
        .and_then(|state| state.get(CONTAINER_STATES_KEY))
        .and_then(Value::as_object);
    let start = ScanPlaces::read(previous_state).start_in(containers);
    let names: Vec<&str> = containers[start..]
        .iter()
        .chain(&containers[..start])
        .map(String::as_str)
        .collect();
    let readers = names
        .iter()
        .copied()
        .take(MAX_CONTAINERS_PER_ACCOUNT)
        .map(make_reader)
        .collect::<Result<Vec<_>, _>>()?;
    let mut parts: Vec<Container> = names
        .iter()
        .enumerate()
        .map(|(number, name)| {
            let state = known.and_then(|known| known.get(*name));
            let reader = readers.get(number).map(|reader| reader.as_ref());
            Container::new(format!("{name}/"), reader, state.and_then(Value::as_object))
        })
        .collect();
    let (mut result, etags) =
        sample_containers(&mut parts, exclusions, previous_state, setup).await;

    let left: Vec<&str> = names
        .iter()
        .zip(&parts)
        .filter_map(|(name, part)| part.is_left.then_some(*name))
        .collect();
    if !left.is_empty() {
        result.is_complete = false;
        // Before the others: a scan keeps so many warnings and no more.
        let warning = format!(
            "Containers left to the next scan, which starts with them: {} of {}.",
            left.len(),
            names.len()
        );
        result.warnings.insert(0, warning);
        result.warnings.truncate(MAX_WARNINGS);
    }
    let mut states = Map::new();
    for ((name, etags), part) in names.iter().zip(etags).zip(&parts) {
        let mut state = Map::new();
        if !etags.is_empty() {
            state = state_of(etags);
        }
        part.write_places(&part.places, &mut state);
        if !state.is_empty() {
            states.insert(name.to_string(), Value::Object(state));
        }
    }
    let mut state = Map::from_iter([(CONTAINER_STATES_KEY.to_string(), Value::Object(states))]);
    // A container with more names or patterns than its share of a scan has several turns, and the
    // account is read whole when the one with the most of them is.
    let turns = parts
        .iter()
        .filter_map(Container::turns)
        .fold(1, usize::max);
    let passed = parts.iter().position(|part| part.is_left);
    let part = ScanPart {
        passed: passed.unwrap_or(names.len()),
        all: names.len().saturating_mul(turns),
    };
    let places = ScanPlaces {
        scan: left.first().map(ToString::to_string),
        model: None,
        part: Some(part).filter(|part| part.passed < part.all),
    };
    places.write_to(&mut state);
    result.next_state = Some(state);
    Ok(result)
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

    /// What its requests are signed with.
    async fn call(&self) -> Result<AwsCall, String> {
        let account = &self.account_number;
        sign_in(&self.clouds, &self.settings, &self.region, account)
            .await
            .map_err(|e| e.message)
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

    async fn sign_in(&self) -> Result<(), String> {
        self.call().await.map(drop)
    }

    async fn list_objects(
        &self,
        listed: Listed<'_>,
        next_token: Option<&str>,
        max_keys: usize,
    ) -> Result<ObjectStoreListPage, String> {
        let call = self.call().await?;
        let capped = max_keys.clamp(1, LIST_PAGE_SIZE).to_string();
        let mut query: Vec<(&str, &str)> = vec![
            ("list-type", "2"),
            ("max-keys", capped.as_str()),
            ("encoding-type", "url"),
        ];
        let token = next_token.filter(|token| !token.is_empty());
        match listed {
            Listed::In(folder) => {
                query.extend([("delimiter", "/"), ("prefix", folder)]);
                query.extend(token.map(|token| ("continuation-token", token)));
            }
            Listed::Under(start) => {
                query.extend((!start.is_empty()).then_some(("prefix", start)));
                // S3 does not say how long a token of its own is good for: a name always is.
                query.extend(token.map(|name| ("start-after", name)));
            }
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
        let name = |written: String| {
            if encoded {
                decode_s3_url_key(&written)
            } else {
                written
            }
        };
        let mut objects = Vec::new();
        let mut archived = Vec::new();
        let mut last = String::new();
        for item in read_tags(&xml, "Contents") {
            let key = name(read_child(&item, "Key"));
            let storage_class = read_child(&item, "StorageClass").to_uppercase();
            if key.is_empty() {
                continue;
            }
            last.clone_from(&key);
            if UNREADABLE_S3_STORAGE_CLASSES.contains(&storage_class.as_str()) {
                archived.push(key);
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
        let folders = read_tags(&xml, "CommonPrefixes")
            .iter()
            .map(|item| name(read_child(item, "Prefix")))
            .collect();
        let is_truncated = read_tag(&xml, "IsTruncated").eq_ignore_ascii_case("true");
        let next = match listed {
            Listed::In(_) => read_tag(&xml, "NextContinuationToken"),
            Listed::Under(_) => last,
        };
        Ok(ObjectStoreListPage {
            objects,
            folders,
            next_token: (is_truncated && !next.is_empty()).then_some(next),
            archived,
        })
    }

    async fn read_object_start(&self, key: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        validate_object_key(key)?;
        let limit = max_bytes.min(OBJECT_READ_MAX_BYTES);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let call = self.call().await?;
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
    let us_gov = settings
        .is_azure_government()
        .map_err(|error| error.message)?;
    Ok((us_gov, secret))
}

/// What asks Azure and Google for `listed` alone.
fn listed_query(listed: Listed<'_>) -> String {
    match listed {
        Listed::Under("") => String::new(),
        Listed::Under(start) => {
            format!("&prefix={}", utf8_percent_encode(start, URI_COMPONENT))
        }
        Listed::In(folder) => {
            let folder = utf8_percent_encode(folder, URI_COMPONENT);
            format!("&delimiter=%2F&prefix={folder}")
        }
    }
}

/// Rejects an empty object key or one containing a `.` or `..` path segment before it is
/// placed into a request URL (URL normalization folds dot segments away, which could read a
/// different object or container). Shared by S3, Azure Blob, and Google Cloud Storage readers.
fn validate_object_key(key: &str) -> Result<(), String> {
    if key.is_empty() || key.split('/').any(|seg| seg == "." || seg == "..") {
        let prefix: String = key.chars().take(100).collect();
        return Err(format!(
            "The object \"{prefix}\" has a \".\" or \"..\" in its key and is not read."
        ));
    }
    Ok(())
}

fn encode_blob_path(key: &str) -> Result<String, String> {
    validate_object_key(key)?;
    if key.chars().count() > AZURE_MAX_BLOB_NAME_CHARS {
        return Err(format!(
            "A blob's name is 1 to {AZURE_MAX_BLOB_NAME_CHARS} characters."
        ));
    }
    Ok(key
        .split('/')
        .map(|seg| utf8_percent_encode(seg, URI_COMPONENT).to_string())
        .collect::<Vec<_>>()
        .join("/"))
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

    async fn token(&self) -> Result<String, String> {
        let scope = Endpoints::azure_storage_scope();
        sign_in_for(&self.clouds, &self.settings, self.us_gov, scope)
            .await
            .map_err(|e| e.message)
    }
}

#[async_trait]
impl ObjectStoreReader for AzureBlobObjectStoreReader {
    fn description(&self) -> &str {
        &self.description
    }

    async fn sign_in(&self) -> Result<(), String> {
        self.token().await.map(drop)
    }

    async fn list_objects(
        &self,
        listed: Listed<'_>,
        next_token: Option<&str>,
        max_keys: usize,
    ) -> Result<ObjectStoreListPage, String> {
        let token = self.token().await?;
        let max_results = max_keys.clamp(1, BLOB_LIST_MAX_RESULTS);
        let mut url = format!(
            "{}?restype=container&comp=list&maxresults={max_results}",
            self.container_url
        );
        url.push_str(&listed_query(listed));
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
        let folders = read_tags(&xml, "BlobPrefix")
            .iter()
            .map(|item| read_child(item, "Name"))
            .collect();
        let next = read_tag(&xml, "NextMarker");
        Ok(ObjectStoreListPage {
            objects,
            folders,
            next_token: (!next.is_empty()).then_some(next),
            archived: Vec::new(),
        })
    }

    async fn read_object_start(&self, key: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        let encoded_path = encode_blob_path(key)?;
        let limit = max_bytes.min(OBJECT_READ_MAX_BYTES);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let token = self.token().await?;
        let url = format!("{}/{encoded_path}", self.container_url);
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

    async fn token(&self) -> Result<String, String> {
        let key = read_key(&self.settings).map_err(|e| e.message)?;
        sign_in_with_scope(&self.clouds, &self.settings, &key, GCS_READ_SCOPE)
            .await
            .map_err(|e| e.message)
    }
}

#[async_trait]
impl ObjectStoreReader for GcsObjectStoreReader {
    fn description(&self) -> &str {
        &self.description
    }

    async fn sign_in(&self) -> Result<(), String> {
        self.token().await.map(drop)
    }

    async fn list_objects(
        &self,
        listed: Listed<'_>,
        next_token: Option<&str>,
        max_keys: usize,
    ) -> Result<ObjectStoreListPage, String> {
        let token = self.token().await?;
        let max_results = max_keys.clamp(1, GCS_LIST_MAX_RESULTS);
        let mut url = format!(
            "{}/o?maxResults={max_results}&fields={}",
            self.bucket_url,
            utf8_percent_encode(
                "items(name,size,updated,etag),prefixes,nextPageToken",
                URI_COMPONENT
            )
        );
        url.push_str(&listed_query(listed));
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
        let folders = response
            .get("prefixes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        Ok(ObjectStoreListPage {
            objects,
            folders,
            next_token: next,
            archived: Vec::new(),
        })
    }

    async fn read_object_start(&self, key: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        validate_object_key(key)?;
        if key.len() > GCS_MAX_OBJECT_NAME_BYTES {
            return Err(format!(
                "An object's name is 1 to {GCS_MAX_OBJECT_NAME_BYTES} bytes, and not \".\" or \"..\"."
            ));
        }
        let limit = max_bytes.min(OBJECT_READ_MAX_BYTES);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let token = self.token().await?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::content_scan::rounds::ScanRounds;
    use crate::data_security::content_scan::setup::{finder_of, ScanLimits};
    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
    use axum::body::Bytes;
    use axum::extract::{Path, Query};
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::{any, get, post};
    use axum::Router;
    use base64::Engine as _;
    use ou_data_classifier::custom_data_type_detector::{
        CustomDataTypeDefinition, CustomDataTypeValidator,
    };
    use ou_data_classifier::data_confidence::DataConfidence;
    use ou_data_classifier::finding_tally::DataTypeTallyJson;
    use ou_data_classifier::ner_model::{
        EntityRecognizer, ModelBudget, ModelScanContext, ModelStoreBudget,
    };
    use ou_data_classifier::recognized_entity::{RecognizedDataType, RecognizedEntity};
    use ou_data_classifier::shadow_count::{compile_shadow_detectors, ShadowDraft};
    use ou_data_classifier::{Scanner, ScannerOptions};
    use ou_domain_core::cloud_savings::aws::AwsKeys;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

    fn conn_settings(provider: &str, config: Value, secrets: Value) -> ConnectionSettings {
        ConnectionSettings {
            project_id: uuid::Uuid::new_v4(),
            connection_id: uuid::Uuid::new_v4(),
            provider: provider.to_string(),
            config: config.as_object().cloned().unwrap_or_default(),
            secrets: secrets.as_object().cloned().unwrap_or_default(),
        }
    }

    fn test_aws_keys() -> AwsKeys {
        AwsKeys {
            access_key_id: "SERVERKEY".to_string(),
            secret_access_key: "SERVERSECRET".to_string(),
            session_token: None,
        }
    }

    fn make_gcp_sa_json() -> TestResult<String> {
        let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)
            .map_err(|e| format!("rsa key: {e:?}"))?;
        let der: Pkcs8V1Der<'static> = key.as_der().map_err(|e| format!("der: {e:?}"))?;
        let body = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
        let pem = format!("-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n");
        Ok(json!({
            "type": "service_account",
            "project_id": "demo-proj",
            "private_key_id": "k1",
            "client_email": "reader@demo-proj.iam.gserviceaccount.com",
            "private_key": pem,
            "token_uri": "https://oauth2.googleapis.com/token"
        })
        .to_string())
    }

    #[derive(Debug)]
    struct FakeRecognizer;

    impl EntityRecognizer for FakeRecognizer {
        fn recognize(
            &self,
            texts: &[String],
            _budget: &ModelStoreBudget,
        ) -> Result<HashMap<String, Vec<RecognizedEntity>>, String> {
            let mut out = HashMap::new();
            for t in texts {
                let entities = if let Some(pos) = t.find("Alice Example") {
                    vec![RecognizedEntity {
                        data_type: RecognizedDataType::PersonName,
                        start: pos,
                        end: pos + "Alice Example".len(),
                        score: 0.99,
                    }]
                } else {
                    Vec::new()
                };
                out.insert(t.clone(), entities);
            }
            Ok(out)
        }
    }

    fn make_setup(
        max_objects: usize,
        max_bytes_per_object: usize,
        max_bytes_total: u64,
        deadline: DateTime<Utc>,
        model: Option<ModelScanContext>,
        with_shadow: bool,
    ) -> ScanSetup {
        let shadow_detectors = if with_shadow {
            let def = CustomDataTypeDefinition {
                data_type_id: "shadow-badge".to_string(),
                pattern: Some(r"EMP-[0-9]{6}".to_string()),
                ignore_case: false,
                keywords: Vec::new(),
                requires_keyword: false,
                name_hints: Vec::new(),
                validator: CustomDataTypeValidator::None,
            };
            compile_shadow_detectors(
                &[ShadowDraft {
                    key: "prop-1".to_string(),
                    definition: def,
                }],
                &std::collections::HashSet::new(),
                finder_of,
            )
        } else {
            Vec::new()
        };
        ScanSetup {
            scanner: Scanner::new(ScannerOptions::default()),
            limits: ScanLimits {
                max_objects,
                max_bytes_per_object,
                max_bytes_total,
                max_rows_per_table: 100,
                max_tables: 10,
                deadline,
            },
            fingerprint_key: "obj-fp-key".to_string(),
            custom_types: HashMap::new(),
            keeps_masked_samples: true,
            interval_in_hours: 24,
            wants_model: model.is_some(),
            wants_telemetry_model: false,
            model,
            is_telemetry_scan_enabled: true,
            telemetry_sample_size: 100,
            custom_detectors: Vec::new(),
            disabled_data_type_ids: HashSet::new(),
            allowed_values: HashSet::new(),
            extra_hints: Vec::new(),
            shadow_detectors,
        }
    }

    struct FakeObjectReader {
        desc: String,
        pages: Vec<Result<ObjectStoreListPage, String>>,
        bodies: HashMap<String, Result<Vec<u8>, String>>,
        list_delay_ms: u64,
        read_delay_ms: u64,
    }

    #[async_trait]
    impl ObjectStoreReader for FakeObjectReader {
        fn description(&self) -> &str {
            &self.desc
        }

        async fn sign_in(&self) -> Result<(), String> {
            Ok(())
        }

        async fn list_objects(
            &self,
            _listed: Listed<'_>,
            next_token: Option<&str>,
            _max_keys: usize,
        ) -> Result<ObjectStoreListPage, String> {
            if self.list_delay_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(self.list_delay_ms)).await;
            }
            let idx = next_token
                .and_then(|t| t.parse::<usize>().ok())
                .unwrap_or(0);
            self.pages
                .get(idx)
                .cloned()
                .unwrap_or_else(|| Ok(ObjectStoreListPage::default()))
        }

        async fn read_object_start(&self, key: &str, _max_bytes: usize) -> Result<Vec<u8>, String> {
            if self.read_delay_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(self.read_delay_ms)).await;
            }
            self.bodies
                .get(key)
                .cloned()
                .unwrap_or_else(|| Err("missing object".to_string()))
        }
    }

    fn make_cls(
        dt: &str,
        match_count: u64,
        value_count: u64,
        confidence: DataConfidence,
        samples: &[&str],
        distinct: u64,
    ) -> FieldClassification {
        FieldClassification {
            found: DataTypeTallyJson {
                data_type_id: dt.to_string(),
                match_count,
                test_value_count: 0,
                confidence,
                masked_samples: samples.iter().map(|s| (*s).to_string()).collect(),
                distinct_values: distinct,
                distinct_values_capped: false,
            },
            match_ratio: 0.5,
            value_count: value_count as usize,
            values_with_match: match_count as usize,
            is_free_text: false,
            name_hinted: false,
            found_by_name: true,
            found_by_context: false,
            found_by_model: false,
            matched_value_indexes: None,
        }
    }

    #[test]
    fn pure_object_store_helpers_cover_extensions_etags_merges_and_validators() {
        let unread_exts = [
            "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "tif", "tiff", "heic", "mp4", "mov",
            "avi", "mkv", "webm", "mp3", "wav", "flac", "ogg", "m4a", "parquet", "avro", "orc",
            "arrow", "feather", "pdf", "tar", "tgz", "7z", "rar", "bz2", "xz", "zst", "exe", "dll",
            "so", "dylib", "class", "jar", "war", "pyc", "wasm", "iso", "dmg", "woff", "woff2",
            "ttf", "otf",
        ];
        for ext in unread_exts {
            assert!(unread_extension_format(ext).is_some(), "expected {ext}");
        }
        assert!(unread_extension_format("csv").is_none());

        let mut prev_map = Map::new();
        prev_map.insert(
            "etags".to_string(),
            json!({
                "legacy.csv": "etag-1",
                "modern.csv": {"etag": "etag-2", "readAt": "2026-12-20T00:00:00.000Z", "modelPending": true},
                "ignored": 42
            }),
        );
        let etags = read_previous_etags(Some(&prev_map));
        assert_eq!(
            etags.get("legacy.csv").map(|e| e.etag.as_str()),
            Some("etag-1")
        );
        assert_eq!(etags.get("modern.csv").map(|e| e.model_pending), Some(true));
        assert!(!etags.contains_key("ignored"));

        let long = format!("{}\nsecond line", "x".repeat(300));
        assert_eq!(describe_error(&long).len(), MAX_ERROR_LENGTH);

        let a_zero = make_cls("email-address", 0, 0, DataConfidence::Low, &["a@***"], 1);
        let b_high = make_cls(
            "email-address",
            5,
            10,
            DataConfidence::High,
            &["a@***", "b@***", "c@***", "d@***", "e@***", "f@***"],
            MAX_COUNTED_DISTINCT_VALUES as u64 + 5,
        );
        let m1 = merge_classifications(&a_zero, &b_high);
        assert_eq!(m1.found.confidence, DataConfidence::High);
        assert!(m1.found.distinct_values_capped);
        assert_eq!(m1.found.masked_samples.len(), MAX_MASKED_SAMPLES);
        let m2 = merge_classifications(&b_high, &a_zero);
        assert_eq!(m2.found.confidence, DataConfidence::High);
        let m3 = merge_classifications(&a_zero, &a_zero);
        assert_eq!(m3.match_ratio, 0.0);
        let m4 = merge_classifications(&b_high, &b_high);
        assert_eq!(m4.found.match_count, 10);

        let loc_empty = LocationFindings {
            location: String::new(),
            location_kind: DataStoreLocationKind::Text,
            classifications: vec![b_high.clone()],
            sample_records: None,
        };
        assert_eq!(
            pattern_location("logs/*.txt", &loc_empty),
            ("logs/*.txt".to_string(), DataStoreLocationKind::Object)
        );
        let loc_text = LocationFindings {
            location: "body".to_string(),
            location_kind: DataStoreLocationKind::Text,
            classifications: vec![b_high],
            sample_records: None,
        };
        assert_eq!(
            pattern_location("logs/*.txt", &loc_text),
            (
                "logs/*.txt › body".to_string(),
                DataStoreLocationKind::Object
            )
        );
        let mut acc = FindingsAcc::new();
        acc.add("logs/*.txt", &loc_text);
        acc.add("logs/*.txt", &loc_text);
        let merged_locs = acc.into_locations();
        assert_eq!(merged_locs.len(), 1);
        assert_eq!(merged_locs[0].classifications[0].found.match_count, 10);

        assert!(validate_azure_account_name("ab").is_err());
        assert!(validate_azure_account_name("bad_acct").is_err());
        assert_eq!(
            validate_azure_account_name("Acct01").ok().as_deref(),
            Some("acct01")
        );
        assert_eq!(
            validate_azure_container_name("$web").ok().as_deref(),
            Some("$web")
        );
        assert_eq!(
            validate_azure_container_name("my-data-1").ok().as_deref(),
            Some("my-data-1")
        );
        assert!(validate_azure_container_name("bad--name").is_err());
        assert_eq!(decode_s3_url_key("dir/a+b%20c.csv"), "dir/a b c.csv");
        assert_eq!(unquote("\"abc\""), "abc");
        assert_eq!(
            encode_blob_path("dir/a b/c.csv").as_deref(),
            Ok("dir/a%20b/c.csv")
        );
        assert_eq!(
            encode_blob_path("dir/.hidden/file..v1.csv").as_deref(),
            Ok("dir/.hidden/file..v1.csv")
        );
        for bad in [
            "",
            ".",
            "..",
            "./a.csv",
            "../a.csv",
            "a/./dot.csv",
            "a/../up.csv",
            "a/../../other/x.csv",
            "a/.",
            "a/..",
        ] {
            assert!(
                encode_blob_path(bad).is_err_and(|err| {
                    err.contains("has a \".\" or \"..\" in its key and is not read.")
                }),
                "dot-segment or empty blob key must be refused: {bad:?}"
            );
        }
        let overlong = "a".repeat(AZURE_MAX_BLOB_NAME_CHARS + 1);
        assert!(encode_blob_path(&overlong).is_err());

        let bad_tenant = conn_settings("azure", json!({"tenantId":"bad"}), json!({}));
        assert!(validate_azure_settings(&bad_tenant).is_err());
        let bad_client = conn_settings(
            "azure",
            json!({"tenantId":"contoso.onmicrosoft.com","clientId":"not-a-guid"}),
            json!({}),
        );
        assert!(validate_azure_settings(&bad_client).is_err());
        let no_secret = conn_settings(
            "azure",
            json!({"tenantId":"contoso.onmicrosoft.com","clientId":"11111111-2222-3333-4444-555555555555"}),
            json!({}),
        );
        assert!(validate_azure_settings(&no_secret).is_err());
        let gov_ok = conn_settings(
            "azure",
            json!({"tenantId":"contoso.onmicrosoft.com","clientId":"11111111-2222-3333-4444-555555555555","cloud":"usgov"}),
            json!({"clientSecret":"topsecret"}),
        );
        assert_eq!(
            validate_azure_settings(&gov_ok).ok(),
            Some((true, "topsecret".to_string()))
        );
    }

    #[tokio::test]
    async fn sample_object_store_and_storage_account_cover_incremental_caps_errors_and_model(
    ) -> TestResult {
        let now = Utc::now();
        let csv_body = b"email,password,badge,note,mystery\nalice@example.com,PlainSecretPass123!,EMP-123456,Call Alice Example now,some random value\nbob@example.com,PlainSecretPass456!,EMP-654321,Another row,val2\n".to_vec();

        let err_reader = FakeObjectReader {
            desc: "s3://broken".to_string(),
            pages: vec![Err("AccessDenied\nmore detail".to_string())],
            bodies: HashMap::new(),
            list_delay_ms: 0,
            read_delay_ms: 0,
        };
        let setup_ok = make_setup(5, 4096, 100_000, now + Duration::minutes(5), None, false);
        let res_err = sample_object_store(&err_reader, &[], None, &setup_ok).await;
        assert!(!res_err.is_complete);
        assert!(res_err
            .warnings
            .iter()
            .any(|w| w.contains("Could not list")));

        let setup_expired = make_setup(5, 4096, 100_000, now - Duration::seconds(5), None, false);
        let res_exp = sample_object_store(&err_reader, &[], None, &setup_expired).await;
        assert!(!res_exp.is_complete);
        assert!(res_exp
            .warnings
            .iter()
            .any(|w| w.contains("time limit while listing")));

        let slow_list_reader = FakeObjectReader {
            desc: "s3://slow-list".to_string(),
            pages: vec![Ok(ObjectStoreListPage::default())],
            bodies: HashMap::new(),
            list_delay_ms: 150,
            read_delay_ms: 0,
        };
        let setup_short = make_setup(
            5,
            4096,
            100_000,
            Utc::now() + Duration::milliseconds(30),
            None,
            false,
        );
        let res_to = sample_object_store(&slow_list_reader, &[], None, &setup_short).await;
        assert!(!res_to.is_complete);
        assert!(res_to
            .warnings
            .iter()
            .any(|w| w.contains("time limit while listing")));

        let mut bodies = HashMap::new();
        bodies.insert("pending/p1.csv".to_string(), Ok(csv_body.clone()));
        bodies.insert("exports/2026-01-01.csv".to_string(), Ok(csv_body.clone()));
        bodies.insert(
            "exports/2026-01-02.csv".to_string(),
            Err("ReadDenied\ndetail".to_string()),
        );
        let full_reader = FakeObjectReader {
            desc: "s3://prod-bucket".to_string(),
            pages: vec![
                Ok(ObjectStoreListPage {
                    objects: vec![
                        ObjectStoreObject {
                            key: String::new(),
                            size_in_bytes: 10,
                            last_modified: Some(now),
                            etag: None,
                        },
                        ObjectStoreObject {
                            key: "folder/".to_string(),
                            size_in_bytes: 0,
                            last_modified: Some(now),
                            etag: None,
                        },
                        ObjectStoreObject {
                            key: "excluded/skip.csv".to_string(),
                            size_in_bytes: 100,
                            last_modified: Some(now),
                            etag: Some("e0".to_string()),
                        },
                        ObjectStoreObject {
                            key: "media/photo.png".to_string(),
                            size_in_bytes: 500,
                            last_modified: Some(now),
                            etag: Some("e1".to_string()),
                        },
                        ObjectStoreObject {
                            key: "pending/p1.csv".to_string(),
                            size_in_bytes: (csv_body.len() as u64) * 3,
                            last_modified: Some(now - Duration::hours(2)),
                            etag: Some("etag-pending".to_string()),
                        },
                    ],
                    next_token: Some("1".to_string()),
                    ..ObjectStoreListPage::default()
                }),
                Ok(ObjectStoreListPage {
                    objects: vec![
                        ObjectStoreObject {
                            key: "unchanged/u1.csv".to_string(),
                            size_in_bytes: 100,
                            last_modified: Some(now),
                            etag: Some("etag-same".to_string()),
                        },
                        ObjectStoreObject {
                            key: "exports/2026-01-01.csv".to_string(),
                            size_in_bytes: csv_body.len() as u64,
                            last_modified: Some(now),
                            etag: Some("etag-exp1".to_string()),
                        },
                        ObjectStoreObject {
                            key: "exports/2026-01-02.csv".to_string(),
                            size_in_bytes: csv_body.len() as u64,
                            last_modified: Some(now - Duration::minutes(1)),
                            etag: Some("etag-exp2".to_string()),
                        },
                        ObjectStoreObject {
                            key: "unsampled/z1.csv".to_string(),
                            size_in_bytes: 100,
                            last_modified: Some(now - Duration::days(3)),
                            etag: Some("etag-z1".to_string()),
                        },
                        ObjectStoreObject {
                            key: "extra/w1.csv".to_string(),
                            size_in_bytes: 100,
                            last_modified: Some(now - Duration::days(4)),
                            etag: Some("etag-w1".to_string()),
                        },
                    ],
                    ..ObjectStoreListPage::default()
                }),
            ],
            bodies,
            list_delay_ms: 0,
            read_delay_ms: 0,
        };
        let mut prev_state = Map::new();
        prev_state.insert(
            "etags".to_string(),
            json!({
                "unchanged/u1.csv": {"etag": "etag-same", "readAt": now.to_rfc3339_opts(SecondsFormat::Millis, true)},
                "pending/p1.csv": {"etag": "etag-pending", "readAt": now.to_rfc3339_opts(SecondsFormat::Millis, true), "modelPending": true},
                "vanished.csv": {"etag": "old", "readAt": now.to_rfc3339_opts(SecondsFormat::Millis, true)}
            }),
        );
        let model = ModelScanContext {
            recognizer: Arc::new(FakeRecognizer),
            budget: ModelBudget::new(10_000.0, 10_000.0),
        };
        let setup_full = make_setup(
            3,
            csv_body.len() - 10,
            100_000,
            now + Duration::minutes(5),
            Some(model),
            true,
        );
        let res_full = sample_object_store(
            &full_reader,
            &["/excluded/".to_string()],
            Some(&prev_state),
            &setup_full,
        )
        .await;
        assert!(!res_full.is_complete);
        assert!(res_full
            .warnings
            .iter()
            .any(|w| w.contains("PNG image is not supported")));
        assert!(res_full
            .warnings
            .iter()
            .any(|w| w.contains("patterns were not sampled")));
        assert!(res_full
            .warnings
            .iter()
            .any(|w| w.contains("Could not read")));
        assert_eq!(res_full.objects_read, 2);
        assert!(!res_full.sensitive_records.is_empty());
        assert!(!res_full.shadow_counts.is_empty());
        assert!(!res_full.plaintext_password_fields.is_empty());
        let next_etags = res_full
            .next_state
            .as_ref()
            .and_then(|s| s.get("etags"))
            .and_then(Value::as_object);
        assert!(next_etags.is_some_and(|m| !m.contains_key("vanished.csv")));

        let mut two_bodies = HashMap::new();
        two_bodies.insert("a/1.csv".to_string(), Ok(csv_body.clone()));
        two_bodies.insert("b/2.csv".to_string(), Ok(csv_body.clone()));
        let budget_reader = FakeObjectReader {
            desc: "s3://budget".to_string(),
            pages: vec![Ok(ObjectStoreListPage {
                objects: vec![
                    ObjectStoreObject {
                        key: "a/1.csv".to_string(),
                        size_in_bytes: csv_body.len() as u64,
                        last_modified: Some(now),
                        etag: None,
                    },
                    ObjectStoreObject {
                        key: "b/2.csv".to_string(),
                        size_in_bytes: csv_body.len() as u64,
                        last_modified: Some(now),
                        etag: None,
                    },
                ],
                ..ObjectStoreListPage::default()
            })],
            bodies: two_bodies,
            list_delay_ms: 0,
            read_delay_ms: 0,
        };
        let setup_tiny = make_setup(10, 4096, 10, now + Duration::minutes(5), None, false);
        let res_tiny = sample_object_store(&budget_reader, &[], None, &setup_tiny).await;
        assert!(!res_tiny.is_complete);
        assert!(res_tiny
            .warnings
            .iter()
            .any(|w| w.contains("read its 10 bytes")));

        let containers: Vec<String> = (1..=11).map(|i| format!("c{i}")).collect();
        let mut acct_prev = Map::new();
        acct_prev.insert("model".to_string(), json!({ "resumeAt": "c2" }));
        acct_prev.insert(
            "containers".to_string(),
            json!({"c1": {"etags": {"x.csv": {"etag": "e1", "readAt": now.to_rfc3339_opts(SecondsFormat::Millis, true)}}}}),
        );
        let acct_model = ModelScanContext {
            recognizer: Arc::new(FakeRecognizer),
            budget: ModelBudget::new(10_000.0, 10_000.0),
        };
        let setup_acct = make_setup(
            5,
            4096,
            100_000,
            now + Duration::minutes(5),
            Some(acct_model),
            true,
        );
        let acct_res = sample_storage_account(
            &containers,
            &[],
            Some(&acct_prev),
            &setup_acct,
            |container| {
                let mut map = HashMap::new();
                map.insert("data.csv".to_string(), Ok(csv_body.clone()));
                Ok(Box::new(FakeObjectReader {
                    desc: format!("https://acct.blob/{container}"),
                    pages: vec![Ok(ObjectStoreListPage {
                        objects: vec![ObjectStoreObject {
                            key: "data.csv".to_string(),
                            size_in_bytes: csv_body.len() as u64,
                            last_modified: Some(now),
                            etag: Some(format!("etag-{container}")),
                        }],
                        ..ObjectStoreListPage::default()
                    })],
                    bodies: map,
                    list_delay_ms: 0,
                    read_delay_ms: 0,
                }))
            },
        )
        .await?;
        assert!(!acct_res.is_complete);
        // Ten containers together, as one bucket.
        assert_eq!(acct_res.objects_read, 5);
        assert!(acct_res.next_state.is_some());
        assert!(!acct_res.shadow_counts.is_empty());
        assert!(!acct_res.plaintext_password_fields.is_empty());
        assert!(!acct_res.sensitive_records.is_empty());

        // The Dashboard knows each of these sentences, and shows it in the language of its reader.
        let known = ou_testkit::ScanWarnings::read()?;
        for sampled in [&res_err, &res_exp, &res_to, &res_full, &res_tiny, &acct_res] {
            let said = &sampled.warnings;
            assert!(known.unknown(said).is_empty(), "{said:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn cloud_object_store_readers_cover_s3_azure_blob_and_gcs_http_paths() -> TestResult {
        let app = Router::new()
            .route(
                "/aws/sts/{region}/",
                any(|body: Bytes| async move {
                    let text = String::from_utf8_lossy(&body);
                    if text.contains("Policy=") || !text.contains("ExternalId=") {
                        return (
                            StatusCode::FORBIDDEN,
                            "<ErrorResponse><Error><Code>AccessDenied</Code><Message>ExternalId required</Message></Error></ErrorResponse>",
                        );
                    }
                    (
                        StatusCode::OK,
                        "<AssumeRoleResponse><AssumeRoleResult><Credentials>\
                         <AccessKeyId>AKIA1</AccessKeyId><SecretAccessKey>SEC1</SecretAccessKey>\
                         <SessionToken>TOK1</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration>\
                         </Credentials></AssumeRoleResult></AssumeRoleResponse>",
                    )
                }),
            )
            .route(
                "/aws/s3/{region}/{bucket}",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    if q.get("delimiter").map(String::as_str) == Some("/") {
                        // What stands in the folder itself, in two pages.
                        return if q.get("prefix").map(String::as_str) != Some("dir/a+b c/") {
                            (StatusCode::BAD_REQUEST, "")
                        } else if q.get("continuation-token").map(String::as_str) == Some("tok2") {
                            (
                                StatusCode::OK,
                                "<ListBucketResult><EncodingType>url</EncodingType><IsTruncated>false</IsTruncated>\
                                 <Prefix>dir/a%2Bb+c/</Prefix><Delimiter>/</Delimiter>\
                                 <CommonPrefixes><Prefix>dir/a%2Bb+c/y/</Prefix></CommonPrefixes>\
                                 </ListBucketResult>",
                            )
                        } else {
                            (
                                StatusCode::OK,
                                "<ListBucketResult><EncodingType>url</EncodingType><IsTruncated>true</IsTruncated>\
                                 <NextContinuationToken>tok2</NextContinuationToken>\
                                 <Prefix>dir/a%2Bb+c/</Prefix><Delimiter>/</Delimiter>\
                                 <Contents><Key>dir/a%2Bb+c/1.csv</Key><Size>5</Size><ETag>\"e3\"</ETag></Contents>\
                                 <CommonPrefixes><Prefix>dir/a%2Bb+c/x+1/</Prefix></CommonPrefixes>\
                                 </ListBucketResult>",
                            )
                        };
                    }
                    if q.get("start-after").map(String::as_str) == Some("dir/cold.csv") {
                        return (
                            StatusCode::OK,
                            "<ListBucketResult><IsTruncated>false</IsTruncated>\
                             <Contents><Key>plain.csv</Key><Size>12</Size><ETag>\"e2\"</ETag><StorageClass>STANDARD</StorageClass></Contents>\
                             </ListBucketResult>",
                        );
                    }
                    (
                        StatusCode::OK,
                        "<ListBucketResult><EncodingType>url</EncodingType><IsTruncated>true</IsTruncated>\
                         <NextContinuationToken>tok2</NextContinuationToken>\
                         <Contents><Key>dir/a+b%20c.csv</Key><Size>50</Size><LastModified>2026-12-01T00:00:00.000Z</LastModified><ETag>\"e1\"</ETag><StorageClass>STANDARD</StorageClass></Contents>\
                         <Contents><Key>dir/cold.csv</Key><Size>99</Size><StorageClass>GLACIER</StorageClass></Contents>\
                         </ListBucketResult>",
                    )
                }),
            )
            .route(
                "/aws/s3/{region}/{bucket}/{*key}",
                get(|Path((_, _, key)): Path<(String, String, String)>| async move {
                    if key == "empty.csv" {
                        return (
                            StatusCode::RANGE_NOT_SATISFIABLE,
                            "<Error><Code>InvalidRange</Code></Error>",
                        )
                            .into_response();
                    }
                    if key == "denied.csv" {
                        return (
                            StatusCode::FORBIDDEN,
                            "<Error><Code>AccessDenied</Code><Message>denied</Message></Error>",
                        )
                            .into_response();
                    }
                    (StatusCode::PARTIAL_CONTENT, "0123456789ABCDEF").into_response()
                }),
            )
            .route(
                "/azure-login/{tenant}/oauth2/v2.0/token",
                post(|| async {
                    (
                        StatusCode::OK,
                        r#"{"access_token":"az-tok","expires_in":3600}"#,
                    )
                }),
            )
            .route(
                "/azure-blob/{account}/",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    if q.get("marker").map(String::as_str) == Some("m2") {
                        return (
                            StatusCode::OK,
                            "<EnumerationResults><Containers><Container><Name>ctr2</Name></Container></Containers><NextMarker/></EnumerationResults>",
                        );
                    }
                    (
                        StatusCode::OK,
                        "<EnumerationResults><Containers><Container><Name>ctr1</Name></Container></Containers><NextMarker>m2</NextMarker></EnumerationResults>",
                    )
                }),
            )
            .route(
                "/azure-blob/{account}/{container}",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    let next = if q.contains_key("marker") { "" } else { "bm2" };
                    if q.get("delimiter").map(String::as_str) == Some("/") {
                        let folder = q.get("prefix").cloned().unwrap_or_default();
                        return (
                            StatusCode::OK,
                            format!(
                                "<EnumerationResults><Prefix>{folder}</Prefix><Delimiter>/</Delimiter><Blobs>\
                                 <BlobPrefix><Name>{folder}x &amp; y/</Name></BlobPrefix>\
                                 <Blob><Name>{folder}1.csv</Name><Properties><Content-Length>20</Content-Length></Properties></Blob>\
                                 </Blobs><NextMarker>{next}</NextMarker></EnumerationResults>"
                            ),
                        );
                    }
                    (
                        StatusCode::OK,
                        format!(
                            "<EnumerationResults><Blobs>\
                             <Blob><Name>dir</Name><Properties><ResourceType>directory</ResourceType><Content-Length>0</Content-Length></Properties></Blob>\
                             <Blob><Name>a/b.csv</Name><Properties><Content-Length>20</Content-Length><Last-Modified>Tue, 01 Dec 2026 00:00:00 GMT</Last-Modified><Etag>\"az1\"</Etag></Properties></Blob>\
                             </Blobs><NextMarker>{next}</NextMarker></EnumerationResults>"
                        ),
                    )
                }),
            )
            .route(
                "/azure-blob/{account}/{container}/{*key}",
                get(|Path((_, _, key)): Path<(String, String, String)>| async move {
                    if key == "empty.csv" {
                        return (StatusCode::RANGE_NOT_SATISFIABLE, "").into_response();
                    }
                    if key == "denied.csv" {
                        return (StatusCode::FORBIDDEN, "denied").into_response();
                    }
                    (StatusCode::PARTIAL_CONTENT, "hello-azure-blob").into_response()
                }),
            )
            .route(
                "/gcp-token",
                post(|| async {
                    (
                        StatusCode::OK,
                        r#"{"access_token":"gcp-tok","expires_in":3600}"#,
                    )
                }),
            )
            .route(
                "/gcp-storage/b/{bucket}/o",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    if q.get("delimiter").map(String::as_str) == Some("/") {
                        let folder = q.get("prefix").cloned().unwrap_or_default();
                        let fields = q.get("fields").cloned().unwrap_or_default();
                        assert!(fields.contains(",prefixes,"), "{fields}");
                        return (
                            StatusCode::OK,
                            json!({
                                "prefixes": [format!("{folder}x & y/")],
                                "items": [{"name": format!("{folder}1.csv"), "size": "7"}]
                            })
                            .to_string(),
                        );
                    }
                    if q.get("pageToken").map(String::as_str) == Some("p2") {
                        return (
                            StatusCode::OK,
                            json!({"items": [{"name": "second.csv", "size": 7}]}).to_string(),
                        );
                    }
                    (
                        StatusCode::OK,
                        json!({
                            "items": [
                                {"name": "", "size": "1"},
                                {"name": "first.csv", "size": "42", "updated": "2026-12-01T00:00:00.000Z", "etag": "g1"}
                            ],
                            "nextPageToken": "p2"
                        })
                        .to_string(),
                    )
                }),
            )
            .route(
                "/gcp-storage/b/{bucket}/o/{key}",
                get(|Path((_, key)): Path<(String, String)>| async move {
                    if key == "empty.csv" {
                        return (StatusCode::RANGE_NOT_SATISFIABLE, "").into_response();
                    }
                    if key == "denied.csv" {
                        return (StatusCode::FORBIDDEN, "denied").into_response();
                    }
                    (StatusCode::PARTIAL_CONTENT, "hello-gcs-object").into_response()
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let base = format!("http://{addr}");
        let clouds = Clouds::local(&base, test_aws_keys())?;

        let aws_settings = conn_settings(
            "aws",
            json!({"roleArn": "arn:aws:iam::111122223333:role/ReadOnly", "externalId": "ext-1"}),
            json!({}),
        );
        assert!(AwsS3ObjectStoreReader::new(
            clouds.clone(),
            aws_settings.clone(),
            "BAD_BUCKET",
            "us-east-1",
            "111122223333"
        )
        .is_err());
        assert!(AwsS3ObjectStoreReader::new(
            clouds.clone(),
            aws_settings.clone(),
            "valid-bucket",
            "not-a-region",
            "111122223333"
        )
        .is_err());
        let s3 = AwsS3ObjectStoreReader::new(
            clouds.clone(),
            aws_settings,
            "valid-bucket",
            "",
            "111122223333",
        )?;
        assert_eq!(s3.description(), "s3://valid-bucket");
        let p1 = s3.list_objects(Listed::Under(""), None, 100).await?;
        assert_eq!(p1.objects.len(), 1);
        assert_eq!(p1.objects[0].key, "dir/a b c.csv");
        // The list goes on after its last name, which any later scan can do too.
        assert_eq!(p1.archived, ["dir/cold.csv"]);
        assert_eq!(p1.next_token.as_deref(), Some("dir/cold.csv"));
        let p2 = s3
            .list_objects(Listed::Under(""), p1.next_token.as_deref(), 100)
            .await?;
        assert_eq!(p2.objects[0].key, "plain.csv");
        assert!(p2.next_token.is_none() && p2.folders.is_empty());
        let folder = Listed::In("dir/a+b c/");
        let f1 = s3.list_objects(folder, None, 100).await?;
        assert_eq!(f1.objects[0].key, "dir/a+b c/1.csv");
        assert_eq!(f1.folders, ["dir/a+b c/x 1/"]);
        let f2 = s3
            .list_objects(folder, f1.next_token.as_deref(), 100)
            .await?;
        assert_eq!(f2.folders, ["dir/a+b c/y/"]);
        assert!(f2.objects.is_empty() && f2.next_token.is_none());
        assert!(s3.read_object_start("ok.csv", 0).await?.is_empty());
        assert!(s3.read_object_start("a/../b.csv", 10).await.is_err());
        assert_eq!(s3.read_object_start("ok.csv", 5).await?, b"01234");
        assert!(s3.read_object_start("empty.csv", 10).await?.is_empty());
        assert!(s3.read_object_start("denied.csv", 10).await.is_err());

        let az_settings = conn_settings(
            "azure",
            json!({"tenantId": "contoso.onmicrosoft.com", "clientId": "11111111-2222-3333-4444-555555555555"}),
            json!({"clientSecret": "az-secret"}),
        );
        let containers = list_azure_blob_containers(&clouds, &az_settings, "acmedata01").await?;
        assert_eq!(containers, vec!["ctr1", "ctr2"]);
        let az =
            AzureBlobObjectStoreReader::new(clouds.clone(), az_settings, "acmedata01", "ctr1")?;
        assert!(az.description().ends_with("/ctr1"));
        let ap1 = az.list_objects(Listed::Under(""), None, 100).await?;
        assert_eq!(ap1.objects.len(), 1);
        assert_eq!(ap1.objects[0].key, "a/b.csv");
        assert_eq!(ap1.next_token.as_deref(), Some("bm2"));
        let ap2 = az.list_objects(Listed::Under(""), Some("bm2"), 100).await?;
        assert!(ap2.next_token.is_none() && ap2.folders.is_empty());
        let inside = az.list_objects(folder, None, 100).await?;
        assert_eq!(inside.objects[0].key, "dir/a+b c/1.csv");
        assert_eq!(inside.folders, ["dir/a+b c/x & y/"]);
        assert_eq!(inside.next_token.as_deref(), Some("bm2"));
        assert!(az.read_object_start("a/b.csv", 0).await?.is_empty());
        for bad in [
            "a/./dot.csv",
            "a/../up.csv",
            "a/../../other/x.csv",
            ".",
            "..",
        ] {
            let err = az
                .read_object_start(bad, 10)
                .await
                .err()
                .ok_or("expected azure dot-segment refusal")?;
            assert!(
                err.contains("has a \".\" or \"..\" in its key and is not read."),
                "unexpected azure error for {bad}: {err}"
            );
        }
        assert_eq!(az.read_object_start("a/b.csv", 5).await?, b"hello");
        assert!(az.read_object_start("empty.csv", 10).await?.is_empty());
        assert!(az.read_object_start("denied.csv", 10).await.is_err());

        let gcp_settings = conn_settings(
            "gcp",
            json!({"projectId": "demo-proj"}),
            json!({"serviceAccountKey": make_gcp_sa_json()?}),
        );
        assert!(GcsObjectStoreReader::new(clouds.clone(), gcp_settings.clone(), "BAD").is_err());
        let gcs = GcsObjectStoreReader::new(clouds, gcp_settings, "demo-bucket")?;
        assert_eq!(gcs.description(), "gs://demo-bucket");
        let gp1 = gcs.list_objects(Listed::Under(""), None, 100).await?;
        assert_eq!(gp1.objects.len(), 1);
        assert_eq!(gp1.objects[0].key, "first.csv");
        assert_eq!(gp1.objects[0].size_in_bytes, 42);
        assert_eq!(gp1.next_token.as_deref(), Some("p2"));
        let gp2 = gcs.list_objects(Listed::Under(""), Some("p2"), 100).await?;
        assert_eq!(gp2.objects[0].size_in_bytes, 7);
        assert!(gp2.folders.is_empty());
        let inside = gcs.list_objects(folder, None, 100).await?;
        assert_eq!(inside.objects[0].key, "dir/a+b c/1.csv");
        assert_eq!(inside.folders, ["dir/a+b c/x & y/"]);
        assert!(gcs.read_object_start("..", 10).await.is_err());
        assert!(gcs.read_object_start("a/./dot.csv", 10).await.is_err());
        assert!(gcs.read_object_start("a/../up.csv", 10).await.is_err());
        assert!(gcs.read_object_start("first.csv", 0).await?.is_empty());
        assert_eq!(gcs.read_object_start("first.csv", 5).await?, b"hello");
        assert!(gcs.read_object_start("empty.csv", 10).await?.is_empty());
        assert!(gcs.read_object_start("denied.csv", 10).await.is_err());

        server.abort();
        Ok(())
    }

    /// A bucket of files, each with its version and what it holds, or why nobody can read it. The
    /// list of them ends after `listed`, with an error.
    fn bucket(
        files: &[(&str, &str, Result<&str, &str>)],
        archived: &[&str],
        listed: Option<&str>,
    ) -> FakeObjectReader {
        let objects = files
            .iter()
            .filter(|(key, ..)| listed.is_none_or(|last| *key <= last))
            .map(|(key, version, held)| ObjectStoreObject {
                key: key.to_string(),
                size_in_bytes: held.map_or(10, str::len) as u64,
                last_modified: None,
                etag: Some(version.to_string()),
            })
            .collect();
        let page = ObjectStoreListPage {
            objects,
            folders: Vec::new(),
            next_token: listed.map(|_| "1".to_string()),
            archived: archived.iter().map(ToString::to_string).collect(),
        };
        let body = |held: &Result<&str, &str>| match held {
            Ok(held) => Ok(held.as_bytes().to_vec()),
            Err(why) => Err(why.to_string()),
        };
        FakeObjectReader {
            desc: "s3://bucket".to_string(),
            pages: vec![Ok(page), Err("AccessDenied".to_string())],
            bodies: files
                .iter()
                .map(|(key, _, held)| (key.to_string(), body(held)))
                .collect(),
            list_delay_ms: 0,
            read_delay_ms: 0,
        }
    }

    #[tokio::test]
    async fn a_scan_whose_list_ends_among_archived_objects_says_what_it_left() -> TestResult {
        let soon = Utc::now() + Duration::minutes(5);
        let setup = make_setup(100, 4_096, 100_000, soon, None, false);
        let page = |number: usize| ObjectStoreListPage {
            next_token: Some((number + 1).to_string()),
            archived: vec![format!("2019/{number:03}.csv")],
            ..ObjectStoreListPage::default()
        };
        let endless = FakeObjectReader {
            pages: (0..100).map(|number| Ok(page(number))).collect(),
            ..bucket(&[], &[], None)
        };
        let scan = sample_object_store(&endless, &[], None, &setup).await;
        assert_eq!(
            scan.warnings,
            ["Listed 11 objects of s3://bucket; those after them are left to the next scans."]
        );
        let known = ou_testkit::ScanWarnings::read()?;
        assert!(known.unknown(&scan.warnings).is_empty());

        // One that ends has nothing to say.
        let archive = bucket(&[], &["2019/001.csv"], None);
        let scan = sample_object_store(&archive, &[], None, &setup).await;
        assert_eq!(scan.warnings, Vec::<String>::new());
        Ok(())
    }

    #[tokio::test]
    async fn the_containers_of_an_account_share_the_limits_of_a_scan_and_take_turns() -> TestResult
    {
        const USERS: &str = "email,password\nann@acme.org,sunflower 7\nbob@acme.org,tulip 8\n";
        let known = ou_testkit::ScanWarnings::read()?;
        let soon = Utc::now() + Duration::minutes(5);
        let setup = make_setup(100, 4_096, 100_000, soon, None, false);
        let names: Vec<String> = (1..=24).map(|number| format!("c{number:02}")).collect();
        let one_file = |_: &str| -> Result<Box<dyn ObjectStoreReader>, String> {
            Ok(Box::new(bucket(
                &[("users.csv", "1", Ok(USERS))],
                &[],
                None,
            )))
        };
        let mut state = None;
        let mut read = Vec::new();
        for with_passwords in [10, 20, 24] {
            let last = state.as_ref();
            let scan = sample_storage_account(&names, &[], last, &setup, one_file).await?;
            assert!(!scan.is_complete);
            assert_eq!(
                scan.warnings,
                ["Containers left to the next scan, which starts with them: 14 of 24."]
            );
            assert!(known.unknown(&scan.warnings).is_empty());
            let part = ScanPlaces::read(scan.next_state.as_ref()).part;
            assert_eq!(part.map(|part| (part.passed, part.all)), Some((10, 24)));
            // What is in the ones that it left is still known.
            assert_eq!(scan.plaintext_password_fields.len(), with_passwords);
            read.extend(scan.read_log);
            state = scan.next_state;
        }
        let files: Vec<String> = names.iter().map(|it| format!("{it}/users.csv")).collect();
        assert_eq!(read, files);

        // One that is gone is forgotten.
        let left = &names[1..];
        let scan = sample_storage_account(left, &[], state.as_ref(), &setup, one_file).await?;
        assert_eq!(scan.plaintext_password_fields.len(), 23);
        let containers = scan.next_state.as_ref().and_then(|it| it.get("containers"));
        let containers = containers.and_then(Value::as_object);
        assert!(containers.is_some_and(|it| it.len() == 23 && !it.contains_key("c01")));

        // Each has its share of the objects and the bytes that a scan reads. One that it had
        // nothing for is the first of the next.
        let names = ["logs", "users", "web"].map(ToString::to_string);
        let four_files = |_: &str| -> Result<Box<dyn ObjectStoreReader>, String> {
            let files = ["a/1.csv", "b/1.csv", "c/1.csv", "d/1.csv"];
            let files = files.map(|key| (key, "1", Ok(USERS)));
            Ok(Box::new(bucket(&files, &[], None)))
        };
        let size = USERS.len() as u64;
        let logs = ["logs/".to_string()];
        // The account is read whole when the container that needs the most scans is.
        for (exclusions, max_bytes, read, next, part) in [
            (
                &logs[..0],
                1_000,
                "logs/a users/a web/a logs/b users/b web/b logs/c",
                None,
                (3, 2 * 3),
            ),
            (
                &logs[..0],
                3 * size,
                "logs/a users/a web/a",
                None,
                (3, 4 * 3),
            ),
            (&logs[..0], size, "logs/a", Some("users"), (1, 4 * 3)),
            // The name of a container leaves it out.
            (
                &logs[..],
                1_000,
                "users/a web/a users/b web/b users/c web/c users/d",
                None,
                (3, 2 * 3),
            ),
        ] {
            let setup = make_setup(7, 4_096, max_bytes, soon, None, false);
            let scan = sample_storage_account(&names, exclusions, None, &setup, four_files).await?;
            assert_eq!(scan.read_log.join(" ").replace("/1.csv", ""), read);
            assert!(scan.bytes_read <= max_bytes, "{scan:?}");
            assert!(known.unknown(&scan.warnings).is_empty(), "{scan:?}");
            let places = ScanPlaces::read(scan.next_state.as_ref());
            assert_eq!(places.scan.as_deref(), next, "{scan:?}");
            let got_around = places.part.map(|part| (part.passed, part.all));
            assert_eq!(got_around, Some(part), "{scan:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn the_patterns_of_a_bucket_take_turns_over_its_scans() -> TestResult {
        const PEOPLE: &str = "email,plan\nann@acme.org,free\nbob@acme.org,pro\n";
        let known = ou_testkit::ScanWarnings::read()?;
        let soon = Utc::now() + Duration::minutes(5);
        // A folder for each customer, with more files than their turns read.
        let names = ["ann", "bob", "cyd", "dan", "eve"];
        let keys: Vec<String> = names
            .iter()
            .flat_map(|name| (16..=19).map(move |number| format!("{name}/{number}.csv")))
            .collect();
        let files_of = |left_out: &str| -> Vec<(&str, &str, Result<&str, &str>)> {
            let keys = keys.iter().filter(|key| !key.starts_with(left_out));
            keys.map(|key| (key.as_str(), "1", Ok(PEOPLE))).collect()
        };
        let all = bucket(&files_of("no one"), &[], None);
        let without_cyd = bucket(&files_of("cyd"), &[], None);
        let size = PEOPLE.len() as u64;
        // The number of objects ends the scans, and then their bytes.
        for (max_objects, max_bytes) in [(2, 100_000), (100, 2 * size)] {
            let setup = make_setup(max_objects, 4_096, max_bytes, soon, None, false);
            let mut state = None;
            for (bucket, read, next, part) in [
                (&all, "ann/19 bob/19", "cyd/*.csv", (2, 5)),
                (&all, "cyd/19 dan/19", "eve/*.csv", (2, 5)),
                (&all, "eve/19 ann/18", "bob/*.csv", (2, 5)),
                (&all, "bob/18 cyd/18", "dan/*.csv", (2, 5)),
                (&all, "dan/18 eve/18", "ann/*.csv", (2, 5)),
                (&all, "ann/17 bob/17", "cyd/*.csv", (2, 5)),
                // The one whose turn it is is gone.
                (&without_cyd, "dan/17 eve/17", "ann/*.csv", (2, 4)),
            ] {
                let scan = sample_object_store(bucket, &[], state.as_ref(), &setup).await;
                assert_eq!(scan.read_log.join(" ").replace(".csv", ""), read);
                assert!(!scan.is_complete);
                assert!(known.unknown(&scan.warnings).is_empty(), "{scan:?}");
                let places = ScanPlaces::read(scan.next_state.as_ref());
                assert_eq!(places.scan.as_deref(), Some(next), "{read}");
                let got_around = places.part.map(|part| (part.passed, part.all));
                assert_eq!(got_around, Some(part), "{read}");
                state = scan.next_state;
            }

            // A scan that cannot list them, or has no time to read any, is no part of a round.
            let closed = FakeObjectReader {
                pages: vec![Err("AccessDenied".to_string())],
                ..bucket(&[], &[], None)
            };
            let slow = FakeObjectReader {
                list_delay_ms: 60,
                ..bucket(&files_of("no one"), &[], None)
            };
            let at_once = Utc::now() + Duration::milliseconds(30);
            let late = make_setup(max_objects, 4_096, max_bytes, at_once, None, false);
            for (bucket, setup) in [(&closed, &setup), (&slow, &late)] {
                let scan = sample_object_store(bucket, &[], state.as_ref(), setup).await;
                let places = ScanPlaces::read(scan.next_state.as_ref());
                assert_eq!(places, ScanPlaces::read(state.as_ref()).unmoved());
            }
        }

        // One that comes to every pattern leaves no place, whatever it leaves of each, and those
        // that hold nothing new are not said to be left.
        let setup = make_setup(5, 4_096, 100_000, soon, None, false);
        let first = sample_object_store(&all, &[], None, &setup).await;
        let (single, one_more) = (
            ["ann/19.csv", "bob/19.csv"],
            ["ann/19.csv", "bob/19.csv", "a.csv"],
        );
        let file = |key: &'static str| (key, "1", Ok(PEOPLE));
        let setup = make_setup(1, 4_096, 100_000, soon, None, false);
        let small = bucket(&single.map(file), &[], None);
        let second = sample_object_store(&small, &[], first.next_state.as_ref(), &setup).await;
        let small = bucket(&one_more.map(file), &[], None);
        let third = sample_object_store(&small, &[], second.next_state.as_ref(), &setup).await;
        for (scan, read) in [(&first, 5), (&second, 0), (&third, 1)] {
            assert_eq!((scan.objects_read, scan.is_complete), (read, true));
            assert_eq!(scan.warnings, Vec::<String>::new());
            let places = ScanPlaces::read(scan.next_state.as_ref());
            assert_eq!(places, ScanPlaces::default());
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_container_of_an_account_goes_on_where_its_last_scan_stopped() -> TestResult {
        const PEOPLE: &str = "email,plan\nann@acme.org,free\nbob@acme.org,pro\n";
        let soon = Utc::now() + Duration::minutes(5);
        let setup = make_setup(2, 4_096, 100_000, soon, None, false);
        let names = ["big", "small"].map(ToString::to_string);
        let of = |container: &str| -> Result<Box<dyn ObjectStoreReader>, String> {
            let keys = ["a/1.csv", "b/1.csv", "c/1.csv"];
            let files = keys.map(|key| (key, "1", Ok(PEOPLE)));
            let holds = if container == "big" { 3 } else { 1 };
            Ok(Box::new(bucket(&files[..holds], &[], None)))
        };
        let mut state = None;
        for (read, next, part) in [
            ("big/a small/a", Some("big/b/1.csv"), Some((2, 3 * 2))),
            ("big/b big/c", None, None),
            ("", None, None),
        ] {
            let scan = sample_storage_account(&names, &[], state.as_ref(), &setup, of).await?;
            assert_eq!(scan.read_log.join(" ").replace("/1.csv", ""), read);
            let state_now = scan.next_state.as_ref();
            let account = ScanPlaces::read(state_now);
            assert_eq!(account.scan, None, "every container had its turn");
            let got_around = account.part.map(|part| (part.passed, part.all));
            assert_eq!(got_around, part, "{read}");
            let big = state_now.and_then(|state| state["containers"]["big"].as_object());
            assert_eq!(ScanPlaces::read(big).scan.as_deref(), next, "{read}");
            state = scan.next_state;
        }
        Ok(())
    }

    /// A bucket as the clouds list it: by name, the files of all folders or what stands in one.
    #[derive(Default)]
    struct ListedByName {
        files: BTreeMap<String, &'static str>,
        asked: Mutex<Asked>,
        /// Whether it does not know any more where the last scan stopped.
        is_forgetful: AtomicBool,
    }

    /// What a scan asked it for: how many requests and names, and the folders and files.
    #[derive(Debug, Default)]
    struct Asked {
        requests: usize,
        names: usize,
        folders: Vec<String>,
        files: HashSet<String>,
    }

    impl ListedByName {
        fn of(files: impl IntoIterator<Item = String>, held: &'static str) -> Self {
            Self {
                files: files.into_iter().map(|name| (name, held)).collect(),
                ..Self::default()
            }
        }

        /// What it was asked for since the last time.
        fn asked(&self) -> Asked {
            let asked = self.asked.lock();
            asked.map_or_else(|_| Asked::default(), |mut it| std::mem::take(&mut *it))
        }
    }

    #[async_trait]
    impl ObjectStoreReader for ListedByName {
        fn description(&self) -> &str {
            "s3://bucket"
        }

        async fn sign_in(&self) -> Result<(), String> {
            Ok(())
        }

        async fn list_objects(
            &self,
            listed: Listed<'_>,
            next_token: Option<&str>,
            max_keys: usize,
        ) -> Result<ObjectStoreListPage, String> {
            let (within, folder) = match listed {
                Listed::Under(start) => (start, None),
                Listed::In(folder) => (folder, Some(folder)),
            };
            if next_token.is_some() && self.is_forgetful.swap(false, Ordering::Relaxed) {
                return Err("InvalidArgument".to_string());
            }
            let after = next_token.unwrap_or_default();
            let mut page = ObjectStoreListPage::default();
            let mut last = "";
            for (key, held) in &self.files {
                let Some(name) = key.strip_prefix(within) else {
                    continue;
                };
                let inner = name.find('/').filter(|_| folder.is_some());
                let entry = inner.map_or(key.as_str(), |end| &key[..=within.len() + end]);
                if entry <= after || entry == last {
                    continue;
                }
                if page.objects.len() + page.folders.len() == max_keys {
                    page.next_token = Some(last.to_string());
                    break;
                }
                last = entry;
                if inner.is_some() {
                    page.folders.push(entry.to_string());
                } else {
                    page.objects.push(ObjectStoreObject {
                        key: key.clone(),
                        size_in_bytes: held.len() as u64,
                        last_modified: None,
                        etag: Some("1".to_string()),
                    });
                }
            }
            if let Ok(mut asked) = self.asked.lock() {
                asked.requests += 1;
                asked.names += page.objects.len() + page.folders.len();
                asked.folders.extend(folder.map(str::to_string));
                let files = page.objects.iter().map(|object| object.key.clone());
                asked.files.extend(files);
            }
            Ok(page)
        }

        async fn read_object_start(&self, key: &str, _max_bytes: usize) -> Result<Vec<u8>, String> {
            let held = self.files.get(key).ok_or("NoSuchKey")?;
            Ok(held.as_bytes().to_vec())
        }
    }

    /// Whether a scan was the last of its round.
    fn ends_a_round(scan: &ContentScanResult) -> bool {
        ScanPlaces::read(scan.next_state.as_ref()).part.is_none()
    }

    #[tokio::test]
    async fn every_folder_of_a_bucket_has_its_turn_however_many_files_the_others_hold() -> TestResult
    {
        const PEOPLE: &str = "email,plan\nann@acme.org,free\nbob@acme.org,pro\n";
        let known = ou_testkit::ScanWarnings::read()?;
        let soon = Utc::now() + Duration::minutes(5);
        // A scan lists 2,000 names with two requests. When it goes on, one looks into a folder.
        let setup = make_setup(200, 4_096, 1_000_000, soon, None, false);
        let exports = (0..5_000).map(|number| format!("a-exports/{number:05}.csv"));
        let logs = (0..2_500).map(|number| {
            let day = 1 + number / 500;
            format!("b-logs/2026-10-{day:02}/{number:04}.csv")
        });
        let others = ["c-private/1.csv", "customers/1.csv", "z/1.csv"].map(ToString::to_string);
        let mut bucket = ListedByName::of(exports.chain(logs).chain(others), PEOPLE);
        let exclusions = ["c-private/".to_string()];

        let mut state = None;
        for round in 1..=2 {
            // The files that stay from the first scan of the round to its last.
            let mut lasting: HashSet<String> = bucket.files.keys().cloned().collect();
            let mut listed = HashSet::new();
            let mut folders = Vec::new();
            let mut customers_read_by = None;
            let mut found = HashSet::new();
            // 7,500 names: the first 2,000, and 1,000 more with each scan.
            for number in 1..=7 {
                let scan = sample_object_store(&bucket, &exclusions, state.as_ref(), &setup).await;
                assert!(scan.is_complete && known.unknown(&scan.warnings).is_empty());
                assert_eq!(scan.warnings.is_empty(), number == 7, "{:?}", scan.warnings);
                let asked = bucket.asked();
                assert!(asked.requests <= 2 && asked.names <= 2_000, "{asked:?}");
                folders.extend(asked.folders);
                listed.extend(asked.files);
                if scan.read_log.iter().any(|name| name == "customers/1.csv") {
                    customers_read_by.get_or_insert(number);
                }
                assert!(!scan.read_log.iter().any(|name| name == "c-private/1.csv"));
                // It is over with the last file, and not before.
                assert_eq!(ends_a_round(&scan), lasting.is_subset(&listed));
                assert_eq!(ends_a_round(&scan), number == 7, "{round} {number}");

                // The file at which the list ended goes, and others come before and after it.
                let state_now = scan.next_state.as_ref();
                let place = state_now.and_then(|state| state["list"]["after"]["name"].as_str());
                assert_eq!(place.is_none(), number == 7);
                if let Some(place) = place {
                    bucket.files.remove(place);
                    lasting.remove(place);
                }
                for folder in ["a-exports/00000", "y-late/"] {
                    let name = format!("{folder}{round}{number}.csv");
                    bucket.files.insert(name, PEOPLE);
                }
                found.extend(scan.locations.into_iter().map(|it| it.location));
                state = scan.next_state;
            }
            // Its own level first, and of the days the last one, which waits behind the others.
            let looked_into = ["", "a-exports/", "b-logs/", "customers/", "y-late/", "z/"];
            assert_eq!(folders, looked_into);
            // They have not changed when the second round comes to them.
            assert_eq!(customers_read_by, (round == 1).then_some(5));
            assert_eq!(found.contains("z/1.csv › email"), round == 1, "{found:?}");
        }

        // Once one scan lists all of it, there is nothing to go on with.
        bucket
            .files
            .retain(|name, _| !name.starts_with("a-exports/0"));
        bucket
            .files
            .retain(|name, _| !name.starts_with("b-logs/2026-10-01/"));
        bucket
            .files
            .retain(|name, _| !name.starts_with("b-logs/2026-10-02/"));
        let scan = sample_object_store(&bucket, &exclusions, state.as_ref(), &setup).await;
        assert!(ends_a_round(&scan));
        assert!(scan
            .next_state
            .is_some_and(|state| !state.contains_key("list")));
        assert_eq!(bucket.asked().requests, 2);
        Ok(())
    }

    #[tokio::test]
    async fn a_list_goes_on_once_each_pattern_in_it_had_its_turn() -> TestResult {
        const PLANS: &str = "id,plan\n1,free\n";
        let known = ou_testkit::ScanWarnings::read()?;
        let soon = Utc::now() + Duration::minutes(5);
        // A scan lists 1,000 names and has the bytes for one file.
        let setup = make_setup(100, 4_096, PLANS.len() as u64, soon, None, false);
        let names = ["a", "b", "c"].into_iter();
        let names =
            names.flat_map(|name| (0..500).map(move |file| format!("{name}/{file:04}.csv")));
        let bucket = ListedByName::of(names, PLANS);
        let mut state = None;
        for (read, is_over) in [
            ("a/0499.csv", false),
            ("b/0499.csv", false),
            ("c/0499.csv", true),
            ("a/0498.csv", false),
            ("b/0498.csv", false),
            ("c/0498.csv", true),
        ] {
            let scan = sample_object_store(&bucket, &[], state.as_ref(), &setup).await;
            assert_eq!(scan.read_log, [read]);
            assert_eq!(ends_a_round(&scan), is_over, "{read}");
            assert!(known.unknown(&scan.warnings).is_empty(), "{scan:?}");
            state = scan.next_state;
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_list_begins_again_where_its_cloud_does_not_know_the_place() {
        const PLANS: &str = "id,plan\n1,free\n";
        let soon = Utc::now() + Duration::minutes(5);
        let setup = make_setup(100, 4_096, 100_000, soon, None, false);
        let names = (0..1_500).map(|file| format!("logs/{file:04}.csv"));
        let bucket = ListedByName::of(names, PLANS);
        let first = sample_object_store(&bucket, &[], None, &setup).await;
        let place = ListTurns::read(first.next_state.as_ref());
        assert!(place.is_some());
        assert!(bucket.asked().files.contains("logs/0000.csv"));

        bucket.is_forgetful.store(true, Ordering::Relaxed);
        let second = sample_object_store(&bucket, &[], first.next_state.as_ref(), &setup).await;
        let left =
            ["Listed 1000 objects of s3://bucket; those after them are left to the next scans."];
        assert_eq!(
            (second.is_complete, &second.warnings[..]),
            (true, &left.map(String::from)[..])
        );
        assert!(bucket.asked().files.contains("logs/0000.csv"));
        let third = sample_object_store(&bucket, &[], second.next_state.as_ref(), &setup).await;
        assert!(ends_a_round(&third) && !bucket.asked().files.contains("logs/0000.csv"));

        // One that cannot be listed at all stays where it is.
        let closed = FakeObjectReader {
            pages: (0..2).map(|_| Err("AccessDenied".to_string())).collect(),
            ..self::bucket(&[], &[], None)
        };
        let scan = sample_object_store(&closed, &[], first.next_state.as_ref(), &setup).await;
        assert!(!scan.is_complete);
        assert_eq!(ListTurns::read(scan.next_state.as_ref()), place);
    }

    #[tokio::test]
    async fn an_account_is_read_whole_when_its_longest_list_is() -> TestResult {
        const PLANS: &str = "id,plan\n1,free\n";
        let soon = Utc::now() + Duration::minutes(5);
        // Of two containers a scan lists 1,000 names each.
        let setup = make_setup(100, 4_096, 100_000, soon, None, false);
        let names = ["big", "small"].map(ToString::to_string);
        let of = |container: &str| -> Result<Box<dyn ObjectStoreReader>, String> {
            let holds = if container == "big" { 2_500 } else { 1 };
            let files = (0..holds).map(|file| format!("logs/{file:04}.csv"));
            Ok(Box::new(ListedByName::of(files, PLANS)))
        };
        let mut state = None;
        let mut rounds = ScanRounds::default();
        for (number, whole) in [(1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 2)] {
            let scan = sample_storage_account(&names, &[], state.as_ref(), &setup, of).await?;
            let part = ScanPlaces::read(scan.next_state.as_ref()).part;
            rounds.add(part, Utc::now());
            let ended = json!(rounds)["whole"].as_array().map(Vec::len);
            assert_eq!(ended, Some(whole), "{number}: {part:?}");
            state = scan.next_state;
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_part_of_the_files_of_a_pattern_takes_nothing_from_what_is_known_of_it() {
        const PEOPLE: &str = "email,plan\nann@acme.org,free\nbob@acme.org,pro\n";
        let soon = Utc::now() + Duration::minutes(5);
        let setup = make_setup(100, 4_096, 100_000, soon, None, false);
        let names = (0..1_500).map(|file| format!("logs/{file:04}.csv"));
        let bucket = ListedByName::of(names, PEOPLE);
        // One of a pattern that has no file among the first 1,000.
        let gone = json!({ "gone/01.csv": { "etag": "1", "records": 3 } });
        let known = Map::from_iter([("etags".to_string(), gone)]);
        let first = sample_object_store(&bucket, &[], Some(&known), &setup).await;
        assert_eq!(
            json!(first.sensitive_records),
            json!({ "logs/*.csv": 2_000 })
        );
        assert!(first.has_unread);
        for (known, says) in [(2_000, json!({})), (900, json!({ "logs/*.csv": 1_000 }))] {
            let mut state = first.next_state.clone().unwrap_or_default();
            let known = json!({ "logs/*.csv": { "records": known, "at": Utc::now() } });
            state.insert(RECORDS_KEY.to_string(), known);
            let second = sample_object_store(&bucket, &[], Some(&state), &setup).await;
            assert_eq!(json!(second.sensitive_records), says);
            assert!(second.has_unread, "it did not see the first 1,000");
        }
    }

    #[tokio::test]
    async fn a_scan_says_how_many_records_each_pattern_that_it_read_holds() {
        const PEOPLE: &str = "email,plan\nann@acme.org,free\nbob@acme.org,pro\n";
        const PLANS: &str = "id,plan\n1,free\n2,pro\n";
        let soon = Utc::now() + Duration::minutes(5);
        let setup = make_setup(10, 4_096, 100_000, soon, None, false);
        let people = ("people.csv", "1", Ok(PEOPLE));
        let plans = ("plans.csv", "1", Ok(PLANS));
        let first = ("days/2026-01-01.csv", "1", Ok(PEOPLE));
        let second = ("days/2026-01-02.csv", "1", Ok(PLANS));
        let third = ("days/2026-01-03.csv", "1", Ok(PEOPLE));
        let mut state = None;
        for (files, holds, has_unread) in [
            (
                vec![people, plans, first],
                json!({ "days/*.csv": 2, "people.csv": 2, "plans.csv": 0 }),
                false,
            ),
            // Only the new file is read: the others hold what they did.
            (
                vec![people, plans, first, second],
                json!({ "days/*.csv": 2, "people.csv": 2, "plans.csv": 0 }),
                true,
            ),
            // A pattern without a file any more holds none, and one with changed files what they
            // hold now.
            (
                vec![plans, (second.0, "2", Ok(PEOPLE)), third],
                json!({ "days/*.csv": 4, "people.csv": 0, "plans.csv": 0 }),
                true,
            ),
        ] {
            let bucket = bucket(&files, &[], None);
            let scan = sample_object_store(&bucket, &[], state.as_ref(), &setup).await;
            assert_eq!(json!(scan.sensitive_records), holds, "{files:?}");
            assert_eq!(scan.has_unread, has_unread, "{files:?}");
            state = scan.next_state;
        }

        // How many a file holds that an earlier version read, nobody knows before it is read again.
        let known = json!({
            "people.csv": { "etag": "1", "readAt": Utc::now().to_rfc3339() },
            "days/2026-01-01.csv": "1",
        });
        let known = Map::from_iter([("etags".to_string(), known)]);
        let whole = bucket(&[people, plans], &[], None);
        let scan = sample_object_store(&whole, &[], Some(&known), &setup).await;
        let holds = json!({ "days/*.csv": 0, "plans.csv": 0 });
        assert_eq!(json!(scan.sensitive_records), holds);
        assert!(scan.has_unread);

        // What comes after the end of a list was not read either.
        let cut = bucket(&[people, plans], &[], Some("people.csv"));
        let scan = sample_object_store(&cut, &[], None, &setup).await;
        assert!(scan.has_unread);
    }

    #[tokio::test]
    async fn passwords_count_until_their_file_is_read_without_them() -> TestResult {
        const PLAIN: &str = "name,password\nann,sunflower 7\nbob,tulip 8\n";
        const HASHED: &str = "name,password\nann,0123456789abcdef0123456789abcdef\n";
        const FILE: &str = "m/users.csv";
        let known = ["m/users.csv › password"];
        let soon = Utc::now() + Duration::minutes(5);
        let past = Utc::now() - Duration::minutes(1);
        let setup = |deadline| make_setup(10, 4_096, 100_000, deadline, None, false);
        let same = bucket(&[(FILE, "1", Ok(PLAIN))], &[], None);
        let first = sample_object_store(&same, &[], None, &setup(soon)).await;
        assert_eq!(first.plaintext_password_fields, known);
        let state = first.next_state.as_ref();

        // It has not changed, cannot be read, is archived, or was not listed: the time was over, or
        // the list ended before it.
        let other = [("a.csv", "1", Ok(HASHED))];
        for (bucket, deadline) in [
            (bucket(&[(FILE, "1", Ok(PLAIN))], &[], None), soon),
            (bucket(&[(FILE, "2", Err("denied"))], &[], None), soon),
            (bucket(&[], &[FILE], None), soon),
            (bucket(&[(FILE, "2", Ok(HASHED))], &[], None), past),
            (bucket(&other, &[], Some("a.csv")), soon),
        ] {
            let scan = sample_object_store(&bucket, &[], state, &setup(deadline)).await;
            assert_eq!(scan.plaintext_password_fields, known, "{:?}", scan.warnings);
            let kept = scan.next_state.as_ref();
            let late = sample_object_store(&bucket, &[], kept, &setup(past)).await;
            assert_eq!(late.plaintext_password_fields, known);
        }

        // It was read without them, or is gone: also from a list that ended after where it was.
        let other = [("z.csv", "1", Ok(HASHED))];
        for bucket in [
            bucket(&[(FILE, "2", Ok(HASHED))], &[], None),
            bucket(&[], &[], None),
            bucket(&other, &[], Some("z.csv")),
        ] {
            let scan = sample_object_store(&bucket, &[], state, &setup(soon)).await;
            assert!(scan.plaintext_password_fields.is_empty(), "{scan:?}");
        }

        // The exclusions leave it out. Without them it counts again, though it is not read again.
        let lines = ["m/".to_string()];
        let excluded = sample_object_store(&same, &lines, state, &setup(soon)).await;
        assert!(excluded.plaintext_password_fields.is_empty());
        let state = excluded.next_state.as_ref();
        let back = sample_object_store(&same, &[], state, &setup(soon)).await;
        assert_eq!(back.objects_read, 0);
        assert_eq!(back.plaintext_password_fields, known);

        // The files of a storage account are named with their container.
        let mut state = None;
        for objects_read in [1, 0] {
            let account = sample_storage_account(
                &["shop".to_string()],
                &[],
                state.as_ref(),
                &setup(soon),
                |_| Ok(Box::new(bucket(&[(FILE, "1", Ok(PLAIN))], &[], None))),
            )
            .await?;
            assert_eq!(account.objects_read, objects_read);
            let known = ["shop/m/users.csv › password"];
            assert_eq!(account.plaintext_password_fields, known);
            state = account.next_state;
        }
        Ok(())
    }

    #[tokio::test]
    async fn azure_blob_reader_refuses_dot_segments_and_long_names() -> TestResult {
        let clouds = Clouds::local("http://127.0.0.1:1", test_aws_keys())?;
        let az_settings = conn_settings(
            "azure",
            json!({
                "tenantId": "contoso.onmicrosoft.com",
                "clientId": "11111111-2222-3333-4444-555555555555"
            }),
            json!({ "clientSecret": "test-secret" }),
        );
        let reader = AzureBlobObjectStoreReader::new(clouds, az_settings, "acmedata01", "watched")?;
        for bad in [
            "",
            ".",
            "..",
            "./a.csv",
            "../a.csv",
            "a/./dot.csv",
            "a/../up.csv",
            "a/../../other/x.csv",
            "a/.",
            "a/..",
        ] {
            let err = reader
                .read_object_start(bad, 64)
                .await
                .err()
                .ok_or("expected Azure blob reader to reject dot segment or empty name")?;
            assert!(
                err.contains("has a \".\" or \"..\" in its key and is not read."),
                "unexpected error for {bad:?}: {err}"
            );
            // Even a 0-byte read refuses dot-segment keys before touching the network.
            assert!(reader.read_object_start(bad, 0).await.is_err());
        }
        let overlong = "x".repeat(AZURE_MAX_BLOB_NAME_CHARS + 1);
        let err = reader
            .read_object_start(&overlong, 64)
            .await
            .err()
            .ok_or("expected Azure blob reader to reject overlong blob name")?;
        assert!(err.contains("1024"), "unexpected overlong error: {err}");
        Ok(())
    }
}
