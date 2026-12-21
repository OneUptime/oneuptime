//! Self-managed Elasticsearch and OpenSearch content sampler and endpoint exposure check for
//! server workers (Node's `Content/SearchStoreSampler.ts` & `Content/SearchEndpointCheck.ts`).
//!
//! Strictly HTTP GET only. Every request is held to [`DatabaseHostGuard`] and dials only the
//! DNS-approved socket addresses.

use super::model_files::recognize_fields_async;
use super::sampler::ContentScanResult;
use super::setup::ScanSetup;
use crate::data_observability::collection::DatabaseHostGuard;
use crate::data_observability::table_health::sanitize_error_message;
use crate::data_security::search_connection::{
    read_search_connection, ClusterTls, SearchConnection,
};
use chrono::{SecondsFormat, Utc};
use ou_data_classifier::content_fields::{
    classify_collected_fields, DataStoreLocationKind, FieldsScan, LocationFindings,
};
use ou_data_classifier::field_classifier::ModelRecognitions;
use ou_data_classifier::field_collector::{FieldCollector, FieldCollectorLimits};
use ou_data_classifier::field_value::FieldValue;
use ou_data_classifier::fingerprint::FingerprintAccumulator;
use ou_data_classifier::js::JsString;
use ou_data_classifier::json::JsonValue;
use ou_data_classifier::ner_model::{
    get_model_warnings, read_model_resume_at, rotate_for_model, with_model_resume_at,
    ModelTurnTracker, CONTENT_STORE_KEY,
};
use ou_data_classifier::path_pattern::to_path_pattern;
use ou_data_classifier::shadow_count::{merge_shadow_counts, ShadowCounts};
use ou_data_classifier::unplaced_fields::{
    UnplacedField, MAX_UNPLACED_FIELDS_PER_SCAN, MAX_UNPLACED_LOCATION_LENGTH,
};
use ou_domain_core::cloud_savings::cloud::URI_COMPONENT;
use percent_encoding::utf8_percent_encode;
use reqwest::{Certificate, Client};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::time::Duration;
use url::Url;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const STATEMENT_TIMEOUT: Duration = Duration::from_secs(15);
const SEARCH_TIMEOUT_IN_SECONDS: u64 = 10;
const MAX_SEARCH_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_SEARCH_URL_LENGTH: usize = 2_048;
const MAX_LISTED_INDICES: usize = 25_000;
const MAX_DOCUMENTS_PER_INDEX: usize = 1_000;
const MAX_CELLS_PER_INDEX: usize = 50_000;
const MAX_FIELDS_PER_INDEX: usize = 250;
const SEARCH_PAGE_SIZE: usize = 100;
const MAX_CONSECUTIVE_FAILURES: usize = 5;
const MAX_WARNINGS: usize = 50;
const MAX_READ_LOG_ENTRIES: usize = 200;
const MAX_PLAINTEXT_PASSWORD_FIELDS: usize = 50;
const LOCATION_SEPARATOR: &str = " › ";

const SKIPPED_SEARCH_TYPES: [&str; 17] = [
    "boolean",
    "binary",
    "dense_vector",
    "sparse_vector",
    "rank_feature",
    "rank_features",
    "knn_vector",
    "geo_point",
    "geo_shape",
    "point",
    "shape",
    "percolator",
    "completion",
    "search_as_you_type",
    "histogram",
    "aggregate_metric_double",
    "token_count",
];

const EXCLUDED_FROM_SOURCE_TYPES: [&str; 5] = [
    "binary",
    "dense_vector",
    "sparse_vector",
    "knn_vector",
    "rank_features",
];

fn push_warning(warnings: &mut Vec<String>, msg: String) {
    if warnings.len() < MAX_WARNINGS && !warnings.contains(&msg) {
        warnings.push(msg);
    }
}

/// Converts a concrete index name into a normalized index pattern (`toIndexPattern`).
pub fn to_index_pattern(index: &str) -> String {
    let mut pattern = to_path_pattern(index).replace('/', "_");
    loop {
        let next = collapse_star_runs(&pattern);
        if next == pattern {
            return pattern;
        }
        pattern = next;
    }
}

fn collapse_star_runs(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let is_sep = |c: char| matches!(c, '.' | '-' | '_');
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_digit() {
            let mut j = i + 1;
            while j < chars.len() && is_sep(chars[j]) {
                j += 1;
            }
            if chars.get(j) == Some(&'*') {
                out.push('*');
                i = j + 1;
                continue;
            }
        }
        if c == '*' {
            let mut j = i + 1;
            while j < chars.len() && is_sep(chars[j]) {
                j += 1;
            }
            if let Some(&after) = chars.get(j) {
                if after == '*' || after.is_ascii_digit() {
                    out.push('*');
                    i = j + 1;
                    continue;
                }
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

fn matches_glob(name: &str, glob: &str) -> bool {
    let text = name.to_lowercase();
    let lower_glob = glob.to_lowercase();
    let parts: Vec<&str> = lower_glob.split('*').collect();
    if parts.len() == 1 {
        return text == parts[0];
    }
    let first = parts[0];
    let last = parts[parts.len() - 1];
    if !text.starts_with(first) || !text.ends_with(last) || text.len() < first.len() + last.len() {
        return false;
    }
    let mut at = first.len();
    let end = text.len() - last.len();
    for part in &parts[1..parts.len() - 1] {
        let Some(rel) = text[at..].find(part) else {
            return false;
        };
        let found = at + rel;
        if found + part.len() > end {
            return false;
        }
        at = found + part.len();
    }
    true
}

#[derive(Debug, Clone)]
struct ListedIndex {
    name: String,
    is_open: bool,
    documents: u64,
    created_at: u64,
}

#[derive(Debug, Clone)]
struct ListedDataStream {
    name: String,
    indices: Vec<String>,
    timestamp_field: String,
}

#[derive(Debug, Clone)]
struct IndexGroup {
    name: String,
    target: String,
    mapping_index: String,
    documents: u64,
    timestamp_field: Option<String>,
}

fn is_backing_index(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(".ds-") else {
        return false;
    };
    rest.len() > 7
        && rest.as_bytes()[rest.len() - 7] == b'-'
        && rest.as_bytes()[rest.len() - 6..]
            .iter()
            .all(u8::is_ascii_digit)
}

fn read_listed_indices(body: Option<&Value>) -> Vec<ListedIndex> {
    body.and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|row| {
            let obj = row.as_object()?;
            let name = obj
                .get("index")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())?
                .to_string();
            let is_open = obj.get("status").and_then(Value::as_str) != Some("close");
            let parse_u64 = |k: &str| -> u64 {
                match obj.get(k) {
                    Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
                    Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
                    _ => 0,
                }
            };
            Some(ListedIndex {
                name,
                is_open,
                documents: parse_u64("docs.count"),
                created_at: parse_u64("creation.date"),
            })
        })
        .collect()
}

fn read_data_streams(body: Option<&Value>) -> Vec<ListedDataStream> {
    body.and_then(|v| v.get("data_streams"))
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|stream| {
            let obj = stream.as_object()?;
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())?
                .to_string();
            let indices = obj
                .get("indices")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .filter_map(|i| {
                    i.get("index_name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .collect();
            let timestamp_field = obj
                .get("timestamp_field")
                .and_then(|v| v.get("name"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("@timestamp")
                .to_string();
            Some(ListedDataStream {
                name,
                indices,
                timestamp_field,
            })
        })
        .collect()
}

fn group_indices(indices: &[ListedIndex], data_streams: &[ListedDataStream]) -> Vec<IndexGroup> {
    let by_name: HashMap<&str, &ListedIndex> =
        indices.iter().map(|i| (i.name.as_str(), i)).collect();
    let mut in_stream: HashSet<String> = HashSet::new();
    let mut groups: Vec<IndexGroup> = Vec::new();

    for stream in data_streams {
        if stream.name.starts_with('.') {
            for idx in &stream.indices {
                in_stream.insert(idx.clone());
            }
            continue;
        }
        let mut backing: Vec<&ListedIndex> = stream
            .indices
            .iter()
            .filter_map(|name| {
                in_stream.insert(name.clone());
                by_name.get(name.as_str()).copied().filter(|i| i.is_open)
            })
            .collect();
        if backing.is_empty() {
            continue;
        }
        backing.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.name.cmp(&a.name))
        });
        let newest = backing[0];
        groups.push(IndexGroup {
            name: stream.name.clone(),
            target: stream.name.clone(),
            mapping_index: newest.name.clone(),
            documents: backing.iter().map(|i| i.documents).sum(),
            timestamp_field: Some(stream.timestamp_field.clone()),
        });
    }

    let mut patterns: HashMap<String, Vec<&ListedIndex>> = HashMap::new();
    for index in indices {
        if in_stream.contains(&index.name)
            || !index.is_open
            || index.name.starts_with('.')
            || is_backing_index(&index.name)
        {
            continue;
        }
        patterns
            .entry(to_index_pattern(&index.name))
            .or_default()
            .push(index);
    }

    for (pattern, mut members) in patterns {
        members.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.name.cmp(&a.name))
        });
        let chosen = members
            .iter()
            .copied()
            .find(|i| i.documents > 0)
            .unwrap_or(members[0]);
        groups.push(IndexGroup {
            name: pattern,
            target: chosen.name.clone(),
            mapping_index: chosen.name.clone(),
            documents: members.iter().map(|i| i.documents).sum(),
            timestamp_field: None,
        });
    }

    groups.sort_by(|a, b| a.name.cmp(&b.name));
    groups
}

fn read_mapping_fields(body: Option<&Value>) -> Vec<(String, String)> {
    fn walk(props: &Value, prefix: &str, depth: usize, out: &mut Vec<(String, String)>) {
        if depth > 12 {
            return;
        }
        let Some(map) = props.as_object() else {
            return;
        };
        for (name, def) in map {
            let Some(def_obj) = def.as_object() else {
                continue;
            };
            let path = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}.{name}")
            };
            if let Some(sub) = def_obj.get("properties") {
                walk(sub, &path, depth + 1, out);
                continue;
            }
            let ty = def_obj
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("object")
                .to_string();
            out.push((path, ty));
        }
    }
    let mut fields = Vec::new();
    let Some(root) = body.and_then(Value::as_object) else {
        return fields;
    };
    if let Some((_, index_val)) = root.iter().next() {
        if let Some(mut mappings) = index_val.get("mappings").and_then(Value::as_object) {
            if !mappings.contains_key("properties") && mappings.len() == 1 {
                if let Some(inner) = mappings.values().next().and_then(Value::as_object) {
                    mappings = inner;
                }
            }
            if let Some(props) = mappings.get("properties") {
                walk(props, "", 0, &mut fields);
            }
        }
    }
    fields
}

fn encode_search_target(target: &str) -> String {
    target
        .split(',')
        .map(|part| utf8_percent_encode(part, URI_COMPONENT).to_string())
        .collect::<Vec<_>>()
        .join(",")
}

fn build_search_path(
    target: &str,
    from: usize,
    size: usize,
    sort_field: Option<&str>,
    excluded_fields: &[String],
) -> String {
    let sort = sort_field
        .map(|f| format!("{f}:desc"))
        .unwrap_or_else(|| "_doc".to_string());
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("size", &size.to_string());
    query.append_pair("from", &from.to_string());
    query.append_pair("sort", &sort);
    query.append_pair("timeout", &format!("{SEARCH_TIMEOUT_IN_SECONDS}s"));
    query.append_pair("track_total_hits", "false");
    query.append_pair("ignore_unavailable", "true");
    query.append_pair("allow_no_indices", "true");
    let base = format!(
        "/{}/_search?{}",
        encode_search_target(target),
        query.finish()
    );
    if !excluded_fields.is_empty() {
        let joined = excluded_fields.join(",");
        let with_excludes = format!(
            "{base}&_source_excludes={}",
            utf8_percent_encode(&joined, URI_COMPONENT)
        );
        if with_excludes.len() <= MAX_SEARCH_URL_LENGTH {
            return with_excludes;
        }
    }
    base
}

fn serde_to_classifier_json(value: &Value) -> JsonValue {
    match value {
        Value::Null => JsonValue::Null,
        Value::Bool(b) => JsonValue::Bool(*b),
        Value::Number(n) => JsonValue::Number(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => JsonValue::String(JsString::from(s.as_str())),
        Value::Array(items) => {
            JsonValue::Array(items.iter().map(serde_to_classifier_json).collect())
        }
        Value::Object(map) => JsonValue::Object(
            map.iter()
                .map(|(k, v)| (JsString::from(k.as_str()), serde_to_classifier_json(v)))
                .collect(),
        ),
    }
}

fn read_hit_sources(body: Option<&Value>) -> Vec<JsonValue> {
    body.and_then(|v| v.pointer("/hits/hits"))
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|hit| {
            let obj = hit.as_object()?;
            let src = obj.get("_source").filter(|v| v.is_object());
            Some(
                src.map(serde_to_classifier_json)
                    .unwrap_or(JsonValue::Object(Vec::new())),
            )
        })
        .collect()
}

fn read_search_engine(root_body: Option<&Value>, kind: &str) -> &'static str {
    let version = root_body.and_then(|v| v.get("version"));
    if let Some(dist) = version
        .and_then(|v| v.get("distribution"))
        .and_then(Value::as_str)
    {
        return if dist.eq_ignore_ascii_case("opensearch") {
            "opensearch"
        } else {
            "elasticsearch"
        };
    }
    if version.is_some() {
        return "elasticsearch";
    }
    if kind == "OpenSearch" {
        "opensearch"
    } else {
        "elasticsearch"
    }
}

fn plaintext_url_of(base_url: &str) -> Option<String> {
    let mut url = Url::parse(base_url).ok()?;
    let port = url.port().unwrap_or(443);
    url.set_scheme("http").ok()?;
    let _ = url.set_port(Some(port));
    Some(url.to_string().trim_end_matches('/').to_string())
}

fn format_search_http_error(status: u16, body_text: &str) -> String {
    let reason = serde_json::from_str::<Value>(body_text)
        .ok()
        .and_then(|v| match v.get("error") {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Object(o)) => {
                let parts: Vec<&str> = ["type", "reason"]
                    .iter()
                    .filter_map(|k| o.get(*k).and_then(Value::as_str).filter(|s| !s.is_empty()))
                    .collect();
                (!parts.is_empty()).then(|| parts.join(": "))
            }
            _ => None,
        });
    match reason {
        Some(r) => format!("HTTP {status}: {r}"),
        None if !body_text.is_empty() => format!("HTTP {status}: {body_text}"),
        None => format!("HTTP {status}"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchAccessControl {
    CredentialsRequired,
    AnonymousAllowed,
    None,
    Unknown,
}

fn read_access_control(status: Option<u16>, body_text: &str) -> SearchAccessControl {
    let Some(code) = status else {
        return SearchAccessControl::Unknown;
    };
    if code == 401 || code == 403 {
        return SearchAccessControl::CredentialsRequired;
    }
    if (200..300).contains(&code) {
        return SearchAccessControl::AnonymousAllowed;
    }
    if matches!(code, 400 | 404 | 405) {
        return SearchAccessControl::None;
    }
    let lower = body_text.to_ascii_lowercase();
    if code == 500
        && (lower.contains("security must be explicitly enabled")
            || lower.contains("security is not enabled")
            || lower.contains("no handler found"))
    {
        return SearchAccessControl::None;
    }
    SearchAccessControl::Unknown
}

fn read_total_hits(body: Option<&Value>) -> Option<u64> {
    let total = body?.pointer("/hits/total")?;
    total
        .as_u64()
        .or_else(|| total.get("value").and_then(Value::as_u64))
}

enum SearchGetError {
    Timeout(String),
    TooLarge,
    Transport(String),
}

async fn search_get(
    http: &Client,
    url: &str,
    authorization: Option<&str>,
    timeout: Duration,
) -> Result<(u16, String), SearchGetError> {
    let mut req = http
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(timeout);
    if let Some(auth) = authorization {
        req = req.header(reqwest::header::AUTHORIZATION, auth);
    }
    let mut resp = req.send().await.map_err(|err| {
        if err.is_timeout() {
            SearchGetError::Timeout(err.to_string())
        } else {
            SearchGetError::Transport(err.to_string())
        }
    })?;
    let status = resp.status().as_u16();
    if resp
        .content_length()
        .is_some_and(|len| len as usize > MAX_SEARCH_RESPONSE_BYTES)
    {
        return Err(SearchGetError::TooLarge);
    }
    let initial_cap = resp
        .content_length()
        .map_or(0, |len| (len as usize).min(MAX_SEARCH_RESPONSE_BYTES));
    let mut bytes = Vec::with_capacity(initial_cap);
    while let Some(chunk) = resp.chunk().await.map_err(|err| {
        if err.is_timeout() {
            SearchGetError::Timeout(err.to_string())
        } else {
            SearchGetError::Transport(err.to_string())
        }
    })? {
        if bytes.len().saturating_add(chunk.len()) > MAX_SEARCH_RESPONSE_BYTES {
            return Err(SearchGetError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
}

fn search_connection_secrets(connection_string: &str, conn: &SearchConnection) -> Vec<String> {
    let mut secrets: Vec<String> = Vec::new();
    if let Some(ref auth) = conn.authorization {
        secrets.push(auth.clone());
        if let Some((_, token)) = auth.split_once(' ') {
            secrets.push(token.to_string());
        }
    }
    if let Ok(parsed) = serde_json::from_str::<Value>(connection_string.trim()) {
        for key in ["password", "apiKey"] {
            if let Some(s) = parsed
                .get(key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                secrets.push(s.to_string());
            }
        }
    } else if let Ok(url) = Url::parse(connection_string.trim()) {
        if let Some(pw) = url.password().filter(|s| !s.is_empty()) {
            secrets.push(pw.to_string());
        }
        for (k, v) in url.query_pairs() {
            if k == "api_key" && !v.is_empty() {
                secrets.push(v.into_owned());
            }
        }
    }
    secrets
}

/// Checks unauthenticated cluster exposure (`checkSearchEndpoint`), returning JSON posture facts
/// ready to store in `DataStore.posture`.
async fn check_search_endpoint(
    http: &Client,
    connection: &SearchConnection,
    engine: &str,
    read_from: &str,
    documents_readable_with_credentials: Option<u64>,
) -> Map<String, Value> {
    let mut unknowable: Vec<String> = Vec::new();
    let mut facts = Map::new();
    facts.insert(
        "readAt".to_string(),
        json!(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
    );
    facts.insert("readFrom".to_string(), json!(read_from));

    let who_am_i = if engine == "opensearch" {
        "/_plugins/_security/authinfo"
    } else {
        "/_security/_authenticate"
    };
    let access = match search_get(
        http,
        &format!("{}{who_am_i}", connection.base_url),
        None,
        CONNECT_TIMEOUT,
    )
    .await
    {
        Ok((status, body)) => read_access_control(Some(status), &body),
        Err(_) => SearchAccessControl::Unknown,
    };

    let (anon_read, anon_write): (Option<bool>, Option<bool>) = match access {
        SearchAccessControl::CredentialsRequired => (Some(false), Some(false)),
        SearchAccessControl::Unknown => (None, None),
        SearchAccessControl::None | SearchAccessControl::AnonymousAllowed => {
            let search_url = format!("{}/_search?size=0&track_total_hits=1", connection.base_url);
            let (status, body_text) =
                match search_get(http, &search_url, None, CONNECT_TIMEOUT).await {
                    Ok((s, b)) => (Some(s), b),
                    Err(_) => (None, String::new()),
                };
            let is_served = status.is_some_and(|s| (200..300).contains(&s));
            let is_refused = matches!(status, Some(401 | 403));
            if access == SearchAccessControl::None {
                let r = if is_served {
                    Some(true)
                } else if is_refused {
                    Some(false)
                } else {
                    None
                };
                let w = is_served.then_some(true);
                (r, w)
            } else {
                let parsed = serde_json::from_str::<Value>(&body_text).ok();
                let total = if is_served {
                    read_total_hits(parsed.as_ref())
                } else {
                    None
                };
                let r = if is_refused {
                    Some(false)
                } else if total.is_some_and(|t| t > 0) {
                    Some(true)
                } else if total == Some(0) && documents_readable_with_credentials.unwrap_or(0) > 0 {
                    Some(false)
                } else {
                    None
                };
                unknowable.push("anonymousWrite".to_string());
                (r, None)
            }
        }
    };

    let public_read = (anon_read == Some(false)).then_some(false);
    let public_write = (anon_write == Some(false)).then_some(false);
    if public_read.is_none() && anon_read.is_some() {
        unknowable.push("publicRead".to_string());
    }
    if public_write.is_none() && anon_write.is_some() {
        unknowable.push("publicWrite".to_string());
    }

    facts.insert("anonymousRead".to_string(), json!(anon_read));
    facts.insert("anonymousWrite".to_string(), json!(anon_write));
    facts.insert("publicRead".to_string(), json!(public_read));
    facts.insert("publicWrite".to_string(), json!(public_write));

    if read_from == "Internet" {
        facts.insert("publicNetworkAccess".to_string(), json!(true));
    } else {
        facts.insert("publicNetworkAccess".to_string(), Value::Null);
        unknowable.push("publicNetworkAccess".to_string());
    }
    facts.insert("openToAllAddresses".to_string(), Value::Null);
    unknowable.push("openToAllAddresses".to_string());

    let is_https = connection.base_url.starts_with("https://");
    if !is_https {
        facts.insert("encryptionInTransitEnforced".to_string(), json!(false));
    } else {
        let served = match plaintext_url_of(&connection.base_url) {
            Some(plain_base) => {
                match search_get(http, &format!("{plain_base}/"), None, CONNECT_TIMEOUT).await {
                    Ok((code, _)) => Some((200..300).contains(&code) || code == 401 || code == 403),
                    Err(SearchGetError::Timeout(_)) => None,
                    Err(_) => Some(false),
                }
            }
            None => None,
        };
        facts.insert(
            "encryptionInTransitEnforced".to_string(),
            json!(served.map(|s| !s)),
        );
        facts.insert("minimumTlsVersion".to_string(), Value::Null);
        unknowable.push("minimumTlsVersion".to_string());
    }

    facts.insert("unknowableFacts".to_string(), json!(unknowable));
    facts
}

fn bounded_search_timeout(deadline: chrono::DateTime<Utc>, preferred: Duration) -> Duration {
    let left_ms = (deadline - Utc::now()).num_milliseconds().max(1_000) as u64;
    preferred
        .min(Duration::from_millis(left_ms))
        .max(Duration::from_secs(1))
}

async fn build_search_http_client(
    connection: &SearchConnection,
    guard: &dyn DatabaseHostGuard,
    secrets: &[String],
) -> Result<Client, String> {
    let clean = |err: &str| sanitize_error_message(err, secrets);
    let parsed_url = Url::parse(&connection.base_url)
        .map_err(|e| format!("Could not read the connection: {}", clean(&e.to_string())))?;
    let host = parsed_url
        .host_str()
        .ok_or_else(|| "Could not read the connection: missing host.".to_string())?;
    let approved = guard
        .approved_addresses(host)
        .await
        .map_err(|r| clean(&r))?;
    if approved.is_empty() {
        return Err(format!(
            "Could not connect to the cluster: Database host {host} could not be reached."
        ));
    }
    let is_https = connection.base_url.starts_with("https://");

    let mut builder = ou_http_kit::trusting_process_roots(Client::builder())
        .redirect(reqwest::redirect::Policy::none())
        .timeout(STATEMENT_TIMEOUT);
    let bare_host = host.trim_matches(['[', ']']);
    if bare_host.parse::<std::net::IpAddr>().is_err() {
        let port = parsed_url.port_or_known_default().unwrap_or(9200);
        let addrs: Vec<SocketAddr> = approved
            .iter()
            .map(|ip| SocketAddr::new(*ip, port))
            .collect();
        builder = builder.resolve_to_addrs(host, &addrs);
    }
    if is_https {
        match &connection.tls {
            ClusterTls::Default => {}
            ClusterTls::Unverified => {
                builder = builder.danger_accept_invalid_certs(true);
            }
            ClusterTls::Ca(pem) => {
                let cert = Certificate::from_pem(pem.as_bytes()).map_err(|e| {
                    format!("Could not read the connection: {}", clean(&e.to_string()))
                })?;
                builder = builder.add_root_certificate(cert);
            }
        }
    }
    builder.build().map_err(|e| {
        format!(
            "Could not connect to the cluster: {}",
            clean(&e.to_string())
        )
    })
}

async fn connect_and_list_search_groups(
    http: &Client,
    connection: &SearchConnection,
    deadline: chrono::DateTime<Utc>,
    secrets: &[String],
    warnings: &mut Vec<String>,
    is_complete: &mut bool,
) -> Result<(Option<Value>, Vec<IndexGroup>), String> {
    let clean = |err: &str| sanitize_error_message(err, secrets);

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
        Err(SearchGetError::Timeout(e)) | Err(SearchGetError::Transport(e)) => {
            return Err(format!("Could not connect to the cluster: {}", clean(&e)));
        }
        Err(SearchGetError::TooLarge) => {
            return Err("Could not connect to the cluster: response too large".to_string());
        }
    };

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
                _ => Vec::new(),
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
        Err(SearchGetError::Timeout(e)) | Err(SearchGetError::Transport(e)) => {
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

    Ok((root_body, groups))
}

struct SearchGroupSampleCtx<'a> {
    http: &'a Client,
    connection: &'a SearchConnection,
    setup: &'a ScanSetup,
    exclusion_lines: &'a [String],
    secrets: &'a [String],
}

struct SearchScanAccumulator {
    fingerprints: FingerprintAccumulator,
    locations: Vec<LocationFindings>,
    unplaced_fields: Vec<UnplacedField>,
    shadow_counts: ShadowCounts,
    plaintext_password_fields: Vec<String>,
    consecutive_failures: usize,
    estimated_records: f64,
}

fn is_search_group_excluded(group: &IndexGroup, exclusion_lines: &[String]) -> bool {
    let names = [
        group.name.as_str(),
        group.target.as_str(),
        group.mapping_index.as_str(),
    ];
    exclusion_lines
        .iter()
        .any(|glob| names.iter().any(|name| matches_glob(name, glob)))
}

fn is_search_field_excluded(
    group: &IndexGroup,
    field_path: &str,
    exclusion_lines: &[String],
) -> bool {
    let field = field_path.replace("[]", "").to_lowercase();
    let names = [
        group.name.to_lowercase(),
        group.target.to_lowercase(),
        group.mapping_index.to_lowercase(),
    ];
    exclusion_lines.iter().any(|line| {
        let lower = line.to_lowercase();
        names.iter().any(|idx| {
            lower == format!("{idx}.{field}")
                || lower == format!("{idx}{LOCATION_SEPARATOR}{field}")
        })
    })
}

#[allow(clippy::too_many_arguments)]
async fn sample_single_search_group(
    ctx: &SearchGroupSampleCtx<'_>,
    group: &IndexGroup,
    next_group: Option<&str>,
    turn: &mut ModelTurnTracker,
    result: &mut ContentScanResult,
    warnings: &mut Vec<String>,
    is_complete: &mut bool,
    acc: &mut SearchScanAccumulator,
) {
    let clean = |err: &str| sanitize_error_message(err, ctx.secrets);
    let deadline = ctx.setup.limits.deadline;

    let mapped: Vec<(String, String)> = match search_get(
        ctx.http,
        &format!(
            "{}/{}/_mapping",
            ctx.connection.base_url,
            encode_search_target(&group.mapping_index)
        ),
        ctx.connection.authorization.as_deref(),
        bounded_search_timeout(deadline, STATEMENT_TIMEOUT),
    )
    .await
    {
        Ok((code, body)) if (200..300).contains(&code) => {
            let parsed = serde_json::from_str::<Value>(&body).ok();
            read_mapping_fields(parsed.as_ref())
        }
        Err(SearchGetError::Timeout(e)) => {
            acc.consecutive_failures += 1;
            *is_complete = false;
            push_warning(
                warnings,
                format!("Could not sample {}: {}", group.name, clean(&e)),
            );
            return;
        }
        _ => Vec::new(),
    };

    let readable_field_count = mapped
        .iter()
        .filter(|(_, ty)| !SKIPPED_SEARCH_TYPES.contains(&ty.as_str()))
        .count();
    let sort_field = group.timestamp_field.clone().or_else(|| {
        mapped
            .iter()
            .any(|(path, ty)| path == "@timestamp" && matches!(ty.as_str(), "date" | "date_nanos"))
            .then(|| "@timestamp".to_string())
    });
    let excluded_fields: Vec<String> = mapped
        .iter()
        .filter(|(_, ty)| EXCLUDED_FROM_SOURCE_TYPES.contains(&ty.as_str()))
        .map(|(path, _)| path.clone())
        .collect();
    let width = readable_field_count.clamp(1, MAX_FIELDS_PER_INDEX).max(1);
    let wanted = ctx
        .setup
        .limits
        .max_rows_per_table
        .min(MAX_DOCUMENTS_PER_INDEX)
        .min(MAX_CELLS_PER_INDEX / width)
        .max(1);

    let mut sources: Vec<JsonValue> = Vec::new();
    let mut page_size = SEARCH_PAGE_SIZE.min(wanted).max(1);
    let mut read_error: Option<String> = None;

    while sources.len() < wanted {
        if Utc::now() >= deadline || result.bytes_read >= ctx.setup.limits.max_bytes_total {
            *is_complete = false;
            break;
        }
        let size = page_size.min(wanted - sources.len());
        let path = build_search_path(
            &group.target,
            sources.len(),
            size,
            sort_field.as_deref(),
            &excluded_fields,
        );
        match search_get(
            ctx.http,
            &format!("{}{path}", ctx.connection.base_url),
            ctx.connection.authorization.as_deref(),
            bounded_search_timeout(deadline, STATEMENT_TIMEOUT),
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
            Err(SearchGetError::Timeout(e)) | Err(SearchGetError::Transport(e)) => {
                read_error = Some(e);
                break;
            }
            Ok((400, _)) if sort_field.is_some() && sources.is_empty() => {
                let fallback_path = build_search_path(
                    &group.target,
                    0,
                    SEARCH_PAGE_SIZE.min(wanted),
                    None,
                    &excluded_fields,
                );
                match search_get(
                    ctx.http,
                    &format!("{}{fallback_path}", ctx.connection.base_url),
                    ctx.connection.authorization.as_deref(),
                    bounded_search_timeout(deadline, STATEMENT_TIMEOUT),
                )
                .await
                {
                    Ok((code, body)) if (200..300).contains(&code) => {
                        result.bytes_read += body.len() as u64;
                        let parsed = serde_json::from_str::<Value>(&body).ok();
                        sources = read_hit_sources(parsed.as_ref());
                    }
                    Ok((code, body)) => {
                        read_error = Some(format_search_http_error(code, &body));
                    }
                    Err(SearchGetError::Timeout(e)) | Err(SearchGetError::Transport(e)) => {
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
                result.bytes_read += body.len() as u64;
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

    if let Some(err) = read_error {
        acc.consecutive_failures += 1;
        *is_complete = false;
        push_warning(
            warnings,
            format!("Could not sample {}: {}", group.name, clean(&err)),
        );
        return;
    }

    sources.truncate(wanted);
    acc.consecutive_failures = 0;
    result.objects_read += 1;
    result.rows_read += sources.len() as u64;
    if result.read_log.len() < MAX_READ_LOG_ENTRIES {
        result.read_log.push(group.name.clone());
    }
    if sources.is_empty() {
        return;
    }

    let mut collector = FieldCollector::new(FieldCollectorLimits {
        max_fields: MAX_FIELDS_PER_INDEX,
        max_values_per_field: wanted.min(200),
        ..FieldCollectorLimits::default()
    });
    for doc in &sources {
        collector.add_record(doc, "");
    }
    let filtered: Vec<_> = collector
        .fields()
        .iter()
        .filter(|f| !is_search_field_excluded(group, &f.path.to_string(), ctx.exclusion_lines))
        .cloned()
        .collect();
    let recognitions = if ctx.setup.model.is_some() {
        turn.begin();
        let owned_fields: Vec<(String, Vec<FieldValue>, bool)> = filtered
            .iter()
            .map(|f| (f.path.to_string(), f.values.clone(), false))
            .collect();
        let found =
            recognize_fields_async(ctx.setup.model.as_ref(), CONTENT_STORE_KEY, owned_fields).await;
        turn.end(&group.name, next_group);
        found
    } else {
        None
    };
    let mut fields_scan = FieldsScan::new(&ctx.setup.scanner, DataStoreLocationKind::Field);
    fields_scan.recognitions = recognitions.as_ref().map(|r| r as &dyn ModelRecognitions);
    fields_scan.shadow_detectors = &ctx.setup.shadow_detectors;
    let classified = classify_collected_fields(&filtered, &fields_scan, &mut acc.fingerprints);
    let prefix = format!("{}{LOCATION_SEPARATOR}", group.name);
    for mut loc in classified.locations {
        loc.location = format!("{prefix}{}", loc.location);
        acc.locations.push(loc);
    }
    for unplaced in classified.unplaced_fields {
        let path = format!("{prefix}{}", unplaced.location);
        if acc.unplaced_fields.len() < MAX_UNPLACED_FIELDS_PER_SCAN
            && path.encode_utf16().count() <= MAX_UNPLACED_LOCATION_LENGTH
        {
            acc.unplaced_fields.push(UnplacedField {
                location: path,
                ..unplaced
            });
        }
    }
    merge_shadow_counts(&mut acc.shadow_counts, &classified.shadow_counts, &prefix);
    for field in classified.plaintext_password_fields {
        let path = format!("{}{LOCATION_SEPARATOR}{field}", group.name);
        if acc.plaintext_password_fields.len() < MAX_PLAINTEXT_PASSWORD_FIELDS
            && !acc.plaintext_password_fields.contains(&path)
        {
            acc.plaintext_password_fields.push(path);
        }
    }
    acc.estimated_records += (group.documents as f64) * classified.sensitive_share;
}

/// Samples a self-managed Elasticsearch or OpenSearch cluster (`sampleSearchStore`).
pub async fn sample_search_store(
    kind: &str,
    connection_string: &str,
    guard: &dyn DatabaseHostGuard,
    read_from: &str,
    exclusions: &[String],
    previous_state: Option<&Map<String, Value>>,
    setup: &ScanSetup,
) -> Result<ContentScanResult, String> {
    let connection = read_search_connection(connection_string)
        .map_err(|err| format!("Could not read the connection: {err}"))?;
    let secrets = search_connection_secrets(connection_string, &connection);

    if Utc::now() >= setup.limits.deadline {
        return Ok(ContentScanResult {
            warnings: vec!["The scan reached its time limit before it could connect.".to_string()],
            is_complete: false,
            ..ContentScanResult::default()
        });
    }

    // Hold the target host to the egress guard and pin its approved addresses.
    let http = build_search_http_client(&connection, guard, &secrets).await?;

    let mut result = ContentScanResult {
        is_complete: true,
        ..ContentScanResult::default()
    };
    let mut warnings: Vec<String> = Vec::new();
    let mut is_complete = true;

    // 1. Connect to cluster root and list indices & data streams.
    let (root_body, groups) = connect_and_list_search_groups(
        &http,
        &connection,
        setup.limits.deadline,
        &secrets,
        &mut warnings,
        &mut is_complete,
    )
    .await?;
    let engine = read_search_engine(root_body.as_ref(), kind);
    let readable_docs: u64 = groups.iter().map(|g| g.documents).sum();

    // 2. Unauthenticated posture check.
    result.posture = Some(
        check_search_endpoint(
            &http,
            &connection,
            engine,
            read_from,
            is_complete.then_some(readable_docs),
        )
        .await,
    );

    if groups.is_empty() {
        result.warnings = warnings;
        result.is_complete = is_complete;
        return Ok(result);
    }

    let exclusion_lines: Vec<String> = exclusions
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let mut eligible: Vec<IndexGroup> = groups
        .into_iter()
        .filter(|g| !is_search_group_excluded(g, &exclusion_lines))
        .collect();
    let eligible_count = eligible.len();
    eligible.sort_by_key(|g| i32::from(g.documents == 0));
    let mut chosen: Vec<IndexGroup> = eligible.into_iter().take(setup.limits.max_tables).collect();
    let prev_val = previous_state.cloned().map(Value::Object);
    let resume_at = read_model_resume_at(prev_val.as_ref());
    let mut turn = ModelTurnTracker::new(setup.model.as_ref(), resume_at.clone());
    if turn.is_turning() {
        chosen = rotate_for_model(&chosen, |g| g.name.as_str(), resume_at.as_deref());
    }
    if eligible_count > chosen.len() {
        is_complete = false;
        push_warning(
            &mut warnings,
            format!(
                "{} indices were not sampled: the scan reads at most {} indices.",
                eligible_count - chosen.len(),
                setup.limits.max_tables
            ),
        );
    }

    let sample_ctx = SearchGroupSampleCtx {
        http: &http,
        connection: &connection,
        setup,
        exclusion_lines: &exclusion_lines,
        secrets: &secrets,
    };
    let mut acc = SearchScanAccumulator {
        fingerprints: FingerprintAccumulator::new(&setup.fingerprint_key),
        locations: Vec::new(),
        unplaced_fields: Vec::new(),
        shadow_counts: ShadowCounts::new(),
        plaintext_password_fields: Vec::new(),
        consecutive_failures: 0,
        estimated_records: 0.0,
    };
    let total_chosen = chosen.len();

    for (idx, group) in chosen.iter().enumerate() {
        if Utc::now() >= setup.limits.deadline {
            turn.not_reached(&group.name);
            is_complete = false;
            push_warning(
                &mut warnings,
                format!(
                    "The scan reached its time limit after {} of {total_chosen} indices.",
                    result.objects_read
                ),
            );
            break;
        }
        if result.bytes_read >= setup.limits.max_bytes_total {
            turn.not_reached(&group.name);
            is_complete = false;
            push_warning(
                &mut warnings,
                format!(
                    "The scan read its {} bytes after {} of {total_chosen} indices.",
                    setup.limits.max_bytes_total, result.objects_read
                ),
            );
            break;
        }
        if acc.consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
            turn.not_reached(&group.name);
            is_complete = false;
            push_warning(
                &mut warnings,
                format!(
                    "The scan stopped after {MAX_CONSECUTIVE_FAILURES} indices in a row could not be read."
                ),
            );
            break;
        }
        if group.documents == 0 {
            acc.consecutive_failures = 0;
            continue;
        }
        let next_group = if total_chosen > 1 {
            chosen
                .get((idx + 1) % total_chosen)
                .map(|g| g.name.as_str())
        } else {
            None
        };
        sample_single_search_group(
            &sample_ctx,
            group,
            next_group,
            &mut turn,
            &mut result,
            &mut warnings,
            &mut is_complete,
            &mut acc,
        )
        .await;
    }

    for warning in get_model_warnings(setup.model.as_ref(), CONTENT_STORE_KEY) {
        push_warning(&mut warnings, warning);
    }
    if turn.is_turning() || previous_state.is_some() {
        let next_val = with_model_resume_at(prev_val.as_ref(), turn.next_resume_at().as_deref());
        if let Value::Object(map) = next_val {
            result.next_state = Some(map);
        }
    }

    result.locations = acc.locations;
    result.unplaced_fields = acc.unplaced_fields;
    if !setup.shadow_detectors.is_empty() {
        result.shadow_counts = acc.shadow_counts;
    }
    result.fingerprints = acc.fingerprints.fingerprints();
    result.plaintext_password_fields = acc.plaintext_password_fields;
    result.warnings = warnings;
    result.is_complete = is_complete;
    result.estimated_records =
        (result.objects_read > 0).then(|| acc.estimated_records.round() as i64);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::net::IpAddr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[derive(Debug)]
    struct EmptyApprovedGuard;

    #[async_trait]
    impl DatabaseHostGuard for EmptyApprovedGuard {
        async fn refusal(&self, _host: &str) -> Option<String> {
            None
        }

        async fn approved_addresses(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn build_search_http_client_fails_closed_when_approved_addresses_are_empty() {
        let conn = SearchConnection {
            base_url: "https://search.example.com:9200".to_string(),
            authorization: None,
            tls: ClusterTls::Default,
        };
        let err = build_search_http_client(&conn, &EmptyApprovedGuard, &[])
            .await
            .err()
            .unwrap_or_default();
        assert_eq!(
            err,
            "Could not connect to the cluster: Database host search.example.com could not be reached."
        );
    }

    #[tokio::test]
    async fn search_get_aborts_chunked_response_exceeding_max_bytes_incrementally() {
        let Ok(listener) = tokio::net::TcpListener::bind("127.0.0.1:0").await else {
            return;
        };
        let Ok(addr) = listener.local_addr() else {
            return;
        };
        let total_chunks_planned: usize = 32; // 32 * 512 KiB = 16 MiB (> 8 MiB cap)
        let chunks_sent = Arc::new(AtomicUsize::new(0));
        let chunks_sent_server = Arc::clone(&chunks_sent);
        let server = tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut req_buf = [0u8; 1024];
            let _ = stream.read(&mut req_buf).await;
            let headers = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n";
            if stream.write_all(headers.as_bytes()).await.is_err() {
                return;
            }
            let payload = vec![b'a'; 512 * 1024];
            let header = format!("{:x}\r\n", payload.len());
            for _ in 0..total_chunks_planned {
                if stream.write_all(header.as_bytes()).await.is_err()
                    || stream.write_all(&payload).await.is_err()
                    || stream.write_all(b"\r\n").await.is_err()
                {
                    break;
                }
                chunks_sent_server.fetch_add(1, Ordering::SeqCst);
            }
            let _ = stream.write_all(b"0\r\n\r\n").await;
        });

        let client = ou_http_kit::trusting_process_roots(Client::builder()).build();
        assert!(client.is_ok());
        if let Ok(client) = client {
            let url = format!("http://{addr}/_search");
            let res = search_get(&client, &url, None, Duration::from_secs(10)).await;
            assert!(
                matches!(res, Err(SearchGetError::TooLarge)),
                "chunked >8 MiB response must fail with TooLarge"
            );
        }
        let _ = server.await;
        assert!(
            chunks_sent.load(Ordering::SeqCst) < total_chunks_planned,
            "client should abort before reading all 16 MiB"
        );
    }
}
