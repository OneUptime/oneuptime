//! MonitorGroupAPI, ProbeAPI, and PacketCaptureAPI handlers.

use super::*;
use crate::network_parity::iso_from_ms;
use crate::state::PacketCaptureRecord;
use ou_base_api::wire_response::encode_row_for_wire;
use ou_db_pg::FindBy;

/// `Probe` (`Models/DatabaseModels/Probe.ts`).
const PROBE: ModelPermissions = ModelPermissions::from_ir(ou_schema_ir::table_permissions::PROBE);

// ============================================================================
// MonitorGroupAPI Handlers
// ============================================================================

/// The monitors of the project's monitor group `group_id`, the group read
/// with `props` via `PgService` (evaluating label AND `Owned` scopes, `#16555`).
/// A group the caller does not reach is refused with 400 `"Monitor group not found."` (`#14075`).
pub(super) async fn require_monitor_group_monitors(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
    group_id: &str,
) -> Result<Vec<MonitorRecord>, DomainError> {
    let read = DatabaseRequestType::Read;
    check_model_permissions(&MONITOR_GROUP, props, read)?;
    let Some(group) = state
        .store
        .get_monitor_group(group_id)
        .await?
        .filter(|g| g.project_id.eq_ignore_ascii_case(project_id))
    else {
        return Err(DomainError::BadData("Monitor group not found.".to_string()));
    };
    let can_reach = caller_can_reach_record(
        state,
        props,
        project_id,
        RecordReachTarget {
            table_name: "MonitorGroup",
            record_id: &group.id,
            op: read,
            fallback_model: &MONITOR_GROUP,
            fallback_label_ids: &group.label_ids,
        },
    )
    .await?;
    if !can_reach {
        return Err(DomainError::BadData("Monitor group not found.".to_string()));
    }
    let mut out = Vec::new();
    for mid in &group.monitor_ids {
        if let Some(m) = state.store.get_monitor(mid).await? {
            if m.project_id.eq_ignore_ascii_case(project_id) {
                out.push(m);
            }
        }
    }
    Ok(out)
}

pub(super) async fn monitor_group_current_status(
    State(state): State<Arc<CoreDomainState>>,
    Path(group_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let gid = parse_uuid(&group_id, "Invalid monitorGroupId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let monitors: Vec<MonitorRecord> =
        require_monitor_group_monitors(&state, &props, &project_id, &gid)
            .await?
            .into_iter()
            .filter(|m| !m.is_archived)
            .collect();
    let statuses = state.store.list_monitor_statuses(&project_id).await?;
    let by_id: HashMap<String, &MonitorStatusRecord> = statuses
        .iter()
        .map(|s| (s.id.to_ascii_lowercase(), s))
        .collect();
    let operational = statuses
        .iter()
        .find(|s| s.is_operational_state)
        .ok_or_else(|| DomainError::BadData("Operational state not found.".to_string()))?;

    let mut worst = operational;
    for m in &monitors {
        // Frozen monitors (archived or active monitoring switched off) are excluded from group
        // status roll-up (`MonitorGroupService.getCurrentStatus` / `FrozenMonitorResources.withoutFrozenMonitors`).
        // Monitors temporarily paused by a manual incident or scheduled maintenance stay included.
        if m.is_archived || m.is_monitoring_off {
            continue;
        }
        if let Some(st) = by_id.get(&m.current_monitor_status_id.to_ascii_lowercase()) {
            if st.priority > worst.priority {
                worst = st;
            }
        }
    }
    Ok(Json(json!({
        "_id": worst.id,
        "name": worst.name,
        "color": { "_type": "Color", "value": worst.color },
        "priority": worst.priority,
        "isOperationalState": worst.is_operational_state,
        "isOfflineState": worst.is_offline_state,
    })))
}

pub(super) async fn monitor_group_timeline(
    State(state): State<Arc<CoreDomainState>>,
    Path(group_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let gid = parse_uuid(&group_id, "Invalid monitorGroupId.")?;
    let payload = if body.is_empty() {
        Map::new()
    } else {
        parse_json_object(&body)?
    };
    let props = authenticate(&state, &headers, HashMap::new(), qp.clone(), Some(payload)).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let monitors: Vec<MonitorRecord> =
        require_monitor_group_monitors(&state, &props, &project_id, &gid)
            .await?
            .into_iter()
            .filter(|m| !m.is_archived)
            .collect();
    let events = status_events(&state, &project_id, &monitors).await?;
    // Every event is served, whatever these two say (Node's `Response.sendJsonArrayResponse`).
    let of_query = |name: &str| qp.get(name).and_then(|number| number.parse::<u64>().ok());
    Ok(Json(json!({
        "count": events.len(),
        "data": events,
        "skip": of_query("skip").unwrap_or(0),
        "limit": of_query("limit").unwrap_or(10),
    })))
}

/// The status events of `monitors` that touch the last 90 days, oldest first, as the API's list of
/// `MonitorStatusTimeline` answers them (Node's `MonitorGroupService.getStatusTimeline`).
async fn status_events(
    state: &CoreDomainState,
    project_id: &str,
    monitors: &[MonitorRecord],
) -> Result<Vec<Value>, DomainError> {
    let table = find_table("MonitorStatusTimeline").ok_or_else(|| {
        DomainError::Internal("MonitorStatusTimeline table missing from schema.".to_string())
    })?;
    let now = DateTime::from_timestamp_millis(state.now_ms()).unwrap_or_else(Utc::now);
    let from = now - chrono::Duration::days(90);
    let Some(pool) = state.store.pg_pool() else {
        let rows = status_events_in_memory(state, project_id, monitors, from).await?;
        let rows = rows.into_iter();
        return Ok(rows
            .map(|row| encode_row_for_wire(table, row).into())
            .collect());
    };
    if monitors.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<&str> = monitors.iter().map(|monitor| monitor.id.as_str()).collect();
    let query = Map::from_iter([
        (
            "monitorId".to_string(),
            json!({ "_type": "Includes", "value": ids }),
        ),
        (
            "startsAt".to_string(),
            json!({ "_type": "LessThanOrEqual", "value": now }),
        ),
        (
            "endsAt".to_string(),
            json!({ "_type": "GreaterThanOrNull", "value": from }),
        ),
    ]);
    let status = json!({
        "_id": true, "name": true, "color": true, "isOperationalState": true, "priority": true,
    });
    let mut find_by = FindBy::new(query, InteractionProps::root());
    find_by.select = Some(Map::from_iter([
        ("_id".to_string(), json!(true)),
        ("createdAt".to_string(), json!(true)),
        ("monitorId".to_string(), json!(true)),
        ("startsAt".to_string(), json!(true)),
        ("endsAt".to_string(), json!(true)),
        ("isMonitoringOff".to_string(), json!(true)),
        ("monitorStatus".to_string(), status),
    ]));
    find_by.sort = Some(Map::from_iter([("startsAt".to_string(), json!("ASC"))]));
    let service = pg_service_for_monitors(state, pool);
    let rows = service.find_with(table, find_by).await?.rows.into_iter();
    Ok(rows
        .map(|row| encode_row_for_wire(table, row).into())
        .collect())
}

/// What [`status_events`] reads, of a store without PostgreSQL.
async fn status_events_in_memory(
    state: &CoreDomainState,
    project_id: &str,
    monitors: &[MonitorRecord],
    from: DateTime<Utc>,
) -> Result<Vec<Map<String, Value>>, DomainError> {
    let statuses = state.store.list_monitor_statuses(project_id).await?;
    let mut events = Vec::new();
    for monitor in monitors {
        let mut rows = state.store.list_monitor_timeline(&monitor.id).await?;
        rows.retain(|row| {
            let is_over = |ends_at: i64| ends_at < from.timestamp_millis();
            row.starts_at_ms <= state.now_ms() && !row.ends_at_ms.is_some_and(is_over)
        });
        events.append(&mut rows);
    }
    events.sort_by_key(|row| row.starts_at_ms);
    let moment = |ms: i64| json!(DateTime::from_timestamp_millis(ms));
    Ok(events
        .into_iter()
        .map(|row| {
            let status = statuses
                .iter()
                .find(|status| status.id.eq_ignore_ascii_case(&row.monitor_status_id))
                .map(|status| {
                    json!({
                        "_id": status.id,
                        "name": status.name,
                        "color": status.color,
                        "isOperationalState": status.is_operational_state,
                        "priority": status.priority,
                    })
                });
            Map::from_iter([
                ("_id".to_string(), json!(row.id)),
                ("createdAt".to_string(), moment(row.starts_at_ms)),
                ("monitorId".to_string(), json!(row.monitor_id)),
                ("startsAt".to_string(), moment(row.starts_at_ms)),
                ("endsAt".to_string(), json!(row.ends_at_ms.map(moment))),
                ("isMonitoringOff".to_string(), json!(row.is_monitoring_off)),
                ("monitorStatus".to_string(), json!(status)),
            ])
        })
        .collect())
}

pub(super) async fn monitor_group_monitoring_summary(
    State(state): State<Arc<CoreDomainState>>,
    Path(group_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let gid = parse_uuid(&group_id, "Invalid monitorGroupId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let monitors: Vec<MonitorRecord> =
        require_monitor_group_monitors(&state, &props, &project_id, &gid)
            .await?
            .into_iter()
            .filter(|m| !m.is_archived)
            .collect();
    let off_count = monitors.iter().filter(|m| m.is_monitoring_off).count();
    Ok(Json(json!({
        "monitorCount": monitors.len(),
        "monitoringOffCount": off_count,
    })))
}

pub(super) async fn monitor_group_switch_monitoring(
    state: Arc<CoreDomainState>,
    group_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    turn_off: bool,
) -> Result<Json<Value>, DomainError> {
    let gid = parse_uuid(&group_id, "Invalid monitorGroupId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_server_product_is_on(&state, ProductKey::Monitors).await?;
    assert_credential_can_write(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let monitors: Vec<MonitorRecord> =
        require_monitor_group_monitors(&state, &props, &project_id, &gid)
            .await?
            .into_iter()
            .filter(|m| !m.is_archived)
            .collect();
    let total_count = monitors.len();
    let initial_off_count = monitors.iter().filter(|m| m.is_monitoring_off).count();
    let now_ms = state.now_ms();
    // Node switches them with `MonitorService.updateBy` made with the caller's props:
    // the Monitor table's hooks, RBAC, and `isArchived: false` filter run on PG.
    let update = DatabaseRequestType::Update;
    let to_switch: Vec<MonitorRecord> = monitors
        .into_iter()
        .filter(|m| m.is_monitoring_off != turn_off)
        .collect();
    if !to_switch.is_empty() {
        check_model_permissions(&MONITOR, &props, update)?;
    }

    if let (Some(pool), Some(monitor_table)) =
        (state.store.pg_pool(), ou_db_pg::find_table("Monitor"))
    {
        let mut changed_count = 0usize;
        if !to_switch.is_empty() {
            let to_switch_ids: Vec<String> = to_switch.iter().map(|m| m.id.clone()).collect();
            let switched_by = super::global_probe_follow_up::switched_by_markdown(
                &state,
                props.user_id.as_deref(),
                &project_id,
            )
            .await;
            let update_props = enrich_props_for_project(pool, &props, &project_id).await?;
            let mut query = Map::new();
            query.insert(
                "_id".to_string(),
                json!({ "_type": "Includes", "value": to_switch_ids }),
            );
            query.insert("projectId".to_string(), Value::String(project_id.clone()));
            query.insert("isArchived".to_string(), Value::Bool(false));
            query.insert(
                "disableActiveMonitoring".to_string(),
                Value::Bool(!turn_off),
            );
            let mut data = Map::new();
            data.insert("disableActiveMonitoring".to_string(), Value::Bool(turn_off));
            let mut update_by = ou_db_pg::UpdateBy::new(query, data, update_props);
            update_by.limit = ou_wire::LIMIT_PER_PROJECT;

            let service = pg_service_for_monitors(&state, pool);
            let updated = service
                .update_by(monitor_table, update_by)
                .await
                .map_err(DomainError::from)?;
            changed_count = updated as usize;

            // If Monitor status hooks weren't wired on `state.records`, idempotently ensure
            // monitoring-switch timeline entries exist for monitors that actually switched.
            if changed_count > 0 && state.records.is_none() {
                let switch_root_cause =
                    monitoring_switch_root_cause_for(turn_off, switched_by.as_str());
                let after = require_monitor_group_monitors(&state, &props, &project_id, &gid)
                    .await?
                    .into_iter()
                    .filter(|m| !m.is_archived && m.is_monitoring_off == turn_off);
                for m in after {
                    if let Some(latest) = state
                        .store
                        .list_monitor_timeline(&m.id)
                        .await?
                        .pop()
                        .filter(|latest| latest.is_monitoring_off != turn_off)
                    {
                        MonitorStatusTimelineEngine::record_status_change(
                            &state,
                            RecordMonitorStatusInput {
                                project_id: project_id.clone(),
                                monitor_id: m.id,
                                monitor_status_id: latest.monitor_status_id,
                                is_operational: latest.is_operational,
                                is_monitoring_off: turn_off,
                                starts_at_ms: now_ms,
                                state_change_log: None,
                                root_cause: Some(switch_root_cause.clone()),
                                is_owner_notified: true,
                            },
                        )
                        .await?;
                    }
                }
            }
        }

        let after_monitors: Vec<MonitorRecord> =
            require_monitor_group_monitors(&state, &props, &project_id, &gid)
                .await?
                .into_iter()
                .filter(|m| !m.is_archived)
                .collect();
        let after_off_count = after_monitors
            .iter()
            .filter(|m| m.is_monitoring_off)
            .count();
        return Ok(Json(json!({
            "monitorCount": after_monitors.len(),
            "monitoringOffCount": after_off_count,
            "changedCount": changed_count,
        })));
    }

    let mut switched = 0usize;
    let switched_by = if !to_switch.is_empty() {
        super::global_probe_follow_up::switched_by_markdown(
            &state,
            props.user_id.as_deref(),
            &project_id,
        )
        .await
    } else {
        ou_markdown::MarkdownText::default()
    };
    let to_switch_ids: Vec<String> = to_switch.iter().map(|m| m.id.clone()).collect();
    let reachable_updates = if to_switch.is_empty() {
        ReachableIds::All
    } else {
        reachable_record_ids(
            &state,
            &props,
            &project_id,
            "Monitor",
            update,
            Some(&to_switch_ids),
        )
        .await?
    };
    let switch_root_cause = monitoring_switch_root_cause_for(turn_off, switched_by.as_str());
    for mut m in to_switch
        .into_iter()
        .filter(|m| reachable_updates.allows_monitor(m, &props, update))
    {
        m.is_monitoring_off = turn_off;
        let monitor_id = m.id.clone();
        state.store.upsert_monitor(m).await?;
        if let Some(latest) = state
            .store
            .list_monitor_timeline(&monitor_id)
            .await?
            .pop()
            .filter(|latest| latest.is_monitoring_off != turn_off)
        {
            MonitorStatusTimelineEngine::record_status_change(
                &state,
                RecordMonitorStatusInput {
                    project_id: project_id.clone(),
                    monitor_id,
                    monitor_status_id: latest.monitor_status_id,
                    is_operational: latest.is_operational,
                    is_monitoring_off: turn_off,
                    starts_at_ms: now_ms,
                    state_change_log: None,
                    root_cause: Some(switch_root_cause.clone()),
                    is_owner_notified: true,
                },
            )
            .await?;
        }
        switched += 1;
    }
    let monitoring_off_count = if turn_off {
        initial_off_count.saturating_add(switched)
    } else {
        initial_off_count.saturating_sub(switched)
    };
    Ok(Json(json!({
        "monitorCount": total_count,
        "monitoringOffCount": monitoring_off_count,
        "changedCount": switched,
    })))
}

/// Why a status event marks monitoring turned off or back on, when no person
/// is named (Node's `getMonitoringSwitchRootCause`).
pub fn monitoring_switch_root_cause(is_monitoring_off: bool) -> String {
    monitoring_switch_root_cause_for(is_monitoring_off, "")
}

/// Why a status event marks monitoring turned off or back on, attributing
/// `switched_by` (Markdown link or plain text from `FeedPersonName`) when a
/// person turned the switch (Node's `getMonitoringSwitchRootCause`).
pub fn monitoring_switch_root_cause_for(is_monitoring_off: bool, switched_by: &str) -> String {
    let (nobody, somebody, then) = if is_monitoring_off {
        (
            "Monitoring is off.",
            " turned off monitoring.",
            "Nothing checks the monitor until it is turned back on, so its status stays at the last one recorded, and uptime, status pages and SLOs leave this time out.",
        )
    } else {
        (
            "Monitoring was turned back on.",
            " turned monitoring back on.",
            "Uptime, status pages and SLOs count the monitor's time again from here.",
        )
    };
    if switched_by.is_empty() {
        format!("{nobody} {then}")
    } else {
        format!("{switched_by}{somebody} {then}")
    }
}

pub(super) async fn monitor_group_turn_off(
    State(st): State<Arc<CoreDomainState>>,
    Path(gid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    monitor_group_switch_monitoring(st, gid, headers, qp, true).await
}

pub(super) async fn monitor_group_turn_on(
    State(st): State<Arc<CoreDomainState>>,
    Path(gid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    monitor_group_switch_monitoring(st, gid, headers, qp, false).await
}

pub(super) async fn monitor_group_uptime_summary(
    State(state): State<Arc<CoreDomainState>>,
    Path(group_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp.clone(), None).await?;
    let summary = uptime_summary_of_group(state, props, group_id, qp).await;
    Ok(refused_in_error(summary))
}

async fn uptime_summary_of_group(
    state: Arc<CoreDomainState>,
    props: InteractionProps,
    group_id: String,
    qp: HashMap<String, String>,
) -> Result<Response, DomainError> {
    let gid = parse_uuid(&group_id, "Invalid monitorGroupId.")?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_read(
        &props,
        &project_id,
        &MONITOR_STATUS_TIMELINE,
        READ_GROUP_HISTORY_REFUSED_MESSAGE,
    )?;
    let zone = parse_iana_timezone(qp.get("timezone").map(String::as_str))?;
    let monitors: Vec<String> = require_monitor_group_monitors(&state, &props, &project_id, &gid)
        .await?
        .into_iter()
        .filter(|m| !m.is_archived)
        .map(|m| m.id)
        .collect();
    let history = Span::history(state.now_ms(), zone);
    let periods = state.store.list_status_periods(&monitors, history).await?;
    let statuses = state.store.list_monitor_statuses(&project_id).await?;
    let summary = group_summary(&gid, zone, history, &periods, &statuses);
    Ok(no_cache_json(summary))
}

// ============================================================================
// ProbeAPI Handlers
// ============================================================================

pub(super) const GLOBAL_PROBE_FIELDS: &[&str] = &[
    "_id",
    "name",
    "description",
    "lastAlive",
    "iconFileId",
    "connectionStatus",
    "shouldAutoEnableProbeOnNewMonitors",
    "isGlobalProbe",
    "checksLateSince",
    "checksLastLateAt",
    "checksLastLateDueAt",
    "devicePollsLateSince",
    "devicePollsLastLateAt",
    "devicePollsLastLateDueAt",
];

pub(super) const GLOBAL_PROBE_SELECT_ONLY_FIELDS: &[&str] =
    &["snmpTrapReceiver", "reportedVersion"];

pub(super) const DEFAULT_GLOBAL_PROBE_SELECT: &[&str] = &[
    "name",
    "description",
    "lastAlive",
    "iconFileId",
    "connectionStatus",
    "shouldAutoEnableProbeOnNewMonitors",
];

pub(super) const GLOBAL_PROBES_MAX_LIMIT: i64 = 10_000;

pub(super) fn opt_iso(ms: Option<i64>) -> Value {
    match ms.and_then(DateTime::<Utc>::from_timestamp_millis) {
        Some(dt) => Value::String(dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
        None => Value::Null,
    }
}

pub(super) fn serialize_global_probe(
    probe: &ProbeRecord,
    selected: Option<&HashSet<String>>,
) -> Value {
    let mut obj = Map::new();
    obj.insert("_id".to_string(), Value::String(probe.id.clone()));
    let want = |field: &str| match selected {
        Some(set) => set.contains(field),
        None => DEFAULT_GLOBAL_PROBE_SELECT.contains(&field),
    };
    if want("name") {
        obj.insert("name".to_string(), Value::String(probe.name.clone()));
    }
    if want("description") {
        obj.insert(
            "description".to_string(),
            probe.description.clone().map_or(Value::Null, Value::String),
        );
    }
    if want("lastAlive") {
        obj.insert("lastAlive".to_string(), opt_iso(probe.last_alive_ms));
    }
    if want("iconFileId") {
        obj.insert(
            "iconFileId".to_string(),
            probe
                .icon_file_id
                .clone()
                .map_or(Value::Null, Value::String),
        );
    }
    if want("connectionStatus") {
        obj.insert(
            "connectionStatus".to_string(),
            Value::String(probe.connection_status.clone()),
        );
    }
    if want("shouldAutoEnableProbeOnNewMonitors") {
        obj.insert(
            "shouldAutoEnableProbeOnNewMonitors".to_string(),
            Value::Bool(probe.should_auto_enable_probe_on_new_monitors),
        );
    }
    if want("isGlobalProbe") {
        obj.insert(
            "isGlobalProbe".to_string(),
            Value::Bool(probe.is_global_probe),
        );
    }
    if want("checksLateSince") {
        obj.insert(
            "checksLateSince".to_string(),
            opt_iso(probe.checks_late_since_ms),
        );
    }
    if want("checksLastLateAt") {
        obj.insert(
            "checksLastLateAt".to_string(),
            opt_iso(probe.checks_last_late_at_ms),
        );
    }
    if want("checksLastLateDueAt") {
        obj.insert(
            "checksLastLateDueAt".to_string(),
            opt_iso(probe.checks_last_late_due_at_ms),
        );
    }
    if want("devicePollsLateSince") {
        obj.insert(
            "devicePollsLateSince".to_string(),
            opt_iso(probe.device_polls_late_since_ms),
        );
    }
    if want("devicePollsLastLateAt") {
        obj.insert(
            "devicePollsLastLateAt".to_string(),
            opt_iso(probe.device_polls_last_late_at_ms),
        );
    }
    if want("devicePollsLastLateDueAt") {
        obj.insert(
            "devicePollsLastLateDueAt".to_string(),
            opt_iso(probe.device_polls_last_late_due_at_ms),
        );
    }
    if want("snmpTrapReceiver") {
        obj.insert(
            "snmpTrapReceiver".to_string(),
            probe_valkey::sanitize_snmp_trap_receiver(probe.snmp_trap_receiver.as_ref()),
        );
    }
    if want("reportedVersion") {
        obj.insert(
            "reportedVersion".to_string(),
            probe
                .reported_version
                .clone()
                .map_or(Value::Null, Value::String),
        );
    }
    Value::Object(obj)
}

pub(super) async fn list_global_probes(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp.clone(), None).await?;
    assert_credentials_present(&props)?;

    let skip = qp
        .get("skip")
        .and_then(|s| s.parse::<i64>().ok())
        .or_else(|| payload.get("skip").and_then(Value::as_i64))
        .unwrap_or(0);
    if skip < 0 {
        return Err(DomainError::BadData(
            "Skip should be greater than or equal to 0".to_string(),
        ));
    }
    let limit = qp
        .get("limit")
        .and_then(|s| s.parse::<i64>().ok())
        .or_else(|| payload.get("limit").and_then(Value::as_i64))
        .unwrap_or(10);
    if limit <= 0 {
        return Err(DomainError::BadData(
            "Limit should be greater than 0".to_string(),
        ));
    }
    if limit > GLOBAL_PROBES_MAX_LIMIT {
        return Err(DomainError::BadData(format!(
            "Limit should be less than {GLOBAL_PROBES_MAX_LIMIT}"
        )));
    }

    if let Some(qobj) = payload.get("query").and_then(Value::as_object) {
        for key in qobj.keys() {
            if !GLOBAL_PROBE_FIELDS.contains(&key.as_str()) {
                return Err(DomainError::BadData(format!(
                    "Global probes cannot be filtered on {key}."
                )));
            }
        }
    }
    if let Some(sobj) = payload.get("sort").and_then(Value::as_object) {
        for key in sobj.keys() {
            if !GLOBAL_PROBE_FIELDS.contains(&key.as_str()) {
                return Err(DomainError::BadData(format!(
                    "Global probes cannot be sorted on {key}."
                )));
            }
        }
    }
    if let Some(search) = payload.get("search").and_then(Value::as_object) {
        if let Some(field) = search.get("field").and_then(Value::as_str) {
            if !GLOBAL_PROBE_FIELDS.contains(&field) {
                return Err(DomainError::BadData(format!(
                    "Global probes cannot be searched on {field}."
                )));
            }
        }
    }

    let selected: Option<HashSet<String>> =
        payload.get("select").and_then(Value::as_object).map(|sel| {
            sel.iter()
                .filter(|(_, v)| v.as_bool().unwrap_or(false))
                .map(|(k, _)| k.clone())
                .filter(|k| {
                    GLOBAL_PROBE_FIELDS.contains(&k.as_str())
                        || GLOBAL_PROBE_SELECT_ONLY_FIELDS.contains(&k.as_str())
                })
                .collect()
        });

    let probes = state.store.list_probes().await?;
    let mut global: Vec<ProbeRecord> = probes
        .into_iter()
        .filter(|p| p.is_global_probe && p.project_id.is_none())
        .collect();

    if let Some(qobj) = payload.get("query").and_then(Value::as_object) {
        if let Some(id_filter) = qobj.get("_id").and_then(Value::as_str) {
            global.retain(|p| p.id.eq_ignore_ascii_case(id_filter));
        }
        if let Some(name_filter) = qobj.get("name").and_then(Value::as_str) {
            global.retain(|p| p.name == name_filter);
        }
        if let Some(status_filter) = qobj.get("connectionStatus").and_then(Value::as_str) {
            global.retain(|p| p.connection_status.eq_ignore_ascii_case(status_filter));
        }
    }

    let total_count = global.len();
    let skip_usize = usize::try_from(skip).unwrap_or(0);
    let limit_usize = usize::try_from(limit).unwrap_or(10);
    let page: Vec<Value> = global
        .iter()
        .skip(skip_usize)
        .take(limit_usize)
        .map(|p| serialize_global_probe(p, selected.as_ref()))
        .collect();

    Ok(Json(json!({
        "data": page,
        "count": total_count,
        "skip": skip,
        "limit": limit,
    })))
}

/// First release in which a global Runner takes AI code fixes (`GLOBAL_RUNNER_CODE_FIXES_SINCE_VERSION`).
pub const GLOBAL_RUNNER_CODE_FIXES_SINCE_VERSION: &str = "14.0.94";

pub(super) fn is_valid_semver_tag_list(raw: &str) -> bool {
    !raw.is_empty()
        && raw.split('.').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

pub(super) fn parse_semver_version(raw: &str) -> Option<(u64, u64, u64, Option<String>)> {
    let trimmed = raw.trim();
    let capped: String = trimmed.chars().take(100).collect();
    let normalized = capped
        .strip_prefix('v')
        .or_else(|| capped.strip_prefix('V'))
        .unwrap_or(&capped);
    if normalized.is_empty() {
        return None;
    }
    let (before_build, build_opt) = match normalized.split_once('+') {
        Some((left, right)) => (left, Some(right)),
        None => (normalized, None),
    };
    if let Some(build) = build_opt {
        if !is_valid_semver_tag_list(build) {
            return None;
        }
    }
    let (core, pre_opt) = match before_build.split_once('-') {
        Some((left, right)) => (left, Some(right)),
        None => (before_build, None),
    };
    if let Some(pre) = pre_opt {
        if !is_valid_semver_tag_list(pre) {
            return None;
        }
    }
    let mut parts = core.split('.');
    let major_s = parts.next()?;
    let minor_s = parts.next()?;
    let patch_s = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    for part in [major_s, minor_s, patch_s] {
        if part.is_empty() || part.len() > 10 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let major = major_s.parse::<u64>().ok()?;
    let minor = minor_s.parse::<u64>().ok()?;
    let patch = patch_s.parse::<u64>().ok()?;
    Some((major, minor, patch, pre_opt.map(str::to_string)))
}

pub(super) fn is_global_runner_release_taking_code_fixes(version: Option<&str>) -> bool {
    let Some((major, minor, patch, prerelease)) = version.and_then(parse_semver_version) else {
        return false;
    };
    match (major, minor, patch).cmp(&(14, 0, 94)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => prerelease.is_none(),
    }
}

/// Computes whether a global Runner takes AI code fixes (`RunnerCodeFixes.doesRunnerTakeCodeFixes`).
pub fn does_runner_take_code_fixes(runner: &GlobalRunnerRecord) -> bool {
    if runner.can_run_code_fixes == Some(false) {
        return false;
    }
    if runner.takes_code_fixes == Some(true) {
        return true;
    }
    if runner.takes_code_fixes == Some(false) {
        return false;
    }
    if runner.last_alive_ms.is_none() {
        return true;
    }
    is_global_runner_release_taking_code_fixes(runner.agent_version.as_deref())
}

pub(super) fn serialize_global_runner(runner: &GlobalRunnerRecord) -> Value {
    let mut obj = Map::new();
    obj.insert("_id".to_string(), Value::String(runner.id.clone()));
    obj.insert("name".to_string(), Value::String(runner.name.clone()));
    obj.insert(
        "description".to_string(),
        runner
            .description
            .clone()
            .map_or(Value::Null, Value::String),
    );
    obj.insert("lastAlive".to_string(), opt_iso(runner.last_alive_ms));
    obj.insert(
        "canRunRunbooks".to_string(),
        Value::Bool(runner.can_run_runbooks),
    );
    obj.insert(
        "isGlobalRunner".to_string(),
        Value::Bool(runner.is_global_runner),
    );
    obj.insert(
        "takesCodeFixes".to_string(),
        Value::Bool(does_runner_take_code_fixes(runner)),
    );
    Value::Object(obj)
}

pub(super) async fn list_global_runners(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_credentials_present(&props)?;

    let runners = state.store.list_global_runners().await?;
    let count = runners.len();
    let data: Vec<Value> = runners.iter().map(serialize_global_runner).collect();

    Ok(Json(json!({
        "data": data,
        "count": count,
        "skip": 0,
        "limit": count,
    })))
}

pub(super) async fn probe_work_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_credentials_present(&props)?;
    let (is_known, refused_since) =
        probe_valkey::read_probe_work_status(state.cache.as_ref(), state.now_ms()).await;
    Ok(Json(json!({
        "isKnown": is_known,
        "refusedSince": refused_since,
    })))
}

/// What a project probe's own page reads it with (Node's ProbeAPI
/// `/:id/device-poll-capacity`, `/:id/self-checks`, `/:id/key-refusal` and
/// `/:id/recent-problems`): a signed-in member of the project the request
/// names - an API key is refused - holding one of the permissions of each
/// of `required`'s lists, and a probe of that project that their permissions
/// reach, as the list of probes shows it to them: by its labels, and not one that
/// a block with a label takes away. Owned limits which probes they change, not
/// which they read. Another project's probe, a global probe (no project's row), one that
/// does not exist and one they do not reach are refused alike, so the route
/// tells nobody which ids exist elsewhere; a master administrator is held to
/// the project the request names too.
pub(super) async fn require_project_probe(
    state: &CoreDomainState,
    probe_id: &str,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    required: &[(&[&str], &str)],
) -> Result<ProbeRecord, DomainError> {
    let pid = parse_uuid(probe_id, "Probe ID is not valid.")?;
    let props = authenticate(state, headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_member(&props, &project_id)?;
    for (permissions, refusal) in required {
        assert_permitted_in_project(&props, &project_id, permissions, refusal)?;
    }
    let refusal = || DomainError::NotAuthorized(NOT_THIS_PROJECTS_DATA_MESSAGE.to_string());
    let probe = state
        .store
        .get_probe(&pid)
        .await?
        .filter(|probe| {
            probe
                .project_id
                .as_deref()
                .is_some_and(|p| p.eq_ignore_ascii_case(&project_id))
        })
        .ok_or_else(refusal)?;
    let can_reach = caller_can_reach_record(
        state,
        &props,
        &project_id,
        RecordReachTarget {
            table_name: "Probe",
            record_id: &probe.id,
            op: DatabaseRequestType::Read,
            fallback_model: &PROBE,
            fallback_label_ids: &[],
        },
    )
    .await?;
    if can_reach {
        Ok(probe)
    } else {
        Err(refusal())
    }
}

pub(super) async fn probe_device_poll_capacity(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let probe = require_project_probe(
        &state,
        &id,
        &headers,
        qp,
        &[
            (
                PROBE_READ_PERMISSIONS,
                "What a probe needs to keep up takes a role that can read probes.",
            ),
            (
                NETWORK_DEVICE_READ_PERMISSIONS,
                "What a probe needs to keep up takes a role that can read network devices.",
            ),
        ],
    )
    .await?;
    let (device_count, polls_due_per_minute) =
        state.store.get_probe_device_poll_demand(&probe.id).await?;
    let body = probe_valkey::compute_probe_device_poll_capacity(
        state.cache.as_ref(),
        &probe,
        device_count,
        polls_due_per_minute,
        state.now_ms(),
    )
    .await;
    Ok(Json(body))
}

pub(super) async fn probe_self_checks(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let probe = require_project_probe(
        &state,
        &id,
        &headers,
        qp,
        &[(
            PROBE_READ_PERMISSIONS,
            "A probe's self-checks take a role that can read probes.",
        )],
    )
    .await?;
    let mut body =
        probe_valkey::read_probe_self_checks(state.cache.as_ref(), &probe.id, state.now_ms()).await;
    if body
        .get("replicas")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
        && !probe.self_checks.is_empty()
    {
        if let Some(obj) = body.as_object_mut() {
            obj.insert("replicas".to_string(), Value::Array(probe.self_checks));
        }
    }
    Ok(Json(body))
}

pub(super) async fn probe_key_refusal(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let probe = require_project_probe(
        &state,
        &id,
        &headers,
        qp,
        &[(
            PROBE_READ_PERMISSIONS,
            "Why a probe was refused takes a role that can read probes.",
        )],
    )
    .await?;
    let refusal = probe_valkey::read_probe_key_refusal(state.cache.as_ref(), &probe.id)
        .await
        .or(probe.key_refusal);
    Ok(Json(json!({ "refusal": refusal })))
}

pub(super) async fn probe_recent_problems(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    // Its log lines can name what its monitors check: owners and admins only.
    let probe = require_project_probe(
        &state,
        &id,
        &headers,
        qp,
        &[(
            &["ProjectOwner", "ProjectAdmin"],
            "A probe's recent problems and startup settings take a Project Owner or Project Admin.",
        )],
    )
    .await?;
    let mut replicas =
        probe_valkey::read_probe_recent_problems(state.cache.as_ref(), &probe.id, state.now_ms())
            .await;
    if replicas.is_empty() && !probe.recent_problems.is_empty() {
        replicas = probe.recent_problems;
    }
    Ok(Json(json!({ "replicas": replicas })))
}

pub(super) async fn probe_global_recent_problems(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let pid = parse_uuid(&id, "Probe ID is not valid.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let probe = require_global_probe(&state, &pid, "This is not a global probe.").await?;
    let mut replicas =
        probe_valkey::read_probe_recent_problems(state.cache.as_ref(), &probe.id, state.now_ms())
            .await;
    if replicas.is_empty() && !probe.recent_problems.is_empty() {
        replicas = probe.recent_problems;
    }
    Ok(Json(json!({ "replicas": replicas })))
}

/// The global probe `probe_id` names, refused with `refusal` unless it is
/// one: flagged global and of no project, as Node's `findGlobalProbe` asks
/// (`Server/Utils/Probe/GlobalProbeMonitorMove.ts`,
/// `GlobalProbeAddToMonitors.ts`). A probe that does not exist is not one
/// either. Moving and adding change the monitors of every project, so a
/// project's own probe must never be put on them.
pub(super) async fn require_global_probe(
    state: &CoreDomainState,
    probe_id: &str,
    refusal: &str,
) -> Result<ProbeRecord, DomainError> {
    state
        .store
        .get_probe(probe_id)
        .await?
        .filter(|probe| probe.is_global_probe && probe.project_id.is_none())
        .ok_or_else(|| DomainError::BadData(refusal.to_string()))
}

/// [`require_global_probe`] for a move, which finds its probes by their IDs
/// as written, against the lower case Postgres answers with
/// (`GlobalProbeMonitorMove.findGlobalProbe`): one named in capitals is none.
pub(super) async fn require_global_probe_as_written(
    state: &CoreDomainState,
    probe_id: &str,
    refusal: &str,
) -> Result<ProbeRecord, DomainError> {
    if probe_id != probe_id.to_ascii_lowercase() {
        return Err(DomainError::BadData(refusal.to_string()));
    }
    require_global_probe(state, probe_id, refusal).await
}

/// The probe ID `id` names, as written, once it is a UUID: refused as Node
/// refuses one that is not.
pub(super) fn probe_id_as_written(id: &str, refusal: &str) -> Result<String, DomainError> {
    parse_uuid(id, refusal)?;
    Ok(id.trim().to_string())
}

/// The probe the path names, refused as Node refuses an ID that is none.
pub(super) fn global_probe_id(id: &str) -> Result<String, DomainError> {
    probe_id_as_written(id, "Probe ID is not valid.")
}

/// Moves every monitor of one global probe to another (Node's ProbeAPI
/// `/:id/move-monitors`, `GlobalProbeMonitorMove.move`): for a master
/// administrator, between two global probes, in one statement that leaves
/// a monitor already on both as it was.
pub(super) async fn probe_move_monitors(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let from_probe_id = global_probe_id(&id)?;
    let to_probe_id = probe_id_as_written(
        payload
            .get(MOVE_MONITORS_TO_FIELD)
            .and_then(Value::as_str)
            .unwrap_or_default(),
        "Pick the global probe to move the monitors to.",
    )?;
    if from_probe_id == to_probe_id {
        return Err(DomainError::BadData(
            "Pick another global probe to move the monitors to.".to_string(),
        ));
    }
    let from_probe = require_global_probe_as_written(
        &state,
        &from_probe_id,
        "The probe to move monitors from is not a global probe.",
    )
    .await?;
    let to_probe = require_global_probe_as_written(
        &state,
        &to_probe_id,
        "The probe to move monitors to is not a global probe.",
    )
    .await?;
    let moved = state
        .store
        .move_global_probe_monitors(
            &from_probe_id,
            &to_probe_id,
            state.now_ms(),
            props.user_id.as_deref(),
        )
        .await?;
    let moved_line = format!(
        "Move Monitors: {} monitor(s) of global probe {} ({from_probe_id}) moved to global probe {} ({to_probe_id}); {} already ran on both and were left as they were. Asked by master admin {}.",
        moved.moved_monitor_ids.len(),
        from_probe.name,
        to_probe.name,
        moved.already_on_target,
        props.user_id.as_deref().unwrap_or("unknown"),
    );
    tracing::info!("{moved_line}");
    super::global_probe_follow_up::follow_up_global_probe_monitors(
        &state,
        &to_probe_id,
        &moved.moved_monitor_ids,
    )
    .await;
    Ok(Json(json!({
        "movedMonitorCount": moved.moved_monitor_ids.len(),
        "alreadyOnTargetMonitorCount": moved.already_on_target,
    })))
}

/// How many monitors a global probe would be added to now (Node's ProbeAPI
/// `GET /:id/add-to-existing-monitors`, `GlobalProbeAddToMonitors.count`).
pub(super) async fn probe_add_to_existing_monitors_preview(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let probe_id = global_probe_id(&id)?;
    require_global_probe(&state, &probe_id, ONLY_A_GLOBAL_PROBE_IS_ADDED_MESSAGE).await?;
    let monitor_count = state
        .store
        .count_monitors_without_probe(&probe_id, PROBED_MONITOR_TYPES)
        .await?;
    Ok(Json(json!({ "monitorCount": monitor_count })))
}

/// Adds a global probe to every monitor it is not on yet, of the types
/// probes check (Node's ProbeAPI `POST /:id/add-to-existing-monitors`,
/// `GlobalProbeAddToMonitors.add`): [`ADD_PROBE_BATCH_SIZE`] monitors a
/// statement, until a statement finds fewer.
pub(super) async fn probe_add_to_existing_monitors(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let probe_id = global_probe_id(&id)?;
    let probe =
        require_global_probe(&state, &probe_id, ONLY_A_GLOBAL_PROBE_IS_ADDED_MESSAGE).await?;
    // Batch after batch, until one comes back short of full.
    let full_batch = usize::try_from(ADD_PROBE_BATCH_SIZE).unwrap_or(usize::MAX);
    let mut added_monitor_ids: Vec<String> = Vec::new();
    let mut last_batch = full_batch;
    while last_batch == full_batch {
        let batch = state
            .store
            .add_probe_to_monitors(
                &probe_id,
                PROBED_MONITOR_TYPES,
                ADD_PROBE_BATCH_SIZE,
                state.now_ms(),
                props.user_id.as_deref(),
            )
            .await?;
        last_batch = batch.len();
        added_monitor_ids.extend(batch);
    }
    let added = added_monitor_ids.len();
    let added_line = format!(
        "Add to Existing Monitors: global probe {} ({probe_id}) added to {added} monitor(s). Asked by master admin {}.",
        probe.name,
        props.user_id.as_deref().unwrap_or("unknown"),
    );
    tracing::info!("{added_line}");
    super::global_probe_follow_up::follow_up_global_probe_monitors(
        &state,
        &probe_id,
        &added_monitor_ids,
    )
    .await;
    Ok(Json(json!({ "addedMonitorCount": added })))
}

// ============================================================================
// PacketCaptureAPI Handlers (Stop + Download with FileOwnership & Audit-Before-Bytes)
// ============================================================================

/// The project's capture `capture_id`, when the caller's grants of `permissions`, those the action
/// asks for, reach it, and their read of captures does, where they hold one. One they do not reach
/// is refused as one the project does not have.
async fn require_packet_capture(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
    capture_id: &str,
    permissions: &[&str],
) -> Result<PacketCaptureRecord, DomainError> {
    let refusal = || DomainError::BadData(PACKET_CAPTURE_NOT_FOUND_MESSAGE.to_string());
    let capture = state
        .store
        .get_packet_capture(project_id, capture_id)
        .await?
        .ok_or_else(refusal)?;
    let Some(pool) = state.store.pg_pool() else {
        return Ok(capture);
    };
    let captures = find_table("PacketCapture").ok_or_else(|| {
        DomainError::Internal("PacketCapture table missing from schema.".to_string())
    })?;
    let id = Uuid::parse_str(&capture.id).map_err(|_| refusal())?;
    let mut caller = enrich_props_for_project(pool, props, project_id).await?;
    caller.is_multi_tenant_request = false;
    let reached = pg_service_for_monitors(state, pool)
        .ids_reached_by(captures, &[id], &caller, permissions)
        .await?;
    if reached.is_empty() {
        Err(refusal())
    } else {
        Ok(capture)
    }
}

/// Node's refusal of a capture that is no longer running.
pub(super) fn capture_already_finished() -> DomainError {
    DomainError::BadData(PACKET_CAPTURE_ALREADY_FINISHED_MESSAGE.to_string())
}

pub(super) async fn packet_capture_stop(
    State(state): State<Arc<CoreDomainState>>,
    Path(capture_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&capture_id, "Invalid packetCaptureId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_server_product_is_on(&state, ProductKey::Network).await?;
    // Stopping mutates capture state: reject read-only credentials (e.g., read-only API key / MCP grant).
    assert_credential_can_write(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        PACKET_CAPTURE_STOP_PERMISSIONS,
        PACKET_CAPTURE_STOP_REFUSED_MESSAGE,
    )?;

    let stop = PACKET_CAPTURE_STOP_PERMISSIONS;
    let capture = require_packet_capture(&state, &props, &project_id, &cid, stop).await?;
    // Only a running capture is asked to stop (Node's
    // `PacketCaptureService.requestStop`): its `stopRequestedAt` is set, the
    // first time only, and it stays Running until its probe, which reads
    // that when it next asks, stops it.
    match capture.status.as_str() {
        "Running" => {}
        "Pending" => {
            return Err(DomainError::BadData(
                PACKET_CAPTURE_NOT_STARTED_MESSAGE.to_string(),
            ))
        }
        _ => return Err(capture_already_finished()),
    }
    // Refused the same way when it finished between the read and the write.
    let asked_at = state
        .store
        .request_packet_capture_stop(&project_id, &capture.id, state.now_ms())
        .await?
        .ok_or_else(capture_already_finished)?;

    // Who stopped it is in the project's audit log, as the capture's update. Another Stop changes
    // nothing, and is not recorded again.
    if capture.stop_requested_at_ms.is_none() {
        let what = ("PacketCapture", "update");
        let of = (capture.id.as_str(), project_id.as_str());
        let stopped = AuditLogEntry::made_by(&props, what, of, state.now_ms()).telling(
            "stopRequestedAt",
            Value::Null,
            json!(iso_from_ms(asked_at)),
        );
        state.store.record_audit_log(stopped).await?;
    }

    Ok(Json(json!({ "result": "ok" })))
}

pub(super) async fn packet_capture_download(
    State(state): State<Arc<CoreDomainState>>,
    Path(capture_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&capture_id, "Invalid packetCaptureId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        PACKET_CAPTURE_DOWNLOAD_PERMISSIONS,
        PACKET_CAPTURE_DOWNLOAD_REFUSED_MESSAGE,
    )?;

    let download = PACKET_CAPTURE_DOWNLOAD_PERMISSIONS;
    let capture = require_packet_capture(&state, &props, &project_id, &cid, download).await?;

    if capture.status != "Completed" {
        return Err(DomainError::BadData(
            PACKET_CAPTURE_FILE_GONE_MESSAGE.to_string(),
        ));
    }
    let Some(file_id) = capture.file_id.as_deref() else {
        return Err(DomainError::BadData(
            PACKET_CAPTURE_FILE_GONE_MESSAGE.to_string(),
        ));
    };

    let Some(file) = state.store.get_file_by_id(file_id).await? else {
        return Err(DomainError::BadData(
            PACKET_CAPTURE_FILE_GONE_MESSAGE.to_string(),
        ));
    };

    // Enforce FileOwnership: stored file MUST belong to capture's exact projectId!
    if !file
        .project_id
        .as_deref()
        .is_some_and(|fp| fp.eq_ignore_ascii_case(&capture.project_id))
    {
        return Err(DomainError::BadData(
            PACKET_CAPTURE_FILE_GONE_MESSAGE.to_string(),
        ));
    }

    // Write audit log entry BEFORE encoding/returning capture bytes!
    let what = ("PacketCapture", "download");
    let of = (capture.id.as_str(), capture.project_id.as_str());
    let downloaded = AuditLogEntry::made_by(&props, what, of, state.now_ms());
    state.store.record_audit_log(downloaded).await?;

    let file_name = if file.name.trim().is_empty() {
        "packet-capture.pcap".to_string()
    } else {
        file.name
    };
    let size_in_bytes = file.bytes.len();
    let base64 = STANDARD.encode(&file.bytes);

    Ok(Json(json!({
        "fileName": file_name,
        "fileType": "application/vnd.tcpdump.pcap",
        "sizeInBytes": size_in_bytes,
        "base64": base64,
    })))
}
