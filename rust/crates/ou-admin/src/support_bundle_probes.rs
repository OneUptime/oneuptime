//! Read-only datastore, queue, fleet, TLS and log probes for the support bundle
//! (`GET` & `POST /api/admin/health/support-bundle`, #15899), matching the Node
//! release's `App/API/AdminHealth.ts` and `App/API/AdminHealthProbes.ts`.
//!
//! Every probe is read-only, works on both Community and Enterprise editions
//! without depending on `ee/`, scrubs credentials defensively, and degrades
//! gracefully on single-node or unavailable datastores.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, TimeZone, Utc};
use ou_cache::ValkeyCacheBackend;
use ou_db_ch::ClickHouseClient;
use ou_jobs::{DeadLetter, PgJobQueue, QueueLivenessSnapshot, OVERDUE_SCHEDULED_JOB_AFTER};
use regex_automata::meta::Regex;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row as _};

use crate::certificates::is_internal_record_domain;
use crate::clickhouse_retention::read_retention_backlog;
use crate::global_probes_behind::{run_by, ProbeRunBy};
use crate::postgres_health::parse_duration_ms;
use crate::probe_behind::{read_global_probes_behind, BEHIND_ON_DEVICE_POLLS};
use crate::probe_fleet::{read_probe_fleet, to_bundle_json as fleet_to_bundle_json, Autoscaler};
use crate::text::js_trim;
use crate::tls_certificates::{
    certificate_lead_time_ms, read_certificate_order_failure, CertificateOrderFailure,
    TLS_EXPIRY_WARNING_DAYS,
};
use crate::AdminState;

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

// ---------------------------------------------------------------------------
// 4. `queueDiagnostics` (`getQueueDiagnostics`)
// ---------------------------------------------------------------------------

struct FailurePatterns {
    timeout_reason: Regex,
    timeout_stack: Regex,
    stalled_reason: Regex,
    stalled_hint: Regex,
    log_prefix: Regex,
    synthetic_log: Regex,
    last_step_in_reason: Regex,
}

static FAILURE_PATTERNS: LazyLock<Option<FailurePatterns>> = LazyLock::new(|| {
    Some(FailurePatterns {
        timeout_reason: Regex::new(
            r"(?i)\bjob timeout\b|\btimed out\b|\btimeoutexception\b|\bexceeded its\b.+\blimit\b",
        )
        .ok()?,
        timeout_stack: Regex::new(r"(?i)TimeoutException|runJobWithTimeout").ok()?,
        stalled_reason: Regex::new(
            r"(?i)stalled more than allowable limit|\bjob stalled\b|\bmissing lock\b",
        )
        .ok()?,
        stalled_hint: Regex::new(r"(?i)stalled|lock").ok()?,
        log_prefix: Regex::new(r"^\[[^\]]+\]\s*").ok()?,
        synthetic_log: Regex::new(
            r#"(?i)^(?:Job Timeout:|Time limit of .+ reached|Failed with error:|Started "|Additional log lines omitted)"#,
        )
        .ok()?,
        last_step_in_reason: Regex::new(r"(?i)Last step:\s*(.+?)\.?\s*$").ok()?,
    })
});

fn classify_job_failure(
    failed_reason: &str,
    stack_trace: &str,
    stalled_counter: Option<i64>,
) -> &'static str {
    FAILURE_PATTERNS.as_ref().map_or("error", |patterns| {
        if patterns.timeout_reason.is_match(failed_reason)
            || patterns.timeout_stack.is_match(stack_trace)
        {
            "timeout"
        } else if patterns.stalled_reason.is_match(failed_reason)
            || (stalled_counter.unwrap_or(0) > 0 && patterns.stalled_hint.is_match(failed_reason))
        {
            "stalled"
        } else {
            "error"
        }
    })
}

fn last_execution_step(logs: &[String], failed_reason: &str) -> Value {
    FAILURE_PATTERNS.as_ref().map_or(Value::Null, |patterns| {
        let step = logs.iter().rev().find_map(|line| {
            let line = line.trim();
            let start = patterns
                .log_prefix
                .find(line)
                .map_or(0, |prefix| prefix.end());
            let body = line[start..].trim();
            (!body.is_empty() && !patterns.synthetic_log.is_match(body)).then(|| body.to_string())
        });
        let named = || {
            let mut groups = patterns.last_step_in_reason.create_captures();
            patterns
                .last_step_in_reason
                .captures(failed_reason, &mut groups);
            groups
                .get_group(1)
                .map(|span| failed_reason[span.range()].trim().to_string())
                .filter(|named| !named.is_empty())
        };
        step.or_else(named).map_or(Value::Null, Value::String)
    })
}

fn repeat_info(options: &Value) -> (Value, Value, Value) {
    let repeat = &options["repeat"];
    let pattern = ["pattern", "cron"]
        .iter()
        .find_map(|key| {
            repeat[*key]
                .as_str()
                .map(str::trim)
                .filter(|p| !p.is_empty())
        })
        .map_or(Value::Null, |pattern| Value::String(pattern.to_string()));
    let every = number_of(&repeat["every"])
        .filter(|every| *every > 0.0)
        .map_or(Value::Null, js_number);
    let count = number_of(&repeat["count"])
        .filter(|count| *count >= 0.0)
        .map_or(Value::Null, |count| js_number(count.floor()));
    (pattern, every, count)
}

fn millis_between(from: Option<DateTime<Utc>>, to: Option<DateTime<Utc>>) -> Value {
    from.zip(to).map_or(Value::Null, |(from, to)| {
        json!((to - from).num_milliseconds().max(0))
    })
}

fn cap_serialized_size(value: Value, max_bytes: usize, label: &str) -> Value {
    let size = serde_json::to_string(&value)
        .map(|text| text.len())
        .unwrap_or(0);
    if size > max_bytes {
        return json!({
            "_truncated": true,
            "_note": format!("{label} omitted — exceeds {} KB after redaction", max_bytes / 1024),
            "_approxSizeBytes": size,
        });
    }
    value
}

pub fn redact_failed_job(letter: &DeadLetter) -> Value {
    let failed_reason = clip_chars(
        &scrub_secrets_from_message(letter.last_error.as_deref().unwrap_or_default()),
        MAX_FAILED_REASON_LENGTH,
    );
    let stack_trace = clip_chars(
        &scrub_secrets_from_text(&letter.stack_trace.join("\n")),
        MAX_STACK_TRACE_LENGTH,
    );
    let skipped = letter.logs.len().saturating_sub(MAX_JOB_LOG_LINES);
    let logs: Vec<String> = letter.logs[skipped..]
        .iter()
        .map(|line| {
            let scrubbed = scrub_secrets_from_text(line);
            if scrubbed.chars().count() > MAX_JOB_LOG_LINE_LENGTH {
                format!(
                    "{}… (truncated)",
                    clip_chars(&scrubbed, MAX_JOB_LOG_LINE_LENGTH)
                )
            } else {
                scrubbed
            }
        })
        .collect();
    let options = letter.options.as_ref().map_or(Value::Null, |options| {
        cap_serialized_size(
            ou_log_redaction::redact_log_value(options),
            MAX_JOB_VALUE_BYTES,
            "Job options",
        )
    });
    let stalled_counter = letter.payload.get("stalledCounter").and_then(Value::as_i64);
    let delay = number_of(&options["delay"]);
    let due_at = letter
        .created_at
        .map(|at| at + ChronoDuration::milliseconds(delay.unwrap_or(0.0) as i64));
    let (repeat_pattern, repeat_every, repeat_count) = repeat_info(&options);
    let body = if letter.payload.get("jobName").is_some() {
        letter.payload.get("data").cloned().unwrap_or(Value::Null)
    } else {
        letter.payload.clone()
    };
    let data_keys: Vec<String> = body
        .as_object()
        .map(|object| object.keys().cloned().collect())
        .unwrap_or_default();
    let at = |time: Option<DateTime<Utc>>| time.map_or(Value::Null, |at| Value::String(iso(at)));

    json!({
        "id": letter.original_job_id.to_string(),
        "name": job_name_of(&letter.queue, &letter.payload),
        "attemptsMade": letter.attempts,
        "attemptsStarted": letter.attempts,
        "stalledCounter": stalled_counter,
        "priority": to_number_or_null(&options["priority"]),
        "delayMs": delay.map_or(Value::Null, js_number),
        "failedReason": failed_reason,
        "failureCategory": classify_job_failure(&failed_reason, &stack_trace, stalled_counter),
        "isSyntheticTimerStackTrace": false,
        "lastStep": last_execution_step(&logs, &failed_reason),
        "waitDurationMs": millis_between(due_at, letter.processed_at),
        "runDurationMs": millis_between(letter.processed_at, Some(letter.failed_at)),
        "totalDurationMs": millis_between(letter.created_at, Some(letter.failed_at)),
        "configuredTimeoutMs": to_number_or_null(&options["timeout"]),
        "repeatPattern": repeat_pattern,
        "repeatEveryMs": repeat_every,
        "repeatCount": repeat_count,
        "stackTrace": (!stack_trace.is_empty()).then_some(stack_trace),
        "logs": logs,
        "progress": null,
        "createdAt": at(letter.created_at),
        "processedAt": at(letter.processed_at),
        "finishedAt": at(Some(letter.failed_at)),
        "queueQualifiedName": null,
        "repeatJobKey": null,
        "deduplicationId": options["deduplication"]["id"].as_str(),
        "processedBy": letter.processed_by,
        "parentKey": null,
        "dataKeys": data_keys,
        "data": cap_serialized_size(
            ou_log_redaction::redact_log_value(&body),
            MAX_JOB_VALUE_BYTES,
            "Job body",
        ),
        "options": options,
        "returnValue": null,
    })
}

pub async fn queue_diagnostics(pool: Option<&PgPool>) -> Value {
    let Some(pool) = pool else {
        return Value::Array(
            SUPPORT_QUEUE_NAMES
                .iter()
                .map(|name| json!({ "name": name, "error": true }))
                .collect(),
        );
    };
    let counts = read_queue_counts(pool).await;
    let queue_handle = PgJobQueue::new(pool.clone());
    let mut diagnostics = Vec::with_capacity(SUPPORT_QUEUE_NAMES.len());
    for queue_name in SUPPORT_QUEUE_NAMES {
        match (
            &counts,
            queue_handle
                .latest_dead_letters(queue_name, MAX_FAILED_JOBS_PER_QUEUE)
                .await,
        ) {
            (Ok(by_queue), Ok(letters)) => {
                let queue_counts = by_queue.get(queue_name).copied().unwrap_or_default();
                let failed_jobs: Vec<Value> = letters.iter().map(redact_failed_job).collect();
                let mut entry = Map::new();
                entry.insert("name".to_string(), json!(queue_name));
                entry.extend(queue_counts.to_fields());
                entry.insert(
                    "recentFailedJobsReturned".to_string(),
                    json!(failed_jobs.len()),
                );
                entry.insert("recentFailedJobs".to_string(), Value::Array(failed_jobs));
                entry.insert("error".to_string(), json!(false));
                diagnostics.push(Value::Object(entry));
            }
            (Err(err), _) => {
                tracing::error!(
                    "AdminHealth: failed to read queue diagnostics counts for {queue_name}: {err}"
                );
                diagnostics.push(json!({ "name": queue_name, "error": true }));
            }
            (_, Err(err)) => {
                tracing::error!(
                    "AdminHealth: failed to read queue diagnostics dead letters for {queue_name}: {err}"
                );
                diagnostics.push(json!({ "name": queue_name, "error": true }));
            }
        }
    }
    Value::Array(diagnostics)
}

// ---------------------------------------------------------------------------
// 5. `logs` — `{ application, postgres, clickhouse, redis, containerLogsNote }`
// ---------------------------------------------------------------------------

fn fleet_role_of_app_role(app_role: &str) -> &'static str {
    match app_role.trim().to_ascii_lowercase().as_str() {
        "worker" => "worker",
        "ingest" => "ingest",
        "telemetry-writer" => "telemetry-writer",
        "status-page" => "status-page",
        _ => "app",
    }
}

fn current_hostname() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "unknown".to_string())
}

fn previous_stream_id(id: &str) -> Option<String> {
    let (ms_str, seq_str) = id.split_once('-')?;
    let ms: u64 = ms_str.parse().ok()?;
    let seq: u64 = seq_str.parse().ok()?;
    if seq > 0 {
        Some(format!("{ms}-{}", seq - 1))
    } else if ms > 0 {
        Some(format!("{}-{}", ms - 1, u64::MAX))
    } else {
        None
    }
}

fn read_fleet_log_level(value: Option<&Value>) -> Option<&'static str> {
    let raw = value?.as_str()?.trim().to_ascii_uppercase();
    match raw.as_str() {
        "FATAL" => Some("FATAL"),
        "ERROR" => Some("ERROR"),
        "WARN" => Some("WARN"),
        "INFO" => Some("INFO"),
        "DEBUG" | "TRACE" => Some("DEBUG"),
        _ => None,
    }
}

fn is_warning_or_error(level: &str) -> bool {
    matches!(level, "FATAL" | "ERROR" | "WARN")
}

#[derive(Debug, Clone)]
struct FleetLogRecord {
    id: String,
    time: String,
    time_ms: i64,
    level: &'static str,
    role: &'static str,
    replica: String,
    reference: Option<String>,
    message: String,
    stack: Option<String>,
}

fn parse_fleet_log_entry(
    role: &'static str,
    stream_id: &str,
    fields: &[(String, String)],
) -> Option<FleetLogRecord> {
    let raw_line = fields
        .iter()
        .find_map(|(k, v)| (k == "line").then_some(v.as_str()))?;
    let parsed: Value = serde_json::from_str(raw_line).ok()?;
    let obj = parsed.as_object()?;
    let time_val = obj.get("time")?;
    let time_dt = match time_val {
        Value::String(s) => parse_time(s)?,
        Value::Number(n) => Utc.timestamp_millis_opt(n.as_i64()?).single()?,
        _ => return None,
    };
    let level = read_fleet_log_level(obj.get("level"))?;
    let replica = obj
        .get("replica")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_fleet_text(s, FLEET_LOG_MAX_REPLICA_LENGTH))?;
    let message = obj
        .get("message")
        .and_then(Value::as_str)
        .map(|s| truncate_fleet_text(s, FLEET_LOG_MAX_MESSAGE_LENGTH))?;
    let reference = obj
        .get("reference")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);
    let stack = obj
        .get("stack")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_fleet_text(s, FLEET_LOG_MAX_STACK_LENGTH));

    Some(FleetLogRecord {
        id: format!("{role}-{stream_id}"),
        time: iso(time_dt),
        time_ms: time_dt.timestamp_millis(),
        level,
        role,
        replica,
        reference,
        message,
        stack,
    })
}

async fn read_fleet_role_stream(
    valkey: &ValkeyCacheBackend,
    role: &'static str,
    since_ms: i64,
    keep: usize,
) -> Result<(Vec<FleetLogRecord>, bool), String> {
    let key = format!("{FLEET_LOG_STREAM_PREFIX}:{role}");
    let start = since_ms.max(0).to_string();
    let mut end = Some("+".to_string());
    let mut read_count = 0usize;
    let mut records = Vec::new();

    while let Some(current_end) = end.take() {
        if read_count >= FLEET_LOG_MAX_ENTRIES_PER_STREAM {
            break;
        }
        let entries = valkey
            .xrevrange(&key, &current_end, &start, FLEET_LOG_READ_PAGE_SIZE)
            .await
            .map_err(|err| err.to_string())?;
        read_count += entries.len();
        let page_len = entries.len();
        let last_id = entries.last().map(|(id, _)| id.clone());
        for (id, fields) in entries {
            let Some(record) = parse_fleet_log_entry(role, &id, &fields) else {
                continue;
            };
            if !is_warning_or_error(record.level) {
                continue;
            }
            if records.len() >= keep {
                return Ok((records, true));
            }
            records.push(record);
        }
        if page_len < FLEET_LOG_READ_PAGE_SIZE {
            break;
        }
        end = last_id.as_deref().and_then(previous_stream_id);
    }

    Ok((records, false))
}

async fn read_fleet_replicas(
    valkey: &ValkeyCacheBackend,
    since_ms: i64,
    now_ms: i64,
) -> Result<Vec<Value>, String> {
    let written = valkey
        .hash_entries(FLEET_LOG_REPLICAS_KEY)
        .await
        .map_err(|err| err.to_string())?;
    let mut replicas: Vec<(usize, &'static str, String)> = Vec::new();
    let mut forgotten: Vec<String> = Vec::new();
    let cutoff = now_ms - FLEET_LOG_KEPT_FOR_MS;

    for (field, value) in written {
        let parsed_field: Option<(&'static str, String)> =
            serde_json::from_str::<Value>(&field).ok().and_then(|val| {
                let arr = val.as_array()?;
                if arr.len() != 2 {
                    return None;
                }
                let role_str = arr[0].as_str()?;
                let role = FLEET_ROLES.iter().copied().find(|r| *r == role_str)?;
                let replica = arr[1].as_str().filter(|s| !s.is_empty())?.to_string();
                Some((role, replica))
            });
        let last_ms = value.trim().parse::<f64>().ok().filter(|v| v.is_finite());
        let (Some((role, replica)), Some(last_ms)) = (parsed_field, last_ms) else {
            forgotten.push(field);
            continue;
        };
        if (last_ms as i64) < cutoff {
            forgotten.push(field);
            continue;
        }
        if (last_ms as i64) >= since_ms {
            let role_idx = FLEET_ROLES.iter().position(|r| *r == role).unwrap_or(99);
            replicas.push((role_idx, role, replica));
        }
    }

    if !forgotten.is_empty() {
        let _ = valkey.hash_delete(FLEET_LOG_REPLICAS_KEY, &forgotten).await;
    }

    replicas.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)));
    Ok(replicas
        .into_iter()
        .map(|(_, role, replica)| json!({ "role": role, "replica": replica }))
        .collect())
}

async fn application_logs(state: &AdminState, now: DateTime<Utc>) -> Value {
    let role = fleet_role_of_app_role(&state.health_settings().app_role);
    let replica = current_hostname();
    let answered_by = json!({ "role": role, "replica": replica });
    let query_json = json!({
        "level": "warnings",
        "roles": [],
        "replica": null,
        "minutes": 1440,
        "search": null,
        "limit": null,
        "limitPerRole": SUPPORT_BUNDLE_LOG_LINES_PER_ROLE,
    });

    let fallback = |reason: String| {
        let scrubbed_reason = scrub_secrets_from_message(&reason);
        let note = format!(
            "{scrubbed_reason} These are only the recent lines of the app process that answered ({replica}), from its memory: use kubectl logs or docker compose logs for the others."
        )
        .trim()
        .to_string();
        json!({
            "source": "this-process",
            "note": note,
            "count": 0,
            "isTruncated": false,
            "keptForHours": FLEET_LOG_KEPT_FOR_HOURS,
            "answeredBy": answered_by,
            "unavailableReason": if scrubbed_reason.is_empty() { Value::Null } else { json!(scrubbed_reason) },
            "replicas": [answered_by],
            "query": query_json,
            "entries": [],
        })
    };

    let Some(valkey) = state.cache_backend().and_then(|c| c.as_valkey()) else {
        return fallback("Valkey is not connected.".to_string());
    };

    let now_ms = now.timestamp_millis();
    let since_ms = (now_ms - FLEET_LOG_KEPT_FOR_MS).max(0);
    let stream_futs = FLEET_ROLES
        .iter()
        .map(|r| read_fleet_role_stream(valkey, r, since_ms, SUPPORT_BUNDLE_LOG_LINES_PER_ROLE));
    let stream_results = futures::future::try_join_all(stream_futs).await;
    let streams = match stream_results {
        Ok(streams) => streams,
        Err(err) => return fallback(err),
    };
    let replicas = match read_fleet_replicas(valkey, since_ms, now_ms).await {
        Ok(r) => r,
        Err(err) => return fallback(err),
    };

    let mut is_truncated = false;
    let mut records: Vec<FleetLogRecord> = Vec::new();
    for (mut role_records, more) in streams {
        if more {
            is_truncated = true;
        }
        role_records.sort_by(|a, b| b.time_ms.cmp(&a.time_ms).then_with(|| b.id.cmp(&a.id)));
        if role_records.len() > SUPPORT_BUNDLE_LOG_LINES_PER_ROLE {
            is_truncated = true;
            role_records.truncate(SUPPORT_BUNDLE_LOG_LINES_PER_ROLE);
        }
        records.extend(role_records);
    }
    records.sort_by(|a, b| b.time_ms.cmp(&a.time_ms).then_with(|| b.id.cmp(&a.id)));

    let entries: Vec<Value> = records
        .into_iter()
        .map(|record| {
            json!({
                "id": record.id,
                "time": record.time,
                "level": record.level,
                "role": record.role,
                "replica": record.replica,
                "reference": record.reference,
                "message": scrub_secrets_from_message(&record.message),
                "stack": record.stack.map(|s| scrub_secrets_from_message(&s)),
            })
        })
        .collect();

    json!({
        "source": "fleet",
        "note": format!(
            "The warnings and errors of every OneUptime process - the app, the workers, ingest, the telemetry writers, the status pages, the global probes and the global Runner - kept in Valkey for {FLEET_LOG_KEPT_FOR_HOURS} hours, newest first. Lines below WARN are kept only while a service's log level is raised. Every line a process printed is in its container's log: kubectl logs or docker compose logs."
        ),
        "count": entries.len(),
        "isTruncated": is_truncated,
        "keptForHours": FLEET_LOG_KEPT_FOR_HOURS,
        "answeredBy": answered_by,
        "unavailableReason": null,
        "replicas": replicas,
        "query": query_json,
        "entries": entries,
    })
}

async fn postgres_logs(pool: Option<&PgPool>) -> Value {
    let mut result = json!({
        "connected": false,
        "available": false,
        "note": null,
        "logFile": null,
        "logTail": null,
    });
    let Some(pool) = pool else {
        return result;
    };

    let logfile_res: Result<Option<String>, sqlx::Error> =
        sqlx::query_scalar("SELECT pg_current_logfile()::text AS logfile")
            .fetch_one(pool)
            .await;
    let log_file = match logfile_res {
        Ok(file) => {
            result["connected"] = json!(true);
            file.filter(|s| !s.is_empty())
        }
        Err(err) => {
            tracing::error!("AdminHealth: failed to read Postgres logs: {err}");
            result["note"] = json!(PG_LOGS_ERROR_NOTE);
            return result;
        }
    };
    let Some(log_file) = log_file else {
        result["note"] = json!(PG_LOGS_OFF_NOTE);
        return result;
    };
    result["logFile"] = json!(log_file);

    let size: Option<i64> = sqlx::query_scalar("SELECT size::bigint FROM pg_stat_file($1)")
        .bind(&log_file)
        .fetch_one(pool)
        .await
        .ok();
    let (offset, length) = match size {
        Some(s) if s > PG_LOG_TAIL_BYTES => (s - PG_LOG_TAIL_BYTES, PG_LOG_TAIL_BYTES),
        Some(s) => (0, s.max(0)),
        None => (0, PG_LOG_TAIL_BYTES),
    };

    match sqlx::query_scalar::<_, Option<String>>("SELECT pg_read_file($1, $2, $3) AS content")
        .bind(&log_file)
        .bind(offset)
        .bind(length)
        .fetch_one(pool)
        .await
    {
        Ok(content) => {
            let scrubbed = scrub_secrets_from_text(&content.unwrap_or_default());
            let all_lines: Vec<String> = scrubbed.lines().map(str::to_string).collect();
            let start = all_lines.len().saturating_sub(PG_LOG_TAIL_MAX_LINES);
            result["logTail"] = json!(&all_lines[start..]);
            result["available"] = json!(true);
        }
        Err(err) => {
            tracing::error!("AdminHealth: failed to read Postgres log file: {err}");
            result["note"] = json!(PG_LOGS_ERROR_NOTE);
        }
    }

    result
}

async fn clickhouse_logs(client: Option<&ClickHouseClient>) -> Value {
    let mut result = json!({
        "connected": false,
        "note": CLICKHOUSE_LOGS_NOTE,
        "errors": [],
        "recentLogEntries": [],
        "failedQueries": [],
        "crashes": [],
    });
    let Some(client) = client else {
        return result;
    };
    if ch_rows(client, "SELECT 1 AS ok").await.is_err() {
        return result;
    }
    result["connected"] = json!(true);

    if let Some(rows) = ch_probe(
        client,
        "SELECT name, code, value AS count, toString(last_error_time) AS last_error_time, substring(last_error_message, 1, 1000) AS last_error_message FROM system.errors WHERE value > 0 ORDER BY last_error_time DESC LIMIT 100",
        "system.errors",
    )
    .await
    {
        result["errors"] = Value::Array(
            rows.iter()
                .map(|row| {
                    let msg = row
                        .get("last_error_message")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(scrub_secrets_from_message);
                    json!({
                        "name": text_of(row.get("name")),
                        "code": row.get("code").map_or(Value::Null, to_number_or_null),
                        "count": row.get("count").map_or(Value::Null, to_number_or_null),
                        "lastErrorTime": row.get("last_error_time").map_or(Value::Null, to_iso_or_null),
                        "lastErrorMessage": msg,
                    })
                })
                .collect(),
        );
    }

    if let Some(rows) = ch_probe(
        client,
        "SELECT toString(event_time) AS event_time, level, logger_name, substring(message, 1, 1000) AS message FROM system.text_log WHERE level IN ('Fatal','Critical','Error','Warning') ORDER BY event_time DESC LIMIT 200",
        "system.text_log",
    )
    .await
    {
        result["recentLogEntries"] = Value::Array(
            rows.iter()
                .map(|row| {
                    json!({
                        "time": row.get("event_time").map_or(Value::Null, to_iso_or_null),
                        "level": text_of(row.get("level")),
                        "logger": text_of(row.get("logger_name")),
                        "message": scrub_secrets_from_text(&text_of(row.get("message"))),
                    })
                })
                .collect(),
        );
    }

    // Deliberately excludes `query` text (may hold row predicates).
    if let Some(rows) = ch_probe(
        client,
        "SELECT toString(event_time) AS event_time, query_id, type, exception_code, substring(exception, 1, 1000) AS exception FROM system.query_log WHERE exception != '' ORDER BY event_time DESC LIMIT 50",
        "system.query_log",
    )
    .await
    {
        result["failedQueries"] = Value::Array(
            rows.iter()
                .map(|row| {
                    json!({
                        "time": row.get("event_time").map_or(Value::Null, to_iso_or_null),
                        "queryId": text_of(row.get("query_id")),
                        "type": text_of(row.get("type")),
                        "exceptionCode": row.get("exception_code").map_or(Value::Null, to_number_or_null),
                        "exception": scrub_secrets_from_message(&text_of(row.get("exception"))),
                    })
                })
                .collect(),
        );
    }

    if let Some(rows) = ch_probe(
        client,
        "SELECT toString(event_time) AS event_time, signal, thread_id, query_id, arrayStringConcat(trace_full, '\\n') AS trace FROM system.crash_log ORDER BY event_time DESC LIMIT 5",
        "system.crash_log",
    )
    .await
    {
        result["crashes"] = Value::Array(
            rows.iter()
                .map(|row| {
                    json!({
                        "time": row.get("event_time").map_or(Value::Null, to_iso_or_null),
                        "signal": row.get("signal").map_or(Value::Null, to_number_or_null),
                        "threadId": row.get("thread_id").map_or(Value::Null, to_number_or_null),
                        "queryId": text_of(row.get("query_id")),
                        "trace": clip_chars(&scrub_secrets_from_text(&text_of(row.get("trace"))), 4000),
                    })
                })
                .collect(),
        );
    }

    result
}

async fn redis_logs(valkey: Option<&ValkeyCacheBackend>) -> Value {
    let mut result = json!({
        "connected": false,
        "note": REDIS_LOGS_NOTE,
        "slowlog": [],
        "errorStats": [],
        "stats": null,
    });
    let Some(valkey) = valkey else {
        return result;
    };

    let stats_res = valkey.info_section("stats").await;
    let Ok(stats_raw) = stats_res else {
        return result;
    };
    result["connected"] = json!(true);

    let parsed_stats = parse_redis_info(&stats_raw);
    result["stats"] = json!({
        "totalConnectionsReceived": info_number_or_null(&parsed_stats, "total_connections_received"),
        "totalCommandsProcessed": info_number_or_null(&parsed_stats, "total_commands_processed"),
        "rejectedConnections": info_number_or_null(&parsed_stats, "rejected_connections"),
        "expiredKeys": info_number_or_null(&parsed_stats, "expired_keys"),
        "evictedKeys": info_number_or_null(&parsed_stats, "evicted_keys"),
        "keyspaceHits": info_number_or_null(&parsed_stats, "keyspace_hits"),
        "keyspaceMisses": info_number_or_null(&parsed_stats, "keyspace_misses"),
        "instantaneousOpsPerSec": info_number_or_null(&parsed_stats, "instantaneous_ops_per_sec"),
    });

    if let Ok(entries) = valkey.slowlog_get(32).await {
        result["slowlog"] = Value::Array(
            entries
                .into_iter()
                .map(|entry| {
                    let at = Utc.timestamp_opt(entry.timestamp_secs, 0).single().map(iso);
                    let command = clip_chars(&scrub_secrets_from_text(&entry.args.join(" ")), 500);
                    json!({
                        "id": entry.id,
                        "at": at,
                        "durationMs": js_number(entry.duration_us as f64 / 1000.0),
                        "command": command,
                        "client": entry.client,
                    })
                })
                .collect(),
        );
    }

    if let Ok(error_stats_raw) = valkey.info_section("errorstats").await {
        let parsed = parse_redis_info(&error_stats_raw);
        result["errorStats"] = Value::Array(
            parsed
                .into_iter()
                .map(|(key, detail)| {
                    json!({
                        "error": key.strip_prefix("errorstat_").unwrap_or(&key),
                        "detail": detail,
                    })
                })
                .collect(),
        );
    }

    result
}

pub async fn diagnostic_logs(state: &AdminState, now: DateTime<Utc>) -> Value {
    let pool = state.postgres_pool();
    let ch = state.clickhouse_client().map(std::sync::Arc::as_ref);
    let valkey = state.cache_backend().and_then(|c| c.as_valkey());
    let (application, postgres, clickhouse, redis) = tokio::join!(
        application_logs(state, now),
        postgres_logs(pool),
        clickhouse_logs(ch),
        redis_logs(valkey),
    );
    json!({
        "application": application,
        "postgres": postgres,
        "clickhouse": clickhouse,
        "redis": redis,
        "containerLogsNote": CONTAINER_LOGS_NOTE,
    })
}

// ---------------------------------------------------------------------------
// 6. `postgresDiagnostics` (`getPostgresDiagnostics`)
// ---------------------------------------------------------------------------

pub async fn postgres_diagnostics(pool: Option<&PgPool>) -> Value {
    let mut result = json!({
        "connected": false,
        "settings": [],
        "connections": null,
        "topTablesBySize": [],
    });
    let Some(pool) = pool else {
        return result;
    };

    let setting_rows = match sqlx::query(
        r#"SELECT name::text AS name, setting::text AS setting, unit::text AS unit
           FROM pg_settings
           WHERE name IN (
             'max_connections','shared_buffers','work_mem','maintenance_work_mem',
             'effective_cache_size','statement_timeout','idle_in_transaction_session_timeout',
             'autovacuum','autovacuum_max_workers','autovacuum_naptime',
             'max_parallel_workers','max_worker_processes','max_wal_size','server_version'
           )
           ORDER BY name ASC"#,
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!("AdminHealth: failed to read Postgres diagnostics: {err}");
            return result;
        }
    };

    result["connected"] = json!(true);
    result["settings"] = Value::Array(
        setting_rows
            .iter()
            .map(|row| {
                json!({
                    "name": row.try_get::<String, _>("name").unwrap_or_default(),
                    "value": row.try_get::<String, _>("setting").unwrap_or_default(),
                    "unit": row.try_get::<Option<String>, _>("unit").ok().flatten(),
                })
            })
            .collect(),
    );

    if let Ok(Some(conn)) = sqlx::query(
        r#"SELECT
             count(*)::float8 AS total,
             (count(*) FILTER (WHERE state = 'active'))::float8 AS active,
             (count(*) FILTER (WHERE state = 'idle'))::float8 AS idle,
             (count(*) FILTER (WHERE state = 'idle in transaction'))::float8 AS idle_in_transaction,
             (count(*) FILTER (WHERE wait_event_type = 'Lock'))::float8 AS waiting_on_lock,
             COALESCE(ROUND(EXTRACT(EPOCH FROM max(now() - xact_start))), 0)::float8 AS longest_transaction_seconds,
             COALESCE(ROUND(EXTRACT(EPOCH FROM max(now() - query_start) FILTER (WHERE state = 'active'))), 0)::float8 AS longest_active_query_seconds,
             COALESCE(ROUND(EXTRACT(EPOCH FROM max(now() - state_change) FILTER (WHERE state = 'idle in transaction'))), 0)::float8 AS longest_idle_in_transaction_seconds
           FROM pg_stat_activity
           WHERE datname = current_database()"#,
    )
    .fetch_optional(pool)
    .await
    {
        result["connections"] = json!({
            "total": pg_num(&conn, "total"),
            "active": pg_num(&conn, "active"),
            "idle": pg_num(&conn, "idle"),
            "idleInTransaction": pg_num(&conn, "idle_in_transaction"),
            "waitingOnLock": pg_num(&conn, "waiting_on_lock"),
            "longestTransactionSeconds": pg_num(&conn, "longest_transaction_seconds"),
            "longestActiveQuerySeconds": pg_num(&conn, "longest_active_query_seconds"),
            "longestIdleInTransactionSeconds": pg_num(&conn, "longest_idle_in_transaction_seconds"),
        });
    }

    if let Ok(table_rows) = sqlx::query(
        r#"SELECT
             relname::text AS table_name,
             n_live_tup::float8 AS live_tuples,
             n_dead_tup::float8 AS dead_tuples,
             n_tup_upd::float8 AS updates,
             n_tup_hot_upd::float8 AS hot_updates,
             n_tup_ins::float8 AS inserts,
             n_tup_del::float8 AS deletes,
             last_autovacuum,
             last_autoanalyze,
             pg_total_relation_size(relid)::float8 AS total_bytes
           FROM pg_stat_user_tables
           ORDER BY pg_total_relation_size(relid) DESC
           LIMIT 20"#,
    )
    .fetch_all(pool)
    .await
    {
        result["topTablesBySize"] = Value::Array(
            table_rows
                .iter()
                .map(|row| {
                    json!({
                        "name": row.try_get::<String, _>("table_name").unwrap_or_default(),
                        "liveTuples": pg_num(row, "live_tuples"),
                        "deadTuples": pg_num(row, "dead_tuples"),
                        "updates": pg_num(row, "updates"),
                        "hotUpdates": pg_num(row, "hot_updates"),
                        "inserts": pg_num(row, "inserts"),
                        "deletes": pg_num(row, "deletes"),
                        "lastAutovacuum": pg_iso(row, "last_autovacuum"),
                        "lastAutoanalyze": pg_iso(row, "last_autoanalyze"),
                        "totalSizeInBytes": pg_num(row, "total_bytes"),
                    })
                })
                .collect(),
        );
    }

    result
}

// ---------------------------------------------------------------------------
// 7. `postgresClusterHealth` (`getPostgresClusterHealth`)
// ---------------------------------------------------------------------------

const PG_IDENTITY_SQL: &str = r#"SELECT
       current_setting('cluster_name', true) AS cluster_name,
       current_setting('server_version') AS server_version,
       pg_is_in_recovery() AS in_recovery,
       ROUND(EXTRACT(EPOCH FROM (now() - pg_postmaster_start_time())))::float8 AS uptime_seconds"#;

const PG_REPLICATION_SQL: &str = r#"SELECT COALESCE(json_agg(json_build_object(
       'applicationName', NULLIF(application_name, ''),
       'clientAddr', host(client_addr),
       'state', NULLIF(state, ''),
       'syncState', NULLIF(sync_state, ''),
       'writeLagSeconds', COALESCE(EXTRACT(EPOCH FROM write_lag), 0)::float8,
       'flushLagSeconds', COALESCE(EXTRACT(EPOCH FROM flush_lag), 0)::float8,
       'replayLagSeconds', COALESCE(EXTRACT(EPOCH FROM replay_lag), 0)::float8,
       'bytesBehind', (CASE WHEN pg_is_in_recovery() THEN NULL
                            ELSE pg_wal_lsn_diff(pg_current_wal_lsn(), replay_lsn) END)::float8
     ) ORDER BY application_name ASC), '[]'::json) AS answer
     FROM pg_stat_replication"#;

const PG_SLOTS_SQL: &str = r#"SELECT COALESCE(json_agg(json_build_object(
       'slotName', NULLIF(slot_name::text, ''),
       'slotType', NULLIF(slot_type, ''),
       'active', COALESCE(active, false),
       'walStatus', COALESCE(wal_status, 'unknown'),
       'retainedBytes', (CASE WHEN pg_is_in_recovery() THEN NULL
                              ELSE pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) END)::float8,
       'safeWalSizeBytes', safe_wal_size::float8
     ) ORDER BY slot_name ASC), '[]'::json) AS answer
     FROM pg_replication_slots"#;

const PG_CLUSTER_CONNECTIONS_SQL: &str = r#"SELECT
       (SELECT setting::int FROM pg_settings WHERE name = 'max_connections')::float8 AS max_connections,
       (count(*) FILTER (WHERE backend_type = 'client backend'))::float8 AS total,
       (count(*) FILTER (WHERE backend_type = 'client backend' AND state = 'active'))::float8 AS active,
       (count(*) FILTER (WHERE backend_type = 'client backend' AND state = 'idle'))::float8 AS idle,
       (count(*) FILTER (WHERE backend_type = 'client backend' AND state = 'idle in transaction'))::float8 AS idle_in_transaction,
       (count(*) FILTER (WHERE wait_event_type = 'Lock'))::float8 AS waiting_on_lock,
       (count(*) FILTER (WHERE cardinality(pg_blocking_pids(pid)) > 0))::float8 AS blocked,
       COALESCE(ROUND(EXTRACT(EPOCH FROM max(now() - xact_start))), 0)::float8 AS longest_transaction_seconds,
       COALESCE(ROUND(EXTRACT(EPOCH FROM max(now() - query_start) FILTER (WHERE state = 'active'))), 0)::float8 AS longest_active_query_seconds,
       COALESCE(ROUND(EXTRACT(EPOCH FROM max(now() - state_change) FILTER (WHERE state = 'idle in transaction'))), 0)::float8 AS longest_idle_in_transaction_seconds
     FROM pg_stat_activity"#;

const PG_DATABASE_SQL: &str = r#"SELECT
       numbackends::float8 AS numbackends,
       xact_commit::float8 AS xact_commit,
       xact_rollback::float8 AS xact_rollback,
       (CASE WHEN (blks_hit + blks_read) > 0
             THEN ROUND(blks_hit::numeric / (blks_hit + blks_read) * 100, 2)
             ELSE NULL END)::float8 AS cache_hit_ratio,
       deadlocks::float8 AS deadlocks,
       conflicts::float8 AS conflicts,
       temp_files::float8 AS temp_files,
       temp_bytes::float8 AS temp_bytes,
       stats_reset
     FROM pg_stat_database
     WHERE datname = current_database()"#;

const PG_WRAPAROUND_SQL: &str = r#"SELECT
       max(age(datfrozenxid))::float8 AS max_xid_age,
       (SELECT setting::bigint FROM pg_settings WHERE name = 'autovacuum_freeze_max_age')::float8 AS freeze_max_age
     FROM pg_database"#;

const PG_DEAD_TUPLES_SQL: &str = r#"SELECT
       schemaname::text AS schemaname,
       relname::text AS relname,
       n_dead_tup::float8 AS dead_tuples,
       n_live_tup::float8 AS live_tuples,
       last_autovacuum,
       last_autoanalyze,
       pg_total_relation_size(relid)::float8 AS total_bytes
     FROM pg_stat_user_tables
     ORDER BY n_dead_tup DESC
     LIMIT 8"#;

const PG_CLUSTER_TABLE_SIZES_SQL: &str = r#"SELECT
       s.schemaname::text AS schemaname,
       s.relname::text AS relname,
       pg_total_relation_size(s.relid)::float8 AS total_bytes,
       (pg_table_size(s.relid)
         - COALESCE(pg_total_relation_size(c.reltoastrelid), 0))::float8 AS table_bytes,
       pg_indexes_size(s.relid)::float8 AS index_bytes,
       COALESCE(pg_total_relation_size(c.reltoastrelid), 0)::float8 AS toast_bytes,
       s.n_live_tup::float8 AS live_tuples,
       s.n_dead_tup::float8 AS dead_tuples
     FROM pg_stat_user_tables s
     JOIN pg_class c ON c.oid = s.relid
     ORDER BY pg_total_relation_size(s.relid) DESC
     LIMIT 10"#;

fn pg_qualified_table_name(row: &PgRow) -> String {
    let schema: String = row.try_get("schemaname").unwrap_or_default();
    let table: String = row.try_get("relname").unwrap_or_default();
    format!("{schema}.{table}")
}

pub async fn postgres_cluster_health(pool: Option<&PgPool>) -> Value {
    let mut result = json!({
        "connected": false,
        "clusterName": null,
        "serverVersion": null,
        "isInRecovery": false,
        "role": null,
        "uptimeSeconds": null,
        "replication": [],
        "replicationSlots": [],
        "connections": null,
        "database": null,
        "wraparound": null,
        "topTablesByDeadTuples": [],
        "topTablesBySize": [],
        "databaseSizeInBytes": null,
    });
    let Some(pool) = pool else {
        return result;
    };
    if sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(pool)
        .await
        .is_err()
    {
        tracing::error!("AdminHealth: failed to read Postgres cluster health");
        return result;
    }
    result["connected"] = json!(true);

    if let Ok(Some(identity)) = sqlx::query(PG_IDENTITY_SQL).fetch_optional(pool).await {
        let in_recovery = pg_bool(&identity, "in_recovery");
        let role = if in_recovery { "standby" } else { "primary" };
        result["clusterName"] = pg_text(&identity, "cluster_name");
        result["serverVersion"] = pg_text(&identity, "server_version");
        result["isInRecovery"] = json!(in_recovery);
        result["role"] = json!(role);
        result["uptimeSeconds"] = pg_num(&identity, "uptime_seconds");
    }

    if let Ok(answer) = sqlx::query_scalar::<_, Value>(PG_REPLICATION_SQL)
        .fetch_one(pool)
        .await
    {
        result["replication"] = answer;
    }

    if let Ok(answer) = sqlx::query_scalar::<_, Value>(PG_SLOTS_SQL)
        .fetch_one(pool)
        .await
    {
        result["replicationSlots"] = answer;
    }

    if let Ok(Some(conn)) = sqlx::query(PG_CLUSTER_CONNECTIONS_SQL)
        .fetch_optional(pool)
        .await
    {
        result["connections"] = json!({
            "maxConnections": pg_num(&conn, "max_connections"),
            "total": pg_num(&conn, "total"),
            "active": pg_num(&conn, "active"),
            "idle": pg_num(&conn, "idle"),
            "idleInTransaction": pg_num(&conn, "idle_in_transaction"),
            "waitingOnLock": pg_num(&conn, "waiting_on_lock"),
            "blocked": pg_num(&conn, "blocked"),
            "longestTransactionSeconds": pg_num(&conn, "longest_transaction_seconds"),
            "longestActiveQuerySeconds": pg_num(&conn, "longest_active_query_seconds"),
            "longestIdleInTransactionSeconds": pg_num(&conn, "longest_idle_in_transaction_seconds"),
        });
    }

    if let Ok(Some(db)) = sqlx::query(PG_DATABASE_SQL).fetch_optional(pool).await {
        result["database"] = json!({
            "numBackends": pg_num(&db, "numbackends"),
            "xactCommit": pg_num(&db, "xact_commit"),
            "xactRollback": pg_num(&db, "xact_rollback"),
            "cacheHitRatio": pg_num(&db, "cache_hit_ratio"),
            "deadlocks": pg_num(&db, "deadlocks"),
            "conflicts": pg_num(&db, "conflicts"),
            "tempFiles": pg_num(&db, "temp_files"),
            "tempBytes": pg_num(&db, "temp_bytes"),
            "statsReset": pg_iso(&db, "stats_reset"),
        });
    }

    if let Ok(Some(wrap)) = sqlx::query(PG_WRAPAROUND_SQL).fetch_optional(pool).await {
        result["wraparound"] = json!({
            "maxXidAge": pg_num(&wrap, "max_xid_age"),
            "autovacuumFreezeMaxAge": pg_num(&wrap, "freeze_max_age"),
        });
    }

    if let Ok(rows) = sqlx::query(PG_DEAD_TUPLES_SQL).fetch_all(pool).await {
        result["topTablesByDeadTuples"] = Value::Array(
            rows.iter()
                .map(|row| {
                    json!({
                        "name": pg_qualified_table_name(row),
                        "deadTuples": pg_num(row, "dead_tuples"),
                        "liveTuples": pg_num(row, "live_tuples"),
                        "lastAutovacuum": pg_iso(row, "last_autovacuum"),
                        "lastAutoanalyze": pg_iso(row, "last_autoanalyze"),
                        "totalSizeInBytes": pg_num(row, "total_bytes"),
                    })
                })
                .collect(),
        );
    }

    if let Ok(rows) = sqlx::query(PG_CLUSTER_TABLE_SIZES_SQL)
        .fetch_all(pool)
        .await
    {
        result["topTablesBySize"] = Value::Array(
            rows.iter()
                .map(|row| {
                    json!({
                        "name": pg_qualified_table_name(row),
                        "totalSizeInBytes": pg_num(row, "total_bytes"),
                        "tableSizeInBytes": pg_num(row, "table_bytes"),
                        "indexSizeInBytes": pg_num(row, "index_bytes"),
                        "toastSizeInBytes": pg_num(row, "toast_bytes"),
                        "liveTuples": pg_num(row, "live_tuples"),
                        "deadTuples": pg_num(row, "dead_tuples"),
                    })
                })
                .collect(),
        );
    }

    result["databaseSizeInBytes"] = postgres_stats(Some(pool)).await["databaseSizeInBytes"].clone();
    result
}

// ---------------------------------------------------------------------------
// 8. `postgresSessionDiagnostics` (`getRedactedPostgresSessionDiagnostics`)
// ---------------------------------------------------------------------------

pub async fn postgres_session_diagnostics(state: &AdminState, now: DateTime<Utc>) -> Value {
    let Some(pool) = state.postgres_pool() else {
        return Value::Null;
    };
    let expected = state.health_settings().postgres_health.session;
    let expected_lock_ms =
        expected.and_then(|s| (s.lock_timeout_ms > 0).then_some(s.lock_timeout_ms));
    let expected_stmt_ms =
        expected.and_then(|s| (s.statement_timeout_ms > 0).then_some(s.statement_timeout_ms));
    let expected_jit_off = expected.is_some_and(|s| s.disable_jit);
    let checked_at = iso(now);

    let read = async {
        let mut conn = pool.acquire().await?;
        let lock_timeout: String = sqlx::query_scalar("SHOW lock_timeout")
            .fetch_one(&mut *conn)
            .await?;
        let jit: String = sqlx::query_scalar("SHOW jit").fetch_one(&mut *conn).await?;
        let statement_timeout: String = sqlx::query_scalar("SHOW statement_timeout")
            .fetch_one(&mut *conn)
            .await?;
        let (role, database): (String, String) =
            sqlx::query_as("SELECT current_user::text, current_database()::text")
                .fetch_one(&mut *conn)
                .await?;
        Ok::<_, sqlx::Error>((lock_timeout, jit, statement_timeout, role, database))
    }
    .await;

    match read {
        Ok((lock_raw, jit_raw, stmt_raw, role, database)) => {
            let lock_timeout = lock_raw.trim().to_string();
            let lock_timeout_ms = parse_duration_ms(&lock_timeout);
            let jit = jit_raw.trim().to_ascii_lowercase();
            let statement_timeout = stmt_raw.trim().to_string();
            let statement_timeout_ms = parse_duration_ms(&statement_timeout);

            let lock_stripped = expected_lock_ms.is_some() && lock_timeout_ms == Some(0);
            let jit_stripped = expected_jit_off && jit == "on";
            let stmt_stripped = expected_stmt_ms.is_some() && statement_timeout_ms == Some(0);

            let esc_role = role.replace('"', "\"\"");
            let esc_db = database.replace('"', "\"\"");
            let mut warnings = Vec::new();
            if let (true, Some(exp)) = (lock_stripped, expected_lock_ms) {
                warnings.push(scrub_secrets_from_message(&format!(
                    "Postgres session lock_timeout is 0 (expected {exp}ms). A connection pooler such as PgBouncer in transaction mode likely stripped client startup parameters (ignore_startup_parameters in pgbouncer.ini). Enforce lock_timeout on the Postgres role so row-lock convoys cannot stall the pool: ALTER ROLE \"{esc_role}\" IN DATABASE \"{esc_db}\" SET lock_timeout = '{exp}ms';"
                )));
            }
            if jit_stripped {
                warnings.push(scrub_secrets_from_message(&format!(
                    "Postgres session jit is \"on\" (expected \"off\"). A connection pooler such as PgBouncer in transaction mode likely stripped libpq startup options (ignore_startup_parameters in pgbouncer.ini). Disable JIT on the Postgres role or database to avoid 170-270ms per-query compilation stalls: ALTER ROLE \"{esc_role}\" IN DATABASE \"{esc_db}\" SET jit = off;"
                )));
            }
            if let (true, Some(exp)) = (stmt_stripped, expected_stmt_ms) {
                warnings.push(scrub_secrets_from_message(&format!(
                    "Postgres session statement_timeout is 0 (expected {exp}ms). A connection pooler such as PgBouncer in transaction mode likely stripped client startup parameters (ignore_startup_parameters in pgbouncer.ini). Enforce statement_timeout on the Postgres role: ALTER ROLE \"{esc_role}\" IN DATABASE \"{esc_db}\" SET statement_timeout = '{exp}ms';"
                )));
            }

            json!({
                "checkedAt": checked_at,
                "lockTimeout": if lock_timeout.is_empty() { Value::Null } else { json!(lock_timeout) },
                "lockTimeoutMs": lock_timeout_ms,
                "expectedLockTimeoutMs": expected_lock_ms,
                "lockTimeoutStripped": lock_stripped,
                "jit": if jit.is_empty() { Value::Null } else { json!(jit) },
                "expectedJitOff": expected_jit_off,
                "jitStripped": jit_stripped,
                "statementTimeout": if statement_timeout.is_empty() { Value::Null } else { json!(statement_timeout) },
                "statementTimeoutMs": statement_timeout_ms,
                "expectedStatementTimeoutMs": expected_stmt_ms,
                "statementTimeoutStripped": stmt_stripped,
                "startupParametersStripped": lock_stripped || jit_stripped || stmt_stripped,
                "warnings": warnings,
                "error": null,
            })
        }
        Err(err) => json!({
            "checkedAt": checked_at,
            "lockTimeout": null,
            "lockTimeoutMs": null,
            "expectedLockTimeoutMs": expected_lock_ms,
            "lockTimeoutStripped": false,
            "jit": null,
            "expectedJitOff": expected_jit_off,
            "jitStripped": false,
            "statementTimeout": null,
            "statementTimeoutMs": null,
            "expectedStatementTimeoutMs": expected_stmt_ms,
            "statementTimeoutStripped": false,
            "startupParametersStripped": false,
            "warnings": [],
            "error": scrub_secrets_from_message(&err.to_string()),
        }),
    }
}

// ---------------------------------------------------------------------------
// 9. `clickhouseDiagnostics` (`getClickhouseDiagnostics`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
enum ChCell {
    Text,
    Number,
    Message,
    Time,
}

fn project_ch_row(row: &ChRow, fields: &[(&str, &str, ChCell)]) -> Value {
    let mut out = Map::new();
    for (key, col, cell) in fields {
        let value = match cell {
            ChCell::Text => json!(text_of(row.get(*col))),
            ChCell::Number => row.get(*col).map_or(Value::Null, to_number_or_null),
            ChCell::Message => match row.get(*col) {
                Some(Value::String(text)) if !text.is_empty() => json!(clip_chars(
                    &scrub_secrets_from_message(text),
                    CH_MESSAGE_MAX_LENGTH
                )),
                _ => Value::Null,
            },
            ChCell::Time => row.get(*col).map_or(Value::Null, to_iso_or_null),
        };
        out.insert((*key).to_string(), value);
    }
    Value::Object(out)
}

fn project_ch_rows(rows: &[ChRow], fields: &[(&str, &str, ChCell)]) -> Value {
    Value::Array(rows.iter().map(|row| project_ch_row(row, fields)).collect())
}

const CLUSTER_FIELDS: &[(&str, &str, ChCell)] = &[
    ("shardNum", "shard_num", ChCell::Number),
    ("replicaNum", "replica_num", ChCell::Number),
    ("hostName", "host_name", ChCell::Text),
    ("errorsCount", "errors_count", ChCell::Number),
    ("slowdownsCount", "slowdowns_count", ChCell::Number),
    (
        "estimatedRecoveryTime",
        "estimated_recovery_time",
        ChCell::Number,
    ),
];

const DDL_STATUS_FIELDS: &[(&str, &str, ChCell)] = &[
    ("host", "host", ChCell::Text),
    ("status", "status", ChCell::Text),
    ("count", "n", ChCell::Number),
];

const DDL_ITEM_FIELDS: &[(&str, &str, ChCell)] = &[
    ("entry", "entry", ChCell::Text),
    ("host", "host", ChCell::Text),
    ("status", "status", ChCell::Text),
    ("exceptionCode", "exception_code", ChCell::Number),
    ("exceptionText", "exception_text", ChCell::Message),
    ("queryDurationMs", "query_duration_ms", ChCell::Number),
];

const INSERT_TABLE_FIELDS: &[(&str, &str, ChCell)] = &[
    ("database", "database", ChCell::Text),
    ("table", "table", ChCell::Text),
    ("queueRows", "queue_rows", ChCell::Number),
    ("pendingFiles", "pending_files", ChCell::Number),
    ("pendingBytes", "pending_bytes", ChCell::Number),
    ("maxErrorCount", "max_error_count", ChCell::Number),
    ("lastExceptionTime", "last_exception_time", ChCell::Time),
];

const INSERT_ITEM_FIELDS: &[(&str, &str, ChCell)] = &[
    ("database", "database", ChCell::Text),
    ("table", "table", ChCell::Text),
    ("dataPath", "data_path", ChCell::Text),
    ("isBlocked", "is_blocked", ChCell::Number),
    ("errorCount", "error_count", ChCell::Number),
    ("lastException", "last_exception", ChCell::Message),
    ("lastExceptionTime", "last_exception_time", ChCell::Time),
    ("dataFiles", "data_files", ChCell::Number),
    (
        "dataCompressedBytes",
        "data_compressed_bytes",
        ChCell::Number,
    ),
];

const UNHEALTHY_REPLICA_FIELDS: &[(&str, &str, ChCell)] = &[
    ("database", "database", ChCell::Text),
    ("table", "table", ChCell::Text),
    ("isReadonly", "is_readonly", ChCell::Number),
    ("isSessionExpired", "is_session_expired", ChCell::Number),
    ("absoluteDelay", "absolute_delay", ChCell::Number),
    ("queueSize", "queue_size", ChCell::Number),
    ("totalReplicas", "total_replicas", ChCell::Number),
    ("activeReplicas", "active_replicas", ChCell::Number),
];

const REPLICATION_QUEUE_FIELDS: &[(&str, &str, ChCell)] = &[
    ("database", "database", ChCell::Text),
    ("table", "table", ChCell::Text),
    ("count", "n", ChCell::Number),
    ("maxTries", "max_tries", ChCell::Number),
    ("maxPostponed", "max_postponed", ChCell::Number),
];

const KEEPER_CONNECTION_FIELDS: &[(&str, &str, ChCell)] = &[
    ("name", "name", ChCell::Text),
    ("host", "host", ChCell::Text),
    ("isExpired", "is_expired", ChCell::Number),
    (
        "sessionUptimeSeconds",
        "session_uptime_elapsed_seconds",
        ChCell::Number,
    ),
    ("keeperApiVersion", "keeper_api_version", ChCell::Number),
];

fn classify_disk_tier(disk_name: &str, disk_type: &str) -> &'static str {
    let kind = disk_type.trim().to_lowercase();
    let name = disk_name.trim().to_lowercase();
    if kind.contains("cache") {
        return "cache";
    }
    if matches!(
        kind.as_str(),
        "s3" | "s3_plain"
            | "s3_plain_rewritable"
            | "object_storage"
            | "azure_blob_storage"
            | "gcs"
            | "hdfs"
            | "web"
    ) || kind.contains("s3")
        || kind.contains("object")
        || kind.contains("azure")
        || kind.contains("gcs")
    {
        return "cold";
    }
    if kind == "local" && name.contains("cache") {
        return "cache";
    }
    "hot"
}

fn space_bytes(value: Option<&Value>, tier: &str) -> Option<f64> {
    let parsed = value.and_then(number_of)?;
    if parsed < 0.0
        || (tier == "cold" && (parsed == 0.0 || parsed >= REMOTE_UNBOUNDED_SPACE_THRESHOLD))
    {
        return None;
    }
    Some(parsed)
}

fn row_name(row: &ChRow, field: &str) -> Option<String> {
    row.get(field)
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

fn build_tiered_storage_summary(
    disk_rows: &[ChRow],
    policy_rows: &[ChRow],
    per_node_part_rows: &[ChRow],
    cluster_part_rows: &[ChRow],
) -> Value {
    let mut parts_by_host_disk: HashMap<String, (f64, f64)> = HashMap::new();
    for row in per_node_part_rows {
        let Some(disk_name) = row_name(row, "disk_name") else {
            continue;
        };
        let host = row_name(row, "host").unwrap_or_else(|| "local".to_string());
        let entry = parts_by_host_disk
            .entry(format!("{}::{disk_name}", normalize_host_label(&host)))
            .or_insert((0.0, 0.0));
        entry.0 += row.get("bytes_on_disk").and_then(number_of).unwrap_or(0.0);
        entry.1 += row.get("parts").and_then(number_of).unwrap_or(0.0);
    }

    struct DiskEntry {
        host: String,
        name: String,
        tier: &'static str,
        free: Option<f64>,
        total: Option<f64>,
        bytes_on_disk: f64,
        json: Value,
    }

    let mut disks: Vec<DiskEntry> = Vec::new();
    let mut tier_by_disk: HashMap<String, &'static str> = HashMap::new();
    let mut seen_disks: HashSet<String> = HashSet::new();
    for row in disk_rows {
        let Some(name) = row_name(row, "name") else {
            continue;
        };
        let kind = row_name(row, "type").unwrap_or_else(|| "local".to_string());
        let host = row_name(row, "host").unwrap_or_else(|| "local".to_string());
        let tier = classify_disk_tier(&name, &kind);
        let (bytes_on_disk, parts) = parts_by_host_disk
            .get(&format!("{}::{name}", normalize_host_label(&host)))
            .copied()
            .unwrap_or((0.0, 0.0));
        seen_disks.insert(name.clone());
        tier_by_disk.entry(name.clone()).or_insert(tier);
        let cache_path = row
            .get("cache_path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(scrub_clickhouse_disk_path);
        let free = space_bytes(row.get("free_space"), tier);
        let total = space_bytes(row.get("total_space"), tier);
        disks.push(DiskEntry {
            json: json!({
                "host": host,
                "name": name,
                "type": kind,
                "tier": tier,
                "path": scrub_clickhouse_disk_path(&text_of(row.get("path"))),
                "cachePath": cache_path,
                "bytesOnDisk": js_number(bytes_on_disk),
                "activeParts": js_number(parts),
                "freeInBytes": free.map_or(Value::Null, js_number),
                "totalInBytes": total.map_or(Value::Null, js_number),
                "keepFreeInBytes": row.get("keep_free_space").map_or(Value::Null, to_number_or_null),
            }),
            host,
            name,
            tier,
            free,
            total,
            bytes_on_disk,
        });
    }

    let mut policies: Vec<(String, Vec<String>, Option<f64>, Value)> = Vec::new();
    let mut policies_seen: HashSet<String> = HashSet::new();
    for row in policy_rows {
        let Some(policy_name) = row_name(row, "policy_name") else {
            continue;
        };
        let volume_name = text_of(row.get("volume_name"));
        if !policies_seen.insert(format!("{policy_name}::{volume_name}")) {
            continue;
        }
        let policy_disks: Vec<String> = match row.get("disks") {
            Some(Value::Array(items)) => items.iter().map(|item| text_of(Some(item))).collect(),
            Some(Value::String(text)) => text
                .split(',')
                .map(str::trim)
                .filter(|disk| !disk.is_empty())
                .map(str::to_string)
                .collect(),
            _ => Vec::new(),
        };
        let move_factor = row.get("move_factor").and_then(number_of);
        policies.push((
            policy_name.clone(),
            policy_disks.clone(),
            move_factor,
            json!({
                "policyName": policy_name,
                "volumeName": volume_name,
                "volumePriority": row.get("volume_priority").map_or(Value::Null, to_number_or_null),
                "disks": policy_disks,
                "moveFactor": move_factor.map_or(Value::Null, js_number),
            }),
        ));
    }

    let has_object_storage = disks.iter().any(|d| d.tier == "cold");
    let mut hot_bytes = 0.0;
    let mut cold_bytes = 0.0;
    let valid_cluster_rows: Vec<&ChRow> = cluster_part_rows
        .iter()
        .filter(|row| row_name(row, "disk_name").is_some())
        .collect();
    if valid_cluster_rows.is_empty() {
        for disk in &disks {
            match disk.tier {
                "cold" => cold_bytes += disk.bytes_on_disk,
                "hot" => hot_bytes += disk.bytes_on_disk,
                _ => {}
            }
        }
    } else {
        for row in valid_cluster_rows {
            let bytes = row.get("bytes_on_disk").and_then(number_of).unwrap_or(0.0);
            let tier = row_name(row, "disk_name")
                .and_then(|d| tier_by_disk.get(&d).copied())
                .unwrap_or("hot");
            match tier {
                "cold" => cold_bytes += bytes,
                "hot" => hot_bytes += bytes,
                _ => {}
            }
        }
    }

    let mut cache_used = 0.0;
    let mut cache_total = 0.0;
    let mut has_cache_metrics = false;
    for disk in &disks {
        if let (Some(total), Some(free)) = (disk.total, disk.free) {
            if disk.tier == "cache" && total > 0.0 {
                has_cache_metrics = true;
                cache_total += total;
                cache_used += (total - free).max(0.0);
            }
        }
    }

    let mut warnings: Vec<Value> = Vec::new();
    if has_object_storage {
        let mut move_factor_by_hot_disk: BTreeMap<String, f64> = BTreeMap::new();
        for (policy_name, policy_disks, move_factor, _) in &policies {
            for disk_name in policy_disks {
                if !seen_disks.contains(disk_name) {
                    warnings.push(json!({
                        "code": "cold-disk-unavailable",
                        "diskName": disk_name,
                        "host": "cluster",
                        "message": format!(
                            "Storage policy \"{policy_name}\" references disk \"{disk_name}\", which is not reported in system.disks."
                        ),
                    }));
                } else if let Some(factor) = move_factor
                    .filter(|factor| *factor > 0.0 && *factor < 1.0)
                    .filter(|_| tier_by_disk.get(disk_name) == Some(&"hot"))
                {
                    let prev = move_factor_by_hot_disk
                        .get(disk_name)
                        .copied()
                        .unwrap_or(0.0);
                    move_factor_by_hot_disk.insert(disk_name.clone(), prev.max(factor));
                }
            }
        }
        for disk in &disks {
            let (Some(total), Some(free)) = (disk.total, disk.free) else {
                continue;
            };
            if disk.tier != "hot" || total <= 0.0 {
                continue;
            }
            let threshold = move_factor_by_hot_disk
                .get(&disk.name)
                .copied()
                .unwrap_or(0.15);
            let free_ratio = free / total;
            if free_ratio <= threshold {
                warnings.push(json!({
                    "code": "hot-disk-near-move-threshold",
                    "diskName": disk.name,
                    "host": disk.host,
                    "message": format!(
                        "Hot disk \"{}\" on {} has {}% free space (move threshold {}%).",
                        disk.name,
                        disk.host,
                        (free_ratio * 100.0).round(),
                        (threshold * 100.0).round()
                    ),
                }));
            }
        }
    }

    json!({
        "hasObjectStorage": has_object_storage,
        "hotBytesInBytes": js_number(hot_bytes),
        "coldBytesInBytes": js_number(cold_bytes),
        "cacheUsedInBytes": if has_cache_metrics { js_number(cache_used) } else { Value::Null },
        "cacheTotalInBytes": if has_cache_metrics { js_number(cache_total) } else { Value::Null },
        "disks": disks.into_iter().map(|d| d.json).collect::<Vec<_>>(),
        "policies": policies.into_iter().map(|p| p.3).collect::<Vec<_>>(),
        "warnings": warnings,
    })
}

async fn clickhouse_tiered_storage(
    client: &ClickHouseClient,
    cluster_name: &str,
    database: &str,
) -> Value {
    let cluster = literal(cluster_name);
    let database = literal(database);
    let disk_rows = ch_first_answer(
        client,
        &[
            format!("SELECT hostName() AS host, name, path, free_space, total_space, keep_free_space, type, cache_path FROM clusterAllReplicas('{cluster}', system.disks) ORDER BY host ASC, name ASC"),
            format!("SELECT hostName() AS host, name, path, free_space, total_space, keep_free_space, type FROM clusterAllReplicas('{cluster}', system.disks) ORDER BY host ASC, name ASC"),
            "SELECT hostName() AS host, name, path, free_space, total_space, keep_free_space, type, cache_path FROM system.disks ORDER BY name ASC".to_string(),
            "SELECT hostName() AS host, name, path, free_space, total_space, keep_free_space, type FROM system.disks ORDER BY name ASC".to_string(),
        ],
    )
    .await
    .unwrap_or_default();
    let policy_rows = ch_probe(
        client,
        "SELECT policy_name, volume_name, volume_priority, disks, move_factor FROM system.storage_policies ORDER BY policy_name ASC, volume_priority ASC",
        "system.storage_policies",
    )
    .await
    .unwrap_or_default();
    let per_node_part_rows = ch_first_answer(
        client,
        &[
            format!("SELECT hostName() AS host, disk_name, sum(bytes_on_disk) AS bytes_on_disk, count() AS parts FROM clusterAllReplicas('{cluster}', system.parts) WHERE active AND database = '{database}' GROUP BY host, disk_name"),
            format!("SELECT hostName() AS host, disk_name, sum(bytes_on_disk) AS bytes_on_disk, count() AS parts FROM system.parts WHERE active AND database = '{database}' GROUP BY host, disk_name"),
        ],
    )
    .await
    .unwrap_or_default();
    let cluster_part_rows = ch_probe(
        client,
        &format!("SELECT disk_name, sum(bytes_on_disk) AS bytes_on_disk FROM cluster('{cluster}', system.parts) WHERE active AND database = '{database}' GROUP BY disk_name"),
        "per-shard ClickHouse disk bytes",
    )
    .await
    .unwrap_or_default();
    build_tiered_storage_summary(
        &disk_rows,
        &policy_rows,
        &per_node_part_rows,
        &cluster_part_rows,
    )
}

pub async fn clickhouse_diagnostics(
    client: Option<&ClickHouseClient>,
    cluster_name: &str,
) -> Value {
    let mut result = json!({
        "connected": false,
        "serverSettings": [],
        "sessionSettings": [],
        "mutations": { "total": null, "unfinished": null, "failed": null, "items": [] },
        "activeMerges": null,
        "topTablesByParts": [],
        "clusterHealth": {
            "clusterName": null,
            "clusters": [],
            "distributedDdlQueue": { "unfinished": null, "byStatus": [], "items": [] },
            "distributedInsertQueue": { "tables": [], "items": [] },
            "unhealthyReplicas": [],
            "replicationQueue": [],
            "keeperConnection": [],
            "tieredStorage": {
                "hasObjectStorage": false,
                "hotBytesInBytes": 0,
                "coldBytesInBytes": 0,
                "cacheUsedInBytes": null,
                "cacheTotalInBytes": null,
                "disks": [],
                "policies": [],
                "warnings": [],
            },
        },
    });
    let Some(client) = client else {
        return result;
    };
    if ch_rows(client, "SELECT 1 AS ok").await.is_err() {
        return result;
    }
    result["connected"] = json!(true);

    if let Some(rows) = ch_probe(
        client,
        "SELECT name, value FROM system.server_settings WHERE name IN ('max_concurrent_queries','max_concurrent_select_queries','max_server_memory_usage','background_pool_size') ORDER BY name ASC",
        "system.server_settings",
    )
    .await
    {
        result["serverSettings"] = Value::Array(
            rows.iter()
                .map(|r| json!({ "name": text_of(r.get("name")), "value": text_of(r.get("value")) }))
                .collect(),
        );
    }

    if let Some(rows) = ch_probe(
        client,
        "SELECT name, value FROM system.settings WHERE name IN ('max_threads','max_memory_usage','max_execution_time','max_bytes_before_external_group_by') ORDER BY name ASC",
        "system.settings",
    )
    .await
    {
        result["sessionSettings"] = Value::Array(
            rows.iter()
                .map(|r| json!({ "name": text_of(r.get("name")), "value": text_of(r.get("value")) }))
                .collect(),
        );
    }

    // Mutations (NEVER selects `command` column — may contain row literals).
    let summary_rows = ch_probe(
        client,
        "SELECT count() AS total, countIf(is_done = 0) AS unfinished, countIf(latest_fail_reason != '') AS failed FROM system.mutations",
        "system.mutations summary",
    )
    .await;
    let item_rows = ch_probe(
        client,
        "SELECT database, table, mutation_id, is_done, parts_to_do, toString(create_time) AS create_time, toString(latest_fail_time) AS latest_fail_time, latest_fail_reason FROM system.mutations WHERE is_done = 0 OR latest_fail_reason != '' ORDER BY create_time ASC LIMIT 50",
        "system.mutations items",
    )
    .await;
    if summary_rows.is_some() || item_rows.is_some() {
        let summary = summary_rows.as_deref().and_then(|r| r.first());
        let items: Vec<Value> = item_rows
            .unwrap_or_default()
            .iter()
            .map(|row| {
                let reason = row
                    .get("latest_fail_reason")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|s| clip_chars(&scrub_secrets_from_message(s), CH_MESSAGE_MAX_LENGTH));
                json!({
                    "database": text_of(row.get("database")),
                    "table": text_of(row.get("table")),
                    "mutationId": text_of(row.get("mutation_id")),
                    "isDone": row.get("is_done").map_or(Value::Null, to_number_or_null),
                    "partsToDo": row.get("parts_to_do").map_or(Value::Null, to_number_or_null),
                    "createTime": row.get("create_time").map_or(Value::Null, to_iso_or_null),
                    "latestFailTime": row.get("latest_fail_time").map_or(Value::Null, to_iso_or_null),
                    "latestFailReason": reason,
                })
            })
            .collect();
        result["mutations"] = json!({
            "total": summary.and_then(|s| s.get("total")).map_or(Value::Null, to_number_or_null),
            "unfinished": summary.and_then(|s| s.get("unfinished")).map_or(Value::Null, to_number_or_null),
            "failed": summary.and_then(|s| s.get("failed")).map_or(Value::Null, to_number_or_null),
            "items": items,
        });
    }

    if let Some(rows) = ch_probe(
        client,
        "SELECT count() AS merges FROM system.merges",
        "system.merges",
    )
    .await
    {
        result["activeMerges"] = rows
            .first()
            .and_then(|r| r.get("merges"))
            .map_or(Value::Null, to_number_or_null);
    }

    if let Some(rows) = ch_probe(
        client,
        "SELECT table, count() AS parts, sum(rows) AS rows, sum(bytes_on_disk) AS bytes FROM system.parts WHERE active GROUP BY table ORDER BY parts DESC LIMIT 15",
        "system.parts topTablesByParts",
    )
    .await
    {
        result["topTablesByParts"] = Value::Array(
            rows.iter()
                .map(|row| {
                    json!({
                        "name": text_of(row.get("table")),
                        "parts": row.get("parts").map_or(Value::Null, to_number_or_null),
                        "rows": row.get("rows").map_or(Value::Null, to_number_or_null),
                        "sizeInBytes": row.get("bytes").map_or(Value::Null, to_number_or_null),
                    })
                })
                .collect(),
        );
    }

    // Cluster health.
    let cluster = literal(cluster_name);
    let mut cluster_health = result["clusterHealth"].take();
    cluster_health["clusterName"] = json!(cluster_name);

    let data_rows = ch_probe(
        client,
        &format!("SELECT hostName() AS host, sum(bytes_on_disk) AS data_bytes FROM clusterAllReplicas('{cluster}', system.parts) WHERE active GROUP BY host"),
        "per-node ClickHouse data size",
    )
    .await
    .unwrap_or_default();
    let disk_rows = ch_probe(
        client,
        &format!("SELECT hostName() AS host, sum(free_space) AS free, sum(total_space) AS total FROM clusterAllReplicas('{cluster}', system.disks) GROUP BY host"),
        "per-node ClickHouse disk capacity",
    )
    .await
    .unwrap_or_default();
    let mut storage_by_host: HashMap<String, (Value, Value, Value)> = HashMap::new();
    for row in &data_rows {
        let host = normalize_host_label(&text_of(row.get("host")));
        storage_by_host
            .entry(host)
            .or_insert((Value::Null, Value::Null, Value::Null))
            .0 = row.get("data_bytes").map_or(Value::Null, to_number_or_null);
    }
    for row in &disk_rows {
        let host = normalize_host_label(&text_of(row.get("host")));
        let entry = storage_by_host
            .entry(host)
            .or_insert((Value::Null, Value::Null, Value::Null));
        entry.1 = row.get("free").map_or(Value::Null, to_number_or_null);
        entry.2 = row.get("total").map_or(Value::Null, to_number_or_null);
    }

    if let Some(cluster_rows) = ch_probe(
        client,
        &format!("SELECT shard_num, replica_num, host_name, errors_count, slowdowns_count, estimated_recovery_time FROM system.clusters WHERE cluster = '{cluster}' ORDER BY shard_num ASC, replica_num ASC"),
        "system.clusters",
    )
    .await
    {
        let clusters: Vec<Value> = cluster_rows
            .iter()
            .map(|row| {
                let mut entry = project_ch_row(row, CLUSTER_FIELDS);
                let host = normalize_host_label(&text_of(row.get("host_name")));
                let (data, free, total) = storage_by_host
                    .get(&host)
                    .cloned()
                    .unwrap_or((Value::Null, Value::Null, Value::Null));
                entry["dataSizeInBytes"] = data;
                entry["diskFreeInBytes"] = free;
                entry["diskTotalInBytes"] = total;
                entry
            })
            .collect();
        cluster_health["clusters"] = Value::Array(clusters);
    }

    let ddl_status = ch_probe(
        client,
        "SELECT host, status, count() AS n FROM system.distributed_ddl_queue WHERE status != 'Finished' GROUP BY host, status ORDER BY host ASC",
        "system.distributed_ddl_queue status",
    )
    .await;
    let ddl_items = ch_probe(
        client,
        "SELECT entry, host, status, exception_code, exception_text, query_duration_ms FROM system.distributed_ddl_queue WHERE status != 'Finished' ORDER BY entry ASC LIMIT 50",
        "system.distributed_ddl_queue items",
    )
    .await;
    if let Some((by_status, items)) = ddl_status.zip(ddl_items) {
        let unfinished: f64 = by_status
            .iter()
            .filter_map(|row| row.get("n").and_then(number_of))
            .sum();
        cluster_health["distributedDdlQueue"] = json!({
            "unfinished": js_number(unfinished),
            "byStatus": project_ch_rows(&by_status, DDL_STATUS_FIELDS),
            "items": project_ch_rows(&items, DDL_ITEM_FIELDS),
        });
    }

    let insert_tables = ch_probe(
        client,
        "SELECT database, table, count() AS queue_rows, sum(data_files) AS pending_files, sum(data_compressed_bytes) AS pending_bytes, max(error_count) AS max_error_count, toString(max(last_exception_time)) AS last_exception_time FROM system.distribution_queue GROUP BY database, table ORDER BY pending_files DESC, pending_bytes DESC LIMIT 50",
        "system.distribution_queue tables",
    )
    .await;
    let insert_items = ch_probe(
        client,
        "SELECT database, table, data_path, is_blocked, error_count, substring(last_exception, 1, 1000) AS last_exception, toString(last_exception_time) AS last_exception_time, data_files, data_compressed_bytes FROM system.distribution_queue ORDER BY data_files DESC, data_compressed_bytes DESC LIMIT 50",
        "system.distribution_queue items",
    )
    .await;
    if let Some((tables, items)) = insert_tables.zip(insert_items) {
        cluster_health["distributedInsertQueue"] = json!({
            "tables": project_ch_rows(&tables, INSERT_TABLE_FIELDS),
            "items": project_ch_rows(&items, INSERT_ITEM_FIELDS),
        });
    }

    put(
        &mut cluster_health,
        "unhealthyReplicas",
        ch_probe(
            client,
            "SELECT database, table, is_readonly, is_session_expired, absolute_delay, queue_size, total_replicas, active_replicas FROM system.replicas WHERE is_readonly OR is_session_expired OR active_replicas < total_replicas OR absolute_delay > 60 ORDER BY absolute_delay DESC LIMIT 50",
            "system.replicas",
        )
        .await
        .map(|rows| project_ch_rows(&rows, UNHEALTHY_REPLICA_FIELDS)),
    );
    put(
        &mut cluster_health,
        "replicationQueue",
        ch_probe(
            client,
            "SELECT database, table, count() AS n, max(num_tries) AS max_tries, max(num_postponed) AS max_postponed FROM system.replication_queue GROUP BY database, table ORDER BY n DESC LIMIT 20",
            "system.replication_queue",
        )
        .await
        .map(|rows| project_ch_rows(&rows, REPLICATION_QUEUE_FIELDS)),
    );
    put(
        &mut cluster_health,
        "keeperConnection",
        ch_probe(
            client,
            "SELECT name, host, is_expired, session_uptime_elapsed_seconds, keeper_api_version FROM system.zookeeper_connection",
            "system.zookeeper_connection",
        )
        .await
        .map(|rows| project_ch_rows(&rows, KEEPER_CONNECTION_FIELDS)),
    );
    cluster_health["tieredStorage"] =
        clickhouse_tiered_storage(client, cluster_name, client.database()).await;
    result["clusterHealth"] = cluster_health;
    result
}

// ---------------------------------------------------------------------------
// 10. `clickhouseTelemetryIngestion` (`getTelemetryIngestionBySignal`)
// ---------------------------------------------------------------------------

pub async fn clickhouse_telemetry_ingestion(
    client: Option<&ClickHouseClient>,
    cluster_name: &str,
) -> Value {
    let Some(client) = client else {
        return json!({ "connected": false, "tables": [] });
    };
    if ch_rows(client, "SELECT 1 AS ok").await.is_err() {
        return json!({ "connected": false, "tables": [] });
    }
    let database = client.database();
    let cluster_lit = literal(cluster_name);
    let db_lit = literal(database);
    let storage_tables = TELEMETRY_INGESTION_SIGNALS
        .iter()
        .map(|(_, table, _)| format!("'{}'", literal(&format!("{table}Local"))))
        .collect::<Vec<_>>()
        .join(", ");

    let size_rows = ch_first_answer(
        client,
        &[
            format!("SELECT table, sum(data_uncompressed_bytes) AS uncompressed_bytes FROM cluster('{cluster_lit}', system.parts) WHERE active AND database = '{db_lit}' AND table IN ({storage_tables}) GROUP BY table"),
            format!("SELECT table, sum(data_uncompressed_bytes) AS uncompressed_bytes FROM system.parts WHERE active AND database = '{db_lit}' AND table IN ({storage_tables}) GROUP BY table"),
        ],
    )
    .await
    .unwrap_or_default();

    let sizes: HashMap<String, Value> = size_rows
        .iter()
        .map(|row| {
            (
                text_of(row.get("table")),
                row.get("uncompressed_bytes")
                    .map_or(Value::Null, to_number_or_null),
            )
        })
        .collect();

    let mut tables = Vec::with_capacity(TELEMETRY_INGESTION_SIGNALS.len());
    for (telemetry_type, table, time_col) in TELEMETRY_INGESTION_SIGNALS {
        let col = quote_ch_identifier(time_col);
        let sql = format!(
            "SELECT countIf({col} >= now() - INTERVAL 1 MINUTE) AS last_minute, countIf({col} >= now() - INTERVAL 1 HOUR) AS last_hour, count() AS last_day FROM {}.{} WHERE {col} >= now() - INTERVAL 1 DAY AND {col} <= now()",
            quote_ch_identifier(database),
            quote_ch_identifier(table)
        );
        let counts = ch_probe(client, &sql, &format!("telemetry ingestion for {table}")).await;
        let available = counts.is_some();
        let row = counts
            .and_then(|rows| rows.into_iter().next())
            .unwrap_or_default();
        let uncompressed = sizes
            .get(&format!("{table}Local"))
            .cloned()
            .unwrap_or(Value::Null);
        tables.push(json!({
            "telemetryType": telemetry_type,
            "table": table,
            "lastMinute": row.get("last_minute").map_or(Value::Null, to_number_or_null),
            "lastHour": row.get("last_hour").map_or(Value::Null, to_number_or_null),
            "lastDay": row.get("last_day").map_or(Value::Null, to_number_or_null),
            "uncompressedBytes": uncompressed,
            "available": available,
        }));
    }

    json!({
        "connected": true,
        "tables": tables,
    })
}

// ---------------------------------------------------------------------------
// 11. `probeFleetDiagnostics` (`readProbeFleetDiagnostics`)
// ---------------------------------------------------------------------------

pub async fn probe_fleet_diagnostics(state: &AdminState, now: DateTime<Utc>) -> Value {
    let (Some(pool), Some(valkey)) = (
        state.postgres_pool(),
        state.cache_backend().and_then(|c| c.as_valkey()),
    ) else {
        return Value::Null;
    };
    match read_probe_fleet(pool, valkey, now).await {
        Ok(fleet) => fleet_to_bundle_json(&fleet),
        Err(err) => {
            tracing::error!(
                "AdminHealth: could not read probe fleet diagnostics for the support bundle: {err}"
            );
            Value::Null
        }
    }
}

// ---------------------------------------------------------------------------
// 12. `globalProbesBehind` (`readGlobalProbesBehind`)
// ---------------------------------------------------------------------------

pub async fn global_probes_behind_section(state: &AdminState, now: DateTime<Utc>) -> Value {
    let Some(pool) = state.postgres_pool() else {
        return json!([]);
    };
    let behind_list = match read_global_probes_behind(pool).await {
        Ok(list) => list,
        Err(err) => {
            tracing::error!(
                "AdminHealth: could not read global probes behind for the support bundle: {err}"
            );
            return json!([]);
        }
    };
    if behind_list.is_empty() {
        return json!([]);
    }

    let fleet_by_id: HashMap<String, Vec<crate::probe_fleet::ReplicaDiagnostics>> =
        match state.cache_backend().and_then(|c| c.as_valkey()) {
            Some(valkey) => read_probe_fleet(pool, valkey, now)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|probe| (probe.probe_id, probe.replicas))
                .collect(),
            None => HashMap::new(),
        };

    let mut out = Vec::with_capacity(behind_list.len());
    for behind in behind_list {
        let mut item = Map::new();
        item.insert("id".to_string(), json!(behind.id.to_string()));
        item.insert("name".to_string(), json!(behind.name));
        item.insert("since".to_string(), json!(iso(behind.since)));
        item.insert("work".to_string(), json!(behind.work));
        if let Some(by_ms) = behind.behind_by_ms {
            item.insert("behindByMs".to_string(), json!(by_ms));
        }

        if let Some(replicas) = fleet_by_id.get(&behind.id.to_string()) {
            let (prefix, probe_run_by) = run_by(replicas, now);
            if let Some(prefix) = prefix {
                item.insert("configEnvPrefix".to_string(), json!(prefix));
            }
            match probe_run_by {
                ProbeRunBy::Chart { helm, running } => {
                    let autoscaler = match helm.autoscaler {
                        Autoscaler::None => "none",
                        Autoscaler::Keda => "keda",
                        Autoscaler::Hpa => "hpa",
                    };
                    item.insert(
                        "helm".to_string(),
                        json!({
                            "valuesPath": helm.values_path,
                            "autoscaler": autoscaler,
                            "maxReplicas": helm.max_replicas,
                            "running": running,
                        }),
                    );
                }
                ProbeRunBy::NotTheChart => {
                    item.insert("helm".to_string(), Value::Null);
                }
                ProbeRunBy::Unknown => {}
            }
        }

        if behind.work == BEHIND_ON_DEVICE_POLLS {
            if let Some(source) = state.device_poll_capacity_source() {
                if let Some(cap) = source.capacity(behind.id).await {
                    item.insert(
                        "capacity".to_string(),
                        json!({
                            "verdict": if cap.is_catching_up { "CatchingUp" } else { "NeedsMore" },
                            "deviceCount": cap.device_count,
                            "pollsDuePerMinute": js_number(cap.polls_due_per_minute),
                            "pollsPerMinute": js_number(cap.polls_per_minute),
                            "suggestedCopies": cap.suggested_copies,
                            "suggestedPollsAtOnceEach": cap.suggested_polls_at_once_each,
                        }),
                    );
                }
            }
        }

        out.push(Value::Object(item));
    }

    Value::Array(out)
}

// ---------------------------------------------------------------------------
// 13. `tlsCertificates` (`serializeTlsCertificateSummary(readTlsCertificateExpirySummary())`)
// ---------------------------------------------------------------------------

struct TlsDiagnosticItem {
    domain: String,
    is_primary_host: bool,
    expires_at: DateTime<Utc>,
    days_until_expiry: i64,
    status: &'static str,
    recent_order_failures: f64,
    last_order_error: Option<String>,
    last_order_cause: Option<String>,
    last_order_failed_at: Option<DateTime<Utc>>,
}

impl TlsDiagnosticItem {
    fn to_json(&self) -> Value {
        json!({
            "domain": self.domain,
            "isPrimaryHost": self.is_primary_host,
            "expiresAt": iso(self.expires_at),
            "daysUntilExpiry": self.days_until_expiry,
            "status": self.status,
            "recentOrderFailures": js_number(self.recent_order_failures),
            "lastOrderError": self
                .last_order_error
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(scrub_secrets_from_message),
            "lastOrderCause": self.last_order_cause,
            "lastOrderFailedAt": self.last_order_failed_at.map(iso),
        })
    }
}

pub async fn tls_certificates_summary(state: &AdminState, now: DateTime<Utc>) -> Value {
    let Some(pool) = state.postgres_pool() else {
        return Value::Null;
    };
    let tls_settings = &state.health_settings().tls_certificates;
    let primary_host_domain = {
        let d = tls_settings.host_domain();
        (!d.is_empty()).then_some(d)
    };

    type AcmeCertificateRow = (Option<String>, Option<DateTime<Utc>>, Option<DateTime<Utc>>);
    let rows: Vec<AcmeCertificateRow> = match sqlx::query_as(
        r#"SELECT "domain", "expiresAt", "issuedAt"
           FROM "AcmeCertificate"
           WHERE "deletedAt" IS NULL
           ORDER BY "expiresAt" ASC NULLS LAST"#,
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(
                "AdminHealth: could not read TLS certificate summary for the support bundle: {err}"
            );
            return Value::Null;
        }
    };

    // Deduplicate by normalized lowercase domain, keeping the certificate that expires latest.
    let mut latest_by_domain: HashMap<String, (DateTime<Utc>, Option<DateTime<Utc>>)> =
        HashMap::new();
    for (row_domain, expires_at, issued_at) in rows {
        let normalized = js_trim(row_domain.as_deref().unwrap_or_default()).to_lowercase();
        let Some(expires_at) = expires_at else {
            continue;
        };
        if normalized.is_empty() || is_internal_record_domain(&normalized) {
            continue;
        }
        let replace = latest_by_domain
            .get(&normalized)
            .is_none_or(|(existing, _)| expires_at > *existing);
        if replace {
            latest_by_domain.insert(normalized, (expires_at, issued_at));
        }
    }

    let host_without_cert = primary_host_domain
        .as_ref()
        .filter(|d| {
            tls_settings.is_provisioning_ssl
                && !is_internal_record_domain(d)
                && !latest_by_domain.contains_key(*d)
        })
        .cloned();

    let mut failures_by_domain: HashMap<String, CertificateOrderFailure> = HashMap::new();
    if let Some(cache) = state.cache_backend() {
        let mut failure_domains: Vec<String> = latest_by_domain.keys().cloned().collect();
        if let Some(ref host_domain) = host_without_cert {
            failure_domains.push(host_domain.clone());
        }
        for domain in failure_domains {
            if let Some(failure) = read_certificate_order_failure(cache.as_ref(), &domain).await {
                failures_by_domain.insert(domain, failure);
            }
        }
    }

    let warning_window_ms = (TLS_EXPIRY_WARNING_DAYS * DAY_IN_MS) as f64;
    let mut items: Vec<TlsDiagnosticItem> = latest_by_domain
        .into_iter()
        .map(|(domain, (expires_at, issued_at))| {
            let ms_left = (expires_at - now).num_milliseconds();
            let days_until_expiry = ms_left.div_euclid(DAY_IN_MS);
            let lead_ms = certificate_lead_time_ms(warning_window_ms, issued_at, expires_at);
            let status = if ms_left <= 0 {
                "expired"
            } else if (ms_left as f64) <= lead_ms {
                "expiring_soon"
            } else {
                "healthy"
            };
            let failure = failures_by_domain.get(&domain);
            let is_primary_host = primary_host_domain.as_deref() == Some(domain.as_str());
            TlsDiagnosticItem {
                domain,
                is_primary_host,
                expires_at,
                days_until_expiry,
                status,
                recent_order_failures: failure.map_or(0.0, |f| f.failures),
                last_order_error: failure.map(|f| f.error.clone()),
                last_order_cause: failure.and_then(|f| f.cause.clone()),
                last_order_failed_at: failure.map(|f| f.failed_at),
            }
        })
        .collect();

    items.sort_by(|a, b| {
        a.expires_at
            .cmp(&b.expires_at)
            .then_with(|| a.domain.cmp(&b.domain))
    });

    let expired: Vec<Value> = items
        .iter()
        .filter(|i| i.status == "expired")
        .map(TlsDiagnosticItem::to_json)
        .collect();
    let expiring_soon: Vec<Value> = items
        .iter()
        .filter(|i| i.status == "expiring_soon")
        .map(TlsDiagnosticItem::to_json)
        .collect();
    let repeated_failures: Vec<Value> = items
        .iter()
        .filter(|i| i.recent_order_failures >= TLS_REPEATED_FAILURE_THRESHOLD as f64)
        .map(TlsDiagnosticItem::to_json)
        .collect();
    let healthy_count = items
        .len()
        .saturating_sub(expired.len() + expiring_soon.len());
    let primary_host_certificate = items
        .iter()
        .find(|i| i.is_primary_host)
        .map(TlsDiagnosticItem::to_json);

    let primary_host_not_issued = host_without_cert.and_then(|domain| {
        let failure = failures_by_domain.get(&domain)?;
        Some(json!({
            "domain": domain,
            "recentOrderFailures": js_number(failure.failures),
            "lastOrderError": (!failure.error.is_empty()).then(|| scrub_secrets_from_message(&failure.error)),
            "lastOrderCause": failure.cause,
            "lastOrderFailedAt": iso(failure.failed_at),
        }))
    });

    json!({
        "checkedAt": iso(now),
        "warningThresholdDays": TLS_EXPIRY_WARNING_DAYS,
        "repeatedFailureThreshold": TLS_REPEATED_FAILURE_THRESHOLD,
        "totalCertificates": items.len(),
        "healthyCount": healthy_count,
        "expiringSoonCount": expiring_soon.len(),
        "expiredCount": expired.len(),
        "repeatedFailureCount": repeated_failures.len(),
        "primaryHostDomain": primary_host_domain,
        "primaryHostCertificate": primary_host_certificate,
        "primaryHostNotIssued": primary_host_not_issued,
        "expired": expired,
        "expiringSoon": expiring_soon,
        "repeatedFailures": repeated_failures,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_default_expression_masks_quoted_literals_only() {
        assert_eq!(redact_default_expression(None), None);
        assert_eq!(
            redact_default_expression(Some("nextval('user_id_seq'::regclass)")),
            Some("nextval('***'::regclass)".to_string())
        );
        assert_eq!(
            redact_default_expression(Some("'it''s-a-secret'::character varying")),
            Some("'***'::character varying".to_string())
        );
        assert_eq!(
            redact_default_expression(Some("now()")),
            Some("now()".to_string())
        );
    }

    #[test]
    fn redact_ddl_secrets_hides_inline_credentials_and_keeps_structure() {
        let ch_user = "CREATE USER app IDENTIFIED WITH sha256_password BY 'super-secret-hash'";
        let scrubbed_user = redact_ddl_secrets(ch_user);
        assert!(
            !scrubbed_user.contains("super-secret-hash"),
            "{scrubbed_user}"
        );
        assert!(
            scrubbed_user.contains("'***REDACTED***'"),
            "{scrubbed_user}"
        );

        let s3_ddl = "CREATE TABLE t (a Int32) ENGINE = S3('https://bucket.s3.amazonaws.com/x', 'AKIAIOSFODNN7EXAMPLE', 'wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY', 'CSV')";
        let scrubbed_s3 = redact_ddl_secrets(s3_ddl);
        assert!(
            !scrubbed_s3.contains("AKIAIOSFODNN7EXAMPLE"),
            "{scrubbed_s3}"
        );
        assert!(!scrubbed_s3.contains("wJalrXUtnFEMI"), "{scrubbed_s3}");
        assert!(scrubbed_s3.contains("'CSV'"), "{scrubbed_s3}");

        let pg_engine = "CREATE TABLE ext (id Int32) ENGINE = PostgreSQL('pg:5432', 'db', 'tbl', 'user', 'pg-secret-pw')";
        let scrubbed_pg = redact_ddl_secrets(pg_engine);
        assert!(!scrubbed_pg.contains("pg-secret-pw"), "{scrubbed_pg}");
        assert!(scrubbed_pg.contains("'user'"), "{scrubbed_pg}");

        let azure = "AccountName=acct;AccountKey=abc123def456==;EndpointSuffix=core.windows.net";
        let scrubbed_az = redact_ddl_secrets(azure);
        assert!(!scrubbed_az.contains("abc123def456"), "{scrubbed_az}");
        assert!(
            scrubbed_az.contains("AccountKey=***REDACTED***"),
            "{scrubbed_az}"
        );

        let settings = "SETTINGS password = 'my-password', api_key = 'sk-secret-key'";
        let scrubbed_settings = redact_ddl_secrets(settings);
        assert!(
            !scrubbed_settings.contains("my-password"),
            "{scrubbed_settings}"
        );
        assert!(
            !scrubbed_settings.contains("sk-secret-key"),
            "{scrubbed_settings}"
        );
    }

    #[test]
    fn scrub_clickhouse_disk_path_masks_url_credentials() {
        let path = "https://access:s3-secret-pass@s3.example.com/oneuptime/data/";
        let scrubbed = scrub_clickhouse_disk_path(path);
        assert!(!scrubbed.contains("s3-secret-pass"), "{scrubbed}");
        assert_eq!(
            scrubbed,
            "https://***REDACTED***@s3.example.com/oneuptime/data/"
        );
    }

    #[test]
    fn classify_and_redact_failed_job_scrubs_secrets_and_computes_timings() {
        let failed_at = Utc::now();
        let letter = DeadLetter {
            id: 7,
            original_job_id: 99,
            queue: "Worker".to_string(),
            payload: json!({
                "jobName": "SendEmail",
                "data": { "to": "ops@example.com", "smtpPassword": "smtp-secret-must-not-leak" }
            }),
            attempts: 3,
            last_error: Some(
                "Job timeout of 60000ms exceeded (password=deadletter-secret)".to_string(),
            ),
            failed_at,
            created_at: Some(failed_at - ChronoDuration::seconds(65)),
            processed_at: Some(failed_at - ChronoDuration::seconds(60)),
            processed_by: Some("worker-1".to_string()),
            stack_trace: vec!["Error: connect postgres://u:stack-secret@pg:5432/db".to_string()],
            logs: vec![
                "[+0ms] Started \"SendEmail\" (timeout: 1m).".to_string(),
                "[+500ms] Connecting to SMTP relay".to_string(),
                "[+60000ms] Job Timeout: timed out".to_string(),
            ],
            options: Some(json!({
                "timeout": 60000,
                "repeat": { "pattern": "*/5 * * * *", "count": 4 },
                "apiKey": "option-secret-must-not-leak"
            })),
        };
        let redacted = redact_failed_job(&letter);
        let raw = redacted.to_string();
        assert!(!raw.contains("smtp-secret-must-not-leak"), "{raw}");
        assert!(!raw.contains("deadletter-secret"), "{raw}");
        assert!(!raw.contains("stack-secret"), "{raw}");
        assert!(!raw.contains("option-secret-must-not-leak"), "{raw}");
        assert_eq!(redacted["failureCategory"], "timeout");
        assert_eq!(redacted["lastStep"], "Connecting to SMTP relay");
        assert_eq!(redacted["waitDurationMs"], 5000);
        assert_eq!(redacted["runDurationMs"], 60000);
        assert_eq!(redacted["totalDurationMs"], 65000);
        assert_eq!(redacted["configuredTimeoutMs"], 60000);
        assert_eq!(redacted["repeatPattern"], "*/5 * * * *");
        assert_eq!(redacted["repeatCount"], 4);
    }

    #[test]
    fn previous_stream_id_steps_back_accurately() {
        assert_eq!(previous_stream_id("1000-5"), Some("1000-4".to_string()));
        assert_eq!(
            previous_stream_id("1000-0"),
            Some(format!("999-{}", u64::MAX))
        );
        assert_eq!(previous_stream_id("0-0"), None);
        assert_eq!(previous_stream_id("invalid"), None);
    }
}
