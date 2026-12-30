//! Where approval requests are kept (Node's `WorkflowApprovalStorageBackend`).
//!
//! [`PgApprovalStorage`] keeps them in PostgreSQL: every server shares them, and
//! neither a restart nor a Valkey that is emptied loses one.
//!
//! [`ValkeyApprovalStorage`] keeps them in Valkey, as Node's
//! `RedisWorkflowApprovalStorageBackend` does. It is there for the time in which
//! servers of a Node release run beside this one, which look nowhere else.
//!
//! Both keep them under Node's keys and in Node's shape, so a request made on any
//! server, Node's or this one, can be decided on any other.
//! A request is kept as its JSON under `workflow-approval-<project>:<approval>`.
//! Each project's pending requests are listed, newest first, as a JSON array
//! under `workflow-approval-index-<project>`. A request is replaced only if it
//! is still as it was read (a compare-and-swap in Lua), so two people deciding
//! at once never lose a decision.
//!
//! [`InMemoryApprovalStorage`] keeps them in this process, for tests and
//! in-memory engines. Nothing in it expires, and nothing outside the process
//! sees it.

#[cfg(any(test, feature = "testkit"))]
use std::collections::HashMap;
use std::fmt::Debug;
use std::time::Duration;

use async_trait::async_trait;
use fred::prelude::*;
use ou_db_pg::kept_values::CleanUps;
#[cfg(any(test, feature = "testkit"))]
use parking_lot::Mutex;
use sqlx::PgPool;

use crate::approval::{ApprovalRecord, MAX_PENDING_PER_PROJECT};
use crate::js;
use crate::types::WorkflowError;

/// `WORKFLOW_APPROVAL_CACHE_NAMESPACE`: the prefix of each request's key.
pub const CACHE_NAMESPACE: &str = "workflow-approval";
/// `WORKFLOW_APPROVAL_INDEX_NAMESPACE`: the prefix of each project's list of
/// pending requests.
pub const INDEX_NAMESPACE: &str = "workflow-approval-index";

/// `CAS_SET_IF_EQUAL_LUA`: sets the key only if it still holds what was read.
const CAS_SET_IF_EQUAL_LUA: &str = "if redis.call('GET', KEYS[1]) == ARGV[1] then \
     redis.call('SET', KEYS[1], ARGV[2], 'EX', ARGV[3]) return 1 \
     else return 0 end";

/// Writes a request where none is kept, or one whose time is over, or still the older one, `$4`.
const TAKE_REQUEST_OVER_SQL: &str = r#"
    INSERT INTO "ou_workflow_approvals" AS kept ("key", "value", "expires_at")
    VALUES ($1, $2, NOW() + make_interval(secs => $3))
    ON CONFLICT ("key") DO UPDATE
    SET "value" = EXCLUDED."value", "expires_at" = EXCLUDED."expires_at"
    WHERE kept."expires_at" <= NOW() OR kept."value" = $4"#;

/// Lists requests before those that are listed already, and keeps the first `$4` of them all. One
/// statement, so of two requests made at the same moment both are listed.
const LIST_FIRST_SQL: &str = r#"
    INSERT INTO "ou_workflow_approvals" AS kept ("key", "value", "expires_at")
    VALUES ($1, array_to_json($2::text[])::text, NOW() + make_interval(secs => $3))
    ON CONFLICT ("key") DO UPDATE
    SET "value" = CASE WHEN kept."expires_at" <= NOW() THEN EXCLUDED."value" ELSE (
            SELECT COALESCE(json_agg("id" ORDER BY "was_listed", "place"), '[]')::text
            FROM (
                SELECT "id", "place", FALSE AS "was_listed"
                FROM unnest($2::text[]) WITH ORDINALITY AS added("id", "place")
                UNION ALL
                SELECT "id", "place", TRUE
                FROM json_array_elements_text(kept."value"::json)
                    WITH ORDINALITY AS listed("id", "place")
                WHERE "id" <> ALL($2::text[])
                ORDER BY "was_listed", "place"
                LIMIT $4
            ) AS newest
        ) END,
        "expires_at" = GREATEST(kept."expires_at", EXCLUDED."expires_at")"#;

const UNLIST_SQL: &str = r#"
    UPDATE "ou_workflow_approvals" AS kept
    SET "value" = (
            SELECT COALESCE(json_agg("id" ORDER BY "place"), '[]')::text
            FROM json_array_elements_text(kept."value"::json)
                WITH ORDINALITY AS listed("id", "place")
            WHERE "id" <> ALL($2::text[])
        ),
        "expires_at" = NOW() + make_interval(secs => $3)
    WHERE "key" = $1 AND "expires_at" > NOW()"#;

/// What Node's cache says when it cannot be reached (`GlobalCache`'s
/// `DatabaseNotConnectedException`, a 500).
pub const CACHE_NOT_CONNECTED: &str = "Cache is not connected";
/// Why a change to a request could not be saved (`compareAndSwap`'s
/// `DatabaseNotConnectedException`).
pub const CANNOT_SAVE: &str = "Workflow approvals cannot be saved right now: OneUptime's cache is not connected. Try again in a minute.";
/// The same where they are kept in PostgreSQL.
const DATABASE_CANNOT_SAVE: &str = "Workflow approvals cannot be saved right now: OneUptime's database does not answer. Try again in a minute.";
/// Why a project's list of pending requests could not be read (`getStringArray`).
pub const NOT_A_LIST: &str = "Expected String Array, but got something else";

/// A request as read, with the JSON it was kept as (`StoredWorkflowApprovalEntry`):
/// what a compare-and-swap expects to find.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredApproval {
    /// The request.
    pub record: ApprovalRecord,
    /// Its JSON, exactly as kept.
    pub raw_json: String,
}

/// Where requests are kept (`WorkflowApprovalStorageBackend`).
#[async_trait]
pub trait ApprovalStorage: Send + Sync + Debug {
    /// The request `approval_id` of `project_id`, if one is kept and readable.
    async fn get_entry(
        &self,
        project_id: &str,
        approval_id: &str,
    ) -> Result<Option<StoredApproval>, WorkflowError>;

    /// Keeps `record` for `ttl_seconds`, replacing any request of its project
    /// and ID.
    async fn put_record(
        &self,
        record: &ApprovalRecord,
        ttl_seconds: u64,
    ) -> Result<(), WorkflowError>;

    /// Replaces the request with `next`, kept for `ttl_seconds`, only if it is
    /// still kept as `expected_raw_json`. Whether it was replaced.
    async fn compare_and_swap(
        &self,
        project_id: &str,
        approval_id: &str,
        expected_raw_json: &str,
        next: &ApprovalRecord,
        ttl_seconds: u64,
    ) -> Result<bool, WorkflowError>;

    /// The project's pending requests, newest first.
    async fn get_pending_ids(&self, project_id: &str) -> Result<Vec<String>, WorkflowError>;

    /// Lists `approval_id` once, first among the project's pending requests, and keeps the newest
    /// 500 of them listed for `ttl_seconds`.
    async fn add_pending_id(
        &self,
        project_id: &str,
        approval_id: &str,
        ttl_seconds: u64,
    ) -> Result<(), WorkflowError>;

    /// Takes `approval_ids` off the project's list, which is kept for `ttl_seconds`.
    async fn remove_pending_ids(
        &self,
        project_id: &str,
        approval_ids: &[String],
        ttl_seconds: u64,
    ) -> Result<(), WorkflowError>;
}

/// `normalizeProjectKey`.
fn project_key(project_id: &str) -> String {
    js::js_trim(project_id).to_lowercase()
}

/// `buildScopedRecordKey`: where a request is kept, under its namespace.
pub fn record_key(project_id: &str, approval_id: &str) -> String {
    format!("{}:{}", project_key(project_id), js::js_trim(approval_id))
}

/// Where Valkey and PostgreSQL keep the request `approval_id` of `project_id`.
pub fn request_key(project_id: &str, approval_id: &str) -> String {
    format!("{CACHE_NAMESPACE}-{}", record_key(project_id, approval_id))
}

/// Where both keep the list of the project's pending requests.
pub fn list_key(project_id: &str) -> String {
    format!("{INDEX_NAMESPACE}-{}", project_key(project_id))
}

/// `parseApprovalRecord`: the request kept as `raw`, or none when `raw` is not one.
fn parse_record(raw: Option<String>) -> Option<StoredApproval> {
    let raw = raw.filter(|raw| !raw.is_empty())?;
    let record = serde_json::from_str::<ApprovalRecord>(&raw).ok()?;
    Some(StoredApproval {
        record,
        raw_json: raw,
    })
}

/// How often the request kept as `raw` was written, or none when `raw` is not one.
fn revision(raw: &str) -> Option<u64> {
    let record = serde_json::from_str::<ApprovalRecord>(raw).ok()?;
    Some(record.revision)
}

/// The list `ids` with `added` in front of it, once.
fn listed_first(added: &str, mut ids: Vec<String>) -> Vec<String> {
    ids.retain(|id| id != added);
    ids.insert(0, added.to_string());
    ids.truncate(MAX_PENDING_PER_PROJECT);
    ids
}

/// `JSON.stringify(record)`. A request is text, numbers, dates and JSON, which
/// always serialize.
fn record_json(record: &ApprovalRecord) -> String {
    serde_json::to_string(record).unwrap_or_default()
}

/// A TTL as Node sets it: whole seconds, at least one.
fn expiration(ttl_seconds: u64) -> Expiration {
    Expiration::EX(i64::try_from(ttl_seconds.max(1)).unwrap_or(i64::MAX))
}

/// [`ApprovalStorage`] in Valkey (`RedisWorkflowApprovalStorageBackend`).
#[derive(Clone)]
pub struct ValkeyApprovalStorage {
    client: Client,
}

impl Debug for ValkeyApprovalStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ValkeyApprovalStorage")
            .field("id", &self.client.id())
            .finish()
    }
}

impl ValkeyApprovalStorage {
    /// The requests in the Valkey `valkey` is connected to.
    pub fn new(valkey: &ou_cache::ValkeyCacheBackend) -> Self {
        Self {
            client: valkey.client().clone(),
        }
    }

    /// The client, while it is connected: Node sends nothing on a cache that
    /// is not, and refuses at once with `refusal`, where a command would wait
    /// here for a connection that may never come back.
    fn connected(&self, refusal: &str) -> Result<&Client, WorkflowError> {
        if self.client.is_connected() {
            Ok(&self.client)
        } else {
            Err(WorkflowError::Internal(refusal.to_string()))
        }
    }

    /// The text kept under `key` (`getString`).
    async fn get_text(&self, key: String) -> Result<Option<String>, WorkflowError> {
        self.connected(CACHE_NOT_CONNECTED)?
            .get(key)
            .await
            .map_err(cache_failed)
    }

    /// Keeps `value` under `key` for `ttl_seconds` (`setString`: one `SET ... EX`).
    async fn set_text(
        &self,
        key: String,
        value: String,
        ttl_seconds: u64,
    ) -> Result<(), WorkflowError> {
        self.connected(CACHE_NOT_CONNECTED)?
            .set(key, value, Some(expiration(ttl_seconds)), None, false)
            .await
            .map_err(cache_failed)
    }

    /// Keeps `ids` as the project's list of pending requests, written whole as Node's servers
    /// write it beside this one (`setStringArray`).
    async fn set_pending_ids(
        &self,
        project_id: &str,
        ids: Vec<String>,
        ttl_seconds: u64,
    ) -> Result<(), WorkflowError> {
        let ids = serde_json::Value::from(ids).to_string();
        self.set_text(list_key(project_id), ids, ttl_seconds).await
    }
}

/// A command Valkey failed, answered as Node's cache answers one it cannot
/// send, with the reason logged.
fn cache_failed(error: fred::error::Error) -> WorkflowError {
    tracing::error!(%error, "Valkey failed a workflow approval command");
    WorkflowError::Internal(CACHE_NOT_CONNECTED.to_string())
}

/// A compare-and-swap Valkey failed, answered as Node's `compareAndSwap`
/// answers one it cannot send, with the reason logged.
fn save_failed(error: fred::error::Error) -> WorkflowError {
    tracing::error!(%error, "Valkey failed to save a workflow approval");
    WorkflowError::Internal(CANNOT_SAVE.to_string())
}

#[async_trait]
impl ApprovalStorage for ValkeyApprovalStorage {
    async fn get_entry(
        &self,
        project_id: &str,
        approval_id: &str,
    ) -> Result<Option<StoredApproval>, WorkflowError> {
        let key = request_key(project_id, approval_id);
        Ok(parse_record(self.get_text(key).await?))
    }

    async fn put_record(
        &self,
        record: &ApprovalRecord,
        ttl_seconds: u64,
    ) -> Result<(), WorkflowError> {
        let key = request_key(&record.project_id, &record.approval_id);
        self.set_text(key, record_json(record), ttl_seconds).await
    }

    async fn compare_and_swap(
        &self,
        project_id: &str,
        approval_id: &str,
        expected_raw_json: &str,
        next: &ApprovalRecord,
        ttl_seconds: u64,
    ) -> Result<bool, WorkflowError> {
        let key = request_key(project_id, approval_id);
        let args = vec![
            expected_raw_json.to_string(),
            record_json(next),
            ttl_seconds.max(1).to_string(),
        ];
        let swapped: i64 = self
            .connected(CANNOT_SAVE)?
            .eval(CAS_SET_IF_EQUAL_LUA, vec![key], args)
            .await
            .map_err(save_failed)?;
        Ok(swapped == 1)
    }

    async fn get_pending_ids(&self, project_id: &str) -> Result<Vec<String>, WorkflowError> {
        let key = list_key(project_id);
        let Some(raw) = self.get_text(key).await?.filter(|raw| !raw.is_empty()) else {
            return Ok(Vec::new());
        };
        serde_json::from_str(&raw).map_err(|_| WorkflowError::BadData(NOT_A_LIST.to_string()))
    }

    async fn add_pending_id(
        &self,
        project_id: &str,
        approval_id: &str,
        ttl_seconds: u64,
    ) -> Result<(), WorkflowError> {
        let ids = listed_first(approval_id, self.get_pending_ids(project_id).await?);
        self.set_pending_ids(project_id, ids, ttl_seconds).await
    }

    async fn remove_pending_ids(
        &self,
        project_id: &str,
        approval_ids: &[String],
        ttl_seconds: u64,
    ) -> Result<(), WorkflowError> {
        let mut ids = self.get_pending_ids(project_id).await?;
        let listed = ids.len();
        ids.retain(|id| !approval_ids.contains(id));
        if ids.len() == listed {
            return Ok(());
        }
        self.set_pending_ids(project_id, ids, ttl_seconds).await
    }
}

/// [`ApprovalStorage`] in this process (`InMemoryWorkflowApprovalStorageBackend`),
/// without its TTLs: nothing here expires.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryApprovalStorage {
    records: Mutex<HashMap<String, String>>,
    indexes: Mutex<HashMap<String, Vec<String>>>,
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl ApprovalStorage for InMemoryApprovalStorage {
    async fn get_entry(
        &self,
        project_id: &str,
        approval_id: &str,
    ) -> Result<Option<StoredApproval>, WorkflowError> {
        let key = record_key(project_id, approval_id);
        Ok(parse_record(self.records.lock().get(&key).cloned()))
    }

    async fn put_record(
        &self,
        record: &ApprovalRecord,
        _ttl_seconds: u64,
    ) -> Result<(), WorkflowError> {
        let key = record_key(&record.project_id, &record.approval_id);
        self.records.lock().insert(key, record_json(record));
        Ok(())
    }

    async fn compare_and_swap(
        &self,
        project_id: &str,
        approval_id: &str,
        expected_raw_json: &str,
        next: &ApprovalRecord,
        _ttl_seconds: u64,
    ) -> Result<bool, WorkflowError> {
        let next = record_json(next);
        let mut records = self.records.lock();
        let key = record_key(project_id, approval_id);
        if records.get(&key).map(String::as_str) != Some(expected_raw_json) {
            return Ok(false);
        }
        records.insert(key, next);
        Ok(true)
    }

    async fn get_pending_ids(&self, project_id: &str) -> Result<Vec<String>, WorkflowError> {
        let key = project_key(project_id);
        Ok(self.indexes.lock().get(&key).cloned().unwrap_or_default())
    }

    async fn add_pending_id(
        &self,
        project_id: &str,
        approval_id: &str,
        _ttl_seconds: u64,
    ) -> Result<(), WorkflowError> {
        let mut indexes = self.indexes.lock();
        let ids = indexes.entry(project_key(project_id)).or_default();
        *ids = listed_first(approval_id, std::mem::take(ids));
        Ok(())
    }

    async fn remove_pending_ids(
        &self,
        project_id: &str,
        approval_ids: &[String],
        _ttl_seconds: u64,
    ) -> Result<(), WorkflowError> {
        if let Some(ids) = self.indexes.lock().get_mut(&project_key(project_id)) {
            ids.retain(|id| !approval_ids.contains(id));
        }
        Ok(())
    }
}

/// [`ApprovalStorage`] in PostgreSQL (`ou_workflow_approvals`), beside a Valkey and without one
/// (#18762): what a worker asks for is decided over HTTP on any server, also after a restart
/// (#14457), and a Valkey that is added, emptied or taken away changes nothing.
#[derive(Clone)]
pub struct PgApprovalStorage {
    pool: PgPool,
    clean_ups: CleanUps,
}

impl Debug for PgApprovalStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgApprovalStorage").finish_non_exhaustive()
    }
}

impl PgApprovalStorage {
    /// Creates a PostgreSQL-backed approval storage on `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            clean_ups: CleanUps::default(),
        }
    }

    /// Takes over the text that a Valkey holds under `key`, a request or a project's list of them
    /// (see the top of this file), where it has `left` to last. Of a request that is here too the
    /// one that was changed more often stays, so one that was decided is not asked again. Of two
    /// lists all requests stay listed, those of the Valkey's first. Taking the same text over once
    /// more changes nothing.
    pub async fn take_over(
        &self,
        key: &str,
        value: &str,
        left: Duration,
    ) -> Result<(), WorkflowError> {
        if ou_cache::is_in_namespace(key, INDEX_NAMESPACE) {
            let ids = serde_json::from_str::<Vec<String>>(value).unwrap_or_default();
            return self.list_first(key, &ids, left).await;
        }
        // Again when the one here was changed between the read and the write.
        loop {
            let here = self.get_value(key).await?;
            if here.as_deref().and_then(revision) >= revision(value) {
                return Ok(());
            }
            let written = sqlx::query(TAKE_REQUEST_OVER_SQL)
                .bind(key)
                .bind(value)
                .bind(left.as_secs_f64())
                .bind(here)
                .execute(&self.pool)
                .await
                .map_err(write_failed)?;
            if written.rows_affected() > 0 {
                return Ok(());
            }
        }
    }

    /// Lists `ids` first under `key`, for `ttl` at least.
    async fn list_first(
        &self,
        key: &str,
        ids: &[String],
        ttl: Duration,
    ) -> Result<(), WorkflowError> {
        sqlx::query(LIST_FIRST_SQL)
            .bind(key)
            .bind(ids)
            .bind(ttl.as_secs_f64())
            .bind(i64::try_from(MAX_PENDING_PER_PROJECT).unwrap_or(i64::MAX))
            .execute(&self.pool)
            .await
            .map_err(write_failed)?;
        Ok(())
    }

    /// Deletes the requests and the lists whose time is over, when that is due.
    async fn clean_up(&self) {
        if !self.clean_ups.are_due() {
            return;
        }
        let over =
            sqlx::query(r#"DELETE FROM "ou_workflow_approvals" WHERE "expires_at" <= NOW()"#);
        if let Err(error) = over.execute(&self.pool).await {
            tracing::debug!(%error, "Could not delete the workflow approvals whose time is over");
        }
    }

    async fn get_value(&self, key: &str) -> Result<Option<String>, WorkflowError> {
        sqlx::query_scalar(
            "SELECT \"value\" FROM \"ou_workflow_approvals\" \
             WHERE \"key\" = $1 AND \"expires_at\" > NOW()",
        )
        .bind(key)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| {
            tracing::error!(%err, "PostgreSQL failed a workflow approval read");
            WorkflowError::Internal(format!("Workflow approval read failed: {err}"))
        })
    }

    async fn put_value(
        &self,
        key: &str,
        value: &str,
        ttl_seconds: u64,
    ) -> Result<(), WorkflowError> {
        let ttl = ttl_seconds.max(1) as f64;
        sqlx::query(
            "INSERT INTO \"ou_workflow_approvals\" (\"key\", \"value\", \"expires_at\") \
             VALUES ($1, $2, NOW() + make_interval(secs => $3)) \
             ON CONFLICT (\"key\") DO UPDATE \
             SET \"value\" = EXCLUDED.\"value\", \"expires_at\" = EXCLUDED.\"expires_at\"",
        )
        .bind(key)
        .bind(value)
        .bind(ttl)
        .execute(&self.pool)
        .await
        .map_err(write_failed)?;
        self.clean_up().await;
        Ok(())
    }
}

/// A write PostgreSQL failed, logged here with the reason.
fn write_failed(error: sqlx::Error) -> WorkflowError {
    tracing::error!(%error, "PostgreSQL failed a workflow approval write");
    WorkflowError::Internal(format!("Workflow approval write failed: {error}"))
}

#[async_trait]
impl ApprovalStorage for PgApprovalStorage {
    async fn get_entry(
        &self,
        project_id: &str,
        approval_id: &str,
    ) -> Result<Option<StoredApproval>, WorkflowError> {
        let key = request_key(project_id, approval_id);
        Ok(parse_record(self.get_value(&key).await?))
    }

    async fn put_record(
        &self,
        record: &ApprovalRecord,
        ttl_seconds: u64,
    ) -> Result<(), WorkflowError> {
        let key = request_key(&record.project_id, &record.approval_id);
        self.put_value(&key, &record_json(record), ttl_seconds)
            .await
    }

    async fn compare_and_swap(
        &self,
        project_id: &str,
        approval_id: &str,
        expected_raw_json: &str,
        next: &ApprovalRecord,
        ttl_seconds: u64,
    ) -> Result<bool, WorkflowError> {
        let key = request_key(project_id, approval_id);
        let ttl = ttl_seconds.max(1) as f64;
        let updated = sqlx::query(
            "UPDATE \"ou_workflow_approvals\" \
             SET \"value\" = $3, \"expires_at\" = NOW() + make_interval(secs => $4) \
             WHERE \"key\" = $1 AND \"value\" = $2 AND \"expires_at\" > NOW()",
        )
        .bind(&key)
        .bind(expected_raw_json)
        .bind(record_json(next))
        .bind(ttl)
        .execute(&self.pool)
        .await
        .map_err(|err| {
            tracing::error!(%err, "PostgreSQL failed a workflow approval compare-and-swap");
            WorkflowError::Internal(DATABASE_CANNOT_SAVE.to_string())
        })?;
        Ok(updated.rows_affected() == 1)
    }

    async fn get_pending_ids(&self, project_id: &str) -> Result<Vec<String>, WorkflowError> {
        let key = list_key(project_id);
        let Some(raw) = self.get_value(&key).await?.filter(|raw| !raw.is_empty()) else {
            return Ok(Vec::new());
        };
        serde_json::from_str(&raw).map_err(|_| WorkflowError::BadData(NOT_A_LIST.to_string()))
    }

    async fn add_pending_id(
        &self,
        project_id: &str,
        approval_id: &str,
        ttl_seconds: u64,
    ) -> Result<(), WorkflowError> {
        let ttl = Duration::from_secs(ttl_seconds.max(1));
        self.list_first(&list_key(project_id), &[approval_id.to_string()], ttl)
            .await
    }

    async fn remove_pending_ids(
        &self,
        project_id: &str,
        approval_ids: &[String],
        ttl_seconds: u64,
    ) -> Result<(), WorkflowError> {
        sqlx::query(UNLIST_SQL)
            .bind(list_key(project_id))
            .bind(approval_ids)
            .bind(ttl_seconds.max(1) as f64)
            .execute(&self.pool)
            .await
            .map_err(write_failed)?;
        Ok(())
    }
}
