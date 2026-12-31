//! Read-only SQL validation, macro expansion, SSRF-checked host resolution, and what a request to
//! a data source and a refused answer say.

use super::answer::iso_text;
use super::sql_engines::without_secrets;
use super::*;
use crate::state::DataSourceRecord;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_database_agent::statements::{
    beyond_one_select, has_balanced_parens, has_clickhouse_inline_settings,
    strip_sql_comments_and_literals_for_dialect,
    strip_sql_comments_and_string_literals_for_dialect, SqlReadOnlyDialect,
    CLICKHOUSE_FORBIDDEN_CALLS as FORBIDDEN_SQL_CALL_FUNCTIONS, FORBIDDEN_ORACLE_MEMBER_PACKAGES,
    FORBIDDEN_SQL_FUNCTIONS_ALWAYS,
};
use ou_db_pg::sql_guard::{
    strip_postgres_comments_and_string_literals, strip_postgres_literals_and_comments,
};
use ou_http_kit::ssrf::{SsrfError, SsrfPolicy};
use serde_json::Value;
use std::collections::BTreeMap;
use std::net::IpAddr;
use url::Url;

// ============================================================================
// SqlQueryGuard (Port of Node's SqlQueryGuard.ts)
// ============================================================================

const NOT_SINGLE_STATEMENT: &str = "Only a single SQL statement is allowed per query.";

/// Validates that `sql` is a single read-only SQL statement under the conservative
/// dialect-agnostic mode ([`SqlReadOnlyDialect::Generic`]).
#[cfg(any(test, feature = "testkit"))]
pub fn validate_read_only_sql(sql: &str) -> Result<(), String> {
    validate_read_only_sql_for_dialect(sql, SqlReadOnlyDialect::Generic).map(|_| ())
}

fn keyword_refusal(word: &str) -> String {
    format!(
        "Query contains a keyword that is not allowed in read-only data source queries: {}. Quote it if it is a column or table name.",
        word.to_ascii_uppercase()
    )
}

/// Validates that `sql` is a single read-only SQL statement under `dialect` using
/// the shared dialect-aware comment/literal blanker from `ou-database-agent`,
/// returning the uppercased leading head keyword (`SELECT`, `WITH`, `SHOW`,
/// `EXPLAIN`, `DESCRIBE`, or `DESC`).
pub fn validate_read_only_sql_for_dialect(
    sql: &str,
    dialect: SqlReadOnlyDialect,
) -> Result<String, String> {
    if sql.trim().is_empty() {
        return Err("SQL query is required.".to_string());
    }
    let stripped = strip_sql_comments_and_literals_for_dialect(sql, dialect)?;
    let without_trailing_semi = stripped.trim_end();
    let without_trailing_semi = without_trailing_semi
        .strip_suffix(';')
        .unwrap_or(without_trailing_semi);
    if without_trailing_semi.contains(';') {
        return Err(NOT_SINGLE_STATEMENT.to_string());
    }
    if !has_balanced_parens(without_trailing_semi) {
        return Err("SQL query has unbalanced parentheses.".to_string());
    }

    let words = extract_sql_words_with_spans(without_trailing_semi);
    let first = words
        .first()
        .map(|(_, _, w)| w.to_ascii_uppercase())
        .unwrap_or_default();
    let heads: &[&str] = match dialect {
        // It has no `SHOW`, `DESCRIBE` or `EXPLAIN`.
        SqlReadOnlyDialect::MsSql => &["SELECT", "WITH"],
        _ => ALLOWED_SQL_HEAD_KEYWORDS,
    };
    if !heads.contains(&first.as_str()) {
        return Err(format!(
            "Only read-only queries are allowed (must start with {}).",
            heads.join(", ")
        ));
    }

    for (idx, &(_, end, word)) in words.iter().enumerate() {
        let upper = word.to_ascii_uppercase();
        if FORBIDDEN_SQL_KEYWORDS.contains(&upper.as_str()) {
            return Err(keyword_refusal(word));
        }
        // Reject PostgreSQL row-locking clauses `FOR SHARE` / `FOR KEY SHARE`
        // without blocking legitimate column identifiers named `share`.
        if upper == "FOR" {
            let next_upper = words.get(idx + 1).map(|(_, _, w)| w.to_ascii_uppercase());
            let next2_upper = words.get(idx + 2).map(|(_, _, w)| w.to_ascii_uppercase());
            if matches!(next_upper.as_deref(), Some("SHARE"))
                || (matches!(next_upper.as_deref(), Some("KEY"))
                    && matches!(next2_upper.as_deref(), Some("SHARE")))
            {
                return Err(
                    "Row-locking clauses (FOR SHARE) are not allowed in read-only data source queries."
                        .to_string(),
                );
            }
        }
        let lower = word.to_ascii_lowercase();
        if lower.starts_with("xp_") || lower.starts_with("sp_") {
            return Err(
                "Query contains system stored procedures (sp_*/xp_*), which is not allowed in read-only data source queries."
                    .to_string(),
            );
        }
        if lower == "system" && without_trailing_semi[end..].starts_with('$') {
            return Err(
                "Query contains a Snowflake SYSTEM$ function that is not allowed in read-only data source queries."
                    .to_string(),
            );
        }
        if FORBIDDEN_SQL_FUNCTIONS_ALWAYS.contains(&lower.as_str()) {
            return Err(format!(
                "Query contains a server-side function that is not allowed in read-only data source queries: {lower}."
            ));
        }
        if FORBIDDEN_SQL_CALL_FUNCTIONS.contains(&lower.as_str())
            && is_followed_by_open_paren(without_trailing_semi, end)
        {
            return Err(format!(
                "Query contains an external or filesystem function call that is not allowed in read-only data source queries: {lower}()."
            ));
        }
    }

    if let Some(word) = beyond_one_select(without_trailing_semi, dialect) {
        return Err(if word.eq_ignore_ascii_case("select") {
            NOT_SINGLE_STATEMENT.to_string()
        } else {
            keyword_refusal(word)
        });
    }

    // Scan across ALL dialects with comments and string literals blanked but
    // quoted identifiers (`"..."` / `` `...` `` / MSSQL `[...]`) unquoted and preserved so
    // quoted built-in/table function calls such as `` `url`(...) ``, `"file"(...)`,
    // `` `load_file`(...) ``, `sys.[fn_get_audit_file](...)`, or `"pg_read_file"(...)`
    // cannot bypass the denylist.
    let without_strings = strip_sql_comments_and_string_literals_for_dialect(sql, dialect)?;
    check_quoted_forbidden_calls(&without_strings)?;
    if dialect == SqlReadOnlyDialect::ClickHouse && has_clickhouse_inline_settings(&without_strings)
    {
        return Err(
            "Inline SETTINGS clauses are not allowed in read-only ClickHouse data source queries."
                .to_string(),
        );
    }

    // For PostgreSQL (and conservative Generic mode), also verify with the shared
    // PostgreSQL lexical scanner in `ou_db_pg::sql_guard`:
    // 1. Re-check single-statement integrity under PostgreSQL `E'...'` backslash
    //    escape-string semantics and reject `U&"..."` Unicode-escaped identifiers.
    // 2. Scan with string literals blanked and quoted identifiers preserved.
    if matches!(
        dialect,
        SqlReadOnlyDialect::Postgres | SqlReadOnlyDialect::Generic
    ) {
        let pg_stripped = strip_postgres_literals_and_comments(sql)?;
        let pg_trimmed = pg_stripped.trim_end();
        let pg_trimmed = pg_trimmed.strip_suffix(';').unwrap_or(pg_trimmed);
        if pg_trimmed.contains(';') {
            return Err(NOT_SINGLE_STATEMENT.to_string());
        }
        let pg_without_strings = strip_postgres_comments_and_string_literals(sql)?;
        check_quoted_forbidden_calls(&pg_without_strings)?;
    }

    Ok(first)
}

fn check_quoted_forbidden_calls(without_strings: &str) -> Result<(), String> {
    for &(_, end, word) in &extract_sql_words_with_spans(without_strings) {
        let lower = word.to_ascii_lowercase();
        if lower == "system" && without_strings[end..].starts_with('$') {
            return Err(
                "Query contains a Snowflake SYSTEM$ function that is not allowed in read-only data source queries."
                    .to_string(),
            );
        }
        let called = is_followed_by_optional_quote_and_open_paren(without_strings, end);
        let member_access = is_followed_by_optional_quote_and_dot(without_strings, end);
        if (lower.starts_with("xp_") || lower.starts_with("sp_")) && lower.len() > 3 && called {
            return Err(
                "Query contains system stored procedures (sp_*/xp_*), which is not allowed in read-only data source queries."
                    .to_string(),
            );
        }
        if FORBIDDEN_SQL_FUNCTIONS_ALWAYS.contains(&lower.as_str())
            && (called
                || (member_access && FORBIDDEN_ORACLE_MEMBER_PACKAGES.contains(&lower.as_str())))
        {
            return Err(format!(
                "Query contains a server-side function that is not allowed in read-only data source queries: {lower}."
            ));
        }
        if called && FORBIDDEN_SQL_CALL_FUNCTIONS.contains(&lower.as_str()) {
            return Err(format!(
                "Query contains an external or filesystem function call that is not allowed in read-only data source queries: {lower}()."
            ));
        }
    }
    Ok(())
}

fn is_followed_by_open_paren(stripped: &str, after_word: usize) -> bool {
    stripped[after_word..]
        .bytes()
        .find(|b| !b.is_ascii_whitespace())
        == Some(b'(')
}

fn is_followed_by_optional_quote_and_open_paren(stripped: &str, after_word: usize) -> bool {
    let rest = stripped[after_word..].trim_start();
    let rest = rest.strip_prefix('"').unwrap_or(rest).trim_start();
    rest.starts_with('(')
}

fn is_followed_by_optional_quote_and_dot(stripped: &str, after_word: usize) -> bool {
    let rest = stripped[after_word..].trim_start();
    let rest = rest.strip_prefix('"').unwrap_or(rest).trim_start();
    rest.starts_with('.')
}

fn extract_sql_words_with_spans(stripped: &str) -> Vec<(usize, usize, &str)> {
    let mut words = Vec::new();
    let mut start: Option<usize> = None;
    for (idx, ch) in stripped.char_indices() {
        let is_word = ch.is_ascii_alphanumeric() || ch == '_';
        match (start, is_word) {
            (None, true) => start = Some(idx),
            (Some(s), false) => {
                words.push((s, idx, &stripped[s..idx]));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        words.push((s, stripped.len(), &stripped[s..]));
    }
    words
}

/// Replaces `$__startTimeMs`, `$__endTimeMs`, `$__startTime`, `$__endTime`,
/// and `$__rangeSeconds` in SQL queries (longer tokens first).
pub fn apply_sql_time_macros(
    sql: &str,
    start_date: DateTime<Utc>,
    end_date: DateTime<Utc>,
) -> String {
    let range_secs = (end_date - start_date).num_seconds().max(0);
    let start_fmt = format!("'{}'", start_date.format("%Y-%m-%d %H:%M:%S"));
    let end_fmt = format!("'{}'", end_date.format("%Y-%m-%d %H:%M:%S"));
    replace_macro_tokens(
        sql,
        &[
            ("$__startTimeMs", start_date.timestamp_millis().to_string()),
            ("$__endTimeMs", end_date.timestamp_millis().to_string()),
            ("$__startTime", start_fmt),
            ("$__endTime", end_fmt),
            ("$__rangeSeconds", range_secs.to_string()),
        ],
    )
}

pub(super) fn apply_elasticsearch_time_macros(
    raw: &str,
    start_date: DateTime<Utc>,
    end_date: DateTime<Utc>,
) -> String {
    let range_secs = (end_date - start_date).num_seconds().max(0);
    replace_macro_tokens(
        raw,
        &[
            ("$__startTimeMs", start_date.timestamp_millis().to_string()),
            ("$__endTimeMs", end_date.timestamp_millis().to_string()),
            ("$__startTime", iso_text(start_date)),
            ("$__endTime", iso_text(end_date)),
            ("$__rangeSeconds", range_secs.to_string()),
        ],
    )
}

pub(super) fn replace_macro_tokens(input: &str, replacements: &[(&str, String)]) -> String {
    let mut current = input.to_string();
    for (token, value) in replacements {
        let mut next = String::with_capacity(current.len());
        let mut cursor = 0;
        while let Some(pos) = current[cursor..].find(token) {
            let abs = cursor + pos;
            let after = abs + token.len();
            let boundary_ok = current[after..]
                .chars()
                .next()
                .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
            next.push_str(&current[cursor..abs]);
            if boundary_ok {
                next.push_str(value);
            } else {
                next.push_str(token);
            }
            cursor = after;
        }
        next.push_str(&current[cursor..]);
        current = next;
    }
    current
}

// ============================================================================
// Egress Guard, URL / Auth / Shaping Helpers
// ============================================================================

pub(crate) async fn resolve_and_validate_url(
    raw_url: &str,
    policy: &SsrfPolicy,
) -> Result<(Url, Vec<IpAddr>), String> {
    validate_url_looked_up_by(raw_url, policy, |host, port| async move {
        let found = tokio::net::lookup_host((host.as_str(), port)).await;
        found.map(|found| found.map(|address| address.ip()).collect())
    })
    .await
}

/// [`resolve_and_validate_url`], where `look_up` finds the addresses of a host's name.
async fn validate_url_looked_up_by<F, Fut>(
    raw_url: &str,
    policy: &SsrfPolicy,
    look_up: F,
) -> Result<(Url, Vec<IpAddr>), String>
where
    F: FnOnce(String, u16) -> Fut,
    Fut: std::future::Future<Output = std::io::Result<Vec<IpAddr>>>,
{
    let parsed = Url::parse(raw_url).map_err(|err| format!("Invalid data source URL: {err}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "Data source URL is missing a host.".to_string())?;
    let bare_host = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| "Unsupported URL scheme for data source.".to_string())?;

    // What the URL shows by itself is told everywhere, before anything is looked up.
    let as_written = SsrfPolicy {
        opaque_errors: false,
        ..policy.clone()
    };
    as_written
        .validate_url(raw_url)
        .map_err(|refusal| host_refusal(bare_host, refusal))?;

    let looked_up = match bare_host.parse::<IpAddr>() {
        Ok(ip) => Ok(vec![ip]),
        Err(_) => look_up(bare_host.to_string(), port)
            .await
            .map_err(|err| err.to_string()),
    };
    allowed_addresses(raw_url, bare_host, policy, looked_up)
}

/// `raw_url`, and the addresses its host was found at, each once, when `policy` allows every one
/// of them. Otherwise why not: with `opaque_errors`, the same of a name that does not exist and of
/// one that is found at a refused address.
fn allowed_addresses(
    raw_url: &str,
    bare_host: &str,
    policy: &SsrfPolicy,
    looked_up: Result<Vec<IpAddr>, String>,
) -> Result<(Url, Vec<IpAddr>), String> {
    let not_found = |detail: String| host_refusal(bare_host, policy.not_found(detail));
    let found = looked_up.map_err(|err| {
        not_found(format!(
            "Could not resolve data source host '{bare_host}': {err}"
        ))
    })?;
    let mut addresses: Vec<IpAddr> = Vec::with_capacity(found.len());
    for address in found {
        if !addresses.contains(&address) {
            addresses.push(address);
        }
    }
    if addresses.is_empty() {
        return Err(not_found(format!(
            "Could not resolve any IP addresses for host '{bare_host}'."
        )));
    }
    let validated = policy
        .validate_url_and_ips(raw_url, &addresses)
        .map_err(|refusal| host_refusal(bare_host, refusal))?;
    Ok((validated, addresses))
}

fn host_refusal(bare_host: &str, refusal: SsrfError) -> String {
    match refusal {
        SsrfError::Unreachable => format!("Data source host {bare_host} could not be reached."),
        SsrfError::ResolutionFailed(why) => why,
        refusal => format!("Data source target blocked by egress guard: {refusal}"),
    }
}

pub(super) async fn resolve_and_validate_host(
    host: &str,
    port: u16,
    policy: &SsrfPolicy,
) -> Result<Vec<IpAddr>, String> {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return Err("Database host is required.".to_string());
    }
    let synthetic = if trimmed.contains(':') && !trimmed.starts_with('[') {
        format!("http://[{trimmed}]:{port}/")
    } else {
        format!("http://{trimmed}:{port}/")
    };
    let (_, ips) = resolve_and_validate_url(&synthetic, policy).await?;
    Ok(ips)
}

pub(super) fn required_http_url(source: &DataSourceRecord, label: &str) -> Result<String, String> {
    let trimmed = source.endpoint.trim();
    if trimmed.is_empty() {
        return Err(format!("{label} data sources require a URL."));
    }
    let parsed = Url::parse(trimmed).map_err(|_| format!("{label} data source URL is invalid."))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(format!(
            "{label} data source URL must use http:// or https://."
        ));
    }
    if parsed.fragment().is_some() {
        return Err(format!(
            "{label} data source URL must not contain a URL fragment (#)."
        ));
    }
    if label != "REST API" && parsed.query().is_some() {
        return Err(format!(
            "{label} data source URL must not contain query parameters (?)."
        ));
    }
    Ok(trimmed.to_string())
}

/// What `connect` makes of the first of `addresses` that answers, each tried in turn, for a
/// driver that opens its connections itself: an address nothing answers at (refused,
/// unreachable, or silent until the timeout) gives way to the next, and any other failure - a
/// password or a certificate refused - is the answer. `addresses` holds one at least.
pub(super) async fn first_answering<T, F, Fut>(
    addresses: &[IpAddr],
    mut connect: F,
) -> Result<T, sqlx::Error>
where
    F: FnMut(IpAddr) -> Fut,
    Fut: std::future::Future<Output = Result<T, sqlx::Error>>,
{
    let mut unanswered = None;
    for &address in addresses {
        match connect(address).await {
            Ok(connected) => return Ok(connected),
            Err(error @ (sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut)) => {
                unanswered = Some(error);
            }
            Err(error) => return Err(error),
        }
    }
    Err(unanswered.unwrap_or(sqlx::Error::PoolTimedOut))
}

pub(super) fn validate_bare_database_host(host: &str) -> Result<String, String> {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return Err("Database host is required.".to_string());
    }
    if trimmed.contains(['/', '?', '#', '@', '\\']) || trimmed.chars().any(char::is_whitespace) {
        return Err(
            "Database host must be a bare hostname or IP address without URL path, query, fragment, or userinfo."
                .to_string(),
        );
    }
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    if unbracketed.contains(':') && unbracketed.parse::<IpAddr>().is_err() {
        return Err(
            "Database host must not include a port or URL path; configure database port separately."
                .to_string(),
        );
    }
    Ok(trimmed.to_string())
}

pub(super) fn database_host_port(
    source: &DataSourceRecord,
    default_port: u16,
) -> Result<(String, u16), String> {
    if let Some(ref host) = source.database_host {
        let trimmed = host.trim();
        if !trimmed.is_empty() {
            let clean = validate_bare_database_host(trimmed)?;
            return Ok((clean, source.database_port.unwrap_or(default_port)));
        }
    }
    let ep = source.endpoint.trim();
    if ep.is_empty() {
        return Err("Database host is required.".to_string());
    }
    if let Ok(parsed) = Url::parse(ep) {
        if let Some(host) = parsed.host_str() {
            let bare = host
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(host);
            return Ok((
                bare.to_string(),
                parsed
                    .port()
                    .or(source.database_port)
                    .unwrap_or(default_port),
            ));
        }
    }
    if let Some((h, p)) = ep.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            let clean = validate_bare_database_host(h.trim_matches(['[', ']']))?;
            return Ok((clean, port));
        }
    }
    let clean = validate_bare_database_host(ep)?;
    Ok((clean, source.database_port.unwrap_or(default_port)))
}

pub(super) fn build_auth_headers(source: &DataSourceRecord) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    if let Some(ref token) = source.api_token {
        if !token.trim().is_empty() {
            let val = HeaderValue::from_str(&format!("Bearer {}", token.trim()))
                .map_err(|_| "Invalid API token header value.".to_string())?;
            headers.insert(header::AUTHORIZATION, val);
        }
    } else if source.username.as_deref().is_some_and(|u| !u.is_empty())
        || source.password.as_deref().is_some_and(|p| !p.is_empty())
    {
        let user = source.username.as_deref().unwrap_or("");
        let pass = source.password.as_deref().unwrap_or("");
        let encoded = BASE64_STANDARD.encode(format!("{user}:{pass}"));
        let val = HeaderValue::from_str(&format!("Basic {encoded}"))
            .map_err(|_| "Invalid Basic auth header value.".to_string())?;
        headers.insert(header::AUTHORIZATION, val);
    }

    merge_custom_headers(source, &mut headers)?;
    Ok(headers)
}

pub(super) fn build_custom_headers_only(source: &DataSourceRecord) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    merge_custom_headers(source, &mut headers)?;
    Ok(headers)
}

pub(super) fn merge_custom_headers(
    source: &DataSourceRecord,
    headers: &mut HeaderMap,
) -> Result<(), String> {
    for (raw_name, raw_val) in &source.custom_headers {
        if raw_name.contains(['\r', '\n']) || raw_val.contains(['\r', '\n']) {
            return Err("Custom headers must not contain newline characters.".to_string());
        }
        let name = HeaderName::from_bytes(raw_name.trim().as_bytes())
            .map_err(|err| format!("Invalid custom header name '{raw_name}': {err}"))?;
        let val = HeaderValue::from_str(raw_val)
            .map_err(|err| format!("Invalid custom header value for '{raw_name}': {err}"))?;
        headers.insert(name, val);
    }

    Ok(())
}

pub(super) fn ensure_http_ok(
    source: &DataSourceRecord,
    status: u16,
    body: &[u8],
    label: &str,
) -> Result<(), String> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    Err(format!(
        "{label} returned HTTP {status}: {}",
        start_of_answer(source, body, ERROR_TEXT_MAX_CHARS)
    ))
}

/// The start of what a data source answered, for an error to quote.
pub(super) fn start_of_answer(source: &DataSourceRecord, body: &[u8], max_chars: usize) -> String {
    let text = without_secrets(&String::from_utf8_lossy(body), source);
    truncate_chars(text.trim(), max_chars)
}

pub(super) fn build_url_with_query(
    base: &str,
    path: &str,
    params: &[(&str, String)],
) -> Result<String, String> {
    let parsed = Url::parse(base).map_err(|_| "Data source base URL is invalid.".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err("Data source base URL must use http:// or https://.".to_string());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(
            "Data source base URL must not contain query parameters (?) or fragments (#)."
                .to_string(),
        );
    }
    let trimmed = base.trim_end_matches('/');
    let norm_path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    if params.is_empty() {
        Ok(format!("{trimmed}{norm_path}"))
    } else {
        Ok(format!(
            "{trimmed}{norm_path}?{}",
            encode_form_pairs(params)
        ))
    }
}

pub(super) fn encode_form_pairs(params: &[(&str, String)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in params {
        serializer.append_pair(k, v);
    }
    serializer.finish()
}

pub(super) fn format_unix_seconds(dt: DateTime<Utc>) -> String {
    let secs = dt.timestamp();
    let sub_ms = dt.timestamp_subsec_millis();
    if sub_ms == 0 {
        secs.to_string()
    } else {
        format!("{secs}.{sub_ms:03}")
    }
}

pub(super) fn to_unix_nanoseconds(dt: DateTime<Utc>) -> String {
    let ns = i128::from(dt.timestamp_millis()) * 1_000_000;
    ns.to_string()
}

pub(super) fn option_bool(opts: Option<&Value>, key: &str) -> Option<bool> {
    opts.and_then(|v| v.get(key)).and_then(Value::as_bool)
}

pub(super) fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// Helper to decrypt `DataSource.customHeaders` JSON column from PostgreSQL.
pub(crate) fn decrypt_custom_headers<F>(raw: Option<Value>, decrypt: F) -> BTreeMap<String, String>
where
    F: Fn(String) -> String,
{
    let mut out = BTreeMap::new();
    let Some(val) = raw else {
        return out;
    };
    let unwrapped = match val {
        Value::String(s) => {
            let plain = decrypt(s);
            serde_json::from_str::<Value>(&plain).unwrap_or(Value::Null)
        }
        Value::Object(ref map) if map.get("_type").and_then(Value::as_str) == Some("Encrypted") => {
            map.get("value")
                .and_then(Value::as_str)
                .map(|s| decrypt(s.to_string()))
                .and_then(|plain| serde_json::from_str::<Value>(&plain).ok())
                .unwrap_or(Value::Null)
        }
        other => other,
    };
    if let Some(obj) = unwrapped.as_object() {
        for (k, v) in obj {
            let text = match v {
                Value::String(s) => decrypt(s.clone()),
                Value::Null => continue,
                other => other.to_string(),
            };
            if !k.trim().is_empty() {
                out.insert(k.clone(), text);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::net::Ipv4Addr;

    fn sample_source() -> DataSourceRecord {
        DataSourceRecord {
            id: "ds-1".to_string(),
            project_id: "proj-1".to_string(),
            name: "test".to_string(),
            data_source_type: "Prometheus".to_string(),
            endpoint: String::new(),
            database_host: None,
            database_port: None,
            database_name: None,
            username: None,
            password: None,
            api_token: None,
            custom_headers: BTreeMap::new(),
            additional_options: None,
        }
    }

    #[test]
    fn sql_validation_and_macro_helpers_cover_edge_branches() {
        assert!(validate_read_only_sql("   ").is_err());
        assert!(validate_read_only_sql("SELECT (1 + 2").is_err());
        assert!(validate_read_only_sql("SELECT 1; SELECT 2").is_err());
        assert!(validate_read_only_sql("DELETE FROM users").is_err());
        assert!(validate_read_only_sql("SELECT * FROM t FOR SHARE").is_err());
        assert!(validate_read_only_sql("SELECT * FROM t FOR KEY SHARE").is_err());
        assert!(validate_read_only_sql("SELECT sp_who()").is_err());
        assert!(validate_read_only_sql("SELECT pg_read_file('/etc/passwd')").is_err());
        assert!(validate_read_only_sql("SELECT * FROM url('http://x')").is_err());
        assert!(validate_read_only_sql("SELECT url, share FROM events").is_ok());

        // ClickHouse & MySQL quoted function identifier bypasses and ClickHouse dollar quotes.
        for (dialect, payload) in [
            (
                SqlReadOnlyDialect::ClickHouse,
                "SELECT $$'$$, * FROM url($$http://169.254.169.254/latest/meta-data/$$, $$RawBLOB$$) -- '",
            ),
            (
                SqlReadOnlyDialect::ClickHouse,
                "SELECT * FROM `url`('http://169.254.169.254/', 'RawBLOB')",
            ),
            (
                SqlReadOnlyDialect::ClickHouse,
                r#"SELECT * FROM "file"('/etc/passwd', 'RawBLOB')"#,
            ),
            (
                SqlReadOnlyDialect::MySql,
                "SELECT `load_file`('/etc/passwd')",
            ),
            (
                SqlReadOnlyDialect::Postgres,
                r#"SELECT U&"pg_read_\0066ile"('/etc/passwd')"#,
            ),
            (
                SqlReadOnlyDialect::Postgres,
                "SELECT query_to_xml('SELECT 1', false, true, '')",
            ),
            (
                SqlReadOnlyDialect::Postgres,
                "SELECT set_config('log_statement', 'none', false)",
            ),
            (
                SqlReadOnlyDialect::ClickHouse,
                r"SELECT * FROM `u\x72l`('http://169.254.169.254/', 'RawBLOB')",
            ),
            (
                SqlReadOnlyDialect::ClickHouse,
                r"SELECT * FROM `url\`('http://169.254.169.254/')",
            ),
            (
                SqlReadOnlyDialect::ClickHouse,
                "SELECT 1 SETTINGS `readonly` = 0",
            ),
            (
                SqlReadOnlyDialect::ClickHouse,
                "SELECT * FROM icebergS3('http://169.254.169.254/x')",
            ),
            (
                SqlReadOnlyDialect::ClickHouse,
                "SELECT * FROM executable('id', TabSeparated, 'x String')",
            ),
            (
                SqlReadOnlyDialect::MsSql,
                r"SELECT * FROM sys.[fn_get_audit_file]('\\169.254.169.254\share\a', NULL, NULL)",
            ),
            (
                SqlReadOnlyDialect::Oracle,
                r#"SELECT "UTL_HTTP"."REQUEST"('http://169.254.169.254/') FROM dual"#,
            ),
            (
                SqlReadOnlyDialect::Generic,
                "SELECT SYSTEM$ALLOWLIST()",
            ),
            (
                SqlReadOnlyDialect::Generic,
                "SELECT http_request('http://169.254.169.254/')",
            ),
        ] {
            assert!(
                validate_read_only_sql_for_dialect(payload, dialect).is_err(),
                "must refuse under {dialect:?}: {payload}"
            );
        }
        // Quoted column names that are not called as functions remain allowed.
        assert!(validate_read_only_sql_for_dialect(
            r#"SELECT "url", "file" FROM events"#,
            SqlReadOnlyDialect::ClickHouse
        )
        .is_ok());
        assert!(validate_read_only_sql_for_dialect(
            "SELECT `load_file` FROM events",
            SqlReadOnlyDialect::MySql
        )
        .is_ok());

        // Non-ASCII PostgreSQL dollar-quote tags must not hide stacked statements or blocked calls.
        for refused in [
            "SELECT $é$'$é$; DROP TABLE users; -- '",
            "SELECT $é$'$é$, pg_read_file('/etc/passwd') -- '",
            r#"SELECT $é$'$é$, "pg_read_file"('/etc/passwd') -- '"#,
            "SELECT $α1$'$α1$; DELETE FROM users -- '",
            "SELECT $tag_日本語$'$tag_日本語$; UPDATE users SET x = 1 -- '",
            "SELECT $§$'$§$; DROP TABLE users -- '",
            "SELECT $é$unterminated",
        ] {
            for dialect in [SqlReadOnlyDialect::Generic, SqlReadOnlyDialect::Postgres] {
                assert!(
                    validate_read_only_sql_for_dialect(refused, dialect).is_err(),
                    "must refuse under {dialect:?}: {refused}"
                );
            }
        }
        for benign in [
            "SELECT $é$hello$é$",
            "SELECT $α1$a;b$α1$",
            "SELECT $§$hello;world$§$",
        ] {
            assert!(
                validate_read_only_sql_for_dialect(benign, SqlReadOnlyDialect::Postgres).is_ok(),
                "Postgres dialect should allow benign dollar quote: {benign}"
            );
            assert!(
                validate_read_only_sql_for_dialect(benign, SqlReadOnlyDialect::Generic).is_err(),
                "Generic dialect rejects dollar quotes: {benign}"
            );
        }

        let start = DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        let end = DateTime::parse_from_rfc3339("2026-01-01T01:00:00.250Z")
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        let es = apply_elasticsearch_time_macros(
            "$__startTime $__endTime $__startTimeMs $__endTimeMs $__rangeSeconds $__rangeSeconds_extra",
            start,
            end,
        );
        assert!(es.starts_with("2026-01-01T00:00:00.000Z 2026-01-01T01:00:00.250Z "));
        assert!(es.contains("$__rangeSeconds_extra"));
        assert_eq!(format_unix_seconds(start), start.timestamp().to_string());
        assert!(format_unix_seconds(end).ends_with(".250"));
        assert_eq!(
            build_url_with_query("https://example.com/", "api/v1/query", &[]).as_deref(),
            Ok("https://example.com/api/v1/query")
        );
        assert_eq!(
            build_url_with_query("https://example.com", "/q", &[("a", "1 2".to_string())])
                .as_deref(),
            Ok("https://example.com/q?a=1+2")
        );
        assert!(build_url_with_query("https://example.com/?x=1", "/q", &[]).is_err());
        assert!(build_url_with_query("https://example.com/#frag", "/q", &[]).is_err());
    }

    /// `#17279`: a project reads why a data source, a feed or a blocklist was not reached. Where
    /// private addresses are blocked for everyone, a name of the server's own network reads as
    /// one that does not exist; elsewhere the reason is told.
    #[test]
    fn a_host_is_told_of_only_where_the_network_is_the_projects_own() {
        let said = |policy: &SsrfPolicy, looked_up: Result<[u8; 4], &str>| {
            let looked_up = looked_up
                .map(|address| vec![IpAddr::from(address)])
                .map_err(str::to_string);
            let url = "https://db.example.com/query";
            allowed_addresses(url, "db.example.com", policy, looked_up).err()
        };
        let strangers = SsrfPolicy {
            opaque_errors: true,
            ..SsrfPolicy::default()
        };
        let hidden = Some("Data source host db.example.com could not be reached.".to_string());
        assert_eq!(said(&strangers, Err("no such host")), hidden);
        assert_eq!(said(&strangers, Ok([10, 0, 3, 7])), hidden);
        assert_eq!(said(&strangers, Ok([127, 0, 0, 1])), hidden);
        assert_eq!(said(&strangers, Ok([93, 184, 216, 34])), None);
        let own = SsrfPolicy {
            allow_private_networks: true,
            ..SsrfPolicy::default()
        };
        assert_eq!(
            said(&own, Err("no such host")).as_deref(),
            Some("Could not resolve data source host 'db.example.com': no such host")
        );
        assert_eq!(said(&own, Ok([10, 0, 3, 7])), None);
        assert_eq!(
            said(&own, Ok([127, 0, 0, 1])).as_deref(),
            Some("Data source target blocked by egress guard: a private, loopback, or link-local address is blocked")
        );
    }

    /// `#17558`: a database or an API on the machine that runs the containers, by the name that
    /// Docker gives this machine, is asked like one at any private address.
    #[tokio::test]
    async fn a_data_source_on_the_machine_that_runs_the_containers_is_asked_like_a_private_one() {
        let url = "http://host.docker.internal:9090/api/v1/query";
        let refusal = |blocks_private: bool, address: [u8; 4]| async move {
            let policy = SsrfPolicy::egress(blocks_private);
            let found = |_, _| async move { Ok(vec![IpAddr::from(address)]) };
            let asked = validate_url_looked_up_by(url, &policy, found).await;
            asked.err()
        };
        // Where Docker Desktop has it.
        let docker_desktop = [192, 168, 65, 254];
        assert_eq!(refusal(false, docker_desktop).await, None);
        let blocked = "Data source target blocked by egress guard: ";
        assert_eq!(
            refusal(true, docker_desktop).await,
            Some(format!(
                "{blocked}private host 'host.docker.internal' is blocked"
            ))
        );
        for never in [[127, 0, 0, 1], [169, 254, 169, 254]] {
            assert_eq!(
                refusal(false, never).await,
                Some(format!(
                    "{blocked}a private, loopback, or link-local address is blocked"
                ))
            );
        }
    }

    #[tokio::test]
    async fn network_ssrf_and_host_port_helpers_cover_error_and_fallback_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let strict = SsrfPolicy::default();
        let permissive = SsrfPolicy {
            allow_private_networks: true,
            allowlist: [
                ou_http_kit::AllowlistEntry::parse("127.0.0.1"),
                ou_http_kit::AllowlistEntry::parse("::1"),
            ]
            .into_iter()
            .flatten()
            .collect(),
            ..SsrfPolicy::default()
        };

        assert!(resolve_and_validate_url("not a url", &strict)
            .await
            .is_err());
        assert!(resolve_and_validate_url("data:text/plain,hello", &strict)
            .await
            .is_err());
        assert!(resolve_and_validate_url("custom://example.com/x", &strict)
            .await
            .is_err());
        assert!(resolve_and_validate_url("http://[::1]:8080/x", &strict)
            .await
            .is_err());
        let (_, v6_ips) = resolve_and_validate_url("http://[::1]:8080/x", &permissive).await?;
        assert_eq!(v6_ips.len(), 1);
        assert!(
            resolve_and_validate_url("http://no-such-host-r2-t3.invalid:80/", &permissive)
                .await
                .is_err()
        );

        assert!(resolve_and_validate_host("   ", 5432, &permissive)
            .await
            .is_err());
        let ips = resolve_and_validate_host("::1", 5432, &permissive).await?;
        assert_eq!(ips.len(), 1);
        let ips_v4 = resolve_and_validate_host("127.0.0.1", 5432, &permissive).await?;
        assert_eq!(ips_v4, vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);

        let empty_src = sample_source();
        assert!(required_http_url(&empty_src, "Prometheus").is_err());
        assert!(database_host_port(&empty_src, 5432).is_err());

        let mut url_src = sample_source();
        url_src.endpoint = "postgres://[::1]:5439/db".to_string();
        assert_eq!(
            database_host_port(&url_src, 5432)?,
            ("::1".to_string(), 5439)
        );
        url_src.endpoint = "db.internal:6432".to_string();
        assert_eq!(
            database_host_port(&url_src, 5432)?,
            ("db.internal".to_string(), 6432)
        );
        url_src.endpoint = "db.internal".to_string();
        assert_eq!(
            database_host_port(&url_src, 5432)?,
            ("db.internal".to_string(), 5432)
        );
        url_src.database_host = Some("override.internal".to_string());
        url_src.database_port = Some(7432);
        assert_eq!(
            database_host_port(&url_src, 5432)?,
            ("override.internal".to_string(), 7432)
        );

        // `first_answering`: empty slice, IO fallback to 2nd IP, non-IO short-circuit, all IO fail.
        let empty_err = first_answering::<u8, _, _>(&[], |_| async { Ok(1) }).await;
        assert!(matches!(empty_err, Err(sqlx::Error::PoolTimedOut)));

        let two_ips = [
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)),
        ];
        let ok = first_answering(&two_ips, |ip| async move {
            if ip == two_ips[0] {
                Err(sqlx::Error::Io(std::io::Error::new(
                    std::io::ErrorKind::ConnectionRefused,
                    "refused",
                )))
            } else {
                Ok(42u8)
            }
        })
        .await?;
        assert_eq!(ok, 42);

        let immediate = first_answering(&two_ips, |_| async {
            Err::<u8, _>(sqlx::Error::RowNotFound)
        })
        .await;
        assert!(matches!(immediate, Err(sqlx::Error::RowNotFound)));

        let all_fail = first_answering(&two_ips, |_| async {
            Err::<u8, _>(sqlx::Error::PoolTimedOut)
        })
        .await;
        assert!(matches!(all_fail, Err(sqlx::Error::PoolTimedOut)));

        Ok(())
    }

    #[test]
    fn auth_and_custom_headers_cover_edge_branches() -> Result<(), Box<dyn std::error::Error>> {
        let mut src = sample_source();
        src.api_token = Some("bad\x00token".to_string());
        assert!(build_auth_headers(&src).is_err());

        src.api_token = None;
        src.username = Some("alice".to_string());
        src.password = Some("pw".to_string());
        let h = build_auth_headers(&src)?;
        assert!(h.contains_key(header::AUTHORIZATION));

        src.custom_headers
            .insert("X-Bad\nName".to_string(), "v".to_string());
        assert!(build_custom_headers_only(&src).is_err());
        src.custom_headers.clear();
        src.custom_headers
            .insert("bad header".to_string(), "v".to_string());
        assert!(build_custom_headers_only(&src).is_err());
        src.custom_headers.clear();
        src.custom_headers
            .insert("X-Val".to_string(), "bad\x7fval".to_string());
        assert!(build_custom_headers_only(&src).is_err());

        assert!(decrypt_custom_headers(None, |s| s).is_empty());
        let from_str = decrypt_custom_headers(
            Some(json!(r#"{"X-A":"1"," ": "skip","X-N":null,"X-Num":2}"#)),
            |s| s,
        );
        assert_eq!(from_str.get("X-A").map(String::as_str), Some("1"));
        assert_eq!(from_str.get("X-Num").map(String::as_str), Some("2"));
        assert!(!from_str.contains_key("X-N"));
        let from_enc = decrypt_custom_headers(
            Some(json!({"_type": "Encrypted", "value": r#"{"X-Enc":"secret"}"#})),
            |s| s,
        );
        assert_eq!(from_enc.get("X-Enc").map(String::as_str), Some("secret"));

        Ok(())
    }
}
