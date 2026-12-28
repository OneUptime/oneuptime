//! Index listing, pattern grouping, mapping rules, search path encoding, and response helpers
//! for Elasticsearch and OpenSearch clusters (`SearchStoreSampler.ts`).

use ou_data_classifier::field_collector::is_left_out;
use ou_data_classifier::index_mapping::MappingRules;
use ou_data_classifier::js::JsString;
use ou_data_classifier::json::JsonValue;
use ou_data_classifier::path_pattern::to_path_pattern;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use url::Url;

/// Separator between an index pattern and a field path in finding locations.
pub(super) const LOCATION_SEPARATOR: &str = " \u{203a} ";
/// Server-side timeout parameter sent in `_search` query strings (`SEARCH_TIMEOUT_IN_SECONDS`).
pub(super) const SEARCH_TIMEOUT_IN_SECONDS: u64 = 25;
/// Maximum search request URL length before dropping `_source_excludes` (`MAX_SEARCH_URL_LENGTH`).
pub(super) const MAX_SEARCH_URL_LENGTH: usize = 3_500;

/// ECMAScript `encodeURIComponent` unescaped set (`A-Z a-z 0-9 - _ . ! ~ * ' ( )`).
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

const SKIPPED_SEARCH_TYPES: [&str; 18] = [
    "binary",
    "boolean",
    "geo_point",
    "geo_shape",
    "point",
    "shape",
    "dense_vector",
    "sparse_vector",
    "knn_vector",
    "rank_feature",
    "rank_features",
    "histogram",
    "aggregate_metric_double",
    "alias",
    "join",
    "percolator",
    "completion",
    "token_count",
];

const EXCLUDED_FROM_SOURCE_TYPES: [&str; 4] =
    ["binary", "dense_vector", "sparse_vector", "knn_vector"];

pub(super) const MAPPING_RULES: MappingRules<'static> = MappingRules {
    skipped: &SKIPPED_SEARCH_TYPES,
    left_out: &EXCLUDED_FROM_SOURCE_TYPES,
    longest_address: MAX_SEARCH_URL_LENGTH,
};

#[derive(Debug, Clone)]
pub(super) struct ListedIndex {
    pub(super) name: String,
    pub(super) is_open: bool,
    pub(super) documents: u64,
    pub(super) created_at: u64,
}

#[derive(Debug, Clone)]
pub(super) struct ListedDataStream {
    pub(super) name: String,
    pub(super) indices: Vec<String>,
    pub(super) timestamp_field: String,
}

#[derive(Debug, Clone)]
pub(super) struct IndexGroup {
    pub(super) name: String,
    pub(super) target: String,
    pub(super) mapping_index: String,
    pub(super) documents: u64,
    pub(super) timestamp_field: Option<String>,
    /// Whether any of its indices is open: a closed one keeps its documents, but shows them to
    /// nobody.
    pub(super) is_open: bool,
}

/// Converts a concrete index name into a normalized index pattern (`toIndexPattern`), collapsing
/// dates, numbers, and star runs so daily indices report under one stable pattern name.
pub(super) fn to_index_pattern(index: &str) -> String {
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

/// Non-backtracking case-insensitive glob matcher (`matchesGlob` in `SearchStoreSampler.ts`).
pub(super) fn matches_glob(name: &str, glob: &str) -> bool {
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

pub(super) fn read_listed_indices(body: Option<&Value>) -> Vec<ListedIndex> {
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

pub(super) fn read_data_streams(body: Option<&Value>) -> Vec<ListedDataStream> {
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
        patterns
            .entry(to_index_pattern(&index.name))
            .or_default()
            .push(index);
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

pub(super) fn is_search_group_excluded(group: &IndexGroup, exclusion_lines: &[String]) -> bool {
    let names = [
        group.name.as_str(),
        group.target.as_str(),
        group.mapping_index.as_str(),
    ];
    exclusion_lines
        .iter()
        .any(|glob| names.iter().any(|name| matches_glob(name, glob)))
}

pub(super) fn is_search_field_excluded(
    group: &IndexGroup,
    field_path: &str,
    exclusion_lines: &[String],
) -> bool {
    let names = [&group.name, &group.target, &group.mapping_index].map(|name| name.to_lowercase());
    exclusion_lines.iter().any(|line| {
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
        .map(|part| utf8_percent_encode(part, URI_COMPONENT).to_string())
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

pub(super) fn read_hit_sources(body: Option<&Value>) -> Vec<JsonValue> {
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

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    use ou_data_classifier::index_mapping::MappedFields;
    use serde_json::json;
    #[cfg(target_os = "linux")]
    use serde_json::Map;

    #[test]
    fn patterns_globs_indices_mappings_and_errors() {
        // to_index_pattern & collapse_star_runs
        assert_eq!(to_index_pattern("logs-2026.01.02"), "logs-*");
        assert_eq!(to_index_pattern("logstash-2026.11.27"), "logstash-*");
        assert_eq!(to_index_pattern("orders"), "orders");
        assert_eq!(to_index_pattern("events-1-2026-01-01-3"), "events-*");
        assert_eq!(to_index_pattern("orders_v2_2026_03"), "orders_v*");
        assert_eq!(collapse_star_runs("a1-*_2-**"), "a*_**");
        assert_eq!(collapse_star_runs("a-1.*-2"), "a-*-2");
        assert_eq!(collapse_star_runs("a**b"), "a*b");

        // matches_glob
        assert!(matches_glob("Users-Prod", "users-prod"));
        assert!(!matches_glob("Users-Prod", "other"));
        assert!(matches_glob("app-logs-2026-01", "app-*-2026-*"));
        assert!(!matches_glob("app-logs", "app-*-2026-*"));
        assert!(!matches_glob("ab", "abc*def"));
        assert!(!matches_glob("abc-zzz-def", "abc*mid*def"));
        assert!(!matches_glob("abc-def-mid", "abc*mid*def"));

        // is_backing_index
        assert!(is_backing_index(".ds-logs-app-2026.01.01-000001"));
        assert!(!is_backing_index("logs-app-000001"));
        assert!(!is_backing_index(".ds-123"));
        assert!(!is_backing_index(".ds-logs-abcdef"));

        // read_listed_indices
        let listed = read_listed_indices(Some(&json!([
            {"index": "orders-2026.01", "status": "open", "docs.count": "120", "creation.date": "1700000000"},
            {"index": "orders-2026.02", "status": "open", "docs.count": 50, "creation.date": 1700005000},
            {"index": "closed-idx", "status": "close", "docs.count": null, "creation.date": null},
            {"index": "", "status": "open"},
            "not-an-object"
        ])));
        assert_eq!(listed.len(), 3);
        assert_eq!(listed[0].documents, 120);
        assert_eq!(listed[1].documents, 50);
        assert!(!listed[2].is_open);

        // read_data_streams & group_indices
        let streams = read_data_streams(Some(&json!({
            "data_streams": [
                {
                    "name": ".internal-stream",
                    "indices": [{"index_name": ".ds-internal-000001"}]
                },
                {
                    "name": "empty-stream",
                    "indices": [{"index_name": "missing-backing"}]
                },
                {
                    "name": "app-events",
                    "indices": [
                        {"index_name": ".ds-app-events-000001"},
                        {"index_name": ".ds-app-events-000002"}
                    ],
                    "timestamp_field": {"name": "event_time"}
                },
                {"name": ""}
            ]
        })));
        assert_eq!(streams.len(), 3);
        let all_indices = vec![
            ListedIndex {
                name: ".ds-internal-000001".to_string(),
                is_open: true,
                documents: 10,
                created_at: 100,
            },
            ListedIndex {
                name: ".ds-app-events-000001".to_string(),
                is_open: true,
                documents: 10,
                created_at: 100,
            },
            ListedIndex {
                name: ".ds-app-events-000002".to_string(),
                is_open: true,
                documents: 25,
                created_at: 200,
            },
            ListedIndex {
                name: ".kibana".to_string(),
                is_open: true,
                documents: 5,
                created_at: 300,
            },
            ListedIndex {
                name: ".ds-orphan-000001".to_string(),
                is_open: true,
                documents: 5,
                created_at: 300,
            },
            ListedIndex {
                name: "orders-2026.01".to_string(),
                is_open: true,
                documents: 120,
                created_at: 100,
            },
            ListedIndex {
                name: "orders-2026.02".to_string(),
                is_open: true,
                documents: 0,
                created_at: 200,
            },
            ListedIndex {
                name: "closed-idx".to_string(),
                is_open: false,
                documents: 10,
                created_at: 100,
            },
        ];
        let mut groups = group_indices(&all_indices, &streams);
        let closed = groups.remove(1);
        assert!(!closed.is_open);
        assert_eq!((closed.name.as_str(), closed.documents), ("closed-idx", 0));
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].name, "app-events");
        assert_eq!(groups[0].mapping_index, ".ds-app-events-000002");
        assert_eq!(groups[0].documents, 35);
        assert_eq!(groups[0].timestamp_field.as_deref(), Some("event_time"));
        assert_eq!(groups[1].name, "orders-*");
        assert_eq!(groups[1].target, "orders-2026.01");

        // build_search_path: normal, with excludes, and over MAX_SEARCH_URL_LENGTH
        let p1 = build_search_path("idx,idx2", 10, 50, Some("@timestamp"), &["vec".to_string()]);
        assert!(p1.contains("_source_excludes=vec"));
        assert!(p1.contains("sort=%40timestamp%3Adesc"));
        let huge_excludes: Vec<String> = (0..400).map(|i| format!("field_{i:04}")).collect();
        let p2 = build_search_path("idx", 0, 10, None, &huge_excludes);
        assert!(!p2.contains("_source_excludes="));
        assert!(p2.contains("sort=_doc"));

        // serde_to_classifier_json & read_hit_sources
        let hits = read_hit_sources(Some(&json!({
            "hits": {
                "hits": [
                    {"_source": {"n": null, "b": true, "num": 42, "s": "hi", "arr": [1, "a"], "obj": {"k": "v"}}},
                    {"_id": "no-source"},
                    "skip"
                ]
            }
        })));
        assert_eq!(hits.len(), 2);

        // read_search_engine
        assert_eq!(
            read_search_engine(
                Some(&json!({"version": {"distribution": "opensearch"}})),
                "Elasticsearch"
            ),
            "opensearch"
        );
        assert_eq!(
            read_search_engine(
                Some(&json!({"version": {"distribution": "elasticsearch"}})),
                "OpenSearch"
            ),
            "elasticsearch"
        );
        assert_eq!(
            read_search_engine(Some(&json!({"version": {"number": "8.14"}})), "OpenSearch"),
            "elasticsearch"
        );
        assert_eq!(read_search_engine(None, "OpenSearch"), "opensearch");
        assert_eq!(read_search_engine(None, "Elasticsearch"), "elasticsearch");

        // plaintext_url_of
        assert_eq!(
            plaintext_url_of("https://search.example.com:9200/"),
            Some("http://search.example.com:9200".to_string())
        );
        assert_eq!(
            plaintext_url_of("https://search.example.com"),
            Some("http://search.example.com:443".to_string())
        );
        assert_eq!(plaintext_url_of("not a url"), None);

        // format_search_http_error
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
        assert_eq!(format_search_http_error(502, ""), "HTTP 502");
        assert_eq!(
            format_search_http_error(502, "<!DOCTYPE html><html><body>502</body></html>"),
            "HTTP 502"
        );
        assert_eq!(
            format_search_http_error(500, r#"{"status":500}"#),
            "HTTP 500"
        );

        // field & group exclusions
        let grp = IndexGroup {
            name: "orders-*".to_string(),
            target: "orders-2026".to_string(),
            mapping_index: "orders-2026".to_string(),
            documents: 10,
            timestamp_field: None,
            is_open: true,
        };
        assert!(is_search_group_excluded(&grp, &["orders-*".to_string()]));
        assert!(!is_search_group_excluded(&grp, &["users-*".to_string()]));
        assert!(is_search_field_excluded(
            &grp,
            "items[].secret_note",
            &["orders-*.items.secret_note".to_string()]
        ));
        assert!(is_search_field_excluded(
            &grp,
            "user.email",
            &["orders-2026 › user.email".to_string()]
        ));
        let left_out = |path, line: &str| is_search_field_excluded(&grp, path, &[line.to_string()]);
        assert!(left_out(
            "items[].secret_note",
            "orders-* › items[].secret_note"
        ));
        assert!(left_out("user.email", "orders-*.user"));
        assert!(!left_out("user.email", "orders-*.use"));
        assert!(!left_out("user.email", "orders-*"));
    }

    /// A scan keeps no names of an index's fields but those it asks the cluster to leave out.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_fields_of_an_index_are_counted_and_not_kept() -> std::io::Result<()> {
        let fields: Map<String, Value> = (0..20_000)
            .map(|index| (index.to_string(), json!({ "type": "binary" })))
            .collect();
        let long = "n".repeat(100_000);
        let mapping = json!({ "orders": { "mappings": { "properties": {
            "@timestamp": { "type": "date" },
            "id": { "type": "keyword" },
            long: { "properties": fields },
        } } } });
        let before = ou_testkit::most_memory_kb()?;
        let mapped = MappedFields::read(&mapping, MAPPING_RULES);
        let expected = MappedFields {
            readable: 2,
            has_timestamp: true,
            left_out: Vec::new(),
        };
        assert_eq!(mapped, expected);
        let took = ou_testkit::most_memory_kb()? - before;
        assert!(took < 10_000, "{took} kB");
        Ok(())
    }
}
