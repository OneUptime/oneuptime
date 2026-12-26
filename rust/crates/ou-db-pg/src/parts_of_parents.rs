//! A record that names a parent and something below that parent names a part of that very
//! parent: whoever an escalation rule pages names an on-call policy and one of its rules, a
//! person in a layer names the schedule the layer is of, and a status page's resource goes in a
//! group of its page.
//!
//! What a caller may write is asked of the parent: they may read it, and their grants reach it.
//! The part goes with it, so a write whose part is another parent's is refused (Node's
//! `OnCallDutyPolicyChildService.create`). A create is asked before its hooks run, so that none
//! acts on it, and after them when one named another pair; an update after them, of each row it
//! writes. The two names of a parent or a part (`userId` and `user`) are held to the same record.
//!
//! OneUptime and its server admins are not asked.

use crate::hooks::{CreateBy, UpdateBy};
use crate::metadata::{find_relation, find_table};
use crate::props::DbError;
use crate::query::ScopedQueryBranch;
use crate::relation_id;
use crate::service::{unhooked_root, PgRow, PgService};
use ou_schema_ir::{PgRelationDescriptor, PgTableDescriptor};
use serde_json::{json, Map, Value};

/// A field naming a part of the parent that another field of the same record names.
#[derive(Debug, Clone, Copy)]
struct PartOfParent {
    /// The record's table.
    table: &'static str,
    /// Its relation naming the parent.
    parent: &'static str,
    /// Its relation naming the part.
    part: &'static str,
    /// What a write is told whose part is not one of its parent.
    refusal: &'static str,
    /// Whether the table's hooks say which parent it is, whatever was sent: a create is then
    /// asked only after them.
    is_parent_set_by_hooks: bool,
}

/// An escalation rule beside its on-call policy: whoever the rule pages names both.
const fn rule_of_policy(table: &'static str) -> PartOfParent {
    PartOfParent {
        table,
        parent: "onCallDutyPolicy",
        part: "onCallDutyPolicyEscalationRule",
        refusal: "The escalation rule is not available in this on-call policy.",
        is_parent_set_by_hooks: false,
    }
}

const PARTS_OF_PARENTS: [PartOfParent; 6] = [
    // An attempt to reach somebody during a call: the policy is that of the number called.
    PartOfParent {
        table: "IncomingCallLogItem",
        parent: "incomingCallPolicy",
        part: "incomingCallPolicyEscalationRule",
        refusal: "The escalation rule is not available in this incoming call policy.",
        is_parent_set_by_hooks: true,
    },
    rule_of_policy("OnCallDutyPolicyEscalationRuleSchedule"),
    rule_of_policy("OnCallDutyPolicyEscalationRuleTeam"),
    rule_of_policy("OnCallDutyPolicyEscalationRuleUser"),
    PartOfParent {
        table: "OnCallDutyPolicyScheduleLayerUser",
        parent: "onCallDutyPolicySchedule",
        part: "onCallDutyPolicyScheduleLayer",
        refusal: "The layer is not available in this on-call schedule.",
        is_parent_set_by_hooks: false,
    },
    PartOfParent {
        table: "StatusPageResource",
        parent: "statusPage",
        part: "statusPageGroup",
        refusal: "The group this resource is put in belongs to a different status page. Pick a group on the status page the resource is on.",
        is_parent_set_by_hooks: false,
    },
];

/// A relation of a record to one other, and the column that holds the other's ID.
#[derive(Debug, Clone, Copy)]
struct Field {
    relation: &'static PgRelationDescriptor,
    id_column: &'static str,
}

impl Field {
    fn of(table: &PgTableDescriptor, relation: &str) -> Option<Self> {
        let relation = find_relation(table, relation)?;
        Some(Self {
            relation,
            id_column: relation.join_column?,
        })
    }

    /// The record `data` names, refused when what a caller sent (`is_sent`) names two. The ID
    /// column is what is saved: it holds what the relation alone named already, and a relation
    /// sent as nothing names nothing beside it.
    fn named_by(self, data: &PgRow, is_sent: bool) -> Result<Option<String>, DbError> {
        let relation = self.relation.property_name;
        let mut names = vec![self.id_column];
        if is_sent && data.get(relation).is_some_and(|sent| !sent.is_null()) {
            names.push(relation);
        }
        relation_id::read_consistent(data, &names, self.relation.title.unwrap_or(relation))
    }
}

/// A [`PartOfParent`], and where the schema has it.
#[derive(Debug, Clone, Copy)]
struct Fields {
    named: PartOfParent,
    parent: Field,
    part: Field,
    /// The parts' table.
    parts: &'static PgTableDescriptor,
    /// Its column naming the parent of a part.
    parent_of_part: &'static str,
}

impl PartOfParent {
    fn fields(self) -> Option<Fields> {
        let table = find_table(self.table)?;
        let parent = Field::of(table, self.parent)?;
        let part = Field::of(table, self.part)?;
        let parts = find_table(part.relation.target_table)?;
        let parent_of_part = parts
            .relations()
            .iter()
            .filter(|relation| relation.target_table == parent.relation.target_table)
            .find_map(|relation| relation.join_column)?;
        Some(Fields {
            named: self,
            parent,
            part,
            parts,
            parent_of_part,
        })
    }
}

/// What a write of `table` is asked about.
fn asked_of(table: &PgTableDescriptor) -> Result<Vec<Fields>, DbError> {
    PARTS_OF_PARENTS
        .into_iter()
        .filter(|named| named.table == table.table_name)
        .map(|named| {
            named.fields().ok_or_else(|| {
                DbError::Database(format!(
                    "{}.{} could not be checked: the schema does not have it.",
                    named.table, named.part
                ))
            })
        })
        .collect()
}

/// The parent and the part a record names, by the names of [`PARTS_OF_PARENTS`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NamedPair {
    part: &'static str,
    parent_id: String,
    part_id: String,
}

impl Fields {
    /// The IDs `parent` and `part` as a pair, however they are written; none when either names
    /// nothing: a required one is the required fields' to refuse.
    fn pair(&self, parent: Option<String>, part: Option<String>) -> Option<NamedPair> {
        let id = |id: Option<String>| {
            id.map(|id| id.trim().to_lowercase())
                .filter(|id| !id.is_empty())
        };
        Some(NamedPair {
            part: self.named.part,
            parent_id: id(parent)?,
            part_id: id(part)?,
        })
    }
}

impl PgService {
    /// Refuses a create of `table` that names a part of another parent than the one it names:
    /// asked before its hooks (`asked` is none), and after them with what the first ask
    /// returned, about a pair that a hook changed. The pairs the create names.
    pub(crate) async fn check_parts_named_by_create(
        &self,
        table: &PgTableDescriptor,
        create_by: &CreateBy,
        asked: Option<&[NamedPair]>,
    ) -> Result<Vec<NamedPair>, DbError> {
        let CreateBy { data, props, .. } = create_by;
        let mut pairs = Vec::new();
        if props.is_root || props.is_master_admin {
            return Ok(pairs);
        }
        for fields in asked_of(table)? {
            if fields.named.is_parent_set_by_hooks && asked.is_none() {
                continue;
            }
            let parent = fields.parent.named_by(data, asked.is_none())?;
            let part = fields.part.named_by(data, asked.is_none())?;
            let Some(pair) = fields.pair(parent, part) else {
                continue;
            };
            if !asked.is_some_and(|asked| asked.contains(&pair)) {
                self.check_part(&fields, &pair).await?;
            }
            pairs.push(pair);
        }
        Ok(pairs)
    }

    /// Refuses an update of `table` that leaves a row it writes, which `branches` reach, with a
    /// part of another parent than the row's. A pair that a row holds already stays, however it
    /// came to: the record can still be changed otherwise, and the part taken off.
    pub(crate) async fn check_parts_named_by_update(
        &self,
        table: &'static PgTableDescriptor,
        update_by: &UpdateBy,
        branches: &[ScopedQueryBranch],
    ) -> Result<(), DbError> {
        let UpdateBy { data, props, .. } = update_by;
        if props.is_root || props.is_master_admin {
            return Ok(());
        }
        for fields in asked_of(table)? {
            let (parent, part) = (fields.parent.id_column, fields.part.id_column);
            if !data.contains_key(parent) && !data.contains_key(part) {
                continue;
            }
            let select = [parent, part].map(|column| (column.to_string(), Value::Bool(true)));
            let rows = self
                .rows_an_update_writes(table, update_by, branches, &Map::from_iter(select))
                .await?;
            let mut checked = Vec::new();
            for row in &rows {
                let held = |column: &str| row.get(column).and_then(relation_id::read);
                let left = |column: &str| match data.get(column) {
                    Some(named) => relation_id::read(named),
                    None => held(column),
                };
                let Some(pair) = fields.pair(left(parent), left(part)) else {
                    continue;
                };
                let is_held = fields.pair(held(parent), held(part)).as_ref() == Some(&pair);
                if !is_held && !checked.contains(&pair) {
                    self.check_part(&fields, &pair).await?;
                    checked.push(pair);
                }
            }
        }
        Ok(())
    }

    /// Refuses a `pair` whose part is not one of its parent.
    async fn check_part(&self, fields: &Fields, pair: &NamedPair) -> Result<(), DbError> {
        let query = Map::from_iter([
            ("_id".to_string(), json!(pair.part_id)),
            (fields.parent_of_part.to_string(), json!(pair.parent_id)),
        ]);
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let root = unhooked_root();
        let found = self
            .find_by(fields.parts, query, Some(&select), None, 0, 1, &root, false)
            .await?;
        if found.rows.is_empty() {
            return Err(DbError::NotAuthorized(fields.named.refusal.to_string()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::{
        find_column, is_server_owned_on_create, is_server_owned_on_update, parent_access_rule,
    };
    use crate::owned_scope::owned_through;
    use ou_schema_ir::pg_tables;
    use std::collections::BTreeSet;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The parts that a caller names beside their parent and that are not asked about here:
    /// what holds each to its parent.
    const HELD_ELSEWHERE: [(&str, &str, &str); 6] = [
        (
            "IncidentPostmortemComment",
            "thread",
            "its hooks look the thread up on the incident",
        ),
        (
            "IncomingCallLogItem",
            "incomingCallLog",
            "its hooks take the policy from the call",
        ),
        (
            "StatusPageGroup",
            "parentStatusPageGroup",
            "its hooks look at the whole tree of the page's groups",
        ),
        (
            "StatusPageMonitorGroupRule",
            "statusPageGroup",
            "its references are looked up with the page",
        ),
        (
            "StatusPageMonitorRule",
            "statusPageGroup",
            "its references are looked up with the page",
        ),
        (
            "StatusPageSubscriber",
            "statusPageResources",
            "its hooks look each resource up on the page",
        ),
    ];

    #[test]
    fn every_entry_is_in_the_schema() -> TestResult {
        for named in PARTS_OF_PARENTS {
            named.fields().ok_or(named.table)?;
            assert!(!named.refusal.is_empty());
        }
        Ok(())
    }

    /// The parents the rows of `table` are reached through: the column naming each, and its
    /// table.
    fn reached_through(table: &PgTableDescriptor) -> Vec<(String, String)> {
        let mut through = Vec::new();
        if let Some(owned) = owned_through(table.table_name) {
            for key in owned.keys() {
                let parents = owned.parents.iter().map(ToString::to_string);
                through.extend(parents.map(|parent| (key.to_string(), parent)));
            }
        }
        let read = parent_access_rule(table);
        through.extend(read.map(|rule| (rule.parent_fk_column, rule.parent_table)));
        through
    }

    /// Whether anybody but OneUptime and its server admins writes `relation` of `table`: the
    /// last rule of an on-call policy's run is OneUptime's to write, whatever a request says.
    fn is_written_by_callers(table: &PgTableDescriptor, relation: &PgRelationDescriptor) -> bool {
        let column = relation
            .join_column
            .and_then(|name| find_column(table, name));
        let creates = !column.is_some_and(is_server_owned_on_create)
            && (!relation.create_permissions().is_empty()
                || column.is_some_and(|column| !column.create_permissions().is_empty()));
        let updates = !column.is_some_and(|column| is_server_owned_on_update(table, column))
            && (!relation.update_permissions().is_empty()
                || column.is_some_and(|column| !column.update_permissions().is_empty()));
        (creates && !table.create_permissions().is_empty())
            || (updates && !table.update_permissions().is_empty())
    }

    /// A table is reached through a parent, and names a record that is reached through a parent
    /// of the same kind: the two are held together, here or where [`HELD_ELSEWHERE`] says.
    #[test]
    fn whatever_names_a_part_beside_its_parent_is_held_to_it() {
        let mut named = BTreeSet::new();
        for table in pg_tables() {
            for relation in table.relations() {
                let Some(parts) = find_table(relation.target_table) else {
                    continue;
                };
                let of_parts = reached_through(parts);
                let is_part = reached_through(table).iter().any(|(column, parent)| {
                    relation.join_column != Some(column.as_str())
                        && of_parts.iter().any(|(_, of)| of == parent)
                });
                if is_part && is_written_by_callers(table, relation) {
                    named.insert((table.table_name, relation.property_name));
                }
            }
        }
        let elsewhere = HELD_ELSEWHERE.map(|(table, part, _)| (table, part));
        let held: BTreeSet<_> = PARTS_OF_PARENTS
            .map(|named| (named.table, named.part))
            .into_iter()
            .chain(elsewhere)
            .collect();
        assert_eq!(named, held, "add what is new to PARTS_OF_PARENTS, or to HELD_ELSEWHERE with what holds it to its parent");
    }
}
