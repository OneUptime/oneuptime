//! Node's check that a write names only records of its own project (`ProjectReferencesService`,
//! `ProjectReferenceCheck` and `ProjectScopedReferenceValidator`). A create or an update of a
//! table whose Node service extends `ProjectReferencesService` is refused when a list, a
//! relation or a JSON column it writes names a record that is not its project's, or a person who
//! is not a member of it, in the same words whether the record is another project's or no
//! record at all.
//!
//! `PgService` runs the check before a table's own `on_before_create` and `on_before_update`, as
//! each Node service calls `super.onBeforeCreate` first, and skips it as it skips them
//! (`ignore_hooks`). A table's hooks run what Node's service checks before it
//! (`ModelHooks::check_create_before_references`) and take over a relation or a list Node's
//! service checks itself (`ModelHooks::relations_checked_by_service`), for the write they are
//! asked about.

use crate::hooks::{CreateBy, HookContext, ModelHooks, UpdateBy};
use crate::metadata::find_table;
use crate::project_reference_json::json_reference_reader;
use crate::project_reference_tables::PROJECT_REFERENCE_TABLES;
use crate::props::{DbError, InteractionProps};
use crate::service::PgRow;
use crate::service::PgService;
use ou_schema_ir::PgTableDescriptor;
use ou_wire::LIMIT_PER_PROJECT;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// A list or a relation of a table that names records of another (Node's
/// `ProjectReferenceColumn`): each list, and each relation with an ID column that is neither
/// the tenant's nor one OneUptime stamps, to a model with a project of its own or to a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReferenceColumn {
    /// The list or the relation.
    pub column: &'static str,
    /// The relation's ID column; none for a list.
    pub id_column: Option<&'static str>,
    /// Whether it is a list.
    pub is_list: bool,
    /// What a refusal calls its records: the column's title, or the singular name of the model
    /// it names.
    pub model_name: &'static str,
    /// The table of the records it names.
    pub target: &'static str,
}

/// A table whose Node service extends `ProjectReferencesService`, with what the check needs of
/// it (`project_reference_tables.rs`, written from Node's sources).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectReferenceTable {
    /// The table.
    pub table: &'static str,
    /// Node's `checksServerWrites`: whether OneUptime's own writes, made as root in no project,
    /// are checked too.
    pub checks_server_writes: bool,
    /// Its lists and relations that name records.
    pub columns: &'static [ReferenceColumn],
    /// Each list and relation Node's service checks itself on some write
    /// (`getRelationsCheckedByService`, `getListsCheckedByService`): the only ones the check
    /// leaves to the table's hooks, when they say they check them.
    pub checked_by_service: &'static [&'static str],
    /// Node's `getJsonReferenceColumns`: its JSON columns whose value names records.
    pub json_columns: &'static [&'static str],
}

/// Every table whose Node service extends `ProjectReferencesService`, by name.
pub fn project_reference_tables() -> &'static [ProjectReferenceTable] {
    PROJECT_REFERENCE_TABLES
}

/// The table `table_name`, if its Node service extends `ProjectReferencesService`.
pub fn project_reference_table(table_name: &str) -> Option<&'static ProjectReferenceTable> {
    PROJECT_REFERENCE_TABLES
        .binary_search_by(|table| table.table.cmp(table_name))
        .ok()
        .and_then(|index| PROJECT_REFERENCE_TABLES.get(index))
}

/// Whether a write a table's hooks are asked about is a create or an update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferenceWriteKind {
    /// A create.
    Create,
    /// An update.
    Update,
}

/// Node's `ProjectReferenceWrite`: the write a table's hooks are asked which references they
/// check themselves on.
#[derive(Debug, Clone, Copy)]
pub struct ProjectReferenceWrite<'a> {
    /// A create or an update.
    pub kind: ReferenceWriteKind,
    /// Who makes it.
    pub props: &'a InteractionProps,
}

/// A record a write names (Node's `ProjectScopedReference`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectScopedReference {
    /// What a refusal calls the record.
    pub model_name: String,
    /// Its id, as the write sent it.
    pub id: String,
    /// The table it is a record of.
    pub target: &'static str,
    /// Whether an id no record has is refused too; one that may dangle (a cost rule's) is
    /// refused only when it is a record of another project.
    pub must_exist: bool,
}

impl ProjectScopedReference {
    /// A reference to the record `id` of `target`, refused when no record of the project has it.
    pub fn new(model_name: impl Into<String>, id: impl Into<String>, target: &'static str) -> Self {
        Self {
            model_name: model_name.into(),
            id: id.into(),
            target,
            must_exist: true,
        }
    }
}

/// A reference and the column of the write that holds it.
#[derive(Debug, Clone)]
struct ColumnReference {
    reference: ProjectScopedReference,
    column: &'static str,
}

/// The ids of each column the rows of a write hold, by project: what every one of its rows in
/// that project holds (Node's `HeldRelationIds`). Projects come in the order the rows name them.
type HeldIds = Vec<(String, HashMap<&'static str, HashSet<String>>)>;

/// The tables of Node's `SHARED_ROW_COLUMNS`: a row of no project whose column is set is anyone's
/// to name, such as a global probe.
const SHARED_ROW_COLUMNS: [(&str, &str); 3] = [
    ("Probe", "isGlobalProbe"),
    ("AIAgent", "isGlobalAIAgent"),
    ("LlmProvider", "isGlobalLlm"),
];

/// How many people one read of the project's team members asks about.
const MEMBERSHIP_LOOKUP_BATCH_SIZE: usize = 50;

/// JavaScript's `trim()`.
fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// Node's `normalizeId`: an id as it is compared.
fn normalize_id(id: &str) -> String {
    js_trim(id).to_lowercase()
}

/// `ObjectID.isValidUUID`.
fn is_valid_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// Whether a value is an `ObjectID` as the wire sends one.
fn is_object_id(map: &Map<String, Value>) -> bool {
    map.get("_type").and_then(Value::as_str) == Some("ObjectID")
}

/// Whether JavaScript reads a value as true.
pub(crate) fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// JavaScript's `String(value)` of a value as Node holds it: an `ObjectID` is its id.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Object(map) if is_object_id(map) => {
            map.get("value").map(js_string).unwrap_or_default()
        }
        Value::Object(_) => "[object Object]".to_string(),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                if item.is_null() {
                    String::new()
                } else {
                    js_string(item)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        other => other.to_string(),
    }
}

/// A row's column as text, empty when it holds nothing (Node's `readRowColumn(...)?.toString()`).
fn column_text(row: &PgRow, column: &str) -> String {
    row.get(column)
        .filter(|value| !value.is_null())
        .map(js_string)
        .unwrap_or_default()
}

/// Node's `resolveReferenceId`: the id a relation's value names - the value itself when it is
/// an id, else its `_id`, else its `id`.
pub fn resolve_reference_id(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Object(map) if is_object_id(map) => Some(js_string(value)),
        Value::Object(map) => ["_id", "id"]
            .into_iter()
            .filter_map(|key| map.get(key))
            .find(|id| is_truthy(id))
            .map(js_string),
        _ => None,
    }
}

/// Node's `resolveReferenceIds`: the ids a list, or a single relation, names.
pub fn resolve_reference_ids(value: &Value) -> Vec<String> {
    let entries: Vec<&Value> = match value {
        Value::Null => Vec::new(),
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    entries
        .into_iter()
        .filter_map(resolve_reference_id)
        .filter(|id| !js_trim(id).is_empty())
        .collect()
}

/// Node's `describeReferences`: each refused record once, as `Model "id"` with the id as sent.
pub fn describe_references<'a>(
    references: impl IntoIterator<Item = &'a ProjectScopedReference>,
) -> Vec<String> {
    let mut seen = HashSet::new();
    references
        .into_iter()
        .map(|reference| (reference, js_trim(&reference.id)))
        .filter(|(reference, id)| {
            !id.is_empty()
                && seen.insert(format!("{}\u{0}{}", reference.model_name, normalize_id(id)))
        })
        .map(|(reference, id)| format!("{} \"{id}\"", reference.model_name))
        .collect()
}

/// What every [`refusal_message`] says of its records.
const NOT_IN_THIS_PROJECT: &str = "references records that are not in this project";

/// Whether `message` is a [`refusal_message`] (Node's `ProjectScopedReferenceException`). It names
/// each record by its id, which says nothing to somebody who picked the record from a list.
pub fn is_reference_refusal(message: &str) -> bool {
    message.starts_with("This ") && message.contains(NOT_IN_THIS_PROJECT)
}

/// Node's `getReferenceRefusalMessage`, word for word.
pub fn refusal_message(subject: Option<&str>, described: &[String]) -> String {
    let subject = subject
        .filter(|subject| !subject.is_empty())
        .unwrap_or("request");
    format!(
        "This {subject} {NOT_IN_THIS_PROJECT}: {}. Please pick values from this project and try again.",
        described.join(", ")
    )
}

/// The records a [`refusal_message`] names: the id of each, and what the refusal calls it,
/// `Monitor "id"`.
fn records_named_in(refusal: &str) -> Vec<(String, String)> {
    let Some((_, named)) = refusal.split_once(NOT_IN_THIS_PROJECT) else {
        return Vec::new();
    };
    let mut parts = named.split('"');
    let mut records = Vec::new();
    while let (Some(model), Some(id)) = (parts.next(), parts.next()) {
        let model = model.trim_start_matches([':', ',', ' ']).trim_end();
        records.push((normalize_id(id), format!("{model} \"{id}\"")));
    }
    records
}

/// The records that the checks of one write - of the parent it goes under, of what its caller
/// may read, of its project - refuse as ones that are not in the project. They are told at once:
/// whoever corrects the write hears of all of them, and one they may not see reads like one that
/// is not there, whichever check it is that refuses it.
#[derive(Debug, Default)]
pub(crate) struct RefusedRecords {
    /// What each check said, a [`refusal_message`].
    refusals: Vec<String>,
}

impl RefusedRecords {
    /// What a check came to, or none when it refused records, which are kept to be told. Once
    /// there are some, whatever else speaks against the write is told when they are corrected.
    pub(crate) fn kept<T>(&mut self, check: Result<T, DbError>) -> Result<Option<T>, DbError> {
        match check {
            Ok(answer) => Ok(Some(answer)),
            Err(DbError::BadData(refusal)) if is_reference_refusal(&refusal) => {
                self.refusals.push(refusal);
                Ok(None)
            }
            Err(other) if !self.refusals.is_empty() && other.http_status() < 500 => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The refusal of a write of `data` to `table` that names them all, each as the first check
    /// that refused it does: as that check put them, or, when several refused some, in the order
    /// of the table's columns.
    pub(crate) fn told(&self, table: &PgTableDescriptor, data: &Map<String, Value>) -> DbError {
        let mut records: Vec<(String, String)> = Vec::new();
        let mut known = HashSet::new();
        let mut checks = 0;
        for refusal in &self.refusals {
            let others: Vec<(String, String)> = records_named_in(refusal)
                .into_iter()
                .filter(|(id, _)| !known.contains(id))
                .collect();
            checks += usize::from(!others.is_empty());
            known.extend(others.iter().map(|(id, _)| id.clone()));
            records.extend(others);
        }
        if checks > 1 {
            let written = ReferenceCheck::of(table)
                .map(|check| check.written_references(&HashSet::new(), data))
                .unwrap_or_default();
            let mut places = HashMap::new();
            for (place, named) in written.iter().enumerate() {
                let id = normalize_id(&named.reference.id);
                places.entry(id).or_insert(place);
            }
            records.sort_by_key(|(id, _)| places.get(id).copied());
        }
        let described: Vec<String> = records.into_iter().map(|(_, words)| words).collect();
        DbError::BadData(refusal_message(
            Some(&table.record_in_sentence()),
            &described,
        ))
    }
}

/// Node's `validateReferencesBelongToProject`: refuses `references` when any is not usable in
/// the project `project_id`, in Node's words, naming each.
pub async fn validate_references_belong_to_project(
    service: &PgService,
    project_id: Option<&str>,
    references: &[ProjectScopedReference],
    subject: Option<&str>,
) -> Result<(), DbError> {
    let unavailable = unavailable_references(service, project_id, references, subject).await?;
    if unavailable.is_empty() {
        return Ok(());
    }
    Err(DbError::BadData(refusal_message(
        subject,
        &describe_references(&unavailable),
    )))
}

/// Node's `getUnavailableReferences`: the references the project `project_id` may not use - an
/// id that is not one, a record of another project or of none (one that may dangle only when
/// another project has it), a person who is not a member. None with no project.
pub async fn unavailable_references(
    service: &PgService,
    project_id: Option<&str>,
    references: &[ProjectScopedReference],
    subject: Option<&str>,
) -> Result<Vec<ProjectScopedReference>, DbError> {
    let unavailable = unavailable_ids(service, project_id, references.iter(), subject).await?;
    Ok(references
        .iter()
        .filter(|reference| is_unavailable(&unavailable, reference))
        .cloned()
        .collect())
}

/// The ids, by target table, the project `project_id` may not use among `references`.
async fn unavailable_ids<'a>(
    service: &PgService,
    project_id: Option<&str>,
    references: impl Iterator<Item = &'a ProjectScopedReference>,
    subject: Option<&str>,
) -> Result<HashMap<&'static str, HashSet<String>>, DbError> {
    let mut unavailable = HashMap::new();
    let Some(project_id) = project_id else {
        return Ok(unavailable);
    };
    // Each target's ids, each once with whether any reference to it needs it to exist.
    let mut by_target: Vec<(&'static PgTableDescriptor, BTreeMap<String, bool>)> = Vec::new();
    for reference in references.filter(|reference| !js_trim(&reference.id).is_empty()) {
        let target = find_table(reference.target).ok_or_else(|| {
            DbError::Failed(format!(
                "Unable to check the {} this {} references because its lookup service is not loaded. Please contact support.",
                reference.model_name,
                subject.filter(|subject| !subject.is_empty()).unwrap_or("request")
            ))
        })?;
        let index = match by_target
            .iter()
            .position(|(known, _)| known.table_name == target.table_name)
        {
            Some(index) => index,
            None => {
                by_target.push((target, BTreeMap::new()));
                by_target.len() - 1
            }
        };
        let requested = &mut by_target[index].1;
        let must_exist = requested.entry(normalize_id(&reference.id)).or_default();
        *must_exist |= reference.must_exist;
    }
    for (target, requested) in by_target {
        let ids = unavailable_ids_of(service, target, project_id, &requested).await?;
        unavailable.insert(target.table_name, ids);
    }
    Ok(unavailable)
}

/// Whether `reference` is among the `unavailable` ids.
fn is_unavailable(
    unavailable: &HashMap<&'static str, HashSet<String>>,
    reference: &ProjectScopedReference,
) -> bool {
    let id = js_trim(&reference.id);
    !id.is_empty()
        && unavailable
            .get(reference.target)
            .is_some_and(|ids| ids.contains(&normalize_id(id)))
}

/// Node's `getUnavailableIds`: the ids of `requested` the project may not use in `target`.
async fn unavailable_ids_of(
    service: &PgService,
    target: &'static PgTableDescriptor,
    project_id: &str,
    requested: &BTreeMap<String, bool>,
) -> Result<HashSet<String>, DbError> {
    let (lookup, invalid): (Vec<&String>, Vec<&String>) =
        requested.keys().partition(|id| is_valid_uuid(id));
    let mut unavailable: HashSet<String> = invalid.into_iter().cloned().collect();
    let must_exist = |id: &String| requested.get(id).copied().unwrap_or_default();
    if lookup.is_empty() {
        return Ok(unavailable);
    }
    if target.table_name == "User" {
        let members = find_project_member_ids(service, project_id, &lookup).await?;
        unavailable.extend(
            lookup
                .into_iter()
                .filter(|id| !members.contains(*id))
                .cloned(),
        );
        return Ok(unavailable);
    }
    let Some(tenant_column) = target.tenant_column else {
        let existing = find_existing_ids(service, target, &lookup).await?;
        unavailable.extend(
            lookup
                .into_iter()
                .filter(|id| !existing.contains(*id) && must_exist(id))
                .cloned(),
        );
        return Ok(unavailable);
    };
    let in_project =
        find_ids_in_project(service, target, tenant_column, project_id, &lookup).await?;
    let not_owned: Vec<&String> = lookup
        .into_iter()
        .filter(|id| !in_project.contains(*id))
        .collect();
    let shared = find_shared_ids(service, target, &not_owned).await?;
    let not_in_project: Vec<&String> = not_owned
        .into_iter()
        .filter(|id| !shared.contains(*id))
        .collect();
    let may_dangle: Vec<&String> = not_in_project
        .iter()
        .copied()
        .filter(|id| !must_exist(id))
        .collect();
    let existing_elsewhere = find_existing_ids(service, target, &may_dangle).await?;
    unavailable.extend(
        not_in_project
            .into_iter()
            .filter(|id| must_exist(id) || existing_elsewhere.contains(*id))
            .cloned(),
    );
    Ok(unavailable)
}

/// The props of the check's own reads: OneUptime's, with no table's hooks, as Node's lookup
/// services are plain `DatabaseService`s.
fn lookup_props() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

/// `QueryHelper.any(ids)`.
fn any_of(ids: &[&String]) -> Value {
    json!({ "_type": "Includes", "value": ids })
}

/// The rows of `table` `query` names, up to `limit`, with `columns`.
async fn read_rows(
    service: &PgService,
    table: &'static PgTableDescriptor,
    query: Map<String, Value>,
    columns: &[&str],
    limit: usize,
) -> Result<Vec<PgRow>, DbError> {
    let select: Map<String, Value> = columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect();
    let limit = u32::try_from(limit).unwrap_or(u32::MAX);
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            limit,
            &lookup_props(),
            false,
        )
        .await?;
    Ok(found.rows)
}

/// Node's `findIdsInProject`: which of `ids` are records of `target` in the project.
async fn find_ids_in_project(
    service: &PgService,
    target: &'static PgTableDescriptor,
    tenant_column: &'static str,
    project_id: &str,
    ids: &[&String],
) -> Result<HashSet<String>, DbError> {
    let mut query = Map::new();
    query.insert("_id".to_string(), any_of(ids));
    query.insert(
        tenant_column.to_string(),
        Value::String(project_id.to_string()),
    );
    let rows = read_rows(service, target, query, &["_id", tenant_column], ids.len()).await?;
    let project_id = normalize_id(project_id);
    Ok(rows
        .iter()
        .filter(|row| normalize_id(&column_text(row, tenant_column)) == project_id)
        .map(|row| normalize_id(&column_text(row, "_id")))
        .collect())
}

/// Node's `findSharedIds`: which of `ids` are rows of `target` anyone may name - of no project,
/// with its shared column set.
async fn find_shared_ids(
    service: &PgService,
    target: &'static PgTableDescriptor,
    ids: &[&String],
) -> Result<HashSet<String>, DbError> {
    let shared_column = SHARED_ROW_COLUMNS
        .iter()
        .find(|(table, _)| *table == target.table_name)
        .map(|(_, column)| *column);
    let Some(shared_column) = shared_column.filter(|_| !ids.is_empty()) else {
        return Ok(HashSet::new());
    };
    let mut query = Map::new();
    query.insert("_id".to_string(), any_of(ids));
    query.insert(shared_column.to_string(), Value::Bool(true));
    let in_no_project = json!({ "_type": "IsNull" });
    query.extend(
        target
            .tenant_column
            .map(|column| (column.to_string(), in_no_project)),
    );
    let rows = read_rows(service, target, query, &["_id"], ids.len()).await?;
    Ok(rows
        .iter()
        .map(|row| normalize_id(&column_text(row, "_id")))
        .collect())
}

/// Node's `findExistingIds`: which of `ids` are records of `target` at all.
async fn find_existing_ids(
    service: &PgService,
    target: &'static PgTableDescriptor,
    ids: &[&String],
) -> Result<HashSet<String>, DbError> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let mut query = Map::new();
    query.insert("_id".to_string(), any_of(ids));
    let rows = read_rows(service, target, query, &["_id"], ids.len()).await?;
    Ok(rows
        .iter()
        .map(|row| normalize_id(&column_text(row, "_id")))
        .collect())
}

/// Node's `findProjectMemberIds`: which of `user_ids` are on a team of the project, an
/// invitation not yet accepted included. Asked in batches; a batch whose memberships fill a
/// read is asked again person by person.
async fn find_project_member_ids(
    service: &PgService,
    project_id: &str,
    user_ids: &[&String],
) -> Result<HashSet<String>, DbError> {
    let missing = DbError::Database("TeamMember is not a table OneUptime has.".to_string());
    let team_members = find_table("TeamMember").ok_or(missing)?;
    let project = normalize_id(project_id);
    let mut found = HashSet::new();
    for batch in user_ids.chunks(MEMBERSHIP_LOOKUP_BATCH_SIZE) {
        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        query.insert("userId".to_string(), any_of(batch));
        let limit = LIMIT_PER_PROJECT as usize;
        let memberships = read_rows(
            service,
            team_members,
            query,
            &["userId", "projectId"],
            limit,
        )
        .await?;
        found.extend(
            memberships
                .iter()
                .filter(|membership| normalize_id(&column_text(membership, "projectId")) == project)
                .map(|membership| normalize_id(&column_text(membership, "userId")))
                .filter(|user_id| !user_id.is_empty()),
        );
        if memberships.len() < limit {
            continue;
        }
        let unfound: Vec<&&String> = batch
            .iter()
            .filter(|user_id| !found.contains(&normalize_id(user_id)))
            .collect();
        for user_id in unfound {
            let mut query = Map::new();
            query.insert(
                "projectId".to_string(),
                Value::String(project_id.to_string()),
            );
            query.insert("userId".to_string(), Value::String((*user_id).clone()));
            let counted = service
                .count_by(team_members, query, None, &lookup_props(), false)
                .await?;
            found.extend((counted.count > 0).then(|| normalize_id(user_id)));
        }
    }
    Ok(found)
}

/// The check of a table: the table, as Node's service checks it, and its tenant column.
#[derive(Debug, Clone, Copy)]
struct ReferenceCheck {
    table: &'static ProjectReferenceTable,
    tenant_column: &'static str,
}

impl ReferenceCheck {
    /// The check of `table`, when its Node service extends `ProjectReferencesService`.
    fn of(table: &PgTableDescriptor) -> Option<Self> {
        project_reference_table(table.table_name)
            .zip(table.tenant_column)
            .map(|(table, tenant_column)| Self {
                table,
                tenant_column,
            })
    }

    /// Node's `isCheckedWrite`: every write, unless the service leaves OneUptime's own writes,
    /// made as root in no project, unchecked.
    fn checks(&self, props: &InteractionProps) -> bool {
        let in_no_project = props.tenant_id.as_deref().is_none_or(str::is_empty);
        self.table.checks_server_writes || !(props.is_root && in_no_project)
    }

    /// The columns the check leaves to the table's hooks on `write`: those they say they check,
    /// of those Node's service may check itself.
    fn checked_by_hooks(
        &self,
        hooks: Option<&dyn ModelHooks>,
        write: ProjectReferenceWrite<'_>,
    ) -> HashSet<&'static str> {
        let (relations, lists) = hooks
            .map(|hooks| {
                (
                    hooks.relations_checked_by_service(write),
                    hooks.lists_checked_by_service(write),
                )
            })
            .unwrap_or_default();
        self.table
            .columns
            .iter()
            .filter(|column| self.table.checked_by_service.contains(&column.column))
            .filter(|column| {
                if column.is_list {
                    lists.contains(&column.column)
                } else {
                    relations.contains(&column.column)
                }
            })
            .map(|column| column.column)
            .collect()
    }

    /// Node's `getWrittenReferences`: the records `data` names in the columns the check reads.
    fn written_references(
        &self,
        checked_by_hooks: &HashSet<&'static str>,
        data: &Map<String, Value>,
    ) -> Vec<ColumnReference> {
        let mut references = Vec::new();
        let columns = self
            .table
            .columns
            .iter()
            .filter(|column| !checked_by_hooks.contains(column.column));
        for column in columns {
            let mut seen = HashSet::new();
            let ids = resolve_payload_ids(data, column)
                .into_iter()
                .map(|id| js_trim(&id).to_string())
                .filter(|id| !id.is_empty() && seen.insert(normalize_id(id)));
            references.extend(ids.map(|id| ColumnReference {
                reference: ProjectScopedReference::new(column.model_name, id, column.target),
                column: column.column,
            }));
        }
        let json_columns = self.table.json_columns.iter().filter_map(|column| {
            json_reference_reader(self.table.table, column).map(|read| (*column, read))
        });
        for (column, read) in json_columns {
            let value = data.get(column).filter(|value| !value.is_null());
            references.extend(
                value
                    .into_iter()
                    .flat_map(read)
                    .map(|reference| ColumnReference { reference, column }),
            );
        }
        references
    }
}

/// The ids `data` names in `column`: in the list or relation, and in its ID column.
fn resolve_payload_ids(data: &Map<String, Value>, column: &ReferenceColumn) -> Vec<String> {
    let mut ids = data
        .get(column.column)
        .map(resolve_reference_ids)
        .unwrap_or_default();
    ids.extend(
        column
            .id_column
            .and_then(|id_column| data.get(id_column))
            .and_then(resolve_reference_id),
    );
    ids
}

/// Node's `ProjectReferenceCheck.getRecordProjectId`: the project a created record names, by its
/// tenant column or the relation over it.
fn record_project_id(
    table: &PgTableDescriptor,
    tenant_column: &str,
    data: &Map<String, Value>,
) -> Option<String> {
    data.get(tenant_column)
        .and_then(resolve_reference_id)
        .or_else(|| {
            table
                .relations()
                .iter()
                .find(|relation| {
                    relation.relation_type == "many-to-one"
                        && relation.join_column == Some(tenant_column)
                        && relation.property_name != tenant_column
                })
                .and_then(|relation| data.get(relation.property_name))
                .and_then(resolve_reference_id)
        })
}

/// Node's `ProjectReferencesService.onBeforeCreate`, for a table whose service extends it: the
/// table's own checks before the references (`check_create_before_references`), then, for a
/// write the service checks, every record the create names held to the record's project.
pub(crate) async fn check_create(
    ctx: HookContext<'_>,
    hooks: Option<&dyn ModelHooks>,
    create_by: &mut CreateBy,
) -> Result<(), DbError> {
    if let Some(hooks) = hooks.filter(|_| checks_references(ctx.table)) {
        hooks.check_create_before_references(ctx, create_by).await?;
    }
    check_references_of_create(ctx, hooks, create_by).await
}

/// That every record a create names is one its project may use.
pub(crate) async fn check_references_of_create(
    ctx: HookContext<'_>,
    hooks: Option<&dyn ModelHooks>,
    create_by: &CreateBy,
) -> Result<(), DbError> {
    let props = &create_by.props;
    let Some(check) = ReferenceCheck::of(ctx.table).filter(|check| check.checks(props)) else {
        return Ok(());
    };
    let write = ProjectReferenceWrite {
        kind: ReferenceWriteKind::Create,
        props,
    };
    let checked_by_hooks = check.checked_by_hooks(hooks, write);
    let references = check.written_references(&checked_by_hooks, &create_by.data);
    let project_id = props
        .tenant_id
        .clone()
        .filter(|tenant_id| !tenant_id.is_empty())
        .or_else(|| record_project_id(ctx.table, check.tenant_column, &create_by.data));
    let references: Vec<ProjectScopedReference> = references
        .into_iter()
        .map(|reference| reference.reference)
        .collect();
    validate_references_belong_to_project(
        ctx.service,
        project_id.as_deref(),
        &references,
        Some(&ctx.table.record_in_sentence()),
    )
    .await
}

/// Node's `ProjectReferencesService.onBeforeUpdate`, for a table whose service extends it: the
/// table's own checks before the references (`check_update_before_references`), then, for a
/// write the service checks, every record the update names held to the project of each row it
/// writes - one a row holds already may stay. The update is held to the rows the check read.
pub(crate) async fn check_update(
    ctx: HookContext<'_>,
    hooks: Option<&dyn ModelHooks>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    if let Some(hooks) = hooks.filter(|_| checks_references(ctx.table)) {
        hooks.check_update_before_references(ctx, update_by).await?;
    }
    check_references_of_update(ctx, hooks, update_by).await
}

/// That every record an update names, but for one that the rows it writes name already, is one
/// their project may use. The update is held to the rows read.
pub(crate) async fn check_references_of_update(
    ctx: HookContext<'_>,
    hooks: Option<&dyn ModelHooks>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let props = &update_by.props;
    let Some(check) = ReferenceCheck::of(ctx.table).filter(|check| check.checks(props)) else {
        return Ok(());
    };
    let write = ProjectReferenceWrite {
        kind: ReferenceWriteKind::Update,
        props: &update_by.props,
    };
    let checked_by_hooks = check.checked_by_hooks(hooks, write);
    let references = check.written_references(&checked_by_hooks, &update_by.data);
    if references.is_empty() {
        return Ok(());
    }
    let subject = ctx.table.record_in_sentence();
    let Some(project_id) = project_write_is_held_to(&update_by.props) else {
        let held = read_held_ids(ctx, check, update_by, &references).await?;
        for (project_id, held) in &held {
            let not_held: Vec<ProjectScopedReference> = references
                .iter()
                .filter(|reference| !is_held(held, reference))
                .map(|reference| reference.reference.clone())
                .collect();
            validate_references_belong_to_project(
                ctx.service,
                Some(project_id),
                &not_held,
                Some(&subject),
            )
            .await?;
        }
        return Ok(());
    };
    let unavailable = unavailable_ids(
        ctx.service,
        Some(&project_id),
        references.iter().map(|reference| &reference.reference),
        Some(&subject),
    )
    .await?;
    let unavailable: Vec<ColumnReference> = references
        .into_iter()
        .filter(|reference| is_unavailable(&unavailable, &reference.reference))
        .collect();
    if unavailable.is_empty() {
        return Ok(());
    }
    let held = read_held_ids(ctx, check, update_by, &unavailable).await?;
    let project = normalize_id(&project_id);
    let no_ids = HashMap::new();
    let held = held
        .iter()
        .find(|(held_project, _)| *held_project == project)
        .map_or(&no_ids, |(_, held)| held);
    let refused: Vec<ProjectScopedReference> = unavailable
        .into_iter()
        .filter(|reference| !is_held(held, reference))
        .map(|reference| reference.reference)
        .collect();
    if refused.is_empty() {
        return Ok(());
    }
    Err(DbError::BadData(refusal_message(
        Some(&subject),
        &describe_references(&refused),
    )))
}

/// Node's `DatabaseService.getProjectWriteIsHeldTo`: the project a caller who writes only their
/// project's rows writes in; none for OneUptime, a master admin and a request across projects.
fn project_write_is_held_to(props: &InteractionProps) -> Option<String> {
    props
        .tenant_id
        .clone()
        .filter(|tenant_id| !tenant_id.is_empty())
        .filter(|_| !props.is_multi_tenant_request && !props.is_root && !props.is_master_admin)
}

/// Whether the rows of a write hold the record `reference` names in its column already.
fn is_held(held: &HashMap<&'static str, HashSet<String>>, reference: &ColumnReference) -> bool {
    held.get(reference.column)
        .is_some_and(|ids| ids.contains(&normalize_id(&reference.reference.id)))
}

/// Node's `ProjectReferenceCheck.readHeldIds`: for each project the rows `update_by` writes are
/// in, the ids every one of them holds in each column of `references`. A relation's id is read from
/// its own column, which may name a record that is deleted since. The update is held to the rows
/// read.
async fn read_held_ids(
    ctx: HookContext<'_>,
    check: ReferenceCheck,
    update_by: &mut UpdateBy,
    references: &[ColumnReference],
) -> Result<HeldIds, DbError> {
    let mut columns: Vec<&'static str> = Vec::new();
    for reference in references {
        if !columns.contains(&reference.column) {
            columns.push(reference.column);
        }
    }
    let readers: HashMap<&'static str, fn(&Value) -> Vec<ProjectScopedReference>> = columns
        .iter()
        .filter(|column| check.table.json_columns.contains(column))
        .filter_map(|column| {
            json_reference_reader(check.table.table, column).map(|read| (*column, read))
        })
        .collect();
    let id_columns: HashMap<&'static str, &'static str> = (check.table.columns.iter())
        .filter_map(|column| Some((column.column, column.id_column?)))
        .collect();
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert(check.tenant_column.to_string(), Value::Bool(true));
    for column in &columns {
        let (name, selected) = match id_columns.get(column) {
            Some(id_column) => (*id_column, Value::Bool(true)),
            None if readers.contains_key(column) => (*column, Value::Bool(true)),
            None => (*column, json!({ "_id": true })),
        };
        select.insert(name.to_string(), selected);
    }
    let rows = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let mut held: HeldIds = Vec::new();
    for column in columns {
        let read_from = id_columns.get(column).copied().unwrap_or(column);
        let read = |row: &PgRow| -> HashSet<String> {
            let value = row.get(read_from).unwrap_or(&Value::Null);
            match readers.get(column) {
                Some(read) => read(value)
                    .iter()
                    .map(|reference| normalize_id(&reference.id))
                    .collect(),
                None => resolve_reference_ids(value)
                    .iter()
                    .map(|id| normalize_id(id))
                    .collect(),
            }
        };
        let rows_in_projects = rows
            .iter()
            .map(|row| (normalize_id(&column_text(row, check.tenant_column)), row))
            .filter(|(project, _)| !project.is_empty());
        for (project, row) in rows_in_projects {
            let held_by_row = read(row);
            let index = match held
                .iter()
                .position(|(held_project, _)| *held_project == project)
            {
                Some(index) => index,
                None => {
                    held.push((project, HashMap::new()));
                    held.len() - 1
                }
            };
            let in_project = &mut held[index].1;
            match in_project.get_mut(column) {
                Some(so_far) => so_far.retain(|id| held_by_row.contains(id)),
                None => {
                    in_project.insert(column, held_by_row);
                }
            }
        }
    }
    Ok(held)
}

/// Whether a table's Node service checks the records its writes name.
pub(crate) fn checks_references(table: &PgTableDescriptor) -> bool {
    ReferenceCheck::of(table).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::props::{PlanType, UserPermission, UserTenantAccessPermission};
    use crate::service::{InMemoryPgExecutor, PgServiceConfig};
    use async_trait::async_trait;
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn data(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn the_tables_are_found_by_name() {
        let tables = project_reference_tables();
        assert_eq!(tables.len(), 464);
        assert!(tables.windows(2).all(|pair| pair[0].table < pair[1].table));
        assert!(tables
            .iter()
            .all(|table| project_reference_table(table.table) == Some(table)));
        assert_eq!(project_reference_table("NoSuchTable"), None);
    }

    /// Each column the check reads is a list or a relation of its table, to a table OneUptime
    /// has, as Node's `ProjectReferenceCheck.getReferenceColumns` reads the model.
    #[test]
    fn each_column_is_a_relation_of_its_table() -> TestResult {
        for checked in project_reference_tables() {
            let table = find_table(checked.table).ok_or(checked.table)?;
            assert!(table.tenant_column.is_some(), "{}", checked.table);
            for column in checked.columns {
                let relation = table
                    .relations()
                    .iter()
                    .find(|relation| relation.property_name == column.column)
                    .ok_or(column.column)?;
                assert_eq!(
                    column.is_list,
                    relation.relation_type == "many-to-many",
                    "{}.{}",
                    checked.table,
                    column.column
                );
                let id_column = relation.join_column.filter(|_| !column.is_list);
                assert_eq!(
                    column.id_column, id_column,
                    "{}.{}",
                    checked.table, column.column
                );
                assert_eq!(column.target, relation.target_table);
                assert!(find_table(column.target).is_some(), "{}", column.target);
                assert!(!column.model_name.is_empty());
            }
            for name in checked.checked_by_service {
                assert!(
                    checked.columns.iter().any(|column| column.column == *name),
                    "{}.{name}",
                    checked.table
                );
            }
            for name in checked.json_columns {
                assert!(json_reference_reader(checked.table, name).is_some());
                assert!(table.columns().iter().any(|column| column.name == *name));
            }
        }
        Ok(())
    }

    #[test]
    fn ids_are_read_as_node_reads_them() {
        let id = |value: Value| resolve_reference_id(&value);
        assert_eq!(id(json!("a")), Some("a".to_string()));
        assert_eq!(id(json!("")), None);
        assert_eq!(
            id(json!({"_type": "ObjectID", "value": "a"})),
            Some("a".to_string())
        );
        assert_eq!(id(json!({"_type": "ObjectID"})), Some(String::new()));
        assert_eq!(id(json!({"_id": "a", "id": "b"})), Some("a".to_string()));
        assert_eq!(id(json!({"_id": "", "id": "b"})), Some("b".to_string()));
        assert_eq!(
            id(json!({"_id": {"_type": "ObjectID", "value": "a"}})),
            Some("a".to_string())
        );
        assert_eq!(id(json!({"id": 7})), Some("7".to_string()));
        assert_eq!(id(json!({"id": [1, null, "b"]})), Some("1,,b".to_string()));
        assert_eq!(
            id(json!({"id": {"name": "x"}})),
            Some("[object Object]".to_string())
        );
        assert_eq!(id(json!({"id": true})), Some("true".to_string()));
        assert_eq!(id(json!({"_id": 0, "id": false})), None);
        assert_eq!(id(json!({"_id": null, "id": "b"})), Some("b".to_string()));
        assert_eq!(id(json!({"name": "x"})), None);
        assert_eq!(id(json!(7)), None);

        let ids = |value: Value| resolve_reference_ids(&value);
        assert!(ids(Value::Null).is_empty());
        assert_eq!(ids(json!("a")), vec!["a"]);
        assert_eq!(
            ids(json!(["a", {"_id": "b"}, " ", null, {"id": 0.0}, " c "])),
            vec!["a", "b", " c "]
        );
    }

    #[test]
    fn a_refusal_names_each_record_once_as_sent() {
        let reference = |model: &str, id: &str| ProjectScopedReference::new(model, id, "Label");
        let references = [
            reference("Labels", " A1 "),
            reference("Labels", "a1"),
            reference("Monitors", "a1"),
            reference("Labels", "  "),
            reference("Labels", "\u{feff}b2\u{85}"),
        ];
        assert_eq!(
            describe_references(&references),
            vec![
                "Labels \"A1\"".to_string(),
                "Monitors \"a1\"".to_string(),
                "Labels \"b2\u{85}\"".to_string(),
            ]
        );
        let described = ["Labels \"a1\"".to_string(), "Team \"b2\"".to_string()];
        assert_eq!(
            refusal_message(Some("incident"), &described),
            "This incident references records that are not in this project: Labels \"a1\", Team \"b2\". Please pick values from this project and try again."
        );
        for subject in [None, Some("")] {
            assert_eq!(
                refusal_message(subject, &described[..1]),
                "This request references records that are not in this project: Labels \"a1\". Please pick values from this project and try again."
            );
        }
    }

    #[test]
    fn a_write_is_refused_for_every_record_that_a_check_refuses() -> TestResult {
        let resources = find_table("StatusPageResource").ok_or("StatusPageResource")?;
        let data = json!({"statusPageId": "P1", "monitorId": "m1", "statusPageGroupId": "g1"});
        let data = data.as_object().ok_or("no object")?;
        let refusal = |records: &[(&str, &str)]| {
            let described: Vec<String> = records
                .iter()
                .map(|(model, id)| format!("{model} \"{id}\""))
                .collect();
            DbError::BadData(refusal_message(Some("status page resource"), &described))
        };
        let told = |checks: &[&[(&str, &str)]]| {
            let mut refused = RefusedRecords::default();
            for records in checks {
                assert_eq!(refused.kept::<()>(Err(refusal(records))), Ok(None));
            }
            refused.told(resources, data)
        };
        let page = ("Status Page", "P1");
        let monitor = ("Monitor", "m1");
        let group = ("Status Page Group", "g1");
        // What one check says of them stays as it is.
        assert_eq!(told(&[&[group, page]]), refusal(&[group, page]));
        assert_eq!(told(&[&[page], &[("Status Page", "p1")]]), refusal(&[page]));
        // What several say is told in the order of the columns. A page that its caller may not
        // see, which the project's check does not refuse, reads like one that is not there.
        let every_one = refusal(&[page, monitor, group]);
        let is_hidden = [group, monitor];
        let is_missing = [("Status Page", "p1"), monitor, group];
        assert_eq!(told(&[&[page], &is_hidden]), every_one);
        assert_eq!(told(&[&[page], &is_missing]), every_one);
        Ok(())
    }

    #[test]
    fn what_else_speaks_against_a_write_waits_for_its_records() {
        let other = || Err::<(), _>(DbError::NotAuthorized("You may not.".to_string()));
        let failure = || Err::<(), _>(DbError::Database("It is gone.".to_string()));
        let mut refused = RefusedRecords::default();
        assert_eq!(refused.kept(Ok(7)), Ok(Some(7)));
        assert!(matches!(
            refused.kept(other()),
            Err(DbError::NotAuthorized(_))
        ));
        assert!(matches!(refused.kept(failure()), Err(DbError::Database(_))));

        let incident = refusal_message(Some("incident feed"), &["Incident \"i1\"".to_string()]);
        assert_eq!(
            refused.kept::<()>(Err(DbError::BadData(incident))),
            Ok(None)
        );
        assert_eq!(refused.kept(other()), Ok(None));
        assert!(matches!(refused.kept(failure()), Err(DbError::Database(_))));
    }

    #[test]
    fn an_id_is_a_uuid_in_either_case() {
        assert!(is_valid_uuid("8A8A8A8A-8a8a-4a8a-8a8a-8a8a8a8a8a8a"));
        assert!(!is_valid_uuid("8a8a8a8a-8a8a-4a8a-8a8a-8a8a8a8a8a8"));
        assert!(!is_valid_uuid("8a8a8a8a_8a8a-4a8a-8a8a-8a8a8a8a8a8a"));
        assert!(!is_valid_uuid("8a8a8a8a-8a8a-4a8a-8a8a-8a8a8a8a8a8g"));
        assert_eq!(normalize_id(" \u{feff}AbC\t"), "abc");
    }

    #[test]
    fn a_write_is_checked_unless_the_service_leaves_oneuptimes_own_unchecked() -> TestResult {
        let check = |table: &str| find_table(table).and_then(ReferenceCheck::of);
        let checked = check("Incident").ok_or("Incident")?;
        let unchecked = check("IncidentFeed").ok_or("IncidentFeed")?;
        let server = InteractionProps::root();
        let mut server_in_project = InteractionProps::root();
        server_in_project.tenant_id = Some("p".to_string());
        let mut server_in_empty = InteractionProps::root();
        server_in_empty.tenant_id = Some(String::new());
        let user = InteractionProps::for_user("u", Some("p"));
        assert!(checked.checks(&server));
        assert!(!unchecked.checks(&server));
        assert!(!unchecked.checks(&server_in_empty));
        assert!(unchecked.checks(&server_in_project));
        assert!(unchecked.checks(&user));
        assert!(find_table("User").and_then(ReferenceCheck::of).is_none());
        assert!(!checks_references(find_table("User").ok_or("User")?));
        assert!(checks_references(find_table("Incident").ok_or("Incident")?));
        Ok(())
    }

    #[test]
    fn an_update_is_held_to_the_callers_project_unless_they_write_across_projects() {
        let mut props = InteractionProps::for_user("u", Some("p"));
        assert_eq!(project_write_is_held_to(&props), Some("p".to_string()));
        props.is_multi_tenant_request = true;
        assert_eq!(project_write_is_held_to(&props), None);
        props.is_multi_tenant_request = false;
        props.is_master_admin = true;
        assert_eq!(project_write_is_held_to(&props), None);
        props.is_master_admin = false;
        props.is_root = true;
        assert_eq!(project_write_is_held_to(&props), None);
        props.is_root = false;
        props.tenant_id = Some(String::new());
        assert_eq!(project_write_is_held_to(&props), None);
    }

    #[test]
    fn a_created_record_names_its_project_by_its_column_or_the_relation() -> TestResult {
        let incident = find_table("Incident").ok_or("Incident")?;
        let project = |value: Value| record_project_id(incident, "projectId", &data(value));
        assert_eq!(project(json!({"projectId": "p"})), Some("p".to_string()));
        assert_eq!(
            project(json!({"project": {"_id": "p"}})),
            Some("p".to_string())
        );
        assert_eq!(
            project(json!({"projectId": "", "project": "q"})),
            Some("q".to_string())
        );
        assert_eq!(project(json!({"title": "t"})), None);
        // A table whose tenant column is its own id has no relation over it.
        let projects = find_table("Project").ok_or("Project")?;
        assert_eq!(record_project_id(projects, "_id", &data(json!({}))), None);
        Ok(())
    }

    /// Hooks that check an incident's labels and severity themselves on a create only, and
    /// claim its current state, which Node's service never checks itself.
    #[derive(Debug)]
    struct Claiming;

    #[async_trait]
    impl ModelHooks for Claiming {
        fn relations_checked_by_service(
            &self,
            write: ProjectReferenceWrite<'_>,
        ) -> Vec<&'static str> {
            match write.kind {
                ReferenceWriteKind::Create => vec!["incidentSeverity", "currentIncidentState"],
                ReferenceWriteKind::Update => Vec::new(),
            }
        }

        fn lists_checked_by_service(&self, write: ProjectReferenceWrite<'_>) -> Vec<&'static str> {
            match write.kind {
                ReferenceWriteKind::Create => vec!["labels", "incidentSeverity"],
                ReferenceWriteKind::Update => Vec::new(),
            }
        }
    }

    #[test]
    fn the_hooks_take_over_only_what_node_leaves_to_its_service() -> TestResult {
        let incident = find_table("Incident")
            .and_then(ReferenceCheck::of)
            .ok_or("Incident")?;
        let props = InteractionProps::root();
        let write = |kind| ProjectReferenceWrite {
            kind,
            props: &props,
        };
        let hooks: &dyn ModelHooks = &Claiming;
        let on_create = incident.checked_by_hooks(Some(hooks), write(ReferenceWriteKind::Create));
        let mut on_create: Vec<&str> = on_create.into_iter().collect();
        on_create.sort_unstable();
        assert_eq!(on_create, vec!["incidentSeverity", "labels"]);
        assert!(incident
            .checked_by_hooks(Some(hooks), write(ReferenceWriteKind::Update))
            .is_empty());
        assert!(incident
            .checked_by_hooks(None, write(ReferenceWriteKind::Create))
            .is_empty());
        Ok(())
    }

    #[test]
    fn a_write_names_its_lists_relations_and_json_columns() -> TestResult {
        let incident = find_table("Incident")
            .and_then(ReferenceCheck::of)
            .ok_or("Incident")?;
        let written = incident.written_references(
            &HashSet::from(["monitors"]),
            &data(json!({
                "labels": ["a", {"_id": "A"}, " b ", "c", ""],
                "monitors": ["m"],
                "incidentSeverityId": "s",
                "incidentSeverity": {"_id": "s2"},
                "title": "t",
            })),
        );
        let named: Vec<(&str, &str, &str)> = written
            .iter()
            .map(|written| {
                (
                    written.column,
                    written.reference.model_name.as_str(),
                    written.reference.id.as_str(),
                )
            })
            .collect();
        assert_eq!(
            named,
            vec![
                ("labels", "Labels", "a"),
                ("labels", "Labels", "b"),
                ("labels", "Labels", "c"),
                ("incidentSeverity", "Incident Severity", "s2"),
                ("incidentSeverity", "Incident Severity", "s"),
            ]
        );

        let rules = find_table("IncidentGroupingRule")
            .and_then(ReferenceCheck::of)
            .ok_or("IncidentGroupingRule")?;
        let assignments = json!([{"userId": "u", "incidentRoleId": "r"}]);
        let written = rules.written_references(
            &HashSet::new(),
            &data(json!({"episodeMemberRoleAssignments": assignments})),
        );
        let named: Vec<(&str, &str)> = written
            .iter()
            .map(|written| (written.column, written.reference.id.as_str()))
            .collect();
        assert_eq!(
            named,
            vec![
                ("episodeMemberRoleAssignments", "u"),
                ("episodeMemberRoleAssignments", "r"),
            ]
        );
        assert!(rules
            .written_references(
                &HashSet::new(),
                &data(json!({"episodeMemberRoleAssignments": null})),
            )
            .is_empty());
        Ok(())
    }

    const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
    const OTHER: &str = "22222222-2222-4222-8222-222222222222";
    const OWNER: &str = "33333333-3333-4333-8333-333333333333";
    const LABEL: &str = "55555555-5555-4555-8555-555555555555";
    const THEIR_LABEL: &str = "56565656-5656-4656-8656-565656565656";

    /// The service runs the check on a table with no hooks of its own, before the write's own
    /// reading of its lists, which a write past the hooks still meets.
    #[tokio::test]
    async fn the_service_checks_a_write_before_reading_its_lists() -> TestResult {
        let exec = Arc::new(InMemoryPgExecutor::new());
        let service = PgService::new(exec.clone(), PgServiceConfig::default());
        let monitors = find_table("Monitor").ok_or("Monitor")?;
        for (label, project) in [(LABEL, PROJECT), (THEIR_LABEL, OTHER)] {
            exec.seed_row("Label", data(json!({"_id": label, "projectId": project})));
        }
        let mut owner = InteractionProps::for_user(OWNER, Some(PROJECT));
        owner.current_plan = Some(PlanType::Enterprise);
        owner.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        let created = service
            .create(
                monitors,
                data(json!({"name": "API", "labels": [LABEL]})),
                &owner,
                vec![],
            )
            .await?;
        let id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("no _id")?;
        let id = uuid::Uuid::parse_str(id)?;
        let labels = |label: &str| data(json!({ "labels": [label] }));
        let kept = service
            .update_one_by_id(monitors, id, labels(LABEL), None, &owner)
            .await?;
        assert_eq!(kept, 1);
        let refused = |described: &str| {
            Some(DbError::BadData(refusal_message(
                Some("monitor"),
                &[format!("Labels \"{described}\"")],
            )))
        };
        let swapped = service
            .update_one_by_id(monitors, id, labels(THEIR_LABEL), None, &owner)
            .await;
        assert_eq!(swapped.err(), refused(THEIR_LABEL));

        // Past the hooks and the check, a list that is no list, or names what is no id, is
        // refused by the write's own reading of the list.
        let mut quiet = owner.clone();
        quiet.ignore_hooks = true;
        let cases = [
            (
                json!(true),
                "Relation 'labels' on Monitor must be an array of IDs.",
            ),
            (
                json!([true]),
                "Invalid ID inside relation 'labels' on Monitor.",
            ),
        ];
        for (sent, read) in cases {
            let monitor = data(json!({"name": "M", "labels": sent}));
            let past_hooks = service.create(monitors, monitor, &quiet, vec![]).await;
            assert_eq!(past_hooks.err(), Some(DbError::BadData(read.to_string())));
        }
        Ok(())
    }

    #[tokio::test]
    async fn many_references_are_checked_in_a_time_in_line_with_their_number() -> TestResult {
        let exec = Arc::new(InMemoryPgExecutor::new());
        exec.seed_row("Label", data(json!({"_id": LABEL, "projectId": PROJECT})));
        let service = PgService::new(exec, PgServiceConfig::default());
        let ids = ou_testkit::very_many_ids();
        let named = ids.iter().map(String::as_str).chain([LABEL, LABEL]);
        let references: Vec<ProjectScopedReference> = named
            .map(|id| ProjectScopedReference::new("Labels", id, "Label"))
            .collect();
        let refused = unavailable_references(&service, Some(PROJECT), &references, None).await?;
        assert_eq!(refused.len(), ids.len());
        Ok(())
    }
}
