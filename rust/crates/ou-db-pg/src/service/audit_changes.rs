//! What a row was made with, what an update changed in it, and what a deleted one held, as the
//! audit log is told of them (Node's `recordCreate`, `recordUpdate` and `recordDelete`): the lists
//! of a new row, whose columns the log reads itself; each changed column as it was, and as it is
//! now; and of a deleted row, every column. A list, and a reference named by its relation, are
//! told as the records they name, by id and name, so that an entry reads "Production -> Staging"
//! rather than as two ids.

use super::events_and_diff::UpdateDiffSnapshot;
use super::read::ReadRowsRequest;
use super::round_writes::ids_of_list;
use super::{
    id_in, ids_condition, page_size, unhooked_root, AuditEmitter, AuditEvent, AuditUpdate, PgRow,
    PgService, ToldChange,
};
use crate::heap_future::boxed;
use crate::hooks::{DeleteBy, UpdateBy};
use crate::job_with_record::JobWithRecord;
use crate::metadata::{find_column, find_relation, find_table, join_table_columns};
use crate::pending_invitee_profiles::{ProfileReader, USER_TABLE_NAME};
use crate::props::{DatabaseRequestType, DbError, InteractionProps};
use crate::query::ScopedQueryBranch;
use crate::record_memory::RecordMemory;
use crate::relation_id;
use ou_schema_ir::{PgRelationDescriptor, PgTableDescriptor};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use uuid::Uuid;

/// The most records of a change whose names are read that the row did not hold before
/// (`MAX_RELATION_NAME_LOOKUPS`). A change that names more is told in full; the rest keep their
/// ids alone.
const MAX_RELATION_NAME_LOOKUPS: usize = 100;

/// The credentials a person sets and nobody reads back, by the table that keeps them: what
/// Node's services hand `WriteOnlyCredentialChanges` before an update.
const WRITE_ONLY_CREDENTIALS: [(&str, &[&str]); 4] = [
    ("CodeRepository", &["secretToken"]),
    ("MonitorSecret", &["secretValue"]),
    ("ProjectCallSMSConfig", &["providerSecrets"]),
    (
        "ProjectSMTPConfig",
        &[
            "password",
            "clientSecret",
            "amazonSesSecretAccessKey",
            "sendgridApiKey",
            "mailgunApiKey",
            "postmarkServerToken",
            "resendApiKey",
        ],
    ),
];

/// The columns a write changed in one row, as they were and as they are now.
#[derive(Debug, Default, PartialEq)]
pub(super) struct AuditedChange {
    pub(super) before: PgRow,
    pub(super) after: PgRow,
}

impl AuditedChange {
    /// A change of one column, from `was` to `now`.
    pub(super) fn of_column(column: &str, was: Value, now: Value) -> Self {
        Self {
            before: Map::from_iter([(column.to_string(), was)]),
            after: Map::from_iter([(column.to_string(), now)]),
        }
    }
}

/// A row an update wrote, and what is known to have changed in it.
pub(super) struct ChangedRow<'a> {
    pub(super) table: &'static PgTableDescriptor,
    /// The row before the write.
    pub(super) before: &'a UpdateDiffSnapshot,
    /// What the update wrote, as it named it.
    pub(super) written: &'a PgRow,
    /// The changed columns, as the row holds them now.
    pub(super) columns: PgRow,
    /// The changed lists, each with the records it holds now.
    pub(super) lists: &'a [(String, BTreeSet<Uuid>)],
    /// The project the change is recorded in.
    pub(super) project: Option<Uuid>,
}

/// A list or a reference a write changed: the records it named, and the ones it names now.
struct ChangedReference {
    relation: &'static PgRelationDescriptor,
    was: BTreeSet<Uuid>,
    now: BTreeSet<Uuid>,
}

impl ChangedReference {
    /// `ids` as an entry tells them: the records of a list, or the one a reference points at.
    fn told(&self, ids: &BTreeSet<Uuid>, names: &HashMap<Uuid, String>) -> Value {
        let mut records = ids
            .iter()
            .map(|id| told_record(*id, names.get(id).map(String::as_str)));
        if self.relation.join_table.is_some() {
            Value::Array(records.collect())
        } else {
            records.next().unwrap_or(Value::Null)
        }
    }
}

/// A record an entry names, by its id and what it is called.
fn told_record(id: Uuid, name: Option<&str>) -> Value {
    match name {
        Some(name) => json!({ "_id": id.to_string(), "name": name }),
        None => json!({ "_id": id.to_string() }),
    }
}

/// A record an entry names that is still there.
struct NamedRecord {
    /// What the audit log calls it: a person by their name, else their email address, and any
    /// other record by its `name`.
    name: Option<String>,
    /// Whether it is of the project whose log names it, which every person is: the name of a
    /// record of another project is not this one's to read.
    is_of_project: bool,
    /// Whether it is of no project, as a probe that OneUptime runs for everybody.
    is_of_none: bool,
}

/// Whether nobody may read `relation`, which then is in no entry.
fn is_unreadable(relation: &PgRelationDescriptor) -> bool {
    relation.has_declared_access_control() && relation.read_permissions().is_empty()
}

/// The relation an update wrote `column` by (`currentMonitorStatus: { "_id": ... }`), as the
/// dashboard's forms do: its change is told under the name the update gave it. A relation nobody
/// may read is told by its column, which the audit log keeps to that column's readers.
fn relation_written_for(
    table: &'static PgTableDescriptor,
    column: &str,
    written: &PgRow,
) -> Option<&'static PgRelationDescriptor> {
    table.relations().iter().find(|relation| {
        relation.join_table.is_none()
            && relation.join_column == Some(column)
            && relation.property_name != column
            && written.contains_key(relation.property_name)
            && !is_unreadable(relation)
    })
}

fn id_named_by(value: &Value) -> BTreeSet<Uuid> {
    relation_id::read(value)
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
        .into_iter()
        .collect()
}

/// The columns an update's entry names even where the audit log leaves them out: the ones it asks
/// for itself, and each credential it writes that nobody reads back (Node's
/// `WriteOnlyCredentialChanges`, called by the hooks of its table). The log leaves a column nobody
/// may read out of its entries, so a password changed alone would leave none; named here, it is
/// recorded as changed - by whom, and when - and never with its value.
pub(super) fn audit_log_include_columns(
    table: &PgTableDescriptor,
    update_by: &UpdateBy,
) -> Vec<String> {
    let mut included = update_by.audit_log_include_columns.clone();
    if !update_by.props.ignore_hooks {
        let credentials = WRITE_ONLY_CREDENTIALS
            .iter()
            .filter(|(name, _)| *name == table.table_name)
            .flat_map(|(_, columns)| columns.iter().copied());
        for credential in credentials {
            if update_by.data.contains_key(credential)
                && !included.iter().any(|column| column == credential)
            {
                included.push(credential.to_string());
            }
        }
    }
    included
}

/// The update `event` tells of, and what it changed. A row that could not be read before its write
/// is told without its columns, so that the change is in the log all the same.
pub(super) fn told_update(
    event: AuditEvent,
    change: Option<AuditedChange>,
    include_columns: Vec<String>,
) -> ToldChange {
    match change {
        Some(AuditedChange { before, after }) => ToldChange::Update(AuditUpdate {
            event,
            before,
            after,
            include_columns,
        }),
        None => ToldChange::Made(event),
    }
}

impl PgService {
    /// Whether the audit log is told of the writes of `table`: only an edition with an audit log
    /// has an emitter for it.
    pub(super) fn is_audited(&self, table: &PgTableDescriptor) -> bool {
        self.audit_emitter_of(table).is_some()
    }

    pub(super) fn audit_emitter_of(&self, table: &PgTableDescriptor) -> Option<&dyn AuditEmitter> {
        self.config
            .audit_emitter
            .as_deref()
            .filter(|_| table.enable_audit_log)
    }

    /// Tells the audit log of a record `props` made, and of the lists it was made with (Node's
    /// `recordCreate`): `lists` as the create wrote them, or `None` of a record written round the
    /// service, whose lists are read here. `owed` is the job that was queued with the record.
    pub(super) async fn emit_audit_of_create(
        &self,
        table: &'static PgTableDescriptor,
        (record_id, tenant_id): (Uuid, Option<String>),
        props: &InteractionProps,
        lists: Option<&PgRow>,
        owed: Option<JobWithRecord>,
    ) {
        let Some(emitter) = self.audit_emitter_of(table) else {
            return;
        };
        let lists = match lists {
            Some(lists) => lists.clone(),
            None => boxed(|| self.lists_held(table, record_id)).await,
        };
        let told = self.lists_told(table, tenant_id.as_deref(), lists).await;
        let op = DatabaseRequestType::Create;
        let event = AuditEvent::of_write(table, op, &record_id.to_string(), tenant_id, props);
        emitter.record(ToldChange::Create(event, told), owed).await;
    }

    /// The `lists` a record of `table` is made with, each as the records it names, as the audit
    /// log of the project `tenant_id` is told of them.
    pub(super) async fn lists_told(
        &self,
        table: &'static PgTableDescriptor,
        tenant_id: Option<&str>,
        lists: PgRow,
    ) -> PgRow {
        let project = tenant_id.and_then(|id| Uuid::parse_str(id).ok());
        let mut lookups_left = MAX_RELATION_NAME_LOOKUPS;
        let mut told = PgRow::new();
        for (name, list) in lists {
            let now = ids_of_list(&list);
            let relation = find_relation(table, &name).filter(|it| !is_unreadable(it));
            let Some(relation) = relation.filter(|_| !now.is_empty()) else {
                continue;
            };
            let was = BTreeSet::new();
            let made_with = ChangedReference { relation, was, now };
            let names =
                boxed(|| self.names_of_reference(&made_with, project, &mut lookups_left)).await;
            told.insert(name, made_with.told(&made_with.now, &names));
        }
        told
    }

    /// The lists the record `id` of `table` holds, each as the ids of its records, but for those
    /// nobody may read. None where they could not be read: its create is in the log all the same.
    async fn lists_held(&self, table: &'static PgTableDescriptor, id: Uuid) -> PgRow {
        let relations = table.relations().iter();
        let lists: Vec<&str> = relations
            .filter(|relation| relation.join_table.is_some() && !is_unreadable(relation))
            .map(|relation| relation.property_name)
            .collect();
        if lists.is_empty() {
            return PgRow::new();
        }
        let row = self.row_for_audit_log(table, id, &lists).await;
        row.unwrap_or_default()
    }

    /// Tells the audit log what an update by `props` changed in a row (Node's `recordUpdate`).
    /// `included` are the columns told even where the log leaves them out, and `owed` is the job
    /// that was queued with the change.
    pub(super) async fn emit_audit_of_update(
        &self,
        table: &PgTableDescriptor,
        (record_id, tenant_id): (&str, Option<String>),
        props: &InteractionProps,
        (change, included): (Option<AuditedChange>, Vec<String>),
        owed: Option<JobWithRecord>,
    ) {
        let Some(emitter) = self.audit_emitter_of(table) else {
            return;
        };
        let op = DatabaseRequestType::Update;
        let event = AuditEvent::of_write(table, op, record_id, tenant_id, props);
        emitter
            .record(told_update(event, change, included), owed)
            .await;
    }

    /// What a write changed in a row, for the audit log. `None` when the row, or a list it
    /// changed, could not be read before the write: nobody can tell what it held.
    pub(super) async fn audited_change(&self, changed: ChangedRow<'_>) -> Option<AuditedChange> {
        let held = changed.before.found_row()?;
        let mut change = AuditedChange::default();
        let mut references = Vec::new();
        for (column, now) in changed.columns {
            let was = held.get(&column).cloned().unwrap_or(Value::Null);
            if let Some(relation) = relation_written_for(changed.table, &column, changed.written) {
                references.push(ChangedReference {
                    relation,
                    was: id_named_by(&was),
                    now: id_named_by(&now),
                });
                continue;
            }
            change.before.insert(column.clone(), was);
            change.after.insert(column, now);
        }
        for (list, now) in changed.lists {
            references.push(ChangedReference {
                relation: find_relation(changed.table, list)?,
                was: changed.before.list_held(list)?.clone(),
                now: now.clone(),
            });
        }
        let mut lookups_left = MAX_RELATION_NAME_LOOKUPS;
        for reference in references {
            let names =
                boxed(|| self.names_of_reference(&reference, changed.project, &mut lookups_left))
                    .await;
            let field = reference.relation.property_name;
            let was = reference.told(&reference.was, &names);
            let now = reference.told(&reference.now, &names);
            change.before.insert(field.to_string(), was);
            change.after.insert(field.to_string(), now);
        }
        Some(change)
    }

    /// The names of the records `reference` named and names now, by id. Best effort: a read that
    /// fails leaves the ids, and never costs the entry (`addRelationNames`). A record of another
    /// project is not named, and one of none only where the row held it before: else its id is the
    /// caller's.
    async fn names_of_reference(
        &self,
        reference: &ChangedReference,
        project: Option<Uuid>,
        lookups_left: &mut usize,
    ) -> HashMap<Uuid, String> {
        let Some(related) = find_table(reference.relation.target_table) else {
            return HashMap::new();
        };
        let added = reference.now.difference(&reference.was);
        let mut ids: Vec<Uuid> = added.copied().take(*lookups_left).collect();
        *lookups_left -= ids.len();
        ids.extend(&reference.was);
        if ids.is_empty() || find_column(related, "name").is_none() {
            return HashMap::new();
        }
        match self.named_records(related, ids, project).await {
            Ok(records) => records
                .into_iter()
                .filter(|(id, record)| {
                    record.is_of_project || record.is_of_none && reference.was.contains(id)
                })
                .filter_map(|(id, record)| Some((id, record.name?)))
                .collect(),
            Err(error) => {
                tracing::warn!(
                    table = related.table_name,
                    %error,
                    "Could not read the names of the records a change names: the audit log keeps their ids"
                );
                HashMap::new()
            }
        }
    }

    /// The records `ids` of `related` that are there, by id, as the audit log of `project` names
    /// them. Someone only invited to the project is named as the project knows them
    /// (`PendingInviteeProfiles`), and never by their account.
    async fn named_records(
        &self,
        related: &'static PgTableDescriptor,
        ids: Vec<Uuid>,
        project: Option<Uuid>,
    ) -> Result<HashMap<Uuid, NamedRecord>, DbError> {
        let is_person = related.table_name == USER_TABLE_NAME;
        let mut select = Map::new();
        let columns = ["_id", "name"]
            .into_iter()
            .filter(|column| find_column(related, column).is_some())
            .chain(is_person.then_some("email"))
            .chain(related.tenant_column);
        for column in columns {
            select.insert(column.to_string(), Value::Bool(true));
        }
        let rows = self.rows_by_id(related, &ids, Some(&select), false).await?;
        let withheld = match project.filter(|_| is_person) {
            Some(project) => {
                let reader = ProfileReader::Project(project);
                self.read_withheld_user_profiles(ids, reader, None, Some(project))
                    .await?
            }
            None => HashMap::new(),
        };
        let named = |row: &PgRow| {
            let id = id_in(row, "_id")?;
            let text = |column: &str| {
                let text = row.get(column).and_then(Value::as_str);
                text.filter(|text| !text.trim().is_empty())
                    .map(str::to_string)
            };
            let name = match withheld.get(&id) {
                Some(profile) => (profile.invitee_name.clone())
                    .or_else(|| profile.invitee_email.clone())
                    .or_else(|| text("email")),
                None => text("name").or_else(|| text("email")),
            };
            let tenant = related.tenant_column.and_then(|column| id_in(row, column));
            let is_of_project = is_person || (tenant.is_some() && tenant == project);
            let record = NamedRecord {
                name,
                is_of_project,
                is_of_none: tenant.is_none(),
            };
            Some((id, record))
        };
        Ok(rows.iter().filter_map(named).collect())
    }

    /// The rows `ids` of `table` that are there, read as OneUptime: the columns `select` names,
    /// or every one.
    pub(super) async fn rows_by_id(
        &self,
        table: &'static PgTableDescriptor,
        ids: &[Uuid],
        select: Option<&Map<String, Value>>,
        include_deleted: bool,
    ) -> Result<Vec<PgRow>, DbError> {
        let branch = ScopedQueryBranch {
            query: Map::from_iter([("_id".to_string(), ids_condition(ids))]),
            scope_predicates: Vec::new(),
        };
        let (rows, _) = self
            .read_rows(ReadRowsRequest {
                table,
                branches: vec![branch],
                raw_select: select,
                raw_sort: None,
                sort_keys: None,
                page: (0, page_size(ids.len())),
                props: &unhooked_root(),
                include_deleted,
                use_read_replica: false,
                audience_project_id: None,
                memory: RecordMemory::of_own_work(),
            })
            .await?;
        Ok(rows)
    }

    /// The rows `ids` that `delete_by` is about to delete, by id, whole: what the audit log is
    /// told of each once it is gone (Node's `addAuditSnapshotColumnsToDeleteSelect` and
    /// `readRelatedIdsOfAuditSnapshot`). Nothing is read where no audit log is kept of the table.
    /// A read that fails is the delete's own failure, as in Node: once the rows are gone, nothing
    /// could say what they held.
    pub(super) async fn rows_told_of_delete(
        &self,
        table: &'static PgTableDescriptor,
        ids: &[Uuid],
        delete_by: &DeleteBy,
    ) -> Result<HashMap<Uuid, PgRow>, DbError> {
        if ids.is_empty() || !self.is_audited(table) {
            return Ok(HashMap::new());
        }
        let rows = self
            .rows_by_id(table, ids, None, delete_by.finds_deleted_rows)
            .await?;
        // Each project's log names a record as that project knows it.
        let mut by_project: HashMap<Option<Uuid>, Vec<PgRow>> = HashMap::new();
        for row in rows {
            let project = Self::event_tenant_id(table, &row, &delete_by.props);
            let project = project.and_then(|id| Uuid::parse_str(&id).ok());
            by_project.entry(project).or_default().push(row);
        }
        let mut told = HashMap::with_capacity(ids.len());
        for (project, mut rows) in by_project {
            boxed(|| self.add_records_named(table, project, &mut rows)).await?;
            told.extend(
                rows.into_iter()
                    .filter_map(|row| Some((id_in(&row, "_id")?, row))),
            );
        }
        Ok(told)
    }

    /// Adds each relation of `table` to `rows`, rows of it in `project`, as the records it names
    /// (Node's `RelatedIdsRead` and `addRelationNames`): the record a column of the row names, or
    /// none, and the records of a list. A record that is gone is not named, as a read of the
    /// relation would not find it. Every table's records are read once, whatever relations and
    /// rows name them.
    async fn add_records_named(
        &self,
        table: &'static PgTableDescriptor,
        project: Option<Uuid>,
        rows: &mut [PgRow],
    ) -> Result<(), DbError> {
        let row_ids: Vec<Uuid> = rows.iter().filter_map(|row| id_in(row, "_id")).collect();
        let mut relations = Vec::new();
        let mut asked: BTreeMap<&str, BTreeSet<Uuid>> = BTreeMap::new();
        for relation in table.relations().iter().filter(|it| !is_unreadable(it)) {
            let mut named: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
            if let Some(join_table) = relation.join_table {
                let (row_column, record_column) = join_table_columns(table, relation);
                let pairs = self
                    .executor
                    .read_m2m_pairs(join_table, &row_column, &record_column, &row_ids)
                    .await?;
                for (row, record) in pairs {
                    named.entry(row).or_default().push(record);
                }
            } else if let Some(column) = relation.join_column {
                let records = rows
                    .iter()
                    .filter_map(|row| Some((id_in(row, "_id")?, vec![id_in(row, column)?])));
                named.extend(records);
            }
            asked
                .entry(relation.target_table)
                .or_default()
                .extend(named.values().flatten());
            relations.push((relation, named));
        }
        let mut found: HashMap<&str, HashMap<Uuid, NamedRecord>> = HashMap::new();
        for (target, ids) in asked {
            if let Some(related) = find_table(target).filter(|_| !ids.is_empty()) {
                let ids = ids.into_iter().collect();
                let records = boxed(|| self.named_records(related, ids, project)).await?;
                found.insert(target, records);
            }
        }
        for row in rows {
            let Some(id) = id_in(row, "_id") else {
                continue;
            };
            for (relation, named) in &relations {
                let named = named.get(&id).into_iter().flatten();
                let mut records = named.filter_map(|record| {
                    let found = found.get(relation.target_table)?.get(record)?;
                    let name = found.name.as_deref().filter(|_| found.is_of_project);
                    Some(told_record(*record, name))
                });
                let told = if relation.join_table.is_some() {
                    Value::Array(records.collect())
                } else {
                    records.next().unwrap_or(Value::Null)
                };
                row.insert(relation.property_name.to_string(), told);
            }
        }
        Ok(())
    }

    /// What the audit log is told of the rows `ids`, which `props` deletes, each as it was read
    /// before the `DELETE` (Node's `recordDeleteInAuditLog`): `told` holds the rows whole, and
    /// `snapshots` what every delete keeps of them. A row that read did not find is told as
    /// deleted alone, so that its delete is in the log all the same.
    pub(super) fn told_deletes(
        table: &PgTableDescriptor,
        ids: &[Uuid],
        props: &InteractionProps,
        snapshots: &HashMap<Uuid, PgRow>,
        mut told: HashMap<Uuid, PgRow>,
    ) -> Vec<ToldChange> {
        let op = DatabaseRequestType::Delete;
        let changes = ids.iter().map(|id| {
            let held = told.remove(id);
            let tenant_id = match snapshots.get(id).or(held.as_ref()) {
                Some(row) => Self::event_tenant_id(table, row, props),
                None => props.normalized_tenant_id(),
            };
            let event = AuditEvent::of_write(table, op, &id.to_string(), tenant_id, props);
            match held {
                Some(row) => ToldChange::Delete(event, row),
                None => ToldChange::Made(event),
            }
        });
        changes.collect()
    }

    /// Tells the audit log of rows of `table` that are deleted, each with the job that was queued
    /// with the delete to store its entry.
    pub(super) async fn record_each_delete(
        &self,
        table: &PgTableDescriptor,
        deleted: Vec<(ToldChange, Option<JobWithRecord>)>,
    ) {
        let Some(emitter) = self.audit_emitter_of(table) else {
            return;
        };
        for (change, owed) in deleted {
            emitter.record(change, owed).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::props::WorkflowRunAsAudit;
    use crate::service::{
        CountByGroupExecRequest, CountByGroupResult, CountExecRequest, DeleteExecRequest,
        DeleteExecResult, FindExecRequest, InMemoryPgExecutor, InsertExecRequest, InsertExecResult,
        ListChange, ListChanges, LockListExecRequest, LockedList, PgExecutor, PgServiceConfig,
        RecordingAuditEmitter, RecordingWorkflowEmitter, UpdateExecRequest,
    };
    use async_trait::async_trait;
    use parking_lot::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
    const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
    const EDITOR: &str = "33333333-3333-4333-8333-333333333333";
    const MONITOR: &str = "44444444-4444-4444-8444-444444444444";
    const UP: &str = "55555555-5555-4555-8555-555555555555";
    const DOWN: &str = "66666666-6666-4666-8666-666666666666";
    const LABEL_A: &str = "a0000000-0000-4000-8000-000000000001";
    const LABEL_B: &str = "a0000000-0000-4000-8000-000000000002";
    const LABEL_ELSEWHERE: &str = "a0000000-0000-4000-8000-000000000003";

    /// What a read of a row around its write finds, where a test does not let it read the row.
    #[derive(Debug, Clone, Copy)]
    enum Finds {
        Nothing,
        AFailure,
    }

    /// The in-memory executor, counting those reads and answering them as the test sets it to.
    #[derive(Default)]
    struct Executor {
        rows: InMemoryPgExecutor,
        reads: AtomicUsize,
        finds: Mutex<Option<Finds>>,
        /// The table every other read of fails, if a test names one.
        fails_finds_of: Mutex<Option<&'static str>>,
    }

    #[async_trait]
    impl PgExecutor for Executor {
        async fn find(&self, req: &FindExecRequest) -> Result<Vec<PgRow>, DbError> {
            if self.fails_finds_of.lock().as_deref() == Some(req.table.table_name) {
                return Err(DbError::BadData("the read failed".to_string()));
            }
            self.rows.find(req).await
        }

        async fn count(&self, req: &CountExecRequest) -> Result<u64, DbError> {
            self.rows.count(req).await
        }

        async fn count_by_group(
            &self,
            req: &CountByGroupExecRequest,
        ) -> Result<CountByGroupResult, DbError> {
            self.rows.count_by_group(req).await
        }

        async fn insert(&self, req: &InsertExecRequest) -> Result<InsertExecResult, DbError> {
            self.rows.insert(req).await
        }

        async fn update(&self, req: &UpdateExecRequest) -> Result<u64, DbError> {
            self.rows.update(req).await
        }

        async fn delete(&self, req: &DeleteExecRequest) -> Result<DeleteExecResult, DbError> {
            self.rows.delete(req).await
        }

        async fn lock_list<'a>(
            &'a self,
            req: &LockListExecRequest,
        ) -> Result<Box<dyn LockedList + 'a>, DbError> {
            self.rows.lock_list(req).await
        }

        async fn read_m2m_pairs(
            &self,
            join_table: &str,
            src_col: &str,
            dst_col: &str,
            src_ids: &[Uuid],
        ) -> Result<Vec<(Uuid, Uuid)>, DbError> {
            self.rows
                .read_m2m_pairs(join_table, src_col, dst_col, src_ids)
                .await
        }

        async fn read_owners(
            &self,
            owner_user_table: &str,
            owner_team_table: &str,
            fk_col: &str,
            record_ids: &[Uuid],
        ) -> Result<HashMap<Uuid, (Vec<Uuid>, Vec<Uuid>)>, DbError> {
            self.rows
                .read_owners(owner_user_table, owner_team_table, fk_col, record_ids)
                .await
        }

        async fn snapshot_row_for_diff(
            &self,
            table: &'static PgTableDescriptor,
            id: Uuid,
            columns: &[String],
        ) -> Result<Option<PgRow>, DbError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            let finds = *self.finds.lock();
            match finds {
                Some(Finds::Nothing) => Ok(None),
                Some(Finds::AFailure) => Err(DbError::BadData("the read failed".to_string())),
                None => self.rows.snapshot_row_for_diff(table, id, columns).await,
            }
        }

        fn enforces_required_fields(&self) -> bool {
            false
        }
    }

    struct Harness {
        executor: Arc<Executor>,
        audit: Arc<RecordingAuditEmitter>,
        service: PgService,
    }

    impl Harness {
        fn new() -> Self {
            Self::with_audit_log(true)
        }

        fn with_audit_log(keeps_one: bool) -> Self {
            let executor = Arc::new(Executor::default());
            let audit = Arc::new(RecordingAuditEmitter::default());
            let config = PgServiceConfig {
                audit_emitter: keeps_one.then(|| audit.clone() as Arc<dyn AuditEmitter>),
                ..PgServiceConfig::default()
            };
            Self {
                service: PgService::new(executor.clone(), config),
                executor,
                audit,
            }
        }

        fn seed(&self, table: &str, row: Value) -> Result<(), String> {
            self.executor.rows.seed_row(table, row_of(row)?);
            Ok(())
        }

        async fn update(&self, table: &str, id: &str, data: Value) -> TestResult {
            let update_by = UpdateBy::by_id(id.parse()?, row_of(data)?, editor());
            self.service.update_by(table_of(table)?, update_by).await?;
            Ok(())
        }

        async fn delete(&self, table: &str, id: &str) -> TestResult {
            let delete_by = DeleteBy::by_id(id.parse()?, editor());
            self.service.delete_by(table_of(table)?, delete_by).await?;
            Ok(())
        }

        /// What the one Delete recorded says its record held in `columns`.
        fn held(&self, columns: &[&str]) -> Result<Value, String> {
            let deletes = self.audit.deletes();
            let [(event, row)] = deletes.as_slice() else {
                return Err(format!("expected one delete, got {deletes:?}"));
            };
            assert_eq!(event.operation, "delete");
            assert_eq!(self.audit.events(), std::slice::from_ref(event));
            let told = columns
                .iter()
                .filter_map(|column| Some((column.to_string(), row.get(*column)?.clone())));
            Ok(Value::Object(told.collect()))
        }

        /// The one Update recorded: its columns before and after.
        fn only_change(&self) -> Result<(Value, Value), String> {
            match self.audit.updates().as_slice() {
                [update] => Ok((
                    Value::Object(update.before.clone()),
                    Value::Object(update.after.clone()),
                )),
                updates => Err(format!("expected one update, got {updates:?}")),
            }
        }
    }

    fn table_of(name: &str) -> Result<&'static PgTableDescriptor, String> {
        find_table(name).ok_or_else(|| format!("no table {name}"))
    }

    fn row_of(value: Value) -> Result<PgRow, String> {
        match value {
            Value::Object(row) => Ok(row),
            other => Err(format!("not a row: {other}")),
        }
    }

    /// Someone of the project, whose request the server has checked.
    fn editor() -> InteractionProps {
        InteractionProps {
            tenant_id: Some(PROJECT.to_string()),
            user_id: Some(EDITOR.to_string()),
            ..InteractionProps::root()
        }
    }

    fn monitor() -> Value {
        json!({
            "_id": MONITOR,
            "projectId": PROJECT,
            "name": "Web",
            "description": "The shop",
            "currentMonitorStatusId": UP,
        })
    }

    #[tokio::test]
    async fn an_update_tells_the_audit_log_the_old_and_the_new_value_of_what_it_changed(
    ) -> TestResult {
        let h = Harness::new();
        h.seed("Monitor", monitor())?;
        // A form sends every field it shows, changed or not.
        let form = json!({ "name": "API", "description": "The shop" });
        h.update("Monitor", MONITOR, form).await?;

        let updates = h.audit.updates();
        let [update] = updates.as_slice() else {
            return Err(format!("expected one update, got {updates:?}").into());
        };
        assert_eq!(
            Value::Object(update.before.clone()),
            json!({ "name": "Web" })
        );
        assert_eq!(
            Value::Object(update.after.clone()),
            json!({ "name": "API" })
        );
        assert!(update.include_columns.is_empty());
        assert_eq!(update.event.table_name, "Monitor");
        assert_eq!(update.event.operation, "update");
        assert_eq!(update.event.record_id, MONITOR);
        assert_eq!(update.event.tenant_id.as_deref(), Some(PROJECT));
        assert_eq!(update.event.user_id.as_deref(), Some(EDITOR));
        // And nothing without its columns, which would be recorded as the whole row.
        assert!(h.audit.events().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn an_update_that_writes_a_row_back_as_it_was_leaves_no_entry() -> TestResult {
        let h = Harness::new();
        h.seed("Monitor", monitor())?;
        let status = json!({ "_id": UP, "projectId": PROJECT, "name": "Operational" });
        h.seed("MonitorStatus", status)?;
        let same = json!({
            "name": "Web",
            "description": "The shop",
            "currentMonitorStatusId": UP,
        });
        h.update("Monitor", MONITOR, same).await?;
        assert_eq!(h.audit.updates(), Vec::new());
        assert_eq!(h.audit.events(), Vec::new());
        Ok(())
    }

    /// The switch of the project's audit log is recorded even while the log is off, so a rename
    /// must not look like one: its entry holds the name and nothing else.
    #[tokio::test]
    async fn renaming_a_project_is_no_change_of_its_audit_log_switch() -> TestResult {
        let h = Harness::new();
        let project = json!({ "_id": PROJECT, "name": "Acme", "enableAuditLogs": false });
        h.seed("Project", project)?;
        h.update("Project", PROJECT, json!({ "name": "Acme Inc." }))
            .await?;
        assert_eq!(
            h.only_change()?,
            (json!({ "name": "Acme" }), json!({ "name": "Acme Inc." }))
        );
        let event = h.audit.updates().remove(0).event;
        assert_eq!(event.tenant_id.as_deref(), Some(PROJECT));
        assert!(h.audit.events().is_empty());
        Ok(())
    }

    /// Each row of an update of several is told what changed in it, and a row that already read
    /// as the update writes it is not told at all.
    #[tokio::test]
    async fn an_update_of_several_rows_records_the_ones_it_changed() -> TestResult {
        let h = Harness::new();
        let ids: Vec<String> = (0..3).map(|_| Uuid::new_v4().to_string()).collect();
        for (id, name) in ids.iter().zip(["Web", "Shop", "API"]) {
            let row = json!({ "_id": id, "projectId": PROJECT, "name": name });
            h.seed("Monitor", row)?;
        }
        let query = row_of(json!({ "projectId": PROJECT }))?;
        let data = row_of(json!({ "name": "Shop" }))?;
        // OneUptime's own write, in no project: each entry is filed in its row's.
        let update_by = UpdateBy::new(query, data, InteractionProps::root());
        h.service.update_by(table_of("Monitor")?, update_by).await?;

        let mut told: Vec<(String, Option<String>, Value)> = h
            .audit
            .updates()
            .into_iter()
            .map(|update| {
                let was = Value::Object(update.before);
                (update.event.record_id, update.event.tenant_id, was)
            })
            .collect();
        told.sort_by(|a, b| a.0.cmp(&b.0));
        let mut expected = vec![
            (
                ids[0].clone(),
                Some(PROJECT.to_string()),
                json!({ "name": "Web" }),
            ),
            (
                ids[2].clone(),
                Some(PROJECT.to_string()),
                json!({ "name": "API" }),
            ),
        ];
        expected.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(told, expected);
        Ok(())
    }

    /// A changed list is told as the records it held and holds, by name. A record of another
    /// project is not named: its name is not this project's to read.
    #[tokio::test]
    async fn a_changed_list_is_recorded_as_the_records_it_names() -> TestResult {
        let h = Harness::new();
        h.seed("Monitor", monitor())?;
        for (id, project, name) in [
            (LABEL_A, PROJECT, "Payments"),
            (LABEL_B, PROJECT, "EU"),
            (LABEL_ELSEWHERE, OTHER_PROJECT, "Secret Project"),
        ] {
            let row = json!({ "_id": id, "projectId": project, "name": name });
            h.seed("Label", row)?;
        }
        h.executor
            .rows
            .seed_m2m("MonitorLabel", MONITOR.parse()?, LABEL_A.parse()?);

        // Written round the hooks, which refuse a record of another project.
        let mut props = editor();
        props.ignore_hooks = true;
        let written = row_of(json!({ "labels": [{ "_id": LABEL_B }, LABEL_ELSEWHERE] }))?;
        let update_by = UpdateBy::by_id(MONITOR.parse()?, written, props);
        h.service.update_by(table_of("Monitor")?, update_by).await?;
        let payments = json!({ "_id": LABEL_A, "name": "Payments" });
        let eu = json!({ "_id": LABEL_B, "name": "EU" });
        assert_eq!(
            h.only_change()?,
            (
                json!({ "labels": [payments] }),
                json!({ "labels": [eu, { "_id": LABEL_ELSEWHERE }] })
            )
        );

        // One entry added and one taken out, by entry: the whole list on both sides.
        let mut update_by = UpdateBy::by_id(MONITOR.parse()?, PgRow::new(), editor());
        update_by.list_changes = Some(ListChanges::from_iter([(
            "labels".to_string(),
            ListChange {
                add: vec![LABEL_A.parse()?],
                remove: vec![LABEL_ELSEWHERE.parse()?],
            },
        )]));
        h.service.update_by(table_of("Monitor")?, update_by).await?;
        let update = h.audit.updates().pop().ok_or("no second update")?;
        assert_eq!(update.after.get("labels"), Some(&json!([payments, eu])));

        // The same list written again changes nothing.
        let same = json!({ "labels": [LABEL_A, LABEL_B] });
        h.update("Monitor", MONITOR, same).await?;
        assert_eq!(h.audit.updates().len(), 2);
        Ok(())
    }

    /// A reference the update writes by its relation, as the dashboard's forms do, is told under
    /// the relation's name with the names of both records; one written by its id is that id.
    #[tokio::test]
    async fn a_changed_reference_is_recorded_under_the_name_the_update_gave_it() -> TestResult {
        let h = Harness::new();
        h.seed("Monitor", monitor())?;
        for (id, name) in [(UP, "Operational"), (DOWN, "Offline")] {
            let row = json!({ "_id": id, "projectId": PROJECT, "name": name });
            h.seed("MonitorStatus", row)?;
        }
        let written = json!({ "currentMonitorStatus": { "_id": DOWN } });
        h.update("Monitor", MONITOR, written).await?;
        let operational = json!({ "_id": UP, "name": "Operational" });
        let offline = json!({ "_id": DOWN, "name": "Offline" });
        assert_eq!(
            h.only_change()?,
            (
                json!({ "currentMonitorStatus": operational }),
                json!({ "currentMonitorStatus": offline })
            )
        );

        let written = json!({ "currentMonitorStatusId": UP });
        h.update("Monitor", MONITOR, written).await?;
        let update = h.audit.updates().pop().ok_or("no second update")?;
        assert_eq!(
            Value::Object(update.before),
            json!({ "currentMonitorStatusId": DOWN })
        );
        assert_eq!(
            Value::Object(update.after),
            json!({ "currentMonitorStatusId": UP })
        );

        // Cleared by its relation.
        let cleared = json!({ "currentMonitorStatus": null });
        h.update("Monitor", MONITOR, cleared).await?;
        let update = h.audit.updates().pop().ok_or("no third update")?;
        assert_eq!(
            Value::Object(update.before),
            json!({ "currentMonitorStatus": operational })
        );
        assert_eq!(
            Value::Object(update.after),
            json!({ "currentMonitorStatus": null })
        );
        Ok(())
    }

    /// People are named by their name, else their email address - and someone only invited to the
    /// project as the project knows them, never by their account.
    #[tokio::test]
    async fn people_in_a_changed_list_are_named_as_the_project_knows_them() -> TestResult {
        const RULE: &str = "77777777-7777-4777-8777-777777777777";
        const MEMBER: &str = "b0000000-0000-4000-8000-000000000001";
        const NAMELESS: &str = "b0000000-0000-4000-8000-000000000002";
        const INVITED: &str = "b0000000-0000-4000-8000-000000000003";
        const INVITED_BY_ADDRESS: &str = "b0000000-0000-4000-8000-000000000004";
        let h = Harness::new();
        let rule = json!({ "_id": RULE, "projectId": PROJECT, "name": "Payments" });
        h.seed("MonitorOwnerRule", rule)?;
        for (id, name, email) in [
            (MEMBER, json!("Alice"), "alice@acme.test"),
            (NAMELESS, Value::Null, "bob@acme.test"),
            (INVITED, json!("Carol's Own Name"), "carol@home.test"),
            (INVITED_BY_ADDRESS, json!("Dan's Own Name"), "dan@home.test"),
        ] {
            h.seed("User", json!({ "_id": id, "name": name, "email": email }))?;
        }
        for (id, accepted, name, email) in [
            (MEMBER, true, Value::Null, Value::Null),
            (NAMELESS, true, Value::Null, Value::Null),
            (INVITED, false, json!("Carol"), json!("carol@acme.test")),
            (
                INVITED_BY_ADDRESS,
                false,
                Value::Null,
                json!("dan@acme.test"),
            ),
        ] {
            let membership = json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": PROJECT,
                "userId": id,
                "hasAcceptedInvitation": accepted,
                "inviteeName": name,
                "inviteeEmail": email,
            });
            h.seed("TeamMember", membership)?;
        }
        h.executor
            .rows
            .seed_m2m("MonitorOwnerRuleOwnerUser", RULE.parse()?, INVITED.parse()?);
        let written = json!({ "ownerUsers": [MEMBER, NAMELESS, INVITED_BY_ADDRESS] });
        h.update("MonitorOwnerRule", RULE, written).await?;
        assert_eq!(
            h.only_change()?,
            (
                json!({ "ownerUsers": [{ "_id": INVITED, "name": "Carol" }] }),
                json!({ "ownerUsers": [
                    { "_id": MEMBER, "name": "Alice" },
                    { "_id": NAMELESS, "name": "bob@acme.test" },
                    { "_id": INVITED_BY_ADDRESS, "name": "dan@acme.test" },
                ] })
            )
        );
        Ok(())
    }

    /// Who turned a switch, and when, is told with it - and not on a row whose switch stood where
    /// the update put it.
    #[tokio::test]
    async fn an_archived_record_is_recorded_with_who_archived_it() -> TestResult {
        let h = Harness::new();
        let label = json!({
            "_id": LABEL_A,
            "projectId": PROJECT,
            "name": "Payments",
            "isArchived": false,
        });
        h.seed("Label", label)?;
        let archive = json!({ "isArchived": true });
        h.update("Label", LABEL_A, archive.clone()).await?;
        let (before, after) = h.only_change()?;
        assert_eq!(
            before,
            json!({ "isArchived": false, "archivedAt": null, "archivedByUserId": null })
        );
        assert_eq!(after["isArchived"], json!(true));
        assert_eq!(after["archivedByUserId"], json!(EDITOR));
        assert!(after["archivedAt"].is_string(), "{after}");

        h.update("Label", LABEL_A, archive).await?;
        assert_eq!(h.audit.updates().len(), 1);
        // Another change of an archived one says nothing of its archiving.
        let written = json!({ "isArchived": true, "name": "Billing" });
        h.update("Label", LABEL_A, written).await?;
        let update = h.audit.updates().pop().ok_or("no second update")?;
        assert_eq!(Value::Object(update.before), json!({ "name": "Payments" }));
        Ok(())
    }

    /// A password changed alone is still in the log: the log leaves a column nobody may read out
    /// of its entries, unless the update names it.
    #[tokio::test]
    async fn a_credential_nobody_reads_back_is_named_when_it_changes() -> TestResult {
        const CONFIG: &str = "88888888-8888-4888-8888-888888888888";
        let h = Harness::new();
        let config = json!({
            "_id": CONFIG,
            "projectId": PROJECT,
            "name": "Mail",
            "password": "old-password",
            "clientSecret": null,
        });
        h.seed("ProjectSMTPConfig", config)?;
        let rotated = json!({ "password": "new-password" });
        h.update("ProjectSMTPConfig", CONFIG, rotated).await?;
        let update = h.audit.updates().pop().ok_or("no update")?;
        assert_eq!(update.include_columns, ["password"]);
        assert_eq!(update.after.keys().collect::<Vec<_>>(), ["password"]);
        // The value the log is handed is never the new password in the clear.
        assert_ne!(update.after.get("password"), Some(&json!("new-password")));

        // Nothing is named that the update does not write, nor when the hooks do not run, as in
        // Node, where they name it. What an update asks for itself is.
        h.update("ProjectSMTPConfig", CONFIG, json!({ "name": "Post" }))
            .await?;
        let update = h.audit.updates().pop().ok_or("no update")?;
        assert!(update.include_columns.is_empty());
        let mut props = editor();
        props.ignore_hooks = true;
        let data = row_of(json!({ "clientSecret": "s3cret" }))?;
        let mut update_by = UpdateBy::by_id(CONFIG.parse()?, data, props);
        update_by.audit_log_include_columns = vec!["hostname".to_string()];
        let table = table_of("ProjectSMTPConfig")?;
        h.service.update_by(table, update_by).await?;
        let update = h.audit.updates().pop().ok_or("no update")?;
        assert_eq!(update.include_columns, ["hostname"]);
        Ok(())
    }

    /// Every credential named is a column of its table that is kept encrypted and that nobody may
    /// read: any other would be told with its value.
    #[test]
    fn the_credentials_named_are_encrypted_columns_nobody_may_read() -> Result<(), String> {
        for (table, columns) in WRITE_ONLY_CREDENTIALS {
            let descriptor = table_of(table)?;
            assert!(descriptor.enable_audit_log, "{table}");
            for column in columns {
                let found = find_column(descriptor, column)
                    .ok_or_else(|| format!("{table}.{column} is no column"))?;
                assert!(found.encrypted, "{table}.{column}");
                assert!(found.has_declared_access_control(), "{table}.{column}");
                assert!(found.read_permissions().is_empty(), "{table}.{column}");
            }
        }
        Ok(())
    }

    /// The entry of a workflow's change says what the workflow ran as, beside what it changed.
    #[tokio::test]
    async fn the_change_a_workflow_made_says_what_it_ran_as() -> TestResult {
        let h = Harness::new();
        h.seed("Monitor", monitor())?;
        let ran_as = WorkflowRunAsAudit {
            run_as: "WorkflowOwner".to_string(),
            custom_role_name: None,
            given_by_user_id: Some(EDITOR.to_string()),
            given_by_api_key_id: None,
            given_by_name: Some("Alice".to_string()),
        };
        let mut props = InteractionProps::root();
        props.workflow_id = Some(DOWN.to_string());
        props.workflow_run_as_audit = Some(ran_as.clone());
        let data = row_of(json!({ "name": "API" }))?;
        let update_by = UpdateBy::by_id(MONITOR.parse()?, data, props);
        h.service.update_by(table_of("Monitor")?, update_by).await?;
        let update = h.audit.updates().pop().ok_or("no update")?;
        assert_eq!(update.event.workflow_run_as_audit, Some(ran_as));
        Ok(())
    }

    /// A change is never lost from the log: a row that could not be read before its write is
    /// recorded without its columns.
    #[tokio::test]
    async fn a_row_that_could_not_be_read_first_is_still_recorded() -> TestResult {
        for finds in [Finds::AFailure, Finds::Nothing] {
            let h = Harness::new();
            h.seed("Monitor", monitor())?;
            *h.executor.finds.lock() = Some(finds);
            h.update("Monitor", MONITOR, json!({ "name": "API" }))
                .await?;
            let events = h.audit.events();
            assert_eq!(events.len(), 1, "{finds:?}: {events:?}");
            assert_eq!(events[0].operation, "update");
            assert_eq!(events[0].record_id, MONITOR);
            assert_eq!(h.audit.updates(), Vec::new());
        }
        Ok(())
    }

    /// An edition without an audit log reads no row for one. What a person changes is read once
    /// all the same: a row their write leaves as it is keeps who last changed it.
    #[tokio::test]
    async fn without_an_audit_log_no_row_is_read_for_it() -> TestResult {
        for (keeps_one, props, reads) in [
            (false, InteractionProps::root(), 0),
            (true, InteractionProps::root(), 2),
            (false, editor(), 1),
            (true, editor(), 2),
        ] {
            let h = Harness::with_audit_log(keeps_one);
            h.seed("Monitor", monitor())?;
            let data = row_of(json!({ "name": "API" }))?;
            let update_by = UpdateBy::by_id(MONITOR.parse()?, data, props);
            h.service.update_by(table_of("Monitor")?, update_by).await?;
            assert_eq!(h.executor.reads.load(Ordering::SeqCst), reads);
        }
        Ok(())
    }

    /// Records named beyond the limit keep their ids: naming them never costs the entry.
    #[tokio::test]
    async fn a_change_that_names_more_records_than_are_looked_up_keeps_their_ids() -> TestResult {
        let h = Harness::new();
        h.seed("Monitor", monitor())?;
        let mut labels = Vec::new();
        for number in 0..=MAX_RELATION_NAME_LOOKUPS {
            let id = Uuid::new_v4().to_string();
            let row = json!({ "_id": id, "projectId": PROJECT, "name": format!("L{number}") });
            h.seed("Label", row)?;
            labels.push(id);
        }
        h.update("Monitor", MONITOR, json!({ "labels": labels }))
            .await?;
        let (_, after) = h.only_change()?;
        let told = after["labels"].as_array().ok_or("no list")?;
        assert_eq!(told.len(), MAX_RELATION_NAME_LOOKUPS + 1);
        let named = told.iter().filter(|label| label.get("name").is_some());
        assert_eq!(named.count(), MAX_RELATION_NAME_LOOKUPS);
        Ok(())
    }

    /// A new record is told with the lists it was made with, each record by its id and its name. One
    /// of another project keeps its id alone, and a list of nothing is not told.
    #[tokio::test]
    async fn a_new_record_is_recorded_with_the_lists_it_was_made_with() -> TestResult {
        let h = Harness::new();
        for (id, project, name) in [
            (LABEL_A, PROJECT, "Payments"),
            (LABEL_B, PROJECT, "EU"),
            (LABEL_ELSEWHERE, OTHER_PROJECT, "Secret Project"),
        ] {
            let row = json!({ "_id": id, "projectId": project, "name": name });
            h.seed("Label", row)?;
        }
        let mut row = row_of(monitor())?;
        let labels = json!([{ "_id": LABEL_B }, LABEL_A, LABEL_ELSEWHERE]);
        row.insert("labels".to_string(), labels);
        row.insert("hosts".to_string(), json!([]));
        // Made round the hooks, which refuse a record of another project.
        let mut props = editor();
        props.ignore_hooks = true;
        h.service
            .create(table_of("Monitor")?, row, &props, Vec::new())
            .await?;

        let creates = h.audit.creates();
        let [(event, lists)] = creates.as_slice() else {
            return Err(format!("expected one create, got {creates:?}").into());
        };
        assert_eq!(h.audit.events(), std::slice::from_ref(event));
        assert_eq!(event.operation, "create");
        assert_eq!(event.record_id, MONITOR);
        assert_eq!(event.tenant_id.as_deref(), Some(PROJECT));
        assert_eq!(event.user_id.as_deref(), Some(EDITOR));
        assert_eq!(
            Value::Object(lists.clone()),
            json!({ "labels": [
                { "_id": LABEL_A, "name": "Payments" },
                { "_id": LABEL_B, "name": "EU" },
                { "_id": LABEL_ELSEWHERE },
            ] })
        );
        Ok(())
    }

    /// A record written round the service is told with the lists it was saved with, whether the
    /// service announces it or its writer tells the log alone. Names that cannot be read leave the
    /// ids, and lists that cannot be read the record alone.
    #[tokio::test]
    async fn a_record_written_round_the_service_is_recorded_with_its_lists() -> TestResult {
        let h = Harness::new();
        let monitors = table_of("Monitor")?;
        let id: Uuid = MONITOR.parse()?;
        h.seed("Monitor", monitor())?;
        let label = json!({ "_id": LABEL_A, "projectId": PROJECT, "name": "Payments" });
        h.seed("Label", label)?;
        h.executor
            .rows
            .seed_m2m("MonitorLabel", id, LABEL_A.parse()?);
        h.service.announce_insert("Monitor", &[id]).await;
        for unread in [None, Some("Label"), Some("Monitor")] {
            *h.executor.fails_finds_of.lock() = unread;
            h.service
                .record_create_in_audit_log(monitors, id, None, &editor())
                .await;
        }
        let creates = h.audit.creates().into_iter();
        let told: Vec<Value> = creates.map(|(_, lists)| Value::Object(lists)).collect();
        let named = json!({ "labels": [{ "_id": LABEL_A, "name": "Payments" }] });
        assert_eq!(
            told,
            [
                named.clone(),
                named,
                json!({ "labels": [{ "_id": LABEL_A }] }),
                json!({}),
            ]
        );

        // Where no log is kept, nothing is read for one.
        let h = Harness::with_audit_log(false);
        h.service
            .record_create_in_audit_log(monitors, id, None, &editor())
            .await;
        assert_eq!(h.executor.rows.recorded_sql().len(), 0);
        Ok(())
    }

    /// Nothing can read a deleted record any more, so the log is handed all of it: every column,
    /// and what its relations named, by id and name. A record that is gone too is named by none.
    #[tokio::test]
    async fn a_deleted_record_is_recorded_with_everything_it_held() -> TestResult {
        let h = Harness::new();
        let mut row = row_of(monitor())?;
        row.insert("createdByUserId".to_string(), json!(EDITOR));
        row.insert("lastModifiedByUserId".to_string(), json!(EDITOR));
        h.seed("Monitor", Value::Object(row))?;
        h.seed("Project", json!({ "_id": PROJECT, "name": "Acme" }))?;
        let status = json!({ "_id": UP, "projectId": PROJECT, "name": "Operational" });
        h.seed("MonitorStatus", status)?;
        h.seed(
            "User",
            json!({ "_id": EDITOR, "name": "Alice", "email": "alice@acme.test" }),
        )?;
        for (id, project, name) in [
            (LABEL_A, PROJECT, "Payments"),
            (LABEL_ELSEWHERE, OTHER_PROJECT, "Secret Project"),
        ] {
            let row = json!({ "_id": id, "projectId": project, "name": name });
            h.seed("Label", row)?;
        }
        // One the row names, and that is no longer there.
        for label in [LABEL_A, LABEL_ELSEWHERE, LABEL_B] {
            h.executor
                .rows
                .seed_m2m("MonitorLabel", MONITOR.parse()?, label.parse()?);
        }

        h.delete("Monitor", MONITOR).await?;
        let (event, _) = h.audit.deletes().remove(0);
        assert_eq!(event.table_name, "Monitor");
        assert_eq!(event.record_id, MONITOR);
        assert_eq!(event.tenant_id.as_deref(), Some(PROJECT));
        assert_eq!(event.user_id.as_deref(), Some(EDITOR));
        assert_eq!(
            h.held(&[
                "_id",
                "projectId",
                "name",
                "description",
                "currentMonitorStatusId"
            ])?,
            monitor()
        );
        // The record of another project keeps its id alone: its name is not this one's to read.
        let named = ["project", "currentMonitorStatus", "createdByUser", "labels"];
        assert_eq!(
            h.held(&named)?,
            json!({
                "project": { "_id": PROJECT, "name": "Acme" },
                "currentMonitorStatus": { "_id": UP, "name": "Operational" },
                "createdByUser": { "_id": EDITOR, "name": "Alice" },
                "labels": [{ "_id": LABEL_A, "name": "Payments" }, { "_id": LABEL_ELSEWHERE }],
            })
        );
        // Every relation is told, one that names nothing too, but for one nobody may read.
        let row = h.audit.deletes().remove(0).1;
        for relation in table_of("Monitor")?.relations() {
            let told = row.get(relation.property_name);
            assert_eq!(told.is_none(), is_unreadable(relation), "{relation:?}");
        }
        assert!(!row.contains_key("lastModifiedByUser"));
        assert_eq!(row.get("deletedByUser"), None);
        assert!(h.executor.rows.all_rows("Monitor").is_empty());
        Ok(())
    }

    /// Only the audit log, which redacts it, is handed the record: a workflow hears which one is
    /// gone, of which project, and whether it was private.
    #[tokio::test]
    async fn a_workflow_is_not_handed_what_a_deleted_record_held() -> TestResult {
        let h = Harness::new();
        let workflows = Arc::new(RecordingWorkflowEmitter::default());
        let config = PgServiceConfig {
            audit_emitter: Some(h.audit.clone()),
            workflow_emitter: Some(workflows.clone()),
            ..PgServiceConfig::default()
        };
        let service = PgService::new(h.executor.clone(), config);
        let gone = json!({ "_id": MONITOR, "projectId": PROJECT, "isPrivate": true });
        let mut incident = row_of(gone.clone())?;
        incident.insert("title".to_string(), json!("Leaked key"));
        h.seed("Incident", Value::Object(incident))?;
        let delete_by = DeleteBy::by_id(MONITOR.parse()?, editor());
        service.delete_by(table_of("Incident")?, delete_by).await?;

        assert_eq!(h.held(&["title"])?, json!({ "title": "Leaked key" }));
        let heard: Vec<Value> = (workflows.events().into_iter())
            .map(|event| Value::Object(event.data))
            .collect();
        assert_eq!(heard, [gone]);
        Ok(())
    }

    /// Each row of a delete of several is recorded with what it held, in its own project's log,
    /// which names a person as that project knows them.
    #[tokio::test]
    async fn a_delete_of_several_rows_records_each_in_its_own_project() -> TestResult {
        let h = Harness::new();
        h.seed(
            "User",
            json!({ "_id": EDITOR, "name": "Alice's Own Name", "email": "a@home.test" }),
        )?;
        for (project, accepted, invitee) in [
            (PROJECT, true, Value::Null),
            (OTHER_PROJECT, false, json!("Alice")),
        ] {
            let membership = json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project,
                "userId": EDITOR,
                "hasAcceptedInvitation": accepted,
                "inviteeName": invitee,
            });
            h.seed("TeamMember", membership)?;
        }
        for (id, project, name) in [(LABEL_A, PROJECT, "EU"), (LABEL_B, OTHER_PROJECT, "US")] {
            let row = json!({
                "_id": id,
                "projectId": project,
                "name": name,
                "createdByUserId": EDITOR,
            });
            h.seed("Label", row)?;
        }
        // OneUptime's own delete, in no project.
        let query = row_of(json!({ "_id": { "_type": "Includes", "value": [LABEL_A, LABEL_B] } }))?;
        let delete_by = DeleteBy::new(query, InteractionProps::root());
        h.service.delete_by(table_of("Label")?, delete_by).await?;

        let told = |id: &str| {
            let deletes = h.audit.deletes();
            let found = deletes.into_iter().find(|(event, _)| event.record_id == id);
            let (event, row) = found.ok_or_else(|| format!("{id} is not told"))?;
            Ok::<_, String>((
                event.tenant_id,
                row["name"].clone(),
                row["createdByUser"].clone(),
            ))
        };
        let created_by = |name: &str| json!({ "_id": EDITOR, "name": name });
        assert_eq!(
            told(LABEL_A)?,
            (
                Some(PROJECT.to_string()),
                json!("EU"),
                created_by("Alice's Own Name")
            )
        );
        assert_eq!(
            told(LABEL_B)?,
            (
                Some(OTHER_PROJECT.to_string()),
                json!("US"),
                created_by("Alice")
            )
        );
        assert_eq!(h.audit.deletes().len(), 2);
        Ok(())
    }

    /// What a record held can be read only while it is there, so a delete that cannot read the
    /// record, or what it names, fails and deletes nothing, as in Node.
    #[tokio::test]
    async fn a_record_that_cannot_be_read_for_the_audit_log_is_not_deleted() -> TestResult {
        for unread in ["Monitor", "MonitorStatus"] {
            let h = Harness::new();
            h.seed("Monitor", monitor())?;
            *h.executor.fails_finds_of.lock() = Some(unread);
            assert!(h.delete("Monitor", MONITOR).await.is_err(), "{unread}");
            assert_eq!(h.executor.rows.all_rows("Monitor").len(), 1, "{unread}");
            assert_eq!(h.audit.events(), Vec::new(), "{unread}");
            assert_eq!(h.audit.deletes(), Vec::new(), "{unread}");

            // Read again, it goes, and is recorded.
            *h.executor.fails_finds_of.lock() = None;
            h.delete("Monitor", MONITOR).await?;
            assert!(h.executor.rows.all_rows("Monitor").is_empty(), "{unread}");
            assert_eq!(h.audit.deletes().len(), 1, "{unread}");
        }
        Ok(())
    }

    /// Without an audit log too, nothing is deleted whose project could not be read: the workflows
    /// and the open pages of that project would never hear of it.
    #[tokio::test]
    async fn a_record_whose_project_cannot_be_read_is_not_deleted() -> TestResult {
        let h = Harness::new();
        let workflows = Arc::new(RecordingWorkflowEmitter::default());
        let config = PgServiceConfig {
            workflow_emitter: Some(workflows.clone()),
            ..PgServiceConfig::default()
        };
        let service = PgService::new(h.executor.clone(), config);
        h.seed("Monitor", monitor())?;
        let delete = || DeleteBy::new(Map::new(), InteractionProps::root());
        *h.executor.finds.lock() = Some(Finds::AFailure);
        let table = table_of("Monitor")?;
        assert!(service.delete_by(table, delete()).await.is_err());
        assert_eq!(h.executor.rows.all_rows("Monitor").len(), 1);
        assert!(workflows.events().is_empty());

        *h.executor.finds.lock() = None;
        assert_eq!(service.delete_by(table, delete()).await?, 1);
        assert_eq!(workflows.events().len(), 1);
        Ok(())
    }

    /// An edition without an audit log reads no more of a row it deletes than its project and its
    /// privacy, and only where something else is told of the delete; nor is more read of a table
    /// whose changes no log keeps, or before a delete for good, which tells nobody.
    #[tokio::test]
    async fn without_an_audit_log_a_deleted_row_is_not_read_whole() -> TestResult {
        let selects = |h: &Harness| {
            let recorded = h.executor.rows.recorded_sql();
            let selects = recorded.iter().filter(|it| it.sql.starts_with("SELECT"));
            selects.count()
        };
        for (keeps_one, reads_it) in [(false, false), (true, true)] {
            let h = Harness::with_audit_log(keeps_one);
            h.seed("Monitor", monitor())?;
            h.delete("Monitor", MONITOR).await?;
            assert_eq!(selects(&h) > 0, reads_it);
            assert_eq!(h.executor.reads.load(Ordering::SeqCst), 0);
        }

        let h = Harness::new();
        h.seed("UserSession", json!({ "_id": UP, "userId": EDITOR }))?;
        assert!(!table_of("UserSession")?.enable_audit_log);
        h.delete("UserSession", UP).await?;
        assert_eq!(selects(&h), 0);

        h.seed("Monitor", monitor())?;
        let delete_by = DeleteBy::by_id(MONITOR.parse()?, editor());
        h.service
            .hard_delete_by(table_of("Monitor")?, delete_by)
            .await?;
        assert_eq!(selects(&h), 0);
        assert_eq!(h.audit.events(), Vec::new());
        Ok(())
    }
}
