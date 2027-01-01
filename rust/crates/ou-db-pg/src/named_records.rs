//! The records a write names are records its caller may read (Node's `RelationListPermission`,
//! which `DatabaseService.checkNamedLists` asks on every create and update).
//!
//! A create or an update that names records - in a list (the monitors an incident affects, the
//! status pages it shows on, the on-call policies it pages), or one record in a field of its own
//! (an alert's monitor, a cost budget's service), under either of its names - names only records
//! its caller may read, by the read rule of the named records' own table. One they may not read
//! is answered like one that does not exist, in the words every reference check answers with,
//! and nothing is written.
//!
//! Only the records a write adds are asked about: an update keeps a record its row names already,
//! whoever makes it. A caller who holds no permission to read the named table at all - an
//! incident responder, of the monitors an incident affects - is held to the project and to their
//! blocks with labels, not to a read they do not have. The settings that hold credentials
//! ([`CREDENTIAL_SETTINGS`]) and the forms a status page shows ([`NAMED_ONLY_BY_TABLE_READERS`])
//! are read as a whole table, and named only by someone who may read it.
//!
//! A record a create is about that can be private, beside the one it is read through - the
//! incident a page of an on-call policy or a runbook's run is about - takes it only with the
//! permissions of the teams that own it and of the people named as its owners
//! ([`PgService::check_named_private_records`]).
//!
//! The parent a model is read through is the parent rule's (`PgService::check_create_parents`
//! and `PgService::check_update_parents`), and every other record - labels, teams, people,
//! severities - is one every member reads, which the reference checks hold to the project.
//! OneUptime and master admins are not asked.

use crate::hooks::{CreateBy, FindBy, UpdateBy};
use crate::labelled_references::{followed_references, labelled_references};
use crate::metadata::{find_column, find_table, parent_access_rule, parent_list_rule};
use crate::owned_scope::owned_through;
use crate::project_references::{checks_references, refusal_message, resolve_reference_ids};
use crate::props::{DatabaseRequestType, DbError, InteractionProps, UserType};
use crate::rbac::RbacEngine;
use crate::record_privacy::{
    kind_of, private_parent_write_reason, private_record_columns, read_through,
    should_bypass_record_privacy,
};
use crate::relation_id;
use crate::service::{unhooked_root, PgRow, PgService};
use crate::{extract_uuid, operational_wildcard_for, ScopePredicate, ScopedQueryBranch};
use ou_schema_ir::{pg_tables, PgRelationDescriptor, PgTableDescriptor};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;
use uuid::Uuid;

/// The settings that hold credentials OneUptime uses for the record that names them (Node's
/// `CREDENTIAL_SETTINGS`): no label or owner narrows a read of them, so a write names one only
/// when its caller may read their table - and never through a workflow's step, whose editor
/// decides what it names.
pub const CREDENTIAL_SETTINGS: [&str; 11] = [
    "ApiKey",
    "CodeRepositoryConnection",
    "ExternalMcpServer",
    "HostCredentialProfile",
    "LlmProvider",
    "NetworkSnmpCredentialProfile",
    "ProjectCallSMSConfig",
    "ProjectSMTPConfig",
    "SecurityEventConnection",
    "ThreatIntelFeed",
    "VideoCallConnection",
];

/// Records read as a whole table that hold no credentials, but that a write names only when its
/// caller may read their table all the same (Node's `NAMED_ONLY_BY_TABLE_READERS`): the forms a
/// status page shows its visitors.
pub const NAMED_ONLY_BY_TABLE_READERS: [&str; 1] = ["Form"];

/// The fields a service's hooks fill in from a record the write names, which its caller may
/// read (Node's `getReferencesFilledFromNamedRecords`): a diagnostic runs on the probe of the
/// device it names, and a device put in a site takes the site's. What a hook puts in them is the
/// service's to answer for; what the caller sends in them is asked about like any other.
const FILLED_FROM_NAMED_RECORDS: [(&str, &[&str]); 2] = [
    ("NetworkDevice", &["probe"]),
    ("NetworkDeviceDiagnostic", &["probe"]),
];

/// The column marking the records of `table` every project may name though no read of a project
/// reaches them (Node's `SHARED_RECORD_QUERIES`): OneUptime's own probes, AI agents and LLM
/// providers.
fn shared_records_column(table: &str) -> Option<&'static str> {
    match table {
        "Probe" => Some("isGlobalProbe"),
        "AIAgent" => Some("isGlobalAIAgent"),
        "LlmProvider" => Some("isGlobalLlm"),
        _ => None,
    }
}

/// A list of a table, or a field of it naming one record, whose records a write names only when
/// its caller may read them (Node's `CheckedRelationList`).
#[derive(Debug, Clone, Copy)]
pub struct NamedRelation {
    /// The list (`"monitors"`) or the relation (`"monitor"`).
    pub column: &'static str,
    /// The relation's ID column (`"monitorId"`); none for a list.
    pub id_column: Option<&'static str>,
    /// The table of the records it names.
    pub listed: &'static PgTableDescriptor,
    /// What a refusal calls it: its title, `"Monitors"`.
    pub title: &'static str,
}

/// The records a write, or a row, names: by [`NamedRelation::column`], each once, as written.
pub type NamedIds = BTreeMap<&'static str, Vec<String>>;

/// Every list and field of each table that [`PgService`] asks about, read from the schema once.
static NAMED_RELATIONS: LazyLock<HashMap<&'static str, Vec<NamedRelation>>> = LazyLock::new(|| {
    let asked: HashSet<&'static str> = pg_tables()
        .iter()
        .filter(|table| is_named_only_when_read(table))
        .map(|table| table.table_name)
        .collect();
    pg_tables()
        .iter()
        .map(|table| (table.table_name, relations_of(table, &asked)))
        .collect()
});

/// The lists, and then the fields, of `table` whose records a write names only when its caller
/// may read them (Node's `getCheckedRelations`).
pub fn named_relations(table: &PgTableDescriptor) -> &'static [NamedRelation] {
    NAMED_RELATIONS
        .get(table.table_name)
        .map_or(&[], Vec::as_slice)
}

fn relations_of(
    table: &'static PgTableDescriptor,
    asked: &HashSet<&'static str>,
) -> Vec<NamedRelation> {
    let order: HashMap<&str, usize> = table
        .field_order()
        .iter()
        .enumerate()
        .map(|(place, name)| (*name, place))
        .collect();
    let parents = [
        parent_access_rule(table).map(|rule| rule.parent_relation),
        parent_list_rule(table).map(|rule| rule.parent_relation),
    ];
    let mut relations: Vec<(bool, usize, NamedRelation)> = table
        .relations()
        .iter()
        .filter(|relation| {
            !parents
                .iter()
                .flatten()
                .any(|parent| parent == relation.property_name)
        })
        .filter_map(|relation| {
            let listed = find_table(relation.target_table)
                .filter(|listed| asked.contains(listed.table_name))?;
            let is_list = relation.relation_type == "many-to-many";
            let id_column = if is_list {
                None
            } else {
                Some(id_column_of(table, relation)?)
            };
            if !is_writable(table, relation, id_column) {
                return None;
            }
            let title = relation.title.unwrap_or(if is_list {
                listed.plural_name
            } else {
                relation.property_name
            });
            let place = order
                .get(relation.property_name)
                .copied()
                .unwrap_or(usize::MAX);
            let named = NamedRelation {
                column: relation.property_name,
                id_column,
                listed,
                title,
            };
            Some((!is_list, place, named))
        })
        .collect();
    relations.sort_by_key(|(is_field, place, _)| (*is_field, *place));
    relations.into_iter().map(|(_, _, named)| named).collect()
}

/// The ID column a relation to one record is written through (Node's `RelationNames
/// .getSingleRelations`): a few models name the relation itself there while the column holding
/// the id is `<relation>Id`. None for the tenant's, which the tenant check holds, and for a
/// relation with no ID column of its own.
pub(crate) fn id_column_of(
    table: &PgTableDescriptor,
    relation: &PgRelationDescriptor,
) -> Option<&'static str> {
    let declared = relation.many_to_one_relation_column?;
    let column = if declared == relation.property_name {
        find_column(table, &format!("{declared}Id"))
    } else {
        find_column(table, declared)
    }?;
    Some(column.name).filter(|name| Some(*name) != table.tenant_column)
}

/// Whether a create or an update may write a list or a field, under either of its names.
fn is_writable(
    table: &PgTableDescriptor,
    relation: &PgRelationDescriptor,
    id_column: Option<&str>,
) -> bool {
    let by_id = id_column.and_then(|name| find_column(table, name));
    !relation.create_permissions().is_empty()
        || !relation.update_permissions().is_empty()
        || by_id.is_some_and(|column| {
            !column.create_permissions().is_empty() || !column.update_permissions().is_empty()
        })
}

/// Whether a write names `listed`'s records only when its caller may read them (Node's
/// `isNamedOnlyWhenRead`).
pub fn is_named_only_when_read(listed: &PgTableDescriptor) -> bool {
    is_read_per_record(listed) || is_held_to_table_read(listed)
}

/// Whether a read of `table` can reach some of its records and not others (Node's
/// `isReadPerRecord`): records that carry labels, are read or owned through another record, can
/// be private, or carry the labels of the records they name.
pub fn is_read_per_record(table: &PgTableDescriptor) -> bool {
    table.access_control_column.is_some()
        || parent_access_rule(table).is_some()
        || parent_list_rule(table).is_some()
        || owned_through(table.table_name).is_some()
        || kind_of(table.table_name).is_some()
        || !labelled_references(table).is_empty()
        || !followed_references(table).is_empty()
}

/// What keeps the private records of `listed` from a reader who owns none of them (Node's
/// `getParentPrivacyFilter`): its own service adds it to every read of it, and a lookup that runs
/// none of its hooks leaves it out.
fn privacy_filter(listed: &PgTableDescriptor, props: &InteractionProps) -> Option<ScopePredicate> {
    kind_of(listed.table_name)?.self_filter(props)
}

/// Whether a write names one of `table`'s records only when its caller may read the table
/// (Node's `isHeldToTableRead`).
fn is_held_to_table_read(table: &PgTableDescriptor) -> bool {
    is_credential_setting(table) || NAMED_ONLY_BY_TABLE_READERS.contains(&table.table_name)
}

fn is_credential_setting(table: &PgTableDescriptor) -> bool {
    CREDENTIAL_SETTINGS.contains(&table.table_name)
}

/// Whether `props` is a workflow's step and `table` a setting that holds credentials (Node's
/// `isReadWithheldFromWorkflow`): whoever may edit a workflow decides what its steps name, so no
/// step is lent the read of one.
pub(crate) fn is_withheld_from_workflow(
    table: &PgTableDescriptor,
    props: &InteractionProps,
) -> bool {
    props.user_type == UserType::Workflow && is_credential_setting(table)
}

/// Why a workflow's step cannot name a setting that holds credentials.
fn workflow_credential_refusal(relation: &NamedRelation) -> String {
    format!(
        "Workflow steps cannot set {}: a setting that holds credentials is chosen only by a person who may read {}. Ask someone who may read them to make this change.",
        relation.title, relation.listed.plural_name
    )
}

/// An id as two ids are compared.
fn normalized(id: &str) -> String {
    id.trim().to_ascii_lowercase()
}

/// `ids`, each record once, as first written.
fn each_once(ids: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.into_iter()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty() && seen.insert(normalized(id)))
        .collect()
}

/// The records `data` names in the lists and fields of `table` that are asked about (Node's
/// `getNamedIds`), for those it writes at all. A field's two names must agree in what a caller
/// sends; what a service's hooks leave behind (`after_hooks`) is not the caller's to answer for,
/// so the record each name holds is named.
fn named_ids(
    table: &PgTableDescriptor,
    data: &Map<String, Value>,
    after_hooks: bool,
) -> Result<NamedIds, DbError> {
    let mut named = NamedIds::new();
    for relation in named_relations(table) {
        let ids = match relation.id_column {
            None => match data.get(relation.column) {
                None | Some(Value::Null) => continue,
                Some(list) => each_once(resolve_reference_ids(list)),
            },
            Some(id_column) => {
                let names = [id_column, relation.column];
                if !relation_id::is_present(data, &names) {
                    continue;
                }
                if after_hooks {
                    each_once(
                        names
                            .iter()
                            .filter_map(|name| data.get(*name).and_then(relation_id::read)),
                    )
                } else {
                    each_once(relation_id::read_consistent(data, &names, relation.title)?)
                }
            }
        };
        named.insert(relation.column, ids);
    }
    Ok(named)
}

/// Of what `named` names, what `asked` did not (Node's `getIdsNotIn`) - but in a field the
/// service's hooks fill in from a record the write names, where only what the caller sent is
/// asked about, before the hooks (`leaveFilledReferencesToService`).
fn named_besides(table: &PgTableDescriptor, named: &NamedIds, asked: &NamedIds) -> NamedIds {
    let filled = FILLED_FROM_NAMED_RECORDS
        .iter()
        .find(|(filled, _)| *filled == table.table_name)
        .map_or::<&[&str], _>(&[], |(_, columns)| columns);
    named
        .iter()
        .filter(|(column, _)| !filled.contains(*column))
        .filter_map(|(column, ids)| {
            let before: HashSet<String> = asked
                .get(column)
                .into_iter()
                .flatten()
                .map(|id| normalized(id))
                .collect();
            let besides: Vec<String> = ids
                .iter()
                .filter(|id| !before.contains(&normalized(id)))
                .cloned()
                .collect();
            (!besides.is_empty()).then_some((*column, besides))
        })
        .collect()
}

/// What `row` names already of each list and field `named` writes.
fn held_by(table: &PgTableDescriptor, row: &PgRow, named: &NamedIds) -> NamedIds {
    named_relations(table)
        .iter()
        .filter(|relation| named.contains_key(relation.column))
        .map(|relation| {
            let written = row.get(relation.id_column.unwrap_or(relation.column));
            let ids = match (written, relation.id_column) {
                (None, _) => Vec::new(),
                (Some(value), Some(_)) => relation_id::read(value).into_iter().collect(),
                (Some(list), None) => resolve_reference_ids(list),
            };
            (relation.column, each_once(ids))
        })
        .collect()
}

/// What reads the rows an update writes with what they name already.
fn held_select(table: &PgTableDescriptor, named: &NamedIds) -> Map<String, Value> {
    let mut select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    if let Some(tenant) = table.tenant_column {
        select.insert(tenant.to_string(), Value::Bool(true));
    }
    for relation in named_relations(table) {
        if !named.contains_key(relation.column) {
            continue;
        }
        match relation.id_column {
            Some(id_column) => select.insert(id_column.to_string(), Value::Bool(true)),
            None => select.insert(relation.column.to_string(), json!({ "_id": true })),
        };
    }
    select
}

/// The rows an update was read to write, and what was asked of it, for the ask after its hooks.
#[derive(Debug, Clone)]
pub(crate) struct AskedOfUpdate {
    /// What the update named before its hooks.
    named: NamedIds,
    /// The update's rows as they were read, when it named anything.
    rows: Option<Vec<PgRow>>,
    /// Which rows it was to write: its query, and the page of them.
    reached: (Map<String, Value>, u64, u32),
}

/// A write's lists and fields to ask about, and who makes it.
struct Asked<'a> {
    named: &'a NamedIds,
    /// For an update, what each row it writes names already; none of a create.
    held: Option<Vec<NamedIds>>,
    props: &'a InteractionProps,
    /// The project the record is in.
    project: Option<String>,
}

impl PgService {
    /// Node's `DatabaseService.checkNamedRecordsOf`: the records `data` names, held to its
    /// caller's read as a create of `table` through this service holds them - for code that
    /// writes such a record as OneUptime once its caller is known, as the run of a runbook is
    /// written for the person who starts it.
    pub async fn check_named_records_of(
        &self,
        table: &'static PgTableDescriptor,
        data: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        if props.is_root || props.is_master_admin {
            return Ok(());
        }
        let named = named_ids(table, data, false)?;
        self.check_named(table, created(table, &named, data, props))
            .await
    }

    /// Node's `DatabaseService.checkNamedPrivateRecords`, of a create as it will be written, once
    /// its hooks have run: each private record it is about beside the one it is read through
    /// (`record_privacy`'s `ALSO_PART_OF`) is one the caller's permission to create it reaches -
    /// through a team that owns the record, or as a person who does. One the caller sees is
    /// refused saying why; one they do not, as one that does not exist, telling them nothing of
    /// it.
    pub async fn check_named_private_records(
        &self,
        table: &'static PgTableDescriptor,
        data: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        if should_bypass_record_privacy(props) {
            return Ok(());
        }
        let parent = read_through(table.table_name).map(|parent| parent.column);
        let mut caller = props.clone();
        caller.tenant_id = created(table, &NamedIds::new(), data, props).project;
        for column in private_record_columns(table.table_name) {
            if column.is_record || Some(column.column) == parent {
                continue;
            }
            let Some(id) = data
                .get(column.column)
                .and_then(|value| extract_uuid(value).ok())
            else {
                continue;
            };
            let create = DatabaseRequestType::Create;
            if self
                .private_record_reached(table, create, id, column.kind, &caller)
                .await?
            {
                continue;
            }
            let records = column.kind.records()?;
            let mut find = FindBy::new(
                query_of(records, &[id.to_string()], caller.tenant_id.as_ref()),
                unhooked_root(),
            );
            find.narrowed_by.extend(column.kind.self_filter(&caller));
            if !self.ids_found(records, find).await?.is_empty() {
                return Err(DbError::NotAuthorized(format!(
                    "You do not have permission to create {}. {}",
                    table.singular_name,
                    private_parent_write_reason(column.kind.noun)
                )));
            }
            let title = table
                .relations()
                .iter()
                .find(|relation| relation.join_column == Some(column.column))
                .and_then(|relation| relation.title)
                .unwrap_or(records.singular_name);
            return Err(DbError::BadData(refusal_message(
                Some(&table.record_in_sentence()),
                &[format!("{title} \"{id}\"")],
            )));
        }
        Ok(())
    }

    /// Asks about the records a create names: before its hooks run (`asked` is none), so no hook
    /// acts on a write that is going to be refused, and again after them about what a hook
    /// named besides. What the create names now.
    pub(crate) async fn check_records_named_by_create(
        &self,
        table: &'static PgTableDescriptor,
        create_by: &CreateBy,
        asked: Option<&NamedIds>,
    ) -> Result<NamedIds, DbError> {
        let props = &create_by.props;
        if props.is_root || props.is_master_admin || named_relations(table).is_empty() {
            return Ok(NamedIds::new());
        }
        let named = named_ids(table, &create_by.data, asked.is_some())?;
        let to_ask = match asked {
            Some(asked) => named_besides(table, &named, asked),
            None => named.clone(),
        };
        self.check_named(table, created(table, &to_ask, &create_by.data, props))
            .await?;
        Ok(named)
    }

    /// Asks about the records an update names that a row it writes does not name yet: before its
    /// hooks run, once the rows its caller may update are known, and again after them
    /// (`asked`) about what a hook named besides - or, when a hook changed which rows it writes,
    /// about everything it names, on the rows it writes now.
    pub(crate) async fn check_records_named_by_update(
        &self,
        table: &'static PgTableDescriptor,
        update_by: &UpdateBy,
        asked: Option<&AskedOfUpdate>,
    ) -> Result<Option<AskedOfUpdate>, DbError> {
        let props = &update_by.props;
        if props.is_root || props.is_master_admin || named_relations(table).is_empty() {
            return Ok(None);
        }
        let named = named_ids(table, &update_by.data, asked.is_some())?;
        let rows_kept = asked.filter(|asked| asked.still_writes_the_rows_read(update_by));
        let to_ask = match (asked, rows_kept) {
            (None, _) => named.clone(),
            (Some(_), Some(asked)) => named_besides(table, &named, &asked.named),
            (Some(_), None) => named_besides(table, &named, &NamedIds::new()),
        };
        let reached = (update_by.query.clone(), update_by.skip, update_by.limit);
        if to_ask.values().all(Vec::is_empty) {
            return Ok(Some(AskedOfUpdate {
                named,
                rows: None,
                reached,
            }));
        }
        let read_before = rows_kept
            .filter(|asked| to_ask.keys().all(|column| asked.named.contains_key(column)))
            .and_then(|asked| asked.rows.clone());
        let rows = match read_before {
            Some(rows) => rows,
            None => {
                let mut read = update_by.clone();
                self.find_rows_and_hold_update_to_them(
                    table,
                    &mut read,
                    &held_select(table, &to_ask),
                )
                .await?
            }
        };
        let project = props.normalized_tenant_id().or_else(|| {
            let column = table.tenant_column?;
            let projects: BTreeSet<String> = rows
                .iter()
                .filter_map(|row| row.get(column).and_then(relation_id::read))
                .map(|id| normalized(&id))
                .collect();
            projects.first().filter(|_| projects.len() == 1).cloned()
        });
        let held = rows
            .iter()
            .map(|row| held_by(table, row, &to_ask))
            .collect();
        let write = Asked {
            named: &to_ask,
            held: Some(held),
            props,
            project,
        };
        self.check_named(table, write).await?;
        Ok(Some(AskedOfUpdate {
            named,
            rows: Some(rows),
            reached,
        }))
    }

    /// Node's `RelationListPermission.checkNamedLists`: refuses a write that names a record its
    /// caller may not read, naming every one of them at once.
    async fn check_named(
        &self,
        table: &'static PgTableDescriptor,
        write: Asked<'_>,
    ) -> Result<(), DbError> {
        let mut refused = Vec::new();
        for relation in named_relations(table) {
            let Some(ids) = write.named.get(relation.column) else {
                continue;
            };
            let added: Vec<&String> = ids
                .iter()
                .filter(|id| {
                    write.held.as_ref().is_none_or(|rows| {
                        rows.iter().any(|row| {
                            !row.get(relation.column)
                                .into_iter()
                                .flatten()
                                .any(|held| normalized(held) == normalized(id))
                        })
                    })
                })
                .collect();
            if added.is_empty() {
                continue;
            }
            let Some(reached) = self.reached_of(table, relation, &added, &write).await? else {
                continue;
            };
            let unread: Vec<&String> = added
                .into_iter()
                .filter(|id| Uuid::parse_str(id).map_or(true, |id| !reached.contains(&id)))
                .collect();
            if !unread.is_empty() && is_withheld_from_workflow(relation.listed, write.props) {
                return Err(DbError::NotAuthorized(workflow_credential_refusal(
                    relation,
                )));
            }
            refused.extend(
                unread
                    .iter()
                    .map(|id| format!("{} \"{id}\"", relation.title)),
            );
        }
        if refused.is_empty() {
            return Ok(());
        }
        Err(DbError::BadData(refusal_message(
            Some(&table.record_in_sentence()),
            &refused,
        )))
    }

    /// Of `ids`, the records the caller may name - or none when nothing needs looking up, as the
    /// reference checks hold the write to its project and the caller's read of the named table is
    /// narrowed by nothing else (Node's `findReachableIds`).
    async fn reached_of(
        &self,
        table: &'static PgTableDescriptor,
        relation: &NamedRelation,
        ids: &[&String],
        write: &Asked<'_>,
    ) -> Result<Option<HashSet<Uuid>>, DbError> {
        let listed = relation.listed;
        let props = write.props;
        let read = DatabaseRequestType::Read;
        let held = RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref());
        let accepted = RbacEngine::table_permissions(listed, read);
        // A block with no labels on reading them takes every one of them away.
        if held.find_table_wide_block(accepted).is_some() {
            return Ok(Some(HashSet::new()));
        }
        let is_reader = !is_withheld_from_workflow(listed, props)
            && held.is_granted_any(accepted, operational_wildcard_for(listed, read));
        if !is_reader && is_held_to_table_read(listed) {
            return Ok(Some(HashSet::new()));
        }
        // What narrows the caller's read of the named table: everything that does, or - for one
        // who holds no read of it - their blocks with labels.
        let narrowing: Vec<ScopePredicate> = if is_reader {
            Vec::new()
        } else {
            RbacEngine::own_record_scope_predicates(listed, props, read, &held)
        };
        let references_checked = checks_references(table) && !props.ignore_hooks;
        let reaches_every_record = if is_reader {
            self.reads_every_record(listed, props)?
        } else {
            narrowing.is_empty()
        };
        if references_checked && reaches_every_record {
            return Ok(None);
        }
        let named: Vec<String> = ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .map(|id| id.to_string())
            .collect();
        if named.is_empty() {
            return Ok(Some(HashSet::new()));
        }
        let mut reached = if is_reader {
            // The caller's own read of them, without the table's hooks, held to the project of
            // the record when the request names none.
            let mut reader = props.clone();
            reader.ignore_hooks = true;
            reader.is_multi_tenant_request = false;
            let project = write.project.as_ref().filter(|_| props.tenant_id.is_none());
            let mut find = FindBy::new(query_of(listed, &named, project), reader);
            find.narrowed_by.extend(privacy_filter(listed, props));
            self.ids_found(listed, find).await?
        } else if listed.tenant_column.is_some() && write.project.is_none() {
            HashSet::new()
        } else {
            let mut find = FindBy::new(
                query_of(listed, &named, write.project.as_ref()),
                unhooked_root(),
            );
            find.narrowed_by = narrowing;
            self.ids_found(listed, find).await?
        };
        if let Some(column) = shared_records_column(listed.table_name) {
            let mut query = query_of(listed, &named, None);
            query.insert(column.to_string(), Value::Bool(true));
            reached.extend(
                self.ids_found(listed, FindBy::new(query, unhooked_root()))
                    .await?,
            );
        }
        Ok(Some(reached))
    }

    /// Whether the caller's read of `listed` reaches every record of it in the project (Node's
    /// `CreatePermission.readsEveryParent`). Refused when they may read none.
    pub fn reads_every_record(
        &self,
        listed: &PgTableDescriptor,
        props: &InteractionProps,
    ) -> Result<bool, DbError> {
        if privacy_filter(listed, props).is_some() {
            return Ok(false);
        }
        Ok(self.scope_of_read(listed, props)?.is_none())
    }

    /// What the caller's read of `listed` is held to; `None` where it reaches every record of it
    /// in the project. Refused when they may read none.
    pub(crate) fn scope_of_read(
        &self,
        listed: &PgTableDescriptor,
        props: &InteractionProps,
    ) -> Result<Option<Vec<ScopedQueryBranch>>, DbError> {
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let scope = self.rbac().check_query_permissions(
            listed,
            &Map::new(),
            Some(&select),
            None,
            props,
            DatabaseRequestType::Read,
            None,
        )?;
        let mut branches = scope.branches;
        for branch in &mut branches {
            branch
                .scope_predicates
                .extend(privacy_filter(listed, props));
        }
        let is_whole = branches.iter().all(|branch| {
            branch.scope_predicates.is_empty()
                && branch
                    .query
                    .keys()
                    .all(|column| Some(column.as_str()) == listed.tenant_column)
        });
        Ok((!is_whole).then_some(branches))
    }

    /// The ids of the records of `listed` that `find` finds.
    pub(crate) async fn ids_found(
        &self,
        listed: &'static PgTableDescriptor,
        mut find: FindBy,
    ) -> Result<HashSet<Uuid>, DbError> {
        find.select = Some(Map::from_iter([("_id".to_string(), Value::Bool(true))]));
        let rows = self.find_with(listed, find).await?.rows;
        Ok(rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(|id| extract_uuid(id).ok()))
            .collect())
    }
}

impl AskedOfUpdate {
    /// Whether `update_by`, as its hooks left it, still writes no row but the ones read (Node's
    /// `isReadBySameUpdate`): it names some of them by id, or reaches what it reached.
    fn still_writes_the_rows_read(&self, update_by: &UpdateBy) -> bool {
        let (query, skip, limit) = &self.reached;
        if (&update_by.query, update_by.skip, update_by.limit) == (query, *skip, *limit) {
            return true;
        }
        let read: Option<HashSet<String>> = self.rows.as_ref().map(|rows| {
            rows.iter()
                .filter_map(|row| row.get("_id").and_then(relation_id::read))
                .map(|id| normalized(&id))
                .collect()
        });
        let named = update_by.query.get("_id").map(resolve_reference_ids);
        named.zip(read).is_some_and(|(named, read)| {
            !named.is_empty() && named.iter().all(|id| read.contains(&normalized(id)))
        })
    }
}

/// What a create of `data` is asked about.
fn created<'a>(
    table: &PgTableDescriptor,
    named: &'a NamedIds,
    data: &Map<String, Value>,
    props: &'a InteractionProps,
) -> Asked<'a> {
    let in_record = table
        .tenant_column
        .and_then(|column| data.get(column))
        .and_then(relation_id::read)
        .map(|id| normalized(&id));
    Asked {
        named,
        held: None,
        props,
        project: props.normalized_tenant_id().or(in_record),
    }
}

/// The records `ids` of `table`, in `project` when one is given.
fn query_of(
    table: &PgTableDescriptor,
    ids: &[String],
    project: Option<&String>,
) -> Map<String, Value> {
    let mut query = Map::from_iter([(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": ids }),
    )]);
    if let Some((column, project)) = table.tenant_column.zip(project) {
        query.insert(column.to_string(), json!(project));
    }
    query
}
