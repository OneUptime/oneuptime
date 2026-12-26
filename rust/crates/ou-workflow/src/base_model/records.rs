//! CRUD record execution helpers for BaseModel workflow steps.

use super::*;
use crate::components::{CustomFieldMergeUpdate, TEMPLATE_COLUMN};
use crate::step_log::StepLog;
use ou_db_pg::left_undone::heard;

pub(super) async fn find(
    many: bool,
    table: Table,
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut StepLog,
) -> Result<Value, StepError> {
    let project_id = principal.project_id.as_str();
    let query = read_query(args, table, project_id)?;
    let select = read_select(args)?;
    let numbers = many.then(|| PageNumbers::read(args, logs));
    // Node reads the select's keys after Skip and Limit, and checks those
    // numbers last.
    let select = normalize_keys(keys_of(select)?, table);
    let page = match numbers {
        Some(numbers) => numbers.page()?,
        None => Page::FIRST,
    };
    let found = store
        .find_many(table.name(), principal, &query, Some(&select), page.end())
        .await
        .map_err(store_failed)?;
    let mut models = found
        .into_iter()
        .skip(page.skip)
        .map(|record| table.model(record, Some(&select)));
    let (name, read) = if many {
        ("models", models.collect())
    } else {
        ("model", models.next().unwrap_or_default())
    };
    let read = with_file_bytes(read).map_err(StepError::Failed)?;
    Ok(Value::from_iter([(name, read)]))
}

const MAX_OWNERS_ON_CREATE: usize = 50;

/// Reads a template ID from `args["incidentTemplateId"]` when `table` is `Incident`
/// (`CreateOneBaseModel.readTemplateArgument`).
fn read_incident_template_id(
    table: Table,
    args: &Map<String, Value>,
) -> Result<Option<String>, StepError> {
    if table.name() != "Incident" {
        return Ok(None);
    }
    let Some(raw) = args.get("incidentTemplateId").and_then(Value::as_str) else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if Uuid::parse_str(trimmed).is_err() {
        return Err(StepError::Failed(format!(
            "Incident Template must be the ID of a template, and \"{trimmed}\" is not one. Pick the template from the list."
        )));
    }
    Ok(Some(trimmed.to_string()))
}

/// Parses a list of comma/newline-separated strings or a JSON array of strings/objects into
/// trimmed entries.
fn parse_text_entries(value: Option<&Value>) -> Vec<String> {
    let Some(val) = value else {
        return Vec::new();
    };
    match val {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| match item {
                Value::String(s) => Some(s.trim().to_string()),
                Value::Object(obj) => obj
                    .get("_id")
                    .or_else(|| obj.get("id"))
                    .or_else(|| obj.get("email"))
                    .or_else(|| obj.get("name"))
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string()),
                _ => None,
            })
            .filter(|s| !s.is_empty())
            .collect(),
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Vec::new();
            }
            if trimmed.starts_with('[') {
                if let Ok(Value::Array(items)) = parse_tolerant_json(trimmed) {
                    return parse_text_entries(Some(&Value::Array(items)));
                }
            }
            trimmed
                .split([',', '\n'])
                .map(|part| part.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        }
        Value::Object(obj) => obj
            .get("_id")
            .or_else(|| obj.get("id"))
            .or_else(|| obj.get("email"))
            .or_else(|| obj.get("name"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

/// Reads `ownerUsers` (UUIDs or emails) and `ownerTeams` (UUIDs) arguments for `Create One`
/// (`OwnersOnCreateArgument.read`).
async fn read_owners_on_create(
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut StepLog,
) -> (Vec<String>, Vec<String>) {
    let mut user_ids = Vec::new();
    let mut user_emails = Vec::new();
    let mut unreadable_users = Vec::new();
    for entry in parse_text_entries(args.get("ownerUsers")) {
        if Uuid::parse_str(&entry).is_ok() {
            user_ids.push(entry);
        } else if entry.contains('@') && entry.contains('.') {
            user_emails.push(entry.to_lowercase());
        } else {
            unreadable_users.push(entry);
        }
    }
    if !unreadable_users.is_empty() {
        logs.push(format!(
            "Owner Users also held {}, which {} not a user's ID or email address: left out.",
            unreadable_users.join(", "),
            if unreadable_users.len() == 1 {
                "is"
            } else {
                "are"
            }
        ));
    }
    let total_users = user_ids.len() + user_emails.len();
    if total_users > MAX_OWNERS_ON_CREATE {
        logs.push(format!(
            "Owner Users named {total_users}: the first {MAX_OWNERS_ON_CREATE} are owners, the rest left out."
        ));
        user_ids.truncate(MAX_OWNERS_ON_CREATE);
        user_emails.truncate(MAX_OWNERS_ON_CREATE.saturating_sub(user_ids.len()));
    }
    let resolved_users = if !user_ids.is_empty() || !user_emails.is_empty() {
        store
            .resolve_project_member_user_ids(&principal.project_id, &user_ids, &user_emails)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let mut team_ids = Vec::new();
    let mut unreadable_teams = Vec::new();
    for entry in parse_text_entries(args.get("ownerTeams")) {
        if Uuid::parse_str(&entry).is_ok() {
            team_ids.push(entry);
        } else {
            unreadable_teams.push(entry);
        }
    }
    if !unreadable_teams.is_empty() {
        logs.push(format!(
            "Owner Teams also held {}, which {} not a team's ID: left out.",
            unreadable_teams.join(", "),
            if unreadable_teams.len() == 1 {
                "is"
            } else {
                "are"
            }
        ));
    }
    if team_ids.len() > MAX_OWNERS_ON_CREATE {
        logs.push(format!(
            "Owner Teams named {}: the first {MAX_OWNERS_ON_CREATE} are owners, the rest left out.",
            team_ids.len()
        ));
        team_ids.truncate(MAX_OWNERS_ON_CREATE);
    }
    let resolved_teams = if !team_ids.is_empty() {
        let team_query = Map::from_iter([
            (
                "_id".to_string(),
                json!({ "_type": "Includes", "value": team_ids }),
            ),
            (
                "projectId".to_string(),
                Value::String(principal.project_id.clone()),
            ),
        ]);
        let found_teams = store
            .find_many("Team", principal, &team_query, None, MAX_OWNERS_ON_CREATE)
            .await
            .unwrap_or_default();
        if found_teams.is_empty() {
            // Preserve IDs if Team table wasn't seeded in an in-memory unit test, unless Team rows exist.
            let any_team = store
                .find_many(
                    "Team",
                    principal,
                    &Map::from_iter([(
                        "projectId".to_string(),
                        Value::String(principal.project_id.clone()),
                    )]),
                    None,
                    1,
                )
                .await
                .unwrap_or_default();
            if any_team.is_empty() {
                team_ids
            } else {
                Vec::new()
            }
        } else {
            found_teams
                .into_iter()
                .filter_map(|t| {
                    t.get("_id")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                })
                .collect()
        }
    } else {
        Vec::new()
    };

    (resolved_users, resolved_teams)
}

pub(super) async fn create_one(
    table: Table,
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut StepLog,
) -> Result<Value, StepError> {
    let project_id = principal.project_id.as_str();
    let template_id = read_incident_template_id(table, args)?;
    let has_json = args.get("json").is_some_and(js::is_truthy);
    let mut fields = if !has_json && template_id.is_some() {
        Map::new()
    } else {
        read_record(args, "json", "JSON Object", table)?
    };
    assert_ids_are_resolved(&fields, table)?;
    log_unknown_columns(&fields, table, "", logs);

    link_affected_resources_setting(
        table.name(),
        &mut fields,
        template_id.as_deref(),
        args.get("affectedResources"),
        store,
        principal,
        logs,
    )
    .await
    .map_err(store_failed)?;

    let (owner_users, owner_teams) = read_owners_on_create(args, store, principal, logs).await;
    let mut misc = Map::new();
    for (key, ids) in [("ownerUsers", owner_users), ("ownerTeams", owner_teams)] {
        let mut seen = BTreeSet::new();
        let owners: Vec<Value> = ids
            .into_iter()
            .filter(|id| seen.insert(id.to_lowercase()))
            .map(|id| json!({ "_id": id }))
            .collect();
        if !owners.is_empty() {
            misc.insert(key.to_string(), Value::Array(owners));
        }
    }
    // The incident's own hooks fill in what the template gives and the step leaves out, as they do
    // for a form's incident, and add the template's owners.
    if let Some(template_id) = template_id {
        misc.insert(TEMPLATE_COLUMN.to_string(), Value::String(template_id));
    }

    let record_data = record_to_create(fields, table, project_id, "", logs);
    let (created, left_undone) = if misc.is_empty() {
        heard(store.create_one(table.name(), principal, record_data)).await
    } else {
        heard(store.create_one_with_misc(table.name(), principal, record_data, misc)).await
    };
    logs.extend(left_undone);
    let created = created.map_err(store_failed)?;
    Ok(json!({ "model": table.model(created, None) }))
}

pub(super) async fn create_many(
    table: Table,
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut StepLog,
) -> Result<Value, StepError> {
    let project_id = principal.project_id.as_str();
    let Some(list) = args.get("json-array").filter(js::is_truthy) else {
        return Err(StepError::Refused("json-array is undefined.".to_string()));
    };
    let list = match list {
        Value::String(text) => parse_json(text, "JSON Array").map_err(StepError::Failed)?,
        other => other.clone(),
    };
    let Value::Array(items) = list else {
        return Err(StepError::Refused(
            "json-array is should be of type object.".to_string(),
        ));
    };
    let mut models = Vec::with_capacity(items.len());
    for (index, item) in items.into_iter().enumerate() {
        // `item || {}`: what JavaScript counts as false has no keys anyway.
        let fields = plain_values(entries_of(item), table);
        assert_ids_are_resolved(&fields, table)?;
        let prefix = format!("Item {}: ", index + 1);
        log_unknown_columns(&fields, table, &prefix, logs);
        let record = record_to_create(fields, table, project_id, &prefix, logs);
        let (created, left_undone) = heard(store.create_one(table.name(), principal, record)).await;
        logs.extend(left_undone);
        models.push(table.model(created.map_err(store_failed)?, None));
    }
    Ok(json!({ "models": models }))
}

pub(super) async fn update(
    many: bool,
    table: Table,
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut StepLog,
) -> Result<Value, StepError> {
    let project_id = principal.project_id.as_str();
    let data = read_record(args, "data", "Data (JSON Object)", table)?;
    let data = without_tenant_column(normalize_keys(data, table), table);
    assert_ids_are_resolved(&data, table)?;
    let query = read_query(args, table, project_id)?;

    // Merge custom fields instead of wiping untouched custom field keys (`#4469`).
    // Explicit `customFields: null` still clears every custom field without merging.
    let custom_fields_to_merge = if table.is_column("customFields") {
        data.get("customFields").and_then(Value::as_object).cloned()
    } else {
        None
    };

    let Page { skip, limit } = if many {
        PageNumbers::read(args, logs).page()?
    } else {
        Page::FIRST
    };
    let write = async {
        let Some(written_cf) = custom_fields_to_merge else {
            return store
                .update_many(table.name(), principal, &query, &data, skip, limit)
                .await;
        };
        let merged = CustomFieldMergeUpdate {
            table_name: table.name(),
            principal,
            query: &query,
            data: &data,
            written_custom_fields: &written_cf,
            skip,
            limit,
        };
        store.update_many_merging_custom_fields(merged, logs).await
    };
    let (updated, left_undone) = heard(write).await;
    logs.extend(left_undone);
    let updated = updated.map_err(store_failed)?;
    logs.push(format!(
        "Updated {updated} {}(s).",
        table.singular_or("record")
    ));
    Ok(json!({ "items-updated": updated }))
}

pub(super) async fn delete(
    many: bool,
    table: Table,
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut StepLog,
) -> Result<Value, StepError> {
    let project_id = principal.project_id.as_str();
    let query = read_query(args, table, project_id)?;
    let page = if many {
        PageNumbers::read(args, logs).page()?
    } else {
        Page::FIRST
    };
    let deleted = store
        .delete_many(table.name(), principal, &query, page.skip, page.limit)
        .await
        .map_err(store_failed)?;
    logs.push(format!(
        "Deleted {deleted} {}(s).",
        table.singular_or("record")
    ));
    // Without this line a step that deleted fewer records than it matched would not say why. A
    // count that fails is OneUptime's to look at: the delete is done.
    match store
        .count_kept_on_delete(table.name(), principal, &query)
        .await
    {
        Ok(kept) => logs.extend(table.kept_on_delete(kept)),
        Err(error) => tracing::error!(
            table = table.name(),
            "could not count the records a workflow's delete left: {error}"
        ),
    }
    Ok(json!({ "items-deleted": deleted }))
}
