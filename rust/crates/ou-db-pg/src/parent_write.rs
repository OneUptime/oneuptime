//! A part goes only under a record its writer may read: Node's
//! `CreatePermission.checkParentPermission` and `UpdatePermission.checkParentPermission`, of the
//! record a model's rows are read through (`@CanAccessIfCanReadOn`: a note's incident, an
//! announcement's status pages).
//!
//! - Every parent a create names, and every parent an update gives a row that does not have it
//!   yet, is one the caller may read, by the read rule of the parent's own table. One they may
//!   not read is refused as a record that does not exist, in the words of every reference check.
//!   The parents a row has already are not asked about again: an announcement on a page its
//!   editor may read, and on one they may not, keeps both through an edit that leaves them.
//! - A create that names no parent, and an update that leaves a row with none, make a record of
//!   the whole project (a variable of no workflow, an override for every on-call policy), which a
//!   read limited to some of the parents does not reach: they need a read of the parents that
//!   reaches the whole project (`checkParentlessWrite`). One that names the other record its
//!   model's rows may belong to instead (an override's on-call schedule, `other_parent_rule`) is
//!   of that record: its writer may read records of that kind, and that one (`named_records`).
//! - A caller who may read none of the parent's kind is refused - but on a model whose parent
//!   read is optional, whose writes are held to the project alone.
//!
//! - A parent an update adds to a list of them is one the caller or their teams own, when every
//!   permission to update the model reaches only what they own (`check_owned_parents_added`).
//!
//! Root and master admin callers are left alone. A private parent the write does not reach is
//! refused before this (`PgService::check_private_parent`).

use crate::hooks::{CreateBy, UpdateBy};
use crate::metadata::{find_column, find_relation, find_table, parent_access_rule};
use crate::metadata::{other_parent_rule, parent_list_rule, ParentAccessRule, ParentListRule};
use crate::project_references::{self, refusal_message, resolve_reference_ids};
use crate::props::{DatabaseRequestType, DbError, InteractionProps};
use crate::query::{extract_uuid, ScopePredicate, ScopedQueryBranch};
use crate::rbac::RbacEngine;
use crate::service::{PgRow, PgService};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// The record a model's rows are read through, as a write names it (Node's `CreateParent`).
struct WriteParent {
    /// The parents' table.
    records: &'static PgTableDescriptor,
    /// The relation naming the parent, or listing the parents.
    relation: String,
    /// The column naming a single parent; `None` for a list of them.
    key: Option<String>,
    /// What a refusal calls the field: the relation's title.
    title: &'static str,
    /// Whether a record cannot be without a parent: the required-field check answers then.
    is_required: bool,
}

/// An id as ids are compared.
fn normalized(id: &str) -> String {
    id.trim().to_lowercase()
}

/// Whether `ids` holds `id`, however either is written.
fn holds(ids: &[String], id: &str) -> bool {
    let id = normalized(id);
    ids.iter().any(|held| normalized(held) == id)
}

/// Whether two lists name the same records, in any order.
fn same_ids(ids: &[String], others: &[String]) -> bool {
    ids.iter().all(|id| holds(others, id)) && others.iter().all(|id| holds(ids, id))
}

impl WriteParent {
    /// Node's `CreatePermission.getCreateParent`: `None` for a model read through no record.
    fn of(table: &PgTableDescriptor) -> Option<Self> {
        let (relation, key, parent_table) =
            match (parent_access_rule(table), parent_list_rule(table)) {
                (Some(rule), _) => {
                    let ParentAccessRule {
                        parent_relation,
                        parent_fk_column,
                        parent_table,
                    } = rule;
                    (parent_relation, Some(parent_fk_column), parent_table)
                }
                (None, Some(list)) => {
                    let ParentListRule {
                        parent_relation,
                        parent_table,
                        ..
                    } = list;
                    (parent_relation, None, parent_table)
                }
                (None, None) => return None,
            };
        let records = find_table(&parent_table)?;
        let title = find_relation(table, &relation)
            .and_then(|relation| relation.title)
            .filter(|title| !title.is_empty())
            .unwrap_or(records.singular_name);
        let is_required = key
            .as_deref()
            .and_then(|key| find_column(table, key))
            .is_some_and(|column| column.required || !column.nullable);
        Some(Self {
            records,
            relation,
            key,
            title,
            is_required,
        })
    }

    /// The parents `data` names, each once, as it names them (Node's `getNamedParentIds`).
    fn named_by(&self, data: &PgRow) -> Vec<String> {
        let sent: Vec<String> = match &self.key {
            Some(key) => [key, &self.relation]
                .into_iter()
                .filter_map(|name| data.get(name))
                .flat_map(resolve_reference_ids)
                .take(1)
                .collect(),
            None => data
                .get(&self.relation)
                .map(resolve_reference_ids)
                .unwrap_or_default(),
        };
        let mut ids: Vec<String> = Vec::new();
        for id in sent {
            let id = id.trim();
            if !id.is_empty() && !holds(&ids, id) {
                ids.push(id.to_string());
            }
        }
        ids
    }

    /// Whether an update's `data` names the parent at all, `null` included (Node's
    /// `namesParent`): one that leaves both names out keeps the parents the rows have.
    fn is_named_in(&self, data: &PgRow) -> bool {
        data.contains_key(&self.relation)
            || self
                .key
                .as_deref()
                .is_some_and(|key| data.contains_key(key))
    }

    /// What reads the parents a row has now.
    fn select(&self) -> Map<String, Value> {
        let mut select = Map::new();
        match &self.key {
            Some(key) => select.insert(key.clone(), Value::Bool(true)),
            None => select.insert(self.relation.clone(), json!({ "_id": true })),
        };
        select
    }
}

/// The table of the other record a model's rows may belong to instead of its parent
/// (`other_parent_rule`), when `data` names one.
fn other_parent_named_by(
    table: &PgTableDescriptor,
    data: &PgRow,
) -> Option<&'static PgTableDescriptor> {
    let other = other_parent_rule(table)?;
    let is_named = [other.parent_fk_column, other.parent_relation]
        .iter()
        .filter_map(|name| data.get(name))
        .any(|named| !resolve_reference_ids(named).is_empty());
    find_table(&other.parent_table).filter(|_| is_named)
}

/// What an update asks of its rows' parents.
#[derive(Debug, Default, PartialEq, Eq)]
struct ParentsOfUpdate {
    /// Parents a row it writes does not have yet, as the update names them.
    added: Vec<String>,
    /// Whether it leaves a row that has a parent with none.
    leaves_a_row_without: bool,
}

/// What an update that names the parents `named` asks, of the parents each row it writes has now
/// (`held`). Those `asked` about already, before the hooks ran, are not asked about again.
fn parents_of_update(named: &[String], held: &[Vec<String>], asked: &[String]) -> ParentsOfUpdate {
    let added = named
        .iter()
        .filter(|id| !holds(asked, id))
        .filter(|id| held.iter().any(|row| !holds(row, id)))
        .cloned()
        .collect();
    let leaves_a_row_without = named.is_empty() && held.iter().any(|row| !row.is_empty());
    ParentsOfUpdate {
        added,
        leaves_a_row_without,
    }
}

impl PgService {
    /// Node's `CreatePermission.checkParentPermission`, of the parents a create of `table` names.
    /// Asked before the hooks (`asked` is `None`), so no hook acts on a parent its
    /// caller may not read, and again after them with what the first ask returned: a parent is
    /// looked up then only when a hook named another, and a create that names none is decided. The
    /// parents the create names.
    pub(crate) async fn check_create_parents(
        &self,
        table: &'static PgTableDescriptor,
        create_by: &CreateBy,
        asked: Option<&[String]>,
    ) -> Result<Vec<String>, DbError> {
        let CreateBy { data, props, .. } = create_by;
        if props.is_root || props.is_master_admin {
            return Ok(Vec::new());
        }
        let Some(parent) = WriteParent::of(table) else {
            return Ok(Vec::new());
        };
        let create = DatabaseRequestType::Create;
        let named = parent.named_by(data);
        if named.is_empty() {
            let is_held = self.is_held_to_parent(table, &parent, props, create)?;
            if let Some(other) = other_parent_named_by(table, data) {
                self.rbac()
                    .is_held_to_parent_read(table, other, props, create)?;
            } else if is_held && asked.is_some() && !parent.is_required {
                check_parentless_write(table, &parent, props, create)?;
            }
            return Ok(named);
        }
        if !asked.is_some_and(|asked| same_ids(&named, asked)) {
            self.check_parent_ids(table, &parent, &named, props, create)
                .await?;
        }
        Ok(named)
    }

    /// Node's `UpdatePermission.checkParentPermission`, of an update that names the parents of
    /// the rows it writes, which `branches` reach: the parents it gives a row that does not have
    /// them, and a row it leaves with none. An update that names no parent, and one that writes
    /// no row, ask nothing; `asked` are the parents asked about before the hooks ran. The parents
    /// the update names.
    pub(crate) async fn check_update_parents(
        &self,
        table: &'static PgTableDescriptor,
        update_by: &UpdateBy,
        branches: &[ScopedQueryBranch],
        asked: &[String],
    ) -> Result<Vec<String>, DbError> {
        let props = &update_by.props;
        if props.is_root || props.is_master_admin {
            return Ok(Vec::new());
        }
        let Some(parent) = WriteParent::of(table) else {
            return Ok(Vec::new());
        };
        if !parent.is_named_in(&update_by.data) {
            return Ok(Vec::new());
        }
        let named = parent.named_by(&update_by.data);
        // After the hooks: what they left as it was is not read for again.
        if !asked.is_empty() && same_ids(&named, asked) {
            return Ok(named);
        }
        let rows = self
            .rows_an_update_writes(table, update_by, branches, &parent.select())
            .await?;
        let held: Vec<Vec<String>> = rows.iter().map(|row| parent.named_by(row)).collect();
        let update = DatabaseRequestType::Update;
        let parents = parents_of_update(&named, &held, asked);
        if parents.leaves_a_row_without && self.is_held_to_parent(table, &parent, props, update)? {
            check_parentless_write(table, &parent, props, update)?;
        }
        if !parents.added.is_empty() {
            self.check_parent_ids(table, &parent, &parents.added, props, update)
                .await?;
            self.check_owned_parents_added(table, &parents.added, props)
                .await?;
        }
        Ok(named)
    }

    /// Node's `CreatePermission.checkParentReadHeld`: whether the caller is held to reading the
    /// parents, refusing one who may read none of them.
    fn is_held_to_parent(
        &self,
        table: &PgTableDescriptor,
        parent: &WriteParent,
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> Result<bool, DbError> {
        self.rbac()
            .is_held_to_parent_read(table, parent.records, props, op)
    }

    /// Node's `CreatePermission.checkParentIds`: each of `ids`, the parents a write names, is one
    /// the caller may read, read as the caller - or, for a caller who reads none of their kind on
    /// a model whose parent read is optional, a record of the project, which the table's own
    /// reference check holds it to when it has one. One that is not is refused as a record that
    /// does not exist.
    async fn check_parent_ids(
        &self,
        table: &'static PgTableDescriptor,
        parent: &WriteParent,
        ids: &[String],
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> Result<(), DbError> {
        let is_held = self.is_held_to_parent(table, parent, props, op)?;
        let checks_references = !props.ignore_hooks && project_references::checks_references(table);
        if !is_held && checks_references {
            return Ok(());
        }
        // A malformed id names no record; it is not looked up.
        let wanted: Vec<Uuid> = ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        let found = if wanted.is_empty() {
            Vec::new()
        } else if is_held {
            self.readable_ids(parent.records, &wanted, props).await?
        } else {
            let every_one = ScopePredicate::And(Vec::new());
            self.find_ids_in_project(parent.records, &wanted, props, every_one)
                .await?
        };
        let refused: Vec<String> = ids
            .iter()
            .filter(|id| !Uuid::parse_str(id).is_ok_and(|id| found.contains(&id)))
            .map(|id| format!("{} \"{id}\"", parent.title))
            .collect();
        if refused.is_empty() {
            return Ok(());
        }
        Err(DbError::BadData(refusal_message(
            Some(&table.record_in_sentence()),
            &refused,
        )))
    }

    /// Of `ids`, the records of `table` the caller reads.
    pub async fn readable_ids(
        &self,
        table: &'static PgTableDescriptor,
        ids: &[Uuid],
        props: &InteractionProps,
    ) -> Result<Vec<Uuid>, DbError> {
        let wanted: Vec<String> = ids.iter().map(Uuid::to_string).collect();
        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": wanted }),
        );
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        let found = self
            .find_by(table, query, Some(&select), None, 0, limit, props, false)
            .await?;
        Ok(found
            .rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(|id| extract_uuid(id).ok()))
            .collect())
    }
}

/// Node's `CreatePermission.checkParentlessWrite`: a write that leaves a record with no parent
/// makes a record of the whole project, which a caller whose read of the parents is limited to
/// labels or to owned records does not reach.
fn check_parentless_write(
    table: &PgTableDescriptor,
    parent: &WriteParent,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> Result<(), DbError> {
    if RbacEngine::reads_records_of_no_parent(parent.records, props) {
        return Ok(());
    }
    let or_other = other_parent_rule(table)
        .and_then(|other| find_table(&other.parent_table))
        .map_or_else(String::new, |other| {
            format!(" or {}", with_article(other.singular_name))
        });
    Err(DbError::NotAuthorized(format!(
        "A {} you {} must belong to {}{or_other} you can read: your access to {} covers only some of them.",
        table.singular_name,
        if op == DatabaseRequestType::Create {
            "create"
        } else {
            "change"
        },
        with_article(parent.records.singular_name),
        parent.records.plural_name
    )))
}

/// "a Workflow", "an On-Call Policy": the name of a kind of record with its article. None that
/// begins with a U is said with a vowel ("a User").
fn with_article(name: &str) -> String {
    let article = if name.starts_with(['A', 'E', 'I', 'O']) {
        "an"
    } else {
        "a"
    };
    format!("{article} {name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "3a000000-0000-4000-8000-000000000001";
    const OTHER_PAGE: &str = "3a000000-0000-4000-8000-000000000002";

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn a_kind_is_named_with_its_article() {
        for (name, said) in [
            ("Workflow", "a Workflow"),
            ("On-Call Policy", "an On-Call Policy"),
            ("Incident", "an Incident"),
            ("User", "a User"),
        ] {
            assert_eq!(with_article(name), said);
        }
    }

    /// An update asks about the parents a row does not have yet, and about a row it leaves with
    /// none.
    #[test]
    fn an_update_asks_only_about_what_it_changes() {
        let asks = |added: &[&str], leaves_a_row_without| ParentsOfUpdate {
            added: ids(added),
            leaves_a_row_without,
        };
        let on_page = [ids(&[PAGE])];
        let whole =
            |named: &[&str], held: &[Vec<String>]| parents_of_update(&ids(named), held, &[]);
        // The page it has, however it is written, is not asked about again.
        assert_eq!(whole(&[&PAGE.to_uppercase()], &on_page), asks(&[], false));
        assert_eq!(
            whole(&[PAGE, OTHER_PAGE], &on_page),
            asks(&[OTHER_PAGE], false)
        );
        // Two rows, of which one does not have it.
        let one_on_page = [ids(&[PAGE]), ids(&[OTHER_PAGE])];
        assert_eq!(whole(&[PAGE], &one_on_page), asks(&[PAGE], false));
        // Left with none; a row that had none is not left with fewer; no row, nothing asked.
        assert_eq!(whole(&[], &on_page), asks(&[], true));
        assert_eq!(whole(&[], &[Vec::new()]), asks(&[], false));
        assert_eq!(whole(&[PAGE], &[]), asks(&[], false));
        // One asked about before the hooks is not asked about after them.
        assert_eq!(
            parents_of_update(&ids(&[OTHER_PAGE]), &on_page, &ids(&[OTHER_PAGE])),
            asks(&[], false)
        );
        // Taken off one of its two pages, it keeps the other.
        let on_both = [ids(&[PAGE, OTHER_PAGE])];
        assert_eq!(whole(&[OTHER_PAGE], &on_both), asks(&[], false));
    }
}
