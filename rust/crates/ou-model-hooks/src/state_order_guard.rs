//! The server half of `state_order`, as Node's `StateOrderGuard`
//! (`Common/Server/Utils/Database/StateOrderGuard.ts`) runs it around a create, an update, a
//! move and a delete of a state, a monitor status, a severity or a postmortem or case status,
//! so a project's lists keep meaning what OneUptime reads them as:
//!
//! - a row created without a place goes where its list wants a new one - just above the
//!   resolved state, just above the offline status - and the rows from there down step aside
//!   for it (Node's `ListOrderMaintainer.placeOnCreate`);
//! - a signed-in create, update or move that would put the built-in states of a path out of
//!   order is refused, with why;
//! - a signed-in delete that would take away the last row of a built-in kind is refused, with
//!   why, and so is an update that would take its mark off;
//! - a signed-in create or update that would mark a second row of a built-in kind of a path is
//!   refused, with the one that has the mark.
//!
//! OneUptime's own writes (root) are trusted, and only get the placement. Each table's hooks
//! call these with their list's definition (`state_order::STATE_LISTS`).
//!
//! `PgService` doesn't keep a drag-ordered list's numbers yet (Node's `ListOrderMaintainer`),
//! so the rows a placed create steps aside are written here: `before_create` works them out,
//! and `make_room` writes them once the row is saved, before the rest of `onCreateSuccess`, as
//! Node's create does.

use crate::state_order::{self, StateListBuiltIn, StateListDefinition, StateListRow};
use ou_db_pg::list_order::{self, ListOrderChange, ListOrderItem, SortOrder};
use ou_db_pg::metadata::list_order_spec;
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, HookContext, InteractionProps, MovedRow, PgRow, UpdateBy,
};
use ou_wire::LIMIT_MAX;
use serde_json::{Map, Value};
use sqlx::PgPool;

/// Stands in for the id of the state a create is about to save (`__new-state-row__`).
const NEW_STATE_ROW_ID: &str = "__new-state-row__";

/// Stands in for it as its list's numbers read it (`__new-list-order-row__`).
const NEW_LIST_ROW_ID: &str = "__new-list-order-row__";

/// Where a create the server placed went (`ListOrderCreatePlan`, of a row placed by the
/// server): the rows of its list that step aside for it once it is saved.
#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    /// The list's number column.
    pub column: &'static str,
    /// The rows that step aside, each with its new number.
    pub sibling_changes: Vec<ListOrderChange>,
}

/// OneUptime, reading or writing without the table's hooks (`isRoot`, `ignoreHooks`).
fn bookkeeping() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

fn columns(names: impl IntoIterator<Item = &'static str>) -> Map<String, Value> {
    names
        .into_iter()
        .map(|name| (name.to_string(), Value::Bool(true)))
        .collect()
}

fn text(row: &PgRow, column: &str) -> Option<String> {
    match row.get(column) {
        Some(Value::String(text)) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

/// Node's `StateOrderGuard.loadRows`: every row of one project's list, with its name, place
/// and flags, read as OneUptime.
pub async fn load_rows(
    ctx: HookContext<'_>,
    definition: &StateListDefinition,
    project_id: &str,
) -> Result<Vec<StateListRow>, DbError> {
    let select = columns(
        ["_id", "name", "createdAt", definition.order_column]
            .into_iter()
            .chain(definition.built_ins.iter().map(|built_in| built_in.flag)),
    );
    let query = Map::from_iter([("projectId".to_string(), Value::from(project_id))]);
    let sort = Map::from_iter([(definition.order_column.to_string(), Value::from("ASC"))]);
    let found = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&select),
            Some(&sort),
            0,
            LIMIT_MAX,
            &bookkeeping(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .iter()
        .map(|row| state_order::to_state_list_row(definition, row))
        .collect())
}

/// Refuses the save or the move that makes `before` into `after` when it takes the mark off the
/// last row of a built-in kind, marks a second one of a path, or puts the built-in rows of a path
/// out of order.
fn refuse_change(
    definition: &StateListDefinition,
    before: &[StateListRow],
    after: &[StateListRow],
) -> Result<(), DbError> {
    let refusal = if let Some(last) = state_order::last_of_a_kind(definition, before, after) {
        state_order::unmark_refusal_message(definition, &last)
    } else if let Some(marked) = state_order::second_of_a_kind(definition, before, after) {
        state_order::second_refusal_message(&marked)
    } else if let Some(violation) =
        state_order::order_violation_introduced(definition, before, after)
    {
        state_order::order_violation_message(definition, &violation)
    } else {
        return Ok(());
    };
    Err(DbError::BadData(refusal))
}

/// Node's `StateOrderGuard.beforeCreate`: a row with no place is given the place its list
/// wants for a new one, and a signed-in create of a built-in row that would be the second of its
/// kind, or put the path out of order, is refused. The placement, when the server picked the
/// row's place, is for `make_room` once the row is saved.
pub async fn before_create(
    ctx: HookContext<'_>,
    definition: &StateListDefinition,
    create_by: &mut CreateBy,
) -> Result<Option<Placement>, DbError> {
    let Some(project_id) = text(&create_by.data, "projectId") else {
        let singular = Some(ctx.table.singular_name).filter(|name| !name.is_empty());
        return Err(DbError::BadData(format!(
            "{} projectId is required",
            singular.unwrap_or("Item")
        )));
    };
    let mut new_row = state_order::to_state_list_row(definition, &create_by.data);
    let needs_place = new_row.order.is_none() && definition.insert_above_flag.is_some();
    let changes_the_path =
        definition.keeps_built_in_order && !create_by.props.is_root && !new_row.flags.is_empty();
    if !needs_place && !changes_the_path {
        return Ok(None);
    }
    let rows = load_rows(ctx, definition, &project_id).await?;
    let mut placement = None;
    let settings = list_order_spec(ctx.table.table_name).filter(|spec| !spec.is_numbered_list);
    if let (true, Some(value), Some(spec)) = (
        needs_place,
        state_order::insert_value(definition, &rows),
        settings,
    ) {
        create_by
            .data
            .insert(spec.column.to_string(), crate::js::number_value(value));
        new_row.order = Some(value);
        let sort_order = SortOrder::from_descending(spec.descending);
        let siblings: Vec<ListOrderItem> = rows.iter().map(StateListRow::item).collect();
        placement = Some(Placement {
            column: spec.column,
            sibling_changes: list_order::collision_changes(
                &siblings,
                NEW_LIST_ROW_ID,
                None,
                Some(value),
                sort_order,
            ),
        });
    }
    if changes_the_path {
        if new_row.id.is_empty() {
            new_row.id = NEW_STATE_ROW_ID.to_string();
        }
        let after = state_order::rows_after_create(&rows, &new_row, placement.is_some());
        refuse_change(definition, &rows, &after)?;
    }
    Ok(placement)
}

/// Node's `ListOrderMaintainer.writeChanges`: each row of `table_name` given its new number
/// in `column`, as bookkeeping rather than an edit of the row - one statement a row, with its
/// `updatedAt` moved on, and no hook, audit entry, workflow or live update for it
/// (`updateColumnsByIdWithoutHooks`).
async fn write_changes(
    pool: &PgPool,
    table_name: &str,
    column: &str,
    changes: &[ListOrderChange],
) -> Result<(), sqlx::Error> {
    let statement = format!(
        "UPDATE \"{table_name}\" SET \"{column}\" = $1, \"updatedAt\" = CURRENT_TIMESTAMP WHERE \"_id\" = $2::uuid"
    );
    for change in changes {
        // `table_name` and `column` come from static table descriptors; values are bound.
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .bind(change.value)
            .bind(&change.id)
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// Node's `applyListOrderCreatePlan`, for a row `before_create` placed: now that it is saved,
/// the rows in its way step aside - written as bookkeeping, never failing the create, which
/// already happened. A list left with a shared number still shows every row.
pub async fn make_room(pool: Option<&PgPool>, table_name: &str, placement: &Placement) {
    if placement.sibling_changes.is_empty() {
        return;
    }
    let written = match pool {
        Some(pool) => write_changes(
            pool,
            table_name,
            placement.column,
            &placement.sibling_changes,
        )
        .await
        .map_err(|error| error.to_string()),
        None => Err("there is no database to write to".to_string()),
    };
    if let Err(error) = written {
        let message =
            format!("Could not make room in the {table_name} order for a new row: {error}");
        tracing::error!("{message}");
    }
}

/// The ids of `rows` by project, in the order they were read (`StateOrderGuard.byProject`).
fn by_project(rows: &[PgRow]) -> Vec<(String, Vec<String>)> {
    let mut projects: Vec<(String, Vec<String>)> = Vec::new();
    let read = rows
        .iter()
        .filter_map(|row| Some((text(row, "projectId")?, text(row, "_id")?)));
    for (project_id, id) in read {
        match projects
            .iter_mut()
            .find(|(project, _)| *project == project_id)
        {
            Some((_, ids)) => ids.push(id),
            None => projects.push((project_id, vec![id])),
        }
    }
    projects
}

/// Node's `StateOrderGuard.beforeUpdate`: a signed-in update that moves a row of a path, or
/// changes which built-in it is, is refused when it would put the built-in rows out of order,
/// leave the list without a row of a built-in kind, or give a path a second one. Every other
/// update costs nothing extra.
pub async fn before_update(
    ctx: HookContext<'_>,
    definition: &StateListDefinition,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    if update_by.props.is_root {
        return Ok(());
    }
    let moves_row =
        definition.keeps_built_in_order && update_by.data.contains_key(definition.order_column);
    let changed_flags: Vec<StateListBuiltIn> = definition
        .built_ins
        .iter()
        .filter(|built_in| update_by.data.contains_key(built_in.flag))
        .copied()
        .collect();
    if !moves_row && changed_flags.is_empty() {
        return Ok(());
    }
    let targets = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &columns(["_id", "projectId"]))
        .await?;
    let changes = &update_by.data;
    for (project_id, ids) in by_project(&targets) {
        let before = load_rows(ctx, definition, &project_id).await?;
        let mut after = before.clone();
        for id in &ids {
            if moves_row {
                after =
                    state_order::rows_after_move(&after, id, changes.get(definition.order_column));
            }
            for row in after.iter_mut().filter(|row| row.id == *id) {
                let flags_before = std::mem::take(&mut row.flags);
                row.flags = definition
                    .built_ins
                    .iter()
                    .filter(|built_in| {
                        if changed_flags.contains(built_in) {
                            changes.get(built_in.flag) == Some(&Value::Bool(true))
                        } else {
                            flags_before.contains(&built_in.flag)
                        }
                    })
                    .map(|built_in| built_in.flag)
                    .collect();
            }
        }
        refuse_change(definition, &before, &after)?;
    }
    Ok(())
}

/// Node's `StateOrderGuard.beforeMove`: a signed-in move in a path's list, about to be
/// written, is refused when the list as the move renumbers it - `changed_rows` - would put the
/// built-in rows out of order.
pub async fn before_move(
    ctx: HookContext<'_>,
    definition: &StateListDefinition,
    changed_rows: &[MovedRow],
    props: &InteractionProps,
) -> Result<(), DbError> {
    if !definition.keeps_built_in_order || props.is_root || changed_rows.is_empty() {
        return Ok(());
    }
    let Some(project_id) = props.tenant_id.clone().filter(|id| !id.is_empty()) else {
        return Err(DbError::BadData("Project ID is required.".to_string()));
    };
    let before = load_rows(ctx, definition, &project_id).await?;
    let changed: Vec<(String, f64)> = changed_rows
        .iter()
        .map(|row| (row.id.clone(), row.order as f64))
        .collect();
    let after = state_order::rows_after_renumbering(&before, &changed);
    refuse_change(definition, &before, &after)
}

/// Node's `StateOrderGuard.beforeDelete`: a signed-in delete that would take away the last
/// row of a built-in kind is refused - a project always has somewhere for a new incident to
/// start, and somewhere for a resolved one to go.
pub async fn before_delete(
    ctx: HookContext<'_>,
    definition: &StateListDefinition,
    delete_by: &mut DeleteBy,
) -> Result<(), DbError> {
    if definition.built_ins.is_empty() || delete_by.props.is_root {
        return Ok(());
    }
    let targets = ctx
        .service
        .find_rows_and_hold_delete_to_them(ctx.table, delete_by, &columns(["_id", "projectId"]))
        .await?;
    for (project_id, ids) in by_project(&targets) {
        let before = load_rows(ctx, definition, &project_id).await?;
        let mut after = before.clone();
        after.retain(|row| !ids.contains(&row.id));
        if let Some(last) = state_order::last_of_a_kind(definition, &before, &after) {
            let refusal = state_order::delete_refusal_message(definition, &last);
            return Err(DbError::BadData(refusal));
        }
    }
    Ok(())
}
