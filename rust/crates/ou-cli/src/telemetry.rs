//! CI/CD, telemetry and operator helpers matching
//! `packages/CLI/Commands/{Deploy,Dbt,Dsym,DataCheck,CloudCost,Operator}Commands.ts` (`#13728`).

use crate::error::CliError;
use crate::js_value::{JsObject, JsValue};
use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, TimeDelta, Utc};
use serde_json::{json, Map, Value};
use std::collections::VecDeque;

/// Maximum dSYM batch payload size (32 MiB).
pub const MAX_DSYM_UPLOAD_BYTES: usize = 32 * 1024 * 1024;
/// Maximum dSYM files per batch upload.
pub const MAX_DSYM_FILES_PER_UPLOAD: usize = 100;
/// Maximum attempts for 429/503 retries on dSYM upload.
pub const DSYM_UPLOAD_MAX_ATTEMPTS: usize = 5;
/// The longest a refused dSYM upload waits before it is sent again, whatever its
/// `Retry-After` asks (`DSYM_UPLOAD_MAX_RETRY_AFTER_SECONDS` in `DsymCommands.ts`).
pub const DSYM_UPLOAD_MAX_RETRY_AFTER_SECONDS: u64 = 60;
/// What a refused dSYM upload waits when its `Retry-After` asks for no wait that can be read:
/// the wait OneUptime's own refusal asks for (#12289).
pub const DSYM_UPLOAD_DEFAULT_RETRY_AFTER_SECONDS: u64 = 10;

/// The seconds to wait before a refused dSYM upload is sent again, or `None` when it is not
/// sent again: a refusal that is not for now (only a 429 or a 503 is), or the refusal of the
/// last attempt. `attempt` is the one refused, counted from 1. The wait is what the
/// refusal's `Retry-After` asks, at least a second and at most a minute, or ten seconds when
/// it asks for none (`dsymUploadRetryWaitSeconds` in `DsymCommands.ts`).
pub fn dsym_upload_retry_wait_seconds(
    status: u16,
    retry_after: Option<&str>,
    attempt: usize,
    now: DateTime<Utc>,
) -> Option<u64> {
    if !matches!(status, 429 | 503) || attempt >= DSYM_UPLOAD_MAX_ATTEMPTS {
        return None;
    }
    Some(
        parse_retry_after_seconds(retry_after, now, 1, DSYM_UPLOAD_MAX_RETRY_AFTER_SECONDS)
            .unwrap_or(DSYM_UPLOAD_DEFAULT_RETRY_AFTER_SECONDS),
    )
}

/// Normalizes log severity aliases (OTLP, syslog, Go/Rust/JS loggers) into OneUptime
/// canonical severity strings matching `normalizeLogSeverity`.
pub fn normalize_log_severity(raw: &str) -> Result<&'static str, CliError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "trace" | "trc" | "verbose" | "finest" | "finer" => Ok("Trace"),
        "debug" | "dbg" | "fine" => Ok("Debug"),
        "info" | "information" | "inf" | "notice" => Ok("Information"),
        "warn" | "warning" | "wrn" => Ok("Warning"),
        "error" | "err" | "severe" => Ok("Error"),
        "fatal" | "crit" | "critical" | "panic" | "emerg" | "emergency" | "alert" => Ok("Fatal"),
        "unspecified" | "unknown" => Ok("Unspecified"),
        other => Err(CliError::new(format!(
            "Invalid log severity \"{other}\". Valid values: Trace, Debug, Information, Warning, Error, Fatal, Unspecified."
        ))),
    }
}

/// `parseSinceDuration`: a duration (`10s`, `15m`, `1H`, `7d`, the unit in either case) back
/// from `now`, else the date `new Date(raw)` reads (`2026-12-10`, `2026-12-10T08:00`).
pub fn parse_since(raw: &str, now: DateTime<Utc>) -> Result<DateTime<Utc>, CliError> {
    let trimmed = ou_config::js::trim(raw);
    let refused = || {
        CliError::new(format!(
            "Invalid --since value \"{raw}\". Use a relative duration like 15m, 1h, 24h, 7d, or an ISO-8601 timestamp."
        ))
    };
    if is_relative_duration(trimmed) {
        return since_duration_ago(trimmed, now).ok_or_else(refused);
    }
    crate::js_date::parse(trimmed).ok_or_else(refused)
}

/// `/^(\d+)(s|m|h|d)$/i`.
fn is_relative_duration(text: &str) -> bool {
    let Some(unit) = text.chars().last() else {
        return false;
    };
    let count = &text[..text.len() - unit.len_utf8()];
    matches!(unit.to_ascii_lowercase(), 's' | 'm' | 'h' | 'd')
        && !count.is_empty()
        && count.bytes().all(|b| b.is_ascii_digit())
}

/// `now` minus a `<count><s|m|h|d>` duration; `None` when `text` is not one, or when the
/// duration or the time it points at is out of range (so `100000000d` is refused, not a panic).
fn since_duration_ago(text: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let unit = text.chars().last()?.to_ascii_lowercase();
    let count: i64 = text[..text.len() - 1].parse().ok().filter(|n| *n >= 0)?;
    let delta = match unit {
        's' => TimeDelta::try_seconds(count),
        'm' => TimeDelta::try_minutes(count),
        'h' => TimeDelta::try_hours(count),
        'd' => TimeDelta::try_days(count),
        _ => None,
    }?;
    now.checked_sub_signed(delta)
}

/// Bounded 5000-entry FIFO deduplicator used by `oneuptime logs --follow`.
#[derive(Debug, Clone)]
pub struct LogFollowDeduper {
    capacity: usize,
    order: VecDeque<String>,
    seen: std::collections::HashSet<String>,
}

impl LogFollowDeduper {
    /// Creates a new deduper with bounded capacity (default `5000`).
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            order: VecDeque::with_capacity(capacity.min(5000)),
            seen: std::collections::HashSet::new(),
        }
    }

    /// Inserts a log key (`<timeUnixNano|time>|<body>`). Returns `true` if newly seen.
    pub fn insert(&mut self, key: String) -> bool {
        if self.seen.contains(&key) {
            return false;
        }
        // At capacity, the oldest key makes room for this one.
        let excess = (self.order.len() + 1).saturating_sub(self.capacity);
        for oldest in self.order.drain(..excess) {
            self.seen.remove(&oldest);
        }
        self.seen.insert(key.clone());
        self.order.push_back(key);
        true
    }
}

/// Reads a `Retry-After` value as `RetryAfter.parseSeconds` in `Common/Utils/RetryAfter.ts`
/// does: delay-seconds (ASCII digits and nothing else) or an HTTP-date in one of RFC 9110's
/// three shapes, spaces and tabs around it left out. The wait is held between `min_secs` and
/// `max_secs` (`max_secs` wins) and given in whole seconds, rounded up. `None` when the value
/// is no Retry-After at all (absent, empty, a fraction, a sign, words, a date in any other
/// shape, a day the month does not have), so the caller waits its own backoff.
pub fn parse_retry_after_seconds(
    raw: Option<&str>,
    now: DateTime<Utc>,
    min_secs: u64,
    max_secs: u64,
) -> Option<u64> {
    let text = raw?.trim_matches([' ', '\t']);
    if text.is_empty() {
        return None;
    }
    let secs = if text.bytes().all(|b| b.is_ascii_digit()) {
        // Digits too many for a number ask for the longest wait.
        text.parse::<u64>().unwrap_or(u64::MAX)
    } else {
        let wait_ms = parse_http_date(text, now)?.timestamp_millis() - now.timestamp_millis();
        // Rounded up; a date gone by asks for no wait at all.
        u64::try_from((wait_ms + 999).div_euclid(1000)).unwrap_or(0)
    };
    Some(secs.max(min_secs).min(max_secs))
}

const HTTP_DAY_NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

const HTTP_LONG_DAY_NAMES: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

const HTTP_MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// An HTTP-date in one of RFC 9110's three shapes (section 5.6.7), case and spaces exactly as
/// written, as `RetryAfter.parseHttpDate` reads it: IMF-fixdate `Sun, 06 Nov 1994 08:49:37
/// GMT`, RFC 850 `Sunday, 06-Nov-94 08:49:37 GMT` (a two-digit year more than 50 years ahead
/// of `now` is the century before) or asctime `Sun Nov  6 08:49:37 1994`.
fn parse_http_date(text: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if let Some((day, rest)) = text.split_once(", ") {
        let (date, time) = rest.strip_suffix(" GMT")?.rsplit_once(' ')?;
        if HTTP_DAY_NAMES.contains(&day) {
            // IMF-fixdate: "06 Nov 1994" "08:49:37".
            let (dd, month_year) = date.split_once(' ')?;
            let (month, yyyy) = month_year.split_once(' ')?;
            return http_utc_date(digits(yyyy, 4)? as i32, month, digits(dd, 2)?, time);
        }
        // RFC 850: "06-Nov-94" "08:49:37".
        if !HTTP_LONG_DAY_NAMES.contains(&day) {
            return None;
        }
        let (dd, month_yy) = date.split_once('-')?;
        let (month, yy) = month_yy.split_once('-')?;
        let (day, yy) = (digits(dd, 2)?, digits(yy, 2)?);
        let this_century = now.year() - now.year() % 100;
        let at = http_utc_date(this_century + yy as i32, month, day, time)?;
        // Not past the same moment fifty years on (a 29 February then is 1 March).
        let lookahead_end = NaiveDate::from_ymd_opt(now.year() + 50, now.month(), now.day())
            .or(NaiveDate::from_ymd_opt(now.year() + 50, 3, 1))?
            .and_time(now.time())
            .and_utc();
        if at <= lookahead_end {
            return Some(at);
        }
        return http_utc_date(this_century - 100 + yy as i32, month, day, time);
    }
    // asctime: "Sun Nov  6 08:49:37 1994", its day of the month two digits or a space and one.
    let (day, rest) = text.split_once(' ')?;
    let (month, rest) = rest.split_once(' ')?;
    let dd = rest.get(..2)?;
    let dd = match dd.strip_prefix(' ') {
        Some(d) => digits(d, 1)?,
        None => digits(dd, 2)?,
    };
    let (time, yyyy) = rest.get(2..)?.strip_prefix(' ')?.split_once(' ')?;
    if !HTTP_DAY_NAMES.contains(&day) {
        return None;
    }
    http_utc_date(digits(yyyy, 4)? as i32, month, dd, time)
}

/// `text` as a number when it is exactly `count` ASCII digits.
fn digits(text: &str, count: usize) -> Option<u32> {
    if text.len() != count || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// A UTC date from its fields as written: `None` for a day the month does not have (never
/// the date it would roll over to) or a time past `23:59:60` (a leap second, which reads as
/// the next minute's first).
fn http_utc_date(year: i32, month: &str, day: u32, time: &str) -> Option<DateTime<Utc>> {
    let month = HTTP_MONTHS.iter().position(|m| *m == month)? as u32 + 1;
    let date = NaiveDate::from_ymd_opt(year, month, day)?;
    let (hh, rest) = time.split_once(':')?;
    let (mm, ss) = rest.split_once(':')?;
    let (hour, minute, second) = (digits(hh, 2)?, digits(mm, 2)?, digits(ss, 2)?);
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let seconds = i64::from(hour * 3600 + minute * 60 + second);
    Some(date.and_time(NaiveTime::MIN).and_utc() + TimeDelta::seconds(seconds))
}

/// Parses `key=value` attributes for `oneuptime deploy --attribute`, in the order given.
pub fn parse_key_value_attributes(raw: &[String]) -> Result<Vec<(String, String)>, CliError> {
    raw.iter()
        .map(|pair| match pair.split_once('=') {
            // `parseAttribute`: refused with no `=` or nothing before it; the key is trimmed,
            // so a blank one is taken, as `""` (#14783).
            Some((key, value)) if !key.is_empty() => {
                Ok((ou_config::js::trim(key).to_string(), value.to_string()))
            }
            _ => Err(CliError::new(format!(
                "--attribute takes key=value, and \"{pair}\" is not one."
            ))),
        })
        .collect()
}

/// What `trimDbtManifest` keeps of each node and source (`DBT_NODE_KEYS` in `DbtArtifact.ts`).
const DBT_NODE_KEYS: &[&str] = &[
    "unique_id",
    "resource_type",
    "name",
    "database",
    "schema",
    "alias",
    "identifier",
    "source_name",
    "package_name",
    "original_file_path",
    "description",
    "tags",
    "meta",
    "config",
    "depends_on",
    "test_metadata",
    "attached_node",
    "column_name",
    "compiled_code",
];
/// What is kept of a node's `config`.
const DBT_CONFIG_KEYS: &[&str] = &["materialized", "severity", "enabled", "tags", "meta"];
/// What is kept of a test's `test_metadata.kwargs`.
const DBT_TEST_ARGUMENT_KEYS: &[&str] = &["column_name", "values", "field", "to"];
/// What is kept of each entry of `run_results.json`'s `results` (`DBT_RESULT_KEYS`).
const DBT_RESULT_KEYS: &[&str] = &[
    "unique_id",
    "status",
    "execution_time",
    "timing",
    "message",
    "failures",
];
/// The longest compiled SQL of a test kept.
const MAX_DBT_COMPILED_CODE_LENGTH: usize = 4000;
/// The longest message of a run result kept.
const MAX_DBT_MESSAGE_LENGTH: usize = 2000;

/// The `keys` that `value` has, as an object (empty when `value` is not an object), like `pick`.
fn pick(value: Option<&Value>, keys: &[&str]) -> Map<String, Value> {
    let object = value.and_then(Value::as_object);
    keys.iter()
        .filter_map(|key| Some(((*key).to_string(), object?.get(*key)?.clone())))
        .collect()
}

/// A string cut to its first `max` characters; any other value as it is (`trimText`).
fn trim_text(value: &Value, max: usize) -> Value {
    match value.as_str() {
        Some(text) => Value::String(text.chars().take(max).collect()),
        None => value.clone(),
    }
}

/// What Data Observability reads of a manifest node or source (`trimNode`).
fn trim_dbt_node(node: &Value) -> Value {
    let mut trimmed = pick(Some(node), DBT_NODE_KEYS);
    if let Some(config) = trimmed.get_mut("config") {
        *config = Value::Object(pick(Some(config), DBT_CONFIG_KEYS));
    }
    if let Some(depends_on) = trimmed.get_mut("depends_on") {
        *depends_on = Value::Object(pick(Some(depends_on), &["nodes"]));
    }
    if let Some(test) = trimmed.get_mut("test_metadata").filter(|t| t.is_object()) {
        let mut kept = pick(Some(test), &["name", "namespace"]);
        kept.insert(
            "kwargs".to_string(),
            Value::Object(pick(test.get("kwargs"), DBT_TEST_ARGUMENT_KEYS)),
        );
        *test = Value::Object(kept);
    }
    // A test's SQL shows what it reads; a model's is most of a manifest, and unread.
    if trimmed.get("resource_type").and_then(Value::as_str) == Some("test") {
        if let Some(code) = trimmed.get_mut("compiled_code") {
            *code = trim_text(code, MAX_DBT_COMPILED_CODE_LENGTH);
        }
    } else {
        trimmed.remove("compiled_code");
    }
    Value::Object(trimmed)
}

/// Trims a dbt `manifest.json` to what Data Observability reads, as `trimDbtManifest` does: the
/// model, seed, snapshot and test nodes and the sources, each cut to [`DBT_NODE_KEYS`], and the
/// identifying metadata (so `metadata.env` and every node's SQL but a test's stay local).
pub fn trim_dbt_manifest(manifest: &Value) -> Value {
    let nodes: Map<String, Value> = manifest
        .get("nodes")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, node)| {
            matches!(
                node.get("resource_type").and_then(Value::as_str),
                Some("model" | "seed" | "snapshot" | "test")
            )
        })
        .map(|(id, node)| (id.clone(), trim_dbt_node(node)))
        .collect();
    let sources: Map<String, Value> = manifest
        .get("sources")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(id, source)| (id.clone(), trim_dbt_node(source)))
        .collect();
    let metadata = pick(
        manifest.get("metadata"),
        &[
            "project_name",
            "adapter_type",
            "dbt_version",
            "generated_at",
            "invocation_id",
        ],
    );
    json!({ "metadata": metadata, "nodes": nodes, "sources": sources })
}

/// Trims a dbt `run_results.json` to what Data Observability reads, as `trimDbtRunResults` does:
/// each result cut to [`DBT_RESULT_KEYS`] (messages capped at 2000 characters), the identifying
/// metadata, the elapsed time and which command ran (so the invocation's `--vars` stay local).
pub fn trim_dbt_run_results(run_results: &Value) -> Value {
    let results: Vec<Value> = run_results
        .get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|result| {
            let mut trimmed = pick(Some(result), DBT_RESULT_KEYS);
            if let Some(message) = trimmed.get_mut("message") {
                *message = trim_text(message, MAX_DBT_MESSAGE_LENGTH);
            }
            Value::Object(trimmed)
        })
        .collect();
    let mut out = Map::new();
    out.insert(
        "metadata".to_string(),
        Value::Object(pick(
            run_results.get("metadata"),
            &["generated_at", "invocation_id", "dbt_version"],
        )),
    );
    if let Some(elapsed) = run_results.get("elapsed_time") {
        out.insert("elapsed_time".to_string(), elapsed.clone());
    }
    out.insert(
        "args".to_string(),
        Value::Object(pick(run_results.get("args"), &["which"])),
    );
    out.insert("results".to_string(), Value::Array(results));
    Value::Object(out)
}

/// Inputs for building a deploy / change-event payload (`DeployCommands.ts`).
#[derive(Debug, Default, Clone, Copy)]
pub struct ChangeEventInput<'a> {
    pub event_type: &'a str,
    pub title: Option<&'a str>,
    pub service: Option<&'a str>,
    pub service_version: Option<&'a str>,
    pub previous_version: Option<&'a str>,
    pub commit: Option<&'a str>,
    pub repository: Option<&'a str>,
    pub branch: Option<&'a str>,
    pub pull_request: Option<&'a str>,
    pub environment: Option<&'a str>,
    pub description: Option<&'a str>,
    pub time: Option<&'a str>,
    pub attributes: &'a [(String, String)],
}

/// Builds a deploy / change-event payload matching `DeployCommands.ts`: its keys in the order
/// `buildDeployEvent` sets them, and the attributes in the order given (`attributes[key] =
/// value`: an attribute given twice keeps its first place and its last value).
pub fn build_change_event(input: ChangeEventInput<'_>) -> Result<JsValue, CliError> {
    // `(options.type || "deployment").trim() || "deployment"`.
    let event_type = match ou_config::js::trim(input.event_type) {
        "" => "deployment",
        given => given,
    };
    let version = input
        .service_version
        .map(ou_config::js::trim)
        .filter(|v| !v.is_empty());
    let resolved_title = match input
        .title
        .map(ou_config::js::trim)
        .filter(|s| !s.is_empty())
    {
        Some(t) => t.to_string(),
        None if event_type != "deployment" => {
            return Err(CliError::new(format!(
                "A {event_type} change needs a --title."
            )));
        }
        None => version.map_or_else(|| "Deploy".to_string(), |v| format!("Deploy {v}")),
    };

    // `{ title, eventType }`, then the fields given, in `buildDeployEvent`'s order.
    let mut event = JsObject::new();
    event.insert("title", JsValue::String(resolved_title));
    event.insert("eventType", JsValue::String(event_type.to_string()));
    for (k, v) in [
        ("serviceName", input.service),
        ("description", input.description),
        ("version", input.service_version),
        ("previousVersion", input.previous_version),
        ("commit", input.commit),
        ("repository", input.repository),
        ("branch", input.branch),
        ("pullRequest", input.pull_request),
        ("environment", input.environment),
    ] {
        if let Some(val) = v.map(ou_config::js::trim).filter(|s| !s.is_empty()) {
            event.insert(k, JsValue::String(val.to_string()));
        }
    }
    if let Some(t) = input.time.filter(|t| !t.is_empty()) {
        let instant = crate::js_date::parse(t).ok_or_else(|| {
            CliError::new(format!(
                "--time takes a date and time, such as 2026-10-19T10:00:00Z, and \"{t}\" is not one."
            ))
        })?;
        event.insert(
            "time",
            JsValue::String(crate::js_date::to_iso_string(&instant)),
        );
    }
    if !input.attributes.is_empty() {
        let mut given = JsObject::new();
        for (key, value) in input.attributes {
            given.insert(key.as_str(), JsValue::String(value.clone()));
        }
        event.insert("attributes", JsValue::Object(given));
    }
    Ok(JsValue::Object(event))
}

/// `describeRecorded`: what was recorded, in one line.
pub fn describe_recorded(event: &JsValue) -> String {
    let text = |key: &str| event.get(key).and_then(JsValue::as_str).unwrap_or_default();
    let service = match text("serviceName") {
        "" => String::new(),
        name => format!(" of {name}"),
    };
    if text("eventType") == "deployment" {
        let version = match text("version") {
            "" => String::new(),
            version => format!(" {version}"),
        };
        return format!("Recorded the deploy{service}{version}.");
    }
    format!(
        "Recorded the {} change \"{}\"{service}.",
        text("eventType"),
        text("title")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn noon() -> Result<DateTime<Utc>, chrono::ParseError> {
        Ok(DateTime::parse_from_rfc3339("2026-12-11T12:00:00Z")?.with_timezone(&Utc))
    }

    fn since_error(raw: &str) -> String {
        format!(
            "Invalid --since value \"{raw}\". Use a relative duration like 15m, 1h, 24h, 7d, or an ISO-8601 timestamp."
        )
    }

    #[test]
    fn since_refuses_durations_out_of_range_instead_of_panicking() -> TestResult {
        let now = noon()?;
        // More seconds than a duration holds, and a duration reaching before the earliest date.
        for raw in ["9223372036854776s", "100000000d"] {
            let err = parse_since(raw, now).err().ok_or("out of range")?;
            assert_eq!(err.message, since_error(raw));
        }
        Ok(())
    }

    #[test]
    fn since_refuses_a_count_followed_by_a_multibyte_character() -> TestResult {
        let err = parse_since("10分", noon()?).err().ok_or("not a duration")?;
        assert_eq!(err.message, since_error("10分"));
        Ok(())
    }

    #[test]
    fn since_refuses_unknown_units_negative_counts_and_missing_counts() -> TestResult {
        let now = noon()?;
        for raw in ["10x", "-5m", "m", "", "1.5h"] {
            let err = parse_since(raw, now).err().ok_or("not a duration")?;
            assert_eq!(err.message, since_error(raw));
        }
        Ok(())
    }

    /// REGRESSION (#14472, finding 12): `--since 2026-12-10` and `--since 1H` were refused,
    /// where Node read a date as `new Date` does and a unit in either case.
    #[test]
    fn since_takes_a_date_and_a_unit_in_either_case() -> TestResult {
        let now = noon()?;
        assert_eq!(
            parse_since("1H", now)?,
            DateTime::parse_from_rfc3339("2026-12-11T11:00:00Z")?
        );
        assert_eq!(
            parse_since(" 2026-12-10 ", now)?,
            DateTime::parse_from_rfc3339("2026-12-10T00:00:00Z")?
        );
        assert_eq!(
            parse_since("2026-12-10T08:00:00+01:00", now)?,
            DateTime::parse_from_rfc3339("2026-12-10T07:00:00Z")?
        );
        Ok(())
    }

    #[test]
    fn deduper_with_zero_capacity_still_remembers_the_last_key() {
        let mut dedup = LogFollowDeduper::new(0);
        assert!(dedup.insert("a".into()));
        assert!(!dedup.insert("a".into()));
        assert!(dedup.insert("b".into()));
        assert!(dedup.insert("a".into()));
    }

    #[test]
    fn dbt_manifest_keeps_only_what_data_observability_reads() {
        let manifest = json!({
            "metadata": {
                "project_name": "shop",
                "dbt_version": "1.8.0",
                "env": {"DBT_ENV_CUSTOM_ENV_TOKEN": "secret"}
            },
            "nodes": {
                "model.shop.orders": {
                    "unique_id": "model.shop.orders",
                    "resource_type": "model",
                    "name": "orders",
                    "raw_code": "select 1",
                    "compiled_code": "select 1",
                    "columns": {"id": {}},
                    "config": {"materialized": "table", "post-hook": ["grant select"]},
                    "depends_on": {"nodes": ["seed.shop.raw"], "macros": ["macro.shop.m"]}
                },
                "test.shop.not_null": {
                    "resource_type": "test",
                    "raw_code": "{{ test_not_null() }}",
                    "test_metadata": {
                        "name": "not_null",
                        "namespace": null,
                        "kwargs": {"column_name": "id", "model": "{{ ref('orders') }}"}
                    }
                },
                "macro.shop.m": {"resource_type": "macro"},
                "odd": "not an object"
            },
            "sources": {
                "source.shop.raw": {"resource_type": "source", "name": "raw", "loader": "fivetran"}
            }
        });
        assert_eq!(
            trim_dbt_manifest(&manifest),
            json!({
                "metadata": {"project_name": "shop", "dbt_version": "1.8.0"},
                "nodes": {
                    "model.shop.orders": {
                        "unique_id": "model.shop.orders",
                        "resource_type": "model",
                        "name": "orders",
                        "config": {"materialized": "table"},
                        "depends_on": {"nodes": ["seed.shop.raw"]}
                    },
                    "test.shop.not_null": {
                        "resource_type": "test",
                        "test_metadata": {
                            "name": "not_null",
                            "namespace": null,
                            "kwargs": {"column_name": "id"}
                        }
                    }
                },
                "sources": {"source.shop.raw": {"resource_type": "source", "name": "raw"}}
            })
        );
    }

    #[test]
    fn dbt_manifest_that_is_not_an_object_trims_to_empty_parts() {
        assert_eq!(
            trim_dbt_manifest(&json!("not a manifest")),
            json!({"metadata": {}, "nodes": {}, "sources": {}})
        );
    }

    #[test]
    fn dbt_run_results_keep_only_status_timing_and_the_command() {
        let run_results = json!({
            "metadata": {
                "dbt_version": "1.8.0",
                "invocation_id": "inv-1",
                "env": {"DBT_ENV_CUSTOM_ENV_TOKEN": "secret"}
            },
            "elapsed_time": 3.5,
            "args": {"which": "build", "vars": {"warehouse_password": "secret"}},
            "results": [
                {
                    "unique_id": "model.shop.orders",
                    "status": "success",
                    "thread_id": "Thread-1",
                    "adapter_response": {"rows_affected": 3},
                    "message": null
                },
                {"unique_id": "test.shop.not_null", "status": "fail", "failures": 2}
            ]
        });
        assert_eq!(
            trim_dbt_run_results(&run_results),
            json!({
                "metadata": {"dbt_version": "1.8.0", "invocation_id": "inv-1"},
                "elapsed_time": 3.5,
                "args": {"which": "build"},
                "results": [
                    {"unique_id": "model.shop.orders", "status": "success", "message": null},
                    {"unique_id": "test.shop.not_null", "status": "fail", "failures": 2}
                ]
            })
        );
    }

    #[test]
    fn dbt_run_results_without_results_or_elapsed_time() {
        assert_eq!(
            trim_dbt_run_results(&json!({})),
            json!({"metadata": {}, "args": {}, "results": []})
        );
    }

    #[test]
    fn change_event_refuses_a_time_that_is_not_iso_8601() -> TestResult {
        let err = build_change_event(ChangeEventInput {
            event_type: "deployment",
            time: Some("yesterday"),
            ..ChangeEventInput::default()
        })
        .err()
        .ok_or("an invalid time must be refused")?;
        assert_eq!(
            err.message,
            "--time takes a date and time, such as 2026-10-19T10:00:00Z, and \"yesterday\" is not one."
        );
        Ok(())
    }

    #[test]
    fn severity_since_and_deduper() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(normalize_log_severity("info")?, "Information");
        assert_eq!(normalize_log_severity("WRN")?, "Warning");
        assert_eq!(normalize_log_severity("crit")?, "Fatal");
        assert_eq!(normalize_log_severity("trc")?, "Trace");
        assert_eq!(normalize_log_severity("dbg")?, "Debug");
        assert_eq!(normalize_log_severity("err")?, "Error");
        assert_eq!(normalize_log_severity("unknown")?, "Unspecified");
        assert!(normalize_log_severity("bogus").is_err());

        let now = DateTime::parse_from_rfc3339("2026-12-11T12:00:00Z")?.with_timezone(&Utc);
        assert_eq!(parse_since("30s", now)?, now - TimeDelta::seconds(30));
        assert_eq!(parse_since("15m", now)?, now - TimeDelta::minutes(15));
        assert_eq!(parse_since("2h", now)?, now - TimeDelta::hours(2));
        assert_eq!(parse_since("7d", now)?, now - TimeDelta::days(7));
        assert_eq!(
            parse_since("2026-12-10T00:00:00Z", now)?,
            DateTime::parse_from_rfc3339("2026-12-10T00:00:00Z")?.with_timezone(&Utc)
        );
        assert!(parse_since("bad", now).is_err());

        let mut dedup = LogFollowDeduper::new(2);
        assert!(dedup.insert("a".into()));
        assert!(!dedup.insert("a".into()));
        assert!(dedup.insert("b".into()));
        assert!(dedup.insert("c".into()));
        // "a" was evicted by FIFO
        assert!(dedup.insert("a".into()));
        Ok(())
    }

    /// 16 Nov 2026, 10:00:00 UTC: "now" in `RetryAfter.test.ts`.
    fn retry_after_now() -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
        Ok(DateTime::parse_from_rfc3339("2026-11-16T10:00:00Z")?.with_timezone(&Utc))
    }

    /// `parse_retry_after_seconds` with `RetryAfter.ts`'s default bounds: a second to an hour.
    fn retry_after(raw: &str, now: DateTime<Utc>) -> Option<u64> {
        parse_retry_after_seconds(Some(raw), now, 1, 3600)
    }

    #[test]
    fn retry_after_delay_seconds_are_digits_held_between_the_bounds(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = retry_after_now()?;
        assert_eq!(retry_after("7", now), Some(7));
        assert_eq!(retry_after("007", now), Some(7));
        // Spaces and tabs around the value are not part of it.
        assert_eq!(retry_after(" \t7\t ", now), Some(7));
        // 0 waits the floor, so a server that keeps answering 0 is not asked in a tight loop.
        assert_eq!(retry_after("0", now), Some(1));
        assert_eq!(parse_retry_after_seconds(Some("0"), now, 0, 3600), Some(0));
        assert_eq!(retry_after("3601", now), Some(3600));
        assert_eq!(retry_after("99999999999999999999", now), Some(3600));
        assert_eq!(retry_after(&"9".repeat(400), now), Some(3600));
        // The ceiling wins over the floor.
        assert_eq!(parse_retry_after_seconds(Some("0"), now, 5, 2), Some(2));
        assert_eq!(parse_retry_after_seconds(None, now, 1, 3600), None);
        Ok(())
    }

    #[test]
    fn what_is_not_a_retry_after_reads_as_none() -> Result<(), Box<dyn std::error::Error>> {
        let now = retry_after_now()?;
        for value in [
            "-5",
            "1.5",
            "5 seconds",
            "+5",
            "-0",
            ".5",
            "5.",
            "1e3",
            "0x10",
            "1_000",
            "1 0",
            "120, 120",
            "Infinity",
            "NaN",
            "five",
            "\u{665}",
            "\u{ff15}",
            "\u{a0}7",
            "7\n",
            "",
            "   ",
            "\t",
            // Dates in shapes other than the three, case and spaces as RFC 9110 writes them.
            "2026-11-16T10:00:07Z",
            "11/16/2026",
            "16 Nov 2026 10:00:07 GMT",
            "Mon, 16 Nov 2026 10:00:07 +0000",
            "Mon, 16 Nov 2026 10:00:07 UTC",
            "Mon, 16 Nov 2026 10:00:07",
            "mon, 16 nov 2026 10:00:07 gmt",
            "MON, 16 NOV 2026 10:00:07 GMT",
            "Mon, 6 Nov 2026 10:00:07 GMT",
            "Mon, 16 Nov 26 10:00:07 GMT",
            "Mon, 16 Nov 2026 9:00:07 GMT",
            "Mon,16 Nov 2026 10:00:07 GMT",
            "Mon, 16  Nov 2026 10:00:07 GMT",
            "Mon, 16 Nov, 2026 10:00:07 GMT",
            "Monday, 16 Nov 2026 10:00:07 GMT",
            "Mon, 16-Nov-26 10:00:07 GMT",
            "Mon Nov 6 10:00:07 2026",
            "Mon, 16 Nov 2026 10:00:07 GMT x",
            // A day the month does not have, or a time past the day.
            "Thu, 31 Apr 2026 10:00:00 GMT",
            "Sun, 29 Feb 2026 10:00:00 GMT",
            "Mon, 00 Jan 2026 10:00:00 GMT",
            "Mon, 16 Nov 2026 24:00:00 GMT",
            "Mon, 16 Nov 2026 10:60:00 GMT",
            "Mon, 16 Nov 2026 10:00:61 GMT",
            "Mon, 16 Nov 2026 10:00 GMT",
            "Sunday, 29-Feb-26 10:00:00 GMT",
            "Sunday, 31-Jun-26 10:00:00 GMT",
            "Sunday, 06-Nov 08:49:37 GMT",
            "Sun Feb 30 08:49:37 1994",
            "Fun Nov 16 10:00:07 2026",
            "Mon Nov 1",
        ] {
            assert_eq!((value, retry_after(value, now)), (value, None));
        }
        Ok(())
    }

    #[test]
    fn retry_after_dates_wait_until_then_in_whole_seconds_rounded_up(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = retry_after_now()?;
        assert_eq!(retry_after("Mon, 16 Nov 2026 10:00:07 GMT", now), Some(7));
        // The day name is not checked against the date: the date says when.
        assert_eq!(retry_after("Fri, 16 Nov 2026 10:00:07 GMT", now), Some(7));
        assert_eq!(
            retry_after("\tMon, 16 Nov 2026 10:00:07 GMT ", now),
            Some(7)
        );
        // Never sooner than asked: 6.5 seconds wait 7.
        let half_past = now + TimeDelta::milliseconds(500);
        assert_eq!(
            retry_after("Mon, 16 Nov 2026 10:00:07 GMT", half_past),
            Some(7)
        );
        // A date gone by, or now, waits the floor; one beyond the ceiling waits the ceiling.
        assert_eq!(retry_after("Mon, 16 Nov 2026 10:00:00 GMT", now), Some(1));
        assert_eq!(retry_after("Sun, 06 Nov 1994 08:49:37 GMT", now), Some(1));
        assert_eq!(
            parse_retry_after_seconds(Some("Mon, 16 Nov 2026 09:00:00 GMT"), now, 0, 60),
            Some(0)
        );
        assert_eq!(
            retry_after("Tue, 17 Nov 2026 10:00:00 GMT", now),
            Some(3600)
        );
        // 29 February in a leap year, and 60 a leap second: the next minute's first.
        let leap_now = DateTime::parse_from_rfc3339("2024-02-29T09:59:00Z")?.with_timezone(&Utc);
        assert_eq!(
            retry_after("Thu, 29 Feb 2024 10:00:00 GMT", leap_now),
            Some(60)
        );
        let new_year = DateTime::parse_from_rfc3339("2016-12-31T23:59:30Z")?.with_timezone(&Utc);
        assert_eq!(
            retry_after("Sat, 31 Dec 2016 23:59:60 GMT", new_year),
            Some(30)
        );
        // A four-digit year below 100 is that year, long gone.
        assert_eq!(retry_after("Sat, 06 Nov 0094 08:49:37 GMT", now), Some(1));
        Ok(())
    }

    #[test]
    fn retry_after_reads_the_obsolete_rfc_850_and_asctime_dates(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = retry_after_now()?;
        let at = |text: &str| parse_http_date(text, now).map(|d| d.to_rfc3339());
        assert_eq!(retry_after("Monday, 16-Nov-26 10:00:07 GMT", now), Some(7));
        assert_eq!(retry_after("Mon Nov 16 10:00:07 2026", now), Some(7));
        assert_eq!(
            at("Sun Nov  6 08:49:37 1994").as_deref(),
            Some("1994-11-06T08:49:37+00:00")
        );
        assert_eq!(
            at("Sun Nov 06 08:49:37 1994").as_deref(),
            Some("1994-11-06T08:49:37+00:00")
        );
        // A two-digit year is this century's unless that is more than 50 years ahead.
        assert_eq!(
            at("Sunday, 06-Nov-94 08:49:37 GMT").as_deref(),
            Some("1994-11-06T08:49:37+00:00")
        );
        assert_eq!(
            at("Thursday, 01-Jan-70 00:00:00 GMT").as_deref(),
            Some("2070-01-01T00:00:00+00:00")
        );
        assert_eq!(
            at("Monday, 16-Nov-76 10:00:00 GMT").as_deref(),
            Some("2076-11-16T10:00:00+00:00")
        );
        assert_eq!(
            at("Monday, 16-Nov-76 10:00:01 GMT").as_deref(),
            Some("1976-11-16T10:00:01+00:00")
        );
        // On 29 February, fifty years on is 1 March.
        let leap_day = DateTime::parse_from_rfc3339("2028-02-29T00:00:00Z")?.with_timezone(&Utc);
        let on_leap_day = |text: &str| parse_http_date(text, leap_day).map(|d| d.to_rfc3339());
        assert_eq!(
            on_leap_day("Sunday, 01-Mar-78 00:00:00 GMT").as_deref(),
            Some("2078-03-01T00:00:00+00:00")
        );
        assert_eq!(
            on_leap_day("Sunday, 01-Mar-78 00:00:01 GMT").as_deref(),
            Some("1978-03-01T00:00:01+00:00")
        );
        Ok(())
    }

    #[test]
    fn a_refused_dsym_upload_waits_as_its_retry_after_says_within_a_minute(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = DateTime::parse_from_rfc3339("2026-12-04T12:00:00Z")?.with_timezone(&Utc);
        let wait =
            |retry_after: Option<&str>| dsym_upload_retry_wait_seconds(429, retry_after, 1, now);
        assert_eq!(wait(Some("10")), Some(10));
        assert_eq!(
            dsym_upload_retry_wait_seconds(503, Some("7"), 1, now),
            Some(7)
        );
        assert_eq!(wait(Some("Fri, 04 Dec 2026 12:00:20 GMT")), Some(20));
        // At least a second, at most a minute.
        assert_eq!(wait(Some("0")), Some(1));
        assert_eq!(wait(Some("Fri, 04 Dec 2026 11:00:00 GMT")), Some(1));
        assert_eq!(
            wait(Some("3600")),
            Some(DSYM_UPLOAD_MAX_RETRY_AFTER_SECONDS)
        );
        assert_eq!(
            wait(Some("99999999999999999999999")),
            Some(DSYM_UPLOAD_MAX_RETRY_AFTER_SECONDS)
        );
        assert_eq!(DSYM_UPLOAD_MAX_RETRY_AFTER_SECONDS, 60);
        // Ten seconds when it says none, or none that can be read.
        for retry_after in [
            None,
            Some(""),
            Some("soon"),
            Some("-5"),
            Some("1.5"),
            Some("5 seconds"),
        ] {
            assert_eq!(
                (retry_after, wait(retry_after)),
                (retry_after, Some(DSYM_UPLOAD_DEFAULT_RETRY_AFTER_SECONDS))
            );
        }
        assert_eq!(DSYM_UPLOAD_DEFAULT_RETRY_AFTER_SECONDS, 10);
        Ok(())
    }

    #[test]
    fn only_a_429_or_a_503_before_the_last_attempt_is_sent_again(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = DateTime::parse_from_rfc3339("2026-12-04T12:00:00Z")?.with_timezone(&Utc);
        // 0: no status at all, the server never answered.
        for status in [0, 400, 401, 403, 404, 413, 422, 500, 502, 504] {
            assert_eq!(
                (
                    status,
                    dsym_upload_retry_wait_seconds(status, Some("10"), 1, now)
                ),
                (status, None)
            );
        }
        assert_eq!(DSYM_UPLOAD_MAX_ATTEMPTS, 5);
        for attempt in 1..DSYM_UPLOAD_MAX_ATTEMPTS {
            assert_eq!(
                dsym_upload_retry_wait_seconds(429, Some("10"), attempt, now),
                Some(10)
            );
        }
        assert_eq!(
            dsym_upload_retry_wait_seconds(429, Some("10"), DSYM_UPLOAD_MAX_ATTEMPTS, now),
            None
        );
        Ok(())
    }

    #[test]
    fn dbt_dsym_deploy_and_health() -> Result<(), Box<dyn std::error::Error>> {
        // Attributes & change event
        let attrs = parse_key_value_attributes(&["env=prod".into(), "a=b=c".into()])?;
        assert_eq!(
            attrs,
            [
                ("env".to_string(), "prod".to_string()),
                ("a".to_string(), "b=c".to_string())
            ]
        );
        // Refused in `parseAttribute`'s words: no `=`, or nothing before it (#14783).
        for pair in ["team", "=payments", ""] {
            assert_eq!(
                parse_key_value_attributes(&[pair.into()]).map_err(|error| error.message),
                Err(format!(
                    "--attribute takes key=value, and \"{pair}\" is not one."
                ))
            );
        }
        // A key that is blank once trimmed is taken, as `""`; the value is kept as given.
        assert_eq!(
            parse_key_value_attributes(&[" =payments".into(), " team = a b ".into()])?,
            [
                (String::new(), "payments".to_string()),
                ("team".to_string(), " a b ".to_string())
            ]
        );

        let ev = build_change_event(ChangeEventInput {
            event_type: "deployment",
            service: Some("api"),
            service_version: Some("1.2.3"),
            previous_version: Some("1.2.2"),
            commit: Some("abc"),
            branch: Some("main"),
            environment: Some("prod"),
            time: Some("2026-12-11T00:00:00Z"),
            attributes: &attrs,
            ..ChangeEventInput::default()
        })?;
        assert_eq!(
            ev.get("title").and_then(JsValue::as_str),
            Some("Deploy 1.2.3")
        );
        // Its keys in `buildDeployEvent`'s order, the attributes in the order given: what
        // Node's `buildDeployEvent` gave for these options.
        assert_eq!(
            ev.to_string(),
            r#"{"title":"Deploy 1.2.3","eventType":"deployment","serviceName":"api","version":"1.2.3","previousVersion":"1.2.2","commit":"abc","branch":"main","environment":"prod","time":"2026-12-11T00:00:00.000Z","attributes":{"env":"prod","a":"b=c"}}"#
        );
        // `attributes[key] = value`: a key given twice keeps its first place and its last
        // value, and an array index comes first, as Node's object kept them.
        let twice = parse_key_value_attributes(&[
            "team=payments".into(),
            "2=two".into(),
            "team=checkout".into(),
        ])?;
        let ev = build_change_event(ChangeEventInput {
            event_type: "config",
            title: Some("Flags"),
            description: Some("Turned the flag on"),
            attributes: &twice,
            ..ChangeEventInput::default()
        })?;
        assert_eq!(
            ev.to_string(),
            r#"{"title":"Flags","eventType":"config","description":"Turned the flag on","attributes":{"2":"two","team":"checkout"}}"#
        );
        assert!(build_change_event(ChangeEventInput {
            event_type: "config",
            attributes: &attrs,
            ..ChangeEventInput::default()
        })
        .is_err());

        // dbt trim
        let long_code = "x".repeat(5000);
        let manifest = json!({
            "metadata": { "project_name": "analytics" },
            "nodes": {
                "model.a": { "resource_type": "model", "compiled_code": "select 1", "raw_code": "select 1" },
                "test.b": { "resource_type": "test", "compiled_code": long_code },
                "macro.c": { "resource_type": "macro" }
            },
            "sources": {}
        });
        let trimmed_m = trim_dbt_manifest(&manifest);
        assert!(trimmed_m["nodes"].get("macro.c").is_none());
        assert!(trimmed_m["nodes"]["model.a"].get("compiled_code").is_none());
        assert_eq!(
            trimmed_m["nodes"]["test.b"]["compiled_code"]
                .as_str()
                .map(str::len),
            Some(4000)
        );

        let long_msg = "m".repeat(3000);
        let rr = json!({
            "elapsed_time": 1.2,
            "results": [{ "unique_id": "model.a", "status": "success", "message": long_msg }]
        });
        let trimmed_r = trim_dbt_run_results(&rr);
        assert_eq!(
            trimmed_r["results"][0]["message"].as_str().map(str::len),
            Some(2000)
        );

        Ok(())
    }
}
