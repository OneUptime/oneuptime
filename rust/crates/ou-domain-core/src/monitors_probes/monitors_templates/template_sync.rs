//! MonitorTemplateAPI sync, link/unlink, and delete-guard handlers.

use super::super::*;
use super::auto_resolve::{
    lookup_auto_provisioned_device_id, resolve_criteria_replaced_records,
    RUN_TEMPLATE_CHANGES_JOB_NAME,
};
use super::monitor_routes::{require_project_template, require_template_target_monitor};
use crate::infra_inventory::pg_service;
use ou_model_hooks::saved_monitor_steps::{complete_steps, WrittenFor};

/// Completes the steps a template gave `monitor`, as every other save of a monitor's steps does:
/// a template names a host or a cluster by its name, and the monitor is tied to its own project's.
async fn complete_steps_from_template(
    state: &CoreDomainState,
    monitor: &mut MonitorRecord,
    stored: Option<&Value>,
) -> Result<(), DomainError> {
    let Some(pool) = state.store.pg_pool() else {
        return Ok(());
    };
    let Some(steps) = monitor.monitor_steps.as_mut() else {
        return Ok(());
    };
    if Some(&*steps) == stored {
        return Ok(());
    }
    let service = pg_service(state, pool);
    let written_for = WrittenFor {
        project_id: Some(&monitor.project_id),
        monitor_type: Some(&monitor.monitor_type),
        stored,
    };
    Ok(complete_steps(&service, steps, written_for).await?)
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
    if let Err(err) = queue.ensure_schema().await {
        tracing::warn!(error = %err, "MonitorTemplate:RunTemplateChanges ensure_schema failed");
    }
    let mut job = EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({
            "jobName": RUN_TEMPLATE_CHANGES_JOB_NAME,
            "data": {
                "projectId": project_id,
                "monitorTemplateChangeId": change_id,
            }
        }),
    );
    job.idempotency_key = Some(format!(
        "monitor-template-change:{}",
        change_id.trim().to_ascii_lowercase()
    ));
    queue.enqueue(&job).await.map_err(|err| {
        DomainError::ServiceUnavailable(format!(
            "Could not queue monitor template change execution: {err}"
        ))
    })?;
    Ok(())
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
    let mut prepared: Vec<(MonitorRecord, Option<Value>)> = Vec::new();
    for mid in &tpl.linked_monitor_ids {
        if let Some(mut mon) = state.store.get_monitor(mid).await? {
            if mon.project_id.eq_ignore_ascii_case(&project_id)
                && reachable_updates.allows_monitor(&mon, &props, update)
            {
                let old_steps = mon.monitor_steps.clone();
                let provenance = lookup_auto_provisioned_device_id(&state, &mon).await;
                apply_template_fields_to_monitor_with_provenance(
                    &tpl,
                    &mut mon,
                    &fields,
                    provenance.as_deref(),
                )?;
                complete_steps_from_template(&state, &mut mon, old_steps.as_ref()).await?;
                prepared.push((mon, old_steps));
            }
        }
    }

    let mut synced = 0usize;
    let mut resolved_incidents = 0usize;
    let mut resolved_alerts = 0usize;
    let template_name = tpl.name.clone();
    for (mon, old_steps) in prepared {
        let new_steps = mon.monitor_steps.clone();
        state.store.upsert_monitor(mon.clone()).await?;
        let (ri, ra) = resolve_criteria_replaced_records(
            &state,
            &mon,
            old_steps.as_ref(),
            new_steps.as_ref(),
            CriteriaReplacedBecause::SyncedFromTemplate,
            &template_name,
        )
        .await;
        resolved_incidents += ri;
        resolved_alerts += ra;
        synced += 1;
    }
    tpl.last_synced_at_ms = Some(state.now_ms());
    state.store.upsert_monitor_template(tpl).await?;
    let mut out = Map::new();
    out.insert("totalLinkedMonitors".to_string(), json!(total_linked));
    out.insert("syncedMonitors".to_string(), json!(synced));
    if resolved_incidents > 0 {
        out.insert(
            "resolvedIncidentCount".to_string(),
            json!(resolved_incidents),
        );
    }
    if resolved_alerts > 0 {
        out.insert("resolvedAlertCount".to_string(), json!(resolved_alerts));
    }
    Ok(Json(Value::Object(out)))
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
    let tpl = require_project_template(&state, &props, &project_id, &tid).await?;
    let update = DatabaseRequestType::Update;
    let mut mon =
        require_template_target_monitor(&state, &props, update, &project_id, &mid).await?;
    if !mon
        .monitor_template_id
        .as_deref()
        .is_some_and(|linked| linked.eq_ignore_ascii_case(&tid))
    {
        return Err(DomainError::BadData(MONITOR_NOT_LINKED_MESSAGE.to_string()));
    }
    let old_steps = mon.monitor_steps.clone();
    let provenance = lookup_auto_provisioned_device_id(&state, &mon).await;
    apply_template_fields_to_monitor_with_provenance(
        &tpl,
        &mut mon,
        &fields,
        provenance.as_deref(),
    )?;
    complete_steps_from_template(&state, &mut mon, old_steps.as_ref()).await?;
    let new_steps = mon.monitor_steps.clone();
    state.store.upsert_monitor(mon.clone()).await?;
    let (resolved_incidents, resolved_alerts) = resolve_criteria_replaced_records(
        &state,
        &mon,
        old_steps.as_ref(),
        new_steps.as_ref(),
        CriteriaReplacedBecause::SyncedFromTemplate,
        &tpl.name,
    )
    .await;
    let mut out = Map::new();
    if resolved_incidents > 0 {
        out.insert(
            "resolvedIncidentCount".to_string(),
            json!(resolved_incidents),
        );
    }
    if resolved_alerts > 0 {
        out.insert("resolvedAlertCount".to_string(), json!(resolved_alerts));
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
    let mut mon =
        require_template_target_monitor(&state, &props, update, &project_id, &mid).await?;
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
    let mut resolved_incidents = 0usize;
    let mut resolved_alerts = 0usize;
    let outcome = if already_linked && !apply_settings {
        "unchanged"
    } else {
        if !tpl
            .linked_monitor_ids
            .iter()
            .any(|id| id.eq_ignore_ascii_case(&mid))
        {
            tpl.linked_monitor_ids.push(mid.clone());
        }
        mon.monitor_template_id = Some(tid.clone());
        let old_steps = mon.monitor_steps.clone();
        if apply_settings {
            let default_fields: Vec<String> = crate::monitors_parity::DEFAULT_TEMPLATE_SYNC_FIELDS
                .iter()
                .map(|s| (*s).to_string())
                .collect();
            let provenance = lookup_auto_provisioned_device_id(&state, &mon).await;
            apply_template_fields_to_monitor_with_provenance(
                &tpl,
                &mut mon,
                &default_fields,
                provenance.as_deref(),
            )?;
            complete_steps_from_template(&state, &mut mon, old_steps.as_ref()).await?;
        }
        let template_name = tpl.name.clone();
        let new_steps = mon.monitor_steps.clone();
        state.store.upsert_monitor_template(tpl).await?;
        state.store.upsert_monitor(mon.clone()).await?;
        if apply_settings {
            let (ri, ra) = resolve_criteria_replaced_records(
                &state,
                &mon,
                old_steps.as_ref(),
                new_steps.as_ref(),
                CriteriaReplacedBecause::LinkedToTemplate,
                &template_name,
            )
            .await;
            resolved_incidents = ri;
            resolved_alerts = ra;
        }
        "changed"
    };
    Ok(Json(json!({
        "outcome": outcome,
        "resolvedIncidentCount": resolved_incidents,
        "resolvedAlertCount": resolved_alerts,
    })))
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
    let mut mon =
        require_template_target_monitor(&state, &props, update, &project_id, &mid).await?;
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
    let old_steps = mon.monitor_steps.clone();
    let is_clearing = clear_settings && has_monitor_criteria(mon.monitor_steps.as_ref());
    if is_clearing {
        if let Some(steps) = mon.monitor_steps.as_ref() {
            mon.monitor_steps = Some(clear_monitor_criteria(steps));
        }
    }
    tpl.linked_monitor_ids
        .retain(|id| !id.eq_ignore_ascii_case(&mid));
    mon.monitor_template_id = None;
    let template_name = tpl.name.clone();
    let new_steps = mon.monitor_steps.clone();
    state.store.upsert_monitor_template(tpl).await?;
    state.store.upsert_monitor(mon.clone()).await?;
    let (resolved_incidents, resolved_alerts) = if is_clearing {
        resolve_criteria_replaced_records(
            &state,
            &mon,
            old_steps.as_ref(),
            new_steps.as_ref(),
            CriteriaReplacedBecause::ClearedOnUnlink,
            &template_name,
        )
        .await
    } else {
        (0, 0)
    };
    Ok(Json(json!({
        "outcome": "changed",
        "resolvedIncidentCount": resolved_incidents,
        "resolvedAlertCount": resolved_alerts,
    })))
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
