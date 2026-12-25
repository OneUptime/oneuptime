//! A record that names a parent and something below that parent names a part of that very
//! parent: whoever an escalation rule pages names an on-call policy and one of its rules.
//!
//! What a caller may write is asked of the parent: they may read it, and their grants reach it.
//! The part goes with it, so a create whose part is another parent's is refused (Node's
//! `OnCallDutyPolicyChildService.create`): before its hooks run, so that none acts on it, and
//! after them when one named another pair. The two names of a parent or a part (`userId` and
//! `user`) are held to the same record.
//!
//! OneUptime and its server admins are not asked.

use crate::hooks::CreateBy;
use crate::metadata::{find_relation, find_table};
use crate::props::DbError;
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
}

/// A person, a team or a schedule that an escalation rule pages.
const fn responder(table: &'static str) -> PartOfParent {
    PartOfParent {
        table,
        parent: "onCallDutyPolicy",
        part: "onCallDutyPolicyEscalationRule",
        refusal: "The escalation rule is not available in this on-call policy.",
    }
}

const PARTS_OF_PARENTS: [PartOfParent; 3] = [
    responder("OnCallDutyPolicyEscalationRuleSchedule"),
    responder("OnCallDutyPolicyEscalationRuleTeam"),
    responder("OnCallDutyPolicyEscalationRuleUser"),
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

/// Where the schema has a [`PartOfParent`].
#[derive(Debug, Clone, Copy)]
struct Fields {
    parent: Field,
    part: Field,
    /// The parts' table.
    parts: &'static PgTableDescriptor,
    /// Its column naming the parent of a part.
    parent_of_part: &'static str,
}

impl PartOfParent {
    fn fields(&self) -> Option<Fields> {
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
            parent,
            part,
            parts,
            parent_of_part,
        })
    }
}

/// The parent and the part a record names, by the names of [`PARTS_OF_PARENTS`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NamedPair {
    part: &'static str,
    parent_id: String,
    part_id: String,
}

impl PgService {
    /// Refuses a create of `table` that names a part of another parent than the one it names:
    /// asked before its hooks (`asked` is none), and after them with what the first ask
    /// returned, about a pair that a hook changed. A record that names no part, or no parent,
    /// is the required fields' to refuse. The pairs the create names.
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
        let of_table = PARTS_OF_PARENTS
            .iter()
            .filter(|named| named.table == table.table_name);
        for named in of_table {
            let fields = named.fields().ok_or_else(|| {
                DbError::Database(format!(
                    "{}.{} could not be checked: the schema does not have it.",
                    named.table, named.part
                ))
            })?;
            let parent = fields.parent.named_by(data, asked.is_none())?;
            let part = fields.part.named_by(data, asked.is_none())?;
            let Some((parent_id, part_id)) = parent.zip(part) else {
                continue;
            };
            let pair = NamedPair {
                part: named.part,
                parent_id,
                part_id,
            };
            if !asked.is_some_and(|asked| asked.contains(&pair))
                && !self.is_part_of(fields, &pair).await?
            {
                return Err(DbError::NotAuthorized(named.refusal.to_string()));
            }
            pairs.push(pair);
        }
        Ok(pairs)
    }

    /// Whether the part of `pair` is one of its parent.
    async fn is_part_of(&self, fields: Fields, pair: &NamedPair) -> Result<bool, DbError> {
        let query = Map::from_iter([
            ("_id".to_string(), json!(pair.part_id)),
            (fields.parent_of_part.to_string(), json!(pair.parent_id)),
        ]);
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let root = unhooked_root();
        let found = self
            .find_by(fields.parts, query, Some(&select), None, 0, 1, &root, false)
            .await?;
        Ok(!found.rows.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::find_column;

    /// Each entry names relations its table has, of a parent every record has, and the part
    /// names a parent of the same kind.
    #[test]
    fn every_entry_is_in_the_schema() -> Result<(), Box<dyn std::error::Error>> {
        for named in PARTS_OF_PARENTS {
            let fields = named.fields().ok_or(named.table)?;
            let table = find_table(named.table).ok_or(named.table)?;
            let parent = find_column(table, fields.parent.id_column).ok_or(named.parent)?;
            assert!(parent.required && !parent.nullable, "{}", named.table);
            assert!(!named.refusal.is_empty());
        }
        Ok(())
    }
}
