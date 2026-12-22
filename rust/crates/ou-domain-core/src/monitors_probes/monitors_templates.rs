//! MonitorAPI, MonitorTemplateAPI, and MonitorTemplateChangeAPI handlers.

use super::*;

// ============================================================================
// MonitorAPI Handlers
// ============================================================================

/// The project's monitor `monitor_id`, as `op` with `props` reaches it: the
/// monitors table as Node's ORM asks it of the caller, then the monitor's
/// labels. One the caller does not reach is refused with `NOT_THIS_PROJECTS_DATA_MESSAGE`
/// (`#13942`), or `custom_not_found` when a route uses a specific 400 message.
pub(super) async fn require_project_monitor(
    state: &CoreDomainState,
    props: &InteractionProps,
    op: DatabaseRequestType,
    project_id: &str,
    monitor_id: &str,
) -> Result<MonitorRecord, DomainError> {
    check_model_permissions(&MONITOR, props, op)?;
    state
        .store
        .get_monitor(monitor_id)
        .await?
        .filter(|m| {
            m.project_id.eq_ignore_ascii_case(project_id)
                && may_reach_record(&MONITOR, props, op, &m.label_ids)
        })
        .ok_or_else(|| DomainError::NotAuthorized(NOT_THIS_PROJECTS_DATA_MESSAGE.to_string()))
}

/// Same as [`require_project_monitor`] for `MonitorTemplateAPI` routes, which
/// refuse unreachable monitors with Node's 400 message.
pub(super) async fn require_template_target_monitor(
    state: &CoreDomainState,
    props: &InteractionProps,
    op: DatabaseRequestType,
    project_id: &str,
    monitor_id: &str,
) -> Result<MonitorRecord, DomainError> {
    check_model_permissions(&MONITOR, props, op)?;
    state
        .store
        .get_monitor(monitor_id)
        .await?
        .filter(|m| {
            m.project_id.eq_ignore_ascii_case(project_id)
                && may_reach_record(&MONITOR, props, op, &m.label_ids)
        })
        .ok_or_else(|| {
            DomainError::BadData(MONITOR_TEMPLATE_MONITOR_UNREACHABLE_MESSAGE.to_string())
        })
}

/// The project's monitor template `template_id`, as a read with `props`
/// reaches it (Node's template routes read it with the caller's props and
/// return 400 when unreachable or missing).
pub(super) async fn require_project_template(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
    template_id: &str,
) -> Result<MonitorTemplateRecord, DomainError> {
    let read = DatabaseRequestType::Read;
    check_model_permissions(&MONITOR_TEMPLATE, props, read)?;
    state
        .store
        .get_monitor_template(template_id)
        .await?
        .filter(|t| {
            t.project_id.eq_ignore_ascii_case(project_id)
                && may_reach_record(&MONITOR_TEMPLATE, props, read, &t.label_ids)
        })
        .ok_or_else(|| DomainError::BadData(MONITOR_TEMPLATE_UNREACHABLE_MESSAGE.to_string()))
}

/// A person of the project who may `op` its monitors, as a change of their
/// template asks (Node's `MonitorTemplateChangeRunner.assertCanChangeMonitors`
/// and `assertCanSeeChanges`), refused with `message` when they may not.
pub(super) fn assert_member_may_change_templates(
    props: &InteractionProps,
    project_id: &str,
    op: DatabaseRequestType,
    message: &str,
) -> Result<(), DomainError> {
    assert_authenticated_project_member(props, project_id)?;
    refused_as(check_table_level_permissions(&MONITOR, props, op), message)
}

/// A person of the project who may read `model`'s table (Node's
/// `assertAuthenticatedProjectMember` and `CommonAPI.assertCanReadTable`),
/// refused with `message` when they hold no permission to.
pub(super) fn assert_member_may_read(
    props: &InteractionProps,
    project_id: &str,
    model: &ModelPermissions,
    message: &str,
) -> Result<(), DomainError> {
    assert_authenticated_project_member(props, project_id)?;
    Ok(assert_can_operate_on_table(
        model,
        props,
        DatabaseRequestType::Read,
        message,
    )?)
}

pub(super) async fn convert_query_with_ai(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    // `ServerProductRoutes.refuseWhileOff(ProductKey.Monitors)`, after the sign-in.
    if let Some(pool) = state.store.pg_pool() {
        assert_product_is_on(&state, pool, ProductKey::Monitors).await?;
    }
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_member(&props, &project_id)?;
    assert_credential_can_write(&props)?;
    assert_can_operate_on_table(
        &MONITOR,
        &props,
        DatabaseRequestType::Create,
        CONVERT_QUERY_REFUSED_MESSAGE,
    )?;
    // Only the query is sent for an alert rule: no dashboard variables.
    let res = state
        .ai_converter
        .convert_query(
            &project_id,
            props.user_id.as_deref(),
            &Value::Object(payload),
            true,
        )
        .await?;
    Ok(Json(res))
}

pub(super) async fn recommendation_coverage(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_read(&props, &project_id, &MONITOR, READ_MONITORS_REFUSED_MESSAGE)?;
    let questions = parse_recommendation_questions(&payload)?;
    let monitors: Vec<MonitorRecord> = state
        .store
        .list_monitors_in_project(&project_id)
        .await?
        .into_iter()
        .filter(|m| may_reach_record(&MONITOR, &props, DatabaseRequestType::Read, &m.label_ids))
        .collect();
    let covered = compute_recommendation_coverage(&questions, &monitors);
    Ok(no_cache_json(json!({ "covered": covered })))
}

pub(super) async fn kubernetes_warning_events_monitors(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_read(&props, &project_id, &MONITOR, READ_MONITORS_REFUSED_MESSAGE)?;
    let cluster_identifier = parse_kubernetes_warning_events_request(&payload)?;
    let reachable: Vec<MonitorRecord> = state
        .store
        .list_monitors_in_project(&project_id)
        .await?
        .into_iter()
        .filter(|m| may_reach_record(&MONITOR, &props, DatabaseRequestType::Read, &m.label_ids))
        .collect();
    let matching: Vec<Value> =
        find_kubernetes_warning_events_monitors(reachable, &cluster_identifier)
            .into_iter()
            .map(|m| json!({ "_id": m.id, "name": m.name }))
            .collect();
    Ok(no_cache_json(json!({ "monitors": matching })))
}

pub(super) async fn host_service_monitors(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_read(&props, &project_id, &MONITOR, READ_MONITORS_REFUSED_MESSAGE)?;
    let subject = parse_host_service_monitors_request(&payload)?;
    let reachable: Vec<MonitorRecord> = state
        .store
        .list_monitors_in_project(&project_id)
        .await?
        .into_iter()
        .filter(|m| may_reach_record(&MONITOR, &props, DatabaseRequestType::Read, &m.label_ids))
        .collect();
    let matches = find_monitors_watching_host_service(reachable, &subject);
    let statuses = if matches.is_empty() {
        Vec::new()
    } else {
        state.store.list_monitor_statuses(&project_id).await?
    };
    let statuses_by_id: HashMap<String, &MonitorStatusRecord> = statuses
        .iter()
        .map(|s| (s.id.to_ascii_lowercase(), s))
        .collect();
    let serialized: Vec<Value> = matches
        .iter()
        .map(|entry| serialize_host_service_monitor_match(entry, &statuses_by_id))
        .collect();
    Ok(no_cache_json(json!({ "matches": serialized })))
}

pub(super) async fn series_open_records(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    // A master admin is let in to any project named, as Node does here.
    if !props.is_master_admin {
        assert_authenticated_project_member(&props, &project_id)?;
    }
    let (model, refusal) = match payload.get("kind").and_then(Value::as_str) {
        Some("Incident") => (
            &INCIDENT,
            "You do not have permission to read this project's incidents.",
        ),
        _ => (
            &ALERT,
            "You do not have permission to read this project's alerts.",
        ),
    };
    assert_can_operate_on_table(model, &props, DatabaseRequestType::Read, refusal)?;
    let (monitor_id, kind, fingerprints) = parse_series_open_records_request(&payload)?;
    let records = state
        .store
        .find_series_open_records(&project_id, &monitor_id, kind, &fingerprints, &props)
        .await?;
    let serialized: Vec<Value> = records
        .into_iter()
        .map(|r| {
            json!({
                "_id": r.id,
                "number": r.number,
                "fingerprints": r.fingerprints,
            })
        })
        .collect();
    Ok(no_cache_json(json!({ "records": serialized })))
}

pub(super) async fn list_telemetry(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    if !props.is_master_admin {
        assert_authenticated_project_member(&props, &project_id)?;
    }
    assert_can_operate_on_table(
        &MONITOR_PROBE,
        &props,
        DatabaseRequestType::Read,
        READ_MONITOR_PROBES_REFUSED_MESSAGE,
    )?;
    let monitor_ids = parse_list_telemetry_monitor_ids(&payload)?;
    let reachable: Vec<String> = {
        let mut allowed = Vec::with_capacity(monitor_ids.len());
        for mid in &monitor_ids {
            if let Some(m) = state.store.get_monitor(mid).await? {
                if m.project_id.eq_ignore_ascii_case(&project_id)
                    && may_reach_record(&MONITOR, &props, DatabaseRequestType::Read, &m.label_ids)
                {
                    allowed.push(m.id);
                }
            }
        }
        allowed
    };
    let telemetry = state
        .store
        .list_monitor_probe_telemetry(&project_id, &reachable)
        .await?;
    let by_id: HashMap<String, _> = telemetry
        .into_iter()
        .map(|t| (t.monitor_id.to_ascii_lowercase(), t))
        .collect();
    let monitors: Vec<Value> = monitor_ids
        .into_iter()
        .map(|mid| {
            let entry = by_id.get(&mid.to_ascii_lowercase());
            let last_checked_at = entry
                .and_then(|e| e.last_checked_at_ms)
                .and_then(DateTime::<Utc>::from_timestamp_millis)
                .map(|dt| Value::String(dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)))
                .unwrap_or(Value::Null);
            let response_time = entry
                .and_then(|e| e.response_time_in_ms)
                .map(|ms| json!(ms))
                .unwrap_or(Value::Null);
            json!({
                "monitorId": mid,
                "lastCheckedAt": last_checked_at,
                "responseTimeInMs": response_time,
            })
        })
        .collect();
    Ok(no_cache_json(json!({ "monitors": monitors })))
}

/// How many active monitors the project may have, and has (Node's
/// `ActiveMonitorLimit.getStatus`, as `ActiveMonitorLimitUtil.toJSON` writes
/// it): no limit and no count while the project's plan caps none, else the
/// limit, with the plan that sets it, and every monitor but the manual ones.
/// Never kept by a cache: a monitor made a moment later changes it.
pub(super) async fn active_monitor_limit(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_read(&props, &project_id, &MONITOR, READ_MONITORS_REFUSED_MESSAGE)?;
    let limit = active_monitor_plan_limit(&state, &props, &project_id).await?;
    let active_monitors = match limit {
        Some(_) => Some(state.store.count_active_monitors(&project_id).await?),
        None => None,
    };
    Ok(no_cache_json(json!({
        "limit": limit.map(|(limit, kind)| json!({ "limit": limit, "kind": kind })),
        "activeMonitors": active_monitors,
    })))
}

/// The limit of active monitors the project's plan holds it to, and the
/// kind of plan that sets it (`ActiveMonitorLimit.readLimit`): none while
/// billing is off; else, of its plan (`ProjectService.getCurrentPlan`,
/// refused as Node refuses a project gone, one with no plan yet and one on a
/// plan the server does not offer), the lower of what its own plan includes
/// (`activeMonitorsLimit`, from 1) and, on the Free plan, what the server
/// gives it; its own plan's on a tie (`getLowerLimit`).
pub(super) async fn active_monitor_plan_limit(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
) -> Result<Option<(u64, &'static str)>, DomainError> {
    if !state.config.billing_enabled {
        return Ok(None);
    }
    let limits = state
        .store
        .get_project_plan_limits(project_id)
        .await?
        .ok_or_else(|| DomainError::BadData(project_gone_message(project_id)))?;
    if limits
        .payment_provider_plan_id
        .as_deref()
        .unwrap_or_default()
        .is_empty()
    {
        return Err(DomainError::BadData(NO_PLAN_YET_MESSAGE.to_string()));
    }
    // The plan the request was let in on, read from the same id.
    let plan = props
        .current_plan
        .ok_or_else(|| DomainError::BadData(PLAN_ID_INVALID_MESSAGE.to_string()))?;
    let of_plan = limits
        .active_monitors_limit
        .and_then(|limit| u64::try_from(limit).ok())
        .filter(|limit| *limit >= 1)
        .map(|limit| (limit, ACTIVE_MONITOR_LIMIT_OF_PLAN));
    let of_free_plan = (plan == PlanType::Free).then_some((
        state.config.free_plan_active_monitor_limit,
        ACTIVE_MONITOR_LIMIT_OF_FREE_PLAN,
    ));
    Ok(match (of_plan, of_free_plan) {
        (Some(own), Some(free)) if free.0 < own.0 => Some(free),
        (Some(own), _) => Some(own),
        (None, free) => free,
    })
}

pub(super) async fn refresh_monitor_status(
    State(state): State<Arc<CoreDomainState>>,
    Path(monitor_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let mid = parse_uuid(&monitor_id, "Invalid monitorId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_member(&props, &project_id)?;
    // Node refreshes it as root, once it is the project's.
    let root = InteractionProps::root();
    let read = DatabaseRequestType::Read;
    let _monitor = require_project_monitor(&state, &root, read, &project_id, &mid).await?;
    let refreshed = state
        .probe_notifier
        .trigger_monitor_refresh(&project_id, &mid)
        .await?;
    Ok(Json(refreshed))
}

pub(super) async fn monitor_uptime_summary(
    State(state): State<Arc<CoreDomainState>>,
    Path(monitor_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let mid = parse_uuid(&monitor_id, "Invalid monitorId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp.clone(), None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_read(
        &props,
        &project_id,
        &MONITOR_STATUS_TIMELINE,
        READ_MONITOR_HISTORY_REFUSED_MESSAGE,
    )?;
    let (tz, tz_name) = parse_iana_timezone(qp.get("timezone").map(String::as_str))?;
    let read = DatabaseRequestType::Read;
    let _monitor = require_project_monitor(&state, &props, read, &project_id, &mid).await?;
    if !state
        .store
        .check_caller_can_read_monitor_timeline(&project_id, &mid, &props)
        .await?
    {
        return Err(DomainError::NotAuthorized(
            NOT_THIS_PROJECTS_DATA_MESSAGE.to_string(),
        ));
    }
    let rows = state.store.list_monitor_timeline(&mid).await?;
    let statuses = state.store.list_monitor_statuses(&project_id).await?;
    let summary =
        build_monitor_uptime_summary(&mid, tz, &tz_name, state.now_ms(), &rows, &statuses);
    Ok(no_cache_json(summary))
}

pub(super) async fn cloud_resource_suggestions(
    State(state): State<Arc<CoreDomainState>>,
    Path(monitor_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let mid = parse_uuid(&monitor_id, "Invalid monitorId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_read(&props, &project_id, &MONITOR, READ_MONITORS_REFUSED_MESSAGE)?;
    assert_can_operate_on_table(
        &CLOUD_RESOURCE,
        &props,
        DatabaseRequestType::Read,
        READ_CLOUD_RESOURCES_REFUSED_MESSAGE,
    )?;
    let read = DatabaseRequestType::Read;
    // Node returns `{ suggestions: [] }` (200) when the monitor is missing, belongs to
    // another project, or is hidden by label permissions (`#13942`, `#14075`).
    let Some(monitor) = state.store.get_monitor(&mid).await?.filter(|m| {
        m.project_id.eq_ignore_ascii_case(&project_id)
            && may_reach_record(&MONITOR, &props, read, &m.label_ids)
    }) else {
        return Ok(no_cache_json(json!({ "suggestions": [] })));
    };
    let hosts = extract_hosts_from_monitor_steps(monitor.monitor_steps.as_ref());
    let suggestions = state
        .store
        .suggest_cloud_resources_for_monitor(&project_id, &monitor.id, &hosts, &props)
        .await?;
    let serialized: Vec<Value> = suggestions
        .into_iter()
        .map(|s| {
            let mut obj = Map::new();
            obj.insert(
                "cloudResourceId".to_string(),
                Value::String(s.cloud_resource_id),
            );
            obj.insert("name".to_string(), Value::String(s.name));
            obj.insert("type".to_string(), Value::String(s.resource_type));
            obj.insert("provider".to_string(), Value::String(s.provider));
            obj.insert("endpoint".to_string(), Value::String(s.endpoint));
            if let Some(via) = s.via {
                obj.insert("via".to_string(), Value::String(via));
            }
            Value::Object(obj)
        })
        .collect();
    Ok(no_cache_json(json!({ "suggestions": serialized })))
}

// ============================================================================
// MonitorTemplateAPI & MonitorTemplateChangeAPI
// ============================================================================

pub(super) const RUN_TEMPLATE_CHANGES_JOB_NAME: &str = "MonitorTemplate:RunTemplateChanges";

/// Reads `"autoProvisionedNetworkDeviceId"` from PostgreSQL `"Monitor"` when backed by Postgres,
/// falling back to `mon.network_device_id` on in-memory stores.
pub(super) async fn lookup_auto_provisioned_device_id(
    state: &CoreDomainState,
    mon: &MonitorRecord,
) -> Option<String> {
    if let Some(pool) = state.store.pg_pool() {
        let Ok(monitor_uuid) = Uuid::parse_str(&mon.id) else {
            return None;
        };
        let res: Result<Option<Option<Uuid>>, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT "autoProvisionedNetworkDeviceId"
               FROM "Monitor"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(monitor_uuid)
        .fetch_optional(pool)
        .await;
        return res.ok().flatten().flatten().map(|id| id.to_string());
    }
    mon.network_device_id.clone()
}

/// Resolves open incidents and alerts whose opening criteria (or auto-resolving template)
/// were removed from `monitor` by a template sync/link/unlink (`MonitorCriteriaReplaced.ts`).
/// Returns `(resolved_incident_count, resolved_alert_count)`. Never fails the caller's write.
pub(super) async fn resolve_criteria_replaced_records(
    state: &CoreDomainState,
    monitor: &MonitorRecord,
    old_steps: Option<&Value>,
    new_steps: Option<&Value>,
    because: CriteriaReplacedBecause,
    template_name: &str,
) -> (usize, usize) {
    let removed_criteria = auto_resolve_templates_of_criteria_removed(old_steps, new_steps);
    let removed_templates = auto_resolve_templates_of_templates_removed(old_steps, new_steps);
    if removed_criteria.is_empty() && removed_templates.is_empty() {
        return (0, 0);
    }
    let Some(pool) = state.store.pg_pool() else {
        return (0, 0);
    };
    let (Ok(monitor_uuid), Ok(project_uuid)) = (
        Uuid::parse_str(&monitor.id),
        Uuid::parse_str(&monitor.project_id),
    ) else {
        return (0, 0);
    };

    let mut resolved_incidents = 0usize;
    let mut resolved_alerts = 0usize;

    let parts: [(&AutoResolveTemplateIds, bool); 2] =
        [(&removed_criteria, false), (&removed_templates, true)];

    for (templates, is_criteria_kept) in parts {
        if templates.is_empty() {
            continue;
        }
        if !templates.incidents.is_empty() {
            resolved_incidents += resolve_open_incidents_for_templates(
                pool,
                state.records.as_deref(),
                project_uuid,
                monitor_uuid,
                &monitor.name,
                template_name,
                because,
                is_criteria_kept,
                templates,
            )
            .await;
        }
        if !templates.alerts.is_empty() {
            resolved_alerts += resolve_open_alerts_for_templates(
                pool,
                state.records.as_deref(),
                project_uuid,
                monitor_uuid,
                &monitor.name,
                template_name,
                because,
                is_criteria_kept,
                templates,
            )
            .await;
        }
    }

    (resolved_incidents, resolved_alerts)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn resolve_open_incidents_for_templates(
    pool: &sqlx::PgPool,
    records: Option<&PgService>,
    project_id: Uuid,
    monitor_id: Uuid,
    monitor_name: &str,
    template_name: &str,
    because: CriteriaReplacedBecause,
    is_criteria_kept: bool,
    templates: &AutoResolveTemplateIds,
) -> usize {
    let open_rows = match sqlx::query(
        r#"SELECT i."_id", i."createdCriteriaId", i."createdIncidentTemplateId"
           FROM "Incident" i
           INNER JOIN "IncidentMonitor" im ON im."incidentId" = i."_id"
           INNER JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId" AND s."deletedAt" IS NULL
           WHERE im."monitorId" = $1
             AND i."projectId" = $2
             AND i."deletedAt" IS NULL
             AND COALESCE(s."isResolvedState", FALSE) = FALSE
             AND NOT COALESCE(
               s."order" >= (
                 SELECT MIN(r."order")
                 FROM "IncidentState" r
                 WHERE r."projectId" = $2
                   AND r."deletedAt" IS NULL
                   AND r."isResolvedState" = TRUE
                   AND r."order" IS NOT NULL
               ),
               FALSE
             )"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(
                monitor_id = %monitor_id,
                error = %err,
                "MonitorCriteriaReplaced: failed to read open incidents"
            );
            return 0;
        }
    };

    let matching_ids: Vec<Uuid> = open_rows
        .iter()
        .filter_map(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            let criteria_id: Option<String> = row.try_get("createdCriteriaId").ok().flatten();
            let template_id: Option<String> =
                row.try_get("createdIncidentTemplateId").ok().flatten();
            templates
                .matches_incident(criteria_id.as_deref(), template_id.as_deref())
                .then_some(id)
        })
        .collect();

    if matching_ids.is_empty() {
        return 0;
    }

    let resolved_state_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "IncidentState"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isResolvedState" = TRUE
           ORDER BY "order" ASC NULLS LAST, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let Some(resolved_state_id) = resolved_state_id else {
        return 0;
    };

    let root_cause =
        criteria_replaced_root_cause(true, because, monitor_name, template_name, is_criteria_kept);
    let mut resolved_count = 0usize;

    if let (Some(service), Some(tl_table)) = (records, find_table("IncidentStateTimeline")) {
        for incident_id in matching_ids {
            let mut data = Map::new();
            data.insert("projectId".to_string(), json!(project_id));
            data.insert("incidentId".to_string(), json!(incident_id));
            data.insert("incidentStateId".to_string(), json!(resolved_state_id));
            data.insert("rootCause".to_string(), json!(&root_cause));
            data.insert(
                "shouldStatusPageSubscribersBeNotified".to_string(),
                json!(false),
            );
            match service
                .create_with(tl_table, CreateBy::new(data, InteractionProps::root()))
                .await
            {
                Ok(_) => resolved_count += 1,
                Err(DbError::BadData(ref msg))
                    if msg == "Incident state cannot be same as previous state." => {}
                Err(err) => {
                    tracing::warn!(
                        monitor_id = %monitor_id,
                        incident_id = %incident_id,
                        error = %err,
                        "MonitorCriteriaReplaced: failed to resolve incident via IncidentStateTimeline"
                    );
                }
            }
        }
        return resolved_count;
    }

    for incident_id in matching_ids {
        let updated = sqlx::query(
            r#"UPDATE "Incident" i
               SET "currentIncidentStateId" = $2,
                   "updatedAt" = NOW()
               FROM "IncidentState" s
               WHERE i."_id" = $1
                 AND i."projectId" = $3
                 AND i."deletedAt" IS NULL
                 AND s."_id" = i."currentIncidentStateId"
                 AND s."deletedAt" IS NULL
                 AND i."currentIncidentStateId" IS DISTINCT FROM $2
                 AND COALESCE(s."isResolvedState", FALSE) = FALSE
                 AND NOT COALESCE(
                   s."order" >= (
                     SELECT MIN(r."order")
                     FROM "IncidentState" r
                     WHERE r."projectId" = $3
                       AND r."deletedAt" IS NULL
                       AND r."isResolvedState" = TRUE
                       AND r."order" IS NOT NULL
                   ),
                   FALSE
                 )"#,
        )
        .bind(incident_id)
        .bind(resolved_state_id)
        .bind(project_id)
        .execute(pool)
        .await;

        let Ok(res) = updated else {
            continue;
        };
        if res.rows_affected() == 0 {
            continue;
        }

        let timeline_id = Uuid::new_v4();
        if let Err(err) = sqlx::query(
            r#"UPDATE "IncidentStateTimeline"
               SET "endsAt" = NOW(), "updatedAt" = NOW()
               WHERE "incidentId" = $1
                 AND "endsAt" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(incident_id)
        .execute(pool)
        .await
        {
            tracing::warn!(
                monitor_id = %monitor_id,
                incident_id = %incident_id,
                error = %err,
                "MonitorCriteriaReplaced: failed to close prior IncidentStateTimeline row"
            );
        }

        if let Err(err) = sqlx::query(
            r#"INSERT INTO "IncidentStateTimeline" (
                   "_id", "projectId", "incidentId", "incidentStateId",
                   "rootCause", "startsAt", "isOwnerNotified",
                   "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, $5, NOW(), FALSE, FALSE, 'Skipped', 1, 'System', NOW(), NOW())"#,
        )
        .bind(timeline_id)
        .bind(project_id)
        .bind(incident_id)
        .bind(resolved_state_id)
        .bind(&root_cause)
        .execute(pool)
        .await
        {
            tracing::warn!(
                monitor_id = %monitor_id,
                incident_id = %incident_id,
                error = %err,
                "MonitorCriteriaReplaced: failed to insert IncidentStateTimeline row"
            );
        }

        resolved_count += 1;
    }

    resolved_count
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn resolve_open_alerts_for_templates(
    pool: &sqlx::PgPool,
    records: Option<&PgService>,
    project_id: Uuid,
    monitor_id: Uuid,
    monitor_name: &str,
    template_name: &str,
    because: CriteriaReplacedBecause,
    is_criteria_kept: bool,
    templates: &AutoResolveTemplateIds,
) -> usize {
    let open_rows = match sqlx::query(
        r#"SELECT a."_id", a."createdCriteriaId"
           FROM "Alert" a
           INNER JOIN "AlertState" s ON s."_id" = a."currentAlertStateId" AND s."deletedAt" IS NULL
           WHERE a."monitorId" = $1
             AND a."projectId" = $2
             AND a."deletedAt" IS NULL
             AND COALESCE(s."isResolvedState", FALSE) = FALSE
             AND NOT COALESCE(
               s."order" >= (
                 SELECT MIN(r."order")
                 FROM "AlertState" r
                 WHERE r."projectId" = $2
                   AND r."deletedAt" IS NULL
                   AND r."isResolvedState" = TRUE
                   AND r."order" IS NOT NULL
               ),
               FALSE
             )"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(
                monitor_id = %monitor_id,
                error = %err,
                "MonitorCriteriaReplaced: failed to read open alerts"
            );
            return 0;
        }
    };

    let matching_ids: Vec<Uuid> = open_rows
        .iter()
        .filter_map(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            let criteria_id: Option<String> = row.try_get("createdCriteriaId").ok().flatten();
            templates
                .matches_alert(criteria_id.as_deref())
                .then_some(id)
        })
        .collect();

    if matching_ids.is_empty() {
        return 0;
    }

    let resolved_state_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "AlertState"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isResolvedState" = TRUE
           ORDER BY "order" ASC NULLS LAST, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let Some(resolved_state_id) = resolved_state_id else {
        return 0;
    };

    let root_cause = criteria_replaced_root_cause(
        false,
        because,
        monitor_name,
        template_name,
        is_criteria_kept,
    );
    let mut resolved_count = 0usize;

    if let (Some(service), Some(tl_table)) = (records, find_table("AlertStateTimeline")) {
        for alert_id in matching_ids {
            let mut data = Map::new();
            data.insert("projectId".to_string(), json!(project_id));
            data.insert("alertId".to_string(), json!(alert_id));
            data.insert("alertStateId".to_string(), json!(resolved_state_id));
            data.insert("rootCause".to_string(), json!(&root_cause));
            match service
                .create_with(tl_table, CreateBy::new(data, InteractionProps::root()))
                .await
            {
                Ok(_) => resolved_count += 1,
                Err(DbError::BadData(ref msg))
                    if msg == "Alert state cannot be same as previous state." => {}
                Err(err) => {
                    tracing::warn!(
                        monitor_id = %monitor_id,
                        alert_id = %alert_id,
                        error = %err,
                        "MonitorCriteriaReplaced: failed to resolve alert via AlertStateTimeline"
                    );
                }
            }
        }
        return resolved_count;
    }

    for alert_id in matching_ids {
        let updated = sqlx::query(
            r#"UPDATE "Alert" a
               SET "currentAlertStateId" = $2,
                   "updatedAt" = NOW()
               FROM "AlertState" s
               WHERE a."_id" = $1
                 AND a."projectId" = $3
                 AND a."deletedAt" IS NULL
                 AND s."_id" = a."currentAlertStateId"
                 AND s."deletedAt" IS NULL
                 AND a."currentAlertStateId" IS DISTINCT FROM $2
                 AND COALESCE(s."isResolvedState", FALSE) = FALSE
                 AND NOT COALESCE(
                   s."order" >= (
                     SELECT MIN(r."order")
                     FROM "AlertState" r
                     WHERE r."projectId" = $3
                       AND r."deletedAt" IS NULL
                       AND r."isResolvedState" = TRUE
                       AND r."order" IS NOT NULL
                   ),
                   FALSE
                 )"#,
        )
        .bind(alert_id)
        .bind(resolved_state_id)
        .bind(project_id)
        .execute(pool)
        .await;

        let Ok(res) = updated else {
            continue;
        };
        if res.rows_affected() == 0 {
            continue;
        }

        let timeline_id = Uuid::new_v4();
        if let Err(err) = sqlx::query(
            r#"UPDATE "AlertStateTimeline"
               SET "endsAt" = NOW(), "updatedAt" = NOW()
               WHERE "alertId" = $1
                 AND "endsAt" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(alert_id)
        .execute(pool)
        .await
        {
            tracing::warn!(
                monitor_id = %monitor_id,
                alert_id = %alert_id,
                error = %err,
                "MonitorCriteriaReplaced: failed to close prior AlertStateTimeline row"
            );
        }

        if let Err(err) = sqlx::query(
            r#"INSERT INTO "AlertStateTimeline" (
                   "_id", "projectId", "alertId", "alertStateId",
                   "rootCause", "startsAt", "isOwnerNotified",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, $5, NOW(), FALSE, 1, 'System', NOW(), NOW())"#,
        )
        .bind(timeline_id)
        .bind(project_id)
        .bind(alert_id)
        .bind(resolved_state_id)
        .bind(&root_cause)
        .execute(pool)
        .await
        {
            tracing::warn!(
                monitor_id = %monitor_id,
                alert_id = %alert_id,
                error = %err,
                "MonitorCriteriaReplaced: failed to insert AlertStateTimeline row"
            );
        }

        resolved_count += 1;
    }

    resolved_count
}

/// Enqueues `MonitorTemplate:RunTemplateChanges` onto PostgreSQL `ou_jobs` (`QueueName::Worker`)
/// whenever a `MonitorTemplateChange` row is created or retried (`#14423` Finding 3).
pub(super) async fn enqueue_run_template_changes(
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

pub(super) async fn template_sync_linked(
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
    assert_credential_can_write(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let fields = parse_template_sync_fields(&payload)?;
    let mut tpl = require_project_template(&state, &props, &project_id, &tid).await?;
    let total_linked = tpl.linked_monitor_ids.len();
    let update = DatabaseRequestType::Update;
    if total_linked > 0 {
        check_model_permissions(&MONITOR, &props, update)?;
    }

    // Validate and materialize every monitor update before persisting any row
    // (matches Node `MonitorTemplateService.syncLinkedMonitors`).
    let mut prepared: Vec<(MonitorRecord, Option<Value>)> = Vec::new();
    for mid in &tpl.linked_monitor_ids {
        if let Some(mut mon) = state.store.get_monitor(mid).await? {
            if mon.project_id.eq_ignore_ascii_case(&project_id)
                && may_reach_record(&MONITOR, &props, update, &mon.label_ids)
            {
                let old_steps = mon.monitor_steps.clone();
                let provenance = lookup_auto_provisioned_device_id(&state, &mon).await;
                apply_template_fields_to_monitor_with_provenance(
                    &tpl,
                    &mut mon,
                    &fields,
                    provenance.as_deref(),
                )?;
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

pub(super) async fn template_sync_one(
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

pub(super) async fn template_link_monitor(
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

pub(super) async fn template_unlink_monitor(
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

/// Validates `deleteTemplateWhenDone` permission and blocking alert policy / auto-import rule references.
pub(super) async fn assert_can_delete_template_when_done(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
    template_id: &str,
) -> Result<(), DomainError> {
    refused_as(
        check_table_level_permissions(&MONITOR_TEMPLATE, props, DatabaseRequestType::Delete),
        DELETE_TEMPLATE_WHEN_DONE_REFUSED_MESSAGE,
    )?;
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

pub(super) async fn template_change_start(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_member_may_change_templates(
        &props,
        &project_id,
        DatabaseRequestType::Update,
        CHANGE_MONITORS_REFUSED_MESSAGE,
    )?;

    let maybe_template_id = payload
        .get("monitorTemplateId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|raw| parse_uuid(raw, "Invalid monitorTemplateId."))
        .transpose()?;

    let settings: MonitorTemplateChangeSettings =
        parse_template_change_settings(&payload, maybe_template_id.is_some())?;

    let tpl = if let Some(ref tid) = maybe_template_id {
        Some(require_project_template(&state, &props, &project_id, tid).await?)
    } else {
        None
    };

    if settings.delete_template_when_done {
        if let Some(ref t) = tpl {
            assert_can_delete_template_when_done(&state, &props, &project_id, &t.id).await?;
        }
    }

    let auto_import_rule_id_raw = payload
        .get("autoImportRuleId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());

    let (target_monitor_ids, auto_import_rule_id, auto_import_rule_name) = if let Some(
        raw_rule_id,
    ) =
        auto_import_rule_id_raw
    {
        let Some(ref target_tpl) = tpl else {
            return Err(DomainError::BadData(
                    "Only a change that links monitors to a template can move an auto import rule's monitors."
                        .to_string(),
                ));
        };
        if settings.kind != "link" || settings.delete_template_when_done {
            return Err(DomainError::BadData(
                    "Only a change that links monitors to a template can move an auto import rule's monitors."
                        .to_string(),
                ));
        }
        assert_permitted_in_project(
            &props,
            &project_id,
            AUTO_IMPORT_RULE_EDIT_PERMISSIONS,
            MOVE_AUTO_IMPORT_RULE_REFUSED_MESSAGE,
        )?;
        let rid = parse_uuid(raw_rule_id, AUTO_IMPORT_RULE_NOT_FOUND_MESSAGE)?;
        let rule = state
            .store
            .get_auto_import_rule(&project_id, &rid)
            .await?
            .ok_or_else(|| DomainError::BadData(AUTO_IMPORT_RULE_NOT_FOUND_MESSAGE.to_string()))?;
        if rule.is_exclusion || rule.monitor_template_id.is_none() {
            return Err(DomainError::BadData(
                "This rule gives its devices no monitor, so none of its monitors can move."
                    .to_string(),
            ));
        }
        if rule
            .monitor_template_id
            .as_deref()
            .is_some_and(|tid| tid.eq_ignore_ascii_case(&target_tpl.id))
        {
            return Err(DomainError::BadData(
                "The rule uses this template already, so its monitors are on it.".to_string(),
            ));
        }
        if let (Some(rule_mt), false) = (
            rule.monitor_type.as_deref(),
            target_tpl.monitor_type.is_empty(),
        ) {
            if !rule_mt.eq_ignore_ascii_case(&target_tpl.monitor_type) {
                return Err(DomainError::BadData(
                        "The rule's monitors are of another type than this template, so they cannot move to it. Save the rule without moving them."
                            .to_string(),
                    ));
            }
        }
        let existing = state
            .store
            .list_monitor_template_changes(&project_id)
            .await?;
        if existing.iter().any(|c| {
            c.auto_import_rule_id
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(&rid))
                && ACTIVE_TEMPLATE_CHANGE_STATUSES.contains(&c.status.as_str())
        }) {
            return Err(DomainError::BadData(
                    "A move of this rule's monitors is running already. Wait for it to finish, or stop it, then try again."
                        .to_string(),
                ));
        }
        let rule_monitors = state
            .store
            .list_monitors_for_auto_import_rule(&project_id, &rid)
            .await?;
        let ids: Vec<String> = rule_monitors.into_iter().map(|m| m.id).collect();
        (ids, Some(rule.id), Some(rule.name))
    } else {
        let ids: Vec<String> = if payload
            .get("allLinkedToTemplate")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            tpl.as_ref()
                .map(|t| t.linked_monitor_ids.clone())
                .unwrap_or_default()
        } else if let Some(arr) = payload.get("monitorIds").and_then(Value::as_array) {
            let mut parsed = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item
                    .as_str()
                    .ok_or_else(|| DomainError::BadData("Invalid monitorId.".to_string()))?;
                parsed.push(parse_uuid(s, "Invalid monitorId.")?);
            }
            parsed
        } else if let Some(ref t) = tpl {
            t.linked_monitor_ids.clone()
        } else {
            Vec::new()
        };
        if ids.is_empty() && !settings.delete_template_when_done {
            return Err(DomainError::BadData(
                "Select the monitors to change, then try again.".to_string(),
            ));
        }
        (ids, None, None)
    };

    let now_ms = state.now_ms();
    let change = MonitorTemplateChangeRecord {
        id: Uuid::new_v4().to_string(),
        project_id,
        monitor_template_id: tpl.as_ref().map(|t| t.id.clone()).unwrap_or_default(),
        monitor_template_name: tpl.as_ref().map(|t| t.name.clone()),
        status: "Queued".to_string(),
        settings,
        target_monitor_ids,
        progress: None,
        results: Vec::new(),
        error: None,
        stop_requested_at_ms: None,
        is_template_deleted: false,
        auto_import_rule_id,
        auto_import_rule_name,
        retry_of_change_id: None,
        created_at_ms: Some(now_ms),
        started_at_ms: None,
        completed_at_ms: None,
        retry_count: 0,
    };
    state
        .store
        .upsert_monitor_template_change(change.clone())
        .await?;
    enqueue_run_template_changes(&state, &change.project_id, &change.id).await?;
    Ok(Json(json!({
        "change": serialize_template_change_view(&change, false),
    })))
}

pub(super) async fn template_change_get(
    State(state): State<Arc<CoreDomainState>>,
    Path(change_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&change_id, TEMPLATE_CHANGE_NOT_FOUND_MESSAGE)?;
    let include_all = qp
        .get("lines")
        .is_some_and(|v| v.eq_ignore_ascii_case("all"));
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_change_templates(
        &props,
        &project_id,
        DatabaseRequestType::Read,
        SEE_TEMPLATE_CHANGES_REFUSED_MESSAGE,
    )?;
    let change = state
        .store
        .get_monitor_template_change(&cid)
        .await?
        .filter(|c| c.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::BadData(TEMPLATE_CHANGE_NOT_FOUND_MESSAGE.to_string()))?;
    Ok(Json(json!({
        "change": serialize_template_change_view(&change, include_all),
    })))
}

pub(super) async fn template_change_active_for_template(
    State(state): State<Arc<CoreDomainState>>,
    Path(template_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let tid = parse_uuid(&template_id, "Invalid monitorTemplateId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_change_templates(
        &props,
        &project_id,
        DatabaseRequestType::Read,
        SEE_TEMPLATE_CHANGES_REFUSED_MESSAGE,
    )?;
    let changes = state
        .store
        .list_monitor_template_changes(&project_id)
        .await?;
    let active: Vec<Value> = changes
        .into_iter()
        .filter(|c| {
            c.monitor_template_id.eq_ignore_ascii_case(&tid)
                && ACTIVE_TEMPLATE_CHANGE_STATUSES.contains(&c.status.as_str())
        })
        .map(|c| serialize_template_change_view(&c, false))
        .collect();
    Ok(Json(json!({ "changes": active })))
}

pub(super) async fn template_change_active_for_project(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_change_templates(
        &props,
        &project_id,
        DatabaseRequestType::Read,
        SEE_TEMPLATE_CHANGES_REFUSED_MESSAGE,
    )?;
    let changes = state
        .store
        .list_monitor_template_changes(&project_id)
        .await?;
    let active: Vec<Value> = changes
        .into_iter()
        .filter(|c| ACTIVE_TEMPLATE_CHANGE_STATUSES.contains(&c.status.as_str()))
        .map(|c| serialize_template_change_view(&c, false))
        .collect();
    Ok(Json(json!({ "changes": active })))
}

pub(super) async fn template_change_auto_import_monitors(
    State(state): State<Arc<CoreDomainState>>,
    Path(rule_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rule_id, AUTO_IMPORT_RULE_NOT_FOUND_MESSAGE)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_change_templates(
        &props,
        &project_id,
        DatabaseRequestType::Read,
        SEE_TEMPLATE_CHANGES_REFUSED_MESSAGE,
    )?;
    let rule = state
        .store
        .get_auto_import_rule(&project_id, &rid)
        .await?
        .ok_or_else(|| DomainError::BadData(AUTO_IMPORT_RULE_NOT_FOUND_MESSAGE.to_string()))?;
    let changes = state
        .store
        .list_monitor_template_changes(&project_id)
        .await?;
    let is_move_running = changes.iter().any(|c| {
        c.auto_import_rule_id
            .as_deref()
            .is_some_and(|id| id.eq_ignore_ascii_case(&rid))
            && ACTIVE_TEMPLATE_CHANGE_STATUSES.contains(&c.status.as_str())
    });
    if rule.is_exclusion || rule.monitor_template_id.is_none() {
        return Ok(Json(json!({
            "count": 0,
            "isMoveRunning": is_move_running,
        })));
    }
    let monitors = state
        .store
        .list_monitors_for_auto_import_rule(&project_id, &rid)
        .await?;
    let mut out = Map::new();
    out.insert("count".to_string(), json!(monitors.len()));
    if let Some(tid) = rule.monitor_template_id {
        out.insert("monitorTemplateId".to_string(), Value::String(tid));
    }
    if let Some(tname) = rule.monitor_template_name {
        out.insert("monitorTemplateName".to_string(), Value::String(tname));
    }
    if let Some(mtype) = rule.monitor_type {
        out.insert("monitorType".to_string(), Value::String(mtype));
    }
    out.insert("isMoveRunning".to_string(), Value::Bool(is_move_running));
    Ok(Json(Value::Object(out)))
}

pub(super) async fn template_change_stop(
    State(state): State<Arc<CoreDomainState>>,
    Path(change_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&change_id, TEMPLATE_CHANGE_NOT_FOUND_MESSAGE)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_member_may_change_templates(
        &props,
        &project_id,
        DatabaseRequestType::Update,
        CHANGE_MONITORS_REFUSED_MESSAGE,
    )?;
    let mut change = state
        .store
        .get_monitor_template_change(&cid)
        .await?
        .filter(|c| c.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::BadData(TEMPLATE_CHANGE_NOT_FOUND_MESSAGE.to_string()))?;
    let now_ms = state.now_ms();
    if change.status == "Queued" {
        change.status = "Stopped".to_string();
        change.stop_requested_at_ms.get_or_insert(now_ms);
        change.completed_at_ms = Some(now_ms);
        let processed: HashSet<String> = change
            .results
            .iter()
            .filter_map(|line| line.get("monitorId").and_then(Value::as_str))
            .map(str::to_ascii_lowercase)
            .collect();
        for mid in &change.target_monitor_ids {
            if !processed.contains(&mid.to_ascii_lowercase()) {
                change.results.push(json!({
                    "monitorId": mid,
                    "outcome": "notReached",
                }));
            }
        }
        state
            .store
            .upsert_monitor_template_change(change.clone())
            .await?;
    } else if change.status == "Running" {
        change.stop_requested_at_ms.get_or_insert(now_ms);
        state
            .store
            .upsert_monitor_template_change(change.clone())
            .await?;
    }
    Ok(Json(json!({
        "change": serialize_template_change_view(&change, false),
    })))
}

pub(super) async fn template_change_retry(
    State(state): State<Arc<CoreDomainState>>,
    Path(change_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&change_id, TEMPLATE_CHANGE_NOT_FOUND_MESSAGE)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_member_may_change_templates(
        &props,
        &project_id,
        DatabaseRequestType::Update,
        CHANGE_MONITORS_REFUSED_MESSAGE,
    )?;
    let earlier = state
        .store
        .get_monitor_template_change(&cid)
        .await?
        .filter(|c| c.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::BadData(TEMPLATE_CHANGE_NOT_FOUND_MESSAGE.to_string()))?;
    if ACTIVE_TEMPLATE_CHANGE_STATUSES.contains(&earlier.status.as_str()) {
        return Err(DomainError::BadData(
            "This change is still running. Wait for it to finish, or stop it, then retry what it left."
                .to_string(),
        ));
    }
    if earlier.settings.delete_template_when_done && !earlier.monitor_template_id.is_empty() {
        assert_can_delete_template_when_done(
            &state,
            &props,
            &project_id,
            &earlier.monitor_template_id,
        )
        .await?;
    }
    let retry_ids: Vec<String> = earlier
        .results
        .iter()
        .filter(|line| {
            matches!(
                line.get("outcome").and_then(Value::as_str),
                Some("failed" | "notReached")
            )
        })
        .filter_map(|line| line.get("monitorId").and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    if retry_ids.is_empty() {
        return Err(DomainError::BadData(
            "Nothing in this change failed or was left out, so there is nothing to retry."
                .to_string(),
        ));
    }
    let now_ms = state.now_ms();
    let retried = MonitorTemplateChangeRecord {
        id: Uuid::new_v4().to_string(),
        project_id,
        monitor_template_id: earlier.monitor_template_id,
        monitor_template_name: earlier.monitor_template_name,
        status: "Queued".to_string(),
        settings: earlier.settings,
        target_monitor_ids: retry_ids,
        progress: None,
        results: Vec::new(),
        error: None,
        stop_requested_at_ms: None,
        is_template_deleted: false,
        auto_import_rule_id: earlier.auto_import_rule_id,
        auto_import_rule_name: earlier.auto_import_rule_name,
        retry_of_change_id: Some(earlier.id),
        created_at_ms: Some(now_ms),
        started_at_ms: None,
        completed_at_ms: None,
        retry_count: earlier.retry_count.saturating_add(1),
    };
    state
        .store
        .upsert_monitor_template_change(retried.clone())
        .await?;
    enqueue_run_template_changes(&state, &retried.project_id, &retried.id).await?;
    Ok(Json(json!({
        "change": serialize_template_change_view(&retried, false),
    })))
}
