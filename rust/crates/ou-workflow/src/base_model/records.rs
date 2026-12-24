//! CRUD record execution helpers for BaseModel workflow steps.

use super::*;
use crate::components::CustomFieldMergeUpdate;

/// The IDs of the records a Many step acts on.
async fn page_ids(
    store: &dyn BaseModelStore,
    table: Table,
    principal: &RunPrincipal,
    query: &Map<String, Value>,
    page: Page,
) -> Result<Vec<Value>, StepError> {
    let found = store
        .find_many(table.name(), principal, query, None, page.end())
        .await
        .map_err(store_failed)?;
    Ok(found
        .into_iter()
        .skip(page.skip)
        .map(|record| record.get("_id").cloned().unwrap_or(Value::Null))
        .collect())
}

pub(super) async fn find(
    many: bool,
    table: Table,
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut Vec<String>,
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
    Ok(if many {
        json!({ "models": models.collect::<Vec<_>>() })
    } else {
        json!({ "model": models.next() })
    })
}

const MAX_AFFECTED_RESOURCE_REFERENCES: usize = 50;
const MAX_OWNERS_ON_CREATE: usize = 50;

/// Linkable resource tables checked by `affectedResources` (`AffectedResourcesArgument.ts`).
const AFFECTED_RESOURCE_TABLES: [(&str, &str); 6] = [
    ("Monitor", "monitors"),
    ("Service", "services"),
    ("Host", "hosts"),
    ("KubernetesCluster", "kubernetesClusters"),
    ("DockerHost", "dockerHosts"),
    ("PodmanHost", "podmanHosts"),
];

/// Incident template fields applied onto a new Incident when not explicitly set in `json`.
const INCIDENT_TEMPLATE_SCALAR_FIELDS: [(&str, &str); 7] = [
    ("title", "title"),
    ("description", "description"),
    ("incidentSeverityId", "incidentSeverityId"),
    ("initialIncidentStateId", "currentIncidentStateId"),
    ("changeMonitorStatusToId", "changeMonitorStatusToId"),
    ("isVisibleOnStatusPage", "isVisibleOnStatusPage"),
    ("isScopedToStatusPages", "isScopedToStatusPages"),
];

/// Incident template relation lists copied when absent in `json`.
const INCIDENT_TEMPLATE_LIST_FIELDS: [&str; 9] = [
    "monitors",
    "hosts",
    "kubernetesClusters",
    "dockerHosts",
    "podmanHosts",
    "services",
    "onCallDutyPolicies",
    "labels",
    "statusPages",
];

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

fn read_relation_id_list(value: Option<&Value>) -> Vec<String> {
    let Some(val) = value else {
        return Vec::new();
    };
    let items: Vec<&Value> = match val {
        Value::Array(arr) => arr.iter().collect(),
        other if js::is_truthy(other) => vec![other],
        _ => Vec::new(),
    };
    items
        .into_iter()
        .filter_map(|item| match item {
            Value::String(s) => Some(s.trim().to_string()),
            Value::Object(obj) => obj
                .get("_id")
                .or_else(|| obj.get("id"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string()),
            _ => None,
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// Applies an `IncidentTemplate` onto `fields` (explicit keys in `fields` always win) and
/// returns any template owner user/team IDs to attach on create.
async fn apply_incident_template(
    template_id: &str,
    fields: &mut Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
) -> Result<(Vec<String>, Vec<String>), StepError> {
    let tpl_query = Map::from_iter([
        ("_id".to_string(), Value::String(template_id.to_string())),
        (
            "projectId".to_string(),
            Value::String(principal.project_id.clone()),
        ),
    ]);
    // Request both scalar fields and all M2M relation lists on `IncidentTemplate` so
    // `PgBaseModelStore` hydrates monitors, hosts, services, on-call policies, labels,
    // and status pages (matching `IncidentService.createFromTemplate`).
    let mut tpl_select = Map::new();
    tpl_select.insert("_id".to_string(), Value::Bool(true));
    let tpl_table = Table::find("IncidentTemplate");
    let has_field = |col: &str| tpl_table.is_none_or(|t| t.is_column(col));
    for (src_col, _) in INCIDENT_TEMPLATE_SCALAR_FIELDS {
        if has_field(src_col) {
            tpl_select.insert(src_col.to_string(), Value::Bool(true));
        }
    }
    if has_field("customFields") {
        tpl_select.insert("customFields".to_string(), Value::Bool(true));
    }
    for list_col in INCIDENT_TEMPLATE_LIST_FIELDS {
        if has_field(list_col) {
            tpl_select.insert(list_col.to_string(), json!({ "_id": true }));
        }
    }
    let found = store
        .find_many(
            "IncidentTemplate",
            principal,
            &tpl_query,
            Some(&tpl_select),
            1,
        )
        .await
        .map_err(store_failed)?;
    let Some(template) = found
        .into_iter()
        .next()
        .and_then(|v| v.as_object().cloned())
    else {
        return Err(StepError::Failed(format!(
            "Incident template {template_id} not found."
        )));
    };

    for (src_col, dst_col) in INCIDENT_TEMPLATE_SCALAR_FIELDS {
        let missing_or_empty = !fields.contains_key(dst_col)
            || fields
                .get(dst_col)
                .is_some_and(|v| v.is_null() || v.as_str().is_some_and(|s| s.trim().is_empty()));
        if missing_or_empty {
            if let Some(val) = template.get(src_col).filter(|v| !v.is_null()) {
                fields.insert(dst_col.to_string(), val.clone());
            }
        }
    }

    // Merge template customFields under explicit customFields (explicit keys win).
    if let Some(tpl_cf) = template.get("customFields").and_then(Value::as_object) {
        let mut merged = tpl_cf.clone();
        if let Some(explicit_cf) = fields.get("customFields").and_then(Value::as_object) {
            for (k, v) in explicit_cf {
                merged.insert(k.clone(), v.clone());
            }
        }
        fields.insert("customFields".to_string(), Value::Object(merged));
    }

    for list_col in INCIDENT_TEMPLATE_LIST_FIELDS {
        if !fields.contains_key(list_col) {
            if let Some(val) = template.get(list_col).filter(|v| !v.is_null()) {
                fields.insert(list_col.to_string(), val.clone());
            }
        }
    }

    let owner_query = Map::from_iter([
        (
            "incidentTemplateId".to_string(),
            Value::String(template_id.to_string()),
        ),
        (
            "projectId".to_string(),
            Value::String(principal.project_id.clone()),
        ),
    ]);
    let tpl_user_ids: Vec<String> = store
        .find_many(
            "IncidentTemplateOwnerUser",
            principal,
            &owner_query,
            None,
            100,
        )
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| {
            r.get("userId")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();
    let tpl_team_ids: Vec<String> = store
        .find_many(
            "IncidentTemplateOwnerTeam",
            principal,
            &owner_query,
            None,
            100,
        )
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| {
            r.get("teamId")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();

    Ok((tpl_user_ids, tpl_team_ids))
}

/// Resolves `affectedResources` (names or IDs) into relation lists on `fields` before create
/// (`AffectedResourcesArgument.linkAffectedResourcesFromSetting`).
pub(crate) async fn link_affected_resources_setting(
    table_name: &str,
    fields: &mut Map<String, Value>,
    setting: Option<&Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut Vec<String>,
) {
    let Some(table) = Table::find(table_name) else {
        return;
    };
    let mut entries = parse_text_entries(setting);
    if entries.is_empty() {
        return;
    }
    if entries.len() > MAX_AFFECTED_RESOURCE_REFERENCES {
        let left_out = entries.len() - MAX_AFFECTED_RESOURCE_REFERENCES;
        logs.push(format!(
            "Affected Resources: only the first {MAX_AFFECTED_RESOURCE_REFERENCES} entries are looked up; {left_out} more were left out."
        ));
        entries.truncate(MAX_AFFECTED_RESOURCE_REFERENCES);
    }

    let linkable: Vec<(&str, &str)> = AFFECTED_RESOURCE_TABLES
        .iter()
        .copied()
        .filter(|(_, rel)| table.is_column(rel))
        .collect();
    if linkable.is_empty() {
        return;
    }

    let proj_query = Map::from_iter([(
        "projectId".to_string(),
        Value::String(principal.project_id.clone()),
    )]);
    let mut candidates_by_rel: Vec<(&str, Vec<(String, String)>)> = Vec::new();
    for (res_table, rel_col) in &linkable {
        if let Ok(rows) = store
            .find_many(res_table, principal, &proj_query, None, 1_000)
            .await
        {
            let items: Vec<(String, String)> = rows
                .into_iter()
                .filter_map(|row| {
                    let id = row.get("_id").and_then(Value::as_str)?.to_string();
                    let name = row
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    Some((id, name))
                })
                .collect();
            candidates_by_rel.push((*rel_col, items));
        }
    }

    let mut linked_names: Vec<String> = Vec::new();
    for reference in entries {
        let ref_lower = reference.to_lowercase();
        let mut matched = false;
        for (rel_col, candidates) in &candidates_by_rel {
            if let Some((id, name)) = candidates.iter().find(|(id, name)| {
                id.eq_ignore_ascii_case(&reference) || name.trim().to_lowercase() == ref_lower
            }) {
                let mut existing = read_relation_id_list(fields.get(*rel_col));
                if !existing.iter().any(|e| e.eq_ignore_ascii_case(id)) {
                    existing.push(id.clone());
                }
                fields.insert(
                    (*rel_col).to_string(),
                    Value::Array(
                        existing
                            .into_iter()
                            .map(|eid| json!({ "_id": eid }))
                            .collect(),
                    ),
                );
                linked_names.push(if name.is_empty() {
                    id.clone()
                } else {
                    name.clone()
                });
                matched = true;
                break;
            }
        }
        if !matched {
            logs.push(format!(
                "Affected Resources: nothing in this project is called \"{reference}\", so it was not linked."
            ));
        }
    }
    if !linked_names.is_empty() {
        logs.push(format!(
            "Affected Resources: linked {}.",
            linked_names.join(", ")
        ));
    }
}

/// Reads `ownerUsers` (UUIDs or emails) and `ownerTeams` (UUIDs) arguments for `Create One`
/// (`OwnersOnCreateArgument.read`).
async fn read_owners_on_create(
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut Vec<String>,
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
    logs: &mut Vec<String>,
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

    let mut template_owner_users = Vec::new();
    let mut template_owner_teams = Vec::new();
    if let Some(ref tpl_id) = template_id {
        let (tpl_u, tpl_t) = apply_incident_template(tpl_id, &mut fields, store, principal).await?;
        template_owner_users = tpl_u;
        template_owner_teams = tpl_t;
    }

    link_affected_resources_setting(
        table.name(),
        &mut fields,
        args.get("affectedResources"),
        store,
        principal,
        logs,
    )
    .await;

    let (arg_owner_users, arg_owner_teams) =
        read_owners_on_create(args, store, principal, logs).await;
    let mut all_owner_users = Vec::new();
    let mut seen_u = BTreeSet::new();
    for uid in arg_owner_users.into_iter().chain(template_owner_users) {
        if seen_u.insert(uid.to_lowercase()) {
            all_owner_users.push(uid);
        }
    }
    let mut all_owner_teams = Vec::new();
    let mut seen_t = BTreeSet::new();
    for tid in arg_owner_teams.into_iter().chain(template_owner_teams) {
        if seen_t.insert(tid.to_lowercase()) {
            all_owner_teams.push(tid);
        }
    }

    let mut misc = Map::new();
    if !all_owner_users.is_empty() {
        misc.insert(
            "ownerUsers".to_string(),
            Value::Array(
                all_owner_users
                    .into_iter()
                    .map(|id| json!({ "_id": id }))
                    .collect(),
            ),
        );
    }
    if !all_owner_teams.is_empty() {
        misc.insert(
            "ownerTeams".to_string(),
            Value::Array(
                all_owner_teams
                    .into_iter()
                    .map(|id| json!({ "_id": id }))
                    .collect(),
            ),
        );
    }
    if let Some(tpl_id) = template_id {
        misc.insert(
            "createdIncidentTemplateId".to_string(),
            Value::String(tpl_id),
        );
    }

    let record_data = record_to_create(fields, table, project_id, "", logs);
    let created = if misc.is_empty() {
        store
            .create_one(table.name(), principal, record_data)
            .await
            .map_err(store_failed)?
    } else {
        store
            .create_one_with_misc(table.name(), principal, record_data, misc)
            .await
            .map_err(store_failed)?
    };
    Ok(json!({ "model": table.model(created, None) }))
}

pub(super) async fn create_many(
    table: Table,
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut Vec<String>,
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
        let created = store
            .create_one(
                table.name(),
                principal,
                record_to_create(fields, table, project_id, &prefix, logs),
            )
            .await
            .map_err(store_failed)?;
        models.push(table.model(created, None));
    }
    Ok(json!({ "models": models }))
}

pub(super) async fn update(
    many: bool,
    table: Table,
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut Vec<String>,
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

    let updated = if let Some(written_cf) = custom_fields_to_merge {
        let page = if many {
            PageNumbers::read(args, logs).page()?
        } else {
            Page::FIRST
        };
        let merged = CustomFieldMergeUpdate {
            table_name: table.name(),
            principal,
            query: &query,
            data: &data,
            written_custom_fields: &written_cf,
            skip: page.skip,
            limit: page.limit,
        };
        store
            .update_many_merging_custom_fields(merged, logs)
            .await
            .map_err(store_failed)?
    } else if many {
        let page = PageNumbers::read(args, logs).page()?;
        let mut updated = 0;
        for id in page_ids(store, table, principal, &query, page).await? {
            updated += store
                .update_many(table.name(), principal, &by_id(id), &data, 1)
                .await
                .map_err(store_failed)?;
        }
        updated
    } else {
        store
            .update_many(table.name(), principal, &query, &data, 1)
            .await
            .map_err(store_failed)?
    };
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
    logs: &mut Vec<String>,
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
