//! Read-only datastore, queue, fleet, TLS and log probes for the support bundle
//! (`GET` & `POST /api/admin/health/support-bundle`, #15899), matching the Node
//! release's `App/API/AdminHealth.ts` and `App/API/AdminHealthProbes.ts`.
//!
//! Every probe is read-only, works on both Community and Enterprise editions
//! without depending on `ee/`, scrubs credentials defensively, and degrades
//! gracefully on single-node or unavailable datastores.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_cache::ValkeyCacheBackend;
use ou_db_ch::ClickHouseClient;
use ou_jobs::{PgJobQueue, QueueLivenessSnapshot, OVERDUE_SCHEDULED_JOB_AFTER};
use regex_automata::meta::Regex;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row as _};

use crate::clickhouse_retention::read_retention_backlog;
use crate::AdminState;

mod diagnostics;
mod logs_and_queues;
#[cfg(test)]
mod tests;

pub use diagnostics::{
    clickhouse_diagnostics, clickhouse_telemetry_ingestion, global_probes_behind_section,
    postgres_cluster_health, postgres_diagnostics, postgres_session_diagnostics,
    probe_fleet_diagnostics, tls_certificates_summary,
};
pub use logs_and_queues::{diagnostic_logs, queue_diagnostics, redact_failed_job};

/// All 13 background job queues in Node's `SUPPORT_QUEUE_NAMES` order.
pub const SUPPORT_QUEUE_NAMES: [&str; 13] = [
    "Workflow",
    "Worker",
    "WorkerCritical",
    "WorkerNotifications",
    "Telemetry",
    "MonitorIngest",
    "TelemetryMonitorEvaluation",
    "SessionReplay",
    "Runbook",
    "MarketingEvent",
    "AIInvestigation",
    "RecordCreatedFollowUp",
    "AuditLogWrite",
];

/// Caps for failed-job detail per queue (`MAX_FAILED_JOBS_PER_QUEUE`, etc.).
pub const MAX_FAILED_JOBS_PER_QUEUE: i64 = 25;
const MAX_FAILED_REASON_LENGTH: usize = 2000;
const MAX_STACK_TRACE_LENGTH: usize = 8000;
const MAX_JOB_LOG_LINES: usize = 200;
const MAX_JOB_LOG_LINE_LENGTH: usize = 2000;
const MAX_JOB_VALUE_BYTES: usize = 32_768;
const QUEUE_JOB_NAME_MAX_LENGTH: usize = 120;
const QUEUE_JOB_NAME_ID_MARK: &str = "<id>";

/// ClickHouse diagnostic query execution cap (seconds).
const CH_QUERY_TIMEOUT_SECONDS: u64 = 10;
const CH_MESSAGE_MAX_LENGTH: usize = 500;
/// ClickHouse reports UInt64 max (~18.4 EB) as free/total space on unbounded S3 disks.
const REMOTE_UNBOUNDED_SPACE_THRESHOLD: f64 = 1e18;

/// Postgres server log tail caps (`PG_LOG_TAIL_BYTES`, `PG_LOG_TAIL_MAX_LINES`).
const PG_LOG_TAIL_BYTES: i64 = 65_536;
const PG_LOG_TAIL_MAX_LINES: usize = 400;

/// Fleet application log constants (`FleetLog.ts`, `FleetLogStream.ts`).
pub const SUPPORT_BUNDLE_LOG_LINES_PER_ROLE: usize = 300;
const FLEET_LOG_KEPT_FOR_HOURS: i64 = 24;
const FLEET_LOG_KEPT_FOR_MS: i64 = FLEET_LOG_KEPT_FOR_HOURS * 60 * 60 * 1000;
const FLEET_LOG_STREAM_PREFIX: &str = "fleet-logs";
const FLEET_LOG_REPLICAS_KEY: &str = "fleet-logs-replicas";
const FLEET_LOG_READ_PAGE_SIZE: usize = 500;
const FLEET_LOG_MAX_ENTRIES_PER_STREAM: usize = 4000;
const FLEET_LOG_MAX_MESSAGE_LENGTH: usize = 2000;
const FLEET_LOG_MAX_STACK_LENGTH: usize = 4000;
const FLEET_LOG_MAX_REPLICA_LENGTH: usize = 255;

/// Fleet roles in Node's `FLEET_ROLES` order.
const FLEET_ROLES: [&str; 7] = [
    "app",
    "worker",
    "ingest",
    "telemetry-writer",
    "status-page",
    "probe",
    "runner",
];

/// Default repeated failure threshold for TLS certificate summary (`DEFAULT_REPEATED_FAILURE_THRESHOLD`).
const TLS_REPEATED_FAILURE_THRESHOLD: i64 = 3;
const DAY_IN_MS: i64 = 24 * 60 * 60 * 1000;

/// Exact note from Node `AdminHealthProbes.ts::getDiagnosticLogs`.
pub const CONTAINER_LOGS_NOTE: &str = "Every line a container printed — each OneUptime process's below WARN, and the Postgres / ClickHouse / Valkey containers' — cannot be read from inside the app process (it has no Docker socket or Kubernetes API access). Use `kubectl logs <pod>` (Kubernetes) or `docker compose logs <service>` (Docker Compose). The sections above are the closest in-app equivalents.";

const CLICKHOUSE_LOGS_NOTE: &str = "Recent ClickHouse errors and (when enabled) server log lines. For the full container log use `kubectl logs` / `docker logs` on the ClickHouse pod.";
const REDIS_LOGS_NOTE: &str = "Valkey server log files are not reachable over the Redis protocol. Showing SLOWLOG and INFO counters instead — use `kubectl logs` / `docker logs` on the Valkey container for the full server log.";
const PG_LOGS_OFF_NOTE: &str = "Postgres is not writing server logs to a file on this instance (logging_collector is off). Turn on logging_collector with log_destination='stderr' or 'csvlog' to surface them here, or read them with `kubectl logs` / `docker logs` on the Postgres container.";
const PG_LOGS_ERROR_NOTE: &str = "Could not read the Postgres server log file (needs superuser / pg_read_server_files and logging_collector=on). Use `kubectl logs` / `docker logs` on the Postgres container instead.";

/// Telemetry signals tracked by `clickhouseTelemetryIngestion` (`TELEMETRY_INGESTION_SIGNALS`).
const TELEMETRY_INGESTION_SIGNALS: [(&str, &str, &str); 3] = [
    ("Logs", "LogItemV3", "time"),
    ("Metrics", "MetricItemV3", "time"),
    ("Traces", "SpanItemV3", "startTime"),
];

// ---------------------------------------------------------------------------
// Shared formatting & redaction helpers
// ---------------------------------------------------------------------------

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn js_number(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

fn to_number_or_null(value: &Value) -> Value {
    match value {
        Value::Number(number) => number.as_f64().map_or(Value::Null, js_number),
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Value::Null
            } else {
                trimmed.parse::<f64>().ok().map_or(Value::Null, js_number)
            }
        }
        Value::Bool(flag) => js_number(f64::from(u8::from(*flag))),
        _ => Value::Null,
    }
}

fn number_of(value: &Value) -> Option<f64> {
    to_number_or_null(value).as_f64()
}

fn parse_time(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    DateTime::parse_from_rfc3339(trimmed)
        .map(|at| at.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S%.f")
                .ok()
                .map(|naive| naive.and_utc())
        })
}

fn to_iso_or_null(value: &Value) -> Value {
    let Some(raw) = value.as_str().filter(|raw| !raw.is_empty()) else {
        return Value::Null;
    };
    if raw.starts_with("1970-01-01") {
        return Value::Null;
    }
    parse_time(raw).map_or(Value::Null, |at| Value::String(iso(at)))
}

fn clip_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn truncate_fleet_text(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        format!("{}… (truncated)", clip_chars(text, max))
    }
}

fn literal(value: &str) -> String {
    value.replace('\'', "''")
}

fn quote_ch_identifier(value: &str) -> String {
    format!("`{}`", value.replace('`', "``"))
}

fn normalize_host_label(host: &str) -> String {
    host.split('.')
        .next()
        .filter(|label| !label.is_empty())
        .unwrap_or(host)
        .to_lowercase()
}

fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn pg_num(row: &PgRow, column: &str) -> Value {
    row.try_get::<Option<f64>, _>(column)
        .ok()
        .flatten()
        .map_or(Value::Null, js_number)
}

fn pg_text(row: &PgRow, column: &str) -> Value {
    row.try_get::<Option<String>, _>(column)
        .ok()
        .flatten()
        .filter(|text| !text.is_empty())
        .map_or(Value::Null, Value::String)
}

fn pg_bool(row: &PgRow, column: &str) -> bool {
    row.try_get::<Option<bool>, _>(column)
        .ok()
        .flatten()
        .unwrap_or(false)
}

fn pg_iso(row: &PgRow, column: &str) -> Value {
    row.try_get::<Option<DateTime<Utc>>, _>(column)
        .ok()
        .flatten()
        .map_or(Value::Null, |at| to_iso_or_null(&Value::String(iso(at))))
}

fn put(result: &mut Value, key: &str, found: Option<Value>) {
    let kept = result[key].take();
    result[key] = found.unwrap_or(kept);
}

// ---------------------------------------------------------------------------
// Secret scrubbing (Node's `redactDefaultExpression`, `redactDdlSecrets`,
// `scrubSecretsFromText`, `scrubSecretsFromMessage`, `scrubClickhouseDiskPath`)
// ---------------------------------------------------------------------------

struct RedactionPatterns {
    single_quoted_literal: Regex,
    user_password: Regex,
    user_password_in_list: Regex,
    s3_secret_key: Regex,
    s3_session_token: Regex,
    azure_account_key: Regex,
    table_function_password: Regex,
    database_engine_password: Regex,
    remote_password: Regex,
    credential_setting: Regex,
    credential_name_setting: Regex,
    credential_name_value: Regex,
    aws_access_key: Regex,
    azure_conn_key: Regex,
    url_credentials: Regex,
}

static REDACTION_PATTERNS: LazyLock<Option<RedactionPatterns>> = LazyLock::new(|| {
    const KW: &str = "password|secret_access_key|aws_secret_access_key|secret_key|access_key_id|aws_access_key_id|private_key|account_key|auth_token|api_key|apikey|secret|token|credential";
    const ARG: &str = r"(?:'(?:[^']|'')*'|`[^`]*`|[^\s,()'`]+)";
    const QUOTED_OR_UNCLOSED: &str = r"(?:'(?:[^']|'')*'|'[^\s,)]*)";
    const NON_ALNUM_QUOTED: &str =
        r"(?:'[A-Za-z0-9]*(?:[^A-Za-z0-9']|'')(?:[^']|'')*'|'(?:[^'\n]|'')*$)";
    const VAL: &str = r#"(?:'(?:[^']|'')*'|"[^"]*"|`[^`]*`|[^\s,)]+)"#;

    Some(RedactionPatterns {
        single_quoted_literal: Regex::new(r"'(?:[^']|'')*'").ok()?,
        user_password: Regex::new(&format!(
            r"(?i)(^|[^A-Za-z0-9_])((?:identified(?:\s+with\s+[a-z0-9_]+)?|[a-z0-9_]+_(?:password|hash))\s+by)(\s*){QUOTED_OR_UNCLOSED}"
        ))
        .ok()?,
        user_password_in_list: Regex::new(&format!(
            r"(?i)(,\s*by)(\s*){QUOTED_OR_UNCLOSED}"
        ))
        .ok()?,
        s3_secret_key: Regex::new(&format!(
            r"(?i)(^|[^A-Za-z0-9_])((?:(?:s3|s3queue|gcs|cosn|oss|icebergs3|iceberg|deltalake|hudi)\s*\(\s*'(?:[^']|'')*'\s*,\s*'(?:[^']|'')*'\s*,|(?:s3cluster|icebergs3cluster|deltalakecluster|hudicluster)\s*\(\s*(?:'(?:[^']|'')*'|[^\s,()']+)\s*,\s*'(?:[^']|'')*'\s*,\s*'(?:[^']|'')*'\s*,))(\s*){QUOTED_OR_UNCLOSED}"
        ))
        .ok()?,
        s3_session_token: Regex::new(&format!(
            r"(?i)(^|[^A-Za-z0-9_])((?:(?:s3|s3queue|gcs|cosn|oss|icebergs3|iceberg|deltalake|hudi)\s*\(\s*'(?:[^']|'')*'\s*,\s*'(?:[^']|'')*'\s*,\s*'(?:[^']|'')*'\s*,|(?:s3cluster|icebergs3cluster|deltalakecluster|hudicluster)\s*\(\s*(?:'(?:[^']|'')*'|[^\s,()']+)\s*,\s*'(?:[^']|'')*'\s*,\s*'(?:[^']|'')*'\s*,\s*'(?:[^']|'')*'\s*,))(\s*){NON_ALNUM_QUOTED}"
        ))
        .ok()?,
        azure_account_key: Regex::new(&format!(
            r"(?i)(^|[^A-Za-z0-9_])((?:(?:azureblobstorage|azurequeue|icebergazure|deltalakeazure)\s*\(\s*(?:{ARG}\s*,\s*){{3}}{ARG}\s*,|(?:azureblobstoragecluster|icebergazurecluster|deltalakeazurecluster)\s*\(\s*(?:{ARG}\s*,\s*){{4}}{ARG}\s*,))(\s*){NON_ALNUM_QUOTED}"
        ))
        .ok()?,
        table_function_password: Regex::new(&format!(
            r"(?i)(^|[^A-Za-z0-9_])((?:database\s+(?:if\s+not\s+exists\s+)?{ARG}(?:\s+on\s+cluster\s+{ARG})?\s+engine\s*=\s*(?:mysql|materializedmysql|postgresql|materializedpostgresql)\s*\(\s*(?:{ARG}\s*,\s*){{2}}{ARG}\s*,|engine\s*=\s*redis\s*\(\s*(?:{ARG}\s*,\s*){{1}}{ARG}\s*,|externaldistributed\s*\(\s*(?:{ARG}\s*,\s*){{4}}{ARG}\s*,|(?:mysql|postgresql|materializedpostgresql|mongodb|redis)\s*\(\s*(?:{ARG}\s*,\s*){{3}}{ARG}\s*,))(\s*){QUOTED_OR_UNCLOSED}"
        ))
        .ok()?,
        database_engine_password: Regex::new(&format!(
            r"(?i)(^|[^A-Za-z0-9_])((?:mysql|materializedmysql|postgresql|materializedpostgresql)\s*\(\s*(?:{ARG}\s*,\s*){{2}}{ARG}\s*,)(\s*)'(?:[^']|'')*'(\s*\))"
        ))
        .ok()?,
        remote_password: Regex::new(&format!(
            r"(?i)(^|[^A-Za-z0-9_])(remote(?:secure)?\s*\(\s*{ARG}\s*,\s*(?:'(?:[^'.]|'')*\.(?:[^']|'')*'|[^\s,()'.]*\.[^\s,()']*|[^\s,()']+\s*\([^()]*\)|(?:'(?:[^'.]|'')*'|`[^`.]*`|[^\s,()'`.]+)\s*,\s*{ARG})\s*,\s*{ARG}\s*,)(\s*){QUOTED_OR_UNCLOSED}"
        ))
        .ok()?,
        credential_setting: Regex::new(&format!(
            r"(?i)(^|[^A-Za-z0-9_])({KW})((?:\s*=\s*|\s+)(?:(?:{KW})(?:\s*=\s*|\s+))*){VAL}"
        ))
        .ok()?,
        credential_name_setting: Regex::new(&format!(
            r"(?i)([A-Za-z0-9_])({KW})(\s*=\s*(?:(?:{KW})(?:\s*=\s*|\s+))*){VAL}"
        ))
        .ok()?,
        credential_name_value: Regex::new(&format!(
            r#"(?i)([A-Za-z0-9_])({KW})(\s+(?:(?:{KW})(?:\s*=\s*|\s+))*)(?:'(?:[^']|'')*'|"[^"]*"|`[^`]*`|[^b=\s,)][^\s,)]*|b[^y\s,)][^\s,)]*|by[^\s,)]+)"#
        ))
        .ok()?,
        aws_access_key: Regex::new(r"\bAKIA[0-9A-Z]{16}\b").ok()?,
        azure_conn_key: Regex::new(
            r"(?i)((?:accountkey|sharedaccesssignature|sharedaccesskey)\s*=\s*)[^\s;'\x22,)]+",
        )
        .ok()?,
        url_credentials: Regex::new(r"(?i)([a-z][a-z0-9+.\-]*://)[^/@\s]+@").ok()?,
    })
});

fn replace_all(regex: &Regex, text: &str, with: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for found in regex.find_iter(text) {
        out.push_str(&text[last..found.start()]);
        out.push_str(with);
        last = found.end();
    }
    out.push_str(&text[last..]);
    out
}

/// Replaces matches of `(prefix)(kept)(separator)<secret>` with
/// `<prefix><kept><" = " if sep has '=' else " ">'***REDACTED***'`.
fn hide_prefixed_secret(regex: &Regex, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for caps in regex.captures_iter(text) {
        let Some(whole) = caps.get_match() else {
            continue;
        };
        let prefix = caps.get_group(1).map_or("", |s| &text[s.start..s.end]);
        let kept = caps.get_group(2).map_or("", |s| &text[s.start..s.end]);
        let sep = caps.get_group(3).map_or("", |s| &text[s.start..s.end]);
        let joiner = if sep.contains('=') { " = " } else { " " };
        out.push_str(&text[last..whole.start()]);
        out.push_str(prefix);
        out.push_str(kept);
        out.push_str(joiner);
        out.push_str("'***REDACTED***'");
        last = whole.end();
    }
    out.push_str(&text[last..]);
    out
}

/// Replaces matches of `(kept)(separator)<secret>` with `<kept> '***REDACTED***'`.
fn hide_list_secret(regex: &Regex, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for caps in regex.captures_iter(text) {
        let Some(whole) = caps.get_match() else {
            continue;
        };
        let kept = caps.get_group(1).map_or("", |s| &text[s.start..s.end]);
        let sep = caps.get_group(2).map_or("", |s| &text[s.start..s.end]);
        let joiner = if sep.contains('=') { " = " } else { " " };
        out.push_str(&text[last..whole.start()]);
        out.push_str(kept);
        out.push_str(joiner);
        out.push_str("'***REDACTED***'");
        last = whole.end();
    }
    out.push_str(&text[last..]);
    out
}

/// Replaces matches of `(prefix)(kept)(separator)'secret'(closing)` keeping closing paren.
fn hide_database_engine_secret(regex: &Regex, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for caps in regex.captures_iter(text) {
        let Some(whole) = caps.get_match() else {
            continue;
        };
        let prefix = caps.get_group(1).map_or("", |s| &text[s.start..s.end]);
        let kept = caps.get_group(2).map_or("", |s| &text[s.start..s.end]);
        let closing = caps.get_group(4).map_or(")", |s| &text[s.start..s.end]);
        out.push_str(&text[last..whole.start()]);
        out.push_str(prefix);
        out.push_str(kept);
        out.push_str(" '***REDACTED***'");
        out.push_str(closing);
        last = whole.end();
    }
    out.push_str(&text[last..]);
    out
}

/// Replaces single-quoted literals in a PostgreSQL column default expression
/// (`redactDefaultExpression` in `AdminHealth.ts`).
pub fn redact_default_expression(value: Option<&str>) -> Option<String> {
    let raw = value?;
    Some(match REDACTION_PATTERNS.as_ref() {
        Some(patterns) => replace_all(&patterns.single_quoted_literal, raw, "'***'"),
        None => raw.to_string(),
    })
}

/// Scrubs inline credentials from ClickHouse DDL / SQL statements
/// (`redactDdlSecrets` in `AdminHealthProbes.ts`).
pub fn redact_ddl_secrets(ddl: &str) -> String {
    if ddl.is_empty() {
        return String::new();
    }
    let Some(p) = REDACTION_PATTERNS.as_ref() else {
        return ou_log_redaction::redact_log_string(ddl);
    };
    let mut s = ddl.to_string();
    s = hide_prefixed_secret(&p.user_password, &s);
    s = hide_list_secret(&p.user_password_in_list, &s);
    s = hide_prefixed_secret(&p.s3_secret_key, &s);
    s = hide_prefixed_secret(&p.s3_session_token, &s);
    s = hide_prefixed_secret(&p.azure_account_key, &s);
    s = hide_prefixed_secret(&p.table_function_password, &s);
    s = hide_database_engine_secret(&p.database_engine_password, &s);
    s = hide_prefixed_secret(&p.remote_password, &s);
    s = hide_prefixed_secret(&p.credential_setting, &s);
    s = hide_prefixed_secret(&p.credential_name_setting, &s);
    s = hide_prefixed_secret(&p.credential_name_value, &s);
    s = replace_all(&p.aws_access_key, &s, "***REDACTED***");

    let mut azure_out = String::with_capacity(s.len());
    let mut last = 0;
    for caps in p.azure_conn_key.captures_iter(&s) {
        let Some(whole) = caps.get_match() else {
            continue;
        };
        let keep = caps
            .get_group(1)
            .map_or("", |span| &s[span.start..span.end]);
        azure_out.push_str(&s[last..whole.start()]);
        azure_out.push_str(keep);
        azure_out.push_str("***REDACTED***");
        last = whole.end();
    }
    azure_out.push_str(&s[last..]);
    azure_out
}

/// Scrubs credentials from free-form diagnostic text (server logs, slowlogs,
/// traces, job bodies): runs DDL statement scrubbing plus `ou_log_redaction`.
pub fn scrub_secrets_from_text(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    ou_log_redaction::redact_log_string(&redact_ddl_secrets(text))
}

/// Scrubs credentials from a human-readable error/log message while keeping
/// plain English words intact (`scrubSecretsFromMessage`).
pub fn scrub_secrets_from_message(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let after_statements = match REDACTION_PATTERNS.as_ref() {
        Some(p) => {
            let mut s = text.to_string();
            s = hide_prefixed_secret(&p.user_password, &s);
            s = hide_list_secret(&p.user_password_in_list, &s);
            s = hide_prefixed_secret(&p.s3_secret_key, &s);
            s = hide_prefixed_secret(&p.s3_session_token, &s);
            s = hide_prefixed_secret(&p.azure_account_key, &s);
            s = hide_prefixed_secret(&p.table_function_password, &s);
            s = hide_database_engine_secret(&p.database_engine_password, &s);
            s = hide_prefixed_secret(&p.remote_password, &s);
            s = replace_all(&p.aws_access_key, &s, "***REDACTED***");
            s
        }
        None => text.to_string(),
    };
    ou_log_redaction::redact_log_string(&after_statements)
}

/// Scrubs credentials from ClickHouse disk paths / object-storage endpoints
/// (`scrubClickhouseDiskPath`).
pub fn scrub_clickhouse_disk_path(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let without_creds = REDACTION_PATTERNS.as_ref().map_or_else(
        || raw.to_string(),
        |p| {
            let mut out = String::with_capacity(raw.len());
            let mut last = 0;
            for caps in p.url_credentials.captures_iter(raw) {
                let (Some(whole), Some(scheme)) = (caps.get_match(), caps.get_group(1)) else {
                    continue;
                };
                out.push_str(&raw[last..whole.start()]);
                out.push_str(&raw[scheme.start..scheme.end]);
                out.push_str("***REDACTED***@");
                last = whole.end();
            }
            out.push_str(&raw[last..]);
            out
        },
    );
    scrub_secrets_from_message(&without_creds)
}

// ---------------------------------------------------------------------------
// 1. `postgres` — Postgres schema (`getPostgresSchema`)
// ---------------------------------------------------------------------------

pub async fn postgres_schema(pool: Option<&PgPool>) -> Value {
    let mut result = json!({
        "connected": false,
        "serverVersion": null,
        "databaseSizeInBytes": null,
        "tableCount": 0,
        "tables": [],
    });
    let Some(pool) = pool else {
        return result;
    };

    let version: String = match sqlx::query_scalar("SHOW server_version")
        .fetch_one(pool)
        .await
    {
        Ok(v) => v,
        Err(err) => {
            tracing::error!("AdminHealth: failed to dump Postgres schema: {err}");
            return result;
        }
    };
    result["connected"] = json!(true);
    result["serverVersion"] = if version.is_empty() {
        Value::Null
    } else {
        json!(version)
    };

    if let Ok(size) = sqlx::query_scalar::<_, Option<f64>>(
        "SELECT pg_database_size(current_database())::float8 AS size",
    )
    .fetch_one(pool)
    .await
    {
        result["databaseSizeInBytes"] = size.map_or(Value::Null, js_number);
    }

    match sqlx::query(
        r#"SELECT table_name::text AS table_name,
                  column_name::text AS column_name,
                  data_type::text AS data_type,
                  is_nullable::text AS is_nullable,
                  column_default::text AS column_default,
                  character_maximum_length::float8 AS character_maximum_length
           FROM information_schema.columns
           WHERE table_schema = 'public'
           ORDER BY table_name ASC, ordinal_position ASC"#,
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            let mut order: Vec<String> = Vec::new();
            let mut by_table: HashMap<String, Vec<Value>> = HashMap::new();
            for row in rows {
                let table_name: String = row.try_get("table_name").unwrap_or_default();
                let column_name: String = row.try_get("column_name").unwrap_or_default();
                let data_type: String = row.try_get("data_type").unwrap_or_default();
                let is_nullable: String = row.try_get("is_nullable").unwrap_or_default();
                let column_default: Option<String> = row.try_get("column_default").ok().flatten();
                let max_length = pg_num(&row, "character_maximum_length");

                if !by_table.contains_key(&table_name) {
                    order.push(table_name.clone());
                }
                by_table.entry(table_name).or_default().push(json!({
                    "name": column_name,
                    "type": data_type,
                    "nullable": is_nullable == "YES",
                    "default": redact_default_expression(column_default.as_deref()),
                    "maxLength": max_length,
                }));
            }
            let tables: Vec<Value> = order
                .into_iter()
                .map(|name| {
                    let columns = by_table.remove(&name).unwrap_or_default();
                    json!({ "name": name, "columns": columns })
                })
                .collect();
            result["tableCount"] = json!(tables.len());
            result["tables"] = Value::Array(tables);
        }
        Err(err) => {
            tracing::error!("AdminHealth: failed to dump Postgres schema columns: {err}");
        }
    }

    result
}

// ---------------------------------------------------------------------------
// 2. `clickhouse` — ClickHouse schema (`getClickhouseSchema`)
// ---------------------------------------------------------------------------

type ChRow = Map<String, Value>;

async fn ch_rows(client: &ClickHouseClient, sql: &str) -> Result<Vec<ChRow>, String> {
    client
        .query_readonly_json_rows::<ChRow>(sql, CH_QUERY_TIMEOUT_SECONDS)
        .await
        .map_err(|err| err.to_string())
}

async fn ch_probe(client: &ClickHouseClient, sql: &str, what: &str) -> Option<Vec<ChRow>> {
    match ch_rows(client, sql).await {
        Ok(rows) => Some(rows),
        Err(err) => {
            tracing::debug!("AdminHealth: {what} unavailable: {err}");
            None
        }
    }
}

async fn ch_first_answer(client: &ClickHouseClient, queries: &[String]) -> Option<Vec<ChRow>> {
    for query in queries {
        if let Ok(found) = ch_rows(client, query).await {
            return Some(found);
        }
    }
    None
}

pub async fn clickhouse_schema(client: Option<&ClickHouseClient>, default_db: &str) -> Value {
    let database = client.map_or(default_db, ClickHouseClient::database);
    let mut result = json!({
        "connected": false,
        "database": database,
        "serverVersion": null,
        "tableCount": 0,
        "tables": [],
    });
    let Some(client) = client else {
        return result;
    };

    let version_rows = match ch_rows(client, "SELECT version() AS version").await {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!("AdminHealth: failed to dump ClickHouse schema: {err}");
            return result;
        }
    };
    result["connected"] = json!(true);
    result["serverVersion"] = version_rows
        .first()
        .and_then(|row| row.get("version"))
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map_or(Value::Null, |v| json!(v));

    match ch_rows(
        client,
        "SELECT name, engine, create_table_query FROM system.tables WHERE database = currentDatabase() ORDER BY name ASC",
    )
    .await
    {
        Ok(rows) => {
            let tables: Vec<Value> = rows
                .iter()
                .map(|row| {
                    json!({
                        "name": text_of(row.get("name")),
                        "engine": text_of(row.get("engine")),
                        "createTableQuery": redact_ddl_secrets(&text_of(row.get("create_table_query"))),
                    })
                })
                .collect();
            result["tableCount"] = json!(tables.len());
            result["tables"] = Value::Array(tables);
        }
        Err(err) => {
            tracing::error!("AdminHealth: failed to read ClickHouse schema tables: {err}");
        }
    }

    result
}

// ---------------------------------------------------------------------------
// 3. `components` — `{ postgres, clickhouse, redis, queues }`
// ---------------------------------------------------------------------------

async fn postgres_stats(pool: Option<&PgPool>) -> Value {
    let Some(pool) = pool else {
        return json!({ "connected": false, "databaseSizeInBytes": null });
    };
    match sqlx::query_scalar::<_, Option<f64>>(
        "SELECT pg_database_size(current_database())::float8 AS size",
    )
    .fetch_one(pool)
    .await
    {
        Ok(size) => json!({
            "connected": true,
            "databaseSizeInBytes": size.map_or(Value::Null, js_number),
        }),
        Err(err) => {
            tracing::error!("AdminHealth: failed to read Postgres stats: {err}");
            json!({ "connected": false, "databaseSizeInBytes": null })
        }
    }
}

async fn clickhouse_stats(
    client: Option<&ClickHouseClient>,
    pool: Option<&PgPool>,
    cluster_name: &str,
    now: DateTime<Utc>,
) -> Value {
    let mut result = json!({
        "connected": false,
        "dataSizeInBytes": null,
        "diskFreeInBytes": null,
        "diskTotalInBytes": null,
        "diskByNode": [],
        "unansweredReplicas": [],
        "pastRetentionInBytes": null,
        "topTables": [],
        "localTableSizesByShard": [],
    });
    let Some(client) = client else {
        return result;
    };
    let cluster = literal(cluster_name);
    let database = literal(client.database());

    // 1. Total active data size across cluster (fallback to standalone system.parts).
    if let Some(rows) = ch_first_answer(
        client,
        &[
            format!(
                "SELECT sum(bytes_on_disk) AS bytes FROM cluster('{cluster}', system.parts) WHERE active AND database = '{database}'"
            ),
            format!(
                "SELECT sum(bytes_on_disk) AS bytes FROM system.parts WHERE active AND database = '{database}'"
            ),
        ],
    )
    .await
    {
        result["connected"] = json!(true);
        result["dataSizeInBytes"] = rows
            .first()
            .and_then(|r| r.get("bytes"))
            .map_or(Value::Null, to_number_or_null);
    }

    // 2. Disk capacity per writable physical disk across answering replicas (fallback standalone).
    let cluster_disks_sql = format!(
        "SELECT _shard_num AS shard_num, hostName() AS host, name AS disk_name, path, free_space, unreserved_space, total_space, (total_space > 0 AND is_remote = 0 AND is_read_only = 0 AND is_broken = 0) AS is_local_writable FROM clusterAllReplicas('{cluster}', system.disks) ORDER BY shard_num ASC, host ASC, disk_name ASC"
    );
    let standalone_disks_sql = "SELECT 1 AS shard_num, hostName() AS host, name AS disk_name, path, free_space, unreserved_space, total_space, (total_space > 0 AND is_remote = 0 AND is_read_only = 0 AND is_broken = 0) AS is_local_writable FROM system.disks ORDER BY disk_name ASC";

    let disk_query = match ch_rows(client, &cluster_disks_sql).await {
        Ok(rows) => Some((rows, true)),
        Err(_) => ch_rows(client, standalone_disks_sql)
            .await
            .ok()
            .map(|rows| (rows, false)),
    };

    if let Some((rows, used_cluster)) = disk_query {
        result["connected"] = json!(true);
        let mut unanswered: Vec<String> = Vec::new();
        if used_cluster {
            if let Ok(replicas) = ch_rows(
                client,
                &format!(
                    "SELECT host_name FROM system.clusters WHERE cluster = '{cluster}' ORDER BY shard_num ASC, replica_num ASC"
                ),
            )
            .await
            {
                let answered: HashSet<String> = rows
                    .iter()
                    .map(|row| normalize_host_label(&text_of(row.get("host"))))
                    .collect();
                let configured: Vec<String> = replicas
                    .iter()
                    .map(|row| text_of(row.get("host_name")))
                    .collect();
                if configured.len() > answered.len() {
                    let missing_count = configured.len() - answered.len();
                    let missing: Vec<String> = configured
                        .iter()
                        .filter(|host| !answered.contains(&normalize_host_label(host)))
                        .cloned()
                        .collect();
                    unanswered = if missing.len() == missing_count {
                        missing
                    } else {
                        vec![format!("{missing_count} of {} replicas", configured.len())]
                    };
                }
            }
        }

        let mut nodes = Vec::new();
        let mut total_sum = 0.0_f64;
        let mut free_sum = 0.0_f64;
        for row in &rows {
            let is_local_writable = row
                .get("is_local_writable")
                .and_then(number_of)
                .is_some_and(|v| v == 1.0);
            if !is_local_writable {
                continue;
            }
            let total_in_bytes = row.get("total_space").and_then(number_of).unwrap_or(0.0);
            let free_in_bytes = row.get("free_space").and_then(number_of).unwrap_or(0.0);
            let unreserved_in_bytes = row
                .get("unreserved_space")
                .and_then(number_of)
                .unwrap_or(0.0);
            let used = (total_in_bytes - free_in_bytes).max(0.0);
            let utilization = if total_in_bytes > 0.0 {
                (used / total_in_bytes) * 100.0
            } else {
                0.0
            };
            nodes.push(json!({
                "shardNum": row.get("shard_num").and_then(number_of).map_or(json!(0), js_number),
                "host": text_of(row.get("host")),
                "diskName": text_of(row.get("disk_name")),
                "path": scrub_clickhouse_disk_path(&text_of(row.get("path"))),
                "freeInBytes": js_number(free_in_bytes),
                "unreservedInBytes": js_number(unreserved_in_bytes),
                "totalInBytes": js_number(total_in_bytes),
                "utilizationPercent": js_number(utilization),
            }));
            total_sum += total_in_bytes;
            free_sum += free_in_bytes;
        }
        // Each disk's forecast and its last 30 days (#12799, #15614).
        crate::clickhouse_growth::add_clickhouse_disk_outlooks(
            client,
            cluster_name,
            pool,
            &mut nodes,
            now,
        )
        .await;
        result["diskTotalInBytes"] = if nodes.is_empty() {
            Value::Null
        } else {
            js_number(total_sum)
        };
        result["diskFreeInBytes"] = if nodes.is_empty() {
            Value::Null
        } else {
            js_number(free_sum)
        };
        result["diskByNode"] = Value::Array(nodes);
        result["unansweredReplicas"] = json!(unanswered);
    }

    // 3. Past retention bytes.
    if let Ok(retention) = read_retention_backlog(client, cluster_name, now).await {
        result["connected"] = json!(true);
        result["pastRetentionInBytes"] = retention.map_or(Value::Null, |r| json!(r.bytes));
    }

    // 4. Top tables (physical *Local storage tables).
    if let Some(rows) = ch_first_answer(
        client,
        &[
            format!(
                "SELECT table AS name, sum(bytes_on_disk) AS bytes FROM cluster('{cluster}', system.parts) WHERE active AND database = '{database}' AND endsWith(table, 'Local') GROUP BY table ORDER BY bytes DESC LIMIT 8"
            ),
            format!(
                "SELECT table AS name, sum(bytes_on_disk) AS bytes FROM system.parts WHERE active AND database = '{database}' AND endsWith(table, 'Local') GROUP BY table ORDER BY bytes DESC LIMIT 8"
            ),
        ],
    )
    .await
    {
        result["connected"] = json!(true);
        result["topTables"] = Value::Array(
            rows.iter()
                .map(|row| {
                    json!({
                        "name": text_of(row.get("name")),
                        "sizeInBytes": row.get("bytes").map_or(Value::Null, to_number_or_null),
                    })
                })
                .collect(),
        );
    }

    // 5. Local table sizes by shard.
    if let Some(rows) = ch_first_answer(
        client,
        &[
            format!(
                "SELECT _shard_num AS shard_num, hostName() AS host, table, sum(bytes_on_disk) AS bytes, sum(rows) AS row_count, count() AS part_count FROM clusterAllReplicas('{cluster}', system.parts) WHERE active AND database = '{database}' AND endsWith(table, 'Local') GROUP BY shard_num, host, table ORDER BY shard_num ASC, host ASC, bytes DESC"
            ),
            format!(
                "SELECT 1 AS shard_num, hostName() AS host, table, sum(bytes_on_disk) AS bytes, sum(rows) AS row_count, count() AS part_count FROM system.parts WHERE active AND database = '{database}' AND endsWith(table, 'Local') GROUP BY host, table ORDER BY bytes DESC"
            ),
        ],
    )
    .await
    {
        result["connected"] = json!(true);
        result["localTableSizesByShard"] = Value::Array(
            rows.iter()
                .map(|row| {
                    json!({
                        "shardNum": row.get("shard_num").and_then(number_of).map_or(json!(0), js_number),
                        "host": text_of(row.get("host")),
                        "tableName": text_of(row.get("table")),
                        "sizeInBytes": row.get("bytes").and_then(number_of).map_or(json!(0), js_number),
                        "rowCount": row.get("row_count").and_then(number_of).map_or(json!(0), js_number),
                        "partCount": row.get("part_count").and_then(number_of).map_or(json!(0), js_number),
                    })
                })
                .collect(),
        );
    }

    result
}

fn parse_redis_info(info: &str) -> BTreeMap<String, String> {
    info.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| {
            line.find(':')
                .filter(|at| *at > 0)
                .map(|at| (line[..at].to_string(), line[at + 1..].to_string()))
        })
        .collect()
}

fn info_number(info: &BTreeMap<String, String>, field: &str) -> f64 {
    info.get(field)
        .and_then(|raw| raw.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .unwrap_or(0.0)
}

fn info_number_or_null(info: &BTreeMap<String, String>, field: &str) -> Value {
    info.get(field)
        .and_then(|raw| raw.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .map_or(Value::Null, js_number)
}

fn info_text(info: &BTreeMap<String, String>, field: &str) -> String {
    info.get(field)
        .filter(|value| !value.is_empty())
        .cloned()
        .unwrap_or_else(|| "unknown".to_string())
}

async fn redis_stats(valkey: Option<&ValkeyCacheBackend>) -> Value {
    let disconnected = || {
        json!({
            "connected": false,
            "usedMemoryInBytes": null,
            "maxMemoryInBytes": null,
            "maxMemoryPolicy": null,
            "connectedClients": null,
            "maxClients": null,
            "blockedClients": null,
            "evictedKeys": null,
            "rejectedConnections": null,
            "rdbLastBgsaveStatus": null,
            "aofEnabled": null,
            "aofLastWriteStatus": null,
            "aofLastBgrewriteStatus": null,
        })
    };
    let Some(valkey) = valkey else {
        return disconnected();
    };
    let raw = match valkey.info().await {
        Ok(raw) => raw,
        Err(err) => {
            tracing::debug!("AdminHealth: Redis stats unavailable: {err}");
            return disconnected();
        }
    };
    let info = parse_redis_info(&raw);
    let max_clients = match info
        .get("maxclients")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
    {
        Some(n) => Some(n),
        None => valkey
            .config_get("maxclients")
            .await
            .ok()
            .flatten()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite()),
    };
    json!({
        "connected": true,
        "usedMemoryInBytes": js_number(info_number(&info, "used_memory")),
        "maxMemoryInBytes": js_number(info_number(&info, "maxmemory")),
        "maxMemoryPolicy": info_text(&info, "maxmemory_policy"),
        "connectedClients": js_number(info_number(&info, "connected_clients")),
        "maxClients": max_clients.map_or(Value::Null, js_number),
        "blockedClients": js_number(info_number(&info, "blocked_clients")),
        "evictedKeys": js_number(info_number(&info, "evicted_keys")),
        "rejectedConnections": js_number(info_number(&info, "rejected_connections")),
        "rdbLastBgsaveStatus": info_text(&info, "rdb_last_bgsave_status"),
        "aofEnabled": info.get("aof_enabled").is_some_and(|v| v == "1"),
        "aofLastWriteStatus": info_text(&info, "aof_last_write_status"),
        "aofLastBgrewriteStatus": info_text(&info, "aof_last_bgrewrite_status"),
    })
}

#[derive(Debug, Clone, Copy, Default)]
struct QueueCounts {
    waiting: u64,
    active: u64,
    completed: u64,
    failed: u64,
    raw_delayed: u64,
    scheduled: u64,
}

impl QueueCounts {
    fn to_fields(self) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("waiting".to_string(), json!(self.waiting));
        map.insert("active".to_string(), json!(self.active));
        map.insert("completed".to_string(), json!(self.completed));
        map.insert("failed".to_string(), json!(self.failed));
        map.insert(
            "delayed".to_string(),
            json!(self.raw_delayed.saturating_sub(self.scheduled)),
        );
        map.insert("scheduled".to_string(), json!(self.scheduled));
        map.insert("repeatable".to_string(), json!(self.scheduled));
        map.insert(
            "total".to_string(),
            json!(self.waiting + self.active + self.completed + self.failed + self.raw_delayed),
        );
        map
    }
}

fn count_col(row: &PgRow, column: &str) -> u64 {
    u64::try_from(row.try_get::<i64, _>(column).unwrap_or(0)).unwrap_or(0)
}

async fn read_queue_counts(pool: &PgPool) -> Result<HashMap<String, QueueCounts>, sqlx::Error> {
    let names: Vec<String> = SUPPORT_QUEUE_NAMES
        .iter()
        .map(|name| (*name).to_string())
        .collect();
    let job_rows = sqlx::query(
        r#"SELECT "queue",
                  COUNT(*) FILTER (WHERE "status" = 'queued' AND "available_at" <= NOW()) AS waiting,
                  COUNT(*) FILTER (WHERE "status" = 'running') AS active,
                  COUNT(*) FILTER (WHERE "status" = 'completed') AS completed,
                  COUNT(*) FILTER (WHERE "status" = 'queued' AND "available_at" > NOW()) AS raw_delayed,
                  COUNT(*) FILTER (
                      WHERE "status" = 'queued' AND "available_at" > NOW()
                        AND ("payload"->'isScheduledRun' = 'true'::jsonb
                             OR starts_with(COALESCE("idempotency_key", ''), 'repeat:'))
                  ) AS scheduled
           FROM "ou_jobs"
           WHERE "queue" = ANY($1::text[])
           GROUP BY "queue""#,
    )
    .bind(&names)
    .fetch_all(pool)
    .await?;
    let failed_rows = sqlx::query(
        r#"SELECT "queue", COUNT(*) AS failed
           FROM "ou_job_dead_letters"
           WHERE "queue" = ANY($1::text[])
           GROUP BY "queue""#,
    )
    .bind(&names)
    .fetch_all(pool)
    .await?;

    let mut counts: HashMap<String, QueueCounts> = names
        .iter()
        .map(|name| (name.clone(), QueueCounts::default()))
        .collect();
    for row in &job_rows {
        let entry = counts
            .entry(row.try_get::<String, _>("queue").unwrap_or_default())
            .or_default();
        entry.waiting = count_col(row, "waiting");
        entry.active = count_col(row, "active");
        entry.completed = count_col(row, "completed");
        entry.raw_delayed = count_col(row, "raw_delayed");
        entry.scheduled = count_col(row, "scheduled");
    }
    for row in &failed_rows {
        counts
            .entry(row.try_get::<String, _>("queue").unwrap_or_default())
            .or_default()
            .failed = count_col(row, "failed");
    }
    Ok(counts)
}

struct JobNamePatterns {
    uuid: Regex,
    long_id: Regex,
}

static JOB_NAME_PATTERNS: LazyLock<Option<JobNamePatterns>> = LazyLock::new(|| {
    Some(JobNamePatterns {
        uuid: Regex::new(r"(?i)[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
            .ok()?,
        long_id: Regex::new(r"(?i)[0-9a-f]{16,}|\d{6,}").ok()?,
    })
});

fn job_group_name(job_name: &str) -> String {
    let named = JOB_NAME_PATTERNS.as_ref().map_or_else(
        || job_name.to_string(),
        |patterns| {
            let without_uuids = replace_all(&patterns.uuid, job_name, QUEUE_JOB_NAME_ID_MARK);
            replace_all(&patterns.long_id, &without_uuids, QUEUE_JOB_NAME_ID_MARK)
        },
    );
    let trimmed = named.trim();
    if trimmed.is_empty() {
        return "unknown".to_string();
    }
    clip_chars(trimmed, QUEUE_JOB_NAME_MAX_LENGTH)
}

fn job_name_of(queue: &str, payload: &Value) -> String {
    payload
        .get("jobName")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(queue)
        .to_string()
}

fn no_recent_failures() -> Value {
    json!({
        "lastFifteenMinutes": 0,
        "lastHour": 0,
        "lastAt": null,
        "job": null,
        "reason": null,
    })
}

async fn read_recent_queue_failures(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<HashMap<String, Value>, sqlx::Error> {
    let names: Vec<String> = SUPPORT_QUEUE_NAMES
        .iter()
        .map(|name| (*name).to_string())
        .collect();
    let rows = sqlx::query(
        r#"SELECT "queue", "payload", "last_error", "failed_at"
           FROM "ou_job_dead_letters"
           WHERE "queue" = ANY($1::text[]) AND "failed_at" >= $2
           ORDER BY "failed_at" DESC, "id" DESC"#,
    )
    .bind(&names)
    .bind(now - ChronoDuration::hours(1))
    .fetch_all(pool)
    .await?;
    let recent_from = now - ChronoDuration::minutes(15);
    let mut summaries: HashMap<String, Value> = names
        .iter()
        .map(|name| (name.clone(), no_recent_failures()))
        .collect();
    for row in &rows {
        let queue: String = row.try_get("queue").unwrap_or_default();
        let failed_at: DateTime<Utc> = row.try_get("failed_at").unwrap_or(now);
        let summary = summaries
            .entry(queue.clone())
            .or_insert_with(no_recent_failures);
        let last_hour = summary["lastHour"].as_u64().unwrap_or(0) + 1;
        let last_fifteen = summary["lastFifteenMinutes"].as_u64().unwrap_or(0)
            + u64::from(failed_at >= recent_from);
        if summary["lastAt"].is_null() {
            let payload: Value = row.try_get("payload").unwrap_or(Value::Null);
            let error: Option<String> = row.try_get("last_error").unwrap_or(None);
            summary["lastAt"] = json!(iso(failed_at));
            summary["job"] = json!(job_group_name(&job_name_of(&queue, &payload)));
            summary["reason"] = json!(ou_log_redaction::describe_run_error(error.as_deref()));
        }
        summary["lastHour"] = json!(last_hour);
        summary["lastFifteenMinutes"] = json!(last_fifteen);
    }
    Ok(summaries)
}

fn liveness_fields(read: Option<&QueueLivenessSnapshot>) -> Map<String, Value> {
    let mut fields = Map::new();
    fields.insert(
        "workers".to_string(),
        read.and_then(|r| r.workers)
            .map_or(Value::Null, Value::from),
    );
    fields.insert(
        "workerReleases".to_string(),
        Value::Array(
            read.map(|r| r.releases.as_slice())
                .unwrap_or_default()
                .iter()
                .map(|entry| json!({ "release": entry.release, "workers": entry.workers }))
                .collect(),
        ),
    );
    fields.insert(
        "overdue".to_string(),
        read.and_then(|r| r.overdue)
            .map_or(Value::Null, Value::from),
    );
    fields
}

async fn queue_stats(pool: Option<&PgPool>, now: DateTime<Utc>) -> Vec<Value> {
    let Some(pool) = pool else {
        return SUPPORT_QUEUE_NAMES
            .iter()
            .map(|name| {
                json!({
                    "name": name,
                    "workers": null,
                    "workerReleases": [],
                    "overdue": null,
                    "recentFailures": null,
                    "error": true,
                    "errorMessage": "Postgres is not connected.",
                })
            })
            .collect();
    };
    let liveness: Vec<QueueLivenessSnapshot> = PgJobQueue::new(pool.clone())
        .queue_liveness(&SUPPORT_QUEUE_NAMES, now, OVERDUE_SCHEDULED_JOB_AFTER)
        .await
        .inspect_err(|err| tracing::debug!("AdminHealth: queue liveness unreadable: {err}"))
        .unwrap_or_default();
    let recent = read_recent_queue_failures(pool, now)
        .await
        .inspect_err(|err| tracing::debug!("AdminHealth: queue failures unreadable: {err}"))
        .ok();
    let counts = read_queue_counts(pool).await;

    SUPPORT_QUEUE_NAMES
        .iter()
        .map(|name| {
            let mut entry = Map::new();
            entry.insert("name".to_string(), json!(name));
            let mut fields = liveness_fields(liveness.iter().find(|r| r.queue == *name));
            fields.insert(
                "recentFailures".to_string(),
                recent
                    .as_ref()
                    .and_then(|by_queue| by_queue.get(*name).cloned())
                    .unwrap_or(Value::Null),
            );
            match &counts {
                Ok(by_queue) => {
                    let queue_counts = by_queue.get(*name).copied().unwrap_or_default();
                    entry.extend(queue_counts.to_fields());
                    entry.extend(fields);
                    entry.insert("error".to_string(), json!(false));
                }
                Err(err) => {
                    entry.extend(fields);
                    entry.insert("error".to_string(), json!(true));
                    entry.insert(
                        "errorMessage".to_string(),
                        json!(scrub_secrets_from_message(&err.to_string())),
                    );
                }
            }
            Value::Object(entry)
        })
        .collect()
}

pub async fn components(state: &AdminState, now: DateTime<Utc>) -> Value {
    let pool = state.postgres_pool();
    let ch = state.clickhouse_client().map(std::sync::Arc::as_ref);
    let valkey = state.cache_backend().and_then(|c| c.as_valkey());
    let cluster = &state.health_settings().clickhouse_cluster;

    let (pg, ch_stats, redis, queues) = tokio::join!(
        postgres_stats(pool),
        clickhouse_stats(ch, pool, cluster, now),
        redis_stats(valkey),
        queue_stats(pool, now),
    );
    // Rust stores background jobs in PostgreSQL — there is no separate queue Valkey,
    // so `queueRedis` is omitted just as Node omitted it when `isQueueValkeySeparate()` was false.
    json!({
        "postgres": pg,
        "clickhouse": ch_stats,
        "redis": redis,
        "queues": queues,
    })
}
