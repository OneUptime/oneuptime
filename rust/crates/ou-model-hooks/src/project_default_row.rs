//! A project uses one row of some kinds by default: its LLM provider, its AI agent, its saved
//! trace, metric and exception view, and the saved log view of each of its pages (Node's
//! `ProjectDefaultRow`). Making one the default takes the default from the project's others.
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
    /// The columns that split a project's rows into groups with a default each; a row whose
    /// column is empty is in the group of those whose column is empty.
    group_by: &'static [&'static str],
}

/// A row's project and its values in the columns that make its group.
type Group = (String, Vec<Option<String>>);

impl ProjectDefaultRow {
    /// One default a project, marked in `default_column`.
    pub const fn new(default_column: &'static str) -> Self {
        Self {
            default_column,
            group_by: &[],
        }
    }

    /// One default for each group `columns` make of a project's rows.
    #[must_use]
    pub const fn per(mut self, columns: &'static [&'static str]) -> Self {
        self.group_by = columns;
        self
    }

    /// The project and group of `row`; `None` for a row of no project.
    fn group_of(&self, row: &PgRow) -> Option<Group> {
        let project_id = row.get("projectId").and_then(relation_id::read)?;
        let values = self
            .group_by
            .iter()
            .map(|column| group_value(row.get(*column)))
            .collect();
        Some((project_id, values))
    }

    /// The query that names the default rows of `group`.
    fn defaults_of(&self, (project_id, values): &Group) -> Map<String, Value> {
        let mut query = Map::new();
        for (column, value) in self.group_by.iter().zip(values) {
            query.insert(
                (*column).to_string(),
                match value {
                    Some(value) => json!(value),
                    None => json!({ "_type": "IsNull" }),
                },
            );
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

    /// For `on_update_success`: when `update_by` made rows the default, no other row of their
    /// projects and groups stays the default (`afterUpdate`). Only `updated_ids`, the rows the
    /// update wrote, count.
    pub async fn after_update(
        &self,
        ctx: &HookContext<'_>,
        update_by: &UpdateBy,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if update_by.data.get(self.default_column) != Some(&Value::Bool(true))
            || updated_ids.is_empty()
        {
            return Ok(());
        }
        let ids: Vec<String> = updated_ids.iter().map(Uuid::to_string).collect();
        let query = Map::from_iter([(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": ids }),
        )]);
        let mut select = columns(self.group_by);
        select.extend(columns(&["_id", "projectId"]));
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

/// A row's value in a column that makes its group: an empty one is none.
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

    #[test]
    fn rows_are_grouped_by_project_and_by_the_group_columns() {
        let plain = ProjectDefaultRow::new("isDefault");
        assert_eq!(
            plain.group_of(&row(json!({ "projectId": "p", "scope": "a" }))),
            Some(("p".to_string(), Vec::new()))
        );
        assert_eq!(plain.group_of(&row(json!({ "scope": "a" }))), None);

        let by_scope = ProjectDefaultRow::new("isDefault").per(&["scope"]);
        for empty in [json!(null), json!("")] {
            assert_eq!(
                by_scope.group_of(&row(json!({ "projectId": "p", "scope": empty }))),
                Some(("p".to_string(), vec![None]))
            );
        }
        let scoped = by_scope.group_of(&row(json!({
            "projectId": { "_type": "ObjectID", "value": "p" },
            "scope": "host:1",
        })));
        assert_eq!(
            scoped,
            Some(("p".to_string(), vec![Some("host:1".to_string())]))
        );
    }

    #[test]
    fn a_groups_defaults_are_the_rows_of_its_project_and_columns() {
        let by_scope = ProjectDefaultRow::new("isDefault").per(&["scope"]);
        assert_eq!(
            Value::Object(by_scope.defaults_of(&("p".to_string(), vec![None]))),
            json!({ "projectId": "p", "scope": { "_type": "IsNull" }, "isDefault": true })
        );
        assert_eq!(
            Value::Object(
                by_scope.defaults_of(&("p".to_string(), vec![Some("host:1".to_string())]))
            ),
            json!({ "projectId": "p", "scope": "host:1", "isDefault": true })
        );
    }
}
