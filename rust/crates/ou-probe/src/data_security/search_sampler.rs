//! Read-only Elasticsearch / OpenSearch cluster sampler (`SearchStoreSampler.ts`).

use super::sql_sampler::push_warning;
use super::*;
use ou_config::TextRoom;
use ou_data_classifier::field_collector::is_left_out;
use ou_data_classifier::index_mapping::{MappedFields, MappingRules};
use ou_http_kit::{
    classify_ip, pinned_client, read_answer, trusting_only, AddressTier, PinnedRequestError,
    SsrfPolicy,
};
use std::net::IpAddr;

// ============================================================================
// Search Cluster Sampler (`SearchStoreConnection`, `SearchEndpointCheck`,
// `SearchStoreSampler`) — Strictly HTTP GET ONLY
// ============================================================================

pub(super) const SEARCH_CONNECTION_EXAMPLE: &str = "https://reader:password@search.internal:9200";
pub(super) const SEARCH_JSON_KEYS: &[&str] = &[
    "url",
    "username",
    "password",
    "apiKey",
    "caCertificate",
    "verifyCertificate",
];

pub(super) const MAPPING_RULES: MappingRules<'static> = MappingRules {
    skipped: SKIPPED_SEARCH_TYPES,
    left_out: EXCLUDED_FROM_SOURCE_TYPES,
    longest_address: MAX_SEARCH_URL_LENGTH,
};

/// Parsed Elasticsearch/OpenSearch connection (`SearchConnection`).
#[derive(Clone, PartialEq, Eq)]
pub struct SearchConnection {
    /// Cluster base URL with no credentials, query string, fragment, or trailing slash.
    pub base_url: String,
    /// Whether the cluster URL uses HTTPS.
    pub is_https: bool,
    /// Optional `Authorization` header (`Basic ...` or `ApiKey ...`).
    pub authorization: Option<String>,
    /// Whether to skip TLS server certificate verification (`verify_certificate=false`).
    pub danger_accept_invalid_certs: bool,
    /// Optional custom PEM CA certificate.
    pub ca_certificate_pem: Option<String>,
}

impl std::fmt::Debug for SearchConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SearchConnection")
            .field("base_url", &self.base_url)
            .field("is_https", &self.is_https)
            .field(
                "authorization",
                &self.authorization.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "danger_accept_invalid_certs",
                &self.danger_accept_invalid_certs,
            )
            .field("has_ca_certificate_pem", &self.ca_certificate_pem.is_some())
            .finish()
    }
}

pub(super) fn to_api_key_authorization(api_key: &str) -> Result<String, String> {
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        return Err("The API key is empty. Paste the key's encoded value.".to_string());
    }
    let encoded = if trimmed.contains(':') {
        base64::engine::general_purpose::STANDARD.encode(trimmed.as_bytes())
    } else {
        trimmed.to_string()
    };
    Ok(format!("ApiKey {encoded}"))
}

pub(super) fn to_basic_authorization(username: &str, password: &str) -> String {
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD
            .encode(format!("{username}:{password}").as_bytes())
    )
}

pub(super) fn read_search_flag(value: &str, name: &str) -> Result<bool, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err(format!("Set {name} to true or false.")),
    }
}

pub(super) fn parse_search_address(value: &str) -> Result<(Url, bool), String> {
    let url = Url::parse(value.trim()).map_err(|_| {
        format!("Enter the cluster's address with a read-only user, such as {SEARCH_CONNECTION_EXAMPLE}.")
    })?;
    let is_https = match url.scheme() {
        "https" => true,
        "http" => false,
        _ => {
            return Err(format!(
                "Start the cluster's address with https:// or http://, such as {SEARCH_CONNECTION_EXAMPLE}."
            ));
        }
    };
    if url.host_str().is_none_or(str::is_empty) {
        return Err(format!(
            "Name the cluster's host, such as {SEARCH_CONNECTION_EXAMPLE}."
        ));
    }
    if url.fragment().is_some() {
        return Err("Remove the # and what follows it from the address.".to_string());
    }
    Ok((url, is_https))
}

pub(super) fn to_search_base_url(url: &Url) -> String {
    let mut base = url.clone();
    let _ = base.set_username("");
    let _ = base.set_password(None);
    base.set_query(None);
    base.set_fragment(None);
    base.to_string().trim_end_matches('/').to_string()
}

/// Parses an Elasticsearch or OpenSearch URL or JSON connection string (`readSearchConnection`).
pub fn read_search_connection(connection_string: &str) -> Result<SearchConnection, String> {
    let trimmed = connection_string.trim();
    if trimmed.is_empty() {
        return Err(format!(
            "Enter the cluster's address with a read-only user, such as {SEARCH_CONNECTION_EXAMPLE}."
        ));
    }

    if trimmed.starts_with('{') {
        let parsed: Value = serde_json::from_str(trimmed).map_err(|_| {
            "The connection is not valid JSON. Write it as {\"url\": \"https://search.internal:9200\", \"username\": \"reader\", \"password\": \"...\"}."
                .to_string()
        })?;
        let obj = parsed.as_object().ok_or_else(|| {
            "Write the connection as one JSON object, such as {\"url\": \"https://search.internal:9200\", \"username\": \"reader\", \"password\": \"...\"}."
                .to_string()
        })?;
        for key in obj.keys() {
            if !SEARCH_JSON_KEYS.contains(&key.as_str()) {
                return Err(format!(
                    "OneUptime reads only url, username, password, apiKey, caCertificate and verifyCertificate. Remove {}.",
                    utf16_prefix(key, 64)
                ));
            }
        }
        let read_str = |k: &str| -> Result<Option<String>, String> {
            match obj.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(s)) => Ok(Some(s.clone())),
                Some(_) => Err(format!("Write {k} as text, in quotes.")),
            }
        };
        let address = read_str("url")?.filter(|s| !s.is_empty()).ok_or_else(|| {
            "Give the cluster's address as \"url\", such as \"https://search.internal:9200\"."
                .to_string()
        })?;
        let (url, is_https) = parse_search_address(&address)?;
        if !url.username().is_empty() || url.password().is_some() || url.query().is_some() {
            return Err(
                "Give the user, password and API key as \"username\", \"password\" and \"apiKey\", not in the url."
                    .to_string(),
            );
        }
        let username = read_str("username")?.unwrap_or_default();
        let password = read_str("password")?.unwrap_or_default();
        let api_key = read_str("apiKey")?;
        let ca_certificate = read_str("caCertificate")?;
        let verify_raw = obj.get("verifyCertificate");
        let verify_certificate = match verify_raw {
            None | Some(Value::Null) => true,
            Some(Value::Bool(b)) => *b,
            Some(_) => {
                return Err("Set verifyCertificate to true or false, without quotes.".to_string());
            }
        };
        if api_key.is_some() && (!username.is_empty() || !password.is_empty()) {
            return Err("Give a user and password, or an API key, not both.".to_string());
        }
        if let Some(ref pem) = ca_certificate {
            let has_begin = pem.contains("-----BEGIN CERTIFICATE-----");
            let has_end = pem.contains("-----END CERTIFICATE-----");
            if !(has_begin && has_end) {
                return Err(
                    "Paste the CA's certificate as PEM, from -----BEGIN CERTIFICATE----- to -----END CERTIFICATE-----."
                        .to_string(),
                );
            }
        }
        if !is_https && (ca_certificate.is_some() || verify_raw == Some(&Value::Bool(false))) {
            return Err(
                "A certificate is checked only over https://. Start the url with https://, or leave caCertificate and verifyCertificate out."
                    .to_string(),
            );
        }
        let authorization = match api_key {
            Some(key) => Some(to_api_key_authorization(&key)?),
            None if !username.is_empty() || !password.is_empty() => {
                Some(to_basic_authorization(&username, &password))
            }
            None => None,
        };
        return Ok(SearchConnection {
            base_url: to_search_base_url(&url),
            is_https,
            authorization,
            danger_accept_invalid_certs: is_https && !verify_certificate,
            ca_certificate_pem: if is_https && verify_certificate {
                ca_certificate
            } else {
                None
            },
        });
    }

    let (url, is_https) = parse_search_address(trimmed)?;
    let mut api_key: Option<String> = None;
    let mut verify_certificate = true;
    for (name, val) in url.query_pairs() {
        if name == "api_key" {
            api_key = Some(val.into_owned());
        } else if name == "verify_certificate" {
            verify_certificate = read_search_flag(&val, "verify_certificate")?;
        } else {
            return Err(format!(
                "OneUptime reads only api_key and verify_certificate after the address. Remove {}.",
                utf16_prefix(&name, 64)
            ));
        }
    }
    let username = percent_decode(url.username()).unwrap_or_else(|| url.username().to_string());
    let password = url
        .password()
        .map(|p| percent_decode(p).unwrap_or_else(|| p.to_string()))
        .unwrap_or_default();
    if api_key.is_some() && (!username.is_empty() || !password.is_empty()) {
        return Err("Give a user and password, or an API key, not both.".to_string());
    }
    let authorization = match api_key {
        Some(key) => Some(to_api_key_authorization(&key)?),
        None if !username.is_empty() || !password.is_empty() => {
            Some(to_basic_authorization(&username, &password))
        }
        None => None,
    };
    Ok(SearchConnection {
        base_url: to_search_base_url(&url),
        is_https,
        authorization,
        danger_accept_invalid_certs: is_https && !verify_certificate,
        ca_certificate_pem: None,
    })
}

/// Converts a concrete index name into a normalized index pattern (`toIndexPattern`), collapsing
/// dates, numbers, and star runs so daily indices report under one stable pattern name.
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

pub(super) fn collapse_star_runs(input: &str) -> String {
    // Collapses:
    //   \d[.\-_]*\*  -> *
    //   \*[.\-_]*\d  -> *
    //   \*[.\-_]*\*  -> *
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

/// Non-backtracking case-insensitive glob matcher (`matchesGlob` in `SearchStoreSampler.ts`).
pub fn matches_glob(name: &str, glob: &str) -> bool {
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
pub(super) struct ListedIndex {
    name: String,
    is_open: bool,
    documents: u64,
    created_at: u64,
}

#[derive(Debug, Clone)]
pub(super) struct ListedDataStream {
    name: String,
    indices: Vec<String>,
    timestamp_field: String,
}

#[derive(Debug, Clone)]
pub(super) struct IndexGroup {
    name: String,
    target: String,
    mapping_index: String,
    documents: u64,
    timestamp_field: Option<String>,
    /// Whether any of its indices is open: a closed one keeps its documents, but shows them to
    /// nobody.
    pub(super) is_open: bool,
}

pub(super) fn is_backing_index(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(".ds-") else {
        return false;
    };
    // Ends with 6 digits preceded by '-' (and optional yyyy.MM.dd-).
    rest.len() > 7
        && rest.as_bytes()[rest.len() - 7] == b'-'
        && rest.as_bytes()[rest.len() - 6..]
            .iter()
            .all(u8::is_ascii_digit)
}

pub(super) fn read_listed_indices(body: Option<&Value>) -> Vec<ListedIndex> {
    let Some(list) = body.and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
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

pub(super) fn read_data_streams(body: Option<&Value>) -> Vec<ListedDataStream> {
    let Some(list) = body
        .and_then(Value::as_object)
        .and_then(|o| o.get("data_streams"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    list.iter()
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
                .map(|arr| {
                    arr.iter()
                        .filter_map(|i| {
                            i.as_object()
                                .and_then(|o| o.get("index_name"))
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .map(ToString::to_string)
                        })
                        .collect()
                })
                .unwrap_or_default();
            let timestamp_field = obj
                .get("timestamp_field")
                .and_then(Value::as_object)
                .and_then(|o| o.get("name"))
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

pub(super) fn group_indices(
    indices: &[ListedIndex],
    data_streams: &[ListedDataStream],
) -> Vec<IndexGroup> {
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
            is_open: true,
        });
    }

    let mut patterns: HashMap<String, Vec<&ListedIndex>> = HashMap::new();
    for index in indices {
        if in_stream.contains(&index.name)
            || index.name.starts_with('.')
            || is_backing_index(&index.name)
        {
            continue;
        }
        let pattern = to_index_pattern(&index.name);
        patterns.entry(pattern).or_default().push(index);
    }

    for (pattern, mut members) in patterns {
        let is_open = members.iter().any(|index| index.is_open);
        members.retain(|index| index.is_open || !is_open);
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
            documents: if is_open {
                members.iter().map(|i| i.documents).sum()
            } else {
                0
            },
            timestamp_field: None,
            is_open,
        });
    }

    groups.sort_by(|a, b| a.name.cmp(&b.name));
    groups
}

pub(super) fn is_search_group_excluded(group: &IndexGroup, lines: &[String]) -> bool {
    let names = [
        group.name.as_str(),
        group.target.as_str(),
        group.mapping_index.as_str(),
    ];
    lines
        .iter()
        .any(|glob| names.iter().any(|name| matches_glob(name, glob)))
}

pub(super) fn is_search_field_excluded(
    group: &IndexGroup,
    field_path: &str,
    lines: &[String],
) -> bool {
    let names = [&group.name, &group.target, &group.mapping_index].map(|name| name.to_lowercase());
    lines.iter().any(|line| {
        let line = line.to_lowercase();
        names.iter().any(|index| {
            let after = line.strip_prefix(index.as_str()).unwrap_or_default();
            let named = after
                .strip_prefix('.')
                .or_else(|| after.strip_prefix(LOCATION_SEPARATOR));
            named.is_some_and(|named| is_left_out(field_path, named))
        })
    })
}

pub(super) fn encode_search_target(target: &str) -> String {
    target
        .split(',')
        .map(|part| utf8_percent_encode(part, NON_ALPHANUMERIC).to_string())
        .collect::<Vec<_>>()
        .join(",")
}

pub(super) fn build_search_path(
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
            utf8_percent_encode(&joined, NON_ALPHANUMERIC)
        );
        if with_excludes.len() <= MAX_SEARCH_URL_LENGTH {
            return with_excludes;
        }
    }
    base
}

pub(super) fn serde_to_classifier_json(value: &Value) -> JsonValue {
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

pub(super) fn read_hit_sources(body: Option<&Value>) -> Vec<JsonValue> {
    let Some(hits) = body
        .and_then(|v| v.get("hits"))
        .and_then(|v| v.get("hits"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    hits.iter()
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

pub(super) fn read_search_engine(root_body: Option<&Value>, kind: &str) -> &'static str {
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

pub(super) fn plaintext_url_of(base_url: &str) -> Option<String> {
    let mut url = Url::parse(base_url).ok()?;
    let port = url.port().unwrap_or(443);
    url.set_scheme("http").ok()?;
    let _ = url.set_port(Some(port));
    Some(url.to_string().trim_end_matches('/').to_string())
}

pub(super) fn format_search_http_error(status: u16, body_text: &str) -> String {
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
    let plain = || {
        let trimmed = body_text.trim();
        if trimmed.is_empty() || trimmed.starts_with(['<', '{', '[']) {
            None
        } else {
            Some(
                trimmed
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(500)
                    .collect::<String>(),
            )
        }
    };
    match reason.or_else(plain) {
        Some(r) => format!("HTTP {status}: {r}"),
        None => format!("HTTP {status}"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SearchAccessControl {
    CredentialsRequired,
    AnonymousAllowed,
    None,
    Unknown,
}

pub(super) fn read_access_control(status: Option<u16>, body_text: &str) -> SearchAccessControl {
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

pub(super) fn read_total_hits(body: Option<&Value>) -> Option<u64> {
    let total = body?.get("hits")?.get("total")?;
    if let Some(n) = total.as_u64() {
        return Some(n);
    }
    total.get("value").and_then(Value::as_u64)
}

pub(super) enum SearchGetError {
    Timeout(String),
    TooLarge,
    Transport(String),
}

pub(super) async fn search_get(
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
    let resp = req.send().await.map_err(|err| {
        if err.is_timeout() {
            SearchGetError::Timeout(err.to_string())
        } else {
            SearchGetError::Transport(err.to_string())
        }
    })?;
    let status = resp.status().as_u16();
    if (300..400).contains(&status) {
        return Err(SearchGetError::Transport(format!(
            "HTTP {status} redirect is not followed"
        )));
    }
    let body = read_answer(resp, MAX_SEARCH_RESPONSE_BYTES)
        .await
        .map_err(|error| match error {
            PinnedRequestError::TooLarge { .. } | PinnedRequestError::TooManyValues { .. } => {
                SearchGetError::TooLarge
            }
            error => SearchGetError::Transport(error.to_string()),
        })?;
    Ok((status, String::from_utf8_lossy(&body).into_owned()))
}

pub(super) async fn check_search_endpoint_from_probe(
    http: &Client,
    connection: &SearchConnection,
    engine: &str,
    documents_readable_with_credentials: Option<u64>,
) -> DataStorePostureFacts {
    let mut unknowable: Vec<String> = Vec::new();
    let mut facts = DataStorePostureFacts {
        read_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        read_from: "Network".to_string(),
        ..DataStorePostureFacts::default()
    };

    let who_am_i = if engine == "opensearch" {
        "/_plugins/_security/authinfo"
    } else {
        "/_security/_authenticate"
    };
    let auth_ans = search_get(
        http,
        &format!("{}{who_am_i}", connection.base_url),
        None,
        CONNECT_TIMEOUT,
    )
    .await;
    let access = match auth_ans {
        Ok((status, body)) => read_access_control(Some(status), &body),
        Err(_) => SearchAccessControl::Unknown,
    };

    match access {
        SearchAccessControl::CredentialsRequired => {
            facts.anonymous_read = Some(Some(false));
            facts.anonymous_write = Some(Some(false));
        }
        SearchAccessControl::Unknown => {
            facts.anonymous_read = Some(None);
            facts.anonymous_write = Some(None);
        }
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
                facts.anonymous_read = Some(if is_served {
                    Some(true)
                } else if is_refused {
                    Some(false)
                } else {
                    None
                });
                facts.anonymous_write = Some(if is_served { Some(true) } else { None });
            } else {
                let parsed = serde_json::from_str::<Value>(&body_text).ok();
                let total = if is_served {
                    read_total_hits(parsed.as_ref())
                } else {
                    None
                };
                facts.anonymous_read = Some(if is_refused {
                    Some(false)
                } else if total.is_some_and(|t| t > 0) {
                    Some(true)
                } else if total == Some(0) && documents_readable_with_credentials.unwrap_or(0) > 0 {
                    Some(false)
                } else {
                    None
                });
                facts.anonymous_write = Some(None);
                unknowable.push("anonymousWrite".to_string());
            }
        }
    }

    let anon_read = facts.anonymous_read.flatten();
    let anon_write = facts.anonymous_write.flatten();
    facts.public_read = Some(if anon_read == Some(false) {
        Some(false)
    } else {
        None
    });
    facts.public_write = Some(if anon_write == Some(false) {
        Some(false)
    } else {
        None
    });
    if facts.public_read == Some(None) && anon_read.is_some() {
        unknowable.push("publicRead".to_string());
    }
    if facts.public_write == Some(None) && anon_write.is_some() {
        unknowable.push("publicWrite".to_string());
    }

    facts.public_network_access = Some(None);
    unknowable.push("publicNetworkAccess".to_string());
    facts.open_to_all_addresses = Some(None);
    unknowable.push("openToAllAddresses".to_string());

    if !connection.is_https {
        facts.encryption_in_transit_enforced = Some(Some(false));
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
        facts.encryption_in_transit_enforced = Some(served.map(|s| !s));
        facts.minimum_tls_version = Some(None);
        unknowable.push("minimumTlsVersion".to_string());
    }

    facts.unknowable_facts = unknowable;
    facts
}

struct SearchScanAccumulator {
    fingerprints: FingerprintAccumulator,
    locations: Vec<LocationFindings>,
    plaintext_password_fields: Vec<String>,
    unplaced_fields: Vec<UnplacedField>,
    shadow_counts: ShadowCounts,
    sensitive_records: BTreeMap<String, u64>,
}

/// Default SSRF policy for probe-side search cluster sampling (matching Node's
/// `createProbeSearchTransport` in `SearchStoreHttp.ts`): allows public and RFC1918/RFC4193
/// private LAN clusters reachable from a customer's network while rejecting loopback,
/// link-local, cloud metadata, IPv6 transition/mapped forbidden targets, and forbidden hostnames.
pub fn probe_search_ssrf_policy() -> SsrfPolicy {
    SsrfPolicy::egress(false)
}

fn is_search_ip_allowed(ip: IpAddr, policy: &SsrfPolicy) -> bool {
    if policy.allowlist.iter().any(|entry| entry.matches_ip(ip)) {
        return true;
    }
    match classify_ip(ip) {
        AddressTier::Public => true,
        AddressTier::Private => policy.allow_private_networks,
        AddressTier::Forbidden => false,
    }
}

/// Validates a search cluster URL's host against `policy`, resolves DNS when needed, rejects any
/// disallowed or forbidden IP address, and returns deduplicated IPv4-first pinned addresses.
pub(super) async fn resolve_and_pin_search_host(
    url: &Url,
    policy: &SsrfPolicy,
) -> Result<Vec<IpAddr>, String> {
    let raw_host = url
        .host_str()
        .ok_or_else(|| "Search cluster URL has no host.".to_string())?;
    let bare = raw_host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.');
    if bare.is_empty() {
        return Err("Search cluster host is empty.".to_string());
    }

    let literal_candidate = bare.split('%').next().unwrap_or(bare);
    if let Ok(ip) = literal_candidate.parse::<IpAddr>() {
        if !is_search_ip_allowed(ip, policy) {
            return Err(format!(
                "Refused connection to disallowed search cluster address {bare} (SSRF policy)."
            ));
        }
        if literal_candidate == bare {
            return Ok(vec![ip]);
        }
    }

    if !policy
        .allowlist
        .iter()
        .any(|entry| entry.matches_host(bare))
    {
        match policy.tier_of_name(bare) {
            AddressTier::Forbidden => {
                return Err(format!(
                    "Refused connection to forbidden search cluster host {bare} (SSRF policy)."
                ));
            }
            AddressTier::Private if !policy.allow_private_networks => {
                return Err(format!(
                    "Refused connection to private search cluster host {bare} (SSRF policy)."
                ));
            }
            AddressTier::Private | AddressTier::Public => {}
        }
    }

    let port = url.port_or_known_default().unwrap_or(9200);
    let lookup = tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::lookup_host((bare, port)))
        .await
        .map_err(|_| format!("Timed out resolving search cluster host {bare}."))?
        .map_err(|err| format!("Could not resolve search cluster host {bare}: {err}"))?;

    let mut ipv4 = Vec::new();
    let mut ipv6 = Vec::new();
    let mut saw_any = false;
    for addr in lookup {
        saw_any = true;
        let ip = addr.ip();
        if !is_search_ip_allowed(ip, policy) {
            return Err(format!(
                "Refused connection to search cluster host {bare}: resolved to disallowed address {ip} (SSRF policy)."
            ));
        }
        if ip.is_ipv4() {
            if !ipv4.contains(&ip) {
                ipv4.push(ip);
            }
        } else if !ipv6.contains(&ip) {
            ipv6.push(ip);
        }
    }
    if !saw_any {
        return Err(format!(
            "Search cluster host {bare} resolved to no IP addresses."
        ));
    }
    ipv4.extend(ipv6);
    Ok(ipv4)
}

async fn build_search_http_client(
    connection: &SearchConnection,
    trusted_cas: &TrustedCas,
    policy: &SsrfPolicy,
    secrets: &[String],
) -> Result<Client, String> {
    let clean = |err: &str| sanitize_error_message(err, secrets);
    let parsed_url = Url::parse(&connection.base_url)
        .map_err(|e| format!("Could not read the connection: {}", clean(&e.to_string())))?;
    let pinned_ips = resolve_and_pin_search_host(&parsed_url, policy)
        .await
        .map_err(|e| format!("Could not connect to the cluster: {}", clean(&e)))?;

    let mut builder = match &connection.ca_certificate_pem {
        // Its own CA alone, as Node's client given one.
        Some(pem) => {
            Certificate::from_pem(pem.as_bytes())
                .map_err(|e| format!("Could not read the connection: {}", clean(&e.to_string())))?;
            trusting_only(Client::builder(), pem.as_bytes())
        }
        None => trusted_cas.trusted_by(Client::builder()),
    };
    if connection.danger_accept_invalid_certs {
        builder = builder.danger_accept_invalid_certs(true);
    }
    pinned_client(
        builder
            .redirect(reqwest::redirect::Policy::none())
            .timeout(STATEMENT_TIMEOUT),
        &parsed_url,
        pinned_ips,
    )
    .build()
    .map_err(|e| {
        format!(
            "Could not connect to the cluster: {}",
            clean(&e.to_string())
        )
    })
}

/// The index groups a scan reads, and those that it does not: closed ones, and those that there is
/// no room for.
fn select_eligible_search_groups(
    groups: Vec<IndexGroup>,
    exclusion_lines: &[String],
    max_tables: usize,
    warnings: &mut Vec<String>,
    is_complete: &mut bool,
) -> (Vec<IndexGroup>, Vec<IndexGroup>) {
    let mut chosen: Vec<IndexGroup> = groups
        .into_iter()
        .filter(|g| !is_search_group_excluded(g, exclusion_lines))
        .collect();
    chosen.sort_by_key(|group| (!group.is_open, group.documents == 0));
    let eligible_count = chosen.iter().filter(|group| group.is_open).count();
    let left_out = chosen.split_off(eligible_count.min(max_tables));

    if eligible_count > chosen.len() {
        *is_complete = false;
        push_warning(
            warnings,
            format!(
                "{} indices were not sampled: the scan reads at most {} indices.",
                eligible_count - chosen.len(),
                max_tables,
            ),
        );
    }
    (chosen, left_out)
}

async fn classify_search_group_sources(
    group: &IndexGroup,
    sources: &[JsonValue],
    exclusion_lines: &[String],
    options: &CompiledScanOptions,
    acc: &mut SearchScanAccumulator,
) {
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

    if sources.is_empty() {
        return;
    }
    if fields.is_empty() {
        acc.sensitive_records.insert(group.name.clone(), 0);
        return;
    }

    let recognitions = if options.model.is_some() {
        let owned_fields: Vec<(String, Vec<FieldValue>, bool)> = fields
            .iter()
            .map(|f| (f.path.to_string(), f.values.clone(), false))
            .collect();
        recognize_fields_probe_async(options.model.as_ref(), owned_fields).await
    } else {
        None
    };

    let scan_ctx = FieldsScan {
        scanner: &options.scanner,
        location_kind: DataStoreLocationKind::Field,
        recognitions: recognitions.as_ref().map(|r| r as &dyn ModelRecognitions),
        shadow_detectors: &options.shadow_detectors,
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
        if acc.plaintext_password_fields.len() < MAX_PLAINTEXT_PASSWORD_FIELDS {
            acc.plaintext_password_fields
                .push(format!("{prefix}{field}"));
        }
    }

    let total_docs = group.documents.max(sources.len() as u64) as f64;
    let records = (classified.sensitive_share * total_docs).round() as u64;
    acc.sensitive_records.insert(group.name.clone(), records);
}

/// Which limit of its own a scan of `total` index groups has reached, in words the store's page
/// knows.
fn limit_reached(
    options: &CompiledScanOptions,
    result: &ContentScanResult,
    total: usize,
) -> Option<String> {
    let (read, most) = (result.objects_read, options.limits.max_bytes_total);
    if Utc::now() >= options.deadline {
        Some(format!(
            "The scan reached its time limit after {read} of {total} indices."
        ))
    } else if result.bytes_read >= most {
        Some(format!(
            "The scan read its {most} bytes after {read} of {total} indices."
        ))
    } else {
        None
    }
}

pub(super) async fn sample_search_store_with_policy(
    kind: &str,
    connection_string: &str,
    options: &CompiledScanOptions,
    trusted_cas: &TrustedCas,
    policy: &SsrfPolicy,
) -> Result<ContentScanResult, String> {
    let secrets = search_connection_secrets(connection_string);
    let clean = |err: &str| sanitize_error_message(err, &secrets);
    let mut result = ContentScanResult::before_reading(options);
    let mut warnings: Vec<String> = Vec::new();
    let mut acc = SearchScanAccumulator {
        fingerprints: FingerprintAccumulator::new(&options.fingerprint_key),
        locations: Vec::new(),
        plaintext_password_fields: Vec::new(),
        unplaced_fields: Vec::new(),
        shadow_counts: BTreeMap::new(),
        sensitive_records: BTreeMap::new(),
    };
    let mut is_complete = true;

    if Utc::now() >= options.deadline {
        result.warnings =
            vec!["The scan reached its time limit before it could connect.".to_string()];
        result.is_complete = false;
        return Ok(result);
    }

    let connection = read_search_connection(connection_string)
        .map_err(|err| format!("Could not read the connection: {}", clean(&err)))?;
    let http = build_search_http_client(&connection, trusted_cas, policy, &secrets).await?;

    // 1-2. Connect to cluster root and list indices & data streams.
    let (engine, groups) = connect_and_list_search_groups(
        &http,
        &connection,
        kind,
        options.deadline,
        &secrets,
        &mut warnings,
        &mut is_complete,
    )
    .await?;

    let readable_docs: u64 = groups.iter().map(|g| g.documents).sum();

    // 3. Unauthenticated exposure check (`SearchEndpointCheck`).
    result.posture = Some(
        check_search_endpoint_from_probe(
            &http,
            &connection,
            engine,
            is_complete.then_some(readable_docs),
        )
        .await,
    );

    if groups.is_empty() && !is_complete {
        result.warnings = warnings;
        result.is_complete = false;
        return Ok(result);
    }
    let is_all_listed = is_complete;
    let listed: HashSet<String> = groups.iter().map(|group| group.name.clone()).collect();

    // 4. Filter exclusions and pick up to `max_tables` index groups (non-empty first).
    let exclusion_lines: Vec<String> = options
        .exclusions
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let (chosen, left_out) = select_eligible_search_groups(
        groups,
        &exclusion_lines,
        options.limits.max_tables,
        &mut warnings,
        &mut is_complete,
    );
    let mut is_unread = vec![true; chosen.len()];
    let mut turns = ScanTurns::new(
        chosen.iter().map(|group| group.name.clone()).collect(),
        options.model.as_ref(),
        options.places.clone(),
    );

    let mut consecutive_failures = 0usize;
    let mut is_cut = false;

    while let Some(turn) = turns.next_turn() {
        let group = &chosen[turn];
        if let Some(why) = limit_reached(options, &result, chosen.len()) {
            is_complete = false;
            push_warning(&mut warnings, why);
            break;
        }
        if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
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
            consecutive_failures = 0;
            is_unread[turn] = false;
            acc.sensitive_records.insert(group.name.clone(), 0);
            continue;
        }

        let mapped =
            match read_search_group_mapping(&http, &connection, group, options.deadline).await {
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
        let wanted = options
            .limits
            .max_rows_per_table
            .min(MAX_DOCUMENTS_PER_INDEX)
            .min(MAX_CELLS_PER_TABLE / width)
            .max(1);

        let page_read = fetch_search_group_documents(
            &http,
            &connection,
            SearchGroupReadRequest {
                group,
                wanted,
                sort_field: sort_field.as_deref(),
                excluded_fields: &mapped.left_out,
                options,
            },
            &mut result.bytes_read,
        )
        .await;
        if page_read.truncated_by_budget {
            is_cut = true;
            if page_read.sources.is_empty() {
                // Nothing of it was read: the next scan goes on with it.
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
        result.objects_read += 1;
        result.rows_read += sources.len() as u64;
        if result.read_log.len() < MAX_READ_LOG_ENTRIES {
            result.read_log.push(if group.target == group.name {
                group.name.clone()
            } else {
                format!("{} ({})", group.name, group.target)
            });
        }

        classify_search_group_sources(group, &sources, &exclusion_lines, options, &mut acc).await;
    }
    if is_cut {
        // Of the last index too, a part may be all that the scan had room for.
        is_complete = false;
        if let Some(why) = limit_reached(options, &result, chosen.len()) {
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
        &options.password_fields,
        is_unread,
    );
    for warning in get_model_warnings(options.model.as_ref(), CONTENT_STORE_KEY) {
        push_warning(&mut warnings, warning);
    }
    result.next_state = next_state_at(&turns.places());

    result.locations = acc.locations;
    result.fingerprints = acc.fingerprints.fingerprints();
    result.plaintext_password_fields = acc.plaintext_password_fields;
    result.warnings = warnings;
    result.is_complete = is_complete;
    result.sensitive_records = acc.sensitive_records;
    result.estimated_records =
        (result.objects_read > 0).then(|| result.sensitive_records.values().sum());
    result.unplaced_fields = acc.unplaced_fields;
    if !options.shadow_detectors.is_empty() {
        result.shadow_counts = Some(acc.shadow_counts);
    }

    Ok(result)
}

fn search_bounded_timeout(deadline: DateTime<Utc>, preferred: Duration) -> Duration {
    let left_ms = (deadline - Utc::now()).num_milliseconds().max(1_000) as u64;
    preferred
        .min(Duration::from_millis(left_ms))
        .max(Duration::from_secs(1))
}

/// Which engine the cluster is, and its index groups. The scan `is_complete` no more when it did not
/// list all of them.
async fn connect_and_list_search_groups(
    http: &Client,
    connection: &SearchConnection,
    kind: &str,
    deadline: DateTime<Utc>,
    secrets: &[String],
    warnings: &mut Vec<String>,
    is_complete: &mut bool,
) -> Result<(&'static str, Vec<IndexGroup>), String> {
    let clean = |err: &str| sanitize_error_message(err, secrets);
    let root_body = match search_get(
        http,
        &format!("{}/", connection.base_url),
        connection.authorization.as_deref(),
        search_bounded_timeout(deadline, CONNECT_TIMEOUT),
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

    let engine = read_search_engine(root_body.as_ref(), kind);

    let groups = match search_get(
        http,
        &format!(
            "{}/_cat/indices?format=json&h=index,status,docs.count,creation.date&expand_wildcards=all&s=index",
            connection.base_url
        ),
        connection.authorization.as_deref(),
        search_bounded_timeout(deadline, STATEMENT_TIMEOUT),
    )
    .await
    {
        Ok((code, body)) if (200..300).contains(&code) => {
            let parsed = serde_json::from_str::<Value>(&body).ok();
            let mut indices = read_listed_indices(parsed.as_ref());
            indices.truncate(MAX_LISTED_TABLES);
            let data_streams = match search_get(
                http,
                &format!("{}/_data_stream", connection.base_url),
                connection.authorization.as_deref(),
                search_bounded_timeout(deadline, STATEMENT_TIMEOUT),
            )
            .await
            {
                Ok((s_code, s_body)) if (200..300).contains(&s_code) => {
                    let s_parsed = serde_json::from_str::<Value>(&s_body).ok();
                    read_data_streams(s_parsed.as_ref())
                }
                // One that knows no data streams, or shows none to this user.
                Ok((s_code, _)) if s_code < 500 && s_code != 429 => Vec::new(),
                failed => {
                    *is_complete = false;
                    let why = match failed {
                        Ok((s_code, s_body)) => format_search_http_error(s_code, &s_body),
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
        Err(SearchGetError::Timeout(e)) | Err(SearchGetError::Transport(e)) => {
            *is_complete = false;
            push_warning(warnings, format!("Could not list the indices: {}", clean(&e)));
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
        search_bounded_timeout(deadline, STATEMENT_TIMEOUT),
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

struct SearchGroupReadRequest<'a> {
    group: &'a IndexGroup,
    wanted: usize,
    sort_field: Option<&'a str>,
    excluded_fields: &'a [String],
    options: &'a CompiledScanOptions,
}

async fn fetch_search_group_documents(
    http: &Client,
    connection: &SearchConnection,
    request: SearchGroupReadRequest<'_>,
    bytes_read: &mut u64,
) -> SearchGroupPageRead {
    let SearchGroupReadRequest {
        group,
        wanted,
        sort_field,
        excluded_fields,
        options,
    } = request;
    let mut sources: Vec<JsonValue> = Vec::new();
    let mut page_size = SEARCH_PAGE_SIZE.min(wanted).max(1);
    let mut read_error: Option<String> = None;
    let mut truncated_by_budget = false;
    let room = TextRoom::of_megabytes(MAX_VALUES_MB);
    let mut is_out_of_room = false;

    while sources.len() < wanted {
        if Utc::now() >= options.deadline || *bytes_read >= options.limits.max_bytes_total {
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
        let page = search_get(
            http,
            &format!("{}{path}", connection.base_url),
            connection.authorization.as_deref(),
            search_bounded_timeout(options.deadline, STATEMENT_TIMEOUT),
        )
        .await;

        match page {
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
                    excluded_fields,
                );
                match search_get(
                    http,
                    &format!("{}{fallback_path}", connection.base_url),
                    connection.authorization.as_deref(),
                    search_bounded_timeout(options.deadline, STATEMENT_TIMEOUT),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_search_http_error_filters_html_and_raw_json() {
        assert_eq!(
            format_search_http_error(403, r#"{"error":"forbidden"}"#),
            "HTTP 403: forbidden"
        );
        assert_eq!(
            format_search_http_error(
                400,
                r#"{"error":{"type":"parsing_exception","reason":"bad query"}}"#
            ),
            "HTTP 400: parsing_exception: bad query"
        );
        assert_eq!(
            format_search_http_error(500, "plain failure"),
            "HTTP 500: plain failure"
        );
        assert_eq!(
            format_search_http_error(502, "<!DOCTYPE html><html><body>502</body></html>"),
            "HTTP 502"
        );
        assert_eq!(
            format_search_http_error(500, r#"{"status":500}"#),
            "HTTP 500"
        );
        assert_eq!(format_search_http_error(502, ""), "HTTP 502");
    }
}
