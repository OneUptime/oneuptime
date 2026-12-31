//! MonitorAPI HTTP handlers and permission guards.

use super::super::*;
use crate::cloud_endpoint_names::names_of_hosts;

// ============================================================================
// MonitorAPI Handlers
// ============================================================================

/// The project's monitor `monitor_id`, as `op` with `props` reaches it via
/// `PgService` (evaluating label AND `Owned` scopes, `#16555`). One the caller
/// does not reach is refused with `NOT_THIS_PROJECTS_DATA_MESSAGE` (`#13942`).
pub(in super::super) async fn require_project_monitor(
    state: &CoreDomainState,
    props: &InteractionProps,
    op: DatabaseRequestType,
    project_id: &str,
    monitor_id: &str,
) -> Result<MonitorRecord, DomainError> {
    check_model_permissions(&MONITOR, props, op)?;
    let Some(m) = state
        .store
        .get_monitor(monitor_id)
        .await?
        .filter(|m| m.project_id.eq_ignore_ascii_case(project_id))
    else {
        return Err(DomainError::NotAuthorized(
            NOT_THIS_PROJECTS_DATA_MESSAGE.to_string(),
        ));
    };
    let can_reach = caller_can_reach_record(
        state,
        props,
        project_id,
        RecordReachTarget {
            table_name: "Monitor",
            record_id: &m.id,
            op,
            fallback_model: &MONITOR,
            fallback_label_ids: &m.label_ids,
        },
    )
    .await?;
    if !can_reach {
        return Err(DomainError::NotAuthorized(
            NOT_THIS_PROJECTS_DATA_MESSAGE.to_string(),
        ));
    }
    Ok(m)
}

/// Same as [`require_project_monitor`] for `MonitorTemplateAPI` routes, which
/// refuse unreachable monitors with Node's 400 message.
pub(in super::super) async fn require_template_target_monitor(
    state: &CoreDomainState,
    props: &InteractionProps,
    op: DatabaseRequestType,
    project_id: &str,
    monitor_id: &str,
) -> Result<MonitorRecord, DomainError> {
    check_model_permissions(&MONITOR, props, op)?;
    let Some(m) = state
        .store
        .get_monitor(monitor_id)
        .await?
        .filter(|m| m.project_id.eq_ignore_ascii_case(project_id))
    else {
        return Err(DomainError::BadData(
            MONITOR_TEMPLATE_MONITOR_UNREACHABLE_MESSAGE.to_string(),
        ));
    };
    let can_reach = caller_can_reach_record(
        state,
        props,
        project_id,
        RecordReachTarget {
            table_name: "Monitor",
            record_id: &m.id,
            op,
            fallback_model: &MONITOR,
            fallback_label_ids: &m.label_ids,
        },
    )
    .await?;
    if !can_reach {
        return Err(DomainError::BadData(
            MONITOR_TEMPLATE_MONITOR_UNREACHABLE_MESSAGE.to_string(),
        ));
    }
    Ok(m)
}

/// The project's monitor template `template_id`, as a read with `props`
/// reaches it via `PgService` (evaluating label AND `Owned` scopes, `#16555`).
pub(in super::super) async fn require_project_template(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
    template_id: &str,
) -> Result<MonitorTemplateRecord, DomainError> {
    let read = DatabaseRequestType::Read;
    check_model_permissions(&MONITOR_TEMPLATE, props, read)?;
    let Some(t) = state
        .store
        .get_monitor_template(template_id)
        .await?
        .filter(|t| t.project_id.eq_ignore_ascii_case(project_id))
    else {
        return Err(DomainError::BadData(
            MONITOR_TEMPLATE_UNREACHABLE_MESSAGE.to_string(),
        ));
    };
    let can_reach = caller_can_reach_record(
        state,
        props,
        project_id,
        RecordReachTarget {
            table_name: "MonitorTemplate",
            record_id: &t.id,
            op: read,
            fallback_model: &MONITOR_TEMPLATE,
            fallback_label_ids: &t.label_ids,
        },
    )
    .await?;
    if !can_reach {
        return Err(DomainError::BadData(
            MONITOR_TEMPLATE_UNREACHABLE_MESSAGE.to_string(),
        ));
    }
    Ok(t)
}

/// A person of the project who may `op` its monitors, as a change of their
/// template asks (Node's `MonitorTemplateChangeRunner.assertCanChangeMonitors`
/// and `assertCanSeeChanges`), refused with `message` when they may not.
pub(in super::super) fn assert_member_may_change_templates(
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
pub(in super::super) fn assert_member_may_read(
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

pub(in super::super) async fn convert_query_with_ai(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    // `ServerProductRoutes.refuseWhileOff(ProductKey.Monitors)`, after the sign-in.
    assert_server_product_is_on(&state, ProductKey::Monitors).await?;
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

pub(in super::super) async fn recommendation_coverage(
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
    let reachable_ids = reachable_record_ids(
        &state,
        &props,
        &project_id,
        "Monitor",
        DatabaseRequestType::Read,
        None,
    )
    .await?;
    let types: HashSet<&str> = questions
        .iter()
        .map(|question| question.monitor_type.as_str())
        .collect();
    let types: Vec<&str> = types.into_iter().collect();
    let monitors: Vec<MonitorRecord> = state
        .store
        .list_monitors_by_name(&project_id, &types)
        .await?
        .into_iter()
        .filter(|m| reachable_ids.allows_monitor(m, &props, DatabaseRequestType::Read))
        .collect();
    let covered = compute_recommendation_coverage(&questions, &monitors);
    Ok(no_cache_json(json!({ "covered": covered })))
}

pub(in super::super) async fn kubernetes_warning_events_monitors(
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
    let reachable_ids = reachable_record_ids(
        &state,
        &props,
        &project_id,
        "Monitor",
        DatabaseRequestType::Read,
        None,
    )
    .await?;
    let reachable: Vec<MonitorRecord> = state
        .store
        .list_monitors_in_project(&project_id)
        .await?
        .into_iter()
        .filter(|m| reachable_ids.allows_monitor(m, &props, DatabaseRequestType::Read))
        .collect();
    let matching: Vec<Value> =
        find_kubernetes_warning_events_monitors(reachable, &cluster_identifier)
            .into_iter()
            .map(|m| json!({ "_id": m.id, "name": m.name }))
            .collect();
    Ok(no_cache_json(json!({ "monitors": matching })))
}

pub(in super::super) async fn host_service_monitors(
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
    let reachable_ids = reachable_record_ids(
        &state,
        &props,
        &project_id,
        "Monitor",
        DatabaseRequestType::Read,
        None,
    )
    .await?;
    let reachable: Vec<MonitorRecord> = state
        .store
        .list_monitors_in_project(&project_id)
        .await?
        .into_iter()
        .filter(|m| reachable_ids.allows_monitor(m, &props, DatabaseRequestType::Read))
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

pub(in super::super) async fn series_open_records(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let records = open_records_of_series(state, props, payload).await;
    Ok(refused_in_error(records))
}

async fn open_records_of_series(
    state: Arc<CoreDomainState>,
    props: InteractionProps,
    payload: Map<String, Value>,
) -> Result<Response, DomainError> {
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

pub(in super::super) async fn list_telemetry(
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
    let reachable_ids = match reachable_record_ids(
        &state,
        &props,
        &project_id,
        "Monitor",
        DatabaseRequestType::Read,
        Some(&monitor_ids),
    )
    .await
    {
        Ok(ids) => ids,
        Err(
            DomainError::NotAuthorized(_)
            | DomainError::Forbidden(_)
            | DomainError::PaymentRequired(_),
        ) => ReachableIds::Set(HashSet::new()),
        Err(err) => return Err(err),
    };
    let reachable: Vec<String> = {
        let mut allowed = Vec::with_capacity(monitor_ids.len());
        for mid in &monitor_ids {
            if let Some(m) = state.store.get_monitor(mid).await? {
                if m.project_id.eq_ignore_ascii_case(&project_id)
                    && reachable_ids.allows_monitor(&m, &props, DatabaseRequestType::Read)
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
pub(in super::super) async fn active_monitor_limit(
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
pub(in super::super) async fn active_monitor_plan_limit(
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

pub(in super::super) async fn refresh_monitor_status(
    State(state): State<Arc<CoreDomainState>>,
    Path(monitor_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let mid = parse_uuid(&monitor_id, "Invalid monitorId.")?;
    crate::assert_safe_cookie_get_mutation(&headers, &qp)?;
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

pub(in super::super) async fn monitor_uptime_summary(
    State(state): State<Arc<CoreDomainState>>,
    Path(monitor_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp.clone(), None).await?;
    let summary = uptime_summary_of_monitor(state, props, monitor_id, qp).await;
    Ok(refused_in_error(summary))
}

async fn uptime_summary_of_monitor(
    state: Arc<CoreDomainState>,
    props: InteractionProps,
    monitor_id: String,
    qp: HashMap<String, String>,
) -> Result<Response, DomainError> {
    let mid = parse_uuid(&monitor_id, "Invalid monitorId.")?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_read(
        &props,
        &project_id,
        &MONITOR_STATUS_TIMELINE,
        READ_MONITOR_HISTORY_REFUSED_MESSAGE,
    )?;
    let zone = parse_iana_timezone(qp.get("timezone").map(String::as_str))?;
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
    let history = Span::history(state.now_ms(), zone);
    let monitor = std::slice::from_ref(&mid);
    let periods = state.store.list_status_periods(monitor, history).await?;
    let statuses = state.store.list_monitor_statuses(&project_id).await?;
    let summary = monitor_summary(&mid, zone, history, &periods, &statuses);
    Ok(no_cache_json(summary))
}

pub(in super::super) async fn cloud_resource_suggestions(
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
    // another project, or is hidden by label or `Owned` permissions (`#13942`, `#14075`, `#16555`).
    let Some(monitor) = state
        .store
        .get_monitor(&mid)
        .await?
        .filter(|m| m.project_id.eq_ignore_ascii_case(&project_id))
    else {
        return Ok(no_cache_json(json!({ "suggestions": [] })));
    };
    let can_reach = match caller_can_reach_record(
        &state,
        &props,
        &project_id,
        RecordReachTarget {
            table_name: "Monitor",
            record_id: &monitor.id,
            op: read,
            fallback_model: &MONITOR,
            fallback_label_ids: &monitor.label_ids,
        },
    )
    .await
    {
        Ok(allowed) => allowed,
        Err(
            DomainError::NotAuthorized(_)
            | DomainError::Forbidden(_)
            | DomainError::PaymentRequired(_),
        ) => false,
        Err(err) => return Err(err),
    };
    if !can_reach {
        return Ok(no_cache_json(json!({ "suggestions": [] })));
    }
    let hosts = extract_hosts_from_monitor_steps(monitor.monitor_steps.as_ref());
    let keeps_off_private_networks =
        state.config.billing_enabled || state.config.data_source_block_private_addresses;
    let names = names_of_hosts(state.dns.as_deref(), &hosts, keeps_off_private_networks).await;
    let suggestions = state
        .store
        .suggest_cloud_resources_for_monitor(&project_id, &monitor.id, &names, &props)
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
