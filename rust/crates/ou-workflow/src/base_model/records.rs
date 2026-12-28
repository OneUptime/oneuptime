//! CRUD record execution helpers for BaseModel workflow steps.

use super::*;
use crate::components::{CustomFieldMergeUpdate, NamedMembers, TEMPLATE_COLUMN};
use crate::domain_steps::{quoted_entries, read_id_list, PageIdList, MAX_QUOTED_ENTRIES};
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
    let read_limit = if page.limit == 0 { 0 } else { page.end() };
    let found = store
        .find_many(table.name(), principal, &query, Some(&select), read_limit)
        .await
        .map_err(store_failed)?;
    let mut models = found
        .into_iter()
        .skip(page.skip)
        .take(page.limit)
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

/// Reads the setting `name` for owners: IDs and, for people, email addresses. The run's log says
/// what in it is neither, and that it names too many.
fn read_owner_setting(
    name: &str,
    value: Option<&Value>,
    takes_emails: bool,
    logs: &mut StepLog,
) -> PageIdList {
    let mut named = read_id_list(value, takes_emails);
    if !named.unreadable.is_empty() {
        let held = quoted_entries(&named.unreadable, MAX_QUOTED_ENTRIES);
        let are = if named.unreadable.len() == 1 {
            "is"
        } else {
            "are"
        };
        let what = if takes_emails {
            "a user's ID or email address"
        } else {
            "a team's ID"
        };
        logs.push(format!(
            "{name} also held {held}, which {are} not {what}: left out."
        ));
    }
    let count = named.ids.len() + named.emails.len();
    if count > MAX_OWNERS_ON_CREATE {
        logs.push(format!(
            "{name} named {count}: the first {MAX_OWNERS_ON_CREATE} are owners, the rest left out."
        ));
        named.ids.truncate(MAX_OWNERS_ON_CREATE);
        let room = MAX_OWNERS_ON_CREATE - named.ids.len();
        named.emails.truncate(room);
    }
    named
}

/// The members and the teams of the project that Owner Users and Owner Teams name, by their IDs
/// (`OwnersOnCreateArgument.read`). The run's log names everybody else they hold.
async fn read_owners_on_create(
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut StepLog,
) -> Result<(Vec<String>, Vec<String>), StepError> {
    let project = &principal.project_id;
    let people = read_owner_setting("Owner Users", args.get("ownerUsers"), true, logs);
    let teams = read_owner_setting("Owner Teams", args.get("ownerTeams"), false, logs).ids;

    let mut members = NamedMembers::default();
    if !(people.ids.is_empty() && people.emails.is_empty()) {
        members = store
            .resolve_project_member_user_ids(project, &people.ids, &people.emails)
            .await
            .map_err(store_failed)?;
    }
    let mut found = Vec::new();
    if !teams.is_empty() {
        let query = Map::from_iter([
            (
                "_id".to_string(),
                json!({ "_type": "Includes", "value": teams }),
            ),
            ("projectId".to_string(), json!(project)),
        ]);
        found = store
            .find_many("Team", principal, &query, None, teams.len())
            .await
            .map_err(store_failed)?;
    }
    let is_found = |id: &String| {
        let mut ids = found.iter().filter_map(|team| team.get("_id")?.as_str());
        ids.any(|found| found.eq_ignore_ascii_case(id))
    };
    let (teams, unknown_teams): (Vec<String>, Vec<String>) = teams.into_iter().partition(is_found);

    for (nobody, left_out) in [
        (
            "Owner Users: no member of this project has the ID or email address",
            members.unknown,
        ),
        (
            "Owner Teams: no team of this project has the ID",
            unknown_teams,
        ),
    ] {
        if !left_out.is_empty() {
            let left_out = quoted_entries(&left_out, left_out.len());
            logs.push(format!("{nobody} {left_out}: left out."));
        }
    }
    Ok((members.user_ids, teams))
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

    let (owner_users, owner_teams) = read_owners_on_create(args, store, principal, logs).await?;
    let mut misc = Map::new();
    for (key, ids) in [("ownerUsers", owner_users), ("ownerTeams", owner_teams)] {
        if !ids.is_empty() {
            misc.insert(key.to_string(), json!(ids));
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
    let (deleted, left_undone) =
        heard(store.delete_many(table.name(), principal, &query, page.skip, page.limit)).await;
    logs.extend(left_undone);
    let deleted = deleted.map_err(store_failed)?;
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
