//! `Rum:ProcessSessionErasureRequests`, every fifteen minutes: the GDPR /
//! CCPA style erasure of session recordings the Dashboard asks for (Node's
//! job of the name), by session, by end-user key, by date range or by
//! application (`RumSessionErasureRequest`).
//!
//! - A request is claimed (`InProgress`) before any work; one left so for
//!   two hours by a run that died is taken again.
//! - Its subject is resolved to session ids, at most ten thousand a run; one
//!   with more goes back to `Pending` with its counts kept, and the next run
//!   goes on. A first attempt skips the sessions an earlier run tombstoned:
//!   their deletes are in flight. A retry skips nothing.
//! - A person is matched under every key they were stored under: the
//!   request's own, the ones the reference stored beside it makes under each
//!   secret (a rotation of `ENCRYPTION_SECRET` leaves their older sessions
//!   under the previous one's), and the ones the sessions with that
//!   reference carry.
//! - Each batch of a thousand sessions is tombstoned BEFORE anything is
//!   deleted, then: its chunks; the logs, exceptions and spans of the traces
//!   the batch alone took part in; every log, span and exception stamped
//!   with its sessions; its product analytics; its headers, last, since they
//!   are how a retry finds the batch again; and its pins.
//! - Once every recording is erased, what only product analytics still
//!   holds of the subject goes too.
//! - Deletes are `ALTER TABLE ... ON CLUSTER ... DELETE` mutations on the
//!   storage tables: the parts holding the rows are rewritten, so the
//!   recording leaves the disk. They are queued, not waited for.
//! - A failure sends the request back to `Pending` with its attempt
//!   counted; the fifth fails it for good, and the project's owners are told.

use crate::rum::product_analytics_erasure::{
    batch_filters, count_statement, push_match_user_keys, subject_filters, user_session_lookup,
    ErasureRequestType, ProductAnalyticsFilter, SubjectFiltersInput, EVENT_TABLE, SESSION_TABLE,
    USER_TABLE,
};
use crate::rum::tombstone::{
    forget_erasure_user_keys, read_erased_session_ids, read_erasure_user_keys,
    remember_erasure_user_keys, write_erasure_tombstones,
};
use crate::rum::user_keys::build_user_keys;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_blob::BlobStore;
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_db_ch::{
    format_clickhouse_datetime64, to_array_text, ChParamType, ClickHouseClient, QuerySettings,
    SettingValue, Statement,
};
use ou_runtime::job_failures::one_failed;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::delete_session_replay_blobs;
use ou_workers::owed_notices::{Notice as _, ProjectOwnersEmail};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::time::Duration;
use uuid::Uuid;

/// Minimum HTTP request timeout for erasure `ALTER TABLE ... ON CLUSTER ... DELETE`
/// mutations (30-minute floor matching Node's `migrationRequestTimeoutInMs`).
pub const ERASURE_DDL_REQUEST_TIMEOUT_FLOOR: Duration = Duration::from_secs(30 * 60);

/// Default `distributed_ddl_task_timeout` (seconds) when
/// `CLICKHOUSE_DISTRIBUTED_DDL_TASK_TIMEOUT_SECONDS` is unset.
pub const DEFAULT_ERASURE_DDL_TASK_TIMEOUT_SECS: i64 = 180;

/// Extra client-side HTTP slack added above `distributed_ddl_task_timeout`
/// (matching Node's `+ 120s`).
const ERASURE_DDL_TIMEOUT_SLACK_SECS: u64 = 120;

/// The job's name (`SESSION_REPLAY_ERASURE_JOB_NAME`).
pub const PROCESS_SESSION_ERASURE_REQUESTS: &str = "Rum:ProcessSessionErasureRequests";

/// Session ids per delete (`MAX_SESSION_IDS_PER_MUTATION`).
pub const MAX_SESSION_IDS_PER_MUTATION: usize = 1000;

/// Session ids one request erases a run (`MAX_SESSION_IDS_PER_REQUEST_PER_RUN`).
pub const MAX_SESSION_IDS_PER_REQUEST_PER_RUN: usize = 10_000;

/// Trace ids per delete (`MAX_TRACE_IDS_PER_MUTATION`).
pub const MAX_TRACE_IDS_PER_MUTATION: usize = 10_000;

/// URL bytes of trace ids one parameter holds (`MAX_TRACE_ID_BYTES_PER_PARAMETER`).
pub const MAX_TRACE_ID_BYTES_PER_PARAMETER: usize = 100 * 1024;

/// URL bytes of trace ids one delete holds (`MAX_TRACE_ID_BYTES_PER_MUTATION`).
pub const MAX_TRACE_ID_BYTES_PER_MUTATION: usize = 512 * 1024;

/// The trace-id deletes' `max_query_size` (`TRACE_DELETE_MAX_QUERY_SIZE`).
pub const TRACE_DELETE_MAX_QUERY_SIZE: u64 = 1024 * 1024;

/// How far before a trace's first stamped span, or after its last, its
/// other spans may start and it still be the batch's own
/// (`TRACE_OWNERSHIP_SKEW_MINUTES`).
pub const TRACE_OWNERSHIP_SKEW_MINUTES: i64 = 10;

/// Requests a run takes, of each kind (`MAX_REQUESTS_PER_RUN`).
const MAX_REQUESTS_PER_RUN: i64 = 200;

/// A request left `InProgress` longer than this is taken again
/// (`STALE_IN_PROGRESS_RECLAIM_MS`): longer than the job's hour.
pub const STALE_IN_PROGRESS_RECLAIM_MINUTES: i64 = 120;

/// Failed runs a request survives (`MAX_ERASURE_ATTEMPTS`).
pub const MAX_ERASURE_ATTEMPTS: i32 = 5;

/// The references a user erasure reads its subject by, at most
/// (`MAX_ERASURE_SUBJECT_LABELS`).
pub const MAX_ERASURE_SUBJECT_LABELS: usize = 10;

/// The stored keys a user erasure reads, at most (`MAX_ERASURE_SUBJECT_KEYS`).
pub const MAX_ERASURE_SUBJECT_KEYS: usize = 100;

/// What `failureReason` holds (`varchar(500)`, `truncateLongText`).
const FAILURE_REASON_LENGTH: usize = 500;

/// The cluster every OneUptime ClickHouse runs, when `CLICKHOUSE_CLUSTER_NAME`
/// does not name another.
const DEFAULT_CLICKHOUSE_CLUSTER_NAME: &str = "oneuptime";

const REQUEST_COLUMNS: &str = r#""_id", "projectId", "rumApplicationId", "requestType", "targetValue", "startDate", "endDate", "sessionsDeleted", "chunksDeleted", "productAnalyticsRowsDeleted", "attempts""#;

/// One request, as the run reads it (`ERASURE_REQUEST_SELECT`).
#[derive(Debug, Clone, PartialEq)]
pub struct ErasureRequest {
    /// The request.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// The application it is scoped to, if any.
    pub rum_application_id: Option<Uuid>,
    /// Its type as stored.
    pub request_type: String,
    /// What it identifies.
    pub target_value: Option<String>,
    /// A date range's first moment.
    pub start_date: Option<DateTime<Utc>>,
    /// A date range's last moment.
    pub end_date: Option<DateTime<Utc>>,
    /// The sessions earlier runs erased.
    pub sessions_deleted: i64,
    /// The chunk rows earlier runs erased.
    pub chunks_deleted: i64,
    /// The product analytics rows earlier runs erased.
    pub product_analytics_rows_deleted: i64,
    /// The runs of it that failed.
    pub attempts: i32,
    /// True when this request was reclaimed after being left `InProgress` by an
    /// interrupted run, so tombstoned sessions are still deleted (#21758).
    pub reclaimed_from_in_progress: bool,
}

impl ErasureRequest {
    fn from_row(
        row: &sqlx::postgres::PgRow,
        reclaimed_from_in_progress: bool,
    ) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            rum_application_id: row.try_get("rumApplicationId")?,
            request_type: row.try_get("requestType")?,
            target_value: row.try_get("targetValue")?,
            start_date: row.try_get("startDate")?,
            end_date: row.try_get("endDate")?,
            sessions_deleted: i64::from(row.try_get::<i32, _>("sessionsDeleted")?),
            chunks_deleted: i64::from(row.try_get::<i32, _>("chunksDeleted")?),
            product_analytics_rows_deleted: row.try_get("productAnalyticsRowsDeleted")?,
            attempts: row.try_get("attempts")?,
            reclaimed_from_in_progress,
        })
    }

    fn kind(&self) -> Option<ErasureRequestType> {
        ErasureRequestType::parse(&self.request_type)
    }

    fn target(&self) -> String {
        self.target_value
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_string()
    }
}

/// The sessions a run erases (`ResolvedErasureTargets`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedTargets {
    /// Matched, and not tombstoned already.
    pub session_ids: Vec<String>,
    /// The subject may have sessions past this run's cap.
    pub more_may_remain: bool,
    /// Matched sessions an earlier run erased.
    pub already_erased: usize,
    /// A user erasure's keys of the person, the request's own first.
    pub user_keys: Option<Vec<String>>,
}

/// What a run did (`processPendingErasureRequests`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ErasureRunSummary {
    /// Requests it took.
    pub requests: u64,
    /// Requests it completed.
    pub completed: u64,
    /// Requests it sent back with more to erase.
    pub requeued: u64,
    /// Requests that failed this run.
    pub failed: u64,
}

/// `text` held to `max` UTF-16 code units, a character the cut splits in
/// two left out (`truncateToLength`).
fn truncate_to_length(text: &str, max: usize) -> String {
    let mut units = 0;
    for (index, ch) in text.char_indices() {
        units += ch.len_utf16();
        if units > max {
            return text[..index].to_string();
        }
    }
    text.to_string()
}

/// What a trace id costs in the request URL once quoted into an
/// `Array(String)` parameter and URL-encoded (`traceIdUrlBytes`).
pub fn trace_id_url_bytes(trace_id: &str) -> usize {
    if trace_id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        trace_id.len() + 9
    } else {
        6 * trace_id.len() + 9
    }
}

/// Consecutive groups of at most `max_count` ids and `max_bytes` URL bytes
/// (`groupTraceIds`).
fn group_trace_ids(trace_ids: &[String], max_count: usize, max_bytes: usize) -> Vec<Vec<String>> {
    let mut groups: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut current_bytes = 0;
    for trace_id in trace_ids {
        let bytes = trace_id_url_bytes(trace_id);
        if !current.is_empty() && (current.len() >= max_count || current_bytes + bytes > max_bytes)
        {
            groups.push(std::mem::take(&mut current));
            current_bytes = 0;
        }
        current.push(trace_id.clone());
        current_bytes += bytes;
    }
    if !current.is_empty() {
        groups.push(current);
    }
    groups
}

/// One delete's worth of trace ids each (`chunkTraceIds`).
pub fn chunk_trace_ids(trace_ids: &[String]) -> Vec<Vec<String>> {
    group_trace_ids(
        trace_ids,
        MAX_TRACE_IDS_PER_MUTATION,
        MAX_TRACE_ID_BYTES_PER_MUTATION,
    )
}

/// One parameter's worth of trace ids each (`splitTraceIdParameters`).
pub fn split_trace_id_parameters(trace_ids: &[String]) -> Vec<Vec<String>> {
    group_trace_ids(trace_ids, usize::MAX, MAX_TRACE_ID_BYTES_PER_PARAMETER)
}

/// Whether a trace id may be erased by: not empty, and not W3C's all-zero
/// invalid id, which a log with no trace context carries (`isErasableTraceId`).
fn is_erasable_trace_id(trace_id: &str) -> bool {
    !trace_id.is_empty() && !trace_id.bytes().all(|byte| byte == b'0')
}

/// ClickHouse's boolean as JSON carries it (`isOwnedByBatch`): anything
/// else is "not owned".
fn is_owned_by_batch(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Number(number)) => number.as_u64() == Some(1),
        Some(Value::String(text)) => text == "1",
        Some(Value::Bool(owned)) => *owned,
        _ => false,
    }
}

/// Computes `(http_request_timeout, distributed_ddl_task_timeout_setting)` for
/// erasure `ALTER TABLE ... ON CLUSTER ... DELETE` mutations from `env`, matching
/// Node's `migrationRequestTimeoutInMs` (`ClickhouseConfig.ts`).
pub(crate) fn erasure_ddl_timeouts(env: &EnvSource) -> (Duration, Option<u64>) {
    let mut warnings = Vec::new();
    let ddl_secs = env.parse_int(
        "CLICKHOUSE_DISTRIBUTED_DDL_TASK_TIMEOUT_SECONDS",
        DEFAULT_ERASURE_DDL_TASK_TIMEOUT_SECS,
        None,
        None,
        &mut warnings,
    );
    for warning in warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let request_timeout = if ddl_secs > 0 {
        let with_slack = u64::try_from(ddl_secs)
            .unwrap_or(180)
            .saturating_add(ERASURE_DDL_TIMEOUT_SLACK_SECS);
        Duration::from_secs(with_slack).max(ERASURE_DDL_REQUEST_TIMEOUT_FLOOR)
    } else {
        ERASURE_DDL_REQUEST_TIMEOUT_FLOOR
    };
    let setting_secs = u64::try_from(ddl_secs).ok();
    (request_timeout, setting_secs)
}

/// Builds `(primary_read_client, ddl_mutation_client, distributed_ddl_task_timeout)`
/// so erasure discovery reads never hit a lagging ClickHouse read replica and
/// `ALTER TABLE ... DELETE` mutations never time out at the 58-second app ceiling.
pub(crate) fn build_erasure_clickhouse_clients(
    base: &ClickHouseClient,
    env: &EnvSource,
) -> Result<(ClickHouseClient, ClickHouseClient, Option<u64>), String> {
    let primary = base.reading_from_primary();
    let (ddl_timeout, ddl_setting) = erasure_ddl_timeouts(env);
    let ddl = primary
        .with_request_timeout(ddl_timeout)
        .map_err(|error| error.to_string())?;
    Ok((primary, ddl, ddl_setting))
}

/// The cluster whose servers a deletion is asked of, by its name.
pub(crate) fn clickhouse_cluster_name(env: &EnvSource) -> Result<String, String> {
    let cluster = env
        .get_non_empty("CLICKHOUSE_CLUSTER_NAME")
        .unwrap_or_else(|| DEFAULT_CLICKHOUSE_CLUSTER_NAME.to_string());
    if cluster
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        Ok(cluster)
    } else {
        Err(format!(
            "CLICKHOUSE_CLUSTER_NAME must be letters, digits, '_', '-' and '.', not {cluster:?}"
        ))
    }
}

/// The erasure's stores.
#[derive(Clone, Copy)]
struct ErasureStore<'a> {
    pool: &'a PgPool,
    clickhouse: &'a ClickHouseClient,
    ddl_clickhouse: &'a ClickHouseClient,
    ddl_task_timeout_secs: Option<u64>,
    cache: &'a dyn CacheBackend,
    blob_store: Option<&'a BlobStore>,
    env: &'a EnvSource,
    cluster: &'a str,
}

impl ErasureStore<'_> {
    fn database(&self) -> &str {
        self.clickhouse.database()
    }

    /// `SELECT ... FROM <database>.<table>`.
    fn select_from(&self, select: &str, table: &str) -> Statement {
        let mut statement = Statement::from_sql(select);
        statement.push_sql(" FROM ");
        statement.push_identifier(self.database());
        statement.push_sql(".");
        statement.push_identifier(table);
        statement
    }

    /// `ALTER TABLE <database>.<table>Local ON CLUSTER '<cluster>' DELETE WHERE `.
    fn delete_from(&self, table: &str) -> Statement {
        let mut statement = Statement::from_sql("ALTER TABLE ");
        statement.push_identifier(self.database());
        statement.push_sql(".");
        statement.push_identifier(&format!("{table}Local"));
        statement.push_sql(&format!(" ON CLUSTER '{}' DELETE WHERE ", self.cluster));
        statement
    }

    async fn rows(&self, statement: &Statement) -> Result<Vec<Value>, String> {
        self.clickhouse
            .query_statement_json_values(statement, &QuerySettings::default())
            .await
            .map_err(|error| error.to_string())
    }

    /// The texts of `column` the read answers.
    async fn texts(&self, statement: &Statement, column: &str) -> Result<Vec<String>, String> {
        Ok(self
            .rows(statement)
            .await?
            .iter()
            .filter_map(|row| row.get(column).and_then(Value::as_str))
            .filter(|text| !text.is_empty())
            .map(str::to_string)
            .collect())
    }

    async fn number(&self, statement: &Statement, column: &str) -> Result<u64, String> {
        Ok(self
            .rows(statement)
            .await?
            .first()
            .and_then(|row| row.get(column))
            .and_then(|value| match value {
                Value::Number(number) => number.as_f64(),
                Value::String(text) => text.parse::<f64>().ok(),
                _ => None,
            })
            .filter(|count| count.is_finite() && *count > 0.0)
            .map_or(0, |count| count as u64))
    }

    /// Queues a mutation on the DDL client with an extended HTTP request timeout
    /// and `distributed_ddl_task_timeout`: it returns once ClickHouse accepted it.
    async fn submit(&self, statement: &Statement, settings: &QuerySettings) -> Result<(), String> {
        let mut effective = settings.clone();
        if let Some(ddl_secs) = self.ddl_task_timeout_secs {
            effective = effective
                .with_additional("distributed_ddl_task_timeout", SettingValue::Int(ddl_secs));
        }
        self.ddl_clickhouse
            .execute_statement(statement, &effective)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// The person's keys, the request's own first (`resolveErasureUserKeys`).
    async fn resolve_erasure_user_keys(
        &self,
        project_id: Uuid,
        request_id: Option<Uuid>,
        request_key: &str,
    ) -> Result<Vec<String>, String> {
        let request_key = request_key.trim();
        // Refused, not looked up: an empty key is every session nobody signed in to.
        if request_key.is_empty() {
            return Err("ByIdentifiedUserKey erasure request has no user key".to_string());
        }
        let mut keys: Vec<String> = vec![request_key.to_string()];
        let add = |keys: &mut Vec<String>, key: String| {
            if !keys.contains(&key) {
                keys.push(key);
            }
        };
        if let Some(request_id) = request_id {
            for key in read_erasure_user_keys(self.cache, &request_id.to_string()).await? {
                add(&mut keys, key);
            }
        }

        let mut labels_read = self.select_from(
            "SELECT DISTINCT identifiedUserLabel AS subjectLabel",
            "RumSessionV1",
        );
        labels_read.push_sql(" WHERE projectId = ");
        labels_read.push_param(ChParamType::String, project_id.to_string());
        labels_read.push_sql(" AND identifiedUserLabel != '' AND identifiedUserKey");
        push_match_user_keys(&mut labels_read, &keys);
        labels_read.push_sql(&format!(" LIMIT {MAX_ERASURE_SUBJECT_LABELS}"));
        let labels = self.texts(&labels_read, "subjectLabel").await?;

        for label in &labels {
            for key in build_user_keys(self.env, &project_id.to_string(), label) {
                add(&mut keys, key);
            }
        }
        if !labels.is_empty() {
            let mut stored_read = self.select_from(
                "SELECT DISTINCT identifiedUserKey AS subjectKey",
                "RumSessionV1",
            );
            stored_read.push_sql(" WHERE projectId = ");
            stored_read.push_param(ChParamType::String, project_id.to_string());
            // The references are the person's: kept out of ClickHouse's records.
            stored_read.push_sql(" AND identifiedUserKey != '' AND identifiedUserLabel IN ");
            stored_read.push_hex_set_param(&labels);
            stored_read.push_sql(&format!(" LIMIT {MAX_ERASURE_SUBJECT_KEYS}"));
            for key in self.texts(&stored_read, "subjectKey").await? {
                add(&mut keys, key);
            }
        }

        if let Some(request_id) = request_id.filter(|_| keys.len() > 1) {
            remember_erasure_user_keys(self.cache, &request_id.to_string(), &keys).await?;
        }
        Ok(keys)
    }

    /// The sessions a run erases (`resolveTargetSessionIds`).
    async fn resolve_target_session_ids(
        &self,
        request: &ErasureRequest,
    ) -> Result<ResolvedTargets, String> {
        let target = request.target();
        // A reclaimed `InProgress` request may already have written tombstones before the
        // previous process stopped, so treat it as a retry to ensure its rows are deleted (#21758).
        let is_retry = request.attempts > 0 || request.reclaimed_from_in_progress;
        let erased: HashSet<String> = if is_retry {
            HashSet::new()
        } else {
            read_erased_session_ids(self.cache, &request.project_id.to_string()).await?
        };

        let kind = request.kind();
        if kind == Some(ErasureRequestType::BySessionId) {
            // An id list is never looked up: a header may have gone by its
            // retention while the chunks or the logs live on.
            let mut explicit: Vec<String> = Vec::new();
            for id in target.split(',').map(str::trim).filter(|id| !id.is_empty()) {
                if !explicit.iter().any(|kept| kept == id) {
                    explicit.push(id.to_string());
                }
            }
            let remaining: Vec<String> = explicit
                .iter()
                .filter(|id| !erased.contains(*id))
                .cloned()
                .collect();
            return Ok(ResolvedTargets {
                already_erased: explicit.len() - remaining.len(),
                more_may_remain: remaining.len() > MAX_SESSION_IDS_PER_REQUEST_PER_RUN,
                session_ids: remaining
                    .into_iter()
                    .take(MAX_SESSION_IDS_PER_REQUEST_PER_RUN)
                    .collect(),
                user_keys: None,
            });
        }

        let user_keys = if kind == Some(ErasureRequestType::ByIdentifiedUserKey) {
            Some(
                self.resolve_erasure_user_keys(request.project_id, Some(request.id), &target)
                    .await?,
            )
        } else {
            None
        };

        let mut read = self.select_from("SELECT DISTINCT sessionId AS sessionId", "RumSessionV1");
        read.push_sql(" WHERE projectId = ");
        read.push_param(ChParamType::String, request.project_id.to_string());
        let application_scope = |read: &mut Statement| {
            if let Some(application) = request.rum_application_id {
                read.push_sql(" AND rumApplicationId = ");
                read.push_param(ChParamType::String, application.to_string());
            }
        };
        match kind {
            Some(ErasureRequestType::ByIdentifiedUserKey) => {
                read.push_sql(" AND identifiedUserKey");
                push_match_user_keys(&mut read, user_keys.as_deref().unwrap_or_default());
                application_scope(&mut read);
            }
            Some(ErasureRequestType::ByRumApplication) => {
                // The id the request carries: the relation is nulled when the
                // application is deleted, which is when this has to know it.
                let application = Some(target.clone())
                    .filter(|target| !target.is_empty())
                    .or_else(|| request.rum_application_id.map(|id| id.to_string()))
                    .ok_or_else(|| {
                        "ByRumApplication erasure request carries no application id".to_string()
                    })?;
                read.push_sql(" AND rumApplicationId = ");
                read.push_param(ChParamType::String, application);
            }
            Some(ErasureRequestType::ByDateRange) => {
                let (Some(start), Some(end)) = (request.start_date, request.end_date) else {
                    return Err("ByDateRange erasure request has no start or end date".to_string());
                };
                read.push_sql(" AND startTime >= ");
                read.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
                read.push_sql(" AND startTime <= ");
                read.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
                application_scope(&mut read);
            }
            _ => {
                return Err(format!(
                    "Unsupported erasure request type \"{}\"",
                    request.request_type
                ))
            }
        }
        read.push_sql(&format!(" LIMIT {MAX_SESSION_IDS_PER_REQUEST_PER_RUN}"));
        let matched = self.texts(&read, "sessionId").await?;
        let session_ids: Vec<String> = matched
            .iter()
            .filter(|id| !erased.contains(*id))
            .cloned()
            .collect();
        Ok(ResolvedTargets {
            // A full page means the lookup was cut off: the subject may have more.
            more_may_remain: matched.len() >= MAX_SESSION_IDS_PER_REQUEST_PER_RUN,
            already_erased: matched.len() - session_ids.len(),
            session_ids,
            user_keys,
        })
    }

    /// Every trace the batch's stamped spans belong to that belongs to the
    /// batch ALONE: every stamped span of it carries one of the batch's
    /// sessions, and none of its spans started well before the first of
    /// them or well after the last (`readErasedSessionTraceIds`). Read whole
    /// before any delete: the deletes on spans remove what it is read from.
    async fn erased_session_trace_ids(
        &self,
        project_id: Uuid,
        session_ids: &[String],
    ) -> Result<Vec<String>, String> {
        let batch = to_array_text(session_ids);
        let mut statement =
            Statement::from_sql("SELECT traceId, countIf(sessionId != '' AND sessionId NOT IN ");
        statement.push_param(ChParamType::ArrayString, batch.clone());
        statement.push_sql(&format!(
            ") = 0 AND countIf(sessionId != '') > 0 AND min(startTime) >= minIf(startTime, sessionId != '') - INTERVAL {TRACE_OWNERSHIP_SKEW_MINUTES} MINUTE AND max(startTime) <= maxIf(startTime, sessionId != '') + INTERVAL {TRACE_OWNERSHIP_SKEW_MINUTES} MINUTE AS ownedByBatch FROM "
        ));
        statement.push_identifier(self.database());
        statement.push_sql(".SpanItemV3 WHERE projectId = ");
        statement.push_param(ChParamType::String, project_id.to_string());
        statement
            .push_sql(" AND traceId != '' AND traceId GLOBAL IN (SELECT DISTINCT traceId FROM ");
        statement.push_identifier(self.database());
        statement.push_sql(".SpanItemV3 WHERE projectId = ");
        statement.push_param(ChParamType::String, project_id.to_string());
        statement.push_sql(" AND sessionId IN ");
        statement.push_param(ChParamType::ArrayString, batch);
        statement.push_sql(" AND traceId != '') GROUP BY traceId ORDER BY traceId");

        let mut trace_ids: Vec<String> = Vec::new();
        let mut candidates = 0;
        let mut skipped = 0;
        for row in self.rows(&statement).await? {
            let Some(trace_id) = row
                .get("traceId")
                .and_then(Value::as_str)
                .filter(|id| is_erasable_trace_id(id))
            else {
                continue;
            };
            candidates += 1;
            if is_owned_by_batch(row.get("ownedByBatch")) {
                if !trace_ids.iter().any(|kept| kept == trace_id) {
                    trace_ids.push(trace_id.to_string());
                }
            } else {
                skipped += 1;
            }
        }
        if skipped > 0 {
            tracing::info!(
                "{PROCESS_SESSION_ERASURE_REQUESTS}: {skipped} of {candidates} trace(s) stamped with erased sessions in project {project_id} are shared with other sessions, or have spans that started more than {TRACE_OWNERSHIP_SKEW_MINUTES} minutes before or after theirs; they are not erased by trace id, only their spans stamped with the erased ids are"
            );
        }
        Ok(trace_ids)
    }

    /// The batch's sessions' rows of `table` (`buildSessionDeleteStatement`).
    async fn erase_session_rows(
        &self,
        table: &str,
        project_id: Uuid,
        session_ids: &[String],
    ) -> Result<(), String> {
        let mut statement = self.delete_from(table);
        statement.push_sql("projectId = ");
        statement.push_param(ChParamType::String, project_id.to_string());
        statement.push_sql(" AND sessionId IN ");
        statement.push_param(ChParamType::ArrayString, to_array_text(session_ids));
        self.submit(&statement, &QuerySettings::default()).await
    }

    /// Every log, exception and span of the traces, spans last: they are
    /// where a retry finds the ids again (`eraseTraceRows`).
    async fn erase_trace_rows(&self, project_id: Uuid, trace_ids: &[String]) -> Result<(), String> {
        let settings = QuerySettings::default().with_additional(
            "max_query_size",
            SettingValue::Int(TRACE_DELETE_MAX_QUERY_SIZE),
        );
        for chunk in chunk_trace_ids(trace_ids) {
            for table in ["LogItemV3", "ExceptionItemV3", "SpanItemV3"] {
                let mut statement = self.delete_from(table);
                statement.push_sql("projectId = ");
                statement.push_param(ChParamType::String, project_id.to_string());
                statement.push_sql(" AND (");
                let parameters = split_trace_id_parameters(&chunk);
                if parameters.is_empty() {
                    statement.push_sql("0");
                }
                for (index, ids) in parameters.iter().enumerate() {
                    if index > 0 {
                        statement.push_sql(" OR ");
                    }
                    statement.push_sql("traceId IN ");
                    statement.push_param(ChParamType::ArrayString, to_array_text(ids));
                }
                statement.push_sql(")");
                self.submit(&statement, &settings).await?;
            }
        }
        Ok(())
    }

    /// Counts every filter, then deletes each; the rows counted
    /// (`eraseProductAnalyticsFilters`).
    async fn erase_product_analytics_filters(
        &self,
        count_filters: &[ProductAnalyticsFilter],
        delete_filters: &[ProductAnalyticsFilter],
    ) -> Result<u64, String> {
        let mut rows = 0;
        for filter in count_filters {
            rows += self
                .number(&count_statement(self.database(), filter), "paRows")
                .await?;
        }
        for filter in delete_filters {
            let mut statement = self.delete_from(filter.table);
            statement.append(&filter.filter);
            self.submit(&statement, &QuerySettings::default()).await?;
        }
        Ok(rows)
    }

    /// Erases one batch of sessions (`eraseSessionBatch`): how many chunk
    /// rows and product analytics rows went.
    async fn erase_session_batch(
        &self,
        project_id: Uuid,
        session_ids: &[String],
        request: &ErasureRequest,
    ) -> Result<(u64, u64), String> {
        write_erasure_tombstones(self.cache, &project_id.to_string(), session_ids).await?;

        let mut count = self.select_from("SELECT count() AS chunkCount", "RumSessionChunkV1");
        count.push_sql(" WHERE projectId = ");
        count.push_param(ChParamType::String, project_id.to_string());
        count.push_sql(" AND sessionId IN ");
        count.push_param(ChParamType::ArrayString, to_array_text(session_ids));
        let chunks_deleted = self.number(&count, "chunkCount").await?;

        let trace_ids = self
            .erased_session_trace_ids(project_id, session_ids)
            .await?;

        // Chunks first, the header LAST: three of the four request types
        // find a session through it.
        self.erase_session_rows("RumSessionChunkV1", project_id, session_ids)
            .await?;
        // Delete any offloaded `session-replay/{projectId}/{sessionId}/...` blobs
        // BEFORE deleting `RumSessionV1` headers so a transient object-store failure
        // fails closed and retries the exact same session batch (#16364).
        if let Some(blob_store) = self.blob_store {
            let blobs_deleted =
                delete_session_replay_blobs(blob_store, &project_id.to_string(), session_ids)
                    .await?;
            if blobs_deleted > 0 {
                tracing::info!(
                    "{PROCESS_SESSION_ERASURE_REQUESTS}: deleted {blobs_deleted} offloaded session replay blob(s) in project {project_id}"
                );
            }
        }
        if !trace_ids.is_empty() {
            tracing::info!(
                "{PROCESS_SESSION_ERASURE_REQUESTS}: erasing the logs, exceptions and spans of {} trace(s) that belong to erased sessions alone in project {project_id}",
                trace_ids.len()
            );
            self.erase_trace_rows(project_id, &trace_ids).await?;
        }
        // The correlated telemetry: an erasure that stops at the video is not one.
        for table in ["LogItemV3", "SpanItemV3", "ExceptionItemV3"] {
            self.erase_session_rows(table, project_id, session_ids)
                .await?;
        }
        let analytics = batch_filters(
            project_id,
            request.kind().unwrap_or(ErasureRequestType::BySessionId),
            session_ids,
            request.start_date,
            request.end_date,
        )?;
        let product_analytics_rows_deleted = self
            .erase_product_analytics_filters(&analytics, &analytics)
            .await?;
        self.erase_session_rows("RumSessionV1", project_id, session_ids)
            .await?;

        // Last, once every mutation is queued: the pin is the Dashboard's
        // "Pinned" badge, and must not outlive the recording.
        let pins_removed = sqlx::query(
            r#"DELETE FROM "RumSessionPin" WHERE "projectId" = $1 AND "sessionId" = ANY($2)"#,
        )
        .bind(project_id)
        .bind(session_ids)
        .execute(self.pool)
        .await
        .map_err(|error| error.to_string())?
        .rows_affected();
        if pins_removed > 0 {
            tracing::info!(
                "{PROCESS_SESSION_ERASURE_REQUESTS}: removed {pins_removed} pin(s) for erased sessions in project {project_id}"
            );
        }
        Ok((chunks_deleted, product_analytics_rows_deleted))
    }

    /// What only product analytics still holds of the request's subject
    /// (`eraseProductAnalyticsSubject`): rows counted, and whether a user's
    /// sessions filled the lookup, so more may remain.
    async fn erase_product_analytics_subject(
        &self,
        request: &ErasureRequest,
        erased_this_run: &[String],
        user_keys: Option<&[String]>,
    ) -> Result<(u64, bool), String> {
        let Some(kind) = request.kind() else {
            return Err("Erasure request has no request type".to_string());
        };
        if kind == ErasureRequestType::BySessionId {
            return Ok((0, false));
        }
        let target = request.target_value.as_deref().unwrap_or_default();
        let mut user_session_ids: Option<Vec<String>> = None;
        let mut other_user_keys: Vec<String> = Vec::new();
        let mut lookup_filled = false;

        if kind == ErasureRequestType::ByIdentifiedUserKey {
            let keys: Vec<String> = match user_keys.filter(|keys| !keys.is_empty()) {
                Some(keys) => keys.to_vec(),
                None => {
                    self.resolve_erasure_user_keys(request.project_id, Some(request.id), target)
                        .await?
                }
            };
            other_user_keys = keys
                .into_iter()
                .filter(|key| key.as_str() != target.trim())
                .collect();
            let mut found: Vec<String> = Vec::new();
            for table in [SESSION_TABLE, EVENT_TABLE] {
                let lookup = user_session_lookup(
                    self.database(),
                    request.project_id,
                    target,
                    &other_user_keys,
                    request.rum_application_id,
                    MAX_SESSION_IDS_PER_REQUEST_PER_RUN,
                    table,
                )?;
                let ids = self.texts(&lookup, "paSessionId").await?;
                lookup_filled |= ids.len() >= MAX_SESSION_IDS_PER_REQUEST_PER_RUN;
                for id in ids {
                    if !found.contains(&id) {
                        found.push(id);
                    }
                }
            }
            user_session_ids = Some(found);
        }

        let delete_filters = subject_filters(&SubjectFiltersInput {
            project_id: request.project_id,
            request_type: kind,
            rum_application_id: request.rum_application_id,
            target_value: target,
            other_user_keys: &other_user_keys,
            start_date: request.start_date,
            end_date: request.end_date,
            session_ids: user_session_ids.as_deref().unwrap_or_default(),
            is_final_pass: !lookup_filled,
        })?;

        let mut count_filters = delete_filters.clone();
        if let Some(sessions) = &user_session_ids {
            // Already erased, and counted, by whoever tombstoned them. On retries and
            // reclaimed `InProgress` runs, recount & delete tombstoned sessions so an
            // interruption between tombstoning and deleting never leaves rows behind (#21758).
            let already: HashSet<String> =
                if request.attempts > 0 || request.reclaimed_from_in_progress {
                    erased_this_run.iter().cloned().collect()
                } else {
                    read_erased_session_ids(self.cache, &request.project_id.to_string()).await?
                };
            let uncounted: Vec<String> = sessions
                .iter()
                .filter(|id| !already.contains(*id))
                .cloned()
                .collect();
            count_filters = crate::rum::product_analytics_erasure::session_id_filters(
                request.project_id,
                request.rum_application_id,
                &uncounted,
                &[SESSION_TABLE, EVENT_TABLE],
                None,
            );
            count_filters.extend(
                delete_filters
                    .iter()
                    .filter(|filter| filter.table == USER_TABLE)
                    .cloned(),
            );
            // Tombstoned before anything is deleted, as a batch's sessions are.
            write_erasure_tombstones(self.cache, &request.project_id.to_string(), sessions).await?;
        }

        let rows = self
            .erase_product_analytics_filters(&count_filters, &delete_filters)
            .await?;
        if !delete_filters.is_empty() {
            tracing::info!(
                "{PROCESS_SESSION_ERASURE_REQUESTS}: submitted {} product analytics delete(s), removing {rows} row(s), for request {}",
                delete_filters.len(),
                request.id
            );
        }
        Ok((rows, lookup_filled))
    }

    /// Runs one request to its end, or back to `Pending` (`processErasureRequest`).
    async fn process_erasure_request(
        &self,
        request: &ErasureRequest,
    ) -> Result<RequestOutcome, sqlx::Error> {
        // Claimed before any work: a re-run must not submit the subject's
        // mutations twice.
        sqlx::query(
            r#"UPDATE "RumSessionErasureRequest" SET "status" = 'InProgress', "updatedAt" = now() WHERE "_id" = $1"#,
        )
        .bind(request.id)
        .execute(self.pool)
        .await?;

        match self.erase_request(request).await {
            Ok((sessions, chunks, analytics, more)) => {
                let sessions_deleted = request.sessions_deleted + sessions;
                let chunks_deleted = request.chunks_deleted + chunks;
                let analytics_deleted = request.product_analytics_rows_deleted + analytics;
                if more {
                    sqlx::query(
                        r#"UPDATE "RumSessionErasureRequest" SET "status" = 'Pending', "sessionsDeleted" = $2, "chunksDeleted" = $3, "productAnalyticsRowsDeleted" = $4, "updatedAt" = now() WHERE "_id" = $1"#,
                    )
                    .bind(request.id)
                    .bind(clamp_i32(sessions_deleted))
                    .bind(clamp_i32(chunks_deleted))
                    .bind(analytics_deleted)
                    .execute(self.pool)
                    .await?;
                    tracing::info!(
                        "{PROCESS_SESSION_ERASURE_REQUESTS}: erased {sessions} session(s), {chunks} chunk row(s) and {analytics} product analytics row(s) for request {}; more remains, requeued for the next run",
                        request.id
                    );
                    return Ok(RequestOutcome::Requeued);
                }
                sqlx::query(
                    r#"UPDATE "RumSessionErasureRequest" SET "status" = 'Completed', "completedAt" = now(), "sessionsDeleted" = $2, "chunksDeleted" = $3, "productAnalyticsRowsDeleted" = $4, "updatedAt" = now() WHERE "_id" = $1"#,
                )
                .bind(request.id)
                .bind(clamp_i32(sessions_deleted))
                .bind(clamp_i32(chunks_deleted))
                .bind(analytics_deleted)
                .execute(self.pool)
                .await?;
                if request.kind() == Some(ErasureRequestType::ByIdentifiedUserKey) {
                    forget_erasure_user_keys(self.cache, &request.id.to_string()).await;
                }
                tracing::info!(
                    "{PROCESS_SESSION_ERASURE_REQUESTS}: erased {sessions} session(s), {chunks} chunk row(s) and {analytics} product analytics row(s) for request {}",
                    request.id
                );
                Ok(RequestOutcome::Completed)
            }
            Err(error) => {
                let failure_reason = truncate_to_length(&error, FAILURE_REASON_LENGTH);
                let attempts = request.attempts + 1;
                tracing::error!(
                    "{PROCESS_SESSION_ERASURE_REQUESTS}: erasure request {} failed (attempt {attempts} of {MAX_ERASURE_ATTEMPTS}): {error}",
                    request.id
                );
                one_failed("erasure requests", &error);
                if attempts < MAX_ERASURE_ATTEMPTS {
                    sqlx::query(
                        r#"UPDATE "RumSessionErasureRequest" SET "status" = 'Pending', "attempts" = $2, "failureReason" = $3, "updatedAt" = now() WHERE "_id" = $1"#,
                    )
                    .bind(request.id)
                    .bind(attempts)
                    .bind(&failure_reason)
                    .execute(self.pool)
                    .await?;
                    return Ok(RequestOutcome::Failed);
                }
                self.record_final_failure(request, attempts, &failure_reason)
                    .await?;
                if request.kind() == Some(ErasureRequestType::ByIdentifiedUserKey) {
                    forget_erasure_user_keys(self.cache, &request.id.to_string()).await;
                }
                Ok(RequestOutcome::Failed)
            }
        }
    }

    /// The request failed for good. A right-to-erasure request that cannot be
    /// done is a legal problem, which must reach a person: what its project's
    /// owners are owed is written with it (Node's
    /// `ProjectService.sendEmailToProjectOwners`).
    async fn record_final_failure(
        &self,
        request: &ErasureRequest,
        attempts: i32,
        failure_reason: &str,
    ) -> Result<(), sqlx::Error> {
        let email = ProjectOwnersEmail {
            project_id: request.project_id,
            subject: "A session replay erasure request could not be completed".to_string(),
            html: format!(
                "A session replay erasure request (id {}) failed {MAX_ERASURE_ATTEMPTS} times and has been marked as failed. Last error: {failure_reason}. Parts of the requested erasure may be incomplete. Please review it under RUM > Session Replay, or re-create the request to retry — erasure requests carry a compliance deadline.",
                request.id
            ),
        };
        let mut transaction = self.pool.begin().await?;
        sqlx::query(
            r#"UPDATE "RumSessionErasureRequest" SET "status" = 'Failed', "attempts" = $2, "failureReason" = $3, "completedAt" = now(), "updatedAt" = now() WHERE "_id" = $1"#,
        )
        .bind(request.id)
        .bind(attempts)
        .bind(failure_reason)
        .execute(&mut *transaction)
        .await?;
        let owed = email.owed(format!("session-replay-erasure:{}", request.id));
        owed.write_on(&mut transaction).await?;
        transaction.commit().await
    }

    /// The work of one request: the sessions, chunk rows and product
    /// analytics rows it erased, and whether more remains.
    async fn erase_request(
        &self,
        request: &ErasureRequest,
    ) -> Result<(i64, i64, i64, bool), String> {
        let targets = self.resolve_target_session_ids(request).await?;
        if targets.already_erased > 0 {
            tracing::info!(
                "{PROCESS_SESSION_ERASURE_REQUESTS}: request {} matched {} session(s) an earlier run already erased; their mutations are still in flight and were not re-submitted",
                request.id,
                targets.already_erased
            );
        }
        let mut chunks = 0u64;
        let mut analytics = 0u64;
        // One after another: one erasure at a time is the throttle.
        for batch in targets.session_ids.chunks(MAX_SESSION_IDS_PER_MUTATION) {
            let (batch_chunks, batch_analytics) = self
                .erase_session_batch(request.project_id, batch, request)
                .await?;
            chunks += batch_chunks;
            analytics += batch_analytics;
        }
        let mut more = targets.more_may_remain;
        if !targets.more_may_remain {
            let (rows, filled) = self
                .erase_product_analytics_subject(
                    request,
                    &targets.session_ids,
                    targets.user_keys.as_deref(),
                )
                .await?;
            analytics += rows;
            more |= filled;
        }
        Ok((
            i64::try_from(targets.session_ids.len()).unwrap_or(i64::MAX),
            i64::try_from(chunks).unwrap_or(i64::MAX),
            i64::try_from(analytics).unwrap_or(i64::MAX),
            more,
        ))
    }
}

fn clamp_i32(value: i64) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

/// How a request's run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequestOutcome {
    Completed,
    Requeued,
    Failed,
}

/// Every request waiting, and every one a dead run left `InProgress`,
/// processed project by project, oldest first (`processPendingErasureRequests`).
pub async fn process_pending_erasure_requests(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<ErasureRunSummary, String> {
    let Some(clickhouse) = deps.clickhouse.as_ref() else {
        return Err("ClickHouse database name is not configured".to_string());
    };
    let cluster = clickhouse_cluster_name(&deps.env)?;
    let (primary_clickhouse, ddl_clickhouse, ddl_task_timeout_secs) =
        build_erasure_clickhouse_clients(clickhouse, &deps.env)?;
    let blob_store = deps.effective_blob_store()?;
    let store = ErasureStore {
        pool: &deps.pool,
        clickhouse: &primary_clickhouse,
        ddl_clickhouse: &ddl_clickhouse,
        ddl_task_timeout_secs,
        cache: deps.cache.as_ref(),
        blob_store: blob_store.as_ref(),
        env: &deps.env,
        cluster: &cluster,
    };

    let pending = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {REQUEST_COLUMNS} FROM "RumSessionErasureRequest" WHERE "status" = 'Pending' AND "deletedAt" IS NULL ORDER BY "requestedAt" ASC LIMIT $1"#
    )))
    .bind(MAX_REQUESTS_PER_RUN)
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;
    // Left InProgress by a run that died: reclaimed as a retry (`reclaimed_from_in_progress = true`)
    // so sessions tombstoned before the interruption are still deleted before completing (#21758).
    let stale = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {REQUEST_COLUMNS} FROM "RumSessionErasureRequest" WHERE "status" = 'InProgress' AND "updatedAt" < $2 AND "deletedAt" IS NULL ORDER BY "requestedAt" ASC LIMIT $1"#
    )))
    .bind(MAX_REQUESTS_PER_RUN)
    .bind(now - ChronoDuration::minutes(STALE_IN_PROGRESS_RECLAIM_MINUTES))
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;
    if !stale.is_empty() {
        tracing::warn!(
            "{PROCESS_SESSION_ERASURE_REQUESTS}: reclaiming {} erasure request(s) left InProgress by an interrupted run",
            stale.len()
        );
    }

    // By project, in order: one project's queue never interleaves another's.
    let mut by_project: Vec<(Uuid, Vec<ErasureRequest>)> = Vec::new();
    for (row, is_reclaimed) in pending
        .iter()
        .map(|row| (row, false))
        .chain(stale.iter().map(|row| (row, true)))
    {
        let request =
            ErasureRequest::from_row(row, is_reclaimed).map_err(|error| error.to_string())?;
        match by_project
            .iter_mut()
            .find(|(project_id, _)| *project_id == request.project_id)
        {
            Some((_, requests)) => requests.push(request),
            None => by_project.push((request.project_id, vec![request])),
        }
    }

    let mut summary = ErasureRunSummary::default();
    for (_, requests) in by_project {
        for request in requests {
            summary.requests += 1;
            match store
                .process_erasure_request(&request)
                .await
                .map_err(|error| error.to_string())?
            {
                RequestOutcome::Completed => summary.completed += 1,
                RequestOutcome::Requeued => summary.requeued += 1,
                RequestOutcome::Failed => summary.failed += 1,
            }
        }
    }
    Ok(summary)
}

/// Runs [`PROCESS_SESSION_ERASURE_REQUESTS`] as the worker runs it.
#[derive(Debug)]
pub struct ProcessSessionErasureRequests {
    deps: ExecutorDeps,
}

impl ProcessSessionErasureRequests {
    /// The job, over the worker's stores.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for ProcessSessionErasureRequests {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let summary = process_pending_erasure_requests(&self.deps, Utc::now())
            .await
            .map_err(|error: String| {
                tracing::error!("{PROCESS_SESSION_ERASURE_REQUESTS}: {error}");
                HandlerError::Failed(format!("{PROCESS_SESSION_ERASURE_REQUESTS}: {error}"))
            })?;
        Ok(JobExecutionResult {
            records_processed: summary.requests,
            summary: format!(
                "{PROCESS_SESSION_ERASURE_REQUESTS}: {} request(s): {} completed, {} with more to erase next run, {} failed",
                summary.requests, summary.completed, summary.requeued, summary.failed
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::testing::each_server_cache;
    use ou_config::ClickHouseReadEndpoint;
    use ou_db_ch::ClickHouseConfig;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_workers::catalog::find_job_spec;
    use ou_workers::execution::JobDeadline;
    use serde_json::json;
    use std::sync::{Arc, Mutex as StdMutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::Mutex as TokioMutex;

    async fn start_recording_ch_server() -> Result<
        (
            String,
            Arc<TokioMutex<Vec<String>>>,
            tokio::task::JoinHandle<()>,
        ),
        Box<dyn std::error::Error>,
    > {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let requests = Arc::new(TokioMutex::new(Vec::<String>::new()));
        let reqs_clone = Arc::clone(&requests);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let reqs = Arc::clone(&reqs_clone);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let mut content_len: Option<usize> = None;
                    let mut header_end: Option<usize> = None;
                    loop {
                        let Ok(n) = sock.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if header_end.is_none() {
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                header_end = Some(pos + 4);
                                for line in String::from_utf8_lossy(&buf[..pos]).lines() {
                                    if let Some((k, v)) = line.split_once(':') {
                                        if k.trim().eq_ignore_ascii_case("content-length") {
                                            content_len = v.trim().parse().ok();
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(hend) = header_end {
                            if buf.len() >= hend + content_len.unwrap_or(0) {
                                break;
                            }
                        }
                    }
                    reqs.lock()
                        .await
                        .push(String::from_utf8_lossy(&buf).into_owned());
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                });
            }
        });
        Ok((format!("http://{addr}"), requests, handle))
    }

    #[test]
    fn erasure_ddl_timeouts_scale_with_env_and_hold_floor() {
        assert_eq!(
            erasure_ddl_timeouts(&EnvSource::from_pairs(Vec::<(&str, &str)>::new())),
            (ERASURE_DDL_REQUEST_TIMEOUT_FLOOR, Some(180))
        );
        assert_eq!(
            erasure_ddl_timeouts(&EnvSource::from_pairs([(
                "CLICKHOUSE_DISTRIBUTED_DDL_TASK_TIMEOUT_SECONDS",
                "600",
            )])),
            (ERASURE_DDL_REQUEST_TIMEOUT_FLOOR, Some(600))
        );
        assert_eq!(
            erasure_ddl_timeouts(&EnvSource::from_pairs([(
                "CLICKHOUSE_DISTRIBUTED_DDL_TASK_TIMEOUT_SECONDS",
                "3600",
            )])),
            (Duration::from_secs(3720), Some(3600))
        );
        assert_eq!(
            erasure_ddl_timeouts(&EnvSource::from_pairs([(
                "CLICKHOUSE_DISTRIBUTED_DDL_TASK_TIMEOUT_SECONDS",
                "0",
            )])),
            (ERASURE_DDL_REQUEST_TIMEOUT_FLOOR, Some(0))
        );
        assert_eq!(
            erasure_ddl_timeouts(&EnvSource::from_pairs([(
                "CLICKHOUSE_DISTRIBUTED_DDL_TASK_TIMEOUT_SECONDS",
                "-1",
            )])),
            (ERASURE_DDL_REQUEST_TIMEOUT_FLOOR, None)
        );
        assert_eq!(
            erasure_ddl_timeouts(&EnvSource::from_pairs([(
                "CLICKHOUSE_DISTRIBUTED_DDL_TASK_TIMEOUT_SECONDS",
                "not-a-number",
            )])),
            (ERASURE_DDL_REQUEST_TIMEOUT_FLOOR, Some(180))
        );
    }

    #[tokio::test]
    async fn erasure_clients_read_from_primary_and_attach_ddl_timeout_on_mutations(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (primary_url, primary_reqs, primary_handle) = start_recording_ch_server().await?;
        let (replica_url, replica_reqs, replica_handle) = start_recording_ch_server().await?;

        let mut cfg = ClickHouseConfig::new(primary_url);
        cfg.read_endpoint = Some(ClickHouseReadEndpoint {
            url: replica_url,
            username: "reader".to_string(),
            password: String::new(),
        });
        let base = ClickHouseClient::new(cfg)?;
        assert!(base.reads_elsewhere());

        let env =
            EnvSource::from_pairs([("CLICKHOUSE_DISTRIBUTED_DDL_TASK_TIMEOUT_SECONDS", "600")]);
        let (primary, ddl, ddl_setting) = build_erasure_clickhouse_clients(&base, &env)?;
        assert!(!primary.reads_elsewhere());
        assert!(!ddl.reads_elsewhere());
        assert_eq!(ddl_setting, Some(600));

        // Discovery SELECT must hit primary (not read replica).
        let sel = Statement::from_sql("SELECT sessionId FROM oneuptime.RumSessionV1 LIMIT 1");
        let _ = primary
            .query_statement_json_values(&sel, &QuerySettings::default())
            .await?;
        assert_eq!(replica_reqs.lock().await.len(), 0);
        assert_eq!(primary_reqs.lock().await.len(), 1);

        // Mutation ALTER TABLE must carry distributed_ddl_task_timeout and max_query_size.
        let mut settings = QuerySettings::default().with_additional(
            "max_query_size",
            SettingValue::Int(TRACE_DELETE_MAX_QUERY_SIZE),
        );
        if let Some(secs) = ddl_setting {
            settings =
                settings.with_additional("distributed_ddl_task_timeout", SettingValue::Int(secs));
        }
        let del = Statement::from_sql(
            "ALTER TABLE oneuptime.SpanItemV3Local ON CLUSTER 'oneuptime' DELETE WHERE projectId = 'p'",
        );
        ddl.execute_statement(&del, &settings).await?;

        let recorded = primary_reqs.lock().await;
        assert_eq!(recorded.len(), 2);
        assert_eq!(replica_reqs.lock().await.len(), 0);
        assert!(
            recorded[1].contains("distributed_ddl_task_timeout = 600"),
            "missing distributed_ddl_task_timeout in DDL statement: {}",
            recorded[1]
        );
        assert!(
            recorded[1].contains("max_query_size = 1048576"),
            "missing max_query_size in trace DDL statement: {}",
            recorded[1]
        );

        primary_handle.abort();
        replica_handle.abort();
        Ok(())
    }

    #[test]
    fn trace_ids_are_chunked_by_count_and_by_url_bytes() {
        let ids: Vec<String> = (0..25_000).map(|i| format!("{i:032x}")).collect();
        let chunks = chunk_trace_ids(&ids);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].len(), MAX_TRACE_IDS_PER_MUTATION);
        // 41 URL bytes an id: 100 KiB holds 2,497 of them.
        let parameters = split_trace_id_parameters(&chunks[0]);
        assert_eq!(parameters[0].len(), 2497);
        assert_eq!(trace_id_url_bytes("ab12"), 13);
        assert_eq!(trace_id_url_bytes("a-b"), 27);
    }

    #[test]
    fn an_all_zero_trace_id_and_an_unowned_one_are_never_erased_by() {
        assert!(!is_erasable_trace_id(""));
        assert!(!is_erasable_trace_id("00000000000000000000000000000000"));
        assert!(is_erasable_trace_id("0af7651916cd43dd8448eb211c80319c"));
        assert!(is_owned_by_batch(Some(&json!(1))));
        assert!(is_owned_by_batch(Some(&json!("1"))));
        assert!(is_owned_by_batch(Some(&json!(true))));
        assert!(!is_owned_by_batch(Some(&json!(0))));
        assert!(!is_owned_by_batch(None));
    }

    #[test]
    fn a_failure_reason_is_held_to_its_column() {
        let long = "é".repeat(600);
        assert_eq!(truncate_to_length(&long, 500).chars().count(), 500);
        let emoji = format!("{}😀", "a".repeat(499));
        assert_eq!(truncate_to_length(&emoji, 500), "a".repeat(499));
        assert_eq!(truncate_to_length("short", 500), "short");
    }

    type ChResponder = Arc<dyn Fn(&str) -> (u16, String) + Send + Sync>;

    async fn start_scripted_ch_server(
        responder: ChResponder,
    ) -> Result<(String, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let responder_c = Arc::clone(&responder);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let mut content_len: Option<usize> = None;
                    let mut header_end: Option<usize> = None;
                    loop {
                        let Ok(n) = sock.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if header_end.is_none() {
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                header_end = Some(pos + 4);
                                for line in String::from_utf8_lossy(&buf[..pos]).lines() {
                                    if let Some((k, v)) = line.split_once(':') {
                                        if k.trim().eq_ignore_ascii_case("content-length") {
                                            content_len = v.trim().parse().ok();
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(hend) = header_end {
                            if buf.len() >= hend + content_len.unwrap_or(0) {
                                break;
                            }
                        }
                    }
                    let req_text = String::from_utf8_lossy(&buf).into_owned();
                    let (status, body) = responder_c(&req_text);
                    let reason = if status == 200 { "OK" } else { "Error" };
                    let resp = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        Ok((format!("http://{addr}"), handle))
    }

    #[tokio::test]
    async fn erasure_edge_paths_cover_requeue_stale_reclaim_trace_splitting_and_owner_notify(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        // Valkey where the tests have one, and the server's own cache where they do not.
        let cache = each_server_cache().await?.pop().ok_or("no cache")?;

        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let base_deps = ExecutorDeps::new(pool.clone(), service, cache.clone());

        // 1. Missing ClickHouse returns error via ProcessSessionErasureRequests::execute.
        let spec = find_job_spec(PROCESS_SESSION_ERASURE_REQUESTS, false)
            .ok_or("missing ProcessSessionErasureRequests spec")?;
        let ctx = WorkerJobContext::new(
            PROCESS_SESSION_ERASURE_REQUESTS,
            spec.queue,
            json!({}),
            JobDeadline::none(),
        );
        let no_ch_job = ProcessSessionErasureRequests::new(base_deps.clone());
        assert!(no_ch_job.execute(spec, &ctx).await.is_err());

        // 2. Scripted ClickHouse server returning trace ids (all-zero, duplicate, shared/unowned,
        //    owned), a full 1,000-row session page for ByRumApplication (triggering `more_may_remain`
        //    + `RequestOutcome::Requeued` + `already_erased > 0`), and numeric strings.
        let full_page_sessions = Arc::new({
            let mut body = String::from("{\"sessionId\":\"already-gone\"}\n");
            for i in 1..MAX_SESSION_IDS_PER_REQUEST_PER_RUN {
                body.push_str(&format!("{{\"sessionId\":\"s-{i}\"}}\n"));
            }
            body
        });
        let full_page_clone = Arc::clone(&full_page_sessions);
        let (ok_ch_url, ok_handle) = start_scripted_ch_server(Arc::new(move |req| {
            if req.contains("AS chunkCount") {
                (200, "{\"chunkCount\":\"4\"}\n".to_string())
            } else if req.contains("AS ownedByBatch") {
                let body = concat!(
                    "{\"traceId\":\"00000000000000000000000000000000\",\"ownedByBatch\":1}\n",
                    "{\"traceId\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\"ownedByBatch\":1}\n",
                    "{\"traceId\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\"ownedByBatch\":1}\n",
                    "{\"traceId\":\"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\",\"ownedByBatch\":0}\n",
                );
                (200, body.to_string())
            } else if req.contains("AS paRows") {
                (200, "{\"paRows\":2}\n".to_string())
            } else if req.contains("AS subjectLabel") {
                (
                    200,
                    "{\"subjectLabel\":\"alice@example.com\"}\n".to_string(),
                )
            } else if req.contains("AS subjectKey") {
                (200, "{\"subjectKey\":\"extra-key-2\"}\n".to_string())
            } else if req.contains("SELECT DISTINCT sessionId AS sessionId")
                && req.contains("rumApplicationId =")
            {
                (200, (*full_page_clone).clone())
            } else {
                (200, String::new())
            }
        }))
        .await?;
        let ok_ch = ClickHouseClient::new(ClickHouseConfig::new(ok_ch_url))?;

        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", version, name, slug)
               VALUES ($1, NOW(), NOW(), 1, 'ErasureEdge', $2)"#,
        )
        .bind(project_id)
        .bind(format!("erasure-edge-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        // Seed two project owners: one with valid email (no SMTP server configured -> send_email
        // returns sent=false exercising the error log), one with blank email (skipped).
        let team_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", version, "projectId", name, slug)
               VALUES ($1, 1, $2, 'Owners', $3)"#,
        )
        .bind(team_id)
        .bind(project_id)
        .bind(format!("owners-{}", team_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" (version, "projectId", "teamId", permission)
               VALUES (1, $1, $2, 'ProjectOwner')"#,
        )
        .bind(project_id)
        .bind(team_id)
        .execute(&pool)
        .await?;
        for (email, slug_prefix) in [("owner@example.com", "own1"), ("   ", "own2")] {
            let uid = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "User" ("_id", version, email, slug, name)
                   VALUES ($1, 1, $2, $3, 'Owner')"#,
            )
            .bind(uid)
            .bind(email)
            .bind(format!("{slug_prefix}-{}", uid.simple()))
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
                   VALUES (1, $1, $2, $3, TRUE)"#,
            )
            .bind(project_id)
            .bind(team_id)
            .bind(uid)
            .execute(&pool)
            .await?;
        }

        // Pre-tombstone one session so `targets.already_erased > 0` logs cleanly.
        let tomb_key = crate::rum::tombstone::erased_sessions_key(&project_id.to_string());
        write_erasure_tombstones(
            cache.as_ref(),
            &project_id.to_string(),
            &["already-gone".to_string()],
        )
        .await?;

        // Seed a ByRumApplication request whose mock CH returns MAX_SESSION_IDS_PER_REQUEST_PER_RUN
        // rows (1 already tombstoned + 999 new) -> `more_may_remain == true` -> `RequestOutcome::Requeued`!
        let req_requeue = Uuid::new_v4();
        let target_app_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "RumSessionErasureRequest"
               ("_id", version, "projectId", "requestType", "targetValue", status, "requestedAt")
               VALUES ($1, 1, $2, 'ByRumApplication', $3, 'Pending', NOW() - INTERVAL '5 minutes')"#,
        )
        .bind(req_requeue)
        .bind(project_id)
        .bind(target_app_id.to_string())
        .execute(&pool)
        .await?;

        // Seed a stale InProgress ByDateRange request missing start/end dates -> reclaimed + fails retry.
        let req_stale_bad_dates = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "RumSessionErasureRequest"
               ("_id", version, "projectId", "requestType", status, "requestedAt", "updatedAt")
               VALUES ($1, 1, $2, 'ByDateRange', 'InProgress', NOW() - INTERVAL '4 minutes', NOW() - INTERVAL '3 hours')"#,
        )
        .bind(req_stale_bad_dates)
        .bind(project_id)
        .execute(&pool)
        .await?;

        // Seed an unsupported requestType on its final attempt -> marks Failed, and owes the owners an email.
        let req_unsupported = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "RumSessionErasureRequest"
               ("_id", version, "projectId", "requestType", status, attempts, "requestedAt")
               VALUES ($1, 1, $2, 'BogusType', 'Pending', $3, NOW() - INTERVAL '3 minutes')"#,
        )
        .bind(req_unsupported)
        .bind(project_id)
        .bind(MAX_ERASURE_ATTEMPTS - 1)
        .execute(&pool)
        .await?;

        // Seed a ByIdentifiedUserKey request on final attempt with failing CH -> forgets user keys, and owes the owners an email.
        let req_user_ok = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "RumSessionErasureRequest"
               ("_id", version, "projectId", "requestType", "targetValue", status, "requestedAt")
               VALUES ($1, 1, $2, 'ByIdentifiedUserKey', 'user-key-1', 'Pending', NOW() - INTERVAL '2 minutes')"#,
        )
        .bind(req_user_ok)
        .bind(project_id)
        .execute(&pool)
        .await?;

        let ok_deps = base_deps.clone().with_clickhouse(ok_ch.clone());
        let ok_job = ProcessSessionErasureRequests::new(ok_deps.clone());
        let exec_res = ok_job.execute(spec, &ctx).await?;
        assert_eq!(exec_res.records_processed, 4);
        assert!(exec_res.summary.contains("1 with more to erase next run"));
        assert!(exec_res.summary.contains("1 completed"));
        assert!(exec_res.summary.contains("2 failed"));

        // Verify requeued request stayed Pending with sessionsDeleted = MAX_SESSION_IDS_PER_REQUEST_PER_RUN - 1
        // (1 of the 1,000 matched rows was already tombstoned).
        let (req_status, req_deleted): (String, i32) = sqlx::query_as(
            r#"SELECT status, "sessionsDeleted" FROM "RumSessionErasureRequest" WHERE "_id" = $1"#,
        )
        .bind(req_requeue)
        .fetch_one(&pool)
        .await?;
        assert_eq!(req_status, "Pending");
        assert_eq!(
            usize::try_from(req_deleted).unwrap_or(0),
            MAX_SESSION_IDS_PER_REQUEST_PER_RUN - 1
        );

        // Exercise multi-parameter `erase_trace_rows` (>2,500 trace IDs -> multiple `OR traceId IN ...` clauses)
        // and empty `erase_trace_rows`.
        let store = ErasureStore {
            pool: &pool,
            clickhouse: &ok_ch,
            ddl_clickhouse: &ok_ch,
            ddl_task_timeout_secs: Some(180),
            cache: ok_deps.cache.as_ref(),
            blob_store: None,
            env: &ok_deps.env,
            cluster: DEFAULT_CLICKHOUSE_CLUSTER_NAME,
        };
        let trace_batch: Vec<String> = (0..3_000).map(|i| format!("{i:032x}")).collect();
        store.erase_trace_rows(project_id, &trace_batch).await?;
        store.erase_trace_rows(project_id, &[]).await?;
        // Exercise `number` fallback when ClickHouse returns empty/non-numeric response.
        assert_eq!(
            store
                .number(&Statement::from_sql("SELECT 1"), "missingCol")
                .await?,
            0
        );
        // Exercise `erase_product_analytics_subject` with unknown request type.
        let bogus_req = ErasureRequest {
            id: Uuid::new_v4(),
            project_id,
            rum_application_id: None,
            request_type: "Unknown".to_string(),
            target_value: None,
            start_date: None,
            end_date: None,
            attempts: 0,
            sessions_deleted: 0,
            chunks_deleted: 0,
            product_analytics_rows_deleted: 0,
            reclaimed_from_in_progress: false,
        };
        assert!(store
            .erase_product_analytics_subject(&bogus_req, &[], None)
            .await
            .is_err());

        // Exercise ByIdentifiedUserKey permanent failure path (forgets remembered user keys on fail).
        let (fail_ch_url, fail_handle) =
            start_scripted_ch_server(Arc::new(|_| (500, "boom".to_string()))).await?;
        let fail_ch = ClickHouseClient::new(ClickHouseConfig::new(fail_ch_url))?;
        let req_user_fail = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "RumSessionErasureRequest"
               ("_id", version, "projectId", "requestType", "targetValue", status, attempts, "requestedAt")
               VALUES ($1, 1, $2, 'ByIdentifiedUserKey', 'user-key-fail', 'Pending', $3, NOW())"#,
        )
        .bind(req_user_fail)
        .bind(project_id)
        .bind(MAX_ERASURE_ATTEMPTS - 1)
        .execute(&pool)
        .await?;
        // Complete earlier pending ones so only req_user_fail runs against failing CH.
        sqlx::query(
            r#"UPDATE "RumSessionErasureRequest" SET status = 'Completed' WHERE "_id" <> $1"#,
        )
        .bind(req_user_fail)
        .execute(&pool)
        .await?;
        let fail_deps = base_deps.with_clickhouse(fail_ch);
        let fail_summary = process_pending_erasure_requests(&fail_deps, Utc::now()).await?;
        assert_eq!(fail_summary.failed, 1);

        let user_key_cache = crate::rum::tombstone::erasure_user_keys_key(&req_user_ok.to_string());
        for key in [tomb_key, user_key_cache] {
            cache.delete(&key).await?;
        }
        ok_handle.abort();
        fail_handle.abort();
        Ok(())
    }

    /// `#21758`: an erasure request interrupted between writing tombstones and issuing
    /// ClickHouse deletes (left `InProgress` with `attempts = 0`) still deletes the
    /// tombstoned sessions when reclaimed instead of skipping them and marking `Completed`.
    #[tokio::test]
    async fn reclaimed_in_progress_erasure_still_deletes_already_tombstoned_sessions(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let cache = each_server_cache().await?.pop().ok_or("no cache")?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));

        let seen_deletes = Arc::new(StdMutex::new(Vec::<String>::new()));
        let seen_srv = Arc::clone(&seen_deletes);
        let (ch_url, ch_handle) = start_scripted_ch_server(Arc::new(move |req| {
            if req.contains("AS chunkCount") {
                (200, "{\"chunkCount\":\"4\"}\n".to_string())
            } else if req.contains("DELETE") {
                if let Ok(mut guard) = seen_srv.lock() {
                    guard.push(req.to_string());
                }
                (200, String::new())
            } else {
                (200, String::new())
            }
        }))
        .await?;
        let ch = ClickHouseClient::new(ClickHouseConfig::new(ch_url))?;
        let deps = ExecutorDeps::new(pool.clone(), service, cache.clone()).with_clickhouse(ch);

        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", version, name, slug)
               VALUES ($1, NOW(), NOW(), 1, 'ErasureReclaim', $2)"#,
        )
        .bind(project_id)
        .bind(format!("erasure-reclaim-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        // Pre-write tombstones as if the server crashed right after tombstoning.
        let sessions = vec!["e2-session-a".to_string(), "e2-session-b".to_string()];
        write_erasure_tombstones(cache.as_ref(), &project_id.to_string(), &sessions).await?;

        // Insert a stale `InProgress` request with `attempts = 0`.
        let req_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "RumSessionErasureRequest"
               ("_id", version, "projectId", "requestType", "targetValue", status, attempts, "requestedAt", "updatedAt")
               VALUES ($1, 1, $2, 'BySessionId', 'e2-session-a,e2-session-b', 'InProgress', 0, NOW() - INTERVAL '3 hours', NOW() - INTERVAL '3 hours')"#,
        )
        .bind(req_id)
        .bind(project_id)
        .execute(&pool)
        .await?;

        let summary = process_pending_erasure_requests(&deps, Utc::now()).await?;
        assert_eq!(summary.requests, 1);
        assert_eq!(summary.completed, 1);

        let (status, sessions_deleted, chunks_deleted): (String, i32, i32) = sqlx::query_as(
            r#"SELECT status, "sessionsDeleted", "chunksDeleted" FROM "RumSessionErasureRequest" WHERE "_id" = $1"#,
        )
        .bind(req_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(status, "Completed");
        assert_eq!(
            sessions_deleted, 2,
            "reclaimed request must delete both tombstoned sessions"
        );
        assert_eq!(chunks_deleted, 4);
        let recorded_deletes = seen_deletes
            .lock()
            .map_err(|_| "seen_deletes mutex poisoned")?
            .clone();
        assert!(
            !recorded_deletes.is_empty(),
            "ClickHouse DELETE statements must run for tombstoned sessions on reclaim"
        );

        let tomb_key = crate::rum::tombstone::erased_sessions_key(&project_id.to_string());
        cache.delete(&tomb_key).await?;
        ch_handle.abort();
        Ok(())
    }
}
