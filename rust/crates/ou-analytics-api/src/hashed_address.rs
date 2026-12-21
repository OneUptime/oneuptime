//! IP address scrub-hash token computation and query binding (`HashedAddressSearch.ts`,
//! `ScrubHashToken.ts`, `ScrubIpAddress.ts`, #14250 & #14251).
//!
//! When a project has an IP Address Hash scrub rule (`LogScrubRule` or `TraceScrubRule`
//! with `patternType = 'ipAddress'` and `scrubAction = 'hash'`), searches on scrubbed
//! fields automatically match both the literal address and the project's keyed
//! `[HASHED:<16 hex>]` token, and `/telemetry/{logs,traces,exceptions}/hashed-address-search`
//! reports which addresses in the user's search texts are also matched by token.

use ou_db_ch::MAX_WILDCARD_PATTERNS;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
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
/// Maximum UTF-16/byte length of any single text entry accepted.
pub const MAX_HASHED_ADDRESS_SEARCH_TEXT_LENGTH: usize = 2000;

/// Derivation label matching `ScrubHashToken.ts` (`PROJECT_KEY_DERIVATION_LABEL`).
const PROJECT_KEY_DERIVATION_LABEL: &str = "oneuptime-telemetry-scrub-hash";
const SCRUB_HASH_TOKEN_HEX_LENGTH: usize = 16;

/// Pure-Rust RFC 2104 HMAC-SHA256 using `ou_crypto::hmac_sha256_bytes`.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    ou_crypto::hmac_sha256_bytes(key, data)
}

/// Selects the first 16-hex chunk of `digest_hex` that is NOT all ASCII digits,
/// matching `ScrubHashToken.ts::tokenHexOf` (prevents collision with 16-digit PANs).
fn token_hex_of(digest_hex: &str) -> String {
    let bytes = digest_hex.as_bytes();
    let mut offset = 0;
    while offset + SCRUB_HASH_TOKEN_HEX_LENGTH <= bytes.len() {
        let chunk = &digest_hex[offset..offset + SCRUB_HASH_TOKEN_HEX_LENGTH];
        if !chunk.bytes().all(|b| b.is_ascii_digit()) {
            return chunk.to_string();
        }
        offset += SCRUB_HASH_TOKEN_HEX_LENGTH;
    }
    let tail_end = SCRUB_HASH_TOKEN_HEX_LENGTH.min(digest_hex.len());
    if tail_end > 1 {
        format!("f{}", &digest_hex[1..tail_end])
    } else {
        "f000000000000000".to_string()
    }
}

/// Computes the keyed `[HASHED:<16 hex>]` token for a raw value in `project_id`
/// (`ScrubHashToken.ofValue`).
pub fn scrub_hash_token_of_value(encryption_secret: &str, project_id: &str, value: &str) -> String {
    let pid = project_id.trim().to_lowercase();
    let project_key = hmac_sha256(
        encryption_secret.as_bytes(),
        format!("{PROJECT_KEY_DERIVATION_LABEL}:{pid}").as_bytes(),
    );
    let digest = hmac_sha256(&project_key, value.as_bytes());
    let digest_hex = hex::encode(digest);
    let hex_part = token_hex_of(&digest_hex);
    format!("[HASHED:{hex_part}]")
}

/// Computes the keyed `[HASHED:<16 hex>]` token for an IP address after canonicalization
/// (`ScrubHashToken.ofIpAddress`).
pub fn scrub_hash_token_of_ip(encryption_secret: &str, project_id: &str, address: &str) -> String {
    let canonical = canonicalize_ip_address(address);
    scrub_hash_token_of_value(encryption_secret, project_id, &canonical)
}

/// Whether `ip` is a public or RFC 5737 documentation IPv4 address that an IP Address
/// scrub rule hides (excluding RFC 1918 private, loopback, link-local, unspecified,
/// CGNAT, benchmarking, multicast, and reserved ranges — matching `ContactDetectors.ts`).
pub fn is_scrubbed_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _d] = ip.octets();
    // 0.0.0.0/8 (unspecified / current network)
    if a == 0 {
        return false;
    }
    // 10.0.0.0/8 (RFC 1918 private)
    if a == 10 {
        return false;
    }
    // 100.64.0.0/10 (RFC 6598 CGNAT)
    if a == 100 && (64..=127).contains(&b) {
        return false;
    }
    // 127.0.0.0/8 (loopback)
    if a == 127 {
        return false;
    }
    // 169.254.0.0/16 (link-local / cloud metadata)
    if a == 169 && b == 254 {
        return false;
    }
    // 172.16.0.0/12 (RFC 1918 private)
    if a == 172 && (16..=31).contains(&b) {
        return false;
    }
    // 192.0.0.0/24 (IETF protocol assignments, excluding 192.0.2.0/24 TEST-NET-1)
    if a == 192 && b == 0 && c == 0 {
        return false;
    }
    // 192.168.0.0/16 (RFC 1918 private)
    if a == 192 && b == 168 {
        return false;
    }
    // 198.18.0.0/15 (benchmarking)
    if a == 198 && (b == 18 || b == 19) {
        return false;
    }
    // 224.0.0.0/4 (multicast) & 240.0.0.0/4 (reserved/broadcast)
    if a >= 224 {
        return false;
    }
    true
}

/// Whether `ip` is a public or RFC 3849 documentation (`2001:db8::/32`) IPv6 address
/// that an IP Address scrub rule hides. IPv4-mapped IPv6 addresses (`::ffff:a.b.c.d`)
/// are judged by their mapped IPv4 address.
pub fn is_scrubbed_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_scrubbed_ipv4(v4);
    }
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() {
        return false;
    }
    let seg0 = ip.segments()[0];
    // fc00::/7 (Unique Local Addresses)
    if (seg0 & 0xfe00) == 0xfc00 {
        return false;
    }
    // fe80::/10 (Link-Local) and fec0::/10 (deprecated Site-Local)
    if (seg0 & 0xffc0) == 0xfe80 || (seg0 & 0xffc0) == 0xfec0 {
        return false;
    }
    true
}

/// Canonicalizes an IP address matching `ScrubIpAddress.canonicalize`:
/// IPv4-mapped IPv6 (`::ffff:203.0.113.7`) becomes its dotted-quad IPv4 (`203.0.113.7`),
/// and IPv6 uses RFC 5952 compressed lowercase form (`2001:DB8::1` -> `2001:db8::1`).
pub fn canonicalize_ip_address(address: &str) -> String {
    let trimmed = address.trim();
    match trimmed.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => v4.to_string(),
        Ok(IpAddr::V6(v6)) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                v4.to_string()
            } else {
                v6.to_string()
            }
        }
        Err(_) => address.to_string(),
    }
}

fn is_ip_boundary_byte(byte: u8) -> bool {
    !(byte.is_ascii_alphanumeric() || byte == b'.' || byte == b':' || byte == b'_')
}

/// Finds non-overlapping byte ranges `[start, end)` of public/documentation IPv4 and
/// IPv6 addresses in `text` (`ScrubIpAddress.findRanges`).
pub fn find_ip_address_ranges(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut idx = 0;

    while idx < len {
        let ch = bytes[idx];
        let starts_candidate = ch.is_ascii_hexdigit() || ch == b':';
        if !starts_candidate || (idx > 0 && !is_ip_boundary_byte(bytes[idx - 1])) {
            idx += 1;
            continue;
        }

        // Scan maximal run of IP token characters (hex digits, '.', ':').
        let mut end = idx;
        while end < len
            && (bytes[end].is_ascii_hexdigit() || bytes[end] == b'.' || bytes[end] == b':')
        {
            end += 1;
        }

        // Trim trailing punctuation like sentence-ending '.' or port separator ':8080'.
        let mut cand_end = end;
        while cand_end > idx && (bytes[cand_end - 1] == b'.' || bytes[cand_end - 1] == b':') {
            // Preserve valid IPv6 trailing '::' (e.g. `2001:db8::`).
            if bytes[cand_end - 1] == b':' && cand_end >= idx + 2 && bytes[cand_end - 2] == b':' {
                break;
            }
            cand_end -= 1;
        }

        let after_ok = cand_end == len
            || is_ip_boundary_byte(bytes[cand_end])
            || bytes[cand_end] == b':'
            || bytes[cand_end] == b'.';

        let mut matched: Option<(usize, usize)> = None;
        if after_ok && cand_end > idx {
            let slice = &text[idx..cand_end];
            if let Some(m) = try_match_ip_slice(slice) {
                matched = Some((idx + m.0, idx + m.1));
            }
        }

        if let Some((m_start, m_end)) = matched {
            ranges.push((m_start, m_end));
            idx = m_end;
        } else {
            idx = end.max(idx + 1);
        }
    }

    ranges
}

fn try_match_ip_slice(slice: &str) -> Option<(usize, usize)> {
    // Try whole slice first (catches IPv6 including ::ffff:203.0.113.7 and bare IPv4).
    if is_scrubbed_ip_str(slice) {
        return Some((0, slice.len()));
    }
    // Handle IPv4 with trailing `:port` (e.g., `203.0.113.7:443`).
    if let Some(colon) = slice.find(':') {
        let before = &slice[..colon];
        let after = &slice[colon + 1..];
        if !after.is_empty()
            && after.bytes().all(|b| b.is_ascii_digit())
            && before.contains('.')
            && !before.contains(':')
            && is_scrubbed_ip_str(before)
        {
            return Some((0, colon));
        }
    }
    None
}

fn is_scrubbed_ip_str(candidate: &str) -> bool {
    if candidate.contains(':') {
        // Must have at least 2 colons to be an IPv6 literal.
        if candidate.bytes().filter(|&b| b == b':').count() < 2 {
            return false;
        }
        return candidate
            .parse::<Ipv6Addr>()
            .ok()
            .is_some_and(is_scrubbed_ipv6);
    }
    // IPv4: reject leading zeros on octets (e.g. "01.2.3.4" is not standard dotted-quad).
    let parts: Vec<&str> = candidate.split('.').collect();
    if parts.len() != 4 {
        return false;
    }
    if parts.iter().any(|p| p.len() > 1 && p.starts_with('0')) {
        return false;
    }
    candidate
        .parse::<Ipv4Addr>()
        .ok()
        .is_some_and(is_scrubbed_ipv4)
}

/// Replaces every scrubbed IP address in `text` with its project-keyed `[HASHED:<16 hex>]`
/// token, returning `None` when `text` contains no scrubbed IP address.
pub fn hashed_form_of(encryption_secret: &str, project_id: &str, text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    let ranges = find_ip_address_ranges(text);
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
        for (start, end) in find_ip_address_ranges(text) {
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
    texts.iter().any(|t| !find_ip_address_ranges(t).is_empty())
}

/// Queries PostgreSQL (`LogScrubRule` and `TraceScrubRule`) to determine whether
/// `project_id` has an active IP Address Hash scrub rule for `signal`
/// (`HashedAddressSearch.isHashingAddresses`).
pub async fn project_is_hashing_addresses(
    pg_pool: Option<&PgPool>,
    project_id: &str,
    signal: HashedAddressSignal,
) -> bool {
    let Some(pool) = pg_pool else {
        return false;
    };
    let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
        return false;
    };

    let check_table = |table: &'static str| async move {
        let sql = format!(
            r#"SELECT COUNT(*)::BIGINT AS cnt FROM "{table}"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "patternType" = 'ipAddress'
                 AND "scrubAction" = 'hash'"#
        );
        match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_uuid)
            .fetch_one(pool)
            .await
        {
            Ok(row) => row.try_get::<i64, _>("cnt").unwrap_or(0) > 0,
            Err(err) => {
                tracing::debug!(
                    error = %err,
                    table,
                    project_id,
                    "HashedAddressSearch: could not read scrub rules"
                );
                false
            }
        }
    };

    match signal {
        HashedAddressSignal::Logs => check_table("LogScrubRule").await,
        HashedAddressSignal::Traces => check_table("TraceScrubRule").await,
        HashedAddressSignal::Exceptions => {
            check_table("LogScrubRule").await || check_table("TraceScrubRule").await
        }
    }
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
    fn hashed_address_detectors_tokens_and_query_binding_cover_all_branches() {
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

        // token_hex_of: normal hex, all-digit chunks falling back to `f...`, short fallback
        assert_eq!(
            token_hex_of("0123456789012345abcdef0123456789"),
            "abcdef0123456789"
        );
        assert_eq!(
            token_hex_of("01234567890123450123456789012345"),
            "f123456789012345"
        );
        assert_eq!(token_hex_of("1"), "f000000000000000");

        // IPv4 & IPv6 scrubbed checks across every RFC range
        for non_scrubbed in [
            Ipv4Addr::new(0, 0, 0, 1),
            Ipv4Addr::new(10, 1, 2, 3),
            Ipv4Addr::new(100, 64, 0, 1),
            Ipv4Addr::new(127, 0, 0, 1),
            Ipv4Addr::new(169, 254, 169, 254),
            Ipv4Addr::new(172, 16, 0, 1),
            Ipv4Addr::new(192, 0, 0, 1),
            Ipv4Addr::new(192, 168, 1, 1),
            Ipv4Addr::new(198, 18, 0, 1),
            Ipv4Addr::new(224, 0, 0, 1),
            Ipv4Addr::new(255, 255, 255, 255),
        ] {
            assert!(!is_scrubbed_ipv4(non_scrubbed), "{non_scrubbed}");
        }
        assert!(is_scrubbed_ipv4(Ipv4Addr::new(203, 0, 113, 7)));

        for non_v6 in [
            "::",
            "::1",
            "ff02::1",
            "fc00::1",
            "fe80::1",
            "fec0::1",
            "::ffff:10.0.0.1",
        ] {
            if let Ok(ip) = non_v6.parse::<Ipv6Addr>() {
                assert!(!is_scrubbed_ipv6(ip), "{non_v6}");
            }
        }
        if let Ok(ip) = "2001:db8::1".parse::<Ipv6Addr>() {
            assert!(is_scrubbed_ipv6(ip));
        }
        if let Ok(ip) = "::ffff:203.0.113.7".parse::<Ipv6Addr>() {
            assert!(is_scrubbed_ipv6(ip));
        }

        // Canonicalization + trailing :: + IPv4:port + leading-zero rejection + invalid strings
        assert_eq!(canonicalize_ip_address("::ffff:203.0.113.7"), "203.0.113.7");
        assert_eq!(canonicalize_ip_address("2001:DB8::1"), "2001:db8::1");
        assert_eq!(canonicalize_ip_address("not-an-ip"), "not-an-ip");
        let ranges =
            find_ip_address_ranges("src 203.0.113.7:443 and 2001:db8:: and 01.2.3.4 and a:b");
        assert_eq!(ranges.len(), 2);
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
