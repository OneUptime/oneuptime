//! `AuditLogWrite` queue consumer (`QueueName::AuditLogWrite`, job `"AuditLogWrite"`).
//!
//! An audited change queues its entries ([`audit_log_write_job`]) and goes on; a worker stores
//! them in ClickHouse's `AuditLogV2` ([`store_audit_log_entries`]). When ClickHouse refuses the
//! entries or does not answer, `HandlerError::Failed` has the queue try the job again, and keep
//! it once its tries are used up.
//!
//! An audit log export and the scan for security events read the log on from the entry they read
//! last, up to those of a minute ago. So an entry is timed when its insert goes out, whatever its
//! job waited for before, and is stored within half a minute of that or not at all.
//!
//! An entry is stored once, however often its job is tried (#17261). ClickHouse can still carry
//! out an insert whose answer nobody waits for any more, so:
//!
//! - the insert of every try carries the same deduplication token, and ClickHouse takes only
//!   one of them, whichever it gets to first;
//! - a later try first looks which entries are there and stores the others: ClickHouse forgets
//!   a token after an hour, and knows it within one month's partition only.

use crate::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use crate::executors::support::ExecutorDeps;
use crate::queues::QueueName;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::insert_refusals::of_kept_rows;
use ou_db_ch::{
    format_clickhouse_datetime, ChParamType, ClickHouseClient, ClickHouseError, QuerySettings,
    Statement,
};
use ou_jobs::EnqueueJob;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashSet};
use uuid::Uuid;

/// Canonical job name for the `AuditLogWrite` queue consumer.
pub const AUDIT_LOG_WRITE_JOB_NAME: &str = "AuditLogWrite";

/// ClickHouse table holding OneUptime audit logs (`AnalyticsTableName.AuditLog`).
pub const AUDIT_LOG_CLICKHOUSE_TABLE: &str = "AuditLogV2";

const DEFAULT_RETENTION_DAYS: i64 = 365;

/// Entries older than this may have been tried before, even by a job on its first try: a person
/// can queue a job again whose tries are used up, and they are then counted anew.
const FRESH_FOR: ChronoDuration = ChronoDuration::minutes(30);

/// How long ClickHouse may take over an insert of entries, in seconds: half of what those who read
/// the audit log on from their last entry leave to it.
const INSERT_LIMIT_SECONDS: &str = "30";

/// How far two servers' clocks may be apart, when entries stored earlier are looked for.
const CLOCKS_APART: ChronoDuration = ChronoDuration::minutes(5);

/// The job that has a worker store `entries`: rows of the audit log, each with the `_id` its
/// recorder gave it, which every try keeps.
pub fn audit_log_write_job(entries: &[Value]) -> EnqueueJob {
    let mut job = EnqueueJob::new(
        QueueName::AuditLogWrite.as_str(),
        json!({ "jobName": AUDIT_LOG_WRITE_JOB_NAME, "data": { "rows": entries } }),
    );
    job.max_attempts = QueueName::AuditLogWrite.policy().retry.max_attempts;
    job
}

/// Queue consumer writing queued audit log rows to ClickHouse at write time.
#[derive(Debug, Clone)]
pub struct AuditLogWriteConsumer {
    deps: ExecutorDeps,
}

impl AuditLogWriteConsumer {
    /// Creates an [`AuditLogWriteConsumer`] backed by `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl WorkerJobHandler for AuditLogWriteConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let Some(clickhouse) = &self.deps.clickhouse else {
            return Err(HandlerError::Failed(
                "AuditLogWrite: ClickHouse client is not configured".to_string(),
            ));
        };
        of_kept_rows(store_audit_log_entries(
            clickhouse,
            &ctx.payload,
            ctx.attempt,
        ))
        .await
        .map_err(|err| {
            HandlerError::failed_because(
                format!("AuditLogWrite: ClickHouse insert failed: {err}"),
                &err,
            )
        })
    }
}

/// Stores the entries of an [`audit_log_write_job`], timed as they are stored, as the job's try
/// `attempt`: what a worker does with the job, and a recorder whose job the queue did not take.
pub async fn store_audit_log_entries(
    clickhouse: &ClickHouseClient,
    payload: &Value,
    attempt: i32,
) -> Result<(), ClickHouseError> {
    let mut entries = extract_rows(payload);
    let Some(first) = entries.first() else {
        tracing::error!("AuditLogWrite: job has no entries to store; nothing was written.");
        return Ok(());
    };
    // Synchronous, whatever the server's own insert settings say: a job that is done has its
    // entries in ClickHouse, and an asynchronous insert into a distributed table is known by
    // the token of whichever entry was first in its batch. On a cluster each shard has its
    // entries too: none wait on another server's disk for a shard that is away.
    let mut settings = clickhouse
        .insert_settings()
        .synchronous()
        .with_additional("distributed_foreground_insert", "1")
        .with_additional("max_execution_time", INSERT_LIMIT_SECONDS);
    if let Some(id) = text_of(first, "_id") {
        settings = settings.with_additional(
            "insert_deduplication_token",
            format!("audit-log-write-{id}"),
        );
    }

    let now = Utc::now();
    let recorded_at = entries.iter().filter_map(|entry| recorded_at(entry)).min();
    let are_fresh = recorded_at.is_some_and(|at| now - at < FRESH_FOR);
    if attempt > 1 || !are_fresh {
        let stored = stored_entries(clickhouse, &entries, recorded_at).await?;
        entries.retain(|entry| text_of(entry, "_id").is_none_or(|id| !stored.contains(id)));
        if entries.is_empty() {
            return Ok(());
        }
    }

    clickhouse
        .insert_json_each_row_made_in_turn(AUDIT_LOG_CLICKHOUSE_TABLE, &settings, || {
            let now = Utc::now();
            let mut lines = Vec::with_capacity(entries.len() * 256);
            for entry in entries {
                let row = Value::Object(row_stored_at(entry, now));
                lines.extend_from_slice(row.to_string().as_bytes());
                lines.push(b'\n');
            }
            lines
        })
        .await
}

/// The ids of those of `entries` that are in the audit log, the first of which was recorded at
/// `recorded_at`.
async fn stored_entries(
    clickhouse: &ClickHouseClient,
    entries: &[&Map<String, Value>],
    recorded_at: Option<DateTime<Utc>>,
) -> Result<HashSet<String>, ClickHouseError> {
    let texts = |key: &str| -> Vec<String> {
        let texts = entries.iter().filter_map(|entry| text_of(entry, key));
        let texts: BTreeSet<&str> = texts.collect();
        texts.into_iter().map(str::to_string).collect()
    };
    let ids = texts("_id");
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let mut lookup = Statement::from_sql("SELECT _id FROM ");
    lookup.push_bare_identifier(AUDIT_LOG_CLICKHOUSE_TABLE)?;
    lookup.push_sql(" WHERE projectId IN ");
    lookup.push_text_in_list(&texts("projectId"), false);
    lookup.push_sql(" AND _id IN ");
    lookup.push_text_in_list(&ids, false);
    if let Some(recorded_at) = recorded_at {
        lookup.push_sql(" AND createdAt >= ");
        lookup.push_param(
            ChParamType::DateTime,
            format_clickhouse_datetime(recorded_at - CLOCKS_APART),
        );
    }
    let found = clickhouse
        .query_statement_json_values(&lookup, &QuerySettings::default())
        .await?;
    let stored = found.iter().filter_map(|row| row.get("_id")?.as_str());
    Ok(stored.map(str::to_string).collect())
}

/// When `entry` was recorded, which its time-ordered `_id` says.
fn recorded_at(entry: &Map<String, Value>) -> Option<DateTime<Utc>> {
    let id = Uuid::parse_str(text_of(entry, "_id")?).ok()?;
    let (seconds, nanoseconds) = id.get_timestamp()?.to_unix();
    DateTime::from_timestamp(i64::try_from(seconds).ok()?, nanoseconds)
}

/// The row stored for `entry` at `now`.
fn row_stored_at(entry: &Map<String, Value>, now: DateTime<Utc>) -> Map<String, Value> {
    let mut row = entry.clone();
    // Always timed as it is stored (`STORED_AT_COLUMN` in AuditLogWriteQueue.ts).
    row.insert(
        "createdAt".to_string(),
        Value::String(format_clickhouse_datetime(now)),
    );
    if !row.contains_key("_id") {
        row.insert("_id".to_string(), Value::String(Uuid::now_v7().to_string()));
    }
    if !row.contains_key("retentionDate") {
        let retention = now + ChronoDuration::days(DEFAULT_RETENTION_DAYS);
        row.insert(
            "retentionDate".to_string(),
            Value::String(format_clickhouse_datetime(retention)),
        );
    }
    // Kept as text.
    let changes = match row.get("changes") {
        None | Some(Value::Null) => Some("[]".to_string()),
        Some(changes @ (Value::Array(_) | Value::Object(_))) => Some(changes.to_string()),
        Some(_) => None,
    };
    if let Some(changes) = changes {
        row.insert("changes".to_string(), Value::String(changes));
    }
    row
}

fn text_of<'a>(entry: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    entry.get(key).and_then(Value::as_str)
}

fn extract_rows(payload: &Value) -> Vec<&Map<String, Value>> {
    let raw = payload
        .get("rows")
        .or_else(|| payload.get("data").and_then(|d| d.get("rows")));
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter().filter_map(Value::as_object).collect()
}
