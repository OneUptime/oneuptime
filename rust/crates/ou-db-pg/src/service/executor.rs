//! `PgExecutor` trait, execution request types, and production `SqlxPgExecutor`.

use super::workflow_changes::AwaitedUpdate;
use super::*;
use crate::empty_values::falls_back_to_its_default;
use crate::hooks::create_limit::{decide, CreateLimit};
use crate::job_with_record::JobWithRecord;
use crate::kept_statements::{execute_by_itself, fetch_by_itself, statement, ByItself};
use crate::metadata::{find_column, find_relation, join_table_columns};
use crate::props::{DbError, InteractionProps};
use crate::query::{
    compile_m2m_batch_read, decode_bytea_value, decode_pg_bytea_hex, extract_uuid,
    is_virtual_column, quote_ident, quote_table_ident, select_column_sql, single_pk_lookup_id,
    unwrap_typed_wire_scalar, validate_uuid, CompiledSql, ParamBinder, ScopedQueryBranch,
    SelectPlan, SortItem, SqlParam, COUNT_BY_GROUP_MAX_GROUPS,
};
use crate::query_timeout::{CancelOnTimeoutPool, TimedTransaction};
use crate::read_replica::ReplicaReads;
use crate::reads_with_delete::ReadsWithDelete;
use crate::record_memory::{bytes_of, RecordMemory};
use crate::record_rows::RowInsert;
use crate::rule_emptied_limits;
use crate::writes_with_record::WritesWithRecord;
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use futures::{Stream, TryStreamExt as _};
use ou_schema_ir::{PgColumnDescriptor, PgTableDescriptor};
use ou_wire::{hold_bytes, read_stored_json, storable_json, storable_text};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

// ============================================================================
// 6. PgExecutor Trait (`SqlxPgExecutor` + `InMemoryPgExecutor`)
// ============================================================================

/// M2M write payload executed alongside `Insert`.
#[derive(Debug, Clone)]
pub struct M2mWrite {
    /// Join table name.
    pub join_table: String,
    /// Source FK column.
    pub src_col: String,
    /// Target FK column.
    pub dst_col: String,
    /// Target record UUIDs.
    pub target_ids: Vec<Uuid>,
}

/// Single group row returned by `count_by_group`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CountByGroupRow {
    /// Grouped column values keyed by column name.
    pub values: BTreeMap<String, Value>,
    /// Number of matching records in this group.
    pub count: u64,
}

/// Result of `count_by_group`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CountByGroupResult {
    /// Groups sorted by count descending (capped at `1000`).
    pub groups: Vec<CountByGroupRow>,
    /// `true` if more than `1000` distinct groups matched.
    pub has_more: bool,
}

/// Metadata attached to `Find` execution so `InMemoryPgExecutor` can evaluate exact semantics
/// while `SqlxPgExecutor` runs `compiled` directly against Postgres.
#[derive(Debug, Clone)]
pub struct FindExecRequest {
    /// Target table descriptor.
    pub table: &'static PgTableDescriptor,
    /// Parameterized SQL query (`$1..$N`).
    pub compiled: CompiledSql,
    /// Scoped query branches (for in-memory executor evaluation).
    pub branches: Vec<ScopedQueryBranch>,
    /// Sanitized projection plan.
    pub select_plan: SelectPlan,
    /// Validated sort items.
    pub sort_items: Vec<SortItem>,
    /// Offset.
    pub skip: u64,
    /// Page size.
    pub limit: u32,
    /// Caller props.
    pub props: InteractionProps,
    /// Whether soft-deleted rows are included.
    pub include_deleted: bool,
    /// Whether to route to read replica.
    pub use_read_replica: bool,
    /// The room the records have in memory.
    pub memory: RecordMemory,
}

/// Metadata attached to `Count` execution.
#[derive(Debug, Clone)]
pub struct CountExecRequest {
    /// Target table descriptor.
    pub table: &'static PgTableDescriptor,
    /// Parameterized SQL query.
    pub compiled: CompiledSql,
    /// Scoped query branches.
    pub branches: Vec<ScopedQueryBranch>,
    /// Optional cap (`LIMIT up_to + 1`).
    pub up_to: Option<u64>,
    /// Caller props.
    pub props: InteractionProps,
    /// Whether soft-deleted rows are included.
    pub include_deleted: bool,
    /// Whether to route to read replica.
    pub use_read_replica: bool,
}

/// Metadata attached to `CountByGroup` execution.
#[derive(Debug, Clone)]
pub struct CountByGroupExecRequest {
    /// Target table descriptor.
    pub table: &'static PgTableDescriptor,
    /// Parameterized SQL query.
    pub compiled: CompiledSql,
    /// Scoped query branches.
    pub branches: Vec<ScopedQueryBranch>,
    /// Group-by column names.
    pub group_by: Vec<String>,
    /// Caller props.
    pub props: InteractionProps,
    /// Whether soft-deleted rows are included.
    pub include_deleted: bool,
    /// Whether to route to read replica.
    pub use_read_replica: bool,
}

/// Metadata attached to `Insert` execution.
#[derive(Debug, Clone)]
pub struct InsertExecRequest {
    /// Target table descriptor.
    pub table: &'static PgTableDescriptor,
    /// Parameterized `INSERT` SQL.
    pub compiled: CompiledSql,
    /// Full row to persist.
    pub row: PgRow,
    /// Rows of other tables to insert after it, in the same transaction.
    pub rows: Vec<RowInsert>,
    /// Optional M2M join rows to insert in the same transaction.
    pub m2m_writes: Vec<M2mWrite>,
    /// The updates that go with the row, written in the same transaction.
    pub updates: Vec<UpdateExecRequest>,
    /// The job that goes with the row, queued in the same transaction.
    pub job: Option<JobWithRecord>,
    /// What the create is decided by in that transaction, before the row is written. The
    /// in-memory executor has no transaction, and leaves it at what the hooks counted.
    pub limits: Vec<Arc<dyn CreateLimit>>,
    /// What else is written in that transaction, once the row is. The in-memory executor leaves
    /// it.
    pub writes: Vec<Arc<dyn WritesWithRecord>>,
    /// The entries of the audit log that tell of it, queued in the same transaction. The
    /// in-memory executor leaves them.
    pub entries: Vec<JobWithRecord>,
}

/// What an insert wrote.
#[derive(Debug, Clone, PartialEq)]
pub struct InsertExecResult {
    /// The row.
    pub row: PgRow,
    /// How many rows each of the updates that went with it wrote, in their order.
    pub updated: Vec<u64>,
}

/// Metadata attached to `Update` execution.
#[derive(Debug, Clone)]
pub struct UpdateExecRequest {
    /// Target table descriptor.
    pub table: &'static PgTableDescriptor,
    /// Parameterized `UPDATE` SQL.
    pub compiled: CompiledSql,
    /// Scoped query branches.
    pub branches: Vec<ScopedQueryBranch>,
    /// Scalar column updates.
    pub patch: PgRow,
    /// Whole-list M2M replacements from `data`.
    pub m2m_replacements: Vec<M2mWrite>,
    /// Incremental M2M diffs from `addToList` / `removeFromList`.
    pub list_changes: Option<ListChanges>,
    /// What the update is decided by in its transaction, before a row is written. The in-memory
    /// executor has no transaction, and leaves it at what was checked before.
    pub limits: Vec<Arc<dyn CreateLimit>>,
    /// The job that goes with the change, queued in the same transaction once a row is written.
    pub job: Option<JobWithRecord>,
    /// What else changes in the same transaction, each with the row of that id. The in-memory
    /// executor has no transaction, and leaves it.
    pub writes: Vec<(Uuid, Arc<dyn WritesWithRecord>)>,
    /// What workflows wait for of it: what it changes is noted there, and the job that starts
    /// them is queued in the same transaction.
    pub(super) awaited: Option<Arc<AwaitedUpdate>>,
    /// The entries of the audit log that tell of it, queued in the same transaction once a row is
    /// written. The in-memory executor leaves them.
    pub entries: Vec<JobWithRecord>,
    /// Caller props.
    pub props: InteractionProps,
}

impl UpdateExecRequest {
    fn changes_a_list(&self) -> bool {
        !self.m2m_replacements.is_empty() || self.list_changes.iter().flatten().next().is_some()
    }
}

/// Metadata attached to `Delete` execution.
#[derive(Debug, Clone)]
pub struct DeleteExecRequest {
    /// Target table descriptor.
    pub table: &'static PgTableDescriptor,
    /// Parameterized `UPDATE ... deletedAt` or `DELETE FROM` SQL.
    pub compiled: CompiledSql,
    /// Scoped query branches.
    pub branches: Vec<ScopedQueryBranch>,
    /// Hard-delete flag.
    pub hard_delete: bool,
    /// Caller props.
    pub props: InteractionProps,
    /// The jobs that go with the delete, queued in the same transaction once a row is deleted.
    pub jobs: Vec<JobWithRecord>,
    /// What is found out about other rows, or written of them, in the same transaction. The
    /// in-memory executor has no transaction, and leaves it.
    pub reads: Vec<Arc<dyn ReadsWithDelete>>,
    /// The updates that go with the delete, written in the same transaction once a row is deleted.
    pub updates: Vec<UpdateExecRequest>,
    /// The entries of the audit log that tell of it, queued in the same transaction once a row is
    /// deleted. The in-memory executor leaves them.
    pub entries: Vec<JobWithRecord>,
}

/// What a delete did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteExecResult {
    /// How many rows it deleted.
    pub deleted: u64,
    /// The primary-key IDs of the rows the `DELETE` actually removed.
    pub deleted_ids: Vec<Uuid>,
    /// How many rows each of the updates that went with it wrote, in their order: nothing where no
    /// row was deleted.
    pub updated: Vec<u64>,
}

/// The list [`PgExecutor::lock_list`] holds for a move: the rows of `table`, not deleted, that hold
/// `list`'s values in its columns (Node's `ListColumnValue`s: the columns naming the list, its project
/// among them; `Value::Null` for a column its rows leave empty), numbered by `column`.
#[derive(Debug, Clone)]
pub struct LockListExecRequest {
    /// Target table descriptor.
    pub table: &'static PgTableDescriptor,
    /// Order column name.
    pub column: String,
    /// The columns naming the list, each with the value its rows hold.
    pub list: Vec<(String, Value)>,
}

/// A row of a list as a move reads it: its id, its number (`None` when it has none), and when it
/// was created, which puts the older of two rows at one number first in a drag-ordered list.
pub type ListPlace = (String, Option<i64>, Option<String>);

/// A list held for a move ([`PgExecutor::lock_list`]). Dropped without [`LockedList::write`], it
/// writes nothing and lets the rows go.
#[async_trait]
pub trait LockedList: Send {
    /// Every row of the list, as read once the lock was had.
    fn places(&self) -> &[ListPlace];
    /// Gives each of `changed` its number, in one statement of the transaction that holds the list,
    /// writes what goes with it, each with the row of that id, and lets the list go. The in-memory
    /// list has no transaction, and leaves that.
    async fn write(
        self: Box<Self>,
        changed: &[MovedRow],
        writes: &[(Uuid, Arc<dyn WritesWithRecord>)],
    ) -> Result<(), DbError>;
}

/// The conditions holding a statement to one list (Node's `ContiguousOrder.getListConditions`):
/// each column naming it equal to the value its rows hold - an id compared as a uuid, a kind (a
/// public note approval step's event type) as text - or empty where they leave it empty.
pub(super) fn list_conditions(
    req: &LockListExecRequest,
    alias: &str,
    binder: &mut ParamBinder,
) -> Result<Vec<String>, DbError> {
    req.list
        .iter()
        .map(|(name, value)| {
            let column = find_column(req.table, name).ok_or_else(|| {
                DbError::BadData(format!("\"{name}\" is not a column of a list."))
            })?;
            let quoted = format!("{alias}.{}", quote_ident(column.name)?);
            let text = match value {
                Value::Null => return Ok(format!("{quoted} IS NULL")),
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            let param = if column.sql_type == "uuid" {
                SqlParam::Uuid(validate_uuid(&text)?)
            } else {
                SqlParam::Text(text)
            };
            Ok(format!("{quoted} = {}", binder.push(param)))
        })
        .collect()
}

/// Node's `ContiguousOrder.moveWithinTransaction` read: every row of the list not deleted - its id,
/// its number and when it was created - locked in id order, as a schedule's save of its layers
/// locks them, so the two never wait for each other in a circle.
pub fn compile_list_lock(req: &LockListExecRequest) -> Result<CompiledSql, DbError> {
    let q_table = quote_table_ident(req.table.table_name)?;
    let q_col = quote_ident(&req.column)?;
    let mut binder = ParamBinder::new();
    let mut conditions = list_conditions(req, "t0", &mut binder)?;
    if find_column(req.table, "deletedAt").is_some() {
        conditions.push("t0.\"deletedAt\" IS NULL".to_string());
    }
    let created = if find_column(req.table, "createdAt").is_some() {
        "t0.\"createdAt\""
    } else {
        "NULL::timestamptz"
    };
    let where_sql = if conditions.is_empty() {
        "TRUE".to_string()
    } else {
        conditions.join(" AND ")
    };
    Ok(CompiledSql {
        sql: format!(
            "SELECT t0.\"_id\" AS \"_id\", t0.{q_col}::bigint AS \"order\", {created} AS \"createdAt\" FROM {q_table} t0 WHERE {where_sql} ORDER BY t0.\"_id\" ASC FOR UPDATE"
        ),
        params: binder.into_params(),
    })
}

/// Node's write of a move: the rows given another number, in one statement held to their list, each
/// with `updatedAt` and its `version` stamped as Node's move stamped them.
pub fn compile_list_write(
    req: &LockListExecRequest,
    changed: &[MovedRow],
) -> Result<CompiledSql, DbError> {
    if changed.is_empty() {
        return Err(DbError::BadData(
            "A move that gives no row another number writes nothing.".to_string(),
        ));
    }
    let q_table = quote_table_ident(req.table.table_name)?;
    let q_col = quote_ident(&req.column)?;
    let mut binder = ParamBinder::new();
    let mut values = Vec::with_capacity(changed.len());
    for row in changed {
        let id = binder.push(SqlParam::Uuid(validate_uuid(&row.id)?));
        let order = binder.push(SqlParam::I64(row.order));
        values.push(format!("({id}::uuid, {order}::integer)"));
    }
    let mut sets = vec![format!("{q_col} = \"moved\".\"order\"")];
    if find_column(req.table, "updatedAt").is_some() {
        sets.push("\"updatedAt\" = now()".to_string());
    }
    if find_column(req.table, "version").is_some() {
        sets.push("\"version\" = \"row\".\"version\" + 1".to_string());
    }
    let mut conditions = vec!["\"row\".\"_id\" = \"moved\".\"_id\"".to_string()];
    conditions.extend(list_conditions(req, "\"row\"", &mut binder)?);
    Ok(CompiledSql {
        sql: format!(
            "UPDATE {q_table} AS \"row\" SET {} FROM (VALUES {}) AS \"moved\"(\"_id\", \"order\") WHERE {}",
            sets.join(", "),
            values.join(", "),
            conditions.join(" AND ")
        ),
        params: binder.into_params(),
    })
}

/// Pluggable PostgreSQL execution backend implemented for both real `sqlx::PgPool` and in-memory testing.
#[async_trait]
pub trait PgExecutor: Send + Sync {
    /// Executes a `SELECT` query returning rows.
    async fn find(&self, req: &FindExecRequest) -> Result<Vec<PgRow>, DbError>;
    /// Executes a `COUNT(*)` (exact or capped) query.
    async fn count(&self, req: &CountExecRequest) -> Result<u64, DbError>;
    /// Executes a `GROUP BY` count query.
    async fn count_by_group(
        &self,
        req: &CountByGroupExecRequest,
    ) -> Result<CountByGroupResult, DbError>;
    /// Executes an `INSERT`, with its M2M join inserts, the updates that go with it and its job:
    /// all of it is written, or none. Hands back the row with what the database filled in beside it.
    async fn insert(&self, req: &InsertExecRequest) -> Result<InsertExecResult, DbError>;
    /// Executes an `UPDATE` (plus optional M2M replacements / `ListChanges` diffs), returning affected count.
    async fn update(&self, req: &UpdateExecRequest) -> Result<u64, DbError>;
    /// Executes a `DELETE`, with the updates that go with it: all of it is written, or none.
    async fn delete(&self, req: &DeleteExecRequest) -> Result<DeleteExecResult, DbError>;
    /// Holds every row of one list for a move (Node's `ContiguousOrder.moveWithinTransaction`): in
    /// one transaction, the rows locked in id order and read as they are once the lock is had,
    /// until the move is written ([`LockedList::write`]) or the guard is dropped. Two moves of one
    /// list run one after the other, each on the list as the other left it, and a write of one of
    /// its rows waits for the move holding it.
    async fn lock_list<'a>(
        &'a self,
        req: &LockListExecRequest,
    ) -> Result<Box<dyn LockedList + 'a>, DbError>;
    /// Batch-reads M2M join pairs `(src_id, dst_id)` for hydration and withholding checks.
    async fn read_m2m_pairs(
        &self,
        join_table: &str,
        src_col: &str,
        dst_col: &str,
        src_ids: &[Uuid],
    ) -> Result<Vec<(Uuid, Uuid)>, DbError>;
    /// Reads user & team owners for `record_ids` from a resource's owner tables.
    async fn read_owners(
        &self,
        owner_user_table: &str,
        owner_team_table: &str,
        fk_col: &str,
        record_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, (Vec<Uuid>, Vec<Uuid>)>, DbError>;
    /// Reads a row directly by `_id` from primary storage for internal pre/post-update workflow
    /// diffing (`getChangedColumns`). Default returns `None` for custom test executors.
    async fn snapshot_row_for_diff(
        &self,
        _table: &'static PgTableDescriptor,
        _id: Uuid,
        _columns: &[String],
    ) -> Result<Option<PgRow>, DbError> {
        Ok(None)
    }
    /// Returns the underlying primary PostgreSQL pool when backed by `SqlxPgExecutor`.
    fn primary_pool(&self) -> Option<&PgPool> {
        None
    }
    /// Whether `create` validates all non-nullable required columns without SQL defaults
    /// before issuing `INSERT` (Node's `DatabaseService.checkRequiredFields`, #14404).
    /// Enabled for real PostgreSQL executors; opt-in on `InMemoryPgExecutor` so existing
    /// unit tests that seed partial stub rows without model hooks continue to pass.
    fn enforces_required_fields(&self) -> bool {
        true
    }
}

// ============================================================================
// 6a. Real `sqlx::PgPool` Executor
// ============================================================================

/// Production `PgExecutor` backed by the primary's `sqlx::PgPool`, and the read replica's
/// (`DATABASE_READ_REPLICA_HOST`) when there is one, bounding statements with
/// `DATABASE_QUERY_TIMEOUT_MS` via [`CancelOnTimeoutPool`] (`#15434`).
#[derive(Clone)]
pub struct SqlxPgExecutor {
    primary: CancelOnTimeoutPool,
    replica: Option<ReplicaReads>,
}

impl std::fmt::Debug for SqlxPgExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlxPgExecutor")
            .field("has_replica", &self.replica.is_some())
            .field("query_timeout", &self.primary.effective_query_timeout())
            .finish()
    }
}

impl SqlxPgExecutor {
    /// Creates a `SqlxPgExecutor` over `primary` and an optional read `replica`
    /// (`DATABASE_READ_REPLICA_HOST`), using the process-wide `DATABASE_QUERY_TIMEOUT_MS`.
    pub fn new(primary: PgPool, replica: Option<ReplicaReads>) -> Self {
        Self {
            primary: CancelOnTimeoutPool::from_process_default(primary),
            replica,
        }
    }

    /// Overrides the client-side per-statement query timeout on this executor (and its
    /// read replica, if configured). Passing `None` disables client-side timeouts.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_query_timeout(mut self, timeout: Option<std::time::Duration>) -> Self {
        self.primary = self.primary.with_query_timeout(timeout);
        self.replica = self
            .replica
            .map(|replica| replica.with_query_timeout(timeout));
        self
    }

    /// Returns the primary [`CancelOnTimeoutPool`].
    #[cfg(any(test, feature = "testkit"))]
    pub fn timed_pool(&self) -> &CancelOnTimeoutPool {
        &self.primary
    }

    /// The rows of the read `sql`: from the replica when `use_read_replica` and it may serve
    /// the read now (it answers, and is close enough behind the primary, asked on the very
    /// connection that serves the read), else - and when the replica fails the read - from
    /// the primary (Node's `DatabaseService.withReadRepository`).
    async fn fetch_rows(
        &self,
        sql: &str,
        params: &[SqlParam],
        use_read_replica: bool,
    ) -> Result<Vec<sqlx::postgres::PgRow>, sqlx::Error> {
        if let Some(replica) = self.replica.as_ref().filter(|_| use_read_replica) {
            let sql_owned = sql.to_string();
            let params_owned = params.to_vec();
            if let Some(rows) = replica
                .run_read(move |conn| {
                    Box::pin(async move { fetch_by_itself(conn, &sql_owned, &params_owned).await })
                })
                .await?
            {
                return Ok(rows);
            }
        }
        let sql_owned = sql.to_string();
        let params_owned = params.to_vec();
        self.primary
            .execute_with(move |conn| {
                Box::pin(async move { fetch_by_itself(conn, &sql_owned, &params_owned).await })
            })
            .await
    }

    /// The records the read `sql` answers, from where [`Self::fetch_rows`] reads.
    async fn fetch_records(
        &self,
        sql: &str,
        req: &FindExecRequest,
    ) -> Result<Vec<PgRow>, sqlx::Error> {
        let taken_before = req.memory.taken();
        if let Some(replica) = self.replica.as_ref().filter(|_| req.use_read_replica) {
            let reader = RecordReader::new(sql, req);
            if let Some(records) = replica
                .run_read(move |conn| Box::pin(reader.read(conn)))
                .await?
            {
                return Ok(records);
            }
            req.memory.back_to(taken_before);
        }
        let reader = RecordReader::new(sql, req);
        self.primary
            .execute_with(move |conn| Box::pin(reader.read(conn)))
            .await
    }
}

/// One read of records, as a connection makes it.
struct RecordReader {
    sql: String,
    params: Vec<SqlParam>,
    table: &'static PgTableDescriptor,
    memory: RecordMemory,
}

impl RecordReader {
    fn new(sql: &str, req: &FindExecRequest) -> Self {
        Self {
            sql: sql.to_string(),
            params: req.compiled.params.clone(),
            table: req.table,
            memory: req.memory.clone(),
        }
    }

    /// Makes each record as its row arrives, so the records are held once. The read ends where
    /// they take more than their room: with an error after which the connection is closed, and
    /// PostgreSQL works no further on the rest.
    async fn read(self, conn: &mut PgConnection) -> Result<Vec<PgRow>, sqlx::Error> {
        let mut by_itself = ByItself::begin(conn, &self.sql, &self.params).await?;
        let records = self.records(by_itself.connection()).await;
        by_itself.end(records).await
    }

    async fn records(&self, conn: &mut PgConnection) -> Result<Vec<PgRow>, sqlx::Error> {
        let mut rows = statement(&self.sql, &self.params).fetch(conn);
        let mut records = Vec::new();
        while let Some(row) = rows.try_next().await? {
            let Some(record) = self.record_of(&row).map_err(end_read)? else {
                continue;
            };
            records.push(record);
        }
        Ok(records)
    }

    fn record_of(&self, row: &sqlx::postgres::PgRow) -> Result<Option<PgRow>, DbError> {
        let Value::Object(mut record) = row_json(row)? else {
            return Ok(None);
        };
        decode_bytea_row(self.table, &mut record);
        self.memory.take(bytes_of(&record))?;
        Ok(Some(record))
    }
}

/// How many links between records one read holds at most: 64 MB of them. The records of a list
/// have room for the copies of far fewer.
const MAX_LINKS: usize = 2_000_000;

/// The links that `compiled` answers on `conn`: the ids of the two records of each.
async fn read_links(
    conn: &mut PgConnection,
    compiled: CompiledSql,
) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
    let CompiledSql { sql, params } = compiled;
    let mut by_itself = ByItself::begin(conn, &sql, &params).await?;
    let rows = statement(&sql, &params).fetch(by_itself.connection());
    let links = rows.and_then(|row| async move { Ok((row.try_get(0)?, row.try_get(1)?)) });
    let links = links_within(links, MAX_LINKS).await;
    by_itself.end(links).await
}

/// `links` as they arrive, if they are no more than `most`: the read ends with the first beyond.
pub(super) async fn links_within(
    links: impl Stream<Item = Result<(Uuid, Uuid), sqlx::Error>>,
    most: usize,
) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
    let mut links = std::pin::pin!(links);
    let mut read = Vec::new();
    while let Some(link) = links.try_next().await? {
        if read.len() == most {
            return Err(end_read(DbError::BadData(format!(
                "These records are linked to more than {most} others. Ask for fewer records at a time."
            ))));
        }
        read.push(link);
    }
    Ok(read)
}

/// Ends a read for a `reason` that is not the database's.
fn end_read(reason: DbError) -> sqlx::Error {
    sqlx::Error::AnyDriverError(Box::new(reason))
}

/// Why a read of `table`'s records failed: the reason OneUptime ended it, or PostgreSQL's.
fn failed_read(error: sqlx::Error, table: &str) -> DbError {
    match error {
        sqlx::Error::AnyDriverError(reason) => match reason.downcast::<DbError>() {
            Ok(reason) => *reason,
            Err(other) => database_error(other),
        },
        error => PostgresErrorTranslator::translate_sqlx(&error, Some(table)),
    }
}

/// The table of the records whose owners `owner_user_table` names.
pub(super) fn records_owned_in(owner_user_table: &str) -> Result<&'static str, DbError> {
    OwnerTableRegistry::owned_in(owner_user_table)
        .map(|kind| kind.table_name)
        .ok_or_else(|| DbError::Database(format!("{owner_user_table} names owners of no record.")))
}

/// A failure of the database itself (no connection, no transaction), or of a step no input
/// can make fail: a 500.
pub(super) fn database_error(e: impl std::fmt::Display) -> DbError {
    DbError::Database(e.to_string())
}

/// A statement on `join_table` Postgres refused, as Node's translator says it.
fn join_table_refusal(join_table: &str) -> impl Fn(sqlx::Error) -> DbError + '_ {
    move |e| PostgresErrorTranslator::translate_sqlx(&e, Some(join_table))
}

/// A NULL bound with no type, which PostgreSQL types from where it stands, as it types a `NULL`
/// written in the statement: the column a create or an update writes it to, or the column a
/// condition holds it against. Bound as text, it was refused by every column that is not text
/// ("column ... is of type uuid but expression is of type text"), so no write could clear one.
struct UntypedNull;

impl sqlx::Type<sqlx::Postgres> for UntypedNull {
    fn type_info() -> sqlx::postgres::PgTypeInfo {
        // OID 0 leaves the parameter's type unspecified, for PostgreSQL to infer.
        sqlx::postgres::PgTypeInfo::with_oid(sqlx::postgres::types::Oid(0))
    }
}

impl sqlx::Encode<'_, sqlx::Postgres> for UntypedNull {
    fn encode_by_ref(
        &self,
        _buf: &mut sqlx::postgres::PgArgumentBuffer,
    ) -> Result<sqlx::encode::IsNull, sqlx::error::BoxDynError> {
        Ok(sqlx::encode::IsNull::Yes)
    }
}

/// `values` as a `JSONB[]` is bound.
fn storable_jsons(values: &[Value]) -> Vec<sqlx::types::Json<Cow<'_, Value>>> {
    let values = values.iter().map(storable_json);
    values.map(sqlx::types::Json).collect()
}

/// Binds a compiled statement's parameters, `$1` first.
pub fn bind_sqlx_params<'q>(
    mut q: sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>,
    params: &'q [SqlParam],
) -> sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments> {
    for p in params {
        q = match p {
            SqlParam::Text(s) => match storable_text(s) {
                Cow::Borrowed(text) => q.bind(text),
                Cow::Owned(text) => q.bind(text),
            },
            SqlParam::Uuid(u) => q.bind(*u),
            SqlParam::Bool(b) => q.bind(*b),
            SqlParam::I64(n) => q.bind(*n),
            SqlParam::F64(n) => q.bind(*n),
            SqlParam::Json(v) => match storable_json(v) {
                Cow::Borrowed(val) => q.bind(sqlx::types::Json(val)),
                Cow::Owned(val) => q.bind(sqlx::types::Json(val)),
            },
            SqlParam::JsonArray(values) => q.bind(storable_jsons(values)),
            SqlParam::Bytes(bytes) => q.bind(bytes),
            SqlParam::Timestamp(ts) => q.bind(*ts),
            SqlParam::TextArray(arr) => {
                if arr.iter().any(|item| item.contains('\0')) {
                    let cleaned: Vec<String> = arr
                        .iter()
                        .map(|item| storable_text(item).into_owned())
                        .collect();
                    q.bind(cleaned)
                } else {
                    q.bind(arr)
                }
            }
            SqlParam::UuidArray(arr) => q.bind(arr),
            SqlParam::Null => q.bind(UntypedNull),
            SqlParam::NullI64 => q.bind(None::<i64>),
        };
    }
    q
}

/// Adds `compiled` to `statement`, its parameters after those the statement has.
pub(super) fn push_compiled(
    statement: &mut sqlx::QueryBuilder<sqlx::Postgres>,
    compiled: &CompiledSql,
) -> Result<(), DbError> {
    let mut parts = compiled.sql.split('$');
    statement.push(parts.next().unwrap_or_default());
    for part in parts {
        let digits = part.bytes().take_while(u8::is_ascii_digit).count();
        let (number, after) = part.split_at(digits);
        let param = number
            .parse()
            .ok()
            .and_then(|number: usize| compiled.params.get(number.checked_sub(1)?))
            .ok_or_else(|| {
                DbError::Database("A condition names a parameter it does not have.".to_string())
            })?;
        match param {
            SqlParam::Text(s) => match storable_text(s) {
                Cow::Borrowed(text) => {
                    statement.push_bind(text);
                }
                Cow::Owned(text) => {
                    statement.push_bind(text);
                }
            },
            SqlParam::Uuid(u) => {
                statement.push_bind(*u);
            }
            SqlParam::Bool(b) => {
                statement.push_bind(*b);
            }
            SqlParam::I64(n) => {
                statement.push_bind(*n);
            }
            SqlParam::F64(n) => {
                statement.push_bind(*n);
            }
            SqlParam::Json(v) => match storable_json(v) {
                Cow::Borrowed(val) => {
                    statement.push_bind(sqlx::types::Json(val));
                }
                Cow::Owned(val) => {
                    statement.push_bind(sqlx::types::Json(val));
                }
            },
            SqlParam::JsonArray(values) => {
                statement.push_bind(storable_jsons(values));
            }
            SqlParam::Bytes(bytes) => {
                statement.push_bind(bytes);
            }
            SqlParam::Timestamp(ts) => {
                statement.push_bind(*ts);
            }
            SqlParam::TextArray(arr) => {
                if arr.iter().any(|item| item.contains('\0')) {
                    let cleaned: Vec<String> = arr
                        .iter()
                        .map(|item| storable_text(item).into_owned())
                        .collect();
                    statement.push_bind(cleaned);
                } else {
                    statement.push_bind(arr);
                }
            }
            SqlParam::UuidArray(arr) => {
                statement.push_bind(arr);
            }
            SqlParam::Null => {
                statement.push_bind(UntypedNull);
            }
            SqlParam::NullI64 => {
                statement.push_bind(None::<i64>);
            }
        };
        statement.push(after);
    }
    Ok(())
}

/// Converts PostgreSQL `row_to_json` hex-encoded `bytea` values (`"\\x..."`) into a `Buffer` as the
/// server holds it ([`hold_bytes`]).
fn decode_bytea_row(table: &PgTableDescriptor, row: &mut PgRow) {
    for col in table.columns() {
        if col.sql_type != "bytea" {
            continue;
        }
        let Some(raw) = row.get(col.name).and_then(Value::as_str) else {
            continue;
        };
        if let Some(bytes) = decode_pg_bytea_hex(raw) {
            row.insert(col.name.to_string(), hold_bytes(&bytes));
        }
    }
}

/// Converts valid non-empty base64 string values on `bytea` columns into a `Buffer` before hooks run so scanning hooks (`FileHooks`) scan the exact decoded
/// bytes that `PgService` will store (#14303). Empty strings and malformed values are left as-is
/// for hooks and `bind_column_value` to handle.
pub(super) fn normalize_bytea_base64_for_hooks(table: &PgTableDescriptor, row: &mut PgRow) {
    for col in table.columns() {
        if col.sql_type != "bytea" {
            continue;
        }
        let Some(encoded) = row.get(col.name).and_then(Value::as_str) else {
            continue;
        };
        if encoded.is_empty() {
            continue;
        }
        if let Ok(bytes) = decode_bytea_value(col.name, &Value::String(encoded.to_string())) {
            row.insert(col.name.to_string(), hold_bytes(&bytes));
        }
    }
}

/// Whether `data` switches on a rule some list limits (`isEnabled: true` on a rule kind with
/// lists): what `RuleEmptiedLimits.refuseSwitchOnWhileEmptied` is asked of.
pub(super) fn is_rule_switch_on(table: &PgTableDescriptor, data: &PgRow) -> bool {
    data.get("isEnabled") == Some(&Value::Bool(true))
        && !rule_emptied_limits::lists_of(table.table_name).is_empty()
}

/// Normalizes any remaining valid string values on `bytea` columns (such as `""` or base64 written
/// by a hook) into a `Buffer` right before storage so the returned record matches what Postgres reads back (#14303).
pub(super) fn normalize_bytea_for_wire(table: &PgTableDescriptor, row: &mut PgRow) {
    for col in table.columns() {
        if col.sql_type != "bytea" {
            continue;
        }
        let Some(encoded) = row.get(col.name).and_then(Value::as_str) else {
            continue;
        };
        if let Ok(bytes) = decode_bytea_value(col.name, &Value::String(encoded.to_string())) {
            row.insert(col.name.to_string(), hold_bytes(&bytes));
        }
    }
}

/// Node's `DatabaseService.checkRequiredFields` (#14404): validates every required,
/// non-nullable column without a SQL default before issuing `INSERT`, answering with
/// `400 BadData` naming the missing field instead of letting PostgreSQL return an
/// opaque `500` on SQLSTATE `23502`. Also strips explicit `null` on non-nullable
/// columns that carry a SQL default so PostgreSQL applies the default value.
pub(super) fn check_required_fields(
    table: &PgTableDescriptor,
    row: &mut PgRow,
    props: &InteractionProps,
) -> Result<(), DbError> {
    // As the model declares them: of several fields left out, the first of the form is named. One
    // that OneUptime makes from the others, such as a name, is not what is missing.
    let declared = table.field_order().iter();
    let mut declared: Vec<_> = declared
        .filter_map(|name| table.find_column(name))
        .collect();
    declared.sort_by_key(|col| col.default_on_create);
    for col in declared {
        if falls_back_to_its_default(col) && matches!(row.get(col.name), Some(Value::Null)) {
            row.remove(col.name);
            continue;
        }
        // A column the database lets be empty is asked for of callers only.
        if !col.required || (col.nullable && props.is_root) || is_filled_in_for_it(table, col) {
            continue;
        }
        let is_given = |value: Option<&Value>| match value {
            None | Some(Value::Null) => false,
            Some(Value::String(s)) => props.is_root || !s.is_empty(),
            Some(_) => true,
        };
        if is_given(row.get(col.name)) {
            continue;
        }
        // If a relation column carries the backing ID under `many_to_one_relation_column`, accept it.
        if let Some(fk) = col.many_to_one_relation_column {
            if is_given(row.get(fk)) {
                continue;
            }
        }
        // Conversely, if this is the FK column and its backing relation property was provided, accept it.
        if table
            .relations()
            .iter()
            .any(|rel| rel.join_column == Some(col.name) && is_given(row.get(rel.property_name)))
        {
            continue;
        }
        return Err(required_field_missing(col.name, col.title));
    }
    Ok(())
}

/// The lists of records a create must name, as [`check_required_fields`] asks for the
/// columns. An empty list is an answer.
pub(super) fn check_required_lists(
    table: &PgTableDescriptor,
    data: &PgRow,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root {
        return Ok(());
    }
    let missing = table.relations().iter().find(|relation| {
        relation.required
            && relation.relation_type == "many-to-many"
            && data.get(relation.property_name).is_none_or(Value::is_null)
    });
    missing.map_or(Ok(()), |list| {
        Err(required_field_missing(list.property_name, list.title))
    })
}

/// Refuses an update that takes away the value of a column that always has one, before PostgreSQL
/// does it with words that help nobody. A setting with a default gets that instead
/// (`read_emptied_settings`).
pub(super) fn check_emptied_fields(table: &PgTableDescriptor, data: &PgRow) -> Result<(), DbError> {
    let emptied = data
        .iter()
        .filter(|(_, value)| unwrap_typed_wire_scalar(value).is_ok_and(|value| value.is_null()))
        .filter_map(|(name, _)| find_column(table, name))
        .find(|col| !col.nullable && !is_filled_in_for_it(table, col));
    match emptied {
        Some(col) => Err(required_field_missing(col.name, col.title)),
        None => Ok(()),
    }
}

/// Whether something other than a write gives `col` its value: a default, the database or OneUptime.
fn is_filled_in_for_it(table: &PgTableDescriptor, col: &PgColumnDescriptor) -> bool {
    const SYSTEM_AUTO_COLUMNS: [&str; 5] =
        ["_id", "createdAt", "updatedAt", "deletedAt", "version"];
    col.default_value.is_some()
        || col.primary
        || col.computed
        || is_virtual_column(table.table_name, col.name)
        || SYSTEM_AUTO_COLUMNS.contains(&col.name)
}

/// `getRequiredFieldMessage`: its name, which an API client sends, and its title, which a
/// form shows.
fn required_field_missing(name: &str, title: Option<&str>) -> DbError {
    let title = title.unwrap_or(name);
    DbError::BadData(format!(
        "{name} is required. Fill in {title}, then try again."
    ))
}

/// Marks SQL this crate built as safe for `sqlx::query`: the query compiler
/// and statements below put every identifier through `quote_ident` and bind
/// every value as a `$n` parameter, so no caller data reaches the SQL text.
pub(super) fn compiled_sql(sql: &str) -> sqlx::AssertSqlSafe<&str> {
    sqlx::AssertSqlSafe(sql)
}

/// Inserts a row that goes with the record `tx` has inserted.
async fn insert_with_record(
    tx: &mut TimedTransaction,
    with_record: &RowInsert,
) -> Result<(), DbError> {
    let CompiledSql { sql, params } = with_record.compiled.clone();
    let inserted = tx
        .run(move |conn| {
            Box::pin(async move { statement(&sql, &params).execute(conn).await.map(|_| ()) })
        })
        .await;
    let table = with_record.table.table_name;
    inserted.map_err(|error| PostgresErrorTranslator::translate_sqlx(&error, Some(table)))
}

/// A list a move holds on PostgreSQL: the transaction whose `FOR UPDATE` read locked its rows.
struct SqlxLockedList {
    tx: TimedTransaction,
    req: LockListExecRequest,
    places: Vec<ListPlace>,
}

#[async_trait]
impl LockedList for SqlxLockedList {
    fn places(&self) -> &[ListPlace] {
        &self.places
    }

    async fn write(
        self: Box<Self>,
        changed: &[MovedRow],
        writes: &[(Uuid, Arc<dyn WritesWithRecord>)],
    ) -> Result<(), DbError> {
        let SqlxLockedList { mut tx, req, .. } = *self;
        if !changed.is_empty() {
            let before = rows_before(&mut tx, req.table, writes).await?;
            let compiled = compile_list_write(&req, changed)?;
            let sql_owned = compiled.sql;
            let params_owned = compiled.params;
            tx.run(move |conn| {
                Box::pin(async move {
                    statement(&sql_owned, &params_owned)
                        .execute(conn)
                        .await
                        .map(|_| ())
                })
            })
            .await
            .map_err(|e| PostgresErrorTranslator::translate_sqlx(&e, Some(req.table.table_name)))?;
            for ((id, writes), before) in writes.iter().zip(before) {
                write_with_record(&mut tx, req.table, *id, writes, before).await?;
            }
        }
        tx.commit().await.map_err(database_error)
    }
}

/// What each of `writes` is told of its row as it is before the change, which nobody else changes
/// before `tx` ends.
async fn rows_before(
    tx: &mut TimedTransaction,
    table: &'static PgTableDescriptor,
    writes: &[(Uuid, Arc<dyn WritesWithRecord>)],
) -> Result<Vec<Option<PgRow>>, DbError> {
    let mut rows = Vec::with_capacity(writes.len());
    for (id, writes) in writes {
        rows.push(stored_columns(tx, table, *id, writes.columns(), true).await?);
    }
    Ok(rows)
}

/// `columns` of the row `id` as they are stored, or nothing where there is no such row. With
/// `is_held`, nobody else changes the row before the transaction ends.
async fn stored_columns(
    tx: &mut TimedTransaction,
    table: &'static PgTableDescriptor,
    id: Uuid,
    columns: &[&str],
    is_held: bool,
) -> Result<Option<PgRow>, DbError> {
    let read = read_of_stored(table, columns, is_held)?;
    let row = tx.run(move |conn| Box::pin(async move { read_stored(conn, &read, id).await }));
    stored_row(table, row.await.map_err(database_error)?)
}

/// [`stored_columns`], over the connection of a transaction that its writer began itself.
pub(super) async fn stored_columns_on(
    conn: &mut PgConnection,
    table: &'static PgTableDescriptor,
    id: Uuid,
    columns: &[&str],
    is_held: bool,
) -> Result<Option<PgRow>, DbError> {
    let read = read_of_stored(table, columns, is_held)?;
    let row = read_stored(conn, &read, id).await;
    stored_row(table, row.map_err(database_error)?)
}

fn read_of_stored(
    table: &PgTableDescriptor,
    columns: &[&str],
    is_held: bool,
) -> Result<String, DbError> {
    let columns = columns
        .iter()
        .map(|column| quote_ident(column))
        .collect::<Result<Vec<_>, _>>()?
        .join(", ");
    Ok(format!(
        "SELECT row_to_json(r)::text AS _row FROM \
         (SELECT {columns} FROM {} WHERE \"_id\" = $1{}) AS r",
        quote_table_ident(table.table_name)?,
        if is_held { " FOR NO KEY UPDATE" } else { "" },
    ))
}

async fn read_stored(
    conn: &mut PgConnection,
    read: &str,
    id: Uuid,
) -> Result<Option<sqlx::postgres::PgRow>, sqlx::Error> {
    sqlx::query(compiled_sql(read))
        .bind(id)
        .fetch_optional(conn)
        .await
}

fn stored_row(
    table: &'static PgTableDescriptor,
    row: Option<sqlx::postgres::PgRow>,
) -> Result<Option<PgRow>, DbError> {
    match row.as_ref().map(row_json).transpose()? {
        Some(Value::Object(mut row)) => {
            decode_bytea_row(table, &mut row);
            Ok(Some(row))
        }
        _ => Ok(None),
    }
}

/// Deletes on `tx`: with what is found out about other rows before and after, and with the updates
/// and the jobs that go with it once a row is deleted.
async fn delete_in(
    tx: &mut TimedTransaction,
    req: &DeleteExecRequest,
) -> Result<DeleteExecResult, DbError> {
    let (table, reads) = (req.table, req.reads.clone());
    let (sql, params) = (req.compiled.sql.clone(), req.compiled.params.clone());
    let refused =
        move |e: sqlx::Error| PostgresErrorTranslator::translate_sqlx(&e, Some(table.table_name));
    let deleted_ids = tx.run(move |conn| {
        Box::pin(async move {
            let deleted_ids: Result<Vec<Uuid>, DbError> = async {
                for read in &reads {
                    read.before(conn).await?;
                }
                let rows = statement(&sql, &params)
                    .fetch_all(&mut *conn)
                    .await
                    .map_err(refused)?;
                rows.iter()
                    .map(|row| row.try_get::<Uuid, _>("_id").map_err(database_error))
                    .collect()
            }
            .await;
            Ok(deleted_ids)
        })
    });
    let deleted_ids = deleted_ids.await.map_err(database_error)??;
    let deleted = deleted_ids.len() as u64;
    let mut updated = Vec::new();
    if deleted > 0 {
        for update in &req.updates {
            updated.push(update_in(tx, update).await?);
        }
    }
    let (reads, jobs) = (req.reads.clone(), req.jobs.clone());
    let followed = tx.run(move |conn| {
        Box::pin(async move {
            let followed: Result<(), DbError> = async {
                for read in &reads {
                    read.after(conn).await?;
                }
                if deleted > 0 {
                    for job in &jobs {
                        job.queue_on(conn).await.map_err(refused)?;
                    }
                }
                Ok(())
            }
            .await;
            Ok(followed)
        })
    });
    followed.await.map_err(database_error)??;
    Ok(DeleteExecResult {
        deleted,
        deleted_ids,
        updated,
    })
}

/// Queues the entries of the audit log that tell of a change, in the transaction that writes it.
/// Each is tried until it is stored.
async fn queue_entries(
    tx: &mut TimedTransaction,
    entries: &[JobWithRecord],
) -> Result<(), DbError> {
    for entry in entries {
        let entry = entry.clone();
        tx.run(move |conn| Box::pin(async move { entry.queue_until_done_on(conn).await }))
            .await
            .map_err(database_error)?;
    }
    Ok(())
}

/// Writes what goes with the row `id`, which `tx` found as `before` and has changed since.
async fn write_with_record(
    tx: &mut TimedTransaction,
    table: &'static PgTableDescriptor,
    id: Uuid,
    writes: &Arc<dyn WritesWithRecord>,
    before: Option<PgRow>,
) -> Result<(), DbError> {
    let after = stored_columns(tx, table, id, writes.columns(), false).await?;
    let (Some(before), Some(after)) = (before, after) else {
        return Ok(());
    };
    let writes = Arc::clone(writes);
    tx.run(move |conn| Box::pin(async move { Ok(writes.write(conn, &before, &after).await) }))
        .await
        .map_err(database_error)?
}

/// Queues `job` in the transaction `tx`.
async fn queue_in(tx: &mut TimedTransaction, job: JobWithRecord) -> Result<(), DbError> {
    tx.run(move |conn| Box::pin(async move { job.queue_on(conn).await }))
        .await
        .map_err(database_error)
}

/// Notes in `awaited` what its row, which held `before`, was changed to on `tx`, and queues the
/// job that starts the workflows waiting for that.
pub(super) async fn queue_awaited(
    tx: &mut TimedTransaction,
    table: &'static PgTableDescriptor,
    awaited: &AwaitedUpdate,
    before: &PgRow,
) -> Result<(), DbError> {
    let after = stored_columns(tx, table, awaited.id, &awaited.columns(), false).await?;
    match after.and_then(|after| awaited.note(before, &after)) {
        Some(change) => queue_in(tx, change.job()).await,
        None => Ok(()),
    }
}

/// How one list of the rows an update writes changes.
struct ListWrite<'a> {
    join_table: &'a str,
    src_col: String,
    dst_col: String,
    /// The entries it loses: all it has where nothing says which.
    taken_off: Option<&'a [Uuid]>,
    added: &'a [Uuid],
}

/// Asks each of `limits` in the transaction `tx`, before anything is written there.
async fn decide_in(
    tx: &mut TimedTransaction,
    limits: &[Arc<dyn CreateLimit>],
) -> Result<(), DbError> {
    if limits.is_empty() {
        return Ok(());
    }
    let limits = limits.to_vec();
    tx.run(move |conn| Box::pin(async move { Ok(decide(&limits, conn).await) }))
        .await
        .map_err(database_error)?
}

/// Writes one update on `tx`, and answers how many rows it wrote. The rows and their lists are
/// written together: the update names the rows it wrote (`compile_update` aliases the table `t0`),
/// and each list of theirs is then replaced whole, or has entries added and taken off, in the same
/// transaction (Node: TypeORM's save of the relation, and `updateRowWithListEntries`). So is what
/// goes with a row.
async fn update_in(tx: &mut TimedTransaction, req: &UpdateExecRequest) -> Result<u64, DbError> {
    decide_in(tx, &req.limits).await?;
    let rows_before = rows_before(tx, req.table, &req.writes).await?;
    let awaited = match &req.awaited {
        Some(awaited) => {
            let columns = awaited.columns();
            let before = stored_columns(tx, req.table, awaited.id, &columns, true).await?;
            before.map(|before| (awaited, before))
        }
        None => None,
    };
    // Who may change a row can depend on one of its lists, its labels. PostgreSQL reads them as
    // they were when the `UPDATE` began, also where it then waited for somebody who changed them:
    // a list written after that would undo their change. So it begins once the row is held.
    let is_held = !req.writes.is_empty() || req.awaited.is_some();
    let held = single_pk_lookup_id(&req.branches).filter(|_| req.changes_a_list() && !is_held);
    if let Some(id) = held {
        stored_columns(tx, req.table, id, &["_id"], true).await?;
    }
    let returning = format!("{} RETURNING t0.\"_id\"", req.compiled.sql);
    let params_owned = req.compiled.params.clone();
    let written = tx
        .run(move |conn| {
            Box::pin(async move { statement(&returning, &params_owned).fetch_all(conn).await })
        })
        .await;
    let written = written
        .map_err(|e| PostgresErrorTranslator::translate_sqlx(&e, Some(req.table.table_name)))?;
    let mut ids = Vec::with_capacity(written.len());
    for row in &written {
        ids.push(row.try_get::<Uuid, _>("_id").map_err(database_error)?);
    }
    let mut list_writes: Vec<ListWrite<'_>> = Vec::new();
    for rep in &req.m2m_replacements {
        list_writes.push(ListWrite {
            join_table: &rep.join_table,
            src_col: rep.src_col.clone(),
            dst_col: rep.dst_col.clone(),
            taken_off: None,
            added: &rep.target_ids,
        });
    }
    for (name, change) in req.list_changes.iter().flatten() {
        let Some(rel) = find_relation(req.table, name) else {
            continue;
        };
        let Some(join_table) = rel.join_table else {
            continue;
        };
        let (src_col, dst_col) = join_table_columns(req.table, rel);
        list_writes.push(ListWrite {
            join_table,
            src_col,
            dst_col,
            taken_off: Some(&change.remove),
            added: &change.add,
        });
    }
    for list_write in list_writes {
        let ListWrite {
            join_table,
            src_col,
            dst_col,
            taken_off,
            added,
        } = list_write;
        let (q_jt, q_src, q_dst) = (
            quote_ident(join_table)?,
            quote_ident(&src_col)?,
            quote_ident(&dst_col)?,
        );
        // A list sent whole loses every entry first; one changed by entry loses those taken off.
        let delete = format!(
            "DELETE FROM {q_jt} WHERE {q_src} = ANY($1) AND ($2::uuid[] IS NULL OR {q_dst} = ANY($2))"
        );
        let ids_for_del = ids.clone();
        let taken_off_owned: Option<Vec<Uuid>> = taken_off.map(|s| s.to_vec());
        tx.run(move |conn| {
            Box::pin(async move {
                sqlx::query(compiled_sql(&delete))
                    .bind(&ids_for_del)
                    .bind(taken_off_owned.as_deref())
                    .execute(conn)
                    .await
                    .map(|_| ())
            })
        })
        .await
        .map_err(join_table_refusal(join_table))?;
        let insert = format!(
            "INSERT INTO {q_jt} ({q_src}, {q_dst}) SELECT s, d FROM UNNEST($1::uuid[]) AS s, UNNEST($2::uuid[]) AS d ON CONFLICT DO NOTHING"
        );
        let ids_for_ins = ids.clone();
        let added_owned = added.to_vec();
        tx.run(move |conn| {
            Box::pin(async move {
                sqlx::query(compiled_sql(&insert))
                    .bind(&ids_for_ins)
                    .bind(&added_owned)
                    .execute(conn)
                    .await
                    .map(|_| ())
            })
        })
        .await
        .map_err(join_table_refusal(join_table))?;
    }
    if ids.is_empty() {
        return Ok(0);
    }
    for ((id, writes), before) in req.writes.iter().zip(rows_before) {
        write_with_record(tx, req.table, *id, writes, before).await?;
    }
    // Its jobs go with them.
    if let Some((awaited, before)) = awaited {
        queue_awaited(tx, req.table, awaited, &before).await?;
    }
    if let Some(job) = req.job.clone() {
        queue_in(tx, job).await?;
    }
    queue_entries(tx, &req.entries).await?;
    Ok(ids.len() as u64)
}

/// The row `row_to_json` wrote as text in `_row`: read however deep a column of it nests, so
/// one row never keeps the rest of its list from being read.
fn row_json(row: &sqlx::postgres::PgRow) -> Result<Value, DbError> {
    let text: &str = row.try_get("_row").map_err(database_error)?;
    read_stored_json(text).map_err(database_error)
}

#[async_trait]
impl PgExecutor for SqlxPgExecutor {
    async fn find(&self, req: &FindExecRequest) -> Result<Vec<PgRow>, DbError> {
        let wrapped = format!(
            "SELECT row_to_json(_ou_r)::text AS _row FROM ({}) AS _ou_r",
            req.compiled.sql
        );
        self.fetch_records(&wrapped, req)
            .await
            .map_err(|error| failed_read(error, req.table.table_name))
    }

    async fn count(&self, req: &CountExecRequest) -> Result<u64, DbError> {
        let rows = self
            .fetch_rows(
                &req.compiled.sql,
                &req.compiled.params,
                req.use_read_replica,
            )
            .await
            .map_err(|e| PostgresErrorTranslator::translate_sqlx(&e, Some(req.table.table_name)))?;
        let row = rows
            .first()
            .ok_or_else(|| database_error("the count answered no row"))?;
        let c: i64 = row.try_get("count").map_err(database_error)?;
        Ok(u64::try_from(c).unwrap_or(0))
    }

    async fn count_by_group(
        &self,
        req: &CountByGroupExecRequest,
    ) -> Result<CountByGroupResult, DbError> {
        let wrapped = format!(
            "SELECT row_to_json(_ou_g)::text AS _row FROM ({}) AS _ou_g",
            req.compiled.sql
        );
        let rows = self
            .fetch_rows(&wrapped, &req.compiled.params, req.use_read_replica)
            .await
            .map_err(|e| PostgresErrorTranslator::translate_sqlx(&e, Some(req.table.table_name)))?;
        let has_more = rows.len() > COUNT_BY_GROUP_MAX_GROUPS;
        let mut groups = Vec::with_capacity(rows.len().min(COUNT_BY_GROUP_MAX_GROUPS));
        for row in rows.into_iter().take(COUNT_BY_GROUP_MAX_GROUPS) {
            if let Value::Object(mut obj) = row_json(&row)? {
                let count = obj
                    .remove("_count")
                    .as_ref()
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let values: BTreeMap<String, Value> = obj.into_iter().collect();
                groups.push(CountByGroupRow { values, count });
            }
        }
        Ok(CountByGroupResult { groups, has_more })
    }

    async fn insert(&self, req: &InsertExecRequest) -> Result<InsertExecResult, DbError> {
        let mut tx = self.primary.begin().await.map_err(database_error)?;
        if let Err(refusal) = decide_in(&mut tx, &req.limits).await {
            // Nothing is written yet, so the connection can go back to the pool.
            tx.rollback().await.map_err(database_error)?;
            return Err(refusal);
        }
        let insert_sql = format!(
            "WITH _ou_r AS ({}) SELECT row_to_json(_ou_r)::text AS _row FROM _ou_r",
            req.compiled.sql
        );
        let insert_params = req.compiled.params.clone();
        let inserted = tx
            .run(move |conn| {
                Box::pin(
                    async move { statement(&insert_sql, &insert_params).fetch_one(conn).await },
                )
            })
            .await;
        let inserted = inserted
            .map_err(|e| PostgresErrorTranslator::translate_sqlx(&e, Some(req.table.table_name)))?;
        for row in &req.rows {
            insert_with_record(&mut tx, row).await?;
        }
        if let Some(src_id) = req.row.get("_id").and_then(|v| extract_uuid(v).ok()) {
            for m2m in &req.m2m_writes {
                let q_jt = quote_ident(&m2m.join_table)?;
                let q_src = quote_ident(&m2m.src_col)?;
                let q_dst = quote_ident(&m2m.dst_col)?;
                let sql = format!(
                    "INSERT INTO {q_jt} ({q_src}, {q_dst}) VALUES ($1, $2) ON CONFLICT DO NOTHING"
                );
                for &dst in &m2m.target_ids {
                    let sql_owned = sql.clone();
                    let linked = tx
                        .run(move |conn| {
                            Box::pin(async move {
                                sqlx::query(compiled_sql(&sql_owned))
                                    .bind(src_id)
                                    .bind(dst)
                                    .execute(conn)
                                    .await
                                    .map(|_| ())
                            })
                        })
                        .await;
                    linked.map_err(join_table_refusal(&m2m.join_table))?;
                }
            }
        }
        let mut updated = Vec::with_capacity(req.updates.len());
        for update in &req.updates {
            updated.push(update_in(&mut tx, update).await?);
        }
        let mut record = req.row.clone();
        if let Value::Object(mut filled_in) = row_json(&inserted)? {
            decode_bytea_row(req.table, &mut filled_in);
            record.extend(filled_in.into_iter().filter(|(_, value)| !value.is_null()));
        }
        for writes in &req.writes {
            let (writes, new) = (Arc::clone(writes), record.clone());
            tx.run(move |conn| {
                Box::pin(async move { Ok(writes.write(conn, &PgRow::new(), &new).await) })
            })
            .await
            .map_err(database_error)??;
        }
        if let Some(job) = req.job.clone() {
            tx.run(move |conn| Box::pin(async move { job.queue_on(conn).await }))
                .await
                .map_err(database_error)?;
        }
        queue_entries(&mut tx, &req.entries).await?;
        tx.commit().await.map_err(database_error)?;
        Ok(InsertExecResult {
            row: record,
            updated,
        })
    }

    async fn update(&self, req: &UpdateExecRequest) -> Result<u64, DbError> {
        let goes_alone = req.limits.is_empty()
            && req.writes.is_empty()
            && req.job.is_none()
            && req.awaited.is_none()
            && req.entries.is_empty();
        if !req.changes_a_list() && goes_alone {
            let sql_owned = req.compiled.sql.clone();
            let params_owned = req.compiled.params.clone();
            let res = self
                .primary
                .execute_with(move |conn| {
                    Box::pin(
                        async move { execute_by_itself(conn, &sql_owned, &params_owned).await },
                    )
                })
                .await;
            let res = res.map_err(|e| {
                PostgresErrorTranslator::translate_sqlx(&e, Some(req.table.table_name))
            })?;
            return Ok(res.rows_affected());
        }
        let mut tx = self.primary.begin().await.map_err(database_error)?;
        let written = update_in(&mut tx, req).await?;
        tx.commit().await.map_err(database_error)?;
        Ok(written)
    }

    async fn delete(&self, req: &DeleteExecRequest) -> Result<DeleteExecResult, DbError> {
        let refused = |e: sqlx::Error| {
            PostgresErrorTranslator::translate_sqlx(&e, Some(req.table.table_name))
        };
        let goes_alone = req.jobs.is_empty()
            && req.reads.is_empty()
            && req.updates.is_empty()
            && req.entries.is_empty();
        if goes_alone {
            let sql_owned = req.compiled.sql.clone();
            let params_owned = req.compiled.params.clone();
            let rows = self.primary.execute_with(move |conn| {
                Box::pin(async move { fetch_by_itself(conn, &sql_owned, &params_owned).await })
            });
            let rows = rows.await.map_err(refused)?;
            let deleted_ids: Vec<Uuid> = rows
                .iter()
                .map(|row| row.try_get::<Uuid, _>("_id").map_err(database_error))
                .collect::<Result<_, _>>()?;
            return Ok(DeleteExecResult {
                deleted: deleted_ids.len() as u64,
                deleted_ids,
                updated: Vec::new(),
            });
        }
        // Dropped on an error, which ends it at once: none of its locks outlives a failed delete.
        let mut tx = self.primary.begin().await.map_err(database_error)?;
        let written = delete_in(&mut tx, req).await?;
        if written.deleted > 0 {
            queue_entries(&mut tx, &req.entries).await?;
        }
        tx.commit().await.map_err(refused)?;
        Ok(written)
    }

    async fn lock_list<'a>(
        &'a self,
        req: &LockListExecRequest,
    ) -> Result<Box<dyn LockedList + 'a>, DbError> {
        let compiled = compile_list_lock(req)?;
        let mut tx = self.primary.begin().await.map_err(database_error)?;
        let sql_owned = compiled.sql;
        let params_owned = compiled.params;
        let rows = tx
            .run(move |conn| {
                Box::pin(async move { statement(&sql_owned, &params_owned).fetch_all(conn).await })
            })
            .await;
        let rows = rows
            .map_err(|e| PostgresErrorTranslator::translate_sqlx(&e, Some(req.table.table_name)))?;
        let mut places = Vec::with_capacity(rows.len());
        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(database_error)?;
            let order: Option<i64> = row.try_get("order").map_err(database_error)?;
            let created: Option<DateTime<Utc>> =
                row.try_get("createdAt").map_err(database_error)?;
            let created = created.map(|at| at.to_rfc3339_opts(SecondsFormat::Micros, true));
            places.push((id.to_string(), order, created));
        }
        Ok(Box::new(SqlxLockedList {
            tx,
            req: req.clone(),
            places,
        }))
    }

    async fn read_m2m_pairs(
        &self,
        join_table: &str,
        src_col: &str,
        dst_col: &str,
        src_ids: &[Uuid],
    ) -> Result<Vec<(Uuid, Uuid)>, DbError> {
        if src_ids.is_empty() {
            return Ok(Vec::new());
        }
        let compiled = compile_m2m_batch_read(join_table, src_col, dst_col, src_ids)?;
        self.primary
            .execute_with(move |conn| Box::pin(read_links(conn, compiled)))
            .await
            .map_err(|error| failed_read(error, join_table))
    }

    async fn read_owners(
        &self,
        owner_user_table: &str,
        owner_team_table: &str,
        fk_col: &str,
        record_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, (Vec<Uuid>, Vec<Uuid>)>, DbError> {
        let mut result: HashMap<Uuid, (Vec<Uuid>, Vec<Uuid>)> = HashMap::new();
        if record_ids.is_empty() {
            return Ok(result);
        }
        let q_ut = quote_ident(owner_user_table)?;
        let q_tt = quote_ident(owner_team_table)?;
        let q_fk = quote_ident(fk_col)?;
        let q_records = quote_table_ident(records_owned_in(owner_user_table)?)?;
        // An owner row of another project than its record's makes nobody its owner.
        let owners = |owner_column: &str, owners: &str| {
            format!(
                "SELECT o.{q_fk}, o.\"{owner_column}\" FROM {owners} o INNER JOIN {q_records} r ON r.\"_id\" = o.{q_fk} AND r.\"projectId\" = o.\"projectId\" WHERE o.{q_fk} = ANY($1::uuid[]) AND o.\"deletedAt\" IS NULL"
            )
        };
        let u_sql = owners("userId", &q_ut);
        let t_sql = owners("teamId", &q_tt);
        let ids_u = record_ids.to_vec();
        let u_rows = self
            .primary
            .execute_with(move |conn| {
                Box::pin(async move {
                    sqlx::query(compiled_sql(&u_sql))
                        .bind(&ids_u)
                        .fetch_all(conn)
                        .await
                })
            })
            .await
            .map_err(database_error)?;
        for row in u_rows {
            if let (Ok(rec), Ok(uid)) = (
                row.try_get::<Uuid, _>(fk_col),
                row.try_get::<Uuid, _>("userId"),
            ) {
                result.entry(rec).or_default().0.push(uid);
            }
        }
        let ids_t = record_ids.to_vec();
        let t_rows = self
            .primary
            .execute_with(move |conn| {
                Box::pin(async move {
                    sqlx::query(compiled_sql(&t_sql))
                        .bind(&ids_t)
                        .fetch_all(conn)
                        .await
                })
            })
            .await
            .map_err(database_error)?;
        for row in t_rows {
            if let (Ok(rec), Ok(tid)) = (
                row.try_get::<Uuid, _>(fk_col),
                row.try_get::<Uuid, _>("teamId"),
            ) {
                result.entry(rec).or_default().1.push(tid);
            }
        }
        Ok(result)
    }

    fn primary_pool(&self) -> Option<&PgPool> {
        Some(self.primary.pool())
    }

    async fn snapshot_row_for_diff(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        columns: &[String],
    ) -> Result<Option<PgRow>, DbError> {
        let mut selected: Vec<String> = Vec::with_capacity(columns.len() + 1);
        selected.push("t0.\"_id\"".to_string());
        for col in columns {
            if col == "_id" || find_column(table, col).is_none() {
                continue;
            }
            let expr = select_column_sql(table.table_name, col, "t0")?;
            if !selected.contains(&expr) {
                selected.push(expr);
            }
        }
        let q_table = quote_table_ident(table.table_name)?;
        let deleted_clause = if find_column(table, "deletedAt").is_some() {
            " AND t0.\"deletedAt\" IS NULL"
        } else {
            ""
        };
        let sql = format!(
            "SELECT row_to_json(_ou_r)::text AS _row FROM (SELECT {} FROM {q_table} t0 WHERE t0.\"_id\" = $1{deleted_clause} LIMIT 1) AS _ou_r",
            selected.join(", ")
        );
        let row = self
            .primary
            .execute_with(move |conn| {
                Box::pin(async move {
                    sqlx::query(compiled_sql(&sql))
                        .bind(id)
                        .fetch_optional(conn)
                        .await
                })
            })
            .await;
        let row =
            row.map_err(|e| PostgresErrorTranslator::translate_sqlx(&e, Some(table.table_name)))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let Value::Object(mut obj) = row_json(&row)? else {
            return Ok(None);
        };
        decode_bytea_row(table, &mut obj);
        Ok(Some(obj))
    }
}
