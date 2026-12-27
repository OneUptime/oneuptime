//! A project uses one row of some kinds by default: its LLM provider, its AI agent, its saved
//! trace and exception view, and the saved log and metric view of each of their pages (Node's
//! `ProjectDefaultRow`). Making one the default takes the default from the others.
//!
//! That is done from a table's `on_create_success` and `on_update_success`: once the row is
//! saved as the default, so a create or an update that is refused, or that fails for any other
//! reason, leaves the project's default where it was. Only the saved rows' own projects are
//! touched, and the rows just made the default keep it.
//!
//! The others are changed as OneUptime, because the caller may not see them all, and through
//! the service, so their own hooks, workflows and audit log see the change as any other.

use crate::feed::columns;
use ou_db_pg::{relation_id, DbError, HookContext, InteractionProps, PgRow, UpdateBy};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Which rows of a project have one default between them.
#[derive(Debug, Clone, Copy)]
pub struct ProjectDefaultRow {
    /// The column that marks the default one.
    default_column: &'static str,
    /// What splits a project's rows into groups with a default each.
    group_by: Option<GroupColumn>,
}

/// The column that names a row's group.
#[derive(Debug, Clone, Copy)]
struct GroupColumn {
    name: &'static str,
    /// The group of the rows that name none; without one they are a group of their own.
    unnamed: Option<&'static str>,
}

/// A row's project and its group there.
type Group = (String, Option<String>);

impl ProjectDefaultRow {
    /// One default a project, marked in `default_column`.
    pub const fn new(default_column: &'static str) -> Self {
        Self {
            default_column,
            group_by: None,
        }
    }

    /// One default for each group of a project's rows that `column` names. Rows that name none
    /// are in the group `unnamed`, or, without one, in a group of their own.
    #[must_use]
    pub const fn per(mut self, column: &'static str, unnamed: Option<&'static str>) -> Self {
        self.group_by = Some(GroupColumn {
            name: column,
            unnamed,
        });
        self
    }

    /// The project and group of `row`; `None` for a row of no project.
    fn group_of(&self, row: &PgRow) -> Option<Group> {
        let project_id = row.get("projectId").and_then(relation_id::read)?;
        let group = self.group_by.and_then(|column| {
            let named = group_value(row.get(column.name));
            named.or_else(|| column.unnamed.map(str::to_string))
        });
        Some((project_id, group))
    }

    /// The query that names the default rows of `group`.
    fn defaults_of(&self, (project_id, group): &Group) -> Map<String, Value> {
        let mut query = Map::new();
        if let Some(column) = self.group_by {
            let in_the_group = match group.as_deref() {
                None => json!({ "_type": "IsNull" }),
                unnamed if unnamed == column.unnamed => {
                    json!({ "_type": "EqualToOrNull", "value": unnamed })
                }
                named => json!(named),
            };
            query.insert(column.name.to_string(), in_the_group);
        }
        query.insert("projectId".to_string(), json!(project_id));
        query.insert(self.default_column.to_string(), Value::Bool(true));
        query
    }

    /// Whether the project and group `row` is about to join have a default already; `None`
    /// when the row names no project.
    pub async fn is_taken(
        &self,
        ctx: &HookContext<'_>,
        row: &PgRow,
    ) -> Result<Option<bool>, DbError> {
        let Some(group) = self.group_of(row) else {
            return Ok(None);
        };
        let found = ctx
            .service
            .find_by(
                ctx.table,
                self.defaults_of(&group),
                Some(&columns(&["_id"])),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?;
        Ok(Some(!found.rows.is_empty()))
    }

    /// For `on_create_success`: when `created` is its project's default, no other row of its
    /// project and group stays the default (`afterCreate`).
    pub async fn after_create(
        &self,
        ctx: &HookContext<'_>,
        created: &PgRow,
    ) -> Result<(), DbError> {
        if created.get(self.default_column) != Some(&Value::Bool(true)) {
            return Ok(());
        }
        let Some(id) = created.get("_id").and_then(relation_id::read) else {
            return Ok(());
        };
        match self.group_of(created) {
            Some(group) => self.take_from_others(ctx, &group, &[id]).await,
            None => Ok(()),
        }
    }

    /// For `on_update_success`: when `update_by` made rows the default, or moved a default one
    /// to another group, no other row of their projects and groups stays the default
    /// (`afterUpdate`). Only `updated_ids`, the rows the update wrote, count.
    pub async fn after_update(
        &self,
        ctx: &HookContext<'_>,
        update_by: &UpdateBy,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let data = &update_by.data;
        let makes_default = data.get(self.default_column) == Some(&Value::Bool(true));
        let moves = |column: GroupColumn| data.contains_key(column.name);
        if !(makes_default || self.group_by.is_some_and(moves)) || updated_ids.is_empty() {
            return Ok(());
        }
        let ids: Vec<String> = updated_ids.iter().map(Uuid::to_string).collect();
        let query = Map::from_iter([
            (
                "_id".to_string(),
                json!({ "_type": "Includes", "value": ids }),
            ),
            (self.default_column.to_string(), Value::Bool(true)),
        ]);
        let mut select = columns(&["_id", "projectId"]);
        if let Some(column) = self.group_by {
            select.extend(columns(&[column.name]));
        }
        let limit = u32::try_from(updated_ids.len()).unwrap_or(u32::MAX);
        let updated = ctx
            .service
            .find_by(
                ctx.table,
                query,
                Some(&select),
                None,
                0,
                limit,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let mut kept: BTreeMap<Group, Vec<String>> = BTreeMap::new();
        for row in &updated.rows {
            if let (Some(id), Some(group)) = (
                row.get("_id").and_then(relation_id::read),
                self.group_of(row),
            ) {
                kept.entry(group).or_default().push(id);
            }
        }
        for (group, keep_ids) in &kept {
            self.take_from_others(ctx, group, keep_ids).await?;
        }
        Ok(())
    }

    /// Takes the default from every row of `group` but `keep_ids` (`takeDefaultFromOtherRows`).
    async fn take_from_others(
        &self,
        ctx: &HookContext<'_>,
        group: &Group,
        keep_ids: &[String],
    ) -> Result<(), DbError> {
        let mut query = self.defaults_of(group);
        query.insert(
            "_id".to_string(),
            json!({ "_type": "IncludesNoneOrNull", "value": keep_ids }),
        );
        let data = Map::from_iter([(self.default_column.to_string(), Value::Bool(false))]);
        ctx.service
            .update_by(
                ctx.table,
                UpdateBy::new(query, data, InteractionProps::root()),
            )
            .await?;
        Ok(())
    }
}

/// A row's value in the column that names its group: an empty one is none.
fn group_value(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Null => None,
        Value::String(text) => (!text.is_empty()).then(|| text.clone()),
        other => relation_id::read(other).or_else(|| Some(crate::js::to_string(other))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    const PLAIN: ProjectDefaultRow = ProjectDefaultRow::new("isDefault");
    const BY_SCOPE: ProjectDefaultRow = PLAIN.per("scope", None);
    const BY_TYPE: ProjectDefaultRow = PLAIN.per("viewType", Some("list"));

    #[test]
    fn rows_are_grouped_by_project_and_by_the_groups_column() {
        let in_group = |name: Option<&str>| Some(("p".to_string(), name.map(str::to_string)));
        assert_eq!(
            PLAIN.group_of(&row(json!({ "projectId": "p", "scope": "a" }))),
            in_group(None)
        );
        assert_eq!(PLAIN.group_of(&row(json!({ "scope": "a" }))), None);

        for empty in [json!(null), json!("")] {
            let unnamed = row(json!({ "projectId": "p", "scope": empty, "viewType": empty }));
            assert_eq!(BY_SCOPE.group_of(&unnamed), in_group(None));
            assert_eq!(BY_TYPE.group_of(&unnamed), in_group(Some("list")));
        }
        let named = row(json!({
            "projectId": { "_type": "ObjectID", "value": "p" },
            "scope": "host:1",
            "viewType": "explorer",
        }));
        assert_eq!(BY_SCOPE.group_of(&named), in_group(Some("host:1")));
        assert_eq!(BY_TYPE.group_of(&named), in_group(Some("explorer")));
    }

    #[test]
    fn a_groups_defaults_are_the_rows_of_its_project_and_name() {
        for (rows, name, query) in [
            (PLAIN, None, json!({})),
            (BY_SCOPE, None, json!({ "scope": { "_type": "IsNull" } })),
            (BY_SCOPE, Some("host:1"), json!({ "scope": "host:1" })),
            (
                BY_TYPE,
                Some("list"),
                json!({ "viewType": { "_type": "EqualToOrNull", "value": "list" } }),
            ),
            (BY_TYPE, Some("explorer"), json!({ "viewType": "explorer" })),
        ] {
            let mut query = row(query);
            query.extend(row(json!({ "projectId": "p", "isDefault": true })));
            let group = ("p".to_string(), name.map(str::to_string));
            assert_eq!(rows.defaults_of(&group), query, "{rows:?}");
        }
    }
}
