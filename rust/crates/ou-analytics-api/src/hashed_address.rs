//! Searches for IP addresses that a scrub rule hashed (`HashedAddressSearch.ts`, #14250 & #14251).
//!
//! When a project has an IP Address Hash scrub rule (`LogScrubRule` or `TraceScrubRule`
//! with `patternType = 'ipAddress'` and `scrubAction = 'hash'`), searches on scrubbed
//! fields automatically match both the literal address and the project's keyed
//! `[HASHED:<16 hex>]` token, and `/telemetry/{logs,traces,exceptions}/hashed-address-search`
//! reports which addresses in the user's search texts are also matched by token.
//!
//! Which addresses a text holds, and the token of each, is what the scrub rules themselves say
//! (`ou_telemetry`): a search finds whatever ingest hashed.

use ou_db_ch::MAX_WILDCARD_PATTERNS;
use ou_telemetry::scrub_built_in_patterns::BuiltInFinder;
use ou_telemetry::{canonicalize_ip, scrub_hash_token};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

/// Signal families that support hashed-address search (`HashedAddressSignal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HashedAddressSignal {
    /// Logs (`LogItemV3`: `body`, `attributes`).
    Logs,
    /// Traces (`SpanItemV3`: `name`, `statusMessage`, `attributes`).
    Traces,
    /// Exceptions (`ExceptionItemV3`: `message`, `stackTrace`, `attributes`).
    Exceptions,
}

impl HashedAddressSignal {
    /// Text columns scrubbed by IP Address Hash rules for this signal.
    pub const fn text_columns(self) -> &'static [&'static str] {
        match self {
            Self::Logs => &["body"],
            Self::Traces => &["name", "statusMessage"],
            Self::Exceptions => &["message", "stackTrace"],
        }
    }

    /// Map columns scrubbed by IP Address Hash rules for this signal.
    pub const fn map_columns(self) -> &'static [&'static str] {
        &["attributes"]
    }

    /// Signal corresponding to a ClickHouse analytics table name, if any.
    pub fn from_table_name(table_name: &str) -> Option<Self> {
        match table_name {
            "LogItemV3" => Some(Self::Logs),
            "SpanItemV3" => Some(Self::Traces),
            "ExceptionItemV3" => Some(Self::Exceptions),
            _ => None,
        }
    }
}

/// Maximum number of texts accepted by `/telemetry/*/hashed-address-search`.
pub const MAX_HASHED_ADDRESS_SEARCH_TEXTS: usize = 100;
/// Maximum length of one such text, in UTF-16 units, as the Dashboard counts it.
pub const MAX_HASHED_ADDRESS_SEARCH_TEXT_LENGTH: usize = 2000;

/// The token an IP Address Hash rule leaves in place of `address`, however it is written
/// (`ScrubHashToken.ofIpAddress`).
pub fn scrub_hash_token_of_ip(encryption_secret: &str, project_id: &str, address: &str) -> String {
    scrub_hash_token(encryption_secret, project_id, &canonicalize_ip(address))
}

/// Where `text` holds addresses an IP Address rule hides, as byte ranges, left to right: the
/// rule's own answer (`ScrubIpAddress.findRanges`).
fn scrubbed_addresses(text: &str) -> Vec<(usize, usize)> {
    BuiltInFinder::IpAddress.find(text, false)
}

/// Replaces every scrubbed IP address in `text` with its project-keyed `[HASHED:<16 hex>]`
/// token, returning `None` when `text` contains no scrubbed IP address.
pub fn hashed_form_of(encryption_secret: &str, project_id: &str, text: &str) -> Option<String> {
    let ranges = scrubbed_addresses(text);
    if ranges.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(text.len() + ranges.len() * 16);
    let mut at = 0;
    for (start, end) in ranges {
        out.push_str(&text[at..start]);
        out.push_str(&scrub_hash_token_of_ip(
            encryption_secret,
            project_id,
            &text[start..end],
        ));
        at = end;
    }
    out.push_str(&text[at..]);
    Some(out)
}

/// Extracts all distinct scrubbed IP addresses in `texts` (deduplicated by canonical token)
/// preserving the first written form (`HashedAddressSearch.getAddressesMatchedByToken`).
pub fn extract_matched_addresses(
    encryption_secret: &str,
    project_id: &str,
    texts: &[String],
) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut addresses: Vec<String> = Vec::new();
    for text in texts {
        for (start, end) in scrubbed_addresses(text) {
            let addr = &text[start..end];
            let token = scrub_hash_token_of_ip(encryption_secret, project_id, addr);
            if seen.insert(token) {
                addresses.push(addr.to_string());
            }
        }
    }
    addresses
}

/// Returns `true` when `texts` contains at least one scrubbed IP address.
pub fn holds_any_scrubbed_address(texts: &[String]) -> bool {
    texts.iter().any(|t| !scrubbed_addresses(t).is_empty())
}

/// Whether `project_id` has an IP Address scrub rule that hashes what `signal` holds: one that is
/// switched off counts, for the records it hashed keep their tokens.
pub async fn hashes_addresses(
    pool: &PgPool,
    project_id: Uuid,
    signal: HashedAddressSignal,
) -> Result<bool, sqlx::Error> {
    let tables: &[&str] = match signal {
        HashedAddressSignal::Logs => &["LogScrubRule"],
        HashedAddressSignal::Traces => &["TraceScrubRule"],
        HashedAddressSignal::Exceptions => &["LogScrubRule", "TraceScrubRule"],
    };
    for table in tables {
        let statement = format!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "{table}"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                     AND "patternType" = 'ipAddress' AND "scrubAction" = 'hash')"#
        );
        let has_rule: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(statement))
            .bind(project_id)
            .fetch_one(pool)
            .await?;
        if has_rule {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The same for a search, which finds what it found before when the rules cannot be read
/// (`HashedAddressSearch.isHashingAddresses`).
pub async fn project_is_hashing_addresses(
    pg_pool: Option<&PgPool>,
    project_id: &str,
    signal: HashedAddressSignal,
) -> bool {
    let (Some(pool), Ok(id)) = (pg_pool, Uuid::parse_str(project_id.trim())) else {
        return false;
    };
    let is_hashing = hashes_addresses(pool, id, signal).await;
    is_hashing.unwrap_or_else(|error| {
        tracing::debug!(
            %error,
            project_id,
            "HashedAddressSearch: could not read scrub rules"
        );
        false
    })
}

/// Extracts all candidate search texts from a query map on the signal's scrubbed fields
/// (`getHashedAddressSearchTexts`).
pub fn get_query_search_texts(
    query: &Map<String, Value>,
    signal: HashedAddressSignal,
) -> Vec<String> {
    let mut texts = Vec::new();
    for &col in signal.text_columns() {
        if let Some(v) = query.get(col) {
            collect_texts_from_value(v, &mut texts);
        }
    }
    for &col in signal.map_columns() {
        if let Some(map) = query.get(col).and_then(Value::as_object) {
            if map.get("_type").is_none() {
                for v in map.values() {
                    collect_texts_from_value(v, &mut texts);
                }
            }
        }
    }
    texts
}

fn collect_texts_from_value(val: &Value, out: &mut Vec<String>) {
    match val {
        Value::String(s) if !s.is_empty() => out.push(s.clone()),
        Value::Array(arr) => {
            for item in arr {
                collect_texts_from_value(item, out);
            }
        }
        Value::Object(obj) if obj.get("_type").and_then(Value::as_str).is_some() => {
            if let Some(inner) = obj.get("value") {
                collect_texts_from_value(inner, out);
            }
        }
        _ => {}
    }
}

/// Escapes `*` and `?` in literal text for a `Wildcard`/`NotWildcard` glob.
fn escape_wildcards(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '\\' | '*' | '?') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn with_hashed_string_forms(
    values: &[Value],
    encryption_secret: &str,
    project_id: &str,
) -> Option<Vec<Value>> {
    let mut bound: Vec<Value> = values.to_vec();
    let mut seen: HashSet<String> = values
        .iter()
        .filter_map(|v| v.as_str().map(ToString::to_string))
        .collect();
    let mut changed = false;
    for v in values {
        let Some(s) = v.as_str() else {
            continue;
        };
        if let Some(hashed) = hashed_form_of(encryption_secret, project_id, s) {
            if seen.insert(hashed.clone()) {
                bound.push(Value::String(hashed));
                changed = true;
            }
        }
    }
    changed.then_some(bound)
}

/// Binds one wire query filter value so it matches both the literal value and its
/// hashed-address token (`HashedAddressSearch.bindQueryValue`).
pub fn bind_query_value(value: &Value, encryption_secret: &str, project_id: &str) -> Value {
    match value {
        Value::String(s) => match hashed_form_of(encryption_secret, project_id, s) {
            Some(hashed) => json!({ "_type": "Includes", "value": [s, hashed] }),
            None => value.clone(),
        },
        Value::Array(arr) => {
            if arr.is_empty()
                || !arr.iter().all(|entry| {
                    entry
                        .as_object()
                        .and_then(|o| o.get("_type"))
                        .and_then(Value::as_str)
                        .is_some()
                })
            {
                return value.clone();
            }
            let bound: Vec<Value> = arr
                .iter()
                .map(|entry| bind_query_value(entry, encryption_secret, project_id))
                .collect();
            Value::Array(bound)
        }
        Value::Object(obj) => {
            let Some(op_type) = obj.get("_type").and_then(Value::as_str) else {
                return value.clone();
            };
            let raw = obj.get("value").unwrap_or(&Value::Null);
            match op_type {
                "EqualTo" => {
                    let Some(s) = raw.as_str() else {
                        return value.clone();
                    };
                    match hashed_form_of(encryption_secret, project_id, s) {
                        Some(hashed) => json!({ "_type": "Includes", "value": [s, hashed] }),
                        None => value.clone(),
                    }
                }
                "NotEqual" => {
                    let Some(s) = raw.as_str() else {
                        return value.clone();
                    };
                    match hashed_form_of(encryption_secret, project_id, s) {
                        Some(hashed) => json!({ "_type": "IncludesNone", "value": [s, hashed] }),
                        None => value.clone(),
                    }
                }
                "Includes" | "IncludesNone" => {
                    let Some(arr) = raw.as_array() else {
                        return value.clone();
                    };
                    match with_hashed_string_forms(arr, encryption_secret, project_id) {
                        Some(bound) => json!({ "_type": op_type, "value": bound }),
                        None => value.clone(),
                    }
                }
                "Search" | "NotContains" | "StartsWith" | "EndsWith" => {
                    let Some(s) = raw.as_str() else {
                        return value.clone();
                    };
                    let Some(hashed) = hashed_form_of(encryption_secret, project_id, s) else {
                        return value.clone();
                    };
                    let to_glob = |lit: &str| match op_type {
                        "StartsWith" => format!("{}*", escape_wildcards(lit)),
                        "EndsWith" => format!("*{}", escape_wildcards(lit)),
                        _ => format!("*{}*", escape_wildcards(lit)),
                    };
                    let globs = vec![to_glob(s), to_glob(&hashed)];
                    let target_op = if op_type == "NotContains" {
                        "NotWildcard"
                    } else {
                        "Wildcard"
                    };
                    json!({ "_type": target_op, "value": globs })
                }
                "Wildcard" | "NotWildcard" => {
                    let globs: Vec<Value> = match raw {
                        Value::String(s) => vec![Value::String(s.clone())],
                        Value::Array(arr) => arr.clone(),
                        _ => return value.clone(),
                    };
                    match with_hashed_string_forms(&globs, encryption_secret, project_id) {
                        Some(bound) if bound.len() <= MAX_WILDCARD_PATTERNS => {
                            json!({ "_type": op_type, "value": bound })
                        }
                        _ => value.clone(),
                    }
                }
                _ => value.clone(),
            }
        }
        _ => value.clone(),
    }
}

/// Rewrites `query` in place so IP address searches on scrubbed columns of `signal`
/// also match the project's keyed `[HASHED:<16 hex>]` tokens (`HashedAddressSearch.bindQuery`).
pub async fn bind_query_for_hashed_addresses(
    query: &mut Map<String, Value>,
    pg_pool: Option<&PgPool>,
    encryption_secret: &str,
    project_id: Option<&str>,
    is_multi_tenant: bool,
    signal: HashedAddressSignal,
) {
    if is_multi_tenant {
        return;
    }
    let Some(pid) = project_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let texts = get_query_search_texts(query, signal);
    if !holds_any_scrubbed_address(&texts) {
        return;
    }
    if !project_is_hashing_addresses(pg_pool, pid, signal).await {
        return;
    }
    bind_query_with_secret(query, encryption_secret, pid, signal);
}

/// Pure query-binding step when hashing is known to be active for `(encryption_secret, project_id)`.
pub fn bind_query_with_secret(
    query: &mut Map<String, Value>,
    encryption_secret: &str,
    project_id: &str,
    signal: HashedAddressSignal,
) {
    for &col in signal.text_columns() {
        if let Some(existing) = query.get(col).cloned() {
            let bound = bind_query_value(&existing, encryption_secret, project_id);
            query.insert(col.to_string(), bound);
        }
    }
    for &col in signal.map_columns() {
        if let Some(map_obj) = query.get_mut(col).and_then(Value::as_object_mut) {
            if map_obj.get("_type").is_none() {
                let keys: Vec<String> = map_obj.keys().cloned().collect();
                for k in keys {
                    if let Some(existing) = map_obj.get(&k).cloned() {
                        let bound = bind_query_value(&existing, encryption_secret, project_id);
                        map_obj.insert(k, bound);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashed_addresses_and_query_binding_cover_all_branches() {
        assert_eq!(
            HashedAddressSignal::from_table_name("LogItemV3"),
            Some(HashedAddressSignal::Logs)
        );
        assert_eq!(
            HashedAddressSignal::from_table_name("SpanItemV3"),
            Some(HashedAddressSignal::Traces)
        );
        assert_eq!(
            HashedAddressSignal::from_table_name("ExceptionItemV3"),
            Some(HashedAddressSignal::Exceptions)
        );
        assert_eq!(HashedAddressSignal::from_table_name("Other"), None);
        assert_eq!(
            HashedAddressSignal::Traces.text_columns(),
            &["name", "statusMessage"]
        );
        assert_eq!(
            HashedAddressSignal::Exceptions.text_columns(),
            &["message", "stackTrace"]
        );

        // A public or a documentation address is hashed, however it is written; one that names
        // nobody, and what only looks like an address, is not.
        for in_the_clear in [
            "0.0.0.1",
            "10.1.2.3",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.0.0.1",
            "192.168.1.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "ff02::1",
            "fc00::1",
            "fe80::1",
            "fec0::1",
            "::ffff:10.0.0.1",
            "01.2.3.4",
            "a:b",
            "[HASHED:3f9a1c0be27d4e5a]",
        ] {
            assert_eq!(
                hashed_form_of("sec", "p1", in_the_clear),
                None,
                "{in_the_clear}"
            );
        }
        let token = |address: &str| scrub_hash_token("sec", "p1", address);
        for (written, address) in [
            ("203.0.113.7", "203.0.113.7"),
            ("::ffff:203.0.113.7", "203.0.113.7"),
            ("2001:DB8::1", "2001:db8::1"),
            ("2001%3Adb8%3A%3A1", "2001:db8::1"),
            ("2001:db8::", "2001:db8::"),
        ] {
            assert_eq!(
                hashed_form_of("sec", "p1", written),
                Some(token(address)),
                "{written}"
            );
            assert_eq!(scrub_hash_token_of_ip("sec", "p1", written), token(address));
        }
        assert_eq!(
            hashed_form_of(
                "sec",
                "p1",
                "src 203.0.113.7:443 and ip:2001:db8::7 on x203.0.113.8"
            ),
            Some(format!(
                "src {}:443 and ip:{} on x{}",
                token("203.0.113.7"),
                token("2001:db8::7"),
                token("203.0.113.8")
            ))
        );
        assert!(hashed_form_of("sec", "p1", "").is_none());
        assert!(hashed_form_of("sec", "p1", "no ip here").is_none());
        let extracted = extract_matched_addresses(
            "sec",
            "p1",
            &[
                "from 203.0.113.7:443".to_string(),
                "again ::ffff:203.0.113.7".to_string(),
            ],
        );
        assert_eq!(extracted, vec!["203.0.113.7"]);
        assert!(holds_any_scrubbed_address(&["203.0.113.7".to_string()]));

        // bind_query_value across String, Array (valid & mixed), EqualTo, NotEqual, Includes, IncludesNone, Search, NotContains, StartsWith, EndsWith, Wildcard, NotWildcard, unknown
        let sec = "sec";
        let pid = "proj-1";
        let ip = "203.0.113.7";
        assert_eq!(
            bind_query_value(&json!(ip), sec, pid)["_type"],
            json!("Includes")
        );
        assert_eq!(bind_query_value(&json!("plain"), sec, pid), json!("plain"));
        assert_eq!(bind_query_value(&json!([]), sec, pid), json!([]));
        assert_eq!(bind_query_value(&json!(["raw"]), sec, pid), json!(["raw"]));
        let arr_ops = bind_query_value(
            &json!([{ "_type": "EqualTo", "value": ip }, { "_type": "NotEqual", "value": ip }]),
            sec,
            pid,
        );
        assert_eq!(arr_ops[0]["_type"], json!("Includes"));
        assert_eq!(arr_ops[1]["_type"], json!("IncludesNone"));
        assert_eq!(
            bind_query_value(&json!({ "_type": "Includes", "value": [ip, 42] }), sec, pid)["value"]
                .as_array()
                .map(Vec::len),
            Some(3)
        );
        assert_eq!(
            bind_query_value(&json!({ "_type": "IncludesNone", "value": [ip] }), sec, pid)["_type"],
            json!("IncludesNone")
        );
        assert_eq!(
            bind_query_value(
                &json!({ "_type": "Search", "value": "ip 203.0.113.7*" }),
                sec,
                pid
            )["_type"],
            json!("Wildcard")
        );
        assert_eq!(
            bind_query_value(&json!({ "_type": "NotContains", "value": ip }), sec, pid)["_type"],
            json!("NotWildcard")
        );
        assert_eq!(
            bind_query_value(&json!({ "_type": "StartsWith", "value": ip }), sec, pid)["_type"],
            json!("Wildcard")
        );
        assert_eq!(
            bind_query_value(&json!({ "_type": "EndsWith", "value": ip }), sec, pid)["_type"],
            json!("Wildcard")
        );
        assert_eq!(
            bind_query_value(
                &json!({ "_type": "Wildcard", "value": "*203.0.113.7*" }),
                sec,
                pid
            )["value"]
                .as_array()
                .map(Vec::len),
            Some(2)
        );
        assert_eq!(
            bind_query_value(&json!({ "_type": "NotWildcard", "value": [ip] }), sec, pid)["value"]
                .as_array()
                .map(Vec::len),
            Some(2)
        );
        assert_eq!(
            bind_query_value(&json!({ "_type": "Other", "value": ip }), sec, pid)["_type"],
            json!("Other")
        );
        assert_eq!(bind_query_value(&json!(123), sec, pid), json!(123));

        // bind_query_with_secret on text + map columns
        let mut q = Map::new();
        q.insert("body".into(), json!({ "_type": "Search", "value": ip }));
        q.insert(
            "attributes".into(),
            json!({ "client.ip": { "_type": "EqualTo", "value": ip } }),
        );
        let texts = get_query_search_texts(&q, HashedAddressSignal::Logs);
        assert_eq!(texts.len(), 2);
        bind_query_with_secret(&mut q, sec, pid, HashedAddressSignal::Logs);
        assert_eq!(q["body"]["_type"], json!("Wildcard"));
        assert_eq!(q["attributes"]["client.ip"]["_type"], json!("Includes"));
    }
}
