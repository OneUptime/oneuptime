//! Failed-job redaction, queue diagnostics, and fleet/datastore log readers for support bundles.

use std::sync::{Arc, LazyLock};

use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use ou_cache::{CacheStructures, ValkeyCacheBackend};
use ou_db_ch::ClickHouseClient;
use ou_jobs::{DeadLetter, PgJobQueue};
use ou_runtime::fleet_logs::{this_process, Line, Sender};
use regex_automata::meta::Regex;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::fleet_processes::{fleet_role_of_app_role, machine_hostname};
use crate::AdminState;

use super::*;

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

pub(super) fn previous_stream_id(id: &str) -> Option<String> {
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
    id: String,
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
        id,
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

/// Filter parameters for fleet application diagnostic logs
/// (`GET /api/admin/health/logs`, matching Node `readFleetLogQuery`).
#[derive(Debug, Clone)]
pub(crate) struct FleetLogQuery {
    /// `"warnings"` (default), `"errors"`, or `"all"`.
    pub(crate) level: String,
    /// Validated `FLEET_ROLES` to scan; empty means every role.
    pub(crate) roles: Vec<&'static str>,
    /// Optional exact replica hostname filter.
    pub(crate) replica: Option<String>,
    /// Lookback window in minutes (clamped 1..=1440, default 1440).
    pub(crate) minutes: i64,
    /// Optional case-insensitive search substring (message, stack, reference, replica, role).
    pub(crate) search: Option<String>,
    /// Maximum total entries returned (used for HTTP route).
    pub(crate) limit: Option<usize>,
    /// Per-role cap (used for support bundle).
    pub(crate) limit_per_role: Option<usize>,
}

/// What `GET /api/admin/health/logs` is asked for.
#[derive(Debug, Deserialize)]
pub(crate) struct DiagnosticLogsQuery {
    /// `application` for the lines of OneUptime's processes alone.
    pub(crate) part: Option<String>,
    level: Option<String>,
    /// One role, or several with commas between them.
    role: Option<String>,
    replica: Option<String>,
    minutes: Option<i64>,
    search: Option<String>,
    limit: Option<usize>,
}

impl FleetLogQuery {
    /// Default query used when building support bundles.
    pub(crate) fn support_bundle_default() -> Self {
        Self {
            level: "warnings".to_string(),
            roles: Vec::new(),
            replica: None,
            minutes: 1440,
            search: None,
            limit: None,
            limit_per_role: Some(SUPPORT_BUNDLE_LOG_LINES_PER_ROLE),
        }
    }

    /// What `asked` filters by. What it does not say, or not in a way this server knows, is as if
    /// nobody had asked.
    pub(crate) fn asked_for(asked: &DiagnosticLogsQuery) -> Self {
        let given = |text: &Option<String>| {
            let text = text.as_deref().unwrap_or_default().trim();
            (!text.is_empty()).then(|| text.to_string())
        };
        let level = given(&asked.level).unwrap_or_default().to_lowercase();
        let roles = given(&asked.role).unwrap_or_default().to_lowercase();
        let asks_for = |role: &str| roles.split(',').any(|asked| asked.trim() == role);
        let limit = asked.limit.unwrap_or(FLEET_LOG_MAX_LINES_SHOWN);
        Self {
            level: match level.as_str() {
                "errors" | "all" => level,
                _ => "warnings".to_string(),
            },
            roles: FLEET_ROLES
                .iter()
                .copied()
                .filter(|role| asks_for(role))
                .collect(),
            replica: given(&asked.replica),
            minutes: asked.minutes.unwrap_or(1440).clamp(1, 1440),
            search: given(&asked.search).map(|search| clip_chars(&search, 200)),
            limit: Some(limit.clamp(1, FLEET_LOG_MAX_LINES_SHOWN)),
            limit_per_role: None,
        }
    }

    fn matches_level(&self, level: &str) -> bool {
        match self.level.as_str() {
            "errors" => matches!(level, "ERROR" | "FATAL"),
            "all" => true,
            _ => is_warning_or_error(level),
        }
    }

    fn matches_record(&self, record: &FleetLogRecord) -> bool {
        if !self.matches_level(record.level) {
            return false;
        }
        if let Some(ref replica) = self.replica {
            if record.replica != *replica {
                return false;
            }
        }
        if let Some(ref search) = self.search {
            let needle = search.to_lowercase();
            let haystacks = [
                record.message.as_str(),
                record.stack.as_deref().unwrap_or(""),
                record.reference.as_deref().unwrap_or(""),
                record.replica.as_str(),
                record.role,
            ];
            if !haystacks.iter().any(|h| h.to_lowercase().contains(&needle)) {
                return false;
            }
        }
        true
    }
}

/// The newest lines of a stream `query` asks for, at most `keep`, and whether it has more.
type RoleLines = (Vec<FleetLogRecord>, bool);

async fn read_fleet_role_stream(
    valkey: &ValkeyCacheBackend,
    role: &'static str,
    is_raised: bool,
    since_ms: i64,
    keep: usize,
    query: &FleetLogQuery,
) -> Result<RoleLines, String> {
    let (prefix, id_prefix) = if is_raised {
        (FLEET_LOG_RAISED_STREAM_PREFIX, format!("{role}-raised"))
    } else {
        (FLEET_LOG_STREAM_PREFIX, role.to_string())
    };
    let key = format!("{prefix}:{role}");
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
            let id = format!("{id_prefix}-{id}");
            let Some(record) = parse_fleet_log_entry(role, id, &fields) else {
                continue;
            };
            if !query.matches_record(&record) {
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

/// The lines of every process, read from Valkey, and the processes that run or ran.
async fn read_every_process(
    valkey: &ValkeyCacheBackend,
    roles: &[&'static str],
    (since_ms, now_ms): (i64, i64),
    keep: usize,
    query: &FleetLogQuery,
) -> Result<(Vec<RoleLines>, Vec<Value>), String> {
    // The lines below WARN, which a process sends while its log level is raised.
    let raised = (query.level == "all").then_some(true);
    let streams = roles.iter().flat_map(|role| {
        std::iter::once(false)
            .chain(raised)
            .map(|is_raised| read_fleet_role_stream(valkey, role, is_raised, since_ms, keep, query))
    });
    let lines = futures::future::try_join_all(streams).await?;
    let replicas = read_fleet_replicas(valkey, since_ms, now_ms).await?;
    Ok((lines, replicas))
}

/// The lines this process holds, its own as `own`'s, and the processes they are of.
fn read_this_process(
    held: &[Arc<Line>],
    own: &Sender,
    roles: &[&'static str],
    since_ms: i64,
    keep: usize,
    query: &FleetLogQuery,
) -> (Vec<RoleLines>, Vec<Value>) {
    let mut held: Vec<(usize, &Line, &Sender)> = held
        .iter()
        .enumerate()
        .map(|(index, line)| (index, &**line, line.sent_by.as_ref().unwrap_or(own)))
        .filter(|(_, line, _)| line.at.timestamp_millis() >= since_ms)
        .collect();
    held.sort_by_key(|(index, line, _)| std::cmp::Reverse((line.at, *index)));

    let lines = roles.iter().map(|role| {
        let mut records = held
            .iter()
            .filter(|(_, line, by)| by.role == *role && query.matches_level(line.level))
            .map(|(index, line, by)| FleetLogRecord {
                id: format!("this-process-{index:06}"),
                time: iso(line.at),
                time_ms: line.at.timestamp_millis(),
                level: line.level,
                role: by.role,
                replica: by.replica.clone(),
                reference: line.reference.clone(),
                // Its secrets are removed before it is cut: half a secret is not found.
                message: truncate_fleet_text(
                    &scrub_secrets_from_message(&line.text),
                    FLEET_LOG_MAX_MESSAGE_LENGTH,
                ),
                stack: by.stack.clone(),
            })
            .filter(|record| query.matches_record(record));
        let newest = records.by_ref().take(keep).collect();
        (newest, records.next().is_some())
    });
    let lines = lines.collect();

    let mut processes = vec![own];
    for (_, _, by) in &held {
        if !processes
            .iter()
            .any(|one| (one.role, &one.replica) == (by.role, &by.replica))
        {
            processes.push(by);
        }
    }
    let replicas = processes
        .iter()
        .map(|one| json!({ "role": one.role, "replica": one.replica }))
        .collect();
    (lines, replicas)
}

pub(crate) async fn application_logs_filtered(
    state: &AdminState,
    now: DateTime<Utc>,
    query: &FleetLogQuery,
) -> Value {
    let own = Sender {
        role: fleet_role_of_app_role(&state.health_settings().app_role),
        replica: machine_hostname(),
        stack: None,
    };
    let now_ms = now.timestamp_millis();
    let window_ms = (query.minutes * 60 * 1000).clamp(60_000, FLEET_LOG_KEPT_FOR_MS);
    let since_ms = (now_ms - window_ms).max(0);
    let target_roles: Vec<&'static str> = if query.roles.is_empty() {
        FLEET_ROLES.to_vec()
    } else {
        query.roles.clone()
    };
    let per_role_keep = query
        .limit_per_role
        .or(query.limit)
        .unwrap_or(SUPPORT_BUNDLE_LOG_LINES_PER_ROLE);

    let fleet = match state.cache_backend().and_then(|cache| cache.as_valkey()) {
        Some(valkey) => {
            let window = (since_ms, now_ms);
            let read = read_every_process(valkey, &target_roles, window, per_role_keep, query);
            Some(read.await.map_err(|err| scrub_secrets_from_message(&err)))
        }
        None => None,
    };
    let own_lines = || {
        let held = this_process().lines();
        read_this_process(&held, &own, &target_roles, since_ms, per_role_keep, query)
    };
    let (source, unavailable_reason, note, (streams, replicas)) = match fleet {
        Some(Ok(fleet)) => (
            "fleet",
            None,
            format!(
                "The warnings and errors of every OneUptime process - the app, the workers, ingest, the telemetry writers, the status pages, the global probes and the global Runner - kept in Valkey for {FLEET_LOG_KEPT_FOR_HOURS} hours, newest first. Lines below WARN are kept only while a service's log level is raised. Every line a process printed is in its container's log: kubectl logs or docker compose logs."
            ),
            fleet,
        ),
        Some(Err(reason)) => {
            let note = format!(
                "{reason} These are only the recent lines of the app process that answered ({}), from its memory: use kubectl logs or docker compose logs for the others.",
                own.replica
            );
            ("this-process", Some(reason), note, own_lines())
        }
        None => (
            "this-process",
            None,
            format!(
                "This OneUptime runs without Valkey: these are the warnings and errors {} logged since it started, and those its global probes sent it, newest first. Lines below WARN are kept only while the log level is raised. Every line a process printed is in its container's log: kubectl logs or docker compose logs.",
                own.replica
            ),
            own_lines(),
        ),
    };

    let mut is_truncated = false;
    let mut by_role: Vec<(&'static str, Vec<FleetLogRecord>)> = Vec::new();
    for (role_records, more) in streams {
        is_truncated |= more;
        let Some(role) = role_records.first().map(|record| record.role) else {
            continue;
        };
        // A role's lines and its raised lines share its limit.
        match by_role.iter_mut().find(|(known, _)| *known == role) {
            Some((_, records)) => records.extend(role_records),
            None => by_role.push((role, role_records)),
        }
    }
    let newest_first = |a: &FleetLogRecord, b: &FleetLogRecord| {
        b.time_ms.cmp(&a.time_ms).then_with(|| b.id.cmp(&a.id))
    };
    let mut records: Vec<FleetLogRecord> = Vec::new();
    for (_, mut role_records) in by_role {
        role_records.sort_by(newest_first);
        if let Some(per_role) = query.limit_per_role {
            is_truncated |= role_records.len() > per_role;
            role_records.truncate(per_role);
        }
        records.extend(role_records);
    }
    records.sort_by(newest_first);
    if let Some(total_limit) = query.limit {
        is_truncated |= records.len() > total_limit;
        records.truncate(total_limit);
    }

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
        "source": source,
        "note": note,
        "count": entries.len(),
        "isTruncated": is_truncated,
        "keptForHours": FLEET_LOG_KEPT_FOR_HOURS,
        "answeredBy": { "role": own.role, "replica": own.replica },
        "unavailableReason": unavailable_reason,
        "replicas": replicas,
        "query": {
            "level": query.level,
            "roles": query.roles,
            "replica": query.replica,
            "minutes": query.minutes,
            "search": query.search,
            "limit": query.limit,
            "limitPerRole": query.limit_per_role,
        },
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

    match end_of_file(pool, &log_file, PG_LOG_TAIL_BYTES).await {
        Ok((end, is_cut)) => {
            result["logTail"] = json!(last_log_lines(&end, is_cut));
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
        "SELECT name, code, value AS count, toString(last_error_time, 'UTC') AS last_error_time, substring(last_error_message, 1, 1000) AS last_error_message FROM system.errors WHERE value > 0 ORDER BY last_error_time DESC LIMIT 100",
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
        "SELECT toString(event_time, 'UTC') AS event_time, level, logger_name, substring(message, 1, 1000) AS message FROM system.text_log WHERE level IN ('Fatal','Critical','Error','Warning') ORDER BY event_time DESC LIMIT 200",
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
        "SELECT toString(event_time, 'UTC') AS event_time, query_id, type, exception_code, substring(exception, 1, 1000) AS exception FROM system.query_log WHERE exception != '' ORDER BY event_time DESC LIMIT 50",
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
        "SELECT toString(event_time, 'UTC') AS event_time, signal, thread_id, query_id, arrayStringConcat(trace_full, '\\n') AS trace FROM system.crash_log ORDER BY event_time DESC LIMIT 5",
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
        result["configured"] = json!(false);
        result["note"] = json!(WITHOUT_VALKEY_NOTE);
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

/// The last `bytes` of a file of the database's server, and whether more stands before them.
async fn end_of_file(
    pool: &PgPool,
    path: &str,
    bytes: i64,
) -> Result<(Vec<u8>, bool), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT pg_read_binary_file($1, GREATEST("size" - $2, 0), $2), "size" > $2
           FROM pg_stat_file($1)"#,
    )
    .bind(path)
    .bind(bytes)
    .fetch_one(pool)
    .await
}

/// The last lines in the `end` of PostgreSQL's log, which holds each database's words in its own
/// encoding: what is no UTF-8 is replaced. When the end `is_cut` off, its first line is left out,
/// as what is secret in a line cannot be told without its start.
fn last_log_lines(end: &[u8], is_cut: bool) -> Vec<String> {
    let end = String::from_utf8_lossy(end);
    let whole = if is_cut {
        end.split_once('\n').map_or("", |(_, whole)| whole)
    } else {
        &end
    };
    let scrubbed = scrub_secrets_from_text(whole);
    let mut lines: Vec<String> = scrubbed.lines().map(str::to_string).collect();
    lines.split_off(lines.len().saturating_sub(PG_LOG_TAIL_MAX_LINES))
}

pub(crate) async fn diagnostic_logs_filtered(
    state: &AdminState,
    now: DateTime<Utc>,
    query: &FleetLogQuery,
) -> Value {
    let pool = state.postgres_pool();
    let ch = state.clickhouse_client().map(std::sync::Arc::as_ref);
    let valkey = state.cache_backend().and_then(|c| c.as_valkey());
    let (application, postgres, clickhouse, redis) = tokio::join!(
        application_logs_filtered(state, now, query),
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

pub async fn diagnostic_logs(state: &AdminState, now: DateTime<Utc>) -> Value {
    diagnostic_logs_filtered(state, now, &FleetLogQuery::support_bundle_default()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    /// #20878: PostgreSQL's log was left out of a bundle when what is read of it began within a
    /// letter, or held words in another encoding than UTF-8.
    #[test]
    fn the_end_of_a_log_is_read_in_every_language_from_its_first_whole_line() {
        for (end, is_cut, lines) in [
            (b"".as_slice(), false, vec![]),
            (
                "FEHLER: für\nHINWEIS".as_bytes(),
                false,
                vec!["FEHLER: für", "HINWEIS"],
            ),
            // Cut within the first letter of "über".
            (&"über\r\nzwei\n".as_bytes()[1..], true, vec!["zwei"]),
            (
                b"the rest of a line that is longer than what is read".as_slice(),
                true,
                vec![],
            ),
            (b"the rest of the last line\n".as_slice(), true, vec![]),
            (
                b"FEHLER: f\xFCr\n".as_slice(),
                false,
                vec!["FEHLER: f\u{FFFD}r"],
            ),
        ] {
            let shown = last_log_lines(end, is_cut);
            assert_eq!(shown, lines, "{}", String::from_utf8_lossy(end));
        }

        let statement = b"STATEMENT:  ALTER ROLE app PASSWORD 'x1y2z3'";
        let statement = last_log_lines(statement, false).concat();
        assert!(
            statement.starts_with("STATEMENT:  ALTER ROLE app"),
            "{statement}"
        );
        assert!(!statement.contains("x1y2z3"), "{statement}");

        let many: String = (0..PG_LOG_TAIL_MAX_LINES + 3)
            .map(|line| format!("{line}\n"))
            .collect();
        let shown = last_log_lines(many.as_bytes(), false);
        assert_eq!(shown.len(), PG_LOG_TAIL_MAX_LINES);
        assert_eq!(shown.first().map(String::as_str), Some("3"));
    }

    /// The page showed 200 lines and not 500, and found letters outside ASCII in one case alone.
    #[test]
    fn lines_are_filtered_by_what_was_asked_and_all_the_rest_is_shown() -> TestResult {
        let read = |asked: Value| -> Result<FleetLogQuery, serde_json::Error> {
            Ok(FleetLogQuery::asked_for(&serde_json::from_value(asked)?))
        };
        for (asked, level, roles, minutes, limit) in [
            (json!({}), "warnings", vec![], 1440, 500),
            (
                json!({ "level": " Errors ", "role": "Worker, app,elsewhere", "minutes": 0, "limit": 0 }),
                "errors",
                vec!["app", "worker"],
                1,
                1,
            ),
            (
                json!({ "level": "all", "role": "elsewhere", "minutes": 1441, "limit": 501 }),
                "all",
                vec![],
                1440,
                500,
            ),
            (
                json!({ "level": "loud", "minutes": 15, "limit": 20 }),
                "warnings",
                vec![],
                15,
                20,
            ),
        ] {
            let said = asked.to_string();
            let query = read(asked)?;
            let read = (query.level.as_str(), query.roles, query.minutes);
            assert_eq!(read, (level, roles, minutes), "{said}");
            assert_eq!(query.limit, Some(limit), "{said}");
        }

        let line = FleetLogRecord {
            id: "1-0".to_string(),
            time: "2026-12-27T00:00:00.000Z".to_string(),
            time_ms: 0,
            level: "WARN",
            role: "worker",
            replica: "worker-1".to_string(),
            reference: Some("ref-7f3a".to_string()),
            message: "Überlauf im Puffer".to_string(),
            stack: Some("at Main.rs:7".to_string()),
        };
        for (asked, is_shown) in [
            (json!({ "search": "ÜBERLAUF" }), true),
            (json!({ "search": "main.rs" }), true),
            (json!({ "search": "REF-7F3A" }), true),
            (json!({ "search": "Worker-1", "replica": "worker-1" }), true),
            (json!({ "replica": "worker-2" }), false),
            (json!({ "search": "überlauf!" }), false),
            (json!({ "level": "errors" }), false),
        ] {
            let said = asked.to_string();
            assert_eq!(read(asked)?.matches_record(&line), is_shown, "{said}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_file_of_the_databases_server_is_read_from_its_end() -> TestResult {
        let database = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = database.connect().await?;
        // PostgreSQL keeps its major version there: "18" and the end of the line.
        let whole = end_of_file(&pool, "PG_VERSION", 100).await?;
        let version = String::from_utf8(whole.0.clone())?;
        assert!(version.trim().parse::<u32>().is_ok(), "{version:?}");
        assert!(!whole.1);
        assert_eq!(end_of_file(&pool, "PG_VERSION", 3).await?, whole);
        assert_eq!(
            end_of_file(&pool, "PG_VERSION", 1).await?,
            (b"\n".to_vec(), true)
        );
        // It is no text, which is no fault.
        let (control, _) = end_of_file(&pool, "global/pg_control", 8_192).await?;
        assert!(String::from_utf8(control).is_err());
        assert!(end_of_file(&pool, "no-such-file", 100).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn failure_classification_step_extraction_redaction_and_unconnected_queue_diagnostics() {
        assert_eq!(
            classify_job_failure("Job timeout after 30s", "", None),
            "timeout"
        );
        assert_eq!(
            classify_job_failure("failed", "at runJobWithTimeout", None),
            "timeout"
        );
        assert_eq!(
            classify_job_failure("job stalled more than allowable limit", "", None),
            "stalled"
        );
        assert_eq!(classify_job_failure("lock lost", "", Some(2)), "stalled");
        assert_eq!(classify_job_failure("boom", "", None), "error");

        // last_execution_step prefers non-synthetic log line, falls back to "Last step: ..." in reason
        assert_eq!(
            last_execution_step(
                &[
                    "[2026-01-01T00:00:00Z] Fetching rows".to_string(),
                    "[2026-01-01T00:00:01Z] Failed with error: timeout".to_string(),
                ],
                "timed out"
            ),
            json!("Fetching rows")
        );
        assert_eq!(
            last_execution_step(
                &["[2026-01-01T00:00:01Z] Job Timeout: 30s".to_string()],
                "timed out. Last step: Sending email."
            ),
            json!("Sending email")
        );
        assert_eq!(last_execution_step(&[], "generic failure"), Value::Null);

        let (pat, every, cnt) = repeat_info(&json!({
            "repeat": { "cron": "*/5 * * * *", "every": 60000, "count": 4.9 }
        }));
        assert_eq!(pat, json!("*/5 * * * *"));
        assert_eq!(every, json!(60000));
        assert_eq!(cnt, json!(4));

        let big = cap_serialized_size(json!("x".repeat(2048)), 1024, "Job body");
        assert_eq!(big["_truncated"], json!(true));

        let now = Utc::now();
        let mut logs: Vec<String> = (0..60).map(|i| format!("[t] step {i}")).collect();
        logs.push("x".repeat(MAX_JOB_LOG_LINE_LENGTH + 40));
        let letter = DeadLetter {
            id: 1,
            original_job_id: 42,
            queue: "worker".to_string(),
            payload: json!({
                "jobName": "SendEmail",
                "stalledCounter": 1,
                "data": { "token": "secret-token-value", "projectId": "p1" }
            }),
            attempts: 3,
            last_error: Some("job stalled. Last step: Connect".to_string()),
            stack_trace: vec!["at worker.rs:10".to_string()],
            logs,
            options: Some(json!({
                "delay": 500,
                "priority": 2,
                "timeout": 30000,
                "deduplication": { "id": "dedup-1" },
                "repeat": { "pattern": "0 * * * *" }
            })),
            created_at: Some(now - ChronoDuration::seconds(10)),
            processed_at: Some(now - ChronoDuration::seconds(5)),
            processed_by: Some("worker-1".to_string()),
            failed_at: now,
        };
        let redacted = redact_failed_job(&letter);
        assert_eq!(redacted["failureCategory"], json!("stalled"));
        assert_eq!(redacted["deduplicationId"], json!("dedup-1"));
        assert!(redacted["logs"].as_array().is_some_and(|l| l
            .last()
            .and_then(Value::as_str)
            .is_some_and(|s| s.ends_with("… (truncated)"))));

        // Unconnected queue_diagnostics reports every support queue with error: true.
        let unconn = queue_diagnostics(None).await;
        assert_eq!(
            unconn.as_array().map(Vec::len),
            Some(SUPPORT_QUEUE_NAMES.len())
        );
    }
}
