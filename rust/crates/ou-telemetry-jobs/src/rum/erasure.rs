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
    ErasureRequestType, ProductAnalyticsFilter, EVENT_TABLE, SESSION_TABLE, USER_TABLE,
};
use crate::rum::tombstone::{
    forget_erasure_user_keys, read_erased_session_ids, read_erasure_user_keys,
    remember_erasure_user_keys, write_erasure_tombstones,
};
use crate::rum::user_keys::build_user_keys;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_blob::BlobStore;
use ou_cache::ValkeyCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::{
    format_clickhouse_datetime64, to_array_text, ChParamType, ClickHouseClient, QuerySettings,
    SettingValue, Statement,
};
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::delete_session_replay_blobs;
use ou_workers::user_notifications::{ChannelDispatcher, NotificationAbout};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use uuid::Uuid;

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
}

impl ErasureRequest {
    fn from_row(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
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

/// The erasure's stores.
#[derive(Debug, Clone, Copy)]
struct ErasureStore<'a> {
    pool: &'a PgPool,
    clickhouse: &'a ClickHouseClient,
    valkey: Option<&'a ValkeyCacheBackend>,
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

    /// Queues a mutation: it returns once ClickHouse accepted it.
    async fn submit(&self, statement: &Statement, settings: &QuerySettings) -> Result<(), String> {
        self.clickhouse
            .execute_statement(statement, settings)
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
            for key in read_erasure_user_keys(self.valkey, &request_id.to_string()).await? {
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
            remember_erasure_user_keys(self.valkey, &request_id.to_string(), &keys).await?;
        }
        Ok(keys)
    }

    /// The sessions a run erases (`resolveTargetSessionIds`).
    async fn resolve_target_session_ids(
        &self,
        request: &ErasureRequest,
    ) -> Result<ResolvedTargets, String> {
        let target = request.target();
        let is_retry = request.attempts > 0;
        let erased: HashSet<String> = if is_retry {
            HashSet::new()
        } else {
            read_erased_session_ids(self.valkey, &request.project_id.to_string()).await?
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
        write_erasure_tombstones(self.valkey, &project_id.to_string(), session_ids).await?;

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

        let delete_filters = subject_filters(
            request.project_id,
            kind,
            request.rum_application_id,
            target,
            &other_user_keys,
            request.start_date,
            request.end_date,
            user_session_ids.as_deref().unwrap_or_default(),
            !lookup_filled,
        )?;

        let mut count_filters = delete_filters.clone();
        if let Some(sessions) = &user_session_ids {
            // Already erased, and counted, by whoever tombstoned them.
            let already: HashSet<String> = if request.attempts > 0 {
                erased_this_run.iter().cloned().collect()
            } else {
                read_erased_session_ids(self.valkey, &request.project_id.to_string()).await?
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
            write_erasure_tombstones(self.valkey, &request.project_id.to_string(), sessions)
                .await?;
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
        deps: &ExecutorDeps,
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
                    forget_erasure_user_keys(self.valkey, &request.id.to_string()).await;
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
                sqlx::query(
                    r#"UPDATE "RumSessionErasureRequest" SET "status" = 'Failed', "attempts" = $2, "failureReason" = $3, "completedAt" = now(), "updatedAt" = now() WHERE "_id" = $1"#,
                )
                .bind(request.id)
                .bind(attempts)
                .bind(&failure_reason)
                .execute(self.pool)
                .await?;
                if request.kind() == Some(ErasureRequestType::ByIdentifiedUserKey) {
                    forget_erasure_user_keys(self.valkey, &request.id.to_string()).await;
                }
                // A right-to-erasure request that cannot be done is a legal
                // problem: it must reach a person. Best effort.
                tell_owners_erasure_failed(deps, request, &failure_reason).await;
                Ok(RequestOutcome::Failed)
            }
        }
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

/// Tells the project's owners that a request failed for good (Node's
/// `ProjectService.sendEmailToProjectOwners`). Best effort.
async fn tell_owners_erasure_failed(
    deps: &ExecutorDeps,
    request: &ErasureRequest,
    failure_reason: &str,
) {
    let subject = "A session replay erasure request could not be completed";
    let message = format!(
        "A session replay erasure request (id {}) failed {MAX_ERASURE_ATTEMPTS} times and has been marked as failed. Last error: {failure_reason}. Parts of the requested erasure may be incomplete. Please review it under RUM > Session Replay, or re-create the request to retry — erasure requests carry a compliance deadline.",
        request.id
    );
    let owners = match ou_db_pg::project_people::owners(&deps.service, request.project_id).await {
        Ok(owners) => owners,
        Err(error) => {
            tracing::error!(
                "{PROCESS_SESSION_ERASURE_REQUESTS}: could not notify Project Owners about failed erasure request {}: {error}",
                request.id
            );
            return;
        }
    };
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    for owner in owners {
        let Some(email) = owner.email.filter(|email| !email.trim().is_empty()) else {
            continue;
        };
        let mut vars = Map::new();
        vars.insert("subject".to_string(), json!(subject));
        vars.insert("message".to_string(), json!(message));
        let envelope = EmailEnvelope {
            subject: subject.to_string(),
            is_subject_literal: true,
            template_type: Some("SimpleMessage.hbs".to_string()),
            vars,
            body: None,
            language: None,
        };
        let about = NotificationAbout {
            project_id: Some(request.project_id),
            user_id: Some(owner.id),
            ..NotificationAbout::default()
        };
        if !dispatcher
            .send_email(&email, envelope, &about, None)
            .await
            .sent
        {
            tracing::error!(
                "{PROCESS_SESSION_ERASURE_REQUESTS}: could not notify Project Owner {} about failed erasure request {}",
                owner.id,
                request.id
            );
        }
    }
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
    let cluster = deps
        .env
        .get_non_empty("CLICKHOUSE_CLUSTER_NAME")
        .unwrap_or_else(|| DEFAULT_CLICKHOUSE_CLUSTER_NAME.to_string());
    if !cluster
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(format!(
            "CLICKHOUSE_CLUSTER_NAME must be letters, digits, '_', '-' and '.', not {cluster:?}"
        ));
    }
    let blob_store = deps.effective_blob_store()?;
    let store = ErasureStore {
        pool: &deps.pool,
        clickhouse,
        valkey: deps.valkey.as_deref(),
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
    // Left InProgress by a run that died: every step converges, so it is run again.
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
    for row in pending.iter().chain(stale.iter()) {
        let request = ErasureRequest::from_row(row).map_err(|error| error.to_string())?;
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
                .process_erasure_request(deps, &request)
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
            .map_err(|error| {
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
}
