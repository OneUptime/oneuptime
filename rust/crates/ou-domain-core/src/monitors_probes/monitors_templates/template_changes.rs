//! MonitorTemplateChangeAPI lifecycle routes (start, get, active, auto-import, stop, retry).

use super::super::*;
use super::monitor_routes::{assert_member_may_change_templates, require_project_template};
use super::template_sync::{assert_can_delete_template_when_done, enqueue_run_template_changes};
use ou_workers::executors::monitors::{stop_template_change, MONITOR_NOT_REACHED_STOPPED};

/// `NetworkDeviceAutoImportRule`, for a server whose records are in memory.
const AUTO_IMPORT_RULE: ModelPermissions =
    ModelPermissions::from_ir(ou_schema_ir::table_permissions::NETWORK_DEVICE_AUTO_IMPORT_RULE);
const TEMPLATE_CHANGE_NEEDS_USER_MESSAGE: &str = "Changing monitors' template acts as the person who asks for it, so it needs a person signed in to the project.";
const MAX_MONITORS_PER_TEMPLATE_CHANGE: usize = 10_000;

/// How long a change that left monitors out, or failed, is shown once it is done
/// (`MONITOR_TEMPLATE_CHANGE_SHOWN_FOR_MS`).
const TEMPLATE_CHANGE_SHOWN_FOR_MS: i64 = 60 * 60 * 1000;

/// Changes a project's pages show at most (`MONITOR_TEMPLATE_CHANGES_SHOWN_LIMIT`).
const TEMPLATE_CHANGES_SHOWN_LIMIT: usize = 10;

fn require_human_actor_id(props: &InteractionProps) -> Result<Uuid, DomainError> {
    assert_authenticated_user(props)?;
    props
        .user_id
        .as_deref()
        .and_then(|raw| Uuid::parse_str(raw.trim()).ok())
        .ok_or_else(|| DomainError::NotAuthorized(TEMPLATE_CHANGE_NEEDS_USER_MESSAGE.to_string()))
}

async fn persist_template_change_creator(
    state: &CoreDomainState,
    change_id: &str,
    actor_user_id: Uuid,
) -> Result<(), DomainError> {
    let Some(pool) = state.store.pg_pool() else {
        return Ok(());
    };
    let Ok(change_uuid) = Uuid::parse_str(change_id.trim()) else {
        return Ok(());
    };
    sqlx::query(
        r#"UPDATE "MonitorTemplateChange"
           SET "createdByUserId" = $1,
               "createdByActorType" = 'User'
           WHERE "_id" = $2"#,
    )
    .bind(actor_user_id)
    .bind(change_uuid)
    .execute(pool)
    .await
    .map_err(|err| DomainError::Internal(format!("recording template change creator: {err}")))?;
    Ok(())
}

async fn filter_monitor_ids_for_caller(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
    op: DatabaseRequestType,
    candidate_ids: Vec<String>,
) -> Result<Vec<String>, DomainError> {
    if candidate_ids.is_empty() {
        return Ok(Vec::new());
    }
    let reachable = match reachable_record_ids(
        state,
        props,
        project_id,
        "Monitor",
        op,
        Some(&candidate_ids),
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
    match reachable {
        ReachableIds::All => Ok(candidate_ids),
        ReachableIds::Set(allowed) => Ok(candidate_ids
            .into_iter()
            .filter(|id| allowed.contains(&id.to_ascii_lowercase()))
            .collect()),
        ReachableIds::FallbackInMemory => {
            let mut filtered = Vec::with_capacity(candidate_ids.len());
            for mid in candidate_ids {
                if let Some(m) = state.store.get_monitor(&mid).await? {
                    if m.project_id.eq_ignore_ascii_case(project_id)
                        && may_reach_record(&MONITOR, props, op, &m.label_ids)
                    {
                        filtered.push(mid);
                    }
                }
            }
            Ok(filtered)
        }
    }
}

/// The monitors that a move of the rule would move: as many of its devices' monitors as the
/// caller may see and one change takes (`readAutoImportRuleMonitorIds`).
async fn rule_monitor_ids_for_caller(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
    rule_id: &str,
) -> Result<Vec<String>, DomainError> {
    let ids = state
        .store
        .list_monitor_ids_of_auto_import_rule(project_id, rule_id)
        .await?;
    let mut ids =
        filter_monitor_ids_for_caller(state, props, project_id, DatabaseRequestType::Read, ids)
            .await?;
    ids.truncate(MAX_MONITORS_PER_TEMPLATE_CHANGE);
    Ok(ids)
}

async fn template_is_readable_or_deleted(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
    template_id: &str,
) -> Result<bool, DomainError> {
    if template_id.trim().is_empty() || props.is_root || props.is_master_admin {
        return Ok(true);
    }
    let Some(tpl) = state
        .store
        .get_monitor_template(template_id)
        .await?
        .filter(|t| t.project_id.eq_ignore_ascii_case(project_id))
    else {
        // Template already deleted; allow reading the historical change with filtered lines.
        return Ok(true);
    };
    match caller_can_reach_record(
        state,
        props,
        project_id,
        RecordReachTarget {
            table_name: "MonitorTemplate",
            record_id: &tpl.id,
            op: DatabaseRequestType::Read,
            fallback_model: &MONITOR_TEMPLATE,
            fallback_label_ids: &tpl.label_ids,
        },
    )
    .await
    {
        Ok(allowed) => Ok(allowed),
        Err(
            DomainError::NotAuthorized(_)
            | DomainError::Forbidden(_)
            | DomainError::PaymentRequired(_),
        ) => Ok(false),
        Err(err) => Err(err),
    }
}

async fn filter_change_results_for_caller(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
    change: &mut MonitorTemplateChangeRecord,
) -> Result<(), DomainError> {
    if props.is_root || props.is_master_admin || change.results.is_empty() {
        return Ok(());
    }
    let line_ids: Vec<String> = change
        .results
        .iter()
        .filter_map(|line| line.get("monitorId").and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    if line_ids.is_empty() {
        return Ok(());
    }
    let allowed: HashSet<String> = filter_monitor_ids_for_caller(
        state,
        props,
        project_id,
        DatabaseRequestType::Read,
        line_ids,
    )
    .await?
    .into_iter()
    .map(|id| id.to_ascii_lowercase())
    .collect();
    change.results.retain(|line| {
        line.get("monitorId")
            .and_then(Value::as_str)
            .is_some_and(|mid| allowed.contains(&mid.to_ascii_lowercase()))
    });
    Ok(())
}

pub(in super::super) async fn template_change_start(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_server_product_is_on(&state, ProductKey::Monitors).await?;
    assert_credential_can_write(&props)?;
    assert_member_may_change_templates(
        &props,
        &project_id,
        DatabaseRequestType::Update,
        CHANGE_MONITORS_REFUSED_MESSAGE,
    )?;
    let actor_user_id = require_human_actor_id(&props)?;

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
        if let Some(pool) = state.store.pg_pool() {
            if let Some(rule_table) = find_table("NetworkDeviceAutoImportRule") {
                if !props.is_root && !props.is_master_admin {
                    let caller_props = enrich_props_for_project(pool, &props, &project_id).await?;
                    let service = pg_service_for_monitors(&state, pool);
                    let id_select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
                    let rule_uuid = Uuid::parse_str(&rid).map_err(|_| {
                        DomainError::BadData(AUTO_IMPORT_RULE_NOT_FOUND_MESSAGE.to_string())
                    })?;
                    let updatable = service
                        .find_one_updatable_by_id(rule_table, rule_uuid, &id_select, &caller_props)
                        .await
                        .map_err(|err| {
                            if is_access_refusal(&err) {
                                DomainError::NotAuthorized(
                                    MOVE_AUTO_IMPORT_RULE_REFUSED_MESSAGE.to_string(),
                                )
                            } else {
                                DomainError::from(err)
                            }
                        })?;
                    if updatable.is_none() {
                        return Err(DomainError::BadData(
                            AUTO_IMPORT_RULE_NOT_FOUND_MESSAGE.to_string(),
                        ));
                    }
                }
            }
        }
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
        let ids = rule_monitor_ids_for_caller(&state, &props, &project_id, &rid).await?;
        (ids, Some(rule.id), Some(rule.name))
    } else {
        let ids: Vec<String> = if payload
            .get("allLinkedToTemplate")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            let linked = tpl
                .as_ref()
                .map(|t| t.linked_monitor_ids.clone())
                .unwrap_or_default();
            filter_monitor_ids_for_caller(
                &state,
                &props,
                &project_id,
                DatabaseRequestType::Read,
                linked,
            )
            .await?
        } else if let Some(arr) = payload.get("monitorIds").and_then(Value::as_array) {
            let mut parsed = Vec::with_capacity(arr.len());
            let mut seen = HashSet::new();
            for item in arr {
                let s = item
                    .as_str()
                    .ok_or_else(|| DomainError::BadData("Invalid monitorId.".to_string()))?;
                let id = parse_uuid(s, "Invalid monitorId.")?;
                if seen.insert(id.to_ascii_lowercase()) {
                    parsed.push(id);
                }
            }
            if parsed.len() > MAX_MONITORS_PER_TEMPLATE_CHANGE {
                return Err(DomainError::BadData(format!(
                    "One change takes at most {MAX_MONITORS_PER_TEMPLATE_CHANGE} monitors, and {} were selected. Narrow the list with a filter, change those, then change the rest.",
                    parsed.len()
                )));
            }
            parsed
        } else if let Some(ref t) = tpl {
            filter_monitor_ids_for_caller(
                &state,
                &props,
                &project_id,
                DatabaseRequestType::Read,
                t.linked_monitor_ids.clone(),
            )
            .await?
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
        auto_import_rule_id,
        auto_import_rule_name,
        created_at_ms: Some(now_ms),
        ..MonitorTemplateChangeRecord::default()
    };
    state
        .store
        .upsert_monitor_template_change(change.clone())
        .await?;
    persist_template_change_creator(&state, &change.id, actor_user_id).await?;
    enqueue_run_template_changes(&state, &change.project_id, &change.id).await?;
    Ok(Json(json!({
        "change": serialize_template_change_view(&change, false),
    })))
}

pub(in super::super) async fn template_change_get(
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
    let mut change = state
        .store
        .get_monitor_template_change(&cid)
        .await?
        .filter(|c| c.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::BadData(TEMPLATE_CHANGE_NOT_FOUND_MESSAGE.to_string()))?;
    if !template_is_readable_or_deleted(&state, &props, &project_id, &change.monitor_template_id)
        .await?
    {
        return Err(DomainError::BadData(
            TEMPLATE_CHANGE_NOT_FOUND_MESSAGE.to_string(),
        ));
    }
    filter_change_results_for_caller(&state, &props, &project_id, &mut change).await?;
    Ok(Json(json!({
        "change": serialize_template_change_view(&change, include_all),
    })))
}

pub(in super::super) async fn template_change_active_for_template(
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
    if !template_is_readable_or_deleted(&state, &props, &project_id, &tid).await? {
        return Ok(Json(json!({ "changes": [] })));
    }
    let changes = state
        .store
        .list_monitor_template_changes(&project_id)
        .await?;
    let mut active = Vec::new();
    for mut c in changes {
        if c.monitor_template_id.eq_ignore_ascii_case(&tid)
            && ACTIVE_TEMPLATE_CHANGE_STATUSES.contains(&c.status.as_str())
        {
            filter_change_results_for_caller(&state, &props, &project_id, &mut c).await?;
            active.push(serialize_template_change_view(&c, false));
        }
    }
    Ok(Json(json!({ "changes": active })))
}

pub(in super::super) async fn template_change_active_for_project(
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
    let shown_since = state.now_ms() - TEMPLATE_CHANGE_SHOWN_FOR_MS;
    let (mut shown, mut done): (Vec<_>, Vec<_>) = changes
        .into_iter()
        .partition(|c| ACTIVE_TEMPLATE_CHANGE_STATUSES.contains(&c.status.as_str()));
    done.retain(|c| {
        c.completed_at_ms.is_some_and(|at| at > shown_since)
            && (c.status == "Failed" || left_monitors_out(c))
    });
    done.sort_by_key(|c| std::cmp::Reverse(c.completed_at_ms));
    shown.append(&mut done);
    let mut views = Vec::new();
    for mut c in shown {
        if views.len() == TEMPLATE_CHANGES_SHOWN_LIMIT {
            break;
        }
        if !template_is_readable_or_deleted(&state, &props, &project_id, &c.monitor_template_id)
            .await?
        {
            continue;
        }
        filter_change_results_for_caller(&state, &props, &project_id, &mut c).await?;
        views.push(serialize_template_change_view(&c, false));
    }
    Ok(Json(json!({ "changes": views })))
}

fn left_monitors_out(change: &MonitorTemplateChangeRecord) -> bool {
    change.results.iter().any(|line| {
        matches!(
            line.get("outcome").and_then(Value::as_str),
            Some("skipped" | "failed" | "notReached")
        )
    })
}

pub(in super::super) async fn template_change_auto_import_monitors(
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
    let refusal = || DomainError::BadData(AUTO_IMPORT_RULE_NOT_FOUND_MESSAGE.to_string());
    let rule = state
        .store
        .get_auto_import_rule(&project_id, &rid)
        .await?
        .ok_or_else(refusal)?;
    let reads_the_rule = caller_can_reach_record(
        &state,
        &props,
        &project_id,
        RecordReachTarget {
            table_name: "NetworkDeviceAutoImportRule",
            record_id: &rule.id,
            op: DatabaseRequestType::Read,
            fallback_model: &AUTO_IMPORT_RULE,
            fallback_label_ids: &[],
        },
    )
    .await?;
    if !reads_the_rule {
        return Err(refusal());
    }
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
    let count = rule_monitor_ids_for_caller(&state, &props, &project_id, &rid)
        .await?
        .len();
    let mut out = Map::new();
    out.insert("count".to_string(), json!(count));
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

pub(in super::super) async fn template_change_stop(
    State(state): State<Arc<CoreDomainState>>,
    Path(change_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&change_id, TEMPLATE_CHANGE_NOT_FOUND_MESSAGE)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_server_product_is_on(&state, ProductKey::Monitors).await?;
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
    // A policy's change is OneUptime's, whoever stops it: the person need not read its template.
    if change.network_alert_policy_id.is_none()
        && !template_is_readable_or_deleted(
            &state,
            &props,
            &project_id,
            &change.monitor_template_id,
        )
        .await?
    {
        return Err(DomainError::BadData(
            TEMPLATE_CHANGE_NOT_FOUND_MESSAGE.to_string(),
        ));
    }
    if let (Some(pool), Ok(id)) = (state.store.pg_pool(), Uuid::parse_str(&cid)) {
        stop_template_change(pool, id)
            .await
            .map_err(|err| DomainError::Internal(format!("stopping a template change: {err}")))?;
        if let Some(stopped) = state.store.get_monitor_template_change(&cid).await? {
            change = stopped;
        }
    } else {
        let now_ms = state.now_ms();
        if change.status == "Queued" {
            change.status = "Stopped".to_string();
            change.completed_at_ms = Some(now_ms);
            change.results = change
                .target_monitor_ids
                .iter()
                .map(|id| {
                    json!({
                        "monitorId": id,
                        "outcome": "notReached",
                        "reason": MONITOR_NOT_REACHED_STOPPED,
                    })
                })
                .collect();
        }
        if matches!(change.status.as_str(), "Stopped" | "Running") {
            change.stop_requested_at_ms.get_or_insert(now_ms);
            state
                .store
                .upsert_monitor_template_change(change.clone())
                .await?;
        }
    }
    filter_change_results_for_caller(&state, &props, &project_id, &mut change).await?;
    Ok(Json(json!({
        "change": serialize_template_change_view(&change, false),
    })))
}

pub(in super::super) async fn template_change_retry(
    State(state): State<Arc<CoreDomainState>>,
    Path(change_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&change_id, TEMPLATE_CHANGE_NOT_FOUND_MESSAGE)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_server_product_is_on(&state, ProductKey::Monitors).await?;
    assert_credential_can_write(&props)?;
    assert_member_may_change_templates(
        &props,
        &project_id,
        DatabaseRequestType::Update,
        CHANGE_MONITORS_REFUSED_MESSAGE,
    )?;
    let actor_user_id = require_human_actor_id(&props)?;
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
    // A policy's change is OneUptime's, whoever tries it again: the person need not read its
    // template.
    if earlier.network_alert_policy_id.is_none()
        && !earlier.monitor_template_id.is_empty()
        && state
            .store
            .get_monitor_template(&earlier.monitor_template_id)
            .await?
            .is_some()
    {
        require_project_template(&state, &props, &project_id, &earlier.monitor_template_id).await?;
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
        auto_import_rule_id: earlier.auto_import_rule_id,
        auto_import_rule_name: earlier.auto_import_rule_name,
        network_alert_policy_id: earlier.network_alert_policy_id,
        network_alert_policy_name: earlier.network_alert_policy_name,
        retry_of_change_id: Some(earlier.id),
        created_at_ms: Some(now_ms),
        retry_count: earlier.retry_count.saturating_add(1),
        ..MonitorTemplateChangeRecord::default()
    };
    state
        .store
        .upsert_monitor_template_change(retried.clone())
        .await?;
    persist_template_change_creator(&state, &retried.id, actor_user_id).await?;
    enqueue_run_template_changes(&state, &retried.project_id, &retried.id).await?;
    Ok(Json(json!({
        "change": serialize_template_change_view(&retried, false),
    })))
}
