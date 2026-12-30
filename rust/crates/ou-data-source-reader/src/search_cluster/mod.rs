//! Shared read-only Elasticsearch and OpenSearch content sampler (`SearchStoreSampler.ts`).
//!
//! Used by both the server (`ou-domain-platform`) and custom probes (`ou-probe`): each builds its
//! own `reqwest::Client` (the server pinning DNS through its egress guard; the probe trusting its
//! configured CA bundle) and hands that client here. Every request sent is a bounded HTTP `GET`.

mod connection;
mod http;
mod indices;

pub use connection::{
    read_search_connection, search_connection_secrets, ClusterTls, SearchConnection,
};
pub use http::{SearchEndpointPosture, STATEMENT_TIMEOUT};

use crate::secrets::sanitize_error_message;
use chrono::{DateTime, Utc};
use http::{check_search_endpoint, search_get, SearchGetError, CONNECT_TIMEOUT, MAX_VALUES_MB};
use indices::{
    build_search_path, encode_search_target, format_search_http_error, group_indices,
    is_search_field_excluded, is_search_group_excluded, read_data_streams, read_hit_sources,
    read_listed_indices, read_search_engine, IndexGroup, LOCATION_SEPARATOR, MAPPING_RULES,
};
use ou_config::TextRoom;
use ou_data_classifier::content_fields::{
    classify_collected_fields, DataStoreLocationKind, FieldsScan, LocationFindings,
};
use ou_data_classifier::field_classifier::{ModelRecognitions, MAX_FIELD_VALUES};
use ou_data_classifier::field_collector::{CollectedField, FieldCollector, FieldCollectorLimits};
use ou_data_classifier::field_value::FieldValue;
use ou_data_classifier::fingerprint::FingerprintAccumulator;
use ou_data_classifier::index_mapping::MappedFields;
use ou_data_classifier::json::JsonValue;
use ou_data_classifier::ner_model::{
    get_model_warnings, recognize_fields, FieldForModel, ModelScanContext, RecognitionMap,
    ScanPlaces, ScanTurns, CONTENT_STORE_KEY,
};
use ou_data_classifier::password_hashes::{
    keep_unread_password_fields, MAX_PLAINTEXT_PASSWORD_FIELDS,
};
use ou_data_classifier::shadow_count::{merge_shadow_counts, ShadowCounts, ShadowDetector};
use ou_data_classifier::unplaced_fields::{
    UnplacedField, MAX_UNPLACED_FIELDS_PER_SCAN, MAX_UNPLACED_LOCATION_LENGTH,
};
use ou_data_classifier::Scanner;
use ou_database_agent::js::utf16_len;
use reqwest::Client;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

/// Maximum documents sampled per index pattern: Elasticsearch's default result window.
const MAX_DOCUMENTS_PER_INDEX: usize = 10_000;
/// Maximum documents requested per search page before halving on oversized responses.
const SEARCH_PAGE_SIZE: usize = 200;
/// Maximum cells (documents * fields) sampled per index pattern.
const MAX_CELLS_PER_INDEX: usize = 50_000;
/// Maximum fields collected per index pattern.
const MAX_FIELDS_PER_INDEX: usize = 250;
/// Maximum UTF-16 code units kept per field value.
const MAX_VALUE_LENGTH: usize = 2_048;
/// Maximum indices kept from `/_cat/indices`.
const MAX_LISTED_INDICES: usize = 25_000;
/// Consecutive index sampling failures before stopping the scan.
const MAX_CONSECUTIVE_FAILURES: usize = 5;
/// Maximum non-fatal warnings kept in a scan result.
const MAX_WARNINGS: usize = 50;
/// Maximum entries kept in a scan's read log.
const MAX_READ_LOG_ENTRIES: usize = 200;

/// Budgets for one search cluster content scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchScanLimits {
    /// Maximum documents sampled per index pattern (capped at 10,000).
    pub max_rows_per_table: usize,
    /// Maximum index patterns sampled in one scan.
    pub max_tables: usize,
    /// Maximum search response bytes read across the scan.
    pub max_bytes_total: u64,
    /// Wall-clock deadline when the scan must stop.
    pub deadline: DateTime<Utc>,
}

/// Inputs for [`sample_search_cluster`].
#[derive(Clone)]
pub struct SearchScanConfig<'a> {
    /// Store kind (`"Elasticsearch"` or `"OpenSearch"`).
    pub kind: &'a str,
    /// Parsed search cluster connection.
    pub connection: &'a SearchConnection,
    /// Secrets to scrub from errors and warnings.
    pub secrets: &'a [String],
    /// Vantage point recorded in posture facts (`"Internet"` or `"Network"`).
    pub read_from: &'a str,
    /// Index and field exclusion lines.
    pub exclusions: &'a [String],
    /// Compiled classifier scanner.
    pub scanner: &'a Scanner,
    /// Shadow data type detectors.
    pub shadow_detectors: &'a [ShadowDetector],
    /// Project fingerprint HMAC key.
    pub fingerprint_key: &'a str,
    /// Row, index, byte, and time limits.
    pub limits: SearchScanLimits,
    /// Resume cursors for this scan (`resumeAt`, `modelResumeAt`, progress).
    pub places: ScanPlaces,
    /// Plaintext password fields known from previous scans of this store.
    pub known_password_fields: &'a [String],
    /// Optional local names-and-addresses NER model context.
    pub model: Option<&'a ModelScanContext>,
}

impl std::fmt::Debug for SearchScanConfig<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SearchScanConfig")
            .field("kind", &self.kind)
            .field("connection", &self.connection)
            .field("read_from", &self.read_from)
            .field("limits", &self.limits)
            .field("has_model", &self.model.is_some())
            .finish_non_exhaustive()
    }
}

/// Result of scanning an Elasticsearch or OpenSearch cluster.
#[derive(Debug, Clone, Default)]
pub struct SearchScanOutput {
    /// Sensitive data findings by index field.
    pub locations: Vec<LocationFindings>,
    /// Index patterns sampled, naming the concrete index when a pattern differs from its target.
    pub read_log: Vec<String>,
    /// Number of index patterns read.
    pub objects_read: u64,
    /// Number of documents sampled.
    pub rows_read: u64,
    /// Total search response bytes read.
    pub bytes_read: u64,
    /// Bounded non-fatal scan warnings.
    pub warnings: Vec<String>,
    /// MinHash fingerprints by High-confidence dataTypeId.
    pub fingerprints: BTreeMap<String, Vec<u16>>,
    /// Plaintext password fields found by this scan plus unread ones from earlier scans.
    pub plaintext_password_fields: Vec<String>,
    /// Sensitive documents per read index pattern, scaled by `max(cluster_docs, docs_read)`.
    pub sensitive_records: BTreeMap<String, u64>,
    /// Whether the scan finished all eligible index patterns within budgets.
    pub is_complete: bool,
    /// Fields no detector placed, described only by shape.
    pub unplaced_fields: Vec<UnplacedField>,
    /// Shadow data type counts.
    pub shadow_counts: ShadowCounts,
    /// Unauthenticated cluster exposure posture facts.
    pub posture: Option<SearchEndpointPosture>,
    /// Where the next scan resumes.
    pub next_places: ScanPlaces,
}

impl SearchScanOutput {
    fn before_reading(config: &SearchScanConfig<'_>) -> Self {
        Self {
            is_complete: true,
            next_places: config.places.clone().unmoved(),
            plaintext_password_fields: config.known_password_fields.to_vec(),
            ..Self::default()
        }
    }
}

fn push_warning(warnings: &mut Vec<String>, msg: String) {
    if warnings.len() < MAX_WARNINGS && !warnings.contains(&msg) {
        warnings.push(msg);
    }
}

fn bounded_search_timeout(deadline: DateTime<Utc>, preferred: Duration) -> Duration {
    let left_ms = (deadline - Utc::now()).num_milliseconds().max(1_000) as u64;
    preferred
        .min(Duration::from_millis(left_ms))
        .max(Duration::from_secs(1))
}

async fn recognize_fields_async(
    model: Option<&ModelScanContext>,
    fields: Vec<(String, Vec<FieldValue>, bool)>,
) -> Option<RecognitionMap> {
    let model = model?.clone();
    if fields.is_empty() {
        return None;
    }
    let budget = model.budget.for_store(CONTENT_STORE_KEY);
    let values = fields.iter().map(|(_, values, _)| values.len()).sum();
    let read = tokio::task::spawn_blocking(move || {
        let borrowed: Vec<FieldForModel<'_>> = fields
            .iter()
            .map(|(path, values, read_with_model)| FieldForModel {
                path: path.as_str(),
                values: values.as_slice(),
                read_with_model: *read_with_model,
            })
            .collect();
        recognize_fields(Some(&model), CONTENT_STORE_KEY, &borrowed)
    });
    read.await.unwrap_or_else(|_| {
        // An error in the model's code: the scan goes on without it, as after one it reports.
        budget.note_unavailable("the model stopped part-way through this scan", values);
        None
    })
}

async fn connect_and_list_search_groups(
    http: &Client,
    config: &SearchScanConfig<'_>,
    warnings: &mut Vec<String>,
    is_complete: &mut bool,
) -> Result<(&'static str, Vec<IndexGroup>), String> {
    let clean = |err: &str| sanitize_error_message(err, config.secrets);
    let deadline = config.limits.deadline;
    let connection = config.connection;

    let root_body = match search_get(
        http,
        &format!("{}/", connection.base_url),
        connection.authorization.as_deref(),
        bounded_search_timeout(deadline, CONNECT_TIMEOUT),
    )
    .await
    {
        Ok((401, body)) => {
            return Err(format!(
                "Could not connect to the cluster: the cluster refused the user or API key in the connection string ({})",
                clean(&format_search_http_error(401, &body))
            ));
        }
        Ok((code, body)) if code >= 500 => {
            return Err(format!(
                "Could not connect to the cluster: {}",
                clean(&format_search_http_error(code, &body))
            ));
        }
        Ok((_, body)) => serde_json::from_str::<Value>(&body).ok(),
        Err(SearchGetError::Timeout(e) | SearchGetError::Transport(e)) => {
            return Err(format!("Could not connect to the cluster: {}", clean(&e)));
        }
        Err(SearchGetError::TooLarge) => {
            return Err("Could not connect to the cluster: response too large".to_string());
        }
    };

    let engine = read_search_engine(root_body.as_ref(), config.kind);

    let groups = match search_get(
        http,
        &format!(
            "{}/_cat/indices?format=json&h=index,status,docs.count,creation.date&expand_wildcards=all&s=index",
            connection.base_url
        ),
        connection.authorization.as_deref(),
        bounded_search_timeout(deadline, STATEMENT_TIMEOUT),
    )
    .await
    {
        Ok((code, body)) if (200..300).contains(&code) => {
            let parsed = serde_json::from_str::<Value>(&body).ok();
            let mut indices = read_listed_indices(parsed.as_ref());
            indices.truncate(MAX_LISTED_INDICES);
            let data_streams = match search_get(
                http,
                &format!("{}/_data_stream", connection.base_url),
                connection.authorization.as_deref(),
                bounded_search_timeout(deadline, STATEMENT_TIMEOUT),
            )
            .await
            {
                Ok((sc, sb)) if (200..300).contains(&sc) => {
                    let sp = serde_json::from_str::<Value>(&sb).ok();
                    read_data_streams(sp.as_ref())
                }
                // One that knows no data streams, or shows none to this user.
                Ok((code, _)) if code < 500 && code != 429 => Vec::new(),
                failed => {
                    *is_complete = false;
                    let why = match failed {
                        Ok((code, body)) => format_search_http_error(code, &body),
                        Err(SearchGetError::Timeout(e) | SearchGetError::Transport(e)) => e,
                        Err(SearchGetError::TooLarge) => "response too large".to_string(),
                    };
                    push_warning(
                        warnings,
                        format!(
                            "Could not list the indices: the data streams are missing ({})",
                            clean(&why)
                        ),
                    );
                    Vec::new()
                }
            };
            group_indices(&indices, &data_streams)
        }
        Ok((code, body)) => {
            *is_complete = false;
            push_warning(
                warnings,
                format!(
                    "Could not list the indices: {}",
                    clean(&format_search_http_error(code, &body))
                ),
            );
            Vec::new()
        }
        Err(SearchGetError::Timeout(e) | SearchGetError::Transport(e)) => {
            *is_complete = false;
            push_warning(
                warnings,
                format!("Could not list the indices: {}", clean(&e)),
            );
            Vec::new()
        }
        Err(SearchGetError::TooLarge) => {
            *is_complete = false;
            push_warning(
                warnings,
                "Could not list the indices: response too large".to_string(),
            );
            Vec::new()
        }
    };

    Ok((engine, groups))
}

fn select_eligible_search_groups(
    groups: Vec<IndexGroup>,
    exclusion_lines: &[String],
    max_tables: usize,
    warnings: &mut Vec<String>,
    is_complete: &mut bool,
) -> (Vec<IndexGroup>, Vec<IndexGroup>) {
    let mut open: Vec<IndexGroup> = Vec::new();
    let mut closed: Vec<IndexGroup> = Vec::new();
    for group in groups
        .into_iter()
        .filter(|g| !is_search_group_excluded(g, exclusion_lines))
    {
        if group.is_open {
            open.push(group);
        } else {
            closed.push(group);
        }
    }
    open.sort_by_key(|group| group.documents == 0);

    if open.len() > max_tables {
        *is_complete = false;
        push_warning(
            warnings,
            format!(
                "{} indices were not sampled: the scan reads at most {} indices.",
                open.len() - max_tables,
                max_tables,
            ),
        );
    }
    (open, closed)
}

async fn read_search_group_mapping(
    http: &Client,
    connection: &SearchConnection,
    group: &IndexGroup,
    deadline: DateTime<Utc>,
) -> Result<MappedFields, String> {
    match search_get(
        http,
        &format!(
            "{}/{}/_mapping",
            connection.base_url,
            encode_search_target(&group.mapping_index)
        ),
        connection.authorization.as_deref(),
        bounded_search_timeout(deadline, STATEMENT_TIMEOUT),
    )
    .await
    {
        Ok((code, body)) if (200..300).contains(&code) => {
            let mapping = serde_json::from_str::<Value>(&body).unwrap_or_default();
            Ok(MappedFields::read(&mapping, MAPPING_RULES))
        }
        Err(SearchGetError::Timeout(e)) => Err(e),
        _ => Ok(MappedFields::default()),
    }
}

struct SearchGroupPageRead {
    sources: Vec<JsonValue>,
    error: Option<String>,
    truncated_by_budget: bool,
    is_out_of_room: bool,
}

async fn fetch_search_group_documents(
    http: &Client,
    config: &SearchScanConfig<'_>,
    group: &IndexGroup,
    wanted: usize,
    sort_field: Option<&str>,
    excluded_fields: &[String],
    bytes_read: &mut u64,
) -> SearchGroupPageRead {
    let mut sources: Vec<JsonValue> = Vec::new();
    let mut page_size = SEARCH_PAGE_SIZE.min(wanted).max(1);
    let mut read_error: Option<String> = None;
    let mut truncated_by_budget = false;
    let room = TextRoom::of_megabytes(MAX_VALUES_MB);
    let mut is_out_of_room = false;
    let connection = config.connection;
    let limits = config.limits;

    while sources.len() < wanted {
        if Utc::now() >= limits.deadline || *bytes_read >= limits.max_bytes_total {
            truncated_by_budget = true;
            break;
        }
        let size = page_size.min(wanted - sources.len());
        let path = build_search_path(
            &group.target,
            sources.len(),
            size,
            sort_field,
            excluded_fields,
        );
        match search_get(
            http,
            &format!("{}{path}", connection.base_url),
            connection.authorization.as_deref(),
            bounded_search_timeout(limits.deadline, STATEMENT_TIMEOUT),
        )
        .await
        {
            Err(SearchGetError::TooLarge) if page_size > 1 => {
                page_size = (page_size / 2).max(1);
                continue;
            }
            Err(SearchGetError::TooLarge) => {
                read_error = Some("response too large".to_string());
                break;
            }
            Err(SearchGetError::Timeout(e) | SearchGetError::Transport(e)) => {
                read_error = Some(e);
                break;
            }
            Ok((400, _)) if sort_field.is_some() && sources.is_empty() => {
                let fallback_path = build_search_path(
                    &group.target,
                    0,
                    SEARCH_PAGE_SIZE.min(wanted),
                    None,
                    excluded_fields,
                );
                match search_get(
                    http,
                    &format!("{}{fallback_path}", connection.base_url),
                    connection.authorization.as_deref(),
                    bounded_search_timeout(limits.deadline, STATEMENT_TIMEOUT),
                )
                .await
                {
                    Ok((code, body)) if (200..300).contains(&code) => {
                        *bytes_read += body.len() as u64;
                        let parsed = serde_json::from_str::<Value>(&body).ok();
                        sources = read_hit_sources(parsed.as_ref());
                    }
                    Ok((code, body)) => {
                        read_error = Some(format_search_http_error(code, &body));
                    }
                    Err(SearchGetError::Timeout(e) | SearchGetError::Transport(e)) => {
                        read_error = Some(e);
                    }
                    Err(SearchGetError::TooLarge) => {
                        read_error = Some("response too large".to_string());
                    }
                }
                break;
            }
            Ok((code, body)) if !(200..300).contains(&code) => {
                read_error = Some(format_search_http_error(code, &body));
                break;
            }
            Ok((_, body)) => {
                *bytes_read += body.len() as u64;
                if room.take_value_of(&body).is_err() {
                    is_out_of_room = true;
                    break;
                }
                let parsed = serde_json::from_str::<Value>(&body).ok();
                let hits = read_hit_sources(parsed.as_ref());
                let hit_count = hits.len();
                sources.extend(hits);
                if hit_count < size {
                    break;
                }
            }
        }
    }

    SearchGroupPageRead {
        sources,
        error: read_error,
        truncated_by_budget,
        is_out_of_room,
    }
}

struct SearchScanAccumulator {
    fingerprints: FingerprintAccumulator,
    locations: Vec<LocationFindings>,
    plaintext_password_fields: Vec<String>,
    unplaced_fields: Vec<UnplacedField>,
    shadow_counts: ShadowCounts,
    sensitive_records: BTreeMap<String, u64>,
}

async fn classify_search_group_sources(
    group: &IndexGroup,
    sources: &[JsonValue],
    exclusion_lines: &[String],
    config: &SearchScanConfig<'_>,
    acc: &mut SearchScanAccumulator,
) {
    if sources.is_empty() {
        return;
    }

    let mut collector = FieldCollector::new(FieldCollectorLimits {
        max_fields: MAX_FIELDS_PER_INDEX,
        max_values_per_field: MAX_FIELD_VALUES,
        max_depth: 12,
        max_value_length: MAX_VALUE_LENGTH,
    });
    for source in sources {
        collector.add_record(source, "");
    }
    let fields: Vec<CollectedField> = collector
        .into_fields()
        .into_iter()
        .filter(|f| !is_search_field_excluded(group, &f.path.to_string(), exclusion_lines))
        .collect();

    if fields.is_empty() {
        acc.sensitive_records.insert(group.name.clone(), 0);
        return;
    }

    let recognitions = if config.model.is_some() {
        let owned_fields: Vec<(String, Vec<FieldValue>, bool)> = fields
            .iter()
            .map(|f| (f.path.to_string(), f.values.clone(), false))
            .collect();
        recognize_fields_async(config.model, owned_fields).await
    } else {
        None
    };

    let scan_ctx = FieldsScan {
        scanner: config.scanner,
        location_kind: DataStoreLocationKind::Field,
        recognitions: recognitions.as_ref().map(|r| r as &dyn ModelRecognitions),
        shadow_detectors: config.shadow_detectors,
    };
    let classified = classify_collected_fields(&fields, &scan_ctx, &mut acc.fingerprints);
    let prefix = format!("{}{LOCATION_SEPARATOR}", group.name);

    for mut loc in classified.locations {
        loc.location = format!("{prefix}{}", loc.location);
        acc.locations.push(loc);
    }
    for mut unplaced in classified.unplaced_fields {
        let path = format!("{prefix}{}", unplaced.location);
        if acc.unplaced_fields.len() < MAX_UNPLACED_FIELDS_PER_SCAN
            && utf16_len(&path) <= MAX_UNPLACED_LOCATION_LENGTH
        {
            unplaced.location = path;
            acc.unplaced_fields.push(unplaced);
        }
    }
    merge_shadow_counts(&mut acc.shadow_counts, &classified.shadow_counts, &prefix);
    for field in classified.plaintext_password_fields {
        let path = format!("{prefix}{field}");
        if acc.plaintext_password_fields.len() < MAX_PLAINTEXT_PASSWORD_FIELDS
            && !acc.plaintext_password_fields.contains(&path)
        {
            acc.plaintext_password_fields.push(path);
        }
    }

    let total_docs = group.documents.max(sources.len() as u64) as f64;
    let records = (classified.sensitive_share * total_docs).round() as u64;
    acc.sensitive_records.insert(group.name.clone(), records);
}

fn limit_reached(
    limits: &SearchScanLimits,
    objects_read: u64,
    bytes_read: u64,
    total: usize,
) -> Option<String> {
    if Utc::now() >= limits.deadline {
        Some(format!(
            "The scan reached its time limit after {objects_read} of {total} indices."
        ))
    } else if bytes_read >= limits.max_bytes_total {
        Some(format!(
            "The scan read its {} bytes after {objects_read} of {total} indices.",
            limits.max_bytes_total
        ))
    } else {
        None
    }
}

/// Samples an Elasticsearch or OpenSearch cluster over `http` using GET requests alone.
pub async fn sample_search_cluster(
    http: &Client,
    config: &SearchScanConfig<'_>,
) -> Result<SearchScanOutput, String> {
    let clean = |err: &str| sanitize_error_message(err, config.secrets);
    let mut output = SearchScanOutput::before_reading(config);

    if Utc::now() >= config.limits.deadline {
        output.warnings =
            vec!["The scan reached its time limit before it could connect.".to_string()];
        output.is_complete = false;
        return Ok(output);
    }

    let mut warnings: Vec<String> = Vec::new();
    let mut is_complete = true;

    let (engine, groups) =
        connect_and_list_search_groups(http, config, &mut warnings, &mut is_complete).await?;
    let readable_docs: u64 = groups.iter().map(|g| g.documents).sum();

    output.posture = Some(
        check_search_endpoint(
            http,
            config.connection,
            engine,
            config.read_from,
            is_complete.then_some(readable_docs),
        )
        .await,
    );

    if groups.is_empty() && !is_complete {
        output.warnings = warnings;
        output.is_complete = false;
        return Ok(output);
    }

    let is_all_listed = is_complete;
    let listed: HashSet<String> = groups.iter().map(|group| group.name.clone()).collect();
    let exclusion_lines: Vec<String> = config
        .exclusions
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let (chosen, left_out) = select_eligible_search_groups(
        groups,
        &exclusion_lines,
        config.limits.max_tables,
        &mut warnings,
        &mut is_complete,
    );

    let mut is_unread = vec![true; chosen.len()];
    let mut turns = ScanTurns::new(
        chosen.iter().map(|group| group.name.clone()).collect(),
        config.model,
        config.places.clone(),
    );
    let mut acc = SearchScanAccumulator {
        fingerprints: FingerprintAccumulator::new(config.fingerprint_key),
        locations: Vec::new(),
        plaintext_password_fields: Vec::new(),
        unplaced_fields: Vec::new(),
        shadow_counts: ShadowCounts::new(),
        sensitive_records: BTreeMap::new(),
    };
    let mut consecutive_failures = 0usize;
    let mut indices_tried = 0usize;
    let mut is_cut = false;

    while let Some(turn) = turns.next_turn() {
        if indices_tried >= config.limits.max_tables {
            break;
        }
        let group = &chosen[turn];
        let stopped = limit_reached(
            &config.limits,
            output.objects_read,
            output.bytes_read,
            chosen.len(),
        )
        .or_else(|| {
            (consecutive_failures >= MAX_CONSECUTIVE_FAILURES).then(|| {
                format!(
                    "The scan stopped after {MAX_CONSECUTIVE_FAILURES} indices in a row could not be read."
                )
            })
        });
        if let Some(why) = stopped {
            is_complete = false;
            push_warning(&mut warnings, why);
            break;
        }
        indices_tried += 1;
        if group.documents == 0 {
            consecutive_failures = 0;
            is_unread[turn] = false;
            acc.sensitive_records.insert(group.name.clone(), 0);
            continue;
        }

        let mapped =
            match read_search_group_mapping(http, config.connection, group, config.limits.deadline)
                .await
            {
                Ok(mapped) => mapped,
                Err(e) => {
                    consecutive_failures += 1;
                    is_complete = false;
                    push_warning(
                        &mut warnings,
                        format!("Could not sample {}: {}", group.name, clean(&e)),
                    );
                    continue;
                }
            };

        let sort_field = group
            .timestamp_field
            .clone()
            .or_else(|| mapped.has_timestamp.then(|| "@timestamp".to_string()));
        let width = mapped.readable.clamp(1, MAX_FIELDS_PER_INDEX);
        let wanted = config
            .limits
            .max_rows_per_table
            .min(MAX_DOCUMENTS_PER_INDEX)
            .min(MAX_CELLS_PER_INDEX / width)
            .max(1);

        let page_read = fetch_search_group_documents(
            http,
            config,
            group,
            wanted,
            sort_field.as_deref(),
            &mapped.left_out,
            &mut output.bytes_read,
        )
        .await;
        if page_read.truncated_by_budget {
            is_cut = true;
            if page_read.sources.is_empty() {
                break;
            }
        }
        if page_read.is_out_of_room {
            is_complete = false;
            push_warning(
                &mut warnings,
                format!(
                    "Read only {} documents of {}: the values of more of them would take over {MAX_VALUES_MB} MB of memory.",
                    page_read.sources.len(),
                    group.name
                ),
            );
        }
        if let Some(err) = page_read.error {
            consecutive_failures += 1;
            is_complete = false;
            push_warning(
                &mut warnings,
                format!("Could not sample {}: {}", group.name, clean(&err)),
            );
            continue;
        }

        let mut sources = page_read.sources;
        sources.truncate(wanted);
        consecutive_failures = 0;
        is_unread[turn] = sources.is_empty();
        output.objects_read += 1;
        output.rows_read += sources.len() as u64;
        if output.read_log.len() < MAX_READ_LOG_ENTRIES {
            output.read_log.push(if group.target == group.name {
                group.name.clone()
            } else {
                format!("{} ({})", group.name, group.target)
            });
        }

        classify_search_group_sources(group, &sources, &exclusion_lines, config, &mut acc).await;
    }

    if is_cut {
        is_complete = false;
        if let Some(why) = limit_reached(
            &config.limits,
            output.objects_read,
            output.bytes_read,
            chosen.len(),
        ) {
            push_warning(&mut warnings, why);
        }
    }

    let unread: Vec<&IndexGroup> = chosen
        .iter()
        .zip(is_unread)
        .filter_map(|(group, is_unread)| is_unread.then_some(group))
        .chain(&left_out)
        .collect();
    let is_unread = |field: &str| {
        field
            .split_once(LOCATION_SEPARATOR)
            .is_some_and(
                |(name, path)| match unread.iter().find(|group| group.name == name) {
                    Some(group) => !is_search_field_excluded(group, path, &exclusion_lines),
                    None => !is_all_listed && !listed.contains(name),
                },
            )
    };
    keep_unread_password_fields(
        &mut acc.plaintext_password_fields,
        config.known_password_fields,
        is_unread,
    );
    for warning in get_model_warnings(config.model, CONTENT_STORE_KEY) {
        push_warning(&mut warnings, warning);
    }

    output.next_places = turns.places();
    output.locations = acc.locations;
    output.fingerprints = acc.fingerprints.fingerprints();
    output.plaintext_password_fields = acc.plaintext_password_fields;
    output.warnings = warnings;
    output.is_complete = is_complete;
    output.sensitive_records = acc.sensitive_records;
    output.unplaced_fields = acc.unplaced_fields;
    output.shadow_counts = acc.shadow_counts;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::{Path, Query};
    use axum::routing::get;
    use axum::Router;
    use chrono::Duration as ChronoDuration;
    use ou_data_classifier::ScannerOptions;
    use serde_json::json;
    use std::collections::HashMap;
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    async fn spawn_mock_cluster(
        indices: Value,
        mapping: Value,
        total_available: usize,
        sensitive_from_offset: usize,
    ) -> Result<(String, tokio::task::JoinHandle<()>), String> {
        let app =
            Router::new()
                .route("/", get(|| async { r#"{"version":{"number":"8.14.0"}}"# }))
                .route("/_security/_authenticate", get(|| async { "{}" }))
                .route(
                    "/_cat/indices",
                    get(move || async move { indices.to_string() }),
                )
                .route("/_data_stream", get(|| async { r#"{"data_streams":[]}"# }))
                .route(
                    "/{index}/_mapping",
                    get(move |Path(_index): Path<String>| async move { mapping.to_string() }),
                )
                .route(
                    "/{index}/_search",
                    get(
                        move |Path(_index): Path<String>,
                              Query(q): Query<HashMap<String, String>>| async move {
                            let from: usize =
                                q.get("from").and_then(|s| s.parse().ok()).unwrap_or(0);
                            let size: usize =
                                q.get("size").and_then(|s| s.parse().ok()).unwrap_or(10);
                            let end = (from + size).min(total_available);
                            let hits: Vec<Value> = (from..end)
                                .map(|i| {
                                    let mut source = serde_json::Map::new();
                                    source.insert("note".to_string(), json!(format!("row-{i}")));
                                    if i >= sensitive_from_offset {
                                        source.insert(
                                            "email".to_string(),
                                            json!(format!("user{i}@acme.io")),
                                        );
                                    }
                                    json!({ "_source": Value::Object(source) })
                                })
                                .collect();
                            json!({"hits": {"hits": hits}}).to_string()
                        },
                    ),
                );
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| e.to_string())?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok((format!("http://{addr}"), handle))
    }

    #[tokio::test]
    async fn honors_rows_per_table_up_to_10000_caps_by_cells_names_pattern_and_scales_sensitive_count(
    ) -> TestResult {
        // 5-field mapping -> MAX_CELLS_PER_INDEX / 5 = 10,000.
        let five_field_mapping = json!({
            "logs-2026.11.27": {
                "mappings": {
                    "properties": {
                        "@timestamp": { "type": "date" },
                        "email": { "type": "keyword" },
                        "note": { "type": "text" },
                        "region": { "type": "keyword" },
                        "service": { "type": "keyword" }
                    }
                }
            }
        });
        // Cluster reports stale docs.count = 100 while actually serving 12,000 documents!
        let indices = json!([
            {
                "index": "logs-2026.11.27",
                "status": "open",
                "docs.count": "100",
                "creation.date": "1732700000000"
            },
            {
                "index": "logs-2026.11.26",
                "status": "open",
                "docs.count": "50",
                "creation.date": "1732600000000"
            }
        ]);
        let (base_url, server) =
            spawn_mock_cluster(indices, five_field_mapping, 12_000, 1_500).await?;
        let connection = read_search_connection(&base_url)?;
        let http = ou_http_kit::trusting_process_roots(Client::builder())
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let scanner = Scanner::new(ScannerOptions::default());

        // 1. Rows Per Table = 2,500 (> old 1,000 cap): reads 2,500 docs, finds email starting at
        //    doc 1,500, logs "logs-* (logs-2026.11.27)", and scales sensitive_records by
        //    max(cluster_docs = 150, docs_read = 2,500) = 2,500!
        let config_2500 = SearchScanConfig {
            kind: "Elasticsearch",
            connection: &connection,
            secrets: &[],
            read_from: "Network",
            exclusions: &[],
            scanner: &scanner,
            shadow_detectors: &[],
            fingerprint_key: "test-fp-key",
            limits: SearchScanLimits {
                max_rows_per_table: 2_500,
                max_tables: 10,
                max_bytes_total: 100 * 1024 * 1024,
                deadline: Utc::now() + ChronoDuration::minutes(5),
            },
            places: ScanPlaces::default(),
            known_password_fields: &[],
            model: None,
        };
        let res_2500 = sample_search_cluster(&http, &config_2500).await?;
        assert!(res_2500.is_complete);
        assert_eq!(res_2500.rows_read, 2_500);
        assert_eq!(res_2500.read_log, ["logs-* (logs-2026.11.27)"]);
        // Emails appear only in docs 1,500..2,500 (never seen if capped at 1,000!).
        assert!(res_2500
            .locations
            .iter()
            .any(|loc| loc.location == "logs-* › email"));
        assert_eq!(res_2500.sensitive_records.get("logs-*"), Some(&2_500));
        assert_eq!(res_2500.objects_read, 1);

        // 2. Rows Per Table = 15,000 (> 10,000 Elasticsearch window): caps at 10,000 documents.
        let config_15000 = SearchScanConfig {
            limits: SearchScanLimits {
                max_rows_per_table: 15_000,
                ..config_2500.limits
            },
            ..config_2500.clone()
        };
        let res_15000 = sample_search_cluster(&http, &config_15000).await?;
        assert!(res_15000.is_complete);
        assert_eq!(res_15000.rows_read, 10_000);
        assert_eq!(res_15000.read_log, ["logs-* (logs-2026.11.27)"]);
        server.abort();

        // 3. Stale docs.count (100) < docs_read (2,500) where all docs hold an email:
        //    sensitive_records must use max(100, 2,500) = 2,500, NOT 100!
        let single_idx = json!([
            {
                "index": "customers",
                "status": "open",
                "docs.count": "100",
                "creation.date": "1732700000000"
            }
        ]);
        let two_field_mapping = json!({
            "customers": {
                "mappings": {
                    "properties": {
                        "email": { "type": "keyword" },
                        "note": { "type": "text" }
                    }
                }
            }
        });
        let (stale_url, stale_server) =
            spawn_mock_cluster(single_idx, two_field_mapping, 3_000, 0).await?;
        let stale_conn = read_search_connection(&stale_url)?;
        let stale_config = SearchScanConfig {
            connection: &stale_conn,
            limits: SearchScanLimits {
                max_rows_per_table: 2_500,
                ..config_2500.limits
            },
            ..config_2500.clone()
        };
        let stale_res = sample_search_cluster(&http, &stale_config).await?;
        assert_eq!(stale_res.rows_read, 2_500);
        assert_eq!(stale_res.read_log, ["customers"]);
        assert_eq!(stale_res.sensitive_records.get("customers"), Some(&2_500));
        stale_server.abort();

        // 4. Wide index (25 fields): MAX_CELLS_PER_INDEX (50,000) / 25 = 2,000 cap even when
        //    Rows Per Table = 5,000.
        let wide_props: serde_json::Map<String, Value> = (0..25)
            .map(|i| (format!("f{i}"), json!({ "type": "keyword" })))
            .collect();
        let wide_mapping = json!({
            "wide": { "mappings": { "properties": wide_props } }
        });
        let wide_idx = json!([
            { "index": "wide", "status": "open", "docs.count": "10000", "creation.date": "1" }
        ]);
        let (wide_url, wide_server) = spawn_mock_cluster(wide_idx, wide_mapping, 10_000, 0).await?;
        let wide_conn = read_search_connection(&wide_url)?;
        let wide_config = SearchScanConfig {
            connection: &wide_conn,
            limits: SearchScanLimits {
                max_rows_per_table: 5_000,
                ..config_2500.limits
            },
            ..config_2500.clone()
        };
        let wide_res = sample_search_cluster(&http, &wide_config).await?;
        assert_eq!(wide_res.rows_read, 2_000);
        wide_server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn search_indices_beyond_max_tables_rotate_across_scans() -> TestResult {
        let names = ["alpha", "bravo", "charlie", "delta", "echo", "foxtrot"];
        let indices = Value::Array(
            names
                .iter()
                .map(|name| {
                    json!({
                        "index": name,
                        "status": "open",
                        "docs.count": "10",
                        "creation.date": "1732700000000"
                    })
                })
                .collect(),
        );
        let mapping = Value::Object(
            names
                .iter()
                .map(|name| {
                    (
                        (*name).to_string(),
                        json!({ "mappings": { "properties": { "email": { "type": "keyword" } } } }),
                    )
                })
                .collect(),
        );
        let (url, server) = spawn_mock_cluster(indices, mapping, 5, 0).await?;
        let conn = read_search_connection(&url)?;
        let http = ou_http_kit::trusting_process_roots(Client::builder())
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let scanner = Scanner::new(ScannerOptions::default());

        let mut places = ScanPlaces::default();
        let mut seen: Vec<Vec<String>> = Vec::new();
        for _ in 0..3 {
            let config = SearchScanConfig {
                kind: "Elasticsearch",
                connection: &conn,
                secrets: &[],
                read_from: "Network",
                exclusions: &[],
                scanner: &scanner,
                shadow_detectors: &[],
                fingerprint_key: "test-key",
                limits: SearchScanLimits {
                    max_rows_per_table: 5,
                    max_tables: 2,
                    max_bytes_total: 1_000_000,
                    deadline: Utc::now() + ChronoDuration::seconds(60),
                },
                places: places.clone(),
                known_password_fields: &[],
                model: None,
            };
            let res = sample_search_cluster(&http, &config).await?;
            assert!(!res.is_complete);
            assert!(res
                .warnings
                .iter()
                .any(|w| w.contains("4 indices were not sampled")));
            assert_eq!(
                res.next_places.part,
                Some(ou_data_classifier::ner_model::ScanPart { passed: 2, all: 6 })
            );
            seen.push(res.read_log);
            places = res.next_places;
        }
        assert_eq!(seen[0], vec!["alpha", "bravo"]);
        assert_eq!(seen[1], vec!["charlie", "delta"]);
        assert_eq!(seen[2], vec!["echo", "foxtrot"]);
        server.abort();
        Ok(())
    }

    #[test]
    fn push_warning_deduplicates_and_caps() {
        let mut warnings = Vec::new();
        for i in 0..=MAX_WARNINGS + 3 {
            push_warning(&mut warnings, format!("warn-{i}"));
        }
        push_warning(&mut warnings, "warn-0".to_string());
        assert_eq!(warnings.len(), MAX_WARNINGS);
    }
}
