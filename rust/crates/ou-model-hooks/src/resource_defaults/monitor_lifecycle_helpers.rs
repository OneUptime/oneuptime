//! Lifecycle helpers for `MonitorHooks` matching Node's `MonitorService`,
//! `MonitoringIntervalValidator`, `IncomingEmailMonitorAddress`,
//! `MonitorTemplateChangeProvenance`, `TelemetryMonitorSchedule`,
//! `MonitorProbeService`, and `NetworkDeviceService.refreshStampedMonitorStatus`.

use super::{
    extract_str, root_props, ChronoDuration, DateTime, Datelike, DbError, HookCache, HookContext,
    InteractionProps, Map, NaiveDate, PgPool, PgRow, TimeZone, UpdateBy, Utc, Uuid, Value,
};
use crate::probe_pending_work;
use chrono::Timelike;
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::relation_id;
use serde_json::json;
use std::collections::{BTreeSet, HashSet};

const MINIMUM_MONITORING_INTERVAL_IN_SECONDS: i64 = 60;
const SUGGESTED_CRON_FOR_MESSAGE: &str = "*/5 * * * *";
const EVERY_MINUTE_SCHEDULE: &str = "* * * * *";
const TELEMETRY_MONITOR_MAX_SPREAD_MS: i64 = 5 * 60 * 1000;
const TELEMETRY_MONITOR_MIN_CADENCE_MS: i64 = 60 * 1000;
const TELEMETRY_CADENCE_RUNS: usize = 7;

const MONITORS_CLEANED_UP_PER_DELETE: usize = 500;
const STATUS_PAGE_RESOURCE_DELETE_LIMIT: u32 = 1000;
const MONITOR_PROBE_LIMIT_PER_PROJECT: u32 = 1000;

fn root_no_hooks() -> InteractionProps {
    InteractionProps::root_no_hooks()
}

const GENERATED_LOCAL_PART_PREFIX: &str = "monitor-";
const WORKFLOW_LOCAL_PART_PREFIX: &str = "workflow-";
const CUSTOM_LOCAL_PART_MIN_LENGTH: usize = 3;
const CUSTOM_LOCAL_PART_MAX_LENGTH: usize = 64;

const RESERVED_CUSTOM_LOCAL_PARTS: &[&str] = &[
    "abuse",
    "admin",
    "administrator",
    "hostmaster",
    "mailer-daemon",
    "noc",
    "postmaster",
    "root",
    "security",
    "webmaster",
];

pub(super) const MONITOR_TEMPLATE_RELATION_KEYS: &[&str] =
    &["monitorTemplateId", "monitorTemplate"];
const NETWORK_DEVICE_KEYS: &[&str] = &["networkDeviceId", "networkDevice"];

const PAUSE_FLAG_COLUMNS: &[&str] = &[
    "isArchived",
    "disableActiveMonitoring",
    "disableActiveMonitoringBecauseOfManualIncident",
    "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
];

const TELEMETRY_MONITOR_TYPES: &[&str] = &[
    "Logs",
    "Traces",
    "Exceptions",
    "Profiles",
    "Security Events",
    "AI / LLM",
    "Metrics",
    "Kubernetes",
    "Docker",
    "Host",
    "Podman",
    "Docker Swarm",
    "Proxmox",
    "OpenStack",
    "VMware",
    "XCP-ng",
    "Ceph",
    "Storage Array",
    "IoT Device",
];

const PRESETS: &[(&str, &str)] = &[
    ("Every minute", "* * * * *"),
    ("Every 5 minutes", "*/5 * * * *"),
    ("Every 10 minutes", "*/10 * * * *"),
    ("Every 15 minutes", "*/15 * * * *"),
    ("Every 30 minutes", "*/30 * * * *"),
    ("Every hour", "0 * * * *"),
    ("Every 2 hours", "0 */2 * * *"),
    ("Every 3 hours", "0 */3 * * *"),
    ("Every 6 hours", "0 */6 * * *"),
    ("Every 12 hours", "0 */12 * * *"),
    ("Every day at midnight", "0 0 * * *"),
    ("Every day at 9:00 AM", "0 9 * * *"),
    ("Every Monday at 9:00 AM", "0 9 * * 1"),
    ("Every week (Sunday at midnight)", "0 0 * * 0"),
    ("Every month (1st at midnight)", "0 0 1 * *"),
    ("Every 3 months (1st at midnight)", "0 0 1 */3 *"),
    ("Every 6 months (1st at midnight)", "0 0 1 */6 *"),
    ("Every year (Jan 1st at midnight)", "0 0 1 1 *"),
];

const DASHBOARD_DROPDOWN_LABELS: &[(&str, &str)] = &[
    ("every minute", "* * * * *"),
    ("every 2 minutes", "*/2 * * * *"),
    ("every 5 minutes", "*/5 * * * *"),
    ("every 10 minutes", "*/10 * * * *"),
    ("every 15 minutes", "*/15 * * * *"),
    ("every 30 minutes", "*/30 * * * *"),
    ("every hour", "0 * * * *"),
    ("every 2 hours", "0 */2 * * *"),
    ("every 3 hours", "0 */3 * * *"),
    ("every 6 hours", "0 */6 * * *"),
    ("every 12 hours", "0 */12 * * *"),
    ("every day", "0 0 * * *"),
];

const ADVERB_LABELS: &[(&str, &str)] = &[
    ("minutely", "* * * * *"),
    ("hourly", "0 * * * *"),
    ("daily", "0 0 * * *"),
    ("nightly", "0 0 * * *"),
    ("weekly", "0 0 * * 0"),
    ("monthly", "0 0 1 * *"),
    ("yearly", "0 0 1 1 *"),
    ("annually", "0 0 1 1 *"),
];

const SPELLED_NUMBERS: &[(&str, u32)] = &[
    ("a", 1),
    ("an", 1),
    ("one", 1),
    ("two", 2),
    ("three", 3),
    ("four", 4),
    ("five", 5),
    ("six", 6),
    ("seven", 7),
    ("eight", 8),
    ("nine", 9),
    ("ten", 10),
    ("eleven", 11),
    ("twelve", 12),
    ("fifteen", 15),
    ("twenty", 20),
    ("thirty", 30),
    ("sixty", 60),
];

const MINUTE_UNITS: &[&str] = &["m", "min", "mins", "minute", "minutes"];
const HOUR_UNITS: &[&str] = &["h", "hr", "hrs", "hour", "hours"];
const DAY_UNITS: &[&str] = &["d", "day", "days"];
const WEEK_UNITS: &[&str] = &["w", "week", "weeks"];

// ============================================================================
// Cron parsing & MonitoringIntervalValidator
// ============================================================================

struct DomField {
    values: BTreeSet<u32>,
    is_wildcard: bool,
    last_offset: Option<u32>,
}

impl DomField {
    fn matches(&self, day: u32, dim: u32) -> bool {
        if self.values.contains(&day) {
            return true;
        }
        if let Some(off) = self.last_offset {
            if day == dim.saturating_sub(off).max(1) {
                return true;
            }
        }
        false
    }
}

struct DowField {
    values: BTreeSet<u32>,
    is_wildcard: bool,
    last_weekdays: BTreeSet<u32>,
}

impl DowField {
    fn matches(&self, day: u32, dim: u32, dow: u32) -> bool {
        if self.values.contains(&dow) {
            return true;
        }
        if self.last_weekdays.contains(&dow) && day + 7 > dim {
            return true;
        }
        false
    }
}

struct ParsedCron {
    has_seconds: bool,
    sec_field: BTreeSet<u32>,
    min_field: BTreeSet<u32>,
    hour_field: BTreeSet<u32>,
    dom_field: DomField,
    month_field: BTreeSet<u32>,
    dow_field: DowField,
}

fn expand_cron_alias(expr: &str) -> &str {
    match expr.to_ascii_lowercase().as_str() {
        "@yearly" | "@annually" => "0 0 1 1 *",
        "@monthly" => "0 0 1 * *",
        "@weekly" => "0 0 * * 0",
        "@daily" | "@midnight" => "0 0 * * *",
        "@hourly" => "0 * * * *",
        _ => expr,
    }
}

fn parse_cron(expr: &str) -> Option<ParsedCron> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return None;
    }
    let expanded = expand_cron_alias(trimmed);
    let parts: Vec<&str> = expanded.split_whitespace().collect();
    let (has_seconds, sec_str, min_str, hour_str, dom_str, month_str, dow_str) = match parts.len() {
        5 => (false, "0", parts[0], parts[1], parts[2], parts[3], parts[4]),
        6 => (
            true, parts[0], parts[1], parts[2], parts[3], parts[4], parts[5],
        ),
        _ => return None,
    };
    let sec_field = parse_num_field(sec_str, 0, 59)?;
    let min_field = parse_num_field(min_str, 0, 59)?;
    let hour_field = parse_num_field(hour_str, 0, 23)?;
    let dom_field = parse_dom_field(dom_str)?;
    let month_field = parse_month_field(month_str)?;
    let dow_field = parse_dow_field(dow_str)?;
    Some(ParsedCron {
        has_seconds,
        sec_field,
        min_field,
        hour_field,
        dom_field,
        month_field,
        dow_field,
    })
}

impl ParsedCron {
    fn next_after(&self, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let mut cur = if self.has_seconds {
            let truncated = Utc
                .with_ymd_and_hms(
                    after.year(),
                    after.month(),
                    after.day(),
                    after.hour(),
                    after.minute(),
                    after.second(),
                )
                .single()?;
            truncated + ChronoDuration::seconds(1)
        } else {
            let truncated = Utc
                .with_ymd_and_hms(
                    after.year(),
                    after.month(),
                    after.day(),
                    after.hour(),
                    after.minute(),
                    0,
                )
                .single()?;
            truncated + ChronoDuration::minutes(1)
        };
        let end = cur + ChronoDuration::days(366 * 4);

        while cur <= end {
            let month = cur.month();
            if !self.month_field.contains(&month) {
                cur = next_month_start(cur)?;
                continue;
            }
            let dim = days_in_month(cur.year(), month);
            let day = cur.day();
            let dow = cur.weekday().num_days_from_sunday();
            let day_ok = match (self.dom_field.is_wildcard, self.dow_field.is_wildcard) {
                (true, true) => true,
                (true, false) => self.dow_field.matches(day, dim, dow),
                (false, true) => self.dom_field.matches(day, dim),
                (false, false) => {
                    self.dom_field.matches(day, dim) || self.dow_field.matches(day, dim, dow)
                }
            };
            if !day_ok {
                cur = next_day_start(cur)?;
                continue;
            }
            let hour = cur.hour();
            if !self.hour_field.contains(&hour) {
                cur = next_hour_start(cur)?;
                continue;
            }
            let minute = cur.minute();
            if !self.min_field.contains(&minute) {
                cur = next_minute_start(cur)?;
                continue;
            }
            if !self.has_seconds {
                return Some(cur);
            }
            let second = cur.second();
            if self.sec_field.contains(&second) {
                return Some(cur);
            }
            if let Some(&next_sec) = self.sec_field.range((second + 1)..).next() {
                cur = Utc
                    .with_ymd_and_hms(cur.year(), month, day, hour, minute, next_sec)
                    .single()?;
                return Some(cur);
            }
            cur = next_minute_start(cur)?;
        }
        None
    }
}

fn next_month_start(dt: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let (y, m) = if dt.month() == 12 {
        (dt.year() + 1, 1)
    } else {
        (dt.year(), dt.month() + 1)
    };
    Utc.with_ymd_and_hms(y, m, 1, 0, 0, 0).single()
}

fn next_day_start(dt: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let start = Utc
        .with_ymd_and_hms(dt.year(), dt.month(), dt.day(), 0, 0, 0)
        .single()?;
    Some(start + ChronoDuration::days(1))
}

fn next_hour_start(dt: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let start = Utc
        .with_ymd_and_hms(dt.year(), dt.month(), dt.day(), dt.hour(), 0, 0)
        .single()?;
    Some(start + ChronoDuration::hours(1))
}

fn next_minute_start(dt: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let start = Utc
        .with_ymd_and_hms(dt.year(), dt.month(), dt.day(), dt.hour(), dt.minute(), 0)
        .single()?;
    Some(start + ChronoDuration::minutes(1))
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    NaiveDate::from_ymd_opt(ny, nm, 1)
        .and_then(|d| d.pred_opt())
        .map_or(31, |last_day| last_day.day())
}

fn replace_month_names(field: &str) -> String {
    let mut s = field.to_ascii_uppercase();
    for (name, num) in [
        ("JAN", "1"),
        ("FEB", "2"),
        ("MAR", "3"),
        ("APR", "4"),
        ("MAY", "5"),
        ("JUN", "6"),
        ("JUL", "7"),
        ("AUG", "8"),
        ("SEP", "9"),
        ("OCT", "10"),
        ("NOV", "11"),
        ("DEC", "12"),
    ] {
        s = s.replace(name, num);
    }
    s
}

fn replace_dow_names(field: &str) -> String {
    let mut s = field.to_ascii_uppercase();
    for (name, num) in [
        ("SUN", "0"),
        ("MON", "1"),
        ("TUE", "2"),
        ("WED", "3"),
        ("THU", "4"),
        ("FRI", "5"),
        ("SAT", "6"),
    ] {
        s = s.replace(name, num);
    }
    s
}

fn parse_dom_field(field: &str) -> Option<DomField> {
    if field == "*" || field == "?" {
        return Some(DomField {
            values: (1..=31).collect(),
            is_wildcard: true,
            last_offset: None,
        });
    }
    let upper = field.to_ascii_uppercase();
    let mut values = BTreeSet::new();
    let mut last_offset = None;
    for part in upper.split(',') {
        if part == "L" {
            last_offset = Some(0);
        } else if let Some(rest) = part.strip_prefix("L-") {
            let off: u32 = rest.parse().ok()?;
            if off > 30 {
                return None;
            }
            last_offset = Some(off);
        } else {
            values.extend(parse_num_part(part, 1, 31)?);
        }
    }
    Some(DomField {
        values,
        is_wildcard: false,
        last_offset,
    })
}

fn parse_month_field(field: &str) -> Option<BTreeSet<u32>> {
    let replaced = replace_month_names(field);
    parse_num_field(&replaced, 1, 12)
}

fn parse_dow_field(field: &str) -> Option<DowField> {
    if field == "*" || field == "?" {
        return Some(DowField {
            values: (0..=6).collect(),
            is_wildcard: true,
            last_weekdays: BTreeSet::new(),
        });
    }
    let replaced = replace_dow_names(field);
    let mut values = BTreeSet::new();
    let mut last_weekdays = BTreeSet::new();
    for part in replaced.split(',') {
        if part == "L" {
            values.insert(6);
        } else if let Some(day_str) = part.strip_suffix('L') {
            let d: u32 = day_str.parse().ok()?;
            if d > 7 {
                return None;
            }
            last_weekdays.insert(if d == 7 { 0 } else { d });
        } else {
            for n in parse_num_part(part, 0, 7)? {
                values.insert(if n == 7 { 0 } else { n });
            }
        }
    }
    Some(DowField {
        values,
        is_wildcard: false,
        last_weekdays,
    })
}

fn parse_num_field(field: &str, min: u32, max: u32) -> Option<BTreeSet<u32>> {
    let mut set = BTreeSet::new();
    for part in field.split(',') {
        set.extend(parse_num_part(part, min, max)?);
    }
    (!set.is_empty()).then_some(set)
}

fn parse_num_part(part: &str, min: u32, max: u32) -> Option<BTreeSet<u32>> {
    let (range_str, step) = match part.split_once('/') {
        Some((r, s)) => {
            let step: u32 = s.parse().ok()?;
            if step == 0 {
                return None;
            }
            (r, step)
        }
        None => (part, 1),
    };
    let (start, end) = if range_str == "*" {
        (min, max)
    } else if let Some((a, b)) = range_str.split_once('-') {
        let a: u32 = a.parse().ok()?;
        let b: u32 = b.parse().ok()?;
        if a < min || b > max || a > b {
            return None;
        }
        (a, b)
    } else {
        let v: u32 = range_str.parse().ok()?;
        if v < min || v > max {
            return None;
        }
        if part.contains('/') {
            (v, max)
        } else {
            (v, v)
        }
    };
    let mut out = BTreeSet::new();
    let mut cur = start;
    while cur <= end {
        out.insert(cur);
        cur = cur.saturating_add(step);
        if step == 0 || cur > end {
            break;
        }
    }
    Some(out)
}

fn cron_interval_in_seconds(cron: &str, reference: DateTime<Utc>) -> Option<i64> {
    let parsed = parse_cron(cron)?;
    let mut runs = Vec::with_capacity(6);
    let mut at = reference;
    for _ in 0..6 {
        at = parsed.next_after(at)?;
        runs.push(at);
    }
    let longest_ms = runs
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).num_milliseconds())
        .max()?;
    (longest_ms > 0).then_some(longest_ms / 1000)
}

fn collapse_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn to_lookup_key(value: &str) -> String {
    let collapsed = collapse_whitespace(value);
    let unquoted = collapsed
        .trim_start_matches(['"', '\''])
        .trim_end_matches(['"', '\'']);
    unquoted.trim_end_matches('.').trim().to_lowercase()
}

fn label_cron(key: &str) -> Option<&'static str> {
    DASHBOARD_DROPDOWN_LABELS
        .iter()
        .chain(ADVERB_LABELS.iter())
        .find(|(label, _)| *label == key)
        .map(|(_, cron)| *cron)
        .or_else(|| {
            PRESETS
                .iter()
                .find(|(label, _)| to_lookup_key(label) == key)
                .map(|(_, cron)| *cron)
        })
}

fn is_lower_word(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_lowercase())
}

fn from_duration_grammar(key: &str) -> Option<String> {
    let (has_every_prefix, rest) = match key.strip_prefix("every") {
        Some(after) if after.starts_with(char::is_whitespace) => (true, after.trim_start()),
        _ => (false, key),
    };
    let digits_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    let (count, unit) = if digits_len > 0 {
        let unit = rest[digits_len..].trim_start();
        let count = rest[..digits_len].parse::<u32>().unwrap_or(0);
        (Some(count), unit)
    } else if let Some((word, unit)) = rest.split_once(char::is_whitespace) {
        if !is_lower_word(word) {
            return None;
        }
        let count = SPELLED_NUMBERS
            .iter()
            .find(|(spelled, _)| *spelled == word)
            .map(|(_, c)| *c)?;
        (Some(count), unit.trim_start())
    } else {
        (None, rest)
    };
    if !is_lower_word(unit) {
        return None;
    }
    let count = match count {
        Some(c) => c,
        None if has_every_prefix => 1,
        None => return None,
    };
    if count < 1 {
        return None;
    }
    if MINUTE_UNITS.contains(&unit) {
        if count == 1 {
            return Some("* * * * *".to_string());
        }
        if count == 60 {
            return Some("0 * * * *".to_string());
        }
        if (2..=59).contains(&count) && 60 % count == 0 {
            return Some(format!("*/{count} * * * *"));
        }
        return None;
    }
    if HOUR_UNITS.contains(&unit) {
        if count == 1 {
            return Some("0 * * * *".to_string());
        }
        if count == 24 {
            return Some("0 0 * * *".to_string());
        }
        if (2..=23).contains(&count) && 24 % count == 0 {
            return Some(format!("0 */{count} * * *"));
        }
        return None;
    }
    if DAY_UNITS.contains(&unit) {
        return (count == 1).then(|| "0 0 * * *".to_string());
    }
    if WEEK_UNITS.contains(&unit) {
        return (count == 1).then(|| "0 0 * * 0".to_string());
    }
    None
}

/// Normalizes a human cadence or cron expression for read/scheduler paths without throwing.
pub(super) fn normalize_interval_for_read(value: &str) -> Option<String> {
    let collapsed = collapse_whitespace(value);
    if collapsed.is_empty() {
        return None;
    }
    if parse_cron(&collapsed)
        .and_then(|p| p.next_after(Utc::now()))
        .is_some()
    {
        return Some(collapsed);
    }
    let key = to_lookup_key(&collapsed);
    if let Some(cron) = label_cron(&key) {
        return Some(cron.to_string());
    }
    let loose_key = collapse_whitespace(&key.replace(['-', '_'], " "));
    if let Some(cron) = label_cron(&loose_key) {
        return Some(cron.to_string());
    }
    from_duration_grammar(&key).or_else(|| from_duration_grammar(&loose_key))
}

fn assert_meets_floor(cron: &str, input: &str) -> Result<(), DbError> {
    if let Some(interval_secs) = cron_interval_in_seconds(cron, Utc::now()) {
        if interval_secs < MINIMUM_MONITORING_INTERVAL_IN_SECONDS {
            let shown = if input.trim().is_empty() {
                cron.trim()
            } else {
                input.trim()
            };
            return Err(DbError::BadData(format!(
                "Monitoring Interval \"{shown}\" is faster than once a minute, which probes cannot deliver. Use \"* * * * *\" for the fastest supported schedule."
            )));
        }
    }
    Ok(())
}

/// Validates and canonicalizes `Monitor.monitoringInterval` (`MonitoringIntervalValidator.validateAndNormalize`).
pub(super) fn validate_and_normalize_monitoring_interval(
    value: Option<&Value>,
) -> Result<Value, DbError> {
    let Some(val) = value else {
        return Ok(Value::Null);
    };
    if val.is_null() {
        return Ok(Value::Null);
    }
    let Some(raw) = val.as_str() else {
        return Err(DbError::BadData(format!(
            "Invalid Monitoring Interval \"{val}\". Expected a cron expression - use \"{SUGGESTED_CRON_FOR_MESSAGE}\" for every 5 minutes."
        )));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Value::Null);
    }

    if let Some(cron) = normalize_interval_for_read(trimmed) {
        assert_meets_floor(&cron, trimmed)?;
        return Ok(Value::String(cron));
    }

    if cron_interval_in_seconds(trimmed, Utc::now()).is_some() {
        assert_meets_floor(trimmed, trimmed)?;
        return Ok(Value::String(trimmed.to_string()));
    }

    Err(DbError::BadData(format!(
        "Invalid Monitoring Interval \"{trimmed}\". Expected a cron expression - use \"{SUGGESTED_CRON_FOR_MESSAGE}\" for every 5 minutes."
    )))
}

/// Computes `MonitorProbe.nextPingAt` for `monitoring_interval`, falling back to `fallback`.
pub(super) fn resolve_next_ping_at(
    monitoring_interval: Option<&str>,
    now: DateTime<Utc>,
    fallback: DateTime<Utc>,
) -> DateTime<Utc> {
    let Some(raw) = monitoring_interval.map(str::trim).filter(|s| !s.is_empty()) else {
        return fallback;
    };
    if let Some(next) = parse_cron(raw).and_then(|p| p.next_after(now)) {
        return next;
    }
    if let Some(normalized) = normalize_interval_for_read(raw) {
        if let Some(next) = parse_cron(&normalized).and_then(|p| p.next_after(now)) {
            return next;
        }
    }
    fallback
}

/// Returns `true` when `monitor_type` is evaluated by the telemetry worker
/// (`MonitorTypeHelper.isTelemetryMonitor`).
pub(super) fn is_telemetry_monitor(monitor_type: &str) -> bool {
    TELEMETRY_MONITOR_TYPES.contains(&monitor_type)
}

fn fnv1a32(text: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in text.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

fn mix32(mut hash: u32) -> u32 {
    hash ^= hash >> 16;
    hash = hash.wrapping_mul(0x85eb_ca6b);
    hash ^= hash >> 13;
    hash = hash.wrapping_mul(0xc2b2_ae35);
    hash ^= hash >> 16;
    hash
}

fn telemetry_phase(monitor_id: &str) -> f64 {
    let id = monitor_id.trim().to_ascii_lowercase();
    f64::from(mix32(fnv1a32(&id))) / 4_294_967_296.0
}

fn read_telemetry_cadence_ms(cron: &str) -> Option<i64> {
    let parsed = parse_cron(cron)?;
    let reference = Utc.with_ymd_and_hms(2026, 1, 5, 0, 0, 0).single()?;
    let mut prev = parsed.next_after(reference)?;
    let mut shortest: Option<i64> = None;
    for _ in 1..TELEMETRY_CADENCE_RUNS {
        let next = parsed.next_after(prev)?;
        let gap = (next - prev).num_milliseconds();
        shortest = Some(match shortest {
            Some(cur) => cur.min(gap),
            None => gap,
        });
        prev = next;
    }
    shortest.filter(|&gap| gap > 0)
}

/// Computes a telemetry monitor's next scheduled run strictly after `after`, at its own moment of
/// its interval (`TelemetryMonitorSchedule.getNextRunAt`).
pub fn telemetry_next_run_at(
    monitor_id: &str,
    monitoring_interval: Option<&str>,
    after: DateTime<Utc>,
) -> DateTime<Utc> {
    let mut chosen_cron = EVERY_MINUTE_SCHEDULE.to_string();
    let mut spread_ms = TELEMETRY_MONITOR_MIN_CADENCE_MS.min(TELEMETRY_MONITOR_MAX_SPREAD_MS);

    if let Some(raw) = monitoring_interval.map(str::trim).filter(|s| !s.is_empty()) {
        let normalized = normalize_interval_for_read(raw);
        let candidates = [Some(raw.to_string()), normalized];
        for candidate in candidates.into_iter().flatten() {
            if let Some(cadence_ms) = read_telemetry_cadence_ms(&candidate) {
                if cadence_ms >= TELEMETRY_MONITOR_MIN_CADENCE_MS {
                    chosen_cron = candidate;
                    spread_ms = cadence_ms.min(TELEMETRY_MONITOR_MAX_SPREAD_MS);
                }
                break;
            }
        }
    }

    let offset_ms = (telemetry_phase(monitor_id) * (spread_ms as f64)).floor() as i64;
    let from = after - ChronoDuration::milliseconds(offset_ms);
    let run = parse_cron(&chosen_cron)
        .and_then(|p| p.next_after(from))
        .or_else(|| parse_cron(EVERY_MINUTE_SCHEDULE).and_then(|p| p.next_after(from)))
        .unwrap_or_else(|| from + ChronoDuration::minutes(1));
    run + ChronoDuration::milliseconds(offset_ms)
}

// ============================================================================
// IncomingEmailMonitorAddress validation
// ============================================================================

fn is_valid_custom_local_part_chars(local_part: &str) -> bool {
    let bytes = local_part.as_bytes();
    let (Some(&first), Some(&last)) = (bytes.first(), bytes.last()) else {
        return false;
    };
    let is_alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if !is_alnum(first) || !is_alnum(last) {
        return false;
    }
    bytes
        .iter()
        .all(|&b| is_alnum(b) || b == b'.' || b == b'_' || b == b'-')
}

fn is_prefixed_uuid(local_part: &str, prefix: &str) -> bool {
    local_part
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.len() == 36 && Uuid::try_parse(rest).is_ok())
}

fn get_custom_local_part_error(local_part: &str) -> Option<String> {
    if local_part.is_empty() {
        return Some("Please enter a name for the email address.".to_string());
    }
    if local_part.len() < CUSTOM_LOCAL_PART_MIN_LENGTH {
        return Some(format!(
            "The email address name must be at least {CUSTOM_LOCAL_PART_MIN_LENGTH} characters long."
        ));
    }
    if local_part.len() > CUSTOM_LOCAL_PART_MAX_LENGTH {
        return Some(format!(
            "The email address name cannot be longer than {CUSTOM_LOCAL_PART_MAX_LENGTH} characters."
        ));
    }
    if !is_valid_custom_local_part_chars(local_part) {
        return Some(
            "The email address name can only contain lowercase letters, numbers, dots (.), hyphens (-) and underscores (_), and must start and end with a letter or number."
                .to_string(),
        );
    }
    if local_part.contains("..") {
        return Some("The email address name cannot contain two dots in a row.".to_string());
    }
    if is_prefixed_uuid(local_part, GENERATED_LOCAL_PART_PREFIX) {
        return Some(format!(
            "Names in the form \"{GENERATED_LOCAL_PART_PREFIX}<id>\" are reserved for generated addresses. Please choose a different name."
        ));
    }
    if is_prefixed_uuid(local_part, WORKFLOW_LOCAL_PART_PREFIX) {
        return Some(format!(
            "Names in the form \"{WORKFLOW_LOCAL_PART_PREFIX}<id>\" are reserved for workflow email addresses. Please choose a different name."
        ));
    }
    if RESERVED_CUSTOM_LOCAL_PARTS.contains(&local_part) {
        return Some(format!(
            "\"{local_part}\" is reserved and cannot be used as a monitor email address. Please choose a different name."
        ));
    }
    None
}

fn normalize_custom_local_part(raw: &str, inbound_domain: Option<&str>) -> Result<String, DbError> {
    let mut local_part = raw.trim().to_ascii_lowercase();
    if let Some(at_idx) = local_part.rfind('@') {
        let domain = &local_part[at_idx + 1..];
        let configured = inbound_domain
            .map(|d| d.trim().to_ascii_lowercase())
            .filter(|d| !d.is_empty());
        let Some(expected_domain) = configured else {
            return Err(DbError::BadData(
                "Please enter only the part of the email address before the @.".to_string(),
            ));
        };
        if domain != expected_domain {
            return Err(DbError::BadData(format!(
                "Monitor email addresses must use the inbound email domain @{expected_domain}. Please enter only the part before the @."
            )));
        }
        local_part.truncate(at_idx);
    }
    if let Some(err) = get_custom_local_part_error(&local_part) {
        return Err(DbError::BadData(err));
    }
    Ok(local_part)
}

fn inbound_email_domain_from_env() -> Option<String> {
    EnvSource::from_process_env()
        .ok()
        .and_then(|env| env.get_non_empty("INBOUND_EMAIL_DOMAIN"))
}

/// Validates and normalizes `incomingEmailCustomLocalPart` on create (when present in payload).
pub(super) async fn validate_incoming_email_custom_local_part_create(
    ctx: HookContext<'_>,
    data: &mut PgRow,
    monitor_type: &str,
) -> Result<(), DbError> {
    let Some(raw_val) = data.get("incomingEmailCustomLocalPart") else {
        return Ok(());
    };
    if raw_val.is_null() || raw_val.as_str() == Some("") {
        data.insert("incomingEmailCustomLocalPart".to_string(), Value::Null);
        return Ok(());
    }
    let Some(raw) = raw_val.as_str() else {
        return Err(DbError::BadData(
            "Incoming email custom address must be a string.".to_string(),
        ));
    };
    let inbound_domain = inbound_email_domain_from_env();
    let local_part = normalize_custom_local_part(raw, inbound_domain.as_deref())?;
    if monitor_type != "Incoming Email" {
        return Err(DbError::BadData(
            "Custom email addresses can only be set on Incoming Email monitors.".to_string(),
        ));
    }
    data.insert(
        "incomingEmailCustomLocalPart".to_string(),
        Value::String(local_part.clone()),
    );

    let mut query = Map::new();
    query.insert(
        "incomingEmailCustomLocalPart".to_string(),
        Value::String(local_part.clone()),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let holders = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&select),
            None,
            0,
            1,
            &root_no_hooks(),
            false,
        )
        .await?
        .rows;
    if !holders.is_empty() {
        let address = match inbound_domain.as_deref() {
            Some(domain) => format!("{local_part}@{domain}"),
            None => local_part,
        };
        return Err(DbError::BadData(format!(
            "The email address {address} is already used by another monitor. Please choose a different name."
        )));
    }
    Ok(())
}

/// Validates and normalizes `incomingEmailCustomLocalPart` on update
/// (`MonitorService.validateIncomingEmailCustomLocalPartUpdate`).
pub(super) async fn validate_incoming_email_custom_local_part_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let Some(raw_val) = update_by.data.get("incomingEmailCustomLocalPart") else {
        return Ok(());
    };
    if raw_val.is_null() || raw_val.as_str() == Some("") {
        update_by
            .data
            .insert("incomingEmailCustomLocalPart".to_string(), Value::Null);
        return Ok(());
    }
    let Some(raw) = raw_val.as_str() else {
        return Err(DbError::BadData(
            "Incoming email custom address must be a string.".to_string(),
        ));
    };
    let inbound_domain = inbound_email_domain_from_env();
    let local_part = normalize_custom_local_part(raw, inbound_domain.as_deref())?;
    update_by.data.insert(
        "incomingEmailCustomLocalPart".to_string(),
        Value::String(local_part.clone()),
    );

    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("monitorType".to_string(), Value::Bool(true));
    let matched = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    if matched.len() > 1 {
        return Err(DbError::BadData(
            "A custom email address can only be set on one monitor at a time.".to_string(),
        ));
    }
    let Some(target) = matched.first() else {
        return Ok(());
    };
    let target_type = extract_str(target.get("monitorType")).unwrap_or_default();
    if target_type != "Incoming Email" {
        return Err(DbError::BadData(
            "Custom email addresses can only be set on Incoming Email monitors.".to_string(),
        ));
    }
    let target_id = target
        .get("_id")
        .and_then(relation_id::read)
        .unwrap_or_default();

    let mut query = Map::new();
    query.insert(
        "incomingEmailCustomLocalPart".to_string(),
        Value::String(local_part.clone()),
    );
    let mut holder_select = Map::new();
    holder_select.insert("_id".to_string(), Value::Bool(true));
    let holders = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&holder_select),
            None,
            0,
            2,
            &root_no_hooks(),
            false,
        )
        .await?
        .rows;
    let taken_by_other = holders.iter().any(|h| {
        h.get("_id")
            .and_then(relation_id::read)
            .is_some_and(|hid| !hid.eq_ignore_ascii_case(&target_id))
    });
    if taken_by_other {
        let address = match inbound_domain.as_deref() {
            Some(domain) => format!("{local_part}@{domain}"),
            None => local_part,
        };
        return Err(DbError::BadData(format!(
            "The email address {address} is already used by another monitor. Please choose a different name."
        )));
    }
    Ok(())
}

// ============================================================================
// Template provenance & networkDeviceTieSource
// ============================================================================

fn read_network_device_tie_source(val: Option<&Value>) -> Option<&'static str> {
    match val.and_then(Value::as_str).map(str::trim) {
        Some("Automatic") => Some("Automatic"),
        Some("Person") => Some("Person"),
        _ => None,
    }
}

fn network_device_tie_source_of_write(data: &PgRow, is_root: bool) -> &'static str {
    if is_root {
        if let Some(named) = read_network_device_tie_source(data.get("networkDeviceTieSource")) {
            return named;
        }
    }
    "Person"
}

pub(super) fn is_written(data: &PgRow, keys: &[&str]) -> bool {
    keys.iter().any(|key| data.contains_key(*key))
}

/// Stamps `createdFromMonitorTemplateId` and `networkDeviceTieSource` in `on_create_permitted`.
pub(super) fn stamp_create_provenance_and_tie_source(
    data: &mut PgRow,
    is_root: bool,
) -> Result<(), DbError> {
    let template_id =
        relation_id::read_consistent(data, MONITOR_TEMPLATE_RELATION_KEYS, "Monitor Template")?;
    let has_created_from = data
        .get("createdFromMonitorTemplateId")
        .and_then(relation_id::read)
        .is_some();
    if let Some(tid) = template_id {
        if !has_created_from {
            data.insert(
                "createdFromMonitorTemplateId".to_string(),
                Value::String(tid),
            );
        }
    }

    let device_id = relation_id::read_consistent(data, NETWORK_DEVICE_KEYS, "Network Device")?;
    if device_id.is_some() {
        let source = network_device_tie_source_of_write(data, is_root);
        data.insert(
            "networkDeviceTieSource".to_string(),
            Value::String(source.to_string()),
        );
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct TemplateProvenancePatch {
    created_from_monitor_template_id: Option<String>,
    clear_network_alert_policy_id: bool,
    released_from_network_alert_policy_id: Option<String>,
}

impl TemplateProvenancePatch {
    fn is_empty(&self) -> bool {
        self.created_from_monitor_template_id.is_none()
            && !self.clear_network_alert_policy_id
            && self.released_from_network_alert_policy_id.is_none()
    }

    fn apply_to_map(&self, target: &mut PgRow) {
        if let Some(ref tid) = self.created_from_monitor_template_id {
            target.insert(
                "createdFromMonitorTemplateId".to_string(),
                Value::String(tid.clone()),
            );
        }
        if self.clear_network_alert_policy_id {
            target.insert("networkAlertPolicyId".to_string(), Value::Null);
        }
        if let Some(ref policy_id) = self.released_from_network_alert_policy_id {
            target.insert(
                "releasedFromNetworkAlertPolicyId".to_string(),
                Value::String(policy_id.clone()),
            );
        }
    }
}

fn same_opt_id(a: Option<&str>, b: Option<&str>) -> bool {
    let norm = |s: Option<&str>| s.map(|v| v.trim().to_ascii_lowercase()).unwrap_or_default();
    norm(a) == norm(b)
}

fn compute_template_provenance_patch(
    stored: &PgRow,
    written_template_id: Option<&str>,
    is_root: bool,
) -> TemplateProvenancePatch {
    let stored_template_id = stored.get("monitorTemplateId").and_then(relation_id::read);
    let stored_created_from = stored
        .get("createdFromMonitorTemplateId")
        .and_then(relation_id::read);
    let stored_policy_id = stored
        .get("networkAlertPolicyId")
        .and_then(relation_id::read);

    if same_opt_id(stored_template_id.as_deref(), written_template_id) {
        return TemplateProvenancePatch::default();
    }

    let mut patch = TemplateProvenancePatch::default();

    if is_root && stored_policy_id.is_some() {
        if let Some(written) = written_template_id {
            if !same_opt_id(stored_created_from.as_deref(), Some(written)) {
                patch.created_from_monitor_template_id = Some(written.to_string());
            }
            return patch;
        }
    }

    if stored_created_from.is_none() {
        if let Some(stored_tid) = stored_template_id {
            patch.created_from_monitor_template_id = Some(stored_tid);
        }
    }

    if let Some(policy_id) = stored_policy_id {
        if !is_root {
            patch.clear_network_alert_policy_id = true;
            patch.released_from_network_alert_policy_id = Some(policy_id);
        }
    }

    patch
}

/// Applies template provenance & `networkDeviceTieSource` in `on_update_permitted`.
pub(super) async fn apply_update_provenance_and_tie_source(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    if is_written(&update_by.data, MONITOR_TEMPLATE_RELATION_KEYS) {
        let written_template_id = relation_id::read_consistent(
            &update_by.data,
            MONITOR_TEMPLATE_RELATION_KEYS,
            "Monitor Template",
        )?;
        let mut select = Map::new();
        for col in [
            "_id",
            "monitorTemplateId",
            "createdFromMonitorTemplateId",
            "networkAlertPolicyId",
        ] {
            select.insert(col.to_string(), Value::Bool(true));
        }
        let monitors = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;

        let is_root = update_by.props.is_root;
        let patches: Vec<(String, TemplateProvenancePatch)> = monitors
            .iter()
            .filter_map(|m| {
                let id = m.get("_id").and_then(relation_id::read)?;
                let patch =
                    compute_template_provenance_patch(m, written_template_id.as_deref(), is_root);
                Some((id, patch))
            })
            .collect();

        if let Some((_, first)) = patches.first() {
            if !patches.iter().all(|(_, p)| p.is_empty()) {
                if patches.iter().all(|(_, p)| p == first) {
                    first.apply_to_map(&mut update_by.server_set_columns);
                } else {
                    for (monitor_id, patch) in &patches {
                        if patch.is_empty() {
                            continue;
                        }
                        let mut row_query = Map::new();
                        row_query.insert("_id".to_string(), Value::String(monitor_id.clone()));
                        let mut row_data = PgRow::new();
                        patch.apply_to_map(&mut row_data);
                        ctx.service
                            .update_by(
                                ctx.table,
                                UpdateBy::new(row_query, row_data, root_no_hooks()),
                            )
                            .await?;
                    }
                }
            }
        }
    }

    if is_written(&update_by.data, NETWORK_DEVICE_KEYS) {
        let source = network_device_tie_source_of_write(&update_by.data, update_by.props.is_root);
        update_by.server_set_columns.insert(
            "networkDeviceTieSource".to_string(),
            Value::String(source.to_string()),
        );
    }

    Ok(())
}

// ============================================================================
// Delete side effects: StatusPageResource cleanup & bound NetworkDevice refresh
// ============================================================================

/// Deletes every `StatusPageResource` referencing `monitor_ids` in chunks of 500
/// (`MonitorService.deleteStatusPageResourcesOfMonitors`).
pub(super) async fn delete_status_page_resources_of_monitors(
    ctx: HookContext<'_>,
    monitor_ids: &[String],
) -> Result<(), DbError> {
    if monitor_ids.is_empty() {
        return Ok(());
    }
    let Some(spr_table) = find_table("StatusPageResource") else {
        return Ok(());
    };
    for chunk in monitor_ids.chunks(MONITORS_CLEANED_UP_PER_DELETE) {
        loop {
            let mut query = Map::new();
            query.insert(
                "monitorId".to_string(),
                json!({ "_type": "Includes", "value": chunk }),
            );
            let mut delete_by = ou_db_pg::DeleteBy::new(query, root_props());
            delete_by.limit = STATUS_PAGE_RESOURCE_DELETE_LIMIT;
            delete_by.skip = 0;
            let deleted = ctx.service.delete_by(spr_table, delete_by).await?;
            if deleted < u64::from(STATUS_PAGE_RESOURCE_DELETE_LIMIT) {
                break;
            }
        }
    }
    Ok(())
}

/// Finds `NetworkDevice` IDs currently bound via `NetworkDevice.monitorId` before monitor delete.
pub(super) async fn find_bound_network_device_ids(
    ctx: HookContext<'_>,
    monitor_ids: &[String],
) -> Vec<String> {
    if monitor_ids.is_empty() {
        return Vec::new();
    }
    let Some(device_table) = find_table("NetworkDevice") else {
        return Vec::new();
    };
    let mut query = Map::new();
    query.insert(
        "monitorId".to_string(),
        json!({ "_type": "Includes", "value": monitor_ids }),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    match ctx
        .service
        .find_by(
            device_table,
            query,
            Some(&select),
            None,
            0,
            STATUS_PAGE_RESOURCE_DELETE_LIMIT,
            &root_props(),
            false,
        )
        .await
    {
        Ok(found) => found
            .rows
            .into_iter()
            .filter_map(|row| row.get("_id").and_then(relation_id::read))
            .collect(),
        Err(err) => {
            tracing::error!(
                error = %err,
                "Error looking up network devices bound to monitors pending deletion"
            );
            Vec::new()
        }
    }
}

/// Refreshes a bound `NetworkDevice`'s stamped `currentMonitorStatusId` & `isReachable` after its
/// monitor is deleted (`NetworkDeviceService.refreshStampedMonitorStatus({ clearWhenNotMonitorBacked: false })`).
pub(super) async fn refresh_bound_network_devices_after_monitor_delete(
    ctx: HookContext<'_>,
    pool: Option<&PgPool>,
    device_ids: &[String],
) {
    let Some(device_table) = find_table("NetworkDevice") else {
        return;
    };
    let Some(monitor_table) = find_table("Monitor") else {
        return;
    };
    let Some(status_table) = find_table("MonitorStatus") else {
        return;
    };

    for device_id in device_ids {
        let mut dev_query = Map::new();
        dev_query.insert("_id".to_string(), Value::String(device_id.clone()));
        let mut dev_select = Map::new();
        for col in [
            "_id",
            "projectId",
            "siteId",
            "monitoringMethod",
            "monitorId",
            "currentMonitorStatusId",
            "isReachable",
        ] {
            dev_select.insert(col.to_string(), Value::Bool(true));
        }
        let Ok(found) = ctx
            .service
            .find_by(
                device_table,
                dev_query,
                Some(&dev_select),
                None,
                0,
                1,
                &root_no_hooks(),
                false,
            )
            .await
        else {
            continue;
        };
        let Some(device) = found.rows.first() else {
            continue;
        };
        let Some(project_id) = device.get("projectId").and_then(relation_id::read) else {
            continue;
        };
        let monitoring_method = extract_str(device.get("monitoringMethod")).unwrap_or_default();
        // `clearWhenNotMonitorBacked: false`: SNMP/Probe devices are untouched.
        if !monitoring_method.eq_ignore_ascii_case("Monitor") {
            continue;
        }

        let mut next_status_id: Option<String> = None;
        let mut next_reachable: Option<bool> = None;

        if let Some(monitor_id) = device.get("monitorId").and_then(relation_id::read) {
            let mut m_query = Map::new();
            m_query.insert("_id".to_string(), Value::String(monitor_id));
            m_query.insert("projectId".to_string(), Value::String(project_id.clone()));
            let mut m_select = Map::new();
            for col in [
                "_id",
                "currentMonitorStatusId",
                "isArchived",
                "disableActiveMonitoring",
                "disableActiveMonitoringBecauseOfManualIncident",
                "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
            ] {
                m_select.insert(col.to_string(), Value::Bool(true));
            }
            if let Ok(m_found) = ctx
                .service
                .find_by(
                    monitor_table,
                    m_query,
                    Some(&m_select),
                    None,
                    0,
                    1,
                    &root_no_hooks(),
                    false,
                )
                .await
            {
                if let Some(monitor) = m_found.rows.first() {
                    let paused = PAUSE_FLAG_COLUMNS
                        .iter()
                        .any(|col| monitor.get(*col) == Some(&Value::Bool(true)));
                    if !paused {
                        if let Some(sid) = monitor
                            .get("currentMonitorStatusId")
                            .and_then(relation_id::read)
                        {
                            let mut s_query = Map::new();
                            s_query.insert("_id".to_string(), Value::String(sid.clone()));
                            let mut s_select = Map::new();
                            s_select.insert("isOfflineState".to_string(), Value::Bool(true));
                            let is_offline = ctx
                                .service
                                .find_by(
                                    status_table,
                                    s_query,
                                    Some(&s_select),
                                    None,
                                    0,
                                    1,
                                    &root_no_hooks(),
                                    false,
                                )
                                .await
                                .ok()
                                .and_then(|r| {
                                    r.rows
                                        .first()
                                        .and_then(|row| row.get("isOfflineState"))
                                        .and_then(Value::as_bool)
                                })
                                .unwrap_or(false);
                            next_status_id = Some(sid);
                            next_reachable = Some(!is_offline);
                        }
                    }
                }
            }
        }

        let current_status_id = device
            .get("currentMonitorStatusId")
            .and_then(relation_id::read);
        let current_reachable = device.get("isReachable").and_then(Value::as_bool);
        if same_opt_id(current_status_id.as_deref(), next_status_id.as_deref())
            && current_reachable == next_reachable
        {
            continue;
        }

        let mut upd_query = Map::new();
        upd_query.insert("_id".to_string(), Value::String(device_id.clone()));
        let mut upd_data = PgRow::new();
        upd_data.insert(
            "currentMonitorStatusId".to_string(),
            next_status_id.map_or(Value::Null, Value::String),
        );
        upd_data.insert(
            "isReachable".to_string(),
            next_reachable.map_or(Value::Null, Value::Bool),
        );
        if let Err(err) = ctx
            .service
            .update_by(
                device_table,
                UpdateBy::new(upd_query, upd_data, root_no_hooks()),
            )
            .await
        {
            tracing::error!(
                device_id = %device_id,
                error = %err,
                "Failed refreshing stamped monitor status on NetworkDevice after Monitor delete"
            );
            continue;
        }

        if let (Some(pool), Some(site_id)) = (
            pool.or_else(|| ctx.service.primary_pool()),
            device.get("siteId").and_then(relation_id::read),
        ) {
            if let Ok(site_uuid) = Uuid::try_parse(&site_id) {
                let _ = sqlx::query(
                    r#"WITH RECURSIVE chain AS (
                           SELECT "_id", "parentSiteId" FROM "NetworkSite"
                           WHERE "_id" = $1 AND "deletedAt" IS NULL
                           UNION ALL
                           SELECT s."_id", s."parentSiteId" FROM "NetworkSite" s
                           JOIN chain c ON s."_id" = c."parentSiteId"
                           WHERE s."deletedAt" IS NULL
                       )
                       UPDATE "NetworkSite" SET "nextRollupDueAt" = now()
                       WHERE "_id" IN (SELECT "_id" FROM chain) AND "nextRollupDueAt" > now()"#,
                )
                .bind(site_uuid)
                .execute(pool)
                .await;
            }
        }
    }
}

// ============================================================================
// Update success side effects: pause lifted, interval reschedule, log pruning
// ============================================================================

/// Returns `true` when `data` sets any of the four monitor pause flags to `false`
/// (`MonitorService.liftsAPause`).
pub(super) fn lifts_a_pause(data: &PgRow) -> bool {
    PAUSE_FLAG_COLUMNS
        .iter()
        .any(|flag| data.get(*flag) == Some(&Value::Bool(false)))
}

async fn mark_probes_pending(
    cache: Option<&dyn HookCache>,
    probe_ids: impl IntoIterator<Item = String>,
) {
    let Some(cache) = cache else {
        return;
    };
    let unique: BTreeSet<String> = probe_ids
        .into_iter()
        .map(|id| id.trim().to_ascii_lowercase())
        .filter(|id| !id.is_empty())
        .collect();
    for probe_id in unique {
        probe_pending_work::mark_pending(cache, &probe_id, probe_pending_work::feature::MONITORS)
            .await;
    }
}

/// Moves every `MonitorProbe` for `monitor_ids` to be due now (`LEAST(COALESCE(nextPingAt, now), now)`)
/// and marks enabled probes pending in Valkey (`MonitorProbeService.makeDueNowForMonitors`).
pub(super) async fn make_due_now_for_monitors(
    pool: Option<&PgPool>,
    cache: Option<&dyn HookCache>,
    monitor_ids: &[Uuid],
) {
    if monitor_ids.is_empty() {
        return;
    }
    let Some(pool) = pool else {
        return;
    };
    let now = Utc::now();
    let rows: Result<Vec<(String,)>, sqlx::Error> = sqlx::query_as(
        r#"WITH "madeDue" AS (
               UPDATE "MonitorProbe"
               SET "nextPingAt" = LEAST(COALESCE("nextPingAt", $2::timestamptz), $2::timestamptz)
               WHERE "monitorId" = ANY($1::uuid[])
                 AND "deletedAt" IS NULL
               RETURNING "probeId", "isEnabled"
           )
           SELECT DISTINCT "probeId"::text AS "probeId"
           FROM "madeDue"
           WHERE "probeId" IS NOT NULL
             AND "isEnabled" = true"#,
    )
    .bind(monitor_ids)
    .bind(now)
    .fetch_all(pool)
    .await;

    match rows {
        Ok(probe_rows) => {
            mark_probes_pending(cache, probe_rows.into_iter().map(|(pid,)| pid)).await;
        }
        Err(err) => {
            tracing::error!(
                error = %err,
                "MonitorHooks: make_due_now_for_monitors failed"
            );
        }
    }
}

/// Reschedules every `MonitorProbe.nextPingAt` for `monitor_id` to the next run of
/// `monitoring_interval` and marks affected probes pending (`MonitorProbeService.updateNextPingAtForMonitor`).
pub(super) async fn update_next_ping_at_for_monitor(
    ctx: HookContext<'_>,
    cache: Option<&dyn HookCache>,
    monitor_id: &str,
    monitoring_interval: Option<&str>,
) {
    let Some(mp_table) = find_table("MonitorProbe") else {
        return;
    };
    let mut query = Map::new();
    query.insert(
        "monitorId".to_string(),
        Value::String(monitor_id.to_string()),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("probeId".to_string(), Value::Bool(true));

    let Ok(found) = ctx
        .service
        .find_by(
            mp_table,
            query,
            Some(&select),
            None,
            0,
            MONITOR_PROBE_LIMIT_PER_PROJECT,
            &root_no_hooks(),
            false,
        )
        .await
    else {
        return;
    };

    let now = Utc::now();
    let fallback = now + ChronoDuration::minutes(1);
    let next_ping = resolve_next_ping_at(monitoring_interval, now, fallback);
    let next_ping_str = next_ping.to_rfc3339();
    let mut probe_ids = Vec::new();

    for row in &found.rows {
        let Some(probe_id) = row.get("probeId").and_then(relation_id::read) else {
            continue;
        };
        probe_ids.push(probe_id);
        let Some(row_id) = row.get("_id").and_then(relation_id::read) else {
            continue;
        };
        let mut upd_q = Map::new();
        upd_q.insert("_id".to_string(), Value::String(row_id));
        let mut upd_d = PgRow::new();
        upd_d.insert(
            "nextPingAt".to_string(),
            Value::String(next_ping_str.clone()),
        );
        let _ = ctx
            .service
            .update_by(mp_table, UpdateBy::new(upd_q, upd_d, root_no_hooks()))
            .await;
    }

    mark_probes_pending(cache, probe_ids).await;
}

/// Reschedules a telemetry monitor's `telemetryMonitorNextMonitorAt` using compare-and-set
/// (`MonitorService.rescheduleTelemetryMonitor`). Leaves `NULL` (due now) untouched.
pub(super) async fn reschedule_telemetry_monitor(
    pool: Option<&PgPool>,
    monitor_id: Uuid,
    monitoring_interval: Option<&str>,
    stored_next_at: Option<DateTime<Utc>>,
) {
    let Some(expected_next_at) = stored_next_at else {
        return;
    };
    let Some(pool) = pool else {
        return;
    };
    let next_run = telemetry_next_run_at(&monitor_id.to_string(), monitoring_interval, Utc::now());
    if let Err(err) = sqlx::query(
        r#"UPDATE "Monitor"
           SET "telemetryMonitorNextMonitorAt" = $2
           WHERE "_id" = $1
             AND "telemetryMonitorNextMonitorAt" = $3
             AND "deletedAt" IS NULL"#,
    )
    .bind(monitor_id)
    .bind(next_run)
    .bind(expected_next_at)
    .execute(pool)
    .await
    {
        tracing::error!(
            monitor_id = %monitor_id,
            error = %err,
            "MonitorHooks: reschedule_telemetry_monitor failed"
        );
    }
}

/// Extracts every step ID from a `monitorSteps` JSON payload (`MonitorService.extractMonitorStepIds`).
pub(super) fn extract_monitor_step_ids(monitor_steps: &Value) -> Vec<String> {
    let Some(obj) = monitor_steps.as_object() else {
        return Vec::new();
    };
    let raw_steps = obj
        .get("value")
        .and_then(Value::as_object)
        .and_then(|v| v.get("monitorStepsInstanceArray"))
        .or_else(|| obj.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array);
    let Some(steps) = raw_steps else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for step in steps {
        let Some(step_obj) = step.as_object() else {
            continue;
        };
        let id = step_obj
            .get("value")
            .and_then(Value::as_object)
            .and_then(|v| v.get("id"))
            .or_else(|| step_obj.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(id) = id {
            ids.push(id.to_string());
        }
    }
    ids
}

/// Prunes keys from `MonitorProbe.lastMonitoringLog` that no longer correspond to any step in
/// `valid_step_ids` and clears `lastCheckTimes` (`MonitorProbeService.pruneStaleLastMonitoringLogEntries`).
pub(super) async fn prune_stale_last_monitoring_log_entries(
    ctx: HookContext<'_>,
    monitor_id: &str,
    valid_step_ids: &[String],
) {
    let Some(mp_table) = find_table("MonitorProbe") else {
        return;
    };
    let valid_set: HashSet<&str> = valid_step_ids.iter().map(String::as_str).collect();
    let mut query = Map::new();
    query.insert(
        "monitorId".to_string(),
        Value::String(monitor_id.to_string()),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("lastMonitoringLog".to_string(), Value::Bool(true));

    let Ok(found) = ctx
        .service
        .find_by(
            mp_table,
            query,
            Some(&select),
            None,
            0,
            MONITOR_PROBE_LIMIT_PER_PROJECT,
            &root_no_hooks(),
            false,
        )
        .await
    else {
        return;
    };

    for row in found.rows {
        let Some(row_id) = row.get("_id").and_then(relation_id::read) else {
            continue;
        };
        let Some(existing_log) = row.get("lastMonitoringLog").and_then(Value::as_object) else {
            continue;
        };
        let mut pruned = Map::new();
        let mut removed_any = false;
        for (k, v) in existing_log {
            if valid_set.contains(k.as_str()) {
                pruned.insert(k.clone(), v.clone());
            } else {
                removed_any = true;
            }
        }
        if !removed_any {
            continue;
        }
        let mut upd_q = Map::new();
        upd_q.insert("_id".to_string(), Value::String(row_id));
        let mut upd_d = PgRow::new();
        upd_d.insert("lastMonitoringLog".to_string(), Value::Object(pruned));
        upd_d.insert("lastCheckTimes".to_string(), Value::Null);
        let _ = ctx
            .service
            .update_by(mp_table, UpdateBy::new(upd_q, upd_d, root_no_hooks()))
            .await;
    }
}
