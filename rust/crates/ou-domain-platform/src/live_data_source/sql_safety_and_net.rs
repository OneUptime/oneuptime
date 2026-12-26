//! Read-only SQL validation, macro expansion, SSRF-checked host resolution, and result formatting.

use super::*;
use crate::state::DataSourceRecord;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use chrono::{DateTime, TimeZone, Utc};
use ou_database_agent::statements::{
    beyond_one_select, has_balanced_parens, strip_sql_comments_and_literals_for_dialect,
    SqlReadOnlyDialect,
};
use ou_db_pg::sql_guard::{
    strip_postgres_comments_and_string_literals, strip_postgres_literals_and_comments,
};
use ou_http_kit::ssrf::{SsrfError, SsrfPolicy};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use url::Url;

// ============================================================================
// SqlQueryGuard (Port of Node's SqlQueryGuard.ts)
// ============================================================================

const FORBIDDEN_SQL_FUNCTIONS_ALWAYS: &[&str] = &[
    "pg_read_file",
    "pg_read_binary_file",
    "pg_ls_dir",
    "pg_stat_file",
    "pg_ls_logdir",
    "pg_ls_waldir",
    "pg_ls_archive_statusdir",
    "pg_ls_tmpdir",
    "lo_import",
    "lo_export",
    "lo_get",
    "lo_put",
    "lo_from_bytea",
    "lo_unlink",
    "dblink",
    "dblink_exec",
    "dblink_connect",
    "dblink_connect_u",
    "dblink_send_query",
    "load_file",
];

const FORBIDDEN_SQL_CALL_FUNCTIONS: &[&str] = &[
    "url",
    "remote",
    "remotesecure",
    "s3",
    "s3cluster",
    "gcs",
    "hdfs",
    "azureblobstorage",
    "file",
    "mysql",
    "postgresql",
    "jdbc",
    "odbc",
    "input",
    "executable",
];

const NOT_SINGLE_STATEMENT: &str = "Only a single SQL statement is allowed per query.";

/// Validates that `sql` is a single read-only SQL statement under the conservative
/// dialect-agnostic mode ([`SqlReadOnlyDialect::Generic`]).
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

    // For PostgreSQL (and conservative Generic mode), also verify with the shared
    // PostgreSQL lexical scanner in `ou_db_pg::sql_guard`:
    // 1. Re-check single-statement integrity under PostgreSQL `E'...'` backslash
    //    escape-string semantics so `E'\''` / `E'\\'` cannot desynchronize scanners.
    // 2. Scan with string literals blanked and quoted identifiers preserved so
    //    quoted server-side function calls like `"pg_read_file"('/etc/passwd')`
    //    or `pg_catalog."dblink"(...)` cannot evade the denylist.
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
        for &(_, end, word) in &extract_sql_words_with_spans(&pg_without_strings) {
            if !is_followed_by_optional_quote_and_open_paren(&pg_without_strings, end) {
                continue;
            }
            let lower = word.to_ascii_lowercase();
            if lower.starts_with("xp_") || lower.starts_with("sp_") {
                return Err(
                    "Query contains system stored procedures (sp_*/xp_*), which is not allowed in read-only data source queries."
                        .to_string(),
                );
            }
            if FORBIDDEN_SQL_FUNCTIONS_ALWAYS.contains(&lower.as_str()) {
                return Err(format!(
                    "Query contains a server-side function that is not allowed in read-only data source queries: {lower}."
                ));
            }
            if FORBIDDEN_SQL_CALL_FUNCTIONS.contains(&lower.as_str()) {
                return Err(format!(
                    "Query contains an external or filesystem function call that is not allowed in read-only data source queries: {lower}()."
                ));
            }
        }
    }

    Ok(first)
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
            ("$__startTime", start_date.to_rfc3339()),
            ("$__endTime", end_date.to_rfc3339()),
            ("$__rangeSeconds", range_secs.to_string()),
        ],
    )
}

/// Replaces Grafana PromQL interval macros (`$__rate_interval`, `$__interval`,
/// `$__range`, `$__range_s`, `$__range_ms`).
pub fn apply_grafana_interval_macros(
    query: &str,
    start_date: DateTime<Utc>,
    end_date: DateTime<Utc>,
    step_in_seconds: u64,
) -> String {
    let step = step_in_seconds.max(1);
    let rate_interval = step.saturating_mul(4).max(60);
    let range_secs = (end_date - start_date).num_seconds().max(1);
    let range_ms = (end_date - start_date).num_milliseconds().max(1);
    replace_macro_tokens(
        query,
        &[
            ("$__rate_interval", format!("{rate_interval}s")),
            ("$__interval_ms", (step * 1000).to_string()),
            ("$__interval", format!("{step}s")),
            ("$__range_ms", range_ms.to_string()),
            ("$__range_s", range_secs.to_string()),
            ("$__range", format!("{range_secs}s")),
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

pub(super) fn database_host_port(
    source: &DataSourceRecord,
    default_port: u16,
) -> Result<(String, u16), String> {
    if let Some(ref host) = source.database_host {
        let trimmed = host.trim();
        if !trimmed.is_empty() {
            return Ok((
                trimmed.to_string(),
                source.database_port.unwrap_or(default_port),
            ));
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
            return Ok((h.trim_matches(['[', ']']).to_string(), port));
        }
    }
    Ok((ep.to_string(), source.database_port.unwrap_or(default_port)))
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

pub(super) fn ensure_http_ok(status: u16, body: &[u8], label: &str) -> Result<(), String> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    let snippet = String::from_utf8_lossy(body);
    Err(format!(
        "{label} returned HTTP {status}: {}",
        truncate_chars(snippet.trim(), ERROR_TEXT_MAX_CHARS)
    ))
}

pub(super) fn build_url_with_query(base: &str, path: &str, params: &[(&str, String)]) -> String {
    let trimmed = base.trim_end_matches('/');
    let norm_path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    if params.is_empty() {
        format!("{trimmed}{norm_path}")
    } else {
        format!("{trimmed}{norm_path}?{}", encode_form_pairs(params))
    }
}

pub(super) fn encode_form_pairs(params: &[(&str, String)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in params {
        serializer.append_pair(k, v);
    }
    serializer.finish()
}

pub(super) fn default_step_in_seconds(start: DateTime<Utc>, end: DateTime<Utc>) -> u64 {
    let span_secs = (end - start).num_seconds().max(1);
    let step = (span_secs / TARGET_STEP_POINTS).max(1);
    u64::try_from(step).unwrap_or(60)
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

// ============================================================================
// Response Shapers (Prometheus, Loki, Elasticsearch, SQL / REST JSON Rows)
// ============================================================================

pub(super) fn assert_prometheus_success(body: &Value) -> Result<&Map<String, Value>, String> {
    let envelope = body.as_object().ok_or_else(|| {
        "Prometheus returned an unexpected response shape (expected a JSON object with a status field)."
            .to_string()
    })?;
    let status = envelope
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if status == "error" {
        let err_text = envelope
            .get("error")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown error");
        return Err(format!(
            "Prometheus query failed: {}",
            truncate_chars(err_text, ERROR_TEXT_MAX_CHARS)
        ));
    }
    if status != "success" {
        return Err(format!(
            "Prometheus returned an unexpected status: {}",
            truncate_chars(status, 100)
        ));
    }
    envelope
        .get("data")
        .and_then(Value::as_object)
        .ok_or_else(|| "Prometheus response is missing the data field.".to_string())
}

pub(super) fn metric_matches_series_labels(
    metric: Option<&Map<String, Value>>,
    series_labels: Option<&Map<String, Value>>,
) -> bool {
    let Some(expected) = series_labels else {
        return true;
    };
    if expected.is_empty() {
        return true;
    }
    let Some(actual) = metric else {
        return false;
    };
    expected.iter().all(|(k, v)| {
        let expected_str = v.as_str().unwrap_or("");
        actual.get(k).and_then(Value::as_str) == Some(expected_str)
    })
}

pub(super) fn parse_prom_sample(pair: &Value) -> Option<(DateTime<Utc>, f64)> {
    let arr = pair.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let ts_secs = arr[0]
        .as_f64()
        .or_else(|| arr[0].as_str().and_then(|s| s.parse::<f64>().ok()))?;
    let val = arr[1]
        .as_f64()
        .or_else(|| arr[1].as_str().and_then(|s| s.parse::<f64>().ok()))?;
    if !ts_secs.is_finite() || !val.is_finite() {
        return None;
    }
    let ts_ms = (ts_secs * 1000.0).round() as i64;
    let dt = Utc.timestamp_millis_opt(ts_ms).single()?;
    Some((dt, val))
}

/// Converts a Prometheus `metric` label map into `AggregatedModel.attributes`,
/// matching Node's `PrometheusConnector.metricToAttributes`:
/// strips `__name__`; when stripping `__name__` leaves no other labels but
/// `__name__` was non-empty, keeps `{ "__name__": metricName }` so the series
/// still has a readable title; otherwise returns `None`.
pub(super) fn prometheus_metric_to_attributes(
    metric: Option<&Map<String, Value>>,
) -> Option<Map<String, Value>> {
    let labels = metric?;
    let mut attrs = Map::new();
    for (k, v) in labels {
        if k == "__name__" {
            continue;
        }
        let s = match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        attrs.insert(k.clone(), Value::String(s));
    }
    if !attrs.is_empty() {
        return Some(attrs);
    }
    if let Some(name) = labels
        .get("__name__")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        attrs.insert("__name__".to_string(), Value::String(name.to_string()));
        return Some(attrs);
    }
    None
}

pub(super) fn parse_prometheus_range_series(
    data: &Map<String, Value>,
    series_labels: Option<&Map<String, Value>>,
    max_series: usize,
    max_points: usize,
) -> Result<Value, String> {
    let result_type = data
        .get("resultType")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let result = data
        .get("result")
        .ok_or_else(|| "Prometheus data missing result field.".to_string())?;

    let mut points: Vec<Value> = Vec::new();
    let mut truncated = false;
    match result_type {
        "matrix" => {
            let items = result
                .as_array()
                .ok_or_else(|| "Prometheus matrix result must be an array.".to_string())?;
            let mut series_count = 0usize;
            for item in items {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let metric = obj.get("metric").and_then(Value::as_object);
                if !metric_matches_series_labels(metric, series_labels) {
                    continue;
                }
                if series_count >= max_series {
                    truncated = true;
                    break;
                }
                series_count += 1;
                let attrs = prometheus_metric_to_attributes(metric);
                let Some(values) = obj.get("values").and_then(Value::as_array) else {
                    continue;
                };
                for pair in values {
                    if points.len() >= max_points {
                        truncated = true;
                        break;
                    }
                    let Some((dt, val)) = parse_prom_sample(pair) else {
                        continue;
                    };
                    let mut row = Map::new();
                    row.insert("timestamp".to_string(), json!(dt.to_rfc3339()));
                    row.insert("value".to_string(), json!(val));
                    if let Some(ref a) = attrs {
                        row.insert("attributes".to_string(), Value::Object(a.clone()));
                    }
                    points.push(Value::Object(row));
                }
                if points.len() >= max_points {
                    break;
                }
            }
        }
        "vector" => {
            let items = result
                .as_array()
                .ok_or_else(|| "Prometheus vector result must be an array.".to_string())?;
            let mut series_count = 0usize;
            for item in items {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let metric = obj.get("metric").and_then(Value::as_object);
                if !metric_matches_series_labels(metric, series_labels) {
                    continue;
                }
                if series_count >= max_series || points.len() >= max_points {
                    truncated = true;
                    break;
                }
                series_count += 1;
                let Some(pair) = obj.get("value") else {
                    continue;
                };
                let Some((dt, val)) = parse_prom_sample(pair) else {
                    continue;
                };
                let mut row = Map::new();
                row.insert("timestamp".to_string(), json!(dt.to_rfc3339()));
                row.insert("value".to_string(), json!(val));
                if let Some(attrs) = prometheus_metric_to_attributes(metric) {
                    row.insert("attributes".to_string(), Value::Object(attrs));
                }
                points.push(Value::Object(row));
            }
        }
        "scalar" => {
            if let Some((dt, val)) = parse_prom_sample(result) {
                points.push(json!({
                    "timestamp": dt.to_rfc3339(),
                    "value": val,
                }));
            }
        }
        other => {
            return Err(format!(
                "Unsupported Prometheus resultType for TimeSeries: {other}"
            ))
        }
    }

    Ok(json!({
        "data": points,
        "truncated": truncated,
    }))
}

pub(super) fn parse_prometheus_instant_table(
    data: &Map<String, Value>,
    series_labels: Option<&Map<String, Value>>,
    max_rows: usize,
) -> Result<Value, String> {
    let result_type = data
        .get("resultType")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let result = data
        .get("result")
        .ok_or_else(|| "Prometheus data missing result field.".to_string())?;

    let mut rows: Vec<Value> = Vec::new();
    match result_type {
        "vector" => {
            let items = result
                .as_array()
                .ok_or_else(|| "Prometheus vector result must be an array.".to_string())?;
            for item in items {
                if rows.len() >= max_rows {
                    break;
                }
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let metric = obj.get("metric").and_then(Value::as_object);
                if !metric_matches_series_labels(metric, series_labels) {
                    continue;
                }
                let Some((dt, val)) = obj.get("value").and_then(parse_prom_sample) else {
                    continue;
                };
                let mut row = Map::new();
                if let Some(labels) = metric {
                    for (k, v) in labels {
                        row.insert(k.clone(), v.clone());
                    }
                }
                row.insert("timestamp".to_string(), json!(dt.to_rfc3339()));
                row.insert("value".to_string(), json!(val));
                rows.push(Value::Object(row));
            }
        }
        "matrix" => {
            let items = result
                .as_array()
                .ok_or_else(|| "Prometheus matrix result must be an array.".to_string())?;
            for item in items {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let metric = obj.get("metric").and_then(Value::as_object);
                if !metric_matches_series_labels(metric, series_labels) {
                    continue;
                }
                let Some(values) = obj.get("values").and_then(Value::as_array) else {
                    continue;
                };
                for pair in values {
                    if rows.len() >= max_rows {
                        break;
                    }
                    let Some((dt, val)) = parse_prom_sample(pair) else {
                        continue;
                    };
                    let mut row = Map::new();
                    if let Some(labels) = metric {
                        for (k, v) in labels {
                            row.insert(k.clone(), v.clone());
                        }
                    }
                    row.insert("timestamp".to_string(), json!(dt.to_rfc3339()));
                    row.insert("value".to_string(), json!(val));
                    rows.push(Value::Object(row));
                }
                if rows.len() >= max_rows {
                    break;
                }
            }
        }
        "scalar" => {
            if let Some((dt, val)) = parse_prom_sample(result) {
                rows.push(json!({
                    "timestamp": dt.to_rfc3339(),
                    "value": val,
                }));
            }
        }
        other => {
            return Err(format!(
                "Unsupported Prometheus resultType for Table: {other}"
            ))
        }
    }

    Ok(shape_json_rows_to_table(&rows, max_rows))
}

pub(super) fn parse_loki_streams_table(
    data: &Map<String, Value>,
    max_rows: usize,
) -> Result<Value, String> {
    let items = data
        .get("result")
        .and_then(Value::as_array)
        .ok_or_else(|| "Loki streams result must be an array.".to_string())?;
    let mut rows = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let stream = obj.get("stream").and_then(Value::as_object);
        let Some(values) = obj.get("values").and_then(Value::as_array) else {
            continue;
        };
        for pair in values {
            if rows.len() >= max_rows {
                break;
            }
            let Some(arr) = pair.as_array() else {
                continue;
            };
            if arr.len() < 2 {
                continue;
            }
            let ts_ns = arr[0]
                .as_str()
                .and_then(|s| s.trim().parse::<i128>().ok())
                .or_else(|| arr[0].as_i64().map(i128::from));
            let ts_str = ts_ns
                .and_then(|ns| i64::try_from(ns / 1_000_000).ok())
                .and_then(|ms| Utc.timestamp_millis_opt(ms).single())
                .map(|dt| dt.to_rfc3339())
                .unwrap_or_default();
            let line = arr[1].as_str().unwrap_or_default();
            let mut row = Map::new();
            row.insert("timestamp".to_string(), json!(ts_str));
            row.insert("line".to_string(), json!(line));
            if let Some(labels) = stream {
                for (k, v) in labels {
                    if k != "timestamp" && k != "line" {
                        row.insert(k.clone(), v.clone());
                    }
                }
            }
            rows.push(Value::Object(row));
        }
        if rows.len() >= max_rows {
            break;
        }
    }
    Ok(shape_json_rows_to_table(&rows, max_rows))
}

pub(super) fn parse_elasticsearch_table(parsed: &Value, max_rows: usize) -> Value {
    let hits = parsed
        .get("hits")
        .and_then(|h| h.get("hits"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let rows: Vec<Value> = hits
        .into_iter()
        .take(max_rows)
        .filter_map(|hit| hit.get("_source").cloned().filter(Value::is_object))
        .collect();
    shape_json_rows_to_table(&rows, max_rows)
}

pub(super) fn parse_elasticsearch_time_series(
    parsed: &Value,
    max_series: usize,
    max_points: usize,
) -> Result<Value, String> {
    let aggs = parsed
        .get("aggregations")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            "Elasticsearch response contains no aggregations; chart queries require a date_histogram aggregation."
                .to_string()
        })?;
    let mut points = Vec::new();
    let mut series_seen = BTreeSet::new();
    let mut truncated = false;
    collect_es_buckets(
        aggs,
        None,
        &mut series_seen,
        max_series,
        max_points,
        &mut points,
        &mut truncated,
    );
    Ok(json!({
        "data": points,
        "truncated": truncated,
    }))
}

pub(super) fn collect_es_buckets(
    aggs: &Map<String, Value>,
    series_label: Option<&str>,
    series_seen: &mut BTreeSet<String>,
    max_series: usize,
    max_points: usize,
    points: &mut Vec<Value>,
    truncated: &mut bool,
) {
    for (agg_name, agg_val) in aggs {
        if points.len() >= max_points {
            *truncated = true;
            return;
        }
        let Some(agg_obj) = agg_val.as_object() else {
            continue;
        };
        let Some(buckets) = agg_obj.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        for bucket in buckets {
            if points.len() >= max_points {
                *truncated = true;
                return;
            }
            let Some(b_obj) = bucket.as_object() else {
                continue;
            };
            let key_as_string = b_obj.get("key_as_string").and_then(Value::as_str);
            let key_ms = b_obj.get("key").and_then(Value::as_i64);
            let is_date_bucket = key_as_string
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .is_some()
                || (key_as_string.is_some() && key_ms.is_some());

            if is_date_bucket {
                let ts = key_as_string
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|d| d.with_timezone(&Utc))
                    .or_else(|| key_ms.and_then(|ms| Utc.timestamp_millis_opt(ms).single()));
                let Some(dt) = ts else {
                    continue;
                };
                // Pick numeric sub-aggregation value, falling back to `doc_count`.
                let value = b_obj
                    .iter()
                    .find_map(|(k, v)| {
                        if matches!(k.as_str(), "key" | "key_as_string" | "doc_count") {
                            return None;
                        }
                        v.get("value").and_then(coerce_finite_f64)
                    })
                    .or_else(|| b_obj.get("doc_count").and_then(coerce_finite_f64));
                let Some(num) = value else {
                    continue;
                };
                let series_key = series_label.unwrap_or(agg_name).to_string();
                if !series_seen.contains(&series_key) {
                    if series_seen.len() >= max_series {
                        *truncated = true;
                        continue;
                    }
                    series_seen.insert(series_key.clone());
                }
                let mut row = Map::new();
                row.insert("timestamp".to_string(), json!(dt.to_rfc3339()));
                row.insert("value".to_string(), json!(num));
                if let Some(label) = series_label {
                    let mut attrs = Map::new();
                    attrs.insert("series".to_string(), json!(label));
                    row.insert("attributes".to_string(), Value::Object(attrs));
                }
                points.push(Value::Object(row));
            } else if let Some(term_key) = b_obj.get("key").and_then(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            }) {
                // Nested terms bucket: recurse into sub-aggregations with `series_label = term_key`.
                collect_es_buckets(
                    b_obj,
                    Some(&term_key),
                    series_seen,
                    max_series,
                    max_points,
                    points,
                    truncated,
                );
            }
        }
    }
}

pub(super) fn traverse_json_path<'a>(root: &'a Value, path: &str) -> Result<&'a Value, String> {
    let mut cur = root;
    for segment in path.split('.').map(str::trim).filter(|s| !s.is_empty()) {
        cur = match cur {
            Value::Object(map) => map
                .get(segment)
                .ok_or_else(|| format!("Field '{segment}' not found along rowsPath '{path}'."))?,
            Value::Array(arr) => {
                let idx: usize = segment.parse().map_err(|_| {
                    format!("Expected numeric array index at '{segment}' in rowsPath '{path}'.")
                })?;
                arr.get(idx).ok_or_else(|| {
                    format!("Array index {idx} out of bounds in rowsPath '{path}'.")
                })?
            }
            _ => {
                return Err(format!(
                    "Cannot traverse '{segment}' in rowsPath '{path}' on a scalar JSON value."
                ))
            }
        };
    }
    Ok(cur)
}

pub(super) fn shape_json_rows_to_table(rows: &[Value], max_rows: usize) -> Value {
    let truncated = rows.len() > max_rows;
    let slice = &rows[..rows.len().min(max_rows)];
    let mut col_names: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut normalized_rows: Vec<Value> = Vec::with_capacity(slice.len());

    for item in slice {
        if let Some(obj) = item.as_object() {
            for k in obj.keys() {
                if seen.len() < DEFAULT_MAX_TABLE_COLUMNS && seen.insert(k.clone()) {
                    col_names.push(k.clone());
                }
            }
            normalized_rows.push(Value::Object(obj.clone()));
        } else {
            if seen.insert("value".to_string()) {
                col_names.push("value".to_string());
            }
            normalized_rows.push(json!({ "value": item }));
        }
    }

    let columns: Vec<Value> = col_names
        .iter()
        .map(|name| json!({ "name": name, "type": "string" }))
        .collect();

    json!({
        "columns": columns,
        "rows": normalized_rows,
        "truncated": truncated,
    })
}

pub(super) fn shape_json_rows_to_time_series(
    rows: &[Value],
    ts_field: Option<&str>,
    val_field: Option<&str>,
    series_field: Option<&str>,
    label_fields: &[String],
    max_rows: usize,
) -> Result<Value, String> {
    let truncated = rows.len() > max_rows;
    let mut points = Vec::new();
    for item in rows.iter().take(max_rows) {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let (ts_key, ts_val) = match ts_field {
            Some(k) => (k, obj.get(k)),
            None => ["timestamp", "time", "ts", "date", "createdAt", "created_at"]
                .iter()
                .find_map(|k| obj.get(*k).map(|v| (*k, Some(v))))
                .unwrap_or(("timestamp", None)),
        };
        let (val_key, val_raw) = match val_field {
            Some(k) => (k, obj.get(k)),
            None => ["value", "val", "count", "metric", "total"]
                .iter()
                .find_map(|k| obj.get(*k).map(|v| (*k, Some(v))))
                .unwrap_or(("value", None)),
        };

        let Some(dt) = ts_val.and_then(parse_flexible_timestamp) else {
            continue;
        };
        let Some(num) = val_raw.and_then(coerce_finite_f64) else {
            continue;
        };

        let mut row = Map::new();
        row.insert("timestamp".to_string(), json!(dt.to_rfc3339()));
        row.insert("value".to_string(), json!(num));
        let mut attrs = Map::new();
        if let Some(sf) = series_field {
            if let Some(sv) = obj.get(sf) {
                attrs.insert("series".to_string(), sv.clone());
            }
        }
        if !label_fields.is_empty() {
            for lf in label_fields {
                if let Some(lv) = obj.get(lf) {
                    attrs.insert(lf.clone(), lv.clone());
                }
            }
        } else {
            for (k, v) in obj {
                if k != ts_key
                    && k != val_key
                    && k != "timestamp"
                    && k != "value"
                    && series_field != Some(k.as_str())
                {
                    attrs.insert(k.clone(), v.clone());
                }
            }
        }
        if !attrs.is_empty() {
            row.insert("attributes".to_string(), Value::Object(attrs));
        }
        points.push(Value::Object(row));
    }
    Ok(json!({
        "data": points,
        "truncated": truncated,
    }))
}

pub(super) fn parse_flexible_timestamp(val: &Value) -> Option<DateTime<Utc>> {
    match val {
        Value::String(s) => {
            let trimmed = s.trim();
            if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
                return Some(dt.with_timezone(&Utc));
            }
            if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S") {
                return Some(DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc));
            }
            if let Ok(naive) =
                chrono::NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S%.f")
            {
                return Some(DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc));
            }
            if let Ok(num) = trimmed.parse::<f64>() {
                return parse_epoch_number(num);
            }
            None
        }
        Value::Number(n) => n.as_f64().and_then(parse_epoch_number),
        _ => None,
    }
}

pub(super) fn parse_epoch_number(num: f64) -> Option<DateTime<Utc>> {
    if !num.is_finite() {
        return None;
    }
    let ms = if num.abs() >= 1e12 {
        num.round() as i64
    } else {
        (num * 1000.0).round() as i64
    };
    Utc.timestamp_millis_opt(ms).single()
}

pub(super) fn coerce_finite_f64(val: &Value) -> Option<f64> {
    match val {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|f| f.is_finite()),
        _ => None,
    }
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
        assert!(es.contains("2026-01-01T00:00:00+00:00"));
        assert!(es.contains("$__rangeSeconds_extra"));
        assert_eq!(format_unix_seconds(start), start.timestamp().to_string());
        assert!(format_unix_seconds(end).ends_with(".250"));
        assert_eq!(
            build_url_with_query("https://example.com/", "api/v1/query", &[]),
            "https://example.com/api/v1/query"
        );
        assert_eq!(
            build_url_with_query("https://example.com", "/q", &[("a", "1 2".to_string())]),
            "https://example.com/q?a=1+2"
        );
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
    fn auth_headers_prometheus_loki_es_and_json_shapers_cover_edge_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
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

        // Prometheus envelope & series shaping edge cases.
        assert!(assert_prometheus_success(&json!("not-object")).is_err());
        assert!(assert_prometheus_success(&json!({"status": "error", "error": ""})).is_err());
        assert!(assert_prometheus_success(&json!({"status": "partial"})).is_err());
        assert!(assert_prometheus_success(&json!({"status": "success"})).is_err());

        let expected = json!({"env": "prod"})
            .as_object()
            .cloned()
            .ok_or("expected map")?;
        assert!(!metric_matches_series_labels(None, Some(&expected)));
        assert!(metric_matches_series_labels(None, Some(&Map::new())));
        assert!(parse_prom_sample(&json!([1])).is_none());
        assert!(parse_prom_sample(&json!(["1700000000", "NaN"])).is_none());

        let name_only = json!({"__name__": "up"}).as_object().cloned();
        assert_eq!(
            prometheus_metric_to_attributes(name_only.as_ref()).and_then(|m| m
                .get("__name__")
                .and_then(Value::as_str)
                .map(str::to_string)),
            Some("up".to_string())
        );
        let non_str_lbl = json!({"__name__": "up", "code": 200}).as_object().cloned();
        assert_eq!(
            prometheus_metric_to_attributes(non_str_lbl.as_ref())
                .and_then(|m| m.get("code").and_then(Value::as_str).map(str::to_string)),
            Some("200".to_string())
        );
        assert!(prometheus_metric_to_attributes(Some(&Map::new())).is_none());

        let range_matrix = json!({
            "resultType": "matrix",
            "result": [
                "not-obj",
                {"metric": {"env": "staging"}, "values": [[1700000000, "1"]]},
                {"metric": {"env": "prod"}, "values": [[1700000000, "1"], [1700000060, "2"]]},
                {"metric": {"env": "prod"}, "values": [[1700000120, "3"]]}
            ]
        });
        let range_out = parse_prometheus_range_series(
            range_matrix.as_object().ok_or("obj")?,
            Some(&expected),
            1,
            1,
        )?;
        assert_eq!(range_out["truncated"], json!(true));
        assert_eq!(range_out["data"].as_array().map(Vec::len), Some(1));

        let range_vec = json!({
            "resultType": "vector",
            "result": [
                "skip",
                {"metric": {"env": "staging"}, "value": [1700000000, "1"]},
                {"metric": {"env": "prod"}, "value": [1700000000, "5"]},
                {"metric": {"env": "prod"}, "value": [1700000060, "6"]}
            ]
        });
        let vec_out = parse_prometheus_range_series(
            range_vec.as_object().ok_or("obj")?,
            Some(&expected),
            1,
            10,
        )?;
        assert_eq!(vec_out["truncated"], json!(true));

        let scalar_data = json!({"resultType": "scalar", "result": [1700000000, "9"]});
        let scalar_out =
            parse_prometheus_range_series(scalar_data.as_object().ok_or("obj")?, None, 10, 10)?;
        assert_eq!(scalar_out["data"].as_array().map(Vec::len), Some(1));
        assert!(parse_prometheus_range_series(
            json!({"resultType": "string", "result": []})
                .as_object()
                .ok_or("obj")?,
            None,
            10,
            10
        )
        .is_err());

        let tbl_mat = parse_prometheus_instant_table(
            range_matrix.as_object().ok_or("obj")?,
            Some(&expected),
            1,
        )?;
        assert_eq!(tbl_mat["rows"].as_array().map(Vec::len), Some(1));
        let tbl_vec = parse_prometheus_instant_table(
            range_vec.as_object().ok_or("obj")?,
            Some(&expected),
            1,
        )?;
        assert_eq!(tbl_vec["rows"].as_array().map(Vec::len), Some(1));
        let tbl_scalar =
            parse_prometheus_instant_table(scalar_data.as_object().ok_or("obj")?, None, 5)?;
        assert_eq!(tbl_scalar["rows"].as_array().map(Vec::len), Some(1));
        assert!(parse_prometheus_instant_table(
            json!({"resultType": "string", "result": []})
                .as_object()
                .ok_or("obj")?,
            None,
            5
        )
        .is_err());

        // Loki streams table edge cases.
        assert!(
            parse_loki_streams_table(json!({"result": "bad"}).as_object().ok_or("obj")?, 10)
                .is_err()
        );
        let loki = parse_loki_streams_table(
            json!({
                "result": [
                    "bad",
                    {"stream": {"app": "api", "line": "ignored", "timestamp": "ignored"}, "values": [
                        "bad-pair",
                        ["only-one"],
                        [1700000000000000000i64, "hello"],
                        ["1700000001000000000", "second"]
                    ]}
                ]
            })
            .as_object()
            .ok_or("obj")?,
            1,
        )?;
        assert_eq!(loki["rows"].as_array().map(Vec::len), Some(1));

        // Elasticsearch time series edge cases (nested terms, sub-agg value, max_series/max_points).
        assert!(parse_elasticsearch_time_series(&json!({}), 5, 10).is_err());
        let es_ts = parse_elasticsearch_time_series(
            &json!({
                "aggregations": {
                    "not_obj": 1,
                    "no_buckets": {},
                    "by_status": {
                        "buckets": [
                            "bad-bucket",
                            {
                                "key": 200,
                                "over_time": {
                                    "buckets": [
                                        {"key": 1700000000000i64, "key_as_string": "not-rfc3339", "avg_ms": {"value": 12.5}},
                                        {"key": 1700000060000i64, "key_as_string": "2023-11-14T22:14:20Z", "doc_count": 3}
                                    ]
                                }
                            },
                            {
                                "key": "500",
                                "over_time": {
                                    "buckets": [
                                        {"key": 1700000000000i64, "key_as_string": "2023-11-14T22:13:20Z", "doc_count": 1}
                                    ]
                                }
                            }
                        ]
                    }
                }
            }),
            1,
            2,
        )?;
        assert_eq!(es_ts["truncated"], json!(true));
        assert_eq!(es_ts["data"].as_array().map(Vec::len), Some(2));

        // JSON path traversal, table/time-series shaping, timestamps, decrypt_custom_headers.
        let nested = json!({"items": [{"v": 10}, "scalar"]});
        assert_eq!(traverse_json_path(&nested, "items.0.v")?, &json!(10));
        assert!(traverse_json_path(&nested, "items.abc").is_err());
        assert!(traverse_json_path(&nested, "items.9").is_err());
        assert!(traverse_json_path(&nested, "items.1.x").is_err());
        assert!(traverse_json_path(&nested, "missing").is_err());

        let scalar_tbl = shape_json_rows_to_table(&[json!(1), json!(2)], 1);
        assert_eq!(scalar_tbl["truncated"], json!(true));
        assert_eq!(scalar_tbl["rows"][0]["value"], json!(1));

        let ts_rows = vec![
            json!("skip"),
            json!({"created_at": "2026-01-01 00:00:00", "count": "4", "env": "prod", "svc": "api"}),
            json!({"ts": "2026-01-01 00:01:00.500", "total": 5, "svc": "web"}),
            json!({"timestamp": "1700000000000", "value": 6}),
            json!({"timestamp": 1700000000, "value": 7}),
            json!({"timestamp": "bad", "value": 8}),
            json!({"timestamp": true, "value": 9}),
            json!({"timestamp": 1700000000, "value": true}),
        ];
        let ts_explicit = shape_json_rows_to_time_series(
            &ts_rows,
            Some("created_at"),
            Some("count"),
            Some("svc"),
            &["env".to_string()],
            10,
        )?;
        assert_eq!(ts_explicit["data"].as_array().map(Vec::len), Some(1));
        let ts_auto = shape_json_rows_to_time_series(&ts_rows, None, None, None, &[], 10)?;
        assert_eq!(ts_auto["data"].as_array().map(Vec::len), Some(4));
        assert!(parse_epoch_number(f64::NAN).is_none());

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
