//! What a network alert policy must say to be saved (`NetworkAlertPolicyService.onBeforeCreate`,
//! `onBeforeUpdate`): sites, roles and labels its project has, and a monitor template for
//! network devices that nothing else makes monitors from, picked by somebody who may create
//! monitors.
//!
//! The engine knows a policy's monitors by their device and their template. A policy that shared
//! its template with an auto-import rule took the rule's monitors for its own, paused them when
//! it was turned off and deleted them when a device left its scope (#17187).

use super::NormalizedAlertPolicyScope;
use crate::network_rules::{is_valid_uuid, root_no_hooks, MONITOR_TEMPLATE_KEYS};
use ou_config::js;
use ou_db_pg::table_permission::{
    check_table_level_block_permissions, check_table_level_permissions, MONITOR,
};
use ou_db_pg::{
    find_table, relation_id, CreateBy, DatabaseRequestType, DbError, HookContext, InteractionProps,
    PgRow, UpdateBy,
};
use ou_model_hooks::service_references::check_template_read_by_caller;
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use uuid::Uuid;

const NOT_FOUND: &str = "Monitor Template not found.";

/// The lists of a scope and what a refusal calls a record of each.
const SCOPE_LISTS: [(&str, &str); 3] = [
    ("siteIds", "Network Site"),
    ("networkDeviceRoleIds", "Network Device Role"),
    ("labelIds", "Label"),
];

fn refused<T>(message: impl Into<String>) -> Result<T, DbError> {
    Err(DbError::BadData(message.into()))
}

/// Judges a new policy, and tidies its name and its scope.
pub(super) async fn check_create(
    ctx: HookContext<'_>,
    create_by: &mut CreateBy,
) -> Result<(), DbError> {
    let project = create_by
        .data
        .get("projectId")
        .and_then(relation_id::read)
        .or_else(|| create_by.props.normalized_tenant_id());
    let Some(project) = project else {
        return refused("Project ID is required to create a network alert policy.");
    };
    trim_name(&mut create_by.data)?;
    let scope = read_scope(&mut create_by.data)?;
    check_scope(
        ctx,
        &scope,
        &NormalizedAlertPolicyScope::default(),
        &project,
    )
    .await?;
    let template = written_template(&create_by.data)?;
    check_template(ctx, &template, &project, &HashSet::new()).await?;
    check_caller(ctx, Some(&template), &project, &create_by.props).await
}

/// Judges what an update leaves each policy it writes with, when it changes which devices the
/// policy covers or the monitors it makes: its scope, its template, or turning it on.
pub(super) async fn check_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    if update_by.data.contains_key("name") {
        trim_name(&mut update_by.data)?;
    }
    let scope = match update_by.data.contains_key("scope") {
        true => Some(read_scope(&mut update_by.data)?),
        false => None,
    };
    let is_template_written = MONITOR_TEMPLATE_KEYS
        .iter()
        .any(|key| update_by.data.contains_key(*key));
    let is_turned_on = update_by.data.get("isEnabled") == Some(&Value::Bool(true));
    if scope.is_none() && !is_template_written && !is_turned_on {
        return Ok(());
    }
    let select: Map<String, Value> = ["_id", "projectId", "scope", "monitorTemplateId"]
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect();
    let policies = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let written: HashSet<String> = policies
        .iter()
        .filter_map(|row| id_in(row, "_id"))
        .collect();
    for policy in &policies {
        let Some(project) = id_in(policy, "projectId") else {
            continue;
        };
        if let Some(scope) = &scope {
            // What the policy covers already is not judged again: the form sends the whole
            // scope, and a site can be deleted while a policy names it.
            let held = NormalizedAlertPolicyScope::from_json(policy.get("scope"));
            check_scope(ctx, scope, &held, &project).await?;
        }
        let template = if is_template_written {
            let template = written_template(&update_by.data)?;
            check_template(ctx, &template, &project, &written).await?;
            Some(template)
        } else if is_turned_on {
            id_in(policy, "monitorTemplateId")
        } else {
            continue;
        };
        check_caller(ctx, template.as_deref(), &project, &update_by.props).await?;
    }
    Ok(())
}

fn id_in(row: &PgRow, column: &str) -> Option<String> {
    row.get(column).and_then(relation_id::read)
}

/// A name is unique in a project, and "Stores " is "Stores".
fn trim_name(data: &mut PgRow) -> Result<(), DbError> {
    let name = data.get("name").and_then(Value::as_str).map(js::trim);
    match name.filter(|name| !name.is_empty()) {
        Some(name) => {
            let name = Value::String(name.to_string());
            data.insert("name".to_string(), name);
            Ok(())
        }
        None => refused("Name is required."),
    }
}

/// The template a write names.
fn written_template(data: &PgRow) -> Result<String, DbError> {
    match relation_id::read_consistent(data, MONITOR_TEMPLATE_KEYS, "Monitor Template")? {
        Some(template) => Ok(template),
        None => refused("Monitor Template is required."),
    }
}

/// The scope a write sends, saved in the one form the engine reads. What is no id is refused
/// before: a list left empty covers every device of the project.
fn read_scope(data: &mut PgRow) -> Result<NormalizedAlertPolicyScope, DbError> {
    let sent = data.get("scope");
    for (list, subject) in SCOPE_LISTS {
        let ids = match sent.and_then(|scope| scope.get(list)) {
            Some(Value::Array(ids)) => ids.as_slice(),
            Some(id) => std::slice::from_ref(id),
            None => &[],
        };
        for id in ids.iter().filter_map(relation_id::read) {
            let id = js::trim(&id);
            if !id.is_empty() && !is_valid_uuid(id) {
                return refused(format!("\"{id}\" is not a valid {subject} ID."));
            }
        }
    }
    let scope = NormalizedAlertPolicyScope::from_json(sent);
    data.insert("scope".to_string(), scope.to_json());
    Ok(scope)
}

/// The rows of `table` a query finds, read as OneUptime.
async fn find(
    ctx: HookContext<'_>,
    table: &str,
    query: Value,
    column: &str,
) -> Result<Vec<PgRow>, DbError> {
    let table = find_table(table)
        .ok_or_else(|| DbError::Database(format!("No table is named {table}.")))?;
    let select =
        Map::from_iter(["_id", column].map(|column| (column.to_string(), Value::Bool(true))));
    let found = ctx
        .service
        .find_by(
            table,
            query.as_object().cloned().unwrap_or_default(),
            Some(&select),
            None,
            0,
            LIMIT_MAX,
            &root_no_hooks(),
            false,
        )
        .await?;
    Ok(found.rows)
}

/// The scope is JSON, so no foreign key holds its ids: one pasted from another project made a
/// policy that covered no device, without a word (`assertScopeIdsBelongToProject`).
async fn check_scope(
    ctx: HookContext<'_>,
    scope: &NormalizedAlertPolicyScope,
    held: &NormalizedAlertPolicyScope,
    project: &str,
) -> Result<(), DbError> {
    for (table, subject, ids, held) in [
        (
            "NetworkSite",
            "Network Site",
            &scope.site_ids,
            &held.site_ids,
        ),
        (
            "NetworkDeviceRole",
            "Network Device Role",
            &scope.role_ids,
            &held.role_ids,
        ),
        ("Label", "Label", &scope.label_ids, &held.label_ids),
    ] {
        let introduced: Vec<String> = ids
            .iter()
            .filter(|id| !held.contains(id))
            .map(Uuid::to_string)
            .collect();
        if introduced.is_empty() {
            continue;
        }
        let ids = json!({ "_type": "Includes", "value": introduced });
        let query = json!({ "_id": ids, "projectId": project });
        let found: HashSet<String> = find(ctx, table, query, "_id")
            .await?
            .iter()
            .filter_map(|row| id_in(row, "_id"))
            .collect();
        if let Some(missing) = introduced.iter().find(|id| !found.contains(*id)) {
            return refused(format!(
                "{subject} {missing} does not belong to this project."
            ));
        }
    }
    Ok(())
}

/// The template is one of the project's for network devices, and neither another policy nor an
/// auto-import rule makes monitors from it (`assertMonitorTemplateBelongsToProject`,
/// `assertMonitorTemplateIsUnclaimed`). `written` are the policies the update writes.
async fn check_template(
    ctx: HookContext<'_>,
    template: &str,
    project: &str,
    written: &HashSet<String>,
) -> Result<(), DbError> {
    let query = json!({ "_id": template, "projectId": project });
    let found = find(ctx, "MonitorTemplate", query, "monitorType").await?;
    let Some(row) = found.first() else {
        return refused(NOT_FOUND);
    };
    if row.get("monitorType").and_then(Value::as_str) != Some("Network Device") {
        return refused("Monitor Template must be a Network Device monitor template.");
    }
    let query = json!({ "projectId": project, "monitorTemplateId": template });
    let is_another = |policy: &PgRow| id_in(policy, "_id").is_none_or(|id| !written.contains(&id));
    if find(ctx, "NetworkAlertPolicy", query.clone(), "_id")
        .await?
        .iter()
        .any(is_another)
    {
        return refused("Another alert policy already uses this Monitor Template.");
    }
    if !find(ctx, "NetworkDeviceAutoImportRule", query, "_id")
        .await?
        .is_empty()
    {
        return refused(
            "This Monitor Template is used by an auto-import rule; pick a different template.",
        );
    }
    Ok(())
}

/// A policy makes monitors, which are billed, as OneUptime itself: whoever gives it a template
/// or turns it on may create monitors and may read the template
/// (`assertCallerMayProvisionFromTemplate`).
async fn check_caller(
    ctx: HookContext<'_>,
    template: Option<&str>,
    project: &str,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    check_table_level_permissions(&MONITOR, props, DatabaseRequestType::Create)?;
    check_table_level_block_permissions(&MONITOR, props, DatabaseRequestType::Create)?;
    let Some(template) = template else {
        return Ok(());
    };
    check_template_read_by_caller(
        ctx.service,
        "MonitorTemplate",
        template,
        project,
        props,
        NOT_FOUND,
    )
    .await
}
