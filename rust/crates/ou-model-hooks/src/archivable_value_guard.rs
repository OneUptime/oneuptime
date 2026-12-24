//! The server half of `archivable_values`, as Node's `ArchivableValueGuard`
//! (`Common/Server/Utils/Database/ArchivableValueGuard.ts`) runs it around a create and an
//! update of a value made in a project - a person's, an API key's, Terraform's, a workflow's:
//!
//! - a value OneUptime moves records into is never archived, and an archived value never
//!   becomes one: refused, with why;
//! - a project keeps at least one severity that is not archived;
//! - a new value named like an archived one is refused with where to unarchive it, instead of
//!   a bare "already exists".
//!
//! OneUptime's own writes (root) are trusted. Unarchiving is never refused. Each table's hooks
//! call these with their kind's definition (`archivable_values::ARCHIVABLE_VALUES`).

use crate::archivable_values::{
    self, archive_protection_reason, archive_refusal, is_archived_value, trimmed_name,
    ArchivableValueDefinition, ARCHIVED_COLUMN,
};
use crate::js;
use ou_db_pg::{relation_id, CreateBy, DbError, HookContext, InteractionProps, PgRow, UpdateBy};
use ou_wire::LIMIT_PER_PROJECT;
use serde_json::{json, Map, Value};

/// Stands in for the id of a value a create is about to save: never a live one yet.
const NEW_VALUE_ID: &str = "__new-value__";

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

/// A row's id (`getRowId`), as a row read from the database holds it: its `_id`, or nothing.
fn row_id(row: &PgRow) -> String {
    text(row, "_id").unwrap_or_default()
}

/// Node's `ArchivableValueGuard.getArchivedNamesakeRefusal`: why a value may not take the name
/// an archived value of its kind has - where to unarchive that one instead.
pub fn archived_namesake_refusal(definition: &ArchivableValueDefinition, name: &str) -> String {
    format!(
        "An archived {} is already called \"{}\". Unarchive it in {}, or choose another name.",
        definition.singular,
        js::trim(name),
        definition.settings_path,
    )
}

/// Node's `QueryHelper.findWithSameText`: a text column holding `text` without the spaces around
/// it, whatever the case of either - none of its characters read as a wildcard.
pub(crate) fn same_text(text: &str) -> Value {
    let mut glob = String::with_capacity(text.len());
    for c in js::trim(text).chars() {
        if matches!(c, '\\' | '*' | '?') {
            glob.push('\\');
        }
        glob.push(c);
    }
    json!({"_type": "Wildcard", "value": glob})
}

/// Node's `ArchivableValueGuard.beforeCreate`: a name an archived value of the project already
/// has is answered with where to unarchive it, and a value created archived is held to the
/// rules of one archived later.
pub async fn before_create(
    ctx: HookContext<'_>,
    definition: &ArchivableValueDefinition,
    create_by: &CreateBy,
) -> Result<(), DbError> {
    if create_by.props.is_root {
        return Ok(());
    }
    let record = &create_by.data;
    let tenant = create_by
        .props
        .tenant_id
        .clone()
        .filter(|id| !id.is_empty());
    let Some(project_id) = tenant.or_else(|| text(record, "projectId")) else {
        return Ok(());
    };
    if let Some(Value::String(name)) = record.get("name") {
        let name = js::trim(name);
        if !name.is_empty() {
            let query = Map::from_iter([
                ("projectId".to_string(), Value::from(project_id.as_str())),
                ("name".to_string(), same_text(name)),
                (ARCHIVED_COLUMN.to_string(), Value::Bool(true)),
            ]);
            let namesakes = ctx
                .service
                .find_by(
                    ctx.table,
                    query,
                    Some(&columns(["_id"])),
                    None,
                    0,
                    1,
                    &InteractionProps::root(),
                    false,
                )
                .await?;
            if let Some(namesake) = namesakes.rows.first() {
                // Node's NameTakenException: the name is taken by an archived value - named where
                // the caller may read it (`NameTakenBy.getHolder`) - and nothing was written.
                let holder = namesake.get("_id").and_then(relation_id::read);
                return Err(DbError::NameTaken {
                    message: archived_namesake_refusal(definition, name),
                    key_columns: Vec::new(),
                    constraint: None,
                    taken_by: Some(Box::new(
                        ctx.service
                            .taken_by(ctx.table, holder.as_deref(), true, &create_by.props)
                            .await,
                    )),
                });
            }
        }
    }
    if !is_archived_value(record) {
        return Ok(());
    }
    let live = match definition.keeps_one_live_reason {
        Some(_) => live_ids(ctx, &project_id).await?,
        None => Vec::new(),
    };
    match archive_refusal(definition, std::slice::from_ref(record), &live, |_| {
        NEW_VALUE_ID.to_string()
    }) {
        Some(refusal) => Err(DbError::BadData(refusal)),
        None => Ok(()),
    }
}

/// Node's `ArchivableValueGuard.beforeUpdate`: an update that archives values, or makes a
/// value one OneUptime relies on, is refused when it would archive a protected value, leave a
/// project without a live value of a kind it keeps one of, or protect an archived one. Every
/// other update costs nothing extra.
pub async fn before_update(
    ctx: HookContext<'_>,
    definition: &ArchivableValueDefinition,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    if update_by.props.is_root {
        return Ok(());
    }
    let archived_change = update_by.data.get(ARCHIVED_COLUMN).cloned();
    let archives = archived_change == Some(Value::Bool(true));
    let unarchives = archived_change == Some(Value::Bool(false));
    let protects = definition.protections.iter().any(|protection| {
        update_by.data.get(protection.column) == Some(&Value::Bool(protection.value))
    });
    if !archives && !(protects && !unarchives) {
        return Ok(());
    }
    let protection_columns = archivable_values::protection_columns(definition);
    let select = columns(
        ["_id", "name", "projectId", ARCHIVED_COLUMN]
            .into_iter()
            .chain(protection_columns.iter().copied()),
    );
    let rows = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let changes = &update_by.data;
    // Each row as the update leaves it.
    let rows_after: Vec<PgRow> = rows
        .iter()
        .map(|row| {
            let mut after = Map::from_iter([("_id".to_string(), Value::from(row_id(row)))]);
            let kept = ["name", "projectId", ARCHIVED_COLUMN]
                .into_iter()
                .filter_map(|column| Some((column.to_string(), row.get(column)?.clone())));
            after.extend(kept);
            let protected = protection_columns.iter().filter_map(|column| {
                let source = if changes.contains_key(*column) {
                    changes
                } else {
                    row
                };
                Some((column.to_string(), source.get(*column)?.clone()))
            });
            after.extend(protected);
            if archives {
                after.insert(ARCHIVED_COLUMN.to_string(), Value::Bool(true));
            }
            after
        })
        .collect();
    if !archives {
        // A value made one OneUptime relies on must not stay archived.
        let archived_protected = rows_after.iter().find(|row| {
            is_archived_value(row) && archive_protection_reason(definition, row).is_some()
        });
        return match archived_protected {
            Some(row) => {
                let subject = trimmed_name(row).map_or_else(
                    || format!("This {}", definition.singular),
                    |name| format!("\"{name}\""),
                );
                Err(DbError::BadData(format!(
                    "{subject} is archived. Unarchive it first: OneUptime moves records into this one, so it can't stay archived."
                )))
            }
            None => Ok(()),
        };
    }
    // Archiving: only the rows the update really turns are judged.
    let turning: Vec<String> = rows
        .iter()
        .filter(|row| !is_archived_value(row))
        .map(row_id)
        .collect();
    let mut by_project: Vec<(String, Vec<PgRow>)> = Vec::new();
    for row in rows_after
        .into_iter()
        .filter(|row| turning.contains(&row_id(row)))
    {
        let project = text(&row, "projectId").unwrap_or_default();
        match by_project.iter_mut().find(|(key, _)| *key == project) {
            Some((_, project_rows)) => project_rows.push(row),
            None => by_project.push((project, vec![row])),
        }
    }
    for (project, project_rows) in by_project {
        // Read only for a kind a project keeps one of: the rule reads nothing else.
        let live = match definition.keeps_one_live_reason {
            Some(_) if !project.is_empty() => live_ids(ctx, &project).await?,
            _ => Vec::new(),
        };
        if let Some(refusal) = archive_refusal(definition, &project_rows, &live, row_id) {
            return Err(DbError::BadData(refusal));
        }
    }
    Ok(())
}

/// Node's `ArchivableValueGuard.getLiveIds`: the ids of the project's values that are not
/// archived.
pub async fn live_ids(ctx: HookContext<'_>, project_id: &str) -> Result<Vec<String>, DbError> {
    let query = Map::from_iter([
        ("projectId".to_string(), Value::from(project_id)),
        (ARCHIVED_COLUMN.to_string(), Value::Bool(false)),
    ]);
    let found = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&columns(["_id"])),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found.rows.iter().map(row_id).collect())
}
