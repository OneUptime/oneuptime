//! MonitorTemplateAPI sync, link/unlink, and delete-guard handlers.

use super::super::*;
use super::monitor_routes::{require_project_template, require_template_target_monitor};
use crate::monitor_lifecycle::{
    asked_targets, lay_template_patch_over_monitor, template_fields_patch,
};
use ou_model_hooks::monitor_of_template::Targets;
use ou_model_hooks::monitor_template_change::{
    stamp_policies_on_template, within_criteria_change, ResolvedRecords,
};
use ou_workers::executors::monitors::queue_template_change;

/// What a link brings of its template beside the template: the monitor's labels, custom fields,
/// name, description and owners stay its own (`MonitorTemplateService.linkMonitorOnce`).
const LINKED_TEMPLATE_FIELDS: [&str; 3] = [
    "monitorSteps",
    "monitoringInterval",
    "minimumProbeAgreement",
];

/// Reads `"autoProvisionedNetworkDeviceId"` from PostgreSQL `"Monitor"` when backed by Postgres,
/// falling back to `mon.network_device_id` on in-memory stores. One that cannot be read ends the
/// sync: taken for none, a device's monitor would be written the template's address.
pub(super) async fn lookup_auto_provisioned_device_id(
    state: &CoreDomainState,
    mon: &MonitorRecord,
) -> Result<Option<String>, DomainError> {
    let Some(pool) = state.store.pg_pool() else {
        return Ok(mon.network_device_id.clone());
    };
    let Ok(monitor_uuid) = Uuid::parse_str(&mon.id) else {
        return Ok(None);
    };
    let device: Option<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "autoProvisionedNetworkDeviceId"
           FROM "Monitor"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(monitor_uuid)
    .fetch_optional(pool)
    .await
    .map_err(|err| DomainError::Internal(format!("reading a monitor's device: {err}")))?;
    Ok(device.flatten().map(|id| id.to_string()))
}

/// Writes each monitor's patch as the caller, all in one change of template, which the monitors'
/// own hooks know. Says how many it wrote, and what those hooks resolved.
async fn write_monitors(
    state: &CoreDomainState,
    caller: &InteractionProps,
    project_id: &str,
    (because, template_name): (CriteriaReplacedBecause, &str),
    writes: Vec<(MonitorRecord, Map<String, Value>)>,
) -> Result<(u64, ResolvedRecords), DomainError> {
    let Some(pool) = state.store.pg_pool() else {
        let mut written = 0;
        for (mut monitor, patch) in writes {
            lay_template_patch_over_monitor(&mut monitor, &patch);
            state.store.upsert_monitor(monitor).await?;
            written += 1;
        }
        return Ok((written, ResolvedRecords::default()));
    };
    let table = find_table("Monitor")
        .ok_or_else(|| DomainError::Internal("Monitor table missing from schema.".to_string()))?;
    let props = enrich_props_for_project(pool, caller, project_id).await?;
    let service = pg_service_for_monitors(state, pool);
    let writes = async {
        let mut written = 0;
        for (monitor, patch) in writes {
            let id = Uuid::parse_str(&monitor.id)
                .map_err(|_| DomainError::Internal("A monitor has no valid id.".to_string()))?;
            written += service
                .update_one_by_id(table, id, patch, None, &props)
                .await?;
        }
        Ok::<u64, DomainError>(written)
    };
    let (written, resolved) = within_criteria_change(because, template_name, writes).await;
    Ok((written?, resolved))
}

/// [`write_monitors`] of one monitor, which its caller must be able to change.
async fn write_monitor(
    state: &CoreDomainState,
    caller: &InteractionProps,
    change: (CriteriaReplacedBecause, &str),
    monitor: MonitorRecord,
    patch: Map<String, Value>,
) -> Result<ResolvedRecords, DomainError> {
    let project_id = monitor.project_id.clone();
    let writes = vec![(monitor, patch)];
    let (written, resolved) = write_monitors(state, caller, &project_id, change, writes).await?;
    if written == 0 {
        return Err(DomainError::BadData(
            MONITOR_TEMPLATE_MONITOR_UNREACHABLE_MESSAGE.to_string(),
        ));
    }
    Ok(resolved)
}

/// Says on the alert policies of a template that every monitor runs it as it is now
/// (`stampPolicyTemplateSync`). What was asked for is done by then, so a failure is only logged.
async fn stamp_policies_of_synced_template(
    state: &CoreDomainState,
    template: &MonitorTemplateRecord,
) {
    let (Some(pool), Ok(project_id), Ok(template_id)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&template.project_id),
        Uuid::parse_str(&template.id),
    ) else {
        return;
    };
    if let Err(error) = stamp_policies_on_template(pool, project_id, template_id, None).await {
        tracing::warn!(%template_id, %error, "could not say that a template's policies are synced");
    }
}

/// Enqueues `MonitorTemplate:RunTemplateChanges` onto PostgreSQL `ou_jobs` (`QueueName::Worker`)
/// whenever a `MonitorTemplateChange` row is created or retried (`#14423` Finding 3).
pub(in super::super) async fn enqueue_run_template_changes(
    state: &CoreDomainState,
    project_id: &str,
    change_id: &str,
) -> Result<(), DomainError> {
    let Some(pool) = state.store.pg_pool() else {
        return Ok(());
    };
    let queue = PgJobQueue::new(pool.clone());
    queue_template_change(&queue, project_id, change_id)
        .await
        .map_err(|err| {
            DomainError::ServiceUnavailable(format!(
                "Could not queue monitor template change execution: {err}"
            ))
        })
}

pub(in super::super) async fn template_sync_linked(
    State(state): State<Arc<CoreDomainState>>,
    Path(template_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let tid = parse_uuid(&template_id, "Invalid monitorTemplateId.")?;
    let payload = if body.is_empty() {
        Map::new()
    } else {
        parse_json_object(&body)?
    };
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_server_product_is_on(&state, ProductKey::Monitors).await?;
    assert_credential_can_write(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let fields = parse_template_sync_fields(&payload)?;
    let targets = asked_targets(&payload);
    let mut tpl = require_project_template(&state, &props, &project_id, &tid).await?;
    let total_linked = tpl.linked_monitor_ids.len();
    let update = DatabaseRequestType::Update;
    let reachable_updates = if total_linked > 0 {
        check_model_permissions(&MONITOR, &props, update)?;
        reachable_record_ids(
            &state,
            &props,
            &project_id,
            "Monitor",
            update,
            Some(&tpl.linked_monitor_ids),
        )
        .await?
    } else {
        ReachableIds::All
    };

    // Validate and materialize every monitor update before persisting any row
    // (matches Node `MonitorTemplateService.syncLinkedMonitors`).
    let mut writes = Vec::new();
    for mid in &tpl.linked_monitor_ids {
        if let Some(mon) = state.store.get_monitor(mid).await? {
            if mon.project_id.eq_ignore_ascii_case(&project_id)
                && reachable_updates.allows_monitor(&mon, &props, update)
            {
                let provenance = lookup_auto_provisioned_device_id(&state, &mon).await?;
                let patch =
                    template_fields_patch(&tpl, &mon, &fields, provenance.as_deref(), targets)?;
                if !patch.is_empty() {
                    writes.push((mon, patch));
                }
            }
        }
    }

    let change = (
        CriteriaReplacedBecause::SyncedFromTemplate,
        tpl.name.as_str(),
    );
    let (synced, resolved) = write_monitors(&state, &props, &project_id, change, writes).await?;
    if synced > 0 && usize::try_from(synced).is_ok_and(|synced| synced == total_linked) {
        stamp_policies_of_synced_template(&state, &tpl).await;
    }
    if state.store.pg_pool().is_none() {
        tpl.last_synced_at_ms = Some(state.now_ms());
        state.store.upsert_monitor_template(tpl).await?;
    }
    let mut out = Map::new();
    out.insert("totalLinkedMonitors".to_string(), json!(total_linked));
    out.insert("syncedMonitors".to_string(), json!(synced));
    say_what_was_resolved(&mut out, resolved);
    Ok(Json(Value::Object(out)))
}

fn say_what_was_resolved(answer: &mut Map<String, Value>, resolved: ResolvedRecords) {
    for (key, count) in [
        ("resolvedIncidentCount", resolved.incidents),
        ("resolvedAlertCount", resolved.alerts),
    ] {
        if count > 0 {
            answer.insert(key.to_string(), json!(count));
        }
    }
}

pub(in super::super) async fn template_sync_one(
    State(state): State<Arc<CoreDomainState>>,
    Path((template_id, monitor_id)): Path<(String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let tid = parse_uuid(&template_id, "Invalid monitorTemplateId.")?;
    let mid = parse_uuid(&monitor_id, "Invalid monitorId.")?;
    let payload = if body.is_empty() {
        Map::new()
    } else {
        parse_json_object(&body)?
    };
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_server_product_is_on(&state, ProductKey::Monitors).await?;
    assert_credential_can_write(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let fields = parse_template_sync_fields(&payload)?;
    let targets = asked_targets(&payload);
    let tpl = require_project_template(&state, &props, &project_id, &tid).await?;
    let update = DatabaseRequestType::Update;
    let mon = require_template_target_monitor(&state, &props, update, &project_id, &mid).await?;
    if !mon
        .monitor_template_id
        .as_deref()
        .is_some_and(|linked| linked.eq_ignore_ascii_case(&tid))
    {
        return Err(DomainError::BadData(MONITOR_NOT_LINKED_MESSAGE.to_string()));
    }
    let provenance = lookup_auto_provisioned_device_id(&state, &mon).await?;
    let patch = template_fields_patch(&tpl, &mon, &fields, provenance.as_deref(), targets)?;
    let mut out = Map::new();
    if !patch.is_empty() {
        let change = (
            CriteriaReplacedBecause::SyncedFromTemplate,
            tpl.name.as_str(),
        );
        let resolved = write_monitor(&state, &props, change, mon, patch).await?;
        say_what_was_resolved(&mut out, resolved);
    }
    Ok(Json(Value::Object(out)))
}

pub(in super::super) async fn template_link_monitor(
    State(state): State<Arc<CoreDomainState>>,
    Path((template_id, monitor_id)): Path<(String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let tid = parse_uuid(&template_id, "Invalid monitorTemplateId.")?;
    let mid = parse_uuid(&monitor_id, "Invalid monitorId.")?;
    let payload = if body.is_empty() {
        Map::new()
    } else {
        parse_json_object(&body)?
    };
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_server_product_is_on(&state, ProductKey::Monitors).await?;
    assert_credential_can_write(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let mut tpl = require_project_template(&state, &props, &project_id, &tid).await?;
    let update = DatabaseRequestType::Update;
    let mon = require_template_target_monitor(&state, &props, update, &project_id, &mid).await?;
    if !tpl.monitor_type.is_empty()
        && !mon.monitor_type.is_empty()
        && !tpl.monitor_type.eq_ignore_ascii_case(&mon.monitor_type)
    {
        return Err(DomainError::BadData(format!(
            "This monitor's type is {}, and this template's type is {}. Only monitors of the template's type can be linked to it.",
            mon.monitor_type, tpl.monitor_type
        )));
    }
    let already_linked = mon
        .monitor_template_id
        .as_deref()
        .is_some_and(|linked| linked.eq_ignore_ascii_case(&tid));
    let apply_settings = payload
        .get("applyTemplateSettings")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut patch = Map::new();
    if !already_linked {
        patch.insert("monitorTemplateId".to_string(), json!(tid));
    }
    if apply_settings {
        let provenance = lookup_auto_provisioned_device_id(&state, &mon).await?;
        // A monitor that comes to a template brings what it watches.
        let settings = template_fields_patch(
            &tpl,
            &mon,
            &LINKED_TEMPLATE_FIELDS,
            provenance.as_deref(),
            Targets::OfTheMonitor,
        )?;
        patch.extend(settings);
    }
    if patch.is_empty() {
        return Ok(outcome_of_change("unchanged", ResolvedRecords::default()));
    }
    let because = if already_linked {
        CriteriaReplacedBecause::SyncedFromTemplate
    } else {
        CriteriaReplacedBecause::LinkedToTemplate
    };
    let change = (because, tpl.name.as_str());
    let resolved = write_monitor(&state, &props, change, mon, patch).await?;
    if state.store.pg_pool().is_none() && !already_linked {
        tpl.linked_monitor_ids.push(mid);
        state.store.upsert_monitor_template(tpl).await?;
    }
    Ok(outcome_of_change("changed", resolved))
}

fn outcome_of_change(outcome: &str, resolved: ResolvedRecords) -> Json<Value> {
    Json(json!({
        "outcome": outcome,
        "resolvedIncidentCount": resolved.incidents,
        "resolvedAlertCount": resolved.alerts,
    }))
}

pub(in super::super) async fn template_unlink_monitor(
    State(state): State<Arc<CoreDomainState>>,
    Path((template_id, monitor_id)): Path<(String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let tid = parse_uuid(&template_id, "Invalid monitorTemplateId.")?;
    let mid = parse_uuid(&monitor_id, "Invalid monitorId.")?;
    let payload = if body.is_empty() {
        Map::new()
    } else {
        parse_json_object(&body)?
    };
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_server_product_is_on(&state, ProductKey::Monitors).await?;
    assert_credential_can_write(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let mut tpl = require_project_template(&state, &props, &project_id, &tid).await?;
    let update = DatabaseRequestType::Update;
    let mon = require_template_target_monitor(&state, &props, update, &project_id, &mid).await?;
    // Unlinking from another template must not cut the monitor loose from
    // its own (Node's `MonitorTemplateService.unlinkMonitor`).
    if !mon
        .monitor_template_id
        .as_deref()
        .is_some_and(|linked| linked.eq_ignore_ascii_case(&tid))
    {
        return Err(DomainError::BadData(MONITOR_NOT_LINKED_MESSAGE.to_string()));
    }
    let clear_settings = payload
        .get("clearTemplateSettings")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut patch = Map::from_iter([("monitorTemplateId".to_string(), Value::Null)]);
    if let Some(steps) = mon.monitor_steps.as_ref() {
        if clear_settings && has_monitor_criteria(Some(steps)) {
            patch.insert("monitorSteps".to_string(), clear_monitor_criteria(steps));
        }
    }
    let change = (CriteriaReplacedBecause::ClearedOnUnlink, tpl.name.as_str());
    let resolved = write_monitor(&state, &props, change, mon, patch).await?;
    if state.store.pg_pool().is_none() {
        tpl.linked_monitor_ids
            .retain(|id| !id.eq_ignore_ascii_case(&mid));
        state.store.upsert_monitor_template(tpl).await?;
    }
    Ok(outcome_of_change("changed", resolved))
}

/// Validates `deleteTemplateWhenDone` permission (table-level and per-record label/`Owned`
/// reach) and blocking alert policy / auto-import rule references (`#16543`, `#16555`).
pub(in super::super) async fn assert_can_delete_template_when_done(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
    template_id: &str,
) -> Result<(), DomainError> {
    refused_as(
        check_table_level_permissions(&MONITOR_TEMPLATE, props, DatabaseRequestType::Delete),
        DELETE_TEMPLATE_WHEN_DONE_REFUSED_MESSAGE,
    )?;
    if let Some(tpl) = state
        .store
        .get_monitor_template(template_id)
        .await?
        .filter(|t| t.project_id.eq_ignore_ascii_case(project_id))
    {
        let can_delete = caller_can_reach_record(
            state,
            props,
            project_id,
            RecordReachTarget {
                table_name: "MonitorTemplate",
                record_id: &tpl.id,
                op: DatabaseRequestType::Delete,
                fallback_model: &MONITOR_TEMPLATE,
                fallback_label_ids: &tpl.label_ids,
            },
        )
        .await?;
        if !can_delete {
            return Err(DomainError::NotAuthorized(
                DELETE_TEMPLATE_WHEN_DONE_REFUSED_MESSAGE.to_string(),
            ));
        }
    }
    let (policies, rules) = state
        .store
        .list_template_blocking_references(project_id, template_id)
        .await?;
    if !policies.is_empty() {
        let preview: String = policies
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        return Err(DomainError::BadData(format!(
            "This monitor template cannot be deleted because it is used by network alert policies ({preview})."
        )));
    }
    if !rules.is_empty() {
        let preview: String = rules.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
        return Err(DomainError::BadData(format!(
            "This monitor template cannot be deleted because it is used by auto import rules ({preview})."
        )));
    }
    Ok(())
}
