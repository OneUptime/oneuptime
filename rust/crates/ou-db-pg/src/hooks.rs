//! A model's hooks: what Node's `DatabaseService` subclasses override around a create, a
//! read, an update, a delete and a move in a list (`onBeforeCreate`, `onCreateSuccess`, ...),
//! what each is handed and may change, and the registry every crate adds its models' hooks
//! to. `PgService` runs a table's hooks at the points `DatabaseService` runs them.
//!
//! A crate that owns models' hooks exports one function that registers them, with what they
//! need, into a [`PgHookRegistry`]; the server builds one registry from every crate's and
//! hands it to each `PgService` through `PgServiceConfig::hooks`.

pub mod create_limit;
pub mod people_limit;

use crate::job_with_record::JobWithRecord;
use crate::metadata::find_table;
use crate::project_references::ProjectReferenceWrite;
use crate::props::{DbError, InteractionProps};
use crate::query::{extract_uuid, ScopePredicate, SortDirection};
use crate::reads_with_delete::ReadsWithDelete;
use crate::record_rows::RowWithRecord;
use crate::service::{ListChanges, MovedRow, PgHooks, PgRow, PgService};
use crate::writes_with_record::WritesWithRecord;
use crate::written_rows::WrittenRowsListener;
use async_trait::async_trait;
use create_limit::CreateLimit;
use ou_schema_ir::PgTableDescriptor;
use ou_wire::LIMIT_MAX;
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};
use std::any::Any;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Display;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use thiserror::Error;
use uuid::Uuid;

/// What a write's `on_before_*` hook hands on to the same write's later hooks (Node's
/// `carryForward`): anything, such as the rows as they were before an update, or a lock to
/// let go of once the write is done.
#[derive(Default)]
pub struct CarryForward(Option<Box<dyn Any + Send + Sync>>);

impl CarryForward {
    /// Carries `value` forward.
    pub fn new<T: Any + Send + Sync>(value: T) -> Self {
        Self(Some(Box::new(value)))
    }

    /// Whether nothing is carried forward.
    pub fn is_none(&self) -> bool {
        self.0.is_none()
    }

    /// What is carried forward, when it is a `T`.
    pub fn get<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.0.as_deref()?.downcast_ref()
    }

    /// What is carried forward, to change, when it is a `T`.
    pub fn get_mut<T: Any + Send + Sync>(&mut self) -> Option<&mut T> {
        self.0.as_deref_mut()?.downcast_mut()
    }

    /// Takes what is carried forward, when it is a `T`, and leaves nothing; anything else
    /// stays.
    pub fn take<T: Any + Send + Sync>(&mut self) -> Option<T> {
        match self.0.take()?.downcast::<T>() {
            Ok(value) => Some(*value),
            Err(other) => {
                self.0 = Some(other);
                None
            }
        }
    }
}

impl std::fmt::Debug for CarryForward {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("CarryForward")
            .field(&if self.is_none() { "none" } else { "some" })
            .finish()
    }
}

/// A create, as its hooks are handed it (Node's `CreateBy`).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CreateBy {
    /// The record to create.
    pub data: PgRow,
    /// What the create carries beside the record, for its hooks (Node's `miscDataProps`).
    pub misc_data_props: Map<String, Value>,
    /// Who creates it.
    pub props: InteractionProps,
    /// The fields of the caller's record the create leaves out, for the caller to be told
    /// (Node's `fieldsLeftOut`).
    pub fields_left_out: Vec<String>,
    /// Columns OneUptime itself writes on this create (Node's `ServerSetColumns`), such as
    /// an owner row an import adds already marked as told. They are written after the
    /// caller's own columns are checked, so the caller's permissions do not decide them.
    /// Only server code sets them: nothing a request sends reaches this map. The hooks find
    /// them in `data`, and here which of its columns they are.
    pub server_set_columns: PgRow,
    /// Set only by server code (never from request JSON) when the caller will add owner rows
    /// after `create` returns and release `RecordCreatedFollowUp` itself (Node's
    /// `CreatedNotificationHold`, as the `Caller`, e.g. `ToolImportApplier::create_policy`).
    pub caller_holds_follow_up: bool,
    /// What the create is decided by together with its `INSERT` (Node's `getCreateLimit`): its
    /// `on_before_create` hooks add to it (`ProjectCountLimit::hold`), and so may the server code
    /// that asks for the create.
    pub limits: Vec<Arc<dyn CreateLimit>>,
    /// What else is written with the record, in the transaction that writes it. Only server code /
    /// hooks set them.
    pub writes: Vec<Arc<dyn WritesWithRecord>>,
}

impl CreateBy {
    /// A create of `data` by `props`.
    pub fn new(data: PgRow, props: InteractionProps) -> Self {
        Self {
            data,
            misc_data_props: Map::new(),
            props,
            fields_left_out: Vec::new(),
            server_set_columns: PgRow::new(),
            caller_holds_follow_up: false,
            limits: Vec::new(),
            writes: Vec::new(),
        }
    }
}

/// A read, as its hooks are handed it (Node's `FindBy`).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct FindBy {
    /// The rows to read.
    pub query: Map<String, Value>,
    /// The columns to read of them, and of their related records; all when `None`.
    pub select: Option<Map<String, Value>>,
    /// Their order. One of several columns says in `sort_keys` which goes first
    /// ([`FindBy::in_order_of`]).
    pub sort: Option<Map<String, Value>>,
    /// The columns of `sort`, the one that goes first before the others: a JSON object alone has
    /// its keys in the order of the alphabet.
    pub sort_keys: Option<Vec<String>>,
    /// How many to pass over.
    pub skip: u64,
    /// How many to read at most.
    pub limit: u32,
    /// Who reads them.
    pub props: InteractionProps,
    /// Whether deleted rows are read too (Node's `withDeleted`).
    pub include_deleted: bool,
    /// What the server holds the read to besides `query`: conditions a hook adds that no
    /// caller sends - Node's privacy filters (`record_privacy`), which its hooks write into the
    /// query as raw SQL. Each holds on every row the read reaches, beside the caller's
    /// permissions, and none is weighed against the columns the caller may read.
    pub narrowed_by: Vec<ScopePredicate>,
}

impl FindBy {
    /// A read by `props` of the rows `query` matches, `LIMIT_MAX` of them at most.
    pub fn new(query: Map<String, Value>, props: InteractionProps) -> Self {
        Self {
            query,
            select: None,
            sort: None,
            sort_keys: None,
            skip: 0,
            limit: LIMIT_MAX,
            props,
            include_deleted: false,
            narrowed_by: Vec::new(),
        }
    }

    /// The same rows in the order of `columns`: by the first of them, and by each other one where
    /// those before it are the same. Rows that all of them leave the same are in the order of
    /// their list, where the table is one, and of their IDs.
    pub fn in_order_of(mut self, columns: &[(&str, SortDirection)]) -> Self {
        let named = |(column, _): &(&str, SortDirection)| (*column).to_string();
        self.sort_keys = Some(columns.iter().map(named).collect());
        self.sort = Some(
            columns
                .iter()
                .map(|(column, direction)| ((*column).to_string(), json!(direction.as_sql())))
                .collect(),
        );
        self
    }
}

/// A count, as its hooks are handed it (Node's `CountBy`).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CountBy {
    /// The rows to count.
    pub query: Map<String, Value>,
    /// Who counts them.
    pub props: InteractionProps,
    /// What the server holds the count to besides `query` (see `FindBy::narrowed_by`).
    pub narrowed_by: Vec<ScopePredicate>,
}

impl CountBy {
    /// A count by `props` of the rows `query` matches.
    pub fn new(query: Map<String, Value>, props: InteractionProps) -> Self {
        Self {
            query,
            props,
            narrowed_by: Vec::new(),
        }
    }
}

/// An update, as its hooks are handed it (Node's `UpdateBy`).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct UpdateBy {
    /// The rows to update.
    pub query: Map<String, Value>,
    /// What to write to them.
    pub data: PgRow,
    /// Entries to add to and take off the lists of the one row it writes (`addToList` /
    /// `removeFromList`). Its hooks find none here: `data` holds each of these lists whole, as
    /// the entries leave it.
    pub list_changes: Option<ListChanges>,
    /// The entries it was sent with, for the hooks of a record that goes by another list than
    /// the one it holds.
    pub entries_sent: ListChanges,
    /// How many of the rows to pass over.
    pub skip: u64,
    /// How many of them to update at most.
    pub limit: u32,
    /// What the update carries beside its data, for its hooks (Node's `miscDataProps`).
    pub misc_data_props: Map<String, Value>,
    /// Who updates them.
    pub props: InteractionProps,
    /// What the server holds the update to besides `query` (see `FindBy::narrowed_by`): it
    /// writes only rows that meet each, and reads only those for the hooks that read the rows
    /// it writes.
    pub narrowed_by: Vec<ScopePredicate>,
    /// When `true`, an on-update workflow event reaches only workflows that explicitly watch
    /// a column this update changed (`HEARD_ONLY_WHERE_WATCHED_KEY`, issue `#9019` / `#14146`).
    pub heard_only_where_watched: bool,
    /// Columns the database computes in the `UPDATE` itself, keyed by column name with an SQL
    /// expression over the row's own columns (Node's `DatabaseService.getRowWriteSql`).
    ///
    /// Set only by server code or hooks, never by client input. Each valid column here overrides
    /// any literal in `data` for that column during SQL compilation, counts as changing before
    /// the write (what PostgreSQL will store is unknown until the `UPDATE` runs), and is compared
    /// against its post-write stored value afterward so realtime and workflow events follow what
    /// the database actually changed.
    pub row_write_sql: BTreeMap<String, String>,
    /// Columns OneUptime itself writes on this update (mirrors `CreateBy::server_set_columns`),
    /// merged into `data` after caller permissions are checked so they commit atomically in the
    /// same `UPDATE` statement. Only server code / hooks set them.
    pub server_set_columns: PgRow,
    /// Columns the audit log's entry of this update names even where the log leaves them out
    /// because only OneUptime writes them, or because nobody may read them (Node's
    /// `auditLogIncludeColumns`): the ones that say what a person did. One nobody may read, or a
    /// secret, is recorded as changed and never with its value. Only server code / hooks set
    /// them.
    pub audit_log_include_columns: Vec<String>,
    /// The job that goes with each row it writes, by the row's id: queued in the transaction
    /// that writes the row. Only server code / hooks set them.
    pub jobs: HashMap<Uuid, JobWithRecord>,
    /// What else changes with each row it writes, in the transaction that writes the row. Only
    /// server code / hooks set them.
    pub writes: Vec<Arc<dyn WritesWithRecord>>,
}

impl UpdateBy {
    /// An update by `props` of the rows `query` matches, `LIMIT_MAX` of them at most.
    pub fn new(query: Map<String, Value>, data: PgRow, props: InteractionProps) -> Self {
        Self {
            query,
            data,
            list_changes: None,
            entries_sent: ListChanges::new(),
            skip: 0,
            limit: LIMIT_MAX,
            misc_data_props: Map::new(),
            props,
            narrowed_by: Vec::new(),
            heard_only_where_watched: false,
            row_write_sql: BTreeMap::new(),
            server_set_columns: PgRow::new(),
            audit_log_include_columns: Vec::new(),
            jobs: HashMap::new(),
            writes: Vec::new(),
        }
    }

    /// An update by `props` of the row `id` (Node's `updateOneById`).
    pub fn by_id(id: Uuid, data: PgRow, props: InteractionProps) -> Self {
        let mut update_by = Self::new(id_query(id), data, props);
        update_by.limit = 1;
        update_by
    }

    /// Empties `column` in the rows `ids` of those it writes, and leaves it as it is in the
    /// others.
    pub fn empty_in_rows(&mut self, column: &'static str, ids: &[Uuid]) {
        if ids.is_empty() {
            return;
        }
        let ids: Vec<String> = ids.iter().map(|id| format!("'{id}'")).collect();
        self.row_write_sql.insert(
            column.to_string(),
            format!(
                r#"CASE WHEN "_id" IN ({}) THEN NULL ELSE "{column}" END"#,
                ids.join(", ")
            ),
        );
    }
}

/// A delete, as its hooks are handed it (Node's `DeleteBy`).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct DeleteBy {
    /// The rows to delete.
    pub query: Map<String, Value>,
    /// How many of the rows to pass over.
    pub skip: u64,
    /// How many of them to delete at most.
    pub limit: u32,
    /// What the delete carries, for its hooks (Node's `miscDataProps`).
    pub misc_data_props: Map<String, Value>,
    /// Who deletes them.
    pub props: InteractionProps,
    /// What the server holds the delete to besides `query` (see `FindBy::narrowed_by`): it
    /// deletes only rows that meet each, and reads only those for the hooks that read the rows
    /// it deletes.
    pub narrowed_by: Vec<ScopePredicate>,
    /// Whether the delete finds the rows deleted before (`deletedAt` set) too: true for a
    /// delete for good (`PgService::hard_delete_by`), which takes them, as Node's
    /// `hardDeleteBy` did - so the daily purge of rows soft deleted long ago finds them, and
    /// a hook's read of the rows it deletes (`find_rows_and_hold_delete_to_them`) reads them
    /// too (Node's `hardDeletes`).
    pub finds_deleted_rows: bool,
    /// Jobs that go with the delete: queued in the transaction that deletes the rows, where it
    /// finds any. Only server code / hooks set them.
    pub jobs: Vec<JobWithRecord>,
    /// What a hook finds out about other rows, or writes of them, in the transaction that deletes
    /// the rows.
    pub reads: Vec<Arc<dyn ReadsWithDelete>>,
}

impl DeleteBy {
    /// A delete by `props` of the rows `query` matches, `LIMIT_MAX` of them at most.
    pub fn new(query: Map<String, Value>, props: InteractionProps) -> Self {
        Self {
            query,
            skip: 0,
            limit: LIMIT_MAX,
            misc_data_props: Map::new(),
            props,
            narrowed_by: Vec::new(),
            finds_deleted_rows: false,
            jobs: Vec::new(),
            reads: Vec::new(),
        }
    }

    /// A delete by `props` of the row `id` (Node's `deleteOneById`).
    pub fn by_id(id: Uuid, props: InteractionProps) -> Self {
        let mut delete_by = Self::new(id_query(id), props);
        delete_by.limit = 1;
        delete_by
    }
}

/// The query naming the one row `id`.
pub(crate) fn id_query(id: Uuid) -> Map<String, Value> {
    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(id.to_string()));
    query
}

/// Why a step of a create failed.
pub trait StepFailure: Display {
    /// Whether what the step asked for was refused, as it would be at another try. Anything else
    /// may pass.
    fn is_refusal(&self) -> bool {
        false
    }
}

impl StepFailure for DbError {
    fn is_refusal(&self) -> bool {
        DbError::is_refusal(self)
    }
}

impl StepFailure for sqlx::Error {}

impl StepFailure for String {}

/// What two steps came to, the second of which failed with `error`: the failure of the first, but
/// not where that was refused and this one may pass.
pub fn and_failed(first: Result<(), DbError>, error: DbError) -> Result<(), DbError> {
    match first {
        Err(first) if !first.is_refusal() || error.is_refusal() => Err(first),
        _ => Err(error),
    }
}

/// Whether a step of a create failed and is left to do, once everything else is done.
#[derive(Debug, Default)]
pub struct StepsLeft(AtomicBool);

impl StepsLeft {
    /// Says that a step is left to do.
    pub fn leave(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// Whether a step is left to do.
    pub fn are_any(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    /// Leaves a step that failed with `error`, unless what it asked for was refused: it would be
    /// again.
    pub fn leave_unless_refused(&self, error: &impl StepFailure) {
        if !error.is_refusal() {
            self.leave();
        }
    }

    /// What a step gave, or `fallback` when it failed: its failure is logged as `message` says,
    /// and the step is left to do, unless what it asked for was refused.
    pub fn or_left<T>(&self, step: Result<T, impl StepFailure>, fallback: T, message: &str) -> T {
        step.unwrap_or_else(|error| {
            tracing::error!("{message}: {error}");
            self.leave_unless_refused(&error);
            fallback
        })
    }
}

/// A create as `on_before_create` leaves it, and what it carries forward (Node's `OnCreate`).
#[derive(Debug)]
#[non_exhaustive]
pub struct OnCreate {
    /// The create, as the hook leaves it: the create goes on with its data and props.
    pub create_by: CreateBy,
    /// What the create answers instead of its record, which is kept: a hook that could not do all
    /// that was asked for with the record says so here, and everything that follows the create is
    /// done first.
    pub shortfall: Option<DbError>,
    /// What the hook hands on to the create's later hooks.
    pub carry_forward: CarryForward,
    /// Rows of other tables to write in the transaction that writes the record, which
    /// `on_create_permitted` sets: the record is never there without them. `on_create_success`
    /// has each announced ([`PgService::announce_create`]).
    pub rows: Vec<RowWithRecord>,
    /// Whether the record starts the workflows that listen for a new one of its kind, once
    /// `on_create_success` returns: true unless that hook says otherwise (a Node service's
    /// `onTriggerWorkflow` that leaves a record out).
    pub starts_workflows: bool,
    /// Updates to write in the transaction that writes the record, which `on_create_permitted`
    /// sets: the record and all of them are written, or nothing is. The checks and hooks of each
    /// run as [`PgService::update_by`] runs them, those after its write before the record's own
    /// `on_create_success`.
    pub updates: Vec<(&'static PgTableDescriptor, UpdateBy)>,
    /// A job to queue in the transaction that writes the record, which `on_create_permitted`
    /// sets: the one that goes on with the create should its server stop.
    pub job: Option<JobWithRecord>,
    /// Set on a create that goes on after its server stopped, or after a step of it failed
    /// ([`PgService::go_on_with_create`], [`PgService::finish_create`]), to what the hooks had
    /// handed on then: a step of `on_create_success` that is done already is not done again.
    pub resumed: Option<Value>,
    /// Whether a step of the create failed and is left to do. A record whose `job` goes on with
    /// its create has it done then.
    pub steps_left: StepsLeft,
}

impl OnCreate {
    /// `create_by`, carrying nothing forward.
    pub fn new(create_by: CreateBy) -> Self {
        Self::with_carry_forward(create_by, CarryForward::default())
    }

    /// `create_by`, carrying `carry_forward` forward.
    pub fn with_carry_forward(create_by: CreateBy, carry_forward: CarryForward) -> Self {
        Self {
            create_by,
            shortfall: None,
            carry_forward,
            rows: Vec::new(),
            starts_workflows: true,
            updates: Vec::new(),
            job: None,
            resumed: None,
            steps_left: StepsLeft::default(),
        }
    }

    /// Takes what the hook handed on to its `on_create_success`, when it is a `T`: what it
    /// carried forward, or, in a create that goes on after its server stopped, what its job
    /// kept of that.
    pub fn take_handed_on<T: DeserializeOwned + Any + Send + Sync>(&mut self) -> Option<T> {
        let kept = match &self.resumed {
            None => return self.carry_forward.take(),
            Some(Value::Null) => return None,
            Some(kept) => kept.clone(),
        };
        serde_json::from_value(kept)
            .inspect_err(|error| {
                tracing::error!(%error, "what a create's job kept for its later steps could not be read");
            })
            .ok()
    }
}

/// A read as `on_before_find` leaves it, and what it carries forward (Node's `OnFind`).
#[derive(Debug)]
#[non_exhaustive]
pub struct OnFind {
    /// The read, as the hook leaves it: the read goes on with its query, select, sort,
    /// skip, limit and props.
    pub find_by: FindBy,
    /// What the hook hands on to `on_find_success`.
    pub carry_forward: CarryForward,
}

impl OnFind {
    /// `find_by`, carrying nothing forward.
    pub fn new(find_by: FindBy) -> Self {
        Self::with_carry_forward(find_by, CarryForward::default())
    }

    /// `find_by`, carrying `carry_forward` forward.
    pub fn with_carry_forward(find_by: FindBy, carry_forward: CarryForward) -> Self {
        Self {
            find_by,
            carry_forward,
        }
    }
}

/// An update as `on_before_update` leaves it, and what it carries forward (Node's `OnUpdate`).
#[derive(Debug)]
#[non_exhaustive]
pub struct OnUpdate {
    /// The update, as the hook leaves it: the update goes on with its query, data and props.
    pub update_by: UpdateBy,
    /// What the hook hands on to the update's later hooks.
    pub carry_forward: CarryForward,
}

impl OnUpdate {
    /// `update_by`, carrying nothing forward.
    pub fn new(update_by: UpdateBy) -> Self {
        Self::with_carry_forward(update_by, CarryForward::default())
    }

    /// `update_by`, carrying `carry_forward` forward.
    pub fn with_carry_forward(update_by: UpdateBy, carry_forward: CarryForward) -> Self {
        Self {
            update_by,
            carry_forward,
        }
    }
}

/// A delete as `on_before_delete` leaves it, and what it carries forward (Node's `OnDelete`).
#[derive(Debug)]
#[non_exhaustive]
pub struct OnDelete {
    /// The delete, as the hook leaves it: the delete goes on with its query and props.
    pub delete_by: DeleteBy,
    /// What the hook hands on to the delete's later hooks.
    pub carry_forward: CarryForward,
    /// Updates to write in the transaction that deletes the rows, once one is deleted, which
    /// `on_before_delete` sets: the rows go and all of them are written, or nothing is. The checks
    /// and hooks of each run as [`PgService::update_by`] runs them, those after its write before
    /// `on_delete_success`.
    pub updates: Vec<(&'static PgTableDescriptor, UpdateBy)>,
}

impl OnDelete {
    /// `delete_by`, carrying nothing forward.
    pub fn new(delete_by: DeleteBy) -> Self {
        Self::with_carry_forward(delete_by, CarryForward::default())
    }

    /// `delete_by`, carrying `carry_forward` forward.
    pub fn with_carry_forward(delete_by: DeleteBy, carry_forward: CarryForward) -> Self {
        Self {
            delete_by,
            carry_forward,
            updates: Vec::new(),
        }
    }
}

/// Which step of a create, update or delete failed (Node's `WriteStep`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteStep {
    /// The write itself: its `INSERT`, `UPDATE` or `DELETE`.
    Write,
    /// A step around it - a check, a hook, a helper - before the write started or once it
    /// was done: never the write itself.
    AroundWrite,
}

/// What a write's error hook is told of the step that failed (Node's `StatementContext`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailedStatement {
    /// The step that failed.
    pub failed_step: WriteStep,
    /// Whether the write runs in a transaction of its own (a create's, an update's): only its
    /// `COMMIT`, unanswered, may still apply.
    pub in_own_transaction: bool,
}

impl FailedStatement {
    /// A step around the write failed.
    pub const AROUND_WRITE: Self = Self {
        failed_step: WriteStep::AroundWrite,
        in_own_transaction: false,
    };

    /// The write itself failed.
    pub fn write(in_own_transaction: bool) -> Self {
        Self {
            failed_step: WriteStep::Write,
            in_own_transaction,
        }
    }
}

/// Where a hook runs: the service the operation runs through - for the hook's own reads and
/// writes, of its table or another, as a Node service calls other services - and the table
/// whose hooks run.
#[derive(Debug, Clone, Copy)]
pub struct HookContext<'a> {
    /// The service the operation runs through.
    pub service: &'a PgService,
    /// The table whose hooks run.
    pub table: &'static PgTableDescriptor,
}

/// A model's hooks: the methods of Node's `DatabaseService` its service overrides, each run by
/// `PgService` at the point `DatabaseService` runs it, handed what it is handed and able to
/// change what it may change. Each does nothing unless overridden.
///
/// Every hook but the error hooks and the hooks of a move in a list is skipped when the
/// operation's props say `ignore_hooks`. A hook that fails fails the operation; the error
/// hooks are then told.
#[async_trait]
pub trait ModelHooks: Send + Sync {
    /// Node's `onBeforeCreate`: once the caller's record has passed the create's checks and
    /// before anything is written. The create goes on with the data and props of the
    /// `CreateBy` the hook returns; columns the hook writes are checked against what the
    /// returned props may write.
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        Ok(OnCreate::new(create_by))
    }

    /// Node's `onBeforeCreateUniqueCheck`: with the record as it will be written, before its
    /// unique values are held; may change the record.
    async fn on_before_create_unique_check(
        &self,
        _ctx: HookContext<'_>,
        _create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Node's `onCreatePermitted`: every check of the create passed, right before the
    /// `INSERT`; what it writes into the record is not checked again.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Node's `onCreateSuccess`: the record is written and in the audit log; the record it
    /// returns is the one the caller is handed. Workflows start, and open pages hear of the
    /// record, after it.
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        Ok(created)
    }

    /// Runs right after `on_create_success` and `auto_owner_on_create`, once the creator has been
    /// added as an owner of the new record. Hooks that queued `RecordCreatedFollowUp` as the create
    /// began release it here (unless `on_create.create_by.caller_holds_follow_up` is true) so
    /// workspace notification rules that ask who owns the record see its creator.
    async fn after_create_owners(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        _created: &PgRow,
    ) {
    }

    /// Runs last in a create, once the workflows that listen for the new record have started, or
    /// are a step left to do (`on_create.steps_left`). A hook whose record was written with a job
    /// that goes on with its create (`on_create.job`) lets that job go here: it has nothing of the
    /// create left to do then, or goes on with it soon.
    async fn on_create_end(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        _created: &PgRow,
    ) {
    }

    /// Node's `onCreateError`: the create failed. `on_create` is the create as
    /// `on_before_create` left it, when that had run. Run even when the props say
    /// `ignore_hooks`.
    async fn on_create_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        _on_create: Option<&mut OnCreate>,
        _statement: FailedStatement,
    ) {
    }

    /// Node's `onBeforeFind`: before the read is checked; the read goes on with the query,
    /// select, sort, skip, limit and props of the `FindBy` the hook returns, and is checked
    /// with them.
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        Ok(OnFind::new(find_by))
    }

    /// Node's `onFindSuccess`: with the rows read, as the caller may see them; the rows it
    /// returns are the ones the caller is handed.
    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        _on_find: &mut OnFind,
        rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        Ok(rows)
    }

    /// Node's `onFindError`: the read failed. Run even when the props say `ignore_hooks`.
    async fn on_find_error(&self, _ctx: HookContext<'_>, _error: &DbError) {}

    /// Node's own `countBy` of a service, which narrows what a count counts as its read hooks
    /// narrow a read: before the count is checked, whatever the props say of hooks (a service's
    /// `countBy` runs for every count); the count goes on with the query, props and narrowing
    /// of the `CountBy` the hook returns. A count by group runs it too, so it counts what the
    /// count would: Node refuses a grouped count of a service with a count of its own unless
    /// the service narrows a grouped count as its count (`canCountByGroup`,
    /// `narrowGroupedCountQuery`).
    ///
    /// By default a count counts what a read reads: the table's `on_before_find` is asked, and
    /// its query, props and narrowing are the count's - Node's services repeat their read
    /// filter in their `countBy`, and one that does not counts rows its readers may not read.
    /// A hook whose read does more than narrow it - asks another service, carries something to
    /// `on_find_success` - says here what a count does.
    async fn on_before_count(
        &self,
        ctx: HookContext<'_>,
        count_by: CountBy,
    ) -> Result<CountBy, DbError> {
        let mut find_by = FindBy::new(count_by.query, count_by.props);
        find_by.narrowed_by = count_by.narrowed_by;
        let read = self.on_before_find(ctx, find_by).await?.find_by;
        Ok(CountBy {
            query: read.query,
            props: read.props,
            narrowed_by: read.narrowed_by,
        })
    }

    /// Node's `onBeforeUpdate`: once the update has passed the checks made before it and,
    /// for a caller who is not OneUptime, held to the rows the caller may write (none: the
    /// update writes nothing and runs no hook). The update goes on with the query, data and
    /// props of the `UpdateBy` the hook returns, and is checked with them.
    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        Ok(OnUpdate::new(update_by))
    }

    /// Node's `onBeforeUpdateUniqueCheck`: the update is checked, before its unique values
    /// are held; may change what it writes.
    async fn on_before_update_unique_check(
        &self,
        _ctx: HookContext<'_>,
        _update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Node's `onUpdatePermitted`: every check of the update passed, right before it writes.
    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        _update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Node's `onUpdateSuccess`: the rows are written, and the audit log, workflows and open
    /// pages told; `updated_ids` are the rows the update changed. Run whenever
    /// `on_before_update` ran, even when the update changed no row.
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Node's `onUpdateError`: the update failed. `on_update` is the update as
    /// `on_before_update` left it, when that had run. Run even when the props say
    /// `ignore_hooks`.
    async fn on_update_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        _on_update: Option<&mut OnUpdate>,
        _statement: FailedStatement,
    ) {
    }

    /// Node's `onBeforeDelete`: once the delete has passed the checks made before it and,
    /// for a caller who is not OneUptime, held to the rows the caller may delete (none: the
    /// delete deletes nothing and runs no hook). The delete goes on with the query and props
    /// of the `DeleteBy` the hook returns, and is checked with them.
    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        Ok(OnDelete::new(delete_by))
    }

    /// Node's `onDeleteSuccess`: the rows are deleted, and the audit log, workflows and open
    /// pages told; `deleted_ids` are the rows found to delete. Run whenever
    /// `on_before_delete` ran, even when no row was deleted.
    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Node's `onHardDeleteSuccess`: in place of `on_delete_success`, after a hard delete,
    /// which tells no audit log, workflow or open page.
    async fn on_hard_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Node's `onDeleteError`: the delete, or the hard delete, failed. `on_delete` is the
    /// delete as `on_before_delete` left it, when that had run. Run even when the props say
    /// `ignore_hooks`.
    async fn on_delete_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        _on_delete: Option<&mut OnDelete>,
        _statement: FailedStatement,
    ) {
    }

    /// Node's `onBeforeMoveInList`: a move of the row `id` that changes the order of
    /// `changed_rows`, before it is written; failing refuses it. Run whatever the props say.
    async fn on_before_move_in_list(
        &self,
        _ctx: HookContext<'_>,
        _id: Uuid,
        _changed_rows: &[MovedRow],
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// What else is written with a move, in the transaction that writes it: each is handed the row
    /// moved, as it was and as it is then. Asked whatever the props say.
    fn writes_with_move(&self) -> Vec<Arc<dyn WritesWithRecord>> {
        Vec::new()
    }

    /// Node's `onMoveInListSuccess`: the move is written; `row` is the row moved, as read
    /// before the move. Run whatever the props say.
    async fn on_move_in_list_success(
        &self,
        _ctx: HookContext<'_>,
        _row: &PgRow,
        _changed_rows: &[MovedRow],
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// OneUptime wrote `columns` of the rows `ids` of `project_id` with SQL of its own, as
    /// bookkeeping nobody hears of ([`PgService::follow_bookkeeping`]): what is worked out from
    /// them is worked out again. The write stands whatever comes of it, so what fails is logged.
    async fn on_bookkeeping_written(
        &self,
        _ctx: HookContext<'_>,
        _project_id: Uuid,
        _ids: &[Uuid],
        _columns: &[&str],
    ) {
    }

    /// The record that stands already for what a create asks for, on a table whose Node service
    /// answers such a create with it instead of refusing it (`RumSessionPinService.create`: a
    /// recording pinned twice is pinned). Asked once the create's permission checks have passed,
    /// before every other hook, and once more when a unique index refuses the insert: another
    /// create made the record meanwhile. The create answers with it, and writes nothing. Not
    /// asked when the props say `ignore_hooks`.
    async fn standing_record(
        &self,
        _ctx: HookContext<'_>,
        _create_by: &CreateBy,
    ) -> Result<Option<PgRow>, DbError> {
        Ok(None)
    }

    /// What a create is refused with that a unique index refused with `refusal`: another create
    /// wrote its row between this one's check and its write. A table that refuses a second row in
    /// words of its own says the same here (Node's `create` overrides). Not asked when the props
    /// say `ignore_hooks`.
    async fn word_lost_create(
        &self,
        _ctx: HookContext<'_>,
        _create_by: &CreateBy,
        refusal: DbError,
    ) -> DbError {
        refusal
    }

    /// Node's `ProjectReferencesService.checkCreateBeforeReferences`: on a table whose Node
    /// service checks the records its writes name (`project_references`), what the service
    /// checks of a create before that check, which runs before `on_before_create`. Run, as the
    /// check is, unless the props say `ignore_hooks`.
    async fn check_create_before_references(
        &self,
        _ctx: HookContext<'_>,
        _create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Node's `ProjectReferencesService.checkUpdateBeforeReferences`: as
    /// `check_create_before_references`, for an update, once it is held to the rows the caller
    /// may write; before `on_before_update`.
    async fn check_update_before_references(
        &self,
        _ctx: HookContext<'_>,
        _update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Node's `getRelationsCheckedByService`: the relations these hooks hold to the project
    /// themselves on `write`, which the reference check then leaves to them - only those Node's
    /// service checks itself too (`ProjectReferenceTable::checked_by_service`).
    fn relations_checked_by_service(&self, _write: ProjectReferenceWrite<'_>) -> Vec<&'static str> {
        Vec::new()
    }

    /// Node's `getListsCheckedByService`: as `relations_checked_by_service`, for lists.
    fn lists_checked_by_service(&self, _write: ProjectReferenceWrite<'_>) -> Vec<&'static str> {
        Vec::new()
    }

    /// Node's `getUniqueColumnsCheckedOnUpdate`: the `@UniqueColumnBy` columns these hooks hold
    /// unique themselves on an update, in words of their own, which the generic update check
    /// then leaves out, so a clash is refused once. A column named here must be checked by the
    /// hooks on every update that writes it.
    fn unique_columns_checked_on_update(&self) -> Vec<&'static str> {
        Vec::new()
    }

    /// Whether this table's own `on_before_create` hook takes over its base hook's
    /// `on_before_create` step (for example, `Incident`'s record hook adds template defaults first
    /// and then invokes `ou_model_hooks::service_references::check_create_for_table` before taking
    /// an incident number, #14245).
    ///
    /// When `true` on a table's own hooks in [`PgHookRegistry`], `Layered::on_before_create` skips
    /// `base.on_before_create` while keeping every other base hook method (including
    /// `relations_checked_by_service`, `lists_checked_by_service`, and `on_before_update`).
    fn takes_over_base_on_before_create(&self) -> bool {
        false
    }
}

/// Why a model's hooks were not registered.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HookRegistryError {
    /// No table has the name.
    #[error("no table is named {0}")]
    UnknownTable(String),
    /// The table's hooks are registered already: a model's hooks have one owner, as a Node
    /// model has one service.
    #[error("the hooks of {0} are registered already")]
    AlreadyRegistered(&'static str),
}

/// Every model's hooks, by table: what `PgService` runs (`PgServiceConfig::hooks`).
///
/// A table's hooks are its own - those its crate registers - beneath those of a Node base
/// class its service extends, when one is registered for it (`register_base`): what runs is
/// the base class's hooks, then the table's own, whichever was registered first.
#[derive(Clone, Default)]
pub struct PgHookRegistry {
    /// What runs, by table.
    hooks: HashMap<&'static str, Arc<dyn ModelHooks>>,
    /// The tables' own hooks.
    own: HashMap<&'static str, Arc<dyn ModelHooks>>,
    /// The hooks of the base classes the tables' services extend.
    bases: HashMap<&'static str, Arc<dyn ModelHooks>>,
    /// Additional hooks composed after the table's own hooks, regardless of whether
    /// `register` is called before or after `register_additional`.
    additional: HashMap<&'static str, Arc<dyn ModelHooks>>,
    /// What is told of the tables' committed writes.
    listeners: HashMap<&'static str, Arc<dyn WrittenRowsListener>>,
}

impl PgHookRegistry {
    /// A registry with no hooks.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `hooks` as the hooks of the table `table_name`. A table no model has, and a
    /// table whose hooks are registered already, are refused.
    pub fn register(
        &mut self,
        table_name: &str,
        hooks: Arc<dyn ModelHooks>,
    ) -> Result<(), HookRegistryError> {
        let table = find_table(table_name)
            .ok_or_else(|| HookRegistryError::UnknownTable(table_name.to_string()))?;
        if self.own.contains_key(table.table_name) {
            return Err(HookRegistryError::AlreadyRegistered(table.table_name));
        }
        self.own.insert(table.table_name, hooks);
        self.compose(table.table_name);
        Ok(())
    }

    /// Composes `hooks` after any existing own hooks registered for `table_name`,
    /// regardless of whether `register` is called before or after `register_additional`.
    pub fn register_additional(
        &mut self,
        table_name: &str,
        hooks: Arc<dyn ModelHooks>,
    ) -> Result<(), HookRegistryError> {
        let table = find_table(table_name)
            .ok_or_else(|| HookRegistryError::UnknownTable(table_name.to_string()))?;
        let next = match self.additional.remove(table.table_name) {
            Some(existing) => Arc::new(Layered {
                base: existing,
                own: hooks,
            }) as Arc<dyn ModelHooks>,
            None => hooks,
        };
        self.additional.insert(table.table_name, next);
        self.compose(table.table_name);
        Ok(())
    }

    /// Registers `hooks` as those of the Node base class the service of `table_name` extends
    /// (`LabelAndOwnerRuleBaseService`, say): they run before the table's own, which a crate
    /// registers with `register`, before or after. A table no model has, and a table with a
    /// base class's hooks already, are refused.
    pub fn register_base(
        &mut self,
        table_name: &str,
        hooks: Arc<dyn ModelHooks>,
    ) -> Result<(), HookRegistryError> {
        let table = find_table(table_name)
            .ok_or_else(|| HookRegistryError::UnknownTable(table_name.to_string()))?;
        if self.bases.contains_key(table.table_name) {
            return Err(HookRegistryError::AlreadyRegistered(table.table_name));
        }
        self.bases.insert(table.table_name, hooks);
        self.compose(table.table_name);
        Ok(())
    }

    /// Has `listener` told of every write of `table_name` once it is committed, one that skips
    /// the hooks too. A table no model has, and a table something is told of already, are
    /// refused.
    pub fn tell_of_writes(
        &mut self,
        table_name: &str,
        listener: Arc<dyn WrittenRowsListener>,
    ) -> Result<(), HookRegistryError> {
        let table = find_table(table_name)
            .ok_or_else(|| HookRegistryError::UnknownTable(table_name.to_string()))?;
        if self.listeners.contains_key(table.table_name) {
            return Err(HookRegistryError::AlreadyRegistered(table.table_name));
        }
        self.listeners.insert(table.table_name, listener);
        Ok(())
    }

    /// What is told of the writes of `table_name`, if anything is.
    pub fn told_of_writes(&self, table_name: &str) -> Option<&Arc<dyn WrittenRowsListener>> {
        self.listeners.get(table_name)
    }

    /// The hooks that run for `table_name`: its base class's, then its own, then any additional hooks.
    fn compose(&mut self, table_name: &'static str) {
        let mut combined: Option<Arc<dyn ModelHooks>> = None;
        for layer in [
            self.bases.get(table_name).cloned(),
            self.own.get(table_name).cloned(),
            self.additional.get(table_name).cloned(),
        ]
        .into_iter()
        .flatten()
        {
            combined = Some(match combined {
                Some(base) => Arc::new(Layered { base, own: layer }) as Arc<dyn ModelHooks>,
                None => layer,
            });
        }
        self.hooks.extend(combined.map(|hooks| (table_name, hooks)));
    }

    /// The hooks of the table `table_name`, if it has any.
    pub fn get(&self, table_name: &str) -> Option<&Arc<dyn ModelHooks>> {
        self.hooks.get(table_name)
    }

    /// The tables that have hooks, in order.
    pub fn table_names(&self) -> Vec<&'static str> {
        let mut names: Vec<&'static str> = self.hooks.keys().copied().collect();
        names.sort_unstable();
        names
    }

    /// The tables that have hooks of their own (registered with `register`
    /// or `register_additional`), in order: not only those of the base class
    /// their Node service extends.
    #[cfg(any(test, feature = "testkit"))]
    pub fn tables_with_own_hooks(&self) -> Vec<&'static str> {
        let mut names: Vec<&'static str> = self
            .own
            .keys()
            .chain(self.additional.keys())
            .copied()
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    /// How many tables have hooks.
    pub fn len(&self) -> usize {
        self.hooks.len()
    }

    /// Whether no table has hooks.
    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }

    /// Sets the own hooks of `table_name`, over any it had (`PgService::register_hooks`).
    pub(crate) fn set(&mut self, table_name: &'static str, hooks: Arc<dyn ModelHooks>) {
        self.own.insert(table_name, hooks);
        self.compose(table_name);
    }
}

/// What a write carries forward through a base class's hooks and a table's own
/// (`PgHookRegistry::register_base`): each layer's own, kept apart.
#[derive(Default)]
struct Carried {
    base: CarryForward,
    own: CarryForward,
}

impl Carried {
    /// The layers' carry-forwards, out of the slot their `on_before_*` hooks left them in.
    fn take(slot: &mut CarryForward) -> Self {
        slot.take::<Carried>().unwrap_or_default()
    }
}

/// Runs `$call` - an awaited hook of `$hooks` handed `$on` - for the base class's hooks, then,
/// unless that failed, for the table's own, each with what it carried forward in
/// `$on.carry_forward`.
macro_rules! base_then_own_carrying {
    ($layers:expr, $on:expr, |$hooks:ident| $call:expr) => {{
        let mut carried = Carried::take(&mut $on.carry_forward);
        $on.carry_forward = std::mem::take(&mut carried.base);
        let $hooks = &$layers.base;
        let base = $call.await;
        carried.base = std::mem::take(&mut $on.carry_forward);
        let result = match base {
            Ok(()) => {
                $on.carry_forward = std::mem::take(&mut carried.own);
                let $hooks = &$layers.own;
                let own = $call.await;
                carried.own = std::mem::take(&mut $on.carry_forward);
                own
            }
            Err(error) => Err(error),
        };
        $on.carry_forward = CarryForward::new(carried);
        result
    }};
}

/// A base class's hooks over a table's own, as `PgHookRegistry::register_base` composes them:
/// each hook runs the base class's, then the table's own - a Node subclass calls `super`
/// first - and each layer is handed back only what it carried forward itself.
struct Layered {
    base: Arc<dyn ModelHooks>,
    own: Arc<dyn ModelHooks>,
}

/// Both layers' answers, the base class's first, each once.
fn both_layers(base: Vec<&'static str>, own: Vec<&'static str>) -> Vec<&'static str> {
    let mut names = base;
    for name in own {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

#[async_trait]
impl ModelHooks for Layered {
    async fn standing_record(
        &self,
        ctx: HookContext<'_>,
        create_by: &CreateBy,
    ) -> Result<Option<PgRow>, DbError> {
        match self.base.standing_record(ctx, create_by).await? {
            Some(record) => Ok(Some(record)),
            None => self.own.standing_record(ctx, create_by).await,
        }
    }

    async fn word_lost_create(
        &self,
        ctx: HookContext<'_>,
        create_by: &CreateBy,
        refusal: DbError,
    ) -> DbError {
        let refusal = self.base.word_lost_create(ctx, create_by, refusal).await;
        self.own.word_lost_create(ctx, create_by, refusal).await
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if self.own.takes_over_base_on_before_create() {
            let mut on_create = self.own.on_before_create(ctx, create_by).await?;
            let own = std::mem::take(&mut on_create.carry_forward);
            on_create.carry_forward = CarryForward::new(Carried {
                base: CarryForward::default(),
                own,
            });
            return Ok(on_create);
        }
        let base = self.base.on_before_create(ctx, create_by).await?;
        let mut on_create = self.own.on_before_create(ctx, base.create_by).await?;
        let own = std::mem::take(&mut on_create.carry_forward);
        on_create.carry_forward = CarryForward::new(Carried {
            base: base.carry_forward,
            own,
        });
        Ok(on_create)
    }

    async fn on_before_create_unique_check(
        &self,
        ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        self.base
            .on_before_create_unique_check(ctx, create_by)
            .await?;
        self.own.on_before_create_unique_check(ctx, create_by).await
    }

    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        base_then_own_carrying!(self, on_create, |hooks| hooks
            .on_create_permitted(ctx, on_create))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let mut created = Some(created);
        let result = base_then_own_carrying!(self, on_create, |hooks| async {
            let row = created.take().unwrap_or_default();
            created = Some(hooks.on_create_success(ctx, on_create, row).await?);
            Ok(())
        });
        result.map(|()| created.unwrap_or_default())
    }

    async fn after_create_owners(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: &PgRow,
    ) {
        let _: Result<(), DbError> = base_then_own_carrying!(self, on_create, |hooks| async {
            hooks.after_create_owners(ctx, on_create, created).await;
            Ok(())
        });
    }

    async fn on_create_end(&self, ctx: HookContext<'_>, on_create: &mut OnCreate, created: &PgRow) {
        let _: Result<(), DbError> = base_then_own_carrying!(self, on_create, |hooks| async {
            hooks.on_create_end(ctx, on_create, created).await;
            Ok(())
        });
    }

    async fn on_create_error(
        &self,
        ctx: HookContext<'_>,
        error: &DbError,
        on_create: Option<&mut OnCreate>,
        statement: FailedStatement,
    ) {
        match on_create {
            Some(on_create) => {
                let _: Result<(), DbError> =
                    base_then_own_carrying!(self, on_create, |hooks| async {
                        hooks
                            .on_create_error(ctx, error, Some(on_create), statement)
                            .await;
                        Ok(())
                    });
            }
            None => {
                self.base.on_create_error(ctx, error, None, statement).await;
                self.own.on_create_error(ctx, error, None, statement).await;
            }
        }
    }

    async fn on_before_find(
        &self,
        ctx: HookContext<'_>,
        find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        let base = self.base.on_before_find(ctx, find_by).await?;
        let mut on_find = self.own.on_before_find(ctx, base.find_by).await?;
        let own = std::mem::take(&mut on_find.carry_forward);
        on_find.carry_forward = CarryForward::new(Carried {
            base: base.carry_forward,
            own,
        });
        Ok(on_find)
    }

    async fn on_find_success(
        &self,
        ctx: HookContext<'_>,
        on_find: &mut OnFind,
        rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        let mut rows = Some(rows);
        let result = base_then_own_carrying!(self, on_find, |hooks| async {
            let found = rows.take().unwrap_or_default();
            rows = Some(hooks.on_find_success(ctx, on_find, found).await?);
            Ok(())
        });
        result.map(|()| rows.unwrap_or_default())
    }

    async fn on_find_error(&self, ctx: HookContext<'_>, error: &DbError) {
        self.base.on_find_error(ctx, error).await;
        self.own.on_find_error(ctx, error).await;
    }

    async fn on_before_count(
        &self,
        ctx: HookContext<'_>,
        count_by: CountBy,
    ) -> Result<CountBy, DbError> {
        let count_by = self.base.on_before_count(ctx, count_by).await?;
        self.own.on_before_count(ctx, count_by).await
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let base = self.base.on_before_update(ctx, update_by).await?;
        let mut on_update = self.own.on_before_update(ctx, base.update_by).await?;
        let own = std::mem::take(&mut on_update.carry_forward);
        on_update.carry_forward = CarryForward::new(Carried {
            base: base.carry_forward,
            own,
        });
        Ok(on_update)
    }

    async fn on_before_update_unique_check(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        self.base
            .on_before_update_unique_check(ctx, update_by)
            .await?;
        self.own.on_before_update_unique_check(ctx, update_by).await
    }

    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        self.base.on_update_permitted(ctx, update_by).await?;
        self.own.on_update_permitted(ctx, update_by).await
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        base_then_own_carrying!(self, on_update, |hooks| hooks.on_update_success(
            ctx,
            on_update,
            updated_ids
        ))
    }

    async fn on_update_error(
        &self,
        ctx: HookContext<'_>,
        error: &DbError,
        on_update: Option<&mut OnUpdate>,
        statement: FailedStatement,
    ) {
        match on_update {
            Some(on_update) => {
                let _: Result<(), DbError> =
                    base_then_own_carrying!(self, on_update, |hooks| async {
                        hooks
                            .on_update_error(ctx, error, Some(on_update), statement)
                            .await;
                        Ok(())
                    });
            }
            None => {
                self.base.on_update_error(ctx, error, None, statement).await;
                self.own.on_update_error(ctx, error, None, statement).await;
            }
        }
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let base = self.base.on_before_delete(ctx, delete_by).await?;
        let own = self.own.on_before_delete(ctx, base.delete_by).await?;
        let mut updates = base.updates;
        updates.extend(own.updates);
        Ok(OnDelete {
            delete_by: own.delete_by,
            carry_forward: CarryForward::new(Carried {
                base: base.carry_forward,
                own: own.carry_forward,
            }),
            updates,
        })
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        base_then_own_carrying!(self, on_delete, |hooks| hooks.on_delete_success(
            ctx,
            on_delete,
            deleted_ids
        ))
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        base_then_own_carrying!(self, on_delete, |hooks| hooks.on_hard_delete_success(
            ctx,
            on_delete,
            deleted_ids
        ))
    }

    async fn on_delete_error(
        &self,
        ctx: HookContext<'_>,
        error: &DbError,
        on_delete: Option<&mut OnDelete>,
        statement: FailedStatement,
    ) {
        match on_delete {
            Some(on_delete) => {
                let _: Result<(), DbError> =
                    base_then_own_carrying!(self, on_delete, |hooks| async {
                        hooks
                            .on_delete_error(ctx, error, Some(on_delete), statement)
                            .await;
                        Ok(())
                    });
            }
            None => {
                self.base.on_delete_error(ctx, error, None, statement).await;
                self.own.on_delete_error(ctx, error, None, statement).await;
            }
        }
    }

    async fn on_before_move_in_list(
        &self,
        ctx: HookContext<'_>,
        id: Uuid,
        changed_rows: &[MovedRow],
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        self.base
            .on_before_move_in_list(ctx, id, changed_rows, props)
            .await?;
        self.own
            .on_before_move_in_list(ctx, id, changed_rows, props)
            .await
    }

    fn writes_with_move(&self) -> Vec<Arc<dyn WritesWithRecord>> {
        let mut writes = self.base.writes_with_move();
        writes.extend(self.own.writes_with_move());
        writes
    }

    async fn on_move_in_list_success(
        &self,
        ctx: HookContext<'_>,
        row: &PgRow,
        changed_rows: &[MovedRow],
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        self.base
            .on_move_in_list_success(ctx, row, changed_rows, props)
            .await?;
        self.own
            .on_move_in_list_success(ctx, row, changed_rows, props)
            .await
    }

    async fn on_bookkeeping_written(
        &self,
        ctx: HookContext<'_>,
        project_id: Uuid,
        ids: &[Uuid],
        columns: &[&str],
    ) {
        for hooks in [&self.base, &self.own] {
            hooks
                .on_bookkeeping_written(ctx, project_id, ids, columns)
                .await;
        }
    }

    async fn check_create_before_references(
        &self,
        ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        self.base
            .check_create_before_references(ctx, create_by)
            .await?;
        self.own
            .check_create_before_references(ctx, create_by)
            .await
    }

    async fn check_update_before_references(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        self.base
            .check_update_before_references(ctx, update_by)
            .await?;
        self.own
            .check_update_before_references(ctx, update_by)
            .await
    }

    fn relations_checked_by_service(&self, write: ProjectReferenceWrite<'_>) -> Vec<&'static str> {
        both_layers(
            self.base.relations_checked_by_service(write),
            self.own.relations_checked_by_service(write),
        )
    }

    fn lists_checked_by_service(&self, write: ProjectReferenceWrite<'_>) -> Vec<&'static str> {
        both_layers(
            self.base.lists_checked_by_service(write),
            self.own.lists_checked_by_service(write),
        )
    }

    fn unique_columns_checked_on_update(&self) -> Vec<&'static str> {
        both_layers(
            self.base.unique_columns_checked_on_update(),
            self.own.unique_columns_checked_on_update(),
        )
    }
}

impl std::fmt::Debug for PgHookRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgHookRegistry")
            .field("tables", &self.table_names())
            .finish()
    }
}

/// `PgHooks`, the hooks `PgService` ran before it ran Node's, as `ModelHooks`: each is run
/// where it ran, with what it was handed. A delete's hooks are handed the row's id, so they run
/// for a delete by id only; an error hook told of a failure before any other hook ran is handed
/// no caller.
pub(crate) struct PgHooksAsModelHooks(pub(crate) Arc<dyn PgHooks>);

impl PgHooksAsModelHooks {
    fn props_of<'a>(props: Option<&'a InteractionProps>) -> std::borrow::Cow<'a, InteractionProps> {
        props.map_or_else(
            || std::borrow::Cow::Owned(InteractionProps::default()),
            std::borrow::Cow::Borrowed,
        )
    }
}

#[async_trait]
impl ModelHooks for PgHooksAsModelHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = std::mem::take(&mut create_by.data);
        create_by.data = self
            .0
            .on_before_create(ctx.table, data, &create_by.props)
            .await?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        self.0
            .on_create_success(ctx.table, created, &on_create.create_by.props)
            .await
    }

    async fn on_create_error(
        &self,
        ctx: HookContext<'_>,
        error: &DbError,
        on_create: Option<&mut OnCreate>,
        _statement: FailedStatement,
    ) {
        let props = Self::props_of(on_create.map(|o| &o.create_by.props));
        self.0.on_create_error(ctx.table, error, &props).await;
    }

    async fn on_before_find(
        &self,
        ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        let query = std::mem::take(&mut find_by.query);
        find_by.query = self
            .0
            .on_before_find(ctx.table, query, &find_by.props)
            .await?;
        Ok(OnFind::new(find_by))
    }

    async fn on_find_success(
        &self,
        ctx: HookContext<'_>,
        on_find: &mut OnFind,
        rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        self.0
            .on_find_success(ctx.table, rows, &on_find.find_by.props)
            .await
    }

    async fn on_find_error(&self, ctx: HookContext<'_>, error: &DbError) {
        let props = Self::props_of(None);
        self.0.on_find_error(ctx.table, error, &props).await;
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let data = std::mem::take(&mut update_by.data);
        update_by.data = self
            .0
            .on_before_update(ctx.table, data, &update_by.props)
            .await?;
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        for id in updated_ids {
            self.0
                .on_update_success(ctx.table, *id, 1, &on_update.update_by.props)
                .await?;
        }
        Ok(())
    }

    async fn on_update_error(
        &self,
        ctx: HookContext<'_>,
        error: &DbError,
        on_update: Option<&mut OnUpdate>,
        _statement: FailedStatement,
    ) {
        let props = Self::props_of(on_update.map(|o| &o.update_by.props));
        self.0.on_update_error(ctx.table, error, &props).await;
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let id = delete_by
            .query
            .get("_id")
            .and_then(|id| extract_uuid(id).ok());
        if let Some(id) = id {
            self.0
                .on_before_delete(ctx.table, id, &delete_by.props)
                .await?;
        }
        Ok(OnDelete::new(delete_by))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        for id in deleted_ids {
            self.0
                .on_delete_success(ctx.table, *id, 1, &on_delete.delete_by.props)
                .await?;
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }

    async fn on_delete_error(
        &self,
        ctx: HookContext<'_>,
        error: &DbError,
        on_delete: Option<&mut OnDelete>,
        _statement: FailedStatement,
    ) {
        let props = Self::props_of(on_delete.map(|o| &o.delete_by.props));
        self.0.on_delete_error(ctx.table, error, &props).await;
    }
}

#[cfg(test)]
mod registry_tests {
    use super::*;

    struct NoopHook;
    impl ModelHooks for NoopHook {}

    #[test]
    fn register_additional_does_not_collide_with_subsequent_register() {
        let mut reg = PgHookRegistry::new();
        assert!(reg
            .register_additional("UserIncomingCallNumber", Arc::new(NoopHook))
            .is_ok());
        assert!(reg
            .register("UserIncomingCallNumber", Arc::new(NoopHook))
            .is_ok());
        // Duplicate primary `register` is still refused.
        assert_eq!(
            reg.register("UserIncomingCallNumber", Arc::new(NoopHook)),
            Err(HookRegistryError::AlreadyRegistered(
                "UserIncomingCallNumber"
            ))
        );
        // Additional layers continue to compose cleanly.
        assert!(reg
            .register_additional("UserIncomingCallNumber", Arc::new(NoopHook))
            .is_ok());
        assert!(reg.get("UserIncomingCallNumber").is_some());
    }

    /// Of two failures the one that may pass at another try is said, else the first.
    #[test]
    fn a_step_that_was_refused_does_not_hide_a_failure_that_may_pass() {
        let refused = |why: &str| DbError::BadData(why.to_string());
        let failed = |why: &str| DbError::Database(why.to_string());
        let said = |both: Result<(), DbError>| both.err().map(|error| error.to_string());
        for (first, second) in [
            (Ok(()), failed("said")),
            (Err(refused("not said")), failed("said")),
            (Err(failed("said")), refused("not said")),
            (Err(failed("said")), failed("not said")),
            (Err(refused("said")), refused("not said")),
        ] {
            assert_eq!(said(and_failed(first, second)).as_deref(), Some("said"));
        }
    }
}
