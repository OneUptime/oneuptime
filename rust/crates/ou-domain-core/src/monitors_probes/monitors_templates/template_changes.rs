//! MonitorTemplateChangeAPI lifecycle routes (start, get, active, auto-import, stop, retry).

use super::super::*;
use super::monitor_routes::{assert_member_may_change_templates, require_project_template};
use super::template_sync::{assert_can_delete_template_when_done, enqueue_run_template_changes};

pub(in super::super) async fn template_change_start(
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
    let active: Vec<Value> = changes
        .into_iter()
        .filter(|c| ACTIVE_TEMPLATE_CHANGE_STATUSES.contains(&c.status.as_str()))
        .map(|c| serialize_template_change_view(&c, false))
        .collect();
    Ok(Json(json!({ "changes": active })))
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

pub(in super::super) async fn template_change_stop(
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

pub(in super::super) async fn template_change_retry(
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
