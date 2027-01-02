//! Generic `PgService`, `PgExecutor` (`SqlxPgExecutor` + `InMemoryPgExecutor`),
//! write pipeline, `Slugify`, `ou-crypto` encrypt/decrypt/hash, `UserAttribution`,
//! `PostgresErrorTranslator`, `MoveInList`, `ListChanges`, the read replica's routing
//! (`read_replica`), and Audit / Workflow / Realtime emitters.

use crate::access_changes::AccessChangeRelay;
use crate::encrypted_json::{
    decrypt_json, encrypt_json_for_write, encrypted_fields, is_encrypted_json,
};
use crate::file_references;
use crate::hooks::{CreateBy, FindBy, ModelHooks, PgHookRegistry};
use crate::metadata::{
    find_column, find_relation, is_replaced_on_create, is_server_owned_on_create,
    join_table_columns, keeps_its_value_when_sent_empty, OwnerTableRegistry,
};
use crate::milestones::{ActivationMilestone, ProjectMilestones, ProjectMilestonesRelay};
use crate::props::{DatabaseRequestType, DbError, InteractionProps};
use crate::query::values::out_of_envelope;
use crate::query::{
    extract_uuid, quote_ident, quote_table_ident, FindStrategy, ScopePredicate, ScopedQueryBranch,
};
use crate::rbac::{
    effective_column_permissions, granted_labels_condition_for_unlabelled, stamp_tenant_on_create,
    ColumnWithholdingPlan, RbacEngine,
};
use crate::read_replica::ReadReplicaRouter;
use crate::record_privacy::{
    read_through, service_narrowing, write_narrowing, PrivateRecordColumn, ServiceRequest,
};
use crate::rows_kept::{rows_kept, RowsKept};
use crate::server_products::ServerProducts;
use crate::table_permission::column_write_refusal;
use crate::typed_columns::unwrap_hashed_string_for_unhashed_column;
use crate::written_rows::RowsWritten;
use chrono::{DateTime, Utc};
use ou_crypto::{
    encrypt, generate_password_salt, hash_password, legacy_hash_bare, read_stored_value,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use uuid::Uuid;

mod aggregate;
mod audit_changes;
mod create;
mod delete;
pub(crate) mod direct_writes;
mod emitters;
mod events_and_diff;
mod executor;
pub(crate) mod found_out;
#[cfg(any(test, feature = "testkit"))]
mod in_memory;
mod list_entries;
mod media_and_files;
mod owed_entries;
mod reach;
mod read;
mod required_names;
mod round_writes;
mod slug_and_errors;
#[cfg(test)]
mod tests;
mod uniqueness;
mod updates_with_write;
mod workflow_changes;
mod write;

pub use aggregate::{AggregateBy, NamedSql};
pub use emitters::{
    AuditEmitter, AuditEvent, AuditUpdate, ModelEventEmitters, RealtimeEvent, RealtimeEventEmitter,
    RealtimeWriteDecision, SignInSettingsClearedAudit, ToldChange, WorkflowTriggerEmitter,
    WorkflowTriggerEvent,
};
#[cfg(any(test, feature = "testkit"))]
pub use emitters::{RecordingAuditEmitter, RecordingRealtimeEmitter, RecordingWorkflowEmitter};
pub use executor::{
    bind_sqlx_params, compile_list_lock, compile_list_write, CountByGroupExecRequest,
    CountByGroupResult, CountByGroupRow, CountExecRequest, DeleteExecRequest, DeleteExecResult,
    FindExecRequest, InsertExecRequest, InsertExecResult, ListPlace, LockListExecRequest,
    LockedList, M2mWrite, PgExecutor, SqlxPgExecutor, UpdateExecRequest,
};
#[cfg(any(test, feature = "testkit"))]
pub use in_memory::InMemoryPgExecutor;
pub use reach::ReadCondition;
pub use round_writes::RecordChange;
pub use slug_and_errors::{
    compute_move_in_list, parse_list_changes, ListChange, ListChanges, MoveInListResult, MovedRow,
    PgDriverErrorInfo, PostgresErrorTranslator, Slug, SLUG_SUFFIX_LENGTH,
};
pub use workflow_changes::{WorkflowChange, WORKFLOWS_OF_CHANGE_JOB};

use emitters::{is_record_being_created, CreateInProgressGuard};
use events_and_diff::{
    enforce_tenant_relation_matches_scalar, extract_m2m_writes, fill_id_columns_from_relations,
    is_row_changing_before_write, valid_row_write_sql_columns, PreparedRowUpdate, RowUpdateChange,
    UpdateDiffSnapshot, UpdateWriteSpec,
};
use executor::{
    check_emptied_fields, check_required_fields, check_required_lists, compiled_sql,
    database_error, is_rule_switch_on, normalize_bytea_base64_for_hooks, normalize_bytea_for_wire,
};
use required_names::RequiredName;
/// The record `row`'s `column` names, if it names one.
fn id_in(row: &PgRow, column: &str) -> Option<Uuid> {
    row.get(column).and_then(|id| extract_uuid(id).ok())
}
use slug_and_errors::{
    extract_list_entry_id, is_js_space, move_of_held_list, random_name,
    sent_whole_and_by_entry_message,
};

/// Alias for a JSON database record row.
pub type PgRow = Map<String, Value>;

// ============================================================================
// 7. Generic `PgService`
// ============================================================================

/// Configuration for `PgService`.
#[derive(Clone)]
pub struct PgServiceConfig {
    /// Active encryption secret (`ENCRYPTION_SECRET`) for encrypted/hashed columns. Empty where
    /// the service has none ([`Self::without_key`]).
    pub encryption_secret: String,
    /// Optional previous encryption secret during key rotation.
    pub previous_encryption_secret: Option<String>,
    /// RBAC engine (with billing plan gates).
    pub rbac: RbacEngine,
    /// Read replica router.
    pub replica_router: Arc<ReadReplicaRouter>,
    /// Optional audit emitter.
    pub audit_emitter: Option<Arc<dyn AuditEmitter>>,
    /// Optional workflow trigger emitter.
    pub workflow_emitter: Option<Arc<dyn WorkflowTriggerEmitter>>,
    /// Optional realtime event emitter.
    pub realtime_emitter: Option<Arc<dyn RealtimeEventEmitter>>,
    /// Every model's hooks, run where Node's `DatabaseService` runs them.
    pub hooks: PgHookRegistry,
}

impl std::fmt::Debug for PgServiceConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgServiceConfig")
            .field(
                "has_previous_secret",
                &self.previous_encryption_secret.is_some(),
            )
            .field("has_audit", &self.audit_emitter.is_some())
            .field("has_workflow", &self.workflow_emitter.is_some())
            .field("has_realtime", &self.realtime_emitter.is_some())
            .field("hooks", &self.hooks)
            .finish()
    }
}

/// For tests: their key opens nothing a server stored. A service of the server's own starts from
/// [`PgServiceConfig::without_key`].
#[cfg(any(test, feature = "testkit"))]
impl Default for PgServiceConfig {
    fn default() -> Self {
        Self {
            encryption_secret: "oneuptime-test-encryption-secret-key".to_string(),
            ..Self::without_key()
        }
    }
}

impl PgServiceConfig {
    /// A service with no hooks, no emitters and no key, for the tables and columns that are kept
    /// as they are written. A column that is kept encrypted or hashed is refused: whoever reads
    /// or writes one names the server's `encryption_secret`.
    pub fn without_key() -> Self {
        Self {
            encryption_secret: String::new(),
            previous_encryption_secret: None,
            rbac: RbacEngine::new(),
            replica_router: Arc::new(ReadReplicaRouter::new(false)),
            audit_emitter: None,
            workflow_emitter: None,
            realtime_emitter: None,
            hooks: PgHookRegistry::default(),
        }
    }
}

/// Result of `PgService::create`.
#[derive(Debug, Clone)]
pub struct CreateResult {
    /// Created record (with decrypted values for caller).
    pub record: PgRow,
    /// Server-owned/retired fields left out (for `X-OneUptime-Fields-Left-Out`).
    pub fields_left_out: Vec<String>,
}

/// The one row an update or a delete writes, as `PgService::find_one_row_and_hold_update_to_it`
/// and `find_one_row_and_hold_delete_to_it` read it (Node's `{ row, writesMore }`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OneRowOfWrite {
    /// The row the write reaches: `None` when it reaches none, or more than one.
    pub row: Option<PgRow>,
    /// Whether the write reaches more than one row. It is then left as it was.
    pub writes_more: bool,
}

impl OneRowOfWrite {
    /// The answer for a write of more than one row.
    const MORE: Self = Self {
        row: None,
        writes_more: true,
    };
}

/// Result of `PgService::find_by`.
#[derive(Debug, Clone)]
pub struct FindResult {
    /// Retrieved rows (decrypted, withheld per-record, M2M hydrated, retired columns backfilled as `null`).
    pub rows: Vec<PgRow>,
    /// Chosen `PagedFind` execution strategy.
    pub strategy: FindStrategy,
    /// Retired columns stripped from `select`.
    pub retired_columns: Vec<String>,
}

/// Result of `PgService::count_by`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CountResult {
    /// Total matching rows (or cap when `is_capped == true`).
    pub count: u64,
    /// `true` when `up_to` capped the count.
    pub is_capped: bool,
}

/// The ids of the related records a reader sees, read as `read_rows` reads, which reads them.
pub(crate) type SeenIds<'a> =
    Pin<Box<dyn Future<Output = Result<HashSet<Uuid>, DbError>> + Send + 'a>>;

/// Generic PostgreSQL CRUD service supporting all 707 OneUptime models with zero monomorphization.
/// A clone shares everything with it: what a hook hands to work that goes on behind its write.
#[derive(Clone)]
pub struct PgService {
    executor: Arc<dyn PgExecutor>,
    config: PgServiceConfig,
    hooks: PgHookRegistry,
    access_changes: Option<AccessChangeRelay>,
    milestones: ProjectMilestonesRelay,
    server_products: Option<ServerProducts>,
}

impl std::fmt::Debug for PgService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgService")
            .field("config", &self.config)
            .field("hook_count", &self.hooks.len())
            .finish()
    }
}

/// Whether a caller writes any row a write names: OneUptime, a master admin (Node's
/// `writesAnyRow`).
fn writes_any_row(props: &InteractionProps) -> bool {
    props.is_root || props.is_master_admin
}

/// The columns nobody may set (an empty create list) that a caller's create gives a value:
/// what OneUptime writes there, a balance, a verified mark, a global flag. Not the columns a
/// create leaves out or writes itself (server-owned, a slug, a value every create defaults), nor
/// the project the request names. None for OneUptime itself or a master admin.
fn server_only_columns_sent(
    table: &PgTableDescriptor,
    data: &PgRow,
    props: &InteractionProps,
) -> Vec<String> {
    if writes_any_row(props) {
        return Vec::new();
    }
    data.keys()
        .filter(|column| {
            find_column(table, column).is_some_and(|col| {
                effective_column_permissions(table, col, DatabaseRequestType::Create).is_empty()
                    && !is_server_owned_on_create(col)
                    && !is_replaced_on_create(table.table_name, col)
                    && table.tenant_column != Some(col.name)
            })
        })
        .cloned()
        .collect()
}

/// Node's `checkCreatePermissionsOnRecord`, for the columns nobody may set: a value the caller
/// gave one is refused once the hooks have had their turn, on the record as it will be written -
/// a hook may refuse the create first, in its own words, or take the value out, as Node's
/// hooks take out a project's goals. One a hook wrote over it is refused all the same: the
/// caller sent it. What a hook writes there of its own is OneUptime's
/// ([`PgService::check_columns_hook_wrote`]).
fn refuse_server_only_columns_sent(
    table: &PgTableDescriptor,
    sent: &[String],
    create_by: &CreateBy,
) -> Result<(), DbError> {
    match sent
        .iter()
        .find(|column| create_by.data.contains_key(column.as_str()))
    {
        Some(column) => Err(DbError::BadData(column_write_refusal(
            DatabaseRequestType::Create.verb(),
            column,
            table.singular_name,
            &[],
        ))),
        None => Ok(()),
    }
}

/// Node's `pinQueryToRows`: holds a write a caller makes through hooks to `ids`, the rows they
/// may write. A write by one id that is its row's stays as it is; one that names rows otherwise
/// is held to these by id, as is one of a single row; one of several rows that names none is
/// held to the caller's project. Returns whether the query now names the rows.
fn pin_query_to_rows(
    table: &PgTableDescriptor,
    query: &mut Map<String, Value>,
    ids: &[Uuid],
    props: &InteractionProps,
) -> bool {
    let one_row = match ids {
        [only] => Some(*only),
        _ => None,
    };
    let sent_id = query.get("_id").filter(|id| !id.is_null());
    if let Some(sent_id) = sent_id {
        if one_row.is_some() && extract_uuid(sent_id).ok() == one_row {
            return true;
        }
        query.insert("_id".to_string(), ids_condition(ids));
        return true;
    }
    if let Some(only) = one_row {
        query.insert("_id".to_string(), Value::String(only.to_string()));
        return true;
    }
    let tenant = table
        .tenant_column
        .zip(props.normalized_tenant_id())
        .filter(|_| !props.is_multi_tenant_request);
    query.extend(tenant.map(|(column, id)| (column.to_string(), Value::String(id))));
    false
}

/// A query value matching the rows `ids`.
fn ids_condition(ids: &[Uuid]) -> Value {
    let ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
    json!({ "_type": "Includes", "value": ids })
}

/// What a delete of `table` by `query` leaves (`rows_kept`): nothing when the query names one row
/// by its id, which the table's own hooks judge (Node's `getOneRowIdNamedBy`).
fn rows_a_delete_leaves(
    table: &PgTableDescriptor,
    query: &Map<String, Value>,
) -> Option<&'static RowsKept> {
    let names_one_row = query.get("_id").is_some_and(|id| extract_uuid(id).is_ok());
    rows_kept(table.table_name).filter(|_| !names_one_row)
}

/// `branches`, each held to what the request is narrowed by too (`FindBy::narrowed_by`).
fn narrowed(
    mut branches: Vec<ScopedQueryBranch>,
    narrowed_by: &[ScopePredicate],
) -> Vec<ScopedQueryBranch> {
    for branch in &mut branches {
        branch.scope_predicates.extend_from_slice(narrowed_by);
    }
    branches
}

/// `branches`, each held to the rows `ids`.
/// The private record a write of `table` - of parts of such records - puts its rows under: the
/// column naming it, the value the write names it by, and its id. None for a write that names
/// none, or names it by no id (the reference checks refuse that).
fn parent_named<'a>(
    table: &PgTableDescriptor,
    data: &'a PgRow,
) -> Option<(PrivateRecordColumn, &'a Value, Uuid)> {
    let parent = read_through(table.table_name).filter(|parent| !parent.is_record)?;
    let sent = data.get(parent.column)?;
    Some((parent, sent, extract_uuid(sent).ok()?))
}

impl file_references::RootReader for PgService {
    async fn rows_by_id(
        &self,
        table: &'static PgTableDescriptor,
        ids: &[Uuid],
        select: Map<String, Value>,
    ) -> Result<Vec<PgRow>, DbError> {
        let ids: Vec<String> = ids.iter().map(Uuid::to_string).collect();
        let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        let query = Map::from_iter([(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": ids }),
        )]);
        let found = self
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                limit,
                &unhooked_root(),
                false,
            )
            .await?;
        Ok(found.rows)
    }
}

/// OneUptime itself, running none of a table's hooks: how the server reads what decides a
/// request, as no caller.
pub(crate) fn unhooked_root() -> InteractionProps {
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    root
}

/// What a write of `table` by `props` is held to about private records beside what its hooks
/// and RBAC hold it to: the privacy filters of the table's Node service, where it narrows the
/// write (`record_privacy::service_narrowing`), and the private record rule of Node's permission
/// layer (`record_privacy::write_narrowing`): a private record, and a part of one, is changed
/// only with the permissions of the teams that own it and of the people named as its owners.
fn privacy_narrowing(
    table: &PgTableDescriptor,
    props: &InteractionProps,
    request: ServiceRequest,
) -> Vec<ScopePredicate> {
    let op = match request {
        ServiceRequest::Delete => DatabaseRequestType::Delete,
        _ => DatabaseRequestType::Update,
    };
    let mut narrowing = service_narrowing(table.table_name, props, request);
    narrowing.extend(write_narrowing(table, props, op));
    narrowing
}

fn branches_of_rows(branches: &[ScopedQueryBranch], ids: &[Uuid]) -> Vec<ScopedQueryBranch> {
    let held = match ids {
        [only] => Value::String(only.to_string()),
        _ => ids_condition(ids),
    };
    branches
        .iter()
        .map(|branch| {
            let mut branch = branch.clone();
            branch.query.insert("_id".to_string(), held.clone());
            branch
        })
        .collect()
}

/// `count` as the `u32` of a page size.
fn page_size(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

struct SwitchAttributionStamp {
    switch_column: &'static str,
    is_on: bool,
    stamped_columns: Vec<&'static str>,
}

/// The columns a read selects: the ones it names, and always the record's `_id`. A read
/// that names none reads the `_id` alone, as Node's `_findBy` has it - never every column:
/// only the columns a select names are checked against what the caller may read, and some
/// of a table's columns nobody may read. OneUptime's own reads (root) may leave the select
/// out to read whole rows.
fn select_of_a_read(find_by: &FindBy) -> Option<Cow<'_, Map<String, Value>>> {
    if find_by.props.is_root {
        return find_by.select.as_ref().map(Cow::Borrowed);
    }
    let mut select = find_by.select.clone().unwrap_or_default();
    select.insert("_id".to_string(), Value::Bool(true));
    Some(Cow::Owned(select))
}

/// Holds a write's `query` to `rows`, by their ids (none: the write reaches no row), and
/// returns the size of the window that covers just them.
fn hold_query_to_rows(query: &mut Map<String, Value>, rows: &[PgRow]) -> u32 {
    let ids: Vec<Uuid> = rows
        .iter()
        .filter_map(|row| row.get("_id").and_then(|id| extract_uuid(id).ok()))
        .collect();
    let held = match ids.as_slice() {
        [only] => Value::String(only.to_string()),
        _ => ids_condition(&ids),
    };
    query.insert("_id".to_string(), held);
    page_size(ids.len().max(1))
}

impl PgService {
    /// Creates a new `PgService` over `executor` and `config`, running the hooks
    /// `config.hooks` holds.
    pub fn new(executor: Arc<dyn PgExecutor>, mut config: PgServiceConfig) -> Self {
        let hooks = std::mem::take(&mut config.hooks);
        Self {
            executor,
            config,
            hooks,
            access_changes: None,
            milestones: ProjectMilestonesRelay::new(),
            server_products: None,
        }
    }

    /// Attaches server-wide product switches (`ServerProducts`, #7479) so non-root writes to
    /// tables of switched-off products are refused with `403 Forbidden`.
    pub fn with_server_products(mut self, server_products: ServerProducts) -> Self {
        self.server_products = Some(server_products);
        self
    }

    /// Returns the configured [`ServerProducts`] switches, if any (from this service or its
    /// [`RbacEngine`]).
    pub fn server_products(&self) -> Option<&ServerProducts> {
        self.server_products
            .as_ref()
            .or_else(|| self.config.rbac.server_products())
    }

    /// Refuses non-root writes to any record table whose product(s) are switched off on the
    /// server (Node's `ProductWriteRefusal.refuseWhileProductIsOff`, #7479). Enforced even for
    /// `is_master_admin`; bypassed only by `is_root`.
    pub(crate) async fn assert_product_is_on_for_write(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        if props.is_root {
            return Ok(());
        }
        if let Some(products) = self.server_products() {
            products.assert_record_table_is_on(table.table_name).await?;
        }
        Ok(())
    }

    /// Wires an [`AccessChangeRelay`] so creating the first record of a product
    /// announces [`AccessChange::ProjectUsageChanged`] (`#14486` Finding 8).
    pub fn with_access_changes(mut self, relay: AccessChangeRelay) -> Self {
        self.access_changes = Some(relay);
        self
    }

    /// Wires a shared [`ProjectMilestones`] recorder (`#14805`).
    pub fn with_milestones(self, milestones: Arc<ProjectMilestones>) -> Self {
        self.milestones.fill(milestones);
        self
    }

    /// Returns this service's [`ProjectMilestones`] recorder, lazily initializing a default one
    /// backed by `primary_pool()` when `with_milestones` was not explicitly called.
    pub fn milestones(&self) -> Option<Arc<ProjectMilestones>> {
        if let Some(existing) = self.milestones.get() {
            return Some(Arc::clone(existing));
        }
        let pool = self.executor.primary_pool()?.clone();
        let access_changes = self.access_changes.clone().unwrap_or_default();
        let created = Arc::new(ProjectMilestones::new(pool, access_changes, None));
        let _ = self.milestones.fill(created);
        self.milestones.get().cloned()
    }

    /// Records `(project_id, milestone)` in the background when backed by PostgreSQL (`#14805`).
    pub fn reach_milestone_in_background(
        &self,
        project_id: impl Into<String>,
        milestone: ActivationMilestone,
        reached_at: Option<DateTime<Utc>>,
    ) {
        if let Some(milestones) = self.milestones() {
            milestones.reach_in_background(project_id, milestone, reached_at);
        }
    }

    /// Returns the active `ENCRYPTION_SECRET` configured on this service.
    pub fn encryption_secret(&self) -> &str {
        &self.config.encryption_secret
    }

    /// The same, and the secret it replaced while one is set: for what reads an encrypted column
    /// in a transaction of its own.
    pub fn encryption_secrets(&self) -> (&str, Option<&str>) {
        (
            &self.config.encryption_secret,
            self.config.previous_encryption_secret.as_deref(),
        )
    }

    /// The hooks this service runs.
    pub fn hooks(&self) -> &PgHookRegistry {
        &self.hooks
    }

    /// Accessor to the configured `RbacEngine`.
    pub fn rbac(&self) -> &RbacEngine {
        &self.config.rbac
    }

    /// The audit log recorder, where this server keeps an audit log: for a hook that records
    /// what is no model's write.
    pub fn audit_emitter(&self) -> Option<Arc<dyn AuditEmitter>> {
        self.config.audit_emitter.clone()
    }

    /// Returns the underlying primary PostgreSQL pool when backed by `SqlxPgExecutor`.
    pub fn primary_pool(&self) -> Option<&PgPool> {
        self.executor.primary_pool()
    }

    /// Accessor to the `ReadReplicaRouter`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn replica_router(&self) -> &ReadReplicaRouter {
        &self.config.replica_router
    }

    fn hooks_for(&self, table_name: &str) -> Option<&dyn ModelHooks> {
        self.hooks.get(table_name).map(AsRef::as_ref)
    }

    /// The key `column` of `table` is kept encrypted or hashed with. A service without one
    /// ([`PgServiceConfig::without_key`]) would keep what nobody can read again, and hand its
    /// reader the cipher for the value: it is refused instead.
    fn key_of(&self, table: &PgTableDescriptor, column: &str) -> Result<&str, DbError> {
        match self.config.encryption_secret.as_str() {
            "" => Err(database_error(format!(
                "{}.{column} is kept encrypted or hashed, and this service has no key.",
                table.table_name
            ))),
            key => Ok(key),
        }
    }

    /// Encrypts or hashes what `row` gives the columns of `table` that are kept so, and refuses what
    /// is no text there. What is protected is the value that is stored, out of any envelope, and
    /// every one is: a text that looks encrypted or hashed is what somebody typed or what another
    /// server answered, in a write on OneUptime's own behalf too. Kept as it came, a stored
    /// ciphertext would be read out to whoever sends it back, and a hash would be a password of its
    /// sender's choice. What has encrypted or hashed a value itself writes it with its own SQL.
    fn protect_write_columns(
        &self,
        table: &PgTableDescriptor,
        row: &mut PgRow,
        is_update: bool,
        is_root: bool,
    ) -> Result<(), DbError> {
        /// Keyed lookup-hash sibling columns maintained beside encrypted secret columns
        /// (Node's `DatabaseService.writeLookupHashes` / `KEYED_LOOKUP_HASH_COLUMNS`).
        /// `(table_name, source_column, hash_column, is_object_id)`
        const LOOKUP_HASH_COLUMNS: [(&str, &str, &str, bool); 6] = [
            ("TelemetryIngestionKey", "secretKey", "secretKeyHash", true),
            (
                "Monitor",
                "serverMonitorSecretKey",
                "serverMonitorSecretKeyHash",
                true,
            ),
            (
                "Monitor",
                "incomingRequestSecretKey",
                "incomingRequestSecretKeyHash",
                true,
            ),
            (
                "Monitor",
                "incomingEmailSecretKey",
                "incomingEmailSecretKeyHash",
                true,
            ),
            (
                "Workflow",
                "webhookSecretKey",
                "webhookSecretKeyHash",
                false,
            ),
            (
                "Workflow",
                "incomingEmailSecretKey",
                "incomingEmailSecretKeyHash",
                true,
            ),
        ];

        for col in table.columns() {
            let lookup_hash = LOOKUP_HASH_COLUMNS
                .iter()
                .find(|(tbl, src, _, _)| *tbl == table.table_name && *src == col.name)
                .copied();

            let Some(mut val) = row.get(col.name).cloned() else {
                continue;
            };
            let is_protected = col.encrypted || col.hashed || lookup_hash.is_some();
            if val.is_object() {
                unwrap_hashed_string_for_unhashed_column(col, &mut val);
                let inside = if is_protected {
                    out_of_envelope(col, &val)?
                } else {
                    None
                };
                val = inside.unwrap_or(val);
                row.insert(col.name.to_string(), val.clone());
            }
            // A JSON column keeps its shape, and the texts in it that are secrets are encrypted.
            // An empty text is read below as any secret's is.
            if is_encrypted_json(col) && !val.is_null() && val.as_str() != Some("") {
                let fields = encrypted_fields(table.table_name, col.name);
                if fields.is_some() && !val.is_object() && !val.is_array() {
                    return Err(DbError::BadData(format!(
                        "{} must be a JSON object or a list.",
                        col.name
                    )));
                }
                let stored = encrypt_json_for_write(&val, fields, self.key_of(table, col.name)?);
                row.insert(col.name.to_string(), stored);
                continue;
            }
            let is_null_value = val.is_null();
            let raw_str_opt = match &val {
                Value::Null => None,
                Value::String(s) => Some(s.clone()),
                _ if is_protected => {
                    return Err(DbError::BadData(format!("{} must be a string.", col.name)));
                }
                Value::Object(map) => map
                    .get("value")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                _ => None,
            };

            let Some(raw_str) = raw_str_opt.as_deref().filter(|s| !s.is_empty()) else {
                // On update, an empty string `""` in a secret/encrypted/hashed field means
                // "leave the existing secret unchanged" (Node's edit-form parity, #14405):
                // drop the column instead of wiping the stored ciphertext or nulling its lookup hash.
                if is_update
                    && keeps_its_value_when_sent_empty(table, col)
                    && raw_str_opt.as_deref().is_some_and(str::is_empty)
                {
                    row.remove(col.name);
                    continue;
                }
                if let Some((_, _, hash_col, _)) = lookup_hash {
                    if is_null_value || raw_str_opt.as_deref().is_some_and(str::is_empty) {
                        row.insert(hash_col.to_string(), Value::Null);
                    }
                }
                continue;
            };

            if let Some((_, _, hash_col, is_object_id)) = lookup_hash {
                let normalized = if is_object_id {
                    raw_str.trim().to_ascii_lowercase()
                } else {
                    raw_str.to_string()
                };
                if normalized.is_empty() {
                    row.insert(hash_col.to_string(), Value::Null);
                } else {
                    let hash = legacy_hash_bare(&normalized, self.key_of(table, col.name)?);
                    row.insert(hash_col.to_string(), Value::String(hash));
                }
            }

            if col.encrypted {
                let cipher = encrypt(raw_str, self.key_of(table, col.name)?);
                row.insert(col.name.to_string(), Value::String(cipher));
            } else if col.hashed {
                // Hashed with the column's own salt column, as Node's `hashSaltColumn` names it
                // for every hashed column there is (`password` -> `passwordSalt`,
                // `masterPassword` -> `masterPasswordSalt`): a fresh salt unless a root write
                // names one.
                let salt_column = format!("{}Salt", col.name);
                let hashed = if find_column(table, &salt_column).is_some() {
                    let salt = if is_root {
                        row.get(&salt_column)
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                            .unwrap_or_else(generate_password_salt)
                    } else {
                        generate_password_salt()
                    };
                    row.insert(salt_column, Value::String(salt.clone()));
                    hash_password(raw_str, &salt, self.key_of(table, col.name)?)
                        .map_err(database_error)?
                } else {
                    legacy_hash_bare(raw_str, self.key_of(table, col.name)?)
                };
                row.insert(col.name.to_string(), Value::String(hashed));
            }
        }
        Ok(())
    }

    /// Decrypts `row` for whoever reads it. Refused where the key is missing.
    fn decrypt_for_reader(
        &self,
        table: &PgTableDescriptor,
        row: &mut PgRow,
    ) -> Result<(), DbError> {
        let is_set = |value: &Value| !value.is_null() && value.as_str() != Some("");
        for column in table.columns().iter().filter(|column| column.encrypted) {
            if row.get(column.name).is_some_and(is_set) {
                self.key_of(table, column.name)?;
            }
        }
        self.decrypt_row(table, row);
        Ok(())
    }

    fn decrypt_row(&self, table: &PgTableDescriptor, row: &mut PgRow) {
        for col in table.columns() {
            if !col.encrypted {
                continue;
            }
            if is_encrypted_json(col) {
                if let Some(stored) = row.get(col.name).filter(|stored| !stored.is_null()) {
                    let read = decrypt_json(
                        stored,
                        encrypted_fields(table.table_name, col.name),
                        &self.config.encryption_secret,
                        self.config.previous_encryption_secret.as_deref(),
                    );
                    row.insert(col.name.to_string(), read);
                }
                continue;
            }
            let Some(val) = row.get(col.name).and_then(Value::as_str) else {
                continue;
            };
            if let Some(plain) = read_stored_value(
                val,
                &self.config.encryption_secret,
                self.config.previous_encryption_secret.as_deref(),
            ) {
                if plain != val {
                    row.insert(col.name.to_string(), Value::String(plain));
                }
            }
        }
    }

    async fn apply_withholding(
        &self,
        table: &'static PgTableDescriptor,
        rows: &mut [PgRow],
        row_ids: &[Uuid],
        plan: &ColumnWithholdingPlan,
    ) -> Result<(), DbError> {
        let mut labels_by_row: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        let label_links = table
            .access_control_column
            .and_then(|c| find_relation(table, c))
            .and_then(|rel| Some((rel, rel.join_table?)));
        if let (false, Some((rel, jt))) = (plan.columns_kept_to_labels.is_empty(), label_links) {
            let (src_col, dst_col) = join_table_columns(table, rel);
            for (src, dst) in self
                .executor
                .read_m2m_pairs(jt, &src_col, &dst_col, row_ids)
                .await?
            {
                labels_by_row.entry(src).or_default().push(dst);
            }
        }
        // Which rows each list of labels reaches: most columns are kept to the same one, which is
        // looked up once. The rows of a table without labels go by those of the records they name.
        let mut reached_by: HashMap<&[Uuid], HashSet<Uuid>> = HashMap::new();
        for labels in plan.columns_kept_to_labels.values() {
            if reached_by.contains_key(labels.as_slice()) {
                continue;
            }
            let reached = if label_links.is_some() {
                rows_with_one_of(labels, labels_by_row.iter())
            } else {
                let condition = granted_labels_condition_for_unlabelled(table, labels);
                self.read_seen_ids(table, row_ids.to_vec(), condition.into_iter().collect())
                    .await?
            };
            reached_by.insert(labels, reached);
        }

        let (owners_by_row, always_owned) = if plan.columns_kept_to_owners.is_empty() {
            (HashMap::new(), HashSet::new())
        } else if let Some(entry) = OwnerTableRegistry::get(table.table_name) {
            let owners = self
                .executor
                .read_owners(
                    entry.owner_user_table,
                    entry.owner_team_table,
                    entry.fk_column,
                    row_ids,
                )
                .await?;
            (owners, HashSet::new())
        } else if let Some(model) = crate::owned_scope::owned_through(table.table_name) {
            let resolved = self
                .read_owned_through_owners(table, rows, row_ids, model)
                .await?;
            (resolved.by_row, resolved.always_owned)
        } else {
            (HashMap::new(), HashSet::new())
        };

        // And which rows are the caller's own, by the teams of their grants or themselves.
        let mut owned_by: HashMap<&(Option<Uuid>, Vec<Uuid>), HashSet<Uuid>> = HashMap::new();
        for owners in plan.columns_kept_to_owners.values() {
            owned_by.entry(owners).or_insert_with(|| {
                let (user, teams) = owners;
                let of_teams = owners_by_row.iter().map(|(row, (_, teams))| (row, teams));
                let mut owned = rows_with_one_of(teams, of_teams);
                let of_users = owners_by_row.iter().map(|(row, (users, _))| (row, users));
                owned.extend(rows_with_one_of(user.as_slice(), of_users));
                owned.extend(&always_owned);
                owned
            });
        }

        let mut read_in: HashMap<&str, Vec<&HashSet<Uuid>>> = HashMap::new();
        for (column, labels) in &plan.columns_kept_to_labels {
            let rows = reached_by.get(labels.as_slice());
            read_in.entry(column).or_default().extend(rows);
        }
        for (column, owners) in &plan.columns_kept_to_owners {
            let rows = owned_by.get(owners);
            read_in.entry(column).or_default().extend(rows);
        }
        for row in rows {
            let id = row.get("_id").and_then(|id| extract_uuid(id).ok());
            plan.strip(row, |column| {
                let rows = read_in.get(column).into_iter().flatten();
                id.is_some_and(|id| rows.into_iter().any(|rows| rows.contains(&id)))
            });
        }
        Ok(())
    }

    async fn read_owned_through_owners(
        &self,
        table: &'static PgTableDescriptor,
        rows: &[PgRow],
        row_ids: &[Uuid],
        model: &crate::owned_scope::OwnedThrough,
    ) -> Result<ResolvedRowOwners, DbError> {
        let mut parents_by_row: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        let mut always_owned: HashSet<Uuid> = HashSet::new();

        if model.is_list {
            if let Some((rel, jt)) =
                find_relation(table, model.key).and_then(|rel| Some((rel, rel.join_table?)))
            {
                let (src_col, dst_col) = join_table_columns(table, rel);
                for (src, dst) in self
                    .executor
                    .read_m2m_pairs(jt, &src_col, &dst_col, row_ids)
                    .await?
                {
                    parents_by_row.entry(src).or_default().push(dst);
                }
            }
            if model.includes_unattributed {
                for &rid in row_ids {
                    if parents_by_row.get(&rid).is_none_or(Vec::is_empty) {
                        always_owned.insert(rid);
                    }
                }
            }
        } else {
            let mut key_cols: Vec<&'static str> = model.keys().collect();
            if let Some(says_kind) = model.says_kind {
                key_cols.push(says_kind.column);
            }
            if model.includes_project_scope {
                if let Some(tenant_col) = table.tenant_column {
                    key_cols.push(tenant_col);
                }
            }
            let all_present = rows.iter().all(|row| {
                row.contains_key("_id") && key_cols.iter().all(|col| row.contains_key(*col))
            });
            let fetched_rows: Vec<PgRow>;
            let source_rows: &[PgRow] = if all_present {
                rows
            } else {
                let mut select = Map::new();
                select.insert("_id".to_string(), Value::Bool(true));
                for &col in &key_cols {
                    select.insert(col.to_string(), Value::Bool(true));
                }
                let mut query = Map::new();
                query.insert(
                    "_id".to_string(),
                    json!({
                        "_type": "Includes",
                        "value": row_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
                    }),
                );
                let mut root = InteractionProps::root();
                root.ignore_hooks = true;
                let limit = u32::try_from(row_ids.len()).unwrap_or(u32::MAX).max(1);
                fetched_rows = self
                    .find_by(table, query, Some(&select), None, 0, limit, &root, true)
                    .await?
                    .rows;
                &fetched_rows
            };

            for row in source_rows {
                let Some(rid) = row.get("_id").and_then(|v| extract_uuid(v).ok()) else {
                    continue;
                };
                if let Some(says_kind) = model.says_kind {
                    if row
                        .get(says_kind.column)
                        .and_then(Value::as_str)
                        .is_some_and(|kind| says_kind.without_owners.contains(&kind))
                    {
                        always_owned.insert(rid);
                        continue;
                    }
                }
                let mut named_ids = Vec::new();
                for key in model.keys() {
                    if let Some(id) = row.get(key).and_then(|v| extract_uuid(v).ok()) {
                        named_ids.push(id);
                    }
                }
                if named_ids.is_empty() {
                    if model.includes_unattributed {
                        always_owned.insert(rid);
                    }
                    continue;
                }
                if model.includes_project_scope {
                    let project_id = table
                        .tenant_column
                        .and_then(|col| row.get(col))
                        .and_then(|v| extract_uuid(v).ok());
                    if project_id.is_some_and(|pid| named_ids.contains(&pid)) {
                        always_owned.insert(rid);
                        continue;
                    }
                }
                parents_by_row.insert(rid, named_ids);
            }
        }

        let mut all_parent_ids: Vec<Uuid> = Vec::new();
        let mut seen_parents: HashSet<Uuid> = HashSet::new();
        for ids in parents_by_row.values() {
            for &id in ids {
                if seen_parents.insert(id) {
                    all_parent_ids.push(id);
                }
            }
        }
        let mut owners_by_row: HashMap<Uuid, (Vec<Uuid>, Vec<Uuid>)> = HashMap::new();
        if all_parent_ids.is_empty() {
            return Ok(ResolvedRowOwners {
                by_row: owners_by_row,
                always_owned,
            });
        }

        let mut parent_owners: HashMap<Uuid, (Vec<Uuid>, Vec<Uuid>)> = HashMap::new();
        for parent_table in model.parents {
            let Some(entry) = OwnerTableRegistry::get(parent_table) else {
                continue;
            };
            let found = self
                .executor
                .read_owners(
                    entry.owner_user_table,
                    entry.owner_team_table,
                    entry.fk_column,
                    &all_parent_ids,
                )
                .await?;
            for (pid, (users, teams)) in found {
                let target = parent_owners.entry(pid).or_default();
                for u in users {
                    if !target.0.contains(&u) {
                        target.0.push(u);
                    }
                }
                for t in teams {
                    if !target.1.contains(&t) {
                        target.1.push(t);
                    }
                }
            }
        }

        for (rid, pids) in parents_by_row {
            let target = owners_by_row.entry(rid).or_default();
            for pid in pids {
                if let Some((users, teams)) = parent_owners.get(&pid) {
                    for &u in users {
                        if !target.0.contains(&u) {
                            target.0.push(u);
                        }
                    }
                    for &t in teams {
                        if !target.1.contains(&t) {
                            target.1.push(t);
                        }
                    }
                }
            }
        }
        Ok(ResolvedRowOwners {
            by_row: owners_by_row,
            always_owned,
        })
    }

    async fn should_use_replica(
        &self,
        props: &InteractionProps,
        table_name: &str,
        is_count: bool,
    ) -> bool {
        // Only a read the caller asked the replica for (the API's counts, and the pages and
        // records of the tables that only grow), and only where no write in the window could
        // be missed (`ReadReplicaRouter::may_read_from_replica`). Without a replica, nothing is
        // asked.
        props.use_read_replica
            && self.config.replica_router.has_replica()
            && (is_count || ReadReplicaRouter::reads_lists_from_replica(table_name))
            && self
                .config
                .replica_router
                .may_read_from_replica(props, table_name)
                .await
    }

    /// The project a write's events are told in: the caller's, else the record's.
    fn event_tenant_id(
        table: &PgTableDescriptor,
        row: &PgRow,
        props: &InteractionProps,
    ) -> Option<String> {
        props
            .normalized_tenant_id()
            .or_else(|| Self::tenant_of_row(table, row))
    }

    /// The project `row` says it is in, where its table has one.
    fn tenant_of_row(table: &PgTableDescriptor, row: &PgRow) -> Option<String> {
        table
            .tenant_column
            .and_then(|tc| row.get(tc))
            .and_then(Value::as_str)
            .map(|s| s.to_ascii_lowercase())
    }

    /// The projects of the rows `ids` of `table` are in, each once: those a write to them marks
    /// for the read replica's routing beside the caller's (Node's `getTenantIdsOfRows`), and
    /// those what is told of the table's writes hears of. Read from the primary, before the
    /// write, and only for one of the two: else nothing is read (Node's
    /// `markWriteForReadReplica`). None when they cannot be read: the caller's mark, and the
    /// window's, still hold.
    async fn tenants_of_ids(&self, table: &PgTableDescriptor, ids: &[Uuid]) -> Vec<String> {
        let is_needed = self.config.replica_router.has_replica()
            || self.hooks.told_of_writes(table.table_name).is_some();
        if ids.is_empty() || !is_needed {
            return Vec::new();
        }
        let (Some(tenant_column), Some(pool)) = (table.tenant_column, self.primary_pool()) else {
            return Vec::new();
        };
        let (Ok(column), Ok(table_ident)) = (
            quote_ident(tenant_column),
            quote_table_ident(table.table_name),
        ) else {
            return Vec::new();
        };
        let sql =
            format!("SELECT DISTINCT {column}::text FROM {table_ident} WHERE \"_id\" = ANY($1)");
        let read = sqlx::query_scalar::<_, Option<String>>(compiled_sql(&sql))
            .bind(ids)
            .fetch_all(pool)
            .await;
        match read {
            Ok(tenants) => tenants
                .into_iter()
                .flatten()
                .map(|tenant| tenant.to_ascii_lowercase())
                .collect(),
            Err(error) => {
                tracing::debug!(
                    table = table.table_name,
                    %error,
                    "Could not read the projects of the rows a write changes."
                );
                Vec::new()
            }
        }
    }

    /// Tells what listens to the writes of `table` that rows of the projects `tenants` were
    /// written and committed: `columns`, for an update (Node's
    /// `TelemetryConfigVersions.afterCreate`, `afterUpdate` and `afterDelete`).
    async fn tell_of_written_rows(
        &self,
        table: &PgTableDescriptor,
        tenants: &[String],
        columns: Vec<&str>,
    ) {
        self.tell_listener(table, tenants, columns, false).await;
    }

    /// The same, of rows that were deleted.
    async fn tell_of_deleted_rows(&self, table: &PgTableDescriptor, tenants: &[String]) {
        self.tell_listener(table, tenants, Vec::new(), true).await;
    }

    async fn tell_listener(
        &self,
        table: &PgTableDescriptor,
        tenants: &[String],
        columns: Vec<&str>,
        are_deleted: bool,
    ) {
        if let Some(listener) = self.hooks.told_of_writes(table.table_name) {
            listener
                .rows_written(RowsWritten {
                    table_name: table.table_name,
                    project_ids: tenants.to_vec(),
                    columns,
                    are_deleted,
                })
                .await;
        }
    }

    async fn tell_direct_listener(
        &self,
        table: &PgTableDescriptor,
        tenants: &[String],
        columns: Vec<&str>,
        are_deleted: bool,
    ) {
        if let Some(listener) = self.hooks.told_of_writes(table.table_name) {
            listener
                .direct_rows_written(RowsWritten {
                    table_name: table.table_name,
                    project_ids: tenants.to_vec(),
                    columns,
                    are_deleted,
                })
                .await;
        }
    }
}

/// Those of `rows`, each with what it has of a kind, that have one of `wanted`.
fn rows_with_one_of<'a>(
    wanted: &[Uuid],
    rows: impl Iterator<Item = (&'a Uuid, &'a Vec<Uuid>)>,
) -> HashSet<Uuid> {
    let wanted: HashSet<&Uuid> = wanted.iter().collect();
    rows.filter(|(_, has)| has.iter().any(|one| wanted.contains(one)))
        .map(|(row, _)| *row)
        .collect()
}

struct ResolvedRowOwners {
    by_row: HashMap<Uuid, (Vec<Uuid>, Vec<Uuid>)>,
    always_owned: HashSet<Uuid>,
}
